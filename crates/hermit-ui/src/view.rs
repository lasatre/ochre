use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use hermit_core::{
    Item, ItemId, ItemKind, Millis, PermissionMode, Project, ProjectId, Request, RequestDecision,
    RequestKind, ThreadActivity, ThreadId, TurnId,
};
use hermit_engine::{ThreadSummary, ThreadView};
use rune::{Color, Cx, El, GrowthSpec, Icon, Key, ScrollSpec, TextStyle, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, Kit, Markdown, ScrollBar as _, SegmentedControl,
    Spinner, TextArea, TextInput,
};

use crate::app::AppState;
use crate::{diff_view, icons, terminal_view, theme};

const CHAT_WIDTH: f32 = 900.0;
const RECENT_THREAD_LIMIT: usize = 12;

pub(crate) fn view(state: &AppState, cx: &mut Cx<AppState>) -> El {
    let kit = theme::t3(cx.system_dark());
    let mut root = row()
        .w_full()
        .h_full()
        .fill(kit.c.bg_base)
        .on_paste(|state: &mut AppState, source, tx| {
            if state.terminal_open
                && tx
                    .focused()
                    .is_some_and(|key| key.ends_with("terminal-input"))
            {
                state.paste_terminal(source);
            }
        })
        .children((!state.sidebar_hidden).then(|| sidebar(state, &kit)));
    let mut overlays = Vec::new();
    root = if state.settings_open {
        root.child(crate::settings_view::settings_page(
            state,
            &kit,
            &mut overlays,
        ))
    } else {
        root.child(main_area(state, &kit))
    };
    if state.diff_panel.is_some() && !state.settings_open {
        root = root.child(diff_view::diff_panel(state, &kit));
    }
    rollback_dialog(state, &kit, &mut overlays);
    delete_dialog(state, &kit, &mut overlays);
    crate::palette::overlay(state, &kit, &mut overlays);
    rune_kit::root(root, overlays)
}

fn glyph(icon: &'static Icon, size: f32, color: Color) -> El {
    rune::icon(icon, size).color(color)
}

fn icon_action(
    icon: &'static Icon,
    label: &'static str,
    kit: &Kit,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    icon_action_tx(icon, label, kit, move |state, _| on_press(state))
}

fn icon_action_tx(
    icon: &'static Icon,
    label: &'static str,
    kit: &Kit,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    el().role("button")
        .label(label)
        .help(label)
        .size(28.0, 28.0)
        .center()
        .radius(kit.radius.md)
        .focusable(true)
        .hover(kit.c.hover)
        .on_press_tx(on_press)
        .child(glyph(icon, 15.0, kit.c.icon_muted))
}

fn quiet_icon(icon: &'static Icon, label: &'static str, kit: &Kit) -> El {
    el().role("img")
        .label(label)
        .size(26.0, 28.0)
        .center()
        .child(glyph(icon, 14.0, kit.c.icon_faint))
}

fn nav_button(
    icon: &'static Icon,
    label: &'static str,
    disabled: bool,
    kit: &Kit,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    if disabled {
        return quiet_icon(icon, label, kit);
    }
    icon_action_tx(icon, label, kit, on_press)
}

fn rollback_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    if state.rollback_confirm.is_none() {
        return;
    }
    let in_flight = state.rollback_in_flight.is_some();
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Outline)
                .disabled(in_flight)
                .on_press(|state: &mut AppState| state.cancel_rollback())
                .build(kit),
        )
        .child(
            Button::new(if in_flight {
                "Restoring files…"
            } else {
                "Undo and restore files"
            })
            .variant(if in_flight {
                ButtonVariant::Loading
            } else {
                ButtonVariant::Danger
            })
            .disabled(in_flight)
            .on_press(|state: &mut AppState| state.rollback())
            .build(kit),
        );
    Dialog::new("rollback", "Edit from here?")
        .description(
            "Rewind chat and workspace files to before this message. This removes this turn and every later turn, and also undoes your own edits.",
        )
        .width(440.0)
        .fit()
        .open(true)
        .close_disabled(in_flight)
        .on_close(|state: &mut AppState| state.cancel_rollback())
        .child(col().w_full().children(state.rollback_error.as_ref().map(|error| {
            row()
                .w_full()
                .mx(16.0)
                .padding(10.0)
                .radius(kit.radius.md)
                .fill(kit.c.danger.bg)
                .child(text(error.clone()).font(kit.ty.small).color(kit.c.danger.fg).wrap())
        })))
        .child(actions)
        .build(kit, overlays);
}

fn sidebar(state: &AppState, kit: &Kit) -> El {
    let now = now_millis();
    let query = state.search.text.trim().to_lowercase();
    let mut visible = Vec::new();
    for summary in &state.threads {
        let Some(project) = state
            .projects
            .iter()
            .find(|project| project.id == summary.thread.project_id)
        else {
            continue;
        };
        if !query.is_empty()
            && !summary.thread.title.to_lowercase().contains(&query)
            && !project.name.to_lowercase().contains(&query)
        {
            continue;
        }
        visible.push((summary.clone(), project.clone()));
    }

    let mut rows = Vec::new();
    if query.is_empty() {
        rows.extend(
            visible
                .iter()
                .filter(|(summary, _)| summary.activity == ThreadActivity::Idle)
                .take(RECENT_THREAD_LIMIT)
                .cloned()
                .map(|(summary, project)| SidebarRow::thread(summary, project)),
        );
        let working: Vec<_> = visible
            .iter()
            .filter(|(summary, _)| summary.activity != ThreadActivity::Idle)
            .cloned()
            .collect();
        if !working.is_empty() {
            rows.push(SidebarRow::Section {
                kind: SectionKind::Working,
                count: working.len(),
            });
            if state.expanded.contains("sidebar-working") {
                rows.extend(
                    working
                        .into_iter()
                        .map(|(summary, project)| SidebarRow::thread(summary, project)),
                );
            }
        }
        let settled: Vec<_> = visible
            .iter()
            .filter(|(summary, _)| summary.activity == ThreadActivity::Idle)
            .skip(RECENT_THREAD_LIMIT)
            .cloned()
            .collect();
        if !settled.is_empty() {
            rows.push(SidebarRow::Section {
                kind: SectionKind::Settled,
                count: settled.len(),
            });
            if state.expanded.contains("sidebar-settled") {
                rows.extend(
                    settled
                        .into_iter()
                        .map(|(summary, project)| SidebarRow::thread(summary, project)),
                );
            }
        }
    } else {
        rows.extend(
            visible
                .into_iter()
                .map(|(summary, project)| SidebarRow::thread(summary, project)),
        );
    }
    let archived: Vec<_> = state
        .archived
        .iter()
        .filter_map(|summary| {
            let project = state
                .projects
                .iter()
                .find(|p| p.id == summary.thread.project_id)?;
            let hit = query.is_empty()
                || summary.thread.title.to_lowercase().contains(&query)
                || project.name.to_lowercase().contains(&query);
            hit.then(|| (summary.clone(), project.clone()))
        })
        .collect();
    if !archived.is_empty() {
        rows.push(SidebarRow::Section {
            kind: SectionKind::Archived,
            count: archived.len(),
        });
        if state.expanded.contains("sidebar-archived") {
            rows.extend(
                archived
                    .into_iter()
                    .map(|(summary, project)| SidebarRow::thread(summary, project)),
            );
        }
    }

    let rows_empty = rows.is_empty();
    let rows = Rc::new(rows);
    let key_rows = rows.clone();
    let selected = state.selected.clone();
    let expanded = state.expanded.clone();
    let list_kit = kit.clone();
    let list = col().w_full().growth(GrowthSpec::default()).virtual_rows(
        rows.len(),
        68.0,
        move |_: &AppState, index| key_rows[index].key().into(),
        move |state: &AppState, index| {
            rows[index].render(state, selected.as_ref(), &expanded, now, &list_kit)
        },
    );
    let viewport = col()
        .key("sidebar-scroll")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(list)
        .scroll_bar(kit);

    let mut content = col()
        .w(224.0)
        .h_full()
        .min_h(0.0)
        .fill(kit.c.layer_01)
        .border_sides([0.0, 1.0, 0.0, 0.0], kit.c.border_muted)
        .child(
            row()
                .w_full()
                .h(44.0)
                .px(10.0)
                .gap(3.0)
                .center_y()
                .child(icon_action(&icons::SIDEBAR, "Hide sidebar (Ctrl+B)", kit, |state| {
                    state.sidebar_hidden = true
                }))
                .child(text("Hermit").font(kit.ty.ui_medium).color(kit.c.text_base))
                .child(el().grow(1.0))
                .child(nav_button(&icons::ARROW_LEFT, "Back", state.back.is_empty(), kit, |s, tx| s.go_back(tx)))
                .child(nav_button(&icons::ARROW_RIGHT, "Forward", state.forward.is_empty(), kit, |s, tx| s.go_forward(tx))),
        )
        .child(
            row()
                .w_full()
                .h(38.0)
                .px(8.0)
                .gap(2.0)
                .center_y()
                .child(glyph(&icons::SEARCH, 15.0, kit.c.icon_muted))
                .child(
                    col().grow(1.0).shrink().min_w(0.0).child(
                        TextArea::new(&state.search)
                            .label("Search threads")
                            .placeholder("Search")
                            .plain()
                            .width(None)
                            .auto_grow(1, 1)
                            .on_edit(|state: &mut AppState| &mut state.search)
                            .on_key(|_: &mut AppState, event, _| matches!(event.key, Key::Enter))
                            .build(kit),
                    ),
                )
                .child(quiet_icon(&icons::FILTER, "Filter threads", kit))
                .child(icon_action(
                    &icons::FOLDER_PLUS,
                    "Add project",
                    kit,
                    |state| {
                        state.add_project_open = !state.add_project_open;
                        state.error = None;
                    },
                ).key("add-project"))
                .child(icon_action(&icons::COMPOSE, "New thread", kit, |state| {
                    if let Some(project_id) = new_thread_project(state) {
                        state.new_thread(project_id);
                    } else {
                        state.add_project_open = true;
                    }
                })),
        );

    if state.add_project_open {
        content = content.child(
            col()
                .w_full()
                .padding(10.0)
                .gap(8.0)
                .fill(kit.c.layer_02)
                .child(
                    text("Project folder")
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_muted),
                )
                .child(
                    TextInput::new(&state.project_path)
                        .label("Project folder path")
                        .placeholder(r"C:\src\my-project")
                        .width(None)
                        .on_edit(|state: &mut AppState| &mut state.project_path)
                        .on_submit(|state: &mut AppState, _| state.create_project())
                        .build(kit)
                        .key("project-path"),
                )
                .child(
                    Button::new("Add project")
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Submit)
                        .disabled(state.project_path.text.trim().is_empty())
                        .on_press(|state: &mut AppState| state.create_project())
                        .build(kit),
                )
                .children(
                    state
                        .error
                        .as_deref()
                        .map(|error| text(error).font(kit.ty.small).color(kit.c.danger.fg).wrap()),
                ),
        );
    }
    if state.projects.is_empty() {
        content = content.child(
            col()
                .w_full()
                .padding(16.0)
                .gap(5.0)
                .child(
                    text("No projects yet")
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base),
                )
                .child(
                    text("Add a folder to start a Claude Code thread.")
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .wrap(),
                ),
        );
    } else if rows_empty {
        content = content.child(
            text("No matching threads")
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .padding(14.0),
        );
    }
    content.child(viewport).child(
        row()
            .w_full()
            .h(40.0)
            .px(10.0)
            .gap(6.0)
            .center_y()
            .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
            .child(icon_action(&icons::SETTINGS, "Settings", kit, |state| {
                state.toggle_settings()
            }))
            .child(el().grow(1.0))
            .child(text("Ctrl+K").font(kit.ty.small).color(kit.c.text_faint)),
    )
}

fn new_thread_project(state: &AppState) -> Option<ProjectId> {
    state
        .draft_project
        .clone()
        .or_else(|| {
            state
                .thread
                .as_ref()
                .map(|thread| thread.summary.thread.project_id.clone())
        })
        .or_else(|| {
            state.selected.as_ref().and_then(|selected| {
                state
                    .threads
                    .iter()
                    .find(|summary| &summary.thread.id == selected)
                    .map(|summary| summary.thread.project_id.clone())
            })
        })
        .or_else(|| state.projects.first().map(|project| project.id.clone()))
}

#[derive(Clone, Copy)]
enum SectionKind {
    Working,
    Settled,
    Archived,
}

struct SidebarThread {
    summary: ThreadSummary,
    project: Project,
}

enum SidebarRow {
    Section { kind: SectionKind, count: usize },
    Thread(Box<SidebarThread>),
}

impl SidebarRow {
    fn thread(summary: ThreadSummary, project: Project) -> Self {
        Self::Thread(Box::new(SidebarThread { summary, project }))
    }

    fn key(&self) -> String {
        match self {
            Self::Section { kind, .. } => match kind {
                SectionKind::Working => "sidebar-working".into(),
                SectionKind::Settled => "sidebar-settled".into(),
                SectionKind::Archived => "sidebar-archived".into(),
            },
            Self::Thread(thread) => format!("thread-{}", thread.summary.thread.id),
        }
    }

    fn render(
        &self,
        state: &AppState,
        selected: Option<&ThreadId>,
        expanded: &BTreeSet<String>,
        now: Millis,
        kit: &Kit,
    ) -> El {
        match self {
            Self::Section { kind, count } => {
                let key = self.key();
                let is_expanded = expanded.contains(&key);
                let label = match kind {
                    SectionKind::Working => "Working",
                    SectionKind::Settled => "Settled",
                    SectionKind::Archived => "Archived",
                };
                row()
                    .key(format!("section-{key}"))
                    .w_full()
                    .h(34.0)
                    .px(14.0)
                    .gap(8.0)
                    .center_y()
                    .focusable(true)
                    .expanded(is_expanded)
                    .on_press(move |state: &mut AppState| state.toggle_expanded(key.clone()))
                    .child(text(label).font(kit.ty.small).color(kit.c.text_muted))
                    .child(
                        text(count.to_string())
                            .font(kit.ty.small)
                            .color(kit.c.text_faint),
                    )
                    .child(el().grow(1.0))
                    .child(glyph(
                        if is_expanded {
                            &icons::CHEVRON_DOWN
                        } else {
                            &icons::CHEVRON_RIGHT
                        },
                        12.0,
                        kit.c.icon_faint,
                    ))
            }
            Self::Thread(thread) => {
                render_thread_row(state, &thread.summary, &thread.project, selected, now, kit)
            }
        }
    }
}

fn render_thread_row(
    state: &AppState,
    summary: &ThreadSummary,
    project: &Project,
    selected: Option<&ThreadId>,
    now: Millis,
    kit: &Kit,
) -> El {
    let thread_id = summary.thread.id.clone();
    let is_selected = selected == Some(&thread_id);
    let title = non_empty_title(summary);
    let status = match summary.activity {
        ThreadActivity::Running => format!(
            "Working {}",
            compact_elapsed(now.saturating_sub(summary.thread.updated_at))
        ),
        ThreadActivity::WaitingOnRequest if summary.pending_questions > 0 => "Input".into(),
        ThreadActivity::WaitingOnRequest => "Approval".into(),
        ThreadActivity::Idle => relative_time(now.saturating_sub(summary.thread.updated_at)),
    };
    let status_color = match summary.activity {
        ThreadActivity::Running => kit.c.info.fg,
        ThreadActivity::WaitingOnRequest if summary.pending_questions > 0 => input_color(),
        ThreadActivity::WaitingOnRequest => kit.c.warning.fg,
        ThreadActivity::Idle => kit.c.text_faint,
    };
    col()
        .key(format!("thread-{}", summary.thread.id))
        .w_full()
        .mx(6.0)
        .px(8.0)
        .py(6.0)
        .gap(1.0)
        .radius(kit.radius.md)
        .fill(if is_selected {
            kit.c.layer_03
        } else {
            Color::TRANSPARENT
        })
        .hover(kit.c.hover)
        .focusable(true)
        .on_press_tx({
            let thread_id = thread_id.clone();
            move |state: &mut AppState, tx| state.select_thread(thread_id.clone(), tx)
        })
        .on_secondary_press({
            let thread_id = thread_id.clone();
            let menu = thread_popup_menu(state, summary);
            move |_: &mut AppState, press: rune::PointerPress, tx: &mut Tx| {
                let thread_id = thread_id.clone();
                tx.popup_menu(
                    menu.clone(),
                    press,
                    move |state: &mut AppState, picked, tx| {
                        state.thread_menu_pick(thread_id.clone(), picked, tx)
                    },
                );
            }
        })
        .child(
            row()
                .w_full()
                .h(17.0)
                .gap(6.0)
                .center_y()
                .child(project_chip(project, 14.0))
                .child(
                    text(project.name.clone())
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(text(status).font(kit.ty.small).color(status_color)),
        )
        .child(
            row()
                .w_full()
                .h(21.0)
                .gap(6.0)
                .center_y()
                .child(if state.rename.as_ref() == Some(&thread_id) {
                    TextInput::new(&state.rename_edit)
                        .label("Thread title")
                        .width(None)
                        .on_edit(|state: &mut AppState| &mut state.rename_edit)
                        .on_key(|state: &mut AppState, event, _| match event.key {
                            Key::Enter => {
                                state.commit_rename();
                                true
                            }
                            Key::Escape => {
                                state.cancel_rename();
                                true
                            }
                            _ => false,
                        })
                        .build(kit)
                        .key("rename-input")
                        .grow(1.0)
                } else {
                    text(title)
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate()
                })
                .child(match summary.activity {
                    ThreadActivity::Running => {
                        Spinner::new().size(12.0).color(kit.c.info.icon).build(kit)
                    }
                    ThreadActivity::WaitingOnRequest if summary.pending_questions > 0 => {
                        glyph(&icons::MESSAGE, 12.0, input_color())
                    }
                    ThreadActivity::WaitingOnRequest => {
                        glyph(&icons::ALERT, 12.0, kit.c.warning.icon)
                    }
                    ThreadActivity::Idle => glyph(&icons::MESSAGE, 11.0, kit.c.icon_faint),
                }),
        )
}

fn project_chip(project: &Project, size: f32) -> El {
    let tint = project_tint(&project.id);
    col()
        .size(size, size)
        .center()
        .radius(4.0)
        .fill(tint.alpha(0.18))
        .child(
            text(project_initials(&project.name))
                .font(TextStyle::new(size * 0.55, 650.0).lh(size * 0.7))
                .color(tint),
        )
}

fn project_tint(project_id: &ProjectId) -> Color {
    const COLORS: [&str; 6] = [
        "#60a5fa", "#34d399", "#fbbf24", "#c084fc", "#f472b6", "#2dd4bf",
    ];
    let hash = project_id.as_str().bytes().fold(0usize, |hash, byte| {
        hash.wrapping_mul(33).wrapping_add(byte as usize)
    });
    rune::color::hex(COLORS[hash % COLORS.len()]).unwrap_or(Color::WHITE)
}

fn project_initials(name: &str) -> String {
    let mut words = name
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty());
    let first = words.next().unwrap_or("?");
    let second = words.next();
    let initials: String = if second.is_some() {
        first
            .chars()
            .take(1)
            .chain(second.and_then(|word| word.chars().next()))
            .collect()
    } else {
        first.chars().take(2).collect()
    };
    if initials.is_empty() {
        "??".into()
    } else {
        initials.to_uppercase()
    }
}

fn main_area(state: &AppState, kit: &Kit) -> El {
    let project = state.thread.as_ref().and_then(|thread| {
        state
            .projects
            .iter()
            .find(|project| project.id == thread.summary.thread.project_id)
    });
    let draft_project = state
        .draft_project
        .as_ref()
        .and_then(|id| state.projects.iter().find(|project| &project.id == id));
    let title = if state.draft_project.is_some() {
        "New thread".to_owned()
    } else {
        state
            .thread
            .as_ref()
            .map(|thread| non_empty_title(&thread.summary))
            .unwrap_or_else(|| "Hermit".into())
    };
    let header_project = project.or(draft_project);
    let mut header = row()
        .w_full()
        .h(44.0)
        .px(20.0)
        .gap(8.0)
        .center_y()
        .fill(kit.c.bg_base);
    if state.sidebar_hidden {
        header = header.child(icon_action(&icons::SIDEBAR, "Show sidebar (Ctrl+B)", kit, |state| {
            state.sidebar_hidden = false
        }));
    }
    if let Some(project) = header_project {
        header = header
            .child(project_chip(project, 14.0))
            .child(
                text(project.name.clone())
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .truncate(),
            )
            .child(text("/").font(kit.ty.small).color(kit.c.icon_faint));
    }
    header = header
        .child(
            text(title)
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .children(state.thread.as_ref().map(|thread| {
            let thread_id = thread.summary.thread.id.clone();
            let menu = thread_popup_menu(state, &thread.summary);
            icon_action_tx(&icons::ELLIPSIS, "Thread actions", kit, move |_, tx| {
                let thread_id = thread_id.clone();
                tx.popup_menu(
                    menu.clone(),
                    "thread-actions",
                    move |state: &mut AppState, picked, tx| {
                        state.thread_menu_pick(thread_id.clone(), picked, tx)
                    },
                );
            })
            .key("thread-actions")
        }))
        .child(icon_action_tx(
            &icons::PANEL,
            "Toggle thread diff",
            kit,
            |state, tx| state.toggle_diff_panel(tx),
        ))
        .child(icon_action_tx(
            &icons::TERMINAL,
            "Toggle terminal (Ctrl+`)",
            kit,
            |state, tx| state.toggle_terminal(tx),
        ));

    let body = if state.thread.is_some() {
        timeline(state, kit)
    } else if state.draft_project.is_some() {
        col()
            .w_full()
            .grow(1.0)
            .center()
            .padding(28.0)
            .gap(8.0)
            .child(
                text(match draft_project {
                    Some(p) => format!("What should we build in {}?", p.name),
                    None => "What should we build?".to_owned(),
                })
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
            )
    } else {
        col()
            .w_full()
            .grow(1.0)
            .center()
            .padding(28.0)
            .gap(8.0)
            .child(
                text("Your coding agents, in one place")
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base),
            )
            .child(
                text("Select a thread, or compose a new one from the sidebar.")
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted),
            )
    };

    let mut main = col()
        .w_full()
        .h_full()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .fill(kit.c.bg_base)
        .child(header)
        .child(body);
    if state.terminal_open && state.selected.is_some() {
        main = main.child(terminal_view::terminal_drawer(state, kit));
    }
    if state.selected.is_some() || state.draft_project.is_some() {
        main = main.child(composer(state, kit));
    }
    main
}

struct WorkGroup {
    turn_id: TurnId,
    items: Vec<Item>,
    started_at: Millis,
    ended_at: Option<Millis>,
    running: bool,
}

enum TimelineRow {
    Item(Item),
    Streaming {
        item_id: ItemId,
        text: String,
    },
    Work(WorkGroup),
    Diff(TurnId),
    /// Why a turn failed or that it was stopped, under the turn.
    Outcome {
        turn_id: TurnId,
        failed: Option<String>,
    },
}

impl TimelineRow {
    fn key(&self) -> String {
        match self {
            Self::Item(item) => item.id.to_string(),
            Self::Streaming { item_id, .. } => format!("stream-{item_id}"),
            Self::Work(group) => format!("work-{}", group.turn_id),
            Self::Diff(turn_id) => format!("diff-{turn_id}"),
            Self::Outcome { turn_id, .. } => format!("outcome-{turn_id}"),
        }
    }

    fn render(&self, state: &AppState, now: Millis, kit: &Kit) -> El {
        match self {
            Self::Item(item) => render_item(item, state, kit),
            Self::Streaming {
                item_id,
                text: source,
            } => assistant_markdown(item_id, source, true, kit),
            Self::Work(group) => render_work_group(group, &state.expanded, now, kit),
            Self::Diff(turn_id) => state.turn_diff(turn_id).map_or_else(el, |cache| {
                diff_view::changed_files_card(turn_id, cache, &state.expanded, kit)
            }),
            Self::Outcome {
                failed: Some(message),
                ..
            } => row()
                .w_full()
                .px(12.0)
                .py(8.0)
                .gap(8.0)
                .radius(kit.radius.md)
                .fill(kit.c.danger.bg)
                .child(glyph(&icons::ALERT, 14.0, kit.c.danger.icon))
                .child(
                    text(message.clone())
                        .font(kit.ty.small)
                        .color(kit.c.danger.fg)
                        .wrap()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                ),
            Self::Outcome { failed: None, .. } => text("Stopped")
                .font(kit.ty.small)
                .color(kit.c.text_faint)
                .px(4.0),
        }
    }
}

enum TimelineEntry {
    Item(Item),
    Streaming { item_id: ItemId, text: String },
}

fn timeline(state: &AppState, kit: &Kit) -> El {
    let Some(thread) = &state.thread else {
        return el().grow(1.0);
    };
    let now = now_millis();
    let rows = timeline_rows(thread, state);
    if rows.is_empty() {
        return col().w_full().grow(1.0).center().padding(24.0).child(
            text(if state.is_running() {
                "Waiting for Claude Code…"
            } else {
                "No messages yet. Start the conversation below."
            })
            .font(kit.ty.ui)
            .color(kit.c.text_muted),
        );
    }
    let rows = Rc::new(rows);
    let key_rows = rows.clone();
    let list_kit = kit.clone();
    let list = col()
        .w_full()
        .max_w(CHAT_WIDTH)
        .px(24.0)
        .py(16.0)
        .gap(10.0)
        .growth(GrowthSpec::default())
        .virtual_rows(
            rows.len(),
            112.0,
            move |_: &AppState, index| key_rows[index].key().into(),
            move |state: &AppState, index| rows[index].render(state, now, &list_kit),
        );
    col()
        .key("timeline")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::stick_bottom())
        .scroll_edge_fade(12.0)
        .items_center()
        .child(list)
        .scroll_bar(kit)
}

fn timeline_rows(thread: &ThreadView, state: &AppState) -> Vec<TimelineRow> {
    let mut entries = BTreeMap::new();
    for item in &thread.items {
        entries.insert(item.id.clone(), TimelineEntry::Item(item.clone()));
    }
    for (item_id, stream) in &state.streaming {
        if stream.thread_id == thread.summary.thread.id {
            entries
                .entry(item_id.clone())
                .or_insert_with(|| TimelineEntry::Streaming {
                    item_id: item_id.clone(),
                    text: stream.text.clone(),
                });
        }
    }

    let mut rows = Vec::new();
    let mut groups: BTreeMap<TurnId, usize> = BTreeMap::new();
    for entry in entries.into_values() {
        let item = match entry {
            TimelineEntry::Item(item) => item,
            TimelineEntry::Streaming { item_id, text } => {
                rows.push(TimelineRow::Streaming { item_id, text });
                continue;
            }
        };
        if matches!(
            item.kind,
            ItemKind::Reasoning { .. } | ItemKind::ToolCall { .. }
        ) && !is_subagent(&item)
        {
            if let Some(index) = groups.get(&item.turn_id).copied() {
                let Some(TimelineRow::Work(group)) = rows.get_mut(index) else {
                    continue;
                };
                group.items.push(item);
                continue;
            }
            let turn = thread.turns.iter().find(|turn| turn.id == item.turn_id);
            let started_at = turn
                .and_then(|turn| turn.started_at)
                .unwrap_or(item.created_at);
            let ended_at = turn.and_then(|turn| turn.ended_at);
            let running = turn.is_some_and(|turn| turn.status.is_open());
            let group = WorkGroup {
                turn_id: item.turn_id.clone(),
                items: vec![item],
                started_at,
                ended_at,
                running,
            };
            groups.insert(group.turn_id.clone(), rows.len());
            rows.push(TimelineRow::Work(group));
        } else {
            rows.push(TimelineRow::Item(item));
        }
    }
    for turn in thread.turns.iter().filter(|turn| {
        !turn.status.is_open()
            && turn.checkpoint_before.is_some()
            && turn.checkpoint_after.is_some()
    }) {
        let assistant = rows.iter().rposition(|row| {
            matches!(
                row,
                TimelineRow::Item(Item {
                    kind: ItemKind::AssistantText { .. },
                    turn_id,
                    ..
                }) if turn_id == &turn.id
            )
        });
        let after_turn = rows.iter().rposition(|row| match row {
            TimelineRow::Item(item) => item.turn_id == turn.id,
            TimelineRow::Work(group) => group.turn_id == turn.id,
            _ => false,
        });
        if let Some(index) = assistant.or(after_turn) {
            rows.insert(index + 1, TimelineRow::Diff(turn.id.clone()));
        }
    }
    for turn in &thread.turns {
        let failed = match &turn.status {
            hermit_core::TurnStatus::Failed { message } => Some(message.clone()),
            hermit_core::TurnStatus::Interrupted => None,
            _ => continue,
        };
        let last = rows.iter().rposition(|row| match row {
            TimelineRow::Item(item) => item.turn_id == turn.id,
            TimelineRow::Work(group) => group.turn_id == turn.id,
            TimelineRow::Diff(turn_id) => turn_id == &turn.id,
            _ => false,
        });
        if let Some(index) = last {
            rows.insert(
                index + 1,
                TimelineRow::Outcome {
                    turn_id: turn.id.clone(),
                    failed,
                },
            );
        }
    }
    rows
}

fn render_item(item: &Item, state: &AppState, kit: &Kit) -> El {
    let expanded = &state.expanded;
    let continuation = state
        .thread
        .as_ref()
        .and_then(|t| t.turns.iter().find(|turn| turn.id == item.turn_id))
        .is_some_and(|turn| turn.continuation);
    match &item.kind {
        ItemKind::UserMessage { .. } if continuation => row()
            .key(item.id.to_string())
            .w_full()
            .gap(6.0)
            .center_y()
            .child(glyph(&icons::ALERT, 12.0, kit.c.icon_faint))
            .child(
                text("Hermit restarted and resumed this turn")
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            ),
        ItemKind::UserMessage { text: source } => {
            let turn_id = item.turn_id.clone();
            let action_id = item.turn_id.clone();
            col()
                .key(item.id.to_string())
                .w_full()
                .items_end()
                .gap(2.0)
                .hover_group()
                .child(
                    col()
                        .w_fit()
                        .max_w(700.0)
                        .shrink()
                        .min_w(0.0)
                        .padding(12.0)
                        .radius(16.0)
                        .fill(kit.c.layer_02)
                        .child(text(source).font(kit.ty.ui).color(kit.c.text_base).wrap()),
                )
                .children(state.can_rollback(&turn_id).then(|| {
                    row()
                        .h(28.0)
                        .px(4.0)
                        .center_y()
                        .group_opacity(0.0, 1.0)
                        .child(icon_action(
                            &icons::PENCIL,
                            "Edit from here",
                            kit,
                            move |state| state.request_rollback(action_id.clone()),
                        ))
                }))
        }
        ItemKind::AssistantText { text: source } => {
            assistant_markdown(&item.id, source, false, kit)
        }
        ItemKind::ToolCall { .. } if is_subagent(item) => render_subagent(item, kit),
        ItemKind::Reasoning { .. } | ItemKind::ToolCall { .. } => {
            render_work_item(item, expanded.contains(&item.id.to_string()), kit)
        }
        ItemKind::Error { message } => col()
            .key(item.id.to_string())
            .w_full()
            .padding(12.0)
            .gap(4.0)
            .radius(kit.radius.lg)
            .fill(kit.c.danger.bg)
            .border(1.0, kit.c.danger.border)
            .child(
                text("Error")
                    .font(kit.ty.small_medium)
                    .color(kit.c.danger.fg),
            )
            .child(text(message).font(kit.ty.ui).color(kit.c.danger.fg).wrap()),
    }
}

fn assistant_markdown(item_id: &ItemId, source: &str, streaming: bool, kit: &Kit) -> El {
    col()
        .key(item_id.to_string())
        .w_full()
        .px(4.0)
        .py(2.0)
        .child(
            Markdown::new(source)
                .streaming(streaming)
                .selectable(true)
                .wrap_anywhere(true)
                .build(kit),
        )
}

fn render_work_group(group: &WorkGroup, expanded: &BTreeSet<String>, now: Millis, kit: &Kit) -> El {
    let key = format!("work-{}", group.turn_id);
    let is_expanded = expanded.contains(&key);
    let end = group.ended_at.unwrap_or(now);
    let elapsed = format_duration(end.saturating_sub(group.started_at));
    let label = if group.running {
        format!("Working for {elapsed}")
    } else {
        format!("Worked for {elapsed}")
    };
    let toggle_key = key.clone();
    let mut content = col().key(key).w_full().gap(3.0).child(
        row()
            .w_full()
            .h(26.0)
            .px(4.0)
            .gap(6.0)
            .center_y()
            .radius(kit.radius.md)
            .hover(kit.c.hover)
            .focusable(true)
            .expanded(is_expanded)
            .help("Toggle tool calls and reasoning")
            .on_press(move |state: &mut AppState| state.toggle_expanded(toggle_key.clone()))
            .child(
                text(label)
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted)
                    .grow(1.0)
                    .truncate(),
            )
            .child(glyph(
                if is_expanded {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                13.0,
                kit.c.icon_faint,
            )),
    );
    if is_expanded {
        content =
            content.child(col().w_full().pl(12.0).gap(2.0).children(
                group.items.iter().map(|item| {
                    render_work_item(item, expanded.contains(&item.id.to_string()), kit)
                }),
            ));
    }
    content
}

fn render_work_item(item: &Item, expanded: bool, kit: &Kit) -> El {
    let key = item.id.to_string();
    let toggle_key = key.clone();
    let (title, detail) = match &item.kind {
        ItemKind::Reasoning { text: source } => ("Reasoning".to_owned(), Some(source.clone())),
        ItemKind::ToolCall {
            name,
            input,
            output,
            is_error,
            ..
        } => {
            let mut detail = pretty_json(input);
            if let Some(output) = output {
                detail.push_str("\n\n");
                detail.push_str(if *is_error {
                    "Error output\n"
                } else {
                    "Output\n"
                });
                detail.push_str(output);
            }
            (name.clone(), Some(detail))
        }
        _ => return el(),
    };
    let color = if matches!(item.kind, ItemKind::ToolCall { is_error: true, .. }) {
        kit.c.danger.fg
    } else {
        kit.c.text_muted
    };
    col()
        .key(key)
        .w_full()
        .gap(3.0)
        .child(
            row()
                .w_full()
                .h(24.0)
                .px(4.0)
                .gap(6.0)
                .center_y()
                .radius(kit.radius.sm)
                .hover(kit.c.hover)
                .focusable(true)
                .expanded(expanded)
                .on_press(move |state: &mut AppState| state.toggle_expanded(toggle_key.clone()))
                .child(glyph(
                    if expanded {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    11.0,
                    kit.c.icon_faint,
                ))
                .child(
                    text(title)
                        .font(kit.ty.small)
                        .color(color)
                        .grow(1.0)
                        .truncate(),
                ),
        )
        .children(if expanded {
            detail.map(|source| col().pl(20.0).child(code_block(&source, kit)))
        } else {
            None
        })
}

fn is_subagent(item: &Item) -> bool {
    matches!(
        &item.kind,
        ItemKind::ToolCall { name, .. }
            if matches!(name.as_str(), "Agent" | "agent" | "delegate_task" | "spawn_agent" | "Task")
    )
}

fn render_subagent(item: &Item, kit: &Kit) -> El {
    let ItemKind::ToolCall {
        name,
        input,
        output,
        ..
    } = &item.kind
    else {
        return el();
    };
    let title = input
        .get("description")
        .or_else(|| input.get("name"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or(name);
    let summary = output
        .as_deref()
        .and_then(|output| output.lines().find(|line| !line.trim().is_empty()))
        .or_else(|| {
            input
                .get("prompt")
                .and_then(serde_json::Value::as_str)
                .and_then(|prompt| prompt.lines().next())
        })
        .unwrap_or("Subagent");
    let status = if output.is_some() {
        "Finished"
    } else {
        "Working"
    };
    row()
        .key(item.id.to_string())
        .w_full()
        .px(4.0)
        .py(5.0)
        .gap(10.0)
        .center_y()
        .child(glyph(&icons::SUBAGENT, 18.0, kit.c.icon_muted))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(
                    text(title)
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base)
                        .truncate(),
                )
                .child(
                    text(summary)
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .truncate(),
                ),
        )
        .child(
            text(format!("{status} ›"))
                .font(kit.ty.small)
                .color(kit.c.text_faint),
        )
}

/// The agent's questions (T3's ComposerPendingUserInputPanel): option chips per question plus a
/// free-text answer, sent together.
fn render_questions(
    request: &Request,
    questions: &[hermit_core::Question],
    state: &AppState,
    kit: &Kit,
) -> El {
    let mut card = col()
        .key(format!("questions-{}", request.id))
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .radius(12.0)
        .fill(kit.c.layer_01)
        .border(1.0, kit.c.border_base)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(glyph(&icons::MESSAGE, 15.0, kit.c.info.icon))
                .child(
                    text(if questions.len() == 1 {
                        "The agent has a question"
                    } else {
                        "The agent has questions"
                    })
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base),
                ),
        );
    let mut all_answered = true;
    for q in questions {
        let answer = state.answer_text(&request.id, &q.question);
        all_answered &= !answer.trim().is_empty();
        let mut block = col().w_full().gap(6.0);
        if !q.header.is_empty() {
            block = block.child(
                text(q.header.clone())
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            );
        }
        block = block.child(
            text(q.question.clone())
                .font(kit.ty.ui)
                .color(kit.c.text_base)
                .wrap(),
        );
        if !q.options.is_empty() {
            let picked: Vec<&str> = answer.split(", ").collect();
            let mut chips = row().w_full().gap(6.0).wrap();
            for option in &q.options {
                let selected = picked.contains(&option.label.as_str());
                let (id, question, label, multi) = (
                    request.id.clone(),
                    q.question.clone(),
                    option.label.clone(),
                    q.multi_select,
                );
                chips = chips.child(
                    Button::new(option.label.clone())
                        .control_size(ControlSize::Small)
                        .variant(if selected {
                            ButtonVariant::Submit
                        } else {
                            ButtonVariant::Outline
                        })
                        .help(option.description.clone())
                        .on_press(move |state: &mut AppState| {
                            state.choose_option(&id, &question, &label, multi)
                        })
                        .build(kit),
                );
            }
            block = block.child(chips);
        }
        let key = AppState::answer_key(&request.id, &q.question);
        let edit_key = key.clone();
        let blank = rune::TextEdit::default();
        let edit = state.question_answers.get(&key).unwrap_or(&blank);
        block = block.child(
            TextInput::new(edit)
                .label("Answer")
                .placeholder(if q.options.is_empty() {
                    "Type your answer"
                } else {
                    "Or type your own answer"
                })
                .width(None)
                .on_edit(move |state: &mut AppState| {
                    state.question_answers.entry(edit_key.clone()).or_default()
                })
                .build(kit)
                .key(format!("answer-{key}")),
        );
        card = card.child(block);
    }
    let (deny_id, submit_id) = (request.id.clone(), request.id.clone());
    let texts: Vec<String> = questions.iter().map(|q| q.question.clone()).collect();
    card.child(
        row()
            .w_full()
            .gap(8.0)
            .justify_end()
            .child(
                Button::new("Skip")
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Outline)
                    .on_press(move |state: &mut AppState| {
                        state.respond(
                            deny_id.clone(),
                            RequestDecision::Deny {
                                message: Some("The user skipped the question.".into()),
                            },
                        )
                    })
                    .build(kit),
            )
            .child(
                Button::new("Send answers")
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Submit)
                    .disabled(!all_answered)
                    .on_press(move |state: &mut AppState| {
                        state.submit_answers(submit_id.clone(), texts.clone())
                    })
                    .build(kit),
            ),
    )
}

fn render_approval(request: &Request, expanded: bool, kit: &Kit) -> El {
    let RequestKind::ToolApproval { tool_name, input } = &request.kind else {
        return el();
    };
    let allow_id = request.id.clone();
    let deny_id = request.id.clone();
    let details_id = format!("approval-details-{}", request.id);
    let toggle_id = details_id.clone();
    let summary = input.to_string();
    col()
        .key(format!("approval-{}", request.id))
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .radius(12.0)
        .fill(kit.c.layer_01)
        .border(1.0, kit.c.border_base)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(glyph(&icons::ALERT, 15.0, kit.c.warning.icon))
                .child(
                    text(format!("Approve {tool_name}"))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    Button::new("Deny")
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Outline)
                        .on_press(move |state: &mut AppState| {
                            state.respond(deny_id.clone(), RequestDecision::Deny { message: None });
                        })
                        .build(kit),
                )
                .child(
                    Button::new("Allow")
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Submit)
                        .on_press(move |state: &mut AppState| {
                            state.respond(allow_id.clone(), RequestDecision::Allow)
                        })
                        .build(kit),
                ),
        )
        .child(
            row()
                .w_full()
                .h(20.0)
                .gap(5.0)
                .center_y()
                .radius(kit.radius.sm)
                .focusable(true)
                .expanded(expanded)
                .on_press(move |state: &mut AppState| state.toggle_expanded(toggle_id.clone()))
                .child(
                    text(if expanded {
                        "Hide input"
                    } else {
                        "Review input"
                    })
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
                )
                .child(glyph(
                    if expanded {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    11.0,
                    kit.c.icon_faint,
                ))
                .child(
                    text(summary)
                        .font(kit.ty.small)
                        .color(kit.c.text_faint)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                ),
        )
        .children(expanded.then(|| code_block(&pretty_json(input), kit)))
}

fn composer(state: &AppState, kit: &Kit) -> El {
    let now = now_millis();
    let mut panel = col().w_full().max_w(CHAT_WIDTH).gap(8.0);
    if let Some(error) = &state.error {
        panel = panel.child(
            row()
                .w_full()
                .padding(10.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.lg)
                .fill(kit.c.danger.bg)
                .child(
                    text(error)
                        .font(kit.ty.small)
                        .color(kit.c.danger.fg)
                        .grow(1.0)
                        .wrap(),
                )
                .child(
                    Button::new("Dismiss")
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .on_press(|state: &mut AppState| state.error = None)
                        .build(kit),
                ),
        );
    }
    if let Some(thread) = &state.thread {
        for request in thread
            .requests
            .iter()
            .filter(|request| request.decision.is_none())
        {
            let key = format!("approval-details-{}", request.id);
            panel = panel.child(match &request.kind {
                RequestKind::Questions { questions } => {
                    render_questions(request, questions, state, kit)
                }
                RequestKind::ToolApproval { .. } => {
                    render_approval(request, state.expanded.contains(&key), kit)
                }
            });
        }
    }
    if state.is_running() {
        let running = state
            .thread
            .as_ref()
            .is_some_and(|thread| thread.summary.activity == ThreadActivity::Running);
        let elapsed = active_turn_started(state.thread.as_ref())
            .map(|started| format_duration(now.saturating_sub(started)))
            .unwrap_or_default();
        panel = panel.child(
            row()
                .w_full()
                .h(20.0)
                .px(4.0)
                .gap(6.0)
                .center_y()
                .children(
                    running.then(|| Spinner::new().size(12.0).color(kit.c.info.icon).build(kit)),
                )
                .children((!running).then(|| glyph(&icons::ALERT, 12.0, kit.c.warning.icon)))
                .child(
                    text(if running {
                        format!("Working… {elapsed}")
                    } else if state.thread.as_ref().is_some_and(|t| {
                        t.requests.iter().any(|r| {
                            r.decision.is_none() && matches!(r.kind, RequestKind::Questions { .. })
                        })
                    }) {
                        "Waiting for your answer".into()
                    } else {
                        "Waiting for approval".into()
                    })
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
                ),
        );
    }
    let input = TextArea::new(&state.composer)
        .label("Message")
        .placeholder("Ask anything. @ files, $ skills, / commands")
        .plain()
        .width(None)
        .auto_grow(2, 8)
        .scroll_bar(true)
        .disabled(state.launching)
        .on_edit(|state: &mut AppState| &mut state.composer)
        .on_key(|state: &mut AppState, event, _| {
            if matches!(event.key, Key::Enter) && !event.mods.shift {
                state.send_composer();
                true
            } else {
                false
            }
        })
        .build(kit)
        .key("composer");
    let permission = state
        .thread
        .as_ref()
        .map_or(state.permission_mode, |thread| {
            thread.summary.thread.permission_mode
        });
    let provider = model_label(
        state.picker_provider(),
        state.picker_model_value().as_deref(),
    );
    let footer = row()
        .w_full()
        .h(32.0)
        .center_y()
        .child(icon_action(
            &icons::PAPERCLIP,
            "Attach files (coming soon)",
            kit,
            |_| {},
        ))
        .child(el().grow(1.0))
        .child(
            row()
                .role("button")
                .label("Provider, model and permissions")
                .focusable(true)
                .gap(4.0)
                .px(6.0)
                .h(24.0)
                .center_y()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(|state: &mut AppState| state.toggle_picker())
                .child(
                    text(format!("{provider} · {}", permission_label(permission)))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                )
                .child(glyph(&icons::CHEVRON_DOWN, 12.0, kit.c.icon_faint)),
        )
        .child(primary_composer_action(state, kit));
    if state.picker_open {
        panel = panel.child(composer_picker(state, kit));
    }
    panel = panel.child(
        col()
            .w_full()
            .px(10.0)
            .pt(8.0)
            .pb(8.0)
            .gap(4.0)
            .radius(12.0)
            .fill(kit.c.layer_01)
            .border(1.0, kit.c.border_base)
            .child(input)
            .child(footer),
    );
    col()
        .w_full()
        .items_center()
        .px(16.0)
        .pt(4.0)
        .pb(16.0)
        .child(panel)
}

fn primary_composer_action(state: &AppState, kit: &Kit) -> El {
    if state.is_running() {
        return el()
            .role("button")
            .label("Stop generation")
            .help("Stop generation")
            .size(32.0, 32.0)
            .center()
            .radius(16.0)
            .fill(kit.c.danger.fg)
            .focusable(true)
            .on_press(|state: &mut AppState| state.interrupt())
            .child(glyph(&icons::STOP, 12.0, Color::WHITE));
    }
    let enabled = state.can_send();
    let mut button = el()
        .role("button")
        .label(if state.launching {
            "Starting thread"
        } else {
            "Send message"
        })
        .help("Send message")
        .size(32.0, 32.0)
        .center()
        .radius(16.0)
        .fill(if enabled {
            kit.c.bg_accent
        } else {
            kit.c.layer_03
        })
        .focusable(enabled)
        .disabled(!enabled)
        .child(glyph(
            &icons::ARROW_UP,
            16.0,
            if enabled {
                Color::WHITE
            } else {
                kit.c.icon_faint
            },
        ));
    if enabled {
        button = button.on_press(|state: &mut AppState| state.send_composer());
    }
    button
}

fn active_turn_started(thread: Option<&ThreadView>) -> Option<Millis> {
    thread.and_then(|thread| {
        thread
            .turns
            .iter()
            .rev()
            .find(|turn| turn.status.is_open())
            .and_then(|turn| turn.started_at.or(Some(turn.created_at)))
    })
}

fn code_block(source: &str, kit: &Kit) -> El {
    col()
        .w_full()
        .padding(10.0)
        .radius(kit.radius.md)
        .fill(kit.c.layer_01)
        .border(1.0, kit.c.border_muted)
        .child(
            text(source)
                .font(kit.ty.mono)
                .color(kit.c.text_muted)
                .wrap(),
        )
}

fn pretty_json(value: &serde_json::Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

pub(crate) fn non_empty_title(summary: &ThreadSummary) -> String {
    if summary.thread.title.trim().is_empty() {
        "Untitled thread".into()
    } else {
        summary.thread.title.clone()
    }
}

fn permission_label(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Supervised => "Supervised",
        PermissionMode::AcceptEdits => "Accept edits",
        PermissionMode::FullAccess => "Full access",
        PermissionMode::Plan => "Plan",
    }
}

fn now_millis() -> Millis {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or(0)
}

fn compact_elapsed(millis: Millis) -> String {
    let seconds = (millis.max(0) / 1000) as u64;
    if seconds < 60 {
        "now".into()
    } else if seconds < 3600 {
        format!("{}m", seconds / 60)
    } else if seconds < 86_400 {
        format!("{}h", seconds / 3600)
    } else {
        format!("{}d", seconds / 86_400)
    }
}

fn relative_time(millis: Millis) -> String {
    compact_elapsed(millis)
}

fn format_duration(millis: Millis) -> String {
    let seconds = (millis.max(0) / 1000) as u64;
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60)
    }
}

fn thread_popup_menu(state: &AppState, summary: &ThreadSummary) -> rune::PopupMenu {
    let id = &summary.thread.id;
    let mut menu = rune::PopupMenu::new().item(rune::PopupItem::new("rename", "Rename"));
    menu = if summary.thread.archived {
        menu.item(rune::PopupItem::new("unarchive", "Unarchive"))
    } else {
        menu.item(
            rune::PopupItem::new("archive", "Archive")
                .enabled(summary.activity == ThreadActivity::Idle),
        )
    };
    let can_fork = hermit_engine::provider::capabilities(summary.thread.provider).rollback
        && state.fork_point(id).is_some();
    menu.item(rune::PopupItem::new("retitle", "Regenerate title"))
        .item(rune::PopupItem::new("fork", "Fork from latest turn").enabled(can_fork))
        .separator()
        .item(rune::PopupItem::new("delete", "Delete"))
}

fn delete_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(thread_id) = &state.delete_confirm else {
        return;
    };
    let title = state
        .threads
        .iter()
        .chain(state.archived.iter())
        .find(|s| &s.thread.id == thread_id)
        .map(non_empty_title)
        .unwrap_or_default();
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.cancel_delete())
                .build(kit),
        )
        .child(
            Button::new("Delete thread")
                .variant(ButtonVariant::Danger)
                .on_press(|state: &mut AppState| state.delete_thread())
                .build(kit),
        );
    Dialog::new("delete-thread", "Delete thread?")
        .description(format!(
            "\u{201c}{title}\u{201d} and its history will be removed from Hermit. Project files are not touched, and a worktree with uncommitted work is kept."
        ))
        .width(440.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.cancel_delete())
        .child(actions)
        .build(kit, overlays);
}

/// The composer's provider/model/permission picker (T3's ProviderModelPicker), shown above
/// the input while open. The provider is fixed once a thread exists.
fn composer_picker(state: &AppState, kit: &Kit) -> El {
    let drafting = state.thread.is_none();
    let mut panel = col()
        .w_full()
        .padding(10.0)
        .gap(8.0)
        .radius(10.0)
        .fill(kit.c.layer_02)
        .border(1.0, kit.c.border_muted);
    if drafting {
        panel = panel.child(
            row()
                .gap(10.0)
                .center_y()
                .child(
                    text("Workspace")
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .w(84.0),
                )
                .child(
                    SegmentedControl::new(
                        &["Local", "New worktree"],
                        Some(usize::from(state.draft_worktree)),
                    )
                    .label("Workspace")
                    .fit()
                    .on_pick(|state: &mut AppState, index, _| state.draft_worktree = index == 1)
                    .build(kit),
                ),
        );
        let kinds = hermit_core::ProviderKind::SUPPORTED;
        let labels: Vec<&str> = kinds.iter().map(|k| k.label()).collect();
        let selected = kinds.iter().position(|k| *k == state.draft_provider);
        panel = panel.child(
            row()
                .gap(10.0)
                .center_y()
                .child(
                    text("Provider")
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .w(84.0),
                )
                .child(
                    SegmentedControl::new(&labels, selected)
                        .label("Provider")
                        .fit()
                        .on_pick(move |state: &mut AppState, index, _| {
                            if let Some(kind) = kinds.get(index) {
                                state.set_draft_provider(*kind);
                            }
                        })
                        .build(kit),
                ),
        );
    }
    let catalog = hermit_engine::models::catalog(state.picker_provider());
    let model_row = row().gap(10.0).center_y().child(
        text("Model")
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .w(84.0),
    );
    if catalog.is_empty() {
        panel = panel.child(
            model_row.child(
                TextInput::new(&state.picker_model)
                    .label("Model")
                    .placeholder("Provider default")
                    .width(Some(220.0))
                    .on_edit(|state: &mut AppState| &mut state.picker_model)
                    .build(kit),
            ),
        );
    } else {
        let current = state.picker_model_value();
        let label = current
            .as_deref()
            .and_then(|m| catalog.iter().find(|x| x.slug == m).map(|x| x.name.clone()))
            .or(current.clone())
            .unwrap_or_else(|| {
                let default = catalog.iter().find(|x| x.default).map(|x| x.name.as_str());
                format!("Default ({})", default.unwrap_or("provider's choice"))
            });
        // rune refuses menu items with an empty id, so the provider default is "default".
        let mut items: Vec<(String, String)> = vec![("default".into(), "Default".into())];
        items.extend(catalog.iter().map(|x| {
            let name = if x.current {
                x.name.clone()
            } else {
                format!("{} (older)", x.name)
            };
            (x.slug.clone(), name)
        }));
        let selected = current.clone().unwrap_or_else(|| "default".into());
        panel = panel.child(
            model_row.child(
                row()
                    .key("model-picker")
                    .role("button")
                    .label("Choose model")
                    .focusable(true)
                    .h(28.0)
                    .px(10.0)
                    .gap(6.0)
                    .center_y()
                    .radius(kit.radius.md)
                    .fill(kit.c.layer_01)
                    .border(1.0, kit.c.border_base)
                    .hover(kit.c.hover)
                    .on_press_tx(move |_: &mut AppState, tx: &mut Tx| {
                        tx.popup_menu(
                            rune::PopupMenu::picker(items.clone(), &selected),
                            "model-picker",
                            |state: &mut AppState, picked, _| {
                                if let Some(id) = picked {
                                    state.pick_model((id != "default").then(|| id.to_owned()));
                                }
                            },
                        );
                    })
                    .child(text(label).font(kit.ty.small).color(kit.c.text_base))
                    .child(glyph(&icons::CHEVRON_DOWN, 12.0, kit.c.icon_faint)),
            ),
        );
        for option in model_options_for(state.picker_provider(), current.as_deref()) {
            let id = option.id.clone();
            let value = state.picker_options.get(&id).cloned();
            let control = if option.kind == "boolean" {
                let on = value.as_deref() == Some("true");
                rune_kit::Switch::new(on)
                    .web()
                    .label(option.label.clone())
                    .hide_label()
                    .on_toggle(move |state: &mut AppState| {
                        state.set_model_option(id.clone(), (!on).to_string())
                    })
                    .build(kit)
            } else {
                let labels: Vec<&str> = option.choices.iter().map(|c| c.label.as_str()).collect();
                let chosen = value
                    .as_deref()
                    .and_then(|v| option.choices.iter().position(|c| c.id == v))
                    .or_else(|| option.choices.iter().position(|c| c.is_default));
                let ids: Vec<String> = option.choices.iter().map(|c| c.id.clone()).collect();
                SegmentedControl::new(&labels, chosen)
                    .label(option.label.clone())
                    .fit()
                    .on_pick(move |state: &mut AppState, index, _| {
                        if let Some(v) = ids.get(index) {
                            state.set_model_option(id.clone(), v.clone());
                        }
                    })
                    .build(kit)
            };
            panel = panel.child(
                row()
                    .gap(10.0)
                    .center_y()
                    .child(
                        text(option.label.clone())
                            .font(kit.ty.small)
                            .color(kit.c.text_muted)
                            .w(84.0),
                    )
                    .child(control),
            );
        }
    }
    let provider = state
        .thread
        .as_ref()
        .map_or(state.draft_provider, |t| t.summary.thread.provider);
    let modes = crate::labels::supported_modes(provider);
    let current = state
        .thread
        .as_ref()
        .map_or(state.permission_mode, |t| t.summary.thread.permission_mode);
    let labels: Vec<&str> = modes
        .iter()
        .map(|m| crate::labels::permission_label(*m))
        .collect();
    let selected = modes.iter().position(|m| *m == current);
    panel = panel.child(
        row()
            .gap(10.0)
            .center_y()
            .child(
                text("Permissions")
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .w(84.0),
            )
            .child(
                SegmentedControl::new(&labels, selected)
                    .label("Permission mode")
                    .fit()
                    .on_pick(move |state: &mut AppState, index, _| {
                        let Some(mode) = modes.get(index).copied() else {
                            return;
                        };
                        if state.thread.is_some() {
                            state.apply_thread_settings(Some(mode));
                        } else {
                            state.set_permission_mode(mode);
                        }
                    })
                    .build(kit),
            ),
    );
    // Catalog picks apply at once; only a typed model needs an explicit apply.
    if !drafting && hermit_engine::models::catalog(state.picker_provider()).is_empty() {
        panel = panel.child(
            row().w_full().justify_end().child(
                Button::new("Apply model")
                    .variant(ButtonVariant::Outline)
                    .on_press(|state: &mut AppState| state.apply_thread_settings(None))
                    .build(kit),
            ),
        );
    }
    panel
}

/// The options a model offers in the picker; `None` is the provider's default model.
pub(crate) fn model_options_for(
    provider: hermit_core::ProviderKind,
    model: Option<&str>,
) -> Vec<hermit_engine::models::ModelOption> {
    let catalog = hermit_engine::models::catalog(provider);
    let found = match model {
        Some(m) => catalog.iter().find(|x| x.slug == m),
        None => catalog.iter().find(|x| x.default),
    };
    found.map(|x| x.options.clone()).unwrap_or_default()
}

/// T3's indigo for "needs user input" (`text-indigo-300`).
fn input_color() -> Color {
    theme::color("#a5b4fc")
}

/// What the composer's picker trigger shows: the model's name, else the provider's default.
fn model_label(provider: hermit_core::ProviderKind, model: Option<&str>) -> String {
    let catalog = hermit_engine::models::catalog(provider);
    match model {
        Some(m) => catalog
            .iter()
            .find(|x| x.slug == m)
            .map_or_else(|| m.to_owned(), |x| x.name.clone()),
        None => catalog
            .iter()
            .find(|x| x.default)
            .map_or_else(|| provider.label().to_owned(), |x| x.name.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::{format_duration, project_initials};

    #[test]
    fn initials_use_two_words_or_one_letter() {
        assert_eq!(project_initials("t3coderust"), "T3");
        assert_eq!(project_initials("demo"), "DE");
        assert_eq!(project_initials("Hermit UI"), "HU");
    }

    #[test]
    fn durations_match_agent_elapsed_shape() {
        assert_eq!(format_duration(9_000), "9s");
        assert_eq!(format_duration(130_000), "2m 10s");
        assert_eq!(format_duration(3_900_000), "1h 05m");
    }
}
