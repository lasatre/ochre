//! The main area while there is no thread at all: what a newcomer can do first. It names the
//! projects there are (the sidebar lists threads only), and offers what this computer has to
//! bring in: T3 Code's database, the agents' saved sessions, and the Welcome page again. After
//! T3's `NoProjectsHero`, which offers only a project.

use ochre_core::Project;
use ochre_i18n::{jsx, t};
use ochre_wire::projects::ImportSummary;
use rune::{Align, El, ScrollSpec, TextStyle, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;

/// The most projects listed; with more than that, one row less and a way to all of them.
const LISTED: usize = 5;
const WIDTH: f32 = 560.0;

#[derive(Default)]
pub(crate) struct Start {
    asked: bool,
    /// T3 Code's database is on this computer.
    t3_found: bool,
    /// The running import was started while there was no thread: say how it went even if this
    /// screen is gone by then.
    pub(crate) importing: bool,
}

/// No thread anywhere (archived ones count), and none being written.
pub(crate) fn shown(state: &AppState) -> bool {
    let none = state.threads.is_empty() && state.archived.is_empty();
    (none || state.projects.is_empty())
        && state.thread.is_none()
        && state.selected.is_none()
        && state.draft_project.is_none()
}

/// Which projects to name, and whether there are more.
fn listed(all: usize) -> (usize, bool) {
    if all > LISTED {
        (LISTED - 1, true)
    } else {
        (all, false)
    }
}

impl AppState {
    /// Looks once for T3 Code's database when there is no thread. A window on another device
    /// cannot set this computer up, as with Welcome.
    pub(crate) fn probe_start(&mut self) {
        if self.start.asked || !shown(self) || !self.platform.capabilities().local_files {
            return;
        }
        self.start.asked = true;
        self.call_then::<ochre_wire::method::T3DatabaseFound>(
            ochre_wire::Empty {},
            |state, found| state.start.t3_found = found.is_ok_and(|f| f.found),
        );
    }

    /// The T3 Code import is over: its result shows beside the button, or in a toast when the
    /// threads it brought took this screen away.
    pub(crate) fn t3_imported(&mut self, done: Result<ImportSummary, String>) {
        self.importing = false;
        let from_here = std::mem::take(&mut self.start.importing);
        let line = t3_result(&done);
        if let Ok(s) = done
            && from_here
            && s.threads > 0
        {
            self.toast(
                t!(
                    "{count, plural, one {Imported {count} thread} other {Imported {count} threads}}",
                    count = s.threads
                ),
                (s.inner_threads + s.lost_threads > 0).then(|| line.clone()),
                false,
                ochre_wire::source_control::Cta::None,
            );
        }
        self.import_status = Some(line);
    }

    /// Whether the host has said what it has; an empty list means nothing before that.
    pub(crate) fn shell_known(&self) -> bool {
        self.platform.host_is_local() || self.client.is_synced() || self.client.kept_at().is_some()
    }
}

fn t3_result(done: &Result<ImportSummary, String>) -> String {
    match done {
        Ok(s) if s.projects + s.threads + s.turns + s.items == 0 => t!("Nothing new to import."),
        Ok(s) => {
            let mut parts = vec![t!(
                "Projects imported: {projects}. Threads imported: {threads}.",
                projects = s.projects,
                threads = s.threads
            )];
            if s.inner_threads > 0 {
                parts.push(t!(
                    "Side chats and the threads agents started for themselves stay in T3 Code."
                ));
            }
            if s.lost_threads > 0 {
                parts.push(t!(
                    "Threads that could not be imported: {count}.",
                    count = s.lost_threads
                ));
            }
            parts.join(" ")
        }
        Err(error) => t!("Import failed: {error}", error = error.clone()),
    }
}

pub(crate) fn page(state: &AppState, kit: &Kit) -> El {
    let page = col()
        .key("start-screen")
        .w_full()
        .h_full()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        // What scrolls stays clear of the window's buttons.
        .pt(if state.compact() {
            0.0
        } else {
            crate::frame::below(0.0)
        })
        .fill(kit.c.bg_base);
    if !state.shell_known() {
        return page;
    }
    let projects = crate::projects::pickable(state);
    let content = col()
        .w_full()
        .max_w(WIDTH)
        .px(if state.compact() { 16.0 } else { 32.0 })
        .py(if state.compact() { 24.0 } else { 48.0 })
        .items_center()
        .child(
            text(jsx!("What should we work on?"))
                .font(if state.compact() {
                    TextStyle::new(24.0, 600.0).lh(30.0)
                } else {
                    TextStyle::new(30.0, 600.0).lh(36.0)
                })
                .color(kit.c.text_base)
                .align(Align::Center)
                .wrap(),
        )
        .child(
            text(lead(state, projects.len()))
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .align(Align::Center)
                .wrap()
                .mt(4.0),
        )
        .children(match projects.as_slice() {
            [] => None,
            [only] => Some(one(state, kit, only)),
            several => Some(list(state, kit, several)),
        })
        .child(actions(state, kit, projects.is_empty()))
        .children(bring_in(state, kit));
    page.child(
        col()
            .key("start-body")
            .w_full()
            .grow(1.0)
            .shrink()
            .min_h(0.0)
            .items_center()
            .scroll(ScrollSpec::default())
            .child(el().grow(1.0))
            .child(content)
            .child(el().grow(1.0)),
    )
    .children(state.sidebar_hidden.then(|| {
        crate::view::icon_action_tx(
            &icons::SIDEBAR,
            format!("{} (Ctrl+B)", t!("Show sidebar")),
            kit,
            |state, _| state.sidebar_hidden = false,
        )
        .absolute(20.0, 8.0)
    }))
}

fn lead(state: &AppState, projects: usize) -> String {
    match projects {
        0 if state.scratch.available => t!("Add a project, or start without one."),
        0 => t!("Add a project to start your first thread."),
        1 => t!("Your project is ready for its first thread."),
        _ => t!("Pick a project to start your first thread."),
    }
}

/// The folder a project works in, or that it is gone.
fn place(state: &AppState, kit: &Kit, project: &Project) -> El {
    let root = crate::host_fs::host_path(&project.root);
    // A page learns what is on the host's disk a moment later: until its answer names the drive,
    // nothing is known to be missing.
    let answered = root
        .ancestors()
        .last()
        .is_some_and(|top| state.host_fs.is_dir(top));
    let line = if answered && !state.host_fs.is_dir(&root) {
        text(t!("Folder not found: {path}", path = project.root.clone())).color(kit.c.warning.fg)
    } else {
        text(project.root.clone()).color(kit.c.text_muted)
    };
    line.font(kit.ty.small).truncate().shrink().min_w(0.0)
}

fn new_thread_label(project: &Project) -> String {
    t!("New thread in {project}", project = project.name.clone())
}

fn one(state: &AppState, kit: &Kit, project: &Project) -> El {
    let id = project.id.clone();
    let label = new_thread_label(project);
    col()
        .w_full()
        .mt(24.0)
        .gap(8.0)
        .items_center()
        .child(
            row()
                .key("start-new-thread")
                .role("button")
                .label(label.clone())
                .help(project.root.clone())
                .focusable(true)
                .max_w(440.0)
                .min_w(0.0)
                .shrink()
                .h(tap(36.0))
                .px(14.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.lg)
                .fill(kit.c.bg_accent)
                .hover(kit.c.bg_accent.alpha(0.9))
                .on_press(move |state: &mut AppState| state.new_thread(id.clone()))
                .child(glyph(&icons::COMPOSE, 16.0, kit.c.submit_fg))
                .child(
                    text(label)
                        .font(kit.ty.ui_medium)
                        .color(kit.c.submit_fg)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                ),
        )
        .child(
            row()
                .max_w(440.0)
                .min_w(0.0)
                .child(place(state, kit, project)),
        )
}

fn list(state: &AppState, kit: &Kit, projects: &[&Project]) -> El {
    let (count, more) = listed(projects.len());
    let mut rows: Vec<El> = projects[..count]
        .iter()
        .map(|project| project_row(state, kit, project))
        .collect();
    if more {
        let label = t!(
            "{count, plural, one {Show all {count} projects} other {Show all {count} projects}}",
            count = projects.len()
        );
        rows.push(
            line(kit, "start-all-projects", label.clone())
                .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                    state.open_palette_view(crate::palette::View::NewThreadIn, tx)
                })
                .child(row().size(20.0, 20.0).center().child(glyph(
                    &icons::ELLIPSIS,
                    16.0,
                    kit.c.icon_muted,
                )))
                .child(text(label).font(kit.ty.ui).color(kit.c.text_muted)),
        );
    }
    let mut card = col()
        .key("start-projects")
        .w_full()
        .mt(24.0)
        .padding(4.0)
        .radius(kit.radius.xl)
        .border(1.0, kit.c.border_muted)
        .fill(kit.c.layer_01);
    for row in rows {
        card = card.child(row);
    }
    card
}

fn line(kit: &Kit, key: impl Into<String>, label: String) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .w_full()
        .min_h(tap(36.0))
        .px(10.0)
        .gap(12.0)
        .center_y()
        .radius(kit.radius.lg)
        .hover(kit.c.hover)
}

fn project_row(state: &AppState, kit: &Kit, project: &Project) -> El {
    let id = project.id.clone();
    line(
        kit,
        format!("start-project-{}", project.id),
        new_thread_label(project),
    )
    .py(6.0)
    .help(project.root.clone())
    .on_press(move |state: &mut AppState| state.new_thread(id.clone()))
    .child(crate::view::project_chip(state, kit, project, 20.0))
    .child(
        col()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .gap(2.0)
            .child(
                text(project.name.clone())
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base)
                    .truncate(),
            )
            .child(place(state, kit, project)),
    )
    .child(glyph(&icons::COMPOSE, 15.0, kit.c.icon_muted))
}

/// Add project, and Start without a project where it works.
fn actions(state: &AppState, kit: &Kit, first: bool) -> El {
    crate::layout::flow(row())
        .mt(if first { 24.0 } else { 12.0 })
        .gap(8.0)
        .justify_center()
        .child(
            Button::new(t!("Add project"))
                .control_size(ControlSize::Small)
                .variant(if first {
                    ButtonVariant::Submit
                } else {
                    ButtonVariant::GhostMuted
                })
                .icon(&icons::PLUS)
                .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.open_add_project(tx))
                .build(kit)
                .key("no-projects-add"),
        )
        .children(
            state
                .scratch
                .available
                .then(|| crate::scratch_ui::start_without_button(kit, first)),
        )
}

/// What this computer has to bring in, and the Welcome page.
fn bring_in(state: &AppState, kit: &Kit) -> Option<El> {
    if !state.platform.capabilities().local_files {
        return None;
    }
    let mut groups = Vec::new();
    if state.start.t3_found {
        groups.push(crate::welcome_projects::t3_rows(state, kit));
    }
    if let Some(sources) = state.welcome_sources() {
        groups.push(vec![crate::welcome_projects::lead_row(
            kit,
            "start-sessions-row",
            &icons::FOLDER_SEARCH,
            &t!("Bring in your {sources} sessions", sources = sources),
            t!(
                "Looks through the session history on this computer. You choose the projects before anything is imported."
            ),
            outline(kit, jsx!("Find my projects"), "start-sessions", |state| {
                state.open_welcome_projects()
            }),
        )]);
    }
    groups.push(vec![crate::welcome_projects::lead_row(
        kit,
        "start-setup-row",
        &icons::TERMINAL,
        &t!("Set up your agents"),
        t!("See which coding agents are ready, install one or sign in."),
        outline(kit, jsx!("Set up"), "start-setup", AppState::open_welcome),
    )]);
    let mut section = col().key("start-bring-in").w_full().mt(32.0);
    for rows in groups {
        section = section.child(
            col()
                .w_full()
                .py(8.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
                .border_layout()
                .children(rows),
        );
    }
    Some(section)
}

fn outline(kit: &Kit, label: String, key: &'static str, on: fn(&mut AppState)) -> El {
    Button::new(label)
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Outline)
        .on_press(on)
        .build(kit)
        .key(key)
}

#[cfg(test)]
#[path = "start_screen_tests.rs"]
mod tests;
