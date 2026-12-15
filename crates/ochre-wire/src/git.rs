//! Git-shaped data the settings carry: pure, so every client reads it.

/// What local files keep a worktree from automatic cleanup (T3's `worktreeKeepWhen`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeepWhen {
    /// Edits, untracked files and ignored files (except `node_modules`).
    AnyLocalFiles,
    /// Edits and untracked files; ignored files such as `.env` are deleted.
    #[default]
    UncommittedChanges,
    /// Edits to tracked files only; untracked and ignored files are deleted.
    TrackedChanges,
}

/// T3's `branchNamingMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BranchNamingMode {
    /// The app adds the configured prefix to a short generated fragment.
    #[default]
    Static,
    /// The model picks a prefix such as `feat/` or `fix/`.
    Semantic,
    /// The model follows the user's instructions and its answer is the whole name.
    Custom,
}

impl BranchNamingMode {
    pub const ALL: [Self; 3] = [Self::Static, Self::Semantic, Self::Custom];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Static => "static",
            Self::Semantic => "semantic",
            Self::Custom => "custom",
        }
    }
}
