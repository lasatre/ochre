//! Which layout the window has room for, and the stack of screens a narrow one shows one at a
//! time (T3's `lib/layout.ts` and its mobile router). The stack is read off what is open, so
//! every way into a thread, panel or page works narrow without knowing about it; Back closes the
//! top of it, and a page writes it to the browser's history.

use std::cell::Cell;

use ochre_core::ThreadId;
use rune::{Cx, Key, KeyEvent, Tx};

use crate::app::AppState;
use crate::files::Tab;

/// Below this the window shows one screen at a time: T3's `EXPANDED_LAYOUT_MIN_WIDTH`, the least
/// that holds the sidebar beside a chat.
const EXPANDED_MIN_WIDTH: f32 = 720.0;
/// Under this on either side a touch screen is a phone, also on its side (T3's compact class).
const PHONE_SIDE: f32 = 600.0;
/// The least a finger hits reliably.
const TOUCH_TARGET: f32 = 44.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Layout {
    /// One screen at a time.
    pub(crate) compact: bool,
    /// Fingers: bigger targets and text. Only a compact window changes for them.
    pub(crate) touch: bool,
    pub(crate) width: f32,
    pub(crate) height: f32,
    /// What the notch, the home bar and the soft keyboard cover: top, right, bottom, left.
    pub(crate) insets: [f32; 4],
    pub(crate) keyboard: bool,
}

impl Layout {
    const WIDE: Self = Self {
        compact: false,
        touch: false,
        width: 0.0,
        height: 0.0,
        insets: [0.0; 4],
        keyboard: false,
    };

    pub(crate) fn of(size: [f32; 2], touch: bool, safe: [f32; 4], keyboard: f32) -> Self {
        let [width, height] = size;
        // Unmeasured: the first frame of a window.
        let known = width > 0.0;
        let compact =
            known && (width < EXPANDED_MIN_WIDTH || (touch && width.min(height) < PHONE_SIDE));
        let mut insets = safe;
        insets[2] = insets[2].max(keyboard);
        Self {
            compact,
            touch: touch && compact,
            width,
            height,
            insets,
            keyboard: keyboard > 0.0,
        }
    }
}

thread_local! {
    /// The window's layout, for the helpers that get no state.
    static LAYOUT: Cell<Layout> = const { Cell::new(Layout::WIDE) };
}

/// [`AppState::compact`] without the state.
pub(crate) fn narrow() -> bool {
    LAYOUT.get().compact
}

/// A popup's width: `points`, or what a compact window has.
pub(crate) fn fit(points: f32) -> f32 {
    let layout = LAYOUT.get();
    if layout.compact {
        let [_, right, _, left] = layout.insets;
        points.min(layout.width - left - right - 16.0)
    } else {
        points
    }
}

/// How far from the top a panel hangs (the command palette and its like).
pub(crate) fn hang(points: f32) -> f32 {
    let layout = LAYOUT.get();
    if layout.compact {
        crate::frame::below(layout.insets[0] + 8.0)
    } else {
        points
    }
}

/// The most a hanging panel's list may take: a compact window ends at the keyboard.
pub(crate) fn hang_height(points: f32) -> f32 {
    let layout = LAYOUT.get();
    if layout.compact {
        // The panel's own field, borders and margins take the rest.
        let room = layout.height - crate::frame::below(layout.insets[0]) - layout.insets[2] - 84.0;
        room.max(120.0)
    } else {
        points
    }
}

/// How visible the controls are that a mouse reveals by hovering: a finger cannot.
pub(crate) fn at_rest() -> f32 {
    if LAYOUT.get().touch { 1.0 } else { 0.0 }
}

/// A drag for a mouse only: under a finger the element would swallow the pan that scrolls its list.
pub(crate) trait MouseDrag {
    fn on_mouse_drag(self, f: impl Fn(&mut AppState, &mut rune::Drag, &mut Tx) + 'static) -> Self;
}

impl MouseDrag for rune::El {
    fn on_mouse_drag(self, f: impl Fn(&mut AppState, &mut rune::Drag, &mut Tx) + 'static) -> Self {
        if LAYOUT.get().touch {
            self
        } else {
            self.on_drag(f)
        }
    }
}

/// A row that breaks onto more lines in a compact window.
pub(crate) fn flow(row: rune::El) -> rune::El {
    if narrow() { row.flex_wrap() } else { row }
}

/// The size of a control drawn `points` big: at least a finger's on a compact touch screen.
pub(crate) fn tap(points: f32) -> f32 {
    if LAYOUT.get().touch {
        points.max(TOUCH_TARGET)
    } else {
        points
    }
}

/// A file tree's rows, tall enough for a finger where one is used.
pub(crate) fn tree_style(kit: &rune_kit::Kit) -> rune_kit::TreeStyle {
    let mut style = rune_kit::TreeStyle::from_kit(kit);
    style.row_height = touch_or(style.row_height, 40.0);
    style
}

/// `points`, or `touch` on a compact touch screen, where a full target has no room.
pub(crate) fn touch_or(points: f32, touch: f32) -> f32 {
    if LAYOUT.get().touch { touch } else { points }
}

/// The pages that stand in for the chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    Usage,
    PullRequests,
    Issues,
    Workflows,
    Settings,
}

impl Page {
    const ALL: [(Self, &'static str); 5] = [
        (Self::Usage, "usage"),
        (Self::PullRequests, "pulls"),
        (Self::Issues, "issues"),
        (Self::Workflows, "workflows"),
        (Self::Settings, "settings"),
    ];

    fn name(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(page, _)| *page == self)
            .map_or("", |(_, name)| name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Screen {
    /// The threads: a phone's home.
    List,
    /// The open thread or draft. A wide window's base.
    Chat,
    /// The right panel, or its launcher.
    Panel,
    /// A file opened from the panel's Files tab.
    PanelFile,
    Terminal,
    Details,
    Page(Page),
    /// What was opened in a page: a settings section, a pull request, an issue, a run.
    Detail(Page),
    /// A page of a settings section's own.
    Sub,
    /// A dialog, menu or picker.
    Overlay,
}

/// Where a link into the page leads.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code, reason = "pages only"))]
pub(crate) enum Link {
    Thread(ThreadId),
    Page(Page),
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code, reason = "pages only"))]
impl Link {
    /// `#/thread/<id>`, `#/settings`; `None` for anything else.
    pub(crate) fn parse(hash: &str) -> Option<Self> {
        let path = hash.trim_start_matches('#').trim_matches('/');
        if let Some(id) = path.strip_prefix("thread/") {
            let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
            return (!id.is_empty() && id.bytes().all(plain)).then(|| Self::Thread(id.into()));
        }
        Page::ALL
            .iter()
            .find(|(_, name)| *name == path)
            .map(|(page, _)| Self::Page(*page))
    }
}

/// What to do to the browser's history. The number is the entry's place in the stack.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code, reason = "pages only"))]
pub(crate) enum Step {
    Push(usize, String),
    Replace(usize, String),
    Go(i32),
}

/// The part of the browser's history this page wrote: one entry per screen of the stack.
#[derive(Debug, Default)]
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code, reason = "pages only"))]
pub(crate) struct History {
    /// The entry the browser stands on, and each entry's link up to it.
    at: usize,
    links: Vec<String>,
    /// A `Go` the browser has not answered: it answers later, and until then its entries are
    /// not where `at` says.
    going: bool,
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code, reason = "pages only"))]
impl History {
    /// A reloaded page stands where it stood.
    pub(crate) fn start(at: usize) -> Self {
        Self {
            at,
            ..Self::default()
        }
    }

    /// The steps that make the browser's entries those of `links`, bottom first.
    pub(crate) fn sync(&mut self, links: Vec<String>) -> Vec<Step> {
        if self.going || links.is_empty() || links == self.links {
            return Vec::new();
        }
        let depth = links.len() - 1;
        if depth < self.at {
            let steps = vec![Step::Go(depth as i32 - self.at as i32)];
            self.going = true;
            self.at = depth;
            self.links.truncate(depth + 1);
            return steps;
        }
        let mut steps = Vec::new();
        if self.links.get(self.at) != Some(&links[self.at]) {
            steps.push(Step::Replace(self.at, links[self.at].clone()));
        }
        for (place, link) in links.iter().enumerate().skip(self.at + 1) {
            steps.push(Step::Push(place, link.clone()));
        }
        self.at = depth;
        self.links = links;
        steps
    }

    /// The browser moved to an entry (`None`: one this page did not write, as when the address is
    /// edited). Returns the place the person went to, or `None` for the page's own `Go`.
    pub(crate) fn moved(&mut self, place: Option<usize>) -> Option<usize> {
        let place = place.unwrap_or(self.at + 1);
        self.at = place;
        self.links.truncate(place + 1);
        // Not known until the next sync: the entry may be an older visit's.
        self.links.resize(place + 1, String::new());
        (!std::mem::take(&mut self.going)).then_some(place)
    }
}

/// A finger's swipe over a thread row.
#[derive(Clone, Debug)]
pub(crate) struct Swipe {
    pub(crate) place: crate::machines::Place,
    pub(crate) thread: ThreadId,
    /// How far the row stands to the left, and stood when the finger came down.
    pub(crate) shift: f32,
    pub(crate) from: f32,
    pub(crate) held: bool,
}

/// What only a narrow window keeps.
#[derive(Default)]
pub(crate) struct Phone {
    pub(crate) layout: Cell<Layout>,
    /// The last frame drew a dialog, menu or picker.
    overlay: Cell<bool>,
    /// The window has been measured, and a narrow one has gone to its home screen.
    pub(crate) started: bool,
    /// The changed files' tree stands in for the diff until a file is picked.
    pub(crate) diff_tree: bool,
    /// The diffs were laid out for a narrow window.
    diffs_narrow: bool,
    /// The settings page: its list of sections (`true`) or one opened from it. `None`: a section
    /// something else opened, which Back leaves for where it came from.
    pub(crate) settings_list: Option<bool>,
    pub(crate) swipe: Option<Swipe>,
    /// The terminal keys row: the modifier held for the next key.
    pub(crate) held_key: Option<crate::terminal_keys::Held>,
    /// The line typed for the terminal.
    pub(crate) terminal_line: rune::TextEdit,
    /// How far a finger has scrolled the terminal since its last whole step.
    pub(crate) terminal_pan: f32,
    /// The soft keyboard's height, as the page last said.
    pub(crate) keyboard: f32,
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code, reason = "pages only"))]
    pub(crate) history: History,
    /// A link that waits for the host's lists.
    pub(crate) link: Option<Link>,
    /// `OCHRE_UI_PHONE`, for headless runs: `touch`, `insets=47,0,34,0`, `keyboard=336`.
    pub(crate) pinned: Option<(bool, [f32; 4], f32)>,
}

pub(crate) fn parse_pinned(text: &str) -> (bool, [f32; 4], f32) {
    let mut out = (false, [0.0; 4], 0.0);
    for word in text.split_whitespace() {
        match word.split_once('=') {
            None => out.0 |= word == "touch",
            Some(("insets", sides)) => {
                for (slot, side) in out.1.iter_mut().zip(sides.split(',')) {
                    *slot = side.parse().unwrap_or(0.0);
                }
            }
            Some(("keyboard", height)) => out.2 = height.parse().unwrap_or(0.0),
            Some(_) => {}
        }
    }
    out
}

impl AppState {
    /// Measures the window for this frame. Everything else asks `compact()` or `tap`.
    pub(crate) fn measure(&self, cx: &Cx<AppState>) {
        let size = cx.layout_size("app-root").unwrap_or_default();
        let (touch, safe, keyboard) =
            self.phone
                .pinned
                .unwrap_or((cx.touch_controls(), cx.safe_area(), self.phone.keyboard));
        let layout = Layout::of(size, touch, safe, keyboard);
        LAYOUT.set(layout);
        self.phone.layout.set(layout);
    }

    /// The soft keyboard came, went or changed its height. A field left behind by a keyboard the
    /// person put away is not being typed in: with the focus still there, the next touch
    /// anywhere, even a scroll, would bring the keyboard back.
    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn keyboard_moved(&mut self, height: f32, tx: &mut Tx) {
        let was = std::mem::replace(&mut self.phone.keyboard, height);
        if was > 0.0 && height == 0.0 {
            tx.blur();
        }
    }

    pub(crate) fn compact(&self) -> bool {
        self.phone.layout.get().compact
    }

    pub(crate) fn touch(&self) -> bool {
        self.phone.layout.get().touch
    }

    /// Notes whether the frame just built shows something Back should close first.
    pub(crate) fn note_overlay(&self, shown: bool) {
        self.phone.overlay.set(shown);
    }

    pub(crate) fn chat_open(&self) -> bool {
        self.selected.is_some() || self.draft_project.is_some()
    }

    /// Settings or Usage: a popup over the rest, or a page of a compact window.
    fn popup(&self) -> Option<Page> {
        if self.usage_page.open {
            Some(Page::Usage)
        } else if self.settings_open {
            Some(Page::Settings)
        } else {
            None
        }
    }

    /// A full page in the chat's place (T3's `isSidebarUtilityPage`), in the order the view
    /// picks one.
    pub(crate) fn utility_page(&self) -> Option<Page> {
        if self.pr.open {
            Some(Page::PullRequests)
        } else if self.issues.open {
            Some(Page::Issues)
        } else if self.workflows.open {
            Some(Page::Workflows)
        } else {
            None
        }
    }

    /// The page on top, whether it covers the chat or lies over it.
    pub(crate) fn page_shown(&self) -> Option<Page> {
        self.popup().or_else(|| self.utility_page())
    }

    /// Settings or Usage while it is a popup: everything behind it is drawn and inert.
    pub(crate) fn popup_shown(&self) -> Option<Page> {
        self.popup().filter(|_| !self.compact())
    }

    /// The page drawn in the chat's place.
    pub(crate) fn page_drawn(&self) -> Option<Page> {
        if self.compact() {
            self.page_shown()
        } else {
            self.utility_page()
        }
    }

    fn detail_open(&self, page: Page) -> bool {
        match page {
            Page::Usage => false,
            Page::PullRequests => self.active_pr().is_some(),
            Page::Issues => self.issues.selected.is_some(),
            Page::Workflows => self.workflow_detail_open(),
            Page::Settings => self.phone.settings_list == Some(false),
        }
    }

    /// A settings section shows a page of its own.
    fn settings_sub(&self) -> bool {
        self.diagnostics.open || self.extra.licenses.open
    }

    /// The screens from the bottom one to the one on top.
    pub(crate) fn screens(&self) -> Vec<Screen> {
        let compact = self.compact();
        let mut stack = Vec::new();
        if compact {
            stack.push(Screen::List);
            if !self.phone.started {
                return stack;
            }
        }
        if !compact || self.chat_open() {
            stack.push(Screen::Chat);
        }
        if self.page_shown().is_some() {
            for page in [self.utility_page(), self.popup()].into_iter().flatten() {
                stack.push(Screen::Page(page));
                if compact && self.detail_open(page) {
                    stack.push(Screen::Detail(page));
                }
                if page == Page::Settings && self.settings_sub() {
                    stack.push(Screen::Sub);
                }
            }
        } else if compact && self.chat_open() {
            if self.right_panel_open() || self.surfaces_open {
                stack.push(Screen::Panel);
                if matches!(self.active_tab(), Some(Tab::File(_)))
                    && self.files.tabs.contains(&Tab::Files)
                    && !self.surfaces_open
                {
                    stack.push(Screen::PanelFile);
                }
            }
            if self.terminal_open && self.selected.is_some() && !self.terminal_docked() {
                stack.push(Screen::Terminal);
            }
            if self.details_popover && self.thread.is_some() {
                stack.push(Screen::Details);
            }
        }
        if self.phone.overlay.get() {
            stack.push(Screen::Overlay);
        }
        stack
    }

    /// The screen a compact window draws: the top one that is not laid over another.
    pub(crate) fn top_screen(&self) -> Screen {
        self.screens()
            .into_iter()
            .rfind(|s| !matches!(s, Screen::Overlay | Screen::Details | Screen::Sub))
            .unwrap_or(Screen::List)
    }

    /// Closes the screen on top. False when it is the last one.
    pub(crate) fn go_up(&mut self, tx: &mut Tx) -> bool {
        let stack = self.screens();
        let Some(top) = stack.last().filter(|_| stack.len() > 1) else {
            return false;
        };
        match *top {
            Screen::List => return false,
            Screen::Overlay => {
                // Dialogs and menus close as Escape closes them.
                self.phone.overlay.set(false);
                tx.send_key(KeyEvent {
                    key: Key::Escape,
                    mods: Default::default(),
                });
            }
            Screen::Details => self.details_popover = false,
            Screen::Terminal => {
                self.terminal_open = false;
                tx.blur();
            }
            Screen::PanelFile => {
                if let Some(at) = self.files.tabs.iter().position(|t| *t == Tab::Files) {
                    self.files.active = at;
                }
            }
            Screen::Panel => self.hide_right_panel(),
            Screen::Sub => {
                self.close_diagnostics();
                self.close_licenses();
            }
            Screen::Detail(page) => match page {
                Page::Usage => {}
                Page::PullRequests => self.pr.active = None,
                Page::Issues => self.issues.selected = None,
                Page::Workflows => self.workflow_leave_detail(),
                Page::Settings => self.phone.settings_list = Some(true),
            },
            Screen::Page(page) => match page {
                Page::Usage => self.close_usage(),
                Page::PullRequests => self.close_pr_page(),
                Page::Issues => self.close_issues_page(),
                Page::Workflows => self.close_workflows(),
                Page::Settings => self.close_settings(),
            },
            Screen::Chat => self.show_list(tx),
        }
        true
    }

    /// A phone's tab bar: the page's first screen, or the threads.
    pub(crate) fn open_page(&mut self, page: Option<Page>, tx: &mut Tx) {
        if self.page_shown() == page {
            // The open tab goes back to its first screen, as a phone's does.
            if let Some(page) = page
                && self.detail_open(page)
            {
                while self.detail_open(page) && self.go_up(tx) {}
            }
            return;
        }
        self.close_popup();
        // A popup keeps the page it opens over.
        let popup = matches!(page, Some(Page::Usage | Page::Settings));
        if self.compact() || !popup {
            self.close_utility_page();
        }
        match page {
            None => {}
            Some(Page::Usage) => self.toggle_usage(),
            Some(Page::PullRequests) => {
                self.toggle_pr_page();
                self.pr.active = None;
            }
            Some(Page::Issues) => {
                self.toggle_issues_page();
                self.issues.selected = None;
            }
            Some(Page::Workflows) => self.open_workflows(),
            Some(Page::Settings) => {
                self.open_settings();
                self.phone.settings_list = Some(true);
            }
        }
    }

    /// Opens a link once the host's lists have come; one to a thread that is gone is dropped.
    fn follow_page_link(&mut self, tx: &mut Tx) -> bool {
        let Some(link) = self.phone.link.take() else {
            return false;
        };
        match link {
            Link::Page(page) => self.open_page(Some(page), tx),
            Link::Thread(id) if self.thread_exists(&id) => {
                if self.selected.as_ref() != Some(&id) {
                    self.select_thread(id, tx);
                }
            }
            // An empty list has not arrived yet, or is that of a host with nothing to open.
            Link::Thread(id) if self.threads.is_empty() && self.archived.is_empty() => {
                self.phone.link = Some(Link::Thread(id));
                return false;
            }
            Link::Thread(_) => return false,
        }
        true
    }

    pub(crate) fn phone_tick(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        let layout = self.phone.layout.get();
        if !self.phone.started && layout.width > 0.0 {
            self.phone.started = true;
            if layout.compact && self.chat_open() {
                self.show_list(tx);
            }
            changed = true;
        }
        if self.phone.started {
            changed |= self.follow_page_link(tx);
        }
        if self.phone.diffs_narrow != layout.compact {
            self.phone.diffs_narrow = layout.compact;
            self.apply_diff_layout();
            changed = true;
        }
        #[cfg(target_arch = "wasm32")]
        self.write_history();
        changed
    }

    /// Each screen's address: a thread's own, so a reload or a shared link opens it.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code, reason = "pages only"))]
    pub(crate) fn links(&self) -> Vec<String> {
        let mut link = "#/".to_owned();
        self.screens()
            .into_iter()
            .map(|screen| {
                match (screen, &self.selected) {
                    (Screen::Chat, Some(id)) => link = format!("#/thread/{id}"),
                    (Screen::Chat, None) => link = "#/".to_owned(),
                    (Screen::Page(page), _) => link = format!("#/{}", page.name()),
                    _ => {}
                }
                link.clone()
            })
            .collect()
    }

    /// The person went to an entry of the browser's history.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code, reason = "pages only"))]
    pub(crate) fn history_moved(&mut self, place: Option<usize>, hash: &str, tx: &mut Tx) {
        let Some(place) = self.phone.history.moved(place) else {
            return;
        };
        let depth = self.screens().len() - 1;
        if place > depth || !hash.is_empty() && place == depth {
            self.phone.link = Link::parse(hash);
            return;
        }
        while self.screens().len() - 1 > place && self.go_up(tx) {}
    }
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
