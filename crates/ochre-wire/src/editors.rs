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

/// One installed editor of the host, as "Open in" lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorInfo {
    pub id: String,
    /// The name to show; the file manager's is the host's own (Explorer, Finder).
    pub label: String,
}

/// `editors_available`: the editors installed on the host, in the catalog's order. A window on
/// another machine lists these, not its own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Available {
    pub editors: Vec<EditorInfo>,
}

impl Available {
    /// The favorite to open with: the last one used if it is installed, else the first installed.
    pub fn preferred(&self, last: Option<&str>) -> Option<&EditorInfo> {
        last.and_then(|id| self.editors.iter().find(|e| e.id == id))
            .or_else(|| self.editors.first())
    }

    /// An editor's name for the UI; an id the host does not list shows as itself.
    pub fn label(&self, id: &str) -> String {
        self.editors
            .iter()
            .find(|e| e.id == id)
            .map_or_else(|| id.to_owned(), |e| e.label.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two() -> Available {
        let info = |id: &str, label: &str| EditorInfo {
            id: id.into(),
            label: label.into(),
        };
        Available {
            editors: vec![info("zed", "Zed"), info(FILE_MANAGER, "Explorer")],
        }
    }

    #[test]
    fn the_favorite_is_the_last_pick_while_installed_else_the_first() {
        let available = two();
        assert_eq!(
            available
                .preferred(Some(FILE_MANAGER))
                .map(|e| e.id.as_str()),
            Some(FILE_MANAGER)
        );
        assert_eq!(
            available.preferred(Some("vscode")).map(|e| e.id.as_str()),
            Some("zed")
        );
        assert_eq!(
            available.preferred(None).map(|e| e.id.as_str()),
            Some("zed")
        );
        assert!(Available::default().preferred(Some("zed")).is_none());
    }

    #[test]
    fn a_label_is_the_hosts_and_an_unknown_id_shows_itself() {
        let available = two();
        assert_eq!(available.label(FILE_MANAGER), "Explorer");
        assert_eq!(available.label("nano"), "nano");
    }
}
