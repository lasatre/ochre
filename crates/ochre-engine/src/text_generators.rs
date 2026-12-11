//! T3's text generators (`textGenerators`, `TextGeneratorsSettings.tsx`): an OpenAI-compatible or
//! Anthropic endpoint with its own key that writes thread titles and other short text, picked
//! in Settings > Threads > Text generation. The key lives in the secret store.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The secret a generator's key is kept under.
pub fn key_secret(id: &str) -> String {
    format!("text-generator-{id}")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GeneratorKind {
    #[default]
    OpenaiCompatible,
    Anthropic,
}

/// A saved generator.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextGenerator {
    pub id: String,
    pub kind: GeneratorKind,
    pub name: String,
    pub base_url: String,
    #[serde(default = "enabled")]
    pub enabled: bool,
}

fn enabled() -> bool {
    true
}

/// The services T3 offers a base URL for.
pub const SERVICES: [(&str, &str, GeneratorKind, &str); 5] = [
    (
        "openai",
        "OpenAI",
        GeneratorKind::OpenaiCompatible,
        "https://api.openai.com/v1",
    ),
    (
        "openrouter",
        "OpenRouter",
        GeneratorKind::OpenaiCompatible,
        "https://openrouter.ai/api/v1",
    ),
    (
        "anthropic",
        "Anthropic",
        GeneratorKind::Anthropic,
        "https://api.anthropic.com",
    ),
    (
        "ollama",
        "Ollama",
        GeneratorKind::OpenaiCompatible,
        "http://localhost:11434/v1",
    ),
    ("custom", "Custom", GeneratorKind::OpenaiCompatible, ""),
];

/// A base URL T3 accepts: `http` or `https`, no credentials, no query.
pub fn check_base_url(url: &str) -> Result<String, String> {
    let trimmed = url.trim().trim_end_matches('/');
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .ok_or("The base URL must start with http:// or https://.")?;
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || rest.contains(['?', '#']) {
        return Err("The base URL cannot hold a login, a query or a fragment.".into());
    }
    Ok(trimmed.to_owned())
}

fn agent(timeout: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout)))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

fn send(
    request: ureq::RequestBuilder<ureq::typestate::WithoutBody>,
) -> Result<(u16, Value), String> {
    let mut response = request.call().map_err(|e| e.to_string())?;
    let status = response.status().as_u16();
    let text = response
        .body_mut()
        .with_config()
        .limit(4 << 20)
        .read_to_string()
        .unwrap_or_default();
    Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
}

fn failure(status: u16, body: &Value) -> String {
    let message = body["error"]["message"]
        .as_str()
        .or_else(|| body["error"].as_str())
        .or_else(|| body["message"].as_str());
    match (status, message) {
        (401 | 403, _) => "The service refused the API key.".into(),
        (_, Some(message)) => message.to_owned(),
        _ => format!("The service answered {status}."),
    }
}

/// The model ids the service lists.
pub fn list_models(
    kind: GeneratorKind,
    base_url: &str,
    key: Option<&str>,
) -> Result<Vec<String>, String> {
    let base = check_base_url(base_url)?;
    let url = match kind {
        GeneratorKind::OpenaiCompatible => format!("{base}/models"),
        GeneratorKind::Anthropic => {
            format!("{}/v1/models?limit=1000", base.trim_end_matches("/v1"))
        }
    };
    let mut request = agent(20).get(&url);
    match (kind, key) {
        (GeneratorKind::OpenaiCompatible, Some(key)) => {
            request = request.header("Authorization", &format!("Bearer {key}"));
        }
        (GeneratorKind::Anthropic, key) => {
            request = request
                .header("x-api-key", key.unwrap_or_default())
                .header("anthropic-version", "2023-06-01");
        }
        _ => {}
    }
    let (status, body) = send(request)?;
    if !(200..300).contains(&status) {
        return Err(failure(status, &body));
    }
    let mut ids: Vec<String> = body["data"]
        .as_array()
        .or_else(|| body["models"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|m| m["id"].as_str().or_else(|| m["name"].as_str()))
        .map(str::to_owned)
        .collect();
    ids.sort();
    ids.dedup();
    Ok(ids)
}

/// One generation: `prompt` answered with a JSON object, or why not.
pub fn generate(
    kind: GeneratorKind,
    base_url: &str,
    key: Option<&str>,
    model: &str,
    prompt: &str,
    timeout: Duration,
) -> Result<Value, String> {
    let base = check_base_url(base_url)?;
    let agent = agent(timeout.as_secs().max(1));
    let (status, body) = match kind {
        GeneratorKind::OpenaiCompatible => {
            let mut request = agent
                .post(&format!("{base}/chat/completions"))
                .header("content-type", "application/json");
            if let Some(key) = key {
                request = request.header("Authorization", &format!("Bearer {key}"));
            }
            let body = json!({
                "model": model,
                "messages": [{ "role": "user", "content": prompt }],
                "response_format": { "type": "json_object" },
            });
            post(request, &body)?
        }
        GeneratorKind::Anthropic => {
            let request = agent
                .post(&format!("{}/v1/messages", base.trim_end_matches("/v1")))
                .header("content-type", "application/json")
                .header("x-api-key", key.unwrap_or_default())
                .header("anthropic-version", "2023-06-01");
            let body = json!({
                "model": model,
                "max_tokens": 1024,
                "messages": [{ "role": "user", "content": prompt }],
            });
            post(request, &body)?
        }
    };
    if !(200..300).contains(&status) {
        return Err(failure(status, &body));
    }
    let text = match kind {
        GeneratorKind::OpenaiCompatible => body["choices"][0]["message"]["content"].as_str(),
        GeneratorKind::Anthropic => body["content"][0]["text"].as_str(),
    }
    .ok_or("The service answered without text.")?;
    crate::textgen::json_object(text)
        .ok_or_else(|| "The service returned invalid structured output.".into())
}

fn post(
    request: ureq::RequestBuilder<ureq::typestate::WithBody>,
    body: &Value,
) -> Result<(u16, Value), String> {
    let mut response = request
        .send(body.to_string().as_bytes())
        .map_err(|e| e.to_string())?;
    let status = response.status().as_u16();
    let text = response
        .body_mut()
        .with_config()
        .limit(4 << 20)
        .read_to_string()
        .unwrap_or_default();
    Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_urls_are_checked_as_t3_does() {
        assert_eq!(
            check_base_url("https://api.example.com/v1/").as_deref(),
            Ok("https://api.example.com/v1")
        );
        assert!(check_base_url("ftp://x").is_err());
        assert!(check_base_url("https://user:pw@x.com").is_err());
        assert!(check_base_url("https://x.com/v1?key=1").is_err());
        assert!(check_base_url("").is_err());
    }
}
