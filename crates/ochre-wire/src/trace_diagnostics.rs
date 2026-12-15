//! Plain data of the process monitor, host load, port scanner, database notice, cleanup report and
//! trace diagnostics (ADR-033): what the Diagnostics pages show and the feeds carry.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TraceErrorKind {
    TraceFileNotFound,
    TraceFileReadFailed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceError {
    pub kind: TraceErrorKind,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpanSummary {
    pub name: String,
    pub count: u64,
    pub failure_count: u64,
    pub total_duration_ms: f64,
    pub average_duration_ms: f64,
    pub max_duration_ms: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureSummary {
    pub name: String,
    pub cause: String,
    pub count: u64,
    pub last_seen_at: String,
    pub trace_id: String,
    pub span_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentFailure {
    pub name: String,
    pub cause: String,
    pub duration_ms: f64,
    pub ended_at: String,
    pub trace_id: String,
    pub span_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpanOccurrence {
    pub name: String,
    pub duration_ms: f64,
    pub ended_at: String,
    pub trace_id: String,
    pub span_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEvent {
    pub span_name: String,
    pub level: String,
    pub message: String,
    pub seen_at: String,
    pub trace_id: String,
    pub span_id: String,
}

/// T3's `ServerTraceDiagnosticsResult`; an absent `Option` is JSON null.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceDiagnostics {
    pub trace_file_path: String,
    pub scanned_file_paths: Vec<String>,
    pub read_at: String,
    pub record_count: u64,
    pub parse_error_count: u64,
    pub first_span_at: Option<String>,
    pub last_span_at: Option<String>,
    pub failure_count: u64,
    pub interruption_count: u64,
    pub slow_span_threshold_ms: u64,
    pub slow_span_count: u64,
    pub log_level_counts: std::collections::BTreeMap<String, u64>,
    pub top_spans_by_count: Vec<SpanSummary>,
    pub slowest_spans: Vec<SpanOccurrence>,
    pub common_failures: Vec<FailureSummary>,
    pub latest_failures: Vec<RecentFailure>,
    pub latest_warning_and_error_logs: Vec<LogEvent>,
    pub partial_failure: Option<bool>,
    pub error: Option<TraceError>,
}

impl TraceDiagnostics {
    /// What the page shows when the host could not be asked at all.
    pub fn failed(message: &str) -> Self {
        Self {
            trace_file_path: String::new(),
            scanned_file_paths: Vec::new(),
            read_at: String::new(),
            record_count: 0,
            parse_error_count: 0,
            first_span_at: None,
            last_span_at: None,
            failure_count: 0,
            interruption_count: 0,
            slow_span_threshold_ms: 1_000,
            slow_span_count: 0,
            log_level_counts: Default::default(),
            top_spans_by_count: Vec::new(),
            slowest_spans: Vec::new(),
            common_failures: Vec::new(),
            latest_failures: Vec::new(),
            latest_warning_and_error_logs: Vec::new(),
            partial_failure: None,
            error: Some(TraceError {
                kind: TraceErrorKind::TraceFileReadFailed,
                message: message.to_owned(),
            }),
        }
    }
}
