//! T3's row labels for the pull request, CI and issue tools (`t3McpToolPresentation.ts` and
//! `t3ToolSentences.ts`): "Merged a pull request" rather than the tool's name. A tool T3's
//! sentence table lacks gets the plain fallback T3 gives it ("Reading a pull request").

use ochre_core::{Item, ItemKind};
use ochre_i18n::t;
use serde_json::Value;

/// A tool's labels: action, running, completed and the detail it acts on.
type Labels = (&'static str, &'static str, &'static str, &'static str);

fn labels(tool: &str, searching: bool) -> Option<Labels> {
    Some(match tool {
        "link_pull_request" => ("Link", "Linking", "Linked", "a pull request"),
        "link_pull_requests" => ("Link", "Linking", "Linked", "pull requests"),
        "unlink_pull_request" => ("Unlink", "Unlinking", "Unlinked", "a pull request"),
        "unlink_pull_requests" => ("Unlink", "Unlinking", "Unlinked", "pull requests by state"),
        "list_thread_pull_requests" => ("Check", "Checking", "Checked", "linked pull requests"),
        "watch_pull_request" => ("Watch", "Watching", "Watching", "a pull request"),
        "unwatch_pull_request" => (
            "Stop watching",
            "Unwatching",
            "Stopped watching",
            "a pull request",
        ),
        "write_pull_request_guides" => ("Write", "Writing", "Started writing", "review guides"),
        "read_pull_request_guide" => ("Read", "Reading", "Read", "a review guide"),
        "list_issues" => ("List", "Listing", "Listed", "issues"),
        "read_issue" => ("Read", "Reading", "Read", "an issue"),
        "create_issue" => ("File", "Filing", "Filed", "an issue"),
        "comment_on_issue" => ("Comment on", "Commenting on", "Commented on", "an issue"),
        "set_issue_state" => ("Change", "Changing", "Changed", "an issue's state"),
        "link_issue" => ("Link", "Linking", "Linked", "an issue"),
        "unlink_issue" => ("Unlink", "Unlinking", "Unlinked", "an issue"),
        "list_thread_issues" => ("Check", "Checking", "Checked", "linked issues"),
        "pull_request_list" if searching => ("Search", "Searching", "Searched", "pull requests"),
        "pull_request_read" => ("Read", "Reading", "Read", "a pull request"),
        "pull_request_list" => ("List", "Listing", "Listed", "pull requests"),
        "pull_request_create" => ("Open", "Opening", "Opened", "a pull request"),
        "pull_request_update" => ("Update", "Updating", "Updated", "a pull request"),
        "pull_request_respond" => ("Respond", "Responding", "Responded", "on a pull request"),
        "pull_request_review" => ("Review", "Reviewing", "Reviewed", "a pull request"),
        "pull_request_merge" => ("Merge", "Merging", "Merged", "a pull request"),
        "ci_logs" => ("Read", "Reading", "Read", "CI logs"),
        "ci_rerun" => ("Re-run", "Re-running", "Re-ran", "CI"),
        _ => return None,
    })
}

/// The tool's own name, whichever way the provider carried it: Claude's `mcp__server__tool`,
/// Codex's `server.tool`, or the bare name; any server of T3's or Ochre's spelling.
pub(crate) fn tool_id(name: &str) -> Option<&str> {
    let ours = |server: &str| {
        matches!(
            server.to_ascii_lowercase().as_str(),
            "ochre" | "t3-code" | "t3_code" | "t3code" | "t3-code-direct" | "t3_code_direct"
        )
    };
    if let Some((server, tool)) = name.strip_prefix("mcp__").and_then(|n| n.split_once("__")) {
        return ours(server).then_some(tool);
    }
    if let Some((server, tool)) = name.split_once('.') {
        return ours(server).then_some(tool);
    }
    labels(name, false).map(|_| name)
}

fn input_field<'a>(input: &'a Value, key: &str) -> Option<&'a Value> {
    input.get(key).or_else(|| input.get("args")?.get(key))
}

/// The pull request a link, unlink or watch call names: T3 shows "Linked PR #12".
fn pull_request_number(input: &Value) -> Option<u64> {
    if let Some(n) = input_field(input, "number").and_then(Value::as_u64) {
        return (n > 0).then_some(n);
    }
    let url = input_field(input, "url")?.as_str()?;
    let (_, tail) = url.split_once("/pull/")?;
    let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok().filter(|n| *n > 0)
}

/// Whether a result carries an error the provider still completed the call with (T3's
/// `t3ToolResultIndicatesFailure`: an MCP error returned as data).
fn result_failed(output: &str) -> bool {
    serde_json::from_str::<Value>(output.trim())
        .ok()
        .is_some_and(|v| {
            v.get("isError").and_then(Value::as_bool) == Some(true)
                || v.get("error").is_some_and(|e| !e.is_null())
        })
}

/// What the call's result says about the outcome, when it is not the usual one: T3's
/// `t3ToolOutcomeLabel` for a pull request that already existed, or a merge that is only queued.
fn outcome(tool: &str, input: &Value, output: &str) -> Option<String> {
    let result = read_data(output)?;
    match tool {
        "pull_request_create" if result["created"] == false => Some(t!(
            "{count, plural, one {Found {count} open pull request} other {Found {count} open pull requests}}",
            count = 1
        )),
        "pull_request_merge" => {
            let queued = match result.get("state").and_then(Value::as_str) {
                None => input_field(input, "auto").and_then(Value::as_bool) == Some(true),
                Some(state) => state != "merged",
            };
            queued.then(|| {
                t!(
                    "{count, plural, one {Queued {count} pull request to merge} other {Queued {count} pull requests to merge}}",
                    count = 1
                )
            })
        }
        _ => None,
    }
}

/// The row label for an MCP tool, or `None` for any other call.
pub(crate) fn row_label(item: &Item) -> Option<String> {
    let ItemKind::ToolCall {
        name,
        input,
        output,
        is_error,
        ..
    } = &item.kind
    else {
        return None;
    };
    let Some(tool) = tool_id(name) else {
        return crate::tool_names::plain(name);
    };
    let searching = input_field(input, "query")
        .and_then(Value::as_str)
        .is_some_and(|q| !q.trim().is_empty());
    let failed = *is_error || output.as_deref().is_some_and(result_failed);
    let status = match output {
        _ if failed => "failed",
        None => "inProgress",
        Some(_) => "completed",
    };
    let Some((action, running, completed, detail)) = labels(tool, searching) else {
        return Some(
            crate::tool_names::sentence(tool, status)
                .unwrap_or_else(|| crate::tool_names::own(tool)),
        );
    };
    if status == "completed"
        && let Some(label) = outcome(tool, input, output.as_deref().unwrap_or_default())
    {
        return Some(label);
    }
    let number = matches!(
        tool,
        "link_pull_request"
            | "link_pull_requests"
            | "unlink_pull_request"
            | "unlink_pull_requests"
            | "watch_pull_request"
            | "unwatch_pull_request"
    )
    .then(|| pull_request_number(input))
    .flatten();
    let change_request = number.map(|n| ("PR", n));
    Some(
        sentence(tool, searching, status, change_request).unwrap_or_else(|| {
            let verb = match status {
                "inProgress" => running.to_owned(),
                "failed" => format!("Failed to {}", action.to_lowercase()),
                _ => completed.to_owned(),
            };
            match change_request {
                Some((cr, n)) => format!("{verb} {cr} #{n}"),
                None => format!("{verb} {detail}"),
            }
        }),
    )
}

/// T3's whole sentences (translated), for the tools its table holds.
fn sentence(
    tool: &str,
    searching: bool,
    status: &str,
    change_request: Option<(&str, u64)>,
) -> Option<String> {
    Some(match tool {
        "pull_request_list" if searching => t!(
            "{status, select, inProgress {Searching pull requests} completed {Searched pull requests} failed {Failed to search pull requests} declined {Declined to search pull requests} stopped {Stopped searching pull requests} other {Searching pull requests}}",
            status = status
        ),
        "link_pull_request" => match change_request {
            Some((cr, n)) => t!(
                "{status, select, inProgress {Linking {changeRequest} #{number}} completed {Linked {changeRequest} #{number}} failed {Failed to link {changeRequest} #{number}} declined {Declined to link {changeRequest} #{number}} stopped {Stopped linking {changeRequest} #{number}} other {Linking {changeRequest} #{number}}}",
                status = status,
                changeRequest = cr,
                number = n.to_string()
            ),
            None => t!(
                "{status, select, inProgress {Linking a pull request} completed {Linked a pull request} failed {Failed to link a pull request} declined {Declined to link a pull request} stopped {Stopped linking a pull request} other {Linking a pull request}}",
                status = status
            ),
        },
        "link_pull_requests" => match change_request {
            Some((cr, n)) => t!(
                "{status, select, inProgress {Linking {changeRequest} #{number}} completed {Linked {changeRequest} #{number}} failed {Failed to link {changeRequest} #{number}} declined {Declined to link {changeRequest} #{number}} stopped {Stopped linking {changeRequest} #{number}} other {Linking {changeRequest} #{number}}}",
                status = status,
                changeRequest = cr,
                number = n.to_string()
            ),
            None => t!(
                "{status, select, inProgress {Linking pull requests} completed {Linked pull requests} failed {Failed to link pull requests} declined {Declined to link pull requests} stopped {Stopped linking pull requests} other {Linking pull requests}}",
                status = status
            ),
        },
        "unlink_pull_request" => match change_request {
            Some((cr, n)) => t!(
                "{status, select, inProgress {Unlinking {changeRequest} #{number}} completed {Unlinked {changeRequest} #{number}} failed {Failed to unlink {changeRequest} #{number}} declined {Declined to unlink {changeRequest} #{number}} stopped {Stopped unlinking {changeRequest} #{number}} other {Unlinking {changeRequest} #{number}}}",
                status = status,
                changeRequest = cr,
                number = n.to_string()
            ),
            None => t!(
                "{status, select, inProgress {Unlinking a pull request} completed {Unlinked a pull request} failed {Failed to unlink a pull request} declined {Declined to unlink a pull request} stopped {Stopped unlinking a pull request} other {Unlinking a pull request}}",
                status = status
            ),
        },
        "unlink_pull_requests" => match change_request {
            Some((cr, n)) => t!(
                "{status, select, inProgress {Unlinking {changeRequest} #{number}} completed {Unlinked {changeRequest} #{number}} failed {Failed to unlink {changeRequest} #{number}} declined {Declined to unlink {changeRequest} #{number}} stopped {Stopped unlinking {changeRequest} #{number}} other {Unlinking {changeRequest} #{number}}}",
                status = status,
                changeRequest = cr,
                number = n.to_string()
            ),
            None => t!(
                "{status, select, inProgress {Unlinking pull requests by state} completed {Unlinked pull requests by state} failed {Failed to unlink pull requests by state} declined {Declined to unlink pull requests by state} stopped {Stopped unlinking pull requests by state} other {Unlinking pull requests by state}}",
                status = status
            ),
        },
        "list_thread_pull_requests" => t!(
            "{status, select, inProgress {Checking linked pull requests} completed {Checked linked pull requests} failed {Failed to check linked pull requests} declined {Declined to check linked pull requests} stopped {Stopped checking linked pull requests} other {Checking linked pull requests}}",
            status = status
        ),
        "watch_pull_request" => match change_request {
            Some((cr, n)) => t!(
                "{status, select, inProgress {Watching {changeRequest} #{number}} completed {Watching {changeRequest} #{number}} failed {Failed to watch {changeRequest} #{number}} declined {Declined to watch {changeRequest} #{number}} stopped {Stopped watching {changeRequest} #{number}} other {Watching {changeRequest} #{number}}}",
                status = status,
                changeRequest = cr,
                number = n.to_string()
            ),
            None => t!(
                "{status, select, inProgress {Watching a pull request} completed {Watching a pull request} failed {Failed to watch a pull request} declined {Declined to watch a pull request} stopped {Stopped watching a pull request} other {Watching a pull request}}",
                status = status
            ),
        },
        "unwatch_pull_request" => match change_request {
            Some((cr, n)) => t!(
                "{status, select, inProgress {Unwatching {changeRequest} #{number}} completed {Stopped watching {changeRequest} #{number}} failed {Failed to stop watching {changeRequest} #{number}} declined {Declined to stop watching {changeRequest} #{number}} stopped {Stopped unwatching {changeRequest} #{number}} other {Unwatching {changeRequest} #{number}}}",
                status = status,
                changeRequest = cr,
                number = n.to_string()
            ),
            None => t!(
                "{status, select, inProgress {Unwatching a pull request} completed {Stopped watching a pull request} failed {Failed to stop watching a pull request} declined {Declined to stop watching a pull request} stopped {Stopped unwatching a pull request} other {Unwatching a pull request}}",
                status = status
            ),
        },
        "write_pull_request_guides" => t!(
            "{status, select, inProgress {Writing review guides} completed {Started writing review guides} failed {Failed to write review guides} declined {Declined to write review guides} stopped {Stopped writing review guides} other {Writing review guides}}",
            status = status
        ),
        "read_pull_request_guide" => t!(
            "{status, select, inProgress {Reading a review guide} completed {Read a review guide} failed {Failed to read a review guide} declined {Declined to read a review guide} stopped {Stopped reading a review guide} other {Reading a review guide}}",
            status = status
        ),
        "list_issues" => t!(
            "{status, select, inProgress {Listing issues} completed {Listed issues} failed {Failed to list issues} declined {Declined to list issues} stopped {Stopped listing issues} other {Listing issues}}",
            status = status
        ),
        "read_issue" => t!(
            "{status, select, inProgress {Reading an issue} completed {Read an issue} failed {Failed to read an issue} declined {Declined to read an issue} stopped {Stopped reading an issue} other {Reading an issue}}",
            status = status
        ),
        "create_issue" => t!(
            "{status, select, inProgress {Filing an issue} completed {Filed an issue} failed {Failed to file an issue} declined {Declined to file an issue} stopped {Stopped filing an issue} other {Filing an issue}}",
            status = status
        ),
        "comment_on_issue" => t!(
            "{status, select, inProgress {Commenting on an issue} completed {Commented on an issue} failed {Failed to comment on an issue} declined {Declined to comment on an issue} stopped {Stopped commenting on an issue} other {Commenting on an issue}}",
            status = status
        ),
        "set_issue_state" => t!(
            "{status, select, inProgress {Changing an issue's state} completed {Changed an issue's state} failed {Failed to change an issue's state} declined {Declined to change an issue's state} stopped {Stopped changing an issue's state} other {Changing an issue's state}}",
            status = status
        ),
        "link_issue" => t!(
            "{status, select, inProgress {Linking an issue} completed {Linked an issue} failed {Failed to link an issue} declined {Declined to link an issue} stopped {Stopped linking an issue} other {Linking an issue}}",
            status = status
        ),
        "unlink_issue" => t!(
            "{status, select, inProgress {Unlinking an issue} completed {Unlinked an issue} failed {Failed to unlink an issue} declined {Declined to unlink an issue} stopped {Stopped unlinking an issue} other {Unlinking an issue}}",
            status = status
        ),
        "list_thread_issues" => t!(
            "{status, select, inProgress {Checking linked issues} completed {Checked linked issues} failed {Failed to check linked issues} declined {Declined to check linked issues} stopped {Stopped checking linked issues} other {Checking linked issues}}",
            status = status
        ),
        _ => return None,
    })
}

/// The result's own fields, whichever envelope carried them (T3's `readResult`): bare JSON, or
/// MCP content blocks holding the JSON as text.
fn read_data(output: &str) -> Option<Value> {
    fn unwrap(value: Value, depth: u8) -> Option<Value> {
        if depth > 4 {
            return None;
        }
        match value {
            Value::String(s) => unwrap(serde_json::from_str(s.trim()).ok()?, depth + 1),
            Value::Array(blocks) => blocks.into_iter().find_map(|b| {
                let text = b.get("text").or_else(|| b.get("content")?.get("text"))?;
                unwrap(text.clone(), depth + 1)
            }),
            Value::Object(ref o) => match o.get("structuredContent").or_else(|| o.get("content")) {
                Some(inner) if !inner.is_null() => unwrap(inner.clone(), depth + 1),
                _ => Some(value),
            },
            _ => None,
        }
    }
    unwrap(Value::String(output.to_owned()), 0)
}

/// Whether T3 gives the tool its pull request icon (every one but the issue tools).
pub(crate) fn pull_request_icon(item: &Item) -> bool {
    let ItemKind::ToolCall { name, .. } = &item.kind else {
        return false;
    };
    tool_id(name).is_some_and(|t| labels(t, false).is_some() && !t.contains("issue"))
}

/// The summary clause T3 groups a call under (its `T3McpToolSummaryAction`), when it has one.
pub(crate) fn summary_action(item: &Item) -> Option<&'static str> {
    let ItemKind::ToolCall { name, input, .. } = &item.kind else {
        return None;
    };
    let searching = input_field(input, "query")
        .and_then(Value::as_str)
        .is_some_and(|q| !q.trim().is_empty());
    Some(match tool_id(name)? {
        "link_pull_request" | "link_pull_requests" => "link-pr",
        "unlink_pull_request" | "unlink_pull_requests" => "unlink-pr",
        "list_thread_pull_requests" => "list-prs",
        "watch_pull_request" => "watch-pr",
        "unwatch_pull_request" => "unwatch-pr",
        "write_pull_request_guides" => "write-pr-guides",
        "read_pull_request_guide" => "read-pr-guide",
        "list_issues" => "list-issues",
        "read_issue" => "read-issue",
        "create_issue" => "create-issue",
        "comment_on_issue" => "comment-issue",
        "set_issue_state" => "set-issue-state",
        "link_issue" => "link-issue",
        "unlink_issue" => "unlink-issue",
        "list_thread_issues" => "list-thread-issues",
        "pull_request_read" => "read-pr",
        "pull_request_list" if searching => "search-repo-prs",
        "pull_request_list" => "list-repo-prs",
        "pull_request_create" => "create-pr",
        "pull_request_update" => "update-pr",
        "pull_request_respond" => "respond-pr",
        "pull_request_merge" => "merge-pr",
        "pull_request_review" => "review-pr",
        "ci_logs" => "ci-logs",
        "ci_rerun" => "ci-rerun",
        _ => return None,
    })
}

/// One call, as the group summary reads it.
struct Call {
    input: Value,
    output: Option<Value>,
    completed: bool,
}

fn int(call: &Value, key: &str) -> Option<usize> {
    call.get(key)?.as_u64().map(|n| n as usize)
}

/// How many pull requests a link or unlink batch covers; `None` when a result lost its count.
fn pull_request_count(calls: &[&Call], key: &str) -> Option<usize> {
    let mut count = 0;
    for call in calls {
        if let Some(n) = call.output.as_ref().and_then(|o| int(o, key)) {
            count += n;
        } else if input_field(&call.input, "url").is_some()
            || input_field(&call.input, "number").is_some()
        {
            count += 1;
        } else {
            return None;
        }
    }
    Some(count)
}

/// T3's `summarizeT3ToolCalls` for these tools: one clause for every call of an action, "Opened
/// 1 pull request", or "Tried to open 1 pull request" when none of them finished.
pub(crate) fn summarize(action: &str, items: &[&Item]) -> String {
    let calls: Vec<Call> = items
        .iter()
        .filter_map(|item| {
            let ItemKind::ToolCall {
                input,
                output,
                is_error,
                ..
            } = &item.kind
            else {
                return None;
            };
            let failed = *is_error || output.as_deref().is_some_and(result_failed);
            Some(Call {
                input: input.clone(),
                output: output.as_deref().and_then(read_data),
                completed: !failed && output.is_some(),
            })
        })
        .collect();
    let done = calls.iter().any(|c| c.completed);
    let selected: Vec<&Call> = if done {
        calls.iter().filter(|c| c.completed).collect()
    } else {
        calls.iter().collect()
    };
    let count = selected.len();
    let out = |c: &&Call, key: &str| c.output.as_ref().and_then(|o| o.get(key).cloned());
    match action {
        "link-pr" | "unlink-pr" => {
            let link = action == "link-pr";
            match pull_request_count(
                &selected,
                if link { "linkedCount" } else { "unlinkedCount" },
            ) {
                None => match (link, done) {
                    (true, true) => t!("Linked pull requests"),
                    (true, false) => t!("Tried to link pull requests"),
                    (false, true) => t!("Unlinked pull requests"),
                    (false, false) => t!("Tried to unlink pull requests"),
                },
                Some(count) => match (link, done) {
                    (true, true) => t!(
                        "{count, plural, one {Linked {count} pull request} other {Linked {count} pull requests}}",
                        count = count
                    ),
                    (true, false) => t!(
                        "{count, plural, one {Tried to link {count} pull request} other {Tried to link {count} pull requests}}",
                        count = count
                    ),
                    (false, true) => t!(
                        "{count, plural, one {Unlinked {count} pull request} other {Unlinked {count} pull requests}}",
                        count = count
                    ),
                    (false, false) => t!(
                        "{count, plural, one {Tried to unlink {count} pull request} other {Tried to unlink {count} pull requests}}",
                        count = count
                    ),
                },
            }
        }
        "watch-pr" if done => t!(
            "{count, plural, one {Watching {count} pull request} other {Watching {count} pull requests}}",
            count = count
        ),
        "watch-pr" => t!(
            "{count, plural, one {Tried to watch {count} pull request} other {Tried to watch {count} pull requests}}",
            count = count
        ),
        "unwatch-pr" if done => t!(
            "{count, plural, one {Stopped watching {count} pull request} other {Stopped watching {count} pull requests}}",
            count = count
        ),
        "unwatch-pr" => t!(
            "{count, plural, one {Tried to stop watching {count} pull request} other {Tried to stop watching {count} pull requests}}",
            count = count
        ),
        "read-pr-guide" if done => t!(
            "{count, plural, one {Read {count} review guide} other {Read {count} review guides}}",
            count = count
        ),
        "read-pr-guide" => t!(
            "{count, plural, one {Tried to read {count} review guide} other {Tried to read {count} review guides}}",
            count = count
        ),
        "list-issues" if done => t!(
            "{count, plural, one {Listed issues {count} time} other {Listed issues {count} times}}",
            count = count
        ),
        "list-issues" => t!(
            "{count, plural, one {Tried to list issues {count} time} other {Tried to list issues {count} times}}",
            count = count
        ),
        "read-issue" if done => t!(
            "{count, plural, one {Read {count} issue} other {Read {count} issues}}",
            count = count
        ),
        "read-issue" => t!(
            "{count, plural, one {Tried to read {count} issue} other {Tried to read {count} issues}}",
            count = count
        ),
        "create-issue" if done => t!(
            "{count, plural, one {Filed {count} issue} other {Filed {count} issues}}",
            count = count
        ),
        "create-issue" => t!(
            "{count, plural, one {Tried to file {count} issue} other {Tried to file {count} issues}}",
            count = count
        ),
        "comment-issue" if done => t!(
            "{count, plural, one {Commented on {count} issue} other {Commented on {count} issues}}",
            count = count
        ),
        "comment-issue" => t!(
            "{count, plural, one {Tried to comment on {count} issue} other {Tried to comment on {count} issues}}",
            count = count
        ),
        "set-issue-state" if done => t!(
            "{count, plural, one {Changed the state of {count} issue} other {Changed the state of {count} issues}}",
            count = count
        ),
        "set-issue-state" => t!(
            "{count, plural, one {Tried to change the state of {count} issue} other {Tried to change the state of {count} issues}}",
            count = count
        ),
        "link-issue" if done => t!(
            "{count, plural, one {Linked {count} issue} other {Linked {count} issues}}",
            count = count
        ),
        "link-issue" => t!(
            "{count, plural, one {Tried to link {count} issue} other {Tried to link {count} issues}}",
            count = count
        ),
        "unlink-issue" if done => t!(
            "{count, plural, one {Unlinked {count} issue} other {Unlinked {count} issues}}",
            count = count
        ),
        "unlink-issue" => t!(
            "{count, plural, one {Tried to unlink {count} issue} other {Tried to unlink {count} issues}}",
            count = count
        ),
        "list-thread-issues" if count == 1 => {
            if done {
                t!("Checked linked issues")
            } else {
                t!("Tried to check linked issues")
            }
        }
        "list-thread-issues" if done => t!(
            "{count, plural, one {Checked linked issues {count} time} other {Checked linked issues {count} times}}",
            count = count
        ),
        "list-thread-issues" => t!(
            "{count, plural, one {Tried to check linked issues {count} time} other {Tried to check linked issues {count} times}}",
            count = count
        ),
        "list-prs" if count == 1 => {
            if done {
                t!("Checked linked pull requests")
            } else {
                t!("Tried to check linked pull requests")
            }
        }
        "list-prs" if done => t!(
            "{count, plural, one {Checked linked pull requests {count} time} other {Checked linked pull requests {count} times}}",
            count = count
        ),
        "list-prs" => t!(
            "{count, plural, one {Tried to check linked pull requests {count} time} other {Tried to check linked pull requests {count} times}}",
            count = count
        ),
        "write-pr-guides" => {
            // One call writes many guides, and reports a refusal per guide rather than failing.
            let outcomes: Vec<bool> = selected
                .iter()
                .filter_map(|c| out(c, "guides"))
                .filter_map(|g| g.as_array().cloned())
                .flatten()
                .map(|g| g.get("outcome").and_then(Value::as_str) != Some("failed"))
                .collect();
            let started = outcomes.iter().filter(|ok| **ok).count();
            let failed = outcomes.len() - started;
            if outcomes.is_empty() {
                match (count == 1, done) {
                    (true, true) => t!("Started writing review guides"),
                    (true, false) => t!("Tried to start writing review guides"),
                    (false, true) => t!(
                        "{count, plural, one {Started writing review guides {count} time} other {Started writing review guides {count} times}}",
                        count = count
                    ),
                    (false, false) => t!(
                        "{count, plural, one {Tried to start writing review guides {count} time} other {Tried to start writing review guides {count} times}}",
                        count = count
                    ),
                }
            } else if started == 0 {
                t!(
                    "{failed, plural, one {Could not start {failed} review guide} other {Could not start {failed} review guides}}",
                    failed = failed
                )
            } else if failed > 0 && done {
                t!(
                    "{started, plural, one {Started {started} review guide, {failed} failed} other {Started {started} review guides, {failed} failed}}",
                    started = started,
                    failed = failed
                )
            } else if failed > 0 {
                t!(
                    "{started, plural, one {Tried to start {started} review guide, {failed} failed} other {Tried to start {started} review guides, {failed} failed}}",
                    started = started,
                    failed = failed
                )
            } else if done {
                t!(
                    "{started, plural, one {Started {started} review guide} other {Started {started} review guides}}",
                    started = started
                )
            } else {
                t!(
                    "{started, plural, one {Tried to start {started} review guide} other {Tried to start {started} review guides}}",
                    started = started
                )
            }
        }
        "read-pr" if done => t!(
            "{count, plural, one {Read {count} pull request} other {Read {count} pull requests}}",
            count = count
        ),
        "read-pr" => t!(
            "{count, plural, one {Tried to read {count} pull request} other {Tried to read {count} pull requests}}",
            count = count
        ),
        "list-repo-prs" if done => t!(
            "{count, plural, one {Listed pull requests {count} time} other {Listed pull requests {count} times}}",
            count = count
        ),
        "list-repo-prs" => t!(
            "{count, plural, one {Tried to list pull requests {count} time} other {Tried to list pull requests {count} times}}",
            count = count
        ),
        "search-repo-prs" if done => t!(
            "{count, plural, =1 {Searched pull requests} other {Searched pull requests {count} times}}",
            count = count
        ),
        "search-repo-prs" => t!(
            "{count, plural, =1 {Tried to search pull requests} other {Tried to search pull requests {count} times}}",
            count = count
        ),
        "create-pr" => {
            // An open PR for the branch is returned rather than duplicated.
            let existing = selected
                .iter()
                .filter(|c| out(c, "created") == Some(Value::Bool(false)))
                .count();
            let opened = count - existing;
            if !done {
                t!(
                    "{count, plural, one {Tried to open {count} pull request} other {Tried to open {count} pull requests}}",
                    count = count
                )
            } else if opened == 0 {
                t!(
                    "{count, plural, one {Found {count} open pull request} other {Found {count} open pull requests}}",
                    count = existing
                )
            } else if existing == 0 {
                t!(
                    "{count, plural, one {Opened {count} pull request} other {Opened {count} pull requests}}",
                    count = opened
                )
            } else {
                t!(
                    "{opened, plural, one {Opened {opened} pull request, found {existing} open} other {Opened {opened} pull requests, found {existing} open}}",
                    opened = opened,
                    existing = existing
                )
            }
        }
        "update-pr" if done => t!(
            "{count, plural, one {Updated {count} pull request} other {Updated {count} pull requests}}",
            count = count
        ),
        "update-pr" => t!(
            "{count, plural, one {Tried to update {count} pull request} other {Tried to update {count} pull requests}}",
            count = count
        ),
        "respond-pr" if done => t!(
            "{count, plural, one {Responded on pull requests {count} time} other {Responded on pull requests {count} times}}",
            count = count
        ),
        "respond-pr" => t!(
            "{count, plural, one {Tried to respond on pull requests {count} time} other {Tried to respond on pull requests {count} times}}",
            count = count
        ),
        "merge-pr" => {
            // Auto-merge and merge queues leave the PR open until it lands.
            let queued = selected
                .iter()
                .filter(|c| match out(c, "state") {
                    None => input_field(&c.input, "auto").and_then(Value::as_bool) == Some(true),
                    Some(state) => state.as_str() != Some("merged"),
                })
                .count();
            let merged = count - queued;
            if !done {
                t!(
                    "{count, plural, one {Tried to merge {count} pull request} other {Tried to merge {count} pull requests}}",
                    count = count
                )
            } else if merged == 0 {
                t!(
                    "{count, plural, one {Queued {count} pull request to merge} other {Queued {count} pull requests to merge}}",
                    count = queued
                )
            } else if queued == 0 {
                t!(
                    "{count, plural, one {Merged {count} pull request} other {Merged {count} pull requests}}",
                    count = merged
                )
            } else {
                t!(
                    "{merged, plural, one {Merged {merged} pull request, queued {queued}} other {Merged {merged} pull requests, queued {queued}}}",
                    merged = merged,
                    queued = queued
                )
            }
        }
        "ci-logs" if done => t!(
            "{count, plural, one {Read CI logs {count} time} other {Read CI logs {count} times}}",
            count = count
        ),
        "ci-logs" => t!(
            "{count, plural, one {Tried to read CI logs {count} time} other {Tried to read CI logs {count} times}}",
            count = count
        ),
        "ci-rerun" => {
            // A host can refuse a check it cannot re-run, such as one outside its CI.
            let outcomes: Vec<bool> = selected
                .iter()
                .filter_map(|c| out(c, "checks"))
                .filter_map(|g| g.as_array().cloned())
                .flatten()
                .map(|check| check.get("rerun") == Some(&Value::Bool(true)))
                .collect();
            let rerun = outcomes.iter().filter(|ok| **ok).count();
            let refused = outcomes.len() - rerun;
            if !done {
                t!(
                    "{count, plural, one {Tried to re-run CI {count} time} other {Tried to re-run CI {count} times}}",
                    count = count
                )
            } else if outcomes.is_empty() {
                // An empty list means no check had failed, so nothing was asked of the host.
                if selected
                    .iter()
                    .any(|c| out(c, "checks").is_some_and(|v| v.is_array()))
                {
                    t!("Found no failed checks to re-run")
                } else {
                    t!(
                        "{count, plural, one {Re-ran CI {count} time} other {Re-ran CI {count} times}}",
                        count = count
                    )
                }
            } else if rerun == 0 {
                t!(
                    "{count, plural, one {Could not re-run {count} check} other {Could not re-run {count} checks}}",
                    count = refused
                )
            } else if refused == 0 {
                t!(
                    "{count, plural, one {Re-ran {count} check} other {Re-ran {count} checks}}",
                    count = rerun
                )
            } else {
                t!(
                    "{rerun, plural, one {Re-ran {rerun} check, {refused} refused} other {Re-ran {rerun} checks, {refused} refused}}",
                    rerun = rerun,
                    refused = refused
                )
            }
        }
        "review-pr" if done => t!(
            "{count, plural, one {Reviewed {count} pull request} other {Reviewed {count} pull requests}}",
            count = count
        ),
        _ => t!(
            "{count, plural, one {Tried to review {count} pull request} other {Tried to review {count} pull requests}}",
            count = count
        ),
    }
}
