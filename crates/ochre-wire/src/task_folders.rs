//! Shapes and helpers of a task folder's layout commands that a client shows.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// T3's `TASK_FOLDER_DEFAULT_REPOSITORIES_MAX`: a new worktree thread isolates every tracked
/// repository by default only up to this many.
pub const DEFAULT_REPOSITORIES_MAX: usize = 8;

/// The project's `create` and `remove` commands, as `t3.json` holds them now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayoutKind {
    Create,
    Remove,
}

impl LayoutKind {
    pub fn name(self) -> &'static str {
        match self {
            LayoutKind::Create => "create",
            LayoutKind::Remove => "remove",
        }
    }
}

/// `path` below `base`, case-insensitively on Windows.
pub fn relative(base: &Path, path: &Path) -> PathBuf {
    let (b, p): (Vec<_>, Vec<_>) = (base.components().collect(), path.components().collect());
    let same = |x: &std::path::Component, y: &std::path::Component| {
        if cfg!(windows) {
            x.as_os_str().to_string_lossy().to_lowercase()
                == y.as_os_str().to_string_lossy().to_lowercase()
        } else {
            x == y
        }
    };
    let common = b.iter().zip(&p).take_while(|(x, y)| same(x, y)).count();
    let mut out = PathBuf::new();
    for _ in common..b.len() {
        out.push("..");
    }
    for c in &p[common..] {
        out.push(c.as_os_str());
    }
    out
}
