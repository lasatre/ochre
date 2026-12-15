//! Voice input settings (T3's `voiceMicrophones`, `voiceShortcutMode`, `speech*` settings and
//! `cloudSpeechCredentials`) and the secrets cloud keys live in. The audio, the models and the
//! dictation itself are `ochre-voice`; cleanup runs through the text generation model in
//! `source_control`.

pub use ochre_wire::voice::{CleanupPrompt, Destination, VoiceSettings, key_name};

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use ochre_voice::cleanup::DEFAULT_PROMPT;
    use ochre_voice::cloud::Provider;
    use ochre_voice::models::DEFAULT_MODEL_ID;
    use ochre_voice::shortcut::Mode;
    use ochre_voice::words::CustomWord;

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
