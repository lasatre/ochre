//! Subscription limit windows as the Usage page shows them.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowKind {
    Session,
    Weekly,
    Monthly,
    Other,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitWindow {
    pub id: String,
    pub kind: WindowKind,
    pub label: String,
    /// 0..=100.
    pub used_percent: f64,
    pub resets_at: Option<i64>,
    pub window_duration_mins: Option<i64>,
}

impl LimitWindow {
    /// T3's `remainingPercent`.
    pub fn remaining(&self) -> i64 {
        (100.0 - self.used_percent.clamp(0.0, 100.0)).round() as i64
    }

    /// How much of the window's time has passed (T3's `elapsedShare`).
    pub fn elapsed(&self, now: i64) -> Option<f64> {
        let len = self.window_duration_mins? as f64 * 60_000.0;
        let left = (self.resets_at? - now) as f64;
        (len > 0.0).then(|| ((len - left) / len).clamp(0.0, 1.0))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Unavailable {
    Unsupported,
    ProbeFailed,
}

/// One provider's limits.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub checked_at: i64,
    pub windows: Vec<LimitWindow>,
    pub zero_spend_cap: bool,
    pub email: Option<String>,
    pub plan: Option<String>,
    /// A page that shows the usage, when the provider has one.
    pub external_usage: Option<(String, String)>,
    pub unavailable: Option<(Unavailable, Option<String>)>,
}

impl Limits {
    /// T3's `limitsNotice`: why no windows show.
    pub fn notice(&self) -> Option<String> {
        match &self.unavailable {
            Some((Unavailable::Unsupported, m)) => Some(
                m.clone()
                    .unwrap_or_else(|| "This account has no subscription limits.".into()),
            ),
            Some((Unavailable::ProbeFailed, m)) if self.windows.is_empty() => {
                Some(m.clone().unwrap_or_else(|| "Could not read limits.".into()))
            }
            _ if self.windows.is_empty() => Some("No limits reported.".into()),
            _ => None,
        }
    }
}

/// A failed read keeps the last good windows (T3's `resolveUsageLimitsAfterProbe`).
pub fn after_probe(previous: Option<&Limits>, next: Limits) -> Limits {
    match (previous, &next.unavailable) {
        (Some(prev), Some((Unavailable::ProbeFailed, _))) if !prev.windows.is_empty() => Limits {
            unavailable: next.unavailable.clone(),
            ..prev.clone()
        },
        _ => next,
    }
}

/// `d h`, `h m` or `m` (T3's `formatDuration`).
pub fn duration(ms: i64) -> String {
    let m = ms.max(0) / 60_000;
    let (d, h, m) = (m / 1440, m / 60 % 24, m % 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        // Time still left under a minute counts as a minute: a countdown never reads "0m" early.
        format!("{}m", if ms > 0 { m.max(1) } else { 0 })
    }
}

/// "resets in 2h 5m" (T3's `formatResetsIn`, full style).
pub fn resets_in(w: &LimitWindow, now: i64) -> Option<String> {
    let at = w.resets_at?;
    Some(if at <= now {
        "resets now".into()
    } else if at - now < 60_000 {
        "Resets momentarily".into()
    } else {
        format!("resets in {}", duration(at - now))
    })
}
