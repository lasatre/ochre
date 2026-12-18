//! Cloud transcription on the host (ADR-033): a recording reaches the provider with the key the
//! host's secret store holds, so a cloud key never travels to a client. Local transcription
//! (Whisper) stays on the machine that records.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};

use ochre_voice::cloud::{Cloud, CloudBackend, Endpoints};
use ochre_voice::dictation::{Backend, ErrorAction, Failure};
use ochre_voice::options::TranscriptionOptions;
use ochre_voice::speech::{Speech, SpeechError};
use ochre_voice::wav;
use ochre_wire::read_aloud::{ReadAloudProvider, SpeechCatalog, SpeechSynthesize, Synthesized};
use ochre_wire::voice::{CloudProvider, TranscribeOptions, VoiceFailure, key_name};

use crate::Ochre;

fn failure(failure: Failure) -> VoiceFailure {
    VoiceFailure {
        message: failure.message,
        settings: failure.action == Some(ErrorAction::Settings),
    }
}

fn options_of(o: TranscribeOptions) -> TranscriptionOptions {
    TranscriptionOptions {
        language: o.language,
        translate_to_english: o.translate_to_english,
        custom_words: o.custom_words,
        hints: o.hints,
        remove_filler_words: o.remove_filler_words,
        correction_word: o.correction_word,
        silence_filtering: o.silence_filtering,
    }
}

impl Ochre {
    /// The provider client the host shares: it caches OpenRouter's model catalog.
    fn voice_cloud() -> Arc<Cloud> {
        static CLOUD: OnceLock<Arc<Cloud>> = OnceLock::new();
        CLOUD
            .get_or_init(|| Arc::new(Cloud::new(Endpoints::default())))
            .clone()
    }

    fn voice_backend(&self, provider: CloudProvider, model: Option<String>) -> CloudBackend {
        let secrets = self.secrets();
        let name = key_name(provider);
        CloudBackend {
            cloud: Self::voice_cloud(),
            provider,
            model,
            read_key: Arc::new(move || secrets.get(&name).map_err(|_| ())),
        }
    }

    /// Whether `provider` is usable: a key is saved (and, for OpenRouter, a model chosen).
    /// Blocking only on the secret store.
    pub fn voice_cloud_ready(
        &self,
        provider: CloudProvider,
        model: Option<String>,
    ) -> Result<(), VoiceFailure> {
        self.voice_backend(provider, model)
            .prepare(&AtomicBool::new(false))
            .map_err(failure)
    }

    /// Sends a 16 kHz mono WAV recording to `provider` and returns the words. Blocking: it is
    /// an HTTP request of up to two minutes.
    pub fn voice_transcribe(
        &self,
        provider: CloudProvider,
        model: Option<String>,
        wav_bytes: &[u8],
        options: TranscribeOptions,
    ) -> Result<String, VoiceFailure> {
        let (_, samples) = wav::decode(wav_bytes).map_err(|e| VoiceFailure {
            message: e.message,
            settings: false,
        })?;
        self.voice_backend(provider, model)
            .transcribe(&samples, &options_of(options), &AtomicBool::new(false))
            .map_err(failure)
    }

    /// The hosted speech client the host shares.
    fn speech() -> Arc<Speech> {
        static SPEECH: OnceLock<Arc<Speech>> = OnceLock::new();
        SPEECH.get_or_init(|| Arc::new(Speech::default())).clone()
    }

    /// The reader of `provider`'s key in the host's secret store; `None` for a provider with
    /// no key.
    fn speech_key(
        &self,
        provider: ReadAloudProvider,
    ) -> Option<impl Fn() -> Result<Option<String>, ()> + use<>> {
        let name = provider.key_name()?;
        let secrets = self.secrets();
        Some(move || secrets.get(&name).map_err(|_| ()))
    }

    /// The models and voices of a hosted speech provider. Blocking: up to two requests.
    pub fn speech_catalog(&self, provider: ReadAloudProvider) -> SpeechCatalog {
        match self.speech_key(provider) {
            Some(read_key) => Self::speech().catalog(provider, &read_key),
            None => SpeechCatalog::default(),
        }
    }

    /// Speaks one piece of text with a hosted provider and returns its audio. Blocking: an HTTP
    /// request of up to two minutes.
    pub fn speech_synthesize(
        &self,
        request: SpeechSynthesize,
    ) -> Result<Synthesized, VoiceFailure> {
        let Some(read_key) = self.speech_key(request.provider) else {
            return Err(VoiceFailure {
                message: "This speech provider runs on your computer.".into(),
                settings: false,
            });
        };
        if request.text.trim().is_empty()
            || request.text.chars().count() > ochre_wire::read_aloud::SYNTHESIS_MAX_TEXT
        {
            return Err(VoiceFailure {
                message: "There is no text to read.".into(),
                settings: false,
            });
        }
        Self::speech()
            .synthesize(&request, &read_key)
            .map_err(speech_failure)
    }
}

fn speech_failure(error: SpeechError) -> VoiceFailure {
    use ochre_voice::speech::Reason;
    VoiceFailure {
        message: error.to_string(),
        settings: matches!(
            error.reason,
            Reason::MissingKey
                | Reason::UnreadableKey
                | Reason::RejectedKey
                | Reason::ModelUnavailable
        ),
    }
}
