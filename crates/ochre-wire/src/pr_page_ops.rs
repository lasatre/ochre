//! What the pull request page asks of the host and gets back: the list's input and rows, a
//! pull request's reference, the branch actions and the checkout.

use std::collections::BTreeMap;
use std::path::PathBuf;

use ochre_core::ProjectId;
use serde::{Deserialize, Serialize};

use crate::github_page::group_checks;
use crate::pr_page::{Involvement, ListEntry, ListFilters, ListState, RepositoryProject};

/// T3's `PAGE_SIZE` for the listing: GitHub serves a hundred per request, and one more than the
/// page is its "is there more" probe.
pub const PAGE_SIZE: u64 = 99;

/// A project whose repository is on GitHub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageProject {
    pub project_id: ProjectId,
    pub title: String,
    pub host: String,
    pub repository: String,
    pub root: PathBuf,
    pub kind: crate::forge::ForgeKind,
}

impl PageProject {
    pub fn as_repository(&self) -> RepositoryProject {
        RepositoryProject {
            project_id: self.project_id.to_string(),
            title: self.title.clone(),
            host: self.host.clone(),
            repository: self.repository.clone(),
        }
    }
}

/// What the list asks for.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PageListInput {
    pub state: ListState,
    pub involvement: Involvement,
    pub project_id: Option<String>,
    pub host: Option<String>,
    pub text: String,
    pub filters: ListFilters,
    /// How many rows each host's page holds; defaults to [`PAGE_SIZE`].
    pub limit: Option<u64>,
    /// Where each host's next page starts (from [`PageList::next_cursors`]).
    pub cursors: BTreeMap<String, String>,
}

/// An answer for the list.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PageList {
    pub entries: Vec<ListEntry>,
    /// The signed-in account per host.
    pub viewers: BTreeMap<String, String>,
    /// Hosts whose rows could not be read, with why.
    pub errors: Vec<(String, String)>,
    pub truncated: bool,
    pub next_cursors: BTreeMap<String, String>,
    /// Every host the projects are on, for the provider menu.
    pub hosts: Vec<String>,
    /// There are no projects on GitHub to list.
    pub no_projects: bool,
    /// The kind of host each of `hosts` is.
    pub kinds: BTreeMap<String, crate::forge::ForgeKind>,
}

/// A pull request the page works on: the project that reads it, and its repository.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PageRef {
    pub project_id: ProjectId,
    pub host: String,
    pub repository: String,
    pub number: u64,
}

impl PageRef {
    /// A stable key for caches and tabs.
    pub fn key(&self) -> String {
        format!("{}/{}#{}", self.host, self.repository, self.number)
    }
}

/// What a list row's hover buttons do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuickAction {
    Close,
    Merge,
    Ready,
    Reopen,
}

/// The branch actions of the page's detail (T3's `PullRequestAction`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PageAction {
    Ready,
    Draft,
    Close,
    Reopen,
    DisableAutoMerge,
    UpdateBranch {
        rebase: bool,
        expected_head: String,
    },
    DeleteBranch,
    /// Opens a pull request that undoes a merged one (T3's `revert`).
    Revert,
    ApproveWorkflows {
        expected_head: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckoutMode {
    /// A folder of its own (a worktree), for a new thread.
    Worktree,
    /// Switch the project's own checkout.
    Local,
}

/// Where a checkout landed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkout {
    pub branch: String,
    /// The worktree's folder (worktree mode).
    pub worktree: Option<String>,
}

/// The pull request's diff as far as the page reads it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PageDiff {
    pub patch: String,
    /// The diff is longer than the pages read.
    pub more: bool,
    /// Where "Load more files" continues.
    pub next_cursor: Option<String>,
}

/// The local branch a pull request is checked out as: its own head branch, or a `pr-N-` name
/// when it comes from a fork or the name is taken by other work.
pub fn local_branch_name(head_branch: &str, same_repository: bool, number: u64) -> String {
    if same_repository {
        head_branch.to_owned()
    } else {
        format!("pr-{number}-{head_branch}")
    }
}

/// Counts for the checks line: failed, running and passed (T3's `describePullRequestChecks`
/// groups).
pub fn check_counts(checks: &[crate::github::WatchCheck]) -> (usize, usize, usize) {
    let (attention, running, done) = group_checks(checks);
    (attention.len(), running.len(), done.len())
}

/// The projects whose repository is on a forge, in project order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageProjects {
    pub projects: Vec<PageProject>,
}

/// The diff from a cursor on ("Load more files").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffFromParams {
    pub target: PageRef,
    pub from: Option<String>,
}

/// The viewed marks: file path to `VIEWED`, `UNVIEWED` or `DISMISSED`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewedMarks {
    pub marks: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetViewedParams {
    pub target: PageRef,
    pub path: String,
    pub viewed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActParams {
    pub target: PageRef,
    pub action: PageAction,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickParams {
    pub target: PageRef,
    pub action: QuickAction,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeParams {
    pub target: PageRef,
    pub expected_head: String,
    pub method: String,
    pub auto: bool,
    pub stack: bool,
}

/// "Rebase stack": `pinned` is each open layer's head as the reader saw it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebaseStackParams {
    pub target: PageRef,
    pub stack_number: u64,
    pub pinned: Vec<(u64, String)>,
}

/// How many layers the rebase handled.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rebased {
    pub layers: usize,
}

/// A comment on the pull request, or a reply to a review thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentParams {
    pub target: PageRef,
    pub body: String,
    pub thread: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveThreadParams {
    pub target: PageRef,
    pub thread: String,
    pub resolved: bool,
}

/// A review: the verdict key, a summary and the line comments, pinned to the head the reviewer saw.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageReviewParams {
    pub target: PageRef,
    pub verdict: String,
    pub body: String,
    pub comments: Vec<crate::pull_requests::ReviewLine>,
    pub expected_head: Option<String>,
}

/// Title and description edits; a field left `None` is not touched.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditParams {
    pub target: PageRef,
    pub title: Option<String>,
    pub body: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelsParams {
    pub target: PageRef,
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

pub type ReviewersParams = LabelsParams;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorSearchParams {
    pub host: String,
    pub project_id: Option<String>,
    pub text: String,
}

/// People (logins) a search or a candidate list found.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct People {
    pub logins: Vec<String>,
}

/// The repository's labels: name and colour.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoLabels {
    pub labels: Vec<(String, Option<String>)>,
}

/// The reactions on the description (`None`) and each named comment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactionsParams {
    pub target: PageRef,
    pub subjects: Vec<Option<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reactions {
    pub reactions: Vec<(Option<String>, Vec<crate::github_pr::Reaction>)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactParams {
    pub target: PageRef,
    pub subject: Option<String>,
    pub content: String,
    pub on: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintainerEditsParams {
    pub target: PageRef,
    pub allow: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutParams {
    pub target: PageRef,
    pub mode: CheckoutMode,
}

/// A guide run: what `guide_get` would answer, and whether a run started.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Generated {
    pub result: crate::review_guide::GuideResult,
    pub started: bool,
}
