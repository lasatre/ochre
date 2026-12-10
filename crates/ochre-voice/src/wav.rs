//! The audio file the cloud providers get: 16 kHz mono signed 16-bit WAV (T3's `wave` in
//! `CloudSpeech.ts`), and a reader for the same format.

use crate::{MAX_SAMPLES, SAMPLE_RATE};

/// Audio that cannot be transcribed (T3's `SpeechInvalidAudioError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct InvalidAudio {
    pub message: String,
}

/// T3's `decodeSpeechPcm` checks, on samples already decoded: some audio, at most five minutes,
/// every sample a finite number in [-1, 1].
pub fn validate(samples: &[f32]) -> Result<(), InvalidAudio> {
    if samples.is_empty() || samples.len() > MAX_SAMPLES {
        return Err(InvalidAudio {
            message: "audio must contain at most five minutes of 16 kHz mono Float32 PCM".into(),
        });
    }
    if samples
        .iter()
        .any(|s| !s.is_finite() || !(-1.0..=1.0).contains(s))
    {
        return Err(InvalidAudio {
            message: "audio contains an invalid PCM sample".into(),
        });
    }
    Ok(())
}

/// A sample as T3 writes it: `Math.round(sample * (sample < 0 ? 32768 : 32767))`.
fn to_i16(sample: f32) -> i16 {
    let scale = if sample < 0.0 { 32768.0 } else { 32767.0 };
    // `round` here is JavaScript's: halves go up.
    (f64::from(sample) * scale + 0.5).floor() as i16
}

/// The WAV file for `samples`: a 44-byte header, then little-endian 16-bit samples.
pub fn encode(samples: &[f32]) -> Vec<u8> {
    let data = samples.len() * 2;
    let mut out = Vec::with_capacity(44 + data);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data as u32).to_le_bytes());
    for &sample in samples {
        out.extend_from_slice(&to_i16(sample).to_le_bytes());
    }
    out
}

/// Reads the 16-bit mono PCM WAV that [`encode`] writes, at any sample rate, as `(rate, samples)`.
pub fn decode(bytes: &[u8]) -> Result<(u32, Vec<f32>), InvalidAudio> {
    let bad = |message: &str| InvalidAudio {
        message: message.to_owned(),
    };
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(bad("not a WAV file"));
    }
    let (mut rate, mut channels, mut bits) = (0u32, 0u16, 0u16);
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32::from_le_bytes([bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]])
            as usize;
        let body = at + 8;
        if id == b"fmt " && body + 16 <= bytes.len() {
            channels = u16::from_le_bytes([bytes[body + 2], bytes[body + 3]]);
            rate = u32::from_le_bytes([
                bytes[body + 4],
                bytes[body + 5],
                bytes[body + 6],
                bytes[body + 7],
            ]);
            bits = u16::from_le_bytes([bytes[body + 14], bytes[body + 15]]);
        } else if id == b"data" {
            if channels != 1 || bits != 16 || rate == 0 {
                return Err(bad("only 16-bit mono WAV is supported"));
            }
            let end = (body + size).min(bytes.len());
            let samples = bytes[body..end]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| {
                    let value = i16::from_le_bytes([pair[0], pair[1]]);
                    f32::from(value) / if value < 0 { 32768.0 } else { 32767.0 }
                })
                .collect();
            return Ok((rate, samples));
        }
        at = body + size + (size & 1);
    }
    Err(bad("the WAV file has no audio"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn header_is_the_one_t3_writes() {
        let wav = encode(&[0.0, 0.5, -0.5]);
        assert_eq!(wav.len(), 44 + 6);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()), 36 + 6);
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes(wav[16..20].try_into().unwrap()), 16);
        assert_eq!(u16::from_le_bytes(wav[20..22].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u32::from_le_bytes(wav[28..32].try_into().unwrap()), 32_000);
        assert_eq!(u16::from_le_bytes(wav[32..34].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), 16);
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 6);
    }

    #[test]
    fn samples_round_like_javascript() {
        // 0.5 * 32767 = 16383.5 rounds up; -0.5 * 32768 = -16384 exactly.
        let wav = encode(&[0.5, -0.5, 1.0, -1.0]);
        let read = |i: usize| i16::from_le_bytes(wav[44 + i * 2..46 + i * 2].try_into().unwrap());
        assert_eq!(read(0), 16384);
        assert_eq!(read(1), -16384);
        assert_eq!(read(2), 32767);
        assert_eq!(read(3), -32768);
    }

    #[test]
    fn decode_reads_what_encode_wrote() {
        let samples = [0.0, 0.25, -0.25, 1.0, -1.0];
        let (rate, back) = decode(&encode(&samples)).unwrap();
        assert_eq!(rate, 16_000);
        for (a, b) in samples.iter().zip(back) {
            assert!((a - b).abs() < 1e-4, "{a} vs {b}");
        }
    }

    #[test]
    fn validation_follows_decode_speech_pcm() {
        assert!(validate(&[]).is_err());
        assert!(validate(&[0.0, f32::NAN]).is_err());
        assert!(validate(&[0.0, 1.5]).is_err());
        assert!(validate(&vec![0.0; MAX_SAMPLES + 1]).is_err());
        assert!(validate(&vec![0.1; MAX_SAMPLES]).is_ok());
    }
}
