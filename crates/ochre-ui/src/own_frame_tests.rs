use super::*;
use crate::app::AppState;

fn window(size: (f32, f32), layout: &str) -> rune::Runtime<AppState> {
    turn_on();
    set_layout(Layout::parse(layout));
    let state = crate::palette::tests::state_with_threads();
    let mut ui = rune::Runtime::new(state, crate::view::view, size, rune::Env::new(true, 1.0));
    settle(&mut ui);
    ui
}

fn settle(ui: &mut rune::Runtime<AppState>) {
    for i in 0..60 {
        ui.frame(f64::from(i) / 60.0);
    }
}

fn middle(ui: &rune::Runtime<AppState>, key: &str) -> (f32, f32) {
    let ([x, y, w, h], _) = ui
        .presented(key)
        .unwrap_or_else(|| panic!("{key} is shown"));
    (x + w / 2.0, y + h / 2.0)
}

#[test]
fn a_layout_names_the_buttons_of_each_end() {
    use Control::{Close, Maximize, Minimize};
    let both = Layout::parse("close,appmenu:minimize,maximize,close");
    assert_eq!(both.left, [Close]);
    assert_eq!(both.right, [Minimize, Maximize]);
    assert_eq!(Layout::parse("appmenu:close").right, [Close]);
    assert_eq!(Layout::default().right, [Minimize, Maximize, Close]);
    assert_eq!(width(&both.right), PAD + 2.0 * CELL);
    assert_eq!(width(&[]), 0.0);
}

#[test]
fn the_buttons_stand_at_the_desktops_end_of_the_bar() {
    let ui = window((1280.0, 800.0), ":minimize,maximize,close");
    let (x, y) = middle(&ui, "window-close");
    assert_eq!((x, y), (1280.0 - PAD - CELL / 2.0, 20.0));
    assert!(middle(&ui, "window-minimize").0 < middle(&ui, "window-maximize").0);

    let ui = window((1280.0, 800.0), "close,minimize:");
    assert_eq!(middle(&ui, "window-close").0, PAD + CELL / 2.0);
    assert!(ui.presented("window-maximize").is_none());
}

#[test]
fn an_edge_resizes_the_window_and_the_bar_moves_it() {
    let mut ui = window((1280.0, 800.0), ":close");
    let mut press = |x: f32, y: f32| {
        ui.pointer_move(x, y);
        ui.pointer_down(x, y);
        let edge = ui.take_resize_action();
        ui.pointer_up(x, y);
        edge
    };
    assert_eq!(press(640.0, 2.0), Some(ResizeEdge::North));
    assert_eq!(press(2.0, 400.0), Some(ResizeEdge::West));
    assert_eq!(press(1278.0, 400.0), Some(ResizeEdge::East));
    assert_eq!(press(640.0, 798.0), Some(ResizeEdge::South));
    assert_eq!(press(2.0, 2.0), Some(ResizeEdge::NorthWest));
    assert_eq!(press(1270.0, 798.0), Some(ResizeEdge::SouthEast));
    assert_eq!(press(640.0, 20.0), None);
}

#[test]
fn the_close_button_works_over_an_open_dialog() {
    let mut ui = window((1280.0, 800.0), ":minimize,maximize,close");
    ui.update(|state, _| state.palette_open = true);
    settle(&mut ui);
    let (x, y) = middle(&ui, "window-close");
    ui.pointer_move(x, y);
    ui.pointer_down(x, y);
    ui.pointer_up(x, y);
    settle(&mut ui);
    assert!(ui.state.palette_open, "the dialog's backdrop got the press");
    ui.pointer_move(300.0, 700.0);
    ui.pointer_down(300.0, 700.0);
    ui.pointer_up(300.0, 700.0);
    settle(&mut ui);
    assert!(
        !ui.state.palette_open,
        "a press beside the dialog closes it"
    );
}
