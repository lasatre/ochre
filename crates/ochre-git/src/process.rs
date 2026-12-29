//! Running the `git` CLI and resolving repository facts.
//!
//! Every command inherits the caller's environment minus Git's plumbing variables, always gets
//! `core.quotepath=off` (and `core.longpaths=true` on Windows), and is spawned directly, no shell.

use std::ffi::OsString;
use std::io::Write;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::error::CheckpointError;

/// Keeps git helper windows from flashing a console (ADR-008: Windows first).
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
static CONSOLE_IS_SHARED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Says that this process has a console without a window, which Git may use too: one of its own
/// takes Windows longer to make than most answers take Git.
#[cfg(windows)]
pub fn share_console() {
    CONSOLE_IS_SHARED.store(true, Ordering::Relaxed);
}

/// `git`, past the small program that Git for Windows puts on the PATH: it only sets what is set
/// here and starts the real one, which doubles the time of a short command.
#[cfg(windows)]
pub(crate) fn git_command() -> Command {
    use std::sync::Mutex;
    type Real = (PathBuf, OsString);
    static FOUND: Mutex<Option<(OsString, Option<Real>)>> = Mutex::new(None);

    fn find(path: &std::ffi::OsStr) -> Option<Real> {
        let first = std::env::split_paths(path).find(|dir| dir.join("git.exe").is_file())?;
        let name = first.file_name()?.to_string_lossy().to_ascii_lowercase();
        if name != "cmd" && name != "bin" {
            return None;
        }
        let (root, bin) = (first.parent()?, r"mingw64\bin");
        let real = root.join(bin).join("git.exe");
        if !real.is_file() || !root.join(r"usr\bin").is_dir() {
            return None;
        }
        let dirs = [root.join(bin), root.join(r"usr\bin")];
        let all = dirs.into_iter().chain(std::env::split_paths(path));
        Some((real, std::env::join_paths(all).ok()?))
    }

    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut found = FOUND.lock().unwrap_or_else(|e| e.into_inner());
    if found
        .as_ref()
        .is_none_or(|(of, real)| *of != path || real.as_ref().is_some_and(|(p, _)| !p.is_file()))
    {
        *found = Some((path.clone(), find(&path)));
    }
    let Some((_, Some((real, path)))) = found.as_ref() else {
        return Command::new("git");
    };
    let mut command = Command::new(real);
    command.env("PATH", path);
    for (name, value) in [("MSYSTEM", "MINGW64"), ("PLINK_PROTOCOL", "ssh")] {
        if std::env::var_os(name).is_none() {
            command.env(name, value);
        }
    }
    command
}

#[cfg(not(windows))]
pub(crate) fn git_command() -> Command {
    Command::new("git")
}

/// Git plumbing variables that must never leak from the host into our commands: they would redirect
/// commands at another repository, index or object store.
pub(crate) const STRIPPED_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_QUARANTINE_PATH",
    "GIT_NAMESPACE",
    "GIT_AUTHOR_DATE",
    "GIT_COMMITTER_DATE",
    "GIT_TRACE",
];

/// The system's "no such file" when git itself is missing says nothing about git. `cwd` exists, so
/// the program is what was not found.
pub(crate) fn spawn_error(error: std::io::Error, cwd: &Path) -> std::io::Error {
    if cfg!(target_os = "linux") && error.kind() == std::io::ErrorKind::NotFound && cwd.is_dir() {
        return std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "git is not installed. Install the package `git` with your system's package manager",
        );
    }
    error
}

pub struct GitOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub code: i32,
}

impl GitOutput {
    /// Trimmed stdout as text; paths keep their interior spaces.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_owned()
    }

    /// Trimmed stderr as text.
    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).trim().to_owned()
    }
}

pub fn os_args(items: &[&str]) -> Vec<OsString> {
    items.iter().map(|item| OsString::from(*item)).collect()
}

/// Runs `git` in `cwd`. Non-zero exit is an error unless `allow_non_zero`.
pub fn git(
    cwd: &Path,
    args: &[OsString],
    env: &[(&'static str, OsString)],
    stdin: Option<Vec<u8>>,
    allow_non_zero: bool,
) -> Result<GitOutput, CheckpointError> {
    let mut command = git_command();
    command.current_dir(cwd);
    command.arg("-c").arg("core.quotepath=off");
    #[cfg(windows)]
    command.arg("-c").arg("core.longpaths=true");
    command.args(args);
    for name in STRIPPED_ENV {
        command.env_remove(name);
    }
    for (name, value) in env {
        command.env(name, value);
    }
    if stdin.is_some() {
        command.stdin(Stdio::piped());
    } else {
        command.stdin(Stdio::null());
    }
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    #[cfg(windows)]
    if !CONSOLE_IS_SHARED.load(Ordering::Relaxed) {
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let operation = args
        .iter()
        .take(4)
        .map(|arg| arg.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ");

    let mut child = command
        .spawn()
        .map_err(|source| CheckpointError::GitSpawn {
            operation: operation.clone(),
            source: spawn_error(source, cwd),
        })?;

    // The writer thread keeps a full stdin pipe from deadlocking a child that also writes output.
    let writer = stdin
        .map(|data| {
            let mut handle = child
                .stdin
                .take()
                .ok_or_else(|| CheckpointError::GitSpawn {
                    operation: operation.clone(),
                    source: std::io::Error::other("git stdin pipe unavailable"),
                })?;
            Ok::<_, CheckpointError>(std::thread::spawn(move || {
                let _ = handle.write_all(&data);
            }))
        })
        .transpose()?;

    let output = child
        .wait_with_output()
        .map_err(|source| CheckpointError::GitSpawn {
            operation: operation.clone(),
            source,
        })?;
    if let Some(writer) = writer {
        let _ = writer.join();
    }

    let code = output.status.code().unwrap_or(-1);
    if !allow_non_zero && code != 0 {
        return Err(CheckpointError::Git {
            operation,
            code,
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    Ok(GitOutput {
        stdout: output.stdout,
        stderr: output.stderr,
        code,
    })
}

/// How long a write of the shared config waits for another Git command to let go of it.
const CONFIG_LOCK_WAIT: Duration = Duration::from_secs(3);

/// Runs a command that writes the repository's config and is safe to repeat. Git never waits for
/// `config.lock`, which another worktree being made or an agent's own Git holds for a moment
/// (T3 #25700).
pub(crate) fn git_config_write(cwd: &Path, args: &[&str]) -> Result<GitOutput, CheckpointError> {
    let started = Instant::now();
    loop {
        // Told apart by Git's words.
        let env = [("LC_ALL", OsString::from("C"))];
        let out = git(cwd, &os_args(args), &env, None, true)?;
        let locked = out.code != 0 && out.stderr_text().contains("could not lock config file");
        if !locked || started.elapsed() > CONFIG_LOCK_WAIT {
            return Ok(out);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The repository facts every checkpoint operation needs, read once from the workspace.
pub struct RepoInfo {
    /// The workspace relative to the repository top level, `/`-separated, with a trailing `/`
    /// when non-empty.
    pub prefix: String,
    pub common_dir: PathBuf,
    pub top_level: PathBuf,
    /// HEAD's commit, or None on an unborn branch.
    pub head: Option<String>,
    pub sparse_checkout: bool,
    pub sparse_cone: bool,
}

impl RepoInfo {
    pub fn resolve(workspace: &Path) -> Result<Self, CheckpointError> {
        if let Some(facts) = crate::facts::of(workspace)
            && let Some(head) = facts.head_commit()
        {
            let is_on = |key: &str| facts.is_on(key).unwrap_or(false);
            return Ok(Self {
                prefix: facts.prefix.clone(),
                common_dir: facts.common_dir.clone(),
                top_level: facts.top_level.clone(),
                head,
                sparse_checkout: is_on("core.sparsecheckout"),
                sparse_cone: is_on("core.sparsecheckoutcone"),
            });
        }
        // Asked in one go: starting a process is the slow part, on Windows above all. The answers
        // come one per line in this order. An unborn branch leaves out the last and fails.
        let facts = || {
            let args = os_args(&[
                "rev-parse",
                "--is-inside-work-tree",
                "--show-prefix",
                "--path-format=absolute",
                "--git-common-dir",
                "--show-toplevel",
                "-q",
                "--verify",
                "HEAD",
            ]);
            git(workspace, &args, &[], None, true)
        };
        let sparse = || {
            let args = os_args(&[
                "config",
                "--type=bool",
                "--get-regexp",
                r"^core\.sparsecheckout(cone)?$",
            ]);
            git(workspace, &args, &[], None, true)
        };
        let (facts, sparse) = std::thread::scope(|scope| {
            let sparse = scope.spawn(sparse);
            (facts(), crate::diff::joined(sparse))
        });
        let facts = facts?;
        let sparse = sparse.map(|out| out.text()).unwrap_or_default();
        let text = String::from_utf8_lossy(&facts.stdout).into_owned();
        let mut lines = text.lines();
        // A bare repository has no working tree to checkpoint.
        if lines.next() != Some("true") {
            return Err(crate::refs::no_work_tree(workspace));
        }
        let (Some(prefix), Some(common_dir), Some(top_level)) =
            (lines.next(), lines.next(), lines.next())
        else {
            return Err(crate::refs::no_work_tree(workspace));
        };
        // The last value wins, as with `git config --bool <key>`.
        let is_on = |key: &str| {
            sparse
                .lines()
                .filter_map(|line| line.split_once(' '))
                .rfind(|(name, _)| *name == key)
                .is_some_and(|(_, value)| value == "true")
        };
        Ok(Self {
            prefix: prefix.to_owned(),
            common_dir: PathBuf::from(common_dir),
            top_level: PathBuf::from(top_level),
            head: lines.next().map(str::to_owned),
            sparse_checkout: is_on("core.sparsecheckout"),
            sparse_cone: is_on("core.sparsecheckoutcone"),
        })
    }
}

pub(crate) fn config_bool(workspace: &Path, key: &str) -> bool {
    git(
        workspace,
        &os_args(&["config", "--bool", key]),
        &[],
        None,
        true,
    )
    .map(|out| out.code == 0 && out.text() == "true")
    .unwrap_or(false)
}

/// Configs every scratch-index command needs: the temp index must never hook into the fsmonitor or
/// share the user's split index, `ignorestat` would let `add` trust stat data it must not, and
/// `safecrlf=true` refuses to stage LF files under CRLF conversion. What they write is flushed as
/// in [`durable_write_args`]: once for all files, where Git by itself does it for each.
pub fn index_config_args() -> Vec<OsString> {
    let mut args = durable_write_args();
    args.extend(os_args(&[
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.splitIndex=false",
        "-c",
        "core.ignorestat=false",
        "-c",
        "core.safecrlf=false",
    ]));
    args
}

/// Ref and object writes are flushed like the original's: batched on Windows and macOS.
pub fn durable_write_args() -> Vec<OsString> {
    os_args(&[
        "-c",
        "core.fsync=objects,reference",
        "-c",
        "core.fsyncMethod=fsync",
        #[cfg(any(windows, target_os = "macos"))]
        "-c",
        #[cfg(any(windows, target_os = "macos"))]
        "core.fsyncMethod=batch",
    ])
}

/// The scratch index lives in the common Git directory, never in the worktree, and removes itself.
pub struct TempIndex {
    path: PathBuf,
}

impl TempIndex {
    pub fn create(common_dir: &Path) -> Result<Self, std::io::Error> {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = common_dir.join(format!(
            "ochre-checkpoint-index-{nanos}-{}-{sequence}",
            std::process::id()
        ));
        Ok(Self { path })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub fn env(&self) -> Vec<(&'static str, OsString)> {
        vec![("GIT_INDEX_FILE", self.path.as_os_str().to_os_string())]
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let mut lock = self.path.clone().into_os_string();
        lock.push(".lock");
        let _ = std::fs::remove_file(PathBuf::from(lock));
    }
}

/// The commits capture needs: git must not ask the user's config for an identity.
pub fn identity_env() -> Vec<(&'static str, OsString)> {
    vec![
        ("GIT_AUTHOR_NAME", OsString::from("Ochre")),
        (
            "GIT_AUTHOR_EMAIL",
            OsString::from("ochre@users.noreply.github.com"),
        ),
        ("GIT_COMMITTER_NAME", OsString::from("Ochre")),
        (
            "GIT_COMMITTER_EMAIL",
            OsString::from("ochre@users.noreply.github.com"),
        ),
    ]
}

/// True when the workspace folder itself matches an ignore rule of its repository.
pub fn workspace_is_ignored(workspace: &Path, info: &RepoInfo) -> Result<bool, CheckpointError> {
    if info.prefix.is_empty() {
        return Ok(false);
    }
    let trimmed = info.prefix.trim_end_matches('/');
    // The working-tree root is never ignored; probe the folder name without a trailing slash,
    // which a blank or whitespace-only ignore line would otherwise match as an empty pattern.
    let name = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let probe = format!("../{name}");
    let out = git(
        workspace,
        &os_args(&["check-ignore", "-z", "--", &probe]),
        &[],
        None,
        true,
    )?;
    Ok(out.code == 0)
}

#[cfg(all(test, target_os = "linux"))]
mod missing_git {
    use super::spawn_error;
    use std::io::{Error, ErrorKind};

    #[test]
    fn only_a_missing_program_reads_as_git_not_installed() {
        let here = tempfile::tempdir().expect("dir");
        let not_found = || Error::from(ErrorKind::NotFound);
        let said = |e: Error| e.to_string().contains("git is not installed");
        assert!(said(spawn_error(not_found(), here.path())));
        assert!(!said(spawn_error(not_found(), &here.path().join("gone"))));
        let denied = Error::from(ErrorKind::PermissionDenied);
        assert!(!said(spawn_error(denied, here.path())));
    }
}
