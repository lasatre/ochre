//! T3's recent threads switcher (`components/recentThreads`): Ctrl+Tab flips back to the thread
//! used before, and holding Ctrl lists the recent ones; Tab moves, releasing Ctrl opens the
//! highlighted thread, Escape cancels.

use ochre_core::ThreadId;
use ochre_i18n::{jsx, t};
use rune::{Key, KeyEvent, Tx, col, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::machines::Place;
use crate::view::project_chip;

/// How many threads the list holds at most.
const LIMIT: usize = 10;
/// The list shows only after Ctrl has been held this long, so a quick flip never flashes it.
const SHOW_DELAY: f64 = 0.2;

/// A thread and the machine it is on: two of them can hold equal ids.
type Visit = (Place, ThreadId);

/// The window's thread visits on all its machines, most recent first, and the open switcher.
#[derive(Default)]
pub(crate) struct Recent {
    visits: Vec<Visit>,
    open: Option<Open>,
    /// Whether the key that last reached the window had Ctrl down.
    pub(crate) ctrl: bool,
}

struct Open {
    order: Vec<Visit>,
    highlight: usize,
    shown: bool,
    /// The first row is not where the window is, so it is a place to go.
    covered: bool,
    opened_at: f64,
}

impl Recent {
    pub(crate) fn record(&mut self, place: &Place, id: &ThreadId) {
        let visit = (place.clone(), id.clone());
        self.visits.retain(|v| *v != visit);
        self.visits.insert(0, visit);
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// T3's `recentThreadList`: the visits that can still be opened, topped up with the most
    /// recently used threads to `LIMIT`. Also how many came from visits.
    fn list(&self, openable: &[(Visit, i64)]) -> (Vec<Visit>, usize) {
        let mut keys: Vec<Visit> = self
            .visits
            .iter()
            .filter(|v| openable.iter().any(|(id, _)| id == *v))
            .cloned()
            .collect();
        let own = keys.len();
        if own >= LIMIT {
            return (keys, own);
        }
        let mut fill: Vec<&(Visit, i64)> = openable.iter().collect();
        fill.sort_by_key(|(_, used)| std::cmp::Reverse(*used));
        for (id, _) in fill {
            if keys.len() >= LIMIT {
                break;
            }
            if !keys.contains(id) {
                keys.push(id.clone());
            }
        }
        (keys, own)
    }
}

/// T3's `openSwitcher`: where the highlight starts, or nothing when there is nowhere to go.
fn start(order: &[Visit], backwards: bool, covered: bool, own: usize) -> Option<usize> {
    if order.is_empty() || (order.len() == 1 && !covered) {
        return None;
    }
    Some(if covered {
        0
    } else if backwards {
        if own >= 2 { own - 1 } else { order.len() - 1 }
    } else {
        1
    })
}

impl Open {
    /// T3's `choose`: the thread at `index`, unless it is the one already showing.
    fn choose(&self, index: usize) -> Option<Visit> {
        if index == 0 && !self.covered {
            return None;
        }
        self.order.get(index).cloned()
    }
}

impl AppState {
    /// Ctrl+Tab and Ctrl+Shift+Tab (`thread.recent.next` and `.previous`): flips at once when
    /// Ctrl is not what is held, else opens the list. `false` when there is nowhere to go.
    pub(crate) fn recent_tab(&mut self, backwards: bool, tx: &mut Tx) -> bool {
        if self.palette_open {
            return false;
        }
        let places = self.places();
        let openable: Vec<(Visit, i64)> = places
            .iter()
            .filter_map(|place| self.at(place))
            .flat_map(|state| state.threads.iter().map(move |s| (state, s)))
            .map(|(state, s)| {
                let said = s.latest_user_message_at.unwrap_or(0);
                let visit = (state.place.clone(), s.thread.id.clone());
                (visit, said.max(s.thread.created_at))
            })
            .collect();
        let here = self.selected.clone().map(|id| (self.place.clone(), id));
        let (order, own) = self.recent.list(&openable);
        let covered = self.settings_open
            || self.usage_page.open
            || self.draft_project.is_some()
            || here.as_ref() != order.first();
        let Some(highlight) = start(&order, backwards, covered, own) else {
            return false;
        };
        let open = Open {
            order,
            highlight,
            shown: false,
            covered,
            opened_at: self.clock,
        };
        if !self.recent.ctrl {
            if let Some((place, id)) = open.choose(open.highlight) {
                self.open_on(&place, id, tx);
            }
            return true;
        }
        self.recent.open = Some(open);
        tx.wake_after(std::time::Duration::from_secs_f64(SHOW_DELAY));
        true
    }

    /// The list's delay passed: it shows.
    pub(crate) fn recent_tick(&mut self) -> bool {
        let clock = self.clock;
        match &mut self.recent.open {
            Some(open) if !open.shown && clock - open.opened_at >= SHOW_DELAY => {
                open.shown = true;
                true
            }
            _ => false,
        }
    }

    /// A key while the list is open: all of them are the list's (T3's `switcherKeyEvent`).
    pub(crate) fn recent_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if self.recent.open.is_none() {
            return false;
        }
        if matches!(event.key, Key::Escape) {
            self.recent.open = None;
        } else if !event.mods.ctrl {
            // Ctrl's release was missed, such as when it was let go over another window.
            self.recent_commit(tx);
        } else if matches!(event.key, Key::Tab) {
            self.recent_step(event.mods.shift);
        } else if matches!(event.key, Key::Enter) {
            self.recent_commit(tx);
        } else if let Some(command) = self.bound_command(event, tx) {
            match command.as_str() {
                "thread.recent.next" => self.recent_step(false),
                "thread.recent.previous" => self.recent_step(true),
                _ => {}
            }
        }
        true
    }

    /// The window's capture of keys: the open list's, and Ctrl+Tab itself, which a focused text
    /// field would otherwise take.
    pub(crate) fn recent_preview(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if self.recent_key(event, tx) {
            return true;
        }
        if !matches!(event.key, Key::Tab) || self.open_menu().is_some() {
            return false;
        }
        match self.bound_command(event, tx).as_deref() {
            Some(command @ ("thread.recent.next" | "thread.recent.previous")) => {
                self.recent_tab(command == "thread.recent.previous", tx)
            }
            _ => false,
        }
    }

    fn recent_step(&mut self, backwards: bool) {
        if let Some(open) = &mut self.recent.open {
            let count = open.order.len();
            open.highlight = (open.highlight + if backwards { count - 1 } else { 1 }) % count;
            open.shown = true;
        }
    }

    /// Ctrl came up (or Enter): the highlighted thread opens.
    pub(crate) fn recent_commit(&mut self, tx: &mut Tx) {
        let Some(open) = self.recent.open.take() else {
            return;
        };
        self.recent_open(open.choose(open.highlight), tx);
    }

    fn recent_choose(&mut self, index: usize, tx: &mut Tx) {
        let Some(open) = self.recent.open.take() else {
            return;
        };
        self.recent_open(open.choose(index), tx);
    }

    /// A thread archived or deleted while the list was open is not opened.
    fn recent_open(&mut self, visit: Option<Visit>, tx: &mut Tx) {
        let Some((place, id)) = visit else { return };
        let on = self.at(&place);
        if on.is_some_and(|state| state.threads.iter().any(|s| s.thread.id == id)) {
            self.open_on(&place, id, tx);
        }
    }

    pub(crate) fn recent_cancel(&mut self) {
        self.recent.open = None;
    }
}

/// The list: a scrim that cancels, and the panel at the top of the window.
pub(crate) fn overlay(state: &AppState, kit: &Kit, overlays: &mut Vec<rune::El>) {
    let Some(open) = state.recent.open.as_ref().filter(|o| o.shown) else {
        return;
    };
    let now = crate::view::now_millis();
    let mut list = col().w_full().role("listbox");
    for (index, (place, id)) in open.order.iter().enumerate() {
        let Some(on) = state.at(place) else {
            continue;
        };
        let Some(summary) = on.summary_of(id) else {
            continue;
        };
        let current = index == 0 && !open.covered;
        let project = on
            .projects
            .iter()
            .find(|p| p.id == summary.thread.project_id);
        let status = if current {
            t!("Current", context = "the thread you are on now")
        } else {
            crate::view::compact_elapsed(now - summary.thread.updated_at)
        };
        let title = crate::view::non_empty_title(summary);
        let mut body = col().grow(1.0).shrink().min_w(0.0).gap(1.0).child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    text(title.clone())
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .truncate()
                        .grow(1.0),
                )
                .child(text(status).font(kit.ty.small).color(kit.c.text_muted)),
        );
        if let Some(project) = project {
            body = body.child(
                text(state.with_machine(place, &project.name))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted.alpha(0.7 * kit.c.text_muted.a))
                    .truncate(),
            );
        }
        let selected = index == open.highlight;
        list = list.child(
            row()
                .key(format!("recent-thread-{index}"))
                .role("option")
                .label(title)
                .w_full()
                .px(10.0)
                .py(6.0)
                .gap(10.0)
                .center_y()
                .radius(kit.radius.md)
                .fill(if selected {
                    kit.c.text_base.alpha(0.09)
                } else {
                    rune::Color::TRANSPARENT
                })
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.recent_choose(index, tx)
                })
                .children(project.map(|p| project_chip(on, kit, p, 16.0)))
                .child(body),
        );
    }
    let ctrl = if cfg!(target_os = "macos") {
        "\u{2303}"
    } else {
        "Ctrl"
    };
    let panel = col()
        .key("recent-threads-panel")
        .role("dialog")
        .label(jsx!("Recent threads"))
        .w(crate::layout::fit(576.0))
        .radius(kit.radius.xl)
        .fill(kit.c.surface_float)
        .border(1.0, kit.c.border_muted)
        .child(
            col()
                .w_full()
                .px(8.0)
                .py(6.0)
                .child(
                    text(jsx!("Recent threads"))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .px(10.0)
                        .py(4.0),
                )
                .child(list),
        )
        .child(crate::palette::footer(
            kit,
            &[(ctrl, jsx!("Release to open")), ("Esc", jsx!("Cancel"))],
            None,
        ));
    // A press on the panel itself keeps the list; one outside it cancels.
    let panel = kit
        .elevate(panel, &kit.elevation.overlay)
        .on_press(|_: &mut AppState| {});
    overlays.push(
        col()
            .key("recent-threads-layer")
            .fill(kit.c.scrim)
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .pt(crate::layout::hang(72.0))
            .items_center()
            .on_press(|state: &mut AppState| state.recent_cancel())
            .child(panel),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(name: &str) -> Visit {
        (None, ThreadId::from(name))
    }

    fn ids(names: &[&str]) -> Vec<Visit> {
        names.iter().map(|n| at(n)).collect()
    }

    #[test]
    fn visits_come_first_and_the_rest_fill_by_recent_use() {
        let mut recent = Recent::default();
        recent.record(&None, &"a".into());
        recent.record(&None, &"b".into());
        recent.record(&None, &"gone".into());
        let openable = [(at("a"), 5), (at("b"), 1), (at("c"), 9), (at("d"), 7)];
        let (keys, own) = recent.list(&openable);
        assert_eq!(keys, ids(&["b", "a", "c", "d"]));
        assert_eq!(own, 2);
    }

    #[test]
    fn the_highlight_starts_where_a_tap_would_go() {
        let order = ids(&["now", "before", "older"]);
        // On the first row: forward is the one before, backward the oldest of the visits.
        assert_eq!(start(&order, false, false, 3), Some(1));
        assert_eq!(start(&order, true, false, 3), Some(2));
        assert_eq!(start(&order, true, false, 1), Some(2));
        // Elsewhere, the first row is the place to go.
        assert_eq!(start(&order, false, true, 3), Some(0));
        assert_eq!(start(&ids(&["only"]), false, false, 1), None);
        assert_eq!(start(&[], false, true, 0), None);
    }

    #[test]
    fn the_row_already_showing_is_not_a_place_to_go() {
        let open = Open {
            order: ids(&["now", "before"]),
            highlight: 0,
            shown: false,
            covered: false,
            opened_at: 0.0,
        };
        assert_eq!(open.choose(0), None);
        assert_eq!(open.choose(1), Some(at("before")));
    }
}
