use ochre_wire::settings::{Appearance, ColorScheme};

use super::*;

fn shown(change: impl FnOnce(&mut AppState)) -> rune::Runtime<AppState> {
    let mut state = crate::palette::tests::state_with_threads();
    change(&mut state);
    let mut ui = rune::Runtime::new(
        state,
        crate::view::view,
        (1280.0, 800.0),
        rune::Env::new(true, 1.0),
    );
    ui.frame(0.0);
    ui.frame(1.0);
    ui
}

fn rect(ui: &rune::Runtime<AppState>, key: &str) -> [f32; 4] {
    ui.presented(key)
        .unwrap_or_else(|| panic!("{key} is shown"))
        .0
}

#[test]
fn a_project_name_is_whole_while_the_row_has_room() {
    // Ten letters at 12 points: cut to "t3code…" it is under 50.
    let idle = shown(|_| ());
    let natural = rect(&idle, "row-project-t1")[2];
    assert!(natural > 55.0, "{natural}");
    let selected = shown(|s| s.selected = Some("t1".into()));
    assert_eq!(rect(&selected, "row-project-t1")[2], natural);
    let mut hovered = shown(|_| ());
    let [x, y, _, h] = rect(&hovered, "row-project-t1");
    hovered.pointer_move(x + 4.0, y + h / 2.0);
    hovered.frame(2.0);
    hovered.frame(3.0);
    assert!(hovered.presented("settle-t1").is_some());
    assert_eq!(rect(&hovered, "row-project-t1")[2], natural);
}

#[test]
fn a_long_project_name_stops_before_the_time_and_the_buttons() {
    let mut ui = shown(|s| {
        for p in &mut s.projects {
            p.name = "a-project-with-a-name-longer-than-the-sidebar-is-wide".into();
        }
    });
    let [row_x, _, row_w, _] = rect(&ui, "thread-t1");
    let [x, y, w, h] = rect(&ui, "row-project-t1");
    assert!(w > 100.0 && x + w < row_x + row_w - ROW_INSET, "{x} {w}");
    ui.pointer_move(x + 4.0, y + h / 2.0);
    ui.frame(2.0);
    ui.frame(3.0);
    let [x, _, w, _] = rect(&ui, "row-project-t1");
    let snooze = rect(&ui, "snooze-t1")[0];
    let settle = rect(&ui, "settle-t1");
    assert!(x + w <= snooze && snooze < settle[0]);
    assert!(settle[0] + settle[2] <= row_x + row_w);
}

#[test]
fn a_row_has_a_ring_in_light_themes_only() {
    for theme in crate::theme::themes().iter() {
        for dark in [false, true] {
            let side = crate::theme::look(
                &Appearance {
                    color_scheme: if dark {
                        ColorScheme::Dark
                    } else {
                        ColorScheme::Light
                    },
                    light_theme: theme.id.clone(),
                    dark_theme: theme.id.clone(),
                    ..Appearance::default()
                },
                dark,
            )
            .side;
            assert_eq!(side.ring.is_none(), dark, "{}", theme.id);
            assert_ne!(side.row_active, side.bg, "{}", theme.id);
        }
    }
}
