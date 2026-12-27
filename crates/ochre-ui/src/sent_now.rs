//! A message from the moment it is sent until the host's thread holds it. T3 shows its optimistic
//! message and the working rows at once; without them nothing says that the send was taken while
//! the host starts a thread, makes a worktree or is a slow link away.

use ochre_core::{Item, ItemId, ItemKind, Millis, ThreadId, TurnId};
use ochre_wire::ThreadView;
use rune::Tx;

use crate::app::{AppState, Incoming};
use crate::attachments::Pending;
use crate::composer::Pane;

/// How long a message the host took may stay without showing up in its thread: some commands
/// leave none.
const UNSEEN: f64 = 3.0;

#[derive(Default)]
pub(crate) struct SentNow {
    messages: Vec<Sent>,
    next: u64,
}

pub(crate) struct Sent {
    id: u64,
    /// The draft it came from (`AppState::draft_key`).
    key: String,
    /// The thread it went to; none while its thread is still being made.
    thread: Option<ThreadId>,
    pane: Pane,
    /// What the host was sent.
    pub(crate) text: String,
    typed: String,
    pending: Vec<Pending>,
    pub(crate) at: Millis,
    /// How many messages with these words the thread will hold before this one arrives.
    before: usize,
    pub(crate) way: Way,
    /// When the host said that it has it.
    taken: Option<f64>,
}

/// Where a message goes, as far as its rows differ by it.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Way {
    /// It starts a turn.
    Turn,
    /// It goes into the running turn.
    Steer,
    /// It waits behind the running turn, or behind a `/compact` sent ahead of it.
    Queue,
    /// It starts its thread, whose history is this message; a `worktree` is made first.
    NewThread { worktree: bool },
}

impl Sent {
    pub(crate) fn starts(&self) -> bool {
        matches!(self.way, Way::NewThread { .. })
    }

    /// The row of the message; a bare `/compact` has none, as T3 shows the compaction for it.
    pub(crate) fn item(&self) -> Option<Item> {
        (self.text.trim() != "/compact").then(|| {
            let id = format!("sent-{}", self.id);
            Item {
                id: ItemId::from(id.as_str()),
                thread_id: self
                    .thread
                    .clone()
                    .unwrap_or_else(|| ThreadId::from(id.as_str())),
                turn_id: TurnId::from(id.as_str()),
                kind: ItemKind::UserMessage {
                    text: self.text.clone(),
                },
                created_at: self.at,
            }
        })
    }

    fn arrived(&self, view: Option<&ThreadView>) -> bool {
        self.thread.is_some()
            && view.is_some_and(|view| messages_in(view, &self.text) > self.before)
    }
}

fn messages_in(view: &ThreadView, words: &str) -> usize {
    let words = words.trim();
    view.items
        .iter()
        .filter(|item| matches!(&item.kind, ItemKind::UserMessage { text } if text.trim() == words))
        .count()
}

/// Tells the window how a send ended.
pub(crate) struct Teller {
    id: u64,
    sender: std::sync::mpsc::Sender<Incoming>,
    wake: rune::Waker,
}

impl Teller {
    pub(crate) fn tell(self, taken: bool) {
        if self
            .sender
            .send(Incoming::SendSettled(self.id, taken))
            .is_ok()
        {
            (self.wake)();
        }
    }
}

impl AppState {
    /// The subject composer's message shows from this frame on.
    pub(crate) fn show_sent(&mut self, text: &str, typed: &str, pending: &[Pending], way: Way) {
        let Some(key) = self.draft_key() else {
            return;
        };
        let thread = self.subject_id();
        let ahead = self
            .sent_to(thread.as_ref())
            .filter(|sent| sent.text.trim() == text.trim())
            .count();
        let before = self.view().map_or(0, |view| messages_in(view, text)) + ahead;
        let pane = self.subject_pane();
        let sent = &mut self.extra.sent;
        sent.next += 1;
        sent.messages.push(Sent {
            id: sent.next,
            key,
            thread,
            pane,
            text: text.to_owned(),
            typed: typed.to_owned(),
            pending: pending.to_vec(),
            at: crate::view::now_millis(),
            before,
            way,
            taken: None,
        });
    }

    /// The messages of the subject (`thread`, or the open draft) the host does not show yet.
    pub(crate) fn sent_to<'a>(
        &'a self,
        thread: Option<&'a ThreadId>,
    ) -> impl Iterator<Item = &'a Sent> {
        let key = thread.is_none().then(|| self.draft_key()).flatten();
        self.extra.sent.messages.iter().filter(move |sent| {
            sent.thread.as_ref() == thread
                && (thread.is_some() || Some(&sent.key) == key.as_ref())
                && !sent.arrived(self.view())
        })
    }

    /// The rows of the steers on their way into `turn`, the running one of `thread`.
    pub(crate) fn sent_steers(&self, thread: &ThreadId, turn: &TurnId) -> Vec<Item> {
        self.sent_to(Some(thread))
            .filter(|sent| sent.way == Way::Steer)
            .filter_map(|sent| {
                Some(Item {
                    turn_id: turn.clone(),
                    ..sent.item()?
                })
            })
            .collect()
    }

    /// The messages on their way into the subject's queue.
    pub(crate) fn sent_queued(&self) -> Vec<&Sent> {
        let id = self.view().map(|view| &view.summary.thread.id);
        id.into_iter()
            .flat_map(|id| self.sent_to(Some(id)))
            .filter(|sent| sent.way == Way::Queue)
            .collect()
    }

    /// Whom the send of the newest message to `thread` tells how it went.
    pub(crate) fn sent_teller(&self, thread: &ThreadId, text: &str) -> Option<Teller> {
        let sent = self.extra.sent.messages.iter().rev().find(|sent| {
            sent.thread.as_ref() == Some(thread) && sent.text == text && sent.taken.is_none()
        })?;
        Some(Teller {
            id: sent.id,
            sender: self.sender.clone(),
            wake: self.wake.clone(),
        })
    }

    /// The host answered a send. One it refused goes back to its composer; where the
    /// host can be away `outage.rs` does that.
    pub(crate) fn send_settled(&mut self, id: u64, taken: bool) {
        let clock = self.clock;
        let messages = &mut self.extra.sent.messages;
        let Some(at) = messages.iter().position(|sent| sent.id == id) else {
            return;
        };
        if taken {
            messages[at].taken = Some(clock);
            return;
        }
        let sent = messages.remove(at);
        if !self.host_can_be_away() {
            self.give_back(&sent.pane, &sent.key, &sent.typed, sent.pending);
        }
    }

    /// The draft's thread exists: its message goes on showing there.
    pub(crate) fn sent_launched(&mut self, thread: &ThreadId) {
        let clock = self.clock;
        for sent in &mut self.extra.sent.messages {
            if sent.thread.is_none() {
                sent.thread = Some(thread.clone());
                sent.taken = Some(clock);
            }
        }
    }

    /// The launch did not happen, or a page's message from `key` came back.
    pub(crate) fn drop_sent(&mut self, key: Option<&str>) {
        self.extra.sent.messages.retain(|sent| match key {
            Some(key) => sent.key != key,
            None => sent.thread.is_some(),
        });
    }

    /// Forgets the messages their threads hold by now; true when the window shows a change.
    pub(crate) fn sent_tick(&mut self, tx: &mut Tx) -> bool {
        if self.extra.sent.messages.is_empty() {
            return false;
        }
        let mut messages = std::mem::take(&mut self.extra.sent.messages);
        let mut changed = false;
        messages.retain(|sent| {
            let view = match (&sent.pane, &sent.thread) {
                (Some(id), _) => self
                    .side_views()
                    .find(|(side, _)| *side == id)
                    .and_then(|(_, v)| v),
                (None, thread) => self
                    .thread
                    .as_ref()
                    .filter(|view| Some(&view.summary.thread.id) == thread.as_ref()),
            };
            if sent.arrived(view) {
                return false;
            }
            let Some(taken) = sent.taken else {
                return true;
            };
            if self.clock < taken + UNSEEN {
                tx.wake_at(taken + UNSEEN);
                return true;
            }
            // A thread that is still loading has not said that it lacks the message.
            let waits = sent.starts() && view.is_none();
            changed |= !waits;
            waits
        });
        self.extra.sent.messages = messages;
        changed
    }
}
