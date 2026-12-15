//! Plain data of the process monitor, host load, port scanner, database notice, cleanup report and
//! trace diagnostics (ADR-033): what the Diagnostics pages show and the feeds carry.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    #[default]
    None,
    Elevated,
    Severe,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::None => "none",
            Level::Elevated => "elevated",
            Level::Severe => "severe",
        }
    }
}

/// T3's `HostPressure`, less the agent breakdown (Ochre does not put agents in control groups).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Pressure {
    pub memory: Level,
    pub cpu: Level,
    pub io: Level,
    pub disk: Level,
    /// When each severe kind became severe, in epoch milliseconds: a new time is a new episode.
    pub severe_since: BTreeMap<String, u64>,
    /// Free bytes on the fullest volume, coarsely rounded; none while disk is calm.
    pub disk_free_bytes: Option<u64>,
}

/// Up to about an eighth coarser, so ordinary growth does not change the reading every sample
/// (T3's `roundCoarsely`).
pub fn round_coarsely(bytes: u64) -> u64 {
    if bytes == 0 {
        return 0;
    }
    let step = 1u64 << (bytes.ilog2().saturating_sub(3)).max(20);
    bytes.div_ceil(step) * step
}

impl Pressure {
    /// T3's `worstHostPressureLevel` over the kinds named.
    pub fn worst(&self) -> Level {
        self.memory.max(self.cpu).max(self.io).max(self.disk)
    }
}

/// T3's `HostResourcesSnapshot`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub sampled_at_ms: u64,
    /// Share of CPU time in use, 0 to 1.
    pub cpu_utilization: Option<f64>,
    pub cpu_count: usize,
    pub available_memory_bytes: u64,
    pub total_memory_bytes: u64,
    /// Free and total bytes on the fullest volume holding Ochre's data or worktrees.
    pub disk_free_bytes: Option<u64>,
    pub disk_total_bytes: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Reading {
    pub snapshot: Snapshot,
    pub pressure: Pressure,
}

impl Reading {
    /// What a failed read says: nothing is known, nothing is stalling.
    pub fn unknown(now_ms: u64) -> Self {
        Self {
            snapshot: Snapshot {
                sampled_at_ms: now_ms,
                cpu_utilization: None,
                cpu_count: 0,
                available_memory_bytes: 0,
                total_memory_bytes: 0,
                disk_free_bytes: None,
                disk_total_bytes: None,
            },
            pressure: Pressure::default(),
        }
    }

    /// Whether a viewer would see a difference (the sample time alone is not one).
    pub fn differs(&self, other: &Reading) -> bool {
        self.pressure != other.pressure
            || Snapshot {
                sampled_at_ms: 0,
                ..self.snapshot.clone()
            } != Snapshot {
                sampled_at_ms: 0,
                ..other.snapshot.clone()
            }
    }
}

/// The topic the machine's load arrives on while a client watches it.
pub const TOPIC: &str = "host-resources";

/// What the host resources topic carries. `seq` moves with the reading, `pressure_seq` only when
/// the pressure grading did.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Feed {
    pub seq: u64,
    pub pressure_seq: u64,
    pub reading: Option<Reading>,
}
