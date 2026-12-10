//! Voice input settings (T3's `voiceMicrophones`, `voiceShortcutMode`, `speech*` settings and
//! `cloudSpeechCredentials`) and the secrets cloud keys live in. The audio, the models and the
//! dictation itself are `ochre-voice`; cleanup runs through the text generation model in
//! `source_control`.

use ochre_core::ProviderKind;
use ochre_voice::cleanup::DEFAULT_PROMPT;
use ochre_voice::cloud::Provider;
use ochre_voice::mic::Entry;
use ochre_voice::models::DEFAULT_MODEL_ID;
use ochre_voice::shortcut::Mode;
use ochre_voice::whisper::{Acceleration, Unload};
use ochre_voice::words::CustomWord;
use serde::{Deserialize, Serialize};

/// Where audio goes (T3's "Transcribe with"). Nothing is recorded until one is chosen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Destination {
    #[default]
    Off,
    /// A Whisper model on this computer.
    Local,
    Cloud {
        provider: Provider,
        /// OpenRouter's model; the other two have one fixed model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
}

/// T3's `speechPostProcessingPrompt`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CleanupPrompt {
    pub custom: bool,
    pub custom_instructions: String,
}

impl CleanupPrompt {
    /// The instructions cleanup sends (T3: custom ones when set, else the built-in).
    pub fn instructions(&self) -> String {
        let custom = self.custom_instructions.trim();
        if self.custom && !custom.is_empty() {
            custom.to_owned()
        } else {
            DEFAULT_PROMPT.to_owned()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceSettings {
    pub destination: Destination,
    /// T3's `voiceMicrophones`: the priority list.
    pub microphones: Vec<Entry>,
    pub shortcut_mode: Mode,
    /// T3's `speechModelId`.
    pub model_id: String,
    pub acceleration: Acceleration,
    pub unload: Unload,
    /// T3's `speechLanguage`: `auto` or a language code.
    pub language: String,
    pub translate_to_english: bool,
    /// T3's `speechCustomWords`: your dictionary.
    pub custom_words: Vec<CustomWord>,
    /// T3's `speechProjectCustomWords`: the dictionary every project shares (a project can have
    /// its own, see `ProjectOverrides::speech_words`).
    pub project_words: Vec<CustomWord>,
    pub silence_filtering: bool,
    /// T3's `speechStreaming`: a live preview while recording.
    pub streaming: bool,
    pub remove_filler_words: bool,
    /// T3's transcript cleanup consent: off by default.
    pub cleanup: bool,
    pub cleanup_prompt: CleanupPrompt,
    /// T3's `speechCorrectionWord`.
    pub correction_word: String,
    /// T3's `speechPostProcessingModelSelection`: a model of its own for cleanup; `None` uses
    /// the text generation model.
    pub cleanup_model: Option<(ProviderKind, String)>,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            destination: Destination::Off,
            microphones: Vec::new(),
            shortcut_mode: Mode::Auto,
            model_id: DEFAULT_MODEL_ID.into(),
            acceleration: Acceleration::Auto,
            unload: Unload::default(),
            language: "auto".into(),
            translate_to_english: false,
            custom_words: Vec::new(),
            project_words: Vec::new(),
            silence_filtering: true,
            streaming: true,
            remove_filler_words: true,
            cleanup: false,
            cleanup_prompt: CleanupPrompt::default(),
            correction_word: String::new(),
            cleanup_model: None,
        }
    }
}

/// The secret a provider's API key is stored under (T3's `cloudSpeechCredentials`).
pub fn key_name(provider: Provider) -> String {
    format!("cloud-speech-{}", provider.id())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn dictation_is_off_until_a_destination_is_chosen() {
        let settings = VoiceSettings::default();
        assert_eq!(settings.destination, Destination::Off);
        assert!(settings.silence_filtering && settings.remove_filler_words && settings.streaming);
        assert!(!settings.cleanup);
        assert_eq!(settings.model_id, DEFAULT_MODEL_ID);
    }

    #[test]
    fn settings_survive_a_round_trip_and_old_files_still_load() {
        let mut settings = VoiceSettings {
            destination: Destination::Cloud {
                provider: Provider::OpenRouter,
                model: Some("openai/whisper-1".into()),
            },
            shortcut_mode: Mode::Hold,
            ..Default::default()
        };
        settings.custom_words.push(CustomWord {
            term: "Ochre".into(),
            aliases: vec!["oker".into()],
        });
        let json = serde_json::to_string(&settings).unwrap();
        assert_eq!(
            serde_json::from_str::<VoiceSettings>(&json).unwrap(),
            settings
        );
        assert_eq!(
            serde_json::from_str::<VoiceSettings>("{}").unwrap(),
            VoiceSettings::default()
        );
        let cloud: Destination =
            serde_json::from_str(r#"{"kind":"cloud","provider":"xai"}"#).unwrap();
        assert_eq!(
            cloud,
            Destination::Cloud {
                provider: Provider::Xai,
                model: None
            }
        );
    }

    #[test]
    fn custom_instructions_win_only_when_chosen_and_nonempty() {
        let mut prompt = CleanupPrompt::default();
        assert_eq!(prompt.instructions(), DEFAULT_PROMPT);
        prompt.custom_instructions = "  Be terse.  ".into();
        assert_eq!(prompt.instructions(), DEFAULT_PROMPT);
        prompt.custom = true;
        assert_eq!(prompt.instructions(), "Be terse.");
        prompt.custom_instructions = "   ".into();
        assert_eq!(prompt.instructions(), DEFAULT_PROMPT);
    }

    #[test]
    fn keys_have_a_secret_each() {
        assert_eq!(key_name(Provider::OpenAi), "cloud-speech-openai");
        assert_eq!(key_name(Provider::Xai), "cloud-speech-xai");
        assert_eq!(key_name(Provider::OpenRouter), "cloud-speech-openrouter");
    }

    #[test]
    fn a_projects_dictionary_replaces_the_shared_one_for_that_project_only() {
        let mut settings = crate::settings::Settings::default();
        let word = |t: &str| CustomWord {
            term: t.into(),
            aliases: vec![],
        };
        settings.voice.project_words = vec![word("Shared")];
        settings.project_overrides.insert(
            "p1".into(),
            crate::settings::ProjectOverrides {
                speech_words: Some(vec![word("Own")]),
                ..Default::default()
            },
        );
        assert_eq!(
            settings.for_project("p1").voice.project_words,
            vec![word("Own")]
        );
        assert_eq!(
            settings.for_project("p2").voice.project_words,
            vec![word("Shared")]
        );
        assert_eq!(settings.voice.project_words, vec![word("Shared")]);
    }
}
