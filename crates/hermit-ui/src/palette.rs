//! The command palette (T3's Ctrl+K CommandPalette): fuzzy search over threads, projects and
//! actions, driven from the app's own query field so typing never leaves the input.

use hermit_core::{ProjectId, ThreadId};
use rune::{El, Icon, Key, KeyEvent, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, PopupItem, PopupList, TextArea};

use crate::app::AppState;
use crate::icons;
use crate::view::non_empty_title;
use crate::{folders, fuzzy};

/// What a palette row does when picked.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PaletteTarget {
    Action(PaletteAction),
    Thread(ThreadId),
    Project(ProjectId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaletteAction {
    NewThread,
    AddProject,
    ToggleTerminal,
    ToggleDiff,
    ToggleSettings,
    ArchiveCurrent,
    UnarchiveCurrent,
    DeleteCurrent,
}

pub(crate) struct PaletteEntry {
    pub(crate) title: String,
    pub(crate) keywords: String,
    pub(crate) icon: &'static Icon,
    pub(crate) detail: String,
    pub(crate) target: PaletteTarget,
}

/// The palette's rows: actions first, then threads to jump to, then "new thread in project".
pub(crate) fn entries(state: &AppState) -> Vec<PaletteEntry> {
    let mut list = Vec::new();
    let archived_current = state
        .thread
        .as_ref()
        .is_some_and(|thread| thread.summary.thread.archived);
    let mut action = |title: &'static str, action: PaletteAction, icon: &'static Icon| {
        list.push(PaletteEntry {
            title: title.into(),
            keywords: "action command".into(),
            icon,
            detail: "Action".into(),
            target: PaletteTarget::Action(action),
        });
    };
    action("New thread", PaletteAction::NewThread, &icons::COMPOSE);
    action(
        "Add project",
        PaletteAction::AddProject,
        &icons::FOLDER_PLUS,
    );
    if state.selected.is_some() {
        action(
            "Toggle terminal",
            PaletteAction::ToggleTerminal,
            &icons::TERMINAL,
        );
        action(
            "Toggle diff panel",
            PaletteAction::ToggleDiff,
            &icons::PANEL,
        );
    }
    action("Settings", PaletteAction::ToggleSettings, &icons::SETTINGS);
    if let Some(thread) = &state.thread {
        let title = non_empty_title(&thread.summary);
        if archived_current {
            list.push(PaletteEntry {
                title: "Unarchive current thread".into(),
                keywords: title.clone(),
                icon: &icons::UNARCHIVE,
                detail: "Action".into(),
                target: PaletteTarget::Action(PaletteAction::UnarchiveCurrent),
            });
        } else {
            list.push(PaletteEntry {
                title: "Archive current thread".into(),
                keywords: title.clone(),
                icon: &icons::ARCHIVE,
                detail: "Action".into(),
                target: PaletteTarget::Action(PaletteAction::ArchiveCurrent),
            });
        }
        list.push(PaletteEntry {
            title: "Delete current thread".into(),
            keywords: title,
            icon: &icons::TRASH,
            detail: "Action".into(),
            target: PaletteTarget::Action(PaletteAction::DeleteCurrent),
        });
    }
    for summary in &state.threads {
        let Some(project) = state
            .projects
            .iter()
            .find(|project| project.id == summary.thread.project_id)
        else {
            continue;
        };
        list.push(PaletteEntry {
            title: non_empty_title(summary),
            keywords: format!("thread jump {}", project.name),
            icon: &icons::MESSAGE,
            detail: project.name.clone(),
            target: PaletteTarget::Thread(summary.thread.id.clone()),
        });
    }
    for project in &state.projects {
        list.push(PaletteEntry {
            title: format!("New thread in {}", project.name),
            keywords: format!("project {}", project.root),
            icon: &icons::FOLDER,
            detail: project.name.clone(),
            target: PaletteTarget::Project(project.id.clone()),
        });
    }
    list
}

/// The entries matching the current query, best first.
pub(crate) fn filtered(state: &AppState) -> Vec<PaletteEntry> {
    let query = state.palette_query.text.clone();
    fuzzy::ranked(&query, entries(state), |entry| {
        (entry.title.clone(), entry.keywords.clone())
    })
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
    if let Some(parent) = folders::parent_query(&dir) {
        rows.push(BrowseRow {
            title: "..".into(),
            query: parent,
            up: true,
        });
    }
    rows.extend(
        folders::matches(&browse.names, &filter)
            .into_iter()
            // rune-kit's list builds every row; typing narrows a huge folder instead.
            .take(200)
            .map(|name| BrowseRow {
                query: format!("{dir}{name}{sep}"),
                title: name,
                up: false,
            }),
    );
    rows
}

/// The palette overlay: scrim, a top-centered panel (input, results, key hints) and Rune's
/// modal focus. Pushes into `overlays`; nothing when closed.
pub(crate) fn overlay(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    if !state.palette_open {
        return;
    }
    if state.browse.is_some() {
        let panel = browse_panel(state, kit);
        push_layers(kit, overlays, panel);
        return;
    }
    let close = |state: &mut AppState, tx: &mut Tx| state.close_palette(tx);

    let input = TextArea::new(&state.palette_query)
        .label("Search threads, projects and actions")
        .placeholder("Search threads, projects, actions…")
        .plain()
        .width(None)
        .auto_grow(1, 1)
        .on_edit(|state: &mut AppState| &mut state.palette_query)
        .on_change(|state: &mut AppState, _| state.palette_reset_active())
        .on_key(
            |state: &mut AppState, event: &KeyEvent, tx: &mut Tx| match event.key {
                Key::Enter => {
                    state.palette_execute(tx);
                    true
                }
                Key::Escape => {
                    state.close_palette(tx);
                    true
                }
                Key::Up => {
                    state.palette_move(false);
                    true
                }
                Key::Down => {
                    state.palette_move(true);
                    true
                }
                _ => false,
            },
        )
        .build(kit)
        .key("palette-input");

    let results = filtered(state);
    let count = results.len();
    let items = results
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            PopupItem::new(index.to_string(), entry.title.clone())
                .description(entry.detail.clone())
                .leading(rune::icon(entry.icon, 14.0).color(kit.c.icon_muted))
        })
        .collect::<Vec<_>>();
    let list = PopupList::<AppState>::new("palette", "")
        .items(items)
        .active((count > 0).then_some(state.palette_active.min(count - 1)))
        .empty_message("No matching commands, projects, or threads.")
        .label("Palette results")
        .on_active(|state: &mut AppState, index| state.palette_active = index)
        .on_choose(|state: &mut AppState, id, tx| {
            if let Ok(index) = id.parse() {
                state.palette_active = index;
                state.palette_execute(tx);
            }
        })
        .build_list(kit);

    let hints = row()
        .w_full()
        .px(14.0)
        .py(8.0)
        .gap(14.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
        .child(hint(kit, "↑↓", "Navigate"))
        .child(hint(kit, "Enter", "Select"))
        .child(hint(kit, "Esc", "Close"));

    let panel = col()
        .key("palette-panel")
        .role("dialog")
        .label("Command palette")
        .w(560.0)
        .radius(kit.radius.xl)
        .fill(kit.c.layer_01)
        .border(1.0, kit.c.border_muted)
        .child(
            col()
                .w_full()
                .px(14.0)
                .py(10.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
                .child(input),
        )
        .child(col().w_full().px(6.0).py(6.0).max_h(320.0).child(list))
        .child(hints);
    let _ = close;
    push_layers(kit, overlays, panel);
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
            .pt(72.0)
            .items_center()
            .child(panel),
    );
}

/// T3's add-project view: a path input with an Add button, the folder list, and key hints
/// with "Open in Explorer" for the native picker.
fn browse_panel(state: &AppState, kit: &Kit) -> El {
    let Some(browse) = &state.browse else {
        return el();
    };
    let typed = folders::target(&state.palette_query.text);
    let exists = typed.as_ref().is_some_and(|p| p.is_dir());
    let input = TextArea::new(&state.palette_query)
        .label("Project folder path")
        .placeholder("Enter path (e.g. ~/projects/my-app)")
        .plain()
        .width(None)
        .auto_grow(1, 1)
        .on_edit(|state: &mut AppState| &mut state.palette_query)
        .on_change(|state: &mut AppState, _| state.refresh_browse())
        .on_key(|state: &mut AppState, event: &KeyEvent, tx: &mut Tx| {
            match event.key {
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
                    // Back to the regular palette, as T3 pops a sub-view.
                    state.browse = None;
                    true
                }
                Key::Up => {
                    state.browse_move(false);
                    true
                }
                Key::Down => {
                    state.browse_move(true);
                    true
                }
                _ => false,
            }
        })
        .build(kit)
        .key("palette-input");
    let add = Button::new(if exists || typed.is_none() {
        "Add"
    } else {
        "Create & Add"
    })
    .control_size(ControlSize::Small)
    .variant(ButtonVariant::Outline)
    .disabled(typed.is_none() || browse.adding)
    .on_press(|state: &mut AppState| state.browse_submit(false))
    .build(kit)
    .key("browse-add");

    let rows = browse_rows(state);
    let count = rows.len();
    let items = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let icon = if row.up {
                &icons::ARROW_UP
            } else {
                &icons::FOLDER
            };
            PopupItem::new(index.to_string(), row.title.clone())
                .leading(rune::icon(icon, 16.0).color(kit.c.icon_muted))
        })
        .collect::<Vec<_>>();
    let empty = if browse.list_error.is_some() {
        "This folder can't be read."
    } else if folders::split(&state.palette_query.text).1.is_empty() {
        "No folders here."
    } else {
        "Press Enter to create this folder and add it as a project."
    };
    let list = PopupList::<AppState>::new("browse", "")
        .items(items)
        .active(browse.active.filter(|i| *i < count))
        .empty_message(empty)
        .label("Directories")
        .on_active(|state: &mut AppState, index| {
            if let Some(browse) = state.browse.as_mut() {
                browse.active = Some(index);
            }
        })
        .on_choose(|state: &mut AppState, id, _| {
            if let (Ok(index), Some(browse)) = (id.parse(), state.browse.as_mut()) {
                browse.active = Some(index);
                state.browse_submit(false);
            }
        })
        .build_list(kit);

    let dir = folders::split(&state.palette_query.text).0;
    let explorer = Button::new(if cfg!(target_os = "macos") {
        "Open in Finder"
    } else {
        "Open in Explorer"
    })
    .control_size(ControlSize::Small)
    .variant(ButtonVariant::Ghost)
    .on_press_tx(move |_: &mut AppState, tx: &mut Tx| {
        let options = rune::FileDialogOptions {
            title: "Add project".into(),
            directory: folders::expand(&dir),
            ..Default::default()
        };
        tx.open_folder(options, |state: &mut AppState, picked, _| {
            if let Ok(Some(path)) = picked {
                state.add_project_at(path);
            }
        });
    })
    .build(kit)
    .key("browse-explorer");

    let mut status = col().w_full();
    for message in [browse.error.as_deref(), browse.list_error.as_deref()]
        .into_iter()
        .flatten()
    {
        status = status.child(
            text(message)
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap()
                .px(16.0)
                .py(6.0),
        );
    }

    col()
        .key("palette-panel")
        .role("dialog")
        .label("Add project")
        .w(576.0)
        .radius(kit.radius.xl)
        .fill(kit.c.layer_01)
        .border(1.0, kit.c.border_muted)
        .child(
            row()
                .w_full()
                .px(14.0)
                .py(8.0)
                .gap(10.0)
                .center_y()
                .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
                .child(rune::icon(&icons::FOLDER_PLUS, 16.0).color(kit.c.icon_muted))
                .child(col().grow(1.0).shrink().min_w(0.0).child(input))
                .child(add),
        )
        .child(status)
        .child(col().w_full().px(8.0).py(8.0).max_h(360.0).child(list))
        .child(
            row()
                .w_full()
                .px(16.0)
                .py(6.0)
                .gap(14.0)
                .center_y()
                .fill(kit.c.text_base.alpha(0.025))
                .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.text_base.alpha(0.07))
                .child(hint(kit, "Tab", "Complete"))
                .child(hint(kit, "Enter", "Open or add"))
                .child(hint(kit, "Ctrl+Enter", "Add highlighted"))
                .child(el().grow(1.0))
                .child(explorer),
        )
}

fn hint(kit: &Kit, keys: &str, label: &str) -> El {
    row()
        .gap(5.0)
        .center_y()
        .child(
            text(keys)
                .font(kit.ty.small)
                .color(kit.c.text_faint)
                .padding(3.0)
                .radius(kit.radius.xs)
                .fill(kit.c.layer_02),
        )
        .child(text(label).font(kit.ty.small).color(kit.c.text_faint))
}

#[cfg(test)]
mod tests {
    use super::{PaletteAction, PaletteTarget, entries, filtered};
    use crate::app::AppState;
    use hermit_core::{PermissionMode, Project, ProjectId, ProviderKind, ThreadActivity, ThreadId};
    use hermit_engine::{Config, Hermit, ThreadSummary};

    fn summary(id: &str, title: &str, project: &ProjectId) -> ThreadSummary {
        ThreadSummary {
            thread: hermit_core::Thread {
                id: ThreadId::from(id),
                project_id: project.clone(),
                title: title.into(),
                provider: ProviderKind::ClaudeCode,
                model: None,
                model_options: Default::default(),
                permission_mode: PermissionMode::Supervised,
                provider_session_id: None,
                provider_resume_at: None,
                provider_fork: false,
                forked_from: None,
                worktree: None,
                archived: false,
                created_at: 0,
                updated_at: 0,
            },
            activity: ThreadActivity::Idle,
            pending_requests: 0,
            pending_questions: 0,
        }
    }

    fn state_with_threads() -> AppState {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("runtime");
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let home =
            std::env::temp_dir().join(format!("hermit-palette-test-{}-{n}", std::process::id()));
        let hermit = rt
            .block_on(Hermit::open(Config {
                home,
                claude_binary: None,
                opencode_binary: None,
            }))
            .expect("hermit");
        // The engine's tasks live on this runtime; it must outlive the state.
        let rt: &'static tokio::runtime::Runtime = Box::leak(Box::new(rt));
        let mut state = AppState::new(hermit, rt.handle().clone());
        state.projects = vec![Project {
            id: ProjectId::from("p1"),
            name: "t3coderust".into(),
            root: "C:\\t3coderust".into(),
            created_at: 0,
        }];
        state.threads = vec![
            summary("t1", "Fix the diff panel", &ProjectId::from("p1")),
            summary("t2", "New thread settings", &ProjectId::from("p1")),
        ];
        state.selected = None;
        state.thread = None;
        state
    }

    #[test]
    fn actions_come_first_and_adapt_to_the_open_thread() {
        let state = state_with_threads();
        let list = entries(&state);
        assert_eq!(
            list[0].target,
            PaletteTarget::Action(PaletteAction::NewThread)
        );
        // No thread open: no archive/delete rows.
        assert!(!list.iter().any(|entry| matches!(
            entry.target,
            PaletteTarget::Action(PaletteAction::DeleteCurrent)
        )));
    }

    #[test]
    fn fuzzy_query_jumps_to_the_matching_thread() {
        let mut state = state_with_threads();
        state.palette_query.replace_text("dif");
        let list = filtered(&state);
        assert!(!list.is_empty());
        assert_eq!(list[0].target, PaletteTarget::Thread(ThreadId::from("t1")));
        assert!(
            list.iter()
                .all(|entry| entry.target != PaletteTarget::Thread(ThreadId::from("t2")))
        );
    }

    #[test]
    fn projects_offer_new_threads() {
        let state = state_with_threads();
        let list = entries(&state);
        let project_row = list
            .iter()
            .find(|entry| matches!(entry.target, PaletteTarget::Project(_)))
            .expect("project row");
        assert_eq!(project_row.title, "New thread in t3coderust");
    }
}
