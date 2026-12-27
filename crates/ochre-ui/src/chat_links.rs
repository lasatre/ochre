//! Links in chat messages: T3's file link chips (`MarkdownFileLink`), with the menu a right-click
//! opens, and its menu on a web link (`externalLinkContextMenu`).

use std::path::{Path, PathBuf};

use crate::host_fs::HostFs;
use crate::terminal_links;
use ochre_i18n::{jsx, t};
use ochre_wire::editors::{FILE_MANAGER, Position};
use ochre_wire::media::{is_network_path, percent_decode, relative_to, without_drive_slash};
use rune::{PopupItem, PopupMenu, Tx};

use crate::app::AppState;

/// A local file a link names: where it is and what the link points at in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileTarget {
    pub(crate) path: PathBuf,
    pub(crate) line: Option<usize>,
    pub(crate) column: Option<usize>,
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

/// The `file:` URL of a path on this machine.
pub(crate) fn file_url(path: &Path) -> String {
    let path = path.to_string_lossy();
    if cfg!(windows) {
        return format!("file:///{}", path.replace('\\', "/"));
    }
    // A name may hold what a URL reads as its query or its anchor.
    let path = path
        .replace('%', "%25")
        .replace('#', "%23")
        .replace('?', "%3F");
    format!("file:///{}", path.trim_start_matches('/'))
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
        percent_decode(rest)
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
    let local = without_drive_slash(&local);
    let found = terminal_links::resolve_path_target(local, root, fs.home().as_deref());
    // Only looking at a share signs in to its server, and this runs as the reply is drawn.
    let place = found.path.to_string_lossy();
    if is_network_path(&place) && relative_to(&root.to_string_lossy(), &place).is_none() {
        return None;
    }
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

    /// A click on a file link, in T3's order (`handleOpenInFilePreview`): the Files tab for what
    /// the workspace holds and for any file or folder it can show, the full-screen view for a
    /// picture or video outside the workspace, the favorite editor for a Ctrl or ⌘ click.
    pub(crate) fn open_file_link(&mut self, target: &FileTarget, in_editor: bool, tx: &mut Tx) {
        if in_editor || self.workspace_root().is_none() {
            self.open_file_in_editor(None, target);
            return;
        }
        let folder = self.host_fs.is_dir(&target.path);
        if let Some(relative) = self.below_workspace(&target.path) {
            if folder {
                self.reveal_folder(&relative);
            } else {
                self.open_file(&relative, target.line);
            }
            return;
        }
        let path = target.path.to_string_lossy().into_owned();
        match self.linked_media(&path).filter(|_| !folder) {
            Some(media) => self.open_media(media, tx),
            None => self.open_file(&path, target.line),
        }
    }

    /// `path` below the workspace, `/`-separated; the workspace itself is empty.
    fn below_workspace(&self, path: &Path) -> Option<String> {
        relative_to(
            &self.workspace_root()?.to_string_lossy(),
            &path.to_string_lossy(),
        )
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
        let relative = self.below_workspace(&target.path);
        let media = self
            .linked_media(&target.path.to_string_lossy())
            .filter(|_| relative.is_none() && self.host_fs.is_file(&target.path));
        if media.is_some() {
            menu = menu.item(PopupItem::new("media", t!("Preview media")));
        }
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
        if !self.platform.paired() {
            menu = menu.item(PopupItem::new(
                "reveal",
                crate::browser_capture::reveal_label(),
            ));
        }
        if relative.is_some() {
            menu = menu.item(PopupItem::new("copy-relative", t!("Copy relative path")));
        }
        menu = menu.item(PopupItem::new("copy-full", t!("Copy full path")));
        let position = target.line.map(|line| match target.column {
            Some(column) => format!(":{line}:{column}"),
            None => format!(":{line}"),
        });
        self.show_menu(
            tx,
            menu,
            press,
            move |state: &mut AppState, picked, tx: &mut Tx| match picked {
                Some("diff") => {
                    if let Some((turn, file)) = changed_in.clone() {
                        state.open_diff(Some(crate::app::DiffSource::Turn(turn)), Some(file), tx);
                    }
                }
                Some("media") => {
                    if let Some(media) = media.clone() {
                        state.open_media(media, tx);
                    }
                }
                Some("open") => state.open_file_in_editor(None, &target),
                Some("browser") => {
                    let url = crate::chat_links::file_url(&target.path);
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
        self.show_menu(
            tx,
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
        let url = file_url(&dir.join("main.rs"));
        assert!(resolve(&fs, root, &url).is_some());
        assert!(!url.starts_with("file:////"), "{url}");
        #[cfg(unix)]
        {
            let odd = dir.join("50% #1?.md");
            std::fs::write(&odd, "x").expect("file");
            let found = resolve(&fs, root, &file_url(&odd)).expect("an odd name");
            assert_eq!(found.path, odd);
        }
        assert!(resolve(&fs, root, "https://example.com/main.rs").is_none());
        assert!(resolve(&fs, root, "missing.rs").is_none());
        assert!(resolve(&fs, root, "#top").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A window on a project's draft, beside its host, and a folder outside the project.
    fn window() -> (AppState, PathBuf, PathBuf) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let root = crate::test_home::new("linked");
        std::fs::create_dir_all(root.join("src")).expect("folder");
        std::fs::write(root.join("src/a.txt"), "a").expect("file");
        std::fs::write(root.join("shot.png"), "p").expect("file");
        let outside = crate::test_home::new("beside");
        std::fs::create_dir_all(outside.join("sub")).expect("folder");
        for name in ["shot 1.png", "clip.mp4", "tone.wav", "notes.txt"] {
            std::fs::write(outside.join(name), "one\ntwo\n").expect("file");
        }
        let (ochre, project) = rt.block_on(async {
            let ochre = ochre_engine::Ochre::open(ochre_engine::Config {
                home: crate::test_home::new("link-home"),
                claude_binary: Some("no-such-claude".into()),
                opencode_binary: Some("no-such-opencode".into()),
                gh_binary: None,
                glab_binary: None,
                mcp_port: 0,
            })
            .await
            .expect("ochre");
            let project = ochre
                .create_project("p", &root.to_string_lossy())
                .await
                .expect("project");
            (ochre, project)
        });
        let rt = crate::test_home::keep(rt);
        let mut state = AppState::over_engine(ochre, rt.clone());
        state.draft_project = Some(project);
        state.refresh();
        (state, root.to_path_buf(), outside.to_path_buf())
    }

    fn press(state: &mut AppState, href: &str) {
        state.open_chat_link(href, false, &mut Tx::default());
    }

    fn slashed(path: &Path) -> String {
        path.to_string_lossy().replace('\\', "/")
    }

    fn until(state: &mut AppState, done: impl Fn(&AppState) -> bool) {
        for _ in 0..1000 {
            if done(state) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            let _ = state.poll(1.0, &mut Tx::default());
        }
        panic!("never happened");
    }

    #[test]
    fn a_link_opens_where_t3_opens_it() {
        use crate::files::{FileLoad, Tab};
        let (mut state, root, outside) = window();
        let beside = slashed(&outside);
        // Of the workspace: the Files panel, pictures too.
        press(&mut state, "shot.png");
        assert_eq!(state.active_tab(), Some(&Tab::File("shot.png".into())));
        press(&mut state, &format!("{}/src/a.txt", slashed(&root)));
        assert_eq!(state.active_tab(), Some(&Tab::File("src/a.txt".into())));
        press(&mut state, "src");
        assert_eq!(state.active_tab(), Some(&Tab::Files));
        assert!(state.lightbox.is_none());
        // A picture elsewhere: the full-screen view, and no tab.
        press(&mut state, &format!("{beside}/shot%201.png"));
        assert_eq!(state.active_tab(), Some(&Tab::Files));
        let pages = state.lightbox.take().expect("the full-screen view").gallery;
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].1, "shot 1.png");
        press(&mut state, &format!("{beside}/clip.mp4"));
        assert!(state.players.shows_video());
        // Text, sound and folders elsewhere: the panel, read-only.
        let notes = format!("{beside}/notes.txt");
        press(&mut state, &format!("{notes}:2"));
        assert_eq!(state.active_tab(), Some(&Tab::File(notes.clone())));
        until(&mut state, |s| {
            matches!(s.files.views[&notes].load, FileLoad::Text(_))
        });
        assert!(state.files.views[&notes].editor.is_none());
        assert_eq!(state.files.views[&notes].reveal, Some(2));
        #[cfg(windows)]
        for href in [format!("/{notes}:2"), format!("file:///{notes}#L2")] {
            let target = state.file_link(&href).expect("a drive after a slash");
            assert_eq!(
                (slashed(&target.path), target.line),
                (notes.clone(), Some(2))
            );
        }
        let tone = format!("{beside}/tone.wav");
        press(&mut state, &tone);
        assert_eq!(state.active_tab(), Some(&Tab::File(tone.clone())));
        assert!(matches!(state.files.views[&tone].load, FileLoad::Player(_)));
        press(&mut state, &beside);
        until(
            &mut state,
            |s| matches!(&s.files.views[&beside].load, FileLoad::Folder(e) if e.len() == 5),
        );
    }

    #[test]
    fn a_share_outside_the_workspace_is_never_looked_at() {
        let dir = crate::test_home::new("shares");
        let fs = HostFs::local(crate::platform::native_for_tests());
        for href in [
            "//no-such-host/share/a.png",
            "file://no-such-host/share/a.png",
        ] {
            assert!(resolve(&fs, dir.as_path(), href).is_none(), "{href}");
        }
        assert!(resolve(&fs, dir.as_path(), "a%\u{e9}b.txt").is_none());
    }
}
