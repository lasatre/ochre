#![allow(clippy::unwrap_used, reason = "tests")]

use super::*;
use crate::fake_host::FakeHost;
use crate::machines::tests::{Window, host, offline, there, window_of};
use ochre_client::ConnectionState;
use ochre_wire::models::{ModelInfo, ModelList};
use ochre_wire::settings::Settings;
use rune::{Key, KeyEvent, Mods};

const KEY: &str = "7f3c7b0a-52a4-4a3e-9d53-0d1f5a6b7c01";

fn models(slugs: &[&str]) -> Vec<ModelList> {
    let model = |(i, slug): (usize, &&str)| ModelInfo {
        slug: (*slug).into(),
        name: slug.to_uppercase(),
        current: true,
        default: i == 0,
        ..ModelInfo::default()
    };
    let models: Vec<_> = slugs.iter().enumerate().map(model).collect();
    vec![ModelList {
        kind: ProviderKind::ClaudeCode,
        instance: None,
        unfiltered: models.clone(),
        models,
        names: Vec::new(),
        known: true,
        default_from_env: false,
        update_required: Vec::new(),
    }]
}

/// A host whose project is "Shop", with these models.
pub(crate) fn shop(voice: &str, slugs: &[&str]) -> FakeHost {
    let mut host = host(voice, Settings::default());
    host.shell.as_mut().unwrap().projects[0].name = "Shop".into();
    host.slices.models = models(slugs);
    host
}

pub(crate) fn two(here: FakeHost, garage: FakeHost) -> Window {
    let mut w = window_of(ConnectionState::Connected, &[KEY], here, garage);
    w.until("the other machine", |s| {
        s.at(&there()).is_some_and(|s| s.threads.len() == 2)
    });
    w.settle();
    w
}

/// This computer has the models `a` (its default) and `b`, the other one `slugs`.
fn drafting(slugs: &[&str]) -> Window {
    let garage = FakeHost {
        names: "far-",
        ..shop("There", slugs)
    };
    let mut w = two(shop("Here", &["a", "b"]), garage);
    w.ui.update(|state, _| state.new_thread("p1".into()));
    w.settle();
    w
}

pub(crate) fn pick(w: &mut Window, index: usize) {
    w.click("composer-machine");
    w.click(&format!("menu-item-machine-{index}"));
}

pub(crate) fn arrives(w: &mut Window) {
    w.until("the draft there", |s| s.place == there());
    w.settle();
}

pub(crate) fn said(w: &Window) -> Vec<String> {
    let toasts = w.ui.state.toasts.iter();
    toasts.map(|toast| toast.title.clone()).collect()
}

#[test]
fn a_draft_moves_with_its_words_and_leaves_nothing_behind() {
    let mut w = drafting(&["a", "b"]);
    w.type_text("fix the till");
    assert!(w.shows("Runs on This machine"));
    let mods = Mods {
        ctrl: true,
        shift: true,
        ..Mods::default()
    };
    w.ui.key(KeyEvent {
        key: Key::Text("H".into()),
        mods,
    });
    w.settle();
    w.click("menu-item-machine-1");
    arrives(&mut w);
    assert_eq!(w.typed(), "fix the till");
    assert_eq!(w.ui.state.draft_key().as_deref(), Some("draft:p1"));
    assert!(w.shows("Runs on Garage"));
    assert_eq!(w.ui.state.at(&None).unwrap().memory.draft("draft:p1"), "");
    assert!(said(&w).is_empty(), "{:?}", said(&w));

    // What was written there before stays, ahead of it.
    w.ui.update(|state, tx| assert!(state.bring_forward(&None, tx)));
    w.settle();
    w.type_text("and the door");
    pick(&mut w, 1);
    arrives(&mut w);
    assert_eq!(w.typed(), "fix the till\n\nand the door");
}

#[test]
fn a_file_still_being_saved_follows_to_the_other_machine() {
    let mut w = drafting(&["a", "b"]);
    w.type_text("read ");
    *w.here.slow.lock().unwrap() = Some("attachment_put");
    w.ui.update(|state, _| state.attach_bytes("notes.txt".into(), b"hello".to_vec()));
    w.settle();
    pick(&mut w, 1);
    assert_eq!(w.ui.state.place, None, "it waits for the file");
    assert!(w.shows("Moving to Garage..."));

    // Send waits too, and what is typed meanwhile comes along.
    w.send("and sum up");
    assert!(!w.here.was_asked("thread_launch"));
    *w.here.slow.lock().unwrap() = None;
    arrives(&mut w);
    assert_eq!(w.garage.asked_for("attachment_put").len(), 1);
    let files = &w.ui.state.main_composer.pending;
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].file, "far-kept.txt");
    let text = w.ui.state.main_composer.draft_text();
    assert!(
        text.contains("(attachment:far-kept.txt)") && text.contains("and sum up"),
        "{text:?}"
    );
    let left = w.ui.state.at(&None).unwrap();
    assert!(left.main_composer.pending.is_empty() && left.memory.draft("draft:p1").is_empty());
}

#[test]
fn a_send_that_waits_for_its_commands_sends_no_other_draft_of_the_project() {
    let mut w = drafting(&["a"]);
    w.type_text("half a thought");
    w.ui.update(|state, _| {
        state.extra.groups.next = Some(ochre_core::ThreadGroup {
            id: "g".into(),
            name: "Roof".into(),
            icon: None,
        });
        state.new_thread("p1".into());
        state.draft_worktree = true;
    });
    w.settle();
    *w.here.slow.lock().unwrap() = Some("layout_commands");
    w.send("fix the roof");
    w.ui.update(|state, _| {
        state.new_thread("p1".into());
        state.draft_worktree = true;
    });
    assert_eq!(w.typed(), "half a thought");
    *w.here.slow.lock().unwrap() = None;
    w.until("the notice", |s| !s.toasts.is_empty());
    w.settle();
    assert_eq!(said(&w), ["Message not sent"]);
    assert_eq!(w.typed(), "half a thought");
    assert!(!w.here.was_asked("thread_launch"));
}

#[test]
fn send_waits_for_a_file_and_for_the_branch_a_draft_came_with() {
    let mut w = drafting(&["a"]);
    *w.here.slow.lock().unwrap() = Some("attachment_put");
    w.ui.update(|state, _| state.attach_bytes("notes.txt".into(), b"hello".to_vec()));
    w.send("read this");
    assert_eq!(said(&w), ["Message not sent"]);
    *w.here.slow.lock().unwrap() = None;
    w.until("the file", |s| !s.main_composer.pending.is_empty());

    w.ui.update(|state, _| {
        state.toasts.clear();
        state.draft_worktree = true;
        state.extra.wanted_base = Some(("p1".into(), "release".into()));
        state.send_composer();
    });
    assert_eq!(said(&w), ["Message not sent"]);
    assert!(!w.here.was_asked("thread_launch"));
}

#[test]
fn a_move_ends_when_another_machine_with_the_same_project_comes_forward() {
    let mut w = drafting(&["a", "b"]);
    w.type_text("read ");
    *w.here.slow.lock().unwrap() = Some("attachment_put");
    w.ui.update(|state, _| state.attach_bytes("notes.txt".into(), b"hello".to_vec()));
    w.settle();
    pick(&mut w, 1);
    assert!(w.ui.state.machines_ui.moving.is_some());
    w.ui.update(|state, tx| {
        assert!(state.bring_forward(&there(), tx));
        state.new_thread("p1".into());
        state.move_tick(tx);
    });
    assert_eq!(w.ui.state.draft_key().as_deref(), Some("draft:p1"));
    assert!(w.ui.state.machines_ui.moving.is_none());
    let left = w.ui.state.at(&None).unwrap();
    assert!(left.memory.draft("draft:p1").starts_with("read"));
    *w.here.slow.lock().unwrap() = None;
}

#[test]
fn a_failed_copy_and_a_changed_mind_leave_the_draft_where_it_was() {
    let mut w = drafting(&["a"]);
    w.ui.update(|state, _| state.attach_bytes("notes.txt".into(), b"hello".to_vec()));
    w.until("the file", |s| !s.main_composer.pending.is_empty());
    *w.garage.slow.lock().unwrap() = Some("attachment_put");
    pick(&mut w, 1);
    assert!(w.shows("Moving to Garage..."));
    pick(&mut w, 0);
    assert!(!w.shows("Moving to Garage..."));

    pick(&mut w, 1);
    w.link_is(offline());
    w.until("the failure", |s| s.machines_ui.moving.is_none());
    assert_eq!(w.ui.state.place, None);
    assert_eq!(said(&w), ["Could not switch machine"]);
    assert_eq!(w.ui.state.main_composer.pending[0].file, "kept.txt");
}

#[test]
fn a_model_that_is_not_there_falls_back_and_says_so() {
    let mut w = drafting(&["a"]);
    w.ui.update(|state, _| state.pick_model(Some("b".into())));
    pick(&mut w, 1);
    arrives(&mut w);
    assert_eq!(said(&w), ["B is not available on Garage"]);
    assert_eq!(w.ui.state.model_shown(), "A");
}

#[test]
fn an_agent_turned_off_there_is_not_used_there() {
    let mut garage = shop("There", &["a", "b"]);
    let settings = garage.slices.settings.as_mut().unwrap();
    settings
        .providers
        .entry(ProviderKind::Codex)
        .or_default()
        .enabled = false;
    let mut w = two(shop("Here", &["a", "b"]), garage);
    w.ui.update(|state, _| {
        state.new_thread("p1".into());
        state.set_draft_provider(ProviderKind::Codex);
        state.pick_model(None);
    });
    w.settle();
    pick(&mut w, 1);
    arrives(&mut w);
    assert_eq!(w.ui.state.draft_provider, ProviderKind::ClaudeCode);
    assert_eq!(said(&w), ["Codex is not available on Garage"]);
}

#[test]
fn a_chosen_model_goes_along_and_another_default_is_told() {
    let mut w = drafting(&["b", "a"]);
    w.ui.update(|state, _| state.pick_model(Some("b".into())));
    pick(&mut w, 1);
    arrives(&mut w);
    assert_eq!(w.ui.state.picker_model_value().as_deref(), Some("b"));
    assert!(said(&w).is_empty(), "{:?}", said(&w));

    let mut w = drafting(&["b", "a"]);
    pick(&mut w, 1);
    arrives(&mut w);
    assert_eq!(said(&w), ["New threads on Garage use B"]);
}

#[test]
fn a_thread_goes_where_it_was_sent_though_that_machine_goes_away() {
    let mut w = drafting(&["a"]);
    pick(&mut w, 1);
    arrives(&mut w);
    w.link_is(offline());
    w.send("fix the till");
    assert!(w.ui.state.launching);
    assert_eq!(w.ui.state.place, there());
    // The machine cannot be changed under a message that was sent.
    assert!(!w.ui.state.may_choose_machine());
    w.ui.update(|state, tx| assert!(state.bring_forward(&None, tx)));
    w.settle();
    w.link_is(ConnectionState::Connected);
    w.until("the thread there", |s| {
        s.at(&there())
            .unwrap()
            .selected
            .as_ref()
            .is_some_and(|id| id.as_str() == "t2")
    });
    assert_eq!(w.garage.asked_for("thread_launch").len(), 1);
    assert!(!w.here.was_asked("thread_launch"));
    assert_eq!(w.ui.state.place, None, "and the window stays where it was");
}

#[test]
fn a_machine_without_the_project_asks_for_one_and_one_that_is_away_is_no_choice() {
    let mut garage = shop("There", &["a"]);
    garage.shell.as_mut().unwrap().projects[0].name = "Barn".into();
    let mut w = two(shop("Here", &["a"]), garage);
    w.ui.update(|state, _| state.new_thread("p1".into()));
    w.settle();
    w.type_text("hello");
    w.click("composer-machine");
    assert!(w.shows("Garage \u{b7} Choose a project"));
    w.click("menu-item-machine-1");
    assert!(w.ui.state.palette_open);
    let rows = crate::palette::rows(&w.ui.state);
    assert_eq!(rows[0].title, "Barn");
    w.click("palette-row-0");
    arrives(&mut w);
    assert_eq!(w.typed(), "hello");

    w.ui.update(|state, tx| {
        state.bring_forward(&None, tx);
        state.new_thread("p1".into());
    });
    w.link_is(offline());
    pick(&mut w, 1);
    assert!(w.ui.state.machines_ui.moving.is_none() && w.ui.state.place.is_none());
}

#[test]
fn the_palette_and_recent_threads_go_through_all_machines() {
    let mut w = two(shop("Here", &["a"]), shop("There", &["a"]));
    w.ui.update(|state, tx| state.toggle_palette(tx));
    w.type_text("There t2");
    let rows = crate::palette::rows(&w.ui.state);
    let at = rows.iter().position(|r| r.title == "There t2").unwrap();
    assert_eq!(rows[at].detail.as_deref(), Some("Shop \u{b7} Garage"));
    w.ui.update(move |state, tx| {
        state.palette_active = at;
        state.palette_execute(tx);
    });
    w.settle();
    let shown = |w: &Window| {
        let state = &w.ui.state;
        (
            state.place.is_some(),
            state.selected.clone().unwrap().to_string(),
        )
    };
    assert_eq!(shown(&w), (true, "t2".into()));

    // Ctrl+Tab goes back over machines and forth again.
    w.ui.update(|state, tx| assert!(state.recent_tab(false, tx)));
    assert_eq!(shown(&w), (false, "t1".into()));
    w.ui.update(|state, tx| assert!(state.recent_tab(false, tx)));
    assert_eq!(shown(&w), (true, "t2".into()));

    // A project of the other machine starts its thread there.
    w.ui.update(|state, tx| {
        state.bring_forward(&None, tx);
        state.open_palette_view(crate::palette::View::NewThreadIn, tx);
        let rows = crate::palette::rows(state);
        state.palette_active = rows.iter().position(|r| r.on == Some(there())).unwrap_or(0);
        state.palette_execute(tx);
    });
    assert!(w.ui.state.place.is_some() && w.ui.state.draft_project.is_some());
}

fn repository(key: &str, path: &str) -> ochre_wire::repository_identity::RepositoryIdentity {
    ochre_wire::repository_identity::RepositoryIdentity {
        key: key.into(),
        path: path.into(),
        name: Some("Acme/Shop".into()),
        url: Some("https://git.test/Acme/Shop.git".into()),
    }
}

#[test]
fn the_same_repository_is_the_same_project_whatever_it_is_called() {
    let (mut here, mut garage) = (shop("Here", &["a"]), shop("There", &["a"]));
    let key = "git.test/acme/shop";
    here.slices.repositories = [("p1".into(), repository(key, "till"))].into();
    let shell = garage.shell.as_mut().unwrap();
    shell.projects = ["Whole", "Counter", "Shop"]
        .into_iter()
        .enumerate()
        .map(|(i, name)| crate::palette::tests::project(&format!("p{}", i + 1), name))
        .collect();
    garage.slices.repositories = [
        ("p1".into(), repository(key, "")),
        ("p2".into(), repository(key, "till")),
        // Of the same name, but a fork.
        ("p3".into(), repository("git.test/ada/shop", "till")),
    ]
    .into();
    let mut w = two(here, garage);
    w.ui.update(|state, _| state.new_thread("p1".into()));
    w.settle();
    w.click("composer-machine");
    assert!(!w.shows("Add to another machine"));
    w.click("menu-item-machine-1");
    arrives(&mut w);
    assert_eq!(w.ui.state.draft_project, Some("p2".into()));
}

#[test]
fn a_machine_without_the_repository_clones_it_and_the_draft_goes_on_there() {
    let (mut here, mut garage) = (shop("Here", &["a"]), shop("There", &["a"]));
    here.slices.repositories = [("p1".into(), repository("git.test/acme/shop", "till"))].into();
    garage.slices.repositories = [("p1".into(), repository("git.test/ada/shop", ""))].into();
    let shell = garage.shell.as_mut().unwrap();
    // What the clone becomes.
    let made = crate::palette::tests::project("p9", "till");
    shell.projects.push(made);
    let mut w = two(here, garage);
    w.ui.update(|state, _| state.new_thread("p1".into()));
    w.settle();
    w.type_text("fix the till");
    w.click("composer-machine");
    w.click("menu-item-add-project");
    assert!(w.shows("Clone to Garage"));
    assert!(w.shows("https://git.test/Acme/Shop.git"));
    w.ui.update(|state, _| {
        let adding = state.machines_ui.adding.as_mut().unwrap();
        adding.type_folder("/srv/code");
    });
    w.settle();

    // The host's reason stays in the dialog, and it can be tried again.
    *w.garage.refuses.lock().unwrap() = Some("project_clone");
    w.click("add-machine-clone");
    w.until("the reason", |s| {
        s.machines_ui.adding.as_ref().is_some_and(|a| a.failed())
    });
    *w.garage.refuses.lock().unwrap() = None;
    w.settle();
    w.click("add-machine-clone");
    arrives(&mut w);
    assert!(w.ui.state.machines_ui.adding.is_none());
    assert_eq!(w.typed(), "fix the till");
    assert_eq!(w.ui.state.draft_project, Some("p9".into()));
    let asked = w.garage.asked_for("project_clone");
    assert_eq!(asked[1]["url"], "https://git.test/Acme/Shop.git");
    assert_eq!(asked[1]["subdirectory"], "till");
    assert_eq!(
        asked[1]["parent"].as_str().unwrap().replace('\\', "/"),
        "/srv/code"
    );
    assert!(!w.here.was_asked("project_clone"));
}
