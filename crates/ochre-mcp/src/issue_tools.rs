//! T3's issue tools (`apps/server/src/mcp/toolkits/issues`): names, descriptions, limits and
//! schemas are T3's with Ochre's snake_case argument names. An issue is named by its `url`, or
//! by its `key` within a project's tracker (the thread's project by default, or `project_id`
//! from outside a thread). They work from a thread (the default) or from an outside client
//! that names a `project_id` (and a `thread_id` to link).

use ochre_core::{IssueLink, ProjectId, ThreadId, issue_identity};
use ochre_engine::Ochre;
use ochre_engine::issues::service::{CreateInput, IssueError, ListInput, Ref, Resolved, ScopeRef};
use ochre_engine::issues::{Detail, ListState};
use serde_json::{Value, json};

use crate::tools::ToolError;

pub const NAMES: [&str; 8] = [
    "list_issues",
    "read_issue",
    "create_issue",
    "comment_on_issue",
    "set_issue_state",
    "link_issue",
    "unlink_issue",
    "list_thread_issues",
];

#[allow(clippy::too_many_arguments)]
fn def(
    name: &str,
    title: &str,
    description: &str,
    read_only: bool,
    destructive: bool,
    idempotent: bool,
    open_world: bool,
    properties: Value,
    required: &[&str],
) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
        "annotations": {
            "title": title,
            "readOnlyHint": read_only,
            "destructiveHint": destructive,
            "idempotentHint": idempotent,
            "openWorldHint": open_world,
        },
    })
}

fn with(mut base: Value, extra: Value) -> Value {
    if let (Some(b), Some(e)) = (base.as_object_mut(), extra.as_object()) {
        b.extend(e.clone());
    }
    base
}

/// T3's `IssueTargetInput`.
fn target_properties() -> Value {
    json!({
        "url": { "type": "string", "minLength": 1, "description": "The issue's web URL. Preferred when you have it." },
        "key": { "type": "string", "minLength": 1, "description": "The issue's key in the project's tracker, such as its number." },
        "project_id": { "type": "string", "description": "Project whose tracker holds key. Default: this thread's project." },
    })
}

fn thread_property() -> Value {
    json!({ "thread_id": { "type": "string", "description": "Thread to act on. Omit for this thread." } })
}

pub fn definitions() -> Vec<Value> {
    vec![
        def(
            "list_issues",
            "List issues",
            "List issues in a project's tracker, newest updated first. Pass the returned nextCursors as cursors for the next page.",
            true,
            false,
            true,
            true,
            json!({
                "project_id": { "type": "string", "description": "Default: this thread's project." },
                "state": { "type": "string", "enum": ["all", "open", "closed"], "description": "Default: open." },
                "query": { "type": "string", "minLength": 1, "maxLength": 200, "description": "Free text the tracker matches itself." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
                "cursors": { "type": "object", "additionalProperties": { "type": "string" } },
            }),
            &[],
        ),
        def(
            "read_issue",
            "Read issue",
            "Read an issue: body, state, labels, assignees, recent comments and linked pull requests. Pass its url, or its key.",
            true,
            false,
            true,
            true,
            target_properties(),
            &[],
        ),
        def(
            "create_issue",
            "Create issue",
            "File an issue in a project's tracker.",
            false,
            false,
            false,
            true,
            json!({
                "project_id": { "type": "string", "description": "Default: this thread's project." },
                "scope": { "type": "string", "minLength": 1, "description": "A bound team or repository, such as OPS. Default: the project's first." },
                "title": { "type": "string", "minLength": 1, "maxLength": 1024 },
                "body": { "type": "string", "maxLength": 65536 },
                "labels": { "type": "array", "items": { "type": "string", "minLength": 1 }, "maxItems": 50 },
                "assignees": { "type": "array", "items": { "type": "string", "minLength": 1 }, "maxItems": 25 },
            }),
            &["title"],
        ),
        def(
            "comment_on_issue",
            "Comment on issue",
            "Post a comment on an issue. On a Jira Service Management issue it is an internal note the customer never sees unless audience is public. Never resend a refused internal note as public.",
            false,
            false,
            false,
            true,
            with(
                target_properties(),
                json!({
                    "body": { "type": "string", "minLength": 1, "maxLength": 65536 },
                    "audience": { "type": "string", "enum": ["internal", "public"], "description": "Default: internal. public replies to the customer; set it only when the user asked to reply to them." },
                }),
            ),
            &["body"],
        ),
        def(
            "set_issue_state",
            "Set issue state",
            "Move an issue to one of its states. read_issue lists them under states.",
            false,
            false,
            true,
            true,
            with(
                target_properties(),
                json!({ "state": { "type": "string", "minLength": 1, "description": "A state name from read_issue's states." } }),
            ),
            &["state"],
        ),
        def(
            "link_issue",
            "Link issue to thread",
            "Link an issue to a thread so Ochre shows it beside the thread. Link every issue you work on or file.",
            false,
            false,
            true,
            false,
            with(target_properties(), thread_property()),
            &[],
        ),
        def(
            "unlink_issue",
            "Unlink issue from thread",
            "Remove an issue link from a thread. The issue itself is not changed.",
            false,
            true,
            true,
            false,
            with(target_properties(), thread_property()),
            &[],
        ),
        def(
            "list_thread_issues",
            "List thread issues",
            "List the issues linked to a thread.",
            true,
            false,
            true,
            false,
            thread_property(),
            &[],
        ),
    ]
}

fn text(args: &Value, key: &str) -> Result<Option<String>, ToolError> {
    match args.get(key).filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s.trim().to_owned())),
        Some(Value::String(_)) => Err(ToolError(format!("`{key}` cannot be empty."))),
        Some(_) => Err(ToolError(format!("`{key}` must be a string."))),
    }
}

fn raw(args: &Value, key: &str) -> Result<Option<String>, ToolError> {
    match args.get(key).filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(ToolError(format!("`{key}` must be a string."))),
    }
}

fn names(args: &Value, key: &str, max: usize) -> Result<Vec<String>, ToolError> {
    let Some(v) = args.get(key).filter(|v| !v.is_null()) else {
        return Ok(vec![]);
    };
    let list = v
        .as_array()
        .ok_or_else(|| ToolError(format!("`{key}` must be a list of names.")))?;
    if list.len() > max {
        return Err(ToolError(format!("`{key}` takes at most {max} names.")));
    }
    list.iter()
        .map(|n| {
            n.as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| ToolError(format!("`{key}` holds names, not empty text.")))
        })
        .collect()
}

fn project_of_thread(ochre: &Ochre, thread: &ThreadId) -> Option<ProjectId> {
    ochre.read(|s| s.threads.get(thread).map(|t| t.project_id.clone()))
}

/// The project a tool works through: the one named, else the one of the thread it names.
fn project_arg(ochre: &Ochre, args: &Value) -> Result<ProjectId, ToolError> {
    if let Some(p) = args["project_id"].as_str() {
        return Ok(ProjectId::from(p));
    }
    args["thread_id"]
        .as_str()
        .and_then(|t| project_of_thread(ochre, &ThreadId::from(t)))
        .ok_or_else(|| {
            ToolError(
                "Pass project_id: this MCP client is not running inside an Ochre thread.".into(),
            )
        })
}

/// A resolved reference and the URL the caller named it by, if any.
struct Target {
    resolved: Resolved,
    url: Option<String>,
}

impl Target {
    fn as_ref(&self) -> Ref {
        Ref {
            project_id: self.resolved.project_id.clone(),
            tracker: self.resolved.tracker.clone(),
            host: Some(self.resolved.host.clone()),
            scope: self.resolved.scope.clone(),
            key: self.resolved.key.clone(),
        }
    }

    /// Without a URL when the issue was named by key and never read: an empty one is not
    /// reusable.
    fn identity(&self) -> Value {
        let mut v = json!({
            "project_id": self.resolved.project_id,
            "tracker": self.resolved.tracker,
            "host": self.resolved.host,
            "scope": self.resolved.scope,
            "key": self.resolved.key,
        });
        if let Some(u) = &self.url {
            v["url"] = json!(u);
        }
        v
    }
}

/// Turns whichever shape the agent passed into one reference. A URL resolves through whichever
/// project here is a checkout of its repository; a key is completed with the named project's
/// binding, or the caller's thread's project.
async fn resolve_target(
    ochre: &Ochre,
    args: &Value,
    project: Option<ProjectId>,
) -> Result<Target, ToolError> {
    if let Some(url) = text(args, "url")? {
        let preferred = match project {
            Some(p) => Some(p),
            None => args["project_id"].as_str().map(ProjectId::from),
        };
        let resolved = ochre
            .issue_resolve_url(url.clone(), preferred)
            .await
            .map_err(issue_err)?;
        return Ok(Target {
            resolved,
            url: Some(url),
        });
    }
    let Some(key) = text(args, "key")? else {
        return Err(ToolError(
            "Pass either url, or key (with project_id when not running inside an Ochre thread)."
                .into(),
        ));
    };
    let project = match project {
        Some(p) => p,
        None => project_arg(ochre, args)?,
    };
    let scope = ochre
        .issue_project_scope(project, Some(key.clone()), None)
        .await
        .map_err(project_err(args))?;
    Ok(Target {
        resolved: Resolved {
            project_id: scope.project_id,
            tracker: scope.tracker,
            host: scope.host,
            scope: scope.scope,
            // Every tracker's keys are numbers or ignore case like ENG-7, and links store them
            // in one spelling.
            key: key.trim().to_uppercase(),
            writable: true,
            issue: None,
        },
        url: None,
    })
}

fn issue_err(e: IssueError) -> ToolError {
    ToolError(e.to_string())
}

/// An unavailable tracker in a key-only reference reads as an unknown project (T3's
/// `IssueProjectNotFoundError`).
fn project_err(args: &Value) -> impl Fn(IssueError) -> ToolError + '_ {
    move |e| match e {
        IssueError::Unavailable { .. } => ToolError(format!(
            "Project {} was not found or has no issue tracker.",
            args["project_id"].as_str().unwrap_or_default()
        )),
        other => issue_err(other),
    }
}

fn logins(list: &[ochre_engine::issues::Actor]) -> Vec<&str> {
    list.iter().map(|a| a.login.as_str()).collect()
}

fn read_json(t: &Target, d: &Detail) -> Value {
    let mut v = t.identity();
    v["url"] = json!(t.url.clone().unwrap_or_else(|| d.summary.url.clone()));
    let s = &d.summary;
    v["display_key"] = json!(s.display_key);
    v["title"] = json!(s.title);
    v["state"] = json!(s.state);
    v["writable"] = json!(d.writable);
    v["capabilities"] = json!(d.capabilities);
    v["states"] = json!(d.states);
    v["author"] = json!(s.author.as_ref().map(|a| &a.login));
    v["assignees"] = json!(logins(&s.assignees));
    v["labels"] = json!(s.labels.iter().map(|l| &l.name).collect::<Vec<_>>());
    v["created_at"] = json!(s.created_at);
    v["updated_at"] = json!(s.updated_at);
    v["closed_at"] = json!(s.closed_at);
    v["body"] = json!(d.body);
    v["comments"] = json!(
        d.comments
            .iter()
            .map(|c| {
                let mut o = json!({
                    "id": c.id,
                    "author": c.author.as_ref().map(|a| &a.login),
                    "body": c.body,
                    "created_at": c.created_at,
                });
                if c.internal {
                    o["internal"] = json!(true);
                }
                o
            })
            .collect::<Vec<_>>()
    );
    v["comments_truncated"] = json!(d.comments_cursor.is_some());
    v["linked_pull_requests"] = json!(
        d.linked_pull_requests
            .iter()
            .map(|p| json!({
                "url": p.url, "title": p.title, "state": p.state, "closes_issue": p.closes_issue,
            }))
            .collect::<Vec<_>>()
    );
    v
}

fn thread_arg(args: &Value) -> Result<ThreadId, ToolError> {
    args["thread_id"]
        .as_str()
        .map(ThreadId::from)
        .ok_or_else(|| {
            ToolError(
                "Pass thread_id: this MCP client is not running inside an Ochre thread.".into(),
            )
        })
}

fn require_thread(ochre: &Ochre, id: &ThreadId) -> Result<ochre_core::Thread, ToolError> {
    ochre
        .read(|s| s.threads.get(id).cloned())
        .ok_or_else(|| ToolError(format!("Thread {id} was not found.")))
}

pub async fn call(ochre: &Ochre, name: &str, args: &Value) -> Result<Value, ToolError> {
    Ok(match name {
        "list_issues" => {
            let project = project_arg(ochre, args)?;
            // The project must have a tracker, as T3's `requireProjectScope` checks.
            ochre
                .issue_project_scope(project.clone(), None, None)
                .await
                .map_err(project_err(args))?;
            let state = match text(args, "state")? {
                None => ListState::Open,
                Some(s) => ListState::parse(&s).ok_or_else(|| {
                    ToolError(format!("`state` is one of all, open, closed, not {s}."))
                })?,
            };
            let query = text(args, "query")?;
            if query.as_ref().is_some_and(|q| q.chars().count() > 200) {
                return Err(ToolError("`query` is at most 200 characters.".into()));
            }
            let limit =
                match args.get("limit").filter(|v| !v.is_null()) {
                    None => None,
                    Some(v) => Some(v.as_u64().filter(|n| (1..=100).contains(n)).ok_or_else(
                        || ToolError("`limit` must be an integer from 1 to 100.".into()),
                    )?),
                };
            let cursors = match args.get("cursors").filter(|v| !v.is_null()) {
                None => None,
                Some(v) => Some(
                    v.as_object()
                        .ok_or_else(|| ToolError("`cursors` must be an object.".into()))?
                        .iter()
                        .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_owned())))
                        .collect(),
                ),
            };
            let result = ochre
                .issues_list(ListInput {
                    state,
                    project_id: Some(project),
                    limit,
                    cursors,
                    query,
                    ..ListInput::default()
                })
                .await;
            json!({
                "issues": result.entries.iter().map(|e| {
                    let s = &e.summary;
                    json!({
                        "project_id": e.project_id, "tracker": s.tracker, "host": s.host,
                        "scope": s.scope, "key": s.key, "url": s.url, "display_key": s.display_key,
                        "title": s.title, "state": s.state,
                        "author": s.author.as_ref().map(|a| &a.login),
                        "assignees": logins(&s.assignees),
                        "labels": s.labels.iter().map(|l| &l.name).collect::<Vec<_>>(),
                        "updated_at": s.updated_at, "comment_count": s.comment_count,
                    })
                }).collect::<Vec<_>>(),
                "next_cursors": result.next_cursors,
                "errors": result.errors.iter().map(|e| json!({
                    "project_id": e.project_id, "message": e.message,
                })).collect::<Vec<_>>(),
            })
        }
        "read_issue" => {
            let target = resolve_target(ochre, args, None).await?;
            let detail = match &target.resolved.issue {
                Some(d) => (**d).clone(),
                None => ochre
                    .issue_detail(target.as_ref())
                    .await
                    .map_err(issue_err)?,
            };
            read_json(&target, &detail)
        }
        "create_issue" => {
            let project = project_arg(ochre, args)?;
            let scope = ochre
                .issue_project_scope(project, None, text(args, "scope")?)
                .await
                .map_err(project_err(args))?;
            let title =
                text(args, "title")?.ok_or_else(|| ToolError("missing argument `title`".into()))?;
            if title.chars().count() > 1024 {
                return Err(ToolError("`title` is at most 1024 characters.".into()));
            }
            let body = raw(args, "body")?.unwrap_or_default();
            if body.chars().count() > 65_536 {
                return Err(ToolError("`body` is at most 65536 characters.".into()));
            }
            let created = ochre
                .issue_create(CreateInput {
                    scope: ScopeRef {
                        project_id: scope.project_id.clone(),
                        tracker: scope.tracker.clone(),
                        host: Some(scope.host.clone()),
                        scope: scope.scope.clone(),
                    },
                    title,
                    body,
                    labels: names(args, "labels", 50)?,
                    assignees: names(args, "assignees", 25)?,
                })
                .await
                .map_err(issue_err)?;
            json!({
                "project_id": scope.project_id, "tracker": scope.tracker, "host": scope.host,
                "scope": scope.scope, "key": created.key, "url": created.url,
                "display_key": created.display_key,
            })
        }
        "comment_on_issue" => {
            let body =
                raw(args, "body")?.ok_or_else(|| ToolError("missing argument `body`".into()))?;
            if body.is_empty() || body.chars().count() > 65_536 {
                return Err(ToolError("`body` takes 1 to 65536 characters.".into()));
            }
            let audience = text(args, "audience")?;
            if audience
                .as_deref()
                .is_some_and(|a| a != "internal" && a != "public")
            {
                return Err(ToolError("`audience` is one of internal, public.".into()));
            }
            let target = resolve_target(ochre, args, None).await?;
            ochre
                .issue_comment(target.as_ref(), body, audience)
                .await
                .map_err(issue_err)?;
            target.identity()
        }
        "set_issue_state" => {
            let state =
                text(args, "state")?.ok_or_else(|| ToolError("missing argument `state`".into()))?;
            let target = resolve_target(ochre, args, None).await?;
            ochre
                .issue_set_state(target.as_ref(), state)
                .await
                .map_err(issue_err)?;
            target.identity()
        }
        "link_issue" => {
            let thread = require_thread(ochre, &thread_arg(args)?)?;
            let project = match args["project_id"].as_str() {
                Some(_) => project_arg(ochre, args)?,
                None => thread.project_id.clone(),
            };
            let target = resolve_target(ochre, args, Some(project.clone())).await?;
            // A project that only lent its tracker to read the issue does not own the link: the
            // asked-for project's issues would never show it.
            if !target.resolved.writable && target.resolved.project_id != project {
                return Err(ToolError(format!(
                    "Project {project} has no {} issue tracker for {}.",
                    target.resolved.host, target.resolved.scope
                )));
            }
            // Reading the issue proves it exists and names it for the thread's row.
            let (display_key, title, issue_url) = match &target.resolved.issue {
                Some(d) => (
                    d.summary.display_key.clone(),
                    d.summary.title.clone(),
                    d.summary.url.clone(),
                ),
                None => {
                    let info = ochre
                        .issue_link_metadata(target.as_ref())
                        .await
                        .map_err(issue_err)?;
                    (info.display_key, info.title, info.url)
                }
            };
            let url = target.url.clone().unwrap_or(issue_url);
            let already = ochre
                .link_thread_issue(
                    &thread.id,
                    IssueLink {
                        tracker: target.resolved.tracker.clone(),
                        host: target.resolved.host.clone(),
                        scope: target.resolved.scope.clone(),
                        key: target.resolved.key.clone(),
                        project_id: target.resolved.project_id.clone(),
                        url: url.clone(),
                        source: "agent".into(),
                        linked_at: 0,
                        display_key,
                        title,
                    },
                )
                .await
                .map_err(|_| ToolError("Could not change the issue link.".into()))?;
            let mut v = target.identity();
            v["url"] = json!(url);
            v["already_linked"] = json!(already);
            v
        }
        "unlink_issue" => {
            let thread = require_thread(ochre, &thread_arg(args)?)?;
            let target = resolve_target(ochre, args, Some(thread.project_id.clone())).await?;
            let identity = issue_identity(
                &target.resolved.tracker,
                &target.resolved.host,
                &target.resolved.scope,
                &target.resolved.key,
            );
            let existing = thread.issues.iter().find(|l| l.identity() == identity);
            let Some(existing) = existing else {
                let mut v = target.identity();
                v["was_linked"] = json!(false);
                return Ok(v);
            };
            let was = ochre
                .unlink_thread_issue(&thread.id, &identity)
                .await
                .map_err(|_| ToolError("Could not change the issue link.".into()))?;
            let mut v = target.identity();
            v["url"] = json!(existing.url);
            v["was_linked"] = json!(was);
            v
        }
        "list_thread_issues" => {
            let thread = require_thread(ochre, &thread_arg(args)?)?;
            json!({ "issues": thread.issues.iter().map(|l| json!({
                "project_id": l.project_id, "tracker": l.tracker, "host": l.host,
                "scope": l.scope, "key": l.key, "url": l.url, "source": l.source,
                "display_key": l.display_key, "title": l.title,
            })).collect::<Vec<_>>() })
        }
        other => return Err(ToolError(format!("unknown tool {other}"))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_is_defined_once_and_only_reads_are_read_only() {
        let defs = definitions();
        assert_eq!(defs.len(), NAMES.len());
        for (d, n) in defs.iter().zip(NAMES) {
            assert_eq!(d["name"], n);
            let read = ["list_issues", "read_issue", "list_thread_issues"].contains(&n);
            assert_eq!(d["annotations"]["readOnlyHint"], read, "{n}");
        }
        let unlink = defs
            .iter()
            .find(|d| d["name"] == "unlink_issue")
            .expect("defined");
        assert_eq!(unlink["annotations"]["destructiveHint"], true);
        let comment = defs
            .iter()
            .find(|d| d["name"] == "comment_on_issue")
            .expect("defined");
        assert_eq!(comment["inputSchema"]["required"], json!(["body"]));
        assert_eq!(
            comment["inputSchema"]["properties"]["audience"]["enum"],
            json!(["internal", "public"])
        );
    }

    #[test]
    fn names_are_limited_like_the_schema() {
        assert!(names(&json!({ "labels": ["a", " "] }), "labels", 50).is_err());
        assert_eq!(
            names(&json!({}), "labels", 50).expect("none"),
            Vec::<String>::new()
        );
        assert!(names(&json!({ "assignees": ["a", "b"] }), "assignees", 1).is_err());
    }
}
