//! T3's issue trackers (`apps/server/src/issue`, `packages/source-control-core/src/server/
//! IssueTracker.ts`, `packages/issue-tracker-{linear,jira}`, `packages/source-control-github/src/
//! server/GitHubIssueTracker.ts`). A tracker hands back neutral types and declares in
//! `Capabilities` what it cannot do; the service in `service.rs` resolves a project's trackers,
//! lists across them, and refuses a call outside the capabilities before it reaches a tracker.
//! GitHub is read through `gh api` (GraphQL and REST); Linear and Jira over HTTPS with a
//! credential kept in the secret store (`store.rs`).

mod adf;
pub mod azure;
pub mod connections;
pub mod forgejo;
pub mod github;
pub mod gitlab;
pub mod jira;
pub mod linear;
pub mod prefs;
pub mod service;
pub mod store;

pub use ochre_wire::issues::{
    AZURE, Actor, AssigneeCandidate, Candidates, Capabilities, Category, Comment, CommentsPage,
    Created, Detail, Event, EventRef, FORGEJO, GITHUB, GITLAB, Involvement, JIRA, LINEAR, Label,
    LabelCandidate, LinkInfo, LinkedPullRequest, ListState, Page, Sort, State, Summary,
    ViewerPermissions,
};
use serde::{Deserialize, Serialize};

/// Why a tracker call failed, so the service can decide what a failure means without knowing
/// which CLI or API produced it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    MissingTool,
    Unauthenticated,
    RateLimited,
    NotFound,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackerError {
    pub tracker: &'static str,
    pub operation: &'static str,
    pub reason: Reason,
    pub detail: String,
    pub retry_at: Option<i64>,
}

impl TrackerError {
    pub fn new(
        tracker: &'static str,
        operation: &'static str,
        reason: Reason,
        detail: impl Into<String>,
    ) -> Self {
        TrackerError {
            tracker,
            operation,
            reason,
            detail: detail.into(),
            retry_at: None,
        }
    }

    pub fn failed(
        tracker: &'static str,
        operation: &'static str,
        detail: impl Into<String>,
    ) -> Self {
        Self::new(tracker, operation, Reason::Failed, detail)
    }

    pub fn not_found(
        tracker: &'static str,
        operation: &'static str,
        detail: impl Into<String>,
    ) -> Self {
        Self::new(tracker, operation, Reason::NotFound, detail)
    }

    /// A missing tool or credential disables the tracker for the whole workspace.
    pub fn unusable(&self) -> bool {
        matches!(self.reason, Reason::MissingTool | Reason::Unauthenticated)
    }

    /// A tracker may fail with no detail; the errors carry a non-empty one.
    pub fn text(&self) -> String {
        let d = self.detail.trim();
        if d.is_empty() {
            "The issue tracker request failed.".to_owned()
        } else {
            d.to_owned()
        }
    }
}

pub type TResult<T> = Result<T, TrackerError>;

/// Whose issues a listing keeps: only a narrowed listing names the signed-in account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Whose {
    pub involvement: Involvement,
    pub viewer: String,
}

#[derive(Clone, Debug)]
pub struct ListQuery {
    pub host: String,
    pub scope: String,
    pub state: ListState,
    pub whose: Whose,
    pub limit: u64,
    pub query: Option<String>,
    pub labels: Vec<String>,
    pub assignee: Option<String>,
    pub sort: Sort,
    pub cursor: Option<String>,
}

/// One issue: the tracker's own container and key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    pub scope: String,
    pub key: String,
}

#[derive(Clone, Debug)]
pub struct Create {
    pub host: String,
    pub scope: String,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub assignees: Vec<String>,
}

/// The present fields are written; `labels` and `assignees` are the whole set.
#[derive(Clone, Debug, Default)]
pub struct Update {
    pub title: Option<String>,
    pub body: Option<String>,
    pub labels: Option<Vec<String>>,
    pub assignees: Option<Vec<String>>,
}

/// What a standalone tracker is told beside the secret: a Jira site, the account's email.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credential {
    pub token: String,
    #[serde(default)]
    pub fields: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    pub key: String,
    pub name: String,
}

/// Who a credential signs in as and which scopes it reaches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Probe {
    pub account: String,
    pub workspace: Option<String>,
    pub scopes: Vec<Scope>,
}

/// An issue URL a standalone tracker recognises, with the workspace its URL names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueUrl {
    pub host: String,
    pub workspace: String,
    pub scope: String,
    pub key: String,
}

/// The port every tracker implements; calls are blocking and run off the UI thread.
pub trait Tracker: Send + Sync {
    fn kind(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities;
    /// The signed-in account, which involvement filtering compares against.
    fn viewer(&self, host: &str) -> TResult<String>;
    fn list(&self, q: &ListQuery) -> TResult<Page>;
    fn issue(&self, t: &Target) -> TResult<Detail>;
    /// Confirms an issue exists and names it for a thread link.
    fn link(&self, t: &Target) -> TResult<LinkInfo> {
        let d = self.issue(t)?;
        Ok(LinkInfo {
            display_key: d.summary.display_key,
            title: d.summary.title,
            url: d.summary.url,
        })
    }
    fn comments(&self, t: &Target, cursor: &str) -> TResult<CommentsPage>;
    fn create(&self, c: &Create) -> TResult<Created>;
    fn comment(&self, t: &Target, body: &str, audience: Option<&str>) -> TResult<()>;
    fn update(&self, t: &Target, u: &Update) -> TResult<()>;
    fn set_state(&self, t: &Target, state: &str) -> TResult<()>;
    /// Adds a reaction or takes it back; `subject` is a comment id as the detail carried it, none
    /// for the issue itself. Only called when `capabilities().reactions`.
    fn set_reaction(
        &self,
        _t: &Target,
        _subject: Option<&str>,
        _content: &str,
        _reacted: bool,
    ) -> TResult<()> {
        Err(TrackerError::failed(
            self.kind(),
            "setReaction",
            "This tracker does not support reactions.",
        ))
    }
    fn candidates(&self, host: &str, scope: &str, query: Option<&str>) -> TResult<Candidates>;
}

/// The one `pub(crate)` surface the other modules share.
pub(crate) fn trimmed(v: &serde_json::Value) -> Option<String> {
    let s = v.as_str()?.trim();
    (!s.is_empty()).then(|| s.to_owned())
}
