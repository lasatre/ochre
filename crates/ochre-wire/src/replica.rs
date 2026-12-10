//! What a client keeps of a host: the engine's [`State`], fed by the messages above.
//!
//! This is the seed of 7.3's remote client and what the host's tests compare against.

use crate::dto::ThreadSummary;
use crate::message::{ServerMessage, ShellState};
use ochre_core::{Event, State, ThreadId};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Replica {
    /// Last seq applied; send it as `since` when reconnecting.
    pub seq: u64,
    /// Items, turns and requests only of threads with a [`ServerMessage::ThreadSnapshot`].
    pub state: State,
    pub summaries: BTreeMap<ThreadId, ThreadSummary>,
    /// The seq each subscribed thread was last brought to.
    pub thread_seqs: BTreeMap<ThreadId, u64>,
    pub synchronized: bool,
}

impl Replica {
    pub fn apply(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::Snapshot { seq, shell } => self.reset(*seq, shell),
            ServerMessage::Events { seq, events } => {
                if *seq <= self.seq {
                    return;
                }
                for event in events {
                    self.apply_event(event);
                }
                self.seq = *seq;
            }
            ServerMessage::ThreadEvents {
                thread_id,
                seq,
                events,
            } => {
                if self.thread_seqs.get(thread_id).is_some_and(|at| seq <= at) {
                    return;
                }
                for event in events {
                    self.apply_event(event);
                }
                self.thread_seqs.insert(thread_id.clone(), *seq);
            }
            ServerMessage::ThreadSnapshot { seq, thread } => {
                let id = thread.summary.thread.id.clone();
                self.state.turns.retain(|_, t| t.thread_id != id);
                self.state.items.retain(|_, i| i.thread_id != id);
                self.state.requests.retain(|_, r| r.thread_id != id);
                for turn in &thread.turns {
                    self.state.turns.insert(turn.id.clone(), turn.clone());
                }
                for item in &thread.items {
                    self.state.items.insert(item.id.clone(), item.clone());
                }
                for request in &thread.requests {
                    self.state
                        .requests
                        .insert(request.id.clone(), request.clone());
                }
                self.state
                    .threads
                    .insert(id.clone(), thread.summary.thread.clone());
                self.summaries.insert(id.clone(), thread.summary.clone());
                self.thread_seqs.insert(id, *seq);
            }
            ServerMessage::ThreadSummaries { summaries } => {
                for summary in summaries {
                    let id = summary.thread.id.clone();
                    if self.state.threads.contains_key(&id) {
                        self.state
                            .threads
                            .insert(id.clone(), summary.thread.clone());
                        self.summaries.insert(id, summary.clone());
                    }
                }
            }
            ServerMessage::Synchronized { .. } => self.synchronized = true,
            ServerMessage::Hello { .. }
            | ServerMessage::Response { .. }
            | ServerMessage::Push { .. } => {}
        }
    }

    fn reset(&mut self, seq: u64, shell: &ShellState) {
        self.state = State::default();
        self.summaries.clear();
        self.thread_seqs.clear();
        self.synchronized = false;
        self.seq = seq;
        for project in &shell.projects {
            self.state
                .projects
                .insert(project.id.clone(), project.clone());
        }
        for summary in &shell.threads {
            self.state
                .threads
                .insert(summary.thread.id.clone(), summary.thread.clone());
            self.summaries
                .insert(summary.thread.id.clone(), summary.clone());
        }
    }

    fn apply_event(&mut self, event: &Event) {
        self.state.apply(event);
        if let Event::ThreadDeleted { thread_id } = event {
            self.summaries.remove(thread_id);
            self.thread_seqs.remove(thread_id);
        }
    }

    /// The thread's stream was cancelled or it was left; its items are dropped to save memory.
    pub fn forget_thread(&mut self, thread_id: &ThreadId) {
        self.state.turns.retain(|_, t| &t.thread_id != thread_id);
        self.state.items.retain(|_, i| &i.thread_id != thread_id);
        self.state.requests.retain(|_, r| &r.thread_id != thread_id);
        self.thread_seqs.remove(thread_id);
    }
}
