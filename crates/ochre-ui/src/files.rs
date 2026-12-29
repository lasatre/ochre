//! T3's right panel tabs (`RightPanelTabs.tsx`) with its Files tree (`FileBrowserPanel.tsx`) and
//! read-only file viewer (`FilePreviewPanel.tsx`): files open beside the chat from quick open,
//! the tree, and `@` mentions.

use ochre_i18n::{jsx, t};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::broadcast::TextInput;
use ochre_wire::media::is_host_path;
use ochre_wire::{EntryKind, ReadFile};
use rune::{Color, El, GrowthSpec, ScrollSpec, Span, SurfaceFit, TextEdit, Tx, col, el, row, text};
use rune_kit::markdown::Markdown;
use rune_kit::{FileNode, FileTree, Kit, Menu, MenuEntry, MenuItem, Tree, TreeItem, TreeModel};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::layout::{MouseDrag as _, tap};
use crate::view::glyph;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Tab {
    Diff,
    Files,
    File(String),
    /// A side chat of the open thread (T3's `thread` surface).
    Side(ochre_core::ThreadId),
    /// A browser tab of the open thread (T3's `preview` surface), by the registry's id.
    Browser(String),
    /// A pull request of the open thread (T3's `pull-request` surface), by `PageRef::key`.
    PullRequest(String),
    /// An issue of the open thread (T3's `issue` surface), by `issue_page::key_of_ref`.
    Issue(String),
    /// The pull requests and issues linked to the open thread (T3's `pull-requests` surface).
    Linked,
    /// The thread's terminals docked in the panel (T3's `terminal` surface).
    Terminal,
    /// The thread's subagents (T3's `subagents` surface).
    Subagents,
}

impl Tab {
    fn id(&self) -> String {
        match self {
            Tab::Diff => "diff".into(),
            Tab::Files => "files".into(),
            Tab::File(path) => format!("file:{path}"),
            Tab::Side(id) => format!("side:{id}"),
            Tab::Browser(id) => format!("browser:{id}"),
            Tab::PullRequest(key) => format!("pr:{key}"),
            Tab::Issue(key) => format!("issue:{key}"),
            Tab::Linked => "linked".into(),
            Tab::Terminal => "terminal".into(),
            Tab::Subagents => "subagents".into(),
        }
    }

    fn title(&self) -> String {
        match self {
            Tab::Diff => t!("Diff"),
            Tab::Files => t!("Files"),
            Tab::File(path) => path.rsplit('/').next().unwrap_or(path).to_owned(),
            Tab::Side(_) => crate::side_chat_ui::DEFAULT_TITLE.text(),
            Tab::Browser(_) => t!("Browser"),
            Tab::PullRequest(key) => format!("#{}", key.rsplit('#').next().unwrap_or(key)),
            // The key's parts: tracker, host, scope, issue key, project.
            Tab::Linked => t!("Linked items"),
            Tab::Terminal => t!("Terminal"),
            Tab::Subagents => t!("Subagents"),
            Tab::Issue(key) => {
                let parts: Vec<&str> = key.split('\u{1}').collect();
                match (parts.first(), parts.get(3)) {
                    (Some(&"github"), Some(k)) => format!("#{k}"),
                    (_, Some(k)) => (*k).to_owned(),
                    _ => t!("Issue"),
                }
            }
        }
    }
}

pub(crate) enum FileLoad {
    Loading,
    Text(Rc<ReadFile>),
    Image(ochre_wire::workspace::AssetRef),
    /// A video or audio file.
    Player(crate::chat_media::Media),
    /// A folder outside the workspace a link named.
    Folder(Vec<ochre_wire::Entry>),
    Failed(String),
}

pub(crate) struct FileView {
    pub(crate) load: FileLoad,
    pub(crate) wrap: bool,
    /// Markdown shows rendered (T3's default) or as source.
    pub(crate) rendered: bool,
    /// 1-based line to show and mark.
    pub(crate) reveal: Option<usize>,
    /// The editor, for a whole text file small enough to edit.
    pub(crate) editor: Option<TextEdit>,
    /// What is on disk, as last read or saved.
    pub(crate) saved: String,
    /// Counts the saves that landed: a reread that began before one is out of date.
    pub(crate) saves: u64,
    /// The file's text as the editor holds it, without the gap chips comments make room with.
    pub(crate) plain: String,
}

/// Files larger than this open read-only (T3 edits up to its 1 MB read limit; Ochre's editor
/// lays the whole file out, so it stops sooner).
pub(crate) const EDIT_MAX_BYTES: u64 = 256 * 1024;
impl FileView {
    /// Unsaved edits: the tab shows a dot.
    pub(crate) fn pending(&self) -> bool {
        self.editor.is_some() && self.plain != self.saved
    }
}

fn tree_ids(tree: &TreeModel<FileNode<Ignored>>) -> Vec<String> {
    fn walk(tree: &TreeModel<FileNode<Ignored>>, parent: Option<&str>, out: &mut Vec<String>) {
        for id in tree.children(parent) {
            out.push(id.to_owned());
            walk(tree, Some(id), out);
        }
    }
    let mut out = Vec::new();
    walk(tree, None, &mut out);
    out
}

/// A tree row git ignores: shown dimmed; `folder` for a whole ignored folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ignored {
    pub(crate) ignored: bool,
    pub(crate) folder: bool,
}

#[derive(Default)]
pub(crate) struct Files {
    pub(crate) tabs: Vec<Tab>,
    pub(crate) active: usize,
    /// Closed tabs, newest last (T3's view.reopenClosed).
    pub(crate) closed: Vec<Tab>,
    pub(crate) views: HashMap<String, FileView>,
    /// The workspace tree; a node's data says git ignores it (a folder git ignores is one row).
    pub(crate) tree: Option<TreeModel<FileNode<Ignored>>>,
    /// When the last key went to the tree, to tell it from a click.
    pub(crate) tree_key: Option<rune::time::Instant>,
    pub(crate) tree_query: TextEdit,
    pub(crate) add_menu: bool,
    /// The Browser entry's profile list is open.
    pub(crate) add_menu_profiles: bool,
    /// The launcher's "Open browser in a profile" list is open.
    pub(crate) launcher_profiles: bool,
    pub(crate) hover: Option<String>,
    /// Tabs picked with Shift-click, by id, to move or close together.
    pub(crate) selected: Vec<String>,
    /// Where the tab strip is scrolled: offset, furthest offset and viewport width, as last drawn.
    pub(crate) strip_scroll: Rc<std::cell::Cell<[f32; 3]>>,
    pub(crate) copied: Option<String>,
    /// T3's "Show file explorer": the tree beside an open file.
    pub(crate) explorer: bool,
    /// The panel is hidden, its tabs kept (T3's panel toggle; only closing a tab closes it).
    pub(crate) hidden: bool,
    /// T3's maximized right panel: it fills the window beside the sidebar and the chat steps
    /// aside. Reset with the panel whenever the thread changes.
    pub(crate) maximized: bool,
    /// The panel was asked to open maximized while it had no tab: the next surface does.
    pub(crate) maximize_next: bool,
    /// The mutation id the window last acted on (see `workspace_sync`).
    pub(crate) mutation: Option<crate::workspace_sync::Seen>,
    /// A tree load is under way (T3's "Refreshing…").
    pub(crate) refreshing: bool,
}

/// About one tab's width: how far a drag moves a tab one place.
const TAB_STEP: f32 = 110.0;

const IMAGE_EXTENSIONS: [&str; 8] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "tiff"];

fn extension(path: &str) -> String {
    path.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_mermaid(path: &str) -> bool {
    matches!(extension(path).as_str(), "mmd" | "mermaid")
}

fn is_markdown(path: &str) -> bool {
    matches!(extension(path).as_str(), "md" | "mdx" | "markdown")
}

/// T3 shows CSV and TSV as a table by default.
fn table_separator(path: &str) -> Option<char> {
    match extension(path).as_str() {
        "csv" => Some(','),
        "tsv" => Some('\t'),
        _ => None,
    }
}

/// Rows of delimited text, with RFC 4180 quoting (`""` inside quotes is a quote).
pub(crate) fn parse_table(text: &str, separator: char) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cell.push('"');
                chars.next();
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            c if c == separator && !quoted => row.push(std::mem::take(&mut cell)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows
}

/// T3's table preview: the first row as the header, the rest below, 2,000 rows at most.
fn table_view(source: &str, separator: char, kit: &Kit) -> El {
    let rows = parse_table(source, separator);
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut grid = col().gap(0.0);
    for (index, cells) in rows.iter().take(2_000).enumerate() {
        let mut line = row().border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted);
        for c in 0..columns {
            let value = cells.get(c).cloned().unwrap_or_default();
            line = line.child(
                text(value)
                    .font(if index == 0 {
                        kit.ty.small_medium
                    } else {
                        kit.ty.small
                    })
                    .color(if index == 0 {
                        kit.c.text_base
                    } else {
                        kit.c.text_muted
                    })
                    .w(160.0)
                    .px(8.0)
                    .py(4.0)
                    .truncate()
                    .border_sides([0.0, 1.0, 0.0, 0.0], kit.c.border_muted),
            );
        }
        grid = grid.child(line);
    }
    col()
        .key("file-table")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .scroll_xy()
        .child(grid)
}

/// The highlighter's language for a file name.
pub(crate) fn language(path: &str) -> Option<&'static str> {
    Some(match extension(path).as_str() {
        "rs" => "rust",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "py" => "python",
        "go" => "go",
        "json" | "jsonc" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "md" | "mdx" => "markdown",
        "sh" | "bash" | "zsh" => "bash",
        "ps1" => "powershell",
        "c" | "h" => "c",
        "cc" | "cpp" | "hpp" => "cpp",
        "cs" => "csharp",
        "java" => "java",
        "kt" => "kotlin",
        "swift" => "swift",
        "rb" => "ruby",
        "php" => "php",
        "css" | "scss" => "css",
        "html" | "htm" => "html",
        "sql" => "sql",
        "lua" => "lua",
        _ => return None,
    })
}

impl AppState {
    pub(crate) fn right_panel_open(&self) -> bool {
        !self.files.tabs.is_empty() && !self.files.hidden
    }

    /// Whether the open panel fills the window.
    pub(crate) fn right_panel_maximized(&self) -> bool {
        self.files.maximized && self.right_panel_open()
    }

    /// T3's `rightPanel.toggleMaximized`: a closed panel opens straight into maximized.
    pub(crate) fn toggle_right_panel_maximized(&mut self) {
        if self.right_panel_open() {
            self.files.maximized = !self.files.maximized;
        } else if self.files.tabs.is_empty() {
            self.files.maximize_next = true;
            self.surfaces_open = true;
        } else {
            self.files.hidden = false;
            self.files.maximized = true;
        }
    }

    /// Hides the panel; its tabs, and the side chats among them, stay.
    pub(crate) fn hide_right_panel(&mut self) {
        self.float_on_panel_close();
        self.files.hidden = true;
        self.files.maximized = false;
        self.files.maximize_next = false;
        self.surfaces_open = false;
        self.files.add_menu = false;
    }

    /// Shows a tab, adding it after the active one when it is new.
    pub(crate) fn show_tab(&mut self, tab: Tab) {
        if self.compact() {
            // One screen at a time: the tab comes to the front of what it was opened from.
            self.details_popover = false;
            self.terminal_open &= tab == Tab::Terminal;
        }
        if tab == Tab::Linked {
            self.load_linked_ranks();
        }
        self.surfaces_open = false;
        self.files.add_menu = false;
        self.files.hidden = false;
        if std::mem::take(&mut self.files.maximize_next) {
            self.files.maximized = true;
        }
        if let Some(at) = self.files.tabs.iter().position(|t| *t == tab) {
            self.files.active = at;
            self.save_side_tabs();
            return;
        }
        let at = if self.files.tabs.is_empty() {
            0
        } else {
            (self.files.active + 1).min(self.files.tabs.len())
        };
        self.files.tabs.insert(at, tab);
        self.files.active = at;
        self.save_side_tabs();
    }

    /// Moves a tab to `to` (clamped) and keeps it active.
    pub(crate) fn move_tab(&mut self, from: usize, to: usize) {
        if from >= self.files.tabs.len() {
            return;
        }
        let to = to.min(self.files.tabs.len() - 1);
        let tab = self.files.tabs.remove(from);
        self.files.tabs.insert(to, tab);
        self.files.active = to;
        self.save_side_tabs();
    }

    /// Shift-click: adds the tab to the selection or takes it out. The first one also selects
    /// the tab that was open.
    pub(crate) fn toggle_tab_selected(&mut self, index: usize) {
        let Some(id) = self.files.tabs.get(index).map(Tab::id) else {
            return;
        };
        if self.files.selected.is_empty()
            && let Some(active) = self.files.tabs.get(self.files.active).map(Tab::id)
            && active != id
        {
            self.files.selected.push(active);
        }
        match self.files.selected.iter().position(|s| *s == id) {
            Some(at) => {
                self.files.selected.remove(at);
            }
            None => self.files.selected.push(id),
        }
    }

    /// T3's "Close selected tabs".
    pub(crate) fn close_selected_tabs(&mut self) {
        let picked: Vec<usize> = self
            .files
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| self.files.selected.contains(&t.id()))
            .map(|(i, _)| i)
            .collect();
        self.files.selected.clear();
        self.close_tabs_where(|i| !picked.contains(&i));
    }

    /// A drag of `steps` places: the selected tabs move together when the dragged one is in the
    /// selection, else only the dragged tab does.
    pub(crate) fn move_tabs(&mut self, index: usize, steps: isize) {
        let Some(dragged) = self.files.tabs.get(index).map(Tab::id) else {
            return;
        };
        if !self.files.selected.contains(&dragged) {
            self.files.selected.clear();
            self.move_tab(index, (index as isize + steps).max(0) as usize);
            return;
        }
        let target = (index as isize + steps).clamp(0, self.files.tabs.len() as isize - 1) as usize;
        let target_id = self.files.tabs[target].id();
        if self.files.selected.contains(&target_id) {
            return;
        }
        let active = self.files.tabs.get(self.files.active).cloned();
        let (moving, mut rest): (Vec<Tab>, Vec<Tab>) = std::mem::take(&mut self.files.tabs)
            .into_iter()
            .partition(|t| self.files.selected.contains(&t.id()));
        let at = rest.iter().position(|t| t.id() == target_id).unwrap_or(0);
        let at = if steps > 0 { at + 1 } else { at };
        for (n, tab) in moving.into_iter().enumerate() {
            rest.insert(at + n, tab);
        }
        self.files.tabs = rest;
        if let Some(active) = active {
            self.files.active = self
                .files
                .tabs
                .iter()
                .position(|t| *t == active)
                .unwrap_or(0);
        }
        self.save_side_tabs();
    }

    /// Closes every tab whose index `keep` rejects, highest first.
    fn close_tabs_where(&mut self, keep: impl Fn(usize) -> bool) {
        for index in (0..self.files.tabs.len()).rev() {
            if !keep(index) {
                self.close_tab(index);
            }
        }
    }

    /// T3's tab menu: Copy path (files), Close, Close others, Close to the right, Close all.
    pub(crate) fn tab_menu(&mut self, index: usize, press: rune::PointerPress, tx: &mut Tx) {
        let Some(tab) = self.files.tabs.get(index).cloned() else {
            return;
        };
        let count = self.files.tabs.len();
        let mut menu = rune::PopupMenu::new();
        if let Tab::File(_) = &tab {
            menu = menu
                .item(rune::PopupItem::new("copy-path", t!("Copy path")))
                .separator();
        }
        if let Tab::Browser(id) = &tab {
            let muted = self.browser.muted.contains(id);
            menu = menu
                .item(
                    rune::PopupItem::new("duplicate", t!("Duplicate"))
                        .enabled(self.browser.tab(id).is_some_and(|t| t.nav.url().is_some())),
                )
                .item(rune::PopupItem::new(
                    "toggle-mute",
                    if muted {
                        t!("Unmute tab")
                    } else {
                        t!("Mute tab")
                    },
                ))
                .separator();
        }
        if let Tab::Side(_) = &tab {
            menu = menu
                .item(rune::PopupItem::new(
                    "open-in-main",
                    t!("Open in main view"),
                ))
                .separator();
        }
        let selected = self.files.selected.contains(&tab.id());
        menu = menu
            .item(if selected {
                rune::PopupItem::new("close-selected", t!("Close selected tabs"))
            } else {
                rune::PopupItem::new("close", t!("Close"))
            })
            .item(rune::PopupItem::new("close-others", t!("Close others")).enabled(count > 1))
            .item(
                rune::PopupItem::new("close-right", t!("Close to the right"))
                    .enabled(index + 1 < count),
            )
            .item(rune::PopupItem::new("close-all", t!("Close all")));
        self.show_menu(
            tx,
            menu,
            press,
            move |state: &mut AppState, picked, tx: &mut Tx| match picked {
                Some("copy-path") => {
                    if let Tab::File(path) = &tab {
                        tx.copy(path.clone());
                    }
                }
                Some("duplicate") => {
                    if let Tab::Browser(id) = &tab {
                        state.duplicate_browser_tab(id, tx);
                    }
                }
                Some("toggle-mute") => {
                    if let Tab::Browser(id) = &tab {
                        state.toggle_tab_muted(id);
                    }
                }
                Some("open-in-main") => {
                    if let Tab::Side(id) = &tab {
                        state.open_side_in_main(id.clone(), tx);
                    }
                }
                Some("close") => state.close_tab(index),
                Some("close-selected") => state.close_selected_tabs(),
                Some("close-others") => {
                    state.close_tabs_where(|i| i == index);
                }
                Some("close-right") => state.close_tabs_where(|i| i <= index),
                Some("close-all") => state.close_right_panel(),
                _ => {}
            },
        );
    }

    /// T3's "Duplicate": a new browser tab on the same page, in the same profile.
    pub(crate) fn duplicate_browser_tab(&mut self, id: &str, tx: &mut Tx) {
        let Some(tab) = self.browser.tab(id).cloned() else {
            return;
        };
        let Some(url) = tab.nav.url().map(str::to_owned) else {
            return;
        };
        self.open_browser_tab_in(Some(&url), Some(&tab.profile_id), tx);
    }

    /// T3's "Mute tab" / "Unmute tab".
    pub(crate) fn toggle_tab_muted(&mut self, id: &str) {
        // `browser_sync_visibility` tells the page, which is quiet while hidden as well.
        if !self.browser.muted.remove(id) {
            self.browser.muted.insert(id.to_owned());
        }
    }

    pub(crate) fn close_tab(&mut self, index: usize) {
        if index >= self.files.tabs.len() {
            return;
        }
        let tab = self.files.tabs.remove(index);
        self.files.closed.push(tab.clone());
        match &tab {
            Tab::Diff => self.diff_panel = None,
            Tab::File(path) => {
                self.files.views.remove(path);
            }
            Tab::Files => {}
            Tab::Side(id) => {
                self.close_side_tab(id.clone());
            }
            Tab::Browser(id) => self.close_browser_tab(id),
            Tab::PullRequest(_) | Tab::Issue(_) | Tab::Linked | Tab::Subagents => {}
            Tab::Terminal => self.terminal_open = false,
        }
        if self.files.active >= index && self.files.active > 0 {
            self.files.active -= 1;
        }
        self.files.active = self
            .files
            .active
            .min(self.files.tabs.len().saturating_sub(1));
        self.save_side_tabs();
    }

    /// Drops the Diff tab once the diff panel went away elsewhere.
    pub(crate) fn sync_diff_tab(&mut self) {
        if self.diff_panel.is_none()
            && let Some(at) = self.files.tabs.iter().position(|t| *t == Tab::Diff)
        {
            self.close_tab(at);
        }
    }

    pub(crate) fn close_right_panel(&mut self) {
        self.release_side_tabs();
        self.close_browser_tabs();
        self.files = Files::default();
        self.diff_panel = None;
        self.surfaces_open = false;
        self.save_side_tabs();
    }

    pub(crate) fn active_tab(&self) -> Option<&Tab> {
        self.files.tabs.get(self.files.active)
    }

    pub(crate) fn workspace_root(&self) -> Option<PathBuf> {
        let subject = self.subject_id();
        self.workspace_root_of(subject.as_ref(), self.draft_project.as_ref())
    }

    fn workspace(&self) -> Option<PathBuf> {
        self.workspace_root()
    }

    /// The composer's `@` search: files and folders, 80 at most (T3's `useComposerPathSearch`).
    pub(crate) fn search_mentions(&mut self, query: String) {
        if self
            .cs()
            .mention_search
            .as_ref()
            .is_some_and(|(q, _)| *q == query)
        {
            return;
        }
        if self.workspace_root().is_none() {
            return;
        }
        let root = self.root_ref();
        self.cs_mut().mention_search = None;
        let pane = self.subject_pane();
        let client = self.client.clone();
        self.spawn_message(async move {
            let entries = search_entries(&client, root, &query, None, 80).await;
            Incoming::MentionsFound {
                pane,
                query,
                entries,
            }
        });
    }

    /// Quick open's search, off the UI thread; results for an older query are dropped.
    pub(crate) fn search_palette_files(&mut self) {
        if self.palette_view.last() != Some(&crate::palette::View::Files) {
            return;
        }
        if self.workspace_root().is_none() {
            return;
        }
        let root = self.root_ref();
        let query = self.palette_query.text.trim().to_owned();
        let client = self.client.clone();
        self.spawn_message(async move {
            let entries = search_entries(&client, root, &query, Some(EntryKind::File), 200)
                .await
                .into_iter()
                .map(|e| e.path)
                .collect::<Vec<_>>();
            Incoming::FilesFound { query, entries }
        });
    }

    fn open_tree_file(&mut self, id: &str) {
        let node = self.files.tree.as_ref().and_then(|tree| tree.get(id));
        if node.is_some_and(|n| !n.dir && !n.data.is_some_and(|d| d.folder)) {
            self.open_file(id, None);
        }
    }

    /// T3's `openFile`: a tab for the file, at `line` when given.
    pub(crate) fn open_file(&mut self, path: &str, line: Option<usize>) {
        if self.workspace().is_none() {
            return;
        }
        let path = path.trim_start_matches("./").to_owned();
        let outside = is_host_path(&path);
        let path = if outside {
            path.replace('\\', "/")
        } else {
            path
        };
        self.show_tab(Tab::File(path.clone()));
        if let Some(view) = self.files.views.get_mut(&path) {
            view.reveal = line;
            return;
        }
        let folder = outside && self.host_fs.is_dir(Path::new(&path));
        let image = !folder && IMAGE_EXTENSIONS.contains(&extension(&path).as_str());
        let player = (!folder).then(|| self.playable(&path)).flatten();
        let settled = image || player.is_some();
        self.files.views.insert(
            path.clone(),
            FileView {
                load: if let Some(media) = player {
                    FileLoad::Player(media)
                } else if image {
                    FileLoad::Image(self.file_asset(&path))
                } else {
                    FileLoad::Loading
                },
                wrap: self.settings.appearance.typography.word_wrap,
                rendered: true,
                reveal: line,
                editor: None,
                saved: String::new(),
                saves: 0,
                plain: String::new(),
            },
        );
        if folder {
            self.list_host_folder(path);
        } else if !settled {
            self.spawn_read(path, false);
        }
    }

    /// The bytes of a file a tab shows; one outside the workspace has its whole path.
    pub(crate) fn file_asset(&self, path: &str) -> ochre_wire::workspace::AssetRef {
        use ochre_wire::workspace::AssetRef;
        if is_host_path(path) {
            AssetRef::Media {
                path: path.to_owned(),
            }
        } else {
            AssetRef::Workspace {
                root: self.root_ref(),
                path: path.to_owned(),
            }
        }
    }

    pub(crate) fn list_host_folder(&mut self, path: String) {
        let (client, root) = (self.client.clone(), self.root_ref());
        let asked = path.clone();
        self.ask_then(
            async move {
                let params = ochre_wire::FilePathParams { root, path: asked };
                client
                    .call::<ochre_wire::method::FileList>(params)
                    .await
                    .map_err(|e| crate::client_calls::read_failure(&e))
            },
            move |state, listed| {
                if let Some(view) = state.files.views.get_mut(&path) {
                    view.load = match listed {
                        Ok(entries) => FileLoad::Folder(entries),
                        Err(error) => FileLoad::Failed(error),
                    };
                }
            },
        );
    }

    pub(crate) fn file_read(&mut self, path: String, result: Result<ReadFile, String>) {
        if let Some(view) = self.files.views.get_mut(&path) {
            if let Ok(file) = &result
                && !is_host_path(&path)
                && !file.truncated
                && file.byte_length <= EDIT_MAX_BYTES
            {
                let mut edit = TextEdit::default();
                edit.replace_text(&file.contents);
                edit.set_caret(0);
                view.editor = Some(edit);
                view.plain = file.contents.clone();
                view.saved = file.contents.clone();
            }
            view.load = match result {
                Ok(file) => FileLoad::Text(Rc::new(file)),
                Err(error) => FileLoad::Failed(error),
            };
            self.recover_file_draft(&path);
        }
    }

    /// T3's Files surface: the workspace's tree.
    /// T3's view.reopenClosed: brings back the last closed panel tab.
    pub(crate) fn reopen_closed_tab(&mut self, tx: &mut Tx) {
        // A side chat that was deleted cannot be reopened; the next closed tab is.
        while let Some(tab) = self.files.closed.pop() {
            match tab {
                Tab::File(path) => self.open_file(&path, None),
                Tab::Files => self.open_files_tab(),
                Tab::Diff => self.toggle_diff_panel(tx),
                Tab::Side(id) => {
                    if !self.reopen_side_tab(id, tx) {
                        continue;
                    }
                }
                Tab::Browser(id) => self.reopen_browser_tab(&id, tx),
                Tab::PullRequest(key) => self.show_tab(Tab::PullRequest(key)),
                Tab::Issue(key) => self.show_tab(Tab::Issue(key)),
                Tab::Linked => self.show_tab(Tab::Linked),
                Tab::Subagents => self.show_tab(Tab::Subagents),
                Tab::Terminal => self.open_terminal_tab(tx),
            }
            break;
        }
    }

    /// A breadcrumb's click: the Files tab with that folder open.
    pub(crate) fn reveal_folder(&mut self, folder: &str) {
        self.open_files_tab();
        if let Some(tree) = &mut self.files.tree
            && tree.contains(folder)
        {
            tree.expand_to(folder);
            tree.set_expanded(folder, true);
        }
    }

    pub(crate) fn open_files_tab(&mut self) {
        self.show_tab(Tab::Files);
        if self.files.tree.is_none() {
            self.load_tree();
        }
    }

    pub(crate) fn load_tree(&mut self) {
        if self.workspace().is_none() {
            return;
        }
        let root = self.root_ref();
        self.files.refreshing = true;
        let client = self.client.clone();
        self.spawn_message(async move {
            let tree = client
                .call::<ochre_wire::method::WorkspaceTree>(root)
                .await
                .unwrap_or_default();
            let mut files: Vec<(String, Ignored)> = tree
                .files
                .into_iter()
                .map(|e| (e.path, Ignored::default()))
                .collect();
            // T3 lists what git ignores too, dimmed.
            files.extend(tree.ignored.into_iter().map(|e| {
                let folder = e.kind == EntryKind::Directory;
                (
                    e.path,
                    Ignored {
                        ignored: true,
                        folder,
                    },
                )
            }));
            Incoming::TreeLoaded { files }
        });
    }

    pub(crate) fn tree_loaded(&mut self, files: Vec<(String, Ignored)>) {
        let mut tree = FileTree::new().build(files);
        // A refreshed tree keeps the folders open that were open; folders new to it keep the
        // default.
        if let Some(old) = &self.files.tree {
            let open = crate::workspace_sync::open_folders(old);
            let known: Vec<String> = tree_ids(&tree);
            for id in known.iter().filter(|id| old.contains(id)) {
                tree.set_expanded(id, open.contains(id));
            }
        }
        self.files.tree = Some(tree);
        self.filter_tree();
    }

    fn filter_tree(&mut self) {
        let query = self.files.tree_query.text.trim().to_lowercase();
        if let Some(tree) = &mut self.files.tree {
            if query.is_empty() {
                tree.clear_filter();
            } else {
                tree.filter(|n| n.path.to_lowercase().contains(&query));
            }
        }
    }
}

/// The right panel: T3's tab strip over the active surface.
pub(crate) fn right_panel(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let mut strip = row()
        .key("right-panel-tabs")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(4.0)
        .center_y()
        .scroll_x();
    {
        let seen = state.files.strip_scroll.clone();
        strip = strip.on_scroll_offset(move |at: rune::ScrollPos| {
            seen.set([at.offset[0], at.max[0], at.viewport[0]]);
        });
    }
    let selected_ids = &state.files.selected;
    for (index, tab) in state.files.tabs.iter().enumerate() {
        let id = tab.id();
        let active = index == state.files.active;
        // A finger cannot hover: the open tab always shows its close button.
        let hovered =
            state.files.hover.as_deref() == Some(id.as_str()) || (state.touch() && active);
        let mut title = tab.title();
        let mut dot = None;
        if let Tab::Side(side) = tab {
            title = crate::side_chat_ui::tab_title(state, side);
            dot = crate::side_chat_ui::tab_dot(state, side, kit);
        }
        if let Tab::Browser(browser) = tab {
            title = crate::browser_view::tab_title(state.browser.tab(browser));
        }
        let said = dot.as_ref().map(|(_, said)| said.clone());
        let tab_icon: &'static rune::Icon = match tab {
            Tab::Diff => &icons::DIFF,
            Tab::Files => &icons::FOLDER,
            Tab::File(path) => rune_kit::file_icon(path),
            Tab::Side(side) if crate::side_chat_ui::is_subagent_tab(state, side) => {
                &icons::SUBAGENT
            }
            Tab::Side(_) => &icons::MESSAGES_SQUARE,
            Tab::Browser(_) => &icons::GLOBE,
            Tab::PullRequest(_) => &icons::GIT_PR,
            Tab::Issue(_) => &icons::CIRCLE_DOT,
            Tab::Linked => &icons::LINK,
            Tab::Terminal => &icons::TERMINAL_SQUARE,
            Tab::Subagents => &icons::SUBAGENT,
        };
        let favicon = match tab {
            Tab::Browser(browser) => state.browser_favicon_el(browser),
            _ => None,
        };
        let tab_favicon_missing = favicon.is_none();
        let (hover_id, left_id) = (id.clone(), id.clone());
        strip = strip.child(
            row()
                .key(format!("right-tab-{id}"))
                .role("tab")
                .label(match said {
                    Some(said) => format!("{title}, {said}"),
                    None => title.clone(),
                })
                .help(match tab {
                    Tab::File(path) => path.clone(),
                    _ => title.clone(),
                })
                .checked(active)
                .focusable(true)
                .h(tap(24.0))
                .max_w(144.0)
                .shrink()
                .min_w(96.0)
                .pl(6.0)
                .pr(8.0)
                .gap(2.0)
                .center_y()
                .radius(kit.radius.md)
                .fill(if active {
                    kit.c.layer_02
                } else if selected_ids.contains(&id) {
                    kit.c.layer_02.alpha(0.8)
                } else {
                    Color::TRANSPARENT
                })
                .border(
                    if selected_ids.contains(&id) { 1.0 } else { 0.0 },
                    kit.c.text_accent.alpha(0.6),
                )
                .hover(kit.c.layer_02.alpha(0.6))
                .on_hover(move |state: &mut AppState| {
                    state.files.hover = Some(hover_id.clone());
                })
                // Not the whole bar's: its empty parts move the window.
                .on_hover_change(move |state: &mut AppState, inside: bool, _tx: &mut Tx| {
                    if !inside && state.files.hover.as_ref() == Some(&left_id) {
                        state.files.hover = None;
                    }
                })
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    if tx.mods().shift {
                        state.toggle_tab_selected(index);
                        return;
                    }
                    state.files.selected.clear();
                    state.files.active = index;
                    state.files.add_menu = false;
                    state.save_side_tabs();
                })
                .on_secondary_press(move |state: &mut AppState, press, tx: &mut Tx| {
                    state.tab_menu(index, press, tx)
                })
                // Drag a tab sideways to move it; T3's tabs reorder by drag.
                .on_mouse_drag(
                    move |state: &mut AppState, drag: &mut rune::Drag, _tx: &mut Tx| {
                        if drag.phase == rune::Phase::Up && !drag.cancelled() {
                            let steps = (drag.dx / TAB_STEP).round() as isize;
                            if steps != 0 {
                                state.move_tabs(index, steps);
                            }
                        }
                    },
                )
                .child(
                    el().key(format!("right-tab-close-{id}"))
                        .role("button")
                        .label(t!("Close {title}", title = title))
                        .size(16.0, 16.0)
                        .center()
                        .radius(kit.radius.sm)
                        .on_press(move |state: &mut AppState| state.close_tab(index))
                        .children(
                            favicon
                                .filter(|_| !hovered)
                                .map(|favicon| favicon.size(14.0, 14.0)),
                        )
                        .children((hovered || tab_favicon_missing).then(|| {
                            glyph(
                                if hovered { &icons::CLOSE } else { tab_icon },
                                12.0,
                                if active {
                                    kit.c.text_base
                                } else {
                                    kit.c.text_muted
                                },
                            )
                        }))
                        .children(dot.filter(|_| !hovered).map(|(dot, _)| dot)),
                )
                .children(
                    match tab {
                        Tab::File(path) => {
                            state.files.views.get(path).is_some_and(FileView::pending)
                        }
                        _ => false,
                    }
                    .then(|| el().size(6.0, 6.0).radius(3.0).fill(kit.c.text_muted)),
                )
                .children(match tab {
                    Tab::Browser(browser) if state.browser.muted.contains(browser) => {
                        let unmute = browser.clone();
                        Some(
                            el().key(format!("right-tab-unmute-{id}"))
                                .role("button")
                                .label(t!("Unmute tab"))
                                .help(t!("Unmute tab"))
                                .size(16.0, 16.0)
                                .center()
                                .radius(kit.radius.sm)
                                .hover(kit.c.hover)
                                .on_press(move |state: &mut AppState| {
                                    state.toggle_tab_muted(&unmute)
                                })
                                .child(glyph(&icons::VOLUME_X, 12.0, kit.c.text_muted)),
                        )
                    }
                    _ => None,
                })
                .child(
                    text(title)
                        .font(kit.ty.small)
                        .color(if active {
                            kit.c.text_base
                        } else {
                            kit.c.text_muted
                        })
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                ),
        );
    }
    // T3's "Scroll tabs left" / "Scroll tabs right" appear once the tabs overflow.
    let [offset, furthest, _] = state.files.strip_scroll.get();
    let overflow = furthest > 1.0 || state.files.tabs.len() * 96 > 380;
    let arrow = |key: &'static str, icon: &'static rune::Icon, label: String, by: f32| {
        el().key(key)
            .role("button")
            .label(label.clone())
            .help(label)
            .focusable(true)
            .size(20.0, 24.0)
            .center()
            .radius(kit.radius.sm)
            .hover(kit.c.hover)
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                let [offset, furthest, _] = state.files.strip_scroll.get();
                tx.scroll_to_x(
                    "right-panel-tabs",
                    (offset + by).clamp(0.0, furthest.max(0.0)),
                );
            })
            .child(glyph(icon, 14.0, kit.c.icon_muted))
    };
    let strip = row()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .center_y()
        .children((overflow && offset > 1.0).then(|| {
            arrow(
                "right-panel-tabs-left",
                &icons::ARROW_LEFT,
                t!("Scroll tabs left"),
                -160.0,
            )
        }))
        .child(strip)
        .children(
            (overflow && (furthest - offset > 1.0 || furthest <= 1.0)).then(|| {
                arrow(
                    "right-panel-tabs-right",
                    &icons::ARROW_RIGHT,
                    t!("Scroll tabs right"),
                    160.0,
                )
            }),
        )
        .child(add_menu(state, kit, overlays));
    let sheet = !state.compact() && panel_is_sheet(state);
    let header = row()
        .w_full()
        .h(crate::frame::bar(44.0))
        .pl(if state.right_panel_maximized() {
            crate::frame::start_of_page(state, 8.0)
        } else {
            8.0
        })
        .pr(if sheet { 8.0 } else { crate::frame::end(8.0) })
        .gap(4.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .children(state.compact().then(|| crate::compact::back(kit)))
        .child(strip)
        .children((!state.compact()).then(|| maximize_button(state, kit)))
        .children((!state.compact()).then(|| {
            el().key("right-panel-close")
                .role("button")
                .label(t!("Close panel"))
                .help(t!("Close panel"))
                .focusable(true)
                .size(tap(28.0), tap(28.0))
                .center()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(|state: &mut AppState| state.hide_right_panel())
                .child(glyph(&icons::CLOSE, 14.0, kit.c.icon_muted))
        }));
    let body = match state.active_tab() {
        Some(Tab::Diff) => crate::diff_view::diff_panel(state, kit, overlays),
        Some(Tab::Files) => files_surface(state, kit),
        Some(Tab::File(path)) => file_surface(state, path, kit),
        Some(Tab::Side(id)) => crate::side_chat_ui::pane(state, id, kit),
        Some(Tab::Browser(id)) => crate::browser_view::surface(state, id, kit, overlays),
        Some(Tab::PullRequest(key)) => crate::pr_detail::detail_body(state, key, kit, overlays),
        Some(Tab::Issue(key)) => crate::issue_detail::detail_body(state, key, true, kit, overlays),
        Some(Tab::Linked) => linked_surface(state, kit),
        Some(Tab::Terminal) => crate::terminal_view::terminal_drawer(state, kit, true),
        Some(Tab::Subagents) => crate::relationships_ui::subagents_surface(state, kit),
        None => el(),
    };
    if state.compact() {
        return col()
            .key("right-panel")
            .w_full()
            .h_full()
            .min_h(0.0)
            .fill(kit.c.bg_base)
            .child(header.h(crate::compact::bar_height()))
            .child(col().w_full().grow(1.0).shrink().min_h(0.0).child(body));
    }
    let wide = state.right_panel_maximized();
    let window = state.browser.window_size()[0];
    let width = state.panel_width(crate::resize::Panel::Right);
    let panel = col().key("right-panel").w(if sheet {
        width.min(window - 40.0)
    } else {
        width
    });
    // `grow` resets the flex basis too, so a panel at its width must not ask for it.
    let panel = if wide { panel.grow(1.0) } else { panel };
    let panel = panel
        .h_full()
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .fill(kit.c.bg_base)
        .border_sides([0.0, 0.0, 0.0, 1.0], kit.c.border_muted)
        .child(header)
        .child(col().w_full().grow(1.0).shrink().min_h(0.0).child(body))
        .children((!wide).then(|| crate::resize::handle(crate::resize::Panel::Right, kit)));
    if sheet {
        // Under the window's own buttons and the chat's bar.
        panel.pin(None, Some(crate::frame::below(0.0)), Some(0.0), Some(0.0))
    } else {
        panel
    }
}

/// T3 shows the panel as a sheet over the chat below 980 px (`RightPanelSheet`).
pub(crate) fn panel_is_sheet(state: &AppState) -> bool {
    let window = state.browser.window_size()[0];
    window > 0.0 && window < 980.0 && !state.right_panel_maximized()
}

/// T3's `RightPanelMaximizeControl`.
fn maximize_button(state: &AppState, kit: &Kit) -> El {
    let maximized = state.right_panel_maximized();
    let label = if maximized {
        t!("Restore panel size")
    } else {
        t!("Maximize panel")
    };
    let help = match state.shortcut_label("rightPanel.toggleMaximized") {
        Some(shortcut) if maximized => t!("Restore panel size ({shortcut})", shortcut = shortcut),
        Some(shortcut) => t!("Maximize panel ({shortcut})", shortcut = shortcut),
        None => label.clone(),
    };
    el().key("right-panel-maximize")
        .role("button")
        .label(label)
        .help(help)
        .checked(maximized)
        .focusable(true)
        .size(tap(28.0), tap(28.0))
        .center()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press(|state: &mut AppState| state.toggle_right_panel_maximized())
        .child(glyph(
            if maximized {
                &icons::MINIMIZE
            } else {
                &icons::MAXIMIZE
            },
            14.0,
            kit.c.icon_muted,
        ))
}

/// T3's "Browser" entry: a click opens the default profile, and with more than one profile
/// (Incognito counts) a list of them opens beside it.
fn browser_item(state: &AppState, has_thread: bool) -> MenuItem {
    let item = MenuItem::new(t!("Browser"))
        .key("add-surface-browser")
        .icon(&icons::GLOBE)
        .shortcut("B")
        .disabled(!has_thread)
        .on_select_tx(|state: &mut AppState, tx: &mut Tx| {
            state.files.add_menu = false;
            state.open_browser_tab(None, tx);
        });
    let profiles = state.browser_profiles();
    if profiles.len() < 2 {
        return item;
    }
    let entries = profiles
        .into_iter()
        .map(|profile| {
            let id = profile.id.clone();
            MenuEntry::item(
                MenuItem::new(profile.name)
                    .key(format!("add-surface-browser-{}", profile.id))
                    .on_select_tx(move |state: &mut AppState, tx: &mut Tx| {
                        state.files.add_menu = false;
                        state.files.add_menu_profiles = false;
                        state.open_browser_tab_in(None, Some(&id), tx);
                    }),
            )
        })
        .collect();
    item.submenu(entries, state.files.add_menu_profiles)
        .on_submenu(|state: &mut AppState, open| state.files.add_menu_profiles = open)
}

/// T3's "Add panel surface" menu, with Ochre's surfaces.
fn add_menu(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let has_thread = state.thread.is_some();
    let thread = state.thread.as_ref().map(|t| &t.summary.thread);
    let (has_pr, has_linked) = thread.map_or((false, false), |t| {
        (
            !t.pull_requests.is_empty(),
            !t.pull_requests.is_empty() || !t.issues.is_empty(),
        )
    });
    // T3 says why a surface is unavailable in the row, in place of what it does.
    let hint = |available: bool, reason: String, plain: Option<String>| {
        if available { plain } else { Some(reason) }
    };
    let with = |item: MenuItem, text: Option<String>| match text {
        Some(text) => item.description(text),
        None => item,
    };
    let in_git = state.git.status.as_ref().is_some_and(|s| s.is_repo);
    Menu::new("right-panel-add")
        .label(t!("Add panel surface"))
        .trigger(
            el().key("right-panel-add-trigger")
                .role("button")
                .label(t!("Add panel surface"))
                .help(t!("Add panel surface"))
                .focusable(true)
                .size(tap(24.0), tap(24.0))
                .center()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(|state: &mut AppState| state.files.add_menu = !state.files.add_menu)
                .child(glyph(&icons::PLUS, 14.0, kit.c.icon_muted)),
        )
        .open(state.files.add_menu)
        .on_close(|state: &mut AppState| state.files.add_menu = false)
        .item(with(
            browser_item(state, has_thread),
            hint(has_thread, t!("Available when a project is open."), None),
        ))
        .item(with(
            MenuItem::new(t!("Terminal"))
                .key("add-surface-terminal")
                .icon(&icons::TERMINAL_SQUARE)
                .shortcut("T")
                .disabled(!has_thread)
                .on_select_tx(|state: &mut AppState, tx: &mut Tx| {
                    state.files.add_menu = false;
                    state.open_terminal_tab(tx);
                }),
            hint(has_thread, t!("Available when a project is open."), None),
        ))
        .item(
            MenuItem::new(t!("Files"))
                .key("add-surface-files")
                .icon(&icons::FOLDER)
                .shortcut("F")
                .on_select(|state: &mut AppState| state.open_files_tab()),
        )
        .item(with(
            MenuItem::new(t!("Diff"))
                .key("add-surface-diff")
                .icon(&icons::DIFF)
                .shortcut("D")
                .disabled(!has_thread)
                .on_select_tx(|state: &mut AppState, tx: &mut Tx| {
                    if state.diff_panel.is_none() {
                        state.open_diff(None, None, tx);
                    } else {
                        state.show_tab(Tab::Diff);
                    }
                }),
            hint(
                has_thread && in_git,
                t!("Available for Git repositories."),
                None,
            ),
        ))
        .item(with(
            MenuItem::new(t!("Pull request"))
                .key("add-surface-pull-request")
                .icon(&icons::GIT_PR)
                .shortcut("P")
                .disabled(!has_pr)
                .on_select(|state: &mut AppState| {
                    state.files.add_menu = false;
                    state.open_thread_pull_request();
                }),
            hint(has_pr, t!("No pull request on this branch yet."), None),
        ))
        .item(with(
            MenuItem::new(t!("Linked items"))
                .key("add-surface-linked")
                .icon(&icons::LINK)
                .shortcut("L")
                .disabled(!has_linked)
                .on_select(|state: &mut AppState| {
                    state.files.add_menu = false;
                    state.show_tab(Tab::Linked);
                }),
            hint(has_linked, t!("No linked items available."), None),
        ))
        .item(with(
            MenuItem::new(t!("Subagents"))
                .key("add-surface-subagents")
                .icon(&icons::SUBAGENT)
                .shortcut("A")
                .disabled(!state.has_subagents())
                .on_select(|state: &mut AppState| {
                    state.files.add_menu = false;
                    state.show_tab(Tab::Subagents);
                }),
            hint(
                state.has_subagents(),
                t!("No subagents in this thread yet."),
                Some(t!("Watch and open subagents running for this thread.")),
            ),
        ))
        .item(with(
            MenuItem::new(t!("Side chat"))
                .key("add-surface-side-chat")
                .icon(&icons::MESSAGES_SQUARE)
                .shortcut("S")
                .disabled(state.side_chat_reason().is_some())
                .on_select_tx(|state: &mut AppState, _tx: &mut Tx| {
                    state.files.add_menu = false;
                    state.start_side_chat(None, None);
                }),
            Some(
                state
                    .side_chat_reason()
                    .unwrap_or(crate::side_chat_ui::LAUNCHER_DESCRIPTION)
                    .text(),
            ),
        ))
        .build(kit, overlays)
}

impl AppState {
    /// T3's Terminal surface: the drawer's terminals as a tab of the panel, where the bottom
    /// drawer would be.
    pub(crate) fn open_terminal_tab(&mut self, tx: &mut Tx) {
        if self.selected.is_none() {
            return;
        }
        if self.terminal_layout().is_none_or(|l| l.count() == 0) {
            self.new_terminal(tx);
        }
        self.terminal_open = true;
        self.open_thread_terminals();
        self.show_tab(Tab::Terminal);
        self.focus_active_terminal(tx);
    }

    /// The terminals sit in the panel's Terminal tab, not the bottom drawer.
    pub(crate) fn terminal_docked(&self) -> bool {
        self.files.tabs.contains(&Tab::Terminal)
    }

    /// T3's "Pull request" surface: the thread's newest linked pull request as a tab.
    pub(crate) fn open_thread_pull_request(&mut self) {
        let Some(thread) = &self.thread else {
            return;
        };
        let Some(link) = thread.summary.thread.pull_requests.last().cloned() else {
            return;
        };
        let project = thread.summary.thread.project_id.to_string();
        self.open_pull_request_target(&ochre_wire::pr_page::LinkTarget {
            project_id: project,
            host: link.host,
            repository: link.repository,
            number: link.number,
            reveal: None,
            tab: ochre_wire::pr_page::LinkTab::Summary,
        });
    }
}

fn subheader(kit: &Kit) -> El {
    row()
        .w_full()
        .h(40.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
}

fn action(
    key: String,
    icon: &'static rune::Icon,
    label: String,
    kit: &Kit,
    on: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    el().key(key)
        .role("button")
        .label(label.clone())
        .help(label)
        .focusable(true)
        .size(tap(28.0), tap(28.0))
        .center()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press_tx(on)
        .child(glyph(icon, 14.0, kit.c.icon_muted))
}

fn centered(message: String, kit: &Kit) -> El {
    col().w_full().grow(1.0).center().padding(20.0).child(
        text(message)
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .wrap(),
    )
}

/// T3's Files surface: refresh, "Search files", and the tree.
fn files_surface(state: &AppState, kit: &Kit) -> El {
    let header = subheader(kit)
        .px(8.0)
        .gap(4.0)
        .child(
            action(
                "files-refresh".into(),
                &icons::REFRESH,
                t!("Refresh workspace files"),
                kit,
                |state, _| state.refresh_workspace(true),
            )
            // T3's tooltip says what it does, or that it is doing it; the label names the button.
            .help(if state.files.refreshing {
                t!("Refreshing…")
            } else {
                t!("Refresh files")
            }),
        )
        .children(state.tree_has_folders().then(|| {
            let open = state.all_folders_open();
            action(
                "files-collapse-all".into(),
                if open {
                    &icons::CHEVRONS_DOWN_UP
                } else {
                    &icons::CHEVRONS_UP_DOWN
                },
                if open {
                    t!("Collapse all folders")
                } else {
                    t!("Expand all folders")
                },
                kit,
                |state, _| state.toggle_all_folders(),
            )
        }))
        .child(
            TextInput::new(&state.files.tree_query)
                .label(t!(
                    "Search {projectName} files",
                    projectName = state
                        .thread
                        .as_ref()
                        .and_then(|t| state
                            .projects
                            .iter()
                            .find(|p| p.id == t.summary.thread.project_id))
                        .map(|p| p.name.clone())
                        .unwrap_or_default()
                ))
                .placeholder(t!("Search files"))
                .plain()
                .width(None)
                .on_edit(|state: &mut AppState| &mut state.files.tree_query)
                .on_change(|state: &mut AppState, _tx: &mut Tx| state.filter_tree())
                .build(kit)
                .key("files-search")
                .grow(1.0),
        );
    col()
        .key("files-surface")
        .w_full()
        .h_full()
        .child(header)
        .child(tree_view(state, kit))
}

/// The workspace tree: opening a file opens it beside the chat.
fn tree_view(state: &AppState, kit: &Kit) -> El {
    let faint = kit.c.text_faint;
    match &state.files.tree {
        None => centered(jsx!("Loading files…"), kit),
        Some(tree) if tree.is_empty() => centered(t!("No matching files."), kit),
        Some(_) => Tree::new(
            |state: &AppState| state.files.tree.as_ref().expect("loaded tree"),
            |state: &mut AppState| state.files.tree.as_mut().expect("loaded tree"),
            |n: &FileNode<Ignored>| n.name.as_str(),
        )
        .name(t!("Files"))
        .row(move |n, r| {
            let mut item = TreeItem::file(n, r);
            if crate::broadcast::covers(&n.name) {
                item = item.label_color(Color::TRANSPARENT);
            }
            match n.data {
                Some(Ignored {
                    ignored: true,
                    folder,
                }) => {
                    let item = item.label_color(faint).icon_color(faint);
                    if folder {
                        item.icon(&icons::FOLDER)
                    } else {
                        item
                    }
                }
                _ => item,
            }
        })
        .style(crate::layout::tree_style(kit))
        .scroll_bar(true)
        .on_menu(|state: &mut AppState, id: &str, press, tx: &mut Tx| {
            state.tree_menu(id, press, tx)
        })
        .on_open(|state: &mut AppState, id: &str, _tx: &mut Tx| state.open_tree_file(id))
        // One click opens a file, as in T3; the arrow keys only move through the list.
        .on_select(|state: &mut AppState, id: &str, tx: &mut Tx| {
            if tx.input_time().is_none() || state.files.tree_key != tx.input_time() {
                state.open_tree_file(id);
            }
        })
        .build(state, kit)
        .on_key_preview(|state: &mut AppState, _, tx: &mut Tx| {
            state.files.tree_key = tx.input_time();
            false
        })
        .grow(1.0)
        .min_h(0.0),
    }
}

/// T3's file preview: the path, the view toggles, then the file.
fn file_surface(state: &AppState, path: &str, kit: &Kit) -> El {
    let Some(view) = state.files.views.get(path) else {
        return el();
    };
    let outside = is_host_path(path);
    let project = state
        .thread
        .as_ref()
        .and_then(|t| {
            state
                .projects
                .iter()
                .find(|p| p.id == t.summary.thread.project_id)
        })
        .map(|p| p.name.clone())
        .unwrap_or_default();
    let mut crumbs = row()
        .key("file-breadcrumbs")
        .role("navigation")
        .label(t!("File path"))
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .center_y();
    let parts: Vec<&str> = std::iter::once(if outside { "" } else { project.as_str() })
        .chain(path.split('/'))
        .filter(|p| !p.is_empty())
        .collect();
    for (i, part) in parts.iter().enumerate() {
        let last = i + 1 == parts.len();
        // The folder this crumb stands for: the project root, or the path down to it.
        let folder = if outside {
            let up = parts.len() - 1 - i;
            path.rsplitn(up + 1, '/').last().unwrap_or(path).to_owned()
        } else if i == 0 {
            String::new()
        } else {
            path.split('/').take(i).collect::<Vec<_>>().join("/")
        };
        let label = text((*part).to_owned())
            .font(kit.ty.small)
            .color(if last {
                kit.c.text_base
            } else {
                kit.c.text_muted
            })
            .truncate()
            .shrink()
            .min_w(0.0);
        crumbs = crumbs.child(if last {
            label
        } else {
            let target = folder.clone();
            label
                .key(format!("file-crumb-{i}"))
                .role("link")
                .help(if folder.is_empty() {
                    project.clone()
                } else {
                    folder.clone()
                })
                .cursor(rune::Cursor::Pointer)
                .on_press(move |state: &mut AppState| {
                    if !is_host_path(&target) {
                        state.reveal_folder(&target);
                    } else if target.contains('/') {
                        state.open_file(&target, None);
                    }
                })
        });
        if !last && outside {
            crumbs = crumbs.child(glyph(&icons::CHEVRON_RIGHT, 14.0, kit.c.text_faint));
        } else if !last {
            // T3's chevron between crumbs lists what is in the folder before it.
            let (root, project_name, anchor) =
                (folder.clone(), project.clone(), format!("crumb-menu-{i}"));
            let browse = t!("Browse {folder}", folder = (*part).to_owned());
            crumbs = crumbs.child(
                el().key(anchor.clone())
                    .role("button")
                    .label(browse.clone())
                    .help(browse)
                    .focusable(true)
                    .size(16.0, 20.0)
                    .center()
                    .radius(kit.radius.sm)
                    .hover(kit.c.hover)
                    .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                        state.folder_menu(
                            root.clone(),
                            root.clone(),
                            project_name.clone(),
                            anchor.clone(),
                            tx,
                        )
                    })
                    .child(glyph(&icons::CHEVRON_RIGHT, 14.0, kit.c.text_faint)),
            );
        }
    }
    let mut header = subheader(kit).child(crumbs);
    if let Some(root) = state.workspace_root() {
        header = header.child(crate::open_in::file_picker(state, kit, root.join(path)));
    }
    let markdown = is_markdown(path);
    let mermaid = is_mermaid(path);
    if let FileLoad::Text(file) = &view.load {
        let p = path.to_owned();
        if mermaid {
            let p = p.clone();
            header = header.child(action(
                "file-rendered".into(),
                if view.rendered {
                    &icons::CODE
                } else {
                    &icons::EYE
                },
                if view.rendered {
                    t!("Show Mermaid source")
                } else {
                    t!("Show rendered diagram")
                },
                kit,
                move |state, _| {
                    if let Some(v) = state.files.views.get_mut(&p) {
                        v.rendered = !v.rendered;
                    }
                },
            ));
        }
        if table_separator(path).is_some() {
            let p = p.clone();
            header = header.child(action(
                "file-rendered".into(),
                if view.rendered {
                    &icons::CODE
                } else {
                    &icons::TABLE
                },
                if view.rendered {
                    t!("Show source")
                } else {
                    t!("Show table")
                },
                kit,
                move |state, _| {
                    if let Some(v) = state.files.views.get_mut(&p) {
                        v.rendered = !v.rendered;
                    }
                },
            ));
        }
        if markdown {
            let p = p.clone();
            header = header.child(action(
                "file-rendered".into(),
                if view.rendered {
                    &icons::CODE
                } else {
                    &icons::EYE
                },
                if view.rendered {
                    t!("Show markdown source")
                } else {
                    t!("Show rendered markdown")
                },
                kit,
                move |state, _| {
                    if let Some(v) = state.files.views.get_mut(&p) {
                        v.rendered = !v.rendered;
                    }
                },
            ));
        }
        let wrap_path = p.clone();
        header = header.child(action(
            "file-wrap".into(),
            &icons::TEXT_WRAP,
            if view.wrap {
                t!("Disable word wrap")
            } else {
                t!("Enable word wrap")
            },
            kit,
            move |state, _| {
                if let Some(v) = state.files.views.get_mut(&wrap_path) {
                    v.wrap = !v.wrap;
                }
            },
        ));
        // What the editor holds now, else the file as read.
        let contents = view
            .editor
            .as_ref()
            .map_or_else(|| file.contents.clone(), |_| view.plain.clone());
        let copied = state.files.copied.as_deref() == Some(path);
        header = header.children((!outside).then(|| {
            action(
                "file-explorer-toggle".into(),
                &icons::FOLDER_TREE,
                if state.files.explorer {
                    t!("Hide file explorer")
                } else {
                    t!("Show file explorer")
                },
                kit,
                |state, _| {
                    state.files.explorer = !state.files.explorer;
                    if state.files.explorer && state.files.tree.is_none() {
                        state.load_tree();
                    }
                },
            )
        }));
        header = header.child(action(
            "file-copy".into(),
            if copied { &icons::CHECK } else { &icons::COPY },
            if copied {
                t!("Copied")
            } else {
                t!("Copy contents")
            },
            kit,
            move |state, tx| {
                tx.copy(contents.clone());
                state.files.copied = Some(p.clone());
            },
        ));
    }
    if matches!(
        view.load,
        FileLoad::Text(_) | FileLoad::Image(_) | FileLoad::Player(_)
    ) {
        let save_path = path.to_owned();
        header = header.child(action(
            "file-save".into(),
            &icons::DOWNLOAD,
            t!("Save file"),
            kit,
            move |state, tx| state.download_file(&save_path, tx),
        ));
    }
    // What the person typed, saved or not.
    let shown = |file: &ReadFile| match &view.editor {
        Some(_) => view.plain.clone(),
        None => file.contents.clone(),
    };
    let body = match &view.load {
        FileLoad::Loading => centered(t!("Loading file"), kit),
        FileLoad::Failed(error) => centered(error.clone(), kit),
        FileLoad::Player(media) => col()
            .key("file-player")
            .w_full()
            .grow(1.0)
            .padding(16.0)
            .center()
            .child(crate::chat_media::player(state, media, kit)),
        FileLoad::Folder(entries) => host_folder(path, entries, kit),
        FileLoad::Image(full) => {
            let pixels = state.thumb(full.clone(), 2000);
            col()
                .key("file-image")
                .w_full()
                .grow(1.0)
                .padding(16.0)
                .center()
                .child(el().w_full().h_full().pixels_fit(&pixels, SurfaceFit::Fit))
        }
        FileLoad::Text(file) if view.rendered && table_separator(path).is_some() => {
            table_view(&shown(file), table_separator(path).unwrap_or(','), kit)
        }
        FileLoad::Text(file) if mermaid && view.rendered => col()
            .key("file-mermaid")
            .w_full()
            .grow(1.0)
            .shrink()
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(
                col().w_full().padding(16.0).child(
                    crate::md::with_diagrams(
                        Markdown::new(format!("```mermaid\n{}\n```", shown(file).trim_end())),
                        state,
                        "file",
                        kit,
                    )
                    .selectable(true)
                    .build(kit),
                ),
            ),
        FileLoad::Text(file) if markdown && view.rendered => col()
            .key("file-markdown")
            .w_full()
            .grow(1.0)
            .shrink()
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(
                col().w_full().padding(16.0).child(
                    crate::md::with_diagrams(
                        Markdown::new(
                            crate::md::prepare(&shown(file), state.settings.appearance.render_math)
                                .text
                                .as_ref(),
                        ),
                        state,
                        "file",
                        kit,
                    )
                    .highlights(crate::broadcast::marks(
                        &crate::md::prepare(&shown(file), state.settings.appearance.render_math)
                            .text,
                        Vec::new(),
                    ))
                    .selectable(true)
                    .wrap_anywhere(true)
                    .build(kit),
                ),
            ),
        FileLoad::Text(_) if view.editor.is_some() => editor(state, path, view, kit),
        FileLoad::Text(file) => source(file.clone(), path, view, kit),
    };
    let notice = match &view.load {
        FileLoad::Text(file) if file.truncated => Some(
            text(t!(
                "Preview limited to the first 1 MB of a {byte_length} byte file.",
                byte_length = file.byte_length
            ))
            .key("file-truncated")
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .w_full()
            .px(12.0)
            .py(6.0)
            .fill(kit.c.layer_01)
            .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted),
        ),
        _ => state
            .file_draft(path)
            .filter(|draft| draft.changed_on_disk)
            .map(|draft| crate::file_drafts::changed_notice(draft, kit)),
    };
    let content = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .children(notice)
        .child(body);
    // T3's explorer pane: 256 px to the right of the file.
    let main = row()
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(content)
        // A compact window's tree is the Files tab, a step back.
        .children(
            (state.files.explorer && !outside && !state.compact()).then(|| {
                col()
                    .key("file-explorer")
                    .w(state.panel_width(crate::resize::Panel::Explorer))
                    .h_full()
                    .shrink()
                    .border_sides([0.0, 0.0, 0.0, 1.0], kit.c.border_muted)
                    .child(tree_view(state, kit))
                    .child(crate::resize::handle(crate::resize::Panel::Explorer, kit))
            }),
        );
    col()
        .key(format!("file-surface-{path}"))
        .w_full()
        .h_full()
        .child(header)
        .child(main)
}

/// What is in a folder outside the workspace: folders first, each opening in a tab.
fn host_folder(path: &str, entries: &[ochre_wire::Entry], kit: &Kit) -> El {
    if entries.is_empty() {
        return centered(t!("This folder is empty."), kit);
    }
    let mut sorted: Vec<(bool, &str)> = entries
        .iter()
        .map(|e| (e.kind == EntryKind::Directory, e.path.as_str()))
        .collect();
    sorted.sort_by_key(|(folder, name)| (!folder, name.to_lowercase()));
    col()
        .key("host-folder")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .padding(8.0)
        .scroll(ScrollSpec::default())
        .children(sorted.into_iter().map(|(folder, name)| {
            let target = format!("{}/{name}", path.trim_end_matches('/'));
            row()
                .key(format!("host-entry-{name}"))
                .role("button")
                .label(name.to_owned())
                .focusable(true)
                .w_full()
                .h(tap(28.0))
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| state.open_file(&target, None))
                .child(if folder {
                    glyph(&icons::FOLDER, 14.0, kit.c.icon_muted)
                } else {
                    glyph(&icons::FILE_TEXT, 14.0, kit.c.icon_muted)
                })
                .child(
                    text(name.to_owned())
                        .font(kit.ty.ui)
                        .color(kit.c.text_base)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
        }))
}

/// A line's number: pressing it opens a comment on the line (Shift stretches the open one),
/// as T3's line selection does; lines a draft covers are marked.
fn line_number(state: &AppState, path: &str, n: usize, current: bool, kit: &Kit) -> El {
    let marked =
        crate::file_comments::marked_lines(state, path).is_some_and(|(a, b)| (a..=b).contains(&n));
    let (p, drag_path) = (path.to_owned(), path.to_owned());
    let line_h = kit.ty.mono.line_px();
    if is_host_path(path) {
        // Comments go to the agent with paths of its workspace.
        return row()
            .key(format!("line-number-{n}"))
            .pr(12.0)
            .pl(4.0)
            .justify_end()
            .child(text(n.to_string()).font(kit.ty.mono).color(if current {
                kit.c.text_base
            } else {
                kit.c.text_faint
            }));
    }
    row()
        .key(format!("line-number-{n}"))
        .role("button")
        .label(t!("Comment on line {n}", n = n))
        .pr(12.0)
        .pl(4.0)
        .justify_end()
        .cursor(rune::Cursor::Pointer)
        .fill(if marked {
            kit.c.text_accent.alpha(0.18)
        } else {
            Color::TRANSPARENT
        })
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| state.begin_file_comment(&p, n, tx))
        .on_drag(
            move |state: &mut AppState, drag: &mut rune::Drag, tx: &mut Tx| {
                state.line_drag(&drag_path, n, drag, line_h, tx)
            },
        )
        .child(
            text(n.to_string())
                .font(kit.ty.mono)
                .color(if current || marked {
                    kit.c.text_base
                } else {
                    kit.c.text_faint
                }),
        )
}

/// The editable file: numbered lines beside a monospace field, highlighted as it is typed.
fn editor(state: &AppState, path: &str, view: &FileView, kit: &Kit) -> El {
    let Some(edit) = &view.editor else {
        return el();
    };
    col()
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .children(
            state
                .file_draft(path)
                .and_then(|d| d.error.clone())
                .map(|e| {
                    text(t!("Couldn't save: {e}", e = e))
                        .key("file-save-error")
                        .font(kit.ty.small)
                        .color(kit.c.danger.fg)
                        .w_full()
                        .px(12.0)
                        .py(6.0)
                }),
        )
        .child(crate::file_comments::editor_view(
            state,
            path,
            view,
            edit,
            kit,
            |n, current| line_number(state, path, n, current, kit),
        ))
}

/// The file's lines with numbers and highlighting, windowed so a long file stays cheap.
fn source(file: Rc<ReadFile>, path: &str, view: &FileView, kit: &Kit) -> El {
    let lines: Rc<Vec<(usize, usize)>> = Rc::new({
        let mut at = 0;
        let text = file.contents.as_str();
        let mut out: Vec<(usize, usize)> = text
            .split_inclusive('\n')
            .map(|line| {
                let start = at;
                at += line.len();
                (start, start + line.trim_end_matches(['\n', '\r']).len())
            })
            .collect();
        if out.is_empty() {
            out.push((0, 0));
        }
        out
    });
    let highlights: Rc<[rune_kit::syntax::Highlight]> =
        rune_kit::syntax::highlight(language(path), &file.contents);
    let theme = rune_kit::syntax::SyntaxTheme::from_kit(kit);
    let digits = lines.len().to_string().len().max(3) as f32;
    let (number_w, wrap, reveal) = (digits * 8.0 + 16.0, view.wrap, view.reveal);
    let (text_base, mark) = (kit.c.text_base, kit.c.warning.fg.alpha(0.12));
    let mono = kit.ty.mono;
    let key_path = path.to_owned();
    let (number_path, number_kit) = (path.to_owned(), kit.clone());
    let rows = col()
        .key("file-lines")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            lines.len(),
            mono.line_px(),
            move |_: &AppState, i| format!("{key_path}:{}", i + 1).into(),
            move |state: &AppState, i| {
                let (start, end) = lines[i];
                let code = &file.contents[start..end];
                let spans: Vec<Span> = theme.spans(
                    &highlights
                        .iter()
                        .filter(|(r, _)| r.start < end && r.end > start)
                        .map(|(r, p)| (r.start.max(start) - start..r.end.min(end) - start, *p))
                        .collect::<Vec<_>>(),
                    0,
                );
                let line = text(code.to_owned())
                    .font(mono)
                    .color(text_base)
                    .spans(spans)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0);
                let row = row()
                    .w_full()
                    .fill(if reveal == Some(i + 1) {
                        mark
                    } else {
                        Color::TRANSPARENT
                    })
                    .child(row().w(number_w).justify_end().child(line_number(
                        state,
                        &number_path,
                        i + 1,
                        false,
                        &number_kit,
                    )))
                    .child(if wrap { line.wrap() } else { line.nowrap() });
                let cards =
                    crate::review_ui::file_line_cards(state, &number_path, i + 1, &number_kit);
                crate::broadcast::hide(if cards.is_empty() {
                    row
                } else {
                    col().w_full().child(row).children(cards)
                })
            },
        );
    let viewport = col()
        .key(format!("file-source-{path}"))
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .py(8.0)
        .scroll(ScrollSpec::default());
    // Long lines scroll sideways when they do not wrap.
    let viewport = if view.wrap {
        viewport
    } else {
        viewport.scroll_xy()
    };
    viewport.child(rows)
}

/// T3's `pull-requests` surface: every pull request and issue linked to the open thread, each a
/// row that opens it as a tab, with the counts in a footer.
fn linked_surface(state: &AppState, kit: &Kit) -> El {
    let links: &[ochre_core::PullRequestLink] = state
        .thread
        .as_ref()
        .map_or(&[], |t| t.summary.thread.pull_requests.as_slice());
    let prs = crate::pr_watch_ui::linked_rows_in("tab-", state, kit, None);
    let issues = crate::issue_detail::linked_rows_in("tab-", true, state, kit);
    if prs.is_none() && issues.is_none() {
        return col()
            .key("linked-items")
            .w_full()
            .grow(1.0)
            .center()
            .gap(8.0)
            .padding(24.0)
            .child(glyph(&icons::LINK, 24.0, kit.c.icon_faint))
            .child(
                text(jsx!("No linked pull requests"))
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base),
            )
            .child(
                text(jsx!(
                    "Pull requests the agent opens from this thread land here. Link one yourself from a URL or a number."
                ))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap()
                .max_w(240.0),
            );
    }
    let heading = |label: String| {
        text(label)
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .px(8.0)
            .py(4.0)
    };
    let open = links
        .iter()
        .filter(|l| l.state.as_deref().is_none_or(|s| s == "open"))
        .count();
    let mut body = col().w_full().px(6.0).py(6.0).gap(4.0);
    let sort = crate::pr_watch_ui::linked_sort_menu(state, kit);
    if let Some(issues) = issues {
        body = body.child(heading(jsx!("Issues"))).child(issues);
        if prs.is_some() {
            body = body.child(
                row()
                    .w_full()
                    .center_y()
                    .child(heading(jsx!("Pull requests")))
                    .child(rune::el().grow(1.0))
                    .children(sort),
            );
        }
    } else if let Some(sort) = sort {
        body = body.child(row().w_full().justify_end().child(sort));
    }
    body = body.children(prs);
    col()
        .key("linked-items")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .scroll(rune::ScrollSpec::default())
                .child(body),
        )
        .children((!links.is_empty()).then(|| {
            row()
                .w_full()
                .px(8.0)
                .py(6.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
                .child(
                    text(t!(
                        "{openCount, plural, one {{openCount} open} other {{openCount} open}} · {linkCount, plural, one {{linkCount} linked} other {{linkCount} linked}}",
                        openCount = open as u64,
                        linkCount = links.len() as u64
                    ))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
                )
        }))
}

/// The files and folders a workspace search finds; none when the search fails.
pub(crate) async fn search_entries(
    client: &ochre_client::Client,
    root: ochre_wire::workspace::Root,
    query: &str,
    kind: Option<EntryKind>,
    limit: usize,
) -> Vec<ochre_wire::Entry> {
    client
        .call::<ochre_wire::method::WorkspaceSearch>(ochre_wire::workspace::SearchParams {
            root,
            query: query.to_owned(),
            kind,
            limit,
        })
        .await
        .map(|found| found.entries)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::parse_table;

    #[test]
    fn tables_parse_quotes_and_line_ends() {
        let rows = parse_table("name,note\r\nAda,\"says \"\"hi\"\", ok\"\nBob,\n", ',');
        assert_eq!(
            rows,
            vec![
                vec!["name".to_owned(), "note".to_owned()],
                vec!["Ada".to_owned(), "says \"hi\", ok".to_owned()],
                vec!["Bob".to_owned(), String::new()],
            ]
        );
        assert_eq!(
            parse_table("a\tb", '\t'),
            vec![vec!["a".to_owned(), "b".to_owned()]]
        );
    }
}
