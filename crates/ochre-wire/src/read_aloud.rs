//! Read aloud (T3's `readAloud.ts` contract): the settings, the speech providers and what a
//! synthesis returns. Pure data; the system voice is the window's machine (`Platform`), the
//! hosted providers run on the host with the key it holds (ADR-033), like cloud transcription.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Who speaks (T3's `READ_ALOUD_LABELS`). T3's local models are not ported: Windows' own voices
/// need no download.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum ReadAloudProvider {
    #[default]
    Off,
    System,
    Xai,
    OpenRouter,
    ElevenLabs,
}

impl ReadAloudProvider {
    pub const ALL: [ReadAloudProvider; 5] = [
        ReadAloudProvider::Off,
        ReadAloudProvider::System,
        ReadAloudProvider::Xai,
        ReadAloudProvider::OpenRouter,
        ReadAloudProvider::ElevenLabs,
    ];

    pub fn id(self) -> &'static str {
        match self {
            ReadAloudProvider::Off => "off",
            ReadAloudProvider::System => "system",
            ReadAloudProvider::Xai => "xai",
            ReadAloudProvider::OpenRouter => "openrouter",
            ReadAloudProvider::ElevenLabs => "elevenlabs",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id)
    }

    /// T3's `READ_ALOUD_LABELS`.
    pub fn label(self) -> &'static str {
        match self {
            ReadAloudProvider::Off => "Off",
            ReadAloudProvider::System => "System voices",
            ReadAloudProvider::Xai => "Grok TTS",
            ReadAloudProvider::OpenRouter => "OpenRouter",
            ReadAloudProvider::ElevenLabs => "ElevenLabs",
        }
    }

    /// T3's `CLOUD_SPEECH_PROVIDER_NAMES`.
    pub fn company(self) -> &'static str {
        match self {
            ReadAloudProvider::Xai => "xAI",
            other => other.label(),
        }
    }

    /// A hosted API: the text goes to the host, which has the key.
    pub fn is_cloud(self) -> bool {
        matches!(
            self,
            ReadAloudProvider::Xai | ReadAloudProvider::OpenRouter | ReadAloudProvider::ElevenLabs
        )
    }

    /// The secret holding the API key. Grok and OpenRouter share the key saved for dictation.
    pub fn key_name(self) -> Option<String> {
        self.is_cloud()
            .then(|| format!("cloud-speech-{}", self.id()))
    }
}

/// The speeds the player offers, within [`MIN_SPEED`]..=[`MAX_SPEED`] (T3's `READ_ALOUD_SPEEDS`).
pub const READ_ALOUD_SPEEDS: [f32; 4] = [0.75, 1.0, 1.25, 1.5];
pub const MIN_SPEED: f32 = 0.7;
pub const MAX_SPEED: f32 = 1.5;

/// T3's `ReadAloudSettings`, kept in the voice settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadAloudSettings {
    pub provider: ReadAloudProvider,
    /// The hosted model; empty uses the provider's default.
    pub model: String,
    /// The voice; empty uses the provider's (or the machine's) default.
    pub voice: String,
    pub speed: f32,
    /// `auto` or a language code.
    pub language: String,
    pub skip_code_blocks: bool,
}

impl Default for ReadAloudSettings {
    fn default() -> Self {
        Self {
            provider: ReadAloudProvider::Off,
            model: String::new(),
            voice: String::new(),
            speed: 1.0,
            language: "auto".into(),
            skip_code_blocks: true,
        }
    }
}

impl ReadAloudSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// The longest text one synthesis takes (T3's `SPEECH_SYNTHESIS_MAX_TEXT`).
pub const SYNTHESIS_MAX_TEXT: usize = 32_000;

/// Where a word's timing comes from (T3's `ReadAloudWordTimings`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WordTimings {
    /// The provider timestamps each word.
    Provider,
    /// The voice reports where each word starts.
    Boundary,
    /// The words are spread over the audio by length.
    Estimated,
}

/// A spoken word: offsets are characters of the request text, times are seconds into its audio.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpeechWord {
    pub start: usize,
    pub end: usize,
    pub start_seconds: f64,
    pub end_seconds: f64,
}

/// One hosted model and its voices.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechModel {
    pub id: String,
    pub name: String,
    pub voices: Vec<String>,
    /// Display names for voices whose ids are opaque.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub voice_names: BTreeMap<String, String>,
}

/// `speech_catalog`: what a hosted provider offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechCatalogRequest {
    pub provider: ReadAloudProvider,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeechCatalog {
    pub default_model: String,
    pub models: Vec<SpeechModel>,
    /// Why the catalog could not be read (a missing key, no network).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `speech_synthesize`: one piece of text (at most [`SYNTHESIS_MAX_TEXT`] characters).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpeechSynthesize {
    pub provider: ReadAloudProvider,
    pub text: String,
    pub model: String,
    pub voice: String,
    pub speed: f32,
    pub language: String,
}

/// The audio of one piece: mono 16-bit little-endian PCM in base64, and when each word is said.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Synthesized {
    pub rate: u32,
    pub pcm: String,
    pub words: Vec<SpeechWord>,
    pub timings: WordTimings,
    /// The provider already spoke at the asked speed; otherwise the player speeds the audio up.
    pub speed_applied: bool,
}

/// A system voice of the machine that plays the audio.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemVoice {
    pub id: String,
    pub name: String,
    pub language: String,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn settings_default_to_off_and_survive_missing_fields() {
        let settings: ReadAloudSettings = serde_json::from_str(r#"{"provider":"xai"}"#).unwrap();
        assert_eq!(settings.provider, ReadAloudProvider::Xai);
        assert_eq!(settings.speed, 1.0);
        assert!(settings.skip_code_blocks);
        assert_eq!(
            ReadAloudSettings::default().provider,
            ReadAloudProvider::Off
        );
    }

    #[test]
    fn hosted_providers_share_dictation_keys() {
        assert_eq!(
            ReadAloudProvider::Xai.key_name().as_deref(),
            Some("cloud-speech-xai")
        );
        assert_eq!(
            crate::voice::key_name(crate::voice::CloudProvider::OpenRouter),
            ReadAloudProvider::OpenRouter.key_name().unwrap()
        );
        assert_eq!(ReadAloudProvider::System.key_name(), None);
    }
}
