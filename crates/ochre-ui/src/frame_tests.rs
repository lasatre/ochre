use super::*;

/// Three 46 point buttons, as rune draws them on Windows.
const BUTTONS: f32 = 138.0;

fn window(state: AppState, size: (f32, f32)) -> rune::Runtime<AppState> {
    let mut ui = rune::Runtime::new(state, crate::view::view, size, rune::Env::new(true, 1.0));
    let mut insets = rune::ChromeInsets::default();
    insets.height = HEIGHT;
    insets.trailing = BUTTONS;
    ui.set_chrome_insets(insets);
    settle(&mut ui);
    ui
}

fn settle(ui: &mut rune::Runtime<AppState>) {
    for i in 0..60 {
        ui.frame(f64::from(i) / 60.0);
    }
}

fn drags(ui: &mut rune::Runtime<AppState>, x: f32, y: f32) -> bool {
    ui.pointer_move(x, y);
    ui.pointer_down(x, y);
    // Linux hands the drag to the window manager once the pointer moves, so a click stays one.
    ui.pointer_move(x + 12.0, y);
    let action = ui.take_titlebar_action();
    ui.pointer_up(x, y);
    action.is_some()
}

/// Every element that takes a press at a point stops the band there, so probing the corner under
/// the window's buttons finds whatever a page left in it.
fn corner_is_free(ui: &mut rune::Runtime<AppState>, width: f32, page: &str) {
    for step in 0..14_u8 {
        let x = width - BUTTONS + 5.0 + f32::from(step) * 10.0;
        for y in [3.0, 20.0, 37.0] {
            // Two presses a double click apart would both be the band's.
            assert!(
                drags(ui, x, y),
                "{page}: something takes a press at {x},{y}"
            );
        }
    }
}

type Open = fn(&mut AppState);
const PAGES: [(&str, Open); 7] = [
    ("no thread", |_| {}),
    ("settings", |s| s.settings_open = true),
    ("usage", |s| s.usage_page.open = true),
    ("pull requests", |s| s.pr.open = true),
    ("issues", |s| s.issues.open = true),
    ("workflows", |s| s.workflows.open = true),
    ("launcher", |s| s.surfaces_open = true),
];

#[test]
fn nothing_stands_under_the_windows_buttons_on_any_page() {
    for (page, open) in PAGES {
        for size in [(1280.0, 800.0), (900.0, 700.0), (420.0, 700.0)] {
            let mut state = crate::palette::tests::state_with_threads();
            open(&mut state);
            let mut ui = window(state, size);
            // Its backdrop takes the press; `page_popup_tests.rs` has where its own X stands.
            if ui.state.popup_shown().is_some() {
                continue;
            }
            corner_is_free(&mut ui, size.0, &format!("{page} at {}", size.0));
        }
    }
}

#[test]
fn the_right_panel_keeps_clear_of_the_buttons_beside_over_and_instead_of_the_chat() {
    for (width, maximized) in [(1280.0, false), (900.0, false), (1280.0, true)] {
        let mut state = crate::palette::tests::state_with_threads();
        state.open_files_tab();
        if maximized {
            state.toggle_right_panel_maximized();
        }
        let mut ui = window(state, (width, 700.0));
        assert_eq!(ui.state.right_panel_maximized(), maximized);
        corner_is_free(&mut ui, width, "right panel");
        let (panel, _) = ui.presented("right-panel").expect("the panel");
        let sheet = width < 980.0;
        assert_eq!(panel[1], if sheet { HEIGHT } else { 0.0 }, "at {width}");
        let (close, _) = ui.presented("right-panel-close").expect("its close button");
        assert!(sheet || close[0] + close[2] <= width - BUTTONS);
        // Its bar's empty part, below the tabs' row and above it.
        if !sheet {
            assert!(drags(&mut ui, panel[0] + 200.0, 3.0));
        }
    }
}

#[test]
fn a_bars_buttons_and_fields_keep_their_presses() {
    let mut ui = window(crate::palette::tests::state_with_threads(), (1280.0, 800.0));
    let (toggle, _) = ui.presented("toggle-right-panel").expect("the toggle");
    let (x, y) = (toggle[0] + toggle[2] / 2.0, toggle[1] + toggle[3] / 2.0);
    assert!(y < HEIGHT);
    let before = ui.state.surfaces_open || ui.state.right_panel_open();
    assert!(!drags(&mut ui, x, y));
    settle(&mut ui);
    assert_ne!(
        ui.state.surfaces_open || ui.state.right_panel_open(),
        before
    );
    // The title moves the window, as the sidebar's empty header does.
    assert!(drags(&mut ui, 600.0, 20.0));
    assert!(drags(&mut ui, 150.0, 20.0));
    // Below the band nothing does.
    assert!(!drags(&mut ui, 700.0, 300.0));
}

#[test]
fn a_window_with_the_systems_title_bar_looks_as_it_did() {
    let mut ui = rune::Runtime::new(
        crate::palette::tests::state_with_threads(),
        crate::view::view,
        (1280.0, 800.0),
        rune::Env::new(true, 1.0),
    );
    settle(&mut ui);
    assert!(ui.presented("window-drag").is_none());
    assert_eq!((bar(44.0), end(8.0), below(16.0)), (44.0, 8.0, 16.0));
    assert_eq!(clear_of_buttons(-20.0), -20.0);
}

#[test]
fn bars_take_t3s_height_and_leave_room_for_the_buttons() {
    FRAME.set(Frame {
        height: HEIGHT,
        leading: 0.0,
        buttons: BUTTONS,
        width: 1280.0,
    });
    assert_eq!((bar(44.0), bar(52.0)), (40.0, 40.0));
    assert_eq!(end(8.0), 150.0);
    assert_eq!(end(200.0), 200.0);
    assert_eq!(below(16.0), 56.0);
    assert_eq!(clear_of_buttons(8.0), 48.0);
    // Full screen has no buttons, and keeps the band.
    FRAME.set(Frame {
        height: HEIGHT,
        leading: 0.0,
        buttons: 0.0,
        width: 1280.0,
    });
    assert_eq!((bar(44.0), end(8.0)), (40.0, 8.0));
    FRAME.set(Frame::default());
}

#[test]
fn buttons_at_the_left_push_what_starts_there() {
    let mut state = crate::palette::tests::state_with_threads();
    let at = |leading| {
        FRAME.set(Frame {
            height: HEIGHT,
            leading,
            buttons: 0.0,
            width: 700.0,
        });
    };
    at(0.0);
    assert_eq!((start(8.0), dialog_top(480.0)), (8.0, None));
    at(120.0);
    assert_eq!((start(8.0), start(200.0)), (132.0, 200.0));
    assert_eq!(dialog_top(480.0), Some(56.0));
    // The sidebar stands between a page's bar and the buttons.
    assert_eq!(start_of_page(&state, 20.0), 20.0);
    state.sidebar_hidden = true;
    assert_eq!(start_of_page(&state, 20.0), 132.0);
    FRAME.set(Frame::default());
}

#[test]
fn a_dialog_that_reaches_the_buttons_starts_under_them() {
    let frame = |width| {
        FRAME.set(Frame {
            height: HEIGHT,
            leading: 0.0,
            buttons: BUTTONS,
            width,
        });
    };
    frame(1280.0);
    assert_eq!(dialog_top(480.0), None);
    frame(700.0);
    assert_eq!(dialog_top(480.0), Some(56.0));
    frame(420.0);
    assert_eq!(dialog_top(480.0), Some(56.0));
    FRAME.set(Frame::default());
    assert_eq!(dialog_top(480.0), None);
}

#[test]
fn an_inactive_windows_buttons_fade() {
    let text = Color::WHITE;
    assert_eq!(symbol(text, false), text);
    assert_eq!(symbol(text, true).a, INACTIVE);
}

#[test]
fn the_buttons_have_names() {
    for button in [
        rune::Label::Minimize,
        rune::Label::Maximize,
        rune::Label::Restore,
        rune::Label::Close,
    ] {
        assert!(label(button).is_some_and(|name| !name.is_empty()));
    }
    assert_eq!(label(rune::Label::Copy), None);
}
