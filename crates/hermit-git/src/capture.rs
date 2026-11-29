//! Capturing a workspace into a hidden checkpoint ref.
//!
//! The capture never touches the user's index, HEAD, branch or stash: the whole working tree is
//! staged into a temporary index (`GIT_INDEX_FILE`), materialized with `write-tree` and committed
//! with `commit-tree`, so the user's Git state is only ever read.

use std::ffi::OsString;
use std::path::Path;

use crate::error::CheckpointError;
use crate::process::{
    RepoInfo, TempIndex, durable_write_args, git, identity_env, index_config_args, os_args,
    workspace_is_ignored,
};

/// A snapshot of a workspace, stored as a commit under a hidden ref.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Checkpoint {
    /// The full hidden ref, e.g. `refs/hermit/checkpoints/<thread>/<turn>`.
    pub ref_name: String,
    /// The commit the ref points at.
    pub commit: String,
    /// The tree the commit captured.
    pub tree: String,
}

/// Uncommitted embedded repositories are scanned only after staging fails; one per workspace is
/// already exotic, so a longer list must mean something else went wrong.
const RECOVERY_MAX_CANDIDATES: usize = 100;

/// Snapshots the full working tree under `workspace` — tracked, staged and untracked non-ignored
/// files, `.gitignore` respected — and stores the commit at the hidden ref `ref_name`, e.g.
/// `refs/hermit/checkpoints/<thread>/<turn>`. The user's index, HEAD, branch and stash are untouched.
pub fn capture(workspace: &Path, ref_name: &str) -> Result<Checkpoint, CheckpointError> {
    crate::refs::validate_ref_name(ref_name)?;
    let info = RepoInfo::resolve(workspace)?;
    ensure_cone_sparse(&info)?;
    let workspace_ignored = workspace_is_ignored(workspace, &info)?;

    let index =
        TempIndex::create(&info.common_dir).map_err(|source| CheckpointError::GitSpawn {
            operation: "create scratch index".to_owned(),
            source,
        })?;
    let index_env = index.env();
    let index_args = index_config_args();

    // A rebuilt index holds HEAD exactly, so `add -A` then decides file by file as it would there.
    if let Some(head) = &info.head {
        let mut read_tree = index_args.clone();
        if info.sparse_checkout {
            read_tree.extend(os_args(&["-c", "index.sparse=true"]));
            read_tree.extend(os_args(&["read-tree", "--reset"]));
        } else {
            read_tree.extend(os_args(&["read-tree"]));
        }
        read_tree.push(OsString::from(head));
        git(workspace, &read_tree, &index_env, None, false)?;
    }

    stage_working_tree(workspace, &index_env, &index_args, workspace_ignored)?;

    let mut write_tree = index_args.clone();
    write_tree.push(OsString::from("write-tree"));
    let tree = git(workspace, &write_tree, &index_env, None, false)?.text();
    if tree.is_empty() {
        return Err(CheckpointError::UnexpectedGitOutput {
            operation: "git write-tree".to_owned(),
            detail: "empty tree oid".to_owned(),
        });
    }

    // HEAD is the first parent so HEAD's movement between checkpoints stays visible in history.
    let mut commit_tree = durable_write_args();
    commit_tree.push(OsString::from("commit-tree"));
    commit_tree.push(OsString::from(&tree));
    if let Some(head) = &info.head {
        commit_tree.push(OsString::from("-p"));
        commit_tree.push(OsString::from(head));
    }
    commit_tree.push(OsString::from("-m"));
    commit_tree.push(OsString::from(format!("hermit checkpoint ref={ref_name}")));
    let commit = git(workspace, &commit_tree, &identity_env(), None, false)?.text();
    if commit.is_empty() {
        return Err(CheckpointError::UnexpectedGitOutput {
            operation: "git commit-tree".to_owned(),
            detail: "empty commit oid".to_owned(),
        });
    }

    let mut update_ref = durable_write_args();
    update_ref.push(OsString::from("update-ref"));
    update_ref.push(OsString::from(ref_name));
    update_ref.push(OsString::from(&commit));
    git(workspace, &update_ref, &[], None, false)?;

    Ok(Checkpoint {
        ref_name: ref_name.to_owned(),
        commit,
        tree,
    })
}

/// Stages the workspace's working tree into the scratch index, including untracked non-ignored
/// files. An ignored workspace is staged with `-u` (`add -A` rejects ignored directories even when
/// they contain tracked files), and must not come out empty.
pub fn stage_working_tree(
    workspace: &Path,
    index_env: &[(&'static str, OsString)],
    index_args: &[OsString],
    workspace_ignored: bool,
) -> Result<(), CheckpointError> {
    let mode = if workspace_ignored { "-u" } else { "-A" };
    let mut add = index_args.to_vec();
    add.push(OsString::from("add"));
    add.push(OsString::from(mode));
    add.extend(os_args(&["--", "."]));

    let staged = git(workspace, &add, index_env, None, false);
    if staged.is_ok() {
        if workspace_ignored {
            ensure_tracked_entries(workspace, index_env, index_args)?;
        }
        return Ok(());
    }

    // Git cannot stage uncommitted embedded repositories; find them and leave them out.
    let excludes = recover_nested_repositories(workspace, index_env, index_args)?;
    if excludes.is_empty() {
        return staged.map(|_| ());
    }
    let mut retry = index_args.to_vec();
    retry.push(OsString::from("add"));
    // With --ignore-errors, exit 1 only reports the files it skipped.
    retry.push(OsString::from("--ignore-errors"));
    retry.push(OsString::from(mode));
    retry.extend(os_args(&["--", "."]));
    for exclude in excludes {
        retry.push(OsString::from(exclude));
    }
    git(workspace, &retry, index_env, None, false).map(|_| ())
}

fn ensure_tracked_entries(
    workspace: &Path,
    index_env: &[(&'static str, OsString)],
    index_args: &[OsString],
) -> Result<(), CheckpointError> {
    let mut list = index_args.to_vec();
    list.extend(os_args(&["ls-files", "--cached", "-z", "--", "."]));
    let out = git(workspace, &list, index_env, None, false)?;
    let any = String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .any(|entry| !entry.is_empty());
    if any {
        Ok(())
    } else {
        Err(CheckpointError::IgnoredWorkspace)
    }
}

fn recover_nested_repositories(
    workspace: &Path,
    index_env: &[(&'static str, OsString)],
    index_args: &[OsString],
) -> Result<Vec<String>, CheckpointError> {
    let mut list = index_args.to_vec();
    list.extend(os_args(&[
        "ls-files",
        "--others",
        "--exclude-standard",
        "-z",
        "--",
        ".",
    ]));
    let out = git(workspace, &list, index_env, None, false)?;
    let entries: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|entry| !entry.is_empty())
        .map(|entry| entry.to_owned())
        .collect();

    let mut excludes = Vec::new();
    for entry in entries
        .into_iter()
        .filter(|entry| entry.ends_with('/'))
        .take(RECOVERY_MAX_CANDIDATES)
    {
        let nested = workspace.join(&entry);
        if nested.join(".git").exists() && !has_head(&nested) {
            excludes.push(format!(":(exclude,literal){entry}"));
        }
    }
    Ok(excludes)
}

fn has_head(dir: &Path) -> bool {
    git(
        dir,
        &os_args(&["rev-parse", "--verify", "-q", "HEAD"]),
        &[],
        None,
        true,
    )
    .map(|out| out.code == 0)
    .unwrap_or(false)
}

/// Rebuilding a scratch index for a non-cone sparse checkout loses the exclusions and would publish
/// false deletions, so captures refuse it the way the original does.
pub fn ensure_cone_sparse(info: &RepoInfo) -> Result<(), CheckpointError> {
    if info.sparse_checkout && !info.sparse_cone {
        Err(CheckpointError::UnsupportedSparseCheckout)
    } else {
        Ok(())
    }
}
