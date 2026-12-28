//! Selecting several sidebar threads, after T3's `useThreadSelectionStore`: Ctrl or Cmd+click
//! toggles a row, Shift+click selects a range from the anchor, and a right-click on a selected
//! row opens the bulk menu (Unpin, Settle, Snooze, Regenerate titles, Mark unread, Delete).

use std::collections::BTreeSet;

use crate::dialog::Dialog;
use ochre_core::ThreadId;
use ochre_i18n::{jsx, t};
use ochre_wire::threads::ShelfAction;
use rune::{PopupItem, PopupMenu, Tx, row};
use rune_kit::{Button, ButtonVariant, Kit};

use crate::app::AppState;
use crate::app_menu::Look as _;
use crate::machines::Place;
use crate::view::now_millis;

/// The threads picked of one machine. The machines have one each, so that an action never takes
/// an id to another machine than the one it was picked on.
#[derive(Default)]
pub(crate) struct Selection {
    set: BTreeSet<ThreadId>,
    /// Where a range starts, held by the state in front.
    anchor: Option<(Place, ThreadId)>,
    /// "Delete (n)" waiting for its confirmation.
    delete: Option<Vec<ThreadId>>,
    /// The threads a "Snooze > Custom..." dialog applies to besides the one it is open for.
    snooze_also: Vec<ThreadId>,
}

/// The threads picked, of every machine: those that still exist, in the sidebar's order.
type Picked = Vec<(Place, ochre_wire::ThreadSummary)>;

impl AppState {
    pub(crate) fn is_selected(&self, thread: &ThreadId) -> bool {
        self.selection.set.contains(thread)
    }

    pub(crate) fn has_selection(&self) -> bool {
        self.asker(|state| !state.selection.set.is_empty())
            .is_some()
    }

    #[cfg(test)]
    pub(crate) fn selection_count(&self) -> usize {
        let states = self
            .places()
            .into_iter()
            .filter_map(|place| self.at(&place));
        states.map(|state| state.selection.set.len()).sum()
    }

    pub(crate) fn clear_selection(&mut self) {
        self.everywhere(|state| {
            state.selection.set.clear();
            state.selection.anchor = None;
        });
    }

    fn open_row(&self) -> Option<(Place, ThreadId)> {
        let id = self.selected.clone()?;
        (!self.row_away()).then(|| (self.place.clone(), id))
    }

    fn pick(&mut self, place: &Place, thread: ThreadId) {
        if let Some(state) = self.at_mut(place).filter(|state| !state.row_away()) {
            state.selection.set.insert(thread);
        }
    }

    /// T3's `toggleThread`: the open thread looks selected, so a new selection starts from it.
    pub(crate) fn toggle_selection(&mut self, place: &Place, thread: ThreadId) {
        let row = (place.clone(), thread.clone());
        if !self.has_selection()
            && let Some((on, open)) = self.open_row().filter(|open| *open != row)
        {
            self.pick(&on, open);
            self.pick(place, thread.clone());
        } else if let Some(state) = self.at_mut(place)
            && !state.selection.set.remove(&thread)
        {
            self.pick(place, thread.clone());
        }
        if self
            .at(place)
            .is_some_and(|state| state.is_selected(&thread))
        {
            self.selection.anchor = Some(row);
        }
    }

    /// T3's `rangeSelectTo`: every listed thread between the anchor (else the open thread) and
    /// this one.
    pub(crate) fn range_select(&mut self, place: &Place, thread: ThreadId) {
        let order = crate::sidebar_list::thread_order(self);
        let row = (place.clone(), thread);
        let anchor = if self.has_selection() {
            self.selection.anchor.clone()
        } else {
            self.open_row()
        };
        let span = anchor.as_ref().and_then(|a| {
            Some((
                order.iter().position(|t| t == a)?,
                order.iter().position(|t| *t == row)?,
            ))
        });
        match span {
            Some((a, b)) => {
                let (from, to) = (a.min(b), a.max(b));
                for (place, thread) in order[from..=to].iter().cloned() {
                    self.pick(&place, thread);
                }
                self.selection.anchor = anchor;
            }
            None => {
                self.pick(&row.0, row.1.clone());
                self.selection.anchor = Some(row);
            }
        }
    }

    fn picked(&self) -> Picked {
        crate::sidebar_list::thread_order(self)
            .into_iter()
            .filter_map(|(place, id)| {
                let state = self.at(&place)?;
                let summary = state.summary_of(&id).filter(|_| state.is_selected(&id))?;
                Some((place, summary.clone()))
            })
            .collect()
    }

    fn reads_as_unread(&self, summary: &ochre_wire::ThreadSummary) -> bool {
        summary.activity == ochre_core::ThreadActivity::Idle
            && self.can_mark_unread(&summary.thread.id)
    }

    /// T3's `handleMultiSelectContextMenu`.
    pub(crate) fn bulk_menu(&self) -> PopupMenu {
        let now = now_millis();
        let threads = self.picked();
        let count = threads.len();
        let pinned = threads
            .iter()
            .filter(|(_, s)| s.thread.shelf.pin.is_some())
            .count();
        let settling = threads
            .iter()
            .filter(|(_, s)| s.thread.shelf.settled_at.is_none())
            .count();
        let unread = threads
            .iter()
            .filter(|(place, s)| self.at(place).is_some_and(|state| state.reads_as_unread(s)))
            .count();
        let online = |(place, _): &(Place, _)| self.at(place).is_some_and(|s| !s.offline());
        let mut menu = PopupMenu::new();
        if pinned > 0 {
            menu = menu.item(PopupItem::new(
                "unpin",
                t!("Unpin ({count})", count = pinned.to_string()),
            ));
        }
        menu = menu
            .item(
                PopupItem::new(
                    "settle",
                    t!("Settle ({count})", count = settling.to_string()),
                )
                .enabled(settling > 0 && threads.iter().any(online)),
            )
            .submenu(
                t!("Snooze ({count})", count = count.to_string()),
                crate::shelf::snooze_menu(now),
            );
        // A group is of one machine.
        let first = threads.first().map(|(place, _)| place);
        if let Some(state) = first.and_then(|place| self.at(place))
            && threads.iter().all(|(place, _)| *place == state.place)
        {
            let picked: Vec<_> = threads.iter().map(|(_, summary)| summary).collect();
            menu = crate::groups_ui::menu_items(menu, state, &picked);
        }
        menu = menu.item(PopupItem::new(
            "retitle",
            t!("Regenerate titles ({count})", count = count.to_string()),
        ));
        if unread > 0 {
            menu = menu.item(PopupItem::new(
                "mark-unread",
                t!("Mark unread ({count})", count = unread.to_string()),
            ));
        }
        menu.item(
            PopupItem::new("delete", t!("Delete ({count})", count = count.to_string())).danger(),
        )
    }

    /// Does it on every machine to the threads picked there.
    pub(crate) fn bulk_pick(&mut self, picked: Option<&str>, tx: &mut Tx) {
        let Some(picked) = picked else {
            return;
        };
        let mut parts: Vec<(Place, Vec<ochre_wire::ThreadSummary>)> = Vec::new();
        for (place, summary) in self.picked() {
            match parts.iter_mut().find(|(on, _)| *on == place) {
                Some((_, threads)) => threads.push(summary),
                None => parts.push((place, vec![summary])),
            }
        }
        if picked == "snooze-custom" {
            let mut parts = parts.into_iter();
            let ids = |threads: Vec<ochre_wire::ThreadSummary>| -> Vec<ThreadId> {
                threads.into_iter().map(|s| s.thread.id).collect()
            };
            // One dialog asks for the time of all.
            if let Some((place, threads)) = parts.next() {
                self.on_row(&place, tx, |state, tx| {
                    state.snooze_custom_for(ids(threads), tx)
                });
            }
            for (place, threads) in parts {
                if let Some(state) = self.at_mut(&place) {
                    state.selection.snooze_also = ids(threads);
                }
            }
            return;
        }
        for (place, threads) in parts {
            self.on_row(&place, tx, |state, tx| state.bulk_own(&threads, picked, tx));
        }
        // These have a dialog, which clears the selection once it is answered.
        let asks = picked == "group" || picked == "delete" && self.settings.confirm_thread_delete;
        if !asks {
            self.clear_selection();
        }
    }

    fn bulk_own(&mut self, threads: &[ochre_wire::ThreadSummary], picked: &str, tx: &mut Tx) {
        let ids: Vec<ThreadId> = threads.iter().map(|s| s.thread.id.clone()).collect();
        let shelve = |state: &mut Self, action: ShelfAction| {
            for id in &ids {
                state.shelve(id.clone(), action);
            }
        };
        match picked {
            "unpin" => {
                for s in threads.iter().filter(|s| s.thread.shelf.pin.is_some()) {
                    self.shelve(s.thread.id.clone(), ShelfAction::Unpin);
                }
            }
            "settle" => {
                for s in threads
                    .iter()
                    .filter(|s| s.thread.shelf.settled_at.is_none())
                {
                    self.shelve(s.thread.id.clone(), ShelfAction::Settle);
                }
            }
            "retitle" => {
                self.regenerate_titles(ids);
            }
            "mark-unread" => {
                for s in threads {
                    if self.reads_as_unread(s) {
                        self.mark_thread_unread(s.thread.id.clone());
                    }
                }
            }
            "delete" if self.settings.confirm_thread_delete => self.selection.delete = Some(ids),
            "delete" => self.delete_all(ids),
            "snooze-forever" => shelve(self, ShelfAction::Snooze(None)),
            other if self.group_pick(&ids, other, tx) => {}
            other => {
                if let Some(until) = other.strip_prefix("snooze:").and_then(|u| u.parse().ok()) {
                    shelve(self, ShelfAction::Snooze(Some(until)));
                }
            }
        }
    }

    /// "Snooze > Custom…" for several threads.
    pub(crate) fn snooze_custom_for(&mut self, ids: Vec<ThreadId>, tx: &mut Tx) {
        if let Some((first, rest)) = ids.split_first() {
            self.selection.snooze_also = rest.to_vec();
            self.snooze_custom = Some((first.clone(), rune::TextEdit::default()));
            tx.focus_when_shown("snooze-custom-input", false);
        }
    }

    /// The rest of a bulk custom snooze, once its first thread has been shelved.
    pub(crate) fn snooze_rest(&mut self, until: ochre_core::Millis) {
        for id in std::mem::take(&mut self.selection.snooze_also) {
            self.shelve(id, ShelfAction::Snooze(Some(until)));
        }
        self.clear_selection();
    }

    /// The threads a dialog that was closed was for do not wait for the next one.
    pub(crate) fn snooze_custom_cancel(&mut self) {
        self.everywhere(|state| {
            state.snooze_custom = None;
            state.selection.snooze_also.clear();
        });
    }

    fn delete_all(&mut self, ids: Vec<ThreadId>) {
        for id in ids {
            self.delete_thread_now(id, None);
        }
    }

    pub(crate) fn confirm_bulk_delete(&mut self) {
        self.everywhere(|state| {
            if let Some(ids) = state.selection.delete.take() {
                state.by_row |= !state.front;
                state.delete_all(ids);
            }
        });
        self.clear_selection();
    }

    fn cancel_bulk_delete(&mut self) {
        self.everywhere(|state| state.selection.delete = None);
    }
}

pub(crate) fn delete_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<rune::El>) {
    let places = state.places();
    let count: usize = places
        .iter()
        .filter_map(|place| state.at(place)?.selection.delete.as_ref())
        .map(Vec::len)
        .sum();
    if count == 0 {
        return;
    }
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(AppState::cancel_bulk_delete)
                .build(kit),
        )
        .child(
            Button::new(t!("Delete", context = "verb, delete the thread"))
                .variant(ButtonVariant::Danger)
                .on_press(|state: &mut AppState| state.confirm_bulk_delete())
                .build(kit)
                .key("delete-threads-confirm"),
        );
    Dialog::new(
        "delete-threads",
        t!(
            "{count, plural, one {Delete {count} thread?} other {Delete {count} threads?}}",
            count = count
        ),
    )
    .description(t!(
        "This permanently clears conversation history for these threads."
    ))
    .width(440.0)
    .fit()
    .open(true)
    .on_close(AppState::cancel_bulk_delete)
    .child(actions)
    .build(kit, overlays);
}
