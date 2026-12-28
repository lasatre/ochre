//! Projects that span several repositories (T3's `docs/user/multi-repo-projects.md`): the
//! repositories control beside the workspace picker of a new worktree thread, the repository
//! sections of the thread details card, the Settings > Projects repositories page and the
//! approval of a project's own worktree commands.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::broadcast::TextInput;
use crate::composer::{Asked, SendAs};
use crate::dialog::Dialog;
use ochre_core::{ProjectId, ThreadId, TrackedFolder};
use ochre_i18n::{jsx, t};
use ochre_wire::multi_repo::{LayoutCommandView, ThreadFolder};
use ochre_wire::source_control::VcsStatus;
use ochre_wire::task_folders::LayoutKind;
use ochre_wire::workspace_folders::{FolderState, ProjectFolder};
use rune::{Color, El, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, Checkbox, ControlSize, Kit, Placement, ScrollBar as _, popover,
};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::layout::tap;
use crate::platform::Platform;
use crate::view::glyph;

/// T3's `TASK_FOLDER_DEFAULT_REPOSITORIES_MAX`.
pub(crate) const DEFAULT_MAX: usize = ochre_wire::task_folders::DEFAULT_REPOSITORIES_MAX;
/// T3's `THREAD_REPOSITORY_SECTIONS_VISIBLE`.
const SECTIONS_VISIBLE: usize = 4;
/// A checklist this long gets a filter.
const FILTER_ABOVE: usize = 8;
const RELOAD_SECS: f64 = 10.0;

// ---- Choosing the repositories of a new worktree ------------------------------------------------

/// One repository a new worktree thread can take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    pub(crate) name: String,
    pub(crate) path: String,
    /// From the project folder, `/`-separated, starting with `../` outside it.
    pub(crate) relative: Option<String>,
}

/// What the repositories control shows and sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Selection {
    pub(crate) selected: Vec<String>,
    pub(crate) label: String,
    /// More than eight repositories and none chosen yet.
    pub(crate) needs_choice: bool,
}

/// T3's `resolveWorktreeRepositorySelection`: without a choice it mirrors the server, all of them
/// up to eight and none above.
pub(crate) fn resolve(choices: Option<&[Choice]>, chosen: Option<&[String]>) -> Selection {
    let Some(choices) = choices else {
        return Selection {
            selected: chosen.map(<[String]>::to_vec).unwrap_or_default(),
            label: t!("Repositories"),
            needs_choice: false,
        };
    };
    let takes_all = choices.len() <= DEFAULT_MAX;
    let selected: Vec<String> = choices
        .iter()
        .filter(|c| match chosen {
            None => takes_all,
            Some(wanted) => wanted.iter().any(|w| ochre_core::same_path(w, &c.path)),
        })
        .map(|c| c.path.clone())
        .collect();
    let needs_choice = chosen.is_none() && !takes_all;
    let label = if needs_choice {
        t!("Choose repositories")
    } else if selected.is_empty() {
        t!("No repositories")
    } else if selected.len() != 1 && selected.len() == choices.len() {
        t!("All repositories")
    } else {
        t!(
            "{count, plural, one {{count} repository} other {{count} repositories}}",
            count = selected.len()
        )
    };
    Selection {
        selected,
        label,
        needs_choice,
    }
}

pub(crate) fn relative_label(root: &str, path: &str) -> Option<String> {
    let rel = ochre_wire::task_folders::relative(Path::new(root), Path::new(path));
    let rel = rel.to_string_lossy().replace('\\', "/");
    (!rel.is_empty()).then_some(rel)
}

// ---- State ---------------------------------------------------------------------------------------

/// A project's repositories, as the settings page shows them.
pub(crate) struct SettingsData {
    pub(crate) project: ProjectId,
    pub(crate) folders: Vec<ProjectFolder>,
    pub(crate) suggested: Vec<TrackedFolder>,
    pub(crate) layout: Vec<LayoutCommandView>,
    pub(crate) policy_denial: Option<String>,
    pub(crate) loaded_at: f64,
}

/// The Add folder dialog.
pub(crate) struct AddFolder {
    pub(crate) project: ProjectId,
    pub(crate) path: TextEdit,
    pub(crate) error: Option<String>,
    pub(crate) busy: bool,
}

/// The project's own commands, shown before a worktree thread starts.
pub(crate) struct Approval {
    pub(crate) project: ProjectId,
    pub(crate) project_name: String,
    pub(crate) commands: Vec<LayoutCommandView>,
    /// The draft it was asked for, and how that is sent.
    draft: Option<String>,
    how: SendAs,
}

/// What a thread's details card knows of its repositories.
pub(crate) struct ThreadData {
    pub(crate) thread: ThreadId,
    pub(crate) folders: Vec<ThreadFolder>,
    pub(crate) key: String,
    pub(crate) loaded_at: f64,
}

/// A repository section's collapsed line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Summary {
    pub(crate) branch: Option<String>,
    pub(crate) is_repo: bool,
    pub(crate) changed: usize,
    pub(crate) insertions: u64,
    pub(crate) deletions: u64,
    pub(crate) pr: Option<u64>,
}

impl Summary {
    fn of(status: &VcsStatus) -> Summary {
        Summary {
            branch: status.local.ref_name.clone(),
            is_repo: status.is_repo,
            changed: status.local.files.len(),
            insertions: status.local.insertions,
            deletions: status.local.deletions,
            pr: status.pr.as_ref().map(|p| p.number),
        }
    }
}

#[derive(Default)]
pub(crate) struct RepoUi {
    // The new worktree's repositories.
    pub(crate) choices: Option<(ProjectId, Vec<Choice>)>,
    pub(crate) choices_loading: Option<ProjectId>,
    pub(crate) chosen: Option<Vec<String>>,
    pub(crate) remembered: HashMap<ProjectId, Vec<String>>,
    /// Per project, the branch its repositories start from, as last typed.
    pub(crate) base_branches: HashMap<ProjectId, String>,
    pub(crate) remembered_loaded: bool,
    /// The project whose remembered base branch the field shows.
    pub(crate) base_for: Option<ProjectId>,
    pub(crate) menu: bool,
    pub(crate) filter: TextEdit,
    pub(crate) base_branch: TextEdit,
    // Settings.
    pub(crate) settings: Option<SettingsData>,
    pub(crate) settings_loading: bool,
    pub(crate) add: Option<AddFolder>,
    pub(crate) saving: bool,
    pub(crate) approval: Option<Approval>,
    // The thread details card.
    pub(crate) thread: Option<ThreadData>,
    pub(crate) thread_loading: bool,
    pub(crate) expanded: Option<String>,
    /// The repository picked for the branch controls, and the project and thread it is for.
    pub(crate) branch_pick: Option<(ProjectId, Option<ThreadId>, String)>,
    pub(crate) show_all: bool,
    pub(crate) add_menu: bool,
    pub(crate) other: Vec<ProjectFolder>,
    pub(crate) adding: Option<String>,
    pub(crate) pinned: HashMap<ThreadId, Vec<String>>,
    pub(crate) summaries: HashMap<String, (f64, Summary)>,
    pub(crate) summary_pending: HashSet<String>,
}

impl RepoUi {
    /// The repository whose git actions the details card shows instead of the folder's own.
    pub(crate) fn target(&self) -> Option<PathBuf> {
        self.expanded.as_ref().map(PathBuf::from)
    }

    /// What a new worktree sends: the choice, or nothing so the server's default applies.
    pub(crate) fn launch_repositories(&self, project: &ProjectId) -> Option<Vec<String>> {
        let (_, choices) = self.choices.as_ref().filter(|(p, _)| p == project)?;
        self.chosen
            .as_ref()
            .map(|_| resolve(Some(choices), self.chosen.as_deref()).selected)
    }

    /// The base branch of a project folder that is no repository, empty for each repository's
    /// own default.
    pub(crate) fn base_branch_text(&self) -> Option<String> {
        let text = self.base_branch.text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    }
}

// ---- Loading --------------------------------------------------------------------------------------

/// What an asynchronous read of the engine returns.
pub(crate) enum Loaded {
    Choices(ProjectId, Vec<Choice>),
    Settings(Box<SettingsData>),
    Thread(Box<ThreadData>),
    Other(Vec<ProjectFolder>),
    Summary(String, Summary),
    Done(Result<(), String>),
    /// Repositories a rewind left as they were.
    Unrewound(Vec<String>),
}

impl AppState {
    /// Whether the open draft's project has repositories to choose from (a plain folder that
    /// holds repositories is not asked to become one itself). One that stands for the only
    /// repository inside it has no choice to offer.
    pub(crate) fn spans_repositories(&self) -> bool {
        if self.only_repository() {
            return false;
        }
        match (&self.draft_project, &self.repos.choices) {
            (Some(p), Some((cp, choices))) => p == cp && !choices.is_empty(),
            _ => false,
        }
    }

    /// The repositories of the open thread's project besides its folder, when it spans several.
    pub(crate) fn thread_spans_repositories(&self) -> bool {
        if self.only_repository() && !self.refs.as_ref().is_some_and(|r| r.place.more) {
            return false;
        }
        self.repos
            .thread
            .as_ref()
            .is_some_and(|t| Some(&t.thread) == self.selected.as_ref() && !t.folders.is_empty())
    }

    /// Keeps what the repository views show current: on a new draft, thread or settings page at
    /// once, then every few seconds.
    pub(crate) fn repos_tick(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        if !self.repos.remembered_loaded {
            self.repos.remembered_loaded = true;
            let (chosen, bases) = load_remembered(&*self.platform);
            self.repos.remembered = chosen;
            self.repos.base_branches = bases;
        }
        // The base branch field follows the draft's project and is remembered per project, as
        // T3 does (`worktreeRepositoryChoiceStore`).
        if self.thread.is_none()
            && let Some(project) = self.draft_project.clone()
        {
            if self.repos.base_for.as_ref() != Some(&project) {
                let text = self
                    .repos
                    .base_branches
                    .get(&project)
                    .cloned()
                    .unwrap_or_default();
                self.repos.base_branch.replace_text(&text);
                self.repos.base_for = Some(project);
            } else {
                let typed = self.repos.base_branch.text.trim().to_owned();
                if self
                    .repos
                    .base_branches
                    .get(&project)
                    .map_or("", String::as_str)
                    != typed
                {
                    self.repos.base_branches.insert(project, typed);
                    self.save_remembered();
                }
            }
        }
        // The draft's choices.
        if self.thread.is_none()
            && !self.in_scratch()
            && let Some(project) = self.draft_project.clone()
        {
            {
                let known = self
                    .repos
                    .choices
                    .as_ref()
                    .is_some_and(|(p, _)| *p == project);
                if !known && self.repos.choices_loading.as_ref() != Some(&project) {
                    self.repos.choices_loading = Some(project.clone());
                    let (client, root) = (
                        self.client.clone(),
                        self.projects
                            .iter()
                            .find(|p| p.id == project)
                            .map(|p| p.root.clone()),
                    );
                    self.spawn_message(async move {
                        let id = project.clone();
                        let root = root.unwrap_or_default();
                        let choices = client
                            .call::<ochre_wire::method::WorktreeRepositoryChoices>(
                                ochre_wire::projects::ProjectParams { project_id: id },
                            )
                            .await
                            .map(|found| found.folders)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|f| Choice {
                                relative: relative_label(&root, &f.path),
                                name: f.name,
                                path: f.path,
                            })
                            .collect::<Vec<_>>();
                        Incoming::Repos(Loaded::Choices(project, choices))
                    });
                    changed = true;
                }
            }
        }
        // The settings page.
        if self.settings_open
            && let Some(project) = self.settings_project.clone()
        {
            let stale = self
                .repos
                .settings
                .as_ref()
                .is_none_or(|s| s.project != project || self.clock - s.loaded_at > RELOAD_SECS);
            if stale && !self.repos.settings_loading {
                self.repos.settings_loading = true;
                let client = self.client.clone();
                let policy = self.client.policy();
                let clock = self.clock;
                self.spawn_message(async move {
                    let data = settings_data(&client, &policy, &project, clock).await;
                    match data {
                        Some(data) => Incoming::Repos(Loaded::Settings(Box::new(data))),
                        None => Incoming::Repos(Loaded::Done(Ok(()))),
                    }
                });
            }
        }
        // The open thread's repositories.
        if let Some(thread_id) = self.selected.clone().filter(|_| self.thread.is_some()) {
            let key = self.thread_repos_key();
            let stale = self.repos.thread.as_ref().is_none_or(|t| {
                t.thread != thread_id || t.key != key || self.clock - t.loaded_at > RELOAD_SECS
            });
            if stale && !self.repos.thread_loading {
                self.repos.thread_loading = true;
                let (client, clock) = (self.client.clone(), self.clock);
                let thread_id = thread_id.clone();
                self.spawn_message(async move {
                    let folders = client
                        .call::<ochre_wire::method::ThreadFoldersRead>(ochre_wire::ThreadParams {
                            thread_id: thread_id.clone(),
                        })
                        .await
                        .map(|found| found.folders)
                        .unwrap_or_default();
                    Incoming::Repos(Loaded::Thread(Box::new(ThreadData {
                        thread: thread_id,
                        folders,
                        key,
                        loaded_at: clock,
                    })))
                });
            }
            if self
                .repos
                .thread
                .as_ref()
                .is_some_and(|t| t.thread != thread_id)
            {
                self.repos.thread = None;
                self.repos.expanded = None;
                self.repos.show_all = false;
                self.repos.add_menu = false;
            }
            // Each listed repository's collapsed line.
            let paths: Vec<String> = self
                .repos
                .thread
                .as_ref()
                .map(|t| t.folders.iter().map(|f| f.path.clone()).collect())
                .unwrap_or_default();
            for path in paths {
                let due = self
                    .repos
                    .summaries
                    .get(&path)
                    .is_none_or(|(at, _)| self.clock - at > RELOAD_SECS);
                if due && self.repos.summary_pending.insert(path.clone()) {
                    let client = self.client.clone();
                    let root = ochre_wire::workspace::Root {
                        thread: self.selected.clone(),
                        project: None,
                        repo: Some(path.clone()),
                    };
                    self.spawn_message(async move {
                        let status = client
                            .call::<ochre_wire::method::VcsStatusRead>(
                                ochre_wire::source_control::StatusParams {
                                    root,
                                    remote: false,
                                    unless_changed: false,
                                },
                            )
                            .await
                            .unwrap_or_default();
                        Incoming::Repos(Loaded::Summary(path, Summary::of(&status)))
                    });
                }
            }
        } else if self.repos.thread.is_some() {
            self.repos.thread = None;
            self.repos.expanded = None;
        }
        let _ = tx;
        changed
    }

    /// What the thread's repositories depend on besides time: its worktree and what it holds.
    fn thread_repos_key(&self) -> String {
        self.thread
            .as_ref()
            .map(|t| {
                let w = t.summary.thread.worktree.as_ref();
                format!(
                    "{}:{}",
                    w.map_or("", |w| w.path.as_str()),
                    w.and_then(|w| w.task_folder.as_ref())
                        .map_or(0, |f| f.repositories.len())
                )
            })
            .unwrap_or_default()
    }

    pub(crate) fn repos_loaded(&mut self, loaded: Loaded) {
        match loaded {
            Loaded::Choices(project, choices) => {
                self.repos.choices_loading = None;
                if self
                    .repos
                    .choices
                    .as_ref()
                    .is_none_or(|(p, _)| *p != project)
                {
                    self.repos.chosen = self.repos.remembered.get(&project).cloned();
                }
                self.repos.choices = Some((project, choices));
            }
            Loaded::Settings(data) => {
                self.repos.settings_loading = false;
                self.repos.settings = Some(*data);
            }
            Loaded::Thread(data) => {
                self.repos.thread_loading = false;
                self.repos.thread = Some(*data);
            }
            Loaded::Other(folders) => self.repos.other = folders,
            Loaded::Summary(path, summary) => {
                self.repos.summary_pending.remove(&path);
                self.repos.summaries.insert(path, (self.clock, summary));
            }
            Loaded::Unrewound(names) => self.toast(
                t!("Some repositories were not rewound"),
                Some(t!(
                    "{count, plural, one {{repositories} had no snapshot from before these turns, so it keeps the changes. Check the uncommitted changes there.} other {{repositories} had no snapshot from before these turns, so they keep the changes. Check the uncommitted changes there.}}",
                    repositories = names.join(", "),
                    count = names.len()
                )),
                false,
                ochre_wire::source_control::Cta::None,
            ),
            Loaded::Done(result) => {
                self.repos.settings_loading = false;
                self.repos.saving = false;
                self.repos.adding = None;
                if let Err(error) = result {
                    self.toast(error, None, true, ochre_wire::source_control::Cta::None);
                }
                // What changed shows at once.
                self.repos.settings = None;
                self.repos.thread = None;
                self.repos.choices = None;
            }
        }
    }

    // ---- The repositories control -----------------------------------------------------------

    /// Picks the repositories a new worktree takes and remembers them for the project.
    pub(crate) fn choose_repositories(&mut self, paths: Vec<String>) {
        if let Some(project) = self.draft_project.clone() {
            self.repos.remembered.insert(project, paths.clone());
            self.save_remembered();
        }
        self.repos.chosen = Some(paths);
    }

    fn save_remembered(&self) {
        let file = serde_json::json!({
            "chosen": self.repos.remembered,
            "base_branches": self.repos.base_branches,
        });
        let _ = self.platform.write(
            &self.platform.data_dir().join(REMEMBERED_FILE),
            file.to_string().as_bytes(),
        );
    }

    fn toggle_repository(&mut self, path: &str, on: bool) {
        let Some((_, choices)) = self.repos.choices.clone() else {
            return;
        };
        let selection = resolve(Some(&choices), self.repos.chosen.as_deref());
        let next: Vec<String> = choices
            .iter()
            .filter(|c| {
                if ochre_core::same_path(&c.path, path) {
                    on
                } else {
                    selection
                        .selected
                        .iter()
                        .any(|s| ochre_core::same_path(s, &c.path))
                }
            })
            .map(|c| c.path.clone())
            .collect();
        self.choose_repositories(next);
    }

    // ---- The project's own commands -----------------------------------------------------------

    /// Whether a worktree thread cannot start before a person looks at the project's own
    /// commands; opens the dialog that asks.
    ///
    /// The host is asked; this answers whether the send waits for it (true) or goes on at once.
    /// The answer sends again, or opens the dialog.
    pub(crate) fn ask_layout_approval(&mut self, how: SendAs) -> bool {
        if how.asked == Asked::Commands {
            return false;
        }
        let Some(project) = self.draft_project.clone() else {
            return false;
        };
        if self.is_scratch(&project) || !(self.draft_worktree || self.multi_models().is_some()) {
            return false;
        }
        if self
            .client
            .policy()
            .denied_by(ochre_wire::policy::Capability::WorktreeLayoutCommands)
            .is_some()
        {
            return false;
        }
        // A group has a draft of its own in the same project.
        let draft = self.draft_key();
        self.call_then::<ochre_wire::method::LayoutCommandsRead>(
            ochre_wire::projects::ProjectParams {
                project_id: project.clone(),
            },
            move |state, found| {
                if !state.still_open(&draft) {
                    return;
                }
                let pending: Vec<_> = found
                    .map(|found| found.commands)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|c| !c.approved)
                    .collect();
                if pending.is_empty() {
                    state.send_approved(&draft, how);
                    return;
                }
                let project_name = state
                    .projects
                    .iter()
                    .find(|p| p.id == project)
                    .map(|p| p.name.clone())
                    .unwrap_or_default();
                state.repos.approval = Some(Approval {
                    project,
                    project_name,
                    commands: pending,
                    draft,
                    how,
                });
            },
        );
        true
    }

    /// Whether that draft is still the open one. Another was neither sent nor asked about, so then
    /// nothing goes and the person is told.
    fn still_open(&mut self, draft: &Option<String>) -> bool {
        let open = self.draft_key() == *draft;
        if !open {
            let title = t!("Message not sent");
            self.toast(title, None, false, ochre_wire::source_control::Cta::None);
        }
        open
    }

    fn send_approved(&mut self, draft: &Option<String>, how: SendAs) {
        if self.still_open(draft) {
            self.send_as(SendAs {
                asked: Asked::Commands,
                ..how
            });
        }
    }

    pub(crate) fn approve_and_send(&mut self) {
        let Some(approval) = self.repos.approval.take() else {
            return;
        };
        let approvals = approval
            .commands
            .iter()
            .map(|c| (c.kind, Some(c.command.clone())))
            .collect();
        self.engine_then::<ochre_wire::method::LayoutApprove>(
            ochre_wire::multi_repo::ApproveParams {
                project_id: approval.project.clone(),
                approvals,
            },
            false,
            move |state, approved| match approved {
                Ok(_) => state.send_approved(&approval.draft, approval.how),
                Err(error) => state.toast(
                    t!("Could not approve the command"),
                    Some(error),
                    true,
                    ochre_wire::source_control::Cta::None,
                ),
            },
        );
    }

    pub(crate) fn set_layout_approval(&mut self, kind: LayoutKind, approve: bool) {
        let Some(data) = &self.repos.settings else {
            return;
        };
        let project = data.project.clone();
        let text = data
            .layout
            .iter()
            .find(|c| c.kind == kind)
            .map(|c| c.command.clone());
        self.engine_then::<ochre_wire::method::LayoutApprove>(
            ochre_wire::multi_repo::ApproveParams {
                project_id: project,
                approvals: vec![(kind, approve.then_some(text).flatten())],
            },
            false,
            move |state, result| {
                if let Err(error) = result {
                    state.toast(
                        if approve {
                            t!("Could not approve the command")
                        } else {
                            t!("Could not revoke the approval")
                        },
                        Some(error),
                        true,
                        ochre_wire::source_control::Cta::None,
                    );
                }
                state.repos.settings = None;
            },
        );
    }

    // ---- Settings: adding and removing folders ---------------------------------------------

    pub(crate) fn track_folder(&mut self, project: ProjectId, folder: TrackedFolder) {
        self.repos.saving = true;
        let client = self.client.clone();
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::ProjectFoldersTrack>(
                    ochre_wire::multi_repo::TrackParams {
                        project_id: project,
                        folders: vec![folder],
                    },
                )
                .await
                .map(|_| ())
                .map_err(|e| crate::client_calls::engine_text(&e));
            Incoming::Repos(Loaded::Done(
                result.map_err(|e| format!("{}: {e}", t!("Failed to add folder"))),
            ))
        });
    }

    pub(crate) fn untrack_folder(&mut self, project: ProjectId, path: String) {
        self.repos.saving = true;
        let client = self.client.clone();
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::ProjectFoldersUntrack>(
                    ochre_wire::multi_repo::UntrackParams {
                        project_id: project,
                        paths: vec![path],
                    },
                )
                .await
                .map(|_| ())
                .map_err(|e| crate::client_calls::engine_text(&e));
            Incoming::Repos(Loaded::Done(
                result.map_err(|e| format!("{}: {e}", t!("Failed to remove folder"))),
            ))
        });
    }

    pub(crate) fn open_add_folder(&mut self, project: ProjectId) {
        let root = self
            .projects
            .iter()
            .find(|p| p.id == project)
            .map(|p| p.root.clone())
            .unwrap_or_default();
        // Repositories next to the project folder are the common case, so the listing starts
        // there.
        let start = Path::new(&root)
            .parent()
            .map(|p| format!("{}{}", p.display(), std::path::MAIN_SEPARATOR))
            .unwrap_or(root);
        let mut path = TextEdit::default();
        path.replace_text(&start);
        self.repos.add = Some(AddFolder {
            project,
            path,
            error: None,
            busy: false,
        });
    }

    pub(crate) fn submit_add_folder(&mut self) {
        let Some(add) = &mut self.repos.add else {
            return;
        };
        let query = add.path.text.trim().to_owned();
        let Some(dir) = crate::folders::target(&self.host_fs, &query) else {
            add.error = Some(jsx!(
                "This connection cannot browse folders. Enter an absolute path."
            ));
            return;
        };
        let (project, path) = (add.project.clone(), dir.to_string_lossy().into_owned());
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        add.busy = true;
        let client = self.client.clone();
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::ProjectFoldersTrack>(
                    ochre_wire::multi_repo::TrackParams {
                        project_id: project,
                        folders: vec![TrackedFolder { path, name }],
                    },
                )
                .await
                .map(|_| ())
                .map_err(|e| crate::client_calls::engine_text(&e));
            Incoming::RepoAdded(result)
        });
    }

    pub(crate) fn add_folder_done(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.repos.add = None;
                self.repos.settings = None;
            }
            Err(error) => {
                if let Some(add) = &mut self.repos.add {
                    add.busy = false;
                    add.error = Some(error);
                }
            }
        }
    }

    // ---- The details card ----------------------------------------------------------------------

    pub(crate) fn toggle_repository_section(&mut self, path: &str) {
        self.repos.expanded = if self.repos.expanded.as_deref() == Some(path) {
            None
        } else {
            Some(path.to_owned())
        };
        self.repos.branch_pick = None;
        self.sync_refs(false);
        self.refresh_git(true);
    }

    pub(crate) fn add_repository_worktree(&mut self, repository: ProjectFolder) {
        let Some(thread) = self.selected.clone() else {
            return;
        };
        self.repos.adding = Some(repository.name.clone());
        self.repos.add_menu = false;
        let client = self.client.clone();
        let name = repository.name;
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::TaskFolderAddRepository>(
                    ochre_wire::multi_repo::AddRepository {
                        thread_id: thread,
                        path: repository.path,
                    },
                )
                .await
                .map(|_| ())
                .map_err(|e| {
                    format!(
                        "{}: {}",
                        t!("Could not add {name}", name = name),
                        crate::client_calls::engine_text(&e)
                    )
                });
            Incoming::Repos(Loaded::Done(result))
        });
    }

    pub(crate) fn pin_repository(&mut self, path: String) {
        let Some(thread) = self.selected.clone() else {
            return;
        };
        let pins = self.repos.pinned.entry(thread).or_default();
        if !pins.contains(&path) {
            pins.push(path.clone());
        }
        self.repos.add_menu = false;
        self.repos.expanded = Some(path);
        self.repos.branch_pick = None;
        self.sync_refs(false);
        self.refresh_git(true);
    }

    pub(crate) fn unpin_repository(&mut self, path: &str) {
        if let Some(thread) = self.selected.clone()
            && let Some(pins) = self.repos.pinned.get_mut(&thread)
        {
            pins.retain(|p| p != path);
        }
        if self.repos.expanded.as_deref() == Some(path) {
            self.repos.expanded = None;
            self.sync_refs(false);
        }
    }

    pub(crate) fn open_add_menu(&mut self) {
        self.repos.add_menu = !self.repos.add_menu;
        if !self.repos.add_menu {
            return;
        }
        let Some(project) = self
            .thread
            .as_ref()
            .map(|t| t.summary.thread.project_id.clone())
        else {
            return;
        };
        let client = self.client.clone();
        self.spawn_message(async move {
            let folders = client
                .call::<ochre_wire::method::ProjectFolders>(ochre_wire::projects::ProjectParams {
                    project_id: project,
                })
                .await
                .map(|found| found.folders)
                .unwrap_or_default();
            Incoming::Repos(Loaded::Other(folders))
        });
    }
}

/// Where the last repository choice and base branch of each project are kept.
const REMEMBERED_FILE: &str = "repository-choices.json";

type Remembered = (HashMap<ProjectId, Vec<String>>, HashMap<ProjectId, String>);

fn load_remembered(platform: &dyn Platform) -> Remembered {
    #[derive(serde::Deserialize, Default)]
    struct File {
        #[serde(default)]
        chosen: HashMap<ProjectId, Vec<String>>,
        #[serde(default)]
        base_branches: HashMap<ProjectId, String>,
    }
    let file: File = platform
        .read(&platform.data_dir().join(REMEMBERED_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    (file.chosen, file.base_branches)
}

async fn settings_data(
    client: &ochre_client::Client,
    policy: &ochre_wire::policy::ManagedPolicy,
    project: &ProjectId,
    clock: f64,
) -> Option<SettingsData> {
    let params = || ochre_wire::projects::ProjectParams {
        project_id: project.clone(),
    };
    Some(SettingsData {
        project: project.clone(),
        folders: client
            .call::<ochre_wire::method::ProjectFolders>(params())
            .await
            .ok()?
            .folders,
        suggested: client
            .call::<ochre_wire::method::ProjectFoldersSuggested>(params())
            .await
            .map(|found| found.folders)
            .unwrap_or_default(),
        layout: client
            .call::<ochre_wire::method::LayoutCommandsRead>(params())
            .await
            .map(|found| found.commands)
            .unwrap_or_default(),
        policy_denial: policy
            .capability_denial(ochre_wire::policy::Capability::WorktreeLayoutCommands),
        loaded_at: clock,
    })
}

// ---- The repositories control (the strip under a new worktree thread's composer) -----------------

/// T3's `WorktreeRepositoriesControl`: shown beside the workspace picker while the draft is a new
/// worktree and its project has repositories.
pub(crate) fn strip_control(state: &AppState, kit: &Kit) -> Option<El> {
    if !state.draft_worktree || !state.spans_repositories() {
        return None;
    }
    let choices = state.repos.choices.as_ref().map(|(_, c)| c.as_slice());
    let selection = resolve(choices, state.repos.chosen.as_deref());
    let color = if selection.needs_choice {
        kit.c.warning.fg
    } else {
        kit.c.text_muted
    };
    Some(
        row()
            .key("repositories-trigger")
            .role("button")
            .label(t!(
                "Repositories in the new worktree: {selection}",
                selection = selection.label
            ))
            .focusable(true)
            .h(tap(24.0))
            .px(7.0)
            .gap(6.0)
            .min_w(0.0)
            .center_y()
            .radius(kit.radius.md)
            .fill(if state.repos.menu {
                kit.c.hover
            } else {
                Color::TRANSPARENT
            })
            .hover(kit.c.hover)
            .on_press(|state: &mut AppState| {
                state.repos.menu = !state.repos.menu;
                state.workspace_menu_open = false;
                state.branch_picker = None;
            })
            .child(glyph(&icons::FOLDER_GIT, 12.0, color))
            .child(
                text(selection.label)
                    .font(kit.ty.small)
                    .color(color)
                    .truncate()
                    .shrink()
                    .min_w(0.0),
            ),
    )
}

fn menu_label(kit: &Kit, label: String) -> El {
    text(label)
        .font(kit.ty.small_medium)
        .color(kit.c.text_muted)
        .px(8.0)
        .py(6.0)
        .wrap()
}

fn menu_action(
    kit: &Kit,
    key: &'static str,
    label: String,
    enabled: bool,
    on: impl Fn(&mut AppState) + 'static,
) -> El {
    let r = row()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(enabled)
        .w_full()
        .h(tap(28.0))
        .px(8.0)
        .center_y()
        .radius(kit.radius.sm)
        .opacity(if enabled { 1.0 } else { 0.5 })
        .child(text(label).font(kit.ty.ui).color(kit.c.text_base));
    if enabled {
        r.hover(kit.c.text_base.alpha(0.09)).on_press(on)
    } else {
        r
    }
}

fn repositories_menu(state: &AppState, kit: &Kit) -> El {
    let choices = state
        .repos
        .choices
        .as_ref()
        .map(|(_, c)| c.clone())
        .unwrap_or_default();
    let selection = resolve(Some(&choices), state.repos.chosen.as_deref());
    let filter = ochre_wire::search_fold::fold_search(state.repos.filter.text.trim());
    let mut list = col().w_full().max_h(280.0).scroll(ScrollSpec::default());
    let visible: Vec<&Choice> = choices
        .iter()
        .filter(|c| {
            filter.is_empty()
                || ochre_wire::search_fold::fold_search(&c.name).contains(&filter)
                || ochre_wire::search_fold::fold_search(c.relative.as_deref().unwrap_or(&c.path))
                    .contains(&filter)
        })
        .collect();
    if visible.is_empty() {
        list = list.child(menu_label(kit, jsx!("No repositories match")));
    }
    for (index, choice) in visible.iter().enumerate() {
        let on = selection
            .selected
            .iter()
            .any(|s| ochre_core::same_path(s, &choice.path));
        let path = choice.path.clone();
        list = list.child(
            row()
                .key(format!("repository-choice-{index}"))
                .role("checkbox")
                .label(choice.name.clone())
                .focusable(true)
                .w_full()
                .min_h(28.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.sm)
                .hover(kit.c.text_base.alpha(0.09))
                .on_press(move |state: &mut AppState| state.toggle_repository(&path, !on))
                .child(
                    Checkbox::new(on)
                        .label(choice.name.clone())
                        .hide_label()
                        .build(kit),
                )
                .child(
                    text(choice.name.clone())
                        .font(kit.ty.ui)
                        .color(kit.c.text_base)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .children(
                    choice
                        .relative
                        .clone()
                        .filter(|r| *r != choice.name)
                        .map(|r| {
                            text(r)
                                .font(kit.ty.small)
                                .color(kit.c.text_muted)
                                .truncate()
                                .shrink()
                                .min_w(0.0)
                        }),
                ),
        );
    }
    let mut body = col()
        .key("repositories-menu")
        .role("listbox")
        .label(t!("Repositories"))
        .w(320.0)
        .padding(4.0);
    if choices.len() > FILTER_ABOVE {
        body = body.child(
            row().w_full().px(4.0).pb(4.0).child(
                TextInput::new(&state.repos.filter)
                    .label(t!("Filter repositories"))
                    .placeholder(t!("Filter repositories"))
                    .width(None)
                    .on_edit(|state: &mut AppState| &mut state.repos.filter)
                    .build(kit)
                    .key("repositories-filter")
                    .grow(1.0),
            ),
        );
    }
    body = body
        .child(menu_label(
            kit,
            if selection.needs_choice {
                t!("Choose the repositories this thread works on")
            } else {
                t!("Each gets its own worktree on the thread's branch")
            },
        ))
        .child(list.scroll_bar(kit));
    // A plain project folder has no branch picker of its own, so the base branch is named here.
    if !state.is_git_folder() {
        body = body
            .child(el().w_full().h(1.0).my(4.0).fill(kit.c.border_muted))
            .child(menu_label(
                kit,
                jsx!("Start from this branch where a repository has it"),
            ))
            .child(
                row().w_full().px(4.0).pb(4.0).child(
                    TextInput::new(&state.repos.base_branch)
                        .label(t!("Base branch"))
                        .placeholder(t!("Each repository's default branch"))
                        .width(None)
                        .on_edit(|state: &mut AppState| &mut state.repos.base_branch)
                        .build(kit)
                        .key("repositories-base-branch")
                        .grow(1.0),
                ),
            );
    }
    let all = selection.selected.len() == choices.len();
    let none = state.repos.chosen.is_some() && selection.selected.is_empty();
    let every: Vec<String> = choices.iter().map(|c| c.path.clone()).collect();
    body.child(el().w_full().h(1.0).my(4.0).fill(kit.c.border_muted))
        .child(menu_action(
            kit,
            "repositories-all",
            t!("Select all"),
            !all,
            move |state| state.choose_repositories(every.clone()),
        ))
        .child(menu_action(
            kit,
            "repositories-none",
            t!("Select none"),
            !none,
            |state| state.choose_repositories(Vec::new()),
        ))
}

/// Everything this module draws over the page: the repositories menu, the Add folder dialog and
/// the approval of the project's own commands.
pub(crate) fn overlay(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    if state.repos.menu && state.draft_worktree && state.spans_repositories() {
        overlays.push(
            el().key("repositories-menu-dismiss")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .on_press(|state: &mut AppState| state.repos.menu = false)
                .a11y_hidden(),
        );
        overlays.push(popover::anchored(
            kit,
            popover::raised(kit, repositories_menu(state, kit), kit.radius.lg),
            "repositories-trigger",
            Placement::TopStart,
            6.0,
        ));
    }
    if state.repos.add_menu && state.thread.is_some() {
        overlays.push(
            el().key("repositories-add-dismiss")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .on_press(|state: &mut AppState| state.repos.add_menu = false)
                .a11y_hidden(),
        );
        overlays.push(popover::anchored(
            kit,
            popover::raised(kit, add_menu(state, kit), kit.radius.lg),
            "repositories-add",
            Placement::BottomStart,
            6.0,
        ));
    }
    add_folder_dialog(state, kit, overlays);
    approval_dialog(state, kit, overlays);
}

// ---- The details card -------------------------------------------------------------------------------

/// One repository section of the details card.
struct Section {
    key: String,
    name: String,
    removable: bool,
}

fn sections(state: &AppState) -> Vec<Section> {
    // The folder's own rows show the repository it stands for.
    let Some(thread) = state.thread.as_ref().filter(|_| !state.only_repository()) else {
        return Vec::new();
    };
    let Some(data) = state
        .repos
        .thread
        .as_ref()
        .filter(|t| Some(&t.thread) == state.selected.as_ref())
    else {
        return Vec::new();
    };
    let task_folder = thread
        .summary
        .thread
        .worktree
        .as_ref()
        .is_some_and(|w| w.task_folder.is_some());
    let cwd = state.workspace_root();
    let mut out: Vec<Section> = Vec::new();
    if task_folder {
        out.extend(data.folders.iter().map(|f| Section {
            key: f.path.clone(),
            name: f.name.clone(),
            removable: false,
        }));
    } else {
        // What the thread changed, then what the person pinned.
        let changed: HashSet<&str> = thread
            .turns
            .iter()
            .flat_map(|t| &t.folder_checkpoints)
            .filter(|c| match (&c.before, &c.after) {
                (Some(b), Some(a)) => b.tree != a.tree,
                (Some(_), None) => true,
                _ => false,
            })
            .map(|c| c.folder.as_str())
            .collect();
        let pins = state
            .repos
            .pinned
            .get(&thread.summary.thread.id)
            .cloned()
            .unwrap_or_default();
        for f in &data.folders {
            let pinned = pins.iter().any(|p| ochre_core::same_path(p, &f.path));
            if (changed.iter().any(|c| ochre_core::same_path(c, &f.path)) || pinned)
                && cwd
                    .as_ref()
                    .is_none_or(|c| !ochre_core::same_path(&c.to_string_lossy(), &f.path))
            {
                out.push(Section {
                    key: f.path.clone(),
                    name: f.name.clone(),
                    removable: pinned,
                });
            }
        }
    }
    out
}

fn section_row(state: &AppState, kit: &Kit, section: &Section, index: usize) -> El {
    let expanded = state.repos.expanded.as_deref() == Some(section.key.as_str());
    let summary = state.repos.summaries.get(&section.key).map(|(_, s)| s);
    let line = match summary {
        None => String::new(),
        Some(s) if !s.is_repo => t!("Not a Git repository"),
        Some(s) => s.branch.clone().unwrap_or_else(|| t!("Detached HEAD")),
    };
    let key = section.key.clone();
    let head = row()
        .key(format!("repository-section-{index}"))
        .role("button")
        .label(t!("Repository {name}", name = section.name))
        .focusable(true)
        .w_full()
        .h(tap(32.0))
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .hover(kit.c.text_base.alpha(0.08))
        .on_press(move |state: &mut AppState| state.toggle_repository_section(&key))
        .child(glyph(
            if expanded {
                &icons::CHEVRON_DOWN
            } else {
                &icons::CHEVRON_RIGHT
            },
            16.0,
            kit.c.text_muted,
        ))
        .child(
            text(section.name.clone())
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base.alpha(0.8))
                .truncate()
                .shrink()
                .max_w(110.0)
                .min_w(0.0),
        )
        .child({
            let branch = text(line)
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0);
            // Keyed once the host has answered, so a headless script can wait for it.
            if summary.is_some() {
                branch.key(format!("repository-branch-{index}"))
            } else {
                branch
            }
        })
        .children(summary.filter(|s| s.is_repo).and_then(|s| s.pr).map(|n| {
            text(format!("#{n}"))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
        }))
        .children(summary.filter(|s| s.is_repo && s.changed > 0).map(|s| {
            row()
                .gap(6.0)
                .child(
                    text(format!("+{}", crate::git_actions::count(s.insertions)))
                        .font(kit.ty.mono)
                        .color(kit.c.success.fg),
                )
                .child(
                    text(format!("-{}", crate::git_actions::count(s.deletions)))
                        .font(kit.ty.mono)
                        .color(kit.c.danger.fg),
                )
        }));
    let mut group = col()
        .key(format!("repository-group-{index}"))
        .role("group")
        .label(t!("Repository {name}", name = section.name))
        .w_full()
        .child(head);
    if expanded {
        let mut body = col().w_full().pl(16.0);
        if let Some(rows) = crate::git_actions::section_rows(state, kit) {
            body = body.child(rows);
        }
        if section.removable {
            let key = section.key.clone();
            body = body.child(
                row()
                    .key(format!("repository-unpin-{index}"))
                    .role("button")
                    .label(jsx!("Remove from this thread"))
                    .focusable(true)
                    .w_full()
                    .h(tap(32.0))
                    .px(10.0)
                    .gap(10.0)
                    .center_y()
                    .radius(8.0)
                    .hover(kit.c.text_base.alpha(0.08))
                    .on_press(move |state: &mut AppState| state.unpin_repository(&key))
                    .child(glyph(&icons::CLOSE, 16.0, kit.c.text_muted))
                    .child(
                        text(jsx!("Remove from this thread"))
                            .font(kit.ty.ui_medium)
                            .color(kit.c.text_muted),
                    ),
            );
        }
        group = group.child(body);
    }
    group
}

fn add_menu(state: &AppState, kit: &Kit) -> El {
    let task_folder = state
        .thread
        .as_ref()
        .and_then(|t| t.summary.thread.worktree.as_ref())
        .and_then(|w| w.task_folder.as_ref());
    let cwd = state
        .workspace_root()
        .map(|c| c.to_string_lossy().into_owned());
    let shown: HashSet<String> = sections(state).into_iter().map(|s| s.key).collect();
    let choices: Vec<&ProjectFolder> = state
        .repos
        .other
        .iter()
        .filter(|f| f.state == FolderState::Git)
        .filter(|f| match task_folder {
            Some(folder) => !folder
                .repositories
                .iter()
                .any(|r| ochre_core::same_path(&r.repository_path, &f.path)),
            None => {
                cwd.as_deref()
                    .is_none_or(|c| !ochre_core::same_path(c, &f.path))
                    && !shown.iter().any(|s| ochre_core::same_path(s, &f.path))
            }
        })
        .collect();
    let mut body = col()
        .key("repositories-add-menu")
        .role("menu")
        .w(260.0)
        .padding(4.0);
    if choices.is_empty() {
        body = body.child(menu_label(kit, jsx!("No other repositories")));
    }
    for (index, folder) in choices.into_iter().enumerate() {
        let folder = folder.clone();
        let name = folder.name.clone();
        let adds_worktree = task_folder.is_some();
        body = body.child(
            row()
                .key(format!("repositories-other-{index}"))
                .role("button")
                .label(name.clone())
                .focusable(true)
                .w_full()
                .h(tap(28.0))
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.sm)
                .hover(kit.c.text_base.alpha(0.09))
                .on_press(move |state: &mut AppState| {
                    if adds_worktree {
                        state.add_repository_worktree(folder.clone());
                    } else {
                        state.pin_repository(folder.path.clone());
                    }
                })
                .child(glyph(&icons::FOLDER_GIT, 14.0, kit.c.text_muted))
                .child(
                    text(name.clone())
                        .font(kit.ty.ui)
                        .color(kit.c.text_base)
                        .truncate(),
                ),
        );
    }
    body
}

/// The repository sections and the "Other repositories..." row under the folder's own git
/// controls.
pub(crate) fn details_sections(state: &AppState, kit: &Kit) -> Option<El> {
    if state.thread.is_none() || state.in_scratch() || !state.thread_spans_repositories() {
        return None;
    }
    let all = sections(state);
    let (visible, hidden) = if state.repos.show_all || all.len() <= SECTIONS_VISIBLE {
        (all.len(), 0)
    } else {
        (SECTIONS_VISIBLE, all.len() - SECTIONS_VISIBLE)
    };
    let task_folder = state
        .thread
        .as_ref()
        .and_then(|t| t.summary.thread.worktree.as_ref())
        .is_some_and(|w| w.task_folder.is_some());
    let mut out = col().key("repository-sections").w_full();
    if all.is_empty() && !state.only_repository() {
        out = out.child(
            text(if task_folder {
                t!("This thread has no repository worktrees yet.")
            } else {
                t!("Repositories appear here once this thread changes them.")
            })
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .wrap()
            .px(10.0)
            .py(8.0),
        );
    }
    for (index, section) in all.iter().enumerate().take(visible) {
        out = out.child(section_row(state, kit, section, index));
    }
    let toggle_label = if state.repos.show_all {
        Some(t!("Show fewer"))
    } else if hidden > 0 {
        Some(t!("Show {count} more", count = hidden))
    } else {
        None
    };
    if let Some(label) = toggle_label.filter(|_| hidden > 0 || state.repos.show_all) {
        out = out.child(
            row()
                .key("repositories-show-more")
                .role("button")
                .label(label.clone())
                .focusable(true)
                .w_full()
                .h(tap(32.0))
                .px(10.0)
                .pl(36.0)
                .center_y()
                .radius(8.0)
                .hover(kit.c.text_base.alpha(0.08))
                .on_press(|state: &mut AppState| state.repos.show_all = !state.repos.show_all)
                .child(text(label).font(kit.ty.ui_medium).color(kit.c.text_muted)),
        );
    }
    let busy = state.repos.adding.clone();
    out = out.child(
        row()
            .key("repositories-add")
            .role("button")
            .label(t!("Other repositories..."))
            .focusable(busy.is_none())
            .w_full()
            .h(tap(32.0))
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(8.0)
            .opacity(if busy.is_some() { 0.64 } else { 1.0 })
            .hover(kit.c.text_base.alpha(0.08))
            .on_press(|state: &mut AppState| {
                if state.repos.adding.is_none() {
                    state.open_add_menu();
                }
            })
            .child(glyph(&icons::PLUS, 16.0, kit.c.text_muted))
            .child(
                text(match &busy {
                    None => t!("Other repositories..."),
                    Some(name) => t!("Adding a worktree of {name}...", name = name.as_str()),
                })
                .font(kit.ty.ui_medium)
                .color(kit.c.text_muted),
            ),
    );
    Some(out)
}

// ---- Settings: Projects > Repositories and Worktree layout --------------------------------------------

fn pill(kit: &Kit, label: String, warn: bool) -> El {
    el().px(6.0)
        .h(18.0)
        .center()
        .radius(kit.radius.sm)
        .border(
            1.0,
            if warn {
                kit.c.warning.fg
            } else {
                kit.c.border_muted
            },
        )
        .child(text(label).font(kit.ty.small).color(if warn {
            kit.c.warning.fg
        } else {
            kit.c.text_muted
        }))
}

fn state_label(state: FolderState) -> String {
    match state {
        FolderState::Git => t!("Git repository"),
        FolderState::Plain => t!(
            "Folder",
            context = "a plain folder that is not a Git repository"
        ),
        FolderState::Missing => t!("Missing", context = "folder state: not found on disk"),
    }
}

/// T3's Repositories section of a project's settings: what is found inside the project folder,
/// the folders added on this machine and the ones its `.code-workspace` file offers.
pub(crate) fn settings_section(
    state: &AppState,
    kit: &Kit,
    project: &ochre_core::Project,
    section: &impl Fn(&Kit, &str, &str, Vec<El>) -> El,
    row_of: &impl Fn(&Kit, &str, Option<&str>, El) -> El,
) -> El {
    let data = state
        .repos
        .settings
        .as_ref()
        .filter(|d| d.project == project.id);
    let busy = state.repos.saving || data.is_none();
    let full = data.is_some_and(|d| d.folders.len() >= ochre_core::PROJECT_TRACKED_FOLDERS_MAX);
    let id = project.id.clone();
    let mut rows = vec![row_of(
        kit,
        &t!("Environment"),
        Some(&project.root),
        Button::new(jsx!("Add folder"))
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .disabled(busy || full)
            .on_press(move |state: &mut AppState| state.open_add_folder(id.clone()))
            .build(kit)
            .key("repositories-add-folder"),
    )];
    if let Some(data) = data {
        if data.folders.is_empty() {
            rows.push(
                text(jsx!("Repositories inside this folder are part of the project as soon as they are there. Add a folder to bring in one from somewhere else."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap()
                    .px(16.0)
                    .py(8.0),
            );
        }
        for (index, folder) in data.folders.iter().enumerate() {
            let shown =
                relative_label(&project.root, &folder.path).unwrap_or_else(|| folder.path.clone());
            let title = row()
                .gap(8.0)
                .center_y()
                .child(
                    text(folder.name.clone())
                        .font(kit.ty.ui)
                        .color(kit.c.text_base)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .child(pill(
                    kit,
                    state_label(folder.state),
                    folder.state == FolderState::Missing,
                ));
            // A repository inside the project folder is there for as long as it is on disk.
            let control = if folder.discovered {
                el().w(0.0)
            } else {
                let (pid, path, name) =
                    (project.id.clone(), folder.path.clone(), folder.name.clone());
                Button::new(jsx!("Remove"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .disabled(busy)
                    .on_press(move |state: &mut AppState| {
                        state.untrack_folder(pid.clone(), path.clone())
                    })
                    .build(kit)
                    .label(t!("Remove {name} from the project", name = name))
                    .key(format!("repositories-remove-{index}"))
            };
            rows.push(settings_title_row(kit, title, &shown, control));
        }
        for (index, folder) in data.suggested.iter().enumerate() {
            let shown =
                relative_label(&project.root, &folder.path).unwrap_or_else(|| folder.path.clone());
            let title = row()
                .gap(8.0)
                .center_y()
                .child(
                    text(folder.name.clone())
                        .font(kit.ty.ui)
                        .color(kit.c.text_muted)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .child(pill(kit, jsx!("In workspace file"), false));
            let (pid, f) = (project.id.clone(), folder.clone());
            let control = Button::new(t!("Add"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .on_press(move |state: &mut AppState| state.track_folder(pid.clone(), f.clone()))
                .build(kit)
                .label(t!("Add {name} to the project", name = folder.name.as_str()))
                .key(format!("repositories-suggested-{index}"));
            rows.push(settings_title_row(kit, title, &shown, control));
        }
    }
    section(kit, &t!("Repositories"), "", rows)
}

fn settings_title_row(kit: &Kit, title: El, path: &str, control: El) -> El {
    row()
        .w_full()
        .px(16.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(title)
                .child(
                    text(path.to_owned())
                        .font(kit.ty.mono)
                        .color(kit.c.text_muted)
                        .truncate(),
                ),
        )
        .child(control)
}

fn kind_title(kind: LayoutKind) -> String {
    match kind {
        LayoutKind::Create => t!("Create command"),
        LayoutKind::Remove => t!("Remove command"),
    }
}

fn kind_help(kind: LayoutKind) -> String {
    match kind {
        LayoutKind::Create => {
            t!("Runs when a worktree thread starts, and when its folder is restored")
        }
        LayoutKind::Remove => t!("Runs when a thread's worktree is removed"),
    }
}

fn command_box(kit: &Kit, command: &str) -> El {
    col()
        .w_full()
        .radius(kit.radius.md)
        .clip_rounded(kit.radius.md)
        .border(1.0, kit.c.border_muted)
        .fill(kit.c.layer_02)
        .child(
            col()
                .w_full()
                .max_h(192.0)
                .scroll(ScrollSpec::default())
                .child(
                    text(command.to_owned())
                        .font(kit.ty.mono)
                        .color(kit.c.text_base)
                        .padding(10.0)
                        .wrap()
                        .wrap_anywhere(),
                )
                .scroll_bar(kit),
        )
}

/// T3's Worktree layout section: the `worktreeLayout` commands the project's `t3.json` declares
/// and whether each is approved. Nothing when it declares none.
pub(crate) fn layout_section(
    state: &AppState,
    kit: &Kit,
    project: &ochre_core::Project,
    section: &impl Fn(&Kit, &str, &str, Vec<El>) -> El,
    row_of: &impl Fn(&Kit, &str, Option<&str>, El) -> El,
) -> Option<El> {
    let data = state
        .repos
        .settings
        .as_ref()
        .filter(|d| d.project == project.id && !d.layout.is_empty())?;
    let mut rows = vec![
        text(
            data.policy_denial.clone().unwrap_or_else(|| {
                t!("This project's t3.json sets up worktree threads with its own commands. They run on this machine with your permissions, and only as approved here: a command whose text changes needs approval again.")
            }),
        )
        .font(kit.ty.small)
        .color(kit.c.text_muted)
        .wrap()
        .px(16.0)
        .py(10.0),
    ];
    for command in &data.layout {
        let kind = command.kind;
        let approved = command.approved;
        let disabled = !approved && data.policy_denial.is_some();
        let badge = if data.policy_denial.is_some() {
            pill(kit, t!("Off"), false)
        } else if approved {
            pill(kit, jsx!("Approved"), false)
        } else {
            pill(kit, t!("Needs approval"), true)
        };
        let title = row()
            .gap(8.0)
            .center_y()
            .child(
                text(kind_title(kind))
                    .font(kit.ty.ui)
                    .color(kit.c.text_base),
            )
            .child(badge);
        let button = Button::new(if approved {
            t!("Revoke")
        } else {
            t!("Approve")
        })
        .variant(if approved {
            ButtonVariant::Ghost
        } else {
            ButtonVariant::Outline
        })
        .control_size(ControlSize::Small)
        .disabled(disabled)
        .on_press(move |state: &mut AppState| state.set_layout_approval(kind, !approved))
        .build(kit)
        .label(if approved {
            t!("Revoke approval of the {kind} command", kind = kind.name())
        } else {
            t!("Approve the {kind} command", kind = kind.name())
        })
        .key(format!("layout-approve-{}", kind.name()));
        rows.push(
            col()
                .w_full()
                .child(settings_title_row(kit, title, &kind_help(kind), button))
                .child(
                    row()
                        .w_full()
                        .px(16.0)
                        .pb(8.0)
                        .child(command_box(kit, &command.command)),
                ),
        );
    }
    let _ = row_of;
    Some(section(kit, &t!("Worktree layout"), "", rows))
}

fn add_folder_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(add) = &state.repos.add else {
        return;
    };
    let query = add.path.text.clone();
    let (dir, filter) = crate::folders::split(&query);
    let names = crate::folders::expand(&state.host_fs, &dir)
        .and_then(|d| state.host_fs.folders(&d)?.ok())
        .map(|names| crate::folders::matches(&names, &filter))
        .unwrap_or_default();
    let mut list = col()
        .key("add-folder-list")
        .w_full()
        .max_h(200.0)
        .scroll(ScrollSpec::default());
    if let Some(parent) = crate::folders::parent_query(&state.host_fs, &dir) {
        list = list.child(folder_row(kit, "add-folder-up".into(), "..".into(), parent));
    }
    for (index, name) in names.iter().take(100).enumerate() {
        let next = format!("{dir}{name}{}", std::path::MAIN_SEPARATOR);
        list = list.child(folder_row(
            kit,
            format!("add-folder-{index}"),
            name.clone(),
            next,
        ));
    }
    let valid =
        crate::folders::target(&state.host_fs, &query).is_some_and(|p| state.host_fs.is_dir(&p));
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(t!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.repos.add = None)
                .build(kit),
        )
        .child(
            Button::new(jsx!("Add folder"))
                .variant(if add.busy {
                    ButtonVariant::Loading
                } else {
                    ButtonVariant::Submit
                })
                .disabled(!valid || add.busy)
                .on_press(|state: &mut AppState| state.submit_add_folder())
                .build(kit)
                .key("add-folder-submit"),
        );
    let mut body = col()
        .w_full()
        .gap(8.0)
        .px(16.0)
        .child(
            text(jsx!("Folder path"))
                .font(kit.ty.small_medium)
                .color(kit.c.text_base),
        )
        .child(
            TextInput::new(&add.path)
                .label(jsx!("Folder path"))
                .placeholder("/path/to/repository")
                .width(None)
                .on_edit(|state: &mut AppState| {
                    &mut state.repos.add.as_mut().expect("add folder dialog").path
                })
                .on_submit(|state: &mut AppState, _| state.submit_add_folder())
                .build(kit)
                .key("add-folder-path"),
        )
        .child(list.scroll_bar(kit));
    if let Some(error) = &add.error {
        body = body.child(
            text(error.clone())
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap(),
        );
    }
    Dialog::new("add-folder", jsx!("Add folder"))
        .description(jsx!(
            "Track a repository or folder anywhere on this project's machine."
        ))
        .width(480.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.repos.add = None)
        .child(body)
        .child(actions)
        .build(kit, overlays);
}

fn folder_row(kit: &Kit, key: String, label: String, next: String) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(true)
        .w_full()
        .h(tap(28.0))
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(kit.radius.sm)
        .hover(kit.c.text_base.alpha(0.09))
        .on_press(move |state: &mut AppState| {
            if let Some(add) = &mut state.repos.add {
                add.path.replace_text(&next);
                add.error = None;
            }
        })
        .child(glyph(&icons::FOLDER, 14.0, kit.c.text_muted))
        .child(
            text(label)
                .font(kit.ty.ui)
                .color(kit.c.text_base)
                .truncate(),
        )
}

fn approval_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(approval) = &state.repos.approval else {
        return;
    };
    let mut body = col().w_full().gap(12.0).px(16.0);
    for command in &approval.commands {
        body = body.child(
            col()
                .w_full()
                .gap(4.0)
                .child(
                    text(kind_help(command.kind))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .wrap(),
                )
                .child(command_box(kit, &command.command)),
        );
    }
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(t!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.repos.approval = None)
                .build(kit),
        )
        .child(
            Button::new(jsx!("Approve and continue"))
                .variant(ButtonVariant::Submit)
                .on_press(|state: &mut AppState| state.approve_and_send())
                .build(kit)
                .key("layout-approval-continue"),
        );
    Dialog::new("layout-approval", jsx!("Let this project run its worktree commands?"))
        .description(t!(
            "{project} sets up worktree threads with its own commands from t3.json. They run on this machine with your permissions, outside any agent sandbox. You are asked again whenever their text changes.",
            project = approval.project_name.as_str()
        ))
        .width(640.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.repos.approval = None)
        .child(body)
        .child(actions)
        .build(kit, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choices(n: usize) -> Vec<Choice> {
        (0..n)
            .map(|i| Choice {
                name: format!("r{i}"),
                path: format!("/p/r{i}"),
                relative: Some(format!("r{i}")),
            })
            .collect()
    }

    #[test]
    fn every_repository_is_selected_by_default_up_to_eight_and_none_beyond() {
        let eight = resolve(Some(&choices(8)), None);
        assert_eq!(eight.selected.len(), 8);
        assert_eq!(eight.label, "All repositories");
        assert!(!eight.needs_choice);
        let nine = resolve(Some(&choices(9)), None);
        assert!(nine.selected.is_empty());
        assert!(nine.needs_choice);
        assert_eq!(nine.label, "Choose repositories");
        let none = resolve(Some(&choices(3)), Some(&[]));
        assert_eq!(none.label, "No repositories");
        let one = resolve(Some(&choices(3)), Some(&["/p/r1".to_owned()]));
        assert_eq!(one.label, "1 repository");
        let two = resolve(
            Some(&choices(3)),
            Some(&["/p/r0".to_owned(), "/p/r2".to_owned()]),
        );
        assert_eq!(two.label, "2 repositories");
        // A single choice among one is that repository, not "All".
        assert_eq!(resolve(Some(&choices(1)), None).label, "1 repository");
        // A chosen path the project no longer tracks is dropped once its folders are known.
        let gone = resolve(Some(&choices(2)), Some(&["/p/zzz".to_owned()]));
        assert!(gone.selected.is_empty());
        assert_eq!(
            resolve(None, Some(&["/p/zzz".to_owned()])).label,
            "Repositories"
        );
    }

    #[test]
    fn the_last_choice_and_base_branch_of_each_project_are_read_back() {
        let dir = ochre_testdir::tempdir().expect("dir");
        let platform = crate::platform::native_at(dir.path().to_path_buf());
        assert!(load_remembered(&*platform).0.is_empty());
        std::fs::write(
            dir.path().join(REMEMBERED_FILE),
            r#"{"chosen":{"p1":["/p/a"]},"base_branches":{"p1":"develop"}}"#,
        )
        .expect("write");
        let (chosen, bases) = load_remembered(&*platform);
        assert_eq!(chosen[&ProjectId::from("p1")], ["/p/a"]);
        assert_eq!(bases[&ProjectId::from("p1")], "develop");
    }

    #[test]
    fn folders_outside_the_project_are_named_from_it() {
        assert_eq!(
            relative_label("/w/shop", "/w/shop/api").as_deref(),
            Some("api")
        );
        assert_eq!(
            relative_label("/w/shop", "/w/other/lib").as_deref(),
            Some("../other/lib")
        );
        assert_eq!(relative_label("/w/shop", "/w/shop"), None);
    }
}
