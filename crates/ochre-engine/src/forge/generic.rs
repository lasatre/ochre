//! What the hosts that are not GitHub or GitLab have in common. A host answers a handful of
//! primitives ([`Host`]: list, get, checks, comments, diff, and the writes it has); [`Generic`]
//! derives the page, list rows, detail, watch and view reads from them, so each host's code is
//! its own routes and JSON shapes (T3's per-host `*PullRequestJson.ts`) and nothing else.

use std::path::Path;

use crate::github::{
    CheckStatus, Mergeability as WatchMergeability, NewRepository, PrDetail, PrState, PullRequest,
    Remark, WatchCheck, WatchRead,
};
use crate::github_page::{
    Activity, CommitRow, Detail, MergeMethods, Permissions, SearchInput, SearchOut,
};
use crate::github_pr::{
    CheckLog, CheckRef, CheckRerun, DiffPage, LineComment, MergeRequest, PrPage, PrRow, PrView,
    Reaction, ReviewThread, Stack, ThreadComment,
};
use crate::pr_page::{
    Actor, ChecksState, Involvement, Label, ListEntry, ListState, Mergeability, ReviewDecision,
};

use super::{Capabilities, Forge, ForgeKind};

const DIFF_MAX_BYTES: usize = 8 * 1024 * 1024;

/// A change request as a host's JSON reduces to it.
#[derive(Clone, Debug)]
pub struct Cr {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub url: String,
    pub author: Option<Actor>,
    pub state: PrState,
    pub is_draft: bool,
    pub base_branch: String,
    pub head_branch: String,
    /// The repository the head branch lives in, when it is not the base's.
    pub head_repository: Option<String>,
    pub head_sha: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub merged_at: Option<String>,
    pub closed_at: Option<String>,
    pub merged_by: Option<Actor>,
    pub reviewers: Vec<Actor>,
    pub labels: Vec<Label>,
    pub mergeability: Mergeability,
    pub additions: u64,
    pub deletions: u64,
    pub changed_files: u64,
    pub comment_count: u64,
    pub merge_commit_sha: Option<String>,
    pub behind_by: Option<u64>,
    pub auto_merge: bool,
    pub auto_merge_method: Option<String>,
    pub rebase_required: Option<bool>,
    /// Who approved (for the list row's review decision).
    pub approvals: u64,
    pub changes_requested: bool,
}

impl Cr {
    pub fn blank(number: u64) -> Self {
        Self {
            number,
            title: String::new(),
            body: String::new(),
            url: String::new(),
            author: None,
            state: PrState::Open,
            is_draft: false,
            base_branch: String::new(),
            head_branch: String::new(),
            head_repository: None,
            head_sha: None,
            created_at: String::new(),
            updated_at: String::new(),
            merged_at: None,
            closed_at: None,
            merged_by: None,
            reviewers: vec![],
            labels: vec![],
            mergeability: Mergeability::Unknown,
            additions: 0,
            deletions: 0,
            changed_files: 0,
            comment_count: 0,
            merge_commit_sha: None,
            behind_by: None,
            auto_merge: false,
            auto_merge_method: None,
            rebase_required: None,
            approvals: 0,
            changes_requested: false,
        }
    }

    pub fn summary(&self) -> PullRequest {
        let millis = |t: &str| {
            chrono::DateTime::parse_from_rfc3339(t)
                .ok()
                .map(|d| d.timestamp_millis())
        };
        PullRequest {
            number: self.number,
            title: self.title.clone(),
            url: self.url.clone(),
            base_ref: self.base_branch.clone(),
            head_ref: self.head_branch.clone(),
            state: self.state,
            is_draft: self.is_draft,
            head_sha: self.head_sha.clone().unwrap_or_default(),
            closed_at: match self.state {
                PrState::Merged => self
                    .merged_at
                    .as_deref()
                    .and_then(millis)
                    .or_else(|| self.closed_at.as_deref().and_then(millis)),
                PrState::Closed => self
                    .closed_at
                    .as_deref()
                    .and_then(millis)
                    .or_else(|| millis(&self.updated_at)),
                PrState::Open => None,
            },
        }
    }
}

/// What a list asks of a host.
#[derive(Clone, Debug)]
pub struct ListQuery<'a> {
    pub state: ListState,
    pub author: Option<&'a str>,
    pub reviewer: Option<&'a str>,
    pub text: Option<&'a str>,
    pub head_branch: Option<&'a str>,
    pub labels: Vec<String>,
    /// 1-based.
    pub page: u64,
    pub limit: u64,
}

impl ListQuery<'_> {
    pub fn plain(state: ListState, limit: u64) -> ListQuery<'static> {
        ListQuery {
            state,
            author: None,
            reviewer: None,
            text: None,
            head_branch: None,
            labels: vec![],
            page: 1,
            limit,
        }
    }
}

/// The writes a host may have, with the `Forge` trait's signatures. Passed to a macro so the
/// host-side defaults and the forwarding impl come from one list.
macro_rules! writes {
    ($m:ident) => {
        $m! {
            fn edit_pull_request(host: &str, repo: &str, number: u64, title: Option<&str>, body: Option<&str>) -> Result<(), String>;
            fn set_labels(host: &str, repo: &str, number: u64, labels: &[String], applied: bool) -> Result<(), String>;
            fn request_reviewers(host: &str, repo: &str, number: u64, names: &[String]) -> Result<(), String>;
            fn remove_reviewers(host: &str, repo: &str, number: u64, logins: &[String]) -> Result<(), String>;
            fn repo_labels(host: &str, repo: &str) -> Result<Vec<(String, Option<String>)>, String>;
            fn reviewer_candidates(host: &str, repo: &str) -> Result<Vec<String>, String>;
            fn author_candidates(host: &str, repo: &str, query: &str) -> Result<Vec<String>, String>;
            fn reactions(host: &str, repo: &str, number: u64, subject: Option<&str>, viewer: &str) -> Result<Vec<Reaction>, String>;
            fn set_reaction(host: &str, repo: &str, number: u64, subject: Option<&str>, content: &str, on: bool, viewer: &str) -> Result<(), String>;
            fn set_maintainer_edits(host: &str, repo: &str, number: u64, allow: bool) -> Result<(), String>;
            fn set_ready(host: &str, repo: &str, number: u64, ready: bool) -> Result<(), String>;
            fn set_open(host: &str, repo: &str, number: u64, open: bool) -> Result<(), String>;
            fn comment(host: &str, repo: &str, number: u64, body: &str) -> Result<(), String>;
            fn reply_to_thread(host: &str, repo: &str, number: u64, thread_id: &str, body: &str) -> Result<(), String>;
            fn set_thread_resolved(host: &str, repo: &str, number: u64, thread_id: &str, resolved: bool) -> Result<(), String>;
            fn submit_review(host: &str, repo: &str, number: u64, verdict: &str, body: &str, comments: &[LineComment], expected_head_sha: Option<&str>) -> Result<(), String>;
            fn merge_pull_request(host: &str, repo: &str, number: u64, req: &MergeRequest) -> Result<(), String>;
            fn check_logs(host: &str, repo: &str, checks: &[CheckRef], tail_lines: usize) -> Result<Vec<CheckLog>, String>;
            fn open_pull_request(host: &str, repo: &str, base: &str, head: &str, title: &str, body: &str, draft: bool) -> Result<PullRequest, String>;
            fn approve_workflows(host: &str, repo: &str, number: u64, expected_head: &str) -> Result<usize, String>;
            fn update_branch(host: &str, repo: &str, number: u64, expected_head: &str, rebase: bool) -> Result<(), String>;
            fn disable_auto_merge(host: &str, repo: &str, number: u64) -> Result<(), String>;
            fn revert_pull_request(host: &str, repo: &str, number: u64) -> Result<(), String>;
            fn delete_branch(host: &str, repo: &str, number: u64) -> Result<(), String>;
            fn create_pull_request(host: &str, repo: &str, base: &str, head: &str, title: &str, body: &str) -> Result<PullRequest, String>;
            fn create_repository(host: &str, owner: &str, name: &str, private: bool) -> Result<NewRepository, String>;
        }
    };
}

macro_rules! host_defaults {
    ($(fn $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
        $(
            #[allow(unused_variables)]
            fn $name(&self, $($arg: $ty),*) -> $ret {
                Err(self.unsupported(stringify!($name)))
            }
        )*
    };
}

macro_rules! forward {
    ($(fn $name:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
        $(
            fn $name(&self, $($arg: $ty),*) -> $ret {
                self.0.$name($($arg),*)
            }
        )*
    };
}

/// Whether a change request without a head repository comes from the base repository. On the
/// other hosts it comes from a fork that was deleted.
fn names_only_forks(kind: ForgeKind) -> bool {
    matches!(
        kind,
        ForgeKind::Azure | ForgeKind::GitCafe | ForgeKind::Origin | ForgeKind::TanStack
    )
}

/// A host's primitives.
#[allow(unused_variables, clippy::too_many_arguments)]
pub trait Host: Send + Sync {
    fn kind(&self) -> ForgeKind;
    fn cwd(&self) -> &Path;
    fn binary(&self) -> Option<&Path> {
        None
    }
    fn capabilities(&self) -> Capabilities {
        self.kind().capabilities()
    }
    fn unsupported(&self, what: &str) -> String {
        format!("{} does not support this ({what}).", self.kind().label())
    }

    fn check_auth(&self, host: &str) -> Result<(), String>;
    fn viewer(&self, host: &str) -> Result<String, String>;
    fn default_branch(&self, host: &str, repo: &str) -> Result<Option<String>, String>;
    /// One page, and whether another follows.
    fn list(&self, host: &str, repo: &str, q: &ListQuery<'_>) -> Result<(Vec<Cr>, bool), String>;
    fn get(&self, host: &str, repo: &str, number: u64) -> Result<Cr, String>;
    /// The head's checks, and whether the list is known to be incomplete.
    fn checks(&self, host: &str, repo: &str, cr: &Cr) -> Result<(Vec<WatchCheck>, bool), String> {
        Ok((vec![], false))
    }
    /// The conversation's comments and reviews, oldest first, and whether more were left.
    fn remarks(&self, host: &str, repo: &str, number: u64) -> Result<(Vec<Remark>, bool), String> {
        Ok((vec![], false))
    }
    fn threads(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<ReviewThread>, bool), String> {
        Ok((vec![], false))
    }
    fn thread_comments(
        &self,
        host: &str,
        thread_id: &str,
        after: &str,
    ) -> Result<(Vec<ThreadComment>, Option<String>), String> {
        Err(self.unsupported("thread_comments"))
    }
    fn commits(&self, host: &str, repo: &str, number: u64) -> Result<Vec<CommitRow>, String> {
        Ok(vec![])
    }
    /// Reads only the detail view needs (Forgejo's auto-merge lives in the timeline).
    fn enrich(&self, host: &str, repo: &str, cr: &mut Cr) {}
    /// Approvals as (login, verdict) pairs.
    fn verdicts(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<Vec<(String, String)>, String> {
        Ok(vec![])
    }
    fn diff(&self, host: &str, repo: &str, number: u64) -> Result<String, String>;
    fn merge_methods(&self, host: &str, repo: &str) -> MergeMethods {
        MergeMethods {
            merge: true,
            squash: true,
            rebase: true,
            auto_merge: self.capabilities().auto_merge,
            delete_branch_on_merge: false,
        }
    }
    /// The checks, and the merge methods this pull request may use: a host that keeps both in one
    /// place (Azure's branch policies) reads them once.
    #[allow(clippy::type_complexity)]
    fn checks_and_merge_methods(
        &self,
        host: &str,
        repo: &str,
        cr: &Cr,
    ) -> (Result<(Vec<WatchCheck>, bool), String>, MergeMethods) {
        (self.checks(host, repo, cr), self.merge_methods(host, repo))
    }
    /// Whether the signed-in account can write to the repository.
    fn can_write(&self, host: &str, repo: &str) -> bool {
        true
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

    writes!(host_defaults);
}

/// A [`Host`] as a [`Forge`].
pub struct Generic<H>(pub H);

fn review_decision(cr: &Cr) -> Option<ReviewDecision> {
    if cr.changes_requested {
        Some(ReviewDecision::ChangesRequested)
    } else if cr.approvals > 0 {
        Some(ReviewDecision::Approved)
    } else if !cr.reviewers.is_empty() {
        Some(ReviewDecision::ReviewRequired)
    } else {
        None
    }
}

/// The overall state of a list of checks, as the list row shows it.
pub fn checks_state(checks: &[WatchCheck]) -> Option<ChecksState> {
    if checks.is_empty() {
        return None;
    }
    if checks
        .iter()
        .any(|c| matches!(c.status, CheckStatus::Failure | CheckStatus::Cancelled))
    {
        Some(ChecksState::Failing)
    } else if checks.iter().any(|c| c.status == CheckStatus::Pending) {
        Some(ChecksState::Pending)
    } else {
        Some(ChecksState::Passing)
    }
}

fn watch_mergeability(m: Mergeability) -> WatchMergeability {
    match m {
        Mergeability::Conflicting => WatchMergeability::Conflicting,
        Mergeability::Unknown => WatchMergeability::Unknown,
        Mergeability::Mergeable => WatchMergeability::Clean,
    }
}

fn mergeability_word(m: Mergeability) -> &'static str {
    match m {
        Mergeability::Conflicting => "conflicting",
        Mergeability::Unknown => "unknown",
        Mergeability::Mergeable => "mergeable",
    }
}

/// Added and removed lines of each file in a unified diff, by new path.
pub fn diff_files(patch: &str) -> Vec<(String, u64, u64)> {
    let mut files: Vec<(String, u64, u64)> = vec![];
    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let path = rest
                .rsplit_once(" b/")
                .map_or(rest, |(_, p)| p)
                .trim()
                .to_owned();
            files.push((path, 0, 0));
        } else if let Some(file) = files.last_mut() {
            if line.starts_with("+++") || line.starts_with("---") {
                continue;
            }
            if line.starts_with('+') {
                file.1 += 1;
            } else if line.starts_with('-') {
                file.2 += 1;
            }
        }
    }
    files
}

impl<H: Host> Generic<H> {
    fn all_open(&self, host: &str, repo: &str, number: u64) -> Result<Cr, String> {
        self.0.get(host, repo, number)
    }

    fn full(&self, host: &str, repo: &str, number: u64) -> Result<Cr, String> {
        let mut cr = self.0.get(host, repo, number)?;
        self.0.enrich(host, repo, &mut cr);
        Ok(cr)
    }

    fn remarks_of(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        since: i64,
    ) -> Result<(Vec<Remark>, bool), String> {
        let (all, capped) = self.0.remarks(host, repo, number)?;
        let floor = since - 1_000;
        Ok((
            all.into_iter()
                .filter(|r| r.created_at >= floor || r.edited_at.is_some_and(|e| e >= floor))
                .collect(),
            capped,
        ))
    }
}

impl<H: Host> Forge for Generic<H> {
    fn kind(&self) -> ForgeKind {
        self.0.kind()
    }

    fn cwd(&self) -> &Path {
        self.0.cwd()
    }

    fn binary(&self) -> Option<&Path> {
        self.0.binary()
    }

    fn capabilities(&self) -> Capabilities {
        self.0.capabilities()
    }

    fn unsupported(&self, what: &str) -> String {
        self.0.unsupported(what)
    }

    fn check_auth(&self, host: &str) -> Result<(), String> {
        self.0.check_auth(host)
    }

    fn login(&self, host: &str) -> Result<String, String> {
        self.0.viewer(host)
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
        let branch = head.split_once(':').map_or(head, |(_, b)| b);
        let mut q = ListQuery::plain(
            if open_only {
                ListState::Open
            } else {
                ListState::All
            },
            10,
        );
        q.head_branch = Some(branch);
        let (list, _) = self.0.list(host, repo, &q)?;
        Ok(list
            .iter()
            .filter(|c| c.head_branch == branch)
            .map(Cr::summary)
            .collect())
    }

    fn pull_request(&self, host: &str, repo: &str, number: u64) -> Result<PullRequest, String> {
        Ok(self.all_open(host, repo, number)?.summary())
    }

    fn pr_detail(&self, host: &str, repo: &str, number: u64) -> Result<PrDetail, String> {
        let cr = self.all_open(host, repo, number)?;
        let patch = self.0.diff(host, repo, number).unwrap_or_default();
        let files = diff_files(&patch);
        let checks = self
            .0
            .checks(host, repo, &cr)
            .map(|c| c.0)
            .unwrap_or_default();
        Ok(PrDetail {
            additions: files.iter().map(|f| f.1).sum(),
            deletions: files.iter().map(|f| f.2).sum(),
            changed_files: files.len() as u64,
            conflicting: cr.mergeability == Mergeability::Conflicting,
            files,
            checks: checks.iter().map(|c| c.status).collect(),
        })
    }

    fn watch_read(&self, host: &str, repo: &str, number: u64) -> Result<WatchRead, String> {
        let cr = self.all_open(host, repo, number)?;
        let (checks, _) = self.0.checks(host, repo, &cr)?;
        Ok(WatchRead {
            state: cr.state,
            title: cr.title.clone(),
            base_branch: cr.base_branch.clone(),
            head_sha: cr.head_sha.clone(),
            checks,
            mergeability: watch_mergeability(cr.mergeability),
            rebase_required: cr.rebase_required,
            author: cr.author.as_ref().map(|a| a.login.clone()),
            merged_by: cr.merged_by.as_ref().map(|a| a.login.clone()),
            merge_commit_sha: cr.merge_commit_sha.clone(),
        })
    }

    fn remarks(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        since: i64,
    ) -> Result<Vec<Remark>, String> {
        Ok(self.remarks_of(host, repo, number, since)?.0)
    }

    fn conversation_capped(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<Remark>, bool), String> {
        let (mut all, capped) = self.0.remarks(host, repo, number)?;
        all.sort_by_key(|r| r.created_at);
        Ok((all, capped))
    }

    fn pr_view(&self, host: &str, repo: &str, number: u64) -> Result<PrView, String> {
        let cr = self.full(host, repo, number)?;
        let (checks, checks_incomplete) = self
            .0
            .checks(host, repo, &cr)
            .unwrap_or_else(|_| (vec![], true));
        Ok(PrView {
            number,
            title: cr.title.clone(),
            url: cr.url.clone(),
            state: cr.state,
            is_draft: cr.is_draft,
            author: cr.author.as_ref().map(|a| a.login.clone()),
            head_branch: cr.head_branch.clone(),
            base_branch: cr.base_branch.clone(),
            head_sha: cr.head_sha.clone(),
            mergeability: mergeability_word(cr.mergeability),
            behind_by: cr.behind_by,
            auto_merge_enabled: self.0.capabilities().auto_merge.then_some(cr.auto_merge),
            body: cr.body.clone(),
            checks,
            checks_incomplete,
        })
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
        let viewer = self.0.viewer(host).unwrap_or_default();
        let page: u64 = after.and_then(|a| a.parse().ok()).unwrap_or(1);
        let limit = limit.clamp(1, 100);
        let mut q = ListQuery::plain(
            match state {
                "open" => ListState::Open,
                "merged" => ListState::Merged,
                "closed" => ListState::Closed,
                _ => ListState::All,
            },
            limit,
        );
        q.page = page;
        q.text = query.map(str::trim).filter(|t| !t.is_empty());
        match involvement {
            "authored" => q.author = Some(&viewer),
            "reviewing" => q.reviewer = Some(&viewer),
            _ => {}
        }
        let (list, more) = self.0.list(host, repo, &q)?;
        let rows = list
            .iter()
            .map(|c| PrRow {
                number: c.number,
                title: c.title.clone(),
                url: c.url.clone(),
                author: c.author.as_ref().map(|a| a.login.clone()),
                head_branch: c.head_branch.clone(),
                base_branch: c.base_branch.clone(),
                state: c.state,
                is_draft: c.is_draft,
                review_decision: None,
                checks_state: None,
                updated_at: c.updated_at.clone(),
            })
            .collect();
        Ok(PrPage {
            rows,
            next_cursor: more.then(|| (page + 1).to_string()),
            truncated: false,
        })
    }

    fn page_search(&self, host: &str, input: &SearchInput<'_>) -> Result<SearchOut, String> {
        let page: u64 = input.after.and_then(|a| a.parse().ok()).unwrap_or(1);
        let first = input.first.clamp(1, 100);
        let mut entries = vec![];
        let mut more = false;
        for repo in input.repos {
            let mut q = ListQuery::plain(input.state, first);
            q.page = page;
            let author = input
                .filters
                .author
                .as_deref()
                .map(|a| crate::pr_page::resolve_author(a, Some(input.viewer)));
            match input.involvement {
                Involvement::Authored => q.author = Some(input.viewer),
                Involvement::Reviewing => q.reviewer = Some(input.viewer),
                Involvement::All => {}
            }
            if let Some(a) = &author {
                q.author = Some(a);
            }
            let text = input.text.trim();
            q.text = (!text.is_empty()).then_some(text);
            q.labels = input.filters.labels.iter().flatten().cloned().collect();
            let (list, has_more) = self.0.list(host, repo, &q)?;
            more |= has_more;
            for c in list {
                if let Some(d) = input.filters.draft {
                    let only = d == crate::pr_page::DraftFilter::Only;
                    if c.is_draft != only {
                        continue;
                    }
                }
                if c.labels.iter().any(|l| {
                    input
                        .filters
                        .excluded_labels
                        .iter()
                        .any(|x| x.eq_ignore_ascii_case(&l.name))
                }) {
                    continue;
                }
                entries.push(ListEntry {
                    project_id: String::new(),
                    project_title: String::new(),
                    host: host.to_owned(),
                    repository: repo.clone(),
                    number: c.number,
                    title: c.title.clone(),
                    url: c.url.clone(),
                    author: c.author.clone(),
                    head_branch: c.head_branch.clone(),
                    base_branch: c.base_branch.clone(),
                    state: c.state,
                    is_draft: c.is_draft,
                    mergeability: c.mergeability,
                    additions: c.additions,
                    deletions: c.deletions,
                    created_at: c.created_at.clone(),
                    updated_at: c.updated_at.clone(),
                    viewer_review_requested: c
                        .reviewers
                        .iter()
                        .any(|r| r.login.eq_ignore_ascii_case(input.viewer)),
                    labels: c.labels.clone(),
                    review_decision: review_decision(&c),
                    checks_state: None,
                });
            }
        }
        entries.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(SearchOut {
            entries,
            next_cursor: more.then(|| (page + 1).to_string()),
            truncated: false,
        })
    }

    fn page_detail(&self, host: &str, repo: &str, number: u64) -> Result<Detail, String> {
        let cr = self.full(host, repo, number)?;
        let viewer = self.0.viewer(host).ok();
        let (checks, merge_methods) = self.0.checks_and_merge_methods(host, repo, &cr);
        let (checks, checks_incomplete) = checks.unwrap_or_else(|_| (vec![], true));
        let is_author = matches!((&cr.author, &viewer), (Some(a), Some(me)) if a.login.eq_ignore_ascii_case(me));
        let commits = self
            .0
            .commits(host, repo, number)
            .map(|c| c.len() as u64)
            .unwrap_or(0);
        let caps = self.0.capabilities();
        Ok(Detail {
            forge: self.0.kind(),
            number,
            title: cr.title.clone(),
            body: cr.body.clone(),
            url: cr.url.clone(),
            author: cr.author.clone(),
            state: cr.state,
            is_draft: cr.is_draft,
            mergeability: cr.mergeability,
            additions: cr.additions,
            deletions: cr.deletions,
            changed_files: cr.changed_files,
            head_branch: cr.head_branch.clone(),
            head_repository: cr
                .head_repository
                .clone()
                .or_else(|| names_only_forks(self.0.kind()).then(|| repo.to_owned())),
            head_sha: cr.head_sha.clone(),
            base_branch: cr.base_branch.clone(),
            created_at: cr.created_at.clone(),
            updated_at: cr.updated_at.clone(),
            merged_at: cr.merged_at.clone(),
            merged_by: cr.merged_by.clone(),
            closed_at: cr.closed_at.clone(),
            reviewers: cr.reviewers.clone(),
            labels: cr.labels.clone(),
            checks,
            checks_incomplete,
            merge_methods,
            viewer,
            permissions: Permissions {
                write: self.0.can_write(host, repo),
                author: is_author,
                // Only GitHub ignores an approval without write access.
                approval_advisory: false,
            },
            behind_by: cr.behind_by,
            auto_merge_enabled: caps.auto_merge && cr.auto_merge,
            auto_merge_method: cr
                .auto_merge_method
                .clone()
                .filter(|_| caps.auto_merge && cr.auto_merge),
            workflow_approvals_required: 0,
            maintainer_can_modify: false,
            comment_count: cr.comment_count,
            commit_count: commits,
            stack: None,
        })
    }

    fn page_activity(&self, host: &str, repo: &str, number: u64) -> Result<Activity, String> {
        let (comments, _) = self.conversation_capped(host, repo, number)?;
        let (threads, threads_truncated) = self.0.threads(host, repo, number)?;
        Ok(Activity {
            comments,
            threads,
            threads_truncated,
            commits: self.0.commits(host, repo, number).unwrap_or_default(),
            verdicts: self.0.verdicts(host, repo, number).unwrap_or_default(),
        })
    }

    fn review_threads(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<ReviewThread>, bool), String> {
        self.0.threads(host, repo, number)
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
        _cursor: Option<&str>,
    ) -> Result<DiffPage, String> {
        let mut patch = self.0.diff(host, repo, number)?;
        let truncated = patch.len() > DIFF_MAX_BYTES;
        if truncated {
            let mut end = DIFF_MAX_BYTES;
            while !patch.is_char_boundary(end) {
                end -= 1;
            }
            patch.truncate(end);
        }
        Ok(DiffPage {
            patch,
            truncated,
            next_cursor: None,
        })
    }

    fn rerun_checks(&self, host: &str, repo: &str, checks: &[CheckRef]) -> Vec<CheckRerun> {
        self.0.rerun_checks(host, repo, checks)
    }

    fn stack_of(&self, _host: &str, _repo: &str, _number: u64) -> Result<Option<Stack>, String> {
        Ok(None)
    }

    fn files_viewed(
        &self,
        _host: &str,
        _repo: &str,
        _number: u64,
    ) -> Result<std::collections::BTreeMap<String, String>, String> {
        Ok(Default::default())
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

    writes!(forward);
}
