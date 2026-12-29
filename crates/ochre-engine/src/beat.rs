//! One rhythm for everything that looks for news every so often.
//!
//! Timers that each count from their own start wake the processor one by one, all day. These wait
//! for the next multiple of their step since the process started, so they wake together.

use std::sync::OnceLock;
use std::time::Duration;

use tokio::time::Instant;

/// Waits for the next beat of `step`, which is at most `step` away.
pub async fn next(step: Duration) {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = *START.get_or_init(Instant::now);
    tokio::time::sleep_until(start + after(start.elapsed(), step)).await;
}

fn after(elapsed: Duration, step: Duration) -> Duration {
    let step = step.as_millis().max(1);
    let beat = (elapsed.as_millis() / step + 1) * step;
    Duration::from_millis(u64::try_from(beat).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beats_of_different_steps_fall_together() {
        let ms = Duration::from_millis;
        assert_eq!(after(ms(0), ms(250)), ms(250));
        assert_eq!(after(ms(249), ms(250)), ms(250));
        assert_eq!(after(ms(250), ms(250)), ms(500));
        assert_eq!(after(ms(1990), ms(250)), after(ms(1990), ms(1000)));
    }
}
