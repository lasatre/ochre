//! A text generator and its service list: the saved shape and the pure checks.

use serde::{Deserialize, Serialize};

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

/// `text_generator_models`: the model ids a service lists. With no `key` the generator's saved
/// key is used when `id` names one, so the key never has to leave the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListModels {
    pub kind: GeneratorKind,
    pub base_url: String,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
}

/// `text_generator_save`: a generator, and its key when one was typed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveGenerator {
    pub generator: TextGenerator,
    #[serde(default)]
    pub key: Option<String>,
}

/// The model ids a service listed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelIds {
    pub models: Vec<String>,
}
