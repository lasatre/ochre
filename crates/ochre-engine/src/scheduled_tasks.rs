//! T3's scheduled tasks (`apps/server/src/scheduledTasks`): a prompt that runs on an interval,
//! at a time of day, once, or when a webhook is called, in a new thread each time or in one
//! thread. Kept in `<home>/scheduled-tasks.json`, apart from the event log as T3 keeps them
//! apart; a 5-second tick runs what is due.

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::Duration;

use chrono::{Datelike, TimeZone};
use ochre_core::{
    Command, CommandError, Event, ItemKind, Millis, ProjectId, State, ThreadId, Turn, TurnId,
    TurnStatus,
};

use crate::{LaunchThread, NewWorktree, Ochre, OchreError, Update};
pub use ochre_wire::scheduled::{
    RunStatus, Schedule, ScheduledTask, SendMode, TaskInput, ThreadMode, Workspace,
    parse_time_of_day,
};

pub const MIN_INTERVAL_MS: u64 = 60_000;
const TICK: Duration = Duration::from_secs(5);
// A fixed-time run this late is skipped, not run (T3's `MISSED_FIXED_TIME_GRACE_MS`).
const MISSED_GRACE_MS: Millis = 10 * 60_000;
pub const HELD_OCCURRENCE_ERROR: &str = "A previous occurrence is held in the thread queue. Resume or remove it to run this task again.";
const MISSED_ERROR: &str =
    "Missed a scheduled run because the server was not running at that time.";
const RESTART_ERROR: &str = "Run was interrupted by a server restart.";
/// T3's `GATE_TIMEOUT`.
const GATE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug)]
pub enum Trigger {
    /// The tick found it due. `slot` is the time the run answers for: a fixed-time slot the
    /// server came back on time for, else the stored next run.
    Scheduled {
        slot: Option<Millis>,
    },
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
    /// Milliseconds the scheduler's clock is ahead of the wall clock; tests move it.
    skew: std::sync::atomic::AtomicI64,
}

fn invalid(m: &str) -> OchreError {
    CommandError::Invalid(m.into()).into()
}

/// T3's `nextScheduledRunAt`: the first run after `from`; none for a paused task, a webhook
/// task, or a `once` time already passed.
pub fn next_run(schedule: &Schedule, enabled: bool, from: Millis) -> Option<Millis> {
    next_run_due(schedule, enabled, from, None)
}

/// [`next_run`] for a run that answered for the slot `interval_due_at`: an interval keeps that
/// slot's cadence, so a late tick or a slow dispatch does not push every later run back; slots
/// that already passed are skipped (T3 #57025).
pub fn next_run_due(
    schedule: &Schedule,
    enabled: bool,
    from: Millis,
    interval_due_at: Option<Millis>,
) -> Option<Millis> {
    next_run_in(&chrono::Local, schedule, enabled, from, interval_due_at)
}

fn next_run_in<Tz: TimeZone>(
    zone: &Tz,
    schedule: &Schedule,
    enabled: bool,
    from: Millis,
    interval_due_at: Option<Millis>,
) -> Option<Millis> {
    if !enabled {
        return None;
    }
    match schedule {
        Schedule::Interval { every_ms } => {
            let every = (*every_ms).max(MIN_INTERVAL_MS) as Millis;
            match interval_due_at {
                None => Some(from + every),
                Some(due) => {
                    let elapsed = from - due;
                    Some(if elapsed < 0 {
                        due
                    } else {
                        from + every - elapsed % every
                    })
                }
            }
        }
        Schedule::FixedTime {
            time_of_day,
            weekdays,
        } => {
            let (h, m) = parse_time_of_day(time_of_day)?;
            let base = zone.timestamp_millis_opt(from).single()?;
            (0..=7).find_map(|ahead| {
                let day = base.date_naive() + chrono::Days::new(ahead);
                let wall = day.and_hms_opt(h, m, 0)?;
                let at = zone
                    .from_local_datetime(&wall)
                    .earliest()
                    // A wall time the clock skips (spring forward) runs an hour late.
                    .or_else(|| {
                        zone.from_local_datetime(&(wall + chrono::Duration::hours(1)))
                            .earliest()
                    })?;
                let weekday = day.weekday().num_days_from_sunday() as u8;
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

/// The next run after a run that started at `started` (T3's `nextRunAfterRun`). A one-time task
/// counts from that start, so a manual run that began before its time does not use it up. The
/// others never count from before it: a wall clock that steps back mid-run would otherwise
/// hand out the slot that just fired again.
fn next_after_run(
    task: &ScheduledTask,
    started: Option<Millis>,
    now: Millis,
    interval_due_at: Option<Millis>,
) -> Option<Millis> {
    let from = match (&task.schedule, started) {
        (Schedule::Once { .. }, Some(started)) => started,
        (_, Some(started)) => started.max(now),
        (_, None) => now,
    };
    next_run_due(&task.schedule, task.enabled, from, interval_due_at)
}

/// The next run once a run was sent. `task` is as the run read it, `saved` as it is now: an edit
/// may have moved it meanwhile.
fn next_after_dispatch(
    task: &ScheduledTask,
    saved: &ScheduledTask,
    scheduled: bool,
    started: Millis,
    done: Millis,
) -> Option<Millis> {
    // Run now starts an interval afresh, unless an edit saved a new slot meanwhile.
    let keep = scheduled || saved.schedule != task.schedule;
    let slot = keep.then_some(saved.next_run_at).flatten();
    next_after_run(saved, Some(started), done, slot)
}

/// The fixed-time slot that `now` is no more than the grace period past, if any. A server back
/// after missing one slot can still be on time for a later one (T3's `currentFixedTimeSlot`).
pub fn current_fixed_time_slot(schedule: &Schedule, now: Millis) -> Option<Millis> {
    if !matches!(schedule, Schedule::FixedTime { .. }) {
        return None;
    }
    next_run(schedule, true, now - MISSED_GRACE_MS - 1).filter(|slot| *slot <= now)
}

/// Where a task whose run a restart cut short goes next (T3's startup recovery of crash-left
/// running rows). `dispatched`: the run's message was sent before the restart. Returns the next
/// run and whether the run is simply retried (it never counted).
pub fn recovered_next_run(
    task: &ScheduledTask,
    now: Millis,
    dispatched: bool,
) -> (Option<Millis>, bool) {
    let started = task.last_run_at;
    // A clock step back across the interrupted slot must not hide it from the check.
    let recovery_time = started.map_or(now, |s| s.max(now));
    let slot = task
        .enabled
        .then(|| current_fixed_time_slot(&task.schedule, recovery_time))
        .flatten();
    let scheduled_next = task.next_run_at;
    // A slot still on time that came after the interrupted run started was never sent, unless an
    // edit or re-enable during the run already saved a later occurrence.
    let later = slot.and_then(|s| next_run(&task.schedule, true, s));
    let next = match (slot, started) {
        (Some(slot), Some(started))
            if started < slot
                && !later.is_some_and(|later| scheduled_next.is_some_and(|n| n >= later)) =>
        {
            Some(slot)
        }
        _ => next_after_run(task, started, now, None),
    };
    // A one-time run, a still-due fixed-time slot inside its grace period, or an interval run
    // that was due when it started (not a Run now ahead of it) is run again unless it was sent.
    let retry_at =
        if next.is_none() && task.enabled && matches!(task.schedule, Schedule::Once { .. }) {
            match &task.schedule {
                Schedule::Once { run_at } => chrono::DateTime::parse_from_rfc3339(run_at)
                    .ok()
                    .map(|t| t.timestamp_millis()),
                _ => None,
            }
        } else if let (Some(slot), Some(started), Some(due)) = (slot, started, scheduled_next)
            && started >= slot
            && due <= slot
        {
            Some(slot)
        } else if task.enabled
            && matches!(task.schedule, Schedule::Interval { .. })
            && let (Some(started), Some(due)) = (started, scheduled_next)
            && due <= started
        {
            Some(due)
        } else {
            None
        };
    let retry = retry_at.is_some() && !dispatched;
    // A dispatched run that was due when it started keeps the cadence of its slot, and an edit
    // during the run (which alone moves `updated_at`) the slot it saved.
    let keeps_cadence = match (started, scheduled_next) {
        (Some(started), Some(due)) if due <= started => dispatched,
        (Some(started), Some(_)) => {
            matches!(task.schedule, Schedule::Interval { .. }) && task.updated_at > started
        }
        _ => false,
    };
    let next = match retry_at {
        Some(at) if retry => Some(at),
        _ if keeps_cadence => next_after_run(task, started, now, task.next_run_at),
        _ => next,
    };
    (next, retry)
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
        Schedule::Webhook(config) => config.validate().map_err(|m| invalid(&m)),
        Schedule::Interval { .. } => Ok(()),
    }
}

impl Ochre {
    fn task_now(&self) -> Millis {
        crate::provider::now_ms() + self.inner.tasks.skew.load(Ordering::SeqCst)
    }

    /// Moves the scheduler's clock by `ms`, for tests.
    #[doc(hidden)]
    pub fn skew_task_clock(&self, ms: Millis) {
        self.inner.tasks.skew.fetch_add(ms, Ordering::SeqCst);
    }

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
        let now = self.task_now();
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
                    send_mode: SendMode::Queue,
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
                    last_run_queued: false,
                    last_run_in_progress: false,
                    pending_turn: None,
                    gate_script: None,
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
        if let Some(v) = input.send_mode {
            task.send_mode = v;
        }
        if let Some(v) = input.gate_script {
            // Blank clears it, as T3's trimmed non-empty string does.
            task.gate_script = v.map(|c| c.trim().to_owned()).filter(|c| !c.is_empty());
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

    /// A scheduled run, as the tick starts it when the task is due (gate script and queued-run
    /// checks included); "Run now" skips those. Returns the thread it ran in, none when skipped.
    #[doc(hidden)]
    pub async fn run_scheduled_task_as_due(
        &self,
        id: &str,
    ) -> Result<Option<ThreadId>, OchreError> {
        self.run_task(id, Trigger::Scheduled { slot: None }).await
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
                Trigger::Scheduled { .. } => Ok(None),
                _ => Err(invalid("The scheduled task was not found.")),
            };
        };
        if matches!(trigger, Trigger::Scheduled { .. }) && !task.enabled {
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
                    Trigger::Scheduled { .. } => Ok(None),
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

    /// Skips the slot a scheduled run answered for (T3's `rescheduleMissedRun`): the next run
    /// counts from `now`, an interval keeps its cadence, and `error` (when the skip is a
    /// failure) is recorded unless a later run already changed the last outcome. A task edited
    /// since `task` was read is left alone.
    fn reschedule_skipped(
        &self,
        task: &ScheduledTask,
        now: Millis,
        reason: &str,
        error: Option<String>,
    ) {
        tracing::info!(task = %task.id, reason, "skipping a scheduled run");
        self.update_task(&task.id, |t| {
            if t.updated_at != task.updated_at || t.next_run_at != task.next_run_at {
                return;
            }
            t.next_run_at = next_run_due(&t.schedule, t.enabled, now, t.next_run_at);
            if let Some(error) = error
                && t.last_run_status == task.last_run_status
                && t.last_run_error == task.last_run_error
            {
                t.last_run_status = RunStatus::Failed;
                t.last_run_error = Some(error);
            }
        });
    }

    async fn run_task_once(
        &self,
        task: &ScheduledTask,
        trigger: Trigger,
    ) -> Result<Option<ThreadId>, OchreError> {
        let started = self.task_now();
        let scheduled = matches!(trigger, Trigger::Scheduled { .. });
        // The clock can step back after the tick picked a later slot for a missed one.
        if let Trigger::Scheduled { slot: Some(slot) } = trigger
            && slot > started
        {
            return Ok(None);
        }
        // A bound thread with this task's earlier run still queued gets no second copy.
        if scheduled
            && !matches!(task.schedule, Schedule::Once { .. })
            && let Some(thread) = &task.thread_id
        {
            let queued = self.read(|s| {
                s.turns_of(thread)
                    .find(|t| {
                        t.status == TurnStatus::Queued
                            && t.scheduled_task_id.as_deref() == Some(task.id.as_str())
                    })
                    .map(|t| (t.id.clone(), t.held))
            });
            if let Some((queued_turn, held)) = queued {
                // A steering task sends the waiting copy now instead of adding a second one.
                let steered = task.effective_send_mode() == SendMode::Auto
                    && !held
                    && self.unattended_steer_ok(thread, None)
                    && self.send_queued_now(&queued_turn).await.is_ok();
                let reason = if steered {
                    "previous occurrence steered into the running turn"
                } else {
                    "previous occurrence still queued"
                };
                self.reschedule_skipped(task, started, reason, None);
                if held {
                    self.update_task(&task.id, |t| {
                        t.last_run_error = Some(HELD_OCCURRENCE_ERROR.into());
                    });
                }
                return Ok(None);
            }
        }
        // Run now and webhook deliveries are explicit requests, so only timed runs check first.
        if scheduled && let Some(script) = task.gate_script.as_deref() {
            let gate = self.check_gate(task, script).await;
            if gate != Gate::Passed {
                let error = match gate {
                    Gate::Failed(message) => Some(message),
                    _ => None,
                };
                // A clock step back during the gate must not offer the skipped slot again.
                self.reschedule_skipped(
                    task,
                    started.max(self.task_now()),
                    "gate script did not pass",
                    error,
                );
                return Ok(None);
            }
        }
        // A pause or edit while the checks above awaited wins; the next tick reads the saved task.
        if scheduled
            && self
                .scheduled_task(&task.id)
                .is_none_or(|t| !t.enabled || t.updated_at != task.updated_at)
        {
            return Ok(None);
        }
        let prompt = match &trigger {
            Trigger::Webhook { prompt, .. } => prompt.clone(),
            _ => task.prompt.clone(),
        };
        self.update_task(&task.id, |t| {
            t.last_run_at = Some(started);
            t.last_run_status = RunStatus::Running;
            t.last_run_error = None;
            t.last_run_queued = false;
            t.last_run_in_progress = false;
            t.pending_turn = None;
        });
        let ran = self.dispatch_run(task, &prompt).await;
        let done = self.task_now();
        self.update_task(&task.id, |t| {
            t.run_count += 1;
            // Intervals and times count from the end of the run, a `once` from its start;
            // never from before the start (a clock that stepped back mid-run).
            t.next_run_at = next_after_dispatch(task, t, scheduled, started, done);
            match &ran {
                Ok(sent) => {
                    t.last_run_status = RunStatus::Succeeded;
                    t.last_run_in_progress = sent.turn.is_some();
                    t.last_run_queued = sent.queued;
                    t.pending_turn = sent.turn.as_ref().map(ToString::to_string);
                }
                Err(e) => {
                    t.last_run_status = RunStatus::Failed;
                    t.last_run_error = Some(e.to_string());
                }
            }
        });
        if let Ok(sent) = &ran
            && let Some(turn) = &sent.turn
        {
            // The turn may have ended before the outcome was recorded.
            self.settle_pending_run(&task.id, turn).await;
        }
        ran.map(|sent| Some(sent.thread))
    }

    /// A new thread for the run, or the task's own thread.
    async fn dispatch_run(&self, task: &ScheduledTask, prompt: &str) -> Result<Sent, OchreError> {
        let marker = Some(task.id.clone());
        if let (Some(thread), mode) = (&task.thread_id, task.thread_mode)
            && self.read(|s| s.threads.contains_key(thread))
        {
            let busy = self.read(|s| s.open_turn(thread).is_some());
            let turn = if mode == ThreadMode::FreshSession && !busy {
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
                        turn_id: turn.clone(),
                        kind: ochre_core::ItemKind::NewSession,
                        created_at: crate::provider::now_ms(),
                    },
                })
                .await?;
                turn
            } else if mode == ThreadMode::FreshSession {
                let turn = TurnId::new();
                self.dispatch(Command::QueueFreshRun {
                    thread_id: thread.clone(),
                    turn_id: turn.clone(),
                    item_id: ochre_core::ItemId::new(),
                    marker_id: ochre_core::ItemId::new(),
                    text: prompt.to_owned(),
                    scheduled_task_id: task.id.clone(),
                })
                .await?;
                turn
            } else if task.effective_send_mode() == SendMode::Auto
                && self.unattended_steer_ok(thread, Some(prompt))
            {
                // "Steer or start": the agent is in one long turn that takes the prompt as it is.
                let from = crate::steers::SteerFrom::Agent(None);
                match self.steer_running(thread, prompt, from).await {
                    Ok(Some(turn)) => turn,
                    _ => self.send_as(thread, prompt, marker).await?,
                }
            } else {
                self.send_as(thread, prompt, marker).await?
            };
            let queued = self.read(|s| s.turns.get(&turn).is_some_and(|t| t.waiting));
            return Ok(Sent {
                thread: thread.clone(),
                turn: Some(turn),
                queued,
            });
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
        // Bound before the message goes out: a restart now must not open a second thread.
        self.bind_first_run(task, &thread);
        let turn = self.send_as(&thread, prompt, marker).await?;
        Ok(Sent {
            thread,
            turn: Some(turn),
            queued: false,
        })
    }

    /// The thread a task's first run made is the one its later runs post in.
    fn bind_first_run(&self, task: &ScheduledTask, thread: &ThreadId) {
        self.update_task(&task.id, |t| {
            if t.thread_mode != ThreadMode::NewThread
                && t.thread_id.is_none()
                && t.project_id == task.project_id
            {
                t.thread_id = Some(thread.clone());
            }
        });
    }

    /// T3's `unattendedSteerAllowed`: whether a scheduled task's automatic send may join the
    /// thread's running turn right now. It joins only a turn that takes it as it is: never one
    /// that waits on a request, compacts (or runs another slash command), would not accept a
    /// steer, or runs while the user holds the queue; and never a slash command itself.
    pub(crate) fn unattended_steer_ok(&self, thread: &ThreadId, prompt: Option<&str>) -> bool {
        if prompt.is_some_and(|p| p.trim_start().starts_with('/')) {
            return false;
        }
        self.read(|s| {
            let Some(t) = s.threads.get(thread) else {
                return false;
            };
            let Some(running) = s
                .turns_of(thread)
                .find(|x| x.status == TurnStatus::Running && !x.waiting)
            else {
                return false;
            };
            let maintenance = running.idle_compaction.is_some()
                || s.items_of(thread).any(|i| {
                    i.turn_id == running.id
                        && matches!(&i.kind, ItemKind::UserMessage { text } if text.trim_start().starts_with('/'))
                });
            crate::provider::capabilities(t.provider).steer
                && !maintenance
                && s.pending_requests(Some(thread)).next().is_none()
                && !s.turns_of(thread).any(|x| x.waiting && x.held)
        })
    }

    /// The gate script, run in the folder the run would work in (T3's `checkGate`).
    async fn check_gate(&self, task: &ScheduledTask, script: &str) -> Gate {
        // A bound run works in its thread's folder, whatever workspace the task saved.
        let (cwd, root) = match &task.thread_id {
            Some(thread) => {
                let found = self.read(|s| {
                    let t = s.threads.get(thread)?;
                    Some((
                        s.thread_cwd(thread),
                        s.projects.get(&t.project_id).map(|p| p.root.clone()),
                    ))
                });
                match found {
                    Some(found) => found,
                    None => {
                        return Gate::Failed(
                            "Could not find the thread for the gate script.".into(),
                        );
                    }
                }
            }
            None => {
                let root = self.read(|s| s.projects.get(&task.project_id).map(|p| p.root.clone()));
                let cwd = match &task.workspace {
                    Workspace::ExistingWorktree { path } => Some(path.clone()),
                    _ => root.clone(),
                };
                (cwd, root)
            }
        };
        let Some(cwd) = cwd else {
            return Gate::Failed("Could not find the project folder for the gate script.".into());
        };
        match run_gate(script, std::path::Path::new(&cwd)).await {
            // Storage cleanup removes a thread's worktree but keeps its path: the run recreates
            // it, so the check falls back to the project folder.
            Gate::Failed(_) if task.thread_id.is_some() => match root.filter(|r| *r != cwd) {
                Some(root) => run_gate(script, std::path::Path::new(&root)).await,
                None => {
                    Gate::Failed("Could not find the project folder for the gate script.".into())
                }
            },
            other => other,
        }
    }

    /// Runs what is due (T3's `runDueTasks`): each in a task of its own, so a dispatch or a gate
    /// script that hangs stops no other task. A fixed-time run late by over 10 minutes moves to
    /// the slot the server is back on time for, if any, else to the next.
    #[doc(hidden)]
    pub async fn run_due_tasks(&self) {
        let now = self.task_now();
        let mut due: Vec<ScheduledTask> = self.with_tasks(|list| {
            list.iter()
                .filter(|t| t.enabled && t.last_run_status != RunStatus::Running)
                .filter(|t| t.next_run_at.is_some_and(|at| at <= now))
                .cloned()
                .collect()
        });
        due.sort_by(|a, b| a.next_run_at.cmp(&b.next_run_at).then(a.id.cmp(&b.id)));
        for task in due {
            let due_at = task.next_run_at.unwrap_or(now);
            let mut slot = Some(due_at);
            if matches!(task.schedule, Schedule::FixedTime { .. }) && now - due_at > MISSED_GRACE_MS
            {
                slot = current_fixed_time_slot(&task.schedule, now);
                if slot.is_none() {
                    self.reschedule_skipped(&task, now, "missed", Some(MISSED_ERROR.into()));
                    continue;
                }
            }
            let ochre = self.clone();
            tokio::spawn(async move {
                if let Err(e) = ochre.run_task(&task.id, Trigger::Scheduled { slot }).await {
                    tracing::warn!(task = %task.id, error = %e, "scheduled run failed");
                }
            });
        }
    }

    /// Follows runs to their end: the run's status stops reading Running when its turn ends, a
    /// run that ends badly fails the task's last status, a `once` task whose run completed is
    /// done and goes, and a scheduled run that said nothing settles its thread. Tasks bound to a
    /// deleted thread go with it.
    async fn follow_runs(&self, events: &[Event]) {
        for e in events {
            match e {
                Event::TurnUpserted { turn } if !turn.status.is_open() => {
                    self.finish_run(turn).await;
                }
                Event::TurnUpserted { turn } => {
                    // The message waits behind a turn, or has started.
                    let (id, waiting) = (turn.id.to_string(), turn.waiting);
                    self.with_tasks(|list| {
                        let mut changed = false;
                        for t in list.iter_mut().filter(|t| {
                            t.pending_turn.as_deref() == Some(id.as_str())
                                && t.last_run_queued != waiting
                        }) {
                            t.last_run_queued = waiting;
                            changed = true;
                        }
                        if changed {
                            self.save_tasks(list);
                        }
                    });
                }
                Event::TurnsRemoved {
                    thread_id,
                    turn_ids,
                } => {
                    // A queued message sent now joins the running turn: its run is that turn's.
                    let gone: Vec<String> = turn_ids.iter().map(ToString::to_string).collect();
                    let running = self.read(|s| s.open_turn(thread_id).map(|t| t.id.to_string()));
                    self.with_tasks(|list| {
                        let mut changed = false;
                        for t in list
                            .iter_mut()
                            .filter(|t| t.pending_turn.as_ref().is_some_and(|p| gone.contains(p)))
                        {
                            t.last_run_in_progress = running.is_some();
                            t.pending_turn = running.clone();
                            t.last_run_queued = false;
                            if running.is_some()
                                && t.last_run_error.as_deref() == Some(HELD_OCCURRENCE_ERROR)
                            {
                                t.last_run_error = None;
                            }
                            changed = true;
                        }
                        if changed {
                            self.save_tasks(list);
                        }
                    });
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

    /// The held occurrence was sent after all.
    fn clear_held_warning(&self, id: &str) {
        if self
            .scheduled_task(id)
            .is_some_and(|t| t.last_run_error.as_deref() == Some(HELD_OCCURRENCE_ERROR))
        {
            self.update_task(id, |t| {
                t.last_run_status = RunStatus::Succeeded;
                t.last_run_error = None;
            });
        }
    }

    /// A turn ended: settles the runs it answers for.
    async fn finish_run(&self, turn: &Turn) {
        let turn_id = turn.id.to_string();
        let ids: Vec<String> = self.with_tasks(|list| {
            list.iter()
                .filter(|t| {
                    turn.scheduled_task_id.as_deref() == Some(t.id.as_str())
                        || t.pending_turn.as_deref() == Some(turn_id.as_str())
                })
                .map(|t| t.id.clone())
                .collect()
        });
        for id in ids {
            let Some(task) = self.scheduled_task(&id) else {
                continue;
            };
            let failed = run_failure(&turn.status);
            if task.pending_turn.as_deref() == Some(turn_id.as_str()) {
                self.update_task(&id, |t| {
                    t.last_run_in_progress = false;
                    t.last_run_queued = false;
                    t.pending_turn = None;
                });
            }
            match failed {
                None if matches!(task.schedule, Schedule::Once { .. }) => {
                    let _ = self.delete_scheduled_task(&id);
                }
                None => self.clear_held_warning(&id),
                Some(error) => self.update_task(&id, |t| {
                    t.last_run_status = RunStatus::Failed;
                    t.last_run_error = Some(error);
                }),
            }
        }
        if turn.status == TurnStatus::Completed && turn.scheduled_task_id.is_some() {
            self.settle_quiet_run(turn).await;
        }
    }

    /// The run's turn may have ended before its outcome was recorded.
    async fn settle_pending_run(&self, id: &str, turn: &TurnId) {
        let ended = self.read(|s| s.turns.get(turn).filter(|t| !t.status.is_open()).cloned());
        if let Some(turn) = ended {
            self.finish_run(&turn).await;
        } else if self.read(|s| !s.turns.contains_key(turn)) {
            self.update_task(id, |t| {
                if t.pending_turn.as_deref() == Some(turn.as_str()) {
                    t.last_run_in_progress = false;
                    t.last_run_queued = false;
                    t.pending_turn = None;
                }
            });
        }
    }

    /// A scheduled run that completed and said nothing (a check that found nothing) moves its
    /// thread to Settled without a completion alert, even if the thread was active (T3's quiet
    /// runs, #53006). The thread stays when it is pinned, snoozed, set never to settle, watches a
    /// pull request, or waits on you or on work; if that changes later the check does not
    /// settle it. Decided once, as the run ends.
    async fn settle_quiet_run(&self, turn: &Turn) {
        let settles = self.read(|s| {
            let Some(t) = s.threads.get(&turn.thread_id) else {
                return false;
            };
            is_quiet_run(s, turn)
                && !t.archived
                && t.shelf.settled_at.is_none()
                && t.shelf.pin.is_none()
                && !t.shelf.never_auto_settle
                && !t.shelf.sleeping(self.task_now())
                && s.pending_requests(Some(&t.id)).next().is_none()
                && !s.turns_of(&t.id).any(|x| x.status.is_open())
                && !t.pull_requests.iter().any(|l| l.watch.is_some())
        });
        if settles
            && let Err(e) = self
                .shelve(&turn.thread_id, crate::ShelfAction::Settle)
                .await
        {
            tracing::debug!(error = %e, "could not settle a quiet run's thread");
        }
    }

    /// The tick and the follower. A run a restart cut short is put right at start.
    pub(crate) fn start_scheduled_tasks(&self) {
        let now = self.task_now();
        let stuck: Vec<ScheduledTask> = self.with_tasks(|list| {
            list.iter()
                .filter(|t| t.last_run_status == RunStatus::Running)
                .cloned()
                .collect()
        });
        for task in stuck {
            // The run's message went out if a turn was marked with the task since it began.
            let thread = self.read(|s| {
                s.turns
                    .values()
                    .find(|t| {
                        t.scheduled_task_id.as_deref() == Some(task.id.as_str())
                            && task.last_run_at.is_none_or(|at| t.created_at >= at)
                    })
                    .map(|t| t.thread_id.clone())
            });
            let dispatched = thread.is_some();
            // An edit during the run may have unbound the thread.
            let edited = task.last_run_at.is_some_and(|at| task.updated_at > at);
            if let Some(thread) = thread.filter(|_| !edited) {
                self.bind_first_run(&task, &thread);
            }
            let (next, retry) = recovered_next_run(&task, now, dispatched);
            self.update_task(&task.id, |t| {
                t.last_run_status = RunStatus::Failed;
                t.last_run_error = Some(RESTART_ERROR.into());
                t.next_run_at = next;
                if !retry {
                    t.run_count += 1;
                }
            });
        }
        // A run whose turn ended while the server was down, or whose turn is gone.
        let waiting: Vec<(String, String)> = self.with_tasks(|list| {
            list.iter()
                .filter_map(|t| Some((t.id.clone(), t.pending_turn.clone()?)))
                .collect()
        });
        for (id, turn) in waiting {
            let turn = TurnId::from(turn.as_str());
            let found = self.read(|s| s.turns.get(&turn).cloned());
            match found {
                Some(t) if t.status.is_open() => {}
                found => {
                    let failed = found.as_ref().and_then(|t| run_failure(&t.status));
                    self.update_task(&id, |t| {
                        t.last_run_in_progress = false;
                        t.last_run_queued = false;
                        t.pending_turn = None;
                        if let Some(error) = failed {
                            t.last_run_status = RunStatus::Failed;
                            t.last_run_error = Some(error);
                        }
                    });
                }
            }
        }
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

/// Why a finished run failed the task, in T3's words; `None` for a completed one.
fn run_failure(status: &TurnStatus) -> Option<String> {
    match status {
        TurnStatus::Completed => None,
        TurnStatus::Failed { message } if !message.trim().is_empty() => Some(message.clone()),
        TurnStatus::Failed { .. } => Some("The run failed.".into()),
        _ => Some("The run was stopped.".into()),
    }
}

/// What a run sent and where.
struct Sent {
    thread: ThreadId,
    /// The turn the message went to, the thread's running one when it was steered in.
    turn: Option<TurnId>,
    /// The message waits behind a turn.
    queued: bool,
}

/// The gate script's verdict (T3's `checkGate`).
#[derive(Debug, PartialEq, Eq)]
enum Gate {
    Passed,
    /// Any other exit: the run is skipped without a word.
    Skipped,
    /// The command could not finish: the run is skipped with this as the task's error.
    Failed(String),
}

/// Runs `script` through the shell in `cwd`. `cmd.exe` gets the line as written, since argument
/// quoting would turn its quotes into `\"`, which it does not unescape (T3 #54639).
async fn run_gate(script: &str, cwd: &std::path::Path) -> Gate {
    let mut cmd;
    #[cfg(windows)]
    {
        cmd = tokio::process::Command::new("cmd.exe");
        // Wrapped in one more pair of quotes, which `/s` strips, so a line that starts with a
        // quoted program is not mangled.
        cmd.args(["/d", "/s", "/c"])
            .raw_arg(format!("\"{script}\""));
        // CREATE_NO_WINDOW: no console flashes from a GUI parent.
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    {
        cmd = tokio::process::Command::new("/bin/sh");
        cmd.args(["-c", script]);
    }
    cmd.current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => return Gate::Failed(format!("Gate script could not run: {e}")),
    };
    match tokio::time::timeout(GATE_TIMEOUT, child.wait()).await {
        Ok(Ok(status)) if status.success() => Gate::Passed,
        Ok(Ok(_)) => Gate::Skipped,
        Ok(Err(e)) => Gate::Failed(format!("Gate script could not run: {e}")),
        Err(_) => {
            #[cfg(windows)]
            if let Some(pid) = child.id() {
                // `cmd.exe` leaves its children: take down the whole tree.
                let _ = std::process::Command::new("taskkill")
                    .args(["/PID", &pid.to_string(), "/T", "/F"])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
            let _ = child.kill().await;
            Gate::Failed(format!(
                "Gate script timed out after {} seconds.",
                GATE_TIMEOUT.as_secs()
            ))
        }
    }
}

/// A scheduled run that completed and said nothing: no text, attachment, steer, output, sent
/// message or rendered page (T3's `isQuietRunForShell`).
pub fn is_quiet_run(state: &State, turn: &Turn) -> bool {
    turn.status == TurnStatus::Completed
        && turn.scheduled_task_id.is_some()
        && turn.output.value.is_none()
        && !turn.waiting
        && state
            .items_of(&turn.thread_id)
            .filter(|i| i.turn_id == turn.id)
            .try_fold(0usize, |messages, i| match &i.kind {
                // The task's own prompt is the turn's first message; any more is a steer.
                ItemKind::UserMessage { .. } => (messages == 0).then_some(1),
                ItemKind::AssistantText { text } => text.trim().is_empty().then_some(messages),
                ItemKind::ToolCall {
                    name,
                    output,
                    is_error,
                    ..
                } => {
                    let page = name.ends_with("__html_render") || name.ends_with("__html_preview");
                    let sent = output
                        .as_deref()
                        .is_some_and(|o| ochre_wire::tools::sent_message(name, o).is_some());
                    (*is_error || !(sent || page)).then_some(messages)
                }
                ItemKind::Error { .. }
                | ItemKind::ProposedPlan { .. }
                | ItemKind::SecretRequest { .. } => None,
                _ => Some(messages),
            })
            .is_some()
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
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

    fn at(h: u32, m: u32, plus_days: u64) -> Millis {
        let day = chrono::Local::now().date_naive() + chrono::Days::new(plus_days);
        chrono::Local
            .from_local_datetime(&day.and_hms_opt(h, m, 0).unwrap_or_default())
            .earliest()
            .map_or(0, |t| t.timestamp_millis())
    }

    #[test]
    fn an_interval_keeps_the_cadence_of_the_slot_that_was_due() {
        let every = 120_000;
        let schedule = Schedule::Interval { every_ms: every };
        let due = 1_700_000_000_000;
        // A run 30 s late: the next slot is still on the original grid.
        assert_eq!(
            next_run_due(&schedule, true, due + 30_000, Some(due)),
            Some(due + 120_000)
        );
        // A slow dispatch that passed a whole slot skips it.
        assert_eq!(
            next_run_due(&schedule, true, due + 150_000, Some(due)),
            Some(due + 240_000)
        );
        // Exactly on a later slot: the one after it.
        assert_eq!(
            next_run_due(&schedule, true, due + 120_000, Some(due)),
            Some(due + 240_000)
        );
        // Before the slot (a manual run ahead of it): the slot itself.
        assert_eq!(
            next_run_due(&schedule, true, due - 10_000, Some(due)),
            Some(due)
        );
        assert_eq!(
            next_run_due(&schedule, true, due, None),
            Some(due + 120_000)
        );
    }

    fn task(schedule: Schedule) -> ScheduledTask {
        serde_json::from_value(serde_json::json!({
            "id": "t", "title": "t", "prompt": "p", "enabled": true, "schedule": schedule,
            "project_id": "p", "provider": "claude-code", "permission_mode": "supervised",
            "created_by": "user", "created_at": 0, "updated_at": 0,
        }))
        .unwrap()
    }

    #[test]
    fn a_clock_that_steps_back_never_offers_the_slot_that_just_fired() {
        let mut t = task(Schedule::Interval { every_ms: 600_000 });
        // The run started at 1_000_000 and the clock now reads earlier: count from the start.
        t.last_run_at = Some(1_000_000);
        assert_eq!(
            next_after_run(&t, t.last_run_at, 400_000, None),
            Some(1_600_000)
        );
        // A once task counts from its start, so a manual run before its time keeps it.
        let once = ScheduledTask {
            schedule: Schedule::Once {
                run_at: "2099-01-01T00:00:00Z".into(),
            },
            ..t.clone()
        };
        assert!(next_after_run(&once, Some(1_000_000), 4_000_000_000_000, None).is_some());
    }

    #[test]
    fn a_fixed_time_slot_is_current_for_ten_minutes_after_it() {
        let schedule = Schedule::FixedTime {
            time_of_day: "09:30".into(),
            weekdays: vec![],
        };
        let slot = at(9, 30, 1);
        assert_eq!(current_fixed_time_slot(&schedule, slot), Some(slot));
        assert_eq!(
            current_fixed_time_slot(&schedule, slot + 9 * 60_000),
            Some(slot)
        );
        assert_eq!(current_fixed_time_slot(&schedule, slot + 11 * 60_000), None);
        assert_eq!(
            current_fixed_time_slot(&Schedule::Interval { every_ms: 60_000 }, slot),
            None
        );
    }

    #[test]
    fn a_restart_retries_a_run_it_never_sent_and_keeps_the_cadence_of_one_it_did() {
        let mut t = task(Schedule::Interval { every_ms: 600_000 });
        let started = 5_000_000;
        t.last_run_at = Some(started);
        t.last_run_status = RunStatus::Running;
        // Due when it started (T3 #54716): run again at once if its message never went out.
        t.next_run_at = Some(started - 1_000);
        assert_eq!(
            recovered_next_run(&t, started + 60_000, false),
            (Some(started - 1_000), true)
        );
        // Sent: the cadence of its slot, not a new one from the restart (T3 #57121).
        let (next, retry) = recovered_next_run(&t, started + 60_000, true);
        assert!(!retry);
        assert_eq!(next, Some(started - 1_000 + 600_000));
        // A Run now ahead of the slot is not retried and counts from the restart.
        t.next_run_at = Some(started + 300_000);
        let (next, retry) = recovered_next_run(&t, started + 60_000, false);
        assert!(!retry);
        assert_eq!(next, Some(started + 60_000 + 600_000));
    }

    #[test]
    fn a_restart_runs_todays_slot_it_never_sent_but_not_tomorrows_early() {
        let schedule = Schedule::FixedTime {
            time_of_day: "09:30".into(),
            weekdays: vec![],
        };
        let slot = at(9, 30, 0);
        let mut t = task(schedule.clone());
        t.last_run_status = RunStatus::Running;
        t.last_run_at = Some(slot - 60_000);
        t.next_run_at = Some(slot);
        // Restarted two minutes into the slot: it was never sent, so run it.
        let (next, retry) = recovered_next_run(&t, slot + 120_000, false);
        assert_eq!((next, retry), (Some(slot), false));
        // An edit during the run already saved tomorrow's slot: it stays tomorrow's (T3 #56229).
        t.next_run_at = next_run(&schedule, true, slot);
        let (next, _) = recovered_next_run(&t, slot + 120_000, false);
        assert_eq!(next, t.next_run_at);
    }

    #[test]
    fn an_interval_edited_during_a_run_keeps_its_new_slot() {
        let started = 5_000_000;
        let done = started + 20_000;
        let mut before = task(Schedule::Interval { every_ms: 600_000 });
        before.next_run_at = Some(started - 1_000);
        let mut saved = before.clone();
        saved.last_run_at = Some(started);
        // Untouched: a scheduled run keeps the cadence of its slot, Run now starts a new one.
        assert_eq!(
            next_after_dispatch(&before, &saved, true, started, done),
            Some(started - 1_000 + 600_000)
        );
        assert_eq!(
            next_after_dispatch(&before, &saved, false, started, done),
            Some(done + 600_000)
        );
        // Edited meanwhile, which already gave it a next run: that one stays.
        saved.schedule = Schedule::Interval {
            every_ms: 1_800_000,
        };
        saved.next_run_at = Some(started + 5_000 + 1_800_000);
        saved.updated_at = started + 5_000;
        for scheduled in [true, false] {
            assert_eq!(
                next_after_dispatch(&before, &saved, scheduled, started, done),
                saved.next_run_at
            );
        }
        // The same when a restart cut the run short.
        saved.last_run_status = RunStatus::Running;
        for dispatched in [true, false] {
            assert_eq!(
                recovered_next_run(&saved, started + 60_000, dispatched),
                (saved.next_run_at, false)
            );
        }
    }

    /// New York's clock in 2026: 5 hours behind, 4 from 8 March 07:00Z to 1 November 06:00Z.
    #[derive(Clone, Copy)]
    struct NewYork;

    impl NewYork {
        fn at(utc: &chrono::NaiveDateTime) -> chrono::FixedOffset {
            let edge = |m, d, h| {
                chrono::NaiveDate::from_ymd_opt(2026, m, d)
                    .and_then(|day| day.and_hms_opt(h, 0, 0))
                    .unwrap()
            };
            let summer = *utc >= edge(3, 8, 7) && *utc < edge(11, 1, 6);
            chrono::FixedOffset::west_opt(if summer { 4 } else { 5 } * 3600).unwrap()
        }
    }

    impl TimeZone for NewYork {
        type Offset = chrono::FixedOffset;
        fn from_offset(_: &chrono::FixedOffset) -> Self {
            NewYork
        }
        fn offset_from_local_date(
            &self,
            _: &chrono::NaiveDate,
        ) -> chrono::MappedLocalTime<chrono::FixedOffset> {
            chrono::MappedLocalTime::None
        }
        fn offset_from_local_datetime(
            &self,
            local: &chrono::NaiveDateTime,
        ) -> chrono::MappedLocalTime<chrono::FixedOffset> {
            let fits = |hours: i32| {
                let offset = chrono::FixedOffset::west_opt(hours * 3600).unwrap();
                (Self::at(&(*local + chrono::Duration::hours(hours.into()))) == offset)
                    .then_some(offset)
            };
            match (fits(4), fits(5)) {
                (Some(a), Some(b)) => chrono::MappedLocalTime::Ambiguous(a, b),
                (Some(a), None) | (None, Some(a)) => chrono::MappedLocalTime::Single(a),
                (None, None) => chrono::MappedLocalTime::None,
            }
        }
        fn offset_from_utc_date(&self, date: &chrono::NaiveDate) -> chrono::FixedOffset {
            Self::at(&date.and_hms_opt(0, 0, 0).unwrap())
        }
        fn offset_from_utc_datetime(&self, utc: &chrono::NaiveDateTime) -> chrono::FixedOffset {
            Self::at(utc)
        }
    }

    #[test]
    fn a_daily_time_follows_the_clock_changes() {
        let ms = |iso: &str| {
            chrono::DateTime::parse_from_rfc3339(iso)
                .unwrap()
                .timestamp_millis()
        };
        let runs = |time: &str, from: &str, n: usize| {
            let schedule = Schedule::FixedTime {
                time_of_day: time.into(),
                weekdays: vec![],
            };
            let mut at = ms(from);
            (0..n)
                .map(|_| {
                    at = next_run_in(&NewYork, &schedule, true, at, None).unwrap();
                    chrono::DateTime::from_timestamp_millis(at)
                        .unwrap()
                        .format("%m-%dT%H:%MZ")
                        .to_string()
                })
                .collect::<Vec<_>>()
        };
        // 09:00 stays 09:00 on the wall.
        assert_eq!(
            runs("09:00", "2026-03-07T00:00:00Z", 3),
            ["03-07T14:00Z", "03-08T13:00Z", "03-09T13:00Z"]
        );
        // 02:30 is skipped on 8 March: it runs an hour late, once.
        assert_eq!(
            runs("02:30", "2026-03-07T12:00:00Z", 2),
            ["03-08T07:30Z", "03-09T06:30Z"]
        );
        // 01:30 comes twice on 1 November: it runs the first time only.
        assert_eq!(
            runs("01:30", "2026-10-31T12:00:00Z", 2),
            ["11-01T05:30Z", "11-02T06:30Z"]
        );
    }

    #[test]
    fn a_scheduled_check_that_said_nothing_is_quiet() {
        use ochre_core::{Item, ItemId};
        let thread = ThreadId::new();
        let turn: Turn = serde_json::from_value(serde_json::json!({
            "id": "turn-1", "thread_id": thread, "status": { "state": "completed" }, "created_at": 1,
            "scheduled_task_id": "task",
        }))
        .unwrap();
        let item = |kind: ItemKind| Item {
            id: ItemId::new(),
            thread_id: thread.clone(),
            turn_id: turn.id.clone(),
            kind,
            created_at: 1,
        };
        let mut state = State::default();
        let add = |kind: ItemKind, state: &mut State| {
            state.apply(&Event::ItemUpserted { item: item(kind) });
        };
        state.apply(&Event::TurnUpserted { turn: turn.clone() });
        add(
            ItemKind::UserMessage {
                text: "check".into(),
            },
            &mut state,
        );
        add(
            ItemKind::Reasoning {
                text: "thinking".into(),
            },
            &mut state,
        );
        add(ItemKind::AssistantText { text: "  ".into() }, &mut state);
        assert!(is_quiet_run(&state, &turn));
        // A reply, a sent message, a rendered page, a steer or a failure is not quiet.
        let mut spoke = state.clone();
        add(
            ItemKind::AssistantText {
                text: "Nothing new.".into(),
            },
            &mut spoke,
        );
        assert!(!is_quiet_run(&spoke, &turn));
        let mut sent = state.clone();
        add(
            ItemKind::ToolCall {
                call_id: "c".into(),
                name: "mcp__ochre__send_to_user".into(),
                input: serde_json::json!({}),
                output: Some(r#"{"sent_message":"Heads up"}"#.into()),
                is_error: false,
            },
            &mut sent,
        );
        assert!(!is_quiet_run(&sent, &turn));
        let mut other_tool = state.clone();
        add(
            ItemKind::ToolCall {
                call_id: "d".into(),
                name: "Bash".into(),
                input: serde_json::json!({}),
                output: Some("ok".into()),
                is_error: false,
            },
            &mut other_tool,
        );
        assert!(
            is_quiet_run(&other_tool, &turn),
            "ordinary work is not a reply"
        );
        let mut steered = state.clone();
        add(
            ItemKind::UserMessage {
                text: "and also".into(),
            },
            &mut steered,
        );
        assert!(!is_quiet_run(&steered, &turn));
        let failed = Turn {
            status: TurnStatus::Failed {
                message: "x".into(),
            },
            ..turn.clone()
        };
        assert!(!is_quiet_run(&state, &failed));
        let unmarked = Turn {
            scheduled_task_id: None,
            ..turn
        };
        assert!(!is_quiet_run(&state, &unmarked));
    }
}
