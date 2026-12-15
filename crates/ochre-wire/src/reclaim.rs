//! Plain data of the process monitor, host load, port scanner, database notice, cleanup report and
//! trace diagnostics (ADR-033): what the Diagnostics pages show and the feeds carry.

use serde::{Deserialize, Serialize};

/// A reclaim is recommended at this much unused space even when automatic shrinking is on.
pub const DATABASE_COMPACTION_RECOMMENDED_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub database_bytes: u64,
    pub reclaimable_bytes: u64,
    pub incremental_vacuum_enabled: bool,
}

/// What Settings shows about the database's freed space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseStorage {
    pub status: Status,
    /// Why the last repair started from Settings failed.
    pub failure: Option<String>,
    /// A request is waiting for the next start.
    pub requested: bool,
    pub dismissed: bool,
}

impl DatabaseStorage {
    /// Offered only on a database without automatic shrinking that holds at least 1 GiB of
    /// freed pages.
    pub fn recommended(&self) -> bool {
        should_recommend(&self.status)
    }

    /// Offline minutes the repair takes, at 30 s per GiB of live data.
    pub fn minutes(&self) -> u64 {
        reclaim_minutes(&self.status)
    }
}

pub fn should_recommend(status: &Status) -> bool {
    !status.incremental_vacuum_enabled
        && status.reclaimable_bytes >= DATABASE_COMPACTION_RECOMMENDED_BYTES
}

pub fn reclaim_minutes(status: &Status) -> u64 {
    let live = status
        .database_bytes
        .saturating_sub(status.reclaimable_bytes);
    live.div_ceil(2 * 1024 * 1024 * 1024).max(1)
}
