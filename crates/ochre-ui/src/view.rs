use std::collections::BTreeMap;
use std::rc::Rc;

use crate::broadcast::{TextArea, TextInput};
use crate::dialog::Dialog;
use crate::output_box::{self, output_box};
use ochre_core::{
    Item, ItemId, ItemKind, Millis, Project, Request, RequestDecision, RequestKind, ThreadActivity,
    ThreadId, TurnId,
};
use ochre_i18n::{jsx, t};
use ochre_wire::ChildStatus;
use ochre_wire::{ThreadSummary, ThreadView};
use rune::{Color, Cx, El, GrowthSpec, Icon, Key, KeyEvent, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Menu, MenuItem, ScrollBar as _};

use crate::app::AppState;
use crate::composer::{Pane, act, act_key, act_tx};
use crate::layout::{tap, touch_or};
use crate::sent_now::Way;
use crate::{diff_view, icons, terminal_view, theme};

#[derive(Clone, Copy, Default, PartialEq)]
enum Settle {
    #[default]
    Off,
    Keys,
    Rows,
}

static SETTLE_MARKS: std::sync::OnceLock<Settle> = std::sync::OnceLock::new();

/// `OCHRE_UI_SETTLE_MARKS=1` gives the latest turn's empty changed-files row a child keyed
/// `diff-settled`. A headless script can wait on a key but not on a row that stays empty, so it
/// cannot otherwise tell "the host said nothing changed" from "the host has not answered yet" (the
/// row, and its diff, arrive a moment after the turn is over). `1` and `keys` also hold back a
/// branch button's key until the host has named the branch. The first call decides.
pub(crate) fn pin_settle_marks(text: Option<String>) {
    let _ = SETTLE_MARKS.get_or_init(|| match text.as_deref() {
        Some("1") => Settle::Rows,
        Some("keys") => Settle::Keys,
        _ => Settle::Off,
    });
}

fn settle_marks() -> bool {
    SETTLE_MARKS.get() == Some(&Settle::Rows)
}

pub(crate) fn settle_keys() -> bool {
    !matches!(SETTLE_MARKS.get(), None | Some(Settle::Off))
}

pub(crate) fn view(state: &AppState, cx: &mut Cx<AppState>) -> El {
    let root = crate::draw_guard::window(state, cx, draw);
    crate::frame::around(root, cx)
}

fn draw(state: &AppState, cx: &mut Cx<AppState>) -> El {
    static FIRST: std::sync::Once = std::sync::Once::new();
    FIRST.call_once(|| {
        ochre_client::trace::mark("first-view");
        ochre_client::trace::report("first-view");
    });
    if state.own_look() {
        ochre_i18n::ensure_language(&state.settings.language);
        ochre_i18n::format::set_time_format(ochre_i18n::format::TimeFormat::parse(
            &state.settings.timestamp_format,
        ));
    }
    state.system_dark.set(cx.system_dark());
    // X11 brings the desktop's text scale in the DPI already.
    #[cfg(target_os = "linux")]
    if crate::native::desktop::wayland() {
        cx.zoom(cx.system_text_scale());
    }
    state
        .browser
        .begin_frame(cx.layout("app-root").map_or([0.0, 0.0], |r| [r[2], r[3]]));
    // Motion rests with the screen: paused, it asks for no frame.
    cx.time_scale(if state.screen_off.get() { 0.0 } else { 1.0 });
    state.measure(cx);
    let compact = state.compact();
    crate::theme_editor::sync_preview(state);
    // The window's icon and the shortcut's are this computer's.
    if !state.platform.paired() {
        state.sync_app_icon();
    }
    let mut look = theme::look(&state.settings.appearance, cx.system_dark());
    if state.touch() {
        theme::for_touch(&mut look.kit, &state.settings.appearance);
    }
    let kit = look.kit.clone();
    crate::fields::begin(look.placeholder);
    crate::broadcast::begin_frame(state, cx, kit.dark);
    crate::frame::begin(state, cx, &look);
    crate::motion::begin_frame();
    if state.signed_out() {
        return crate::connection_ui::signed_out(state, &kit);
    }
    let full_page = state.page_drawn();
    // The switcher stays; everything else of that machine is gone.
    let ended = state.machine_blank() && !(compact && state.settings_open);
    // T3 shows no sidebar on Welcome (`showSidebar={!isWelcome}`).
    let welcome_shown = state.welcome.is_some() && full_page.is_none();
    let mut root = row()
        .key("app-root")
        .w_full()
        .h_full()
        .fill(kit.c.bg_base)
        // A press in Ochre's own window takes the keyboard back from a web view.
        .on_any_press(|state: &mut AppState, _button, _press, _tx| state.browser_focus_parent())
        // The recent threads list takes every key before the focused field does, as T3's does.
        .on_key_preview(|state: &mut AppState, event: &KeyEvent, tx: &mut Tx| {
            state.note_key_press(event);
            state.recent.ctrl = event.mods.ctrl;
            state.recent_preview(event, tx)
        })
        .on_key_up(|state: &mut AppState, event: &KeyEvent, _tx: &mut Tx| {
            state.note_key_release(event);
            false
        })
        .on_paste_content(|state: &mut AppState, content, tx| {
            let terminal = state.terminal_open
                && tx
                    .focused()
                    .is_some_and(|key| key.ends_with("terminal-input"));
            if !terminal {
                state.paste_to_focus(content, tx);
            } else if !content.text().is_empty() {
                state.paste_terminal(content.text());
            }
        })
        .children(crate::frame::strip())
        .children(
            (!compact && !state.sidebar_hidden && !welcome_shown).then(|| {
                crate::motion::panel(
                    crate::sidebar::sidebar(state, &look),
                    state,
                    rune::Edge::Leading,
                )
            }),
        );
    let mut overlays = Vec::new();
    // Dialogs lie over the note that a machine is away: it is not about what they do.
    if !compact && state.host_can_be_away() {
        crate::connection_ui::band(state, &kit, &mut overlays);
    }
    let page = if ended {
        let page = crate::machines::blank(state, &kit);
        Some(if compact {
            let switcher = crate::machines::switcher(state, &look);
            col()
                .w_full()
                .h_full()
                .pt(12.0)
                .children(switcher)
                .child(page)
        } else {
            page
        })
    } else if compact && !welcome_shown {
        Some(crate::compact::screen(state, &look, &mut overlays))
    } else if state.pr.open {
        Some(crate::pr_page::page(state, &kit, &mut overlays))
    } else if state.issues.open {
        Some(crate::issue_page::page(state, &kit, &mut overlays))
    } else if state.workflows.open {
        Some(crate::workflows_ui::page(state, &kit))
    } else if welcome_shown {
        Some(crate::welcome::page(state, &kit))
    } else if state.right_panel_maximized() {
        None
    } else {
        Some(main_area(state, &kit))
    };
    root = crate::motion::window(root, state);
    // Rune keeps focus, scroll positions and text fields by where an element is in the tree, so
    // another machine's page is another tree. The sidebar is one list, whichever is in front; a
    // narrow window has it as its page.
    let own_tree = state
        .place
        .as_ref()
        .filter(|_| !compact || state.chat_open() || ended)
        .map(|key| format!("machine-{key}"));
    let mut beside_sidebar: Vec<El> = Vec::new();
    beside_sidebar.extend(page.map(|page| crate::motion::beside(page, state)));
    if full_page.is_none() && !welcome_shown && !compact && !ended {
        if state.right_panel_open() {
            let from = overlays.len();
            let panel = crate::files::right_panel(state, &kit, &mut overlays);
            state
                .browser
                .track(&mut overlays, from, "right-panel", false);
            beside_sidebar.push(crate::motion::panel(panel, state, rune::Edge::Trailing));
        } else if state.surfaces_open {
            beside_sidebar.push(crate::motion::panel(
                surface_launcher(state, &kit, &mut overlays),
                state,
                rune::Edge::Trailing,
            ));
        }
        beside_sidebar.extend(crate::browser_float::player(state, &kit).map(crate::motion::still));
    }
    root = match &own_tree {
        Some(key) => root.child(
            crate::motion::window(row(), state)
                .key(key.clone())
                .h_full()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .transition(rune::Transition::none())
                .children(beside_sidebar),
        ),
        None => root.children(beside_sidebar),
    };
    // Settings or Usage over all of that; what is built from here on lies above it.
    let mut behind = Vec::new();
    let mut popup = crate::page_popup::panel(state, &kit, &mut behind);
    if popup.is_some() {
        std::mem::swap(&mut overlays, &mut behind);
        let shown = popup.as_mut_slice();
        state.browser.track(shown, 0, "page-popup", true);
    }
    {
        let from = overlays.len();
        rollback_dialog(state, &kit, &mut overlays);
        crate::plan_card::save_dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "rollback_dialog", true);
    }
    {
        let from = overlays.len();
        crate::process_monitor_ui::kill_dialog(state, &kit, &mut overlays);
        state.browser.track(
            &mut overlays,
            from,
            "crate::process_monitor_ui::kill_dialog",
            true,
        );
    }
    {
        let from = overlays.len();
        crate::link_pr_ui::dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "link_pr_dialog", true);
    }
    {
        let from = overlays.len();
        crate::thread_select::delete_dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "bulk_delete_dialog", true);
    }
    {
        let from = overlays.len();
        delete_dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "delete_dialog", true);
    }
    {
        let from = overlays.len();
        crate::settings_dialogs::dialogs(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "settings_dialogs", true);
    }
    {
        let from = overlays.len();
        crate::side_chat_ui::delete_dialog(state, &kit, &mut overlays);
        state.browser.track(
            &mut overlays,
            from,
            "crate::side_chat_ui::delete_dialog",
            true,
        );
    }
    {
        let from = overlays.len();
        crate::fanout::retry_dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::fanout::retry_dialog", true);
    }
    {
        let from = overlays.len();
        crate::pasted_keys::overlays(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "pasted_keys", true);
    }
    {
        let from = overlays.len();
        delete_worktree_dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "delete_worktree_dialog", true);
    }
    {
        let from = overlays.len();
        crate::projects::icon_picker_dialog(state, &kit, &mut overlays);
        state.browser.track(
            &mut overlays,
            from,
            "crate::projects::icon_picker_dialog",
            true,
        );
    }
    {
        let from = overlays.len();
        crate::projects::favicon_picker_dialog(state, &kit, &mut overlays);
        state.browser.track(
            &mut overlays,
            from,
            "crate::projects::favicon_picker_dialog",
            true,
        );
    }
    {
        let from = overlays.len();
        crate::projects::remove_project_dialog(state, &kit, &mut overlays);
        state.browser.track(
            &mut overlays,
            from,
            "crate::projects::remove_project_dialog",
            true,
        );
    }
    {
        let from = overlays.len();
        crate::tools_ui::server_dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::tools_ui::server_dialog", true);
    }
    {
        let from = overlays.len();
        crate::tools_ui::thread_tools_dialog(state, &kit, &mut overlays);
        state.browser.track(
            &mut overlays,
            from,
            "crate::tools_ui::thread_tools_dialog",
            true,
        );
    }
    {
        let from = overlays.len();
        crate::schedules_ui::editor_dialog(state, &kit, &mut overlays);
        state.browser.track(
            &mut overlays,
            from,
            "crate::schedules_ui::editor_dialog",
            true,
        );
    }
    {
        let from = overlays.len();
        crate::acp_ui::add_dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::acp_ui::add_dialog", true);
    }
    {
        let from = overlays.len();
        crate::auth_ui::sign_out_dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::auth_ui::sign_out_dialog", true);
    }
    {
        let from = overlays.len();
        crate::antigravity_ui::remove_dialog(state, &kit, &mut overlays);
        state.browser.track(
            &mut overlays,
            from,
            "crate::antigravity_ui::remove_dialog",
            true,
        );
    }
    {
        let from = overlays.len();
        crate::md::expanded_dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::md::expanded_dialog", true);
    }
    {
        let from = overlays.len();
        crate::row_layout::dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::row_layout::dialog", true);
    }
    {
        let from = overlays.len();
        crate::theme_editor::import_dialog(state, &kit, &mut overlays);
        state.browser.track(
            &mut overlays,
            from,
            "crate::theme_editor::import_dialog",
            true,
        );
    }
    {
        let from = overlays.len();
        crate::theme_search::update_dialog(state, &kit, &mut overlays);
        state.browser.track(
            &mut overlays,
            from,
            "crate::theme_search::update_dialog",
            true,
        );
    }
    {
        let from = overlays.len();
        crate::theme_editor::remove_dialog(state, &kit, &mut overlays);
        state.browser.track(
            &mut overlays,
            from,
            "crate::theme_editor::remove_dialog",
            true,
        );
    }
    {
        let from = overlays.len();
        crate::theme_editor::editor(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::theme_editor::editor", true);
    }
    {
        let from = overlays.len();
        crate::access_ui::dialogs(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::access_ui::dialogs", true);
    }
    {
        let from = overlays.len();
        crate::schedules_ui::other_dialogs(state, &kit, &mut overlays);
        state.browser.track(
            &mut overlays,
            from,
            "crate::schedules_ui::other_dialogs",
            true,
        );
    }
    {
        let from = overlays.len();
        terminal_view::close_dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "terminal_view::close_dialog", true);
    }
    {
        let from = overlays.len();
        snooze_dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "snooze_dialog", true);
    }
    {
        let from = overlays.len();
        crate::model_picker::overlay(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::model_picker::overlay", false);
    }
    crate::relationships_ui::chip_card(state, &kit, &mut overlays);
    {
        let from = overlays.len();
        crate::details_layout::popover(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::details_layout::popover", false);
    }
    {
        let from = overlays.len();
        crate::scope_picker::overlay(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::scope_picker::overlay", false);
    }
    {
        let from = overlays.len();
        crate::branches::overlay(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::branches::overlay", false);
    }
    {
        let from = overlays.len();
        crate::pr_checkout_dialog::dialog(state, &kit, &mut overlays);
        state.browser.track(
            &mut overlays,
            from,
            "crate::pr_checkout_dialog::dialog",
            true,
        );
    }
    {
        let from = overlays.len();
        crate::repositories_ui::overlay(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::repositories_ui::overlay", true);
    }
    {
        let from = overlays.len();
        crate::actions::overlay(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::actions::overlay", false);
    }
    {
        let from = overlays.len();
        crate::search::overlay(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::search::overlay", false);
    }
    // Read only while "Cite" shows: a drag moves the boxes every frame.
    if state.cite_source.is_some() {
        let rects = cx.selection_rects();
        let window = cx
            .layout("app-root")
            .map_or((f32::MAX, f32::MAX), |r| (r[2], r[3]));
        overlays.extend(crate::review_ui::cite_button(state, &rects, window, &kit));
    }
    {
        let from = overlays.len();
        crate::review_ui::cite_editor(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::review_ui::cite_editor", true);
    }
    crate::git_actions::overlay(state, &kit, &mut overlays);
    let mut floating: Vec<El> = overlays.drain(..).map(crate::motion::floating).collect();
    let from = floating.len();
    crate::git_actions::toasts(state, &kit, &mut floating);
    state.browser.track(&mut floating, from, "toasts", false);
    {
        let from = overlays.len();
        crate::html_dialog::dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "html-dialog", true);
    }
    {
        let from = overlays.len();
        crate::mcp_app_ui::dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "mcp-app-dialog", true);
    }
    {
        let from = overlays.len();
        crate::mcp_app_ui::confirm_dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "mcp-app-confirm", true);
    }
    {
        let from = overlays.len();
        crate::snap_shot_ui::setup_dialog(state, &kit, &mut overlays);
        crate::snap_shot_ui::details_dialog(state, &kit, &mut overlays);
        crate::voice_dialogs::setup_dialog(state, &kit, &mut overlays);
        crate::voice_dialogs::cloud_dialog(state, &kit, &mut overlays);
        crate::read_aloud_ui::key_dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "snap-shot-dialogs", true);
    }
    {
        let from = overlays.len();
        crate::lightbox::overlay(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::lightbox::overlay", true);
    }
    {
        let from = overlays.len();
        crate::media_player::dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "video-dialog", true);
    }
    {
        let from = overlays.len();
        crate::palette::overlay(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::palette::overlay", true);
    }
    {
        let from = overlays.len();
        crate::recent_threads::overlay(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "crate::recent_threads::overlay", true);
    }
    {
        let from = overlays.len();
        crate::close_ui::dialog(state, &kit, &mut overlays);
        state
            .browser
            .track(&mut overlays, from, "close-window", true);
    }
    {
        let from = overlays.len();
        crate::app_menu::overlay(state, &kit, cx, &mut overlays);
        state.browser.track(&mut overlays, from, "app-menu", false);
    }
    state.note_overlay(state.browser.shows_overlay());
    if !compact && !state.host_can_be_away() {
        crate::connection_ui::band(state, &kit, &mut overlays);
    }
    // A web view is a native window above this surface: it steps aside for what overlaps it.
    state.browser_sync_visibility();
    state.html_dialog_sync_visibility();
    state.mcp_dialog_sync_visibility();
    floating.extend(overlays.into_iter().map(crate::motion::floating));
    if let Some(popup) = popup {
        let above = std::mem::take(&mut floating);
        floating.extend(behind.into_iter().map(crate::motion::floating));
        floating.push(crate::page_popup::layer(popup, above));
    }
    if let Some(key) = own_tree.filter(|_| !floating.is_empty()) {
        let over = el().key(key).absolute(0.0, 0.0).w_full().h_full();
        floating = vec![crate::motion::list(over).children(floating)];
    }
    crate::broadcast::hide(rune_kit::root(root, floating))
}

pub(crate) fn glyph(icon: &'static Icon, size: f32, color: Color) -> El {
    rune::icon(icon, size).color(color)
}

fn icon_action(
    icon: &'static Icon,
    label: impl Into<String>,
    kit: &Kit,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    icon_action_tx(icon, label, kit, move |state, _| on_press(state))
}

/// A header tool that needs a started thread: dimmed, and saying so, until there is one.
fn thread_tool(
    icon: &'static Icon,
    label: String,
    enabled: bool,
    kit: &Kit,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    if enabled {
        return icon_action_tx(icon, label, kit, on_press);
    }
    el().role("button")
        .label(label.clone())
        .help(t!(
            "{label}: send the first message to start the thread",
            label = label
        ))
        .size(tap(28.0), tap(28.0))
        .center()
        .opacity(0.4)
        .child(glyph(icon, 15.0, kit.c.icon_muted))
}

/// T3's empty right panel: "Open a surface", one row per surface Ochre has.
pub(crate) fn surface_launcher(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let has_thread = state.thread.is_some();
    let surface = |icon: &'static Icon, id: &str, label: String, key: char, extra: Option<El>| {
        let mut row_el = row()
            .key(format!("surface-{id}"))
            .role("button")
            .label(label.clone())
            .w(if state.compact() { 300.0 } else { 240.0 })
            .h(tap(30.0))
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(kit.radius.md)
            .child(glyph(icon, 15.0, kit.c.icon_muted))
            .child(text(label).font(kit.ty.ui_medium).color(kit.c.text_base))
            .child(el().grow(1.0))
            .children(extra)
            .children((!state.touch()).then(|| {
                text(key.to_string())
                    .font(kit.ty.small)
                    .color(kit.c.text_faint)
                    .px(5.0)
                    .radius(kit.radius.sm)
                    .fill(kit.c.text_base.alpha(0.06))
            }));
        if has_thread {
            row_el = row_el.focusable(true).hover(kit.c.hover);
        } else {
            row_el = row_el
                .opacity(0.4)
                .help(t!("Send the first message to start the thread"));
        }
        row_el
    };
    // A compact window's bar says it.
    let mut list = col()
        .gap(2.0)
        .items_center()
        .children((!state.compact()).then(|| {
            text(t!("Open a surface"))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .pb(8.0)
        }));
    // T3 shows a chevron on the Browser row when there is more than one profile to open it in.
    let profiles = state.browser_profiles();
    let chevron = (has_thread && profiles.len() > 1).then(|| {
        let mut menu = Menu::new("launcher-browser-profiles")
            .label(t!("Open browser in a profile"))
            .trigger(
                el().key("launcher-browser-profiles-trigger")
                    .role("button")
                    .label(t!("Open browser in a profile"))
                    .help(t!("Open browser in a profile"))
                    .focusable(true)
                    .size(tap(22.0), tap(22.0))
                    .center()
                    .radius(kit.radius.sm)
                    .hover(kit.c.hover)
                    .on_press(|state: &mut AppState| {
                        state.files.launcher_profiles = !state.files.launcher_profiles;
                    })
                    .child(glyph(&icons::CHEVRON_DOWN, 14.0, kit.c.icon_muted)),
            )
            .open(state.files.launcher_profiles)
            .on_close(|state: &mut AppState| state.files.launcher_profiles = false);
        for profile in profiles {
            let id = profile.id.clone();
            menu = menu.item(
                MenuItem::new(profile.name)
                    .key(format!("launcher-browser-{}", profile.id))
                    .on_select_tx(move |state: &mut AppState, tx: &mut Tx| {
                        state.files.launcher_profiles = false;
                        state.open_browser_tab_in(None, Some(&id), tx);
                    }),
            );
        }
        menu.build(kit, overlays)
    });
    let browser = surface(&icons::GLOBE, "browser", t!("Browser"), 'B', chevron);
    let terminal = surface(&icons::TERMINAL, "terminal", t!("Terminal"), 'T', None);
    let files = surface(&icons::FOLDER, "files", t!("Files"), 'F', None);
    let diff = surface(&icons::DIFF, "diff", t!("Diff"), 'D', None);
    // T3's Subagents surface: dimmed, with the reason, while the thread has none.
    let has_subagents = state.has_subagents();
    let subagents = surface(&icons::SUBAGENT, "subagents", t!("Subagents"), 'A', None);
    let subagents = if has_thread && has_subagents {
        subagents
            .help(t!("Watch and open subagents running for this thread."))
            .on_press(|state: &mut AppState| state.show_tab(crate::files::Tab::Subagents))
    } else {
        subagents
            .focusable(false)
            .opacity(0.4)
            .help(t!("No subagents in this thread yet."))
    };
    // T3 offers a side chat from the launcher too, and says why when it is not available.
    let reason = state.side_chat_reason();
    let side = surface(
        &icons::MESSAGES_SQUARE,
        "side-chat",
        t!("Side chat"),
        'S',
        None,
    )
    .key("surface-side-chat")
    .help(
        reason
            .unwrap_or(crate::side_chat_ui::LAUNCHER_DESCRIPTION)
            .text(),
    );
    let side = if reason.is_some() {
        side.focusable(false).opacity(0.4)
    } else {
        side.focusable(true)
            .hover(kit.c.hover)
            .on_press(|state: &mut AppState| {
                state.start_side_chat(None, None);
            })
    };
    if has_thread {
        list = list
            .child(browser.on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                state.open_browser_tab(None, tx);
            }))
            .child(
                terminal.on_press_tx(|state: &mut AppState, tx: &mut Tx| state.toggle_terminal(tx)),
            )
            .child(files.on_press(|state: &mut AppState| state.open_files_tab()))
            .child(
                diff.on_press_tx(|state: &mut AppState, tx: &mut Tx| state.toggle_diff_panel(tx)),
            )
            .child(subagents)
            .child(side);
    } else {
        list = list
            .child(browser)
            .child(terminal)
            .child(files)
            .child(diff)
            .child(subagents)
            .child(side);
    }
    let launcher = col().key("surface-launcher");
    let launcher = if state.compact() {
        launcher.w_full().grow(1.0)
    } else {
        launcher.w(420.0).h_full()
    };
    launcher
        .center()
        .fill(kit.c.bg_base)
        .border_sides([0.0, 0.0, 0.0, 1.0], kit.c.border_muted)
        .focusable(true)
        .on_key(|state: &mut AppState, event, tx| {
            if state.thread.is_none() {
                return false;
            }
            let Key::Text(typed) = &event.key else {
                return false;
            };
            match crate::keys::surface_letter(typed, tx.physical_key()).as_str() {
                "b" => {
                    state.open_browser_tab(None, tx);
                }
                "t" => state.toggle_terminal(tx),
                "d" => state.toggle_diff_panel(tx),
                "f" => state.open_files_tab(),
                "a" if state.has_subagents() => state.show_tab(crate::files::Tab::Subagents),
                "s" => {
                    state.start_side_chat(None, None);
                }
                _ => return false,
            }
            true
        })
        .children((!state.compact()).then(crate::frame::strip).flatten())
        .child(list)
}

pub(crate) fn icon_action_tx(
    icon: &'static Icon,
    label: impl Into<String>,
    kit: &Kit,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let label = label.into();
    el().role("button")
        .label(label.clone())
        .help(label)
        .size(tap(28.0), tap(28.0))
        .center()
        .radius(kit.radius.md)
        .focusable(true)
        .hover(kit.c.hover)
        .on_press_tx(on_press)
        .child(glyph(icon, 15.0, kit.c.icon_muted))
}

fn rollback_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    if state.rollback_confirm.is_none() {
        return;
    }
    let in_flight = state.rollback_in_flight.is_some();
    let can_restore = state
        .rollback_confirm
        .as_ref()
        .is_some_and(|t| state.can_restore_files(t));
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .disabled(in_flight)
                .on_press(|state: &mut AppState| state.cancel_rollback())
                .build(kit),
        )
        .child(
            Button::new(jsx!("Revert files too"))
                .variant(ButtonVariant::Danger)
                .disabled(in_flight || !can_restore)
                .on_press(|state: &mut AppState| state.rollback(true))
                .build(kit)
                .key("rollback-restore-files"),
        )
        .child(
            Button::new(jsx!("Revert and keep changes"))
                .variant(if in_flight {
                    ButtonVariant::Loading
                } else {
                    ButtonVariant::Submit
                })
                .disabled(in_flight)
                .on_press(|state: &mut AppState| state.rollback(false))
                .build(kit)
                .key("rollback-keep-changes"),
        );
    Dialog::new("rollback", jsx!("Edit from here?"))
        .description(jsx!(
            "Rewind chat to before this message. Your prompt and attachments return to the composer. \u{201c}Revert files too\u{201d} also undoes your own edits."
        ))
        .width(440.0)
        .fit()
        .open(true)
        .close_disabled(in_flight)
        .on_close(|state: &mut AppState| state.cancel_rollback())
        .child(col().w_full().children(state.rollback_error.as_ref().map(|error| {
            row()
                .w_full()
                .mx(16.0)
                .padding(10.0)
                .radius(kit.radius.md)
                .fill(kit.c.danger.bg)
                .child(text(error.clone()).font(kit.ty.small).color(kit.c.danger.fg).wrap_anywhere())
        })))
        .child(actions)
        .build(kit, overlays);
}

/// T3's chat width setting (`--chat-content-max-width`).
pub(crate) fn chat_width(state: &AppState) -> f32 {
    match state.settings.appearance.chat_width {
        ochre_wire::settings::ChatWidth::Comfortable => 736.0,
        ochre_wire::settings::ChatWidth::Wide => 1152.0,
        ochre_wire::settings::ChatWidth::Full => f32::MAX,
    }
}

/// The icon that stands for a project (see [`crate::projects::project_icon`]).
pub(crate) fn project_chip(state: &AppState, kit: &Kit, project: &Project, size: f32) -> El {
    crate::projects::project_icon(state, kit, project, size)
}

/// Something stands between the chat and the window's right edge.
fn panel_beside(state: &AppState) -> bool {
    if state.right_panel_open() {
        !crate::files::panel_is_sheet(state)
    } else {
        state.surfaces_open
    }
}

pub(crate) fn main_area(state: &AppState, kit: &Kit) -> El {
    if crate::start_screen::shown(state) {
        return crate::start_screen::page(state, kit);
    }
    // The lists name a thread whose history is still on its way.
    let shown = state.thread.as_ref().map(|t| &t.summary).or_else(|| {
        let id = state.selected.as_ref()?;
        state.threads.iter().find(|s| s.thread.id == *id)
    });
    let project = shown.and_then(|summary| {
        state
            .projects
            .iter()
            .find(|project| project.id == summary.thread.project_id)
    });
    let draft_project = state
        .draft_project
        .as_ref()
        .and_then(|id| state.projects.iter().find(|project| &project.id == id));
    let title = if state.draft_project.is_some() {
        t!("New thread")
    } else {
        shown
            .map(non_empty_title)
            .unwrap_or_else(|| t!("No active thread"))
    };
    let header_project = project.or(draft_project);
    let compact_header = state.compact().then(|| {
        let project = header_project.map(|p| {
            if state.is_scratch(&p.id) {
                crate::scratch_ui::no_project_label()
            } else {
                p.name.clone()
            }
        });
        crate::compact::thread_bar(state, kit, title.clone(), project)
    });
    let mut header = row()
        .w_full()
        .h(crate::frame::bar(44.0))
        .pl(crate::frame::start_of_page(state, 20.0))
        .pr(if panel_beside(state) {
            20.0
        } else {
            crate::frame::end(20.0)
        })
        .gap(8.0)
        .center_y()
        .fill(kit.c.bg_base);
    if state.sidebar_hidden {
        header = header.child(icon_action(
            &icons::SIDEBAR,
            format!("{} (Ctrl+B)", t!("Show sidebar")),
            kit,
            |state| state.sidebar_hidden = false,
        ));
    }
    if let Some(project) = header_project {
        let name = if state.is_scratch(&project.id) {
            crate::scratch_ui::no_project_label()
        } else {
            project.name.clone()
        };
        header = header
            .child(project_chip(state, kit, project, 14.0))
            .child(
                text(name)
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .truncate(),
            )
            .child(text("/").font(kit.ty.small).color(kit.c.icon_faint));
    }
    header = header
        .children(crate::workflows_ui::thread_chip(state, kit))
        .child(
            text(title)
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .children(state.thread.as_ref().map(|thread| {
            let thread_id = thread.summary.thread.id.clone();
            let menu = thread_popup_menu(state, &thread.summary);
            icon_action_tx(
                &icons::ELLIPSIS,
                t!("Thread actions"),
                kit,
                move |state, tx| {
                    let thread_id = thread_id.clone();
                    state.show_menu(
                        tx,
                        menu.clone(),
                        "thread-actions",
                        move |state: &mut AppState, picked, tx| {
                            state.thread_menu_pick(thread_id.clone(), picked, tx)
                        },
                    );
                },
            )
            .key("thread-actions")
        }))
        .children(state.thread.as_ref().map(|_| {
            icon_action(
                &icons::PANEL_TOP_RIGHT,
                t!("Toggle thread details"),
                kit,
                |state| state.toggle_thread_details(),
            )
            .key("toggle-thread-details")
        }))
        .child(
            thread_tool(
                &icons::PANEL_BOTTOM,
                format!("{} (Ctrl+`)", t!("Toggle bottom panel: terminal")),
                state.thread.is_some(),
                kit,
                |state, tx| state.toggle_terminal(tx),
            )
            .key("toggle-terminal"),
        )
        .child(
            icon_action_tx(&icons::PANEL, t!("Toggle right panel"), kit, |state, _| {
                state.toggle_right_panel()
            })
            .key("toggle-right-panel"),
        );

    let starting = state
        .thread
        .is_none()
        .then(|| starting_timeline(state, kit));
    let body = if state.thread.is_some() {
        timeline(state, kit)
    } else if let Some(starting) = starting.flatten() {
        starting
    } else if let Some(id) = &state.selected {
        crate::thread_loading::placeholder(state, id, kit)
    } else if state.draft_project.is_some() {
        crate::scratch_ui::draft_hero(state, kit, draft_project)
    } else {
        col()
            .w_full()
            .grow(1.0)
            .center()
            .padding(28.0)
            .gap(8.0)
            .child(
                text(t!("Pick a thread to continue"))
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base),
            )
            .child(
                text(t!(
                    "Select an existing thread or create a new one to get started."
                ))
                .font(kit.ty.ui)
                .color(kit.c.text_muted),
            )
    };

    let mut main = col()
        // Its place in the window would change with the sidebar, and its scroll positions with it.
        .key("chat-page")
        .w_full()
        .h_full()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .fill(kit.c.bg_base)
        .on_layout_tx(|state: &mut AppState, rect, tx: &mut Tx| {
            if state.row_rects.insert("main-area".into(), rect) == Some(rect) {
                tx.live_only();
            }
        })
        .child(compact_header.unwrap_or(header))
        .children(crate::connection_ui::strip(state, kit))
        .child(body);
    if state.details_shown()
        && state.details_inline()
        && let Some(card) = state
            .thread
            .as_ref()
            .and_then(|t| crate::usage::details_card(state, &t.summary.thread, kit))
    {
        // T3's card floats over the chat's top-right corner, below the find bar when open.
        let below_find = if state.find.is_some() { 44.0 } else { 0.0 };
        main = main.child(
            row()
                .absolute(0.0, crate::frame::bar(44.0) + 12.0 + below_find)
                .w_full()
                .pr(16.0)
                .child(el().grow(1.0))
                .child(
                    card.on_layout_tx(|state: &mut AppState, rect, tx: &mut Tx| {
                        if state.row_rects.insert("details-card".into(), rect) == Some(rect) {
                            tx.live_only();
                        }
                    }),
                ),
        );
    }
    if let Some(bar) = crate::find::bar(state, kit) {
        // T3's `absolute top-3 right-3`, under the header.
        main = main.child(
            row()
                .absolute(
                    0.0,
                    12.0 + if state.compact() {
                        crate::compact::bar_height()
                    } else {
                        crate::frame::bar(44.0)
                    },
                )
                .w_full()
                .pr(12.0)
                .child(el().grow(1.0))
                .child(bar),
        );
    }
    if let Some(setup) = state.setup_card.as_deref() {
        main = main.child(
            col().w_full().items_center().px(24.0).pb(8.0).child(
                crate::setup_card::card(
                    setup,
                    &crate::setup_card::Controls {
                        details_open: state.setup_details,
                        can_cancel: setup.cancellable
                            && state.launching
                            && state.draft_project.is_some(),
                    },
                    kit,
                )
                .max_w(chat_width(state)),
            ),
        );
    }
    if state.selected.is_some() || state.draft_project.is_some() {
        main = main
            .child(match provider_subagent_bar(state, kit) {
                Some(bar) => col().w_full().items_center().px(24.0).pb(16.0).child(bar),
                None => composer(state, kit, &None).on_layout_tx(
                    |state: &mut AppState, rect, tx: &mut Tx| {
                        if state.row_rects.insert("composer-area".into(), rect) == Some(rect) {
                            tx.live_only();
                        }
                    },
                ),
            })
            .on_drop_files(|state: &mut AppState, paths: &[std::path::PathBuf], _| {
                state.drop_hover = false;
                state.attach_paths(paths.to_vec());
            })
            .on_drop_hover(|state: &mut AppState, over: bool, _| state.drop_hover = over);
        if state.drop_hover {
            main = main.child(drop_overlay(kit));
        }
    }
    // The terminal sits under the composer across the whole column, as T3's bottom panel.
    let drawer = (state.terminal_open && state.selected.is_some() && !state.terminal_docked())
        .then(|| terminal_view::terminal_drawer(state, kit, false));
    crate::motion::over_drawer(main, drawer, state)
}

/// T3's drop overlay: a dashed accent frame and a "Drop files to attach" pill.
pub(crate) fn drop_overlay(kit: &Kit) -> El {
    el().absolute(8.0, 8.0)
        .w_full()
        .h_full()
        .padding(8.0)
        .child(
            col()
                .w_full()
                .h_full()
                .center()
                .radius(16.0)
                .border(2.0, kit.c.bg_accent.alpha(0.6))
                .border_dash(8.0, 6.0)
                .fill(kit.c.bg_accent.alpha(0.035))
                .child(
                    row()
                        .px(16.0)
                        .py(10.0)
                        .gap(8.0)
                        .center_y()
                        .radius(999.0)
                        .fill(kit.c.bg_base.alpha(0.95))
                        .border(1.0, kit.c.bg_accent.alpha(0.25))
                        .child(glyph(&icons::PAPERCLIP, 16.0, kit.c.bg_accent))
                        .child(
                            text(jsx!("Drop files to attach"))
                                .font(kit.ty.ui_medium)
                                .color(kit.c.text_base),
                        ),
                ),
        )
        .a11y_hidden()
}

enum TimelineRow {
    Item(Item),
    /// A finished turn's last reply, with T3's meta row (copy, fork, reply, the time) under it.
    Answer(Item),
    /// That meta row on its own, below the work that came after the reply (T3's
    /// `attachTrailingToolGroupsToAssistant`).
    Meta(Item),
    Streaming {
        item_id: ItemId,
        text: String,
    },
    /// T3's turn fold: "Worked for 3m 10s" over a finished turn's narration and tool calls.
    Fold {
        turn_id: TurnId,
        key: String,
        label: String,
        expanded: bool,
    },
    /// Consecutive tool calls and reasoning, summarized ("Ran 2 commands and read 1 file").
    Group {
        items: Vec<Item>,
        live: bool,
        /// The turn's time, on a live group the "Working for" line stands far above.
        time: Option<String>,
    },
    Diff(TurnId),
    /// Why a turn failed or that it was stopped, under the turn.
    Outcome {
        turn_id: TurnId,
        failed: Option<String>,
        /// Why a stopped turn stopped (T3's `run_interrupt_result`).
        reason: Option<String>,
    },
    /// A subagent's or side chat's thread opens with the thread it belongs to (T3's "Subagent
    /// of" and "Context from" dividers); `true` for a side chat.
    ParentLink(ThreadId, bool),
    /// T3's `ModelSwitchRow`: the message of this turn changed the model or its effort.
    ModelSwitch {
        turn_id: TurnId,
        label: String,
    },
    /// T3's pending handoff, at the timeline's end: the next message moves the thread to another
    /// provider.
    PendingHandoff {
        from: ochre_core::handoff::HandoffEndpoint,
        to: ochre_core::handoff::HandoffEndpoint,
    },
    /// A Stop the agent has not confirmed, with Force stop.
    UnansweredStop,
    /// The thread's folder is gone, and what can be done about it.
    WorkspaceMissing(ThreadId),
    /// T3's "Working for 5s" over the running turn's work, where its "Worked for…" fold will be.
    Working {
        since: Option<Millis>,
        /// The message waits for its worktree.
        worktree: bool,
    },
    /// T3's "Thinking" at the end of a running turn that shows nothing else at work, or the
    /// `agents` it waits for.
    Thinking {
        agents: usize,
        /// The agent does not have the message yet, see [`GETTING_READY`].
        ready: bool,
        /// See [`Self::Group`].
        time: Option<String>,
    },
    /// The turn waits for a person: for an answer (`true`) or an approval.
    Waiting(bool),
    /// See [`queued_messages`].
    Queued(Pane),
    /// T3's `html-render` row: a page an agent published with `html_render`, in place of the
    /// tool's own work-log row.
    HtmlRender {
        item_id: ItemId,
        reference: ochre_wire::html_render::Reference,
        /// Set when the row is an MCP app rather than a page.
        app: Option<crate::mcp_app_ui::AppRow>,
    },
}

impl TimelineRow {
    fn key(&self) -> String {
        match self {
            Self::Item(item) | Self::Answer(item) => item.id.to_string(),
            Self::Meta(item) => format!("meta-{}", item.id),
            Self::Streaming { item_id, .. } => format!("stream-{item_id}"),
            Self::Fold { key, .. } => key.clone(),
            Self::Group { items, .. } => format!("group-{}", items[0].id),
            Self::Diff(turn_id) => format!("diff-{turn_id}"),
            Self::Outcome { turn_id, .. } => format!("outcome-{turn_id}"),
            Self::ParentLink(parent, _) => format!("parent-{parent}"),
            Self::ModelSwitch { turn_id, .. } => format!("model-switch-{turn_id}"),
            Self::PendingHandoff { .. } => "pending-handoff".into(),
            Self::UnansweredStop => "unanswered-stop".into(),
            Self::WorkspaceMissing(_) => "workspace-missing-row".into(),
            Self::Working { .. } => "working-row".into(),
            Self::Thinking { .. } => "thinking-row".into(),
            Self::Waiting(_) => "waiting-row".into(),
            Self::Queued(_) => "queued-row".into(),
            Self::HtmlRender { item_id, .. } => format!("html-{item_id}"),
        }
    }

    /// A line of T3's work log (`timelineRowIsWorkLog`), which stand close together.
    fn is_work(&self) -> bool {
        match self {
            Self::Group { .. } | Self::Thinking { .. } | Self::Outcome { failed: None, .. } => true,
            Self::Item(item) => match item.kind {
                ItemKind::ToolCall { .. } => sent_message_of(item).is_none(),
                ItemKind::Reasoning { .. } => true,
                _ => false,
            },
            _ => false,
        }
    }

    /// The room under a row before `next` (T3's `TimelineRowContent` and `WorkLogBlock`). A
    /// work-log line stands 2 points inside its row (T3's `py-0.5`), as a reply does, so the gap
    /// between the two is the same whichever comes first.
    fn space_after(&self, next: Option<&Self>) -> f32 {
        let under = match self {
            Self::Item(item) if matches!(item.kind, ItemKind::UserMessage { .. }) => 16.0,
            Self::Item(item) if matches!(item.kind, ItemKind::ProposedPlan { .. }) => 16.0,
            Self::Diff(_) | Self::Meta(_) => 16.0,
            // The files belong to the reply; its meta row is already between them.
            Self::Answer(_) if matches!(next, Some(Self::Diff(_))) => 8.0,
            Self::Answer(_) => 16.0,
            Self::Outcome {
                failed: Some(_), ..
            } => 16.0,
            Self::Fold { .. } | Self::Working { .. } => 6.0,
            _ if self.is_work() && next.is_some_and(Self::is_work) => 0.0,
            _ => 8.0,
        };
        let inset = |row: &Self| if row.is_work() { 2.0 } else { 0.0 };
        inset(self) + under + next.map_or(0.0, inset)
    }

    fn render(&self, state: &AppState, now: Millis, kit: &Kit) -> El {
        match self {
            Self::Item(item) => render_item(item, state, kit),
            Self::Answer(item) => render_reply(item, true, state, kit),
            Self::Meta(item) => el()
                .key(format!("meta-{}", item.id))
                .w_full()
                .px(4.0)
                .child(reply_meta(item, true, state, kit)),
            Self::Streaming {
                item_id,
                text: source,
            } => {
                let shown = crate::md::blank_question_fences(source);
                assistant_markdown(state, item_id, &shown, true, Vec::new(), None, kit)
            }
            Self::Fold {
                key,
                label,
                expanded,
                turn_id,
            } => render_fold(key, label, *expanded, turn_id, kit),
            Self::Group { items, live, time } => {
                render_group(items, *live, time.as_deref(), state, kit)
            }
            Self::Diff(turn_id) => state.turn_diff(turn_id).map_or_else(el, |cache| {
                let empty = matches!(&cache.load, crate::diff_sources::DiffLoad::Loaded(files) if files.is_empty());
                // Asked again once the host is back; the notice of the outage says enough.
                if state.offline() && matches!(cache.load, crate::diff_sources::DiffLoad::Failed(_)) {
                    return el();
                }
                let latest = state
                    .thread
                    .as_ref()
                    .and_then(|thread| thread.turns.last())
                    .is_some_and(|turn| &turn.id == turn_id);
                if empty && latest && settle_marks() {
                    return el().child(el().key("diff-settled"));
                }
                diff_view::changed_files_card(turn_id, cache, &state.expanded, kit)
            }),
            Self::Outcome {
                failed: Some(message),
                ..
            } => row()
                .w_full()
                .px(12.0)
                .py(8.0)
                .gap(8.0)
                .radius(kit.radius.md)
                .fill(kit.c.danger.bg)
                .child(glyph(&icons::ALERT, 14.0, kit.c.danger.icon))
                .child(
                    text(message.clone())
                        .font(kit.ty.small)
                        .color(kit.c.danger.fg)
                        .wrap_anywhere()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                ),
            Self::Working { since, worktree } => working_line(*since, *worktree, now, kit),
            Self::Thinking {
                agents,
                ready,
                time,
            } => thinking_line(*agents, *ready, time.as_deref(), kit),
            Self::Waiting(answer) => waiting_line(*answer, kit),
            Self::Queued(pane) => {
                let _entered = state.entered(pane);
                queued_messages(state, kit, pane).unwrap_or_else(el)
            }
            Self::ParentLink(parent, side) => render_parent_link(parent, *side, state, kit),
            Self::ModelSwitch { turn_id, label } => crate::provider_switch::model_switch_row(
                format!("model-switch-{turn_id}"),
                label.clone(),
                kit,
            ),
            Self::PendingHandoff { from, to } => crate::provider_switch::handoff_row(
                state,
                "pending-handoff".into(),
                Some(from),
                to,
                true,
                false,
                kit,
            ),
            Self::WorkspaceMissing(thread) => {
                crate::workspace_ui::missing_row(state, thread, kit).unwrap_or_else(el)
            }
            Self::UnansweredStop => state
                .extra
                .stop_watch
                .as_ref()
                .map_or_else(el, |watch| crate::now_rows::unanswered_stop_row(watch, kit)),
            Self::HtmlRender {
                item_id,
                reference,
                app,
            } => crate::html_row::render(state, item_id, reference, app.as_ref(), kit),
            Self::Outcome {
                failed: None,
                reason,
                ..
            } => run_interrupted_row(reason.as_deref(), kit),
        }
    }
}

/// T3's "Run interrupted" line at the end of a stopped turn's work rows, with why.
fn run_interrupted_row(reason: Option<&str>, kit: &Kit) -> El {
    let label = match reason {
        Some("Stopped by user") => Some(t!("Stopped by user")),
        Some("Stopped by the provider") => Some(t!("Stopped by the provider")),
        // Other reasons are an agent's own words and show as written.
        Some(other) if !other.is_empty() => Some(other.to_owned()),
        _ => None,
    };
    work_line(
        glyph(&icons::CIRCLE_STOP, 16.0, kit.c.icon_muted),
        match label {
            Some(label) => format!("{} {label}", t!("Run interrupted")),
            None => t!("Run interrupted"),
        },
        None,
        false,
        kit,
    )
}

enum TimelineEntry {
    Item(Item),
    Streaming {
        item_id: ItemId,
        text: String,
    },
    /// A finished `html_render` call (see [`TimelineRow::HtmlRender`]).
    Html {
        item_id: ItemId,
        reference: ochre_wire::html_render::Reference,
        app: Option<crate::mcp_app_ui::AppRow>,
    },
}

impl TimelineEntry {
    fn id(&self) -> &ItemId {
        match self {
            Self::Item(item) => &item.id,
            Self::Streaming { item_id, .. } | Self::Html { item_id, .. } => item_id,
        }
    }

    fn is_compaction(&self) -> bool {
        matches!(self, Self::Item(item) if matches!(item.kind, ItemKind::Compaction { .. }))
    }

    fn is_reply(&self) -> bool {
        matches!(self, Self::Item(item) if matches!(item.kind, ItemKind::AssistantText { .. }))
    }

    fn says_something(&self) -> bool {
        matches!(self, Self::Item(Item { kind: ItemKind::AssistantText { text }, .. })
            if !text.trim().is_empty())
    }
}

/// T3's chat lane padding (48) while an inline details card narrows the column, else `normal`.
fn lane_pad(state: &AppState, normal: f32) -> f32 {
    if state.details_lane_inset(chat_width(state)) > 0.0 {
        crate::details_layout::LANE_PADDING
    } else {
        normal
    }
}

fn timeline(state: &AppState, kit: &Kit) -> El {
    match &state.thread {
        Some(thread) => timeline_in(state, kit, thread, "timeline", false),
        None => el().grow(1.0),
    }
}

/// A thread's timeline under `key`; `embedded` is a side chat's pane, with no details card
/// beside it.
/// T3's `CHAT_LIST_ANCHOR_OFFSET`: how far below the top the last message sits when a thread
/// opens on it.
pub(crate) const OPENING_ANCHOR_OFFSET: f32 = 16.0;

/// The key of the row of `thread`'s last message from the user (not a turn Ochre resumed or a
/// run a task or a watch started: those are rows of their own kind).
pub(crate) fn last_user_row(thread: &ThreadView) -> Option<String> {
    thread
        .items
        .iter()
        .rev()
        .find(|item| {
            matches!(item.kind, ItemKind::UserMessage { .. })
                && thread.turns.iter().any(|turn| {
                    let started = turn.continuation || turn.scheduled_task_id.is_some();
                    turn.id == item.turn_id
                        && !(started && crate::task_news_ui::opens_turn(thread, item))
                })
                && crate::task_news_ui::notice(thread, item).is_none()
        })
        .map(|item| item.id.to_string())
}

/// T3 shows "Scroll to end" once the timeline stands this far above its end.
const SCROLL_TO_END_MIN: f32 = 160.0;

pub(crate) fn timeline_in(
    state: &AppState,
    kit: &Kit,
    thread: &ThreadView,
    key: &str,
    embedded: bool,
) -> El {
    let pane: Pane = embedded.then(|| thread.summary.thread.id.clone());
    let rows = rows_now(thread, state, &pane);
    // A thread this window just started is no thread whose history is missing.
    let started = state
        .sent_to(Some(&thread.summary.thread.id))
        .any(crate::sent_now::Sent::starts);
    if crate::thread_loading::lacks_history(thread) && !started {
        return crate::thread_loading::placeholder(state, &thread.summary.thread.id, kit);
    }
    if rows.is_empty() {
        // T3's `Empty`: an icon, a title and what to do.
        return col()
            .w_full()
            .grow(1.0)
            .center()
            .padding(24.0)
            .gap(12.0)
            .child(
                el().size(36.0, 36.0)
                    .center()
                    .radius(kit.radius.lg)
                    .fill(kit.c.layer_02)
                    .child(glyph(&icons::MESSAGE, 18.0, kit.c.icon_muted)),
            )
            .child(
                col()
                    .gap(2.0)
                    .items_center()
                    .child(
                        text(t!("No messages yet"))
                            .font(kit.ty.ui_medium)
                            .color(kit.c.text_base),
                    )
                    .child(
                        text(t!("Send a message to start the conversation."))
                            .font(kit.ty.ui)
                            .color(kit.c.text_muted),
                    ),
            );
    }
    list_of(state, kit, rows, Some(thread), key, embedded)
}

/// The message on its way to a thread that is not there yet, or whose history is not.
fn starting_timeline(state: &AppState, kit: &Kit) -> Option<El> {
    let mut rows = Vec::new();
    let thread = state.selected.as_ref();
    if thread.is_some() && !state.sent_to(thread).any(crate::sent_now::Sent::starts) {
        return None;
    }
    sent_rows(state, thread, &mut rows, None);
    (!rows.is_empty()).then(|| list_of(state, kit, rows, None, "timeline", false))
}

/// The rows of a sent message the host does not show yet, and of the turn it starts: T3's
/// optimistic message, its working row and "Thinking", all at `at` or at the end. One that joins
/// a turn or waits shows there ([`rows_now`]).
fn sent_rows(
    state: &AppState,
    thread: Option<&ThreadId>,
    rows: &mut Vec<TimelineRow>,
    at: Option<usize>,
) {
    let mut new = Vec::new();
    let mut turn = None;
    for sent in state.sent_to(thread) {
        let worktree = match sent.way {
            Way::Queue => continue,
            // The turn it was for is over: the host makes it one of its own.
            Way::Steer | Way::Turn => false,
            Way::NewThread { worktree } => worktree,
        };
        new.extend(sent.item().map(TimelineRow::Item));
        turn.get_or_insert((sent.at, worktree));
    }
    // Nobody works on a message that has not arrived; the notice of the outage says that it waits.
    if let Some((since, worktree)) = turn.filter(|_| !state.outage_shows()) {
        new.push(TimelineRow::Working {
            since: Some(since),
            worktree,
        });
        if !worktree {
            new.push(TimelineRow::Thinking {
                agents: 0,
                ready: true,
                time: None,
            });
        }
    }
    let at = at.unwrap_or(rows.len());
    rows.splice(at..at, new);
}

/// A reply that just ended is mostly the turn's last: "Thinking" would only flash under it (T3
/// waits for a turn that has not ended).
const AFTER_REPLY: Millis = 600;

/// How long a turn may take to reach its agent before "Thinking" gives way to what is true. Before
/// a turn runs, the project's files are saved for an undo and the agent starts: seconds at most,
/// unless the project holds gigabytes that no ignore rule names.
const GETTING_READY: Millis = 2000;

fn getting_ready(thread: &ThreadView, now: Millis) -> bool {
    active_turn(thread).is_some_and(|turn| {
        turn.status == ochre_core::TurnStatus::Queued && now - turn.created_at >= GETTING_READY
    })
}

/// `thread`'s rows with what happens now: what the running turn does, what was sent a moment
/// ago, what it waits for, and the queue (T3's `timelineFooter`).
fn rows_now(thread: &ThreadView, state: &AppState, pane: &Pane) -> Vec<TimelineRow> {
    let _entered = state.entered(pane);
    // A steer stands from the first moment where the host will put it.
    let steers = active_turn(thread)
        .map(|turn| state.sent_steers(&thread.summary.thread.id, &turn.id))
        .unwrap_or_default();
    let joined = !steers.is_empty();
    let mut rows = if joined {
        let mut thread = thread.clone();
        thread.items.extend(steers);
        timeline_rows(&thread, state)
    } else {
        timeline_rows(thread, state)
    };
    let now = now_millis();
    let at = |rows: &[TimelineRow], after_stop: bool| {
        rows.iter()
            .position(|row| match row {
                TimelineRow::WorkspaceMissing(_) => true,
                TimelineRow::UnansweredStop => !after_stop,
                _ => false,
            })
            .unwrap_or(rows.len())
    };
    // A provider's own subagent says what it does in its bar.
    if thread.summary.thread.provider_subagent.is_some() {
        rows.retain(|row| !matches!(row, TimelineRow::Working { .. }));
        return rows;
    }
    let working = rows
        .iter()
        .position(|row| matches!(row, TimelineRow::Working { .. }));
    let end = at(&rows, false);
    if thread.summary.activity == ThreadActivity::WaitingOnRequest {
        let answer = thread.requests.iter().any(|request| {
            request.decision.is_none() && matches!(request.kind, RequestKind::Questions { .. })
        });
        rows.insert(end, TimelineRow::Waiting(answer));
    } else if let Some(working) = working {
        // Nothing here moves (a loop would draw the whole window again), so where T3's line
        // shimmers the last one counts, once the counting one is out of the way.
        let elapsed = active_turn_started(Some(thread))
            .filter(|_| end > working + 2)
            .map(|since| crate::relationships_ui::format_elapsed(now - since, false));
        match rows[..end].last_mut() {
            Some(TimelineRow::Group {
                live: true, time, ..
            }) => *time = elapsed,
            last => {
                let quiet = match last {
                    Some(TimelineRow::Streaming { .. }) => false,
                    Some(TimelineRow::Item(item)) => match &item.kind {
                        ItemKind::Compaction { running, .. } => !running,
                        ItemKind::AssistantText { .. } => now - item.created_at >= AFTER_REPLY,
                        _ => true,
                    },
                    _ => true,
                };
                if quiet {
                    let agents = running_agents(&rows[..end]);
                    rows.insert(
                        end,
                        TimelineRow::Thinking {
                            agents,
                            ready: !getting_ready(thread, now),
                            time: elapsed,
                        },
                    );
                }
            }
        }
    }
    if !joined {
        let end = at(&rows, false);
        sent_rows(state, Some(&thread.summary.thread.id), &mut rows, Some(end));
    }
    if !state.queued().is_empty() || !state.sent_queued().is_empty() {
        rows.insert(at(&rows, true), TimelineRow::Queued(pane.clone()));
    }
    rows
}

/// The subagents still at work at the end of `rows`; a reply below them only parks on them
/// (T3's `runningSubagentsAtRunTail`).
fn running_agents(rows: &[TimelineRow]) -> usize {
    rows.iter()
        .rev()
        .map_while(|row| match row {
            TimelineRow::Item(item) if is_subagent(item) => {
                Some(usize::from(!crate::work_log::finished(item)))
            }
            TimelineRow::Item(item) if matches!(item.kind, ItemKind::AssistantText { .. }) => {
                Some(0)
            }
            _ => None,
        })
        .sum()
}

/// The scrolling list of `rows` under `key`; without a `thread` there is no minimap.
fn list_of(
    state: &AppState,
    kit: &Kit,
    rows: Vec<TimelineRow>,
    thread: Option<&ThreadView>,
    key: &str,
    embedded: bool,
) -> El {
    let now = now_millis();
    // T3's minimap, beside the main timeline only.
    let minimap = thread
        .filter(|_| !embedded && !state.compact())
        .map(|thread| Rc::new(minimap_items(&rows, thread)))
        .filter(|items| items.len() >= crate::timeline_minimap::MIN_ITEMS);
    let rows = Rc::new(rows);
    let key_rows = rows.clone();
    let top_rows = rows.clone();
    let row_keys: Vec<String> = if minimap.is_some() {
        rows.iter().map(|row| row.key()).collect()
    } else {
        Vec::new()
    };
    let list_kit = kit.clone();
    let rect_key = key.to_owned();
    let (side_pad, inset) = if embedded || state.compact() {
        (if embedded { 12.0 } else { 8.0 }, 0.0)
    } else {
        (24.0, state.details_lane_inset(chat_width(state)))
    };
    let list = col()
        .w_full()
        .max_w(chat_width(state))
        .px(side_pad)
        .py(16.0)
        .growth(GrowthSpec::default())
        .virtual_rows(
            rows.len(),
            112.0,
            move |_: &AppState, index| key_rows[index].key().into(),
            move |state: &AppState, index| {
                let row_key = format!("{rect_key}/{}", rows[index].key());
                let drawn =
                    crate::draw_guard::row(&list_kit, || rows[index].render(state, now, &list_kit));
                let shown = crate::broadcast::hide(drawn).on_layout_tx(
                    move |state: &mut AppState, rect, tx: &mut Tx| {
                        state.row_rects.insert(row_key.clone(), rect);
                        tx.live_only();
                    },
                );
                col()
                    .w_full()
                    .pb(rows[index].space_after(rows.get(index + 1)))
                    .child(shown)
            },
        );
    let row_indices: Option<Vec<usize>> = minimap
        .as_ref()
        .map(|items| items.iter().map(|item| item.row_index).collect());
    let top_key = key.to_owned();
    let list = list.on_visible_rows(move |state: &mut AppState, range: std::ops::Range<usize>| {
        let first = top_rows.get(range.start).map(TimelineRow::key);
        state.follow.first_row(&top_key, first);
        row_indices
            .as_ref()
            .is_some_and(|indices| state.minimap_visible_rows(&row_keys, indices, range))
    });
    let rect_key = key.to_owned();
    let far_key = key.to_owned();
    let scroller = crate::timeline_follow::viewport(col(), state, key)
        .key(key.to_owned())
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .on_far_from_bottom(SCROLL_TO_END_MIN, move |state: &mut AppState, far| {
            state.chat.set_scrolled_up(&far_key, far)
        })
        .on_layout_tx(move |state: &mut AppState, rect, tx: &mut Tx| {
            // A new size redraws the minimap, which is placed by it.
            if state.row_rects.insert(rect_key.clone(), rect) == Some(rect) {
                tx.live_only();
            }
        })
        .scroll_edge_fade(12.0)
        .items_center()
        .pl(side_pad)
        .pr(side_pad + inset)
        .child(list)
        .scroll_bar(kit);
    let jump = state
        .chat
        .scrolled_up
        .contains(key)
        .then(|| crate::message_actions::scroll_to_end(state, key, kit));
    let rail = minimap.and_then(|items| {
        let rect = state.row_rects.get(key)?;
        // The lane is the chat column centred between the timeline's paddings.
        let available = rect[2] - 2.0 * side_pad - inset;
        let lane = available.min(chat_width(state));
        let lane_left = side_pad + (available - lane) / 2.0;
        Some(crate::timeline_minimap::overlay(
            state, kit, &items, *rect, lane_left,
        ))
    });
    // Always in the same place of the view, whatever comes over or above it: a viewport that
    // moves in the tree, as for "Scroll to end", is a new one and forgets where the reader was.
    col()
        .key(format!("{key}-pane"))
        .w_full()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .child(scroller)
        .children(rail.unwrap_or_default())
        .children(jump)
}

/// What the timeline minimap shows for each user message, from the rows as drawn.
fn minimap_items(rows: &[TimelineRow], thread: &ThreadView) -> Vec<crate::timeline_minimap::Item> {
    use crate::timeline_minimap::RowRole;
    // A message Ochre sent itself, to resume work or with news, is no message of the user's.
    let own: std::collections::HashSet<&TurnId> = thread
        .turns
        .iter()
        .filter(|turn| turn.continuation || turn.notification.is_some())
        .map(|turn| &turn.id)
        .collect();
    let sent_by_ochre =
        |item: &Item| own.contains(&item.turn_id) && crate::task_news_ui::opens_turn(thread, item);
    crate::timeline_minimap::derive_items(rows.iter().map(|row| {
        let role = match row {
            TimelineRow::Item(item) | TimelineRow::Answer(item) => match &item.kind {
                ItemKind::UserMessage { text }
                    if !sent_by_ochre(item) && ochre_core::task_news::recognise(text).is_none() =>
                {
                    RowRole::User(text)
                }
                ItemKind::AssistantText { text } => RowRole::Assistant(text),
                _ => RowRole::Other,
            },
            TimelineRow::Streaming { text, .. } => RowRole::Assistant(text),
            _ => RowRole::Other,
        };
        (row.key(), role)
    }))
}

/// The items the timeline shows as rows of their own, in order. With `unfold`, as if every
/// "Worked for…" fold were open: T3's find searches folded replies and opens the fold.
pub(crate) fn shown_items(thread: &ThreadView, state: &AppState, unfold: bool) -> Vec<Item> {
    timeline_rows_with(thread, state, unfold)
        .into_iter()
        .filter_map(|row| match row {
            TimelineRow::Item(item) | TimelineRow::Answer(item) => Some(item),
            _ => None,
        })
        .collect()
}

fn timeline_rows(thread: &ThreadView, state: &AppState) -> Vec<TimelineRow> {
    timeline_rows_with(thread, state, false)
}

fn timeline_rows_with(thread: &ThreadView, state: &AppState, unfold: bool) -> Vec<TimelineRow> {
    let mut entries = BTreeMap::new();
    for item in &thread.items {
        entries.insert(item.id.clone(), TimelineEntry::Item(item.clone()));
    }
    for (item_id, stream) in &state.streaming {
        if stream.thread_id == thread.summary.thread.id
            && let Some(text) = state.streamed_text(stream, &thread.summary.thread.project_id)
        {
            entries
                .entry(item_id.clone())
                .or_insert_with(|| TimelineEntry::Streaming {
                    item_id: item_id.clone(),
                    text,
                });
        }
    }

    let side_chat = thread.summary.thread.side_chat.as_ref();
    let parent = side_chat
        .map(|side| side.parent_thread_id.clone())
        .or_else(|| crate::sidebar::parent_of(&thread.summary.thread));
    let mut by_turn: BTreeMap<TurnId, Vec<TimelineEntry>> = BTreeMap::new();
    let mut streaming = Vec::new();
    for entry in entries.into_values() {
        match entry {
            TimelineEntry::Item(item) => by_turn
                .entry(item.turn_id.clone())
                .or_default()
                .push(TimelineEntry::Item(item)),
            stream @ TimelineEntry::Streaming { .. } => streaming.push(stream),
            // Pages are made from items later; nothing builds one here.
            TimelineEntry::Html { .. } => {}
        }
    }
    let now = now_millis();
    let mut rows = Vec::new();
    if let Some(parent) = parent {
        rows.push(TimelineRow::ParentLink(parent, side_chat.is_some()));
    }
    let handed_off: std::collections::HashSet<TurnId> = thread
        .items
        .iter()
        .filter(|i| matches!(i.kind, ItemKind::Handoff { .. }) && side_chat.is_none())
        .map(|i| i.turn_id.clone())
        .collect();
    let switches = crate::provider_switch::model_switches(&thread.turns, &handed_off, &|s| {
        state.selection_facts(s)
    });
    let working = working_turn(thread);
    let waits = thread.summary.activity == ThreadActivity::WaitingOnRequest;
    // Queued messages show above the composer (T3's queue), not in the timeline.
    for turn in thread.turns.iter().filter(|t| !t.waiting) {
        let mut entries = by_turn.remove(&turn.id).unwrap_or_default();
        if turn.status.is_open() && !streaming.is_empty() {
            // A reply that was being written when a steer came stays above it.
            entries.append(&mut streaming);
            entries.sort_by(|a, b| a.id().cmp(b.id()));
        }
        let mut body = Vec::with_capacity(entries.len());
        for entry in entries {
            match entry {
                // A side chat's "Context from" divider already marks the context it was handed.
                TimelineEntry::Item(Item {
                    kind: ItemKind::Handoff { .. },
                    ..
                }) if side_chat.is_some() => {}
                TimelineEntry::Item(
                    item @ Item {
                        kind:
                            ItemKind::NewSession
                            | ItemKind::Notice { .. }
                            | ItemKind::McpSignIn { .. }
                            | ItemKind::Handoff { .. },
                        ..
                    },
                ) => rows.push(TimelineRow::Item(item)),
                TimelineEntry::Item(Item {
                    kind: ItemKind::Interrupt { .. },
                    ..
                }) => {}
                other => body.push(other),
            }
        }
        if let Some(label) = switches.get(&turn.id) {
            rows.push(TimelineRow::ModelSwitch {
                turn_id: turn.id.clone(),
                label: label.clone(),
            });
        }
        TurnRows {
            turn,
            state,
            unfold,
            now,
            rows: &mut rows,
            stretch: Vec::new(),
            steer: None,
            start: None,
            top_fold: false,
            steer_fold: false,
            working: working == Some(&turn.id),
            waits,
        }
        .fill(body);
    }
    for turn in thread
        .turns
        .iter()
        .filter(|turn| !turn.status.is_open() && turn.has_checkpoints())
    {
        let assistant = rows.iter().rposition(|row| {
            matches!(
                row,
                TimelineRow::Item(Item {
                    kind: ItemKind::AssistantText { .. },
                    turn_id,
                    ..
                }) if turn_id == &turn.id
            )
        });
        let after_turn = rows.iter().rposition(|row| match row {
            TimelineRow::Item(item) => item.turn_id == turn.id,
            TimelineRow::Group { items, .. } => items[0].turn_id == turn.id,
            TimelineRow::Fold { turn_id, .. } => turn_id == &turn.id,
            _ => false,
        });
        if let Some(index) = assistant.or(after_turn) {
            rows.insert(index + 1, TimelineRow::Diff(turn.id.clone()));
        }
    }
    for turn in &thread.turns {
        let failed = match &turn.status {
            ochre_core::TurnStatus::Failed { message }
                if message == ochre_wire::providers::USAGE_LIMIT_MESSAGE
                    && thread.summary.thread.usage_limit.is_some() =>
            {
                continue;
            }
            ochre_core::TurnStatus::Failed { message } => Some(message.clone()),
            ochre_core::TurnStatus::Interrupted => None,
            _ => continue,
        };
        let last = rows.iter().rposition(|row| match row {
            TimelineRow::Item(item) => item.turn_id == turn.id,
            TimelineRow::Group { items, .. } => items[0].turn_id == turn.id,
            TimelineRow::Fold { turn_id, .. } => turn_id == &turn.id,
            TimelineRow::Diff(turn_id) => turn_id == &turn.id,
            _ => false,
        });
        if let Some(index) = last {
            let reason = thread.items.iter().find_map(|item| match &item.kind {
                ItemKind::Interrupt { message } if item.turn_id == turn.id => Some(message.clone()),
                _ => None,
            });
            rows.insert(
                index + 1,
                TimelineRow::Outcome {
                    turn_id: turn.id.clone(),
                    failed,
                    reason,
                },
            );
        }
    }
    if let Some((from, to)) = state.pending_handoff_of(thread) {
        rows.push(TimelineRow::PendingHandoff { from, to });
    }
    if state.unanswered_stop(&thread.summary.thread.id).is_some() {
        rows.push(TimelineRow::UnansweredStop);
    }
    if state.missing_workspace(&thread.summary.thread.id).is_some() {
        rows.push(TimelineRow::WorkspaceMissing(
            thread.summary.thread.id.clone(),
        ));
    }
    with_metas(rows, thread)
}

/// The turn the agent works on: not one that only waits for background work, nor a bare
/// `/compact`, whose compaction row stands for all of it (T3's `workingRowSuppressed`).
fn working_turn(thread: &ThreadView) -> Option<&TurnId> {
    if crate::background_work_ui::only_waits(thread) {
        return None;
    }
    let turn = active_turn(thread)?;
    let mut items = thread.items.iter().filter(|item| item.turn_id == turn.id);
    let compacts = |item: &Item| match &item.kind {
        ItemKind::UserMessage { text } => text.trim() == "/compact",
        ItemKind::Compaction { .. } => true,
        _ => false,
    };
    let only_compacts = items.clone().next().is_some() && items.all(compacts);
    (!only_compacts).then_some(&turn.id)
}

/// Gives each finished turn's last reply its meta row: under it, or below the work that came
/// after it.
fn with_metas(rows: Vec<TimelineRow>, thread: &ThreadView) -> Vec<TimelineRow> {
    let ended: std::collections::HashSet<&TurnId> = thread
        .turns
        .iter()
        .filter(|turn| !turn.status.is_open())
        .map(|turn| &turn.id)
        .collect();
    let mut last: std::collections::HashMap<&TurnId, &ItemId> = std::collections::HashMap::new();
    for item in &thread.items {
        if matches!(item.kind, ItemKind::AssistantText { .. }) && ended.contains(&item.turn_id) {
            last.insert(&item.turn_id, &item.id);
        }
    }
    let mut out: Vec<TimelineRow> = Vec::with_capacity(rows.len() + 1);
    let mut rows = rows.into_iter().peekable();
    while let Some(row) = rows.next() {
        let item = match row {
            TimelineRow::Item(item) if last.get(&item.turn_id) == Some(&&item.id) => item,
            row => {
                out.push(row);
                continue;
            }
        };
        let mut after = Vec::new();
        let mut below = false;
        while let Some(next) = rows.next_if(|next| match next {
            TimelineRow::Diff(turn) | TimelineRow::Outcome { turn_id: turn, .. } => {
                turn == &item.turn_id
            }
            TimelineRow::Group { items, .. } => items[0].turn_id == item.turn_id,
            TimelineRow::Item(next) => next.turn_id == item.turn_id && is_subagent(next),
            _ => false,
        }) {
            below |= !matches!(next, TimelineRow::Diff(_));
            after.push(next);
        }
        if below {
            out.push(TimelineRow::Item(item.clone()));
            out.append(&mut after);
            out.push(TimelineRow::Meta(item));
        } else {
            out.push(TimelineRow::Answer(item));
            out.append(&mut after);
        }
    }
    out
}

/// The replies of a turn, by position, that stay in view although they are not its last one.
fn kept_replies(body: &[TimelineEntry], open: bool, zen: bool) -> Vec<usize> {
    use crate::turn_fold::Entry;
    let replies = body.iter().filter(|e| e.is_reply()).count();
    if replies < 2 || (open && !zen) {
        return Vec::new();
    }
    let mut worked = false;
    let entries: Vec<Entry> = body
        .iter()
        .map(|entry| {
            let TimelineEntry::Item(item) = entry else {
                return Entry::Notice;
            };
            let entry = match &item.kind {
                ItemKind::AssistantText { text } if text.trim().is_empty() => Entry::Notice,
                ItemKind::AssistantText { text } => Entry::Reply(text),
                ItemKind::UserMessage { .. } | ItemKind::NoticeMessage { .. } if worked => {
                    Entry::Steer
                }
                ItemKind::UserMessage { .. } => return Entry::Notice,
                ItemKind::Reasoning { .. } => Entry::Reasoning,
                ItemKind::SecretRequest { .. } => Entry::Pause,
                ItemKind::ToolCall { .. } if sent_message_of(item).is_some() => Entry::Notice,
                ItemKind::ToolCall {
                    name,
                    output: Some(_),
                    is_error: false,
                    ..
                } if crate::turn_fold::is_question(name) => Entry::Answered,
                // It only stops waiting.
                ItemKind::ToolCall { name, input, .. }
                    if name.ends_with("background_wait") && input["waiting"] == false =>
                {
                    Entry::Work("")
                }
                ItemKind::ToolCall { name, .. } => Entry::Work(name),
                _ => Entry::Work(""),
            };
            worked = true;
            entry
        })
        .collect();
    let mut kept = if open {
        Vec::new()
    } else {
        crate::turn_fold::retained(&entries)
    };
    if zen {
        kept.extend(crate::turn_fold::steer_answers(&entries));
    }
    kept
}

/// A turn's rows in the order things happened: its message, its work, each steer where it came.
/// Once the turn has ended its narration and tool calls fold under "Worked for…", and what came
/// after a steer under a fold of its own below that steer (T3's `deriveTurnFolds`).
struct TurnRows<'a> {
    turn: &'a ochre_core::Turn,
    state: &'a AppState,
    unfold: bool,
    now: Millis,
    rows: &'a mut Vec<TimelineRow>,
    /// The work since the last steer, and whether a fold hides it.
    stretch: Vec<(TimelineEntry, bool)>,
    /// The steer the stretch follows, and when it came.
    steer: Option<(ItemId, Millis)>,
    /// Where the turn's work starts, once it has any.
    start: Option<usize>,
    top_fold: bool,
    steer_fold: bool,
    /// The agent works on it now, and whether it waits for a person.
    working: bool,
    waits: bool,
}

impl TurnRows<'_> {
    fn fill(&mut self, body: Vec<TimelineEntry>) {
        let open = self.turn.status.is_open();
        let mode = self.state.settings.tool_calls;
        let zen = mode == ochre_wire::settings::ToolCalls::Zen;
        let compacted = body.iter().any(TimelineEntry::is_compaction);
        // T3's "(empty response)" shows only when the turn said nothing else.
        let has_reply = body.iter().any(TimelineEntry::says_something);
        let answer = (!open)
            .then(|| {
                body.iter().rposition(|e| {
                    if has_reply {
                        e.says_something()
                    } else {
                        e.is_reply()
                    }
                })
            })
            .flatten();
        let kept = kept_replies(&body, open, zen);
        let last_compaction = body.iter().rposition(TimelineEntry::is_compaction);
        for (index, entry) in body.into_iter().enumerate() {
            let item = match entry {
                TimelineEntry::Item(item) => item,
                streaming => {
                    if !zen {
                        self.stretch.push((streaming, false));
                    }
                    continue;
                }
            };
            match &item.kind {
                ItemKind::UserMessage { text } | ItemKind::NoticeMessage { text, .. } => {
                    // T3 shows the compaction row in place of a bare "/compact".
                    if compacted && text.trim() == "/compact" {
                        continue;
                    }
                    self.flush(Some(item.created_at));
                    if self.start.is_some() {
                        self.steer = Some((item.id.clone(), item.created_at));
                    }
                    self.rows.push(TimelineRow::Item(item));
                    continue;
                }
                ItemKind::AssistantText { text } => {
                    if Some(index) == answer || kept.contains(&index) {
                        self.stretch.push((TimelineEntry::Item(item), false));
                    } else if !zen && !(has_reply && text.trim().is_empty()) {
                        self.stretch.push((TimelineEntry::Item(item), !open));
                    }
                    continue;
                }
                // A fold keeps only the latest compaction: the others lose their place.
                ItemKind::Compaction { .. } => {
                    let hidden = !open && !zen && Some(index) != last_compaction;
                    self.stretch.push((TimelineEntry::Item(item), hidden));
                    continue;
                }
                // Subagent rows, secret cards and plans stay in view.
                ItemKind::SecretRequest { .. } | ItemKind::ProposedPlan { .. } => {
                    self.stretch.push((TimelineEntry::Item(item), false));
                    continue;
                }
                _ if is_subagent(&item) => {
                    self.stretch.push((TimelineEntry::Item(item), false));
                    continue;
                }
                _ => {}
            }
            // The page shows in place of the tool call whatever the tool-call setting.
            if let Some(reference) = crate::html_row::reference_of(&item) {
                let page = TimelineEntry::Html {
                    item_id: item.id.clone(),
                    reference,
                    app: None,
                };
                self.stretch.push((page, false));
                continue;
            }
            // What `send_to_user` showed is the agent's own words, whatever the setting.
            if sent_message_of(&item).is_some() {
                self.stretch.push((TimelineEntry::Item(item), false));
                continue;
            }
            // So does an MCP app a tool call carries.
            if let Some((reference, app)) = crate::mcp_app_ui::row_of(&item) {
                let page = TimelineEntry::Html {
                    item_id: item.id.clone(),
                    reference,
                    app: Some(app),
                };
                self.stretch.push((page, false));
                continue;
            }
            if zen || crate::work_log::hidden(&item, mode, &self.state.settings.hidden_tools) {
                continue;
            }
            // A call that failed after the answer is news the answer does not have.
            let late_failure = answer.is_some_and(|a| index > a) && crate::work_log::failed(&item);
            self.stretch
                .push((TimelineEntry::Item(item), !open && !late_failure));
        }
        self.flush(None);
        // The top row holds the whole turn's time, even when only work after a steer folds.
        if self.steer_fold
            && !self.top_fold
            && let Some(start) = self.start
        {
            let fold = self.fold(None, None);
            self.rows.insert(start, fold);
        }
        if self.working {
            let turn = self.turn;
            self.rows.insert(
                self.start.unwrap_or(self.rows.len()),
                TimelineRow::Working {
                    since: Some(turn.started_at.unwrap_or(turn.created_at)),
                    worktree: false,
                },
            );
        }
    }

    /// Ends the stretch, `at` the next steer or with the turn.
    fn flush(&mut self, at: Option<Millis>) {
        if self.stretch.is_empty() {
            return;
        }
        let first = self.start.is_none();
        self.start.get_or_insert(self.rows.len());
        let mut entries = std::mem::take(&mut self.stretch);
        let hides = entries
            .iter()
            .any(|(entry, hidden)| *hidden && !entry.is_compaction());
        if hides {
            let steer = self.steer.clone().filter(|_| !first);
            let fold = self.fold(steer, at);
            if !matches!(fold, TimelineRow::Fold { expanded: true, .. }) {
                entries.retain(|(_, hidden)| !hidden);
            }
            self.rows.push(fold);
            self.top_fold |= first;
            self.steer_fold |= !first;
        }
        let live = at.is_none() && self.working && !self.waits;
        for row in group_rows(entries.into_iter().map(|(entry, _)| entry), live) {
            push_row(self.rows, row);
        }
    }

    /// The fold over the turn, or over what followed `steer` until `at`.
    fn fold(&self, steer: Option<(ItemId, Millis)>, at: Option<Millis>) -> TimelineRow {
        let turn = self.turn;
        let ended = turn.ended_at.unwrap_or(self.now);
        let (key, label) = match steer {
            Some((id, since)) => (
                format!("fold-{}-{id}", turn.id),
                t!(
                    "Continued for {duration}",
                    duration = format_duration(at.unwrap_or(ended).saturating_sub(since))
                ),
            ),
            None => {
                let started = turn.started_at.unwrap_or(turn.created_at);
                let elapsed = format_duration(ended.saturating_sub(started));
                (
                    format!("fold-{}", turn.id),
                    if turn.status == ochre_core::TurnStatus::Interrupted {
                        t!("You stopped after {duration}", duration = elapsed)
                    } else {
                        t!("Worked for {duration}", duration = elapsed)
                    },
                )
            }
        };
        TimelineRow::Fold {
            turn_id: turn.id.clone(),
            expanded: self.unfold || self.state.expanded.contains(&key),
            key,
            label,
        }
    }
}

/// Adds a row; a compaction right after another of the same turn takes its place, unless that
/// one failed (T3's #62339).
fn push_row(rows: &mut Vec<TimelineRow>, row: TimelineRow) {
    if let TimelineRow::Item(Item {
        kind: ItemKind::Compaction { .. },
        turn_id,
        ..
    }) = &row
        && let Some(TimelineRow::Item(Item {
            kind: ItemKind::Compaction { failed: None, .. },
            turn_id: before,
            ..
        })) = rows.last()
        && turn_id == before
    {
        rows.pop();
    }
    rows.push(row);
}

/// The key of the fold an item sits under, if a fold hides it.
pub(crate) fn fold_over(thread: &ThreadView, state: &AppState, id: &ItemId) -> Option<String> {
    let mut fold = None;
    for row in timeline_rows_with(thread, state, true) {
        match row {
            TimelineRow::Fold { key, .. } => fold = Some(key),
            TimelineRow::Item(item) | TimelineRow::Answer(item) if &item.id == id => return fold,
            _ => {}
        }
    }
    None
}

fn render_item(item: &Item, state: &AppState, kit: &Kit) -> El {
    let expanded = &state.expanded;
    let turn = state
        .view()
        .and_then(|t| t.turns.iter().find(|turn| turn.id == item.turn_id));
    // A message sent into a turn is its own, whatever started that turn.
    let turn = turn.filter(|turn| {
        !(turn.continuation || turn.scheduled_task_id.is_some())
            || state
                .view()
                .is_some_and(|t| crate::task_news_ui::opens_turn(t, item))
    });
    let continuation = turn.is_some_and(|turn| turn.continuation);
    let notice = state
        .view()
        .and_then(|t| crate::task_news_ui::notice(t, item));
    match &item.kind {
        ItemKind::UserMessage { .. } if continuation => row()
            .key(item.id.to_string())
            .w_full()
            .gap(6.0)
            .center_y()
            .child(glyph(&icons::ALERT, 12.0, kit.c.icon_faint))
            .child(
                text(t!("Ochre restarted and resumed this turn"))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            ),
        // News for the agent, as a turn of its own or written into the running one.
        ItemKind::UserMessage { text } if let Some(n) = &notice => {
            crate::task_news_ui::notice_row(item, text, n, state, kit)
        }
        ItemKind::NoticeMessage { text, notification } => {
            crate::task_news_ui::notice_row(item, text, notification, state, kit)
        }
        // T3's "Automation" row: the message a scheduled run sent, folded under its task.
        ItemKind::UserMessage { text: source }
            if let Some(task) = turn.and_then(|turn| turn.scheduled_task_id.as_ref()) =>
        {
            crate::schedules_ui::automation_row(item.id.as_str(), source, task, state, kit)
        }
        ItemKind::UserMessage { text: source } => {
            let (body, refs) = inline_refs(source);
            let copy_text = body.clone();
            // Pictures and files sent without words are media, not a bubble around them.
            let words = !body.trim().is_empty();
            let media = crate::attachments::message_media(state, source, words, kit);
            let corners = {
                use crate::attachments::{CORNER, TIGHT_CORNER};
                let top = if media.is_some() {
                    TIGHT_CORNER
                } else {
                    CORNER
                };
                [CORNER, top, CORNER, CORNER]
            };
            // T3's "Copy prompt link" on a sent message.
            let message_link = ochre_wire::prompt_link::link_for(&body, None);
            let turn_id = item.turn_id.clone();
            let action_id = item.turn_id.clone();
            col()
                .key(item.id.to_string())
                .w_full()
                .items_end()
                .gap(2.0)
                .hover_group()
                .children(crate::message_actions::steer_marker(state, item, kit))
                .children(crate::annotation_card::cards(state, source, kit))
                .children(media.map(|m| if words { m.pb(2.0) } else { m }))
                .children(words.then(|| {
                    col()
                        .key(format!("bubble-{}", item.id))
                        .w_fit()
                        .max_w(700.0)
                        .shrink()
                        .min_w(0.0)
                        .padding(12.0)
                        .corners(corners)
                        .fill(kit.c.layer_02)
                        .gap(8.0)
                        .child(crate::message_actions::user_body(
                            state, item, &body, &refs, kit,
                        ))
                }))
                .child({
                    // T3's message actions: the time (its date in words on hover), then buttons.
                    row()
                        .key(format!("edit-from-{turn_id}"))
                        .h(28.0)
                        .px(4.0)
                        .center_y()
                        .gap(2.0)
                        .group_opacity(crate::layout::at_rest(), 1.0)
                        .child(crate::usage::message_time(item.created_at, kit).mr(6.0))
                        .children(state.can_rollback(&turn_id).then(|| {
                            icon_action(&icons::PENCIL, t!("Edit from here"), kit, move |state| {
                                state.request_rollback(action_id.clone())
                            })
                            .key("edit-from-here")
                        }))
                        .children((!copy_text.trim().is_empty()).then(|| {
                            crate::message_actions::copy_button(
                                state,
                                format!("copy-{}", item.id),
                                &icons::COPY,
                                t!("Copy message"),
                                copy_text.clone(),
                                kit,
                            )
                        }))
                        .children(message_link.clone().map(|link| {
                            crate::message_actions::copy_button(
                                state,
                                format!("copy-link-{}", item.id),
                                &icons::LINK,
                                t!("Copy prompt link"),
                                link,
                                kit,
                            )
                        }))
                })
        }
        ItemKind::SecretRequest { .. } => crate::secret_card::render(item, state, kit),
        ItemKind::AssistantText { .. } => render_reply(item, false, state, kit),
        ItemKind::ToolCall { .. } if is_subagent(item) => render_subagent(item, state, kit),
        ItemKind::ToolCall { .. } if sent_message_of(item).is_some() => {
            let source = sent_message_of(item).unwrap_or_default();
            let source = crate::message_actions::with_thread_titles(state, &source).into_owned();
            let marks = crate::find::markdown_highlights(state, &item.id, &source, kit);
            assistant_markdown(state, &item.id, &source, false, marks, None, kit)
        }
        ItemKind::Reasoning { .. } | ItemKind::ToolCall { .. } => render_work_entry(
            item,
            false,
            None,
            expanded.contains(&item.id.to_string()),
            state,
            kit,
        ),
        ItemKind::Compaction {
            before,
            after,
            running,
            failed,
            stopped,
        } => {
            use ochre_core::IdleCompaction;
            // T3 names an idle compaction by why it ran.
            let idle = state.thread.as_ref().and_then(|t| {
                t.turns
                    .iter()
                    .find(|x| x.id == item.turn_id)
                    .and_then(|x| x.idle_compaction)
            });
            let counts = match (before, after) {
                (Some(b), Some(a)) => Some((
                    crate::commands::compact_tokens(*b),
                    crate::commands::compact_tokens(*a),
                )),
                _ => None,
            };
            let with_counts = |title: String| match &counts {
                Some((before, after)) => t!(
                    "{title} {before} → {after} tokens",
                    title = title,
                    before = before,
                    after = after
                ),
                None => title,
            };
            let label = if *running {
                match idle {
                    Some(IdleCompaction::BeforeCacheExpires) => {
                        t!("Compacting before the cache expires\u{2026}")
                    }
                    Some(IdleCompaction::OnReturn) => t!("Compacting\u{2026}"),
                    None => t!("Compacting context"),
                }
            } else if let Some(why) = failed {
                if why.trim().is_empty() {
                    t!("Context compaction failed")
                } else {
                    t!(
                        "Context compaction failed \u{b7} {reason}",
                        reason = why.trim()
                    )
                }
            } else if *stopped {
                t!("Context compaction stopped")
            } else {
                with_counts(match idle {
                    Some(IdleCompaction::BeforeCacheExpires) => {
                        t!("Auto-compacted before cache expiry")
                    }
                    Some(IdleCompaction::OnReturn) => t!("Context compacted before sending"),
                    None => t!("Context compacted"),
                })
            };
            // T3 aligns the notice with the tool calls around it.
            let (icon, color) = if failed.is_some() {
                (&icons::ALERT, kit.c.danger.fg)
            } else {
                (&icons::MINIMIZE, kit.c.text_faint)
            };
            notice_line(
                item.id.to_string(),
                glyph(
                    icon,
                    16.0,
                    if failed.is_some() {
                        kit.c.danger.icon
                    } else {
                        kit.c.icon_muted
                    },
                ),
                label,
                color,
                kit,
            )
        }
        ItemKind::ProviderRetry {
            attempt,
            max_attempts,
            delay_ms,
            status,
            message,
        } => {
            use ochre_core::RetryStatus;
            let progress = match max_attempts {
                Some(max) => format!("{attempt}/{max}"),
                None => attempt.to_string(),
            };
            let label = match status {
                RetryStatus::Running => t!("Retrying provider ({progress})", progress = progress),
                RetryStatus::Recovered => {
                    t!(
                        "Provider recovered ({progress} retries)",
                        progress = progress
                    )
                }
                RetryStatus::Failed => {
                    t!(
                        "Provider error after {progress} retries",
                        progress = progress
                    )
                }
                RetryStatus::Stopped => {
                    t!("Provider retry stopped ({progress})", progress = progress)
                }
            };
            let wait = match (status, delay_ms) {
                (RetryStatus::Running, Some(ms)) if *ms > 0 && *ms < 1_000 => {
                    format!(" {}", t!("Retrying in {delay}ms.", delay = ms.to_string()))
                }
                (RetryStatus::Running, Some(ms)) if *ms >= 1_000 => format!(
                    " {}",
                    t!(
                        "Retrying in {delay}s.",
                        delay = format!("{:.1}", *ms as f64 / 1000.0)
                            .trim_end_matches(".0")
                            .to_owned()
                    )
                ),
                _ => String::new(),
            };
            let failed = *status == RetryStatus::Failed;
            notice_line(
                item.id.to_string(),
                glyph(
                    &icons::ALERT,
                    16.0,
                    if failed {
                        kit.c.danger.icon
                    } else {
                        kit.c.icon_muted
                    },
                ),
                format!("{label} \u{b7} {message}{wait}"),
                if failed {
                    kit.c.danger.fg
                } else {
                    kit.c.text_faint
                },
                kit,
            )
        }
        ItemKind::NewSession => {
            crate::commands::divider(item.id.to_string(), &icons::ERASER, t!("New session"), kit)
        }
        ItemKind::Handoff { handoff } => {
            // The turn it fed failed before the provider took it (T3's failed handoff item).
            let failed = handoff.delivery.is_none()
                && state.thread.as_ref().is_some_and(|t| {
                    t.turns.iter().any(|turn| {
                        turn.id == item.turn_id
                            && matches!(turn.status, ochre_core::TurnStatus::Failed { .. })
                    })
                });
            crate::provider_switch::handoff_row(
                state,
                item.id.to_string(),
                (handoff.strategy != ochre_core::handoff::HandoffStrategy::ManualContext)
                    .then_some(&handoff.from),
                &handoff.to,
                false,
                failed,
                kit,
            )
        }
        ItemKind::Notice { title, message } => col()
            .key(item.id.to_string())
            .w_full()
            .gap(4.0)
            .py(4.0)
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(glyph(&icons::ALERT, 12.0, kit.c.text_muted))
                    .child(
                        text(title)
                            .font(kit.ty.small_medium)
                            .color(kit.c.text_muted),
                    ),
            )
            .child(
                text(message)
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap_anywhere(),
            ),
        ItemKind::McpSignIn { server, status } => {
            crate::mcp_sign_in_ui::notice_row(item, server, status, kit)
        }
        // Ochre shows how a turn ended by its own row; the record is for handoffs.
        ItemKind::Interrupt { .. } => el().key(item.id.to_string()).h(0.0),
        ItemKind::ProposedPlan { markdown } => crate::plan_card::card(
            state,
            item.id.to_string(),
            markdown,
            state.expanded.contains(&format!("{}-expanded", item.id)),
            crate::find::markdown_highlights(
                state,
                &item.id,
                &crate::plan_card::body(markdown),
                kit,
            ),
            kit,
        ),
        ItemKind::Error { message } => col()
            .key(item.id.to_string())
            .w_full()
            .padding(12.0)
            .gap(4.0)
            .radius(kit.radius.lg)
            .fill(kit.c.danger.bg)
            .border(1.0, kit.c.danger.border)
            .child(
                text(t!("Error"))
                    .font(kit.ty.small_medium)
                    .color(kit.c.danger.fg),
            )
            .child(
                text(message)
                    .font(kit.ty.ui)
                    .color(kit.c.danger.fg)
                    .wrap_anywhere(),
            ),
    }
}

pub(crate) type Marks = Vec<(Vec<std::ops::Range<usize>>, rune_kit::Highlight)>;

/// The text of a message as the chat draws it. `scope` names it among the thread's messages.
pub(crate) fn message_markdown(
    state: &AppState,
    scope: &str,
    source: &str,
    streaming: bool,
    marks: Marks,
    kit: &Kit,
) -> El {
    crate::chat_media::markdown(source, marks, scope, state, kit)
        .streaming(streaming)
        .selectable(true)
        .wrap_anywhere(true)
        .build(kit)
}

/// What an agent's reply shows for its text.
fn reply_source(item: &Item, state: &AppState) -> String {
    let ItemKind::AssistantText { text } = &item.kind else {
        return String::new();
    };
    // T3 says so when a finished reply has no text.
    if text.trim().is_empty() {
        return t!("(empty response)");
    }
    // Only an agent's reply holds a Codex question block; plans stay as written.
    let shown = crate::md::blank_question_fences(text);
    crate::message_actions::with_thread_titles(state, &shown).into_owned()
}

fn render_reply(item: &Item, meta: bool, state: &AppState, kit: &Kit) -> El {
    let source = reply_source(item, state);
    let mut marks = crate::find::markdown_highlights(state, &item.id, &source, kit);
    marks.extend(crate::read_aloud_ui::highlights(
        state,
        &item.id.to_string(),
        &source,
        kit,
    ));
    let meta = meta.then(|| reply_meta(item, false, state, kit));
    assistant_markdown(state, &item.id, &source, false, marks, meta, kit)
}

/// T3's assistant meta row: copy, fork, reply and the time; on hover, unless it `stays`.
fn reply_meta(item: &Item, stays: bool, state: &AppState, kit: &Kit) -> El {
    let source = reply_source(item, state);
    crate::message_actions::assistant_meta(
        crate::message_actions::assistant_buttons(state, &item.id, &source, kit),
        crate::usage::message_time(item.created_at, kit),
        stays,
    )
}

fn assistant_markdown(
    state: &AppState,
    item_id: &ItemId,
    source: &str,
    streaming: bool,
    marks: Marks,
    meta: Option<El>,
    kit: &Kit,
) -> El {
    let message_id = item_id.to_string();
    col()
        .key(item_id.to_string())
        .w_full()
        .px(4.0)
        .py(2.0)
        .hover_group()
        // T3's `AssistantSelectionToolbar`: a finished selection offers "Cite".
        .on_selection_change(move |state: &mut AppState, change, _tx: &mut Tx| {
            state.assistant_selection(&message_id, change)
        })
        .child(message_markdown(
            state,
            &item_id.to_string(),
            source,
            streaming,
            marks,
            kit,
        ))
        .children(meta)
}

/// Splits a turn's narration from its tool work: runs of tool calls and reasoning become one
/// group each; subagents and replies stay rows of their own.
fn group_rows(entries: impl Iterator<Item = TimelineEntry>, open: bool) -> Vec<TimelineRow> {
    let mut rows = Vec::new();
    let mut run: Vec<Item> = Vec::new();
    let flush = |run: &mut Vec<Item>, rows: &mut Vec<TimelineRow>| {
        if !run.is_empty() {
            rows.push(TimelineRow::Group {
                items: std::mem::take(run),
                live: false,
                time: None,
            });
        }
    };
    for entry in entries {
        match entry {
            TimelineEntry::Item(item)
                if crate::work_log::kind(&item).is_some()
                    && !is_subagent(&item)
                    && sent_message_of(&item).is_none() =>
            {
                run.push(item)
            }
            TimelineEntry::Item(item) => {
                flush(&mut run, &mut rows);
                rows.push(TimelineRow::Item(item));
            }
            TimelineEntry::Streaming { item_id, text } => {
                flush(&mut run, &mut rows);
                rows.push(TimelineRow::Streaming { item_id, text });
            }
            TimelineEntry::Html {
                item_id,
                reference,
                app,
            } => {
                flush(&mut run, &mut rows);
                rows.push(TimelineRow::HtmlRender {
                    item_id,
                    reference,
                    app,
                });
            }
        }
    }
    flush(&mut run, &mut rows);
    if open && let Some(TimelineRow::Group { live, .. }) = rows.last_mut() {
        *live = true;
    }
    rows
}

fn render_fold(key: &str, label: &str, expanded: bool, turn: &TurnId, kit: &Kit) -> El {
    let (toggle, turn) = (key.to_owned(), turn.clone());
    row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .expanded(expanded)
        .w_full()
        .pt(4.0)
        .pb(8.0)
        .border_sides(
            [0.0, 0.0, 1.0, 0.0],
            kit.c.border_base.alpha(0.6 * kit.c.border_base.a),
        )
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            state.toggle_fold(toggle.clone(), &turn, tx)
        })
        .child(
            row()
                .h(26.0)
                .px(4.0)
                .gap(6.0)
                .center_y()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .child(
                    text(label.to_owned())
                        .font(kit.ty.ui)
                        .color(kit.c.text_muted),
                )
                .child(glyph(
                    if expanded {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    14.0,
                    kit.c.icon_faint,
                )),
        )
}

/// A tool group: one call shows as its own row; several share T3's summary header and open
/// into one row each.
fn render_group(items: &[Item], live: bool, time: Option<&str>, state: &AppState, kit: &Kit) -> El {
    let expanded = &state.expanded;
    let pictures = crate::viewed_images::row(items, state, kit);
    if let [only] = items {
        let open = expanded.contains(&only.id.to_string());
        return render_work_entry(only, live, time, open, state, kit).children(pictures);
    }
    let key = format!("group-{}", items[0].id);
    if !live
        && items
            .iter()
            .all(|i| matches!(i.kind, ItemKind::Reasoning { .. }))
    {
        let shown = crate::thoughts::run(items);
        if shown.iter().all(|i| crate::thoughts::source(i).is_none()) {
            return crate::thoughts::untold(key, crate::work_log::summary(items), kit);
        }
        return col()
            .key(key)
            .w_full()
            .gap(1.0)
            .children(shown.into_iter().map(|item| {
                let open = expanded.contains(&item.id.to_string());
                crate::thoughts::render(item, open, state, kit)
            }));
    }
    let is_open = expanded.contains(&key);
    let (toggle, turn) = (key.clone(), items[0].turn_id.clone());
    let named = crate::work_log::live_item(items).filter(|_| live);
    let thinks = named.is_some_and(between_calls);
    let label = match named {
        Some(_) if thinks => t!("Thinking"),
        Some(item) => crate::work_log::live_label(item),
        None => crate::work_log::summary(items),
    };
    let failed = !thinks && items.iter().any(crate::work_log::failed);
    let icon = if thinks {
        &icons::BRAIN
    } else {
        crate::work_log::group_icon(items)
    };
    let mut group = col()
        .key(key)
        .w_full()
        .gap(1.0)
        .children(
            (live && !is_open)
                .then(|| crate::work_log::thought(items))
                .flatten()
                .and_then(|t| thought_preview(t, toggle.clone(), &turn, kit)),
        )
        .child(
            work_line(
                glyph(icon, 16.0, kit.c.icon_muted),
                label,
                time,
                failed,
                kit,
            )
            .role("button")
            .focusable(true)
            .expanded(is_open)
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.toggle_row(toggle.clone(), &turn, tx)
            })
            .child(glyph(
                if is_open {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                12.0,
                kit.c.icon_faint,
            )),
        );
    if is_open {
        // Under their summary, and a step in from it (T3's `ps-4`).
        group = group.child(
            col()
                .w_full()
                .pl(16.0)
                .gap(1.0)
                .children(items.iter().map(|item| {
                    let open = expanded.contains(&item.id.to_string());
                    render_work_entry(item, false, None, open, state, kit)
                })),
        );
    }
    group.children(pictures)
}

/// T3's live thought above the running line: a brain and up to four lines of what the agent is
/// thinking about.
fn thought_preview(thought: &str, toggle: String, turn: &TurnId, kit: &Kit) -> Option<El> {
    let turn = turn.clone();
    let line = crate::work_log::thought_line(thought);
    (!line.is_empty()).then(|| {
        row()
            .key(format!("thought-{toggle}"))
            .w_full()
            .min_h(24.0)
            .px(2.0)
            .py(2.0)
            .gap(6.0)
            .radius(kit.radius.md)
            .hover(kit.c.hover)
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.toggle_row(toggle.clone(), &turn, tx)
            })
            .child(el().size(24.0, 20.0).center().child(glyph(
                &icons::BRAIN,
                16.0,
                kit.c.icon_muted,
            )))
            .child(
                text(line)
                    .font(kit.ty.ui)
                    .color(kit.c.text_faint)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .wrap_anywhere()
                    .max_lines(4),
            )
    })
}

/// A work-log line that is a notice, not a tool call: the lead icon and `label` in `color`,
/// wrapping instead of cutting off.
fn notice_line(key: String, lead: El, label: String, color: rune::Color, kit: &Kit) -> El {
    row()
        .key(key)
        .w_full()
        .min_h(24.0)
        .px(2.0)
        .py(2.0)
        .gap(6.0)
        .child(el().size(24.0, 20.0).center().child(lead))
        .child(
            text(label)
                .font(kit.ty.ui)
                .color(color)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .wrap_anywhere(),
        )
}

/// T3's work-log line: a muted icon and a secondary-label text, 24px tall.
fn work_line(lead: El, label: String, time: Option<&str>, failed: bool, kit: &Kit) -> El {
    row()
        .w_full()
        .min_h(24.0)
        .px(2.0)
        .gap(6.0)
        .center_y()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .child(el().size(24.0, 24.0).center().child(lead))
        .child({
            let label = text(label)
                .font(kit.ty.ui)
                .color(kit.c.text_faint)
                .min_w(0.0)
                .truncate();
            // `grow` also makes the width start from nothing, so a label with a time beside it
            // must not call it.
            if time.is_some() {
                label
            } else {
                label.grow(1.0)
            }
        })
        .children(beside(time, kit))
        .children(time.map(|_| el().grow(1.0)))
        .children(failed.then(|| glyph(&icons::CLOSE, 12.0, kit.c.danger.icon)))
}

/// The Markdown a finished `send_to_user` call showed the user.
pub(crate) fn sent_message_of(item: &Item) -> Option<String> {
    match &item.kind {
        ItemKind::ToolCall {
            name,
            output: Some(output),
            is_error: false,
            ..
        } => ochre_wire::tools::sent_message(name, output),
        _ => None,
    }
}

/// The newest call of a running turn is over, and nothing came after it yet: its line says
/// "Thinking" until something does, so no row comes and goes in between.
fn between_calls(item: &Item) -> bool {
    crate::work_log::finished(item)
}

/// One call or thought: its line, and its input and output when opened.
fn render_work_entry(
    item: &Item,
    live: bool,
    time: Option<&str>,
    expanded: bool,
    state: &AppState,
    kit: &Kit,
) -> El {
    let key = item.id.to_string();
    let (toggle, turn) = (key.clone(), item.turn_id.clone());
    let Some(kind) = crate::work_log::kind(item) else {
        return el();
    };
    if !live && kind == crate::work_log::Kind::Reasoning {
        return crate::thoughts::render(item, expanded, state, kit);
    }
    let thinks = live && between_calls(item);
    let label = if thinks {
        t!("Thinking")
    } else if live {
        crate::work_log::live_label(item)
    } else {
        crate::work_log::label(item)
    };
    let pictures = expanded
        .then(|| crate::viewed_images::opened(item, state, kit))
        .flatten();
    let detail = match &item.kind {
        ItemKind::ToolCall {
            name,
            input,
            output,
            is_error,
            ..
        } => {
            let command = input.get("command").and_then(serde_json::Value::as_str);
            // The picture says what a read of it was given.
            let read = pictures.is_some() && crate::viewed_images::path(item).is_some();
            let mut detail = match command {
                _ if read => String::new(),
                Some(c) => crate::command_label::with_visible_control_characters(c.trim()),
                // The line has the readable name; here is the one the agent called.
                None if name.starts_with("mcp__") => format!("{name}\n{}", pretty_json(input)),
                None => pretty_json(input),
            };
            let output = output
                .as_deref()
                .map(|output| ochre_wire::media::split_tool_images(output).0);
            match output {
                Some(output) if !output.trim().is_empty() => {
                    detail.push_str("\n\n");
                    if *is_error {
                        detail.push_str(&t!("Error"));
                        detail.push('\n');
                    }
                    detail.push_str(output);
                }
                Some(_) if pictures.is_some() => {}
                Some(_) => {
                    detail.push_str("\n\n");
                    detail.push_str(&jsx!("No output."));
                }
                None => {
                    if let Some(live) = state.live_output.get(&item.id)
                        && !live.text.trim().is_empty()
                    {
                        detail.push_str("\n\n");
                        detail.push_str(&live.text);
                    }
                }
            }
            detail
        }
        _ => String::new(),
    };
    let thinking = kind == crate::work_log::Kind::Reasoning;
    let running = matches!(&item.kind, ItemKind::ToolCall { output: None, .. });
    let body_key = key.clone();
    let lead = crate::work_log::page_url(item)
        .filter(|_| !thinks)
        .and_then(|url| state.favicon_for(&url, 16.0))
        .unwrap_or_else(|| {
            glyph(
                if thinks {
                    &icons::BRAIN
                } else if crate::tool_sentences::pull_request_icon(item) {
                    &icons::GIT_PR
                } else {
                    kind.icon()
                },
                16.0,
                kit.c.icon_muted,
            )
        });
    col()
        .key(key)
        .w_full()
        .children(
            (live && !expanded)
                .then(|| crate::work_log::thought(std::slice::from_ref(item)))
                .flatten()
                .and_then(|t| thought_preview(t, toggle.clone(), &turn, kit)),
        )
        .child(
            work_line(
                lead,
                label,
                time,
                !thinks && crate::work_log::failed(item),
                kit,
            )
            .role("button")
            .focusable(true)
            .expanded(expanded)
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.toggle_row(toggle.clone(), &turn, tx)
            })
            .children(created_thread(item).map(|thread| {
                // T3's "Open chat" on a row whose tool made a thread.
                let label = state
                    .summary_of(&thread)
                    .map(|s| s.thread.title.clone())
                    .filter(|title| !title.trim().is_empty())
                    .map_or_else(
                        || t!("Open created thread"),
                        |title| t!("Open {title}", title = title.as_str()),
                    );
                text(jsx!("Open chat"))
                    .key(format!("open-created-{}", item.id))
                    .role("button")
                    .label(label)
                    .focusable(true)
                    .font(kit.ty.ui)
                    .color(kit.c.text_accent)
                    .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                        state.select_thread(thread.clone(), tx)
                    })
            })),
        )
        .children((expanded && thinking).then(|| {
            let source = crate::thoughts::source(item).unwrap_or_default();
            row()
                .w_full()
                .pl(32.0)
                .child(crate::thoughts::body(&body_key, source, state, kit))
        }))
        .children((expanded && !thinking).then(|| {
            col()
                .w_full()
                .pl(32.0)
                .pt(2.0)
                .pb(6.0)
                .gap(6.0)
                .children(pictures)
                .children(
                    (!detail.trim().is_empty())
                        .then(|| output_box(&body_key, &detail, output_box::TOOL, running, kit)),
                )
                .children(crate::tool_diff::open_button(item, kit))
        }))
}

fn is_subagent(item: &Item) -> bool {
    matches!(
        &item.kind,
        ItemKind::ToolCall { name, .. }
            if matches!(name.as_str(), "Agent" | "agent" | "delegate_task" | "spawn_agent" | "Task")
                || name.ends_with("__delegate_task")
    )
}

/// T3's `TimelineSystemDivider` for the thread a subagent or side chat belongs to: "Subagent
/// of" or "Context from", the parent's title, and a way back to it. A side chat embedded in its
/// parent's panel has no way back, the parent being the view around it.
fn render_parent_link(parent: &ThreadId, side: bool, state: &AppState, kit: &Kit) -> El {
    let title = state
        .summary_of(parent)
        .map(|s| s.thread.title.clone())
        .unwrap_or_else(|| t!("Parent thread"));
    let open = parent.clone();
    let openable = state.selected.as_ref() != Some(parent);
    let label = if side {
        t!(
            "Context from",
            context = "divider label; the parent thread title follows as a link"
        )
    } else {
        t!(
            "Subagent of",
            context = "divider label; the parent thread title follows as a link"
        )
    };
    let icon = if side {
        &icons::MESSAGES_SQUARE
    } else {
        &icons::SUBAGENT
    };
    let content = row()
        .gap(6.0)
        .center_y()
        .child(glyph(icon, 12.0, kit.c.text_muted))
        .child(
            text(label)
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted),
        )
        .child(
            text(format!("\u{b7}\u{a0}{title}"))
                .font(kit.ty.small)
                .color(kit.c.text_muted.alpha(0.7))
                .truncate()
                .shrink()
                .min_w(0.0)
                .max_w(320.0),
        );
    let middle = if openable {
        row()
            .key("open-parent-thread")
            .role("button")
            .label(t!("Open parent thread"))
            .help(t!("Open parent thread"))
            .focusable(true)
            .min_w(0.0)
            .shrink()
            .px(10.0)
            .py(4.0)
            .center_y()
            .radius(999.0)
            .border(1.0, kit.c.border_base)
            .fill(kit.c.bg_base)
            .hover(kit.c.layer_02)
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.select_thread(open.clone(), tx)
            })
            .child(content)
    } else {
        row().min_w(0.0).shrink().px(10.0).py(4.0).child(content)
    };
    row()
        .w_full()
        .gap(8.0)
        .py(4.0)
        .center_y()
        .child(el().h(1.0).grow(1.0).fill(kit.c.border_base))
        .child(middle)
        .child(el().h(1.0).grow(1.0).fill(kit.c.border_base))
}

/// The thread Claude's own subagent of this `Agent` call works in.
fn provider_child(item: &Item, state: &AppState) -> Option<ThreadId> {
    let ItemKind::ToolCall { call_id, .. } = &item.kind else {
        return None;
    };
    state
        .threads
        .iter()
        .chain(&state.archived)
        .map(|s| &s.thread)
        .find(|t| {
            t.provider_subagent
                .as_ref()
                .is_some_and(|p| p.parent_thread_id == item.thread_id && &p.tool_use_id == call_id)
        })
        .map(|t| t.id.clone())
}

/// T3's `ProviderSubagentBar`, in place of the composer: a provider's own subagent runs on its
/// own and takes no messages.
fn provider_subagent_bar(state: &AppState, kit: &Kit) -> Option<El> {
    provider_subagent_bar_of(state, kit, &state.thread.as_ref()?.summary.thread)
}

/// The bar for `thread` when it is a provider's own subagent (in the main view or a panel tab).
pub(crate) fn provider_subagent_bar_of(
    state: &AppState,
    kit: &Kit,
    thread: &ochre_core::Thread,
) -> Option<El> {
    let parent = thread.provider_subagent.as_ref()?.parent_thread_id.clone();
    let (icon, tint) = crate::model_picker::provider_icon(thread.provider);
    // Named as the model picker names it; no model is the provider's default one.
    let catalog = state.client.models_for(thread.provider, None);
    let model = match &thread.model {
        Some(slug) => catalog
            .iter()
            .find(|m| &m.slug == slug)
            .map_or_else(|| slug.clone(), |m| m.name.clone()),
        None => catalog
            .iter()
            .find(|m| m.default)
            .map_or_else(|| thread.provider.label().to_owned(), |m| m.name.clone()),
    };
    let model = crate::model_picker::short_name(&model).to_owned();
    let effort = thread.model_options.get("effort").cloned();
    // T3's status: "Working 12s" while live, "Completed in 3s", else the bare outcome.
    let now = now_millis();
    let status = state
        .summary_of(&thread.id)
        .and_then(|summary| {
            let timing = summary.timing?;
            let elapsed = |end: Millis| {
                format_duration(end.saturating_sub(timing.start).max(1_000) / 1_000 * 1_000)
            };
            Some(match summary.child_status? {
                ChildStatus::Queued | ChildStatus::Waiting | ChildStatus::Running => {
                    t!(
                        "{label} {elapsed}",
                        label = t!("Working"),
                        elapsed = elapsed(now)
                    )
                }
                ChildStatus::Completed => {
                    t!(
                        "{label} in {elapsed}",
                        label = t!("Completed"),
                        elapsed = elapsed(timing.end.unwrap_or(now))
                    )
                }
                ChildStatus::Stopped => t!("Interrupted"),
                ChildStatus::Failed => t!("Failed"),
            })
        })
        .unwrap_or_else(|| t!("Starting"));
    Some(
        row()
            .key("provider-subagent-bar")
            .w_full()
            .max_w(chat_width(state))
            .h(44.0)
            .px(14.0)
            .gap(8.0)
            .center_y()
            .radius(kit.radius.lg)
            .border(1.0, kit.c.border_base)
            .fill(kit.c.layer_01.alpha(0.7))
            .role("status")
            .label(t!(
                "{model} subagent: {status}",
                model = model.as_str(),
                status = status.as_str()
            ))
            .child(rune::icon(icon, 15.0).color(tint))
            .child(
                text(model)
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base)
                    .shrink()
                    .truncate(),
            )
            .children(effort.map(|e| text(e).font(kit.ty.ui).color(kit.c.text_muted)))
            .child(text(status).font(kit.ty.small).color(kit.c.text_muted))
            .child(el().grow(1.0))
            .child(
                text(jsx!("Runs on its own"))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            )
            .child(
                Button::new(jsx!("Open parent"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                        state.select_thread(parent.clone(), tx)
                    })
                    .build(kit)
                    .key("subagent-open-parent"),
            ),
    )
}

/// The child thread a `delegate_task` call started, from its result.
/// The thread a tool call made (`thread_launch`), from its result.
fn created_thread(item: &Item) -> Option<ThreadId> {
    let ItemKind::ToolCall { name, output, .. } = &item.kind else {
        return None;
    };
    if !(name == "thread_launch" || name.ends_with("__thread_launch")) {
        return None;
    }
    let output = output.as_deref()?;
    let start = output.find('{')?;
    let value: serde_json::Value = serde_json::Deserializer::from_str(&output[start..])
        .into_iter::<serde_json::Value>()
        .next()?
        .ok()?;
    let id = ThreadId::from(value["thread_id"].as_str()?);
    Some(id)
}

pub(crate) fn delegated_child(item: &Item) -> Option<ThreadId> {
    let ItemKind::ToolCall { name, output, .. } = &item.kind else {
        return None;
    };
    if !(name == "delegate_task" || name.ends_with("__delegate_task")) {
        return None;
    }
    let output = output.as_deref()?;
    // A tool result may wrap the JSON in content blocks; read the first object that names one.
    let start = output.find('{')?;
    let value: serde_json::Value = serde_json::Deserializer::from_str(&output[start..])
        .into_iter::<serde_json::Value>()
        .next()?
        .ok()?;
    value["task_id"].as_str().map(ThreadId::from)
}

/// A [`subagent_status`] key in the active language.
fn subagent_status_label(status: &str) -> String {
    match status {
        "Queued" => t!("Queued", context = "subagent status"),
        "Waiting" => t!("Waiting"),
        "Running" => t!("Running"),
        "Completed" => t!("Completed"),
        "Failed" => t!("Failed"),
        _ => t!("Stopped"),
    }
}

/// T3's subagent row labels, and whether the child still works.
fn subagent_status(state: &AppState, child: &ThreadId) -> (&'static str, bool) {
    use ochre_wire::ChildStatus as C;
    match state.summary_of(child).and_then(|s| s.child_status) {
        Some(C::Waiting) => ("Waiting", true),
        Some(C::Running) => ("Running", true),
        Some(C::Completed) => ("Completed", false),
        Some(C::Failed) => ("Failed", false),
        Some(C::Stopped) => ("Stopped", false),
        Some(C::Queued) | None => ("Queued", true),
    }
}

/// T3's `formatSubagentDisplayTitle`: without "Subagent:", and a Codex agent path by its name.
pub(crate) fn subagent_title(title: &str) -> String {
    let title = title.strip_prefix("Subagent:").unwrap_or(title).trim();
    let Some(path) = title.strip_prefix("/root/") else {
        return title.to_owned();
    };
    let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let words: Vec<String> = name
        .split(|c: char| c == '_' || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            let first = chars.next().into_iter().flat_map(char::to_uppercase);
            first.chain(chars).collect()
        })
        .collect();
    if words.is_empty() {
        title.to_owned()
    } else {
        words.join(" ")
    }
}

fn render_delegated(item: &Item, child: &ThreadId, state: &AppState, kit: &Kit) -> El {
    let (title, detail) = state
        .summary_of(child)
        .map(|s| (s.thread.title.clone(), s.last_reply.clone()))
        .unwrap_or_else(|| (t!("Subagent"), None));
    let title = subagent_title(&title);
    let (status, live) = subagent_status(state, child);
    let detail = detail
        .map(|d| {
            d.replace(['`', '*'], "")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|d| !d.is_empty());
    // T3's `SubagentElapsed` at the row's end: ticks while the child works.
    let elapsed = crate::relationships_ui::child_timing(state, child)
        .map(|t| crate::relationships_ui::format_elapsed(t.elapsed(now_millis()), false));
    let open = child.clone();
    let dot = if live {
        kit.c.info.icon
    } else if status == "Completed" {
        kit.c.success.icon
    } else if status == "Failed" {
        kit.c.danger.icon
    } else {
        kit.c.icon_faint
    };
    row()
        .key(item.id.to_string())
        .role("button")
        .label(t!("Open {title}", title = title.as_str()))
        .help(subagent_status_label(status))
        .focusable(true)
        .w_full()
        .px(4.0)
        .py(5.0)
        .gap(10.0)
        .center_y()
        .radius(kit.radius.sm)
        .hover(kit.c.text_base.alpha(0.04))
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            // T3 opens a subagent beside its parent or in its place, as the click asks.
            let intent = crate::side_chat_ui::intent_of(tx.mods().cmd, false);
            state.open_side_chat(open.clone(), intent, tx)
        })
        .child(
            row()
                .gap(2.0)
                .center_y()
                .child(glyph(&icons::SUBAGENT, 18.0, kit.c.icon_muted))
                .child(el().w(6.0).h(6.0).radius(3.0).fill(dot)),
        )
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(
                    text(title)
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base)
                        .truncate(),
                )
                .child(
                    text(detail.clone().unwrap_or_else(|| status.to_owned()))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .truncate(),
                ),
        )
        .children(detail.is_some().then(|| {
            text(subagent_status_label(status))
                .font(kit.ty.small)
                .color(kit.c.text_faint)
        }))
        .children(elapsed.map(|elapsed| {
            text(elapsed)
                .font(kit.ty.small)
                .color(kit.c.text_faint)
                .key(format!("subagent-elapsed-{}", item.id))
        }))
        .child(text("\u{203a}").font(kit.ty.small).color(kit.c.text_faint))
}

/// A subagent row: Claude's own, or a delegated task, which opens its child thread with the
/// child's live status (T3's `SubagentTimelineLink`).
fn render_subagent(item: &Item, state: &AppState, kit: &Kit) -> El {
    if let Some(child) = delegated_child(item).or_else(|| provider_child(item, state)) {
        return render_delegated(item, &child, state, kit);
    }
    let ItemKind::ToolCall {
        name,
        input,
        output,
        ..
    } = &item.kind
    else {
        return el();
    };
    let title = input
        .get("description")
        .or_else(|| input.get("name"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or(name);
    let summary = output
        .as_deref()
        .and_then(|output| output.lines().find(|line| !line.trim().is_empty()))
        .or_else(|| {
            input
                .get("prompt")
                .and_then(serde_json::Value::as_str)
                .and_then(|prompt| prompt.lines().next())
        })
        .map_or_else(|| t!("Subagent"), str::to_owned);
    // Only a working call has a known elapsed time: its end is not recorded.
    let status = if output.is_some() {
        t!("Finished", context = "subagent task outcome")
    } else {
        let elapsed = crate::relationships_ui::format_elapsed(
            now_millis().saturating_sub(item.created_at),
            false,
        );
        format!("{} {elapsed}", t!("Working"))
    };
    row()
        .key(item.id.to_string())
        .w_full()
        .px(4.0)
        .py(5.0)
        .gap(10.0)
        .center_y()
        .child(glyph(&icons::SUBAGENT, 18.0, kit.c.icon_muted))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(
                    text(title)
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base)
                        .truncate(),
                )
                .child(
                    text(summary)
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .truncate(),
                ),
        )
        .child(
            text(format!("{status} ›"))
                .font(kit.ty.small)
                .color(kit.c.text_faint),
        )
}

/// A question's header when it names a topic: providers with none send "Question" or
/// "Question 2", which is not one.
fn question_topic(header: &str) -> Option<&str> {
    let topic = header.trim();
    let generic = topic
        .to_lowercase()
        .strip_prefix("question")
        .is_some_and(|rest| {
            let rest = rest.trim();
            rest.is_empty() || rest.chars().all(|c| c.is_ascii_digit())
        });
    (!topic.is_empty() && !generic).then_some(topic)
}

/// The agent's questions, one step at a time (T3's `ComposerPendingUserInputPanel`): the
/// header with "2/3", the question and its options (radio or checkbox, digit keys 1-9). The
/// answer of one's own and the buttons are in the message box ([`answer_box`]).
pub(crate) fn render_questions(
    request: &Request,
    questions: &[ochre_core::Question],
    state: &AppState,
    kit: &Kit,
) -> El {
    let count = questions.len();
    let step = state.question_step(request);
    let Some(q) = questions.get(step) else {
        return el();
    };
    let folded = state.question_folded.contains(&request.id);
    let last = step + 1 == count;
    let fold_id = request.id.clone();
    let deny_id = request.id.clone();
    let mut header = row()
        .key(format!("question-header-{}", request.id))
        .role("button")
        .label(if folded {
            t!("Show the question and its options")
        } else {
            t!("Hide the question and its options")
        })
        .help(if folded {
            t!("Show the question and its options")
        } else {
            t!("Hide the question and its options")
        })
        .focusable(true)
        .w_full()
        .gap(8.0)
        .center_y()
        .on_press(move |state: &mut AppState| {
            if !state.question_folded.remove(&fold_id) {
                state.question_folded.insert(fold_id.clone());
            }
        })
        .child(glyph(&icons::MESSAGE, 15.0, kit.c.info.icon))
        .child(
            text(t!(
                "Question",
                context = "heading of a question the agent asks"
            ))
            .font(kit.ty.ui_medium)
            .color(kit.c.text_base),
        );
    // T3 names what this is and who asks; folded, the heading carries the question instead.
    let line = if folded {
        q.question.clone()
    } else if let Some(topic) = question_topic(&q.header) {
        topic.to_owned()
    } else {
        match state.view().map(|t| t.summary.thread.provider) {
            Some(kind) if kind != ochre_core::ProviderKind::Acp => t!(
                "{provider} needs an answer",
                provider = crate::provider_instance_ui::display_name(state, kind).as_str()
            ),
            _ => t!("The agent needs an answer"),
        }
    };
    header = header.child(
        text(line)
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .truncate()
            .grow(1.0)
            .shrink()
            .min_w(0.0),
    );
    if count > 1 {
        header = header.child(
            text(format!("{}/{count}", step + 1))
                .font(kit.ty.small)
                .color(kit.c.text_faint),
        );
    }
    header = header
        .child(glyph(
            if folded {
                &icons::CHEVRON_UP
            } else {
                &icons::CHEVRON_DOWN
            },
            14.0,
            kit.c.icon_faint,
        ))
        .child(
            el().key(format!("question-dismiss-{}", request.id))
                .role("button")
                .label(t!("Dismiss question without answering"))
                .help(t!("Dismiss question without answering"))
                .focusable(true)
                .size(tap(24.0), tap(24.0))
                .center()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| {
                    state.respond(
                        deny_id.clone(),
                        RequestDecision::Deny {
                            message: Some("The user skipped the question.".into()),
                        },
                    )
                })
                .child(glyph(&icons::CLOSE, 13.0, kit.c.icon_faint)),
        );
    let mut card = col()
        .key(format!("questions-{}", request.id))
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .radius(12.0)
        .fill(kit.c.layer_01)
        .border(1.0, kit.c.border_base)
        .child(header);
    if folded {
        return card;
    }
    card = card.child(
        text(q.question.clone())
            .font(kit.ty.ui)
            .color(kit.c.text_base)
            .wrap_anywhere(),
    );
    let key = AppState::answer_key(&request.id, &q.question);
    let typed = q.min_selections.is_none()
        && state
            .question_answers
            .get(&key)
            .is_some_and(|t| !t.text.trim().is_empty());
    let picks = state.question_picks.get(&key);
    for (index, option) in q.options.iter().enumerate() {
        // Typed text overrides the options, so none reads as chosen while it is there.
        let selected = !typed && picks.is_some_and(|p| p.contains(&option.label));
        let (id, question, label, multi) = (
            request.id.clone(),
            q.question.clone(),
            option.label.clone(),
            q.multi_select,
        );
        let mark = if q.multi_select {
            el().size(14.0, 14.0)
                .radius(3.0)
                .border(1.5, kit.c.text_muted)
                .fill(if selected {
                    kit.c.text_base
                } else {
                    Color::TRANSPARENT
                })
                .center()
                .children(selected.then(|| glyph(&icons::CHECK, 11.0, kit.c.bg_base)))
        } else {
            el().size(14.0, 14.0)
                .radius(7.0)
                .border(1.5, kit.c.text_muted)
                .center()
                .children(selected.then(|| el().size(6.0, 6.0).radius(3.0).fill(kit.c.text_base)))
        };
        let mut words = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(
            text(option.label.clone())
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .wrap_anywhere(),
        );
        if !option.description.is_empty() && option.description != option.label {
            words = words.child(
                text(option.description.clone())
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap_anywhere(),
            );
        }
        let mut line = row()
            .key(format!("question-option-{index}"))
            .role(if q.multi_select { "checkbox" } else { "radio" })
            .label(option.label.clone())
            .focusable(true)
            .w_full()
            .px(8.0)
            .py(6.0)
            .gap(10.0)
            .center_y()
            .radius(kit.radius.md)
            .hover(kit.c.hover)
            .on_press(move |state: &mut AppState| {
                state.choose_option(&id, &question, &label, multi, last)
            })
            .child(mark)
            .child(words);
        if index < 9 && !state.touch() {
            line = line.child(
                el().px(5.0)
                    .py(1.0)
                    .radius(4.0)
                    .border(1.0, kit.c.border_muted)
                    .child(
                        text((index + 1).to_string())
                            .font(kit.ty.small)
                            .color(kit.c.text_faint),
                    ),
            );
        }
        card = card.child(line);
    }
    card
}

/// The message box while a question waits: as in T3 it takes the answer, and the draft is back
/// once the question is answered.
fn answer_box(request: &Request, state: &AppState, kit: &Kit, pane: &Pane) -> El {
    let RequestKind::Questions { questions } = &request.kind else {
        return el();
    };
    let step = state.question_step(request);
    let Some(q) = questions.get(step) else {
        return el();
    };
    let last = step + 1 == questions.len();
    let texts: Vec<String> = questions.iter().map(|q| q.question.clone()).collect();
    let key = AppState::answer_key(&request.id, &q.question);
    let blank = rune::TextEdit::default();
    let edit = state.question_answers.get(&key).unwrap_or(&blank);
    // Text does not stand in where a form needs a number of its options.
    let choice_only = q.min_selections.is_some();
    let (edit_key, strip_key) = (key.clone(), key.clone());
    let (paste_pane, key_pane, attach_pane) = (pane.clone(), pane.clone(), pane.clone());
    let focus_pane = pane.clone();
    let input = TextArea::new(edit)
        .label(t!("Answer"))
        .placeholder(if choice_only {
            t!("Choose an option above")
        } else if q.options.is_empty() {
            t!("Type your answer")
        } else {
            t!("Type your own answer, or leave this blank to use the selected option")
        })
        .plain()
        .width(None)
        .auto_grow(2, 8)
        .scroll_bar(true)
        .disabled(choice_only)
        .on_edit(move |state: &mut AppState| {
            state.question_answers.entry(edit_key.clone()).or_default()
        })
        .on_focus_change(move |state: &mut AppState, focused, _| {
            if focused && focus_pane.is_none() {
                state.note_focus(crate::thread_focus::Owner::Composer);
            }
        })
        .on_input_paste(move |state: &mut AppState, content, tx: &mut Tx| {
            state.as_pane(&paste_pane, |state| {
                state.paste_keys(content, true, tx) || state.composer_paste(content)
            })
        })
        .on_key(move |state: &mut AppState, event, _| {
            if !matches!(event.key, Key::Enter) || event.mods.shift {
                return false;
            }
            state.as_pane(&key_pane, |state| {
                let modified = event.mods.ctrl || event.mods.cmd;
                if !modified && state.answer_needs_modifier() {
                    return false;
                }
                state.advance_answer();
                true
            })
        })
        .build(&crate::theme::prompt_kit(
            kit,
            &state.settings.appearance.typography,
        ))
        .key(state.ckey("composer"));
    let files = state.question_pending(&key);
    let strip = crate::attachments::strip_of(state, kit, files, "answer-", move |file| {
        let key = strip_key.clone();
        Box::new(move |state: &mut AppState| {
            if let Some(list) = state.question_files.get_mut(&key) {
                list.retain(|x| x.file != file);
            }
        })
    });
    let answered = state.answered(&request.id, &q.question);
    let complete = texts.iter().all(|t| state.answered(&request.id, t));
    let mut buttons = row().w_full().h(32.0).gap(8.0).center_y();
    if !choice_only {
        buttons = buttons.child(
            icon_action_tx(&icons::PAPERCLIP, t!("Attach files"), kit, move |_, tx| {
                crate::composer_extras::pick_files(&attach_pane, tx);
            })
            .key(state.ckey("attach-files")),
        );
    }
    buttons = buttons.children(crate::pasted_keys::secure_button(state, kit, pane));
    buttons = buttons.child(el().grow(1.0));
    if step > 0 {
        let back_id = request.id.clone();
        buttons = buttons.child(
            Button::new(t!(
                "Previous",
                context = "button that goes to the previous question"
            ))
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Outline)
            .on_press(move |state: &mut AppState| state.previous_question(&back_id))
            .build(kit)
            .key("question-previous"),
        );
    }
    buttons = buttons.child(
        Button::new(if !last {
            t!("Next question")
        } else if step > 0 {
            t!("Submit answers")
        } else {
            t!("Submit answer")
        })
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Submit)
        .disabled(if last {
            !complete || state.offline()
        } else {
            !answered
        })
        .on_press(act(pane, |state: &mut AppState| state.advance_answer()))
        .build(kit)
        .key("question-next"),
    );
    if state.is_running() {
        buttons = buttons.child(stop_button(state, kit, pane));
    }
    composer_frame(state, kit)
        .children(strip)
        .child(input)
        .children(crate::pasted_keys::chips(state, kit, pane))
        .child(buttons)
}

/// The box around the message field.
fn composer_frame(state: &AppState, kit: &Kit) -> El {
    col()
        .w_full()
        .px(10.0)
        .pt(8.0)
        .pb(8.0)
        .gap(4.0)
        .radius(12.0)
        // T3 blurs what scrolls behind its composer. Nothing does here, and any blur on
        // screen has every frame draw the whole window.
        .fill(crate::theme::glass_fill(kit.c.layer_01, state))
        .border(1.0, kit.c.border_base)
}

pub(crate) fn render_approval(request: &Request, expanded: bool, offline: bool, kit: &Kit) -> El {
    let RequestKind::ToolApproval {
        tool_name,
        input,
        session_grant,
    } = &request.kind
    else {
        return el();
    };
    let allow_id = request.id.clone();
    let deny_id = request.id.clone();
    let more_id = request.id.clone();
    let details_id = format!("approval-details-{}", request.id);
    let toggle_id = details_id.clone();
    let summary = input.to_string();
    let deny = Button::new(jsx!("Deny"))
        .control_size(ControlSize::Small)
        .disabled(offline)
        .variant(ButtonVariant::Outline)
        .on_press(move |state: &mut AppState| {
            state.respond(deny_id.clone(), RequestDecision::Deny { message: None });
        })
        .build(kit);
    let allow = Button::new(jsx!("Allow", context = "verb, grant a permission"))
        .control_size(ControlSize::Small)
        .disabled(offline)
        .variant(ButtonVariant::Submit)
        .on_press(move |state: &mut AppState| {
            state.respond(allow_id.clone(), RequestDecision::Allow)
        })
        .build(kit)
        .key("request-allow");
    // A phone's answer buttons span the card's foot, where the thumb is.
    let (beside, below) = if crate::layout::narrow() {
        let foot = row()
            .w_full()
            .gap(8.0)
            .child(deny.key("request-deny").grow(1.0).w(0.0).h(tap(32.0)))
            .child(allow.grow(1.0).w(0.0).h(tap(32.0)));
        (None, Some(foot))
    } else {
        (Some([deny, allow]), None)
    };
    col()
        .key(format!("approval-{}", request.id))
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .radius(12.0)
        .fill(kit.c.layer_01)
        .border(1.0, kit.c.border_base)
        // One of the agent's own subagents asks; its thread is out of sight.
        .children(input["subagent"].as_str().map(|title| {
            text(t!("Approval needed from {title}", title = title))
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted)
                .truncate()
        }))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(glyph(&icons::ALERT, 15.0, kit.c.warning.icon))
                .child(
                    text(t!(
                        "Approve {tool}",
                        tool = crate::tool_names::title(tool_name)
                    ))
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
                )
                .children(beside.into_iter().flatten())
                .children(session_grant.then(|| {
                    // T3's "More approval options" menu; Ochre has no separate Cancel decision.
                    icon_action_tx(
                        &icons::ELLIPSIS,
                        t!("More approval options"),
                        kit,
                        move |state, tx| {
                            let request_id = more_id.clone();
                            state.show_menu(
                                tx,
                                rune::PopupMenu::new().item(rune::PopupItem::new(
                                    "allow-session",
                                    t!("Always allow this session"),
                                )),
                                "request-more",
                                move |state: &mut AppState, picked, _| {
                                    if picked == Some("allow-session") {
                                        state.respond(
                                            request_id.clone(),
                                            RequestDecision::AllowSession,
                                        );
                                    }
                                },
                            );
                        },
                    )
                    .key("request-more")
                })),
        )
        .child(
            row()
                .w_full()
                .h(touch_or(20.0, 32.0))
                .gap(5.0)
                .center_y()
                .radius(kit.radius.sm)
                .focusable(true)
                .expanded(expanded)
                .on_press(move |state: &mut AppState| state.toggle_expanded(toggle_id.clone()))
                .child(
                    text(if expanded {
                        t!("Hide input")
                    } else {
                        t!("Review input")
                    })
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
                )
                .child(glyph(
                    if expanded {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    11.0,
                    kit.c.icon_faint,
                ))
                .child(
                    text(summary)
                        .font(kit.ty.small)
                        .color(kit.c.text_faint)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                ),
        )
        .children(expanded.then(|| {
            let input = pretty_json(input);
            output_box("request-input", &input, output_box::APPROVAL, false, kit)
        }))
        .children(below)
}

/// T3's working header, where the turn's "Worked for…" fold will be and as tall, so nothing moves
/// when the turn ends.
fn working_line(since: Option<Millis>, worktree: bool, now: Millis, kit: &Kit) -> El {
    let label = match since {
        _ if worktree => t!("Setting up worktree…"),
        Some(since) => {
            let time = crate::relationships_ui::format_elapsed(now - since, false);
            t!("Working for {time}", time = time.as_str())
        }
        None => t!("Working..."),
    };
    row()
        .key("working-row")
        .w_full()
        .pt(4.0)
        .pb(8.0)
        .border_sides(
            [0.0, 0.0, 1.0, 0.0],
            kit.c.border_base.alpha(0.6 * kit.c.border_base.a),
        )
        .child(
            row()
                .h(26.0)
                .px(4.0)
                .center_y()
                .child(text(label).font(kit.ty.ui).color(kit.c.text_muted)),
        )
}

/// The faint time beside the last line of a running turn.
fn beside(time: Option<&str>, kit: &Kit) -> Option<El> {
    time.map(|time| {
        text(time.to_owned())
            .font(kit.ty.small)
            .color(kit.c.text_faint)
    })
}

/// T3's "Thinking" row. It stands still: a shimmer would draw the window all through the turn.
fn thinking_line(agents: usize, ready: bool, time: Option<&str>, kit: &Kit) -> El {
    let label = match agents {
        _ if !ready => t!("Getting the project and agent ready"),
        0 => t!("Thinking"),
        count => t!(
            "{count, plural, =1 {Waiting on a subagent} other {Waiting on {count} subagents}}",
            count = count
        ),
    };
    row()
        .key("thinking-row")
        .w_full()
        .min_h(24.0)
        .px(2.0)
        .gap(6.0)
        .center_y()
        .child(
            el().size(24.0, 24.0)
                .center()
                .child(glyph(&icons::BRAIN, 16.0, kit.c.icon_muted)),
        )
        .child(text(label).font(kit.ty.ui).color(kit.c.text_faint))
        .children(beside(time, kit))
}

/// The turn cannot go on without the person.
fn waiting_line(answer: bool, kit: &Kit) -> El {
    row()
        .key("waiting-row")
        .w_full()
        .h(20.0)
        .px(4.0)
        .gap(6.0)
        .center_y()
        .child(glyph(&icons::ALERT, 12.0, kit.c.warning.icon))
        .child(
            text(if answer {
                t!("Waiting for your answer")
            } else {
                jsx!("Waiting for approval")
            })
            .font(kit.ty.small)
            .color(kit.c.text_muted),
        )
}

/// The messages that wait, at the timeline's end and in full, as T3's `QueuedRunsControl`: they
/// scroll with the chat, however long they are.
fn queued_messages(state: &AppState, kit: &Kit, pane: &Pane) -> Option<El> {
    let queued = state.queued();
    let sent = state.sent_queued();
    if queued.is_empty() && sent.is_empty() {
        return None;
    }
    let bubble = |message: &str| {
        col()
            .max_w(560.0)
            .px(12.0)
            .py(8.0)
            .radius(16.0)
            .border(1.0, kit.c.text_muted.alpha(0.4))
            .border_dash(4.0, 3.0)
            .child(
                text(message.to_owned())
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted)
                    .wrap_anywhere(),
            )
    };
    let all = state.expanded.contains("queued-all");
    let shown = if queued.len() > 3 && !all {
        2
    } else {
        queued.len()
    };
    let mut list = col().w_full().items_end().gap(12.0);
    for (position, (turn_id, message, _)) in queued.iter().enumerate().take(shown) {
        let (send_id, edit_id, remove_id) = (turn_id.clone(), turn_id.clone(), turn_id.clone());
        let editing = state
            .cs()
            .editing_queued
            .as_ref()
            .is_some_and(|(id, _)| id == turn_id);
        let edit_text = message.clone();
        let tool = |icon: &'static Icon, label: String| {
            el().role("button")
                .label(label.clone())
                .help(label)
                .size(tap(22.0), tap(22.0))
                .center()
                .radius(kit.radius.sm)
                .hover(kit.c.hover)
                .focusable(true)
                .child(glyph(icon, 13.0, kit.c.icon_muted))
        };
        let send_help = crate::composer_extras::send_now_help(state, position, message);
        let edit_help = match (position + 1 == queued.len())
            .then(|| state.shortcut_label("thread.editQueuedMessage"))
            .flatten()
        {
            Some(shortcut) => t!(
                "Edit in the composer ({shortcut})",
                shortcut = shortcut.as_str()
            ),
            None => t!("Edit in the composer"),
        };
        let mut actions = row().gap(2.0).pr(4.0).center_y();
        if editing {
            actions = actions
                .child(
                    text(jsx!("Editing in the composer"))
                        .font(kit.ty.small)
                        .color(kit.c.text_base)
                        .px(4.0),
                )
                .child(
                    Button::new(jsx!("Cancel"))
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .on_press(act(pane, |state: &mut AppState| state.cancel_queued_edit()))
                        .build(kit)
                        .label(t!("Cancel editing queued message"))
                        .key(format!("queued-cancel-edit-{turn_id}")),
                );
        } else {
            actions = actions
                .child(
                    row()
                        .role("button")
                        .label(jsx!("Send now"))
                        .help(send_help)
                        .focusable(true)
                        .h(tap(22.0))
                        .px(6.0)
                        .gap(4.0)
                        .center_y()
                        .radius(kit.radius.sm)
                        .hover(kit.c.hover)
                        .on_press(act(pane, move |state: &mut AppState| {
                            state.send_queued_now(send_id.clone())
                        }))
                        .child(glyph(&icons::ARROW_UP, 12.0, kit.c.icon_muted))
                        .child(
                            text(jsx!("Send now"))
                                .font(kit.ty.small)
                                .color(kit.c.text_muted),
                        ),
                )
                .child(tool(&icons::PENCIL, edit_help).on_press_tx(act_tx(
                    pane,
                    move |state: &mut AppState, tx: &mut Tx| {
                        state.edit_queued(edit_id.clone(), edit_text.clone(), tx)
                    },
                )))
                .child(
                    tool(&icons::CLOSE, jsx!("Remove from queue"))
                        .on_press(act(pane, move |state: &mut AppState| {
                            state.remove_queued(remove_id.clone())
                        })),
                );
        }
        list = list.child(
            col()
                .key(format!("queued-{turn_id}"))
                .w_full()
                .items_end()
                .gap(4.0)
                .child(bubble(message))
                .child(actions),
        );
    }
    // On their way: what can be done with one comes once the host has it, in the same room.
    for (n, sent) in sent.iter().enumerate() {
        list = list.child(
            col()
                .key(format!("queued-sent-{n}"))
                .w_full()
                .items_end()
                .gap(4.0)
                .child(bubble(&sent.text))
                .child(row().h(tap(22.0))),
        );
    }
    if queued.len() > 3 {
        list = list.child(
                row()
                    .role("button")
                    .label(if all {
                        t!("Show fewer")
                    } else {
                        t!(
                            "{count, plural, one {Show all {count} queued} other {Show all {count} queued}}",
                            count = queued.len()
                        )
                    })
                    .focusable(true)
                    .gap(4.0)
                    .center_y()
                    .on_press(|state: &mut AppState| state.toggle_expanded("queued-all".into()))
                    .child(
                        text(if all {
                            t!("Show fewer")
                        } else {
                            t!(
                                "{count, plural, one {Show all {count} queued} other {Show all {count} queued}}",
                                count = queued.len()
                            )
                        })
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                    )
                    .child(glyph(
                        if all {
                            &icons::CHEVRON_UP
                        } else {
                            &icons::CHEVRON_DOWN
                        },
                        12.0,
                        kit.c.icon_faint,
                    )),
            );
    }
    Some(list)
}

/// T3's `ChatComposer` for `pane`: the main thread's, or a side chat's in its pane (the embedded
/// `ChatView`, which has no branch toolbar and no header).
pub(crate) fn composer(state: &AppState, kit: &Kit, pane: &Pane) -> El {
    let _entered = state.entered(pane);
    let embedded = pane.is_some();
    let now = now_millis();
    let mut panel = col().w_full().gap(8.0);
    if !embedded {
        panel = panel.max_w(chat_width(state));
    }
    let shown_error = if embedded {
        state.cs().error.as_ref()
    } else {
        state.error.as_ref()
    };
    if let Some(error) = shown_error {
        panel = panel.child(
            row()
                .w_full()
                .padding(10.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.lg)
                .fill(kit.c.danger.bg)
                .child(
                    text(error)
                        .font(kit.ty.small)
                        .color(kit.c.danger.fg)
                        .grow(1.0)
                        .wrap_anywhere(),
                )
                .child(
                    Button::new(jsx!("Dismiss"))
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .on_press(act(pane, |state: &mut AppState| {
                            if state.subject_pane().is_some() {
                                state.cs_mut().error = None;
                            } else {
                                state.error = None;
                            }
                        }))
                        .build(kit),
                ),
        );
    }
    if let Some(thread) = state.view() {
        // As T3, one question panel at a time: the first open questions request.
        let first_questions = state.answering().map(|r| r.id.clone());
        for request in thread.requests.iter().filter(|request| {
            request.decision.is_none()
                && (!matches!(request.kind, RequestKind::Questions { .. })
                    || Some(&request.id) == first_questions.as_ref())
        }) {
            let key = format!("approval-details-{}", request.id);
            panel = panel.child(match &request.kind {
                RequestKind::Questions { questions } => {
                    render_questions(request, questions, state, kit)
                }
                RequestKind::ToolApproval { .. } => {
                    render_approval(request, state.expanded.contains(&key), state.offline(), kit)
                }
            });
        }
        // T3 says so when a request waits on a provider that is no longer running.
        if !embedded
            && !state.has_live_session(&thread.summary.thread.id)
            && thread
                .requests
                .iter()
                .any(|r| r.decision.is_none() && matches!(r.kind, RequestKind::ToolApproval { .. }))
        {
            panel = panel.child(
                text(jsx!(
                    "Provider process is gone. Interrupt or restart the run to respond."
                ))
                .key("provider-process-gone")
                .font(kit.ty.small)
                .color(kit.c.warning.fg)
                .wrap()
                .px(4.0),
            );
        }
        // T3's child approvals: a delegated task's tool approvals, answered from its parent.
        let me = &thread.summary.thread.id;
        let children: &[(String, Request)] = if embedded {
            &[]
        } else {
            state.family_approvals(me)
        };
        for (title, request) in children {
            let key = format!("approval-details-{}", request.id);
            panel = panel.child(
                col()
                    .w_full()
                    .gap(4.0)
                    .child(
                        text(t!("Approval needed from {title}", title = title.as_str()))
                            .font(kit.ty.small_medium)
                            .color(kit.c.text_base)
                            .px(4.0),
                    )
                    .child(render_approval(
                        request,
                        state.expanded.contains(&key),
                        state.offline(),
                        kit,
                    )),
            );
        }
    }
    let [user_work, background_work] = crate::background_work_ui::banners(state, kit);
    if user_work.is_none()
        && !embedded
        && let Some(banner) = crate::side_chat_ui::waiting_banner(state, kit)
    {
        panel = panel.child(banner);
    }
    panel = panel.children(user_work);
    if let Some(goal) = crate::goal_ui::banner(state, kit) {
        panel = panel.child(goal);
    }
    panel = panel.children(background_work);
    if !embedded && let Some(banner) = crate::branch_banner::banner(state, kit) {
        panel = panel.child(banner);
    }
    if !embedded && let Some(banner) = crate::provider_banner::banner(state, kit) {
        panel = panel.child(banner);
    }
    if let Some(reply) = crate::message_actions::reply_banner(state, kit) {
        panel = panel.child(reply);
    }
    if let Some(player) = crate::read_aloud_ui::bar(state, kit) {
        panel = panel.child(player);
    }
    // T3's alert under the editor when the prompt is over the provider's limit.
    if let Some(excess) = state.cs().length_error {
        panel = panel.child(
            text(crate::composer_extras::length_message(excess))
                .key("prompt-length")
                .role("alert")
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap()
                .px(12.0),
        );
    }
    if let Some(panel_el) = crate::usage_page::composer_limits(state, kit) {
        panel = panel.child(panel_el);
    }
    if let Some(thread) = state.view()
        && !state.is_running()
        && let Some(banner) = crate::usage::limit_banner(&thread.summary, now, kit)
    {
        panel = panel.child(banner);
    }
    if let Some(thread) = state.view()
        && let Some(line) = crate::usage::snooze_line(&thread.summary, now, kit)
    {
        panel = panel.child(line);
    }
    if !embedded
        && !state.is_running()
        && let Some(banner) = crate::pr_watch_ui::watch_banner(state, kit)
    {
        panel = panel.child(banner);
    }
    if !state.memory.stash.is_empty() {
        panel = panel.child(stash_badge(state, kit, pane));
    }
    if state.cs().stash_open {
        panel = panel.child(stash_menu(state, kit, pane));
    }
    if let Some((_, list)) = state.command_menu() {
        panel = panel.child(crate::commands::menu(state, &list, kit, pane));
    }
    if state
        .subject_id()
        .is_some_and(|t| state.fresh_armed.contains(&t))
    {
        panel = panel.child(
            row()
                .key("fresh-session-banner")
                .w_full()
                .px(12.0)
                .py(6.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.lg)
                .fill(kit.c.layer_01)
                .border(1.0, kit.c.border_muted)
                .child(glyph(&icons::ERASER, 14.0, kit.c.icon_muted))
                .child(
                    text(t!("Your next message starts a fresh session"))
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base),
                )
                .child(
                    text(t!("The agent won't see earlier messages in this thread."))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    text(t!("Keep the current session"))
                        .key("keep-session")
                        .role("button")
                        .focusable(true)
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base)
                        .on_press(act(pane, |state: &mut AppState| {
                            if let Some(t) = state.subject_id() {
                                state.fresh_armed.remove(&t);
                            }
                        })),
                ),
        );
    }
    let plan = state.ready_plan();
    if let Some(markdown) = &plan {
        panel = panel.child(
            row()
                .w_full()
                .px(12.0)
                .h(30.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.lg)
                .fill(kit.c.layer_01)
                .border(1.0, kit.c.border_muted)
                .child(
                    text(t!("Plan Ready"))
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_muted),
                )
                .child(
                    text(crate::plan_card::title(markdown))
                        .font(kit.ty.small)
                        .color(kit.c.text_base.alpha(0.85 * kit.c.text_base.a))
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                ),
        );
    }
    panel = panel.child(match state.answering() {
        Some(request) => answer_box(request, state, kit, pane),
        None => message_box(state, kit, pane, plan.is_some()),
    });
    if embedded {
        // The side pane has no branch toolbar and sits in the panel's own gutter.
        return col().w_full().px(12.0).pt(4.0).pb(12.0).child(panel);
    }
    if state.compact() {
        // Typing needs the room the branch and workspace pickers take.
        let layout = state.phone.layout.get();
        let typing = layout.keyboard;
        // Cards over the field scroll when the keyboard leaves them no room; the field stays.
        let room =
            layout.height - layout.insets[0] - layout.insets[2] - crate::compact::bar_height();
        return col()
            .key("compact-composer")
            .w_full()
            .max_h(room.max(120.0))
            .scroll(ScrollSpec::stick_bottom())
            .px(8.0)
            .pt(4.0)
            .pb(8.0)
            .child(
                panel.children(
                    (!typing)
                        .then(|| crate::branches::strip(state, kit))
                        .flatten(),
                ),
            );
    }
    let panel = panel.children(crate::branches::strip(state, kit));
    col()
        .w_full()
        .items_center()
        .px(16.0)
        .pl(lane_pad(state, 16.0))
        .pr(lane_pad(state, 16.0) + state.details_lane_inset(chat_width(state)))
        .pt(4.0)
        .pb(16.0)
        .child(panel)
}

/// The message box itself: the draft, what is attached to it, and its buttons.
fn message_box(state: &AppState, kit: &Kit, pane: &Pane, plan: bool) -> El {
    let (edit_pane, change_pane, paste_pane, press_pane, key_pane, focus_pane) = (
        pane.clone(),
        pane.clone(),
        pane.clone(),
        pane.clone(),
        pane.clone(),
        pane.clone(),
    );
    // T3's suggested next prompt: the placeholder, with a Tab key cap that takes it.
    let suggestion = state
        .offered_suggestion()
        .filter(|_| !plan && state.any_provider_enabled() && state.has_subject());
    let suggestion_chip = suggestion.is_some().then(|| {
        let tab_pane = pane.clone();
        row()
            .key(state.ckey("use-suggestion"))
            .role("button")
            .label(t!("Use suggested prompt"))
            .help(t!("Use suggested prompt"))
            .h(tap(24.0))
            .center_y()
            .on_press(act(&tab_pane, |state: &mut AppState| {
                state.accept_suggestion();
            }))
            .child(crate::model_picker::kbd(kit, "\u{21e5} Tab"))
    });
    let area = TextArea::new(&state.cs().edit)
        .label(t!("Message", context = "noun, label of the message input"))
        .placeholder(if state.pending_approval().is_some() {
            if state.approval_takes_feedback() {
                t!("Send feedback to decline this request")
            } else {
                t!("Send a message to decline and redirect the agent")
            }
        } else if plan {
            t!("Add feedback to refine the plan, or leave this blank to implement it")
        } else if !state.any_provider_enabled() {
            t!("Enable a provider in Settings to send a message")
        } else if !state.has_subject() {
            t!("Choose a project above to start a thread")
        } else if let Some(suggestion) = &suggestion {
            suggestion.clone()
        } else {
            t!("Ask anything. @ files, $ skills, / commands")
        })
        .plain()
        .width(None)
        .auto_grow(2, 8)
        .scroll_bar(true)
        .disabled(state.launching || state.voice_freezes(pane))
        .on_edit(move |state: &mut AppState| &mut state.cs_mut_of(&edit_pane).edit)
        .pill_icon(crate::commands::chip_icon)
        .pill_image(crate::inline_attachments::chip_pictures(state))
        .pill_style(crate::inline_attachments::chip_look(kit))
        .on_pill_press(move |state: &mut AppState, id, press, tx: &mut Tx| {
            state.as_pane(&press_pane, |state| state.press_chip(id, press, tx))
        })
        .on_change(move |state: &mut AppState, _| {
            state.as_pane(&change_pane, |state| {
                state.note_typing();
                state.composer_changed()
            })
        })
        .on_focus_change(move |state: &mut AppState, focused, _| {
            if focused && focus_pane.is_none() {
                state.note_focus(crate::thread_focus::Owner::Composer);
            }
        })
        .on_input_paste(move |state: &mut AppState, content, tx: &mut Tx| {
            state.as_pane(&paste_pane, |state| {
                state.extra.paste_plain = tx.mods().shift;
                let taken = state.paste_keys(content, false, tx) || state.composer_paste(content);
                state.extra.paste_plain = false;
                taken
            })
        })
        .on_key(move |state: &mut AppState, event, tx| {
            state.as_pane(&key_pane, |state| composer_key(state, event, tx))
        });
    let area = match suggestion_chip {
        Some(chip) => area.trailing(chip),
        None => area,
    };
    let input = area
        .build(&crate::theme::prompt_kit(
            kit,
            &state.settings.appearance.typography,
        ))
        .key(state.ckey("composer"));
    let mut footer = row()
        .w_full()
        .h(32.0)
        .gap(4.0)
        .center_y()
        .child(crate::composer_extras::attach_button(state, kit, pane))
        .children(crate::pasted_keys::secure_button(state, kit, pane));
    if let Some(tokens) = state.idle_compaction() {
        let compact = state.compacts_first();
        let label = crate::commands::compact_tokens(tokens);
        footer = footer.child(
            row()
                .key(state.ckey("idle-compaction"))
                .role("switch")
                .label(if compact {
                    t!("Compact first")
                } else {
                    t!("Keep full history")
                })
                .help(if compact {
                    t!(
                        "Next send compacts {tokens} tokens first. Click to keep full history",
                        tokens = label.as_str()
                    )
                } else {
                    t!(
                        "Next send keeps all {tokens} tokens. Click to compact first",
                        tokens = label.as_str()
                    )
                })
                .focusable(true)
                .h(26.0)
                .px(8.0)
                .gap(5.0)
                .center_y()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(act(pane, |state: &mut AppState| {
                    state.toggle_keep_history()
                }))
                .child(glyph(&icons::MINIMIZE, 13.0, kit.c.icon_muted))
                .child(
                    text(if compact {
                        t!("Compact {tokens}", tokens = label.as_str())
                    } else {
                        t!("Keep {tokens}", tokens = label.as_str())
                    })
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_muted),
                ),
        );
    }
    // T3's dictation: the capsule takes the footer while it runs; otherwise the microphone
    // button sits beside Send.
    let voice_target = crate::voice_ui::Target::Composer(pane.clone());
    let voice_pill = crate::voice_pill::pill(state, kit, &voice_target);
    let footer = footer.child(el().grow(1.0));
    let footer = match voice_pill {
        Some(pill) => footer.child(pill),
        None => footer
            .child(crate::model_picker::trigger(state, kit, pane))
            .children(crate::voice_pill::mic_button(state, kit, &voice_target)),
    }
    .child(primary_composer_action(state, kit, pane));
    composer_frame(state, kit)
        .children(crate::attachments::strip(state, kit, pane))
        .child(input)
        .children(crate::voice_pill::preview_box(state, kit, &voice_target))
        .children(crate::pasted_keys::chips(state, kit, pane))
        .child(footer)
}

/// The composer's own keys: the command menu, Esc, the composer commands, history and send.
fn composer_key(state: &mut AppState, event: &rune::KeyEvent, tx: &mut Tx) -> bool {
    if state.command_key(event, tx) {
        return true;
    }
    if matches!(event.key, Key::Escape) && state.cs().stash_open {
        state.cs_mut().stash_open = false;
        return true;
    }
    // The field would take it to drop its focus.
    if matches!(event.key, Key::Escape) && state.cancel_send() {
        return true;
    }
    // T3's paste as plain text: keys in it stay in the draft.
    if matches!(event.key, Key::Command('v'))
        && event.mods.shift
        && (event.mods.ctrl || event.mods.cmd)
        && !event.mods.alt
    {
        state.paste_as_is(tx);
        return true;
    }
    let plain = !(event.mods.shift || event.mods.ctrl || event.mods.cmd || event.mods.alt);
    // T3: Tab takes the suggested prompt, Esc dismisses it, only while the draft is empty.
    if plain && matches!(event.key, Key::Tab) && state.accept_suggestion() {
        return true;
    }
    if plain && matches!(event.key, Key::Escape) && state.dismiss_suggestion() {
        return true;
    }
    // T3: Escape in an empty composer stops the run, after the menus above took theirs; the
    // field would otherwise take it to drop its focus.
    if matches!(event.key, Key::Escape)
        && state.bound_command_in_composer(event, tx).as_deref() == Some("thread.stop")
        && state.run_command("thread.stop", tx)
    {
        return true;
    }
    // T3's composer commands (thread.editQueuedMessage, composer.sendAlternate, ...), by
    // the bindings in force.
    if let Some(command) = state.bound_command(event, tx)
        && crate::keys::COMPOSER_COMMANDS.contains(&command.as_str())
        && state.run_command(&command, tx)
    {
        return true;
    }
    if plain && scroll_timeline_key(state, &event.key, tx) {
        return true;
    }
    if plain && matches!(event.key, Key::Up | Key::Down) {
        return state.history_key(matches!(event.key, Key::Up));
    }
    if matches!(event.key, Key::Enter) && !event.mods.shift {
        // T3's `sendShortcut`: while Enter alone does not send, a plain Enter adds a line and
        // Ctrl+Enter is the ordinary send.
        let modified = event.mods.ctrl || event.mods.cmd;
        let requires = state
            .settings
            .send_shortcut
            .requires_modifier(&state.cs().edit.text);
        if requires && !modified {
            return false;
        }
        if state.ready_plan().is_some() && state.cs().edit.text.trim().is_empty() {
            state.implement_plan();
        } else if state.can_resume() {
            state.resume_thread();
        } else {
            state.send_composer_as(modified && !requires);
        }
        true
    } else {
        false
    }
}

/// T3's composer keys that scroll the timeline: Page Up and Page Down from the first or last line,
/// Home and End with the caret at the start or the end of the draft.
fn scroll_timeline_key(state: &mut AppState, key: &Key, tx: &mut Tx) -> bool {
    let (text, caret) = (&state.cs().edit.text, state.cs().edit.focus);
    let timeline = crate::timeline_follow::timeline_of(&state.subject_pane());
    match key {
        Key::PageUp if crate::composer_memory::caret_on_edge(text, caret, true) => {
            state.follow.jump(&timeline);
            tx.scroll_page(timeline, -1);
        }
        Key::PageDown if crate::composer_memory::caret_on_edge(text, caret, false) => {
            state.follow.jump(&timeline);
            tx.scroll_page(timeline, 1);
        }
        Key::Home if caret == 0 => {
            state.follow.jump(&timeline);
            tx.scroll_to_y(timeline, 0.0)
        }
        Key::End if caret >= text.len() => {
            state.follow.follow(&timeline);
            tx.scroll_to_bottom(timeline)
        }
        _ => return false,
    }
    true
}

/// T3's stash badge: a bookmark, "Stash" and the count, right-aligned above the composer.
fn stash_badge(state: &AppState, kit: &Kit, pane: &Pane) -> El {
    let count = state.memory.stash.len();
    row().w_full().child(el().grow(1.0)).child(
        row()
            .key(state.ckey("stash-badge"))
            .role("button")
            .label(t!("Stashed prompts: {count}. Open stash.", count = count))
            .help(format!(
                "{} (Ctrl+S)",
                t!("Stash", context = "noun, saved prompts set aside for later")
            ))
            .focusable(true)
            .h(tap(24.0))
            .px(8.0)
            .gap(5.0)
            .center_y()
            .radius(kit.radius.md)
            .hover(kit.c.hover)
            .on_press(act(pane, |state: &mut AppState| {
                state.cs_mut().stash_open = !state.cs().stash_open
            }))
            .child(glyph(&icons::BOOKMARK, 12.0, kit.c.icon_muted))
            .child(
                text(t!(
                    "Stash",
                    context = "noun, saved prompts set aside for later"
                ))
                .font(kit.ty.small)
                .color(if state.cs().stash_open {
                    kit.c.text_base
                } else {
                    kit.c.text_muted
                }),
            )
            .child(
                text(count.to_string())
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_muted),
            ),
    )
}

/// T3's stash list: one row per stashed prompt; pressing one restores it, X deletes it.
fn stash_menu(state: &AppState, kit: &Kit, pane: &Pane) -> El {
    let now = now_millis();
    let mut list = col().w_full().gap(1.0);
    if state.memory.stash.is_empty() {
        // T3's single muted line: the empty state, then the shortcut hint.
        list = list.child(
            col().w_full().padding(10.0).child(
                text(format!(
                    "{} {}",
                    jsx!("Nothing stashed yet."),
                    t!("Press Ctrl+S with a prompt in the composer to stash it.")
                ))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap(),
            ),
        );
    }
    for entry in &state.memory.stash {
        let (restore_id, delete_id) = (entry.id.clone(), entry.id.clone());
        list = list.child(
            row()
                .key(state.ckey(&format!("stash-{}", entry.id)))
                .role("button")
                .label(crate::composer_memory::snippet(
                    &crate::inline_attachments::words_of(&entry.prompt),
                ))
                .focusable(true)
                .w_full()
                .h(tap(30.0))
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.sm)
                .hover(kit.c.hover)
                .on_press(act(pane, move |state: &mut AppState| {
                    state.restore_stashed(&restore_id)
                }))
                .child(glyph(&icons::FILE_TEXT, 13.0, kit.c.icon_muted))
                .child(
                    text(crate::composer_memory::snippet(
                        &crate::inline_attachments::words_of(&entry.prompt),
                    ))
                    .font(kit.ty.ui)
                    .color(kit.c.text_base)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
                )
                .child(
                    text(compact_elapsed(now.saturating_sub(entry.created_at)))
                        .font(kit.ty.small)
                        .color(kit.c.text_faint),
                )
                .child(
                    el().role("button")
                        .label(t!("Delete stashed prompt"))
                        .help(t!("Delete stashed prompt"))
                        .size(20.0, 20.0)
                        .center()
                        .radius(kit.radius.sm)
                        .hover(kit.c.hover)
                        .on_press(act(pane, move |state: &mut AppState| {
                            state.delete_stashed(&delete_id)
                        }))
                        .child(glyph(&icons::CLOSE, 11.0, kit.c.icon_faint)),
                ),
        );
    }
    col()
        .key(state.ckey("stash-menu"))
        .w_full()
        .padding(6.0)
        .gap(2.0)
        .radius(kit.radius.lg)
        .fill(kit.c.surface_float)
        .border(1.0, kit.c.border_muted)
        .on_key(act_key(pane, |state: &mut AppState, event| {
            if matches!(event.key, Key::Escape) {
                state.cs_mut().stash_open = false;
                return true;
            }
            false
        }))
        .child(
            row()
                .w_full()
                .h(26.0)
                .px(8.0)
                .gap(6.0)
                .center_y()
                .child(glyph(&icons::BOOKMARK, 12.0, kit.c.icon_muted))
                .child(
                    text(t!(
                        "Stash",
                        context = "noun, saved prompts set aside for later"
                    ))
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base),
                )
                .child(
                    text(state.memory.stash.len().to_string())
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                )
                .child(el().grow(1.0))
                .child(glyph(&icons::CHEVRON_DOWN, 12.0, kit.c.icon_faint)),
        )
        .child(
            col()
                .w_full()
                .max_h(260.0)
                .scroll(ScrollSpec::default())
                .child(list),
        )
}

fn stop_button(state: &AppState, kit: &Kit, pane: &Pane) -> El {
    // T3: the pending Stop reads "Stopping" and cannot be pressed twice.
    let stopping = state.is_stopping();
    let help = if stopping {
        t!("Stopping\u{2026}")
    } else {
        match state.shortcut_label("thread.stop") {
            Some(shortcut) => t!("Interrupt ({shortcut})", shortcut = shortcut),
            None => t!("Interrupt", context = "verb, stops the running agent"),
        }
    };
    let button = el()
        .role("button")
        .label(if stopping {
            t!("Stopping")
        } else {
            t!("Stop generation")
        })
        .help(help)
        .size(tap(32.0), tap(32.0))
        .center()
        .radius(tap(32.0) / 2.0)
        .fill(kit.c.danger.fg)
        .key(state.ckey("composer-stop"))
        .child(glyph(&icons::STOP, 12.0, Color::WHITE));
    if stopping {
        button.opacity(0.64).inert()
    } else {
        button
            .focusable(true)
            .on_press(act(pane, |state: &mut AppState| state.interrupt()))
    }
}

fn primary_composer_action(state: &AppState, kit: &Kit, pane: &Pane) -> El {
    let round = |label: String, icon: &'static Icon, help: String| {
        el().role("button")
            .label(label)
            .help(help)
            .size(tap(32.0), tap(32.0))
            .center()
            .radius(tap(32.0) / 2.0)
            .fill(kit.c.bg_accent)
            .focusable(true)
            .child(glyph(icon, 15.0, kit.c.submit_icon))
    };
    if state.is_running() && !state.cs().edit.text.trim().is_empty() {
        let steer = state.steers(false);
        let (label, icon, help) = if steer {
            (
                t!("Steer message"),
                &icons::CORNER_UP_RIGHT,
                t!(
                    "{label}; {shortcut} to queue instead",
                    label = t!("Steer message"),
                    shortcut = "Ctrl+Enter"
                ),
            )
        } else {
            (
                t!("Queue message"),
                &icons::LIST_PLUS,
                t!(
                    "{label}; {shortcut} to steer instead",
                    label = t!("Queue message"),
                    shortcut = "Ctrl+Enter"
                ),
            )
        };
        return round(label, icon, help)
            .key(state.ckey("composer-send"))
            .on_press(act(pane, |state: &mut AppState| state.send_composer()));
    }
    if state.compacts_first() && state.can_send() {
        return row()
            .key(state.ckey("compact-and-send"))
            .role("button")
            .label(t!("Compact and send"))
            .help(t!("Summarize the history, then send"))
            .focusable(true)
            .h(tap(32.0))
            .px(14.0)
            .center_y()
            .radius(tap(32.0) / 2.0)
            .fill(kit.c.bg_accent)
            .on_press(act(pane, |state: &mut AppState| state.send_composer()))
            .child(
                text(t!("Compact and send"))
                    .font(kit.ty.ui_medium)
                    .color(kit.c.submit_fg),
            );
    }
    if state.can_resume() {
        return round(t!("Resume thread"), &icons::PLAY, t!("Resume thread"))
            .key(state.ckey("composer-resume"))
            .on_press(act(pane, |state: &mut AppState| state.resume_thread()));
    }
    if state.is_running() {
        return stop_button(state, kit, pane);
    }
    if state.ready_plan().is_some() {
        // T3's plan follow-up: Refine sends feedback, Implement (empty composer) builds it.
        let refine = !state.cs().edit.text.trim().is_empty();
        return row()
            .key(state.ckey("plan-action"))
            .role("button")
            .label(if refine {
                t!("Refine")
            } else {
                t!("Implement")
            })
            .focusable(true)
            .h(tap(32.0))
            .px(16.0)
            .center_y()
            .radius(tap(32.0) / 2.0)
            .fill(kit.c.bg_accent)
            .on_press(act(pane, move |state: &mut AppState| {
                if refine {
                    state.send_composer();
                } else {
                    state.implement_plan();
                }
            }))
            .child(
                text(if refine {
                    t!("Refine")
                } else {
                    t!("Implement")
                })
                .font(kit.ty.ui_medium)
                .color(kit.c.submit_fg),
            );
    }
    let enabled = state.can_send();
    let mut button = el()
        .role("button")
        .label(if state.launching {
            t!("Starting thread")
        } else {
            t!("Send message")
        })
        .help(if state.workspace_blocks() {
            t!("Workspace folder missing")
        } else {
            t!("Send message")
        })
        .size(tap(32.0), tap(32.0))
        .center()
        .radius(tap(32.0) / 2.0)
        .fill(if enabled {
            kit.c.bg_accent
        } else {
            kit.c.layer_03
        })
        .focusable(enabled)
        .disabled(!enabled)
        .child(glyph(
            &icons::ARROW_UP,
            16.0,
            if enabled {
                kit.c.submit_icon
            } else {
                kit.c.icon_faint
            },
        ));
    if enabled {
        button = button.on_press(act(pane, |state: &mut AppState| state.send_composer()));
    }
    button.key(state.ckey("composer-send"))
}

/// The turn the thread is in; a queued message is none yet.
fn active_turn(thread: &ThreadView) -> Option<&ochre_core::Turn> {
    let mut turns = thread.turns.iter().rev();
    turns.find(|turn| turn.status.is_open() && !turn.waiting)
}

pub(crate) fn active_turn_started(thread: Option<&ThreadView>) -> Option<Millis> {
    let turn = active_turn(thread?)?;
    Some(turn.started_at.unwrap_or(turn.created_at))
}

fn pretty_json(value: &serde_json::Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

pub(crate) fn non_empty_title(summary: &ThreadSummary) -> String {
    if summary.thread.title.trim().is_empty() {
        t!("Untitled thread")
    } else {
        summary.thread.title.clone()
    }
}

pub(crate) fn now_millis() -> Millis {
    ochre_core::time::now_millis()
}

pub(crate) fn compact_elapsed(millis: Millis) -> String {
    let seconds = (millis.max(0) / 1000) as u64;
    if seconds < 60 {
        t!("now", context = "relative time")
    } else if seconds < 3600 {
        t!(
            "{count}m",
            context = "minutes, abbreviated",
            count = seconds / 60
        )
    } else if seconds < 86_400 {
        t!(
            "{count}h",
            context = "hours, abbreviated",
            count = seconds / 3600
        )
    } else {
        t!(
            "{count}d",
            context = "days, abbreviated",
            count = seconds / 86_400
        )
    }
}

pub(crate) fn format_duration(millis: Millis) -> String {
    // T3's `formatDuration`.
    let millis = millis.max(0);
    if millis < 1_000 {
        return format!("{}ms", millis.max(1));
    }
    if millis < 10_000 {
        let tenths = (millis as f64 / 100.0).round() / 10.0;
        return format!("{tenths}s");
    }
    let total = (millis as f64 / 1_000.0).round() as u64;
    if total < 60 {
        return format!("{total}s");
    }
    let (hours, minutes, seconds) = (total / 3_600, total % 3_600 / 60, total % 60);
    match (hours, minutes, seconds) {
        (0, m, s) => format!("{m}m {s}s"),
        (h, m, s) if m > 0 => format!("{h}h {m}m {s}s"),
        (h, _, s) if s > 0 => format!("{h}h {s}s"),
        (h, _, _) => format!("{h}h"),
    }
}

/// T3's thread menu (`threadActionMenu.logic.ts`), in its order, with the items Ochre has.
pub(crate) fn thread_popup_menu(state: &AppState, summary: &ThreadSummary) -> rune::PopupMenu {
    use crate::app_menu::Look as _;
    use rune::PopupItem;
    let id = &summary.thread.id;
    let shelf = &summary.thread.shelf;
    let now = now_millis();
    let mut menu = rune::PopupMenu::new();
    // T3 (#53166): the keys of settle, pin and Regenerate title show on the open thread's menu,
    // where they would act on this thread.
    let open = state.front && state.selected.as_ref() == Some(id);
    // What a machine that is away was last known to have can be copied, and no more.
    let there = !state.row_away();
    let with_keys =
        |item: PopupItem, command: &str| match open.then(|| state.shortcut_hint(command)).flatten()
        {
            Some(shortcut) => item.key_equivalent(shortcut),
            None => item,
        };
    if open {
        menu = menu.item(PopupItem::new("find", t!("Find in thread")));
    }
    if let Some(worktree) = &summary.thread.worktree {
        menu = menu.item(
            PopupItem::new(
                "new-thread-on-branch",
                t!("New thread on {branch}", branch = worktree.branch.as_str()),
            )
            .enabled(there),
        );
    }
    if !summary.thread.archived {
        let online = !state.offline();
        menu = menu
            .item(with_keys(
                if shelf.pin.is_some() {
                    PopupItem::new("unpin", t!("Unpin thread"))
                } else {
                    PopupItem::new("pin", t!("Pin thread"))
                }
                .enabled(online),
                "thread.pin",
            ))
            .item(with_keys(
                if shelf.settled_at.is_some() {
                    PopupItem::new("unsettle", t!("Un-settle thread"))
                } else {
                    PopupItem::new("settle", t!("Settle thread"))
                }
                .enabled(online),
                "thread.settle",
            ));
        menu = if shelf.sleeping(now) {
            menu.item(PopupItem::new("wake", t!("Wake thread")).enabled(online))
        } else if !online {
            menu.item(
                PopupItem::new("snooze", t!("Snooze", context = "verb, snooze the thread"))
                    .enabled(false),
            )
        } else {
            menu.submenu(
                t!("Snooze", context = "verb, snooze the thread"),
                crate::shelf::snooze_menu(now),
            )
        };
        if there {
            menu = crate::groups_ui::menu_items(menu, state, &[summary]);
        }
        menu = menu.separator();
    }
    let can_fork = state.fork_point(id).is_some();
    menu = menu
        .item(PopupItem::new("rename", t!("Rename thread")).enabled(there))
        .item(with_keys(
            PopupItem::new("retitle", t!("Regenerate title")).enabled(there),
            "thread.regenerateTitle",
        ));
    if summary.activity == ThreadActivity::Idle && state.can_mark_unread(id) {
        menu = menu.item(PopupItem::new("mark-unread", t!("Mark unread")).enabled(there));
    }
    menu = menu
        .item(PopupItem::new("fork", t!("Fork from latest turn")).enabled(can_fork && there))
        .item(PopupItem::new("tools", t!("Tools\u{2026}")).enabled(there));
    let project = state
        .projects
        .iter()
        .find(|p| p.id == summary.thread.project_id);
    let only_this = project.is_some_and(|p| {
        let (scope, key) = (state.scope(), state.group_key(state, &p.id));
        scope.contains(&p.id) && scope.iter().all(|id| state.group_key(state, id) == key)
    });
    menu = match project {
        Some(_) if only_this => menu.item(PopupItem::new("filter-all", t!("Show all projects"))),
        Some(p) => menu.item(PopupItem::new(
            "filter",
            t!("Filter by {project}", project = p.name.as_str()),
        )),
        None => menu,
    };
    if crate::workspace_ui::can_move(summary) {
        menu = menu.item(
            PopupItem::new("move-workspace", t!("Move to project…"))
                .enabled(there && summary.activity == ThreadActivity::Idle),
        );
    }
    if state.can_turn_into_project(&summary.thread) {
        menu = menu.item(
            PopupItem::new("turn-into-project", t!("Turn into project"))
                .enabled(there && summary.activity == ThreadActivity::Idle),
        );
    }
    if !summary.thread.archived {
        menu = menu.submenu(
            t!("Auto-settle behavior"),
            rune::PopupMenu::new()
                .item(
                    PopupItem::new("auto-settle-follow", t!("Follow settings"))
                        .checked(!shelf.never_auto_settle)
                        .enabled(there),
                )
                .item(
                    PopupItem::new(
                        "auto-settle-never",
                        t!("Never", context = "auto-settle never"),
                    )
                    .checked(shelf.never_auto_settle)
                    .enabled(there),
                ),
        );
    }
    // T3 (#54976): the thread's link is one click away; the rest of what a thread can give goes
    // under "Copy other", identifiers first, then the workspace's.
    let mut copy = rune::PopupMenu::new().item(PopupItem::new("copy-id", t!("Thread ID")));
    if summary.thread.worktree.is_some() {
        copy = copy
            .separator()
            .item(PopupItem::new(
                "copy-branch",
                t!("Branch", context = "copy the git branch name"),
            ))
            .item(PopupItem::new(
                "copy-path",
                t!("Path", context = "copy the file path"),
            ));
    } else {
        copy = copy.separator().item(PopupItem::new(
            "copy-path",
            t!("Path", context = "copy the file path"),
        ));
    }
    menu = menu
        .separator()
        .item(PopupItem::new("copy-thread", t!("Copy link")))
        .submenu(
            t!("Copy other", context = "submenu of other things to copy"),
            copy,
        )
        .item(PopupItem::new("project-settings", t!("Project settings")).enabled(there))
        .separator();
    menu = if summary.thread.archived {
        menu.item(PopupItem::new("unarchive", t!("Unarchive thread")).enabled(there))
    } else {
        menu.item(
            PopupItem::new("archive", t!("Archive thread"))
                .enabled(there && summary.activity == ThreadActivity::Idle),
        )
    };
    menu.item(
        PopupItem::new("delete", t!("Delete", context = "verb, delete the thread"))
            .danger()
            .enabled(there),
    )
}

/// The thread menu's "Snooze" → "Custom…": wake at a typed time.
fn snooze_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(state) = state.asker(|s| s.snooze_custom.is_some()) else {
        return;
    };
    let owner = crate::owner::Owner::of(state);
    let Some((_, edit)) = &state.snooze_custom else {
        return;
    };
    let valid = crate::shelf::parse_custom(&edit.text, now_millis()).is_some();
    let input = TextInput::new(edit)
        .label(t!("Wake at"))
        .placeholder(t!("17:30 or 2026-12-01 09:00"))
        .width(None)
        .on_edit(owner.edit(|state| Some(&mut state.snooze_custom.as_mut()?.1)))
        .on_key(|state: &mut AppState, event, _| match event.key {
            Key::Enter => {
                state.snooze_custom_done();
                true
            }
            _ => false,
        })
        .build(kit)
        .key("snooze-custom-input");
    let actions = row()
        .w_full()
        .pt(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(AppState::snooze_custom_cancel)
                .build(kit),
        )
        .child(
            Button::new(t!("Snooze", context = "verb, snooze the thread"))
                .disabled(!valid)
                .on_press(|state: &mut AppState| state.snooze_custom_done())
                .build(kit),
        );
    Dialog::new("snooze-custom", t!("Snooze until"))
        .description(t!(
            "A time today (or tomorrow, once it has passed), or a date and time."
        ))
        .width(400.0)
        .fit()
        .open(true)
        .on_close(AppState::snooze_custom_cancel)
        .child(
            col()
                .w_full()
                .padding(16.0)
                .pt(0.0)
                .child(input)
                .child(actions),
        )
        .build(kit, overlays);
}

fn delete_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(state) = state.asker(|s| s.delete_confirm.is_some()) else {
        return;
    };
    let owner = crate::owner::Owner::of(state);
    let Some(thread_id) = &state.delete_confirm else {
        return;
    };
    let title = state
        .threads
        .iter()
        .chain(state.archived.iter())
        .find(|s| &s.thread.id == thread_id)
        .map(non_empty_title)
        .unwrap_or_default();
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(owner.act(AppState::cancel_delete))
                .build(kit),
        )
        .child(
            Button::new(t!("Delete thread"))
                .variant(ButtonVariant::Danger)
                .on_press(owner.act(AppState::delete_thread))
                .build(kit)
                .key("delete-thread-confirm"),
        );
    Dialog::new(
        "delete-thread",
        t!("Delete thread \"{title}\"?", title = title.as_str()),
    )
    .description(t!(
        "This permanently clears conversation history for this thread."
    ))
    .width(440.0)
    .fit()
    .open(true)
    .on_close(owner.act(AppState::cancel_delete))
    .child(actions)
    .build(kit, overlays);
}

/// T3's confirm after deleting the only thread in a worktree. Dismissing it keeps the worktree;
/// the thread is deleted either way.
fn delete_worktree_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(state) = state.asker(|s| s.delete_worktree.is_some()) else {
        return;
    };
    let owner = crate::owner::Owner::of(state);
    let Some(left) = &state.delete_worktree else {
        return;
    };
    // T3's `formatWorktreePathForDisplay`: the folder's name.
    fn name(path: &str) -> &str {
        let mut parts = path.trim().rsplit(['/', '\\']);
        parts.find(|s| !s.is_empty()).unwrap_or(path)
    }
    let path = name(&left.path);
    let unsaved: String = left
        .unsaved
        .iter()
        .map(|u| format!("\n{} {}", name(&u.path), u.reason))
        .collect();
    let unsaved = if unsaved.is_empty() {
        unsaved
    } else {
        format!(
            "\n\n{}{unsaved}",
            t!("This work is saved nowhere else and is deleted with it:")
        )
    };
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(t!("Keep worktree"))
                .variant(ButtonVariant::Outline)
                .on_press(owner.act(|state| state.finish_delete(false)))
                .build(kit)
                .key("delete-worktree-keep"),
        )
        .child(
            Button::new(t!("Delete worktree"))
                .variant(ButtonVariant::Danger)
                .on_press(owner.act(|state| state.finish_delete(true)))
                .build(kit)
                .key("delete-worktree-confirm"),
        );
    Dialog::new("delete-worktree", t!("Delete worktree?"))
        .description(format!(
            "{}\n{path}{unsaved}\n\n{}",
            t!("This thread is the only one linked to this worktree:"),
            t!("Delete the worktree too?")
        ))
        .width(440.0)
        .fit()
        .open(true)
        .on_close(owner.act(|state| state.finish_delete(false)))
        .child(actions)
        .build(kit, overlays);
}

/// The options a model offers in the picker; `None` is the provider's default model.
pub(crate) fn model_options_for(
    client: &ochre_client::Client,
    provider: ochre_core::ProviderKind,
    instance: Option<&str>,
    model: Option<&str>,
) -> Vec<ochre_wire::models::ModelOption> {
    let catalog = client.models_for(provider, instance);
    let found = match model {
        Some(m) => catalog.iter().find(|x| x.slug == m),
        None => catalog.iter().find(|x| x.default),
    };
    found.map(|x| x.options.clone()).unwrap_or_default()
}

/// T3's indigo for "needs user input" (`text-indigo-300`).
pub(crate) fn input_color() -> Color {
    theme::color("#a5b4fc")
}

/// A link target that opens a thread chip's thread, among the attachment files links open.
pub(crate) const THREAD_CHIP: &str = "thread-chip:";

/// A reference inside a user message: where its label sits in the shown text, and the
/// attachment file it opens, or the thread chip's (`None` for a T3 reference whose file was
/// not imported).
pub(crate) struct InlineRef {
    pub(crate) range: std::ops::Range<usize>,
    pub(crate) file: Option<String>,
}

/// Replaces composer references (`![image.png](attachment:<file>)`, an unresolved
/// `t3-context://` one, and the chips the composer sends: file links, terminal context, review
/// comments and assistant quotes) with their label, as T3 shows them inline, and says where
/// each landed. The attachments that close the message show above it only.
pub(crate) fn inline_refs(source: &str) -> (String, Vec<InlineRef>) {
    let (source, _) = crate::attachments::split_tail(source);
    const SCHEMES: [&str; 2] = ["](attachment:", "](t3-context://"];
    let (text, chips) = crate::commands::chips(source);
    // Every replacement: its range in `text`, its label and the attachment it opens.
    let mut swaps: Vec<(std::ops::Range<usize>, String, Option<String>)> = chips
        .into_iter()
        .map(|(range, id, label)| {
            if let Some(link) = crate::inline_attachments::of_chip(&id) {
                return (range, label, Some(link.file));
            }
            let thread = match crate::review::chip_kind(&id) {
                Some(crate::review::ChipKind::Thread(t)) => {
                    Some(format!("{THREAD_CHIP}{}", t.thread_id))
                }
                _ if crate::pasted_secret::is_reference(&id) => {
                    Some(crate::message_actions::SECRET_LINK.to_owned())
                }
                _ => None,
            };
            (range, label, thread)
        })
        .collect();
    let mut at = 0;
    loop {
        let rest = &text[at..];
        let next = SCHEMES
            .iter()
            .filter_map(|scheme| rest.find(scheme).map(|i| (i, *scheme)))
            .min_by_key(|(i, _)| *i);
        let Some((i, scheme)) = next else {
            break;
        };
        let after = i + scheme.len();
        let (Some(open), Some(close)) = (rest[..i].rfind('['), rest[after..].find(')')) else {
            break;
        };
        let start = if rest[..open].ends_with('!') {
            open - 1
        } else {
            open
        };
        let range = at + start..at + after + close + 1;
        if !swaps
            .iter()
            .any(|(r, _, _)| r.start < range.end && range.start < r.end)
        {
            let target = &rest[after..after + close];
            swaps.push((
                range.clone(),
                rest[open + 1..i].to_owned(),
                (scheme == "](attachment:").then(|| target.to_owned()),
            ));
        }
        at = range.end;
    }
    swaps.sort_by_key(|(r, _, _)| r.start);
    let mut body = String::new();
    let mut refs = Vec::new();
    let mut at = 0;
    for (range, label, file) in swaps {
        body.push_str(&text[at..range.start]);
        // A preview annotation's screenshot shows in its card, not as a link (T3's bubble
        // leaves it out too).
        if file.is_some() && label.starts_with(crate::annotation_card::SCREENSHOT_PREFIX) {
            at = range.end;
            continue;
        }
        let begin = body.len();
        body.push_str(&label);
        refs.push(InlineRef {
            range: begin..body.len(),
            file,
        });
        at = range.end;
    }
    body.push_str(&text[at..]);
    // What a hidden link leaves behind at the end.
    let kept = body.trim_end().len();
    if body.len() > kept && refs.iter().all(|r: &InlineRef| r.range.end <= kept) {
        body.truncate(kept);
    }
    (body, refs)
}

#[cfg(test)]
pub(crate) mod tests {
    #[test]
    fn references_show_inline_as_their_label() {
        let (body, refs) = super::inline_refs(
            "see ![image.png](attachment:t-1.png) and [notes.md](t3-context://v1/file/x)\nok",
        );
        assert_eq!(body, "see image.png and notes.md\nok");
        assert_eq!(&body[refs[0].range.clone()], "image.png");
        assert_eq!(refs[0].file.as_deref(), Some("t-1.png"));
        assert_eq!(&body[refs[1].range.clone()], "notes.md");
        assert_eq!(refs[1].file, None);
    }

    #[test]
    fn an_annotations_screenshot_link_is_left_to_its_card() {
        let (body, refs) = super::inline_refs(
            "make it bigger\n![preview-annotation-annotation_a_1.png](attachment:x-1.png)",
        );
        assert_eq!(body, "make it bigger");
        assert!(refs.is_empty());
    }

    #[test]
    fn sent_chips_show_as_their_label() {
        let comment = crate::review::ReviewComment::for_file("c", "a.rs", 1, 1, "hm", "x\n");
        let mut edit = rune::TextEdit::default();
        edit.replace_text("see  and ![i.png](attachment:t-1.png) [b.rs](./src/b.rs)");
        edit.replace_with_pill(4..4, comment.element(), &comment.label());
        let wire = crate::commands::serialize(&edit);
        assert!(wire.contains("<t3_context"));
        let (body, refs) = super::inline_refs(&wire);
        assert_eq!(body, "see a.rs L1 and i.png b.rs");
        let labels: Vec<&str> = refs.iter().map(|r| &body[r.range.clone()]).collect();
        assert_eq!(labels, ["a.rs L1", "i.png", "b.rs"]);
        assert_eq!(refs[1].file.as_deref(), Some("t-1.png"));
    }

    use ochre_core::{Item, ItemId, ItemKind, Turn, TurnId, TurnStatus};
    use ochre_wire::{ThreadSummary, ThreadView};

    pub(crate) fn turn(status: TurnStatus) -> Turn {
        Turn {
            id: TurnId::from("turn-1"),
            thread_id: ochre_core::ThreadId::from("thread-a"),
            status,
            created_at: 1,
            started_at: Some(1),
            ended_at: Some(5_000),
            checkpoint_before: None,
            checkpoint_after: None,
            cancelled_steers: Vec::new(),
            provider_cursor: None,
            output: Default::default(),
            continuation: false,
            waiting: false,
            held: false,
            queue_order: None,
            idle_compaction: None,
            scheduled_task_id: None,
            notification: None,
            provider: None,
            provider_instance: None,
            selection: None,
            folder_checkpoints: Default::default(),
            checkpoint_root: None,
            own_session: false,
        }
    }

    pub(crate) fn item(id: &str, at: i64, kind: ItemKind) -> Item {
        Item {
            id: ItemId::from(id),
            thread_id: ochre_core::ThreadId::from("thread-a"),
            turn_id: TurnId::from("turn-1"),
            kind,
            created_at: at,
        }
    }

    fn render_call(id: &str, at: i64, output: Option<&str>, is_error: bool) -> Item {
        item(
            id,
            at,
            ItemKind::ToolCall {
                call_id: format!("call-{id}"),
                name: "mcp__ochre__html_render".into(),
                input: serde_json::json!({"html": "<p>x</p>", "title": "Chart", "height": 300}),
                output: output.map(str::to_owned),
                is_error,
            },
        )
    }

    fn shown_page() -> String {
        serde_json::json!({
            "htmlRender": {"attachmentId": "thread-a-1-html", "title": "Chart", "height": 300},
            "message": "Shown",
        })
        .to_string()
    }

    fn keys_of(items: Vec<Item>, status: TurnStatus) -> Vec<String> {
        let state = crate::browser_ui::tests::state();
        let view = view_of(items, status);
        super::timeline_rows_with(&view, &state, true)
            .iter()
            .map(super::TimelineRow::key)
            .collect()
    }

    pub(crate) fn view_of(items: Vec<Item>, status: TurnStatus) -> ThreadView {
        ThreadView {
            summary: ThreadSummary {
                thread: crate::side_chat_ui::tests::fixture("thread-a"),
                activity: ochre_core::ThreadActivity::Idle,
                pending_requests: 0,
                pending_questions: 0,
                plan_ready: false,
                woke_at: None,
                unread: false,
                failed: false,
                latest_user_message_at: None,
                notice: Default::default(),
                timing: None,
                last_failed: false,
                has_completed_turn: false,
                has_user_message: false,
                child_status: None,
                fork_turn: None,
                diff_turn: None,
                last_reply: None,
                workspace_missing: None,
            },
            turns: vec![turn(status)],
            items,
            requests: Vec::new(),
        }
    }

    fn reply(id: &str, at: i64) -> Item {
        item(
            id,
            at,
            ItemKind::AssistantText {
                text: "Here it is.".into(),
            },
        )
    }

    fn bash(id: &str, at: i64) -> Item {
        item(
            id,
            at,
            ItemKind::ToolCall {
                call_id: format!("call-{id}"),
                name: "Bash".into(),
                input: serde_json::json!({"command": "ls"}),
                output: Some("ok".into()),
                is_error: false,
            },
        )
    }

    #[test]
    fn a_finished_html_render_is_a_page_row_before_the_reply_and_its_tool_row_is_hidden() {
        let keys = keys_of(
            vec![
                bash("a-bash", 10),
                render_call("b-page", 20, Some(&shown_page()), false),
                reply("c-reply", 30),
            ],
            TurnStatus::Completed,
        );
        assert!(
            keys.iter().any(|k| k == "html-b-page"),
            "the page has a row: {keys:?}"
        );
        assert!(
            !keys.iter().any(|k| k == "b-page"),
            "the tool call has none: {keys:?}"
        );
        let page = keys.iter().position(|k| k == "html-b-page").expect("a row");
        let reply = keys.iter().position(|k| k == "c-reply").expect("a row");
        assert!(page < reply, "the page comes before the reply: {keys:?}");
        // The page is not under the turn's "Worked for" fold, which holds the Bash call.
        let fold = keys
            .iter()
            .position(|k| k.starts_with("fold-"))
            .expect("a row");
        assert!(fold < page, "{keys:?}");
    }

    #[test]
    fn a_turn_with_only_a_page_has_no_fold() {
        let keys = keys_of(
            vec![
                render_call("b-page", 20, Some(&shown_page()), false),
                reply("c-reply", 30),
            ],
            TurnStatus::Completed,
        );
        assert_eq!(keys, ["html-b-page", "c-reply"]);
    }

    #[test]
    fn a_failed_or_running_html_render_stays_an_ordinary_tool_row() {
        let failed = keys_of(
            vec![
                render_call("b-page", 20, Some("The page needs a title."), true),
                reply("c-reply", 30),
            ],
            TurnStatus::Completed,
        );
        assert!(!failed.iter().any(|k| k.starts_with("html-")), "{failed:?}");
        let running = keys_of(
            vec![render_call("b-page", 20, None, false)],
            TurnStatus::Running,
        );
        assert!(
            !running.iter().any(|k| k.starts_with("html-")),
            "{running:?}"
        );
        // A result with no reference in it is no page either.
        let plain = keys_of(
            vec![render_call(
                "b-page",
                20,
                Some("{\"message\": \"Shown\"}"),
                false,
            )],
            TurnStatus::Completed,
        );
        assert!(!plain.iter().any(|k| k.starts_with("html-")), "{plain:?}");
    }

    #[test]
    fn while_a_turn_runs_its_page_sits_where_it_happened() {
        let keys = keys_of(
            vec![
                bash("a-bash", 10),
                render_call("b-page", 20, Some(&shown_page()), false),
                bash("c-bash", 30),
            ],
            TurnStatus::Running,
        );
        let a = keys
            .iter()
            .position(|k| k.starts_with("group-a-bash"))
            .expect("a row");
        let page = keys.iter().position(|k| k == "html-b-page").expect("a row");
        let c = keys
            .iter()
            .position(|k| k.starts_with("group-c-bash"))
            .expect("a row");
        assert!(a < page && page < c, "{keys:?}");
    }

    fn said(id: &str, at: i64, text: &str) -> Item {
        item(id, at, ItemKind::UserMessage { text: text.into() })
    }

    #[test]
    fn a_thread_opens_on_its_last_message_from_the_user() {
        let view = view_of(
            vec![
                said("first", 1, "one"),
                reply("r1", 2),
                said("second", 3, "two"),
                reply("r2", 4),
            ],
            TurnStatus::Completed,
        );
        assert_eq!(super::last_user_row(&view).as_deref(), Some("second"));
        assert_eq!(
            super::last_user_row(&view_of(vec![], TurnStatus::Completed)),
            None
        );
        // A turn Ochre resumed on its own is no message of the user's.
        let mut resumed = view_of(vec![said("resumed", 1, "continue")], TurnStatus::Completed);
        resumed.turns[0].continuation = true;
        assert_eq!(super::last_user_row(&resumed), None);
    }

    #[test]
    fn a_stopped_turn_ends_with_its_reason_in_a_run_interrupted_row() {
        let state = crate::browser_ui::tests::state();
        let view = view_of(
            vec![
                said("ask", 1, "go"),
                bash("b", 2),
                item(
                    "why",
                    3,
                    ItemKind::Interrupt {
                        message: "Stopped by user".into(),
                    },
                ),
            ],
            TurnStatus::Interrupted,
        );
        let rows = super::timeline_rows_with(&view, &state, true);
        let reason = rows.iter().find_map(|row| match row {
            super::TimelineRow::Outcome {
                failed: None,
                reason,
                ..
            } => Some(reason.clone()),
            _ => None,
        });
        assert_eq!(reason, Some(Some("Stopped by user".to_owned())));
    }

    #[test]
    fn a_provider_retry_is_one_row_among_the_work() {
        let retry = |status| {
            item(
                "retry",
                2,
                ItemKind::ProviderRetry {
                    attempt: 2,
                    max_attempts: Some(5),
                    delay_ms: Some(600),
                    status,
                    message: "Claude API server error.".into(),
                },
            )
        };
        let keys = keys_of(
            vec![
                said("ask", 1, "go"),
                retry(ochre_core::RetryStatus::Running),
            ],
            TurnStatus::Running,
        );
        assert_eq!(keys.iter().filter(|k| *k == "retry").count(), 1, "{keys:?}");
    }

    #[test]
    fn a_question_names_its_topic_unless_the_header_is_generic() {
        assert_eq!(super::question_topic("Database"), Some("Database"));
        assert_eq!(super::question_topic("  Auth method "), Some("Auth method"));
        assert_eq!(super::question_topic("Question"), None);
        assert_eq!(super::question_topic("question 2"), None);
        assert_eq!(super::question_topic(""), None);
        assert_eq!(
            super::question_topic("Questions about tests"),
            Some("Questions about tests")
        );
    }

    fn wrote(id: &str, at: i64, text: &str) -> Item {
        item(id, at, ItemKind::AssistantText { text: text.into() })
    }

    #[test]
    fn a_turn_long_in_reaching_its_agent_does_not_think() {
        let view = |status| {
            let mut view = view_of(vec![said("u", 1, "hi")], status);
            view.turns[0].started_at = None;
            view
        };
        let queued = view(TurnStatus::Queued);
        assert!(!super::getting_ready(&queued, 1_000));
        assert!(super::getting_ready(&queued, 2_001));
        assert!(!super::getting_ready(&view(TurnStatus::Running), 60_000));
        let mut behind = queued;
        behind.turns[0].waiting = true;
        assert!(!super::getting_ready(&behind, 60_000));
    }

    #[test]
    fn the_gaps_between_rows_are_even() {
        let group = || super::TimelineRow::Group {
            items: vec![bash("b", 2)],
            live: false,
            time: None,
        };
        let text = || super::TimelineRow::Item(reply("r", 3));
        let thinking = || super::TimelineRow::Thinking {
            agents: 0,
            ready: true,
            time: None,
        };
        let user = || super::TimelineRow::Item(said("u", 1, "hi"));
        let answer = || super::TimelineRow::Answer(reply("a", 9));
        let diff = || super::TimelineRow::Diff("turn-1".into());
        for (above, below, gap) in [
            (text(), group(), 10.0),
            (group(), text(), 10.0),
            (text(), text(), 8.0),
            (text(), thinking(), 10.0),
            (group(), group(), 4.0),
            (group(), thinking(), 4.0),
            (user(), text(), 16.0),
            (user(), group(), 18.0),
            (answer(), user(), 16.0),
            (answer(), diff(), 8.0),
            (diff(), user(), 16.0),
        ] {
            let pair = (above.key(), below.key());
            assert_eq!(above.space_after(Some(&below)), gap, "{pair:?}");
        }
    }

    #[test]
    fn only_the_last_reply_of_a_finished_turn_has_the_row_with_its_time() {
        let state = crate::browser_ui::tests::state();
        let answers = |items: Vec<Item>, status: TurnStatus| -> Vec<String> {
            super::timeline_rows_with(&view_of(items, status), &state, true)
                .into_iter()
                .filter_map(|row| match row {
                    super::TimelineRow::Answer(item) => Some(item.id.to_string()),
                    super::TimelineRow::Meta(item) => Some(format!("below {}", item.id)),
                    _ => None,
                })
                .collect()
        };
        let turn = || vec![reply("a", 1), bash("b", 2), reply("c", 3)];
        assert_eq!(answers(turn(), TurnStatus::Completed), ["c"]);
        assert!(answers(turn(), TurnStatus::Running).is_empty());
        // Work that came after the last reply stands between it and that row.
        let mut late = turn();
        late.push(bash("d", 4));
        assert_eq!(answers(late, TurnStatus::Completed), ["below c"]);
    }

    /// The keys of the rows with every fold closed.
    fn folded_keys(items: Vec<Item>, status: TurnStatus) -> Vec<String> {
        let state = crate::browser_ui::tests::state();
        super::timeline_rows_with(&view_of(items, status), &state, false)
            .iter()
            .map(super::TimelineRow::key)
            .collect()
    }

    const ANSWER: &str = "The login failed because the token was read before the settings \
        file had been loaded. I moved the read behind the load, and added a test that starts \
        with an empty cache, which is the case that broke for people on a fresh install.";

    #[test]
    fn an_answer_that_housekeeping_and_done_followed_stays_in_view() {
        let mut watch = bash("d-watch", 4);
        if let ItemKind::ToolCall { name, .. } = &mut watch.kind {
            *name = "mcp__ochre__watch_pull_request".into();
        }
        let keys = folded_keys(
            vec![
                said("a-ask", 1, "why?"),
                bash("b-bash", 2),
                wrote("c-answer", 3, ANSWER),
                watch,
                wrote("e-done", 5, "Done."),
            ],
            TurnStatus::Completed,
        );
        assert_eq!(keys, ["a-ask", "fold-turn-1", "c-answer", "e-done"]);
    }

    #[test]
    fn a_steer_stays_where_it_came_and_later_work_folds_under_it() {
        let items = || {
            vec![
                said("a-ask", 1, "go"),
                bash("b-bash", 2),
                said("c-steer", 3, "also this"),
                bash("d-bash", 4),
                wrote("e-done", 5, "Both are done."),
            ]
        };
        assert_eq!(
            keys_of(items(), TurnStatus::Running),
            [
                "a-ask",
                "working-row",
                "group-b-bash",
                "c-steer",
                "group-d-bash",
                "e-done"
            ]
        );
        assert_eq!(
            folded_keys(items(), TurnStatus::Completed),
            [
                "a-ask",
                "fold-turn-1",
                "c-steer",
                "fold-turn-1-c-steer",
                "e-done"
            ]
        );
        let state = crate::browser_ui::tests::state();
        let view = view_of(items(), TurnStatus::Completed);
        assert_eq!(
            super::fold_over(&view, &state, &ItemId::from("e-done")).as_deref(),
            Some("fold-turn-1-c-steer")
        );
    }

    #[test]
    fn repeated_compactions_show_as_one_row() {
        let compact = |id: &str, at, failed: Option<&str>| {
            item(
                id,
                at,
                ItemKind::Compaction {
                    before: None,
                    after: None,
                    running: false,
                    failed: failed.map(str::to_owned),
                    stopped: false,
                },
            )
        };
        assert_eq!(
            keys_of(
                vec![compact("a", 1, None), compact("b", 2, None)],
                TurnStatus::Running
            ),
            ["b"]
        );
        assert_eq!(
            keys_of(
                vec![compact("a", 1, Some("no")), compact("b", 2, None)],
                TurnStatus::Running
            ),
            ["a", "b"]
        );
        // Apart, they keep their places while the turn runs; its fold keeps the latest.
        let apart = || {
            vec![
                bash("a", 1),
                compact("b", 2, None),
                bash("c", 3),
                compact("d", 4, None),
                wrote("e", 5, "Done."),
            ]
        };
        assert_eq!(
            keys_of(apart(), TurnStatus::Running),
            ["working-row", "group-a", "b", "group-c", "d", "e"]
        );
        assert_eq!(
            folded_keys(apart(), TurnStatus::Completed),
            ["fold-turn-1", "d", "e"]
        );
    }

    use super::format_duration;

    #[test]
    fn initials_use_two_words_or_one_letter() {}

    #[test]
    fn durations_match_agent_elapsed_shape() {
        assert_eq!(format_duration(9_000), "9s");
        assert_eq!(format_duration(130_000), "2m 10s");
        assert_eq!(format_duration(3_900_000), "1h 5m 0s");
        assert_eq!(format_duration(3_600_000), "1h");
        assert_eq!(format_duration(850), "850ms");
        assert_eq!(format_duration(1_500), "1.5s");
    }
}
