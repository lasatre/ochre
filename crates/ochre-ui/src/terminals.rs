//! A thread's terminals as T3 lays them out (`terminalUiStateStore.ts`): terminals `term-N`
//! in groups, each group one pane or several split side by side or stacked, one active
//! terminal, kept per thread in `<home>/terminal-state.json` so they come back after a
//! restart with their history.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ochre_core::ThreadId;
use ochre_engine::Update;
use ochre_engine::terminal::{Screen, Terminal};
use rune::{KeyEvent, Tx};
use serde::{Deserialize, Serialize};

use crate::app::{AppState, Incoming};

/// T3's `MAX_TERMINALS_PER_GROUP`.
pub(crate) const MAX_PER_GROUP: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Split {
    /// Side by side.
    #[default]
    Horizontal,
    /// Stacked.
    Vertical,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Group {
    pub(crate) id: String,
    pub(crate) terminal_ids: Vec<String>,
    #[serde(default)]
    pub(crate) split: Split,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Layout {
    pub(crate) groups: Vec<Group>,
    pub(crate) active: String,
}

impl Layout {
    pub(crate) fn ids(&self) -> impl Iterator<Item = &String> {
        self.groups.iter().flat_map(|g| g.terminal_ids.iter())
    }

    pub(crate) fn count(&self) -> usize {
        self.ids().count()
    }

    pub(crate) fn active_group(&self) -> Option<&Group> {
        self.groups
            .iter()
            .find(|g| g.terminal_ids.contains(&self.active))
    }

    /// T3's `nextTerminalId`: the lowest unused `term-N`.
    fn next_id(&self) -> String {
        (1..)
            .map(|n| format!("term-{n}"))
            .find(|id| !self.ids().any(|x| x == id))
            .unwrap_or_default()
    }

    fn group_id(&self, terminal_id: &str) -> String {
        let base = format!("group-{terminal_id}");
        if !self.groups.iter().any(|g| g.id == base) {
            return base;
        }
        (2..)
            .map(|n| format!("{base}-{n}"))
            .find(|id| !self.groups.iter().any(|g| &g.id == id))
            .unwrap_or(base)
    }

    /// "New Terminal": a group of its own, active.
    pub(crate) fn add(&mut self) -> String {
        let id = self.next_id();
        self.groups.push(Group {
            id: self.group_id(&id),
            terminal_ids: vec![id.clone()],
            split: Split::Horizontal,
        });
        self.active = id.clone();
        id
    }

    /// A terminal opened elsewhere joins as a group of its own; the first one becomes active.
    pub(crate) fn adopt(&mut self, terminal_id: &str) {
        if self.ids().any(|t| t == terminal_id) {
            return;
        }
        self.groups.push(Group {
            id: self.group_id(terminal_id),
            terminal_ids: vec![terminal_id.to_owned()],
            split: Split::Horizontal,
        });
        if self.active.is_empty() {
            self.active = terminal_id.to_owned();
        }
    }

    /// "Split Terminal": a new pane after the active one in its group, up to four. With no
    /// terminal yet it is "New Terminal".
    pub(crate) fn split(&mut self, split: Split) -> Option<String> {
        if self.count() == 0 {
            return Some(self.add());
        }
        let id = self.next_id();
        let active = self.active.clone();
        let group = self
            .groups
            .iter_mut()
            .find(|g| g.terminal_ids.contains(&active))?;
        if group.terminal_ids.len() >= MAX_PER_GROUP {
            return None;
        }
        let at = group
            .terminal_ids
            .iter()
            .position(|t| *t == active)
            .map_or(group.terminal_ids.len(), |i| i + 1);
        group.terminal_ids.insert(at, id.clone());
        group.split = split;
        self.active = id.clone();
        Some(id)
    }

    /// Drops a terminal; the next active one is its group's next, else previous, else the
    /// list's neighbour, as T3 picks it.
    pub(crate) fn remove(&mut self, terminal_id: &str) {
        let order: Vec<String> = self.ids().cloned().collect();
        let Some(gi) = self
            .groups
            .iter()
            .position(|g| g.terminal_ids.iter().any(|t| t == terminal_id))
        else {
            return;
        };
        let group = &mut self.groups[gi];
        let at = group
            .terminal_ids
            .iter()
            .position(|t| t == terminal_id)
            .unwrap_or(0);
        group.terminal_ids.remove(at);
        let in_group = group
            .terminal_ids
            .get(at)
            .or_else(|| at.checked_sub(1).and_then(|i| group.terminal_ids.get(i)))
            .cloned();
        if group.terminal_ids.is_empty() {
            self.groups.remove(gi);
        }
        if self.active == terminal_id {
            let index = order.iter().position(|t| t == terminal_id).unwrap_or(0);
            let neighbour = order
                .get(index + 1)
                .or_else(|| index.checked_sub(1).and_then(|i| order.get(i)))
                .cloned();
            self.active = in_group.or(neighbour).unwrap_or_default();
        }
    }

    /// T3's `cycleThreadTerminal`: the next or previous terminal, wrapping.
    pub(crate) fn cycle(&mut self, forward: bool) {
        let order: Vec<String> = self.ids().cloned().collect();
        if order.is_empty() {
            return;
        }
        let at = order.iter().position(|t| *t == self.active).unwrap_or(0);
        let next = if forward {
            (at + 1) % order.len()
        } else {
            (at + order.len() - 1) % order.len()
        };
        self.active = order[next].clone();
    }
}

/// T3's default label for `term-N`; other ids show as they are.
pub(crate) fn label(terminal_id: &str) -> String {
    terminal_id
        .strip_prefix("term-")
        .and_then(|n| n.split('-').next())
        .filter(|n| n.parse::<u32>().is_ok())
        .map_or_else(|| terminal_id.to_owned(), |n| format!("Terminal {n}"))
}

/// The layouts of every thread that has terminals, saved as the user changes them.
pub(crate) struct Layouts {
    path: PathBuf,
    pub(crate) by_thread: BTreeMap<ThreadId, Layout>,
}

impl Layouts {
    pub(crate) fn open(home: &Path) -> Layouts {
        let path = home.join("terminal-state.json");
        let by_thread = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Layouts { path, by_thread }
    }

    fn save(&self) {
        let Ok(bytes) = serde_json::to_vec_pretty(&self.by_thread) else {
            return;
        };
        let tmp = self.path.with_extension("json.tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(tmp, &self.path);
        }
    }
}

/// The selected thread's terminal screens, by terminal id.
#[derive(Default)]
pub(crate) struct Panes {
    pub(crate) screens: HashMap<String, Screen>,
    pub(crate) cells: HashMap<String, (u16, u16)>,
    pub(crate) selections: HashMap<String, Selection>,
    /// Where the current drag started, until it moves.
    pub(crate) drag_anchor: Option<(i32, usize)>,
}

pub(crate) fn input_key(terminal_id: &str) -> String {
    format!("{terminal_id}-terminal-input")
}

impl AppState {
    pub(crate) fn terminal_layout(&self) -> Option<&Layout> {
        self.terminal_layouts.by_thread.get(self.selected.as_ref()?)
    }

    fn edit_layout(&mut self, f: impl FnOnce(&mut Layout)) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let layout = self
            .terminal_layouts
            .by_thread
            .entry(thread_id.clone())
            .or_default();
        f(layout);
        if layout.count() == 0 {
            self.terminal_layouts.by_thread.remove(&thread_id);
        }
        self.terminal_layouts.save();
    }

    pub(crate) fn active_terminal_id(&self) -> Option<String> {
        self.terminal_layout()
            .map(|l| l.active.clone())
            .filter(|a| !a.is_empty())
    }

    pub(crate) fn focus_active_terminal(&self, tx: &mut Tx) {
        if let Some(active) = self.active_terminal_id() {
            tx.focus_when_shown(input_key(&active), false);
        }
    }

    /// Ctrl+J / Ctrl+`: opens the drawer (starting `term-1` the first time) or hides it.
    pub(crate) fn toggle_terminal(&mut self, tx: &mut Tx) {
        if self.selected.is_none() {
            return;
        }
        if self.terminal_open {
            self.hide_terminal(tx);
            return;
        }
        if self.terminal_layout().is_none_or(|l| l.count() == 0) {
            self.edit_layout(|l| {
                l.add();
            });
        }
        self.terminal_open = true;
        self.open_thread_terminals();
        self.focus_active_terminal(tx);
    }

    pub(crate) fn hide_terminal(&mut self, tx: &mut Tx) {
        self.terminal_open = false;
        tx.focus("composer", false);
    }

    /// "New Terminal" (Ctrl+N in a terminal).
    pub(crate) fn new_terminal(&mut self, tx: &mut Tx) {
        self.edit_layout(|l| {
            l.add();
        });
        self.terminal_open = true;
        self.open_thread_terminals();
        self.focus_active_terminal(tx);
    }

    /// "Split Terminal Horizontally / Vertically" (Ctrl+D, Ctrl+Shift+D in a terminal).
    pub(crate) fn split_terminal(&mut self, split: Split, tx: &mut Tx) {
        self.edit_layout(|l| {
            l.split(split);
        });
        self.open_thread_terminals();
        self.focus_active_terminal(tx);
    }

    pub(crate) fn activate_terminal(&mut self, terminal_id: &str, tx: &mut Tx) {
        let id = terminal_id.to_owned();
        self.edit_layout(|l| l.active = id);
        self.focus_active_terminal(tx);
    }

    pub(crate) fn cycle_terminal(&mut self, forward: bool, tx: &mut Tx) {
        self.edit_layout(|l| l.cycle(forward));
        self.focus_active_terminal(tx);
    }

    /// The close button and Ctrl+W: asks first when "Confirm terminal closing" is on.
    pub(crate) fn request_close_terminal(&mut self, terminal_id: &str, tx: &mut Tx) {
        if self.settings.confirm_terminal_close {
            self.terminal_close_confirm = Some(terminal_id.to_owned());
        } else {
            self.close_terminal(terminal_id, tx);
        }
    }

    /// Ends the shell, forgets its history and drops it from the layout; the last one closes
    /// the drawer.
    pub(crate) fn close_terminal(&mut self, terminal_id: &str, tx: &mut Tx) {
        self.terminal_close_confirm = None;
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        self.ochre.close_terminal(&thread_id, terminal_id);
        self.terminal_panes.screens.remove(terminal_id);
        self.terminal_panes.cells.remove(terminal_id);
        self.edit_layout(|l| l.remove(terminal_id));
        if self.terminal_layout().is_none() {
            self.hide_terminal(tx);
        } else {
            self.focus_active_terminal(tx);
        }
    }

    /// Starts (or reattaches to) every terminal of the selected thread's layout.
    pub(crate) fn open_thread_terminals(&mut self) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let ids: Vec<String> = self
            .terminal_layout()
            .map(|l| l.ids().cloned().collect())
            .unwrap_or_default();
        for terminal_id in ids {
            if self
                .ochre
                .terminal(&thread_id, &terminal_id)
                .is_some_and(|t| t.exit_status().is_none())
            {
                self.refresh_terminal(&terminal_id);
                continue;
            }
            // Spawning a shell takes a few hundred ms; its first output arrives as an update.
            self.terminal_panes.cells.remove(&terminal_id);
            let (ochre, thread_id) = (self.ochre.clone(), thread_id.clone());
            let (cols, rows) = (120, 30);
            self.spawn_message(async move {
                let opened = tokio::task::spawn_blocking(move || {
                    let result = ochre.open_terminal(&thread_id, &terminal_id, cols, rows);
                    (thread_id, terminal_id, result.map(|_| ()))
                })
                .await;
                match opened {
                    Ok((thread_id, terminal_id, Ok(()))) => Incoming::Update(Update::Terminal {
                        thread_id,
                        terminal_id,
                    }),
                    Ok((_, _, Err(error))) => Incoming::Failed(error.to_string()),
                    Err(error) => Incoming::Failed(error.to_string()),
                }
            });
        }
    }

    pub(crate) fn pane_terminal(&self, terminal_id: &str) -> Option<Arc<Terminal>> {
        self.ochre.terminal(self.selected.as_ref()?, terminal_id)
    }

    fn refresh_terminal(&mut self, terminal_id: &str) {
        if let Some(terminal) = self.pane_terminal(terminal_id) {
            self.terminal_panes
                .screens
                .insert(terminal_id.to_owned(), terminal.snapshot());
        }
    }

    /// A new terminal in the layout for a project action, active.
    pub(crate) fn add_terminal_for_action(&mut self) -> String {
        let mut id = String::new();
        self.edit_layout(|l| id = l.add());
        id
    }

    /// Terminals the engine opened on its own (the setup action, an agent's run) join the
    /// layout, each in a group of its own.
    pub(crate) fn adopt_thread_terminals(&mut self) {
        let Some(thread_id) = self.selected.clone() else {
            return;
        };
        let live: Vec<String> = self
            .ochre
            .terminal_ids(&thread_id)
            .into_iter()
            .filter(|id| {
                self.ochre
                    .terminal(&thread_id, id)
                    .is_some_and(|t| t.exit_status().is_none())
            })
            .collect();
        let missing: Vec<String> = live
            .into_iter()
            .filter(|id| {
                !self
                    .terminal_layout()
                    .is_some_and(|l| l.ids().any(|t| t == id))
            })
            .collect();
        if missing.is_empty() {
            return;
        }
        self.edit_layout(|l| {
            for id in missing {
                l.adopt(&id);
            }
        });
    }

    /// New output, or the shell exited: T3 closes a terminal whose shell exited.
    pub(crate) fn terminal_updated(
        &mut self,
        thread_id: &ThreadId,
        terminal_id: &str,
        tx: &mut Tx,
    ) {
        if self.selected.as_ref() != Some(thread_id) {
            return;
        }
        if !self
            .terminal_layout()
            .is_some_and(|l| l.ids().any(|t| t == terminal_id))
        {
            self.adopt_thread_terminals();
            if !self
                .terminal_layout()
                .is_some_and(|l| l.ids().any(|t| t == terminal_id))
            {
                return;
            }
        }
        let exited = self
            .pane_terminal(terminal_id)
            .is_some_and(|t| t.exit_status().is_some());
        if exited {
            self.close_terminal(terminal_id, tx);
        } else if self.terminal_open {
            self.refresh_terminal(terminal_id);
        }
    }

    pub(crate) fn resize_pane(&mut self, terminal_id: &str, cols: u16, rows: u16) -> bool {
        if self.terminal_panes.cells.get(terminal_id) == Some(&(cols, rows)) {
            return false;
        }
        self.terminal_panes
            .cells
            .insert(terminal_id.to_owned(), (cols, rows));
        if let Some(terminal) = self.pane_terminal(terminal_id) {
            if let Err(error) = terminal.resize(cols, rows) {
                self.error = Some(error.to_string());
            }
            self.terminal_panes
                .screens
                .insert(terminal_id.to_owned(), terminal.snapshot());
        }
        true
    }

    pub(crate) fn scroll_pane(&mut self, terminal_id: &str, delta: f32) -> bool {
        let Some(terminal) = self.pane_terminal(terminal_id) else {
            return false;
        };
        if delta == 0.0 {
            return true;
        }
        let lines = if delta.abs() < 1.0 {
            delta.signum() as i32
        } else {
            (delta / 18.0).round() as i32
        };
        terminal.scroll(lines);
        self.terminal_panes
            .screens
            .insert(terminal_id.to_owned(), terminal.snapshot());
        true
    }

    /// T3's terminal keybindings while a terminal has focus: Ctrl+D / Ctrl+Shift+D split,
    /// Ctrl+N new, Ctrl+W close, Ctrl+Alt+[ / ] previous and next.
    pub(crate) fn terminal_shortcut(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let mods = event.mods;
        if !(mods.ctrl || mods.cmd) {
            return false;
        }
        let key = match &event.key {
            rune::Key::Text(text) => text.chars().next().map(|c| c.to_ascii_lowercase()),
            rune::Key::Command(c) => Some(c.to_ascii_lowercase()),
            _ => None,
        };
        match (key, mods.shift, mods.alt) {
            (Some('d'), false, false) => self.split_terminal(Split::Horizontal, tx),
            (Some('d'), true, false) => self.split_terminal(Split::Vertical, tx),
            (Some('n'), false, false) => self.new_terminal(tx),
            (Some('w'), false, false) => {
                if let Some(active) = self.active_terminal_id() {
                    self.request_close_terminal(&active, tx);
                }
            }
            (Some('['), false, true) => self.cycle_terminal(false, tx),
            (Some(']'), false, true) => self.cycle_terminal(true, tx),
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_and_split_follow_t3() {
        let mut layout = Layout::default();
        assert_eq!(layout.split(Split::Horizontal).as_deref(), Some("term-1"));
        assert_eq!(layout.add(), "term-2");
        assert_eq!(layout.groups.len(), 2);
        assert_eq!(layout.split(Split::Vertical).as_deref(), Some("term-3"));
        assert_eq!(layout.groups[1].terminal_ids, ["term-2", "term-3"]);
        assert_eq!(layout.groups[1].split, Split::Vertical);
        layout.split(Split::Vertical);
        layout.split(Split::Vertical);
        // Four per group.
        assert_eq!(layout.split(Split::Vertical), None);
        assert_eq!(layout.groups[1].terminal_ids.len(), 4);
    }

    #[test]
    fn closing_picks_the_group_neighbour_then_the_list_neighbour() {
        let mut layout = Layout::default();
        layout.add(); // term-1
        layout.add(); // term-2
        layout.split(Split::Horizontal); // term-3 after term-2
        layout.active = "term-2".into();
        layout.remove("term-2");
        assert_eq!(layout.active, "term-3");
        layout.remove("term-3");
        assert_eq!(layout.active, "term-1");
        assert_eq!(layout.groups.len(), 1);
        // The lowest free number comes back.
        assert_eq!(layout.add(), "term-2");
        layout.cycle(true);
        assert_eq!(layout.active, "term-1");
        layout.cycle(false);
        assert_eq!(layout.active, "term-2");
    }

    #[test]
    fn labels_are_t3s() {
        assert_eq!(label("term-1"), "Terminal 1");
        assert_eq!(label("term-12-0f3a"), "Terminal 12");
        assert_eq!(label("custom"), "custom");
    }
}

/// A terminal selection in grid lines (negative into scrollback; scrolling does not move it)
/// and columns, from where the drag started to where it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Selection {
    pub(crate) anchor: (i32, usize),
    pub(crate) head: (i32, usize),
}

impl Selection {
    pub(crate) fn ordered(&self) -> ((i32, usize), (i32, usize)) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    /// The selected columns of grid line `line` (end exclusive), in a grid `cols` wide.
    pub(crate) fn columns(&self, line: i32, cols: usize) -> Option<(usize, usize)> {
        let ((l0, c0), (l1, c1)) = self.ordered();
        if line < l0 || line > l1 {
            return None;
        }
        let start = if line == l0 { c0 } else { 0 };
        let end = if line == l1 { (c1 + 1).min(cols) } else { cols };
        (start < end).then_some((start, end))
    }
}

/// T3's terminal context label: "Terminal 1 line 3", "Terminal 1 lines 3-5".
pub(crate) fn context_label(terminal: &str, line_start: usize, line_end: usize) -> String {
    if line_start == line_end {
        format!("{terminal} line {line_start}")
    } else {
        format!("{terminal} lines {line_start}-{line_end}")
    }
}

/// T3's terminal context block for a prompt (`<terminal_context>`, its legacy wire form; T3's
/// composer shows it as a chip, which Ochre's composer gets with roadmap item 2.6).
pub(crate) fn context_block(label: &str, text: &str) -> String {
    let body = text
        .replace("\r\n", "\n")
        .trim_matches('\n')
        .lines()
        .map(|line| format!("  {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!("<terminal_context>\n- {label}:\n{body}\n</terminal_context>")
}

impl AppState {
    /// Drag to select in a pane (`x`, `y` in the grid's own points).
    pub(crate) fn drag_select(
        &mut self,
        terminal_id: &str,
        drag: &rune::Drag,
        cell: (f32, f32),
        tx: &mut Tx,
    ) {
        let Some(screen) = self.terminal_panes.screens.get(terminal_id) else {
            return;
        };
        let col = ((drag.x / cell.0).floor().max(0.0) as usize).min(screen.cols.saturating_sub(1));
        let row = ((drag.y / cell.1).floor().max(0.0) as usize).min(screen.rows.saturating_sub(1));
        let point = (row as i32 - screen.display_offset as i32, col);
        match drag.phase {
            rune::Phase::Down => {
                self.terminal_panes.selections.remove(terminal_id);
                self.terminal_panes.drag_anchor = Some(point);
                if self.active_terminal_id().as_deref() != Some(terminal_id) {
                    self.activate_terminal(terminal_id, tx);
                }
            }
            rune::Phase::Move => {
                if let Some(anchor) = self.terminal_panes.drag_anchor
                    && anchor != point
                {
                    self.terminal_panes.selections.insert(
                        terminal_id.to_owned(),
                        Selection {
                            anchor,
                            head: point,
                        },
                    );
                }
            }
            rune::Phase::Up => self.terminal_panes.drag_anchor = None,
        }
    }

    /// The selection's text and T3's 1-based buffer line range.
    fn selected(&self, terminal_id: &str) -> Option<(String, usize, usize)> {
        let selection = self.terminal_panes.selections.get(terminal_id)?;
        let terminal = self.pane_terminal(terminal_id)?;
        let offset = terminal.snapshot().display_offset as i32;
        let ((l0, c0), (l1, c1)) = selection.ordered();
        let text = terminal.selection_text(
            ochre_engine::terminal::CellPoint {
                row: l0 + offset,
                col: c0,
            },
            ochre_engine::terminal::CellPoint {
                row: l1 + offset,
                col: c1,
            },
        );
        let history = terminal.history_lines() as i32;
        let line = |l: i32| (l + history + 1).max(1) as usize;
        Some((text, line(l0), line(l1)))
    }

    /// T3's "Select all": the whole buffer, scrollback included.
    fn select_all_terminal(&mut self, terminal_id: &str) {
        let Some(terminal) = self.pane_terminal(terminal_id) else {
            return;
        };
        let screen = terminal.snapshot();
        let top = -(terminal.history_lines() as i32);
        self.terminal_panes.selections.insert(
            terminal_id.to_owned(),
            Selection {
                anchor: (top, 0),
                head: (screen.rows as i32 - 1, screen.cols.saturating_sub(1)),
            },
        );
    }

    /// T3's terminal context menu: Add to chat, Copy, Paste, Select all, Jump to latest.
    pub(crate) fn terminal_menu(
        &mut self,
        terminal_id: &str,
        press: rune::PointerPress,
        tx: &mut Tx,
    ) {
        let has_selection = self.terminal_panes.selections.contains_key(terminal_id);
        let menu = rune::PopupMenu::new()
            .item(rune::PopupItem::new("add-to-chat", "Add to chat").enabled(has_selection))
            .item(rune::PopupItem::new("copy", "Copy").enabled(has_selection))
            .item(rune::PopupItem::new("paste", "Paste"))
            .item(rune::PopupItem::new("select-all", "Select all"))
            .item(rune::PopupItem::new("scroll-to-bottom", "Jump to latest"));
        let id = terminal_id.to_owned();
        tx.popup_menu(
            menu,
            press,
            move |state: &mut AppState, picked, tx: &mut Tx| match picked {
                Some("add-to-chat") => state.add_terminal_selection_to_chat(&id, tx),
                Some("copy") => {
                    if let Some((text, _, _)) = state.selected(&id) {
                        tx.copy(text);
                    }
                    tx.focus(input_key(&id), false);
                }
                Some("paste") => {
                    tx.focus(input_key(&id), false);
                    tx.request_paste();
                }
                Some("select-all") => {
                    state.select_all_terminal(&id);
                    tx.focus(input_key(&id), false);
                }
                Some("scroll-to-bottom") => {
                    if let Some(terminal) = state.pane_terminal(&id) {
                        terminal.scroll_to_bottom();
                        state
                            .terminal_panes
                            .screens
                            .insert(id.clone(), terminal.snapshot());
                    }
                    tx.focus(input_key(&id), false);
                }
                _ => {}
            },
        );
    }

    /// "Add to chat": the selection goes into the composer as T3's terminal context.
    fn add_terminal_selection_to_chat(&mut self, terminal_id: &str, tx: &mut Tx) {
        let Some((text, start, end)) = self.selected(terminal_id) else {
            return;
        };
        if text.trim().is_empty() {
            return;
        }
        // T3's terminal context chip ("Terminal 1 lines 3-5"), sent as its context block.
        let chip = context_label(&label(terminal_id), start, end);
        let block = context_block(&chip, &text);
        let end_at = self.composer.text.len();
        self.composer.set_caret(end_at);
        if !self.composer.text.is_empty() && !self.composer.text.ends_with([' ', '\n']) {
            self.composer.insert(" ");
        }
        self.composer.insert_pill(block, &chip);
        self.composer.insert(" ");
        self.composer_changed();
        self.terminal_panes.selections.remove(terminal_id);
        tx.focus("composer", false);
    }
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    #[test]
    fn selections_cover_whole_middle_lines() {
        let s = Selection {
            anchor: (2, 5),
            head: (0, 3),
        };
        assert_eq!(s.columns(0, 80), Some((3, 80)));
        assert_eq!(s.columns(1, 80), Some((0, 80)));
        assert_eq!(s.columns(2, 80), Some((0, 6)));
        assert_eq!(s.columns(3, 80), None);
    }

    #[test]
    fn context_follows_t3() {
        assert_eq!(context_label("Terminal 1", 3, 3), "Terminal 1 line 3");
        assert_eq!(context_label("Terminal 1", 3, 5), "Terminal 1 lines 3-5");
        assert_eq!(
            context_block("Terminal 1 lines 3-4", "\nls\r\nfile.txt\n"),
            "<terminal_context>\n- Terminal 1 lines 3-4:\n  ls\n  file.txt\n</terminal_context>"
        );
    }
}
