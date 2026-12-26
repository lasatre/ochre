//! Git-shaped data the settings carry: pure, so every client reads it.

/// What local files keep a worktree from automatic cleanup (T3's `worktreeKeepWhen`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeepWhen {
    /// Edits, untracked files and ignored files (except `node_modules`).
    AnyLocalFiles,
    /// Edits and untracked files; ignored files such as `.env` are deleted.
    #[default]
    UncommittedChanges,
    /// Edits to tracked files only; untracked and ignored files are deleted.
    TrackedChanges,
}

/// T3's `branchNamingMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BranchNamingMode {
    /// The app adds the configured prefix to a short generated fragment.
    #[default]
    Static,
    /// The model picks a prefix such as `feat/` or `fix/`.
    Semantic,
    /// The model follows the user's instructions and its answer is the whole name.
    Custom,
}

impl BranchNamingMode {
    pub const ALL: [Self; 3] = [Self::Static, Self::Semantic, Self::Custom];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Static => "static",
            Self::Semantic => "semantic",
            Self::Custom => "custom",
        }
    }
}

use crate::FileDiff;
use ochre_core::{ProjectId, ThreadId, TurnId};
use serde::{Deserialize, Serialize};

/// `git_refs`: the branches of a project's folder, a thread's worktree or a draft's worktree.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RefsParams {
    pub project_id: ProjectId,
    #[serde(default)]
    pub thread_id: Option<ThreadId>,
    #[serde(default)]
    pub draft_worktree: Option<String>,
    /// One of the repositories there, by the folder an earlier answer lists. Without it: the
    /// folder's own, else the only one, else (for a list) the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refs {
    pub refs: Vec<GitRef>,
    /// The checkout they were read in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    /// Every repository there that can be named instead, the folder's own first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repositories: Vec<crate::multi_repo::ThreadFolder>,
    /// The folder is no repository itself.
    #[serde(default)]
    pub plain_folder: bool,
    /// The project holds repositories the thread's worktree has none of.
    #[serde(default)]
    pub more: bool,
}

/// `git_ref_switch`: checks `name` out (or creates it) the way the branch picker does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitchParams {
    #[serde(flatten)]
    pub scope: RefsParams,
    pub name: String,
    #[serde(default)]
    pub create: bool,
}

/// `thread_diff_in` and `thread_diff_all`: what a thread changed, in one of its repositories or
/// (`repository` absent for `_all`) in all of them; `turn_id` limits it to one turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffParams {
    pub thread_id: ThreadId,
    #[serde(default)]
    pub turn_id: Option<TurnId>,
    #[serde(default)]
    pub ignore_whitespace: bool,
    #[serde(default)]
    pub repository: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diffs {
    pub files: Vec<FileDiff>,
}

/// `review_diff_in`: what the diff panel compares.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewParams {
    pub thread_id: ThreadId,
    pub source: ReviewSource,
    #[serde(default)]
    pub ignore_whitespace: bool,
    #[serde(default)]
    pub repository: Option<String>,
}

/// `review_commits_in`: the commits of the thread's branch since `base`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitsParams {
    pub thread_id: ThreadId,
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub repository: Option<String>,
}

/// One changed file of the working tree, with its line counts.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChangedFile {
    pub path: String,
    pub insertions: u64,
    pub deletions: u64,
}

/// T3's local status (`VcsStatusLocalResult`) with the upstream counts git status reports.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LocalStatus {
    /// The checked-out branch; `None` on a detached HEAD.
    pub ref_name: Option<String>,
    pub is_default_ref: bool,
    pub has_primary_remote: bool,
    pub has_working_tree_changes: bool,
    pub files: Vec<ChangedFile>,
    pub insertions: u64,
    pub deletions: u64,
    /// The upstream as git names it (`origin/feature`).
    pub upstream: Option<String>,
    pub ahead: u64,
    pub behind: u64,
}

/// A pull's outcome (T3's `vcs.pull` result).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullOutcome {
    pub pulled: bool,
    pub ref_name: String,
    pub upstream: Option<String>,
}

/// A ref T3's branch picker lists (`VcsRef`): a local or remote-tracking branch.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GitRef {
    /// `main`, or `origin/main` for a remote-tracking branch.
    pub name: String,
    pub remote: bool,
    /// Checked out in the folder the refs were listed from.
    pub current: bool,
    /// The repository's default branch (or its remote-tracking twin).
    pub default: bool,
    /// Checked out in another worktree of the repository.
    pub worktree_path: Option<String>,
}

/// What the diff panel compares.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ReviewSource {
    /// The working tree against its merge base with `base` (or the automatic base branch).
    Changes {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
    },
    /// The working tree against HEAD, untracked files included.
    Uncommitted,
    /// One commit against its first parent.
    Commit { sha: String },
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReviewDiff {
    pub files: Vec<FileDiff>,
    /// The branch "Changes" compared against; `None` when there was none (then it is HEAD).
    pub base: Option<String>,
    /// The checked-out branch "Changes" compared from; `None` when HEAD is detached.
    pub head: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReviewCommit {
    pub sha: String,
    pub subject: String,
    /// Committer date, ISO 8601.
    pub committed_at: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReviewCommits {
    /// Newest first, at most [REVIEW_COMMIT_LIMIT].
    pub commits: Vec<ReviewCommit>,
    pub truncated: bool,
    pub base: Option<String>,
    /// `https://host/owner/name/commit/`, when origin is a GitHub repository (T3's commit link).
    pub commit_url_base: Option<String>,
}

/// The result of a branch pick: the branch checked out and the worktree the thread or draft
/// works in afterwards (`None`: the project folder).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefSelection {
    pub branch: String,
    pub worktree_path: Option<String>,
}

/// T3's `sanitizeNewRefName`: trimmed, runs of ASCII whitespace become `-` (a no-break space
/// is a valid ref character and stays).
pub fn sanitize_new_ref_name(name: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in name.trim().chars() {
        if matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c') {
            gap = true;
            continue;
        }
        if gap {
            out.push('-');
            gap = false;
        }
        out.push(c);
    }
    out
}

/// The folder name a clone of `url` gets, as `git clone` would pick it.
pub fn repo_name_from_url(url: &str) -> Option<String> {
    let trimmed = url.trim().trim_end_matches(['/', '\\']);
    let last = trimmed.rsplit(['/', '\\', ':']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    (!name.is_empty() && name != "." && name != "..").then(|| name.to_owned())
}
