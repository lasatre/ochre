//! Usage from the agents' own logs (T3's `server/usage`): each CLI's transcripts are read for
//! what every request used, deduplicated across copies, priced, and summed by day (or hour),
//! provider and model. A scan cache keeps what each file said, so a file that grew is read on
//! from where it was left and history survives the CLI cleaning its logs.

pub mod limits;
pub mod pricing;
pub mod readers;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read as _, Seek as _};
use std::path::{Path, PathBuf};

use chrono::{Local, TimeZone};
use serde::{Deserialize, Serialize};

pub use ochre_wire::usage::{
    Bucket, ModelRow, Period, PeriodRow, ProviderRow, Source, SourceStatus, Speed, Summary, Totals,
    View, Window, Zone,
};
pub use ochre_wire::usage::{ModelFilter, ModelSelector, Provider};
use pricing::{CostSource, PriceOverride, RateTable};
use readers::ParserState;

/// This computer's time zone: the one the logs are bucketed by.
pub struct LocalZone;

impl Zone for LocalZone {
    fn date_of(&self, ts: i64) -> Option<chrono::NaiveDate> {
        Local
            .timestamp_millis_opt(ts)
            .earliest()
            .map(|t| t.date_naive())
    }

    fn start_of(&self, day: chrono::NaiveDate) -> Option<i64> {
        Local
            .from_local_datetime(&day.and_hms_opt(0, 0, 0).unwrap_or_default())
            .earliest()
            .map(|t| t.timestamp_millis())
    }
}

pub fn day_of(ts: i64) -> String {
    LocalZone.day_of(ts)
}
/// One request a log reported.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub provider: Provider,
    pub ts: i64,
    pub model: String,
    /// The name to price it by when it differs from the shown one.
    pub rate_model: Option<String>,
    pub session: String,
    pub totals: Totals,
    pub cache_1h: u64,
    pub reported_cost: Option<f64>,
    pub speed: Speed,
    pub model_calls: u32,
    /// Copies of one request share this; `None` counts every time.
    pub dedupe: Option<String>,
    /// The Codex turn it was part of when its log does not say the service tier: Ochre knows
    /// what it asked for, for the turns it ran.
    pub tier_turn: Option<String>,
}

/// Two copies of one request: each count the larger (Grok's copies: the smaller).
fn merge(held: &mut Record, copy: &Record) {
    let pick = |a: u64, b: u64| {
        if held.provider == Provider::Grok {
            a.min(b)
        } else {
            a.max(b)
        }
    };
    let (h, c) = (held.totals, copy.totals);
    held.totals = Totals {
        uncached_input: pick(h.uncached_input, c.uncached_input),
        cached_input: pick(h.cached_input, c.cached_input),
        cache_creation: pick(h.cache_creation, c.cache_creation),
        output: pick(h.output, c.output),
        reasoning: pick(h.reasoning, c.reasoning),
    };
    held.cache_1h = held.cache_1h.max(copy.cache_1h);
    held.model_calls = held.model_calls.max(copy.model_calls);
    held.reported_cost = match (held.reported_cost, copy.reported_cost) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
}

/// Where a provider's logs are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Root {
    pub provider: Provider,
    pub dir: PathBuf,
    /// Another folder of the same history (Codex's archive), shown as part of `dir`.
    pub archive: Option<PathBuf>,
}

impl Root {
    pub fn new(provider: Provider, dir: PathBuf) -> Root {
        Root {
            provider,
            dir,
            archive: None,
        }
    }

    fn dirs(&self) -> impl Iterator<Item = &PathBuf> {
        std::iter::once(&self.dir).chain(&self.archive)
    }
}

fn user_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn env_dir(env: &BTreeMap<String, String>, key: &str) -> Option<PathBuf> {
    env.get(key)
        .cloned()
        .or_else(|| std::env::var(key).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// Codex's home under `env`, the variables its processes get.
pub(crate) fn codex_home(env: &BTreeMap<String, String>) -> PathBuf {
    env_dir(env, "CODEX_HOME").unwrap_or_else(|| user_home().unwrap_or_default().join(".codex"))
}

/// Codex's sessions in its home. It moves the ones the user archives.
fn codex_roots(home: &Path) -> Vec<Root> {
    vec![Root {
        archive: Some(home.join("archived_sessions")),
        ..Root::new(Provider::Codex, home.join("sessions"))
    }]
}

/// Each provider's log folders; `claude_env` is Claude Code's launch environment, whose
/// `CLAUDE_CONFIG_DIR` picks its account.
pub fn roots(claude_env: &BTreeMap<String, String>) -> Vec<Root> {
    let home = user_home().unwrap_or_default();
    let none = BTreeMap::new();
    let mut out = codex_roots(&codex_home(&none));
    out.extend([
        Root::new(
            Provider::Claude,
            env_dir(claude_env, "CLAUDE_CONFIG_DIR")
                .unwrap_or_else(|| home.join(".claude"))
                .join("projects"),
        ),
        Root::new(
            Provider::Grok,
            env_dir(&none, "GROK_HOME")
                .unwrap_or_else(|| home.join(".grok"))
                .join("sessions"),
        ),
    ]);
    // Pi's own session folder, where `PI_CODING_AGENT_SESSION_DIR` or `PI_CODING_AGENT_DIR` move it
    // (T3's `resolvePiSessionsDir`); sessions Ochre launched with a `--session-dir` are not found.
    out.push(Root::new(
        Provider::Pi,
        crate::provider::pi_wire::sessions_dir(&[], None),
    ));
    match std::env::var("OPENCODE_DATA_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
    {
        Some(list) => out.extend(
            list.split(',')
                .map(|d| Root::new(Provider::Opencode, PathBuf::from(d.trim()))),
        ),
        None => {
            let data = std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(".local").join("share"));
            out.push(Root::new(Provider::Opencode, data.join("opencode")));
        }
    }
    out
}

/// Prices and mappings the user set.
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub overrides: BTreeMap<String, PriceOverride>,
    pub aliases: BTreeMap<String, String>,
    pub filter: Option<ModelFilter>,
    /// The model and speed Ochre ran each Codex turn with.
    pub codex_tiers: HashMap<String, (Option<String>, Speed)>,
}

/// A model's mapping to its last target; a cycle maps nothing.
fn resolve_alias(aliases: &BTreeMap<String, String>, model: &str) -> Option<String> {
    let mut seen = HashSet::new();
    let mut cur = aliases.get(model.trim())?.clone();
    seen.insert(model.trim().to_owned());
    while let Some(next) = aliases.get(&cur) {
        if !seen.insert(cur.clone()) {
            return None;
        }
        cur = next.clone();
    }
    (!seen.contains(&cur)).then_some(cur)
}

// ---- The scan cache ----

/// 2: Claude thinking tokens and Grok costs below zero (T3 #55115, #57725). 3: Pi's one-hour
/// cache writes and OpenCode's free models and token-less spend (T3 #62225, #60083, #60980). 4: the
/// turn of a Codex request whose log says no service tier.
const CACHE_VERSION: u32 = 4;
/// Files older than the window start (less this slack) are not read.
const MTIME_SLACK_MS: i64 = 36 * 3_600_000;

/// What one file said, and where to read on from.
#[derive(Clone, Debug, Default)]
pub struct FileEntry {
    size: u64,
    mtime: i64,
    provider: Option<Provider>,
    records: Vec<Record>,
    /// Records of a last line without its newline, read again next time.
    tail: Vec<Record>,
    malformed: u32,
    offset: u64,
    guard: u32,
    /// The file on disk, so one renamed over the path is read from its start.
    id: Option<String>,
    state: ParserState,
}

#[derive(Default)]
pub struct ScanCache {
    files: HashMap<PathBuf, FileEntry>,
    /// The oldest window start each folder was read for.
    covered: HashMap<PathBuf, i64>,
    dirty: bool,
}

/// A record as stored: model and session interned.
#[derive(Serialize, Deserialize)]
struct Stored(
    i64,
    u32,
    u32,
    [u64; 5],
    Option<String>,
    Option<f64>,
    Speed,
    Option<u32>,
    u64,
    u32,
    #[serde(default)] Option<String>,
);

#[derive(Serialize, Deserialize)]
struct StoredFile {
    s: u64,
    m: i64,
    p: Provider,
    r: Vec<Stored>,
    t: Vec<Stored>,
    mr: u32,
    o: u64,
    g: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    st: ParserState,
}

#[derive(Serialize, Deserialize, Default)]
struct StoredCache {
    version: u32,
    strings: Vec<String>,
    files: BTreeMap<String, StoredFile>,
    covered: BTreeMap<String, i64>,
}

pub fn cache_path(home: &Path) -> PathBuf {
    home.join("usage-scan-cache.json")
}

impl ScanCache {
    pub fn load(home: &Path) -> ScanCache {
        let Some(stored) = std::fs::read(cache_path(home))
            .ok()
            .and_then(|b| serde_json::from_slice::<StoredCache>(&b).ok())
            .filter(|c| (1..=CACHE_VERSION).contains(&c.version))
        else {
            return ScanCache::default();
        };
        let s = &stored.strings;
        let get = |i: u32| s.get(i as usize).cloned().unwrap_or_default();
        let thaw = |p: Provider, r: &Stored| Record {
            provider: p,
            ts: r.0,
            model: get(r.1),
            session: get(r.2),
            totals: Totals {
                uncached_input: r.3[0],
                cached_input: r.3[1],
                cache_creation: r.3[2],
                output: r.3[3],
                reasoning: r.3[4],
            },
            dedupe: r.4.clone(),
            reported_cost: r.5,
            speed: r.6,
            rate_model: r.7.map(get),
            cache_1h: r.8,
            model_calls: r.9.max(1),
            tier_turn: r.10.clone(),
        };
        // An older cache keeps its history, but the files whose reading changed are read again.
        let reread = |f: &StoredFile| {
            (stored.version < 2 && matches!(f.p, Provider::Claude | Provider::Grok))
                || (stored.version < 3 && matches!(f.p, Provider::Pi | Provider::Opencode))
                || (stored.version < 4 && f.p == Provider::Codex)
        };
        ScanCache {
            files: stored
                .files
                .iter()
                .map(|(path, f)| {
                    (
                        PathBuf::from(path),
                        FileEntry {
                            size: if reread(f) { u64::MAX } else { f.s },
                            mtime: f.m,
                            provider: Some(f.p),
                            records: f.r.iter().map(|r| thaw(f.p, r)).collect(),
                            tail: f.t.iter().map(|r| thaw(f.p, r)).collect(),
                            malformed: f.mr,
                            offset: f.o,
                            guard: f.g,
                            id: f.id.clone(),
                            state: f.st.clone(),
                        },
                    )
                })
                .collect(),
            covered: stored
                .covered
                .iter()
                .map(|(k, v)| (PathBuf::from(k), *v))
                .collect(),
            dirty: false,
        }
    }

    /// Written to a temporary file and renamed over.
    pub fn save(&mut self, home: &Path) {
        if !self.dirty {
            return;
        }
        let mut strings: Vec<String> = vec![];
        let mut index: HashMap<String, u32> = HashMap::new();
        let mut intern = |s: &str| -> u32 {
            if let Some(i) = index.get(s) {
                return *i;
            }
            let i = strings.len() as u32;
            strings.push(s.to_owned());
            index.insert(s.to_owned(), i);
            i
        };
        let mut freeze = |r: &Record| {
            Stored(
                r.ts,
                intern(&r.model),
                intern(&r.session),
                [
                    r.totals.uncached_input,
                    r.totals.cached_input,
                    r.totals.cache_creation,
                    r.totals.output,
                    r.totals.reasoning,
                ],
                r.dedupe.clone(),
                r.reported_cost,
                r.speed,
                r.rate_model.as_deref().map(&mut intern),
                r.cache_1h,
                r.model_calls,
                r.tier_turn.clone(),
            )
        };
        let mut files = BTreeMap::new();
        for (path, f) in &self.files {
            let Some(p) = f.provider else { continue };
            files.insert(
                path.display().to_string(),
                StoredFile {
                    s: f.size,
                    m: f.mtime,
                    p,
                    r: f.records.iter().map(&mut freeze).collect(),
                    t: f.tail.iter().map(&mut freeze).collect(),
                    mr: f.malformed,
                    o: f.offset,
                    g: f.guard,
                    id: f.id.clone(),
                    st: f.state.clone(),
                },
            );
        }
        let stored = StoredCache {
            version: CACHE_VERSION,
            strings,
            files,
            covered: self
                .covered
                .iter()
                .map(|(k, v)| (k.display().to_string(), *v))
                .collect(),
        };
        let Ok(bytes) = serde_json::to_vec(&stored) else {
            return;
        };
        let tmp = cache_path(home).with_extension("json.tmp");
        if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, cache_path(home)).is_ok() {
            self.dirty = false;
        }
    }
}

/// FNV-1a over the bytes before a resume point: the file before it is unchanged.
fn fnv(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in bytes {
        h ^= u32::from(*b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

const GUARD_LEN: u64 = 64;

/// The volume and file number of an open file.
#[cfg(windows)]
fn file_id(f: &std::fs::File) -> Option<String> {
    let info = winapi_util::file::information(f).ok()?;
    Some(format!(
        "{}:{}",
        info.volume_serial_number(),
        info.file_index()
    ))
}

#[cfg(unix)]
fn file_id(f: &std::fs::File) -> Option<String> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = f.metadata().ok()?;
    Some(format!("{}:{}", meta.dev(), meta.ino()))
}

/// Reads a JSONL file from `entry`'s resume point (or the start), into `entry`.
fn read_jsonl(
    path: &Path,
    provider: Provider,
    entry: &mut FileEntry,
    size: u64,
    mtime: i64,
) -> std::io::Result<()> {
    let mut f = std::fs::File::open(path)?;
    let id = file_id(&f);
    let same = entry.provider == Some(provider) && entry.id.is_some() && entry.id == id;
    let resume = same && size > entry.size && entry.offset > 0 && {
        let start = entry.offset.saturating_sub(GUARD_LEN);
        let mut buf = vec![0u8; (entry.offset - start) as usize];
        f.seek(std::io::SeekFrom::Start(start)).is_ok()
            && f.read_exact(&mut buf).is_ok()
            && fnv(&buf) == entry.guard
    };
    if !resume {
        *entry = FileEntry {
            provider: Some(provider),
            ..Default::default()
        };
    }
    f.seek(std::io::SeekFrom::Start(entry.offset))?;
    let mut rest = vec![];
    f.read_to_end(&mut rest)?;
    let complete = rest.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    for line in rest[..complete].split(|b| *b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if !line.is_empty() {
            readers::parse_line(
                provider,
                &mut entry.state,
                line,
                &mut entry.records,
                &mut entry.malformed,
            );
        }
    }
    // The unfinished last line counts now and is read again next time.
    entry.tail.clear();
    let tail = &rest[complete..];
    if !tail.is_empty() {
        let mut state = entry.state.clone();
        let mut ignored = 0;
        readers::parse_line(provider, &mut state, tail, &mut entry.tail, &mut ignored);
    }
    entry.offset += complete as u64;
    let start = entry.offset.saturating_sub(GUARD_LEN);
    let mut guard = vec![0u8; (entry.offset - start) as usize];
    f.seek(std::io::SeekFrom::Start(start))?;
    f.read_exact(&mut guard)?;
    entry.guard = fnv(&guard);
    entry.size = size;
    entry.mtime = mtime;
    entry.id = id;
    Ok(())
}

fn mtime_ms(m: &std::fs::Metadata) -> i64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64)
}

/// The log files of a root: JSONL files (Grok: only `updates.jsonl`, Muse: `session.jsonl`), or
/// OpenCode databases.
fn list_files(root: &Root, unreadable: &mut u64) -> Option<Vec<(PathBuf, std::fs::Metadata)>> {
    if !root.dirs().any(|dir| dir.is_dir()) {
        return None;
    }
    if root.provider == Provider::Opencode {
        let mut dbs: Vec<_> = std::fs::read_dir(&root.dir)
            .ok()?
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n == "opencode.db"
                    || n.strip_prefix("opencode-")
                        .and_then(|r| r.strip_suffix(".db"))
                        .is_some_and(|m| {
                            !m.is_empty()
                                && m.chars()
                                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                        })
            })
            .filter_map(|e| Some((e.path(), e.metadata().ok()?)))
            .collect();
        dbs.sort_by_key(|(p, _)| p.file_name() != Some(std::ffi::OsStr::new("opencode.db")));
        return Some(dbs);
    }
    let mut out = vec![];
    // Linked folders are read after the ones they are in, each real folder once: two links to
    // one, or a link back up, count nothing twice.
    let mut pending: std::collections::VecDeque<PathBuf> =
        root.dirs().filter(|dir| dir.is_dir()).cloned().collect();
    let mut walked: HashSet<PathBuf> = HashSet::new();
    while let Some(dir) = pending.pop_front() {
        let Ok(real) = std::fs::canonicalize(&dir) else {
            *unreadable += 1;
            continue;
        };
        if !walked.insert(real.clone()) {
            continue;
        }
        let walk = walkdir::WalkDir::new(&dir)
            .min_depth(1)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                !e.file_type().is_dir()
                    || e.path()
                        .strip_prefix(&dir)
                        .is_ok_and(|below| walked.insert(real.join(below)))
            });
        for e in walk {
            let Ok(e) = e else {
                *unreadable += 1;
                continue;
            };
            let name = e.file_name().to_string_lossy();
            let wanted = match root.provider {
                Provider::Grok => name == "updates.jsonl",
                Provider::Muse => name == "session.jsonl",
                _ => name.ends_with(".jsonl"),
            };
            let link = e.path_is_symlink();
            if e.file_type().is_dir() && !link {
                continue;
            }
            if !link && !wanted {
                continue;
            }
            match std::fs::metadata(e.path()) {
                Ok(m) if m.is_dir() => pending.push_back(e.path().to_path_buf()),
                Ok(m) if m.is_file() && wanted => out.push((e.path().to_path_buf(), m)),
                Ok(_) => {}
                // A link to nothing.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => *unreadable += 1,
            }
        }
    }
    Some(out)
}

/// What a scan found per root: the records (in file order) and the folder's figures.
struct Scanned {
    root: Root,
    files: Option<Vec<PathBuf>>,
    unreadable: u64,
    failed: bool,
}

/// Brings the cache up to date for the roots, reading only what changed. OpenCode databases
/// are read whole each time from the window start.
fn scan(
    cache: &mut ScanCache,
    roots: &[Root],
    window_start: i64,
    retention_cutoff: Option<i64>,
) -> Vec<Scanned> {
    let since = window_start - MTIME_SLACK_MS;
    let mut jobs: Vec<(PathBuf, Provider, u64, i64)> = vec![];
    let mut scanned = vec![];
    for root in roots {
        let mut unreadable = 0;
        let listed = list_files(root, &mut unreadable);
        let mut files = vec![];
        for (path, meta) in listed.iter().flatten() {
            let mtime = mtime_ms(meta);
            if mtime < since {
                continue;
            }
            files.push(path.clone());
            let size = meta.len();
            let current = cache.files.get(path).is_some_and(|e| {
                e.size == size && e.mtime == mtime && e.provider == Some(root.provider)
            });
            if !current {
                jobs.push((path.clone(), root.provider, size, mtime));
            }
        }
        // A folder read for this window before needs no listing of older files again.
        let covered = cache.covered.entry(root.dir.clone()).or_insert(since);
        *covered = (*covered).min(since);
        scanned.push(Scanned {
            root: root.clone(),
            files: listed.map(|_| files),
            unreadable,
            failed: false,
        });
    }
    if !jobs.is_empty() {
        cache.dirty = true;
    }
    // Read the changed files on every core.
    let taken: Vec<(PathBuf, FileEntry)> = jobs
        .iter()
        .map(|(p, ..)| (p.clone(), cache.files.remove(p).unwrap_or_default()))
        .collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(Vec::with_capacity(jobs.len()));
    let slots: Vec<std::sync::Mutex<Option<FileEntry>>> = taken
        .into_iter()
        .map(|(_, e)| std::sync::Mutex::new(Some(e)))
        .collect();
    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(16);
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((path, provider, size, mtime)) = jobs.get(i) else {
                        break;
                    };
                    let mut entry = slots[i]
                        .lock()
                        .ok()
                        .and_then(|mut e| e.take())
                        .unwrap_or_default();
                    let ok = if *provider == Provider::Opencode {
                        match readers::opencode_db(path, since) {
                            Ok(records) => {
                                entry = FileEntry {
                                    size: *size,
                                    mtime: *mtime,
                                    provider: Some(*provider),
                                    records,
                                    ..Default::default()
                                };
                                true
                            }
                            Err(_) => false,
                        }
                    } else {
                        read_jsonl(path, *provider, &mut entry, *size, *mtime).is_ok()
                    };
                    if let Ok(mut r) = results.lock() {
                        r.push((path.clone(), ok.then_some(entry)));
                    }
                }
            });
        }
    });
    let mut failed_paths = HashSet::new();
    for (path, entry) in results.into_inner().unwrap_or_default() {
        match entry {
            Some(e) => {
                cache.files.insert(path, e);
            }
            None => {
                failed_paths.insert(path);
            }
        }
    }
    for s in &mut scanned {
        if let Some(files) = &s.files {
            let failed = files.iter().filter(|f| failed_paths.contains(*f)).count() as u64;
            s.unreadable += failed;
            s.failed = s.root.provider == Provider::Opencode && failed > 0;
        }
    }
    // Retention: logs older than it are forgotten.
    if let Some(cutoff) = retention_cutoff {
        let before = cache.files.len();
        cache.files.retain(|_, e| e.mtime >= cutoff);
        if cache.files.len() != before {
            cache.dirty = true;
        }
    }
    scanned
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct BucketKey {
    day: String,
    hour: Option<i64>,
    provider: Provider,
    model: String,
}

#[derive(Default)]
struct Acc {
    bucket: Bucket,
    sessions: HashSet<String>,
    categories: bool,
}

/// Scans the roots and sums what they used in the window.
pub fn summarize(
    cache: &mut ScanCache,
    roots: &[Root],
    window: &Window,
    retention_days: Option<u32>,
    table: &RateTable,
    options: &Options,
    now: i64,
) -> (Vec<Bucket>, Vec<Source>) {
    let cutoff = retention_days.map(|d| now - i64::from(d) * 86_400_000);
    let scanned = scan(cache, roots, window.since_ms, cutoff);
    let since = window.since_ms - MTIME_SLACK_MS;
    let mut buckets: BTreeMap<BucketKey, Acc> = BTreeMap::new();
    // dedupe key -> (bucket the first copy went to, the merged record)
    let mut seen: HashMap<String, (Option<BucketKey>, Record, usize)> = HashMap::new();
    let mut sources = vec![];
    let mut source_sessions: Vec<HashSet<String>> = vec![];
    let place = |r: &Record| -> Option<BucketKey> {
        if cutoff.is_some_and(|c| r.ts < c) {
            return None;
        }
        let day = day_of(r.ts);
        if !window.contains(r.ts, &day) {
            return None;
        }
        Some(BucketKey {
            hour: window
                .hourly
                .then(|| window.since_ms + (r.ts - window.since_ms) / 3_600_000 * 3_600_000),
            day,
            provider: r.provider,
            model: r.model.clone(),
        })
    };
    let add = |buckets: &mut BTreeMap<BucketKey, Acc>, key: &BucketKey, r: &Record| {
        let a = buckets.entry(key.clone()).or_default();
        let p = pricing::price(r, table, &options.overrides);
        let b = &mut a.bucket;
        b.totals.add(&r.totals);
        b.cost_usd += p.cost;
        if let Some(saved) = p.savings {
            b.cache_savings_usd += saved;
            b.priced_cached_input += r.totals.cached_input;
        }
        if let Some(c) = p.categories {
            a.categories = true;
            let cats = b.category_cost_usd.get_or_insert([0.0; 4]);
            for i in 0..4 {
                cats[i] += c[i];
            }
        }
        match r.speed {
            Speed::Fast => b.fast_cost_usd += p.cost,
            Speed::Ultrafast => b.ultrafast_cost_usd += p.cost,
            Speed::Standard => {}
        }
        b.speed_premium_usd += p.premium;
        b.records += 1;
        match p.source {
            CostSource::Unpriced => {
                b.unpriced_records += 1;
                b.unpriced_tokens += r.totals.sum();
            }
            CostSource::ProviderReported => b.provider_reported_records += 1,
            CostSource::ModelPriced => {}
        }
        if !r.session.is_empty() {
            a.sessions.insert(r.session.clone());
        }
    };
    for s in &scanned {
        let si = sources.len();
        source_sessions.push(HashSet::new());
        let mut src = Source {
            provider: Some(s.root.provider),
            dir: s.root.dir.display().to_string(),
            ..Default::default()
        };
        // The folder's files, and saved records of logs deleted since.
        let mut paths: Vec<PathBuf> = s.files.clone().unwrap_or_default();
        let listed: HashSet<PathBuf> = paths.iter().cloned().collect();
        let names: HashSet<&std::ffi::OsStr> =
            listed.iter().filter_map(|p| p.file_name()).collect();
        let mut gone: Vec<PathBuf> = cache
            .files
            .iter()
            .filter(|(p, e)| {
                !listed.contains(*p)
                    && s.root.dirs().any(|dir| p.starts_with(dir))
                    // A session Codex archived is read where it went.
                    && !(s.root.archive.is_some()
                        && p.file_name().is_some_and(|name| names.contains(name)))
                    && e.provider == Some(s.root.provider)
                    && e.mtime >= since.max(cutoff.unwrap_or(i64::MIN))
                    && !p.exists()
            })
            .map(|(p, _)| p.clone())
            .collect();
        gone.sort();
        paths.extend(gone);
        let mut malformed = 0u64;
        for path in &paths {
            let Some(entry) = cache.files.get(path) else {
                continue;
            };
            malformed += u64::from(entry.malformed);
            let mut any = false;
            for raw in entry.records.iter().chain(&entry.tail) {
                if options
                    .filter
                    .as_ref()
                    .is_some_and(|f| !f.keeps(raw.provider, &raw.model))
                {
                    continue;
                }
                let mut r = raw.clone();
                if let Some((model, speed)) = r
                    .tier_turn
                    .as_ref()
                    .and_then(|turn| options.codex_tiers.get(turn))
                    && model.as_ref().is_none_or(|m| *m == r.model)
                {
                    r.speed = *speed;
                }
                if let Some(target) = resolve_alias(&options.aliases, &r.model) {
                    r.model = target;
                    r.rate_model = None;
                }
                let key = place(&r);
                any |= key.is_some();
                match r.dedupe.clone() {
                    Some(d) => match seen.get_mut(&d) {
                        Some((_, held, _)) => merge(held, &r),
                        None => {
                            seen.insert(d, (key, r, si));
                        }
                    },
                    None => {
                        if let Some(key) = key {
                            if !r.session.is_empty() {
                                source_sessions[si].insert(r.session.clone());
                            }
                            add(&mut buckets, &key, &r);
                        }
                    }
                }
            }
            if any {
                src.scanned_files += 1;
            } else {
                src.skipped_files += 1;
            }
        }
        src.malformed_records = malformed;
        src.status = if s.files.is_none() {
            src.message = Some("No transcript directory on this environment.".into());
            SourceStatus::Missing
        } else if s.failed {
            src.message = Some("Some OpenCode history could not be read.".into());
            SourceStatus::Partial
        } else if s.unreadable > 0 {
            src.message = Some(format!(
                "{} transcript path{} could not be read; usage may be incomplete.",
                s.unreadable,
                if s.unreadable == 1 { "" } else { "s" }
            ));
            SourceStatus::Partial
        } else {
            SourceStatus::Ok
        };
        if malformed > 0 {
            let note = format!(
                "{malformed} malformed or inconsistent usage record{} skipped; usage may be incomplete.",
                if malformed == 1 { " was" } else { "s were" }
            );
            src.message = Some(
                match src
                    .message
                    .take()
                    .filter(|_| src.status != SourceStatus::Missing)
                {
                    Some(m) => format!("{m} {note}"),
                    None => note,
                },
            );
            if src.status == SourceStatus::Ok {
                src.status = SourceStatus::Partial;
            }
        }
        sources.push(src);
    }
    for (key, r, si) in seen.into_values() {
        if let Some(key) = key {
            if !r.session.is_empty() {
                source_sessions[si].insert(r.session.clone());
            }
            add(&mut buckets, &key, &r);
        }
    }
    for (src, sessions) in sources.iter_mut().zip(source_sessions) {
        src.distinct_sessions = sessions.len() as u64;
    }
    let out = buckets
        .into_iter()
        .map(|(k, a)| {
            let mut b = a.bucket;
            b.day = k.day;
            b.hour_start = k.hour;
            b.provider = Some(k.provider);
            b.model = k.model;
            b.sessions = a.sessions.len() as u64;
            if !a.categories {
                b.category_cost_usd = None;
            }
            b.cost_source = if b.unpriced_records == b.records {
                CostSource::Unpriced
            } else if b.provider_reported_records == b.records {
                CostSource::ProviderReported
            } else {
                CostSource::ModelPriced
            };
            b
        })
        .collect();
    (out, sources)
}

// ---- The merged view the page draws (T3's `mergeUsage`) ----
#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn claude_line(ts: &str, id: &str, out: u64, session: &str) -> String {
        format!(
            r#"{{"type":"assistant","timestamp":"{ts}","sessionId":"{session}","requestId":"r-{id}","message":{{"id":"{id}","model":"claude-test","usage":{{"input_tokens":10,"cache_read_input_tokens":100,"cache_creation_input_tokens":0,"output_tokens":{out}}}}}}}"#
        )
    }

    fn table() -> RateTable {
        RateTable::parse(&serde_json::json!({
            "claude-test": { "input_cost_per_token": 1e-6, "output_cost_per_token": 2e-6, "cache_read_input_token_cost": 1e-7 }
        }))
    }

    #[test]
    fn copies_count_once_and_files_resume() {
        let dir = tempfile::tempdir().unwrap();
        let projects = dir.path().join("projects");
        std::fs::create_dir_all(projects.join("a")).unwrap();
        std::fs::create_dir_all(projects.join("b")).unwrap();
        let now = chrono::Utc::now();
        let ts = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        // One message streamed twice in its session, and copied into a resumed session.
        let a = format!(
            "{}\n{}\n",
            claude_line(&ts, "m1", 5, "s1"),
            claude_line(&ts, "m1", 7, "s1")
        );
        std::fs::write(projects.join("a/one.jsonl"), &a).unwrap();
        std::fs::write(
            projects.join("b/two.jsonl"),
            format!("{}\n", claude_line(&ts, "m1", 7, "s2")),
        )
        .unwrap();
        let roots = vec![Root::new(Provider::Claude, projects.clone())];
        let window = Window::days(7, now.timestamp_millis(), &LocalZone);
        let mut cache = ScanCache::default();
        let (buckets, sources) = summarize(
            &mut cache,
            &roots,
            &window,
            Some(92),
            &table(),
            &Options::default(),
            now.timestamp_millis(),
        );
        assert_eq!(buckets.len(), 1);
        let b = &buckets[0];
        assert_eq!(b.records, 1);
        assert_eq!(b.totals.output, 7);
        assert!((b.cost_usd - (10.0 * 1e-6 + 100.0 * 1e-7 + 7.0 * 2e-6)).abs() < 1e-12);
        assert_eq!(sources[0].scanned_files, 2);

        // The file grows: read on from where it was left, with an unfinished line counted.
        let more = format!(
            "{}\n{}",
            claude_line(&ts, "m2", 3, "s1"),
            claude_line(&ts, "m3", 4, "s1")
        );
        std::fs::write(projects.join("a/one.jsonl"), format!("{a}{more}")).unwrap();
        let (buckets, _) = summarize(
            &mut cache,
            &roots,
            &window,
            Some(92),
            &table(),
            &Options::default(),
            now.timestamp_millis(),
        );
        assert_eq!(buckets[0].records, 3);
        assert_eq!(buckets[0].totals.output, 14);

        // Saved and loaded, and the logs deleted: history stays.
        cache.save(dir.path());
        let mut loaded = ScanCache::load(dir.path());
        std::fs::remove_dir_all(projects.join("b")).unwrap();
        let (buckets, _) = summarize(
            &mut loaded,
            &roots,
            &window,
            Some(92),
            &table(),
            &Options::default(),
            now.timestamp_millis(),
        );
        assert_eq!(buckets[0].records, 3);

        // A mapping counts a model as another; a filter leaves it out.
        let options = Options {
            aliases: BTreeMap::from([("claude-test".into(), "claude-other".into())]),
            ..Default::default()
        };
        let (buckets, _) = summarize(
            &mut loaded,
            &roots,
            &window,
            None,
            &table(),
            &options,
            now.timestamp_millis(),
        );
        assert_eq!(buckets[0].model, "claude-other");
        assert_eq!(buckets[0].cost_source, CostSource::Unpriced);

        let summary = Summary {
            window: Some(window.clone()),
            buckets: buckets.clone(),
            ..Default::default()
        };
        let view = View::new(&summary, &[], None, &LocalZone);
        assert_eq!(view.models.len(), 1);
        assert!(view.models[0].cost_unknown());
        assert_eq!(view.periods.len(), 7);
        assert!(
            View::new(&summary, &[Provider::Claude], None, &LocalZone)
                .models
                .is_empty()
        );
    }

    #[test]
    fn a_codex_log_without_a_tier_is_priced_by_what_ochre_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let now = chrono::Local::now();
        let at = now.to_rfc3339();
        let log = |tier: Option<&str>| {
            let mut lines = vec![
                serde_json::json!({ "timestamp": at, "type": "session_meta",
                    "payload": { "id": "s1", "model_provider": "openai" } }),
                serde_json::json!({ "timestamp": at, "type": "turn_context",
                    "payload": { "model": "gpt-x", "turn_id": "turn-1" } }),
            ];
            if let Some(tier) = tier {
                lines.push(serde_json::json!({ "timestamp": at, "type": "event_msg", "payload":
                    { "type": "thread_settings_applied", "thread_settings": { "service_tier": tier } } }));
            }
            let used = serde_json::json!({ "input_tokens": 100, "cached_input_tokens": 0, "output_tokens": 10 });
            lines.push(serde_json::json!({ "timestamp": at, "type": "event_msg", "payload": { "type": "token_count",
                "info": { "last_token_usage": used, "total_token_usage": used } } }));
            lines.iter().map(|l| format!("{l}\n")).collect::<String>()
        };
        let table = RateTable::parse(&serde_json::json!({ "gpt-x": {
            "input_cost_per_token": 1e-6, "output_cost_per_token": 2e-6,
            "input_cost_per_token_priority": 2e-6, "output_cost_per_token_priority": 4e-6 } }));
        let options = |model: &str| Options {
            codex_tiers: HashMap::from([(
                "turn-1".to_owned(),
                (Some(model.to_owned()), Speed::Fast),
            )]),
            ..Default::default()
        };
        let fast = |cache: &mut ScanCache, options: &Options| {
            let roots = [Root::new(Provider::Codex, sessions.clone())];
            let now = now.timestamp_millis();
            let window = Window::days(7, now, &LocalZone);
            let (buckets, _) = summarize(cache, &roots, &window, None, &table, options, now);
            assert_eq!(buckets.len(), 1);
            buckets[0].fast_cost_usd
        };
        let file = sessions.join("one.jsonl");
        let mut cache = ScanCache::default();
        std::fs::write(&file, log(None)).unwrap();
        assert_eq!(fast(&mut cache, &Options::default()), 0.0);
        let priority = 100.0 * 2e-6 + 10.0 * 4e-6;
        assert!((fast(&mut cache, &options("gpt-x")) - priority).abs() < 1e-12);
        // Another model answered: what was asked for says nothing.
        assert_eq!(fast(&mut cache, &options("gpt-y")), 0.0);
        // The turn is kept with the saved scan.
        cache.save(dir.path());
        let mut loaded = ScanCache::load(dir.path());
        assert!((fast(&mut loaded, &options("gpt-x")) - priority).abs() < 1e-12);
        // A log that says its tier is believed.
        std::fs::write(&file, log(Some("default"))).unwrap();
        assert_eq!(fast(&mut ScanCache::default(), &options("gpt-x")), 0.0);
    }

    #[test]
    fn windows() {
        let now = chrono::Local::now().timestamp_millis();
        let w = Window::days(7, now, &LocalZone);
        assert_eq!(w.periods(&LocalZone).len(), 7);
        assert_eq!(w.until_day, day_of(now));
        let h = Window::past_day(now, &LocalZone);
        assert_eq!(h.periods(&LocalZone).len(), 24);
        assert!(h.hourly);
    }

    /// A folder link: a junction on Windows, where symlinks need a privilege.
    fn link_dir(target: &Path, link: &Path) {
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .unwrap()
                .status
                .success()
        );
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    fn read(cache: &mut ScanCache, roots: &[Root], now: i64) -> (Vec<Bucket>, Vec<Source>) {
        let window = Window::days(7, now, &LocalZone);
        summarize(
            cache,
            roots,
            &window,
            Some(92),
            &table(),
            &Options::default(),
            now,
        )
    }

    #[test]
    fn transcripts_in_linked_folders_count_once() {
        let dir = tempfile::tempdir().unwrap();
        let projects = dir.path().join("projects");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(projects.join("a")).unwrap();
        std::fs::create_dir_all(outside.join("deep")).unwrap();
        let now = chrono::Utc::now();
        let ts = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        // Without ids nothing tells two readings of one request apart.
        let line = |out: u64| {
            format!(
                r#"{{"type":"assistant","timestamp":"{ts}","sessionId":"s","message":{{"model":"claude-test","usage":{{"input_tokens":1,"output_tokens":{out}}}}}}}"#
            ) + "\n"
        };
        std::fs::write(projects.join("a/one.jsonl"), line(1)).unwrap();
        std::fs::write(outside.join("deep/two.jsonl"), line(10)).unwrap();
        link_dir(&outside, &projects.join("linked"));
        link_dir(&outside.join("deep"), &projects.join("again"));
        // A loop, and a link to a folder that is read anyway.
        link_dir(&projects, &outside.join("loop"));
        link_dir(&projects.join("a"), &projects.join("same"));
        let roots = [Root::new(Provider::Claude, projects.clone())];
        let (buckets, sources) = read(&mut ScanCache::default(), &roots, now.timestamp_millis());
        assert_eq!(buckets[0].totals.output, 11);
        assert_eq!(sources[0].status, SourceStatus::Ok);
    }

    #[test]
    fn a_grown_file_that_replaced_another_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let projects = dir.path().join("projects");
        std::fs::create_dir_all(&projects).unwrap();
        let now = chrono::Utc::now();
        let ts = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let same = claude_line(&ts, "m2", 5, "s1");
        let path = projects.join("one.jsonl");
        std::fs::write(
            &path,
            format!("{}\n{same}\n", claude_line(&ts, "m1", 3, "s1")),
        )
        .unwrap();
        let roots = [Root::new(Provider::Claude, projects.clone())];
        let mut cache = ScanCache::default();
        read(&mut cache, &roots, now.timestamp_millis());
        // Rewritten beside it and moved over: the bytes before the resume point still match.
        let other = projects.join("one.tmp");
        std::fs::write(
            &other,
            format!(
                "{}\n{same}\n{}\n",
                claude_line(&ts, "m9", 8, "s1"),
                claude_line(&ts, "m3", 1, "s1")
            ),
        )
        .unwrap();
        std::fs::rename(&other, &path).unwrap();
        let (buckets, _) = read(&mut cache, &roots, now.timestamp_millis());
        assert_eq!(buckets[0].totals.output, 8 + 5 + 1);
        // Also when the cache was saved in between.
        cache.save(dir.path());
        let mut cache = ScanCache::load(dir.path());
        std::fs::write(
            &other,
            format!(
                "{}\n{same}\n{}\n{}\n",
                claude_line(&ts, "m9", 9, "s1"),
                claude_line(&ts, "m3", 1, "s1"),
                claude_line(&ts, "m4", 1, "s1"),
            ),
        )
        .unwrap();
        std::fs::rename(&other, &path).unwrap();
        let (buckets, _) = read(&mut cache, &roots, now.timestamp_millis());
        assert_eq!(buckets[0].totals.output, 9 + 5 + 1 + 1);
    }

    #[test]
    fn archived_codex_sessions_count_and_an_archived_one_counts_once() {
        let home = tempfile::tempdir().unwrap();
        let now = chrono::Utc::now();
        let ts = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let session = |id: &str, tokens: u64| {
            format!(
                r#"{{"timestamp":"{ts}","type":"session_meta","payload":{{"id":"{id}"}}}}
{{"timestamp":"{ts}","type":"turn_context","payload":{{"model":"gpt-test"}}}}
{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"token_count","info":{{"last_token_usage":{{"input_tokens":{tokens},"output_tokens":0}}}}}}}}
"#
            )
        };
        let live = home.path().join("sessions/2026/12/21");
        let archived = home.path().join("archived_sessions");
        std::fs::create_dir_all(&live).unwrap();
        std::fs::create_dir_all(&archived).unwrap();
        std::fs::write(live.join("rollout-a.jsonl"), session("a", 100)).unwrap();
        std::fs::write(archived.join("rollout-b.jsonl"), session("b", 7)).unwrap();
        let roots = codex_roots(home.path());
        let mut cache = ScanCache::default();
        let (buckets, sources) = read(&mut cache, &roots, now.timestamp_millis());
        assert_eq!(buckets[0].totals.uncached_input, 107);
        assert_eq!(sources.len(), 1, "one Codex row on the page");
        // Codex moves a session it archives; its saved history is the same session.
        std::fs::rename(
            live.join("rollout-a.jsonl"),
            archived.join("rollout-a.jsonl"),
        )
        .unwrap();
        let (buckets, _) = read(&mut cache, &roots, now.timestamp_millis());
        assert_eq!(buckets[0].totals.uncached_input, 107);
        // No archive folder is no problem.
        std::fs::remove_dir_all(&archived).unwrap();
        let (_, sources) = read(&mut ScanCache::default(), &roots, now.timestamp_millis());
        assert_eq!(sources[0].status, SourceStatus::Ok);
    }
}
