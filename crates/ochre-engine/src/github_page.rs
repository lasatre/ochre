//! What T3's pull request page asks of GitHub (`packages/source-control-github`
//! `GitHubPullRequestApi.ts`, `pullRequestListings.graphql`, `pullRequestReads.graphql`,
//! `pullRequestMutations.graphql`) beyond the agent tools: the page's rich listing, the detail
//! with its permissions, the commits, viewed files and the branch actions. Everything goes
//! through `gh api`, so `gh` keeps the sign-in.

use std::collections::BTreeMap;

use serde_json::{Value, json};

pub use ochre_wire::github_page::{
    Activity, CommitRow, Detail, MergeMethods, Permissions, group_checks,
};

use crate::github::{Gh, PrState};
use crate::github_pr::{review_decision, rollup_checks_state, search_phrase, split_repo};
use crate::pr_page::{
    Actor, ChecksFilter, ChecksState, DraftFilter, Involvement, Label, ListEntry, ListFilters,
    ListState, Mergeability, ReviewDecision, ReviewFilter, resolve_author,
};

const PAGE_SEARCH_QUERY: &str =
    "query PullRequestPageSearch($q: String!, $first: Int!, $after: String) {
  search(query: $q, type: ISSUE, first: $first, after: $after) {
    issueCount
    pageInfo { hasNextPage endCursor }
    nodes {
      ... on PullRequest {
        number title url
        author { login __typename ... on User { name } }
        headRefName baseRefName state isDraft reviewDecision mergeable
        additions deletions createdAt updatedAt
        labels(first: 20) { nodes { name color } }
        reviewRequests(first: 20) {
          nodes { requestedReviewer { __typename ... on User { login } } }
        }
        latestReviews(first: 20) { nodes { state isMinimized } }
        commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
      }
    }
  }
}";

const FILES_VIEWED_QUERY: &str =
    "query PullRequestFilesViewed($owner: String!, $name: String!, $number: Int!, $after: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      files(first: 100, after: $after) {
        pageInfo { hasNextPage endCursor }
        nodes { path viewerViewedState }
      }
    }
  }
}";

const SET_VIEWED_MUTATION: &str = "mutation SetFileViewed($pullRequestId: ID!, $path: String!, $viewed: Boolean!) {
  markFileAsViewed(input: { pullRequestId: $pullRequestId, path: $path }) @include(if: $viewed) { clientMutationId }
  unmarkFileAsViewed(input: { pullRequestId: $pullRequestId, path: $path }) @skip(if: $viewed) { clientMutationId }
}";

const UPDATE_BRANCH_MUTATION: &str = "mutation UpdatePullRequestBranch($pullRequestId: ID!, $expectedHeadOid: GitObjectID!, $updateMethod: PullRequestBranchUpdateMethod!) {
  updatePullRequestBranch(input: { pullRequestId: $pullRequestId, expectedHeadOid: $expectedHeadOid, updateMethod: $updateMethod }) { pullRequest { id } }
}";

/// GitHub search only reaches the first thousand matches.
const SEARCH_REACH: u64 = 1000;
const FILES_VIEWED_PAGES: usize = 10;
const COMMIT_PAGES: usize = 5;

fn actor_of(v: &Value) -> Option<Actor> {
    let login = v["login"].as_str()?.to_owned();
    Some(Actor {
        login,
        name: v["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .map(str::to_owned),
        is_bot: v["__typename"].as_str() == Some("Bot") || v["type"].as_str() == Some("Bot"),
    })
}

fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "").trim())
}

/// T3's `filterQualifiers`: the filters as GitHub search qualifiers.
pub fn filter_qualifiers(filters: &ListFilters, viewer: &str) -> Vec<String> {
    let mut q = vec![];
    for group in &filters.labels {
        if !group.is_empty() {
            let names: Vec<String> = group.iter().map(|l| quoted(l)).collect();
            q.push(format!("label:{}", names.join(",")));
        }
    }
    for label in &filters.excluded_labels {
        q.push(format!("-label:{}", quoted(label)));
    }
    if let Some(author) = &filters.author {
        q.push(format!(
            "author:{}",
            quoted(&resolve_author(author, Some(viewer)))
        ));
    }
    if let Some(d) = filters.draft {
        q.push(format!("draft:{}", d == DraftFilter::Only));
    }
    if let Some(r) = filters.review {
        q.push(format!(
            "review:{}",
            match r {
                ReviewFilter::Approved => "approved",
                ReviewFilter::ChangesRequested => "changes_requested",
                ReviewFilter::ReviewRequired => "required",
                ReviewFilter::None => "none",
            }
        ));
    }
    if let Some(c) = filters.checks {
        q.push(format!(
            "status:{}",
            if c == ChecksFilter::Passing {
                "success"
            } else {
                "failure"
            }
        ));
    }
    q
}

/// What the page's listing asks for.
pub struct SearchInput<'a> {
    pub repos: &'a [String],
    pub state: ListState,
    pub involvement: Involvement,
    pub text: &'a str,
    pub filters: &'a ListFilters,
    pub viewer: &'a str,
    pub first: u64,
    pub after: Option<&'a str>,
}

/// One page of the listing: rows without their project, and where the next page starts.
pub struct SearchOut {
    pub entries: Vec<ListEntry>,
    pub next_cursor: Option<String>,
    pub truncated: bool,
}

/// A pull request's repository, from its URL.
pub fn repository_of_url(url: &str) -> Option<(String, String)> {
    let t = crate::pr_watch::parse_pull_request_url(url)?;
    Some((t.host, t.repository))
}

fn mergeability_of(v: &Value) -> Mergeability {
    if v["mergeable_state"].as_str() == Some("dirty") || v["mergeable"].as_bool() == Some(false) {
        Mergeability::Conflicting
    } else if v["mergeable"].is_null() {
        Mergeability::Unknown
    } else {
        Mergeability::Mergeable
    }
}

fn state_of(v: &Value) -> PrState {
    if v["merged_at"].is_string() {
        PrState::Merged
    } else if v["state"].as_str() == Some("closed") {
        PrState::Closed
    } else {
        PrState::Open
    }
}

/// The longest Markdown artifact shown, and the longest HTML one (T3's limits).
const ARTIFACT_MARKDOWN_BYTES: usize = 65_536;
const ARTIFACT_HTML_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct ArtifactRow {
    pub number: u64,
    pub name: String,
    /// `generic` (Markdown) or `embedded_html`.
    pub kind: String,
    pub body: String,
    pub commit_sha: Option<String>,
    pub updated_at: String,
    pub author: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Artifacts {
    pub items: Vec<ArtifactRow>,
    pub has_next_page: bool,
}

impl Artifacts {
    /// What a window gets: the rows without their HTML, or the one document asked for while it
    /// is still that version.
    pub fn page(self, html: Option<(u64, &str)>) -> ochre_wire::github_page::ArtifactPage {
        let is_html =
            |a: &ArtifactRow| a.kind == "embedded_html" && a.body.len() <= ARTIFACT_HTML_BYTES;
        if let Some((number, at)) = html {
            return ochre_wire::github_page::ArtifactPage {
                html: self
                    .items
                    .into_iter()
                    .find(|a| a.number == number && a.updated_at == at && is_html(a))
                    .map(|a| a.body),
                ..Default::default()
            };
        }
        ochre_wire::github_page::ArtifactPage {
            items: self
                .items
                .into_iter()
                .map(|a| ochre_wire::github_page::Artifact {
                    html_updated_at: is_html(&a).then(|| a.updated_at.clone()),
                    markdown: (a.kind == "generic" && a.body.len() <= ARTIFACT_MARKDOWN_BYTES)
                        .then_some(a.body),
                    number: a.number,
                    name: a.name,
                    author: a.author,
                    commit_sha: a.commit_sha,
                })
                .collect(),
            has_next_page: self.has_next_page,
            html: None,
        }
    }
}

impl Gh {
    /// The page's listing: GraphQL `search` over `repos` of one host (T3's `PullRequestSearch`).
    pub fn page_search(&self, host: &str, input: &SearchInput<'_>) -> Result<SearchOut, String> {
        let mut q = vec!["is:pr".to_owned()];
        match input.state {
            ListState::Open => q.push("is:open".into()),
            ListState::Closed => q.extend(["is:closed".into(), "is:unmerged".into()]),
            ListState::Merged => q.push("is:merged".into()),
            ListState::All => {}
        }
        match input.involvement {
            Involvement::Authored => q.push(format!("author:{}", input.viewer)),
            Involvement::Reviewing => q.push(format!("review-requested:{}", input.viewer)),
            Involvement::All => {}
        }
        let text = input.text.trim();
        if !text.is_empty() {
            q.push(search_phrase(text));
        }
        q.extend(filter_qualifiers(input.filters, input.viewer));
        q.push("sort:updated-desc".into());
        q.extend(input.repos.iter().map(|r| format!("repo:{r}")));
        let data = self.graphql(
            host,
            PAGE_SEARCH_QUERY,
            json!({ "q": q.join(" "), "first": input.first.clamp(1, 100), "after": input.after }),
        )?;
        let search = &data["search"];
        let mut entries = vec![];
        for n in search["nodes"].as_array().into_iter().flatten() {
            let Some(number) = n["number"].as_u64() else {
                continue;
            };
            let url = n["url"].as_str().unwrap_or_default().to_owned();
            let Some((_, repository)) = repository_of_url(&url) else {
                continue;
            };
            let reviews: Vec<Value> = n["latestReviews"]["nodes"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let asked = n["reviewRequests"]["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|r| {
                    let who = &r["requestedReviewer"];
                    who["__typename"] == "Team"
                        || who["login"]
                            .as_str()
                            .is_some_and(|l| l.eq_ignore_ascii_case(input.viewer))
                });
            entries.push(ListEntry {
                project_id: String::new(),
                project_title: String::new(),
                host: host.to_owned(),
                repository,
                number,
                title: n["title"].as_str().unwrap_or_default().to_owned(),
                url,
                author: actor_of(&n["author"]),
                head_branch: n["headRefName"].as_str().unwrap_or_default().to_owned(),
                base_branch: n["baseRefName"].as_str().unwrap_or_default().to_owned(),
                state: match n["state"].as_str() {
                    Some("MERGED") => PrState::Merged,
                    Some("CLOSED") => PrState::Closed,
                    _ => PrState::Open,
                },
                is_draft: n["isDraft"].as_bool().unwrap_or(false),
                mergeability: match n["mergeable"].as_str() {
                    Some("CONFLICTING") => Mergeability::Conflicting,
                    Some("MERGEABLE") => Mergeability::Mergeable,
                    _ => Mergeability::Unknown,
                },
                additions: n["additions"].as_u64().unwrap_or(0),
                deletions: n["deletions"].as_u64().unwrap_or(0),
                created_at: n["createdAt"].as_str().unwrap_or_default().to_owned(),
                updated_at: n["updatedAt"].as_str().unwrap_or_default().to_owned(),
                viewer_review_requested: asked,
                labels: n["labels"]["nodes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|l| {
                        Some(Label {
                            name: l["name"].as_str()?.to_owned(),
                            color: l["color"].as_str().map(str::to_owned),
                        })
                    })
                    .collect(),
                review_decision: review_decision(n["reviewDecision"].as_str(), &reviews)
                    .and_then(ReviewDecision::from_key),
                checks_state: rollup_checks_state(
                    n["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"].as_str(),
                )
                .and_then(ChecksState::from_key),
            });
        }
        let more = search["pageInfo"]["hasNextPage"].as_bool() == Some(true);
        Ok(SearchOut {
            entries,
            next_cursor: more
                .then(|| search["pageInfo"]["endCursor"].as_str().map(str::to_owned))
                .flatten(),
            truncated: !more && search["issueCount"].as_u64().unwrap_or(0) > SEARCH_REACH,
        })
    }

    /// The pull request with what the page's header, Summary and actions need.
    pub fn page_detail(&self, host: &str, repo: &str, number: u64) -> Result<Detail, String> {
        let v = self.api(host, &[&format!("repos/{repo}/pulls/{number}")])?;
        if v["number"].as_u64().is_none() {
            return Err(format!("Pull request #{number} was not found."));
        }
        let state = state_of(&v);
        let head_sha = v["head"]["sha"].as_str().map(str::to_owned);
        let base = v["base"]["ref"].as_str().unwrap_or_default().to_owned();
        let viewer = self.login(host).ok();
        let repository = self
            .api(host, &[&format!("repos/{repo}")])
            .unwrap_or(Value::Null);
        let perm = &repository["permissions"];
        let write = ["admin", "maintain", "push"]
            .iter()
            .any(|k| perm[*k].as_bool() == Some(true))
            || perm.is_null();
        let author = actor_of(&json!({
            "login": v["user"]["login"], "type": v["user"]["type"]
        }));
        let is_author =
            matches!((&author, &viewer), (Some(a), Some(me)) if a.login.eq_ignore_ascii_case(me));
        let (checks, checks_incomplete) = match &head_sha {
            Some(sha) => match self.checks_of(host, repo, sha, &base) {
                Ok(c) => (c, false),
                Err(_) => (vec![], true),
            },
            None => (vec![], false),
        };
        let behind_by = match (&head_sha, state) {
            (Some(sha), PrState::Open) => self
                .api(host, &[&format!("repos/{repo}/compare/{base}...{sha}")])
                .ok()
                .and_then(|c| c["behind_by"].as_u64()),
            _ => None,
        };
        let approvals = match (&head_sha, state) {
            (Some(sha), PrState::Open) => self
                .action_required_runs(host, repo, sha)
                .map_or(0, |runs| runs.len() as u64),
            _ => 0,
        };
        let allowed = |key: &str| repository[key].as_bool() != Some(false);
        Ok(Detail {
            forge: crate::forge::ForgeKind::GitHub,
            number,
            title: v["title"].as_str().unwrap_or_default().to_owned(),
            body: v["body"].as_str().unwrap_or_default().to_owned(),
            url: v["html_url"].as_str().unwrap_or_default().to_owned(),
            author,
            state,
            is_draft: v["draft"].as_bool().unwrap_or(false),
            mergeability: mergeability_of(&v),
            additions: v["additions"].as_u64().unwrap_or(0),
            deletions: v["deletions"].as_u64().unwrap_or(0),
            changed_files: v["changed_files"].as_u64().unwrap_or(0),
            head_branch: v["head"]["ref"].as_str().unwrap_or_default().to_owned(),
            head_repository: v["head"]["repo"]["full_name"].as_str().map(str::to_owned),
            head_sha,
            base_branch: base,
            created_at: v["created_at"].as_str().unwrap_or_default().to_owned(),
            updated_at: v["updated_at"].as_str().unwrap_or_default().to_owned(),
            merged_at: v["merged_at"].as_str().map(str::to_owned),
            merged_by: actor_of(&v["merged_by"]),
            closed_at: v["closed_at"].as_str().map(str::to_owned),
            reviewers: v["requested_reviewers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(actor_of)
                .collect(),
            labels: v["labels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| {
                    Some(Label {
                        name: l["name"].as_str()?.to_owned(),
                        color: l["color"].as_str().map(str::to_owned),
                    })
                })
                .collect(),
            checks,
            checks_incomplete,
            merge_methods: MergeMethods {
                merge: allowed("allow_merge_commit"),
                squash: allowed("allow_squash_merge"),
                rebase: allowed("allow_rebase_merge"),
                auto_merge: repository["allow_auto_merge"].as_bool() == Some(true),
                delete_branch_on_merge: repository["delete_branch_on_merge"].as_bool()
                    == Some(true),
            },
            viewer,
            permissions: Permissions {
                write,
                author: is_author,
                approval_advisory: !write && !is_author,
            },
            behind_by,
            auto_merge_enabled: !v["auto_merge"].is_null(),
            auto_merge_method: v["auto_merge"]["merge_method"]
                .as_str()
                .map(|m| m.to_lowercase()),
            workflow_approvals_required: approvals,
            maintainer_can_modify: v["maintainer_can_modify"].as_bool().unwrap_or(false),
            comment_count: v["comments"].as_u64().unwrap_or(0)
                + v["review_comments"].as_u64().unwrap_or(0),
            commit_count: v["commits"].as_u64().unwrap_or(0),
            stack: self.stack_of(host, repo, number).ok().flatten(),
        })
    }

    /// The comments, review threads and commits (T3's `PullRequestActivity`).
    pub fn page_activity(&self, host: &str, repo: &str, number: u64) -> Result<Activity, String> {
        let comments = self.conversation(host, repo, number)?;
        let (threads, threads_truncated) = self.review_threads(host, repo, number)?;
        let mut commits = vec![];
        for page in 1..=COMMIT_PAGES {
            let list = self.api(
                host,
                &[&format!(
                    "repos/{repo}/pulls/{number}/commits?per_page=100&page={page}"
                )],
            )?;
            let list = list.as_array().cloned().unwrap_or_default();
            for c in &list {
                commits.push(CommitRow {
                    sha: c["sha"].as_str().unwrap_or_default().to_owned(),
                    headline: c["commit"]["message"]
                        .as_str()
                        .unwrap_or_default()
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                    committed_at: c["commit"]["committer"]["date"]
                        .as_str()
                        .or_else(|| c["commit"]["author"]["date"].as_str())
                        .unwrap_or_default()
                        .to_owned(),
                    author: actor_of(&c["author"]).or_else(|| {
                        c["commit"]["author"]["name"].as_str().map(|n| Actor {
                            login: n.to_owned(),
                            name: None,
                            is_bot: false,
                        })
                    }),
                });
            }
            if list.len() < 100 {
                break;
            }
        }
        let mut verdicts: Vec<(String, String)> = vec![];
        let reviews = self
            .api(
                host,
                &[&format!("repos/{repo}/pulls/{number}/reviews?per_page=100")],
            )
            .unwrap_or(Value::Null);
        for r in reviews.as_array().into_iter().flatten() {
            let (Some(who), Some(state)) = (r["user"]["login"].as_str(), r["state"].as_str())
            else {
                continue;
            };
            let outcome = match state.to_uppercase().as_str() {
                "APPROVED" => "approved",
                "CHANGES_REQUESTED" => "changes-requested",
                "DISMISSED" => "dismissed",
                _ => continue,
            };
            verdicts.retain(|(w, _)| !w.eq_ignore_ascii_case(who));
            verdicts.push((who.to_owned(), outcome.to_owned()));
        }
        Ok(Activity {
            comments,
            threads,
            threads_truncated,
            commits,
            verdicts,
        })
    }

    /// Workflow runs of a head commit that wait for a maintainer's approval.
    fn action_required_runs(&self, host: &str, repo: &str, sha: &str) -> Result<Vec<u64>, String> {
        let v = self.api(
            host,
            &[&format!(
                "repos/{repo}/actions/runs?head_sha={sha}&event=pull_request&status=action_required&per_page=100"
            )],
        )?;
        Ok(v["workflow_runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| r["id"].as_u64())
            .collect())
    }

    /// T3's `approve-workflows`: approves the runs of the head commit that wait.
    pub fn approve_workflows(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        expected_head: &str,
    ) -> Result<usize, String> {
        let head = self.pin_head(host, repo, number, expected_head)?;
        let runs = self.action_required_runs(host, repo, &head)?;
        if runs.is_empty() {
            return Err("No workflow runs are waiting for approval.".into());
        }
        for run in &runs {
            self.api_json(
                host,
                "POST",
                &format!("repos/{repo}/actions/runs/{run}/approve"),
                &json!({}),
            )?;
        }
        Ok(runs.len())
    }

    /// T3's `update-branch`: brings the head up to date with the base by merge or rebase,
    /// refusing when the head moved from `expected_head`.
    pub fn update_branch(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        expected_head: &str,
        rebase: bool,
    ) -> Result<(), String> {
        let head = self.pin_head(host, repo, number, expected_head)?;
        let id = self.node_id(host, repo, number)?;
        self.graphql(
            host,
            UPDATE_BRANCH_MUTATION,
            json!({
                "pullRequestId": id,
                "expectedHeadOid": head,
                "updateMethod": if rebase { "REBASE" } else { "MERGE" },
            }),
        )
        .map(drop)
    }

    /// Turns auto-merge off (T3's `disable-auto-merge`).
    pub fn disable_auto_merge(&self, host: &str, repo: &str, number: u64) -> Result<(), String> {
        let id = self.node_id(host, repo, number)?;
        self.graphql(
            host,
            "mutation DisablePullRequestAutoMerge($pullRequestId: ID!) { disablePullRequestAutoMerge(input: { pullRequestId: $pullRequestId }) { pullRequest { id } } }",
            json!({ "pullRequestId": id }),
        )
        .map(drop)
    }

    /// T3's `revert`: GitHub opens a pull request that reverts a merged one.
    pub fn revert_pull_request(&self, host: &str, repo: &str, number: u64) -> Result<(), String> {
        let id = self.node_id(host, repo, number)?;
        self.graphql(
            host,
            "mutation RevertPullRequest($pullRequestId: ID!) { revertPullRequest(input: { pullRequestId: $pullRequestId }) { revertPullRequest { id } } }",
            json!({ "pullRequestId": id }),
        )
        .map(drop)
    }

    /// T3's `delete-branch`: removes the source branch of a closed or merged pull request while
    /// it still points at its head.
    pub fn delete_branch(&self, host: &str, repo: &str, number: u64) -> Result<(), String> {
        let v = self.api(host, &[&format!("repos/{repo}/pulls/{number}")])?;
        if v["state"].as_str() == Some("open") {
            return Err("Only a closed or merged pull request's branch can be deleted.".into());
        }
        let head_repo = v["head"]["repo"]["full_name"]
            .as_str()
            .ok_or("The source repository is gone, so the branch is too.")?;
        let branch = v["head"]["ref"].as_str().unwrap_or_default();
        if Some(branch)
            == self
                .api(host, &[&format!("repos/{head_repo}")])
                .ok()
                .as_ref()
                .and_then(|r| r["default_branch"].as_str())
        {
            return Err("That is the default branch; it is not deleted.".into());
        }
        let encoded = branch.replace('%', "%25").replace(' ', "%20");
        self.api_json(
            host,
            "DELETE",
            &format!("repos/{head_repo}/git/refs/heads/{encoded}"),
            &json!({}),
        )
        .map(drop)
    }

    /// One page of the pull request's artifacts (T3's `getPullRequestArtifacts`), five at a time
    /// as each carries its whole body.
    pub fn artifacts(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        page: u64,
        head: Option<&str>,
    ) -> Result<Artifacts, String> {
        let commit = head.map_or_else(String::new, |sha| format!("&commit_oid={sha}"));
        let (v, has_next_page) = self.api_page(
            host,
            &format!("repos/{repo}/pulls/{number}/artifacts?per_page=5&page={page}{commit}"),
        )?;
        let text = |v: &Value| v.as_str().map(str::to_owned);
        let items = v
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| {
                Some(ArtifactRow {
                    number: a["number"].as_u64()?,
                    name: text(&a["name"])?,
                    kind: text(&a["type"])?,
                    body: text(&a["body"]).unwrap_or_default(),
                    commit_sha: text(&a["commit_oid"]),
                    updated_at: text(&a["updated_at"]).unwrap_or_default(),
                    author: text(&a["updated_by_actor"]["login"]),
                })
            })
            .collect();
        Ok(Artifacts {
            items,
            has_next_page,
        })
    }

    /// Each changed file's viewed mark on GitHub: `VIEWED`, `UNVIEWED` or `DISMISSED` (changed
    /// since it was marked).
    pub fn files_viewed(
        &self,
        host: &str,
        repo: &str,
        number: u64,
    ) -> Result<BTreeMap<String, String>, String> {
        let (owner, name) = split_repo(repo);
        let mut out = BTreeMap::new();
        let mut after: Option<String> = None;
        for _ in 0..FILES_VIEWED_PAGES {
            let data = self.graphql(
                host,
                FILES_VIEWED_QUERY,
                json!({ "owner": owner, "name": name, "number": number, "after": after }),
            )?;
            let page = &data["repository"]["pullRequest"]["files"];
            for f in page["nodes"].as_array().into_iter().flatten() {
                if let (Some(path), Some(state)) =
                    (f["path"].as_str(), f["viewerViewedState"].as_str())
                {
                    out.insert(path.to_owned(), state.to_owned());
                }
            }
            if page["pageInfo"]["hasNextPage"] != true {
                break;
            }
            after = page["pageInfo"]["endCursor"].as_str().map(str::to_owned);
            if after.is_none() {
                break;
            }
        }
        Ok(out)
    }

    /// Ticks or clears a file's viewed mark on GitHub.
    pub fn set_file_viewed(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        path: &str,
        viewed: bool,
    ) -> Result<(), String> {
        let id = self.node_id(host, repo, number)?;
        self.graphql(
            host,
            SET_VIEWED_MUTATION,
            json!({ "pullRequestId": id, "path": path, "viewed": viewed }),
        )
        .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pr_page::parse_query;

    #[test]
    fn filters_become_search_qualifiers() {
        let f = parse_query("label:bug,\"good first\" -label:wip author:me draft:false review:required status:failure").filters;
        let q = filter_qualifiers(&f, "ada");
        assert_eq!(
            q,
            vec![
                "label:\"bug\",\"good first\"",
                "-label:\"wip\"",
                "author:\"ada\"",
                "draft:false",
                "review:required",
                "status:failure",
            ]
        );
    }

    #[test]
    fn urls_name_their_repository() {
        assert_eq!(
            repository_of_url("https://github.com/acme/widgets/pull/4"),
            Some(("github.com".into(), "acme/widgets".into()))
        );
        assert_eq!(repository_of_url("https://github.com/acme/widgets"), None);
    }
}
