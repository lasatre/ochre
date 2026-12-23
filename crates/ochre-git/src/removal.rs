//! Removing a linked worktree whole or not at all (T3's `worktreeRemoval.ts` and
//! `worktreeContentsWorker.ts`).
//!
//! `git worktree remove` forgets the worktree even when it could delete only some of its files,
//! as with one a program holds open on Windows; and Git for Windows before 2.54 walks through
//! junctions and deletes what they lead to. So the checks Git makes are made here, the folder is
//! moved aside (which either works or is undone), and Git only drops its record of it. Never call
//! `git worktree remove` on a folder that still exists.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::process::{git, os_args};
use crate::vcs::uuid_like;

/// Another program often holds the folder only for a moment: a virus scan, a `git status`.
const MOVE_TRIES: u32 = 5;
const DELETE_TRIES: u32 = 4;
const RETRY_AFTER: Duration = Duration::from_millis(150);

/// A real path without Windows' `\\?\` prefix, which Git does not take.
fn real(path: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(path).ok()?;
    let text = real.to_string_lossy();
    Some(match text.strip_prefix(r"\\?\") {
        Some(plain) if !plain.starts_with("UNC\\") => PathBuf::from(plain),
        _ => real,
    })
}

fn same_folder(a: &Path, b: &Path) -> bool {
    real(a).is_some_and(|a| real(b) == Some(a))
}

fn ask(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let out = git(cwd, &os_args(args), &[], None, true).map_err(|e| e.to_string())?;
    if out.code == 0 {
        Ok(out.text())
    } else {
        Err(out.stderr_text())
    }
}

/// Removes the worktree of `repo` at `path` with everything in it. Without `force` a worktree
/// with changes, untracked files or submodules is refused. The error is worded as Git words it;
/// unless it says otherwise, the folder and Git's record of it are as they were.
pub(crate) fn remove_linked_worktree(repo: &Path, path: &Path, force: bool) -> Result<(), String> {
    let worktree = real(path).unwrap_or_else(|| path.to_path_buf());
    let mut remove = os_args(&["worktree", "remove"]);
    if force {
        remove.push(OsString::from("--force"));
    }
    remove.push(OsString::from("--"));
    remove.push(OsString::from(worktree.as_os_str()));
    if worktree.symlink_metadata().is_err() {
        return forget(repo, &remove);
    }
    let git_file = worktree.join(".git");
    let not_a_worktree = || format!("fatal: '{}' is not a working tree", worktree.display());
    if !git_file.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(not_a_worktree());
    }

    // The worktree's own record in `<repository>/.git/worktrees`, which has to point back.
    let common_args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    let admin = ask(&worktree, &["rev-parse", "--absolute-git-dir"])
        .map(PathBuf::from)
        .map_err(|_| not_a_worktree())?;
    let common = PathBuf::from(ask(&worktree, &common_args)?);
    let points_back = std::fs::read_to_string(admin.join("gitdir")).is_ok_and(|back| {
        let back = admin.join(back.trim());
        back.file_name().is_some_and(|n| n == ".git")
            && back.parent().is_some_and(|p| same_folder(p, &worktree))
    });
    if !points_back
        || !admin
            .parent()
            .is_some_and(|p| same_folder(p, &common.join("worktrees")))
        || !same_folder(Path::new(&ask(repo, &common_args)?), &common)
    {
        return Err(not_a_worktree());
    }
    let lock = admin.join("locked");
    match lock.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        _ => {
            let reason = std::fs::read_to_string(lock).unwrap_or_default();
            let reason = match reason.trim() {
                "" => ";".to_owned(),
                reason => format!(", lock reason: {reason}"),
            };
            return Err(format!(
                "fatal: cannot remove a locked working tree{reason}\nuse 'remove -f -f' to override or unlock first"
            ));
        }
    }
    if !force {
        refuse_local_work(&worktree, &admin)?;
    }

    let aside = move_aside(&worktree)
        .map_err(|e| format!("fatal: failed to delete '{}': {e}", worktree.display()))?;
    let deleted = delete(&aside);
    // The caller's folder may have been inside the worktree; the repository's own survives.
    forget(&common, &remove)?;
    deleted.map_err(|e| {
        format!(
            "The worktree is removed, but some of its files are left in '{}': {e}",
            aside.display()
        )
    })
}

/// Git drops its record of a worktree whose folder is gone.
fn forget(cwd: &Path, remove: &[OsString]) -> Result<(), String> {
    let out = git(cwd, remove, &[], None, true).map_err(|e| e.to_string())?;
    if out.code == 0 {
        Ok(())
    } else {
        Err(out.stderr_text())
    }
}

/// Git's refusals without `--force`, whatever `status.showUntrackedFiles` says.
fn refuse_local_work(worktree: &Path, admin: &Path) -> Result<(), String> {
    let submodules =
        || Err("fatal: working trees containing submodules cannot be moved or removed".to_owned());
    if admin.join("modules").symlink_metadata().is_ok() {
        return submodules();
    }
    let index = git(
        worktree,
        &os_args(&["ls-files", "--stage", "-z"]),
        &[],
        None,
        false,
    )
    .map_err(|e| e.to_string())?;
    for entry in index.stdout.split(|b| *b == 0) {
        let entry = String::from_utf8_lossy(entry);
        if let Some((head, name)) = entry.split_once('\t')
            && head.starts_with("160000 ")
            && worktree.join(name).join(".git").symlink_metadata().is_ok()
        {
            return submodules();
        }
    }
    let status = ask(
        worktree,
        &[
            "status",
            "--porcelain",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ],
    )?;
    if status.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "fatal: '{}' contains modified or untracked files, use --force to delete it",
            worktree.display()
        ))
    }
}

/// Moves `folder` to a new name beside it, on the same drive, or leaves it as it was.
fn move_aside(folder: &Path) -> io::Result<PathBuf> {
    // Without a separator at the end: the new name would be inside the folder, and a link would
    // be taken for what it leads to.
    let folder: &Path = &folder.components().collect::<PathBuf>();
    let mut aside = folder.as_os_str().to_owned();
    aside.push(format!(".removing-{}-{}", std::process::id(), uuid_like()));
    let aside = PathBuf::from(aside);
    for attempt in 1.. {
        match std::fs::rename(folder, &aside) {
            Ok(()) => return Ok(aside),
            Err(_) if attempt < MOVE_TRIES => std::thread::sleep(RETRY_AFTER),
            Err(_) => break,
        }
    }
    // Windows does not rename a folder while anything in it is open, a file watcher included.
    // Its files can still be moved one by one, unless one of them is what is held.
    let Err(cause) = move_tree(folder, &aside) else {
        return Ok(aside);
    };
    match move_tree(&aside, folder) {
        Ok(()) => Err(cause),
        // Not even the folder to move to could be made.
        Err(_) if aside.symlink_metadata().is_err() => Err(cause),
        Err(e) => Err(io::Error::other(format!(
            "{cause}. The files already moved to '{}' could not be put back: {e}",
            aside.display()
        ))),
    }
}

/// Moves what is in `from` to `to`, removing each folder it empties. Links move as links.
fn move_tree(from: &Path, to: &Path) -> io::Result<()> {
    // Moving back, a folder that never went is still there.
    match std::fs::create_dir(to) {
        Ok(()) => std::fs::set_permissions(to, std::fs::metadata(from)?.permissions())?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let mut entries = std::fs::read_dir(from)?.collect::<io::Result<Vec<_>>>()?;
    // `.git` last, so a worktree whose move was cut short is still one.
    entries.sort_by_key(|e| e.file_name() == ".git");
    for entry in entries {
        let target = to.join(entry.file_name());
        // A junction is a link here, not a folder.
        if entry.file_type()?.is_dir() {
            move_tree(&entry.path(), &target)?;
        } else {
            std::fs::rename(entry.path(), target)?;
        }
    }
    std::fs::remove_dir(from)
}

/// Deletes `folder` with everything in it, or leaves it as it was.
pub(crate) fn remove_folder(folder: &Path) -> io::Result<()> {
    delete(&move_aside(folder)?)
}

/// Deletes a folder without following links out of it.
fn delete(folder: &Path) -> io::Result<()> {
    for attempt in 1.. {
        match std::fs::remove_dir_all(folder) {
            Ok(()) => break,
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) if attempt == DELETE_TRIES => return Err(e),
            Err(_) => std::thread::sleep(RETRY_AFTER),
        }
    }
    Ok(())
}
