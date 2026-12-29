//! T3's local trace file: spans as NDJSON in `<home>/logs/server.trace.ndjson`, rotated by size
//! (`apps/server/src/observability/Observability.ts`, `packages/shared/src/observability.ts`).
//!
//! A [`TraceLayer`] turns `tracing` spans into T3's `effect-span` records. Mapping:
//! - a span is recorded from creation to close (async spans enter and exit many times);
//! - span fields become `attributes`; the field `otel.name` renames the span (for dynamic names
//!   such as `mcp.tool <name>`);
//! - an event inside a span becomes a span event whose `effect.logLevel` attribute is its level;
//! - a span fails when it carries an `error` field, an error-level event or an event with an
//!   `error` field (what `#[instrument(err)]` emits): its `exit` is
//!   `Failure` with that text as the cause, which is what T3's reader counts as a failure;
//! - a span with `interrupted = true` has `exit` `Interrupted` (and `effect.fiber.interrupted`).

use serde_json::{Map, Value, json};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;

pub const DEFAULT_MAX_BYTES: u64 = 10 * 1024 * 1024;
pub const DEFAULT_MAX_FILES: u32 = 10;
const DEFAULT_BATCH_WINDOW_MS: u64 = 1_000;
/// T3's `FLUSH_BUFFER_THRESHOLD`: a full buffer is written without waiting for the window.
const FLUSH_BUFFER_THRESHOLD: usize = 256;
const ATTRIBUTE_MAX_LENGTH: usize = 500;
const TRUNCATION_SUFFIX: &str = "…[truncated]";

/// Where the trace file lives and how it is written (T3's `T3CODE_*` variables as `OCHRE_*`).
#[derive(Clone, Debug, PartialEq)]
pub struct TraceConfig {
    pub path: PathBuf,
    pub max_bytes: u64,
    pub max_files: u32,
    pub batch_window: Duration,
    /// Events (log lines) below this level are not kept on their span (`OCHRE_LOG_LEVEL`).
    pub log_level: LevelFilter,
    /// Spans below this level are not recorded (`OCHRE_TRACE_MIN_LEVEL`).
    pub min_level: LevelFilter,
    /// Off records spans without timing (zero duration).
    pub timing: bool,
}

/// `<home>/logs`, T3's `logsDir`.
pub fn logs_dir(home: &Path) -> PathBuf {
    home.join("logs")
}

impl TraceConfig {
    pub fn from_env(home: &Path) -> Self {
        Self::from_lookup(home, |k| std::env::var(k).ok())
    }

    pub fn from_lookup(home: &Path, get: impl Fn(&str) -> Option<String>) -> Self {
        let number = |key: &str| get(key).and_then(|v| v.trim().parse::<u64>().ok());
        let level = |key: &str| {
            get(key)
                .and_then(|v| parse_level(&v))
                .unwrap_or(LevelFilter::INFO)
        };
        Self {
            path: get("OCHRE_TRACE_FILE")
                .filter(|p| !p.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| logs_dir(home).join("server.trace.ndjson")),
            max_bytes: number("OCHRE_TRACE_MAX_BYTES")
                .filter(|n| *n > 0)
                .unwrap_or(DEFAULT_MAX_BYTES),
            max_files: number("OCHRE_TRACE_MAX_FILES")
                .map_or(DEFAULT_MAX_FILES, |n| n.min(1000) as u32),
            batch_window: Duration::from_millis(
                number("OCHRE_TRACE_BATCH_WINDOW_MS").unwrap_or(DEFAULT_BATCH_WINDOW_MS),
            ),
            log_level: level("OCHRE_LOG_LEVEL"),
            min_level: level("OCHRE_TRACE_MIN_LEVEL"),
            timing: get("OCHRE_TRACE_TIMING_ENABLED")
                .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "false" | "0" | "no"))
                .unwrap_or(true),
        }
    }

    /// The most verbose level either filter wants, for the layer's own per-layer filter.
    pub fn max_level(&self) -> LevelFilter {
        self.log_level.max(self.min_level)
    }
}

/// Effect's `LogLevel` names; `None` for a name that is none of them.
fn parse_level(text: &str) -> Option<LevelFilter> {
    Some(match text.trim().to_ascii_lowercase().as_str() {
        "all" | "trace" => LevelFilter::TRACE,
        "debug" => LevelFilter::DEBUG,
        "info" => LevelFilter::INFO,
        "warn" | "warning" => LevelFilter::WARN,
        "error" | "fatal" => LevelFilter::ERROR,
        "none" | "off" => LevelFilter::OFF,
        _ => return None,
    })
}

/// `<file>.1` .. `<file>.N`, newest first; `.N` is the oldest.
pub fn backup_path(path: &Path, index: u32) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{index}"));
    PathBuf::from(name)
}

/// Moves `<file>` to `.1`, `.1` to `.2`, and so on, dropping the oldest.
pub fn rotate_files(path: &Path, max_files: u32) -> std::io::Result<()> {
    let max_files = max_files.max(1);
    let _ = std::fs::remove_file(backup_path(path, max_files));
    for index in (1..max_files).rev() {
        let from = backup_path(path, index);
        if from.exists() {
            std::fs::rename(from, backup_path(path, index + 1))?;
        }
    }
    std::fs::rename(path, backup_path(path, 1))
}

struct RotatingFile {
    path: PathBuf,
    max_bytes: u64,
    max_files: u32,
}

impl RotatingFile {
    /// Appends the records, rotating first whenever the next one would not fit. The file is
    /// opened and closed per batch, so rotation can rename it and a reader can open it.
    fn write(&self, records: &[String]) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut size = std::fs::metadata(&self.path).map_or(0, |m| m.len());
        let mut pending = String::new();
        for record in records {
            let bytes = record.len() as u64;
            // T3 drops a record that cannot fit a file by itself.
            if bytes > self.max_bytes {
                continue;
            }
            if size > 0 && size + bytes > self.max_bytes {
                self.append(&pending)?;
                pending.clear();
                // A busy file (a reader holds it on Windows) keeps growing past the cap.
                if rotate_files(&self.path, self.max_files).is_ok() {
                    size = 0;
                }
            }
            pending.push_str(record);
            size += bytes;
        }
        self.append(&pending)
    }

    fn append(&self, text: &str) -> std::io::Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?
            .write_all(text.as_bytes())
    }
}

struct Buffer {
    records: Vec<String>,
    bytes: usize,
    dropped: usize,
}

struct Shared {
    buffer: Mutex<Buffer>,
    wake: Condvar,
    stop: AtomicBool,
    file: RotatingFile,
    max_buffer_bytes: usize,
}

impl Shared {
    fn flush(&self) {
        let records = {
            let mut buffer = self.buffer.lock().unwrap_or_else(|e| e.into_inner());
            buffer.bytes = 0;
            std::mem::take(&mut buffer.records)
        };
        if !records.is_empty() {
            // Dropped after a disk failure, like T3, rather than retried forever.
            let _ = self.file.write(&records);
        }
    }
}

/// Batches records and appends them to the rotating file on a background thread.
pub struct TraceSink {
    shared: Arc<Shared>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl TraceSink {
    pub fn start(config: &TraceConfig) -> Arc<Self> {
        let shared = Arc::new(Shared {
            buffer: Mutex::new(Buffer {
                records: Vec::new(),
                bytes: 0,
                dropped: 0,
            }),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
            file: RotatingFile {
                path: config.path.clone(),
                max_bytes: config.max_bytes,
                max_files: config.max_files,
            },
            max_buffer_bytes: (config.max_bytes as usize).max(4 * 1024 * 1024),
        });
        let worker = shared.clone();
        let window = config.batch_window;
        let thread = std::thread::Builder::new()
            .name("ochre-trace".into())
            .spawn(move || {
                loop {
                    {
                        let guard = worker.buffer.lock().unwrap_or_else(|e| e.into_inner());
                        let guard = worker
                            .wake
                            .wait_while(guard, |b| {
                                b.records.is_empty() && !worker.stop.load(Ordering::Relaxed)
                            })
                            .unwrap_or_else(|e| e.into_inner());
                        let (guard, _) = worker
                            .wake
                            .wait_timeout_while(guard, window, |b| {
                                b.records.len() < FLUSH_BUFFER_THRESHOLD
                                    && !worker.stop.load(Ordering::Relaxed)
                            })
                            .unwrap_or_else(|e| e.into_inner());
                        drop(guard);
                    }
                    worker.flush();
                    if worker.stop.load(Ordering::Relaxed) {
                        break;
                    }
                }
            })
            .ok();
        Arc::new(Self {
            shared,
            thread: Mutex::new(thread),
        })
    }

    pub fn push(&self, line: String) {
        let mut buffer = self.shared.buffer.lock().unwrap_or_else(|e| e.into_inner());
        if buffer.bytes + line.len() > self.shared.max_buffer_bytes {
            buffer.dropped += 1;
            return;
        }
        buffer.bytes += line.len();
        buffer.records.push(line);
        if buffer.records.len() == 1 || buffer.records.len() >= FLUSH_BUFFER_THRESHOLD {
            self.shared.wake.notify_one();
        }
    }

    /// Records dropped because the writer could not keep up.
    pub fn dropped(&self) -> usize {
        self.shared
            .buffer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .dropped
    }

    /// Writes what is buffered now.
    pub fn flush(&self) {
        self.shared.flush();
    }

    /// Stops the writer thread after a final flush.
    pub fn shutdown(&self) {
        {
            // The writer looks at this while it holds the buffer, and then waits without an end.
            let _buffer = self.shared.buffer.lock().unwrap_or_else(|e| e.into_inner());
            self.shared.stop.store(true, Ordering::Relaxed);
        }
        self.shared.wake.notify_one();
        if let Some(thread) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = thread.join();
        }
        self.shared.flush();
    }
}

/// Flushes the trace file when dropped; keep it alive as long as the process records.
pub struct TraceGuard(Arc<TraceSink>);

impl TraceGuard {
    pub fn new(sink: Arc<TraceSink>) -> Self {
        Self(sink)
    }
}

impl Drop for TraceGuard {
    fn drop(&mut self) {
        self.0.shutdown();
    }
}

struct SpanData {
    name: String,
    trace_id: String,
    span_id: String,
    parent_span_id: Option<String>,
    start_nanos: u128,
    started: Instant,
    attributes: Map<String, Value>,
    events: Vec<Value>,
    failure: Option<String>,
    interrupted: Option<String>,
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

fn hex_id<const N: usize>() -> String {
    let mut bytes = [0u8; N];
    let _ = getrandom::fill(&mut bytes);
    bytes.iter().fold(String::with_capacity(N * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn truncate(text: &str) -> String {
    if text.chars().count() <= ATTRIBUTE_MAX_LENGTH {
        return text.to_owned();
    }
    let kept: String = text.chars().take(ATTRIBUTE_MAX_LENGTH).collect();
    format!("{kept}{TRUNCATION_SUFFIX}")
}

/// Collects a span's or event's fields.
#[derive(Default)]
struct Fields(Map<String, Value>);

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.0
            .insert(field.name().to_owned(), Value::String(truncate(value)));
    }
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.0.insert(field.name().to_owned(), json!(value));
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.0.insert(field.name().to_owned(), json!(value));
    }
    fn record_bool(&mut self, field: &Field, value: bool) {
        self.0.insert(field.name().to_owned(), json!(value));
    }
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.0.insert(field.name().to_owned(), json!(value));
    }
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.insert(
            field.name().to_owned(),
            Value::String(truncate(&format!("{value:?}"))),
        );
    }
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

impl SpanData {
    /// Applies a batch of span fields: the special ones steer the record, the rest are attributes.
    fn apply(&mut self, fields: Map<String, Value>) {
        for (key, value) in fields {
            match key.as_str() {
                "otel.name" => self.name = text_of(&value),
                "error" => {
                    self.failure
                        .get_or_insert_with(|| non_blank(text_of(&value), "Failure"));
                }
                "interrupted" if value == Value::Bool(true) => {
                    self.interrupted = Some("Interrupted".into());
                    self.attributes
                        .insert("effect.fiber.interrupted".into(), Value::Bool(true));
                }
                _ => {
                    self.attributes.insert(key, value);
                }
            }
        }
    }
}

fn non_blank(text: String, fallback: &str) -> String {
    if text.trim().is_empty() {
        fallback.to_owned()
    } else {
        text
    }
}

fn level_name(level: &Level) -> &'static str {
    match *level {
        Level::ERROR => "Error",
        Level::WARN => "Warn",
        Level::INFO => "Info",
        Level::DEBUG => "Debug",
        Level::TRACE => "Trace",
    }
}

/// Records spans as T3's trace records into a [`TraceSink`].
pub struct TraceLayer {
    sink: Arc<TraceSink>,
    min_level: LevelFilter,
    log_level: LevelFilter,
    timing: bool,
}

impl TraceLayer {
    pub fn new(sink: Arc<TraceSink>, config: &TraceConfig) -> Self {
        Self {
            sink,
            min_level: config.min_level,
            log_level: config.log_level,
            timing: config.timing,
        }
    }
}

impl<S> Layer<S> for TraceLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        if *attrs.metadata().level() > self.min_level {
            return;
        }
        let Some(span) = ctx.span(id) else { return };
        // The nearest recorded ancestor is the parent; a span with none starts a trace.
        let parent = span.scope().skip(1).find_map(|ancestor| {
            ancestor
                .extensions()
                .get::<SpanData>()
                .map(|d| (d.trace_id.clone(), d.span_id.clone()))
        });
        let mut data = SpanData {
            name: attrs.metadata().name().to_owned(),
            trace_id: parent
                .as_ref()
                .map_or_else(hex_id::<16>, |(trace, _)| trace.clone()),
            span_id: hex_id::<8>(),
            parent_span_id: parent.map(|(_, span)| span),
            start_nanos: now_nanos(),
            started: Instant::now(),
            attributes: Map::new(),
            events: Vec::new(),
            failure: None,
            interrupted: None,
        };
        data.attributes
            .insert("code.target".into(), json!(attrs.metadata().target()));
        let mut fields = Fields::default();
        attrs.record(&mut fields);
        data.apply(fields.0);
        span.extensions_mut().insert(data);
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        let mut extensions = span.extensions_mut();
        let Some(data) = extensions.get_mut::<SpanData>() else {
            return;
        };
        let mut fields = Fields::default();
        values.record(&mut fields);
        data.apply(fields.0);
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let level = *event.metadata().level();
        if level > self.log_level {
            return;
        }
        let Some(scope) = ctx.event_scope(event) else {
            return;
        };
        let mut fields = Fields::default();
        event.record(&mut fields);
        let mut attributes = fields.0;
        let name = attributes
            .remove("message")
            .or_else(|| attributes.get("error").cloned())
            .map_or_else(|| "Log event".to_owned(), |v| text_of(&v));
        attributes.insert("effect.logLevel".into(), json!(level_name(&level)));
        let Some(span) = scope
            .into_iter()
            .find(|s| s.extensions().get::<SpanData>().is_some())
        else {
            return;
        };
        let mut extensions = span.extensions_mut();
        let Some(data) = extensions.get_mut::<SpanData>() else {
            return;
        };
        if (level == Level::ERROR || attributes.contains_key("error")) && data.failure.is_none() {
            data.failure = Some(non_blank(name.clone(), "Failure"));
        }
        data.events.push(json!({
            "name": non_blank(name, "Log event"),
            "timeUnixNano": now_nanos().to_string(),
            "attributes": attributes,
        }));
    }

    fn on_close(&self, id: Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(&id) else { return };
        let Some(data) = span.extensions_mut().remove::<SpanData>() else {
            return;
        };
        let duration = if self.timing {
            data.started.elapsed()
        } else {
            Duration::ZERO
        };
        let exit = match (&data.failure, &data.interrupted) {
            (Some(cause), _) => json!({ "_tag": "Failure", "cause": cause }),
            (None, Some(cause)) => json!({ "_tag": "Interrupted", "cause": cause }),
            (None, None) => json!({ "_tag": "Success" }),
        };
        let mut record = json!({
            "type": "effect-span",
            "name": data.name,
            "traceId": data.trace_id,
            "spanId": data.span_id,
            "sampled": true,
            "kind": "internal",
            "startTimeUnixNano": data.start_nanos.to_string(),
            "endTimeUnixNano": (data.start_nanos + duration.as_nanos()).to_string(),
            "durationMs": duration.as_secs_f64() * 1000.0,
            "attributes": data.attributes,
            "events": data.events,
            "links": [],
            "exit": exit,
        });
        if let (Some(parent), Some(map)) = (data.parent_span_id, record.as_object_mut()) {
            map.insert("parentSpanId".into(), Value::String(parent));
        }
        let mut line = record.to_string();
        line.push('\n');
        self.sink.push(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::layer::SubscriberExt;

    fn config(path: PathBuf) -> TraceConfig {
        TraceConfig {
            path,
            max_bytes: DEFAULT_MAX_BYTES,
            max_files: 3,
            batch_window: Duration::from_millis(20),
            log_level: LevelFilter::INFO,
            min_level: LevelFilter::INFO,
            timing: true,
        }
    }

    #[test]
    fn env_defaults_and_overrides() {
        let home = Path::new("/h");
        let none = TraceConfig::from_lookup(home, |_| None);
        assert_eq!(none.path, Path::new("/h/logs/server.trace.ndjson"));
        assert_eq!(none.max_bytes, 10 * 1024 * 1024);
        assert_eq!(none.max_files, 10);
        assert_eq!(none.batch_window, Duration::from_secs(1));
        assert_eq!(none.log_level, LevelFilter::INFO);
        assert_eq!(none.min_level, LevelFilter::INFO);
        assert!(none.timing);
        let set = TraceConfig::from_lookup(home, |k| {
            Some(
                match k {
                    "OCHRE_TRACE_FILE" => "/x/t.ndjson",
                    "OCHRE_TRACE_MAX_BYTES" => "2048",
                    "OCHRE_TRACE_MAX_FILES" => "2",
                    "OCHRE_LOG_LEVEL" => "Warning",
                    "OCHRE_TRACE_MIN_LEVEL" => "debug",
                    "OCHRE_TRACE_TIMING_ENABLED" => "false",
                    _ => return None,
                }
                .to_owned(),
            )
        });
        assert_eq!(set.path, Path::new("/x/t.ndjson"));
        assert_eq!((set.max_bytes, set.max_files), (2048, 2));
        assert_eq!(set.log_level, LevelFilter::WARN);
        assert_eq!(set.min_level, LevelFilter::DEBUG);
        assert_eq!(set.max_level(), LevelFilter::DEBUG);
        assert!(!set.timing);
    }

    #[test]
    fn rotation_keeps_numbered_backups_oldest_last() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("t.ndjson");
        let file = RotatingFile {
            path: path.clone(),
            max_bytes: 30,
            max_files: 2,
        };
        for n in (1..=9).chain([0]) {
            file.write(&[format!(
                "{{\"n\":{n}}}
"
            )])
            .expect("write");
        }
        let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
        // Three 8-byte lines fill a file; the third backup would exceed max_files.
        assert_eq!(
            read(&path),
            "{\"n\":0}
"
        );
        assert_eq!(
            read(&backup_path(&path, 1)),
            "{\"n\":7}
{\"n\":8}
{\"n\":9}
"
        );
        assert_eq!(
            read(&backup_path(&path, 2)),
            "{\"n\":4}
{\"n\":5}
{\"n\":6}
"
        );
        assert!(!backup_path(&path, 3).exists());
    }

    #[test]
    fn a_record_larger_than_the_cap_is_dropped() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("t.ndjson");
        let file = RotatingFile {
            path: path.clone(),
            max_bytes: 10,
            max_files: 2,
        };
        file.write(&["0123456789ABC\n".to_owned(), "ok\n".to_owned()])
            .expect("write");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "ok\n");
    }

    #[test]
    fn nested_spans_with_an_error_event_write_parseable_records() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("logs").join("server.trace.ndjson");
        let config = config(path.clone());
        let sink = TraceSink::start(&config);
        let subscriber =
            tracing_subscriber::registry().with(TraceLayer::new(sink.clone(), &config));
        tracing::subscriber::with_default(subscriber, || {
            let outer = tracing::info_span!("outer", thread = "t1");
            let _outer = outer.enter();
            {
                let inner = tracing::info_span!("inner", "otel.name" = "inner renamed", count = 3);
                let _inner = inner.enter();
                tracing::info!("fine");
                tracing::error!("it broke");
            }
            tracing::debug!("below the log level");
        });
        sink.shutdown();
        let text = std::fs::read_to_string(&path).expect("trace file");
        let records: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).expect("json line"))
            .collect();
        assert_eq!(records.len(), 2);
        let inner = &records[0];
        let outer = &records[1];
        assert_eq!(inner["type"], "effect-span");
        assert_eq!(inner["name"], "inner renamed");
        assert_eq!(inner["attributes"]["count"], 3);
        assert_eq!(inner["traceId"], outer["traceId"]);
        assert_eq!(inner["parentSpanId"], outer["spanId"]);
        assert!(outer.get("parentSpanId").is_none());
        assert_eq!(inner["traceId"].as_str().map(str::len), Some(32));
        assert_eq!(inner["spanId"].as_str().map(str::len), Some(16));
        assert_eq!(inner["exit"]["_tag"], "Failure");
        assert_eq!(inner["exit"]["cause"], "it broke");
        assert_eq!(outer["exit"]["_tag"], "Success");
        let events = inner["events"].as_array().expect("events");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["name"], "fine");
        assert_eq!(events[0]["attributes"]["effect.logLevel"], "Info");
        assert_eq!(events[1]["attributes"]["effect.logLevel"], "Error");
        assert!(inner["endTimeUnixNano"].is_string());
        assert!(inner["durationMs"].is_number());
        // The outer span saw only the debug event, which the log level dropped.
        assert_eq!(outer["events"].as_array().map(Vec::len), Some(0));
    }

    #[test]
    fn an_error_field_and_interruption_mark_the_exit() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("t.ndjson");
        let config = config(path.clone());
        let sink = TraceSink::start(&config);
        let subscriber =
            tracing_subscriber::registry().with(TraceLayer::new(sink.clone(), &config));
        tracing::subscriber::with_default(subscriber, || {
            let failed = tracing::info_span!("failed", error = tracing::field::Empty);
            failed.record("error", "boom");
            let stopped = tracing::info_span!("stopped", interrupted = tracing::field::Empty);
            stopped.record("interrupted", true);
            let skipped = tracing::debug_span!("skipped");
            let errored = tracing::info_span!("errored");
            tracing::info!(parent: &errored, error = "bad input", "step failed");
            drop((failed, stopped, skipped, errored));
        });
        sink.shutdown();
        let text = std::fs::read_to_string(&path).expect("trace file");
        let records: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).expect("json"))
            .collect();
        assert_eq!(records.len(), 3);
        assert_eq!(records[2]["exit"]["cause"], "step failed");
        assert_eq!(records[0]["exit"]["cause"], "boom");
        assert_eq!(records[1]["exit"]["_tag"], "Interrupted");
        assert_eq!(records[1]["attributes"]["effect.fiber.interrupted"], true);
    }
}
