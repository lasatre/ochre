//! Linear (T3's `packages/issue-tracker-linear`): GraphQL over `https://api.linear.app/graphql`
//! with the personal API key as the raw `authorization` header (no `Bearer`). A scope is a team
//! key (`ENG`) and an issue key its identifier (`ENG-123`). A workflow state is closed when its
//! type is `completed`, `canceled` or `duplicate`.

use std::time::Duration;

use serde_json::{Value, json};

use super::{
    Actor, AssigneeCandidate, Candidates, Capabilities, Comment, CommentsPage, Create, Created,
    Credential, Event, Involvement, IssueUrl, Label, LabelCandidate, LinkedPullRequest, ListQuery,
    ListState, Page, Probe, Reason, Scope, Sort, State, Summary, TResult, Target, Tracker,
    TrackerError, Update, ViewerPermissions, trimmed,
};

const KIND: &str = super::LINEAR;
pub const HOST: &str = "linear.app";
const DEFAULT_API_URL: &str = "https://api.linear.app/graphql";
const COMMENTS_PAGE: u64 = 50;
const CLOSED_TYPES: [&str; 3] = ["completed", "canceled", "duplicate"];
const TYPE_ORDER: [&str; 7] = [
    "triage",
    "backlog",
    "unstarted",
    "started",
    "completed",
    "canceled",
    "duplicate",
];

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
    reactions: false,
};

static API_URL: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Points Linear at another server (a test's local one); `None` goes back to Linear.
pub fn set_api_url(url: Option<String>) {
    *API_URL.lock().unwrap_or_else(|e| e.into_inner()) = url;
}

/// Where Linear is served from: the override, `OCHRE_LINEAR_API_URL`, or Linear.
pub fn api_url() -> String {
    API_URL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .or_else(|| std::env::var("OCHRE_LINEAR_API_URL").ok())
        .unwrap_or_else(|| DEFAULT_API_URL.to_owned())
}

const FRAGMENTS: &str = "fragment LinearUser on User { id name displayName email avatarUrl } fragment LinearBot on ActorBot { name userDisplayName avatarUrl } fragment LinearWorkflowState on WorkflowState { id name type position } fragment LinearLabel on IssueLabel { id name color } fragment LinearTeamLabel on IssueLabel { ...LinearLabel description } fragment LinearComment on Comment { id body createdAt url user { ...LinearUser } botActor { ...LinearBot } } fragment LinearIssue on Issue { id identifier number title url createdAt updatedAt completedAt canceledAt state { ...LinearWorkflowState } team { key } creator { ...LinearUser } botActor { ...LinearBot } assignee { ...LinearUser } labels { nodes { ...LinearLabel } } } fragment LinearPageInfo on PageInfo { hasNextPage endCursor }";

const VIEWER: &str = "query T3Viewer { viewer { ...LinearUser } organization { urlKey } teams(first: 250) { nodes { id key name } } }";
const ISSUES: &str = "query T3Issues($first: Int!, $after: String, $filter: IssueFilter!, $orderBy: PaginationOrderBy!) { issues(first: $first, after: $after, filter: $filter, orderBy: $orderBy) { nodes { ...LinearIssue } pageInfo { ...LinearPageInfo } } }";
const ISSUE: &str = "query T3Issue($id: String!, $comments: Int!) { issue(id: $id) { ...LinearIssue description team { states(first: 100) { nodes { ...LinearWorkflowState } } } comments(first: $comments, orderBy: createdAt) { nodes { ...LinearComment } pageInfo { ...LinearPageInfo } } attachments(first: 50) { nodes { url title sourceType metadata } } history(first: 100, orderBy: createdAt) { nodes { id createdAt actor { ...LinearUser } botActor { ...LinearBot } fromState { ...LinearWorkflowState } toState { ...LinearWorkflowState } fromAssignee { ...LinearUser } toAssignee { ...LinearUser } addedLabels { ...LinearLabel } removedLabels { ...LinearLabel } fromTitle toTitle } } } }";
const COMMENTS: &str = "query T3Comments($id: String!, $first: Int!, $after: String) { issue(id: $id) { comments(first: $first, after: $after, orderBy: createdAt) { nodes { ...LinearComment } pageInfo { ...LinearPageInfo } } } }";
const TEAM: &str = "query T3Team($key: String!) { teams(first: 1, filter: { key: { eq: $key } }) { nodes { id key name states(first: 100) { nodes { ...LinearWorkflowState } pageInfo { ...LinearPageInfo } } labels(first: 250) { nodes { ...LinearTeamLabel } pageInfo { ...LinearPageInfo } } members(first: 250) { nodes { ...LinearUser } pageInfo { ...LinearPageInfo } } } } issueLabels(first: 250, filter: { team: { null: true } }) { nodes { ...LinearTeamLabel } pageInfo { ...LinearPageInfo } } }";
const ISSUE_CREATE: &str = "mutation T3IssueCreate($input: IssueCreateInput!) { issueCreate(input: $input) { success issue { identifier url } } }";
const ISSUE_UPDATE: &str = "mutation T3IssueUpdate($id: String!, $input: IssueUpdateInput!) { issueUpdate(id: $id, input: $input) { success } }";
const COMMENT_CREATE: &str = "mutation T3CommentCreate($input: CommentCreateInput!) { commentCreate(input: $input) { success } }";

pub struct LinearTracker {
    pub credential: Option<Credential>,
}

fn fail(operation: &'static str, reason: Reason, detail: &str) -> TrackerError {
    TrackerError::new(KIND, operation, reason, detail)
}

/// Linear's reset headers are UTC epoch milliseconds, not the seconds-from-now of `Retry-After`.
fn reset_at(value: Option<&str>) -> Option<i64> {
    let at: i64 = value?.trim().parse().ok()?;
    (at > chrono::Utc::now().timestamp_millis()).then_some(at)
}

fn has_code(errors: &Value, code: &str) -> bool {
    errors
        .as_array()
        .into_iter()
        .flatten()
        .any(|e| e["extensions"]["code"] == code)
}

impl LinearTracker {
    /// One GraphQL call with `token`, or the stored one.
    fn call(
        &self,
        operation: &'static str,
        query: &str,
        variables: Value,
        token: Option<&str>,
    ) -> TResult<Value> {
        let token = match token {
            Some(t) => t.to_owned(),
            None => self
                .credential
                .as_ref()
                .map(|c| c.token.clone())
                .ok_or_else(|| {
                    fail(
                        operation,
                        Reason::Unauthenticated,
                        "Linear is not connected on this server.",
                    )
                })?,
        };
        let body = json!({ "query": format!("{FRAGMENTS} {query}"), "variables": variables });
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .build()
            .into();
        // A personal API key goes in as-is; `Bearer` is for OAuth tokens, which this is not.
        let mut response = agent
            .post(&api_url())
            .header("authorization", &token)
            .header("content-type", "application/json")
            .send(body.to_string())
            .map_err(|_| fail(operation, Reason::Failed, "Linear could not be reached."))?;
        let status = response.status().as_u16();
        let reset = response
            .headers()
            .get("x-ratelimit-requests-reset")
            .or_else(|| response.headers().get("x-ratelimit-complexity-reset"))
            .and_then(|v| v.to_str().ok())
            .and_then(|v| reset_at(Some(v)));
        let text = response
            .body_mut()
            .with_config()
            .limit(16 << 20)
            .read_to_string()
            .unwrap_or_default();
        let parsed: Option<Value> = serde_json::from_str(&text).ok();
        let errors = parsed.as_ref().map_or(Value::Null, |v| v["errors"].clone());
        if status == 429 || has_code(&errors, "RATELIMITED") {
            let mut e = fail(
                operation,
                Reason::RateLimited,
                "Linear's rate limit was reached.",
            );
            e.retry_at = reset;
            return Err(e);
        }
        if status == 401 || status == 403 || has_code(&errors, "AUTHENTICATION_ERROR") {
            return Err(fail(
                operation,
                Reason::Unauthenticated,
                "Linear rejected the API key.",
            ));
        }
        let Some(parsed) = parsed else {
            return Err(fail(
                operation,
                Reason::Failed,
                &format!("Linear returned HTTP {status} with an unexpected body."),
            ));
        };
        if let Some(first) = errors.as_array().and_then(|e| e.first()) {
            let message = first["message"].as_str().unwrap_or_default().trim();
            return Err(fail(
                operation,
                Reason::Failed,
                if message.is_empty() {
                    "Linear refused the request."
                } else {
                    message
                },
            ));
        }
        Ok(parsed["data"].clone())
    }

    fn viewer_data(&self, token: Option<&str>) -> TResult<Value> {
        self.call("viewer", VIEWER, json!({}), token)
    }

    fn get_issue(&self, identifier: &str, comments: u64) -> TResult<Option<Value>> {
        match self.call(
            "getIssue",
            ISSUE,
            json!({ "id": identifier, "comments": comments }),
            None,
        ) {
            Ok(d) if d["issue"].is_object() => Ok(Some(d["issue"].clone())),
            Ok(_) => Ok(None),
            // Linear answers an unknown identifier with an error and no data, not with null.
            Err(e)
                if e.reason == Reason::Failed && e.detail.to_lowercase().contains("not found") =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    fn team(&self, operation: &'static str, scope: &str) -> TResult<(Value, Vec<Value>, bool)> {
        let key = scope.trim().to_uppercase();
        let d = self.call(operation, TEAM, json!({ "key": key }), None)?;
        let team = d["teams"]["nodes"][0].clone();
        if !team.is_object() {
            return Err(fail(
                operation,
                Reason::Failed,
                &format!("No Linear team has the key \"{scope}\"."),
            ));
        }
        let workspace: Vec<Value> = d["issueLabels"]["nodes"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let truncated = [
            &team["states"]["pageInfo"],
            &team["labels"]["pageInfo"],
            &team["members"]["pageInfo"],
            &d["issueLabels"]["pageInfo"],
        ]
        .iter()
        .any(|p| p["hasNextPage"] == true);
        Ok((team, workspace, truncated))
    }

    /// The issue a write names, refused unless it sits in the bound team.
    fn team_issue(&self, operation: &'static str, t: &Target) -> TResult<Value> {
        let identifier = identifier(operation, &t.key)?;
        let issue = self
            .get_issue(&identifier, 1)?
            .ok_or_else(|| not_found(operation))?;
        let team = t.scope.trim().to_uppercase();
        if issue["team"]["key"].as_str() != Some(team.as_str()) {
            return Err(fail(
                operation,
                Reason::Failed,
                &format!(
                    "{} belongs to Linear team {}, not {team}.",
                    issue["identifier"].as_str().unwrap_or_default(),
                    issue["team"]["key"].as_str().unwrap_or_default()
                ),
            ));
        }
        Ok(issue)
    }

    fn applied(&self, operation: &'static str, data: &Value, field: &str) -> TResult<()> {
        if data[field]["success"] == true {
            Ok(())
        } else {
            Err(fail(
                operation,
                Reason::Failed,
                "Linear did not apply the change.",
            ))
        }
    }

    fn update_issue(&self, identifier: &str, input: Value) -> TResult<()> {
        let d = self.call(
            "updateIssue",
            ISSUE_UPDATE,
            json!({ "id": identifier, "input": input }),
            None,
        )?;
        self.applied("updateIssue", &d, "issueUpdate")
    }
}

fn not_found(operation: &'static str) -> TrackerError {
    TrackerError::not_found(
        KIND,
        operation,
        "Linear has no issue by that identifier, or this account cannot see it.",
    )
}

/// `ENG-123`, or an error for anything that is not a Linear identifier.
fn identifier(operation: &'static str, key: &str) -> TResult<String> {
    let k = key.trim();
    let ok = k.split_once('-').is_some_and(|(team, n)| {
        team.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && team.chars().all(|c| c.is_ascii_alphanumeric())
            && n.parse::<u64>().is_ok_and(|n| n >= 1)
            && n.bytes().all(|b| b.is_ascii_digit())
    });
    if ok {
        Ok(k.to_uppercase())
    } else {
        Err(not_found(operation))
    }
}

fn state_of(s: &Value) -> State {
    let ty = s["type"].as_str().unwrap_or_default();
    let name = s["name"].as_str().unwrap_or_default();
    if CLOSED_TYPES.contains(&ty) {
        State::closed(name, Some(ty))
    } else {
        State::open(name)
    }
}

fn in_workflow_order(states: &Value) -> Vec<State> {
    let mut list: Vec<&Value> = states["nodes"].as_array().into_iter().flatten().collect();
    let rank = |v: &Value| {
        TYPE_ORDER
            .iter()
            .position(|t| Some(*t) == v["type"].as_str())
            .map_or(-1, |i| i as i64)
    };
    list.sort_by(|a, b| {
        rank(a).cmp(&rank(b)).then(
            a["position"]
                .as_f64()
                .unwrap_or(0.0)
                .total_cmp(&b["position"].as_f64().unwrap_or(0.0)),
        )
    });
    list.into_iter().map(state_of).collect()
}

/// The login is Linear's handle (its `displayName`, unique in a workspace), which is what
/// filters and writes are named by.
fn user(u: &Value) -> Option<Actor> {
    if !u.is_object() {
        return None;
    }
    let login = trimmed(&u["displayName"]).or_else(|| trimmed(&u["id"]))?;
    Some(Actor {
        login,
        name: trimmed(&u["name"]),
        avatar_url: trimmed(&u["avatarUrl"]),
        is_bot: false,
    })
}

/// Who did it: the person, else the integration that acted.
fn actor_of(u: &Value, bot: &Value) -> Option<Actor> {
    if let Some(a) = user(u) {
        return Some(a);
    }
    let name = trimmed(&bot["userDisplayName"]).or_else(|| trimmed(&bot["name"]))?;
    Some(Actor {
        login: trimmed(&bot["name"]).unwrap_or_else(|| name.clone()),
        name: Some(name),
        avatar_url: trimmed(&bot["avatarUrl"]),
        is_bot: true,
    })
}

fn user_name(u: &Value) -> String {
    trimmed(&u["displayName"])
        .or_else(|| trimmed(&u["name"]))
        .or_else(|| trimmed(&u["email"]))
        .or_else(|| trimmed(&u["id"]))
        .unwrap_or_default()
}

fn summary(issue: &Value, comment_count: u64) -> Summary {
    let identifier = issue["identifier"].as_str().unwrap_or_default().to_owned();
    Summary {
        key: identifier.clone(),
        display_key: identifier,
        title: issue["title"].as_str().unwrap_or_default().to_owned(),
        url: issue["url"].as_str().unwrap_or_default().to_owned(),
        author: actor_of(&issue["creator"], &issue["botActor"]),
        state: state_of(&issue["state"]),
        created_at: issue["createdAt"].as_str().unwrap_or_default().to_owned(),
        updated_at: issue["updatedAt"].as_str().unwrap_or_default().to_owned(),
        closed_at: trimmed(&issue["completedAt"]).or_else(|| trimmed(&issue["canceledAt"])),
        assignees: user(&issue["assignee"]).into_iter().collect(),
        labels: issue["labels"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|l| Label {
                name: l["name"].as_str().unwrap_or_default().to_owned(),
                color: trimmed(&l["color"]),
            })
            .collect(),
        comment_count,
        ..Summary::default()
    }
}

fn comment(c: &Value) -> Comment {
    Comment {
        id: c["id"].as_str().unwrap_or_default().to_owned(),
        author: actor_of(&c["user"], &c["botActor"]),
        body: c["body"].as_str().unwrap_or_default().to_owned(),
        created_at: c["createdAt"].as_str().unwrap_or_default().to_owned(),
        url: trimmed(&c["url"]),
        internal: false,
        reactions: None,
    }
}

fn is_closed_state(s: &Value) -> bool {
    s["type"]
        .as_str()
        .is_some_and(|t| CLOSED_TYPES.contains(&t))
}

fn events(history: &Value) -> Vec<Event> {
    let mut out = vec![];
    for entry in history["nodes"].as_array().into_iter().flatten() {
        let actor = actor_of(&entry["actor"], &entry["botActor"]);
        let created = entry["createdAt"].as_str().unwrap_or_default().to_owned();
        let id = entry["id"].as_str().unwrap_or_default();
        let mut add = |kind: &str, detail: Option<String>, suffix: String| {
            out.push(Event {
                id: format!("{id}:{suffix}"),
                kind: kind.to_owned(),
                actor: actor.clone(),
                created_at: created.clone(),
                detail,
                reference: None,
            });
        };
        let (from, to) = (&entry["fromState"], &entry["toState"]);
        if to.is_object() && to["id"] != from["id"] {
            let was = from.is_object() && is_closed_state(from);
            let is = is_closed_state(to);
            let kind = if is && !was {
                "closed"
            } else if was && !is {
                "reopened"
            } else {
                "state-changed"
            };
            add(kind, trimmed(&to["name"]), "state".into());
        }
        for l in entry["addedLabels"].as_array().into_iter().flatten() {
            add(
                "labeled",
                trimmed(&l["name"]),
                format!("label+{}", l["id"].as_str().unwrap_or_default()),
            );
        }
        for l in entry["removedLabels"].as_array().into_iter().flatten() {
            add(
                "unlabeled",
                trimmed(&l["name"]),
                format!("label-{}", l["id"].as_str().unwrap_or_default()),
            );
        }
        let (fa, ta) = (&entry["fromAssignee"], &entry["toAssignee"]);
        if fa.is_object() && fa["id"] != ta["id"] {
            add("unassigned", Some(user_name(fa)), "unassigned".into());
        }
        if ta.is_object() && ta["id"] != fa["id"] {
            add("assigned", Some(user_name(ta)), "assigned".into());
        }
        if let Some(t) = trimmed(&entry["toTitle"])
            && entry["toTitle"] != entry["fromTitle"]
        {
            add("renamed", Some(t), "title".into());
        }
    }
    out
}

/// Linear's GitHub and GitLab integrations record change requests as attachments.
fn linked_pull_requests(attachments: &Value) -> Vec<LinkedPullRequest> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = vec![];
    for a in attachments["nodes"].as_array().into_iter().flatten() {
        let url = a["url"].as_str().unwrap_or_default();
        let Some((repository, number)) = pull_request_url(url) else {
            continue;
        };
        if !seen.insert(url.to_owned()) {
            continue;
        }
        let meta = &a["metadata"];
        let status = meta["status"].as_str();
        out.push(LinkedPullRequest {
            repository,
            number,
            title: trimmed(&a["title"]).unwrap_or_else(|| url.to_owned()),
            url: url.to_owned(),
            state: match status {
                Some("merged") => "merged",
                Some("closed") => "closed",
                _ => "open",
            }
            .to_owned(),
            is_draft: status == Some("draft") || meta["draft"] == true,
            closes_issue: false,
        });
    }
    out
}

fn pull_request_url(url: &str) -> Option<(String, u64)> {
    let u = url::Url::parse(url).ok()?;
    if u.scheme() != "https" {
        return None;
    }
    let segs: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    match u.host_str()? {
        "github.com" if segs.len() == 4 && segs[2] == "pull" => {
            Some((format!("{}/{}", segs[0], segs[1]), segs[3].parse().ok()?))
        }
        "gitlab.com" => {
            let at = segs.iter().position(|s| *s == "-")?;
            (segs.get(at + 1) == Some(&"merge_requests") && segs.len() == at + 3)
                .then(|| Some((segs[..at].join("/"), segs[at + 2].parse().ok()?)))
                .flatten()
        }
        _ => None,
    }
}

/// `https://linear.app/<workspace>/issue/<TEAM>-<n>[/<slug>]`, keeping the workspace.
pub fn parse_issue_url(url: &str) -> Option<IssueUrl> {
    let u = url::Url::parse(url).ok()?;
    if u.scheme() != "https" || u.host_str()?.to_lowercase() != HOST {
        return None;
    }
    let mut parts = u.path_segments()?;
    let workspace = parts.next().filter(|w| !w.is_empty())?;
    if parts.next()? != "issue" {
        return None;
    }
    let key = parts.next()?;
    let (team, n) = key.split_once('-')?;
    let team_ok = team.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && team
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    (team_ok && n.parse::<u64>().is_ok_and(|n| n >= 1) && n.bytes().all(|b| b.is_ascii_digit()))
        .then(|| IssueUrl {
            host: HOST.to_owned(),
            workspace: workspace.to_owned(),
            scope: team.to_owned(),
            key: key.to_owned(),
        })
}

pub fn probe(credential: &Credential) -> TResult<Probe> {
    let tracker = LinearTracker {
        credential: Some(credential.clone()),
    };
    let d = tracker.viewer_data(Some(&credential.token))?;
    Ok(Probe {
        account: user_name(&d["viewer"]),
        workspace: trimmed(&d["organization"]["urlKey"]),
        scopes: d["teams"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| {
                Some(Scope {
                    key: trimmed(&t["key"])?,
                    name: trimmed(&t["name"])?,
                })
            })
            .collect(),
    })
}

fn label_ids(
    operation: &'static str,
    team: &Value,
    workspace: &[Value],
    names: &[String],
) -> TResult<Vec<String>> {
    names
        .iter()
        .map(|name| {
            let found = team["labels"]["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .chain(workspace)
                .find(|l| {
                    l["name"]
                        .as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case(name.trim()))
                });
            found
                .and_then(|l| l["id"].as_str().map(str::to_owned))
                .ok_or_else(|| {
                    fail(
                        operation,
                        Reason::Failed,
                        &format!("Linear has no label named \"{name}\" for this team."),
                    )
                })
        })
        .collect()
}

/// One assignee at most: Linear issues have a single assignee.
fn assignee_id(
    operation: &'static str,
    team: &Value,
    assignees: &[String],
) -> TResult<Option<String>> {
    let Some(first) = assignees.first() else {
        return Ok(None);
    };
    if assignees.len() > 1 {
        return Err(fail(
            operation,
            Reason::Failed,
            "A Linear issue has one assignee at most.",
        ));
    }
    let member = team["members"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|u| {
            let same = |v: &Value| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case(first));
            u["id"] == first.as_str() || same(&u["email"]) || same(&u["displayName"])
        });
    member
        .and_then(|u| u["id"].as_str().map(str::to_owned))
        .map(Some)
        .ok_or_else(|| {
            fail(
                operation,
                Reason::Failed,
                &format!("\"{first}\" is not a member of this Linear team."),
            )
        })
}

impl Tracker for LinearTracker {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }

    fn viewer(&self, _host: &str) -> TResult<String> {
        let d = self.viewer_data(None)?;
        user(&d["viewer"]).map(|a| a.login).ok_or_else(|| {
            fail(
                "getViewer",
                Reason::Failed,
                "Linear did not name the account.",
            )
        })
    }

    fn list(&self, q: &ListQuery) -> TResult<Page> {
        let team = q.scope.trim().to_uppercase();
        // A qualified issue number applies only to its own team. Text can match anywhere.
        let number = q.query.as_deref().and_then(|text| {
            let t = text.trim();
            let (prefix, digits) = match t.split_once('-') {
                Some((p, d)) => (Some(p), d),
                None => (None, t.strip_prefix('#').unwrap_or(t)),
            };
            let digits_ok = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
            let prefix_ok = prefix.is_none_or(|p| {
                p.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                    && p.chars().all(|c| c.is_ascii_alphanumeric())
                    && p.eq_ignore_ascii_case(&team)
            });
            (digits_ok && prefix_ok)
                .then(|| digits.parse::<u64>().ok())
                .flatten()
        });
        let mut filter = json!({ "team": { "key": { "eq": team } } });
        let viewer = &q.whose.viewer;
        match q.whose.involvement {
            Involvement::Assigned => {
                filter["assignee"] = json!({ "displayName": { "eq": viewer } })
            }
            Involvement::Authored => filter["creator"] = json!({ "displayName": { "eq": viewer } }),
            Involvement::Mentioned => {
                filter["subscribers"] = json!({ "some": { "displayName": { "eq": viewer } } })
            }
            Involvement::All => {}
        }
        match q.state {
            ListState::All => {}
            ListState::Closed => filter["state"] = json!({ "type": { "in": CLOSED_TYPES } }),
            ListState::Open => filter["state"] = json!({ "type": { "nin": CLOSED_TYPES } }),
        }
        // Each is its own clause: an assignee filter must narrow "assigned to me".
        let mut clauses = vec![];
        if let Some(a) = &q.assignee {
            clauses.push(json!({ "assignee": { "displayName": { "eq": a } } }));
        }
        for name in &q.labels {
            clauses.push(json!({ "labels": { "some": { "name": { "eq": name } } } }));
        }
        if !clauses.is_empty() {
            filter["and"] = json!(clauses);
        }
        if let Some(text) = &q.query {
            let mut or = vec![
                json!({ "title": { "containsIgnoreCase": text } }),
                json!({ "description": { "containsIgnoreCase": text } }),
            ];
            if let Some(n) = number {
                or.push(json!({ "number": { "eq": n } }));
            }
            filter["or"] = json!(or);
        }
        let d = self.call(
            "listIssues",
            ISSUES,
            json!({
                "first": q.limit,
                "after": q.cursor,
                "filter": filter,
                "orderBy": if q.sort == Sort::Created { "createdAt" } else { "updatedAt" },
            }),
            None,
        )?;
        let issues = &d["issues"];
        Ok(Page {
            items: issues["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|n| summary(n, 0))
                .collect(),
            next_cursor: (issues["pageInfo"]["hasNextPage"] == true)
                .then(|| trimmed(&issues["pageInfo"]["endCursor"]))
                .flatten(),
        })
    }

    fn issue(&self, t: &Target) -> TResult<super::Detail> {
        let id = identifier("getIssue", &t.key)?;
        let issue = self
            .get_issue(&id, COMMENTS_PAGE)?
            .ok_or_else(|| not_found("getIssue"))?;
        let me = self.viewer_data(None).ok().map(|d| d["viewer"].clone());
        let comments = &issue["comments"];
        let count = comments["nodes"].as_array().map_or(0, Vec::len) as u64;
        Ok(super::Detail {
            summary: summary(&issue, count),
            viewer: me.as_ref().and_then(user).map(|a| a.login),
            viewer_permissions: ViewerPermissions::everything(),
            states: in_workflow_order(&issue["team"]["states"]),
            body: issue["description"].as_str().unwrap_or_default().to_owned(),
            comments: comments["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(comment)
                .collect(),
            comments_cursor: (comments["pageInfo"]["hasNextPage"] == true)
                .then(|| trimmed(&comments["pageInfo"]["endCursor"]))
                .flatten(),
            events: events(&issue["history"]),
            linked_pull_requests: linked_pull_requests(&issue["attachments"]),
            ..super::Detail::default()
        })
    }

    fn comments(&self, t: &Target, cursor: &str) -> TResult<CommentsPage> {
        let id = identifier("getComments", &t.key)?;
        let d = self.call(
            "getComments",
            COMMENTS,
            json!({ "id": id, "first": COMMENTS_PAGE, "after": cursor }),
            None,
        )?;
        let comments = &d["issue"]["comments"];
        if !comments.is_object() {
            return Err(TrackerError::not_found(
                KIND,
                "getComments",
                "This issue no longer exists.",
            ));
        }
        Ok(CommentsPage {
            comments: comments["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(comment)
                .collect(),
            next_cursor: (comments["pageInfo"]["hasNextPage"] == true)
                .then(|| trimmed(&comments["pageInfo"]["endCursor"]))
                .flatten(),
        })
    }

    fn create(&self, c: &Create) -> TResult<Created> {
        let (team, workspace, _) = self.team("create", &c.scope)?;
        let labels = label_ids("create", &team, &workspace, &c.labels)?;
        let assignee = assignee_id("create", &team, &c.assignees)?;
        let mut input = json!({
            "teamId": team["id"], "title": c.title, "description": c.body, "labelIds": labels,
        });
        if let Some(a) = assignee {
            input["assigneeId"] = json!(a);
        }
        let d = self.call("createIssue", ISSUE_CREATE, json!({ "input": input }), None)?;
        let created = &d["issueCreate"];
        match (
            created["success"] == true,
            trimmed(&created["issue"]["identifier"]),
        ) {
            (true, Some(identifier)) => Ok(Created {
                key: identifier.clone(),
                display_key: identifier,
                url: created["issue"]["url"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            }),
            _ => Err(fail(
                "createIssue",
                Reason::Failed,
                "Linear did not create the issue.",
            )),
        }
    }

    fn comment(&self, t: &Target, body: &str, _audience: Option<&str>) -> TResult<()> {
        let issue = self.team_issue("comment", t)?;
        let d = self.call(
            "createComment",
            COMMENT_CREATE,
            json!({ "input": { "issueId": issue["id"], "body": body } }),
            None,
        )?;
        self.applied("createComment", &d, "commentCreate")
    }

    fn update(&self, t: &Target, u: &Update) -> TResult<()> {
        let issue = self.team_issue("update", t)?;
        let id = issue["identifier"].as_str().unwrap_or_default().to_owned();
        let mut input = serde_json::Map::new();
        if let Some(v) = &u.title {
            input.insert("title".into(), json!(v));
        }
        if let Some(v) = &u.body {
            input.insert("description".into(), json!(v));
        }
        if u.labels.is_some() || u.assignees.is_some() {
            let (team, workspace, _) = self.team("update", &t.scope)?;
            if let Some(l) = &u.labels {
                input.insert(
                    "labelIds".into(),
                    json!(label_ids("update", &team, &workspace, l)?),
                );
            }
            if let Some(a) = &u.assignees {
                input.insert("assigneeId".into(), json!(assignee_id("update", &team, a)?));
            }
        }
        self.update_issue(&id, Value::Object(input))
    }

    fn set_state(&self, t: &Target, state: &str) -> TResult<()> {
        let issue = self.team_issue("setState", t)?;
        let id = issue["identifier"].as_str().unwrap_or_default().to_owned();
        let (team, _, _) = self.team("setState", &t.scope)?;
        let wanted = team["states"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["name"] == state)
            .ok_or_else(|| {
                fail(
                    "setState",
                    Reason::Failed,
                    &format!("This team's workflow has no \"{state}\" state."),
                )
            })?;
        self.update_issue(&id, json!({ "stateId": wanted["id"] }))
    }

    fn candidates(&self, _host: &str, scope: &str, _query: Option<&str>) -> TResult<Candidates> {
        let (team, workspace, truncated) = self.team("listCandidates", scope)?;
        let labels = team["labels"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(&workspace)
            .map(|l| LabelCandidate {
                name: l["name"].as_str().unwrap_or_default().to_owned(),
                color: trimmed(&l["color"]),
                description: l["description"].as_str().map(str::to_owned),
            })
            .collect();
        let assignees = team["members"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|u| {
                Some(AssigneeCandidate {
                    actor: user(u)?,
                    id: u["id"].as_str()?.to_owned(),
                })
            })
            .collect();
        Ok(Candidates {
            labels,
            assignees,
            assignee_search: false,
            truncated,
        })
    }
}
