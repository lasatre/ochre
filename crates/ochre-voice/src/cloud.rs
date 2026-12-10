//! Cloud speech to text with OpenAI, xAI and OpenRouter (T3's `CloudSpeech.ts`): the request
//! shapes, no redirects, a two-minute limit, and T3's error mapping and messages.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Value, json};

use crate::language;
use crate::options::TranscriptionOptions;
use crate::words;
use crate::{filler, wav};

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    OpenAi,
    Xai,
    OpenRouter,
}

impl Provider {
    pub const ALL: [Provider; 3] = [Provider::OpenAi, Provider::Xai, Provider::OpenRouter];

    /// T3's id (`openai`, `xai`, `openrouter`).
    pub fn id(self) -> &'static str {
        match self {
            Provider::OpenAi => "openai",
            Provider::Xai => "xai",
            Provider::OpenRouter => "openrouter",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id)
    }

    /// T3's `CLOUD_SPEECH_LABELS`.
    pub fn label(self) -> &'static str {
        match self {
            Provider::OpenAi => "OpenAI",
            Provider::Xai => "Grok Voice Transcribe",
            Provider::OpenRouter => "OpenRouter",
        }
    }

    /// T3's `CLOUD_SPEECH_PROVIDER_NAMES`.
    pub fn company(self) -> &'static str {
        match self {
            Provider::OpenAi => "OpenAI",
            Provider::Xai => "xAI",
            Provider::OpenRouter => "OpenRouter",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    MissingKey,
    KeyChanged,
    UnreadableKey,
    RejectedKey,
    RateLimit,
    ModelUnavailable,
    Unavailable,
}

/// T3's `CloudSpeechError`, with its messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloudError {
    pub provider: Provider,
    pub reason: Reason,
}

impl std::fmt::Display for CloudError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = self.provider.company();
        match self.reason {
            Reason::MissingKey => write!(f, "Add your {name} API key in Settings \u{2192} Voice."),
            Reason::KeyChanged => write!(
                f,
                "The {name} key changed before your recording was sent. Try again."
            ),
            Reason::UnreadableKey => write!(
                f,
                "Couldn\u{2019}t read the {name} API key. Unlock the vault on the selected environment or update the key in Settings \u{2192} Voice. No audio was sent to {name}."
            ),
            Reason::RejectedKey => write!(
                f,
                "{name} rejected this API key. Check its permissions and billing in Settings \u{2192} Voice."
            ),
            Reason::RateLimit => write!(
                f,
                "{name} reached a usage limit. Check the account's quota or try again later."
            ),
            Reason::ModelUnavailable => write!(
                f,
                "The chosen model isn\u{2019}t available on {name}. Choose another model in Settings \u{2192} Voice."
            ),
            Reason::Unavailable => {
                write!(
                    f,
                    "{name} couldn\u{2019}t transcribe this recording. Try again later."
                )
            }
        }
    }
}

impl std::error::Error for CloudError {}

/// Why a cloud transcription did not produce text.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TranscribeError {
    #[error("{0}")]
    Cloud(CloudError),
    #[error("{0}")]
    Audio(#[from] wav::InvalidAudio),
}

impl From<CloudError> for TranscribeError {
    fn from(error: CloudError) -> Self {
        Self::Cloud(error)
    }
}

/// The addresses of the three services; tests point them at a local fixture.
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub openai: String,
    pub xai: String,
    pub openrouter: String,
    pub openrouter_catalog: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            openai: "https://api.openai.com/v1/audio/transcriptions".into(),
            xai: "https://api.x.ai/v1/stt".into(),
            openrouter: "https://openrouter.ai/api/v1/audio/transcriptions".into(),
            openrouter_catalog:
                "https://openrouter.ai/api/v1/models?output_modalities=transcription&zdr=true"
                    .into(),
        }
    }
}

const OPENAI_MODEL: &str = "gpt-transcribe";
const XAI_MODEL: &str = "grok-voice-transcribe-2.0";
const TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(120);
const CATALOG_TIMEOUT: Duration = Duration::from_secs(10);
const CATALOG_TTL: Duration = Duration::from_secs(10 * 60);

/// An OpenRouter transcription model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    pub name: String,
}

/// T3's `CloudSpeechApiKey`: trimmed, up to 4096 visible ASCII characters, not a URL.
pub fn is_api_key(key: &str) -> bool {
    if key.is_empty() || key != key.trim() || key.len() > 4096 {
        return false;
    }
    if !key.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return false;
    }
    // `^(?![a-z][a-z\d+.-]*:\/\/)`
    let scheme_end = key.find("://");
    if let Some(end) = scheme_end {
        let scheme = &key[..end];
        let mut chars = scheme.chars();
        if chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
        {
            return false;
        }
    }
    true
}

/// T3's `CloudSpeechModelId`: an exact `author/model` slug, never a router shortcut.
pub fn is_model_id(id: &str) -> bool {
    if id.len() < 3 || id.len() > 160 || id.to_lowercase().starts_with("openrouter/") {
        return false;
    }
    let Some((author, model)) = id.split_once('/') else {
        return false;
    };
    let head_ok = |part: &str, rest: &str| {
        let mut chars = part.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
            && chars.all(|c| c.is_ascii_alphanumeric() || rest.contains(c))
    };
    head_ok(author, ".-") && head_ok(model, "._-")
}

/// One request, ready to send.
#[derive(Clone, Debug)]
pub struct Request {
    pub url: String,
    pub content_type: String,
    pub body: Vec<u8>,
}

struct Multipart {
    boundary: String,
    body: Vec<u8>,
}

impl Multipart {
    fn new() -> Self {
        Self {
            boundary: format!("----OchreVoice{:016x}", rand_u64()),
            body: Vec::new(),
        }
    }

    fn field(&mut self, name: &str, value: &str) {
        self.body.extend_from_slice(
            format!(
                "--{}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n",
                self.boundary
            )
            .as_bytes(),
        );
    }

    fn file(&mut self, name: &str, filename: &str, content_type: &str, bytes: &[u8]) {
        self.body.extend_from_slice(
            format!(
                "--{}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n",
                self.boundary
            )
            .as_bytes(),
        );
        self.body.extend_from_slice(bytes);
        self.body.extend_from_slice(b"\r\n");
    }

    fn finish(mut self) -> (String, Vec<u8>) {
        self.body
            .extend_from_slice(format!("--{}--\r\n", self.boundary).as_bytes());
        (
            format!("multipart/form-data; boundary={}", self.boundary),
            self.body,
        )
    }
}

fn rand_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish()
}

/// The request for OpenAI or xAI (T3's `audioBody`). `language` is the resolved language.
pub fn audio_request(
    provider: Provider,
    url: &str,
    audio: &[u8],
    language: &str,
    options: &TranscriptionOptions,
) -> Request {
    let mut form = Multipart::new();
    form.field(
        "model",
        if provider == Provider::OpenAi {
            OPENAI_MODEL
        } else {
            XAI_MODEL
        },
    );
    if language != "auto" {
        form.field(
            if provider == Provider::OpenAi {
                "languages[]"
            } else {
                "language"
            },
            language,
        );
    }
    let terms: Vec<String> = options
        .custom_words
        .iter()
        .map(|w| w.term.clone())
        .collect();
    for term in words::recognition_words(&options.hints, &terms) {
        if provider == Provider::OpenAi && term.contains(['<', '>', '\r', '\n']) {
            continue;
        }
        form.field(
            if provider == Provider::OpenAi {
                "keywords[]"
            } else {
                "keyterm"
            },
            &term,
        );
    }
    if provider == Provider::Xai {
        if language != "auto" {
            form.field("format", "true");
        }
        let fillers = !options.remove_filler_words
            || options
                .correction_word
                .as_deref()
                .is_some_and(|w| !w.is_empty());
        form.field("filler_words", &fillers.to_string());
        if !options.silence_filtering {
            form.field("vad_threshold", "0");
        }
    }
    // xAI ignores options that follow the file part.
    form.file("file", "dictation.wav", "audio/wav", audio);
    let (content_type, body) = form.finish();
    Request {
        url: url.to_owned(),
        content_type,
        body,
    }
}

/// The request for OpenRouter (T3's `openRouterBody`): JSON with the audio in base64.
pub fn openrouter_request(url: &str, model: &str, audio: &[u8], language: &str) -> Request {
    let mut body = json!({
        "model": model,
        "input_audio": {
            "data": base64::engine::general_purpose::STANDARD.encode(audio),
            "format": "wav",
        },
    });
    if language != "auto"
        && let Some(map) = body.as_object_mut()
    {
        map.insert("language".into(), json!(language));
    }
    if let Some(map) = body.as_object_mut() {
        map.insert("provider".into(), json!({ "zdr": true }));
    }
    Request {
        url: url.to_owned(),
        content_type: "application/json".into(),
        body: body.to_string().into_bytes(),
    }
}

/// What came back from a service.
struct Reply {
    status: u16,
    body: Vec<u8>,
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent("ochre")
        .build()
        .new_agent()
}

fn read_reply(mut response: ureq::http::Response<ureq::Body>) -> Result<Reply, ureq::Error> {
    let status = response.status().as_u16();
    let body = response.body_mut().read_to_vec()?;
    Ok(Reply { status, body })
}

/// Cloud transcription with a ten-minute cache of OpenRouter's catalog.
pub struct Cloud {
    endpoints: Endpoints,
    catalog: Mutex<Option<(Instant, Vec<Model>)>>,
}

impl Default for Cloud {
    fn default() -> Self {
        Self::new(Endpoints::default())
    }
}

impl Cloud {
    pub fn new(endpoints: Endpoints) -> Self {
        Self {
            endpoints,
            catalog: Mutex::new(None),
        }
    }

    /// OpenRouter's public transcription catalog, cached for ten minutes. A failure is not cached.
    pub fn models(&self) -> Result<Vec<Model>, CloudError> {
        let unavailable = CloudError {
            provider: Provider::OpenRouter,
            reason: Reason::Unavailable,
        };
        if let Ok(cache) = self.catalog.lock()
            && let Some((at, models)) = cache.as_ref()
            && at.elapsed() < CATALOG_TTL
        {
            return Ok(models.clone());
        }
        let response = agent(CATALOG_TIMEOUT)
            .get(&self.endpoints.openrouter_catalog)
            .call()
            .map_err(|_| unavailable)?;
        let reply = read_reply(response).map_err(|_| unavailable)?;
        if !(200..300).contains(&reply.status) {
            return Err(unavailable);
        }
        let models = parse_catalog(&reply.body).ok_or(unavailable)?;
        if let Ok(mut cache) = self.catalog.lock() {
            *cache = Some((Instant::now(), models.clone()));
        }
        Ok(models)
    }

    /// Transcribes `samples`. `read_key` is asked for the provider's key twice: once to
    /// authorize the upload and once right before it is sent, so a key changed meanwhile
    /// aborts the recording (T3's `key-changed`). `Err(_)` from it is an unreadable key.
    pub fn transcribe(
        &self,
        provider: Provider,
        read_key: &dyn Fn() -> Result<Option<String>, ()>,
        samples: &[f32],
        options: &TranscriptionOptions,
        model: Option<&str>,
    ) -> Result<String, TranscribeError> {
        let error = |reason| CloudError { provider, reason };
        let source = match read_key() {
            Ok(Some(key)) if !key.is_empty() => key,
            Ok(_) => return Err(error(Reason::MissingKey).into()),
            Err(()) => return Err(error(Reason::UnreadableKey).into()),
        };
        let model = match (provider, model) {
            (Provider::OpenRouter, Some(m)) if is_model_id(m) => Some(m),
            (Provider::OpenRouter, _) => return Err(error(Reason::ModelUnavailable).into()),
            _ => None,
        };
        wav::validate(samples)?;
        let language = language::effective(&language::cloud(), &options.language);
        if let Some(model) = model
            && !self.models()?.iter().any(|m| m.id == model)
        {
            return Err(error(Reason::ModelUnavailable).into());
        }
        if !is_api_key(&source) {
            return Err(error(Reason::UnreadableKey).into());
        }
        let audio = wav::encode(samples);
        let request = match (provider, model) {
            (Provider::OpenAi, _) => {
                audio_request(provider, &self.endpoints.openai, &audio, &language, options)
            }
            (Provider::Xai, _) => {
                audio_request(provider, &self.endpoints.xai, &audio, &language, options)
            }
            (Provider::OpenRouter, model) => openrouter_request(
                &self.endpoints.openrouter,
                model.unwrap_or_default(),
                &audio,
                &language,
            ),
        };
        // A catalog fetch or vault lookup may have outlived the key it started with.
        match read_key() {
            Ok(Some(current)) if current == source => {}
            Ok(Some(_)) => return Err(error(Reason::KeyChanged).into()),
            Ok(None) => return Err(error(Reason::MissingKey).into()),
            Err(()) => return Err(error(Reason::UnreadableKey).into()),
        }
        let unavailable = error(Reason::Unavailable);
        let sent = agent(TRANSCRIBE_TIMEOUT)
            .post(&request.url)
            .header("Authorization", format!("Bearer {source}"))
            .content_type(request.content_type.as_str())
            .send(&request.body[..])
            .map_err(|_| unavailable)?;
        let reply = read_reply(sent).map_err(|_| unavailable)?;
        if !(200..300).contains(&reply.status) {
            return Err(error(status_reason(provider, reply.status)).into());
        }
        let value: Value = serde_json::from_slice(&reply.body).map_err(|_| unavailable)?;
        let text = value["text"].as_str().ok_or(unavailable)?;
        Ok(finish_text(text, &language, options))
    }
}

/// How T3 reads an error status.
pub fn status_reason(provider: Provider, status: u16) -> Reason {
    match status {
        429 => Reason::RateLimit,
        401..=403 => Reason::RejectedKey,
        404 if provider == Provider::OpenRouter => Reason::ModelUnavailable,
        _ => Reason::Unavailable,
    }
}

/// Aliases, then filler removal, then trimmed (what T3 does with a provider's text).
pub fn finish_text(text: &str, language: &str, options: &TranscriptionOptions) -> String {
    let corrected = words::apply_aliases(text, &options.custom_words);
    if options.remove_filler_words {
        filler::remove_filler_words(
            &corrected,
            Some(language),
            options.correction_word.as_deref(),
        )
    } else {
        corrected
    }
    .trim()
    .to_owned()
}

fn parse_catalog(body: &[u8]) -> Option<Vec<Model>> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let data = value.get("data")?.as_array()?;
    let mut out = Vec::new();
    for entry in data {
        let id = entry.get("id")?.as_str()?;
        if !is_model_id(id) {
            continue;
        }
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(id);
        out.push(Model {
            id: id.to_owned(),
            name: name.to_owned(),
        });
    }
    Some(out)
}

/// Cloud transcription as a dictation destination.
pub struct CloudBackend {
    pub cloud: std::sync::Arc<Cloud>,
    pub provider: Provider,
    pub model: Option<String>,
    /// The saved API key; `Err(())` when it cannot be read.
    pub read_key: std::sync::Arc<dyn Fn() -> Result<Option<String>, ()> + Send + Sync>,
}

impl crate::dictation::Backend for CloudBackend {
    fn locale(&self, options: &TranscriptionOptions) -> String {
        language::effective(&language::cloud(), &options.language)
    }

    fn prepare(&self, _: &std::sync::atomic::AtomicBool) -> Result<(), crate::dictation::Failure> {
        use crate::dictation::{ErrorCode, Failure};
        if self.provider == Provider::OpenRouter
            && self.model.as_deref().is_none_or(|m| !is_model_id(m))
        {
            return Err(
                Failure::new("Choose an OpenRouter model in Settings \u{2192} Voice.")
                    .with_code(ErrorCode::Unavailable)
                    .settings(),
            );
        }
        match (self.read_key)() {
            Ok(Some(key)) if !key.is_empty() => Ok(()),
            Ok(_) => Err(Failure::new(
                CloudError {
                    provider: self.provider,
                    reason: Reason::MissingKey,
                }
                .to_string(),
            )
            .with_code(ErrorCode::Unavailable)
            .settings()),
            Err(()) => Err(Failure::new(
                CloudError {
                    provider: self.provider,
                    reason: Reason::UnreadableKey,
                }
                .to_string(),
            )
            .with_code(ErrorCode::Unavailable)
            .settings()),
        }
    }

    fn transcribe(
        &self,
        samples: &[f32],
        options: &TranscriptionOptions,
        _: &std::sync::atomic::AtomicBool,
    ) -> Result<String, crate::dictation::Failure> {
        use crate::dictation::{ErrorCode, Failure};
        let key = self.read_key.clone();
        self.cloud
            .transcribe(
                self.provider,
                &*key,
                samples,
                options,
                self.model.as_deref(),
            )
            .map_err(|error| {
                let failure =
                    Failure::new(error.to_string()).with_code(ErrorCode::TranscriptionFailed);
                match error {
                    TranscribeError::Cloud(CloudError {
                        reason:
                            Reason::MissingKey
                            | Reason::UnreadableKey
                            | Reason::RejectedKey
                            | Reason::ModelUnavailable,
                        ..
                    }) => failure.settings(),
                    _ => failure,
                }
            })
    }
}

#[cfg(test)]
mod tests;
