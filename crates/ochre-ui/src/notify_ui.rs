//! Thread notifications (T3's `ThreadNotificationCoordinator.tsx` and `threadNotifications.ts`):
//! a sound, an in-app toast and a system toast when a thread finishes or needs you, and the
//! taskbar badge counting the system toasts not yet seen. The decisions live in
//! `ochre_engine::thread_notify`; this is what shows them.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Instant;

use ochre_core::{Event, ThreadId};
use ochre_engine::thread_notify::{Gate, Kind, Need, Observation, Seen, notification_tag, see};
use ochre_i18n::{jsx, msg, t};
use rune::Tx;

use crate::app::{AppState, Incoming};
use crate::fanout::ToastAction;
use crate::view::now_millis;

/// The sounds, T3's own files (`apps/web/src/assets/notification-*.mp3`, MIT).
const COMPLETION_SOUND: &[u8] = include_bytes!("../assets/sounds/notification-completion.mp3");
const INPUT_SOUND: &[u8] = include_bytes!("../assets/sounds/notification-input.mp3");

/// What a notice becomes outside the window; replaced by a log in tests and headless runs.
pub(crate) trait Out {
    fn sound(&self, kind: Kind);
    /// A system toast. Its click sends `Incoming::OpenThread` back to the UI.
    fn toast(&self, toast: SystemToast, activate: Activation);
    fn badge(&self, count: usize);
}

pub(crate) struct SystemToast {
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) tag: String,
    /// A completion stays on screen long enough to be clicked (T3's `requireInteraction` on
    /// Windows).
    pub(crate) long: bool,
}

/// How a clicked system toast reaches the UI thread.
pub(crate) struct Activation {
    pub(crate) thread: ThreadId,
    pub(crate) sender: std::sync::mpsc::Sender<Incoming>,
    pub(crate) wake: rune::Waker,
}

impl Activation {
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "only Windows has system toasts")
    )]
    fn fire(&self) {
        if self
            .sender
            .send(Incoming::OpenThread(self.thread.clone()))
            .is_ok()
        {
            (self.wake)();
        }
    }
}

/// The thread notifier's state.
pub(crate) struct Notifier {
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
    pub(crate) fn new() -> Self {
        Self::with_out(system())
    }

    pub(crate) fn with_out(out: Box<dyn Out>) -> Self {
        Self {
            gate: Gate::new(),
            previous: HashMap::new(),
            seen: HashMap::new(),
            pending: BTreeSet::new(),
            started: Instant::now(),
            out,
            baselined: false,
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
        self.settings.notification_mode != ochre_engine::thread_notify::NotificationMode::Off
            || self.settings.in_app_notifications
    }

    /// Looks at every thread once so what already happened is never announced, and starts the
    /// notifier's picture of them.
    pub(crate) fn notify_baseline(&mut self) {
        let ids: Vec<ThreadId> = self.ochre.read(|s| s.threads.keys().cloned().collect());
        self.notify_observe(ids, true);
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
        let mut touched: Vec<ThreadId> = Vec::new();
        let mut gone: Vec<ThreadId> = Vec::new();
        for event in events {
            let id = match event {
                Event::ThreadUpserted { thread } => &thread.id,
                Event::TurnUpserted { turn } => &turn.thread_id,
                Event::RequestUpserted { request } => &request.thread_id,
                Event::TurnsRemoved { thread_id, .. } => thread_id,
                Event::ThreadDeleted { thread_id } => {
                    gone.push(thread_id.clone());
                    continue;
                }
                _ => continue,
            };
            if !touched.contains(id) {
                touched.push(id.clone());
            }
        }
        for id in &gone {
            self.notifier.previous.remove(id);
            self.notifier.seen.remove(id);
        }
        if !gone.is_empty() {
            let keep: HashSet<ThreadId> = self.notifier.previous.keys().cloned().collect();
            self.notifier.gate.retain(&keep);
        }
        self.notify_observe(touched, false);
    }

    /// The engine's update stream lagged: what was missed is looked at again, and the grace
    /// timers stop until then (T3's reconnect).
    pub(crate) fn notify_resync(&mut self) {
        if !self.notifications_on() {
            return;
        }
        self.notifier.gate.pause();
        let ids: Vec<ThreadId> = self.ochre.read(|s| s.threads.keys().cloned().collect());
        let live: HashSet<ThreadId> = ids.iter().cloned().collect();
        self.notifier.previous.retain(|id, _| live.contains(id));
        self.notifier.seen.retain(|id, _| live.contains(id));
        self.notifier.gate.retain(&live);
        self.notify_observe(ids, false);
    }

    fn notify_observe(&mut self, ids: Vec<ThreadId>, quiet: bool) {
        let now = now_millis();
        let now_ms = self.notifier.now_ms();
        for id in ids {
            let Some(seen) = self.ochre.read(|s| see(s, &id, now)) else {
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
        let mode = self.settings.notification_mode;
        let heading = title(kind, need);
        if mode.has_sound() {
            self.notifier.out.sound(kind);
        }
        if self.settings.in_app_notifications
            && self.window_focused
            && self.selected.as_ref() != Some(id)
        {
            let failed = kind == Kind::Input && need == Some(Need::Failed);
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
                body: thread_title,
                tag: notification_tag(id),
                long: kind == Kind::Completion,
            },
            Activation {
                thread: id.clone(),
                sender: self.sender.clone(),
                wake: self.wake.clone(),
            },
        );
        self.notifier.out.badge(self.notifier.pending.len());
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
            self.notifier.out.badge(self.notifier.pending.len());
        }
    }

    /// The window gained or lost focus. Gaining it clears the badge (T3's clear on focus).
    pub(crate) fn notify_focus_changed(&mut self, focused: bool) {
        self.window_focused = focused;
        self.toasts_focus_changed(focused);
        if focused && !self.notifier.pending.is_empty() {
            self.notifier.pending.clear();
            self.notifier.out.badge(0);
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
            self.notifier.out.badge(0);
        }
    }
}

// ---- Outputs -------------------------------------------------------------------------------

/// The real outputs, or a log file when `OCHRE_NOTIFY_LOG` names one (debug builds): headless
/// checks must not play sounds or pop toasts on the desktop they run on.
fn system() -> Box<dyn Out> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("OCHRE_NOTIFY_LOG") {
        return Box::new(LogOut(std::path::PathBuf::from(path)));
    }
    Box::new(SystemOut)
}

#[cfg(debug_assertions)]
struct LogOut(std::path::PathBuf);

#[cfg(debug_assertions)]
impl LogOut {
    fn line(&self, value: serde_json::Value) {
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.0)
        {
            let _ = writeln!(file, "{value}");
        }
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
        if std::env::var_os("OCHRE_NOTIFY_CLICK").is_some() {
            activate.fire();
        }
    }

    fn badge(&self, count: usize) {
        self.line(serde_json::json!({ "badge": count }));
    }
}

struct SystemOut;

impl Out for SystemOut {
    fn sound(&self, kind: Kind) {
        sound::play(kind);
    }

    fn toast(&self, toast: SystemToast, activate: Activation) {
        #[cfg(windows)]
        windows_toast(toast, activate);
        #[cfg(not(windows))]
        let _ = (toast, activate);
    }

    fn badge(&self, count: usize) {
        let state = rune::Taskbar::new().badge(
            u32::try_from(count).unwrap_or(u32::MAX),
            t!("{count} threads with new notifications", count = count),
        );
        if let Some(window) = crate::browser_ui::main_window() {
            window.set_taskbar(state);
        }
    }
}

/// The identity a toast comes from: Ochre's Start menu shortcut when the installer made it (it
/// carries the app's AppUserModelID), else PowerShell's, which Windows always knows.
#[cfg(windows)]
fn toast_app_id() -> &'static str {
    const AUMID: &str = "lasatre.Ochre";
    const POWERSHELL: &str =
        "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe";
    let installed = std::env::var_os("APPDATA").is_some_and(|appdata| {
        std::path::Path::new(&appdata)
            .join(r"Microsoft\Windows\Start Menu\Programs\Ochre.lnk")
            .exists()
    });
    if installed { AUMID } else { POWERSHELL }
}

/// Shown from its own thread: WinRT does its work there and the click comes back on a thread of
/// its own, which only sends a message to the UI loop. A thread's toasts share a tag, so a newer
/// one replaces the older in Notification Center instead of piling up (T3's `tag`).
#[cfg(windows)]
fn windows_toast(toast: SystemToast, activate: Activation) {
    let _ = std::thread::Builder::new()
        .name("ochre-toast".into())
        .spawn(move || {
            let shown = ochre_os::show_toast(
                &ochre_os::Toast {
                    app_id: toast_app_id().to_owned(),
                    title: toast.title,
                    body: toast.body,
                    tag: toast.tag,
                    group: "ochre-threads".to_owned(),
                    long: toast.long,
                },
                move || activate.fire(),
            );
            if let Err(error) = shown {
                eprintln!("could not show a notification: {error}");
            }
        });
}

mod sound {
    use super::{COMPLETION_SOUND, INPUT_SOUND, Kind};
    use std::io::Cursor;
    use std::sync::OnceLock;
    use std::sync::mpsc::{Sender, channel};
    use std::time::{Duration, Instant};

    /// A sound and the slot that coalesces bursts of it.
    type Cue = (&'static [u8], usize);

    /// Plays on a thread of its own: it owns the output device for the life of the app.
    pub(super) fn play(kind: Kind) {
        let bytes = if kind == Kind::Input {
            INPUT_SOUND
        } else {
            COMPLETION_SOUND
        };
        play_cue((bytes, usize::from(kind == Kind::Input)));
    }

    /// A SnapShot's capture sound (T3's Whoosh or Click); slots 2 and 3.
    pub(super) fn play_snap(bytes: &'static [u8], slot: usize) {
        play_cue((bytes, 2 + slot));
    }

    fn play_cue(cue: Cue) {
        static PLAYER: OnceLock<Sender<Cue>> = OnceLock::new();
        let sender = PLAYER.get_or_init(|| {
            let (sender, receiver) = channel::<Cue>();
            let _ = std::thread::Builder::new()
                .name("ochre-sound".into())
                .spawn(move || run(receiver));
            sender
        });
        let _ = sender.send(cue);
    }

    fn run(receiver: std::sync::mpsc::Receiver<Cue>) {
        let Ok(device) = rodio::DeviceSinkBuilder::open_default_sink() else {
            return;
        };
        let mut playing_until: [Option<Instant>; 4] = [None; 4];
        let mut players: Vec<rodio::Player> = Vec::new();
        while let Ok((bytes, slot)) = receiver.recv() {
            players.retain(|p| !p.empty());
            // Same-sound bursts coalesce; every sound keeps its own slot.
            if playing_until[slot].is_some_and(|until| Instant::now() < until) {
                continue;
            }
            let Ok(source) = rodio::Decoder::new(Cursor::new(bytes)) else {
                continue;
            };
            let length = rodio::Source::total_duration(&source).unwrap_or(Duration::from_secs(1));
            let player = rodio::Player::connect_new(device.mixer());
            player.append(source);
            playing_until[slot] = Some(Instant::now() + length);
            players.push(player);
        }
    }
}

const WHOOSH_SOUND: &[u8] = include_bytes!("../assets/sounds/snap-shot-whoosh.mp3");
const CLICK_SOUND: &[u8] = include_bytes!("../assets/sounds/snap-shot-click.mp3");

/// A SnapShot's sound, T3's own files (`apps/web/src/assets/snap-shot-*.mp3`, MIT).
pub(crate) fn play_snap_shot_sound(sound: ochre_engine::snapshot::Sound) {
    use ochre_engine::snapshot::Sound;
    match sound {
        Sound::SoftPop => sound::play_snap(WHOOSH_SOUND, 0),
        Sound::CameraShutter => sound::play_snap(CLICK_SOUND, 1),
    }
}

/// The settings page's labels (T3's `NOTIFICATION_MODE_LABELS`).
pub(crate) fn mode_label(mode: ochre_engine::thread_notify::NotificationMode) -> String {
    use ochre_engine::thread_notify::NotificationMode as M;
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
