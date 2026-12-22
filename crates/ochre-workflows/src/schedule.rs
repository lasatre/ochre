//! When schedule triggers are due.

use chrono::{Datelike, NaiveDate, TimeZone, Utc};

/// A run this late is skipped, not run (T3's missed fixed-time grace).
pub const MISSED_GRACE_MS: i64 = 10 * 60_000;
const DAY_MS: i64 = 24 * 3_600_000;

/// That time of day on `date`, by the offsets in force around it. A time the clock skips comes
/// an hour late; of one that comes twice, the first.
fn local_ms(
    date: NaiveDate,
    hour: u32,
    minute: u32,
    offset_at: &dyn Fn(i64) -> i32,
) -> Option<i64> {
    let wall = Utc
        .from_utc_datetime(&date.and_hms_opt(hour, minute, 0)?)
        .timestamp_millis();
    let before = offset_at(wall - DAY_MS);
    [before, offset_at(wall + DAY_MS)]
        .into_iter()
        .filter_map(|offset| {
            let at = wall - i64::from(offset) * 1000;
            (offset_at(at) == offset).then_some(at)
        })
        .min()
        .or(Some(wall - i64::from(before) * 1000))
}

/// The first time of day after `after_ms`, on a listed weekday (0 is Sunday; none is every
/// day), in the zone whose seconds east of UTC `offset_at` gives for a time.
pub fn next_daily(
    after_ms: i64,
    hour: u32,
    minute: u32,
    weekdays: &[u8],
    offset_at: &dyn Fn(i64) -> i32,
) -> Option<i64> {
    let local = Utc
        .timestamp_millis_opt(after_ms + i64::from(offset_at(after_ms)) * 1000)
        .single()?;
    let mut date = local.date_naive();
    for _ in 0..9 {
        let day = date.weekday().num_days_from_sunday() as u8;
        if weekdays.is_empty() || weekdays.contains(&day) {
            let at = local_ms(date, hour, minute, offset_at)?;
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
        let next = next_daily(thursday_noon, 9, 0, &[], &|_| 0).unwrap();
        assert_eq!(iso(next), "2026-12-11T09:00:00.000Z");
        // Mondays only.
        let monday = next_daily(thursday_noon, 9, 0, &[1], &|_| 0).unwrap();
        assert_eq!(iso(monday), "2026-12-14T09:00:00.000Z");
        // A zone five hours behind UTC: 09:00 local is 14:00 UTC.
        let behind = next_daily(thursday_noon, 9, 0, &[], &|_| -5 * 3600).unwrap();
        assert_eq!(iso(behind), "2026-12-10T14:00:00.000Z");
    }

    #[test]
    fn a_daily_time_follows_the_clock_changes() {
        let ms = |text: &str| {
            chrono::DateTime::parse_from_rfc3339(text)
                .unwrap()
                .timestamp_millis()
        };
        // New York in 2026.
        let (spring, autumn) = (ms("2026-03-08T07:00:00Z"), ms("2026-11-01T06:00:00Z"));
        let zone = move |at: i64| {
            if (spring..autumn).contains(&at) {
                -4 * 3600
            } else {
                -5 * 3600
            }
        };
        let runs = |hour, minute, from: &str| {
            let first = next_daily(ms(from), hour, minute, &[], &zone).unwrap();
            let second = next_daily(first, hour, minute, &[], &zone).unwrap();
            [iso(first), iso(second)].map(|t| t[5..16].to_owned())
        };
        assert_eq!(
            runs(9, 0, "2026-03-07T12:00:00Z"),
            ["03-07T14:00", "03-08T13:00"]
        );
        // 02:30 does not exist on 8 March, and 01:30 comes twice on 1 November.
        assert_eq!(
            runs(2, 30, "2026-03-07T12:00:00Z"),
            ["03-08T07:30", "03-09T06:30"]
        );
        assert_eq!(
            runs(1, 30, "2026-10-31T12:00:00Z"),
            ["11-01T05:30", "11-02T06:30"]
        );
    }
}
