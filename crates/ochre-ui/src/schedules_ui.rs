//! Settings → Scheduled tasks (T3's `ScheduledTasksSettings.tsx`): the task list, the New task /
//! Edit task dialog, webhook deliveries, and the "Automation" row a scheduled run leaves in its
//! thread.

use crate::broadcast::{TextArea, TextInput};
use crate::dialog::Dialog;
use crate::fields::SelectBox as _;
use crate::motion::Switch;
use ochre_core::{Millis, ProjectId, ProviderKind, ThreadId};
use ochre_i18n::{Msg, jsx, msg, t};
use ochre_wire::scheduled::{
    DEFAULT_PROMPT, Dedupe, Filter, FilterOp, RunStatus, Schedule, ScheduledTask, SendMode,
    Signature, SignatureEncoding, TaskInput, ThreadMode, WebhookConfig, Workspace,
};
use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit, SegmentedControl};

use crate::client_calls::engine_text;
use crate::layout::tap;
use ochre_wire::scheduled::EnableParams;
use ochre_wire::{IdParams, method};

use crate::app::AppState;
use crate::app_menu::Look as _;
use crate::icons;
use crate::view::glyph;

/// T3's `weekdayShortLabel`: the locale's short weekday name, 0 being Sunday.
fn day_name(day: usize) -> String {
    ochre_i18n::format::Formats::current().weekday(day as u8, ochre_i18n::format::NameLength::Short)
}
// Shown Monday first, as T3's toggles.
const SHOWN_DAYS: [usize; 7] = [1, 2, 3, 4, 5, 6, 0];
const FILTER_OPS: [Msg; 5] = [
    msg!("is", context = "webhook filter test"),
    msg!("is not", context = "webhook filter test"),
    msg!("starts with"),
    msg!("is one of"),
    msg!("exists"),
];

fn edit(text: &str) -> TextEdit {
    let mut e = TextEdit::default();
    e.replace_text(text);
    e
}

fn now_ms() -> Millis {
    ochre_core::time::now_millis()
}

fn local(at: Millis) -> Option<chrono::DateTime<chrono::Local>> {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(at).single()
}

/// This machine's zone as an offset, e.g. "UTC-5".
fn zone() -> String {
    let secs = chrono::Local::now().offset().local_minus_utc();
    let (h, m) = (secs / 3600, (secs.abs() % 3600) / 60);
    if m == 0 {
        format!("UTC{h:+}")
    } else {
        format!("UTC{h:+}:{m:02}")
    }
}

fn clock(time_of_day: &str) -> String {
    ochre_wire::scheduled::parse_time_of_day(time_of_day).map_or_else(
        || time_of_day.to_owned(),
        |(h, m)| {
            // The zone-free wall time, as T3's `formatTimeOfDay`.
            ochre_i18n::format::Formats::current()
                .time(ochre_i18n::format::Civil::new(2000, 1, 1, h as u8, m as u8))
        },
    )
}

/// T3's schedule labels.
pub(crate) fn schedule_label(schedule: &Schedule) -> String {
    match schedule {
        Schedule::Webhook(_) => jsx!("On webhook"),
        Schedule::Once { run_at } => chrono::DateTime::parse_from_rfc3339(run_at)
            .ok()
            .and_then(|t| local(t.timestamp_millis()))
            .map_or_else(
                || t!("Once, {time}", time = run_at.clone()),
                |t| {
                    t!(
                        "Once, {time}",
                        time = ochre_i18n::format::Formats::current()
                            .date_time(crate::clock::civil(&t))
                    )
                },
            ),
        Schedule::Interval { every_ms } => t!("Every {minutes} min", minutes = every_ms / 60_000),
        Schedule::FixedTime {
            time_of_day,
            weekdays,
        } => {
            let at = format!("{} {}", clock(time_of_day), zone());
            let mut days = weekdays.clone();
            days.sort_unstable();
            days.dedup();
            if days.is_empty() || days.len() == 7 {
                t!("Daily at {time}", time = at)
            } else if days == [1, 2, 3, 4, 5] {
                t!("Weekdays at {time}", time = at)
            } else {
                let names: Vec<String> = SHOWN_DAYS
                    .iter()
                    .filter(|d| days.contains(&(**d as u8)))
                    .map(|d| day_name(*d))
                    .collect();
                t!("{days} at {time}", days = names.join(", "), time = at)
            }
        }
    }
}

fn until(at: Millis, now: Millis) -> String {
    let minutes = ((at - now).max(0) + 59_999) / 60_000;
    match minutes {
        0..=1 => t!("in a minute"),
        2..=59 => t!("in {minutes}m", minutes = minutes),
        60..=1439 => t!("in {hours}h", hours = minutes / 60),
        _ => t!("in {days}d", days = minutes / 1440),
    }
}

/// The New task / Edit task dialog's fields.
pub(crate) struct ScheduleEditor {
    id: Option<String>,
    name: TextEdit,
    prompt: TextEdit,
    project: Option<ProjectId>,
    /// 0 new worktree, 1 project checkout, 2 a specific checkout.
    workspace: usize,
    base_ref: TextEdit,
    checkout: TextEdit,
    /// 0 a new thread each run, 1 one thread, 2 one thread with fresh sessions.
    destination: usize,
    bound: Option<ThreadId>,
    /// T3's destination thread combobox: open, and what it searches for.
    thread_open: bool,
    thread_search: TextEdit,
    provider: ProviderKind,
    model: Option<String>,
    /// 0 at a time, 1 once, 2 every interval, 3 on webhook.
    kind: usize,
    time: TextEdit,
    days: [bool; 7],
    once: TextEdit,
    minutes: TextEdit,
    max_age: TextEdit,
    replay: TextEdit,
    coalesce: TextEdit,
    window: TextEdit,
    sign: bool,
    header: TextEdit,
    prefix: TextEdit,
    hex: bool,
    secret: TextEdit,
    has_secret: bool,
    filters: Vec<(TextEdit, usize, TextEdit)>,
    /// Delivery: steer into a running turn when it can take input, else queue.
    steer: bool,
    gate: TextEdit,
    enabled: bool,
    error: Option<String>,
    copied: bool,
}

impl ScheduleEditor {
    fn new(state: &AppState) -> Self {
        let project = state.settings_project.clone().or_else(|| {
            state
                .projects
                .iter()
                .find(|p| p.archived_at.is_none())
                .map(|p| p.id.clone())
        });
        let (provider, model, _) = state.client.new_thread_model(project.as_ref());
        let next_hour = local(now_ms() + 3_600_000)
            .map(|t| t.format("%Y-%m-%d %H:00").to_string())
            .unwrap_or_default();
        ScheduleEditor {
            id: None,
            name: TextEdit::default(),
            prompt: TextEdit::default(),
            project,
            workspace: 0,
            base_ref: TextEdit::default(),
            checkout: TextEdit::default(),
            destination: 0,
            bound: None,
            thread_open: false,
            thread_search: TextEdit::default(),
            provider,
            model,
            kind: 0,
            time: edit("09:00"),
            days: [true; 7],
            once: edit(&next_hour),
            minutes: edit("60"),
            max_age: TextEdit::default(),
            replay: TextEdit::default(),
            coalesce: TextEdit::default(),
            window: TextEdit::default(),
            sign: false,
            header: edit("X-Hub-Signature-256"),
            prefix: edit("sha256="),
            hex: true,
            secret: TextEdit::default(),
            has_secret: false,
            filters: vec![],
            steer: false,
            gate: TextEdit::default(),
            enabled: true,
            error: None,
            copied: false,
        }
    }

    fn from_task(state: &AppState, t: &ScheduledTask) -> Self {
        let mut e = Self::new(state);
        e.id = Some(t.id.clone());
        e.name = edit(&t.title);
        e.prompt = edit(&t.prompt);
        e.project = Some(t.project_id.clone());
        match &t.workspace {
            Workspace::Worktree { base_ref, .. } => {
                e.workspace = 0;
                e.base_ref = edit(base_ref.as_deref().unwrap_or_default());
            }
            Workspace::Root => e.workspace = 1,
            Workspace::ExistingWorktree { path } => {
                e.workspace = 2;
                e.checkout = edit(path);
            }
        }
        e.destination = match t.thread_mode {
            ThreadMode::NewThread => 0,
            ThreadMode::Continue => 1,
            ThreadMode::FreshSession => 2,
        };
        e.bound = t.thread_id.clone();
        e.provider = t.provider;
        e.model = t.model.clone();
        e.enabled = t.enabled;
        e.steer = t.send_mode == SendMode::Auto;
        e.gate = edit(t.gate_script.as_deref().unwrap_or_default());
        match &t.schedule {
            Schedule::FixedTime {
                time_of_day,
                weekdays,
            } => {
                e.kind = 0;
                e.time = edit(time_of_day);
                e.days =
                    std::array::from_fn(|d| weekdays.is_empty() || weekdays.contains(&(d as u8)));
            }
            Schedule::Once { run_at } => {
                e.kind = 1;
                if let Some(t) = chrono::DateTime::parse_from_rfc3339(run_at)
                    .ok()
                    .and_then(|t| local(t.timestamp_millis()))
                {
                    e.once = edit(&t.format("%Y-%m-%d %H:%M").to_string());
                }
            }
            Schedule::Interval { every_ms } => {
                e.kind = 2;
                e.minutes = edit(&(every_ms / 60_000).max(1).to_string());
            }
            Schedule::Webhook(c) => {
                e.kind = 3;
                e.max_age = edit(
                    &c.max_delivery_age_minutes
                        .map(|m| m.to_string())
                        .unwrap_or_default(),
                );
                if let Some(d) = &c.dedupe {
                    e.replay = edit(d.replay_key.as_deref().unwrap_or_default());
                    e.coalesce = edit(d.coalesce_key.as_deref().unwrap_or_default());
                    e.window = edit(
                        &d.coalesce_window_seconds
                            .map(|w| w.to_string())
                            .unwrap_or_default(),
                    );
                }
                if let Some(s) = &c.signature {
                    e.sign = true;
                    e.header = edit(&s.header);
                    e.prefix = edit(&s.prefix);
                    e.hex = s.encoding == SignatureEncoding::Hex;
                }
                e.filters = c
                    .filters
                    .iter()
                    .map(|f| {
                        let op = match f.op {
                            FilterOp::Equals => 0,
                            FilterOp::NotEquals => 1,
                            FilterOp::StartsWith => 2,
                            FilterOp::In => 3,
                            FilterOp::Exists => 4,
                        };
                        let value = match &f.value {
                            Some(serde_json::Value::Array(a)) => a
                                .iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(", "),
                            Some(v) => v.as_str().unwrap_or_default().to_owned(),
                            None => String::new(),
                        };
                        (edit(&f.path), op, edit(&value))
                    })
                    .collect();
            }
        }
        e
    }

    /// The task the fields describe, or T3's message for what is missing.
    fn input(&self) -> Result<TaskInput, String> {
        let prompt = self.prompt.text.trim();
        let Some(project) = self.project.clone() else {
            return Err(t!("Add a title, prompt, project, and model."));
        };
        if prompt.is_empty() || self.name.text.trim().is_empty() {
            return Err(t!("Add a title, prompt, project, and model."));
        }
        let schedule = match self.kind {
            0 => Schedule::FixedTime {
                time_of_day: self.time.text.trim().to_owned(),
                weekdays: if self.days.iter().all(|d| *d) {
                    vec![]
                } else {
                    (0..7u8).filter(|d| self.days[*d as usize]).collect()
                },
            },
            1 => {
                use chrono::TimeZone;
                let at =
                    chrono::NaiveDateTime::parse_from_str(self.once.text.trim(), "%Y-%m-%d %H:%M")
                        .map_err(|_| t!("Enter the run time as YYYY-MM-DD HH:MM."))?;
                let at = chrono::Local
                    .from_local_datetime(&at)
                    .earliest()
                    .ok_or_else(|| t!("That time does not exist here."))?;
                Schedule::Once {
                    run_at: at.to_rfc3339(),
                }
            }
            2 => {
                let minutes: u64 = self
                    .minutes
                    .text
                    .trim()
                    .parse()
                    .ok()
                    .filter(|m| *m >= 1)
                    .ok_or_else(|| t!("Enter an interval of at least one minute."))?;
                Schedule::Interval {
                    every_ms: minutes * 60_000,
                }
            }
            _ => {
                let number = |e: &TextEdit| e.text.trim().parse::<u32>().ok();
                let key = |e: &TextEdit| Some(e.text.trim().to_owned()).filter(|k| !k.is_empty());
                let dedupe = Dedupe {
                    replay_key: key(&self.replay),
                    coalesce_key: key(&self.coalesce),
                    coalesce_window_seconds: number(&self.window),
                };
                let mut filters = vec![];
                for (path, op, value) in &self.filters {
                    let path = path.text.trim();
                    if path.is_empty() {
                        continue;
                    }
                    let (op, value) = match op {
                        0 => (FilterOp::Equals, Some(serde_json::json!(value.text.trim()))),
                        1 => (
                            FilterOp::NotEquals,
                            Some(serde_json::json!(value.text.trim())),
                        ),
                        2 => (
                            FilterOp::StartsWith,
                            Some(serde_json::json!(value.text.trim())),
                        ),
                        3 => (
                            FilterOp::In,
                            Some(serde_json::json!(
                                value
                                    .text
                                    .split(',')
                                    .map(str::trim)
                                    .filter(|v| !v.is_empty())
                                    .collect::<Vec<_>>()
                            )),
                        ),
                        _ => (FilterOp::Exists, None),
                    };
                    filters.push(Filter {
                        path: path.to_owned(),
                        op,
                        value,
                    });
                }
                let signature = self.sign.then(|| Signature {
                    header: self.header.text.trim().to_owned(),
                    encoding: if self.hex {
                        SignatureEncoding::Hex
                    } else {
                        SignatureEncoding::Base64
                    },
                    prefix: self.prefix.text.trim().to_owned(),
                });
                if self.sign
                    && (self.header.text.trim().is_empty()
                        || (!self.has_secret && self.secret.text.trim().is_empty()))
                {
                    return Err(t!("Enter the signature header and secret."));
                }
                Schedule::Webhook(WebhookConfig {
                    signature,
                    max_delivery_age_minutes: number(&self.max_age),
                    dedupe: (dedupe != Dedupe::default()).then_some(dedupe),
                    filters,
                })
            }
        };
        let workspace = match self.workspace {
            0 => Workspace::Worktree {
                base_ref: Some(self.base_ref.text.trim().to_owned()).filter(|b| !b.is_empty()),
                start_from_origin: false,
            },
            1 => Workspace::Root,
            _ => {
                let path = self.checkout.text.trim();
                if path.is_empty() {
                    return Err(t!("Enter the path of the checkout to run in."));
                }
                Workspace::ExistingWorktree {
                    path: path.to_owned(),
                }
            }
        };
        let (mode, thread) = match self.destination {
            0 => (ThreadMode::NewThread, None),
            1 => (ThreadMode::Continue, self.bound.clone()),
            _ => (ThreadMode::FreshSession, self.bound.clone()),
        };
        Ok(TaskInput {
            id: self.id.clone(),
            title: Some(self.name.text.trim().to_owned()),
            prompt: Some(prompt.to_owned()),
            enabled: Some(self.enabled),
            schedule: Some(schedule),
            project_id: Some(project),
            thread_id: Some(thread),
            thread_mode: Some(mode),
            workspace: Some(workspace),
            provider: Some(self.provider),
            model: Some(self.model.clone()),
            permission_mode: None,
            send_mode: Some(if self.steer {
                SendMode::Auto
            } else {
                SendMode::Queue
            }),
            gate_script: Some(
                Some(self.gate.text.trim().to_owned()).filter(|script| !script.is_empty()),
            ),
            webhook_secret: Some(self.secret.text.trim().to_owned())
                .filter(|s| self.sign && !s.is_empty()),
            ..Default::default()
        })
    }
}

fn editor(state: &mut AppState) -> &mut ScheduleEditor {
    if state.schedule_editor.is_none() {
        state.schedule_editor = Some(ScheduleEditor::new(state));
    }
    state.schedule_editor.get_or_insert_with(|| unreachable!())
}

/// The Scheduled tasks page.
pub(crate) fn schedules_page(
    state: &AppState,
    kit: &Kit,
    section: impl Fn(&Kit, &str, &str, Vec<El>) -> El,
) -> El {
    let now = now_ms();
    let project = state.settings_project.clone();
    let tasks: Vec<ScheduledTask> = state
        .client
        .scheduled_tasks()
        .into_iter()
        .filter(|t| project.as_ref().is_none_or(|p| &t.project_id == p))
        .collect();
    let any = !tasks.is_empty() || !state.client.scheduled_tasks().is_empty();
    let mut rows: Vec<El> = tasks.iter().map(|t| task_row(state, t, now, kit)).collect();
    if tasks.is_empty() && any {
        rows.push(
            col()
                .w_full()
                .padding(16.0)
                .gap(4.0)
                .child(
                    text(t!("No scheduled tasks"))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base),
                )
                .child(
                    text(t!("No tasks match this project selection."))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                ),
        );
    } else if !any {
        rows.push(crate::empty_page::empty_state(
            kit,
            &icons::CALENDAR_CLOCK,
            &t!("No scheduled tasks yet"),
            &t!(
                "A task runs a prompt on a schedule, in a project checkout or a new worktree, and shows up in the sidebar as a thread when it runs."
            ),
        ));
    }
    rows.push(
        row().w_full().px(16.0).py(10.0).child(
            Button::new(jsx!("New task"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|state: &mut AppState| {
                    state.schedule_editor = Some(ScheduleEditor::new(state))
                })
                .build(kit)
                .key("schedule-new"),
        ),
    );
    let list = section(
        kit,
        &t!("Scheduled tasks"),
        &jsx!(
            "Run a prompt automatically on an interval, at a fixed time, once at a set date, or when a webhook is called."
        ),
        rows,
    );
    if any {
        return list;
    }
    col()
        .w_full()
        .gap(20.0)
        .child(list)
        .child(templates(kit))
        .child(run_tiles(kit))
}

/// T3's `ScheduledTaskTemplate`: a starting point offered while there are no tasks.
struct Template {
    id: &'static str,
    icon: &'static rune::Icon,
    badge: Msg,
    title: Msg,
    /// Shown translated; sent to the agent in English as the prompt.
    prompt: Msg,
}

const TEMPLATES: [Template; 3] = [
    Template {
        id: "dependency-check",
        icon: &icons::PACKAGE,
        badge: msg!("Daily at 02:00"),
        title: msg!("Nightly dependency check"),
        prompt: msg!("Update outdated dependencies and open a PR if tests pass."),
    },
    Template {
        id: "triage-issues",
        icon: &icons::INBOX,
        badge: msg!("Weekdays at 09:30"),
        title: msg!("Triage new issues"),
        prompt: msg!("Label and summarize issues opened since yesterday."),
    },
    Template {
        id: "flaky-tests",
        icon: &icons::FLASK_CONICAL,
        badge: msg!("Every 6 hours"),
        title: msg!("Watch flaky tests"),
        prompt: msg!("Rerun the flaky suite and report tests that failed twice."),
    },
];

impl ScheduleEditor {
    fn from_template(state: &AppState, t: &Template) -> Self {
        let mut e = Self::new(state);
        e.name = edit(&t.title.text());
        e.prompt = edit(t.prompt.source());
        match t.id {
            "dependency-check" => e.time = edit("02:00"),
            "triage-issues" => {
                e.time = edit("09:30");
                e.days = std::array::from_fn(|d| (1..=5).contains(&d));
            }
            _ => {
                e.kind = 2;
                e.minutes = edit("360");
            }
        }
        e
    }
}

fn templates(kit: &Kit) -> El {
    crate::empty_page::tiles(
        kit,
        &t!("Start from an example"),
        TEMPLATES
            .iter()
            .map(|t| {
                crate::empty_page::tile(
                    kit,
                    t.icon,
                    &t.title.text(),
                    &t.prompt.text(),
                    Some(
                        Badge::new(t.badge.text())
                            .variant(BadgeVariant::Subtle)
                            .build(kit),
                    ),
                    Some(
                        Button::new(jsx!("Use template"))
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(move |state: &mut AppState| {
                                state.schedule_editor =
                                    Some(ScheduleEditor::from_template(state, t));
                            })
                            .build(kit)
                            .child(glyph(&icons::ARROW_RIGHT_LONG, 12.0, kit.c.icon_muted))
                            .key(format!("schedule-template-{}", t.id)),
                    ),
                )
            })
            .collect(),
    )
}

fn run_tiles(kit: &Kit) -> El {
    let tile = |icon, title: String, description: String| {
        crate::empty_page::tile(kit, icon, &title, &description, None, None)
    };
    crate::empty_page::tiles(
        kit,
        &t!("How a run works"),
        vec![
            tile(
                &icons::ALARM_CLOCK,
                t!("On schedule"),
                t!("The task starts at its time as long as the environment is running."),
            ),
            tile(
                &icons::GIT_BRANCH,
                t!("In its workspace"),
                t!("A project checkout or a fresh worktree, with the model you chose."),
            ),
            tile(
                &icons::MESSAGE,
                t!("As a thread"),
                t!("It lands in the sidebar as a thread, like any other run."),
            ),
        ],
    )
}

fn task_row(state: &AppState, t: &ScheduledTask, now: Millis, kit: &Kit) -> El {
    let when = if let Some(blocked) = blocked_by_policy(state, t) {
        blocked
    } else if !t.enabled {
        t!("Paused")
    } else if matches!(t.schedule, Schedule::Webhook(_)) {
        t!("Listening")
    } else {
        t.next_run_at.map_or_else(
            || t!("Not scheduled"),
            |at| t!("Next run {time}", time = until(at, now)),
        )
    };
    let badge = match t.reported_status() {
        _ if t.is_queued() => Some((
            t!("Queued", context = "scheduled task run status"),
            kit.c.text_muted,
        )),
        RunStatus::Never => None,
        RunStatus::Running => Some((
            t!("Running", context = "scheduled task run status"),
            kit.c.info.fg,
        )),
        RunStatus::Succeeded => Some((t!("Succeeded"), kit.c.success.fg)),
        RunStatus::Failed => Some((
            t!("Failed", context = "scheduled task run status"),
            kit.c.danger.fg,
        )),
    };
    let (id, on) = (t.id.clone(), t.enabled);
    let menu_id = t.id.clone();
    let webhook = matches!(t.schedule, Schedule::Webhook(_));
    let thread = t.thread_id.as_ref().and_then(|id| {
        let summary = state.summary_of(id)?;
        Some((id.clone(), summary.thread.title.clone()))
    });
    col()
        .key(format!("schedule-{}", t.id))
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(3.0)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    text(t.title.clone())
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    Switch::new(on)
                        .web()
                        .label(t!("Enable {title}", title = t.title.clone()))
                        .hide_label()
                        .on_toggle(move |state: &mut AppState| state.toggle_schedule(&id, !on))
                        .build(kit)
                        .key(format!("schedule-switch-{}", t.id)),
                )
                .child(
                    row()
                        .key(format!("schedule-actions-{}", t.id))
                        .role("button")
                        .label(t!("Actions for {title}", title = t.title.clone()))
                        .focusable(true)
                        .padding(4.0)
                        .radius(kit.radius.sm)
                        .hover(kit.c.hover)
                        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                            let id = menu_id.clone();
                            let menu = rune::PopupMenu::new()
                                .item(rune::PopupItem::new("edit", jsx!("Edit")))
                                .item(if webhook {
                                    rune::PopupItem::new("deliveries", jsx!("Deliveries"))
                                } else {
                                    rune::PopupItem::new("run", jsx!("Run now"))
                                })
                                .separator()
                                .item(
                                    rune::PopupItem::new(
                                        "delete",
                                        jsx!("Delete", context = "verb, delete the scheduled task"),
                                    )
                                    .danger(),
                                );
                            state.show_menu(
                                tx,
                                menu,
                                format!("schedule-actions-{id}"),
                                move |state: &mut AppState, picked, _| {
                                    state.schedule_menu_pick(&id, picked);
                                },
                            );
                        })
                        .child(glyph(&icons::ELLIPSIS, 14.0, kit.c.icon_muted)),
                ),
        )
        .child(
            text(t.prompt.lines().take(2).collect::<Vec<_>>().join(" "))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .truncate(),
        )
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(
                    text(format!("{} \u{b7} {when}", schedule_label(&t.schedule)))
                        .font(kit.ty.small)
                        .color(kit.c.text_faint),
                )
                .children(badge.map(|(b, c)| text(b).font(kit.ty.small_medium).color(c)))
                .children(thread.map(|(id, title)| {
                    row()
                        .key(format!("schedule-thread-{}", t.id))
                        .role("link")
                        .focusable(true)
                        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                            state.close_settings();
                            state.select_thread(id.clone(), tx);
                        })
                        .child(
                            text(format!("\u{b7} {title}"))
                                .font(kit.ty.small)
                                .color(kit.c.info.fg),
                        )
                })),
        )
        .children(
            t.last_run_error
                .clone()
                .map(|e| text(e).font(kit.ty.small).color(kit.c.danger.fg).wrap()),
        )
}

/// T3's `DestinationThreadPicker`: choose the existing thread a task posts to, from a
/// searchable list of every thread; leaving it empty lets the first run start the thread.
fn thread_picker(state: &AppState, kit: &Kit, e: &ScheduleEditor, current: Option<&str>) -> El {
    let shown = current.map_or_else(|| t!("Start a thread on the first run"), str::to_owned);
    let trigger = row()
        .key("schedule-thread")
        .role("button")
        .label(t!("Destination thread"))
        .focusable(true)
        .w_full()
        .h(tap(30.0))
        .px(10.0)
        .gap(6.0)
        .center_y()
        .select_box(kit)
        .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
            let e = editor(state);
            e.thread_open = !e.thread_open;
            if e.thread_open {
                tx.focus_when_shown("schedule-thread-search", false);
            }
        })
        .child(
            text(shown)
                .font(kit.ty.ui)
                .color(kit.c.text_base)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .child(rune::icon(&icons::CHEVRON_DOWN, 12.0).color(kit.c.icon_faint));
    let mut out = col().w_full().gap(6.0).child(trigger);
    if !e.thread_open {
        return out;
    }
    let words = ochre_wire::search_fold::fold_search(e.thread_search.text.trim());
    let mut list = col()
        .key("schedule-thread-list")
        .w_full()
        .max_h(180.0)
        .scroll(rune::ScrollSpec::default());
    let mut any = false;
    for summary in state.threads.iter().filter(|s| crate::sidebar::listed(s)) {
        let project = state
            .projects
            .iter()
            .find(|p| p.id == summary.thread.project_id)
            .map_or("", |p| p.name.as_str());
        let title = summary.thread.title.clone();
        if !words.is_empty()
            && !ochre_wire::search_fold::fold_search(&title).contains(&words)
            && !ochre_wire::search_fold::fold_search(project).contains(&words)
        {
            continue;
        }
        any = true;
        let (id, project_id) = (summary.thread.id.clone(), summary.thread.project_id.clone());
        let picked = e.bound.as_ref() == Some(&summary.thread.id);
        list = list.child(
            row()
                .key(format!("schedule-thread-{}", summary.thread.id))
                .role("button")
                .label(title.clone())
                .focusable(true)
                .w_full()
                .min_h(tap(30.0))
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| {
                    let e = editor(state);
                    e.bound = Some(id.clone());
                    e.project = Some(project_id.clone());
                    e.thread_open = false;
                })
                .child(
                    text(title)
                        .font(kit.ty.ui)
                        .color(kit.c.text_base)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    text(project.to_owned())
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                )
                .children(
                    picked.then(|| crate::view::glyph(&icons::CHECK, 14.0, kit.c.icon_muted)),
                ),
        );
    }
    if !any {
        list = list.child(
            text(t!("No threads found."))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .py(6.0),
        );
    }
    if e.bound.is_some() {
        list = list.child(
            row()
                .key("schedule-thread-clear")
                .role("button")
                .label(t!("Start a thread on the first run"))
                .focusable(true)
                .w_full()
                .min_h(tap(30.0))
                .px(8.0)
                .center_y()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(|state: &mut AppState| {
                    let e = editor(state);
                    e.bound = None;
                    e.thread_open = false;
                })
                .child(
                    text(t!("Start a thread on the first run"))
                        .font(kit.ty.ui)
                        .color(kit.c.text_muted),
                ),
        );
    }
    let _ = state;
    out = out
        .child(
            TextInput::new(&e.thread_search)
                .label(t!("Search all threads…"))
                .placeholder(t!("Search all threads…"))
                .width(None)
                .on_edit(|state: &mut AppState| &mut editor(state).thread_search)
                .build(kit)
                .key("schedule-thread-search"),
        )
        .child(list);
    out
}

fn field(label: &str, kit: &Kit) -> El {
    text(label.to_owned())
        .font(kit.ty.small_medium)
        .color(kit.c.text_base)
}

fn help(t: &str, kit: &Kit) -> El {
    text(t.to_owned())
        .font(kit.ty.small)
        .color(kit.c.text_muted)
        .wrap()
}

/// T3's `ScheduledTaskEditorDialog`.
pub(crate) fn editor_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(e) = &state.schedule_editor else {
        return;
    };
    let input = |edit: &TextEdit,
                 label: &str,
                 placeholder: &str,
                 key: &str,
                 get: fn(&mut ScheduleEditor) -> &mut TextEdit| {
        TextInput::new(edit)
            .label(label.to_owned())
            .placeholder(placeholder.to_owned())
            .width(None)
            .on_edit(move |state: &mut AppState| get(editor(state)))
            .build(kit)
            .key(key.to_owned())
    };
    let project_name = e
        .project
        .as_ref()
        .and_then(|p| state.projects.iter().find(|x| &x.id == p))
        .map_or_else(|| t!("Select a project"), |p| p.name.clone());
    let projects: Vec<(String, String)> = state
        .projects
        .iter()
        .filter(|p| p.archived_at.is_none())
        .map(|p| (p.id.to_string(), p.name.clone()))
        .collect();
    let current = e
        .project
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    let project_picker = row()
        .key("schedule-project")
        .role("button")
        .label(t!("Project"))
        .focusable(true)
        .h(tap(30.0))
        .px(10.0)
        .gap(6.0)
        .center_y()
        .select_box(kit)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            let items: Vec<(String, String)> = projects.clone();
            state.show_menu(
                tx,
                rune::PopupMenu::picker(items, &current),
                "schedule-project",
                |state: &mut AppState, picked, _| {
                    if let Some(id) = picked {
                        let e = editor(state);
                        e.project = Some(ProjectId::from(id));
                        e.bound = None;
                    }
                },
            );
        })
        .child(text(project_name).font(kit.ty.ui).color(kit.c.text_base))
        .child(rune::icon(&icons::CHEVRON_DOWN, 12.0).color(kit.c.icon_faint));
    let model_name = e.model.clone().map_or_else(
        || t!("Default model"),
        |slug| {
            state
                .client
                .models_for(e.provider, None)
                .into_iter()
                .find(|m| m.slug == slug)
                .map_or(slug, |m| m.name)
        },
    );
    let provider = e.provider;
    let client = state.client.clone();
    let model_picker = row()
        .key("schedule-model")
        .role("button")
        .label(t!("Model"))
        .focusable(true)
        .h(tap(30.0))
        .px(10.0)
        .gap(6.0)
        .center_y()
        .select_box(kit)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            let mut items: Vec<(String, String)> = vec![("default".into(), t!("Default model"))];
            for kind in ProviderKind::SUPPORTED {
                for m in client
                    .models_for(kind, None)
                    .into_iter()
                    .filter(|m| m.current)
                {
                    items.push((
                        format!(
                            "{}|{}",
                            serde_json::to_value(kind)
                                .ok()
                                .and_then(|v| v.as_str().map(str::to_owned))
                                .unwrap_or_default(),
                            m.slug
                        ),
                        m.name,
                    ));
                }
            }
            let _ = provider;
            state.show_menu(
                tx,
                rune::PopupMenu::picker(items, ""),
                "schedule-model",
                |state: &mut AppState, picked, _| {
                    let Some(picked) = picked else { return };
                    let e = editor(state);
                    if picked == "default" {
                        e.model = None;
                    } else if let Some((kind, slug)) = picked.split_once('|')
                        && let Ok(kind) = serde_json::from_value(serde_json::json!(kind))
                    {
                        e.provider = kind;
                        e.model = Some(slug.to_owned());
                    }
                },
            );
        })
        .child(
            rune::icon(crate::model_picker::provider_icon(e.provider).0, 14.0)
                .color(crate::model_picker::provider_icon(e.provider).1),
        )
        .child(text(model_name).font(kit.ty.ui).color(kit.c.text_base))
        .child(rune::icon(&icons::CHEVRON_DOWN, 12.0).color(kit.c.icon_faint));

    let mut body = col().w_full().px(16.0).gap(8.0);
    body = body
        .child(field(&t!("Name"), kit))
        .child(input(
            &e.name,
            &t!("Name"),
            &t!("e.g. Check for Sentry issues"),
            "schedule-name",
            |e| &mut e.name,
        ))
        .child(field(&t!("Project"), kit))
        .child(project_picker)
        .child(field(&t!("Workspace"), kit))
        .child(
            SegmentedControl::new(
                &[
                    jsx!("Create a new worktree").as_str(),
                    jsx!("Use the project checkout").as_str(),
                    jsx!("Use a specific checkout").as_str(),
                ],
                Some(e.workspace),
            )
            .label(t!("Workspace"))
            .fit()
            .on_pick(|state: &mut AppState, i, _| editor(state).workspace = i)
            .build(kit),
        );
    if e.workspace == 0 {
        body = body.child(field(&t!("Base branch"), kit)).child(input(
            &e.base_ref,
            &t!("Base branch"),
            "main",
            "schedule-base",
            |e| &mut e.base_ref,
        ));
    } else if e.workspace == 2 {
        body = body.child(field(&t!("Checkout path"), kit)).child(input(
            &e.checkout,
            &t!("Checkout path"),
            "/path/to/checkout",
            "schedule-checkout",
            |e| &mut e.checkout,
        ));
    }
    let bound_title = e
        .bound
        .as_ref()
        .and_then(|b| Some(state.summary_of(b)?.thread.title.clone()));
    let destination_help = match (e.destination, &bound_title) {
        (0, _) => t!("Each run starts a new thread with the workspace and model below."),
        (1, None) => t!(
            "The first run starts a thread with the workspace and model below. Later runs continue that conversation."
        ),
        (1, Some(title)) => t!(
            "Each run continues “{title}”, in its workspace and with its current model.",
            title = title.clone()
        ),
        (_, None) => t!(
            "The first run starts a thread with the workspace and model below. Later runs post there, each in a fresh session without earlier runs' context."
        ),
        (_, Some(title)) => t!(
            "Each run starts a fresh session in “{title}”, without earlier runs' context.",
            title = title.clone()
        ),
    };
    body = body
        .child(field(&t!("Destination"), kit))
        .child(
            SegmentedControl::new(
                &[
                    t!("New thread each run").as_str(),
                    t!("One thread").as_str(),
                    t!("One thread, fresh sessions").as_str(),
                ],
                Some(e.destination),
            )
            .label(t!("Destination"))
            .fit()
            .on_pick(|state: &mut AppState, i, _| editor(state).destination = i)
            .build(kit),
        )
        .child(help(&destination_help, kit))
        .children(
            (e.destination != 0).then(|| thread_picker(state, kit, e, bound_title.as_deref())),
        )
        .children(
            (e.destination != 0)
                .then(|| help(&jsx!("Deleting the thread also deletes this task."), kit)),
        )
        .children((e.destination == 1).then(|| {
            col()
                .w_full()
                .gap(8.0)
                .child(field(
                    &t!("Delivery", context = "how a scheduled task sends its prompt"),
                    kit,
                ))
                .child(crate::settings_view::menu_select(
                    kit,
                    "schedule-delivery",
                    &t!("Delivery", context = "how a scheduled task sends its prompt"),
                    &[
                        (
                            "queue",
                            t!("Queue", context = "scheduled task delivery mode").as_str(),
                        ),
                        (
                            "auto",
                            t!("Steer or start", context = "scheduled task delivery mode").as_str(),
                        ),
                    ],
                    if e.steer { "auto" } else { "queue" },
                    |state, id| editor(state).steer = id == "auto",
                ))
                .child(help(
                    &if e.steer {
                        t!(
                            "Steers the current turn when it can take new input. Otherwise works like Queue, which starts a new turn when the thread is idle."
                        )
                    } else {
                        t!("Waits for the current turn to finish, then starts a new turn.")
                    },
                    kit,
                ))
        }))
        .child(field(&t!("Prompt"), kit))
        .child(
            TextArea::new(&e.prompt)
                .label(t!("Prompt"))
                .placeholder(t!("What should the agent do each time this runs?"))
                .width(None)
                .auto_grow(3, 8)
                .on_edit(|state: &mut AppState| &mut editor(state).prompt)
                .build(kit)
                .key("schedule-prompt"),
        )
        .child(field(&t!("Model"), kit))
        .child(model_picker)
        .child(field(&jsx!("Schedule"), kit))
        .child(
            SegmentedControl::new(
                &[
                    jsx!("At a time").as_str(),
                    jsx!("Once").as_str(),
                    jsx!("Every interval").as_str(),
                    jsx!("On webhook").as_str(),
                ],
                Some(e.kind),
            )
            .label(t!("Schedule type"))
            .fit()
            .on_pick(|state: &mut AppState, i, _| {
                let e = editor(state);
                e.kind = i;
                if i == 3 && e.prompt.text.trim().is_empty() {
                    e.prompt = edit(DEFAULT_PROMPT);
                }
            })
            .build(kit),
        );
    match e.kind {
        0 => {
            let mut days = row()
                .gap(4.0)
                .center_y()
                .child(
                    text(jsx!(
                        "on",
                        context = "between the run time and the weekday buttons, as in Run at 9:00 on Mon Wed"
                    ))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
                );
            for d in SHOWN_DAYS {
                let on = e.days[d];
                let day = Button::new(day_name(d)).control_size(ControlSize::Small);
                let day = if on {
                    day
                } else {
                    day.variant(ButtonVariant::Outline)
                };
                days = days.child(
                    day.on_press(move |state: &mut AppState| {
                        let e = editor(state);
                        // At least one day stays picked.
                        if !e.days[d] || e.days.iter().filter(|x| **x).count() > 1 {
                            e.days[d] = !e.days[d];
                        }
                    })
                    .build(kit)
                    .key(format!("schedule-day-{d}")),
                );
            }
            body = body
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(field(&jsx!("Run at"), kit))
                        .child(text(zone()).font(kit.ty.small).color(kit.c.text_muted)),
                )
                .child(input(
                    &e.time,
                    &jsx!("Run at"),
                    "09:00",
                    "schedule-time",
                    |e| &mut e.time,
                ))
                .child(days);
        }
        1 => {
            body = body.child(field(&jsx!("Run on"), kit)).child(input(
                &e.once,
                &t!("Run on"),
                "2026-12-01 09:00",
                "schedule-once",
                |e| &mut e.once,
            ));
        }
        2 => {
            body = body.child(field(&jsx!("Run every"), kit)).child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(input(
                        &e.minutes,
                        &jsx!("Run every"),
                        "60",
                        "schedule-minutes",
                        |e| &mut e.minutes,
                    ))
                    .child(
                        text(t!(
                            "{count, plural, one {minute} other {minutes}}",
                            count = e.minutes.text.trim().parse::<u64>().unwrap_or(60)
                        ))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                    ),
            );
        }
        _ => body = webhook_fields(state, e, body, kit),
    }
    if e.kind != 3 {
        body = body
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(field(&t!("Gate script"), kit))
                    .child(help(&t!("optional"), kit)),
            )
            .child(input(
                &e.gate,
                &t!("Gate script"),
                "test -n \"$(git status --porcelain)\"",
                "schedule-gate",
                |e| &mut e.gate,
            ))
            .child(help(
                &jsx!("Runs before each scheduled run. The agent starts only if it exits 0."),
                kit,
            ));
    }
    body = body
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .child(field(&jsx!("Enabled"), kit))
                        .child(help(
                            &jsx!("Disabled tasks stay saved but do not run."),
                            kit,
                        )),
                )
                .child(
                    Switch::new(e.enabled)
                        .web()
                        .label(jsx!("Enabled"))
                        .hide_label()
                        .on_toggle(|state: &mut AppState| {
                            let e = editor(state);
                            e.enabled = !e.enabled;
                        })
                        .build(kit)
                        .key("schedule-enabled"),
                ),
        )
        .children(e.error.clone().map(|error| {
            text(error)
                .key("schedule-error")
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap()
        }));
    let footer = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.schedule_editor = None)
                .build(kit),
        )
        .child(
            Button::new(if e.id.is_some() {
                t!("Save task")
            } else {
                t!("Create task")
            })
            .on_press(|state: &mut AppState| state.save_schedule())
            .build(kit)
            .key("schedule-save"),
        );
    Dialog::new(
        "schedule-editor",
        if e.id.is_some() {
            t!("Edit task")
        } else {
            t!("New task")
        },
    )
        .description(jsx!("Run a prompt automatically on an interval, at a fixed time, once at a set date, or when a webhook is called."))
        .width(660.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.schedule_editor = None)
        .child(col().w_full().max_h(560.0).scroll(rune::ScrollSpec::default()).child(body))
        .child(footer)
        .build(kit, overlays);
}

fn webhook_fields(state: &AppState, e: &ScheduleEditor, mut body: El, kit: &Kit) -> El {
    let input = |edit: &TextEdit,
                 label: &str,
                 placeholder: &str,
                 key: &str,
                 get: fn(&mut ScheduleEditor) -> &mut TextEdit| {
        TextInput::new(edit)
            .label(label.to_owned())
            .placeholder(placeholder.to_owned())
            .width(None)
            .on_edit(move |state: &mut AppState| get(editor(state)))
            .build(kit)
            .key(key.to_owned())
    };
    let path =
        e.id.as_ref()
            .and_then(|id| state.client.scheduled_task(id))
            .and_then(|t| {
                t.webhook_token
                    .map(|tok| format!("/api/hooks/{}/{tok}", t.id))
            });
    body = body.child(field(&t!("Webhook URL"), kit));
    body = match path {
        None => body.child(help(&jsx!("The URL appears after you save."), kit)),
        Some(path) => {
            let port = state.client.host_info().mcp_port;
            let url = format!("http://127.0.0.1:{port}{path}");
            let (copy, id) = (url.clone(), e.id.clone().unwrap_or_default());
            body.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(text(url).font(kit.ty.mono).color(kit.c.text_base).grow(1.0).shrink().min_w(0.0).truncate())
                    .child(
                        Button::new(if e.copied { t!("Copied") } else { t!("Copy") })
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                                tx.copy(copy.clone());
                                editor(state).copied = true;
                            })
                            .build(kit)
                            .key("schedule-copy-url"),
                    )
                    .child(
                        Button::new(jsx!("Rotate"))
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(move |state: &mut AppState| state.schedule_confirm = Some(("rotate".into(), id.clone())))
                            .build(kit)
                            .key("schedule-rotate"),
                    ),
            )
            .child(help(&t!("Ochre listens on this machine only; reach it from elsewhere through a tunnel you run."), kit))
        }
    };
    body = body
        .child(help(&jsx!("Each request runs the prompt. Use {{body.path}}, {{headers.name}}, {{query.name}}, {{body}} or {{request}} in the prompt; only what it names reaches the agent."), kit))
        .child(field(&t!("Skip requests older than"), kit))
        .child(input(&e.max_age, &t!("Skip requests older than"), &t!("Run every request"), "schedule-max-age", |e| &mut e.max_age))
        .child(help(&t!("minutes, optional"), kit))
        .child(field(&t!("Duplicate request key"), kit))
        .child(input(&e.replay, &t!("Duplicate request key"), "{{headers.delivery-id}}", "schedule-replay", |e| &mut e.replay))
        .child(help(&jsx!("Requests with the same key run only once within 7 days."), kit))
        .child(field(&t!("Coalesce key"), kit))
        .child(input(&e.coalesce, &t!("Coalesce key"), "{{body.id}}", "schedule-coalesce", |e| &mut e.coalesce))
        .child(field(&t!("Coalesce window"), kit))
        .child(input(&e.window, &t!("Coalesce window"), "120", "schedule-window", |e| &mut e.window))
        .child(help(&jsx!("Coalescing runs the latest payload once when the window from the first delivery closes. Empty keys run normally."), kit))
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(col().grow(1.0).child(field(&jsx!("Require signature"), kit)).child(help(&jsx!("Reject requests without a valid HMAC-SHA256 signature of the body."), kit)))
                .child(
                    Switch::new(e.sign)
                        .web()
                        .label(jsx!("Require signature"))
                        .hide_label()
                        .on_toggle(|state: &mut AppState| {
                            let e = editor(state);
                            e.sign = !e.sign;
                        })
                        .build(kit)
                        .key("schedule-sign"),
                ),
        );
    if e.sign {
        body = body
            .child(field(&t!("Header"), kit))
            .child(input(
                &e.header,
                &t!("Header"),
                "X-Hub-Signature-256",
                "schedule-header",
                |e| &mut e.header,
            ))
            .child(field(&t!("Prefix"), kit))
            .child(input(
                &e.prefix,
                &t!("Prefix"),
                &t!("None"),
                "schedule-prefix",
                |e| &mut e.prefix,
            ))
            .child(field(&t!("Encoding"), kit))
            .child(
                SegmentedControl::new(&["Hex", "Base64"], Some(usize::from(!e.hex)))
                    .label(t!("Encoding"))
                    .fit()
                    .on_pick(|state: &mut AppState, i, _| editor(state).hex = i == 0)
                    .build(kit),
            )
            .child(field(&t!("Secret"), kit))
            .child(
                TextInput::new(&e.secret)
                    .label(t!("Secret"))
                    .placeholder(if e.has_secret {
                        t!("Unchanged")
                    } else {
                        t!("Shared secret")
                    })
                    .width(None)
                    .secure()
                    .on_edit(|state: &mut AppState| &mut editor(state).secret)
                    .build(kit)
                    .key("schedule-secret"),
            );
    }
    body = body
        .child(field(&jsx!("Filters"), kit))
        .child(help(&jsx!("Run only when every filter matches. Other requests are logged as filtered. Separate \u{201c}is one of\u{201d} values with commas; a value can't contain a comma."), kit));
    let filter_ops: Vec<String> = FILTER_OPS.iter().map(Msg::text).collect();
    let filter_ops: Vec<&str> = filter_ops.iter().map(String::as_str).collect();
    for (i, (path, op, value)) in e.filters.iter().enumerate() {
        body = body.child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    TextInput::new(path)
                        .label(t!("Filter {number} path", number = i + 1))
                        .placeholder("body.action")
                        .width(Some(160.0))
                        .on_edit(move |state: &mut AppState| &mut editor(state).filters[i].0)
                        .build(kit),
                )
                .child(
                    SegmentedControl::new(&filter_ops, Some(*op))
                        .label(t!("Filter {number} test", number = i + 1))
                        .fit()
                        .on_pick(move |state: &mut AppState, o, _| editor(state).filters[i].1 = o)
                        .build(kit),
                )
                .children((*op != 4).then(|| {
                    TextInput::new(value)
                        .label(t!("Filter {number} value", number = i + 1))
                        .placeholder(if *op == 3 {
                            "opened, reopened"
                        } else {
                            "opened"
                        })
                        .width(Some(140.0))
                        .on_edit(move |state: &mut AppState| &mut editor(state).filters[i].2)
                        .build(kit)
                }))
                .child(
                    Button::new(t!("Remove filter {number}", number = i + 1))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |state: &mut AppState| {
                            editor(state).filters.remove(i);
                        })
                        .build(kit),
                ),
        );
    }
    body.child(
        row().child(
            Button::new(jsx!("Add filter"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|state: &mut AppState| {
                    editor(state)
                        .filters
                        .push((TextEdit::default(), 0, TextEdit::default()))
                })
                .build(kit)
                .key("schedule-add-filter"),
        ),
    )
}

/// T3's delete and rotate confirmations, and the Deliveries dialog.
pub(crate) fn other_dialogs(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    if let Some((what, id)) = &state.schedule_confirm {
        let title = state
            .client
            .scheduled_task(id)
            .map(|t| t.title)
            .unwrap_or_default();
        let (heading, detail, button) = if what == "rotate" {
            (
                t!("Rotate this webhook URL?"),
                t!("The current URL stops working."),
                jsx!("Rotate"),
            )
        } else {
            (
                t!("Delete \"{title}\"?", title = title.clone()),
                t!("This cannot be undone."),
                jsx!("Delete", context = "verb, delete the scheduled task"),
            )
        };
        let (what, id) = (what.clone(), id.clone());
        Dialog::new("schedule-confirm", heading)
            .description(detail)
            .width(420.0)
            .fit()
            .open(true)
            .on_close(|state: &mut AppState| state.schedule_confirm = None)
            .child(
                row()
                    .w_full()
                    .padding(16.0)
                    .gap(8.0)
                    .justify_end()
                    .child(
                        Button::new(jsx!("Cancel"))
                            .variant(ButtonVariant::Outline)
                            .on_press(|state: &mut AppState| state.schedule_confirm = None)
                            .build(kit),
                    )
                    .child(
                        Button::new(button)
                            .variant(ButtonVariant::Danger)
                            .on_press(move |state: &mut AppState| {
                                state.confirm_schedule(&what, &id)
                            })
                            .build(kit)
                            .key("schedule-confirm"),
                    ),
            )
            .build(kit, overlays);
    }
    let Some((task, picked)) = &state.schedule_deliveries else {
        return;
    };
    let title = state
        .client
        .scheduled_task(task)
        .map(|t| t.title)
        .unwrap_or_default();
    let deliveries = &state.schedule_delivery_log;
    let now = now_ms();
    let label = |o: &str| match o {
        "accepted" => t!("Ran", context = "webhook delivery outcome"),
        "dispatch_failed" => t!("Run failed"),
        "duplicate" => t!("Duplicate", context = "webhook delivery outcome"),
        "coalesced" => t!("Coalesced"),
        "filtered" => t!("Filtered", context = "webhook delivery outcome"),
        "rejected_signature" => t!("Bad signature"),
        "disabled" => t!("Task paused"),
        "rate_limited" => t!("Rate limited"),
        "expired" => t!("Too old"),
        other => other.to_owned(),
    };
    let mut body = col().w_full().px(16.0).gap(6.0);
    match picked
        .as_ref()
        .and_then(|p| deliveries.iter().find(|d| &d.id == p))
    {
        Some(d) => {
            let block = |heading: &str, content: String| {
                col().w_full().gap(4.0).child(field(heading, kit)).child(
                    text(content)
                        .font(kit.ty.mono)
                        .color(kit.c.text_base)
                        .wrap(),
                )
            };
            body = body
                .child(
                    row()
                        .gap(8.0)
                        .child(
                            text(label(&d.outcome))
                                .font(kit.ty.small_medium)
                                .color(kit.c.text_base),
                        )
                        .child(
                            text(format!(
                                "{} \u{b7} {}",
                                d.method,
                                crate::diff_sources::relative_ms(d.received_at, now)
                            ))
                            .font(kit.ty.small)
                            .color(kit.c.text_muted),
                        ),
                )
                .child(match &d.prompt {
                    Some(p) => block(&t!("Prompt sent to the agent"), p.clone()),
                    None => help(&t!("No run was started."), kit),
                })
                .children((!d.missing_fields.is_empty()).then(|| {
                    help(
                        &t!(
                            "Empty placeholders: {fields}",
                            fields = d.missing_fields.join(", ")
                        ),
                        kit,
                    )
                }))
                .child(block(
                    &t!("Headers"),
                    serde_json::to_string_pretty(&d.headers).unwrap_or_default(),
                ))
                .child(block(
                    &t!("Query"),
                    serde_json::to_string_pretty(&d.query).unwrap_or_default(),
                ))
                .child(block(
                    &if d.truncated {
                        t!("Body (truncated)")
                    } else {
                        t!("Body")
                    },
                    if d.body.is_empty() {
                        t!("(empty)")
                    } else {
                        d.body.clone()
                    },
                ))
                .children(
                    d.signature_verified
                        .then(|| help(&jsx!("Signature verified"), kit)),
                );
        }
        None if deliveries.is_empty() => body = body.child(help(&jsx!("No requests yet."), kit)),
        None => {
            for d in deliveries {
                let (task_id, id) = (task.clone(), d.id.clone());
                body = body.child(
                    row()
                        .key(format!("delivery-{}", d.id))
                        .role("button")
                        .focusable(true)
                        .w_full()
                        .py(4.0)
                        .gap(8.0)
                        .center_y()
                        .hover(kit.c.hover)
                        .on_press(move |state: &mut AppState| {
                            state.schedule_deliveries = Some((task_id.clone(), Some(id.clone())))
                        })
                        .child(
                            text(label(&d.outcome))
                                .font(kit.ty.small_medium)
                                .color(kit.c.text_base),
                        )
                        .child(
                            text(d.method.clone())
                                .font(kit.ty.small)
                                .color(kit.c.text_muted),
                        )
                        .child(
                            text(crate::diff_sources::relative_ms(d.received_at, now))
                                .font(kit.ty.small)
                                .color(kit.c.text_faint),
                        )
                        .children(d.error.clone().map(|e| {
                            text(e)
                                .font(kit.ty.small)
                                .color(kit.c.text_muted)
                                .truncate()
                        })),
                );
            }
        }
    }
    let back = task.clone();
    let footer = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .children(picked.is_some().then(|| {
            Button::new(jsx!("Back"))
                .variant(ButtonVariant::Outline)
                .on_press(move |state: &mut AppState| {
                    state.schedule_deliveries = Some((back.clone(), None))
                })
                .build(kit)
        }))
        .child(
            Button::new(jsx!("Done"))
                .on_press(|state: &mut AppState| state.schedule_deliveries = None)
                .build(kit)
                .key("deliveries-done"),
        );
    Dialog::new(
        "schedule-deliveries",
        t!("Deliveries · {title}", title = title.clone()),
    )
    .description(jsx!("Recent requests to this task's webhook URL."))
    .width(560.0)
    .fit()
    .open(true)
    .on_close(|state: &mut AppState| state.schedule_deliveries = None)
    .child(
        col()
            .w_full()
            .max_h(480.0)
            .scroll(rune::ScrollSpec::default())
            .child(body),
    )
    .child(footer)
    .build(kit, overlays);
}

/// T3's "Automation" row: a scheduled run's message, folded, named after its task.
pub(crate) fn automation_row(
    item_id: &str,
    prompt: &str,
    task_id: &str,
    state: &AppState,
    kit: &Kit,
) -> El {
    let key = format!("automation-{item_id}");
    let open = state.expanded.contains(&key);
    let title = state
        .client
        .scheduled_task(task_id)
        .map(|t| t.title)
        .unwrap_or_else(|| prompt.lines().next().unwrap_or_default().to_owned());
    let toggle = key.clone();
    let task = task_id.to_owned();
    col()
        .key(item_id.to_owned())
        .w_full()
        .gap(6.0)
        .child(
            row()
                .key(format!("automation-toggle-{item_id}"))
                .role("button")
                .label(t!("Automation"))
                .focusable(true)
                .gap(6.0)
                .center_y()
                .on_press(move |state: &mut AppState| {
                    if !state.expanded.remove(&toggle) {
                        state.expanded.insert(toggle.clone());
                    }
                })
                .child(glyph(&icons::CLOCK, 13.0, kit.c.icon_muted))
                .child(
                    text(t!("Automation"))
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_muted),
                )
                .child(
                    text(title)
                        .font(kit.ty.small)
                        .color(kit.c.text_base)
                        .truncate(),
                )
                .child(glyph(
                    if open {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    12.0,
                    kit.c.icon_faint,
                )),
        )
        .children(open.then(|| {
            col()
                .w_full()
                .gap(6.0)
                .padding(10.0)
                .radius(kit.radius.md)
                .fill(kit.c.layer_01.alpha(0.7))
                .child(
                    col()
                        .w_full()
                        .max_h(96.0)
                        .scroll(rune::ScrollSpec::default())
                        .child(
                            text(prompt.to_owned())
                                .font(kit.ty.small)
                                .color(kit.c.text_base)
                                .wrap(),
                        ),
                )
                .child(
                    row()
                        .key(format!("automation-open-{item_id}"))
                        .role("link")
                        .focusable(true)
                        .on_press(move |state: &mut AppState| state.open_automation(&task))
                        .child(
                            text(jsx!("Open automation"))
                                .font(kit.ty.small)
                                .color(kit.c.info.fg),
                        ),
                )
        }))
}

impl AppState {
    pub(crate) fn toggle_schedule(&mut self, id: &str, on: bool) {
        let params = EnableParams {
            id: id.to_owned(),
            enabled: on,
        };
        self.engine_then::<method::ScheduledTaskEnable>(params, true, |state, result| {
            if let Err(e) = result {
                state.toast(
                    t!("Could not update scheduled task"),
                    Some(e),
                    true,
                    ochre_wire::source_control::Cta::None,
                );
            }
        });
    }

    pub(crate) fn schedule_menu_pick(&mut self, id: &str, picked: Option<&str>) {
        match picked {
            Some("edit") => {
                if let Some(t) = self.client.scheduled_task(id) {
                    self.open_schedule_editor(&t);
                }
            }
            Some("deliveries") => {
                self.schedule_deliveries = Some((id.to_owned(), None));
                self.load_deliveries();
            }
            Some("run") => {
                let (client, id) = (self.client.clone(), id.to_owned());
                self.spawn_message(async move {
                    match client
                        .call::<method::ScheduledTaskRun>(IdParams { id })
                        .await
                    {
                        Ok(_) => crate::app::Incoming::Done,
                        Err(e) => crate::app::Incoming::Toast {
                            title: t!("Could not update scheduled task"),
                            description: Some(engine_text(&e)),
                        },
                    }
                });
            }
            Some("delete") => self.schedule_confirm = Some(("delete".into(), id.to_owned())),
            _ => {}
        }
    }

    pub(crate) fn confirm_schedule(&mut self, what: &str, id: &str) {
        self.schedule_confirm = None;
        let id = IdParams { id: id.to_owned() };
        let failed = |state: &mut AppState, error: String| {
            state.toast(
                t!("Could not update scheduled task"),
                Some(error),
                true,
                ochre_wire::source_control::Cta::None,
            );
        };
        if what == "rotate" {
            self.engine_then::<method::ScheduledWebhookRotate>(id, true, move |state, result| {
                if let Err(e) = result {
                    failed(state, e);
                }
            });
        } else {
            self.engine_then::<method::ScheduledTaskDelete>(id, true, move |state, result| {
                if let Err(e) = result {
                    failed(state, e);
                }
            });
        }
    }

    pub(crate) fn save_schedule(&mut self) {
        let Some(e) = &self.schedule_editor else {
            return;
        };
        let input = match e.input() {
            Ok(input) => input,
            Err(error) => {
                if let Some(e) = &mut self.schedule_editor {
                    e.error = Some(error);
                }
                return;
            }
        };
        self.engine_then::<method::ScheduledTaskUpsert>(
            input,
            true,
            |state, result| match result {
                Ok(_) => state.schedule_editor = None,
                Err(error) => {
                    if let Some(e) = &mut state.schedule_editor {
                        e.error = Some(error);
                    }
                }
            },
        );
    }

    /// "Open automation": the task's editor on the Scheduled tasks page.
    pub(crate) fn open_automation(&mut self, task: &str) {
        if let Some(i) = crate::settings_view::PAGES
            .iter()
            .position(|p| *p == "Scheduled tasks")
        {
            self.open_settings();
            self.settings_page = i;
        }
        if let Some(t) = self.client.scheduled_task(task) {
            self.open_schedule_editor(&t);
        }
    }

    /// Opens a task's editor; a webhook task's secret is shown as saved once the host says so.
    fn open_schedule_editor(&mut self, task: &ochre_wire::scheduled::ScheduledTask) {
        self.schedule_editor = Some(ScheduleEditor::from_task(self, task));
        if matches!(task.schedule, Schedule::Webhook(_)) {
            let id = task.id.clone();
            self.engine_then::<method::ScheduledWebhookHasSecret>(
                IdParams { id: id.clone() },
                false,
                move |state, has| {
                    if let Some(e) = state
                        .schedule_editor
                        .as_mut()
                        .filter(|e| e.id.as_deref() == Some(id.as_str()))
                    {
                        e.has_secret = has.is_ok_and(|p| p.present);
                    }
                },
            );
        }
    }

    /// Reads the open task's webhook deliveries again.
    pub(crate) fn load_deliveries(&mut self) {
        let Some((task, _)) = self.schedule_deliveries.as_ref() else {
            self.schedule_delivery_log = Default::default();
            return;
        };
        let task = task.clone();
        self.engine_then::<method::ScheduledWebhookDeliveries>(
            IdParams { id: task.clone() },
            false,
            move |state, log| {
                let still_open = state
                    .schedule_deliveries
                    .as_ref()
                    .is_some_and(|(open, _)| *open == task);
                if still_open {
                    state.schedule_delivery_log = log.unwrap_or_default();
                }
            },
        );
    }
}

/// Why the managed policy keeps a task from running, in T3's words (webhook tasks only).
pub(crate) fn blocked_by_policy(state: &AppState, task: &ScheduledTask) -> Option<String> {
    matches!(task.schedule, Schedule::Webhook(_))
        .then(|| {
            state
                .client
                .policy()
                .capability_denial(ochre_wire::policy::Capability::WebhookTasks)
        })
        .flatten()
}
