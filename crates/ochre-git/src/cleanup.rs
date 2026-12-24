//! The Git half of T3's worktree hygiene (`apps/server/src/storageCleanup.ts`,
//! `apps/server/src/workspace/restoreMissingWorktree.ts`): the local-change checks that keep a
//! worktree, its removal, and recreating a thread's worktree whose folder is gone.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::process::{git, os_args};
pub use ochre_wire::git::KeepWhen;

fn run_ok(cwd: &Path, args: &[&str]) -> Option<String> {
    let out = git(cwd, &os_args(args), &[], None, true).ok()?;
    (out.code == 0).then(|| out.text())
}

fn succeeds(cwd: &Path, args: &[&str]) -> bool {
    git(cwd, &os_args(args), &[], None, true).is_ok_and(|o| o.code == 0)
}

/// Why `cwd`'s local files keep it, in T3's words, or `None` when nothing does.
pub fn local_changes_reason(cwd: &Path, keep_when: KeepWhen) -> Option<String> {
    local_changes_reason_beside(cwd, keep_when, &[])
}

/// [local_changes_reason] of a checkout that has others inside it, at `nested`: looked at on
/// their own, so where this one records them as gitlinks they may differ on disk (T3 #50153).
pub fn local_changes_reason_beside(
    cwd: &Path,
    keep_when: KeepWhen,
    nested: &[String],
) -> Option<String> {
    let untracked = if keep_when == KeepWhen::TrackedChanges {
        "--untracked-files=no"
    } else {
        "--untracked-files=all"
    };
    let Ok(status) = git(
        cwd,
        &os_args(&[
            "status",
            "--porcelain=v1",
            "-z",
            "--ignore-submodules=none",
            untracked,
        ]),
        &[],
        None,
        true,
    ) else {
        return Some("worktree could not be fully inspected".into());
    };
    if status.code != 0 {
        return Some("worktree could not be fully inspected".into());
    }
    let raw = String::from_utf8_lossy(&status.stdout).into_owned();
    let records: Vec<&str> = raw.split('\0').filter(|r| !r.is_empty()).collect();
    let mut count = 0;
    let mut i = 0;
    while i < records.len() {
        if records[i].starts_with(' ')
            && records[i]
                .get(3..)
                .is_some_and(|path| nested.iter().any(|n| n == path))
        {
            i += 1;
            continue;
        }
        count += 1;
        let b = records[i].as_bytes();
        // A rename or copy record is followed by its source path.
        if matches!(b.first(), Some(b'R' | b'C')) || matches!(b.get(1), Some(b'R' | b'C')) {
            i += 1;
        }
        i += 1;
    }
    if count > 0 {
        let noun = if count == 1 { "file" } else { "files" };
        return Some(format!("has uncommitted changes ({count} {noun})"));
    }
    if let Some(hidden) = hidden_tracked_change(cwd) {
        return Some(hidden);
    }
    if let Some(repository) = nested_repository(cwd, nested) {
        return Some(repository);
    }
    if keep_when != KeepWhen::AnyLocalFiles {
        return None;
    }
    let ignored = run_ok(
        cwd,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
    )?;
    ignored
        .split('\0')
        .find(|e| !e.is_empty() && !(*e == "node_modules/" || e.ends_with("/node_modules/")))
        .map(|file| format!("has ignored files ({file})"))
}

/// A tracked file marked assume-unchanged or skip-worktree whose content differs from the index:
/// git status hides it, but removal would lose it.
fn hidden_tracked_change(cwd: &Path) -> Option<String> {
    let listing = run_ok(cwd, &["-c", "core.quotePath=false", "ls-files", "-s", "-v"])?;
    let reason = |file: &str| format!("has uncommitted changes hidden from git status ({file})");
    let mut flagged = vec![];
    for line in listing.lines() {
        let Some((head, file)) = line.split_once('\t') else {
            continue;
        };
        let mut parts = head.split(' ');
        let (Some(tag), Some(mode), Some(id)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let hidden = tag == "S" || tag.chars().all(|c| c.is_ascii_lowercase());
        if !hidden || mode == "160000" {
            continue;
        }
        if cwd.join(file).symlink_metadata().is_err() {
            continue;
        }
        flagged.push((id.to_owned(), file.to_owned()));
    }
    if flagged.is_empty() {
        return None;
    }
    let paths: String = flagged.iter().map(|(_, f)| format!("{f}\n")).collect();
    let Ok(out) = git(
        cwd,
        &os_args(&["hash-object", "--stdin-paths"]),
        &[],
        Some(paths.into_bytes()),
        true,
    ) else {
        return Some(reason(&flagged[0].1));
    };
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let hashes: Vec<&str> = text.lines().collect();
    flagged
        .iter()
        .enumerate()
        .find(|(i, (id, _))| hashes.get(*i).is_none_or(|h| h.trim() != id))
        .map(|(_, (_, file))| reason(file))
}

/// A Git repository in an ignored folder, or in an untracked one the rules let go: status does not
/// name it, and its commits may be nowhere else (T3 #25241). Submodules and the checkouts at
/// `nested` are looked at on their own.
fn nested_repository(cwd: &Path, nested: &[String]) -> Option<String> {
    let unknown = || Some("worktree could not be fully inspected".to_owned());
    let Some(index) = run_ok(cwd, &["ls-files", "--stage", "-z"]) else {
        return unknown();
    };
    let mut own: std::collections::HashSet<PathBuf> = nested.iter().map(|n| cwd.join(n)).collect();
    let mut tracked_heads = std::collections::HashSet::new();
    for entry in index.split('\0') {
        let Some((head, path)) = entry.split_once('\t') else {
            continue;
        };
        if head.starts_with("160000 ") {
            own.insert(cwd.join(path));
        } else if path.ends_with("/HEAD") {
            tracked_heads.insert(cwd.join(path));
        }
    }
    let mut stack = vec![cwd.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return unknown();
        };
        let mut names = std::collections::HashSet::new();
        let mut folders = vec![];
        for entry in entries.flatten() {
            names.insert(entry.file_name().to_string_lossy().to_lowercase());
            if entry.file_type().is_ok_and(|t| t.is_dir()) && !own.contains(&entry.path()) {
                folders.push(entry.path());
            }
        }
        // A bare repository the checkout tracks is a test's data.
        let bare = ["head", "objects", "refs"]
            .iter()
            .all(|n| names.contains(*n))
            && !tracked_heads.contains(&dir.join("HEAD"));
        if dir != cwd && (bare || names.contains(".git") && !is_dangling(&dir.join(".git"))) {
            return Some("contains a nested Git repository".into());
        }
        stack.extend(folders);
    }
    None
}

/// Whether `.git` is a file that leads to a folder which is gone, so that nothing is lost with it.
fn is_dangling(git_file: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(git_file) else {
        return false;
    };
    let Some(target) = text.trim_end_matches(['\r', '\n']).strip_prefix("gitdir: ") else {
        return false;
    };
    // Windows signs the user in to the server of a network path it looks at.
    if target.starts_with("//") || target.starts_with(r"\\") {
        return false;
    }
    !git_file.with_file_name("").join(target).exists()
}

/// Whether a merge, rebase, bisect or a paused merge's autostash is under way: even on a branch,
/// such a worktree can hold work only in its state files (T3 #54284).
pub fn operation_in_progress(cwd: &Path) -> bool {
    const STATES: [&str; 5] = [
        "rebase-merge",
        "rebase-apply",
        "MERGE_HEAD",
        "MERGE_AUTOSTASH",
        "BISECT_LOG",
    ];
    let mut args = vec!["rev-parse"];
    for state in STATES {
        args.extend(["--git-path", state]);
    }
    let Some(paths) = run_ok(cwd, &args) else {
        return true;
    };
    let listed: Vec<&str> = paths.lines().collect();
    listed.len() != STATES.len() || listed.iter().any(|p| cwd.join(p).exists())
}

/// Whether `base` has what `head` has: its commits, or the same changes landed by a rebase or
/// cherry-pick, which gives them new ids (T3 #51445). A merge commit never counts as landed.
pub fn is_integrated(cwd: &Path, head: &str, base: &str) -> bool {
    let range = format!("{base}...{head}");
    succeeds(cwd, &["merge-base", "--is-ancestor", head, base])
        || run_ok(cwd, &["rev-list", "--cherry-pick", "--right-only", &range])
            .is_some_and(|left| left.is_empty())
}

/// Whether the only gitlinks of `cwd` with a folder behind them are the checkouts at `nested`.
/// Those are gone when `cwd` is removed, which Git then does only by force; and status does not
/// see the files in any other gitlink's folder.
pub fn nested_gitlinks_only(cwd: &Path, nested: &[String]) -> bool {
    if nested.is_empty() {
        return false;
    }
    let args = os_args(&["ls-files", "--stage", "-z"]);
    let Ok(index) = git(cwd, &args, &[], None, false) else {
        return false;
    };
    let mut found = false;
    for entry in String::from_utf8_lossy(&index.stdout).split('\0') {
        let Some((head, path)) = entry.split_once('\t') else {
            continue;
        };
        if !head.starts_with("160000 ") {
            continue;
        }
        if nested.iter().any(|n| n == path) {
            found = true;
        } else if cwd.join(path).exists() {
            return false;
        }
    }
    found
}

/// The commit a revision names in `cwd`.
pub fn resolve_commit(cwd: &Path, revision: &str) -> Option<String> {
    let probe = format!("{revision}^{{commit}}");
    run_ok(cwd, &["rev-parse", "--verify", "--quiet", &probe]).filter(|s| !s.is_empty())
}

/// The project checkout's own branch ref (`refs/heads/<name>`), for repositories with no remote.
pub fn head_ref(cwd: &Path) -> Option<String> {
    run_ok(cwd, &["symbolic-ref", "--quiet", "HEAD"]).filter(|s| s.starts_with("refs/heads/"))
}

/// Refreshes `refs/remotes/<remote>/<branch>` so merge checks read the current default branch.
pub fn fetch_remote_branch(cwd: &Path, remote: &str, branch: &str) -> bool {
    let spec = format!("+refs/heads/{branch}:refs/remotes/{remote}/{branch}");
    succeeds(cwd, &["fetch", "--quiet", "--no-tags", "--", remote, &spec])
}

/// Removes a worktree for cleanup after its checks passed. `clean` first deletes untracked and
/// ignored files (T3 does this when only tracked edits keep a worktree). The branch is kept.
pub fn remove_for_cleanup(repo: &Path, path: &Path, clean: bool) -> Result<(), String> {
    // Untracked files go with the removal itself, not before it, so a refusal keeps them
    // (T3 #54304). Tracked changes still stop it: checked right before the forced removal.
    if clean {
        let status = git(
            path,
            &os_args(&[
                "status",
                "--porcelain",
                "--untracked-files=no",
                "--ignore-submodules=none",
            ]),
            &[],
            None,
            true,
        )
        .map_err(|e| e.to_string())?;
        if status.code != 0 || !status.stdout.is_empty() {
            return Err("has uncommitted changes".to_owned());
        }
    }
    crate::removal::remove_linked_worktree(repo, path, clean)
}

/// Commits that go with a worktree because no branch, tag or remote has them: made on a detached
/// HEAD. Those of a branch stay with the branch.
pub fn unreachable_commits_reason(cwd: &Path) -> Option<String> {
    if succeeds(cwd, &["symbolic-ref", "-q", "HEAD"]) {
        return None;
    }
    let args = ["rev-list", "--count", "HEAD", "--not", "--branches"];
    let count = run_ok(cwd, &[&args[..], &["--remotes", "--tags"]].concat())
        .and_then(|n| n.trim().parse::<usize>().ok());
    match count {
        Some(0) => None,
        Some(1) => Some("has 1 commit on no branch".into()),
        Some(n) => Some(format!("has {n} commits on no branch")),
        None => Some("worktree could not be fully inspected".into()),
    }
}

/// Deletes a folder that is no worktree whole, or leaves it as it was when a program has
/// something in it open. Links go, not what they lead to.
pub fn remove_folder(path: &Path) -> std::io::Result<()> {
    crate::removal::remove_folder(path)
}

/// The size of everything under `path`, symbolic links counted but not followed.
pub fn folder_size(path: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.path().symlink_metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                total += meta.len();
            }
        }
    }
    total
}

/// Folder names a removed worktree's tools leave behind (T3's `LEFTOVER_WORKTREE_ENTRIES`).
const LEFTOVERS: [&str; 2] = ["node_modules", ".next"];

/// A folder Git no longer owns that holds only build leftovers: a worktree to recreate.
pub fn is_leftover_folder(path: &Path) -> bool {
    if path.join(".git").symlink_metadata().is_ok() {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return false;
    };
    entries.flatten().all(|e| {
        LEFTOVERS.contains(&e.file_name().to_string_lossy().as_ref())
            && e.file_type().is_ok_and(|t| t.is_dir())
    })
}

/// Empties a leftover folder; the folder itself stays, as Windows cannot remove a folder that
/// is still a terminal's or an agent's working directory.
pub fn clear_leftovers(path: &Path) {
    if let Ok(entries) = std::fs::read_dir(path) {
        for e in entries.flatten() {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Why a thread's worktree could not be recreated, in T3's words.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RecreateError {
    #[error("Could not recreate the worktree for branch '{branch}' at {path}.")]
    Failed { branch: String, path: String },
    #[error(
        "Could not recreate branch '{branch}' at {path}: the project workspace has no commit to start it from."
    )]
    NoBase { branch: String, path: String },
}

/// Where the work of a deleted local branch was pushed (T3's `resolvePublishedBranchRef`). The
/// branch's own push remote went with it, so every remote is looked at: the newest commit wins,
/// and of two that went apart the one on the push remote, then the primary one.
fn published_branch(repo: &Path, branch: &str, primary: Option<&str>) -> Option<String> {
    let push_default = run_ok(repo, &["config", "--get", "remote.pushDefault"]);
    let listed = run_ok(repo, &["remote"]).unwrap_or_default();
    let mut remotes: Vec<&str> = listed.lines().collect();
    remotes.sort_by_key(|r| (push_default.as_deref() != Some(*r), primary != Some(*r)));
    let mut found: Option<(String, String)> = None;
    for remote in remotes {
        let name = branch
            .strip_prefix(remote)
            .and_then(|b| b.strip_prefix('/'))
            .filter(|b| !b.is_empty());
        for name in [Some(branch), name].into_iter().flatten() {
            let full = format!("refs/remotes/{remote}/{name}");
            let Some(commit) = resolve_commit(repo, &full) else {
                continue;
            };
            let newer = found.as_ref().is_none_or(|(_, best)| {
                *best != commit && succeeds(repo, &["merge-base", "--is-ancestor", best, &commit])
            });
            if newer {
                found = Some((full, commit));
            }
        }
    }
    found.map(|(full, _)| full)
}

/// Recreates the worktree of `branch` at `path` (T3's `recreateMissingWorktree`): from the local
/// branch, else the pushed remote-tracking branch, else a new branch from the project's current
/// branch, the remote's `HEAD`, or `HEAD`.
pub fn recreate_worktree(repo: &Path, path: &Path, branch: &str) -> Result<(), RecreateError> {
    let failed = || RecreateError::Failed {
        branch: branch.to_owned(),
        path: path.display().to_string(),
    };
    if branch.starts_with('-') {
        return Err(failed());
    }
    let _ = git(repo, &os_args(&["worktree", "prune"]), &[], None, true);
    let add = |extra: &[&str]| {
        let mut args = os_args(&["worktree", "add"]);
        args.extend(os_args(extra));
        args.push(OsString::from("--"));
        args.push(OsString::from(path.as_os_str()));
        args
    };
    let run = |mut args: Vec<OsString>, start: &str| {
        args.push(OsString::from(start));
        match git(repo, &args, &[], None, true) {
            Ok(o) if o.code == 0 => Ok(()),
            _ => Err(failed()),
        }
    };
    if succeeds(
        repo,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    ) {
        return run(add(&[]), branch);
    }
    let remote = crate::vcs::primary_remote(repo).ok().flatten();
    if let Some(pushed) = published_branch(repo, branch, remote.as_deref()) {
        return run(add(&["-b", branch]), &pushed);
    }
    // A project folder on a branch without commits says nothing (T3 #62016).
    let current = crate::vcs::current_branch(repo)
        .ok()
        .flatten()
        .map(|b| format!("refs/heads/{b}"))
        .filter(|full| resolve_commit(repo, full).is_some());
    let start = if let Some(current) = current {
        current
    } else if let Some(sha) = remote
        .as_ref()
        .and_then(|r| resolve_commit(repo, &format!("refs/remotes/{r}/HEAD")))
    {
        // The commit, so the thread's branch does not track the default branch.
        sha
    } else if resolve_commit(repo, "HEAD").is_some() {
        "HEAD".into()
    } else {
        return Err(RecreateError::NoBase {
            branch: branch.to_owned(),
            path: path.display().to_string(),
        });
    };
    run(add(&["-b", branch]), &start)
}
