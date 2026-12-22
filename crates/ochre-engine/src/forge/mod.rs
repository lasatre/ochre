//! Source-control hosts behind one seam (T3's `PullRequestProvider` and per-host
//! `definition.ts`). A [`Forge`] answers the pull request (merge request) operations Ochre's
//! page, agent tools, git actions and watch call; [`Capabilities`] says which of them a host
//! has so the rest can hide or refuse what is absent, with the host's own wording
//! ([`ForgeKind::change_request`]).

use std::collections::BTreeMap;
use std::path::Path;

use crate::github::{NewRepository, PrDetail, PullRequest, Remark, WatchRead};
use crate::github_page::{Activity, Detail, SearchInput, SearchOut};
use crate::github_pr::{
    CheckLog, CheckRef, CheckRerun, DiffPage, LineComment, MergeRequest, PrPage, PrView, Reaction,
    ReviewThread, Stack, ThreadComment,
};
pub use ochre_wire::forge::{
    ALL_KINDS, AZURE_MISSING_TOOL, AZURE_NOT_AUTHENTICATED, BITBUCKET_REJECTED,
    BITBUCKET_UNAUTHENTICATED, FORGEJO_MISSING_TOOL, FORGEJO_NOT_AUTHENTICATED, ForgeKind,
    GITCAFE_UNAUTHENTICATED, GITLAB_MISSING_TOOL, GITLAB_NOT_AUTHENTICATED, ORIGIN_UNAUTHENTICATED,
    TANSTACK_UNAUTHENTICATED, Wording,
};
pub use ochre_wire::forge::{Capabilities, ViewedFiles};

pub mod azure;
pub mod bitbucket;
pub mod creds;
pub mod detect;
pub mod fakes;
pub mod forgejo;
pub mod generic;
pub mod github;
pub mod gitlab;
pub mod http;
pub mod niche;
pub mod viewed;

pub use detect::{ForgeEnv, ForgeTarget, kind_of_host};
pub use github::GitHubForge;
pub use gitlab::GitLabForge;
/// A message the engine words for an agent, in the host's own terms.
pub fn reword(kind: ForgeKind, text: String) -> String {
    match kind {
        ForgeKind::GitLab => {
            ochre_i18n::wording::apply_for(ochre_i18n::wording::Term::Merge, &text)
        }
        _ => text,
    }
}

/// Why a host call failed (T3's `PullRequestProviderError.reason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForgeErrorReason {
    MissingTool,
    Unauthenticated,
    Forbidden,
    RateLimited,
    NotFound,
    Failed,
}

impl ForgeErrorReason {
    pub fn key(self) -> &'static str {
        match self {
            Self::MissingTool => "missing-tool",
            Self::Unauthenticated => "unauthenticated",
            Self::Forbidden => "forbidden",
            Self::RateLimited => "rate-limited",
            Self::NotFound => "not-found",
            Self::Failed => "failed",
        }
    }

    /// The reason a failure's text names (the CLIs report in prose and HTTP statuses).
    pub fn classify(text: &str) -> Self {
        let t = text.to_ascii_lowercase();
        if t.contains("is required to browse")
            || t.contains("is required.")
            || t.contains("no github credential")
            || (t.starts_with("install ") && t.contains(" to browse "))
        {
            Self::MissingTool
        } else if t.contains("not authenticated")
            || t.contains("is not signed in")
            || t.contains(" needs a token")
            || t.contains("isn't connected")
            || t.contains("rejected the configured credentials")
            || t.contains("401")
            || t.contains("auth login")
            || t.contains("unauthorized")
        {
            Self::Unauthenticated
        } else if t.contains("rate limit") || t.contains("429") {
            Self::RateLimited
        } else if t.contains("403")
            || t.contains("forbidden")
            || t.contains("not permitted")
            || t.contains("can't access this repository")
        {
            Self::Forbidden
        } else if t.contains("404") || t.contains("not found") {
            Self::NotFound
        } else {
            Self::Failed
        }
    }
}

/// A host failure: its reason and the message the reader sees.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ForgeError {
    pub reason: ForgeErrorReason,
    pub message: String,
}

impl ForgeError {
    pub fn new(reason: ForgeErrorReason, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::new(ForgeErrorReason::Failed, message)
    }

    /// A failure whose reason is read from its text.
    pub fn from_text(message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            reason: ForgeErrorReason::classify(&message),
            message,
        }
    }
}

impl From<ForgeError> for String {
    fn from(e: ForgeError) -> Self {
        e.message
    }
}

/// The operations of a source-control host's change requests. Errors are the message a reader
/// sees; [`ForgeErrorReason::classify`] recovers the reason. Optional operations (those a
/// [`Capabilities`] flag guards) answer an "unsupported" refusal unless a host has them.
#[allow(unused_variables, clippy::too_many_arguments)]
pub trait Forge: Send + Sync {
    fn kind(&self) -> ForgeKind;
    /// The checkout the host's command line runs in.
    fn cwd(&self) -> &Path;
    /// The command line tool's binary, `None` when it is not installed.
    fn binary(&self) -> Option<&Path>;

    fn capabilities(&self) -> Capabilities {
        self.kind().capabilities()
    }

    fn unsupported(&self, what: &str) -> String {
        format!("{} does not support this ({what}).", self.kind().label())
    }

    fn check_auth(&self, host: &str) -> Result<(), String> {
        Err(self.unsupported("check_auth"))
    }
    fn login(&self, host: &str) -> Result<String, String> {
        Err(self.unsupported("login"))
    }
    fn default_branch(&self, host: &str, repo: &str) -> Result<Option<String>, String> {
        Err(self.unsupported("default_branch"))
    }
    fn pull_requests(
        &self,
        host: &str,
        repo: &str,
        head: &str,
        open_only: bool,
    ) -> Result<Vec<PullRequest>, String> {
        Err(self.unsupported("pull_requests"))
    }
    fn pull_request(&self, host: &str, repo: &str, number: u64) -> Result<PullRequest, String> {
        Err(self.unsupported("pull_request"))
    }
    fn pr_detail(&self, host: &str, repo: &str, number: u64) -> Result<PrDetail, String> {
        Err(self.unsupported("pr_detail"))
    }
    fn watch_read(&self, host: &str, repo: &str, number: u64) -> Result<WatchRead, String> {
        Err(self.unsupported("watch_read"))
    }
    fn remarks(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        since: i64,
    ) -> Result<Vec<Remark>, String> {
        Err(self.unsupported("remarks"))
    }
    fn page_search(&self, host: &str, input: &SearchInput<'_>) -> Result<SearchOut, String> {
        Err(self.unsupported("page_search"))
    }
    fn page_detail(&self, host: &str, repo: &str, number: u64) -> Result<Detail, String> {
        Err(self.unsupported("page_detail"))
    }
    fn page_activity(&self, host: &str, repo: &str, number: u64) -> Result<Activity, String> {
        Err(self.unsupported("page_activity"))
    }
    fn pr_view(&self, host: &str, repo: &str, number: u64) -> Result<PrView, String> {
        Err(self.unsupported("pr_view"))
    }
    fn search_pull_requests(
        &self,
        host: &str,
        repo: &str,
        state: &str,
        involvement: &str,
        query: Option<&str>,
        limit: u64,
        after: Option<&str>,
    ) -> Result<PrPage, String> {
        Err(self.unsupported("search_pull_requests"))
    }
    fn review_threads(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<ReviewThread>, bool), String> {
        Err(self.unsupported("review_threads"))
    }
    fn thread_comments(
        &self,
        host: &str,
        thread_id: &str,
        after: &str,
    ) -> Result<(Vec<ThreadComment>, Option<String>), String> {
        Err(self.unsupported("thread_comments"))
    }
    fn pr_diff(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        cursor: Option<&str>,
    ) -> Result<DiffPage, String> {
        Err(self.unsupported("pr_diff"))
    }
    fn edit_pull_request(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        title: Option<&str>,
        body: Option<&str>,
    ) -> Result<(), String> {
        Err(self.unsupported("edit_pull_request"))
    }
    fn set_labels(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        labels: &[String],
        applied: bool,
    ) -> Result<(), String> {
        Err(self.unsupported("set_labels"))
    }
    fn request_reviewers(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        names: &[String],
    ) -> Result<(), String> {
        Err(self.unsupported("request_reviewers"))
    }
    fn remove_reviewers(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        logins: &[String],
    ) -> Result<(), String> {
        Err(self.unsupported("remove_reviewers"))
    }
    fn repo_labels(&self, host: &str, repo: &str) -> Result<Vec<(String, Option<String>)>, String> {
        Err(self.unsupported("repo_labels"))
    }
    fn reviewer_candidates(&self, host: &str, repo: &str) -> Result<Vec<String>, String> {
        Err(self.unsupported("reviewer_candidates"))
    }
    fn author_candidates(
        &self,
        host: &str,
        repo: &str,
        query: &str,
    ) -> Result<Vec<String>, String> {
        Err(self.unsupported("author_candidates"))
    }
    fn reactions(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        subject: Option<&str>,
        viewer: &str,
    ) -> Result<Vec<Reaction>, String> {
        Err(self.unsupported("reactions"))
    }
    fn set_reaction(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        subject: Option<&str>,
        content: &str,
        on: bool,
        viewer: &str,
    ) -> Result<(), String> {
        Err(self.unsupported("set_reaction"))
    }
    fn set_maintainer_edits(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        allow: bool,
    ) -> Result<(), String> {
        Err(self.unsupported("set_maintainer_edits"))
    }
    fn set_ready(&self, host: &str, repo: &str, number: u64, ready: bool) -> Result<(), String> {
        Err(self.unsupported("set_ready"))
    }
    fn set_open(&self, host: &str, repo: &str, number: u64, open: bool) -> Result<(), String> {
        Err(self.unsupported("set_open"))
    }
    fn comment(&self, host: &str, repo: &str, number: u64, body: &str) -> Result<(), String> {
        Err(self.unsupported("comment"))
    }
    fn reply_to_thread(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        thread_id: &str,
        body: &str,
    ) -> Result<(), String> {
        Err(self.unsupported("reply_to_thread"))
    }
    fn set_thread_resolved(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        thread_id: &str,
        resolved: bool,
    ) -> Result<(), String> {
        Err(self.unsupported("set_thread_resolved"))
    }
    fn submit_review(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        verdict: &str,
        body: &str,
        comments: &[LineComment],
        expected_head_sha: Option<&str>,
    ) -> Result<(), String> {
        Err(self.unsupported("submit_review"))
    }
    fn stack_of(&self, host: &str, repo: &str, number: u64) -> Result<Option<Stack>, String> {
        Err(self.unsupported("stack_of"))
    }
    fn merge_pull_request(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        req: &MergeRequest,
    ) -> Result<(), String> {
        Err(self.unsupported("merge_pull_request"))
    }
    fn check_logs(
        &self,
        host: &str,
        repo: &str,
        checks: &[CheckRef],
        tail_lines: usize,
    ) -> Result<Vec<CheckLog>, String> {
        Err(self.unsupported("check_logs"))
    }
    fn rerun_checks(&self, host: &str, repo: &str, checks: &[CheckRef]) -> Vec<CheckRerun> {
        let detail = self.unsupported("rerun_checks");
        checks
            .iter()
            .map(|c| CheckRerun {
                name: c.name.clone(),
                rerun: false,
                detail: Some(detail.clone()),
            })
            .collect()
    }
    fn conversation_capped(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<Remark>, bool), String> {
        Err(self.unsupported("conversation_capped"))
    }
    fn open_pull_request(
        &self,
        host: &str,
        repo: &str,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<PullRequest, String> {
        Err(self.unsupported("open_pull_request"))
    }
    fn approve_workflows(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        expected_head: &str,
    ) -> Result<usize, String> {
        Err(self.unsupported("approve_workflows"))
    }
    fn update_branch(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        expected_head: &str,
        rebase: bool,
    ) -> Result<(), String> {
        Err(self.unsupported("update_branch"))
    }
    fn disable_auto_merge(&self, host: &str, repo: &str, number: u64) -> Result<(), String> {
        Err(self.unsupported("disable_auto_merge"))
    }
    fn revert_pull_request(&self, host: &str, repo: &str, number: u64) -> Result<(), String> {
        Err(self.unsupported("revert_pull_request"))
    }
    fn delete_branch(&self, host: &str, repo: &str, number: u64) -> Result<(), String> {
        Err(self.unsupported("delete_branch"))
    }
    /// One page of the reports left on a change request's commit.
    fn artifacts(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        page: u64,
        head: Option<&str>,
    ) -> Result<crate::github_page::Artifacts, String> {
        Err(self.unsupported("artifacts"))
    }
    fn files_viewed(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<BTreeMap<String, String>, String> {
        Err(self.unsupported("files_viewed"))
    }
    fn set_file_viewed(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        path: &str,
        viewed: bool,
    ) -> Result<(), String> {
        Err(self.unsupported("set_file_viewed"))
    }
    fn rebase_stack(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        stack_number: u64,
        pinned: &[(u64, String)],
        remote_url: &str,
        scratch: &Path,
    ) -> Result<usize, String> {
        Err(self.unsupported("rebase_stack"))
    }
    fn create_pull_request(
        &self,
        host: &str,
        repo: &str,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
    ) -> Result<PullRequest, String> {
        Err(self.unsupported("create_pull_request"))
    }
    fn create_repository(
        &self,
        host: &str,
        owner: &str,
        name: &str,
        private: bool,
    ) -> Result<NewRepository, String> {
        Err(self.unsupported("create_repository"))
    }
    /// The namespaces a new repository can be created in (GitLab's user and groups).
    fn publish_namespaces(&self, host: &str) -> Result<Vec<String>, String> {
        Err(self.unsupported("publish_namespaces"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_classify_into_t3_reasons() {
        let cases = [
            (GITLAB_MISSING_TOOL, ForgeErrorReason::MissingTool),
            (crate::github::NO_CREDENTIAL, ForgeErrorReason::MissingTool),
            (GITLAB_NOT_AUTHENTICATED, ForgeErrorReason::Unauthenticated),
            (
                crate::github::NOT_AUTHENTICATED,
                ForgeErrorReason::Unauthenticated,
            ),
            (BITBUCKET_UNAUTHENTICATED, ForgeErrorReason::Unauthenticated),
            (BITBUCKET_REJECTED, ForgeErrorReason::Unauthenticated),
            (
                "Your Bitbucket token can't access this repository or action.",
                ForgeErrorReason::Forbidden,
            ),
            (crate::github::RATE_LIMITED, ForgeErrorReason::RateLimited),
            ("HTTP 403: Forbidden", ForgeErrorReason::Forbidden),
            ("404 Not Found", ForgeErrorReason::NotFound),
            ("something broke", ForgeErrorReason::Failed),
        ];
        for (text, reason) in cases {
            assert_eq!(ForgeError::from_text(text).reason, reason, "{text}");
        }
        assert_eq!(ForgeErrorReason::RateLimited.key(), "rate-limited");
    }

    #[test]
    fn hosts_word_their_change_requests() {
        assert_eq!(ForgeKind::GitHub.change_request().short, "PR");
        assert_eq!(ForgeKind::GitLab.change_request().singular, "merge request");
        assert_eq!(ForgeKind::GitLab.change_request().sigil, "!");
        assert_eq!(
            ForgeKind::GitLab.change_request_path(7),
            "-/merge_requests/7"
        );
        assert_eq!(ForgeKind::GitHub.checkout_command(7), "gh pr checkout 7");
    }

    #[test]
    fn gitlab_lacks_what_t3_says_it_lacks() {
        let c = Capabilities::gitlab();
        assert!(c.merge && c.auto_merge && c.revert && c.reactions);
        assert!(!c.update_branch_merge && !c.approve_workflows && !c.stacks);
        assert_eq!(c.viewed_files, ViewedFiles::Environment);
        assert_eq!(Capabilities::github().viewed_files, ViewedFiles::Host);
    }
}
