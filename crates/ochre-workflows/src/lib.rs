//! Ochre's workflows engine: T3's workflow scripts (TypeScript on Effect v4) run in an embedded
//! QuickJS, journaled so a restart replays a run to where it was.

pub mod db;
pub mod engine;
pub mod js;
pub mod platform;
pub mod schedule;
pub mod ts;

pub use engine::{Engine, RunFilter, StartSpec};
pub use platform::{AgentStart, AgentStatus, FakePlatform, Platform, StartError};

/// A duration as a person reads it: "2 hours", "45 minutes".
pub fn format_duration(ms: i64) -> String {
    let (n, unit) = match ms {
        m if m % 86_400_000 == 0 && m > 0 => (m / 86_400_000, "day"),
        m if m % 3_600_000 == 0 && m > 0 => (m / 3_600_000, "hour"),
        m if m % 60_000 == 0 && m > 0 => (m / 60_000, "minute"),
        m if m % 1000 == 0 && m > 0 => (m / 1000, "second"),
        m => (m, "millisecond"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}
