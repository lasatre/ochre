//! In-app triage: the same files `ochre triage` writes, plus a source clone made in the
//! background (T3's `TriageService.ts`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::context::{Entry, SourceClone, TriageClient, build_app_prompt};
use super::session::{Session, source_cache_dir, write_session};
use super::{VERSION, repository_url};

/// A release tag or `main`, with the commit it points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub git_ref: String,
    pub commit: String,
}

/// The release tag for `version`, or `main` when the build has no tag. `lsRemoteOutput` is
/// `git ls-remote` output: `<commit>\t<ref>` lines. Annotated tags list the tag object first and
/// the commit as `^{}`.
pub fn pick_source_ref(ls_remote_output: &str, version: &str) -> Option<Source> {
    let commits: std::collections::HashMap<&str, &str> = ls_remote_output
        .lines()
        .filter_map(|line| line.trim().split_once('\t'))
        .map(|(commit, git_ref)| (git_ref, commit))
        .collect();
    let tag = format!("v{version}");
    let tag_commit = commits
        .get(format!("refs/tags/{tag}^{{}}").as_str())
        .or_else(|| commits.get(format!("refs/tags/{tag}").as_str()));
    if let Some(commit) = tag_commit {
        return Some(Source {
            git_ref: tag,
            commit: (*commit).to_owned(),
        });
    }
    commits.get("refs/heads/main").map(|commit| Source {
        git_ref: "main".to_owned(),
        commit: (*commit).to_owned(),
    })
}

/// The prompt for the composer and the session's files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriagePrompt {
    /// `Read [triage-playbook.md](path) and follow it. `, see the module docs of `triage`.
    pub prompt: String,
    pub session: Session,
}

#[derive(Debug, thiserror::Error)]
pub enum TriageError {
    #[error("Could not write the triage session files.")]
    Write(#[source] std::io::Error),
}

/// No tty: a credential prompt would hang until the timeout, so git must fail instead. An empty
/// `GIT_ASKPASS` also skips `core.askPass` and `SSH_ASKPASS` helpers. English messages without
/// overriding `LC_CTYPE`, which a global post-checkout hook inherits.
const GIT_ENV: [(&str, &str); 3] = [
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_ASKPASS", ""),
    ("LANGUAGE", "C"),
];

/// Triage still starts without source; a dead network should not stall it.
const LS_REMOTE_TIMEOUT: Duration = Duration::from_secs(5);
const CLONE_TIMEOUT: Duration = Duration::from_secs(600);
const QUICK_TIMEOUT: Duration = Duration::from_secs(10);

/// Runs `git` with no prompts and a deadline; stdout on success, the first line of stderr on
/// failure.
fn run_git(cwd: &Path, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut command = Command::new("git");
    command.current_dir(cwd).args(args);
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_COMMON_DIR",
    ] {
        command.env_remove(name);
    }
    for (name, value) in GIT_ENV {
        command.env(name, value);
    }
    if !crate::outside::is_open() {
        command.env("GIT_ALLOW_PROTOCOL", "file");
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("could not run git: {e}"))?;
    let read = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                text = String::from_utf8_lossy(&bytes).into_owned();
            }
            text
        })
    };
    let stdout = read(child.stdout.take().map(|p| Box::new(p) as _));
    let stderr = read(child.stderr.take().map(|p| Box::new(p) as _));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("git {} timed out", args.first().unwrap_or(&"")));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(e) => return Err(format!("could not wait for git: {e}")),
        }
    };
    let out = stdout.join().unwrap_or_default();
    let err = stderr.join().unwrap_or_default();
    if status.success() {
        Ok(out)
    } else {
        let line = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        Err(format!(
            "git {} failed ({}): {}",
            args.first().unwrap_or(&""),
            status.code().map_or("signal".to_owned(), |c| c.to_string()),
            line.trim()
        ))
    }
}

/// Starts in-app triage sessions: the files `ochre triage` writes, plus a source clone.
pub struct TriageService {
    home: PathBuf,
    repo_url: String,
    version: String,
    /// Release tags never move, so one lookup serves every later session. A build with no tag
    /// tracks `main`, which does move, so it looks it up each time.
    pub(super) release: Mutex<Option<Source>>,
    /// Folders with a clone running, so sessions started meanwhile share it.
    cloning: Arc<Mutex<HashSet<PathBuf>>>,
    clones: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

impl TriageService {
    /// `OCHRE_TRIAGE_REPO` replaces the repository URL (tests and forks).
    pub fn from_env(home: &Path) -> Self {
        let url = std::env::var("OCHRE_TRIAGE_REPO")
            .ok()
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(repository_url);
        Self::new(home, url, VERSION)
    }

    pub fn new(home: &Path, repo_url: impl Into<String>, version: impl Into<String>) -> Self {
        let service = Self {
            home: home.to_owned(),
            repo_url: repo_url.into(),
            version: version.into(),
            release: Mutex::new(None),
            cloning: Arc::default(),
            clones: Mutex::new(Vec::new()),
        };
        // Clones a previous process left half done.
        let _ = std::fs::remove_dir_all(service.staging_dir());
        service
    }

    fn source_dir(&self) -> PathBuf {
        source_cache_dir(&self.home)
    }

    /// Beside the cache, not in it: the playbook has agents prune the cache, and a clone in
    /// progress must not look like a stale entry. Same filesystem, so a finished clone moves in
    /// with a rename.
    fn staging_dir(&self) -> PathBuf {
        let mut name = self.source_dir().into_os_string();
        name.push("-staging");
        PathBuf::from(name)
    }

    /// The release tag's commit, or `main`'s, which is not remembered.
    fn resolve_source(&self) -> Result<Option<Source>, String> {
        if let Some(source) = self.release.lock().ok().and_then(|r| r.clone()) {
            return Ok(Some(source));
        }
        let tag = format!("refs/tags/v{}", self.version);
        let listed = run_git(
            &self.home,
            &[
                "ls-remote",
                &self.repo_url,
                &tag,
                &format!("{tag}^{{}}"),
                "refs/heads/main",
            ],
            LS_REMOTE_TIMEOUT,
        )?;
        let source = pick_source_ref(&listed, &self.version);
        if let Some(source) = source.as_ref().filter(|s| s.git_ref != "main")
            && let Ok(mut release) = self.release.lock()
        {
            *release = Some(source.clone());
        }
        Ok(source)
    }

    /// Fetches the exact commit `ls-remote` resolved, so the folder the session names is the one
    /// that appears even when main moves meanwhile.
    fn clone_source(&self, commit: &str) -> Result<(), String> {
        let staging_root = self.staging_dir();
        std::fs::create_dir_all(&staging_root).map_err(|e| e.to_string())?;
        let staging = staging_root.join(format!(
            "clone-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
        let directory = self.source_dir().join(commit);
        let result = (|| {
            run_git(&staging, &["init", "--quiet"], QUICK_TIMEOUT)?;
            run_git(
                &staging,
                &["remote", "add", "origin", &self.repo_url],
                QUICK_TIMEOUT,
            )?;
            run_git(
                &staging,
                &[
                    "fetch",
                    "--depth",
                    "1",
                    "--filter=blob:none",
                    "origin",
                    commit,
                ],
                CLONE_TIMEOUT,
            )?;
            run_git(
                &staging,
                &["checkout", "--quiet", "FETCH_HEAD"],
                CLONE_TIMEOUT,
            )?;
            std::fs::rename(&staging, &directory)
                // A concurrent session cloned the same commit first; keep theirs.
                .or_else(|e| if directory.exists() { Ok(()) } else { Err(e) })
                .map_err(|e| e.to_string())
        })();
        // Gone after a successful rename; otherwise a failed or losing clone.
        let _ = std::fs::remove_dir_all(&staging);
        result
    }

    fn start_source_clone(&self) -> Result<SourceClone, String> {
        let source_dir = self.source_dir();
        std::fs::create_dir_all(&source_dir).map_err(|e| e.to_string())?;
        let version = self.version.clone();
        let Some(source) = self.resolve_source()? else {
            return Ok(SourceClone::Failed {
                version,
                reason: "the repository listed neither the release tag nor main.".to_owned(),
            });
        };
        let directory = source_dir.join(&source.commit);
        if directory.exists() {
            // Our clones appear only when complete, but an agent may have cloned here by hand
            // and stopped partway. Without its own .git, rev-parse would read a parent repository.
            let head = if directory.join(".git").exists() {
                run_git(&directory, &["rev-parse", "HEAD"], QUICK_TIMEOUT)
                    .map(|h| h.trim().to_owned())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            return Ok(if head == source.commit {
                SourceClone::Cloned {
                    directory,
                    git_ref: source.git_ref,
                    commit: source.commit,
                    version,
                }
            } else {
                SourceClone::Failed {
                    version,
                    reason: format!(
                        "{} exists but is not a complete checkout of {}. Remove it first.",
                        directory.display(),
                        source.commit
                    ),
                }
            });
        }
        let first = self
            .cloning
            .lock()
            .map(|mut set| set.insert(directory.clone()))
            .unwrap_or(false);
        if first {
            let this = CloneJob {
                service: self.snapshot(),
                directory: directory.clone(),
                commit: source.commit.clone(),
            };
            let handle = std::thread::spawn(move || this.run());
            if let Ok(mut clones) = self.clones.lock() {
                clones.retain(|h| !h.is_finished());
                clones.push(handle);
            }
        }
        Ok(SourceClone::Cloning {
            directory,
            git_ref: source.git_ref,
            commit: source.commit,
            version,
        })
    }

    /// What a background clone needs, so it can outlive the request that started it: a fresh
    /// clone takes tens of seconds, and the user is writing their description meanwhile.
    fn snapshot(&self) -> CloneSnapshot {
        CloneSnapshot {
            home: self.home.clone(),
            repo_url: self.repo_url.clone(),
            version: self.version.clone(),
            cloning: self.cloning.clone(),
        }
    }

    /// Writes the session and starts the source clone. Blocks for up to the `ls-remote` timeout.
    pub fn prepare(&self, client: &TriageClient) -> Result<TriagePrompt, TriageError> {
        let source_clone = self
            .start_source_clone()
            .unwrap_or_else(|reason| SourceClone::Failed {
                version: self.version.clone(),
                reason,
            });
        let trace = crate::trace::TraceConfig::from_env(&self.home);
        let session = write_session(
            &self.home,
            &trace,
            Entry::App {
                client: client.describe(),
            },
            format!(
                "running (pid {}, version {}); this session runs inside it",
                std::process::id(),
                self.version
            ),
            Some(source_clone),
        )
        .map_err(TriageError::Write)?;
        Ok(TriagePrompt {
            prompt: build_app_prompt(&session.prompt_file),
            session,
        })
    }

    /// Waits for background clones to finish (tests).
    pub fn wait_for_clones(&self) {
        let handles: Vec<_> = self
            .clones
            .lock()
            .map(|mut c| c.drain(..).collect())
            .unwrap_or_default();
        for handle in handles {
            let _ = handle.join();
        }
    }
}

struct CloneSnapshot {
    home: PathBuf,
    repo_url: String,
    version: String,
    cloning: Arc<Mutex<HashSet<PathBuf>>>,
}

struct CloneJob {
    service: CloneSnapshot,
    directory: PathBuf,
    commit: String,
}

impl CloneJob {
    fn run(self) {
        let CloneSnapshot {
            home,
            repo_url,
            version,
            cloning,
        } = self.service;
        let worker = TriageService {
            home,
            repo_url,
            version,
            release: Mutex::new(None),
            cloning: cloning.clone(),
            clones: Mutex::new(Vec::new()),
        };
        if let Err(error) = worker.clone_source(&self.commit) {
            tracing::warn!(%error, commit = %self.commit, "triage source clone failed");
        }
        if let Ok(mut set) = cloning.lock() {
            set.remove(&self.directory);
        }
    }
}
