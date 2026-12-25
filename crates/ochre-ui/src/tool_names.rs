//! What the chat calls an MCP tool: T3's sentence for one of Ochre's own (`t3ToolSentences.ts`),
//! and for any other server's the tool's words and the server, "Execute code · UnityMCP".

use ochre_i18n::t;

/// T3's sentence for one of Ochre's tools beside the pull request, CI and issue ones.
pub(crate) fn sentence(tool: &str, status: &str) -> Option<String> {
    Some(match tool {
        "background_wait" => t!(
            "{status, select, inProgress {Updating background waits} completed {Updated background waits} failed {Failed to update background waits} declined {Declined to update background waits} stopped {Stopped updating background waits} other {Updating background waits}}",
            status = status
        ),
        "create_threads" => t!(
            "{status, select, inProgress {Creating Ochre threads} completed {Created Ochre threads} failed {Failed to create Ochre threads} declined {Declined to create Ochre threads} stopped {Stopped creating Ochre threads} other {Creating Ochre threads}}",
            status = status
        ),
        "delegate_task" => t!(
            "{status, select, inProgress {Delegating a child task} completed {Delegated a child task} failed {Failed to delegate a child task} declined {Declined to delegate a child task} stopped {Stopped delegating a child task} other {Delegating a child task}}",
            status = status
        ),
        "delete_scheduled_task" => t!(
            "{status, select, inProgress {Deleting a scheduled task} completed {Requested deletion of a scheduled task} failed {Failed to delete a scheduled task} declined {Declined to delete a scheduled task} stopped {Stopped deleting a scheduled task} other {Deleting a scheduled task}}",
            status = status
        ),
        "environment_preferences_update" => t!(
            "{status, select, inProgress {Updating environment preferences} completed {Updated environment preferences} failed {Failed to update environment preferences} declined {Declined to update environment preferences} stopped {Stopped updating environment preferences} other {Updating environment preferences}}",
            status = status
        ),
        "environment_read" => t!(
            "{status, select, inProgress {Reading environment preferences} completed {Read environment preferences} failed {Failed to read environment preferences} declined {Declined to read environment preferences} stopped {Stopped reading environment preferences} other {Reading environment preferences}}",
            status = status
        ),
        "html_preview" => t!(
            "{status, select, inProgress {Previewing an HTML page} completed {Previewed an HTML page} failed {Failed to preview an HTML page} declined {Declined to preview an HTML page} stopped {Stopped previewing an HTML page} other {Previewing an HTML page}}",
            status = status
        ),
        "html_render" => t!(
            "{status, select, inProgress {Rendering an HTML page} completed {Rendered an HTML page} failed {Failed to render an HTML page} declined {Declined to render an HTML page} stopped {Stopped rendering an HTML page} other {Rendering an HTML page}}",
            status = status
        ),
        "list_scheduled_tasks" => t!(
            "{status, select, inProgress {Listing scheduled tasks} completed {Listed scheduled tasks} failed {Failed to list scheduled tasks} declined {Declined to list scheduled tasks} stopped {Stopped listing scheduled tasks} other {Listing scheduled tasks}}",
            status = status
        ),
        "mcp_server_update" => t!(
            "{status, select, inProgress {Setting up an MCP server} completed {Set up an MCP server} failed {Failed to set up an MCP server} declined {Declined to set up an MCP server} stopped {Stopped setting up an MCP server} other {Setting up an MCP server}}",
            status = status
        ),
        "mcp_servers_read" => t!(
            "{status, select, inProgress {Listing MCP servers} completed {Listed MCP servers} failed {Failed to list MCP servers} declined {Declined to list MCP servers} stopped {Stopped listing MCP servers} other {Listing MCP servers}}",
            status = status
        ),
        "orchestrator_capabilities" => t!(
            "{status, select, inProgress {Getting orchestration capabilities} completed {Got orchestration capabilities} failed {Failed to get orchestration capabilities} declined {Declined to get orchestration capabilities} stopped {Stopped getting orchestration capabilities} other {Getting orchestration capabilities}}",
            status = status
        ),
        "preview_act" => t!(
            "{status, select, inProgress {Using the preview browser} completed {Used the preview browser} failed {Failed to use the preview browser} declined {Declined to use the preview browser} stopped {Stopped using the preview browser} other {Using the preview browser}}",
            status = status
        ),
        "preview_click" => t!(
            "{status, select, inProgress {Clicking in the preview browser} completed {Clicked in the preview browser} failed {Failed to click in the preview browser} declined {Declined to click in the preview browser} stopped {Stopped clicking in the preview browser} other {Clicking in the preview browser}}",
            status = status
        ),
        "preview_close" => t!(
            "{status, select, inProgress {Closing a preview tab} completed {Closed a preview tab} failed {Failed to close a preview tab} declined {Declined to close a preview tab} stopped {Stopped closing a preview tab} other {Closing a preview tab}}",
            status = status
        ),
        "preview_dialog" => t!(
            "{status, select, inProgress {Responding to a preview browser dialog} completed {Responded to a preview browser dialog} failed {Failed to respond to a preview browser dialog} declined {Declined to respond to a preview browser dialog} stopped {Stopped responding to a preview browser dialog} other {Responding to a preview browser dialog}}",
            status = status
        ),
        "preview_drag" => t!(
            "{status, select, inProgress {Dragging in the preview browser} completed {Dragged in the preview browser} failed {Failed to drag in the preview browser} declined {Declined to drag in the preview browser} stopped {Stopped dragging in the preview browser} other {Dragging in the preview browser}}",
            status = status
        ),
        "preview_evaluate" => t!(
            "{status, select, inProgress {Evaluating script in the preview browser} completed {Evaluated script in the preview browser} failed {Failed to evaluate script in the preview browser} declined {Declined to evaluate script in the preview browser} stopped {Stopped evaluating script in the preview browser} other {Evaluating script in the preview browser}}",
            status = status
        ),
        "preview_hover" => t!(
            "{status, select, inProgress {Hovering in the preview browser} completed {Hovered in the preview browser} failed {Failed to hover in the preview browser} declined {Declined to hover in the preview browser} stopped {Stopped hovering in the preview browser} other {Hovering in the preview browser}}",
            status = status
        ),
        "preview_list" => t!(
            "{status, select, inProgress {Listing preview tabs} completed {Listed preview tabs} failed {Failed to list preview tabs} declined {Declined to list preview tabs} stopped {Stopped listing preview tabs} other {Listing preview tabs}}",
            status = status
        ),
        "preview_navigate" => t!(
            "{status, select, inProgress {Navigating the preview browser} completed {Navigated the preview browser} failed {Failed to navigate the preview browser} declined {Declined to navigate the preview browser} stopped {Stopped navigating the preview browser} other {Navigating the preview browser}}",
            status = status
        ),
        "preview_open" => t!(
            "{status, select, inProgress {Opening a page in the preview browser} completed {Opened a page in the preview browser} failed {Failed to open a page in the preview browser} declined {Declined to open a page in the preview browser} stopped {Stopped opening a page in the preview browser} other {Opening a page in the preview browser}}",
            status = status
        ),
        "preview_press" => t!(
            "{status, select, inProgress {Pressing a key in the preview browser} completed {Pressed a key in the preview browser} failed {Failed to press a key in the preview browser} declined {Declined to press a key in the preview browser} stopped {Stopped pressing a key in the preview browser} other {Pressing a key in the preview browser}}",
            status = status
        ),
        "preview_recording_start" => t!(
            "{status, select, inProgress {Starting recording the preview browser} completed {Started recording the preview browser} failed {Failed to start recording the preview browser} declined {Declined to start recording the preview browser} stopped {Stopped starting recording the preview browser} other {Starting recording the preview browser}}",
            status = status
        ),
        "preview_recording_stop" => t!(
            "{status, select, inProgress {Stopping recording the preview browser} completed {Stopped recording the preview browser} failed {Failed to stop recording the preview browser} declined {Declined to stop recording the preview browser} stopped {Stopped stopping recording the preview browser} other {Stopping recording the preview browser}}",
            status = status
        ),
        "preview_resize" => t!(
            "{status, select, inProgress {Resizing the preview browser} completed {Resized the preview browser} failed {Failed to resize the preview browser} declined {Declined to resize the preview browser} stopped {Stopped resizing the preview browser} other {Resizing the preview browser}}",
            status = status
        ),
        "preview_scroll" => t!(
            "{status, select, inProgress {Scrolling the preview browser} completed {Scrolled the preview browser} failed {Failed to scroll the preview browser} declined {Declined to scroll the preview browser} stopped {Stopped scrolling the preview browser} other {Scrolling the preview browser}}",
            status = status
        ),
        "preview_select" => t!(
            "{status, select, inProgress {Choosing an option in the preview browser} completed {Chose an option in the preview browser} failed {Failed to choose an option in the preview browser} declined {Declined to choose an option in the preview browser} stopped {Stopped choosing an option in the preview browser} other {Choosing an option in the preview browser}}",
            status = status
        ),
        "preview_set_appearance" => t!(
            "{status, select, inProgress {Setting preview browser appearance} completed {Set preview browser appearance} failed {Failed to set preview browser appearance} declined {Declined to set preview browser appearance} stopped {Stopped setting preview browser appearance} other {Setting preview browser appearance}}",
            status = status
        ),
        "preview_snapshot" => t!(
            "{status, select, inProgress {Taking a snapshot of the preview page} completed {Took a snapshot of the preview page} failed {Failed to take a snapshot of the preview page} declined {Declined to take a snapshot of the preview page} stopped {Stopped taking a snapshot of the preview page} other {Taking a snapshot of the preview page}}",
            status = status
        ),
        "preview_status" => t!(
            "{status, select, inProgress {Getting preview browser status} completed {Got preview browser status} failed {Failed to get preview browser status} declined {Declined to get preview browser status} stopped {Stopped getting preview browser status} other {Getting preview browser status}}",
            status = status
        ),
        "preview_type" => t!(
            "{status, select, inProgress {Typing in the preview browser} completed {Typed in the preview browser} failed {Failed to type in the preview browser} declined {Declined to type in the preview browser} stopped {Stopped typing in the preview browser} other {Typing in the preview browser}}",
            status = status
        ),
        "preview_upload" => t!(
            "{status, select, inProgress {Uploading files to the preview browser} completed {Uploaded files to the preview browser} failed {Failed to upload files to the preview browser} declined {Declined to upload files to the preview browser} stopped {Stopped uploading files to the preview browser} other {Uploading files to the preview browser}}",
            status = status
        ),
        "preview_wait_for" => t!(
            "{status, select, inProgress {Waiting for the preview page} completed {Waited for the preview page} failed {Failed to wait for the preview page} declined {Declined to wait for the preview page} stopped {Stopped waiting for the preview page} other {Waiting for the preview page}}",
            status = status
        ),
        "project_clone" => t!(
            "{status, select, inProgress {Cloning a repository} completed {Cloned a repository} failed {Failed to clone a repository} declined {Declined to clone a repository} stopped {Stopped cloning a repository} other {Cloning a repository}}",
            status = status
        ),
        "project_create" => t!(
            "{status, select, inProgress {Registering a project} completed {Registered a project} failed {Failed to register a project} declined {Declined to register a project} stopped {Stopped registering a project} other {Registering a project}}",
            status = status
        ),
        "project_delete" => t!(
            "{status, select, inProgress {Deleting a project} completed {Deleted a project} failed {Failed to delete a project} declined {Declined to delete a project} stopped {Stopped deleting a project} other {Deleting a project}}",
            status = status
        ),
        "project_list" => t!(
            "{status, select, inProgress {Listing projects} completed {Listed projects} failed {Failed to list projects} declined {Declined to list projects} stopped {Stopped listing projects} other {Listing projects}}",
            status = status
        ),
        "project_read" => t!(
            "{status, select, inProgress {Reading a project} completed {Read a project} failed {Failed to read a project} declined {Declined to read a project} stopped {Stopped reading a project} other {Reading a project}}",
            status = status
        ),
        "project_update" => t!(
            "{status, select, inProgress {Updating a project} completed {Updated a project} failed {Failed to update a project} declined {Declined to update a project} stopped {Stopped updating a project} other {Updating a project}}",
            status = status
        ),
        "queue" => t!(
            "{status, select, inProgress {Managing queued messages} completed {Managed queued messages} failed {Failed to manage queued messages} declined {Declined to manage queued messages} stopped {Stopped managing queued messages} other {Managing queued messages}}",
            status = status
        ),
        "request_secret" => t!(
            "{status, select, inProgress {Asking for a secret} completed {Asked for a secret} failed {Failed to ask for a secret} declined {Declined to ask for a secret} stopped {Stopped asking for a secret} other {Asking for a secret}}",
            status = status
        ),
        "run_scheduled_task_now" => t!(
            "{status, select, inProgress {Running a scheduled task} completed {Requested a run of a scheduled task} failed {Failed to run a scheduled task} declined {Declined to run a scheduled task} stopped {Stopped running a scheduled task} other {Running a scheduled task}}",
            status = status
        ),
        "schedule_task" => t!(
            "{status, select, inProgress {Scheduling a task} completed {Scheduled a task} failed {Failed to schedule a task} declined {Declined to schedule a task} stopped {Stopped scheduling a task} other {Scheduling a task}}",
            status = status
        ),
        "send_to_user" => t!(
            "{status, select, inProgress {Sending a message} completed {Sent a message} failed {Failed to send a message} declined {Declined to send a message} stopped {Stopped sending a message} other {Sending a message}}",
            status = status
        ),
        "task_cancel" => t!(
            "{status, select, inProgress {Canceling a delegated task} completed {Requested cancellation of a delegated task} failed {Failed to cancel a delegated task} declined {Declined to cancel a delegated task} stopped {Stopped canceling a delegated task} other {Canceling a delegated task}}",
            status = status
        ),
        "task_status" => t!(
            "{status, select, inProgress {Getting delegated task status} completed {Got delegated task status} failed {Failed to get delegated task status} declined {Declined to get delegated task status} stopped {Stopped getting delegated task status} other {Getting delegated task status}}",
            status = status
        ),
        "theme_read" => t!(
            "{status, select, inProgress {Reading themes} completed {Read themes} failed {Failed to read themes} declined {Declined to read themes} stopped {Stopped reading themes} other {Reading themes}}",
            status = status
        ),
        "theme_set" => t!(
            "{status, select, inProgress {Setting the theme} completed {Set the theme} failed {Failed to set the theme} declined {Declined to set the theme} stopped {Stopped setting the theme} other {Setting the theme}}",
            status = status
        ),
        "thread_configure" => t!(
            "{status, select, inProgress {Using thread model settings} completed {Used thread model settings} failed {Failed to use thread model settings} declined {Declined to use thread model settings} stopped {Stopped using thread model settings} other {Using thread model settings}}",
            status = status
        ),
        "thread_force_stop" | "thread_interrupt" => t!(
            "{status, select, inProgress {Interrupting an Ochre thread} completed {Requested an interrupt of an Ochre thread} failed {Failed to interrupt an Ochre thread} declined {Declined to interrupt an Ochre thread} stopped {Stopped interrupting an Ochre thread} other {Interrupting an Ochre thread}}",
            status = status
        ),
        "thread_fork" => t!(
            "{status, select, inProgress {Forking this thread} completed {Requested a fork of this thread} failed {Failed to fork this thread} declined {Declined to fork this thread} stopped {Stopped forking this thread} other {Forking this thread}}",
            status = status
        ),
        "thread_group" => t!(
            "{status, select, inProgress {Organizing a thread} completed {Organized a thread} failed {Failed to organize a thread} declined {Declined to organize a thread} stopped {Stopped organizing a thread} other {Organizing a thread}}",
            status = status
        ),
        "thread_launch" => t!(
            "{status, select, inProgress {Launching a project thread} completed {Launched a project thread} failed {Failed to launch a project thread} declined {Declined to launch a project thread} stopped {Stopped launching a project thread} other {Launching a project thread}}",
            status = status
        ),
        "thread_list" => t!(
            "{status, select, inProgress {Listing Ochre threads} completed {Listed Ochre threads} failed {Failed to list Ochre threads} declined {Declined to list Ochre threads} stopped {Stopped listing Ochre threads} other {Listing Ochre threads}}",
            status = status
        ),
        "thread_read" => t!(
            "{status, select, inProgress {Reading an Ochre thread} completed {Read an Ochre thread} failed {Failed to read an Ochre thread} declined {Declined to read an Ochre thread} stopped {Stopped reading an Ochre thread} other {Reading an Ochre thread}}",
            status = status
        ),
        "thread_search" => t!(
            "{status, select, inProgress {Searching thread content} completed {Searched thread content} failed {Failed to search thread content} declined {Declined to search thread content} stopped {Stopped searching thread content} other {Searching thread content}}",
            status = status
        ),
        "thread_send" => t!(
            "{status, select, inProgress {Sending to an Ochre thread} completed {Sent to an Ochre thread} failed {Failed to send to an Ochre thread} declined {Declined to send to an Ochre thread} stopped {Stopped sending to an Ochre thread} other {Sending to an Ochre thread}}",
            status = status
        ),
        "thread_update" => t!(
            "{status, select, inProgress {Updating Ochre thread metadata} completed {Updated Ochre thread metadata} failed {Failed to update Ochre thread metadata} declined {Declined to update Ochre thread metadata} stopped {Stopped updating Ochre thread metadata} other {Updating Ochre thread metadata}}",
            status = status
        ),
        "thread_wait" => t!(
            "{status, select, inProgress {Waiting for an Ochre thread} completed {Waited for an Ochre thread} failed {Failed to wait for an Ochre thread} declined {Declined to wait for an Ochre thread} stopped {Stopped waiting for an Ochre thread} other {Waiting for an Ochre thread}}",
            status = status
        ),
        "tool_search" => t!(
            "{status, select, inProgress {Searching Ochre tools} completed {Searched Ochre tools} failed {Failed to search Ochre tools} declined {Declined to search Ochre tools} stopped {Stopped searching Ochre tools} other {Searching Ochre tools}}",
            status = status
        ),
        "worktree_handoff" => t!(
            "{status, select, inProgress {Handing off thread to a git worktree} completed {Handed off thread to a git worktree} failed {Failed to hand off thread to a git worktree} declined {Declined to hand off thread to a git worktree} stopped {Stopped handing off thread to a git worktree} other {Handing off thread to a git worktree}}",
            status = status
        ),
        "worktree_status" => t!(
            "{status, select, inProgress {Getting thread worktree status} completed {Got thread worktree status} failed {Failed to get thread worktree status} declined {Declined to get thread worktree status} stopped {Stopped getting thread worktree status} other {Getting thread worktree status}}",
            status = status
        ),
        _ => return None,
    })
}

/// An identifier as words: "execute_code" and "executeCode" are "Execute code". A word in
/// capitals stays one ("PDF").
fn words(id: &str) -> String {
    let mut out = String::with_capacity(id.len() + 4);
    let mut chars = id.chars().peekable();
    let mut before = ' ';
    while let Some(c) = chars.next() {
        if matches!(c, '_' | '-') {
            before = ' ';
            continue;
        }
        let starts = before == ' ' || (c.is_uppercase() && before.is_lowercase());
        if out.is_empty() {
            out.extend(c.to_uppercase());
        } else {
            if starts {
                out.push(' ');
            }
            let capitals = chars.peek().is_some_and(|next| next.is_uppercase());
            if starts && !capitals {
                out.extend(c.to_lowercase());
            } else {
                out.push(c);
            }
        }
        before = c;
    }
    out
}

/// The server and the tool in a provider's name for an MCP tool: Claude's `mcp__server__tool`
/// or Codex's `server.tool`.
fn parts(name: &str) -> Option<(&str, &str)> {
    let plain = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
    };
    name.strip_prefix("mcp__")
        .and_then(|rest| rest.split_once("__"))
        .or_else(|| name.split_once('.'))
        .filter(|(server, tool)| plain(server) && plain(tool))
}

/// One of Ochre's own tools without a sentence: what it does first, "Read usage".
pub(crate) fn own(tool: &str) -> String {
    const VERBS: [&str; 14] = [
        "clone", "create", "delete", "import", "list", "merge", "new", "read", "respond", "scan",
        "search", "set", "update", "wait",
    ];
    match tool.rsplit_once('_') {
        Some((what, verb)) if VERBS.contains(&verb) => words(&format!("{verb}_{what}")),
        _ => words(tool),
    }
}

/// "Execute code · UnityMCP" for another server's tool; None for a name that is no MCP tool's.
pub(crate) fn plain(name: &str) -> Option<String> {
    let (server, tool) = parts(name)?;
    // Claude Code's prefix for the connectors of a claude.ai account.
    let server = server.strip_prefix("claude_ai_").unwrap_or(server);
    let server = server.replace(['_', '-'], " ");
    Some(format!("{} · {}", words(tool), server.trim()))
}

/// What an approval card calls a tool.
pub(crate) fn title(name: &str) -> String {
    match crate::tool_sentences::tool_id(name) {
        Some(tool) => own(tool),
        None => plain(name).unwrap_or_else(|| name.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_servers_tool_reads_as_words_and_its_server() {
        for (name, want) in [
            ("mcp__UnityMCP__execute_code", "Execute code · UnityMCP"),
            ("mcp__linear__getIssue", "Get issue · linear"),
            ("mcp__claude_ai_Claude_Docs__batch", "Batch · Claude Docs"),
            ("my-server.read_PDF", "Read PDF · my server"),
        ] {
            assert_eq!(plain(name).as_deref(), Some(want));
        }
        for name in [
            "Bash",
            "mcp__",
            "mcp__a",
            "./run.sh",
            "node v1.2.3",
            "a.b.c",
        ] {
            assert_eq!(plain(name), None, "{name}");
        }
        assert_eq!(own("usage_read"), "Read usage");
        assert_eq!(own("git_status"), "Git status");
    }
}
