//! When a thread is worth telling the user about (T3's `ThreadNotificationCoordinator.logic.ts`):
//! the gate that turns a thread's successive states into at most one "input needed" or
//! "completed" notice each, and what a thread's state is made of. Pure: time comes in as a
//! number, so the 5 s grace for background-wake completions needs no timers here.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use ochre_core::{Millis, RequestKind, Shelf, State, ThreadId, TurnStatus};
use serde::{Deserialize, Serialize};

/// A final wake can start right after a progress wake, so a wake's completion waits this long
/// for one (matches the push relay's completion confirmation in T3).
pub const RELEASED_COMPLETION_GRACE_MS: u64 = 5_000;

/// T3's `notificationMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotificationMode {
    #[default]
    Off,
    Notifications,
    Sound,
    NotificationsAndSound,
}

impl NotificationMode {
    pub const ALL: [Self; 4] = [
        Self::Off,
        Self::Notifications,
        Self::Sound,
        Self::NotificationsAndSound,
    ];

    pub fn has_sound(self) -> bool {
        matches!(self, Self::Sound | Self::NotificationsAndSound)
    }

    pub fn has_desktop_notifications(self) -> bool {
        matches!(self, Self::Notifications | Self::NotificationsAndSound)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Input,
    Completion,
}

/// One look at a thread.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Observation {
    /// Status and request key, or status and turn without a request, while the thread needs
    /// attention.
    pub attention: Option<String>,
    /// The pending request's id, when it has one; `None` whenever `attention` is.
    pub request_id: Option<String>,
    /// The thread is idle and its latest turn completed.
    pub settled: bool,
    /// When the latest turn completed, if it did.
    pub completed_at: Option<Millis>,
    /// The latest turn answers a background-work wake.
    pub background_wake: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub archived: bool,
    /// The user stopped the run, or it is a child thread: never a completion notice.
    pub quiet: bool,
    pub snoozed: bool,
}

/// T3's `isSnoozedForNotification`: a completion that landed during the snooze stays
/// suppressed even when its update is processed after the wake.
pub fn is_snoozed_for_notification(
    shelf: &Shelf,
    completed_at: Option<Millis>,
    now: Millis,
) -> bool {
    if shelf.sleeping(now) {
        return true;
    }
    let Some(completed_at) = completed_at else {
        return false;
    };
    let snoozed_at = shelf.snooze.as_ref().and_then(|s| s.at);
    if snoozed_at.is_some_and(|at| completed_at < at) {
        return false;
    }
    shelf.sleeping(completed_at)
}

#[derive(Debug)]
pub struct Gate<K> {
    /// The newest completion already notified, or deliberately skipped.
    handled: HashMap<K, Millis>,
    /// Wake completions waiting out the grace: (completion time, when it is due; `None` while
    /// paused).
    releases: HashMap<K, (Millis, Option<u64>)>,
    /// Attention keys with a request id seen since the thread last stopped needing attention.
    attended: HashMap<K, HashSet<String>>,
}

impl<K> Default for Gate<K> {
    fn default() -> Self {
        Self {
            handled: HashMap::new(),
            releases: HashMap::new(),
            attended: HashMap::new(),
        }
    }
}

impl<K: Clone + Eq + Hash> Gate<K> {
    pub fn new() -> Self {
        Self::default()
    }

    fn release(&mut self, key: &K, at: Millis, now: u64) {
        self.releases
            .insert(key.clone(), (at, Some(now + RELEASED_COMPLETION_GRACE_MS)));
    }

    fn skip(&mut self, key: &K, at: Option<Millis>) {
        if let Some(at) = at
            && at > self.handled.get(key).copied().unwrap_or(Millis::MIN)
        {
            self.handled.insert(key.clone(), at);
        }
    }

    fn attend(&mut self, key: &K, prior: Option<&Observation>, next: &Observation) -> bool {
        let Some(attention) = &next.attention else {
            self.attended.remove(key);
            return false;
        };
        if next.request_id.is_none() {
            return prior.and_then(|p| p.attention.as_ref()) != Some(attention);
        }
        let seen = self.attended.entry(key.clone()).or_default();
        seen.insert(attention.clone())
    }

    /// Looks at a thread's new state at `now` (milliseconds on any steady clock). Returns the
    /// notice to show now. A wake's completion comes later from [`Gate::due`].
    pub fn observe(
        &mut self,
        key: &K,
        prior: Option<&Observation>,
        next: &Observation,
        options: Options,
        now: u64,
    ) -> Option<Kind> {
        // The grace survives updates that keep the wake's completion; anything else cancels it.
        let silenced = options.archived || options.quiet || options.snoozed;
        if let Some((at, due)) = self.releases.get(key).copied()
            && Some(at) == next.completed_at
            && !silenced
        {
            if due.is_none() {
                self.release(key, at, now);
            }
            return None;
        }
        self.releases.remove(key);
        // The first sighting, archived or snoozed threads, and stopped or silent runs never
        // notify completion.
        if prior.is_none() || silenced {
            self.skip(key, next.completed_at);
        }
        let fresh = self.attend(key, prior, next);
        if prior.is_none() || options.archived {
            return None;
        }
        if fresh {
            return Some(Kind::Input);
        }
        let at = next.completed_at?;
        if !next.settled || at <= self.handled.get(key).copied().unwrap_or(Millis::MIN) {
            return None;
        }
        if next.background_wake {
            self.release(key, at, now);
            return None;
        }
        self.handled.insert(key.clone(), at);
        Some(Kind::Completion)
    }

    /// The wake completions whose grace has run out at `now`.
    pub fn due(&mut self, now: u64) -> Vec<K> {
        let due: Vec<K> = self
            .releases
            .iter()
            .filter(|(_, (_, due))| due.is_some_and(|d| d <= now))
            .map(|(k, _)| k.clone())
            .collect();
        for key in &due {
            if let Some((at, _)) = self.releases.remove(key) {
                self.handled.insert(key.clone(), at);
            }
        }
        due
    }

    /// When the next grace ends, to wake for.
    pub fn next_due(&self) -> Option<u64> {
        self.releases.values().filter_map(|(_, due)| *due).min()
    }

    /// Stops grace timers while the view of the threads is stale; the next observation restarts
    /// or drops them.
    pub fn pause(&mut self) {
        for (_, due) in self.releases.values_mut() {
            *due = None;
        }
    }

    /// Forgets threads that left.
    pub fn retain(&mut self, keys: &HashSet<K>) {
        self.handled.retain(|k, _| keys.contains(k));
        self.releases.retain(|k, _| keys.contains(k));
        self.attended.retain(|k, _| keys.contains(k));
    }

    pub fn clear(&mut self) {
        self.handled.clear();
        self.releases.clear();
        self.attended.clear();
    }
}

/// What a thread needs, for the notice's title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    Approval,
    Input,
    Limited,
    Failed,
}

/// A thread as the notifier sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub observation: Observation,
    pub need: Option<Need>,
    pub options: Options,
    pub title: String,
}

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
            background_wake: last.is_some_and(|t| t.notification.is_some()),
        },
        need,
        options: Options {
            archived: thread.archived,
            quiet: last.is_some_and(|t| t.status == TurnStatus::Interrupted),
            snoozed: is_snoozed_for_notification(&thread.shelf, completed_at, now),
        },
        title: thread.title.clone(),
    })
}

/// T3's `threadNotificationTag`: Windows drops toasts with a long tag, so the key is hashed to
/// 16 hex digits (FNV-1a, 64 bit).
pub fn notification_tag(thread_id: &ThreadId) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in format!("local:{thread_id}").bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ochre_core::Snooze;

    const WORKING: Observation = Observation {
        attention: None,
        request_id: None,
        settled: false,
        completed_at: None,
        background_wake: false,
    };

    fn completed(at: Millis) -> Observation {
        Observation {
            settled: true,
            completed_at: Some(at),
            ..WORKING
        }
    }

    fn waking() -> Observation {
        Observation {
            background_wake: true,
            ..WORKING
        }
    }

    fn woke(at: Millis) -> Observation {
        Observation {
            background_wake: true,
            ..completed(at)
        }
    }

    const VISIBLE: Options = Options {
        archived: false,
        quiet: false,
        snoozed: false,
    };
    const SNOOZED: Options = Options {
        snoozed: true,
        ..VISIBLE
    };

    /// T3's test harness: observations in sequence on a clock the test moves.
    struct Harness {
        gate: Gate<&'static str>,
        prior: Option<Observation>,
        now: u64,
        notices: Vec<Kind>,
    }

    impl Harness {
        fn new() -> Self {
            Self {
                gate: Gate::new(),
                prior: None,
                now: 0,
                notices: vec![],
            }
        }

        fn observe(&mut self, next: Observation) {
            self.observe_with(next, VISIBLE);
        }

        fn observe_with(&mut self, next: Observation, options: Options) {
            let notice =
                self.gate
                    .observe(&"thread", self.prior.as_ref(), &next, options, self.now);
            self.notices.extend(notice);
            self.prior = Some(next);
        }

        fn advance(&mut self, ms: u64) {
            self.now += ms;
            let due = self.gate.due(self.now);
            self.notices.extend(due.iter().map(|_| Kind::Completion));
        }
    }

    use Kind::{Completion, Input};

    #[test]
    fn skips_a_completion_seen_while_snoozed_but_still_notifies_attention() {
        let mut h = Harness::new();
        h.observe(WORKING);
        h.observe_with(completed(1), SNOOZED);
        h.observe(completed(1));
        assert!(h.notices.is_empty());
        h.observe_with(
            Observation {
                attention: Some("run-2:approval".into()),
                ..WORKING
            },
            SNOOZED,
        );
        assert_eq!(h.notices, [Input]);
    }

    #[test]
    fn notifies_a_completion_immediately_and_only_once() {
        let mut h = Harness::new();
        h.observe(WORKING);
        h.observe(completed(1));
        assert_eq!(h.notices, [Completion]);
        h.observe(completed(1));
        h.observe(WORKING);
        h.observe(completed(1));
        assert_eq!(h.notices.len(), 1);
    }

    #[test]
    fn notifies_each_newer_completion_immediately() {
        let mut h = Harness::new();
        h.observe(WORKING);
        h.observe(completed(1));
        h.observe(WORKING);
        h.observe(completed(2));
        assert_eq!(h.notices, [Completion, Completion]);
        h.observe(completed(1));
        assert_eq!(h.notices.len(), 2);
    }

    #[test]
    fn notifies_each_attention_once_per_stretch_and_still_the_subsequent_completion() {
        let mut h = Harness::new();
        h.observe(WORKING);
        let attention = Observation {
            attention: Some("run-1:approval:a".into()),
            request_id: Some("a".into()),
            ..WORKING
        };
        h.observe(attention.clone());
        assert_eq!(h.notices, [Input]);
        h.observe(attention.clone());
        assert_eq!(h.notices.len(), 1);
        h.observe(Observation {
            attention: Some("run-1:approval:b".into()),
            request_id: Some("b".into()),
            ..WORKING
        });
        h.observe(attention.clone());
        assert_eq!(h.notices.len(), 2);
        h.observe(WORKING);
        h.observe(attention.clone());
        assert_eq!(h.notices.len(), 3);
        let subagent = Observation {
            attention: Some("run-1:approval:".into()),
            request_id: None,
            ..WORKING
        };
        h.observe(subagent.clone());
        h.observe(attention.clone());
        h.observe(subagent);
        assert_eq!(h.notices.len(), 5);
        h.observe(WORKING);
        h.observe(completed(1));
        assert_eq!(h.notices, [Input, Input, Input, Input, Input, Completion]);
    }

    #[test]
    fn does_not_replay_a_completion_after_attention_resolves() {
        let mut h = Harness::new();
        h.observe(WORKING);
        h.observe(completed(1));
        h.observe(Observation {
            attention: Some("run-1:limited".into()),
            ..WORKING
        });
        h.observe(completed(1));
        assert_eq!(h.notices, [Completion, Input]);
    }

    #[test]
    fn never_notifies_existing_archived_or_stopped_completions_even_when_unarchived() {
        let mut h = Harness::new();
        h.observe(completed(1));
        h.observe(WORKING);
        h.observe_with(
            completed(2),
            Options {
                quiet: true,
                ..VISIBLE
            },
        );
        h.observe(completed(2));
        h.observe(WORKING);
        h.observe_with(
            completed(3),
            Options {
                archived: true,
                ..VISIBLE
            },
        );
        h.observe(completed(3));
        assert!(h.notices.is_empty());
        h.observe(WORKING);
        h.observe(completed(4));
        assert_eq!(h.notices, [Completion]);
    }

    #[test]
    fn forgets_handled_completions_when_a_thread_is_removed_or_the_gate_is_cleared() {
        for reset in [
            (|g: &mut Gate<&'static str>| g.retain(&HashSet::new())) as fn(&mut Gate<_>),
            |g| g.clear(),
        ] {
            let mut h = Harness::new();
            h.observe(completed(1));
            reset(&mut h.gate);
            let n = h.gate.observe(&"thread", None, &WORKING, VISIBLE, 0);
            assert_eq!(n, None);
            let n = h
                .gate
                .observe(&"thread", Some(&WORKING), &completed(1), VISIBLE, 0);
            assert_eq!(n, Some(Completion));
        }
    }

    #[test]
    fn waits_out_the_grace_before_notifying_a_wakes_completion_and_a_final_wake_replaces_it() {
        let mut h = Harness::new();
        h.observe(WORKING);
        h.observe(completed(1));
        // Held until the monitor left, or completing after it already had.
        h.observe(waking());
        h.observe(woke(2));
        assert_eq!(h.notices.len(), 1);
        h.observe(WORKING);
        h.advance(RELEASED_COMPLETION_GRACE_MS);
        assert_eq!(h.notices.len(), 1);
        h.observe(completed(3));
        h.advance(RELEASED_COMPLETION_GRACE_MS);
        assert_eq!(h.notices, [Completion, Completion]);
    }

    #[test]
    fn notifies_a_wakes_completion_once_after_the_grace_when_no_run_follows_even_across_a_pause() {
        let mut h = Harness::new();
        h.observe(waking());
        h.observe(woke(1));
        assert_eq!(h.gate.next_due(), Some(RELEASED_COMPLETION_GRACE_MS));
        h.gate.pause();
        assert_eq!(h.gate.next_due(), None);
        h.advance(RELEASED_COMPLETION_GRACE_MS);
        assert!(h.notices.is_empty());
        h.observe(woke(1));
        h.advance(RELEASED_COMPLETION_GRACE_MS - 1);
        h.observe(woke(1));
        assert!(h.notices.is_empty());
        h.advance(1);
        assert_eq!(h.notices, [Completion]);
        h.observe(woke(1));
        h.advance(RELEASED_COMPLETION_GRACE_MS);
        assert_eq!(h.notices.len(), 1);
    }

    #[test]
    fn drops_a_pending_wake_completion_when_the_thread_is_snoozed() {
        let mut h = Harness::new();
        h.observe(waking());
        h.observe(woke(1));
        h.observe_with(woke(1), SNOOZED);
        h.advance(RELEASED_COMPLETION_GRACE_MS);
        assert!(h.notices.is_empty());
    }

    #[test]
    fn drops_a_pending_wake_completion_when_the_thread_is_removed_or_the_gate_is_cleared() {
        for reset in [
            (|g: &mut Gate<&'static str>| g.retain(&HashSet::new())) as fn(&mut Gate<_>),
            |g| g.clear(),
        ] {
            let mut h = Harness::new();
            h.observe(waking());
            h.observe(woke(1));
            reset(&mut h.gate);
            h.advance(RELEASED_COMPLETION_GRACE_MS);
            assert!(h.notices.is_empty());
        }
    }

    #[test]
    fn a_completion_during_a_snooze_stays_suppressed_after_the_wake() {
        let snoozed_at = 11_000;
        let wake_at = 12_000;
        let shelf = Shelf {
            snooze: Some(Snooze {
                until: Some(wake_at),
                at: Some(snoozed_at),
            }),
            ..Shelf::default()
        };
        let later = wake_at + 60_000;
        // During the snooze, processed after the wake.
        assert!(is_snoozed_for_notification(
            &shelf,
            Some(wake_at - 1),
            later
        ));
        // Before the snooze began.
        assert!(!is_snoozed_for_notification(
            &shelf,
            Some(snoozed_at - 1),
            later
        ));
        // After the wake.
        assert!(!is_snoozed_for_notification(
            &shelf,
            Some(wake_at + 1),
            later
        ));
        // Still asleep now, with or without a completion.
        assert!(is_snoozed_for_notification(&shelf, None, wake_at - 5));
        assert!(!is_snoozed_for_notification(&Shelf::default(), Some(1), 2));
    }

    #[test]
    fn tags_are_sixteen_hex_digits_of_fnv_1a() {
        // FNV-1a 64 of "local:t1", checked against the algorithm by hand below.
        let tag = notification_tag(&ThreadId::from("t1"));
        assert_eq!(tag.len(), 16);
        assert!(tag.bytes().all(|b| b.is_ascii_hexdigit()));
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for b in b"local:t1" {
            hash = (hash ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        assert_eq!(tag, format!("{hash:016x}"));
        assert_ne!(tag, notification_tag(&ThreadId::from("t2")));
    }
}
