//! The pull request page's detail and activity, as every client reads them (T3's
//! `PullRequestDetail` and `PullRequestActivity`).

use serde::{Deserialize, Serialize};

use crate::github::{CheckStatus, PrState, Remark, WatchCheck};
use crate::github_pr::{ReviewThread, Stack};
use crate::pr_page::{Actor, Label, Mergeability};

/// A commit on the pull request (T3's `PullRequestCommit`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitRow {
    pub sha: String,
    pub headline: String,
    pub committed_at: String,
    pub author: Option<Actor>,
}

/// Everything the page's Summary and Timeline tabs read (T3's `PullRequestActivity`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Activity {
    pub comments: Vec<Remark>,
    pub threads: Vec<ReviewThread>,
    pub threads_truncated: bool,
    pub commits: Vec<CommitRow>,
    /// Each reviewer's latest verdict: `approved`, `changes-requested` or `dismissed`, with the
    /// commit time they were given at.
    pub verdicts: Vec<(String, String)>,
}

/// What the viewer may do (T3's `viewerPermissions`), from the repository permissions GitHub
/// reports.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permissions {
    pub write: bool,
    pub author: bool,
    /// An approval shows but does not count toward required reviews: the viewer cannot write
    /// (T3's `approvalAdvisory`).
    #[serde(default)]
    pub approval_advisory: bool,
}

/// How the repository allows merging (T3's `mergeCapabilities`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeMethods {
    pub merge: bool,
    pub squash: bool,
    pub rebase: bool,
    pub auto_merge: bool,
    pub delete_branch_on_merge: bool,
}

impl Default for MergeMethods {
    fn default() -> Self {
        MergeMethods {
            merge: true,
            squash: true,
            rebase: true,
            auto_merge: false,
            delete_branch_on_merge: false,
        }
    }
}

/// The pull request as the page's detail shows it (T3's `PullRequestDetail`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Detail {
    /// The host this was read from.
    pub forge: crate::forge::ForgeKind,
    pub number: u64,
    pub title: String,
    pub body: String,
    pub url: String,
    pub author: Option<Actor>,
    pub state: PrState,
    pub is_draft: bool,
    pub mergeability: Mergeability,
    pub additions: u64,
    pub deletions: u64,
    pub changed_files: u64,
    pub head_branch: String,
    pub head_repository: Option<String>,
    pub head_sha: Option<String>,
    pub base_branch: String,
    pub created_at: String,
    pub updated_at: String,
    pub merged_at: Option<String>,
    pub merged_by: Option<Actor>,
    pub closed_at: Option<String>,
    pub reviewers: Vec<Actor>,
    pub labels: Vec<Label>,
    pub checks: Vec<WatchCheck>,
    pub checks_incomplete: bool,
    pub merge_methods: MergeMethods,
    pub viewer: Option<String>,
    pub permissions: Permissions,
    pub behind_by: Option<u64>,
    pub auto_merge_enabled: bool,
    pub auto_merge_method: Option<String>,
    pub workflow_approvals_required: u64,
    pub maintainer_can_modify: bool,
    pub comment_count: u64,
    pub commit_count: u64,
    pub stack: Option<Stack>,
}

impl Detail {
    /// The pull request's artifacts page (T3's `changeRequestArtifactsUrl`): github.com only.
    pub fn artifacts_url(&self) -> Option<String> {
        let path = self.url.strip_prefix("https://github.com/")?;
        (self.forge == crate::forge::ForgeKind::GitHub).then(|| {
            format!(
                "https://github.com/{}/artifacts",
                path.trim_end_matches('/')
            )
        })
    }
}

/// A report an agent or a workflow left on a pull request's commit (T3's
/// `PullRequestArtifacts`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub number: u64,
    pub name: String,
    pub author: Option<String>,
    pub commit_sha: Option<String>,
    /// The text of a Markdown artifact small enough to show.
    pub markdown: Option<String>,
    /// An HTML artifact that can be previewed: which version, so its page is read by it.
    pub html_updated_at: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactPage {
    pub items: Vec<Artifact>,
    pub has_next_page: bool,
    /// The page [`ArtifactsParams::html`] asked for.
    pub html: Option<String>,
}

/// One page of artifacts for a commit; `html` asks for one item's document instead.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ArtifactsParams {
    pub target: crate::pr_page_ops::PageRef,
    pub page: u64,
    pub head_sha: Option<String>,
    #[serde(default)]
    pub html: Option<(u64, String)>,
}

/// The check statuses the page groups (T3's `groupPullRequestChecks`): attention, running,
/// completed.
pub fn group_checks(
    checks: &[WatchCheck],
) -> (Vec<&WatchCheck>, Vec<&WatchCheck>, Vec<&WatchCheck>) {
    let mut attention = vec![];
    let mut running = vec![];
    let mut done = vec![];
    for c in checks {
        match c.status {
            CheckStatus::Failure | CheckStatus::Cancelled | CheckStatus::ActionRequired => {
                attention.push(c)
            }
            CheckStatus::Pending => running.push(c),
            _ => done.push(c),
        }
    }
    (attention, running, done)
}
