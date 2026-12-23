use super::*;

#[test]
fn the_width_decides_and_a_phone_on_its_side_stays_a_phone() {
    let compact = |size, touch| Layout::of(size, touch, [0.0; 4], 0.0).compact;
    assert!(compact([390.0, 844.0], true));
    assert!(compact([719.0, 900.0], false));
    assert!(!compact([720.0, 900.0], false));
    assert!(!compact([1280.0, 500.0], false), "a low desktop window");
    assert!(compact([844.0, 390.0], true), "a phone on its side");
    assert!(!compact([1024.0, 768.0], true), "a tablet");
    assert!(!compact([0.0, 0.0], true), "not measured yet");
}

#[test]
fn the_keyboard_takes_the_home_bars_place() {
    let insets =
        |keyboard| Layout::of([390.0, 844.0], true, [47.0, 0.0, 34.0, 0.0], keyboard).insets;
    assert_eq!(insets(0.0), [47.0, 0.0, 34.0, 0.0]);
    assert_eq!(insets(336.0), [47.0, 0.0, 336.0, 0.0]);
}

#[test]
fn links_name_a_thread_or_a_page() {
    assert_eq!(
        Link::parse("#/thread/0190-ab_c"),
        Some(Link::Thread("0190-ab_c".into()))
    );
    assert_eq!(Link::parse("#/settings"), Some(Link::Page(Page::Settings)));
    assert_eq!(
        Link::parse("#/pulls/"),
        Some(Link::Page(Page::PullRequests))
    );
    for nothing in [
        "",
        "#/",
        "#/thread/",
        "#/thread/a/b",
        "#/thread/a%20b",
        "#x",
    ] {
        assert_eq!(Link::parse(nothing), None, "{nothing}");
    }
}

fn links(all: &[&str]) -> Vec<String> {
    all.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn opening_a_screen_adds_an_entry_and_closing_it_goes_back() {
    let mut h = History::default();
    assert_eq!(
        h.sync(links(&["#/"])),
        [Step::Replace(0, "#/".into())],
        "the first entry is the page's own"
    );
    assert_eq!(h.sync(links(&["#/"])), []);
    assert_eq!(
        h.sync(links(&["#/", "#/thread/a", "#/thread/a"])),
        [
            Step::Push(1, "#/thread/a".into()),
            Step::Push(2, "#/thread/a".into())
        ]
    );
    // Closed by the app's own Back: the browser follows, and answers later.
    assert_eq!(h.sync(links(&["#/"])), [Step::Go(-2)]);
    assert_eq!(
        h.sync(links(&["#/", "#/usage"])),
        [],
        "it waits for the answer"
    );
    assert_eq!(h.moved(Some(0)), None, "its own move is not the person's");
    assert!(matches!(
        h.sync(links(&["#/", "#/usage"])).last(),
        Some(Step::Push(1, link)) if link == "#/usage"
    ));
}

#[test]
fn another_thread_in_the_same_place_changes_the_address_only() {
    let mut h = History::default();
    h.sync(links(&["#/", "#/thread/a"]));
    assert_eq!(
        h.sync(links(&["#/", "#/thread/b"])),
        [Step::Replace(1, "#/thread/b".into())]
    );
}

#[test]
fn the_browsers_back_is_the_persons() {
    let mut h = History::default();
    h.sync(links(&["#/", "#/thread/a", "#/thread/a"]));
    assert_eq!(h.moved(Some(1)), Some(1));
    // The app closed its top screen: nothing is left to do but name the entry again.
    assert!(
        !h.sync(links(&["#/", "#/thread/a"]))
            .iter()
            .any(|s| matches!(s, Step::Push(..) | Step::Go(_)))
    );
    // An edited address is an entry the page did not write.
    assert_eq!(h.moved(None), Some(2));
}

#[test]
fn a_reloaded_page_takes_up_its_own_entries() {
    let mut h = History::start(1);
    assert_eq!(
        h.sync(links(&["#/", "#/thread/a"])),
        [Step::Replace(1, "#/thread/a".into())]
    );
    assert_eq!(h.moved(Some(0)), Some(0));
}

#[test]
fn headless_runs_pin_a_phone() {
    assert_eq!(
        parse_pinned("touch insets=47,0,34,0 keyboard=336"),
        (true, [47.0, 0.0, 34.0, 0.0], 336.0)
    );
    assert_eq!(parse_pinned(""), (false, [0.0; 4], 0.0));
}

/// A phone's window over three threads, past its first frames.
fn on_a_phone() -> rune::Runtime<AppState> {
    let mut state = crate::palette::tests::state_with_threads();
    state.phone.pinned = Some((true, [0.0; 4], 0.0));
    state.phone.started = true;
    let mut ui = rune::Runtime::new(
        state,
        crate::view::view,
        (390.0, 844.0),
        rune::Env::new(false, 1.0),
    );
    settle(&mut ui, 0.0);
    ui
}

/// Frames for the second after `from`.
fn settle(ui: &mut rune::Runtime<AppState>, from: f64) {
    for i in 0..60 {
        ui.frame(from + f64::from(i) / 60.0);
    }
}

/// A finger from `from` to `to` in a sixth of a second, starting at `at` seconds. Its first step is
/// past the slop: the hold that opens a menu runs on the real clock, ahead of these frames' one.
fn drag(ui: &mut rune::Runtime<AppState>, at: f64, from: (f32, f32), to: (f32, f32)) {
    use rune::TouchPhase::{Ended, Moved, Started};
    ui.frame(at);
    ui.touch(1, Started, from.0, from.1, at);
    for i in 1..=8u8 {
        let part = f32::from(i) / 8.0;
        let (x, y) = (
            from.0 + (to.0 - from.0) * part,
            from.1 + (to.1 - from.1) * part,
        );
        let now = at + f64::from(i) / 60.0;
        ui.touch(1, Moved, x, y, now);
        ui.frame(now);
    }
    ui.touch(1, Ended, to.0, to.1, at + 0.4);
    settle(ui, at + 0.4);
}

fn row(ui: &rune::Runtime<AppState>, thread: &str) -> [f32; 4] {
    ui.presented(&format!("thread-{thread}")).expect("a row").0
}

#[test]
fn a_fingers_swipe_opens_the_buttons_and_only_a_long_one_runs_the_first() {
    let mut ui = on_a_phone();
    assert!(ui.state.compact() && ui.state.touch());
    let [_, y, _, h] = row(&ui, "t1");
    let y = y + h / 2.0;
    drag(&mut ui, 1.0, (300.0, y), (200.0, y));
    let swipe = ui.state.phone.swipe.clone().expect("open");
    assert_eq!((swipe.thread.as_str(), swipe.shift), ("t1", 160.0));
    assert!(ui.state.undo.is_none(), "nothing ran");

    // A tap on the open row closes it and opens no thread.
    ui.frame(2.4);
    ui.touch(1, rune::TouchPhase::Started, 60.0, y, 2.4);
    ui.touch(1, rune::TouchPhase::Ended, 60.0, y, 2.45);
    settle(&mut ui, 2.5);
    assert!(ui.state.phone.swipe.is_none() && ui.state.selected.is_none());

    drag(&mut ui, 3.5, (380.0, y), (60.0, y));
    let undo = ui.state.undo.as_ref().expect("an undo notice");
    assert_eq!(undo.threads.len(), 1);
    assert!(matches!(undo.kind, crate::shelf::UndoKind::Settled));
}

#[test]
fn a_finger_down_the_list_scrolls_it() {
    let mut ui = on_a_phone();
    let [_, y, _, _] = row(&ui, "t1");
    drag(&mut ui, 1.0, (300.0, y + 20.0), (250.0, y + 180.0));
    assert!(ui.state.phone.swipe.is_none() && ui.state.undo.is_none());
    assert!(ui.state.selected.is_none());
}

#[test]
fn a_gesture_the_system_takes_puts_the_row_back() {
    let mut ui = on_a_phone();
    let [_, y, _, h] = row(&ui, "t2");
    let y = y + h / 2.0;
    ui.frame(1.0);
    ui.touch(1, rune::TouchPhase::Started, 380.0, y, 1.0);
    for i in 1..=10u8 {
        let now = 1.0 + f64::from(i) / 60.0;
        ui.touch(
            1,
            rune::TouchPhase::Moved,
            380.0 - 32.0 * f32::from(i),
            y,
            now,
        );
        ui.frame(now);
    }
    assert!(ui.state.phone.swipe.is_some(), "the row moves");
    ui.touch(1, rune::TouchPhase::Cancelled, 60.0, y, 1.3);
    settle(&mut ui, 1.3);
    assert!(ui.state.phone.swipe.is_none() && ui.state.undo.is_none());
}

#[test]
fn the_stack_is_what_is_open_and_only_a_narrow_window_has_the_list_under_it() {
    let mut state = crate::palette::tests::state_with_threads();
    state.phone.started = true;
    let size = |state: &AppState, width| {
        let layout = Layout::of([width, 900.0], false, [0.0; 4], 0.0);
        state.phone.layout.set(layout);
    };
    size(&state, 400.0);
    assert_eq!(state.screens(), [Screen::List]);
    state.selected = Some("t1".into());
    state.surfaces_open = true;
    state.phone.overlay.set(true);
    assert_eq!(
        state.screens(),
        [Screen::List, Screen::Chat, Screen::Panel, Screen::Overlay]
    );
    assert_eq!(state.top_screen(), Screen::Panel);
    assert_eq!(state.links()[1..], ["#/thread/t1"; 3]);
    state.phone.overlay.set(false);
    state.settings_open = true;
    state.phone.settings_list = Some(false);
    assert_eq!(
        state.screens(),
        [
            Screen::List,
            Screen::Chat,
            Screen::Page(Page::Settings),
            Screen::Detail(Page::Settings)
        ]
    );
    size(&state, 1280.0);
    assert_eq!(
        state.screens(),
        [Screen::Chat, Screen::Page(Page::Settings)]
    );
}
