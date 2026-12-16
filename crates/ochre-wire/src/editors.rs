//! Opening a folder or file of the host in an editor (T3's "Open in" picker), as a client asks.

use serde::{Deserialize, Serialize};

/// Where in a file to open it (T3's `position`): `None` parses a `:line:col` suffix of the
/// target; `Some` says the target is an exact path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    pub line: Option<u32>,
    pub column: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenRequest {
    pub target: String,
    #[serde(default)]
    pub position: Option<Position>,
    /// The workspace the target belongs to; JetBrains opens positioned files in it.
    #[serde(default)]
    pub project_root: Option<String>,
    /// File manager only: show the file in its folder instead of opening the folder.
    #[serde(default)]
    pub reveal: bool,
}

/// `editor_open`: `request` in `editor` (the host's favorite when `None`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenParams {
    #[serde(default)]
    pub editor: Option<String>,
    pub request: OpenRequest,
}

/// `editor_open`'s answer: the editor that opened it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opened {
    pub editor: String,
}

/// The id of the entry that opens a folder in the system file manager.
pub const FILE_MANAGER: &str = "file-manager";
