//! The folders a project holds (T3's `WorkspaceFolderState`, `WorkspaceFolder`), as a client lists them.

use serde::{Deserialize, Serialize};

/// What a folder is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FolderState {
    /// A repository with its own `.git`.
    Git,
    /// Only files.
    Plain,
    Missing,
}

/// One of a project's folders: a repository found inside the project folder, or one added.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectFolder {
    pub name: String,
    pub path: String,
    pub state: FolderState,
    /// Found inside the project folder, not added by someone.
    pub discovered: bool,
}
