use ochre_i18n::{jsx, t};
use std::rc::Rc;

use crate::dialog::Dialog;
use ochre_wire::{CursorShape, DEFAULT_BACKGROUND, DEFAULT_FOREGROUND, Rgb, ScreenCell, ScreenRow};
use rune::{Color, Cursor, Drag, El, GridRow, Phase, Span, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Kit};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::terminals::{Group, MAX_PER_GROUP, Split, input_key, label};

/// T3's `ThreadTerminalDrawer`: the active group's panes, and once a thread has more than one
/// terminal, the terminal list on the right (`w-36`). No title bar: with one terminal its
/// four actions float at the top right.
pub(crate) fn terminal_drawer(state: &AppState, kit: &Kit, docked: bool) -> El {
    let resize_handle = el()
        .key("terminal-resize")
        .absolute(0.0, 0.0)
        .w_full()
        .h(6.0)
        .hit()
        .cursor(Cursor::ResizeNs)
        .on_drag(|state: &mut AppState, drag: &mut Drag, _| resize_terminal_drawer(state, drag));
    let height = |el: El| {
        if docked {
            el.h_full()
        } else {
            el.h(state.drawer_height())
        }
    };
    let Some(layout) = state.terminal_layout() else {
        return height(col().key("terminal-drawer").w_full())
            .center()
            .gap(8.0)
            .fill(kit.c.bg_deep)
            .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
            .child(
                text(jsx!("No terminal sessions for this thread yet."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            )
            .child(
                Button::new(t!("New Terminal"))
                    .variant(ButtonVariant::Outline)
                    .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.new_terminal(tx))
                    .build(kit),
            );
    };
    let active = layout.active.clone();
    let group = layout.active_group().cloned();
    let many = layout.count() > 1;

    let mut panes = match group.as_ref().map(|g| g.split) {
        Some(Split::Vertical) => col(),
        _ => row(),
    }
    .key("terminal-panes")
    .grow(1.0)
    .shrink()
    .min_w(0.0)
    .h_full()
    .min_h(0.0);
    let compact = state.compact();
    if many && !compact {
        panes = panes.border(1.0, kit.c.border_muted.alpha(0.7));
    }
    if let Some(group) = &group {
        for (index, terminal_id) in group.terminal_ids.iter().enumerate() {
            let is_active = *terminal_id == active;
            // A compact window shows one shell at a time, as T3's phone does.
            if compact && !is_active {
                continue;
            }
            let border = if is_active {
                kit.c.border_muted
            } else {
                kit.c.border_muted.alpha(0.7)
            };
            let sides = match (group.split, index) {
                (_, 0) => [0.0; 4],
                _ if compact => [0.0; 4],
                (Split::Horizontal, _) => [0.0, 0.0, 0.0, 1.0],
                (Split::Vertical, _) => [1.0, 0.0, 0.0, 0.0],
            };
            let id = terminal_id.clone();
            panes = panes.child(
                col()
                    .key(format!("terminal-pane-{terminal_id}"))
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .min_h(0.0)
                    .border_sides(sides, border)
                    .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                        state.activate_terminal(&id, tx)
                    })
                    .child(terminal_screen(state, terminal_id, kit)),
            );
        }
    }

    let mut body = row()
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .gap(6.0)
        .child(panes);
    if many && !compact {
        body = body.child(terminal_list(state, kit));
    }

    let mut drawer = height(col().key("terminal-drawer").w_full())
        .shrink()
        .min_h(0.0)
        .fill(kit.c.bg_deep)
        .border_sides(
            [if docked { 0.0 } else { 1.0 }, 0.0, 0.0, 0.0],
            // T3 draws the drawer's top edge at 17% of the text color so it reads as a boundary.
            kit.c.text_base.alpha(0.17),
        )
        .children(compact.then(|| switcher(state, kit)))
        .child(body)
        .children(
            state
                .touch()
                .then(|| crate::terminal_keys::rows(state, kit)),
        )
        .children((!docked).then_some(resize_handle));
    if !many && !compact {
        drawer = drawer.child(
            row()
                .absolute(0.0, 0.0)
                .w_full()
                .justify_end()
                .pt(8.0)
                .pr(8.0)
                .child(action_bar(state, kit, true)),
        );
    }
    drawer
}

/// A compact window's terminals in a row, over the open one, and the buttons that add and close.
fn switcher(state: &AppState, kit: &Kit) -> El {
    let mut tabs = row()
        .key("terminal-switcher")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(4.0)
        .scroll_x();
    for id in state.terminal_layout().into_iter().flat_map(|l| l.ids()) {
        let open = state.active_terminal_id().as_ref() == Some(id);
        let (name, target) = (label(id), id.clone());
        tabs = tabs.child(
            row()
                .key(format!("terminal-tab-{id}"))
                .role("tab")
                .label(name.clone())
                .checked(open)
                .focusable(true)
                .h(tap(28.0))
                .px(12.0)
                .center_y()
                .radius(kit.radius.md)
                .fill(if open {
                    kit.c.layer_02
                } else {
                    Color::TRANSPARENT
                })
                .hover(kit.c.hover)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.activate_terminal(&target, tx)
                })
                .child(text(name).font(kit.ty.small_medium).color(kit.c.text_base)),
        );
    }
    let button = |key: &'static str,
                  icon: &'static rune::Icon,
                  label: String,
                  on: fn(&mut AppState, &mut Tx)| {
        crate::view::icon_action_tx(icon, label, kit, on).key(key)
    };
    row()
        .w_full()
        .px(4.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(tabs)
        .child(button(
            "terminal-new",
            &icons::PLUS,
            t!("New Terminal"),
            |state, tx| state.new_terminal(tx),
        ))
        .child(button(
            "terminal-close",
            &icons::TRASH,
            t!("Close Terminal"),
            |state, tx| {
                if let Some(active) = state.active_terminal_id() {
                    state.request_close_terminal(&active, tx);
                }
            },
        ))
}

/// The four actions: split side by side, split stacked, new, close. `floating` is the bordered
/// bar shown over a lone terminal; otherwise they sit in the list's header.
fn action_bar(state: &AppState, kit: &Kit, floating: bool) -> El {
    let full = state
        .terminal_layout()
        .and_then(|l| l.active_group())
        .is_some_and(|g: &Group| g.terminal_ids.len() >= MAX_PER_GROUP);
    let horizontal = if full {
        t!(
            "Split Terminal Horizontally (max {max} per group)",
            max = MAX_PER_GROUP
        )
    } else {
        match state.shortcut_label("terminal.split") {
            Some(shortcut) => t!(
                "Split Terminal Horizontally ({shortcut})",
                shortcut = shortcut
            ),
            None => t!("Split Terminal Horizontally"),
        }
    };
    let vertical = if full {
        t!(
            "Split Terminal Vertically (max {max} per group)",
            max = MAX_PER_GROUP
        )
    } else {
        match state.shortcut_label("terminal.splitVertical") {
            Some(shortcut) => t!(
                "Split Terminal Vertically ({shortcut})",
                shortcut = shortcut
            ),
            None => t!("Split Terminal Vertically"),
        }
    };
    let button = |key: &'static str,
                  icon: &'static rune::Icon,
                  label: String,
                  enabled: bool,
                  first: bool,
                  on: fn(&mut AppState, &mut Tx)| {
        let mut b = el()
            .key(key)
            .role("button")
            .label(label.clone())
            .help(label)
            .focusable(enabled)
            .px(4.0)
            .py(if floating { 4.0 } else { 0.0 })
            .h_full()
            .center()
            .child(rune::icon(icon, 13.0).color(kit.c.icon_muted));
        if !first && !floating {
            b = b.border_sides([0.0, 0.0, 0.0, 1.0], kit.c.border_muted.alpha(0.7));
        }
        if enabled {
            b.hover(kit.c.hover)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| on(state, tx))
        } else {
            b.opacity(0.64)
        }
    };
    let divider = || floating.then(|| el().w(1.0).h(16.0).fill(kit.c.border_muted.alpha(0.8)));
    let mut bar = row()
        .key(if floating {
            "terminal-actions-floating"
        } else {
            "terminal-actions"
        })
        .center_y()
        .child(button(
            "terminal-split",
            &icons::SQUARE_SPLIT_HORIZONTAL,
            horizontal,
            !full,
            true,
            |state, tx| state.split_terminal(Split::Horizontal, tx),
        ))
        .children(divider())
        .child(button(
            "terminal-split-vertical",
            &icons::SQUARE_SPLIT_VERTICAL,
            vertical,
            !full,
            false,
            |state, tx| state.split_terminal(Split::Vertical, tx),
        ))
        .children(divider())
        .child(button(
            "terminal-new",
            &icons::PLUS,
            match state.shortcut_label("terminal.new") {
                Some(shortcut) => t!("New Terminal ({shortcut})", shortcut = shortcut),
                None => t!("New Terminal"),
            },
            true,
            false,
            |state, tx| state.new_terminal(tx),
        ))
        .children(divider())
        .child(button(
            "terminal-close",
            &icons::TRASH,
            match state.shortcut_label("terminal.close") {
                Some(shortcut) => t!("Close Terminal ({shortcut})", shortcut = shortcut),
                None => t!("Close Terminal"),
            },
            true,
            false,
            |state, tx| {
                if let Some(active) = state.active_terminal_id() {
                    state.request_close_terminal(&active, tx);
                }
            },
        ))
        .children(divider())
        // T3's "Hide Terminal": the drawer goes away and its terminals keep running.
        .child(button(
            "terminal-hide",
            &icons::CLOSE,
            match state.shortcut_label("terminal.toggle") {
                Some(shortcut) => t!("Hide Terminal ({shortcut})", shortcut = shortcut),
                None => t!("Hide Terminal"),
            },
            true,
            false,
            |state, tx| state.toggle_terminal(tx),
        ));
    if floating {
        bar = bar
            .radius(kit.radius.md)
            .border(1.0, kit.c.border_muted.alpha(0.8))
            .fill(kit.c.bg_base);
    } else {
        bar = bar.h_full();
    }
    bar
}

/// T3's terminal list: groups (when there is more than one, or one is split) with their
/// terminals, the active one highlighted.
fn terminal_list(state: &AppState, kit: &Kit) -> El {
    let Some(layout) = state.terminal_layout() else {
        return el();
    };
    let headers = layout.groups.len() > 1 || layout.groups.iter().any(|g| g.terminal_ids.len() > 1);
    let active_group = layout.active_group().map(|g| g.id.clone());
    let mut list = col().w_full().px(4.0).py(4.0).gap(2.0);
    for group in &layout.groups {
        let mut block = col().w_full().gap(2.0).pb(2.0);
        if headers {
            let (name, icon) = match (group.terminal_ids.len(), group.split) {
                (1, _) => (
                    &t!("Single", context = "terminal group with one terminal"),
                    &icons::SQUARE,
                ),
                (_, Split::Vertical) => (
                    &t!("Stacked", context = "terminals split vertically"),
                    &icons::SQUARE_SPLIT_VERTICAL,
                ),
                (_, Split::Horizontal) => (
                    &t!("Side by side", context = "terminals split horizontally"),
                    &icons::SQUARE_SPLIT_HORIZONTAL,
                ),
            };
            let is_active = active_group.as_deref() == Some(group.id.as_str());
            let first = group.terminal_ids.first().cloned().unwrap_or_default();
            let target = if group.terminal_ids.contains(&layout.active) {
                layout.active.clone()
            } else {
                first
            };
            block = block.child(
                row()
                    .key(format!("terminal-group-{}", group.id))
                    .role("button")
                    .label(name)
                    .focusable(true)
                    .w_full()
                    .h(tap(22.0))
                    .px(6.0)
                    .gap(4.0)
                    .center_y()
                    .radius(kit.radius.sm)
                    .fill(if is_active {
                        kit.c.layer_02.alpha(0.5)
                    } else {
                        Color::TRANSPARENT
                    })
                    .hover(kit.c.layer_02.alpha(0.4))
                    .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                        state.activate_terminal(&target, tx)
                    })
                    .child(rune::icon(icon, 12.0).color(if is_active {
                        kit.c.text_base
                    } else {
                        kit.c.text_muted
                    }))
                    .child(
                        text(name)
                            .font(rune::TextStyle::new(10.0, 400.0).lh(14.0))
                            .color(if is_active {
                                kit.c.text_base
                            } else {
                                kit.c.text_muted
                            })
                            .grow(1.0),
                    )
                    .child(
                        text(group.terminal_ids.len().to_string())
                            .font(rune::TextStyle::new(9.0, 400.0).lh(12.0))
                            .color(kit.c.text_muted),
                    ),
            );
        }
        for terminal_id in &group.terminal_ids {
            let is_active = *terminal_id == layout.active;
            let name = label(terminal_id);
            let close_label = if let (true, Some(shortcut)) =
                (is_active, state.shortcut_label("terminal.close"))
            {
                t!(
                    "Close {terminal} ({shortcut})",
                    terminal = name,
                    shortcut = shortcut
                )
            } else {
                t!("Close {terminal}", terminal = name)
            };
            let (pick, close) = (terminal_id.clone(), terminal_id.clone());
            block = block.child(
                row()
                    .key(format!("terminal-row-{terminal_id}"))
                    .w_full()
                    .h(24.0)
                    .pl(6.0)
                    .pr(8.0)
                    .gap(2.0)
                    .center_y()
                    .radius(kit.radius.md)
                    .fill(if is_active {
                        kit.c.layer_02
                    } else {
                        Color::TRANSPARENT
                    })
                    .hover(kit.c.layer_02.alpha(0.6))
                    .child(
                        el().key(format!("terminal-row-close-{terminal_id}"))
                            .role("button")
                            .label(close_label.clone())
                            .help(close_label)
                            .focusable(true)
                            .size(16.0, 16.0)
                            .center()
                            .radius(kit.radius.sm)
                            .hover(kit.c.hover)
                            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                                state.request_close_terminal(&close, tx)
                            })
                            .child(
                                rune::icon(&icons::TERMINAL_SQUARE, 12.0).color(if is_active {
                                    kit.c.text_base
                                } else {
                                    kit.c.text_muted
                                }),
                            ),
                    )
                    .child(
                        row()
                            .key(format!("terminal-row-pick-{terminal_id}"))
                            .role("button")
                            .label(name.clone())
                            .focusable(true)
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .h_full()
                            .center_y()
                            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                                state.activate_terminal(&pick, tx)
                            })
                            .child(
                                text(name)
                                    .font(kit.ty.small)
                                    .color(if is_active {
                                        kit.c.text_base
                                    } else {
                                        kit.c.text_muted
                                    })
                                    .truncate(),
                            ),
                    ),
            );
        }
        list = list.child(block);
    }
    col()
        .key("terminal-list")
        .w(144.0)
        .h_full()
        .shrink()
        .border(1.0, kit.c.border_muted.alpha(0.7))
        .fill(kit.c.layer_01.alpha(0.1))
        .child(
            row()
                .w_full()
                .h(22.0)
                .justify_end()
                .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted.alpha(0.7))
                .child(action_bar(state, kit, false)),
        )
        .child(
            col()
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .scroll(rune::ScrollSpec::default())
                .child(list),
        )
}

/// T3's close confirmation (`terminalCloseConfirm.ts`).
pub(crate) fn close_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(terminal_id) = state.terminal_close_confirm.clone() else {
        return;
    };
    let name = label(&terminal_id);
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(t!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.terminal_close_confirm = None)
                .build(kit),
        )
        .child(
            Button::new(t!("Close terminal"))
                .variant(ButtonVariant::Danger)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.close_terminal(&terminal_id, tx)
                })
                .build(kit),
        );
    Dialog::new(
        "close-terminal",
        t!("Close terminal \"{label}\"?", label = name),
    )
    .description(t!("This stops the running process and clears its history."))
    .width(440.0)
    .fit()
    .open(true)
    .on_close(|state: &mut AppState| state.terminal_close_confirm = None)
    .child(actions)
    .build(kit, overlays);
}

fn resize_terminal_drawer(state: &mut AppState, drag: &mut Drag) {
    match drag.phase {
        Phase::Down => drag.data = state.terminal_height,
        // T3's 180 px floor; the cap keeps the composer on screen.
        Phase::Move => state.terminal_height = (drag.data - drag.dy).max(180.0),
        Phase::Up if drag.cancelled() => state.terminal_height = drag.data,
        Phase::Up => {
            state.terminal_height = state.drawer_height();
            state.settings.panel_widths.terminal_height = state.terminal_height.round() as u16;
            state.save_settings();
        }
    }
}

impl AppState {
    /// The drawer's height: what was dragged or remembered, between T3's 180 floor and three
    /// quarters of the window.
    pub(crate) fn drawer_height(&self) -> f32 {
        let window = self.browser.window_size()[1];
        let cap = if window > 0.0 { window * 0.75 } else { 560.0 };
        self.terminal_height.clamp(180.0, cap.max(180.0))
    }
}

/// Remembers that the keyboard was in this terminal, for when its thread opens again.
fn note_focus(terminal_id: &str) -> impl Fn(&mut AppState, bool, &mut Tx) + 'static {
    let id = terminal_id.to_owned();
    move |state, focused, _| {
        if focused {
            state.note_focus(crate::thread_focus::Owner::Terminal(id.clone()));
        }
    }
}

pub(crate) fn terminal_screen(state: &AppState, terminal_id: &str, kit: &Kit) -> El {
    let Some(screen) = state.terminal_panes.screen(terminal_id) else {
        // Holds the pane's focus key until the shell draws, so a new terminal has focus (and its
        // shortcuts) at once.
        let key_id = terminal_id.to_owned();
        let placeholder = col()
            .key(input_key(terminal_id))
            .focusable(true)
            .on_focus_change(note_focus(terminal_id))
            .on_key(move |state: &mut AppState, event, tx| state.terminal_key(&key_id, event, tx))
            .w_full()
            .h_full()
            .center()
            .child(
                text(t!("Starting terminal…"))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            );
        // Nested as the grid is, so the focused element keeps its place when the grid comes.
        return col()
            .w_full()
            .h_full()
            .px(8.0)
            .py(4.0)
            .child(el().w_full().h_full().child(placeholder));
    };
    let mono = crate::theme::terminal_style(kit, &state.settings.appearance.typography);
    // The rows draw in the terminal's own font.
    let term_kit = {
        let mut k = kit.clone();
        k.ty.mono = mono;
        k
    };
    let kit = &term_kit;
    let cell_w = rune::text::measure("M", &[], mono, None).0.max(1.0);
    let cell_h = mono.line_px().max(1.0);
    let selection = state.terminal_panes.selections.get(terminal_id).copied();
    let hover = state.terminal_panes.hover.get(terminal_id);
    let covered = {
        let text: Vec<Vec<char>> = match crate::broadcast::hides_private() {
            true => (screen.rows_cells.iter())
                .map(|r| r.cells.iter().map(|c| c.ch).collect())
                .collect(),
            false => Vec::new(),
        };
        crate::broadcast::rows(&text)
    };
    let rows = screen
        .rows_cells
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let blanked;
            let row = match covered.get(index).filter(|c| !c.is_empty()) {
                Some(columns) => {
                    blanked = blank(row, columns);
                    &blanked
                }
                None => row,
            };
            let line = index as i32 - screen.display_offset as i32;
            let selected = selection.and_then(|s| s.columns(line, screen.cols));
            // T3 underlines the link under the pointer.
            match hover.filter(|h| h.row == index) {
                Some(h) => {
                    let mut underlined = row.clone();
                    for cell in underlined.cells.iter_mut().take(h.end).skip(h.start) {
                        cell.underline = true;
                    }
                    Rc::new(terminal_row(&underlined, selected, kit))
                }
                None => Rc::new(terminal_row(row, selected, kit)),
            }
        })
        .collect::<Vec<_>>();
    let (drag_id, menu_id) = (terminal_id.to_owned(), terminal_id.to_owned());
    let (move_id, leave_id) = (terminal_id.to_owned(), terminal_id.to_owned());
    let (key_id, wheel_id, layout_id) = (
        terminal_id.to_owned(),
        terminal_id.to_owned(),
        terminal_id.to_owned(),
    );
    let mut grid = rune::grid(
        screen.cols.min(u16::MAX as usize) as u16,
        cell_w,
        cell_h,
        rows,
    )
    .key(input_key(terminal_id))
    .label(t!("Terminal output. Type to send keys to the shell."))
    .w(screen.cols as f32 * cell_w)
    .h(screen.rows_cells.len() as f32 * cell_h)
    .focusable(true)
    .focus_ring(1.0, 0.0, kit.c.border_focus)
    .on_focus_change(note_focus(terminal_id))
    .on_key(move |state: &mut AppState, event, tx| state.terminal_key(&key_id, event, tx))
    .on_drag(move |state: &mut AppState, drag: &mut Drag, tx: &mut Tx| {
        if state.touch() {
            // A finger scrolls; the menu a long press opens copies.
            return state.pan_terminal(&drag_id, drag, cell_h);
        }
        state.drag_select(&drag_id, drag, (cell_w, cell_h), tx)
    })
    .on_secondary_press(move |state: &mut AppState, press, tx: &mut Tx| {
        state.terminal_menu(&menu_id, press, tx)
    })
    .on_pointer_move_local(move |state: &mut AppState, at, tx: &mut Tx| {
        state.terminal_hover(&move_id, at.x, at.y, (cell_w, cell_h), tx);
    })
    .on_hover_change(move |state: &mut AppState, inside, _tx: &mut Tx| {
        if !inside {
            state.terminal_hover_leave(&leave_id);
        }
    })
    .on_wheel(move |state: &mut AppState, event, tx| {
        let handled = state.scroll_pane(&wheel_id, event.dy);
        if event.dy == 0.0 {
            tx.live_only();
        }
        handled
    });
    if hover.is_some() {
        grid = grid.cursor(rune::Cursor::Pointer);
    }
    if screen.cursor.visible {
        grid = grid.grid_caret(
            screen.cursor.col.min(u16::MAX as usize) as u16,
            screen.cursor.row.min(u16::MAX as usize) as u16,
        );
    }
    let mut surface = el()
        .w_full()
        .h_full()
        .on_layout_tx(move |state: &mut AppState, [_, _, width, height], tx| {
            let cols = ((width - 16.0) / cell_w)
                .floor()
                .clamp(2.0, u16::MAX as f32) as u16;
            let rows = (height / cell_h).floor().clamp(1.0, u16::MAX as f32) as u16;
            if !state.resize_pane(&layout_id, cols, rows) {
                tx.live_only();
            }
        })
        .child(grid);
    if screen.cursor.visible && screen.display_offset == 0 {
        surface = surface.child(terminal_cursor(screen, cell_w, cell_h, kit));
    }
    col().w_full().h_full().px(8.0).py(4.0).child(surface)
}

/// Broadcast mode's cover over a row's `columns`: blanks on grey.
fn blank(row: &ScreenRow, columns: &[std::ops::Range<usize>]) -> ScreenRow {
    let mut row = row.clone();
    for cell in columns.iter().flat_map(|r| r.clone()) {
        if let Some(cell) = row.cells.get_mut(cell) {
            cell.ch = ' ';
            cell.underline = false;
            cell.bg = COVERED;
        }
    }
    row
}

fn terminal_row(row: &ScreenRow, selected: Option<(usize, usize)>, kit: &Kit) -> GridRow {
    let mut source = String::new();
    let mut spans = Vec::new();
    let mut fills = Vec::new();
    let mut start = 0;
    while start < row.cells.len() {
        let mut end = start + 1;
        while end < row.cells.len() && same_style(&row.cells[start], &row.cells[end]) {
            end += 1;
        }
        let byte_start = source.len();
        for cell in &row.cells[start..end] {
            source.push(cell.ch);
        }
        let first = &row.cells[start];
        // The shell's default colours follow the theme, as T3 maps its terminal palette.
        let fg = if first.fg == DEFAULT_FOREGROUND {
            kit.c.text_base
        } else {
            rgb(first.fg)
        };
        let mut span = Span::new(byte_start, source.len()).color(fg);
        if first.bold {
            span = span.bold();
        }
        if first.italic {
            span = span.italic();
        }
        if first.underline {
            span = span.underline(fg);
        }
        spans.push(span);
        if first.bg != DEFAULT_BACKGROUND {
            fills.push((start, end, rgb(first.bg)));
        }
        start = end;
    }

    let mut result = GridRow::new(source, spans, kit.ty.mono);
    for (start, end, color) in fills {
        result = result.fill(start as u16, end as u16, color);
    }
    if let Some((start, end)) = selected {
        result = result.fill(start as u16, end as u16, selection_color(kit));
    }
    for (column, cell) in row.cells.iter().enumerate() {
        let width = terminal_char_width(cell.ch);
        if width > 1 {
            let mut style = kit.ty.mono;
            style.weight = if cell.bold { 600.0 } else { 400.0 };
            style.italic = cell.italic;
            result = result.cell(
                column as u16,
                width as u16,
                cell.ch.to_string(),
                style,
                rgb(cell.fg),
            );
        }
    }
    result
}

/// T3's `--terminal-selection-background`: rgba(180, 203, 255, 0.25) dark, rgba(37, 63, 99, 0.2)
/// light.
fn selection_color(kit: &Kit) -> Color {
    let dark = kit.c.text_base.r > 0.5;
    let rgb_of = |r: u8, g: u8, b: u8| rgb(Rgb { r, g, b });
    if dark {
        rgb_of(180, 203, 255).alpha(0.25)
    } else {
        rgb_of(37, 63, 99).alpha(0.2)
    }
}

fn same_style(left: &ScreenCell, right: &ScreenCell) -> bool {
    left.fg == right.fg
        && left.bg == right.bg
        && left.bold == right.bold
        && left.italic == right.italic
        && left.underline == right.underline
}

/// `broadcast`'s grey, as a cell holds one.
const COVERED: Rgb = Rgb::new(0x80, 0x80, 0x80);

fn rgb(color: Rgb) -> Color {
    Color {
        r: rune::color::srgb_decode(f32::from(color.r) / 255.0),
        g: rune::color::srgb_decode(f32::from(color.g) / 255.0),
        b: rune::color::srgb_decode(f32::from(color.b) / 255.0),
        a: 1.0,
    }
}

fn terminal_cursor(screen: &ochre_wire::Screen, cell_w: f32, cell_h: f32, kit: &Kit) -> El {
    let x = screen.cursor.col as f32 * cell_w;
    let y = screen.cursor.row as f32 * cell_h;
    let color = kit.c.text_base.alpha(0.58);
    match screen.cursor.shape {
        CursorShape::Block => el().absolute(x, y).size(cell_w, cell_h).fill(color),
        CursorShape::Beam => el().absolute(x, y).size(2.0, cell_h).fill(color),
        CursorShape::Underline => el()
            .absolute(x, y + cell_h - 2.0)
            .size(cell_w, 2.0)
            .fill(color),
        CursorShape::Hollow => el().absolute(x, y).size(cell_w, cell_h).border(1.0, color),
        CursorShape::Hidden => el(),
    }
}

fn terminal_char_width(character: char) -> usize {
    let value = character as u32;
    if value == 0
        || (0x0300..=0x036f).contains(&value)
        || (0x200b..=0x200f).contains(&value)
        || (0xfe00..=0xfe0f).contains(&value)
    {
        0
    } else if (0x1100..=0x115f).contains(&value)
        || (0x2e80..=0xa4cf).contains(&value)
        || (0xac00..=0xd7a3).contains(&value)
        || (0xf900..=0xfaff).contains(&value)
        || (0xfe10..=0xfe6f).contains(&value)
        || (0xff00..=0xff60).contains(&value)
        || (0xffe0..=0xffe6).contains(&value)
        || (0x1f300..=0x1faff).contains(&value)
        || (0x20000..=0x3fffd).contains(&value)
    {
        2
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::terminal_char_width;

    #[test]
    fn terminal_cells_account_for_wide_and_combining_characters() {
        assert_eq!(terminal_char_width('a'), 1);
        assert_eq!(terminal_char_width('界'), 2);
        assert_eq!(terminal_char_width('\u{301}'), 0);
    }
}
