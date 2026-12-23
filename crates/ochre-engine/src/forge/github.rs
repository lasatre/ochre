//! GitHub (and GitHub Enterprise) behind the [`Forge`] seam: today's [`Gh`], unchanged.

use std::collections::BTreeMap;
use std::path::Path;

use crate::github::{Gh, NewRepository, PrDetail, PullRequest, Remark, WatchRead};
use crate::github_page::{Activity, Detail, SearchInput, SearchOut};
use crate::github_pr::{
    CheckLog, CheckRef, CheckRerun, DiffPage, LineComment, MergeRequest, PrPage, PrView, Reaction,
    ReviewThread, Stack, ThreadComment,
};

use super::{Forge, ForgeKind};

/// `gh` in a checkout.
#[derive(Clone, Debug)]
pub struct GitHubForge(pub Gh);

impl Forge for GitHubForge {
    fn kind(&self) -> ForgeKind {
        ForgeKind::GitHub
    }

    fn cwd(&self) -> &Path {
        &self.0.cwd
    }

    fn binary(&self) -> Option<&Path> {
        self.0.binary.as_deref()
    }

    fn check_auth(&self, host: &str) -> Result<(), String> {
        self.0.check_auth(host)
    }
    fn login(&self, host: &str) -> Result<String, String> {
        self.0.login(host)
    }
    fn default_branch(&self, host: &str, repo: &str) -> Result<Option<String>, String> {
        self.0.default_branch(host, repo)
    }
    fn pull_requests(
        &self,
        host: &str,
        repo: &str,
        head: &str,
        open_only: bool,
    ) -> Result<Vec<PullRequest>, String> {
        self.0.pull_requests(host, repo, head, open_only)
    }
    fn pull_request(&self, host: &str, repo: &str, number: u64) -> Result<PullRequest, String> {
        self.0.pull_request(host, repo, number)
    }
    fn pr_detail(&self, host: &str, repo: &str, number: u64) -> Result<PrDetail, String> {
        self.0.pr_detail(host, repo, number)
    }
    fn watch_read(&self, host: &str, repo: &str, number: u64) -> Result<WatchRead, String> {
        self.0.watch_read(host, repo, number)
    }
    fn remarks(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        since: i64,
    ) -> Result<Vec<Remark>, String> {
        self.0.remarks(host, repo, number, since)
    }
    fn page_search(&self, host: &str, input: &SearchInput<'_>) -> Result<SearchOut, String> {
        self.0.page_search(host, input)
    }
    fn page_detail(&self, host: &str, repo: &str, number: u64) -> Result<Detail, String> {
        self.0.page_detail(host, repo, number)
    }
    fn page_activity(&self, host: &str, repo: &str, number: u64) -> Result<Activity, String> {
        self.0.page_activity(host, repo, number)
    }
    fn pr_view(&self, host: &str, repo: &str, number: u64) -> Result<PrView, String> {
        self.0.pr_view(host, repo, number)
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
        self.0
            .search_pull_requests(host, repo, state, involvement, query, limit, after)
    }
    fn review_threads(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<ReviewThread>, bool), String> {
        self.0.review_threads(host, repo, number)
    }
    fn thread_comments(
        &self,
        host: &str,
        thread_id: &str,
        after: &str,
    ) -> Result<(Vec<ThreadComment>, Option<String>), String> {
        self.0.thread_comments(host, thread_id, after)
    }
    fn pr_diff(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        cursor: Option<&str>,
    ) -> Result<DiffPage, String> {
        self.0.pr_diff(host, repo, number, cursor)
    }
    fn edit_pull_request(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        title: Option<&str>,
        body: Option<&str>,
    ) -> Result<(), String> {
        self.0.edit_pull_request(host, repo, number, title, body)
    }
    fn set_labels(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        labels: &[String],
        applied: bool,
    ) -> Result<(), String> {
        self.0.set_labels(host, repo, number, labels, applied)
    }
    fn request_reviewers(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        names: &[String],
    ) -> Result<(), String> {
        self.0.request_reviewers(host, repo, number, names)
    }
    fn remove_reviewers(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        logins: &[String],
    ) -> Result<(), String> {
        self.0.remove_reviewers(host, repo, number, logins)
    }
    fn repo_labels(&self, host: &str, repo: &str) -> Result<Vec<(String, Option<String>)>, String> {
        self.0.repo_labels(host, repo)
    }
    fn reviewer_candidates(&self, host: &str, repo: &str) -> Result<Vec<String>, String> {
        self.0.reviewer_candidates(host, repo)
    }
    fn author_candidates(
        &self,
        host: &str,
        repo: &str,
        query: &str,
    ) -> Result<Vec<String>, String> {
        self.0.author_candidates(host, repo, query)
    }
    fn reactions(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        subject: Option<&str>,
        viewer: &str,
    ) -> Result<Vec<Reaction>, String> {
        self.0.reactions(host, repo, number, subject, viewer)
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
        self.0
            .set_reaction(host, repo, number, subject, content, on, viewer)
    }
    fn set_maintainer_edits(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        allow: bool,
    ) -> Result<(), String> {
        self.0.set_maintainer_edits(host, repo, number, allow)
    }
    fn set_ready(&self, host: &str, repo: &str, number: u64, ready: bool) -> Result<(), String> {
        self.0.set_ready(host, repo, number, ready)
    }
    fn set_open(&self, host: &str, repo: &str, number: u64, open: bool) -> Result<(), String> {
        self.0.set_open(host, repo, number, open)
    }
    fn comment(&self, host: &str, repo: &str, number: u64, body: &str) -> Result<(), String> {
        self.0.comment(host, repo, number, body)
    }
    fn reply_to_thread(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        thread_id: &str,
        body: &str,
    ) -> Result<(), String> {
        self.0.reply_to_thread(host, repo, number, thread_id, body)
    }
    fn set_thread_resolved(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        thread_id: &str,
        resolved: bool,
    ) -> Result<(), String> {
        self.0
            .set_thread_resolved(host, repo, number, thread_id, resolved)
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
        self.0.submit_review(
            host,
            repo,
            number,
            verdict,
            body,
            comments,
            expected_head_sha,
        )
    }
    fn stack_of(&self, host: &str, repo: &str, number: u64) -> Result<Option<Stack>, String> {
        self.0.stack_of(host, repo, number)
    }
    fn merge_pull_request(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        req: &MergeRequest,
    ) -> Result<(), String> {
        self.0.merge_pull_request(host, repo, number, req)
    }
    fn check_logs(
        &self,
        host: &str,
        repo: &str,
        checks: &[CheckRef],
        tail_lines: usize,
    ) -> Result<Vec<CheckLog>, String> {
        self.0.check_logs(host, repo, checks, tail_lines)
    }
    fn rerun_checks(&self, host: &str, repo: &str, checks: &[CheckRef]) -> Vec<CheckRerun> {
        self.0.rerun_checks(host, repo, checks)
    }
    fn conversation_capped(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<Remark>, bool), String> {
        self.0.conversation_capped(host, repo, number)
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
        self.0
            .open_pull_request(host, repo, base, head, title, body, draft)
    }
    fn approve_workflows(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        expected_head: &str,
    ) -> Result<usize, String> {
        self.0.approve_workflows(host, repo, number, expected_head)
    }
    fn update_branch(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        expected_head: &str,
        rebase: bool,
    ) -> Result<(), String> {
        self.0
            .update_branch(host, repo, number, expected_head, rebase)
    }
    fn disable_auto_merge(&self, host: &str, repo: &str, number: u64) -> Result<(), String> {
        self.0.disable_auto_merge(host, repo, number)
    }
    fn revert_pull_request(&self, host: &str, repo: &str, number: u64) -> Result<(), String> {
        self.0.revert_pull_request(host, repo, number)
    }
    fn delete_branch(&self, host: &str, repo: &str, number: u64) -> Result<(), String> {
        self.0.delete_branch(host, repo, number)
    }
    fn artifacts(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        page: u64,
        head: Option<&str>,
    ) -> Result<crate::github_page::Artifacts, String> {
        self.0.artifacts(host, repo, number, page, head)
    }
    fn files_viewed(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<BTreeMap<String, String>, String> {
        self.0.files_viewed(host, repo, number)
    }
    fn set_file_viewed(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        path: &str,
        viewed: bool,
    ) -> Result<(), String> {
        self.0.set_file_viewed(host, repo, number, path, viewed)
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
        self.0.rebase_stack(
            host,
            repo,
            number,
            stack_number,
            pinned,
            remote_url,
            scratch,
        )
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
        self.0
            .create_pull_request(host, repo, base, head, title, body)
    }
    fn create_repository(
        &self,
        host: &str,
        owner: &str,
        name: &str,
        private: bool,
    ) -> Result<NewRepository, String> {
        self.0.create_repository(host, owner, name, private)
    }
}
