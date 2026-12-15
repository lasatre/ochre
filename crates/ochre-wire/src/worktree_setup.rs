//! T3's worktree setup stages as a client reads them (`WorktreeSetupTracker`'s snapshot): the
//! launch's stages with their state, and how it ended. The host keeps the live registry.

use ochre_core::{ProjectId, ThreadId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SetupStageId {
    Fetch,
    Checkout,
    Submodules,
    Script,
    Agent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SetupStatus {
    Pending,
    Running,
    Done,
    Skipped,
    /// Finished, with a note: the submodules did not all come.
    Warning,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SetupPhase {
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupStage {
    pub id: SetupStageId,
    pub status: SetupStatus,
    pub detail: Option<String>,
    /// Unix milliseconds.
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
}

/// The stages of the worktree being made for a new thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

/// What a launch the user cancelled says, so a surface can tell it from a failure.
pub const CANCELLED: &str = "Worktree setup cancelled.";

/// `worktree_setup`: the setup of the worktree made for `project`'s new thread, else of `thread`'s
/// worktree (running, or finished since the host started). Both absent answers nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupParams {
    #[serde(default)]
    pub project_id: Option<ProjectId>,
    #[serde(default)]
    pub thread_id: Option<ThreadId>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupRead {
    pub setup: Option<WorktreeSetup>,
}

/// `worktree_setup_cancel`'s answer: whether a launch was there to cancel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cancelled {
    pub cancelled: bool,
}
