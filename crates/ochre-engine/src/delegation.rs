//! T3's delegated tasks (`OrchestratorMcpService.delegateTask`, `task_status`, `task_cancel`
//! and the completion delivery in `Orchestrator.ts`): an agent starts a child thread with only
//! a task; the child's result, or its question, comes back to the parent as a message.
//!
//! A task's id is its child thread's id.

use std::collections::{BTreeMap, HashMap};

use ochre_core::{
    Command, Delegation, Event, ItemKind, PermissionMode, ProviderKind, RequestKind, ThreadId,
    TurnStatus,
};
use ochre_core::{ItemId, Millis, State, Turn, TurnId, task_news};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{LaunchThread, NewWorktree, Ochre, OchreError, Update};
use ochre_core::CommandError;

/// T3's `ORCHESTRATOR_MCP_RUNNING_TASK_NEXT`.
pub const RUNNING_TASK_NEXT: &str = "Completion wakes this thread. Do not wait on it or poll it. Continue other work, and end your turn when none is left.";
/// At most this long for `mode: "wait"` (T3's `MAX_WAIT_TIMEOUT_MS`).
pub const MAX_WAIT_MS: u64 = 45_000;
// Results inlined into a wake, in bytes (T3's 16,000).
const WAKE_BUDGET: usize = 16_000;
const TITLE_MAX: usize = 72;
/// The waits before a result is handed over again when the parent's agent did not start (T3's
/// `DELEGATED_DELIVERY_START_RETRY_DELAYS_MS`).
const WAKE_RETRY_MS: [u64; 2] = [5_000, 30_000];
/// After a restart, results that ended longer ago than this are left in their threads.
const OVERDUE_MS: Millis = 24 * 60 * 60 * 1000;

pub fn rank(mode: PermissionMode) -> u8 {
    match mode {
        PermissionMode::Plan => 0,
        PermissionMode::Supervised => 1,
        PermissionMode::AcceptEdits => 2,
        PermissionMode::FullAccess => 3,
    }
}

pub fn mode_name(mode: PermissionMode) -> String {
    serde_json::to_value(mode)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

#[derive(Clone, Debug, Default)]
pub struct DelegateTask {
    pub task: String,
    pub title: Option<String>,
    /// implementation, research, review, design, test or general.
    pub role: Option<String>,
    pub provider: Option<ProviderKind>,
    /// With the `acp` provider: the added agent to run, from `orchestrator_capabilities`.
    pub provider_instance: Option<String>,
    pub model: Option<String>,
    pub model_options: Option<BTreeMap<String, String>>,
    /// A new worktree from the parent's commit instead of the parent's checkout.
    pub worktree: bool,
    pub permission_mode: Option<PermissionMode>,
    /// Wait for the result up to this long instead of returning at once.
    pub wait_ms: Option<u64>,
    /// Retrying with the same key returns the same task.
    pub client_request_id: Option<String>,
    /// A JSON Schema the task must return its result against (T3's `outputSchema`).
    pub output_schema: Option<Value>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaskView {
    pub task_id: ThreadId,
    pub child_thread_id: ThreadId,
    pub title: String,
    /// starting, queued, running, waiting, completed, failed or interrupted.
    pub status: &'static str,
    /// working, waiting_for_children or result_available. A finished turn with live child work
    /// is not done.
    pub work_state: &'static str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub has_pending_child_runs: bool,
    pub provider: ProviderKind,
    pub model: Option<String>,
    /// The final result once there is one.
    pub summary: Option<String>,
    pub has_pending_question: bool,
    pub pending_approval: Option<Value>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub wait_timed_out: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<&'static str>,
    /// What the task returned against its `outputSchema`, once it has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<Value>,
}

/// T3's `subagentThreadTitle`: the given title, else the task, cut to 72 characters.
fn child_title(given: Option<&str>, task: &str) -> String {
    let text = given
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| task.trim());
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= TITLE_MAX {
        line
    } else {
        format!(
            "{}...",
            line.chars().take(TITLE_MAX - 3).collect::<String>()
        )
    }
}

fn requests() -> &'static std::sync::Mutex<HashMap<(ThreadId, String), ThreadId>> {
    static R: std::sync::OnceLock<std::sync::Mutex<HashMap<(ThreadId, String), ThreadId>>> =
        std::sync::OnceLock::new();
    R.get_or_init(Default::default)
}

// One delivery at a time, so a wake and a waiting call never both hand the result over.
fn delivery() -> &'static tokio::sync::Mutex<()> {
    static D: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    D.get_or_init(Default::default)
}

/// The turn a task's state and result come from (T3's `delegatedTaskResultRun`): the one running,
/// else the next in its queue, else the last that ended. What waits in a held queue is passed
/// over: nothing runs it until the user resumes the thread.
fn result_turn<'s>(s: &'s State, task: &ThreadId) -> Option<&'s Turn> {
    let mut queued = s.turns_of(task).filter(|t| t.waiting && !t.held);
    s.open_turn(task)
        .or_else(|| queued.next())
        .or_else(|| s.turns_of(task).filter(|t| !t.status.is_open()).last())
}

/// The task's work is over, its own delegates' too, and there is a result.
fn settled(s: &State, task: &ThreadId) -> bool {
    result_turn(s, task).is_some_and(|t| !t.status.is_open())
        && !crate::thread_run::delegated_work_open(s, task)
}

impl Ochre {
    /// Starts a delegated task for the agent of `parent` (T3's `delegate_task`). The child's
    /// modes never go past the parent's.
    pub async fn delegate_task(
        &self,
        parent_id: &ThreadId,
        args: DelegateTask,
    ) -> Result<TaskView, OchreError> {
        let invalid = |m: String| -> OchreError { CommandError::Invalid(m).into() };
        if let Some(key) = &args.client_request_id
            && let Some(child) = requests()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&(parent_id.clone(), key.clone()))
                .cloned()
        {
            return self.task_view(parent_id, &child, false);
        }
        if args.task.trim().is_empty() {
            return Err(invalid("`task` is empty.".into()));
        }
        let (parent, cwd, count) = self
            .read(|s| {
                let t = s.threads.get(parent_id)?.clone();
                let cwd = s.thread_cwd(parent_id)?;
                let count = s
                    .threads
                    .values()
                    .filter(|c| {
                        c.delegated_from
                            .as_ref()
                            .is_some_and(|d| &d.parent_thread_id == parent_id)
                    })
                    .count();
                Some((t, cwd, count))
            })
            .ok_or_else(|| CommandError::NotFound(format!("thread {parent_id}")))?;
        let provider = args.provider.unwrap_or(parent.provider);
        if !ProviderKind::SUPPORTED.contains(&provider) {
            return Err(invalid(format!(
                "{} cannot run tasks yet.",
                provider.label()
            )));
        }
        let same = provider == parent.provider
            && args
                .provider_instance
                .as_ref()
                .is_none_or(|i| Some(i) == parent.provider_instance.as_ref());
        let model = args.model.clone().or_else(|| {
            if same {
                parent.model.clone()
            } else {
                self.starred_model(provider, args.provider_instance.as_deref())
            }
        });
        let model_options = args.model_options.clone().unwrap_or_else(|| {
            if same {
                parent.model_options.clone()
            } else {
                BTreeMap::new()
            }
        });
        let offered = crate::provider::capabilities(provider).permission_modes;
        let permission_mode = match args.permission_mode {
            Some(m) if rank(m) > rank(parent.permission_mode) => {
                return Err(invalid(format!(
                    "Child permission mode {} is broader than parent mode {}.",
                    mode_name(m),
                    mode_name(parent.permission_mode)
                )));
            }
            Some(m) if !offered.contains(&m) => {
                return Err(invalid(format!(
                    "{} does not offer permission mode {}.",
                    provider.label(),
                    mode_name(m)
                )));
            }
            Some(m) => m,
            // An inherited mode the provider lacks steps down, as T3's.
            None if offered.contains(&parent.permission_mode) => parent.permission_mode,
            None => PermissionMode::Supervised,
        };
        let worktree = if args.worktree {
            let dir = std::path::PathBuf::from(&cwd);
            let head = tokio::task::spawn_blocking(move || ochre_git::head_commit(&dir))
                .await
                .ok()
                .flatten();
            Some(NewWorktree {
                base_ref: Some(head.unwrap_or_else(|| "HEAD".into())),
                branch: None,
                start_from_origin: false,
                path: None,
                repositories: None,
                requested_by: Some(parent.id.clone()),
            })
        } else {
            parent.worktree.as_ref().map(|w| NewWorktree {
                base_ref: None,
                branch: None,
                start_from_origin: false,
                path: Some(w.path.clone()),
                repositories: Default::default(),
                requested_by: Default::default(),
            })
        };
        let mut title = child_title(args.title.as_deref(), &args.task);
        if title.is_empty() {
            title = format!("{} subagent {}", parent.title, count + 1);
        }
        // A slash command runs only at the start of a prompt.
        let role = args
            .role
            .as_deref()
            .filter(|r| *r != "general" && !ochre_core::handoff::is_slash_command(&args.task));
        let prompt = match role {
            Some(role) => format!(
                "Act as the {role} sub-agent for this task.\n\n{}",
                args.task
            ),
            None => args.task.clone(),
        };
        let waiting = args.wait_ms.is_some();
        let output_schema = args.output_schema.clone();
        if let Some(schema) = &output_schema
            && let Some(problem) = crate::output::request_problem(schema, &prompt)
        {
            return Err(CommandError::Invalid(problem).into());
        }
        let (child, _) = self
            .launch_thread_for_task(
                LaunchThread {
                    project_id: parent.project_id.clone(),
                    title,
                    provider,
                    // A child on the parent's own added agent runs on it too.
                    provider_instance: args.provider_instance.clone().or_else(|| {
                        (provider == parent.provider)
                            .then(|| parent.provider_instance.clone())
                            .flatten()
                    }),
                    model,
                    model_options,
                    permission_mode,
                    prompt: Some(prompt),
                    delegated_from: Some(Delegation {
                        parent_thread_id: parent_id.clone(),
                        wake: !waiting,
                        delivered: false,
                    }),
                },
                worktree,
                output_schema,
            )
            .await?;
        if let Some(key) = args.client_request_id {
            requests()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert((parent_id.clone(), key), child.clone());
        }
        let Some(ms) = args.wait_ms else {
            return self.task_view(parent_id, &child, false);
        };
        // A question or an approval ends the wait, as T3's.
        let _ = self
            .wait(
                &child,
                std::time::Duration::from_millis(ms.min(MAX_WAIT_MS)),
            )
            .await;
        let _held = delivery().lock().await;
        let mut view = self.task_view(parent_id, &child, false)?;
        if view.work_state == "result_available" {
            self.set_delivery(&child, true, true).await;
        } else {
            view.wait_timed_out = !view.has_pending_question && view.pending_approval.is_none();
            drop(_held);
            // The result now wakes the parent, whenever it comes.
            self.set_delivery(&child, true, false).await;
            self.deliver(&child).await;
        }
        Ok(view)
    }

    /// Runs `stop` on a task that is stopped on purpose: it hands nothing back, neither what it
    /// had ready nor what a message of its queue leaves in the moment between.
    pub(crate) async fn stop_quietly(
        &self,
        child: &ThreadId,
        stop: Command,
    ) -> Result<(), OchreError> {
        let _held = delivery().lock().await;
        self.set_delivery(child, false, true).await;
        self.dispatch(stop).await?;
        self.set_delivery(child, false, true).await;
        Ok(())
    }

    pub(crate) async fn set_delivery(&self, child: &ThreadId, wake: bool, delivered: bool) {
        let Some(mut d) = self.read(|s| s.threads.get(child)?.delegated_from.clone()) else {
            return;
        };
        d.wake = wake;
        d.delivered = delivered;
        let _ = self
            .dispatch(Command::SetDelegation {
                thread_id: child.clone(),
                delegation: d,
            })
            .await;
    }

    /// The user's top starred model of a provider, for a task that names none.
    fn starred_model(&self, provider: ProviderKind, instance: Option<&str>) -> Option<String> {
        let starred = self.settings().favorite_models;
        self.models_for(provider, instance)
            .into_iter()
            .map(|m| m.slug)
            .find(|slug| {
                starred.contains(&crate::settings::favorite_model_key(
                    provider, instance, slug,
                ))
            })
    }

    /// Sends an agent's message to a delegated task's thread. The task then owes its parent a
    /// result again; no hand-over runs in between, so neither result is taken for the other.
    pub(crate) async fn send_to_task<T>(
        &self,
        child: &ThreadId,
        send: impl Future<Output = Result<(TurnId, T), OchreError>>,
    ) -> Result<(TurnId, T), OchreError> {
        let _held = delivery().lock().await;
        let sent = send.await?;
        self.dispatch(Command::OweTaskResult {
            thread_id: child.clone(),
            turn_id: Some(sent.0.clone()),
        })
        .await?;
        Ok(sent)
    }

    /// One task of `caller`'s (T3's `task_status`). Reading a result marks it delivered, so no
    /// wake repeats it.
    pub fn task_view(
        &self,
        caller: &ThreadId,
        task: &ThreadId,
        mark_read: bool,
    ) -> Result<TaskView, OchreError> {
        let view = self
            .read(|s| {
                let t = s.threads.get(task)?;
                if t.delegated_from.as_ref()?.parent_thread_id != *caller {
                    return None;
                }
                let turns: Vec<_> = s.turns_of(task).collect();
                let result = result_turn(s, task);
                let open = result.filter(|t| t.status.is_open());
                let pending: Vec<_> = s
                    .pending_requests(Some(task))
                    .filter(|r| !r.by_message())
                    .collect();
                let has_pending_question = pending
                    .iter()
                    .any(|r| matches!(r.kind, RequestKind::Questions { .. }));
                let pending_approval = pending
                    .iter()
                    .filter(|r| matches!(r.kind, RequestKind::ToolApproval { .. }))
                    .min_by_key(|r| r.created_at)
                    .map(|r| json!({ "request_id": r.id, "kind": "tool-approval", "turn_id": r.turn_id }));
                let children_open = crate::thread_run::delegated_work_open(s, task);
                let (status, work_state) = match (open, result) {
                    (Some(t), _) => (
                        match t.status {
                            TurnStatus::Queued => "queued",
                            _ if !pending.is_empty() => "waiting",
                            _ => "running",
                        },
                        "working",
                    ),
                    (None, Some(last)) => (
                        match last.status {
                            TurnStatus::Completed => "completed",
                            TurnStatus::Failed { .. } => "failed",
                            _ => "interrupted",
                        },
                        if children_open {
                            "waiting_for_children"
                        } else {
                            "result_available"
                        },
                    ),
                    (None, None) => ("starting", "working"),
                };
                let summary = (work_state == "result_available").then(|| {
                    let last = result;
                    if let Some(TurnStatus::Failed { message }) = last.map(|t| &t.status) {
                        return message.clone();
                    }
                    last.and_then(|turn| {
                        s.items
                            .values()
                            .filter(|i| i.turn_id == turn.id)
                            .filter_map(|i| match &i.kind {
                                ItemKind::AssistantText { text, .. } => Some(text.clone()),
                                _ => None,
                            })
                            .next_back()
                    })
                    .unwrap_or_else(|| "Child task completed without an assistant result.".into())
                });
                Some(TaskView {
                    task_id: task.clone(),
                    child_thread_id: task.clone(),
                    title: t.title.clone(),
                    status,
                    work_state,
                    has_pending_child_runs: children_open,
                    provider: t.provider,
                    model: t.model.clone(),
                    summary,
                    has_pending_question,
                    pending_approval,
                    wait_timed_out: false,
                    next: (work_state != "result_available").then_some(RUNNING_TASK_NEXT),
                    output: turns
                        .iter()
                        .rev()
                        .find(|t| t.output.schema.is_some())
                        .and_then(|t| t.output.value.clone()),
                })
            })
            .ok_or_else(|| CommandError::NotFound(format!("Delegated task {task} was not found.")))?;
        if mark_read && view.work_state == "result_available" {
            let (ochre, task) = (self.clone(), task.clone());
            let read = self.read(|s| result_turn(s, &task).map(|t| t.id.clone()));
            tokio::spawn(async move {
                let _held = delivery().lock().await;
                // Not for a result that came after the one read.
                let wake = ochre.read(|s| {
                    let same = result_turn(s, &task).map(|t| &t.id) == read.as_ref();
                    let d = s.threads.get(&task)?.delegated_from.as_ref()?;
                    same.then_some(d.wake)
                });
                if let Some(wake) = wake {
                    ochre.set_delivery(&task, wake, true).await;
                }
            });
        }
        Ok(view)
    }

    /// Stops one task (T3's `task_cancel`); its result, if any, stays.
    pub async fn task_cancel(
        &self,
        caller: &ThreadId,
        task: &ThreadId,
    ) -> Result<Value, OchreError> {
        self.task_cancel_because(caller, task, None).await
    }

    /// [`Ochre::task_cancel`] with the reason an agent gave.
    pub async fn task_cancel_because(
        &self,
        caller: &ThreadId,
        task: &ThreadId,
        reason: Option<&str>,
    ) -> Result<Value, OchreError> {
        let view = self.task_view(caller, task, false)?;
        if view.work_state == "result_available" {
            return Ok(json!({ "task_id": task, "status": view.status }));
        }
        if view.status == "starting" {
            return Err(CommandError::Conflict(format!(
                "Delegated task {task} has no interruptible child run."
            ))
            .into());
        }
        {
            let _held = delivery().lock().await;
            self.set_delivery(task, false, true).await;
        }
        // As T3: its running and queued turns, its delegates and its pull request watches.
        self.stop_thread(task, reason).await?;
        Ok(json!({ "task_id": task, "status": "cancel_requested" }))
    }

    /// Hands a settled task's result to its parent as a message (T3's completion wake), once.
    async fn deliver(&self, child: &ThreadId) {
        let _held = delivery().lock().await;
        self.deliver_held(child).await;
    }

    /// [`Self::deliver`] for one that holds the delivery lock.
    async fn deliver_held(&self, child: &ThreadId) {
        let Some((d, title, settled)) = self.read(|s| {
            let t = s.threads.get(child)?;
            Some((
                t.delegated_from.clone()?,
                t.title.clone(),
                settled(s, child),
            ))
        }) else {
            return;
        };
        let parent_ok = self.read(|s| {
            s.threads
                .get(&d.parent_thread_id)
                .is_some_and(|p| !p.archived)
        });
        if d.delivered || !d.wake || !settled || !parent_ok {
            return;
        }
        let Ok(view) = self.task_view(&d.parent_thread_id, child, false) else {
            return;
        };
        let mut result = view.summary.unwrap_or_default();
        if result.len() > WAKE_BUDGET {
            let mut cut = WAKE_BUDGET;
            while !result.is_char_boundary(cut) {
                cut -= 1;
            }
            result.truncate(cut);
            result.push_str(&format!(
                "…. Use task_status with task_id {child} to read the result."
            ));
        }
        let text = task_news::result_text(child, &title, view.status, &result);
        // One commit: a result is never noted as handed over without its message, nor sent
        // without the note.
        let notification = task_news::notification(child, &title, view.status);
        let wake = |steer: bool, item_id: ItemId| Command::WakeParent {
            thread_id: child.clone(),
            steer,
            turn_id: TurnId::new(),
            item_id,
            text: text.clone(),
            notification: notification.clone(),
        };
        let parent = &d.parent_thread_id;
        // As T3: a parent at work reads it now, and one that only waits starts on it.
        if self
            .steer_notice(parent, &text, &notification, |item| wake(true, item))
            .await
        {
            return;
        }
        self.end_resting(parent).await;
        let woken = self.dispatch(wake(false, ItemId::new())).await;
        if let Err(e) = woken {
            tracing::warn!(error = %e, "could not wake the parent of a delegated task");
        }
    }

    /// A turn of a task ended: its result goes to the parent. A follow-up that had waited in a
    /// held queue when the last result went out owes one of its own.
    async fn on_task_turn_ended(&self, child: &ThreadId, turn: &TurnId) {
        let _held = delivery().lock().await;
        let owes = self.read(|s| {
            s.threads.get(child).is_some_and(|t| {
                t.delegated_from.as_ref().is_some_and(|d| d.delivered)
                    && t.track.task.follow_ups.contains(turn)
            })
        });
        if owes {
            let _ = self
                .dispatch(Command::OweTaskResult {
                    thread_id: child.clone(),
                    turn_id: None,
                })
                .await;
        }
        self.deliver_held(child).await;
    }

    /// The task whose latest result `turn` was to carry, when the parent's agent never started
    /// on it, and how long to wait before another try (T3's `delegatedDeliveryStartRetry`).
    fn failed_wake(s: &State, turn: &Turn) -> Option<(ThreadId, u64)> {
        let TurnStatus::Failed { message } = &turn.status else {
            return None;
        };
        // Resuming the thread sends a message that found its folder gone.
        if turn.started_at.is_some()
            || ochre_core::workspace::missing_workspace_path(message).is_some()
        {
            return None;
        }
        let task = s.threads.values().find(|t| {
            t.delegated_from
                .as_ref()
                .is_some_and(|d| d.delivered && d.wake)
                && t.track.task.wakes.last() == Some(&turn.id)
        })?;
        let delay = WAKE_RETRY_MS.get(task.track.task.wakes.len() - 1)?;
        Some((task.id.clone(), *delay))
    }

    /// Hands a result over again after a while, unless the parent cannot run at all.
    fn retry_wake(&self, turn: TurnId, child: ThreadId, delay: u64) {
        let ochre = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            {
                let _held = delivery().lock().await;
                let same = ochre.read(|s| {
                    let turn = s.turns.get(&turn)?;
                    let provider = s.threads.get(&turn.thread_id)?.provider;
                    Self::failed_wake(s, turn)
                        .is_some_and(|(task, _)| task == child)
                        .then_some(provider)
                });
                let Some(provider) = same else { return };
                if ochre.managed_policy().provider_denial(provider).is_some()
                    || (provider != ProviderKind::Acp
                        && !ochre.settings().provider(provider).enabled)
                {
                    return;
                }
                ochre.set_delivery(&child, true, false).await;
            }
            ochre.deliver(&child).await;
        });
    }

    /// Hands over what no event will: results from before a restart, or from a moment this
    /// could not keep up with the events.
    async fn sweep_tasks(&self) {
        let now = crate::provider::now_ms();
        let (tasks, wakes): (Vec<_>, Vec<_>) = self.read(|s| {
            let recent = |t: &Turn| t.ended_at.is_some_and(|at| now - at < OVERDUE_MS);
            let tasks = s
                .threads
                .values()
                .filter(|t| t.delegated_from.is_some())
                .filter_map(|t| {
                    let turn = result_turn(s, &t.id).filter(|x| recent(x))?;
                    Some((t.id.clone(), turn.id.clone()))
                })
                .collect();
            let wakes = s
                .threads
                .values()
                .filter_map(|t| s.turns.get(t.track.task.wakes.last()?))
                .filter(|x| recent(x))
                .filter_map(|x| Self::failed_wake(s, x).map(|(task, d)| (x.id.clone(), task, d)))
                .collect();
            (tasks, wakes)
        });
        for (child, turn) in tasks {
            self.on_task_turn_ended(&child, &turn).await;
        }
        for (turn, child, delay) in wakes {
            self.retry_wake(turn, child, delay);
        }
    }

    /// A child asks a question it cannot go on without: its parent is told (T3's
    /// `DelegatedTaskQuestionReactor`).
    async fn tell_parent_of_question(&self, child: &ThreadId, request: &ochre_core::RequestId) {
        let Some((parent, title)) = self.read(|s| {
            let t = s.threads.get(child)?;
            let d = t.delegated_from.as_ref()?;
            s.threads
                .get(&d.parent_thread_id)
                .filter(|p| !p.archived)
                .map(|p| (p.id.clone(), t.title.clone()))
        }) else {
            return;
        };
        let text = task_news::question_text(child, request);
        let notification = task_news::notification(child, &title, task_news::QUESTION);
        self.end_resting(&parent).await;
        let sent = self.send_notice(&parent, &text, notification, false).await;
        if let Err(e) = sent {
            tracing::warn!(error = %e, "could not tell the parent of a delegated task's question");
        }
    }
}

impl Ochre {
    /// The subagent thread of `session`'s, at any depth, that the call runs.
    fn provider_child(&self, session: &ThreadId, tool_use_id: &str) -> Option<ThreadId> {
        self.read(|s| {
            s.threads
                .values()
                .find(|t| {
                    t.provider_subagent
                        .as_ref()
                        .is_some_and(|p| p.tool_use_id == tool_use_id)
                        && &session_owner(s, &t.id) == session
                })
                .map(|t| t.id.clone())
        })
    }

    /// The subagents of `thread` a new session of its provider can take up again.
    pub(crate) fn known_subagents(
        &self,
        thread: &ThreadId,
    ) -> Vec<crate::provider::codex::KnownSubagent> {
        self.read(|s| {
            s.threads
                .values()
                .filter_map(|t| {
                    let p = t.provider_subagent.as_ref()?;
                    let native_id = p.native_id.clone()?;
                    (&session_owner(s, &t.id) == thread).then(|| {
                        crate::provider::codex::KnownSubagent {
                            native_id,
                            tool_use_id: p.tool_use_id.clone(),
                            title: t.title.clone(),
                        }
                    })
                })
                .collect()
        })
    }

    /// A provider no longer waits for an answer to a request it sent.
    pub(crate) async fn close_request(&self, session: &ThreadId, native_id: &str) {
        let request = self.read(|s| {
            s.pending_requests(None)
                .find(|r| r.native_id == native_id && &session_owner(s, &r.thread_id) == session)
                .map(|r| r.id.clone())
        });
        if let Some(request_id) = request
            && let Err(e) = self.dispatch(Command::WithdrawRequest { request_id }).await
        {
            tracing::debug!(error = %e, "could not close a request");
        }
    }

    /// A provider's own subagent, from its parent's session (T3's provider-native subagent
    /// thread): started, its items, its outcome.
    pub(crate) async fn on_provider_subagent(
        &self,
        parent: &ThreadId,
        tool_use_id: &str,
        event: crate::provider::SubagentEvent,
    ) {
        use crate::provider::SubagentEvent;
        let child = self.provider_child(parent, tool_use_id);
        let open = |c: &ThreadId| self.read(|s| s.open_turn(c).map(|t| t.id.clone()));
        let command = match event {
            SubagentEvent::Started {
                title,
                prompt,
                prompt_item,
                native_id,
                parent: under,
            } => Command::StartProviderSubagent {
                parent_thread_id: under
                    .and_then(|call| self.provider_child(parent, &call))
                    .unwrap_or_else(|| parent.clone()),
                child_thread_id: child.unwrap_or_default(),
                tool_use_id: tool_use_id.to_owned(),
                native_id,
                title: child_title(Some(&title), &prompt),
                turn_id: ochre_core::TurnId::new(),
                item_id: prompt_item,
                prompt,
            },
            SubagentEvent::Item {
                id,
                kind,
                created_at,
            } => {
                let Some((child, turn)) = child.and_then(|c| open(&c).map(|t| (c, t))) else {
                    return;
                };
                let kind = crate::tool_images::kept(kind, &self.attachments_dir()).await;
                Command::RecordItem {
                    item: ochre_core::Item {
                        id,
                        thread_id: child,
                        turn_id: turn,
                        kind,
                        created_at,
                    },
                }
            }
            SubagentEvent::Request {
                native_id,
                kind,
                created_at,
            } => {
                let Some((child, turn)) = child.and_then(|c| open(&c).map(|t| (c, t))) else {
                    return;
                };
                Command::OpenRequest {
                    request: ochre_core::Request {
                        id: ochre_core::RequestId::new(),
                        thread_id: child,
                        turn_id: turn,
                        native_id,
                        kind,
                        decision: None,
                        created_at,
                    },
                }
            }
            SubagentEvent::Finished { status, result } => {
                let Some((child, turn)) = child.and_then(|c| open(&c).map(|t| (c, t))) else {
                    return;
                };
                // The answer its parent got, when the subagent did not already say it.
                let last = self.read(|s| {
                    s.items
                        .values()
                        .filter(|i| i.turn_id == turn)
                        .filter_map(|i| match &i.kind {
                            ItemKind::AssistantText { text } => Some(text.trim().to_owned()),
                            _ => None,
                        })
                        .next_back()
                });
                if let Some(text) =
                    result.filter(|r| !r.trim().is_empty() && Some(r.trim().to_owned()) != last)
                    && status == TurnStatus::Completed
                {
                    let _ = self
                        .dispatch(Command::RecordItem {
                            item: ochre_core::Item {
                                id: ochre_core::ItemId::new(),
                                thread_id: child.clone(),
                                turn_id: turn.clone(),
                                kind: ItemKind::AssistantText { text },
                                created_at: crate::provider::now_ms(),
                            },
                        })
                        .await;
                }
                Command::FinishTurn {
                    turn_id: turn,
                    status,
                }
            }
        };
        if let Err(e) = self.dispatch(command).await {
            tracing::debug!(error = %e, "dropped a subagent update");
        }
    }

    /// The Codex subagents under `thread` that still work: they can outlive the turn that started
    /// them, so a stop has to reach each.
    pub(crate) fn working_subagents(&self, thread: &ThreadId) -> Vec<ThreadId> {
        self.read(|s| {
            s.threads
                .values()
                .filter(|t| t.provider == ProviderKind::Codex && s.open_turn(&t.id).is_some())
                .filter(|t| is_subagent_under(s, &t.id, thread))
                .map(|t| t.id.clone())
                .collect()
        })
    }

    /// The parent's turn ended: its subagents still open end too, stopped with an interrupted
    /// parent, else failed.
    pub(crate) async fn close_provider_subagents(&self, parent: &ThreadId, status: &TurnStatus) {
        let open: Vec<ochre_core::TurnId> = self.read(|s| {
            s.threads
                .values()
                .filter(|t| t.provider_subagent.is_some() && &session_owner(s, &t.id) == parent)
                .filter_map(|t| s.open_turn(&t.id).map(|turn| turn.id.clone()))
                .collect()
        });
        for turn_id in open {
            let status = match status {
                TurnStatus::Interrupted => TurnStatus::Interrupted,
                _ => TurnStatus::Failed {
                    message: "The subagent did not finish before its parent's turn ended.".into(),
                },
            };
            let _ = self.dispatch(Command::FinishTurn { turn_id, status }).await;
        }
    }
}

/// The thread whose provider session `thread` works in: a provider's own subagent, at any depth,
/// runs in the session of the thread that started it.
pub(crate) fn session_owner(s: &State, thread: &ThreadId) -> ThreadId {
    let mut at = thread;
    for _ in 0..64 {
        match s.threads.get(at).and_then(|t| t.provider_subagent.as_ref()) {
            Some(p) => at = &p.parent_thread_id,
            None => break,
        }
    }
    at.clone()
}

/// Whether `thread` is a provider's own subagent of `root`, at any depth.
fn is_subagent_under(s: &State, thread: &ThreadId, root: &ThreadId) -> bool {
    let up = |t: &ThreadId| {
        let subagent = s.threads.get(t)?.provider_subagent.as_ref()?;
        Some(subagent.parent_thread_id.clone())
    };
    std::iter::successors(up(thread), up)
        .take(64)
        .any(|t| &t == root)
}

/// Wakes parents as their tasks settle or ask. A task a `wait` call left behind before Ochre
/// stopped wakes its parent now.
pub(crate) async fn run(ochre: Ochre) {
    let mut rx = ochre.subscribe();
    let left: Vec<ThreadId> = ochre.read(|s| {
        s.threads
            .values()
            .filter(|t| {
                t.delegated_from
                    .as_ref()
                    .is_some_and(|d| !d.delivered && !d.wake)
            })
            .map(|t| t.id.clone())
            .collect()
    });
    for child in left {
        ochre.set_delivery(&child, true, false).await;
        ochre.deliver(&child).await;
    }
    ochre.sweep_tasks().await;
    loop {
        let events = match rx.recv().await {
            Ok(Update::Committed(events)) => events,
            Ok(_) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                ochre.sweep_tasks().await;
                continue;
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        };
        for e in events.iter() {
            match e {
                Event::TurnUpserted { turn } if !turn.status.is_open() => {
                    let child = ochre.read(|s| {
                        s.threads
                            .get(&turn.thread_id)
                            .filter(|t| t.delegated_from.is_some())
                            .map(|t| t.id.clone())
                    });
                    if let Some(child) = child {
                        ochre.on_task_turn_ended(&child, &turn.id).await;
                    }
                    if let Some((task, delay)) = ochre.read(|s| Ochre::failed_wake(s, turn)) {
                        ochre.retry_wake(turn.id.clone(), task, delay);
                    }
                }
                Event::RequestUpserted { request }
                    if request.decision.is_none()
                        && !request.by_message()
                        && matches!(request.kind, RequestKind::Questions { .. }) =>
                {
                    ochre
                        .tell_parent_of_question(&request.thread_id, &request.id)
                        .await;
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn titles_follow_t3() {
        assert_eq!(super::child_title(None, "  fix the\n bug "), "fix the bug");
        let long = "x".repeat(100);
        let t = super::child_title(None, &long);
        assert_eq!(t.chars().count(), 72);
        assert!(t.ends_with("..."));
        assert_eq!(super::child_title(Some("Review"), "ignored"), "Review");
    }
}
