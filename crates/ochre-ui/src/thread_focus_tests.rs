use super::*;
use rune::{Env, Runtime};

fn window(size: (f32, f32)) -> Runtime<AppState> {
    let state = crate::palette::tests::state_with_threads();
    let mut ui = Runtime::new(state, crate::view::view, size, Env::new(true, 1.0));
    settle(&mut ui);
    ui.update(|state, tx| {
        state.phone_tick(tx);
    });
    settle(&mut ui);
    ui
}

fn settle(ui: &mut Runtime<AppState>) {
    for i in 0..20 {
        ui.frame(f64::from(i) / 20.0);
    }
}

fn click(ui: &mut Runtime<AppState>, key: &str) {
    let [x, y, w, h] = ui.presented(key).unwrap_or_else(|| panic!("no {key}")).0;
    let (x, y) = (x + w / 3.0, y + h / 2.0);
    ui.pointer_move(x, y);
    ui.pointer_down(x, y);
    ui.pointer_up(x, y);
}

fn text(typed: &str) -> KeyEvent {
    KeyEvent {
        key: Key::Text(typed.into()),
        mods: rune::Mods::default(),
    }
}

fn typed(ui: &Runtime<AppState>) -> &str {
    &ui.state.main_composer.edit.text
}

#[test]
fn typing_right_after_a_click_on_a_thread_lands_in_the_message_box() {
    let mut ui = window((1280.0, 800.0));
    for (id, letter) in [("t1", "a"), ("t2", "b"), ("t1", "c")] {
        click(&mut ui, &format!("thread-{id}"));
        // The very next frame, with no time to settle.
        ui.frame(1.05);
        ui.key(text(letter));
        settle(&mut ui);
        assert!(typed(&ui).ends_with(letter), "{id}: {:?}", typed(&ui));
        assert!(ui.state.main_composer.edit.focused);
    }
    // The first thread kept what was typed in it, with the caret at its end.
    assert_eq!(typed(&ui), "ac");
}

#[test]
fn back_forward_a_draft_and_a_notification_focus_the_message_box() {
    let mut ui = window((1280.0, 800.0));
    type Step = (&'static str, fn(&mut AppState, &mut Tx));
    let steps: [Step; 6] = [
        ("select", |s, tx| s.select_thread("t1".into(), tx)),
        ("draft", |s, _| s.new_thread("p1".into())),
        ("another draft", |s, _| s.new_thread("p2".into())),
        ("back", |s, tx| s.go_back(tx)),
        ("forward", |s, tx| s.go_forward(tx)),
        ("notification", |s, tx| s.notify_activated("t2".into(), tx)),
    ];
    for (name, step) in steps {
        ui.update(|state, tx| {
            state.main_composer.edit.focused = false;
            tx.blur();
        });
        settle(&mut ui);
        assert!(!ui.state.main_composer.edit.focused, "{name}: before");
        ui.update(step);
        settle(&mut ui);
        assert!(ui.state.main_composer.edit.focused, "{name}");
    }
}

#[test]
fn a_palette_pick_and_a_page_left_for_a_thread_focus_the_message_box() {
    let mut ui = window((1280.0, 800.0));
    ui.update(|state, _| state.settings_open = true);
    settle(&mut ui);
    ui.update(|state, tx| {
        state.palette_open = true;
        tx.focus_when_shown("palette-input", false);
    });
    settle(&mut ui);
    ui.update(|state, tx| {
        state.close_palette(tx);
        state.select_thread("t3".into(), tx);
    });
    settle(&mut ui);
    assert!(!ui.state.settings_open && ui.state.main_composer.edit.focused);
}

#[test]
fn a_double_click_renames_and_keeps_the_keyboard_in_the_name() {
    let mut ui = window((1280.0, 800.0));
    click(&mut ui, "thread-t2");
    click(&mut ui, "thread-t2");
    settle(&mut ui);
    assert_eq!(ui.state.rename, Some("t2".into()));
    assert!(ui.state.rename_edit.focused && !ui.state.main_composer.edit.focused);
    ui.key(text("x"));
    settle(&mut ui);
    assert_eq!(typed(&ui), "");
}

#[test]
fn a_touch_screen_keeps_its_keyboard_down() {
    let mut ui = window((390.0, 800.0));
    ui.update(|state, tx| {
        state.phone.pinned = Some((true, [0.0; 4], 0.0));
        tx.blur();
    });
    settle(&mut ui);
    ui.update(|state, tx| state.select_thread("t1".into(), tx));
    settle(&mut ui);
    assert!(!ui.state.main_composer.edit.focused);
    ui.update(|state, _| state.new_thread("p1".into()));
    settle(&mut ui);
    assert!(!ui.state.main_composer.edit.focused);
}

#[test]
fn a_thread_last_used_in_its_terminal_opens_there() {
    let mut ui = window((1280.0, 800.0));
    ui.update(|state, tx| {
        for id in ["t1", "t2"] {
            let layout = state
                .terminal_layouts
                .by_thread
                .entry(id.into())
                .or_default();
            layout.add();
        }
        state.terminal_open = true;
        state.select_thread("t1".into(), tx);
        state.note_focus(Owner::Terminal("term-1".into()));
        state.select_thread("t2".into(), tx);
        state.note_focus(Owner::Composer);
    });
    let asked = |ui: &mut Runtime<AppState>, id: &str| {
        ui.update(|state, tx| state.select_thread(id.into(), tx));
        ui.state.focus_terminal_on_entry()
    };
    assert_eq!(asked(&mut ui, "t1"), Some("term-1".into()));
    assert_eq!(asked(&mut ui, "t2"), None);
    ui.update(|state, _| state.terminal_open = false);
    assert_eq!(asked(&mut ui, "t1"), None);
}

#[test]
fn the_window_coming_back_and_loose_typing_find_the_message_box() {
    let mut ui = window((1280.0, 800.0));
    ui.update(|state, tx| state.select_thread("t1".into(), tx));
    settle(&mut ui);
    let blur = |ui: &mut Runtime<AppState>| {
        ui.update(|state, tx| {
            state.main_composer.edit.focused = false;
            tx.blur();
        });
        settle(ui);
    };
    blur(&mut ui);
    ui.update(|state, tx| state.refocus_composer(tx));
    settle(&mut ui);
    assert!(ui.state.main_composer.edit.focused);

    blur(&mut ui);
    let mut taken = true;
    ui.update(|state, tx| taken = state.type_to_focus(&text("h"), tx));
    settle(&mut ui);
    assert!(taken && ui.state.main_composer.edit.focused);
    assert_eq!(typed(&ui), "h");

    // A field that has the keyboard keeps it, and a dialog keeps what is typed.
    ui.update(|_, tx| tx.focus("sidebar-search", false));
    settle(&mut ui);
    ui.update(|state, tx| {
        state.refocus_composer(tx);
        taken = state.type_to_focus(&text("i"), tx);
    });
    settle(&mut ui);
    assert!(!taken && !ui.state.main_composer.edit.focused);
    blur(&mut ui);
    ui.update(|state, tx| {
        state.palette_open = true;
        taken = state.type_to_focus(&text("i"), tx);
    });
    assert!(!taken);
}

#[test]
fn a_soft_keyboard_that_goes_away_takes_the_focus_with_it() {
    let mut ui = window((390.0, 844.0));
    ui.update(|state, tx| {
        state.select_thread("t1".into(), tx);
        tx.focus("composer", false);
    });
    settle(&mut ui);
    let mut moved = |height: f32| {
        ui.update(|state, tx| state.keyboard_moved(height, tx));
        settle(&mut ui);
        ui.state.main_composer.edit.focused
    };
    // Coming up, and changing its height (a row of suggestions), it leaves the field alone.
    assert!(moved(336.0));
    assert!(moved(290.0));
    assert!(!moved(0.0));
}

#[test]
fn the_keyboard_in_a_running_terminal_is_remembered() {
    fn only_terminal(state: &AppState, _: &mut rune::Cx<AppState>) -> rune::El {
        let look = crate::theme::look(&state.settings.appearance, true);
        crate::terminal_view::terminal_screen(state, "term-1", &look.kit)
    }
    for running in [false, true] {
        let mut state = crate::palette::tests::state_with_threads();
        state.selected = Some("t1".into());
        if running {
            state.terminal_panes.set_screen(
                "term-1".into(),
                std::sync::Arc::new(ochre_wire::Screen {
                    cols: 20,
                    rows: 1,
                    rows_cells: vec![ochre_wire::ScreenRow {
                        cells: vec![Default::default(); 20],
                    }],
                    cursor: ochre_wire::Cursor {
                        row: 0,
                        col: 0,
                        shape: ochre_wire::CursorShape::Block,
                        visible: true,
                    },
                    display_offset: 0,
                }),
            );
        }
        let env = rune::Env::new(true, 1.0);
        let mut ui = Runtime::new(state, only_terminal, (600.0, 400.0), env);
        settle(&mut ui);
        ui.update(|_, tx| tx.focus(crate::terminals::input_key("term-1"), false));
        settle(&mut ui);
        let owner = ui.state.extra.focus_owners.get(&"t1".into());
        assert_eq!(owner, Some(&Owner::Terminal("term-1".into())), "{running}");
    }
}

/// Opens `t1` with a question that has two options.
fn ask(ui: &mut Runtime<AppState>) {
    ui.update(|state, _| {
        let question = |text: &str| ochre_core::Question {
            question: text.into(),
            header: String::new(),
            options: vec![
                ochre_core::QuestionOption {
                    label: "Red".into(),
                    description: String::new(),
                },
                ochre_core::QuestionOption {
                    label: "Blue".into(),
                    description: String::new(),
                },
            ],
            multi_select: false,
            initial_answer: None,
            min_selections: None,
        };
        let thread = state.thread.as_mut().expect("a thread");
        thread.requests = vec![ochre_core::Request {
            id: "q1".into(),
            thread_id: thread.summary.thread.id.clone(),
            turn_id: "turn".into(),
            native_id: String::new(),
            kind: ochre_core::RequestKind::Questions {
                questions: vec![question("Which color?"), question("And then?")],
            },
            created_at: 0,
            decision: None,
        }];
    });
}

/// [`settle`] with the window's poll.
fn poll(ui: &mut Runtime<AppState>) {
    for _ in 0..3 {
        settle(ui);
        ui.update_if(|state, tx| state.question_wait_tick(tx));
    }
    settle(ui);
}

fn enter(ui: &mut Runtime<AppState>) {
    ui.key(KeyEvent {
        key: Key::Enter,
        mods: rune::Mods::default(),
    });
    poll(ui);
}

#[test]
fn the_message_box_takes_the_answer_while_a_question_waits() {
    let mut ui = window((1280.0, 800.0));
    ui.update(|state, tx| {
        let summary = state.threads.iter().find(|s| s.thread.id.as_str() == "t1");
        let summary = summary.expect("a thread").clone();
        state.selected = Some("t1".into());
        state.thread = Some(ochre_wire::ThreadView {
            summary,
            turns: Vec::new(),
            items: Vec::new(),
            requests: Vec::new(),
        });
        tx.focus("composer", false);
    });
    poll(&mut ui);
    ui.key(text("draft"));
    poll(&mut ui);
    let answer = |ui: &Runtime<AppState>, question: &str| {
        let key = AppState::answer_key(&"q1".into(), question);
        ui.state
            .question_answers
            .get(&key)
            .map(|e| e.text.clone())
            .unwrap_or_default()
    };

    // It arrives in the middle of a message: what is typed next still belongs to that.
    ask(&mut ui);
    poll(&mut ui);
    assert!(ui.presented("question-next").is_none());
    ui.key(text("s"));
    poll(&mut ui);
    assert_eq!(typed(&ui), "drafts");

    // After a pause the box is the answer's, with the keyboard, and nothing else can be sent.
    ui.state.main_composer.typed = None;
    ui.update(|_, _| {});
    poll(&mut ui);
    assert!(ui.presented("question-next").is_some());
    assert!(ui.presented("composer-send").is_none());
    ui.key(text("green"));
    poll(&mut ui);
    assert_eq!(answer(&ui, "Which color?"), "green");
    assert_eq!(typed(&ui), "drafts");
    enter(&mut ui);
    ui.key(text("stop"));
    poll(&mut ui);
    assert_eq!(answer(&ui, "And then?"), "stop");

    // Hiding the options does not bring the message back.
    click(&mut ui, "question-header-q1");
    poll(&mut ui);
    assert!(ui.presented("question-next").is_some());

    ui.update(|_, tx| tx.focus("composer", false));
    poll(&mut ui);

    // Sent: the draft is back and takes the keys again.
    enter(&mut ui);
    assert_eq!(answer(&ui, "Which color?"), "");
    ui.update(|state, _| state.thread.as_mut().expect("a thread").requests.clear());
    poll(&mut ui);
    ui.key(text("!"));
    poll(&mut ui);
    assert_eq!(typed(&ui), "drafts!");
}
