//! Mono mixing, the low-pass resampler to 16 kHz and the level meter, as T3's capture worklet
//! has them (`pcmResampler.ts`, `pcmWorklet.ts`).

use crate::SAMPLE_RATE;

/// Low-pass before downsampling, keeping filter and sample phase across capture blocks.
pub struct Resampler {
    coefficients: Vec<f64>,
    history: Vec<f32>,
    position: usize,
    phase: f64,
    ratio: f64,
    previous: f32,
}

impl Resampler {
    /// `None` for a rate of zero. A slower microphone, such as a Bluetooth headset on its 8 kHz
    /// call profile, is interpolated up instead of refused (T3 #52677).
    pub fn new(rate: u32) -> Option<Self> {
        if rate == 0 {
            return None;
        }
        let taps = if rate <= SAMPLE_RATE { 1 } else { 63 };
        let middle = (taps as f64 - 1.0) / 2.0;
        let cutoff = 7_200.0 / f64::from(rate);
        let mut coefficients = vec![0.0; taps];
        for (i, slot) in coefficients.iter_mut().enumerate() {
            let x = i as f64 - middle;
            let sinc = if x == 0.0 {
                2.0 * cutoff
            } else {
                (2.0 * std::f64::consts::PI * cutoff * x).sin() / (std::f64::consts::PI * x)
            };
            let window = if middle == 0.0 {
                1.0
            } else {
                0.54 - 0.46 * (std::f64::consts::PI * i as f64 / middle).cos()
            };
            *slot = sinc * window;
        }
        let sum: f64 = coefficients.iter().sum();
        for c in &mut coefficients {
            *c /= sum;
        }
        Some(Self {
            history: vec![0.0; taps],
            coefficients,
            position: 0,
            // The first interpolated sample lands on the first input sample.
            phase: if rate < SAMPLE_RATE { 1.0 } else { 0.0 },
            ratio: f64::from(rate) / f64::from(SAMPLE_RATE),
            previous: 0.0,
        })
    }

    pub fn push(&mut self, samples: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity((samples.len() as f64 / self.ratio) as usize + 1);
        if self.ratio < 1.0 {
            for &sample in samples {
                while self.phase <= 1.0 {
                    let value = f64::from(self.previous)
                        + (f64::from(sample) - f64::from(self.previous)) * self.phase;
                    out.push(value.clamp(-1.0, 1.0) as f32);
                    self.phase += self.ratio;
                }
                self.phase -= 1.0;
                self.previous = sample;
            }
            return out;
        }
        let len = self.history.len();
        for &sample in samples {
            self.history[self.position] = sample;
            self.phase += 1.0;
            if self.phase >= self.ratio {
                self.phase -= self.ratio;
                let mut value = 0.0f64;
                for (tap, c) in self.coefficients.iter().enumerate() {
                    let index = (self.position + len - tap) % len;
                    value += f64::from(self.history[index]) * c;
                }
                out.push(value.clamp(-1.0, 1.0) as f32);
            }
            self.position = (self.position + 1) % len;
        }
        out
    }

    /// The filter's tail once the input has ended.
    pub fn flush(&mut self) -> Vec<f32> {
        if self.coefficients.len() == 1 {
            return Vec::new();
        }
        let tail = vec![0.0; self.history.len() - 1];
        self.push(&tail)
    }
}

/// Interleaved frames to one channel, the average of the channels.
pub fn mix_to_mono(frames: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return frames.to_vec();
    }
    frames
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect()
}

/// T3's meter: the RMS of 50 ms of audio times four, smoothed (fast attack, slow release).
pub struct Meter {
    rate: f64,
    energy: f64,
    count: usize,
    level: f64,
}

impl Meter {
    pub fn new(rate: u32) -> Self {
        Self {
            rate: f64::from(rate),
            energy: 0.0,
            count: 0,
            level: 0.0,
        }
    }

    /// Feeds mono samples; returns each new level (one per 50 ms of audio).
    pub fn push(&mut self, mono: &[f32]) -> Vec<f32> {
        let window = (self.rate / 20.0) as usize;
        let mut levels = Vec::new();
        for &sample in mono {
            self.energy += f64::from(sample) * f64::from(sample);
            self.count += 1;
            if self.count >= window {
                let target = ((self.energy / self.count as f64).sqrt() * 4.0).min(1.0);
                let constant = if target > self.level { 0.075 } else { 0.2 };
                let decay = (-(self.count as f64) / self.rate / constant).exp();
                self.level = target + (self.level - target) * decay;
                levels.push(self.level as f32);
                self.energy = 0.0;
                self.count = 0;
            }
        }
        levels
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn sine(rate: u32, hz: f64, seconds: f64) -> Vec<f32> {
        (0..(f64::from(rate) * seconds) as usize)
            .map(|i| {
                (2.0 * std::f64::consts::PI * hz * i as f64 / f64::from(rate)).sin() as f32 * 0.5
            })
            .collect()
    }

    #[test]
    fn a_slow_microphone_is_interpolated_up() {
        let mut resampler = Resampler::new(8_000).unwrap();
        let out = resampler.push(&[0.0, 1.0, 0.0, -1.0]);
        // The first output is the first input; each later gap is split in two.
        assert_eq!(out, vec![0.0, 0.5, 1.0, 0.5, 0.0, -0.5, -1.0]);
        assert!(Resampler::new(0).is_none());
    }

    #[test]
    fn downsamples_48k_to_16k_keeping_a_tone() {
        let mut resampler = Resampler::new(48_000).unwrap();
        let mut out = resampler.push(&sine(48_000, 440.0, 1.0));
        out.extend(resampler.flush());
        assert!((out.len() as i64 - 16_000).abs() <= 64, "{}", out.len());
        // The middle of the signal keeps its amplitude (the filter's edges ramp).
        let middle = &out[4_000..12_000];
        let peak = middle.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!((peak - 0.5).abs() < 0.03, "peak {peak}");
    }

    #[test]
    fn a_tone_above_the_new_nyquist_is_filtered_out() {
        let mut resampler = Resampler::new(48_000).unwrap();
        let out = resampler.push(&sine(48_000, 12_000.0, 0.5));
        let peak = out[1_000..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak < 0.02, "peak {peak}");
    }

    #[test]
    fn block_boundaries_do_not_change_the_output() {
        let input = sine(44_100, 300.0, 0.5);
        let mut whole = Resampler::new(44_100).unwrap();
        let expected = whole.push(&input);
        let mut parts = Resampler::new(44_100).unwrap();
        let mut got = Vec::new();
        for block in input.chunks(333) {
            got.extend(parts.push(block));
        }
        assert_eq!(expected, got);
    }

    #[test]
    fn sixteen_k_passes_through_unchanged() {
        let input = sine(16_000, 200.0, 0.1);
        let mut resampler = Resampler::new(16_000).unwrap();
        assert_eq!(resampler.push(&input).len(), input.len());
        assert!(resampler.flush().is_empty());
    }

    #[test]
    fn stereo_is_averaged() {
        assert_eq!(mix_to_mono(&[1.0, 0.0, 0.5, 0.5], 2), vec![0.5, 0.5]);
        assert_eq!(mix_to_mono(&[0.3, 0.4], 1), vec![0.3, 0.4]);
    }

    #[test]
    fn meter_rises_fast_and_falls_slowly() {
        let mut meter = Meter::new(16_000);
        let loud = meter.push(&vec![0.5; 16_000 / 20 * 4]);
        assert_eq!(loud.len(), 4);
        assert!(loud.windows(2).all(|w| w[1] >= w[0]));
        assert!(loud[3] > 0.8);
        let quiet = meter.push(&vec![0.0; 16_000 / 20 * 2]);
        assert!(quiet[0] < loud[3] && quiet[0] > 0.4, "{quiet:?}");
        assert!(quiet[1] < quiet[0]);
    }

    #[test]
    fn meter_is_capped_at_one() {
        let mut meter = Meter::new(16_000);
        let levels = meter.push(&vec![1.0; 16_000]);
        assert!(levels.iter().all(|l| *l <= 1.0));
    }
}
