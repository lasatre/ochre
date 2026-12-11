//! T3's worktree setup stages (`WorktreeSetupTracker`): fetching the base branch, checking
//! files out (with the repository a multi-repository task folder is on, "name (2 of 3)"),
//! initializing submodules, running the setup script and starting the agent, each with when it
//! started and ended. A launch reports here while it makes the worktree; the UI reads the
//! snapshot for the project (while the thread does not exist yet) or for the thread, and shows
//! it as T3's setup card. A launch made through MCP or the CLI reports the same way.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ochre_core::{ProjectId, ThreadId};

use super::Ochre;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupStageId {
    Fetch,
    Checkout,
    Submodules,
    Script,
    Agent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupStatus {
    Pending,
    Running,
    Done,
    Skipped,
    /// Finished, with a note: the submodules did not all come.
    Warning,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupPhase {
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupStage {
    pub id: SetupStageId,
    pub status: SetupStatus,
    pub detail: Option<String>,
    /// Unix milliseconds.
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
}

/// The stages of the worktree being made for a new thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeSetup {
    pub stages: Vec<SetupStage>,
    pub phase: SetupPhase,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub error: Option<String>,
    pub branch: Option<String>,
    pub base_ref: Option<String>,
    pub path: Option<String>,
    /// The setup action's name and command, when the project has one.
    pub script: Option<(String, String)>,
    pub thread: Option<ThreadId>,
    /// Until the thread exists the launch can still be cancelled.
    pub cancellable: bool,
}

struct Live {
    setup: WorktreeSetup,
    cancel: Arc<AtomicBool>,
}

/// Running setups by project (the thread does not exist while the worktree is made), and the
/// last finished ones by thread.
#[derive(Default)]
pub(crate) struct Registry {
    live: HashMap<String, Live>,
    finished: VecDeque<(ThreadId, WorktreeSetup)>,
}

const KEPT_FINISHED: usize = 64;

/// What a launch the user cancelled says, so a surface can tell it from a failure.
pub const CANCELLED: &str = "Worktree setup cancelled.";

pub(crate) type Setups = Arc<Mutex<Registry>>;

fn now() -> i64 {
    crate::provider::now_ms()
}

fn lock(setups: &Setups) -> std::sync::MutexGuard<'_, Registry> {
    setups.lock().unwrap_or_else(|e| e.into_inner())
}

/// Reports the stages of one launch and ends them when it ends, however it ends.
#[derive(Clone)]
pub(crate) struct SetupHandle {
    setups: Setups,
    key: String,
    cancel: Arc<AtomicBool>,
    owner: Arc<()>,
}

impl SetupHandle {
    pub(crate) fn begin(setups: &Setups, project: &ProjectId, fetch: bool) -> SetupHandle {
        let stage = |id, status| SetupStage {
            id,
            status,
            detail: None,
            started_at: None,
            ended_at: None,
        };
        let key = project.to_string();
        let cancel = Arc::new(AtomicBool::new(false));
        lock(setups).live.insert(
            key.clone(),
            Live {
                setup: WorktreeSetup {
                    stages: vec![
                        stage(
                            SetupStageId::Fetch,
                            if fetch {
                                SetupStatus::Pending
                            } else {
                                SetupStatus::Skipped
                            },
                        ),
                        stage(SetupStageId::Checkout, SetupStatus::Pending),
                        stage(SetupStageId::Submodules, SetupStatus::Pending),
                        stage(SetupStageId::Script, SetupStatus::Pending),
                        stage(SetupStageId::Agent, SetupStatus::Pending),
                    ],
                    phase: SetupPhase::Running,
                    started_at: now(),
                    ended_at: None,
                    error: None,
                    branch: None,
                    base_ref: None,
                    path: None,
                    script: None,
                    thread: None,
                    cancellable: true,
                },
                cancel: cancel.clone(),
            },
        );
        SetupHandle {
            setups: setups.clone(),
            key,
            cancel,
            owner: Arc::new(()),
        }
    }

    fn update(&self, change: impl FnOnce(&mut WorktreeSetup)) {
        if let Some(live) = lock(&self.setups).live.get_mut(&self.key) {
            change(&mut live.setup);
        }
    }

    pub(crate) fn stage(&self, id: SetupStageId, status: SetupStatus, detail: Option<String>) {
        self.stage_at(id, status, detail, None, None);
    }

    /// A stage with the times it is known to have started and ended at (a stage reported after
    /// the fact, such as the submodules a worktree's creation checked out).
    pub(crate) fn stage_at(
        &self,
        id: SetupStageId,
        status: SetupStatus,
        detail: Option<String>,
        started: Option<i64>,
        ended: Option<i64>,
    ) {
        self.update(|setup| {
            let Some(stage) = setup.stages.iter_mut().find(|s| s.id == id) else {
                return;
            };
            let at = now();
            stage.status = status;
            if detail.is_some() || status != SetupStatus::Running {
                stage.detail = detail;
            }
            if status != SetupStatus::Pending && status != SetupStatus::Skipped {
                stage.started_at = started.or(stage.started_at).or(Some(at));
            }
            stage.ended_at = match status {
                SetupStatus::Pending | SetupStatus::Running => None,
                SetupStatus::Skipped => None,
                _ => ended.or(Some(at)),
            };
        });
    }

    /// What the launch is making: the branch, its base and the worktree folder.
    pub(crate) fn set_info(&self, branch: &str, base_ref: &str, path: &str) {
        let (branch, base_ref, path) = (
            (!branch.is_empty()).then(|| branch.to_owned()),
            (!base_ref.is_empty()).then(|| base_ref.to_owned()),
            (!path.is_empty()).then(|| path.to_owned()),
        );
        self.update(|s| {
            s.branch = branch;
            s.base_ref = base_ref;
            s.path = path;
        });
    }

    pub(crate) fn set_script(&self, name: &str, command: &str) {
        let script = (name.to_owned(), command.to_owned());
        self.update(|s| s.script = Some(script));
    }

    /// The thread exists from here on; the card follows it, and cancelling is over.
    pub(crate) fn bind_thread(&self, thread: &ThreadId) {
        let thread = thread.clone();
        self.update(|s| {
            s.thread = Some(thread);
            s.cancellable = false;
        });
    }

    pub(crate) fn set_cancellable(&self, cancellable: bool) {
        self.update(|s| s.cancellable = cancellable);
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// Ends the launch (the card keeps what happened).
    pub(crate) fn finish(&self, phase: SetupPhase, error: Option<String>) {
        self.update(|s| {
            if s.phase == SetupPhase::Running {
                s.phase = phase;
                s.ended_at = Some(now());
                s.error = error;
                s.cancellable = false;
                // A stage the end interrupted stops with it.
                if phase != SetupPhase::Done {
                    let at = now();
                    for stage in &mut s.stages {
                        if stage.status == SetupStatus::Running {
                            stage.status = SetupStatus::Failed;
                            stage.ended_at = Some(at);
                        }
                    }
                }
            }
        });
    }
}

impl Drop for SetupHandle {
    fn drop(&mut self) {
        // The last clone to go ends the setup: a launch that never said it finished failed.
        if Arc::strong_count(&self.owner) != 1 {
            return;
        }
        self.finish(SetupPhase::Failed, None);
        let mut registry = lock(&self.setups);
        if let Some(live) = registry.live.remove(&self.key)
            && let Some(thread) = live.setup.thread.clone()
        {
            registry.finished.retain(|(t, _)| *t != thread);
            registry.finished.push_back((thread, live.setup));
            while registry.finished.len() > KEPT_FINISHED {
                registry.finished.pop_front();
            }
        }
    }
}

impl Ochre {
    /// The setup of the worktree being made for `project`'s new thread, while one is.
    pub fn worktree_setup(&self, project: &ProjectId) -> Option<WorktreeSetup> {
        lock(&self.inner.worktree_setups)
            .live
            .get(&project.to_string())
            .map(|l| l.setup.clone())
    }

    /// The setup of `thread`'s worktree, while it runs and after (until Ochre restarts).
    pub fn worktree_setup_of(&self, thread: &ThreadId) -> Option<WorktreeSetup> {
        let registry = lock(&self.inner.worktree_setups);
        registry
            .live
            .values()
            .find(|l| l.setup.thread.as_ref() == Some(thread))
            .map(|l| l.setup.clone())
            .or_else(|| {
                registry
                    .finished
                    .iter()
                    .find(|(t, _)| t == thread)
                    .map(|(_, s)| s.clone())
            })
    }

    /// T3's Cancel on the setup card: stops the launch the next time it looks, and removes the
    /// worktree it made. False when there is nothing to cancel or it is too late.
    pub fn cancel_worktree_setup(&self, project: &ProjectId) -> bool {
        let registry = lock(&self.inner.worktree_setups);
        let Some(live) = registry.live.get(&project.to_string()) else {
            return false;
        };
        if !live.setup.cancellable {
            return false;
        }
        live.cancel.store(true, Ordering::SeqCst);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_follow_a_launch_and_move_to_its_thread() {
        let setups: Setups = Default::default();
        let project = ProjectId::new();
        let handle = SetupHandle::begin(&setups, &project, true);
        let copy = handle.clone();
        handle.stage(SetupStageId::Fetch, SetupStatus::Running, None);
        copy.stage(
            SetupStageId::Checkout,
            SetupStatus::Running,
            Some("api (1 of 3)".into()),
        );
        {
            let now = lock(&setups);
            let setup = &now.live[&project.to_string()].setup;
            assert_eq!(setup.stages[0].status, SetupStatus::Running);
            assert!(setup.stages[0].started_at.is_some() && setup.stages[0].ended_at.is_none());
            assert_eq!(setup.stages[1].detail.as_deref(), Some("api (1 of 3)"));
        }
        let thread = ThreadId::new();
        handle.bind_thread(&thread);
        handle.stage(SetupStageId::Agent, SetupStatus::Done, None);
        handle.finish(SetupPhase::Done, None);
        drop(handle);
        assert!(lock(&setups).live.contains_key(&project.to_string()));
        drop(copy);
        let registry = lock(&setups);
        assert!(registry.live.is_empty());
        let (kept, setup) = &registry.finished[0];
        assert_eq!(kept, &thread);
        assert_eq!(setup.phase, SetupPhase::Done);
        assert!(setup.ended_at.is_some());
        // The stage the launch left running did not finish with it.
        assert_eq!(setup.stages[0].status, SetupStatus::Running);
    }

    #[test]
    fn a_launch_that_never_finished_failed_and_a_cancel_is_noticed() {
        let setups: Setups = Default::default();
        let project = ProjectId::new();
        let handle = SetupHandle::begin(&setups, &project, false);
        let thread = ThreadId::new();
        handle.stage(SetupStageId::Checkout, SetupStatus::Running, None);
        handle.bind_thread(&thread);
        assert!(!handle.cancelled());
        drop(handle);
        let registry = lock(&setups);
        let setup = &registry.finished[0].1;
        assert_eq!(setup.phase, SetupPhase::Failed);
        assert_eq!(setup.stages[1].status, SetupStatus::Failed);
        assert!(setup.stages[1].ended_at.is_some());
    }
}
