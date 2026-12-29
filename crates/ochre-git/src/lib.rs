//! Git checkpoints for Ochre: snapshots of a workspace stored at hidden refs, plus diffs and
//! restores, driven entirely by the `git` CLI (ADR-013) with hidden refs (ADR-014).
//!
//! Ported from T3 Code's `apps/server/src/checkpointing/` and the checkpoint services in
//! `apps/server/src/orchestration-v2/`, keeping the same semantics:
//!
//! - A capture never touches the user's index, HEAD, branch or stash. The whole working tree is
//!   staged into a temporary index (`GIT_INDEX_FILE`), materialized with `write-tree` and committed
//!   with `commit-tree`.
//! - Untracked non-ignored files are included; ignored files are left out; `.gitignore` is respected.
//! - A restore makes the working tree match the checkpoint — deleting files the checkpoint does not
//!   have — again without moving HEAD or the user's index.
//! - An empty repository (no `HEAD` commit) is a valid capture target; a non-repository is an error.
//!
//! Refs live under `refs/ochre/checkpoints/<thread>/<turn>`; [checkpoint_ref] builds such names.
//! The same crate also provisions thread worktrees ([worktrees](mod@worktrees)): the temporary
//! `ochre/…` branches, creation, promotion and removal follow T3 Code's
//! `ThreadLaunchService` and `GitVcsDriver` semantics.
//!
//! ```no_run
//! use std::path::Path;
//!
//! use ochre_git::{capture, checkpoint_ref, delete_refs, diff, is_repo, restore};
//!
//! let workspace = Path::new("repo");
//! let checkpoint = capture(workspace, &checkpoint_ref("thread-1", "turn-0")).expect("capture");
//! for change in diff(workspace, &checkpoint, None).expect("diff") {
//!     println!("{} {:?} +{} -{}", change.path, change.status, change.additions, change.deletions);
//! }
//! restore(workspace, &checkpoint).expect("restore");
//! delete_refs(workspace, "refs/ochre/checkpoints/thread-1/").expect("delete");
//! ```

mod capture;
pub mod cleanup;
mod commit;
mod diff;
mod error;
mod facts;
mod kept_index;
mod process;
mod projects;
mod refs;
mod removal;
mod restore;
mod review;
pub mod stamp;
pub mod vcs;
mod worktrees;

pub use capture::{Checkpoint, capture, capture_unless};
pub use diff::{FileDiff, FileStatus, diff, diff_with};
pub use error::{CheckpointError, WorktreeError};
#[cfg(windows)]
pub use process::share_console;
pub use projects::{clone_into, clone_repo, init_repo, repo_name_from_url};
pub use refs::{delete_refs, has_local_commit, head_commit, is_repo, no_work_tree, work_tree_root};
pub use restore::restore;
pub use review::{
    REVIEW_COMMIT_LIMIT, ReviewCommit, ReviewCommits, ReviewDiff, ReviewSource, review_commits,
    review_diff,
};
pub use vcs::{
    CascadeError, CascadeLayer, ChangedFile, CommitEvent, CommitOutcome, LocalStatus, PullOutcome,
    PushOutcome, VcsError,
};
pub use worktrees::{
    BranchNamingMode, GitRef, SelectionTarget, SubmoduleMode, SubmoduleOutcome, Worktree,
    WorktreeInfo, add_worktree_at, build_temporary_branch_name, check_base, checked_out_branch,
    create_ref, create_worktree, create_worktree_with_prefix, default_base, delete_local_branch,
    fetch_worktree_base, flatten_temporary_branch_name, format_generated_branch_name,
    generated_branch_name, init_submodules, init_submodules_with, is_linked_worktree_of,
    is_temporary_branch, list_refs, list_worktrees, local_branch_names, prune_worktrees,
    ref_has_commit, remove_worktree, rename_branch, rename_branch_from, rename_branch_in,
    same_folder, sanitize_branch_fragment, sanitize_new_ref_name, selection_target, start_point,
    switch_ref, worktree_path,
};

/// The hidden ref for one checkpoint: `refs/ochre/checkpoints/<thread>/<turn>`.
///
/// `thread` and `turn` are the caller's identifiers; [capture](fn.capture) rejects names Git could
/// not store.
pub fn checkpoint_ref(thread: &str, turn: &str) -> String {
    format!("refs/ochre/checkpoints/{thread}/{turn}")
}

pub use ochre_wire::search_fold::fold_latin_diacritics;
