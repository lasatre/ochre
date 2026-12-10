//! T3's scheduled tasks (`apps/server/src/scheduledTasks`): a prompt that runs on an interval,
//! at a time of day, once, or when a webhook is called, in a new thread each time or in one
//! thread. Kept in `<home>/scheduled-tasks.json`, apart from the event log as T3 keeps them
//! apart; a 5-second tick runs what is due.

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use chrono::{Datelike, TimeZone};
use ochre_core::{
    Command, CommandError, Event, Millis, PermissionMode, ProjectId, ProviderKind, ThreadId,
    TurnStatus,
};
use serde::{Deserialize, Serialize};

use crate::{LaunchThread, NewWorktree, Ochre, OchreError, Update};

pub const MIN_INTERVAL_MS: u64 = 60_000;
const TICK: Duration = Duration::from_secs(5);
// A fixed-time run this late is skipped, not run (T3's `MISSED_FIXED_TIME_GRACE_MS`).
const MISSED_GRACE_MS: Millis = 10 * 60_000;
pub const HELD_OCCURRENCE_ERROR: &str = "A previous occurrence is held in the thread queue. Resume or remove it to run this task again.";
const MISSED_ERROR: &str =
    "Missed a scheduled run because the server was not running at that time.";
const RESTART_ERROR: &str = "Run was interrupted by a server restart.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Schedule {
    Interval {
        every_ms: u64,
    },
    /// `HH:MM` in this machine's time zone; weekdays 0 (Sunday) to 6, none for every day.
    FixedTime {
        time_of_day: String,
        #[serde(default)]
        weekdays: Vec<u8>,
    },
    /// An RFC 3339 time.
    Once {
        run_at: String,
    },
    Webhook(crate::scheduled_webhooks::WebhookConfig),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadMode {
    /// Each run starts a new thread.
    #[default]
    NewThread,
    /// Runs post in one thread, continuing its conversation.
    Continue,
    /// Runs post in one thread, each in a fresh session.
    FreshSession,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Workspace {
    /// The project checkout.
    #[default]
    Root,
    /// A new worktree per thread.
    Worktree {
        #[serde(default)]
        base_ref: Option<String>,
        #[serde(default)]
        start_from_origin: bool,
    },
    /// A checkout that already exists.
    ExistingWorktree { path: String },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    #[default]
    Never,
    Running,
    Succeeded,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScheduledTask {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub enabled: bool,
    pub schedule: Schedule,
    pub project_id: ProjectId,
    /// The thread runs post in (`continue` and `fresh_session`, once the first run made it).
    #[serde(default)]
    pub thread_id: Option<ThreadId>,
    #[serde(default)]
    pub thread_mode: ThreadMode,
    #[serde(default)]
    pub workspace: Workspace,
    pub provider: ProviderKind,
    /// With an added ACP agent: which one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_instance: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub model_options: BTreeMap<String, String>,
    pub permission_mode: PermissionMode,
    /// `user` or `agent`.
    pub created_by: String,
    pub created_at: Millis,
    pub updated_at: Millis,
    #[serde(default)]
    pub next_run_at: Option<Millis>,
    #[serde(default)]
    pub last_run_at: Option<Millis>,
    #[serde(default)]
    pub last_run_status: RunStatus,
    #[serde(default)]
    pub last_run_error: Option<String>,
    #[serde(default)]
    pub run_count: u64,
    /// A webhook task's URL secret.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_token: Option<String>,
}

/// What a client may set; the rest is Ochre's.
#[derive(Clone, Debug, Default)]
pub struct TaskInput {
    pub id: Option<String>,
    pub title: Option<String>,
    pub prompt: Option<String>,
    pub enabled: Option<bool>,
    pub schedule: Option<Schedule>,
    pub project_id: Option<ProjectId>,
    /// `Some(None)` unbinds.
    pub thread_id: Option<Option<ThreadId>>,
    pub thread_mode: Option<ThreadMode>,
    pub workspace: Option<Workspace>,
    pub provider: Option<ProviderKind>,
    pub provider_instance: Option<Option<String>>,
    pub model: Option<Option<String>>,
    pub model_options: Option<BTreeMap<String, String>>,
    pub permission_mode: Option<PermissionMode>,
    pub created_by: Option<String>,
    /// A webhook signing secret to store (never returned).
    pub webhook_secret: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Trigger {
    Scheduled,
    Manual,
    /// A webhook delivery: its rendered prompt and id.
    Webhook {
        prompt: String,
        delivery_id: String,
    },
}

#[derive(Default)]
pub(crate) struct Tasks {
    list: Mutex<Option<Vec<ScheduledTask>>>,
    /// Runs in flight, so a trigger never overlaps one (T3's `activeRuns`).
    active: Mutex<HashSet<String>>,
}

fn invalid(m: &str) -> OchreError {
    CommandError::Invalid(m.into()).into()
}

fn now_ms() -> Millis {
    crate::provider::now_ms()
}

/// `HH:MM`, hours 0-23.
pub fn parse_time_of_day(text: &str) -> Option<(u32, u32)> {
    let (h, m) = text.trim().split_once(':')?;
    if h.is_empty() || h.len() > 2 || m.len() != 2 {
        return None;
    }
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

/// T3's `nextScheduledRunAt`: the first run after `from`; none for a paused task, a webhook
/// task, or a `once` time already passed.
pub fn next_run(schedule: &Schedule, enabled: bool, from: Millis) -> Option<Millis> {
    if !enabled {
        return None;
    }
    match schedule {
        Schedule::Interval { every_ms } => Some(from + (*every_ms).max(MIN_INTERVAL_MS) as Millis),
        Schedule::FixedTime {
            time_of_day,
            weekdays,
        } => {
            let (h, m) = parse_time_of_day(time_of_day)?;
            let base = chrono::Local.timestamp_millis_opt(from).single()?;
            (0..=7).find_map(|ahead| {
                let day = base.date_naive() + chrono::Days::new(ahead);
                let at = chrono::Local
                    .from_local_datetime(&day.and_hms_opt(h, m, 0)?)
                    .earliest()?;
                let weekday = at.weekday().num_days_from_sunday() as u8;
                (at.timestamp_millis() > from
                    && (weekdays.is_empty() || weekdays.contains(&weekday)))
                .then(|| at.timestamp_millis())
            })
        }
        Schedule::Once { run_at } => chrono::DateTime::parse_from_rfc3339(run_at)
            .ok()
            .map(|t| t.timestamp_millis())
            .filter(|t| *t > from),
        Schedule::Webhook(_) => None,
    }
}

fn validate(schedule: &Schedule, enabled: bool, now: Millis) -> Result<(), OchreError> {
    match schedule {
        Schedule::Interval { every_ms } if *every_ms < MIN_INTERVAL_MS => {
            Err(invalid("Enter an interval of at least one minute."))
        }
        Schedule::FixedTime {
            time_of_day,
            weekdays,
        } => {
            if parse_time_of_day(time_of_day).is_none() {
                return Err(invalid("`time_of_day` is HH:MM."));
            }
            if weekdays.iter().any(|d| *d > 6) {
                return Err(invalid("Weekdays are 0 (Sunday) to 6."));
            }
            Ok(())
        }
        Schedule::Once { run_at } => {
            let t = chrono::DateTime::parse_from_rfc3339(run_at).map_err(|_| {
                invalid("`run_at` is a time with its offset, e.g. 2026-12-01T09:00:00-05:00.")
            })?;
            if enabled && t.timestamp_millis() <= now {
                return Err(invalid(
                    "The run time has passed. Pick a time in the future.",
                ));
            }
            Ok(())
        }
        Schedule::Webhook(config) => config.validate(),
        Schedule::Interval { .. } => Ok(()),
    }
}

impl Ochre {
    fn tasks_path(&self) -> std::path::PathBuf {
        self.inner.config.home.join("scheduled-tasks.json")
    }

    /// The tasks, read once from disk.
    /// Whether an enabled scheduled task posts in one of these threads.
    pub(crate) fn any_scheduled_task_runs_in(&self, ids: &[ThreadId]) -> bool {
        self.with_tasks(|list| {
            list.iter()
                .any(|t| t.enabled && t.thread_id.as_ref().is_some_and(|id| ids.contains(id)))
        })
    }

    fn with_tasks<T>(&self, f: impl FnOnce(&mut Vec<ScheduledTask>) -> T) -> T {
        let mut guard = self
            .inner
            .tasks
            .list
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let list = guard.get_or_insert_with(|| {
            std::fs::read(self.tasks_path())
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default()
        });
        f(list)
    }

    fn save_tasks(&self, list: &[ScheduledTask]) {
        let path = self.tasks_path();
        let tmp = path.with_extension("json.tmp");
        let written = serde_json::to_vec_pretty(list)
            .map_err(std::io::Error::other)
            .and_then(|b| std::fs::write(&tmp, b))
            .and_then(|()| std::fs::rename(&tmp, &path));
        if let Err(e) = written {
            tracing::warn!(error = %e, "could not save scheduled tasks");
        }
        let _ = self.inner.updates.send(Update::ScheduledTasks);
    }

    /// Binds the scheduled tasks that post in these threads to another project (T3's
    /// `moveThreadTasks`).
    pub(crate) fn move_thread_tasks(&self, threads: &[ThreadId], project_id: &ProjectId) {
        if threads.is_empty() {
            return;
        }
        self.with_tasks(|list| {
            let mut moved = false;
            for task in list.iter_mut().filter(|t| {
                &t.project_id != project_id
                    && t.thread_id.as_ref().is_some_and(|id| threads.contains(id))
            }) {
                task.project_id = project_id.clone();
                moved = true;
            }
            if moved {
                self.save_tasks(list);
            }
        });
    }

    fn change_tasks<T>(&self, f: impl FnOnce(&mut Vec<ScheduledTask>) -> T) -> T {
        self.with_tasks(|list| {
            let out = f(list);
            self.save_tasks(list);
            out
        })
    }

    pub fn scheduled_tasks(&self) -> Vec<ScheduledTask> {
        self.with_tasks(|l| l.clone())
    }

    /// Why a task cannot run under the managed policy, in T3's words: webhook tasks stay stored
    /// but report this instead of "Listening" (T3's `blockedByPolicy`).
    pub fn task_blocked_by_policy(&self, task: &ScheduledTask) -> Option<String> {
        if !matches!(task.schedule, Schedule::Webhook(_)) {
            return None;
        }
        self.managed_policy()
            .capability_denial(crate::policy::Capability::WebhookTasks)
    }

    pub fn scheduled_task(&self, id: &str) -> Option<ScheduledTask> {
        self.with_tasks(|l| l.iter().find(|t| t.id == id).cloned())
    }

    /// Creates or changes a task (T3's `scheduledTasks.upsert`): only given fields change; the
    /// next run moves only when the schedule or the switch did.
    pub fn upsert_scheduled_task(&self, input: TaskInput) -> Result<ScheduledTask, OchreError> {
        let now = now_ms();
        let existing = input.id.as_deref().and_then(|id| self.scheduled_task(id));
        if input.id.is_some() && existing.is_none() && input.prompt.is_none() {
            return Err(CommandError::NotFound(format!(
                "Scheduled task {} was not found.",
                input.id.unwrap_or_default()
            ))
            .into());
        }
        let mut task = match existing.clone() {
            Some(t) => t,
            None => {
                let prompt = input.prompt.clone().filter(|p| !p.trim().is_empty());
                let schedule = input.schedule.clone();
                let project = input.project_id.clone();
                let (Some(prompt), Some(schedule), Some(project_id)) = (prompt, schedule, project)
                else {
                    return Err(invalid(
                        "A new scheduled task needs `prompt`, `schedule` and a project.",
                    ));
                };
                let settings = self.settings_for(&project_id);
                ScheduledTask {
                    id: input
                        .id
                        .clone()
                        .unwrap_or_else(|| format!("scheduled-task:{}", uuid::Uuid::new_v4())),
                    title: String::new(),
                    prompt,
                    enabled: true,
                    schedule,
                    project_id,
                    thread_id: None,
                    thread_mode: ThreadMode::NewThread,
                    workspace: Workspace::Root,
                    provider: settings.default_provider,
                    provider_instance: None,
                    model: settings.default_model.clone(),
                    model_options: BTreeMap::new(),
                    permission_mode: settings.default_permission_mode,
                    created_by: "user".into(),
                    created_at: now,
                    updated_at: now,
                    next_run_at: None,
                    last_run_at: None,
                    last_run_status: RunStatus::Never,
                    last_run_error: None,
                    run_count: 0,
                    webhook_token: None,
                }
            }
        };
        if let Some(v) = input.prompt.filter(|p| !p.trim().is_empty()) {
            task.prompt = v;
        }
        if let Some(v) = input.schedule {
            task.schedule = v;
        }
        if let Some(v) = input.enabled {
            task.enabled = v;
        }
        if let Some(v) = input.project_id
            && v != task.project_id
        {
            // A task moved to another project leaves its thread behind.
            task.project_id = v;
            task.thread_id = None;
        }
        if let Some(v) = input.thread_id {
            task.thread_id = v;
        }
        if let Some(v) = input.thread_mode {
            task.thread_mode = v;
        }
        if let Some(v) = input.workspace {
            task.workspace = v;
        }
        if let Some(v) = input.provider {
            task.provider = v;
        }
        if let Some(v) = input.provider_instance {
            task.provider_instance = v;
        }
        if let Some(v) = input.model {
            task.model = v;
        }
        if let Some(v) = input.model_options {
            task.model_options = v;
        }
        if let Some(v) = input.permission_mode {
            task.permission_mode = v;
        }
        if let Some(v) = input.created_by {
            task.created_by = v;
        }
        if let Some(v) = input.title.filter(|t| !t.trim().is_empty()) {
            task.title = v.trim().chars().take(512).collect();
        }
        if task.title.trim().is_empty() {
            // T3: the prompt's first line, at most 80 characters.
            let first = task.prompt.lines().next().unwrap_or_default().trim();
            task.title = if first.is_empty() {
                "Scheduled task".into()
            } else {
                first.chars().take(80).collect()
            };
        }
        if task.thread_id.is_some() && task.thread_mode == ThreadMode::NewThread {
            task.thread_mode = ThreadMode::Continue;
        }
        if !self.read(|s| s.projects.contains_key(&task.project_id)) {
            return Err(invalid("The project was not found."));
        }
        if let Some(t) = &task.thread_id
            && !self.read(|s| {
                s.threads
                    .get(t)
                    .is_some_and(|t| t.project_id == task.project_id)
            })
        {
            return Err(invalid("The thread was not found in this task's project."));
        }
        validate(&task.schedule, task.enabled, now)?;
        if matches!(task.schedule, Schedule::Webhook(_)) && task.webhook_token.is_none() {
            task.webhook_token = Some(crate::scheduled_webhooks::new_token());
        }
        if let Some(secret) = input.webhook_secret.filter(|s| !s.is_empty()) {
            self.secrets()
                .set(&crate::scheduled_webhooks::secret_name(&task.id), &secret)?;
        }
        if let Schedule::Webhook(config) = &task.schedule
            && config.signature.is_some()
            && !self.webhook_has_secret(&task.id)
        {
            return Err(invalid("A webhook signature check needs a signing secret."));
        }
        let moved = existing
            .as_ref()
            .is_none_or(|e| e.schedule != task.schedule || e.enabled != task.enabled);
        if moved {
            task.next_run_at = next_run(&task.schedule, task.enabled, now);
        }
        task.updated_at = now;
        let saved = task.clone();
        self.change_tasks(|list| match list.iter_mut().find(|t| t.id == saved.id) {
            Some(t) => *t = saved.clone(),
            None => list.insert(0, saved.clone()),
        });
        Ok(task)
    }

    pub fn set_scheduled_task_enabled(
        &self,
        id: &str,
        enabled: bool,
    ) -> Result<ScheduledTask, OchreError> {
        self.upsert_scheduled_task(TaskInput {
            id: Some(id.to_owned()),
            enabled: Some(enabled),
            ..Default::default()
        })
    }

    pub fn delete_scheduled_task(&self, id: &str) -> Result<(), OchreError> {
        let removed = self.change_tasks(|list| {
            let before = list.len();
            list.retain(|t| t.id != id);
            before != list.len()
        });
        if !removed {
            return Err(
                CommandError::NotFound(format!("Scheduled task {id} was not found.")).into(),
            );
        }
        let _ = self
            .secrets()
            .remove(&crate::scheduled_webhooks::secret_name(id));
        crate::scheduled_webhooks::forget_task(self, id);
        Ok(())
    }

    /// T3's "Run now": at once, as a manual run. Returns the thread it ran in.
    pub async fn run_scheduled_task_now(&self, id: &str) -> Result<Option<ThreadId>, OchreError> {
        let task = self
            .scheduled_task(id)
            .ok_or_else(|| invalid("The scheduled task was not found."))?;
        if matches!(task.schedule, Schedule::Webhook(_)) {
            return Err(invalid(
                "Webhook tasks run when their URL receives a request.",
            ));
        }
        self.run_task(id, Trigger::Manual).await
    }

    pub(crate) fn update_task(&self, id: &str, f: impl FnOnce(&mut ScheduledTask)) {
        self.change_tasks(|list| {
            if let Some(t) = list.iter_mut().find(|t| t.id == id) {
                f(t);
            }
        });
    }

    /// One run (T3's `runTask`): never two at once, never a second copy behind a queued one.
    pub(crate) async fn run_task(
        &self,
        id: &str,
        trigger: Trigger,
    ) -> Result<Option<ThreadId>, OchreError> {
        let Some(task) = self.scheduled_task(id) else {
            return match trigger {
                Trigger::Scheduled => Ok(None),
                _ => Err(invalid("The scheduled task was not found.")),
            };
        };
        if matches!(trigger, Trigger::Scheduled) && !task.enabled {
            return Ok(None);
        }
        {
            let mut active = self
                .inner
                .tasks
                .active
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !active.insert(id.to_owned()) {
                return match trigger {
                    Trigger::Scheduled => Ok(None),
                    _ => Err(invalid("Schedule task is already running.")),
                };
            }
        }
        let result = self.run_task_once(&task, trigger).await;
        self.inner
            .tasks
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        result
    }

    async fn run_task_once(
        &self,
        task: &ScheduledTask,
        trigger: Trigger,
    ) -> Result<Option<ThreadId>, OchreError> {
        let started = now_ms();
        // A bound thread with this task's earlier run still queued gets no second copy.
        if let Some(thread) = &task.thread_id {
            let queued = self.read(|s| {
                s.turns_of(thread)
                    .find(|t| {
                        t.status == TurnStatus::Queued
                            && t.scheduled_task_id.as_deref() == Some(task.id.as_str())
                    })
                    .map(|t| t.held)
            });
            if let Some(held) = queued {
                tracing::info!(task = %task.id, "previous occurrence still queued");
                self.update_task(&task.id, |t| {
                    t.next_run_at = next_run(&t.schedule, t.enabled, started);
                    if held {
                        t.last_run_error = Some(HELD_OCCURRENCE_ERROR.into());
                    }
                });
                return Ok(None);
            }
        }
        let prompt = match &trigger {
            Trigger::Webhook { prompt, .. } => prompt.clone(),
            _ => task.prompt.clone(),
        };
        self.update_task(&task.id, |t| {
            t.last_run_status = RunStatus::Running;
            t.last_run_error = None;
        });
        let ran = self.dispatch_run(task, &prompt).await;
        let done = now_ms();
        self.update_task(&task.id, |t| {
            t.last_run_at = Some(started);
            t.run_count += 1;
            // Intervals and times count from the end of the run, a `once` from its start.
            let from = if matches!(t.schedule, Schedule::Once { .. }) {
                started
            } else {
                done
            };
            t.next_run_at = next_run(&t.schedule, t.enabled, from);
            match &ran {
                Ok(thread) => {
                    t.last_run_status = RunStatus::Succeeded;
                    if t.thread_mode != ThreadMode::NewThread && t.thread_id.is_none() {
                        t.thread_id = Some(thread.clone());
                    }
                }
                Err(e) => {
                    t.last_run_status = RunStatus::Failed;
                    t.last_run_error = Some(e.to_string());
                }
            }
        });
        ran.map(Some)
    }

    /// A new thread for the run, or the task's own thread.
    async fn dispatch_run(
        &self,
        task: &ScheduledTask,
        prompt: &str,
    ) -> Result<ThreadId, OchreError> {
        let marker = Some(task.id.clone());
        if let (Some(thread), mode) = (&task.thread_id, task.thread_mode)
            && self.read(|s| s.threads.contains_key(thread))
        {
            let busy = self.read(|s| s.open_turn(thread).is_some());
            if mode == ThreadMode::FreshSession && !busy {
                self.dispatch(Command::ResetProviderSession {
                    thread_id: thread.clone(),
                    clear: true,
                    scheduled: true,
                })
                .await?;
                let turn = self.send_as(thread, prompt, marker).await?;
                self.dispatch(Command::RecordItem {
                    item: ochre_core::Item {
                        id: ochre_core::ItemId::new(),
                        thread_id: thread.clone(),
                        turn_id: turn,
                        kind: ochre_core::ItemKind::NewSession,
                        created_at: now_ms(),
                    },
                })
                .await?;
            } else {
                self.send_as(thread, prompt, marker).await?;
            }
            return Ok(thread.clone());
        }
        let worktree = match &task.workspace {
            Workspace::Root => None,
            Workspace::Worktree {
                base_ref,
                start_from_origin,
            } => Some(NewWorktree {
                base_ref: base_ref.clone(),
                branch: None,
                start_from_origin: *start_from_origin,
                path: None,
                repositories: Default::default(),
                requested_by: Default::default(),
            }),
            Workspace::ExistingWorktree { path } => Some(NewWorktree {
                base_ref: None,
                branch: None,
                start_from_origin: false,
                path: Some(path.clone()),
                repositories: Default::default(),
                requested_by: Default::default(),
            }),
        };
        // A worktree in a folder that is no repository runs in the folder (T3).
        let root = self.read(|s| s.projects.get(&task.project_id).map(|p| p.root.clone()));
        let worktree = worktree.filter(|_| {
            root.as_deref()
                .is_some_and(|r| ochre_git::is_repo(std::path::Path::new(r)))
                || self.spans_repositories(&task.project_id)
        });
        let (thread, _) = self
            .launch_thread_in(
                LaunchThread {
                    project_id: task.project_id.clone(),
                    title: task.title.clone(),
                    provider: task.provider,
                    provider_instance: task.provider_instance.clone(),
                    model: task.model.clone(),
                    model_options: task.model_options.clone(),
                    permission_mode: task.permission_mode,
                    prompt: None,
                    delegated_from: None,
                },
                worktree,
            )
            .await?;
        self.send_as(&thread, prompt, marker).await?;
        Ok(thread)
    }

    /// Runs what is due (T3's `runDueTasks`): one at a time; a fixed-time run 10 minutes late
    /// moves to its next slot instead.
    async fn run_due_tasks(&self) {
        let now = now_ms();
        let mut due: Vec<ScheduledTask> = self.with_tasks(|list| {
            list.iter()
                .filter(|t| t.enabled && t.last_run_status != RunStatus::Running)
                .filter(|t| t.next_run_at.is_some_and(|at| at <= now))
                .cloned()
                .collect()
        });
        due.sort_by(|a, b| a.next_run_at.cmp(&b.next_run_at).then(a.id.cmp(&b.id)));
        for task in due {
            if matches!(task.schedule, Schedule::FixedTime { .. })
                && task
                    .next_run_at
                    .is_some_and(|at| now - at > MISSED_GRACE_MS)
            {
                self.update_task(&task.id, |t| {
                    t.next_run_at = next_run(&t.schedule, t.enabled, now);
                    t.last_run_error = Some(MISSED_ERROR.into());
                });
                continue;
            }
            if let Err(e) = self.run_task(&task.id, Trigger::Scheduled).await {
                tracing::warn!(task = %task.id, error = %e, "scheduled run failed");
            }
        }
    }

    /// Follows runs to their end: a run that ends badly fails the task's last status; a `once`
    /// task whose run completed is done and goes. Tasks bound to a deleted thread go with it.
    async fn follow_runs(&self, events: &[Event]) {
        for e in events {
            match e {
                Event::TurnUpserted { turn } if !turn.status.is_open() => {
                    let Some(id) = &turn.scheduled_task_id else {
                        continue;
                    };
                    let Some(task) = self.scheduled_task(id) else {
                        continue;
                    };
                    let failed = match &turn.status {
                        TurnStatus::Completed => None,
                        TurnStatus::Failed { message } if !message.trim().is_empty() => {
                            Some(message.clone())
                        }
                        TurnStatus::Failed { .. } => Some("The run failed.".into()),
                        _ => Some("The run was stopped.".into()),
                    };
                    match failed {
                        None if matches!(task.schedule, Schedule::Once { .. }) => {
                            let _ = self.delete_scheduled_task(id);
                        }
                        None => {}
                        Some(error) => self.update_task(id, |t| {
                            t.last_run_status = RunStatus::Failed;
                            t.last_run_error = Some(error);
                        }),
                    }
                }
                Event::ThreadDeleted { thread_id } => {
                    let gone: Vec<String> = self.with_tasks(|l| {
                        l.iter()
                            .filter(|t| t.thread_id.as_ref() == Some(thread_id))
                            .map(|t| t.id.clone())
                            .collect()
                    });
                    for id in gone {
                        let _ = self.delete_scheduled_task(&id);
                    }
                }
                _ => {}
            }
        }
    }

    /// The tick and the follower. A run Ochre stopped in the middle of fails at start.
    pub(crate) fn start_scheduled_tasks(&self) {
        let now = now_ms();
        self.change_tasks(|list| {
            for t in list
                .iter_mut()
                .filter(|t| t.last_run_status == RunStatus::Running)
            {
                t.last_run_status = RunStatus::Failed;
                t.last_run_error = Some(RESTART_ERROR.into());
                t.next_run_at = next_run(&t.schedule, t.enabled, now);
            }
        });
        let ochre = self.clone();
        tokio::spawn(async move {
            loop {
                ochre.run_due_tasks().await;
                crate::scheduled_webhooks::dispatch_pending(&ochre).await;
                tokio::time::sleep(TICK).await;
            }
        });
        let ochre = self.clone();
        tokio::spawn(async move {
            let mut rx = ochre.subscribe();
            loop {
                match rx.recv().await {
                    Ok(Update::Committed(events)) => ochre.follow_runs(&events).await,
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_runs_follow_t3() {
        let from = 1_700_000_000_000;
        assert_eq!(
            next_run(&Schedule::Interval { every_ms: 5_000 }, true, from),
            Some(from + 60_000)
        );
        assert_eq!(
            next_run(&Schedule::Interval { every_ms: 120_000 }, false, from),
            None
        );
        let at = next_run(
            &Schedule::FixedTime {
                time_of_day: "09:30".into(),
                weekdays: vec![],
            },
            true,
            from,
        )
        .unwrap_or_default();
        let local = chrono::Local
            .timestamp_millis_opt(at)
            .single()
            .unwrap_or_default();
        assert_eq!(
            (
                chrono::Timelike::hour(&local),
                chrono::Timelike::minute(&local)
            ),
            (9, 30)
        );
        assert!(at > from && at - from <= 24 * 3_600_000 + 3_600_000);
        let mondays = next_run(
            &Schedule::FixedTime {
                time_of_day: "09:30".into(),
                weekdays: vec![1],
            },
            true,
            from,
        )
        .unwrap_or_default();
        let local = chrono::Local
            .timestamp_millis_opt(mondays)
            .single()
            .unwrap_or_default();
        assert_eq!(local.weekday(), chrono::Weekday::Mon);
        assert_eq!(
            next_run(
                &Schedule::Once {
                    run_at: "2000-01-01T00:00:00Z".into()
                },
                true,
                from
            ),
            None
        );
        assert_eq!(parse_time_of_day("7:05"), Some((7, 5)));
        assert_eq!(parse_time_of_day("24:00"), None);
    }
}
