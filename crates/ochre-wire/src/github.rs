//! GitHub shapes every client reads.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrState {
    Open,
    Closed,
    Merged,
}

pub const NO_CREDENTIAL: &str = "No GitHub credential on the server. Set GH_TOKEN, or install the GitHub CLI (https://cli.github.com/) and run `gh auth login`.";
pub const NOT_AUTHENTICATED: &str =
    "GitHub is not authenticated. Run `gh auth login` (or set GH_TOKEN) and retry.";
pub const RATE_LIMITED: &str =
    "GitHub API rate limit exceeded. Requests resume when the limit resets.";

/// A pull request as the git actions control shows it (T3's `VcsStatusRemoteResult.pr`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub base_ref: String,
    pub head_ref: String,
    pub state: PrState,
    pub is_draft: bool,
    /// The head commit, which a merged pull request must name for worktree cleanup.
    #[serde(default)]
    pub head_sha: String,
    /// When it merged or closed, for T3's auto-settle.
    #[serde(default)]
    pub closed_at: Option<i64>,
}

/// One check on a pull request's head (T3's `PullRequestCheck.status`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CheckStatus {
    Success,
    Failure,
    Cancelled,
    Pending,
    ActionRequired,
    Skipped,
    Neutral,
}

/// What T3's pull request hover card shows beyond the row.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrDetail {
    pub additions: u64,
    pub deletions: u64,
    pub changed_files: u64,
    pub conflicting: bool,
    /// Each file's counts, for the breakdown by kind.
    pub files: Vec<(String, u64, u64)>,
    pub checks: Vec<CheckStatus>,
}

/// A repository T3's publish flow created.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewRepository {
    pub name_with_owner: String,
    pub url: String,
    pub ssh_url: String,
    pub clone_url: String,
}

/// A check as a pull request watch reads it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchCheck {
    pub name: String,
    pub status: CheckStatus,
    pub url: Option<String>,
    pub required: bool,
    /// A commit status's own line (T3's `PullRequestCheck.description`).
    pub description: Option<String>,
}

/// A comment or review on a pull request (T3's `PullRequestComment`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remark {
    pub id: String,
    pub author: Option<String>,
    pub body: String,
    pub created_at: i64,
    pub edited_at: Option<i64>,
    pub path: Option<String>,
    pub url: Option<String>,
    pub review_state: Option<String>,
}
