#![allow(clippy::unwrap_used, reason = "tests")]

use super::*;
use crate::draft_machine::tests::{arrives, pick, said, shop, two};
use crate::fake_host::{FakeHost, load};
use crate::machines::tests::{Window, offline, there};

fn snapshot(cpu: f64, cpus: usize, free: u64) -> Snapshot {
    Snapshot {
        cpu_utilization: Some(cpu),
        cpu_count: cpus,
        available_memory_bytes: free,
        ..load(0.0)
    }
}

#[test]
fn room_is_free_cpu_times_free_memory_times_the_preference() {
    let half = snapshot(0.5, 8, 50);
    assert_eq!(room(50, 0.0, &half), Some(100.0));
    assert_eq!(room(100, STALE, &half), Some(200.0));
    assert_eq!(room(0, 0.0, &half), None);
    assert_eq!(room(50, STALE + 0.1, &half), None);
    for full in [
        snapshot(0.95, 8, 50),
        snapshot(0.5, 8, 5),
        snapshot(0.5, 0, 50),
        Snapshot {
            cpu_utilization: None,
            ..half.clone()
        },
        Snapshot {
            total_memory_bytes: 0,
            ..half
        },
    ] {
        assert_eq!(room(100, 0.0, &full), None, "{full:?}");
    }
}

fn is_busy(host: &FakeHost, cpu: f64) {
    *host.load.lock().unwrap() = Some(load(cpu));
}

/// This computer and another one, that busy, with Auto balance on and no draft open.
fn balancing(here: f64, garage: f64) -> Window {
    hosts(shop("Here", &["a"]), here, shop("There", &["a"]), garage)
}

fn hosts(here: FakeHost, busy: f64, garage: FakeHost, busy_there: f64) -> Window {
    is_busy(&here, busy);
    is_busy(&garage, busy_there);
    let mut w = two(here, garage);
    w.until("the choices", |s| s.balance().unwrap().known);
    w.ui.update(|state, _| state.change_choices(|c| c.on = true));
    w.settle();
    w
}

fn draft(w: &mut Window) {
    w.ui.update(|state, _| state.new_thread("p1".into()));
    w.frame();
}

fn placed(w: &mut Window) {
    w.until("the draft's machine", |s| !s.needs_machine());
    w.settle();
}

/// How many times it was asked for its load, and to stop.
fn listened(host: &FakeHost) -> (usize, usize) {
    let of = |method| {
        let asked = host.asked_for(method);
        asked.iter().filter(|p| p["topic"] == TOPIC).count()
    };
    (of("topic_subscribe"), of("topic_unsubscribe"))
}

fn launched(w: &Window) -> (usize, usize) {
    let of = |host: &FakeHost| host.asked_for("thread_launch").len();
    (of(&w.here), of(&w.garage))
}

#[test]
fn a_draft_goes_where_the_most_room_is_and_is_looked_at_again_when_sent() {
    let mut w = balancing(0.5, 0.1);
    assert_eq!(listened(&w.garage), (0, 0));
    draft(&mut w);
    assert!(w.shows("Checking machines\u{2026}"));
    w.ui.update(|state, _| {
        let edit = &mut state.main_composer.edit;
        edit.replace_text("fix the till");
        (edit.anchor, edit.focus) = (3, 3);
    });
    placed(&mut w);
    assert_eq!(w.ui.state.place, there());
    assert_eq!(w.typed(), "fix the till");
    assert_eq!(w.ui.state.main_composer.edit.focus, 3);
    assert!(w.shows("Auto balance") && w.shows("Runs on Garage"));
    assert_eq!(w.ui.state.at(&None).unwrap().memory.draft("draft:p1"), "");

    // Nobody is asked any more, and it stays while someone writes.
    let ended = |host: &FakeHost| {
        let (asked, stopped) = listened(host);
        asked > 0 && asked == stopped
    };
    let here = w.here.clone();
    w.until("the end of the readings", |_| ended(&here));
    garage_gets_busy(&w);
    w.type_text("!");
    w.settle();
    assert_eq!(w.ui.state.place, there());

    w.ui.update(|state, _| state.send_composer());
    w.frame();
    assert!(w.shows("Sending\u{2026} Esc cancels"));
    w.until("the launch", |_| here.was_asked("thread_launch"));
    w.until("the thread", |s| !s.launching);
    assert_eq!(w.ui.state.place, None);
    assert_eq!(launched(&w), (1, 0));
    let sent = &w.here.asked_for("thread_launch")[0];
    assert!(sent.to_string().contains("fix! the till"), "{sent}");
    let garage = w.garage.clone();
    w.until("the end of the readings", |_| ended(&garage));
}

/// Placed on the other machine, which is then the busier one.
fn placed_there(here: FakeHost, garage: FakeHost) -> Window {
    let mut w = hosts(here, 0.5, garage, 0.1);
    draft(&mut w);
    placed(&mut w);
    assert_eq!(w.ui.state.place, there());
    garage_gets_busy(&w);
    w
}

/// It says so to a window that listens already, as the one in front does.
fn garage_gets_busy(w: &Window) {
    is_busy(&w.garage, 0.9);
    w.say(FakeHost::says(&load(0.9)));
}

#[test]
fn what_is_shown_at_send_is_what_runs_on_the_other_machine() {
    let settings = |mode, thread_env| ochre_wire::settings::Settings {
        default_permission_mode: mode,
        default_thread_env_mode: thread_env,
        ..Default::default()
    };
    use ochre_core::PermissionMode::{FullAccess, Supervised};
    use ochre_wire::settings::ThreadEnvMode::{Local, Worktree};
    let mut here = shop("Here", &["a", "b"]);
    here.slices.settings = Some(settings(FullAccess, Worktree));
    let mut garage = shop("There", &["b", "a"]);
    garage.slices.settings = Some(settings(Supervised, Local));
    let mut w = placed_there(here, garage);
    // As it was shown when it opened here, then as chosen there.
    assert_eq!(w.ui.state.permission_mode, FullAccess);
    assert!(w.ui.state.draft_worktree);
    w.ui.update(|state, _| {
        state.set_permission_mode(Supervised);
        state.draft_worktree = false;
        state.pick_model(None);
        // The defaults of this machine from here on.
        state.extra.draft_began = state.draft_setup();
    });
    w.send("fix the till");
    let here = w.here.clone();
    w.until("the launch", |_| here.was_asked("thread_launch"));
    let sent = &w.here.asked_for("thread_launch")[0];
    let says = |words: &str| sent.to_string().contains(words);
    assert!(says("\"model\":\"b\""), "{sent}");
    let mode = serde_json::to_value(Supervised).unwrap();
    assert!(says(&format!("\"permission_mode\":{mode}")), "{sent}");
    assert!(sent["worktree"].is_null(), "{sent}");
}

#[test]
fn a_machine_without_the_model_is_not_chosen() {
    let mut w = placed_there(shop("Here", &["a"]), shop("There", &["a", "b"]));
    w.ui.update(|state, _| state.pick_model(Some("b".into())));
    w.send("fix the till");
    let garage = w.garage.clone();
    w.until("the launch", |_| garage.was_asked("thread_launch"));
    assert_eq!(launched(&w), (0, 1));

    // Nor without one of several.
    let mut w = placed_there(shop("Here", &["a"]), shop("There", &["a", "b"]));
    w.ui.update(|state, _| {
        let pick = |slug: &str| crate::fanout::ModelPick {
            kind: state.draft_provider,
            instance: None,
            slug: slug.into(),
            options: Default::default(),
        };
        let picks = vec![pick("a"), pick("b")];
        assert!(state.could_run_on(&None));
        state.main_composer.multi = Some(picks);
        assert!(!state.could_run_on(&None));
    });
}

#[test]
fn a_send_waits_for_new_readings_and_can_be_called_off() {
    let mut w = placed_there(shop("Here", &["a"]), shop("There", &["a"]));
    w.type_text("fix the till");
    *w.here.slow.lock().unwrap() = Some("topic_subscribe");
    let escape = rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    };
    w.ui.update(|state, _| state.send_composer());
    w.settle();
    assert!(w.shows("Esc cancels"));
    assert!(said(&w).is_empty(), "{:?}", said(&w));
    w.ui.key(escape);
    w.settle();
    assert!(!w.shows("Esc cancels"));

    w.ui.update(|state, _| state.send_composer());
    w.settle();
    w.type_text("!");
    assert_eq!(said(&w), ["Your message changed, so it wasn't sent."]);
    *w.here.slow.lock().unwrap() = None;
    w.settle();
    assert_eq!((w.typed(), launched(&w)), ("fix the till!", (0, 0)));

    w.ui.update(|state, _| state.send_composer());
    let here = w.here.clone();
    w.until("the launch", |_| here.was_asked("thread_launch"));
    assert_eq!(launched(&w), (1, 0));
}

#[test]
fn a_base_branch_that_is_not_there_stops_the_send() {
    let mut w = placed_there(shop("Here", &["a"]), shop("There", &["a"]));
    w.ui.update(|state, _| {
        state.draft_worktree = true;
        state.draft_base = Some("release".into());
    });
    w.send("fix the till");
    w.until("the notice", |s| !s.toasts.is_empty());
    assert_eq!(said(&w), ["Could not read the branches on This machine"]);
    assert_eq!((w.typed(), launched(&w)), ("fix the till", (0, 0)));
}

#[test]
fn a_machine_chosen_by_hand_is_kept_when_the_launch_fails() {
    let mut w = balancing(0.5, 0.1);
    draft(&mut w);
    placed(&mut w);
    w.type_text("fix the till");
    pick(&mut w, 0);
    w.until("the draft here", |s| s.place.is_none());
    *w.here.refuses.lock().unwrap() = Some("thread_launch");
    w.ui.update(|state, _| state.send_composer());
    w.until("the failure", |s| s.error.is_some());
    w.settle();
    assert_eq!((w.typed(), launched(&w)), ("fix the till", (1, 0)));
    assert!(!w.ui.state.balances());
    assert_eq!(w.ui.state.place, None);
}

#[test]
fn a_draft_placed_by_hand_stays_until_auto_balance_is_chosen_again() {
    let mut w = balancing(0.5, 0.1);
    draft(&mut w);
    placed(&mut w);
    w.type_text("fix the till");
    // "Auto balance" is the first row of the menu, then this computer.
    pick(&mut w, 0);
    w.until("the draft here", |s| s.place.is_none());
    w.settle();
    assert!(!w.shows("Auto balance"));

    // Also after a look at something else, and when it is sent.
    w.ui.update(|state, tx| state.select_thread("t1".into(), tx));
    w.settle();
    draft(&mut w);
    w.settle();
    assert_eq!(w.ui.state.place, None);
    assert_eq!(w.typed(), "fix the till");

    w.click("composer-machine");
    w.click("menu-item-auto");
    arrives(&mut w);
    assert_eq!(w.typed(), "fix the till");
    pick(&mut w, 0);
    w.until("the draft here", |s| s.place.is_none());
    w.ui.update(|state, _| state.send_composer());
    w.until("the thread", |s| !s.launching && s.selected.is_some());
    assert_eq!(launched(&w), (1, 0));
}

#[test]
fn files_and_another_draft_there_keep_it_where_it_is() {
    let mut w = balancing(0.5, 0.1);
    w.ui.update(|state, _| {
        state.new_thread("p1".into());
        state.attach_bytes("notes.txt".into(), b"hello".to_vec());
    });
    w.until("the file", |s| !s.main_composer.pending.is_empty());
    w.settle();
    assert_eq!(w.ui.state.place, None);
    w.click("composer-machine");
    w.click("menu-item-auto");
    assert_eq!(said(&w), ["Keep attachments on this machine"]);
    assert_eq!(w.ui.state.main_composer.pending.len(), 1);

    let mut w = balancing(0.5, 0.1);
    w.ui.update(|state, _| {
        let there = state.at_mut(&there()).unwrap();
        there.memory.set_draft("draft:p1", "paint the barn");
    });
    draft(&mut w);
    placed(&mut w);
    assert_eq!(w.ui.state.place, None);
}

#[test]
fn a_draft_leaves_a_machine_that_goes_away_and_a_full_one_does_not_take_it() {
    let mut w = balancing(0.5, 0.1);
    draft(&mut w);
    placed(&mut w);
    w.type_text("fix the till");
    w.link_is(offline());
    w.until("the draft here", |s| s.place.is_none());
    w.settle();
    assert_eq!(w.typed(), "fix the till");

    let mut w = balancing(0.99, 0.99);
    draft(&mut w);
    w.settle();
    w.send("fix the till");
    w.until("the notice", |s| !s.toasts.is_empty());
    assert_eq!(said(&w), ["Choose a machine to continue"]);
    assert_eq!((w.typed(), launched(&w)), ("fix the till", (0, 0)));
}
