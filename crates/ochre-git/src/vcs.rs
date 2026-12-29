//! T3's source control actions on a checkout: status for the git actions control, commit with
//! T3's staging rules, push with its remote resolution, pull, and the facts its commit and pull
//! request text generation reads (`apps/server/src/vcs/GitVcsDriverCore.ts`,
//! `apps/server/src/git/GitManager.ts`). Errors carry T3's user-facing wording.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};

pub use crate::commit::{commit, commit_context, message_body};
use crate::facts;
pub use ochre_wire::git::{ChangedFile, LocalStatus, PullOutcome};

use crate::process::{STRIPPED_ENV, git, git_command, git_config_write, os_args};
use crate::worktrees::sanitize_branch_fragment;

/// A source control failure, worded for the user as T3 words it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct VcsError(pub String);

impl From<crate::CheckpointError> for VcsError {
    fn from(e: crate::CheckpointError) -> Self {
        VcsError(e.to_string())
    }
}

pub(crate) type Result<T> = std::result::Result<T, VcsError>;

pub(crate) fn run(cwd: &Path, args: &[&str]) -> Result<String> {
    let out = git(cwd, &os_args(args), &[], None, false)?;
    Ok(out.text())
}

pub(crate) fn run_ok(cwd: &Path, args: &[&str]) -> Result<Option<String>> {
    let out = git(cwd, &os_args(args), &[], None, true)?;
    Ok((out.code == 0).then(|| out.text()))
}

/// The current branch, `None` when HEAD is detached or unborn-and-detached.
pub fn current_branch(cwd: &Path) -> Result<Option<String>> {
    Ok(symbolic_ref(cwd, "HEAD")?
        .and_then(|full| full.strip_prefix("refs/heads/").map(str::to_owned)))
}

/// The ref that `name` stands for, `None` when it is missing or a commit.
pub(crate) fn symbolic_ref(cwd: &Path, name: &str) -> Result<Option<String>> {
    if let Some(found) = facts::of(cwd).and_then(|f| f.read_ref(name)) {
        return Ok(match found {
            Some(facts::Ref::Symbolic(full)) => Some(full),
            _ => None,
        });
    }
    // Not `--short`, which says `heads/main` when a tag has the branch's name.
    run_ok(cwd, &["symbolic-ref", "--quiet", name])
}

pub(crate) fn has_head(cwd: &Path) -> Result<bool> {
    Ok(run_ok(cwd, &["rev-parse", "--verify", "--quiet", "HEAD"])?.is_some())
}

/// The first remote, preferring `origin` (T3's primary remote).
pub fn primary_remote(cwd: &Path) -> Result<Option<String>> {
    let mut names = remotes(cwd)?;
    let at = names.iter().position(|n| n == "origin").unwrap_or(0);
    Ok((at < names.len()).then(|| names.swap_remove(at)))
}

fn remotes(cwd: &Path) -> Result<Vec<String>> {
    if let Some(names) = facts::of(cwd).and_then(|f| f.remotes()) {
        return Ok(names);
    }
    let text = run(cwd, &["remote"])?;
    Ok(text
        .lines()
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .collect())
}

/// The repository's default branch name: the primary remote's `HEAD`, else a `main` or
/// `master` that exists.
pub fn default_branch(cwd: &Path) -> Result<Option<String>> {
    default_branch_with(cwd, primary_remote(cwd)?.as_deref())
}

fn default_branch_with(cwd: &Path, remote: Option<&str>) -> Result<Option<String>> {
    // What an empty remote will call it, or a branch the remote has since deleted.
    let mut named = None;
    if let Some(remote) = remote {
        let head = format!("refs/remotes/{remote}/HEAD");
        if let Some(full) = symbolic_ref(cwd, &head)?
            && let Some(name) = full.strip_prefix(&format!("refs/remotes/{remote}/"))
        {
            if ref_exists(cwd, &full)? {
                return Ok(Some(name.to_owned()));
            }
            named = Some(name.to_owned());
        }
        for name in ["main", "master"] {
            if ref_exists(cwd, &format!("refs/remotes/{remote}/{name}"))? {
                return Ok(Some(name.to_owned()));
            }
        }
    }
    for name in ["main", "master"] {
        if ref_exists(cwd, &format!("refs/heads/{name}"))? {
            return Ok(Some(name.to_owned()));
        }
    }
    Ok(named)
}

/// `team/fork/fix`, a branch below `refs/remotes`, as its remote and its name there. A remote's
/// name may hold a slash, so the longest that fits is the one.
pub(crate) fn split_remote_branch(cwd: &Path, name: &str) -> Result<Option<(String, String)>> {
    let remotes = remotes(cwd)?;
    Ok(remotes
        .iter()
        .filter_map(|r| Some((r, name.strip_prefix(r)?.strip_prefix('/')?)))
        .min_by_key(|(_, branch)| branch.len())
        .map(|(r, branch)| (r.to_owned(), branch.to_owned())))
}

pub(crate) fn ref_exists(cwd: &Path, full: &str) -> Result<bool> {
    if let Some(found) = facts::of(cwd).and_then(|f| f.read_ref(full)) {
        return Ok(found.is_some());
    }
    Ok(run_ok(cwd, &["show-ref", "--verify", "--quiet", full])?.is_some())
}

/// The folders whose last status had no change to a tracked file.
fn clean() -> &'static Mutex<HashSet<PathBuf>> {
    static CLEAN: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    CLEAN.get_or_init(Mutex::default)
}

/// T3's local status, from `git status --porcelain=2 --branch -z` and line counts.
pub fn local_status(cwd: &Path) -> Result<LocalStatus> {
    local_status_and_default(cwd).map(|(status, _)| status)
}

/// [`local_status`], and the [`default_branch`] it was compared with.
pub fn local_status_and_default(cwd: &Path) -> Result<(LocalStatus, Option<String>)> {
    let status = || {
        let args = os_args(&[
            "status",
            "--porcelain=2",
            "--branch",
            "-z",
            "--untracked-files=all",
        ]);
        git(cwd, &args, &[], None, false)
    };
    // Empty on an unborn branch. It leaves the index to the status beside it.
    let numstat = || {
        let args = os_args(&["diff", "HEAD", "--numstat", "-z"]);
        let env = [("GIT_OPTIONAL_LOCKS", "0".into())];
        git(cwd, &args, &env, None, true)
    };
    let branches = || -> Result<(bool, Option<String>)> {
        let remote = primary_remote(cwd)?;
        let default = default_branch_with(cwd, remote.as_deref())?;
        Ok((remote.is_some(), default))
    };
    let was_clean = clean().lock().expect("clean folders").contains(cwd);
    let (out, counted, branches) = std::thread::scope(|scope| {
        // Without changes there is nothing to count, so a folder that had none waits for the status.
        let numstat = (!was_clean).then(|| scope.spawn(numstat));
        let branches = scope.spawn(branches);
        (
            status(),
            numstat.map(crate::diff::joined),
            crate::diff::joined(branches),
        )
    });
    let out = out?;
    let (has_primary_remote, default) = branches?;
    let raw = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut status = LocalStatus::default();
    let mut paths: Vec<String> = Vec::new();
    let mut untracked: Vec<String> = Vec::new();
    // Git leaves `branch.ab` out when the upstream's ref is gone (a deleted branch, pruned), and
    // on an unborn branch, which can still follow a fetched one.
    let (mut compared, mut unborn) = (false, false);
    let mut entries = raw.split('\0').peekable();
    while let Some(entry) = entries.next() {
        if let Some(head) = entry.strip_prefix("# branch.head ") {
            // Git's marker is also a name a branch can have (T3 #59239).
            status.ref_name = if head == "(detached)" {
                current_branch(cwd)?
            } else {
                Some(head.to_owned())
            };
        } else if let Some(up) = entry.strip_prefix("# branch.upstream ") {
            status.upstream = Some(up.to_owned());
        } else if entry == "# branch.oid (initial)" {
            unborn = true;
        } else if let Some(ab) = entry.strip_prefix("# branch.ab ") {
            compared = true;
            let mut parts = ab.split(' ');
            status.ahead = parts
                .next()
                .and_then(|a| a.trim_start_matches('+').parse().ok())
                .unwrap_or(0);
            status.behind = parts
                .next()
                .and_then(|b| b.trim_start_matches('-').parse().ok())
                .unwrap_or(0);
        } else if let Some(rest) = entry.strip_prefix("1 ") {
            paths.push(rest.splitn(8, ' ').nth(7).unwrap_or_default().to_owned());
        } else if let Some(rest) = entry.strip_prefix("2 ") {
            paths.push(rest.splitn(9, ' ').nth(8).unwrap_or_default().to_owned());
            entries.next();
        } else if let Some(rest) = entry.strip_prefix("u ") {
            paths.push(rest.splitn(10, ' ').nth(9).unwrap_or_default().to_owned());
        } else if let Some(path) = entry.strip_prefix("? ") {
            untracked.push(path.to_owned());
        }
    }
    if !compared && !unborn {
        status.upstream = None;
    }
    let mut counts: HashMap<String, (u64, u64)> = HashMap::new();
    if paths.is_empty() {
        clean()
            .lock()
            .expect("clean folders")
            .insert(cwd.to_owned());
    } else {
        clean().lock().expect("clean folders").remove(cwd);
    }
    if !unborn && !paths.is_empty() {
        let counted = counted.unwrap_or_else(numstat)?;
        let text = String::from_utf8_lossy(&counted.stdout).into_owned();
        let mut parts = text.split('\0');
        while let Some(head) = parts.next() {
            let mut cols = head.splitn(3, '\t');
            let (Some(ins), Some(del), Some(path)) = (cols.next(), cols.next(), cols.next()) else {
                continue;
            };
            let path = if path.is_empty() {
                parts.next();
                parts.next().unwrap_or_default().to_owned()
            } else {
                path.to_owned()
            };
            counts.insert(path, (ins.parse().unwrap_or(0), del.parse().unwrap_or(0)));
        }
    }
    for path in paths.iter().chain(&untracked) {
        let (insertions, deletions) = counts
            .get(path)
            .copied()
            .unwrap_or_else(|| (count_lines(&cwd.join(path)), 0));
        status.insertions += insertions;
        status.deletions += deletions;
        status.files.push(ChangedFile {
            path: path.clone(),
            insertions,
            deletions,
        });
    }
    status.files.sort_by(|a, b| a.path.cmp(&b.path));
    status.has_working_tree_changes = !status.files.is_empty();
    status.has_primary_remote = has_primary_remote;
    status.is_default_ref = status.ref_name.is_some() && status.ref_name == default;
    Ok((status, default))
}

/// Lines of a new file (none for a binary or unreadable one).
fn count_lines(path: &Path) -> u64 {
    let Ok(bytes) = std::fs::read(path) else {
        return 0;
    };
    if bytes.iter().take(8000).any(|&b| b == 0) {
        return 0;
    }
    let n = bytes.iter().filter(|&&b| b == b'\n').count() as u64;
    n + u64::from(!bytes.is_empty() && !bytes.ends_with(b"\n"))
}

/// Commits on HEAD that `base` lacks.
pub fn ahead_of(cwd: &Path, base: &str) -> Result<Option<u64>> {
    let range = format!("{base}..HEAD");
    Ok(run_ok(cwd, &["rev-list", "--count", &range])?.and_then(|n| n.parse().ok()))
}

/// Follows a remote that changed its default branch: no fetch before Git 2.48 moves a
/// `<remote>/HEAD` that exists (T3 #45725). It is another round trip, so at most every five
/// minutes, and not where Git's own setting keeps the old one.
fn refresh_remote_head(cwd: &Path, remote: &str) -> Result<()> {
    use std::time::{Duration, Instant};
    const EVERY: Duration = Duration::from_secs(5 * 60);
    static ASKED: OnceLock<Mutex<HashMap<(String, String), Instant>>> = OnceLock::new();

    let follow = config(cwd, &format!("remote.{remote}.followRemoteHEAD"))?.unwrap_or_default();
    if follow == "never" || follow.starts_with("warn") {
        return Ok(());
    }
    let common = run(
        cwd,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    {
        let mut asked = ASKED
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        asked.retain(|_, at| at.elapsed() < EVERY);
        let key = (common, remote.to_owned());
        if asked.contains_key(&key) {
            return Ok(());
        }
        asked.insert(key, Instant::now());
    }
    let out = git(
        cwd,
        &os_args(&["ls-remote", "--symref", "--", remote, "HEAD"]),
        &[("GIT_TERMINAL_PROMPT", OsString::from("0"))],
        None,
        true,
    )?;
    let text = out.text();
    let Some(name) = text.lines().find_map(|l| {
        l.strip_prefix("ref: refs/heads/")?
            .strip_suffix("\tHEAD")
            .map(str::to_owned)
    }) else {
        return Ok(());
    };
    let head = format!("refs/remotes/{remote}/HEAD");
    let wanted = format!("refs/remotes/{remote}/{name}");
    // Written only when it changes: every write also adds to the ref's log.
    if run_ok(cwd, &["symbolic-ref", "--quiet", &head])?.as_deref() != Some(&wanted) {
        // Fails without writing when the new default has not been fetched.
        run_ok(cwd, &["remote", "set-head", "--", remote, &name])?;
    }
    Ok(())
}

/// Fetches the upstream's remote quietly (T3's `refreshStatusUpstream`).
pub fn fetch_upstream(cwd: &Path) -> Result<()> {
    let Some(branch) = current_branch(cwd)? else {
        return Ok(());
    };
    let key = format!("branch.{branch}.remote");
    let Some(remote) = config(cwd, &key)?.filter(|r| r != ".") else {
        return Ok(());
    };
    let fetched = git(
        cwd,
        &os_args(&["fetch", "--quiet", "--no-tags", "--", &remote]),
        &[("GIT_TERMINAL_PROMPT", OsString::from("0"))],
        None,
        true,
    )?;
    if fetched.code == 0 {
        let _ = refresh_remote_head(cwd, &remote);
    }
    Ok(())
}

/// `git init` (T3's `vcs.init`: nothing else).
pub fn init(cwd: &Path) -> Result<()> {
    run(cwd, &["init"])
        .map(|_| ())
        .map_err(|_| VcsError("git init failed".into()))
}

pub(crate) fn git_dir_file(cwd: &Path, name: &str) -> Result<PathBuf> {
    let p = run(cwd, &["rev-parse", "--git-path", name])?;
    Ok(cwd.join(p))
}

pub(crate) fn uuid_like() -> String {
    format!(
        "{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    )
}

/// What a commit step reports while it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitEvent {
    HookStarted(String),
    HookOutput(String),
    HookFinished(String),
}

/// A commit's outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitOutcome {
    Created { sha: String },
    NothingToCommit,
}

/// What a traced git run produced.
pub(crate) struct Traced {
    pub(crate) code: i32,
    pub(crate) output: String,
    /// Set when a pre-push hook run by the command itself exited non-zero (T3 #56389).
    pre_push_failure: Option<String>,
}

/// Tracks the hooks of one traced command from git's trace2 records, telling a hook the command
/// started from one started by a Git that a hook (or a `git` wrapper) ran (T3 #56389, #56643).
#[derive(Default)]
struct HookWatch {
    seen_sids: Vec<String>,
    /// (session, child id) to (hook name, sid, nested) for hooks still running.
    running: HashMap<(String, i64), (String, String, bool)>,
    pre_push_failure: Option<String>,
}

impl HookWatch {
    fn is_nested(&self, sid: &str) -> bool {
        self.seen_sids.iter().any(|seen| {
            sid.strip_prefix(seen.as_str())
                .is_some_and(|r| r.starts_with('/'))
        }) || self.running.values().any(|(_, other, _)| other != sid)
    }

    fn start(&mut self, record: &serde_json::Value, name: &str) {
        let sid = record["sid"].as_str().unwrap_or_default().to_owned();
        let nested = self.is_nested(&sid);
        let child = record["child_id"].as_i64().unwrap_or(-1);
        self.running
            .insert((sid.clone(), child), (name.to_owned(), sid, nested));
    }

    fn see(&mut self, record: &serde_json::Value) {
        if let Some(sid) = record["sid"].as_str()
            && !self.seen_sids.iter().any(|s| s == sid)
        {
            self.seen_sids.push(sid.to_owned());
        }
    }

    /// Ends a hook; returns its name when the record closes a hook child.
    fn finish(&mut self, record: &serde_json::Value) -> Option<String> {
        let sid = record["sid"].as_str().unwrap_or_default().to_owned();
        let child = record["child_id"].as_i64().unwrap_or(-1);
        let (name, _, nested) = self.running.remove(&(sid, child))?;
        let code = record["code"].as_i64();
        if name == "pre-push" && !nested && code != Some(0) {
            let status = code.map_or_else(
                || "failed".to_owned(),
                |c| format!("exited with status {c}"),
            );
            self.pre_push_failure = Some(format!(
                "The pre-push hook {status}. Push this branch from a terminal to see its output."
            ));
        }
        Some(name)
    }
}

/// Runs git with `GIT_TRACE2_EVENT` pointed at a file it tails for hook starts and ends, and
/// passes each output line on while a hook runs.
pub(crate) fn run_traced(
    cwd: &Path,
    args: &[String],
    env: &[(&'static str, OsString)],
    stdin: Option<Vec<u8>>,
    on_event: &mut dyn FnMut(CommitEvent),
) -> Result<Traced> {
    let trace = std::env::temp_dir().join(format!(
        "ochre-git-trace2-{}-{}.json",
        std::process::id(),
        uuid_like()
    ));
    let mut command = git_command();
    command.current_dir(cwd).arg("-c").arg("core.quotepath=off");
    #[cfg(windows)]
    command.arg("-c").arg("core.longpaths=true");
    command.args(args);
    for name in STRIPPED_ENV {
        command.env_remove(name);
    }
    for (name, value) in env {
        command.env(name, value);
    }
    command
        .env("GIT_TRACE2_EVENT", &trace)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let mut child = command
        .spawn()
        .map_err(|e| VcsError(format!("could not run git: {e}")))?;
    if let (Some(bytes), Some(mut pipe)) = (stdin, child.stdin.take()) {
        std::thread::spawn(move || {
            use std::io::Write;
            let _ = pipe.write_all(&bytes);
        });
    }
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let readers: Vec<_> = [
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|pipe| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(pipe)
                .lines()
                .map_while(std::result::Result::ok)
            {
                let _ = tx.send(line);
            }
        })
    })
    .collect();
    drop(tx);
    let mut all = String::new();
    let mut seen = 0u64;
    let mut hooks: Vec<String> = Vec::new();
    let mut watch = HookWatch::default();
    let mut tail = |hooks: &mut Vec<String>, on_event: &mut dyn FnMut(CommitEvent)| {
        let Ok(mut file) = std::fs::File::open(&trace) else {
            return;
        };
        if file.seek(SeekFrom::Start(seen)).is_err() {
            return;
        }
        let mut text = String::new();
        let _ = file.read_to_string(&mut text);
        let complete = text.rfind('\n').map_or(0, |i| i + 1);
        seen += complete as u64;
        for line in text[..complete].lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            watch.see(&v);
            if v["event"].as_str() == Some("child_exit") {
                watch.finish(&v);
            }
            let Some(name) = v["hook_name"]
                .as_str()
                .map(str::trim)
                .filter(|n| !n.is_empty())
            else {
                continue;
            };
            match v["event"].as_str() {
                Some("child_start") => {
                    watch.start(&v, name);
                    hooks.push(name.to_owned());
                    on_event(CommitEvent::HookStarted(name.to_owned()));
                }
                Some("child_exit") => {
                    hooks.retain(|h| h != name);
                    on_event(CommitEvent::HookFinished(name.to_owned()));
                }
                _ => {}
            }
        }
    };
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(line) => {
                tail(&mut hooks, on_event);
                if !hooks.is_empty() {
                    on_event(CommitEvent::HookOutput(line.clone()));
                }
                all.push_str(&line);
                all.push('\n');
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => tail(&mut hooks, on_event),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    for r in readers {
        let _ = r.join();
    }
    let status = child.wait().map_err(|e| VcsError(e.to_string()))?;
    tail(&mut hooks, on_event);
    let _ = std::fs::remove_file(&trace);
    Ok(Traced {
        code: status.code().unwrap_or(-1),
        output: all,
        pre_push_failure: watch.pre_push_failure,
    })
}

/// A push's outcome (T3's `push` result).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushOutcome {
    Pushed {
        branch: String,
        upstream_branch: String,
        set_upstream: bool,
    },
    UpToDate {
        branch: String,
    },
}

fn config(cwd: &Path, key: &str) -> Result<Option<String>> {
    if let Some(facts) = facts::of(cwd) {
        let value = facts.value(key).map(str::trim).filter(|v| !v.is_empty());
        return Ok(value.map(str::to_owned));
    }
    Ok(run_ok(cwd, &["config", "--get", key])?.filter(|v| !v.is_empty()))
}

fn set_config(cwd: &Path, key: &str, value: &str) -> Result<()> {
    let out = git_config_write(cwd, &["config", key, value])?;
    if out.code == 0 {
        Ok(())
    } else {
        Err(VcsError(out.stderr_text()))
    }
}

/// Where a branch pushes.
struct PushTarget {
    remote: String,
    /// The branch on the remote.
    branch: String,
    /// The push gives the branch an upstream of its own.
    publishes: bool,
    /// The remote (`.` for this repository) and branch it follows without being that branch.
    base: Option<(String, String)>,
    /// The push goes to another remote than the one the branch is pulled from.
    elsewhere: bool,
}

/// Where a branch pushes (T3's `resolvePushDestination`): to its upstream only when that is the
/// same branch. An upstream of another name is what the branch was cut from, and pushing there
/// would write a feature's commits to a shared branch. `None` without a remote.
fn push_target(cwd: &Path, branch: &str) -> Result<Option<PushTarget>> {
    let configured = match config(cwd, &format!("branch.{branch}.pushRemote"))? {
        Some(r) => Some(r),
        None => config(cwd, "remote.pushDefault")?,
    };
    let merge = config(cwd, &format!("branch.{branch}.merge"))?
        .and_then(|m| m.strip_prefix("refs/heads/").map(str::to_owned));
    let upstream = config(cwd, &format!("branch.{branch}.remote"))?.zip(merge);
    if let Some((remote, name)) = &upstream
        && remote != "."
        && (name == branch || *branch == format!("{remote}/{name}"))
    {
        return Ok(Some(PushTarget {
            elsewhere: configured.as_ref().is_some_and(|c| c != remote),
            remote: configured.unwrap_or_else(|| remote.clone()),
            branch: name.clone(),
            publishes: false,
            base: None,
        }));
    }
    let remote = match configured {
        Some(r) => Some(r),
        None => primary_remote(cwd)?,
    };
    Ok(remote.map(|remote| {
        let local = upstream.as_ref().is_some_and(|(r, _)| r == ".");
        let name = branch
            .strip_prefix(&format!("{remote}/"))
            .filter(|_| !local)
            .unwrap_or(branch);
        PushTarget {
            branch: name.to_owned(),
            remote,
            publishes: true,
            base: upstream,
            elsewhere: false,
        }
    }))
}

/// The remote a branch is pushed to and its name there.
pub fn push_destination(cwd: &Path, branch: &str) -> Result<Option<(String, String)>> {
    Ok(push_target(cwd, branch)?.map(|t| (t.remote, t.branch)))
}

/// Whether a branch is pushed to another remote than the one it is pulled from, so that being level
/// with its upstream says nothing of what was pushed.
pub fn pushes_elsewhere(cwd: &Path, branch: &str) -> Result<bool> {
    Ok(push_target(cwd, branch)?.is_some_and(|t| t.elsewhere))
}

/// What the remote itself says a branch is at: `Some(None)` when it has no such branch, `None`
/// when it did not answer.
fn on_remote(cwd: &Path, remote: &str, branch: &str) -> Result<Option<Option<String>>> {
    let full = format!("refs/heads/{branch}");
    let out = git(
        cwd,
        &os_args(&["ls-remote", "--refs", "--", remote, &full]),
        &[("GIT_TERMINAL_PROMPT", OsString::from("0"))],
        None,
        true,
    )?;
    if out.code != 0 {
        return Ok(None);
    }
    // Git also lists refs that only end in the same name.
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    Ok(Some(
        text.lines()
            .filter_map(|l| l.split_once('\t'))
            .find(|(_, name)| *name == full)
            .map(|(sha, _)| sha.to_owned()),
    ))
}

/// Whether a branch level with its upstream still has something to push: the remote has deleted
/// it since (T3 #29619), or it is pushed to a remote that lacks it (T3 #24047).
fn missing_there(cwd: &Path, local: &str, target: &PushTarget) -> Result<bool> {
    let (remote, branch) = (target.remote.as_str(), target.branch.as_str());
    // Asking reads the fetch URL, which says nothing of another push URL.
    let fetch = run_ok(cwd, &["remote", "get-url", "--", remote])?;
    let push = ["remote", "get-url", "--push", "--all", "--", remote];
    if fetch != run_ok(cwd, &push)? {
        return Ok(true);
    }
    Ok(match on_remote(cwd, remote, branch)? {
        Some(None) => true,
        Some(Some(sha)) => {
            let local = format!("refs/heads/{local}");
            target.elsewhere
                && run_ok(cwd, &["merge-base", "--is-ancestor", &local, &sha])?.is_none()
        }
        None => target.elsewhere,
    })
}

/// Keeps what a branch was cut from before its first push replaces that upstream.
fn record_base(cwd: &Path, branch: &str, base: &(String, String)) -> Result<()> {
    for key in [
        "t3-merge-base-ref",
        "t3-merge-base",
        "gh-merge-base",
        "ochre-base",
    ] {
        if config(cwd, &format!("branch.{branch}.{key}"))?.is_some() {
            return Ok(());
        }
    }
    let base_ref = match base {
        (remote, name) if remote == "." => format!("refs/heads/{name}"),
        (remote, name) => format!("refs/remotes/{remote}/{name}"),
    };
    let key = format!("branch.{branch}.t3-merge-base-ref");
    set_config(cwd, &key, &base_ref)
}

/// Pushes the current branch (T3's `pushCurrentBranch`): to the branch [`push_target`] names,
/// never forced. A branch without an upstream of its own gets one.
pub fn push(cwd: &Path) -> Result<PushOutcome> {
    push_branch(cwd, None)
}

/// [`push`], refused when the checkout is no longer on `expected`.
pub fn push_branch(cwd: &Path, expected: Option<&str>) -> Result<PushOutcome> {
    let Some(branch) = current_branch(cwd)? else {
        return Err(VcsError("Cannot push from detached HEAD.".into()));
    };
    if let Some(expected) = expected.filter(|e| *e != branch) {
        return Err(VcsError(format!(
            "{expected} is no longer checked out at {}. Nothing was pushed.",
            cwd.display()
        )));
    }
    let Some(destination) = push_target(cwd, &branch)? else {
        return Err(VcsError(
            "Cannot push because no git remote is configured for this repository.".into(),
        ));
    };
    if destination.base.as_ref().is_none_or(|(r, _)| r != ".") {
        let status = local_status(cwd)?;
        if status.ref_name.as_ref() == Some(&branch)
            && status.ahead == 0
            && status.behind == 0
            && status.upstream.is_some()
            && (destination.publishes || !missing_there(cwd, &branch, &destination)?)
        {
            return Ok(PushOutcome::UpToDate { branch });
        }
    }
    let PushTarget {
        remote,
        branch: target,
        publishes,
        base,
        ..
    } = destination;
    if let Some(base) = &base {
        record_base(cwd, &branch, base)?;
    }
    send(cwd, branch, remote, target, publishes)
}

/// Pushes the current branch to `remote`, which becomes its upstream (T3's publish flow).
pub fn push_to(cwd: &Path, remote: &str) -> Result<PushOutcome> {
    let Some(branch) = current_branch(cwd)? else {
        return Err(VcsError("Cannot push from detached HEAD.".into()));
    };
    let target = branch
        .strip_prefix(&format!("{remote}/"))
        .unwrap_or(&branch)
        .to_owned();
    send(cwd, branch, remote.to_owned(), target, true)
}

fn send(
    cwd: &Path,
    branch: String,
    remote: String,
    target: String,
    publishes: bool,
) -> Result<PushOutcome> {
    // By its own ref: a checkout that moves meanwhile cannot send another branch's commits.
    let refspec = format!("refs/heads/{branch}:refs/heads/{target}");
    let args = ["push", "--", remote.as_str(), refspec.as_str()].map(String::from);
    let out = run_traced(
        cwd,
        &args,
        &[("GIT_TERMINAL_PROMPT", OsString::from("0"))],
        None,
        &mut |_| {},
    )?;
    if out.code != 0 {
        let detail = out
            .pre_push_failure
            .unwrap_or_else(|| out.output.trim().to_owned());
        return Err(VcsError(format!("Could not push {branch}: {detail}")));
    }
    if publishes {
        let set = |key: String, value: &str| set_config(cwd, &key, value);
        let merge = format!("refs/heads/{target}");
        if set(format!("branch.{branch}.remote"), &remote).is_err()
            || set(format!("branch.{branch}.merge"), &merge).is_err()
        {
            return Err(VcsError(format!(
                "Pushed {branch} to {remote}/{target}, but could not record it as the branch's upstream. Set the upstream, then try again."
            )));
        }
        if matches!(
            config(cwd, "branch.autoSetupRebase")?.as_deref(),
            Some("always" | "remote")
        ) {
            let _ = set(format!("branch.{branch}.rebase"), "true");
        }
    }
    Ok(PushOutcome::Pushed {
        branch,
        upstream_branch: target,
        set_upstream: publishes,
    })
}

/// Whether the remote has the branch at its local commit, asked of the remote itself (T3's
/// `verifyPublishedPrHead`).
pub fn check_published(cwd: &Path, branch: &str) -> Result<()> {
    let not_pushed =
        || VcsError("Current branch has not been pushed. Push before creating a PR.".into());
    let PushTarget {
        remote,
        branch: target,
        ..
    } = push_target(cwd, branch)?.ok_or_else(not_pushed)?;
    let local = run(cwd, &["rev-parse", &format!("refs/heads/{branch}")])?;
    match on_remote(cwd, &remote, &target)? {
        None => Err(VcsError(
            "Could not verify the remote branch for the pull request.".into(),
        )),
        Some(Some(sha)) if sha == local => Ok(()),
        Some(Some(_)) => Err(VcsError(
            "The remote branch points to a different commit. Push before opening the pull request."
                .into(),
        )),
        Some(None) => Err(not_pushed()),
    }
}

/// One lock per checkout, so a manual pull and an automatic one never run together (T3 #52950).
fn checkout_lock(cwd: &Path) -> std::sync::Arc<std::sync::Mutex<()>> {
    use std::sync::{Arc, Mutex, OnceLock};
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let key = crate::refs::work_tree_root(cwd)
        .ok()
        .flatten()
        .unwrap_or_else(|| cwd.to_path_buf());
    let key = PathBuf::from(key.to_string_lossy().replace('\\', "/").to_lowercase());
    let mut locks = LOCKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    Arc::clone(locks.entry(key).or_default())
}

/// `git pull --ff-only` on the current branch.
pub fn pull(cwd: &Path) -> Result<PullOutcome> {
    pull_if(cwd, || true)?.ok_or_else(|| VcsError("The checkout changed.".into()))
}

/// Pulls when `still_due` says so once the checkout's lock is held: the check an automatic pull
/// makes again after waiting for a manual one. `None` when it no longer is.
pub fn pull_if(cwd: &Path, still_due: impl FnOnce() -> bool) -> Result<Option<PullOutcome>> {
    let lock = checkout_lock(cwd);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    if !still_due() {
        return Ok(None);
    }
    pull_unlocked(cwd).map(Some)
}

fn pull_unlocked(cwd: &Path) -> Result<PullOutcome> {
    let Some(branch) = current_branch(cwd)? else {
        return Err(VcsError("Cannot pull from detached HEAD.".into()));
    };
    // From the config: the remote copy of the upstream can be missing here, and the pull fetches
    // it (T3 #49250).
    let remote = config(cwd, &format!("branch.{branch}.remote"))?;
    let merge = config(cwd, &format!("branch.{branch}.merge"))?;
    let upstream = match (remote, merge.as_deref()) {
        (Some(remote), Some(merge)) => {
            let name = merge.strip_prefix("refs/heads/").unwrap_or(merge);
            if remote == "." {
                name.to_owned()
            } else {
                format!("{remote}/{name}")
            }
        }
        _ => {
            return Err(VcsError(
                "Current branch has no upstream configured. Push with upstream first.".into(),
            ));
        }
    };
    let head = || run_ok(cwd, &["rev-parse", "--verify", "--quiet", "HEAD"]);
    let before = head()?;
    let out = git(
        cwd,
        &os_args(&["pull", "--ff-only"]),
        &[("GIT_TERMINAL_PROMPT", OsString::from("0"))],
        None,
        true,
    )?;
    if out.code != 0 {
        return Err(VcsError(out.stderr_text()));
    }
    let after = head()?;
    Ok(PullOutcome {
        pulled: before != after,
        ref_name: branch,
        upstream: Some(upstream),
    })
}

/// The last 20 commit subjects (T3's repository-conventions examples).
pub fn recent_subjects(cwd: &Path) -> Vec<String> {
    run_ok(
        cwd,
        &[
            "log",
            "-n",
            "20",
            "--no-merges",
            "--no-show-signature",
            "--encoding=UTF-8",
            "--pretty=format:%s",
        ],
    )
    .ok()
    .flatten()
    .map(|t| {
        t.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect()
    })
    .unwrap_or_default()
}

/// A guide file at the checkout's root (`AGENTS.md`, `CLAUDE.md`): a regular file inside it, at
/// most 20,000 bytes, trimmed; empty otherwise.
pub fn root_doc(cwd: &Path, name: &str) -> String {
    let path = cwd.join(name);
    let (Ok(real), Ok(root)) = (path.canonicalize(), cwd.canonicalize()) else {
        return String::new();
    };
    match std::fs::metadata(&real) {
        Ok(m) if m.is_file() && m.len() <= 20_000 && real.starts_with(&root) => {
            std::fs::read_to_string(&real)
                .map(|t| t.trim().to_owned())
                .unwrap_or_default()
        }
        _ => String::new(),
    }
}

/// T3's `sanitizeFeatureBranchName`: a sanitized fragment under `feature/` unless it has its
/// own prefix.
pub fn sanitize_feature_branch_name(raw: &str) -> String {
    let s = sanitize_branch_fragment(raw);
    if s.contains('/') {
        s
    } else {
        format!("feature/{s}")
    }
}

/// T3's `resolveAutoFeatureBranchName`: each path segment gets `-2`, `-3`… until no local branch
/// (case-insensitively) takes it, and the last also when a branch lives under it.
pub fn resolve_feature_branch_name(cwd: &Path, name: &str) -> Result<String> {
    let text = run(
        cwd,
        &["for-each-ref", "--format=%(refname:strip=2)", "refs/heads/"],
    )?;
    Ok(resolve_against(
        &text.lines().map(str::to_lowercase).collect::<Vec<_>>(),
        name,
    ))
}

fn resolve_against(taken: &[String], name: &str) -> String {
    let parts: Vec<&str> = name.split('/').collect();
    let mut resolved = String::new();
    for (i, part) in parts.iter().enumerate() {
        let base = if resolved.is_empty() {
            (*part).to_owned()
        } else {
            format!("{resolved}/{part}")
        };
        let mut candidate = base.clone();
        let mut suffix = 2;
        loop {
            let c = candidate.to_lowercase();
            let used = taken.contains(&c)
                || (i == parts.len() - 1 && taken.iter().any(|t| t.starts_with(&format!("{c}/"))));
            if !used {
                break;
            }
            candidate = format!("{base}-{suffix}");
            suffix += 1;
        }
        resolved = candidate;
    }
    resolved
}

/// The GitHub `owner/name` a remote points at (`https://github.com/o/r.git`,
/// `git@github.com:o/r.git`), with its host.
pub fn github_repo(cwd: &Path, remote: &str) -> Result<Option<(String, String)>> {
    let Some(url) = config(cwd, &format!("remote.{remote}.url"))? else {
        return Ok(None);
    };
    Ok(parse_github_url(&url))
}

/// One open layer of a stack, bottom to top.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CascadeLayer {
    pub number: u64,
    pub head_branch: String,
    pub head_sha: String,
}

/// Why a stack rebase stopped (T3's `GitHubStackRebaseConflictError` and
/// `GitHubStackRebaseGitError`); `completed` layers were rebased and pushed before it.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CascadeError {
    #[error(
        "PR #{number} conflicts with the layer below it. {completed} layers were rebased; resolve #{number} with `gh stack rebase` and push."
    )]
    Conflict { number: u64, completed: usize },
    /// The branch moved on the host since the layer was read (the push lease failed).
    #[error(
        "The stack changed at PR #{number} after {completed} layers. Earlier updates remain on GitHub. Refresh it before trying again."
    )]
    Moved { number: u64, completed: usize },
    #[error("Stack rebase stopped at PR #{number} while {step}. {completed} layers were rebased.")]
    Git {
        step: &'static str,
        number: u64,
        completed: usize,
        detail: String,
    },
}

/// T3's `cascadeRebaseStack`: replays each layer onto the rebased layer below it, bottom to
/// top, in a scratch clone at `dir`, and pushes the layers that changed with a lease on the
/// head that was read. `merged_head` is the last head of the merged layer under the bottom
/// open one (a squash or rebase merge leaves its commits outside the base's history).
/// Returns how many layers were handled.
pub fn cascade_rebase(
    dir: &Path,
    remote_url: &str,
    base: &str,
    layers: &[CascadeLayer],
    merged_head: Option<&str>,
) -> std::result::Result<usize, CascadeError> {
    let Some(first) = layers.first() else {
        return Ok(0);
    };
    let step_err = |step: &'static str, number: u64, completed: usize| {
        move |e: crate::CheckpointError| CascadeError::Git {
            step,
            number,
            completed,
            detail: e.to_string(),
        }
    };
    let env: [(&'static str, OsString); 1] = [("GIT_TERMINAL_PROMPT", "0".into())];
    let cmd = |args: &[&str], allow: bool| {
        let mut full = vec![
            "-c",
            "user.name=Ochre",
            "-c",
            "user.email=noreply@ochre.invalid",
        ];
        full.extend_from_slice(args);
        git(dir, &os_args(&full), &env, None, allow)
    };
    std::fs::create_dir_all(dir).map_err(|e| CascadeError::Git {
        step: "preparing",
        number: first.number,
        completed: 0,
        detail: e.to_string(),
    })?;
    cmd(&["init", "--quiet"], false).map_err(step_err("preparing", first.number, 0))?;
    cmd(&["remote", "add", "origin", remote_url], false).map_err(step_err(
        "preparing",
        first.number,
        0,
    ))?;
    let mut fetch: Vec<String> = vec![
        "fetch".into(),
        "--quiet".into(),
        "--no-tags".into(),
        "origin".into(),
        format!("+refs/heads/{base}:refs/remotes/origin/{base}"),
    ];
    for l in layers {
        fetch.push(format!(
            "+refs/heads/{0}:refs/remotes/origin/{0}",
            l.head_branch
        ));
    }
    let fetch: Vec<&str> = fetch.iter().map(String::as_str).collect();
    cmd(&fetch, false).map_err(step_err("fetching", first.number, 0))?;
    let mut parent_old = format!("origin/{base}");
    let mut parent_new = parent_old.clone();
    let merged_parent = match merged_head {
        Some(m) => {
            let out = cmd(&["merge-base", "--is-ancestor", m, &first.head_sha], true)
                .map_err(step_err("reading the fork point", first.number, 0))?;
            (out.code == 0).then(|| m.to_owned())
        }
        None => None,
    };
    for (index, layer) in layers.iter().enumerate() {
        let upstream = if index == 0 {
            match &merged_parent {
                Some(m) => m.clone(),
                None => cmd(&["merge-base", &parent_old, &layer.head_sha], false)
                    .map_err(step_err("reading the fork point", layer.number, index))?
                    .text(),
            }
        } else {
            parent_old.clone()
        };
        cmd(&["checkout", "--quiet", "--detach", &layer.head_sha], false).map_err(step_err(
            "checking out",
            layer.number,
            index,
        ))?;
        let rebase = cmd(
            &["rebase", "--quiet", "--onto", &parent_new, &upstream],
            true,
        )
        .map_err(step_err("rebasing", layer.number, index))?;
        if rebase.code != 0 {
            let _ = cmd(&["rebase", "--abort"], true);
            return Err(CascadeError::Conflict {
                number: layer.number,
                completed: index,
            });
        }
        let rebased = cmd(&["rev-parse", "HEAD"], false)
            .map_err(step_err("rebasing", layer.number, index))?
            .text();
        if rebased != layer.head_sha {
            let lease = format!(
                "--force-with-lease=refs/heads/{}:{}",
                layer.head_branch, layer.head_sha
            );
            let spec = format!("{rebased}:refs/heads/{}", layer.head_branch);
            let pushed = cmd(&["push", "--quiet", &lease, "origin", &spec], true)
                .map_err(step_err("pushing", layer.number, index))?;
            if pushed.code != 0 {
                let detail = pushed.stderr_text();
                return Err(if detail.contains("stale info") {
                    CascadeError::Moved {
                        number: layer.number,
                        completed: index,
                    }
                } else {
                    CascadeError::Git {
                        step: "pushing",
                        number: layer.number,
                        completed: index,
                        detail,
                    }
                });
            }
        }
        parent_old = layer.head_sha.clone();
        parent_new = rebased;
    }
    Ok(layers.len())
}

/// The URL git would fetch `remote` from (with `url.*.insteadOf` applied).
pub fn remote_url(cwd: &Path, remote: &str) -> Result<String> {
    run(cwd, &["remote", "get-url", "--", remote])
}

/// The remote whose URL is `host`'s repository `repository` (compared without case).
pub fn remote_for_repo(cwd: &Path, host: &str, repository: &str) -> Result<Option<String>> {
    for remote in run(cwd, &["remote"])?.lines().map(str::trim) {
        if remote.is_empty() {
            continue;
        }
        if let Some((h, r)) = github_repo(cwd, remote)?
            && h.eq_ignore_ascii_case(host)
            && r.eq_ignore_ascii_case(repository)
        {
            return Ok(Some(remote.to_owned()));
        }
    }
    Ok(None)
}

/// The remote of `host` whose repository change requests are opened in, with that repository, as
/// `gh` and `glab` choose it (T3's `selectGitHubBaseRepository`): the one `gh repo set-default`
/// marked, else the first of `upstream`, `github` and `origin`. `None` when no name tells.
pub fn base_repository(cwd: &Path, host: &str) -> Result<Option<(String, String)>> {
    let mut ranked: Vec<(usize, String, String)> = Vec::new();
    for remote in run(cwd, &["remote"])?.lines().filter(|r| !r.is_empty()) {
        let Some((_, repo)) =
            github_repo(cwd, remote)?.filter(|(h, _)| h.eq_ignore_ascii_case(host))
        else {
            continue;
        };
        match config(cwd, &format!("remote.{remote}.gh-resolved"))?.as_deref() {
            Some("base") => return Ok(Some((remote.to_owned(), repo))),
            Some(named) if named.split('/').count() == 2 => {
                return Ok(Some((remote.to_owned(), named.to_owned())));
            }
            _ => {}
        }
        let rank = ["upstream", "github", "origin"]
            .iter()
            .position(|n| remote.eq_ignore_ascii_case(n));
        if let Some(rank) = rank {
            ranked.push((rank, remote.to_owned(), repo));
        }
    }
    ranked.sort();
    Ok(ranked.into_iter().next().map(|(_, r, repo)| (r, repo)))
}

/// `(host, path)` of a remote URL: `https://github.com/o/r.git`, `git@gitlab.com:g/s/p.git`,
/// `ssh://git@host:2222/g/p`. GitLab nests projects in groups, so the path has two or more
/// segments. GitLab.com's SSH-over-443 host (`altssh.gitlab.com`) names every project on
/// `gitlab.com`.
pub fn parse_github_url(url: &str) -> Option<(String, String)> {
    let url = url.trim().trim_end_matches('/');
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .or_else(|| url.strip_prefix("ssh://"))
        .map(|r| r.rsplit_once('@').map_or(r, |(_, h)| h).to_owned())
        .or_else(|| url.strip_prefix("git@").map(|r| r.replacen(':', "/", 1)))?;
    let rest = rest.trim_end_matches(".git");
    let mut parts = rest.splitn(2, '/');
    let host = parts.next()?.split(':').next()?.to_ascii_lowercase();
    let host = if host == "altssh.gitlab.com" {
        "gitlab.com".to_owned()
    } else {
        host
    };
    let repo = parts.next()?.to_owned();
    (repo.split('/').count() >= 2 && repo.split('/').all(|s| !s.is_empty()) && !host.is_empty())
        .then_some((host, repo))
}

/// The remote the current branch's pull request lives on, with its GitHub repository.
pub fn pr_remote(cwd: &Path) -> Result<Option<(String, String, String)>> {
    let Some(branch) = current_branch(cwd)? else {
        return Ok(None);
    };
    let Some(PushTarget { remote, .. }) = push_target(cwd, &branch)? else {
        return Ok(None);
    };
    Ok(github_repo(cwd, &remote)?.map(|(host, repo)| (remote, host, repo)))
}

/// The name on its host of the branch a recorded base stands for, `None` when that is gone: a
/// full ref, a local branch, a remote's branch (`origin/main`) or one of the primary remote's.
fn base_branch(cwd: &Path, recorded: &str) -> Result<Option<String>> {
    let mut candidates = vec![recorded.to_owned()];
    if !recorded.starts_with("refs/") {
        candidates = vec![
            format!("refs/heads/{recorded}"),
            format!("refs/remotes/{recorded}"),
        ];
        if let Some(remote) = primary_remote(cwd)? {
            candidates.push(format!("refs/remotes/{remote}/{recorded}"));
        }
    }
    for full in candidates {
        if !ref_exists(cwd, &full)? {
            continue;
        }
        if let Some(name) = full.strip_prefix("refs/heads/") {
            return Ok(Some(name.to_owned()));
        }
        if let Some(rest) = full.strip_prefix("refs/remotes/")
            && let Some((_, name)) = split_remote_branch(cwd, rest)?
        {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

/// The branch a pull request from `branch` targets (T3's `resolvePrBase`): a recorded merge
/// base, the stored worktree base, the upstream when it is another branch of this repository, the
/// provider's default, the remote's `HEAD`, or `main`. A branch that is gone is no base.
pub fn pr_base(cwd: &Path, branch: &str, provider_default: Option<&str>) -> Result<String> {
    for key in [
        "t3-merge-base-ref",
        "t3-merge-base",
        "gh-merge-base",
        "t3-base",
        "ochre-base",
    ] {
        if let Some(recorded) = config(cwd, &format!("branch.{branch}.{key}"))?
            && let Some(b) = base_branch(cwd, &recorded)?
            && b != branch
        {
            return Ok(b);
        }
    }
    if let Some(remote) = config(cwd, &format!("branch.{branch}.remote"))?
        && let Some(m) = config(cwd, &format!("branch.{branch}.merge"))?
        && let Some(b) = m.strip_prefix("refs/heads/")
        && b != branch
        // Its own branch there, not one it was cut from.
        && branch != format!("{remote}/{b}")
        && ref_exists(
            cwd,
            &match remote.as_str() {
                "." => m.clone(),
                _ => format!("refs/remotes/{remote}/{b}"),
            },
        )?
        && (remote == "." || !is_another_repository(cwd, &remote)?)
    {
        return Ok(b.to_owned());
    }
    if let Some(d) = provider_default {
        return Ok(d.to_owned());
    }
    Ok(default_branch(cwd)?.unwrap_or_else(|| "main".into()))
}

/// Whether a remote is a fork, or anything else than the primary remote's repository.
fn is_another_repository(cwd: &Path, remote: &str) -> Result<bool> {
    let Some(primary) = primary_remote(cwd)? else {
        return Ok(false);
    };
    Ok(
        match (github_repo(cwd, remote)?, github_repo(cwd, &primary)?) {
            (Some((_, a)), Some((_, b))) => !a.eq_ignore_ascii_case(&b),
            _ => false,
        },
    )
}

/// The commits, diff stat and patch a pull request from HEAD into `base` carries, against the
/// remote copy of `base` when there is one.
pub fn pr_context(cwd: &Path, base: &str) -> Result<(String, String, String)> {
    let remote = primary_remote(cwd)?;
    let base_ref = match &remote {
        Some(r) if ref_exists(cwd, &format!("refs/remotes/{r}/{base}"))? => format!("{r}/{base}"),
        _ => base.to_owned(),
    };
    let range = format!("{base_ref}..HEAD");
    let three = format!("{base_ref}...HEAD");
    let log = run_ok(
        cwd,
        &[
            "log",
            "--oneline",
            "--no-color",
            "--no-decorate",
            "--no-show-signature",
            "--encoding=UTF-8",
            &range,
        ],
    )?
    .unwrap_or_default();
    let stat = run_ok(
        cwd,
        &[&crate::commit::DIFF[..], &["--stat", "--no-color", &three]].concat(),
    )?
    .unwrap_or_default();
    let patch = git(
        cwd,
        &os_args(
            &[
                &crate::commit::DIFF[..],
                &[
                    "--no-color",
                    "--submodule=short",
                    "--patch",
                    "--minimal",
                    &three,
                ],
            ]
            .concat(),
        ),
        &[],
        None,
        true,
    )?;
    Ok((
        log,
        stat,
        String::from_utf8_lossy(&patch.stdout).into_owned(),
    ))
}

/// The repository's pull request template at `base` (T3's `gitHubChangeRequestTemplate`):
/// a single file in `.github/`, the root or `docs/`, or else the one template of a template
/// directory there, in any case and skipping empty ones; at most 8,000 bytes.
pub fn pr_template(cwd: &Path, base: &str) -> Option<String> {
    let remote = primary_remote(cwd).ok().flatten();
    let tree = match &remote {
        Some(r) if ref_exists(cwd, &format!("refs/remotes/{r}/{base}")).unwrap_or(false) => {
            format!("{r}/{base}")
        }
        _ => base.to_owned(),
    };
    // Folder by folder: the whole tree of a large repository is long, and `ls-tree` cannot match
    // names without case. Only regular files count, so a symlink's target is never a template.
    let list = |folder: &str| -> Vec<(bool, String)> {
        let out = git(
            cwd,
            &os_args(&["ls-tree", "-z", "--full-tree", &format!("{tree}:{folder}")]),
            &[],
            None,
            true,
        );
        let Ok(out) = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()) else {
            return vec![];
        };
        out.split('\0')
            .filter_map(|record| {
                let (meta, name) = record.split_once('\t')?;
                let is_folder = meta.starts_with("040000 ");
                (is_folder || meta.starts_with("100644 ") || meta.starts_with("100755 "))
                    .then(|| (is_folder, format!("{folder}{name}")))
            })
            .collect()
    };
    let name_of = |path: &str| path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    let root = list("");
    let mut places: Vec<Vec<(bool, String)>> = vec![];
    for place in [".github", "", "docs"] {
        places.push(if place.is_empty() {
            root.clone()
        } else {
            root.iter()
                .filter(|(is_folder, path)| *is_folder && name_of(path) == place)
                .flat_map(|(_, path)| list(&format!("{path}/")))
                .collect()
        });
    }
    let read = |path: &str| {
        let spec = format!("{tree}:{path}");
        let out = git(cwd, &os_args(&["cat-file", "blob", &spec]), &[], None, true).ok()?;
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        if text.len() > 8_000 {
            let mut end = 8_000;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text.push_str("\n\n[truncated]");
        }
        (!text.trim().is_empty()).then_some(text)
    };
    for place in &places {
        for name in ["pull_request_template.md", "pull_request_template.txt"] {
            let found = place
                .iter()
                .filter(|(is_folder, path)| !is_folder && name_of(path) == name)
                .find_map(|(_, path)| read(path));
            if found.is_some() {
                return found;
            }
        }
    }
    for place in &places {
        let mut templates = place
            .iter()
            .filter(|(is_folder, path)| *is_folder && name_of(path) == "pull_request_template")
            .flat_map(|(_, path)| list(&format!("{path}/")))
            .filter(|(is_folder, path)| {
                !is_folder && [".md", ".txt"].iter().any(|e| name_of(path).ends_with(e))
            })
            .filter_map(|(_, path)| read(&path));
        match (templates.next(), templates.next()) {
            (None, _) => {}
            (Some(only), None) => return Some(only),
            _ => return None,
        }
    }
    None
}

/// T3's `ensureNoTrackedChanges`: whether tracked files have uncommitted changes.
pub fn has_tracked_changes(cwd: &Path) -> Result<bool> {
    Ok(!run(cwd, &["status", "--porcelain", "--untracked-files=no"])?.is_empty())
}

/// The commit of a pull request's head, fetched from `remote` (`refs/pull/N/head`). No ref keeps
/// it, so callers name it by sha.
pub fn fetch_pull_request_head(cwd: &Path, remote: &str, number: u64) -> Result<String> {
    fetch_change_request_head(cwd, remote, number, &format!("refs/pull/{number}/head"))
}

/// The commit of change request `number`, fetched from `remote` by the ref its host serves it
/// from (`refs/merge-requests/N/head` on GitLab, the head branch on hosts with no such ref).
pub fn fetch_change_request_head(
    cwd: &Path,
    remote: &str,
    number: u64,
    refspec: &str,
) -> Result<String> {
    // A ref of its own: any other fetch in this checkout replaces `FETCH_HEAD` (T3 #55479).
    let own = format!("refs/ochre/fetch/{}-{}", std::process::id(), uuid_like());
    let out = git(
        cwd,
        &os_args(&[
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "--",
            remote,
            &format!("+{refspec}:{own}"),
        ]),
        &[],
        None,
        true,
    )?;
    if out.code != 0 {
        return Err(VcsError(format!(
            "Could not fetch pull request #{number} from {remote}: {}",
            out.stderr_text()
        )));
    }
    let commit = run(
        cwd,
        &["rev-parse", "--verify", &format!("{own}^{{commit}}")],
    );
    let _ = run(cwd, &["update-ref", "-d", &own]);
    commit
}

/// A scratch checkout of a pull request's head for an agent to read (T3's review guide
/// checkout): a detached worktree in a folder of its own, the base branch fetched under a
/// private ref. Dropping it removes the worktree and the ref.
pub struct ReviewCheckout {
    repo: PathBuf,
    dir: PathBuf,
    base_ref: String,
    /// The checkout's folder.
    pub path: PathBuf,
    /// Where the change starts: the merge base of the base branch and the head.
    pub base_commit: String,
}

impl Drop for ReviewCheckout {
    fn drop(&mut self) {
        let _ = crate::removal::remove_linked_worktree(&self.repo, &self.path, true);
        let _ = git(
            &self.repo,
            &os_args(&["update-ref", "-d", &self.base_ref]),
            &[],
            None,
            true,
        );
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Checks out the head of pull request `number` at `dir/checkout`, fetched from `remote`.
/// `head_sha` is what the reader was shown (a hex prefix of 7 or more characters works); a head
/// that has moved is refused. `merged` says that the pull request landed. Repository hooks do not run (they only slow a scratch checkout).
#[allow(clippy::too_many_arguments)]
pub fn review_checkout(
    repo: &Path,
    remote: &str,
    base_branch: &str,
    number: u64,
    head_refspec: &str,
    head_sha: &str,
    dir: &Path,
    run_id: &str,
    merged: bool,
) -> Result<ReviewCheckout> {
    if base_branch.starts_with('+')
        || base_branch.contains(':')
        || run_ok(repo, &["check-ref-format", "--branch", base_branch])?.is_none()
    {
        return Err(VcsError(
            "The pull request's base branch name is not one git can fetch.".into(),
        ));
    }
    let wanted = head_sha.to_ascii_lowercase();
    if wanted.len() < 7 || !wanted.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(VcsError(format!(
            "The host reported a head for #{number} that is not a commit hash."
        )));
    }
    let base_ref = format!("refs/ochre/review-guide/{run_id}/base");
    let spec = format!("+refs/heads/{base_branch}:{base_ref}");
    let fetched = git(
        repo,
        &os_args(&["fetch", "--quiet", "--no-tags", "--", remote, &spec]),
        &[],
        None,
        true,
    )?;
    if fetched.code != 0 {
        return Err(VcsError(format!(
            "Could not fetch {base_branch} from {remote}: {}",
            fetched.stderr_text()
        )));
    }
    let mut checkout = ReviewCheckout {
        repo: repo.to_path_buf(),
        dir: dir.to_path_buf(),
        base_ref: base_ref.clone(),
        path: dir.join("checkout"),
        base_commit: String::new(),
    };
    let head = fetch_change_request_head(repo, remote, number, head_refspec)?;
    if !head.starts_with(&wanted) {
        return Err(VcsError(format!(
            "Could not find head {wanted} of #{number}; the pull request now points at {head}."
        )));
    }
    let _ = std::fs::create_dir_all(dir);
    let path = checkout.path.to_string_lossy().into_owned();
    let added = git(
        repo,
        &os_args(&[
            "-c",
            "core.hooksPath=/dev/null",
            "worktree",
            "add",
            "--detach",
            "--quiet",
            &path,
            &head,
        ]),
        &[],
        None,
        true,
    )?;
    if added.code != 0 {
        return Err(VcsError(format!(
            "Could not check out #{number}: {}",
            added.stderr_text()
        )));
    }
    let merge_base = |revision: &str| -> Result<String> {
        Ok(run(&checkout.path, &["merge-base", revision, "HEAD"])?
            .trim()
            .to_owned())
    };
    let mut base_commit = merge_base(&base_ref)?;
    if merged && base_commit == head {
        base_commit = commit_before_landing(&checkout.path, &base_ref)
            .and_then(|before| merge_base(&before).ok())
            .unwrap_or(base_commit);
    }
    checkout.base_commit = base_commit;
    Ok(checkout)
}

/// The base branch's last commit without the checked out head, which a merge commit brought in
/// (T3's `commitBeforeLanding`): first parents from its tip, past every commit that holds the
/// head. A shallow clone may not have that history.
fn commit_before_landing(checkout: &Path, base_ref: &str) -> Option<String> {
    let shallow = run(checkout, &["rev-parse", "--is-shallow-repository"]).ok()?;
    if shallow.trim() != "false" {
        return None;
    }
    let range = format!("HEAD..{base_ref}");
    let since = run(
        checkout,
        &["rev-list", "--parents", "--ancestry-path", &range],
    )
    .ok()?;
    let first_parents: std::collections::HashMap<&str, &str> = since
        .lines()
        .filter_map(|line| {
            let mut commits = line.split(' ');
            Some((commits.next()?, commits.next()?))
        })
        .collect();
    let tip = run(checkout, &["rev-parse", base_ref]).ok()?;
    let mut commit = tip.trim();
    while let Some(parent) = first_parents.get(commit) {
        commit = parent;
    }
    Some(commit.to_owned())
}

/// What an agent reading a checkout needs of its change: the changed paths (NUL separated) and
/// a zero-context patch of `base...HEAD`.
pub fn review_change(checkout: &Path, base_commit: &str) -> Result<(String, String)> {
    let range = format!("{base_commit}...HEAD");
    let diff = |extra: &[&str]| {
        let mut args = vec![
            "-c",
            "core.quotePath=false",
            "diff",
            "--src-prefix=a/",
            "--dst-prefix=b/",
        ];
        args.extend_from_slice(extra);
        args.push(&range);
        run(checkout, &args)
    };
    Ok((
        diff(&["--name-only", "-z"])?,
        diff(&[
            "--unified=0",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
        ])?,
    ))
}

/// Whether a local branch of this name exists.
pub fn local_branch_exists(cwd: &Path, branch: &str) -> Result<bool> {
    ref_exists(cwd, &format!("refs/heads/{branch}"))
}

/// Puts `branch` at `sha` in the checkout: a new branch there, or an existing one moved forward
/// to it (fast-forward only, so nothing of the user's is lost).
pub fn checkout_branch_at(cwd: &Path, branch: &str, sha: &str) -> Result<()> {
    if local_branch_exists(cwd, branch)? {
        run(cwd, &["switch", "--quiet", branch])?;
        let merged = git(
            cwd,
            &os_args(&["merge", "--ff-only", "--quiet", sha]),
            &[],
            None,
            true,
        )?;
        if merged.code != 0 {
            return Err(VcsError(format!(
                "The local branch {branch} has commits the pull request does not. Rename or reset it first."
            )));
        }
        return Ok(());
    }
    run(cwd, &["switch", "--quiet", "-c", branch, sha])?;
    Ok(())
}

/// Moves a checkout's branch forward to `sha`, or leaves it where it is when it has changes or
/// commits of its own.
pub fn follow(cwd: &Path, sha: &str) -> Result<bool> {
    Ok(!has_tracked_changes(cwd)?
        && run_ok(cwd, &["merge", "--ff-only", "--quiet", sha])?.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_branch_names_dodge_a_branch_that_is_a_prefix() {
        let taken = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            resolve_against(&taken(&["feature"]), "feature/add-x"),
            "feature-2/add-x"
        );
        assert_eq!(
            resolve_against(
                &taken(&["feature/add-x", "feature/add-x-2"]),
                "feature/add-x"
            ),
            "feature/add-x-3"
        );
        assert_eq!(
            resolve_against(&taken(&["feature/add-x/old"]), "feature/add-x"),
            "feature/add-x-2"
        );
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp");
        let p = dir.path();
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["config", "user.email", "t@example.com"],
            vec!["config", "user.name", "T"],
        ] {
            run(p, &args).expect("git");
        }
        std::fs::write(p.join("a.txt"), "one\n").expect("write");
        run(p, &["add", "-A"]).expect("add");
        run(p, &["commit", "-q", "-m", "first"]).expect("commit");
        dir
    }

    #[test]
    fn status_counts_lines_and_knows_the_default_branch() {
        let dir = repo();
        let p = dir.path();
        std::fs::write(p.join("a.txt"), "one\ntwo\n").expect("write");
        std::fs::write(p.join("new.txt"), "x\ny\nz").expect("write");
        let s = local_status(p).expect("status");
        assert_eq!(s.ref_name.as_deref(), Some("main"));
        assert!(s.is_default_ref);
        assert!(!s.has_primary_remote);
        assert_eq!(s.files.len(), 2);
        assert_eq!((s.insertions, s.deletions), (4, 0));
    }

    #[test]
    fn commits_selected_files_and_pushes_to_a_new_upstream() {
        let dir = repo();
        let p = dir.path();
        let remote = tempfile::tempdir().expect("temp");
        run(remote.path(), &["init", "-q", "--bare"]).expect("bare");
        let url = remote.path().to_string_lossy().into_owned();
        run(p, &["remote", "add", "origin", &url]).expect("remote");
        std::fs::write(p.join("a.txt"), "changed\n").expect("write");
        std::fs::write(p.join("b.txt"), "b\n").expect("write");
        let files = vec!["b.txt".to_owned()];
        let (summary, patch) = commit_context(p, Some(&files)).expect("context");
        assert_eq!(summary, "A\tb.txt");
        assert!(patch.contains("+b"));
        let mut events = Vec::new();
        let out =
            commit(p, None, "Add b", "", Some(&files), &mut |e| events.push(e)).expect("commit");
        assert!(matches!(out, CommitOutcome::Created { .. }));
        let s = local_status(p).expect("status");
        assert_eq!(s.files.len(), 1, "a.txt stays uncommitted");
        let pushed = push(p).expect("push");
        assert_eq!(
            pushed,
            PushOutcome::Pushed {
                branch: "main".into(),
                upstream_branch: "main".into(),
                set_upstream: true
            }
        );
        assert_eq!(
            push(p).expect("again"),
            PushOutcome::UpToDate {
                branch: "main".into()
            }
        );
        let nothing = commit(p, None, "x", "", Some(&files), &mut |_| {}).expect("commit");
        assert_eq!(nothing, CommitOutcome::NothingToCommit);
    }

    #[test]
    fn hooks_are_reported_while_they_run() {
        let dir = repo();
        let p = dir.path();
        let hook = p.join(".git/hooks/pre-commit");
        std::fs::write(
            &hook,
            "#!/bin/sh
echo checking things
",
        )
        .expect("hook");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        std::fs::write(
            p.join("c.txt"),
            "c
",
        )
        .expect("write");
        let mut events = Vec::new();
        commit(p, None, "Add c", "", None, &mut |e| events.push(e)).expect("commit");
        assert!(
            events.contains(&CommitEvent::HookStarted("pre-commit".into())),
            "{events:?}"
        );
        assert!(
            events.contains(&CommitEvent::HookOutput("checking things".into())),
            "{events:?}"
        );
    }

    #[test]
    fn templates_come_from_the_base_tree() {
        let dir = repo();
        let p = dir.path();
        std::fs::create_dir_all(p.join(".github")).expect("dir");
        std::fs::write(
            p.join(".github/PULL_REQUEST_TEMPLATE.md"),
            "## What
",
        )
        .expect("write");
        std::fs::write(
            p.join("pull_request_template.md"),
            "root
",
        )
        .expect("write");
        run(p, &["add", "-A"]).expect("add");
        run(p, &["commit", "-q", "-m", "tpl"]).expect("commit");
        assert_eq!(
            pr_template(p, "main").as_deref(),
            Some(
                "## What
"
            )
        );
    }

    #[test]
    fn feature_branch_names_follow_t3() {
        assert_eq!(
            sanitize_feature_branch_name("Add the Thing!"),
            "feature/add-the-thing"
        );
        assert_eq!(sanitize_feature_branch_name("fix/login"), "fix/login");
        let dir = repo();
        run(dir.path(), &["branch", "feature/x"]).expect("branch");
        assert_eq!(
            resolve_feature_branch_name(dir.path(), "feature/x").expect("name"),
            "feature/x-2"
        );
        assert_eq!(
            parse_github_url("git@github.com:o/r.git"),
            Some(("github.com".into(), "o/r".into()))
        );
        assert_eq!(
            parse_github_url("https://github.com/o/r"),
            Some(("github.com".into(), "o/r".into()))
        );
        assert_eq!(
            parse_github_url("git@gitlab.example.com:group/sub/proj.git"),
            Some(("gitlab.example.com".into(), "group/sub/proj".into()))
        );
        assert_eq!(
            parse_github_url("ssh://git@altssh.gitlab.com:443/g/p.git"),
            Some(("gitlab.com".into(), "g/p".into()))
        );
        assert_eq!(
            parse_github_url("https://user:token@git.example.com:8443/g/p.git"),
            Some(("git.example.com".into(), "g/p".into()))
        );
        assert_eq!(parse_github_url("https://github.com/o"), None);
    }

    fn commit_file(p: &Path, name: &str, body: &str, msg: &str) -> String {
        std::fs::write(p.join(name), body).expect("write");
        run(p, &["add", "-A"]).expect("add");
        run(p, &["commit", "-q", "-m", msg]).expect("commit");
        run(p, &["rev-parse", "HEAD"]).expect("sha")
    }

    /// main moves on after two stacked layers were cut from it.
    fn stack_fixture() -> (tempfile::TempDir, tempfile::TempDir, Vec<CascadeLayer>) {
        let bare = tempfile::tempdir().expect("temp");
        run(bare.path(), &["init", "-q", "--bare"]).expect("bare");
        let dir = repo();
        let p = dir.path();
        let url = bare.path().to_string_lossy().into_owned();
        run(p, &["remote", "add", "origin", &url]).expect("remote");
        run(p, &["push", "-q", "origin", "main"]).expect("push");
        run(p, &["checkout", "-q", "-b", "one"]).expect("branch");
        let one = commit_file(p, "one.txt", "1\n", "layer one");
        run(p, &["checkout", "-q", "-b", "two"]).expect("branch");
        let two = commit_file(p, "two.txt", "2\n", "layer two");
        run(p, &["push", "-q", "origin", "one", "two"]).expect("push");
        run(p, &["checkout", "-q", "main"]).expect("main");
        commit_file(p, "main.txt", "m\n", "main moves");
        run(p, &["push", "-q", "origin", "main"]).expect("push");
        let layers = vec![
            CascadeLayer {
                number: 1,
                head_branch: "one".into(),
                head_sha: one,
            },
            CascadeLayer {
                number: 2,
                head_branch: "two".into(),
                head_sha: two,
            },
        ];
        (bare, dir, layers)
    }

    #[test]
    fn a_stack_rebases_bottom_to_top_and_pushes_every_layer() {
        let (bare, _dir, layers) = stack_fixture();
        let scratch = tempfile::tempdir().expect("temp");
        let url = bare.path().to_string_lossy().into_owned();
        let done = cascade_rebase(scratch.path(), &url, "main", &layers, None).expect("rebased");
        assert_eq!(done, 2);
        let b = bare.path();
        let main = run(b, &["rev-parse", "main"]).expect("main");
        assert_eq!(run(b, &["rev-parse", "one~1"]).expect("one"), main);
        assert_eq!(
            run(b, &["rev-parse", "two~1"]).expect("two"),
            run(b, &["rev-parse", "one"]).expect("one")
        );
        assert_ne!(
            run(b, &["rev-parse", "one"]).expect("one"),
            layers[0].head_sha
        );
    }

    #[test]
    fn a_moved_branch_stops_the_push_with_the_stack_changed_error() {
        let (bare, dir, layers) = stack_fixture();
        // Someone pushes to the top layer after it was read.
        let p = dir.path();
        run(p, &["checkout", "-q", "two"]).expect("two");
        commit_file(p, "late.txt", "x\n", "late");
        run(p, &["push", "-q", "origin", "two"]).expect("push");
        let scratch = tempfile::tempdir().expect("temp");
        let url = bare.path().to_string_lossy().into_owned();
        let err = cascade_rebase(scratch.path(), &url, "main", &layers, None).expect_err("stops");
        assert_eq!(
            err,
            CascadeError::Moved {
                number: 2,
                completed: 1
            }
        );
        assert_eq!(
            err.to_string(),
            "The stack changed at PR #2 after 1 layers. Earlier updates remain on GitHub. Refresh it before trying again."
        );
    }

    #[test]
    fn a_conflict_names_the_layer_and_what_was_done() {
        let (bare, dir, layers) = stack_fixture();
        // main now changes the file layer two adds.
        let p = dir.path();
        run(p, &["checkout", "-q", "main"]).expect("main");
        commit_file(p, "two.txt", "other\n", "main takes two.txt");
        run(p, &["push", "-q", "origin", "main"]).expect("push");
        let scratch = tempfile::tempdir().expect("temp");
        let url = bare.path().to_string_lossy().into_owned();
        let err = cascade_rebase(scratch.path(), &url, "main", &layers, None).expect_err("stops");
        assert_eq!(
            err.to_string(),
            "PR #2 conflicts with the layer below it. 1 layers were rebased; resolve #2 with `gh stack rebase` and push."
        );
    }
}
