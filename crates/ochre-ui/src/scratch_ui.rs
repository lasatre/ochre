//! T3's threads without a project ("No project") in the interface: starting one, the draft hero
//! with its project selector, the empty home's button, and "Turn into project". The engine side
//! is `ochre_engine::scratch`.

use ochre_core::{Project, ProjectId, ThreadId};
use ochre_i18n::{jsx, t};
use rune::{El, Icon, TextStyle, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::{AppState, Incoming};
use crate::{icons, view};

/// The built-in project's stored name; surfaces show [`no_project_label`].
pub(crate) const NO_PROJECT: &str = "No project";

/// What every surface calls the built-in project.
pub(crate) fn no_project_label() -> String {
    t!("No project")
}

/// What the interface knows about the "No project" project.
#[derive(Default)]
pub(crate) struct Scratch {
    /// Threads without a project work here: the home is outside every git work tree. Asked once
    /// at start (it runs git); a later start that succeeds sets it too.
    pub(crate) available: bool,
    /// The project, once it exists.
    pub(crate) id: Option<ProjectId>,
    starting: bool,
    turning: bool,
}

/// The icon "No project" starts with, and Reset brings back (T3's `SCRATCH_PROJECT_ICON`).
pub(crate) fn default_icon() -> ochre_core::ProjectIcon {
    ochre_core::ProjectIcon::Lucide {
        name: "message-square-dashed".into(),
        color: "gray".into(),
    }
}

/// T3's `MessageSquareDashedIcon`.
pub(crate) fn dashed_message() -> &'static Icon {
    crate::projects::lucide_icon("message-square-dashed").unwrap_or(&icons::MESSAGE)
}

impl AppState {
    /// Asks whether this home allows threads without a project (once; runs git).
    pub(crate) fn probe_scratch(&mut self) {
        let state = self.client.slices().scratch.clone();
        self.scratch.available = state.available;
        self.scratch.id = state.project_id;
    }

    /// Finds the project in the list; call after `projects` changes.
    pub(crate) fn sync_scratch_id(&mut self) {
        if !self.scratch.available {
            self.scratch.id = None;
            return;
        }
        self.call_then::<ochre_wire::method::ScratchStateRead>(
            ochre_wire::Empty {},
            |state, answer| {
                if let Ok(answer) = answer {
                    state.scratch.id = answer.project_id;
                }
            },
        );
    }

    pub(crate) fn is_scratch(&self, id: &ProjectId) -> bool {
        self.scratch.id.as_ref() == Some(id)
    }

    /// The open draft or thread belongs to "No project".
    pub(crate) fn in_scratch(&self) -> bool {
        let project = match &self.thread {
            Some(thread) => Some(&thread.summary.thread.project_id),
            None => self.draft_project.as_ref(),
        };
        project.is_some_and(|id| self.is_scratch(id))
    }

    /// T3's `startScratchThread`: makes the project when needed, then opens a draft in it.
    /// `false` when this home cannot start one (the key then goes on).
    pub(crate) fn start_scratch_thread(&mut self) -> bool {
        if !self.scratch.available {
            return false;
        }
        if self.scratch.starting {
            return true;
        }
        self.scratch.starting = true;
        let client = self.client.clone();
        self.spawn_message(async move {
            Incoming::ScratchStarted(
                client
                    .call::<ochre_wire::method::ScratchEnsure>(ochre_wire::Empty {})
                    .await
                    .map(|created| created.project_id)
                    .map_err(|error| crate::client_calls::engine_text(&error)),
            )
        });
        true
    }

    pub(crate) fn scratch_started(&mut self, result: Result<ProjectId, String>) {
        self.scratch.starting = false;
        match result {
            Ok(project_id) => {
                self.scratch.available = true;
                self.projects = self.read_projects();
                self.lists_changed();
                self.scratch.id = Some(project_id.clone());
                self.new_thread(project_id);
            }
            Err(error) => self.toast(
                t!("Could not start without a project"),
                Some(if error.is_empty() {
                    t!("An error occurred.")
                } else {
                    error
                }),
                true,
                ochre_wire::source_control::Cta::None,
            ),
        }
    }

    /// A No project thread with its own folder can become a project.
    pub(crate) fn can_turn_into_project(&self, thread: &ochre_core::Thread) -> bool {
        thread.worktree.is_some() && self.is_scratch(&thread.project_id)
    }

    pub(crate) fn turn_into_project(&mut self, thread_id: ThreadId) {
        if self.scratch.turning {
            return;
        }
        let Some(title) = self
            .threads
            .iter()
            .chain(self.archived.iter())
            .find(|s| s.thread.id == thread_id)
            .map(crate::view::non_empty_title)
        else {
            return;
        };
        self.scratch.turning = true;
        let client = self.client.clone();
        self.spawn_message(async move {
            Incoming::ProjectTurned {
                title,
                result: client
                    .call::<ochre_wire::method::ProjectFromThread>(ochre_wire::ThreadParams {
                        thread_id,
                    })
                    .await
                    .map(|_| ())
                    .map_err(|error| crate::client_calls::engine_text(&error)),
            }
        });
    }

    pub(crate) fn project_turned(&mut self, title: String, result: Result<(), String>) {
        self.scratch.turning = false;
        match result {
            Ok(()) => self.toast(
                t!("Project created"),
                Some(title),
                false,
                ochre_wire::source_control::Cta::None,
            ),
            Err(error) => self.toast(
                t!("Could not turn thread into a project"),
                Some(if error.is_empty() {
                    t!("An error occurred.")
                } else {
                    error
                }),
                true,
                ochre_wire::source_control::Cta::None,
            ),
        }
    }

    /// Moves the open draft to another project, taking its prompt along (T3's
    /// `moveDraftToProject`).
    pub(crate) fn move_draft_to_project(&mut self, project_id: ProjectId) {
        if self.draft_project.as_ref() == Some(&project_id) {
            return;
        }
        let old_key = self.draft_key();
        self.extra.groups.next = self.extra.groups.draft.clone();
        let prompt = crate::commands::serialize(&self.cs().edit);
        self.new_thread(project_id);
        if !prompt.is_empty() {
            crate::commands::restore(&mut self.cs_mut().edit, &prompt);
            self.composer_changed();
            if let Some(key) = old_key {
                self.memory.set_draft(&key, "");
            }
        }
    }
}

pub(crate) fn heading(weight: f32) -> TextStyle {
    TextStyle::new(30.0, weight).lh(36.0)
}

/// The draft's project selector: T3's `ComboboxTrigger` showing the project, opening a search.
fn selector(kit: &Kit, label: &str, style: TextStyle) -> El {
    row()
        .key("draft-project-trigger")
        .role("button")
        .label(t!("Choose a project"))
        .focusable(true)
        .px(6.0)
        .gap(4.0)
        .center_y()
        .min_w(0.0)
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
            state.open_palette_view(crate::palette::View::DraftProject, tx)
        })
        .child(
            text(label.to_owned())
                .font(style)
                .color(kit.c.text_base)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .child(view::glyph(&icons::CHEVRON_DOWN, 14.0, kit.c.icon_faint))
}

/// The body of a new thread before its first message: T3's `DraftHeroHeadline`.
pub(crate) fn draft_hero(state: &AppState, kit: &Kit, project: Option<&Project>) -> El {
    let scratch_draft = project.is_some_and(|p| state.is_scratch(&p.id));
    if scratch_draft && state.in_triage_draft() {
        return crate::triage_ui::draft_hero(state, kit);
    }
    let plain = |label: String| text(label).font(heading(400.0)).color(kit.c.text_base);
    let headline = match project {
        Some(_) if scratch_draft => plain(jsx!("What should we work on?")),
        _ => plain(t!("What should we build?")),
    };
    let headline = match project {
        Some(p) if !scratch_draft => {
            // One sentence for translators; the selector sits where the project goes.
            const SLOT: &str = "\u{1}";
            let sentence = t!("What should we build in {project}?", project = SLOT);
            let (before, after) = sentence.split_once(SLOT).unwrap_or((sentence.as_str(), ""));
            crate::layout::flow(row())
                .key("draft-heading")
                .gap(2.0)
                .center_y()
                .justify_center()
                .child(plain(before.trim().to_owned()))
                .child(selector(kit, &p.name, heading(500.0)))
                .child(plain(after.trim_end().to_owned()))
        }
        _ => row().child(headline),
    };
    let hero = col()
        .w_full()
        .grow(1.0)
        .center()
        .padding(28.0)
        .gap(8.0)
        .child(headline);
    if !state.scratch.available {
        return hero;
    }
    if scratch_draft {
        return hero.child(row().h(24.0).center_y().child(selector(
            kit,
            &no_project_label(),
            kit.ty.ui,
        )));
    }
    let mut link = Button::new(jsx!("or start without a project"))
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .on_press(|state: &mut AppState| {
            state.start_scratch_thread();
        })
        .build(kit)
        .key("draft-start-without-project");
    if let Some(shortcut) = state.shortcut_label("chat.newWithoutProject") {
        link = link.help(shortcut);
    }
    hero.child(link)
}

/// T3's `NoProjectsHero` second button; quiet beside a list of projects.
pub(crate) fn start_without_button(kit: &Kit, no_projects: bool) -> El {
    Button::new(jsx!("Start without a project"))
        .control_size(ControlSize::Small)
        .variant(if no_projects {
            ButtonVariant::Outline
        } else {
            ButtonVariant::GhostMuted
        })
        .icon(dashed_message())
        .on_press(|state: &mut AppState| {
            state.start_scratch_thread();
        })
        .build(kit)
        .key("no-projects-scratch")
}
