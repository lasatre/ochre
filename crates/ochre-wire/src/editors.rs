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
    /// The name to show; the file manager's is the host's own (Explorer, Finder, a replacement).
    pub label: String,
    /// An added program whose file is not there any more: shown, but nothing can open in it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
    /// Set when the icon is the program's own: `AssetRef::ProgramIcon` reads it, and this changes
    /// when the program does. The others are drawn by the client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

impl EditorInfo {
    pub fn new(id: &str, label: &str) -> Self {
        Self {
            id: id.to_owned(),
            label: label.to_owned(),
            missing: false,
            icon: None,
        }
    }
}

/// The settings of "Open in". The host runs the added programs, so they are written only by a
/// client that may change the host's settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenIn {
    /// A button for each program in place of the one with the menu.
    pub buttons: bool,
    /// Programs switched off, by id.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<String>,
    /// The order they were given; one it does not name comes after those it does.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub programs: Vec<Program>,
}

/// A program added in Settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Program {
    pub id: String,
    pub name: String,
    /// The program's file on the host.
    pub path: String,
    /// Its arguments as typed, with `{path}` and `{line}`; never read by a shell.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub args: String,
}

impl OpenIn {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn shows(&self, id: &str) -> bool {
        !self.hidden.iter().any(|h| h == id)
    }

    /// Moves `id` by `step` places among `all`, the list as it is shown now.
    pub fn move_by(&mut self, all: &[&str], id: &str, step: isize) {
        let mut order: Vec<String> = all.iter().map(|s| (*s).to_owned()).collect();
        let Some(from) = order.iter().position(|o| o == id) else {
            return;
        };
        let to = from.saturating_add_signed(step).min(order.len() - 1);
        let moved = order.remove(from);
        order.insert(to, moved);
        self.order = order;
    }
}

/// `editors_available`: the programs of the host, in the catalog's order and then the added ones,
/// those switched off too. A window on another machine lists these, not its own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Available {
    pub editors: Vec<EditorInfo>,
    /// Whether the client that asked may change the host's settings.
    #[serde(default)]
    pub may_change: bool,
}

impl Available {
    /// The favorite to open with: the last one used if it is installed, else the first installed.
    pub fn preferred(&self, open_in: &OpenIn, last: Option<&str>) -> Option<&EditorInfo> {
        let usable: Vec<&EditorInfo> = self
            .shown(open_in)
            .into_iter()
            .filter(|e| !e.missing)
            .collect();
        last.and_then(|id| usable.iter().copied().find(|e| e.id == id))
            .or_else(|| usable.first().copied())
    }

    /// Every program in the order of the settings.
    pub fn ordered(&self, open_in: &OpenIn) -> Vec<&EditorInfo> {
        let place = |e: &EditorInfo| {
            open_in
                .order
                .iter()
                .position(|id| *id == e.id)
                .unwrap_or(usize::MAX)
        };
        let mut out: Vec<&EditorInfo> = self.editors.iter().collect();
        out.sort_by_key(|e| place(e));
        out
    }

    /// The programs that are switched on, in their order; missing ones among them.
    pub fn shown(&self, open_in: &OpenIn) -> Vec<&EditorInfo> {
        let mut out = self.ordered(open_in);
        out.retain(|e| open_in.shows(&e.id));
        out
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
        Available {
            editors: vec![
                EditorInfo::new("zed", "Zed"),
                EditorInfo::new(FILE_MANAGER, "Explorer"),
            ],
            may_change: true,
        }
    }

    #[test]
    fn the_favorite_is_the_last_pick_while_installed_else_the_first() {
        let available = two();
        let open_in = OpenIn::default();
        assert_eq!(
            available
                .preferred(&open_in, Some(FILE_MANAGER))
                .map(|e| e.id.as_str()),
            Some(FILE_MANAGER)
        );
        assert_eq!(
            available
                .preferred(&open_in, Some("vscode"))
                .map(|e| e.id.as_str()),
            Some("zed")
        );
        assert_eq!(
            available.preferred(&open_in, None).map(|e| e.id.as_str()),
            Some("zed")
        );
        assert!(
            Available::default()
                .preferred(&open_in, Some("zed"))
                .is_none()
        );
    }

    #[test]
    fn a_program_switched_off_or_missing_is_never_the_favorite_and_the_order_decides_the_first() {
        let mut available = two();
        available.editors.push(EditorInfo {
            missing: true,
            ..EditorInfo::new("mine", "Mine")
        });
        let mut open_in = OpenIn::default();
        let ids = |list: Vec<&EditorInfo>| -> Vec<String> {
            list.into_iter().map(|e| e.id.clone()).collect()
        };
        open_in.move_by(&["zed", FILE_MANAGER, "mine"], "mine", -2);
        assert_eq!(
            ids(available.shown(&open_in)),
            ["mine", "zed", FILE_MANAGER]
        );
        let first = |open_in: &OpenIn, last| {
            available
                .preferred(open_in, last)
                .map(|e: &EditorInfo| e.id.clone())
        };
        assert_eq!(first(&open_in, Some("mine")).as_deref(), Some("zed"));
        open_in.hidden.push("zed".into());
        assert_eq!(first(&open_in, Some("zed")).as_deref(), Some(FILE_MANAGER));
        assert_eq!(ids(available.shown(&open_in)), ["mine", FILE_MANAGER]);
        assert_eq!(ids(available.ordered(&open_in)).len(), 3);
        // A step past the end stops there, and an unknown id moves nothing.
        open_in.move_by(&["a", "b"], "a", 5);
        assert_eq!(open_in.order, ["b", "a"]);
        open_in.move_by(&["a", "b"], "c", 1);
        assert_eq!(open_in.order, ["b", "a"]);
    }

    #[test]
    fn a_label_is_the_hosts_and_an_unknown_id_shows_itself() {
        let available = two();
        assert_eq!(available.label(FILE_MANAGER), "Explorer");
        assert_eq!(available.label("nano"), "nano");
    }
}
