//! Playing speech faster without raising its pitch. A voice that cannot speak at the chosen
//! speed itself (T3's `speedAppliedByProvider`) is stretched here: overlap-add of frames chosen
//! by waveform similarity (WSOLA), which keeps speech clear up to 1.5 times.

/// `samples` played `factor` times as fast (`factor` above 1 is shorter) at the same pitch.
pub(crate) fn stretch(samples: &[f32], rate: u32, factor: f32) -> Vec<f32> {
    let frame = ((rate as f32 * 0.030) as usize).max(64) & !1;
    if !factor.is_finite() || (factor - 1.0).abs() < 0.01 || samples.len() < frame * 4 {
        return samples.to_vec();
    }
    let hop_out = frame / 2;
    let hop_in = hop_out as f32 * factor;
    let tolerance = (rate as f32 * 0.012) as isize;
    let window: Vec<f32> = (0..frame)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * (i as f32 + 0.5) / frame as f32).cos())
        .collect();
    let capacity = (samples.len() as f32 / factor) as usize + frame * 2;
    let mut out = vec![0.0f32; capacity];
    let mut weight = vec![0.0f32; capacity];
    let mut add = |out_at: usize, from: usize| {
        for (i, w) in window.iter().enumerate() {
            let at = out_at + i;
            if at < out.len() && from + i < samples.len() {
                out[at] += samples[from + i] * w;
                weight[at] += w;
            }
        }
    };
    add(0, 0);
    let mut previous = 0usize;
    let mut frames = 1usize;
    loop {
        let nominal = (frames as f32 * hop_in) as isize;
        if nominal + frame as isize + tolerance >= samples.len() as isize {
            break;
        }
        // What the previous frame would have played next, which the new frame should continue.
        let wanted = previous + hop_out;
        let mut best = (nominal.max(0) as usize, f32::MIN);
        let mut candidate = (nominal - tolerance).max(0);
        while candidate <= nominal + tolerance {
            let from = candidate as usize;
            if from + frame > samples.len() || wanted + frame > samples.len() {
                break;
            }
            let score: f32 = (0..frame)
                .step_by(4)
                .map(|i| samples[from + i] * samples[wanted + i])
                .sum();
            if score > best.1 {
                best = (from, score);
            }
            candidate += 2;
        }
        add(frames * hop_out, best.0);
        previous = best.0;
        frames += 1;
    }
    let used = ((frames - 1) * hop_out + frame).min(out.len());
    out.truncate(used);
    for (sample, w) in out.iter_mut().zip(weight) {
        if w > 1e-3 {
            *sample /= w;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crossings(samples: &[f32]) -> usize {
        samples
            .windows(2)
            .filter(|p| (p[0] < 0.0) != (p[1] < 0.0))
            .count()
    }

    #[test]
    fn faster_speech_is_shorter_and_keeps_its_pitch() {
        let rate = 16_000;
        let tone: Vec<f32> = (0..rate * 2)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / rate as f32).sin() * 0.5)
            .collect();
        for factor in [1.25f32, 1.5] {
            let fast = stretch(&tone, rate, factor);
            let ratio = fast.len() as f32 / (tone.len() as f32 / factor);
            assert!((0.93..1.07).contains(&ratio), "{factor}: {ratio}");
            // A tone's pitch is its zero crossings a second: speeding by resampling would raise it.
            let per_second = crossings(&fast) as f32 / (fast.len() as f32 / rate as f32);
            assert!((per_second - 880.0).abs() < 45.0, "{factor}: {per_second}");
            assert!(fast.iter().all(|s| s.abs() <= 0.55));
        }
    }

    #[test]
    fn a_neutral_factor_or_a_tiny_clip_comes_back_as_it_was() {
        let clip = vec![0.25f32; 100];
        assert_eq!(stretch(&clip, 16_000, 1.5), clip);
        let long = vec![0.1f32; 40_000];
        assert_eq!(stretch(&long, 16_000, 1.0), long);
    }
}
