//! Projects that span several repositories, as a client reads and changes them (T3's
//! `WorkspaceFolders`, `TaskFolders`, `LayoutCommandApprovals`).

use ochre_core::{ProjectId, ThreadId, TrackedFolder};
use serde::{Deserialize, Serialize};

use crate::task_folders::LayoutKind;
use crate::workspace_folders::ProjectFolder;

/// One of a project's `worktreeLayout` commands, as its `t3.json` holds it now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutCommandView {
    pub kind: LayoutKind,
    pub command: String,
    /// A person approved this exact text for this project.
    pub approved: bool,
}

/// A folder a thread works in besides its own folder (T3's `ThreadFolder`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadFolder {
    pub name: String,
    pub path: String,
    pub is_git_repository: bool,
    /// The folder `path` is a worktree of; absent when `path` is that folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_path: Option<String>,
}

/// The folders a thread reaches, and the ones outside its own that an agent needs granted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadFolders {
    pub folders: Vec<ThreadFolder>,
    pub extra_roots: Vec<String>,
}

/// `project_folders`' answer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folders {
    pub folders: Vec<ProjectFolder>,
}

/// `project_folders_suggested` and `worktree_repository_choices`' answer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tracked {
    pub folders: Vec<TrackedFolder>,
}

/// `thread_repositories`' answer: the repositories of a thread whose changes can be reviewed one
/// at a time.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repositories {
    pub folders: Vec<ThreadFolder>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackParams {
    pub project_id: ProjectId,
    pub folders: Vec<TrackedFolder>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UntrackParams {
    pub project_id: ProjectId,
    pub paths: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutCommands {
    pub commands: Vec<LayoutCommandView>,
}

/// `layout_approve`: approves the text a person was shown, or withdraws an approval with `None`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproveParams {
    pub project_id: ProjectId,
    pub approvals: Vec<(LayoutKind, Option<String>)>,
}

/// `task_folder_add_repository`: a worktree of another repository in the thread's task folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddRepository {
    pub thread_id: ThreadId,
    pub path: String,
}
