//! T3's "Auto balance" (`load-balancing.ts`, `useDraftEnvironmentRouting.ts`,
//! `LoadBalancingSettings.tsx`): a new thread goes to the machine with the most room among those
//! that are connected and have its project.
//!
//! A draft moves at three moments only: once it is open and the readings are in, when its machine
//! went away, and when it is sent. In between it stays, and no machine is asked for its load. It
//! never moves by itself with files, onto another draft, or while something else of the window is
//! in use. It takes along all it shows, so a machine that lacks any of it is not chosen.

use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use ochre_client::{Client, TopicWatch};
use ochre_i18n::t;
use ochre_wire::host_resources::{Feed, Snapshot, TOPIC};
use ochre_wire::source_control::Cta;
use rune::{El, Tx, col, row, text};
use rune_kit::Kit;
use serde::{Deserialize, Serialize};

use crate::app::AppState;
use crate::composer::{Asked, SendAs};
use crate::draft_machine::Goal;
use crate::icons;
use crate::layout::tap;
use crate::machines::Place;
use crate::view::glyph;

const FILE: &str = "auto-balance.json";
/// A reading older than this says nothing (T3's 15 s). Counted from when it came, as the clocks
/// of two machines differ.
const STALE: f64 = 15.0;
/// How long a machine has for its first reading, and a moved draft for its branches.
const PATIENCE: f64 = 5.0;
const NORMAL: u32 = 50;

/// A draft by its machine and its key there.
type DraftId = (Place, String);

/// What this computer remembers. Its settings go to browsers too, and other machines are none of
/// their business.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Choices {
    on: bool,
    weights: Vec<(Place, u32)>,
    /// Drafts someone chose the machine for.
    by_hand: HashSet<DraftId>,
}

/// One machine's readings since it is listened to.
struct Load {
    _watch: TopicWatch,
    since: f64,
    seen: u64,
    got: Option<(f64, Snapshot)>,
}

/// A message that waits for new readings, then for its draft to be where the most room is.
#[derive(Clone)]
struct Sending {
    how: SendAs,
    text: String,
    to: Option<Place>,
    /// When the draft came there.
    since: f64,
}

#[derive(Clone, Copy, PartialEq)]
enum Standing {
    Balanced,
    Checking,
    Unavailable,
}

#[derive(Default)]
pub(crate) struct Balance {
    choices: Choices,
    asked: bool,
    known: bool,
    writes: u64,
    /// The number of the last write on the disk: they may overtake each other.
    written: Arc<Mutex<u64>>,
    /// Drafts that have their machine until they are sent.
    placed: HashSet<DraftId>,
    loads: HashMap<Place, Load>,
    sending: Option<Sending>,
    standing: Option<Standing>,
    next_look: f64,
}

/// How much room a machine has, by T3's rule; `None` when it cannot be chosen.
fn room(weight: u32, age: f64, load: &Snapshot) -> Option<f64> {
    let cpu = load.cpu_utilization?;
    if weight == 0
        || age > STALE
        || cpu >= 0.95
        || load.cpu_count == 0
        || load.total_memory_bytes == 0
    {
        return None;
    }
    let memory = load.available_memory_bytes as f64 / load.total_memory_bytes as f64;
    (memory > 0.05).then(|| f64::from(weight) * load.cpu_count as f64 * (1.0 - cpu) * memory)
}

fn preference(weight: u32) -> &'static str {
    match weight {
        0 => "0",
        1..NORMAL => "25",
        NORMAL => "50",
        _ => "100",
    }
}

impl AppState {
    fn balance(&self) -> Option<&Balance> {
        Some(&self.fleet.as_ref()?.balance)
    }

    fn balance_mut(&mut self) -> Option<&mut Balance> {
        Some(&mut self.fleet.as_mut()?.balance)
    }

    fn weight_of(&self, place: &Place) -> u32 {
        let weights = self.balance().map(|b| &b.choices.weights);
        let mut weights = weights.into_iter().flatten();
        weights.find(|(p, _)| p == place).map_or(NORMAL, |w| w.1)
    }

    fn change_choices(&mut self, change: impl FnOnce(&mut Choices)) {
        let Some(fleet) = &mut self.fleet else { return };
        let balance = &mut fleet.balance;
        if !balance.known {
            return;
        }
        change(&mut balance.choices);
        balance.writes += 1;
        let (number, written) = (balance.writes, balance.written.clone());
        let Ok(bytes) = serde_json::to_vec(&balance.choices) else {
            return;
        };
        let files = fleet.platform.clone();
        fleet.platform.spawn_blocking(Box::new(move || {
            let mut last = written.lock().unwrap_or_else(PoisonError::into_inner);
            if number > *last {
                *last = number;
                let _ = files.write_atomic(&files.data_dir().join(FILE), &bytes);
            }
        }));
    }

    fn read_choices(&mut self) {
        let Some(fleet) = self.fleet.as_mut().filter(|f| !f.balance.asked) else {
            return;
        };
        fleet.balance.asked = true;
        let files = fleet.platform.clone();
        self.off_thread(
            move || {
                let path = files.data_dir().join(FILE);
                match files.read(&path) {
                    Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| path),
                    Err(e) if e.kind() == ErrorKind::NotFound => Ok(Choices::default()),
                    Err(_) => Err(path),
                }
            },
            |state, read: Result<Choices, PathBuf>, _| match (read, state.balance_mut()) {
                (Ok(choices), Some(balance)) => {
                    balance.choices = choices;
                    balance.known = true;
                }
                // It stays off, or the next change would write over what is in there.
                (Err(path), _) => state.toast(
                    t!("Could not read settings"),
                    Some(path.display().to_string()),
                    true,
                    Cta::None,
                ),
                _ => {}
            },
        );
    }

    fn open_draft(&self) -> Option<DraftId> {
        let key = self.draft_key().filter(|_| self.may_choose_machine())?;
        Some((self.place.clone(), key))
    }

    fn draft_has_files(&self) -> bool {
        let composer = &self.main_composer;
        !composer.pending.is_empty() || self.draft_key().is_some_and(|key| composer.saves_for(&key))
    }

    /// Whether the open draft has the choice.
    pub(crate) fn may_balance(&self) -> bool {
        self.balance().is_some_and(|b| b.choices.on)
            && self.may_choose_machine()
            && !self.in_scratch()
            // A group belongs to one machine, and so does a saved secret.
            && self.extra.groups.draft.is_none()
            && crate::pasted_secret::references(&crate::commands::serialize(
                &self.main_composer.edit,
            ))
            .is_empty()
            && self.places().iter().any(|place| {
                *place != self.place && self.at(place).is_some_and(|there| self.has_project_on(there))
            })
    }

    /// Whether the open draft is balanced.
    pub(crate) fn balances(&self) -> bool {
        let (Some(balance), Some(open)) = (self.balance(), self.open_draft()) else {
            return false;
        };
        self.may_balance()
            && !balance.choices.by_hand.contains(&open)
            && self.draft_worktree_path.is_none()
            && !self.draft_names_repositories()
            && (balance.placed.contains(&open) || !self.draft_has_files())
    }

    /// Repositories chosen for its worktree are folders of this machine.
    fn draft_names_repositories(&self) -> bool {
        let chosen = |project| self.repos.launch_repositories(project).is_some();
        self.draft_worktree
            && (self.draft_project.as_ref().is_some_and(chosen)
                || self.repos.base_branch_text().is_some())
    }

    /// What the machine's chip says of a balanced draft.
    pub(crate) fn balance_words(&self) -> Option<String> {
        let standing = self.balance()?.standing;
        self.balances().then(|| match standing {
            Some(Standing::Balanced) => t!("Auto balance"),
            Some(Standing::Unavailable) => t!("Auto balance unavailable"),
            Some(Standing::Checking) | None => t!("Checking machines\u{2026}"),
        })
    }

    /// Whether the open draft can run at `place` as it is, however busy it is there.
    fn could_run_on(&self, place: &Place) -> bool {
        let Some(there) = self.at(place).filter(|there| there.answers()) else {
            return false;
        };
        if self.weight_of(place) == 0 {
            return false;
        }
        if *place == self.place {
            let instance = self.draft_provider_instance.as_deref();
            return self.offers(self.draft_provider, instance, None);
        }
        // Two drafts would become one there.
        let free = matches!(self.same_project_on(there), Some(Goal::Project(id))
            if !there.launching && !there.memory.has_draft(&format!("draft:{id}")));
        free && self.exactly(there).is_some()
    }

    /// Watches the load of the machines the draft can run on, and of no other.
    fn listen(&mut self, clock: f64) {
        let places = self.places().into_iter().filter(|p| self.could_run_on(p));
        let places: Vec<(Place, Client)> = places
            .filter_map(|place| Some((place.clone(), self.at(&place)?.client.clone())))
            .collect();
        let kind = self.draft_provider;
        let mut new = Vec::new();
        let Some(balance) = self.balance_mut() else {
            return;
        };
        let loads = &mut balance.loads;
        loads.retain(|place, _| places.iter().any(|(p, _)| p == place));
        for (place, client) in places {
            let load = loads.entry(place.clone()).or_insert_with(|| {
                new.push(place);
                Load {
                    _watch: client.watch_topic(TOPIC),
                    since: clock,
                    seen: 0,
                    got: None,
                }
            });
            let arrivals = client.topic_arrivals(TOPIC);
            if arrivals != load.seen {
                load.seen = arrivals;
                let feed = client.topic_as::<Feed>(TOPIC);
                if let Some(reading) = feed.and_then(|(_, feed)| feed.reading) {
                    load.got = Some((clock, reading.snapshot));
                }
            }
        }
        for place in new {
            if let Some(there) = self.at_mut(&place) {
                there.check_provider(kind, false);
            }
        }
    }

    fn balance_pending(&self, clock: f64) -> bool {
        let kind = self.draft_provider;
        self.balance().is_some_and(|balance| {
            balance.loads.iter().any(|(place, load)| {
                let told = self
                    .at(place)
                    .is_some_and(|there| there.provider_status.contains_key(&kind));
                clock < load.since + PATIENCE && (load.got.is_none() || !told)
            })
        })
    }

    fn most_room(&self, clock: f64) -> Option<Place> {
        let loads = &self.balance()?.loads;
        let kind = self.draft_provider;
        // Whether its agent is installed there is still not known.
        let unsure = |place: &Place| {
            *place != self.place
                && !self
                    .at(place)
                    .is_some_and(|there| there.provider_status.contains_key(&kind))
        };
        let mut best: Option<(f64, Place)> = None;
        for place in self.places().into_iter().filter(|p| !unsure(p)) {
            let Some((at, load)) = loads.get(&place).and_then(|load| load.got.as_ref()) else {
                continue;
            };
            if let Some(room) = room(self.weight_of(&place), clock - at, load)
                && best.as_ref().is_none_or(|(most, _)| room > *most)
            {
                best = Some((room, place));
            }
        }
        best.map(|(_, place)| place)
    }

    /// The draft has no machine yet, or its machine went away.
    fn needs_machine(&self) -> bool {
        let placed = self.open_draft().is_some_and(|open| {
            self.balance()
                .is_some_and(|balance| balance.placed.contains(&open))
        });
        !placed || (!self.answers() && !self.draft_has_files())
    }

    /// Nothing is open that a move or Escape would close.
    fn nothing_is_open(&self) -> bool {
        let picker = &self.main_composer.picker;
        !picker.open
            && !picker.permissions_open
            && self.extra.menu.is_none()
            && !self.palette_open
            && self.branch_picker.is_none()
            && !self.workspace_menu_open
            && self.machines_ui.adding.is_none()
            && !self.machines_ui.pair.open
            && self.page_drawn().is_none()
    }

    /// Nothing else is going on, and the keyboard is in the message, where a move puts it.
    fn may_move_unasked(&self) -> bool {
        let edit = &self.main_composer.edit;
        edit.focused
            && !edit.is_composing()
            && self.nothing_is_open()
            && !self.voice.active()
            && !self.draft_has_files()
    }

    /// Whether a move that nobody chose still suits, asked right before the draft leaves.
    pub(crate) fn balance_lets_go(&mut self, to: &Place) -> bool {
        let fits = self.could_run_on(to);
        if !self.send_waits() {
            return fits && self.may_move_unasked();
        }
        if !fits && let Some(sending) = self.balance_mut().and_then(|b| b.sending.as_mut()) {
            // Another one is looked for.
            sending.to = None;
        }
        fits && !self.waiting_message_changed()
    }

    /// Looks after the open draft. True when the window has to be drawn.
    pub(crate) fn balance_tick(&mut self, clock: f64, tx: &mut Tx) -> bool {
        if self.has_machines() {
            self.read_choices();
        }
        self.forget_drafts();
        let balances = self.balances();
        let Some(balance) = self.balance_mut() else {
            return false;
        };
        if !balances {
            balance.loads.clear();
            let changed = balance.standing.take().is_some();
            if self.stop_send() {
                self.toast(t!("Message not sent"), None, false, Cta::None);
            }
            return changed;
        }
        if self.needs_machine() || self.send_waits() {
            self.listen(clock);
        } else if let Some(balance) = self.balance_mut() {
            balance.loads.clear();
        }
        if self.machines_ui.moving.is_some() {
            return false;
        }
        let mut changed = false;
        if self.send_waits() {
            changed = self.send_on(clock, tx);
        } else if self.needs_machine()
            && !self.balance_pending(clock)
            && let Some(to) = self.most_room(clock)
            && (to == self.place || self.may_move_unasked())
        {
            self.place_draft(&to, tx);
            changed = true;
        }
        let needs = self.needs_machine();
        let pending = needs && self.balance_pending(clock);
        let standing = if pending {
            Standing::Checking
        } else if needs
            && self.most_room(clock).is_none()
            && self
                .balance()
                .is_some_and(|b| b.loads.values().any(|load| load.got.is_none()))
        {
            Standing::Unavailable
        } else {
            Standing::Balanced
        };
        if let Some(balance) = self.balance_mut() {
            changed |= balance.standing.replace(standing) != Some(standing);
            let soon = pending || balance.sending.is_some();
            if soon || needs {
                let secs = if soon { 0.1 } else { 1.0 };
                crate::app::wake_every(clock, &mut balance.next_look, secs, tx);
            }
        }
        changed
    }

    /// What was decided for a draft is over once it was sent or left empty.
    fn forget_drafts(&mut self) {
        let Some(balance) = self.balance().filter(|b| b.known) else {
            return;
        };
        if balance.placed.is_empty() && balance.choices.by_hand.is_empty() {
            return;
        }
        let (open, places) = (self.open_draft(), self.places());
        let over = |id: &&DraftId| {
            Some(*id) != open.as_ref()
                && match self.at(&id.0) {
                    // A launch that fails brings its draft back.
                    Some(there) => !there.launching && !there.memory.has_draft(&id.1),
                    None => !places.contains(&id.0),
                }
        };
        let placed: Vec<_> = balance.placed.iter().filter(over).cloned().collect();
        let by_hand = balance.choices.by_hand.iter();
        let by_hand: Vec<_> = by_hand.filter(over).cloned().collect();
        if let Some(balance) = self.balance_mut() {
            balance.placed.retain(|id| !placed.contains(id));
        }
        if !by_hand.is_empty() {
            self.change_choices(|c| c.by_hand.retain(|id| !by_hand.contains(id)));
        }
    }

    fn place_draft(&mut self, to: &Place, tx: &mut Tx) {
        if *to == self.place {
            let open = self.open_draft();
            if let Some(balance) = self.balance_mut() {
                balance.placed.extend(open);
            }
        } else if let Some(goal) = self.at(to).and_then(|there| self.same_project_on(there)) {
            self.start_move(to, goal, true, tx);
        }
    }

    /// The machine is chosen once more as the message is sent, by new readings. True when Send
    /// waits for that; it goes on by itself.
    pub(crate) fn balance_blocks_send(&mut self, how: SendAs) -> bool {
        if self.send_waits() {
            return true;
        }
        let text = self.main_composer.draft_text();
        // A dictation ends first, and sends again then.
        if !self.balances()
            || self.draft_has_files()
            || self.voice.active()
            || text.trim().is_empty()
        {
            return false;
        }
        if let Some(balance) = self.balance_mut() {
            balance.next_look = 0.0;
            balance.sending = Some(Sending {
                how,
                text,
                to: None,
                since: 0.0,
            });
        }
        (self.wake)();
        true
    }

    pub(crate) fn send_waits(&self) -> bool {
        self.balance().is_some_and(|b| b.sending.is_some())
    }

    fn waiting_message_changed(&self) -> bool {
        let sending = self.balance().and_then(|b| b.sending.as_ref());
        sending.is_some_and(|s| s.text != self.main_composer.draft_text()) || self.draft_has_files()
    }

    /// True when one waited.
    fn stop_send(&mut self) -> bool {
        let sending = self.balance_mut().and_then(|b| b.sending.take());
        sending.is_some()
    }

    /// Escape, while nothing else is open that it would close.
    pub(crate) fn cancel_send(&mut self) -> bool {
        let cancels = self.send_waits() && self.nothing_is_open() && self.stop_send();
        if cancels {
            self.machines_ui.moving = None;
        }
        cancels
    }

    /// Takes the waiting message a step further. True when something changed.
    fn send_on(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let Some(sending) = self.balance().and_then(|b| b.sending.clone()) else {
            return false;
        };
        if self.waiting_message_changed() {
            self.stop_send();
            let why = t!("Your message changed, so it wasn't sent.");
            self.toast(why, None, false, Cta::None);
            return true;
        }
        match sending.to {
            None => {
                if self.balance_pending(clock) {
                    return false;
                }
                let Some(to) = self.most_room(clock) else {
                    self.stop_send();
                    self.toast(
                        t!("Choose a machine to continue"),
                        Some(t!(
                            "No eligible machine has available resources. Choose a machine in the composer to override."
                        )),
                        false,
                        Cta::None,
                    );
                    return true;
                };
                if let Some(sending) = self.balance_mut().and_then(|b| b.sending.as_mut()) {
                    sending.to = Some(to.clone());
                    sending.since = clock;
                }
                self.place_draft(&to, tx);
                if self.place != to || self.extra.wanted_base.is_some() || !self.send_waits() {
                    return true;
                }
            }
            // The move said why it ended.
            Some(to) if to != self.place => return self.stop_send(),
            Some(_) => {
                if let Some((_, base)) = &self.extra.wanted_base {
                    if clock < sending.since + PATIENCE {
                        return false;
                    }
                    let base = base.clone();
                    self.extra.wanted_base = None;
                    self.base_is_missing(&base);
                    return true;
                }
            }
        }
        self.stop_send();
        self.send_as(SendAs {
            asked: Asked::Machine,
            ..sending.how
        });
        true
    }

    /// The draft came here with a base branch that is not here, or cannot be looked up.
    pub(crate) fn base_is_missing(&mut self, base: &str) {
        let name = self.name_of(&self.place);
        let why = if self.listed_refs().is_some() {
            t!(
                "{name} does not have the branch {branch}",
                name = name,
                branch = base
            )
        } else {
            t!("Could not read the branches on {name}", name = name)
        };
        let unsent = self.stop_send().then(|| t!("Message not sent"));
        self.toast(why, unsent, true, Cta::None);
    }

    /// The draft that was `key` on the machine at `from` is the open one here now.
    pub(crate) fn draft_arrived(&mut self, from: &Place, key: &str, by_itself: bool) {
        let open = self.open_draft();
        let (text, clock) = (self.main_composer.draft_text(), self.clock);
        let Some(balance) = self.balance_mut() else {
            return;
        };
        let left = (from.clone(), key.to_owned());
        balance.placed.remove(&left);
        if let Some(sending) = &mut balance.sending {
            (sending.text, sending.since) = (text, clock);
        }
        if by_itself {
            balance.placed.extend(open);
        } else {
            self.change_choices(|c| {
                c.by_hand.remove(&left);
                c.by_hand.extend(open);
            });
        }
        if self.listed_refs().is_some() {
            self.take_wanted_base();
        }
    }

    /// Someone chose the machine at `place`: the draft stays there.
    pub(crate) fn placed_by_hand(&mut self, place: &Place) {
        self.stop_send();
        if *place == self.place {
            self.keep_draft_here();
        }
    }

    /// The draft depends on something only this machine has, as a branch.
    pub(crate) fn keep_draft_here(&mut self) {
        self.stop_send();
        if let Some(open) = self.open_draft() {
            self.change_choices(|c| {
                c.by_hand.insert(open);
            });
        }
    }

    pub(crate) fn balance_draft(&mut self, tx: &mut Tx) {
        tx.focus("composer", false);
        if self.draft_has_files() {
            return self.toast(
                t!("Keep attachments on this machine"),
                Some(t!(
                    "Remove attachments before choosing automatic routing, then attach them on the selected machine."
                )),
                false,
                Cta::None,
            );
        }
        let Some(open) = self.open_draft() else {
            return;
        };
        self.stop_send();
        self.machines_ui.moving = None;
        self.draft_worktree_path = None;
        if let Some(balance) = self.balance_mut() {
            balance.placed.remove(&open);
            balance.next_look = 0.0;
        }
        self.change_choices(|c| {
            c.by_hand.remove(&open);
        });
    }
}

/// Settings > Connections > Load balancing.
pub(crate) fn settings(state: &AppState, kit: &Kit) -> Option<El> {
    let balance = state.balance().filter(|_| state.has_machines())?;
    let title = t!("Load balancing");
    let about = t!(
        "New threads in shared projects start on the machine with the most free CPU and memory, weighted by each machine's preference."
    );
    crate::settings_search::record(&title, Some(&about));
    crate::settings_search::claim(&title);
    let on = balance.choices.on;
    let summary = if on {
        let of = |place: &Place| {
            let name = state.name_of(place);
            match preference(state.weight_of(place)) {
                "100" => Some(t!("{environment} prefer", environment = name)),
                "25" => Some(t!("{environment} less often", environment = name)),
                "0" => Some(t!("{environment} manual only", environment = name)),
                _ => None,
            }
        };
        let places = state.places();
        places
            .iter()
            .filter_map(of)
            .collect::<Vec<_>>()
            .join(" \u{b7} ")
    } else {
        t!("Off", context = "load balancing is turned off")
    };
    let open = state.expanded.contains("load-balancing");
    let chevron = if open {
        &icons::CHEVRON_DOWN
    } else {
        &icons::CHEVRON_RIGHT
    };
    let fold = row()
        .key("load-balancing")
        .role("button")
        .label(title.clone())
        .focusable(true)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(tap(44.0))
        .gap(8.0)
        .center_y()
        .on_press(|state: &mut AppState| state.toggle_expanded("load-balancing".into()))
        .child(glyph(chevron, 14.0, kit.c.icon_muted))
        .child(
            text(title.clone())
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(
            text(summary)
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .truncate()
                .shrink()
                .min_w(0.0),
        );
    let switch = crate::settings_view::switch_row(
        &t!("Automatically balance load"),
        on,
        move |state: &mut AppState| state.change_choices(|c| c.on = !on),
    )
    .disabled(!balance.known)
    .build(kit)
    .key("load-balancing-on");
    let head = row()
        .key(crate::settings_search::row_key(&title))
        .w_full()
        .px(16.0)
        .gap(16.0)
        .center_y()
        .child(fold)
        .child(switch);
    let mut rows = vec![head];
    if open {
        rows.push(
            col().w_full().px(16.0).py(10.0).child(
                text(about)
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap(),
            ),
        );
        let places = state.places();
        rows.extend(places.iter().map(|place| machine(state, place, on, kit)));
    }
    Some(crate::settings_view::section_card(kit, rows))
}

fn machine(state: &AppState, place: &Place, on: bool, kit: &Kit) -> El {
    let name = state.name_of(place);
    let slug = crate::machines_ui::place_slug(place);
    let choices = [
        ("100", t!("Prefer")),
        ("50", t!("Normal", context = "load balancing preference")),
        ("25", t!("Less often")),
        ("0", t!("Manual only")),
    ];
    let current = preference(state.weight_of(place));
    let line = row()
        .key(format!("load-machine-{slug}"))
        .w_full()
        .px(16.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .child(glyph(state.icon_of(place), 18.0, kit.c.icon_muted))
        .child(
            text(name.clone())
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
    if !on {
        let words = choices.into_iter().find(|(id, _)| *id == current);
        let words = words.map(|(_, words)| words).unwrap_or_default();
        return line.child(text(words).font(kit.ty.ui).color(kit.c.text_muted));
    }
    let chosen = place.clone();
    line.child(crate::settings_view::owned_select(
        kit,
        format!("load-preference-{slug}"),
        &t!("{environment} load preference", environment = name),
        choices.map(|(id, words)| (id.to_owned(), words)).into(),
        current.to_owned(),
        move |state, id| {
            let weight = id.parse().unwrap_or(NORMAL);
            state.change_choices(|c| {
                c.weights.retain(|(place, _)| *place != chosen);
                c.weights.push((chosen.clone(), weight));
            });
        },
    ))
}

#[cfg(test)]
#[path = "auto_balance_tests.rs"]
mod tests;
