//! Messages written into a running turn: who sent each, and what happens to one the agent never
//! read. A steer is only on its way when the send returns; the provider session says later which
//! ones its agent did not take ([`SessionOutput::SteersUnread`](crate::provider::SessionOutput)).

use std::collections::{HashMap, HashSet};

use ochre_core::{
    Command, CommandError, ItemId, ItemKind, Millis, Notification, State, ThreadId, TurnId,
    TurnStatus,
};

use crate::{Ochre, OchreError};

/// T3's `QUEUED_TURN_STEER_WINDOW_MS`: once a queued message waited this long, agents' messages
/// queue behind it, so a stream of steers cannot keep the running turn alive.
const QUEUED_TURN_STEER_WINDOW_MS: Millis = 5 * 60_000;

/// Who writes into the turn.
#[derive(Clone, Debug)]
pub enum SteerFrom {
    User,
    /// An agent, by its thread when it has one, or a schedule.
    Agent(Option<ThreadId>),
    /// Ochre's own news for the agent, which must arrive.
    Notice(Notification),
}

/// What the engine remembers about messages until their turn is over. Lost in a restart, which
/// ends the turns too.
#[derive(Default)]
pub(crate) struct Book {
    /// The steers not sent by the user, with the turn they were written into.
    steers: HashMap<ItemId, (ThreadId, TurnId, SteerFrom)>,
    /// Turns an agent's message started or queued, and its thread.
    agent_turns: HashMap<TurnId, Option<ThreadId>>,
    /// Turns stopped to make room for another message, whose unread steers go on.
    restarting: HashSet<TurnId>,
    /// Queued messages nobody typed that are sent into the running turn.
    unattended: HashSet<ItemId>,
    /// The message of each queued turn that was sent into a running one, which removed the turn:
    /// whoever waits for that turn waits for its message.
    promoted: HashMap<TurnId, ItemId>,
    /// Promoted messages whose session has not said yet whether it took them.
    on_the_way: HashSet<ItemId>,
    settled: std::sync::Arc<tokio::sync::Notify>,
}

/// The message that starts a turn.
fn message_of(s: &State, turn_id: &TurnId) -> Option<ItemId> {
    let turn = s.turns.get(turn_id)?;
    s.items_of(&turn.thread_id)
        .find(|i| &i.turn_id == turn_id && matches!(i.kind, ItemKind::UserMessage { .. }))
        .map(|i| i.id.clone())
}

impl Ochre {
    fn steer_book(&self) -> std::sync::MutexGuard<'_, Book> {
        self.inner.steers.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Writes a message into the thread's running turn. `None` when none runs that takes one.
    pub(crate) async fn steer_running(
        &self,
        thread_id: &ThreadId,
        text: &str,
        from: SteerFrom,
    ) -> Result<Option<TurnId>, OchreError> {
        let Some(turn) = self.read(|s| {
            let t = s.threads.get(thread_id)?;
            let running = s
                .turns_of(thread_id)
                .find(|t| t.status == TurnStatus::Running)?;
            crate::provider::capabilities(t.provider)
                .steer
                .then(|| running.id.clone())
        }) else {
            return Ok(None);
        };
        let item_id = ItemId::new();
        let by_user = matches!(from, SteerFrom::User);
        let notification = match &from {
            SteerFrom::Notice(n) => Some(n.clone()),
            _ => None,
        };
        if !by_user {
            self.steer_book()
                .steers
                .insert(item_id.clone(), (thread_id.clone(), turn.clone(), from));
        }
        let sent = self
            .dispatch(Command::SteerMessage {
                thread_id: thread_id.clone(),
                item_id: item_id.clone(),
                text: text.into(),
                by_user,
                notification,
            })
            .await;
        match sent {
            Ok(()) => Ok(Some(
                self.read(|s| s.items.get(&item_id).map(|i| i.turn_id.clone()))
                    .unwrap_or(turn),
            )),
            Err(e) => {
                self.steer_book().steers.remove(&item_id);
                // The turn ended since the look above.
                if matches!(&e, OchreError::Command(CommandError::Conflict(_))) {
                    return Ok(None);
                }
                Err(e)
            }
        }
    }

    /// Runs `command` for news that joins the thread's running turn as a new item; false when no
    /// turn takes it, one that only waits on background work included.
    pub(crate) async fn steer_notice(
        &self,
        thread_id: &ThreadId,
        text: &str,
        notification: &Notification,
        command: impl FnOnce(ItemId) -> Command,
    ) -> bool {
        if self.rests(thread_id) || !self.unattended_steer_ok(thread_id, Some(text)) {
            return false;
        }
        let Some(turn) = self.read(|s| {
            let mut turns = s.turns_of(thread_id);
            let running = turns.find(|t| t.status == TurnStatus::Running)?;
            Some(running.id.clone())
        }) else {
            return false;
        };
        let item_id = ItemId::new();
        let from = SteerFrom::Notice(notification.clone());
        // Known before it is sent: a turn that ends without reading it hands it back.
        self.steer_book()
            .steers
            .insert(item_id.clone(), (thread_id.clone(), turn, from));
        let sent = self.dispatch(command(item_id.clone())).await;
        if sent.is_err() {
            self.steer_book().steers.remove(&item_id);
        }
        sent.is_ok()
    }

    /// Ochre's news for a thread's agent: into the running turn when that can take it (with
    /// `only_goal`, only while a goal keeps the turn going), else as a message behind it.
    pub(crate) async fn send_notice(
        &self,
        thread_id: &ThreadId,
        text: &str,
        notification: Notification,
        only_goal: bool,
    ) -> Result<(), OchreError> {
        let goal = self.read(|s| {
            s.threads
                .get(thread_id)
                .and_then(|t| t.goal.as_ref())
                .is_some_and(|g| g.status == ochre_core::GoalStatus::Active)
        });
        if (goal || !only_goal)
            && self.unattended_steer_ok(thread_id, Some(text))
            && let Ok(Some(_)) = self
                .steer_running(thread_id, text, SteerFrom::Notice(notification.clone()))
                .await
        {
            return Ok(());
        }
        self.dispatch(Command::SendMessage {
            thread_id: thread_id.clone(),
            turn_id: TurnId::new(),
            item_id: ItemId::new(),
            text: text.to_owned(),
            scheduled_task_id: None,
            output_schema: None,
            notification: Some(notification),
            selection: None,
        })
        .await
    }

    /// The session of `turn_id` says its agent never read `items`. `ended` is how the turn ends
    /// with it; without, the turn was over before the steer came.
    pub(crate) async fn steers_unread(
        &self,
        thread_id: &ThreadId,
        turn_id: &TurnId,
        items: Vec<ItemId>,
        ended: Option<TurnStatus>,
    ) {
        let ended = ended
            .or_else(|| self.read(|s| s.turns.get(turn_id).map(|t| t.status.clone())))
            .unwrap_or(TurnStatus::Completed);
        let restarting = self.steer_book().restarting.contains(turn_id);
        // Newest first: each goes ahead of the queue, so they end up in the order sent.
        for item_id in items.into_iter().rev() {
            let from = self.steer_book().steers.remove(&item_id).map(|(_, _, f)| f);
            let stopped = matches!(ended, TurnStatus::Interrupted) && !restarting;
            let broke = matches!(ended, TurnStatus::Failed { .. });
            let (notification, held) = match from {
                Some(SteerFrom::Notice(n)) => (Some(n), stopped || broke),
                Some(SteerFrom::Agent(sender)) if stopped => {
                    self.cancel_steer(&item_id).await;
                    if let Some(sender) = sender {
                        self.tell_sender(&sender, thread_id, &item_id).await;
                    }
                    continue;
                }
                // Stop drops what was on its way, and a turn that broke keeps it on show.
                _ if stopped || broke => {
                    self.cancel_steer(&item_id).await;
                    continue;
                }
                _ => (None, false),
            };
            let requeued = self
                .dispatch(Command::RequeueSteer {
                    item_id,
                    turn_id: TurnId::new(),
                    notification,
                    held,
                })
                .await;
            if let Err(e) = requeued {
                tracing::warn!(error = %e, "could not send an unread steer again");
            }
        }
    }

    async fn cancel_steer(&self, item_id: &ItemId) {
        let command = Command::CancelSteer {
            item_id: item_id.clone(),
        };
        if let Err(e) = self.dispatch(command).await {
            tracing::warn!(error = %e, "could not record a cancelled steer");
        }
    }

    /// The thread that sent a steer was told "steered" and moved on (T3's
    /// `notifyDroppedSteerSenders`).
    async fn tell_sender(&self, sender: &ThreadId, thread_id: &ThreadId, item_id: &ItemId) {
        let Some(text) = self.read(|s| match &s.items.get(item_id)?.kind {
            ItemKind::UserMessage { text } => Some(text.clone()),
            _ => None,
        }) else {
            return;
        };
        let there = self.read(|s| s.threads.get(sender).is_some_and(|t| !t.archived));
        if sender == thread_id || !there {
            return;
        }
        let told = self
            .dispatch(Command::SendMessage {
                thread_id: sender.clone(),
                turn_id: TurnId::new(),
                item_id: ItemId::new(),
                text: format!(
                    "Your steer to thread {thread_id} may not have been delivered: Stop ended its turn before the agent confirmed reading it, though the agent may already have acted on it. Read that thread with thread_read before you send it again with thread_send: \"{text}\""
                ),
                scheduled_task_id: None,
                output_schema: None,
                notification: Some(Notification {
                    outcome: "updated".into(),
                    summary: "Steer delivery not confirmed".into(),
                    pull_requests: Vec::new(),
                    task: None,
                }),
                selection: None,
            })
            .await;
        if let Err(e) = told {
            tracing::debug!(error = %e, "could not tell a sender its steer was dropped");
        }
    }

    /// A queued message is about to be steered, which removes the turn that says who sent it.
    pub(crate) fn note_queued_steer(&self, turn_id: &TurnId) {
        let item = self.read(|s| {
            let item = s.items.values().find(|i| &i.turn_id == turn_id)?;
            (!self.asked_by_a_person(s, turn_id)).then(|| item.id.clone())
        });
        if let Some(item) = item {
            self.steer_book().unattended.insert(item);
        }
    }

    /// A queued turn's message is about to go into the running turn.
    pub(crate) fn note_promoted(&self, turn_id: &TurnId) -> Option<ItemId> {
        let item = self.read(|s| message_of(s, turn_id))?;
        let mut book = self.steer_book();
        book.promoted.insert(turn_id.clone(), item.clone());
        book.on_the_way.insert(item.clone());
        Some(item)
    }

    pub(crate) fn steer_settled(&self, item_id: &ItemId) {
        let mut book = self.steer_book();
        if book.on_the_way.remove(item_id) {
            book.settled.notify_waiters();
        }
    }

    /// The message a wait for `turn_id` follows: the turn's own, or the one that left it.
    pub(crate) fn followed_message(&self, turn_id: &TurnId) -> Option<ItemId> {
        self.read(|s| message_of(s, turn_id))
            .or_else(|| self.steer_book().promoted.get(turn_id).cloned())
    }

    /// Whether the message may still get a turn of its own though the one it is in, `turn_id`, is
    /// over: its session has yet to say whether it took it, or what its agent left unread.
    pub(crate) fn may_move_on(&self, item_id: &ItemId, turn_id: Option<&TurnId>) -> bool {
        let book = self.steer_book();
        book.on_the_way.contains(item_id) || turn_id.is_some_and(|t| book.restarting.contains(t))
    }

    pub(crate) fn steers_settling(&self) -> std::sync::Arc<tokio::sync::Notify> {
        self.steer_book().settled.clone()
    }

    /// Whether a person wrote this steer (T3's `direct`), asked once as it goes to the agent.
    pub(crate) fn typed_by_a_person(&self, item_id: &ItemId) -> bool {
        let mut book = self.steer_book();
        !book.unattended.remove(item_id) && !book.steers.contains_key(item_id)
    }

    pub(crate) fn note_restarting(&self, turn_id: &TurnId) {
        self.steer_book().restarting.insert(turn_id.clone());
    }

    pub(crate) fn note_agent_turn(&self, turn_id: &TurnId, sender: Option<&ThreadId>) {
        self.steer_book()
            .agent_turns
            .insert(turn_id.clone(), sender.cloned());
    }

    /// The turn is over. A steer that crossed with its end is still reported unread, so its own
    /// entries go only with the thread's next turn.
    pub(crate) fn turn_over(&self, thread_id: &ThreadId, turn_id: &TurnId) {
        let mut book = self.steer_book();
        book.steers
            .retain(|_, (thread, turn, _)| thread != thread_id || turn == turn_id);
        book.agent_turns.remove(turn_id);
        if book.restarting.remove(turn_id) {
            book.settled.notify_waiters();
        }
    }

    /// Whether an agent's automatic message has to wait for the queue: its own earlier message
    /// is still in it, or one there has waited too long (T3 #58381).
    pub(crate) fn queue_goes_first(&self, thread_id: &ThreadId, sender: Option<&ThreadId>) -> bool {
        let now = crate::provider::now_ms();
        let waiting: Vec<(TurnId, Millis)> = self.read(|s| {
            s.turns_of(thread_id)
                .filter(|t| t.waiting && !t.held)
                .map(|t| (t.id.clone(), t.created_at))
                .collect()
        });
        let book = self.steer_book();
        waiting.iter().any(|(id, since)| {
            now - since >= QUEUED_TURN_STEER_WINDOW_MS
                || sender.is_some()
                    && book
                        .agent_turns
                        .get(id)
                        .is_some_and(|s| s.as_ref() == sender)
        })
    }

    /// Whether a person typed the turn's message, the only kind worth a suggested next one (T3's
    /// `canSuggestPrompt`).
    pub(crate) fn asked_by_a_person(&self, s: &State, turn_id: &TurnId) -> bool {
        let Some(turn) = s.turns.get(turn_id) else {
            return false;
        };
        let handed_over = s
            .threads
            .values()
            .any(|t| t.track.task.wakes.contains(turn_id));
        turn.scheduled_task_id.is_none()
            && turn.notification.is_none()
            && turn.idle_compaction.is_none()
            && !turn.continuation
            && !handed_over
            && !self.steer_book().agent_turns.contains_key(turn_id)
    }
}
