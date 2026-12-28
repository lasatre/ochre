//! Finding the projects a user already worked on with an agent (T3's `AgentSessionScanner.ts`,
//! the Welcome page's "Find my projects"): Claude Code's transcripts,
//! `<CLAUDE_CONFIG_DIR or ~/.claude>/projects/*/<session>.jsonl`, and Codex's rollouts
//! ([`crate::agent_sessions_codex`]). Another agent's history would add a [`Source`] and its own
//! discovery and parsing.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use ochre_core::{ProjectId, ProviderKind};

use crate::ochre::remote_key;
use crate::{Ochre, OchreError};

/// T3's limits: transcripts looked at per source, and what reading their first lines may cost.
pub(crate) const MAX_TRANSCRIPTS_PER_SOURCE: usize = 5000;
pub(crate) const MAX_DISCOVERY_OPERATIONS: u64 = MAX_TRANSCRIPTS_PER_SOURCE as u64 * 4;
const MAX_METADATA_BYTES: u64 = 64 * 1024 * 1024;
const MAX_METADATA_OPERATIONS: u64 = MAX_TRANSCRIPTS_PER_SOURCE as u64 * 4;
const MAX_METADATA_RECORDS: u64 = 100_000;
const MAX_METADATA_RECORDS_PER_TRANSCRIPT: u64 = 1_000;
const METADATA_READ_BYTES: usize = 8 * 1024;
const MAX_TRANSCRIPT_SCAN_BYTES: u64 = 1024 * 1024;

/// An agent whose history can be scanned.
pub(crate) type Source = ProviderKind;

pub use ochre_wire::agent_sessions::{AgentSessionCandidate, AgentSessionGit, AgentSessionScan};

/// Where a scan looks and what it leaves out.
#[derive(Clone, Debug)]
pub(crate) struct ScanEnv {
    /// `<config dir>/projects`.
    pub projects_dir: PathBuf,
    /// Codex's home; `None` when Codex is turned off.
    pub codex_home: Option<PathBuf>,
    pub home: PathBuf,
    pub tmp: PathBuf,
    /// Folders Ochre itself owns: its data and its worktrees. Sessions there are Ochre's own.
    pub owned_dirs: Vec<PathBuf>,
    pub now_ms: i64,
}

#[derive(Clone, Debug)]
pub(crate) struct Transcript {
    pub source: Source,
    pub path: PathBuf,
    pub mtime_ms: i64,
    pub size: u64,
    /// The folder of the project a Codex chat belongs to, which its rollout does not name.
    pub project_root: Option<String>,
}

/// The transcripts of one folder.
#[derive(Clone, Debug)]
pub(crate) struct RawCandidate {
    pub cwd: String,
    pub source: Source,
    pub last_active_ms: i64,
    pub transcripts: Vec<Transcript>,
}

impl RawCandidate {
    /// How many sessions its transcripts are: a rewound Codex session has several.
    fn sessions(&self) -> usize {
        if self.source != ProviderKind::Codex {
            return self.transcripts.len();
        }
        let ids: std::collections::HashSet<String> = self
            .transcripts
            .iter()
            .map(|t| {
                crate::agent_sessions_codex::thread_id_of(&t.path)
                    .unwrap_or_else(|| path_string(&t.path))
            })
            .collect();
        ids.len()
    }
}

pub(crate) struct Collected {
    pub candidates: Vec<RawCandidate>,
    pub truncated: bool,
}

// -- paths ---------------------------------------------------------------------------------

/// `path.resolve` for an absolute path: `.` and `..` folded away, no filesystem access.
pub(crate) fn resolve_path(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    Some(out)
}

pub(crate) fn path_string(path: &Path) -> String {
    let s = path.to_string_lossy();
    if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{unc}");
    }
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
}

/// `~` and `~/x` start at the home folder.
fn expand_home(path: &str, home: &Path) -> PathBuf {
    match path {
        "~" => home.to_path_buf(),
        _ => match path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
            Some(rest) => home.join(rest),
            None => PathBuf::from(path),
        },
    }
}

/// T3's `normalizeProjectPathForComparison`: separators and trailing slashes, case on Windows.
pub(crate) fn comparable(path: &str) -> String {
    let s = path.trim().trim_end_matches(['/', '\\']).replace('\\', "/");
    if cfg!(windows) { s.to_lowercase() } else { s }
}

fn match_form(path: &str) -> String {
    let s = format!("{}/", path.replace('\\', "/"));
    if cfg!(windows) { s.to_lowercase() } else { s }
}

fn real_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The folder as one comparable key, however it was spelled or linked.
pub(crate) fn directory_identity(path: &Path) -> String {
    format!("path:{}", comparable(&path_string(&real_path(path))))
}

/// Folders Ochre itself makes, which are never offered as projects to import: its home, the
/// worktrees folder and the folder of threads without a project.
fn owned_folders(home: &Path, worktrees: PathBuf) -> Vec<PathBuf> {
    vec![
        home.to_path_buf(),
        worktrees,
        crate::scratch::scratch_folder_root(home),
    ]
}

impl ScanEnv {
    fn is_scratch(&self, candidate: &str) -> bool {
        let roots = [
            self.home.clone(),
            self.tmp.clone(),
            PathBuf::from("/tmp"),
            PathBuf::from("/private/tmp"),
        ];
        let cmp = comparable(candidate);
        if roots
            .iter()
            .any(|r| resolve_path(r).is_some_and(|r| comparable(&path_string(&r)) == cmp))
        {
            return true;
        }
        let form = match_form(candidate);
        [
            self.home.join("Downloads"),
            self.home.join("Documents").join("Codex"),
        ]
        .iter()
        .any(|a| form.starts_with(&match_form(&path_string(a))))
    }

    fn is_owned(&self, candidate: &str, dirs: &[PathBuf]) -> bool {
        let form = match_form(candidate);
        form.contains("/.ochre/worktrees/")
            || dirs
                .iter()
                .any(|d| form.starts_with(&match_form(&path_string(d))))
    }

    fn is_excluded(&self, candidate: &str, owned: &[PathBuf]) -> bool {
        self.is_scratch(candidate) || self.is_owned(candidate, owned)
    }

    /// Where a session worked, for its project: a chat Codex keeps in a folder of its own counts
    /// for the project it was started in.
    pub(crate) fn session_cwd(&self, transcript: &Transcript, cwd: String) -> String {
        let Some(root) = &transcript.project_root else {
            return cwd;
        };
        let borrowed = candidate_directory(self, &cwd).is_some_and(|dir| {
            let name = path_string(&dir);
            self.is_scratch(&name)
                && !self.is_owned(&name, &self.owned_dirs)
                && !self.is_owned(&path_string(&real_path(&dir)), &self.real_owned())
        });
        if borrowed { root.clone() } else { cwd }
    }

    fn real_owned(&self) -> Vec<PathBuf> {
        self.owned_dirs.iter().map(|d| real_path(d)).collect()
    }

    /// A folder that may be offered as a project: it exists, is a folder, and neither it nor
    /// where it really is lies in a place agents only borrow.
    pub(crate) fn project_directory(&self, directory: &Path) -> bool {
        let name = path_string(directory);
        if self.is_excluded(&name, &self.owned_dirs) {
            return false;
        }
        if !std::fs::metadata(directory).is_ok_and(|m| m.is_dir()) {
            return false;
        }
        let real = path_string(&real_path(directory));
        !self.is_excluded(&real, &self.real_owned())
    }
}

// -- git identity ----------------------------------------------------------------------------

enum GitIdentity {
    NotGit,
    Repository(Option<AgentSessionGit>),
    Worktree {
        git_dir: PathBuf,
        main_checkout: Option<PathBuf>,
        git: Option<AgentSessionGit>,
    },
}

fn read_small(path: &Path) -> String {
    const MAX: u64 = 1024 * 1024;
    let Ok(file) = std::fs::File::open(path) else {
        return String::new();
    };
    let mut text = Vec::new();
    let _ = file.take(MAX).read_to_end(&mut text);
    String::from_utf8_lossy(&text).into_owned()
}

fn gitfile_target(contents: &str) -> Option<&str> {
    let target = contents
        .strip_prefix("gitdir: ")?
        .trim_end_matches(['\r', '\n']);
    (!target.is_empty()).then_some(target)
}

fn is_linked_worktree_dir(git_dir: &Path) -> bool {
    let s = path_string(git_dir).replace('\\', "/");
    let s = s.strip_suffix('/').unwrap_or(&s);
    s.rsplit_once('/')
        .is_some_and(|(head, name)| !name.is_empty() && head.ends_with("/worktrees"))
}

fn join_resolved(base: &Path, relative: &str) -> PathBuf {
    let target = Path::new(relative);
    let joined = if target.is_absolute() {
        target.to_path_buf()
    } else {
        base.join(target)
    };
    resolve_path(&joined).unwrap_or(joined)
}

fn git_of(config: &str) -> AgentSessionGit {
    let origin = remote_key::parse_origin_url(config);
    AgentSessionGit {
        remote_key: origin
            .as_deref()
            .map(remote_key::repository_key_from_remote),
        repository: remote_key::repository_path_from_remote(origin.as_deref()),
    }
}

/// The config of the repository whose checkout `directory` is. `None` when it is none.
pub(crate) fn repository_config(directory: &Path) -> Option<String> {
    let dot_git = directory.join(".git");
    let mut dir = if std::fs::metadata(&dot_git).ok()?.is_dir() {
        dot_git
    } else {
        join_resolved(directory, gitfile_target(&read_small(&dot_git))?)
    };
    if is_linked_worktree_dir(&dir) {
        dir = join_resolved(&dir, read_small(&dir.join("commondir")).trim());
    }
    Some(read_small(&dir.join("config")))
}

fn git_identity(directory: &Path) -> GitIdentity {
    let dot_git = directory.join(".git");
    let Ok(meta) = std::fs::metadata(&dot_git) else {
        return GitIdentity::NotGit;
    };
    let (repository_dir, worktree_dir) = if meta.is_dir() {
        (dot_git, None)
    } else {
        let Some(target) = gitfile_target(&read_small(&dot_git)).map(str::to_owned) else {
            return GitIdentity::NotGit;
        };
        let git_dir = join_resolved(directory, &target);
        if !is_linked_worktree_dir(&git_dir) {
            (git_dir, None)
        } else {
            let common = read_small(&git_dir.join("commondir"));
            let common = common.trim();
            if common.is_empty() {
                return GitIdentity::Worktree {
                    git_dir,
                    main_checkout: None,
                    git: None,
                };
            }
            (join_resolved(&git_dir, common), Some(git_dir))
        }
    };
    let config = read_small(&repository_dir.join("config"));
    let git = Some(git_of(&config));
    match worktree_dir {
        Some(worktree_git_dir) if !remote_key::is_bare_config(&config) => {
            // Only a common dir named .git sits inside its main checkout, and an unreadable
            // config cannot rule out a bare repository.
            let main_checkout = (!config.is_empty()
                && repository_dir.file_name().is_some_and(|n| n == ".git"))
            .then(|| repository_dir.parent().map(Path::to_path_buf))
            .flatten();
            GitIdentity::Worktree {
                git_dir: worktree_git_dir,
                main_checkout,
                git,
            }
        }
        _ => GitIdentity::Repository(git),
    }
}

/// The project a folder counts toward: a linked worktree counts toward its main checkout.
#[derive(Clone, Debug)]
pub(crate) struct DirectoryProject {
    pub key: String,
    pub path: PathBuf,
    pub git: Option<AgentSessionGit>,
    /// Set when the folder is a linked worktree of `path`.
    pub worktree_git_dir: Option<PathBuf>,
}

pub(crate) fn resolve_directory_project(
    env: &ScanEnv,
    directory: &Path,
) -> Option<DirectoryProject> {
    if !env.project_directory(directory) {
        return None;
    }
    match git_identity(directory) {
        GitIdentity::Worktree {
            git_dir,
            main_checkout,
            git,
        } => {
            let main = main_checkout.filter(|m| env.project_directory(m))?;
            Some(DirectoryProject {
                key: directory_identity(&main),
                path: main,
                git,
                worktree_git_dir: Some(git_dir),
            })
        }
        identity => Some(DirectoryProject {
            key: directory_identity(directory),
            path: directory.to_path_buf(),
            git: match identity {
                GitIdentity::Repository(git) => git,
                _ => None,
            },
            worktree_git_dir: None,
        }),
    }
}

// -- discovery -------------------------------------------------------------------------------

pub(crate) fn mtime_ms(meta: &std::fs::Metadata) -> Option<i64> {
    meta.modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as i64)
}

/// Claude's transcripts, newest first, within T3's operation budget.
fn discover(projects_dir: &Path) -> (Vec<Transcript>, bool) {
    let mut ops = MAX_DISCOVERY_OPERATIONS;
    let mut truncated = false;
    let read_dir = |dir: &Path, ops: &mut u64, truncated: &mut bool| -> Vec<String> {
        if *ops == 0 {
            *truncated = true;
            return vec![];
        }
        *ops -= 1;
        std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    // Folder names carry no date, so the newest folders go first: a budget that runs out then
    // drops the oldest sessions. Dating has its own allowance, apart from the reads.
    let mut dates = MAX_DISCOVERY_OPERATIONS;
    let mut dated: Vec<(String, i64)> = vec![];
    let mut undated: Vec<String> = vec![];
    for name in read_dir(projects_dir, &mut ops, &mut truncated) {
        if dates == 0 {
            undated.push(name);
            continue;
        }
        dates -= 1;
        let Ok(meta) = std::fs::metadata(projects_dir.join(&name)) else {
            continue;
        };
        if meta.is_dir() {
            dated.push((name, mtime_ms(&meta).unwrap_or(0)));
        }
    }
    dated.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let folders = dated.into_iter().map(|d| d.0).chain(undated);
    let mut transcripts = vec![];
    'folders: for folder in folders {
        if ops == 0 {
            truncated = true;
            break;
        }
        let dir = projects_dir.join(&folder);
        for entry in read_dir(&dir, &mut ops, &mut truncated) {
            if !entry.ends_with(".jsonl") {
                continue;
            }
            if ops == 0 {
                truncated = true;
                break 'folders;
            }
            ops -= 1;
            let path = dir.join(&entry);
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            let Some(mtime_ms) = mtime_ms(&meta).filter(|_| meta.is_file()) else {
                continue;
            };
            transcripts.push(Transcript {
                source: ProviderKind::ClaudeCode,
                path,
                mtime_ms,
                size: meta.len(),
                project_root: None,
            });
        }
    }
    (transcripts, truncated)
}

struct MetadataBudget {
    bytes: u64,
    operations: u64,
    records: u64,
    truncated: bool,
}

/// What a record says of its transcript's folder.
enum RecordCwd {
    Is(String),
    Silent,
    /// The transcript is no session of its own (a Codex subagent's).
    NotASession,
}

/// A record's folder: its own `cwd`, else the one in its payload.
fn record_cwd(line: &[u8], source: Source) -> RecordCwd {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(line) else {
        return RecordCwd::Silent;
    };
    if source == ProviderKind::Codex && crate::agent_sessions_codex::is_subagent(&value) {
        return RecordCwd::NotASession;
    }
    cwd_of(&value).map_or(RecordCwd::Silent, RecordCwd::Is)
}

fn cwd_of(value: &serde_json::Value) -> Option<String> {
    let object = value.as_object()?;
    let pick = |v: Option<&serde_json::Value>| {
        v.and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
    };
    pick(object.get("cwd")).or_else(|| pick(object.get("payload")?.as_object()?.get("cwd")))
}

/// The folder a transcript ran in: the `cwd` of its first record that names one. Reads only
/// the start of the file, and stops when a budget runs out.
fn read_cwd(transcript: &Transcript, budget: &mut MetadataBudget) -> Option<String> {
    if transcript.size == 0 {
        return None;
    }
    if budget.bytes == 0 || budget.operations < 2 || budget.records == 0 {
        budget.truncated = true;
        return None;
    }
    budget.operations -= 1;
    let mut file = crate::agent_sessions_codex::open(&transcript.path)?;
    // How long a compressed one is shows only at its end.
    let packed = transcript.path.extension().is_some_and(|e| e == "zst");
    let size = if packed { u64::MAX } else { transcript.size };
    let max = MAX_TRANSCRIPT_SCAN_BYTES.min(size);
    let mut line: Vec<u8> = vec![];
    let (mut read, mut records) = (0_u64, 0_u64);
    let mut reserve = |budget: &mut MetadataBudget| {
        if records == MAX_METADATA_RECORDS_PER_TRANSCRIPT || budget.records == 0 {
            budget.truncated = true;
            return false;
        }
        records += 1;
        budget.records -= 1;
        true
    };
    while read < max {
        if budget.bytes == 0 || budget.operations == 0 {
            budget.truncated = true;
            return None;
        }
        let size = (METADATA_READ_BYTES as u64)
            .min(max - read)
            .min(budget.bytes);
        budget.operations -= 1;
        budget.bytes -= size;
        let mut chunk = vec![0_u8; size as usize];
        let n = file.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        read += n as u64;
        for part in chunk[..n].split_inclusive(|b| *b == b'\n') {
            line.extend_from_slice(part.strip_suffix(b"\n").unwrap_or(part));
            if !part.ends_with(b"\n") {
                continue;
            }
            if !reserve(budget) {
                return None;
            }
            match record_cwd(&line, transcript.source) {
                RecordCwd::Is(cwd) => return Some(cwd),
                RecordCwd::NotASession => return None,
                RecordCwd::Silent => {}
            }
            line.clear();
        }
    }
    if read < size && read >= max {
        budget.truncated = true;
        return None;
    }
    if line.is_empty() || !reserve(budget) {
        return None;
    }
    match record_cwd(&line, transcript.source) {
        RecordCwd::Is(cwd) => Some(cwd),
        _ => None,
    }
}

/// Newest first. At the same time the later name wins: Codex's names sort by when they started,
/// and a rewound rollout's after its original's.
pub(crate) fn newest_first(a: &Transcript, b: &Transcript) -> std::cmp::Ordering {
    b.mtime_ms
        .cmp(&a.mtime_ms)
        .then_with(|| b.path.cmp(&a.path))
}

/// Every transcript, grouped by agent and the folder it ran in, newest folder first.
pub(crate) fn collect(env: &ScanEnv) -> Collected {
    let claude = collect_source(env, discover(&env.projects_dir));
    let Some(home) = &env.codex_home else {
        return claude;
    };
    let codex = collect_source(env, crate::agent_sessions_codex::discover(home));
    Collected {
        candidates: claude
            .candidates
            .into_iter()
            .chain(codex.candidates)
            .collect(),
        truncated: claude.truncated || codex.truncated,
    }
}

fn collect_source(env: &ScanEnv, (mut found, mut truncated): (Vec<Transcript>, bool)) -> Collected {
    found.sort_by(newest_first);
    if found.len() > MAX_TRANSCRIPTS_PER_SOURCE {
        truncated = true;
        found.truncate(MAX_TRANSCRIPTS_PER_SOURCE);
    }
    let mut budget = MetadataBudget {
        bytes: MAX_METADATA_BYTES,
        operations: MAX_METADATA_OPERATIONS,
        records: MAX_METADATA_RECORDS,
        truncated: false,
    };
    let mut order: Vec<RawCandidate> = vec![];
    let mut index: HashMap<String, usize> = HashMap::new();
    for transcript in found {
        let Some(cwd) = read_cwd(&transcript, &mut budget) else {
            continue;
        };
        let cwd = env.session_cwd(&transcript, cwd);
        match index.get(&cwd) {
            Some(&i) => {
                let entry = &mut order[i];
                entry.last_active_ms = entry.last_active_ms.max(transcript.mtime_ms);
                entry.transcripts.push(transcript);
            }
            None => {
                index.insert(cwd.clone(), order.len());
                order.push(RawCandidate {
                    cwd,
                    source: transcript.source,
                    last_active_ms: transcript.mtime_ms,
                    transcripts: vec![transcript],
                });
            }
        }
    }
    Collected {
        candidates: order,
        truncated: truncated || budget.truncated,
    }
}

/// A transcript's folder as an absolute path, or `None` when it names none.
pub(crate) fn candidate_directory(env: &ScanEnv, cwd: &str) -> Option<PathBuf> {
    resolve_path(&expand_home(cwd.trim(), &env.home))
}

pub(crate) fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap_or_default()
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

/// T3's `scan`, over a list of the projects Ochre already has (id, root).
pub(crate) fn scan_with(env: &ScanEnv, existing: &[(ProjectId, String)]) -> AgentSessionScan {
    struct Merged {
        path: PathBuf,
        sources: Vec<Source>,
        thread_count: usize,
        last_active_ms: i64,
        git: Option<AgentSessionGit>,
    }
    let collected = collect(env);
    let mut resolved: HashMap<PathBuf, Option<DirectoryProject>> = HashMap::new();
    let mut order: Vec<(String, Merged)> = vec![];
    for candidate in &collected.candidates {
        let Some(directory) = candidate_directory(env, &candidate.cwd) else {
            continue;
        };
        let project = resolved
            .entry(directory.clone())
            .or_insert_with(|| resolve_directory_project(env, &directory))
            .clone();
        let Some(project) = project else { continue };
        match order.iter_mut().find(|(key, _)| *key == project.key) {
            None => order.push((
                project.key.clone(),
                Merged {
                    path: project.path,
                    sources: vec![candidate.source],
                    thread_count: candidate.sessions(),
                    last_active_ms: candidate.last_active_ms,
                    git: project.git,
                },
            )),
            Some((_, merged)) => {
                if !merged.sources.contains(&candidate.source) {
                    merged.sources.push(candidate.source);
                }
                merged.thread_count += candidate.sessions();
                merged.last_active_ms = merged.last_active_ms.max(candidate.last_active_ms);
            }
        }
    }
    // Persisted roots resolve too: transcripts may use another link to the same folder.
    let mut by_root: HashMap<String, (ProjectId, String)> = HashMap::new();
    for (id, root) in existing {
        let resolved = resolve_path(&expand_home(root, &env.home)).unwrap_or(PathBuf::from(root));
        by_root.insert(
            comparable(&path_string(&resolved)),
            (id.clone(), root.clone()),
        );
        by_root.insert(directory_identity(&resolved), (id.clone(), root.clone()));
    }
    let mut candidates: Vec<AgentSessionCandidate> = order
        .into_iter()
        .map(|(key, merged)| {
            let own = path_string(&merged.path);
            let known = by_root.get(&comparable(&own)).or_else(|| by_root.get(&key));
            let path = known.map_or(own, |(_, root)| root.clone());
            AgentSessionCandidate {
                title: Path::new(&path)
                    .file_name()
                    .map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned()),
                project_id: known.map(|(id, _)| id.clone()),
                already_imported: known.is_some(),
                path,
                sources: merged.sources,
                thread_count: merged.thread_count,
                last_active_at: Some(iso(merged.last_active_ms)),
                git: merged.git,
            }
        })
        .collect();
    candidates.sort_by(|a, b| match (&a.last_active_at, &b.last_active_at) {
        (x, y) if x == y => a.path.cmp(&b.path),
        (None, _) => std::cmp::Ordering::Greater,
        (_, None) => std::cmp::Ordering::Less,
        (Some(x), Some(y)) => y.cmp(x),
    });
    AgentSessionScan {
        candidates,
        scanned_at: iso(env.now_ms),
        truncated: collected.truncated,
    }
}

impl Ochre {
    pub(crate) fn scan_env(&self) -> ScanEnv {
        let env = self.settings().provider(ProviderKind::ClaudeCode).env;
        let projects_dir = crate::usage::roots(&env)
            .into_iter()
            .find(|r| r.provider == crate::usage::Provider::Claude)
            .map(|r| r.dir)
            .unwrap_or_default();
        let home = crate::paths::user_home()
            .map(PathBuf::from)
            .unwrap_or_default();
        let owned = owned_folders(
            &self.config().home,
            self.settings()
                .worktrees_dir
                .unwrap_or_else(|| self.config().home.join("worktrees")),
        );
        let codex = self.settings().provider(ProviderKind::Codex);
        let codex_home = codex
            .enabled
            .then(|| expand_home(&path_string(&crate::usage::codex_home(&codex.env)), &home));
        ScanEnv {
            projects_dir,
            codex_home,
            home,
            tmp: std::env::temp_dir(),
            owned_dirs: owned
                .into_iter()
                .map(|d| resolve_path(&d).unwrap_or(d))
                .collect(),
            now_ms: crate::provider::now_ms(),
        }
    }

    /// T3's `agentSessions.scan`: the folders the user worked in with Claude Code or Codex, newest
    /// first, each with how many sessions it has and whether Ochre has it as a project.
    /// Reads only the start of each transcript; never writes.
    pub async fn agent_sessions_scan(&self) -> Result<AgentSessionScan, OchreError> {
        let env = self.scan_env();
        let existing: Vec<(ProjectId, String)> = self.read(|s| {
            s.projects
                .values()
                .map(|p| (p.id.clone(), p.root.clone()))
                .collect()
        });
        tokio::task::spawn_blocking(move || scan_with(&env, &existing))
            .await
            .map_err(|e| std::io::Error::other(e.to_string()).into())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use serde_json::json;
    use std::time::{Duration, SystemTime};

    pub(crate) struct Fixture {
        pub dir: tempfile::TempDir,
        pub env: ScanEnv,
    }

    pub(crate) fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for sub in ["claude/projects", "home", "tmp", "work", "data"] {
            std::fs::create_dir_all(root.join(sub)).unwrap();
        }
        let env = ScanEnv {
            projects_dir: root.join("claude/projects"),
            codex_home: None,
            home: root.join("home"),
            tmp: root.join("tmp"),
            owned_dirs: vec![root.join("data"), root.join("data/worktrees")],
            now_ms: 1_800_000_000_000,
        };
        Fixture { dir, env }
    }

    impl Fixture {
        pub fn root(&self) -> PathBuf {
            std::fs::canonicalize(self.dir.path()).unwrap()
        }

        pub fn codex(&self) -> PathBuf {
            self.root().join("codex")
        }

        /// A folder with a `.git` directory holding the given config.
        pub fn repo(&self, name: &str, config: &str) -> PathBuf {
            let repo = self.root().join("work").join(name);
            std::fs::create_dir_all(repo.join(".git")).unwrap();
            std::fs::write(
                repo.join(".git/config"),
                format!(
                    "[core]
	repositoryformatversion = 0
{config}"
                ),
            )
            .unwrap();
            repo
        }

        /// A linked worktree of `main`, the way `git worktree add` lays it out.
        pub fn linked_worktree(&self, main: &Path, name: &str) -> PathBuf {
            let wt = self.root().join("work").join(name);
            std::fs::create_dir_all(&wt).unwrap();
            let admin = main.join(".git/worktrees").join(name);
            std::fs::create_dir_all(&admin).unwrap();
            std::fs::write(admin.join("commondir"), "../..\n").unwrap();
            std::fs::write(admin.join("HEAD"), "ref: refs/heads/feature\n").unwrap();
            std::fs::write(wt.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
            wt
        }

        /// A transcript of a session that ran in `cwd`, last written `age_days` before the
        /// fixture's now; `lines` follow its first record.
        pub fn transcript(
            &self,
            folder: &str,
            session: &str,
            cwd: &Path,
            age_days: f64,
            lines: &[serde_json::Value],
        ) -> PathBuf {
            let dir = self.env.projects_dir.join(folder);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(format!("{session}.jsonl"));
            let first = json!({
                "type": "user", "cwd": cwd.to_string_lossy(), "sessionId": session,
                "timestamp": "2026-01-01T00:00:00.000Z",
                "message": { "role": "user", "content": "hello" }
            });
            let mut text = format!("{first}\n");
            for line in lines {
                text.push_str(&format!("{line}\n"));
            }
            std::fs::write(&path, text).unwrap();
            self.age(&path, age_days);
            path
        }

        /// Sets a file's last write to `age_days` before the fixture's now.
        pub fn age(&self, path: &Path, age_days: f64) {
            let mtime = SystemTime::UNIX_EPOCH + Duration::from_millis(self.env.now_ms as u64)
                - Duration::from_secs_f64(age_days * 86_400.0);
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(mtime)
                .unwrap();
        }

        pub fn scan(&self) -> AgentSessionScan {
            scan_with(&self.env, &[])
        }
    }

    #[test]
    fn one_candidate_per_folder_newest_first() {
        let f = fixture();
        let app = f.repo("app", "");
        let lib = f.repo("lib", "");
        f.transcript("a", "s1", &app, 3.0, &[]);
        f.transcript("b", "s2", &app, 1.0, &[]);
        f.transcript("c", "s3", &lib, 2.0, &[]);
        let scan = f.scan();
        assert!(!scan.truncated);
        let names: Vec<_> = scan.candidates.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(names, ["app", "lib"]);
        let app = &scan.candidates[0];
        assert_eq!(app.thread_count, 2);
        assert_eq!(app.sources, [ProviderKind::ClaudeCode]);
        assert!(!app.already_imported && app.project_id.is_none());
        assert_eq!(scan.candidates[1].thread_count, 1);
        assert!(app.last_active_at > scan.candidates[1].last_active_at);
        assert_eq!(scan.scanned_at, iso(f.env.now_ms));
    }

    #[test]
    fn the_first_cwd_in_a_transcript_names_its_folder() {
        let f = fixture();
        let app = f.repo("app", "");
        let path = f.transcript("a", "s1", &app, 1.0, &[]);
        let body = std::fs::read_to_string(&path).unwrap();
        let before = json!({ "type": "file-history-snapshot", "snapshot": {} });
        std::fs::write(&path, format!("{before}\nnot json\n\n{body}")).unwrap();
        std::fs::write(f.env.projects_dir.join("a/empty.jsonl"), "").unwrap();
        std::fs::write(
            f.env.projects_dir.join("a/none.jsonl"),
            "{\"type\":\"summary\"}\n",
        )
        .unwrap();
        let scan = f.scan();
        assert_eq!(scan.candidates.len(), 1);
        assert_eq!(scan.candidates[0].thread_count, 1);
    }

    #[test]
    fn linked_worktrees_count_toward_their_main_checkout() {
        let f = fixture();
        let main = f.repo("app", "");
        let wt = f.linked_worktree(&main, "app-feature");
        f.transcript("a", "s1", &main, 5.0, &[]);
        f.transcript("b", "s2", &wt, 1.0, &[]);
        let scan = f.scan();
        assert_eq!(scan.candidates.len(), 1);
        let c = &scan.candidates[0];
        assert_eq!(c.path, path_string(&main));
        assert_eq!(c.thread_count, 2);
        assert_eq!(
            c.last_active_at.as_deref(),
            Some(iso(f.env.now_ms - 86_400_000).as_str())
        );
    }

    #[test]
    fn a_worktree_whose_checkout_is_gone_is_left_out() {
        let f = fixture();
        let main = f.repo("app", "");
        let wt = f.linked_worktree(&main, "app-feature");
        std::fs::remove_dir_all(&main).unwrap();
        f.transcript("b", "s2", &wt, 1.0, &[]);
        assert!(f.scan().candidates.is_empty());
    }

    #[test]
    fn git_info_groups_every_spelling_of_a_remote() {
        let f = fixture();
        let a = f.repo(
            "a",
            "[remote \"origin\"]\n\turl = git@github.com:Acme/App.git\n",
        );
        let b = f.repo(
            "b",
            "[remote \"origin\"]\n\turl = https://github.com/acme/app\n",
        );
        let none = f.repo("c", "[core]\n");
        let plain = f.root().join("work/plain");
        std::fs::create_dir_all(&plain).unwrap();
        f.transcript("a", "s1", &a, 1.0, &[]);
        f.transcript("b", "s2", &b, 2.0, &[]);
        f.transcript("c", "s3", &none, 3.0, &[]);
        f.transcript("d", "s4", &plain, 4.0, &[]);
        let scan = f.scan();
        let git = |title: &str| {
            scan.candidates
                .iter()
                .find(|c| c.title == title)
                .unwrap()
                .git
                .clone()
        };
        let ga = git("a").unwrap();
        assert_eq!(ga.remote_key.as_deref(), Some("github.com/acme/app"));
        assert_eq!(ga.repository.as_deref(), Some("Acme/App"));
        assert_eq!(git("b").unwrap().remote_key, ga.remote_key);
        assert_eq!(
            git("c"),
            Some(AgentSessionGit {
                remote_key: None,
                repository: None
            })
        );
        assert_eq!(git("plain"), None);
    }

    #[test]
    fn existing_projects_are_marked_and_keep_their_own_spelling() {
        let f = fixture();
        let app = f.repo("app", "");
        f.transcript("a", "s1", &app, 1.0, &[]);
        let id = ProjectId::new();
        let root = format!("{}/", path_string(&app));
        let scan = scan_with(&f.env, &[(id.clone(), root.clone())]);
        let c = &scan.candidates[0];
        assert!(c.already_imported);
        assert_eq!(c.project_id.as_ref(), Some(&id));
        assert_eq!(c.path, root);
    }

    #[test]
    fn scratch_owned_and_missing_folders_are_not_projects() {
        let f = fixture();
        let missing = f.root().join("work/gone");
        let owned = f.root().join("data/worktrees/x");
        std::fs::create_dir_all(&owned).unwrap();
        let tmp_child = f.env.tmp.join("scratch");
        std::fs::create_dir_all(&tmp_child).unwrap();
        let downloads = f.env.home.join("Downloads/thing");
        std::fs::create_dir_all(&downloads).unwrap();
        f.transcript("a", "s1", &f.env.home, 1.0, &[]);
        f.transcript("b", "s2", &f.env.tmp, 1.0, &[]);
        f.transcript("c", "s3", &missing, 1.0, &[]);
        f.transcript("d", "s4", &owned, 1.0, &[]);
        f.transcript("e", "s5", &downloads, 1.0, &[]);
        f.transcript("f", "s6", Path::new("relative/dir"), 1.0, &[]);
        f.transcript("g", "s7", &tmp_child, 1.0, &[]);
        let scan = f.scan();
        let titles: Vec<_> = scan.candidates.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["scratch"], "only a folder inside tmp is a project");
    }

    #[test]
    fn ochres_own_scratch_folders_are_not_projects() {
        let mut f = fixture();
        let data = f.root().join("data");
        f.env.owned_dirs = owned_folders(&data, data.join("elsewhere"));
        let own = f.root().join("data/scratch/2026-12-03-fix-it-abcd1234");
        std::fs::create_dir_all(&own).unwrap();
        let other = f.root().join("work/app");
        std::fs::create_dir_all(&other).unwrap();
        f.transcript("a", "s1", &own, 1.0, &[]);
        f.transcript("b", "s2", &other, 1.0, &[]);
        let titles: Vec<_> = f
            .scan()
            .candidates
            .iter()
            .map(|c| c.title.clone())
            .collect();
        assert_eq!(titles, ["app"]);
    }

    #[test]
    fn more_than_the_transcript_limit_is_cut_and_flagged() {
        let f = fixture();
        let app = f.repo("app", "");
        let dir = f.env.projects_dir.join("a");
        std::fs::create_dir_all(&dir).unwrap();
        let line = format!("{}\n", json!({ "cwd": app.to_string_lossy() }));
        for i in 0..=MAX_TRANSCRIPTS_PER_SOURCE {
            std::fs::write(dir.join(format!("{i:05}.jsonl")), &line).unwrap();
        }
        let scan = f.scan();
        assert!(scan.truncated);
        assert_eq!(scan.candidates[0].thread_count, MAX_TRANSCRIPTS_PER_SOURCE);
    }

    #[test]
    fn a_spent_read_budget_flags_the_scan() {
        let f = fixture();
        let app = f.repo("app", "");
        f.transcript("a", "s1", &app, 1.0, &[]);
        let mut budget = MetadataBudget {
            bytes: 0,
            operations: MAX_METADATA_OPERATIONS,
            records: MAX_METADATA_RECORDS,
            truncated: false,
        };
        let (found, _) = discover(&f.env.projects_dir);
        assert_eq!(read_cwd(&found[0], &mut budget), None);
        assert!(budget.truncated);
    }
}
