//! The speakers, through rodio.

use std::num::NonZero;

use crate::platform::{AudioOutput, AudioPlay, SpokenText};

struct Speakers(rodio::MixerDeviceSink);

struct Playing {
    player: rodio::Player,
}

/// Headless runs of read aloud (`OCHRE_READ_ALOUD_FAKE`): a made-up voice and speakers that make no
/// sound, so nothing is ever heard.
pub(super) fn speech_fake() -> bool {
    std::env::var_os("OCHRE_READ_ALOUD_FAKE").is_some()
}

/// A silent spoken text: every word lasts `OCHRE_READ_ALOUD_FAKE_WORD_MS` (30 s unless set), so a
/// script finds the first word lit however long it takes.
pub(super) fn fake_speech(text: &str) -> SpokenText {
    let word_seconds = std::env::var("OCHRE_READ_ALOUD_FAKE_WORD_MS")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(30_000.0)
        / 1000.0;
    let rate = 8_000u32;
    let mut words = Vec::new();
    let mut start = None;
    let chars: Vec<char> = text.chars().collect();
    for (index, c) in chars
        .iter()
        .copied()
        .chain(std::iter::once(' '))
        .enumerate()
    {
        if c.is_whitespace() {
            if let Some(from) = start.take() {
                let n = words.len() as f64;
                words.push(ochre_wire::read_aloud::SpeechWord {
                    start: from,
                    end: index,
                    start_seconds: n * word_seconds,
                    end_seconds: (n + 1.0) * word_seconds,
                });
            }
        } else if start.is_none() {
            start = Some(index);
        }
    }
    let seconds = words.len() as f64 * word_seconds;
    SpokenText {
        rate,
        samples: vec![0.0; (seconds * f64::from(rate)) as usize],
        words,
    }
}

/// Speakers that play nothing and finish when the sound would have.
struct SilentSpeakers;

struct SilentPlay {
    state: std::sync::Mutex<(Option<std::time::Instant>, std::time::Duration)>,
    length: std::time::Duration,
}

impl AudioOutput for SilentSpeakers {
    fn start(&self, samples: Vec<f32>, rate: u32, paused: bool) -> Box<dyn AudioPlay> {
        Box::new(SilentPlay {
            state: std::sync::Mutex::new((
                (!paused).then(std::time::Instant::now),
                std::time::Duration::ZERO,
            )),
            length: std::time::Duration::from_secs_f64(
                samples.len() as f64 / f64::from(rate.max(1)),
            ),
        })
    }
}

impl AudioPlay for SilentPlay {
    fn finished(&self) -> bool {
        let Ok(state) = self.state.lock() else {
            return true;
        };
        state.1 + state.0.map(|s| s.elapsed()).unwrap_or_default() >= self.length
    }

    fn pause(&self) {
        if let Ok(mut state) = self.state.lock()
            && let Some(since) = state.0.take()
        {
            state.1 += since.elapsed();
        }
    }

    fn resume(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.0.get_or_insert_with(std::time::Instant::now);
        }
    }

    fn stop(&self) {
        if let Ok(mut state) = self.state.lock() {
            *state = (None, self.length);
        }
    }
}

pub(super) fn open() -> Option<Box<dyn AudioOutput>> {
    if speech_fake() {
        return Some(Box::new(SilentSpeakers));
    }
    if !ochre_voice::capture::sound_reachable() {
        return None;
    }
    let mut device = rodio::DeviceSinkBuilder::open_default_sink().ok()?;
    device.log_on_drop(false);
    Some(Box::new(Speakers(device)))
}

impl AudioOutput for Speakers {
    fn start(&self, samples: Vec<f32>, rate: u32, paused: bool) -> Box<dyn AudioPlay> {
        let source = rodio::buffer::SamplesBuffer::new(
            NonZero::<u16>::MIN,
            NonZero::<u32>::new(rate).unwrap_or(NonZero::<u32>::MIN),
            samples,
        );
        let player = rodio::Player::connect_new(self.0.mixer());
        if paused {
            player.pause();
        }
        player.append(source);
        Box::new(Playing { player })
    }
}

impl AudioPlay for Playing {
    fn finished(&self) -> bool {
        self.player.empty()
    }

    fn pause(&self) {
        self.player.pause();
    }

    fn resume(&self) {
        self.player.play();
    }

    fn stop(&self) {
        self.player.stop();
    }
}
