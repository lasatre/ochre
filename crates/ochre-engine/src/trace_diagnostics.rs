//! Reads the local trace file back: T3's `TraceDiagnostics` (the Diagnostics page's aggregate,
//! `apps/server/src/diagnostics/TraceDiagnostics.ts`) and `ochre trace summary`
//! (`apps/server/src/cli/trace.ts`).

use crate::trace::backup_path;
use chrono::{DateTime, TimeZone, Utc};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::io::BufRead;
use std::path::{Path, PathBuf};

pub const SLOW_SPAN_THRESHOLD_MS: u64 = 1_000;
const TOP_LIMIT: usize = 10;
const RECENT_LIMIT: usize = 20;

/// Oldest backup first, the live file last (T3's `toRotatedTracePaths`).
pub fn rotated_paths(path: &Path, max_files: u32) -> Vec<PathBuf> {
    (1..=max_files)
        .rev()
        .map(|index| backup_path(path, index))
        .chain([path.to_owned()])
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TraceErrorKind {
    TraceFileNotFound,
    TraceFileReadFailed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TraceError {
    pub kind: TraceErrorKind,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpanSummary {
    pub name: String,
    pub count: u64,
    pub failure_count: u64,
    pub total_duration_ms: f64,
    pub average_duration_ms: f64,
    pub max_duration_ms: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureSummary {
    pub name: String,
    pub cause: String,
    pub count: u64,
    pub last_seen_at: String,
    pub trace_id: String,
    pub span_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentFailure {
    pub name: String,
    pub cause: String,
    pub duration_ms: f64,
    pub ended_at: String,
    pub trace_id: String,
    pub span_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpanOccurrence {
    pub name: String,
    pub duration_ms: f64,
    pub ended_at: String,
    pub trace_id: String,
    pub span_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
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
#[derive(Clone, Debug, PartialEq, Serialize)]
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

fn iso(ms: i64) -> String {
    Utc.timestamp_millis_opt(ms)
        .single()
        .map_or_else(String::new, |t: DateTime<Utc>| {
            t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
        })
}

/// A non-blank string (T3's `toStringValue`).
fn text(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
}

fn nano_to_ms(value: Option<&Value>) -> Option<i64> {
    let nanos: i128 = text(value)?.parse().ok()?;
    let ms = i64::try_from(nanos / 1_000_000).ok()?;
    Utc.timestamp_millis_opt(ms).single().map(|_| ms)
}

/// Keeps the `limit` best items in `order`, ties keeping the earlier one (T3's `insertBounded`).
fn insert_bounded<A>(
    items: &mut Vec<A>,
    item: A,
    limit: usize,
    order: impl Fn(&A, &A) -> std::cmp::Ordering,
) {
    if items.len() >= limit
        && items
            .last()
            .is_some_and(|last| order(&item, last) != std::cmp::Ordering::Less)
    {
        return;
    }
    items.push(item);
    items.sort_by(&order);
    items.truncate(limit);
}

#[derive(Default)]
struct SpanStats {
    count: u64,
    failure_count: u64,
    total_duration_ms: f64,
    max_duration_ms: f64,
}

pub struct Aggregator {
    slow_threshold_ms: u64,
    parse_error_count: u64,
    record_count: u64,
    failure_count: u64,
    interruption_count: u64,
    slow_span_count: u64,
    first_span_at: Option<i64>,
    last_span_at: Option<i64>,
    spans: Vec<(String, SpanStats)>,
    span_index: HashMap<String, usize>,
    failures: Vec<(FailureKey, FailureSummaryMs)>,
    failure_index: HashMap<FailureKey, usize>,
    latest_failures: Vec<(i64, RecentFailure)>,
    slowest: Vec<(i64, SpanOccurrence)>,
    logs: Vec<(i64, LogEvent)>,
    log_level_counts: std::collections::BTreeMap<String, u64>,
}

type FailureKey = (String, String);

struct FailureSummaryMs {
    count: u64,
    last_seen_ms: i64,
    trace_id: String,
    span_id: String,
}

impl Aggregator {
    pub fn new(slow_threshold_ms: u64) -> Self {
        Self {
            slow_threshold_ms,
            parse_error_count: 0,
            record_count: 0,
            failure_count: 0,
            interruption_count: 0,
            slow_span_count: 0,
            first_span_at: None,
            last_span_at: None,
            spans: Vec::new(),
            span_index: HashMap::new(),
            failures: Vec::new(),
            failure_index: HashMap::new(),
            latest_failures: Vec::new(),
            slowest: Vec::new(),
            logs: Vec::new(),
            log_level_counts: Default::default(),
        }
    }

    pub fn add_line(&mut self, line: &str) {
        if line.trim().is_empty() {
            return;
        }
        let Ok(Value::Object(parsed)) = serde_json::from_str::<Value>(line) else {
            self.parse_error_count += 1;
            return;
        };
        let name = text(parsed.get("name"));
        let trace_id = text(parsed.get("traceId"));
        let span_id = text(parsed.get("spanId"));
        let duration_ms = parsed
            .get("durationMs")
            .and_then(Value::as_f64)
            .filter(|d| d.is_finite());
        let ended_at = nano_to_ms(parsed.get("endTimeUnixNano"));
        let started_at = nano_to_ms(parsed.get("startTimeUnixNano"));
        let (Some(name), Some(trace_id), Some(span_id), Some(duration_ms), Some(ended_at)) =
            (name, trace_id, span_id, duration_ms, ended_at)
        else {
            self.parse_error_count += 1;
            return;
        };

        self.record_count += 1;
        if let Some(started) = started_at
            && self.first_span_at.is_none_or(|first| started < first)
        {
            self.first_span_at = Some(started);
        }
        if self.last_span_at.is_none_or(|last| ended_at > last) {
            self.last_span_at = Some(ended_at);
        }

        let exit = parsed.get("exit").and_then(Value::as_object);
        let exit_tag = exit.and_then(|e| text(e.get("_tag")));
        let empty = serde_json::Map::new();
        let status = parsed
            .get("status")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let attributes = parsed
            .get("attributes")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let status_code = status.get("code").and_then(Value::as_str);
        let is_failure = exit_tag == Some("Failure") || status_code == Some("2");
        let is_interrupted = exit_tag == Some("Interrupted")
            || attributes.get("effect.fiber.interrupted") == Some(&Value::Bool(true))
            || (status_code == Some("1")
                && status.get("message").and_then(Value::as_str) == Some("Interrupted"));
        if is_failure {
            self.failure_count += 1;
        }
        if is_interrupted {
            self.interruption_count += 1;
        }

        let index = *self.span_index.entry(name.to_owned()).or_insert_with(|| {
            self.spans.push((name.to_owned(), SpanStats::default()));
            self.spans.len() - 1
        });
        let stats = &mut self.spans[index].1;
        stats.count += 1;
        stats.total_duration_ms += duration_ms;
        stats.max_duration_ms = stats.max_duration_ms.max(duration_ms);
        if is_failure {
            stats.failure_count += 1;
        }

        let occurrence = SpanOccurrence {
            name: name.to_owned(),
            duration_ms,
            ended_at: iso(ended_at),
            trace_id: trace_id.to_owned(),
            span_id: span_id.to_owned(),
        };
        // Ochre has no long-lived subscription spans, so no span is excluded as one.
        if duration_ms >= self.slow_threshold_ms as f64 {
            self.slow_span_count += 1;
        }
        insert_bounded(
            &mut self.slowest,
            (ended_at, occurrence.clone()),
            TOP_LIMIT,
            |l, r| r.1.duration_ms.total_cmp(&l.1.duration_ms),
        );

        if is_failure {
            let cause = if exit_tag == Some("Failure") {
                text(exit.and_then(|e| e.get("cause")))
                    .map_or("Failure", str::trim)
                    .to_owned()
            } else {
                text(status.get("message"))
                    .map_or("Failure", str::trim)
                    .to_owned()
            };
            insert_bounded(
                &mut self.latest_failures,
                (
                    ended_at,
                    RecentFailure {
                        name: name.to_owned(),
                        cause: cause.clone(),
                        duration_ms,
                        ended_at: occurrence.ended_at.clone(),
                        trace_id: trace_id.to_owned(),
                        span_id: span_id.to_owned(),
                    },
                ),
                RECENT_LIMIT,
                |l, r| r.0.cmp(&l.0),
            );
            let key = (name.to_owned(), cause);
            match self.failure_index.get(&key) {
                Some(&i) => {
                    let existing = &mut self.failures[i].1;
                    existing.count += 1;
                    if ended_at > existing.last_seen_ms {
                        existing.last_seen_ms = ended_at;
                        existing.trace_id = trace_id.to_owned();
                        existing.span_id = span_id.to_owned();
                    }
                }
                None => {
                    self.failure_index.insert(key.clone(), self.failures.len());
                    self.failures.push((
                        key,
                        FailureSummaryMs {
                            count: 1,
                            last_seen_ms: ended_at,
                            trace_id: trace_id.to_owned(),
                            span_id: span_id.to_owned(),
                        },
                    ));
                }
            }
        }

        if let Some(events) = parsed.get("events").and_then(Value::as_array) {
            for event in events {
                let Some(event) = event.as_object() else {
                    continue;
                };
                let Some(level) = text(
                    event
                        .get("attributes")
                        .and_then(Value::as_object)
                        .and_then(|a| a.get("effect.logLevel")),
                ) else {
                    continue;
                };
                *self.log_level_counts.entry(level.to_owned()).or_default() += 1;
                if !matches!(
                    level.to_lowercase().as_str(),
                    "warning" | "warn" | "error" | "fatal"
                ) {
                    continue;
                }
                let seen_at = nano_to_ms(event.get("timeUnixNano")).unwrap_or(ended_at);
                insert_bounded(
                    &mut self.logs,
                    (
                        seen_at,
                        LogEvent {
                            span_name: name.to_owned(),
                            level: level.to_owned(),
                            message: text(event.get("name"))
                                .map_or("Log event", str::trim)
                                .to_owned(),
                            seen_at: iso(seen_at),
                            trace_id: trace_id.to_owned(),
                            span_id: span_id.to_owned(),
                        },
                    ),
                    RECENT_LIMIT,
                    |l, r| r.0.cmp(&l.0),
                );
            }
        }
    }

    pub fn finish(
        self,
        trace_file_path: &Path,
        scanned: &[PathBuf],
        error: Option<TraceError>,
        partial_failure: bool,
    ) -> TraceDiagnostics {
        let mut top: Vec<SpanSummary> = self
            .spans
            .into_iter()
            .map(|(name, s)| SpanSummary {
                name,
                count: s.count,
                failure_count: s.failure_count,
                total_duration_ms: s.total_duration_ms,
                average_duration_ms: if s.count > 0 {
                    s.total_duration_ms / s.count as f64
                } else {
                    0.0
                },
                max_duration_ms: s.max_duration_ms,
            })
            .collect();
        top.sort_by(|l, r| {
            r.count
                .cmp(&l.count)
                .then(r.max_duration_ms.total_cmp(&l.max_duration_ms))
        });
        top.truncate(TOP_LIMIT);
        let mut common: Vec<FailureSummary> = {
            let mut sorted = self.failures;
            sorted.sort_by(|l, r| {
                r.1.count
                    .cmp(&l.1.count)
                    .then(r.1.last_seen_ms.cmp(&l.1.last_seen_ms))
            });
            sorted
                .into_iter()
                .map(|((name, cause), f)| FailureSummary {
                    name,
                    cause,
                    count: f.count,
                    last_seen_at: iso(f.last_seen_ms),
                    trace_id: f.trace_id,
                    span_id: f.span_id,
                })
                .collect()
        };
        common.truncate(TOP_LIMIT);
        TraceDiagnostics {
            trace_file_path: trace_file_path.display().to_string(),
            scanned_file_paths: scanned.iter().map(|p| p.display().to_string()).collect(),
            read_at: iso(Utc::now().timestamp_millis()),
            record_count: self.record_count,
            parse_error_count: self.parse_error_count,
            first_span_at: self.first_span_at.map(iso),
            last_span_at: self.last_span_at.map(iso),
            failure_count: self.failure_count,
            interruption_count: self.interruption_count,
            slow_span_threshold_ms: self.slow_threshold_ms,
            slow_span_count: self.slow_span_count,
            log_level_counts: self.log_level_counts,
            top_spans_by_count: top,
            slowest_spans: self.slowest.into_iter().map(|(_, s)| s).collect(),
            common_failures: common,
            latest_failures: self.latest_failures.into_iter().map(|(_, f)| f).collect(),
            latest_warning_and_error_logs: self.logs.into_iter().map(|(_, l)| l).collect(),
            partial_failure: partial_failure.then_some(true),
            error,
        }
    }
}

/// The outcome of reading one file: whether it exists, or the failure.
pub enum FileRead {
    Read,
    Missing,
    Failed(std::io::Error),
}

/// Streams a file's lines (invalid UTF-8 replaced); a missing file is not an error.
pub fn stream_lines(path: &Path, mut on_line: impl FnMut(&str)) -> FileRead {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return FileRead::Missing,
        Err(e) => return FileRead::Failed(e),
    };
    let mut reader = std::io::BufReader::new(file);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => return FileRead::Read,
            Ok(_) => {
                let line = String::from_utf8_lossy(&buf);
                on_line(line.trim_end_matches(['\n', '\r']));
            }
            Err(e) => return FileRead::Failed(e),
        }
    }
}

/// T3's `TraceDiagnostics.read`: scans the rotated files oldest first and aggregates.
pub fn read_diagnostics(path: &Path, max_files: u32, slow_threshold_ms: u64) -> TraceDiagnostics {
    let paths = rotated_paths(path, max_files);
    let mut aggregator = Aggregator::new(slow_threshold_ms);
    let mut found = false;
    let mut failure: Option<TraceError> = None;
    for p in &paths {
        match stream_lines(p, |line| aggregator.add_line(line)) {
            FileRead::Read => found = true,
            FileRead::Missing => {}
            FileRead::Failed(_) => {
                failure.get_or_insert(TraceError {
                    kind: TraceErrorKind::TraceFileReadFailed,
                    message: format!("Failed to read local trace file '{}'.", p.display()),
                });
            }
        }
    }
    if !found {
        let error = failure.unwrap_or(TraceError {
            kind: TraceErrorKind::TraceFileNotFound,
            message: "No local trace files were found.".into(),
        });
        return Aggregator::new(slow_threshold_ms).finish(path, &paths, Some(error), false);
    }
    let partial = failure.is_some();
    aggregator.finish(path, &paths, failure, partial)
}

/// `5m`, `2h`, `30d`, `1w`, `500ms`, `15 minutes`, `Infinity`: T3's `DurationFromString`, in
/// milliseconds. `None` when it is none of those.
pub fn parse_duration_ms(input: &str) -> Option<f64> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed == "Infinity" {
        return Some(f64::INFINITY);
    }
    if trimmed == "-Infinity" {
        return Some(f64::NEG_INFINITY);
    }
    let digits = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let (amount, unit) = trimmed.split_at(digits);
    if !amount.is_empty() {
        let per = match unit.to_ascii_lowercase().as_str() {
            "ms" => Some(1.0),
            "s" => Some(1_000.0),
            "m" => Some(60_000.0),
            "h" => Some(3_600_000.0),
            "d" => Some(86_400_000.0),
            "w" => Some(604_800_000.0),
            _ => None,
        };
        if let Some(per) = per {
            return Some(amount.parse::<f64>().ok()? * per);
        }
    }
    // Effect's `"<number> <unit>"` form.
    let (number, unit) = trimmed.split_once(char::is_whitespace)?;
    let unit = unit.trim_start();
    let valid_number = {
        let n = number.strip_prefix('-').unwrap_or(number);
        let (whole, frac) = n.split_once('.').map_or((n, None), |(w, f)| (w, Some(f)));
        !whole.is_empty()
            && whole.bytes().all(|b| b.is_ascii_digit())
            && frac.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()))
    };
    if !valid_number {
        return None;
    }
    let per = match unit {
        "nano" | "nanos" => 1e-6,
        "micro" | "micros" => 1e-3,
        "milli" | "millis" => 1.0,
        "second" | "seconds" => 1_000.0,
        "minute" | "minutes" => 60_000.0,
        "hour" | "hours" => 3_600_000.0,
        "day" | "days" => 86_400_000.0,
        "week" | "weeks" => 604_800_000.0,
        _ => return None,
    };
    Some(number.parse::<f64>().ok()? * per)
}

/// A trace line read by `ochre trace summary`.
struct SummarySpan {
    name: String,
    duration_ms: f64,
    end_nanos: EndTime,
    interrupted: bool,
    failed: bool,
}

#[derive(Clone, Copy)]
enum EndTime {
    Nanos(i128),
    Float(f64),
}

impl EndTime {
    fn ms(self) -> f64 {
        match self {
            Self::Nanos(n) => n as f64 / 1_000_000.0,
            Self::Float(f) => f / 1_000_000.0,
        }
    }
    fn nanos(self) -> i128 {
        match self {
            Self::Nanos(n) => n,
            Self::Float(f) => f.round() as i128,
        }
    }
    fn printed_ms(self) -> f64 {
        match self {
            Self::Nanos(n) => (n / 1_000_000) as f64,
            Self::Float(f) => f / 1_000_000.0,
        }
    }
}

/// T3's `decodeTraceSpanLine`: a line that does not have these fields with these types is skipped.
fn decode_summary_span(line: &str) -> Option<SummarySpan> {
    let Value::Object(v) = serde_json::from_str::<Value>(line).ok()? else {
        return None;
    };
    let name = v.get("name")?.as_str()?.to_owned();
    let duration_ms = v.get("durationMs")?.as_f64().filter(|d| d.is_finite())?;
    let end = v.get("endTimeUnixNano")?.as_str()?;
    let end_nanos = match end.parse::<i128>() {
        Ok(n) => EndTime::Nanos(n),
        Err(_) => EndTime::Float(end.trim().parse::<f64>().ok().filter(|f| f.is_finite())?),
    };
    let optional_object = |key: &str| match v.get(key) {
        None => Some(None),
        Some(Value::Object(o)) => Some(Some(o)),
        Some(_) => None,
    };
    let exit = optional_object("exit")?;
    let exit_tag = match exit {
        Some(e) => Some(e.get("_tag")?.as_str()?),
        None => None,
    };
    let status = optional_object("status")?;
    let (code, message) = match status {
        Some(s) => {
            let string_or_absent = |k: &str| match s.get(k) {
                None => Some(None),
                Some(Value::String(t)) => Some(Some(t.as_str())),
                Some(_) => None,
            };
            (string_or_absent("code")?, string_or_absent("message")?)
        }
        None => (None, None),
    };
    let attributes = optional_object("attributes")?;
    let fiber_interrupted = attributes
        .and_then(|a| a.get("effect.fiber.interrupted"))
        .is_some_and(|v| *v == Value::Bool(true));
    Some(SummarySpan {
        name,
        duration_ms,
        end_nanos,
        interrupted: exit_tag == Some("Interrupted")
            || fiber_interrupted
            || (code == Some("1") && message == Some("Interrupted")),
        failed: exit_tag == Some("Failure") || code == Some("2"),
    })
}

#[derive(Default)]
struct NameStats {
    durations: Vec<f64>,
    interrupted: u64,
    failures: u64,
}

/// T3's `makeTraceSpanSummary`.
pub struct SpanSummarizer {
    since_ms: f64,
    since_nanos: Option<i128>,
    names: Vec<(String, NameStats)>,
    index: HashMap<String, usize>,
    span_count: u64,
    skipped_line_count: u64,
    first_end: Option<i128>,
    last_end: Option<i128>,
    first_printed_ms: f64,
    last_printed_ms: f64,
}

pub struct SummaryRow {
    pub name: String,
    pub count: usize,
    pub per_minute: Option<f64>,
    pub p50_ms: f64,
    pub p90_ms: f64,
    pub max_ms: f64,
    pub interrupted: u64,
    pub failures: u64,
}

pub struct Summary {
    pub span_count: u64,
    pub skipped_line_count: u64,
    pub first_end_ms: f64,
    pub last_end_ms: f64,
    pub minutes: f64,
    pub spans: Vec<SummaryRow>,
}

impl SpanSummarizer {
    /// `window`: now (Unix ms) and how far back spans count; `None` counts them all.
    pub fn new(window: Option<(f64, f64)>) -> Self {
        let (since_ms, since_nanos) = match window {
            Some((now_ms, duration_ms)) => (
                now_ms - duration_ms,
                duration_ms
                    .is_finite()
                    .then(|| (now_ms as i128) * 1_000_000 - (duration_ms * 1_000_000.0) as i128),
            ),
            None => (f64::NEG_INFINITY, None),
        };
        Self {
            since_ms,
            since_nanos,
            names: Vec::new(),
            index: HashMap::new(),
            span_count: 0,
            skipped_line_count: 0,
            first_end: None,
            last_end: None,
            first_printed_ms: f64::INFINITY,
            last_printed_ms: f64::NEG_INFINITY,
        }
    }

    pub fn add_line(&mut self, line: &str) {
        if line.trim().is_empty() {
            return;
        }
        let Some(span) = decode_summary_span(line) else {
            self.skipped_line_count += 1;
            return;
        };
        let end_ms = span.end_nanos.ms();
        // The report prints end times as dates, so skip ones outside the date range.
        if !(-8.64e15..=8.64e15).contains(&end_ms) {
            self.skipped_line_count += 1;
            return;
        }
        let before_window = match (self.since_nanos, span.end_nanos) {
            (Some(since), EndTime::Nanos(n)) => n < since,
            _ => end_ms < self.since_ms,
        };
        if before_window {
            return;
        }
        self.span_count += 1;
        let end = span.end_nanos.nanos();
        self.first_end = Some(self.first_end.map_or(end, |f| f.min(end)));
        self.last_end = Some(self.last_end.map_or(end, |l| l.max(end)));
        let printed = span.end_nanos.printed_ms();
        self.first_printed_ms = self.first_printed_ms.min(printed);
        self.last_printed_ms = self.last_printed_ms.max(printed);
        let i = *self.index.entry(span.name.clone()).or_insert_with(|| {
            self.names.push((span.name.clone(), NameStats::default()));
            self.names.len() - 1
        });
        let stats = &mut self.names[i].1;
        stats.durations.push(span.duration_ms);
        stats.interrupted += u64::from(span.interrupted);
        stats.failures += u64::from(span.failed);
    }

    pub fn finish(self) -> Summary {
        let minutes =
            (self.last_end.unwrap_or(0) - self.first_end.unwrap_or(0)) as f64 / 60_000_000_000.0;
        let mut spans: Vec<SummaryRow> = self
            .names
            .into_iter()
            .map(|(name, mut s)| {
                s.durations.sort_by(f64::total_cmp);
                let n = s.durations.len();
                let percentile = |p: f64| s.durations[((p * n as f64).ceil() as usize).max(1) - 1];
                SummaryRow {
                    name,
                    count: n,
                    per_minute: (minutes > 0.0).then(|| n as f64 / minutes),
                    p50_ms: percentile(0.5),
                    p90_ms: percentile(0.9),
                    max_ms: s.durations[n - 1],
                    interrupted: s.interrupted,
                    failures: s.failures,
                }
            })
            .collect();
        spans.sort_by(|l, r| r.count.cmp(&l.count).then_with(|| l.name.cmp(&r.name)));
        Summary {
            span_count: self.span_count,
            skipped_line_count: self.skipped_line_count,
            first_end_ms: self.first_printed_ms,
            last_end_ms: self.last_printed_ms,
            minutes,
            spans,
        }
    }
}

pub fn format_skipped_lines(count: u64) -> String {
    if count == 1 {
        "Skipped 1 line that is not a span.".to_owned()
    } else {
        format!("Skipped {count} lines that are not spans.")
    }
}

/// JavaScript's `Number.toString` for the values the report prints: no trailing `.0`.
fn js_number(x: f64) -> String {
    if x.fract() == 0.0 {
        format!("{x:.0}")
    } else {
        x.to_string()
    }
}

/// JavaScript's `toFixed(1)`: ties round up.
fn to_fixed_1(x: f64) -> String {
    format!("{:.1}", (x * 10.0).round() / 10.0)
}

fn format_ms(ms: f64) -> String {
    if ms.round() < 1_000.0 {
        format!("{}ms", js_number(ms.round()))
    } else {
        format!("{}s", js_number((ms / 100.0).round() / 10.0))
    }
}

fn format_iso(ms: f64) -> String {
    iso(ms as i64)
}

/// T3's `formatTraceSummary`.
pub fn format_summary(summary: &Summary, limit: usize) -> String {
    let header = [
        "span",
        "count",
        "/min",
        "p50",
        "p90",
        "max",
        "interrupted",
        "failed",
    ]
    .map(str::to_owned);
    let rows = summary.spans.iter().take(limit).map(|s| {
        [
            s.name.clone(),
            s.count.to_string(),
            match s.per_minute {
                None => "-".to_owned(),
                Some(p) if p < 0.1 => "<0.1".to_owned(),
                Some(p) => to_fixed_1(p),
            },
            format_ms(s.p50_ms),
            format_ms(s.p90_ms),
            format_ms(s.max_ms),
            s.interrupted.to_string(),
            s.failures.to_string(),
        ]
    });
    let table: Vec<[String; 8]> = std::iter::once(header).chain(rows).collect();
    let widths: Vec<usize> = (0..8)
        .map(|c| {
            table
                .iter()
                .map(|r| r[c].chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut lines = vec![format!(
        "{} {} ended from {} to {} ({} min).",
        summary.span_count,
        if summary.span_count == 1 {
            "span"
        } else {
            "spans"
        },
        format_iso(summary.first_end_ms),
        format_iso(summary.last_end_ms),
        trim_zero_decimals(&to_fixed_1(summary.minutes)),
    )];
    if summary.skipped_line_count > 0 {
        lines.push(format_skipped_lines(summary.skipped_line_count));
    }
    lines.push(String::new());
    for row in &table {
        lines.push(
            row.iter()
                .enumerate()
                .map(|(c, cell)| {
                    let pad = widths[c] - cell.chars().count();
                    if c == 0 {
                        format!("{cell}{}", " ".repeat(pad))
                    } else {
                        format!("{}{cell}", " ".repeat(pad))
                    }
                })
                .collect::<Vec<_>>()
                .join("  "),
        );
    }
    let hidden = summary.spans.len().saturating_sub(limit);
    if hidden > 0 {
        lines.push(String::new());
        lines.push(format!(
            "{hidden} more {}. Use --limit to show more.",
            if hidden == 1 {
                "span name"
            } else {
                "span names"
            }
        ));
    }
    lines.join("\n")
}

/// `replace(/\.0+$/, "")`.
fn trim_zero_decimals(text: &str) -> String {
    match text.split_once('.') {
        Some((whole, frac)) if frac.bytes().all(|b| b == b'0') => whole.to_owned(),
        _ => text.to_owned(),
    }
}

/// What `ochre trace summary` prints, and the read failures to print to stderr. `Err` when no
/// file could be read at all (T3 fails the command with that read error).
pub fn trace_summary(
    path: &Path,
    max_files: u32,
    since_ms: Option<f64>,
    limit: usize,
    now_ms: f64,
) -> Result<(String, Vec<String>), String> {
    let mut summarizer = SpanSummarizer::new(since_ms.map(|d| (now_ms, d)));
    let mut failures = Vec::new();
    let mut found = false;
    for p in rotated_paths(path, max_files) {
        match stream_lines(&p, |line| summarizer.add_line(line)) {
            FileRead::Read => found = true,
            FileRead::Missing => {}
            FileRead::Failed(_) => failures.push(format!(
                "Failed to read local trace file '{}'.",
                p.display()
            )),
        }
    }
    let summary = summarizer.finish();
    if summary.span_count == 0
        && !found
        && let Some(first) = failures.first()
    {
        return Err(first.clone());
    }
    let out = if summary.span_count == 0 {
        format!(
            "No spans found in {} or its rotated files{}.{}",
            path.display(),
            if since_ms.is_some() {
                " in that window"
            } else {
                ""
            },
            if summary.skipped_line_count > 0 {
                format!(" {}", format_skipped_lines(summary.skipped_line_count))
            } else {
                String::new()
            }
        )
    } else {
        format_summary(&summary, limit)
    };
    Ok((out, failures))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn span(name: &str, end_ms: i64, duration: f64, exit: Value) -> String {
        json!({
            "name": name, "traceId": "t1", "spanId": format!("s{end_ms}"),
            "startTimeUnixNano": ((end_ms - 5) * 1_000_000).to_string(),
            "endTimeUnixNano": (end_ms * 1_000_000).to_string(),
            "durationMs": duration, "attributes": {}, "events": [], "exit": exit,
        })
        .to_string()
    }

    fn ok() -> Value {
        json!({ "_tag": "Success" })
    }

    fn write(path: &Path, lines: &[String]) {
        let mut text = lines.join("\n");
        text.push('\n');
        std::fs::write(path, text).expect("write");
    }

    #[test]
    fn aggregates_failures_interruptions_slow_spans_and_parse_errors() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("t.ndjson");
        let with_events = json!({
            "name": "warn.span", "traceId": "t9", "spanId": "s9",
            "endTimeUnixNano": "9000000000", "durationMs": 1.0,
            "events": [
                { "name": "careful", "timeUnixNano": "8000000000", "attributes": { "effect.logLevel": "Warn" } },
                { "name": "fyi", "timeUnixNano": "8000000001", "attributes": { "effect.logLevel": "Info" } },
                { "name": "  ", "attributes": { "effect.logLevel": "Error" } },
            ],
            "exit": { "_tag": "Success" },
        })
        .to_string();
        // The rotated backup is older; the live file is read last.
        write(
            &backup_path(&path, 1),
            &[
                span(
                    "a",
                    1_000,
                    10.0,
                    json!({ "_tag": "Failure", "cause": "boom" }),
                ),
                span("a", 2_000, 2_500.0, ok()),
                "not json".into(),
            ],
        );
        write(
            &path,
            &[
                span("a", 3_000, 5.0, json!({ "_tag": "Failure", "cause": "boom" })),
                span("b", 4_000, 1.0, json!({ "_tag": "Interrupted", "cause": "x" })),
                json!({ "name": "otlp", "traceId": "t", "spanId": "s", "durationMs": 1,
                        "endTimeUnixNano": "5000000000", "status": { "code": "2", "message": " bad " } })
                    .to_string(),
                json!({ "name": "legacy", "traceId": "t", "spanId": "s2", "durationMs": 1,
                        "endTimeUnixNano": "6000000000",
                        "status": { "code": "1", "message": "Interrupted" } })
                    .to_string(),
                json!({ "name": "no end", "traceId": "t", "spanId": "s3", "durationMs": 1 }).to_string(),
                "[1]".into(),
                with_events,
            ],
        );
        let result = read_diagnostics(&path, 3, SLOW_SPAN_THRESHOLD_MS);
        assert_eq!(result.error, None);
        assert_eq!(result.partial_failure, None);
        assert_eq!(result.record_count, 7);
        assert_eq!(result.parse_error_count, 3);
        assert_eq!(result.failure_count, 3);
        assert_eq!(result.interruption_count, 2);
        assert_eq!(result.slow_span_count, 1);
        assert_eq!(result.slow_span_threshold_ms, 1_000);
        assert_eq!(
            result.first_span_at.as_deref(),
            Some("1970-01-01T00:00:00.995Z")
        );
        assert_eq!(
            result.last_span_at.as_deref(),
            Some("1970-01-01T00:00:09.000Z")
        );
        assert_eq!(result.scanned_file_paths.len(), 4);
        assert!(result.scanned_file_paths[2].ends_with("t.ndjson.1"));
        assert!(result.scanned_file_paths[3].ends_with("t.ndjson"));
        assert_eq!(result.top_spans_by_count[0].name, "a");
        assert_eq!(result.top_spans_by_count[0].count, 3);
        assert_eq!(result.top_spans_by_count[0].failure_count, 2);
        assert_eq!(result.top_spans_by_count[0].max_duration_ms, 2_500.0);
        assert_eq!(result.slowest_spans[0].name, "a");
        assert_eq!(result.slowest_spans[0].duration_ms, 2_500.0);
        assert_eq!(result.common_failures[0].name, "a");
        assert_eq!(result.common_failures[0].cause, "boom");
        assert_eq!(result.common_failures[0].count, 2);
        assert_eq!(
            result.common_failures[0].last_seen_at,
            "1970-01-01T00:00:03.000Z"
        );
        assert_eq!(result.common_failures[0].span_id, "s3000");
        assert_eq!(result.latest_failures[0].name, "otlp");
        assert_eq!(result.latest_failures[0].cause, "bad");
        assert_eq!(result.latest_failures[1].span_id, "s3000");
        assert_eq!(result.log_level_counts["Warn"], 1);
        assert_eq!(result.log_level_counts["Info"], 1);
        assert_eq!(result.log_level_counts["Error"], 1);
        let logs = &result.latest_warning_and_error_logs;
        assert_eq!(logs.len(), 2);
        // Latest first; the event without a time was seen when its span ended.
        assert_eq!(logs[0].message, "Log event");
        assert_eq!(logs[0].seen_at, "1970-01-01T00:00:09.000Z");
        assert_eq!(logs[1].message, "careful");
        let json = serde_json::to_value(&result).expect("json");
        assert_eq!(json["recordCount"], 7);
        assert!(json["partialFailure"].is_null());
    }

    #[test]
    fn a_missing_trace_is_an_error_and_an_unreadable_one_is_partial() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("t.ndjson");
        let missing = read_diagnostics(&path, 2, SLOW_SPAN_THRESHOLD_MS);
        assert_eq!(
            missing.error,
            Some(TraceError {
                kind: TraceErrorKind::TraceFileNotFound,
                message: "No local trace files were found.".into()
            })
        );
        assert_eq!(missing.record_count, 0);
        // A directory where a backup should be cannot be read as a file.
        std::fs::create_dir(backup_path(&path, 2)).expect("dir");
        write(&path, &[span("a", 1_000, 1.0, ok())]);
        let partial = read_diagnostics(&path, 2, SLOW_SPAN_THRESHOLD_MS);
        assert_eq!(partial.record_count, 1);
        assert_eq!(partial.partial_failure, Some(true));
        assert_eq!(
            partial.error.map(|e| e.kind),
            Some(TraceErrorKind::TraceFileReadFailed)
        );
    }

    #[test]
    fn durations_parse_like_t3() {
        assert_eq!(parse_duration_ms("30m"), Some(1_800_000.0));
        assert_eq!(parse_duration_ms("2H"), Some(7_200_000.0));
        assert_eq!(parse_duration_ms("500ms"), Some(500.0));
        assert_eq!(parse_duration_ms("1w"), Some(604_800_000.0));
        assert_eq!(parse_duration_ms("15 minutes"), Some(900_000.0));
        assert_eq!(parse_duration_ms("1.5 hours"), Some(5_400_000.0));
        assert_eq!(parse_duration_ms("Infinity"), Some(f64::INFINITY));
        assert_eq!(parse_duration_ms("soon"), None);
        assert_eq!(parse_duration_ms("5"), None);
        assert_eq!(parse_duration_ms("m"), None);
        assert_eq!(parse_duration_ms(""), None);
    }

    fn summarize(lines: &[String], window: Option<(f64, f64)>) -> Summary {
        let mut s = SpanSummarizer::new(window);
        lines.iter().for_each(|l| s.add_line(l));
        s.finish()
    }

    #[test]
    fn the_summary_matches_t3s_format() {
        let mut lines = Vec::new();
        // 20 `fast` spans over two minutes, one `slow` that failed, one interrupted `other`.
        for i in 0..20 {
            lines.push(span("fast", 1_000_000 + i * 6_000, 10.0 + i as f64, ok()));
        }
        lines.push(span(
            "slow",
            1_060_000,
            1_540.0,
            json!({ "_tag": "Failure", "cause": "x" }),
        ));
        lines.push(span(
            "other",
            1_120_000,
            0.4,
            json!({ "_tag": "Interrupted", "cause": "y" }),
        ));
        lines.push("garbage".into());
        let summary = summarize(&lines, None);
        let expected = "\
22 spans ended from 1970-01-01T00:16:40.000Z to 1970-01-01T00:18:40.000Z (2 min).
Skipped 1 line that is not a span.

span   count  /min   p50   p90   max  interrupted  failed
fast      20  10.0  19ms  27ms  29ms            0       0
other      1   0.5   0ms   0ms   0ms            1       0
slow       1   0.5  1.5s  1.5s  1.5s            0       1";
        assert_eq!(format_summary(&summary, 25), expected);
        let limited = format_summary(&summary, 2);
        assert!(
            limited.ends_with("\n\n1 more span name. Use --limit to show more."),
            "{limited}"
        );
        assert!(limited.contains("fast  "));
        assert!(!limited.contains("slow"));
    }

    #[test]
    fn since_drops_older_spans_and_empty_reports_say_so() {
        let lines = vec![
            span("old", 1_000_000, 1.0, ok()),
            span("new", 1_900_000, 1.0, ok()),
            "x".into(),
        ];
        // Now is 2,000,000 ms; the window is 200 s, so only `new` ended inside it.
        let summary = summarize(&lines, Some((2_000_000.0, 200_000.0)));
        assert_eq!(summary.span_count, 1);
        assert_eq!(summary.spans[0].name, "new");
        assert_eq!(summary.spans[0].per_minute, None);
        assert_eq!(
            format_summary(&summary, 25),
            "1 span ended from 1970-01-01T00:31:40.000Z to 1970-01-01T00:31:40.000Z (0 min).\n\
Skipped 1 line that is not a span.\n\nspan  count  /min  p50  p90  max  interrupted  failed\n\
new       1     -  1ms  1ms  1ms            0       0"
        );

        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("t.ndjson");
        write(
            &path,
            &[span("old", 1_000_000, 1.0, ok()), "x".into(), "y".into()],
        );
        let (out, failures) = trace_summary(&path, 2, Some(1_000.0), 25, 5_000_000.0).expect("ok");
        assert!(failures.is_empty());
        assert_eq!(
            out,
            format!(
                "No spans found in {} or its rotated files in that window. Skipped 2 lines that are not spans.",
                path.display()
            )
        );
        let (all, _) = trace_summary(&path, 2, None, 25, 0.0).expect("ok");
        assert!(all.starts_with("1 span ended from"));
        let gone = dir.path().join("none.ndjson");
        let (none, _) = trace_summary(&gone, 2, None, 25, 0.0).expect("ok");
        assert_eq!(
            none,
            format!("No spans found in {} or its rotated files.", gone.display())
        );
    }
}
