use super::*;

const SIZE: (f32, f32) = (1280.0, 800.0);

fn at(kind: UndoKind, count: usize, text: u8) -> rune::Runtime<AppState> {
    let mut state = crate::palette::tests::state_with_threads();
    state.settings.appearance.typography.interface_size = text;
    let mut ui = rune::Runtime::new(state, crate::view::view, SIZE, rune::Env::new(true, 1.0));
    ui.frame(0.0);
    ui.update(|state, _| {
        state.undo = Some(Undo {
            kind,
            threads: vec![("t1".into(), Shelf::default()); count],
            due: 1e9,
            fresh: false,
        });
    });
    // The first frame measures, the second lays out what fits, the rest fade it in.
    for t in 1..8 {
        ui.update(|_, _| {});
        ui.frame(f64::from(t) * 0.1);
    }
    ui
}

fn right(ui: &rune::Runtime<AppState>, key: &str) -> f32 {
    let ([x, _, w, _], _) = ui.presented(key).expect(key);
    x + w
}

#[test]
fn the_undo_notice_stays_right_of_the_icons_at_every_text_size() {
    for kind in [
        UndoKind::Settled,
        UndoKind::Snoozed,
        UndoKind::Unpinned,
        UndoKind::Archived,
    ] {
        for text in [12, 16, 20] {
            let ui = at(kind, 12, text);
            let ([x, y, w, h], _) = ui.presented("undo-button").expect("button");
            let icons = right(&ui, "open-issues");
            assert!(x >= icons, "{kind:?} at {text}: {x} < {icons}");
            assert!(w > 8.0 && h == 24.0, "{kind:?} at {text}: {w}x{h}");
            let (settings, _) = ui.presented("open-settings").expect("settings");
            assert!((y + h / 2.0 - settings[1] - settings[3] / 2.0).abs() < 1.0);
        }
    }
}

#[test]
fn the_icons_and_the_undo_can_be_pressed_while_it_shows() {
    let mut ui = at(UndoKind::Settled, 1, 16);
    let ([x, y, w, h], _) = ui.presented("open-usage").expect("usage");
    ui.pointer_move(x + w / 2.0, y + h / 2.0);
    ui.pointer_down(x + w / 2.0, y + h / 2.0);
    ui.pointer_up(x + w / 2.0, y + h / 2.0);
    ui.frame(1.0);
    assert!(ui.state.usage_page.open);
    let mut ui = at(UndoKind::Settled, 1, 16);
    let ([x, y, w, h], _) = ui.presented("undo-button").expect("button");
    ui.pointer_move(x + w / 2.0, y + h / 2.0);
    ui.pointer_down(x + w / 2.0, y + h / 2.0);
    ui.pointer_up(x + w / 2.0, y + h / 2.0);
    ui.frame(1.0);
    assert!(ui.state.undo.is_none());
}
