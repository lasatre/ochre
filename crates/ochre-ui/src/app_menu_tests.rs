use std::cell::RefCell;
use std::rc::Rc;

use rune::{Env, Key, Mods, Runtime};

use super::*;

const SIZE: (f32, f32) = (1000.0, 700.0);

type Answers = Rc<RefCell<Vec<Option<String>>>>;

fn window(size: (f32, f32), dark: bool) -> Runtime<AppState> {
    let state = crate::palette::tests::state_with_threads();
    let mut ui = Runtime::new(state, crate::view::view, size, Env::new(dark, 1.0));
    ui.on_key = Some(AppState::handle_global_key);
    settle(&mut ui);
    ui.update(|state, tx| {
        state.phone_tick(tx);
        state.select_thread("t1".into(), tx);
    });
    settle(&mut ui);
    ui
}

fn tick(ui: &mut Runtime<AppState>) -> bool {
    ui.frame(1.0 / 60.0)
}

fn settle(ui: &mut Runtime<AppState>) {
    // Two still frames in a row: an effect may start on the frame after the last motion.
    let mut still = 0;
    for _ in 0..40 {
        still = if tick(ui) { 0 } else { still + 1 };
        if still == 2 {
            break;
        }
    }
}

fn shown(ui: &Runtime<AppState>, key: &str) -> bool {
    ui.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

fn rect(ui: &Runtime<AppState>, key: &str) -> [f32; 4] {
    ui.presented(key).unwrap_or_else(|| panic!("no {key}")).0
}

fn focused(ui: &Runtime<AppState>) -> Option<String> {
    ui.elements().into_iter().find(|e| e.focused)?.key
}

fn on(ui: &Runtime<AppState>, item: &str) -> bool {
    focused(ui).as_deref() == Some(format!("menu-item-{item}").as_str())
}

fn press(ui: &mut Runtime<AppState>, key: Key) {
    ui.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    settle(ui);
}

fn click_at(ui: &mut Runtime<AppState>, x: f32, y: f32) {
    ui.pointer_move(x, y);
    ui.pointer_down(x, y);
    tick(ui);
    ui.pointer_up(x, y);
    settle(ui);
}

fn click(ui: &mut Runtime<AppState>, key: &str) {
    let [x, y, w, h] = rect(ui, key);
    click_at(ui, x + w / 2.0, y + h / 2.0);
}

fn item(id: &str) -> PopupItem {
    PopupItem::new(id, id)
}

/// Alpha, a disabled Beta, More > (Inner, Deeper), a checked Gamma beside Delta, Zap.
fn sample() -> PopupMenu {
    PopupMenu::new()
        .item(item("alpha"))
        .item(item("beta").enabled(false))
        .submenu(
            "More",
            PopupMenu::new().item(item("inner")).item(item("deeper")),
        )
        .separator()
        .item(item("gamma").checked(true))
        .item(item("delta"))
        .separator()
        .item(item("zap").danger())
}

fn plain() -> PopupMenu {
    PopupMenu::new().items(["alpha", "delta", "zap"].map(item))
}

fn open(
    ui: &mut Runtime<AppState>,
    menu: PopupMenu,
    anchor: impl Into<PopupAnchor>,
    answers: &Answers,
) {
    let answers = answers.clone();
    let anchor = anchor.into();
    ui.update(move |state, tx| {
        state.show_menu(tx, menu, anchor, move |_, picked, _| {
            answers.borrow_mut().push(picked.map(str::to_owned));
        });
    });
    settle(ui);
}

fn said(answers: &Answers) -> Vec<Option<String>> {
    answers.borrow().clone()
}

const MENU: &str = "app-menu-menu";

#[test]
fn it_stays_inside_the_window_at_every_edge_and_corner() {
    let answers = Answers::default();
    let mut ui = window(SIZE, true);
    let (w, h) = SIZE;
    for x in [0.0, w / 2.0, w - 1.0] {
        for y in [0.0, h / 2.0, h - 1.0] {
            open(&mut ui, sample(), (x, y), &answers);
            let [mx, my, mw, mh] = rect(&ui, MENU);
            assert!(mx >= 0.0 && my >= 0.0, "{x},{y}: {mx},{my}");
            assert!(mx + mw <= w && my + mh <= h, "{x},{y}");
        }
    }
    open(&mut ui, sample(), (300.0, 200.0), &answers);
    let [x, y, ..] = rect(&ui, MENU);
    assert_eq!([x, y], [300.0, 200.0], "at the pointer where there is room");
}

#[test]
fn a_long_menu_scrolls_inside_the_window() {
    let answers = Answers::default();
    let mut ui = window(SIZE, true);
    let menu = PopupMenu::new().items((0..80).map(|i| item(&format!("n{i}"))));
    open(&mut ui, menu, (200.0, 300.0), &answers);
    let [_, y, _, h] = rect(&ui, MENU);
    assert!(y >= 0.0 && y + h <= SIZE.1);
    press(&mut ui, Key::End);
    let [_, ly, _, lh] = rect(&ui, "menu-item-n79");
    assert!(on(&ui, "n79") && ly >= y && ly + lh <= y + h);
}

#[test]
fn it_opens_under_its_button_and_a_second_press_closes_it() {
    let button = "appearance-effort-display";
    let mut ui = window((1000.0, 3000.0), true);
    ui.update(|state, _| {
        state.open_settings();
        state.select_settings_page(crate::settings_view::page_index("Appearance"));
    });
    settle(&mut ui);
    let [x, y, w, h] = rect(&ui, "settings-body");
    for _ in 0..40 {
        if rect(&ui, button)[1] + 60.0 < y + h {
            break;
        }
        ui.pointer_move(x + w / 2.0, y + h / 2.0);
        ui.wheel(x + w / 2.0, y + h / 2.0, -120.0);
        settle(&mut ui);
    }
    click(&mut ui, button);
    let [bx, by, bw, bh] = rect(&ui, button);
    let [x, y, w, h] = rect(&ui, MENU);
    assert!(y == by + bh + GAP || y + h == by - GAP, "{y} {h} {by} {bh}");
    assert!(x <= bx + bw && x + w >= bx && w >= bw);
    click(&mut ui, button);
    assert!(!shown(&ui, MENU) && ui.state.extra.menu.is_none());
    click(&mut ui, button);
    assert!(shown(&ui, MENU));
}

#[test]
fn the_keyboard_walks_it() {
    let answers = Answers::default();
    let mut ui = window(SIZE, true);
    open(&mut ui, plain(), (300.0, 200.0), &answers);
    // The first arrow shows the highlight a pointer-opened menu starts without.
    press(&mut ui, Key::Down);
    assert!(on(&ui, "alpha"));
    press(&mut ui, Key::Down);
    assert!(on(&ui, "delta"));
    press(&mut ui, Key::Up);
    assert!(on(&ui, "alpha"));
    press(&mut ui, Key::End);
    assert!(on(&ui, "zap"));
    press(&mut ui, Key::Home);
    assert!(on(&ui, "alpha"));
    press(&mut ui, Key::Text("z".into()));
    assert!(on(&ui, "zap"), "a letter jumps");
    press(&mut ui, Key::Enter);
    assert_eq!(said(&answers), [Some("zap".to_owned())]);
    assert!(!shown(&ui, MENU));

    open(&mut ui, plain(), (300.0, 200.0), &answers);
    press(&mut ui, Key::Down);
    press(&mut ui, Key::Text(" ".into()));
    assert_eq!(said(&answers).last(), Some(&Some("alpha".to_owned())));
}

#[test]
fn a_checked_item_is_where_it_opens() {
    let answers = Answers::default();
    let mut ui = window(SIZE, true);
    open(&mut ui, sample(), (300.0, 200.0), &answers);
    assert!(on(&ui, "gamma"));
}

#[test]
fn dismissing_answers_none_once() {
    let answers = Answers::default();
    let mut ui = window(SIZE, true);
    let none = |n: usize| vec![None::<String>; n];
    open(&mut ui, plain(), (300.0, 200.0), &answers);
    press(&mut ui, Key::Escape);
    assert_eq!(said(&answers), none(1));
    open(&mut ui, plain(), (300.0, 200.0), &answers);
    click_at(&mut ui, 900.0, 600.0);
    assert_eq!(said(&answers), none(2));
    // Another menu takes its place.
    open(&mut ui, plain(), (300.0, 200.0), &answers);
    open(&mut ui, plain(), (400.0, 200.0), &answers);
    assert_eq!(said(&answers), none(3));
    // Another thread shows.
    ui.update(|state, tx| state.select_thread("t2".into(), tx));
    settle(&mut ui);
    assert!(!shown(&ui, MENU));
    ui.update(|state, tx| {
        state.dismiss_stale_menu(tx);
    });
    assert_eq!(said(&answers), none(4));
    assert!(ui.state.extra.menu.is_none());
}

#[test]
fn a_disabled_item_cannot_be_picked() {
    let answers = Answers::default();
    let mut ui = window(SIZE, true);
    open(&mut ui, sample(), (300.0, 200.0), &answers);
    click(&mut ui, "menu-item-beta");
    assert!(said(&answers).is_empty() && shown(&ui, MENU));
}

#[test]
fn focus_returns_to_the_message_box() {
    let answers = Answers::default();
    let mut ui = window(SIZE, true);
    ui.update(|_, tx| tx.focus("composer", false));
    settle(&mut ui);
    let before = focused(&ui);
    assert!(before.is_some());
    for key in [Key::Escape, Key::Enter] {
        open(&mut ui, plain(), (300.0, 200.0), &answers);
        assert!(on(&ui, "alpha"));
        press(&mut ui, Key::Down);
        press(&mut ui, key);
        assert_eq!(focused(&ui), before);
    }
    open(&mut ui, plain(), (300.0, 200.0), &answers);
    ui.key(KeyEvent {
        key: Key::Text("k".into()),
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
    });
    settle(&mut ui);
    assert!(!ui.state.palette_open && shown(&ui, MENU));
    let text = ui.state.main_composer.edit.text.clone();
    assert!(text.is_empty(), "the keys stayed in the menu: {text:?}");
}

#[test]
fn escape_closes_only_the_menu_over_settings() {
    let answers = Answers::default();
    let mut ui = window(SIZE, true);
    ui.update(|state, _| state.open_settings());
    settle(&mut ui);
    open(&mut ui, sample(), (400.0, 300.0), &answers);
    assert!(shown(&ui, MENU));
    press(&mut ui, Key::Escape);
    assert!(!shown(&ui, MENU) && ui.state.settings_open);
    press(&mut ui, Key::Escape);
    assert!(!ui.state.settings_open);
}

#[test]
fn escape_closes_only_the_menu_over_a_dialog() {
    let answers = Answers::default();
    let mut ui = window(SIZE, true);
    ui.update(|state, _| state.request_delete("t1".into()));
    settle(&mut ui);
    let dialog = |ui: &Runtime<AppState>| {
        ui.elements()
            .iter()
            .any(|e| matches!(e.role, "dialog" | "alertdialog") && !e.exiting)
    };
    assert!(dialog(&ui));
    open(&mut ui, plain(), (400.0, 300.0), &answers);
    press(&mut ui, Key::Escape);
    assert!(!shown(&ui, MENU) && dialog(&ui));
    press(&mut ui, Key::Escape);
    assert!(!dialog(&ui));
}

#[test]
fn a_submenu_opens_and_closes_by_keys_and_by_pointer() {
    let answers = Answers::default();
    let mut ui = window(SIZE, true);
    let menu = || {
        PopupMenu::new()
            .submenu("More", PopupMenu::new().item(item("inner")))
            .item(item("alpha"))
    };
    open(&mut ui, menu(), (300.0, 200.0), &answers);
    press(&mut ui, Key::Right);
    assert!(on(&ui, "inner"));
    press(&mut ui, Key::Left);
    assert!(!shown(&ui, "menu-item-inner"));
    assert_eq!(focused(&ui).as_deref(), Some("menu-sub-0"));
    press(&mut ui, Key::Enter);
    assert!(on(&ui, "inner"));
    press(&mut ui, Key::Escape);
    assert!(!shown(&ui, "menu-item-inner") && shown(&ui, MENU));
    click(&mut ui, "menu-sub-0");
    assert!(shown(&ui, "menu-item-inner"));
    click(&mut ui, "menu-sub-0");
    assert!(shown(&ui, "menu-item-inner"), "a second press keeps it");
    click(&mut ui, "menu-item-inner");
    assert_eq!(said(&answers), [Some("inner".to_owned())]);
    assert!(!shown(&ui, MENU));
    open(&mut ui, menu(), (300.0, 200.0), &answers);
    assert!(!shown(&ui, "menu-item-inner"), "it opens closed again");
}

#[test]
fn a_submenu_at_the_right_edge_stays_inside() {
    let answers = Answers::default();
    let mut ui = window(SIZE, true);
    open(&mut ui, sample(), (SIZE.0 - 5.0, SIZE.1 - 5.0), &answers);
    click(&mut ui, "menu-sub-2");
    let [x, y, w, h] = rect(&ui, "menu-item-deeper");
    assert!(x >= 0.0 && x + w <= SIZE.0 && y + h <= SIZE.1);
}

#[test]
fn it_names_its_parts() {
    let answers = Answers::default();
    let mut ui = window(SIZE, true);
    open(&mut ui, sample(), (300.0, 200.0), &answers);
    let role = |key: &str| {
        ui.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .map(|e| (e.role, e.label.unwrap_or_default()))
            .unwrap_or_default()
    };
    assert_eq!(role(MENU).0, "menu");
    assert_eq!(role("menu-item-alpha"), ("menuitem", "alpha".to_owned()));
    assert_eq!(role("menu-sub-2"), ("menuitem", "More".to_owned()));
    assert_eq!(role("menu-item-gamma").0, "menuitemcheckbox");
    assert_eq!(role("menu-item-delta").0, "menuitemcheckbox");
}

#[test]
fn a_web_page_steps_aside_only_under_it() {
    let answers = Answers::default();
    let mut ui = window(SIZE, true);
    open(&mut ui, plain(), (300.0, 200.0), &answers);
    let browser = &ui.state.browser;
    assert!(browser.overlays_block([280.0, 180.0, 200.0, 200.0]));
    assert!(!browser.overlays_block([700.0, 180.0, 200.0, 400.0]));
}

#[test]
fn an_open_menu_asks_for_no_frames() {
    let answers = Answers::default();
    let mut ui = window(SIZE, true);
    let idle = |ui: &mut Runtime<AppState>| (0..5).all(|_| !tick(ui));
    for _ in 0..200 {
        tick(&mut ui);
    }
    assert!(idle(&mut ui), "the window rests without it");
    open(&mut ui, sample(), (300.0, 200.0), &answers);
    for _ in 0..60 {
        tick(&mut ui);
    }
    assert!(shown(&ui, MENU) && idle(&mut ui));
}

#[test]
fn rows_are_large_enough_to_touch_on_a_phone() {
    let answers = Answers::default();
    let mut state = crate::palette::tests::state_with_threads();
    state.phone.pinned = Some((true, [47.0, 0.0, 34.0, 0.0], 0.0));
    let mut ui = Runtime::new(
        state,
        crate::view::view,
        (390.0, 780.0),
        Env::new(true, 1.0),
    );
    settle(&mut ui);
    open(&mut ui, sample(), (380.0, 770.0), &answers);
    assert!(rect(&ui, "menu-item-alpha")[3] >= 44.0);
    let [x, y, w, h] = rect(&ui, MENU);
    assert!(x >= 0.0 && y >= 0.0 && x + w <= 390.0 && y + h <= 780.0);
}

/// rune's own menu is the system's on Windows, so every menu of the app goes through
/// [`AppState::show_menu`].
#[test]
fn nothing_opens_a_system_menu() {
    fn walk(folder: &std::path::Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(folder).expect("source folder").flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).expect("source file");
                if text.contains(concat!(".popup_", "menu(")) {
                    found.push(path.display().to_string());
                }
            }
        }
    }
    let mut found = Vec::new();
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    walk(&source, &mut found);
    assert!(found.is_empty(), "use AppState::show_menu: {found:?}");
}
