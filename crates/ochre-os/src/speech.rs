//! Read aloud with the machine's own voices: Windows' speech synthesis, run to audio and word
//! positions without playing anything; on Linux eSpeak NG's, where it is installed.

use ochre_wire::read_aloud::{SpeechWord, SystemVoice};

/// A text spoken: mono samples at `rate` hertz and when each word is said.
#[derive(Clone, Debug, PartialEq)]
pub struct Spoken {
    pub rate: u32,
    pub samples: Vec<f32>,
    /// Offsets are characters of the text that was spoken.
    pub words: Vec<SpeechWord>,
}

/// The voices installed on this machine.
pub fn voices() -> Vec<SystemVoice> {
    #[cfg(windows)]
    {
        crate::win::speech::voices()
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux::speech::voices()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Vec::new()
    }
}

/// Speaks `text` with the voice `voice` (empty: the machine's default) at `speed` times its
/// usual pace. Blocking for as long as the voice takes to render: call it off the UI thread.
pub fn speak(text: &str, voice: &str, speed: f32) -> Result<Spoken, String> {
    #[cfg(windows)]
    {
        crate::win::speech::speak(text, voice, speed)
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux::speech::speak(text, voice, speed)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (text, voice, speed);
        Err("This computer has no system voices.".into())
    }
}

/// The samples of a PCM WAV file, mixed to mono: its rate and samples in [-1, 1].
pub fn decode_wav(bytes: &[u8]) -> Result<(u32, Vec<f32>), String> {
    let bad = || "The voice made audio that cannot be played.".to_owned();
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(bad());
    }
    let mut at = 12;
    let (mut format, mut channels, mut rate, mut bits) = (0u16, 0u16, 0u32, 0u16);
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size =
            u32::from_le_bytes(bytes[at + 4..at + 8].try_into().map_err(|_| bad())?) as usize;
        let body = at + 8;
        let end = body.saturating_add(size).min(bytes.len());
        if id == b"fmt " && end - body >= 16 {
            let field = |from: usize, to: usize| &bytes[body + from..body + to];
            format = u16::from_le_bytes(field(0, 2).try_into().map_err(|_| bad())?);
            channels = u16::from_le_bytes(field(2, 4).try_into().map_err(|_| bad())?);
            rate = u32::from_le_bytes(field(4, 8).try_into().map_err(|_| bad())?);
            bits = u16::from_le_bytes(field(14, 16).try_into().map_err(|_| bad())?);
        } else if id == b"data" {
            if channels == 0 || rate == 0 || !(format == 1 && bits == 16) {
                return Err(bad());
            }
            let frames = bytes[body..end].chunks_exact(2 * usize::from(channels));
            let samples = frames
                .map(|frame| {
                    let sum: f32 = frame
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|s| f32::from(i16::from_le_bytes(*s)) / 32_768.0)
                        .sum();
                    sum / f32::from(channels)
                })
                .collect();
            return Ok((rate, samples));
        }
        // Chunks are padded to an even size.
        at = body.saturating_add(size).saturating_add(size & 1);
    }
    Err(bad())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn wav(channels: u16, rate: u32, samples: &[i16]) -> Vec<u8> {
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut out = b"RIFF".to_vec();
        out.extend((36 + data.len() as u32).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(channels.to_le_bytes());
        out.extend(rate.to_le_bytes());
        out.extend((rate * u32::from(channels) * 2).to_le_bytes());
        out.extend((channels * 2).to_le_bytes());
        out.extend(16u16.to_le_bytes());
        out.extend(b"data");
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    #[test]
    fn a_wav_is_read_and_mixed_to_mono() {
        let (rate, samples) = decode_wav(&wav(1, 22_050, &[0, 16_384, -32_768])).unwrap();
        assert_eq!((rate, samples), (22_050, vec![0.0, 0.5, -1.0]));
        let (_, mixed) = decode_wav(&wav(2, 8_000, &[16_384, 0, -16_384, -16_384])).unwrap();
        assert_eq!(mixed, vec![0.25, -0.5]);
        assert!(decode_wav(b"not a wav file").is_err());
    }

    /// Speech is rendered to memory with no sound; a machine with no voice is skipped.
    #[test]
    fn a_system_voice_renders_words_without_playing() {
        if voices().is_empty() {
            eprintln!("skipped: this machine has no system voices");
            return;
        }
        let text = "Hello there, world.";
        let spoken = speak(text, "", 1.0).unwrap();
        assert!(spoken.rate >= 8_000);
        assert!(spoken.samples.len() > spoken.rate as usize / 4);
        let words: Vec<String> = spoken
            .words
            .iter()
            .map(|w| text.chars().skip(w.start).take(w.end - w.start).collect())
            .collect();
        assert_eq!(words, ["Hello", "there", "world"]);
        assert!(
            spoken
                .words
                .windows(2)
                .all(|p| p[0].start_seconds <= p[1].start_seconds)
        );
        assert!(
            spoken.words[2].end_seconds
                <= spoken.samples.len() as f64 / f64::from(spoken.rate) + 0.5
        );
    }
}
