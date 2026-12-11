//! T3's worktree setup stages (`WorktreeSetupTracker`), the part of them Ochre has: fetching
//! the base branch and checking files out, with the repository a multi-repository task folder is
//! on ("name (2 of 3)"). A launch reports here while it makes the worktree; the UI reads the
//! snapshot for the project and shows it as T3's setup card.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ochre_core::ProjectId;

use super::Ochre;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupStageId {
    Fetch,
    Checkout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupStatus {
    Pending,
    Running,
    Done,
    Skipped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupStage {
    pub id: SetupStageId,
    pub status: SetupStatus,
    pub detail: Option<String>,
}

/// The stages of the worktree being made for a project's new thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeSetup {
    pub stages: Vec<SetupStage>,
}

pub(crate) type Setups = Arc<Mutex<HashMap<String, WorktreeSetup>>>;

/// Reports the stages of one launch and drops them when it ends, however it ends.
#[derive(Clone)]
pub(crate) struct SetupHandle {
    setups: Setups,
    key: String,
    owner: Arc<()>,
}

impl SetupHandle {
    pub(crate) fn begin(setups: &Setups, project: &ProjectId, fetch: bool) -> SetupHandle {
        let stage = |id, status| SetupStage {
            id,
            status,
            detail: None,
        };
        let key = project.to_string();
        setups.lock().unwrap_or_else(|e| e.into_inner()).insert(
            key.clone(),
            WorktreeSetup {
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
                ],
            },
        );
        SetupHandle {
            setups: setups.clone(),
            key,
            owner: Arc::new(()),
        }
    }

    pub(crate) fn stage(&self, id: SetupStageId, status: SetupStatus, detail: Option<String>) {
        let mut setups = self.setups.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(stage) = setups
            .get_mut(&self.key)
            .and_then(|s| s.stages.iter_mut().find(|s| s.id == id))
        {
            stage.status = status;
            if detail.is_some() || status != SetupStatus::Running {
                stage.detail = detail;
            }
        }
    }
}

impl Drop for SetupHandle {
    fn drop(&mut self) {
        // The last clone to go ends the setup.
        if Arc::strong_count(&self.owner) == 1 {
            self.setups
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.key);
        }
    }
}

impl Ochre {
    /// The setup stages of the worktree being made for `project`'s new thread, while one is.
    pub fn worktree_setup(&self, project: &ProjectId) -> Option<WorktreeSetup> {
        self.inner
            .worktree_setups
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&project.to_string())
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_follow_a_launch_and_vanish_with_it() {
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
            let now = setups.lock().expect("lock");
            let stages = &now[&project.to_string()].stages;
            assert_eq!(stages[0].status, SetupStatus::Running);
            assert_eq!(stages[1].detail.as_deref(), Some("api (1 of 3)"));
        }
        drop(handle);
        assert!(
            setups
                .lock()
                .expect("lock")
                .contains_key(&project.to_string())
        );
        drop(copy);
        assert!(setups.lock().expect("lock").is_empty());
    }
}
