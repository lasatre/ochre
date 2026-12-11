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

use pricing::{CostSource, PriceOverride, PricingInfo, RateTable};
use readers::ParserState;

/// The agents whose usage T3 reads that Ochre knows, in T3's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Codex,
    Claude,
    Grok,
    Opencode,
    Pi,
    Muse,
}

impl Provider {
    pub const ALL: [Provider; 6] = [
        Provider::Codex,
        Provider::Claude,
        Provider::Grok,
        Provider::Opencode,
        Provider::Pi,
        Provider::Muse,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Provider::Codex => "Codex",
            Provider::Claude => "Claude Code",
            Provider::Grok => "Grok Build",
            Provider::Opencode => "OpenCode",
            Provider::Pi => "Pi",
            Provider::Muse => "Muse Code",
        }
    }

    /// T3's provider colour (`None`: the foreground colour).
    pub fn color(self) -> Option<&'static str> {
        match self {
            Provider::Codex => None,
            Provider::Claude => Some("#d97757"),
            Provider::Grok => Some("#a3a3a3"),
            Provider::Opencode => Some("#5b9bbd"),
            Provider::Pi => Some("#4d9f8a"),
            Provider::Muse => Some("#0081fb"),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Provider::Codex => "codex",
            Provider::Claude => "claude",
            Provider::Grok => "grok",
            Provider::Opencode => "opencode",
            Provider::Pi => "pi",
            Provider::Muse => "muse",
        }
    }

    pub fn from_key(k: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.key() == k)
    }

    /// What reading it means, for the consent question (T3's short `usageAccessReadsLabel`).
    pub fn reads(self) -> &'static str {
        match self {
            Provider::Claude | Provider::Grok => "Session history and sign-in",
            Provider::Opencode => "Usage database and Go key",
            Provider::Codex | Provider::Pi | Provider::Muse => "Session history",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Speed {
    #[default]
    Standard,
    Fast,
    Ultrafast,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub uncached_input: u64,
    pub cached_input: u64,
    pub cache_creation: u64,
    pub output: u64,
    /// Part of `output`, never added to it.
    pub reasoning: u64,
}

impl Totals {
    /// Processed tokens: input of every kind and output.
    pub fn sum(&self) -> u64 {
        self.uncached_input + self.cached_input + self.cache_creation + self.output
    }

    fn add(&mut self, o: &Totals) {
        self.uncached_input += o.uncached_input;
        self.cached_input += o.cached_input;
        self.cache_creation += o.cache_creation;
        self.output += o.output;
        self.reasoning += o.reasoning;
    }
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

/// Each provider's log folders; `claude_env` is Claude Code's launch environment, whose
/// `CLAUDE_CONFIG_DIR` picks its account.
pub fn roots(claude_env: &BTreeMap<String, String>) -> Vec<Root> {
    let home = user_home().unwrap_or_default();
    let none = BTreeMap::new();
    let mut out = vec![
        Root {
            provider: Provider::Codex,
            dir: env_dir(&none, "CODEX_HOME")
                .unwrap_or_else(|| home.join(".codex"))
                .join("sessions"),
        },
        Root {
            provider: Provider::Claude,
            dir: env_dir(claude_env, "CLAUDE_CONFIG_DIR")
                .unwrap_or_else(|| home.join(".claude"))
                .join("projects"),
        },
        Root {
            provider: Provider::Grok,
            dir: env_dir(&none, "GROK_HOME")
                .unwrap_or_else(|| home.join(".grok"))
                .join("sessions"),
        },
    ];
    // Pi's own session folder, where `PI_CODING_AGENT_SESSION_DIR` or `PI_CODING_AGENT_DIR` move it
    // (T3's `resolvePiSessionsDir`); sessions Ochre launched with a `--session-dir` are not found.
    out.push(Root {
        provider: Provider::Pi,
        dir: crate::provider::pi_wire::sessions_dir(&[], None),
    });
    match std::env::var("OPENCODE_DATA_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
    {
        Some(list) => out.extend(list.split(',').map(|d| Root {
            provider: Provider::Opencode,
            dir: PathBuf::from(d.trim()),
        })),
        None => {
            let data = std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(".local").join("share"));
            out.push(Root {
                provider: Provider::Opencode,
                dir: data.join("opencode"),
            });
        }
    }
    out
}

/// The days (or the 24 hours) a summary covers, in this computer's time zone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub since_day: String,
    pub until_day: String,
    pub since_ms: i64,
    pub until_ms: i64,
    pub hourly: bool,
}

pub fn day_of(ts: i64) -> String {
    Local
        .timestamp_millis_opt(ts)
        .earliest()
        .map(|t| t.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

impl Window {
    /// The last `days` days, today included (T3's `makeWindow`).
    pub fn days(days: u32, now: i64) -> Window {
        let until = Local
            .timestamp_millis_opt(now)
            .earliest()
            .map(|t| t.date_naive())
            .unwrap_or_default();
        let since = until - chrono::Days::new(u64::from(days.max(1) - 1));
        let start = |d: chrono::NaiveDate| {
            Local
                .from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap_or_default())
                .earliest()
                .map_or(0, |t| t.timestamp_millis())
        };
        Window {
            since_day: since.format("%Y-%m-%d").to_string(),
            until_day: until.format("%Y-%m-%d").to_string(),
            since_ms: start(since),
            until_ms: start(until + chrono::Days::new(1)),
            hourly: false,
        }
    }

    /// The past 24 hours to this minute, by hour.
    pub fn past_day(now: i64) -> Window {
        let until = now - now.rem_euclid(60_000);
        let since = until - 24 * 3_600_000;
        Window {
            since_day: day_of(since),
            until_day: day_of(until),
            since_ms: since,
            until_ms: until,
            hourly: true,
        }
    }

    fn contains(&self, ts: i64, day: &str) -> bool {
        if self.hourly {
            ts >= self.since_ms && ts < self.until_ms
        } else {
            day >= self.since_day.as_str() && day <= self.until_day.as_str()
        }
    }

    /// The periods the chart shows: every day, or every hour start.
    pub fn periods(&self) -> Vec<Period> {
        if self.hourly {
            (0..24)
                .map(|i| self.since_ms + i * 3_600_000)
                .take_while(|t| *t < self.until_ms)
                .map(|t| Period {
                    day: day_of(t),
                    hour_start: Some(t),
                })
                .collect()
        } else {
            let parse = |d: &str| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok();
            let (Some(mut d), Some(end)) = (parse(&self.since_day), parse(&self.until_day)) else {
                return vec![];
            };
            let mut out = vec![];
            while d <= end && out.len() < 400 {
                out.push(Period {
                    day: d.format("%Y-%m-%d").to_string(),
                    hour_start: None,
                });
                d = d + chrono::Days::new(1);
            }
            out
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Period {
    pub day: String,
    pub hour_start: Option<i64>,
}

/// T3's model filter (`usageModelFilter`): kept iff included (when any) and not excluded.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include: Option<Vec<ModelSelector>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude: Option<Vec<ModelSelector>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSelector {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    pub model: String,
}

impl ModelFilter {
    fn keeps(&self, provider: Provider, model: &str) -> bool {
        let model = model.trim();
        let hit = |s: &ModelSelector| s.model == model && s.provider.is_none_or(|p| p == provider);
        self.include.as_ref().is_none_or(|i| i.iter().any(hit))
            && !self.exclude.as_ref().is_some_and(|e| e.iter().any(hit))
    }
}

/// Prices and mappings the user set.
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub overrides: BTreeMap<String, PriceOverride>,
    pub aliases: BTreeMap<String, String>,
    pub filter: Option<ModelFilter>,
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

/// One cell of the summary (T3's `UsageBucket`).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bucket {
    pub day: String,
    pub hour_start: Option<i64>,
    pub provider: Option<Provider>,
    pub model: String,
    pub totals: Totals,
    pub cost_usd: f64,
    pub cache_savings_usd: f64,
    /// input, cache read, cache write, output; when some record was priced from a rate.
    pub category_cost_usd: Option<[f64; 4]>,
    pub fast_cost_usd: f64,
    pub ultrafast_cost_usd: f64,
    pub speed_premium_usd: f64,
    pub cost_source: CostSource,
    pub records: u64,
    pub unpriced_records: u64,
    pub unpriced_tokens: u64,
    pub provider_reported_records: u64,
    pub sessions: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SourceStatus {
    #[default]
    Ok,
    Missing,
    Partial,
    Failed,
}

/// One log folder's scan (T3's `UsageSource`).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub provider: Option<Provider>,
    pub dir: String,
    pub status: SourceStatus,
    pub scanned_files: u64,
    pub skipped_files: u64,
    pub malformed_records: u64,
    pub distinct_sessions: u64,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub window: Option<Window>,
    pub read_at: i64,
    pub buckets: Vec<Bucket>,
    pub sources: Vec<Source>,
    pub pricing: PricingInfo,
    pub scan_ms: u64,
    /// Providers with logs here whose reading the user has not answered yet.
    pub access_requests: Vec<(Provider, Vec<String>)>,
}

// ---- The scan cache ----

const CACHE_VERSION: u32 = 1;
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
            .filter(|c| c.version == CACHE_VERSION)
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
        };
        ScanCache {
            files: stored
                .files
                .iter()
                .map(|(path, f)| {
                    (
                        PathBuf::from(path),
                        FileEntry {
                            size: f.s,
                            mtime: f.m,
                            provider: Some(f.p),
                            records: f.r.iter().map(|r| thaw(f.p, r)).collect(),
                            tail: f.t.iter().map(|r| thaw(f.p, r)).collect(),
                            malformed: f.mr,
                            offset: f.o,
                            guard: f.g,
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

/// Reads a JSONL file from `entry`'s resume point (or the start), into `entry`.
fn read_jsonl(
    path: &Path,
    provider: Provider,
    entry: &mut FileEntry,
    size: u64,
    mtime: i64,
) -> std::io::Result<()> {
    let mut f = std::fs::File::open(path)?;
    let resume = entry.provider == Some(provider) && size > entry.size && entry.offset > 0 && {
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
    if !root.dir.is_dir() {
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
    for e in walkdir::WalkDir::new(&root.dir).follow_links(false) {
        let Ok(e) = e else {
            *unreadable += 1;
            continue;
        };
        if !e.file_type().is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy();
        let wanted = match root.provider {
            Provider::Grok => name == "updates.jsonl",
            Provider::Muse => name == "session.jsonl",
            _ => name.ends_with(".jsonl"),
        };
        if !wanted {
            continue;
        }
        match e.metadata() {
            Ok(m) => out.push((e.path().to_path_buf(), m)),
            Err(_) => *unreadable += 1,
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
        b.cache_savings_usd += p.savings;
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
        let mut gone: Vec<PathBuf> = cache
            .files
            .iter()
            .filter(|(p, e)| {
                !listed.contains(*p)
                    && p.starts_with(&s.root.dir)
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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProviderRow {
    pub provider: Option<Provider>,
    pub cost_usd: f64,
    pub total_tokens: u64,
    pub records: u64,
    pub sessions: u64,
    pub cost_share: f64,
    pub token_share: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelRow {
    pub provider: Option<Provider>,
    pub model: String,
    pub cost_usd: f64,
    pub total_tokens: u64,
    pub tokens: Totals,
    pub records: u64,
    pub unpriced_records: u64,
    pub unpriced_tokens: u64,
    pub cost_share: f64,
    pub token_share: f64,
}

impl ModelRow {
    /// Every record unpriced: its cost is unknown, not zero.
    pub fn cost_unknown(&self) -> bool {
        self.records > 0 && self.unpriced_records >= self.records
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PeriodRow {
    pub period: Period,
    pub cost_usd: f64,
    pub total_tokens: u64,
    pub by_provider: BTreeMap<Provider, (f64, u64)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub cost_usd: f64,
    pub totals: Totals,
    pub total_tokens: u64,
    pub records: u64,
    pub sessions: u64,
    pub providers: Vec<ProviderRow>,
    pub models: Vec<ModelRow>,
    /// Every period of the window, oldest first.
    pub periods: Vec<PeriodRow>,
    pub unpriced_share: f64,
    pub cache_savings_usd: f64,
    /// input, cache read, cache write, output, other.
    pub category_cost: [f64; 5],
    /// standard, fast, ultrafast, premium.
    pub speed_cost: [f64; 4],
    pub messages: Vec<String>,
}

fn share(part: f64, whole: f64) -> f64 {
    if whole > 0.0 { part / whole } else { 0.0 }
}

impl View {
    /// The summary with some providers (and models) left out, as the page shows it.
    pub fn new(summary: &Summary, hidden: &[Provider], only: Option<(Provider, &str)>) -> View {
        let keep = |p: Option<Provider>, model: &str| {
            p.is_some_and(|p| !hidden.contains(&p))
                && only.is_none_or(|(op, om)| p == Some(op) && model == om)
        };
        let mut v = View::default();
        let mut providers: BTreeMap<Provider, ProviderRow> = BTreeMap::new();
        let mut models: BTreeMap<(Provider, String), ModelRow> = BTreeMap::new();
        let mut periods: BTreeMap<Period, PeriodRow> = summary
            .window
            .as_ref()
            .map(Window::periods)
            .unwrap_or_default()
            .into_iter()
            .map(|p| {
                (
                    p.clone(),
                    PeriodRow {
                        period: p,
                        ..Default::default()
                    },
                )
            })
            .collect();
        let mut unpriced = 0u64;
        let mut categorized = [0.0f64; 4];
        let (mut fast, mut ultra, mut premium) = (0.0, 0.0, 0.0);
        for b in summary
            .buckets
            .iter()
            .filter(|b| keep(b.provider, &b.model))
        {
            let Some(p) = b.provider else { continue };
            let tokens = b.totals.sum();
            v.cost_usd += b.cost_usd;
            v.totals.add(&b.totals);
            v.records += b.records;
            v.cache_savings_usd += b.cache_savings_usd;
            unpriced += b.unpriced_records;
            if let Some(c) = b.category_cost_usd {
                for i in 0..4 {
                    categorized[i] += c[i];
                }
            }
            fast += b.fast_cost_usd;
            ultra += b.ultrafast_cost_usd;
            premium += b.speed_premium_usd;
            let pr = providers.entry(p).or_default();
            pr.provider = Some(p);
            pr.cost_usd += b.cost_usd;
            pr.total_tokens += tokens;
            pr.records += b.records;
            let m = models.entry((p, b.model.clone())).or_default();
            m.provider = Some(p);
            m.model = b.model.clone();
            m.cost_usd += b.cost_usd;
            m.total_tokens += tokens;
            m.tokens.add(&b.totals);
            m.records += b.records;
            m.unpriced_records += b.unpriced_records;
            m.unpriced_tokens += b.unpriced_tokens;
            let key = Period {
                day: b.day.clone(),
                hour_start: b.hour_start,
            };
            let row = periods.entry(key.clone()).or_insert_with(|| PeriodRow {
                period: key,
                ..Default::default()
            });
            row.cost_usd += b.cost_usd;
            row.total_tokens += tokens;
            let e = row.by_provider.entry(p).or_default();
            e.0 += b.cost_usd;
            e.1 += tokens;
        }
        // Sessions per provider count each folder's distinct sessions (with a model filter,
        // the buckets' instead).
        for s in &summary.sources {
            if let Some(p) = s.provider.filter(|p| !hidden.contains(p))
                && only.is_none()
                && let Some(row) = providers.get_mut(&p)
            {
                row.sessions += s.distinct_sessions;
            }
        }
        if only.is_some() {
            for b in summary
                .buckets
                .iter()
                .filter(|b| keep(b.provider, &b.model))
            {
                if let Some(row) = b.provider.and_then(|p| providers.get_mut(&p)) {
                    row.sessions += b.sessions;
                }
            }
        }
        v.total_tokens = v.totals.sum();
        v.sessions = providers.values().map(|p| p.sessions).sum();
        let (cost, tokens) = (v.cost_usd, v.total_tokens as f64);
        v.providers = providers
            .into_values()
            .map(|mut p| {
                p.cost_share = share(p.cost_usd, cost);
                p.token_share = share(p.total_tokens as f64, tokens);
                p
            })
            .collect();
        v.providers
            .sort_by(|a, b| b.cost_usd.total_cmp(&a.cost_usd));
        v.models = models
            .into_values()
            .map(|mut m| {
                m.cost_share = share(m.cost_usd, cost);
                m.token_share = share(m.total_tokens as f64, tokens);
                m
            })
            .collect();
        v.models.sort_by(|a, b| {
            b.cost_usd
                .total_cmp(&a.cost_usd)
                .then(b.total_tokens.cmp(&a.total_tokens))
        });
        v.periods = periods.into_values().collect();
        v.unpriced_share = share(unpriced as f64, v.records as f64);
        let split: f64 = categorized.iter().sum();
        v.category_cost = [
            categorized[0],
            categorized[1],
            categorized[2],
            categorized[3],
            (cost - split).max(0.0),
        ];
        v.speed_cost = [(cost - fast - ultra).max(0.0), fast, ultra, premium];
        // Folder notes worth reading (T3's `usageSourceMessages`), malformed records summed.
        let mut malformed = 0;
        for s in &summary.sources {
            if s.provider.is_some_and(|p| hidden.contains(&p)) {
                continue;
            }
            malformed += s.malformed_records;
            if matches!(s.status, SourceStatus::Partial | SourceStatus::Failed)
                && let Some(m) = &s.message
            {
                // The malformed note is summed once below.
                let base = match m.find(" malformed or inconsistent") {
                    Some(i) => m[..i].trim_end_matches(|c: char| c.is_ascii_digit()).trim(),
                    None => m.trim(),
                };
                if !base.is_empty() {
                    v.messages.push(base.to_owned());
                }
            }
        }
        if malformed > 0 {
            v.messages.push(format!(
                "{malformed} malformed or inconsistent usage record{} skipped; usage may be incomplete.",
                if malformed == 1 { " was" } else { "s were" }
            ));
        }
        v
    }
}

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
        let roots = vec![Root {
            provider: Provider::Claude,
            dir: projects.clone(),
        }];
        let window = Window::days(7, now.timestamp_millis());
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
        let view = View::new(&summary, &[], None);
        assert_eq!(view.models.len(), 1);
        assert!(view.models[0].cost_unknown());
        assert_eq!(view.periods.len(), 7);
        assert!(
            View::new(&summary, &[Provider::Claude], None)
                .models
                .is_empty()
        );
    }

    #[test]
    fn windows() {
        let now = chrono::Local::now().timestamp_millis();
        let w = Window::days(7, now);
        assert_eq!(w.periods().len(), 7);
        assert_eq!(w.until_day, day_of(now));
        let h = Window::past_day(now);
        assert_eq!(h.periods().len(), 24);
        assert!(h.hourly);
    }
}
