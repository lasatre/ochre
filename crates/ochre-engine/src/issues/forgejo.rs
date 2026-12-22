//! Forgejo and Gitea issues (T3's `ForgejoIssueTracker.ts`, `forgejoIssueJson.ts`), read and
//! written through the same `fj`/`gt` transport as the pull requests. A scope is the
//! repository's `owner/name` and an issue key its number; every cursor is the next page number.

use serde_json::{Value, json};

use super::{
    Actor, AssigneeCandidate, Candidates, Capabilities, Comment, CommentsPage, Create, Created,
    Detail, Event, EventRef, Involvement, Label, LabelCandidate, LinkedPullRequest, ListQuery,
    ListState, Page, Reason, Sort, State, Summary, TResult, Target, Tracker, TrackerError, Update,
    ViewerPermissions, trimmed,
};
use crate::forge::forgejo::Api;
use crate::forge::{ForgeError, ForgeErrorReason};
use crate::github_pr::Reaction;

const KIND: &str = super::FORGEJO;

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

/// Forgejo's own ceiling on a page, which a self-hosted server may lower.
const PAGE_SIZE: usize = 50;
const MAX_PAGES: usize = 10;
const REACTIONS: [&str; 8] = [
    "+1", "-1", "laugh", "hooray", "confused", "heart", "rocket", "eyes",
];

/// When a comment was made, and its id: a comments cursor is this key of the oldest one shown.
type CommentKey = (i64, u64);

fn comment_key(c: &Value) -> CommentKey {
    let at = c["created_at"]
        .as_str()
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map_or(0, |t| t.timestamp_millis());
    (at, c["id"].as_u64().unwrap_or(0))
}

pub struct ForgejoTracker {
    pub api: Api,
}

fn fail(operation: &'static str, e: ForgeError) -> TrackerError {
    let reason = match e.reason {
        ForgeErrorReason::MissingTool => Reason::MissingTool,
        ForgeErrorReason::Unauthenticated => Reason::Unauthenticated,
        ForgeErrorReason::RateLimited => Reason::RateLimited,
        ForgeErrorReason::NotFound => Reason::NotFound,
        _ => Reason::Failed,
    };
    TrackerError::new(KIND, operation, reason, e.message)
}

fn invalid(operation: &'static str, detail: &str) -> TrackerError {
    TrackerError::failed(KIND, operation, detail)
}

fn not_found(operation: &'static str) -> TrackerError {
    TrackerError::not_found(
        KIND,
        operation,
        "Forgejo could not find the requested issue.",
    )
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn repo_path(scope: &str) -> String {
    format!(
        "repos/{}",
        scope.split('/').map(enc).collect::<Vec<_>>().join("/")
    )
}

fn number(t: &Target, operation: &'static str) -> TResult<u64> {
    t.key
        .parse::<u64>()
        .ok()
        .filter(|n| *n >= 1 && t.key.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| not_found(operation))
}

fn issue_path(t: &Target, operation: &'static str) -> TResult<String> {
    Ok(format!(
        "{}/issues/{}",
        repo_path(&t.scope),
        number(t, operation)?
    ))
}

fn actor(v: &Value) -> Option<Actor> {
    Some(Actor {
        login: trimmed(&v["login"])?,
        name: trimmed(&v["full_name"]),
        avatar_url: trimmed(&v["avatar_url"]),
        is_bot: false,
    })
}

fn labels(v: &Value) -> Vec<Label> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| {
            Some(Label {
                name: trimmed(&l["name"])?,
                color: trimmed(&l["color"]).map(|c| c.trim_start_matches('#').to_owned()),
            })
        })
        .collect()
}

/// Forgejo has exactly the two states and records no reason for a close.
fn state_of(v: &Value) -> State {
    if v["state"].as_str() == Some("closed") {
        State::closed("Closed", None)
    } else {
        State::open("Open")
    }
}

fn summary(host: &str, scope: &str, v: &Value) -> Option<Summary> {
    let n = v["number"].as_u64()?;
    Some(Summary {
        tracker: KIND.to_owned(),
        host: host.to_owned(),
        scope: scope.to_owned(),
        key: n.to_string(),
        display_key: format!("#{n}"),
        title: v["title"].as_str().unwrap_or_default().to_owned(),
        url: v["html_url"].as_str().unwrap_or_default().to_owned(),
        author: actor(&v["user"]),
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
        comment_count: v["comments"].as_u64().unwrap_or(0),
    })
}

fn comment(c: &Value) -> Option<Comment> {
    Some(Comment {
        id: c["id"].as_u64()?.to_string(),
        author: actor(&c["user"]),
        body: c["body"].as_str().unwrap_or_default().to_owned(),
        created_at: c["created_at"].as_str().unwrap_or_default().to_owned(),
        url: trimmed(&c["html_url"]),
        internal: false,
        reactions: None,
    })
}

fn reactions_of(rows: &[Value], viewer: &str) -> Vec<Reaction> {
    REACTIONS
        .iter()
        .filter_map(|emoji| {
            let matching: Vec<&Value> = rows
                .iter()
                .filter(|r| r["content"].as_str() == Some(emoji))
                .collect();
            (!matching.is_empty()).then(|| Reaction {
                content: (*emoji).to_owned(),
                count: matching.len() as u64,
                actors: matching
                    .iter()
                    .filter_map(|r| r["user"]["login"].as_str())
                    .filter(|l| !l.eq_ignore_ascii_case(viewer))
                    .map(str::to_owned)
                    .collect(),
                mine: matching
                    .iter()
                    .any(|r| {
                        r["user"]["login"]
                            .as_str()
                            .is_some_and(|l| l.eq_ignore_ascii_case(viewer))
                    })
                    .then_some(1),
            })
        })
        .collect()
}

/// What happened to an issue that nobody wrote words for (a timeline row).
fn event(e: &Value) -> Option<Event> {
    let kind = match e["type"].as_str()? {
        "close" => "closed",
        "reopen" => "reopened",
        "assignees" if e["removed_assignee"].as_bool() == Some(true) => "unassigned",
        "assignees" => "assigned",
        "change_title" => "renamed",
        // Forgejo writes `1` into the body of a labelling and nothing into a removal.
        "label" if e["body"].as_str() == Some("1") => "labeled",
        "label" => "unlabeled",
        "issue_ref" | "commit_ref" | "comment_ref" | "pull_ref" => "referenced",
        _ => return None,
    };
    let detail = match kind {
        "assigned" | "unassigned" => trimmed(&e["assignee"]["login"]),
        "renamed" => trimmed(&e["new_title"]),
        "labeled" | "unlabeled" => trimmed(&e["label"]["name"]),
        "referenced" => e["ref_issue"]["number"].as_u64().map(|n| format!("#{n}")),
        _ => None,
    };
    let reference = (kind == "referenced")
        .then(|| {
            let r = &e["ref_issue"];
            Some(EventRef {
                repository: trimmed(&r["repository"]["full_name"]).unwrap_or_default(),
                number: r["number"].as_u64()?,
                kind: if r["pull_request"].is_object() {
                    "pull-request"
                } else {
                    "issue"
                }
                .to_owned(),
                url: trimmed(&r["html_url"]).unwrap_or_default(),
            })
        })
        .flatten();
    Some(Event {
        id: e["id"].as_u64().map(|i| i.to_string()).unwrap_or_default(),
        kind: kind.to_owned(),
        actor: actor(&e["user"]),
        created_at: e["created_at"].as_str().unwrap_or_default().to_owned(),
        detail,
        reference,
    })
}

impl ForgejoTracker {
    fn get(&self, host: &str, path: &str, op: &'static str) -> TResult<Value> {
        self.api
            .call(host, "GET", path, None)
            .map(|r| r.json())
            .map_err(|e| fail(op, e))
    }

    fn send(
        &self,
        host: &str,
        method: &str,
        path: &str,
        body: Option<&Value>,
        op: &'static str,
    ) -> TResult<Value> {
        self.api
            .call(host, method, path, body)
            .map(|r| r.json())
            .map_err(|e| fail(op, e))
    }

    /// One page of a listing and whether another follows.
    fn page(
        &self,
        host: &str,
        path: &str,
        page: usize,
        assume_more: bool,
        op: &'static str,
    ) -> TResult<(Vec<Value>, bool)> {
        let sep = if path.contains('?') { '&' } else { '?' };
        let resp = self
            .api
            .call(
                host,
                "GET",
                &format!("{path}{sep}limit={PAGE_SIZE}&page={page}"),
                None,
            )
            .map_err(|e| fail(op, e))?;
        let rows = resp.json().as_array().cloned().unwrap_or_default();
        let seen = (page - 1) * PAGE_SIZE;
        let more = !rows.is_empty()
            && if resp.link {
                resp.next
            } else {
                assume_more
                    || resp.total.map_or(rows.len() >= PAGE_SIZE, |t| {
                        ((seen + rows.len()) as u64) < t
                    })
            };
        Ok((rows, more))
    }

    fn every(&self, host: &str, path: &str, op: &'static str) -> TResult<Vec<Value>> {
        let mut all = vec![];
        for page in 1..=MAX_PAGES {
            // Forgejo's /timeline omits Link and sets X-Total-Count to the page length.
            let (rows, more) = self.page(host, path, page, true, op)?;
            all.extend(rows);
            if !more {
                break;
            }
        }
        Ok(all)
    }

    /// Names resolve to repository labels first, then organization labels; an unknown name
    /// refuses the write.
    fn label_ids(
        &self,
        host: &str,
        scope: &str,
        names: &[String],
        op: &'static str,
    ) -> TResult<Vec<u64>> {
        if names.is_empty() {
            return Ok(vec![]);
        }
        let mut found: Vec<(String, u64)> = vec![];
        let lists = [
            Some(format!("{}/labels", repo_path(scope))),
            scope
                .rsplit('/')
                .nth(1)
                .map(|owner| format!("orgs/{}/labels", enc(owner))),
        ];
        for path in lists.into_iter().flatten() {
            for page in 1..=MAX_PAGES {
                let Ok((rows, more)) = self.page(host, &path, page, false, op) else {
                    break;
                };
                for l in &rows {
                    if let (Some(n), Some(id)) = (l["name"].as_str(), l["id"].as_u64())
                        && names.iter().any(|w| w == n)
                        && !found.iter().any(|f| f.0 == n)
                    {
                        found.push((n.to_owned(), id));
                    }
                }
                if !more || found.len() >= names.len() {
                    break;
                }
            }
        }
        names
            .iter()
            .map(|n| {
                found
                    .iter()
                    .find(|f| &f.0 == n)
                    .map(|f| f.1)
                    .ok_or_else(|| invalid(op, "Forgejo found no label by one of the names given."))
            })
            .collect()
    }

    /// The newest comments, or the ones before the comment a cursor names.
    fn comments_page(
        &self,
        t: &Target,
        before: Option<CommentKey>,
        viewer: &str,
        op: &'static str,
    ) -> TResult<CommentsPage> {
        let path = issue_path(t, op)?;
        // `/comments` takes no page and answers with every comment, oldest first, so the pages
        // are cut here.
        let all = self.get(&t.host, &format!("{path}/comments"), op)?;
        let all = all.as_array().cloned().unwrap_or_default();
        let earlier: Vec<&Value> = match before {
            None => all.iter().collect(),
            // The server orders by stored seconds and then id, which `created_at` can misorder,
            // so times are compared only once the comment the cursor names is gone.
            Some(key) => match all.iter().position(|c| comment_key(c).1 == key.1) {
                Some(at) => all[..at].iter().collect(),
                None => all.iter().filter(|c| comment_key(c) < key).collect(),
            },
        };
        let shown = &earlier[earlier.len().saturating_sub(PAGE_SIZE)..];
        let next_cursor = shown
            .first()
            .filter(|_| earlier.len() > shown.len())
            .map(|c| {
                let (at, id) = comment_key(c);
                format!("{at}.{id}")
            });
        let mut comments = vec![];
        for c in shown {
            let Some(mut out) = comment(c) else {
                continue;
            };
            let rows = self
                .get(
                    &t.host,
                    &format!(
                        "{}/issues/comments/{}/reactions",
                        repo_path(&t.scope),
                        out.id
                    ),
                    op,
                )
                .ok()
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            out.reactions = Some(reactions_of(&rows, viewer));
            comments.push(out);
        }
        Ok(CommentsPage {
            comments,
            next_cursor,
        })
    }
}

impl Tracker for ForgejoTracker {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }

    fn viewer(&self, host: &str) -> TResult<String> {
        let v = self.get(host, "user", "getViewer")?;
        trimmed(&v["login"])
            .ok_or_else(|| invalid("getViewer", "Forgejo did not name the signed-in account."))
    }

    fn list(&self, q: &ListQuery) -> TResult<Page> {
        let page: usize = q
            .cursor
            .as_deref()
            .and_then(|c| c.parse().ok())
            .unwrap_or(1);
        let mut path = format!(
            "{}/issues?type=issues&state={}&sort={}",
            repo_path(&q.scope),
            match q.state {
                ListState::All => "all",
                ListState::Open => "open",
                ListState::Closed => "closed",
            },
            match q.sort {
                Sort::Created => "latest",
                Sort::Updated => "recentupdate",
            }
        );
        if !q.labels.is_empty() {
            path.push_str(&format!(
                "&labels={}",
                q.labels
                    .iter()
                    .map(|l| enc(l))
                    .collect::<Vec<_>>()
                    .join(",")
            ));
        }
        if let Some(text) = q.query.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            path.push_str(&format!("&q={}", enc(text)));
        }
        let viewer = enc(&q.whose.viewer);
        match q.whose.involvement {
            Involvement::Assigned => path.push_str(&format!("&assigned_by={viewer}")),
            Involvement::Authored => path.push_str(&format!("&created_by={viewer}")),
            Involvement::Mentioned => path.push_str(&format!("&mentioned_by={viewer}")),
            Involvement::All => {}
        }
        if let Some(a) = &q.assignee {
            path.push_str(&format!("&assigned_by={}", enc(a)));
        }
        // `assigned_by` names one person, so "assigned to me" is kept here beside a named assignee.
        let also = (q.whose.involvement == Involvement::Assigned && q.assignee.is_some())
            .then(|| q.whose.viewer.to_lowercase());
        let (rows, more) = self.page(&q.host, &path, page, false, "listIssues")?;
        let items = rows
            .iter()
            .filter(|i| !i["pull_request"].is_object())
            .filter_map(|i| summary(&q.host, &q.scope, i))
            // Forgejo documents `labels` as matching any of them; every one is what was asked.
            .filter(|s| {
                q.labels
                    .iter()
                    .all(|l| s.labels.iter().any(|c| &c.name == l))
                    && also
                        .as_ref()
                        .is_none_or(|me| s.assignees.iter().any(|a| a.login.to_lowercase() == *me))
            })
            .collect();
        Ok(Page {
            items,
            next_cursor: more.then(|| (page + 1).to_string()),
        })
    }

    fn issue(&self, t: &Target) -> TResult<Detail> {
        let path = issue_path(t, "getIssue")?;
        let raw = self.get(&t.host, &path, "getIssue")?;
        // The issues API answers for a pull request's number too; that is not an issue here.
        if raw["pull_request"].is_object() {
            return Err(not_found("getIssue"));
        }
        let s = summary(&t.host, &t.scope, &raw).ok_or_else(|| not_found("getIssue"))?;
        let repo = self
            .get(&t.host, &repo_path(&t.scope), "getIssue")
            .unwrap_or(Value::Null);
        let viewer = self.viewer(&t.host).ok();
        let me = viewer.clone().unwrap_or_default();
        let timeline = self.every(&t.host, &format!("{path}/timeline"), "getIssue")?;
        let issue_reactions = self
            .get(&t.host, &format!("{path}/reactions"), "getIssue")
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let page = self.comments_page(t, None, &me, "getIssue")?;
        // What the account may do: push access on the repository; the author may edit and close
        // their own; an archived repository takes everything away, and a locked issue takes
        // commenting from anyone without push.
        let active = repo["archived"].as_bool() != Some(true);
        let can_write = repo["permissions"]["push"].as_bool().unwrap_or(false);
        let is_author = s
            .author
            .as_ref()
            .is_some_and(|a| a.login.eq_ignore_ascii_case(&me));
        let can_edit = can_write || is_author;
        let permissions = ViewerPermissions {
            set_state: active && can_edit,
            comment: active && (raw["is_locked"].as_bool() != Some(true) || can_write),
            edit: active && can_edit,
            labels: active && can_write,
            assignees: active && can_write,
        };
        Ok(Detail {
            linked_pull_requests: self.linked(t, &timeline),
            events: timeline.iter().filter_map(event).collect(),
            summary: s,
            viewer,
            viewer_permissions: permissions,
            states: vec![State::open("Open"), State::closed("Closed", None)],
            body: raw["body"].as_str().unwrap_or_default().to_owned(),
            reactions: Some(reactions_of(&issue_reactions, &me)),
            comments: page.comments,
            comments_cursor: page.next_cursor,
            ..Detail::default()
        })
    }

    fn comments(&self, t: &Target, cursor: &str) -> TResult<CommentsPage> {
        let before = cursor
            .split_once('.')
            .and_then(|(at, id)| Some((at.parse().ok()?, id.parse().ok()?)))
            .ok_or_else(|| invalid("getComments", "The cursor was not one Forgejo handed out."))?;
        let viewer = self.viewer(&t.host).unwrap_or_default();
        self.comments_page(t, Some(before), &viewer, "getComments")
    }

    fn create(&self, c: &Create) -> TResult<Created> {
        let labels = self.label_ids(&c.host, &c.scope, &c.labels, "create")?;
        let v = self.send(
            &c.host,
            "POST",
            &format!("{}/issues", repo_path(&c.scope)),
            Some(&json!({
                "title": c.title, "body": c.body, "labels": labels, "assignees": c.assignees,
            })),
            "create",
        )?;
        let n = v["number"]
            .as_u64()
            .ok_or_else(|| invalid("create", "Forgejo returned no issue."))?;
        Ok(Created {
            key: n.to_string(),
            display_key: format!("#{n}"),
            url: v["html_url"].as_str().unwrap_or_default().to_owned(),
        })
    }

    fn comment(&self, t: &Target, body: &str, _audience: Option<&str>) -> TResult<()> {
        let path = issue_path(t, "comment")?;
        self.send(
            &t.host,
            "POST",
            &format!("{path}/comments"),
            Some(&json!({ "body": body })),
            "comment",
        )
        .map(drop)
    }

    fn update(&self, t: &Target, u: &Update) -> TResult<()> {
        let path = issue_path(t, "update")?;
        // Resolved before anything is written, so an unknown label changes nothing.
        let labels = u
            .labels
            .as_ref()
            .map(|l| self.label_ids(&t.host, &t.scope, l, "update"))
            .transpose()?;
        let mut body = json!({});
        if let Some(title) = &u.title {
            body["title"] = json!(title);
        }
        if let Some(text) = &u.body {
            body["body"] = json!(text);
        }
        if let Some(a) = &u.assignees {
            body["assignees"] = json!(a);
        }
        if body.as_object().is_some_and(|o| !o.is_empty()) {
            self.send(&t.host, "PATCH", &path, Some(&body), "update")?;
        }
        if let Some(ids) = labels {
            self.send(
                &t.host,
                "PUT",
                &format!("{path}/labels"),
                Some(&json!({ "labels": ids })),
                "update",
            )?;
        }
        Ok(())
    }

    fn set_state(&self, t: &Target, state: &str) -> TResult<()> {
        let path = issue_path(t, "setState")?;
        let wanted = match state.trim().to_lowercase().as_str() {
            "closed" | "close" => "closed",
            "open" | "reopen" => "open",
            _ => {
                return Err(invalid(
                    "setState",
                    &format!("A Forgejo issue has no \"{state}\" state."),
                ));
            }
        };
        self.send(
            &t.host,
            "PATCH",
            &path,
            Some(&json!({ "state": wanted })),
            "setState",
        )
        .map(drop)
    }

    fn set_reaction(
        &self,
        t: &Target,
        subject: Option<&str>,
        content: &str,
        reacted: bool,
    ) -> TResult<()> {
        let path = issue_path(t, "setReaction")?;
        if !REACTIONS.contains(&content) {
            return Err(invalid(
                "setReaction",
                "This reaction is not available on Forgejo.",
            ));
        }
        let target = match subject {
            None => format!("{path}/reactions"),
            Some(id) if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) && id != "0" => {
                format!("{}/issues/comments/{id}/reactions", repo_path(&t.scope))
            }
            Some(_) => {
                return Err(invalid(
                    "setReaction",
                    "The comment id names no Forgejo comment.",
                ));
            }
        };
        self.send(
            &t.host,
            if reacted { "POST" } else { "DELETE" },
            &target,
            Some(&json!({ "content": content })),
            "setReaction",
        )
        .map(drop)
    }

    fn candidates(&self, host: &str, scope: &str, _query: Option<&str>) -> TResult<Candidates> {
        let repo = self.page(
            host,
            &format!("{}/labels", repo_path(scope)),
            1,
            false,
            "listCandidates",
        )?;
        let org = scope
            .rsplit('/')
            .nth(1)
            .and_then(|owner| {
                // A personal owner answers 404 and a token without the organization scope 403.
                self.page(
                    host,
                    &format!("orgs/{}/labels", enc(owner)),
                    1,
                    false,
                    "listCandidates",
                )
                .ok()
            })
            .unwrap_or_default();
        let users = self.get(
            host,
            &format!("{}/assignees", repo_path(scope)),
            "listCandidates",
        )?;
        let mut seen: Vec<String> = vec![];
        let labels = repo
            .0
            .iter()
            .chain(org.0.iter())
            .filter_map(|l| {
                let name = trimmed(&l["name"])?;
                if seen.contains(&name) {
                    return None;
                }
                seen.push(name.clone());
                Some(LabelCandidate {
                    name,
                    color: trimmed(&l["color"]),
                    description: trimmed(&l["description"]),
                })
            })
            .collect();
        Ok(Candidates {
            labels,
            assignees: users
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(actor)
                .map(|a| AssigneeCandidate {
                    id: a.login.clone(),
                    actor: a,
                })
                .collect(),
            assignee_search: false,
            truncated: repo.1 || org.1,
        })
    }
}

/// `(host, owner/name, number)` of a Forgejo-shaped issue link (`/owner/name/issues/N`, the
/// server possibly mounted below a path). The shape is shared with GitHub's, so the caller
/// decides whether the host is a Forgejo one.
pub fn parse_issue_url(link: &str) -> Option<(String, String, String)> {
    let url = url::Url::parse(link.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let host = match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host,
    };
    let segs: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let at = segs.iter().rposition(|s| *s == "issues")?;
    let key = segs.get(at + 1)?;
    if at < 2 || !key.bytes().all(|b| b.is_ascii_digit()) || key.is_empty() || *key == "0" {
        return None;
    }
    // Only the last two segments before `issues` name the repository; anything above is a mount.
    let scope = segs[at - 2..at].join("/");
    Some((host, scope, (*key).to_owned()))
}

impl ForgejoTracker {
    /// Pull requests the timeline shows citing this issue, each read once for its state.
    fn linked(&self, t: &Target, timeline: &[Value]) -> Vec<LinkedPullRequest> {
        let mut cited: Vec<(String, u64)> = vec![];
        for e in timeline {
            if e["type"].as_str() != Some("pull_ref") || !e["ref_issue"]["pull_request"].is_object()
            {
                continue;
            }
            let Some(n) = e["ref_issue"]["number"].as_u64() else {
                continue;
            };
            // The scope may carry the server's mount path in front of the same repository.
            let repository = match e["ref_issue"]["repository"]["full_name"].as_str() {
                Some(named) if !t.scope.ends_with(&format!("/{named}")) => named.to_owned(),
                _ => t.scope.clone(),
            };
            if !cited.contains(&(repository.clone(), n)) {
                cited.push((repository, n));
            }
        }
        cited
            .into_iter()
            .filter_map(|(repository, n)| {
                let pull = self
                    .get(
                        &t.host,
                        &format!("{}/pulls/{n}", repo_path(&repository)),
                        "getIssue",
                    )
                    .ok()?;
                Some(LinkedPullRequest {
                    repository,
                    number: pull["number"].as_u64()?,
                    title: pull["title"].as_str().unwrap_or_default().to_owned(),
                    url: pull["html_url"].as_str().unwrap_or_default().to_owned(),
                    state: if pull["merged"].as_bool() == Some(true) {
                        "merged"
                    } else if pull["state"].as_str() == Some("closed") {
                        "closed"
                    } else {
                        "open"
                    }
                    .to_owned(),
                    is_draft: pull["draft"].as_bool() == Some(true),
                    // Forgejo's timeline cites the pull request without saying whether it
                    // closes the issue.
                    closes_issue: false,
                })
            })
            .collect()
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn timeline_rows_become_events() {
        let e = |v: Value| event(&v);
        assert_eq!(
            e(json!({ "id": 1, "type": "close", "created_at": "t", "user": { "login": "a" } }))
                .unwrap()
                .kind,
            "closed"
        );
        let labeled = e(json!({ "id": 2, "type": "label", "body": "1", "label": { "name": "bug" }, "created_at": "t" })).unwrap();
        assert_eq!(
            (labeled.kind.as_str(), labeled.detail.as_deref()),
            ("labeled", Some("bug"))
        );
        let unlabeled = e(json!({ "id": 3, "type": "label", "body": "", "label": { "name": "bug" }, "created_at": "t" })).unwrap();
        assert_eq!(unlabeled.kind, "unlabeled");
        let un = e(json!({ "id": 4, "type": "assignees", "removed_assignee": true, "assignee": { "login": "b" }, "created_at": "t" })).unwrap();
        assert_eq!(
            (un.kind.as_str(), un.detail.as_deref()),
            ("unassigned", Some("b"))
        );
        let r = e(json!({ "id": 5, "type": "pull_ref", "created_at": "t",
            "ref_issue": { "number": 9, "pull_request": {}, "html_url": "u", "repository": { "full_name": "o/r" } } })).unwrap();
        assert_eq!(r.reference.unwrap().kind, "pull-request");
        assert!(e(json!({ "id": 6, "type": "comment", "created_at": "t" })).is_none());
    }

    #[test]
    fn issue_links_name_host_repository_and_number() {
        assert_eq!(
            parse_issue_url("https://codeberg.org/o/r/issues/12#c1").unwrap(),
            ("codeberg.org".to_owned(), "o/r".to_owned(), "12".to_owned())
        );
        assert_eq!(
            parse_issue_url("http://git.example:3000/mount/o/r/issues/3").unwrap(),
            (
                "git.example:3000".to_owned(),
                "o/r".to_owned(),
                "3".to_owned()
            )
        );
        assert!(parse_issue_url("https://codeberg.org/o/r/pulls/3").is_none());
        assert!(parse_issue_url("https://codeberg.org/r/issues/3").is_none());
    }

    #[test]
    fn an_issue_reads_two_states_and_counts_comments() {
        let s = summary("codeberg.org", "o/r", &json!({
            "number": 3, "title": "T", "html_url": "u", "state": "closed", "comments": 4,
            "created_at": "c", "updated_at": "u", "closed_at": "x", "labels": [{ "name": "bug", "color": "ff0000" }],
            "assignees": [{ "login": "a" }], "user": { "login": "me" } })).unwrap();
        assert_eq!(s.display_key, "#3");
        assert_eq!(s.state, State::closed("Closed", None));
        assert_eq!(s.comment_count, 4);
        assert_eq!(s.labels[0].name, "bug");
    }
}
