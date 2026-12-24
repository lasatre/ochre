//! T3's `merge_back` context transfers and `thread.mark-unread`, for the outside-agent tools
//! (`t3_thread_transfer`, `t3_thread_organize`): what a fork or side chat did is handed to the
//! thread it came from with that thread's next prompt, and a thread can be marked unread.
//! Everything here is pure; the decider records and the engine sends.

use crate::event::CommandError;
use crate::handoff::{self, HistoricalMessage};
use crate::model::*;
use crate::state::State;

/// A merge-back or fork source in T3's words: the latest stable turn, a turn, or the turn a
/// checkpoint belongs to.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SourcePoint {
    LatestStable,
    #[serde(rename = "run")]
    Turn {
        turn_id: TurnId,
    },
    Checkpoint {
        checkpoint_id: String,
    },
}

impl SourcePoint {
    pub fn label(&self) -> &'static str {
        match self {
            SourcePoint::LatestStable => "latest_stable",
            SourcePoint::Turn { .. } => "run",
            SourcePoint::Checkpoint { .. } => "checkpoint",
        }
    }
}

/// T3's `runForSourcePoint`: the turn a source point names in `thread`.
pub fn turn_for_point<'s>(
    state: &'s State,
    thread: &ThreadId,
    point: &SourcePoint,
) -> Option<&'s Turn> {
    match point {
        SourcePoint::LatestStable => state
            .turns_of(thread)
            .filter(|t| t.status == TurnStatus::Completed)
            .max_by(|a, b| a.id.cmp(&b.id)),
        SourcePoint::Turn { turn_id } => state.turns_of(thread).find(|t| t.id == *turn_id),
        SourcePoint::Checkpoint {
            checkpoint_id: name,
        } => state.turns_of(thread).find(|t| {
            [&t.checkpoint_before, &t.checkpoint_after]
                .into_iter()
                .flatten()
                .any(|c| c.ref_name == *name || c.commit == *name)
        }),
    }
}

/// T3's `thread.merge_back` refusals and the merge it records on `target`. `source` must be a
/// fork or a side chat of `target`.
pub fn merge_back(
    state: &State,
    source: &ThreadId,
    target: &ThreadId,
    point: &SourcePoint,
    now: Millis,
) -> Result<Thread, CommandError> {
    let missing = |id: &ThreadId| CommandError::NotFound(format!("thread {id}"));
    let src = state.threads.get(source).ok_or_else(|| missing(source))?;
    let dst = state.threads.get(target).ok_or_else(|| missing(target))?;
    let base = if src.forked_from.as_ref() == Some(target) {
        src.track.fork_base.clone()
    } else if let Some(side) = src
        .side_chat
        .as_ref()
        .filter(|s| s.parent_thread_id == *target)
    {
        side.source_turn_id.clone()
    } else {
        return Err(CommandError::Invalid(format!(
            "Thread {source} is not a fork of {target}."
        )));
    };
    if dst.archived {
        return Err(CommandError::Invalid(format!(
            "Thread {target} is archived or deleted."
        )));
    }
    // Queued turns cannot take the merged context, and a pending one would block the
    // thread's ordinary messages.
    if state.turns_of(target).any(|t| t.status.is_open()) {
        return Err(CommandError::Conflict(
            "Finish or stop the target thread's active work and clear its queue before merging back."
                .into(),
        ));
    }
    if dst
        .track
        .merges
        .iter()
        .any(|m| m.status == MergeStatus::Pending && m.source_thread_id != *source)
    {
        return Err(CommandError::Conflict(format!(
            "Thread {target} already has pending context from another side chat or fork. Send a message there first."
        )));
    }
    let turn = turn_for_point(state, source, point).ok_or_else(|| {
        CommandError::Invalid(format!(
            "No stable source run was found for merge-back source {}.",
            point.label()
        ))
    })?;
    if turn.status != TurnStatus::Completed {
        return Err(CommandError::Invalid(format!(
            "Merge-back source run {} is {}; only provider-finished runs are supported.",
            turn.id,
            status_word(&turn.status)
        )));
    }
    let mut dst = dst.clone();
    for merge in dst.track.merges.iter_mut() {
        if merge.status == MergeStatus::Pending && merge.source_thread_id == *source {
            merge.status = MergeStatus::Superseded;
        }
    }
    dst.track.merges.push(ContextMerge {
        id: format!("merge:{source}:{target}:{now}"),
        source_thread_id: source.clone(),
        source_turn_id: turn.id.clone(),
        base_turn_id: base,
        status: MergeStatus::Pending,
        created_at: now,
        consumed_at: None,
    });
    Ok(dst)
}

fn status_word(status: &TurnStatus) -> &'static str {
    match status {
        TurnStatus::Queued => "queued",
        TurnStatus::Running => "running",
        TurnStatus::Completed => "completed",
        TurnStatus::Interrupted => "interrupted",
        TurnStatus::Failed { .. } => "failed",
    }
}

/// The messages a merge carries: the source's own turns after where it branched, up to the
/// merge's turn.
fn merged_messages(state: &State, merge: &ContextMerge) -> Vec<HistoricalMessage> {
    let turns: Vec<&Turn> = state
        .turns_of(&merge.source_thread_id)
        .filter(|t| {
            t.id <= merge.source_turn_id
                && merge.base_turn_id.as_ref().is_none_or(|base| t.id > *base)
        })
        .collect();
    state
        .items_of(&merge.source_thread_id)
        .filter_map(|item| {
            let turn = turns.iter().find(|t| t.id == item.turn_id)?;
            handoff::historical_message(item, turn)
        })
        .collect()
}

/// The pending merges of `thread` as the context its next prompt carries (T3's
/// `fork_delta_summary` handoff), and the merges that went into it. `None` when none is
/// pending or `message` is a slash command, which leaves them for the next message.
pub fn prompt_context(
    state: &State,
    thread: &Thread,
    message: &str,
) -> Option<(String, Vec<String>)> {
    if handoff::is_slash_command(message) || thread.conversation_aside().is_some() {
        return None;
    }
    let pending: Vec<&ContextMerge> = thread
        .track
        .merges
        .iter()
        .filter(|m| m.status == MergeStatus::Pending)
        .collect();
    if pending.is_empty() {
        return None;
    }
    let mut seen = std::collections::HashSet::new();
    let messages: Vec<HistoricalMessage> = pending
        .iter()
        .flat_map(|m| merged_messages(state, m))
        .filter(|m| seen.insert(m.item_id.clone()))
        .collect();
    let coverage = pending
        .iter()
        .map(|m| {
            format!(
                "Context handoff (merge_back / fork_delta_summary):\nFrom thread {}, after where it branched from this thread. Recover history with thread_read on that thread.",
                m.source_thread_id
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let budget = handoff::handoff_budget(
        handoff::token_cap(),
        message,
        thread.context.as_ref(),
        0,
        None,
    );
    let selected = handoff::select_history(&messages, &coverage, 0, &[], budget);
    Some((
        handoff::render_history(&selected.messages, &selected.context),
        pending.iter().map(|m| m.id.clone()).collect(),
    ))
}

/// The merges a started turn consumed.
pub fn consume(thread: &mut Thread, ids: &[String], now: Millis) {
    for merge in thread.track.merges.iter_mut() {
        if merge.status == MergeStatus::Pending && ids.contains(&merge.id) {
            merge.status = MergeStatus::Consumed;
            merge.consumed_at = Some(now);
        }
    }
}

/// When the thread's latest completed turn ended.
pub fn latest_completed_at(state: &State, thread: &ThreadId) -> Option<Millis> {
    state
        .turns_of(thread)
        .filter(|t| t.status == TurnStatus::Completed)
        .filter_map(|t| t.ended_at)
        .max()
}

/// T3's unread: a turn completed after the user last looked.
pub fn is_unread(state: &State, thread: &Thread) -> bool {
    thread
        .track
        .visited_at
        .zip(latest_completed_at(state, &thread.id))
        .is_some_and(|(visited, completed)| completed > visited)
}

/// The title of the timeline row a delivered merge leaves (T3's context handoff row).
pub const MERGED_TITLE: &str = "Context handoff";

/// T3's `hasUnseenRunFailure`: the latest turn failed after the user last looked. A thread that
/// was never visited (imported) has nothing to date it against, so it stays quiet as for unread.
pub fn has_unseen_failure(state: &State, thread: &Thread) -> bool {
    let Some(visited) = thread.track.visited_at else {
        return false;
    };
    state
        .turns_of(&thread.id)
        .max_by_key(|t| (t.created_at, t.id.clone()))
        .filter(|t| matches!(t.status, TurnStatus::Failed { .. }))
        .is_some_and(|t| t.ended_at.unwrap_or(t.created_at) > visited)
}

/// T3's early wake for a snoozed thread: any pending approval, a question asked after the
/// snooze, or a turn that failed after it.
pub fn raised_hand(s: &State, t: &Thread) -> Option<Millis> {
    let snooze = t.shelf.snooze.as_ref()?;
    let since = snooze.at;
    let after = |at: Millis| since.is_none_or(|s| at > s);
    // A child asking counts too (T3's `pendingSubagentRequest`): its approvals and questions
    // wake the parent just as its own would.
    let family: Vec<ThreadId> = std::iter::once(t.id.clone())
        .chain(
            crate::side_chat::descendants(s.threads.values(), &t.id)
                .into_iter()
                .map(|c| c.id.clone()),
        )
        .collect();
    let mut woke = family
        .iter()
        .flat_map(|id| s.pending_requests(Some(id)))
        .filter(|r| match r.kind {
            RequestKind::ToolApproval { .. } => true,
            RequestKind::Questions { .. } => after(r.created_at),
        })
        .map(|r| r.created_at)
        .max();
    if let Some(turn) = s.turns_of(&t.id).max_by_key(|turn| turn.created_at)
        && matches!(turn.status, TurnStatus::Failed { .. })
        && let Some(ended) = turn.ended_at
        && after(ended)
    {
        woke = woke.max(Some(ended));
    }
    woke
}

/// T3's `thread.mark-unread`: the visit moves to just before the latest completed turn.
pub fn mark_unread(state: &State, thread: &Thread) -> Result<Thread, CommandError> {
    let completed = latest_completed_at(state, &thread.id).ok_or_else(|| {
        CommandError::Invalid(format!(
            "Thread {} has no completed run to mark unread.",
            thread.id
        ))
    })?;
    let mut t = thread.clone();
    t.track.visited_at = Some(completed - 1);
    Ok(t)
}

/// Whether `thread` still holds only history imported from another app: every turn is a finished
/// message exchange nobody ran through a provider here, and its items are plain messages.
pub fn is_untouched_import(state: &State, thread: &ThreadId) -> bool {
    let turns_ok = state.turns_of(thread).all(|t| {
        t.status == TurnStatus::Completed
            && !t.waiting
            && t.provider_cursor.is_none()
            && t.checkpoint_before.is_none()
            && t.checkpoint_after.is_none()
            && t.provider.is_none()
            && t.selection.is_none()
            && t.scheduled_task_id.is_none()
            && t.notification.is_none()
            && t.idle_compaction.is_none()
    });
    turns_ok
        && state.items_of(thread).all(|i| {
            matches!(
                i.kind,
                ItemKind::UserMessage { .. }
                    | ItemKind::AssistantText { .. }
                    | ItemKind::Notice { .. }
                    | ItemKind::McpSignIn { .. }
                    | ItemKind::NoticeMessage { .. }
            )
        })
        && state.pending_requests(Some(thread)).next().is_none()
}
