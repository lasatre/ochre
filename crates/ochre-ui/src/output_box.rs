//! A box of code or output that is never taller than its limit: what does not fit scrolls inside.

use rune::{El, ScrollSpec, col, text};
use rune_kit::{Kit, ScrollBar as _};

/// T3's `max-h-80`, of a tool call's input and output.
pub(crate) const TOOL: f32 = 320.0;
/// T3's `max-h-40`, of what an approval asks for: its buttons stay in view.
pub(crate) const APPROVAL: f32 = 160.0;

/// `source` in a frame of its own. `live` output shows its end while it grows.
pub(crate) fn output_box(key: &str, source: &str, max_h: f32, live: bool, kit: &Kit) -> El {
    framed(
        key,
        max_h,
        live,
        text(source.to_owned())
            .font(kit.ty.mono)
            .color(kit.c.text_muted)
            .selectable(true)
            .wrap()
            .wrap_anywhere(),
        kit,
    )
}

fn framed(key: &str, max_h: f32, live: bool, content: El, kit: &Kit) -> El {
    let viewport = col()
        .key(format!("{key}-output"))
        .w_full()
        .max_h(max_h)
        .scroll(ScrollSpec { stick_bottom: live })
        .child(col().w_full().padding(10.0).child(content));
    col()
        .w_full()
        .radius(kit.radius.md)
        .clip_rounded(kit.radius.md)
        .fill(kit.c.layer_01)
        .border(1.0, kit.c.border_muted)
        .child(crate::timeline_follow::inner(viewport).scroll_bar(kit))
}

#[cfg(test)]
mod tests {
    use crate::app::AppState;
    use crate::view::tests::{item, turn};
    use ochre_core::{Item, ItemKind};
    use rune::Runtime;

    fn call(id: &str, at: i64, input: serde_json::Value, output: &str, is_error: bool) -> Item {
        let kind = ItemKind::ToolCall {
            call_id: format!("call-{id}"),
            name: "Bash".into(),
            input,
            output: Some(output.into()),
            is_error,
        };
        item(id, at, kind)
    }

    fn window(size: (f32, f32), items: Vec<Item>, open: &[&str]) -> Runtime<AppState> {
        let mut state = crate::palette::tests::state_with_threads();
        let mut running = turn(ochre_core::TurnStatus::Running);
        running.ended_at = None;
        let mut summary = state.threads[0].clone();
        summary.activity = ochre_core::ThreadActivity::Running;
        state.selected = Some(summary.thread.id.clone());
        state.thread = Some(ochre_wire::ThreadView {
            summary,
            turns: vec![running],
            items,
            requests: Vec::new(),
        });
        state.phone.started = true;
        state.expanded.extend(open.iter().map(|k| (*k).to_owned()));
        let mut ui = Runtime::new(state, crate::view::view, size, rune::Env::new(false, 1.0));
        for _ in 0..30 {
            ui.frame(1.0 / 60.0);
        }
        ui
    }

    fn say(id: &str, at: i64) -> Item {
        let text = "The next answer.".into();
        item(id, at, ItemKind::AssistantText { text })
    }

    #[test]
    fn long_output_stays_in_its_box_and_scrolls_there() {
        let long = serde_json::json!({"command": "list"});
        let unbroken = serde_json::json!({"command": "x".repeat(6_000)});
        let object = serde_json::json!({"lines": vec!["a value"; 200]});
        let lines = "a line of output\n".repeat(400);
        let cases = [
            ("output", long.clone(), lines.as_str(), false),
            ("error", long, lines.as_str(), true),
            ("one long word", unbroken, "", false),
            ("input", object, "", false),
        ];
        for size in [(1280.0, 900.0), (400.0, 900.0)] {
            for (name, input, output, is_error) in &cases {
                for grouped in [false, true] {
                    let mut items = vec![call("a", 1, input.clone(), output, *is_error)];
                    if grouped {
                        items.push(call("b", 2, serde_json::json!({}), "", false));
                    }
                    items.push(say("next", 9));
                    let mut ui = window(size, items, &["a", "group-a"]);
                    let what = format!("{name}, {size:?}, grouped {grouped}");
                    let shown = |ui: &Runtime<AppState>, key: &str| {
                        ui.presented(key)
                            .unwrap_or_else(|| panic!("{what}: {key}"))
                            .0
                    };
                    let [x, y, w, h] = shown(&ui, "a-output");
                    assert!((319.0..=321.0).contains(&h), "{what}: {h} tall");
                    let next = shown(&ui, "next");
                    assert!(next[1] >= y + h, "{what}: {next:?} under {y} + {h}");
                    assert!(x >= 0.0 && x + w <= size.0, "{what}: {x} + {w}");
                    // A wheel over it moves what is inside, and the timeline not at all.
                    ui.wheel(x + 40.0, y + 60.0, -120.0);
                    for _ in 0..30 {
                        ui.frame(1.0 / 60.0);
                    }
                    assert_eq!(shown(&ui, "a-output")[1], y, "{what}");
                    assert_eq!(ui.scroll_at_bottom("a-output"), Some(false), "{what}");
                }
            }
        }
    }

    #[test]
    fn long_queued_messages_leave_the_chat_and_the_text_box_in_view() {
        let long = "a line of a long message\n".repeat(300);
        for size in [(1280.0, 900.0), (1280.0, 500.0), (400.0, 800.0)] {
            for count in [1, 3] {
                let history = (0..60).map(|n| say(&format!("say-{n}"), n)).collect();
                let mut ui = window(size, history, &[]);
                let text = long.clone();
                ui.update(move |state, _| {
                    let thread = state.thread.as_mut().expect("a thread");
                    for n in 0..count {
                        let mut waits = turn(ochre_core::TurnStatus::Queued);
                        waits.id = format!("waits-{n}").as_str().into();
                        waits.waiting = true;
                        waits.ended_at = None;
                        let kind = ItemKind::UserMessage { text: text.clone() };
                        let mut message = item(&format!("message-{n}"), 100 + n, kind);
                        message.turn_id = waits.id.clone();
                        thread.turns.push(waits);
                        thread.items.push(message);
                    }
                });
                for _ in 0..30 {
                    ui.frame(1.0 / 60.0);
                }
                let what = format!("{size:?}, {count} queued");
                let shown = |ui: &Runtime<AppState>, key: &str| {
                    ui.presented(key)
                        .unwrap_or_else(|| panic!("{what}: {key}"))
                        .0
                };
                let field = shown(&ui, "composer");
                assert!(field[1] + field[3] <= size.1, "{what}: {field:?}");
                let chat = shown(&ui, "timeline");
                assert!(chat[3] >= size.1 * 0.25, "{what}: {chat:?}");
                // They end the chat, and the reader scrolls past them to what came before.
                assert_eq!(ui.scroll_at_bottom("timeline"), Some(true), "{what}");
                let last = format!("queued-waits-{}", count - 1);
                let end = shown(&ui, &last);
                let end = end[1] + end[3];
                assert!(
                    end <= chat[1] + chat[3] + 1.0 && end > chat[1],
                    "{what}: {end}"
                );
                let working = ui.presented("working-row").is_some();
                assert!(!working || end > shown(&ui, "working-row")[1], "{what}");
                for _ in 0..200 {
                    ui.wheel(chat[0] + chat[2] / 2.0, chat[1] + chat[3] / 2.0, 1_200.0);
                    ui.frame(1.0 / 60.0);
                }
                assert_eq!(ui.scroll_at_bottom("timeline"), Some(false), "{what}");
                assert!(ui.presented("say-0").is_some(), "{what}: the first reply");
                assert_eq!(shown(&ui, "composer"), field, "{what}: the text box stays");
            }
        }
    }

    #[test]
    fn short_output_is_as_tall_as_it_is() {
        let input = serde_json::json!({"command": "list"});
        let ui = window(
            (1280.0, 900.0),
            vec![call("a", 1, input, "one", false), say("next", 9)],
            &["a"],
        );
        let h = ui.presented("a-output").expect("the box").0[3];
        assert!((40.0..100.0).contains(&h), "{h}");
    }

    #[test]
    fn a_thought_shows_its_beginning_and_opens_in_place() {
        let thought = "**Reading the plan**\n\n".to_owned() + &"I look at every part. ".repeat(60);
        let think = |id: &str, at, text: &str| {
            let text = text.to_owned();
            item(id, at, ItemKind::Reasoning { text })
        };
        for size in [(1280.0, 900.0), (400.0, 900.0)] {
            let items = vec![
                think("a", 1, &thought),
                say("between", 5),
                think("b", 6, "  "),
                say("next", 9),
            ];
            let closed = window(size, items.clone(), &[]);
            let shown = |ui: &Runtime<AppState>, key: &str| {
                let row = ui.presented(key);
                row.unwrap_or_else(|| panic!("{size:?}: {key}")).0
            };
            assert_eq!(shown(&closed, "a-toggle")[3], 24.0);
            let line = closed
                .elements()
                .into_iter()
                .find(|e| e.path.contains("a-toggle") && e.text.is_some())
                .and_then(|e| e.text)
                .expect("the line");
            assert!(line.starts_with("Reading the plan I look at"), "{line}");
            assert!(closed.presented("b-toggle").is_none(), "nothing to open");

            let open = window(size, items, &["a"]);
            assert!(open.presented("a-output").is_none(), "no box");
            let (before, after) = (shown(&closed, "between"), shown(&open, "between"));
            let top = shown(&open, "a-toggle")[1];
            assert!(
                after[1] - top > 60.0,
                "all of it shows: {before:?} {after:?}"
            );
        }
    }
}
