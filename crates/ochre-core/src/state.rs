use crate::event::Event;
use crate::model::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The read model. Ids are time-ordered (uuid v7), so map order is creation order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub projects: BTreeMap<ProjectId, Project>,
    pub threads: BTreeMap<ThreadId, Thread>,
    pub turns: BTreeMap<TurnId, Turn>,
    pub items: BTreeMap<ItemId, Item>,
    pub requests: BTreeMap<RequestId, Request>,
}

impl State {
    pub fn apply(&mut self, event: &Event) {
        match event {
            Event::ProjectCreated { project } => {
                self.projects.insert(project.id.clone(), project.clone());
            }
            Event::ProjectDeleted { project_id } => {
                self.projects.remove(project_id);
            }
            Event::ProjectUpdated { project } => {
                self.projects.insert(project.id.clone(), project.clone());
            }
            Event::ProjectScriptsSet {
                project_id,
                scripts,
            } => {
                if let Some(project) = self.projects.get_mut(project_id) {
                    project.scripts = scripts.clone();
                }
            }
            Event::ThreadUpserted { thread } => {
                self.threads.insert(thread.id.clone(), thread.clone());
            }
            Event::ThreadDeleted { thread_id } => {
                self.threads.remove(thread_id);
                self.turns.retain(|_, t| &t.thread_id != thread_id);
                self.items.retain(|_, i| &i.thread_id != thread_id);
                self.requests.retain(|_, r| &r.thread_id != thread_id);
            }
            Event::TurnUpserted { turn } => {
                self.turns.insert(turn.id.clone(), turn.clone());
            }
            Event::ItemUpserted { item } => {
                self.items.insert(item.id.clone(), item.clone());
            }
            Event::RequestUpserted { request } => {
                self.requests.insert(request.id.clone(), request.clone());
            }
            Event::TurnsRemoved { turn_ids, .. } => {
                for id in turn_ids {
                    self.turns.remove(id);
                }
                self.items.retain(|_, i| !turn_ids.contains(&i.turn_id));
                self.requests.retain(|_, r| !turn_ids.contains(&r.turn_id));
            }
        }
    }

    pub fn threads_of<'s>(
        &'s self,
        project_id: &ProjectId,
    ) -> impl Iterator<Item = &'s Thread> + use<'s> {
        let id = project_id.clone();
        self.threads.values().filter(move |t| t.project_id == id)
    }

    pub fn turns_of<'s>(
        &'s self,
        thread_id: &ThreadId,
    ) -> impl Iterator<Item = &'s Turn> + use<'s> {
        let id = thread_id.clone();
        self.turns.values().filter(move |t| t.thread_id == id)
    }

    pub fn items_of<'s>(
        &'s self,
        thread_id: &ThreadId,
    ) -> impl Iterator<Item = &'s Item> + use<'s> {
        let id = thread_id.clone();
        self.items.values().filter(move |i| i.thread_id == id)
    }

    pub fn pending_requests<'s>(
        &'s self,
        thread_id: Option<&ThreadId>,
    ) -> impl Iterator<Item = &'s Request> + use<'s> {
        let id = thread_id.cloned();
        self.requests
            .values()
            .filter(move |r| r.decision.is_none() && id.as_ref().is_none_or(|t| &r.thread_id == t))
    }

    /// A turn queued, running or waiting on the user, or a request nobody answered (T3's
    /// `threadHasUnfinishedWork`).
    pub fn has_unfinished_work(&self, thread_id: &ThreadId) -> bool {
        self.turns_of(thread_id).any(|t| t.status.is_open())
            || self.pending_requests(Some(thread_id)).next().is_some()
    }

    /// Where the thread's agent, terminal and checkpoints work: its worktree, else the project
    /// root.
    pub fn thread_cwd(&self, thread_id: &ThreadId) -> Option<String> {
        let t = self.threads.get(thread_id)?;
        match &t.worktree {
            Some(w) => Some(w.path.clone()),
            None => self.projects.get(&t.project_id).map(|p| p.root.clone()),
        }
    }

    /// The oldest turn of the thread that is queued or running.
    /// The turn the thread is working on: running, or handed to the provider. Queued messages
    /// waiting behind it (or held) are not work in progress.
    pub fn open_turn(&self, thread_id: &ThreadId) -> Option<&Turn> {
        self.turns_of(thread_id)
            .find(|t| t.status.is_open() && !t.waiting)
    }

    /// Whether an agent is working: a turn is queued for the provider or running, and is not
    /// blocked on the user (a pending approval or question). T3's keep-awake treats a run
    /// waiting on the user as idle, so the machine may sleep until they answer.
    pub fn agents_busy(&self) -> bool {
        let blocked: std::collections::HashSet<&TurnId> =
            self.pending_requests(None).map(|r| &r.turn_id).collect();
        self.turns
            .values()
            .any(|t| t.status.is_open() && !t.waiting && !blocked.contains(&t.id))
    }

    pub fn activity(&self, thread_id: &ThreadId) -> ThreadActivity {
        if self.open_turn(thread_id).is_none() {
            ThreadActivity::Idle
        } else if self.pending_requests(Some(thread_id)).next().is_some() {
            ThreadActivity::WaitingOnRequest
        } else {
            ThreadActivity::Running
        }
    }

    /// A tool-call item already recorded for this provider call id in the thread.
    pub fn tool_call_item(&self, thread_id: &ThreadId, call_id: &str) -> Option<&Item> {
        self.items_of(thread_id)
            .find(|i| matches!(&i.kind, ItemKind::ToolCall { call_id: c, .. } if c == call_id))
    }
}
