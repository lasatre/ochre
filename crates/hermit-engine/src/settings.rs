//! Environment settings, stored as `<home>/settings.json`. Settings are a UI capability only:
//! they are deliberately not exposed over MCP, so a connected agent cannot raise the default
//! permission mode or redirect notifications (ADR-007 exclusion).

use hermit_core::{PermissionMode, ProviderKind};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Defaults for new threads.
    pub default_provider: ProviderKind,
    pub default_model: Option<String>,
    pub default_permission_mode: PermissionMode,
    /// Where thread worktrees are created; `<home>/worktrees` when `None`.
    pub worktrees_dir: Option<PathBuf>,
    /// Posts a short notice when a thread finishes or needs a response (ADR-012).
    pub webhook: Option<Webhook>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_provider: ProviderKind::ClaudeCode,
            default_model: None,
            default_permission_mode: PermissionMode::Supervised,
            worktrees_dir: None,
            webhook: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Webhook {
    /// e.g. OpenClaw's `http://127.0.0.1:18789/hooks/wake`.
    pub url: String,
    /// Sent as `Authorization: Bearer <token>`.
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default = "yes")]
    pub on_idle: bool,
    #[serde(default = "yes")]
    pub on_waiting: bool,
}

fn yes() -> bool {
    true
}

pub(crate) fn path(home: &Path) -> PathBuf {
    home.join("settings.json")
}

/// Missing or unreadable settings fall back to defaults; a broken file is kept aside, not lost.
pub(crate) fn load(home: &Path) -> Settings {
    let p = path(home);
    let Ok(bytes) = std::fs::read(&p) else {
        return Settings::default();
    };
    match serde_json::from_slice(&bytes) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "settings.json does not parse; using defaults");
            let _ = std::fs::rename(&p, home.join("settings.invalid.json"));
            Settings::default()
        }
    }
}

pub(crate) fn save(home: &Path, settings: &Settings) -> std::io::Result<()> {
    let tmp = home.join("settings.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(settings)?)?;
    std::fs::rename(tmp, path(home))
}
