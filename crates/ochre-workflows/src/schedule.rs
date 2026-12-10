//! When schedule triggers are due.

use chrono::{Datelike, NaiveDate, TimeZone, Utc};

/// A run this late is skipped, not run (T3's missed fixed-time grace).
pub const MISSED_GRACE_MS: i64 = 10 * 60_000;

fn local_ms(date: NaiveDate, hour: u32, minute: u32, offset_secs: i32) -> Option<i64> {
    let naive = date.and_hms_opt(hour, minute, 0)?;
    Some(Utc.from_utc_datetime(&naive).timestamp_millis() - i64::from(offset_secs) * 1000)
}

/// The first time of day after `after_ms`, on a listed weekday (0 is Sunday; none is every
/// day), in the zone `offset_secs` east of UTC.
pub fn next_daily(
    after_ms: i64,
    hour: u32,
    minute: u32,
    weekdays: &[u8],
    offset_secs: i32,
) -> Option<i64> {
    let local = Utc
        .timestamp_millis_opt(after_ms + i64::from(offset_secs) * 1000)
        .single()?;
    let mut date = local.date_naive();
    for _ in 0..9 {
        let day = date.weekday().num_days_from_sunday() as u8;
        if weekdays.is_empty() || weekdays.contains(&day) {
            let at = local_ms(date, hour, minute, offset_secs)?;
            if at > after_ms {
                return Some(at);
            }
        }
        date = date.succ_opt()?;
    }
    None
}

pub fn iso(ms: i64) -> String {
    Utc.timestamp_millis_opt(ms)
        .single()
        .map(|t| t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .unwrap_or_default()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn next_daily_skips_to_the_next_listed_day() {
        // 2026-12-10 is a Thursday (4). 09:00 UTC is 1,795,..; compute from a known instant.
        let thursday_noon = Utc
            .with_ymd_and_hms(2026, 12, 10, 12, 0, 0)
            .single()
            .map(|t| t.timestamp_millis())
            .unwrap_or_default();
        let next = next_daily(thursday_noon, 9, 0, &[], 0).unwrap();
        assert_eq!(iso(next), "2026-12-11T09:00:00.000Z");
        // Mondays only.
        let monday = next_daily(thursday_noon, 9, 0, &[1], 0).unwrap();
        assert_eq!(iso(monday), "2026-12-14T09:00:00.000Z");
        // A zone five hours behind UTC: 09:00 local is 14:00 UTC.
        let behind = next_daily(thursday_noon, 9, 0, &[], -5 * 3600).unwrap();
        assert_eq!(iso(behind), "2026-12-10T14:00:00.000Z");
    }
}
