use super::*;

const HEIGHTS: [f32; 4] = [420.0, 700.0, 1030.0, 1400.0];

/// `projects` projects with `each` threads.
fn listing(projects: usize, each: usize, height: f32, boring: bool) -> rune::Runtime<AppState> {
    let mut state = crate::palette::tests::state_with_threads();
    let (project, thread) = (state.projects[0].clone(), state.threads[0].clone());
    state.projects.clear();
    state.threads.clear();
    for p in 0..projects {
        let mut project = project.clone();
        project.id = ProjectId::from(format!("p{p}").as_str());
        project.name = format!("project {p}");
        for t in 0..each {
            let mut thread = thread.clone();
            thread.thread.id = ThreadId::from(format!("t{p}-{t}").as_str());
            thread.thread.project_id = project.id.clone();
            state.threads.push(thread);
        }
        state.projects.push(project);
    }
    state.settings.boring_sidebar = boring;
    let env = rune::Env::new(true, 1.0);
    let mut ui = rune::Runtime::new(state, crate::view::view, (1280.0, height), env);
    settle(&mut ui);
    ui
}

fn settle(ui: &mut rune::Runtime<AppState>) {
    for i in 0..8 {
        ui.frame(f64::from(i) / 4.0);
    }
}

fn rect(ui: &rune::Runtime<AppState>, key: &str) -> [f32; 4] {
    ui.presented(key).unwrap_or_else(|| panic!("no {key}")).0
}

/// The list's own height and the room it has. The list starts at the top and is no taller than
/// the room when its rows and shelves fit.
fn check(ui: &rune::Runtime<AppState>, fits: bool, said: &str) {
    let list = rect(ui, "sidebar-list");
    let room = rect(ui, "sidebar-scroll");
    let said = format!("{said}: list {list:?} in {room:?}");
    if fits {
        assert!((list[1] - room[1]).abs() < 0.1, "{said}");
        assert!((list[3] - room[3]).abs() < 0.1, "{said}");
    } else {
        assert!(list[3] > room[3], "{said}");
        // Never past its end.
        assert!(list[1] + list[3] >= room[1] + room[3] - 0.5, "{said}");
    }
}

fn settle_thread(state: &mut AppState, at: usize) {
    state.threads[at].thread.shelf.settled_at = Some(1);
}

#[test]
fn a_list_that_fits_never_scrolls() {
    for boring in [false, true] {
        for height in HEIGHTS {
            let mut ui = listing(2, 1, height, boring);
            check(&ui, true, &format!("two, {height}, folders {boring}"));
            ui.update(|state, _| settle_thread(state, 0));
            settle(&mut ui);
            check(
                &ui,
                true,
                &format!("one settled, {height}, folders {boring}"),
            );
            // The shelf stands at the bottom.
            let shelf = rect(&ui, "sidebar-settled");
            let room = rect(&ui, "sidebar-scroll");
            assert!(
                (shelf[1] + shelf[3] - room[1] - room[3]).abs() < 1.5,
                "{shelf:?} {room:?}"
            );
            ui.update(|state, _| {
                state.expanded.insert("sidebar-settled".into());
            });
            settle(&mut ui);
            check(
                &ui,
                true,
                &format!("shelf open, {height}, folders {boring}"),
            );
            ui.update(|state, _| {
                state.settings.boring_sidebar = !boring;
            });
            settle(&mut ui);
            check(&ui, true, &format!("switched, {height}, from {boring}"));
            ui.update(|state, _| {
                state.threads.remove(1);
            });
            settle(&mut ui);
            check(&ui, true, &format!("one left, {height}, from {boring}"));
        }
    }
}

#[test]
fn folders_open_closed_and_shown_in_full_scroll_only_when_they_must() {
    // Six folders, eleven rows and "Show more", as in a window of ordinary height.
    let mut ui = listing(6, 2, 1030.0, true);
    check(&ui, true, "six folders of two");
    ui.update(|state, _| settle_thread(state, 0));
    settle(&mut ui);
    check(&ui, true, "with a shelf");
    ui.update(|state, _| {
        let all: Vec<String> = state.projects.iter().map(|p| p.id.to_string()).collect();
        state.settings.boring_sidebar_closed.extend(all);
    });
    settle(&mut ui);
    check(&ui, true, "all closed");

    let mut ui = listing(1, 40, 700.0, true);
    check(&ui, true, "six of forty");
    ui.update(|state, _| {
        state.folder_show_all.insert("p0".into());
    });
    settle(&mut ui);
    check(&ui, false, "all forty");
    let room = rect(&ui, "sidebar-scroll");
    ui.wheel(room[0] + 40.0, room[1] + 100.0, -5000.0);
    settle(&mut ui);
    assert!(rect(&ui, "sidebar-list")[1] < room[1] - 100.0, "scrolled");
    ui.update(|state, _| {
        state.folder_show_all.clear();
    });
    settle(&mut ui);
    check(&ui, true, "six again, from the end of forty");
}

#[test]
fn a_scrolled_list_returns_to_the_top_when_its_threads_leave() {
    for boring in [false, true] {
        let mut ui = listing(12, 2, 700.0, boring);
        check(&ui, false, "many");
        let room = rect(&ui, "sidebar-scroll");
        ui.wheel(room[0] + 40.0, room[1] + 100.0, -5000.0);
        settle(&mut ui);
        assert!(rect(&ui, "sidebar-list")[1] < room[1], "scrolled");
        ui.update(|state, _| state.threads.truncate(3));
        settle(&mut ui);
        check(&ui, true, "three left");
    }
}

#[test]
fn a_thread_that_waits_for_its_subagent_says_so() {
    for boring in [false, true] {
        let mut ui = listing(1, 2, 700.0, boring);
        ui.update(|state, _| {
            state.expanded.insert("sidebar-working".into());
            let mut child = state.threads[1].clone();
            child.thread.id = "child".into();
            child.thread.delegated_from = Some(ochre_core::Delegation {
                parent_thread_id: state.threads[0].thread.id.clone(),
                wake: true,
                delivered: false,
            });
            child.child_status = Some(ochre_wire::ChildStatus::Queued);
            state.threads.push(child);
        });
        settle(&mut ui);
        let state = &ui.state;
        let first = state.threads[0].clone();
        assert!(waits(state, &first) && !waits(state, &state.threads[1]));
        let look = crate::theme::look(&state.settings.appearance, true);
        let now = now_millis();
        let said = status(&first, now, &look, None, true).0;
        assert!(said.starts_with("Waiting "), "{said}");
        // It lists under Working, or stays in its folder.
        assert_eq!(ui.presented("sidebar-working").is_some(), !boring);
        assert!(ui.presented("thread-t0-0").is_some());
        ui.update(|state, _| {
            state.threads[2].child_status = Some(ochre_wire::ChildStatus::Completed);
        });
        settle(&mut ui);
        assert!(!waits(&ui.state, &first));
        assert!(ui.presented("sidebar-working").is_none());
    }
}

#[test]
fn a_turn_held_open_for_background_work_says_it_waits() {
    let mut ui = listing(1, 2, 700.0, false);
    let look = crate::theme::look(&ui.state.settings.appearance, true);
    for (turn_over, word) in [(false, "Working "), (true, "Waiting ")] {
        ui.update(|state, _| {
            let first = &mut state.threads[0];
            first.activity = ThreadActivity::Running;
            first.thread.track.background.turn_over = turn_over;
        });
        settle(&mut ui);
        let first = &ui.state.threads[0];
        let waiting = waits(&ui.state, first);
        assert_eq!(waiting, turn_over);
        let said = status(first, now_millis(), &look, None, waiting).0;
        assert!(said.starts_with(word), "{said}");
    }
}

#[test]
fn a_thread_left_with_unsent_text_is_marked_until_it_opens_or_the_text_goes() {
    for boring in [false, true] {
        let mut ui = listing(1, 2, 700.0, boring);
        ui.update(|state, _| {
            state.selected = Some("t0-1".into());
            state.memory.set_draft("t0-0", "half a thought");
            state.memory.set_draft("t0-1", "in the open thread");
        });
        settle(&mut ui);
        assert!(ui.presented("draft-mark-t0-0").is_some(), "{boring}");
        assert!(ui.presented("draft-mark-t0-1").is_none(), "{boring}");
        ui.update(|state, _| state.hovered_row = Some("t0-0".into()));
        settle(&mut ui);
        let button = rect(&ui, "draft-discard-t0-0");
        let (x, y) = (button[0] + button[2] / 2.0, button[1] + button[3] / 2.0);
        ui.pointer_down(x, y);
        ui.pointer_up(x, y);
        settle(&mut ui);
        assert!(!ui.state.memory.has_draft("t0-0"));
        assert!(ui.state.memory.has_draft("t0-1"));
        assert!(ui.presented("draft-mark-t0-0").is_none(), "{boring}");
        assert_eq!(
            ui.state.selected,
            Some("t0-1".into()),
            "the row did not open"
        );
    }
}

#[test]
fn a_draft_row_reads_a_linked_file_as_its_name() {
    let words = super::draft_words(
        "Read [notes.md](C:%5Cwork%5Cnotes.md) and [main.rs](./src/main.rs) first",
    );
    assert_eq!(words, "Read notes.md and main.rs first");
    assert_eq!(
        super::draft_words("a [b] <c> [d](https://x.dev) e"),
        "a [b] <c> [d](https://x.dev) e"
    );
}

#[test]
fn the_working_section_stands_where_the_setting_puts_it() {
    for (on_top, want) in [
        (false, ["t0-0", "t0-1", "t0-2"]),
        (true, ["t0-2", "t0-0", "t0-1"]),
    ] {
        let mut ui = listing(1, 3, 700.0, false);
        ui.update(|state, _| {
            state.settings.working_on_top = on_top;
            state.threads[0].thread.shelf.pin = Some(1);
            state.threads[2].activity = ThreadActivity::Running;
            state.expanded.insert("sidebar-working".into());
        });
        settle(&mut ui);
        let order = crate::sidebar_list::thread_order(&ui.state);
        let order: Vec<_> = order.iter().map(|(_, id)| id.as_str()).collect();
        assert_eq!(order, want);
        // The rows' own places: the section with its thread, and the other two.
        let top = |key: &str| rect(&ui, key)[1];
        let working = top("sidebar-working");
        assert_eq!(working < top("thread-t0-0"), on_top);
        assert_eq!(working < top("thread-t0-1"), on_top);
        assert!(working < top("thread-t0-2"));
        // On top it is no shelf: only a shelf sends the list to the bottom.
        let room = rect(&ui, "sidebar-scroll")[1];
        assert!(
            top(if on_top {
                "sidebar-working"
            } else {
                "thread-t0-0"
            }) - room
                < 60.0
        );
        assert!(top("thread-t0-1") - room < 400.0);
    }
}
