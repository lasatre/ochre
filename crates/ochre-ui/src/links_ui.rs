//! T3's "Open links in" (`browserLinkTarget`): where a link in the chat or a terminal opens.
//! Chat links follow `useOpenLink` (`apps/web/src/browser/useOpenLink.ts`); terminal links
//! follow `terminal-links.ts` and `openTerminalLinkInPreview.ts`.
//!
//! With the setting on "app", an http(s) link opens in a Browser tab of the open thread; a
//! click with Ctrl (⌘ on macOS) opens it in the system browser either way, and so does
//! anything else (no thread, no browser, another scheme).

use crate::terminal_links::{self, LinkKind, LinkMatch};
use ochre_i18n::t;
use rune::Tx;

use crate::app::AppState;

/// How long the pointer rests on a cell before its link shows (T3's `TERMINAL_LINK_HOVER_DELAY_MS`).
const HOVER_DELAY: f64 = 0.25;

/// What the pointer is over in one terminal pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TerminalLink {
    pub(crate) row: usize,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) text: String,
    /// What opening it does (a path link's fallback reading when its full text is no file).
    pub(crate) target: String,
    pub(crate) kind: LinkKind,
}

/// What activating a link opens: its URL, or its path (or a shorter reading of it) when that
/// exists under `cwd`. `None` when there is nothing to open. A path in the middle of prose or a
/// build prefix is tried after the whole text, the one under `column` first.
fn link_target(
    found: &LinkMatch,
    column: usize,
    cwd: &std::path::Path,
    fs: &crate::host_fs::HostFs,
) -> Option<String> {
    if found.kind == LinkKind::Url {
        return Some(found.text.clone());
    }
    let reading = |m: &LinkMatch| {
        std::iter::once(m.text.clone())
            .chain(m.fallback.iter().map(|(t, _)| t.clone()))
            .collect::<Vec<_>>()
    };
    let (under, elsewhere): (Vec<&LinkMatch>, Vec<&LinkMatch>) = found
        .inner
        .iter()
        .partition(|m| (m.start..m.end).contains(&column));
    reading(found)
        .into_iter()
        .chain(under.into_iter().flat_map(reading))
        .chain(elsewhere.into_iter().flat_map(reading))
        .find(|text| {
            let target = terminal_links::resolve_path_target(text, cwd, fs.home().as_deref());
            fs.exists(&target.path)
        })
}

/// T3's `isWebUrl`.
pub(crate) fn is_web_url(url: &str) -> bool {
    terminal_links::is_terminal_url(url.trim())
}

impl AppState {
    /// Whether an http(s) link goes to the Browser tab: the setting says "app", a thread is
    /// open and the browser can run.
    pub(crate) fn link_goes_to_app(&mut self, url: &str, force_system: bool) -> bool {
        !force_system
            && is_web_url(url)
            && self.settings.browser.link_target == "app"
            && self.browser_thread().is_some()
            && self.browser_factory().is_some()
    }

    /// A link in the chat or a terminal. `force_system` is the Ctrl or ⌘ click.
    pub(crate) fn open_link(&mut self, url: &str, force_system: bool, tx: &mut Tx) {
        let url = &*ochre_wire::forge_links::without_reference_format(url);
        if !force_system && self.settings.pull_request_links_open_in_app && !self.pr.projects_known
        {
            // The pull request check needs the repositories the host knows: ask once.
            let (client, link) = (self.client.clone(), url.to_owned());
            self.ask_with_tx(
                async move {
                    client
                        .call::<ochre_wire::method::PrPageProjects>(ochre_wire::Empty {})
                        .await
                        .map(|p| p.projects)
                        .unwrap_or_default()
                },
                move |state, tx, projects| {
                    state.pr.projects = projects;
                    state.pr.projects_known = true;
                    state.open_link(&link, force_system, tx);
                },
            );
            return;
        }
        if !force_system && self.open_pull_request_link(url, tx) {
            return;
        }
        if !force_system {
            self.open_issue_link(url, force_system, tx);
            return;
        }
        self.open_link_elsewhere(url, force_system, tx);
    }

    /// A link that is neither a pull request nor an issue the app opens itself.
    pub(crate) fn open_link_elsewhere(&mut self, url: &str, force_system: bool, tx: &mut Tx) {
        if self.link_goes_to_app(url, force_system) {
            self.open_in_browser_tab(url.trim(), tx);
            return;
        }
        if let Err(error) = tx.open_url(url) {
            self.toast(
                t!("Unable to open link"),
                Some(error.to_string()),
                true,
                ochre_wire::source_control::Cta::None,
            );
        }
    }

    /// The text of one row of a pane's screen, a character for each column.
    fn terminal_row_text(&self, terminal_id: &str, row: usize) -> Option<String> {
        let screen = self.terminal_panes.screen(terminal_id)?;
        let cells = &screen.rows_cells.get(row)?.cells;
        Some(cells.iter().map(|c| c.ch).collect())
    }

    /// The link at a cell, when it is one: a URL, or a path that names something that exists.
    pub(crate) fn terminal_link_at(
        &self,
        terminal_id: &str,
        row: usize,
        column: usize,
    ) -> Option<TerminalLink> {
        let line = self.terminal_row_text(terminal_id, row)?;
        let root = self.workspace_root();
        let found = terminal_links::link_at_in(
            &line,
            column,
            root.as_deref().and_then(std::path::Path::to_str),
            false,
        )?;
        let target = self.link_target_of(&found, column)?;
        Some(TerminalLink {
            row,
            start: found.start,
            end: found.end,
            text: found.text,
            target,
            kind: found.kind,
        })
    }

    fn link_target_of(&self, found: &LinkMatch, column: usize) -> Option<String> {
        if found.kind == LinkKind::Url {
            return Some(found.text.clone());
        }
        link_target(found, column, &self.workspace_root()?, &self.host_fs)
    }

    fn path_target(&self, text: &str) -> Option<terminal_links::PathTarget> {
        let cwd = self.workspace_root()?;
        Some(terminal_links::resolve_path_target(
            text,
            &cwd,
            self.host_fs.home().as_deref(),
        ))
    }

    /// The pointer moved over a pane's grid (`x`, `y` in its own points).
    pub(crate) fn terminal_hover(
        &mut self,
        terminal_id: &str,
        x: f32,
        y: f32,
        cell: (f32, f32),
        tx: &mut Tx,
    ) {
        let Some(screen) = self.terminal_panes.screen(terminal_id) else {
            return;
        };
        let column = (x / cell.0).floor().max(0.0) as usize;
        let row = (y / cell.1).floor().max(0.0) as usize;
        let inside = row < screen.rows_cells.len() && column < screen.cols;
        let now = (row, column);
        if self.terminal_panes.hover_cell.get(terminal_id) == Some(&now) {
            return;
        }
        self.terminal_panes
            .hover_cell
            .insert(terminal_id.to_owned(), now);
        self.terminal_panes.hover.remove(terminal_id);
        if inside {
            let due = self.clock + HOVER_DELAY;
            self.terminal_panes.hover_due = Some((terminal_id.to_owned(), due));
            tx.wake_at(due);
        } else {
            self.terminal_panes.hover_due = None;
        }
    }

    /// Shows the link under a pointer that rested on its cell for [`HOVER_DELAY`].
    pub(crate) fn terminal_hover_tick(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let Some((id, due)) = self.terminal_panes.hover_due.clone() else {
            return false;
        };
        if clock < due {
            tx.wake_at(due);
            return false;
        }
        self.terminal_panes.hover_due = None;
        let Some(&(row, column)) = self.terminal_panes.hover_cell.get(&id) else {
            return false;
        };
        match self.terminal_link_at(&id, row, column) {
            Some(link) => {
                self.terminal_panes.hover.insert(id, link);
                true
            }
            None => false,
        }
    }

    pub(crate) fn terminal_hover_leave(&mut self, terminal_id: &str) {
        self.terminal_panes.hover_due = None;
        self.terminal_panes.hover_cell.remove(terminal_id);
        self.terminal_panes.hover.remove(terminal_id);
    }

    /// A click on a link: a URL goes through [`Self::open_link`]; a path opens in the Files
    /// tab when it is a file of the workspace and in the system's own program otherwise.
    pub(crate) fn terminal_link_activate(
        &mut self,
        link: &TerminalLink,
        force_system: bool,
        tx: &mut Tx,
    ) {
        if link.kind == LinkKind::Url {
            self.open_link(&link.target, force_system, tx);
            return;
        }
        let Some(target) = self.path_target(&link.target) else {
            return;
        };
        let root = self.workspace_root();
        let inside = root
            .as_ref()
            .and_then(|root| target.path.strip_prefix(root).ok())
            .filter(|_| self.host_fs.is_file(&target.path))
            .map(|rel| rel.to_string_lossy().replace('\\', "/"));
        if let (Some(rel), false) = (inside, force_system) {
            self.open_file(&rel, target.line);
            return;
        }
        if !self.host_fs.is_local() {
            // The file is on another machine: the host opens it in the editor there.
            let is_file = self.host_fs.is_file(&target.path);
            self.open_in_editor(None, target.path.clone(), is_file);
            return;
        }
        let url = format!(
            "file:///{}",
            target.path.display().to_string().replace('\\', "/")
        );
        if let Err(error) = tx.open_url(&url) {
            self.toast(
                t!("Unable to open path"),
                Some(error.to_string()),
                true,
                ochre_wire::source_control::Cta::None,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen_with(lines: &[&str]) -> ochre_wire::Screen {
        let cols = 60;
        ochre_wire::Screen {
            cols,
            rows: lines.len(),
            rows_cells: lines
                .iter()
                .map(|line| ochre_wire::ScreenRow {
                    cells: (0..cols)
                        .map(|c| ochre_wire::ScreenCell {
                            ch: line.chars().nth(c).unwrap_or(' '),
                            ..Default::default()
                        })
                        .collect(),
                })
                .collect(),
            cursor: ochre_wire::Cursor {
                row: 0,
                col: 0,
                shape: ochre_wire::CursorShape::Block,
                visible: false,
            },
            display_offset: 0,
        }
    }

    #[test]
    fn links_open_in_the_browser_tab_only_when_the_setting_says_app() {
        let mut state = crate::browser_ui::tests::state();
        assert!(!state.link_goes_to_app("https://example.com/", false));
        state.settings.browser.link_target = "app".to_owned();
        assert!(state.link_goes_to_app("https://example.com/", false));
        // Ctrl or the command key sends it to the system browser either way.
        assert!(!state.link_goes_to_app("https://example.com/", true));
        // Only web addresses are taken.
        assert!(!state.link_goes_to_app("mailto:a@b.c", false));
        assert!(!state.link_goes_to_app("file:///a/b", false));
        // With no thread open there is no Browser tab to show it in.
        state.selected = None;
        assert!(!state.link_goes_to_app("https://example.com/", false));
    }

    #[test]
    fn a_terminal_url_is_a_link_under_the_pointer_and_prose_is_not() {
        let mut state = crate::browser_ui::tests::state();
        state.terminal_panes.set_screen(
            "t1".into(),
            std::sync::Arc::new(screen_with(&[
                "ready on http://localhost:3000/app, ok",
                "nothing here",
            ])),
        );
        let cell = (8.0, 16.0);
        let mut tx = rune::Tx::default();
        let mut hover_at = |state: &mut AppState, col: f32, row: f32, wait: bool| {
            state.terminal_hover("t1", col * cell.0, row * cell.1, cell, &mut tx);
            if wait {
                let due = state.clock + HOVER_DELAY;
                state.terminal_hover_tick(due, &mut tx);
            }
        };
        hover_at(&mut state, 15.0, 0.5, false);
        // The link waits for the pointer to rest.
        assert!(!state.terminal_panes.hover.contains_key("t1"));
        assert!(!state.terminal_hover_tick(state.clock + 0.1, &mut rune::Tx::default()));
        hover_at(&mut state, 15.0, 0.5, true);
        let hover = state.terminal_panes.hover.get("t1").expect("a link");
        assert_eq!(hover.text, "http://localhost:3000/app");
        assert_eq!((hover.row, hover.start, hover.end), (0, 9, 34));
        // Off the link, on another row, and out of the pane it is gone.
        hover_at(&mut state, 2.0, 0.5, true);
        assert!(!state.terminal_panes.hover.contains_key("t1"));
        hover_at(&mut state, 15.0, 1.5, true);
        assert!(!state.terminal_panes.hover.contains_key("t1"));
        hover_at(&mut state, 15.0, 0.5, false);
        hover_at(&mut state, 16.0, 0.5, true);
        assert!(state.terminal_panes.hover.contains_key("t1"));
        state.terminal_hover_leave("t1");
        assert!(!state.terminal_panes.hover.contains_key("t1"));
    }

    #[test]
    fn a_path_is_a_link_only_when_it_exists() {
        let dir = ochre_testdir::tempdir().expect("dir");
        std::fs::create_dir_all(dir.path().join("src")).expect("mkdir");
        std::fs::write(dir.path().join("src/main.rs"), "fn main() {}").expect("write");
        let fs = crate::host_fs::HostFs::local(crate::platform::native_for_tests());
        let target = |text: &str| {
            let found = &terminal_links::extract_links(text)[0];
            link_target(found, found.start, dir.path(), &fs)
        };
        assert_eq!(
            target("at src/main.rs:3:7"),
            Some("src/main.rs:3:7".to_owned())
        );
        assert_eq!(target("at ./src/main.rs"), Some("./src/main.rs".to_owned()));
        // The shorter reading is the one that exists: grep's `file:line:text`.
        assert_eq!(
            target("./src/main.rs:1:fn main()"),
            Some("./src/main.rs:1".to_owned())
        );
        assert_eq!(target("at src/gone.rs:3"), None);
        assert_eq!(
            target("see https://a.dev/x"),
            Some("https://a.dev/x".to_owned())
        );
    }

    #[test]
    fn web_urls_are_http_and_https_only() {
        assert!(is_web_url("https://example.com"));
        assert!(is_web_url(" HTTP://example.com "));
        assert!(!is_web_url("file:///a/b"));
        assert!(!is_web_url("mailto:a@b.c"));
        assert!(!is_web_url("src/a.rs"));
    }
}
