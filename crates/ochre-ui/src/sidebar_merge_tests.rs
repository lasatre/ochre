//! The merged list across machines whose threads, projects and groups all have the same ids. The
//! window with its fake hosts is that of `machines_tests.rs`.

#![allow(clippy::unwrap_used, reason = "tests")]

use super::*;
use crate::machines::tests::{Window, host, offline, there, window, window_of};
use ochre_client::ConnectionState;
use ochre_core::time::Instant;
use ochre_wire::settings::Settings;
use ochre_wire::threads::ShelfAction;
use ochre_wire::{ServerMessage, ShellState};
use rune::{Key, KeyEvent, Mods};

const FAR: &str = "@7f3c7b0a-52a4-4a3e-9d53-0d1f5a6b7c01";

fn far(key: &str) -> String {
    format!("{key}{FAR}")
}

fn keys(w: &Window) -> Vec<String> {
    let list = list(&w.ui.state, "");
    list.rows.iter().map(|row| row.key.clone()).collect()
}

fn made(w: &Window) -> (usize, usize) {
    w.ui.state.kept_list().unwrap().borrow().made
}

fn shell_of(w: &Window) -> ShellState {
    w.garage.shell.clone().unwrap()
}

/// Does something to a row of the other machine, as its handlers do.
fn on_far(w: &mut Window, act: impl FnOnce(&mut AppState, &mut rune::Tx)) {
    w.ui.update(|state, tx| state.on_row(&there(), tx, act));
    w.settle();
}

fn menu(w: &mut Window, thread: &str, pick: &str) {
    on_far(w, |state, tx| {
        state.thread_menu_pick(thread.into(), Some(pick), tx);
    });
}

fn hover(w: &mut Window, key: &str) {
    let ([x, y, width, height], _) = w.ui.presented(key).unwrap();
    w.ui.pointer_move(x + width / 3.0, y + height / 2.0);
    w.settle();
}

fn context_menu(w: &mut Window, key: &str) {
    let ([x, y, width, height], _) = w.ui.presented(key).unwrap();
    w.ui.secondary_down(x + width / 3.0, y + height / 2.0);
    w.ui.secondary_up(x + width / 3.0, y + height / 2.0);
    w.settle();
}

#[test]
fn one_list_has_the_threads_of_both_machines_by_time() {
    let mut w = window();
    assert_eq!(
        keys(&w),
        [
            "thread-t1",
            &far("thread-t1"),
            "thread-t2",
            &far("thread-t2")
        ]
    );
    // Each is drawn from its own machine, and only the other's have its mark.
    assert!(w.shows("Here t1") && w.shows("There t1"));
    assert!(w.ui.presented("row-machine-t1").is_none());
    assert!(w.ui.presented(&far("row-machine-t1")).is_some());

    let mut shell = shell_of(&w);
    shell.threads[1].thread.updated_at = 99;
    shell.threads.reverse();
    w.say(ServerMessage::Snapshot { seq: 2, shell });
    w.until("the new order", |s| {
        s.at(&there()).unwrap().threads[0].thread.id.as_str() == "t2"
    });
    w.settle();
    assert_eq!(
        keys(&w),
        [
            &far("thread-t2"),
            "thread-t1",
            &far("thread-t1"),
            "thread-t2"
        ]
    );
}

#[test]
fn a_window_with_this_computer_alone_keeps_no_list_and_has_plain_keys() {
    let mut w = window_of(
        ConnectionState::Connected,
        &[],
        host("Here", Settings::default()),
        host("There", Settings::default()),
    );
    w.settle();
    assert!(w.ui.state.kept_list().is_none());
    assert_eq!(keys(&w), ["thread-t1", "thread-t2"]);
    assert!(w.ui.presented("machine-filter").is_none());
    assert_eq!(crate::scope_picker::trigger_label(&w.ui.state), "Projects");
}

#[test]
fn a_row_opens_its_own_thread_and_the_list_stays_where_it_is() {
    let mut w = window();
    let before = w.ui.presented(&far("thread-t2")).unwrap().0;
    let path = |w: &Window| {
        let elements = w.ui.elements();
        let row = elements.iter().find(|e| e.key == Some(far("thread-t2")));
        row.unwrap().path.clone()
    };
    let element = path(&w);
    w.click(&far("thread-t2"));
    assert_eq!(w.ui.state.place, there());
    assert_eq!(w.ui.state.selected, Some("t2".into()));
    assert_eq!(w.ui.presented(&far("thread-t2")).unwrap().0, before);
    assert_eq!(path(&w), element, "the same element, so nothing flashes");
    // The one that has its id here is not the open one.
    assert_eq!(w.ui.state.at(&None).unwrap().selected, Some("t1".into()));
    w.click("thread-t2");
    assert_eq!(w.ui.state.place, None);
    assert_eq!(w.ui.state.selected, Some("t2".into()));
}

#[test]
fn a_search_goes_on_when_another_machine_comes_to_the_front() {
    let mut w = window();
    w.ui.update(|state, _| state.search.replace_text("t2"));
    w.settle();
    assert!(w.ui.presented("thread-t1").is_none());
    w.click(&far("thread-t2"));
    assert_eq!(w.ui.state.place, there());
    assert_eq!(w.ui.state.search.text, "t2");
    assert!(w.ui.presented("thread-t2").is_some() && w.ui.presented("thread-t1").is_none());
    assert!(w.ui.state.at(&None).unwrap().search.text.is_empty());
}

#[test]
fn an_action_on_a_row_goes_to_its_machine_and_leaves_the_other_in_front() {
    let mut w = window();
    hover(&mut w, &far("thread-t2"));
    w.click(&far("settle-t2"));
    let garage = w.garage.clone();
    w.until("the action", |_| garage.was_asked("thread_shelve"));
    w.settle();
    assert_eq!(w.garage.asked_for("thread_shelve")[0]["thread_id"], "t2");
    assert!(!w.here.was_asked("thread_shelve"));
    assert_eq!(w.ui.state.place, None);

    // Its undo is on the window and takes it back there.
    assert!(w.ui.presented("undo-notice").is_some());
    w.ui.key(KeyEvent {
        key: Key::Text("z".into()),
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
    });
    w.until("undone", |_| garage.was_asked("thread_set_shelf"));
    w.settle();
    assert!(!w.here.was_asked("thread_set_shelf"));
    assert!(w.ui.presented("undo-notice").is_none());
}

#[test]
fn undo_takes_back_the_last_action_on_every_machine() {
    let mut w = window();
    w.ui.update(|state, tx| {
        state.toggle_selection(&None, "t2".into());
        state.toggle_selection(&there(), "t2".into());
        assert_eq!(state.selection_count(), 3, "the open thread counts");
        state.bulk_pick(Some("settle"), tx);
    });
    let (here, garage) = (w.here.clone(), w.garage.clone());
    w.until("both", |_| {
        here.asked_for("thread_shelve").len() == 2 && garage.was_asked("thread_shelve")
    });
    assert_eq!(w.garage.asked_for("thread_shelve").len(), 1);
    assert!(!w.ui.state.has_selection());
    assert_eq!(w.ui.state.undo_shown().unwrap().1, 3);
    w.ui.update(|state, _| state.undo_last());
    w.until("both undone", |_| {
        here.asked_for("thread_set_shelf").len() == 2 && garage.was_asked("thread_set_shelf")
    });
    assert!(w.ui.state.undo_shown().is_none());
}

#[test]
fn a_menu_over_a_row_answers_its_machine() {
    let mut w = window();
    context_menu(&mut w, &far("thread-t2"));
    assert!(w.ui.presented("menu-item-settle").is_some());
    w.click("menu-item-settle");
    let garage = w.garage.clone();
    w.until("the action", |_| garage.was_asked("thread_shelve"));
    w.settle();
    assert!(!w.here.was_asked("thread_shelve"));
    assert_eq!(w.ui.state.place, None);
}

#[test]
fn a_thread_is_renamed_in_its_row_on_its_machine() {
    let mut w = window();
    menu(&mut w, "t2", "rename");
    let field = w.focus();
    assert!(field.contains(&far("rename-input")), "{field}");
    assert!(w.ui.presented("rename-input").is_none());
    w.ui.update(|state, _| {
        let far = state.at_mut(&there()).unwrap();
        far.rename_edit.replace_text("");
    });
    w.type_text("Mine");
    w.ui.key(KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    });
    let garage = w.garage.clone();
    w.until("the name", |_| garage.was_asked("thread_rename"));
    w.settle();
    assert_eq!(w.garage.asked_for("thread_rename")[0]["thread_id"], "t2");
    assert!(!w.here.was_asked("thread_rename"));
    assert_eq!(w.typed(), "", "nothing reached the message box");
    // One title at a time, whichever machine has it.
    menu(&mut w, "t2", "rename");
    w.ui.update(|state, tx| state.start_rename("t1".into(), tx));
    w.settle();
    assert!(w.ui.presented(&far("rename-input")).is_none());
}

#[test]
fn deleting_asks_in_the_window_and_deletes_on_the_machine() {
    let mut w = window();
    menu(&mut w, "t2", "delete");
    assert!(w.shows("There t2"));
    assert!(w.ui.presented("delete-thread-confirm").is_some());
    w.click("delete-thread-confirm");
    let garage = w.garage.clone();
    w.until("the deletion", |_| garage.was_asked("thread_delete"));
    w.settle();
    assert_eq!(w.garage.asked_for("thread_delete")[0]["thread_id"], "t2");
    assert!(!w.here.was_asked("thread_delete") && !w.here.was_asked("thread_sole_worktree"));
    // What went wrong there is said here, with its name.
    assert_eq!(w.ui.state.place, None);
    assert!(w.shows("Garage"));
    assert!(!w.ui.state.toasts.is_empty());
}

#[test]
fn deleting_several_counts_them_all_and_takes_each_from_its_machine() {
    let mut w = window();
    w.ui.update(|state, tx| {
        state.toggle_selection(&there(), "t1".into());
        state.toggle_selection(&there(), "t2".into());
        state.toggle_selection(&None, "t1".into());
        assert_eq!(state.selection_count(), 2, "the open one was taken out");
        state.toggle_selection(&None, "t2".into());
        state.bulk_pick(Some("delete"), tx);
    });
    w.settle();
    assert!(w.shows("Delete 3 threads?"));
    assert!(!w.garage.was_asked("thread_delete"));
    w.click("delete-threads-confirm");
    let (here, garage) = (w.here.clone(), w.garage.clone());
    w.until("both", |_| {
        garage.asked_for("thread_delete").len() == 2 && here.was_asked("thread_delete")
    });
    w.settle();
    assert_eq!(w.here.asked_for("thread_delete").len(), 1);
    assert_eq!(w.here.asked_for("thread_delete")[0]["thread_id"], "t2");
    assert!(!w.ui.state.has_selection());
}

#[test]
fn a_time_typed_for_several_snoozes_them_and_a_cancelled_one_is_forgotten() {
    let mut w = window();
    let both = |state: &mut AppState, tx: &mut rune::Tx| {
        state.toggle_selection(&there(), "t2".into());
        state.bulk_pick(Some("snooze-custom"), tx);
    };
    w.ui.update(both);
    w.settle();
    assert!(w.ui.presented("snooze-custom-input").is_some());
    w.ui.update(|state, _| state.snooze_custom_cancel());
    w.ui.update(|state, _| state.clear_selection());
    // Only this one now.
    menu(&mut w, "t1", "snooze-custom");
    w.type_text("23:59");
    w.ui.update(|state, _| state.snooze_custom_done());
    let garage = w.garage.clone();
    w.until("the snooze", |_| garage.was_asked("thread_shelve"));
    w.settle();
    assert_eq!(w.garage.asked_for("thread_shelve").len(), 1);
    assert_eq!(w.garage.asked_for("thread_shelve")[0]["thread_id"], "t1");
    assert!(!w.here.was_asked("thread_shelve"));

    w.ui.update(both);
    w.settle();
    w.type_text("23:59");
    w.ui.update(|state, _| state.snooze_custom_done());
    let here = w.here.clone();
    w.until("both", |_| {
        here.was_asked("thread_shelve") && garage.asked_for("thread_shelve").len() == 2
    });
    assert!(w.ui.state.asker(|s| s.snooze_custom.is_some()).is_none());
}

#[test]
fn a_range_goes_over_the_rows_of_both_machines() {
    let mut w = window();
    w.ui.update(|state, _| state.range_select(&None, "t2".into()));
    let state = &w.ui.state;
    assert!(state.is_selected(&"t1".into()) && state.is_selected(&"t2".into()));
    let far = state.at(&there()).unwrap();
    assert!(far.is_selected(&"t1".into()) && !far.is_selected(&"t2".into()));
    w.click(&self::far("thread-t2"));
    assert!(!w.ui.state.has_selection());
}

#[test]
fn rows_of_a_machine_that_is_away_can_be_read_and_not_changed() {
    let mut w = window();
    w.link_is(offline());
    let opacity = |w: &Window, key: &str| {
        let elements = w.ui.elements();
        let rows = elements.iter().filter(|e| e.key.as_deref() == Some(key));
        rows.map(|e| e.opacity).fold(1.0, f32::min)
    };
    assert!(opacity(&w, &far("thread-t2")) < 0.7);
    assert!(opacity(&w, "thread-t2") > 0.99);
    hover(&mut w, &far("thread-t2"));
    assert!(w.ui.presented(&far("settle-t2")).is_none());
    hover(&mut w, "thread-t2");
    assert!(w.ui.presented("settle-t2").is_some());
    context_menu(&mut w, &far("thread-t2"));
    w.click("menu-item-delete");
    assert!(w.ui.presented("delete-thread-confirm").is_none());
    w.ui.update(|state, tx| {
        state.dismiss_menu(tx);
        state.toggle_selection(&there(), "t2".into());
        assert!(!state.at(&there()).unwrap().is_selected(&"t2".into()));
        state.clear_selection();
    });
    w.settle();
    // Asked for in another way, it says why not and sends nothing later either.
    on_far(&mut w, |state, _| {
        state.shelve("t2".into(), ShelfAction::Settle);
    });
    w.link_is(ConnectionState::Connected);
    assert!(!w.garage.was_asked("thread_shelve") && !w.here.was_asked("thread_shelve"));

    w.link_is(offline());
    std::thread::sleep(std::time::Duration::from_millis(700));
    w.click(&far("thread-t2"));
    assert_eq!(w.ui.state.place, there());
    assert!(w.shows("Garage is offline"));
    let note = w.ui.presented("connection-band").unwrap().0;
    let list = w.ui.presented("sidebar-scroll").unwrap().0;
    assert!(
        note[1] >= list[1] + list[3] - 1.0,
        "under the list, not over it"
    );
}

#[test]
fn a_machine_that_is_left_out_is_not_listed_and_that_is_remembered() {
    let mut w = window();
    w.ui.update(|state, _| state.open_scope_picker());
    w.settle();
    assert!(w.shows("All environments"));
    assert!(w.ui.presented("machine-filter-1").is_none());
    w.click("machine-filter");
    w.click("machine-filter-1");
    assert_eq!(keys(&w), ["thread-t1", "thread-t2"]);
    let label = crate::scope_picker::trigger_label(&w.ui.state);
    assert_eq!(label, "Projects \u{b7} This machine");
    // Its threads can still be opened, from a notification for one.
    w.click("machine-filter-0");
    assert!(keys(&w).is_empty());
    assert!(w.shows("No threads in the selected environments"));

    let platform = w.ui.state.fleet.as_ref().unwrap().platform.clone();
    let read_again = || {
        let filter = crate::machine_filter::Filter::new(&*platform);
        filter.read(&*platform);
        filter.hides(&there()) && filter.hides(&None)
    };
    w.until("the choice on disk", |_| read_again());
    // The machine that was pressed has the focus now, not the search.
    w.ui.key(rune::KeyEvent {
        key: rune::Key::Escape,
        mods: rune::Mods::default(),
    });
    w.settle();
    assert!(w.ui.state.scope_picker.is_none());
    w.click("show-all-machines");
    assert_eq!(keys(&w).len(), 4);

    // With no other machine left, a choice about them must not hide this one.
    w.ui.update(|state, tx| {
        state.open_scope_picker();
        state.close_scope_picker();
        state.leave_out([None].into());
        assert!(state.place_hidden(&None));
        state.machines_listed(Vec::new(), &mut HashMap::new(), tx);
    });
    w.settle();
    assert_eq!(keys(&w), ["thread-t1", "thread-t2"]);
}

#[test]
fn a_project_with_the_same_id_elsewhere_is_another_one() {
    let mut w = window();
    menu(&mut w, "t1", "filter");
    assert_eq!(keys(&w), [far("thread-t1"), far("thread-t2")]);
    assert_eq!(
        crate::scope_picker::trigger_label(&w.ui.state),
        "Projects: There"
    );
    // The scope is the sidebar's, so it stays as the machines change places.
    w.go(&there());
    assert_eq!(keys(&w), [far("thread-t1"), far("thread-t2")]);
    w.ui.update(|state, _| state.toggle_scope(&[(None, "p1".into())]));
    assert_eq!(keys(&w).len(), 4);
}

#[test]
fn a_clicked_notification_opens_the_thread_of_its_machine() {
    let mut w = window();
    let sender = w.ui.state.at(&there()).unwrap().sender.clone();
    sender
        .send(crate::app::Incoming::OpenThread("t2".into()))
        .unwrap();
    w.until("its machine", |s| s.place == there());
    w.settle();
    assert_eq!(w.ui.state.selected, Some("t2".into()));
    assert_eq!(w.ui.state.at(&None).unwrap().selected, Some("t1".into()));

    // The one in the window names the machine and does the same.
    w.go(&None);
    let notice = crate::notify_ui::Notice {
        heading: "Approval needed".into(),
        title: "There t2".into(),
        failed: false,
        thread: "t2".into(),
    };
    w.ui.update(|state, _| state.at_mut(&there()).unwrap().notices.push(notice));
    w.until("the toast", |s| !s.toasts.is_empty());
    let toast = &w.ui.state.toasts[0];
    assert!(toast.description.as_ref().unwrap().contains("Garage"));
    let (_, action) = toast.actions[0].clone();
    let own = crate::fanout::ToastAction::OpenThreadOn(there(), "t2".into());
    assert_eq!(action, own);
    w.click(&far("thread-t2"));
    assert!(
        w.ui.state
            .toasts
            .iter()
            .all(|toast| toast.actions.is_empty()),
        "opened, so the toast is done"
    );
}

#[test]
fn stepping_through_the_list_crosses_the_machines() {
    let mut w = window();
    let mut seen = Vec::new();
    for _ in 0..3 {
        w.ui.update(|state, tx| state.step_thread(1, tx));
        w.settle();
        let state = &w.ui.state;
        seen.push((state.place.clone(), state.selected.clone().unwrap()));
    }
    let want = [(there(), "t1"), (None, "t2"), (there(), "t2")];
    assert_eq!(seen, want.map(|(place, id)| (place, id.into())));
}

#[test]
fn the_list_is_made_again_only_when_something_in_it_changed() {
    let mut w = window();
    w.settle();
    let before = made(&w);
    w.settle();
    hover(&mut w, "thread-t2");
    hover(&mut w, &far("thread-t2"));
    w.type_text("words for the message box");
    assert_eq!(made(&w), before, "frames alone make nothing");

    let mut shell = shell_of(&w);
    shell.threads[0].thread.title = "Changed".into();
    w.say(ServerMessage::Snapshot { seq: 2, shell });
    w.until("the title", |s| {
        s.at(&there()).unwrap().threads[0].thread.title == "Changed"
    });
    w.settle();
    let after = made(&w);
    assert!(w.shows("Changed"));
    assert!(after.0 > before.0 && after.0 <= before.0 + 2, "{after:?}");

    let place = there();
    let part = |w: &Window| {
        let kept = w.ui.state.kept_list().unwrap().borrow();
        (
            kept.parts[&None].part.clone(),
            kept.parts[&place].part.clone(),
        )
    };
    let old = part(&w);
    w.ui.update(|state, _| state.lists_changed());
    w.settle();
    let new = part(&w);
    assert!(!Rc::ptr_eq(&old.0, &new.0), "this computer's");
    assert!(Rc::ptr_eq(&old.1, &new.1), "and not the other's");
}

/// `cargo test … a_long_list -- --ignored --nocapture`, best with optimizations.
#[test]
#[ignore = "prints measurements"]
fn a_long_list_of_five_machines() {
    const KEYS: [&str; 4] = [
        "7f3c7b0a-52a4-4a3e-9d53-0d1f5a6b7c01",
        "7f3c7b0a-52a4-4a3e-9d53-0d1f5a6b7c02",
        "7f3c7b0a-52a4-4a3e-9d53-0d1f5a6b7c03",
        "7f3c7b0a-52a4-4a3e-9d53-0d1f5a6b7c04",
    ];
    for (paired, each) in [(0, 2_000), (4, 400), (4, 2_000)] {
        let many = |voice| {
            let mut host = host(voice, Settings::default());
            let shell = host.shell.as_mut().unwrap();
            let project = shell.projects[0].id.clone();
            shell.threads.extend((0..each - 2).map(|n| {
                let id = format!("m{n:05}");
                crate::palette::tests::summary(&id, &format!("{voice} {n}"), &project, 9 - n)
            }));
            host
        };
        let mut w = window_of(
            ConnectionState::Connected,
            &KEYS[..paired],
            many("Here"),
            many("There"),
        );
        w.until("all of them", |s| {
            let states = shown(s);
            states.len() == paired + 1 && states.iter().all(|s| s.threads.len() == each as usize)
        });
        w.settle();
        let state = &mut w.ui.state;
        let micros = |what: &str, runs: u32, mut act: Box<dyn FnMut() + '_>| {
            let began = Instant::now();
            (0..runs).for_each(|_| act());
            let each = began.elapsed().as_secs_f64() * 1e6 / f64::from(runs);
            println!("{what:<44} {each:>10.1} \u{b5}s");
        };
        let threads = each as usize * (paired + 1);
        println!("machines: {}, threads: {threads}", paired + 1);
        assert_eq!(list(state, "").rows.len(), threads);
        micros(
            "a frame, nothing changed",
            200,
            Box::new(|| {
                std::hint::black_box(list(state, ""));
            }),
        );
        let state = &mut w.ui.state;
        micros(
            "one machine changed",
            10,
            Box::new(|| {
                state.lists_changed();
                std::hint::black_box(list(state, ""));
            }),
        );
        let state = &mut w.ui.state;
        micros(
            "all of them changed",
            10,
            Box::new(|| {
                state.everywhere(AppState::lists_changed);
                std::hint::black_box(list(state, ""));
            }),
        );
        let state = &w.ui.state;
        let mut n = 0;
        micros(
            "a letter of a search",
            10,
            Box::new(|| {
                n += 1;
                std::hint::black_box(list(state, &format!("{n}")));
            }),
        );
        let began = Instant::now();
        for _ in 0..60 {
            w.ui.update(|_, _| {});
            w.frame();
        }
        println!(
            "{:<44} {:>10.1} \u{b5}s",
            "a whole frame of the window",
            began.elapsed().as_secs_f64() * 1e6 / 60.0
        );
    }
}
