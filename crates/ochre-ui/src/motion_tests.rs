//! What still moves after a change: every element of every frame against where it ends up.

use super::*;
use rune::Runtime;

const FRAME: f64 = 1.0 / 60.0;

/// How long after a change something was still on its way, in milliseconds, and what moved last.
struct Moved {
    ms: f64,
    what: String,
}

type Drawn = std::collections::BTreeMap<String, ([f32; 4], [f32; 2], [f32; 12])>;

/// Everything drawn in the last frame: its place, opacity and scale, and its colours.
fn drawn(ui: &Runtime<AppState>) -> Drawn {
    let rgba = |c: Option<rune::Color>| c.map_or([0.0; 4], |c| [c.r, c.g, c.b, c.a]);
    ui.elements()
        .into_iter()
        // A spinner turns for as long as it is there, and the caret blinks.
        .filter(|e| e.loop_phase.is_none())
        .map(|e| {
            let mut colours = [0.0; 12];
            colours[..4].copy_from_slice(&rgba(Some(e.fill)));
            colours[4..8].copy_from_slice(&rgba(e.text_color));
            colours[8..].copy_from_slice(&rgba(e.border_color));
            (e.path, (e.rect, [e.opacity, e.scale], colours))
        })
        .collect()
}

fn differs(a: &Drawn, b: &Drawn) -> Option<String> {
    let near = |a: &[f32], b: &[f32], by: f32| a.iter().zip(b).all(|(a, b)| (a - b).abs() <= by);
    for (path, now) in a {
        let Some(end) = b.get(path) else {
            return Some(format!("{path} is leaving"));
        };
        if !near(&now.0, &end.0, 0.5) {
            return Some(format!("{path} at {:?}, ends at {:?}", now.0, end.0));
        }
        if !near(&now.1, &end.1, 0.01) {
            return Some(format!("{path} fades: {:?}", now.1));
        }
        if !near(&now.2, &end.2, 0.01) {
            return Some(format!("{path} changes colour"));
        }
    }
    b.keys()
        .find(|k| !a.contains_key(*k))
        .map(|k| format!("{k} is not there yet"))
}

/// Applies `change` as a press would and compares every frame of the next second with the last.
/// A bare runtime animates every change, so this is the most that can move.
fn watch(ui: &mut Runtime<AppState>, change: impl FnOnce(&mut AppState, &mut rune::Tx)) -> Moved {
    rest(ui);
    ui.update(change);
    let frames: Vec<Drawn> = (0..60)
        .map(|_| {
            ui.frame(FRAME);
            drawn(ui)
        })
        .collect();
    let end = frames.last().expect("frames");
    let last = frames
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, f)| differs(f, end).map(|what| (i, what)));
    last.map_or(
        Moved {
            ms: 0.0,
            what: String::new(),
        },
        |(i, what)| Moved {
            ms: ((i + 1) as f64 * FRAME * 1000.0).round(),
            what,
        },
    )
}

fn rest(ui: &mut Runtime<AppState>) {
    for _ in 0..90 {
        ui.frame(FRAME);
    }
}

fn window(size: (f32, f32)) -> Runtime<AppState> {
    let state = crate::palette::tests::state_with_threads();
    let mut ui = Runtime::new(state, crate::view::view, size, rune::Env::new(false, 1.0));
    rest(&mut ui);
    ui
}

/// Shows thread `id` with a question and `replies` answers.
fn show(state: &mut AppState, id: &str, replies: i64) {
    use crate::view::tests::{item, turn};
    let summary = state
        .threads
        .iter()
        .find(|s| s.thread.id.as_str() == id)
        .expect("a thread")
        .clone();
    state.selected = Some(id.into());
    state.settings_open = false;
    state.thread = Some(ochre_wire::ThreadView {
        summary,
        turns: vec![turn(ochre_core::TurnStatus::Completed)],
        items: (0..replies)
            .map(|n| {
                let text = format!("{id} answer {n}\n\n{}", "A line of words. ".repeat(20));
                item(
                    &format!("{id}-{n}"),
                    n,
                    ochre_core::ItemKind::AssistantText { text },
                )
            })
            .collect(),
        requests: Vec::new(),
    });
}

fn settings_at(name: &str) -> usize {
    crate::settings_view::PAGES
        .iter()
        .position(|p| *p == name)
        .expect("a page")
}

#[test]
fn switches_show_their_end_on_the_first_frame() {
    let mut ui = window((1280.0, 800.0));
    let mut all = Vec::new();
    let mut step =
        |ui: &mut Runtime<AppState>, name: &str, change: &dyn Fn(&mut AppState, &mut rune::Tx)| {
            let moved = watch(ui, change);
            println!("{name:32} {:4} ms  {}", moved.ms, moved.what);
            // Whether the details card fits is known once the page beside a panel has its new width.
            let measured = if name.contains("panel") || name.contains("sidebar") {
                FRAME * 1000.0 + 1.0
            } else if name.contains("popup") {
                // It fades as a dialog does.
                150.0
            } else {
                0.0
            };
            if moved.ms > measured {
                all.push(format!("{name}: {} ms, {}", moved.ms, moved.what));
            }
        };
    step(&mut ui, "open a thread", &|s, _| show(s, "t1", 2));
    step(&mut ui, "switch thread", &|s, _| show(s, "t2", 9));
    step(&mut ui, "switch back", &|s, _| show(s, "t1", 2));
    step(&mut ui, "a list reorders", &|s, _| {
        s.threads[0].thread.updated_at = 99;
        s.threads.swap(0, 2);
    });
    step(&mut ui, "right panel opens", &|s, _| s.toggle_right_panel());
    step(&mut ui, "right panel closes", &|s, _| {
        s.toggle_right_panel()
    });
    step(&mut ui, "sidebar hides", &|s, _| s.sidebar_hidden = true);
    step(&mut ui, "sidebar shows", &|s, _| s.sidebar_hidden = false);
    step(&mut ui, "Settings popup opens", &|s, _| s.open_settings());
    for name in ["Appearance", "Providers", "General", "Archive"] {
        if crate::settings_view::PAGES.contains(&name) {
            step(&mut ui, &format!("Settings: {name}"), &|s, _| {
                s.select_settings_page(settings_at(name))
            });
        }
    }
    step(&mut ui, "Settings popup closes", &|s, _| s.close_settings());
    step(&mut ui, "Usage popup opens", &|s, _| {
        s.usage_page.open = true
    });
    step(&mut ui, "Usage popup closes", &|s, _| s.close_usage());
    step(&mut ui, "Workflows page", &|s, _| s.workflows.open = true);
    step(&mut ui, "back to the thread", &|s, _| {
        s.workflows.open = false
    });
    assert!(all.is_empty(), "still moving:\n{}", all.join("\n"));
}

fn opacity(ui: &Runtime<AppState>, key: &str) -> f32 {
    ui.presented(key).map_or(0.0, |(_, o)| o)
}

#[test]
fn a_dialog_fades_in_and_out_shortly() {
    let mut ui = window((1280.0, 800.0));
    ui.update(|s, tx| s.open_palette_view(crate::palette::View::NewThreadIn, tx));
    let mut shown = Vec::new();
    for _ in 0..12 {
        ui.frame(FRAME);
        shown.push(opacity(&ui, "palette-list"));
    }
    assert!(shown[1] > 0.0 && shown[1] < 1.0, "it fades: {shown:?}");
    assert!(shown[8] > 0.99, "within 150 ms: {shown:?}");
    ui.update(|s, tx| s.close_palette(tx));
    for _ in 0..9 {
        ui.frame(FRAME);
    }
    assert!(ui.elements().iter().all(|e| !e.exiting), "gone in 150 ms");
}

#[test]
fn a_pressed_switch_slides_its_thumb() {
    let mut ui = window((1280.0, 800.0));
    ui.update(|s, _| {
        s.open_settings();
        s.select_settings_page(settings_at("General"));
    });
    rest(&mut ui);
    let thumb = |ui: &Runtime<AppState>| {
        ui.elements()
            .iter()
            .find(|e| e.path.ends_with("/control/thumb"))
            .expect("a switch")
            .rect
    };
    let before = thumb(&ui);
    ui.pointer_down(before[0] + 3.0, before[1] + 3.0);
    ui.pointer_up(before[0] + 3.0, before[1] + 3.0);
    let places: Vec<f32> = (0..20)
        .map(|_| {
            ui.frame(FRAME);
            thumb(&ui)[0]
        })
        .collect();
    let end = places[19];
    assert!((end - before[0]).abs() > 4.0, "it moved: {places:?}");
    assert!((places[1] - end).abs() > 0.5, "it slides: {places:?}");
    assert!((places[11] - end).abs() < 0.5, "in 200 ms: {places:?}");
}

#[test]
fn panels_slide_only_when_asked_and_the_page_never_does() {
    let mut ui = window((1280.0, 800.0));
    ui.update(|s, _| {
        s.settings.appearance.panel_animation_ms = 300;
        show(s, "t1", 2);
    });
    let moved = watch(&mut ui, |s, _| s.sidebar_hidden = true);
    assert!((200.0..=400.0).contains(&moved.ms), "{} ms", moved.ms);
    let moved = watch(&mut ui, |s, _| s.sidebar_hidden = false);
    assert!((200.0..=400.0).contains(&moved.ms), "{} ms", moved.ms);
    ui.set_system_reduced_motion(true);
    let composer = |ui: &Runtime<AppState>| ui.presented("composer").expect("a composer").0[0];
    let before = composer(&ui);
    ui.update(|s, _| s.sidebar_hidden = true);
    ui.frame(FRAME);
    ui.frame(FRAME);
    let first = composer(&ui);
    rest(&mut ui);
    assert!(first != before && first == composer(&ui), "the system wins");
    ui.set_system_reduced_motion(false);
    let moved = watch(&mut ui, |s, _| show(s, "t2", 9));
    assert_eq!(moved.ms, 0.0, "{}", moved.what);
    let moved = watch(&mut ui, |s, _| s.workflows.open = true);
    assert_eq!(moved.ms, 0.0, "{}", moved.what);
}
