//! One window for several computers: each paired machine has an [`AppState`] of its own, and the
//! window shows one of them. The others are parked: they take in what their machines say, and
//! touch neither the keyboard, the scroll positions nor anything else of the window.
//!
//! [`AppState::bring_forward`] exchanges two states in place, because rune holds the one it was
//! given. What belongs to the window rather than to a machine goes over with it, the [`Fleet`]
//! included. An answer that comes later (a file dialog, the clipboard) finds whatever state is in
//! front then, so what asks goes through [`for_here`], which takes the answer to who asked.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use ochre_client::cache::Kept;
use ochre_client::machines::{Machine, MachineKey, Machines};
use ochre_client::{Client, ConnectionState};
use ochre_core::ThreadId;
use ochre_i18n::t;
use rune::Tx;

use crate::app::{AppState, Incoming, WithTx};
use crate::platform::{MachinePlatform, Platform};

pub(crate) use crate::machines_ui::{
    Ui, blank, composer_chip, dialogs, palette_rows, section, switcher, update_words,
};

/// Whose state it is: `None` for this computer's.
pub(crate) type Place = Option<MachineKey>;

/// A machine that is asleep is asked this often at most; bringing it forward asks at once.
const PATIENT: Duration = Duration::from_secs(30);

thread_local! {
    static IN_FRONT: RefCell<Place> = const { RefCell::new(None) };
}

/// Whose offline copies this program reads: another version may have known other fields.
const BUILD: &str = env!("CARGO_PKG_VERSION");

type Connect = Arc<dyn Fn(&MachineKey) -> Client>;
type Follow = Arc<dyn Fn(&Machine, &Client, Option<Kept>)>;

/// The other computers a desktop window can show.
#[derive(Clone)]
pub struct OtherMachines {
    pub(crate) list: Machines,
    connect: Connect,
    follow: Follow,
}

impl OtherMachines {
    /// `runtime` runs the connections and must outlive the window.
    pub fn new(list: Machines, runtime: tokio::runtime::Handle) -> Self {
        let (machines, copies, background) = (list.clone(), list.clone(), runtime.clone());
        Self {
            list,
            follow: Arc::new(move |machine, client, kept| {
                copies.follow(machine, client, kept, BUILD, &background);
            }),
            connect: Arc::new(move |key| {
                let options = ochre_client::ws::Options {
                    max_delay: PATIENT,
                    ..Default::default()
                };
                machines.connect(key, &runtime, options)
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_connect(list: Machines, connect: Connect) -> Self {
        Self {
            list,
            connect,
            follow: Arc::new(|_, client, kept| {
                if let Some(kept) = kept {
                    client.restore(kept);
                }
            }),
        }
    }
}

/// How many notifications of each state wait to be seen: the taskbar shows their sum.
pub(crate) type Badges = Rc<RefCell<HashMap<Place, usize>>>;

/// The machines of a window, held by the state in front.
pub(crate) struct Fleet {
    pub(crate) others: OtherMachines,
    pub(crate) platform: Arc<dyn Platform>,
    /// This computer's.
    client: Client,
    /// As last read, in the order they were added.
    pub(crate) known: Vec<Machine>,
    parked: HashMap<Place, Box<AppState>>,
    /// What this computer's settings, keys and themes were read from last.
    own: Arc<ochre_wire::Slices>,
    /// For work about the machines themselves, whose answers are for the state in front.
    pub(crate) sender: Sender<WithTx>,
    inbox: Receiver<WithTx>,
}

impl Fleet {
    fn new(others: OtherMachines, state: &AppState) -> Self {
        let (sender, inbox) = channel();
        Self {
            others,
            own: state.client.slices(),
            sender,
            inbox,
            platform: state.platform.clone(),
            client: state.client.clone(),
            known: Vec::new(),
            parked: HashMap::new(),
        }
    }

    pub(crate) fn machine(&self, key: &MachineKey) -> Option<&Machine> {
        self.known.iter().find(|m| m.key == *key)
    }

    pub(crate) fn parked(&self, place: &Place) -> Option<&AppState> {
        self.parked.get(place).map(|state| &**state)
    }
}

/// Takes the answer to something asked of the window (`then`) to the state that is in front now,
/// also when another one is by the time it comes. An answer for a machine that was removed
/// meanwhile is dropped.
pub(crate) fn for_here<T>(
    then: impl FnOnce(&mut AppState, T, &mut Tx) + 'static,
) -> impl FnOnce(&mut AppState, T, &mut Tx) + 'static {
    let place = IN_FRONT.with(|front| front.borrow().clone());
    move |state, answer, tx| state.on_machine(&place, tx, |state, tx| then(state, answer, tx))
}

/// What only the state in front can take in: it moves the keyboard, scrolls or opens something.
fn needs_window(message: &Incoming) -> bool {
    matches!(
        message,
        Incoming::WithTx(_)
            | Incoming::TriagePrepared(_)
            | Incoming::ForkFromTurnDone { .. }
            | Incoming::LinkCloned { .. }
            | Incoming::SideChatStarted { .. }
            | Incoming::TerminalSelected { .. }
    ) || asks_for_window(message)
}

/// The person did something elsewhere that means this machine: a click on its notification.
fn asks_for_window(message: &Incoming) -> bool {
    matches!(
        message,
        Incoming::OpenThread(_)
            | Incoming::OpenRaised(_)
            | Incoming::PromptLinks(_)
            | Incoming::Update(ochre_wire::Update::PromptLink)
    )
}

impl AppState {
    /// Gives the window its other machines. [`Self::setup`] has the list and what is kept of each
    /// read off the window's thread; the machines turn up when that is done.
    pub(crate) fn attach_machines(&mut self, others: OtherMachines) {
        self.fleet = Some(Box::new(Fleet::new(others, self)));
    }

    /// Reads the list again and makes the states follow it, then runs `then`.
    pub(crate) fn read_machines(
        &mut self,
        then: impl FnOnce(&mut AppState, &mut Tx) + Send + 'static,
    ) {
        let Some(fleet) = &self.fleet else { return };
        let list = fleet.others.list.clone();
        let missing: Vec<MachineKey> = fleet.known.iter().map(|m| m.key.clone()).collect();
        self.off_thread(
            move || {
                // A list that cannot be read keeps what the window has.
                let known = list.list().ok();
                let kept: HashMap<_, _> = known
                    .iter()
                    .flatten()
                    .filter(|m| !missing.contains(&m.key))
                    .map(|m| (m.key.clone(), list.kept(m, BUILD)))
                    .collect();
                (known, kept)
            },
            move |state, (known, mut kept), tx| {
                if let Some(known) = known {
                    state.machines_listed(known, &mut kept, tx);
                }
                then(state, tx);
            },
        );
    }

    /// Runs `work`, which waits for the disk or the network, and takes what it found to the
    /// state in front at that time, which has the machines.
    pub(crate) fn off_thread<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        then: impl FnOnce(&mut AppState, T, &mut Tx) + Send + 'static,
    ) {
        let Some(fleet) = &self.fleet else { return };
        let (sender, wake) = (fleet.sender.clone(), self.wake.clone());
        fleet.platform.spawn_blocking(Box::new(move || {
            let found = work();
            let told: WithTx = Box::new(move |state, tx| then(state, found, tx));
            if sender.send(told).is_ok() {
                wake();
            }
        }));
    }

    fn machines_listed(
        &mut self,
        known: Vec<Machine>,
        kept: &mut HashMap<MachineKey, Option<Kept>>,
        tx: &mut Tx,
    ) {
        let gone = |place: &Place| {
            place
                .as_ref()
                .is_some_and(|key| !known.iter().any(|m| m.key == *key))
        };
        if gone(&self.place) {
            self.bring_forward(&None, tx);
        }
        let Some(mut fleet) = self.fleet.take() else {
            return;
        };
        fleet.parked.retain(|place, _| !gone(place));
        self.notifier
            .badges()
            .borrow_mut()
            .retain(|place, _| !gone(place));
        for machine in &known {
            let place = Some(machine.key.clone());
            if self.place != place && !fleet.parked.contains_key(&place) {
                let copy = kept.remove(&machine.key).flatten();
                let state = self.open_parked(&fleet, machine, copy);
                fleet.parked.insert(place, Box::new(state));
            }
        }
        for machine in &known {
            let place = Some(machine.key.clone());
            let state = match fleet.parked.get_mut(&place) {
                Some(state) => &mut **state,
                None if self.place == place => &mut *self,
                None => continue,
            };
            state.machine_name = Some(machine.shown().to_owned());
        }
        fleet.known = known;
        self.fleet = Some(fleet);
        self.notifier.show_badge();
    }

    fn open_parked(&self, fleet: &Fleet, machine: &Machine, kept: Option<Kept>) -> AppState {
        let client = (fleet.others.connect)(&machine.key);
        // Its lists are there before the first state reads them.
        (fleet.others.follow)(machine, &client, kept);
        let platform = Arc::new(MachinePlatform::new(
            fleet.platform.clone(),
            fleet.others.list.folder(&machine.key),
        ));
        let mut state = AppState::parked(client, platform, &fleet.client);
        state.place = Some(machine.key.clone());
        #[cfg(test)]
        {
            state.rt.clone_from(&self.rt);
        }
        state.handle = self.handle.clone();
        state.screen_off = self.screen_off.clone();
        state.window_focused = self.window_focused;
        state.notifier.share(self.notifier.badges(), &state.place);
        state.voice.share(&self.voice);
        state.setup(self.wake.clone());
        // What arrived after the state read its lists and before it listened was told to nobody.
        for told in [Incoming::Resync, Incoming::Slices] {
            let _ = state.sender.send(told);
        }
        state
    }

    /// Shows the machine at `place` in the window. False when there is none.
    pub(crate) fn bring_forward(&mut self, place: &Place, tx: &mut Tx) -> bool {
        if self.place == *place {
            return true;
        }
        let Some(mut fleet) = self.fleet.take() else {
            return false;
        };
        let Some(mut other) = fleet.parked.remove(place) else {
            self.fleet = Some(fleet);
            return false;
        };
        let from_list = self.compact() && self.location().is_none();
        self.leave_window(tx);
        other.take_window(self);
        std::mem::swap(self, &mut other);
        fleet.parked.insert(other.place.clone(), other);
        self.fleet = Some(fleet);
        IN_FRONT.with(|front| front.borrow_mut().clone_from(&self.place));
        self.enter_window(tx);
        if from_list && self.chat_open() && self.location().is_some() {
            self.show_list(tx);
        }
        true
    }

    /// Lets go of what there is once in a window: the keyboard, the microphone, the speakers and
    /// whatever lies over the page for a moment.
    fn leave_window(&mut self, tx: &mut Tx) {
        self.times_left += 1;
        self.dismiss_menu(tx);
        if self.palette_open {
            self.close_palette(tx);
        }
        self.recent_cancel();
        self.drag = None;
        self.drop_hover = false;
        self.sidebar_drop = false;
        self.extra.held.clear();
        self.main_composer.edit.focused = false;
        self.follow.go_away(&self.row_rects);
        self.voice_leave();
        self.read_aloud_stop();
        self.players_stop();
        self.toasts_focus_changed(false);
        // No page of this state is drawn from here on, and a web view is a window of its own.
        self.browser.shown.borrow_mut().clear();
        self.browser_sync_visibility();
        self.painted_follow_window(false);
        self.bg.focused = Some(false);
        self.come_to_front(false);
        self.sync_snap_shot_hook();
    }

    /// Takes over from `front` what is the window's and not a machine's.
    fn take_window(&mut self, front: &mut AppState) {
        self.clock = front.clock;
        self.window_focused = front.window_focused;
        self.sidebar_hidden = front.sidebar_hidden;
        self.cpu_canvas = front.cpu_canvas;
        self.bg.visible = front.bg.visible;
        self.system_dark.set(front.system_dark.get());
        std::mem::swap(&mut self.phone, &mut front.phone);
        // The dialogs about machines stay open whichever one is in front.
        std::mem::swap(&mut self.machines_ui, &mut front.machines_ui);
        // Rune has the fonts of the state that was in front.
        self.applied_families = None;
    }

    fn enter_window(&mut self, tx: &mut Tx) {
        self.come_to_front(true);
        self.window_focus_changed(self.window_focused);
        self.toasts_focus_changed(self.window_focused);
        self.painted_follow_window(self.bg.visible.unwrap_or(true));
        self.follow_own_settings();
        self.sync_snap_shot_hook();
        self.reconnect_soon();
        self.open_first_thread(tx);
        // Its elements are new to the window, which knows no scroll position of theirs.
        self.follow.come_back(tx);
        tx.instant();
        self.focus_thread(tx);
    }

    /// This computer's settings, keys or themes changed while another machine is in front.
    fn own_settings_tick(&mut self) -> bool {
        let Some(fleet) = &mut self.fleet else {
            return false;
        };
        let now = fleet.client.slices();
        if Arc::ptr_eq(&now, &fleet.own) {
            return false;
        }
        fleet.own = now;
        if self.place.is_some() {
            self.follow_own_settings();
        }
        true
    }

    /// The settings of this computer may have changed while another machine was in front.
    pub(crate) fn follow_own_settings(&mut self) {
        if self.settings_writes == 0 && *self.settings_shown != self.client.settings() {
            self.adopt_settings();
        }
    }

    /// Asks a machine that is away now, rather than when its next try is due.
    pub(crate) fn reconnect_soon(&self) {
        if self.platform.paired()
            && matches!(
                self.client.connection(),
                ConnectionState::Reconnecting { .. }
            )
        {
            self.client.reconnect();
        }
    }

    /// Someone is back at the window, perhaps after this computer slept or changed networks.
    pub(crate) fn machines_nudge(&self) {
        self.reconnect_soon();
        for (_, state) in self.fleet.iter().flat_map(|fleet| &fleet.parked) {
            state.reconnect_soon();
        }
    }

    /// A state opened in the background shows no thread; one the person has not used yet opens as
    /// a window does, on the first of its list.
    fn open_first_thread(&mut self, tx: &mut Tx) {
        if !self.unopened || self.threads.is_empty() {
            return;
        }
        self.unopened = false;
        let nothing_chosen =
            self.selected.is_none() && self.draft_project.is_none() && !self.compact();
        let first = self
            .threads
            .iter()
            .find(|summary| crate::sidebar::listed(summary))
            .map(|summary| summary.thread.id.clone());
        if let Some(id) = first.filter(|_| nothing_chosen) {
            self.select_thread(id, tx);
        }
    }

    /// Runs `act` on the state of the machine at `place`: with the window when it is in front,
    /// else where moving the keyboard or a scroll position does nothing.
    pub(crate) fn on_machine(
        &mut self,
        place: &Place,
        tx: &mut Tx,
        act: impl FnOnce(&mut AppState, &mut Tx),
    ) {
        if self.place == *place {
            act(self, tx);
        } else if let Some(state) = self.fleet.as_mut().and_then(|f| f.parked.get_mut(place)) {
            act(state, &mut Tx::default());
        }
    }

    /// Everything of the window that also concerns the parked states.
    pub(crate) fn each_parked(&mut self, mut act: impl FnMut(&mut AppState)) {
        if let Some(fleet) = &mut self.fleet {
            for state in fleet.parked.values_mut() {
                act(state);
            }
        }
    }

    /// Lets the parked states take in what came for them. True when the window has to be drawn.
    pub(crate) fn machines_tick(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let Some(mut fleet) = self.fleet.take() else {
            return false;
        };
        let mut changed = false;
        let mut wanted = None;
        let mut notices = Vec::new();
        for (place, state) in &mut fleet.parked {
            let before = Shown::of(state);
            if let Some(after) = state.poll_parked(clock) {
                tx.wake_after(after);
            }
            changed |= before != Shown::of(state);
            if std::mem::take(&mut state.wants_window) {
                wanted = Some(place.clone());
            }
            notices.extend(
                state
                    .notices
                    .drain(..)
                    .map(|notice| (place.clone(), notice)),
            );
        }
        let told: Vec<_> = fleet.inbox.try_iter().collect();
        self.fleet = Some(fleet);
        for (place, notice) in notices {
            self.show_notice(place, notice);
            changed = true;
        }
        for apply in told {
            apply(self, tx);
            changed = true;
        }
        changed |= self.own_settings_tick();
        if let Some(place) = wanted {
            changed |= self.bring_forward(&place, tx);
        }
        self.open_first_thread(tx);
        changed
    }

    /// [`Self::poll`] of a state no window shows. Returns when it wants to be asked again.
    fn poll_parked(&mut self, clock: f64) -> Option<Duration> {
        self.clock = clock;
        // Focus, scrolling and opening go nowhere here.
        let mut tx = Tx::default();
        let mut again = None;
        if !self.platform.paired() {
            // The agents of this computer go on using their browser tabs.
            self.browser_pump();
            self.browser_tick(&mut tx);
            self.html_rows_tick();
            self.sync_app_icon();
            if !self.browser.pages.is_empty() {
                again = Some(Duration::from_millis(500));
            }
        }
        self.voice_tick(clock, &mut tx);
        self.drain(&mut tx);
        [again, self.notify_tick()].into_iter().flatten().min()
    }

    /// The next message this state may take in now. What needs the window waits in `later` until
    /// it is in front, and goes first then.
    pub(crate) fn next_message(
        &mut self,
        inbox: &std::sync::mpsc::Receiver<Incoming>,
    ) -> Option<Incoming> {
        if self.front {
            return self.later.pop_front().or_else(|| inbox.try_recv().ok());
        }
        loop {
            let message = inbox.try_recv().ok()?;
            // Its links are for the person at its own window, and it sends this when it likes:
            // it must not take the window, and the keyboard with it.
            if self.platform.paired()
                && matches!(
                    message,
                    Incoming::PromptLinks(_) | Incoming::Update(ochre_wire::Update::PromptLink)
                )
            {
                continue;
            }
            if !needs_window(&message) {
                return Some(message);
            }
            self.wants_window |= asks_for_window(&message);
            self.later.push_back(message);
        }
    }

    /// Opens a thread of the machine at `place`, which comes to the front for it.
    pub(crate) fn open_on(&mut self, place: &Place, thread: ThreadId, tx: &mut Tx) {
        if self.bring_forward(place, tx) {
            self.unopened = false;
            self.select_thread(thread, tx);
        }
    }

    /// What the machine at `place` is called.
    pub(crate) fn name_of(&self, place: &Place) -> String {
        let machine = place
            .as_ref()
            .and_then(|key| self.fleet.as_ref()?.machine(key));
        machine.map_or_else(|| t!("This machine"), |m| m.shown().to_owned())
    }

    /// Threads that wait for an answer of the person.
    pub(crate) fn waiting_threads(&self) -> usize {
        self.threads
            .iter()
            .filter(|s| s.pending_requests + s.pending_questions > 0)
            .count()
    }

    pub(crate) fn any_working(&self) -> bool {
        self.threads
            .iter()
            .any(|s| s.activity != ochre_core::ThreadActivity::Idle)
    }
}

/// What the switcher and Settings show of a parked machine.
#[derive(PartialEq)]
struct Shown {
    connection: ConnectionState,
    needs: usize,
    working: bool,
}

impl Shown {
    fn of(state: &AppState) -> Self {
        Self {
            connection: state.client.connection(),
            needs: state.waiting_threads(),
            working: state.any_working(),
        }
    }
}

#[cfg(test)]
#[path = "machines_tests.rs"]
mod tests;
