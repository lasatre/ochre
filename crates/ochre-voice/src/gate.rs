//! Silence filtering with an energy gate.
//!
//! T3 scores 32 ms frames with the Silero VAD model and keeps the speech with its hysteresis
//! (`createSpeechAudio` in `audio.ts`): speech starts after 60 ms of voiced frames and keeps the
//! 450 ms before it, and holds for 450 ms after the last voiced frame. Ochre keeps that logic and
//! replaces Silero's score with a loudness test against the recording's own noise floor, so no
//! second model has to be downloaded.

use crate::SAMPLE_RATE;

/// Silero's frame: 512 samples at 16 kHz.
pub const FRAME: usize = 512;

const RATE: usize = SAMPLE_RATE as usize;
/// 450 ms of audio before a confirmed start is kept.
const PREFILL: usize = (450 * RATE).div_ceil(1000 * FRAME);
/// A start needs 60 ms of voiced frames.
const ONSET: usize = (60 * RATE).div_ceil(1000 * FRAME);
/// Speech holds 450 ms after its last voiced frame.
const TAIL: usize = (450 * RATE).div_ceil(1000 * FRAME);

/// The quietest level that can count as speech; below it a room is silent.
const FLOOR: f32 = 0.004;
/// How far above the recording's noise floor a frame must be.
const MARGIN: f32 = 2.5;

fn rms(frame: &[f32]) -> f32 {
    (frame.iter().map(|s| s * s).sum::<f32>() / frame.len().max(1) as f32).sqrt()
}

/// Which frames are voiced: louder than the recording's noise floor (its 10th-percentile level).
pub fn voiced_frames(samples: &[f32]) -> Vec<bool> {
    let levels: Vec<f32> = samples.chunks(FRAME).map(rms).collect();
    if levels.is_empty() {
        return Vec::new();
    }
    let mut sorted = levels.clone();
    sorted.sort_by(f32::total_cmp);
    let noise = sorted[sorted.len() / 10];
    let threshold = FLOOR.max(noise * MARGIN);
    levels.iter().map(|level| *level > threshold).collect()
}

/// T3's keep rule over frame scores: which frames survive.
pub fn kept_frames(voiced: &[bool]) -> Vec<bool> {
    let mut keep = vec![false; voiced.len()];
    let (mut in_speech, mut onset_count, mut hangover) = (false, 0usize, 0usize);
    for (i, &voice) in voiced.iter().enumerate() {
        if !in_speech && voice {
            onset_count += 1;
            if onset_count >= ONSET {
                in_speech = true;
                hangover = TAIL;
                onset_count = 0;
                for slot in keep.iter_mut().take(i + 1).skip(i.saturating_sub(PREFILL)) {
                    *slot = true;
                }
            }
        } else if in_speech && voice {
            hangover = TAIL;
            keep[i] = true;
        } else if in_speech && hangover > 0 {
            hangover -= 1;
            keep[i] = true;
        } else {
            in_speech = false;
            onset_count = 0;
        }
    }
    // A very short utterance stopped before its onset confirmed is kept (T3's `final` take).
    if onset_count > 0 {
        let from = voiced.len().saturating_sub(1 + PREFILL);
        for slot in keep.iter_mut().skip(from) {
            *slot = true;
        }
    }
    keep
}

/// The speech of `samples` with the silence cut out. Empty when nothing was said.
pub fn filter_silence(samples: &[f32]) -> Vec<f32> {
    let keep = kept_frames(&voiced_frames(samples));
    samples
        .chunks(FRAME)
        .zip(keep)
        .filter_map(|(frame, kept)| kept.then_some(frame))
        .flatten()
        .copied()
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn tone(frames: usize, amplitude: f32) -> Vec<f32> {
        (0..frames * FRAME)
            .map(|i| (i as f32 * 0.3).sin() * amplitude)
            .collect()
    }

    fn hiss(frames: usize) -> Vec<f32> {
        // A cheap deterministic noise at about -50 dBFS.
        let mut seed = 12345u32;
        (0..frames * FRAME)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((seed >> 16) as f32 / 65_535.0 - 0.5) * 0.004
            })
            .collect()
    }

    #[test]
    fn silence_alone_keeps_nothing() {
        assert!(filter_silence(&vec![0.0; 16_000]).is_empty());
        assert!(filter_silence(&hiss(40)).is_empty());
    }

    #[test]
    fn speech_is_kept_with_a_margin_and_the_rest_is_cut() {
        let mut audio = hiss(100);
        let start = audio.len();
        audio.extend(tone(20, 0.3));
        audio.extend(hiss(100));
        let kept = filter_silence(&audio);
        let speech = 20 * FRAME;
        assert!(kept.len() > speech, "kept {}", kept.len());
        // Prefill and tail add up to about 900 ms around the speech, no more.
        assert!(
            kept.len() < speech + (PREFILL + TAIL + 2) * FRAME,
            "kept {}",
            kept.len()
        );
        assert!(audio.len() > kept.len() + 50 * FRAME);
        let _ = start;
    }

    #[test]
    fn a_blip_shorter_than_the_onset_is_not_speech() {
        let mut audio = hiss(60);
        audio.extend(tone(1, 0.3));
        audio.extend(hiss(60));
        let voiced = voiced_frames(&audio);
        let keep = kept_frames(&voiced);
        // One voiced frame is under the 60 ms onset (two frames): nothing before it is kept.
        assert!(!keep[..55].iter().any(|k| *k));
    }

    #[test]
    fn a_short_utterance_at_the_very_end_is_kept() {
        let mut audio = hiss(60);
        audio.extend(tone(1, 0.3));
        let kept = filter_silence(&audio);
        assert!(!kept.is_empty());
    }

    #[test]
    fn hysteresis_constants_follow_t3() {
        assert_eq!(FRAME, 512);
        assert_eq!(PREFILL, 15);
        assert_eq!(ONSET, 2);
        assert_eq!(TAIL, 15);
    }

    #[test]
    fn a_pause_inside_speech_shorter_than_the_tail_stays() {
        let mut audio = tone(10, 0.3);
        audio.extend(vec![0.0; 5 * FRAME]);
        audio.extend(tone(10, 0.3));
        let kept = filter_silence(&audio);
        assert_eq!(kept.len(), audio.len());
    }
}
