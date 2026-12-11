//! T3's resource monitor, in process: samples the owner's process tree, keeps an hour of history
//! and signals descendants.
//!
//! T3 does this in a native sidecar (`native/resource-monitor`) and a server model
//! (`resourceTelemetry/Model.ts`); Ochre is one process, so a thread samples on demand: only
//! while someone holds a [`ProcessMonitorGuard`] (the Diagnostics page, or a tool call).
//!
//! Only the owner and its descendants are ever opened. On Windows, sysinfo opens every process it
//! lists with `PROCESS_VM_READ`, which anti-cheat software flags (T3's note in `main.rs`), so the
//! tracked set comes from the owner's job object ([`crate::process::contained_pids`]) and sysinfo
//! is only asked about those pids. Elsewhere sysinfo lists names and parents (no handles) and the
//! descendants are picked from that.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use serde::Serialize;

/// T3's `SAMPLE_INTERVAL_MS`.
pub const SAMPLE_INTERVAL_MS: u64 = 1_000;
/// T3's `MAX_DELTA_INTERVAL_MS`: a longer gap between samples gives no rate.
const MAX_DELTA_INTERVAL_MS: u64 = 30_000;
/// T3's `HISTORY_RETENTION_MS` and `MAX_HISTORY_WINDOW_MS`.
pub const MAX_HISTORY_WINDOW_MS: u64 = 60 * 60_000;
/// T3's `MAX_HISTORY_SNAPSHOTS` and `MAX_HISTORY_RETAINED_ENTRIES`.
const MAX_SAMPLES: usize = 3_600;
const MAX_RETAINED_ENTRIES: usize = 20_000;

/// T3 gives every descendant of the server `server-child` and the server itself `server`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProcessCategory {
    Server,
    ServerChild,
}

/// A process as the platform reports it, before rates and the tree.
#[derive(Clone, Debug, Default)]
pub struct RawProcess {
    pub pid: u32,
    pub ppid: u32,
    pub start_time_ms: u64,
    pub run_time_ms: u64,
    pub name: String,
    pub command: String,
    pub status: String,
    pub cpu_time_ms: u64,
    pub resident_bytes: u64,
    pub virtual_bytes: u64,
    pub io_read_bytes: u64,
    pub io_write_bytes: u64,
}

/// One row of the live process tree (T3's `ResourceTelemetryProcess`). A process is identified by
/// its pid and start time, so a reused pid is a different process.
#[derive(Clone, Debug, Serialize)]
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
#[derive(Clone, Debug, Default, Serialize)]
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

#[derive(Clone, Debug, Serialize)]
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

#[derive(Clone, Copy, Debug, Default)]
struct Counters {
    cpu_time_ms: u64,
    io_read_bytes: u64,
    io_write_bytes: u64,
    starts: u64,
    exits: u64,
}

struct Previous {
    at_ms: u64,
    cpu_time_ms: u64,
    io_read_bytes: u64,
    io_write_bytes: u64,
    peak_resident_bytes: u64,
    first_seen_ms: u64,
    meta: Arc<Meta>,
}

/// What stays the same for a process's whole life, shared by every retained sample.
struct Meta {
    pid: u32,
    start_time_ms: u64,
    name: String,
    command: String,
    category: ProcessCategory,
    first_seen_ms: u64,
}

struct ProcessSample {
    meta: Arc<Meta>,
    ppid: u32,
    depth: u32,
    cpu_percent: f64,
    cpu_time_delta_ms: u64,
    resident_bytes: u64,
    io_read_delta: u64,
    io_write_delta: u64,
}

struct Sample {
    at_ms: u64,
    cpu_percent: f64,
    resident_bytes: u64,
    process_count: usize,
    io_read_delta: u64,
    io_write_delta: u64,
    processes: Vec<ProcessSample>,
}

/// The monitor's model: previous readings, the latest snapshot and the retained samples.
pub struct Core {
    root_pid: u32,
    previous: HashMap<(u32, u64), Previous>,
    counters: Counters,
    samples: VecDeque<Sample>,
    retained_entries: usize,
    seq: u64,
    latest: Option<Arc<ProcessSnapshot>>,
}

fn delta(current: u64, previous: u64, elapsed_ms: u64) -> u64 {
    if elapsed_ms == 0 || elapsed_ms > MAX_DELTA_INTERVAL_MS || current < previous {
        0
    } else {
        current - previous
    }
}

/// The tree T3's `orderProcessTree` shows: the owner first, each process followed by its
/// children by pid. A process whose parent is not in the list (it exited, or its pid was reused
/// by a younger process) hangs off the owner.
fn tree_order(raws: &[RawProcess], root_pid: u32) -> Vec<(usize, u32, u32)> {
    let index: HashMap<u32, usize> = raws.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
    let parent_of = |p: &RawProcess| -> Option<u32> {
        if p.pid == root_pid {
            return None;
        }
        let parent_ok = index.get(&p.ppid).is_some_and(|&i| {
            p.ppid != p.pid && raws[i].start_time_ms <= p.start_time_ms && raws[i].pid != p.pid
        });
        if parent_ok {
            Some(p.ppid)
        } else if index.contains_key(&root_pid) {
            Some(root_pid)
        } else {
            None
        }
    };
    let mut children: HashMap<u32, Vec<usize>> = HashMap::new();
    let mut tops = Vec::new();
    for (i, p) in raws.iter().enumerate() {
        match parent_of(p) {
            Some(parent) => children.entry(parent).or_default().push(i),
            None => tops.push(i),
        }
    }
    for list in children.values_mut() {
        list.sort_by_key(|&i| raws[i].pid);
    }
    tops.sort_by_key(|&i| (raws[i].pid != root_pid, raws[i].pid));
    let mut out = Vec::with_capacity(raws.len());
    let mut seen = HashSet::new();
    let mut stack: Vec<(usize, u32)> = tops.into_iter().rev().map(|i| (i, 0)).collect();
    while let Some((i, depth)) = stack.pop() {
        let p = &raws[i];
        if !seen.insert(p.pid) {
            continue;
        }
        let parent = parent_of(p).unwrap_or(0);
        out.push((i, depth, parent));
        if let Some(kids) = children.get(&p.pid) {
            for &kid in kids.iter().rev() {
                stack.push((kid, depth + 1));
            }
        }
    }
    out
}

impl Core {
    pub fn new(root_pid: u32) -> Self {
        Self {
            root_pid,
            previous: HashMap::new(),
            counters: Counters::default(),
            samples: VecDeque::new(),
            retained_entries: 0,
            seq: 0,
            latest: None,
        }
    }

    /// Takes one reading: rates from the change since the last one (T3's `Model.ts`), the tree,
    /// the aggregates, and a retained sample for the history.
    pub fn ingest(
        &mut self,
        raws: Vec<RawProcess>,
        at_ms: u64,
        sample_interval_ms: u64,
        note: Option<String>,
    ) -> Arc<ProcessSnapshot> {
        let order = tree_order(&raws, self.root_pid);
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for &(i, _, parent) in &order {
            if raws[i].pid != self.root_pid {
                children.entry(parent).or_default().push(raws[i].pid);
            }
        }
        let mut next_previous = HashMap::with_capacity(raws.len());
        let mut entries = Vec::with_capacity(raws.len());
        let mut sample_processes = Vec::with_capacity(raws.len());
        let mut counters = self.counters;
        for (i, depth, parent) in order {
            let raw = &raws[i];
            let key = (raw.pid, raw.start_time_ms);
            let previous = self.previous.remove(&key);
            let (elapsed, cpu_delta, read_delta, write_delta) = match &previous {
                Some(prev) => {
                    let elapsed = at_ms.saturating_sub(prev.at_ms);
                    (
                        elapsed,
                        delta(raw.cpu_time_ms, prev.cpu_time_ms, elapsed),
                        delta(raw.io_read_bytes, prev.io_read_bytes, elapsed),
                        delta(raw.io_write_bytes, prev.io_write_bytes, elapsed),
                    )
                }
                None => {
                    counters.starts += 1;
                    (0, 0, 0, 0)
                }
            };
            counters.cpu_time_ms += cpu_delta;
            counters.io_read_bytes += read_delta;
            counters.io_write_bytes += write_delta;
            let measured = previous.is_some() && elapsed > 0 && elapsed <= MAX_DELTA_INTERVAL_MS;
            let per_second = |bytes: u64| {
                if elapsed > 0 {
                    bytes as f64 * 1_000.0 / elapsed as f64
                } else {
                    0.0
                }
            };
            let cpu_percent = if measured {
                cpu_delta as f64 / elapsed as f64 * 100.0
            } else {
                0.0
            };
            let category = if raw.pid == self.root_pid {
                ProcessCategory::Server
            } else {
                ProcessCategory::ServerChild
            };
            let first_seen_ms = previous.as_ref().map_or(at_ms, |p| p.first_seen_ms);
            let peak = previous
                .as_ref()
                .map_or(0, |p| p.peak_resident_bytes)
                .max(raw.resident_bytes);
            let meta = match previous {
                Some(prev) => prev.meta,
                None => Arc::new(Meta {
                    pid: raw.pid,
                    start_time_ms: raw.start_time_ms,
                    name: raw.name.clone(),
                    command: raw.command.clone(),
                    category,
                    first_seen_ms,
                }),
            };
            let child_pids = children.remove(&raw.pid).unwrap_or_default();
            entries.push(ProcessEntry {
                pid: raw.pid,
                start_time_ms: raw.start_time_ms,
                ppid: if raw.pid == self.root_pid {
                    raw.ppid
                } else {
                    parent
                },
                child_pids,
                depth,
                name: raw.name.clone(),
                command: raw.command.clone(),
                status: raw.status.clone(),
                category,
                cpu_percent,
                cpu_time_ms: raw.cpu_time_ms,
                resident_bytes: raw.resident_bytes,
                peak_resident_bytes: peak,
                virtual_bytes: raw.virtual_bytes,
                io_read_bytes: raw.io_read_bytes,
                io_write_bytes: raw.io_write_bytes,
                io_read_bytes_per_second: per_second(read_delta),
                io_write_bytes_per_second: per_second(write_delta),
                run_time_ms: raw.run_time_ms,
                first_seen_ms,
            });
            sample_processes.push(ProcessSample {
                meta: meta.clone(),
                ppid: entries.last().map_or(0, |e| e.ppid),
                depth,
                cpu_percent,
                cpu_time_delta_ms: cpu_delta,
                resident_bytes: raw.resident_bytes,
                io_read_delta: read_delta,
                io_write_delta: write_delta,
            });
            next_previous.insert(
                key,
                Previous {
                    at_ms,
                    cpu_time_ms: raw.cpu_time_ms,
                    io_read_bytes: raw.io_read_bytes,
                    io_write_bytes: raw.io_write_bytes,
                    peak_resident_bytes: peak,
                    first_seen_ms,
                    meta,
                },
            );
        }
        // What is left of the old readings exited.
        counters.exits += self.previous.len() as u64;
        self.previous = next_previous;
        self.counters = counters;

        let total = Aggregate {
            process_count: entries.len(),
            current_cpu_percent: entries.iter().map(|e| e.cpu_percent).sum(),
            cpu_time_ms: counters.cpu_time_ms,
            current_rss_bytes: entries.iter().map(|e| e.resident_bytes).sum(),
            peak_rss_bytes: entries.iter().map(|e| e.peak_resident_bytes).sum(),
            io_read_bytes: counters.io_read_bytes,
            io_write_bytes: counters.io_write_bytes,
            io_read_bytes_per_second: entries.iter().map(|e| e.io_read_bytes_per_second).sum(),
            io_write_bytes_per_second: entries.iter().map(|e| e.io_write_bytes_per_second).sum(),
            process_starts: counters.starts,
            process_exits: counters.exits,
        };
        self.retain(Sample {
            at_ms,
            cpu_percent: total.current_cpu_percent,
            resident_bytes: total.current_rss_bytes,
            process_count: total.process_count,
            io_read_delta: sample_processes.iter().map(|p| p.io_read_delta).sum(),
            io_write_delta: sample_processes.iter().map(|p| p.io_write_delta).sum(),
            processes: sample_processes,
        });
        self.seq += 1;
        let snapshot = Arc::new(ProcessSnapshot {
            sampled_at_ms: at_ms,
            sample_interval_ms,
            owner_pid: self.root_pid,
            processes: entries,
            total,
            note,
        });
        self.latest = Some(snapshot.clone());
        snapshot
    }

    fn retain(&mut self, sample: Sample) {
        self.retained_entries += 1 + sample.processes.len();
        let at = sample.at_ms;
        self.samples.push_back(sample);
        while let Some(front) = self.samples.front() {
            let over = at.saturating_sub(front.at_ms) > MAX_HISTORY_WINDOW_MS
                || self.samples.len() > MAX_SAMPLES
                || self.retained_entries > MAX_RETAINED_ENTRIES;
            if !over || self.samples.len() == 1 {
                break;
            }
            if let Some(old) = self.samples.pop_front() {
                self.retained_entries -= 1 + old.processes.len();
            }
        }
    }

    /// Why a signal to this identity must be refused, from the latest reading (T3's
    /// `ProcessDiagnostics.signal`). `fresh` is whether that reading just succeeded.
    pub fn signal_refusal(
        &self,
        pid: u32,
        start_time_ms: u64,
        fresh: bool,
        own_pid: u32,
    ) -> Option<String> {
        if pid == own_pid {
            return Some("Refusing to signal the Ochre owner process.".to_owned());
        }
        if !fresh {
            return Some(format!(
                "Could not refresh process {pid}; refusing to signal a stale identity."
            ));
        }
        let selected = self.latest.as_ref().and_then(|s| {
            s.processes
                .iter()
                .find(|p| p.pid == pid && p.start_time_ms == start_time_ms)
        });
        match selected {
            None => Some(format!(
                "Process {pid} no longer matches the selected process identity."
            )),
            Some(p) if p.category != ProcessCategory::ServerChild => Some(format!(
                "Process {pid} is not a signalable Ochre backend descendant."
            )),
            Some(_) => None,
        }
    }

    pub fn latest(&self) -> Option<Arc<ProcessSnapshot>> {
        self.latest.clone()
    }

    pub fn seq(&self) -> u64 {
        self.seq
    }
}

// ---- History ----

/// T3's `ResourceTelemetryHistoryBucket`.
#[derive(Clone, Debug, Serialize)]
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
#[derive(Clone, Debug, Serialize)]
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

#[derive(Clone, Debug, Serialize)]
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

impl Core {
    /// T3's `buildResourceTelemetryHistory` over the retained samples. A sample whose reading
    /// began before the window counts only the part inside it.
    pub fn history(&self, window_ms: u64, bucket_ms: u64, now_ms: u64) -> History {
        let (window_ms, bucket_ms) = normalize_window(window_ms, bucket_ms);
        let start = now_ms.saturating_sub(window_ms);
        let mut in_window: Vec<(&Sample, f64)> = Vec::new();
        let mut previous_at: Option<u64> = None;
        for sample in self.samples.iter().filter(|s| s.at_ms <= now_ms) {
            let fraction = match previous_at {
                Some(prev) if prev < start && sample.at_ms > prev => {
                    ((sample.at_ms.saturating_sub(start)) as f64 / (sample.at_ms - prev) as f64)
                        .clamp(0.0, 1.0)
                }
                _ => 1.0,
            };
            previous_at = Some(sample.at_ms);
            if sample.at_ms >= start {
                in_window.push((sample, fraction));
            }
        }
        let scaled = |value: u64, fraction: f64| {
            if fraction >= 1.0 {
                value
            } else {
                (value as f64 * fraction).round() as u64
            }
        };

        // One cursor walks the sorted samples across all buckets.
        let mut buckets = Vec::new();
        let mut index = 0;
        let mut bucket_start = start;
        while bucket_start < now_ms {
            let end = (bucket_start + bucket_ms).min(now_ms);
            let last = end == now_ms;
            while index < in_window.len() && in_window[index].0.at_ms < bucket_start {
                index += 1;
            }
            let (mut count, mut cpu_total, mut max_cpu) = (0usize, 0.0, 0.0f64);
            let (mut max_rss, mut max_count, mut read, mut write) = (0u64, 0usize, 0u64, 0u64);
            while index < in_window.len() {
                let (sample, fraction) = in_window[index];
                if if last {
                    sample.at_ms > end
                } else {
                    sample.at_ms >= end
                } {
                    break;
                }
                count += 1;
                cpu_total += sample.cpu_percent;
                max_cpu = max_cpu.max(sample.cpu_percent);
                max_rss = max_rss.max(sample.resident_bytes);
                max_count = max_count.max(sample.process_count);
                read += scaled(sample.io_read_delta, fraction);
                write += scaled(sample.io_write_delta, fraction);
                index += 1;
            }
            buckets.push(HistoryBucket {
                started_at_ms: bucket_start,
                ended_at_ms: end,
                avg_cpu_percent: if count == 0 {
                    0.0
                } else {
                    cpu_total / count as f64
                },
                max_cpu_percent: max_cpu,
                max_rss_bytes: max_rss,
                io_read_bytes: read,
                io_write_bytes: write,
                max_process_count: max_count,
            });
            bucket_start += bucket_ms;
        }

        struct Acc {
            summary: ProcessSummary,
            cpu_total: f64,
        }
        let mut by_identity: HashMap<(u32, u64), Acc> = HashMap::new();
        let mut retained = in_window.len();
        for (sample, fraction) in &in_window {
            for p in &sample.processes {
                retained += 1;
                let acc = by_identity
                    .entry((p.meta.pid, p.meta.start_time_ms))
                    .or_insert_with(|| Acc {
                        summary: ProcessSummary {
                            pid: p.meta.pid,
                            start_time_ms: p.meta.start_time_ms,
                            ppid: p.ppid,
                            depth: p.depth,
                            name: p.meta.name.clone(),
                            command: p.meta.command.clone(),
                            category: p.meta.category,
                            first_seen_ms: p.meta.first_seen_ms,
                            last_seen_ms: sample.at_ms,
                            current_cpu_percent: 0.0,
                            avg_cpu_percent: 0.0,
                            max_cpu_percent: 0.0,
                            cpu_time_ms: 0,
                            current_rss_bytes: 0,
                            peak_rss_bytes: 0,
                            io_read_bytes: 0,
                            io_write_bytes: 0,
                            sample_count: 0,
                        },
                        cpu_total: 0.0,
                    });
                let s = &mut acc.summary;
                s.ppid = p.ppid;
                s.depth = p.depth;
                s.last_seen_ms = sample.at_ms;
                s.current_cpu_percent = p.cpu_percent;
                s.max_cpu_percent = s.max_cpu_percent.max(p.cpu_percent);
                s.cpu_time_ms += scaled(p.cpu_time_delta_ms, *fraction);
                s.current_rss_bytes = p.resident_bytes;
                s.peak_rss_bytes = s.peak_rss_bytes.max(p.resident_bytes);
                s.io_read_bytes += scaled(p.io_read_delta, *fraction);
                s.io_write_bytes += scaled(p.io_write_delta, *fraction);
                s.sample_count += 1;
                acc.cpu_total += p.cpu_percent;
            }
        }
        let mut top_processes: Vec<ProcessSummary> = by_identity
            .into_values()
            .map(|mut acc| {
                acc.summary.avg_cpu_percent = acc.cpu_total / acc.summary.sample_count as f64;
                acc.summary
            })
            .collect();
        top_processes.sort_by(|a, b| {
            b.cpu_time_ms
                .cmp(&a.cpu_time_ms)
                .then(b.peak_rss_bytes.cmp(&a.peak_rss_bytes))
                .then(a.pid.cmp(&b.pid))
        });
        History {
            read_at_ms: now_ms,
            window_ms,
            bucket_ms,
            sample_interval_ms: self.latest.as_ref().map_or(0, |s| s.sample_interval_ms),
            retained_sample_count: retained,
            buckets,
            top_processes,
        }
    }
}

// ---- Reading the platform ----

/// The pids to read, from rows of `(pid, parent, start time ms)`: the root and everything that
/// started under it. A child that began before its parent is a reused parent pid, not a child.
pub fn select_tracked(rows: &[(u32, u32, u64)], root: u32) -> Vec<u32> {
    let mut children: HashMap<u32, Vec<(u32, u64)>> = HashMap::new();
    let mut start_of = HashMap::new();
    for &(pid, ppid, start) in rows {
        if pid != ppid {
            children.entry(ppid).or_default().push((pid, start));
        }
        start_of.insert(pid, start);
    }
    let Some(&root_start) = start_of.get(&root) else {
        return Vec::new();
    };
    let mut tracked = vec![root];
    let mut seen: HashSet<u32> = HashSet::from([root]);
    let mut queue = VecDeque::from([(root, root_start)]);
    while let Some((pid, start)) = queue.pop_front() {
        for &(child, child_start) in children.get(&pid).into_iter().flatten() {
            if child_start >= start && seen.insert(child) {
                tracked.push(child);
                queue.push_back((child, child_start));
            }
        }
    }
    tracked
}

fn refresh_kind() -> sysinfo::ProcessRefreshKind {
    sysinfo::ProcessRefreshKind::nothing()
        .with_memory()
        .with_cpu()
        .with_disk_usage()
        .with_cmd(sysinfo::UpdateKind::Always)
        .without_tasks()
}

/// Reads the owner and its descendants. A fresh `System` each time means no handle outlives a
/// reading, and a reused pid can never inherit the old process's handle.
fn read_tree(root_pid: u32) -> (Vec<RawProcess>, Option<String>) {
    use sysinfo::{Pid, ProcessesToUpdate, System};
    let mut system = System::new();
    let mut note = None;
    let tracked: Vec<u32> = if cfg!(windows) {
        match crate::process::contained_pids() {
            Some(mut pids) => {
                if !pids.contains(&root_pid) {
                    pids.push(root_pid);
                }
                pids
            }
            None => {
                note = Some(
                    "Ochre's job object is unavailable, so only the Ochre process is listed."
                        .to_owned(),
                );
                vec![root_pid]
            }
        }
    } else {
        // Names and parents only: no process is opened for this.
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            sysinfo::ProcessRefreshKind::nothing().without_tasks(),
        );
        let rows: Vec<(u32, u32, u64)> = system
            .processes()
            .iter()
            .map(|(pid, p)| {
                (
                    pid.as_u32(),
                    p.parent().map_or(0, Pid::as_u32),
                    p.start_time().saturating_mul(1_000),
                )
            })
            .collect();
        select_tracked(&rows, root_pid)
    };
    let pids: Vec<Pid> = tracked.iter().map(|p| Pid::from_u32(*p)).collect();
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&pids), true, refresh_kind());
    let raws = pids
        .iter()
        .filter_map(|pid| {
            let p = system.process(*pid)?;
            let name = p.name().to_string_lossy().into_owned();
            let command = p
                .cmd()
                .iter()
                .map(|part| part.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" ");
            let usage = p.disk_usage();
            Some(RawProcess {
                pid: pid.as_u32(),
                ppid: p.parent().map_or(0, Pid::as_u32),
                start_time_ms: p.start_time().saturating_mul(1_000),
                run_time_ms: p.run_time().saturating_mul(1_000),
                command: if command.is_empty() {
                    name.clone()
                } else {
                    command
                },
                name,
                status: format!("{:?}", p.status()),
                cpu_time_ms: p.accumulated_cpu_time(),
                resident_bytes: p.memory(),
                virtual_bytes: p.virtual_memory(),
                io_read_bytes: usage.total_read_bytes,
                io_write_bytes: usage.total_written_bytes,
            })
        })
        .collect();
    (raws, note)
}

/// Ends one process through sysinfo: where the platform has an interrupt, that; otherwise the
/// process is killed, which is also what Node does on Windows for SIGINT.
fn send_signal(pid: u32, signal: ProcessSignal) -> Result<(), String> {
    use sysinfo::{Pid, ProcessesToUpdate, Signal, System};
    let mut system = System::new();
    let target = [Pid::from_u32(pid)];
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&target),
        true,
        sysinfo::ProcessRefreshKind::nothing().without_tasks(),
    );
    let process = system
        .process(target[0])
        .ok_or_else(|| format!("Process {pid} has already exited."))?;
    let sent = match signal {
        ProcessSignal::Interrupt => process
            .kill_with(Signal::Interrupt)
            .unwrap_or_else(|| process.kill()),
        ProcessSignal::Kill => process.kill(),
    };
    if sent {
        Ok(())
    } else {
        Err(format!("Failed to signal process {pid}."))
    }
}

// ---- The monitor ----

/// T3's `ServerProcessSignal`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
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
#[derive(Clone, Debug, Serialize)]
pub struct SignalResult {
    pub pid: u32,
    pub signal: &'static str,
    pub signaled: bool,
    pub message: Option<String>,
}

struct Shared {
    subscribers: Mutex<usize>,
    wake: Condvar,
    /// Which sampler thread is the current one; an older one ends (see [`ProcessMonitor::retry`]).
    generation: AtomicU64,
}

struct Inner {
    shared: Arc<Shared>,
    core: Mutex<Core>,
    /// One reading at a time, so rates are never computed from out-of-order samples.
    reading: Mutex<()>,
    /// Whether the sampler thread of the current generation was started.
    thread: Mutex<bool>,
    /// The sampler thread could not be started.
    failed: AtomicBool,
    restarts: AtomicU64,
    /// How long the last reading took.
    collect_micros: AtomicU64,
    root_pid: u32,
}

/// T3's `ResourceTelemetrySourceStatus`, as far as one in-process sampler has them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Health {
    pub status: Status,
    /// How long the last reading took.
    pub collection_micros: u64,
    /// Times "Retry monitor" restarted the sampler.
    pub restarts: u64,
}

/// Keeps the monitor sampling every second while held.
pub struct ProcessMonitorGuard {
    shared: Arc<Shared>,
}

impl Drop for ProcessMonitorGuard {
    fn drop(&mut self) {
        let mut subscribers = lock(&self.shared.subscribers);
        *subscribers = subscribers.saturating_sub(1);
        self.shared.wake.notify_all();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Clone)]
pub struct ProcessMonitor {
    inner: Arc<Inner>,
}

impl ProcessMonitor {
    /// Monitors `root_pid` and its descendants. Nothing runs until someone subscribes or asks.
    pub fn new(root_pid: u32) -> Self {
        Self {
            inner: Arc::new(Inner {
                shared: Arc::new(Shared {
                    subscribers: Mutex::new(0),
                    wake: Condvar::new(),
                    generation: AtomicU64::new(0),
                }),
                core: Mutex::new(Core::new(root_pid)),
                reading: Mutex::new(()),
                thread: Mutex::new(false),
                failed: AtomicBool::new(false),
                restarts: AtomicU64::new(0),
                collect_micros: AtomicU64::new(0),
                root_pid,
            }),
        }
    }

    /// Samples every second until the guard is dropped (T3: live only with a subscriber).
    pub fn subscribe(&self) -> ProcessMonitorGuard {
        *lock(&self.inner.shared.subscribers) += 1;
        self.inner.shared.wake.notify_all();
        self.start_sampler();
        ProcessMonitorGuard {
            shared: self.inner.shared.clone(),
        }
    }

    /// Starts the sampler thread of the current generation unless it runs already.
    fn start_sampler(&self) {
        let mut started = lock(&self.inner.thread);
        if *started {
            return;
        }
        let weak = Arc::downgrade(&self.inner);
        let shared = self.inner.shared.clone();
        let generation = shared.generation.load(Ordering::SeqCst);
        match std::thread::Builder::new()
            .name("ochre-process-monitor".into())
            .spawn(move || run(weak, shared, generation))
        {
            Ok(_) => {
                *started = true;
                self.inner.failed.store(false, Ordering::SeqCst);
            }
            Err(e) => {
                self.inner.failed.store(true, Ordering::SeqCst);
                tracing::warn!(error = %e, "could not start the process monitor");
            }
        }
    }

    /// T3's "Retry monitor": ends the sampler thread and starts a new one, then reads at once.
    /// Blocks for the reading.
    pub fn retry(&self) -> Arc<ProcessSnapshot> {
        self.inner.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.inner.restarts.fetch_add(1, Ordering::SeqCst);
        *lock(&self.inner.thread) = false;
        self.inner.shared.wake.notify_all();
        if *lock(&self.inner.shared.subscribers) > 0 {
            self.start_sampler();
        }
        self.sample_now()
    }

    /// How the sampler is doing (T3's collector health).
    pub fn health(&self) -> Health {
        let subscribed = *lock(&self.inner.shared.subscribers) > 0;
        let latest = self.latest();
        let status = if self.inner.failed.load(Ordering::SeqCst) {
            Status::Unavailable
        } else if let Some(s) = latest.as_ref() {
            if s.note.is_some() {
                Status::Degraded
            } else if subscribed
                && now_ms().saturating_sub(s.sampled_at_ms) > 5 * SAMPLE_INTERVAL_MS
            {
                Status::Stopped
            } else {
                Status::Healthy
            }
        } else {
            Status::Starting
        };
        Health {
            status,
            collection_micros: self.inner.collect_micros.load(Ordering::SeqCst),
            restarts: self.inner.restarts.load(Ordering::SeqCst),
        }
    }

    fn interval_ms(&self) -> u64 {
        if *lock(&self.inner.shared.subscribers) > 0 {
            SAMPLE_INTERVAL_MS
        } else {
            0
        }
    }

    /// Reads the tree now. Blocks for the read, so call it off the UI thread.
    pub fn sample_now(&self) -> Arc<ProcessSnapshot> {
        let _reading = lock(&self.inner.reading);
        let started = Instant::now();
        let (raws, note) = read_tree(self.inner.root_pid);
        self.inner
            .collect_micros
            .store(started.elapsed().as_micros() as u64, Ordering::SeqCst);
        lock(&self.inner.core).ingest(raws, now_ms(), self.interval_ms(), note)
    }

    /// The latest reading without taking one.
    pub fn latest(&self) -> Option<Arc<ProcessSnapshot>> {
        lock(&self.inner.core).latest()
    }

    /// Counts the readings taken, so a viewer can tell when there is a new one.
    pub fn seq(&self) -> u64 {
        lock(&self.inner.core).seq()
    }

    pub fn history(&self, window_ms: u64, bucket_ms: u64) -> History {
        lock(&self.inner.core).history(window_ms, bucket_ms, now_ms())
    }

    /// A reading with rates: the latest while it is under two seconds old (or someone is
    /// sampling), otherwise two readings a moment apart. Blocks.
    pub fn snapshot_with_rates(&self) -> Arc<ProcessSnapshot> {
        if let Some(latest) = self.latest()
            && now_ms().saturating_sub(latest.sampled_at_ms) < 2 * SAMPLE_INTERVAL_MS
        {
            return latest;
        }
        self.sample_now();
        std::thread::sleep(Duration::from_millis(400));
        self.sample_now()
    }

    /// T3's `ProcessDiagnostics.signal`: refuses the owner, a stale identity and anything that
    /// is not a descendant, then signals. Blocks.
    pub fn signal(&self, pid: u32, start_time_ms: u64, signal: ProcessSignal) -> SignalResult {
        let result = |signaled: bool, message: Option<String>| SignalResult {
            pid,
            signal: signal.name(),
            signaled,
            message,
        };
        let own = std::process::id();
        if pid == own {
            return result(
                false,
                lock(&self.inner.core).signal_refusal(pid, start_time_ms, true, own),
            );
        }
        let fresh = !self.sample_now().processes.is_empty();
        if let Some(message) = lock(&self.inner.core).signal_refusal(pid, start_time_ms, fresh, own)
        {
            return result(false, Some(message));
        }
        match send_signal(pid, signal) {
            Ok(()) => {
                // So the next reading no longer lists it.
                self.sample_now();
                result(true, None)
            }
            Err(message) => result(false, Some(message)),
        }
    }
}

/// The sampler thread: idle until subscribed, then one reading a second. It ends when the
/// monitor is dropped.
fn run(weak: Weak<Inner>, shared: Arc<Shared>, generation: u64) {
    loop {
        {
            let mut subscribers = lock(&shared.subscribers);
            while *subscribers == 0 {
                let (guard, _) = shared
                    .wake
                    .wait_timeout(subscribers, Duration::from_secs(30))
                    .unwrap_or_else(|e| e.into_inner());
                subscribers = guard;
                if weak.strong_count() == 0
                    || shared.generation.load(Ordering::SeqCst) != generation
                {
                    return;
                }
            }
        }
        if shared.generation.load(Ordering::SeqCst) != generation {
            return;
        }
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let started = Instant::now();
        ProcessMonitor { inner }.sample_now();
        let mut subscribers = lock(&shared.subscribers);
        while *subscribers > 0 {
            let left = Duration::from_millis(SAMPLE_INTERVAL_MS).saturating_sub(started.elapsed());
            if left.is_zero() {
                break;
            }
            let (guard, _) = shared
                .wake
                .wait_timeout(subscribers, left)
                .unwrap_or_else(|e| e.into_inner());
            subscribers = guard;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sampler_reports_its_health_and_restarts_on_retry() {
        let monitor = ProcessMonitor::new(std::process::id());
        assert_eq!(monitor.health().status, Status::Starting);
        let snapshot = monitor.sample_now();
        let health = monitor.health();
        // A list with a note (no job object around a test process) reads as degraded.
        let expected = if snapshot.note.is_some() {
            Status::Degraded
        } else {
            Status::Healthy
        };
        assert_eq!(health.status, expected);
        assert_eq!(health.restarts, 0);
        assert!(health.collection_micros > 0);
        // A retry while someone watches starts a fresh sampler thread and reads at once.
        let guard = monitor.subscribe();
        let before = monitor.seq();
        monitor.retry();
        assert!(monitor.seq() > before);
        assert_eq!(monitor.health().restarts, 1);
        assert_ne!(monitor.health().status, Status::Starting);
        drop(guard);
        assert!(Status::Degraded.needs_retry() && Status::Stopped.needs_retry());
        assert!(!Status::Starting.needs_retry() && !Status::Healthy.needs_retry());
    }

    fn raw(pid: u32, ppid: u32, start: u64) -> RawProcess {
        RawProcess {
            pid,
            ppid,
            start_time_ms: start,
            name: format!("p{pid}"),
            command: format!("p{pid} --flag"),
            status: "Run".into(),
            ..Default::default()
        }
    }

    fn with(mut p: RawProcess, cpu: u64, rss: u64, read: u64, write: u64) -> RawProcess {
        p.cpu_time_ms = cpu;
        p.resident_bytes = rss;
        p.io_read_bytes = read;
        p.io_write_bytes = write;
        p
    }

    #[test]
    fn cpu_and_io_rates_come_from_the_change_between_readings() {
        let mut core = Core::new(1);
        let first = core.ingest(
            vec![with(raw(1, 0, 10), 500, 100, 1_000, 0)],
            10_000,
            1_000,
            None,
        );
        // The first reading has nothing to compare with.
        assert_eq!(first.processes[0].cpu_percent, 0.0);
        assert_eq!(first.total.process_starts, 1);
        let second = core.ingest(
            vec![with(raw(1, 0, 10), 1_000, 300, 3_000, 2_000)],
            12_000,
            1_000,
            None,
        );
        let p = &second.processes[0];
        // 500 ms of CPU in 2 s.
        assert!((p.cpu_percent - 25.0).abs() < 1e-9);
        assert!((p.io_read_bytes_per_second - 1_000.0).abs() < 1e-9);
        assert!((p.io_write_bytes_per_second - 1_000.0).abs() < 1e-9);
        assert_eq!(p.peak_resident_bytes, 300);
        assert_eq!(second.total.cpu_time_ms, 500);
        assert_eq!(second.total.io_read_bytes, 2_000);
        // A counter that went backwards, or a gap over 30 s, gives no rate.
        let third = core.ingest(
            vec![with(raw(1, 0, 10), 100, 50, 0, 0)],
            13_000,
            1_000,
            None,
        );
        assert_eq!(third.processes[0].cpu_percent, 0.0);
        assert_eq!(third.processes[0].peak_resident_bytes, 300);
        let fourth = core.ingest(
            vec![with(raw(1, 0, 10), 90_000, 50, 0, 0)],
            60_000,
            1_000,
            None,
        );
        assert_eq!(fourth.processes[0].cpu_percent, 0.0);
    }

    #[test]
    fn a_reused_pid_is_a_new_process_and_exits_are_counted() {
        let mut core = Core::new(1);
        core.ingest(
            vec![raw(1, 0, 10), with(raw(7, 1, 20), 1_000, 0, 0, 0)],
            1_000,
            1_000,
            None,
        );
        let snap = core.ingest(
            vec![raw(1, 0, 10), with(raw(7, 1, 99), 5, 0, 0, 0)],
            2_000,
            1_000,
            None,
        );
        let reused = snap.processes.iter().find(|p| p.pid == 7).expect("pid 7");
        // Its CPU time went from 1000 to 5 only if it were the same process.
        assert_eq!(reused.cpu_percent, 0.0);
        assert_eq!(reused.first_seen_ms, 2_000);
        assert_eq!(snap.total.process_starts, 3);
        assert_eq!(snap.total.process_exits, 1);
        assert_eq!(snap.total.cpu_time_ms, 0);
    }

    #[test]
    fn the_tree_orders_children_by_pid_with_depths_and_hangs_orphans_off_the_owner() {
        let mut core = Core::new(100);
        let snap = core.ingest(
            vec![
                raw(105, 101, 40),
                raw(100, 1, 10),
                raw(102, 100, 30),
                raw(101, 100, 20),
                raw(103, 101, 40),
                // Its parent is gone.
                raw(200, 999, 50),
                // Its parent pid was reused by a younger process.
                raw(300, 102, 5),
            ],
            1_000,
            1_000,
            None,
        );
        let rows: Vec<(u32, u32, u32)> = snap
            .processes
            .iter()
            .map(|p| (p.pid, p.depth, p.ppid))
            .collect();
        assert_eq!(
            rows,
            vec![
                (100, 0, 1),
                (101, 1, 100),
                (103, 2, 101),
                (105, 2, 101),
                (102, 1, 100),
                (200, 1, 100),
                (300, 1, 100),
            ]
        );
        assert_eq!(snap.processes[0].category, ProcessCategory::Server);
        assert_eq!(snap.processes[1].category, ProcessCategory::ServerChild);
        assert_eq!(snap.processes[1].child_pids, vec![103, 105]);
    }

    #[test]
    fn tracked_pids_are_the_owner_and_what_started_under_it() {
        let rows = [
            (1, 0, 5),
            (10, 1, 10),
            (11, 10, 11),
            (12, 10, 12),
            (13, 11, 13),
            (20, 1, 10),
            // Started before its parent, so the parent pid was reused.
            (30, 11, 2),
            // A cycle does not loop.
            (40, 41, 20),
            (41, 40, 20),
        ];
        let mut tracked = select_tracked(&rows, 10);
        tracked.sort_unstable();
        assert_eq!(tracked, vec![10, 11, 12, 13]);
        assert!(select_tracked(&rows, 999).is_empty());
    }

    #[test]
    fn signals_are_refused_unless_the_identity_is_a_live_descendant() {
        let mut core = Core::new(100);
        core.ingest(vec![raw(100, 1, 10), raw(101, 100, 20)], 1_000, 1_000, None);
        assert_eq!(
            core.signal_refusal(100, 10, true, 100).as_deref(),
            Some("Refusing to signal the Ochre owner process.")
        );
        assert_eq!(
            core.signal_refusal(101, 20, false, 5).as_deref(),
            Some("Could not refresh process 101; refusing to signal a stale identity.")
        );
        assert_eq!(
            core.signal_refusal(101, 21, true, 5).as_deref(),
            Some("Process 101 no longer matches the selected process identity.")
        );
        assert_eq!(
            core.signal_refusal(555, 20, true, 5).as_deref(),
            Some("Process 555 no longer matches the selected process identity.")
        );
        // The root is not a descendant.
        assert_eq!(
            core.signal_refusal(100, 10, true, 5).as_deref(),
            Some("Process 100 is not a signalable Ochre backend descendant.")
        );
        assert_eq!(core.signal_refusal(101, 20, true, 5), None);
    }

    #[test]
    fn history_buckets_average_and_sum_the_samples_in_each_bucket() {
        let mut core = Core::new(1);
        let mut cpu = 0;
        for second in 0..=40u64 {
            // 100 ms of CPU a second: 10 %, with a 60 % second at 20 s.
            cpu += if second == 20 { 600 } else { 100 };
            core.ingest(
                vec![
                    with(
                        raw(1, 0, 10),
                        cpu,
                        1_000 + second,
                        second * 100,
                        second * 50,
                    ),
                    raw(2, 1, 11),
                ],
                1_000_000 + second * 1_000,
                1_000,
                None,
            );
        }
        let now = 1_000_000 + 40_000;
        let history = core.history(40_000, 10_000, now);
        assert_eq!((history.window_ms, history.bucket_ms), (40_000, 10_000));
        assert_eq!(history.buckets.len(), 4);
        let second = &history.buckets[2];
        assert_eq!(second.started_at_ms, now - 20_000);
        assert!((second.max_cpu_percent - 60.0).abs() < 1e-9);
        assert!((second.avg_cpu_percent - (60.0 + 9.0 * 10.0) / 10.0).abs() < 1e-9);
        assert_eq!(second.max_process_count, 2);
        assert_eq!(history.buckets[1].io_read_bytes, 1_000);
        assert_eq!(history.buckets[1].io_write_bytes, 500);
        let owner = &history.top_processes[0];
        assert_eq!(owner.pid, 1);
        assert_eq!(owner.peak_rss_bytes, 1_040);
        assert_eq!(owner.sample_count, 41);
        assert_eq!(owner.cpu_time_ms, 100 * 40 + 500);
        assert_eq!(history.top_processes.len(), 2);
    }

    #[test]
    fn windows_and_buckets_clamp_like_t3() {
        assert_eq!(normalize_window(0, 0), (1_000, 1_000));
        assert_eq!(
            normalize_window(10 * MAX_HISTORY_WINDOW_MS, 5),
            (3_600_000, 1_000)
        );
        assert_eq!(normalize_window(60_000, 10 * 60_000), (60_000, 60_000));
    }

    #[test]
    fn retention_keeps_an_hour_and_the_entry_cap() {
        let mut core = Core::new(1);
        for i in 0..4_000u64 {
            core.ingest(vec![raw(1, 0, 10)], 1_000 + i * 1_000, 1_000, None);
        }
        assert_eq!(core.samples.len(), 3_600);
        // A gap longer than the hour drops everything before it.
        core.ingest(
            vec![raw(1, 0, 10)],
            1_000 + 4_000_000 + 3_700_000,
            1_000,
            None,
        );
        assert_eq!(core.samples.len(), 1);
    }

    #[test]
    fn names_fall_back_to_the_commands_first_token() {
        let mut p = raw(1, 0, 0);
        let mut core = Core::new(1);
        p.name = String::new();
        p.command = r#""/usr/bin/node" server.js"#.into();
        let snap = core.ingest(vec![p], 1, 1, None);
        assert_eq!(snap.processes[0].display_name(), "node");
    }

    #[test]
    fn the_monitor_reads_its_own_process() {
        let monitor = ProcessMonitor::new(std::process::id());
        let first = monitor.sample_now();
        let second = monitor.sample_now();
        let me = second
            .processes
            .iter()
            .find(|p| p.pid == std::process::id())
            .expect("the root is listed");
        assert_eq!(me.category, ProcessCategory::Server);
        assert!(me.resident_bytes > 0);
        assert!(me.start_time_ms > 0);
        assert!(!me.command.is_empty());
        assert_eq!(first.processes[0].start_time_ms, me.start_time_ms);
        assert_eq!(monitor.seq(), 2);
        // The owner is never signaled.
        let refused = monitor.signal(me.pid, me.start_time_ms, ProcessSignal::Kill);
        assert!(!refused.signaled);
        assert_eq!(
            refused.message.as_deref(),
            Some("Refusing to signal the Ochre owner process.")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_child_is_listed_and_can_be_signaled_by_identity() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("sleep");
        let monitor = ProcessMonitor::new(std::process::id());
        let snap = monitor.sample_now();
        let entry = snap
            .processes
            .iter()
            .find(|p| p.pid == child.id())
            .expect("the child is a descendant")
            .clone();
        assert_eq!(entry.depth, 1);
        let wrong = monitor.signal(entry.pid, entry.start_time_ms + 1_000, ProcessSignal::Kill);
        assert!(!wrong.signaled);
        let sent = monitor.signal(entry.pid, entry.start_time_ms, ProcessSignal::Kill);
        assert!(sent.signaled, "{:?}", sent.message);
        let _ = child.wait();
    }

    #[test]
    fn a_subscriber_makes_the_monitor_sample_and_dropping_it_stops() {
        let monitor = ProcessMonitor::new(std::process::id());
        let guard = monitor.subscribe();
        let deadline = Instant::now() + Duration::from_secs(10);
        while monitor.seq() < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(monitor.seq() >= 2);
        assert_eq!(
            monitor.latest().map(|s| s.sample_interval_ms),
            Some(SAMPLE_INTERVAL_MS)
        );
        drop(guard);
        std::thread::sleep(Duration::from_millis(300));
        let seq = monitor.seq();
        std::thread::sleep(Duration::from_millis(1_300));
        assert_eq!(monitor.seq(), seq);
    }
}
