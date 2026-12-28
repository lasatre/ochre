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

/// This computer and another one, that busy, with Auto balance on and no draft open.
fn balancing(here: f64, garage: f64) -> Window {
    let busy = |mut host: FakeHost, cpu| {
        host.load = Some(load(cpu));
        host
    };
    let mut w = two(
        busy(shop("Here", &["a"]), here),
        busy(shop("There", &["a"]), garage),
    );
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

    // It stays while someone writes, whatever the readings say.
    w.say(FakeHost::says(&load(0.9)));
    w.type_text("!");
    w.settle();
    assert_eq!(w.ui.state.place, there());

    w.ui.update(|state, _| state.send_composer());
    let here = w.here.clone();
    w.until("the launch", |_| here.was_asked("thread_launch"));
    w.until("the thread", |s| !s.launching);
    assert_eq!(w.ui.state.place, None);
    assert_eq!(launched(&w), (1, 0));
    let sent = &w.here.asked_for("thread_launch")[0];
    assert!(sent.to_string().contains("fix! the till"), "{sent}");
    w.settle();
    let garage = w.garage.clone();
    w.until("the end of the readings", |_| listened(&garage) == (1, 1));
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
    w.settle();
    assert_eq!(said(&w), ["Choose a machine to continue"]);
    assert_eq!((w.typed(), launched(&w)), ("fix the till", (0, 0)));
}
