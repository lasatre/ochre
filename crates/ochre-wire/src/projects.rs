//! Project lifecycle: adding, cloning, changing and removing a project, and the T3 import.

use ochre_core::{ProjectId, ProjectPatch};
use serde::{Deserialize, Serialize};

/// `project_create`: a project for a folder of the host. With `create_folder` the host makes the
/// folder first when it is missing (T3's "Create & Add"); a failure answers code `create-folder`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateParams {
    pub name: String,
    pub root: String,
    #[serde(default)]
    pub create_folder: bool,
}

/// `project_new`: a new folder named `name` in the host's projects folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewParams {
    pub name: String,
}

/// `project_clone`: `url` cloned under `parent` on the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloneParams {
    pub url: String,
    pub parent: String,
    /// The folder of the repository that is the project; an older host takes all of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdirectory: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Created {
    pub project_id: ProjectId,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UpdateParams {
    pub project_id: ProjectId,
    pub patch: ProjectPatch,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectParams {
    pub project_id: ProjectId,
}

/// `t3_database_found`'s answer: whether T3 Code's database exists on the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub found: bool,
}

/// What `t3_import` added. Counts only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSummary {
    pub projects: usize,
    pub threads: usize,
    pub turns: usize,
    pub items: usize,
    /// Rows T3 had that Ochre cannot represent (subagents, checkpoints, unsupported providers).
    pub skipped_in_source: u64,
    /// Threads that stay in T3 Code because they live inside another one: agents' helpers, side
    /// chats and workflow steps.
    #[serde(default)]
    pub inner_threads: u64,
    /// Threads that could not be brought over.
    #[serde(default)]
    pub lost_threads: u64,
}

/// `worktree_remove`: a worktree of the project's repository, or the whole folder of a thread
/// with several repositories (the answer to "Delete the worktree too?"). Branches are kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveWorktree {
    pub project_id: ProjectId,
    pub path: String,
    /// The folders whose unsaved work the user was told goes too
    /// ([`crate::threads::SoleWorktree::unsaved`]). Nothing is removed while another has some.
    #[serde(default)]
    pub unsaved: Vec<String>,
}
