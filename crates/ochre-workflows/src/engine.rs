//! The engine: definitions, the replay driver, run states, questions, signals, pools, retries
//! and cleanup. Everything is synchronous; the app calls [`Engine::tick`] a few times a second
//! and the engine starts the threads that drive runs.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde_json::{Value, json};

use crate::db::{Db, Entry, EntryPatch, Millis, Run, Signal};
use crate::js::{self, DefMeta, DriveInput, Host};
use crate::platform::{AgentStart, AgentStatus, Platform, StartError};
use crate::schedule;
pub use ochre_wire::workflows::{
    DefinitionFile, DefinitionInfo, Progress, Question, RunFilter, RunView, StepView,
};

/// T3's `Workflows.off` message, with Ochre's names.
pub const OFF_MESSAGE: &str = "Workflows are off. Turn them on in Settings → Labs → Workflows, or without a desktop, set \"workflowsEnabled\": true in settings.json in Ochre's home folder.";

const MAX_DRIVES: usize = 6;
/// T3 sweeps for paused runs every 15 s, so a shorter `resumeAfter` rests that long.
const MIN_RESUME_MS: u64 = 15_000;
const DAY_MS: i64 = 24 * 3_600_000;
/// How far a host's clock may be behind this one.
const CLOCK_SLACK_MS: i64 = 5 * 60_000;
const POLL_FORGE_MS: Millis = 60_000;
const SIGNAL_TTL_MS: Millis = 7 * 24 * 3_600_000;
const NO_CHECKS_AFTER_MS: Millis = 2 * 60_000;
pub const CORRECTIONS: i64 = 2;
const HOOK_BODY_MAX: usize = 1 << 20;
const HOOK_RUNS_PER_MINUTE: usize = 60;
const MAX_STORE_KEY: usize = 512;

fn s(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Default)]
struct FileDefs {
    source: String,
    stamp: Stamp,
    metas: Vec<DefMeta>,
}

/// A file's version by its time and size; `None` when it cannot be read.
type FileStamp = Option<(i64, u64)>;

/// What a definitions file was loaded from: itself and the local files it imported.
#[derive(Default)]
struct Stamp {
    file: FileStamp,
    imports: Vec<(PathBuf, FileStamp)>,
}

#[derive(Default)]
struct Defs {
    files: BTreeMap<String, FileDefs>,
    errors: BTreeMap<String, String>,
    /// The version of a file that failed to load, so it is not tried again until it changes.
    error_stamps: BTreeMap<String, Stamp>,
}

impl Defs {
    fn find(&self, name: &str, version: u32) -> Option<(&str, &DefMeta)> {
        self.files.iter().find_map(|(file, f)| {
            f.metas
                .iter()
                .find(|m| m.name == name && m.version == version)
                .map(|m| (file.as_str(), m))
        })
    }

    fn latest(&self, name: &str) -> Option<(&str, &DefMeta)> {
        self.files
            .iter()
            .flat_map(|(file, f)| f.metas.iter().map(move |m| (file.as_str(), m)))
            .filter(|(_, m)| m.name == name)
            .max_by_key(|(_, m)| m.version)
    }

    fn all(&self) -> Vec<(&str, &DefMeta)> {
        self.files
            .iter()
            .flat_map(|(file, f)| f.metas.iter().map(move |m| (file.as_str(), m)))
            .collect()
    }
}

/// How a run is asked to start.
#[derive(Clone, Debug, Default)]
pub struct StartSpec {
    pub workflow: String,
    pub version: Option<u32>,
    pub payload: Value,
    pub key: Option<String>,
    pub subject: Option<Value>,
    pub trigger: Option<String>,
    pub parent: Option<(String, String)>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Started {
    pub run_id: String,
    pub version: u32,
    /// The key already named a run, which is returned instead.
    pub existed: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Hook {
    pub workflow: String,
    pub name: String,
    pub path: String,
}

/// A webhook request as the server saw it.
#[derive(Clone, Debug, Default)]
pub struct HookRequest {
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub query: String,
    pub body: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct HookAnswer {
    pub status: u16,
    pub body: Value,
    pub outcome: &'static str,
}

pub struct Core {
    pub(crate) db: Db,
    pub(crate) platform: Arc<dyn Platform>,
    root: PathBuf,
    defs: Mutex<Defs>,
    enabled: AtomicBool,
    skipped_kept: AtomicUsize,
    driving: Mutex<HashMap<String, Arc<AtomicBool>>>,
    ticking: Mutex<()>,
    forge_polled: Mutex<HashMap<String, Millis>>,
    hook_runs: Mutex<VecDeque<Millis>>,
    this: Mutex<Option<std::sync::Weak<Core>>>,
    /// The run inside a `store.transaction`; other runs' store calls wait until it ends.
    kv_owner: Mutex<Option<String>>,
    kv_free: std::sync::Condvar,
}

#[derive(Clone)]
pub struct Engine {
    pub(crate) core: Arc<Core>,
}

/// An [`Engine`] for whoever its `Platform` belongs to: holding the engine itself there would
/// keep both, and their databases, open for ever.
#[derive(Clone)]
pub struct WeakEngine(std::sync::Weak<Core>);

impl WeakEngine {
    pub fn upgrade(&self) -> Option<Engine> {
        self.0.upgrade().map(|core| Engine { core })
    }
}

impl Engine {
    pub fn downgrade(&self) -> WeakEngine {
        WeakEngine(Arc::downgrade(&self.core))
    }
}

fn valid_file_name(name: &str) -> bool {
    !name.starts_with('.')
        && name.ends_with(".ts")
        && name.len() > 3
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn new_id(prefix: &str) -> String {
    let mut bytes = [0u8; 8];
    let _ = getrandom::fill(&mut bytes);
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{prefix}_{hex}")
}

fn new_secret() -> String {
    use base64::Engine as _;
    let mut bytes = [0u8; 32];
    let _ = getrandom::fill(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

impl Engine {
    pub fn open(db_path: &Path, root: &Path, platform: Arc<dyn Platform>) -> Result<Self, String> {
        Self::with_db(Db::open(db_path).map_err(s)?, root, platform)
    }

    pub fn in_memory(root: &Path, platform: Arc<dyn Platform>) -> Result<Self, String> {
        Self::with_db(Db::memory().map_err(s)?, root, platform)
    }

    fn with_db(db: Db, root: &Path, platform: Arc<dyn Platform>) -> Result<Self, String> {
        std::fs::create_dir_all(root).map_err(s)?;
        let core = Arc::new(Core {
            db,
            platform,
            root: root.to_path_buf(),
            defs: Mutex::new(Defs::default()),
            enabled: AtomicBool::new(false),
            skipped_kept: AtomicUsize::new(500),
            driving: Mutex::new(HashMap::new()),
            ticking: Mutex::new(()),
            kv_owner: Mutex::new(None),
            kv_free: std::sync::Condvar::new(),
            forge_polled: Mutex::new(HashMap::new()),
            hook_runs: Mutex::new(VecDeque::new()),
            this: Mutex::new(None),
        });
        *core.this.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::downgrade(&core));
        // Runs that were mid-drive when the app stopped replay to where they were.
        if let Ok(runs) = core
            .db
            .runs_where("queued = 0 AND status IN ('running','waiting')", &[])
        {
            for r in runs {
                core.wake(&r.id);
            }
        }
        Ok(Self { core })
    }

    pub fn root(&self) -> &Path {
        &self.core.root
    }

    pub fn set_enabled(&self, on: bool) {
        self.core.enabled.store(on, Ordering::SeqCst);
        self.core.platform.changed();
    }

    pub fn enabled(&self) -> bool {
        self.core.enabled.load(Ordering::SeqCst)
    }

    pub fn set_skipped_kept(&self, n: usize) {
        self.core.skipped_kept.store(n, Ordering::SeqCst);
    }

    fn on(&self) -> Result<(), String> {
        if self.enabled() {
            Ok(())
        } else {
            Err(OFF_MESSAGE.to_owned())
        }
    }

    // ---- the loop ------------------------------------------------------------------------------

    /// One pass: reload changed files, fire what is due, move waits along, start drives.
    pub fn tick(&self) {
        if !self.enabled() {
            return;
        }
        let Ok(_guard) = self.core.ticking.try_lock() else {
            return;
        };
        let c = &self.core;
        c.reload_defs();
        c.fire_triggers();
        c.resolve_due();
        c.poll_agents();
        c.poll_pull_requests();
        c.resume_due();
        c.pump();
    }

    /// Starts drives for runs that have something new, without waiting for the next tick.
    pub fn pump(&self) {
        if self.enabled() {
            self.core.pump();
        }
    }

    /// Waits until no run is being driven and none has anything to do. For tests.
    pub fn settle(&self) {
        for _ in 0..4000 {
            self.core.pump();
            let busy = !self
                .core
                .driving
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty();
            let pending = self
                .core
                .db
                .runs_where(
                    "needs_drive = 1 AND queued = 0 AND status NOT IN ('completed','stopped','skipped','cancelled','paused')",
                    &[],
                )
                .map(|r| !r.is_empty())
                .unwrap_or(false);
            let ending = self
                .core
                .db
                .runs_where("end_state = 'pending'", &[])
                .map(|r| {
                    r.iter()
                        .any(|r| r.end_at.is_none_or(|t| t <= self.core.now()))
                })
                .unwrap_or(false);
            if !busy && !pending && !ending {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    // ---- definitions ---------------------------------------------------------------------------

    /// Loads or reloads the definitions folder now.
    pub fn reload(&self) {
        self.core.reload_defs();
    }

    /// Files that were not loaded and why.
    pub fn load_errors(&self) -> Vec<(String, String)> {
        let defs = self.core.defs.lock().unwrap_or_else(|e| e.into_inner());
        defs.errors
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    pub fn definition_files(&self) -> Vec<DefinitionFile> {
        let defs = self.core.defs.lock().unwrap_or_else(|e| e.into_inner());
        let mut names: Vec<String> = std::fs::read_dir(&self.core.root)
            .map(|d| {
                d.filter_map(Result::ok)
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|n| valid_file_name(n))
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
            .into_iter()
            .map(|file| {
                let source =
                    std::fs::read_to_string(self.core.root.join(&file)).unwrap_or_default();
                let workflows = defs
                    .files
                    .get(&file)
                    .map(|f| {
                        f.metas
                            .iter()
                            .map(|m| DefinitionInfo {
                                name: m.name.clone(),
                                version: m.version,
                                triggers: m.triggers.clone(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                DefinitionFile {
                    error: defs.errors.get(&file).cloned(),
                    file,
                    source,
                    workflows,
                }
            })
            .collect()
    }

    /// Checks a file's source the way loading does, without saving it.
    pub fn validate_definition(
        &self,
        file: &str,
        source: &str,
    ) -> Result<Vec<DefinitionInfo>, String> {
        if !valid_file_name(file) {
            return Err(format!(
                "\"{file}\" is not a workflow file name. Use letters, digits, \"-\", \"_\" and \".\", ending in .ts."
            ));
        }
        let metas = js::definitions(&self.core.root, &self.core.root.join(file), source).0?;
        self.core.check_changes(file, &metas)?;
        Ok(metas
            .into_iter()
            .map(|m| DefinitionInfo {
                name: m.name,
                version: m.version,
                triggers: m.triggers,
            })
            .collect())
    }

    pub fn save_definition(&self, file: &str, source: &str) -> Result<(), String> {
        self.validate_definition(file, source)?;
        std::fs::write(self.core.root.join(file), source).map_err(s)?;
        self.core.reload_defs();
        Ok(())
    }

    pub fn delete_definition(&self, file: &str) -> Result<(), String> {
        if !valid_file_name(file) {
            return Err(format!("\"{file}\" is not a workflow file name."));
        }
        self.core.check_changes(file, &[])?;
        std::fs::remove_file(self.core.root.join(file)).map_err(s)?;
        self.core.reload_defs();
        Ok(())
    }

    // ---- runs ----------------------------------------------------------------------------------

    pub fn start(&self, spec: StartSpec) -> Result<Started, String> {
        self.on()?;
        let started = self.core.start_run(spec, true)?;
        self.core.pump();
        Ok(started)
    }

    pub fn run(&self, id: &str) -> Result<RunView, String> {
        self.core.run_view(id)
    }

    /// The runs that have not ended, and whether each has a step or its cleanup running now.
    /// The others sleep, wait for an answer or are paused, and carry on after a restart.
    pub fn unfinished(&self) -> Vec<(Run, bool)> {
        let runs = self
            .core
            .db
            .runs_where(
                "status NOT IN ('completed','stopped','skipped','cancelled') OR end_state = 'pending'",
                &[],
            )
            .unwrap_or_default();
        let step_runs = |run: &Run| {
            self.core
                .db
                .entries(&run.id)
                .is_ok_and(|entries| entries.iter().any(|e| e.status == "running"))
        };
        runs.into_iter()
            .map(|run| {
                let busy = run.status == "running"
                    || run.end_state.as_deref() == Some("pending")
                    || step_runs(&run);
                (run, busy)
            })
            .collect()
    }

    /// Whether something starts or goes on by itself later: a trigger, a run that waits for a time
    /// or a pull request.
    pub fn waits_for_later(&self) -> bool {
        let core = &self.core;
        let triggers = {
            let defs = core.defs.lock().unwrap_or_else(|e| e.into_inner());
            defs.all().iter().any(|(_, meta)| !meta.triggers.is_empty())
        };
        let resumes = || {
            let paused = "status = 'paused' AND held = 0 AND resume_at IS NOT NULL";
            core.db.runs_where(paused, &[]).is_ok_and(|r| !r.is_empty())
        };
        let waits = || {
            let open = "status = 'open' AND kind IN ('sleep','wait','ask')";
            let entries = core.db.entries_where(open, &[]).unwrap_or_default();
            entries.iter().any(|e| {
                (e.resume_at.is_some()
                    || e.timeout_at.is_some()
                    || e.spec["watch"]["kind"] == "pullRequest")
                    && matches!(core.db.run(&e.run_id), Ok(Some(run)) if !run.is_ended())
            })
        };
        triggers || resumes() || waits()
    }

    pub fn list(&self, filter: &RunFilter) -> Result<Vec<Run>, String> {
        self.core.list_runs(filter)
    }

    pub fn resume(&self, id: &str) -> Result<(), String> {
        self.on()?;
        self.core.resume_run(id, false)?;
        self.core.pump();
        Ok(())
    }

    pub fn cancel(&self, id: &str, reason: &str, by: &str) -> Result<(), String> {
        self.on()?;
        self.core.cancel_run(id, reason, by)?;
        self.core.pump();
        Ok(())
    }

    pub fn questions(&self, kind: Option<&str>) -> Result<Vec<Question>, String> {
        self.core.questions(kind)
    }

    /// How far each run that has started a step is, by run.
    pub fn progress(&self) -> Result<std::collections::BTreeMap<String, Progress>, String> {
        let rows = self.core.db.progress().map_err(s)?;
        Ok(rows
            .into_iter()
            .map(|(run, done, step, since)| (run, Progress { done, step, since }))
            .collect())
    }

    /// Answers an open question (or sends a value to a `wait`).
    pub fn signal_run(&self, run: &str, wait: &str, value: Value, by: &str) -> Result<(), String> {
        self.on()?;
        self.core.answer(run, wait, value, by)?;
        self.core.pump();
        Ok(())
    }

    pub fn signal_channel(
        &self,
        workflow: Option<&str>,
        channel: &str,
        value: Value,
    ) -> Result<String, String> {
        self.on()?;
        let r = self
            .core
            .signal_channel(workflow, channel, value, None, None)?;
        self.core.pump();
        Ok(r)
    }

    pub fn withdraw(
        &self,
        run: &str,
        wait: &str,
        by: &str,
        reason: Option<&str>,
    ) -> Result<(), String> {
        self.on()?;
        self.core.withdraw(run, wait, by, reason)?;
        self.core.pump();
        Ok(())
    }

    pub fn hooks(&self) -> Vec<Hook> {
        self.core.hooks()
    }

    pub fn webhook(&self, hook: &str, token: &str, request: &HookRequest) -> HookAnswer {
        let a = self.core.webhook(hook, token, request);
        self.core.pump();
        a
    }

    pub fn store_list(&self, prefix: &str) -> Result<Vec<(String, Value)>, String> {
        self.core.db.kv_list(prefix).map_err(s)
    }

    pub fn store_set(&self, key: &str, value: Value) -> Result<(), String> {
        if key.is_empty() || key.len() > MAX_STORE_KEY {
            return Err("A store key is 1 to 512 characters.".into());
        }
        self.core.db.kv_set(key, &value, self.core.now()).map_err(s)
    }

    pub fn store_delete(&self, key: &str) -> Result<(), String> {
        self.core.db.kv_delete(key).map_err(s)
    }

    /// The thread an agent step runs in, for opening it from the run.
    pub fn step_thread(&self, run: &str, step: &str) -> Option<String> {
        self.core
            .db
            .entry(run, step)
            .ok()
            .flatten()
            .and_then(|e| e.thread)
    }

    /// The run and step an agent thread belongs to.
    pub fn thread_owner(&self, thread: &str) -> Option<(String, String)> {
        self.core
            .db
            .entries_where("thread = ?1", &[&thread])
            .ok()?
            .into_iter()
            .find(|e| e.kind == "agent")
            .map(|e| (e.run_id, e.name))
    }

    /// Runs with something for a person: an open question or a paused run.
    pub fn needs_you(&self) -> usize {
        let q = self.core.questions(None).map(|q| q.len()).unwrap_or(0);
        let p = self
            .core
            .db
            .runs_where("status = 'paused' AND parent_run IS NULL", &[])
            .map(|r| r.len())
            .unwrap_or(0);
        q + p
    }
}

impl Core {
    pub(crate) fn now(&self) -> Millis {
        self.platform.now_ms()
    }

    fn arc(&self) -> Option<Arc<Core>> {
        self.this
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
    }

    // ---- definitions ---------------------------------------------------------------------------

    fn stamp(path: &Path) -> FileStamp {
        let m = std::fs::metadata(path).ok()?;
        let t = m
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_millis() as i64;
        Some((t, m.len()))
    }

    /// A file that defines a version twice or drops one with unfinished runs is refused.
    fn check_changes(&self, file: &str, metas: &[DefMeta]) -> Result<(), String> {
        let defs = self.defs.lock().unwrap_or_else(|e| e.into_inner());
        for m in metas {
            if let Some((other, _)) = defs.find(&m.name, m.version)
                && other != file
            {
                return Err(format!(
                    "workflow(\"{}\") version {} is already defined in {other}.",
                    m.name, m.version
                ));
            }
        }
        if let Some(old) = defs.files.get(file) {
            for m in &old.metas {
                if metas
                    .iter()
                    .any(|n| n.name == m.name && n.version == m.version)
                {
                    continue;
                }
                let live = self
                    .db
                    .runs_where(
                        "workflow = ?1 AND version = ?2 AND (status NOT IN ('completed','stopped','skipped','cancelled') OR end_state = 'pending')",
                        &[&m.name, &m.version],
                    )
                    .map_err(s)?;
                if !live.is_empty() {
                    return Err(format!(
                        "This removes version {} of workflow \"{}\", which has {} unfinished run{}. Keep it until they end.",
                        m.version,
                        m.name,
                        live.len(),
                        if live.len() == 1 { "" } else { "s" }
                    ));
                }
            }
        }
        Ok(())
    }

    fn reload_defs(&self) {
        let mut names: Vec<String> = std::fs::read_dir(&self.root)
            .map(|d| {
                d.filter_map(Result::ok)
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                    .filter_map(|e| e.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        let mut changed = false;
        for name in &names {
            if !name.starts_with('.') && name.ends_with(".ts") && !valid_file_name(name) {
                let mut defs = self.defs.lock().unwrap_or_else(|e| e.into_inner());
                let msg = format!(
                    "\"{name}\" was skipped: use letters, digits, \"-\", \"_\" and \".\" in a workflow file name."
                );
                if defs.errors.insert(name.clone(), msg).is_none() {
                    tracing::warn!("A workflow definitions file was not loaded: {name}");
                    changed = true;
                }
            }
        }
        let valid: Vec<&String> = names.iter().filter(|n| valid_file_name(n)).collect();
        // Removed files.
        {
            let mut defs = self.defs.lock().unwrap_or_else(|e| e.into_inner());
            let gone: Vec<String> = defs
                .files
                .keys()
                .chain(defs.error_stamps.keys())
                .filter(|k| !valid.iter().any(|n| n == k))
                .cloned()
                .collect();
            for g in gone {
                defs.files.remove(&g);
                defs.errors.remove(&g);
                defs.error_stamps.remove(&g);
                changed = true;
            }
        }
        for name in valid {
            let path = self.root.join(name);
            let file = Self::stamp(&path);
            if file.is_none() {
                continue;
            }
            let current = |known: &Stamp| {
                known.file == file
                    && known
                        .imports
                        .iter()
                        .all(|(import, was)| Self::stamp(import) == *was)
            };
            let known = {
                let defs = self.defs.lock().unwrap_or_else(|e| e.into_inner());
                // The last try decides: a file that failed keeps its last good version in `files`.
                match defs.error_stamps.get(name) {
                    Some(failed) => current(failed),
                    None => defs.files.get(name).is_some_and(|f| current(&f.stamp)),
                }
            };
            if known {
                continue;
            }
            changed = true;
            let mut imports = Vec::new();
            let outcome = std::fs::read_to_string(&path)
                .map_err(s)
                .and_then(|source| {
                    let (metas, read) = js::definitions(&self.root, &path, &source);
                    imports = read;
                    let metas = metas?;
                    self.check_changes(name, &metas)?;
                    Ok((source, metas))
                });
            let stamp = Stamp {
                file,
                imports: imports
                    .into_iter()
                    .map(|import| {
                        let stamp = Self::stamp(&import);
                        (import, stamp)
                    })
                    .collect(),
            };
            let mut defs = self.defs.lock().unwrap_or_else(|e| e.into_inner());
            match outcome {
                Ok((source, metas)) => {
                    defs.errors.remove(name);
                    defs.error_stamps.remove(name);
                    for m in &metas {
                        for t in &m.triggers {
                            if t["kind"] == "webhook"
                                && let Some(hook) = t["name"].as_str()
                                && self.db.hook_secret(&m.name, hook).ok().flatten().is_none()
                            {
                                let _ = self.db.set_hook_secret(&m.name, hook, &new_secret());
                            }
                        }
                    }
                    defs.files.insert(
                        name.clone(),
                        FileDefs {
                            source,
                            stamp,
                            metas,
                        },
                    );
                }
                Err(e) => {
                    tracing::warn!("A workflow definitions file was not loaded: {name}: {e}");
                    defs.errors.insert(name.clone(), e);
                    defs.error_stamps.insert(name.clone(), stamp);
                }
            }
        }
        if changed {
            self.platform.changed();
        }
    }

    fn def_file(&self, name: &str, version: u32) -> Option<(String, String, DefMeta)> {
        let defs = self.defs.lock().unwrap_or_else(|e| e.into_inner());
        let (file, meta) = defs.find(name, version)?;
        let source = defs.files.get(file)?.source.clone();
        Some((file.to_owned(), source, meta.clone()))
    }

    // ---- starting runs -------------------------------------------------------------------------

    fn start_run(&self, spec: StartSpec, validate: bool) -> Result<Started, String> {
        let now = self.now();
        let find = || {
            let defs = self.defs.lock().unwrap_or_else(|e| e.into_inner());
            let found = match spec.version {
                Some(v) => defs.find(&spec.workflow, v),
                None => defs.latest(&spec.workflow),
            };
            found.map(|(_, m)| (m.version, m.clone()))
        };
        // The folder is read in the background, so a file may be newer than the last look.
        let found = find().or_else(|| {
            self.reload_defs();
            find()
        });
        let (version, meta) = {
            let defs = self.defs.lock().unwrap_or_else(|e| e.into_inner());
            match found {
                Some(found) => found,
                None => {
                    let known: Vec<String> = {
                        let mut v: Vec<String> =
                            defs.all().iter().map(|(_, m)| m.name.clone()).collect();
                        v.sort();
                        v.dedup();
                        v
                    };
                    return Err(format!(
                        "No workflow named \"{}\"{}. Known: {}.",
                        spec.workflow,
                        spec.version
                            .map(|v| format!(" version {v}"))
                            .unwrap_or_default(),
                        if known.is_empty() {
                            "none".to_owned()
                        } else {
                            known.join(", ")
                        }
                    ));
                }
            }
        };
        if let Some(key) = &spec.key
            && let Some(existing) = self.db.run_by_key(&spec.workflow, key).map_err(s)?
        {
            return Ok(Started {
                run_id: existing.id,
                version: existing.version,
                existed: true,
            });
        }
        if validate {
            self.check_payload(&spec.workflow, version, &spec.payload)?;
        }
        let queued = meta
            .concurrency
            .is_some_and(|n| self.active_count(&spec.workflow) >= n as usize);
        let id = new_id("wfr");
        let run = Run {
            id: id.clone(),
            workflow: spec.workflow.clone(),
            version,
            key: spec.key.clone(),
            status: if queued { "waiting" } else { "running" }.into(),
            detail: queued.then(|| format!("queue {}", spec.workflow)),
            title: spec.workflow.clone(),
            tags: Vec::new(),
            subject: spec.subject.clone(),
            payload: spec.payload.clone(),
            parent_run: spec.parent.as_ref().map(|p| p.0.clone()),
            parent_step: spec.parent.as_ref().map(|p| p.1.clone()),
            trigger: spec.trigger.clone(),
            created_at: now,
            ended_at: None,
            end_reason: None,
            result: None,
            error: None,
            held: false,
            resume_attempt: 0,
            resume_at: None,
            needs_drive: !queued,
            end_state: None,
            end_attempts: 0,
            end_at: None,
            updated_at: now,
            queued,
        };
        self.db.insert_run(&run).map_err(s)?;
        self.platform.changed();
        Ok(Started {
            run_id: id,
            version,
            existed: false,
        })
    }

    /// Runs of the workflow that hold a place under its `concurrency`.
    fn active_count(&self, workflow: &str) -> usize {
        self.db
            .runs_where(
                "workflow = ?1 AND queued = 0 AND (status NOT IN ('completed','stopped','skipped','cancelled') OR end_state = 'pending')",
                &[&workflow],
            )
            .map(|r| r.len())
            .unwrap_or(0)
    }

    fn check_payload(&self, workflow: &str, version: u32, payload: &Value) -> Result<(), String> {
        let (file, source, _) = self
            .def_file(workflow, version)
            .ok_or_else(|| format!("No workflow named \"{workflow}\" version {version}."))?;
        let input = DriveInput {
            workflow: workflow.to_owned(),
            version,
            run_id: "check".into(),
            payload: payload.clone(),
            mode: "check",
            end: Value::Null,
        };
        let end = js::drive(
            &self.root,
            &self.root.join(file),
            &source,
            &input,
            Box::new(NoHost),
            Arc::new(AtomicBool::new(false)),
        )?;
        match end.result {
            Some(r) if r["status"] == "failed" => Err(r["reason"]
                .as_str()
                .unwrap_or("The payload does not fit the workflow.")
                .to_owned()),
            _ => Ok(()),
        }
    }

    // ---- driving -------------------------------------------------------------------------------

    fn pump(&self) {
        let Some(me) = self.arc() else { return };
        let busy = me.driving.lock().unwrap_or_else(|e| e.into_inner()).len();
        if busy >= MAX_DRIVES {
            return;
        }
        let Ok(runs) = self.db.runs_where(
            "needs_drive = 1 AND queued = 0 AND status NOT IN ('completed','stopped','skipped','cancelled','paused')",
            &[],
        ) else {
            return;
        };
        let mut ending = self
            .db
            .runs_where("end_state = 'pending'", &[])
            .unwrap_or_default();
        ending.retain(|r| r.end_at.is_none_or(|t| t <= self.now()));
        let mut room = MAX_DRIVES - busy;
        for run in runs.into_iter().rev().chain(ending.into_iter().rev()) {
            if room == 0 {
                break;
            }
            let mut driving = me.driving.lock().unwrap_or_else(|e| e.into_inner());
            if driving.contains_key(&run.id) {
                continue;
            }
            let end_mode = run.is_ended();
            if !end_mode && self.def_file(&run.workflow, run.version).is_none() {
                continue;
            }
            let cancel = Arc::new(AtomicBool::new(false));
            driving.insert(run.id.clone(), cancel.clone());
            drop(driving);
            room -= 1;
            let core = me.clone();
            let id = run.id.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("workflow-{id}"))
                .stack_size(16 << 20)
                .spawn(move || {
                    core.drive_run(&id, end_mode, cancel);
                    core.driving
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&id);
                    core.platform.changed();
                    core.pump();
                });
            if spawned.is_err() {
                me.driving
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&run.id);
            }
        }
    }

    fn drive_run(self: &Arc<Self>, id: &str, end_mode: bool, cancel: Arc<AtomicBool>) {
        let now = self.now();
        let Ok(Some(run)) = self.db.run(id) else {
            return;
        };
        let Some((file, source, meta)) = self.def_file(&run.workflow, run.version) else {
            return;
        };
        if end_mode {
            self.drive_end(&run, &file, &source, cancel);
            return;
        }
        let _ = self.db.set_run(
            id,
            now,
            &[
                ("needs_drive", json!(0)),
                ("status", json!("running")),
                ("detail", Value::Null),
            ],
        );
        self.platform.changed();
        let state = Arc::new(Mutex::new(DriveState::default()));
        let host = DriveHost {
            core: self.clone(),
            run_id: id.to_owned(),
            workflow: run.workflow.clone(),
            state: state.clone(),
        };
        let input = DriveInput {
            workflow: run.workflow.clone(),
            version: run.version,
            run_id: id.to_owned(),
            payload: run.payload.clone(),
            mode: "body",
            end: Value::Null,
        };
        let out = js::drive(
            &self.root,
            &self.root.join(&file),
            &source,
            &input,
            Box::new(host),
            cancel.clone(),
        );
        let pause = state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pause
            .clone();
        let Ok(Some(after)) = self.db.run(id) else {
            return;
        };
        if after.is_ended() {
            return;
        }
        match out {
            Err(message) => self.pause_run(id, &meta, &message, false),
            Ok(end) if end.cancelled => {}
            Ok(end) => match end.result {
                Some(r) => match r["status"].as_str().unwrap_or("") {
                    "completed" => self.end_run(id, "completed", Some(r["value"].clone()), None),
                    "stopped" => self.end_run(id, "stopped", None, r["reason"].as_str()),
                    "skipped" => self.end_run(id, "skipped", None, r["reason"].as_str()),
                    "interrupted" => {}
                    _ => self.pause_run(id, &meta, r["reason"].as_str().unwrap_or("failed"), false),
                },
                None => {
                    if let Some((reason, held)) = pause {
                        self.pause_run(id, &meta, &reason, held);
                    } else if let Some(detail) = self.waiting_detail(id) {
                        let _ = self.db.set_run(
                            id,
                            self.now(),
                            &[("status", json!("waiting")), ("detail", json!(detail))],
                        );
                    } else {
                        self.pause_run(
                            id,
                            &meta,
                            "The run stopped making progress: nothing it waits for can wake it.",
                            false,
                        );
                    }
                }
            },
        }
    }

    /// What a waiting run waits for, or none when it waits for nothing.
    fn waiting_detail(&self, id: &str) -> Option<String> {
        let entries = self.db.entries(id).ok()?;
        let open: Vec<&Entry> = entries
            .iter()
            .filter(|e| {
                matches!(
                    e.status.as_str(),
                    "open" | "returned" | "invalid" | "running"
                )
            })
            .collect();
        let first = open
            .iter()
            .find(|e| e.kind == "queue")
            .or_else(|| open.first())?;
        Some(match first.kind.as_str() {
            "queue" => format!("queue {}", first.spec["pool"].as_str().unwrap_or("")),
            "ask" => format!("question {}", first.name),
            kind => format!("{kind} {}", first.name),
        })
    }

    fn pause_run(&self, id: &str, meta: &DefMeta, reason: &str, held: bool) {
        let now = self.now();
        let Ok(Some(run)) = self.db.run(id) else {
            return;
        };
        let attempt = run.resume_attempt;
        let resume_at = if held {
            None
        } else {
            meta.resume_after_ms
                .get(attempt as usize)
                .map(|ms| now + (*ms).max(MIN_RESUME_MS) as i64)
        };
        let _ = self.db.set_run(
            id,
            now,
            &[
                ("status", json!("paused")),
                ("detail", json!(reason)),
                ("error", json!(reason)),
                ("held", json!(held)),
                ("resume_at", json!(resume_at)),
                ("resume_attempt", json!(attempt + 1)),
            ],
        );
        self.release_holds(id);
        self.platform.changed();
    }

    fn end_run(&self, id: &str, status: &str, result: Option<Value>, reason: Option<&str>) {
        let now = self.now();
        let Ok(Some(run)) = self.db.run(id) else {
            return;
        };
        let has_end = self
            .def_file(&run.workflow, run.version)
            .is_some_and(|(_, _, m)| m.has_on_end);
        let _ = self.db.set_run(
            id,
            now,
            &[
                ("status", json!(status)),
                ("detail", reason.map_or(Value::Null, |r| json!(r))),
                ("end_reason", reason.map_or(Value::Null, |r| json!(r))),
                (
                    "result",
                    result.map_or(Value::Null, |r| json!(r.to_string())),
                ),
                ("ended_at", json!(now)),
                ("held", json!(false)),
                ("resume_at", Value::Null),
                ("needs_drive", json!(has_end as i64)),
                (
                    "end_state",
                    if has_end {
                        json!("pending")
                    } else {
                        Value::Null
                    },
                ),
                ("end_at", Value::Null),
            ],
        );
        self.release_holds(id);
        if !has_end {
            self.finalize(id);
        }
        self.platform.changed();
    }

    /// What follows once a run and its cleanup are over: the parent hears of it, a queued run
    /// takes its place, old skipped runs go.
    fn finalize(&self, id: &str) {
        let Ok(Some(run)) = self.db.run(id) else {
            return;
        };
        if let (Some(parent), Some(step)) = (&run.parent_run, &run.parent_step) {
            let outcome = run.status.clone();
            let value = json!({
                "outcome": outcome,
                "value": run.result.clone().unwrap_or(Value::Null),
                "reason": run.end_reason.clone().unwrap_or_default(),
            });
            let _ = self.settle_entry(parent, step, value);
        }
        self.start_queued(&run.workflow);
        if run.status == "skipped" && run.parent_run.is_none() {
            self.prune_skipped(&run.workflow);
        }
    }

    fn start_queued(&self, workflow: &str) {
        let Some((_, _, meta)) = self.latest_meta(workflow) else {
            return;
        };
        let Some(limit) = meta.concurrency else {
            return;
        };
        let mut waiting = self
            .db
            .runs_where(
                "workflow = ?1 AND queued = 1 AND status = 'waiting'",
                &[&workflow],
            )
            .unwrap_or_default();
        waiting.sort_by_key(|r| r.created_at);
        let mut free = (limit as usize).saturating_sub(self.active_count(workflow));
        for run in waiting {
            if free == 0 {
                break;
            }
            let _ = self.db.set_run(
                &run.id,
                self.now(),
                &[
                    ("queued", json!(0)),
                    ("status", json!("running")),
                    ("detail", Value::Null),
                    ("needs_drive", json!(1)),
                ],
            );
            free -= 1;
        }
    }

    fn latest_meta(&self, workflow: &str) -> Option<(String, String, DefMeta)> {
        let version = {
            let defs = self.defs.lock().unwrap_or_else(|e| e.into_inner());
            defs.latest(workflow).map(|(_, m)| m.version)?
        };
        self.def_file(workflow, version)
    }

    fn prune_skipped(&self, workflow: &str) {
        let keep = self.skipped_kept.load(Ordering::SeqCst);
        let mut runs = self
            .db
            .runs_where(
                "workflow = ?1 AND status = 'skipped' AND parent_run IS NULL",
                &[&workflow],
            )
            .unwrap_or_default();
        runs.sort_by_key(|r| std::cmp::Reverse(r.created_at));
        for old in runs.into_iter().skip(keep) {
            let _ = self.db.delete_run(&old.id);
        }
    }

    fn drive_end(self: &Arc<Self>, run: &Run, file: &str, source: &str, cancel: Arc<AtomicBool>) {
        let now = self.now();
        let cancelled = run.status == "cancelled";
        let state = Arc::new(Mutex::new(DriveState::default()));
        let host = DriveHost {
            core: self.clone(),
            run_id: run.id.clone(),
            workflow: run.workflow.clone(),
            state,
        };
        let input = DriveInput {
            workflow: run.workflow.clone(),
            version: run.version,
            run_id: run.id.clone(),
            payload: run.payload.clone(),
            mode: "end",
            end: json!({ "outcome": run.status, "reason": run.end_reason.clone().unwrap_or_default() }),
        };
        // A run's own `needs_drive` flag no longer applies: the hook is tried until it works.
        let _ = self.db.set_run(&run.id, now, &[("needs_drive", json!(0))]);
        let out = js::drive(
            &self.root,
            &self.root.join(file),
            source,
            &input,
            Box::new(host),
            cancel,
        );
        let ok = matches!(&out, Ok(end) if end.result.as_ref().is_some_and(|r| r["status"] == "completed"));
        let attempts = run.end_attempts + 1;
        let (max, delays): (i64, &[i64]) = if cancelled {
            (5, &[0, 5 * 60_000, 20 * 60_000, 80 * 60_000, 5 * 3_600_000])
        } else {
            (3, &[0, 0, 0])
        };
        if ok {
            let _ = self.db.set_run(
                &run.id,
                self.now(),
                &[
                    ("end_state", json!("done")),
                    ("end_attempts", json!(attempts)),
                ],
            );
            self.finalize(&run.id);
        } else {
            let reason = match &out {
                Err(e) => e.clone(),
                Ok(end) => end
                    .result
                    .as_ref()
                    .and_then(|r| r["reason"].as_str())
                    .unwrap_or("the cleanup did not finish")
                    .to_owned(),
            };
            if attempts >= max {
                let _ = self.db.set_run(
                    &run.id,
                    self.now(),
                    &[
                        ("end_state", json!("failed")),
                        ("end_attempts", json!(attempts)),
                        ("error", json!(format!("onEnd: {reason}"))),
                    ],
                );
                self.finalize(&run.id);
            } else {
                let wait = delays.get(attempts as usize).copied().unwrap_or(0);
                let _ = self.db.set_run(
                    &run.id,
                    self.now(),
                    &[
                        ("end_attempts", json!(attempts)),
                        ("end_at", json!(self.now() + wait)),
                        ("error", json!(format!("onEnd: {reason}"))),
                    ],
                );
            }
        }
        self.platform.changed();
    }

    // ---- journal helpers -----------------------------------------------------------------------

    /// Writes the result of an open step and wakes the run.
    fn settle_entry(&self, run: &str, name: &str, value: Value) -> Result<(), String> {
        let now = self.now();
        let Some(e) = self.db.entry(run, name).map_err(s)? else {
            return Err(format!("Run {run} has no step \"{name}\"."));
        };
        if e.status == "done" {
            return Ok(());
        }
        self.db
            .put_entry(
                run,
                name,
                EntryPatch {
                    status: Some("done".into()),
                    value: Some(value),
                    ..Default::default()
                },
                now,
            )
            .map_err(s)?;
        self.wake(run);
        Ok(())
    }

    fn wake(&self, run: &str) {
        let _ = self
            .db
            .set_run(run, self.now(), &[("needs_drive", json!(1))]);
    }

    fn resolve_due(&self) {
        let now = self.now();
        let Ok(open) = self
            .db
            .entries_where("status = 'open' AND kind IN ('sleep','wait','ask')", &[])
        else {
            return;
        };
        for e in open {
            let Ok(Some(run)) = self.db.run(&e.run_id) else {
                continue;
            };
            if run.is_ended() {
                continue;
            }
            if e.kind == "sleep" && e.resume_at.is_some_and(|t| t <= now) {
                let _ = self.settle_entry(&e.run_id, &e.name, Value::Null);
            } else if e.kind != "sleep" && e.timeout_at.is_some_and(|t| t <= now) {
                let _ = self.settle_entry(
                    &e.run_id,
                    &e.name,
                    json!({ "expired": true, "value": null }),
                );
            }
        }
        // Pools may have room after any of the above.
        self.grant_all_pools();
    }

    fn resume_due(&self) {
        let now = self.now();
        let Ok(paused) = self.db.runs_where(
            "status = 'paused' AND held = 0 AND resume_at IS NOT NULL AND resume_at <= ?1",
            &[&now],
        ) else {
            return;
        };
        for run in paused {
            let _ = self.resume_run(&run.id, true);
        }
    }

    fn resume_run(&self, id: &str, automatic: bool) -> Result<(), String> {
        let Some(run) = self.db.run(id).map_err(s)? else {
            return Err(format!("No run {id}."));
        };
        if run.status != "paused" {
            return Err(format!("Run {id} is {}, not paused.", run.status));
        }
        if self.def_file(&run.workflow, run.version).is_none() {
            return Err(format!(
                "Run {id} is retired: version {} of workflow \"{}\" is no longer defined. Restore it to continue.",
                run.version, run.workflow
            ));
        }
        for e in self.db.entries(id).map_err(s)? {
            if e.status == "failed" {
                self.db.delete_entry(id, &e.name).map_err(s)?;
            }
        }
        let _ = automatic;
        self.db
            .set_run(
                id,
                self.now(),
                &[
                    ("status", json!("running")),
                    ("detail", Value::Null),
                    ("error", Value::Null),
                    ("held", json!(false)),
                    ("resume_at", Value::Null),
                    ("needs_drive", json!(1)),
                ],
            )
            .map_err(s)?;
        self.platform.changed();
        Ok(())
    }

    // ---- cancel --------------------------------------------------------------------------------

    fn cancel_run(&self, id: &str, reason: &str, by: &str) -> Result<(), String> {
        let Some(run) = self.db.run(id).map_err(s)? else {
            return Err(format!("No run {id}."));
        };
        if run.is_ended() {
            return Err(format!("Run {id} already ended ({}).", run.status));
        }
        if let Some(flag) = self
            .driving
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
        {
            flag.store(true, Ordering::SeqCst);
        }
        let mut stopped = Vec::new();
        for e in self.db.entries(id).map_err(s)? {
            match (e.kind.as_str(), e.status.as_str()) {
                ("agent", "open" | "invalid" | "returned") => {
                    if let Some(t) = &e.thread {
                        self.platform.stop_agent(t);
                        stopped.push(t.clone());
                    }
                }
                ("ask" | "wait", "open") => {
                    let _ = self.db.put_entry(
                        id,
                        &e.name,
                        EntryPatch {
                            status: Some("done".into()),
                            value: Some(json!({
                                "expired": true,
                                "value": null,
                                "withdrawn": { "by": by, "reason": reason }
                            })),
                            ..Default::default()
                        },
                        self.now(),
                    );
                }
                _ => {}
            }
        }
        for child in self
            .db
            .runs_where("parent_run = ?1", &[&id])
            .map_err(s)?
            .into_iter()
            .filter(|c| !c.is_ended())
        {
            let _ = self.cancel_run(&child.id, "its parent run was cancelled", by);
        }
        let reason = if reason.is_empty() {
            "cancelled"
        } else {
            reason
        };
        self.end_run(id, "cancelled", None, Some(reason));
        // An agent whose thread was made since the look above; `stop_if_ended` has later ones.
        for e in self.db.entries(id).map_err(s)? {
            if let Some(t) = e.thread.as_deref().filter(|_| {
                e.kind == "agent" && matches!(e.status.as_str(), "open" | "invalid" | "returned")
            }) && !stopped.iter().any(|s| s == t)
            {
                self.platform.stop_agent(t);
            }
        }
        // A cancelled run's cleanup runs once nothing of it is in flight.
        Ok(())
    }

    // ---- questions and signals -----------------------------------------------------------------

    fn questions(&self, kind: Option<&str>) -> Result<Vec<Question>, String> {
        let open = self
            .db
            .entries_where("kind = 'ask' AND status = 'open'", &[])
            .map_err(s)?;
        let mut out = Vec::new();
        for e in open {
            let Some(run) = self.db.run(&e.run_id).map_err(s)? else {
                continue;
            };
            if run.is_ended() {
                continue;
            }
            let request = &e.spec["request"];
            let q_kind = request["kind"].as_str().map(str::to_owned);
            if let Some(want) = kind
                && q_kind.as_deref() != Some(want)
            {
                continue;
            }
            let asks = self
                .def_file(&run.workflow, run.version)
                .map(|(_, _, m)| m.asks)
                .unwrap_or(Value::Null);
            out.push(Question {
                run_id: run.id.clone(),
                run_title: run.title.clone(),
                workflow: run.workflow.clone(),
                name: e.name.clone(),
                title: request["title"].as_str().unwrap_or("").to_owned(),
                choices: request["choices"].as_array().cloned().unwrap_or_default(),
                kind_label: q_kind
                    .as_deref()
                    .and_then(|k| asks[k].as_str())
                    .map(str::to_owned),
                kind: q_kind,
                data: request.get("data").cloned(),
                links: request["links"].as_array().cloned().unwrap_or_default(),
                details: request["choiceDetails"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default(),
                asked_at: e.created_at,
                timeout_at: e.timeout_at,
            });
        }
        out.sort_by_key(|q| q.asked_at);
        Ok(out)
    }

    fn answer(&self, run: &str, wait: &str, value: Value, by: &str) -> Result<(), String> {
        let Some(e) = self.db.entry(run, wait).map_err(s)? else {
            return Err(format!("Run {run} has no step \"{wait}\"."));
        };
        if e.kind == "queue" {
            return Err("A queue step cannot be signalled.".into());
        }
        if !matches!(e.kind.as_str(), "ask" | "wait") {
            return Err(format!(
                "Step \"{wait}\" of run {run} is not a wait or a question."
            ));
        }
        if e.status != "open" {
            return Err(format!(
                "Nothing is waiting at \"{wait}\" of run {run} (it is {}).",
                e.status
            ));
        }
        let mut value = value;
        if e.kind == "ask" {
            let request = &e.spec["request"];
            let choice = value["choice"].as_str().unwrap_or("");
            let choices: Vec<&str> = request["choices"]
                .as_array()
                .map(|c| c.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if !choices.contains(&choice) {
                return Err(format!(
                    "\"{choice}\" is not one of the choices: {}.",
                    choices.join(", ")
                ));
            }
            let needs = request["choiceDetails"].as_array().is_some_and(|d| {
                d.iter()
                    .any(|x| x["value"] == choice && x["requireReason"] == true)
            });
            if needs && value["reason"].as_str().is_none_or(|r| r.trim().is_empty()) {
                return Err(format!(
                    "\"{choice}\" needs a reason. Send one with the answer."
                ));
            }
            let mut answer = json!({ "choice": choice });
            if let Some(r) = value["reason"].as_str().filter(|r| !r.trim().is_empty()) {
                answer["reason"] = json!(r);
            }
            answer["answeredBy"] = json!(by);
            answer["answeredAt"] = json!(schedule::iso(self.now()));
            value = answer;
        }
        self.settle_entry(run, wait, json!({ "expired": false, "value": value }))
    }

    fn withdraw(
        &self,
        run: &str,
        wait: &str,
        by: &str,
        reason: Option<&str>,
    ) -> Result<(), String> {
        let Some(e) = self.db.entry(run, wait).map_err(s)? else {
            return Err(format!("Run {run} has no step \"{wait}\"."));
        };
        if !matches!(e.kind.as_str(), "ask" | "wait") || e.status != "open" {
            return Err(format!("Nothing is waiting at \"{wait}\" of run {run}."));
        }
        self.settle_entry(
            run,
            wait,
            json!({ "expired": true, "value": null, "withdrawn": { "by": by, "reason": reason } }),
        )
    }

    /// Wakes one wait on the channel, or buffers the value for the next.
    fn signal_channel(
        &self,
        workflow: Option<&str>,
        channel: &str,
        value: Value,
        id: Option<&str>,
        ttl: Option<Millis>,
    ) -> Result<String, String> {
        let now = self.now();
        if let Some(id) = id {
            if self.db.signal_id_seen(id, now).map_err(s)? {
                return Ok("delivered".into());
            }
            self.db
                .remember_signal_id(id, now + ttl.unwrap_or(SIGNAL_TTL_MS))
                .map_err(s)?;
        }
        let waits = self
            .db
            .entries_where("kind = 'wait' AND status = 'open'", &[])
            .map_err(s)?;
        for e in waits {
            if e.spec["channel"].as_str() != Some(channel) {
                continue;
            }
            let Some(run) = self.db.run(&e.run_id).map_err(s)? else {
                continue;
            };
            if run.is_ended() || workflow.is_some_and(|w| w != run.workflow) {
                continue;
            }
            self.settle_entry(
                &e.run_id,
                &e.name,
                json!({ "expired": false, "value": value }),
            )?;
            return Ok("delivered".into());
        }
        self.db
            .buffer_signal(
                &Signal {
                    id: id.map_or_else(|| new_id("sig"), str::to_owned),
                    workflow: workflow.map(str::to_owned),
                    channel: Some(channel.to_owned()),
                    run_id: None,
                    wait: None,
                    value,
                    expires_at: now + ttl.unwrap_or(SIGNAL_TTL_MS),
                },
                now,
            )
            .map_err(s)?;
        Ok("buffered".into())
    }

    fn signal_all(
        &self,
        workflow: Option<&str>,
        channel: &str,
        value: Value,
    ) -> Result<usize, String> {
        let waits = self
            .db
            .entries_where("kind = 'wait' AND status = 'open'", &[])
            .map_err(s)?;
        let mut woken = 0;
        for e in waits {
            if e.spec["channel"].as_str() != Some(channel) {
                continue;
            }
            let Some(run) = self.db.run(&e.run_id).map_err(s)? else {
                continue;
            };
            if run.is_ended() || workflow.is_some_and(|w| w != run.workflow) {
                continue;
            }
            self.settle_entry(
                &e.run_id,
                &e.name,
                json!({ "expired": false, "value": value }),
            )?;
            woken += 1;
        }
        Ok(woken)
    }

    fn signal_address(
        &self,
        address: &Value,
        value: Value,
        id: Option<&str>,
        ttl: Option<Millis>,
    ) -> Result<String, String> {
        if let Some(run) = address["runId"].as_str() {
            let wait = address["wait"].as_str().unwrap_or("");
            let now = self.now();
            if let Some(id) = id {
                if self.db.signal_id_seen(id, now).map_err(s)? {
                    return Ok("delivered".into());
                }
                self.db
                    .remember_signal_id(id, now + ttl.unwrap_or(SIGNAL_TTL_MS))
                    .map_err(s)?;
            }
            match self.db.entry(run, wait).map_err(s)? {
                Some(e) if e.kind == "queue" => {
                    return Err("A queue step cannot be signalled.".into());
                }
                Some(e) if e.status == "open" && matches!(e.kind.as_str(), "ask" | "wait") => {
                    self.answer(run, wait, value, "a workflow step")?;
                    return Ok("delivered".into());
                }
                _ => {}
            }
            self.db
                .buffer_signal(
                    &Signal {
                        id: id.map_or_else(|| new_id("sig"), str::to_owned),
                        workflow: None,
                        channel: None,
                        run_id: Some(run.to_owned()),
                        wait: Some(wait.to_owned()),
                        value,
                        expires_at: now + ttl.unwrap_or(SIGNAL_TTL_MS),
                    },
                    now,
                )
                .map_err(s)?;
            return Ok("buffered".into());
        }
        let channel = address["channel"]
            .as_str()
            .ok_or("A signal goes to `{ runId, wait }` or `{ workflow, channel }`.")?;
        self.signal_channel(address["workflow"].as_str(), channel, value, id, ttl)
    }

    // ---- pools ---------------------------------------------------------------------------------

    /// Gives places to the queue, in arrival order, by the pool's rule.
    fn grant_pool(&self, pool: &str) {
        let Ok(holders) = self.db.holds(pool) else {
            return;
        };
        let mut held: Vec<i64> = holders.iter().map(|h| h.2).collect();
        let Ok(mut queue) = self
            .db
            .entries_where("kind = 'queue' AND status = 'open'", &[])
        else {
            return;
        };
        queue.retain(|e| e.spec["pool"].as_str() == Some(pool));
        for e in queue {
            let Ok(Some(run)) = self.db.run(&e.run_id) else {
                continue;
            };
            if run.is_ended() || run.status == "paused" {
                continue;
            }
            let limit = e.spec["limit"].as_i64().unwrap_or(1);
            let smallest = held.iter().copied().min().unwrap_or(i64::MAX);
            let inside = held.len() as i64;
            if inside >= limit || inside >= smallest {
                break;
            }
            let _ = self.db.add_hold(&e.run_id, &e.name, pool, limit);
            held.push(limit);
            let _ = self.settle_entry(&e.run_id, &e.name, Value::Null);
        }
    }

    fn grant_all_pools(&self) {
        let Ok(queue) = self
            .db
            .entries_where("kind = 'queue' AND status = 'open'", &[])
        else {
            return;
        };
        let pools: HashSet<String> = queue
            .iter()
            .filter_map(|e| e.spec["pool"].as_str().map(str::to_owned))
            .collect();
        for p in pools {
            self.grant_pool(&p);
        }
    }

    fn release_one(&self, run: &str, name: &str) {
        let pool = self
            .db
            .entry(run, name)
            .ok()
            .flatten()
            .and_then(|e| e.spec["pool"].as_str().map(str::to_owned));
        let _ = self.db.drop_hold(run, name);
        let _ = self.db.set_released(run, name, true);
        if let Some(p) = pool {
            self.grant_pool(&p);
        }
    }

    /// A run that pauses or ends gives its places back; a paused one asks for them again.
    fn release_holds(&self, run: &str) {
        let Ok(holds) = self.db.holds_of(run) else {
            return;
        };
        let ended = self
            .db
            .run(run)
            .ok()
            .flatten()
            .is_some_and(|r| r.is_ended());
        for (name, pool) in holds {
            let _ = self.db.drop_hold(run, &name);
            if !ended {
                // Ahead of anyone still queued.
                let seq = -self.db.next("queue-resume").unwrap_or(1);
                let _ = self.db.put_entry(
                    run,
                    &name,
                    EntryPatch {
                        status: Some("open".into()),
                        ..Default::default()
                    },
                    self.now(),
                );
                let _ = self.db.set_entry_seq(run, &name, seq);
            }
            self.grant_pool(&pool);
        }
    }

    // ---- agents --------------------------------------------------------------------------------

    fn poll_agents(&self) {
        let Ok(rows) = self
            .db
            .entries_where("kind = 'agent' AND status IN ('open','invalid')", &[])
        else {
            return;
        };
        for e in rows {
            let Ok(Some(run)) = self.db.run(&e.run_id) else {
                continue;
            };
            if run.is_ended() || run.status == "paused" {
                continue;
            }
            self.advance_agent(&run, e);
        }
    }

    fn fail_agent(&self, run: &str, e: &Entry, reason: &str, offline: bool) {
        let mut spec = e.spec.clone();
        if offline {
            spec["offline"] = json!(true);
        }
        let _ = self.db.put_entry(
            run,
            &e.name,
            EntryPatch {
                status: Some("failed".into()),
                error: Some(reason.to_owned()),
                spec: Some(spec),
                ..Default::default()
            },
            self.now(),
        );
        self.wake(run);
    }

    fn set_extra(&self, e: &Entry, extra: Value) {
        let _ = self.db.put_entry(
            &e.run_id,
            &e.name,
            EntryPatch {
                extra: Some(extra),
                ..Default::default()
            },
            self.now(),
        );
    }

    fn agent_request(&self, run: &Run, e: &Entry) -> AgentStart {
        let spec = &e.spec;
        let text = |k: &str| spec[k].as_str().map(str::to_owned);
        AgentStart {
            run_id: run.id.clone(),
            workflow: run.workflow.clone(),
            step: e.name.clone(),
            title: text("title").unwrap_or_else(|| format!("{}: {}", run.workflow, e.name)),
            brief: text("brief").unwrap_or_default(),
            returns: spec.get("returns").filter(|v| !v.is_null()).cloned(),
            project: spec["project"].as_str().map(str::to_owned).or_else(|| {
                spec["project"]
                    .as_object()
                    .map(|_| spec["project"].to_string())
            }),
            thread: text("thread"),
            model: spec.get("model").filter(|v| !v.is_null()).cloned(),
            workspace: spec.get("workspace").filter(|v| !v.is_null()).cloned(),
            runtime_mode: text("runtimeMode"),
            interaction_mode: text("interactionMode"),
            environment: text("environment"),
            issue: spec.get("issue").filter(|v| !v.is_null()).cloned(),
        }
    }

    /// Stops an agent that was started or sent on while its run was being cancelled.
    fn stop_if_ended(&self, run: &str, thread: &str) {
        if self.db.run(run).ok().flatten().is_none_or(|r| r.is_ended()) {
            self.platform.stop_agent(thread);
        }
    }

    fn advance_agent(&self, run: &Run, e: Entry) {
        let now = self.now();
        let mut extra = e.extra.clone();
        let timeout_ms = e.spec["timeoutMs"].as_i64().or(extra["timeoutMs"].as_i64());
        // Not started: make the thread.
        let Some(thread) = e.thread.clone() else {
            match self.platform.start_agent(&self.agent_request(run, &e)) {
                Ok(thread) => {
                    extra["startedAt"] = json!(now);
                    let _ = self.db.put_entry(
                        &e.run_id,
                        &e.name,
                        EntryPatch {
                            status: Some("open".into()),
                            thread: Some(thread.clone()),
                            extra: Some(extra),
                            timeout_at: Some(timeout_ms.map(|t| now + t)),
                            ..Default::default()
                        },
                        now,
                    );
                    self.stop_if_ended(&e.run_id, &thread);
                    self.platform.changed();
                }
                Err(StartError::Unavailable(m)) => {
                    self.fail_agent(
                        &e.run_id,
                        &e,
                        &format!("the agent could not be started: {m}"),
                        true,
                    );
                }
                Err(StartError::Failed(m)) => {
                    self.fail_agent(
                        &e.run_id,
                        &e,
                        &format!("the agent could not be started: {m}"),
                        false,
                    );
                }
            }
            return;
        };
        let corrections = extra["corrections"].as_i64().unwrap_or(0);
        if e.status == "invalid" {
            let problem = e.error.clone().unwrap_or_default();
            if corrections >= CORRECTIONS {
                self.fail_agent(
                    &e.run_id,
                    &e,
                    &format!("the agent's result did not fit: {problem}"),
                    false,
                );
                return;
            }
            let text = format!(
                "The result you submitted does not fit: {problem}\nDo not redo the work: submit a corrected result."
            );
            if let Err(m) = self.platform.send_to_agent(&thread, &text) {
                self.fail_agent(
                    &e.run_id,
                    &e,
                    &format!("the agent could not be asked again: {m}"),
                    false,
                );
                return;
            }
            extra["corrections"] = json!(corrections + 1);
            extra["idleSince"] = Value::Null;
            let _ = self.db.put_entry(
                &e.run_id,
                &e.name,
                EntryPatch {
                    status: Some("open".into()),
                    extra: Some(extra),
                    ..Default::default()
                },
                now,
            );
            return;
        }
        if e.timeout_at.is_some_and(|t| t <= now) {
            self.platform.stop_agent(&thread);
            let after = timeout_ms.map(crate::format_duration).unwrap_or_default();
            self.fail_agent(
                &e.run_id,
                &e,
                &format!("the agent's turn was stopped: it was not done after {after}"),
                false,
            );
            return;
        }
        match self.platform.agent_status(&thread) {
            AgentStatus::Running => {
                if !extra["idleSince"].is_null() {
                    extra["idleSince"] = Value::Null;
                    self.set_extra(&e, extra);
                }
            }
            AgentStatus::Finished { reply, output } => {
                let wants = !e.spec["returns"].is_null();
                if !wants || output.is_some() {
                    let _ = self.db.put_entry(
                        &e.run_id,
                        &e.name,
                        EntryPatch {
                            status: Some("returned".into()),
                            value: Some(json!({
                                "reply": reply,
                                "output": output.unwrap_or(Value::Null),
                                "thread": thread,
                            })),
                            ..Default::default()
                        },
                        now,
                    );
                    self.wake(&e.run_id);
                    return;
                }
                if let Some(quiet) = e.spec["quietMs"].as_i64() {
                    let since = extra["idleSince"].as_i64().unwrap_or_else(|| {
                        extra["idleSince"] = json!(now);
                        now
                    });
                    if now - since < quiet {
                        self.set_extra(&e, extra);
                        return;
                    }
                }
                if corrections >= CORRECTIONS {
                    self.fail_agent(
                        &e.run_id,
                        &e,
                        "the agent did not return a result: its turn ended with none accepted",
                        false,
                    );
                    return;
                }
                let text = "Your turn ended without an accepted result. Do not redo the work: submit the result of what you did now.";
                if let Err(m) = self.platform.send_to_agent(&thread, text) {
                    self.fail_agent(
                        &e.run_id,
                        &e,
                        &format!("the agent could not be asked again: {m}"),
                        false,
                    );
                    return;
                }
                extra["corrections"] = json!(corrections + 1);
                extra["idleSince"] = Value::Null;
                self.set_extra(&e, extra);
            }
            AgentStatus::Failed(m) => {
                if extra["retried"].as_bool().unwrap_or(false) {
                    self.fail_agent(
                        &e.run_id,
                        &e,
                        &format!("the agent's turn was cut short: {m}"),
                        false,
                    );
                    return;
                }
                extra["retried"] = json!(true);
                if e.spec["thread"].is_null() {
                    self.platform.stop_agent(&thread);
                    let _ = self.db.clear_thread(&e.run_id, &e.name);
                    self.set_extra(&e, extra);
                } else {
                    let brief = e.spec["brief"].as_str().unwrap_or("").to_owned();
                    let _ = self.platform.send_to_agent(&thread, &brief);
                    self.set_extra(&e, extra);
                }
            }
            AgentStatus::Stopped(m) => {
                self.fail_agent(
                    &e.run_id,
                    &e,
                    &format!("the agent's turn was stopped: {m}"),
                    false,
                );
            }
        }
    }

    // ---- pull request waits and triggers -------------------------------------------------------

    fn poll_pull_requests(&self) {
        let now = self.now();
        let Ok(waits) = self
            .db
            .entries_where("kind = 'wait' AND status = 'open'", &[])
        else {
            return;
        };
        for e in waits {
            let watch = &e.spec["watch"];
            if watch["kind"] != "pullRequest" {
                continue;
            }
            let key = format!("pr-wait:{}:{}", e.run_id, e.name);
            {
                let mut polled = self.forge_polled.lock().unwrap_or_else(|e| e.into_inner());
                if polled.get(&key).is_some_and(|t| now - t < POLL_FORGE_MS) {
                    continue;
                }
                polled.insert(key, now);
            }
            let Ok(Some(run)) = self.db.run(&e.run_id) else {
                continue;
            };
            if run.is_ended() {
                continue;
            }
            let Ok(standing) = self
                .platform
                .forge("pullRequests.standing", &watch["pullRequest"])
            else {
                continue;
            };
            let until = watch["until"].as_str().unwrap_or("checks");
            let mut extra = e.extra.clone();
            let none_for = if standing["checks"] == "none" {
                let since = extra["noneSince"].as_i64().unwrap_or(now);
                extra["noneSince"] = json!(since);
                now - since
            } else {
                extra["noneSince"] = Value::Null;
                0
            };
            self.set_extra(&e, extra);
            if is_settled(until, &standing, none_for) {
                let _ = self.settle_entry(
                    &e.run_id,
                    &e.name,
                    json!({ "expired": false, "value": standing }),
                );
            }
        }
    }

    fn fire_triggers(&self) {
        let now = self.now();
        let metas: Vec<(String, DefMeta)> = {
            let defs = self.defs.lock().unwrap_or_else(|e| e.into_inner());
            let mut latest: HashMap<String, DefMeta> = HashMap::new();
            for (_, m) in defs.all() {
                if latest.get(&m.name).is_none_or(|o| o.version < m.version) {
                    latest.insert(m.name.clone(), m.clone());
                }
            }
            latest.into_iter().collect()
        };
        for (name, meta) in metas {
            for trigger in &meta.triggers {
                let id = format!("{name}/{}", trigger["id"].as_str().unwrap_or(""));
                match trigger["kind"].as_str().unwrap_or("") {
                    "schedule" => self.fire_schedule(&name, trigger, &id, now),
                    "issues" | "pullRequests" => self.poll_opened(&name, trigger, &id, now),
                    _ => {}
                }
            }
        }
    }

    fn fire_schedule(&self, workflow: &str, trigger: &Value, id: &str, now: Millis) {
        let schedule = &trigger["schedule"];
        let state = self.db.trigger_state(id).ok().flatten();
        let fire = |due: Millis| {
            let _ = self.start_run(
                StartSpec {
                    workflow: workflow.to_owned(),
                    payload: json!({ "scheduledAt": schedule::iso(due) }),
                    key: Some(format!("{}@{due}", trigger["id"].as_str().unwrap_or(""))),
                    trigger: Some(trigger["id"].as_str().unwrap_or("").to_owned()),
                    ..Default::default()
                },
                false,
            );
        };
        match schedule["type"].as_str().unwrap_or("") {
            "interval" => {
                let every = schedule["everyMs"].as_i64().unwrap_or(60_000);
                let next = state.as_ref().and_then(|s| s["next"].as_i64());
                match next {
                    None => {
                        let _ = self
                            .db
                            .set_trigger_state(id, &json!({ "next": now + every }));
                    }
                    Some(due) if now >= due => {
                        fire(due);
                        // Downtime is one run, and the next is on the same beat: a sweep that
                        // comes late does not push every later run back.
                        let next = now + every - (now - due) % every;
                        let _ = self.db.set_trigger_state(id, &json!({ "next": next }));
                    }
                    _ => {}
                }
            }
            "fixed_time" => {
                let hour = schedule["hour"].as_u64().unwrap_or(0) as u32;
                let minute = schedule["minute"].as_u64().unwrap_or(0) as u32;
                let days: Vec<u8> = schedule["weekdays"]
                    .as_array()
                    .map(|d| {
                        d.iter()
                            .filter_map(|x| x.as_u64().map(|n| n as u8))
                            .collect()
                    })
                    .unwrap_or_default();
                let next_after = |t: Millis| {
                    schedule::next_daily(t, hour, minute, &days, &|at| {
                        self.platform.utc_offset_secs(at)
                    })
                };
                match state.as_ref().and_then(|s| s["next"].as_i64()) {
                    None => {
                        if let Some(n) = next_after(now) {
                            let _ = self.db.set_trigger_state(id, &json!({ "next": n }));
                        }
                    }
                    Some(due) if now >= due => {
                        // A missed time does not skip a later one this is still in time for.
                        let slot = if now - due <= schedule::MISSED_GRACE_MS {
                            Some(due)
                        } else {
                            next_after(now - schedule::MISSED_GRACE_MS - 1).filter(|at| *at <= now)
                        };
                        if let Some(slot) = slot {
                            fire(slot);
                        }
                        if let Some(n) = next_after(now) {
                            let _ = self.db.set_trigger_state(id, &json!({ "next": n }));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// New issues or pull requests since the workflow first loaded. A listing holds the newest
    /// 50, so an older one can come into view when others close: it has to be newer than the
    /// first look too, by an issue's creation time or a pull request's number.
    fn poll_opened(&self, workflow: &str, trigger: &Value, id: &str, now: Millis) {
        {
            let mut polled = self.forge_polled.lock().unwrap_or_else(|e| e.into_inner());
            if polled.get(id).is_some_and(|t| now - t < POLL_FORGE_MS) {
                return;
            }
            polled.insert(id.to_owned(), now);
        }
        let issues = trigger["kind"] == "issues";
        let op = if issues {
            "issues.list"
        } else {
            "pullRequests.list"
        };
        let mut args = json!({ "project": trigger["project"], "state": "open", "limit": 50 });
        if let Some(q) = trigger["query"].as_str().filter(|q| !q.is_empty()) {
            args["query"] = json!(q);
        }
        if issues {
            args["sort"] = json!("created");
            if trigger["labels"].as_array().is_some_and(|l| !l.is_empty()) {
                args["labels"] = trigger["labels"].clone();
            }
        }
        let Ok(list) = self.platform.forge(op, &args) else {
            return;
        };
        let Some(items) = list.as_array() else { return };
        let key_of = |item: &Value| -> String {
            if issues {
                format!(
                    "{}/{}#{}",
                    item["host"].as_str().unwrap_or(""),
                    item["scope"].as_str().unwrap_or(""),
                    item["key"].as_str().unwrap_or("")
                )
            } else {
                format!(
                    "{}/{}#{}",
                    item["host"].as_str().unwrap_or(""),
                    item["repository"].as_str().unwrap_or(""),
                    item["number"]
                )
            }
        };
        let state = self.db.trigger_state(id).ok().flatten();
        let mut seen: Vec<String> = state
            .as_ref()
            .and_then(|s| serde_json::from_value(s["seen"].clone()).ok())
            .unwrap_or_default();
        if state.is_none() {
            // Whatever is there when the workflow first loads starts nothing.
            let seen: Vec<String> = items.iter().map(key_of).collect();
            let newest = items.iter().filter_map(|i| i["number"].as_u64()).max();
            let _ = self
                .db
                .set_trigger_state(id, &json!({ "seen": seen, "since": now, "newest": newest }));
            return;
        }
        let state = state.unwrap_or_default();
        // A trigger saved before these marks: its newest known number, and the last day.
        let since = state["since"].as_i64().unwrap_or(now - DAY_MS);
        let newest = state["newest"].as_u64().or_else(|| {
            seen.iter()
                .filter_map(|key| key.rsplit_once('#')?.1.parse().ok())
                .max()
        });
        let is_new = |item: &Value| {
            if issues {
                item["createdAt"]
                    .as_str()
                    .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                    .is_none_or(|at| at.timestamp_millis() >= since - CLOCK_SLACK_MS)
            } else {
                newest.is_none_or(|n| item["number"].as_u64().is_none_or(|i| i > n))
            }
        };
        let mut fresh: Vec<&Value> = items
            .iter()
            .filter(|i| !seen.contains(&key_of(i)))
            .collect();
        fresh.reverse();
        for item in fresh {
            let key = key_of(item);
            seen.push(key.clone());
            if !is_new(item) {
                continue;
            }
            let _ = self.start_run(
                StartSpec {
                    workflow: workflow.to_owned(),
                    payload: item.clone(),
                    key: Some(format!("{}:{key}", trigger["kind"].as_str().unwrap_or(""))),
                    trigger: Some(trigger["kind"].as_str().unwrap_or("").to_owned()),
                    ..Default::default()
                },
                false,
            );
        }
        if seen.len() > 2000 {
            let drop = seen.len() - 2000;
            seen.drain(..drop);
        }
        let _ = self.db.set_trigger_state(
            id,
            &json!({ "seen": seen, "since": since, "newest": newest }),
        );
    }

    // ---- hooks ---------------------------------------------------------------------------------

    fn hooks(&self) -> Vec<Hook> {
        let defs = self.defs.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for (_, m) in defs.all() {
            for t in &m.triggers {
                if t["kind"] != "webhook" {
                    continue;
                }
                let name = t["name"].as_str().unwrap_or("");
                if !seen.insert((m.name.clone(), name.to_owned())) {
                    continue;
                }
                if let Ok(Some(secret)) = self.db.hook_secret(&m.name, name) {
                    out.push(Hook {
                        workflow: m.name.clone(),
                        name: name.to_owned(),
                        path: format!("/api/hooks/{}.{}/{secret}", m.name, name),
                    });
                }
            }
        }
        out.sort_by(|a, b| (&a.workflow, &a.name).cmp(&(&b.workflow, &b.name)));
        out
    }

    fn webhook(&self, hook: &str, token: &str, request: &HookRequest) -> HookAnswer {
        let answer = |status: u16, body: Value, outcome: &'static str| HookAnswer {
            status,
            body,
            outcome,
        };
        if !self.enabled.load(Ordering::SeqCst) {
            return answer(503, json!({ "error": "workflows_off" }), "workflows_off");
        }
        let found = self
            .hooks()
            .into_iter()
            .find(|h| format!("{}.{}", h.workflow, h.name) == hook);
        let Some(found) = found else {
            return answer(404, json!({ "error": "hook_not_found" }), "not_found");
        };
        let secret = self
            .db
            .hook_secret(&found.workflow, &found.name)
            .ok()
            .flatten()
            .unwrap_or_default();
        let good = secret.len() == token.len()
            && secret
                .bytes()
                .zip(token.bytes())
                .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                == 0;
        if !good {
            return answer(404, json!({ "error": "hook_not_found" }), "not_found");
        }
        if request.body.len() > HOOK_BODY_MAX {
            return answer(413, json!({ "error": "body_too_large" }), "too_large");
        }
        let now = self.now();
        {
            let mut runs = self.hook_runs.lock().unwrap_or_else(|e| e.into_inner());
            while runs.front().is_some_and(|t| now - t > 60_000) {
                runs.pop_front();
            }
            if runs.len() >= HOOK_RUNS_PER_MINUTE {
                return answer(429, json!({ "error": "rate_limited" }), "rate_limited");
            }
        }
        let mut headers = serde_json::Map::new();
        for (k, v) in &request.headers {
            headers.insert(k.to_ascii_lowercase(), json!(v));
        }
        let payload = json!({
            "method": request.method,
            "headers": headers,
            "query": request.query,
            "body": String::from_utf8_lossy(&request.body),
        });
        let (version, file, source) = {
            let defs = self.defs.lock().unwrap_or_else(|e| e.into_inner());
            match defs.latest(&found.workflow) {
                Some((f, m)) => (
                    m.version,
                    f.to_owned(),
                    defs.files
                        .get(f)
                        .map(|f| f.source.clone())
                        .unwrap_or_default(),
                ),
                None => return answer(404, json!({ "error": "hook_not_found" }), "not_found"),
            }
        };
        // The sender's own retry header, or the workflow's `key`, names the delivery.
        let delivery = [
            "x-github-delivery",
            "idempotency-key",
            "webhook-id",
            "x-gitea-delivery",
            "x-gitlab-event-uuid",
            "linear-delivery",
        ]
        .iter()
        .find_map(|h| headers.get(*h).and_then(Value::as_str).map(str::to_owned));
        let custom = js::webhook_key(
            &self.root,
            &self.root.join(&file),
            &source,
            &found.workflow,
            version,
            &found.name,
            &payload,
        )
        .ok()
        .flatten();
        let key = custom
            .or(delivery)
            .map(|d| format!("hook:{}:{d}", found.name))
            .unwrap_or_else(|| new_id(&format!("hook:{}", found.name)));
        match self.start_run(
            StartSpec {
                workflow: found.workflow.clone(),
                payload,
                key: Some(key),
                trigger: Some(format!("webhook:{}", found.name)),
                ..Default::default()
            },
            true,
        ) {
            Ok(started) if started.existed => answer(
                200,
                json!({ "runId": started.run_id, "duplicate": true }),
                "duplicate",
            ),
            Ok(started) => {
                self.hook_runs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push_back(now);
                answer(202, json!({ "runId": started.run_id }), "started")
            }
            Err(e) => answer(400, json!({ "error": e }), "invalid"),
        }
    }

    // ---- views ---------------------------------------------------------------------------------

    fn list_runs(&self, f: &RunFilter) -> Result<Vec<Run>, String> {
        let mut runs = self.db.all_runs().map_err(s)?;
        if let Some(before) = &f.before {
            let at = runs
                .iter()
                .position(|r| &r.id == before)
                .ok_or_else(|| format!("No run {before} to list after."))?;
            runs.drain(..=at);
        }
        runs.retain(|r| {
            f.workflow.as_ref().is_none_or(|w| &r.workflow == w)
                && f.status.as_ref().is_none_or(|st| &r.status == st)
                && f.key_prefix
                    .as_ref()
                    .is_none_or(|p| r.key.as_ref().is_some_and(|k| k.starts_with(p.as_str())))
                && f.tag.as_ref().is_none_or(|t| r.tags.contains(t))
                && (f.include_skipped
                    || r.status != "skipped"
                    || f.status.as_deref() == Some("skipped"))
                && (!f.top_level_only || r.parent_run.is_none())
                && f.subject.as_ref().is_none_or(|sub| {
                    r.subject.as_ref().is_some_and(|s| {
                        s["key"].as_str() == Some(sub.as_str())
                            || s["url"].as_str() == Some(sub.as_str())
                            || s["threadId"].as_str() == Some(sub.as_str())
                    })
                })
        });
        if let Some(kind) = &f.kind {
            let with: HashSet<String> = self
                .questions(Some(kind))?
                .into_iter()
                .map(|q| q.run_id)
                .collect();
            runs.retain(|r| with.contains(&r.id));
        }
        if let Some(n) = f.limit {
            runs.truncate(n);
        }
        Ok(runs)
    }

    fn run_view(&self, id: &str) -> Result<RunView, String> {
        let Some(run) = self.db.run(id).map_err(s)? else {
            return Err(format!("No run {id}."));
        };
        let meta = self.def_file(&run.workflow, run.version).map(|(_, _, m)| m);
        let steps = self
            .db
            .entries(id)
            .map_err(s)?
            .into_iter()
            .filter(|e| !matches!(e.kind.as_str(), "title" | "tags" | "subject"))
            .map(step_view)
            .collect();
        Ok(RunView {
            retired: meta.is_none(),
            asks: meta.map(|m| m.asks).unwrap_or(Value::Null),
            run,
            steps,
        })
    }
}

fn is_settled(until: &str, standing: &Value, none_for_ms: Millis) -> bool {
    if standing["state"] != "open" {
        return true;
    }
    if until != "checks" {
        return false;
    }
    match standing["checks"].as_str().unwrap_or("none") {
        "none" => none_for_ms >= NO_CHECKS_AFTER_MS,
        "pending" => false,
        _ => true,
    }
}

fn step_view(e: Entry) -> StepView {
    let status = match e.status.as_str() {
        "done" => "done",
        "failed" => "failed",
        "running" => "running",
        _ => "waiting",
    };
    let detail = match (e.kind.as_str(), e.status.as_str()) {
        ("sleep", "open") => e.resume_at.map(|t| format!("wakes {}", schedule::iso(t))),
        ("queue", "open") => Some(format!("queue {}", e.spec["pool"].as_str().unwrap_or(""))),
        ("ask", "open") => Some("waiting for an answer".into()),
        (_, "failed") => e.error.clone(),
        _ => None,
    };
    let result = match (e.kind.as_str(), &e.value) {
        ("agent", Some(v)) => Some(v["value"].clone()).filter(|v| !v.is_null()),
        ("wait" | "ask", Some(v)) if v["expired"] == true => Some(json!("timed out")),
        ("wait" | "ask", Some(v)) => Some(v["value"].clone()),
        (_, v) => v.clone(),
    };
    StepView {
        request: (e.kind == "ask").then(|| e.spec["request"].clone()),
        brief: (e.kind == "agent")
            .then(|| e.spec["brief"].as_str().map(str::to_owned))
            .flatten(),
        name: e.name,
        kind: e.kind,
        status: status.into(),
        detail,
        thread: e.thread,
        started_at: e.created_at,
        ended_at: (e.status == "done" || e.status == "failed").then_some(e.updated_at),
        attempts: e.attempts,
        result,
        error: e.error,
        wakes_at: e.resume_at,
    }
}

// ---- the host a drive talks to -------------------------------------------------------------------

#[derive(Default)]
struct DriveState {
    pause: Option<(String, bool)>,
    undo: Vec<Vec<(String, Option<Value>)>>,
}

struct NoHost;
impl Host for NoHost {
    fn op(&mut self, name: &str, _arg: Value) -> Result<Value, String> {
        Err(format!("`{name}` is not available here."))
    }
}

struct DriveHost {
    core: Arc<Core>,
    run_id: String,
    workflow: String,
    state: Arc<Mutex<DriveState>>,
}

fn entry_json(e: &Entry) -> Value {
    json!({
        "name": e.name,
        "kind": e.kind,
        "status": e.status,
        "value": e.value,
        "error": e.error,
        "spec": e.spec,
        "thread": e.thread,
    })
}

fn pick<'a>(arg: &'a Value, key: &str) -> Option<&'a Value> {
    arg.get(key).filter(|v| !v.is_null())
}

impl Drop for DriveHost {
    fn drop(&mut self) {
        let mut owner = self.core.kv_owner.lock().unwrap_or_else(|e| e.into_inner());
        if owner.as_deref() == Some(self.run_id.as_str()) {
            *owner = None;
            self.core.kv_free.notify_all();
        }
    }
}

impl DriveHost {
    /// Waits while another run holds a store transaction; `take` makes this run the holder.
    fn kv_gate(&self, take: bool) -> Result<(), String> {
        let core = &self.core;
        let mut owner = core.kv_owner.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while owner.as_deref().is_some_and(|o| o != self.run_id) {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Err("Another run's store.transaction did not finish in time.".into());
            }
            owner = core
                .kv_free
                .wait_timeout(owner, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        if take {
            *owner = Some(self.run_id.clone());
        }
        Ok(())
    }

    fn kv_release(&self) {
        let mut owner = self.core.kv_owner.lock().unwrap_or_else(|e| e.into_inner());
        if owner.as_deref() == Some(self.run_id.as_str()) {
            *owner = None;
            self.core.kv_free.notify_all();
        }
    }

    fn put(&self, arg: &Value) -> Result<Value, String> {
        let core = &self.core;
        let now = core.now();
        let name = arg["name"].as_str().ok_or("a step needs a name")?;
        let old = core.db.entry(&self.run_id, name).map_err(s)?;
        let mut patch = EntryPatch {
            kind: pick(arg, "kind").and_then(Value::as_str).map(str::to_owned),
            status: pick(arg, "status")
                .and_then(Value::as_str)
                .map(str::to_owned),
            value: arg
                .get("value")
                .filter(|_| arg.get("value").is_some())
                .cloned(),
            error: pick(arg, "error")
                .and_then(Value::as_str)
                .map(str::to_owned),
            spec: pick(arg, "spec").cloned(),
            ..Default::default()
        };
        if patch.value.as_ref().is_some_and(Value::is_null)
            && patch.status.as_deref() != Some("done")
        {
            patch.value = None;
        }
        // A finished step stays finished.
        if let Some(o) = &old
            && o.status == "done"
            && patch.status.as_deref() != Some("done")
        {
            return Ok(entry_json(o));
        }
        let status = patch.status.clone().unwrap_or_default();
        let kind = patch
            .kind
            .clone()
            .or_else(|| old.as_ref().map(|o| o.kind.clone()))
            .unwrap_or_default();
        if status == "open" && old.is_none() {
            match kind.as_str() {
                "sleep" => {
                    let ms = arg["sleepMs"].as_i64().unwrap_or(0);
                    if ms <= 0 {
                        patch.status = Some("done".into());
                        patch.value = Some(Value::Null);
                    } else {
                        patch.resume_at = Some(Some(now + ms));
                    }
                }
                "wait" | "ask" => {
                    patch.timeout_at = Some(arg["timeoutMs"].as_i64().map(|ms| now + ms));
                    let channel = patch
                        .spec
                        .as_ref()
                        .and_then(|s| s["channel"].as_str().map(str::to_owned));
                    if let Some(v) = core
                        .db
                        .take_signal(&self.run_id, name, &self.workflow, channel.as_deref(), now)
                        .map_err(s)?
                    {
                        patch.status = Some("done".into());
                        patch.value = Some(json!({ "expired": false, "value": v }));
                    }
                }
                "agent" => {
                    // Counted from the thread's start, which the engine sets.
                    let mut extra = json!({});
                    extra["timeoutMs"] = arg.get("timeoutMs").cloned().unwrap_or(Value::Null);
                    patch.extra = Some(extra);
                }
                _ => {}
            }
        }
        let seq_for_queue = (status == "open" && old.is_none() && kind == "queue")
            .then(|| core.db.next("queue").unwrap_or(0));
        let entry = core
            .db
            .put_entry(&self.run_id, name, patch, now)
            .map_err(s)?;
        if let Some(seq) = seq_for_queue {
            core.db.set_entry_seq(&self.run_id, name, seq).map_err(s)?;
            if let Some(pool) = entry.spec["pool"].as_str() {
                core.grant_pool(pool);
            }
        }
        if kind == "invoke" && status == "open" && old.is_none() {
            let spec = &entry.spec;
            let started = core.start_run(
                StartSpec {
                    workflow: spec["workflow"].as_str().unwrap_or("").to_owned(),
                    version: spec["version"].as_u64().map(|v| v as u32),
                    payload: spec["payload"].clone(),
                    key: spec["key"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| Some(format!("invoke/{}/{name}", self.run_id))),
                    parent: Some((self.run_id.clone(), name.to_owned())),
                    trigger: Some("invoke".into()),
                    ..Default::default()
                },
                false,
            );
            match started {
                Ok(s) => {
                    if let Ok(Some(child)) = core.db.run(&s.run_id)
                        && (child.parent_run.as_deref() != Some(self.run_id.as_str()))
                    {
                        // Another starter already holds the key.
                        let _ = core.db.put_entry(
                            &self.run_id,
                            name,
                            EntryPatch {
                                status: Some("failed".into()),
                                error: Some(format!(
                                    "invoke(\"{name}\"): a run was already started under that key by something else."
                                )),
                                ..Default::default()
                            },
                            now,
                        );
                        self.state.lock().unwrap_or_else(|e| e.into_inner()).pause = Some((
                            format!(
                                "{name}: a run was already started under that key by something else"
                            ),
                            false,
                        ));
                    }
                }
                Err(m) => {
                    let _ = core.db.put_entry(
                        &self.run_id,
                        name,
                        EntryPatch {
                            status: Some("failed".into()),
                            error: Some(m.clone()),
                            ..Default::default()
                        },
                        now,
                    );
                    self.state.lock().unwrap_or_else(|e| e.into_inner()).pause =
                        Some((format!("{name}: {m}"), false));
                }
            }
        }
        let fresh = core
            .db
            .entry(&self.run_id, name)
            .map_err(s)?
            .unwrap_or(entry);
        core.platform.changed();
        Ok(entry_json(&fresh))
    }

    fn kv_write(&self, key: &str, value: Option<&Value>) -> Result<(), String> {
        let core = &self.core;
        self.kv_gate(false)?;
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(frame) = st.undo.last_mut() {
                let before = core.db.kv_get(key).map_err(s)?;
                frame.push((key.to_owned(), before));
            }
        }
        match value {
            Some(v) => core.db.kv_set(key, v, core.now()).map_err(s),
            None => core.db.kv_delete(key).map_err(s),
        }
    }
}

fn run_summary(r: &Run) -> Value {
    json!({
        "id": r.id,
        "workflow": r.workflow,
        "key": r.key,
        "title": r.title,
        "status": r.status,
        "detail": r.detail,
        "tags": r.tags,
        "subject": r.subject,
        "startedAt": schedule::iso(r.created_at),
        "endedAt": r.ended_at.map(schedule::iso),
    })
}

impl Host for DriveHost {
    fn op(&mut self, name: &str, arg: Value) -> Result<Value, String> {
        let core = self.core.clone();
        match name {
            "jget" => {
                let n = arg["name"].as_str().unwrap_or("");
                Ok(core
                    .db
                    .entry(&self.run_id, n)
                    .map_err(s)?
                    .map(|e| entry_json(&e))
                    .unwrap_or(Value::Null))
            }
            "jput" => self.put(&arg),
            "runset" => {
                let now = core.now();
                let column = match arg["field"].as_str().unwrap_or("") {
                    "title" => "title",
                    "tags" => "tags",
                    "subject" => "subject",
                    other => return Err(format!("cannot set {other}")),
                };
                let value = if column == "title" {
                    arg["value"].clone()
                } else {
                    json!(arg["value"].to_string())
                };
                core.db
                    .set_run(&self.run_id, now, &[(column, value)])
                    .map_err(s)?;
                core.platform.changed();
                Ok(Value::Null)
            }
            "pause" => {
                self.state.lock().unwrap_or_else(|e| e.into_inner()).pause = Some((
                    arg["reason"].as_str().unwrap_or("paused").to_owned(),
                    arg["held"].as_bool().unwrap_or(false),
                ));
                Ok(Value::Null)
            }
            "release" => {
                core.release_one(&self.run_id, arg["name"].as_str().unwrap_or(""));
                Ok(Value::Null)
            }
            "kvget" => {
                self.kv_gate(false)?;
                Ok(core
                    .db
                    .kv_get(arg["key"].as_str().unwrap_or(""))
                    .map_err(s)?
                    .unwrap_or(Value::Null))
            }
            "kvset" => {
                self.kv_write(arg["key"].as_str().unwrap_or(""), Some(&arg["value"]))?;
                Ok(Value::Null)
            }
            "kvdel" => {
                self.kv_write(arg["key"].as_str().unwrap_or(""), None)?;
                Ok(Value::Null)
            }
            "kvlist" => {
                self.kv_gate(false)?;
                Ok(Value::Array(
                    core.db
                        .kv_list(arg["prefix"].as_str().unwrap_or(""))
                        .map_err(s)?
                        .into_iter()
                        .map(|(k, v)| json!({ "key": k, "value": v }))
                        .collect(),
                ))
            }
            "kvtx" => {
                let action = arg["action"].as_str().unwrap_or("");
                if action == "begin" {
                    self.kv_gate(true)?;
                }
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                match action {
                    "begin" => st.undo.push(Vec::new()),
                    "commit" => {
                        if let Some(frame) = st.undo.pop()
                            && let Some(outer) = st.undo.last_mut()
                        {
                            outer.extend(frame);
                        }
                        if st.undo.is_empty() {
                            self.kv_release();
                        }
                    }
                    _ => {
                        if let Some(frame) = st.undo.pop() {
                            for (key, before) in frame.into_iter().rev() {
                                let _ = match before {
                                    Some(v) => core.db.kv_set(&key, &v, core.now()),
                                    None => core.db.kv_delete(&key),
                                };
                            }
                        }
                        if st.undo.is_empty() {
                            self.kv_release();
                        }
                    }
                }
                Ok(Value::Null)
            }
            "signal" => {
                let ttl = arg["ttlMs"].as_i64();
                let id = arg["id"].as_str();
                core.signal_address(&arg["address"], arg["value"].clone(), id, ttl)
                    .map(Value::from)
            }
            "signalall" => core
                .signal_all(
                    arg["workflow"].as_str(),
                    arg["channel"].as_str().unwrap_or(""),
                    arg["value"].clone(),
                )
                .map(Value::from),
            "start" => {
                let started = core.start_run(
                    StartSpec {
                        workflow: arg["workflow"].as_str().unwrap_or("").to_owned(),
                        version: arg["version"].as_u64().map(|v| v as u32),
                        payload: arg["payload"].clone(),
                        key: arg["key"].as_str().map(str::to_owned),
                        subject: pick(&arg, "subject").cloned(),
                        trigger: Some("start".into()),
                        ..Default::default()
                    },
                    true,
                )?;
                Ok(json!({ "runId": started.run_id }))
            }
            "runs" => {
                let filter = RunFilter {
                    workflow: arg["workflow"].as_str().map(str::to_owned),
                    status: arg["status"].as_str().map(str::to_owned),
                    key_prefix: arg["keyPrefix"].as_str().map(str::to_owned),
                    kind: arg["kind"].as_str().map(str::to_owned),
                    tag: arg["tag"].as_str().map(str::to_owned),
                    subject: arg["subject"]["key"].as_str().map(str::to_owned),
                    include_skipped: true,
                    top_level_only: false,
                    before: arg["before"].as_str().map(str::to_owned),
                    limit: Some(
                        arg["limit"]
                            .as_u64()
                            .and_then(|n| usize::try_from(n).ok())
                            .unwrap_or(500),
                    ),
                };
                Ok(Value::Array(
                    core.list_runs(&filter)?.iter().map(run_summary).collect(),
                ))
            }
            "cancel" => {
                let target = arg["runId"].as_str().unwrap_or("");
                core.cancel_run(
                    target,
                    arg["reason"].as_str().unwrap_or(""),
                    &format!("run {}", self.run_id),
                )?;
                Ok(Value::Null)
            }
            "withdraw" => {
                core.withdraw(
                    arg["runId"].as_str().unwrap_or(""),
                    arg["wait"].as_str().unwrap_or(""),
                    &format!("run {}", self.run_id),
                    arg["reason"].as_str(),
                )?;
                Ok(Value::Null)
            }
            "forge" => core
                .platform
                .forge(arg["op"].as_str().unwrap_or(""), &arg["args"]),
            other => Err(format!("unknown workflow operation `{other}`")),
        }
    }
}
