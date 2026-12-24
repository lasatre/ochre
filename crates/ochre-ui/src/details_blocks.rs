//! Two blocks of T3's thread details card: the agent's task list (`ThreadDetailsTasks`) and the
//! thread's automations (`ThreadAutomationsPanel`).

use ochre_core::{Item, ItemKind};
use ochre_i18n::{jsx, t};
use ochre_wire::scheduled::{RunStatus, Schedule};
use rune::{Color, El, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::motion::Switch;
use crate::relationships_ui::section;
use crate::view::glyph;

const TASKS_KEY: &str = "details-tasks-expanded";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Pending,
    Running,
    Completed,
}

struct Step {
    text: String,
    status: Status,
}

/// The agent's latest task list: an `update_plan` row (`[x] done`, `[~] now`, `[ ] later`) or
/// Claude's `TodoWrite`.
fn latest_plan(items: &[Item]) -> Option<Vec<Step>> {
    items.iter().rev().find_map(|item| {
        let ItemKind::ToolCall {
            name,
            input,
            output,
            ..
        } = &item.kind
        else {
            return None;
        };
        let steps: Vec<Step> = match name.as_str() {
            "update_plan" => output
                .as_deref()?
                .lines()
                .filter_map(|line| {
                    let (status, rest) = if let Some(r) = line.strip_prefix("[x] ") {
                        (Status::Completed, r)
                    } else if let Some(r) = line.strip_prefix("[~] ") {
                        (Status::Running, r)
                    } else {
                        (Status::Pending, line.strip_prefix("[ ] ")?)
                    };
                    Some(Step {
                        text: rest.to_owned(),
                        status,
                    })
                })
                .collect(),
            "TodoWrite" => input["todos"]
                .as_array()?
                .iter()
                .filter_map(|todo| {
                    Some(Step {
                        text: todo["content"].as_str()?.to_owned(),
                        status: match todo["status"].as_str() {
                            Some("completed") => Status::Completed,
                            Some("in_progress") => Status::Running,
                            _ => Status::Pending,
                        },
                    })
                })
                .collect(),
            _ => return None,
        };
        (!steps.is_empty()).then_some(steps)
    })
}

/// T3's "Agent tasks": the current step, or all of them when expanded, with a done count.
pub(crate) fn tasks(state: &AppState, kit: &Kit) -> Option<El> {
    let thread = state.thread.as_ref()?;
    let steps = latest_plan(&thread.items)?;
    let done = steps
        .iter()
        .filter(|s| s.status == Status::Completed)
        .count();
    let total = steps.len();
    let expanded = state.expanded.contains(TASKS_KEY);
    let current = steps
        .iter()
        .find(|s| s.status == Status::Running)
        .or_else(|| steps.iter().find(|s| s.status == Status::Pending));
    let count_color = if done == total {
        kit.c.success.fg
    } else {
        kit.c.text_muted
    };
    let label = if expanded {
        t!(
            "Collapse tasks, {done} of {total} completed",
            done = done,
            total = total
        )
    } else {
        t!(
            "Expand tasks, {done} of {total} completed",
            done = done,
            total = total
        )
    };
    let toggle = row()
        .key("details-tasks-toggle")
        .role("button")
        .label(label.clone())
        .help(label)
        .focusable(true)
        .gap(4.0)
        .px(6.0)
        .h(tap(24.0))
        .center_y()
        .radius(6.0)
        .hover(kit.c.hover)
        .expanded(expanded)
        .on_press(|state: &mut AppState| state.toggle_expanded(TASKS_KEY.into()))
        .child(
            text(format!("{done}/{total}"))
                .font(kit.ty.small_medium)
                .color(count_color),
        )
        .child(glyph(
            if expanded {
                &icons::CHEVRON_DOWN
            } else {
                &icons::CHEVRON_RIGHT
            },
            12.0,
            kit.c.text_muted,
        ));
    let mut list = col().key("details-tasks-list").w_full();
    if !expanded && current.is_none() {
        list = list.child(
            text(t!("All done"))
                .font(kit.ty.small)
                .color(kit.c.text_muted.alpha(0.6))
                .px(10.0)
                .py(4.0),
        );
    }
    let shown: Vec<&Step> = if expanded {
        steps.iter().collect()
    } else {
        current.into_iter().collect()
    };
    for step in shown {
        let (icon, icon_color, text_color): (_, Color, Color) = match step.status {
            Status::Completed => (&icons::CHECK, kit.c.success.fg, kit.c.text_muted.alpha(0.6)),
            Status::Running => (
                &icons::CIRCLE_DOT,
                kit.c.info.fg,
                kit.c.text_base.alpha(0.9),
            ),
            Status::Pending => (
                &icons::CIRCLE,
                kit.c.text_muted.alpha(0.4),
                kit.c.text_muted,
            ),
        };
        list = list.child(
            row()
                .w_full()
                .px(10.0)
                .py(4.0)
                .gap(8.0)
                .child(glyph(icon, 14.0, icon_color))
                .child(
                    text(step.text.clone())
                        .font(kit.ty.small)
                        .color(text_color)
                        .wrap()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                ),
        );
    }
    Some(
        col().key("thread-details-tasks-block").w_full().child(
            section(kit, "thread-details-tasks", t!("Tasks"), Some(toggle)).child(
                col()
                    .w_full()
                    .max_h(192.0)
                    .scroll(rune::ScrollSpec::default())
                    .child(list),
            ),
        ),
    )
}

fn icon_button(
    key: String,
    icon: &'static rune::Icon,
    label: String,
    help: String,
    enabled: bool,
    kit: &Kit,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let button = el()
        .key(key)
        .role("button")
        .label(label)
        .help(help)
        .size(tap(24.0), tap(24.0))
        .center()
        .radius(6.0)
        .child(glyph(icon, 14.0, kit.c.text_muted));
    if enabled {
        button
            .focusable(true)
            .hover(kit.c.hover)
            .on_press_tx(on_press)
    } else {
        button.opacity(0.5)
    }
}

/// T3's "Automations": the scheduled tasks that post into this thread.
pub(crate) fn automations(state: &AppState, kit: &Kit) -> Option<El> {
    let thread = state.thread.as_ref()?.summary.thread.id.clone();
    let tasks: Vec<_> = state
        .client
        .scheduled_tasks()
        .into_iter()
        .filter(|t| t.thread_id.as_ref() == Some(&thread))
        .collect();
    if tasks.is_empty() {
        return None;
    }
    let manage = t!("Manage scheduled tasks");
    let mut list = col().key("details-automations-list").w_full();
    for task in tasks {
        let webhook = matches!(task.schedule, Schedule::Webhook(_));
        let blocked = crate::schedules_ui::blocked_by_policy(state, &task);
        let mut line = crate::schedules_ui::schedule_label(&task.schedule);
        match (&blocked, task.enabled, task.next_run_at) {
            (Some(why), _, _) => line = format!("{line} · {why}"),
            (None, true, Some(at)) => {
                line = format!(
                    "{line} · {}",
                    t!(
                        "next {time}",
                        time = crate::shelf::wake_label(Some(at), crate::view::now_millis())
                    )
                )
            }
            (None, false, _) => {
                line = format!("{line} · {}", jsx!("paused", context = "automation state"))
            }
            _ => {}
        }
        let dot = match task.last_run_status {
            RunStatus::Never => kit.c.text_muted.alpha(0.4),
            RunStatus::Running => kit.c.info.fg,
            RunStatus::Succeeded => kit.c.success.fg,
            RunStatus::Failed => kit.c.danger.fg,
        };
        let (edit_id, run_id, toggle_id) = (task.id.clone(), task.id.clone(), task.id.clone());
        let on = task.enabled;
        let running = task.last_run_status == RunStatus::Running;
        list = list.child(
            row()
                .key(format!("details-automation-{}", task.id))
                .w_full()
                .px(10.0)
                .py(6.0)
                .gap(8.0)
                .center_y()
                .child(
                    el().size(16.0, 16.0)
                        .child(glyph(&icons::CLOCK, 16.0, kit.c.text_muted))
                        .child(
                            el().absolute(-3.0, -3.0)
                                .size(6.0, 6.0)
                                .radius(3.0)
                                .fill(dot),
                        ),
                )
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .help(format!("{}\n{line}", task.title))
                        .child(
                            text(task.title.clone())
                                .font(kit.ty.small_medium)
                                .color(kit.c.text_base.alpha(0.8))
                                .truncate(),
                        )
                        .child(
                            text(line)
                                .font(kit.ty.small)
                                .color(kit.c.text_muted)
                                .truncate(),
                        ),
                )
                .child(icon_button(
                    format!("details-automation-edit-{}", task.id),
                    &icons::PENCIL,
                    t!("Edit {title}", title = task.title.clone()),
                    jsx!("Edit automation"),
                    true,
                    kit,
                    move |state, _| state.open_automation(&edit_id),
                ))
                .children((!webhook).then(|| {
                    icon_button(
                        format!("details-automation-run-{}", task.id),
                        &icons::PLAY,
                        t!("Run {title} now", title = task.title.clone()),
                        jsx!("Run now"),
                        !running,
                        kit,
                        move |state, _| state.schedule_menu_pick(&run_id, Some("run")),
                    )
                }))
                .child(
                    Switch::new(on)
                        .web()
                        .label(if on {
                            t!("Pause {title}", title = task.title.clone())
                        } else {
                            t!("Resume {title}", title = task.title.clone())
                        })
                        .hide_label()
                        .on_toggle(move |state: &mut AppState| {
                            state.toggle_schedule(&toggle_id, !on)
                        })
                        .build(kit)
                        .key(format!("details-automation-switch-{}", task.id)),
                ),
        );
    }
    let manage_button = icon_button(
        "details-automations-manage".into(),
        &icons::SLIDERS,
        manage.clone(),
        manage,
        true,
        kit,
        |state, _| state.open_scheduled_tasks_page(),
    );
    Some(
        col()
            .key("thread-details-automations-block")
            .w_full()
            .child(
                section(
                    kit,
                    "thread-details-automations",
                    t!("Automations"),
                    Some(manage_button),
                )
                .child(
                    col()
                        .w_full()
                        .max_h(216.0)
                        .scroll(rune::ScrollSpec::default())
                        .child(list),
                ),
            ),
    )
}

impl AppState {
    /// "Manage scheduled tasks": Settings > Scheduled tasks.
    pub(crate) fn open_scheduled_tasks_page(&mut self) {
        if let Some(i) = crate::settings_view::PAGES
            .iter()
            .position(|p| *p == "Scheduled tasks")
        {
            self.open_settings();
            self.settings_page = i;
        }
    }
}
