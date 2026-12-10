//! A real model on real (synthesized) speech. Ignored by default: it downloads a model from
//! Hugging Face. Run with
//! `OCHRE_VOICE_SMOKE_DIR=<scratch folder with speech.wav> cargo test -p ochre-voice --test local_smoke -- --ignored --nocapture`.
//! `speech.wav` is any 16-bit mono WAV of someone saying "hello world, this is a test".

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use ochre_voice::dictation::Backend;
use ochre_voice::models::{self, Progress, Store};
use ochre_voice::options::TranscriptionOptions;
use ochre_voice::resample::Resampler;
use ochre_voice::whisper::{Acceleration, Engine, Local};

#[test]
#[ignore = "downloads a model and needs a speech.wav"]
fn tiny_english_hears_the_speech() {
    let dir = std::path::PathBuf::from(
        std::env::var("OCHRE_VOICE_SMOKE_DIR").expect("OCHRE_VOICE_SMOKE_DIR"),
    );
    let (rate, samples) =
        ochre_voice::wav::decode(&std::fs::read(dir.join("speech.wav")).expect("speech.wav"))
            .expect("a mono 16-bit WAV");
    let mut resampler = Resampler::new(rate).expect("a usable rate");
    let mut audio = resampler.push(&samples);
    audio.extend(resampler.flush());

    let store = Store::new(dir.join("models"));
    let model = models::find("ggml-tiny.en").expect("catalog entry");
    let progress = Progress::default();
    store
        .download(&model, &progress)
        .expect("the pinned file downloads and verifies");

    let local = Local {
        engine: Arc::new(Engine::default()),
        store,
        model,
        acceleration: Acceleration::Cpu,
    };
    let cancel = AtomicBool::new(false);
    local.prepare(&cancel).expect("loads");
    let options = TranscriptionOptions {
        language: "en".into(),
        ..Default::default()
    };
    let text = local
        .transcribe(&audio, &options, &cancel)
        .expect("transcribes");
    println!("heard: {text:?}");
    let lower = text.to_lowercase();
    assert!(
        lower.contains("hello") && lower.contains("test"),
        "heard {text:?}"
    );
}
