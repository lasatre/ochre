//! T3's worktree hygiene (`apps/server/src/storageCleanup.ts`): an hourly sweep that removes
//! thread worktrees by the cleanup rules, keeping any with a reason, and its last-run report;
//! and recreating a thread's worktree whose folder is gone
//! (`apps/server/src/workspace/restoreMissingWorktree.ts`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use ochre_core::{Millis, Project, ProjectId, Thread, ThreadId, WorktreeRef};
use ochre_git::cleanup::{self as git, KeepWhen};

use super::{Ochre, Update, is_inside};
use crate::settings::WorktreeCleanup;
pub use ochre_wire::threads::UnsavedWork;

pub use ochre_wire::cleanup::{CleanupEntry, CleanupOutcome, CleanupReport, CleanupTrigger};

const DAY_MS: Millis = 86_400_000;
/// Folders nothing uses are reported only once they are an hour old.
const ORPHAN_GRACE_MS: Millis = 3_600_000;
const REPORT_ENTRY_LIMIT: usize = 200;
const SWEEP_EVERY: Duration = Duration::from_secs(3600);

/// What is needed to remove a deleted thread's worktree when the user says so.
#[derive(Clone)]
pub(crate) struct LeftWorktree {
    /// The record of a thread with several repositories.
    pub folder: Option<ochre_core::TaskFolder>,
    /// The agent that may still be on its way out of the folder.
    pub session: Option<tokio::sync::mpsc::UnboundedSender<super::SessionInput>>,
}

/// A thread deleted just now, whose worktree the on-delete rule may remove.
#[derive(Clone, Debug)]
pub(crate) struct DeletedThread {
    pub thread: Thread,
    pub worktree: WorktreeRef,
}

/// Whether `path` is a folder directly inside the scratch root `root` (a real path).
pub(crate) fn in_scratch_root(root: &Option<String>, path: &str) -> bool {
    let Some(root) = root else {
        return false;
    };
    let real = std::fs::canonicalize(path)
        .map(|p| super::strip_verbatim(&p))
        .unwrap_or_else(|_| path.to_owned());
    Path::new(&real)
        .parent()
        .is_some_and(|parent| path_key(&parent.to_string_lossy()) == path_key(root))
}

/// One worktree and what the sweep needs to know about the threads using it.
struct Candidate {
    path: String,
    thread: Thread,
    branch: String,
    members: usize,
    deleted: bool,
    idle: bool,
    activity: Millis,
    project: Option<Project>,
    thread_ids: Vec<ThreadId>,
    /// A No project thread's own folder, directly in the scratch root.
    scratch: bool,
    /// The thread's folder when its project spans several repositories.
    task_folder: Option<ochre_core::TaskFolder>,
}

/// The folders that go when a worktree is removed, as [`worktree_key`]s: the worktree, or a task
/// folder with its checkouts.
fn removed_keys(path: &str, task_folder: Option<&ochre_core::TaskFolder>) -> Vec<String> {
    let mut keys = vec![worktree_key(path)];
    if let Some(folder) = task_folder {
        keys.push(worktree_key(&folder.root));
        keys.extend(
            folder
                .repositories
                .iter()
                .map(|r| worktree_key(&r.worktree_path)),
        );
    }
    keys
}

/// Work that exists only in what goes with a worktree.
fn unsaved(path: &str, task_folder: Option<&ochre_core::TaskFolder>) -> Vec<UnsavedWork> {
    let found = match task_folder {
        Some(folder) => crate::task_folders::unsaved(folder),
        None if !Path::new(path).exists() => vec![],
        None => crate::task_folders::unsaved_in(Path::new(path))
            .map(|reason| (PathBuf::from(path), reason))
            .into_iter()
            .collect(),
    };
    found
        .into_iter()
        .map(|(path, reason)| UnsavedWork {
            path: path.to_string_lossy().into_owned(),
            reason,
        })
        .collect()
}

/// T3's answer when something stayed.
fn kept(what: &[(PathBuf, String)]) -> String {
    let what: Vec<String> = what
        .iter()
        .map(|(path, reason)| format!("{} ({reason})", path.display()))
        .collect();
    format!("Kept {}.", what.join(", "))
}

fn is_in(key: &str, folders: &[String]) -> bool {
    folders.iter().any(|f| {
        key == f
            || key
                .strip_prefix(f.as_str())
                .is_some_and(|r| r.starts_with('/'))
    })
}

fn sentence(text: &str) -> String {
    let mut c = text.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn path_key(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_lowercase()
}

/// Which threads share a worktree: its path with symbolic links resolved, because a thread can
/// store the same folder through a link (T3 #53454). Network paths stay as written, since
/// touching one from Windows signs in to its host.
pub(crate) fn worktree_key(p: &str) -> String {
    let normalized = p.replace('\\', "/");
    if normalized.starts_with("//") {
        return path_key(p);
    }
    match std::fs::canonicalize(p) {
        Ok(real) => {
            let real = real.to_string_lossy().into_owned();
            path_key(real.strip_prefix(r"\\?\").unwrap_or(&real))
        }
        Err(_) => path_key(p),
    }
}

pub(crate) fn report_path(home: &Path) -> PathBuf {
    home.join("worktree-cleanup.json")
}

pub(crate) fn load_report(home: &Path) -> Option<CleanupReport> {
    serde_json::from_slice(&std::fs::read(report_path(home)).ok()?).ok()
}

impl Ochre {
    /// The folders Ochre creates worktrees in: the configured one and the default.
    fn managed_worktree_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = vec![self.inner.config.home.join("worktrees")];
        if let Some(d) = self.settings().worktrees_dir {
            dirs.insert(0, d);
        }
        dirs
    }

    pub(crate) fn is_managed_worktree(&self, path: &Path) -> bool {
        self.managed_worktree_dirs()
            .iter()
            .any(|dir| is_inside(path, dir))
    }

    /// The last sweep's report.
    pub fn cleanup_report(&self) -> Option<CleanupReport> {
        self.inner
            .cleanup_report
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Runs the cleanup sweep now (T3's "Delete now"), applying each project's rules.
    pub async fn run_cleanup(&self) -> CleanupReport {
        self.sweep(CleanupTrigger::Manual, vec![]).await
    }

    /// Starts the hourly sweep; it runs only while a cleanup rule is on.
    pub(crate) fn start_cleanup_schedule(&self) {
        let ochre = self.clone();
        tokio::spawn(async move {
            let mut every = tokio::time::interval(SWEEP_EVERY);
            every.tick().await;
            loop {
                every.tick().await;
                if ochre.settings().any_cleanup() {
                    ochre.sweep(CleanupTrigger::Automatic, vec![]).await;
                }
            }
        });
    }

    /// A sweep after a settings change or a deleted thread, in the background.
    pub(crate) fn sweep_soon(&self, deleted: Vec<DeletedThread>) {
        let ochre = self.clone();
        // Settings change on the UI thread, outside the runtime.
        self.inner.runtime.spawn(async move {
            ochre.sweep(CleanupTrigger::Automatic, deleted).await;
        });
    }

    pub(crate) async fn sweep(
        &self,
        trigger: CleanupTrigger,
        deleted: Vec<DeletedThread>,
    ) -> CleanupReport {
        let _running = self.inner.cleanup_running.lock().await;
        let ochre = self.clone();
        let entries = tokio::task::spawn_blocking(move || ochre.sweep_blocking(trigger, deleted))
            .await
            .unwrap_or_default();
        let mut report = CleanupReport {
            trigger,
            finished_at: crate::provider::now_ms(),
            omitted: entries.len().saturating_sub(REPORT_ENTRY_LIMIT),
            removed: 0,
            kept: 0,
            failed: 0,
            bytes_freed: 0,
            entries: vec![],
        };
        for e in &entries {
            match e.outcome {
                CleanupOutcome::Removed => {
                    report.removed += 1;
                    report.bytes_freed += e.bytes.unwrap_or(0);
                }
                CleanupOutcome::Kept => report.kept += 1,
                CleanupOutcome::Failed => report.failed += 1,
            }
        }
        report.entries = entries.into_iter().take(REPORT_ENTRY_LIMIT).collect();
        if let Ok(bytes) = serde_json::to_vec_pretty(&report) {
            let _ = std::fs::write(report_path(&self.inner.config.home), bytes);
        }
        *self
            .inner
            .cleanup_report
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(report.clone());
        let _ = self.inner.updates.send(Update::Cleanup);
        report
    }

    fn candidates(&self, deleted: Vec<DeletedThread>) -> Vec<Candidate> {
        let scratch_root = self.real_scratch_root();
        self.read(|s| {
            let facts = |t: &Thread| {
                let turns: Vec<_> = s.turns_of(&t.id).collect();
                let idle = !turns.iter().any(|x| x.status.is_open())
                    && s.pending_requests(Some(&t.id)).next().is_none()
                    && !t.usage_limit.as_ref().is_some_and(|l| l.auto_resume);
                let activity = turns
                    .iter()
                    .flat_map(|x| [Some(x.created_at), x.started_at, x.ended_at])
                    .flatten()
                    .chain([t.created_at])
                    .max()
                    .unwrap_or(t.created_at);
                (idle, activity)
            };
            let mut groups: HashMap<String, Vec<&Thread>> = HashMap::new();
            for t in s.threads.values() {
                if let Some(w) = &t.worktree {
                    groups.entry(worktree_key(&w.path)).or_default().push(t);
                }
            }
            // Threads in another checkout or a folder inside what would go share it too
            // (T3 #49939, #50790).
            let elsewhere = |own: &str, path: &str, folder: Option<&ochre_core::TaskFolder>| {
                let removed = removed_keys(path, folder);
                groups
                    .iter()
                    .filter(|(key, _)| *key != own && is_in(key, &removed))
                    .map(|(_, threads)| threads.len())
                    .sum::<usize>()
            };
            let mut out = vec![];
            let mut seen = HashSet::new();
            for d in &deleted {
                let key = worktree_key(&d.worktree.path);
                seen.insert(key.clone());
                let group = groups.get(&key).cloned().unwrap_or_default();
                let (_, activity) = facts(&d.thread);
                out.push(Candidate {
                    path: d.worktree.path.clone(),
                    thread: d.thread.clone(),
                    branch: d.worktree.branch.clone(),
                    members: 1
                        + group.len()
                        + elsewhere(&key, &d.worktree.path, d.worktree.task_folder.as_ref()),
                    deleted: true,
                    idle: group.iter().all(|t| facts(t).0),
                    activity,
                    project: s.projects.get(&d.thread.project_id).cloned(),
                    thread_ids: group.iter().map(|t| t.id.clone()).collect(),
                    scratch: d.worktree.branch.is_empty()
                        && in_scratch_root(&scratch_root, &d.worktree.path),
                    task_folder: d.worktree.task_folder.clone(),
                });
            }
            let mut keys: Vec<_> = groups.keys().cloned().collect();
            keys.sort();
            for key in keys {
                if seen.contains(&key) {
                    continue;
                }
                let mut group = groups[&key].clone();
                group.sort_by_key(|t| t.created_at);
                // Subagents and side chats working in their owner's folder are the owner's.
                let owner = worktree_owner(&group);
                let thread = owner.unwrap_or(group[0]);
                let Some(w) = thread.worktree.clone() else {
                    continue;
                };
                let (path, branch, task_folder) = (w.path, w.branch, w.task_folder);
                let elsewhere = elsewhere(&key, &path, task_folder.as_ref());
                out.push(Candidate {
                    path: path.clone(),
                    thread: thread.clone(),
                    branch: branch.clone(),
                    members: match elsewhere {
                        0 if owner.is_some() => 1,
                        n => group.len() + n,
                    },
                    deleted: false,
                    idle: group.iter().all(|t| facts(t).0),
                    activity: group.iter().map(|t| facts(t).1).max().unwrap_or(0),
                    project: s.projects.get(&thread.project_id).cloned(),
                    thread_ids: group.iter().map(|t| t.id.clone()).collect(),
                    scratch: branch.is_empty() && in_scratch_root(&scratch_root, &path),
                    task_folder,
                });
            }
            out
        })
    }

    fn sweep_blocking(
        &self,
        trigger: CleanupTrigger,
        deleted: Vec<DeletedThread>,
    ) -> Vec<CleanupEntry> {
        let now = crate::provider::now_ms();
        let candidates = self.candidates(deleted);
        let mut entries = vec![];
        let mut referenced: HashSet<String> = HashSet::new();
        for c in &candidates {
            referenced.insert(path_key(&c.path));
            let rules = self.settings().cleanup_for(c.thread.project_id.as_str());
            if let Some(entry) = self.inspect(c, &rules, now) {
                entries.push(entry);
            }
        }
        entries.extend(self.orphans(&referenced, now, trigger == CleanupTrigger::Manual));
        entries.extend(self.browser_artifacts_entry());
        entries
    }

    /// T3's browser artifacts rule: screenshots and recordings older than the setting go.
    fn browser_artifacts_entry(&self) -> Option<CleanupEntry> {
        let days = self.settings().browser_artifacts_after_days?;
        let dir = self.browser_artifacts_dir();
        let entry = |outcome, reason: String, bytes| CleanupEntry {
            outcome,
            reason,
            path: dir.display().to_string(),
            project_path: None,
            thread_title: None,
            bytes,
        };
        Some(
            match crate::recording::sweep_old(&dir, days, std::time::SystemTime::now()) {
                Ok(swept) if swept.files > 0 => entry(
                    CleanupOutcome::Removed,
                    format!("Removed {} browser artifacts", swept.files),
                    Some(swept.bytes),
                ),
                Ok(_) => entry(CleanupOutcome::Kept, "No expired files".to_owned(), None),
                Err(error) => entry(CleanupOutcome::Failed, error.to_string(), None),
            },
        )
    }

    fn has_terminal(&self, ids: &[ThreadId]) -> bool {
        ids.iter()
            .any(|id| !self.inner.terminals.ids(id).is_empty())
    }

    /// One worktree's outcome, or `None` when its folder is already gone.
    fn inspect(&self, c: &Candidate, rules: &WorktreeCleanup, now: Millis) -> Option<CleanupEntry> {
        let path = Path::new(&c.path);
        if !path.exists() {
            return None;
        }
        let entry = |outcome, reason: &str, bytes| CleanupEntry {
            outcome,
            reason: sentence(reason),
            path: c.path.clone(),
            project_path: c.project.as_ref().map(|p| p.root.clone()),
            thread_title: Some(c.thread.title.clone()),
            bytes,
        };
        let keep = |reason: &str| Some(entry(CleanupOutcome::Kept, reason, None));
        if c.deleted && !rules.on_delete {
            return keep("no rules apply");
        }
        if c.members > 1 {
            return keep(&format!("shared by {} threads", c.members));
        }
        let Some(project) = &c.project else {
            return keep("project is unavailable");
        };
        if !c.idle {
            return keep("thread is running or has pending work");
        }
        if c.branch.is_empty() && !c.scratch {
            return keep("thread has no branch");
        }
        if self.has_terminal(&c.thread_ids) {
            return keep("open terminal");
        }
        let activity = c.activity;
        let old = !c.deleted
            && rules
                .after_days
                .is_some_and(|d| activity < now - d as Millis * DAY_MS);
        let settled_at = c.thread.shelf.settled_at;
        let settled_for = settled_at.map(|at| now - at.max(activity));
        let settled_days = settled_for.map(|f| f / DAY_MS);
        let settled = settled_for
            .zip(rules.settled_after_days)
            .is_some_and(|(f, d)| f >= d as Millis * DAY_MS);
        // A worktree is unchanged before its first commit, so only finished threads qualify.
        let unchanged_applies = rules.unchanged && (settled_at.is_some() || c.thread.archived);
        let mut eligible = c.deleted || old || settled;
        let mut removal = if c.deleted {
            "thread was deleted".to_owned()
        } else if old {
            format!("inactive for {} days", (now - activity) / DAY_MS)
        } else {
            format!("settled for {} days", settled_days.unwrap_or(0))
        };
        let not_due = if let (false, Some(d)) = (c.deleted, rules.after_days) {
            format!("inactive for {} of {d} days", (now - activity) / DAY_MS)
        } else if let Some(d) = rules.settled_after_days {
            match settled_days {
                None => "not settled".into(),
                Some(days) => format!("settled for {days} of {d} days"),
            }
        } else if rules.on_merge {
            "not merged".into()
        } else if unchanged_applies {
            "has commits beyond the default branch".into()
        } else if rules.unchanged {
            "not settled".into()
        } else {
            "no rules apply".into()
        };
        if c.scratch {
            // The merge and unchanged rules read Git, which a scratch folder does not have.
            if !eligible {
                return keep(
                    if rules.after_days.is_some() || rules.settled_after_days.is_some() {
                        &not_due
                    } else {
                        "no rules apply"
                    },
                );
            }
            return self.remove_scratch_folder(c, rules, &removal, &entry);
        }
        if let Some(folder) = &c.task_folder {
            // A task folder spans several repositories: the time rules apply to it as a whole,
            // and every checkout is looked at for work before it goes.
            if !eligible {
                return keep(&not_due);
            }
            return self.remove_task_folder_for_cleanup(c, rules, folder, &removal, &entry);
        }
        // Only the Git rules can make a worktree that is not yet due eligible.
        if !eligible && !unchanged_applies && !rules.on_merge {
            return keep(&not_due);
        }
        let repo = self
            .git_folder(None, Some(&project.id))
            .unwrap_or_else(|| PathBuf::from(&project.root));
        let repo = repo.as_path();
        if let Some(reason) = self.path_reason(repo, path) {
            return keep(reason);
        }
        if self.project_in(&c.path, None).is_some() {
            return keep("contains a project checkout");
        }
        if ochre_git::vcs::current_branch(path)
            .ok()
            .flatten()
            .as_deref()
            != Some(c.branch.as_str())
        {
            return keep("repository or branch changed");
        }
        // A paused merge, rebase or bisect can hold work only in its state files (T3 #54284).
        if git::operation_in_progress(path) {
            return keep("repository or branch changed");
        }
        let Some(head) = git::resolve_commit(path, "HEAD") else {
            // A deleted branch ref leaves HEAD unborn (T3 #58037).
            return keep("branch ref is missing");
        };
        if !eligible {
            let remote = ochre_git::vcs::primary_remote(repo).ok().flatten();
            let (default_branch, default_ref) = match &remote {
                None => {
                    if !unchanged_applies {
                        return keep(if rules.unchanged {
                            &not_due
                        } else {
                            "no remote is configured for merged-worktree cleanup"
                        });
                    }
                    let Some(r) = git::head_ref(repo) else {
                        return keep("project branch is unavailable");
                    };
                    (r["refs/heads/".len()..].to_owned(), r)
                }
                Some(remote) => {
                    let Some(branch) = ochre_git::vcs::default_branch(repo).ok().flatten() else {
                        return keep("default branch is unavailable");
                    };
                    git::fetch_remote_branch(repo, remote, &branch);
                    let r = format!("refs/remotes/{remote}/{branch}");
                    (branch, r)
                }
            };
            let integrated = git::resolve_commit(path, &default_ref)
                .is_some_and(|base| git::is_integrated(path, &head, &base));
            eligible = integrated && unchanged_applies;
            if eligible {
                removal = if remote.is_none() {
                    "no commits beyond the project branch".into()
                } else {
                    "no commits beyond the default branch".into()
                };
            }
            if !eligible && remote.is_some() && rules.on_merge {
                let env = self.forge_env(path);
                let pr = match checked_out_pull_request(&c.branch) {
                    Some(number) => super::source_control::pull_request(&env, path, number)
                        .ok()
                        .flatten(),
                    None => super::source_control::lookup_pr(&env, path, &c.branch, false)
                        .ok()
                        .flatten()
                        .or_else(|| {
                            super::source_control::lookup_pr_in_fork(&env, path, &c.branch)
                                .ok()
                                .flatten()
                        }),
                };
                eligible = pr.is_some_and(|pr| {
                    has_landed(&pr, &c.branch, &default_branch, &head, integrated)
                });
                if eligible {
                    removal = "pull request was merged".into();
                }
            }
            if !eligible && remote.is_none() {
                return keep(if integrated {
                    &not_due
                } else {
                    "has commits beyond the project branch"
                });
            }
        }
        if !eligible {
            return keep(&not_due);
        }
        // A full status walks the whole checkout, so only a removable worktree pays for it.
        if let Some(changes) = git::local_changes_reason(path, rules.keep_when) {
            return keep(&changes);
        }
        let bytes = git::folder_size(path);
        // New activity since the checks above cancels the removal.
        if self.has_terminal(&c.thread_ids) {
            return keep("open terminal");
        }
        if !c.deleted && !self.still_idle(&c.thread_ids) {
            return keep("thread is running or has pending work");
        }
        if let Some(reason) = self.joined_since(c) {
            return keep(&reason);
        }
        if ochre_git::vcs::current_branch(path)
            .ok()
            .flatten()
            .as_deref()
            != Some(c.branch.as_str())
        {
            return keep("repository or branch changed since check");
        }
        if git::operation_in_progress(path) {
            return keep("repository or branch changed since check");
        }
        if git::resolve_commit(path, "HEAD").as_deref() != Some(head.as_str()) {
            return keep("commit changed since check");
        }
        if let Some(changes) = git::local_changes_reason(path, rules.keep_when) {
            return keep(&changes);
        }
        if &self.settings().cleanup_for(c.thread.project_id.as_str()) != rules {
            return keep("settings changed since check");
        }
        match git::remove_for_cleanup(repo, path, rules.keep_when == KeepWhen::TrackedChanges) {
            Ok(()) => {
                tracing::info!(path = %c.path, "worktree cleanup removed a worktree");
                Some(entry(CleanupOutcome::Removed, &removal, Some(bytes)))
            }
            Err(e) => Some(entry(CleanupOutcome::Failed, &e, None)),
        }
    }

    /// Removes a task folder when no checkout of it holds work worth keeping; what is kept stays,
    /// with the reason, and the project's own `remove` command runs first when it may.
    fn remove_task_folder_for_cleanup(
        &self,
        c: &Candidate,
        rules: &WorktreeCleanup,
        folder: &ochre_core::TaskFolder,
        removal: &str,
        entry: &dyn Fn(CleanupOutcome, &str, Option<u64>) -> CleanupEntry,
    ) -> Option<CleanupEntry> {
        let keep_when = rules.keep_when;
        let bytes: u64 = folder
            .repositories
            .iter()
            .map(|r| git::folder_size(Path::new(&r.worktree_path)))
            .sum();
        let inspect = |checkout: &crate::task_folders::Checkout| {
            // Removed before the checkout that holds them.
            let nested: Vec<String> = folder
                .repositories
                .iter()
                .filter(|r| Path::new(&r.worktree_path) != checkout.worktree_path)
                .filter_map(|r| {
                    let inside = Path::new(&r.worktree_path).strip_prefix(&checkout.worktree_path);
                    Some(inside.ok()?.to_string_lossy().replace('\\', "/"))
                })
                .collect();
            let keep = if git::operation_in_progress(&checkout.worktree_path) {
                Some("repository or branch changed".to_owned())
            } else if let Some(reason) = self.joined_since(c) {
                Some(reason)
            } else {
                git::local_changes_reason_beside(&checkout.worktree_path, keep_when, &nested)
                    .or_else(|| git::unreachable_commits_reason(&checkout.worktree_path))
            };
            crate::task_folders::Verdict {
                keep,
                force: keep_when == KeepWhen::TrackedChanges
                    || git::nested_gitlinks_only(&checkout.worktree_path, &nested),
            }
        };
        let keep = |reason: &str| Some(entry(CleanupOutcome::Kept, reason, None));
        if self.project_in(&c.path, Some(folder)).is_some() {
            return keep("contains a project checkout");
        }
        // New activity since the checks above cancels the removal.
        if self.has_terminal(&c.thread_ids) {
            return keep("open terminal");
        }
        if !c.deleted && !self.still_idle(&c.thread_ids) {
            return keep("thread is running or has pending work");
        }
        if let Some(reason) = self.joined_since(c) {
            return keep(&reason);
        }
        let gate = self.layout_gate(&c.thread.project_id, None);
        let kept_branches = std::collections::HashSet::new();
        let removed = crate::task_folders::remove(
            folder,
            &crate::task_folders::RemoveOptions {
                force: false,
                delete_branch: None,
                keep_branch_in: &kept_branches,
                gate: &gate,
                inspect: Some(&inspect),
                loose_files: false,
                laid_out: true,
                forget: true,
            },
        );
        match removed.kept.first() {
            None => {
                tracing::info!(path = %c.path, "worktree cleanup removed a task folder");
                Some(entry(CleanupOutcome::Removed, removal, Some(bytes)))
            }
            Some((path, reason)) => Some(entry(
                CleanupOutcome::Kept,
                &format!("{} {reason}", path.display()),
                None,
            )),
        }
    }

    /// The scratch folder as the file system really has it (links followed), whether or not
    /// threads without a project are available here; `None` before the first one is made.
    pub(crate) fn real_scratch_root(&self) -> Option<String> {
        let root = crate::scratch::scratch_folder_root(&self.inner.config.home);
        std::fs::canonicalize(root)
            .ok()
            .map(|p| super::strip_verbatim(&p))
    }

    /// Why a No project folder must stay whatever the retention says: nothing can bring its
    /// files back (T3's `scratchKeepReason`).
    fn scratch_keep_reason(
        &self,
        path: &Path,
        thread_ids: &[ThreadId],
        rules: &WorktreeCleanup,
    ) -> Option<String> {
        if path
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            return Some("folder is a symbolic link".into());
        }
        // Every file here is untracked, and only "tracked-changes" lets cleanup delete those.
        if rules.keep_when != KeepWhen::TrackedChanges {
            let mut names: Vec<String> = std::fs::read_dir(path)
                .ok()?
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n != "node_modules")
                .collect();
            names.sort();
            if let Some(file) = names.first() {
                return Some(format!("has local files ({file})"));
            }
        }
        // Each run of a scheduled task works on what its earlier runs left in the folder.
        if self.any_scheduled_task_runs_in(thread_ids) {
            return Some("thread has a scheduled task".into());
        }
        None
    }

    /// What can stop a scratch folder's removal right now.
    fn scratch_blocked(
        &self,
        c: &Candidate,
        path: &Path,
        rules: &WorktreeCleanup,
    ) -> Option<String> {
        self.scratch_keep_reason(path, &c.thread_ids, rules)
            .or_else(|| {
                self.project_in(&c.path, None)
                    .map(|_| "contains a project checkout".to_owned())
            })
            .or_else(|| self.joined_since(c))
            .or_else(|| {
                self.has_terminal(&c.thread_ids)
                    .then(|| "open terminal".to_owned())
            })
            .or_else(|| {
                (!c.deleted && !self.still_idle(&c.thread_ids))
                    .then(|| "thread is running or has pending work".to_owned())
            })
    }

    /// T3's scratch removal: the folder goes with all it holds. The thread keeps the path; the
    /// next turn makes the folder again, empty.
    fn remove_scratch_folder(
        &self,
        c: &Candidate,
        rules: &WorktreeCleanup,
        removal: &str,
        entry: &dyn Fn(CleanupOutcome, &str, Option<u64>) -> CleanupEntry,
    ) -> Option<CleanupEntry> {
        let path = Path::new(&c.path);
        let keep = |reason: &str| Some(entry(CleanupOutcome::Kept, reason, None));
        if let Some(reason) = self.scratch_blocked(c, path, rules) {
            return keep(&reason);
        }
        let bytes = git::folder_size(path);
        // The walk takes time, so the cheap checks run again right before removal.
        if let Some(reason) = self.scratch_blocked(c, path, rules) {
            return keep(&reason);
        }
        if &self.settings().cleanup_for(c.thread.project_id.as_str()) != rules {
            return keep("settings changed since check");
        }
        match git::remove_folder(path) {
            Ok(()) => {
                tracing::info!(thread = %c.thread.id, "storage cleanup removed scratch folder");
                Some(entry(CleanupOutcome::Removed, removal, Some(bytes)))
            }
            Err(e) => Some(entry(CleanupOutcome::Failed, &e.to_string(), None)),
        }
    }

    fn still_idle(&self, ids: &[ThreadId]) -> bool {
        self.read(|s| {
            ids.iter().all(|id| {
                !s.turns_of(id).any(|t| t.status.is_open())
                    && s.pending_requests(Some(id)).next().is_none()
            })
        })
    }

    /// Why a worktree's folder itself must stay: T3's `worktreePathReason`.
    fn path_reason(&self, repo: &Path, path: &Path) -> Option<&'static str> {
        if path
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            return Some("worktree is a symbolic link");
        }
        if !self.is_managed_worktree(path) {
            return Some("outside the managed worktree folder");
        }
        if !ochre_git::is_linked_worktree_of(repo, path).unwrap_or(false) {
            return Some("not a linked worktree");
        }
        None
    }

    /// The title of a project whose folder is in what would go with a worktree, also through a
    /// link (T3 #52116).
    fn project_in(
        &self,
        path: &str,
        task_folder: Option<&ochre_core::TaskFolder>,
    ) -> Option<String> {
        let removed = removed_keys(path, task_folder);
        self.read(|s| {
            s.projects
                .values()
                .find(|p| is_in(&worktree_key(&p.root), &removed))
                .map(|p| p.name.clone())
        })
    }

    /// The threads that work in what would go with a worktree (T3 #59129).
    fn threads_in(
        &self,
        path: &str,
        task_folder: Option<&ochre_core::TaskFolder>,
    ) -> Vec<ThreadId> {
        let removed = removed_keys(path, task_folder);
        self.read(|s| {
            s.threads
                .values()
                .filter(|t| {
                    t.worktree
                        .as_ref()
                        .is_some_and(|w| is_in(&worktree_key(&w.path), &removed))
                })
                .map(|t| t.id.clone())
                .collect()
        })
    }

    /// Whether a thread or a project is in what would go with a worktree. A thread of another
    /// project can have moved there.
    pub(crate) fn still_used(
        &self,
        path: &str,
        task_folder: Option<&ochre_core::TaskFolder>,
    ) -> bool {
        self.project_in(path, task_folder).is_some()
            || !self.threads_in(path, task_folder).is_empty()
    }

    /// Why a candidate stays when threads came to it after the sweep listed it.
    fn joined_since(&self, c: &Candidate) -> Option<String> {
        let now = self.threads_in(&c.path, c.task_folder.as_ref());
        let joined = now.iter().any(|id| !c.thread_ids.contains(id));
        joined.then(|| format!("shared by {} threads", now.len()))
    }

    /// Folders in the worktrees folder that no thread uses: reported, never removed.
    fn orphans(
        &self,
        referenced: &HashSet<String>,
        now: Millis,
        measure: bool,
    ) -> Vec<CleanupEntry> {
        let roots: Vec<String> =
            self.read(|s| s.projects.values().map(|p| p.root.clone()).collect());
        let mut out = vec![];
        let mut reported = HashSet::new();
        let is_dir = |e: &std::fs::DirEntry| e.file_type().is_ok_and(|t| t.is_dir());
        // <worktrees>/<repository>/<folder>, and No project's folders directly in the scratch root.
        let mut folders: Vec<(std::fs::DirEntry, bool)> = vec![];
        for dir in self.managed_worktree_dirs() {
            let Ok(repos) = std::fs::read_dir(&dir) else {
                continue;
            };
            for repo in repos.flatten().filter(is_dir) {
                if let Ok(inner) = std::fs::read_dir(repo.path()) {
                    folders.extend(inner.flatten().filter(is_dir).map(|f| (f, false)));
                }
            }
        }
        let scratch = crate::scratch::scratch_folder_root(&self.inner.config.home);
        if let Ok(inner) = std::fs::read_dir(&scratch) {
            folders.extend(inner.flatten().filter(is_dir).map(|f| (f, true)));
        }
        for (folder, scratch) in folders {
            let path = folder.path();
            let text = path.to_string_lossy().into_owned();
            let key = path_key(&text);
            if referenced.contains(&key)
                || referenced.iter().any(|r| r.starts_with(&format!("{key}/")))
                || !reported.insert(key.clone())
                || roots
                    .iter()
                    .any(|r| path_key(r) == key || is_inside(Path::new(r), &path))
            {
                continue;
            }
            let modified = folder
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as Millis);
            if modified.is_some_and(|m| m > now - ORPHAN_GRACE_MS) {
                continue;
            }
            let linked = path.join(".git").is_file();
            out.push(CleanupEntry {
                outcome: CleanupOutcome::Kept,
                reason: if linked {
                    "No thread uses this worktree"
                } else if scratch {
                    "No thread uses this folder"
                } else {
                    "No thread uses this folder, and it isn't a git worktree"
                }
                .into(),
                path: text,
                project_path: None,
                thread_title: None,
                bytes: measure.then(|| git::folder_size(&path)),
            });
        }
        out
    }

    /// The thread's worktree, when no other thread uses it and it is still there: what T3's
    /// delete asks about ("Delete the worktree too?").
    pub fn sole_worktree(&self, thread_id: &ThreadId) -> Option<String> {
        let w = self.read(|s| s.threads.get(thread_id)?.worktree.clone())?;
        let folder = w.task_folder.as_ref();
        let sole = Path::new(&w.path).is_dir()
            && self.project_in(&w.path, folder).is_none()
            && self
                .threads_in(&w.path, folder)
                .iter()
                .all(|id| id == thread_id);
        sole.then_some(w.path)
    }

    /// The work that would be lost with [`Self::sole_worktree`], for the question to name.
    pub async fn unsaved_in_worktree(&self, thread_id: &ThreadId) -> Vec<UnsavedWork> {
        let Some(w) = self.read(|s| s.threads.get(thread_id)?.worktree.clone()) else {
            return vec![];
        };
        tokio::task::spawn_blocking(move || unsaved(&w.path, w.task_folder.as_ref()))
            .await
            .unwrap_or_default()
    }

    /// Removes a worktree of a project's repository, or the whole task folder of a thread that
    /// had several (the answer to "Delete the worktree too?"). `told` names the folders whose
    /// unsaved work the user knows goes too; with work anywhere else, nothing is removed.
    /// Branches are kept.
    pub async fn remove_worktree(
        &self,
        project_id: &ProjectId,
        path: String,
        told: Vec<String>,
    ) -> Result<(), String> {
        let repo = self
            .read(|s| s.projects.get(project_id).map(|p| p.root.clone()))
            .ok_or_else(|| "The project is gone.".to_owned())?;
        let gate = self.layout_gate(project_id, None);
        let key = worktree_key(&path);
        let left = self.left_worktrees().get(&key).cloned();
        let (folder, session) = left.map_or((None, None), |l| (l.folder, l.session));
        // Windows cannot remove a folder the agent still works in.
        if let Some(session) = session {
            let _ = tokio::time::timeout(Duration::from_secs(10), session.closed()).await;
        }
        let (ochre, project) = (self.clone(), project_id.clone());
        tokio::task::spawn_blocking(move || {
            let folder = folder.filter(|f| ochre_core::same_path(&f.project_root, &repo));
            // The answer can come long after the question: a thread may have joined since.
            if let Some(project) = ochre.project_in(&path, folder.as_ref()) {
                return Err(format!(
                    "The worktree is still used by the project \"{project}\"."
                ));
            }
            if !ochre.threads_in(&path, folder.as_ref()).is_empty() {
                return Err("The worktree is still used by a thread.".to_owned());
            }
            let told = |p: &str| told.iter().any(|t| ochre_core::same_path(t, p));
            let untold: Vec<_> = unsaved(&path, folder.as_ref())
                .into_iter()
                .filter(|u| !told(&u.path))
                .map(|u| (PathBuf::from(u.path), u.reason))
                .collect();
            if !untold.is_empty() {
                return Err(kept(&untold));
            }
            let Some(folder) = folder else {
                let repo = ochre
                    .git_folder(None, Some(&project))
                    .unwrap_or_else(|| repo.into());
                ochre_git::remove_worktree(&repo, Path::new(&path), false, true)
                    .map_err(|e| e.to_string())?;
                ochre.left_worktrees().remove(&key);
                return Ok(());
            };
            let root = Path::new(&folder.root);
            if root
                .symlink_metadata()
                .is_ok_and(|m| m.file_type().is_symlink())
            {
                return Err(kept(&[(root.into(), "is a symbolic link".into())]));
            }
            if !ochre.is_managed_worktree(root) {
                let reason = "is outside the managed worktree folder";
                return Err(kept(&[(root.into(), reason.into())]));
            }
            // Looked at again right before each goes, as the ones before it took their time.
            let inspect = |checkout: &crate::task_folders::Checkout| {
                let at = checkout.worktree_path.to_string_lossy();
                crate::task_folders::Verdict {
                    keep: (!told(&at))
                        .then(|| crate::task_folders::unsaved_in(&checkout.worktree_path))
                        .flatten(),
                    force: true,
                }
            };
            let removal = crate::task_folders::remove(
                &folder,
                &crate::task_folders::RemoveOptions {
                    force: false,
                    delete_branch: None,
                    keep_branch_in: &HashSet::new(),
                    gate: &gate,
                    inspect: Some(&inspect),
                    loose_files: told(&folder.root),
                    laid_out: true,
                    forget: true,
                },
            );
            if !removal.kept.is_empty() {
                return Err(kept(&removal.kept));
            }
            ochre.left_worktrees().remove(&key);
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?
    }

    pub(crate) fn left_worktrees(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, LeftWorktree>> {
        self.inner
            .left_worktrees
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Recreates the thread's worktree when its folder is gone or holds only build leftovers
    /// (T3's lazy restore before a turn or a terminal), then runs the project's setup script.
    /// Does nothing for a thread whose folder is there or lies outside the worktrees folder.
    pub(crate) fn restore_worktree(&self, thread_id: &ThreadId) -> Result<(), String> {
        let Some((w, project)) = self.read(|s| {
            let t = s.threads.get(thread_id)?;
            Some((t.worktree.clone()?, s.projects.get(&t.project_id)?.clone()))
        }) else {
            return Ok(());
        };
        let path = Path::new(&w.path);
        if let Some(folder) = &w.task_folder {
            return self.restore_task_folder(thread_id, &project, &w, folder);
        }
        // A No project thread whose folder cleanup removed gets it back, empty.
        if w.branch.is_empty() {
            if !path.exists() && in_scratch_root(&self.real_scratch_root(), &w.path) {
                std::fs::create_dir_all(path).map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        let leftover = path.exists() && git::is_leftover_folder(path);
        if (path.exists() && !leftover) || !self.is_managed_worktree(path) || w.branch.is_empty() {
            return Ok(());
        }
        tracing::warn!(%thread_id, path = %w.path, branch = %w.branch, "recreating missing worktree");
        if leftover {
            git::clear_leftovers(path);
        }
        let repo = self
            .git_folder(None, Some(&project.id))
            .unwrap_or_else(|| PathBuf::from(&project.root));
        git::recreate_worktree(&repo, path, &w.branch).map_err(|e| e.to_string())?;
        let setup = project
            .scripts
            .iter()
            .find(|x| x.run_on_worktree_create)
            .map(|x| x.id.clone());
        if let Some(setup) = setup
            && let Err(error) =
                self.run_project_script(thread_id, &setup, &format!("setup-{setup}"))
        {
            tracing::warn!(%error, "Couldn't set up restored workspace");
        }
        Ok(())
    }
}

/// The pull request whose head was checked out as `pr-<number>-<branch>`, the name a fork's
/// branch gets (T3 #51671).
fn checked_out_pull_request(branch: &str) -> Option<u64> {
    let (number, _) = branch.strip_prefix("pr-")?.split_once('-')?;
    number.parse().ok()
}

/// Whether the pull request a worktree's branch belongs to is merged with all the worktree has
/// (T3's `storageCleanupPullRequestMerged`).
fn has_landed(
    pr: &crate::github::PullRequest,
    branch: &str,
    default_branch: &str,
    head: &str,
    integrated: bool,
) -> bool {
    let is_its_branch =
        pr.head_ref == branch || branch == format!("pr-{}-{}", pr.number, pr.head_ref);
    pr.state == crate::github::PrState::Merged
        && (integrated || (is_its_branch && pr.base_ref == default_branch && pr.head_sha == head))
}

/// The thread a subagent, a delegated task or a side chat belongs to.
pub(crate) fn parent_of(t: &Thread) -> Option<ThreadId> {
    t.side_chat
        .as_ref()
        .map(|s| s.parent_thread_id.clone())
        .or_else(|| {
            t.delegated_from
                .as_ref()
                .map(|d| d.parent_thread_id.clone())
        })
        .or_else(|| {
            t.provider_subagent
                .as_ref()
                .map(|p| p.parent_thread_id.clone())
        })
}

/// T3's `worktreeOwner`: only a complete chain of subagents and side chats under one top
/// thread shares that thread's folder with it; any other group of threads is shared.
fn worktree_owner<'a>(threads: &[&'a Thread]) -> Option<&'a Thread> {
    if threads.len() == 1 {
        return threads.first().copied();
    }
    let by_id: HashMap<&ThreadId, &Thread> = threads.iter().map(|t| (&t.id, *t)).collect();
    let tops: Vec<&Thread> = threads
        .iter()
        .copied()
        .filter(|t| parent_of(t).is_none_or(|p| !by_id.contains_key(&p)))
        .collect();
    let [owner] = tops.as_slice() else {
        return None;
    };
    for t in threads {
        let mut current: &Thread = t;
        let mut seen = HashSet::new();
        while current.id != owner.id {
            let parent = parent_of(current)?;
            if !seen.insert(current.id.clone()) {
                return None;
            }
            current = by_id.get(&parent)?;
        }
    }
    Some(owner)
}

#[cfg(test)]
mod owner_tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use ochre_core::{PermissionMode, ProviderKind, SideChat};

    fn thread(parent: Option<&Thread>) -> Thread {
        Thread {
            id: ThreadId::new(),
            project_id: ProjectId::new(),
            title: String::new(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            provider_session_id: None,
            provider_resume_at: None,
            provider_fork: false,
            parked_sessions: Vec::new(),
            set_aside: None,
            context_boundary: None,
            recover_context: false,
            pending_context: None,
            forked_from: None,
            track: Default::default(),
            worktree: None,
            context: None,
            usage_limit: None,
            goal: None,
            shelf: Default::default(),
            tool_overrides: Default::default(),
            delegated_from: None,
            provider_subagent: None,
            workflow: None,
            side_chat: parent.map(|p| SideChat {
                parent_thread_id: p.id.clone(),
                root_thread_id: p.id.clone(),
                source_turn_id: None,
                context_pending: false,
                title_from_first_message: false,
                archived_with_parent: false,
            }),
            pull_requests: Vec::new(),
            issues: Vec::new(),
            group: None,
            archived: false,
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn a_squash_merged_fork_checkout_has_landed() {
        assert_eq!(checked_out_pull_request("pr-12-fix/it"), Some(12));
        for other in ["pr-fix", "pr-x-1", "fix-12-a", "pr-12"] {
            assert_eq!(checked_out_pull_request(other), None);
        }
        let pr: crate::github::PullRequest = serde_json::from_value(serde_json::json!({
            "number": 12, "title": "t", "url": "u", "base_ref": "main", "head_ref": "fix/it",
            "state": "merged", "is_draft": false, "head_sha": "abc",
        }))
        .unwrap();
        let landed = |branch, head| has_landed(&pr, branch, "main", head, false);
        assert!(landed("fix/it", "abc") && landed("pr-12-fix/it", "abc"));
        assert!(!landed("pr-12-fix/it", "abd"), "work on top of it");
        assert!(!landed("pr-13-fix/it", "abc") && !landed("other", "abc"));
        assert!(has_landed(&pr, "other", "main", "abd", true));
    }

    #[test]
    fn side_chats_share_their_parents_folder_but_unrelated_threads_share_it_with_each_other() {
        let parent = thread(None);
        let side = thread(Some(&parent));
        let nested = thread(Some(&side));
        let owner = worktree_owner(&[&parent, &side, &nested]).unwrap();
        assert_eq!(owner.id, parent.id);
        // Two threads that are not in one chain: the folder is shared.
        let stranger = thread(None);
        assert!(worktree_owner(&[&parent, &stranger]).is_none());
        // A side chat whose parent is not in the group has no owner here either.
        assert!(worktree_owner(&[&side, &stranger]).is_none());
        assert_eq!(worktree_owner(&[&stranger]).unwrap().id, stranger.id);
    }
}
