//! GitLab issues (T3's `GitLabIssueTracker.ts`, `gitLabIssueJson.ts`), read and written through
//! `glab api`. A scope is the project's full path (`group/sub/name`) and an issue key its
//! project-local number (`iid`).

use serde_json::{Value, json};

use super::{
    Actor, AssigneeCandidate, Candidates, Capabilities, CommentsPage, Create, Created, Detail,
    Involvement, Label, LabelCandidate, LinkedPullRequest, ListQuery, ListState, Page, Reason,
    Sort, State, Summary, TResult, Target, Tracker, TrackerError, Update, ViewerPermissions,
    trimmed,
};
use crate::forge::gitlab::Glab;
use crate::forge::{ForgeError, ForgeErrorReason, GITLAB_MISSING_TOOL, GITLAB_NOT_AUTHENTICATED};
use crate::github_pr::Reaction;

const KIND: &str = super::GITLAB;

const CAPABILITIES: Capabilities = Capabilities {
    create: true,
    edit: true,
    comment: true,
    labels: true,
    assignees: true,
    linked_pull_requests: true,
    events: false,
    search: true,
    internal_comments: false,
    reactions: true,
};

const COMMENT_PAGE: usize = 100;
/// GitHub's reaction names, in the order T3's picker lists them, as GitLab's award emoji.
const AWARDS: [(&str, &str); 8] = [
    ("+1", "thumbsup"),
    ("-1", "thumbsdown"),
    ("laugh", "smile"),
    ("hooray", "tada"),
    ("confused", "confused"),
    ("heart", "heart"),
    ("rocket", "rocket"),
    ("eyes", "eyes"),
];

pub struct GitLabTracker {
    pub glab: Glab,
}

fn fail(operation: &'static str, e: ForgeError) -> TrackerError {
    let (reason, detail) = match e.reason {
        ForgeErrorReason::MissingTool => (Reason::MissingTool, GITLAB_MISSING_TOOL.to_owned()),
        ForgeErrorReason::Unauthenticated => {
            (Reason::Unauthenticated, GITLAB_NOT_AUTHENTICATED.to_owned())
        }
        ForgeErrorReason::RateLimited => (Reason::RateLimited, e.message),
        ForgeErrorReason::NotFound => (
            Reason::NotFound,
            "GitLab could not find the requested issue.".to_owned(),
        ),
        _ => (Reason::Failed, e.message),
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
        "GitLab could not find the requested issue.",
    )
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn project_path(scope: &str, operation: &'static str) -> TResult<String> {
    let ok = scope.split('/').count() >= 2
        && scope
            .split('/')
            .all(|s| !s.is_empty() && s != "." && s != "..")
        && !scope.contains(['?', '#', '%', ' ']);
    if ok {
        Ok(crate::forge::gitlab::project(scope))
    } else {
        Err(invalid(
            operation,
            "A project was named that GitLab cannot address.",
        ))
    }
}

fn issue_path(t: &Target, operation: &'static str) -> TResult<String> {
    let p = project_path(&t.scope, operation)?;
    let n = t
        .key
        .parse::<u64>()
        .ok()
        .filter(|n| *n >= 1 && t.key.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| not_found(operation))?;
    Ok(format!("projects/{p}/issues/{n}"))
}

fn actor(v: &Value) -> Option<Actor> {
    let login = trimmed(&v["username"])?;
    Some(Actor {
        login,
        name: trimmed(&v["name"]),
        avatar_url: trimmed(&v["avatar_url"]),
        is_bot: v["bot"].as_bool() == Some(true),
    })
}

fn labels(v: &Value) -> Vec<Label> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| match l {
            Value::String(n) => {
                trimmed(&Value::String(n.clone())).map(|name| Label { name, color: None })
            }
            _ => Some(Label {
                name: trimmed(&l["name"])?,
                color: trimmed(&l["color"]).map(|c| c.trim_start_matches('#').to_owned()),
            }),
        })
        .collect()
}

fn state_of(v: &Value) -> State {
    if v["state"].as_str() == Some("closed") {
        State::closed("Closed", Some("completed"))
    } else {
        State::open("Open")
    }
}

fn summary(host: &str, scope: &str, v: &Value) -> Option<Summary> {
    let iid = v["iid"].as_u64()?;
    Some(Summary {
        tracker: KIND.to_owned(),
        host: host.to_owned(),
        scope: scope.to_owned(),
        key: iid.to_string(),
        display_key: format!("#{iid}"),
        title: v["title"].as_str().unwrap_or_default().to_owned(),
        url: v["web_url"].as_str().unwrap_or_default().to_owned(),
        author: actor(&v["author"]),
        state: state_of(v),
        created_at: v["created_at"].as_str().unwrap_or_default().to_owned(),
        updated_at: v["updated_at"].as_str().unwrap_or_default().to_owned(),
        closed_at: trimmed(&v["closed_at"]),
        assignees: v["assignees"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(actor)
            .collect(),
        labels: labels(&v["labels"]),
        comment_count: v["user_notes_count"].as_u64().unwrap_or(0),
    })
}

fn comment(url: &str, n: &Value) -> Option<super::Comment> {
    if n["system"].as_bool() == Some(true) {
        return None;
    }
    let id = n["id"].as_u64()?;
    Some(super::Comment {
        id: id.to_string(),
        author: actor(&n["author"]),
        body: n["body"].as_str().unwrap_or_default().to_owned(),
        created_at: n["created_at"].as_str().unwrap_or_default().to_owned(),
        url: Some(format!("{url}#note_{id}")),
        internal: n["internal"].as_bool() == Some(true),
        reactions: None,
    })
}

fn award_name(content: &str) -> Option<&'static str> {
    AWARDS.iter().find(|(c, _)| *c == content).map(|(_, a)| *a)
}

fn reactions_of(list: &[Value], viewer: &str) -> Vec<Reaction> {
    let mut out: Vec<Reaction> = AWARDS
        .iter()
        .map(|(c, _)| Reaction {
            content: (*c).to_owned(),
            count: 0,
            actors: vec![],
            mine: None,
        })
        .collect();
    for r in list {
        let Some(slot) = r["name"]
            .as_str()
            .and_then(|n| AWARDS.iter().position(|(_, a)| *a == n))
        else {
            continue;
        };
        out[slot].count += 1;
        match r["user"]["username"].as_str() {
            Some(u) if u.eq_ignore_ascii_case(viewer) => out[slot].mine = r["id"].as_u64(),
            Some(u) => out[slot].actors.push(u.to_owned()),
            None => {}
        }
    }
    out.retain(|r| r.count > 0);
    out
}

fn linked(v: &Value, closes: bool) -> Option<LinkedPullRequest> {
    let number = v["iid"].as_u64()?;
    let full = v["references"]["full"].as_str().unwrap_or_default();
    let repository = full.split_once('!').map_or("", |(r, _)| r).to_owned();
    Some(LinkedPullRequest {
        repository,
        number,
        title: v["title"].as_str().unwrap_or_default().to_owned(),
        url: v["web_url"].as_str().unwrap_or_default().to_owned(),
        state: match v["state"].as_str() {
            Some("merged") => "merged",
            Some("closed" | "locked") => "closed",
            _ => "open",
        }
        .to_owned(),
        is_draft: v["draft"].as_bool() == Some(true),
        closes_issue: closes,
    })
}

impl GitLabTracker {
    fn user_ids(&self, host: &str, logins: &[String], op: &'static str) -> TResult<Vec<u64>> {
        logins
            .iter()
            .map(|l| {
                let v = self
                    .glab
                    .get(host, &format!("users?username={}", enc(l)))
                    .map_err(|e| fail(op, e))?;
                v[0]["id"]
                    .as_u64()
                    .ok_or_else(|| invalid(op, &format!("No GitLab user named {l}.")))
            })
            .collect()
    }

    fn notes(&self, t: &Target, page: usize, op: &'static str) -> TResult<(Vec<Value>, bool)> {
        let path = issue_path(t, op)?;
        let v = self
            .glab
            .get(
                &t.host,
                &format!(
                    "{path}/notes?sort=desc&order_by=created_at&per_page={COMMENT_PAGE}&page={page}"
                ),
            )
            .map_err(|e| fail(op, e))?;
        let list = v.as_array().cloned().unwrap_or_default();
        let more = list.len() >= COMMENT_PAGE;
        Ok((list, more))
    }

    fn page_of(
        &self,
        t: &Target,
        page: usize,
        url: &str,
        op: &'static str,
    ) -> TResult<CommentsPage> {
        let (list, more) = self.notes(t, page, op)?;
        let mut comments: Vec<_> = list.iter().filter_map(|n| comment(url, n)).collect();
        comments.reverse();
        Ok(CommentsPage {
            comments,
            next_cursor: more.then(|| (page + 1).to_string()),
        })
    }
}

impl Tracker for GitLabTracker {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }

    fn viewer(&self, host: &str) -> TResult<String> {
        let v = self
            .glab
            .get(host, "user")
            .map_err(|e| fail("getViewer", e))?;
        trimmed(&v["username"])
            .ok_or_else(|| invalid("getViewer", "GitLab did not name the signed-in account."))
    }

    fn list(&self, q: &ListQuery) -> TResult<Page> {
        let p = project_path(&q.scope, "listIssues")?;
        let page: usize = q
            .cursor
            .as_deref()
            .and_then(|c| c.parse().ok())
            .unwrap_or(1);
        let limit = q.limit.clamp(1, 100);
        let mut path = format!(
            "projects/{p}/issues?state={}&order_by={}&sort=desc&with_labels_details=true&per_page={limit}&page={page}",
            match q.state {
                ListState::All => "all",
                ListState::Open => "opened",
                ListState::Closed => "closed",
            },
            match q.sort {
                Sort::Updated => "updated_at",
                Sort::Created => "created_at",
            }
        );
        match q.whose.involvement {
            Involvement::Assigned => {
                path.push_str(&format!("&assignee_username={}", enc(&q.whose.viewer)))
            }
            Involvement::Authored => {
                path.push_str(&format!("&author_username={}", enc(&q.whose.viewer)))
            }
            Involvement::Mentioned => {
                path.push_str(&format!("&search={}", enc(&format!("@{}", q.whose.viewer))))
            }
            Involvement::All => {}
        }
        if let Some(text) = q.query.as_deref().map(str::trim).filter(|t| !t.is_empty())
            && q.whose.involvement != Involvement::Mentioned
        {
            path.push_str(&format!("&search={}&in=title,description", enc(text)));
        }
        if !q.labels.is_empty() {
            let l: Vec<String> = q.labels.iter().map(|l| enc(l)).collect();
            path.push_str(&format!("&labels={}", l.join(",")));
        }
        if let Some(a) = &q.assignee {
            path.push_str(&format!("&assignee_username={}", enc(a)));
        }
        let v = self
            .glab
            .get(&q.host, &path)
            .map_err(|e| fail("listIssues", e))?;
        let list = v.as_array().cloned().unwrap_or_default();
        Ok(Page {
            items: list
                .iter()
                .filter_map(|i| summary(&q.host, &q.scope, i))
                .collect(),
            next_cursor: (list.len() as u64 >= limit).then(|| (page + 1).to_string()),
        })
    }

    fn issue(&self, t: &Target) -> TResult<Detail> {
        let path = issue_path(t, "getIssue")?;
        let raw = self
            .glab
            .get(&t.host, &format!("{path}?with_labels_details=true"))
            .map_err(|e| fail("getIssue", e))?;
        let s = summary(&t.host, &t.scope, &raw).ok_or_else(|| not_found("getIssue"))?;
        let viewer = self.viewer(&t.host).ok();
        let me = viewer.clone().unwrap_or_default();
        let level = self
            .glab
            .get(
                &t.host,
                &format!("projects/{}", project_path(&t.scope, "getIssue")?),
            )
            .ok()
            .and_then(|p| {
                [
                    p["permissions"]["project_access"]["access_level"].as_u64(),
                    p["permissions"]["group_access"]["access_level"].as_u64(),
                ]
                .into_iter()
                .flatten()
                .max()
            });
        let is_author = s
            .author
            .as_ref()
            .is_some_and(|a| a.login.eq_ignore_ascii_case(&me));
        let triage = level.is_none_or(|l| l >= 20);
        let develop = level.is_none_or(|l| l >= 30);
        let page = self.page_of(t, 1, &s.url, "getIssue")?;
        let closing = self
            .glab
            .get(&t.host, &format!("{path}/closed_by"))
            .ok()
            .map(|v| v.as_array().cloned().unwrap_or_default())
            .unwrap_or_default();
        let related = self
            .glab
            .get(&t.host, &format!("{path}/related_merge_requests"))
            .ok()
            .map(|v| v.as_array().cloned().unwrap_or_default())
            .unwrap_or_default();
        let mut links: Vec<LinkedPullRequest> =
            closing.iter().filter_map(|m| linked(m, true)).collect();
        for m in related.iter().filter_map(|m| linked(m, false)) {
            if !links
                .iter()
                .any(|l| l.number == m.number && l.repository == m.repository)
            {
                links.push(m);
            }
        }
        let awards = self
            .glab
            .get(&t.host, &format!("{path}/award_emoji?per_page=100"))
            .ok()
            .map(|v| v.as_array().cloned().unwrap_or_default())
            .unwrap_or_default();
        Ok(Detail {
            summary: s,
            viewer,
            viewer_permissions: ViewerPermissions {
                set_state: develop || is_author,
                comment: true,
                edit: develop || is_author,
                labels: triage,
                assignees: triage,
            },
            states: vec![
                State::open("Open"),
                State::closed("Closed", Some("completed")),
            ],
            body: raw["description"].as_str().unwrap_or_default().to_owned(),
            reactions: Some(reactions_of(&awards, &me)),
            comments: page.comments,
            comments_cursor: page.next_cursor,
            linked_pull_requests: links,
            ..Detail::default()
        })
    }

    fn comments(&self, t: &Target, cursor: &str) -> TResult<CommentsPage> {
        let page: usize = cursor.parse().map_err(|_| not_found("getComments"))?;
        let path = issue_path(t, "getComments")?;
        let issue = self
            .glab
            .get(&t.host, &path)
            .map_err(|e| fail("getComments", e))?;
        self.page_of(
            t,
            page,
            issue["web_url"].as_str().unwrap_or_default(),
            "getComments",
        )
    }

    fn create(&self, c: &Create) -> TResult<Created> {
        let p = project_path(&c.scope, "create")?;
        let mut body = json!({ "title": c.title, "description": c.body });
        if !c.labels.is_empty() {
            body["labels"] = json!(c.labels.join(","));
        }
        if !c.assignees.is_empty() {
            body["assignee_ids"] = json!(self.user_ids(&c.host, &c.assignees, "create")?);
        }
        let v = self
            .glab
            .send(&c.host, "POST", &format!("projects/{p}/issues"), &body)
            .map_err(|e| fail("create", e))?;
        let iid = v["iid"]
            .as_u64()
            .ok_or_else(|| invalid("create", "GitLab returned no issue."))?;
        Ok(Created {
            key: iid.to_string(),
            display_key: format!("#{iid}"),
            url: v["web_url"].as_str().unwrap_or_default().to_owned(),
        })
    }

    fn comment(&self, t: &Target, body: &str, _audience: Option<&str>) -> TResult<()> {
        let path = issue_path(t, "comment")?;
        self.glab
            .send(
                &t.host,
                "POST",
                &format!("{path}/notes"),
                &json!({ "body": body }),
            )
            .map(drop)
            .map_err(|e| fail("comment", e))
    }

    fn update(&self, t: &Target, u: &Update) -> TResult<()> {
        let path = issue_path(t, "update")?;
        let mut body = json!({});
        if let Some(title) = &u.title {
            body["title"] = json!(title);
        }
        if let Some(text) = &u.body {
            body["description"] = json!(text);
        }
        if let Some(l) = &u.labels {
            body["labels"] = json!(l.join(","));
        }
        if let Some(a) = &u.assignees {
            body["assignee_ids"] = json!(self.user_ids(&t.host, a, "update")?);
        }
        self.glab
            .send(&t.host, "PUT", &path, &body)
            .map(drop)
            .map_err(|e| fail("update", e))
    }

    fn set_state(&self, t: &Target, state: &str) -> TResult<()> {
        let path = issue_path(t, "setState")?;
        let event = match state.trim().to_lowercase().as_str() {
            "closed" | "close" => "close",
            "open" | "opened" | "reopen" => "reopen",
            other => {
                return Err(invalid(
                    "setState",
                    &format!("\"{other}\" is not a state of this issue: Open, Closed."),
                ));
            }
        };
        self.glab
            .send(&t.host, "PUT", &path, &json!({ "state_event": event }))
            .map(drop)
            .map_err(|e| fail("setState", e))
    }

    fn set_reaction(
        &self,
        t: &Target,
        subject: Option<&str>,
        content: &str,
        reacted: bool,
    ) -> TResult<()> {
        let op = "setReaction";
        let path = issue_path(t, op)?;
        let base = match subject {
            None => format!("{path}/award_emoji"),
            Some(id) if id.bytes().all(|b| b.is_ascii_digit()) && !id.is_empty() => {
                format!("{path}/notes/{id}/award_emoji")
            }
            Some(_) => return Err(invalid(op, "This cannot be reacted to.")),
        };
        let name = award_name(content)
            .ok_or_else(|| invalid(op, "This reaction is not available on GitLab."))?;
        if reacted {
            return self
                .glab
                .send(&t.host, "POST", &base, &json!({ "name": name }))
                .map(drop)
                .map_err(|e| fail(op, e));
        }
        let me = self.viewer(&t.host)?;
        let list = self
            .glab
            .get(&t.host, &format!("{base}?per_page=100"))
            .map_err(|e| fail(op, e))?;
        let mine = list
            .as_array()
            .into_iter()
            .flatten()
            .find(|r| {
                r["name"] == name
                    && r["user"]["username"]
                        .as_str()
                        .is_some_and(|u| u.eq_ignore_ascii_case(&me))
            })
            .and_then(|r| r["id"].as_u64())
            .ok_or_else(|| invalid(op, "You have not reacted with that."))?;
        self.glab
            .post(&t.host, "DELETE", &format!("{base}/{mine}"))
            .map(drop)
            .map_err(|e| fail(op, e))
    }

    fn candidates(&self, host: &str, scope: &str, query: Option<&str>) -> TResult<Candidates> {
        let p = project_path(scope, "getCandidates")?;
        let labels = self
            .glab
            .get(host, &format!("projects/{p}/labels?per_page=100"))
            .map_err(|e| fail("getCandidates", e))?;
        let search = query
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map_or(String::new(), |q| format!("&search={}", enc(q)));
        let users = self
            .glab
            .get(host, &format!("projects/{p}/users?per_page=100{search}"))
            .map_err(|e| fail("getCandidates", e))?;
        let label_list = labels.as_array().cloned().unwrap_or_default();
        let user_list = users.as_array().cloned().unwrap_or_default();
        Ok(Candidates {
            truncated: label_list.len() >= 100 || user_list.len() >= 100,
            assignee_search: user_list.len() >= 100,
            labels: label_list
                .iter()
                .filter_map(|l| {
                    Some(LabelCandidate {
                        name: trimmed(&l["name"])?,
                        color: trimmed(&l["color"]).map(|c| c.trim_start_matches('#').to_owned()),
                        description: trimmed(&l["description"]),
                    })
                })
                .collect(),
            assignees: user_list
                .iter()
                .filter_map(|u| {
                    let a = actor(u)?;
                    Some(AssigneeCandidate {
                        id: a.login.clone(),
                        actor: a,
                    })
                })
                .collect(),
        })
    }
}

/// `(host, project path, iid)` of `https://host/group/sub/name/-/issues/12` (and its
/// incident and work item forms).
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
    let segments: Vec<&str> = u.path_segments()?.collect();
    let i = segments.iter().position(|s| *s == "-")?;
    // No project is below `/groups/`: a work item there is the group's own.
    if i < 2 || segments[0] == "groups" || segments[..i].iter().any(|s| s.is_empty()) {
        return None;
    }
    let rest = &segments[i + 1..];
    let number = match rest {
        ["issues", "incident", n, ..] | ["issues", n, ..] | ["work_items", n, ..] => n,
        _ => return None,
    };
    number
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
        .map(|_| (host, segments[..i].join("/"), (*number).to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_urls_name_their_project_and_number() {
        assert_eq!(
            parse_issue_url("https://gitlab.com/group/sub/proj/-/issues/12#note_3"),
            Some(("gitlab.com".into(), "group/sub/proj".into(), "12".into()))
        );
        assert_eq!(
            parse_issue_url("https://git.corp.example:8443/a/b/-/issues/incident/4"),
            Some(("git.corp.example:8443".into(), "a/b".into(), "4".into()))
        );
        assert_eq!(
            parse_issue_url("https://gitlab.com/groups/g/-/work_items/3"),
            None
        );
        assert_eq!(parse_issue_url("https://github.com/o/r/issues/3"), None);
        assert_eq!(
            parse_issue_url("https://gitlab.com/a/b/-/merge_requests/3"),
            None
        );
    }

    #[test]
    fn an_issue_reads_as_a_summary() {
        let v = json!({
            "iid": 7, "title": "Crash", "web_url": "https://gitlab.com/a/b/-/issues/7",
            "state": "closed", "author": { "username": "ada", "name": "Ada" },
            "assignees": [{ "username": "bob" }], "labels": [{ "name": "bug", "color": "#d73a4a" }, "ui"],
            "user_notes_count": 3, "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-02T00:00:00Z",
        });
        let s = summary("gitlab.com", "a/b", &v).expect("summary");
        assert_eq!(
            (s.display_key.as_str(), s.state.category),
            ("#7", super::super::Category::Closed)
        );
        assert_eq!(s.labels.len(), 2);
        assert_eq!(s.labels[0].color.as_deref(), Some("d73a4a"));
        assert_eq!((s.comment_count, s.assignees[0].login.as_str()), (3, "bob"));
    }

    #[test]
    fn reactions_count_by_award() {
        let list = vec![
            json!({ "id": 1, "name": "thumbsup", "user": { "username": "me" } }),
            json!({ "id": 2, "name": "thumbsup", "user": { "username": "ada" } }),
            json!({ "id": 3, "name": "unknown", "user": { "username": "ada" } }),
        ];
        let r = reactions_of(&list, "me");
        assert_eq!(r.len(), 1);
        assert_eq!(
            (r[0].count, r[0].mine, r[0].actors.clone()),
            (2, Some(1), vec!["ada".to_owned()])
        );
    }
}
