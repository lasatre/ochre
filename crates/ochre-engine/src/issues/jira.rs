//! Jira Cloud (T3's `packages/issue-tracker-jira`): REST v3 signed with the account email and API
//! token saved in Settings and sent to the site saved beside them. A scope is a project key and
//! an issue key its own (`ENG-123`). A status is closed when its category is Done; an issue
//! moves only along the transitions its workflow offers.

use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};

use super::adf::{adf_to_markdown, has_unwritable_content, markdown_to_adf};
use super::{
    Actor, AssigneeCandidate, Candidates, Capabilities, Comment, CommentsPage, Create, Created,
    Credential, Event, Involvement, IssueUrl, Label, LabelCandidate, ListQuery, ListState, Page,
    Probe, Reason, Scope, Sort, State, Summary, TResult, Target, Tracker, TrackerError, Update,
    ViewerPermissions, trimmed,
};

const KIND: &str = super::JIRA;
/// Every Jira Cloud site; the one this server reads is part of the saved credential.
pub const HOST: &str = "atlassian.net";
const COMMENTS_PAGE: u64 = 50;
const PAGE: u64 = 100;
const MAX_PAGES: u64 = 5;
const CATEGORY_ORDER: [&str; 3] = ["new", "indeterminate", "done"];
const ISSUE_FIELDS: &str =
    "summary,status,project,reporter,assignee,labels,created,updated,resolutiondate";

const CAPABILITIES: Capabilities = Capabilities {
    create: true,
    edit: true,
    comment: true,
    labels: true,
    assignees: true,
    linked_pull_requests: false,
    events: true,
    search: true,
    internal_comments: true,
    reactions: false,
};

pub struct JiraTracker {
    pub credential: Option<Credential>,
}

fn fail(operation: &'static str, reason: Reason, detail: &str) -> TrackerError {
    TrackerError::new(KIND, operation, reason, detail)
}

/// `acme`, `acme.atlassian.net` or any page of the site, as the origin requests go to. Https
/// only, since the email and token ride on every request; a loopback address may use http so a
/// test can stand a site up locally.
pub fn site_origin(site: &str) -> Option<String> {
    let trimmed = site.trim();
    let named = if !trimmed.is_empty()
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        format!("{trimmed}.{HOST}")
    } else {
        trimmed.to_owned()
    };
    let with_scheme = if named.contains("://") {
        named
    } else {
        format!("https://{named}")
    };
    let url = url::Url::parse(&with_scheme).ok()?;
    let host = url.host_str()?;
    let loopback = matches!(host, "127.0.0.1" | "localhost");
    let ok =
        (url.scheme() == "https" && host.contains('.')) || (loopback && url.scheme() == "http");
    ok.then(|| url.origin().ascii_serialization())
}

struct Site {
    origin: String,
    email: String,
    token: String,
}

fn to_site(operation: &'static str, c: &Credential) -> TResult<Site> {
    let origin = site_origin(c.fields.get("site").map_or("", String::as_str)).ok_or_else(|| {
        fail(
            operation,
            Reason::Unauthenticated,
            "Enter the Jira site as yourteam.atlassian.net.",
        )
    })?;
    let email = c.fields.get("email").map_or("", |e| e.trim()).to_owned();
    if email.is_empty() {
        return Err(fail(
            operation,
            Reason::Unauthenticated,
            "Enter the Jira account's email.",
        ));
    }
    Ok(Site {
        origin,
        email,
        token: c.token.clone(),
    })
}

/// Jira writes `+0000` where ISO 8601 has `+00:00`.
fn iso(value: &str) -> String {
    let mut s = value.to_owned();
    let b = s.as_bytes();
    if b.len() > 5 {
        let tail = &s[s.len() - 5..];
        if (tail.starts_with('+') || tail.starts_with('-'))
            && tail[1..].bytes().all(|c| c.is_ascii_digit())
        {
            s = format!("{}:{}", &s[..s.len() - 2], &s[s.len() - 2..]);
        }
    }
    chrono::DateTime::parse_from_rfc3339(&s)
        .map(|d| {
            d.with_timezone(&chrono::Utc)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        })
        .unwrap_or_else(|_| value.to_owned())
}

impl JiraTracker {
    fn site(&self, operation: &'static str) -> TResult<Site> {
        let c = self.credential.as_ref().ok_or_else(|| {
            fail(
                operation,
                Reason::Unauthenticated,
                "Jira is not connected on this server.",
            )
        })?;
        to_site(operation, c)
    }

    fn send(
        &self,
        operation: &'static str,
        method: &str,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
        credential: Option<&Credential>,
    ) -> TResult<Value> {
        let site = match credential {
            Some(c) => to_site(operation, c)?,
            None => self.site(operation)?,
        };
        let mut url = format!("{}{}", site.origin, path);
        if !query.is_empty() {
            let mut u = url::Url::parse(&url)
                .map_err(|_| fail(operation, Reason::Failed, "Jira could not be reached."))?;
            for (k, v) in query {
                u.query_pairs_mut().append_pair(k, v);
            }
            url = u.to_string();
        }
        let auth = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD
                .encode(format!("{}:{}", site.email, site.token))
        );
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .build()
            .into();
        let unreachable = |_| fail(operation, Reason::Failed, "Jira could not be reached.");
        let payload = body.unwrap_or(Value::Null).to_string();
        let mut response = match method {
            "GET" => agent
                .get(&url)
                .header("authorization", &auth)
                .header("accept", "application/json")
                .call(),
            "POST" => agent
                .post(&url)
                .header("authorization", &auth)
                .header("accept", "application/json")
                .header("content-type", "application/json")
                .send(payload),
            _ => agent
                .put(&url)
                .header("authorization", &auth)
                .header("accept", "application/json")
                .header("content-type", "application/json")
                .send(payload),
        }
        .map_err(unreachable)?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let text = response
            .body_mut()
            .with_config()
            .limit(16 << 20)
            .read_to_string()
            .unwrap_or_default();
        if !(200..300).contains(&status) {
            let said = serde_json::from_str::<Value>(&text).ok().and_then(|v| {
                let messages = v["errorMessages"].as_array().cloned().unwrap_or_default();
                let errors: Vec<Value> = v["errors"]
                    .as_object()
                    .map(|o| o.values().cloned().collect())
                    .unwrap_or_default();
                messages
                    .into_iter()
                    .chain(errors)
                    .chain([v["message"].clone()])
                    .find_map(|m| trimmed(&m))
            });
            if status == 429 {
                let mut e = fail(
                    operation,
                    Reason::RateLimited,
                    "Jira's rate limit was reached.",
                );
                e.retry_at = retry_after
                    .and_then(|s| s.trim().parse::<i64>().ok())
                    .map(|s| chrono::Utc::now().timestamp_millis() + s * 1000);
                return Err(e);
            }
            if status == 401 {
                return Err(fail(
                    operation,
                    Reason::Unauthenticated,
                    "Jira rejected the email or API token.",
                ));
            }
            if status == 404 {
                return Err(fail(
                    operation,
                    Reason::NotFound,
                    &said.unwrap_or_else(|| "Jira has nothing at that address.".to_owned()),
                ));
            }
            return Err(fail(
                operation,
                Reason::Failed,
                &said.unwrap_or_else(|| {
                    if status == 403 {
                        "This Jira account is not allowed to do that.".to_owned()
                    } else {
                        format!("Jira returned HTTP {status}.")
                    }
                }),
            ));
        }
        // A write answers 204 with no body.
        if status == 204 || text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).map_err(|_| {
            fail(
                operation,
                Reason::Failed,
                "Jira returned an unexpected body.",
            )
        })
    }

    fn origin(&self) -> TResult<String> {
        Ok(self.site("origin")?.origin)
    }

    fn myself(&self, credential: Option<&Credential>) -> TResult<Value> {
        self.send("myself", "GET", "/rest/api/3/myself", &[], None, credential)
    }

    fn projects(&self, credential: Option<&Credential>) -> TResult<Vec<Value>> {
        let mut all = vec![];
        for page in 0..MAX_PAGES {
            let v = self.send(
                "projects",
                "GET",
                "/rest/api/3/project/search",
                &[
                    ("startAt", (page * PAGE).to_string()),
                    ("maxResults", PAGE.to_string()),
                    ("orderBy", "name".into()),
                ],
                None,
                credential,
            )?;
            let values = v["values"].as_array().cloned().unwrap_or_default();
            let short = (values.len() as u64) < PAGE;
            all.extend(values);
            if short {
                break;
            }
        }
        Ok(all)
    }

    fn get_issue(&self, key: &str) -> TResult<Value> {
        self.send(
            "getIssue",
            "GET",
            &format!("/rest/api/3/issue/{}", urlencode(key)),
            &[
                ("fields", format!("{ISSUE_FIELDS},description")),
                ("expand", "transitions,changelog".into()),
            ],
            None,
            None,
        )
    }

    fn comment_page(&self, key: &str, start_at: u64) -> TResult<(Vec<Value>, u64)> {
        let v = self.send(
            "getComments",
            "GET",
            &format!("/rest/api/3/issue/{}/comment", urlencode(key)),
            &[
                ("startAt", start_at.to_string()),
                ("maxResults", COMMENTS_PAGE.to_string()),
                ("orderBy", "-created".into()),
            ],
            None,
            None,
        )?;
        Ok((
            v["comments"].as_array().cloned().unwrap_or_default(),
            v["total"].as_u64().unwrap_or_default(),
        ))
    }

    fn find_users(&self, query: &str) -> TResult<Vec<Value>> {
        let v = self.send(
            "findUsers",
            "GET",
            "/rest/api/3/user/search",
            &[("query", query.to_owned()), ("maxResults", "20".into())],
            None,
            None,
        )?;
        Ok(v.as_array().cloned().unwrap_or_default())
    }

    /// Assignable users, paged; a filtered endpoint drops entries after paging, so only an
    /// empty page ends it.
    fn assignable(
        &self,
        project: &str,
        filter: Option<(&str, &str)>,
    ) -> TResult<(Vec<Value>, bool)> {
        let mut all = vec![];
        for page in 0..MAX_PAGES {
            let mut q = vec![
                ("project", project.to_owned()),
                ("startAt", (page * PAGE).to_string()),
                ("maxResults", PAGE.to_string()),
            ];
            if let Some((k, v)) = filter {
                q.push((k, v.to_owned()));
            }
            let v = self.send(
                "assignable",
                "GET",
                "/rest/api/3/user/assignable/search",
                &q,
                None,
                None,
            )?;
            let batch = v.as_array().cloned().unwrap_or_default();
            if batch.is_empty() {
                return Ok((all, false));
            }
            all.extend(batch);
        }
        Ok((all, true))
    }
}

fn urlencode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

fn is_closed(status: &Value) -> bool {
    status["statusCategory"]["key"] == "done"
}

fn to_state(status: &Value) -> State {
    let name = status["name"].as_str().unwrap_or_default();
    if is_closed(status) {
        State::closed(name, None)
    } else {
        State::open(name)
    }
}

/// The login is the display name, which is all Jira Cloud shows of a person.
fn actor(u: &Value) -> Option<Actor> {
    if !u.is_object() {
        return None;
    }
    let id = u["accountId"].as_str().unwrap_or_default();
    Some(Actor {
        login: trimmed(&u["displayName"]).unwrap_or_else(|| id.to_owned()),
        name: u["displayName"].as_str().map(str::to_owned),
        avatar_url: u["avatarUrls"]["48x48"].as_str().map(str::to_owned),
        is_bot: u["accountType"] == "app",
    })
}

fn summary(issue: &Value, origin: &str, comment_count: u64) -> Summary {
    let f = &issue["fields"];
    let key = issue["key"].as_str().unwrap_or_default().to_owned();
    Summary {
        url: format!("{origin}/browse/{key}"),
        display_key: key.clone(),
        key,
        title: f["summary"].as_str().unwrap_or_default().to_owned(),
        author: actor(&f["reporter"]),
        state: to_state(&f["status"]),
        created_at: iso(f["created"].as_str().unwrap_or_default()),
        updated_at: iso(f["updated"].as_str().unwrap_or_default()),
        closed_at: (is_closed(&f["status"]))
            .then(|| trimmed(&f["resolutiondate"]).map(|d| iso(&d)))
            .flatten(),
        assignees: actor(&f["assignee"]).into_iter().collect(),
        labels: f["labels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| {
                Some(Label {
                    name: l.as_str()?.to_owned(),
                    color: None,
                })
            })
            .collect(),
        comment_count,
        ..Summary::default()
    }
}

/// Where the issue stands and everywhere its workflow lets this account move it, in board order.
fn to_states(issue: &Value) -> Vec<State> {
    let transitions = issue["transitions"].as_array().cloned().unwrap_or_default();
    if transitions.is_empty() {
        return vec![];
    }
    let mut by_name: Vec<Value> = vec![];
    for status in std::iter::once(issue["fields"]["status"].clone())
        .chain(transitions.iter().map(|t| t["to"].clone()))
    {
        if !by_name.iter().any(|s| s["name"] == status["name"]) {
            by_name.push(status);
        }
    }
    let rank = |s: &Value| {
        CATEGORY_ORDER
            .iter()
            .position(|c| Some(*c) == s["statusCategory"]["key"].as_str())
            .unwrap_or(1)
    };
    by_name.sort_by_key(rank);
    by_name.iter().map(to_state).collect()
}

fn to_comment(c: &Value, issue_url: &str) -> Comment {
    let id = c["id"].as_str().unwrap_or_default();
    Comment {
        id: id.to_owned(),
        author: actor(&c["author"]),
        body: adf_to_markdown(&c["body"]),
        created_at: iso(c["created"].as_str().unwrap_or_default()),
        url: Some(format!("{issue_url}?focusedCommentId={id}")),
        internal: c["jsdPublic"] == false,
        reactions: None,
    }
}

fn words(v: &Value) -> Vec<String> {
    v.as_str()
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// Jira records a resolution beside the status change that closes or reopens an issue.
fn to_events(histories: &Value) -> Vec<Event> {
    let mut out = vec![];
    for entry in histories.as_array().into_iter().flatten() {
        let items = entry["items"].as_array().cloned().unwrap_or_default();
        let resolution = items.iter().find(|i| i["field"] == "resolution");
        let id = entry["id"].as_str().unwrap_or_default();
        let who = actor(&entry["author"]);
        let created = iso(entry["created"].as_str().unwrap_or_default());
        let mut add = |kind: &str, detail: Option<&str>, suffix: String| {
            out.push(Event {
                id: format!("{id}:{suffix}"),
                kind: kind.to_owned(),
                actor: who.clone(),
                created_at: created.clone(),
                detail: detail
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .map(str::to_owned),
                reference: None,
            });
        };
        for (index, item) in items.iter().enumerate() {
            let from = item["fromString"].as_str();
            let to = item["toString"].as_str();
            match item["field"].as_str().unwrap_or_default() {
                "status" => add(
                    match resolution {
                        None => "state-changed",
                        Some(r) if !r["toString"].is_null() => "closed",
                        Some(_) => "reopened",
                    },
                    to,
                    format!("status{index}"),
                ),
                "labels" => {
                    let before = words(&item["fromString"]);
                    let after = words(&item["toString"]);
                    for l in after.iter().filter(|l| !before.contains(l)) {
                        add("labeled", Some(l), format!("label+{l}"));
                    }
                    for l in before.iter().filter(|l| !after.contains(l)) {
                        add("unlabeled", Some(l), format!("label-{l}"));
                    }
                }
                "assignee" => {
                    if let Some(f) = from {
                        add("unassigned", Some(f), format!("unassigned{index}"));
                    }
                    if let Some(t) = to {
                        add("assigned", Some(t), format!("assigned{index}"));
                    }
                }
                "summary" => {
                    if let Some(t) = to {
                        add("renamed", Some(t), format!("summary{index}"));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// A JQL string literal.
fn quoted(v: &str) -> String {
    format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
}

fn same_text(a: Option<&str>, b: &str) -> bool {
    a.is_some_and(|a| a.trim().eq_ignore_ascii_case(b.trim()))
}

fn matches_user(user: &Value, named: &str) -> bool {
    user["accountId"] == named
        || same_text(user["displayName"].as_str(), named)
        || same_text(user["emailAddress"].as_str(), named)
}

fn not_found(operation: &'static str) -> TrackerError {
    fail(
        operation,
        Reason::NotFound,
        "Jira has no issue by that key, or this account cannot see it.",
    )
}

fn require_key(operation: &'static str, key: &str) -> TResult<String> {
    let k = key.trim().to_uppercase();
    let ok = k.split_once('-').is_some_and(|(p, n)| {
        p.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && p.chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
            && n.parse::<u64>().is_ok_and(|n| n >= 1)
            && n.bytes().all(|b| b.is_ascii_digit())
    });
    if ok { Ok(k) } else { Err(not_found(operation)) }
}

fn project_key(scope: &str) -> String {
    scope.trim().to_uppercase()
}

/// `https://<site>.atlassian.net/browse/<PROJECT>-<n>`, keeping the site as the workspace.
pub fn parse_issue_url(url: &str) -> Option<IssueUrl> {
    let u = url::Url::parse(url).ok()?;
    let site = u.host_str()?.to_lowercase();
    if u.scheme() != "https" || !site.ends_with(&format!(".{HOST}")) {
        return None;
    }
    let mut parts = u.path_segments()?;
    if parts.next()? != "browse" {
        return None;
    }
    let key = parts.next()?;
    let (scope, n) = key.split_once('-')?;
    let ok = scope.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && scope
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && n.parse::<u64>().is_ok_and(|n| n >= 1)
        && n.bytes().all(|b| b.is_ascii_digit());
    ok.then(|| IssueUrl {
        host: HOST.to_owned(),
        workspace: site,
        scope: scope.to_owned(),
        key: key.to_owned(),
    })
}

pub fn probe(credential: &Credential) -> TResult<Probe> {
    let tracker = JiraTracker {
        credential: Some(credential.clone()),
    };
    let me = tracker.myself(Some(credential))?;
    let projects = tracker.projects(Some(credential))?;
    let account = trimmed(&me["displayName"])
        .or_else(|| trimmed(&me["emailAddress"]))
        .or_else(|| trimmed(&me["accountId"]))
        .unwrap_or_default();
    Ok(Probe {
        account,
        workspace: site_origin(credential.fields.get("site").map_or("", String::as_str))
            .and_then(|o| url::Url::parse(&o).ok())
            .and_then(|u| u.host_str().map(str::to_owned)),
        scopes: projects
            .iter()
            .filter_map(|p| {
                Some(Scope {
                    key: trimmed(&p["key"])?,
                    name: trimmed(&p["name"])?,
                })
            })
            .collect(),
    })
}

impl JiraTracker {
    /// The key a write names, refused unless it is one of the bound project's.
    fn project_key_of(&self, operation: &'static str, t: &Target) -> TResult<String> {
        let key = require_key(operation, &t.key)?;
        let project = project_key(&t.scope);
        if !key.starts_with(&format!("{project}-")) {
            return Err(fail(
                operation,
                Reason::Failed,
                &format!("{key} does not belong to Jira project {project}."),
            ));
        }
        Ok(key)
    }

    /// The account a client named by display name, email or id, among those the project
    /// assigns.
    fn account_id(
        &self,
        operation: &'static str,
        scope: &str,
        assignees: &[String],
    ) -> TResult<Option<String>> {
        let Some(first) = assignees.first() else {
            return Ok(None);
        };
        if assignees.len() > 1 {
            return Err(fail(
                operation,
                Reason::Failed,
                "A Jira issue has one assignee at most.",
            ));
        }
        let project = project_key(scope);
        let (users, _) = self.assignable(&project, None)?;
        // Jira hides users after paging, so the pages read never prove someone is missing.
        let mut found = users.iter().find(|u| matches_user(u, first)).cloned();
        if found.is_none() {
            found = self
                .find_users(first)?
                .into_iter()
                .find(|u| matches_user(u, first));
        }
        if found.is_none() && !first.contains(char::is_whitespace) && !first.contains('@') {
            let (users, _) = self.assignable(&project, Some(("accountId", first)))?;
            found = users.into_iter().find(|u| u["accountId"] == first.as_str());
        }
        found
            .and_then(|u| u["accountId"].as_str().map(str::to_owned))
            .map(Some)
            .ok_or_else(|| {
                fail(
                    operation,
                    Reason::Failed,
                    &format!("\"{first}\" cannot be assigned issues in this Jira project."),
                )
            })
    }
}

fn label_names(operation: &'static str, labels: &[String]) -> TResult<Vec<String>> {
    labels
        .iter()
        .map(|l| {
            if l.trim().contains(char::is_whitespace) {
                Err(fail(
                    operation,
                    Reason::Failed,
                    &format!("A Jira label has no spaces: \"{l}\"."),
                ))
            } else {
                Ok(l.trim().to_owned())
            }
        })
        .collect()
}

impl Tracker for JiraTracker {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }

    fn viewer(&self, _host: &str) -> TResult<String> {
        let me = self.myself(None)?;
        actor(&me).map(|a| a.login).ok_or_else(|| {
            fail(
                "getViewer",
                Reason::Failed,
                "Jira did not name the account.",
            )
        })
    }

    fn list(&self, q: &ListQuery) -> TResult<Page> {
        let project = project_key(&q.scope);
        let origin = self.origin()?;
        // The filter names a person as issues do; JQL is only exact about an account id.
        let assignee = match &q.assignee {
            None => None,
            Some(a) => Some(
                self.find_users(a)?
                    .into_iter()
                    .find(|u| same_text(u["displayName"].as_str(), a))
                    .and_then(|u| u["accountId"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| a.clone()),
            ),
        };
        // `ENG-12`, `#12` or `12` also asks for that one issue of this project.
        let reference = q.query.as_deref().and_then(|text| {
            let t = text.trim();
            let digits = t
                .strip_prefix(&format!("{project}-"))
                .or_else(|| {
                    t.to_uppercase()
                        .starts_with(&format!("{project}-"))
                        .then(|| &t[project.len() + 1..])
                })
                .or_else(|| t.strip_prefix('#'))
                .unwrap_or(t);
            (!digits.is_empty()
                && !digits.starts_with('0')
                && digits.bytes().all(|b| b.is_ascii_digit()))
            .then(|| digits.to_owned())
        });
        let jql = |with_reference: bool| {
            let mut parts = vec![format!("project = {}", quoted(&project))];
            match q.state {
                ListState::All => {}
                ListState::Closed => parts.push("statusCategory = Done".into()),
                ListState::Open => parts.push("statusCategory != Done".into()),
            }
            match q.whose.involvement {
                Involvement::Assigned => parts.push("assignee = currentUser()".into()),
                Involvement::Authored => parts.push("reporter = currentUser()".into()),
                // Jira cannot search for mentions of a person; watching is the nearest.
                Involvement::Mentioned => parts.push("watcher = currentUser()".into()),
                Involvement::All => {}
            }
            if let Some(a) = &assignee {
                parts.push(format!("assignee = {}", quoted(a)));
            }
            for l in &q.labels {
                parts.push(format!("labels = {}", quoted(l)));
            }
            if let Some(text) = &q.query {
                parts.push(match (&reference, with_reference) {
                    (Some(n), true) => format!(
                        "(text ~ {} OR key = {})",
                        quoted(text),
                        quoted(&format!("{project}-{n}"))
                    ),
                    _ => format!("text ~ {}", quoted(text)),
                });
            }
            format!(
                "{} ORDER BY {} DESC",
                parts.join(" AND "),
                if q.sort == Sort::Created {
                    "created"
                } else {
                    "updated"
                }
            )
        };
        let run = |with_reference: bool| {
            let mut body = json!({
                "jql": jql(with_reference),
                "maxResults": q.limit,
                "fields": ISSUE_FIELDS.split(',').collect::<Vec<_>>(),
            });
            if let Some(c) = &q.cursor {
                body["nextPageToken"] = json!(c);
            }
            self.send(
                "search",
                "POST",
                "/rest/api/3/search/jql",
                &[],
                Some(body),
                None,
            )
        };
        let page = match run(true) {
            // Jira refuses the whole query over a key that names no issue.
            Err(e) if reference.is_some() && e.reason == Reason::Failed => run(false)?,
            other => other?,
        };
        Ok(Page {
            items: page["issues"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|i| summary(i, &origin, 0))
                .collect(),
            next_cursor: trimmed(&page["nextPageToken"]),
        })
    }

    fn issue(&self, t: &Target) -> TResult<super::Detail> {
        let key = require_key("getIssue", &t.key)?;
        let origin = self.origin()?;
        let issue = self.get_issue(&key)?;
        let (comments, total) = self.comment_page(&key, 0)?;
        let allowed = self
            .send(
                "permissions",
                "GET",
                "/rest/api/3/mypermissions",
                &[
                    ("issueKey", key.clone()),
                    (
                        "permissions",
                        "TRANSITION_ISSUES,ADD_COMMENTS,EDIT_ISSUES,ASSIGN_ISSUES".into(),
                    ),
                ],
                None,
                None,
            )
            .ok();
        let me = self.myself(None).ok();
        let s = summary(&issue, &origin, total);
        let have = |name: &str| {
            allowed
                .as_ref()
                .is_some_and(|a| a["permissions"][name]["havePermission"] == true)
        };
        let comment_count = comments.len() as u64;
        Ok(super::Detail {
            body: adf_to_markdown(&issue["fields"]["description"]),
            viewer: me.as_ref().and_then(actor).map(|a| a.login),
            viewer_permissions: if allowed.is_none() {
                ViewerPermissions::everything()
            } else {
                ViewerPermissions {
                    set_state: have("TRANSITION_ISSUES"),
                    comment: have("ADD_COMMENTS"),
                    edit: have("EDIT_ISSUES"),
                    labels: have("EDIT_ISSUES"),
                    assignees: have("ASSIGN_ISSUES"),
                }
            },
            states: to_states(&issue),
            comments: comments.iter().map(|c| to_comment(c, &s.url)).collect(),
            comment_audiences: issue["fields"]["project"]["projectTypeKey"] == "service_desk",
            comments_cursor: (total > comment_count).then(|| comment_count.to_string()),
            events: to_events(&issue["changelog"]["histories"]),
            linked_pull_requests: vec![],
            summary: s,
            ..super::Detail::default()
        })
    }

    fn comments(&self, t: &Target, cursor: &str) -> TResult<CommentsPage> {
        let key = require_key("getComments", &t.key)?;
        let start = cursor.parse::<u64>().unwrap_or(0);
        let origin = self.origin()?;
        let (comments, total) = self.comment_page(&key, start)?;
        let read = start + comments.len() as u64;
        let url = format!("{origin}/browse/{key}");
        Ok(CommentsPage {
            next_cursor: (!comments.is_empty() && read < total).then(|| read.to_string()),
            comments: comments.iter().map(|c| to_comment(c, &url)).collect(),
        })
    }

    fn create(&self, c: &Create) -> TResult<Created> {
        let project = project_key(&c.scope);
        let origin = self.origin()?;
        let types = self.send(
            "issueTypes",
            "GET",
            &format!(
                "/rest/api/3/issue/createmeta/{}/issuetypes",
                urlencode(&project)
            ),
            &[("maxResults", PAGE.to_string())],
            None,
            None,
        )?;
        let labels = label_names("create", &c.labels)?;
        let assignee = self.account_id("create", &c.scope, &c.assignees)?;
        let types = types["issueTypes"].as_array().cloned().unwrap_or_default();
        // Jira files nothing without a type; a Task is the one nearly every project has.
        let ty = types
            .iter()
            .find(|t| t["name"] == "Task")
            .or_else(|| types.iter().find(|t| t["subtask"] != true))
            .ok_or_else(|| {
                fail(
                    "create",
                    Reason::Failed,
                    &format!("Jira project {project} has no issue type this account can create."),
                )
            })?;
        let mut fields = json!({
            "project": { "key": project },
            "issuetype": { "id": ty["id"] },
            "summary": c.title,
        });
        if !c.body.trim().is_empty() {
            fields["description"] = markdown_to_adf(&c.body);
        }
        if !labels.is_empty() {
            fields["labels"] = json!(labels);
        }
        if let Some(a) = assignee {
            fields["assignee"] = json!({ "accountId": a });
        }
        let created = self.send(
            "createIssue",
            "POST",
            "/rest/api/3/issue",
            &[],
            Some(json!({ "fields": fields })),
            None,
        )?;
        let key = trimmed(&created["key"]).ok_or_else(|| {
            fail(
                "createIssue",
                Reason::Failed,
                "Jira returned an unexpected body.",
            )
        })?;
        Ok(Created {
            url: format!("{origin}/browse/{key}"),
            display_key: key.clone(),
            key,
        })
    }

    fn comment(&self, t: &Target, body: &str, audience: Option<&str>) -> TResult<()> {
        let key = self.project_key_of("comment", t)?;
        let issue = self.send(
            "addComment",
            "GET",
            &format!("/rest/api/3/issue/{}", urlencode(&key)),
            &[("fields", "project".into())],
            None,
            None,
        )?;
        let service_desk = issue["fields"]["project"]["projectTypeKey"] == "service_desk";
        if !service_desk && audience == Some("internal") {
            return Err(fail(
                "addComment",
                Reason::Failed,
                &format!(
                    "{key} is not in a Service Management project, so it has no internal notes."
                ),
            ));
        }
        // A service desk comment is a reply the customer sees unless marked internal.
        let adf = markdown_to_adf(body);
        let payload = if service_desk {
            json!({ "body": adf, "properties": [
                { "key": "sd.public.comment", "value": { "internal": audience != Some("public") } }
            ] })
        } else {
            json!({ "body": adf })
        };
        self.send(
            "addComment",
            "POST",
            &format!("/rest/api/3/issue/{}/comment", urlencode(&key)),
            &[],
            Some(payload),
            None,
        )
        .map(drop)
    }

    fn update(&self, t: &Target, u: &Update) -> TResult<()> {
        let key = self.project_key_of("update", t)?;
        if u.body.is_some() {
            let current = self.get_issue(&key)?;
            if has_unwritable_content(&current["fields"]["description"]) {
                return Err(fail(
                    "update",
                    Reason::Failed,
                    "This description holds formatting Markdown cannot keep, such as attachments, mentions, panels or colored text. Edit it in Jira.",
                ));
            }
        }
        let mut fields = serde_json::Map::new();
        if let Some(v) = &u.title {
            fields.insert("summary".into(), json!(v));
        }
        if let Some(v) = &u.body {
            fields.insert("description".into(), markdown_to_adf(v));
        }
        if let Some(v) = &u.labels {
            fields.insert("labels".into(), json!(label_names("update", v)?));
        }
        if let Some(v) = &u.assignees {
            let id = self.account_id("update", &t.scope, v)?;
            fields.insert(
                "assignee".into(),
                id.map_or(Value::Null, |id| json!({ "accountId": id })),
            );
        }
        self.send(
            "updateIssue",
            "PUT",
            &format!("/rest/api/3/issue/{}", urlencode(&key)),
            &[],
            Some(json!({ "fields": fields })),
            None,
        )
        .map(drop)
    }

    fn set_state(&self, t: &Target, state: &str) -> TResult<()> {
        let key = self.project_key_of("setState", t)?;
        let issue = self.get_issue(&key)?;
        if issue["fields"]["status"]["name"] == state {
            return Ok(());
        }
        let transitions = issue["transitions"].as_array().cloned().unwrap_or_default();
        // A move's own name picks one of several that reach the same status (Resolve, Cancel).
        let named = transitions.iter().find(|m| m["name"] == state);
        let reaching: Vec<&Value> = transitions
            .iter()
            .filter(|m| m["to"]["name"] == state)
            .collect();
        if named.is_none() && reaching.len() > 1 {
            let names: Vec<String> = reaching
                .iter()
                .map(|m| format!("\"{}\"", m["name"].as_str().unwrap_or_default()))
                .collect();
            return Err(fail(
                "setState",
                Reason::Failed,
                &format!(
                    "Several moves reach \"{state}\": {}. Name the move to make.",
                    names.join(", ")
                ),
            ));
        }
        let wanted = named.or(reaching.first().copied()).ok_or_else(|| {
            fail(
                "setState",
                Reason::Failed,
                &format!(
                    "This issue's workflow has no move to \"{state}\" from \"{}\".",
                    issue["fields"]["status"]["name"]
                        .as_str()
                        .unwrap_or_default()
                ),
            )
        })?;
        self.send(
            "transition",
            "POST",
            &format!("/rest/api/3/issue/{}/transitions", urlencode(&key)),
            &[],
            Some(json!({ "transition": { "id": wanted["id"] } })),
            None,
        )
        .map(drop)
    }

    fn candidates(&self, _host: &str, scope: &str, query: Option<&str>) -> TResult<Candidates> {
        // A person search does not need the label catalogue.
        let (names, labels_truncated) = if query.is_some() {
            (vec![], false)
        } else {
            let mut names = vec![];
            let mut truncated = true;
            for page in 0..MAX_PAGES {
                let v = self.send(
                    "labels",
                    "GET",
                    "/rest/api/3/label",
                    &[
                        ("startAt", (page * PAGE).to_string()),
                        ("maxResults", PAGE.to_string()),
                    ],
                    None,
                    None,
                )?;
                let batch = v["values"].as_array().cloned().unwrap_or_default();
                let short = (batch.len() as u64) < PAGE;
                names.extend(batch);
                if short {
                    truncated = false;
                    break;
                }
            }
            (names, truncated)
        };
        let (people, people_truncated) =
            self.assignable(&project_key(scope), query.map(|q| ("query", q)))?;
        Ok(Candidates {
            labels: names
                .iter()
                .filter_map(|n| n.as_str().filter(|n| !n.trim().is_empty()))
                .map(|n| LabelCandidate {
                    name: n.to_owned(),
                    color: None,
                    description: None,
                })
                .collect(),
            assignees: people
                .iter()
                .filter_map(|u| {
                    Some(AssigneeCandidate {
                        actor: actor(u)?,
                        id: u["accountId"].as_str()?.to_owned(),
                    })
                })
                .collect(),
            // Jira filters each assignable page after reading it, so no page shows the list ended.
            assignee_search: true,
            truncated: labels_truncated || people_truncated,
        })
    }
}
