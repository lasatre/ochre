//! T3's `t3.json` (`packages/contracts/src/t3ProjectFile.ts`) as a client reads it: a file at the
//! project root whose `scripts` the user imports as project actions. Reading and parsing the file
//! stay with the host.

use ochre_core::{ProjectId, ProjectScript, ScriptIcon};
use serde::{Deserialize, Serialize};

/// T3's `T3_PROJECT_FILE_NAME`.
pub const PROJECT_FILE_NAME: &str = "t3.json";

/// A script as `t3.json` declares it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileScript {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub icon: Option<ScriptIcon>,
    #[serde(default)]
    pub run_on_worktree_create: bool,
    /// `false` holds the agent until the setup script exits; absent means `true`.
    #[serde(default, rename = "async", skip_serializing_if = "Option::is_none")]
    pub run_async: Option<bool>,
    #[serde(default)]
    pub run_on_settle: bool,
    #[serde(default)]
    pub stop_on_settle: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_url: Option<String>,
    #[serde(default)]
    pub auto_open_preview: bool,
}

/// What the project's `t3.json` holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum ProjectFile {
    Missing,
    /// It exists but fails to parse, so T3 ignores every action it declares.
    Invalid,
    Valid {
        scripts: Vec<FileScript>,
        /// T3's `iconPath`: the project's icon, inside the project.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon_path: Option<String>,
        /// T3's `ignoreRepositories`: repositories inside the project folder left out of the
        /// project, as paths relative to it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ignore_repositories: Vec<String>,
        /// T3's `worktreeLayout`: commands that lay out and take down a worktree thread's folder.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree_layout: Option<WorktreeLayout>,
    },
}

/// T3's `worktreeLayout`: shell commands the project owner wrote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeLayout {
    pub create: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove: Option<String>,
}

impl ProjectFile {
    /// The file's `worktreeLayout`, when it is valid and declares one.
    pub fn layout(&self) -> Option<&WorktreeLayout> {
        match self {
            ProjectFile::Valid {
                worktree_layout, ..
            } => worktree_layout.as_ref(),
            _ => None,
        }
    }

    /// The file's `ignoreRepositories`, empty for a missing or invalid file.
    pub fn ignored_repositories(&self) -> &[String] {
        match self {
            ProjectFile::Valid {
                ignore_repositories,
                ..
            } => ignore_repositories,
            _ => &[],
        }
    }
}

/// `project_scripts_set`: replaces a project's actions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SetScripts {
    pub project_id: ProjectId,
    pub scripts: Vec<ProjectScript>,
}

/// `project_script_run`: one of the project's actions in the thread's terminal `terminal_id`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunScript {
    pub thread_id: ochre_core::ThreadId,
    pub script_id: String,
    pub terminal_id: String,
}
