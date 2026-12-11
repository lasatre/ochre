//! GitHub issues (T3's `GitHubIssueTracker.ts`, `gitHubIssueJson.ts`, `issues.graphql`), read
//! through `gh api`: GraphQL for listings, details and statuses, REST for writes. A scope is
//! `owner/name` and an issue key its number.

use serde_json::{Value, json};

use super::{
    Actor, AssigneeCandidate, Candidates, Capabilities, Category, Comment, CommentsPage, Create,
    Created, Event, EventRef, Involvement, Label, LabelCandidate, LinkInfo, LinkedPullRequest,
    ListQuery, ListState, Page, Reason, Sort, State, Summary, TResult, Target, Tracker,
    TrackerError, Update, ViewerPermissions, trimmed,
};
use crate::github::{Gh, NO_CREDENTIAL, NOT_AUTHENTICATED, RATE_LIMITED};

const KIND: &str = super::GITHUB;

const CAPABILITIES: Capabilities = Capabilities {
    create: true,
    edit: true,
    comment: true,
    labels: true,
    assignees: true,
    linked_pull_requests: true,
    events: true,
    search: true,
    internal_comments: false,
    reactions: true,
};

const ROW: &str = "fragment IssueRow on Issue { number title url state stateReason createdAt updatedAt closedAt author { login avatarUrl ... on User { name } } }";
const STATUS_FIELDS: &str = "fragment PlanningStatusFields on PlanningStatus { id name category { key state stateReason } }";
const ACTOR: &str = "login avatarUrl";
const REACTIONS: &str = "reactionGroups { content viewerHasReacted reactors(first: 10) { totalCount nodes { __typename ... on User { login } ... on Bot { login } ... on Organization { login } ... on Mannequin { login } } } }";
const CROSS_SOURCE: &str = "source { __typename ... on PullRequest { number title url state isDraft repository { nameWithOwner } } ... on Issue { number url repository { nameWithOwner } } }";

fn search_body(status: bool) -> String {
    format!(
        "pageInfo {{ hasNextPage endCursor }} nodes {{ ... on Issue {{ ...IssueRow {} assignees(first: 20) {{ nodes {{ login name avatarUrl }} }} labels(first: 20) {{ nodes {{ name color }} }} comments {{ totalCount }} }} }}",
        if status {
            "status { ...PlanningStatusFields }"
        } else {
            ""
        }
    )
}

fn search_query(status: bool) -> String {
    format!(
        "{ROW} {} query {}($q: String!, $cursor: String, $rows: Int!) {{ search(query: $q, type: ISSUE, first: $rows, after: $cursor) {{ {} }} }}",
        if status { STATUS_FIELDS } else { "" },
        if status {
            "IssueSearchWithStatus"
        } else {
            "IssueSearch"
        },
        search_body(status)
    )
}

fn detail_fields() -> String {
    format!(
        "fragment IssueDetailFields on Issue {{ ...IssueRow assignees(first: 100) {{ pageInfo {{ hasNextPage endCursor }} nodes {{ login name avatarUrl }} }} labels(first: 100) {{ pageInfo {{ hasNextPage endCursor }} nodes {{ name color }} }} body {REACTIONS} viewerCanUpdate viewerCanClose viewerCanReopen comments(last: 100) {{ totalCount pageInfo {{ hasPreviousPage startCursor }} nodes {{ id author {{ {ACTOR} }} body createdAt url {REACTIONS} }} }} closedByPullRequestsReferences(first: 20, includeClosedPrs: true) {{ pageInfo {{ hasNextPage endCursor }} nodes {{ number title url state isDraft repository {{ nameWithOwner }} }} }} timelineItems(last: 100, itemTypes: [CLOSED_EVENT REOPENED_EVENT LABELED_EVENT UNLABELED_EVENT ASSIGNED_EVENT UNASSIGNED_EVENT RENAMED_TITLE_EVENT CROSS_REFERENCED_EVENT]) {{ nodes {{ __typename ... on ClosedEvent {{ id createdAt actor {{ {ACTOR} }} }} ... on ReopenedEvent {{ id createdAt actor {{ {ACTOR} }} }} ... on LabeledEvent {{ id createdAt actor {{ {ACTOR} }} label {{ name }} }} ... on UnlabeledEvent {{ id createdAt actor {{ {ACTOR} }} label {{ name }} }} ... on AssignedEvent {{ id createdAt actor {{ {ACTOR} }} assignee {{ ... on User {{ login name }} ... on Bot {{ login }} }} }} ... on UnassignedEvent {{ id createdAt actor {{ {ACTOR} }} assignee {{ ... on User {{ login name }} ... on Bot {{ login }} }} }} ... on RenamedTitleEvent {{ id createdAt actor {{ {ACTOR} }} currentTitle }} ... on CrossReferencedEvent {{ id createdAt actor {{ {ACTOR} }} {CROSS_SOURCE} }} }} }} }}"
    )
}

fn detail_query(status: bool) -> String {
    if status {
        format!(
            "{ROW} {STATUS_FIELDS} {} query IssueDetailWithStatus($owner: String!, $name: String!, $number: Int!) {{ viewer {{ login }} repository(owner: $owner, name: $name) {{ viewerPermission planningStatuses(first: 50) {{ nodes {{ ...PlanningStatusFields }} }} issue(number: $number) {{ ...IssueDetailFields viewerCanSetStatus status {{ ...PlanningStatusFields }} }} }} }}",
            detail_fields()
        )
    } else {
        format!(
            "{ROW} {} query IssueDetail($owner: String!, $name: String!, $number: Int!) {{ viewer {{ login }} repository(owner: $owner, name: $name) {{ viewerPermission issue(number: $number) {{ ...IssueDetailFields }} }} }}",
            detail_fields()
        )
    }
}

const COMMENTS_QUERY: &str = "query IssueComments($owner: String!, $name: String!, $number: Int!, $cursor: String!) { viewer { login } repository(owner: $owner, name: $name) { issue(number: $number) { comments(last: 100, before: $cursor) { pageInfo { hasPreviousPage startCursor } nodes { id author { login avatarUrl } body createdAt url reactionGroups { content viewerHasReacted reactors(first: 10) { totalCount nodes { __typename ... on User { login } ... on Bot { login } ... on Organization { login } ... on Mannequin { login } } } } } } } } }";
const LINK_QUERY: &str = "query IssueLinkMetadata($owner: String!, $name: String!, $number: Int!) { repository(owner: $owner, name: $name) { issue(number: $number) { number title url } } }";
const NODE_ID_QUERY: &str = "query IssueNodeId($owner: String!, $name: String!, $number: Int!) { repository(owner: $owner, name: $name) { issue(number: $number) { id state stateReason } } }";
const CANDIDATES_QUERY: &str = "query IssueCandidates($owner: String!, $name: String!) { repository(owner: $owner, name: $name) { labels(first: 100) { pageInfo { hasNextPage } nodes { name color description } } assignableUsers(first: 100) { pageInfo { hasNextPage } nodes { login name avatarUrl } } } }";
const COMMENT_SCOPE_QUERY: &str = "query IssueCommentScope($commentId: ID!) { node(id: $commentId) { __typename ... on IssueComment { issue { number repository { nameWithOwner } } } } }";
const ADD_REACTION: &str = "mutation AddReaction($subjectId: ID!, $content: ReactionContent!) { addReaction(input: { subjectId: $subjectId, content: $content }) { reaction { content } } }";
const REMOVE_REACTION: &str = "mutation RemoveReaction($subjectId: ID!, $content: ReactionContent!) { removeReaction(input: { subjectId: $subjectId, content: $content }) { reaction { content } } }";
const VIEWER_QUERY: &str = "query IssueViewer { viewer { login } }";
const COLLECTIONS_QUERY: &str = "query IssueCollections($owner: String!, $name: String!, $number: Int!, $labelsCursor: String, $assigneesCursor: String, $closingPullRequestsCursor: String, $withLabels: Boolean!, $withAssignees: Boolean!, $withClosingPullRequests: Boolean!) { repository(owner: $owner, name: $name) { issue(number: $number) { labels(first: 100, after: $labelsCursor) @include(if: $withLabels) { pageInfo { hasNextPage endCursor } nodes { name color } } assignees(first: 100, after: $assigneesCursor) @include(if: $withAssignees) { pageInfo { hasNextPage endCursor } nodes { login name avatarUrl } } closedByPullRequestsReferences(first: 100, after: $closingPullRequestsCursor, includeClosedPrs: true) @include(if: $withClosingPullRequests) { pageInfo { hasNextPage endCursor } nodes { number title url state isDraft repository { nameWithOwner } } } } } }";
const STATUSES_QUERY: &str = "fragment PlanningStatusFields on PlanningStatus { id name category { key state stateReason } } query IssueStatuses($owner: String!, $name: String!, $number: Int!) { repository(owner: $owner, name: $name) { planningStatuses(first: 50) { nodes { ...PlanningStatusFields } } issue(number: $number) { viewerCanSetStatus status { ...PlanningStatusFields } } } }";
const SET_STATUS: &str = "mutation SetIssueStatus($issueId: ID!, $statusId: ID!) { setIssueStatus(input: { issueId: $issueId, statusId: $statusId }) { clientMutationId } }";

/// What an issue can be moved to in a repository without issue statuses.
fn plain_states() -> Vec<State> {
    vec![
        State::open("Open"),
        State::closed("Completed", Some("completed")),
        State::closed("Not planned", Some("not-planned")),
        State::closed("Duplicate", Some("duplicate")),
    ]
}

/// Issue statuses are a github.com preview; Enterprise Server rejects a query that names them.
fn asks_statuses(host: &str) -> bool {
    host.eq_ignore_ascii_case("github.com")
}

/// GitHub refused the status fields themselves, as it may for an account the preview skips.
fn statuses_refused(message: &str) -> bool {
    let m = message.to_lowercase();
    m.contains("planningstatus") || m.contains("viewercansetstatus") || m.contains("status")
}

pub struct GitHubTracker {
    pub gh: Gh,
}

/// The GitHub CLI's failure as the tracker's (T3's `reasonFor`/`FAILURE_DETAIL`).
fn fail(operation: &'static str, message: String) -> TrackerError {
    let (reason, detail) = if message == NO_CREDENTIAL {
        (
            Reason::MissingTool,
            "GitHub CLI is not installed.".to_owned(),
        )
    } else if message == NOT_AUTHENTICATED {
        (
            Reason::Unauthenticated,
            "GitHub authentication is unavailable. Sign in and retry.".to_owned(),
        )
    } else if message == RATE_LIMITED {
        (
            Reason::RateLimited,
            "GitHub API rate limit exceeded.".to_owned(),
        )
    } else if message.contains("Could not resolve to") || message.contains("Not Found") {
        (
            Reason::NotFound,
            "GitHub could not find the requested issue.".to_owned(),
        )
    } else {
        (Reason::Failed, message)
    };
    TrackerError::new(KIND, operation, reason, detail)
}

fn invalid(operation: &'static str, detail: &str) -> TrackerError {
    TrackerError::failed(KIND, operation, detail)
}

fn not_found(operation: &'static str) -> TrackerError {
    TrackerError::not_found(
        KIND,
        operation,
        "GitHub could not find the requested issue.",
    )
}

/// `(owner, name)` of a scope GitHub can address.
fn repository(scope: &str, operation: &'static str) -> TResult<(String, String)> {
    let ok = scope.split_once('/').is_some_and(|(owner, name)| {
        let owner_ok = owner
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
            && owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        let name_ok = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
            && name != "."
            && name != "..";
        owner_ok && name_ok
    });
    if !ok {
        return Err(invalid(
            operation,
            "A repository was named that GitHub cannot address.",
        ));
    }
    let (o, n) = scope.split_once('/').unwrap_or_default();
    Ok((o.to_owned(), n.to_owned()))
}

struct IssueRef {
    owner: String,
    name: String,
    number: u64,
    path: String,
}

fn issue_ref(t: &Target, operation: &'static str) -> TResult<IssueRef> {
    let (owner, name) = repository(&t.scope, operation)?;
    let number = t
        .key
        .parse::<u64>()
        .ok()
        .filter(|n| *n >= 1 && *n <= 2_147_483_647 && t.key.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| not_found(operation))?;
    let path = format!("repos/{owner}/{name}/issues/{number}");
    Ok(IssueRef {
        owner,
        name,
        number,
        path,
    })
}

/// Quoted, so no character in it can start a qualifier of its own.
fn quoted(v: &str) -> String {
    format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
}

pub(crate) fn search_text(q: &ListQuery) -> String {
    let mut parts = vec!["is:issue".to_owned(), format!("repo:{}", q.scope.trim())];
    match q.state {
        ListState::All => {}
        ListState::Open => parts.push("is:open".into()),
        ListState::Closed => parts.push("is:closed".into()),
    }
    let qualifier = match q.whose.involvement {
        Involvement::All => None,
        Involvement::Assigned => Some("assignee"),
        Involvement::Authored => Some("author"),
        Involvement::Mentioned => Some("mentions"),
    };
    if let Some(qualifier) = qualifier {
        parts.push(format!("{qualifier}:{}", q.whose.viewer));
    }
    for label in &q.labels {
        parts.push(format!("label:{}", quoted(label)));
    }
    if let Some(a) = &q.assignee {
        parts.push(format!("assignee:{}", quoted(a)));
    }
    parts.push(format!(
        "sort:{}-desc",
        match q.sort {
            Sort::Updated => "updated",
            Sort::Created => "created",
        }
    ));
    for word in q.query.as_deref().unwrap_or_default().split_whitespace() {
        parts.push(quoted(word));
    }
    parts.join(" ")
}

fn actor(v: &Value) -> Option<Actor> {
    let login = trimmed(&v["login"])?;
    Some(Actor {
        login,
        name: trimmed(&v["name"]),
        avatar_url: trimmed(&v["avatarUrl"]),
        is_bot: false,
    })
}

fn actors(v: &Value) -> Vec<Actor> {
    v["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(actor)
        .collect()
}

fn labels(v: &Value) -> Vec<Label> {
    v["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| {
            Some(Label {
                name: trimmed(&l["name"])?,
                color: trimmed(&l["color"]),
            })
        })
        .collect()
}

/// A status's category decides whether it opens or closes the issue, and why it closed.
fn planning_state(status: &Value) -> State {
    let name = status["name"].as_str().unwrap_or_default();
    if status["category"]["state"].as_str() != Some("CLOSED") {
        return State::open(name);
    }
    let reason = status["category"]["stateReason"].as_str();
    State::closed(
        name,
        reason
            .filter(|r| *r != "REOPENED")
            .map(|r| r.to_lowercase().replace('_', "-"))
            .as_deref(),
    )
}

fn issue_state(state: &Value, reason: &Value, status: &Value) -> State {
    if status.is_object() {
        return planning_state(status);
    }
    if state.as_str().map(|s| s.trim().to_uppercase()).as_deref() != Some("CLOSED") {
        return State::open("Open");
    }
    match reason.as_str().map(|s| s.trim().to_uppercase()).as_deref() {
        Some("COMPLETED") => State::closed("Completed", Some("completed")),
        Some("NOT_PLANNED") => State::closed("Not planned", Some("not-planned")),
        Some("DUPLICATE") => State::closed("Duplicate", Some("duplicate")),
        _ => State::closed("Closed", None),
    }
}

fn summary(raw: &Value, status: &Value) -> Summary {
    let number = raw["number"].as_u64().unwrap_or_default();
    Summary {
        key: number.to_string(),
        display_key: format!("#{number}"),
        title: raw["title"].as_str().unwrap_or_default().to_owned(),
        url: raw["url"].as_str().unwrap_or_default().to_owned(),
        author: actor(&raw["author"]),
        state: issue_state(&raw["state"], &raw["stateReason"], status),
        created_at: raw["createdAt"].as_str().unwrap_or_default().to_owned(),
        updated_at: raw["updatedAt"].as_str().unwrap_or_default().to_owned(),
        closed_at: trimmed(&raw["closedAt"]),
        assignees: actors(&raw["assignees"]),
        labels: labels(&raw["labels"]),
        comment_count: raw["comments"]["totalCount"].as_u64().unwrap_or_default(),
        ..Summary::default()
    }
}

fn pr_state(v: &Value) -> String {
    match v.as_str().map(|s| s.trim().to_uppercase()).as_deref() {
        Some("MERGED") => "merged",
        Some("CLOSED") => "closed",
        _ => "open",
    }
    .to_owned()
}

fn linked_pr(raw: &Value, closes: bool) -> Option<LinkedPullRequest> {
    let number = raw["number"].as_u64()?;
    Some(LinkedPullRequest {
        repository: raw["repository"]["nameWithOwner"].as_str()?.to_owned(),
        number,
        title: raw["title"].as_str().unwrap_or_default().to_owned(),
        url: raw["url"].as_str().unwrap_or_default().to_owned(),
        state: pr_state(&raw["state"]),
        is_draft: raw["isDraft"].as_bool().unwrap_or(false),
        closes_issue: closes,
    })
}

fn event_fields(raw: &Value) -> Option<(&'static str, Option<String>, Option<EventRef>)> {
    Some(match raw["__typename"].as_str()? {
        "ClosedEvent" => ("closed", None, None),
        "ReopenedEvent" => ("reopened", None, None),
        "LabeledEvent" => ("labeled", trimmed(&raw["label"]["name"]), None),
        "UnlabeledEvent" => ("unlabeled", trimmed(&raw["label"]["name"]), None),
        "AssignedEvent" => ("assigned", trimmed(&raw["assignee"]["login"]), None),
        "UnassignedEvent" => ("unassigned", trimmed(&raw["assignee"]["login"]), None),
        "RenamedTitleEvent" => ("renamed", trimmed(&raw["currentTitle"]), None),
        "CrossReferencedEvent" => {
            let source = &raw["source"];
            let typed = matches!(source["__typename"].as_str(), Some("PullRequest" | "Issue"));
            let repo = trimmed(&source["repository"]["nameWithOwner"]);
            let number = source["number"].as_u64().filter(|n| *n > 0);
            let (Some(repo), Some(number), true) = (repo, number, typed) else {
                return Some(("referenced", None, None));
            };
            let reference = trimmed(&source["url"]).map(|url| EventRef {
                repository: repo.clone(),
                number,
                kind: if source["__typename"] == "PullRequest" {
                    "pull-request".into()
                } else {
                    "issue".into()
                },
                url,
            });
            ("referenced", Some(format!("{repo}#{number}")), reference)
        }
        _ => return None,
    })
}

/// The reactions of an issue or comment node: only the kinds someone used, in GitHub's order;
/// `mine` is set when the viewer reacted (GraphQL names no reaction id).
fn reactions_of(node: &Value) -> Option<Vec<crate::github_pr::Reaction>> {
    let groups = node["reactionGroups"].as_array()?;
    Some(
        groups
            .iter()
            .filter_map(|g| {
                let count = g["reactors"]["totalCount"].as_u64().filter(|n| *n > 0)?;
                Some(crate::github_pr::Reaction {
                    content: crate::github_pr::rest_content(g["content"].as_str()?)?.to_owned(),
                    count,
                    actors: g["reactors"]["nodes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|n| n["login"].as_str().map(str::to_owned))
                        .collect(),
                    mine: (g["viewerHasReacted"] == true).then_some(1),
                })
            })
            .collect(),
    )
}

fn comment_list(v: &Value) -> Vec<Comment> {
    v["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            Some(Comment {
                id: trimmed(&c["id"])?,
                author: actor(&c["author"]),
                body: c["body"].as_str().unwrap_or_default().to_owned(),
                created_at: c["createdAt"].as_str().unwrap_or_default().to_owned(),
                url: trimmed(&c["url"]),
                internal: false,
                reactions: reactions_of(c),
            })
        })
        .collect()
}

fn previous_cursor(page: &Value) -> Option<String> {
    (page["hasPreviousPage"].as_bool() == Some(true))
        .then(|| trimmed(&page["startCursor"]))
        .flatten()
}

fn planning_statuses(repo: &Value) -> Vec<Value> {
    repo["planningStatuses"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n.is_object())
        .cloned()
        .collect()
}

fn permissions(repo: &Value, issue: &Value, has_statuses: bool) -> ViewerPermissions {
    let can_update = issue["viewerCanUpdate"].as_bool() != Some(false);
    let can_triage = matches!(
        repo["viewerPermission"]
            .as_str()
            .map(|s| s.trim().to_uppercase())
            .as_deref(),
        Some("ADMIN" | "MAINTAIN" | "WRITE" | "TRIAGE")
    );
    // Triage may close and reopen an issue it may not edit, so this is not `viewerCanUpdate`.
    let set_state = if has_statuses && issue["viewerCanSetStatus"].is_boolean() {
        issue["viewerCanSetStatus"].as_bool().unwrap_or(true)
    } else if issue["state"] == "CLOSED" {
        issue["viewerCanReopen"].as_bool().unwrap_or(true)
    } else {
        issue["viewerCanClose"].as_bool().unwrap_or(true)
    };
    ViewerPermissions {
        set_state,
        comment: true,
        edit: can_update,
        labels: can_triage,
        assignees: can_triage,
    }
}

impl GitHubTracker {
    fn gql(
        &self,
        host: &str,
        operation: &'static str,
        query: &str,
        variables: Value,
    ) -> TResult<Value> {
        self.gh
            .graphql(host, query, variables)
            .map_err(|m| fail(operation, m))
    }

    /// An issue's node id, proving it is an Issue before writing: REST issue endpoints also
    /// accept pull requests.
    fn verified(
        &self,
        host: &str,
        t: &Target,
        operation: &'static str,
    ) -> TResult<(IssueRef, Value)> {
        let r = issue_ref(t, operation)?;
        let data = self.gql(
            host,
            operation,
            NODE_ID_QUERY,
            json!({ "owner": r.owner, "name": r.name, "number": r.number }),
        )?;
        let found = data["repository"]["issue"].clone();
        if !found.is_object() {
            return Err(not_found(operation));
        }
        Ok((r, found))
    }

    fn statuses(
        &self,
        host: &str,
        r: &IssueRef,
        operation: &'static str,
    ) -> TResult<Option<Value>> {
        if !asks_statuses(host) {
            return Ok(None);
        }
        match self.gql(
            host,
            operation,
            STATUSES_QUERY,
            json!({ "owner": r.owner, "name": r.name, "number": r.number }),
        ) {
            Ok(d) => Ok(Some(d["repository"].clone())),
            Err(e) if statuses_refused(&e.detail) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

impl Tracker for GitHubTracker {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }

    fn viewer(&self, host: &str) -> TResult<String> {
        let d = self.gql(host, "getViewer", VIEWER_QUERY, json!({}))?;
        trimmed(&d["viewer"]["login"])
            .ok_or_else(|| invalid("getViewer", "GitHub did not name the signed-in account."))
    }

    fn list(&self, q: &ListQuery) -> TResult<Page> {
        repository(&q.scope, "listIssues")?;
        let vars = json!({
            "q": search_text(q),
            "cursor": q.cursor,
            "rows": q.limit.clamp(1, 100),
        });
        let read =
            |status: bool| self.gql(&q.host, "listIssues", &search_query(status), vars.clone());
        let data = if asks_statuses(&q.host) {
            match read(true) {
                Ok(d) => d,
                Err(e) if statuses_refused(&e.detail) => read(false)?,
                Err(e) => return Err(e),
            }
        } else {
            read(false)?
        };
        let search = &data["search"];
        let items = search["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|n| n["number"].is_u64())
            .map(|n| summary(n, &n["status"]))
            .collect();
        let next_cursor = (search["pageInfo"]["hasNextPage"] == true)
            .then(|| trimmed(&search["pageInfo"]["endCursor"]))
            .flatten();
        Ok(Page { items, next_cursor })
    }

    fn issue(&self, t: &Target) -> TResult<super::Detail> {
        let r = issue_ref(t, "getIssue")?;
        let vars = json!({ "owner": r.owner, "name": r.name, "number": r.number });
        let (data, status_read) = if asks_statuses(&t.host) {
            match self.gql(&t.host, "getIssue", &detail_query(true), vars.clone()) {
                Ok(d) => {
                    let repo = d["repository"].clone();
                    (d, Some(repo))
                }
                Err(e) if statuses_refused(&e.detail) => (
                    self.gql(&t.host, "getIssue", &detail_query(false), vars)?,
                    None,
                ),
                Err(e) => return Err(e),
            }
        } else {
            (
                self.gql(&t.host, "getIssue", &detail_query(false), vars)?,
                None,
            )
        };
        let repo = &data["repository"];
        let mut raw = repo["issue"].clone();
        if !raw.is_object() {
            return Err(not_found("getIssue"));
        }
        // Editing replaces labels and assignees, and a closing reference can sit past the first
        // page. Finish their pages before handing the issue to a client.
        let mut more_labels = vec![];
        let mut more_assignees = vec![];
        let mut closing: Vec<Value> = raw["closedByPullRequestsReferences"]["nodes"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let mut labels_page = raw["labels"]["pageInfo"].clone();
        let mut assignees_page = raw["assignees"]["pageInfo"].clone();
        let mut closing_page = raw["closedByPullRequestsReferences"]["pageInfo"].clone();
        let mut seen = std::collections::BTreeSet::new();
        let pending = |p: &Value| p["hasNextPage"] == true;
        while pending(&labels_page) || pending(&assignees_page) || pending(&closing_page) {
            let cursor = |p: &Value| pending(p).then(|| trimmed(&p["endCursor"])).flatten();
            let (lc, ac, cc) = (
                cursor(&labels_page),
                cursor(&assignees_page),
                cursor(&closing_page),
            );
            let missing = (pending(&labels_page) && lc.is_none())
                || (pending(&assignees_page) && ac.is_none())
                || (pending(&closing_page) && cc.is_none());
            if missing || !seen.insert(format!("{lc:?} {ac:?} {cc:?}")) {
                return Err(invalid(
                    "getIssue",
                    "GitHub did not return complete issue labels, assignees or linked pull requests.",
                ));
            }
            let page = self.gql(
                &t.host,
                "getIssue",
                COLLECTIONS_QUERY,
                json!({
                    "owner": r.owner, "name": r.name, "number": r.number,
                    "labelsCursor": lc, "assigneesCursor": ac, "closingPullRequestsCursor": cc,
                    "withLabels": lc.is_some(), "withAssignees": ac.is_some(),
                    "withClosingPullRequests": cc.is_some(),
                }),
            )?;
            let next = &page["repository"]["issue"];
            if !next.is_object() {
                return Err(not_found("getIssue"));
            }
            if lc.is_some() {
                more_labels.extend(labels(&next["labels"]));
                labels_page = next["labels"]["pageInfo"].clone();
            }
            if ac.is_some() {
                more_assignees.extend(actors(&next["assignees"]));
                assignees_page = next["assignees"]["pageInfo"].clone();
            }
            if cc.is_some() {
                closing.extend(
                    next["closedByPullRequestsReferences"]["nodes"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default(),
                );
                closing_page = next["closedByPullRequestsReferences"]["pageInfo"].clone();
            }
        }
        let status = status_read
            .as_ref()
            .map_or(Value::Null, |s| s["issue"]["status"].clone());
        if let Some(s) = status_read.as_ref()
            && let Some(can) = s["issue"].get("viewerCanSetStatus")
        {
            raw["viewerCanSetStatus"] = can.clone();
        }
        let statuses = status_read
            .as_ref()
            .map(planning_statuses)
            .unwrap_or_default();

        // Closing references lead; a cross-reference seen twice is filed under the stronger one.
        let mut links: Vec<LinkedPullRequest> = vec![];
        let key = |l: &LinkedPullRequest| format!("{}#{}", l.repository.to_lowercase(), l.number);
        for node in &closing {
            if let Some(l) = linked_pr(node, true)
                && !links.iter().any(|o| key(o) == key(&l))
            {
                links.push(l);
            }
        }
        let mut events = vec![];
        for item in raw["timelineItems"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if item["__typename"] == "CrossReferencedEvent"
                && item["source"]["__typename"] == "PullRequest"
                && let Some(l) = linked_pr(&item["source"], false)
                && !links.iter().any(|o| key(o) == key(&l))
            {
                links.push(l);
            }
            let Some((kind, detail, reference)) = event_fields(item) else {
                continue;
            };
            let (Some(id), Some(created_at)) = (trimmed(&item["id"]), trimmed(&item["createdAt"]))
            else {
                continue;
            };
            events.push(Event {
                id,
                kind: kind.to_owned(),
                actor: actor(&item["actor"]),
                created_at,
                detail,
                reference,
            });
        }
        let mut s = summary(&raw, &status);
        s.labels.extend(more_labels);
        s.assignees.extend(more_assignees);
        let viewer = trimmed(&data["viewer"]["login"]);
        let states = if statuses.is_empty() {
            plain_states()
        } else {
            statuses.iter().map(planning_state).collect()
        };
        Ok(super::Detail {
            summary: s,
            viewer,
            viewer_permissions: permissions(repo, &raw, !statuses.is_empty()),
            states,
            body: raw["body"].as_str().unwrap_or_default().to_owned(),
            reactions: reactions_of(&raw),
            comments: comment_list(&raw["comments"]),
            comments_cursor: previous_cursor(&raw["comments"]["pageInfo"]),
            events,
            linked_pull_requests: links,
            ..super::Detail::default()
        })
    }

    fn link(&self, t: &Target) -> TResult<LinkInfo> {
        let r = issue_ref(t, "getIssue")?;
        let d = self.gql(
            &t.host,
            "getIssue",
            LINK_QUERY,
            json!({ "owner": r.owner, "name": r.name, "number": r.number }),
        )?;
        let found = &d["repository"]["issue"];
        let number = found["number"]
            .as_u64()
            .ok_or_else(|| not_found("getIssue"))?;
        Ok(LinkInfo {
            display_key: format!("#{number}"),
            title: found["title"].as_str().unwrap_or_default().to_owned(),
            url: found["url"].as_str().unwrap_or_default().to_owned(),
        })
    }

    fn comments(&self, t: &Target, cursor: &str) -> TResult<CommentsPage> {
        let r = issue_ref(t, "getComments")?;
        let d = self.gql(
            &t.host,
            "getComments",
            COMMENTS_QUERY,
            json!({ "owner": r.owner, "name": r.name, "number": r.number, "cursor": cursor }),
        )?;
        let comments = &d["repository"]["issue"]["comments"];
        if !comments.is_object() {
            return Err(not_found("getComments"));
        }
        Ok(CommentsPage {
            comments: comment_list(comments),
            next_cursor: previous_cursor(&comments["pageInfo"]),
        })
    }

    fn create(&self, c: &Create) -> TResult<Created> {
        let (owner, name) = repository(&c.scope, "create")?;
        let v = self
            .gh
            .api_json(
                &c.host,
                "POST",
                &format!("repos/{owner}/{name}/issues"),
                &json!({
                    "title": c.title, "body": c.body,
                    "labels": c.labels, "assignees": c.assignees,
                }),
            )
            .map_err(|m| fail("create", m))?;
        match (v["number"].as_u64(), trimmed(&v["html_url"])) {
            (Some(n), Some(url)) => Ok(Created {
                key: n.to_string(),
                display_key: format!("#{n}"),
                url,
            }),
            _ => Err(invalid(
                "create",
                "GitHub returned an unreadable create response.",
            )),
        }
    }

    fn comment(&self, t: &Target, body: &str, _audience: Option<&str>) -> TResult<()> {
        let (r, _) = self.verified(&t.host, t, "comment")?;
        self.gh
            .api_json(
                &t.host,
                "POST",
                &format!("{}/comments", r.path),
                &json!({ "body": body }),
            )
            .map(drop)
            .map_err(|m| fail("comment", m))
    }

    fn update(&self, t: &Target, u: &Update) -> TResult<()> {
        let (r, _) = self.verified(&t.host, t, "update")?;
        let mut body = serde_json::Map::new();
        if let Some(v) = &u.title {
            body.insert("title".into(), json!(v));
        }
        if let Some(v) = &u.body {
            body.insert("body".into(), json!(v));
        }
        if let Some(v) = &u.labels {
            body.insert("labels".into(), json!(v));
        }
        if let Some(v) = &u.assignees {
            body.insert("assignees".into(), json!(v));
        }
        let answer = self
            .gh
            .api_json(&t.host, "PATCH", &r.path, &Value::Object(body))
            .map_err(|m| fail("update", m))?;
        // Without triage access GitHub drops labels and assignees and still answers success.
        let names = |v: &Value, field: &str| -> Option<std::collections::BTreeSet<String>> {
            Some(
                v[field]
                    .as_array()?
                    .iter()
                    .filter_map(|x| {
                        x.as_str()
                            .or_else(|| x["name"].as_str())
                            .or_else(|| x["login"].as_str())
                    })
                    .map(|s| s.trim().to_lowercase())
                    .collect(),
            )
        };
        let same = |wanted: &[String], applied: Option<std::collections::BTreeSet<String>>| {
            let Some(applied) = applied else { return true };
            let wanted: std::collections::BTreeSet<String> =
                wanted.iter().map(|s| s.trim().to_lowercase()).collect();
            wanted == applied
        };
        if u.labels
            .as_ref()
            .is_some_and(|l| !same(l, names(&answer, "labels")))
            || u.assignees
                .as_ref()
                .is_some_and(|a| !same(a, names(&answer, "assignees")))
        {
            return Err(invalid(
                "update",
                "GitHub did not apply the labels or assignees. Changing them needs triage access to the repository.",
            ));
        }
        Ok(())
    }

    fn set_reaction(
        &self,
        t: &Target,
        subject: Option<&str>,
        content: &str,
        reacted: bool,
    ) -> TResult<()> {
        let (r, found) = self.verified(&t.host, t, "setReaction")?;
        let subject_id = match subject {
            None => found["id"].as_str().unwrap_or_default().to_owned(),
            Some(comment) => {
                // Node ids are global: prove the comment belongs to this issue before writing.
                let data = self.gql(
                    &t.host,
                    "setReaction",
                    COMMENT_SCOPE_QUERY,
                    json!({ "commentId": comment }),
                )?;
                let node = &data["node"];
                if node["__typename"] != "IssueComment"
                    || node["issue"]["number"].as_u64() != Some(r.number)
                    || !node["issue"]["repository"]["nameWithOwner"]
                        .as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case(&format!("{}/{}", r.owner, r.name)))
                {
                    return Err(invalid(
                        "setReaction",
                        "The comment does not belong to the selected issue.",
                    ));
                }
                comment.to_owned()
            }
        };
        let content = crate::github_pr::graphql_content(content)
            .ok_or_else(|| invalid("setReaction", "That is not a reaction."))?;
        self.gql(
            &t.host,
            "setReaction",
            if reacted {
                ADD_REACTION
            } else {
                REMOVE_REACTION
            },
            json!({ "subjectId": subject_id, "content": content }),
        )
        .map(drop)
    }

    fn set_state(&self, t: &Target, state: &str) -> TResult<()> {
        let (r, found) = self.verified(&t.host, t, "setState")?;
        let id = found["id"].as_str().unwrap_or_default().to_owned();
        let statuses = self
            .statuses(&t.host, &r, "setState")?
            .map(|s| planning_statuses(&s))
            .unwrap_or_default();
        let status = statuses.iter().find(|s| s["name"] == state);
        // Closing as a duplicate through a status needs the original issue, which nothing here
        // names; closing it over REST leaves GitHub to pick the duplicate status.
        if let Some(s) = status
            && s["category"]["key"] != "duplicate"
        {
            return self
                .gql(
                    &t.host,
                    "setState",
                    SET_STATUS,
                    json!({ "issueId": id, "statusId": s["id"] }),
                )
                .map(drop);
        }
        if status.is_none() && !statuses.is_empty() {
            return Err(invalid(
                "setState",
                &format!("This repository has no \"{state}\" issue status."),
            ));
        }
        let wanted = match status {
            Some(s) => planning_state(s),
            None => plain_states()
                .into_iter()
                .find(|c| c.name == state)
                .ok_or_else(|| {
                    invalid(
                        "setState",
                        &format!("A GitHub issue has no \"{state}\" state."),
                    )
                })?,
        };
        let reason = wanted.close_reason.as_deref().map(|r| r.replace('-', "_"));
        // GitHub ignores `state_reason` unless the state changes, and would answer with success.
        if let Some(reason) = &reason
            && found["state"] == "CLOSED"
            && found["stateReason"]
                .as_str()
                .map(str::to_lowercase)
                .as_deref()
                != Some(reason.as_str())
        {
            return Err(invalid(
                "setState",
                "GitHub cannot change why a closed issue was closed. Reopen it, then close it again.",
            ));
        }
        let mut body = json!({ "state": match wanted.category {
            Category::Open => "open",
            Category::Closed => "closed",
        } });
        if let Some(reason) = reason {
            body["state_reason"] = json!(reason);
        }
        self.gh
            .api_json(&t.host, "PATCH", &r.path, &body)
            .map(drop)
            .map_err(|m| fail("setState", m))
    }

    fn candidates(&self, host: &str, scope: &str, _query: Option<&str>) -> TResult<Candidates> {
        let (owner, name) = repository(scope, "listCandidates")?;
        let d = self.gql(
            host,
            "listCandidates",
            CANDIDATES_QUERY,
            json!({ "owner": owner, "name": name }),
        )?;
        let repo = &d["repository"];
        if !repo.is_object() {
            return Err(not_found("listCandidates"));
        }
        let labels = repo["labels"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| {
                Some(LabelCandidate {
                    name: l["name"].as_str()?.to_owned(),
                    color: trimmed(&l["color"]),
                    description: l["description"].as_str().map(str::to_owned),
                })
            })
            .collect();
        let assignees = actors(&repo["assignableUsers"])
            .into_iter()
            .map(|a| AssigneeCandidate {
                id: a.login.clone(),
                actor: a,
            })
            .collect();
        Ok(Candidates {
            labels,
            assignees,
            assignee_search: false,
            truncated: repo["labels"]["pageInfo"]["hasNextPage"] == true
                || repo["assignableUsers"]["pageInfo"]["hasNextPage"] == true,
        })
    }
}

/// `https://<host>/<owner>/<repo>/issues/<n>`, with the host.
pub fn parse_issue_url(url: &str) -> Option<(String, String, String)> {
    let u = url::Url::parse(url).ok()?;
    if !matches!(u.scheme(), "https" | "http") {
        return None;
    }
    let host = u.host_str()?.to_lowercase();
    let host = match u.port() {
        Some(p) if !matches!((u.scheme(), p), ("https", 443) | ("http", 80)) => {
            format!("{host}:{p}")
        }
        _ => host,
    };
    let mut parts = u.path_segments()?;
    let (owner, repo, kind, number) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    (kind == "issues"
        && !owner.is_empty()
        && !repo.is_empty()
        && number.parse::<u64>().is_ok_and(|n| n > 0))
    .then(|| (host, format!("{owner}/{repo}"), number.to_owned()))
}
