//! T3's side chats (`ThreadForkService`, `ContextHandoffService.makeSideChatContext`): a thread
//! forked beside its parent to ask questions while the parent keeps working. It shows none of
//! the parent's history; the agent gets the parent's activity as a digest in its first prompt.

use crate::model::*;
use crate::state::State;

/// The title the client gives a new side chat; the first message replaces it.
pub const SIDE_CHAT_TITLE: &str = "Side chat";

const CONTEXT_MAX_CHARS: usize = 8_000;

/// T3's `compactText`: whitespace folded, cut at `max` characters with "...".
fn compact_text(text: &str, max: usize) -> String {
    let compacted = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let units: Vec<u16> = compacted.encode_utf16().collect();
    if units.len() <= max {
        return compacted;
    }
    let mut end = max - 3;
    // Never cut a surrogate pair in half.
    if (0xd800..=0xdbff).contains(&units[end - 1]) {
        end -= 1;
    }
    format!("{}...", String::from_utf16_lossy(&units[..end]))
}

fn names_a_command(name: &str) -> bool {
    matches!(
        name,
        "Bash" | "BashOutput" | "PowerShell" | "command" | "command_execution"
    )
}

fn names_a_file_change(name: &str) -> bool {
    matches!(
        name,
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" | "file_change"
    )
}

/// T3's `summarizeDeltaItem`: one line for what a person would have seen the parent do.
pub fn summarize_item(item: &Item) -> Option<String> {
    match &item.kind {
        ItemKind::UserMessage { text } => Some(format!("- User: {}", compact_text(text, 240))),
        ItemKind::AssistantText { text } => {
            Some(format!("- Assistant: {}", compact_text(text, 240)))
        }
        ItemKind::ToolCall { name, input, .. } if names_a_command(name) => {
            let command = input
                .as_str()
                .or_else(|| input.get("command").and_then(|v| v.as_str()))
                .unwrap_or_default();
            Some(format!("- Command: {}", compact_text(command, 240)))
        }
        ItemKind::ToolCall { name, input, .. } if names_a_file_change(name) => {
            let path = input
                .as_str()
                .or_else(|| input.get("file_path").and_then(|v| v.as_str()))
                .or_else(|| input.get("notebook_path").and_then(|v| v.as_str()))
                .unwrap_or_default();
            Some(format!("- File change: {}", compact_text(path, 240)))
        }
        _ => None,
    }
}

/// T3's `makeSideChatContext`: the framing note, the parent's activity (oldest first, the
/// newest kept when the block would pass 8,000 characters) and how to read the parent live.
pub fn context_text(parent: &ThreadId, digest: &[String]) -> String {
    let framing = "You are in a side chat beside the main thread. The main thread may still be running in the same worktree. Answer the user's questions; do not continue or redo the main thread's task.";
    let header = "Main thread activity since this side chat's starting point:";
    let truncated = "- Earlier items truncated.";
    let footer = format!("Use thread_read on thread {parent} to see the main thread's live state.");
    let units = |s: &str| s.encode_utf16().count();
    // The cap covers the whole block, so the fixed lines are reserved before any digest line.
    let fixed = [framing, "", header, truncated, "", footer.as_str()].join("\n");
    let mut remaining = CONTEXT_MAX_CHARS as i64 - units(&fixed) as i64;
    let mut kept: Vec<&str> = Vec::new();
    let mut omitted = false;
    for line in digest.iter().rev() {
        let need = units(line) as i64 + 1;
        if need > remaining {
            omitted = true;
            break;
        }
        kept.push(line);
        remaining -= need;
    }
    kept.reverse();
    let mut lines: Vec<&str> = vec![framing];
    if !kept.is_empty() {
        lines.push("");
        lines.push(header);
        if omitted {
            lines.push(truncated);
        }
        lines.extend(kept);
    }
    lines.push("");
    lines.push(&footer);
    lines.join("\n")
}

/// The parent's items after the side chat's starting point, queued messages left out (they
/// have not reached the main thread yet).
pub fn digest_lines(state: &State, side: &SideChat) -> Vec<String> {
    let mut lines = Vec::new();
    for turn in state.turns_of(&side.parent_thread_id) {
        let after = side.source_turn_id.as_ref().is_none_or(|t| turn.id > *t);
        if !after || (turn.status == TurnStatus::Queued && turn.waiting) {
            continue;
        }
        lines.extend(
            state
                .items_of(&side.parent_thread_id)
                .filter(|i| i.turn_id == turn.id)
                .filter_map(summarize_item),
        );
    }
    lines
}

/// A slash command defers the context to the next message that sends a prompt.
pub fn delivers_context(message: &str) -> bool {
    !crate::handoff::is_slash_command(message)
}

/// The context block a side chat that has not had it yet puts ahead of `message`.
pub fn prompt_context(state: &State, thread: &Thread, message: &str) -> Option<String> {
    let side = thread.side_chat.as_ref()?;
    // A scheduled run in a session of its own leaves it for the conversation.
    if thread.conversation_aside().is_some() {
        return None;
    }
    if !side.context_pending || !delivers_context(message) {
        return None;
    }
    Some(context_text(
        &side.parent_thread_id,
        &digest_lines(state, side),
    ))
}

/// What the agent is sent for `message` when no history handoff leads: the context block, then
/// the message as T3's inline context frames it.
pub fn prompt_with_context(state: &State, thread: &Thread, message: &str) -> Option<String> {
    let context = prompt_context(state, thread, message)?;
    Some(crate::handoff::with_inline_context(&context, message))
}

/// The side chats of `parent`, then their nested subagents and the parent's own, parents
/// before children (T3's `liveDeletionCascadeIds`).
pub fn deletion_cascade(state: &State, parent: &ThreadId) -> Vec<ThreadId> {
    let mut queue = vec![parent.clone()];
    queue.extend(side_chats_of(state, parent));
    let mut i = 0;
    while i < queue.len() {
        let at = queue[i].clone();
        for t in state.threads.values() {
            let child_of = t
                .delegated_from
                .as_ref()
                .map(|d| &d.parent_thread_id)
                .or_else(|| t.provider_subagent.as_ref().map(|p| &p.parent_thread_id));
            if child_of == Some(&at) && !queue.contains(&t.id) {
                queue.push(t.id.clone());
            }
        }
        i += 1;
    }
    queue.remove(0);
    queue
}

/// The thread `t` hangs under: its side chat's parent, the thread that delegated it, or the one
/// whose provider subagent it is (T3's lineage parent for these three relationships).
pub fn child_parent(t: &Thread) -> Option<&ThreadId> {
    t.side_chat
        .as_ref()
        .map(|s| &s.parent_thread_id)
        .or_else(|| t.delegated_from.as_ref().map(|d| &d.parent_thread_id))
        .or_else(|| t.provider_subagent.as_ref().map(|p| &p.parent_thread_id))
}

/// Every side chat, delegated task and subagent under `root`, at any depth, nearest first (T3's
/// `childThreadInputsAtom` walk). Archived threads are left out.
pub fn descendants<'a>(
    threads: impl IntoIterator<Item = &'a Thread>,
    root: &ThreadId,
) -> Vec<&'a Thread> {
    let all: Vec<&Thread> = threads.into_iter().filter(|t| !t.archived).collect();
    let mut seen = vec![root.clone()];
    let mut out: Vec<&Thread> = Vec::new();
    let mut i = 0;
    while i < seen.len() {
        let at = seen[i].clone();
        for t in &all {
            if child_parent(t) == Some(&at) && !seen.contains(&t.id) {
                seen.push(t.id.clone());
                out.push(t);
            }
        }
        i += 1;
    }
    out
}

pub fn side_chats_of(state: &State, parent: &ThreadId) -> Vec<ThreadId> {
    state
        .threads
        .values()
        .filter(|t| {
            t.side_chat
                .as_ref()
                .is_some_and(|s| &s.parent_thread_id == parent)
        })
        .map(|t| t.id.clone())
        .collect()
}

/// The top of a fork chain: T3's `lineage.rootThreadId` for a thread forked from `id`.
pub fn root_of(state: &State, id: &ThreadId) -> ThreadId {
    let mut at = id.clone();
    for _ in 0..64 {
        let t = state.threads.get(&at);
        let up = t.and_then(|t| {
            t.side_chat
                .as_ref()
                .map(|s| s.parent_thread_id.clone())
                .or_else(|| t.forked_from.clone())
        });
        match up {
            Some(p) if state.threads.contains_key(&p) => at = p,
            _ => break,
        }
    }
    at
}

/// A tool call that only looks: a side chat that ran nothing else never touched the folder.
pub fn tool_may_touch_files(name: &str) -> bool {
    !matches!(
        name,
        "Read"
            | "NotebookRead"
            | "Grep"
            | "Glob"
            | "LS"
            | "WebSearch"
            | "WebFetch"
            | "file_search"
            | "web_search"
            | "TodoWrite"
    )
}

/// Whether `thread` is a subagent under `owner`, however deep, that is done with the folder they
/// share (T3 #49704). One that failed may have left a session behind that still writes there.
pub fn is_stopped_subagent_of(state: &State, thread: &Thread, owner: &ThreadId) -> bool {
    let turns_done = state.turns_of(&thread.id).all(|t| !t.status.is_open());
    let failed = state
        .turns_of(&thread.id)
        .last()
        .is_some_and(|t| matches!(t.status, TurnStatus::Failed { .. }));
    if !turns_done || failed || state.pending_requests(Some(&thread.id)).next().is_some() {
        return false;
    }
    let mut seen = std::collections::HashSet::new();
    let mut current = thread;
    while seen.insert(&current.id) {
        let parent = current
            .provider_subagent
            .as_ref()
            .map(|p| &p.parent_thread_id)
            .or_else(|| current.delegated_from.as_ref().map(|d| &d.parent_thread_id));
        match parent {
            Some(id) if id == owner => return true,
            Some(id) => match state.threads.get(id) {
                Some(next) => current = next,
                None => return false,
            },
            None => return false,
        }
    }
    false
}

/// T3's `CheckpointRestoreSafety` exception: an idle side chat that only answered questions
/// (no command, file change or other tool call) never touched the shared folder.
pub fn only_answered_questions(state: &State, thread: &Thread) -> bool {
    thread.side_chat.is_some()
        && state.open_turn(&thread.id).is_none()
        && !state.items_of(&thread.id).any(|i| match &i.kind {
            ItemKind::ToolCall { name, .. } => tool_may_touch_files(name),
            _ => false,
        })
}
