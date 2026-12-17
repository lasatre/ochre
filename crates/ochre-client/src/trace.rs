//! Start-up counters behind `OCHRE_UI_TRACE` (Phase 7.3, S33): stage times, bytes received by
//! kind and the process's resident memory, printed on stderr. Nothing happens when the variable
//! is unset except one flag read per message.

use ochre_core::time::Instant;
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use ochre_wire::ServerMessage;

static ON: OnceLock<bool> = OnceLock::new();
static START: OnceLock<Instant> = OnceLock::new();
static RSS: OnceLock<fn() -> u64> = OnceLock::new();
static BYTES: Mutex<BTreeMap<&'static str, (u64, u64)>> = Mutex::new(BTreeMap::new());

/// Whether `OCHRE_UI_TRACE` is set (to anything but empty or `0`).
pub fn enabled() -> bool {
    *ON.get_or_init(|| std::env::var("OCHRE_UI_TRACE").is_ok_and(|v| !v.is_empty() && v != "0"))
}

/// Starts the clock the stage times count from; the first call wins.
pub fn start() {
    if enabled() {
        START.get_or_init(Instant::now);
    }
}

/// How to read this process's resident bytes (the client crate has no OS dependency).
pub fn set_rss(read: fn() -> u64) {
    let _ = RSS.set(read);
}

/// Adds `bytes` to the counter `kind`.
pub fn bytes(kind: &'static str, bytes: usize) {
    if !enabled() {
        return;
    }
    let mut counters = BYTES.lock().unwrap_or_else(|e| e.into_inner());
    let entry = counters.entry(kind).or_default();
    entry.0 += 1;
    entry.1 += bytes as u64;
}

/// Counts what the host sent, by message kind, as the JSON a socket carries.
pub(crate) fn received(message: &ServerMessage) {
    if !enabled() {
        return;
    }
    let kind = match message {
        ServerMessage::Hello { .. } => "hello",
        ServerMessage::Snapshot { .. } => "snapshot",
        ServerMessage::Events { .. } => "events",
        ServerMessage::ThreadEvents { .. } => "thread-events",
        ServerMessage::ThreadSnapshot { .. } => "thread-snapshot",
        ServerMessage::Synchronized { .. } => "synchronized",
        ServerMessage::ThreadSummaries { .. } => "thread-summaries",
        ServerMessage::Response { .. } => "response",
        ServerMessage::Push { .. } => "push",
    };
    bytes(kind, serde_json::to_vec(message).map_or(0, |v| v.len()));
}

/// Prints one stage: milliseconds since [`start`] and resident bytes.
pub fn mark(stage: &str) {
    if !enabled() {
        return;
    }
    let ms = START
        .get()
        .map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0);
    let rss = RSS.get().map_or(0, |read| read());
    eprintln!("OCHRE_TRACE stage={stage} ms={ms:.1} rss={rss}");
}

/// Prints the byte counters collected so far.
pub fn report(stage: &str) {
    if !enabled() {
        return;
    }
    let counters = BYTES.lock().unwrap_or_else(|e| e.into_inner());
    for (kind, (count, bytes)) in counters.iter() {
        eprintln!("OCHRE_TRACE bytes stage={stage} kind={kind} count={count} bytes={bytes}");
    }
}
