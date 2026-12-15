//! Cloud transcription on the host (ADR-033): a recording reaches the provider with the key the
//! host's secret store holds, so a cloud key never travels to a client. Local transcription
//! (Whisper) stays on the machine that records.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};

use ochre_voice::cloud::{Cloud, CloudBackend, Endpoints};
use ochre_voice::dictation::{Backend, ErrorAction, Failure};
use ochre_voice::options::TranscriptionOptions;
use ochre_voice::wav;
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
}
