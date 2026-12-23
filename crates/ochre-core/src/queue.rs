//! Messages that enter a thread's queue in other ways than a person sending one: a steer its
//! agent never read, a scheduled task's run of its own, an automatic compaction.

use crate::decide::decide;
use crate::model::*;
use crate::state::State;
use crate::{Command, CommandError, Decision, Event};

/// Tokens an idle conversation must hold before Ochre compacts it on its own.
pub const IDLE_COMPACTION_TOKENS: u64 = 200_000;

/// T3's `orchestratorMcpQuestionBlocksSend`.
pub fn question_blocks_send(thread: &ThreadId, requests: &[&RequestId]) -> String {
    let ids = requests
        .iter()
        .map(|r| r.as_str())
        .collect::<Vec<_>>()
        .join(" or ");
    format!(
        "Nothing was sent: thread {thread} is waiting on a question, and a message cannot reach it. Read the question with request_list, thread_id {thread}, request {ids}. Answer it with request_respond only when the answer follows from the user's instructions; otherwise ask the user. Never guess an answer."
    )
}

/// The questions `turn` waits on.
pub fn open_questions<'s>(state: &'s State, turn: &Turn) -> Vec<&'s RequestId> {
    state
        .pending_requests(Some(&turn.thread_id))
        .filter(|r| r.turn_id == turn.id && !r.by_message())
        .filter(|r| matches!(r.kind, RequestKind::Questions { .. }))
        .map(|r| &r.id)
        .collect()
}

/// A steer the agent never read becomes a message of its own, ahead of the queue: the same
/// message, moved out of the turn it was written into.
pub(crate) fn requeue_steer(
    state: &State,
    item_id: &ItemId,
    turn_id: &TurnId,
    notification: Option<Notification>,
    held: bool,
    now: Millis,
) -> Result<Decision, CommandError> {
    let item = state
        .items
        .get(item_id)
        .ok_or_else(|| CommandError::NotFound(format!("item {item_id}")))?;
    let (ItemKind::UserMessage { text } | ItemKind::NoticeMessage { text, .. }) = &item.kind else {
        return Err(CommandError::Invalid(format!(
            "item {item_id} is no message"
        )));
    };
    let first = state
        .turns_of(&item.thread_id)
        .filter(|t| t.waiting)
        .filter_map(|t| t.queue_order)
        .min()
        .unwrap_or(0)
        .min(0)
        - 1;
    let mut d = decide(
        state,
        &Command::SendMessage {
            thread_id: item.thread_id.clone(),
            turn_id: turn_id.clone(),
            item_id: item_id.clone(),
            text: text.clone(),
            scheduled_task_id: None,
            notification,
            selection: None,
            output_schema: None,
        },
        now,
    )?;
    for e in &mut d.events {
        if let Event::TurnUpserted { turn } = e
            && turn.id == *turn_id
        {
            if held && !turn.waiting {
                turn.waiting = true;
                turn.provider = None;
                turn.provider_instance = None;
            }
            if turn.waiting {
                turn.held |= held;
                turn.queue_order = Some(first);
            }
        }
    }
    if held {
        d.effects.clear();
        d.events.retain(|e| {
            matches!(e, Event::TurnUpserted { .. })
                || matches!(e, Event::ItemUpserted { item } if item.id == *item_id)
        });
    }
    Ok(d)
}

/// A scheduled task's run in a session of its own, behind the turn that runs now. It does not
/// join the hold another message is under while a run of the same schedule works: that one's
/// failure would otherwise skip every later one.
#[allow(clippy::too_many_arguments)]
pub(crate) fn queue_fresh_run(
    state: &State,
    thread_id: &ThreadId,
    turn_id: &TurnId,
    item_id: &ItemId,
    marker_id: &ItemId,
    text: &str,
    scheduled_task_id: &str,
    now: Millis,
) -> Result<Decision, CommandError> {
    let Some(running) = state.open_turn(thread_id) else {
        return Err(CommandError::Conflict(
            "no turn is running to queue behind".into(),
        ));
    };
    let same_task = running.scheduled_task_id.as_deref() == Some(scheduled_task_id);
    let mut d = decide(
        state,
        &Command::SendMessage {
            thread_id: thread_id.clone(),
            turn_id: turn_id.clone(),
            item_id: item_id.clone(),
            text: text.to_owned(),
            scheduled_task_id: Some(scheduled_task_id.to_owned()),
            notification: None,
            selection: None,
            output_schema: None,
        },
        now,
    )?;
    if same_task {
        for e in &mut d.events {
            if let Event::TurnUpserted { turn } = e {
                turn.held = false;
            }
        }
    }
    d.events.push(Event::ItemUpserted {
        item: Item {
            id: marker_id.clone(),
            thread_id: thread_id.clone(),
            turn_id: turn_id.clone(),
            kind: ItemKind::NewSession,
            created_at: now,
        },
    });
    Ok(d)
}

/// Whether the thread, idle since its context was measured at `measured_at`, should still be
/// compacted before its prompt cache expires (T3's `idleCompactionWindow`).
pub fn idle_compaction_due(
    state: &State,
    thread_id: &ThreadId,
    measured_at: Millis,
    now: Millis,
) -> bool {
    let Some(t) = state.threads.get(thread_id) else {
        return false;
    };
    let latest = state.turns_of(thread_id).max_by_key(|x| x.created_at);
    // Never compact a compaction.
    let compacted_last = latest.is_some_and(|x| {
        x.idle_compaction.is_some() || state.items_of(thread_id).any(|i| {
            i.turn_id == x.id
                && matches!(&i.kind, ItemKind::UserMessage { text } if text.trim() == "/compact")
        })
    });
    // The cache is the model's: on a newly picked one there is nothing warm to use.
    let same_model = latest
        .and_then(|x| x.selection.as_ref())
        .is_none_or(|s| s.provider == t.provider && s.model == t.model);
    !t.archived
        && t.is_listed()
        && t.shelf.settled_at.is_none()
        && !t.shelf.sleeping(now)
        && t.context.as_ref().is_some_and(|c| {
            c.at == measured_at
                && c.used >= IDLE_COMPACTION_TOKENS
                && c.cache_ttl_ms.is_some_and(|ttl| now < c.at + ttl as Millis)
        })
        && latest.is_some_and(|x| x.status == TurnStatus::Completed)
        && same_model
        && !compacted_last
        && state.pending_requests(Some(thread_id)).next().is_none()
        && state.activity(thread_id) == ThreadActivity::Idle
        && !state.turns_of(thread_id).any(|x| x.waiting)
}
