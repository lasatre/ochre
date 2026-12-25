//! Restoring a workspace to a checkpoint, without moving HEAD or touching the user's index.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::capture::Checkpoint;
use crate::error::CheckpointError;
use crate::process::{RepoInfo, config_bool, git, os_args};
use crate::refs::resolve_commit;

/// Deleting an untracked `.gitignore` exposes the files it hid, so the untracked sweep repeats
/// until nothing is left, the way the original's repeated `git clean` did. More passes than that
/// mean the sweep is stuck.
const SWEEP_PASSES: usize = 4;

/// Makes the working tree match `checkpoint`, deleting files the checkpoint doesn't have. HEAD and
/// the user's index stay where they are.
///
/// The worktree is restored from the checkpoint first (`git restore --worktree`), which also
/// deletes tracked files the checkpoint doesn't have and puts the checkpoint's ignore rules back on
/// disk. What remains — untracked non-ignored files the checkpoint doesn't have — is deleted
/// explicitly: `git clean` would treat checkpoint files the user's index doesn't track as removable,
/// and staging them to protect them would touch the user's index. Ignored files are left alone, as
/// a capture left them out.
///
/// It stays inside the workspace. Git for Windows walks through a junction as if it were a
/// folder, and would write and delete files wherever it leads. A junction made since the
/// checkpoint is removed first (the link, never what it leads to); an older one is left alone
/// with all that is behind it.
pub fn restore(workspace: &Path, checkpoint: &Checkpoint) -> Result<(), CheckpointError> {
    let info = RepoInfo::resolve(workspace)?;
    let commit = resolve_commit(workspace, &checkpoint.ref_name)?;

    let checkpoint_paths = list_checkpoint_paths(workspace, &commit)?;
    let prefix = info.prefix.as_str();

    // Restoring away the last tracked file can remove the workspace directory.
    recreate_workspace(workspace)?;

    let kept_links = settle_links(workspace, &commit, &checkpoint_paths, prefix)?;
    if !checkpoint_paths.is_empty() {
        let mut restore_args = os_args(&["restore", "--source", &commit, "--worktree"]);
        // Outside a sparse checkout every skip-worktree bit was set by hand and the capture
        // recorded the file anyway, so they are overridden; sparse exclusions stay excluded.
        if !info.sparse_checkout {
            restore_args.push(OsString::from("--ignore-skip-worktree-bits"));
        }
        restore_args.extend(os_args(&["--", "."]));
        restore_args.extend(
            kept_links
                .iter()
                .map(|l| OsString::from(format!(":(top,exclude,literal){l}"))),
        );
        git(workspace, &restore_args, &[], None, false)?;
        rewrite_case_renames(workspace, &commit, &checkpoint_paths, prefix, &info)?;
    }

    let untracked = || -> Result<Vec<(String, OsString)>, CheckpointError> {
        let mut found = list_untracked(workspace, &checkpoint_paths, prefix)?;
        found.retain(|(path, _)| !kept_links.iter().any(|link| is_under(path, link)));
        Ok(found)
    };
    let mut sweep = untracked()?;
    let mut pass = 0;
    while !sweep.is_empty() && pass < SWEEP_PASSES {
        for (repo_relative, name) in &sweep {
            delete_entry(workspace, prefix, repo_relative, name)?;
        }
        sweep = untracked()?;
        pass += 1;
    }
    if !sweep.is_empty() {
        return Err(CheckpointError::RestoreIncomplete(workspace.to_path_buf()));
    }
    remove_empty_dirs(workspace)?;
    // The files here are back already, which a submodule that fails must not hide.
    for submodule in crate::refs::submodules(workspace).unwrap_or_default() {
        if resolve_commit(&submodule, &checkpoint.ref_name).is_ok() {
            let _ = restore(&submodule, checkpoint);
        }
    }
    Ok(())
}

fn is_under(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// The junctions on the way to any file the restore could write or delete: those made since the
/// checkpoint are removed, the others returned, repository-relative. A link was made since when
/// the checkpoint has nothing behind it, or when it is younger than the checkpoint.
#[cfg(windows)]
fn settle_links(
    workspace: &Path,
    commit: &str,
    checkpoint_paths: &HashSet<String>,
    prefix: &str,
) -> Result<Vec<String>, CheckpointError> {
    let listed = git(
        workspace,
        &os_args(&[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "--full-name",
            "-z",
            "--",
            ".",
        ]),
        &[],
        None,
        false,
    )?;
    let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
    let mut links: std::collections::BTreeMap<String, std::fs::Metadata> = Default::default();
    let mut seen: HashSet<&str> = HashSet::new();
    let paths = checkpoint_paths
        .iter()
        .map(String::as_str)
        .chain(listed.split('\0'))
        .filter(|path| path.starts_with(prefix));
    for path in paths {
        for (at, _) in path
            .match_indices('/')
            .filter(|(at, _)| *at >= prefix.len())
        {
            let folder = &path[..at];
            if !seen.insert(folder) {
                if links.contains_key(folder) {
                    break;
                }
                continue;
            }
            if let Ok(meta) = workspace_path(workspace, prefix, folder).symlink_metadata()
                && meta.is_symlink()
            {
                // Nothing behind a link is the workspace's.
                links.insert(folder.to_owned(), meta);
                break;
            }
        }
    }
    if links.is_empty() {
        return Ok(Vec::new());
    }
    let taken = git(
        workspace,
        &os_args(&["show", "-s", "--format=%ct", commit]),
        &[],
        None,
        false,
    )?
    .text()
    .parse::<u64>()
    .unwrap_or(u64::MAX);
    let mut kept = Vec::new();
    for (link, meta) in links {
        let made = meta
            .created()
            .ok()
            .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        let known = checkpoint_paths.iter().any(|path| is_under(path, &link));
        if known && made <= taken {
            kept.push(link);
            continue;
        }
        // `remove_dir` takes a junction away without touching its target.
        std::fs::remove_dir(workspace_path(workspace, prefix, &link)).map_err(|source| {
            CheckpointError::Io {
                operation: format!("remove the link {link}"),
                source,
            }
        })?;
    }
    Ok(kept)
}

/// Elsewhere Git itself stops at links.
#[cfg(not(windows))]
fn settle_links(
    _workspace: &Path,
    _commit: &str,
    _checkpoint_paths: &HashSet<String>,
    _prefix: &str,
) -> Result<Vec<String>, CheckpointError> {
    Ok(Vec::new())
}

/// The checkpoint's files, repository-relative.
fn list_checkpoint_paths(
    workspace: &Path,
    commit: &str,
) -> Result<HashSet<String>, CheckpointError> {
    let tracked = git(
        workspace,
        &os_args(&["ls-tree", "-r", "-z", "--name-only", "--full-name", commit]),
        &[],
        None,
        false,
    )?;
    Ok(String::from_utf8_lossy(&tracked.stdout)
        .split('\0')
        .filter(|entry| !entry.is_empty())
        .map(|entry| entry.to_owned())
        .collect())
}

/// `git restore` writes the checkpoint's files and then deletes the tracked ones it doesn't have.
/// Where names fold, a file renamed only in case is both: the one just written is deleted (T3
/// #50743). This writes back the ones that went missing. Overlay mode deletes nothing, which
/// matters because the user's index still tracks the new name.
fn rewrite_case_renames(
    workspace: &Path,
    commit: &str,
    checkpoint_paths: &HashSet<String>,
    prefix: &str,
    info: &RepoInfo,
) -> Result<(), CheckpointError> {
    let tracked = git(
        workspace,
        &os_args(&["ls-files", "--cached", "--full-name", "-z", "--", "."]),
        &[],
        None,
        false,
    )?;
    let renamed: HashSet<String> = String::from_utf8_lossy(&tracked.stdout)
        .split('\0')
        .filter(|entry| !entry.is_empty() && !checkpoint_paths.contains(*entry))
        .map(str::to_lowercase)
        .collect();
    if renamed.is_empty() {
        return Ok(());
    }
    let missing: Vec<u8> = checkpoint_paths
        .iter()
        .filter(|path| renamed.contains(&path.to_lowercase()))
        .filter(|path| {
            workspace_path(workspace, prefix, path)
                .symlink_metadata()
                .is_err()
        })
        .flat_map(|path| format!(":(top,literal){path}\0").into_bytes())
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let mut args = os_args(&["restore", "--overlay", "--source", commit, "--worktree"]);
    if !info.sparse_checkout {
        args.push(OsString::from("--ignore-skip-worktree-bits"));
    }
    args.extend(os_args(&["--pathspec-from-file=-", "--pathspec-file-nul"]));
    git(workspace, &args, &[], Some(missing), false).map(|_| ())
}

/// Untracked non-ignored files of the workspace, repository-relative, minus the checkpoint's own: each to
/// compare and as it is on disk.
fn list_untracked(
    workspace: &Path,
    checkpoint_paths: &HashSet<String>,
    prefix: &str,
) -> Result<Vec<(String, OsString)>, CheckpointError> {
    let listed = git(
        workspace,
        &os_args(&[
            "ls-files",
            "--others",
            "--exclude-standard",
            "--full-name",
            "-z",
            "--",
            ".",
        ]),
        &[],
        None,
        false,
    )?;
    // Where names fold, a checkpoint file under a differently cased name is that file.
    let folded: HashSet<String> = if cfg!(windows) || config_bool(workspace, "core.ignorecase") {
        checkpoint_paths.iter().map(|p| p.to_lowercase()).collect()
    } else {
        HashSet::new()
    };
    Ok(listed
        .stdout
        .split(|b| *b == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            (
                String::from_utf8_lossy(entry).into_owned(),
                file_name(entry),
            )
        })
        .filter(|(entry, _)| entry.starts_with(prefix))
        .filter(|(entry, _)| !checkpoint_paths.contains(entry))
        .filter(|(entry, _)| !folded.contains(&entry.to_lowercase()))
        .collect())
}

/// A name as Git gives it. On Unix it may hold any bytes.
fn file_name(bytes: &[u8]) -> OsString {
    #[cfg(unix)]
    {
        std::os::unix::ffi::OsStringExt::from_vec(bytes.to_vec())
    }
    #[cfg(not(unix))]
    {
        String::from_utf8_lossy(bytes).into_owned().into()
    }
}

fn delete_entry(
    workspace: &Path,
    prefix: &str,
    repo_relative: &str,
    name: &std::ffi::OsStr,
) -> Result<(), CheckpointError> {
    // Entries ending in '/' are embedded repositories; `git clean` refuses them the same way, and
    // the empty-directory sweep cannot reach a non-empty one.
    if repo_relative.ends_with('/') {
        return Ok(());
    }
    let relative = Path::new(name);
    let path = workspace.join(relative.strip_prefix(prefix).unwrap_or(relative));
    std::fs::remove_file(&path).map_err(|source| CheckpointError::Io {
        operation: format!("remove {repo_relative}"),
        source,
    })
}

/// Repository-relative to workspace-relative.
fn workspace_path(workspace: &Path, prefix: &str, repo_relative: &str) -> PathBuf {
    let relative = repo_relative.strip_prefix(prefix).unwrap_or(repo_relative);
    workspace.join(relative)
}

/// Checkpoints have no empty directories, so like `git clean -fd` the restore removes them, deepest
/// first. Anything left inside makes the removal fail and the directory stay.
fn remove_empty_dirs(workspace: &Path) -> Result<(), CheckpointError> {
    let mut dirs = Vec::new();
    collect_dirs(workspace, &mut dirs);
    for dir in dirs {
        // Removal failures are the normal way "not empty" shows up here.
        let _ = std::fs::remove_dir(dir);
    }
    Ok(())
}

fn collect_dirs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        // Never descend into the repository's own .git or a nested one.
        if entry.file_name() == ".git" || entry.path().join(".git").exists() {
            continue;
        }
        let path = entry.path();
        collect_dirs(&path, out);
        out.push(path);
    }
}

fn recreate_workspace(workspace: &Path) -> Result<(), CheckpointError> {
    std::fs::create_dir_all(workspace).map_err(|source| CheckpointError::Io {
        operation: "recreate the checkpoint workspace".to_owned(),
        source,
    })
}
