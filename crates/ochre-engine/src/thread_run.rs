//! What T3's `t3_thread_wait`, `t3_thread_send`, `t3_thread_interrupt` and `task_cancel` do to a
//! thread's turns (a T3 "run" is an Ochre turn): waiting for one or for the work it delegated,
//! sending in a mode, interrupting one turn or stopping the whole thread.

use std::time::Duration;

use ochre_core::{
    Command, CommandError, ItemKind, Notification, State, ThreadActivity, ThreadId, Turn, TurnId,
    TurnStatus,
};
use serde_json::Value;

use crate::steers::SteerFrom;
use crate::{Ochre, OchreError};

/// T3's `DEFAULT_WAIT_TIMEOUT_MS` and `MAX_WAIT_TIMEOUT_MS` for `thread_wait`.
pub const DEFAULT_WAIT_MS: u64 = 30_000;
pub const MAX_THREAD_WAIT_MS: u64 = 45_000;

/// How a turn stands, as T3 words a run's outcome.
pub fn turn_status(s: &State, turn: &Turn) -> &'static str {
    match &turn.status {
        TurnStatus::Queued => "queued",
        TurnStatus::Running if s.waits_on_request(&turn.thread_id) => "waiting",
        TurnStatus::Running => "running",
        TurnStatus::Completed => "completed",
        TurnStatus::Failed { .. } => "failed",
        TurnStatus::Interrupted => "interrupted",
    }
}

/// How long a launch notice waits for the launched thread (T3's `NOTICE_WAIT_MS`).
const LAUNCH_NOTICE_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

/// What a force stop did (T3's `OrchestrationV2ForceStopThreadResult`).
#[derive(Clone, Debug)]
pub struct ForceStopped {
    /// `released`: the thread's agent session was let go.
    pub outcome: &'static str,
    /// Other threads served by the same agent process; always empty here.
    pub shared_with: Vec<ThreadId>,
}

#[derive(Clone, Debug, Default)]
pub struct WaitRun {
    pub run_id: Option<TurnId>,
    pub timeout: Duration,
    pub until_delegated_work_settled: bool,
    pub until_output: bool,
}

#[derive(Clone, Debug)]
pub struct WaitOutcome {
    pub run_id: Option<TurnId>,
    pub status: &'static str,
    pub activity: ThreadActivity,
    pub timed_out: bool,
    pub result_run: Option<(TurnId, &'static str)>,
    pub output: Option<Value>,
}

/// The threads this one delegated tasks to whose work or hand-over is not finished.
pub(crate) fn delegated_work_open(s: &State, thread: &ThreadId) -> bool {
    s.threads.values().any(|c| {
        let Some(d) = c.delegated_from.as_ref() else {
            return false;
        };
        if &d.parent_thread_id != thread {
            return false;
        }
        // Running, or settled with a result the parent has not been handed yet.
        s.open_turn(&c.id).is_some()
            || (d.wake && !d.delivered && s.turns_of(&c.id).next().is_some())
    })
}

fn output_of(s: &State, thread: &ThreadId) -> Option<Option<Value>> {
    s.turns_of(thread)
        .filter(|t| t.output.schema.is_some())
        .max_by(|a, b| a.id.cmp(&b.id))
        .map(|t| t.output.value.clone())
}

impl Ochre {
    /// T3's `waitForThread`: until the run (the latest when none is named) finishes or the
    /// thread waits on a request, and with the options until its delegated work settled or its
    /// result as data arrived. Gives up at the timeout.
    pub async fn wait_run(
        &self,
        thread_id: &ThreadId,
        options: WaitRun,
    ) -> Result<WaitOutcome, OchreError> {
        let mut rx = self.subscribe();
        let settling = self.steers_settling();
        let deadline = tokio::time::Instant::now() + options.timeout;
        // "Send now" moves a queued message into the running turn, which then answers it; it moves
        // on to a turn of its own when that one ends without reading it (T3 follows it too).
        let message = options
            .run_id
            .as_ref()
            .and_then(|id| self.followed_message(id));
        let now_in = |s: &State, id: &TurnId| match s.turns.get(id) {
            Some(_) => Some(id.clone()),
            None => {
                let item = s.items.get(message.as_ref()?)?;
                (&item.thread_id == thread_id).then(|| item.turn_id.clone())
            }
        };
        let target = match &options.run_id {
            Some(id) => {
                let found = self.read(|s| {
                    now_in(s, id)
                        .and_then(|id| s.turns.get(&id))
                        .is_some_and(|t| &t.thread_id == thread_id)
                });
                if !found {
                    return Err(
                        CommandError::NotFound(format!("run {id} of thread {thread_id}")).into(),
                    );
                }
                Some(id.clone())
            }
            None => None,
        };
        loop {
            let settled = settling.notified();
            tokio::pin!(settled);
            settled.as_mut().enable();
            // Asked before the turn is looked at: a message found unread in between has moved.
            let in_turn = target.as_ref().and_then(|id| self.read(|s| now_in(s, id)));
            let unsettled = message
                .as_ref()
                .is_some_and(|m| self.may_move_on(m, in_turn.as_ref()));
            let (activity, finished, outcome_turn) = self
                .read(|s| {
                    if !s.threads.contains_key(thread_id) {
                        return None;
                    }
                    let activity = s.activity(thread_id);
                    let latest = s.turns_of(thread_id).max_by(|a, b| a.id.cmp(&b.id));
                    let watched = match &target {
                        Some(id) => now_in(s, id).and_then(|id| s.turns.get(&id)),
                        None => latest,
                    };
                    let run_done = match &target {
                        Some(_) => watched.is_none_or(|t| !t.status.is_open()),
                        None => activity != ThreadActivity::Running,
                    } || activity == ThreadActivity::WaitingOnRequest;
                    // A queued message removed before it ran has no answer; another turn's reply
                    // is not it.
                    if target.is_some() && watched.is_none() {
                        return Some((activity, true, target.clone().map(|id| (id, "cancelled"))));
                    }
                    let ended = watched.is_some_and(|t| !t.status.is_open());
                    let mut finished = run_done && !(unsettled && ended);
                    if finished && options.until_output {
                        finished = output_of(s, thread_id) != Some(None);
                    }
                    if finished && options.until_delegated_work_settled {
                        finished =
                            activity == ThreadActivity::Idle && !delegated_work_open(s, thread_id);
                    }
                    Some((
                        activity,
                        finished,
                        watched.map(|t| (t.id.clone(), turn_status(s, t))),
                    ))
                })
                .ok_or_else(|| CommandError::NotFound(format!("thread {thread_id}")))?;
            let timed_out = !finished && tokio::time::Instant::now() >= deadline;
            if finished || timed_out {
                return Ok(self.read(|s| {
                    let result_run = (finished && options.until_delegated_work_settled)
                        .then(|| {
                            if let Some((id, "cancelled")) = &outcome_turn {
                                return Some((id.clone(), "cancelled"));
                            }
                            s.turns_of(thread_id)
                                .filter(|t| !t.status.is_open() && t.idle_compaction.is_none())
                                .max_by(|a, b| a.id.cmp(&b.id))
                                .map(|t| (t.id.clone(), turn_status(s, t)))
                        })
                        .flatten();
                    WaitOutcome {
                        run_id: outcome_turn.as_ref().map(|(id, _)| id.clone()),
                        status: outcome_turn.map_or("idle", |(_, status)| status),
                        activity,
                        timed_out,
                        result_run,
                        output: target
                            .as_ref()
                            .and_then(|id| s.turns.get(&now_in(s, id)?))
                            .map(|t| t.output.value.clone())
                            .unwrap_or_else(|| output_of(s, thread_id).flatten()),
                    }
                }));
            }
            let news = async {
                tokio::select! {
                    news = rx.recv() => news.map(|_| ()),
                    () = settled => Ok(()),
                }
            };
            if let Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) =
                tokio::time::timeout_at(deadline, news).await
            {
                tokio::time::sleep_until(deadline).await;
            }
        }
    }

    /// Replaces a queued message's text (T3's queue `edit`).
    pub async fn edit_queued(&self, turn_id: &TurnId, text: &str) -> Result<(), OchreError> {
        self.dispatch(Command::EditQueuedTurn {
            turn_id: turn_id.clone(),
            text: text.to_owned(),
        })
        .await
    }

    /// Moves a queued message before another, or to the end (T3's queue `reorder`).
    pub async fn reorder_queued(
        &self,
        turn_id: &TurnId,
        before: Option<&TurnId>,
    ) -> Result<(), OchreError> {
        self.dispatch(Command::ReorderQueuedTurn {
            turn_id: turn_id.clone(),
            before: before.cloned(),
        })
        .await
    }

    /// T3's `t3_thread_interrupt` without `stop`: the running turn (or `turn_id`) is interrupted
    /// and the queue goes on. Returns the turn it interrupted, if any.
    pub async fn interrupt_run(
        &self,
        thread_id: &ThreadId,
        turn_id: Option<&TurnId>,
        reason: Option<&str>,
    ) -> Result<Option<TurnId>, OchreError> {
        let running = self
            .read(|s| {
                s.threads.contains_key(thread_id).then(|| {
                    s.turns_of(thread_id)
                        .filter(|t| t.status.is_open() && !t.waiting)
                        .find(|t| turn_id.is_none_or(|id| &t.id == id))
                        .map(|t| t.id.clone())
                })
            })
            .ok_or_else(|| CommandError::NotFound(format!("thread {thread_id}")))?;
        if running.is_some() {
            self.dispatch(Command::InterruptRun {
                thread_id: thread_id.clone(),
                turn_id: running.clone(),
                reason: reason.map(str::to_owned),
            })
            .await?;
        }
        Ok(running)
    }

    /// The Stop button as an agent presses it, with the reason it gave.
    pub async fn stop_thread(
        &self,
        thread_id: &ThreadId,
        reason: Option<&str>,
    ) -> Result<Option<TurnId>, OchreError> {
        self.stop_with_tasks(thread_id, |thread_id| Command::Stop {
            thread_id,
            reason: reason.map(str::to_owned),
        })
        .await
    }

    /// The Stop button, as T3's `thread.stop` plus `stopDelegatedTasks`: `stop` interrupts the
    /// running turn and holds the queue; the thread's pull request watches end, and every task
    /// it delegated is stopped the same way, and theirs in turn, with the subagents and commands
    /// Codex left running. No stopped task reports to its parent, except `thread_id` itself.
    /// Returns the turn it interrupted, if any.
    pub(crate) async fn stop_with_tasks(
        &self,
        thread_id: &ThreadId,
        stop: impl Fn(ThreadId) -> Command,
    ) -> Result<Option<TurnId>, OchreError> {
        let mut stopped = None;
        let mut pending = vec![thread_id.clone()];
        let mut seen = std::collections::HashSet::new();
        while let Some(thread) = pending.pop() {
            if !seen.insert(thread.clone()) {
                continue;
            }
            let running = self.read(|s| {
                s.turns_of(&thread)
                    .find(|t| t.status.is_open() && !t.waiting)
                    .map(|t| t.id.clone())
            });
            let subagents = self.working_subagents(&thread);
            if thread == *thread_id {
                self.dispatch(stop(thread.clone())).await?;
                stopped = running;
            } else if let Err(e) = self.stop_quietly(&thread, stop(thread.clone())).await {
                tracing::warn!(error = %e, %thread, "could not stop a delegated task");
            }
            self.stop_background(&thread);
            pending.extend(subagents);
            // Its watches end; the links stay.
            if let Err(e) = self.stop_pull_request_watches(&thread).await {
                tracing::warn!(error = %e, "could not end the pull request watches on stop");
            }
            pending.extend(self.read(|s| {
                s.threads
                    .values()
                    .filter(|c| {
                        c.delegated_from
                            .as_ref()
                            .is_some_and(|d| d.parent_thread_id == thread)
                    })
                    .map(|c| c.id.clone())
                    .collect::<Vec<_>>()
            }));
        }
        Ok(stopped)
    }

    /// T3's `t3_thread_force_stop`: after Stop was ignored, ends the run and lets go of the
    /// thread's agent process (T3 kills its process group). Refused when a newer run has started
    /// since, so a stale request never stops fresh work. Ochre's sessions are one per thread, so
    /// none is ever shared with another thread.
    pub async fn force_stop(
        &self,
        thread_id: &ThreadId,
        run_id: &TurnId,
    ) -> Result<ForceStopped, OchreError> {
        let superseded = self
            .read(|s| {
                let run = s.turns.get(run_id).filter(|t| &t.thread_id == thread_id)?;
                let began = |t: &Turn| t.started_at.unwrap_or(t.created_at);
                Some(s.turns_of(thread_id).any(|t| {
                    t.id != *run_id && !t.waiting && (began(t), &t.id) > (began(run), run_id)
                }))
            })
            .ok_or_else(|| CommandError::NotFound(format!("run {run_id} of thread {thread_id}")))?;
        if superseded {
            return Err(CommandError::Conflict(
                "A new turn started, so nothing was force stopped.".into(),
            )
            .into());
        }
        self.disconnect_session(thread_id).await?;
        Ok(ForceStopped {
            outcome: "released",
            shared_with: Vec::new(),
        })
    }

    /// T3's `notifyOnCompletion` for a launched thread: once its first run and the work it
    /// delegated end, one message tells `caller` how it ended, into its running turn when it can
    /// take it. Best effort and
    /// detached from the tool call: a restart, an archived or deleted caller, or any error
    /// drops it.
    pub fn notify_when_launch_ends(
        &self,
        caller: ThreadId,
        launched: ThreadId,
        run_id: TurnId,
        link: Option<String>,
    ) {
        let ochre = self.clone();
        tokio::spawn(async move {
            let waited = ochre
                .wait_run(
                    &launched,
                    WaitRun {
                        run_id: Some(run_id),
                        timeout: LAUNCH_NOTICE_WAIT,
                        until_delegated_work_settled: true,
                        until_output: false,
                    },
                )
                .await;
            let Ok(waited) = waited else {
                return;
            };
            if waited.timed_out {
                return;
            }
            let status = waited
                .result_run
                .map_or(waited.status, |(_, status)| status);
            let reachable = ochre.read(|s| s.threads.get(&caller).is_some_and(|t| !t.archived));
            if !reachable {
                return;
            }
            let outcome = match status {
                "completed" => "completed",
                "failed" => "failed",
                _ => "updated",
            };
            let text = format!(
                "The thread you launched, {}, ended: {status}. Read it with thread_read thread_id {launched}.",
                link.as_deref().unwrap_or(launched.as_str())
            );
            let notification = Notification {
                outcome: outcome.into(),
                summary: format!("Launched thread {status}"),
                pull_requests: Vec::new(),
                task: None,
            };
            let sent = ochre.send_notice(&caller, &text, notification, false).await;
            if let Err(e) = sent {
                tracing::debug!(error = %e, "dropped a launch notice");
            }
        });
    }

    /// Whether the thread has a turn still to run or running.
    pub fn has_open_turn(&self, thread_id: &ThreadId) -> bool {
        self.read(|s| s.open_turn(thread_id).is_some())
    }

    /// The text of a turn's first user message.
    pub fn turn_message(&self, turn_id: &TurnId) -> Option<String> {
        self.read(|s| {
            s.items.values().find_map(|i| match &i.kind {
                ItemKind::UserMessage { text } if &i.turn_id == turn_id => Some(text.clone()),
                _ => None,
            })
        })
    }

    /// T3's `t3_thread_send`: a message in a mode. `auto` starts an idle thread, steers a
    /// running turn that can take it, or queues. `queue` is a new turn, behind a running one.
    /// `steer` joins the running turn. `restart` interrupts the running turn first.
    pub async fn send_in_mode(
        &self,
        thread_id: &ThreadId,
        text: &str,
        mode: SendMode,
        fresh: bool,
        output_schema: Option<Value>,
    ) -> Result<SendOutcome, OchreError> {
        self.send_from(None, thread_id, text, mode, fresh, output_schema)
            .await
    }

    /// [`Ochre::send_in_mode`] for the agent of `sender`: its automatic messages keep their
    /// order, and it hears when Stop dropped one.
    pub async fn send_from(
        &self,
        sender: Option<&ThreadId>,
        thread_id: &ThreadId,
        text: &str,
        mode: SendMode,
        fresh: bool,
        output_schema: Option<Value>,
    ) -> Result<SendOutcome, OchreError> {
        let (provider, running, child) = self
            .read(|s| {
                let t = s.threads.get(thread_id)?;
                Some((
                    t.provider,
                    s.open_turn(thread_id).map(|t| t.id.clone()),
                    t.delegated_from.is_some(),
                ))
            })
            .ok_or_else(|| CommandError::NotFound(format!("thread {thread_id}")))?;
        let plain = !fresh && output_schema.is_none();
        if mode == SendMode::Steer && !plain {
            return Err(CommandError::Invalid(
                "A fresh session or a result as data is sent on its own: it never steers.".into(),
            )
            .into());
        }
        let steers = plain
            && running.is_some()
            && crate::provider::capabilities(provider).steer
            && match mode {
                SendMode::Steer => true,
                SendMode::Auto => !self.queue_goes_first(thread_id, sender),
                SendMode::Queue | SendMode::Restart => false,
            };
        let send = async {
            let mut delivery = "started";
            if mode == SendMode::Restart
                && let Some(turn) = &running
            {
                // What the agent has not read yet of the turn that ends goes on with it.
                self.note_restarting(turn);
                self.interrupt_run(thread_id, Some(turn), Some("restarted by a new message"))
                    .await?;
                delivery = "restarted";
            }
            // A goal command never joins the running turn.
            if steers && ochre_core::parse_goal_command(text).is_some() {
                self.steer(thread_id, text).await?;
                let latest = self.read(|s| s.turns_of(thread_id).last().map(|t| t.id.clone()));
                let turn = latest.or_else(|| running.clone()).unwrap_or_default();
                return Ok((turn, "steered"));
            }
            if steers
                && let Some(turn) = self
                    .steer_running(thread_id, text, SteerFrom::Agent(sender.cloned()))
                    .await?
            {
                return Ok((turn, "steered"));
            }
            let id = match (fresh, output_schema) {
                (_, Some(schema)) => self.send_for_output(thread_id, text, schema).await?,
                (true, None) => self.send_fresh(thread_id, text).await?,
                (false, None) => self.send(thread_id, text).await?,
            };
            if mode != SendMode::Queue {
                self.note_agent_turn(&id, sender);
            }
            if delivery != "restarted" {
                let waiting = self.read(|s| s.turns.get(&id).is_some_and(|t| t.waiting));
                delivery = if waiting { "queued" } else { "started" };
            }
            Ok((id, delivery))
        };
        // A send to a delegated task's thread starts that task again, and its result is handed
        // back once more.
        let (turn_id, delivery) = if child {
            self.send_to_task(thread_id, send).await?
        } else {
            send.await?
        };
        Ok(self.read(|s| SendOutcome {
            message_id: s.items.values().find_map(|i| match &i.kind {
                ItemKind::UserMessage { .. } if i.turn_id == turn_id => Some(i.id.to_string()),
                _ => None,
            }),
            status: s
                .turns
                .get(&turn_id)
                .map_or("queued", |t| turn_status(s, t)),
            task_id: child.then(|| thread_id.clone()),
            delivery,
            turn_id,
        }))
    }
    /// T3's `t3_background_wait`: the thread waits on the background tasks it started (the turn
    /// stays open until they report finished), or stops waiting on them. Claude Code only: it
    /// is the session that reports its tasks. Returns the task ids it knows and those it does
    /// not.
    pub async fn await_background(
        &self,
        thread_id: &ThreadId,
        task_ids: &[String],
        waiting: bool,
        needs_user: bool,
    ) -> Result<(Vec<String>, Vec<String>), OchreError> {
        let provider = self
            .read(|s| s.threads.get(thread_id).map(|t| t.provider))
            .ok_or_else(|| CommandError::NotFound(format!("thread {thread_id}")))?;
        if provider != ochre_core::ProviderKind::ClaudeCode {
            return Err(CommandError::Invalid(
                "This thread's agent does not report background tasks.".into(),
            )
            .into());
        }
        let tx = self
            .inner
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(thread_id)
            .cloned()
            .ok_or_else(|| {
                OchreError::from(CommandError::Invalid(
                    "The thread has no live session.".into(),
                ))
            })?;
        let (reply, answer) = tokio::sync::oneshot::channel();
        tx.send(crate::provider::SessionInput::Control {
            request: serde_json::json!({
                "subtype": "ochre_await_background",
                "task_ids": task_ids,
                "waiting": waiting,
                "needs_user": needs_user,
            }),
            reply,
        })
        .map_err(|_| CommandError::Invalid("The session has stopped.".into()))?;
        let value = tokio::time::timeout(Duration::from_secs(10), answer)
            .await
            .map_err(|_| CommandError::Invalid("The session did not answer in time.".into()))?
            .map_err(|_| CommandError::Invalid("The session has stopped.".into()))?
            .map_err(CommandError::Invalid)?;
        let list = |key: &str| -> Vec<String> {
            value[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        };
        Ok((list("matched"), list("unmatched")))
    }

    /// Whether the thread's agent has ended its open turn, which only waits on background tasks.
    pub(crate) fn rests(&self, thread_id: &ThreadId) -> bool {
        self.read(|s| {
            s.activity(thread_id) == ochre_core::ThreadActivity::Running
                && s.threads
                    .get(thread_id)
                    .is_some_and(|t| t.track.background.turn_over)
        })
    }

    /// Ends the open turn of a thread that [`Self::rests`]. Should the session not answer, the
    /// next message waits behind that turn.
    pub(crate) async fn end_resting(&self, thread_id: &ThreadId) {
        if !self.rests(thread_id) {
            return;
        }
        let Some(tx) = self.session_sender(thread_id) else {
            return;
        };
        let (reply, answer) = tokio::sync::oneshot::channel();
        let request = serde_json::json!({ "subtype": "ochre_end_resting" });
        if tx
            .send(crate::provider::SessionInput::Control { request, reply })
            .is_ok()
        {
            let _ = tokio::time::timeout(Duration::from_secs(10), answer).await;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendMode {
    Auto,
    Queue,
    Steer,
    Restart,
}

#[derive(Clone, Debug)]
pub struct SendOutcome {
    pub turn_id: TurnId,
    pub message_id: Option<String>,
    pub status: &'static str,
    pub delivery: &'static str,
    /// The task a send to a delegated child's thread starts.
    pub task_id: Option<ThreadId>,
}
