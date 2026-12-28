//! The compact window: one screen at a time under a bar with Back, as T3's mobile app has it.
//! `layout.rs` decides which screen; this draws the frame around it. The screens themselves are
//! the wide window's own views.

use ochre_i18n::t;
use rune::{Color, El, Icon, SwipeEdge, TextStyle, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::layout::{Page, Screen, Swipe, tap};
use crate::shelf::Place;
use crate::theme::{Look, Side};
use crate::view::{glyph, non_empty_title};

/// A bar's height (T3's `AppBar`).
const BAR: f32 = 52.0;
/// Room at the end of the thread list for the button over it.
pub(crate) const COMPOSE_ROOM: f32 = 84.0;

pub(crate) fn bar_height() -> f32 {
    crate::frame::bar(BAR)
}

/// The window's one screen.
pub(crate) fn screen(state: &AppState, look: &Look, overlays: &mut Vec<El>) -> El {
    let kit = &look.kit;
    let top = state.top_screen();
    let home = matches!(top, Screen::List);
    let [inset_top, inset_right, inset_bottom, inset_left] = state.phone.layout.get().insets;
    let body = match top {
        Screen::List => crate::sidebar::sidebar(state, look),
        Screen::Panel | Screen::PanelFile => {
            if state.right_panel_open() {
                let from = overlays.len();
                let panel = crate::files::right_panel(state, kit, overlays);
                state.browser.track(overlays, from, "right-panel", false);
                panel
            } else {
                col()
                    .key("compact-launcher")
                    .w_full()
                    .h_full()
                    .child(bar(state, kit, &t!("Open a surface"), None))
                    .child(crate::view::surface_launcher(state, kit, overlays))
            }
        }
        Screen::Terminal => terminal(state, kit),
        Screen::Page(page) | Screen::Detail(page) => page_screen(state, page, kit, overlays),
        _ => crate::view::main_area(state, kit),
    };
    let tabs = (!state.phone.layout.get().keyboard && tabs_shown(state, top))
        .then(|| tab_bar(state, look));
    col()
        .key("compact")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(if home { look.side.bg } else { kit.c.bg_base })
        .pt(inset_top)
        .pr(inset_right)
        .pb(inset_bottom)
        .pl(inset_left)
        .child(
            col()
                .key("compact-screen")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .child(body)
                .children(home.then(|| compose_button(state, look)).flatten())
                .children(home.then(|| undo_notice(state, kit)).flatten()),
        )
        .children(tabs)
}

/// The tabs stay while a page opened from them shows its first screen.
fn tabs_shown(state: &AppState, top: Screen) -> bool {
    match top {
        Screen::List => true,
        Screen::Page(_) => !state.chat_open(),
        _ => false,
    }
}

/// A screen's bar: Back, what it shows, and its own buttons.
pub(crate) fn bar(state: &AppState, kit: &Kit, title: &str, trailing: Option<El>) -> El {
    // A tab's first screen has nothing to go back to but another tab.
    let root = matches!(state.top_screen(), Screen::Page(_)) && !state.chat_open();
    row()
        .key("compact-bar")
        .w_full()
        .h(bar_height())
        .pl(crate::frame::start(if root { 16.0 } else { 4.0 }))
        .pr(crate::frame::end(4.0))
        .gap(4.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .children((!root).then(|| back(kit)))
        .child(
            text(title.to_owned())
                .key("compact-title")
                .role("heading")
                .font(title_font(kit))
                .color(kit.c.text_base)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .children(trailing)
}

pub(crate) fn title_font(kit: &Kit) -> TextStyle {
    TextStyle {
        size: (kit.ty.ui.size * 1.1).round(),
        weight: 600.0,
        ..kit.ty.ui_medium
    }
}

pub(crate) fn back(kit: &Kit) -> El {
    button(
        "compact-back",
        &icons::ARROW_LEFT,
        &t!("Back"),
        kit,
        |state, tx| {
            state.go_up(tx);
        },
    )
}

/// A bar's button.
pub(crate) fn button(
    key: &'static str,
    icon: &'static Icon,
    label: &str,
    kit: &Kit,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .help(label)
        .focusable(true)
        .size(tap(36.0), tap(36.0))
        .center()
        .radius(kit.radius.lg)
        .hover(kit.c.hover)
        .on_press_tx(on_press)
        .child(glyph(icon, 20.0, kit.c.icon_base))
}

/// The thread's bar: its title over its project, both opening its menu.
pub(crate) fn thread_bar(
    state: &AppState,
    kit: &Kit,
    title: String,
    subtitle: Option<String>,
) -> El {
    let mut name = col()
        .key("thread-actions")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .justify_center()
        .child(
            text(title.clone())
                .key("compact-title")
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .truncate(),
        )
        .children(subtitle.map(|project| {
            text(project)
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .truncate()
        }));
    if let Some(summary) = state.thread.as_ref().map(|t| t.summary.clone()) {
        name = name
            .role("button")
            .label(format!("{title}, {}", t!("Thread actions")))
            .focusable(true)
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                let menu = crate::view::thread_popup_menu(state, &summary);
                let id = summary.thread.id.clone();
                state.show_menu(
                    tx,
                    menu,
                    "thread-actions",
                    move |state: &mut AppState, picked, tx| {
                        state.thread_menu_pick(id.clone(), picked, tx)
                    },
                );
            });
    }
    let started = state.thread.is_some();
    row()
        .key("compact-bar")
        .w_full()
        .h(bar_height())
        .pl(crate::frame::start(4.0))
        .pr(crate::frame::end(4.0))
        .gap(2.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(back(kit))
        .child(name)
        .children(started.then(|| {
            button(
                "toggle-thread-details",
                &icons::INFO,
                &t!("Toggle thread details"),
                kit,
                |state, _| state.toggle_thread_details(),
            )
        }))
        .children(started.then(|| {
            button(
                "toggle-right-panel",
                &icons::PANEL,
                &t!("Toggle right panel"),
                kit,
                |state, _| state.toggle_right_panel(),
            )
        }))
}

fn page_screen(state: &AppState, page: Page, kit: &Kit, overlays: &mut Vec<El>) -> El {
    match page {
        Page::Usage => crate::usage_page::page(state, kit, overlays),
        Page::PullRequests => crate::pr_page::page(state, kit, overlays),
        Page::Issues => crate::issue_page::page(state, kit, overlays),
        Page::Workflows => crate::workflows_ui::page(state, kit),
        Page::Settings => crate::settings_view::settings_page(state, kit, overlays),
    }
}

fn terminal(state: &AppState, kit: &Kit) -> El {
    col()
        .key("compact-terminal")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(bar(state, kit, &t!("Terminal"), None))
        .child(
            col()
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .child(crate::terminal_view::terminal_drawer(state, kit, true)),
        )
}

/// T3's tab bar: Chats, the pages the person has not hidden, and Settings.
fn tab_bar(state: &AppState, look: &Look) -> El {
    let kit = &look.kit;
    let shown = |id: &str| !state.settings.hidden_navigation.iter().any(|h| h == id);
    let mut tabs: Vec<(Option<Page>, &'static Icon, String)> = vec![(
        None,
        &icons::MESSAGE,
        t!("Chats", context = "navigation tab, list of chat threads"),
    )];
    if shown("pullRequests") {
        tabs.push((
            Some(Page::PullRequests),
            &icons::GIT_PR,
            t!("PRs", context = "navigation tab, pull requests"),
        ));
    }
    if shown("usage") {
        tabs.push((Some(Page::Usage), &icons::CHART, ochre_i18n::jsx!("Usage")));
    }
    if shown("issues") {
        tabs.push((Some(Page::Issues), &icons::CIRCLE_DOT, t!("Issues")));
    }
    tabs.push((Some(Page::Settings), &icons::SETTINGS, t!("Settings")));
    let open = state.page_shown();
    let mut bar = row()
        .key("compact-tabs")
        .role("tablist")
        .w_full()
        .h(56.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted);
    for (page, icon, label) in tabs {
        let here = open == page;
        let color = if here {
            kit.c.text_base
        } else {
            kit.c.text_muted
        };
        bar = bar.child(
            col()
                .key(match page {
                    None => "tab-chats",
                    Some(Page::PullRequests) => "open-pull-requests",
                    Some(Page::Usage) => "open-usage",
                    Some(Page::Issues) => "open-issues",
                    Some(_) => "open-settings",
                })
                .role("tab")
                .label(label.clone())
                .checked(here)
                .focusable(true)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .h(52.0)
                .gap(2.0)
                .center()
                .radius(kit.radius.lg)
                .hover(kit.c.hover)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| state.open_page(page, tx))
                .child(glyph(icon, 20.0, color))
                .child(
                    text(label)
                        .font(TextStyle {
                            // "Einstellungen" on a small phone.
                            size: if state.phone.layout.get().width < 380.0 {
                                10.0
                            } else {
                                11.0
                            },
                            line_height: 14.0,
                            ..kit.ty.small_medium
                        })
                        .color(color)
                        .truncate(),
                ),
        );
    }
    bar
}

/// "New thread", under the thumb.
fn compose_button(state: &AppState, look: &Look) -> Option<El> {
    let kit = &look.kit;
    if crate::start_screen::shown(state) {
        return None;
    }
    let label = t!("New thread");
    let shadow = if state.cpu_canvas { 0.0 } else { 0.25 };
    Some(
        el().key("new-thread")
            .pin(None, None, Some(16.0), Some(16.0))
            .role("button")
            .label(label.clone())
            .help(label)
            .focusable(true)
            .size(56.0, 56.0)
            .center()
            .radius(28.0)
            .fill(kit.c.bg_accent)
            .shadow(4.0, 12.0, Color::BLACK.alpha(shadow))
            .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.sidebar_new_thread(false, tx))
            .child(glyph(&icons::COMPOSE, 22.0, kit.c.submit_fg)),
    )
}

/// T3's undo toast after a swipe or a menu action.
fn undo_notice(state: &AppState, kit: &Kit) -> Option<El> {
    let (kind, threads) = state.undo_shown()?;
    let said = kind.summary(threads);
    Some(
        row()
            .key("undo-notice")
            .role("status")
            .label(said.clone())
            // Clear of the button beside it.
            .pin(Some(16.0), None, Some(84.0), Some(20.0))
            .h(48.0)
            .pl(16.0)
            .pr(4.0)
            .gap(8.0)
            .center_y()
            .radius(kit.radius.xl)
            .fill(kit.c.bg_inverse)
            .shadow(4.0, 12.0, Color::BLACK.alpha(0.25))
            .child(
                text(said)
                    .font(kit.ty.ui)
                    .color(kit.c.text_inverse)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
            )
            .child(
                el().key("undo-button")
                    .role("button")
                    .label(t!("Undo"))
                    .focusable(true)
                    .h(44.0)
                    .px(12.0)
                    .center()
                    .on_press(|state: &mut AppState| state.undo_last())
                    .child(
                        text(t!("Undo"))
                            .font(kit.ty.ui_medium)
                            .color(kit.c.text_inverse),
                    ),
            ),
    )
}

/// The home screen's bar (T3's: the app's name, and what the list's filters and menus need).
pub(crate) fn home_bar(state: &AppState, look: &Look) -> El {
    let kit = &look.kit;
    let commands = crate::projects::lucide_icon("command").unwrap_or(&icons::SLIDERS);
    let scope_label = crate::scope_picker::trigger_label(state);
    row()
        .w_full()
        .h(bar_height())
        .pl(crate::frame::start(16.0))
        .pr(crate::frame::end(8.0))
        .gap(4.0)
        .center_y()
        .child(
            text("Ochre")
                .font(TextStyle {
                    size: 20.0,
                    line_height: 28.0,
                    weight: 600.0,
                    ..kit.ty.ui_medium
                })
                .color(look.side.fg),
        )
        .child(el().grow(1.0))
        .child(
            el().key("project-scope")
                .role("button")
                .label(scope_label.clone())
                .help(scope_label)
                .focusable(true)
                .size(tap(36.0), tap(36.0))
                .center()
                .radius(kit.radius.lg)
                .hover(look.side.row_hover)
                .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                    state.open_scope_picker();
                    tx.focus_when_shown("scope-search", true);
                })
                .child(crate::scope_picker::trigger_icon(state, kit, &look.side)),
        )
        .child(button(
            "open-palette",
            commands,
            &t!("Command palette"),
            kit,
            |state, tx| state.toggle_palette(tx),
        ))
}

// ---- Swipe actions ----

/// How far a row slides to show one button, and how much of its width a finger must drag it to
/// run the first one without it.
const SWIPE_BUTTON: f32 = 80.0;
const FULL_SWIPE: f32 = 0.6;
/// Less than this and the row goes back.
const SWIPE_OPENS: f32 = 48.0;

/// A swipe's buttons (T3's `resolveThreadListSwipeActions`): the one a full swipe runs, and
/// whether Snooze stands beside it. Only what can be undone: archive and delete stay in the menu.
fn swipe_action(place: Place) -> Option<(ochre_wire::threads::ShelfAction, bool)> {
    use ochre_wire::threads::ShelfAction;
    match place {
        Place::Working => None,
        Place::Snoozed => Some((ShelfAction::Wake, false)),
        Place::Settled => Some((ShelfAction::Unsettle, false)),
        Place::Pinned | Place::Active => Some((ShelfAction::Settle, true)),
    }
}

#[derive(Debug, PartialEq)]
enum Released {
    Closed,
    Open,
    Run,
}

/// Where a row let go `shift` to the left ends up. `travel` is how far this finger brought it.
fn released(shift: f32, travel: f32, width: f32, buttons: f32) -> Released {
    if shift >= width * FULL_SWIPE && travel >= width * FULL_SWIPE - buttons {
        Released::Run
    } else if shift >= SWIPE_OPENS {
        Released::Open
    } else {
        Released::Closed
    }
}

/// Puts a thread row of `state` over its swipe buttons.
pub(crate) fn swipeable(
    surface: El,
    state: &AppState,
    win: &AppState,
    summary: &ochre_wire::ThreadSummary,
    side: &Side,
    kit: &Kit,
) -> El {
    let id = summary.thread.id.clone();
    let place = crate::shelf::place(summary, crate::view::now_millis());
    let action = swipe_action(place).filter(|_| {
        win.touch() && !summary.thread.archived && !state.offline() && !win.has_selection()
    });
    let Some((primary, snooze)) = action else {
        return surface;
    };
    let width = if snooze {
        2.0 * SWIPE_BUTTON
    } else {
        SWIPE_BUTTON
    };
    let on = state.place.clone();
    let swipe = win.phone.swipe.as_ref();
    let swipe = swipe.filter(|s| s.thread == id && s.place == on);
    let shift = swipe.map_or(0.0, |s| s.shift);
    let (drag_on, drag_id) = (on.clone(), id.clone());
    let on_swipe = move |state: &mut AppState, drag: &mut rune::Drag, tx: &mut Tx| {
        let own = |s: &Swipe| s.thread == drag_id && s.place == drag_on;
        let from = match (&state.phone.swipe, drag.phase) {
            (Some(s), rune::Phase::Down) if own(s) => s.shift,
            (_, rune::Phase::Down) => 0.0,
            (Some(s), _) if own(s) => s.from,
            // Another row's swipe took over.
            _ => return,
        };
        let shift = (from - drag.dx).clamp(0.0, drag.w);
        if drag.phase != rune::Phase::Up {
            state.phone.swipe = Some(Swipe {
                place: drag_on.clone(),
                thread: drag_id.clone(),
                shift,
                from,
                held: true,
            });
            return;
        }
        tx.animated();
        let end = if drag.cancelled() {
            from
        } else {
            match released(shift, shift - from, drag.w, width) {
                Released::Closed => 0.0,
                Released::Open => width,
                Released::Run => {
                    state.phone.swipe = None;
                    state.on_row(&drag_on, tx, |state, _| {
                        state.shelve(drag_id.clone(), primary);
                    });
                    return;
                }
            }
        };
        state.phone.swipe = (end > 0.0).then(|| Swipe {
            place: drag_on.clone(),
            thread: drag_id.clone(),
            shift: end,
            from: end,
            held: false,
        });
    };
    let close = on_swipe.clone();
    // The frame stays while the row moves: a new parent would end the finger's gesture.
    // The zone is the whole row: only a first move to the left is a swipe, the rest scrolls.
    let mut slider = crate::motion::following(col())
        .key(format!("swipe-{id}{}", crate::owner::tag(&on)))
        .w_full()
        .on_edge_drag(SwipeEdge::Right, f32::MAX, on_swipe)
        .offset(-shift, 0.0);
    let surface = crate::motion::still(surface);
    if swipe.is_some_and(|s| s.held) {
        slider = slider.offset_motion(rune::Anim::INSTANT);
    }
    // Clipped only while it is swiped: rune moves a scrolled list's pixels instead of painting them
    // again only where the rows' clip stays put, and a clip of their own moves with them.
    let frame = if swipe.is_some() {
        col().w_full().clip_rounded(kit.radius.md)
    } else {
        col().w_full()
    };
    if shift <= 0.0 {
        return frame.child(slider.child(surface));
    }
    let (open_on, open) = (on.clone(), id.clone());
    // An open row closes at a tap instead of opening its thread.
    let surface = surface.on_press(move |state: &mut AppState| {
        let swipe = state.phone.swipe.as_ref();
        if swipe.is_some_and(|s| s.thread == open && s.place == open_on) {
            state.phone.swipe = None;
        }
    });
    let slider = slider
        .on_edge_drag(SwipeEdge::Left, f32::MAX, close)
        .fill(side.bg)
        .child(surface);
    let full = shift >= win.phone.layout.get().width * FULL_SWIPE;
    let cell = |key: &'static str, icon: &'static Icon, label: String, fill: Color, ink: Color| {
        col()
            .key(key)
            .role("button")
            .label(format!("{label}, {}", non_empty_title(summary)))
            .h_full()
            .w(SWIPE_BUTTON)
            .gap(2.0)
            .center()
            .fill(fill)
            .child(glyph(icon, 18.0, ink))
            .child(text(label).font(kit.ty.small_medium).color(ink).truncate())
    };
    use ochre_wire::threads::ShelfAction;
    let (icon, label) = match primary {
        ShelfAction::Wake => (
            &icons::ALARM_OFF,
            t!("Wake", context = "verb, wake a snoozed thread now"),
        ),
        ShelfAction::Unsettle => (&icons::UNDO, t!("Un-settle")),
        _ => (&icons::CHECK, ochre_i18n::jsx!("Settle")),
    };
    let (run_on, run_id) = (on.clone(), id.clone());
    let primary_cell = cell(
        "swipe-primary",
        icon,
        label,
        kit.c.bg_accent,
        kit.c.submit_fg,
    )
    .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
        state.phone.swipe = None;
        state.on_row(&run_on, tx, |state, _| {
            state.shelve(run_id.clone(), primary);
        });
    });
    let snooze_cell = (snooze && !full).then(|| {
        cell(
            "swipe-snooze",
            &icons::CLOCK,
            t!("Snooze", context = "verb, snooze the thread"),
            kit.c.layer_02,
            kit.c.text_base,
        )
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            let (on, id) = (on.clone(), id.clone());
            state.show_menu(
                tx,
                crate::shelf::snooze_menu(crate::view::now_millis()),
                "swipe-snooze",
                move |state: &mut AppState, picked, tx| {
                    state.phone.swipe = None;
                    state.on_row(&on, tx, |state, tx| state.thread_menu_pick(id, picked, tx));
                },
            );
        })
    });
    frame
        .child(
            row()
                .key("swipe-actions")
                .pin(None, Some(0.0), Some(0.0), Some(0.0))
                .children(snooze_cell)
                .child(if full {
                    primary_cell.w(shift)
                } else {
                    primary_cell
                }),
        )
        .child(slider)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_swipe_only_shows_the_buttons() {
        assert_eq!(released(20.0, 20.0, 390.0, 160.0), Released::Closed);
        assert_eq!(released(60.0, 60.0, 390.0, 160.0), Released::Open);
        // A flick that carries the open row on.
        assert_eq!(released(200.0, 40.0, 390.0, 160.0), Released::Open);
        assert_eq!(released(240.0, 60.0, 390.0, 160.0), Released::Open);
        assert_eq!(released(240.0, 240.0, 390.0, 160.0), Released::Run);
        assert_eq!(released(250.0, 90.0, 390.0, 160.0), Released::Run);
        assert_eq!(released(30.0, -130.0, 390.0, 160.0), Released::Closed);
    }

    #[test]
    fn a_swipe_runs_nothing_that_cannot_be_undone() {
        for place in [
            Place::Working,
            Place::Snoozed,
            Place::Settled,
            Place::Pinned,
            Place::Active,
        ] {
            use ochre_wire::threads::ShelfAction;
            assert!(matches!(
                swipe_action(place).map(|(action, _)| action),
                None | Some(ShelfAction::Wake | ShelfAction::Unsettle | ShelfAction::Settle)
            ));
        }
    }
}
