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

/// The tool's own name, whichever MCP server of T3's or Ochre's spelling carried it.
fn tool_id(name: &str) -> Option<&str> {
    let (server, tool) = name.strip_prefix("mcp__")?.split_once("__")?;
    matches!(
        server.to_ascii_lowercase().as_str(),
        "ochre" | "t3-code" | "t3_code" | "t3code" | "t3-code-direct" | "t3_code_direct"
    )
    .then_some(tool)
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
    let result: Value = serde_json::from_str(output.trim()).ok()?;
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

/// The row label for one of these tools, or `None` for any other call.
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
    let tool = tool_id(name)?;
    let searching = input_field(input, "query")
        .and_then(Value::as_str)
        .is_some_and(|q| !q.trim().is_empty());
    let (action, running, completed, detail) = labels(tool, searching)?;
    let failed = *is_error || output.as_deref().is_some_and(result_failed);
    let status = match output {
        _ if failed => "failed",
        None => "inProgress",
        Some(_) => "completed",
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
