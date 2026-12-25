use crate::event::Event;
use crate::model::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The read model. Ids are time-ordered (uuid v7), so map order is creation order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub projects: BTreeMap<ProjectId, Project>,
    pub threads: BTreeMap<ThreadId, Thread>,
    pub turns: BTreeMap<TurnId, Turn>,
    pub items: BTreeMap<ItemId, Item>,
    pub requests: BTreeMap<RequestId, Request>,
    /// Which rows belong to which thread, so reading one thread's rows does not scan every row.
    #[serde(skip)]
    by_thread: ByThread,
}

/// The ids of each thread's turns, items and requests, kept by [`State::apply`] and built by
/// [`State::reindex`]. Rows put into the maps directly are not in it: whoever does that calls
/// `reindex`, or uses [`State::put_thread_rows`] and [`State::drop_thread_rows`]. A state that was
/// only ever filled directly is read by scanning (its `counts` differ from the maps' lengths);
/// one that mixes both without `reindex` can have equal counts and miss rows.
#[derive(Clone, Debug, Default)]
struct ByThread {
    turns: BTreeMap<ThreadId, BTreeSet<TurnId>>,
    items: BTreeMap<ThreadId, BTreeSet<ItemId>>,
    requests: BTreeMap<ThreadId, BTreeSet<RequestId>>,
    /// Ids held in `turns`, `items` and `requests`.
    counts: [usize; 3],
}

/// Sorts the pairs and builds each thread's set from its sorted run, which a `BTreeSet` builds
/// in one pass instead of one search per id.
fn group_by_thread<'a, T: Ord + Clone + 'a>(
    pairs: impl Iterator<Item = (&'a ThreadId, &'a T)>,
) -> BTreeMap<ThreadId, BTreeSet<T>> {
    let mut pairs: Vec<_> = pairs.collect();
    pairs.sort_unstable();
    pairs
        .chunk_by(|a, b| a.0 == b.0)
        .map(|run| {
            (
                run[0].0.clone(),
                run.iter().map(|(_, id)| (*id).clone()).collect(),
            )
        })
        .collect()
}

/// An index is a cache: two states are equal when their rows are.
impl PartialEq for ByThread {
    fn eq(&self, _: &Self) -> bool {
        true
    }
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
                self.drop_thread_rows(thread_id);
            }
            Event::TurnUpserted { turn } => {
                self.turns.insert(turn.id.clone(), turn.clone());
                let ids = self
                    .by_thread
                    .turns
                    .entry(turn.thread_id.clone())
                    .or_default();
                self.by_thread.counts[0] += usize::from(ids.insert(turn.id.clone()));
            }
            Event::ItemUpserted { item } => {
                self.items.insert(item.id.clone(), item.clone());
                let ids = self
                    .by_thread
                    .items
                    .entry(item.thread_id.clone())
                    .or_default();
                self.by_thread.counts[1] += usize::from(ids.insert(item.id.clone()));
            }
            Event::RequestUpserted { request } => {
                self.requests.insert(request.id.clone(), request.clone());
                let ids = self
                    .by_thread
                    .requests
                    .entry(request.thread_id.clone())
                    .or_default();
                self.by_thread.counts[2] += usize::from(ids.insert(request.id.clone()));
            }
            Event::TurnsRemoved {
                turn_ids,
                thread_id,
            } => {
                for id in turn_ids {
                    self.turns.remove(id);
                }
                self.items.retain(|_, i| !turn_ids.contains(&i.turn_id));
                self.requests.retain(|_, r| !turn_ids.contains(&r.turn_id));
                self.by_thread.forget(thread_id);
                self.by_thread
                    .add_thread(thread_id, &self.turns, &self.items, &self.requests);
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

    pub fn turns_of<'s>(&'s self, thread_id: &ThreadId) -> Box<dyn Iterator<Item = &'s Turn> + 's> {
        if self.by_thread.counts[0] == self.turns.len() {
            let ids = self.by_thread.turns.get(thread_id);
            return Box::new(
                ids.into_iter()
                    .flatten()
                    .filter_map(|id| self.turns.get(id)),
            );
        }
        let id = thread_id.clone();
        Box::new(self.turns.values().filter(move |t| t.thread_id == id))
    }

    pub fn items_of<'s>(&'s self, thread_id: &ThreadId) -> Box<dyn Iterator<Item = &'s Item> + 's> {
        if self.by_thread.counts[1] == self.items.len() {
            let ids = self.by_thread.items.get(thread_id);
            return Box::new(
                ids.into_iter()
                    .flatten()
                    .filter_map(|id| self.items.get(id)),
            );
        }
        let id = thread_id.clone();
        Box::new(self.items.values().filter(move |i| i.thread_id == id))
    }

    pub fn pending_requests<'s>(
        &'s self,
        thread_id: Option<&ThreadId>,
    ) -> Box<dyn Iterator<Item = &'s Request> + 's> {
        if let Some(thread_id) = thread_id
            && self.by_thread.counts[2] == self.requests.len()
        {
            let ids = self.by_thread.requests.get(thread_id);
            return Box::new(
                ids.into_iter()
                    .flatten()
                    .filter_map(|id| self.requests.get(id))
                    .filter(|r| r.decision.is_none()),
            );
        }
        let id = thread_id.cloned();
        Box::new(
            self.requests.values().filter(move |r| {
                r.decision.is_none() && id.as_ref().is_none_or(|t| &r.thread_id == t)
            }),
        )
    }

    /// Replaces everything held of one thread's history (a client's copy of a host's thread).
    pub fn put_thread_rows(
        &mut self,
        thread_id: &ThreadId,
        turns: &[Turn],
        items: &[Item],
        requests: &[Request],
    ) {
        self.drop_thread_rows(thread_id);
        for turn in turns {
            self.turns.insert(turn.id.clone(), turn.clone());
        }
        for item in items {
            self.items.insert(item.id.clone(), item.clone());
        }
        for request in requests {
            self.requests.insert(request.id.clone(), request.clone());
        }
        self.by_thread
            .add_thread(thread_id, &self.turns, &self.items, &self.requests);
    }

    /// Lets go of one thread's history; the thread itself stays.
    pub fn drop_thread_rows(&mut self, thread_id: &ThreadId) {
        self.by_thread.forget(thread_id);
        self.turns.retain(|_, t| &t.thread_id != thread_id);
        self.items.retain(|_, i| &i.thread_id != thread_id);
        self.requests.retain(|_, r| &r.thread_id != thread_id);
    }

    /// Builds the per-thread index after rows were put into the maps directly (loading a
    /// store); `apply` keeps it current from then on.
    pub fn reindex(&mut self) {
        self.by_thread = ByThread {
            turns: group_by_thread(self.turns.values().map(|t| (&t.thread_id, &t.id))),
            items: group_by_thread(self.items.values().map(|i| (&i.thread_id, &i.id))),
            requests: group_by_thread(self.requests.values().map(|r| (&r.thread_id, &r.id))),
            counts: [self.turns.len(), self.items.len(), self.requests.len()],
        };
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
        let blocked: std::collections::HashSet<&TurnId> = self
            .pending_requests(None)
            .filter(|r| !r.by_message())
            .map(|r| &r.turn_id)
            .collect();
        self.turns
            .values()
            .any(|t| t.status.is_open() && !t.waiting && !blocked.contains(&t.id))
    }

    /// Whether the thread's agent waits for an answer; a question answered by a message does not
    /// hold it up.
    pub fn waits_on_request(&self, thread_id: &ThreadId) -> bool {
        self.pending_requests(Some(thread_id))
            .any(|r| !r.by_message())
    }

    pub fn activity(&self, thread_id: &ThreadId) -> ThreadActivity {
        if self.open_turn(thread_id).is_none() {
            ThreadActivity::Idle
        } else if self.waits_on_request(thread_id) {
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

impl ByThread {
    fn forget(&mut self, thread_id: &ThreadId) {
        if let Some(ids) = self.turns.remove(thread_id) {
            self.counts[0] -= ids.len();
        }
        if let Some(ids) = self.items.remove(thread_id) {
            self.counts[1] -= ids.len();
        }
        if let Some(ids) = self.requests.remove(thread_id) {
            self.counts[2] -= ids.len();
        }
    }

    /// Reads one thread's rows back from the maps (after rows were removed in bulk).
    fn add_thread(
        &mut self,
        thread_id: &ThreadId,
        turns: &BTreeMap<TurnId, Turn>,
        items: &BTreeMap<ItemId, Item>,
        requests: &BTreeMap<RequestId, Request>,
    ) {
        let found: BTreeSet<TurnId> = turns
            .values()
            .filter(|t| &t.thread_id == thread_id)
            .map(|t| t.id.clone())
            .collect();
        self.counts[0] += found.len();
        self.turns.insert(thread_id.clone(), found);
        let found: BTreeSet<ItemId> = items
            .values()
            .filter(|i| &i.thread_id == thread_id)
            .map(|i| i.id.clone())
            .collect();
        self.counts[1] += found.len();
        self.items.insert(thread_id.clone(), found);
        let found: BTreeSet<RequestId> = requests
            .values()
            .filter(|r| &r.thread_id == thread_id)
            .map(|r| r.id.clone())
            .collect();
        self.counts[2] += found.len();
        self.requests.insert(thread_id.clone(), found);
    }
}
