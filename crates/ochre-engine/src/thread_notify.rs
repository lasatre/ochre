//! When a thread is worth telling the user about (T3's `ThreadNotificationCoordinator.logic.ts`):
//! the gate that turns a thread's successive states into at most one "input needed" or
//! "completed" notice each, and what a thread's state is made of. Pure: time comes in as a
//! number, so the 5 s grace for background-wake completions needs no timers here.

use ochre_core::{Millis, RequestKind, State, ThreadId, TurnStatus};
pub use ochre_wire::thread_notify::*;

/// Reads a thread's state: `None` for a thread nobody is told about (a child: a delegated
/// task, a provider's subagent or a side chat), as T3 skips threads shown under a parent.
pub fn see(state: &State, thread_id: &ThreadId, now: Millis) -> Option<Seen> {
    let thread = state.threads.get(thread_id)?;
    if !thread.is_listed() {
        return None;
    }
    let last = state.turns_of(thread_id).last();
    let open = state.open_turn(thread_id).is_some();
    let request = state.pending_requests(Some(thread_id)).next();
    let (need, attention, request_id) = if let Some(request) = request {
        let (need, name) = match request.kind {
            RequestKind::ToolApproval { .. } => (Need::Approval, "approval"),
            RequestKind::Questions { .. } => (Need::Input, "input"),
        };
        (
            Some(need),
            Some(format!("{name}:{}", request.id)),
            Some(request.id.to_string()),
        )
    } else if !open && thread.usage_limit.is_some() {
        let turn = last.map(|t| t.id.to_string()).unwrap_or_default();
        (Some(Need::Limited), Some(format!("{turn}:limited")), None)
    } else if !open && let Some(t) = last.filter(|t| matches!(t.status, TurnStatus::Failed { .. }))
    {
        (Some(Need::Failed), Some(format!("{}:failed", t.id)), None)
    } else {
        (None, None, None)
    };
    let completed =
        !open && need.is_none() && last.is_some_and(|t| t.status == TurnStatus::Completed);
    let completed_at = last.filter(|_| completed).and_then(|t| t.ended_at);
    Some(Seen {
        observation: Observation {
            attention,
            request_id,
            settled: completed,
            completed_at,
            background_wake: last.is_some_and(|t| {
                // As in T3, the turn that takes a delegated task's result ends as any other.
                t.notification.as_ref().is_some_and(|n| n.task.is_none())
            }),
        },
        need,
        options: Options {
            archived: thread.archived,
            // A stopped run, or a scheduled check that said nothing (T3's `latestRunQuiet`): no
            // completion alert.
            quiet: last.is_some_and(|t| {
                t.status == TurnStatus::Interrupted
                    || crate::scheduled_tasks::is_quiet_run(state, t)
            }),
            snoozed: is_snoozed_for_notification(&thread.shelf, completed_at, now),
        },
        title: thread.title.clone(),
    })
}
