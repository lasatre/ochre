//! Plain data of the process monitor, host load, port scanner, database notice, cleanup report and
//! trace diagnostics (ADR-033): what the Diagnostics pages show and the feeds carry.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CleanupOutcome {
    Removed,
    Kept,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CleanupTrigger {
    Automatic,
    Manual,
}

/// One worktree the sweep looked at (T3's `StorageCleanupReportEntry`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupEntry {
    pub outcome: CleanupOutcome,
    pub reason: String,
    pub path: String,
    pub project_path: Option<String>,
    /// The thread it belongs to; `None` for a folder no thread uses.
    pub thread_title: Option<String>,
    pub bytes: Option<u64>,
}

/// What one sweep did (T3's `StorageCleanupReport`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupReport {
    pub trigger: CleanupTrigger,
    pub finished_at: ochre_core::Millis,
    pub entries: Vec<CleanupEntry>,
    /// Entries past the report's limit.
    pub omitted: usize,
    pub removed: usize,
    pub kept: usize,
    pub failed: usize,
    pub bytes_freed: u64,
}
