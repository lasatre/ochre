//! What the issues page asks of the host and what a failed call looks like.

use std::collections::BTreeMap;

use ochre_core::ProjectId;
use serde::{Deserialize, Serialize};

use crate::issues::{Capabilities, Detail, Involvement, ListState, Sort, Summary};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unavailable {
    ToolMissing,
    Unauthenticated,
    TrackerUnsupported,
}

/// T3's `IssueError`: the tracker cannot be read at all, or one operation failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(into = "IssueErrorRepr")]
pub enum IssueError {
    Unavailable {
        reason: Unavailable,
        tracker: Option<String>,
    },
    Operation {
        operation: String,
        detail: String,
        /// `not-found`, `read-only` or `rate-limited`.
        reason: Option<&'static str>,
        retry_at: Option<i64>,
    },
}

/// How an [`IssueError`] travels: its reason is one of three fixed words, spelled out.
#[derive(Clone, Debug, Serialize, Deserialize)]
enum IssueErrorRepr {
    Unavailable {
        reason: Unavailable,
        tracker: Option<String>,
    },
    Operation {
        operation: String,
        detail: String,
        reason: Option<String>,
        retry_at: Option<i64>,
    },
}

impl From<IssueError> for IssueErrorRepr {
    fn from(e: IssueError) -> Self {
        match e {
            IssueError::Unavailable { reason, tracker } => Self::Unavailable { reason, tracker },
            IssueError::Operation {
                operation,
                detail,
                reason,
                retry_at,
            } => Self::Operation {
                operation,
                detail,
                reason: reason.map(str::to_owned),
                retry_at,
            },
        }
    }
}

impl<'de> Deserialize<'de> for IssueError {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        IssueErrorRepr::deserialize(deserializer).map(Into::into)
    }
}

impl From<IssueErrorRepr> for IssueError {
    fn from(e: IssueErrorRepr) -> Self {
        match e {
            IssueErrorRepr::Unavailable { reason, tracker } => {
                Self::Unavailable { reason, tracker }
            }
            IssueErrorRepr::Operation {
                operation,
                detail,
                reason,
                retry_at,
            } => Self::Operation {
                operation,
                detail,
                reason: match reason.as_deref() {
                    Some("not-found") => Some("not-found"),
                    Some("read-only") => Some("read-only"),
                    Some("rate-limited") => Some("rate-limited"),
                    _ => None,
                },
                retry_at,
            },
        }
    }
}

impl std::fmt::Display for IssueError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IssueError::Unavailable { reason, .. } => f.write_str(match reason {
                Unavailable::ToolMissing => {
                    "The tool this tracker is read through is not installed or set up."
                }
                Unavailable::Unauthenticated => "This tracker has no working credentials.",
                Unavailable::TrackerUnsupported => "Issues cannot be browsed for this project yet.",
            }),
            IssueError::Operation {
                operation, detail, ..
            } => write!(f, "Issue operation {operation} failed: {detail}"),
        }
    }
}

impl std::error::Error for IssueError {}

impl IssueError {
    pub fn is_not_found(&self) -> bool {
        matches!(
            self,
            IssueError::Operation {
                reason: Some("not-found"),
                ..
            }
        )
    }

    /// The error as a client words it: the operation's own detail, without the prefix.
    pub fn detail(&self) -> String {
        match self {
            IssueError::Operation { detail, .. } => detail.clone(),
            other => other.to_string(),
        }
    }
}

/// Addresses one issue: `scope` is the tracker's own container (`owner/repo`, a team key) and
/// `key` the issue's native id in it. `host` is absent for the kind's public host. `project_id`
/// names the project whose credentials serve the read, which need not own the issue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ref {
    pub project_id: ProjectId,
    pub tracker: String,
    pub host: Option<String>,
    pub scope: String,
    pub key: String,
}

/// A scope with no issue in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeRef {
    pub project_id: ProjectId,
    pub tracker: String,
    pub host: Option<String>,
    pub scope: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ListInput {
    pub state: ListState,
    pub involvement: Involvement,
    pub project_id: Option<ProjectId>,
    pub exclude_project_ids: Vec<ProjectId>,
    pub host: Option<String>,
    pub limit: Option<u64>,
    pub cursors: Option<BTreeMap<String, String>>,
    pub query: Option<String>,
    pub labels: Vec<String>,
    pub assignee: Option<String>,
    pub sort: Sort,
}

/// One tracker account the workspace has projects on, and whether it can be read right now.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrackerSummary {
    pub tracker: String,
    pub host: String,
    pub project_count: usize,
    pub capabilities: Option<Capabilities>,
    /// False when the tracker's tool or credentials are missing, with `detail` saying which.
    pub configured: bool,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ListEntry {
    #[serde(flatten)]
    pub summary: Summary,
    pub project_id: ProjectId,
    pub project_title: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectError {
    pub project_id: ProjectId,
    pub project_title: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ListResult {
    /// The signed-in account per host that involvement compared against.
    pub viewers: BTreeMap<String, String>,
    pub trackers: Vec<TrackerSummary>,
    pub entries: Vec<ListEntry>,
    pub errors: Vec<ProjectError>,
    /// Where each scope carries on, sent straight back as `cursors`.
    pub next_cursors: BTreeMap<String, String>,
    /// Every scope the listing covers, with one project that reads it.
    pub scopes: Vec<ScopeRef>,
}

/// A resolved reference: the reading project, the host the link stores, and whether the issue
/// is one of the project's own scopes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Resolved {
    pub project_id: ProjectId,
    pub tracker: String,
    pub host: String,
    pub scope: String,
    pub key: String,
    pub writable: bool,
    /// Present when resolving the URL already read the issue.
    pub issue: Option<Box<Detail>>,
}

// ---- Wire parameters ----

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentsParams {
    pub target: Ref,
    pub cursor: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentParams {
    pub target: Ref,
    pub body: String,
    pub audience: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateParams {
    pub target: Ref,
    pub update: crate::issues::Update,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactParams {
    pub target: Ref,
    pub subject: Option<String>,
    pub content: String,
    pub reacted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateParams {
    pub target: Ref,
    pub state: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidatesParams {
    pub scope: ScopeRef,
    pub query: Option<String>,
}

/// Where a link opens in the app, decided without asking a tracker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkTargetParams {
    pub url: String,
    pub preferred: Option<ProjectId>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LinkTarget {
    pub resolved: Option<Resolved>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindParams {
    pub project: ProjectId,
    pub binding: Option<crate::issues::connections::Binding>,
    pub account_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkIssueParams {
    pub thread_id: ochre_core::ThreadId,
    pub link: ochre_core::IssueLink,
}

/// Whether the issue was already linked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Linked {
    pub already: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlinkIssueParams {
    pub thread_id: ochre_core::ThreadId,
    pub identity: String,
}

/// Whether the issue had been linked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unlinked {
    pub removed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadIssues {
    pub links: Vec<ochre_core::IssueLink>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityParams {
    pub identity: String,
}

/// A thread an issue is linked to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedThread {
    pub id: ochre_core::ThreadId,
    pub project_id: ProjectId,
    pub title: String,
    pub archived: bool,
    pub settled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedThreads {
    pub threads: Vec<LinkedThread>,
}
