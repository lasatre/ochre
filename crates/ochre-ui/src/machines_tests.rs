#![allow(clippy::unwrap_used, reason = "tests")]

use super::*;
use crate::fake_host::FakeHost;
use crate::platform::recorder::Recorder;
use crate::view::tests::{item, turn};
use crate::voice_ui::Target;
use ochre_client::Link;
use ochre_client::ssh::{Kind, Question, Told};
use ochre_core::ItemKind;
use ochre_core::time::Instant;
use ochre_wire::settings::Settings;
use ochre_wire::{ServerMessage, ShellState, Slices, ThreadView};
use rune::{Env, GesturePhase, Key, KeyEvent, Runtime, WheelEvent};
use std::sync::Mutex;
use tokio::sync::{mpsc, watch};

const KEY: &str = "7f3c7b0a-52a4-4a3e-9d53-0d1f5a6b7c01";

pub(crate) fn there() -> Place {
    Some(MachineKey::try_from(KEY.to_owned()).unwrap())
}

/// A host whose thread `t1` has a long history told in `voice`, and `t2` none.
pub(crate) fn host(voice: &str, settings: Settings) -> FakeHost {
    let project = crate::palette::tests::project("p1", voice);
    let threads: Vec<_> = [("t1", 20), ("t2", 10)]
        .map(|(id, at)| {
            crate::palette::tests::summary(id, &format!("{voice} {id}"), &project.id, at)
        })
        .into();
    let (mut items, mut turns) = (Vec::new(), Vec::new());
    for n in 0..30_i64 {
        let ask = ItemKind::UserMessage {
            text: format!("{voice} asks {n}"),
        };
        let mut exchange = turn(ochre_core::TurnStatus::Completed);
        exchange.id = format!("turn-{n:03}").as_str().into();
        exchange.thread_id = "t1".into();
        exchange.created_at = n * 10;
        let mut said = |mut item: ochre_core::Item| {
            item.thread_id = "t1".into();
            item.turn_id = exchange.id.clone();
            items.push(item);
        };
        said(item(&format!("{n:03}-ask"), n * 10, ask));
        let text = "A line of words. ".repeat(20 + (n as usize % 5) * 40);
        let say = ItemKind::AssistantText { text };
        said(item(&format!("{n:03}-say"), n * 10 + 1, say));
        turns.push(exchange);
    }
    let view = |summary: &ochre_wire::ThreadSummary, turns, items| ThreadView {
        summary: summary.clone(),
        turns,
        items,
        requests: Vec::new(),
    };
    FakeHost {
        slices: Slices {
            settings: Some(settings),
            ..Slices::default()
        },
        threads: vec![
            view(&threads[0], turns, items),
            view(&threads[1], Vec::new(), Vec::new()),
        ],
        shell: Some(ShellState {
            projects: vec![project],
            threads,
        }),
        ..FakeHost::default()
    }
}

pub(crate) struct Window {
    pub(crate) ui: Runtime<AppState>,
    clock: f64,
    pub(crate) here: FakeHost,
    pub(crate) garage: FakeHost,
    /// The other machine's end of its link.
    link: Arc<Mutex<Option<Wire>>>,
}

#[derive(Clone)]
struct Wire {
    connection: watch::Sender<ConnectionState>,
    outgoing: mpsc::Sender<ServerMessage>,
    retry: Arc<tokio::sync::Notify>,
}

/// The thread in front has all of what was said in it.
fn has_history(state: &AppState) -> bool {
    state
        .thread
        .as_ref()
        .is_some_and(|t| t.turns.len() == 30 && t.items.len() == 60)
}

pub(crate) fn offline() -> ConnectionState {
    ConnectionState::Reconnecting {
        attempt: 3,
        error: "no route".into(),
    }
}

/// A window on this computer that is paired with one other, which has answered.
pub(crate) fn window() -> Window {
    let mut window = window_at(ConnectionState::Connected);
    window.until("the other machine", |s| {
        s.fleet
            .as_ref()
            .and_then(|f| f.parked(&there()))
            .is_some_and(|other| other.threads.len() == 2)
    });
    window.settle();
    window
}

/// The same with the other machine's link at `start`; one that is not connected says nothing.
fn window_at(start: ConnectionState) -> Window {
    let mut own = Settings::default();
    own.voice.destination = ochre_wire::voice::Destination::Local;
    let there = host("There", Settings::default());
    window_of(start, &[KEY], host("Here", own), there)
}

/// A window on `here` that is paired with machines of these `keys`, each one like `garage`.
pub(crate) fn window_of(
    start: ConnectionState,
    keys: &[&str],
    here: FakeHost,
    garage: FakeHost,
) -> Window {
    let rt = crate::test_home::keep(tokio::runtime::Runtime::new().unwrap());
    let home = crate::test_home::new("machines");
    let machines = keys.len();
    let machine = |key: &&str| {
        serde_json::json!({
            "key": key, "label": "Garage", "address": "https://garage.test", "home_id": key,
        })
    };
    let list = serde_json::json!({
        "machines": keys.iter().map(machine).collect::<Vec<_>>(),
    });
    std::fs::write(home.join("machines.json"), list.to_string()).unwrap();

    let connect = {
        let rt = rt.clone();
        move |host: FakeHost, start: ConnectionState| {
            let (link, end) = Link::pair_at(start);
            let wire = Wire {
                connection: end.connection.clone(),
                outgoing: end.outgoing.clone(),
                retry: end.retry.clone(),
            };
            rt.spawn(host.serve(end));
            (Client::over(link, &rt), wire)
        }
    };
    let (client, _) = connect(here.clone(), ConnectionState::Connected);
    rt.block_on(client.refresh());
    let platform = Arc::new(Recorder::new());
    let mut state = AppState::new(client, platform);
    state.rt = Some(rt);
    let wire = Arc::new(Mutex::new(None));
    state.attach_machines(OtherMachines::with_connect(Machines::of(&home), {
        let (garage, wire) = (garage.clone(), wire.clone());
        Arc::new(move |_| {
            let (client, end) = connect(garage.clone(), start.clone());
            *wire.lock().unwrap() = Some(end);
            client
        })
    }));
    let mut ui = Runtime::new(
        state,
        crate::view::view,
        (1280.0, 800.0),
        Env::new(true, 1.0),
    );
    ui.on_key = Some(AppState::handle_global_key);
    ui.use_clipboard(&rune::clipboard::memory());
    ui.update(|state, _| state.setup(Arc::new(|| {})));
    let mut window = Window {
        ui,
        clock: 0.0,
        here,
        garage,
        link: wire,
    };
    window.until("the other machine's state", |s| {
        s.fleet.as_ref().is_some_and(|f| f.parked.len() == machines)
    });
    window.until("this computer's thread", |s| s.thread.is_some());
    window.ui.update(|state, tx| state.focus_thread(tx));
    window.until("its history", has_history);
    window.settle();
    window
}

impl Window {
    pub(crate) fn frame(&mut self) {
        self.clock += 1.0 / 60.0;
        let clock = self.clock;
        self.ui.update_if(|state, tx| state.poll(clock, tx));
        self.ui.frame(1.0 / 60.0);
    }

    pub(crate) fn settle(&mut self) {
        for _ in 0..40 {
            self.frame();
        }
    }

    #[track_caller]
    pub(crate) fn until(&mut self, what: &str, done: impl Fn(&AppState) -> bool) {
        let limit = Instant::now() + Duration::from_secs(10);
        while !done(&self.ui.state) {
            assert!(Instant::now() < limit, "never: {what}");
            std::thread::sleep(Duration::from_millis(5));
            self.frame();
        }
    }

    pub(crate) fn go(&mut self, place: &Place) {
        let place = place.clone();
        self.ui.update(move |state, tx| {
            assert!(state.bring_forward(&place, tx));
        });
        self.until("the thread in front", has_history);
        self.settle();
    }

    /// Changes the other machine's link, as its transport would.
    pub(crate) fn link_is(&mut self, state: ConnectionState) {
        let wire = self.link.lock().unwrap().clone().unwrap();
        let back = state.is_connected();
        wire.connection.send_replace(state);
        if back {
            self.say(FakeHost::hello());
        }
        std::thread::sleep(Duration::from_millis(60));
        self.settle();
    }

    pub(crate) fn say(&self, message: ServerMessage) {
        let wire = self.link.lock().unwrap().clone().unwrap();
        wire.outgoing.try_send(message).unwrap();
    }

    pub(crate) fn send(&mut self, text: &str) {
        self.type_text(text);
        self.ui.update(|state, _| state.send_composer());
    }

    pub(crate) fn click(&mut self, key: &str) {
        let ([x, y, w, h], _) = self.ui.presented(key).unwrap_or_else(|| panic!("no {key}"));
        self.ui.pointer_down(x + w / 2.0, y + h / 2.0);
        self.ui.pointer_up(x + w / 2.0, y + h / 2.0);
        self.settle();
    }

    pub(crate) fn shows(&self, words: &str) -> bool {
        format!("{:?}", self.ui.elements()).contains(words)
    }

    pub(crate) fn type_text(&mut self, text: &str) {
        for letter in text.chars() {
            self.ui.key(KeyEvent {
                key: Key::Text(letter.to_string()),
                mods: rune::Mods::default(),
            });
        }
        self.settle();
    }

    fn paste(&mut self, text: &str) {
        self.ui.key(KeyEvent {
            key: Key::Text(text.to_owned()),
            mods: rune::Mods::default(),
        });
        self.settle();
    }

    pub(crate) fn typed(&self) -> &str {
        &self.ui.state.main_composer.edit.text
    }

    /// The first row of the history that is in view, and where.
    fn row(&self) -> (String, f32) {
        let keys = (0..30).flat_map(|n| [format!("{n:03}-ask"), format!("{n:03}-say")]);
        let mut rows = keys.filter_map(|key| {
            let ([_, y, _, h], _) = self.ui.presented(&key)?;
            (y + h > 80.0 && y < 700.0).then_some((key, y))
        });
        rows.next()
            .unwrap_or_else(|| panic!("no row in {:?}", self.ui.elements()))
    }

    fn scroll_up(&mut self, by: f32) {
        for _ in 0..8 {
            let mut wheel = WheelEvent::new(0.0, by / 8.0)
                .at(700.0, 300.0)
                .phase(GesturePhase::Moved);
            wheel.precise = true;
            self.ui.wheel_event(wheel);
            self.frame();
        }
        self.settle();
    }

    /// The path of the element that has the keyboard.
    pub(crate) fn focus(&self) -> String {
        let elements = self.ui.elements();
        let focused = elements.iter().find(|e| e.focused);
        focused
            .expect("something has the keyboard")
            .path
            .to_string()
    }

    fn parked(&self, place: &Place) -> &AppState {
        self.ui.state.fleet.as_ref().unwrap().parked(place).unwrap()
    }
}

#[test]
fn each_machine_keeps_its_draft_its_focus_and_its_place_in_the_thread() {
    let mut w = window();
    w.type_text("here");
    assert_eq!(w.typed(), "here");
    w.scroll_up(1500.0);
    let here = w.row();

    w.go(&there());
    assert_eq!(
        w.ui.state.thread.as_ref().unwrap().summary.thread.title,
        "There t1"
    );
    // Never seen before: at the end of its thread, ready to type in.
    assert_ne!(w.row(), here);
    let end = w.row();
    w.type_text("there");
    assert_eq!(w.typed(), "there");
    assert_eq!(w.parked(&None).main_composer.edit.text, "here");
    assert!(!w.parked(&None).main_composer.edit.focused);

    w.go(&None);
    let (row, y) = w.row();
    assert_eq!(row, here.0);
    assert!((y - here.1).abs() < 1.0, "{y} was {}", here.1);
    w.type_text("!");
    assert_eq!(w.typed(), "here!");

    w.go(&there());
    assert_eq!(w.row(), end, "still at its end");
    assert_eq!(w.typed(), "there");
}

#[test]
fn a_menu_closes_and_answers_the_machine_it_was_opened_on() {
    let mut w = window();
    w.ui.update(|state, tx| {
        let menu = rune::PopupMenu::new().item(rune::PopupItem::new("one", "One"));
        state.show_menu(tx, menu, (300.0, 300.0), |state, picked, _| {
            assert_eq!(picked, None);
            state.toast("closed", None, true, Default::default());
        });
    });
    w.settle();
    assert!(w.ui.presented("menu-item-one").is_some());
    w.go(&there());
    assert!(w.ui.presented("menu-item-one").is_none());
    assert!(w.ui.state.toasts.is_empty());
    assert_eq!(w.parked(&None).toasts.len(), 1);
}

#[test]
fn keys_meant_for_a_terminal_do_not_reach_another_machine() {
    let mut w = window();
    w.ui.update(|state, tx| {
        state
            .terminal_layouts
            .by_thread
            .entry("t1".into())
            .or_default()
            .add();
        state.terminal_open = true;
        let id = state.active_terminal_id().unwrap();
        tx.focus_when_shown(crate::terminals::input_key(&id), false);
    });
    w.settle();
    let terminal = w.focus();
    assert!(terminal.contains("terminal"), "{terminal}");
    w.go(&there());
    let there_focus = w.focus();
    assert!(there_focus.contains("composer"), "{there_focus}");
    w.type_text("ls");
    assert_eq!(w.typed(), "ls");
    w.go(&None);
    assert_eq!(w.focus(), terminal);
}

#[test]
fn what_was_dictated_lands_in_the_draft_it_was_said_for() {
    let mut w = window();
    w.ui.update(|state, tx| state.voice_start(Target::Composer(None), tx));
    w.until("recording", |s| s.voice.since.is_some());
    w.go(&there());
    w.until("the transcript", |s| {
        let here = s.fleet.as_ref().unwrap().parked(&None).unwrap();
        here.main_composer.edit.text.contains("heard")
    });
    assert_eq!(w.typed(), "");
    assert!(!w.ui.state.voice.active());
}

#[test]
fn an_answer_that_comes_after_a_switch_goes_to_who_asked() {
    let mut w = window();
    let answer = for_here(|state: &mut AppState, said: &str, _| {
        state.toast(said, None, true, Default::default());
    });
    w.go(&there());
    w.ui.update(|state, tx| answer(state, "picked", tx));
    assert!(w.ui.state.toasts.is_empty());
    assert_eq!(w.parked(&None).toasts[0].title, "picked");
}

#[test]
fn a_parked_machine_cannot_take_the_window() {
    let mut w = window();
    let sender = w.parked(&there()).sender.clone();
    sender
        .send(Incoming::Update(ochre_wire::Update::PromptLink))
        .unwrap();
    w.settle();
    assert_eq!(w.ui.state.place, None);
}

#[test]
fn what_was_asked_for_the_clipboard_is_dropped_at_a_switch() {
    let mut w = window();
    w.ui.state.ask_while_here(async {}, |state, _, ()| {
        state.toast("kept", None, true, Default::default());
    });
    w.settle();
    assert_eq!(w.ui.state.toasts.len(), 1);
    w.ui.state.ask_while_here(
        async { tokio::time::sleep(std::time::Duration::from_millis(50)).await },
        |state, _, ()| state.toast("late", None, true, Default::default()),
    );
    w.go(&there());
    std::thread::sleep(std::time::Duration::from_millis(100));
    w.go(&None);
    w.settle();
    assert!(w.ui.state.toasts.iter().all(|toast| toast.title != "late"));
}

#[test]
fn a_message_sent_while_the_machine_is_away_waits_and_leaves_once() {
    let mut w = window();
    w.go(&there());
    w.link_is(offline());
    w.send("hold on");
    w.settle();
    assert_eq!(w.typed(), "", "the composer is free again");
    assert!(w.garage.asked_for("send").is_empty());
    // It waits for its machine, whatever is in front.
    w.go(&None);
    w.type_text("mine");
    w.link_is(ConnectionState::Connected);
    let garage = w.garage.clone();
    w.until("the message", |_| garage.was_asked("send"));
    w.settle();
    assert_eq!(w.garage.asked_for("send").len(), 1, "once, never twice");
    assert!(
        w.here.asked_for("send").is_empty(),
        "and only to its own machine"
    );
    assert_eq!(w.typed(), "mine");
    assert_eq!(w.parked(&there()).main_composer.edit.text, "");
    assert!(w.ui.state.toasts.is_empty());
}

#[test]
fn a_message_that_waited_in_vain_is_a_draft_again_on_its_own_machine() {
    let mut w = window();
    w.go(&there());
    w.link_is(offline());
    w.send("nobody home");
    w.go(&None);
    // It will not come back by itself, so waiting is over.
    w.link_is(ConnectionState::Incompatible { host: 1, client: 2 });
    w.until("the draft", |s| {
        let other = s.fleet.as_ref().unwrap().parked(&there()).unwrap();
        other.main_composer.edit.text == "nobody home"
    });
    assert_eq!(w.typed(), "");
    assert!(w.garage.asked_for("send").is_empty());
}

#[test]
fn a_message_sent_just_before_a_switch_goes_to_the_machine_it_was_written_on() {
    let mut w = window();
    w.type_text("stays");
    w.go(&there());
    w.send("goes there");
    w.ui.update(|state, tx| assert!(state.bring_forward(&None, tx)));
    let garage = w.garage.clone();
    w.until("the message", |_| garage.was_asked("send"));
    w.settle();
    assert_eq!(w.garage.asked_for("send").len(), 1);
    assert!(w.here.asked_for("send").is_empty());
    assert_eq!(w.typed(), "stays");
}

#[test]
fn a_machine_that_is_asleep_holds_nothing_up() {
    let began = Instant::now();
    let mut w = window_at(ConnectionState::Connecting);
    w.ui.update(|state, tx| assert!(state.bring_forward(&there(), tx)));
    w.frame();
    w.ui.update(|state, tx| assert!(state.bring_forward(&None, tx)));
    w.until("this computer's thread", |s| s.thread.is_some());
    assert!(
        began.elapsed() < Duration::from_secs(8),
        "{:?}",
        began.elapsed()
    );

    w.ui.update(|state, tx| assert!(state.bring_forward(&there(), tx)));
    w.link_is(offline());
    std::thread::sleep(Duration::from_millis(700));
    w.settle();
    assert!(w.shows("Garage is offline"));
    assert!(w.shows("Garage does not answer.") && !w.shows("No projects yet"));

    // Its data was reset, or something else has the address now.
    w.link_is(ConnectionState::Reconnecting {
        attempt: 1,
        error: "another Ochre answered at this address".into(),
    });
    assert!(w.shows("Another Ochre answers") && !w.shows("Garage is offline"));
    assert!(w.shows("Remove Garage here and pair it again."));
}

#[test]
fn a_thread_never_opened_here_does_not_load_for_ever_while_its_machine_is_away() {
    let mut w = window();
    w.go(&there());
    w.link_is(offline());
    std::thread::sleep(Duration::from_millis(700));
    w.click(&format!("thread-t2@{KEY}"));
    assert!(w.ui.presented("thread-load-away").is_some());
    assert!(!w.shows("Loading messages..."));
}

#[test]
fn coming_back_to_the_window_tries_a_machine_that_is_away_again_at_once() {
    let mut w = window();
    let retry = w.link.lock().unwrap().clone().unwrap().retry;
    let rt = w.ui.state.rt.clone().unwrap();
    let nudged = |state: &AppState| {
        state.machines_nudge();
        let asked =
            async { tokio::time::timeout(Duration::from_millis(50), retry.notified()).await };
        rt.block_on(asked).is_ok()
    };
    assert!(!nudged(&w.ui.state), "it is there");
    w.link_is(offline());
    assert!(nudged(&w.ui.state), "parked");
    w.ui.update(|state, tx| assert!(state.bring_forward(&there(), tx)));
    let _ = nudged(&w.ui.state);
    assert!(nudged(&w.ui.state), "in front");
}

#[test]
fn a_machine_that_ended_the_pairing_shows_nothing_of_it_and_can_be_left() {
    let mut w = window();
    w.go(&there());
    assert!(w.shows("There asks"));
    w.ui.state.client.forget();
    w.link_is(ConnectionState::Refused("gone".into()));
    assert!(w.shows("Garage is not paired any more"));
    assert!(!w.shows("There asks") && !w.shows("There t1"));
    w.click("machine-ended-pair");
    assert!(w.ui.presented("machine-code").is_some());
    w.ui.update(|state, _| state.machines_ui.pair = Default::default());
    w.settle();

    // The sidebar goes on listing the others.
    w.click("thread-t1");
    assert_eq!(w.ui.state.place, None);
    assert!(w.shows("Here asks"));
}

#[test]
fn the_composer_says_where_a_thread_runs() {
    let mut w = window();
    assert!(w.ui.presented("composer-machine").is_none());
    w.go(&there());
    assert!(w.shows("Runs on Garage"));
    // A thread stays where it runs.
    w.click("composer-machine");
    assert!(w.ui.state.open_menu().is_none());
}

#[test]
fn a_machine_that_leaves_the_list_gives_the_window_back() {
    let mut w = window();
    w.go(&there());
    w.ui.update(|state, tx| state.machines_listed(Vec::new(), &mut HashMap::new(), tx));
    w.settle();
    assert_eq!(w.ui.state.place, None);
    assert!(!w.shows("There t1") && w.shows("Here t1"));
    assert!(!w.ui.state.bring_forward(&there(), &mut Tx::default()));
}

#[test]
fn a_pasted_link_fills_both_fields_and_a_bad_one_is_explained() {
    let mut w = window();
    w.ui.update(|state, tx| state.open_pairing(None, tx));
    w.settle();
    let field = w.focus();
    assert!(field.contains("machine-host"), "{field}");
    let filled = |w: &Window| {
        let pair = &w.ui.state.machines_ui.pair;
        (pair.host.text.clone(), pair.code.text.clone())
    };
    w.type_text("https://shed.test/pair#ab");
    assert_eq!(filled(&w).1, "", "typed by hand, it may go on");
    w.ui.update(|state, _| state.machines_ui.pair.host.replace_text(""));
    w.type_text("x");
    w.paste("https://shed.test/pair#abc-1");
    assert_eq!(filled(&w), ("xhttps://shed.test".into(), "abc-1".into()));

    w.ui.update(|state, _| {
        state
            .machines_ui
            .pair
            .host
            .replace_text("https://shed.test");
        state.machines_ui.pair.code.replace_text("");
        state.pair_now();
    });
    w.settle();
    assert!(w.shows("Enter the pairing code."));
    w.click("machine-cancel");
    assert!(w.ui.presented("machine-host").is_none());
}

#[test]
fn a_host_for_ssh_is_checked_before_anything_starts() {
    let mut w = window();
    w.ui.update(|state, tx| state.open_pairing(None, tx));
    w.settle();
    w.click("machine-mode-ssh");
    assert!(w.focus().contains("machine-ssh-host"), "{}", w.focus());
    assert!(w.ui.presented("machine-code").is_none());
    w.type_text("-x@shed");
    w.click("machine-pair");
    assert!(w.shows("This is not a host."));
    w.ui.update(|state, _| state.machines_ui.pair.ssh.host.replace_text("shed:0"));
    w.click("machine-pair");
    assert!(w.shows("SSH port must be between 1 and 65535."));
    // This list has no `ssh` to go through.
    w.ui.update(|state, _| state.machines_ui.pair.ssh.host.replace_text("shed"));
    w.click("machine-pair");
    w.until("told", |s| s.machines_ui.pair.problem.is_some());
    assert!(w.shows("This computer has no ssh program."));
    w.click("machine-cancel");
    assert!(w.ui.presented("machine-ssh-host").is_none());
}

#[test]
fn ssh_asks_in_the_window_and_gets_what_was_typed_or_nothing() {
    let mut w = window();
    let ask = |w: &mut Window, kind, text: &str, again| {
        let (question, answer) = Question::new("me@shed".to_owned(), kind, text.to_owned(), again);
        let id = question.id;
        w.ui.update(|state, tx| state.ssh_tells(Told::Asks(question), tx));
        w.settle();
        (id, answer)
    };
    let over = |w: &mut Window, id| {
        w.ui.update(|state, tx| state.ssh_tells(Told::Over(id), tx));
        w.settle();
    };
    let rt = tokio::runtime::Runtime::new().unwrap();

    let (_, password) = ask(&mut w, Kind::Secret, "me@shed's password:", true);
    assert!(w.shows("SSH \u{b7} me@shed"));
    assert!(w.shows("me@shed's password:") && w.shows("That was not accepted."));
    assert!(w.focus().contains("machine-ssh-answer"), "{}", w.focus());
    // The next one waits until this one is answered.
    let (_, key) = ask(&mut w, Kind::HostKey, "SHA256:abc", false);
    assert!(!w.shows("SHA256:abc"));
    w.type_text("letmein");
    assert!(!w.shows("letmein"), "it is not on the screen");
    w.click("machine-ssh-go");
    assert_eq!(rt.block_on(password).as_deref(), Some("letmein"));

    assert!(w.shows("SHA256:abc") && !w.shows("That was not accepted."));
    assert!(w.focus().contains("machine-cancel"), "{}", w.focus());
    w.click("machine-cancel");
    assert_eq!(rt.block_on(key), None);

    let (_, key) = ask(&mut w, Kind::HostKey, "SHA256:def", false);
    w.click("machine-ssh-go");
    assert_eq!(rt.block_on(key).as_deref(), Some("yes"));

    // What was typed for one that is over goes to no other, and neither does the next key.
    let (first, _answer) = ask(&mut w, Kind::Secret, "code of one:", false);
    let (_, second) = ask(&mut w, Kind::Secret, "code of two:", false);
    w.type_text("for one");
    over(&mut w, first);
    assert!(w.shows("code of two:") && !w.shows("code of one:"));
    assert!(w.focus().contains("machine-cancel"), "{}", w.focus());
    w.click("machine-ssh-go");
    assert_eq!(rt.block_on(second).as_deref(), Some(""));

    // A key to touch has nothing to fill in, lets a question through and goes by itself.
    let (touch, _touched) = ask(&mut w, Kind::Touch, "Confirm user presence", false);
    assert!(w.shows("Touch your security key"));
    assert!(w.ui.presented("machine-ssh-go").is_none());
    let (_, pin) = ask(&mut w, Kind::Secret, "Enter PIN:", false);
    assert!(w.shows("Enter PIN:"));
    w.click("machine-cancel");
    assert_eq!(rt.block_on(pin), None);
    assert!(w.shows("Confirm user presence"));
    over(&mut w, touch);
    assert!(w.ui.presented("machine-cancel").is_none());
}

/// Whatever the window answers later finds the state that is in front by then, which may be
/// another machine's, so what asks goes through [`for_here`]. One that cannot mix them up is
/// added here.
#[test]
fn what_the_window_answers_later_goes_to_who_asked() {
    const LATER: [&str; 10] = [
        "tx.open_file(",
        "tx.open_files(",
        "tx.open_folder(",
        "tx.save_file(",
        "tx.copy_then(",
        "tx.copy_image_then(",
        "tx.read_clipboard(",
        "tx.request_paste(",
        "handle.update(",
        "handle.update_if(",
    ];
    // The file, how many times, and why it may.
    const ALLOWED: [(&str, usize, &str); 5] = [
        (
            "app.rs",
            2,
            "a poll of all of them; the paste comes at once",
        ),
        ("app_icon.rs", 1, "names this computer's state itself"),
        ("page_surface.rs", 2, "answers a web view, not a state"),
        ("screen_sleep.rs", 1, "a poll of all of them"),
        ("terminal_keys.rs", 1, "the paste comes at once"),
    ];
    let mut wrong = Vec::new();
    for (name, code) in crate::hostile_host_tests::window_code() {
        let found = LATER
            .iter()
            .flat_map(|call| code.match_indices(call))
            .filter(|(at, _)| {
                // In the call, or in what was made for it just before.
                let from = code.floor_char_boundary(at.saturating_sub(250));
                let to = code.floor_char_boundary(at + 200);
                !code[from..to].contains("for_here(")
            })
            .count();
        let allowed = ALLOWED.iter().find(|(file, ..)| *file == name);
        if found != allowed.map_or(0, |(_, count, _)| *count) {
            wrong.push(format!("{name}: {found}"));
        }
    }
    assert!(wrong.is_empty(), "answers the wrong machine: {wrong:#?}");
}
