//! T3's host-pressure dismissals (`client-runtime/hostPressureDismissals.ts`) for one machine:
//! which severe kinds the sidebar notice shows, and what hiding it remembers. A timed hide lasts
//! until its time; "until it clears" covers one episode, so the problem returning, or a gap
//! nobody watched, shows it again.

use serde::{Deserialize, Serialize};

use crate::host_resources::{Level, Pressure};

/// T3's `HOST_PRESSURE_KINDS`: most actionable first, since memory and disk failures end turns
/// and overload only slows them.
pub const KINDS: [&str; 4] = ["memory", "disk", "cpu", "io"];

const HOUR_MS: u64 = 60 * 60 * 1000;

/// One kind's warning, hidden on this device (T3's `HostPressureDismissal`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dismissal {
    pub kind: String,
    /// The episode's `severe_since`.
    pub since: Option<u64>,
    /// When it may show again, in epoch ms; none hides it until the episode ends.
    pub until: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hide {
    UntilClear,
    Hour,
    Tomorrow,
}

fn level_of(p: &Pressure, kind: &str) -> Level {
    match kind {
        "memory" => p.memory,
        "disk" => p.disk,
        "cpu" => p.cpu,
        _ => p.io,
    }
}

fn episode(p: &Pressure, kind: &str) -> Option<u64> {
    p.severe_since.get(kind).copied()
}

/// Only severe pressure earns a warning: a machine that is merely busy is working as intended.
pub fn severe_kinds(p: &Pressure) -> Vec<&'static str> {
    KINDS
        .into_iter()
        .filter(|k| level_of(p, k) == Level::Severe)
        .collect()
}

/// Severe kinds not hidden.
pub fn shown_kinds(dismissals: &[Dismissal], p: &Pressure, now: u64) -> Vec<&'static str> {
    severe_kinds(p)
        .into_iter()
        .filter(|kind| {
            !dismissals.iter().any(|d| {
                d.kind == *kind
                    && match d.until {
                        None => d.since == episode(p, kind),
                        Some(until) => now < until,
                    }
            })
        })
        .collect()
}

/// 9:00 the next local day, the default "Tomorrow" snooze.
fn tomorrow_morning(now: u64) -> u64 {
    use chrono::{Duration, Local, TimeZone};
    let Some(at) = Local.timestamp_millis_opt(now as i64).single() else {
        return now + 24 * HOUR_MS;
    };
    let next = (at.date_naive() + Duration::days(1))
        .and_hms_opt(9, 0, 0)
        .and_then(|t| Local.from_local_datetime(&t).earliest());
    next.map_or(now + 24 * HOUR_MS, |t| t.timestamp_millis() as u64)
}

/// Hides the kinds the notice displayed, dropping hides that have expired. `shown` is what the
/// notice showed, not recomputed: a hide expiring between render and press would otherwise hide
/// a kind the user never saw.
pub fn hide(
    dismissals: &[Dismissal],
    shown: &[&str],
    p: &Pressure,
    how: Hide,
    now: u64,
) -> Vec<Dismissal> {
    let added: Vec<Dismissal> = shown
        .iter()
        .map(|kind| {
            let since = episode(p, kind);
            Dismissal {
                kind: (*kind).to_owned(),
                since,
                until: match how {
                    Hide::Tomorrow => Some(tomorrow_morning(now)),
                    Hide::Hour => Some(now + HOUR_MS),
                    Hide::UntilClear if since.is_none() => Some(now + HOUR_MS),
                    Hide::UntilClear => None,
                },
            }
        })
        .collect();
    let mut kept: Vec<Dismissal> = dismissals
        .iter()
        .filter(|d| !added.iter().any(|a| a.kind == d.kind))
        .filter(|d| d.until.is_none_or(|until| now < until))
        .cloned()
        .collect();
    kept.extend(added);
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn severe(kinds: &[(&'static str, u64)]) -> Pressure {
        let mut p = Pressure::default();
        let mut since = BTreeMap::new();
        for (kind, at) in kinds {
            match *kind {
                "memory" => p.memory = Level::Severe,
                "disk" => p.disk = Level::Severe,
                "cpu" => p.cpu = Level::Severe,
                _ => p.io = Level::Severe,
            }
            since.insert(*kind, *at);
        }
        p.severe_since = since;
        p
    }

    #[test]
    fn only_severe_kinds_show_most_actionable_first() {
        let mut p = severe(&[("io", 1), ("memory", 1), ("disk", 1)]);
        p.cpu = Level::Elevated;
        assert_eq!(shown_kinds(&[], &p, 5), ["memory", "disk", "io"]);
        assert!(shown_kinds(&[], &Pressure::default(), 5).is_empty());
    }

    #[test]
    fn until_it_clears_covers_one_episode() {
        let p = severe(&[("disk", 1_000)]);
        let hidden = hide(&[], &["disk"], &p, Hide::UntilClear, 2_000);
        assert_eq!(hidden[0].until, None);
        assert!(shown_kinds(&hidden, &p, 3_000_000).is_empty());
        // The problem cleared and returned: a new episode shows again.
        let again = severe(&[("disk", 9_000_000)]);
        assert_eq!(shown_kinds(&hidden, &again, 9_000_001), ["disk"]);
    }

    #[test]
    fn a_timed_hide_returns_when_it_is_due() {
        let p = severe(&[("memory", 1_000)]);
        let hidden = hide(&[], &["memory"], &p, Hide::Hour, 10_000);
        assert!(shown_kinds(&hidden, &p, 10_000 + HOUR_MS - 1).is_empty());
        assert_eq!(shown_kinds(&hidden, &p, 10_000 + HOUR_MS), ["memory"]);
        let tomorrow = hide(&[], &["memory"], &p, Hide::Tomorrow, 10_000);
        let until = tomorrow[0].until.unwrap_or(0);
        assert!(until > 10_000 + 3 * HOUR_MS && until <= 10_000 + 34 * HOUR_MS);
        assert!(shown_kinds(&tomorrow, &p, 10_000 + HOUR_MS).is_empty());
    }

    #[test]
    fn hiding_one_kind_leaves_the_others_and_drops_expired_hides() {
        let p = severe(&[("memory", 1), ("disk", 1)]);
        let first = hide(&[], &["memory"], &p, Hide::UntilClear, 100);
        assert_eq!(shown_kinds(&first, &p, 200), ["disk"]);
        let old = vec![Dismissal {
            kind: "io".into(),
            since: Some(1),
            until: Some(50),
        }];
        let next = hide(&old, &["disk"], &p, Hide::Hour, 100);
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].kind, "disk");
        // Hiding again replaces the earlier hide of that kind.
        let again = hide(&next, &["disk"], &p, Hide::UntilClear, 200);
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].until, None);
    }

    #[test]
    fn free_space_rounds_up_coarsely() {
        use crate::host_resources::round_coarsely;
        assert_eq!(round_coarsely(0), 0);
        let gib = 1024u64 * 1024 * 1024;
        let r = round_coarsely(3 * gib + 12_345);
        assert!(r >= 3 * gib + 12_345 && r <= 3 * gib + gib / 4);
        assert_eq!(round_coarsely(r), r);
    }
}
