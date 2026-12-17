//! Hosted read aloud (T3's `CloudSpeech.ts` synthesis side): Grok TTS, OpenRouter and ElevenLabs.
//! The request shapes, T3's error mapping and messages, and the word timings: ElevenLabs'
//! character alignment where it matches the text, an estimate spread over the audio otherwise.
//! Audio is requested as raw PCM so the player needs no decoder.

use std::time::Duration;

use base64::Engine as _;
use ochre_wire::read_aloud::{
    ReadAloudProvider as Provider, SpeechCatalog, SpeechModel, SpeechSynthesize, SpeechWord,
    Synthesized, WordTimings,
};
use serde_json::{Value, json};

use crate::cloud::is_api_key;

/// T3's `SpeechSynthesisError.reason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    MissingKey,
    KeyChanged,
    UnreadableKey,
    RejectedKey,
    RateLimit,
    Unavailable,
    ModelUnavailable,
}

/// T3's `SpeechSynthesisError`, with its messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeechError {
    pub provider: Provider,
    pub reason: Reason,
}

impl std::fmt::Display for SpeechError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = self.provider.label();
        match self.reason {
            Reason::MissingKey => write!(f, "Add your {name} API key in Settings \u{2192} Voice."),
            Reason::UnreadableKey => write!(
                f,
                "Unlock the API key vault on the selected environment. No text was sent to {name}."
            ),
            Reason::KeyChanged => write!(f, "The {name} API key changed. Start reading again."),
            Reason::RejectedKey => write!(
                f,
                "{name} rejected the API key. Check its permissions and billing."
            ),
            Reason::RateLimit => write!(f, "{name} reached a usage limit. Try again later."),
            Reason::ModelUnavailable => write!(
                f,
                "Choose an available {name} speech model in Settings \u{2192} Voice."
            ),
            Reason::Unavailable => write!(f, "{name} could not generate speech. Try again later."),
        }
    }
}

impl std::error::Error for SpeechError {}

/// The addresses of the three services; tests point them at a local fixture.
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub xai_speech: String,
    pub xai_voices: String,
    pub openrouter_speech: String,
    pub openrouter_models: String,
    pub elevenlabs: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            xai_speech: "https://api.x.ai/v1/tts".into(),
            xai_voices: "https://api.x.ai/v1/tts/voices".into(),
            openrouter_speech: "https://openrouter.ai/api/v1/audio/speech".into(),
            openrouter_models: "https://openrouter.ai/api/v1/models?output_modalities=speech"
                .into(),
            elevenlabs: "https://api.elevenlabs.io".into(),
        }
    }
}

const XAI_RATE: u32 = 24_000;
const XAI_DEFAULT_VOICE: &str = "eve";
const OPENROUTER_DEFAULT_MODEL: &str = "qwen/qwen-audio-3.0-tts-flash";
const ELEVENLABS_DEFAULT_MODEL: &str = "eleven_multilingual_v2";
// George, a premade voice every account has, as in ElevenLabs' own examples.
const ELEVENLABS_DEFAULT_VOICE: &str = "JBFqnCBsd6RMkjVDRZzb";
const ELEVENLABS_RATE: u32 = 24_000;
const SYNTHESIS_TIMEOUT: Duration = Duration::from_secs(120);
const CATALOG_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY: u64 = 96 * 1024 * 1024;

/// What a service answered.
struct Reply {
    status: u16,
    content_type: String,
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
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_BODY)
        .read_to_vec()?;
    Ok(Reply {
        status,
        content_type,
        body,
    })
}

fn status_reason(status: u16) -> Reason {
    match status {
        401 | 403 => Reason::RejectedKey,
        429 => Reason::RateLimit,
        _ => Reason::Unavailable,
    }
}

/// A saved key, or why there is none. `Err(())` is a vault that cannot be read.
pub type ReadKey<'a> = &'a dyn Fn() -> Result<Option<String>, ()>;

/// Hosted speech, over one set of endpoints.
#[derive(Clone, Debug, Default)]
pub struct Speech {
    endpoints: Endpoints,
}

impl Speech {
    pub fn new(endpoints: Endpoints) -> Self {
        Self { endpoints }
    }

    fn key(provider: Provider, read_key: ReadKey<'_>) -> Result<String, SpeechError> {
        let error = |reason| SpeechError { provider, reason };
        let key = match read_key() {
            Ok(Some(key)) if !key.is_empty() => key,
            Ok(_) => return Err(error(Reason::MissingKey)),
            Err(()) => return Err(error(Reason::UnreadableKey)),
        };
        if is_api_key(&key) {
            Ok(key)
        } else {
            Err(error(Reason::UnreadableKey))
        }
    }

    fn authorized(
        provider: Provider,
        request: ureq::RequestBuilder<ureq::typestate::WithoutBody>,
        key: &str,
    ) -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
        if provider == Provider::ElevenLabs {
            request.header("xi-api-key", key)
        } else {
            request.header("Authorization", format!("Bearer {key}"))
        }
    }

    fn get(&self, provider: Provider, url: &str, key: Option<&str>) -> Result<Value, SpeechError> {
        let unavailable = SpeechError {
            provider,
            reason: Reason::Unavailable,
        };
        let request = agent(CATALOG_TIMEOUT).get(url);
        let request = match key {
            Some(key) => Self::authorized(provider, request, key),
            None => request,
        };
        let reply =
            read_reply(request.call().map_err(|_| unavailable)?).map_err(|_| unavailable)?;
        if reply.status != 200 {
            return Err(SpeechError {
                provider,
                reason: if key.is_some() {
                    status_reason(reply.status)
                } else {
                    Reason::Unavailable
                },
            });
        }
        serde_json::from_slice(&reply.body).map_err(|_| unavailable)
    }

    /// The models and voices `provider` offers; the reason it cannot say goes in `error`.
    pub fn catalog(&self, provider: Provider, read_key: ReadKey<'_>) -> SpeechCatalog {
        match self.models(provider, read_key) {
            Ok(catalog) => catalog,
            Err(error) => SpeechCatalog {
                default_model: default_model(provider).into(),
                models: Vec::new(),
                error: Some(error.to_string()),
            },
        }
    }

    fn models(
        &self,
        provider: Provider,
        read_key: ReadKey<'_>,
    ) -> Result<SpeechCatalog, SpeechError> {
        let strings = |value: &Value| {
            value
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        let text =
            |value: &Value, name: &str| value.get(name).and_then(Value::as_str).map(str::to_owned);
        let bad = SpeechError {
            provider,
            reason: Reason::Unavailable,
        };
        let models: Vec<SpeechModel> = match provider {
            Provider::Xai => {
                let key = Self::key(provider, read_key)?;
                let value = self.get(provider, &self.endpoints.xai_voices, Some(&key))?;
                let voices = value["voices"]
                    .as_array()
                    .ok_or(bad)?
                    .iter()
                    .filter_map(|v| text(v, "voice_id"))
                    .collect();
                vec![SpeechModel {
                    id: "grok-tts".into(),
                    name: "Grok TTS".into(),
                    voices,
                    ..SpeechModel::default()
                }]
            }
            Provider::OpenRouter => {
                let value = self.get(provider, &self.endpoints.openrouter_models, None)?;
                value["data"]
                    .as_array()
                    .ok_or(bad)?
                    .iter()
                    .filter_map(|entry| {
                        let id = text(entry, "id")?;
                        let name = text(entry, "name")
                            .filter(|n| !n.is_empty())
                            .unwrap_or_else(|| id.clone());
                        Some(SpeechModel {
                            voices: strings(&entry["supported_voices"]),
                            id,
                            name,
                            ..SpeechModel::default()
                        })
                    })
                    .collect()
            }
            Provider::ElevenLabs => {
                let key = Self::key(provider, read_key)?;
                let base = &self.endpoints.elevenlabs;
                let models = self.get(provider, &format!("{base}/v1/models"), Some(&key))?;
                let voices = self.get(
                    provider,
                    &format!("{base}/v2/voices?page_size=100"),
                    Some(&key),
                )?;
                let voices = voices["voices"].as_array().ok_or(bad)?;
                let ids: Vec<String> = voices.iter().filter_map(|v| text(v, "voice_id")).collect();
                let names = voices
                    .iter()
                    .filter_map(|v| Some((text(v, "voice_id")?, text(v, "name")?)))
                    .collect::<std::collections::BTreeMap<_, _>>();
                models
                    .as_array()
                    .ok_or(bad)?
                    .iter()
                    .filter(|m| m["can_do_text_to_speech"].as_bool() != Some(false))
                    .filter_map(|m| {
                        let id = text(m, "model_id")?;
                        Some(SpeechModel {
                            name: text(m, "name")
                                .filter(|n| !n.is_empty())
                                .unwrap_or_else(|| id.clone()),
                            id,
                            voices: ids.clone(),
                            voice_names: names.clone(),
                        })
                    })
                    .collect()
            }
            Provider::Off | Provider::System => return Err(bad),
        };
        let default_model = if provider == Provider::OpenRouter
            && models.iter().any(|m| m.id == OPENROUTER_DEFAULT_MODEL)
        {
            OPENROUTER_DEFAULT_MODEL.to_owned()
        } else {
            let wanted = default_model(provider);
            if wanted.is_empty() {
                models.first().map(|m| m.id.clone()).unwrap_or_default()
            } else {
                wanted.to_owned()
            }
        };
        Ok(SpeechCatalog {
            default_model,
            models,
            error: None,
        })
    }

    /// Speaks `request.text`. `read_key` is asked twice, once to build the request and once
    /// right before it is sent, so a key changed meanwhile stops the text from leaving (T3's
    /// `key-changed`).
    pub fn synthesize(
        &self,
        request: &SpeechSynthesize,
        read_key: ReadKey<'_>,
    ) -> Result<Synthesized, SpeechError> {
        let provider = request.provider;
        let error = |reason| SpeechError { provider, reason };
        let source = Self::key(provider, read_key)?;
        let (url, body) = match provider {
            Provider::Xai => (
                self.endpoints.xai_speech.clone(),
                json!({
                    "text": request.text,
                    "voice_id": or_default(&request.voice, XAI_DEFAULT_VOICE),
                    "language": request.language,
                    "speed": request.speed,
                    "output_format": { "codec": "pcm", "sample_rate": XAI_RATE },
                }),
            ),
            Provider::OpenRouter => {
                if request.model.is_empty() {
                    return Err(error(Reason::ModelUnavailable));
                }
                let mut body = json!({
                    "input": request.text,
                    "model": request.model,
                    "response_format": "pcm",
                });
                let voice = if request.voice.is_empty() {
                    self.catalog(provider, read_key)
                        .models
                        .iter()
                        .find(|m| m.id == request.model)
                        .and_then(|m| m.voices.first().cloned())
                } else {
                    Some(request.voice.clone())
                };
                if let (Some(voice), Some(map)) = (voice, body.as_object_mut()) {
                    map.insert("voice".into(), json!(voice));
                }
                (self.endpoints.openrouter_speech.clone(), body)
            }
            Provider::ElevenLabs => {
                let voice = or_default(&request.voice, ELEVENLABS_DEFAULT_VOICE);
                (
                    format!(
                        "{}/v1/text-to-speech/{}/stream/with-timestamps?output_format=pcm_{ELEVENLABS_RATE}",
                        self.endpoints.elevenlabs,
                        percent(voice),
                    ),
                    json!({
                        "text": request.text,
                        "model_id": or_default(&request.model, ELEVENLABS_DEFAULT_MODEL),
                    }),
                )
            }
            Provider::Off | Provider::System => return Err(error(Reason::Unavailable)),
        };
        // The catalog or vault may have outlived the key this started with.
        match read_key() {
            Ok(Some(current)) if current == source => {}
            Ok(Some(_)) => return Err(error(Reason::KeyChanged)),
            Ok(None) => return Err(error(Reason::MissingKey)),
            Err(()) => return Err(error(Reason::UnreadableKey)),
        }
        let unavailable = error(Reason::Unavailable);
        let sent = {
            let builder = agent(SYNTHESIS_TIMEOUT).post(&url);
            let builder = if provider == Provider::ElevenLabs {
                builder.header("xi-api-key", &source)
            } else {
                builder.header("Authorization", format!("Bearer {source}"))
            };
            builder
                .content_type("application/json")
                .send(body.to_string().as_bytes())
                .map_err(|_| unavailable)?
        };
        let reply = read_reply(sent).map_err(|_| unavailable)?;
        if !(200..300).contains(&reply.status) {
            return Err(error(status_reason(reply.status)));
        }
        match provider {
            Provider::Xai => Ok(estimated(&request.text, reply.body, XAI_RATE, true)),
            Provider::OpenRouter => {
                // A model that answers with encoded audio cannot be played without a decoder.
                let rate = pcm_rate(&reply.content_type).ok_or(unavailable)?;
                Ok(estimated(&request.text, reply.body, rate, false))
            }
            _ => elevenlabs_audio(&request.text, &reply.body).ok_or(unavailable),
        }
    }
}

fn default_model(provider: Provider) -> &'static str {
    match provider {
        Provider::Xai => "grok-tts",
        Provider::ElevenLabs => ELEVENLABS_DEFAULT_MODEL,
        _ => "",
    }
}

fn or_default<'a>(value: &'a str, default: &'a str) -> &'a str {
    if value.is_empty() { default } else { value }
}

fn percent(text: &str) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// The sample rate of `audio/pcm;rate=24000` (24000 when it is not said); `None` for any other
/// kind of audio.
fn pcm_rate(content_type: &str) -> Option<u32> {
    let lower = content_type.to_ascii_lowercase();
    let kind = lower.split(';').next()?.trim();
    if kind != "audio/pcm" && kind != "audio/l16" {
        return None;
    }
    let rate = lower
        .split(';')
        .filter_map(|part| part.trim().strip_prefix("rate="))
        .find_map(|v| v.trim().parse::<u32>().ok());
    Some(rate.unwrap_or(24_000))
}

fn estimated(text: &str, pcm: Vec<u8>, rate: u32, speed_applied: bool) -> Synthesized {
    let seconds = (pcm.len() / 2) as f64 / f64::from(rate.max(1));
    Synthesized {
        rate,
        words: estimate_words(text, seconds),
        pcm: base64::engine::general_purpose::STANDARD.encode(pcm),
        timings: WordTimings::Estimated,
        speed_applied,
    }
}

/// Spreads the words of `text` over its audio by length, with longer pauses after punctuation
/// (T3's `estimateWordTimings`).
pub fn estimate_words(text: &str, seconds: f64) -> Vec<SpeechWord> {
    let mut words = Vec::new();
    let mut start = None;
    let mut count = 0usize;
    let mut last = '\0';
    let mut spans: Vec<(usize, usize, char)> = Vec::new();
    for (index, c) in text.chars().enumerate() {
        count = index + 1;
        if c.is_whitespace() {
            if let Some(from) = start.take() {
                spans.push((from, index, last));
            }
        } else {
            if start.is_none() {
                start = Some(index);
            }
            last = c;
        }
    }
    if let Some(from) = start {
        spans.push((from, count, last));
    }
    let weights: Vec<f64> = spans
        .iter()
        .map(|(from, to, last)| {
            let pause = if ".!?\u{3002}\u{FF01}\u{FF1F}".contains(*last) {
                4.0
            } else if ",;:\u{FF0C}\u{3001}\u{FF1B}\u{FF1A}".contains(*last) {
                2.0
            } else {
                0.0
            };
            (to - from) as f64 + 1.0 + pause
        })
        .collect();
    let total: f64 = weights.iter().sum();
    if total <= 0.0 {
        return words;
    }
    let mut elapsed = 0.0;
    for ((from, to, _), weight) in spans.into_iter().zip(weights) {
        let start_seconds = elapsed / total * seconds;
        elapsed += weight;
        words.push(SpeechWord {
            start: from,
            end: to,
            start_seconds,
            end_seconds: elapsed / total * seconds,
        });
    }
    words
}

/// ElevenLabs' stream: one JSON object a line, each with base64 PCM and the alignment of the
/// characters it speaks.
fn elevenlabs_audio(text: &str, body: &[u8]) -> Option<Synthesized> {
    let mut pcm = Vec::new();
    let mut aligner = Aligner::new(text);
    for line in String::from_utf8_lossy(body).lines() {
        if line.trim().is_empty() {
            continue;
        }
        let chunk: Value = serde_json::from_str(line).ok()?;
        if let Some(audio) = chunk["audio_base64"].as_str() {
            pcm.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(audio)
                    .ok()?,
            );
        }
        if let Some(alignment) = chunk.get("alignment").filter(|a| a.is_object()) {
            aligner.push(alignment);
        }
    }
    let seconds = (pcm.len() / 2) as f64 / f64::from(ELEVENLABS_RATE);
    let (words, matched) = aligner.finish();
    let (words, timings) = if matched && !words.is_empty() {
        (words, WordTimings::Provider)
    } else {
        (estimate_words(text, seconds), WordTimings::Estimated)
    };
    Some(Synthesized {
        rate: ELEVENLABS_RATE,
        pcm: base64::engine::general_purpose::STANDARD.encode(pcm),
        words,
        timings,
        // Eleven v4 has no speed setting, so the player speeds up every model alike.
        speed_applied: false,
    })
}

/// T3's `alignedWords`: turns streamed character alignment for `text` into words. Once the
/// characters stop matching `text` no more words come, since a wrong highlight is worse than
/// none.
struct Aligner {
    text: Vec<char>,
    offset: usize,
    matching: bool,
    open: Option<SpeechWord>,
    voiced: bool,
    words: Vec<SpeechWord>,
}

fn rounded(seconds: f64) -> f64 {
    (seconds * 1000.0).round() / 1000.0
}

impl Aligner {
    fn new(text: &str) -> Self {
        Self {
            text: text.chars().collect(),
            offset: 0,
            matching: true,
            open: None,
            voiced: false,
            words: Vec::new(),
        }
    }

    fn close(&mut self) {
        // Emoji are aligned with zero duration because they are not spoken.
        if let Some(word) = self.open.take()
            && self.voiced
        {
            self.words.push(word);
        }
        self.voiced = false;
    }

    fn push(&mut self, alignment: &Value) {
        let (Some(characters), Some(starts), Some(ends)) = (
            alignment["characters"].as_array(),
            alignment["character_start_times_seconds"].as_array(),
            alignment["character_end_times_seconds"].as_array(),
        ) else {
            return;
        };
        for (index, character) in characters.iter().enumerate() {
            if !self.matching {
                return;
            }
            let character: Vec<char> = character.as_str().unwrap_or_default().chars().collect();
            let start = starts.get(index).and_then(Value::as_f64);
            let end = ends.get(index).and_then(Value::as_f64);
            let (Some(start), Some(end)) = (start, end) else {
                self.matching = false;
                self.open = None;
                return;
            };
            if character.is_empty() || !self.text[self.offset..].starts_with(&character) {
                self.matching = false;
                self.open = None;
                return;
            }
            if character.iter().all(|c| c.is_whitespace()) {
                self.close();
            } else {
                let word = match self.open.take() {
                    Some(open) => SpeechWord {
                        start: open.start,
                        end: self.offset + character.len(),
                        start_seconds: if self.voiced {
                            open.start_seconds
                        } else {
                            rounded(start)
                        },
                        end_seconds: if end == start {
                            open.end_seconds
                        } else {
                            rounded(end)
                        },
                    },
                    None => SpeechWord {
                        start: self.offset,
                        end: self.offset + character.len(),
                        start_seconds: rounded(start),
                        end_seconds: rounded(end),
                    },
                };
                self.open = Some(word);
                if end > start {
                    self.voiced = true;
                }
            }
            self.offset += character.len();
        }
    }

    /// The words, and whether the alignment covered all of the text.
    fn finish(mut self) -> (Vec<SpeechWord>, bool) {
        let matched = self.matching && self.offset == self.text.len();
        if matched {
            self.close();
        }
        (self.words, matched)
    }
}

#[cfg(test)]
mod tests;
