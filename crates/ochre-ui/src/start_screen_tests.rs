use super::*;
use crate::palette::tests::state_with_threads;

/// A window over `count` projects and no thread.
fn window(count: usize) -> rune::Runtime<AppState> {
    let mut state = state_with_threads();
    state.threads.clear();
    let template = state.projects[0].clone();
    state.projects = (0..count)
        .map(|n| Project {
            id: format!("n{n}").as_str().into(),
            name: format!("Project {n}"),
            created_at: n as i64,
            ..template.clone()
        })
        .collect();
    let env = rune::Env::new(false, 1.0);
    let mut ui = rune::Runtime::new(state, crate::view::view, (1280.0, 900.0), env);
    ui.frame(0.0);
    ui
}

fn keys(ui: &rune::Runtime<AppState>) -> Vec<String> {
    ui.elements().into_iter().filter_map(|e| e.key).collect()
}

fn has(ui: &rune::Runtime<AppState>, key: &str) -> bool {
    keys(ui).iter().any(|k| k == key)
}

fn press(ui: &mut rune::Runtime<AppState>, key: &str) {
    let ([x, y, w, h], _) = ui.presented(key).expect(key);
    let (x, y) = (x + w / 2.0, y + h / 2.0);
    ui.pointer_move(x, y);
    ui.pointer_down(x, y);
    ui.pointer_up(x, y);
    ui.frame(0.1);
}

#[test]
fn it_shows_while_there_is_no_thread_and_archived_ones_count() {
    let mut state = state_with_threads();
    assert!(!shown(&state));
    let archived = std::mem::take(&mut state.threads);
    assert!(shown(&state));
    state.draft_project = Some("p1".into());
    assert!(!shown(&state), "a thread is being written");
    state.draft_project = None;
    state.archived = archived;
    assert!(!shown(&state));
}

#[test]
fn one_project_is_named_on_the_button_that_starts_a_thread_in_it() {
    let mut ui = window(1);
    let named = "New thread in Project 0";
    let texts: Vec<String> = ui.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t == named), "{texts:?}");
    press(&mut ui, "start-new-thread");
    assert_eq!(ui.state.draft_project, Some("n0".into()));
    assert!(!has(&ui, "start-screen"));
}

#[test]
fn several_projects_are_listed_newest_first_with_a_way_to_the_rest() {
    let rows = |ui: &rune::Runtime<AppState>| -> Vec<String> {
        keys(ui)
            .into_iter()
            .filter(|k| k.starts_with("start-project-"))
            .collect()
    };
    let ui = window(5);
    assert_eq!(rows(&ui).len(), 5);
    assert!(!has(&ui, "start-all-projects"));
    let mut ui = window(9);
    let expected = ["n8", "n7", "n6", "n5"].map(|n| format!("start-project-{n}"));
    assert_eq!(rows(&ui), expected);
    press(&mut ui, "start-all-projects");
    assert_eq!(
        ui.state.palette_view,
        [crate::palette::View::NewThreadIn],
        "all of them"
    );
    let mut ui = window(3);
    press(&mut ui, "start-project-n1");
    assert_eq!(ui.state.draft_project, Some("n1".into()));
}

#[test]
fn a_window_on_another_device_offers_nothing_of_the_hosts_computer() {
    let mut ui = window(1);
    assert!(has(&ui, "start-sessions") && has(&ui, "start-setup"));
    let page = crate::platform::StubPlatform::new("/page".into(), |_| {})
        .with_capabilities(crate::platform::Capabilities::BROWSER);
    ui.update(|s, _| s.platform = std::sync::Arc::new(page));
    ui.frame(0.1);
    assert!(has(&ui, "start-new-thread") && !has(&ui, "start-bring-in"));
}

#[test]
fn an_import_says_what_came_even_when_nothing_did() {
    let summary = |threads| ImportSummary {
        projects: 0,
        threads,
        turns: 0,
        items: 0,
        skipped_in_source: 2,
        inner_threads: 1,
        lost_threads: 0,
    };
    let mut state = state_with_threads();
    state.start.importing = true;
    state.t3_imported(Ok(summary(3)));
    assert_eq!(
        state.toasts.len(),
        1,
        "the screen it was started on is gone"
    );
    assert_eq!(state.toasts[0].title, "Imported 3 threads");
    state.toasts.clear();
    state.start.importing = true;
    state.t3_imported(Ok(summary(0)));
    assert_eq!(
        state.import_status.as_deref(),
        Some("Nothing new to import.")
    );
    state.t3_imported(Err("no database".into()));
    assert_eq!(
        state.import_status.as_deref(),
        Some("Import failed: no database")
    );
    assert!(state.toasts.is_empty() && !state.importing);
}
