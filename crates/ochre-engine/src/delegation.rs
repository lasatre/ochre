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
        let same = provider == parent.provider;
        let model = args
            .model
            .clone()
            .or_else(|| same.then(|| parent.model.clone()).flatten());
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
        let prompt = match args.role.as_deref().filter(|r| *r != "general") {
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

    /// A task stopped on purpose hands nothing back.
    pub(crate) async fn mark_task_cancelled(&self, child: &ThreadId) {
        let _held = delivery().lock().await;
        self.set_delivery(child, false, true).await;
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
                let open = turns.iter().find(|t| t.status.is_open());
                let pending: Vec<_> = s.pending_requests(Some(task)).collect();
                let has_pending_question = pending
                    .iter()
                    .any(|r| matches!(r.kind, RequestKind::Questions { .. }));
                let pending_approval = pending
                    .iter()
                    .filter(|r| matches!(r.kind, RequestKind::ToolApproval { .. }))
                    .min_by_key(|r| r.created_at)
                    .map(|r| json!({ "request_id": r.id, "kind": "tool-approval", "turn_id": r.turn_id }));
                let children_open = crate::thread_run::delegated_work_open(s, task);
                let (status, work_state) = match (open, turns.last()) {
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
                    let last = turns.last();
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
            tokio::spawn(async move {
                let _held = delivery().lock().await;
                let wake = ochre
                    .read(|s| {
                        s.threads
                            .get(&task)?
                            .delegated_from
                            .as_ref()
                            .map(|d| d.wake)
                    })
                    .unwrap_or(true);
                ochre.set_delivery(&task, wake, true).await;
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
        let Some((d, title, settled)) = self.read(|s| {
            let t = s.threads.get(child)?;
            let settled = s.open_turn(child).is_none()
                && s.turns_of(child).next().is_some()
                && !crate::thread_run::delegated_work_open(s, child);
            Some((t.delegated_from.clone()?, t.title.clone(), settled))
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
        let text = format!(
            "Delegated task {child} ({title}) in child thread {child} [{}]:\n{result}",
            view.status
        );
        self.set_delivery(child, true, true).await;
        if let Err(e) = self.send(&d.parent_thread_id, &text).await {
            tracing::warn!(error = %e, "could not wake the parent of a delegated task");
        }
    }

    /// A child asks a question it cannot go on without: its parent is told (T3's
    /// `DelegatedTaskQuestionReactor`).
    async fn tell_parent_of_question(&self, child: &ThreadId, request: &ochre_core::RequestId) {
        let Some(parent) = self.read(|s| {
            let t = s.threads.get(child)?;
            let d = t.delegated_from.as_ref()?;
            s.threads
                .get(&d.parent_thread_id)
                .filter(|p| !p.archived)
                .map(|p| p.id.clone())
        }) else {
            return;
        };
        let text = format!(
            "Delegated task {child} is blocked on a question and cannot continue until it is answered. Read it with request_list, thread_id {child}, request {request}. Answer it with request_respond when the answer follows from the task or the user's instructions; otherwise ask the user, then answer it. If it is no longer pending, it was answered or dismissed."
        );
        if let Err(e) = self.send(&parent, &text).await {
            tracing::warn!(error = %e, "could not tell the parent of a delegated task's question");
        }
    }
}

impl Ochre {
    fn provider_child(&self, parent: &ThreadId, tool_use_id: &str) -> Option<ThreadId> {
        self.read(|s| {
            s.threads
                .values()
                .find(|t| {
                    t.provider_subagent.as_ref().is_some_and(|p| {
                        &p.parent_thread_id == parent && p.tool_use_id == tool_use_id
                    })
                })
                .map(|t| t.id.clone())
        })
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
            } => Command::StartProviderSubagent {
                parent_thread_id: parent.clone(),
                child_thread_id: child.unwrap_or_default(),
                tool_use_id: tool_use_id.to_owned(),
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

    /// The parent's turn ended: its subagents still open end too, stopped with an interrupted
    /// parent, else failed.
    pub(crate) async fn close_provider_subagents(&self, parent: &ThreadId, status: &TurnStatus) {
        let open: Vec<ochre_core::TurnId> = self.read(|s| {
            s.threads
                .values()
                .filter(|t| {
                    t.provider_subagent
                        .as_ref()
                        .is_some_and(|p| &p.parent_thread_id == parent)
                })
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
    loop {
        let events = match rx.recv().await {
            Ok(Update::Committed(events)) => events,
            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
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
                        ochre.deliver(&child).await;
                    }
                }
                Event::RequestUpserted { request }
                    if request.decision.is_none()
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
