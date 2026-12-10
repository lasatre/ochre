//! A microphone and a transcriber that need no hardware, for tests and for headless checks of
//! the interface (`OCHRE_VOICE_FAKE=1`): the source plays a scripted waveform, the backend
//! says a fixed sentence. Never used unless asked for.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use crate::dictation::{AudioEvent, AudioSource, Backend, Failure, SourceError};
use crate::options::TranscriptionOptions;

/// The level of the `n`th 50 ms block of the scripted waveform: a slow swell with a faster
/// ripple, between 0.05 and 1.
pub fn level(n: usize) -> f32 {
    let t = n as f32;
    (0.5 + 0.35 * (t * 0.21).sin() + 0.15 * (t * 0.9).sin()).clamp(0.05, 1.0)
}

/// The microphones a fake setup reports.
pub fn microphones() -> Vec<crate::mic::Microphone> {
    ["Fake microphone", "Fake headset"]
        .iter()
        .enumerate()
        .map(|(i, label)| crate::mic::Microphone {
            id: format!("fake-{}", i + 1),
            label: (*label).to_owned(),
        })
        .collect()
}

/// A microphone that "hears" the scripted waveform until stopped.
#[derive(Default)]
pub struct FakeSource {
    stop: Option<Arc<AtomicBool>>,
}

impl AudioSource for FakeSource {
    fn start(&mut self, _device: Option<&str>) -> Result<Receiver<AudioEvent>, SourceError> {
        self.stop();
        let (tx, rx) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        self.stop = Some(stop.clone());
        std::thread::spawn(move || {
            // A burst first, so a snapshot taken a moment after the start already has bars.
            for n in 0..24 {
                let _ = tx.send(AudioEvent::Level(level(n)));
            }
            let mut n = 24;
            while !stop.load(Ordering::SeqCst) {
                let loud = level(n);
                if tx.send(AudioEvent::Level(loud)).is_err() {
                    break;
                }
                // 50 ms of audio at 16 kHz, as loud as the level says.
                let block: Vec<f32> = (0..800)
                    .map(|i| (i as f32 * 0.4).sin() * loud * 0.25)
                    .collect();
                if tx.send(AudioEvent::Samples(block)).is_err() {
                    break;
                }
                n += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        Ok(rx)
    }

    fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, Ordering::SeqCst);
        }
    }
}

impl Drop for FakeSource {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A transcriber that always hears `text`, after `delay`.
pub struct FakeBackend {
    pub text: String,
    pub delay: Duration,
}

impl Backend for FakeBackend {
    fn locale(&self, options: &TranscriptionOptions) -> String {
        options.language.clone()
    }

    fn prepare(&self, _: &AtomicBool) -> Result<(), Failure> {
        Ok(())
    }

    fn transcribe(
        &self,
        _: &[f32],
        _: &TranscriptionOptions,
        cancel: &AtomicBool,
    ) -> Result<String, Failure> {
        let mut waited = Duration::ZERO;
        while waited < self.delay && !cancel.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(20));
            waited += Duration::from_millis(20);
        }
        Ok(self.text.clone())
    }

    fn can_preview(&self, _: &TranscriptionOptions) -> bool {
        true
    }

    fn preview(&self, samples: &[f32], _: &TranscriptionOptions, _: &AtomicBool) -> Option<String> {
        // The words so far: one more word every half second of audio.
        let words: Vec<&str> = self.text.split_whitespace().collect();
        let shown = (samples.len() / 8_000).min(words.len());
        Some(words[..shown].join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scripted_waveform_stays_in_range_and_moves() {
        let levels: Vec<f32> = (0..200).map(level).collect();
        assert!(levels.iter().all(|l| (0.05..=1.0).contains(l)));
        let (lo, hi) = levels
            .iter()
            .fold((1.0f32, 0.0f32), |(lo, hi), l| (lo.min(*l), hi.max(*l)));
        assert!(hi - lo > 0.4, "{lo} {hi}");
    }

    #[test]
    fn the_fake_source_sends_levels_and_audio_until_stopped() {
        let mut source = FakeSource::default();
        let rx = source.start(None).expect("starts");
        let mut levels = 0;
        let mut samples = 0;
        let deadline = std::time::Instant::now() + Duration::from_millis(400);
        while std::time::Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(AudioEvent::Level(_)) => levels += 1,
                Ok(AudioEvent::Samples(block)) => samples += block.len(),
                _ => {}
            }
        }
        source.stop();
        assert!(levels >= 24, "{levels}");
        assert!(samples >= 800, "{samples}");
    }

    #[test]
    fn the_fake_backend_says_its_sentence_and_previews_word_by_word() {
        let backend = FakeBackend {
            text: "hello from the fake microphone".into(),
            delay: Duration::ZERO,
        };
        let none = AtomicBool::new(false);
        assert_eq!(
            backend
                .transcribe(&[0.0; 10], &Default::default(), &none)
                .expect("text"),
            "hello from the fake microphone"
        );
        assert_eq!(
            backend
                .preview(&vec![0.0; 16_000], &Default::default(), &none)
                .as_deref(),
            Some("hello from")
        );
    }
}
