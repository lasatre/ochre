//! A scheduled task's run in a session of its own, in a thread people also talk in. The run never
//! sees the thread's conversation and the conversation goes on where it was: the next message
//! that is not such a run returns to it (T3's `conversationProviderThread`).

use crate::handoff;
use crate::model::*;
use crate::state::State;
use std::collections::HashSet;

/// The turn ran in the session the thread is in now, as far as runs of their own go.
pub(crate) fn in_session(t: &Thread, turn: &Turn) -> bool {
    turn.own_session == t.set_aside.is_some()
}

/// `run` takes a session of its own from `boundary` on. A run that follows another leaves the
/// conversation that one set aside where it is.
pub(crate) fn begin(
    state: &State,
    t: &mut Thread,
    run: &TurnId,
    task: Option<&str>,
    boundary: Option<TurnId>,
    now: Millis,
) {
    let mut aside = t
        .set_aside
        .take()
        .or_else(|| replaced(state, t).map(Box::new))
        .unwrap_or_else(|| {
            Box::new(SetAside {
                empty: !has_conversation(state, t, run, task),
                provider_session_id: t.provider_session_id.take(),
                provider_resume_at: t.provider_resume_at.take(),
                provider_fork: t.provider_fork,
                parked_sessions: std::mem::take(&mut t.parked_sessions),
                context_boundary: t.context_boundary.take(),
                recover_context: t.recover_context,
                pending_context: t.pending_context,
                context: t.context.take(),
                goal: t.goal.take(),
                ..Default::default()
            })
        });
    aside.since = now;
    if aside.empty {
        // Nothing returns to it.
        aside.provider_session_id = None;
        aside.provider_resume_at = None;
    }
    t.set_aside = Some(aside);
    t.provider_session_id = None;
    t.provider_resume_at = None;
    t.provider_fork = false;
    t.parked_sessions.clear();
    t.context_boundary = boundary;
    t.recover_context = false;
    t.pending_context = None;
    t.context = None;
    t.goal = None;
}

/// Back to the conversation, for a message that continues it. `false` when the thread is in it
/// already, or has none but its schedule's latest run.
pub(crate) fn go_back(state: &State, t: &mut Thread) -> bool {
    let aside = match &t.set_aside {
        Some(aside) => (**aside).clone(),
        None => match replaced(state, t) {
            Some(aside) => aside,
            None => return false,
        },
    };
    if aside.empty {
        return false;
    }
    restore(t, aside);
    true
}

/// Out of the run's session for good: another provider takes the thread, or the run is removed.
pub(crate) fn leave(state: &State, t: &mut Thread) -> bool {
    if go_back(state, t) {
        return true;
    }
    let Some(aside) = t.set_aside.take() else {
        return false;
    };
    restore(t, *aside);
    t.recover_context = state
        .turns_of(&t.id)
        .any(|x| !x.status.is_open() && handoff::in_context(t, &x.id));
    true
}

/// The turn that opened the session of its own the thread is in.
pub(crate) fn run_start(state: &State, t: &Thread) -> Option<TurnId> {
    let old = t.set_aside.is_none();
    if old {
        replaced(state, t)?;
    }
    state
        .turns_of(&t.id)
        .find(|x| handoff::in_context(t, &x.id) && (old || x.own_session))
        .map(|x| x.id.clone())
}

fn restore(t: &mut Thread, aside: SetAside) {
    t.set_aside = None;
    t.provider_session_id = aside.provider_session_id;
    t.provider_resume_at = aside.provider_resume_at;
    t.provider_fork = aside.provider_fork;
    t.parked_sessions = aside.parked_sessions;
    t.context_boundary = aside.context_boundary;
    t.recover_context = aside.recover_context;
    t.pending_context = aside.pending_context;
    t.context = aside.context;
    t.goal = aside.goal;
}

/// The thread as its conversation has it, for branching from it.
pub(crate) fn conversation(state: &State, t: &Thread) -> Thread {
    let mut t = t.clone();
    go_back(state, &mut t);
    t
}

/// Whether the message of `turn` goes on in the run's session: what that session set off itself
/// reports to it. Anything else belongs to the conversation.
pub(crate) fn stays(state: &State, t: &Thread, turn: &Turn, text: &str) -> bool {
    let Some(since) = t
        .set_aside
        .as_deref()
        .map(|a| a.since)
        .or_else(|| replaced(state, t).map(|a| a.since))
    else {
        return true;
    };
    if turn.continuation || text.trim() == handoff::AUTO_RESUME_PROMPT {
        return true;
    }
    // A task's result goes to the session that delegated it, below; its question to the current one.
    let result = |n: &&Notification| n.task.is_some() && n.outcome != crate::task_news::QUESTION;
    if let Some(news) = turn.notification.as_ref().filter(|n| !result(n)) {
        return watched_since(t, news).is_none_or(|at| at >= since);
    }
    state
        .threads
        .values()
        .filter(|c| {
            c.delegated_from
                .as_ref()
                .is_some_and(|d| d.parent_thread_id == t.id)
        })
        .find(|c| c.track.task.wakes.contains(&turn.id))
        .is_some_and(|c| c.created_at >= since)
}

/// When the thread began to watch the pull request a notification is about.
fn watched_since(t: &Thread, news: &Notification) -> Option<Millis> {
    let about = news.pull_requests.first()?;
    let link = t.pull_requests.iter().find(|l| {
        l.number == about.number && l.host == about.host && l.repository == about.repository
    })?;
    let watch = link.watch.as_ref().or(link.ended_watch.as_ref())?;
    Some(watch.started_at)
}

/// Somebody talked in the thread, or it still has to be handed what it came from. The run that
/// opened the thread for its own schedule does not count.
fn has_conversation(state: &State, t: &Thread, run: &TurnId, task: Option<&str>) -> bool {
    let turns: Vec<&Turn> = state
        .turns_of(&t.id)
        .filter(|x| &x.id != run && !x.waiting && !x.own_session)
        .filter(|x| handoff::in_context(t, &x.id))
        .collect();
    let opened_by_task = turns.len() == 1
        && task.is_some()
        && turns[0].scheduled_task_id.as_deref() == task
        && state.turns_of(&t.id).next().map(|x| &x.id) == Some(&turns[0].id);
    (!turns.is_empty() && !opened_by_task)
        || t.pending_context.is_some()
        || t.provider_fork
        || t.side_chat.as_ref().is_some_and(|s| s.context_pending)
        || (turns.is_empty() && t.provider_session_id.is_some())
}

fn session_marks(state: &State, t: &Thread) -> HashSet<TurnId> {
    state
        .items_of(&t.id)
        .filter(|i| matches!(i.kind, ItemKind::NewSession))
        .map(|i| i.turn_id.clone())
        .collect()
}

/// What providers may be shown of the thread's turns through `through`: those after the last
/// `/clear` in them. A scheduled run's fresh session clears nothing.
pub(crate) fn cleared_before(state: &State, t: &Thread, through: &TurnId) -> Option<TurnId> {
    let marks = session_marks(state, t);
    let clear = state
        .turns_of(&t.id)
        .filter(|x| &x.id <= through && x.scheduled_task_id.is_none() && marks.contains(&x.id))
        .last()?;
    state
        .turns_of(&t.id)
        .filter(|x| x.id < clear.id)
        .last()
        .map(|x| x.id.clone())
}

/// Before conversations were set aside, a scheduled run's fresh session replaced the thread's as
/// `/clear` does. When only such runs came since, the conversation is found again, though its
/// session is not: the next prompt carries it as "Recovered context". Once somebody talked in
/// the run's session, that is the conversation.
fn replaced(state: &State, t: &Thread) -> Option<SetAside> {
    let boundary = t.context_boundary.as_ref()?;
    if t.set_aside.is_some() {
        return None;
    }
    let since: Vec<&Turn> = state
        .turns_of(&t.id)
        .filter(|x| x.id > *boundary && !x.waiting)
        .collect();
    let first = *since.first()?;
    // A fork's copies say nothing of its own session.
    if first.scheduled_task_id.is_none()
        || t.track.fork_base.as_ref().is_some_and(|b| first.id <= *b)
    {
        return None;
    }
    let marks = session_marks(state, t);
    let by_schedule = |x: &Turn| x.scheduled_task_id.is_some() && marks.contains(&x.id);
    let automatic = |x: &&Turn| {
        !x.own_session
            && (by_schedule(x)
                || x.notification.is_some()
                || x.continuation
                || x.idle_compaction.is_some())
    };
    if !by_schedule(first) || !since.iter().all(automatic) {
        return None;
    }
    let cleared = cleared_before(state, t, boundary);
    let mut talk = state.turns_of(&t.id).filter(|x| {
        x.id <= *boundary && cleared.as_ref().is_none_or(|c| x.id > *c) && !by_schedule(x)
    });
    let empty = match (talk.next(), talk.next()) {
        (None, _) => true,
        (Some(only), None) => only.scheduled_task_id == first.scheduled_task_id,
        _ => false,
    };
    Some(SetAside {
        since: first.created_at,
        empty,
        context_boundary: cleared,
        recover_context: !empty,
        ..Default::default()
    })
}
