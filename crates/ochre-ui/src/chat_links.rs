//! Links in chat messages: T3's file link chips (`MarkdownFileLink`), with the menu a right-click
//! opens, and its menu on a web link (`externalLinkContextMenu`).

use std::path::{Path, PathBuf};

use crate::host_fs::HostFs;
use crate::terminal_links;
use ochre_i18n::{jsx, t};
use ochre_wire::editors::{FILE_MANAGER, Position};
use rune::{PopupItem, PopupMenu, Tx};

use crate::app::AppState;

/// A local file a link names: where it is and what the link points at in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileTarget {
    pub(crate) path: PathBuf,
    pub(crate) line: Option<usize>,
    pub(crate) column: Option<usize>,
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(byte) = u8::from_str_radix(&text[i + 1..i + 3], 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `L10`, `L10-L20`, `L10C5` after a `#`, as GitHub and agents write a position.
fn anchor_line(hash: &str) -> Option<(usize, Option<usize>)> {
    let rest = hash.strip_prefix('L')?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let line = digits.parse().ok()?;
    let column = rest[digits.len()..].strip_prefix('C').and_then(|c| {
        c.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .ok()
    });
    Some((line, column))
}

/// What `href` names when it is a file of this machine under `root` (or an absolute path), or
/// `None` when it is anything else: a web address, an anchor, another scheme, a missing file.
pub(crate) fn resolve(fs: &HostFs, root: &Path, href: &str) -> Option<FileTarget> {
    let href = href.trim();
    let (path_part, hash) = match href.split_once('#') {
        Some((path, hash)) => (path, Some(hash)),
        None => (href, None),
    };
    let local = if let Some(rest) = path_part.strip_prefix("file://") {
        let rest = percent_decode(rest);
        // `file:///C:/x` carries a drive after the empty host.
        let rest = rest
            .strip_prefix('/')
            .filter(|r| r.as_bytes().get(1) == Some(&b':'))
            .unwrap_or(&rest);
        rest.to_owned()
    } else if path_part.is_empty()
        || path_part.contains("://")
        || path_part.starts_with("mailto:")
        || path_part.starts_with("tel:")
        || path_part.starts_with("ochre-")
        || path_part.starts_with("thread-chip:")
    {
        return None;
    } else {
        percent_decode(path_part)
    };
    let found = terminal_links::resolve_path_target(&local, root, fs.home().as_deref());
    if !fs.exists(&found.path) {
        return None;
    }
    let (line, column) = match hash.and_then(anchor_line) {
        Some((line, column)) => (Some(line), column),
        None => (found.line, found.column),
    };
    Some(FileTarget {
        path: found.path,
        line,
        column,
    })
}

/// Whether the integrated browser can show a file (T3's `isBrowserPreviewFile`).
fn browser_previewable(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "html" | "htm" | "xhtml" | "svg"
        )
    })
}

impl AppState {
    /// The file `href` names in the open thread's folder.
    pub(crate) fn file_link(&self, href: &str) -> Option<FileTarget> {
        resolve(&self.host_fs, &self.workspace_root()?, href)
    }

    /// A click on a file link: the Files tab (T3's right panel) for a file of the workspace,
    /// the favorite editor for a Ctrl or ⌘ click or a file outside it.
    pub(crate) fn open_file_link(&mut self, target: &FileTarget, in_editor: bool) {
        let inside = self.workspace_root().and_then(|root| {
            target
                .path
                .strip_prefix(&root)
                .ok()
                .filter(|_| self.host_fs.is_file(&target.path))
                .map(|rel| rel.to_string_lossy().replace('\\', "/"))
        });
        match inside {
            Some(rel) if !in_editor => self.open_file(&rel, target.line),
            _ => self.open_file_in_editor(None, target),
        }
    }

    /// T3's "Open diff" on a file link: the newest turn that changed the file, and the file's
    /// place in that turn's diff. A turn whose diff is not read yet stops the search rather than
    /// show an older one.
    fn turn_changing(&self, target: &FileTarget) -> Option<(ochre_core::TurnId, usize)> {
        let root = self.workspace_root()?;
        let relative = target
            .path
            .strip_prefix(root)
            .ok()?
            .to_string_lossy()
            .replace('\\', "/");
        for turn in self
            .thread
            .as_ref()?
            .turns
            .iter()
            .rev()
            .filter(|turn| !turn.status.is_open() && turn.has_checkpoints())
        {
            let crate::app::DiffLoad::Loaded(files) = &self.turn_diff(&turn.id)?.load else {
                return None;
            };
            if let Some(index) = files.iter().position(|file| file.path == relative) {
                return Some((turn.id.clone(), index));
            }
        }
        None
    }

    fn open_file_in_editor(&mut self, editor: Option<&str>, target: &FileTarget) {
        let position = Position {
            line: target.line.and_then(|l| u32::try_from(l).ok()),
            column: target.column.and_then(|c| u32::try_from(c).ok()),
        };
        let is_file = self.host_fs.is_file(&target.path);
        self.open_in_editor_at(editor, target.path.clone(), is_file, position);
    }

    /// T3's context menu on a file link.
    pub(crate) fn file_link_menu(
        &mut self,
        target: FileTarget,
        press: rune::PointerPress,
        tx: &mut Tx,
    ) {
        let (_, preferred) = self.editor_choices();
        let mut menu = PopupMenu::new();
        let changed_in = self.turn_changing(&target);
        if changed_in.is_some() {
            menu = menu.item(PopupItem::new("diff", jsx!("Open diff")));
        }
        if let Some(editor) = preferred {
            menu = menu.item(PopupItem::new(
                "open",
                t!(
                    "Open in {editor}",
                    editor = crate::open_in::label(self, &editor)
                ),
            ));
        }
        if browser_previewable(&target.path) && self.browser_thread().is_some() {
            menu = menu.item(PopupItem::new("browser", t!("Open in integrated browser")));
        }
        menu = menu.item(PopupItem::new(
            "reveal",
            crate::browser_capture::reveal_label(),
        ));
        let relative = self.workspace_root().and_then(|root| {
            target
                .path
                .strip_prefix(root)
                .ok()
                .map(|rel| rel.to_string_lossy().replace('\\', "/"))
        });
        if relative.is_some() {
            menu = menu.item(PopupItem::new("copy-relative", t!("Copy relative path")));
        }
        menu = menu.item(PopupItem::new("copy-full", t!("Copy full path")));
        let position = target.line.map(|line| match target.column {
            Some(column) => format!(":{line}:{column}"),
            None => format!(":{line}"),
        });
        tx.popup_menu(
            menu,
            press,
            move |state: &mut AppState, picked, tx: &mut Tx| match picked {
                Some("diff") => {
                    if let Some((turn, file)) = changed_in.clone() {
                        state.open_diff(Some(crate::app::DiffSource::Turn(turn)), Some(file), tx);
                    }
                }
                Some("open") => state.open_file_in_editor(None, &target),
                Some("browser") => {
                    let url = format!(
                        "file:///{}",
                        target.path.display().to_string().replace('\\', "/")
                    );
                    state.open_in_browser_tab(&url, tx);
                }
                Some("reveal") => {
                    let is_file = state.host_fs.is_file(&target.path);
                    state.open_in_editor(Some(FILE_MANAGER), target.path.clone(), is_file);
                }
                Some("copy-relative") => {
                    tx.copy(format!(
                        "{}{}",
                        relative.clone().unwrap_or_default(),
                        position.clone().unwrap_or_default()
                    ));
                }
                Some("copy-full") => {
                    tx.copy(format!(
                        "{}{}",
                        target.path.display(),
                        position.clone().unwrap_or_default()
                    ));
                }
                _ => {}
            },
        );
    }

    /// T3's context menu on a web link: where to open it, and Copy Link.
    pub(crate) fn web_link_menu(&mut self, url: String, press: rune::PointerPress, tx: &mut Tx) {
        let mut menu = PopupMenu::new();
        if self.link_goes_to_app(&url, false) || self.browser_thread().is_some() {
            menu = menu.item(PopupItem::new("preview", t!("Open in integrated browser")));
        }
        menu = menu
            .item(PopupItem::new("external", t!("Open in system browser")))
            .item(PopupItem::new("copy", t!("Copy Link")));
        tx.popup_menu(
            menu,
            press,
            move |state: &mut AppState, picked, tx: &mut Tx| match picked {
                Some("preview") => state.open_in_browser_tab(url.trim(), tx),
                Some("external") => state.open_link(&url, true, tx),
                Some("copy") => tx.copy(url.clone()),
                _ => {}
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_name_files_by_path_url_and_anchor() {
        let dir = crate::test_home::new("links");
        std::fs::write(dir.join("main.rs"), "fn main() {}").expect("file");
        let root = dir.as_path();
        let fs = HostFs::local(crate::platform::native_for_tests());
        let found = resolve(&fs, root, "main.rs#L12C3").expect("relative");
        assert_eq!(found.path, dir.join("main.rs"));
        assert_eq!((found.line, found.column), (Some(12), Some(3)));
        assert_eq!(
            resolve(&fs, root, "main.rs:7").and_then(|f| f.line),
            Some(7)
        );
        let url = format!(
            "file:///{}",
            dir.join("main.rs").display().to_string().replace('\\', "/")
        );
        assert!(resolve(&fs, root, &url).is_some());
        assert!(resolve(&fs, root, "https://example.com/main.rs").is_none());
        assert!(resolve(&fs, root, "missing.rs").is_none());
        assert!(resolve(&fs, root, "#top").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
