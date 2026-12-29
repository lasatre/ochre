//! T3's `HostResources` (`resourceTelemetry/HostResources.ts`), in process: how loaded the
//! machine is (CPU, memory, disk) and whether work on it is stalling.
//!
//! T3 shares one pressure stream that samples every 5 s only while someone listens, and reads
//! a snapshot on request (cached for 5 s). Ochre is one process, so a thread samples every 5 s
//! only while a [`HostResourcesGuard`] is held (the thread details card shows machine load);
//! [`HostResources::current`] answers from the latest reading or takes one now.
//!
//! Pressure grading is T3's, platform by platform. Linux reads PSI; macOS and Linux without PSI
//! use the load average while the CPUs are nearly all busy; Windows has no PSI or load average,
//! so T3 grades only disk there, and so does this.

use crate::feeds::Changed;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

pub use ochre_wire::host_resources::{Level, Pressure, Reading, Snapshot, round_coarsely};
use sysinfo::{DiskRefreshKind, Disks, System};

/// T3's `PRESSURE_INTERVAL`.
pub const SAMPLE_INTERVAL: Duration = Duration::from_secs(5);
/// T3's `EPISODE_GAP_MS`: sampling stops while nobody listens, so after a longer gap a problem
/// may have cleared and returned.
const EPISODE_GAP_MS: u64 = 30_000;
/// T3's `MAX_UNREAD_PRESSURE_SAMPLES`.
const MAX_UNREAD_SAMPLES: u32 = 6;
/// T3's `CPU_SAMPLE_MAX_AGE_MS`.
const CPU_SAMPLE_MAX_AGE: Duration = Duration::from_secs(30);
/// The pause between two looks at the CPU when there is no recent reading (T3 sleeps 200 ms).
const CPU_WINDOW: Duration = Duration::from_millis(200);
/// A level is left only well below where it was entered, so it does not flicker.
const EXIT_RATIO: f64 = 0.4;
const SATURATED_CPU_IDLE: f64 = 0.1;
/// Memory stalls count only while less than this is to be had: the machine's also rise for a
/// group elsewhere that stalls at a limit of its own (T3).
const SHORT_MEMORY_SHARE: f64 = 0.1;
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// T3's `PressureLevels`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Levels {
    pub memory: Level,
    pub cpu: Level,
    pub io: Level,
    pub disk: Level,
}

/// T3's `PressureSample`, less what needs `sysctl` or T3's own slice for agents.
#[derive(Clone, Debug, Default)]
pub struct PressureSample {
    /// Linux PSI avg10 percentages for memory.
    pub memory_some: Option<f64>,
    pub memory_full: Option<f64>,
    /// The share of memory still to be had, on Linux.
    pub memory_available_share: Option<f64>,
    /// Linux PSI avg60 percentages; a minute, so a build's burst is not an overload.
    pub cpu_some: Option<f64>,
    pub io_full: Option<f64>,
    /// One-minute load average per CPU, where PSI is missing.
    pub load_per_cpu: Option<f64>,
    /// Share of CPU time idle since the previous sample.
    pub cpu_idle: Option<f64>,
    pub disk_free_bytes: Option<u64>,
    pub disk_total_bytes: Option<u64>,
}

/// A PSI file's `some` or `full` average over a window, in percent (T3's `psiAverage`).
pub fn psi_average(text: &str, kind: &str, window: &str) -> Option<f64> {
    let line = text.lines().find(|l| {
        l.strip_prefix(kind)
            .is_some_and(|rest| rest.starts_with(' '))
    })?;
    let key = format!("{window}=");
    line.split_whitespace()
        .find_map(|token| token.strip_prefix(key.as_str()))?
        .parse()
        .ok()
}

fn grade(previous: Level, value: Option<f64>, elevated: f64, severe: f64) -> Level {
    let Some(value) = value else {
        return Level::None;
    };
    let holds = |level: Level, threshold: f64| {
        value
            >= if previous >= level {
                threshold * EXIT_RATIO
            } else {
                threshold
            }
    };
    if holds(Level::Severe, severe) {
        Level::Severe
    } else if holds(Level::Elevated, elevated) {
        Level::Elevated
    } else {
        Level::None
    }
}

fn cpu_psi_level(previous: Level, cpu_some: f64) -> Level {
    grade(previous, Some(cpu_some), 25.0, 60.0)
}

/// Waiting work counts as CPU overload only while the CPUs are nearly all busy, with the same
/// hysteresis (load also counts disk waits).
fn while_cpus_busy(previous: Level, level: Level, idle: f64) -> Level {
    let busy = |at: Level| {
        idle < if previous >= at {
            SATURATED_CPU_IDLE / EXIT_RATIO
        } else {
            SATURATED_CPU_IDLE
        }
    };
    if level == Level::Severe && busy(Level::Severe) {
        Level::Severe
    } else if level != Level::None && busy(Level::Elevated) {
        Level::Elevated
    } else {
        Level::None
    }
}

pub fn disk_level(previous: Level, free: u64, total: u64) -> Level {
    let (free, total) = (free as f64, total as f64);
    let below = |level: Level, limit: f64| {
        free < if previous >= level {
            limit * 1.25
        } else {
            limit
        }
    };
    if below(Level::Severe, (5.0 * GIB).min(total * 0.05)) {
        Level::Severe
    } else if below(Level::Elevated, (20.0 * GIB).min(total * 0.15)) {
        Level::Elevated
    } else {
        Level::None
    }
}

/// T3's `nextPressureLevels`: an unreadable kind keeps its level.
pub fn next_levels(previous: Levels, s: &PressureSample) -> Levels {
    let memory = if s
        .memory_available_share
        .is_some_and(|share| share >= SHORT_MEMORY_SHARE)
        && (s.memory_some.is_some() || s.memory_full.is_some())
    {
        Level::None
    } else if s.memory_some.is_some() || s.memory_full.is_some() {
        grade(previous.memory, s.memory_some, 10.0, f64::INFINITY).max(grade(
            previous.memory,
            s.memory_full,
            2.0,
            10.0,
        ))
    } else {
        previous.memory
    };
    let cpu = match (s.cpu_some, s.load_per_cpu, s.cpu_idle) {
        (Some(some), _, None) => cpu_psi_level(previous.cpu, some),
        (Some(some), _, Some(idle)) => {
            while_cpus_busy(previous.cpu, cpu_psi_level(previous.cpu, some), idle)
        }
        (None, Some(load), Some(idle)) => while_cpus_busy(
            previous.cpu,
            grade(previous.cpu, Some(load), 1.5, 3.0),
            idle,
        ),
        _ => previous.cpu,
    };
    let io = if s.io_full.is_none() {
        previous.io
    } else {
        grade(previous.io, s.io_full, 10.0, 30.0)
    };
    let disk = match (s.disk_free_bytes, s.disk_total_bytes) {
        (Some(free), Some(total)) => disk_level(previous.disk, free, total),
        _ => previous.disk,
    };
    Levels {
        memory,
        cpu,
        io,
        disk,
    }
}

/// The grading's memory across samples: levels, how long a kind has gone unread, and since when
/// each severe kind has been severe.
#[derive(Default)]
pub struct Tracker {
    levels: Levels,
    /// Samples in a row that could not read memory, cpu, io, disk.
    unread: [u32; 4],
    last_sampled_at: Option<u64>,
    severe_since: BTreeMap<&'static str, u64>,
}

impl Tracker {
    pub fn levels(&self) -> Levels {
        self.levels
    }

    pub fn step(&mut self, s: &PressureSample, now_ms: u64) -> Pressure {
        let unread_now = [
            s.memory_some.is_none() && s.memory_full.is_none(),
            s.cpu_some.is_none() && (s.load_per_cpu.is_none() || s.cpu_idle.is_none()),
            s.io_full.is_none(),
            s.disk_free_bytes.is_none(),
        ];
        for (count, unread) in self.unread.iter_mut().zip(unread_now) {
            *count = if unread { *count + 1 } else { 0 };
        }
        let graded = next_levels(self.levels, s);
        // A vanished mount must not leave a warning up long after it ended.
        let pick = |level: Level, at: usize| {
            if self.unread[at] >= MAX_UNREAD_SAMPLES {
                Level::None
            } else {
                level
            }
        };
        let next = Levels {
            memory: pick(graded.memory, 0),
            cpu: pick(graded.cpu, 1),
            io: pick(graded.io, 2),
            disk: pick(graded.disk, 3),
        };
        self.levels = next;
        let unwatched = self
            .last_sampled_at
            .is_none_or(|before| now_ms.saturating_sub(before) > EPISODE_GAP_MS);
        self.last_sampled_at = Some(now_ms);
        let previous = std::mem::take(&mut self.severe_since);
        for (kind, level) in [
            ("memory", next.memory),
            ("disk", next.disk),
            ("cpu", next.cpu),
            ("io", next.io),
        ] {
            if level == Level::Severe {
                let since = if unwatched {
                    now_ms
                } else {
                    previous.get(kind).copied().unwrap_or(now_ms)
                };
                self.severe_since.insert(kind, since);
            }
        }
        Pressure {
            memory: next.memory,
            cpu: next.cpu,
            io: next.io,
            disk: next.disk,
            severe_since: self
                .severe_since
                .iter()
                .map(|(k, v)| ((*k).to_owned(), *v))
                .collect(),
            disk_free_bytes: match (next.disk, s.disk_free_bytes) {
                (Level::None, _) | (_, None) => None,
                (_, Some(free)) => Some(round_coarsely(free)),
            },
        }
    }
}

// ---- Reading the machine ----

/// The volume holding `path`: the disk with the longest mount point above it, where the path or
/// its nearest existing parent lives.
fn volume_of(disks: &Disks, path: &Path) -> Option<(u64, u64)> {
    mount_of(disks, path).map(|(_, free, total)| (free, total))
}

/// The mount point, free bytes and total bytes of the volume holding `path`.
fn mount_of(disks: &Disks, path: &Path) -> Option<(PathBuf, u64, u64)> {
    let mut at = path;
    let real = loop {
        if let Ok(real) = at.canonicalize() {
            break real;
        }
        at = at.parent()?;
    };
    let normal = |p: &Path| {
        let s = p.to_string_lossy();
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned();
        if cfg!(windows) { s.to_lowercase() } else { s }
    };
    let real = PathBuf::from(normal(&real));
    disks
        .list()
        .iter()
        .filter(|d| real.starts_with(normal(d.mount_point())))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| {
            (
                d.mount_point().to_path_buf(),
                d.available_space(),
                d.total_space(),
            )
        })
}

/// The volume holding `path` (its nearest existing parent): an identifier shared by every
/// path on it, and its free bytes. None when the volume cannot be found.
pub fn volume_free_space(path: &Path) -> Option<(PathBuf, u64)> {
    let disks = Disks::new_with_refreshed_list_specifics(DiskRefreshKind::nothing().with_storage());
    mount_of(&disks, path).map(|(mount, free, _)| (mount, free))
}

/// The volume under the most pressure decides, so a severe small volume is not hidden by a
/// larger one (T3's `diskSpace`).
fn disk_space(disks: &Disks, dirs: &[PathBuf], previous: Level) -> Option<(u64, u64)> {
    let mut unique: Vec<&PathBuf> = vec![];
    for dir in dirs {
        if !unique.contains(&dir) {
            unique.push(dir);
        }
    }
    let rank = |(free, total): (u64, u64)| disk_level(previous, free, total);
    unique
        .into_iter()
        .filter_map(|dir| volume_of(disks, dir))
        .fold(None, |chosen: Option<(u64, u64)>, volume| match chosen {
            Some(c) if rank(volume) < rank(c) || (rank(volume) == rank(c) && volume.0 >= c.0) => {
                Some(c)
            }
            _ => Some(volume),
        })
}

/// Debug builds only: `OCHRE_DEBUG_PRESSURE=memory,cpu,io,disk` feeds the grading a reading
/// that is severe in those kinds, to look at the sidebar notice without a starved machine.
/// `none` feeds it nothing, so that a busy computer does not show in the test screens.
#[cfg(debug_assertions)]
fn debug_pressure(mut s: PressureSample) -> PressureSample {
    let Ok(kinds) = std::env::var("OCHRE_DEBUG_PRESSURE") else {
        return s;
    };
    if kinds == "none" {
        return PressureSample::default();
    }
    for kind in kinds.split(',').map(str::trim) {
        match kind {
            "memory" => {
                s.memory_full = Some(50.0);
                s.memory_available_share = None;
            }
            "cpu" => {
                s.cpu_some = Some(90.0);
                s.cpu_idle = Some(0.0);
            }
            "io" => s.io_full = Some(50.0),
            "disk" => {
                s.disk_free_bytes = Some(3 * 1024 * 1024 * 1024);
                s.disk_total_bytes = Some(500 * 1024 * 1024 * 1024);
            }
            _ => {}
        }
    }
    s
}

struct Sampler {
    system: System,
    disks: Disks,
    #[cfg(not(target_os = "linux"))]
    cpu: CpuMeter,
    #[cfg(target_os = "linux")]
    files: crate::cgroup::Files,
    #[cfg(target_os = "linux")]
    cpu: Option<crate::cgroup::Cpu>,
    tracker: Tracker,
}

/// How busy the CPUs were, from counters that say so since they were last looked at.
#[cfg(any(test, not(target_os = "linux")))]
#[derive(Default)]
struct CpuMeter {
    last: Option<Instant>,
}

#[cfg(any(test, not(target_os = "linux")))]
impl CpuMeter {
    /// The busy share and, when the previous reading is recent, the idle share since it. A look
    /// of 200 ms misses the bursts in between, so only a reading with nothing to compare takes one.
    fn read(&mut self, mut look: impl FnMut() -> f64, pause: impl FnOnce()) -> (f64, Option<f64>) {
        let since_last = look();
        let recent = self
            .last
            .is_some_and(|at| (CPU_WINDOW..=CPU_SAMPLE_MAX_AGE).contains(&at.elapsed()));
        let busy = if recent {
            since_last
        } else {
            pause();
            look()
        };
        self.last = Some(Instant::now());
        (busy, recent.then_some(1.0 - busy))
    }
}

impl Sampler {
    fn new() -> Self {
        Self {
            system: System::new(),
            disks: Disks::new(),
            #[cfg(not(target_os = "linux"))]
            cpu: CpuMeter::default(),
            #[cfg(target_os = "linux")]
            files: crate::cgroup::Files::new(),
            #[cfg(target_os = "linux")]
            cpu: None,
            tracker: Tracker::default(),
        }
    }

    /// How busy the CPUs this process may use were, how many it may fill, and the share idle.
    #[cfg(target_os = "linux")]
    fn read_cpu(&mut self) -> (Option<f64>, usize, Option<f64>) {
        let recent = self
            .cpu
            .take()
            .filter(|c| (CPU_WINDOW..=CPU_SAMPLE_MAX_AGE).contains(&c.at.elapsed()));
        // A look of 200 ms misses the bursts in between, so only a reading with nothing to compare
        // takes one.
        let before = recent.or_else(|| {
            let first = self.files.cpu();
            std::thread::sleep(CPU_WINDOW);
            first
        });
        self.cpu = self.files.cpu();
        let Some((before, now)) = before.as_ref().zip(self.cpu.as_ref()) else {
            return (None, 0, None);
        };
        (now.busy_since(before), now.count(), now.idle_since(before))
    }

    #[cfg(not(target_os = "linux"))]
    fn read_cpu(&mut self) -> (Option<f64>, usize, Option<f64>) {
        let system = &mut self.system;
        let look = || {
            system.refresh_cpu_usage();
            f64::from(system.global_cpu_usage()).clamp(0.0, 100.0) / 100.0
        };
        let (busy, idle) = self.cpu.read(look, || std::thread::sleep(CPU_WINDOW));
        let count = self.system.cpus().len();
        ((count > 0).then_some(busy), count, idle)
    }

    /// One reading of everything.
    fn read(&mut self, dirs: &[PathBuf]) -> Reading {
        let (utilization, cpu_count, idle) = self.read_cpu();
        self.system.refresh_memory();
        let total = self.system.total_memory();
        let available = self.system.available_memory().min(total);
        #[cfg(target_os = "linux")]
        let (available, total) = self.files.memory(available, total);
        self.disks
            .refresh_specifics(true, DiskRefreshKind::nothing().with_storage());
        let disk = disk_space(&self.disks, dirs, self.tracker.levels().disk);
        #[cfg(target_os = "linux")]
        let (memory_psi, cpu_psi, io_psi, memory_available_share) = (
            self.files.pressure("memory"),
            self.files.host_pressure("cpu"),
            self.files.pressure("io"),
            self.files.memory_available_share(),
        );
        #[cfg(not(target_os = "linux"))]
        let (memory_psi, cpu_psi, io_psi, memory_available_share) =
            (String::new(), String::new(), String::new(), None);
        let cpu_some = psi_average(&cpu_psi, "some", "avg60");
        let sample = PressureSample {
            memory_some: psi_average(&memory_psi, "some", "avg10"),
            memory_full: psi_average(&memory_psi, "full", "avg10"),
            memory_available_share,
            cpu_some,
            io_full: psi_average(&io_psi, "full", "avg60"),
            // Windows reports a zero load average, which would read as calm.
            load_per_cpu: (cpu_some.is_none() && !cfg!(windows))
                .then(|| System::load_average().one / cpu_count.max(1) as f64),
            cpu_idle: idle,
            disk_free_bytes: disk.map(|d| d.0),
            disk_total_bytes: disk.map(|d| d.1),
        };
        #[cfg(debug_assertions)]
        let sample = debug_pressure(sample);
        let now = now_ms();
        let pressure = self.tracker.step(&sample, now);
        Reading {
            snapshot: Snapshot {
                sampled_at_ms: now,
                cpu_utilization: utilization,
                cpu_count,
                available_memory_bytes: available,
                total_memory_bytes: total,
                disk_free_bytes: sample.disk_free_bytes,
                disk_total_bytes: sample.disk_total_bytes,
            },
            pressure,
        }
    }
}

// ---- The service ----

struct Shared {
    subscribers: Mutex<usize>,
    wake: Condvar,
}

/// How many different readings have been taken, and the newest with when it was taken.
#[derive(Default)]
struct Latest {
    seq: u64,
    /// Counts the readings whose pressure differs from the one before.
    pressure_seq: u64,
    last: Option<(Instant, Arc<Reading>)>,
}

struct Inner {
    shared: Arc<Shared>,
    sampler: Mutex<Sampler>,
    dirs: Mutex<Vec<PathBuf>>,
    /// The latest reading and how many different ones have been taken.
    latest: Mutex<Latest>,
    changed: Changed,
    thread: std::sync::Once,
}

#[derive(Clone)]
pub struct HostResources {
    inner: Arc<Inner>,
}

/// Keeps the machine sampled every 5 s while held.
pub struct HostResourcesGuard {
    shared: Arc<Shared>,
}

impl Drop for HostResourcesGuard {
    fn drop(&mut self) {
        let mut subscribers = lock(&self.shared.subscribers);
        *subscribers = subscribers.saturating_sub(1);
        self.shared.wake.notify_all();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl Default for HostResources {
    fn default() -> Self {
        Self::new()
    }
}

impl HostResources {
    /// Nothing runs until someone subscribes or asks.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                shared: Arc::new(Shared {
                    subscribers: Mutex::new(0),
                    wake: Condvar::new(),
                }),
                sampler: Mutex::new(Sampler::new()),
                dirs: Mutex::new(vec![]),
                latest: Mutex::new(Latest::default()),
                changed: Changed::default(),
                thread: std::sync::Once::new(),
            }),
        }
    }

    /// The folders whose free space counts: where Ochre keeps its data and worktrees.
    pub fn set_dirs(&self, dirs: Vec<PathBuf>) {
        *lock(&self.inner.dirs) = dirs;
    }

    /// Samples every 5 s until the guard is dropped.
    pub fn subscribe(&self) -> HostResourcesGuard {
        *lock(&self.inner.shared.subscribers) += 1;
        self.inner.shared.wake.notify_all();
        self.inner.thread.call_once(|| {
            let weak = Arc::downgrade(&self.inner);
            let shared = self.inner.shared.clone();
            if let Err(e) = std::thread::Builder::new()
                .name("ochre-host-resources".into())
                .spawn(move || run(weak, shared))
            {
                tracing::warn!(error = %e, "could not start the host resources sampler");
            }
        });
        HostResourcesGuard {
            shared: self.inner.shared.clone(),
        }
    }

    /// Told after each reading that differs from the one before.
    pub fn changed(&self) -> Changed {
        self.inner.changed.clone()
    }

    /// Takes a reading now. Blocks for about 200 ms, so call it off the UI thread.
    pub fn sample_now(&self) -> Arc<Reading> {
        let dirs = lock(&self.inner.dirs).clone();
        let reading = Arc::new(lock(&self.inner.sampler).read(&dirs));
        let mut latest = lock(&self.inner.latest);
        let (changed, pressure_changed) = match latest.last.as_ref() {
            Some((_, before)) => (reading.differs(before), reading.pressure != before.pressure),
            None => (true, true),
        };
        latest.seq += u64::from(changed);
        latest.pressure_seq += u64::from(pressure_changed);
        latest.last = Some((Instant::now(), reading.clone()));
        if changed || pressure_changed {
            self.inner.changed.notify_waiters();
        }
        reading
    }

    /// The latest reading while it is under 5 s old (T3's cache), else a new one. Blocks.
    pub fn current(&self) -> Arc<Reading> {
        let fresh = lock(&self.inner.latest)
            .last
            .as_ref()
            .filter(|(at, _)| at.elapsed() < SAMPLE_INTERVAL)
            .map(|(_, reading)| reading.clone());
        fresh.unwrap_or_else(|| self.sample_now())
    }

    /// The latest reading without taking one. None when nobody watched since: it says nothing of
    /// now, and a window may choose a machine by it.
    pub fn latest(&self) -> Option<Arc<Reading>> {
        lock(&self.inner.latest)
            .last
            .as_ref()
            .filter(|(at, _)| at.elapsed() < 3 * SAMPLE_INTERVAL)
            .map(|(_, reading)| reading.clone())
    }

    /// Counts the readings that differ from the one before, so a viewer repaints only for those.
    pub fn seq(&self) -> u64 {
        lock(&self.inner.latest).seq
    }

    /// Counts the readings whose pressure differs from the one before: the sidebar notice
    /// repaints only for those.
    pub fn pressure_seq(&self) -> u64 {
        lock(&self.inner.latest).pressure_seq
    }
}

/// The sampler thread: idle until subscribed, then a reading every 5 s. It ends when the
/// service is dropped.
fn run(weak: Weak<Inner>, shared: Arc<Shared>) {
    loop {
        {
            let mut subscribers = lock(&shared.subscribers);
            while *subscribers == 0 {
                let (guard, _) = shared
                    .wake
                    .wait_timeout(subscribers, Duration::from_secs(30))
                    .unwrap_or_else(|e| e.into_inner());
                subscribers = guard;
                if weak.strong_count() == 0 {
                    return;
                }
            }
        }
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let started = Instant::now();
        HostResources { inner }.sample_now();
        let mut subscribers = lock(&shared.subscribers);
        while *subscribers > 0 {
            let left = SAMPLE_INTERVAL.saturating_sub(started.elapsed());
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

// ---- Words ----

/// T3's `gigabytes` for the agent-facing `machine` block: decimal gigabytes, one decimal.
pub fn gigabytes(bytes: u64) -> f64 {
    (bytes as f64 / 1e9 * 10.0).round() / 10.0
}

/// The `machine` block of `environment_read` (T3's `machine`, snake_case like Ochre's tools).
pub fn machine_json(reading: &Reading) -> serde_json::Value {
    let (s, p) = (&reading.snapshot, &reading.pressure);
    serde_json::json!({
        "pressure": {
            "memory": p.memory.as_str(),
            "cpu": p.cpu.as_str(),
            "io": p.io.as_str(),
            "disk": p.disk.as_str(),
        },
        "cpu_count": s.cpu_count,
        "cpu_used_percent": s.cpu_utilization.map(|u| (u * 100.0).round() as u64),
        "memory_available_gb": gigabytes(s.available_memory_bytes),
        "memory_total_gb": gigabytes(s.total_memory_bytes),
        "disk_free_gb": s.disk_free_bytes.map(gigabytes),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1024 * 1024 * 1024;

    fn disk(free_gib: u64) -> PressureSample {
        PressureSample {
            disk_free_bytes: Some(free_gib * GB),
            disk_total_bytes: Some(500 * GB),
            ..Default::default()
        }
    }

    #[test]
    fn psi_lines_read_by_kind_and_window() {
        let text = "some avg10=1.50 avg60=12.25 avg300=3.00 total=1\nfull avg10=0.40 avg60=0.10 avg300=0.00 total=2\n";
        assert_eq!(psi_average(text, "some", "avg10"), Some(1.5));
        assert_eq!(psi_average(text, "full", "avg60"), Some(0.1));
        assert_eq!(psi_average(text, "some", "avg60"), Some(12.25));
        assert_eq!(psi_average("", "some", "avg10"), None);
    }

    #[test]
    fn disk_levels_hold_until_well_clear() {
        let total = 500 * GB;
        assert_eq!(disk_level(Level::None, 21 * GB, total), Level::None);
        assert_eq!(disk_level(Level::None, 19 * GB, total), Level::Elevated);
        // Still elevated just above the entry limit, calm once 25% past it.
        assert_eq!(disk_level(Level::Elevated, 24 * GB, total), Level::Elevated);
        assert_eq!(disk_level(Level::Elevated, 26 * GB, total), Level::None);
        assert_eq!(disk_level(Level::None, 4 * GB, total), Level::Severe);
        assert_eq!(disk_level(Level::Severe, 6 * GB, total), Level::Severe);
        assert_eq!(disk_level(Level::Severe, 7 * GB, total), Level::Elevated);
        // A small volume scales: 5% of 40 GiB is 2 GiB.
        assert_eq!(disk_level(Level::None, 3 * GB, 40 * GB), Level::Elevated);
        assert_eq!(disk_level(Level::None, GB, 40 * GB), Level::Severe);
    }

    #[test]
    fn grading_has_hysteresis_and_unread_kinds_keep_their_level() {
        let memory = |some, full| PressureSample {
            memory_some: some,
            memory_full: full,
            ..Default::default()
        };
        let calm = Levels::default();
        assert_eq!(
            next_levels(calm, &memory(Some(11.0), Some(0.0))).memory,
            Level::Elevated
        );
        assert_eq!(
            next_levels(calm, &memory(Some(0.0), Some(10.0))).memory,
            Level::Severe
        );
        // Stalls with memory to spare are of a group elsewhere at its own limit.
        let with = |share| PressureSample {
            memory_available_share: Some(share),
            ..memory(Some(90.0), Some(50.0))
        };
        assert_eq!(next_levels(calm, &with(0.1)).memory, Level::None);
        assert_eq!(next_levels(calm, &with(0.09)).memory, Level::Severe);
        // `some` never reaches severe on its own.
        assert_eq!(
            next_levels(calm, &memory(Some(99.0), Some(0.0))).memory,
            Level::Elevated
        );
        let elevated = Levels {
            memory: Level::Elevated,
            cpu: Level::Severe,
            ..calm
        };
        // 5% of `some` is above 40% of 10, so elevated holds; 3% clears it.
        assert_eq!(
            next_levels(elevated, &memory(Some(5.0), Some(0.0))).memory,
            Level::Elevated
        );
        assert_eq!(
            next_levels(elevated, &memory(Some(3.0), Some(0.0))).memory,
            Level::None
        );
        // Nothing read for CPU: it keeps its level; disk too.
        let next = next_levels(elevated, &memory(None, None));
        assert_eq!((next.memory, next.cpu), (Level::Elevated, Level::Severe));
    }

    #[test]
    fn cpu_overload_counts_only_while_the_cpus_are_busy() {
        let sample = |some, idle| PressureSample {
            cpu_some: Some(some),
            cpu_idle: idle,
            ..Default::default()
        };
        let calm = Levels::default();
        assert_eq!(next_levels(calm, &sample(70.0, Some(0.5))).cpu, Level::None);
        assert_eq!(
            next_levels(calm, &sample(70.0, Some(0.05))).cpu,
            Level::Severe
        );
        assert_eq!(
            next_levels(calm, &sample(30.0, Some(0.05))).cpu,
            Level::Elevated
        );
        // Without an idle reading, PSI alone decides.
        assert_eq!(next_levels(calm, &sample(70.0, None)).cpu, Level::Severe);
        // Load average per CPU needs the idle reading too.
        let load = |load, idle| PressureSample {
            load_per_cpu: Some(load),
            cpu_idle: idle,
            ..Default::default()
        };
        assert_eq!(next_levels(calm, &load(9.6, Some(0.85))).cpu, Level::None);
        assert_eq!(next_levels(calm, &load(3.5, Some(0.02))).cpu, Level::Severe);
        assert_eq!(next_levels(calm, &load(3.5, None)).cpu, Level::None);
        // Once elevated, it holds until 25% idle.
        let elevated = Levels {
            cpu: Level::Elevated,
            ..calm
        };
        assert_eq!(
            next_levels(elevated, &load(1.0, Some(0.2))).cpu,
            Level::Elevated
        );
        assert_eq!(
            next_levels(elevated, &load(1.0, Some(0.3))).cpu,
            Level::None
        );
    }

    #[test]
    fn machine_load_counts_the_work_done_since_the_last_reading() {
        let mut meter = CpuMeter::default();
        let read = |meter: &mut CpuMeter, looks: &[f64]| {
            let (mut looks, mut paused) = (looks.iter().copied(), false);
            let (busy, idle) = meter.read(|| looks.next().unwrap_or_default(), || paused = true);
            (busy, idle, paused)
        };
        // Nothing to compare with: a short look.
        assert_eq!(read(&mut meter, &[0.0, 0.25]), (0.25, None, true));
        // A burst that was over before this reading began.
        meter.last = Instant::now().checked_sub(Duration::from_secs(5));
        assert_eq!(read(&mut meter, &[0.75, 0.0]), (0.75, Some(0.25), false));
        // Nobody looked for a while: how busy it is now.
        meter.last = Instant::now().checked_sub(CPU_SAMPLE_MAX_AGE * 2);
        assert_eq!(read(&mut meter, &[0.75, 0.5]), (0.5, None, true));
        // Right after a reading the counters hardly moved.
        meter.last = Some(Instant::now());
        assert_eq!(read(&mut meter, &[0.0, 0.5]).0, 0.5);
    }

    #[test]
    fn io_pressure_uses_the_full_minute() {
        let io = |full| PressureSample {
            io_full: Some(full),
            ..Default::default()
        };
        let calm = Levels::default();
        assert_eq!(next_levels(calm, &io(9.0)).io, Level::None);
        assert_eq!(next_levels(calm, &io(10.0)).io, Level::Elevated);
        assert_eq!(next_levels(calm, &io(30.0)).io, Level::Severe);
    }

    #[test]
    fn a_severe_episode_restarts_after_a_gap_nobody_watched() {
        let mut t = Tracker::default();
        let severe = disk(1);
        let first = t.step(&severe, 1_000);
        assert_eq!(first.disk, Level::Severe);
        assert_eq!(first.severe_since["disk"], 1_000);
        // Sampled again within the gap: the same episode.
        let again = t.step(&severe, 6_000);
        assert_eq!(again.severe_since["disk"], 1_000);
        // 30 s exactly is not a gap; one millisecond more is.
        let edge = t.step(&severe, 36_000);
        assert_eq!(edge.severe_since["disk"], 1_000);
        let later = t.step(&severe, 66_001);
        assert_eq!(later.severe_since["disk"], 66_001);
        // Calm clears it.
        let calm = t.step(&disk(400), 71_000);
        assert!(calm.severe_since.is_empty());
        assert_eq!(calm.disk, Level::None);
    }

    #[test]
    fn a_kind_unread_for_six_samples_is_calm() {
        let mut t = Tracker::default();
        // Entered elevated through a read; later samples can no longer read memory.
        let read = PressureSample {
            memory_some: Some(50.0),
            ..disk(400)
        };
        assert_eq!(t.step(&read, 0).memory, Level::Elevated);
        let blind = disk(400);
        for i in 1..=5 {
            // Unread: the level is kept.
            assert_eq!(t.step(&blind, i * 5_000).memory, Level::Elevated, "{i}");
        }
        assert_eq!(t.step(&blind, 30_000).memory, Level::None);
    }

    #[test]
    fn the_machine_block_reads_in_gigabytes() {
        assert_eq!(gigabytes(8_589_934_592), 8.6);
        assert_eq!(gigabytes(0), 0.0);
        let reading = Reading {
            snapshot: Snapshot {
                sampled_at_ms: 1,
                cpu_utilization: Some(0.426),
                cpu_count: 8,
                available_memory_bytes: 4_000_000_000,
                total_memory_bytes: 16_000_000_000,
                disk_free_bytes: None,
                disk_total_bytes: None,
            },
            pressure: Pressure::default(),
        };
        let m = machine_json(&reading);
        assert_eq!(m["pressure"]["disk"], "none");
        assert_eq!(m["cpu_count"], 8);
        assert_eq!(m["cpu_used_percent"], 43);
        assert_eq!(m["memory_available_gb"], 4.0);
        assert_eq!(m["memory_total_gb"], 16.0);
        assert!(m["disk_free_gb"].is_null());
    }

    #[test]
    fn a_real_reading_has_a_machine_and_only_new_values_bump_the_count() {
        let host = HostResources::new();
        host.set_dirs(vec![std::env::temp_dir()]);
        let reading = host.sample_now();
        assert!(reading.snapshot.cpu_count > 0);
        assert!(reading.snapshot.total_memory_bytes > 0);
        assert!(reading.snapshot.disk_total_bytes.is_some());
        let first = host.seq();
        assert_eq!(first, 1);
        // Unchanged values would not bump it; the cached reading is returned while fresh.
        assert!(Arc::ptr_eq(
            &host.current(),
            &host.latest().unwrap_or(reading)
        ));
    }
}
