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
use crate::view::now_millis;

#[derive(Default)]
pub(crate) struct Selection {
    set: BTreeSet<ThreadId>,
    anchor: Option<ThreadId>,
    /// "Delete (n)" waiting for its confirmation.
    delete: Option<Vec<ThreadId>>,
    /// The threads a bulk "Snooze > Custom..." dialog applies to besides its first.
    snooze_also: Vec<ThreadId>,
}

impl AppState {
    pub(crate) fn is_selected(&self, thread: &ThreadId) -> bool {
        self.selection.set.contains(thread)
    }

    pub(crate) fn has_selection(&self) -> bool {
        !self.selection.set.is_empty()
    }

    pub(crate) fn clear_selection(&mut self) {
        self.selection.set.clear();
        self.selection.anchor = None;
    }

    /// T3's `toggleThread`: the open thread looks selected, so a new selection starts from it.
    pub(crate) fn toggle_selection(&mut self, thread: ThreadId) {
        let open = self.selected.clone();
        let set = &mut self.selection.set;
        if set.is_empty()
            && let Some(open) = open.filter(|o| *o != thread)
        {
            set.insert(open);
            set.insert(thread.clone());
        } else if !set.remove(&thread) {
            set.insert(thread.clone());
        }
        if self.selection.set.contains(&thread) {
            self.selection.anchor = Some(thread);
        }
    }

    /// T3's `rangeSelectTo`: every listed thread between the anchor (else the open thread) and
    /// this one.
    pub(crate) fn range_select(&mut self, thread: ThreadId) {
        let order = crate::sidebar::thread_order(self);
        let anchor = if self.selection.set.is_empty() {
            self.selected.clone()
        } else {
            self.selection.anchor.clone()
        };
        let span = anchor.as_ref().and_then(|a| {
            Some((
                order.iter().position(|t| t == a)?,
                order.iter().position(|t| *t == thread)?,
            ))
        });
        match span {
            Some((a, b)) => {
                let (from, to) = (a.min(b), a.max(b));
                self.selection.set.extend(order[from..=to].iter().cloned());
                self.selection.anchor = anchor;
            }
            None => {
                self.selection.set.insert(thread.clone());
                self.selection.anchor = Some(thread);
            }
        }
    }

    /// The selected threads in the sidebar's order, which still exist.
    fn selected_summaries(&self) -> Vec<ochre_wire::ThreadSummary> {
        crate::sidebar::thread_order(self)
            .into_iter()
            .filter(|id| self.selection.set.contains(id))
            .filter_map(|id| self.threads.iter().find(|s| s.thread.id == id).cloned())
            .collect()
    }

    /// T3's `handleMultiSelectContextMenu`.
    pub(crate) fn bulk_menu(&self) -> PopupMenu {
        let now = now_millis();
        let threads = self.selected_summaries();
        let count = threads.len();
        let pinned = threads
            .iter()
            .filter(|s| s.thread.shelf.pin.is_some())
            .count();
        let settling = threads
            .iter()
            .filter(|s| s.thread.shelf.settled_at.is_none())
            .count();
        let unread = threads
            .iter()
            .filter(|s| {
                s.activity == ochre_core::ThreadActivity::Idle && self.can_mark_unread(&s.thread.id)
            })
            .count();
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
                .enabled(settling > 0 && !self.offline()),
            )
            .submenu(
                t!("Snooze ({count})", count = count.to_string()),
                crate::shelf::snooze_menu(now),
            );
        let picked: Vec<&ochre_wire::ThreadSummary> = threads.iter().collect();
        menu = crate::groups_ui::menu_items(menu, self, &picked).item(PopupItem::new(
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

    pub(crate) fn bulk_pick(&mut self, picked: Option<&str>, tx: &mut Tx) {
        let threads = self.selected_summaries();
        let ids: Vec<ThreadId> = threads.iter().map(|s| s.thread.id.clone()).collect();
        let Some(picked) = picked else {
            return;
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
                let unread: Vec<ThreadId> = threads
                    .iter()
                    .filter(|s| {
                        s.activity == ochre_core::ThreadActivity::Idle
                            && self.can_mark_unread(&s.thread.id)
                    })
                    .map(|s| s.thread.id.clone())
                    .collect();
                for id in unread {
                    self.mark_thread_unread(id);
                }
            }
            "delete" => {
                if self.settings.confirm_thread_delete {
                    self.selection.delete = Some(ids);
                    return;
                }
                self.delete_selected(ids);
            }
            "snooze-custom" => {
                self.snooze_custom_for(ids, tx);
                return;
            }
            "snooze-forever" => {
                for id in ids {
                    self.shelve(id, ShelfAction::Snooze(None));
                }
            }
            // The dialog clears the selection once it made the group.
            "group" => {
                self.group_pick(&ids, picked, tx);
                return;
            }
            other if self.group_pick(&ids, other, tx) => {}
            other => {
                if let Some(until) = other.strip_prefix("snooze:").and_then(|u| u.parse().ok()) {
                    for id in ids {
                        self.shelve(id, ShelfAction::Snooze(Some(until)));
                    }
                }
            }
        }
        self.clear_selection();
    }

    /// "Snooze > Custom…" for several threads.
    pub(crate) fn snooze_custom_for(&mut self, ids: Vec<ThreadId>, tx: &mut Tx) {
        if let Some((first, rest)) = ids.split_first() {
            self.selection.snooze_also = rest.to_vec();
            self.snooze_custom = Some((first.clone(), rune::TextEdit::default()));
            tx.focus("snooze-custom-input", false);
        }
    }

    /// The rest of a bulk custom snooze, once its first thread has been shelved.
    pub(crate) fn snooze_rest(&mut self, until: ochre_core::Millis) {
        for id in std::mem::take(&mut self.selection.snooze_also) {
            self.shelve(id, ShelfAction::Snooze(Some(until)));
        }
        self.clear_selection();
    }

    fn delete_selected(&mut self, ids: Vec<ThreadId>) {
        for id in ids {
            self.delete_thread_now(id, None);
        }
        self.clear_selection();
    }

    pub(crate) fn confirm_bulk_delete(&mut self) {
        if let Some(ids) = self.selection.delete.take() {
            self.delete_selected(ids);
        }
    }
}

pub(crate) fn delete_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<rune::El>) {
    let Some(ids) = &state.selection.delete else {
        return;
    };
    let count = ids.len();
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.selection.delete = None)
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
    .on_close(|state: &mut AppState| state.selection.delete = None)
    .child(actions)
    .build(kit, overlays);
}
