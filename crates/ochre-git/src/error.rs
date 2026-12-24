//! Errors for the checkpoint and worktree operations.

use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum CheckpointError {
    #[error("'{0}' is not inside a Git repository working tree")]
    NotARepository(PathBuf),

    /// A repository whose own configuration keeps Git from working in the folder.
    #[error(
        "Git cannot use the repository in '{0}'. Check its Git configuration, such as a core.worktree that points outside the folder."
    )]
    UnusableRepository(PathBuf),

    #[error("checkpoint ref '{ref_name}' does not resolve to a commit")]
    RefMissing { ref_name: String },

    #[error("invalid checkpoint ref name '{name}': {reason}")]
    InvalidRefName { name: String, reason: String },

    #[error("invalid checkpoint: {0}")]
    InvalidCheckpoint(String),

    #[error("checkpoint tree {oid} no longer exists in the repository")]
    TreeMissing { oid: String },

    #[error("git {operation} failed with exit code {code}: {stderr}")]
    Git {
        operation: String,
        code: i32,
        stderr: String,
    },

    #[error("could not run git for {operation}: {source}")]
    GitSpawn {
        operation: String,
        #[source]
        source: std::io::Error,
    },

    #[error("git {operation} produced unexpected output: {detail}")]
    UnexpectedGitOutput { operation: String, detail: String },

    #[error("the workspace directory is ignored by its Git repository")]
    IgnoredWorkspace,

    #[error("a non-cone sparse checkout is not supported for checkpoints")]
    UnsupportedSparseCheckout,

    #[error("restore could not clean '{0}': untracked files remain")]
    RestoreIncomplete(PathBuf),

    #[error("{operation}: {source}")]
    Io {
        operation: String,
        #[source]
        source: std::io::Error,
    },
    /// Making a project folder (new repository or clone) failed.
    #[error("{0}")]
    Project(String),
}

/// Errors for the thread-worktree operations, ported from T3 Code's
/// `ThreadLaunchService` launch errors and `GitVcsDriver`'s worktree commands.
#[derive(Debug, thiserror::Error)]
pub enum WorktreeError {
    /// The underlying repository read or git command failed: not a repository, git exited
    /// non-zero, git could not run, or an unexpected output shape.
    #[error(transparent)]
    Git(#[from] CheckpointError),

    #[error("base ref '{base_ref}' does not resolve to a commit in the repository at {}", repo.display())]
    BaseRefDoesNotResolve { base_ref: String, repo: PathBuf },

    #[error("branch '{branch}' already exists in the repository at {}", repo.display())]
    BranchExists { branch: String, repo: PathBuf },

    #[error(
        "branch '{branch}' cannot be created: branch '{conflicting_branch}' already exists, and Git cannot create a ref that is the parent or child of an existing ref"
    )]
    BranchRefConflict {
        branch: String,
        conflicting_branch: String,
    },

    #[error("invalid ref name '{name}': {reason}")]
    InvalidRef { name: String, reason: String },

    #[error("the repository at {} has no commits to start a worktree from", repo.display())]
    NoCommits { repo: PathBuf },

    #[error("cannot create a worktree from {}: it is not tracked by the Git repository containing it", cwd.display())]
    UntrackedSubfolder { cwd: PathBuf },

    #[error("the worktree location '{}' must be an absolute folder on this machine, not a filesystem root", dir.display())]
    InvalidWorktreesDir { dir: PathBuf },

    #[error("the worktree at '{}' contains modified or untracked files; pass force to delete it", path.display())]
    WorktreeDirty { path: PathBuf },

    #[error("could not find an available branch name for '{requested}' after trying 100 suffixes")]
    BranchNameUnavailable { requested: String },

    #[error("branch '{branch}' is no longer checked out at {}", path.display())]
    NotCheckedOut { branch: String, path: PathBuf },

    #[error("the worktree at '{}' has no branch to rename (detached HEAD)", path.display())]
    DetachedHead { path: PathBuf },
}
