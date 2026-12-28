//! T3's "Auto balance" (`load-balancing.ts`, `useDraftEnvironmentRouting.ts`,
//! `LoadBalancingSettings.tsx`): a new thread goes to the machine with the most room among those
//! that are connected and have its project.
//!
//! A draft moves at three moments only: once it is open and the readings are in, when its machine
//! went away, and when it is sent. In between it stays, whatever the readings say. It never moves
//! by itself with files, onto another draft, or while something else of the window is in use. The
//! machines are asked for their load only while such a draft is open.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use ochre_client::{Client, TopicWatch};
use ochre_i18n::t;
use ochre_wire::host_resources::{Feed, Snapshot, TOPIC};
use ochre_wire::source_control::Cta;
use rune::{El, Tx, col, row, text};
use rune_kit::Kit;
use serde::{Deserialize, Serialize};

use crate::app::AppState;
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

struct Load {
    _watch: TopicWatch,
    since: f64,
    seen: u64,
    got: Option<(f64, Snapshot)>,
}

/// A message that waits for its draft to be where it is sent from.
struct Sending {
    to: Place,
    text: String,
    since: f64,
    in_background: bool,
    left: bool,
    there: bool,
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
    open: Option<DraftId>,
    loads: HashMap<Place, Load>,
    /// Where a draft goes that nobody sent there.
    going: Option<Place>,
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
                let kept = files.read(&files.data_dir().join(FILE)).ok();
                kept.and_then(|bytes| serde_json::from_slice(&bytes).ok())
                    .unwrap_or_default()
            },
            |state, choices: Choices, _| {
                if let Some(balance) = state.balance_mut() {
                    balance.choices = choices;
                    balance.known = true;
                }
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
            && (balance.placed.contains(&open) || !self.draft_has_files())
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

    /// Whether the open draft can run at `place`, however busy it is there.
    fn could_run_on(&self, place: &Place) -> bool {
        let Some(there) = self.at(place) else {
            return false;
        };
        let free = *place == self.place
            || match self.same_project_on(there) {
                // Two drafts would become one there.
                Some(Goal::Project(id)) => {
                    !there.launching && !there.memory.has_draft(&format!("draft:{id}"))
                }
                _ => false,
            };
        let instance = self.draft_provider_instance.as_deref();
        free && there.answers()
            && self.weight_of(place) > 0
            && there.offers(self.draft_provider, instance, None)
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
        let mut best: Option<(f64, Place)> = None;
        for place in self.places() {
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

    /// Nothing is open or going on that a move would close, and the keyboard is in the message,
    /// where a move puts it.
    fn may_move_unasked(&self) -> bool {
        let edit = &self.main_composer.edit;
        let picker = &self.main_composer.picker;
        edit.focused
            && !edit.is_composing()
            && !picker.open
            && !picker.permissions_open
            && self.extra.menu.is_none()
            && !self.palette_open
            && self.branch_picker.is_none()
            && !self.workspace_menu_open
            && self.machines_ui.adding.is_none()
            && !self.machines_ui.pair.open
            && self.page_drawn().is_none()
            && !self.voice.active()
    }

    /// Looks after the open draft. True when the window has to be drawn.
    pub(crate) fn balance_tick(&mut self, clock: f64, tx: &mut Tx) -> bool {
        if self.has_machines() {
            self.read_choices();
        }
        let open = self.open_draft();
        self.draft_opened(open);
        let balances = self.balances();
        let Some(balance) = self.balance_mut() else {
            return false;
        };
        if !balances {
            balance.loads.clear();
            balance.sending = None;
            return balance.standing.take().is_some();
        }
        self.listen(clock);
        if self.machines_ui.moving.is_some() {
            return false;
        }
        let mut changed = false;
        if let Some(sending) = self.balance_mut().and_then(|b| b.sending.take()) {
            self.send_there(sending, clock, tx);
            changed = true;
        } else if self.needs_machine()
            && !self.balance_pending(clock)
            && self.may_move_unasked()
            && let Some(to) = self.most_room(clock)
        {
            self.place_draft(&to, tx);
            changed = true;
        }
        let pending = self.needs_machine() && self.balance_pending(clock);
        let standing = if pending {
            Standing::Checking
        } else if self.needs_machine()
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
            let secs = if soon { 0.1 } else { 1.0 };
            crate::app::wake_every(clock, &mut balance.next_look, secs, tx);
        }
        changed
    }

    /// Another draft is open, or none. What was decided for an empty one is over then.
    fn draft_opened(&mut self, open: Option<DraftId>) {
        let Some(balance) = self.balance() else {
            return;
        };
        if balance.open == open {
            return;
        }
        let over = |id: &DraftId| {
            Some(id) != open.as_ref() && self.at(&id.0).is_none_or(|s| !s.memory.has_draft(&id.1))
        };
        let placed: Vec<_> = balance
            .placed
            .iter()
            .filter(|id| over(id))
            .cloned()
            .collect();
        let by_hand = balance.choices.by_hand.iter();
        let by_hand: Vec<_> = by_hand.filter(|id| over(id)).cloned().collect();
        if let Some(balance) = self.balance_mut() {
            balance.open = open;
            balance.next_look = 0.0;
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
            return;
        }
        let Some(goal) = self.at(to).and_then(|there| self.same_project_on(there)) else {
            return;
        };
        let edit = &self.main_composer.edit;
        let (words, anchor, focus) = (edit.text.clone(), edit.anchor, edit.focus);
        if let Some(balance) = self.balance_mut() {
            balance.going = Some(to.clone());
        }
        self.start_move(to, goal, tx);
        // Someone may be typing in the middle of it.
        let edit = &mut self.main_composer.edit;
        if self.place == *to && edit.text == words {
            (edit.anchor, edit.focus) = (anchor, focus);
        }
    }

    /// The machine is chosen once more as the message is sent. True when Send has to wait or the
    /// person has to choose.
    pub(crate) fn balance_blocks_send(&mut self) -> bool {
        if let Some(sending) = self.balance().and_then(|b| b.sending.as_ref()) {
            return !sending.there;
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
        let clock = self.clock;
        if self.needs_machine() && self.balance_pending(clock) {
            self.toast(
                t!("Checking machine resources"),
                Some(t!(
                    "Resource checks are still running. You can choose a machine in the composer."
                )),
                false,
                Cta::None,
            );
            return true;
        }
        let Some(to) = self.most_room(clock) else {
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
        let stays = to == self.place;
        let open = self.open_draft();
        let in_background = !stays && std::mem::take(&mut self.launch_in_background);
        if let Some(balance) = self.balance_mut() {
            if stays {
                balance.placed.extend(open);
                return false;
            }
            balance.next_look = 0.0;
            balance.sending = Some(Sending {
                to,
                text,
                since: clock,
                in_background,
                left: false,
                there: false,
            });
        }
        (self.wake)();
        true
    }

    fn send_there(&mut self, mut sending: Sending, clock: f64, tx: &mut Tx) {
        // Words that changed meanwhile were not meant to go out yet.
        if self.main_composer.draft_text() != sending.text {
            return;
        }
        if !sending.left {
            sending.left = true;
            sending.since = clock;
            self.place_draft(&sending.to, tx);
            if self.place == sending.to {
                sending.text = self.main_composer.draft_text();
            }
        } else if self.place != sending.to {
            // The move said why it failed.
            return;
        }
        let ready = self.place == sending.to
            && self.extra.wanted_base.is_none()
            && (!self.draft_worktree || self.listed_refs().is_some());
        let sends = ready || (sending.to == self.place && clock >= sending.since + PATIENCE);
        sending.there = sends;
        self.launch_in_background |= sends && sending.in_background;
        if let Some(balance) = self.balance_mut() {
            balance.sending = Some(sending);
        }
        if sends {
            self.send_composer_as(false);
            if let Some(balance) = self.balance_mut() {
                balance.sending = None;
            }
        }
    }

    /// The draft that was `key` on the machine at `from` is the open one here now.
    pub(crate) fn draft_arrived(&mut self, from: &Place, key: &str) {
        let here = self.place.clone();
        let open = self.open_draft();
        let Some(balance) = self.balance_mut() else {
            return;
        };
        let left = (from.clone(), key.to_owned());
        balance.placed.remove(&left);
        if balance.going.take() == Some(here) {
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
        if let Some(balance) = self.balance_mut() {
            balance.going = None;
            balance.sending = None;
        }
        if *place == self.place {
            self.keep_draft_here();
        }
    }

    /// The draft depends on something only this machine has, as a branch.
    pub(crate) fn keep_draft_here(&mut self) {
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
