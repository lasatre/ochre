//! What T3's pull request agent tools ask of GitHub (`packages/source-control-github`): reads,
//! review threads, edits, reviews, merges, stacks and CI logs. REST and GraphQL both go through
//! `gh api`, so `gh` keeps the sign-in.

pub use ochre_wire::github_pr::{
    REACTION_ORDER, Reaction, ReviewThread, Stack, StackLayer, ThreadComment,
};
use serde_json::{Value, json};

use crate::github::{
    CheckStatus, Gh, NOT_AUTHENTICATED, PrState, RATE_LIMITED, WatchCheck, parse_pr,
};

/// Whether `expected` names `head`: the full SHA, or a hex prefix of at least 7 characters (T3's
/// `isHeadSha`).
pub fn is_head_sha(head: &str, expected: &str) -> bool {
    let wanted = expected.to_lowercase();
    if wanted.len() >= 7 && wanted.chars().all(|c| c.is_ascii_hexdigit()) {
        head.to_lowercase().starts_with(&wanted)
    } else {
        head == expected
    }
}

pub(crate) fn split_repo(repo: &str) -> (&str, &str) {
    repo.split_once('/').unwrap_or((repo, ""))
}

/// T3's check status names.
pub fn check_status_name(s: CheckStatus) -> &'static str {
    match s {
        CheckStatus::Success => "success",
        CheckStatus::Failure => "failure",
        CheckStatus::Cancelled => "cancelled",
        CheckStatus::Pending => "pending",
        CheckStatus::ActionRequired => "action-required",
        CheckStatus::Skipped => "skipped",
        CheckStatus::Neutral => "neutral",
    }
}

pub fn state_name(s: PrState) -> &'static str {
    match s {
        PrState::Open => "open",
        PrState::Closed => "closed",
        PrState::Merged => "merged",
    }
}

/// A pull request as `pull_request_read` shows it.
#[derive(Clone, Debug)]
pub struct PrView {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: PrState,
    pub is_draft: bool,
    pub author: Option<String>,
    pub head_branch: String,
    pub base_branch: String,
    pub head_sha: Option<String>,
    /// `mergeable`, `conflicting` or `unknown`.
    pub mergeability: &'static str,
    pub behind_by: Option<u64>,
    pub auto_merge_enabled: Option<bool>,
    pub body: String,
    pub checks: Vec<WatchCheck>,
    /// The checks could not all be listed.
    pub checks_incomplete: bool,
}

/// Counts of a pull request's checks (T3's `checksSummary`).
pub fn checks_summary(checks: &[WatchCheck], incomplete: bool) -> Value {
    let (mut passed, mut pending, mut skipped, mut neutral) = (0, 0, 0, 0);
    let mut failed = vec![];
    for c in checks {
        match c.status {
            CheckStatus::Failure | CheckStatus::Cancelled => failed.push(c.name.clone()),
            CheckStatus::Pending | CheckStatus::ActionRequired => pending += 1,
            CheckStatus::Skipped => skipped += 1,
            CheckStatus::Neutral => neutral += 1,
            CheckStatus::Success => passed += 1,
        }
    }
    let mut v = json!({ "passed": passed, "pending": pending, "failed": failed });
    for (key, count) in [("skipped", skipped), ("neutral", neutral)] {
        if count > 0 {
            v[key] = json!(count);
        }
    }
    if incomplete {
        v["incomplete"] = json!(true);
    }
    v
}

/// One row of `pull_request_list`.
#[derive(Clone, Debug)]
pub struct PrRow {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub author: Option<String>,
    pub head_branch: String,
    pub base_branch: String,
    pub state: PrState,
    pub is_draft: bool,
    pub review_decision: Option<&'static str>,
    pub checks_state: Option<&'static str>,
    pub updated_at: String,
}

#[derive(Clone, Debug)]
pub struct PrPage {
    pub rows: Vec<PrRow>,
    pub next_cursor: Option<String>,
    /// The search holds more than GitHub lets a listing reach.
    pub truncated: bool,
}

/// A page of a pull request's diff.
#[derive(Clone, Debug)]
pub struct DiffPage {
    pub patch: String,
    pub truncated: bool,
    pub next_cursor: Option<String>,
}

/// A line comment, placed by the diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineComment {
    pub path: String,
    pub line: u64,
    pub start_line: Option<u64>,
    /// `RIGHT` (the PR's head) or `LEFT` (its base).
    pub side: &'static str,
    /// The file's name in the base, when the change renamed it.
    pub old_path: Option<String>,
    /// The number the line has on the other side, for a line that did not change.
    pub other_line: Option<u64>,
    pub body: String,
}

/// How a merge goes.
#[derive(Clone, Debug)]
pub struct MergeRequest {
    /// `merge`, `squash`, `rebase` or `fast-forward`.
    pub method: String,
    pub auto: bool,
    pub expected_head_sha: String,
    /// T3's `removeAgentCreditsOnMerge`: the commit message loses agent trailers and footers.
    pub remove_agent_credits: bool,
    /// Merge every open layer below too: the stack's number and the heads it was pinned to.
    pub stack: Option<(u64, Vec<(u64, String)>)>,
}

/// A check named for logs or a re-run.
#[derive(Clone, Debug)]
pub struct CheckRef {
    pub name: String,
    pub url: Option<String>,
}

/// What a pull request operation needs of the viewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Triage,
    Write,
    /// Write access, or having opened the pull request.
    WriteOrAuthor,
}

#[derive(Clone, Debug)]
pub struct CheckLog {
    pub name: String,
    pub url: Option<String>,
    pub log: Option<String>,
    pub truncated: bool,
    pub detail: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CheckRerun {
    pub name: String,
    pub rerun: bool,
    pub detail: Option<String>,
}

const DIFF_FULL_MAX_BYTES: usize = 8 * 1024 * 1024;
const DIFF_FILES_PAGE: usize = 100;
const REVIEW_THREAD_PAGES: usize = 10;
const CHECK_LOG_MAX_BYTES: usize = 16 * 1024 * 1024;
const LOG_TAIL_MAX_CHARS: usize = 32_000;
const REVIEWER_REQUEST_REFUSAL: &str =
    "You need write access on this repository to ask for a review.";
const LABEL_CHANGE_REFUSAL: &str =
    "You need triage access on this repository to change its labels.";
const NOT_A_JOB: &str = "This check is not a GitHub Actions job, so GitHub cannot re-run it.";
const ONE_JOB_AT_A_TIME: &str =
    "GitHub re-runs one job of a run at a time. Re-run this one after the other finishes.";

/// The job id of a GitHub Actions check run, from its run link or its job link (T3's
/// `gitHubActionsJobId`).
pub fn actions_job_id(url: Option<&str>) -> Option<String> {
    let url = url?;
    let digits = |s: &str| {
        let d: String = s.chars().take_while(char::is_ascii_digit).collect();
        let rest = &s[d.len()..];
        (!d.is_empty() && (rest.is_empty() || rest.starts_with(['/', '?', '#']))).then_some(d)
    };
    // `.../runs/<run>/job/<id>` or `.../runs/<run>/jobs/<id>`.
    let mut at = 0;
    while let Some(i) = url[at..].find("/runs/") {
        let after = &url[at + i + "/runs/".len()..];
        let run_len = after.chars().take_while(char::is_ascii_digit).count();
        if run_len > 0 {
            let rest = &after[run_len..];
            for marker in ["/jobs/", "/job/"] {
                if let Some(job) = rest.strip_prefix(marker)
                    && let Some(id) = digits(job)
                {
                    return Some(id);
                }
            }
        }
        at += i + "/runs/".len();
    }
    // `https://host/owner/name/runs/<id>`: GitHub's own check run link.
    let rest = url.strip_prefix("https://")?;
    let mut parts = rest.splitn(5, '/');
    let (_host, _owner, _name, runs, tail) = (
        parts.next()?,
        parts.next()?,
        parts.next()?,
        parts.next()?,
        parts.next()?,
    );
    (runs == "runs").then(|| digits(tail)).flatten()
}

/// The last `lines` lines of a log, where a failure usually is (T3's `tailLogLines`).
pub fn tail_log_lines(text: &str, lines: usize) -> (String, bool) {
    let trimmed = text.strip_suffix('\n').unwrap_or(text);
    let all: Vec<&str> = trimmed.split('\n').collect();
    let start = all.len().saturating_sub(lines);
    let log = all[start..].join("\n");
    if log.chars().count() <= LOG_TAIL_MAX_CHARS {
        return (log, all.len() > lines);
    }
    let skip = log.chars().count() - LOG_TAIL_MAX_CHARS;
    (log.chars().skip(skip).collect(), true)
}

pub(crate) fn rollup_checks_state(state: Option<&str>) -> Option<&'static str> {
    match state?.to_uppercase().as_str() {
        "SUCCESS" => Some("passing"),
        "FAILURE" | "ERROR" => Some("failing"),
        "PENDING" | "EXPECTED" => Some("pending"),
        _ => None,
    }
}

pub(crate) fn review_decision(value: Option<&str>, reviews: &[Value]) -> Option<&'static str> {
    let summarized = match value.map(|v| v.trim().to_uppercase()).as_deref() {
        Some("APPROVED") => Some("approved"),
        Some("CHANGES_REQUESTED") => Some("changes-requested"),
        Some("REVIEW_REQUIRED") => Some("review-required"),
        _ => None,
    };
    if matches!(summarized, Some("approved" | "changes-requested")) {
        return summarized;
    }
    let states: Vec<String> = reviews
        .iter()
        .filter(|r| r["isMinimized"] != true)
        .filter_map(|r| r["state"].as_str().map(|s| s.trim().to_uppercase()))
        .collect();
    if states.iter().any(|s| s == "CHANGES_REQUESTED") {
        return Some("changes-requested");
    }
    if summarized.is_none() && states.iter().any(|s| s == "APPROVED") {
        return Some("approved");
    }
    summarized
}

/// A search phrase GitHub cannot read as qualifiers (T3's `searchPhrase`).
pub(crate) fn search_phrase(query: &str) -> String {
    format!("\"{}\"", query.replace('\\', "\\\\").replace('"', "\\\""))
}

const SEARCH_QUERY: &str = "query PullRequestSearch($q: String!, $first: Int!, $after: String) {
  search(query: $q, type: ISSUE, first: $first, after: $after) {
    issueCount
    pageInfo { hasNextPage endCursor }
    nodes {
      ... on PullRequest {
        number title url
        author { login }
        headRefName baseRefName state isDraft reviewDecision updatedAt
        latestReviews(first: 20) { nodes { state isMinimized } }
        commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
      }
    }
  }
}";

const THREADS_QUERY: &str =
    "query ReviewThreads($owner: String!, $name: String!, $number: Int!, $after: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      reviewThreads(first: 100, after: $after) {
        pageInfo { hasNextPage endCursor }
        nodes {
          id isResolved isOutdated path line
          comments(first: 10) {
            pageInfo { hasNextPage endCursor }
            nodes { databaseId author { login } body createdAt }
          }
        }
      }
    }
  }
}";

const THREAD_COMMENTS_QUERY: &str = "query ReviewThreadComments($threadId: ID!, $after: String) {
  node(id: $threadId) {
    ... on PullRequestReviewThread {
      comments(first: 100, after: $after) {
        pageInfo { hasNextPage endCursor }
        nodes { databaseId author { login } body createdAt }
      }
    }
  }
}";

const THREAD_OWNER_QUERY: &str = "query ReviewThreadOwner($threadId: ID!) {
  node(id: $threadId) {
    ... on PullRequestReviewThread { pullRequest { number repository { nameWithOwner } } }
  }
}";

const NODE_ID_QUERY: &str =
    "query PullRequestNodeId($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) { pullRequest(number: $number) { id } }
}";

const ACTION_STATE_QUERY: &str =
    "query PullRequestActionState($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) { id headRefOid isMergeQueueEnabled mergeStateStatus }
  }
}";

fn thread_comment(v: &Value) -> ThreadComment {
    ThreadComment {
        id: v["databaseId"].as_u64(),
        author: v["author"]["login"].as_str().map(str::to_owned),
        body: v["body"].as_str().unwrap_or_default().to_owned(),
        created_at: v["createdAt"].as_str().unwrap_or_default().to_owned(),
    }
}

impl Gh {
    /// The pull request as `pull_request_read` shows it, with its checks and how far its head
    /// is behind the base.
    pub fn pr_view(&self, host: &str, repo: &str, number: u64) -> Result<PrView, String> {
        let v = self.api(host, &[&format!("repos/{repo}/pulls/{number}")])?;
        let pr = parse_pr(&v).ok_or_else(|| "GitHub returned no pull request.".to_owned())?;
        let head_sha = v["head"]["sha"].as_str().map(str::to_owned);
        let mergeability = if v["mergeable_state"].as_str() == Some("dirty")
            || v["mergeable"].as_bool() == Some(false)
        {
            "conflicting"
        } else if v["mergeable"].is_null() {
            "unknown"
        } else {
            "mergeable"
        };
        let (checks, checks_incomplete) = match &head_sha {
            Some(sha) => match self.checks_of(host, repo, sha, &pr.base_ref) {
                Ok(checks) => (checks, false),
                Err(_) => (vec![], true),
            },
            None => (vec![], false),
        };
        let behind_by = match (&head_sha, pr.state) {
            (Some(sha), PrState::Open) => self
                .api(
                    host,
                    &[&format!("repos/{repo}/compare/{}...{sha}", pr.base_ref)],
                )
                .ok()
                .and_then(|c| c["behind_by"].as_u64()),
            _ => None,
        };
        Ok(PrView {
            number: pr.number,
            title: pr.title,
            url: pr.url,
            state: pr.state,
            is_draft: pr.is_draft,
            author: v["user"]["login"].as_str().map(str::to_owned),
            head_branch: pr.head_ref,
            base_branch: pr.base_ref,
            head_sha,
            mergeability,
            behind_by,
            auto_merge_enabled: Some(!v["auto_merge"].is_null()),
            body: v["body"].as_str().unwrap_or_default().to_owned(),
            checks,
            checks_incomplete,
        })
    }

    /// The repository's pull requests, recently updated first (T3's listing search).
    #[allow(clippy::too_many_arguments)]
    pub fn search_pull_requests(
        &self,
        host: &str,
        repo: &str,
        state: &str,
        involvement: &str,
        query: Option<&str>,
        limit: u64,
        after: Option<&str>,
    ) -> Result<PrPage, String> {
        let viewer = self.login(host)?;
        let mut q = vec!["is:pr".to_owned()];
        match state {
            "open" => q.push("is:open".into()),
            "closed" => q.extend(["is:closed".into(), "is:unmerged".into()]),
            "merged" => q.push("is:merged".into()),
            _ => {}
        }
        match involvement {
            "authored" => q.push(format!("author:{viewer}")),
            "reviewing" => q.push(format!("review-requested:{viewer}")),
            _ => {}
        }
        if let Some(text) = query.map(str::trim).filter(|t| !t.is_empty()) {
            q.push(search_phrase(text));
        }
        q.push("sort:updated-desc".into());
        q.push(format!("repo:{repo}"));
        let data = self.graphql(
            host,
            SEARCH_QUERY,
            json!({ "q": q.join(" "), "first": limit.clamp(1, 100), "after": after }),
        )?;
        let search = &data["search"];
        let rows = search["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|n| n["number"].is_u64())
            .map(|n| {
                let state = match n["state"].as_str() {
                    Some("MERGED") => PrState::Merged,
                    Some("CLOSED") => PrState::Closed,
                    _ => PrState::Open,
                };
                let reviews: Vec<Value> = n["latestReviews"]["nodes"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                PrRow {
                    number: n["number"].as_u64().unwrap_or_default(),
                    title: n["title"].as_str().unwrap_or_default().to_owned(),
                    url: n["url"].as_str().unwrap_or_default().to_owned(),
                    author: n["author"]["login"].as_str().map(str::to_owned),
                    head_branch: n["headRefName"].as_str().unwrap_or_default().to_owned(),
                    base_branch: n["baseRefName"].as_str().unwrap_or_default().to_owned(),
                    state,
                    is_draft: n["isDraft"].as_bool().unwrap_or(false),
                    review_decision: review_decision(n["reviewDecision"].as_str(), &reviews),
                    checks_state: rollup_checks_state(
                        n["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"].as_str(),
                    ),
                    updated_at: n["updatedAt"].as_str().unwrap_or_default().to_owned(),
                }
            })
            .collect();
        let more = search["pageInfo"]["hasNextPage"].as_bool() == Some(true);
        let next_cursor = more
            .then(|| search["pageInfo"]["endCursor"].as_str().map(str::to_owned))
            .flatten();
        Ok(PrPage {
            rows,
            truncated: !more && search["issueCount"].as_u64().unwrap_or(0) > 1000,
            next_cursor,
        })
    }

    /// Every review thread, resolved or not; `true` when the pages ran out before the threads.
    pub fn review_threads(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<ReviewThread>, bool), String> {
        let (owner, name) = split_repo(repo);
        let mut threads = vec![];
        let mut after: Option<String> = None;
        for _ in 0..REVIEW_THREAD_PAGES {
            let data = self.graphql(
                host,
                THREADS_QUERY,
                json!({ "owner": owner, "name": name, "number": number, "after": after }),
            )?;
            let page = &data["repository"]["pullRequest"]["reviewThreads"];
            if page.is_null() {
                return Err(format!("Pull request #{number} was not found."));
            }
            for t in page["nodes"].as_array().into_iter().flatten() {
                threads.push(ReviewThread {
                    id: t["id"].as_str().unwrap_or_default().to_owned(),
                    path: t["path"].as_str().unwrap_or_default().to_owned(),
                    line: t["line"].as_u64(),
                    is_resolved: t["isResolved"].as_bool().unwrap_or(false),
                    is_outdated: t["isOutdated"].as_bool().unwrap_or(false),
                    comments: t["comments"]["nodes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(thread_comment)
                        .collect(),
                    next_comments_cursor: (t["comments"]["pageInfo"]["hasNextPage"] == true)
                        .then(|| {
                            t["comments"]["pageInfo"]["endCursor"]
                                .as_str()
                                .map(str::to_owned)
                        })
                        .flatten(),
                });
            }
            if page["pageInfo"]["hasNextPage"] != true {
                return Ok((threads, false));
            }
            after = page["pageInfo"]["endCursor"].as_str().map(str::to_owned);
            if after.is_none() {
                return Ok((threads, false));
            }
        }
        Ok((threads, true))
    }

    /// The comments of one thread past `after`, and where the next page begins.
    pub fn thread_comments(
        &self,
        host: &str,
        thread_id: &str,
        after: &str,
    ) -> Result<(Vec<ThreadComment>, Option<String>), String> {
        let data = self.graphql(
            host,
            THREAD_COMMENTS_QUERY,
            json!({ "threadId": thread_id, "after": after }),
        )?;
        let page = &data["node"]["comments"];
        let comments = page["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(thread_comment)
            .collect();
        let next = (page["pageInfo"]["hasNextPage"] == true)
            .then(|| page["pageInfo"]["endCursor"].as_str().map(str::to_owned))
            .flatten();
        Ok((comments, next))
    }

    /// The pull request's diff: the whole patch, or its changed files a page at a time when it
    /// is too big for one answer (T3's `getPullRequestDiff`).
    pub fn pr_diff(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        cursor: Option<&str>,
    ) -> Result<DiffPage, String> {
        if let Some(cursor) = cursor {
            let page = cursor
                .parse::<u64>()
                .ok()
                .filter(|p| (1..=9_999_999).contains(p))
                .ok_or("This diff cursor is not from this tool.")?;
            return self.diff_files_page(host, repo, number, page);
        }
        let path = format!("repos/{repo}/pulls/{number}");
        match self.api_text(host, &["-H", "Accept: application/vnd.github.diff", &path]) {
            Ok(patch) if patch.len() <= DIFF_FULL_MAX_BYTES => Ok(DiffPage {
                patch,
                truncated: false,
                next_cursor: None,
            }),
            Ok(_) => self.diff_files_page(host, repo, number, 1),
            // Above 300 changed files GitHub refuses the whole diff; the files API pages it.
            Err(error) => self
                .diff_files_page(host, repo, number, 1)
                .map_err(|_| error),
        }
    }

    fn diff_files_page(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        page: u64,
    ) -> Result<DiffPage, String> {
        let files = self.api(
            host,
            &[&format!(
                "repos/{repo}/pulls/{number}/files?per_page={DIFF_FILES_PAGE}&page={page}"
            )],
        )?;
        let list = files.as_array().cloned().unwrap_or_default();
        let mut patch = String::new();
        for f in &list {
            let new = f["filename"].as_str().unwrap_or_default();
            let old = f["previous_filename"].as_str().unwrap_or(new);
            patch.push_str(&format!("diff --git a/{old} b/{new}\n"));
            match f["patch"].as_str() {
                Some(body) => {
                    let added = f["status"].as_str() == Some("added");
                    let removed = f["status"].as_str() == Some("removed");
                    if added {
                        patch.push_str("--- /dev/null\n");
                    } else {
                        patch.push_str(&format!("--- a/{old}\n"));
                    }
                    if removed {
                        patch.push_str("+++ /dev/null\n");
                    } else {
                        patch.push_str(&format!("+++ b/{new}\n"));
                    }
                    patch.push_str(body);
                    if !body.ends_with('\n') {
                        patch.push('\n');
                    }
                }
                None => patch.push_str("Binary files differ\n"),
            }
        }
        Ok(DiffPage {
            patch,
            truncated: false,
            next_cursor: (list.len() >= DIFF_FILES_PAGE).then(|| (page + 1).to_string()),
        })
    }

    /// Title and body (REST `PATCH`).
    pub fn edit_pull_request(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        title: Option<&str>,
        body: Option<&str>,
    ) -> Result<(), String> {
        let mut fields = serde_json::Map::new();
        if let Some(t) = title {
            fields.insert("title".into(), json!(t));
        }
        if let Some(b) = body {
            fields.insert("body".into(), json!(b));
        }
        self.api_json(
            host,
            "PATCH",
            &format!("repos/{repo}/pulls/{number}"),
            &Value::Object(fields),
        )
        .map(drop)
    }

    /// Adds or removes labels.
    pub fn set_labels(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        labels: &[String],
        applied: bool,
    ) -> Result<(), String> {
        self.require_access(host, repo, number, Access::Triage, LABEL_CHANGE_REFUSAL)?;
        let issue = format!("repos/{repo}/issues/{number}/labels");
        if applied {
            return self
                .api_json(host, "POST", &issue, &json!({ "labels": labels }))
                .map(drop);
        }
        for label in labels {
            let encoded = url::form_urlencoded::byte_serialize(label.as_bytes())
                .collect::<String>()
                .replace('+', "%20");
            self.run_api(host, &["-X", "DELETE", &format!("{issue}/{encoded}")], None)?;
        }
        Ok(())
    }

    /// Refuses with `refusal` when the viewer's access to the repository is below `needed`
    /// (T3 asks the host for the viewer's permissions before an action and words the refusal
    /// itself). Permissions the host does not report count as enough: GitHub decides then.
    pub(crate) fn require_access(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        needed: Access,
        refusal: &str,
    ) -> Result<(), String> {
        let Ok(repository) = self.api(host, &[&format!("repos/{repo}")]) else {
            return Ok(());
        };
        let perm = &repository["permissions"];
        if perm.is_null() {
            return Ok(());
        }
        let has = |keys: &[&str]| keys.iter().any(|k| perm[*k].as_bool() == Some(true));
        let enough = match needed {
            Access::Triage => has(&["admin", "maintain", "push", "triage"]),
            Access::Write => has(&["admin", "maintain", "push"]),
            Access::WriteOrAuthor => {
                has(&["admin", "maintain", "push"]) || self.is_author(host, repo, number)
            }
        };
        if enough {
            Ok(())
        } else {
            Err(refusal.to_owned())
        }
    }

    fn is_author(&self, host: &str, repo: &str, number: u64) -> bool {
        let (Ok(me), Ok(pr)) = (
            self.login(host),
            self.api(host, &[&format!("repos/{repo}/pulls/{number}")]),
        ) else {
            return true;
        };
        pr["user"]["login"]
            .as_str()
            .is_none_or(|a| a.eq_ignore_ascii_case(&me))
    }

    /// Requests reviews from logins, or from `org/team` teams.
    pub fn request_reviewers(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        names: &[String],
    ) -> Result<(), String> {
        self.require_access(host, repo, number, Access::Write, REVIEWER_REQUEST_REFUSAL)?;
        let candidates = self.reviewer_candidates(host, repo).ok();
        let mut users = vec![];
        let mut teams = vec![];
        for name in names {
            // A login or `org/team`, matched to the host's own spelling (T3's `reviewerNamed`).
            let name = match &candidates {
                Some(list) => list
                    .iter()
                    .find(|c| c.eq_ignore_ascii_case(name))
                    .cloned()
                    .ok_or_else(|| {
                        format!("No reviewer named {name} can be requested on this PR.")
                    })?,
                None => name.clone(),
            };
            match name.split_once('/') {
                Some((_, slug)) => teams.push(slug.to_owned()),
                None => users.push(name),
            }
        }
        self.api_json(
            host,
            "POST",
            &format!("repos/{repo}/pulls/{number}/requested_reviewers"),
            &json!({ "reviewers": users, "team_reviewers": teams }),
        )
        .map(drop)
        .map_err(|e| {
            if e.contains("collaborator") || e.contains("Not Found") || e.contains("Validation") {
                format!(
                    "No reviewer named {} can be requested on this PR.",
                    names.join(", ")
                )
            } else {
                e
            }
        })
    }

    /// Withdraws review requests from logins.
    pub fn remove_reviewers(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        logins: &[String],
    ) -> Result<(), String> {
        self.api_json(
            host,
            "DELETE",
            &format!("repos/{repo}/pulls/{number}/requested_reviewers"),
            &json!({ "reviewers": logins, "team_reviewers": [] }),
        )
        .map(drop)
    }

    /// The repository's labels, for the label picker.
    pub fn repo_labels(
        &self,
        host: &str,
        repo: &str,
    ) -> Result<Vec<(String, Option<String>)>, String> {
        let v = self.api(host, &[&format!("repos/{repo}/labels?per_page=100")])?;
        Ok(v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| {
                Some((
                    l["name"].as_str()?.to_owned(),
                    l["color"].as_str().map(str::to_owned),
                ))
            })
            .collect())
    }

    /// People and teams a review can be requested from, for the reviewer picker and for matching
    /// a name: collaborators' logins, then the owner organization's teams as `org/slug`.
    pub fn reviewer_candidates(&self, host: &str, repo: &str) -> Result<Vec<String>, String> {
        let mut out = vec![];
        for page in 1..=5 {
            let v = self.api(
                host,
                &[&format!(
                    "repos/{repo}/collaborators?per_page=100&page={page}"
                )],
            )?;
            let list = v.as_array().cloned().unwrap_or_default();
            out.extend(
                list.iter()
                    .filter_map(|u| u["login"].as_str().map(str::to_owned)),
            );
            if list.len() < 100 {
                break;
            }
        }
        let (owner, _) = split_repo(repo);
        // A personal repository has no teams, and a non-member is refused: both read as none.
        if let Ok(teams) = self.api(host, &[&format!("orgs/{owner}/teams?per_page=100")]) {
            out.extend(
                teams
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|t| t["slug"].as_str())
                    .map(|slug| format!("{owner}/{slug}")),
            );
        }
        Ok(out)
    }

    /// People who can be assigned in the repository whose name matches `query` (the author
    /// picker's host search; T3 asks the host for authors the rows do not show).
    pub fn author_candidates(
        &self,
        host: &str,
        repo: &str,
        query: &str,
    ) -> Result<Vec<String>, String> {
        let (owner, name) = split_repo(repo);
        let data = self.graphql(
            host,
            "query PullRequestAuthors($owner: String!, $name: String!, $query: String!) { repository(owner: $owner, name: $name) { assignableUsers(first: 25, query: $query) { nodes { login } } } }",
            json!({ "owner": owner, "name": name, "query": query }),
        )?;
        Ok(data["repository"]["assignableUsers"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|u| u["login"].as_str().map(str::to_owned))
            .collect())
    }

    /// The reactions on the pull request's description (`subject` `None`) or on a comment
    /// (`comment:<id>` or `review-comment:<id>`), grouped by emoji in GitHub's order; `mine` is
    /// the id of the viewer's own reaction of that kind.
    pub fn reactions(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        subject: Option<&str>,
        viewer: &str,
    ) -> Result<Vec<Reaction>, String> {
        if let Some(id) = review_subject(subject) {
            return self.review_reactions(host, repo, number, id, viewer);
        }
        let path = reaction_path(repo, number, subject)?;
        let list = self.api(host, &[&format!("{path}?per_page=100")])?;
        let mut out: Vec<Reaction> = REACTION_ORDER
            .iter()
            .map(|c| Reaction {
                content: (*c).to_owned(),
                count: 0,
                actors: vec![],
                mine: None,
            })
            .collect();
        for r in list.as_array().into_iter().flatten() {
            let Some(content) = r["content"].as_str() else {
                continue;
            };
            if let Some(slot) = out.iter_mut().find(|x| x.content == content) {
                slot.count += 1;
                let login = r["user"]["login"].as_str();
                if login.is_some_and(|u| u.eq_ignore_ascii_case(viewer)) {
                    slot.mine = r["id"].as_u64();
                } else if let Some(login) = login {
                    slot.actors.push(login.to_owned());
                }
            }
        }
        out.retain(|r| r.count > 0);
        Ok(out)
    }

    /// Adds the viewer's reaction, or withdraws it.
    #[allow(clippy::too_many_arguments)]
    pub fn set_reaction(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        subject: Option<&str>,
        content: &str,
        on: bool,
        viewer: &str,
    ) -> Result<(), String> {
        if let Some(id) = review_subject(subject) {
            return self.set_review_reaction(host, repo, number, id, content, on);
        }
        let path = reaction_path(repo, number, subject)?;
        if on {
            return self
                .api_json(host, "POST", &path, &json!({ "content": content }))
                .map(drop);
        }
        let mine = self
            .reactions(host, repo, number, subject, viewer)?
            .into_iter()
            .find(|r| r.content == content)
            .and_then(|r| r.mine)
            .ok_or("You have not reacted with that.")?;
        self.api_json(host, "DELETE", &format!("{path}/{mine}"), &Value::Null)
            .map(drop)
    }

    /// A review is reacted to through GraphQL: REST has no reactions for reviews.
    fn review_node(&self, host: &str, repo: &str, number: u64, id: &str) -> Result<String, String> {
        let review = self.api(
            host,
            &[&format!("repos/{repo}/pulls/{number}/reviews/{id}")],
        )?;
        review["node_id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "This cannot be reacted to.".to_owned())
    }

    fn review_reactions(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        id: &str,
        viewer: &str,
    ) -> Result<Vec<Reaction>, String> {
        let node = self.review_node(host, repo, number, id)?;
        let data = self.graphql(host, REVIEW_REACTIONS_QUERY, json!({ "id": node }))?;
        let mut out: Vec<Reaction> = REACTION_ORDER
            .iter()
            .map(|c| Reaction {
                content: (*c).to_owned(),
                count: 0,
                actors: vec![],
                mine: None,
            })
            .collect();
        for r in data["node"]["reactions"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let Some(content) = r["content"].as_str().and_then(rest_content) else {
                continue;
            };
            let Some(slot) = out.iter_mut().find(|x| x.content == content) else {
                continue;
            };
            slot.count += 1;
            let login = r["user"]["login"].as_str();
            if login.is_some_and(|u| u.eq_ignore_ascii_case(viewer)) {
                // GraphQL withdraws by content, so the id only marks "mine".
                slot.mine = Some(0);
            } else if let Some(login) = login {
                slot.actors.push(login.to_owned());
            }
        }
        out.retain(|r| r.count > 0);
        Ok(out)
    }

    fn set_review_reaction(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        id: &str,
        content: &str,
        on: bool,
    ) -> Result<(), String> {
        let node = self.review_node(host, repo, number, id)?;
        let content = graphql_content(content).ok_or("This cannot be reacted to.")?;
        let query = if on {
            "mutation AddReaction($id: ID!, $content: ReactionContent!) { addReaction(input: { subjectId: $id, content: $content }) { reaction { content } } }"
        } else {
            "mutation RemoveReaction($id: ID!, $content: ReactionContent!) { removeReaction(input: { subjectId: $id, content: $content }) { reaction { content } } }"
        };
        self.graphql(host, query, json!({ "id": node, "content": content }))
            .map(drop)
    }

    /// "Allow edits from maintainers".
    pub fn set_maintainer_edits(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        allow: bool,
    ) -> Result<(), String> {
        self.api_json(
            host,
            "PATCH",
            &format!("repos/{repo}/pulls/{number}"),
            &json!({ "maintainer_can_modify": allow }),
        )
        .map(drop)
    }

    pub(crate) fn node_id(&self, host: &str, repo: &str, number: u64) -> Result<String, String> {
        let (owner, name) = split_repo(repo);
        let data = self.graphql(
            host,
            NODE_ID_QUERY,
            json!({ "owner": owner, "name": name, "number": number }),
        )?;
        data["repository"]["pullRequest"]["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("Pull request #{number} was not found."))
    }

    /// Marks it ready for review, or back to a draft.
    pub fn set_ready(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        ready: bool,
    ) -> Result<(), String> {
        self.require_access(
            host,
            repo,
            number,
            Access::WriteOrAuthor,
            if ready {
                "You need write access on this repository, or to have opened this change request, to mark it ready for review."
            } else {
                "You need write access on this repository, or to have opened this change request, to return it to a draft."
            },
        )?;
        let id = self.node_id(host, repo, number)?;
        let query = if ready {
            "mutation MarkPullRequestReadyForReview($pullRequestId: ID!) { markPullRequestReadyForReview(input: { pullRequestId: $pullRequestId }) { pullRequest { id } } }"
        } else {
            "mutation ConvertPullRequestToDraft($pullRequestId: ID!) { convertPullRequestToDraft(input: { pullRequestId: $pullRequestId }) { pullRequest { id } } }"
        };
        self.graphql(host, query, json!({ "pullRequestId": id }))
            .map(drop)
    }

    /// Closes or reopens it.
    pub fn set_open(&self, host: &str, repo: &str, number: u64, open: bool) -> Result<(), String> {
        self.require_access(
            host,
            repo,
            number,
            Access::WriteOrAuthor,
            if open {
                "You need write access on this repository, or to have opened this change request, to reopen it."
            } else {
                "You need write access on this repository, or to have opened this change request, to close it."
            },
        )?;
        self.api_json(
            host,
            "PATCH",
            &format!("repos/{repo}/pulls/{number}"),
            &json!({ "state": if open { "open" } else { "closed" } }),
        )
        .map(drop)
    }

    /// A comment on the pull request.
    pub fn comment(&self, host: &str, repo: &str, number: u64, body: &str) -> Result<(), String> {
        if body.trim().is_empty() {
            return Err("A comment cannot be empty.".into());
        }
        self.api_json(
            host,
            "POST",
            &format!("repos/{repo}/issues/{number}/comments"),
            &json!({ "body": body }),
        )
        .map(drop)
    }

    /// Fails unless `thread_id` is a review thread of this pull request.
    fn require_thread_of(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        thread_id: &str,
    ) -> Result<(), String> {
        let data = self.graphql(host, THREAD_OWNER_QUERY, json!({ "threadId": thread_id }))?;
        let pr = &data["node"]["pullRequest"];
        let belongs = pr["number"].as_u64() == Some(number)
            && pr["repository"]["nameWithOwner"]
                .as_str()
                .is_some_and(|r| r.eq_ignore_ascii_case(repo));
        if belongs {
            Ok(())
        } else {
            Err("The named subject did not belong to the named pull request.".into())
        }
    }

    pub fn reply_to_thread(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        thread_id: &str,
        body: &str,
    ) -> Result<(), String> {
        if body.trim().is_empty() {
            return Err("A reply cannot be empty.".into());
        }
        self.require_thread_of(host, repo, number, thread_id)?;
        self.graphql(
            host,
            "mutation AddReviewThreadReply($threadId: ID!, $body: String!) { addPullRequestReviewThreadReply(input: { pullRequestReviewThreadId: $threadId, body: $body }) { comment { id } } }",
            json!({ "threadId": thread_id, "body": body }),
        )
        .map(drop)
    }

    pub fn set_thread_resolved(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        thread_id: &str,
        resolved: bool,
    ) -> Result<(), String> {
        self.require_thread_of(host, repo, number, thread_id)?;
        let query = if resolved {
            "mutation ResolveReviewThread($threadId: ID!) { resolveReviewThread(input: { threadId: $threadId }) { thread { isResolved } } }"
        } else {
            "mutation UnresolveReviewThread($threadId: ID!) { unresolveReviewThread(input: { threadId: $threadId }) { thread { isResolved } } }"
        };
        self.graphql(host, query, json!({ "threadId": thread_id }))
            .map(drop)
    }

    /// The head commit now, for a write pinned to what the caller reviewed.
    pub(crate) fn pin_head(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        expected: &str,
    ) -> Result<String, String> {
        let v = self.api(host, &[&format!("repos/{repo}/pulls/{number}")])?;
        let head = v["head"]["sha"].as_str().unwrap_or_default();
        if !head.is_empty() && is_head_sha(head, expected) {
            Ok(head.to_owned())
        } else {
            Err(format!(
                "The head is now {}, not {expected}. Review the new commits first.",
                if head.is_empty() { "unknown" } else { head }
            ))
        }
    }

    /// Submits a review (T3's `submitReview`). `verdict` is `comment`, `approve` or
    /// `request-changes`; a head that moved from `expected_head_sha` refuses it.
    #[allow(clippy::too_many_arguments)]
    pub fn submit_review(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        verdict: &str,
        body: &str,
        comments: &[LineComment],
        expected_head_sha: Option<&str>,
    ) -> Result<(), String> {
        if verdict != "approve" && body.trim().is_empty() && comments.is_empty() {
            return Err("A review needs a summary or at least one comment.".into());
        }
        let commit = match expected_head_sha {
            Some(expected) => Some(self.pin_head(host, repo, number, expected)?),
            None => None,
        };
        let event = match verdict {
            "approve" => "APPROVE",
            "request-changes" => "REQUEST_CHANGES",
            _ => "COMMENT",
        };
        // GitHub answers 500 when one review holds two comments at the same position, so those
        // are sent as one comment.
        let mut placed: Vec<(Value, String)> = vec![];
        for c in comments {
            let mut at = json!({ "path": c.path, "line": c.line, "side": c.side });
            // GitHub refuses a range whose start is its end, so a one-line range is one line.
            if let Some(start) = c.start_line.filter(|s| *s != c.line) {
                at["start_line"] = json!(start);
                at["start_side"] = json!(c.side);
            }
            match placed.iter_mut().find(|(other, _)| *other == at) {
                Some((_, body)) => *body = format!("{body}\n\n{}", c.body),
                None => placed.push((at, c.body.clone())),
            }
        }
        let comments: Vec<Value> = placed
            .into_iter()
            .map(|(mut at, body)| {
                at["body"] = json!(body);
                at
            })
            .collect();
        let mut payload = json!({ "event": event, "body": body, "comments": comments });
        if let Some(commit) = commit {
            payload["commit_id"] = json!(commit);
        }
        self.api_json(
            host,
            "POST",
            &format!("repos/{repo}/pulls/{number}/reviews"),
            &payload,
        )
        .map(drop)
    }

    /// The stack the pull request is in, when GitHub has one.
    pub fn stack_of(&self, host: &str, repo: &str, number: u64) -> Result<Option<Stack>, String> {
        let v = match self.api(
            host,
            &[&format!("repos/{repo}/stacks?pull_request={number}")],
        ) {
            Ok(v) => v,
            Err(e) if e.contains("Not Found") => return Ok(None),
            Err(e) => return Err(e),
        };
        let Some(stack) = v.as_array().and_then(|a| a.first()) else {
            return Ok(None);
        };
        Ok(Some(Stack {
            number: stack["number"].as_u64().unwrap_or_default(),
            base: stack["base"]
                .as_str()
                .or_else(|| stack["base"]["ref"].as_str())
                .unwrap_or_default()
                .to_owned(),
            layers: stack["pull_requests"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| StackLayer {
                    number: p["number"].as_u64().unwrap_or_default(),
                    head_branch: p["head"]["ref"].as_str().unwrap_or_default().to_owned(),
                    head_sha: p["head"]["sha"].as_str().map(str::to_owned),
                    state: if p["merged_at"].is_string() {
                        PrState::Merged
                    } else if p["state"].as_str() == Some("closed") {
                        PrState::Closed
                    } else {
                        PrState::Open
                    },
                    is_draft: p["draft"].as_bool().unwrap_or(false),
                })
                .collect(),
        }))
    }

    /// Merges, or arms auto-merge, as T3's `runPullRequestAction` does: pinned to the head the
    /// caller reviewed, queued when the repository uses a merge queue, and for a stack, every
    /// open layer below too.
    pub fn merge_pull_request(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        req: &MergeRequest,
    ) -> Result<(), String> {
        if req.method == "fast-forward" {
            return Err("This host cannot merge with the fast-forward strategy.".into());
        }
        let head = self.pin_head(host, repo, number, &req.expected_head_sha)?;
        let repository = self
            .api(host, &[&format!("repos/{repo}")])
            .unwrap_or(Value::Null);
        if repository["permissions"].is_object()
            && ["admin", "maintain", "push"]
                .iter()
                .all(|k| repository["permissions"][*k].as_bool() != Some(true))
        {
            return Err("You need write access on this repository to merge.".into());
        }
        let allowed = |key: &str| repository[key].as_bool() != Some(false);
        let (key, label) = match req.method.as_str() {
            "squash" => ("allow_squash_merge", "squash"),
            "rebase" => ("allow_rebase_merge", "rebase"),
            _ => ("allow_merge_commit", "merge"),
        };
        if !allowed(key) {
            return Err(format!(
                "This repository does not allow {label} merges. Pick another method."
            ));
        }
        if req.auto && !allowed("allow_auto_merge") {
            return Err(
                "Auto-merge needs write access on this repository, and the repository has to allow it."
                    .into(),
            );
        }
        let method = match req.method.as_str() {
            "squash" => "SQUASH",
            "rebase" => "REBASE",
            _ => "MERGE",
        };
        if let Some((stack_number, heads)) = &req.stack {
            return self.merge_stack(
                host,
                repo,
                number,
                *stack_number,
                heads,
                &req.method,
                req.auto,
                &head,
            );
        }
        let (owner, name) = split_repo(repo);
        let state = self.graphql(
            host,
            ACTION_STATE_QUERY,
            json!({ "owner": owner, "name": name, "number": number }),
        )?;
        let pr = &state["repository"]["pullRequest"];
        let id = pr["id"]
            .as_str()
            .ok_or_else(|| format!("Pull request #{number} was not found."))?;
        let immediate = matches!(
            pr["mergeStateStatus"]
                .as_str()
                .map(str::to_uppercase)
                .as_deref(),
            Some("CLEAN" | "HAS_HOOKS" | "UNSTABLE")
        );
        // Merge queues always use auto-merge. A PR that became ready since the caller looked
        // merges directly, as `gh pr merge --auto` does.
        let auto = pr["isMergeQueueEnabled"] == true || (req.auto && !immediate);
        let mut input =
            json!({ "pullRequestId": id, "mergeMethod": method, "expectedHeadOid": head });
        if req.remove_agent_credits && req.method != "rebase" {
            // A merge queue chooses its own message and ignores custom text.
            if let Some((body, head)) = self.credit_free_body(
                host,
                repo,
                number,
                method,
                pr["isMergeQueueEnabled"] == true,
            )? {
                input["commitBody"] = json!(body);
                if req.expected_head_sha.is_empty() {
                    input["expectedHeadOid"] = json!(head);
                }
            }
        }
        let query = if auto {
            "mutation EnablePullRequestAutoMerge($input: EnablePullRequestAutoMergeInput!) { enablePullRequestAutoMerge(input: $input) { pullRequest { number state } } }"
        } else {
            "mutation MergePullRequest($input: MergePullRequestInput!) { mergePullRequest(input: $input) { pullRequest { number state } } }"
        };
        self.graphql(host, query, json!({ "input": input }))
            .map(drop)
    }

    /// The merge message without agent credits and the head it was read at, when it had any.
    fn credit_free_body(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        method: &str,
        queued: bool,
    ) -> Result<Option<(String, String)>, String> {
        if queued {
            return Ok(None);
        }
        let (owner, name) = split_repo(repo);
        let read = self.graphql(
            host,
            "query PullRequestMergeMessage($owner: String!, $name: String!, $number: Int!, $method: PullRequestMergeMethod!) { repository(owner: $owner, name: $name) { pullRequest(number: $number) { isMergeQueueEnabled headRefOid viewerMergeBodyText(mergeType: $method) } } }",
            json!({ "owner": owner, "name": name, "number": number, "method": method }),
        )?;
        let pr = &read["repository"]["pullRequest"];
        let (Some(text), Some(head)) = (
            pr["viewerMergeBodyText"].as_str(),
            pr["headRefOid"].as_str(),
        ) else {
            return Ok(None);
        };
        if pr["isMergeQueueEnabled"] == true {
            return Ok(None);
        }
        let cleaned = crate::merge_message::remove_agent_credits(text);
        Ok((cleaned != text).then(|| (cleaned, head.to_owned())))
    }

    #[allow(clippy::too_many_arguments)]
    fn merge_stack(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        stack_number: u64,
        pinned: &[(u64, String)],
        method: &str,
        auto: bool,
        target_head: &str,
    ) -> Result<(), String> {
        let changed = || "The stack changed. Refresh it before trying again.".to_owned();
        let unsupported = || "This operation is not supported for this stack.".to_owned();
        let Some(stack) = self.stack_of(host, repo, number)? else {
            return Err(changed());
        };
        let Some(index) = stack.layers.iter().position(|l| l.number == number) else {
            return Err(changed());
        };
        if stack.number != stack_number {
            return Err(changed());
        }
        let open: Vec<&StackLayer> = stack.layers[..=index]
            .iter()
            .filter(|l| l.state != PrState::Merged)
            .collect();
        if stack.layers[index].state != PrState::Open {
            return Err(unsupported());
        }
        let mut seen = std::collections::BTreeSet::new();
        let pinned_ok = pinned.len() == open.len()
            && pinned.iter().all(|(n, _)| seen.insert(*n))
            && open.iter().all(|l| {
                l.head_sha
                    .as_ref()
                    .is_some_and(|sha| pinned.iter().any(|(n, h)| *n == l.number && h == sha))
            });
        if !pinned_ok {
            return Err(changed());
        }
        if open.is_empty() || open.iter().any(|l| l.state != PrState::Open) {
            return Err(unsupported());
        }
        if open.iter().any(|l| l.is_draft) {
            return Err(unsupported());
        }
        let merge_now = || self.merge_stack_now(host, repo, number, method, target_head);
        if !auto {
            return merge_now();
        }
        let id = self.node_id(host, repo, number)?;
        let mutation = "mutation EnablePullRequestAutoMerge($input: EnablePullRequestAutoMergeInput!) { enablePullRequestAutoMerge(input: $input) { pullRequest { number state } } }";
        let m = match method {
            "squash" => "SQUASH",
            "rebase" => "REBASE",
            _ => "MERGE",
        };
        let head = pinned
            .iter()
            .find(|(n, _)| *n == number)
            .map_or(target_head, |(_, h)| h.as_str());
        match self.graphql(
            host,
            mutation,
            json!({ "input": {
                "pullRequestId": id, "mergeMethod": m, "expectedHeadOid": head, "includeStack": true
            } }),
        ) {
            // Like `gh pr merge --auto`: a stack that can merge now merges.
            Err(e) if e.contains("already mergeable") => merge_now(),
            other => other.map(drop),
        }
    }

    fn merge_stack_now(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        method: &str,
        head: &str,
    ) -> Result<(), String> {
        let started = self.api_json(
            host,
            "PUT",
            &format!("repos/{repo}/pulls/{number}/merge-async"),
            &json!({ "merge_method": method, "merge_action": "default", "sha": head }),
        )?;
        let mut result = started;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
        let mut attempt = 0u32;
        while result["status"].as_str() == Some("pending") && std::time::Instant::now() < deadline {
            let uuid = result["details"]["uuid"]
                .as_str()
                .ok_or("GitHub returned an unreadable stack operation response.")?
                .to_owned();
            std::thread::sleep(std::time::Duration::from_millis(
                (1_000u64 << attempt.min(4)).min(10_000),
            ));
            attempt += 1;
            result = self.api(
                host,
                &[&format!("repos/{repo}/pulls/{number}/merge-async/{uuid}")],
            )?;
        }
        match result["status"].as_str() {
            Some("pending") => Err("The merge is still running on GitHub. Check its status there before submitting another request.".into()),
            Some("failed") => Err("GitHub refused the stack merge. Check the stack's branch rules and merge requirements.".into()),
            Some("merged" | "enqueued") => Ok(()),
            _ => Err("GitHub returned an unreadable stack operation response.".into()),
        }
    }

    /// The tail of each check's log (T3's `readCheckLogs`).
    pub fn check_logs(
        &self,
        host: &str,
        repo: &str,
        checks: &[CheckRef],
        tail_lines: usize,
    ) -> Result<Vec<CheckLog>, String> {
        checks
            .iter()
            .map(|check| {
                let blank = |detail: String| CheckLog {
                    name: check.name.clone(),
                    url: check.url.clone(),
                    log: None,
                    truncated: false,
                    detail: Some(detail),
                };
                let Some(job) = actions_job_id(check.url.as_deref()) else {
                    return Ok(blank(
                        "This check is not a GitHub Actions job, so GitHub holds no log for it."
                            .into(),
                    ));
                };
                match self.api_text(host, &[&format!("repos/{repo}/actions/jobs/{job}/logs")]) {
                    Ok(text) => {
                        let too_big = text.len() > CHECK_LOG_MAX_BYTES;
                        let text = if too_big {
                            let mut end = CHECK_LOG_MAX_BYTES;
                            while !text.is_char_boundary(end) {
                                end -= 1;
                            }
                            &text[..end]
                        } else {
                            &text
                        };
                        let (log, truncated) = tail_log_lines(text, tail_lines);
                        Ok(CheckLog {
                            name: check.name.clone(),
                            url: check.url.clone(),
                            log: Some(log),
                            truncated: truncated || too_big,
                            detail: too_big
                                .then(|| "The log is too large; this is from its start.".into()),
                        })
                    }
                    // Sign-in and rate-limit failures fail the call; the rest are this check's.
                    Err(e) if e == NOT_AUTHENTICATED || e == RATE_LIMITED => Err(e),
                    // A job that never started or whose log expired has no log; its check run
                    // says why.
                    Err(e) => Ok(blank(self.missing_log_detail(host, repo, &job, e))),
                }
            })
            .collect()
    }

    fn missing_log_detail(&self, host: &str, repo: &str, job: &str, fallback: String) -> String {
        let run = self.api(host, &[&format!("repos/{repo}/check-runs/{job}")]);
        let annotations = self.api(
            host,
            &[&format!(
                "repos/{repo}/check-runs/{job}/annotations?per_page=50"
            )],
        );
        let (Ok(run), Ok(annotations)) = (run, annotations) else {
            return fallback;
        };
        let mut lines = vec![format!(
            "GitHub returned no log for this job{}.",
            run["conclusion"]
                .as_str()
                .map(|c| format!("; it concluded {c}"))
                .unwrap_or_default()
        )];
        lines.extend(
            [&run["output"]["title"], &run["output"]["summary"]]
                .into_iter()
                .filter_map(|v| v.as_str().map(str::to_owned)),
        );
        for a in annotations.as_array().into_iter().flatten() {
            if let Some(message) = a["message"].as_str() {
                lines.push(match a["annotation_level"].as_str() {
                    Some(level) => format!("{level}: {message}"),
                    None => message.to_owned(),
                });
            }
        }
        lines.retain(|l| !l.trim().is_empty());
        lines.join("\n")
    }

    /// Re-runs checks (T3's `rerunChecks`): a run's failed jobs together when they are exactly
    /// the selection, else one job at a time.
    pub fn rerun_checks(&self, host: &str, repo: &str, checks: &[CheckRef]) -> Vec<CheckRerun> {
        struct Located {
            check: CheckRef,
            job: Option<String>,
            run: Option<u64>,
            detail: Option<String>,
        }
        let root = format!("repos/{repo}/actions");
        let located: Vec<Located> = checks
            .iter()
            .map(|check| {
                let Some(job) = actions_job_id(check.url.as_deref()) else {
                    return Located {
                        check: check.clone(),
                        job: None,
                        run: None,
                        detail: Some(NOT_A_JOB.into()),
                    };
                };
                match self.api(host, &[&format!("{root}/jobs/{job}")]) {
                    Ok(v) => match v["run_id"].as_u64() {
                        Some(run) => Located {
                            check: check.clone(),
                            job: Some(job),
                            run: Some(run),
                            detail: None,
                        },
                        None => Located {
                            check: check.clone(),
                            job: Some(job),
                            run: None,
                            detail: Some(NOT_A_JOB.into()),
                        },
                    },
                    Err(e) => Located {
                        check: check.clone(),
                        job: Some(job),
                        run: None,
                        detail: Some(e),
                    },
                }
            })
            .collect();
        let post = |path: String| self.run_api(host, &["-X", "POST", &path], None).err();
        let mut outcomes: std::collections::HashMap<Option<String>, Option<String>> =
            Default::default();
        let mut by_run: Vec<(u64, Vec<&Located>)> = vec![];
        for l in &located {
            if let Some(run) = l.run {
                match by_run.iter_mut().find(|(r, _)| *r == run) {
                    Some((_, jobs)) => jobs.push(l),
                    None => by_run.push((run, vec![l])),
                }
            }
        }
        for (run, jobs) in by_run {
            let Some((first, rest)) = jobs.split_first() else {
                continue;
            };
            if !rest.is_empty() {
                let failed = self.failed_jobs_of(host, &root, run);
                if failed.len() == jobs.len()
                    && jobs
                        .iter()
                        .all(|j| failed.contains(j.job.as_deref().unwrap_or_default()))
                {
                    let detail = post(format!("{root}/runs/{run}/rerun-failed-jobs"));
                    for j in &jobs {
                        outcomes.insert(j.job.clone(), detail.clone());
                    }
                    continue;
                }
            }
            outcomes.insert(
                first.job.clone(),
                post(format!(
                    "{root}/jobs/{}/rerun",
                    first.job.as_deref().unwrap_or_default()
                )),
            );
            for j in rest {
                outcomes.insert(j.job.clone(), Some(ONE_JOB_AT_A_TIME.into()));
            }
        }
        located
            .into_iter()
            .map(|l| {
                let outcome = if l.run.is_none() {
                    l.detail
                } else {
                    outcomes.get(&l.job).cloned().flatten()
                };
                CheckRerun {
                    name: l.check.name,
                    rerun: l.run.is_some() && outcome.is_none(),
                    detail: outcome,
                }
            })
            .collect()
    }

    /// The ids of a run's latest jobs that failed; empty when the jobs do not fit one page.
    fn failed_jobs_of(
        &self,
        host: &str,
        root: &str,
        run: u64,
    ) -> std::collections::BTreeSet<String> {
        let Ok(v) = self.api(
            host,
            &[&format!(
                "{root}/runs/{run}/jobs?filter=latest&per_page=100"
            )],
        ) else {
            return Default::default();
        };
        let jobs = v["jobs"].as_array().cloned().unwrap_or_default();
        if v["total_count"].as_u64().unwrap_or(0) as usize > jobs.len() {
            return Default::default();
        }
        jobs.iter()
            .filter(|j| {
                matches!(
                    j["conclusion"].as_str(),
                    Some("failure" | "cancelled" | "timed_out" | "startup_failure")
                )
            })
            .filter_map(|j| j["id"].as_u64().map(|i| i.to_string()))
            .collect()
    }

    /// The comments, reviews and review comments, oldest first (the `comments` section).
    pub fn conversation(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<Vec<crate::github::Remark>, String> {
        self.conversation_capped(host, repo, number)
            .map(|(all, _)| all)
    }

    /// `conversation`, and whether the read stopped at its cap with more left.
    pub fn conversation_capped(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<(Vec<crate::github::Remark>, bool), String> {
        let (mut all, capped) = self.remarks_capped(host, repo, number, 1_000)?;
        all.sort_by_key(|r| r.created_at);
        Ok((all, capped))
    }

    /// Opens a pull request from `head` into `base` as a draft when asked.
    #[allow(clippy::too_many_arguments)]
    pub fn open_pull_request(
        &self,
        host: &str,
        repo: &str,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<crate::github::PullRequest, String> {
        let v = self.api_json(
            host,
            "POST",
            &format!("repos/{repo}/pulls"),
            &json!({
                "title": title, "body": body, "base": base, "head": head,
                "draft": draft, "maintainer_can_modify": true
            }),
        )?;
        parse_pr(&v).ok_or_else(|| "GitHub returned no pull request.".to_owned())
    }
}

const REVIEW_REACTIONS_QUERY: &str = "query ReviewReactions($id: ID!) {
  node(id: $id) {
    ... on PullRequestReview { reactions(first: 100) { nodes { content user { login } } } }
  }
}";

/// The review id of a `review:<id>` subject.
fn review_subject(subject: Option<&str>) -> Option<&str> {
    subject?
        .strip_prefix("review:")
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

const GRAPHQL_CONTENT: [(&str, &str); 8] = [
    ("+1", "THUMBS_UP"),
    ("-1", "THUMBS_DOWN"),
    ("laugh", "LAUGH"),
    ("hooray", "HOORAY"),
    ("confused", "CONFUSED"),
    ("heart", "HEART"),
    ("rocket", "ROCKET"),
    ("eyes", "EYES"),
];

pub(crate) fn rest_content(graphql: &str) -> Option<&'static str> {
    GRAPHQL_CONTENT
        .iter()
        .find(|(_, g)| *g == graphql)
        .map(|(r, _)| *r)
}

pub(crate) fn graphql_content(rest: &str) -> Option<&'static str> {
    GRAPHQL_CONTENT
        .iter()
        .find(|(r, _)| *r == rest)
        .map(|(_, g)| *g)
}

fn reaction_path(repo: &str, number: u64, subject: Option<&str>) -> Result<String, String> {
    Ok(match subject {
        None => format!("repos/{repo}/issues/{number}/reactions"),
        Some(s) => match s.split_once(':') {
            Some(("comment", id)) if id.bytes().all(|b| b.is_ascii_digit()) => {
                format!("repos/{repo}/issues/comments/{id}/reactions")
            }
            Some(("review-comment", id)) if id.bytes().all(|b| b.is_ascii_digit()) => {
                format!("repos/{repo}/pulls/comments/{id}/reactions")
            }
            _ => return Err("This cannot be reacted to.".into()),
        },
    })
}

/// When a remark was made, as T3's ISO text.
pub fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_successful_checks_count_as_passed() {
        let check = |name: &str, status| WatchCheck {
            name: name.into(),
            status,
            url: None,
            required: false,
            description: None,
        };
        let checks = [
            check("a", CheckStatus::Success),
            check("b", CheckStatus::Skipped),
            check("c", CheckStatus::Skipped),
            check("d", CheckStatus::Neutral),
        ];
        assert_eq!(
            checks_summary(&checks, false),
            json!({ "passed": 1, "pending": 0, "failed": [], "skipped": 2, "neutral": 1 })
        );
        assert_eq!(
            checks_summary(&checks[..1], false),
            json!({ "passed": 1, "pending": 0, "failed": [] })
        );
    }

    #[test]
    fn head_shas_match_by_hex_prefix() {
        assert!(is_head_sha("abc1234def", "abc1234"));
        assert!(is_head_sha("ABC1234DEF", "abc1234d"));
        assert!(!is_head_sha("abc1234def", "abc123"));
        assert!(!is_head_sha("abc1234def", "abd1234"));
        assert!(is_head_sha("main", "main"));
    }

    #[test]
    fn job_ids_come_from_run_and_job_links() {
        assert_eq!(
            actions_job_id(Some("https://github.com/o/r/actions/runs/5/job/12")),
            Some("12".into())
        );
        assert_eq!(
            actions_job_id(Some("https://github.com/o/r/actions/runs/5/jobs/12?x=1")),
            Some("12".into())
        );
        assert_eq!(
            actions_job_id(Some("https://github.com/o/r/runs/99")),
            Some("99".into())
        );
        assert_eq!(actions_job_id(Some("https://ci.example.com/build/3")), None);
        assert_eq!(actions_job_id(None), None);
    }

    #[test]
    fn log_tails_keep_the_last_lines() {
        let (log, truncated) = tail_log_lines("a\nb\nc\nd\n", 2);
        assert_eq!((log.as_str(), truncated), ("c\nd", true));
        let (log, truncated) = tail_log_lines("a\nb", 5);
        assert_eq!((log.as_str(), truncated), ("a\nb", false));
        let long = "x".repeat(40_000);
        let (log, truncated) = tail_log_lines(&long, 5);
        assert_eq!((log.len(), truncated), (32_000, true));
    }

    #[test]
    fn review_decisions_fall_back_to_latest_reviews() {
        let approved = vec![json!({ "state": "APPROVED", "isMinimized": false })];
        assert_eq!(review_decision(None, &approved), Some("approved"));
        assert_eq!(
            review_decision(Some("REVIEW_REQUIRED"), &approved),
            Some("review-required")
        );
        let hidden = vec![json!({ "state": "CHANGES_REQUESTED", "isMinimized": true })];
        assert_eq!(review_decision(None, &hidden), None);
        assert_eq!(
            review_decision(Some("CHANGES_REQUESTED"), &[]),
            Some("changes-requested")
        );
    }

    #[test]
    fn search_phrases_cannot_inject_qualifiers() {
        assert_eq!(search_phrase(r#"a "b" c\"#), r#""a \"b\" c\\""#);
    }
}
