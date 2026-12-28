#![allow(clippy::unwrap_used, reason = "tests")]

use super::*;
use crate::fake_host::FakeHost;
use crate::machines::tests::{Window, host, offline, there, window_of};
use crate::scope_picker::trigger_label;
use ochre_client::ConnectionState;
use ochre_wire::settings::Settings;
use rune::Tx;

const KEY: &str = "7f3c7b0a-52a4-4a3e-9d53-0d1f5a6b7c01";
const APP: &str = "github.com/acme/app";

/// A host with these projects: what they are called, their repository, and where in it.
fn with(voice: &str, projects: &[(&str, &str, &str)]) -> FakeHost {
    let mut host = host(voice, Settings::default());
    let shell = host.shell.as_mut().unwrap();
    shell.projects.clear();
    for (i, (name, key, path)) in projects.iter().enumerate() {
        let id = format!("p{}", i + 1);
        let mut project = crate::palette::tests::project(&id, name);
        project.created_at = -(i as i64);
        shell.projects.push(project);
        if !key.is_empty() {
            let repository = RepositoryIdentity {
                key: (*key).into(),
                path: (*path).into(),
                name: Some("Acme/App".into()),
                url: Some(format!("git@{}.git", key.replacen('/', ":", 1))),
            };
            host.slices
                .repositories
                .insert(id.as_str().into(), repository);
        }
    }
    host
}

fn at(start: ConnectionState, here: &[(&str, &str, &str)], far: &[(&str, &str, &str)]) -> Window {
    let connected = start.is_connected();
    let mut w = window_of(start, &[KEY], with("Here", here), with("There", far));
    if connected {
        w.until("the other machine", |s| {
            s.at(&there()).is_some_and(|s| s.threads.len() == 2)
        });
    }
    w.settle();
    w
}

fn two(here: &[(&str, &str, &str)], far: &[(&str, &str, &str)]) -> Window {
    at(ConnectionState::Connected, here, far)
}

/// The groups of the picker: what each is called and how many projects are in it.
fn groups(w: &Window) -> Vec<(String, usize)> {
    let state = &w.ui.state;
    let all = crate::sidebar_list::shown(state)
        .into_iter()
        .flat_map(|on| {
            crate::projects::pickable(on)
                .into_iter()
                .map(move |p| (on, p))
        });
    let named = |group: &Group| (AppState::group_name(group), group.len());
    state.grouped(all).iter().map(named).collect()
}

fn threads(w: &Window) -> usize {
    crate::sidebar_list::list(&w.ui.state, "").rows.len()
}

fn found(names: &[(&str, usize)]) -> Vec<(String, usize)> {
    names.iter().map(|(name, n)| ((*name).into(), *n)).collect()
}

#[test]
fn a_repository_on_two_machines_is_one_project_in_the_picker() {
    let mut w = two(&[("Shop", APP, "")], &[("Shop", APP, "")]);
    assert_eq!(groups(&w), found(&[("Shop", 2)]));
    w.ui.update(|state, _| state.open_scope_picker());
    w.settle();
    assert!(w.shows("On Garage"));
    // Add, All, and the one project.
    assert!(w.ui.presented("scope-row-3").is_none());
    w.click("scope-row-2");
    assert_eq!(w.ui.state.all_scope().len(), 2);
    assert_eq!(trigger_label(&w.ui.state), "Projects: Shop");
    assert_eq!(threads(&w), 4);

    // A new thread starts in front, wherever that is.
    let start = |state: &mut AppState, tx: &mut Tx| state.sidebar_new_thread(false, tx);
    w.ui.update(start);
    assert_eq!(w.ui.state.place, None);
    w.go(&there());
    w.ui.update(start);
    assert_eq!(w.ui.state.place, there());
    assert_eq!(w.ui.state.draft_project, Some("p1".into()));
}

#[test]
fn forks_and_projects_without_a_remote_stay_apart() {
    let fork = "github.com/ada/app";
    let w = two(
        &[("Shop", APP, ""), ("Notes", "", "")],
        &[("Shop", fork, ""), ("Notes", "", "")],
    );
    let apart = [("Shop", 1), ("Notes", 1), ("Shop", 1), ("Notes", 1)];
    assert_eq!(groups(&w), found(&apart));
}

#[test]
fn the_folders_of_a_repository_are_one_project_or_each_its_own() {
    let mut w = two(
        &[("App", APP, ""), ("Web", APP, "apps/web")],
        &[("Web", APP, "Apps/Web")],
    );
    assert_eq!(groups(&w), found(&[("Acme/App", 3)]));
    let rule = |w: &mut Window, mode| {
        w.ui.update(move |state, _| state.settings.project_grouping = mode);
    };
    rule(&mut w, ProjectGrouping::RepositoryPath);
    assert_eq!(groups(&w), found(&[("App", 1), ("Web", 2)]));
    rule(&mut w, ProjectGrouping::Separate);
    assert_eq!(groups(&w), found(&[("App", 1), ("Web", 1), ("Web", 1)]));

    // A project's own rule goes before that of all.
    rule(&mut w, ProjectGrouping::Repository);
    w.ui.update(|state, _| {
        let overrides = &mut state.settings.project_grouping_overrides;
        overrides.insert("p2".into(), ProjectGrouping::Separate);
    });
    assert_eq!(groups(&w), found(&[("Acme/App", 2), ("Web", 1)]));
}

#[test]
fn a_new_thread_picks_a_repository_once() {
    let mut w = two(
        &[("Shop", APP, "")],
        &[("Shop", APP, ""), ("Barn", "git.test/a/barn", "")],
    );
    w.ui.update(|state, tx| state.open_palette_view(crate::palette::View::NewThreadIn, tx));
    let rows = crate::palette::rows(&w.ui.state);
    let projects = rows
        .iter()
        .filter(|r| ["Shop", "Barn"].contains(&&*r.title));
    let on: Vec<_> = projects.map(|r| (r.title.clone(), r.on.clone())).collect();
    assert_eq!(on.len(), 2, "{on:?}");
    assert_eq!(on[1], ("Barn".into(), Some(there())));
}

#[test]
fn the_scope_takes_in_a_machine_that_answers_later() {
    let mut w = at(offline(), &[("Shop", APP, "")], &[("Shop", APP, "")]);
    w.ui.update(|state, _| state.toggle_scope(&[(None, "p1".into())]));
    w.link_is(ConnectionState::Connected);
    w.until("both checkouts", |s| s.all_scope().len() == 2);
}

#[test]
fn a_pin_is_for_every_checkout() {
    let mut w = two(&[("Shop", APP, "")], &[("Shop", APP, "")]);
    w.ui.update(|state, _| state.open_scope_picker());
    w.settle();
    let ([x, y, width, height], _) = w.ui.presented("scope-row-2").unwrap();
    w.ui.secondary_down(x + width / 3.0, y + height / 2.0);
    w.ui.secondary_up(x + width / 3.0, y + height / 2.0);
    w.settle();
    w.click("menu-item-pin");
    w.settle();
    let (here, garage) = (w.here.clone(), w.garage.clone());
    w.until("both hosts", |_| {
        here.was_asked("project_update") && garage.was_asked("project_update")
    });
}
