//! The issue trackers' reads and actions as the host answers them. A failed call comes back as
//! the host's [`IssueError`], which the pages word for the user.

use ochre_client::{Client, ClientError};
use ochre_core::{IssueLink, ProjectId, ThreadId};
use ochre_wire::issues::connections::{Binding, ConnectInput, Connection, ConnectionList};
use ochre_wire::issues::service::{
    BindParams, CandidatesParams, CommentParams, CommentsParams, IdentityParams, IssueError,
    LinkIssueParams, LinkTargetParams, LinkedThread, ListInput, ListResult, ReactParams, Ref,
    Resolved, ScopeRef, StateParams, UnlinkIssueParams, UpdateParams,
};
use ochre_wire::issues::{Candidates, CommentsPage, Detail, Update};
use ochre_wire::{Empty, ThreadParams, method};

#[derive(Clone)]
pub(crate) struct IssueApi {
    pub(crate) client: Client,
}

/// The host's [`IssueError`] when it sent one, else the failure worded as an operation.
fn issue_error(e: ClientError) -> IssueError {
    if let ClientError::Wire(w) = &e
        && w.code == "issue"
        && let Some(error) = w
            .data
            .clone()
            .and_then(|data| serde_json::from_value::<IssueError>(data).ok())
    {
        return error;
    }
    IssueError::Operation {
        operation: "issue".into(),
        detail: e.message(),
        reason: None,
        retry_at: None,
    }
}

impl IssueApi {
    pub(crate) async fn list(&self, input: ListInput) -> ListResult {
        self.client
            .call::<method::IssuesList>(input)
            .await
            .unwrap_or_default()
    }

    pub(crate) async fn detail(&self, target: Ref) -> Result<Detail, IssueError> {
        self.client
            .call::<method::IssueDetailRead>(target)
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn comments(
        &self,
        target: Ref,
        cursor: String,
    ) -> Result<CommentsPage, IssueError> {
        self.client
            .call::<method::IssueComments>(CommentsParams { target, cursor })
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn comment(
        &self,
        target: Ref,
        body: String,
        audience: Option<String>,
    ) -> Result<(), IssueError> {
        self.client
            .call::<method::IssueComment>(CommentParams {
                target,
                body,
                audience,
            })
            .await
            .map(drop)
            .map_err(issue_error)
    }

    pub(crate) async fn update(&self, target: Ref, update: Update) -> Result<(), IssueError> {
        self.client
            .call::<method::IssueUpdate>(UpdateParams { target, update })
            .await
            .map(drop)
            .map_err(issue_error)
    }

    pub(crate) async fn react(
        &self,
        target: Ref,
        subject: Option<String>,
        content: String,
        reacted: bool,
    ) -> Result<(), IssueError> {
        self.client
            .call::<method::IssueReact>(ReactParams {
                target,
                subject,
                content,
                reacted,
            })
            .await
            .map(drop)
            .map_err(issue_error)
    }

    pub(crate) async fn set_state(&self, target: Ref, state: String) -> Result<(), IssueError> {
        self.client
            .call::<method::IssueSetState>(StateParams { target, state })
            .await
            .map(drop)
            .map_err(issue_error)
    }

    pub(crate) async fn candidates(
        &self,
        scope: ScopeRef,
        query: Option<String>,
    ) -> Result<Candidates, IssueError> {
        self.client
            .call::<method::IssueCandidates>(CandidatesParams { scope, query })
            .await
            .map_err(issue_error)
    }

    pub(crate) async fn trackers(&self) -> ConnectionList {
        self.client
            .call::<method::IssueTrackers>(Empty {})
            .await
            .unwrap_or_else(|_| ConnectionList {
                trackers: vec![],
                accounts: vec![],
                bindings: Default::default(),
                account_bindings: Default::default(),
            })
    }

    pub(crate) async fn connect(&self, input: ConnectInput) -> Result<Connection, String> {
        self.client
            .call::<method::IssueTrackerConnect>(input)
            .await
            .map_err(|e| e.message())
    }

    pub(crate) async fn bind(
        &self,
        project: ProjectId,
        binding: Option<Binding>,
        account_id: Option<String>,
    ) -> Result<(), String> {
        self.client
            .call::<method::IssueTrackerBind>(BindParams {
                project,
                binding,
                account_id,
            })
            .await
            .map(drop)
            .map_err(|e| e.message())
    }

    pub(crate) async fn link_thread(
        &self,
        thread_id: &ThreadId,
        link: IssueLink,
    ) -> Result<(), String> {
        self.client
            .call::<method::LinkThreadIssue>(LinkIssueParams {
                thread_id: thread_id.clone(),
                link,
            })
            .await
            .map(drop)
            .map_err(|e| crate::client_calls::engine_text(&e))
    }

    pub(crate) async fn unlink_thread(
        &self,
        thread_id: &ThreadId,
        identity: &str,
    ) -> Result<(), String> {
        self.client
            .call::<method::UnlinkThreadIssue>(UnlinkIssueParams {
                thread_id: thread_id.clone(),
                identity: identity.to_owned(),
            })
            .await
            .map(drop)
            .map_err(|e| crate::client_calls::engine_text(&e))
    }
}

impl crate::app::AppState {
    pub(crate) fn issue_api(&self) -> IssueApi {
        IssueApi {
            client: self.client.clone(),
        }
    }

    /// The issue links of a thread: the open thread's own copy, else asked of the host.
    pub(crate) fn thread_issue_links(&self, thread: &ThreadId) -> Vec<IssueLink> {
        if let Some(view) = self
            .thread
            .as_ref()
            .filter(|v| v.summary.thread.id == *thread)
        {
            return view.summary.thread.issues.clone();
        }
        self.call_text::<method::ThreadIssuesRead>(ThreadParams {
            thread_id: thread.clone(),
        })
        .map(|t| t.links)
        .unwrap_or_default()
    }

    /// Where an issue link opens in the app, decided without asking a tracker.
    pub(crate) fn issue_link_target(
        &self,
        url: &str,
        preferred: Option<&ProjectId>,
    ) -> Option<Resolved> {
        self.call_text::<method::IssueLinkTarget>(LinkTargetParams {
            url: url.to_owned(),
            preferred: preferred.cloned(),
        })
        .ok()
        .and_then(|t| t.resolved)
    }

    /// The threads an issue is linked to, most recently active first.
    pub(crate) fn linked_issue_threads(&self, identity: &str) -> Vec<LinkedThread> {
        self.call_text::<method::LinkedIssueThreads>(IdentityParams {
            identity: identity.to_owned(),
        })
        .map(|t| t.threads)
        .unwrap_or_default()
    }
}
