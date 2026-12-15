//! Plain data of the process monitor, host load, port scanner, database notice, cleanup report and
//! trace diagnostics (ADR-033): what the Diagnostics pages show and the feeds carry.

use serde::{Deserialize, Serialize};

pub const MAX_HISTORY_WINDOW_MS: u64 = 60 * 60_000;

/// T3 gives every descendant of the server `server-child` and the server itself `server`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProcessCategory {
    Server,
    ServerChild,
}

/// One row of the live process tree (T3's `ResourceTelemetryProcess`). A process is identified by
/// its pid and start time, so a reused pid is a different process.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessEntry {
    pub pid: u32,
    pub start_time_ms: u64,
    /// The parent shown in the tree: the real one, or the owner when that parent is gone.
    pub ppid: u32,
    pub child_pids: Vec<u32>,
    pub depth: u32,
    pub name: String,
    pub command: String,
    pub status: String,
    pub category: ProcessCategory,
    pub cpu_percent: f64,
    pub cpu_time_ms: u64,
    pub resident_bytes: u64,
    pub peak_resident_bytes: u64,
    pub virtual_bytes: u64,
    pub io_read_bytes: u64,
    pub io_write_bytes: u64,
    pub io_read_bytes_per_second: f64,
    pub io_write_bytes_per_second: f64,
    pub run_time_ms: u64,
    pub first_seen_ms: u64,
}

impl ProcessEntry {
    /// T3's `formatProcessName`: the name, or the command's first token without its folders.
    pub fn display_name(&self) -> String {
        if !self.name.trim().is_empty() {
            return self.name.clone();
        }
        let first = self.command.split_whitespace().next().unwrap_or("");
        let first = first.trim_matches(|c| c == '"' || c == '\'');
        first
            .rsplit(['/', '\\'])
            .find(|part| !part.is_empty())
            .unwrap_or(first)
            .to_owned()
    }
}

/// T3's `ResourceTelemetryAggregate` over every process.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Aggregate {
    pub process_count: usize,
    pub current_cpu_percent: f64,
    /// CPU time observed while monitoring, not since each process started.
    pub cpu_time_ms: u64,
    pub current_rss_bytes: u64,
    pub peak_rss_bytes: u64,
    pub io_read_bytes: u64,
    pub io_write_bytes: u64,
    pub io_read_bytes_per_second: f64,
    pub io_write_bytes_per_second: f64,
    pub process_starts: u64,
    pub process_exits: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessSnapshot {
    pub sampled_at_ms: u64,
    /// 0 when nobody is watching: samples are taken on request.
    pub sample_interval_ms: u64,
    pub owner_pid: u32,
    pub processes: Vec<ProcessEntry>,
    pub total: Aggregate,
    /// Why the list may be incomplete.
    pub note: Option<String>,
}

/// T3's `ResourceTelemetryHistoryBucket`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryBucket {
    pub started_at_ms: u64,
    pub ended_at_ms: u64,
    pub avg_cpu_percent: f64,
    pub max_cpu_percent: f64,
    pub max_rss_bytes: u64,
    pub io_read_bytes: u64,
    pub io_write_bytes: u64,
    pub max_process_count: usize,
}

/// T3's `ResourceTelemetryProcessSummary`: one process over the window.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessSummary {
    pub pid: u32,
    pub start_time_ms: u64,
    pub ppid: u32,
    pub depth: u32,
    pub name: String,
    pub command: String,
    pub category: ProcessCategory,
    pub first_seen_ms: u64,
    pub last_seen_ms: u64,
    pub current_cpu_percent: f64,
    pub avg_cpu_percent: f64,
    pub max_cpu_percent: f64,
    pub cpu_time_ms: u64,
    pub current_rss_bytes: u64,
    pub peak_rss_bytes: u64,
    pub io_read_bytes: u64,
    pub io_write_bytes: u64,
    pub sample_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct History {
    pub read_at_ms: u64,
    pub window_ms: u64,
    pub bucket_ms: u64,
    pub sample_interval_ms: u64,
    pub retained_sample_count: usize,
    pub buckets: Vec<HistoryBucket>,
    pub top_processes: Vec<ProcessSummary>,
}

/// T3's `normalizeResourceTelemetryHistoryInput`.
pub fn normalize_window(window_ms: u64, bucket_ms: u64) -> (u64, u64) {
    let window = window_ms.clamp(1_000, MAX_HISTORY_WINDOW_MS);
    (window, bucket_ms.clamp(1_000, window))
}

/// T3's `ServerProcessSignal`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ProcessSignal {
    Interrupt,
    Kill,
}

impl ProcessSignal {
    /// T3's names.
    pub fn name(self) -> &'static str {
        match self {
            Self::Interrupt => "SIGINT",
            Self::Kill => "SIGKILL",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "int" | "sigint" | "interrupt" => Some(Self::Interrupt),
            "kill" | "sigkill" => Some(Self::Kill),
            _ => None,
        }
    }
}

/// T3's `ServerSignalProcessResult`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignalResult {
    pub pid: u32,
    pub signal: String,
    pub signaled: bool,
    pub message: Option<String>,
}

/// T3's `ResourceTelemetrySourceStatus`, as far as one in-process sampler has them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Starting,
    Healthy,
    /// A reading came back incomplete.
    Degraded,
    /// Nobody can read the process list.
    Unavailable,
    /// Someone is watching but no reading has come in lately.
    Stopped,
}

impl Status {
    /// T3's `shouldShowResourceMonitorRetry`.
    pub fn needs_retry(self) -> bool {
        matches!(self, Self::Degraded | Self::Unavailable | Self::Stopped)
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::Unavailable => "unavailable",
            Self::Stopped => "stopped",
        }
    }
}

/// What the Diagnostics page shows of the sampler.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    pub status: Status,
    /// How long the last reading took.
    pub collection_micros: u64,
    /// Times "Retry monitor" restarted the sampler.
    pub restarts: u64,
}

/// The topic the process monitor's readings arrive on while a client watches it.
pub const TOPIC: &str = "process-monitor";

/// What the process monitor topic carries: the latest reading and the sampler's health. `seq`
/// moves when the reading does.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Feed {
    pub seq: u64,
    pub snapshot: Option<ProcessSnapshot>,
    pub health: Health,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryParams {
    pub window_ms: u64,
    pub bucket_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalParams {
    pub pid: u32,
    pub start_time_ms: u64,
    pub signal: ProcessSignal,
}
