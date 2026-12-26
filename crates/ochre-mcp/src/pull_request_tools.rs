//! T3's pull request and CI tools (`apps/server/src/mcp/toolkits/pullRequests`): names, schemas
//! and descriptions are T3's with Ochre's snake_case argument names. A PR is named by `url`,
//! by `repository` with `number`, or is the PR of the thread's branch. They work from a thread
//! (the default) or from an outside client that names a `thread_id` or `project_id`, and a
//! thread whose project is not on GitHub does not see them (T3's `hiddenWithoutForge`).

use ochre_core::{ProjectId, ThreadId};
use ochre_engine::Ochre;
use ochre_engine::pr_watch::TargetInput;
use ochre_engine::pull_requests::{
    CreateArgs, ListArgs, MergeArgs, PrScope, READ_SECTIONS, ReadArgs, RespondArgs, ReviewArgs,
    ReviewLine, UpdateArgs,
};
use serde_json::{Value, json};

use crate::tools::ToolError;

pub const NAMES: [&str; 11] = [
    "pull_request_read",
    "pull_request_list",
    "pull_request_create",
    "pull_request_update",
    "pull_request_respond",
    "pull_request_review",
    "pull_request_merge",
    "ci_logs",
    "ci_rerun",
    "write_pull_request_guides",
    "read_pull_request_guide",
];

#[allow(clippy::too_many_arguments)]
fn def(
    name: &str,
    title: &str,
    description: &str,
    read_only: bool,
    destructive: bool,
    idempotent: bool,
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
            "openWorldHint": true,
        },
    })
}

/// Which thread or project the tool works for, outside a thread.
fn scope_properties() -> Value {
    json!({
        "thread_id": { "type": "string", "description": "Thread. Default: this thread." },
        "project_id": { "type": "string", "description": "Outside a thread: the project whose checkout and repository to use." },
    })
}

/// T3's `ThreadPullRequestInput`, with the URL form `link_pull_request` also takes.
fn target_properties() -> Value {
    let mut p = scope_properties();
    p["number"] =
        json!({ "type": "integer", "minimum": 1, "description": "Default: the branch's PR." });
    p["repository"] = json!({ "type": "string", "description": "owner/name. Default: this thread's repository." });
    p["url"] =
        json!({ "type": "string", "description": "A PR's URL, instead of repository and number." });
    p["host"] = json!({ "type": "string", "description": "Default: this project's host." });
    p
}

fn with(mut base: Value, extra: Value) -> Value {
    if let (Some(b), Some(e)) = (base.as_object_mut(), extra.as_object()) {
        b.extend(e.clone());
    }
    base
}

fn names(description: Option<&str>) -> Value {
    let mut v = json!({
        "type": "array",
        "items": { "type": "string", "minLength": 1 },
        "minItems": 1,
        "maxItems": 25,
    });
    if let Some(d) = description {
        v["description"] = json!(d);
    }
    v
}

pub fn definitions() -> Vec<Value> {
    vec![
        def(
            "pull_request_read",
            "Read pull request",
            "Read a PR's state and check counts. `include` adds detail.",
            true,
            false,
            true,
            with(
                target_properties(),
                json!({
                    "include": {
                        "type": "array",
                        "items": { "type": "string", "enum": READ_SECTIONS },
                        "description": "threads: unresolved review threads. artifacts: GitHub reports on the head commit.",
                    },
                    "include_resolved": { "type": "boolean" },
                    "cursor": { "type": "string", "minLength": 1 },
                    "artifact": {
                        "type": ["integer", "string"],
                        "description": "One artifact's body, by number or exact name. Follow artifacts.next_cursor.",
                    },
                }),
            ),
            &[],
        ),
        def(
            "pull_request_list",
            "List pull requests",
            "List PRs in this thread's repository, recently updated first.",
            true,
            false,
            true,
            with(
                scope_properties(),
                json!({
                    "state": { "type": "string", "enum": ["all", "open", "closed", "merged"], "description": "Default: open." },
                    "involvement": { "type": "string", "enum": ["all", "reviewing", "authored"] },
                    "query": { "type": "string", "minLength": 1, "maxLength": 200 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "cursor": { "type": "string", "minLength": 1 },
                }),
            ),
            &[],
        ),
        def(
            "pull_request_create",
            "Create pull request",
            "Push this thread's branch, then open its PR and link it, or return its open PR.",
            false,
            false,
            true,
            with(
                json!({ "thread_id": { "type": "string", "description": "Thread. Default: this thread." } }),
                json!({
                    "title": { "type": "string", "minLength": 1 },
                    "body": { "type": "string" },
                    "base": { "type": "string", "minLength": 1 },
                    "draft": { "type": "boolean" },
                    "private": { "type": "boolean", "description": "Visible to writers only; the branch never reaches origin. Fails on a host without private PRs." },
                    "labels": names(None),
                }),
            ),
            &["title", "body"],
        ),
        def(
            "pull_request_update",
            "Update pull request",
            "Edit a PR's title, body, labels, or reviewers, close or reopen it, or set ready (false: back to draft).",
            false,
            false,
            true,
            with(
                target_properties(),
                json!({
                    "title": { "type": "string", "minLength": 1 },
                    "body": { "type": "string" },
                    "ready": { "type": "boolean" },
                    "state": { "type": "string", "enum": ["open", "closed"] },
                    "add_labels": names(None),
                    "remove_labels": names(None),
                    "request_reviewers": names(Some("Logins, or org/team for a team.")),
                }),
            ),
            &[],
        ),
        def(
            "pull_request_respond",
            "Respond on pull request",
            "Reply to, resolve, or reopen a review thread. Without review_thread_id, comment on the PR.",
            false,
            false,
            false,
            with(
                target_properties(),
                json!({
                    "review_thread_id": { "type": "string", "minLength": 1 },
                    "body": { "type": "string", "minLength": 1 },
                    "resolved": { "type": "boolean" },
                }),
            ),
            &[],
        ),
        def(
            "pull_request_review",
            "Review pull request",
            "Submit a review: approve, request changes, or comment, with optional line comments. Approving needs expected_head_sha (head_sha in pull_request_read). Refuses if the head moved from it.",
            false,
            false,
            false,
            with(
                target_properties(),
                json!({
                    "verdict": { "type": "string", "enum": ["comment", "approve", "request-changes"] },
                    "expected_head_sha": { "type": "string", "minLength": 1 },
                    "body": { "type": "string" },
                    "comments": {
                        "type": "array",
                        "maxItems": 50,
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": { "type": "string", "minLength": 1 },
                                "line": { "type": "integer", "minimum": 1 },
                                "start_line": { "type": "integer", "minimum": 1 },
                                "side": { "type": "string", "enum": ["new", "old"], "description": "Default new. old: line numbers in the base, for removed lines." },
                                "body": { "type": "string", "minLength": 1 },
                            },
                            "required": ["path", "line", "body"],
                        },
                    },
                }),
            ),
            &["verdict"],
        ),
        def(
            "pull_request_merge",
            "Merge pull request",
            "Merge a PR. Refuses if the head moved from expected_head_sha (head_sha in pull_request_read).",
            false,
            true,
            false,
            with(
                target_properties(),
                json!({
                    "expected_head_sha": { "type": "string", "minLength": 1 },
                    "method": { "type": "string", "enum": ["merge", "squash", "rebase", "fast-forward"] },
                    "auto": { "type": "boolean", "description": "Merge when required checks pass, including later pushes." },
                    "stack": { "type": "boolean", "description": "Merge this PR and every open stack layer below it at once." },
                }),
            ),
            &["expected_head_sha"],
        ),
        def(
            "ci_logs",
            "Read CI logs",
            "Read the tail of a PR's failing check logs, or one named check's.",
            true,
            false,
            true,
            with(
                target_properties(),
                json!({
                    "check": { "type": "string", "minLength": 1 },
                    "tail_lines": { "type": "integer", "minimum": 1, "maximum": 2000, "description": "Default: 200." },
                }),
            ),
            &[],
        ),
        def(
            "ci_rerun",
            "Re-run CI",
            "Re-run a PR's failing checks, or one named check.",
            false,
            false,
            false,
            with(
                target_properties(),
                json!({ "check": { "type": "string", "minLength": 1 } }),
            ),
            &[],
        ),
        def(
            "write_pull_request_guides",
            "Write pull request guides",
            "Write review guides for up to 20 PRs (the tour in the PR Guide tab). Returns once runs start. Each run takes minutes in a temporary checkout. A run for the same head is joined. Read with `read_pull_request_guide`. Fails while guides are off.",
            false,
            false,
            false,
            with(
                scope_properties(),
                json!({
                    "pull_requests": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 20,
                        "items": { "type": "object", "properties": guide_target_properties() },
                    },
                }),
            ),
            &["pull_requests"],
        ),
        def(
            "read_pull_request_guide",
            "Read pull request guide",
            "Read a PR's stored review guide and run state. `guide` is null when none exists. Never starts a run.",
            true,
            false,
            true,
            with(scope_properties(), guide_target_properties()),
            &[],
        ),
    ]
}

fn guide_target_properties() -> Value {
    json!({
        "url": { "type": "string", "description": "A PR's URL, instead of repository and number." },
        "repository": { "type": "string", "description": "owner/name. Default: this thread's repository." },
        "number": { "type": "integer", "minimum": 1, "description": "Default: the branch's PR." },
        "host": { "type": "string", "description": "Default: this project's host." },
    })
}

fn text(args: &Value, key: &str) -> Result<Option<String>, ToolError> {
    match args.get(key).filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s.trim().to_owned())),
        Some(Value::String(_)) => Err(ToolError(format!("`{key}` cannot be empty."))),
        Some(_) => Err(ToolError(format!("`{key}` must be a string."))),
    }
}

/// A string argument whose text is kept as given (a body may be empty or padded).
fn raw(args: &Value, key: &str) -> Result<Option<String>, ToolError> {
    match args.get(key).filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(ToolError(format!("`{key}` must be a string."))),
    }
}

fn flag(args: &Value, key: &str) -> Result<Option<bool>, ToolError> {
    match args.get(key).filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(ToolError(format!("`{key}` must be true or false."))),
    }
}

fn int(args: &Value, key: &str, min: u64, max: u64) -> Result<Option<u64>, ToolError> {
    match args.get(key).filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => v
            .as_u64()
            .filter(|n| (min..=max).contains(n))
            .map(Some)
            .ok_or_else(|| ToolError(format!("`{key}` must be an integer from {min} to {max}."))),
    }
}

fn one_of(args: &Value, key: &str, allowed: &[&str]) -> Result<Option<String>, ToolError> {
    match text(args, key)? {
        Some(v) if !allowed.contains(&v.as_str()) => Err(ToolError(format!(
            "`{key}` is one of {}, not {v}.",
            allowed.join(", ")
        ))),
        other => Ok(other),
    }
}

fn name_list(args: &Value, key: &str) -> Result<Option<Vec<String>>, ToolError> {
    let Some(v) = args.get(key).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let list = v
        .as_array()
        .ok_or_else(|| ToolError(format!("`{key}` must be a list of names.")))?;
    if list.is_empty() || list.len() > 25 {
        return Err(ToolError(format!("`{key}` takes 1 to 25 names.")));
    }
    list.iter()
        .map(|n| {
            n.as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| ToolError(format!("`{key}` holds names, not empty text.")))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

async fn scope(ochre: &Ochre, args: &Value) -> Result<PrScope, ToolError> {
    let thread = args["thread_id"].as_str().map(ThreadId::from);
    let project = args["project_id"].as_str().map(ProjectId::from);
    let repository = args["repository"].as_str().map(str::to_owned);
    let url = args["url"].as_str().map(str::to_owned);
    let ochre = ochre.clone();
    let found = tokio::task::spawn_blocking(move || {
        ochre.pr_scope_of(
            thread.as_ref(),
            project.as_ref(),
            repository.as_deref(),
            url.as_deref(),
        )
    });
    Ok(found.await.map_err(|e| ToolError(e.to_string()))??)
}

fn target(args: &Value) -> Result<TargetInput, ToolError> {
    Ok(TargetInput {
        url: text(args, "url")?,
        repository: text(args, "repository")?,
        number: int(args, "number", 1, u64::MAX)?,
        host: text(args, "host")?,
    })
}

pub async fn call(ochre: &Ochre, name: &str, args: &Value) -> Result<Value, ToolError> {
    match name {
        "pull_request_create" => {
            let thread = args["thread_id"]
                .as_str()
                .map(ThreadId::from)
                .ok_or_else(|| {
                    ToolError(
                        "Pass thread_id: this MCP client is not running inside an Ochre thread."
                            .into(),
                    )
                })?;
            let create = CreateArgs {
                title: text(args, "title")?
                    .ok_or_else(|| ToolError("missing argument `title`".into()))?,
                body: raw(args, "body")?
                    .ok_or_else(|| ToolError("missing argument `body`".into()))?,
                base: text(args, "base")?,
                draft: flag(args, "draft")?.unwrap_or(false),
                private: flag(args, "private")?.unwrap_or(false),
                labels: name_list(args, "labels")?,
            };
            return Ok(ochre.pr_create(&thread, &create).await?);
        }
        "pull_request_list" => {
            let query = text(args, "query")?;
            if query.as_ref().is_some_and(|q| q.chars().count() > 200) {
                return Err(ToolError("`query` is at most 200 characters.".into()));
            }
            let list = ListArgs {
                state: one_of(args, "state", &["all", "open", "closed", "merged"])?,
                involvement: one_of(args, "involvement", &["all", "reviewing", "authored"])?,
                query,
                limit: int(args, "limit", 1, 100)?,
                cursor: text(args, "cursor")?,
            };
            return Ok(ochre.pr_list(&scope(ochre, args).await?, &list).await?);
        }
        _ => {}
    }
    let scope = scope(ochre, args).await?;
    let input = target(args)?;
    Ok(match name {
        "pull_request_read" => {
            let include = match args.get("include").filter(|v| !v.is_null()) {
                None => vec![],
                Some(v) => v
                    .as_array()
                    .ok_or_else(|| ToolError("`include` must be a list.".into()))?
                    .iter()
                    .map(|s| {
                        s.as_str()
                            .filter(|s| READ_SECTIONS.contains(s))
                            .map(str::to_owned)
                            .ok_or_else(|| {
                                ToolError(format!("`include` holds {}.", READ_SECTIONS.join(", ")))
                            })
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            };
            ochre
                .pr_read(
                    &scope,
                    &input,
                    &ReadArgs {
                        include,
                        include_resolved: flag(args, "include_resolved")?.unwrap_or(false),
                        cursor: text(args, "cursor")?,
                        artifact: match &args["artifact"] {
                            Value::Number(n) => Some(n.to_string()),
                            _ => text(args, "artifact")?,
                        },
                    },
                )
                .await?
        }
        "pull_request_update" => {
            ochre
                .pr_update(
                    &scope,
                    &input,
                    &UpdateArgs {
                        title: text(args, "title")?,
                        body: raw(args, "body")?,
                        ready: flag(args, "ready")?,
                        state: one_of(args, "state", &["open", "closed"])?,
                        add_labels: name_list(args, "add_labels")?,
                        remove_labels: name_list(args, "remove_labels")?,
                        request_reviewers: name_list(args, "request_reviewers")?,
                    },
                )
                .await?
        }
        "pull_request_respond" => {
            ochre
                .pr_respond(
                    &scope,
                    &input,
                    &RespondArgs {
                        review_thread_id: text(args, "review_thread_id")?,
                        body: text(args, "body")?,
                        resolved: flag(args, "resolved")?,
                    },
                )
                .await?
        }
        "pull_request_review" => {
            let verdict = one_of(args, "verdict", &["comment", "approve", "request-changes"])?
                .ok_or_else(|| ToolError("missing argument `verdict`".into()))?;
            let comments = match args.get("comments").filter(|v| !v.is_null()) {
                None => vec![],
                Some(v) => {
                    let list = v
                        .as_array()
                        .ok_or_else(|| ToolError("`comments` must be a list.".into()))?;
                    if list.len() > 50 {
                        return Err(ToolError("`comments` takes at most 50.".into()));
                    }
                    list.iter()
                        .map(|c| {
                            Ok(ReviewLine {
                                path: text(c, "path")?
                                    .ok_or_else(|| ToolError("a comment needs `path`".into()))?,
                                line: int(c, "line", 1, u64::MAX)?
                                    .ok_or_else(|| ToolError("a comment needs `line`".into()))?,
                                start_line: int(c, "start_line", 1, u64::MAX)?,
                                side: one_of(c, "side", &["new", "old"])?,
                                body: text(c, "body")?
                                    .ok_or_else(|| ToolError("a comment needs `body`".into()))?,
                            })
                        })
                        .collect::<Result<Vec<_>, ToolError>>()?
                }
            };
            ochre
                .pr_review(
                    &scope,
                    &input,
                    &ReviewArgs {
                        verdict,
                        expected_head_sha: text(args, "expected_head_sha")?,
                        body: raw(args, "body")?,
                        comments,
                    },
                )
                .await?
        }
        "pull_request_merge" => {
            ochre
                .pr_merge(
                    &scope,
                    &input,
                    &MergeArgs {
                        expected_head_sha: text(args, "expected_head_sha")?.ok_or_else(|| {
                            ToolError("missing argument `expected_head_sha`".into())
                        })?,
                        method: one_of(
                            args,
                            "method",
                            &["merge", "squash", "rebase", "fast-forward"],
                        )?,
                        auto: flag(args, "auto")?.unwrap_or(false),
                        stack: flag(args, "stack")?.unwrap_or(false),
                    },
                )
                .await?
        }
        "ci_logs" => {
            ochre
                .ci_logs(
                    &scope,
                    &input,
                    text(args, "check")?.as_deref(),
                    int(args, "tail_lines", 1, 2000)?,
                )
                .await?
        }
        "ci_rerun" => {
            ochre
                .ci_rerun(&scope, &input, text(args, "check")?.as_deref())
                .await?
        }
        "read_pull_request_guide" => ochre.pr_guide_read(&scope, &input).await?,
        "write_pull_request_guides" => {
            let list = args["pull_requests"]
                .as_array()
                .filter(|l| (1..=20).contains(&l.len()))
                .ok_or_else(|| ToolError("`pull_requests` takes 1 to 20 pull requests.".into()))?;
            let inputs = list.iter().map(target).collect::<Result<Vec<_>, _>>()?;
            ochre.pr_guides_write(&scope, &inputs).await?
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
            let read = [
                "pull_request_read",
                "pull_request_list",
                "ci_logs",
                "read_pull_request_guide",
            ]
            .contains(&n);
            assert_eq!(d["annotations"]["readOnlyHint"], read, "{n}");
        }
        let merge = defs
            .iter()
            .find(|d| d["name"] == "pull_request_merge")
            .expect("defined");
        assert_eq!(merge["annotations"]["destructiveHint"], true);
        assert_eq!(
            merge["inputSchema"]["required"],
            json!(["expected_head_sha"])
        );
    }

    #[test]
    fn arguments_are_checked_like_the_schema() {
        assert!(int(&json!({ "limit": 0 }), "limit", 1, 100).is_err());
        assert!(int(&json!({ "limit": 101 }), "limit", 1, 100).is_err());
        assert_eq!(
            int(&json!({ "limit": 5 }), "limit", 1, 100).expect("valid"),
            Some(5)
        );
        assert!(name_list(&json!({ "labels": [] }), "labels").is_err());
        assert!(name_list(&json!({ "labels": ["a", " "] }), "labels").is_err());
        assert_eq!(
            name_list(&json!({ "labels": [" bug "] }), "labels").expect("valid"),
            Some(vec!["bug".to_owned()])
        );
        assert!(one_of(&json!({ "state": "weird" }), "state", &["open"]).is_err());
        assert!(text(&json!({ "title": "  " }), "title").is_err());
    }
}
