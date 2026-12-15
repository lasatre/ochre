//! ACP registry shapes the settings and the Agents page share.

use serde::{Deserialize, Serialize};

/// How an agent is installed (T3's `distribution`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DistKind {
    #[default]
    Auto,
    Binary,
    Npx,
    Uvx,
}
