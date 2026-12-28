//! Where a thread works (T3's `ThreadWorkspaceDialog.tsx`, `state/threadWorkspace.ts`): "Move to
//! project…", and the warning that pauses a thread whose folder is gone until it has one again.

use std::collections::HashMap;

use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use ochre_core::{Project, ProjectId, ThreadId, TurnId, TurnStatus};
use ochre_i18n::{jsx, t};
use ochre_wire::source_control::Cta;
use ochre_wire::threads::{WorkspaceCheck, WorkspaceTarget};
use ochre_wire::{ThreadSummary, WorkspaceMissing};
use rune::{El, ScrollSpec, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, RadioItem};

use crate::app::AppState;
use crate::icons;
use crate::view::glyph;

/// What the host said of the folder a turn found gone.
enum Look {
    Asking,
    Said(WorkspaceCheck),
    /// It could not say, which must not block sending.
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Project,
    Scratch,
}

#[derive(Clone, PartialEq, Eq)]
enum Choice {
    Project(ProjectId),
    Scratch,
}

struct MoveDialog {
    thread: ThreadId,
    mode: Mode,
    search: TextEdit,
    choice: Option<Choice>,
    pending: bool,
    error: Option<String>,
}

#[derive(Default)]
pub(crate) struct WorkspaceUi {
    looks: HashMap<ThreadId, (TurnId, Look)>,
    dialog: Option<MoveDialog>,
}

/// The folder browser picks a thread's folder rather than a project to add.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct FolderFor {
    thread: ThreadId,
    /// "Change project folder": the project's own folder is replaced.
    project: bool,
}

/// The end of the timeline while the thread's folder is gone.
pub(crate) struct Missing<'a> {
    pub(crate) path: String,
    look: Option<&'a WorkspaceCheck>,
    asking: bool,
}

/// T3's limits on "Move to project" that show in the menu; the engine checks the rest.
pub(crate) fn can_move(summary: &ThreadSummary) -> bool {
    let t = &summary.thread;
    !t.archived && t.side_chat.is_none() && crate::sidebar::parent_of(t).is_none()
}

impl AppState {
    /// Asks the host about the open threads whose last turn found their folder gone, once a turn.
    pub(crate) fn workspace_tick(&mut self) -> bool {
        let open: Vec<(ThreadId, TurnId)> = self
            .thread
            .iter()
            .chain(
                self.side_chats
                    .panes
                    .values()
                    .filter_map(|pane| pane.view.as_ref()),
            )
            .filter(|view| view.summary.workspace_missing.is_some())
            .filter_map(|view| {
                let id = view.summary.thread.id.clone();
                let turn = self.client.missing_workspace(&id)?.turn_id;
                Some((id, turn))
            })
            .filter(|(id, turn)| {
                self.extra
                    .workspace
                    .looks
                    .get(id)
                    .is_none_or(|(seen, _)| seen != turn)
            })
            .collect();
        let asked = !open.is_empty();
        for (id, turn) in open {
            self.look_at_workspace(id, turn);
        }
        asked
    }

    fn look_at_workspace(&mut self, id: ThreadId, turn: TurnId) {
        self.extra
            .workspace
            .looks
            .insert(id.clone(), (turn.clone(), Look::Asking));
        let client = self.client.clone();
        let asked = id.clone();
        self.ask_then(
            async move { client.check_thread_workspace(&asked).await },
            move |state, answer| {
                let look = match answer {
                    Ok(check) => Look::Said(check),
                    Err(_) => Look::Failed,
                };
                if let Some(entry) = state.extra.workspace.looks.get_mut(&id)
                    && entry.0 == turn
                {
                    entry.1 = look;
                }
            },
        );
    }

    /// The warning to show in a thread, which also pauses sending in it.
    pub(crate) fn missing_workspace(&self, thread: &ThreadId) -> Option<Missing<'_>> {
        self.summary_of(thread)?.workspace_missing.as_ref()?;
        let WorkspaceMissing { turn_id, path } = self.client.missing_workspace(thread)?;
        let look = self
            .extra
            .workspace
            .looks
            .get(thread)
            .filter(|(turn, _)| *turn == turn_id)
            .map(|(_, look)| look);
        match look {
            Some(Look::Failed) => None,
            Some(Look::Said(check)) => check.missing.then_some(Missing {
                path,
                look: Some(check),
                asking: false,
            }),
            Some(Look::Asking) | None => Some(Missing {
                path,
                look: None,
                asking: true,
            }),
        }
    }

    /// Sending, steering, compacting and resuming wait for the composer's thread to have a folder
    /// again. Editing a queued message does not.
    pub(crate) fn workspace_blocks(&self) -> bool {
        self.cs().editing_queued.is_none()
            && self
                .subject_id()
                .is_some_and(|id| self.missing_workspace(&id).is_some())
    }

    /// The thread's last message never reached the agent, because its folder was gone; it is sent
    /// when the thread is resumed.
    pub(crate) fn message_waits_for_folder(&self) -> bool {
        self.view().is_some_and(|thread| {
            thread
                .turns
                .iter()
                .filter(|t| !t.waiting)
                .max_by_key(|t| (t.created_at, &t.id))
                .is_some_and(|t| match &t.status {
                    TurnStatus::Failed { message } => {
                        t.started_at.is_none()
                            && ochre_core::workspace::missing_workspace_path(message).is_some()
                    }
                    _ => false,
                })
        })
    }

    pub(crate) fn open_move_dialog(
        &mut self,
        thread: ThreadId,
        onto: Option<ProjectId>,
        tx: &mut Tx,
    ) {
        self.in_window(tx, move |state, tx| {
            tx.focus_when_shown("move-search", false);
            state.move_dialog(thread, Mode::Project, onto.map(Choice::Project));
        });
    }

    fn move_dialog(&mut self, thread: ThreadId, mode: Mode, choice: Option<Choice>) {
        self.extra.workspace.dialog = Some(MoveDialog {
            thread,
            mode,
            search: TextEdit::default(),
            choice,
            pending: false,
            error: None,
        });
    }

    fn submit_move(&mut self) {
        let Some(dialog) = self.extra.workspace.dialog.as_mut().filter(|d| !d.pending) else {
            return;
        };
        let target = match (dialog.mode, &dialog.choice) {
            (Mode::Scratch, _) | (_, Some(Choice::Scratch)) => WorkspaceTarget::Scratch,
            (_, Some(Choice::Project(id))) => WorkspaceTarget::Project {
                project_id: id.clone(),
            },
            (_, None) => return,
        };
        dialog.pending = true;
        dialog.error = None;
        let thread = dialog.thread.clone();
        self.move_workspace(thread, target, |state, moved| {
            if let Some(dialog) = state.extra.workspace.dialog.as_mut() {
                dialog.pending = false;
                match moved {
                    Ok(()) => state.extra.workspace.dialog = None,
                    Err(error) => dialog.error = Some(error),
                }
            }
        });
    }

    fn move_workspace(
        &mut self,
        thread: ThreadId,
        target: WorkspaceTarget,
        then: impl FnOnce(&mut AppState, Result<(), String>) + Send + 'static,
    ) {
        let project_folder = matches!(target, WorkspaceTarget::ProjectDirectory { .. });
        let client = self.client.clone();
        let moving = thread.clone();
        self.ask_then(
            async move { client.move_thread_workspace(&moving, target).await },
            move |state, answer| {
                let done = answer
                    .map(|_| ())
                    .map_err(|e| crate::client_calls::engine_text(&e));
                if done.is_ok() {
                    state.extra.workspace.looks.remove(&thread);
                    state.toast(
                        if project_folder {
                            t!("Project folder updated")
                        } else {
                            t!("Thread workspace updated")
                        },
                        None,
                        false,
                        Cta::None,
                    );
                    state.refresh();
                }
                then(state, done);
            },
        );
    }

    /// "Choose folder" and "Change project folder" open the palette's folder browser, as T3's do.
    fn open_folder_for(&mut self, thread: ThreadId, project: bool, tx: &mut Tx) {
        self.open_palette_view(crate::palette::View::Sources, tx);
        self.palette_view.clear();
        self.open_browser(None);
        if let Some(browse) = self.browse.as_mut() {
            browse.folder_for = Some(FolderFor { thread, project });
        }
    }

    /// The folder browser's answer while it picks a thread's folder.
    pub(crate) fn use_folder(&mut self, folder_for: FolderFor, path: String) {
        if let Some(browse) = self.browse.as_mut() {
            if browse.adding {
                return;
            }
            browse.adding = true;
            browse.error = None;
        }
        let target = if folder_for.project {
            WorkspaceTarget::ProjectDirectory { path }
        } else {
            WorkspaceTarget::Directory { path }
        };
        let picked = folder_for.clone();
        self.move_workspace(folder_for.thread, target, move |state, moved| {
            let shown = state
                .browse
                .as_mut()
                .filter(|b| b.folder_for.as_ref() == Some(&picked));
            match (moved, shown) {
                (Ok(()), Some(_)) => {
                    state.browse = None;
                    state.palette_open = false;
                    state.palette_view.clear();
                }
                (Err(error), Some(browse)) => {
                    browse.adding = false;
                    browse.error = Some(error);
                }
                (Err(error), None) => state.toast(
                    t!("Could not change the workspace."),
                    Some(error),
                    true,
                    Cta::None,
                ),
                (Ok(()), None) => {}
            }
        });
    }
}

/// T3's `MissingWorkspaceWarning`.
pub(crate) fn missing_row(state: &AppState, thread: &ThreadId, kit: &Kit) -> Option<El> {
    let missing = state.missing_workspace(thread)?;
    let button = |label: String, variant, key: &'static str| {
        Button::new(label)
            .variant(variant)
            .control_size(ControlSize::Small)
            .disabled(false)
            .build(kit)
            .key(key)
    };
    let mut actions = row().gap(6.0);
    if let Some(check) = missing.look.filter(|c| c.can_move) {
        let (id, project) = (thread.clone(), check.change_project);
        actions = actions.child(
            button(
                if project {
                    jsx!("Change project folder")
                } else {
                    jsx!("Choose folder")
                },
                ButtonVariant::Submit,
                "workspace-folder",
            )
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.open_folder_for(id.clone(), project, tx)
            }),
        );
        if check.can_leave_project {
            let id = thread.clone();
            actions = actions.child(
                button(
                    jsx!("Continue without project"),
                    ButtonVariant::Outline,
                    "workspace-scratch",
                )
                .on_press(move |state: &mut AppState| {
                    state.move_dialog(id.clone(), Mode::Scratch, None)
                }),
            );
        }
    }
    let id = thread.clone();
    actions = actions.child(
        Button::new(if missing.asking {
            t!("Checking…")
        } else {
            t!("Check again")
        })
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .disabled(missing.asking)
        .on_press(move |state: &mut AppState| {
            if let Some(missing) = state.client.missing_workspace(&id) {
                state.look_at_workspace(id.clone(), missing.turn_id);
            }
        })
        .build(kit)
        .key("workspace-check"),
    );
    Some(
        row()
            .key("workspace-missing")
            .role("alert")
            .w_full()
            .px(12.0)
            .py(10.0)
            .gap(10.0)
            .items_start()
            .radius(kit.radius.lg)
            .fill(kit.c.warning.fg.alpha(0.08))
            .border(1.0, kit.c.warning.fg.alpha(0.28))
            .child(row().h(20.0).center_y().child(
                crate::projects::lucide_icon("folder-x").map_or_else(
                    || glyph(&icons::ALERT, 16.0, kit.c.warning.fg),
                    |icon| glyph(icon, 16.0, kit.c.warning.fg),
                ),
            ))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(6.0)
                    .child(
                        text(jsx!("Workspace folder missing"))
                            .font(kit.ty.ui_medium)
                            .color(kit.c.text_base),
                    )
                    .child(
                        text(missing.path)
                            .font(kit.ty.mono)
                            .color(kit.c.text_muted)
                            .wrap(),
                    )
                    .child(actions),
            ),
    )
}

/// The projects a thread can move to: open ones that match the search, without the project it
/// already works in (it stays listed while the thread has a folder of its own).
fn destinations<'a>(state: &'a AppState, dialog: &MoveDialog) -> Vec<&'a Project> {
    let thread = state.summary_of(&dialog.thread).map(|s| &s.thread);
    let query = ochre_wire::search_fold::fold_search(dialog.search.text.trim());
    let mut found: Vec<&Project> = state
        .projects
        .iter()
        .filter(|p| {
            p.archived_at.is_none()
                && !state.is_scratch(&p.id)
                && thread.is_some_and(|t| t.project_id != p.id || t.worktree.is_some())
                && (query.is_empty()
                    || ochre_wire::search_fold::fold_search(&p.name).contains(&query)
                    || ochre_wire::search_fold::fold_search(&p.root).contains(&query))
        })
        .collect();
    state.sort_projects(&mut found);
    found
}

/// T3's "Move thread to project" and "Continue without project" dialogs.
pub(crate) fn dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(d) = &state.extra.workspace.dialog else {
        return;
    };
    let found = destinations(state, d);
    let from = state
        .summary_of(&d.thread)
        .map(|s| s.thread.project_id.clone());
    let show_scratch = d.search.text.trim().is_empty()
        && state.scratch.available
        && from.is_some_and(|p| !state.is_scratch(&p));
    let chosen = d.mode == Mode::Scratch
        || match &d.choice {
            Some(Choice::Project(id)) => found.iter().any(|p| p.id == *id),
            Some(Choice::Scratch) => show_scratch,
            None => false,
        };
    let mut body = col().w_full().px(16.0).gap(12.0);
    if d.mode == Mode::Project {
        body = body.child(
            TextInput::new(&d.search)
                .label(t!("Search projects"))
                .placeholder(t!("Search projects"))
                .width(None)
                .on_edit(|state: &mut AppState| {
                    &mut state
                        .extra
                        .workspace
                        .dialog
                        .get_or_insert_with(|| unreachable!("the field shows with its dialog"))
                        .search
                })
                .on_key(|state: &mut AppState, event, _| match event.key {
                    rune::Key::Enter => {
                        state.submit_move();
                        true
                    }
                    _ => false,
                })
                .build(kit)
                .key("move-search"),
        );
        if let Some(source) = state.thread_cwd(&d.thread) {
            body = body.child(
                col()
                    .gap(2.0)
                    .child(
                        text(jsx!("Current folder"))
                            .font(kit.ty.ui_medium)
                            .color(kit.c.text_base),
                    )
                    .child(
                        text(source)
                            .font(kit.ty.mono)
                            .color(kit.c.text_muted)
                            .wrap(),
                    ),
            );
        }
        let option = |choice: Choice, name: String, icon: El, root: Option<String>, key: String| {
            let on = d.choice.as_ref() == Some(&choice);
            let mut words = col().shrink().min_w(0.0).gap(2.0).child(
                row().gap(6.0).center_y().child(icon).child(
                    text(name.clone())
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base),
                ),
            );
            if let Some(root) = root {
                words = words.child(
                    text(root)
                        .font(kit.ty.mono)
                        .color(kit.c.text_muted)
                        .truncate(),
                );
            }
            row()
                .key(key)
                .role("radio")
                .label(name)
                .checked(on)
                .focusable(true)
                .w_full()
                .padding(12.0)
                .gap(12.0)
                .center_y()
                .radius(kit.radius.lg)
                .border(1.0, kit.c.border_base)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| {
                    if let Some(d) = state.extra.workspace.dialog.as_mut().filter(|d| !d.pending) {
                        d.choice = Some(choice.clone());
                    }
                })
                .child(
                    RadioItem::new("", on)
                        .build(kit)
                        .focusable(false)
                        .inert()
                        .a11y_hidden(),
                )
                .child(words)
        };
        let mut list = col()
            .key("move-list")
            .role("radiogroup")
            .label(t!("Destination project"))
            .w_full()
            .max_h(280.0)
            .gap(8.0)
            .scroll(ScrollSpec::default());
        for p in &found {
            list = list.child(option(
                Choice::Project(p.id.clone()),
                p.name.clone(),
                crate::view::project_chip(state, kit, p, 16.0),
                Some(p.root.clone()),
                format!("move-to-{}", p.id),
            ));
        }
        if show_scratch {
            list = list.child(option(
                Choice::Scratch,
                jsx!("No project"),
                glyph(crate::scratch_ui::dashed_message(), 16.0, kit.c.icon_muted),
                None,
                "move-to-scratch".into(),
            ));
        }
        if found.is_empty() && !show_scratch {
            list = list.child(
                text(jsx!("No matching projects."))
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted),
            );
        }
        body = body.child(list);
    }
    body = body.children(d.error.as_ref().map(|error| {
        text(error.clone())
            .key("move-error")
            .role("alert")
            .font(kit.ty.ui)
            .color(kit.c.danger.fg)
            .wrap()
    }));
    let close = |state: &mut AppState| {
        if state
            .extra
            .workspace
            .dialog
            .as_ref()
            .is_some_and(|d| !d.pending)
        {
            state.extra.workspace.dialog = None;
        }
    };
    let footer = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .disabled(d.pending)
                .on_press(close)
                .build(kit),
        )
        .child(
            Button::new(if d.pending {
                jsx!("Saving…")
            } else if d.mode == Mode::Scratch {
                jsx!("Continue")
            } else {
                jsx!("Move thread")
            })
            .variant(ButtonVariant::Submit)
            .disabled(d.pending || !chosen)
            .on_press(|state: &mut AppState| state.submit_move())
            .build(kit)
            .key("move-submit"),
        );
    let (title, description) = match d.mode {
        Mode::Scratch => (
            jsx!("Continue without project"),
            jsx!("This thread will continue in an empty folder. Its conversation stays here."),
        ),
        Mode::Project => (
            jsx!("Move thread to project"),
            jsx!("The conversation stays with the thread. Files stay in their current folder."),
        ),
    };
    Dialog::new("move-thread", title)
        .description(description)
        .width(512.0)
        .fit()
        .open(true)
        .close_disabled(d.pending)
        .on_close(close)
        .child(body)
        .child(footer)
        .build(kit, overlays);
}
