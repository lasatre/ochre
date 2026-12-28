//! The command palette, after T3's `CommandPalette`: grouped results (Actions, Recent threads;
//! when searching also Suggestions, Threads and Projects) and sub-views reached from it, each
//! with a back arrow: Sources (add a project), Projects (new thread in...), New project, Git URL
//! and the folder browser.

use crate::broadcast::TextArea;
use ochre_core::{Project, ProjectId, ThreadId};
use ochre_i18n::{Msg, jsx, msg, t};
use rune::{Color, El, Icon, Key, KeyEvent, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::layout::tap;
use crate::machines::Place;
use crate::view::{non_empty_title, project_chip};
use crate::{folders, fuzzy, icons, theme};

/// A palette sub-view. The root is the empty stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum View {
    Sources,
    NewThreadIn,
    /// The draft's project selector: T3's "Search projects..." list.
    DraftProject,
    NewProject,
    GitUrl,
    /// T3's "Go to file" (`filePicker.toggle`).
    Files,
    /// T3's "Change theme" submenu.
    Themes,
    /// T3's "Change appearance" submenu.
    Appearance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaletteAction {
    NewThread,
    /// T3's "New thread without a project" (`chat.newWithoutProject`).
    NewScratchThread,
    /// T3's "Triage an issue".
    Triage,
    SearchContents,
    ToggleTerminal,
    ToggleDiff,
    ToggleSettings,
    OpenUsage,
    OpenPullRequests,
    OpenIssues,
    OpenWorkflows,
    ToggleThemeEditor,
    ArchiveCurrent,
    UnarchiveCurrent,
    DeleteCurrent,
    /// T3's "Show linked items": the thread's pull requests and issues in the right panel.
    ShowLinkedItems,
    /// T3's "Show subagents": the thread's subagents in the right panel.
    ShowSubagents,
    /// T3's "Pin project" / "Unpin project" on the current project.
    PinProject,
    /// T3's "Copy prompt link" and "Copy prompt link with repo and model".
    CopyPromptLink,
    CopyPromptLinkWithContext,
    /// T3's "Find in current thread".
    FindInThread,
    /// T3's "Link pull request to thread".
    LinkPullRequest,
    /// T3's "Restart agent session".
    RestartSession,
    /// A Settings page, found by searching its name.
    OpenSettingsPage(usize),
    /// One setting, found by searching its title.
    OpenSetting(usize),
    /// T3's "Find on page in browser".
    FindInBrowser,
    /// T3's "Copy PR link" / "Copy thread".
    CopyThreadReference,
    /// T3's "Copy thread": the thread's link, beside a row that copies something else.
    CopyThreadLink,
    /// T3's "Turn on boring sidebar" / "Turn off boring sidebar".
    ToggleBoringSidebar,
    /// T3's "Focus Next Workspace Area" / "Focus Previous Workspace Area".
    FocusNext,
    FocusPrevious,
    /// T3's "Project settings".
    ProjectSettings,
    /// T3's "Use T3 Code in another app (MCP)".
    UseInAnotherApp,
}

/// What picking a row does.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Target {
    Action(PaletteAction),
    Thread(ThreadId),
    /// A new thread in this project.
    Project(ProjectId),
    /// The open draft moves to this project.
    MoveDraft(ProjectId),
    Open(View),
    LocalFolder,
    Theme(String),
    Scheme(ochre_wire::settings::ColorScheme),
    CreateNamed(String),
    CloneUrl(String),
    /// A workspace file to open beside the chat.
    File(String),
    /// Another computer comes to the front.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    Machine(crate::machines::Place),
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "machines"))]
    AddMachine,
}

#[derive(Clone)]
pub(crate) enum Glyph {
    Icon(&'static Icon),
    Project(Box<Project>),
    Theme(Color, Color),
}

#[derive(Clone)]
pub(crate) struct Row {
    pub(crate) title: String,
    pub(crate) detail: Option<String>,
    pub(crate) keywords: String,
    pub(crate) glyph: Glyph,
    pub(crate) shortcut: Option<String>,
    /// When a thread last did something, shown as "5m ago".
    pub(crate) at: Option<ochre_core::Millis>,
    pub(crate) target: Target,
    /// The machine whose thread or project it is; `None` for the one in front.
    pub(crate) on: Option<Place>,
    /// A thread found by the words in a message: who wrote it and the text around them.
    pub(crate) found: Option<(ochre_wire::thread_search::Source, String)>,
}

pub(crate) struct Group {
    pub(crate) label: Msg,
    pub(crate) rows: Vec<Row>,
}

pub(crate) fn row_of(title: impl Into<String>, glyph: Glyph, target: Target) -> Row {
    Row {
        title: title.into(),
        detail: None,
        keywords: String::new(),
        glyph,
        shortcut: None,
        at: None,
        target,
        on: None,
        found: None,
    }
}

impl Row {
    fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
    pub(crate) fn keywords(mut self, keywords: impl Into<String>) -> Self {
        self.keywords = keywords.into();
        self
    }

    /// A row of the machine `on` in the palette of `state`: it says so unless that is this
    /// computer, and is found by that name.
    fn of(mut self, state: &AppState, on: &AppState) -> Self {
        if on.place != state.place {
            self.on = Some(on.place.clone());
        }
        if on.place.is_some() {
            let detail = self.detail.take().unwrap_or_default();
            self.detail = Some(state.with_machine(&on.place, &detail));
            self.keywords = format!("{} {}", self.keywords, state.name_of(&on.place));
        }
        self
    }

    /// The shortcut bound to `command` right now (T3's `shortcutCommand`).
    fn bound(mut self, state: &AppState, command: &str) -> Self {
        self.shortcut = state.shortcut_label(command);
        self
    }
}

/// The states of the window's machines, the one in front first.
fn machines(state: &AppState) -> Vec<&AppState> {
    let others = state.places();
    std::iter::once(state)
        .chain(
            others
                .iter()
                .filter(|place| **place != state.place)
                .filter_map(|place| state.at(place)),
        )
        .collect()
}

impl AppState {
    /// `what`, and which machine it is on unless that is this computer.
    pub(crate) fn with_machine(&self, place: &Place, what: &str) -> String {
        match place {
            Some(_) => format!("{what} \u{b7} {}", self.name_of(place)),
            None => what.to_owned(),
        }
    }
}

/// The project a plain "new thread" uses: the open thread's or draft's, else the first.
fn current_project(state: &AppState) -> Option<&Project> {
    let id = state.draft_project.clone().or_else(|| {
        state
            .thread
            .as_ref()
            .map(|t| t.summary.thread.project_id.clone())
    })?;
    state.projects.iter().find(|p| p.id == id)
}

fn actions(state: &AppState) -> Vec<Row> {
    let mut list = Vec::new();
    if let Some(project) =
        current_project(state).or_else(|| crate::projects::pickable(state).first().copied())
    {
        list.push(
            row_of(
                t!("New thread in {project}", project = project.name.clone()),
                Glyph::Icon(&icons::COMPOSE),
                Target::Action(PaletteAction::NewThread),
            )
            .keywords("new thread chat create draft")
            .bound(state, "chat.new"),
        );
    }
    if state.thread.is_some() || state.draft_project.is_some() {
        list.push(
            row_of(
                t!("Go to file"),
                Glyph::Icon(&icons::FILE_SEARCH),
                Target::Open(View::Files),
            )
            .keywords("go to file open file file picker find file quick open")
            .bound(state, "filePicker.toggle"),
        );
    }
    if state.thread.is_some() || state.draft_project.is_some() {
        list.push(
            row_of(
                t!("Search project contents"),
                Glyph::Icon(&icons::SEARCH),
                Target::Action(PaletteAction::SearchContents),
            )
            .keywords("search project find in files grep content search text search")
            .bound(state, "projectSearch.toggle"),
        );
    }
    if !state.projects.is_empty() {
        list.push(
            row_of(
                t!("New thread in..."),
                Glyph::Icon(&icons::COMPOSE),
                Target::Open(View::NewThreadIn),
            )
            .keywords("new thread project pick choose select"),
        );
    }
    if state.scratch.available {
        list.push(
            row_of(
                t!("New thread without a project"),
                Glyph::Icon(crate::scratch_ui::dashed_message()),
                Target::Action(PaletteAction::NewScratchThread),
            )
            .keywords("new thread no project without project none chat")
            .bound(state, "chat.newWithoutProject"),
        );
    }
    if state.scratch.available {
        list.push(
            row_of(
                t!("Triage an issue"),
                Glyph::Icon(&icons::BUG),
                Target::Action(PaletteAction::Triage),
            )
            .detail(t!(
                "An agent investigates an Ochre problem and helps file an issue"
            ))
            .keywords("triage bug issue report broken debug help support"),
        );
    }
    if state.composer_prompt_link(false).is_some() {
        list.push(
            row_of(
                t!("Copy prompt link"),
                Glyph::Icon(&icons::LINK),
                Target::Action(PaletteAction::CopyPromptLink),
            )
            .keywords("copy share prompt link"),
        );
        if state.composer_prompt_link(true).is_some() {
            list.push(
                row_of(
                    t!("Copy prompt link with repo and model"),
                    Glyph::Icon(&icons::LINK),
                    Target::Action(PaletteAction::CopyPromptLinkWithContext),
                )
                .keywords("copy share prompt link repository model"),
            );
        }
    }
    list.push(
        row_of(
            t!("Add project"),
            Glyph::Icon(&icons::FOLDER_PLUS),
            Target::Open(View::Sources),
        )
        .keywords("add project folder clone repository new"),
    );
    if state.selected.is_some() {
        list.push(
            row_of(
                t!("Toggle terminal"),
                Glyph::Icon(&icons::TERMINAL),
                Target::Action(PaletteAction::ToggleTerminal),
            )
            .bound(state, "terminal.toggle"),
        );
        list.push(
            row_of(
                t!("Toggle diff panel"),
                Glyph::Icon(&icons::PANEL),
                Target::Action(PaletteAction::ToggleDiff),
            )
            .bound(state, "diff.toggle"),
        );
    }
    list.push(
        row_of(
            t!("Settings"),
            Glyph::Icon(&icons::SETTINGS),
            Target::Action(PaletteAction::ToggleSettings),
        )
        .keywords("preferences appearance theme providers"),
    );
    list.extend(crate::machines::palette_rows(state));
    list.push(
        row_of(
            t!("Change theme"),
            Glyph::Icon(&icons::PALETTE),
            Target::Open(View::Themes),
        )
        .keywords("change theme appearance colors palette")
        .bound(state, "theme.select"),
    );
    list.push(
        row_of(
            t!("Toggle theme editor"),
            Glyph::Icon(&icons::PAINTBRUSH),
            Target::Action(PaletteAction::ToggleThemeEditor),
        )
        .keywords("theme appearance colors palette customize")
        .bound(state, "themeEditor.toggle"),
    );
    list.push(
        row_of(
            if state.settings.boring_sidebar {
                t!("Turn off boring sidebar")
            } else {
                t!("Turn on boring sidebar")
            },
            Glyph::Icon(&icons::FOLDER),
            Target::Action(PaletteAction::ToggleBoringSidebar),
        )
        .keywords(format!(
            "toggle boring sidebar group by project project folders {}",
            t!("Boring sidebar (group by project)")
        )),
    );
    list.push(
        row_of(
            t!("Change appearance"),
            Glyph::Icon(&icons::PALETTE),
            Target::Open(View::Appearance),
        )
        .keywords("change appearance light dark system mode toggle")
        .bound(state, "appearance.cycle"),
    );
    list.push(
        row_of(
            t!("Open usage"),
            Glyph::Icon(&icons::CHART),
            Target::Action(PaletteAction::OpenUsage),
        )
        .keywords("usage use tokens cost spend limits stats analytics")
        .bound(state, "usage.open"),
    );
    list.push(
        row_of(
            t!("Use Ochre in another app (MCP)"),
            Glyph::Icon(&icons::PLUG),
            Target::Action(PaletteAction::UseInAnotherApp),
        )
        .keywords("mcp connect agent claude codex cursor server tools another app integration"),
    );
    for (title, action, command) in [
        (
            t!("Focus Next Workspace Area"),
            PaletteAction::FocusNext,
            "workspace.focusNext",
        ),
        (
            t!("Focus Previous Workspace Area"),
            PaletteAction::FocusPrevious,
            "workspace.focusPrevious",
        ),
    ] {
        list.push(
            row_of(
                title.clone(),
                Glyph::Icon(&icons::MONITOR),
                Target::Action(action),
            )
            .keywords(format!("{title} accessibility navigation focus F6"))
            .bound(state, command),
        );
    }
    list.push(
        row_of(
            t!("Open pull requests"),
            Glyph::Icon(&icons::GIT_PR),
            Target::Action(PaletteAction::OpenPullRequests),
        )
        .keywords("pull requests pull request prs pr review merge branch"),
    );
    list.push(
        row_of(
            t!("Open issues"),
            Glyph::Icon(&icons::CIRCLE_DOT),
            Target::Action(PaletteAction::OpenIssues),
        )
        .keywords("issues issue tickets bugs tracker linear jira github"),
    );
    if state.settings.workflows_enabled {
        list.push(
            row_of(
                t!("Open workflows"),
                Glyph::Icon(&icons::WORKFLOW),
                Target::Action(PaletteAction::OpenWorkflows),
            )
            .keywords("workflows runs automation definitions needs you questions"),
        );
    }
    if let Some(project) = current_project(state) {
        list.push(
            row_of(
                if project.pinned_at.is_some() {
                    t!("Unpin project")
                } else {
                    t!("Pin project")
                },
                Glyph::Icon(&icons::PIN),
                Target::Action(PaletteAction::PinProject),
            )
            .detail(project.name.clone())
            .keywords("pin unpin project favorite"),
        );
    }
    if let Some(project) = current_project(state).or_else(|| state.projects.first()) {
        list.push(
            row_of(
                t!("Project settings"),
                Glyph::Icon(&icons::FOLDER),
                Target::Action(PaletteAction::ProjectSettings),
            )
            .detail(project.name.clone())
            .keywords(
                "project settings name icon scripts model workspace grouping checkout remove",
            ),
        );
    }
    if let Some(thread) = &state.thread {
        let title = non_empty_title(&thread.summary);
        if thread.summary.thread.archived {
            list.push(
                row_of(
                    t!("Unarchive current thread"),
                    Glyph::Icon(&icons::UNARCHIVE),
                    Target::Action(PaletteAction::UnarchiveCurrent),
                )
                .keywords(title.clone()),
            );
        } else {
            list.push(
                row_of(
                    t!("Archive current thread"),
                    Glyph::Icon(&icons::ARCHIVE),
                    Target::Action(PaletteAction::ArchiveCurrent),
                )
                .keywords(title.clone()),
            );
        }
        list.push(
            row_of(
                t!("Find in current thread"),
                Glyph::Icon(&icons::SEARCH),
                Target::Action(PaletteAction::FindInThread),
            )
            .keywords("find search messages plans")
            .bound(state, "chat.find"),
        );
        if state.browser_find_available() {
            list.push(
                row_of(
                    t!("Find on page in browser"),
                    Glyph::Icon(&icons::SEARCH),
                    Target::Action(PaletteAction::FindInBrowser),
                )
                .keywords("find search browser preview page")
                .bound(state, "preview.find"),
            );
        }
        {
            let pr = state.branch_pr();
            let surface = state.surface_reference();
            let (title, detail, keywords) = match (&surface, pr) {
                (Some(found), _) => (found.palette.clone(), found.value.clone(), found.keywords),
                (None, Some(pr)) => (
                    t!("Copy PR link"),
                    pr.url.clone(),
                    "copy pull request link reference",
                ),
                (None, None) => (
                    t!("Copy thread"),
                    format!(
                        "{} (thread {})",
                        thread.summary.thread.title, thread.summary.thread.id
                    ),
                    "copy thread thread id reference",
                ),
            };
            list.push(
                row_of(
                    title,
                    Glyph::Icon(&icons::LINK),
                    Target::Action(PaletteAction::CopyThreadReference),
                )
                .detail(detail)
                .keywords(keywords)
                .bound(state, "thread.copyReference"),
            );
            // T3 (#54976): the thread's own link stays findable when that row copies something else.
            if surface.is_some() || pr.is_some() {
                list.push(
                    row_of(
                        t!("Copy thread"),
                        Glyph::Icon(&icons::LINK),
                        Target::Action(PaletteAction::CopyThreadLink),
                    )
                    .detail(non_empty_title(&thread.summary))
                    .keywords("copy thread thread id link reference"),
                );
            }
        }
        list.push(
            row_of(
                t!("Link pull request to thread"),
                Glyph::Icon(&icons::LINK),
                Target::Action(PaletteAction::LinkPullRequest),
            )
            .keywords("link pull request pr attach stack"),
        );
        if !thread.summary.thread.pull_requests.is_empty()
            || !thread.summary.thread.issues.is_empty()
        {
            list.push(
                row_of(
                    t!("Show linked items"),
                    Glyph::Icon(&icons::LINK),
                    Target::Action(PaletteAction::ShowLinkedItems),
                )
                .keywords("pull requests issues linked stack prs"),
            );
        }
        if state.has_subagents() {
            list.push(
                row_of(
                    t!("Show subagents"),
                    Glyph::Icon(&icons::SUBAGENT),
                    Target::Action(PaletteAction::ShowSubagents),
                )
                .keywords("subagents agents lineage delegated children panel"),
            );
        }
        list.push(
            row_of(
                t!("Restart agent session"),
                Glyph::Icon(&icons::REFRESH),
                Target::Action(PaletteAction::RestartSession),
            )
            .keywords("restart reset reload agent session skills plugins mcp"),
        );
        list.push(
            row_of(
                t!("Delete current thread"),
                Glyph::Icon(&icons::TRASH),
                Target::Action(PaletteAction::DeleteCurrent),
            )
            .keywords(title),
        );
    }
    list
}

/// T3's `resolveThreadActivityTimestamp`: the later of the last message and the last run.
fn last_activity(summary: &ochre_wire::ThreadSummary) -> ochre_core::Millis {
    let run = summary.timing.map(|t| t.end.unwrap_or(t.start));
    summary
        .latest_user_message_at
        .max(run)
        .unwrap_or(summary.thread.updated_at)
}

fn thread_rows(state: &AppState) -> Vec<Row> {
    let on = machines(state);
    let several = on.len() > 1;
    let mut rows: Vec<Row> = on
        .into_iter()
        .flat_map(|on| threads_of(state, on))
        .collect();
    if several {
        rows.sort_by_key(|row| std::cmp::Reverse(row.at));
    }
    rows
}

fn threads_of(state: &AppState, on: &AppState) -> Vec<Row> {
    let open = |id: &ThreadId| on.place == state.place && state.selected.as_ref() == Some(id);
    on.threads
        .iter()
        .filter(|s| !open(&s.thread.id))
        .filter(|s| crate::sidebar::listed(s))
        .filter_map(|summary| {
            let project = on
                .projects
                .iter()
                .find(|p| p.id == summary.thread.project_id)?;
            let mut row = row_of(
                non_empty_title(summary),
                Glyph::Project(Box::new(project.clone())),
                Target::Thread(summary.thread.id.clone()),
            )
            .detail(project.name.clone())
            .keywords(format!(
                "{} {}",
                project.name,
                summary
                    .thread
                    .worktree
                    .as_ref()
                    .map_or("", |w| w.branch.as_str())
            ));
            row.at = Some(last_activity(summary));
            Some(row.of(state, on))
        })
        .collect()
}

/// A row for each Settings page, offered while searching (T3 lists every setting).
fn settings_rows(state: &AppState, query: &str) -> Vec<Row> {
    let mut rows = page_rows();
    let index = crate::settings_search::index(state);
    let words: Vec<String> = query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    rows.extend(
        index
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                let hay =
                    ochre_wire::search_fold::fold_search(&format!("{} {}", e.title, e.description));
                !words.is_empty()
                    && words
                        .iter()
                        .all(|w| hay.contains(&ochre_wire::search_fold::fold_search(w)))
            })
            .map(|(i, e)| {
                row_of(
                    e.title.clone(),
                    Glyph::Icon(&icons::SETTINGS),
                    Target::Action(PaletteAction::OpenSetting(i)),
                )
                .detail(t!(
                    "Settings · {section}",
                    section = crate::settings_search::where_label(e)
                ))
                .keywords(format!("{} settings preferences", e.description))
            }),
    );
    rows
}

fn page_rows() -> Vec<Row> {
    crate::settings_view::PAGES
        .iter()
        .enumerate()
        .map(|(index, page)| {
            let label = crate::settings_view::page_label(page);
            row_of(
                label.clone(),
                Glyph::Icon(&icons::SETTINGS),
                Target::Action(PaletteAction::OpenSettingsPage(index)),
            )
            .detail(t!("Settings · {section}", section = label))
            .keywords("settings preferences options")
        })
        .collect()
}

/// The threads whose messages hold the words, after the ones the title found (T3's
/// "Thread search" results in the palette).
fn message_rows(state: &AppState, query: &str, titled: &[Row]) -> Vec<Row> {
    machines(state)
        .into_iter()
        .flat_map(|on| messages_of(state, on, query, titled))
        .collect()
}

fn messages_of(state: &AppState, on: &AppState, query: &str, titled: &[Row]) -> Vec<Row> {
    let here = on.place == state.place;
    let place = (!here).then(|| on.place.clone());
    on.message_hits(query, &[])
        .unwrap_or_default()
        .iter()
        .filter_map(|hit| {
            let snippet = hit.snippet.clone()?;
            let summary = on
                .threads
                .iter()
                .find(|s| s.thread.id == hit.thread_id && crate::sidebar::listed(s))?;
            if (here && state.selected.as_ref() == Some(&hit.thread_id))
                || titled
                    .iter()
                    .any(|r| r.on == place && r.target == Target::Thread(hit.thread_id.clone()))
            {
                return None;
            }
            let project = on
                .projects
                .iter()
                .find(|p| p.id == summary.thread.project_id)?;
            let mut row = row_of(
                non_empty_title(summary),
                Glyph::Project(Box::new(project.clone())),
                Target::Thread(hit.thread_id.clone()),
            )
            .detail(project.name.clone());
            row.found = Some((hit.source, snippet));
            Some(row.of(state, on))
        })
        .collect()
}

/// Projects for a new thread: the current one first, then by latest thread activity; the first
/// nine get T3's Ctrl+1..9.
pub(crate) fn project_rows(state: &AppState, offer_scratch: bool) -> Vec<Row> {
    let current = current_project(state).map(|p| p.id.clone());
    // T3's pickers leave archived projects out and put pinned ones first, the current one
    // ahead of all.
    let mut projects = crate::projects::pickable_with_scratch(state);
    state.sort_projects(&mut projects);
    projects.sort_by_key(|p| current.as_ref() != Some(&p.id));
    let no_project_at = (offer_scratch && state.scratch.available).then(|| {
        no_project_index(
            &projects
                .iter()
                .map(|p| {
                    (
                        state.is_scratch(&p.id),
                        p.pinned_at.is_some(),
                        current.as_ref() == Some(&p.id),
                    )
                })
                .collect::<Vec<_>>(),
        )
    });
    projects.retain(|p| !state.is_scratch(&p.id));
    let mut rows: Vec<Row> = projects
        .into_iter()
        .map(|project| {
            let detail = match (current.as_ref() == Some(&project.id), project.pinned_at) {
                (true, _) => t!("Current · {path}", path = project.root.clone()),
                (false, Some(_)) => t!("Pinned · {path}", path = project.root.clone()),
                (false, None) => project.root.clone(),
            };
            row_of(
                project.name.clone(),
                Glyph::Project(Box::new(project.clone())),
                Target::Project(project.id.clone()),
            )
            .detail(detail)
            .keywords(project.root.clone())
            .of(state, state)
        })
        .collect();
    if let Some(at) = no_project_at {
        rows.insert(
            at.min(rows.len()),
            row_of(
                t!("No project"),
                Glyph::Icon(crate::scratch_ui::dashed_message()),
                Target::Action(PaletteAction::NewScratchThread),
            )
            .keywords("no project without project none")
            .bound(state, "chat.newWithoutProject"),
        );
    }
    rows.extend(projects_elsewhere(state, true, Target::Project));
    // Ctrl+1..9 number the rows as shown; the No project row keeps its own shortcut.
    for (index, row) in rows.iter_mut().enumerate().take(9) {
        if matches!(row.target, Target::Project(_)) {
            row.shortcut = Some(format!("Ctrl+{}", index + 1));
        }
    }
    rows
}

/// The projects of the other machines that answer, for a new thread there. With `once`, not those
/// that are the same as one listed before: its thread starts in front, and can still run there.
fn projects_elsewhere(
    state: &AppState,
    once: bool,
    target: impl Fn(ProjectId) -> Target,
) -> Vec<Row> {
    let listed = machines(state)
        .into_iter()
        .filter(|on| on.front || on.answers())
        .flat_map(|on| {
            crate::projects::pickable(on)
                .into_iter()
                .map(move |p| (on, p))
        });
    let shown: Vec<_> = if once {
        let mut groups = state.grouped(listed);
        groups.retain(|group| !group[0].0.front);
        groups.into_iter().map(|group| group[0]).collect()
    } else {
        listed.filter(|(on, _)| !on.front).collect()
    };
    let row = |(on, project): (&AppState, &Project)| {
        row_of(
            project.name.clone(),
            Glyph::Project(Box::new(project.clone())),
            target(project.id.clone()),
        )
        .detail(project.root.clone())
        .keywords(project.root.clone())
        .of(state, on)
    };
    shown.into_iter().map(row).collect()
}

/// T3's `newThreadNoProjectIndex`: where "No project" goes among the new-thread picker's
/// projects, given each one as (is No project, pinned, current): at its own place when it is
/// pinned or current, else after the pinned projects and the first unpinned one.
pub(crate) fn no_project_index(entries: &[(bool, bool, bool)]) -> usize {
    let projects = entries.iter().filter(|e| !e.0).count();
    if let Some(at) = entries.iter().position(|e| e.0)
        && (entries[at].1 || entries[at].2)
    {
        return entries[..at].iter().filter(|e| !e.0).count();
    }
    let pinned = entries.iter().filter(|e| !e.0 && e.1).count();
    (pinned + 1).min(projects)
}

/// The draft's project selector: every project but "No project", then Add project.
fn draft_project_rows(state: &AppState) -> Vec<Row> {
    let mut projects = crate::projects::pickable(state);
    state.sort_projects(&mut projects);
    let mut rows: Vec<Row> = projects
        .into_iter()
        .map(|project| {
            row_of(
                project.name.clone(),
                Glyph::Project(Box::new(project.clone())),
                Target::MoveDraft(project.id.clone()),
            )
            .detail(if state.draft_project.as_ref() == Some(&project.id) {
                t!("Current · {path}", path = project.root.clone())
            } else {
                project.root.clone()
            })
            .keywords(project.root.clone())
            .of(state, state)
        })
        .collect();
    rows.extend(projects_elsewhere(state, false, Target::MoveDraft));
    rows.push(
        row_of(
            t!("Add project"),
            Glyph::Icon(&icons::FOLDER_PLUS),
            Target::Open(View::Sources),
        )
        .keywords("add project folder clone repository new"),
    );
    rows
}

fn theme_rows() -> Vec<Row> {
    theme::themes()
        .iter()
        .map(|t| {
            row_of(
                t!("Change theme: {theme}", theme = crate::theme::name(t)),
                Glyph::Theme(t.light.get("accent"), t.dark.get("accent")),
                Target::Theme(t.id.clone()),
            )
            .keywords("theme appearance color")
        })
        .collect()
}

/// The theme in use for the appearance showing now.
fn current_theme(state: &AppState) -> String {
    let a = &state.settings.appearance;
    if theme::is_dark(a, state.system_dark.get()) {
        a.dark_theme.clone()
    } else {
        a.light_theme.clone()
    }
}

/// T3's "Change theme" list: every theme, the one in use marked "Current".
fn theme_choices(state: &AppState) -> Vec<Row> {
    let current = current_theme(state);
    theme::themes()
        .iter()
        .map(|t| {
            let r = row_of(
                crate::theme::name(t),
                Glyph::Theme(t.light.get("accent"), t.dark.get("accent")),
                Target::Theme(t.id.clone()),
            )
            .keywords("theme appearance color palette");
            if t.id == current {
                r.detail(jsx!("Current", context = "the theme or mode in use now"))
            } else {
                r
            }
        })
        .collect()
}

/// T3's "Change appearance" list: System, Light, Dark.
fn appearance_choices(state: &AppState) -> Vec<Row> {
    use ochre_wire::settings::ColorScheme;
    let current = state.settings.appearance.color_scheme;
    [
        (ColorScheme::System, t!("System")),
        (ColorScheme::Light, t!("Light")),
        (ColorScheme::Dark, t!("Dark")),
    ]
    .into_iter()
    .map(|(scheme, label)| {
        let r = row_of(label, Glyph::Icon(&icons::PALETTE), Target::Scheme(scheme))
            .keywords("appearance light dark system mode");
        if scheme == current {
            r.detail(jsx!("Current", context = "the theme or mode in use now"))
        } else {
            r
        }
    })
    .collect()
}

fn source_rows() -> Vec<Row> {
    vec![
        row_of(
            t!("New project"),
            Glyph::Icon(&icons::FOLDER_PLUS),
            Target::Open(View::NewProject),
        )
        .detail(t!("Start a new Git repository from a name")),
        row_of(
            t!("Local folder"),
            Glyph::Icon(&icons::FOLDER),
            Target::LocalFolder,
        )
        .detail(t!("Browse a folder on disk")),
        row_of(
            t!("Git URL"),
            Glyph::Icon(&icons::LINK),
            Target::Open(View::GitUrl),
        )
        .detail(t!("Clone from a remote URL")),
    ]
}

fn ranked(query: &str, rows: Vec<Row>) -> Vec<Row> {
    let rows: Vec<Row> = fuzzy::ranked(query, rows, |r| (r.title.clone(), r.keywords.clone()));
    rows
}

fn push(groups: &mut Vec<Group>, label: Msg, rows: Vec<Row>) {
    if !rows.is_empty() {
        groups.push(Group { label, rows });
    }
}

/// The groups the palette shows for its current view and query.
pub(crate) fn groups(state: &AppState) -> Vec<Group> {
    let query = state.palette_query.text.trim().to_owned();
    let mut groups = Vec::new();
    match state.palette_view.last() {
        None if query.is_empty() => {
            push(&mut groups, msg!("Actions"), actions(state));
            let mut recent = thread_rows(state);
            recent.truncate(8);
            push(&mut groups, msg!("Recent Threads"), recent);
        }
        None => {
            let mut found = actions(state);
            found.extend(settings_rows(state, &query));
            push(&mut groups, msg!("Actions"), ranked(&query, found));
            push(
                &mut groups,
                msg!("Suggestions"),
                ranked(&query, theme_rows()),
            );
            // A thread linked to the pull request or issue the query names comes first.
            let (mut threads, rest): (Vec<Row>, Vec<Row>) = thread_rows(state)
                .into_iter()
                .partition(|r| linked_hint(state, r, &query).is_some());
            threads.extend(ranked(&query, rest));
            threads.extend(message_rows(state, &query, &threads));
            push(&mut groups, msg!("Threads"), threads);
            push(
                &mut groups,
                msg!("Projects"),
                ranked(&query, project_rows(state, false)),
            );
        }
        Some(View::Themes) => {
            push(
                &mut groups,
                msg!("Change theme"),
                ranked(&query, theme_choices(state)),
            );
        }
        Some(View::Appearance) => {
            push(
                &mut groups,
                msg!("Change appearance"),
                ranked(&query, appearance_choices(state)),
            );
        }
        Some(View::Sources) => {
            push(&mut groups, msg!("Sources"), ranked(&query, source_rows()));
            if !query.is_empty() {
                push(
                    &mut groups,
                    msg!("Projects"),
                    ranked(&query, project_rows(state, false)),
                );
            }
        }
        Some(View::NewThreadIn) => {
            push(
                &mut groups,
                msg!("Projects"),
                ranked(&query, project_rows(state, true)),
            );
        }
        Some(View::DraftProject) => {
            push(
                &mut groups,
                msg!("Projects"),
                ranked(&query, draft_project_rows(state)),
            );
        }
        Some(View::NewProject) => {
            if !query.is_empty() {
                let dir = std::path::PathBuf::from(state.client.host_info().home)
                    .join("projects")
                    .join(&query);
                push(
                    &mut groups,
                    msg!("New project"),
                    vec![
                        row_of(
                            t!("Create {name}", name = query.clone()),
                            Glyph::Icon(&icons::FOLDER_PLUS),
                            Target::CreateNamed(query.clone()),
                        )
                        .detail(dir.display().to_string()),
                    ],
                );
            }
        }
        Some(View::Files) => {
            let rows = state
                .file_search
                .as_ref()
                .filter(|(q, _)| *q == query)
                .map(|(_, entries)| {
                    entries
                        .iter()
                        .map(|path| {
                            let name = path.rsplit('/').next().unwrap_or(path).to_owned();
                            row_of(
                                name,
                                Glyph::Icon(rune_kit::file_icon(path)),
                                Target::File(path.clone()),
                            )
                            .detail(path.clone())
                        })
                        .collect()
                })
                .unwrap_or_default();
            push(&mut groups, msg!("Files"), rows);
        }
        Some(View::GitUrl) => {
            let query = ochre_wire::forge_links::clone_url(&query);
            if let Some(name) = ochre_wire::git::repo_name_from_url(&query) {
                push(
                    &mut groups,
                    msg!("Git URL"),
                    vec![
                        row_of(
                            t!("Clone {repository}", repository = name.clone()),
                            Glyph::Icon(&icons::LINK),
                            Target::CloneUrl(query.clone()),
                        )
                        .detail(t!("Choose where to clone it next")),
                    ],
                );
            }
        }
    }
    groups
}

/// Every row in display order, for keyboard navigation and picking by index.
pub(crate) fn rows(state: &AppState) -> Vec<Row> {
    groups(state).into_iter().flat_map(|g| g.rows).collect()
}

fn placeholder(view: Option<&View>) -> String {
    match view {
        None => t!("Search commands, projects, and threads..."),
        Some(View::NewProject) => t!("Name the new project"),
        Some(View::GitUrl) => "https://github.com/owner/repo.git".to_owned(),
        Some(View::Files) => t!("Search files…"),
        Some(View::DraftProject) => t!("Search projects..."),
        Some(_) => t!("Search..."),
    }
}

fn empty_message(state: &AppState, view: Option<&View>) -> String {
    let query = state.palette_query.text.trim();
    match view {
        Some(View::Files) if state.workspace_root().is_none() => {
            jsx!("Open a project to search its files.")
        }
        Some(View::Files) if state.file_search.as_ref().is_none_or(|(q, _)| q != query) => {
            if query.is_empty() {
                t!("Indexing workspace files…")
            } else {
                t!("Searching workspace files…")
            }
        }
        Some(View::Files) if query.is_empty() => t!("No files found."),
        Some(View::Files) => t!("No matching files."),
        Some(View::DraftProject) => t!("No matching projects."),
        Some(View::Themes | View::Appearance | View::Sources) => jsx!("No matching actions."),
        Some(View::NewProject) => t!("Type a name for the new repository."),
        Some(View::GitUrl) => t!("Paste the URL of a Git repository."),
        None if machines(state)
            .iter()
            .any(|on| on.message_search_pending(query, &[])) =>
        {
            t!("Searching thread messages…")
        }
        _ => jsx!("No matching commands, projects, or threads."),
    }
}

/// One row of the folder browser: `..` or a sub-folder, and the query that enters it.
pub(crate) struct BrowseRow {
    pub(crate) title: String,
    pub(crate) query: String,
    pub(crate) up: bool,
}

pub(crate) fn browse_rows(state: &AppState) -> Vec<BrowseRow> {
    let Some(browse) = &state.browse else {
        return Vec::new();
    };
    let (dir, filter) = folders::split(&state.palette_query.text);
    let sep = if dir.contains('\\') { '\\' } else { '/' };
    let mut rows = Vec::new();
    if let Some(parent) = folders::parent_query(&state.host_fs, &dir) {
        rows.push(BrowseRow {
            title: "..".into(),
            query: parent,
            up: true,
        });
    }
    rows.extend(
        folders::matches(&browse.names, &filter)
            .into_iter()
            // The list builds every row; typing narrows a huge folder instead.
            .take(200)
            .map(|name| BrowseRow {
                query: format!("{dir}{name}{sep}"),
                title: name,
                up: false,
            }),
    );
    rows
}

/// The palette overlay: scrim, a top-centered panel and Rune's modal focus. Pushes into
/// `overlays`; nothing when closed.
pub(crate) fn overlay(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    if !state.palette_open {
        return;
    }
    let panel = if state.browse.is_some() {
        browse_panel(state, kit)
    } else {
        command_panel(state, kit)
    };
    push_layers(kit, overlays, panel);
}

fn input_row(state: &AppState, kit: &Kit, input: El, trailing: Option<El>) -> El {
    let back = !state.palette_view.is_empty() || state.browse.is_some();
    let leading = if back {
        el().role("button")
            .label(t!("Back", context = "browser navigation"))
            .help(format!(
                "{} (Backspace)",
                t!("Back", context = "browser navigation")
            ))
            .size(tap(24.0), tap(24.0))
            .center()
            .radius(kit.radius.md)
            .hover(kit.c.hover)
            .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.palette_back(tx))
            .key("palette-back")
            .child(rune::icon(&icons::ARROW_LEFT, 15.0).color(kit.c.icon_muted))
    } else {
        el().size(24.0, 24.0)
            .center()
            .child(rune::icon(&icons::SEARCH, 15.0).color(kit.c.icon_muted))
    };
    row()
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(leading)
        .child(col().grow(1.0).shrink().min_w(0.0).child(input))
        .children(trailing)
}

fn command_panel(state: &AppState, kit: &Kit) -> El {
    let view = state.palette_view.last();
    let input = TextArea::new(&state.palette_query)
        .label(t!("Search the palette"))
        .placeholder(placeholder(view))
        .plain()
        .width(None)
        .auto_grow(1, 1)
        .on_edit(|state: &mut AppState| &mut state.palette_query)
        .on_change(|state: &mut AppState, _| {
            state.palette_active = 0;
            state.search_palette_files();
            if state.palette_view.is_empty() {
                let query = state.palette_query.text.clone();
                state.everywhere(|state| state.find_messages(&query, &[]));
            }
        })
        .on_key(|state: &mut AppState, event: &KeyEvent, tx: &mut Tx| state.palette_key(event, tx))
        .build(kit)
        .key("palette-input");

    let groups = groups(state);
    let mut list = col().w_full().gap(1.0);
    let mut index = 0;
    for group in &groups {
        list = list.child(
            text(group.label.text())
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted)
                .px(10.0)
                .pt(8.0)
                .pb(4.0),
        );
        for r in &group.rows {
            list = list.child(palette_row(
                state,
                kit,
                r,
                index,
                index == state.palette_active,
            ));
            index += 1;
        }
    }
    if let Some(error) = &state.palette_error {
        list = list.child(
            text(error.clone())
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap()
                .px(10.0)
                .py(6.0),
        );
    }
    if index == 0 {
        list = list.child(
            text(empty_message(state, view))
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .px(10.0)
                .py(12.0),
        );
    }
    panel_frame(
        kit,
        &t!("Command palette"),
        input_row(state, kit, input, None),
        list,
        footer(
            kit,
            &[
                ("↑↓", jsx!("Navigate")),
                ("Enter", t!("Select")),
                ("Backspace", t!("Back", context = "browser navigation")),
                ("Esc", t!("Close")),
            ],
            None,
        ),
    )
}

fn machine_of<'a>(state: &'a AppState, r: &Row) -> &'a AppState {
    let on = r.on.as_ref().and_then(|place| state.at(place));
    on.unwrap_or(state)
}

fn linked_hint(state: &AppState, r: &Row, query: &str) -> Option<(String, String)> {
    let Target::Thread(id) = &r.target else {
        return None;
    };
    let summary = machine_of(state, r)
        .threads
        .iter()
        .find(|s| &s.thread.id == id)?;
    crate::linked_search::hint(query, &summary.thread)
}

/// T3's `SearchMatchHintLine`: a thread row whose title shows no match says which other field
/// holds the words (its branch).
fn match_hint(state: &AppState, r: &Row) -> Option<(String, String)> {
    let Target::Thread(id) = &r.target else {
        return None;
    };
    let query = state.palette_query.text.trim().to_lowercase();
    if let Some(hint) = linked_hint(state, r, &query) {
        return Some(hint);
    }
    let query = ochre_wire::search_fold::fold_search(&query);
    if query.is_empty() || ochre_wire::search_fold::fold_search(&r.title).contains(&query) {
        return None;
    }
    let summary = machine_of(state, r)
        .threads
        .iter()
        .find(|s| &s.thread.id == id)?;
    let branch = summary.thread.worktree.as_ref()?.branch.clone();
    ochre_wire::search_fold::fold_search(&branch)
        .contains(&query)
        .then(|| (t!("Branch"), branch))
}

fn palette_row(state: &AppState, kit: &Kit, r: &Row, index: usize, active: bool) -> El {
    let leading = match &r.glyph {
        Glyph::Icon(icon) => rune::icon(icon, 16.0).color(kit.c.icon_muted),
        Glyph::Project(project) => project_chip(machine_of(state, r), kit, project, 16.0),
        Glyph::Theme(_, _) => rune::icon(&icons::PALETTE, 16.0).color(kit.c.icon_muted),
    };
    let shortcut = r.shortcut.as_ref().filter(|_| !state.touch());
    let trailing = match (&r.glyph, shortcut) {
        (Glyph::Theme(light, dark), _) => Some(
            row()
                .gap(3.0)
                .child(el().size(10.0, 10.0).radius(5.0).fill(*light))
                .child(el().size(10.0, 10.0).radius(5.0).fill(*dark)),
        ),
        (_, Some(keys)) => Some(
            text(keys.clone())
                .font(kit.ty.small)
                .color(kit.c.text_faint),
        ),
        _ => r.at.map(|at| {
            text(crate::diff_sources::relative_ms(at, crate::app::now_ms()))
                .key(format!("palette-time-{index}"))
                .font(kit.ty.small)
                .color(kit.c.text_faint)
        }),
    };
    let found = crate::thread_find::highlights(&r.title, &state.palette_query.text);
    let title = if found.is_empty() {
        text(r.title.clone())
            .font(kit.ty.ui_medium)
            .color(kit.c.text_base)
            .truncate()
    } else {
        // T3's `HighlightedSearchText`: the found words stand out from the rest of the title.
        let spans = found
            .into_iter()
            .map(|(a, b)| rune::Span::new(a, b).color(kit.c.text_base).bold());
        rune::rich(r.title.clone(), spans.collect::<Vec<_>>())
            .font(kit.ty.ui)
            .color(kit.c.text_muted)
            .max_lines(1)
            .w_full()
    };
    let mut body = col().grow(1.0).shrink().min_w(0.0).gap(1.0).child(title);
    if let Some((source, snippet)) = &r.found
        && let Some((label, color)) = crate::thread_find::source_label(*source, kit)
    {
        body = body.child(crate::thread_find::excerpt(
            label,
            color,
            snippet,
            &state.palette_query.text,
            kit,
            kit.c.text_muted.alpha(0.85 * kit.c.text_muted.a),
            kit.c.text_base,
        ));
    } else if let Some((label, text)) = match_hint(state, r) {
        body = body.child(crate::thread_find::excerpt(
            format!("{label}:"),
            kit.c.text_muted,
            &text,
            &state.palette_query.text,
            kit,
            kit.c.text_muted.alpha(0.85 * kit.c.text_muted.a),
            kit.c.text_base,
        ));
    } else if let Some(detail) = &r.detail {
        body = body.child(
            text(detail.clone())
                .font(kit.ty.small)
                .color(kit.c.text_muted.alpha(0.7 * kit.c.text_muted.a))
                .truncate(),
        );
    }
    row()
        .key(format!("palette-row-{index}"))
        .role("option")
        .label(r.title.clone())
        .w_full()
        .px(10.0)
        .py(6.0)
        .gap(10.0)
        .center_y()
        .radius(kit.radius.lg)
        // The pointer moves the one highlight, so hovering adds no second one.
        .fill(match (active, kit.dark) {
            (false, _) => Color::TRANSPARENT,
            (true, true) => kit.c.text_base.alpha(0.08),
            (true, false) => kit.c.layer_03,
        })
        .on_hover(move |state: &mut AppState| state.palette_active = index)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            state.palette_active = index;
            state.palette_execute(tx);
        })
        .child(leading)
        .child(body)
        .children(trailing)
}

fn panel_frame(kit: &Kit, label: &str, input: El, list: El, footer: El) -> El {
    col()
        .key("palette-panel")
        .role("dialog")
        .label(label.to_owned())
        .w(crate::layout::fit(576.0))
        .radius(kit.radius.xl)
        .fill(kit.c.surface_float)
        .border(1.0, kit.c.border_muted)
        .child(input)
        .child(
            col()
                .key("palette-list")
                .w_full()
                .max_h(crate::layout::hang_height(380.0))
                .scroll(ScrollSpec::default())
                .px(8.0)
                .py(6.0)
                .child(list),
        )
        .child(footer)
}

pub(crate) fn footer(kit: &Kit, hints: &[(&str, String)], trailing: Option<El>) -> El {
    let hints = if crate::layout::narrow() { &[] } else { hints };
    let mut bar = row()
        .w_full()
        .px(14.0)
        .py(7.0)
        .gap(14.0)
        .center_y()
        .fill(kit.c.text_base.alpha(0.025))
        .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.text_base.alpha(0.07));
    for (keys, label) in hints {
        bar = bar.child(hint(kit, keys, label));
    }
    bar.child(el().grow(1.0)).children(trailing)
}

/// Elevates `panel`, makes it modal and pushes it over a dimming scrim.
fn push_layers(kit: &Kit, overlays: &mut Vec<El>, panel: El) {
    let close = |state: &mut AppState, tx: &mut Tx| state.close_palette(tx);
    let panel = kit.elevate(panel, &kit.elevation.overlay);
    let panel = panel.modal_tx(true, close).token_motion(kit.motion.overlay);

    overlays.push(
        el().key("palette-scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(kit.c.scrim)
            .token_motion(kit.motion.overlay)
            .a11y_hidden(),
    );
    overlays.push(
        col()
            .key("palette-layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .pt(crate::layout::hang(72.0))
            .items_center()
            .child(panel),
    );
}

/// T3's folder view: a path input with Add (or Clone here), the folder list, key hints and
/// "Open in Explorer" for the native picker.
fn browse_panel(state: &AppState, kit: &Kit) -> El {
    let Some(browse) = &state.browse else {
        return el();
    };
    let typed = folders::target(&state.host_fs, &state.palette_query.text);
    let exists = typed.as_ref().is_some_and(|p| state.host_fs.is_dir(p));
    let cloning = browse.clone_url.is_some();
    let picking = browse.folder_for.is_some();
    let input = TextArea::new(&state.palette_query)
        .label(jsx!("Folder path"))
        .placeholder(if picking {
            t!("Choose a workspace folder")
        } else {
            t!("Enter path (e.g. ~/projects/my-app)")
        })
        .plain()
        .width(None)
        .auto_grow(1, 1)
        .on_edit(|state: &mut AppState| &mut state.palette_query)
        .on_change(|state: &mut AppState, _| state.refresh_browse())
        .on_key(
            |state: &mut AppState, event: &KeyEvent, tx: &mut Tx| match event.key {
                Key::Enter => {
                    state.browse_submit(event.mods.ctrl || event.mods.cmd);
                    true
                }
                Key::Tab => {
                    state.browse_tab();
                    true
                }
                Key::Escape => {
                    state.close_palette(tx);
                    true
                }
                Key::Backspace if state.palette_query.text.is_empty() => {
                    state.palette_back(tx);
                    true
                }
                Key::Up => {
                    state.browse_move(false, tx);
                    true
                }
                Key::Down => {
                    state.browse_move(true, tx);
                    true
                }
                _ => false,
            },
        )
        .build(kit)
        .key("palette-input");
    let label = match (cloning, exists || typed.is_none()) {
        _ if picking => t!("Use folder"),
        (true, _) => t!("Clone here"),
        (false, true) => t!("Add"),
        (false, false) => t!("Create & Add"),
    };
    let add = Button::new(label)
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Outline)
        .disabled(typed.is_none() || browse.adding)
        .on_press(|state: &mut AppState| state.browse_submit(false))
        .build(kit)
        .key("browse-add");

    let rows = browse_rows(state);
    let mut list = col().w_full().gap(1.0).child(
        text(if cloning {
            t!("Select where to clone")
        } else {
            t!("Directories")
        })
        .font(kit.ty.small_medium)
        .color(kit.c.text_muted)
        .px(10.0)
        .pt(8.0)
        .pb(4.0),
    );
    for (index, r) in rows.iter().enumerate() {
        let item = Row {
            title: r.title.clone(),
            detail: None,
            keywords: String::new(),
            glyph: Glyph::Icon(if r.up {
                &icons::ARROW_UP
            } else {
                &icons::FOLDER
            }),
            shortcut: None,
            at: None,
            target: Target::LocalFolder,
            on: None,
            found: None,
        };
        list = list.child(
            palette_row(state, kit, &item, index, browse.active == Some(index))
                .on_hover(move |state: &mut AppState| {
                    if let Some(browse) = state.browse.as_mut() {
                        browse.active = Some(index);
                    }
                })
                .on_press_tx(move |state: &mut AppState, _: &mut Tx| {
                    if let Some(browse) = state.browse.as_mut() {
                        browse.active = Some(index);
                    }
                    state.browse_submit(false);
                }),
        );
    }
    if rows.is_empty() {
        let empty = if browse.list_error.is_some() {
            t!("This folder can't be read.")
        } else if browse.listing {
            t!("Loading...")
        } else if folders::split(&state.palette_query.text).1.is_empty() {
            t!("No folders here.")
        } else if picking {
            t!("This folder does not exist.")
        } else if cloning {
            t!("Press Enter to clone into this new folder.")
        } else {
            t!("Press Enter to create this folder and add it as a project.")
        };
        list = list.child(
            text(empty)
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .px(10.0)
                .py(12.0),
        );
    }
    for message in [browse.error.as_deref(), browse.list_error.as_deref()]
        .into_iter()
        .flatten()
    {
        list = list.child(
            text(message)
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap()
                .px(10.0)
                .py(6.0),
        );
    }

    let dir = folders::split(&state.palette_query.text).0;
    let explorer = Button::new(crate::browser_capture::system_picker_label())
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Ghost)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            let options = rune::FileDialogOptions {
                title: t!("Choose a folder"),
                directory: folders::expand(&state.host_fs, &dir),
                ..Default::default()
            };
            crate::dialogs::open_folder(tx, options, |state, picked| {
                if let Some(path) = crate::dialogs::told(state, picked) {
                    state.submit_folder(path);
                }
            });
        })
        .build(kit)
        .key("browse-explorer");

    panel_frame(
        kit,
        &if picking {
            t!("Choose folder")
        } else if cloning {
            t!("Clone")
        } else {
            t!("Add project")
        },
        input_row(state, kit, input, Some(add)),
        list,
        footer(
            kit,
            &[
                ("Tab", t!("Complete")),
                (
                    "Enter",
                    if picking {
                        t!("Open", context = "verb, opens a file")
                    } else {
                        t!("Open or add")
                    },
                ),
                (
                    "Ctrl+Enter",
                    if picking {
                        t!("Use folder")
                    } else {
                        t!("Add highlighted")
                    },
                ),
            ],
            // The system's folder dialog shows this machine's folders, not a remote host's.
            state
                .platform
                .capabilities()
                .local_files
                .then_some(explorer),
        ),
    )
}

fn hint(kit: &Kit, keys: &str, label: &str) -> El {
    row()
        .gap(5.0)
        .center_y()
        .child(
            text(keys)
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted)
                .px(4.0)
                .py(1.0)
                .radius(kit.radius.xs)
                .fill(kit.c.text_base.alpha(0.08)),
        )
        .child(text(label).font(kit.ty.small).color(kit.c.text_faint))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{PaletteAction, Target, View, groups, no_project_index, rows};
    use crate::app::AppState;
    use ochre_core::{PermissionMode, Project, ProjectId, ProviderKind, ThreadActivity, ThreadId};
    use ochre_engine::{Config, Ochre, ThreadSummary};

    pub(crate) fn summary(id: &str, title: &str, project: &ProjectId, at: i64) -> ThreadSummary {
        ThreadSummary {
            thread: ochre_core::Thread {
                id: ThreadId::from(id),
                project_id: project.clone(),
                title: title.into(),
                provider: ProviderKind::ClaudeCode,
                provider_instance: None,
                model: None,
                model_options: Default::default(),
                permission_mode: PermissionMode::Supervised,
                provider_session_id: None,
                provider_resume_at: None,
                provider_fork: false,
                parked_sessions: Vec::new(),
                set_aside: None,
                context_boundary: None,
                recover_context: false,
                pending_context: None,
                forked_from: None,
                track: Default::default(),
                worktree: None,
                context: None,
                usage_limit: None,
                goal: None,
                shelf: Default::default(),
                tool_overrides: Default::default(),
                delegated_from: None,
                provider_subagent: None,
                side_chat: None,
                workflow: None,
                pull_requests: Vec::new(),
                issues: Vec::new(),
                group: None,
                archived: false,
                created_at: 0,
                updated_at: at,
            },
            activity: ThreadActivity::Idle,
            pending_requests: 0,
            pending_questions: 0,
            plan_ready: false,
            woke_at: None,
            unread: false,
            failed: false,
            latest_user_message_at: None,
            notice: Default::default(),
            timing: None,
            last_failed: false,
            has_completed_turn: false,
            has_user_message: false,
            child_status: None,
            fork_turn: None,
            diff_turn: None,
            last_reply: None,
            workspace_missing: None,
        }
    }

    pub(crate) fn project(id: &str, name: &str) -> Project {
        Project {
            id: ProjectId::from(id),
            name: name.into(),
            root: format!("C:\\src\\{name}"),
            created_at: 0,
            scripts: Vec::new(),
            pinned_at: None,
            archived_at: None,
            icon: None,
            favicon_path: None,
            tracked_folders: Default::default(),
        }
    }

    pub(crate) fn state_with_threads() -> AppState {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let home = crate::test_home::new("palette");
        let ochre = rt
            .block_on(Ochre::open(Config {
                home,
                claude_binary: Some("no-such-claude".into()),
                opencode_binary: Some("no-such-opencode".into()),
                gh_binary: None,
                glab_binary: None,
                mcp_port: 0,
            }))
            .expect("ochre");
        // The engine's tasks live on this runtime; it must outlive the state.
        let rt = crate::test_home::keep(rt);
        let mut state = AppState::over_engine(ochre, rt.clone());
        state.projects = vec![project("p1", "t3coderust"), project("p2", "vaultweb")];
        state.threads = vec![
            summary("t1", "Fix the diff panel", &ProjectId::from("p1"), 10),
            summary("t2", "New thread settings", &ProjectId::from("p1"), 5),
            summary("t3", "Pinball page", &ProjectId::from("p2"), 20),
        ];
        state.selected = None;
        state.thread = None;
        // The temp home is outside any repository; tests choose for themselves.
        state.scratch.available = false;
        state
    }

    fn labels(state: &AppState) -> Vec<&'static str> {
        groups(state).iter().map(|g| g.label.source).collect()
    }

    #[test]
    fn a_threads_time_is_its_latest_activity() {
        let mut s = summary("t", "x", &ProjectId::from("p"), 10);
        assert_eq!(super::last_activity(&s), 10);
        s.latest_user_message_at = Some(20);
        s.timing = Some(ochre_wire::Timing {
            start: 5,
            end: Some(30),
        });
        assert_eq!(
            super::last_activity(&s),
            30,
            "a reply came after the message"
        );
        s.timing = Some(ochre_wire::Timing {
            start: 5,
            end: None,
        });
        assert_eq!(super::last_activity(&s), 20);
    }

    #[test]
    fn a_workflow_steps_thread_stays_out_of_recent_threads() {
        let mut state = state_with_threads();
        state.threads[0].thread.workflow = Some(ochre_core::WorkflowLink {
            run_id: "run".into(),
            step: "scan".into(),
        });
        assert_eq!(super::thread_rows(&state).len(), 2);
    }

    #[test]
    fn the_root_lists_actions_then_recent_threads() {
        let state = state_with_threads();
        assert_eq!(labels(&state), ["Actions", "Recent Threads"]);
        let first = &rows(&state)[0];
        assert_eq!(first.target, Target::Action(PaletteAction::NewThread));
        assert!(
            !rows(&state)
                .iter()
                .any(|r| r.target == Target::Action(PaletteAction::DeleteCurrent))
        );
    }

    #[test]
    fn searching_the_root_spans_threads_projects_and_themes() {
        let mut state = state_with_threads();
        state.palette_query.replace_text("dif");
        let list = rows(&state);
        assert!(
            list.iter()
                .any(|r| r.target == Target::Thread(ThreadId::from("t1")))
        );
        assert!(
            !list
                .iter()
                .any(|r| r.target == Target::Thread(ThreadId::from("t3")))
        );
        state.palette_query.replace_text("ocean");
        // Themes come as suggestions ("Open usage" matches loosely too).
        assert!(labels(&state).contains(&"Suggestions"));
        state.palette_query.replace_text("vault");
        assert!(labels(&state).contains(&"Projects"));
    }

    #[test]
    fn add_project_offers_sources_and_new_thread_lists_projects_by_activity() {
        let mut state = state_with_threads();
        state.palette_view = vec![View::Sources];
        let titles: Vec<String> = rows(&state).into_iter().map(|r| r.title).collect();
        assert_eq!(titles, ["New project", "Local folder", "Git URL"]);
        state.palette_view = vec![View::NewThreadIn];
        let list = rows(&state);
        assert_eq!(list[0].title, "vaultweb", "latest activity first");
        assert_eq!(list[0].shortcut.as_deref(), Some("Ctrl+1"));
        assert_eq!(list[1].title, "t3coderust");
    }

    fn with_scratch(state: &mut AppState) {
        state.projects.push(project("s", "No project"));
        state.scratch.available = true;
        state.scratch.id = Some(ProjectId::from("s"));
    }

    fn titles(state: &AppState) -> Vec<String> {
        rows(state).into_iter().map(|r| r.title).collect()
    }

    #[test]
    fn no_project_is_left_out_of_project_lists_and_has_its_own_row() {
        let mut state = state_with_threads();
        with_scratch(&mut state);
        state.palette_view = vec![View::NewThreadIn];
        let list = rows(&state);
        let names: Vec<&str> = list.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(names, ["vaultweb", "No project", "t3coderust"]);
        assert_eq!(list[0].shortcut.as_deref(), Some("Ctrl+1"));
        assert_eq!(
            list[1].target,
            Target::Action(PaletteAction::NewScratchThread)
        );
        assert_eq!(list[2].shortcut.as_deref(), Some("Ctrl+3"));
        assert_eq!(crate::projects::pickable(&state).len(), 2);
        // The root offers the action; the draft's selector offers only real projects.
        state.palette_view.clear();
        assert!(titles(&state).contains(&"New thread without a project".to_owned()));
        state.palette_view = vec![View::DraftProject];
        assert_eq!(titles(&state), ["vaultweb", "t3coderust", "Add project"]);
    }

    #[test]
    fn without_scratch_there_is_no_no_project_anywhere() {
        let mut state = state_with_threads();
        state.palette_view = vec![View::NewThreadIn];
        assert!(!titles(&state).contains(&"No project".to_owned()));
        state.palette_view.clear();
        assert!(!titles(&state).contains(&"New thread without a project".to_owned()));
    }

    #[test]
    fn no_project_sits_where_t3_puts_it() {
        // (is No project, pinned, current): after the pinned projects and one more.
        assert_eq!(
            no_project_index(&[(false, true, false), (false, false, false)]),
            2
        );
        assert_eq!(
            no_project_index(&[
                (false, true, false),
                (false, false, false),
                (false, false, false)
            ]),
            2
        );
        assert_eq!(
            no_project_index(&[(false, false, false), (false, false, false)]),
            1
        );
        assert_eq!(no_project_index(&[(false, false, false)]), 1);
        assert_eq!(no_project_index(&[]), 0);
        // Pinned or current, it keeps its own place.
        assert_eq!(
            no_project_index(&[
                (false, false, false),
                (true, true, false),
                (false, false, false)
            ]),
            1
        );
        assert_eq!(
            no_project_index(&[(true, false, true), (false, false, false)]),
            0
        );
    }

    #[test]
    fn git_controls_are_off_for_a_no_project_draft() {
        let mut state = state_with_threads();
        with_scratch(&mut state);
        state.draft_project = Some(ProjectId::from("p1"));
        assert!(state.is_git_folder());
        state.draft_project = Some(ProjectId::from("s"));
        assert!(state.in_scratch());
        assert!(!state.is_git_folder());
        state.set_draft_worktree(true);
        assert!(!state.draft_worktree);
    }

    #[test]
    fn triage_is_offered_where_no_project_threads_work() {
        let mut state = state_with_threads();
        assert!(!titles(&state).contains(&"Triage an issue".to_owned()));
        with_scratch(&mut state);
        let row = rows(&state)
            .into_iter()
            .find(|r| r.title == "Triage an issue")
            .expect("triage row");
        assert_eq!(row.target, Target::Action(PaletteAction::Triage));
        assert_eq!(
            row.detail.as_deref(),
            Some("An agent investigates an Ochre problem and helps file an issue")
        );
    }

    #[test]
    fn the_triage_hero_shows_only_for_a_no_project_draft_with_the_playbook_linked() {
        let mut state = state_with_threads();
        with_scratch(&mut state);
        let link = ochre_engine::triage::composer_file_link(
            "C:\\Users\\t\\.ochre\\triage\\triage-playbook.md",
        );
        let prompt = format!("Read {link} and follow it. ");
        state.draft_project = Some(ProjectId::from("s"));
        assert!(!state.in_triage_draft(), "an empty draft keeps its hero");
        crate::commands::restore(&mut state.cs_mut().edit, &prompt);
        assert!(state.in_triage_draft());
        assert_eq!(state.cs().edit.pills().count(), 1, "the link is a chip");
        assert_eq!(crate::commands::serialize(&state.cs().edit), prompt);
        // Deleting the link brings the ordinary hero back; other projects never get this one.
        state.cs_mut().edit.replace_text("something else");
        assert!(!state.in_triage_draft());
        crate::commands::restore(&mut state.cs_mut().edit, &prompt);
        state.draft_project = Some(ProjectId::from("p1"));
        assert!(!state.in_triage_draft());
    }

    #[test]
    fn git_urls_name_their_clone() {
        let mut state = state_with_threads();
        state.palette_view = vec![View::GitUrl];
        assert!(rows(&state).is_empty());
        state
            .palette_query
            .replace_text("https://github.com/anomalyco/rune.git");
        let list = rows(&state);
        assert_eq!(list[0].title, "Clone rune");
    }
}
