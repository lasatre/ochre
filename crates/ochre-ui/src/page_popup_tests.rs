use super::*;
use rune::{Env, Mods, Runtime};

/// The window's three buttons, as rune draws them on Windows.
const BUTTONS: f32 = 138.0;

fn window(state: AppState, size: (f32, f32)) -> Runtime<AppState> {
    let mut ui = Runtime::new(state, crate::view::view, size, Env::new(true, 1.0));
    ui.on_key = Some(AppState::handle_global_key);
    let mut chrome = rune::ChromeInsets::default();
    chrome.height = crate::frame::HEIGHT;
    chrome.trailing = BUTTONS;
    ui.set_chrome_insets(chrome);
    settle(&mut ui);
    ui.update(|state, tx| {
        state.phone_tick(tx);
    });
    settle(&mut ui);
    ui
}

fn settle(ui: &mut Runtime<AppState>) {
    for _ in 0..40 {
        ui.frame(1.0 / 60.0);
    }
}

fn threads(size: (f32, f32)) -> Runtime<AppState> {
    let mut ui = window(crate::palette::tests::state_with_threads(), size);
    ui.update(|state, tx| state.select_thread("t1".into(), tx));
    settle(&mut ui);
    ui
}

fn rect(ui: &Runtime<AppState>, key: &str) -> [f32; 4] {
    ui.presented(key).unwrap_or_else(|| panic!("no {key}")).0
}

fn shown(ui: &Runtime<AppState>, key: &str) -> bool {
    ui.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

fn inert(ui: &Runtime<AppState>, key: &str) -> bool {
    ui.elements()
        .iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("no {key}"))
        .inert
}

/// Whether the keyboard is on `key` or on the field inside it.
fn has_focus(ui: &Runtime<AppState>, key: &str) -> bool {
    ui.elements()
        .into_iter()
        .find(|e| e.focused)
        .is_some_and(|e| e.path.split('/').any(|part| part == key))
}

fn press(ui: &mut Runtime<AppState>, key: Key) {
    ui.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    settle(ui);
}

fn chord(ui: &mut Runtime<AppState>, letter: &str) {
    ui.key(KeyEvent {
        key: Key::Text(letter.into()),
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
    });
    settle(ui);
}

fn click_at(ui: &mut Runtime<AppState>, x: f32, y: f32) {
    drag(ui, [x, y], [x, y]);
}

fn drag(ui: &mut Runtime<AppState>, from: [f32; 2], to: [f32; 2]) {
    ui.pointer_move(from[0], from[1]);
    ui.pointer_down(from[0], from[1]);
    ui.pointer_move(to[0], to[1]);
    ui.pointer_up(to[0], to[1]);
    settle(ui);
}

fn click(ui: &mut Runtime<AppState>, key: &str) {
    let [x, y, w, h] = rect(ui, key);
    click_at(ui, x + w / 2.0, y + h / 2.0);
}

fn at_page(state: &mut AppState, name: &str) {
    state.open_settings();
    state.select_settings_page(crate::settings_view::page_index(name));
}

type Open = fn(&mut AppState);
const BOTH: [Open; 2] = [AppState::open_settings, AppState::open_usage];

#[test]
fn it_has_t3s_size_and_its_x_stands_clear_of_the_windows_buttons() {
    for (size, want) in [
        ((900.0, 500.0), [24.0, 40.0, 852.0, 436.0]),
        ((1280.0, 800.0), [40.0, 40.0, 1200.0, 720.0]),
        ((1600.0, 1000.0), [160.0, 40.0, 1280.0, 920.0]),
        ((2000.0, 1400.0), [360.0, 220.0, 1280.0, 960.0]),
    ] {
        for open in BOTH {
            let mut ui = threads(size);
            ui.update(|state, _| open(state));
            settle(&mut ui);
            assert_eq!(rect(&ui, KEY), want, "at {size:?}");
            let [x, y, w, h] = rect(&ui, "page-popup-close");
            assert!(y >= crate::frame::HEIGHT, "under the buttons' row");
            assert!(x + w <= want[0] + want[2] && y + h <= want[1] + 48.0);
            click(&mut ui, "page-popup-close");
            assert!(ui.state.popup_shown().is_none(), "the X closes it");
        }
    }
}

#[test]
fn what_it_opened_over_stays_as_it_was_and_cannot_be_used() {
    let pages: [(&str, Open); 4] = [
        ("composer", |_| {}),
        ("pr-page", |s| s.open_pull_requests()),
        ("issues-title", |s| s.open_issues()),
        ("workflows-page", |s| s.open_workflows()),
    ];
    for (key, page) in pages {
        for open in BOTH {
            let mut ui = threads((1280.0, 800.0));
            ui.update(|state, _| page(state));
            settle(&mut ui);
            let before = rect(&ui, key);
            ui.update(|state, _| open(state));
            settle(&mut ui);
            assert!(shown(&ui, KEY));
            assert_eq!(rect(&ui, key), before, "{key} stays in its place");
            assert!(inert(&ui, key), "{key} takes nothing");
            assert!(shown(&ui, "thread-t1") && inert(&ui, "thread-t1"));
            press(&mut ui, Key::Escape);
            assert!(!shown(&ui, KEY));
            assert_eq!(rect(&ui, key), before);
            assert!(!inert(&ui, key));
        }
    }
}

#[test]
fn a_web_page_behind_it_hides() {
    let page = [800.0, 100.0, 300.0, 500.0];
    let mut ui = threads((1280.0, 800.0));
    assert!(!ui.state.browser.overlays_block(page));
    for open in BOTH {
        ui.update(|state, _| open(state));
        settle(&mut ui);
        assert!(ui.state.browser.overlays_block(page));
        press(&mut ui, Key::Escape);
        assert!(!ui.state.browser.overlays_block(page));
    }
}

#[test]
fn welcome_stays_behind_settings() {
    let mut ui = window(crate::palette::tests::state_with_threads(), (1280.0, 800.0));
    ui.update(|state, _| state.welcome = Some(Default::default()));
    settle(&mut ui);
    let keys = |ui: &Runtime<AppState>| {
        ui.elements()
            .into_iter()
            .filter(|e| !e.path.contains("page-popup"))
            .filter_map(|e| e.key)
            .collect::<Vec<_>>()
    };
    let before = keys(&ui);
    ui.update(|state, _| state.open_settings());
    settle(&mut ui);
    assert!(shown(&ui, KEY));
    assert_eq!(keys(&ui), before);
}

#[test]
fn escape_closes_the_innermost_thing_first() {
    let mut ui = threads((1280.0, 800.0));
    ui.update(|state, _| state.open_settings());
    settle(&mut ui);
    // The search, then its field, which is empty by then.
    press(&mut ui, Key::Text("/".into()));
    press(&mut ui, Key::Text("f".into()));
    assert_eq!(ui.state.extra.settings_search.edit.text, "f");
    press(&mut ui, Key::Escape);
    assert_eq!(ui.state.extra.settings_search.edit.text, "");
    assert!(ui.state.settings_open);
    // The palette over the popup.
    chord(&mut ui, "k");
    assert!(ui.state.palette_open);
    press(&mut ui, Key::Escape);
    assert!(!ui.state.palette_open && ui.state.settings_open);
    press(&mut ui, Key::Escape);
    assert!(!ui.state.settings_open);
}

#[test]
fn escape_ends_a_recorded_shortcut_before_the_popup() {
    let mut ui = threads((1280.0, 800.0));
    ui.update(|state, _| at_page(state, "Keybindings"));
    settle(&mut ui);
    let pill = ui
        .elements()
        .into_iter()
        .filter_map(|e| e.key)
        .find(|k| k.starts_with("kb-pill-"))
        .expect("a shortcut");
    click(&mut ui, &pill);
    let recording = |ui: &Runtime<AppState>| {
        ui.state
            .keybindings_page
            .edit
            .as_ref()
            .is_some_and(|d| d.recording)
    };
    assert!(recording(&ui));
    press(&mut ui, Key::Escape);
    assert!(!recording(&ui) && ui.state.settings_open);
    press(&mut ui, Key::Escape);
    assert!(!ui.state.settings_open);
}

#[test]
fn a_press_on_the_backdrop_closes_it_but_a_selection_that_ends_there_does_not() {
    let mut ui = threads((1280.0, 800.0));
    for open in BOTH {
        ui.update(|state, _| open(state));
        settle(&mut ui);
        let (inside, outside) = ([640.0, 400.0], [12.0, 400.0]);
        drag(&mut ui, inside, outside);
        assert!(ui.state.popup_shown().is_some(), "dragged out");
        click_at(&mut ui, inside[0], inside[1]);
        assert!(ui.state.popup_shown().is_some(), "inside");
        click_at(&mut ui, outside[0], outside[1]);
        assert!(ui.state.popup_shown().is_none(), "on the backdrop");
    }
}

#[test]
fn the_keyboard_goes_into_it_without_a_ring_and_back_to_where_it_was() {
    let mut ui = threads((1280.0, 800.0));
    assert!(has_focus(&ui, "composer"));
    for open in BOTH {
        ui.update(|state, _| open(state));
        settle(&mut ui);
        let at = ui.elements().into_iter().find(|e| e.focused);
        assert_eq!(at.and_then(|e| e.key).as_deref(), Some(KEY));
        press(&mut ui, Key::Text("x".into()));
        assert_eq!(ui.state.main_composer.edit.text, "", "not the composer's");
        press(&mut ui, Key::Tab);
        assert!(has_focus(&ui, KEY), "Tab stays inside");
        press(&mut ui, Key::Escape);
        assert!(has_focus(&ui, "composer"));
    }
    // Back to what opened it, by its shortcut too.
    ui.update(|_, tx| tx.focus("sidebar-search", false));
    settle(&mut ui);
    chord(&mut ui, "u");
    assert!(ui.state.usage_page.open);
    chord(&mut ui, "u");
    assert!(!ui.state.usage_page.open, "the shortcut closes it as well");
    assert!(has_focus(&ui, "sidebar-search"));
    // Closed with the pointer, the message box has it.
    ui.update(|state, _| state.open_settings());
    settle(&mut ui);
    click(&mut ui, "page-popup-close");
    assert!(has_focus(&ui, "composer"));
}

#[test]
fn a_field_that_saves_as_it_is_left_saves_however_the_popup_closes() {
    let closes: [fn(&mut Runtime<AppState>); 5] = [
        |ui| press(ui, Key::Escape),
        |ui| click(ui, "page-popup-close"),
        |ui| click_at(ui, 12.0, 400.0),
        |ui| chord(ui, "["),
        |ui| ui.update(|state, tx| state.select_thread("t2".into(), tx)),
    ];
    for (n, close) in closes.into_iter().enumerate() {
        let mut ui = threads((1280.0, 800.0));
        ui.update(|state, _| {
            state.open_project_settings("p1".into());
        });
        settle(&mut ui);
        click(&mut ui, "settings-project-name");
        ui.update(|state, _| state.project_name_edit.replace_text(""));
        assert!(ui.state.toasts.is_empty());
        close(&mut ui);
        settle(&mut ui);
        assert!(ui.state.popup_shown().is_none(), "close {n}");
        // An empty name is refused with a notice, so the save ran.
        assert_eq!(ui.state.toasts.len(), 1, "close {n}");
    }
}

#[test]
fn the_thread_behind_gets_no_shortcut_and_the_popups_own_work() {
    let mut ui = threads((1280.0, 800.0));
    ui.update(|state, _| state.open_settings());
    settle(&mut ui);
    chord(&mut ui, "j");
    chord(&mut ui, "`");
    chord(&mut ui, "f");
    assert!(!ui.state.terminal_open && ui.state.find.is_none());
    assert!(ui.state.settings_open);
    assert!(has_focus(&ui, "settings-search"), "Ctrl+F is its search");
    // Usage takes the place of Settings, over the same thread.
    chord(&mut ui, "u");
    assert_eq!(ui.state.popup_shown(), Some(Page::Usage));
    assert!(!ui.state.settings_open);
    press(&mut ui, Key::Escape);
    assert_eq!(ui.state.page_shown(), None);
    for (command, works) in [
        ("commandPalette.toggle", true),
        ("thread.jump.3", true),
        ("usage.cost", true),
        ("terminal.toggle", false),
        ("chat.new", false),
        ("thread.stop", false),
        ("thread.settle", false),
        ("rightPanel.toggle", false),
    ] {
        assert_eq!(takes_command(command), works, "{command}");
    }
}

#[test]
fn a_link_to_a_setting_opens_it_over_the_page_and_threads_leave_it() {
    let mut ui = threads((1280.0, 800.0));
    ui.update(|state, _| state.open_pull_requests());
    settle(&mut ui);
    ui.update(|state, _| {
        let entry = crate::settings_search::index(state)
            .iter()
            .rfind(|e| e.page == crate::settings_view::page_index("General"))
            .expect("a setting")
            .clone();
        state.open_setting(&entry);
    });
    ui.update(|state, tx| {
        state.setting_scroll_tick(tx);
    });
    settle(&mut ui);
    assert!(shown(&ui, KEY) && shown(&ui, "pr-page"));
    // Back goes to the page behind it, a thread closes both.
    ui.update(|state, tx| state.go_back(tx));
    settle(&mut ui);
    assert_eq!(ui.state.page_shown(), Some(Page::PullRequests));
    for open in BOTH {
        ui.update(|state, _| {
            state.open_pull_requests();
            open(state);
        });
        settle(&mut ui);
        ui.update(|state, tx| state.notify_activated("t2".into(), tx));
        settle(&mut ui);
        assert_eq!(ui.state.page_shown(), None);
        assert_eq!(ui.state.selected, Some("t2".into()));
        assert!(has_focus(&ui, "composer"));
    }
}

#[test]
fn dialogs_and_notices_lie_above_it_and_work() {
    let mut ui = threads((1280.0, 800.0));
    ui.update(|state, _| {
        state.open_settings();
        state.toast("Said", None, true, ochre_wire::source_control::Cta::None);
        state.delete_confirm = Some("t1".into());
    });
    settle(&mut ui);
    let order = |ui: &Runtime<AppState>, key: &str| {
        ui.elements()
            .iter()
            .position(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("no {key}"))
    };
    let dialog = ui
        .elements()
        .into_iter()
        .filter(|e| e.role == "dialog")
        .filter_map(|e| e.key)
        .find(|k| !k.starts_with("page-popup"))
        .expect("the delete dialog");
    assert!(order(&ui, &dialog) > order(&ui, KEY));
    assert!(!inert(&ui, &dialog) && inert(&ui, KEY));
    press(&mut ui, Key::Escape);
    assert!(ui.state.delete_confirm.is_none() && ui.state.settings_open);
    // The notice can be closed without closing the popup.
    let close = ui
        .elements()
        .into_iter()
        .find(|e| e.path.contains("toast-") && e.path.ends_with("/close"))
        .expect("the notice's X");
    assert!(!close.inert);
    let [x, y, w, h] = close.rect;
    click_at(&mut ui, x + w / 2.0, y + h / 2.0);
    assert!(ui.state.toasts.is_empty() && ui.state.settings_open);
}

#[test]
fn a_compact_window_keeps_its_full_page() {
    for open in BOTH {
        let mut ui = threads((390.0, 800.0));
        ui.update(|state, _| {
            open(state);
            state.phone.settings_list = Some(true);
        });
        settle(&mut ui);
        assert!(!shown(&ui, KEY) && !shown(&ui, "page-popup-close"));
        assert!(shown(&ui, "compact-bar") && shown(&ui, "compact-back"));
        click(&mut ui, "compact-back");
        assert_eq!(ui.state.page_shown(), None);
    }
}

#[test]
fn a_full_pages_footer_has_back_instead_of_the_icons() {
    let pages: [Open; 3] = [
        |s| s.open_pull_requests(),
        |s| s.open_issues(),
        |s| s.open_workflows(),
    ];
    for page in pages {
        let mut ui = threads((1280.0, 800.0));
        assert!(!shown(&ui, "sidebar-back"));
        ui.update(|state, _| page(state));
        settle(&mut ui);
        assert!(shown(&ui, "sidebar-back") && !shown(&ui, "open-settings"));
        assert!(!shown(&ui, "page-back"), "the sidebar has it");
        // Settings over the page closes to it, not to the thread.
        let under = ui.state.page_shown();
        ui.update(|state, _| state.open_settings());
        settle(&mut ui);
        press(&mut ui, Key::Escape);
        assert_eq!(ui.state.page_shown(), under);
        click(&mut ui, "sidebar-back");
        assert_eq!(ui.state.page_shown(), None);
        assert_eq!(ui.state.selected, Some("t1".into()));
        assert!(has_focus(&ui, "composer"));
        assert!(shown(&ui, "open-settings") && !shown(&ui, "sidebar-back"));
        // With the sidebar hidden the page has it.
        ui.update(|state, _| {
            state.sidebar_hidden = true;
            page(state);
        });
        settle(&mut ui);
        click(&mut ui, "page-back");
        assert_eq!(ui.state.page_shown(), None);
    }
}

#[test]
fn back_leads_to_the_start_screen_when_nothing_was_open_before() {
    let mut ui = window(crate::palette::tests::state_with_threads(), (1280.0, 800.0));
    ui.update(|state, tx| {
        state.selected = None;
        state.open_page(Some(Page::Issues), tx);
    });
    settle(&mut ui);
    click(&mut ui, "sidebar-back");
    assert_eq!(ui.state.page_shown(), None);
    assert!(ui.state.selected.is_none());
}

#[test]
fn back_and_the_undo_notice_fit_the_footer_together() {
    for text in [12, 16, 20] {
        let mut state = crate::palette::tests::state_with_threads();
        state.settings.appearance.typography.interface_size = text;
        let mut ui = window(state, (1280.0, 800.0));
        ui.update(|state, _| {
            state.open_issues();
            state.undo = Some(crate::shelf::Undo {
                kind: crate::shelf::UndoKind::Settled,
                threads: vec![("t1".into(), Default::default()); 12],
                due: 1e9,
                fresh: false,
            });
        });
        for _ in 0..3 {
            ui.update(|_, _| {});
            settle(&mut ui);
        }
        let back = rect(&ui, "sidebar-back");
        let undo = rect(&ui, "undo-button");
        assert!(back[0] + back[2] <= undo[0], "at {text}: {back:?} {undo:?}");
        assert!(undo[2] > 8.0 && undo[0] + undo[2] <= rect(&ui, "issues-title")[0]);
        click(&mut ui, "undo-button");
        assert!(ui.state.undo.is_none() && ui.state.issues.open);
        click(&mut ui, "sidebar-back");
        assert!(!ui.state.issues.open);
    }
}

#[test]
fn a_settings_rows_words_keep_their_room_beside_a_wide_control() {
    for width in [900.0, 1000.0, 1200.0, 1600.0] {
        let mut ui = window(crate::palette::tests::state_with_threads(), (width, 800.0));
        ui.update(|state, _| state.open_settings());
        settle(&mut ui);
        let row = rect(&ui, &crate::settings_search::row_key("Model"));
        let select = rect(&ui, "settings-model-provider");
        let words = row[0] + 16.0 + 200.0;
        assert!(
            select[0] >= words || select[1] > row[1] + 40.0,
            "at {width}: {row:?} {select:?}"
        );
        assert!(select[0] + select[2] <= row[0] + row[2]);
    }
}

#[test]
fn search_finds_and_shows_a_setting_that_a_project_can_override() {
    let mut ui = threads((1200.0, 600.0));
    for name in ["Model", "Permissions", "Workspace"] {
        let found = crate::settings_search::search(&ui.state, name);
        let entry = found.iter().find(|e| e.title == name).expect(name).clone();
        ui.update(|state, _| state.open_setting(&entry));
        settle(&mut ui);
        assert!(shown(&ui, &crate::settings_search::row_key(name)), "{name}");
    }
}
