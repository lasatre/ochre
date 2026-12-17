//! T3's automatic settlement (`ThreadSettlementService`): a thread whose pull request merged or
//! closed, or that has been inactive for the configured days, moves to Settled on its own.

use std::path::Path;
use std::time::Duration;

use ochre_core::{Millis, Thread, ThreadId, TurnStatus};

use super::{Ochre, ShelfAction, provider};
use crate::github::PrState;

const DAY_MS: Millis = 86_400_000;
const SWEEP_EVERY: Duration = Duration::from_secs(300);

impl Ochre {
    /// Starts the settlement sweep: every five minutes, and on demand after settings change.
    pub(crate) fn start_settle_schedule(&self) {
        let ochre = self.clone();
        self.inner.runtime.spawn(async move {
            let mut every = tokio::time::interval(SWEEP_EVERY);
            loop {
                every.tick().await;
                ochre.settle_sweep().await;
            }
        });
    }

    pub(crate) fn settle_soon(&self) {
        let ochre = self.clone();
        self.inner
            .runtime
            .spawn(async move { ochre.settle_sweep().await });
    }

    /// Settles every thread T3 would settle now.
    pub(crate) async fn settle_sweep(&self) {
        let now = provider::now_ms();
        let candidates: Vec<(Thread, Millis, Option<String>)> = self.read(|s| {
            s.threads
                .values()
                .filter(|t| {
                    // T3's `isAutoSettlementCandidate`.
                    !t.archived
                        && t.shelf.settled_at.is_none()
                        && t.shelf.unsettled_at.is_none()
                        && t.shelf.pin.is_none()
                        && !t.shelf.never_auto_settle
                        // A snoozed thread only waits out inactivity: its pull request can still
                        // settle it (T3 #58669).
                        && s.pending_requests(Some(&t.id)).next().is_none()
                        && !s.turns_of(&t.id).any(|x| x.status.is_open())
                        // Settling ends a watch, which would drop a reviewer's later comments.
                        && !t.pull_requests.iter().any(|l| l.watch.is_some())
                })
                .map(|t| {
                    let activity = s
                        .turns_of(&t.id)
                        .flat_map(|x| [Some(x.created_at), x.started_at, x.ended_at])
                        .flatten()
                        .chain([t.created_at])
                        .max()
                        .unwrap_or(t.created_at);
                    let latest_message = s
                        .turns_of(&t.id)
                        .filter(|x| !matches!(x.status, TurnStatus::Queued))
                        .map(|x| x.created_at)
                        .max()
                        .unwrap_or(t.created_at);
                    (t.clone(), activity.max(latest_message), s.thread_cwd(&t.id))
                })
                .collect()
        });
        for (thread, activity, cwd) in candidates {
            let settings = self.settings_for(&thread.project_id);
            let pr = match (&thread.worktree, cwd) {
                // A thread's pull request is its own worktree branch's.
                (Some(w), Some(cwd)) if !w.branch.is_empty() => {
                    let (env, cwd, branch) = (
                        self.forge_env(Path::new(&cwd)),
                        cwd.clone(),
                        w.branch.clone(),
                    );
                    tokio::task::spawn_blocking(move || {
                        super::source_control::lookup_pr(&env, Path::new(&cwd), &branch, false)
                            .ok()
                            .flatten()
                    })
                    .await
                    .ok()
                    .flatten()
                }
                _ => None,
            };
            let anchor = activity.max(
                thread
                    .shelf
                    .snooze
                    .as_ref()
                    .and_then(|z| z.until)
                    .filter(|u| *u <= now)
                    .unwrap_or(0),
            );
            let settle = settles(
                &settings,
                pr.as_ref().map(|p| (p.state, p.closed_at)),
                Timing {
                    activity,
                    anchor,
                    snoozed_at: thread
                        .shelf
                        .sleeping(now)
                        .then(|| thread.shelf.snooze.as_ref().and_then(|z| z.at).unwrap_or(0)),
                    now,
                },
            );
            if settle && self.unchanged_since(&thread.id, thread.updated_at) {
                let _ = self.shelve(&thread.id, ShelfAction::Settle).await;
            }
        }
    }

    /// T3 refuses automatic settlement when the thread changed since it was checked.
    fn unchanged_since(&self, id: &ThreadId, updated_at: Millis) -> bool {
        self.read(|s| {
            s.threads
                .get(id)
                .is_some_and(|t| t.updated_at == updated_at && t.shelf.settled_at.is_none())
        })
    }
}

fn inactive(settings: &crate::settings::Settings, anchor: Millis, now: Millis) -> bool {
    settings
        .auto_settle_after_days
        .is_some_and(|days| anchor < now - days as Millis * DAY_MS)
}

struct Timing {
    activity: Millis,
    /// Inactivity counts from here: activity, or a snooze that woke.
    anchor: Millis,
    /// Set while the thread is snoozed: when the snooze began.
    snoozed_at: Option<Millis>,
    now: Millis,
}

/// Whether the thread settles: its pull request merged or closed after the work, or it sat
/// inactive. Snooze defers inactivity only, and a pull request that finished before the
/// snooze began is not news (T3 #58669).
fn settles(
    settings: &crate::settings::Settings,
    pr: Option<(PrState, Option<Millis>)>,
    t: Timing,
) -> bool {
    let sleeping = t.snoozed_at.is_some();
    let inactive_now = !sleeping && inactive(settings, t.anchor, t.now);
    let pr_anchor = t.activity.max(t.snoozed_at.unwrap_or(0));
    match pr {
        // An open pull request: only inactivity can settle it.
        Some((PrState::Open, _)) => !settings.auto_settle_keep_prs && inactive_now,
        Some((state, closed_at)) => {
            let by_pr = closed_at.is_none_or(|at| at >= pr_anchor)
                && (state == PrState::Closed
                    || (state == PrState::Merged && settings.auto_settle_on_merge));
            by_pr || (!settings.auto_settle_keep_prs && inactive_now)
        }
        None => inactive_now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    fn timing(snoozed_at: Option<Millis>) -> Timing {
        Timing {
            activity: 1_000,
            anchor: 1_000,
            snoozed_at,
            now: 100 * DAY_MS,
        }
    }

    #[test]
    fn a_merge_after_the_work_settles() {
        let s = Settings {
            auto_settle_after_days: None,
            ..Settings::default()
        };
        assert!(settles(
            &s,
            Some((PrState::Merged, Some(2_000))),
            timing(None)
        ));
        assert!(!settles(
            &s,
            Some((PrState::Merged, Some(500))),
            timing(None)
        ));
        assert!(!settles(&s, Some((PrState::Open, None)), timing(Some(0))));
    }

    #[test]
    fn a_snoozed_thread_settles_on_a_merge_after_the_snooze_only() {
        let s = Settings::default();
        let merged = |at| Some((PrState::Merged, Some(at)));
        assert!(settles(&s, merged(5_000), timing(Some(3_000))));
        assert!(
            !settles(&s, merged(2_000), timing(Some(3_000))),
            "merged before the snooze"
        );
        assert!(
            !settles(&s, None, timing(Some(3_000))),
            "inactivity waits for the snooze to end"
        );
    }
}
