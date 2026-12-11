//! The issue trackers on the facade: the service in `crate::issues::service` run off the async
//! runtime, the issues linked to threads (T3's `ThreadIssueService`), the threads an issue is
//! linked to, and the connection settings.

use std::collections::BTreeMap;

use ochre_core::{Command, CommandError, IssueLink, ProjectId, ThreadId};
use serde::Serialize;

use crate::issues::connections::{self, ConnectError, ConnectInput, ConnectionList};
use crate::issues::service::{
    CreateInput, Ctx, IssueError, ListInput, ListResult, ProjectInfo, ProjectScope, Ref, Resolved,
    ScopeRef,
};
use crate::issues::store::{Binding, Store};
use crate::issues::{Candidates, CommentsPage, Created, Detail, LinkInfo, Update};

use super::{Ochre, OchreError};

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn blocking(e: tokio::task::JoinError) -> IssueError {
    IssueError::Operation {
        operation: "issue".into(),
        detail: e.to_string(),
        reason: None,
        retry_at: None,
    }
}

/// A thread an issue is linked to.
#[derive(Clone, Debug, Serialize)]
pub struct LinkedThread {
    pub id: ThreadId,
    pub project_id: ProjectId,
    pub title: String,
    pub archived: bool,
    pub settled: bool,
}

impl Ochre {
    pub fn issue_store(&self) -> Store {
        Store::new(&self.inner.config.home)
    }

    /// What the issue service needs of the app, read now.
    pub fn issue_ctx(&self) -> Ctx {
        let overrides = self.settings().project_overrides;
        let projects = self.read(|s| {
            let mut list: Vec<_> = s
                .projects
                .values()
                .filter(|p| p.archived_at.is_none())
                .map(|p| ProjectInfo {
                    id: p.id.clone(),
                    title: p.name.clone(),
                    root: std::path::PathBuf::from(&p.root),
                    forge: overrides.get(p.id.as_str()).and_then(|o| o.forge),
                })
                .collect();
            list.sort_by_key(|p| p.title.to_lowercase());
            list
        });
        Ctx {
            projects,
            store: self.issue_store(),
            gh_binary: self.inner.config.gh_binary.clone(),
            glab_binary: self.inner.config.glab_binary.clone(),
            env: self.forge_env_base(),
        }
    }

    async fn issue_job<T: Send + 'static>(
        &self,
        job: impl FnOnce(&Ctx) -> Result<T, IssueError> + Send + 'static,
    ) -> Result<T, IssueError> {
        let ctx = self.issue_ctx();
        tokio::task::spawn_blocking(move || job(&ctx))
            .await
            .map_err(blocking)?
    }

    pub async fn issues_list(&self, input: ListInput) -> ListResult {
        let ctx = self.issue_ctx();
        tokio::task::spawn_blocking(move || ctx.list(&input))
            .await
            .unwrap_or_default()
    }

    pub async fn issue_detail(&self, r: Ref) -> Result<Detail, IssueError> {
        self.issue_job(move |c| c.detail(&r)).await
    }

    pub async fn issue_link_metadata(&self, r: Ref) -> Result<LinkInfo, IssueError> {
        self.issue_job(move |c| c.link_metadata(&r)).await
    }

    pub async fn issue_comments(&self, r: Ref, cursor: String) -> Result<CommentsPage, IssueError> {
        self.issue_job(move |c| c.comments(&r, &cursor)).await
    }

    pub async fn issue_candidates(
        &self,
        s: ScopeRef,
        query: Option<String>,
    ) -> Result<Candidates, IssueError> {
        self.issue_job(move |c| c.candidates(&s, query.as_deref()))
            .await
    }

    pub async fn issue_create(&self, input: CreateInput) -> Result<Created, IssueError> {
        self.issue_job(move |c| c.create(&input)).await
    }

    pub async fn issue_comment(
        &self,
        r: Ref,
        body: String,
        audience: Option<String>,
    ) -> Result<(), IssueError> {
        self.issue_job(move |c| c.comment(&r, &body, audience.as_deref()))
            .await
    }

    pub async fn issue_update(&self, r: Ref, update: Update) -> Result<(), IssueError> {
        self.issue_job(move |c| c.update(&r, &update)).await
    }

    pub async fn issue_react(
        &self,
        r: Ref,
        subject: Option<String>,
        content: String,
        reacted: bool,
    ) -> Result<(), IssueError> {
        self.issue_job(move |c| c.set_reaction(&r, subject.as_deref(), &content, reacted))
            .await
    }

    pub async fn issue_set_state(&self, r: Ref, state: String) -> Result<(), IssueError> {
        self.issue_job(move |c| c.set_state(&r, &state)).await
    }

    pub async fn issue_project_scope(
        &self,
        project: ProjectId,
        key: Option<String>,
        scope: Option<String>,
    ) -> Result<ProjectScope, IssueError> {
        self.issue_job(move |c| c.project_scope(&project, key.as_deref(), scope.as_deref()))
            .await
    }

    pub async fn issue_resolve_url(
        &self,
        url: String,
        preferred: Option<ProjectId>,
    ) -> Result<Resolved, IssueError> {
        self.issue_job(move |c| c.resolve_url(&url, preferred.as_ref()))
            .await
    }

    /// Where an issue link opens in the app, decided without asking a tracker.
    pub fn issue_link_target(&self, url: &str, preferred: Option<&ProjectId>) -> Option<Resolved> {
        self.issue_ctx().link_target(url, preferred)
    }

    // --- Thread links (T3's `ThreadIssueService`) ---------------------------------------------

    pub fn thread_issues(&self, thread: &ThreadId) -> Result<Vec<IssueLink>, OchreError> {
        self.read(|s| s.threads.get(thread).map(|t| t.issues.clone()))
            .ok_or_else(|| CommandError::NotFound(format!("thread {thread}")).into())
    }

    /// Links an issue to the thread; linking a linked issue is a no-op. Answers whether it was
    /// already linked.
    pub async fn link_thread_issue(
        &self,
        thread: &ThreadId,
        link: IssueLink,
    ) -> Result<bool, OchreError> {
        let mut issues = self.thread_issues(thread)?;
        if issues.iter().any(|l| l.identity() == link.identity()) {
            return Ok(true);
        }
        issues.push(IssueLink {
            linked_at: now_ms(),
            ..link
        });
        self.dispatch(Command::SetThreadIssues {
            thread_id: thread.clone(),
            issues,
        })
        .await?;
        Ok(false)
    }

    /// Unlinks an issue; answers whether it was linked.
    pub async fn unlink_thread_issue(
        &self,
        thread: &ThreadId,
        identity: &str,
    ) -> Result<bool, OchreError> {
        let mut issues = self.thread_issues(thread)?;
        let before = issues.len();
        issues.retain(|l| l.identity() != identity);
        if issues.len() == before {
            return Ok(false);
        }
        self.dispatch(Command::SetThreadIssues {
            thread_id: thread.clone(),
            issues,
        })
        .await?;
        Ok(true)
    }

    /// The threads an issue is linked to, most recently active first (T3's
    /// `listLinkedIssueThreads`); side chats do not count.
    pub fn linked_issue_threads(&self, identity: &str) -> Vec<LinkedThread> {
        self.read(|s| {
            let mut list: Vec<_> = s
                .threads
                .values()
                .filter(|t| {
                    t.side_chat.is_none() && t.issues.iter().any(|l| l.identity() == identity)
                })
                .map(|t| {
                    (
                        t.updated_at,
                        LinkedThread {
                            id: t.id.clone(),
                            project_id: t.project_id.clone(),
                            title: t.title.clone(),
                            archived: t.archived,
                            settled: t.shelf.settled_at.is_some(),
                        },
                    )
                })
                .collect();
            list.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.id.as_str().cmp(b.1.id.as_str())));
            list.into_iter().map(|(_, t)| t).collect()
        })
    }

    // --- Settings -----------------------------------------------------------------------------

    /// Every standalone tracker account, each probed against its stored credential, and the
    /// project bindings.
    pub async fn issue_trackers(&self) -> ConnectionList {
        let store = self.issue_store();
        tokio::task::spawn_blocking(move || connections::list(&store))
            .await
            .unwrap_or_else(|_| ConnectionList {
                trackers: vec![],
                accounts: vec![],
                bindings: BTreeMap::new(),
                account_bindings: BTreeMap::new(),
            })
    }

    pub async fn issue_tracker_connect(
        &self,
        input: ConnectInput,
    ) -> Result<connections::Connection, ConnectError> {
        let store = self.issue_store();
        tokio::task::spawn_blocking(move || connections::connect(&store, input))
            .await
            .map_err(|e| ConnectError::Failed(e.to_string()))?
    }

    pub async fn issue_tracker_bind(
        &self,
        project: ProjectId,
        binding: Option<Binding>,
        account_id: Option<String>,
    ) -> Result<(), ConnectError> {
        let store = self.issue_store();
        tokio::task::spawn_blocking(move || {
            connections::bind_project(&store, project.as_str(), binding, account_id.as_deref())
        })
        .await
        .map_err(|e| ConnectError::Failed(e.to_string()))?
    }
}
