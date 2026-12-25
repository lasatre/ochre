//! Reading back in a thread while an answer still arrives: the timeline must stay where the
//! reader put it.

use crate::app::{AppState, StreamingText};
use crate::view::tests::{item, turn};
use ochre_core::ItemKind;
use rune::{GesturePhase, Runtime, TouchPhase, WheelEvent};
use std::collections::BTreeMap;

const FRAME: f64 = 1.0 / 60.0;

/// Shows `t1` with `turns` long answers, each to a question of its own unless this is a
/// subagent's thread, which has one, and an answer that is being written.
fn show(state: &mut AppState, turns: i64, questions: bool) {
    let mut summary = state
        .threads
        .iter()
        .find(|s| s.thread.id.as_str() == "t1")
        .expect("a thread")
        .clone();
    summary.activity = ochre_core::ThreadActivity::Running;
    state.selected = Some("t1".into());
    let mut items = Vec::new();
    for n in 0..turns {
        let ask = ItemKind::UserMessage {
            text: format!("Question {n}"),
        };
        if n == 0 || questions {
            items.push(item(&format!("{n:03}-ask"), n * 10, ask));
        }
        // Uneven heights, so an estimated row is never the height it turns out to have.
        let text = format!(
            "Answer {n}\n\n{}",
            "A line of words. ".repeat(20 + (n as usize % 5) * 40)
        );
        items.push(item(
            &format!("{n:03}-say"),
            n * 10 + 1,
            ItemKind::AssistantText { text },
        ));
    }
    let mut open = turn(ochre_core::TurnStatus::Running);
    open.ended_at = None;
    state.thread = Some(ochre_wire::ThreadView {
        summary,
        turns: vec![open],
        items,
        requests: Vec::new(),
    });
    grow(state, "Here it comes.\n\n");
}

/// The next piece of the answer.
fn grow(state: &mut AppState, piece: &str) {
    let stream = state
        .streaming
        .entry("zz-live".into())
        .or_insert_with(|| StreamingText {
            thread_id: "t1".into(),
            text: String::new(),
            at: ochre_core::time::Instant::now(),
            flushed: false,
            wake: 0.0,
        });
    stream.text.push_str(piece);
}

fn window(size: (f32, f32), turns: i64) -> Runtime<AppState> {
    window_with(size, turns, true)
}

fn window_with(size: (f32, f32), turns: i64, questions: bool) -> Runtime<AppState> {
    let mut state = crate::palette::tests::state_with_threads();
    show(&mut state, turns, questions);
    state.phone.started = true;
    let mut ui = Runtime::new(state, crate::view::view, size, rune::Env::new(false, 1.0));
    frames(&mut ui, 60);
    ui
}

/// A frame with the window's poll, as every wake runs it.
fn frame(ui: &mut Runtime<AppState>) {
    ui.frame(FRAME);
    ui.update_if(|s, tx| s.timeline_follow_tick(tx));
}

fn frames(ui: &mut Runtime<AppState>, n: usize) {
    for _ in 0..n {
        frame(ui);
    }
}

/// Where the rows of the history are drawn, by key.
fn rows(ui: &Runtime<AppState>) -> BTreeMap<String, f32> {
    let all = (0..200).flat_map(|n| [format!("{n:03}-ask"), format!("{n:03}-say")]);
    all.filter_map(|key| {
        let ([_, y, _, h], _) = ui.presented(&key)?;
        (y + h > 60.0 && y < 700.0).then_some((key, y))
    })
    .collect()
}

/// Streams for `n` frames; what moved, and by how much, of the rows that were in view.
fn stream(ui: &mut Runtime<AppState>, n: usize) -> f32 {
    let before = rows(ui);
    if before.is_empty() {
        return 9999.0;
    }
    let mut worst = 0.0_f32;
    for i in 0..n {
        if i % 2 == 0 {
            ui.update(|s, _| grow(s, "More words of the answer that arrive.\n\n"));
        }
        frame(ui);
        let now = rows(ui);
        for (key, y) in &before {
            let by = now.get(key).map_or(9999.0, |at| (at - y).abs());
            worst = worst.max(by);
        }
    }
    worst
}

fn wheel(ui: &mut Runtime<AppState>, x: f32, up: f32, notch: bool) {
    let mut ev = WheelEvent::new(0.0, up)
        .at(x, 300.0)
        .phase(GesturePhase::Moved);
    ev.notch = notch;
    ev.precise = !notch;
    ui.wheel_event(ev);
}

fn read_back(size: (f32, f32), turns: i64, questions: bool) {
    let mut wrong = Vec::new();
    for (up, notch) in [
        (0.3, false),
        (4.0, false),
        (30.0, false),
        (100.0, true),
        (155.0, false),
        (170.0, false),
        (400.0, true),
        (1500.0, false),
    ] {
        let mut ui = window_with(size, turns, questions);
        wheel(&mut ui, size.0 * 0.6, up, notch);
        // Text goes on arriving while the wheel turns.
        ui.update(|s, _| grow(s, "Words during the turn.\n\n"));
        frames(&mut ui, 30);
        let moved = stream(&mut ui, 40);
        let end = ui.scroll_at_bottom("timeline");
        if moved > 1.0 || end != Some(false) {
            wrong.push(format!("up {up}: moved {moved}, at the end {end:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn an_end_that_comes_to_the_reader_does_not_take_them_along() {
    let mut ui = window((1280.0, 800.0), 12);
    ui.update(|s, _| grow(s, &"A tall part that will fold.\n\n".repeat(6)));
    frames(&mut ui, 30);
    wheel(&mut ui, 700.0, 90.0, false);
    frames(&mut ui, 5);
    // The last rows fold away under the reader, as a finished tool call or thought does.
    ui.update(|s, _| {
        s.streaming.get_mut(&"zz-live".into()).expect("live").text = "Here it comes.\n\n".into()
    });
    frames(&mut ui, 5);
    let moved = stream(&mut ui, 60);
    assert!(moved < 1.0, "moved {moved}");

    // Their own way back to the end follows again.
    for _ in 0..30 {
        wheel(&mut ui, 700.0, -400.0, false);
        frame(&mut ui);
    }
    stream(&mut ui, 30);
    assert_eq!(ui.scroll_at_bottom("timeline"), Some(true));
    let moved = stream(&mut ui, 60);
    assert!(moved > 20.0, "follows: {moved}");
}

#[test]
fn reading_back_stays_put_in_a_window() {
    read_back((1280.0, 800.0), 12, true);
}

#[test]
fn reading_back_stays_put_beside_the_minimap() {
    read_back((1800.0, 800.0), 12, true);
}

/// One question, so no minimap: "Scroll to end" is all that comes over the timeline.
#[test]
fn reading_back_stays_put_in_a_subagents_thread() {
    read_back((1280.0, 800.0), 12, false);
}

#[test]
fn reading_back_stays_put_on_a_phone() {
    read_back((400.0, 800.0), 12, true);
}

#[test]
fn reading_back_stays_put_in_a_short_thread() {
    read_back((1280.0, 800.0), 2, true);
}

/// Every other way up lets go too, and the end comes back only when it was reached.
#[test]
fn keys_touch_and_jumps_let_go_of_the_end() {
    type Way = fn(&mut Runtime<AppState>);
    let ways: [(&str, Way); 4] = [
        ("page up", |ui| {
            ui.update(|s, tx| {
                s.follow.jump("timeline");
                tx.scroll_page("timeline", -1);
            });
        }),
        ("a jump to a message", |ui| {
            ui.update(|s, tx| {
                s.follow.jump("timeline");
                tx.scroll_key_to("006-ask", 24.0);
            });
        }),
        ("a finger", |ui| {
            ui.touch(1, TouchPhase::Started, 700.0, 300.0, 0.0);
            for n in 1..=12 {
                let t = f64::from(n) * FRAME;
                ui.touch(1, TouchPhase::Moved, 700.0, 300.0 + n as f32 * 10.0, t);
                frame(ui);
            }
            // Held still before it lifts, so nothing coasts on.
            ui.touch(1, TouchPhase::Moved, 700.0, 420.0, 1.0);
            ui.touch(1, TouchPhase::Ended, 700.0, 420.0, 1.2);
        }),
        ("a coasting fling", |ui| ui.fling(700.0, 300.0, 900.0)),
    ];
    let mut wrong = Vec::new();
    for (name, up) in ways {
        let mut ui = window((1280.0, 800.0), 12);
        up(&mut ui);
        frames(&mut ui, 300);
        let moved = stream(&mut ui, 40);
        if moved > 1.0 || ui.scroll_at_bottom("timeline") != Some(false) {
            wrong.push(format!("{name}: moved {moved}"));
        }
        // "Scroll to end".
        ui.update(|s, tx| {
            s.follow.follow("timeline");
            tx.scroll_to_bottom("timeline");
        });
        frames(&mut ui, 90);
        stream(&mut ui, 40);
        if ui.scroll_at_bottom("timeline") != Some(true) {
            wrong.push(format!("{name}: \"Scroll to end\" does not follow"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A thread read again, tool rows that come, grow and fold, and one opened above the end.
#[test]
fn what_happens_around_the_reader_does_not_move_them() {
    let call = |n: i64, output: Option<String>| {
        let kind = ItemKind::ToolCall {
            call_id: format!("call-{n}"),
            name: "Bash".into(),
            input: serde_json::json!({"command": format!("step {n}")}),
            output,
            is_error: false,
        };
        item(&format!("tool-{n}"), 1_000 + n, kind)
    };
    let mut ui = window((1280.0, 800.0), 12);
    wheel(&mut ui, 700.0, 60.0, false);
    frames(&mut ui, 5);
    let before = rows(&ui);
    let mut worst = 0.0_f32;
    for n in 0..24 {
        ui.update(|s, _| {
            let thread = s.thread.as_mut().expect("a thread");
            if n % 2 == 0 {
                thread.items.push(call(n / 2, None));
            } else {
                thread.items.pop();
                thread.items.push(call(n / 2, Some("a line\n".repeat(30))));
            }
            // The next read of the view is a new one.
            s.thread = s.thread.clone();
            // The live text gives way to the finished item now and then.
            if n % 6 == 5 {
                s.streaming.clear();
            } else {
                grow(s, "And on it goes.\n\n");
            }
        });
        for _ in 0..4 {
            frame(&mut ui);
            let now = rows(&ui);
            for (key, y) in &before {
                worst = worst.max(now.get(key).map_or(9999.0, |at| (at - y).abs()));
            }
        }
    }
    assert!(worst < 1.0, "moved {worst}");
}

#[test]
fn a_row_opened_at_the_end_stays_under_the_pointer() {
    let mut ui = window((1280.0, 800.0), 12);
    ui.update(|s, _| {
        let kind = ItemKind::ToolCall {
            call_id: "call".into(),
            name: "Bash".into(),
            input: serde_json::json!({"command": "list"}),
            output: Some("a line\n".repeat(60)),
            is_error: false,
        };
        let thread = s.thread.as_mut().expect("a thread");
        thread.items.push(item("tool", 1_000, kind));
        s.streaming.clear();
    });
    frames(&mut ui, 30);
    let at = |ui: &Runtime<AppState>| ui.presented("group-tool").expect("the row").0[1];
    let before = at(&ui);
    let toggle = |s: &mut AppState, tx: &mut rune::Tx| {
        s.toggle_row("tool".into(), &"turn-1".into(), tx);
    };
    ui.update(toggle);
    let mut worst = 0.0_f32;
    for _ in 0..30 {
        ui.update(|s, _| grow(s, "More.\n\n"));
        frame(&mut ui);
        worst = worst.max((at(&ui) - before).abs());
    }
    assert!(worst < 1.0, "moved {worst}");
}

/// What opens around the timeline leaves it the viewport it was.
#[test]
fn what_opens_around_the_timeline_keeps_the_readers_place() {
    type Change = fn(&mut AppState, &mut rune::Tx);
    let changes: [(&str, Change); 5] = [
        ("the sidebar", |s, _| s.sidebar_hidden = !s.sidebar_hidden),
        ("the right panel", |s, _| s.toggle_right_panel()),
        ("find", |s, tx| match s.find {
            Some(_) => s.find = None,
            None => s.open_find(tx),
        }),
        ("the terminal", |s, _| s.terminal_open = !s.terminal_open),
        ("the end of the turn", |s, _| {
            let thread = s.thread.as_mut().expect("a thread");
            thread.summary.activity = ochre_core::ThreadActivity::Idle;
        }),
    ];
    // Where the viewport is in the view: somewhere else it would be a new one.
    let place = |ui: &Runtime<AppState>| {
        let mut all = ui.elements().into_iter().map(|e| e.path);
        all.find(|path| path.ends_with("/timeline"))
    };
    let mut ui = window_with((1500.0, 800.0), 12, false);
    let before = place(&ui);
    assert!(before.is_some());
    let mut wrong = Vec::new();
    for (name, change) in changes {
        for turn in ["comes", "goes"] {
            ui.update(change);
            frames(&mut ui, 5);
            let now = place(&ui);
            if now != before {
                wrong.push(format!("{name} {turn}: {before:?}, {now:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
