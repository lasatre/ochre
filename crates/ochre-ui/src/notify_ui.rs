//! Thread notifications (T3's `ThreadNotificationCoordinator.tsx` and `threadNotifications.ts`):
//! a sound, an in-app toast and a system toast when a thread finishes or needs you, and the
//! taskbar badge counting the system toasts not yet seen. The decisions live in
//! `ochre_engine::thread_notify`; this is what shows them.

use ochre_core::time::Instant;
use std::collections::{BTreeSet, HashMap, HashSet};

use ochre_core::{Event, ThreadId};
use ochre_i18n::{jsx, msg, t};
use ochre_wire::ThreadSummary;
use ochre_wire::thread_notify::{
    Gate, Kind, Need, NotificationMode, Observation, Seen, notification_tag,
};
use rune::Tx;

use crate::app::{AppState, Incoming};
use crate::fanout::ToastAction;
use crate::machines::{Badges, Place};
use crate::platform::{Cue, Platform};
use crate::view::now_millis;

/// What a notice becomes outside the window; replaced by a log in tests and headless runs.
pub(crate) trait Out {
    fn sound(&self, kind: Kind);
    /// A system toast. Its click sends `Incoming::OpenThread` back to the UI.
    fn toast(&self, toast: SystemToast, activate: Activation);
    fn badge(&self, count: usize);
    /// The toast of this tag has been seen to.
    fn close(&self, _tag: &str) {}
}

pub struct SystemToast {
    pub title: String,
    pub body: String,
    pub tag: String,
    /// A completion stays on screen long enough to be clicked (T3's `requireInteraction` on
    /// Windows).
    pub long: bool,
}

/// How a clicked system toast reaches the UI thread.
pub struct Activation {
    pub(crate) thread: ThreadId,
    pub(crate) sender: std::sync::mpsc::Sender<Incoming>,
    pub(crate) wake: rune::Waker,
}

impl Activation {
    /// `token` lets the window come to the front, on the desktops that ask for one.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn fire_with(&self, token: Option<String>) {
        if let Some(token) = token {
            let raise: Box<dyn FnOnce(&mut AppState) + Send> = Box::new(move |_| {
                if let Some(window) = crate::browser_ui::main_window() {
                    window.activate(token);
                }
            });
            let _ = self.sender.send(Incoming::Settings(raise));
            let _ = self.sender.send(Incoming::OpenRaised(self.thread.clone()));
            (self.wake)();
        } else {
            self.fire();
        }
    }

    pub fn fire(&self) {
        if self
            .sender
            .send(Incoming::OpenThread(self.thread.clone()))
            .is_ok()
        {
            (self.wake)();
        }
    }
}

/// A notification of a state no window shows, for the window to show.
#[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
pub(crate) struct Notice {
    pub(crate) heading: String,
    pub(crate) title: String,
    pub(crate) failed: bool,
    pub(crate) thread: ThreadId,
}

/// The thread notifier's state.
pub(crate) struct Notifier {
    /// The taskbar has one badge for all machines.
    badges: Badges,
    place: Place,
    gate: Gate<ThreadId>,
    previous: HashMap<ThreadId, Observation>,
    seen: HashMap<ThreadId, Seen>,
    /// Threads with a system toast the user has not looked at: the badge counts them.
    pending: BTreeSet<ThreadId>,
    started: Instant,
    out: Box<dyn Out>,
    /// Every thread has been looked at once, so later first sightings are new threads.
    baselined: bool,
}

impl Notifier {
    pub(crate) fn new(platform: std::sync::Arc<dyn Platform>) -> Self {
        Self::with_out(system(platform))
    }

    pub(crate) fn with_out(out: Box<dyn Out>) -> Self {
        Self {
            badges: Badges::default(),
            place: None,
            gate: Gate::new(),
            previous: HashMap::new(),
            seen: HashMap::new(),
            pending: BTreeSet::new(),
            started: Instant::now(),
            out,
            baselined: false,
        }
    }

    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    pub(crate) fn badges(&self) -> Badges {
        self.badges.clone()
    }

    /// Counts together with the notifiers that hold `badges`, for the machine at `place`.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    pub(crate) fn share(&mut self, badges: Badges, place: &Place) {
        self.badges = badges;
        self.place = place.clone();
    }

    pub(crate) fn show_badge(&self) {
        let mut badges = self.badges.borrow_mut();
        badges.insert(self.place.clone(), self.pending.len());
        self.out.badge(badges.values().sum());
    }

    /// Two machines can have a thread of the same id.
    fn tag(&self, id: &ThreadId) -> String {
        match &self.place {
            Some(key) => notification_tag(&ThreadId::from(format!("{key}/{id}").as_str())),
            None => notification_tag(id),
        }
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

/// T3's titles: a completion, or what the thread needs.
fn title(kind: Kind, need: Option<Need>) -> String {
    match (kind, need) {
        (Kind::Completion, _) => t!("Thread completed"),
        (_, Some(Need::Approval)) => t!("Approval needed"),
        (_, Some(Need::Limited)) => t!("Usage limit reached"),
        (_, Some(Need::Failed)) => t!("Thread failed"),
        (_, _) => t!("Input needed"),
    }
}

impl AppState {
    fn notifications_on(&self) -> bool {
        if self.host_can_be_away() && !self.outage.caught_up {
            return false;
        }
        self.settings.notification_mode != ochre_wire::thread_notify::NotificationMode::Off
            || self.settings.in_app_notifications
    }

    /// A page asks the person whether it may notify them, when they want notifications and have
    /// not said yet. Call it from a click or a key press.
    pub(crate) fn allow_toasts(&self) {
        if self.settings.notification_mode.has_desktop_notifications()
            && let Some(page) = self.page()
        {
            page.allow_toasts();
        }
    }

    /// Looks at every thread once so what already happened is never announced, and starts the
    /// notifier's picture of them.
    pub(crate) fn notify_baseline(&mut self) {
        let all = self.read_threads(true);
        let ids = all.iter().map(|s| s.thread.id.clone()).collect();
        self.notify_look(ids, all, true);
        self.notifier.baselined = true;
    }

    /// The threads a batch of committed events touched.
    pub(crate) fn notify_committed(&mut self, events: &[Event]) {
        if !self.notifications_on() {
            return;
        }
        if !self.notifier.baselined {
            self.notify_baseline();
        }
        // The window hears only of the shell's and the open thread's events; what happened to
        // every other thread arrives as its summary (`notify_summaries`). Here only deletions
        // are acted on.
        let gone: Vec<ThreadId> = events
            .iter()
            .filter_map(|event| match event {
                Event::ThreadDeleted { thread_id } => Some(thread_id.clone()),
                _ => None,
            })
            .collect();
        for id in &gone {
            self.notifier.previous.remove(id);
            self.notifier.seen.remove(id);
        }
        if !gone.is_empty() {
            let keep: HashSet<ThreadId> = self.notifier.previous.keys().cloned().collect();
            self.notifier.gate.retain(&keep);
        }
    }

    /// The host sent new summaries of these threads: each is looked at against what was seen.
    pub(crate) fn notify_summaries(&mut self, ids: Vec<ThreadId>) {
        if !self.notifications_on() {
            return;
        }
        if !self.notifier.baselined {
            self.notify_baseline();
        }
        self.notify_observe(ids, false);
    }

    /// The engine's update stream lagged: what was missed is looked at again, and the grace
    /// timers stop until then (T3's reconnect).
    pub(crate) fn notify_resync(&mut self) {
        if !self.notifications_on() {
            return;
        }
        self.notifier.gate.pause();
        let all = self.read_threads(true);
        let ids: Vec<ThreadId> = all.iter().map(|s| s.thread.id.clone()).collect();
        let live: HashSet<ThreadId> = ids.iter().cloned().collect();
        self.notifier.previous.retain(|id, _| live.contains(id));
        self.notifier.seen.retain(|id, _| live.contains(id));
        self.notifier.gate.retain(&live);
        self.notify_look(ids, all, false);
    }

    fn notify_observe(&mut self, ids: Vec<ThreadId>, quiet: bool) {
        let found = self.read_summaries(&ids);
        self.notify_look(ids, found, quiet);
    }

    /// Looks at `ids`, whose current summaries are `found` (a thread missing from it is gone).
    fn notify_look(&mut self, ids: Vec<ThreadId>, found: Vec<ThreadSummary>, quiet: bool) {
        let now = now_millis();
        let now_ms = self.notifier.now_ms();
        let found: HashMap<ThreadId, ThreadSummary> = found
            .into_iter()
            .map(|s| (s.thread.id.clone(), s))
            .collect();
        for id in ids {
            let Some(seen) = found.get(&id).and_then(|s| s.seen(now)) else {
                self.notifier.previous.remove(&id);
                self.notifier.seen.remove(&id);
                continue;
            };
            let prior = self.notifier.previous.get(&id).cloned();
            let kind = self.notifier.gate.observe(
                &id,
                prior.as_ref(),
                &seen.observation,
                seen.options,
                now_ms,
            );
            self.notifier
                .previous
                .insert(id.clone(), seen.observation.clone());
            self.notifier.seen.insert(id.clone(), seen);
            if let (Some(kind), false) = (kind, quiet) {
                self.notify_present(&id, kind);
            }
        }
    }

    /// Announces the wake completions whose grace has run out; returns when the next does.
    pub(crate) fn notify_tick(&mut self) -> Option<std::time::Duration> {
        if !self.notifications_on() {
            return None;
        }
        let now_ms = self.notifier.now_ms();
        for id in self.notifier.gate.due(now_ms) {
            self.notify_present(&id, Kind::Completion);
        }
        self.notifier
            .gate
            .next_due()
            .map(|due| std::time::Duration::from_millis(due.saturating_sub(now_ms) + 20))
    }

    fn notify_present(&mut self, id: &ThreadId, kind: Kind) {
        let Some(seen) = self.notifier.seen.get(id) else {
            return;
        };
        let (thread_title, need) = (seen.title.clone(), seen.need);
        // Finished turns stay quiet when only what needs the user should tell; the in-app notice
        // is a setting of its own.
        let quiet = kind == Kind::Completion && self.settings.notifications_only_when_needed;
        let mode = if quiet {
            NotificationMode::Off
        } else {
            self.settings.notification_mode
        };
        let heading = title(kind, need);
        if mode.has_sound() {
            self.notifier.out.sound(kind);
        }
        if self.settings.in_app_notifications
            && self.window_focused
            && (!self.front || self.selected.as_ref() != Some(id))
        {
            let failed = kind == Kind::Input && need == Some(Need::Failed);
            if !self.front {
                self.notices.push(Notice {
                    heading,
                    title: thread_title,
                    failed,
                    thread: id.clone(),
                });
                return;
            }
            self.toast_with(
                heading,
                Some(thread_title),
                failed,
                vec![(t!("Open thread"), ToastAction::OpenThread(id.clone()))],
            );
            return;
        }
        if !mode.has_desktop_notifications() || self.window_focused {
            return;
        }
        self.notifier.pending.insert(id.clone());
        self.notifier.out.toast(
            SystemToast {
                title: heading,
                // It shows over whatever is shared, and the system may keep it in a list.
                body: match self.settings.broadcast_mode {
                    true => crate::broadcast::APP.to_owned(),
                    false => on_machine(self.machine_name.as_deref(), &thread_title),
                },
                tag: self.notifier.tag(id),
                long: kind == Kind::Completion,
            },
            Activation {
                thread: id.clone(),
                sender: self.sender.clone(),
                wake: self.wake.clone(),
            },
        );
        self.notifier.show_badge();
    }

    /// A notification of the machine at `place`, which is not in front.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    pub(crate) fn show_notice(&mut self, place: Place, notice: Notice) {
        let name = self.name_of(&place);
        self.toast_with(
            notice.heading,
            Some(on_machine(Some(&name), &notice.title)),
            notice.failed,
            vec![(
                t!("Open thread"),
                ToastAction::OpenThreadOn(place, notice.thread),
            )],
        );
    }

    /// Opening a thread dismisses its in-app toasts and its share of the badge.
    pub(crate) fn notify_thread_opened(&mut self, id: &ThreadId) {
        self.toasts.retain(|toast| {
            !toast
                .actions
                .iter()
                .any(|(_, a)| *a == ToastAction::OpenThread(id.clone()))
        });
        if self.notifier.pending.remove(id) {
            self.notifier.out.close(&self.notifier.tag(id));
            self.notifier.show_badge();
        }
    }

    /// The window gained or lost focus. Gaining it clears the badge (T3's clear on focus).
    pub(crate) fn notify_focus_changed(&mut self, focused: bool) {
        self.toasts_focus_changed(focused);
        self.parked_focus_changed(focused);
        // What was edited elsewhere meanwhile (T3 refreshes on focus too).
        if focused {
            self.refresh_git(false);
        }
    }

    /// The same for a state the window does not show, whose toasts wait until it does.
    pub(crate) fn parked_focus_changed(&mut self, focused: bool) {
        self.window_focused = focused;
        if focused && !self.notifier.pending.is_empty() {
            self.notifier.pending.clear();
            self.notifier.show_badge();
        }
    }

    /// A clicked system toast: the window comes forward on that thread.
    pub(crate) fn notify_activated(&mut self, id: ThreadId, tx: &mut Tx) {
        if let Some(window) = crate::browser_ui::main_window() {
            window.focus();
        }
        self.select_thread(id, tx);
    }

    /// Turning notifications off forgets what was pending and clears the badge.
    pub(crate) fn notify_settings_changed(&mut self) {
        if !self.notifications_on() {
            self.notifier.gate.clear();
            self.notifier.previous.clear();
            self.notifier.seen.clear();
            self.notifier.baselined = false;
        }
        if !self.settings.notification_mode.has_desktop_notifications()
            && !self.notifier.pending.is_empty()
        {
            self.notifier.pending.clear();
            self.notifier.show_badge();
        }
    }
}

/// A thread's title, after the machine it is on when that is not this computer.
fn on_machine(machine: Option<&str>, title: &str) -> String {
    match machine {
        Some(machine) => format!("{machine} · {title}"),
        None => title.to_owned(),
    }
}

// ---- Outputs -------------------------------------------------------------------------------

/// The real outputs, or a log file when `OCHRE_NOTIFY_LOG` names one (debug builds): headless
/// checks must not play sounds or pop toasts on the desktop they run on.
fn system(platform: std::sync::Arc<dyn Platform>) -> Box<dyn Out> {
    #[cfg(debug_assertions)]
    if let Some(path) = platform.env("OCHRE_NOTIFY_LOG") {
        return Box::new(LogOut(platform, std::path::PathBuf::from(path)));
    }
    Box::new(SystemOut(platform))
}

#[cfg(debug_assertions)]
struct LogOut(std::sync::Arc<dyn Platform>, std::path::PathBuf);

#[cfg(debug_assertions)]
impl LogOut {
    fn line(&self, value: serde_json::Value) {
        let _ = self.0.append(&self.1, format!("{value}\n").as_bytes());
    }
}

#[cfg(debug_assertions)]
impl Out for LogOut {
    fn sound(&self, kind: Kind) {
        self.line(serde_json::json!({ "sound": format!("{kind:?}") }));
    }

    fn toast(&self, toast: SystemToast, activate: Activation) {
        self.line(serde_json::json!({
            "toast": { "title": toast.title, "body": toast.body, "tag": toast.tag, "long": toast.long },
            "thread": activate.thread.to_string(),
        }));
        if self.0.env("OCHRE_NOTIFY_CLICK").is_some() {
            activate.fire();
        }
    }

    fn badge(&self, count: usize) {
        self.line(serde_json::json!({ "badge": count }));
    }
}

struct SystemOut(std::sync::Arc<dyn Platform>);

impl Out for SystemOut {
    fn sound(&self, kind: Kind) {
        self.0.notify_sound(if kind == Kind::Input {
            Cue::Input
        } else {
            Cue::Completion
        });
    }

    fn toast(&self, toast: SystemToast, activate: Activation) {
        self.0.toast(toast, activate);
    }

    fn badge(&self, count: usize) {
        if let Some(browser) = self.0.browser() {
            browser.badge(count);
        }
        let state = rune::Taskbar::new().badge(
            u32::try_from(count).unwrap_or(u32::MAX),
            t!("{count} threads with new notifications", count = count),
        );
        if let Some(window) = crate::browser_ui::main_window() {
            window.set_taskbar(state);
        }
        self.0.badge(count);
    }

    fn close(&self, tag: &str) {
        self.0.close_toast(tag);
    }
}

/// The settings page's labels (T3's `NOTIFICATION_MODE_LABELS`).
pub(crate) fn mode_label(mode: ochre_wire::thread_notify::NotificationMode) -> String {
    use ochre_wire::thread_notify::NotificationMode as M;
    match mode {
        M::Off => msg!(
            "Off",
            context = "notification setting, no notifications or sound"
        )
        .text(),
        M::Notifications => msg!("Notifications only").text(),
        M::Sound => msg!("Sound only").text(),
        M::NotificationsAndSound => msg!("Notifications with sound").text(),
    }
}

/// The in-app toggle's description (a `<T>` block in T3).
pub(crate) fn in_app_description() -> String {
    jsx!(
        "Show a toast when another thread finishes, fails, or needs input or approval while this app has focus."
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Record(Arc<Mutex<Vec<String>>>);

    impl Out for Record {
        fn sound(&self, kind: Kind) {
            self.0.lock().unwrap().push(format!("sound {kind:?}"));
        }
        fn toast(&self, toast: SystemToast, _: Activation) {
            self.0
                .lock()
                .unwrap()
                .push(format!("toast {}", toast.title));
        }
        fn badge(&self, count: usize) {
            self.0.lock().unwrap().push(format!("badge {count}"));
        }
    }

    #[test]
    fn focusing_the_window_or_opening_a_thread_clears_its_share_of_the_badge() {
        let record = Record::default();
        let mut state = crate::browser_ui::tests::state();
        *state.notifier = Notifier::with_out(Box::new(record.clone()));
        let (a, b) = (ThreadId::from("a"), ThreadId::from("b"));
        state.notifier.pending.extend([a.clone(), b]);
        state.window_focused = false;
        state.notify_thread_opened(&a);
        assert_eq!(state.notifier.pending.len(), 1);
        state.notify_focus_changed(true);
        assert!(state.notifier.pending.is_empty() && state.window_focused);
        assert_eq!(*record.0.lock().unwrap(), ["badge 1", "badge 0"]);
        // Nothing pending: focusing says nothing.
        state.notify_focus_changed(false);
        state.notify_focus_changed(true);
        assert_eq!(record.0.lock().unwrap().len(), 2);
    }

    #[test]
    fn finished_turns_stay_quiet_when_only_what_needs_the_user_should_tell() {
        let record = Record::default();
        let mut state = crate::browser_ui::tests::state();
        *state.notifier = Notifier::with_out(Box::new(record.clone()));
        state.window_focused = false;
        state.settings.notification_mode = NotificationMode::NotificationsAndSound;
        let id = ThreadId::from("a");
        let seen = |need| Seen {
            title: "Fix it".into(),
            need,
            observation: Observation::default(),
            options: Default::default(),
        };
        let said = |state: &mut AppState, kind, need| {
            state.notifier.seen.insert(id.clone(), seen(need));
            record.0.lock().unwrap().clear();
            state.notify_present(&id, kind);
            let lines = record.0.lock().unwrap().clone();
            lines
                .into_iter()
                .filter(|l| !l.starts_with("badge"))
                .count()
        };
        assert_eq!(said(&mut state, Kind::Completion, None), 2);
        state.settings.notifications_only_when_needed = true;
        assert_eq!(said(&mut state, Kind::Completion, None), 0);
        for need in [Need::Approval, Need::Input, Need::Failed] {
            assert_eq!(said(&mut state, Kind::Input, Some(need)), 2);
        }
    }

    #[test]
    fn a_system_notification_does_not_name_the_thread_while_broadcasting() {
        #[derive(Clone, Default)]
        struct Bodies(Arc<Mutex<Vec<String>>>);
        impl Out for Bodies {
            fn sound(&self, _: Kind) {}
            fn toast(&self, toast: SystemToast, _: Activation) {
                self.0.lock().unwrap().push(toast.body);
            }
            fn badge(&self, _: usize) {}
        }
        let bodies = Bodies::default();
        let mut state = crate::browser_ui::tests::state();
        *state.notifier = Notifier::with_out(Box::new(bodies.clone()));
        state.window_focused = false;
        state.settings.notification_mode = NotificationMode::NotificationsAndSound;
        let id = ThreadId::from("a");
        for on in [false, true] {
            state.settings.broadcast_mode = on;
            state.notifier.seen.insert(
                id.clone(),
                Seen {
                    title: "Pay ada@example.org".into(),
                    need: None,
                    observation: Observation::default(),
                    options: Default::default(),
                },
            );
            state.notify_present(&id, Kind::Completion);
        }
        assert_eq!(*bodies.0.lock().unwrap(), ["Pay ada@example.org", "Ochre"]);
    }

    #[test]
    fn titles_follow_the_need() {
        assert_eq!(title(Kind::Completion, None), "Thread completed");
        assert_eq!(title(Kind::Input, Some(Need::Approval)), "Approval needed");
        assert_eq!(
            title(Kind::Input, Some(Need::Limited)),
            "Usage limit reached"
        );
        assert_eq!(title(Kind::Input, Some(Need::Failed)), "Thread failed");
        assert_eq!(title(Kind::Input, Some(Need::Input)), "Input needed");
    }
}
