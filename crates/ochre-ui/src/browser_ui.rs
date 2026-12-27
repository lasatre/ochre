//! T3's Browser tab of the right panel (the `preview` surface): one web page per tab, the tabs
//! of every thread in the engine's registry (`Ochre::preview_tabs`), the web views here.
//!
//! A web view is a native child window above the rune surface, so it can only sit where the
//! tab's placeholder was laid out, and it hides whenever the panel is hidden, another tab is
//! active, or a rune overlay is open ([`airspace_visible`]).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use ochre_client::TopicWatch;
use ochre_core::ThreadId;
use ochre_i18n::t;
use ochre_webview::{Bounds, EventSink, View, ViewEvent, ViewFactory, ViewSpec};
use ochre_wire::preview::{
    Download, HistoryEntry, NavStatus, PreviewTab, TabReport, resolve_address_bar_input,
};
use rune::{TextEdit, Tx};

use crate::app::{AppState, Incoming};
use crate::files::Tab;
use crate::page_surface::Painted;

/// Web views kept alive at once; the least recently shown beyond it are closed. A closed one is
/// made again, loading its last address, when its tab is shown (back and forward history is
/// lost).
const MAX_LIVE_PAGES: usize = 6;

/// The commands whose keys a focused page hands to Ochre instead of handling itself: the
/// preview's own and the window-level ones a page would otherwise swallow.
const FORWARDED_COMMANDS: [&str; 14] = [
    "preview.zoomIn",
    "preview.zoomOut",
    "preview.resetZoom",
    "preview.find",
    "preview.toggle",
    "preview.refresh",
    "preview.focusUrl",
    "commandPalette.toggle",
    "sidebar.toggle",
    "rightPanel.toggle",
    "terminal.toggle",
    "diff.toggle",
    "chat.new",
    "filePicker.toggle",
];

thread_local! {
    static WINDOW: RefCell<Option<rune::WindowHandle>> = const { RefCell::new(None) };
}

/// Remembers the app window so web views can be made inside it later (UI thread only).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn register_window(window: &rune::WindowHandle) {
    WINDOW.with(|slot| *slot.borrow_mut() = Some(window.clone()));
}

/// The app window, for the taskbar badge and bringing it forward (UI thread only).
pub(crate) fn main_window() -> Option<rune::WindowHandle> {
    WINDOW.with(|w| w.borrow().clone())
}

/// The main window's native handle, for moving a page back into it.
pub(crate) fn main_parent() -> Option<ochre_webview::ParentWindow> {
    let window = WINDOW.with(|w| w.borrow().clone())?;
    let parent: ochre_webview::ParentWindow = Rc::new(move |lend| {
        let _ = window.with_raw_handle(lend);
    });
    Some(parent)
}

/// What decides whether a tab's page is on screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Airspace {
    /// The tab's placeholder was laid out this frame: the panel is open, the tab is active and
    /// it is the thread's.
    pub placeholder_shown: bool,
    /// The placeholder has told the page where it is.
    pub has_bounds: bool,
    /// A rune overlay (menu, popover, dialog, palette, toast) overlaps the page, so the page
    /// would cover it.
    pub overlay_open: bool,
}

/// One overlay builder's output in this frame: how many roots it pushed, and whether it is a
/// modal dialog (which covers the whole window, whatever its roots measure).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OverlayEntry {
    pub id: String,
    pub modal: bool,
    pub count: usize,
}

fn overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

/// Whether the open overlays cover any of `page`'s rect. A modal does. An overlay root as large
/// as the window is a dismiss layer or a scrim around something smaller, which counts through its
/// own roots. A root not measured yet counts: showing the page first would cover it.
pub(crate) fn overlays_block_page(
    page: [f32; 4],
    window: [f32; 2],
    entries: &[OverlayEntry],
    rect_of: &dyn Fn(&str, usize) -> Option<[f32; 4]>,
) -> bool {
    entries.iter().any(|entry| {
        entry.modal
            || (0..entry.count).any(|i| match rect_of(&entry.id, i) {
                None => true,
                Some(r) => {
                    let whole = r[2] >= window[0] * 0.9 && r[3] >= window[1] * 0.9;
                    !whole && overlaps(r, page)
                }
            })
    })
}

/// T3's `previewFocus`: the page, or one of the preview's own controls, has the keyboard.
pub(crate) fn preview_has_focus(
    browser_tab_showing: bool,
    page_focused: bool,
    focused_key: &str,
) -> bool {
    browser_tab_showing && (page_focused || focused_key.starts_with("browser-"))
}

pub(crate) fn airspace_visible(a: Airspace) -> bool {
    a.placeholder_shown && a.has_bounds && !a.overlay_open
}

/// One live web view.
pub(crate) struct Page {
    view: Rc<dyn View>,
    /// Its picture, for a page without a window of its own.
    painted: Option<Rc<Painted>>,
    thread: ThreadId,
    pub(crate) visible: Cell<bool>,
    /// Its sound is off: nobody sees the page, or the tab is muted.
    quiet: Cell<bool>,
    /// The agent browser tools read this page's protocol events.
    pub(crate) agent_subscribed: bool,
    /// Give the page keyboard focus once it is on screen (T3 focuses it after navigating).
    focus_pending: Cell<bool>,
    /// The page has the keyboard (its script saw the window focus).
    focused: Cell<bool>,
    /// The address last asked for, which a reload of a failed page asks for again.
    asked: String,
    /// How far a load has come: 1 asked, 2 titled; the toolbar's stepped bar.
    pub(crate) stage: u8,
    last_shown: Cell<u64>,
}

#[derive(Default)]
pub(crate) struct Browser {
    /// Keeps the client's copy of the tabs following the host's.
    pub(crate) follow: Option<TopicWatch>,
    factory: Option<Box<dyn ViewFactory>>,
    #[cfg(any(test, debug_assertions))]
    pub(crate) fake: Option<Rc<ochre_webview::fake::FakeFactory>>,
    factory_failed: bool,
    /// How far the download of a browser is.
    pub(crate) install: ochre_webview::Install,
    pub(crate) pages: HashMap<String, Page>,
    /// Tabs whose audio is muted (T3's "Mute tab").
    pub(crate) muted: std::collections::HashSet<String>,
    /// Where each tab's protocol events go for the agent browser tools.
    pub(crate) agent_links:
        HashMap<String, tokio::sync::broadcast::Sender<ochre_wire::cdp::CdpEvent>>,
    /// The tabs a page shows right now, for `preview_status`.
    pub(crate) shown_tabs: crate::browser_agent::ShownTabs,
    /// Where each tab's placeholder last was, and the display scale then.
    rects: HashMap<String, (Bounds, f32)>,
    stamp: Cell<u64>,
    /// The open thread's tabs, as the registry has them.
    pub(crate) tabs: Vec<PreviewTab>,
    seen_revision: u64,
    pub(crate) address: TextEdit,
    address_for: Option<(String, String)>,
    pub(crate) address_focused: bool,
    /// The tab whose placeholder the last frame laid out.
    pub(crate) shown: RefCell<Vec<String>>,
    /// The overlays built this frame, and where each root last laid out.
    overlay_entries: RefCell<Vec<OverlayEntry>>,
    overlay_rects: Rc<RefCell<HashMap<String, [f32; 4]>>>,
    window_size: Cell<[f32; 2]>,
    /// Closed tabs' addresses, for "Reopen closed tab".
    closed_urls: HashMap<String, String>,
    /// The profile each closed tab ran in.
    closed_profiles: HashMap<String, String>,
    /// "Recently used" of the open thread's project.
    pub(crate) recent: Vec<HistoryEntry>,
    guard: Option<TopicWatch>,
    servers_seq: u64,
    pub(crate) servers: Vec<ochre_wire::preview::PreviewableServer>,
    next_check: f64,
    /// Icons by origin, saved to disk, and the origins being fetched.
    favicons: HashMap<String, ochre_wire::workspace::AssetRef>,
    /// Unreachable page: details shown.
    pub(crate) details: bool,
    pub(crate) tools: crate::browser_tools::BrowserTools,
    /// The hidden view that renders agents' HTML pages.
    pub(crate) html: crate::html_capture::HtmlWindow,
    /// `OCHRE_DEBUG_OPEN_BROWSER`: an address (or `blank`) to open in the first tab once a thread
    /// shows (debug builds only; real-window checks have no input to type it with).
    #[cfg(debug_assertions)]
    pub(crate) debug_open: Option<String>,
}

impl Page {
    pub(crate) fn view(&self) -> &dyn View {
        self.view.as_ref()
    }

    /// The view, for a window that takes the page over.
    pub(crate) fn view_rc(&self) -> Rc<dyn View> {
        self.view.clone()
    }

    /// Gives the page the keyboard once it is on screen.
    pub(crate) fn focus_page(&self) {
        self.focus_pending.set(true);
    }
}

impl Browser {
    pub(crate) fn page_thread(&self, tab: &str) -> Option<ThreadId> {
        self.pages.get(tab).map(|p| p.thread.clone())
    }

    /// Records where the page is and moves it there.
    pub(crate) fn set_page_bounds(&mut self, tab: &str, bounds: Bounds, scale: f32) {
        if self.rects.get(tab) == Some(&(bounds, scale)) {
            return;
        }
        self.rects.insert(tab.to_owned(), (bounds, scale));
        if !self.popped(tab)
            && let Some(page) = self.pages.get(tab)
        {
            page.view.set_bounds(bounds, scale);
        }
    }

    /// Where the tab's placeholder last was.
    pub(crate) fn rect_of(&self, tab: &str) -> Option<(Bounds, f32)> {
        self.rects.get(tab).copied()
    }

    pub(crate) fn tab(&self, id: &str) -> Option<&PreviewTab> {
        self.tabs.iter().find(|t| t.tab_id == id)
    }

    /// Whether a thread's tab has a live page.
    #[cfg(test)]
    pub(crate) fn has_page(&self, id: &str) -> bool {
        self.pages.contains_key(id)
    }

    pub(crate) fn window_size(&self) -> [f32; 2] {
        self.window_size.get()
    }

    /// A new frame starts building overlays.
    pub(crate) fn begin_frame(&self, window: [f32; 2]) {
        self.overlay_entries.borrow_mut().clear();
        self.window_size.set(window);
    }

    /// Records the overlay roots `overlays[from..]` as one builder's output: a modal covers
    /// everything; the rest report where they lay out, so a page only steps aside for those that
    /// reach it.
    pub(crate) fn track(&self, overlays: &mut [rune::El], from: usize, id: &str, modal: bool) {
        let count = overlays.len().saturating_sub(from);
        if count == 0 {
            return;
        }
        if !modal {
            for (i, root) in overlays[from..].iter_mut().enumerate() {
                let (rects, key) = (self.overlay_rects.clone(), format!("{id}#{i}"));
                let tracked = std::mem::replace(root, rune::el()).on_layout_tx(
                    move |_: &mut AppState, rect, _tx: &mut Tx| {
                        rects.borrow_mut().insert(key.clone(), rect);
                    },
                );
                *root = tracked;
            }
        }
        self.overlay_entries.borrow_mut().push(OverlayEntry {
            id: id.to_owned(),
            modal,
            count,
        });
    }

    /// Whether the frame drew a dialog, menu or picker: something Back closes first. Toasts and
    /// hover cards go by themselves, and the panel is a screen of its own.
    pub(crate) fn shows_overlay(&self) -> bool {
        self.overlay_entries.borrow().iter().any(|e| {
            !matches!(
                e.id.as_str(),
                "toasts" | "git-hover-cards" | "right-panel" | "crate::details_layout::popover"
            )
        })
    }

    /// Forgets the rects of overlays that are gone.
    fn prune_overlay_rects(&self) {
        let entries = self.overlay_entries.borrow();
        self.overlay_rects.borrow_mut().retain(|key, _| {
            entries
                .iter()
                .any(|e| key.rsplit_once('#').is_some_and(|(id, _)| id == e.id))
        });
    }

    pub(crate) fn overlays_block(&self, page: [f32; 4]) -> bool {
        let rects = self.overlay_rects.borrow();
        overlays_block_page(
            page,
            self.window_size.get(),
            &self.overlay_entries.borrow(),
            &|id, i| rects.get(&format!("{id}#{i}")).copied(),
        )
    }

    /// Whether an overlay built after `id` (so drawn above it) covers any of `page`.
    pub(crate) fn overlays_above(&self, id: &str, page: [f32; 4]) -> bool {
        let rects = self.overlay_rects.borrow();
        let entries = self.overlay_entries.borrow();
        let Some(at) = entries.iter().position(|e| e.id == id) else {
            return false;
        };
        overlays_block_page(
            page,
            self.window_size.get(),
            &entries[at + 1..],
            &|id, i| rects.get(&format!("{id}#{i}")).copied(),
        )
    }

    /// The tab's picture, for a page without a window of its own.
    pub(crate) fn painted(&self, tab: &str) -> Option<Rc<Painted>> {
        self.pages.get(tab)?.painted.clone()
    }

    /// The page as an element of its placeholder, for one without a window of its own.
    pub(crate) fn page_element(&self, tab: &str) -> Option<rune::El> {
        let page = self.painted(tab)?;
        let (bounds, _) = self.rect_of(tab)?;
        let (area, _) = self.tools.areas.get(tab)?;
        Some(page.element::<AppState>(Bounds {
            x: bounds.x - area[0],
            y: bounds.y - area[1],
            ..bounds
        }))
    }

    /// What stands in for every page while no browser can show one.
    pub(crate) fn problem(&self) -> Option<ochre_webview::Problem> {
        self.factory.as_ref()?.problem()
    }

    /// Marks this tab's placeholder as laid out in this frame.
    pub(crate) fn mark_shown(&self, id: &str) {
        let mut shown = self.shown.borrow_mut();
        if !shown.iter().any(|s| s == id) {
            shown.push(id.to_owned());
        }
    }

    /// The page's stage in a load, for the toolbar's bar.
    pub(crate) fn stage_of(&self, id: &str) -> u8 {
        self.pages.get(id).map_or(1, |p| p.stage)
    }
}

/// `mod+shift+j` as the page script writes it: `mod`, `alt`, `shift`, then the key.
fn combo_of(shortcut: &ochre_wire::keybindings::Shortcut) -> Option<String> {
    if shortcut.meta {
        return None;
    }
    let mut parts = Vec::new();
    if shortcut.r#mod || shortcut.ctrl {
        parts.push("mod".to_owned());
    }
    if shortcut.alt {
        parts.push("alt".to_owned());
    }
    if shortcut.shift {
        parts.push("shift".to_owned());
    }
    parts.push(shortcut.key.clone());
    Some(parts.join("+"))
}

/// The key, and (ctrl, alt, shift), a forwarded combo stands for.
fn parse_combo(combo: &str) -> Option<(String, bool, bool, bool)> {
    let mut parts: Vec<&str> = combo.split('+').collect();
    let mut key = parts.pop()?.to_owned();
    // A `+` key is the last of two empty parts: `mod++`.
    if key.is_empty() && parts.last().is_some_and(|p| p.is_empty()) {
        parts.pop();
        key = "+".to_owned();
    }
    let has = |name: &str| parts.contains(&name);
    Some((key, has("mod"), has("alt"), has("shift")))
}

/// The command the key rules bind to a combo a page handed over, under `context`.
fn combo_command(
    rules: &[ochre_wire::keybindings::Resolved],
    combo: &str,
    context: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let (key, ctrl, alt, shift) = parse_combo(combo)?;
    ochre_wire::keybindings::resolve(rules, &key, (ctrl, false, alt, shift), context)
        .map(|r| r.rule.command.clone())
}

/// Whether a page's word is enough to run `command`. A page can claim a key nobody pressed, and
/// the user may have given any key to anything, a project's own script included; what is on this
/// list only opens and closes parts of the window.
fn page_may_run(command: &str) -> bool {
    FORWARDED_COMMANDS.contains(&command)
}

impl AppState {
    pub(crate) fn browser_thread(&self) -> Option<ThreadId> {
        let has_views = self.platform.capabilities().web_views;
        self.selected.clone().filter(|_| has_views)
    }

    fn project_id(&self) -> Option<ochre_core::ProjectId> {
        self.thread
            .as_ref()
            .map(|t| t.summary.thread.project_id.clone())
    }

    /// T3's `previewOpen`: a browser tab is in the panel.
    pub(crate) fn preview_open_context(&self) -> bool {
        self.right_panel_open() && self.files.tabs.iter().any(|t| matches!(t, Tab::Browser(_)))
    }

    /// T3's `previewFocus`: a browser tab is showing and no other field has the keyboard.
    pub(crate) fn preview_focus_context(&self, focused: &str) -> bool {
        let showing = matches!(self.active_tab(), Some(Tab::Browser(_))) && self.right_panel_open();
        preview_has_focus(
            showing,
            self.active_page().is_some_and(|p| p.focused.get()),
            focused,
        )
    }

    // --- views -------------------------------------------------------------------------------

    pub(crate) fn browser_factory(&mut self) -> Option<&dyn ViewFactory> {
        if self.browser.factory.is_none() && !self.browser.factory_failed {
            self.browser.factory = self.make_factory();
            self.browser.factory_failed = self.browser.factory.is_none();
        }
        self.browser.factory.as_deref()
    }

    fn make_factory(&mut self) -> Option<Box<dyn ViewFactory>> {
        let views = self
            .platform
            .view_factory(main_parent(), self.wake.clone())?;
        #[cfg(any(test, debug_assertions))]
        {
            self.browser.fake = views.fake;
        }
        Some(views.factory)
    }

    fn page_sink(&self, tab: &str) -> (EventSink, Arc<dyn Fn() + Send + Sync>) {
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let id = tab.to_owned();
        let sink: EventSink = {
            let (sender, wake, id) = (sender.clone(), wake.clone(), id.clone());
            Rc::new(move |event| {
                if sender
                    .send(Incoming::BrowserEvent(id.clone(), event))
                    .is_ok()
                {
                    wake();
                }
            })
        };
        let pending: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if sender.send(Incoming::BrowserPending(id.clone())).is_ok() {
                wake();
            }
        });
        (sink, pending)
    }

    /// The combos the page hands over: the keys of [`FORWARDED_COMMANDS`] in force.
    fn forwarded_combos(&self) -> Vec<String> {
        let kb = self.client.keybindings();
        let mut combos: Vec<String> = kb
            .rules
            .iter()
            .filter(|r| FORWARDED_COMMANDS.contains(&r.rule.command.as_str()))
            .filter(|r| r.rule.when.as_deref() != Some("false"))
            .filter_map(|r| combo_of(&r.shortcut))
            .collect();
        combos.sort();
        combos.dedup();
        combos
    }

    /// Makes the tab's page (loading `url`), or points the existing one at it. Returns whether
    /// there is a page afterwards; says why on a toast when there is not.
    pub(crate) fn ensure_page(&mut self, tab: &str, thread: &ThreadId, url: Option<&str>) -> bool {
        if let Some(page) = self.browser.pages.get_mut(tab) {
            if let Some(url) = url {
                url.clone_into(&mut page.asked);
                page.view.load_url(url);
            }
            return true;
        }
        let (sink, wake) = self.page_sink(tab);
        let registered = self
            .client
            .preview_tabs(thread)
            .into_iter()
            .find(|t| t.tab_id == tab);
        let profile = self.profile_view_spec(
            registered.as_ref().map_or("", |t| t.profile_id.as_str()),
            tab,
            url,
        );
        let spec = ViewSpec {
            tab_id: tab.to_owned(),
            url: url.map(str::to_owned),
            zoom: registered.as_ref().map_or(1.0, |t| t.zoom),
            color_scheme: registered
                .as_ref()
                .map(|t| ochre_wire::preview::emulated_color_scheme(&t.appearance).to_owned())
                .unwrap_or_default(),
            device: None,
            data_dir: profile.data_dir,
            incognito: profile.incognito,
            forward_keys: self.forwarded_combos(),
            wake: Some(wake),
            sandbox: None,
        };
        let created = match self.browser_factory() {
            Some(factory) => factory.create(spec, sink),
            None => Err(t!("The browser is not available in this build.")),
        };
        match created {
            Ok(view) => {
                let view: Rc<dyn View> = Rc::from(view);
                let kept = self.forwarded_combos();
                let painted = Painted::new(&view, tab, kept, self.wake.clone());
                if let Some((bounds, scale)) = self.browser.rects.get(tab) {
                    view.set_bounds(*bounds, *scale);
                }
                // A page can start playing before anything shows it.
                view.set_muted(true);
                self.browser.tools.forget_emulation(tab);
                self.browser.pages.insert(
                    tab.to_owned(),
                    Page {
                        view,
                        painted,
                        thread: thread.clone(),
                        visible: Cell::new(false),
                        quiet: Cell::new(true),
                        agent_subscribed: false,
                        focus_pending: Cell::new(false),
                        focused: Cell::new(false),
                        asked: url.unwrap_or_default().to_owned(),
                        stage: 1,
                        last_shown: Cell::new(self.browser.stamp.get()),
                    },
                );
                self.evict_pages(tab);
                if self.browser.agent_links.contains_key(tab) {
                    self.subscribe_agent_events(tab);
                }
                true
            }
            // The tab says so itself, with the way out.
            Err(_) if self.browser.problem().is_some() => false,
            Err(error) => {
                self.toast(
                    t!("Unable to open browser"),
                    Some(error),
                    true,
                    ochre_wire::source_control::Cta::None,
                );
                false
            }
        }
    }

    /// Closes the least recently shown pages beyond the limit; never `keep`.
    fn evict_pages(&mut self, keep: &str) {
        while self.browser.pages.len() > MAX_LIVE_PAGES {
            let oldest = self
                .browser
                .pages
                .iter()
                .filter(|(id, _)| id.as_str() != keep && !self.browser.popped(id))
                .min_by_key(|(_, p)| p.last_shown.get())
                .map(|(id, _)| id.clone());
            match oldest {
                Some(id) => {
                    self.browser.pages.remove(&id);
                }
                None => break,
            }
        }
    }

    // --- tabs --------------------------------------------------------------------------------

    /// Opens a Browser tab in the open thread: on what the address bar would open for `input`, or
    /// empty with the address bar focused. Returns the tab's id.
    pub(crate) fn open_browser_tab(&mut self, input: Option<&str>, tx: &mut Tx) -> Option<String> {
        self.open_browser_tab_in(input, None, tx)
    }

    /// [`Self::open_browser_tab`] in a browser profile (none: the default one).
    pub(crate) fn open_browser_tab_in(
        &mut self,
        input: Option<&str>,
        profile: Option<&str>,
        tx: &mut Tx,
    ) -> Option<String> {
        let (id, focus_address) = self.open_tab_core_in(input, profile)?;
        if focus_address {
            self.focus_address(tx);
        }
        Some(id)
    }

    /// [`Self::open_browser_tab`] without the focus; also says whether the address bar wants it.
    #[cfg(test)]
    fn open_tab_core(&mut self, input: Option<&str>) -> Option<(String, bool)> {
        self.open_tab_core_in(input, None)
    }

    fn open_tab_core_in(
        &mut self,
        input: Option<&str>,
        profile: Option<&str>,
    ) -> Option<(String, bool)> {
        let thread = self.browser_thread()?;
        let tab = match self.client.preview_open(&thread, input, profile) {
            Ok(tab) => tab,
            Err(_) => {
                self.address_toast();
                return None;
            }
        };
        let id = tab.tab_id.clone();
        self.show_tab(Tab::Browser(id.clone()));
        self.browser_refresh_tabs();
        let empty = match tab.nav.url().map(str::to_owned) {
            Some(url) => {
                self.ensure_page(&id, &thread, Some(&url));
                self.record_visit(&id, &url);
                if let Some(page) = self.browser.pages.get(&id) {
                    page.focus_pending.set(true);
                }
                false
            }
            None => true,
        };
        Some((id, empty))
    }

    /// T3's "Could not open this address".
    fn address_toast(&mut self) {
        self.toast(
            t!("Could not open this address"),
            Some(t!("Enter an http or https URL.")),
            true,
            ochre_wire::source_control::Cta::None,
        );
    }

    /// Opens an address in a new Browser tab (a server of the Servers section, a link).
    pub(crate) fn open_in_browser_tab(&mut self, url: &str, tx: &mut Tx) {
        self.open_browser_tab(Some(url), tx);
    }

    /// Navigates a tab to what was typed in the address bar.
    pub(crate) fn browser_submit(&mut self, tab: &str, input: &str, _tx: &mut Tx) {
        match resolve_address_bar_input(input, &self.settings.browser.search_template()) {
            Ok(url) => self.browser_load(tab, &url),
            Err(_) => self.address_toast(),
        }
    }

    /// Navigates a tab to an address (already normalized).
    pub(crate) fn browser_load(&mut self, tab: &str, url: &str) {
        let Some(thread) = self.browser_thread() else {
            return;
        };
        let Some(current) = self.browser.tab(tab).cloned() else {
            return;
        };
        self.client.preview_report(
            &thread,
            tab,
            TabReport {
                nav: NavStatus::Loading {
                    url: url.to_owned(),
                    title: String::new(),
                },
                can_go_back: current.can_go_back,
                can_go_forward: current.can_go_forward,
            },
        );
        if self.ensure_page(tab, &thread, Some(url)) {
            self.record_visit(tab, url);
            if let Some(page) = self.browser.pages.get_mut(tab) {
                page.stage = 1;
                page.focus_pending.set(true);
            }
        }
        self.browser_refresh_tabs();
    }

    pub(crate) fn browser_back(&mut self, tab: &str) {
        if let Some(page) = self.browser.pages.get(tab) {
            page.view.go_back();
        }
    }

    pub(crate) fn browser_forward(&mut self, tab: &str) {
        if let Some(page) = self.browser.pages.get(tab) {
            page.view.go_forward();
        }
    }

    /// Refresh; a failed page is asked for again.
    pub(crate) fn browser_reload(&mut self, tab: &str) {
        let Some(current) = self.browser.tab(tab).cloned() else {
            return;
        };
        if let NavStatus::LoadFailed { url, .. } = &current.nav {
            let url = url.clone();
            if !url.is_empty() {
                self.browser_load(tab, &url);
            }
            return;
        }
        if let Some(page) = self.browser.pages.get(tab) {
            page.view.reload();
        } else if let Some(url) = current.nav.url().map(str::to_owned) {
            self.browser_load(tab, &url);
        }
    }

    pub(crate) fn browser_stop(&mut self, tab: &str) {
        let Some(thread) = self.browser_thread() else {
            return;
        };
        let (Some(current), Some(page)) = (
            self.browser.tab(tab).cloned(),
            self.browser.pages.get_mut(tab),
        ) else {
            return;
        };
        page.view.stop();
        page.stage = 1;
        if let NavStatus::Loading { url, title } = &current.nav {
            let shown = page
                .view
                .url()
                .filter(|u| !u.starts_with("about:"))
                .unwrap_or_else(|| url.clone());
            let report = TabReport {
                nav: NavStatus::Success {
                    url: shown,
                    title: title.clone(),
                },
                can_go_back: page.view.can_go_back(),
                can_go_forward: page.view.can_go_forward(),
            };
            self.client.preview_report(&thread, tab, report);
            self.browser_refresh_tabs();
        }
    }

    /// Closes a tab: its page, and the registry's.
    pub(crate) fn close_browser_tab(&mut self, tab: &str) {
        if let Some(thread) = self
            .browser
            .pages
            .get(tab)
            .map(|p| p.thread.clone())
            .or_else(|| self.browser_thread())
        {
            let closing = self
                .client
                .preview_tabs(&thread)
                .into_iter()
                .find(|t| t.tab_id == tab);
            if let Some(closing) = closing {
                if let Some(url) = closing.nav.url() {
                    self.browser
                        .closed_urls
                        .insert(tab.to_owned(), url.to_owned());
                }
                self.browser
                    .closed_profiles
                    .insert(tab.to_owned(), closing.profile_id);
            }
            self.client.preview_close(&thread, Some(tab));
        }
        self.browser_popout_close(tab);
        self.browser.pages.remove(tab);
        self.browser.rects.remove(tab);
        self.browser.tools.auth.remove(tab);
        self.browser.tools.aspect.remove(tab);
        self.browser_refresh_tabs();
    }

    /// Closes every browser tab of the open thread (the whole panel closing).
    pub(crate) fn close_browser_tabs(&mut self) {
        let ids: Vec<String> = self
            .files
            .tabs
            .iter()
            .filter_map(|t| match t {
                Tab::Browser(id) => Some(id.clone()),
                _ => None,
            })
            .collect();
        for id in ids {
            self.close_browser_tab(&id);
        }
    }

    /// "Reopen closed tab" for a browser tab: a new tab on the address it had.
    pub(crate) fn reopen_browser_tab(&mut self, old: &str, tx: &mut Tx) {
        let url = self.browser.closed_urls.remove(old);
        let profile = self.browser.closed_profiles.remove(old);
        self.open_browser_tab_in(url.as_deref(), profile.as_deref(), tx);
    }

    /// Brings the open thread's browser tabs back into the panel.
    pub(crate) fn restore_browser_tabs(&mut self) {
        if let Some(thread) = self.browser_thread() {
            let floating = self.browser.tools.float.as_ref().map(|f| f.tab.clone());
            for tab in self.client.preview_tabs(&thread) {
                if floating.as_deref() == Some(tab.tab_id.as_str()) {
                    continue;
                }
                let id = Tab::Browser(tab.tab_id);
                if !self.files.tabs.contains(&id) {
                    self.files.tabs.push(id);
                }
            }
        }
        self.browser.seen_revision = u64::MAX;
        self.browser_refresh_tabs();
    }

    /// Reads the open thread's tabs again when the registry moved; drops pages of tabs that no
    /// longer exist. Returns whether the registry changed.
    pub(crate) fn browser_refresh_tabs(&mut self) -> bool {
        let revision = self.client.preview_revision();
        if revision == self.browser.seen_revision {
            return false;
        }
        self.browser.seen_revision = revision;
        self.browser.tabs = self
            .browser_thread()
            .map(|t| self.client.preview_tabs(&t))
            .unwrap_or_default();
        let client = self.client.clone();
        self.browser.pages.retain(|id, page| {
            client
                .preview_tabs(&page.thread)
                .iter()
                .any(|t| t.tab_id == *id)
        });
        // A tab someone else opened (an agent, the CLI) shows up in the panel.
        let floating = self.browser.tools.float.as_ref().map(|f| f.tab.clone());
        for tab in self.browser.tabs.clone() {
            if floating.as_deref() == Some(tab.tab_id.as_str()) {
                continue;
            }
            let id = Tab::Browser(tab.tab_id);
            if !self.files.tabs.contains(&id) {
                self.show_tab(id);
            }
        }
        let live: Vec<String> = self.browser.tabs.iter().map(|t| t.tab_id.clone()).collect();
        let before = self.files.tabs.len();
        self.files
            .tabs
            .retain(|t| !matches!(t, Tab::Browser(id) if !live.contains(id)));
        if self.files.tabs.len() != before {
            self.files.active = self
                .files
                .active
                .min(self.files.tabs.len().saturating_sub(1));
        }
        self.sync_address();
        self.reload_recent();
        for tab in self.browser.tabs.clone() {
            self.relayout(&tab.tab_id);
        }
        true
    }

    /// The address bar shows the page's address unless it is being edited.
    fn sync_address(&mut self) {
        let Some(Tab::Browser(id)) = self.active_tab().cloned() else {
            return;
        };
        let url = self
            .browser
            .tab(&id)
            .and_then(|t| t.nav.url())
            .unwrap_or_default()
            .to_owned();
        let key = Some((id, url.clone()));
        if self.browser.address_for != key && !self.browser.address_focused {
            self.browser.address.replace_text(&url);
            self.browser.address_for = key;
        }
    }

    pub(crate) fn reload_recent(&mut self) {
        self.browser.recent = self
            .project_id()
            .map(|p| self.client.browser_history(&p))
            .unwrap_or_default();
    }

    pub(crate) fn browser_remove_recent(&mut self, url: &str) {
        if let Some(project) = self.project_id() {
            self.client.browser_remove_history_url(&project, url);
            self.reload_recent();
        }
    }

    fn record_visit(&mut self, tab: &str, url: &str) {
        if !self.tab_keeps_history(tab) {
            return;
        }
        if let Some(project) = self.project_id() {
            self.client.browser_record_visit(&project, url);
            self.reload_recent();
        }
    }

    // --- address bar -------------------------------------------------------------------------

    pub(crate) fn browser_address_focus(&mut self, focused: bool) {
        self.browser.address_focused = focused;
        if !focused {
            self.browser.address_for = None;
            self.sync_address();
        }
    }

    pub(crate) fn browser_submit_address(&mut self, tx: &mut Tx) {
        let Some(Tab::Browser(id)) = self.active_tab().cloned() else {
            return;
        };
        let input = self.browser.address.text.trim().to_owned();
        if input.is_empty() {
            return;
        }
        self.browser.address_focused = false;
        self.browser_submit(&id, &input, tx);
        self.browser.address_for = None;
        self.sync_address();
    }

    /// Escape in the address bar: back to the page's address.
    pub(crate) fn browser_revert_address(&mut self) {
        self.browser.address_for = None;
        self.browser.address_focused = false;
        self.sync_address();
        if let Some(page) = self.active_page() {
            page.focus_pending.set(true);
        }
    }

    fn active_page(&self) -> Option<&Page> {
        match self.active_tab() {
            Some(Tab::Browser(id)) => self.browser.pages.get(id),
            _ => None,
        }
    }

    pub(crate) fn focus_address(&mut self, tx: &mut Tx) {
        if let Some(page) = self.active_page() {
            page.view.focus_parent();
        }
        tx.focus("browser-address-input", false);
        tx.select_all_text("browser-address-input");
    }

    // --- commands ----------------------------------------------------------------------------

    /// `preview.toggle`: shows the Browser tab, or hides the panel when it already shows one.
    pub(crate) fn toggle_browser(&mut self, tx: &mut Tx) -> bool {
        if self.browser_thread().is_none() {
            return false;
        }
        if self.right_panel_open() && matches!(self.active_tab(), Some(Tab::Browser(_))) {
            self.hide_right_panel();
            return true;
        }
        let existing = self.files.tabs.iter().find_map(|t| match t {
            Tab::Browser(id) => Some(id.clone()),
            _ => None,
        });
        match existing {
            Some(id) => self.show_tab(Tab::Browser(id)),
            None => {
                self.open_browser_tab(None, tx);
            }
        }
        true
    }

    /// `preview.refresh`.
    pub(crate) fn refresh_browser(&mut self) -> bool {
        let Some(Tab::Browser(id)) = self.active_tab().cloned() else {
            return false;
        };
        self.browser_reload(&id);
        true
    }

    /// `preview.focusUrl`.
    pub(crate) fn focus_browser_url(&mut self, tx: &mut Tx) -> bool {
        if !matches!(self.active_tab(), Some(Tab::Browser(_))) || !self.right_panel_open() {
            return false;
        }
        self.focus_address(tx);
        true
    }

    // --- what the pages say ------------------------------------------------------------------

    /// What a page reported.
    pub(crate) fn browser_event(&mut self, tab: &str, event: ViewEvent, tx: &mut Tx) {
        // T3 ends a pick when the page starts a navigation: its overlay goes with the document.
        if matches!(event, ViewEvent::Navigating(_)) {
            self.browser.tools.dialogs.remove(tab);
            self.annotate_dropped(tab);
            self.browser_auth_dropped(tab);
        }
        if let ViewEvent::AuthRequired { id, origin, realm } = &event {
            self.browser_auth_asked(tab, *id, origin, realm);
            if self.browser.tools.areas.contains_key(tab) {
                tx.focus("browser-auth-user", false);
            }
            return;
        }
        // T3's `DesktopWebLinkCoordinator`: a link the page opens in a new window that names a
        // pull request opens its page, not another tab.
        if let ViewEvent::NewWindow(url) = &event
            && self.open_pull_request_link(url, tx)
        {
            return;
        }
        if let ViewEvent::Painted(asks) = event {
            return self.browser_asked(tab, asks, tx);
        }
        if let Some(combo) = self.apply_event(tab, event) {
            self.forwarded_key(tab, &combo, tx);
        }
    }

    /// Takes in what a page reported; returns a shortcut it handed over, for the caller to run.
    pub(crate) fn apply_event(&mut self, tab: &str, event: ViewEvent) -> Option<String> {
        let event = self.browser_auth_holds(tab, event)?;
        let thread = self.browser.pages.get(tab).map(|p| p.thread.clone())?;
        let current = self
            .client
            .preview_tabs(&thread)
            .into_iter()
            .find(|t| t.tab_id == tab)?;
        let (can_back, can_forward) = self.browser.pages.get(tab).map_or((false, false), |p| {
            (p.view.can_go_back(), p.view.can_go_forward())
        });
        let title = current.nav.title().to_owned();
        let mut stage = None;
        let nav = match event {
            ViewEvent::Navigating(url) => {
                stage = Some(1);
                Some(NavStatus::Loading { url, title })
            }
            ViewEvent::Loaded(url) => {
                if url.starts_with("chrome-error:") {
                    return None;
                }
                let url = self
                    .browser
                    .pages
                    .get(tab)
                    .and_then(|p| p.view.url())
                    .filter(|u| !u.starts_with("about:"))
                    .unwrap_or(url);
                if url.starts_with("about:") {
                    return None;
                }
                Some(NavStatus::Success { url, title })
            }
            ViewEvent::Title(new_title) => match &current.nav {
                NavStatus::Loading { url, .. } => {
                    stage = Some(2);
                    Some(NavStatus::Loading {
                        url: url.clone(),
                        title: new_title,
                    })
                }
                NavStatus::Success { url, .. } => Some(NavStatus::Success {
                    url: url.clone(),
                    title: new_title,
                }),
                _ => None,
            },
            ViewEvent::UrlChanged => match (
                &current.nav,
                self.browser.pages.get(tab).and_then(|p| p.view.url()),
            ) {
                (NavStatus::Success { title, .. }, Some(url)) if !url.starts_with("about:") => {
                    Some(NavStatus::Success {
                        url,
                        title: title.clone(),
                    })
                }
                _ => None,
            },
            ViewEvent::Favicon(href) => {
                self.client.preview_set_favicon(&thread, tab, &href);
                if let Some(origin) = current.nav.url().and_then(ochre_wire::preview::url_origin) {
                    self.fetch_favicon(origin, href);
                }
                return None;
            }
            ViewEvent::NewWindow(url) => {
                if let Ok(url) = ochre_wire::preview::normalize_preview_url(&url) {
                    self.browser_load(tab, &url);
                }
                None
            }
            ViewEvent::Failed { url, description } => {
                stage = Some(1);
                Some(NavStatus::LoadFailed {
                    url,
                    title: String::new(),
                    description,
                    download: None,
                })
            }
            ViewEvent::Download {
                url,
                file_name,
                saved_to,
            } => Some(NavStatus::LoadFailed {
                url,
                title: String::new(),
                description: String::new(),
                download: Some(Download {
                    file_name,
                    saved_to: Some(saved_to),
                }),
            }),
            ViewEvent::AuthRequired { .. } | ViewEvent::Page(_) | ViewEvent::Painted(_) => {
                return None;
            }
            ViewEvent::Key(combo) => return Some(combo),
            ViewEvent::FindResult { active, matches } => {
                self.browser_find_result(tab, active, matches);
                return None;
            }
            ViewEvent::Focus(on) => {
                if let Some(page) = self.browser.pages.get(tab) {
                    page.focused.set(on);
                }
                return None;
            }
            ViewEvent::Input => {
                self.agent_browser_human_input(tab);
                return None;
            }
        };
        if let Some(stage) = stage
            && let Some(page) = self.browser.pages.get_mut(tab)
        {
            page.stage = stage;
        }
        let nav = nav?;
        // A settled page is a visit with a title for "Recently used".
        let keeps_history = self.tab_keeps_history(tab);
        if let (NavStatus::Success { url, title }, Some(project), true) =
            (&nav, self.project_id(), keeps_history)
        {
            if matches!(
                current.nav,
                NavStatus::Loading { .. } | NavStatus::LoadFailed { .. }
            ) {
                self.client.browser_record_visit(&project, url);
            }
            if !title.is_empty() {
                self.client
                    .browser_record_title(&project, url, title, false);
            }
            self.reload_recent();
        }
        self.client.preview_report(
            &thread,
            tab,
            TabReport {
                nav,
                can_go_back: can_back,
                can_go_forward: can_forward,
            },
        );
        self.browser_refresh_tabs();
        None
    }

    /// A page handed over a shortcut: the key rules say what it runs.
    fn forwarded_key(&mut self, tab: &str, combo: &str, tx: &mut Tx) {
        // On screen, in the panel or floating.
        let shown = self.browser.pages.get(tab).is_some_and(|p| p.visible.get());
        let kb = self.client.keybindings();
        let context = self.key_context(tx);
        let Some(command) = combo_command(&kb.rules, combo, &|name: &str| {
            name == "previewFocus" || context(name)
        })
        .filter(|command| shown && page_may_run(command)) else {
            return;
        };
        // The keyboard is in the page; commands that move on to Ochre's own fields need it back.
        if command != "preview.refresh"
            && let Some(page) = self.active_page()
        {
            page.view.focus_parent();
        }
        self.run_command(&command, tx);
    }

    /// Fetches a page's icon off the UI thread, once per origin.
    fn fetch_favicon(&mut self, origin: String, href: String) {
        // The host fetches the icon once, when the image is first drawn.
        self.browser
            .favicons
            .entry(origin)
            .or_insert(ochre_wire::workspace::AssetRef::BrowserIcon { href });
    }

    /// The icon saved for an address's origin, as an element `size` points square.
    pub(crate) fn favicon_for(&self, url: &str, size: f32) -> Option<rune::El> {
        let asset = self
            .browser
            .favicons
            .get(&ochre_wire::preview::url_origin(url)?)?;
        let pixels = self.thumbs.get(&self.client, asset, 64);
        (pixels.size().0 > 0).then(|| {
            rune::el()
                .size(size, size)
                .radius(size * 0.2)
                .pixels_fit(&pixels, rune::SurfaceFit::Fit)
        })
    }

    /// The icon of a browser tab's page.
    pub(crate) fn browser_favicon_el(&self, tab: &str) -> Option<rune::El> {
        self.favicon_for(self.browser.tab(tab)?.nav.url()?, 14.0)
    }

    /// Takes in what the browser said since; whether something must be drawn again.
    pub(crate) fn browser_pump(&mut self) -> bool {
        let Some(factory) = &self.browser.factory else {
            return false;
        };
        let was = factory.problem();
        factory.pump();
        let install = factory.installing();
        let news = self.browser.install != install || was != factory.problem();
        self.browser.install = install;
        self.painted_stale() | news
    }

    /// Delivers what a page collected off its callbacks' thread.
    pub(crate) fn browser_pending(&mut self, tab: &str) {
        if let Some(page) = self.browser.pages.get(tab) {
            page.view.deliver_pending();
        }
    }

    /// Any press inside Ochre's own window takes the keyboard back from the page.
    pub(crate) fn browser_focus_parent(&self) {
        // A painted page's keyboard follows the focus of its element.
        let windows = |p: &&Page| p.visible.get() && p.painted.is_none();
        for page in self.browser.pages.values().filter(windows) {
            page.view.focus_parent();
            page.focused.set(false);
        }
    }

    // --- placement ---------------------------------------------------------------------------

    /// The tab's placeholder was laid out at `rect` (window points).
    pub(crate) fn browser_layout(&mut self, tab: &str, rect: [f32; 4], scale: f32) {
        self.browser_area(tab, rect, scale);
    }

    /// Shows the page of the tab whose placeholder is on screen and hides the rest; called at
    /// the end of every view with whether an overlay is open.
    pub(crate) fn browser_sync_visibility(&self) {
        self.browser.prune_overlay_rects();
        let shown = std::mem::take(&mut *self.browser.shown.borrow_mut());
        let stamp = self.browser.stamp.get() + 1;
        for (id, page) in &self.browser.pages {
            let popped = self.browser.popped(id);
            let placeholder_shown = shown.contains(id);
            // An open menu hides the page for a moment; its sound goes on.
            let quiet = !(placeholder_shown || popped) || self.browser.muted.contains(id);
            if quiet != page.quiet.replace(quiet) {
                page.view.set_muted(quiet);
            }
            if popped {
                continue;
            }
            let bounds = self.browser.rects.get(id).map(|(b, _)| b);
            // What is over a painted page is drawn over it.
            let overlay_open = page.painted.is_none()
                && bounds
                    .is_some_and(|b| self.browser.overlays_block([b.x, b.y, b.width, b.height]));
            let want = airspace_visible(Airspace {
                placeholder_shown,
                has_bounds: bounds.is_some(),
                overlay_open,
            });
            if placeholder_shown {
                page.last_shown.set(stamp);
            }
            if want != page.visible.get() {
                page.view.set_visible(want);
                page.visible.set(want);
                if !want {
                    page.focused.set(false);
                }
            }
            if want && page.focus_pending.replace(false) {
                page.view.focus();
            }
        }
        if !shown.is_empty() {
            self.browser.stamp.set(stamp);
        }
        self.publish_shown_tabs();
    }

    // --- tick --------------------------------------------------------------------------------

    /// `OCHRE_DEBUG_BROWSER_SETUP=zoom=1.5;device=iphone-se;appearance=dark`: sets up the tab
    /// opened by `OCHRE_DEBUG_OPEN_BROWSER` (debug builds; real-window checks have no input).
    #[cfg(debug_assertions)]
    fn debug_setup_tab(&mut self, tab: &str) {
        let Some(setup) = self.platform.env("OCHRE_DEBUG_BROWSER_SETUP") else {
            return;
        };
        for part in setup.split(';') {
            match part.split_once('=') {
                Some(("zoom", v)) => {
                    let (Some(thread), Ok(zoom)) = (self.browser_thread(), v.parse::<f64>()) else {
                        continue;
                    };
                    self.client.preview_adjust(
                        &thread,
                        tab,
                        ochre_wire::preview::PreviewPatch::zoom(zoom),
                    );
                    if let Some(page) = self.browser.pages.get(tab) {
                        page.view().set_zoom(zoom);
                    }
                    self.browser_refresh_tabs();
                }
                Some(("device", id)) => {
                    if let Some(p) = ochre_wire::preview::viewport_preset(id) {
                        self.browser_set_viewport(
                            tab,
                            ochre_wire::preview::Viewport::Preset {
                                id: p.id.to_owned(),
                                width: p.width,
                                height: p.height,
                            },
                        );
                    }
                }
                Some(("appearance", v)) => self.browser_set_appearance(tab, v),
                _ => {}
            }
        }
    }

    /// Keeps the registry's view current, makes the shown tab's page when it has none, and polls
    /// the scanner while the empty state shows. Returns whether the window must redraw.
    /// Hands the window's colours to the engine when the theme changes: the agent's cursor and the
    /// click rings of a recording follow them (T3's annotation theme).
    fn recording_theme_sync(&mut self) {
        // A machine records with its own colours; these are this computer's.
        if self.platform.paired() {
            return;
        }
        let key = (self.settings.appearance.clone(), self.system_dark.get());
        if self.browser.tools.theme_for.as_deref() == Some(&key) {
            return;
        }
        let look = crate::theme::look(&key.0, key.1);
        let bytes = |color: rune::Color| {
            let hex = color.hex();
            let at =
                |i: usize| u8::from_str_radix(hex.get(i..i + 2).unwrap_or("00"), 16).unwrap_or(0);
            [at(1), at(3), at(5)]
        };
        self.client
            .set_recording_theme(bytes(look.kit.c.bg_accent), bytes(look.kit.c.bg_base));
        self.browser.tools.theme_for = Some(Box::new(key));
    }

    pub(crate) fn browser_tick(&mut self, tx: &mut Tx) -> bool {
        let mut changed = self.browser_refresh_tabs();
        self.recording_theme_sync();
        self.profile_orphans_sweep();
        if let Some(Tab::Browser(id)) = self.active_tab().cloned()
            && let Some(tab) = self.browser.tab(&id).cloned()
            && self.device_toolbar_shown(&tab)
        {
            self.sync_device_fields(&tab);
        }
        #[cfg(debug_assertions)]
        if self.browser.debug_open.is_some() && self.browser_thread().is_some() {
            let url = self.browser.debug_open.take();
            // `blank` opens an empty tab, which shows the launcher.
            let url = url.filter(|u| u != "blank");
            if let Some(id) = self.open_browser_tab(url.as_deref(), tx) {
                self.debug_setup_tab(&id);
            }
            changed = true;
        }
        let active = match self.active_tab() {
            Some(Tab::Browser(id)) if self.right_panel_open() => Some(id.clone()),
            _ => None,
        };
        // T3 cancels a pick when its tab stops being the shown one.
        if let Some(running) = self.browser.tools.annotate.as_ref().map(|a| a.tab.clone())
            && active.as_deref() != Some(running.as_str())
        {
            self.annotate_cancel();
        }
        #[cfg(debug_assertions)]
        if let Some(id) = &active {
            self.debug_annotate_tick(id, tx);
            self.debug_capture_tick(id, tx);
            self.debug_popout_tick(id, tx);
        }
        let empty_shown = active
            .as_deref()
            .and_then(|id| self.browser.tab(id))
            .is_some_and(|t| matches!(t.nav, NavStatus::Idle))
            && self.page_drawn().is_none();
        if let (Some(id), Some(thread)) = (&active, self.browser_thread())
            && !self.browser.pages.contains_key(id)
            && let Some(tab) = self.browser.tab(id).cloned()
            && !matches!(tab.nav, NavStatus::Idle | NavStatus::LoadFailed { .. })
            && self.browser.problem().is_none()
            && let Some(url) = tab.nav.url().map(str::to_owned)
            && self.ensure_page(id, &thread, Some(&url))
        {
            changed = true;
        }
        if !empty_shown {
            if self.browser.guard.take().is_some() {
                self.client.preview_server_urls(&[]);
                self.browser.servers.clear();
                changed = true;
            }
            return changed;
        }
        if self.browser.guard.is_none() {
            self.browser.guard = Some(self.client.watch_topic(ochre_wire::port_scanner::TOPIC));
            self.browser.servers_seq = u64::MAX;
        }
        // T3 probes the addresses project scripts name, so a server shows only when it answers.
        let configured: Vec<String> = self
            .thread_project()
            .map(|p| {
                p.scripts
                    .iter()
                    .filter_map(|s| s.preview_url.clone())
                    .collect()
            })
            .unwrap_or_default();
        self.client.preview_server_urls(&configured);
        let seq = self.client.topic_arrivals(ochre_wire::port_scanner::TOPIC);
        if seq != self.browser.servers_seq {
            self.browser.servers_seq = seq;
            let latest = self
                .client
                .topic_as::<ochre_wire::port_scanner::Feed>(ochre_wire::port_scanner::TOPIC)
                .map(|(_, feed)| feed.servers)
                .unwrap_or_default();
            let list = ochre_wire::preview::merge_servers(&latest, &configured);
            if list != self.browser.servers {
                self.browser.servers = list;
                changed = true;
            }
        }
        let clock = self.clock;
        crate::app::wake_every(clock, &mut self.browser.next_check, 1.0, tx);
        changed
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ochre_wire::preview::NavStatus;

    #[test]
    fn a_page_is_on_screen_only_in_clear_airspace() {
        let clear = Airspace {
            placeholder_shown: true,
            has_bounds: true,
            overlay_open: false,
        };
        assert!(airspace_visible(clear));
        // The panel is hidden, or another tab is active, or the thread changed.
        assert!(!airspace_visible(Airspace {
            placeholder_shown: false,
            ..clear
        }));
        // A popover, menu, dialog, palette or toast would sit behind it.
        assert!(!airspace_visible(Airspace {
            overlay_open: true,
            ..clear
        }));
        // Before the placeholder has been measured.
        assert!(!airspace_visible(Airspace {
            has_bounds: false,
            ..clear
        }));
    }

    #[test]
    fn combos_round_trip_through_the_key_rules() {
        let shortcut = ochre_wire::keybindings::parse_shortcut("mod+shift+j").expect("parses");
        assert_eq!(combo_of(&shortcut).as_deref(), Some("mod+shift+j"));
        assert_eq!(
            parse_combo("mod+shift+j"),
            Some(("j".to_owned(), true, false, true))
        );
        assert_eq!(
            parse_combo("mod+l"),
            Some(("l".to_owned(), true, false, false))
        );
        assert_eq!(
            parse_combo("mod++"),
            Some(("+".to_owned(), true, false, false))
        );
        let plus = ochre_wire::keybindings::parse_shortcut("mod++").expect("parses");
        assert_eq!(combo_of(&plus).as_deref(), Some("mod++"));
    }

    pub(crate) fn state() -> AppState {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("runtime");
        let home = crate::test_home::new("browser");
        let ochre = rt
            .block_on(ochre_engine::Ochre::open(ochre_engine::Config {
                home,
                claude_binary: Some("no-such-claude".into()),
                opencode_binary: Some("no-such-opencode".into()),
                gh_binary: None,
                glab_binary: None,
                mcp_port: 0,
            }))
            .expect("ochre");
        let rt = crate::test_home::keep(rt);
        let mut state = AppState::over_engine(ochre, rt.clone());
        state.selected = Some(ThreadId::from("thread-a"));
        state
    }

    fn fake(state: &AppState) -> Rc<ochre_webview::fake::FakeFactory> {
        state.browser.fake.clone().expect("fake factory")
    }

    #[test]
    fn opening_a_tab_makes_a_page_and_closing_it_drops_it() {
        let mut state = state();
        let (id, focus) = state.open_tab_core(Some("localhost:3000")).expect("opens");
        assert!(!focus);
        assert_eq!(state.files.tabs, vec![Tab::Browser(id.clone())]);
        assert!(state.browser.has_page(&id));
        let view = fake(&state).view(0).expect("view");
        assert_eq!(
            view.calls(),
            vec!["load http://localhost:3000/", "muted true"]
        );
        // An empty tab wants the address bar and has no page.
        let (empty, focus) = state.open_tab_core(None).expect("opens");
        assert!(focus && !state.browser.has_page(&empty));
        state.close_browser_tab(&id);
        assert!(!state.browser.has_page(&id));
        assert!(view.calls().contains(&"closed".to_owned()));
        assert_eq!(state.browser.tabs.len(), 1);
    }

    #[test]
    fn a_pages_events_move_the_toolbar() {
        let mut state = state();
        let (id, _) = state
            .open_tab_core(Some("https://example.com/"))
            .expect("opens");
        let nav = |s: &AppState| s.browser.tab(&id).expect("tab").clone();
        assert!(nav(&state).nav.is_loading());
        let view = fake(&state).view(0).expect("view");
        view.can_back.set(true);
        state.apply_event(&id, ViewEvent::Title("Example".into()));
        assert_eq!(nav(&state).nav.title(), "Example");
        state.apply_event(&id, ViewEvent::Loaded("https://example.com/".into()));
        let tab = nav(&state);
        assert!(matches!(tab.nav, NavStatus::Success { .. }));
        assert!(tab.can_go_back && !tab.can_go_forward);
        // The error page of the browser is not a page.
        state.apply_event(
            &id,
            ViewEvent::Loaded("chrome-error://chromewebdata/".into()),
        );
        assert!(matches!(nav(&state).nav, NavStatus::Success { .. }));
        state.apply_event(
            &id,
            ViewEvent::Failed {
                url: "https://example.com/".into(),
                description: "ERR_CONNECTION_REFUSED".into(),
            },
        );
        assert!(matches!(
            &nav(&state).nav,
            NavStatus::LoadFailed { description, download: None, .. } if description == "ERR_CONNECTION_REFUSED"
        ));
        // Reload asks for the failed address again.
        state.browser_reload(&id);
        assert!(
            view.calls()
                .iter()
                .any(|c| c == "load https://example.com/")
        );
        assert!(nav(&state).nav.is_loading());
        state.apply_event(
            &id,
            ViewEvent::Download {
                url: "https://example.com/r.pdf".into(),
                file_name: "r.pdf".into(),
                saved_to: "C:\\d\\r.pdf".into(),
            },
        );
        assert!(matches!(
            &nav(&state).nav,
            NavStatus::LoadFailed { download: Some(d), .. } if d.file_name == "r.pdf"
        ));
        // A shortcut the page hands over comes back for the caller to run.
        assert_eq!(
            state
                .apply_event(&id, ViewEvent::Key("mod+l".into()))
                .as_deref(),
            Some("mod+l")
        );
    }

    #[test]
    fn a_page_shows_only_in_clear_airspace_of_its_own_tab() {
        let mut state = state();
        let (id, _) = state
            .open_tab_core(Some("https://example.com/"))
            .expect("opens");
        let view = fake(&state).view(0).expect("view");
        state.browser_layout(&id, [500.0, 60.0, 300.0, 200.0], 1.5);
        assert_eq!(view.bounds.get().width, 300.0);
        let frame = |state: &AppState, modal: bool, rect: Option<[f32; 4]>| {
            state.browser.begin_frame([1000.0, 800.0]);
            state.browser.mark_shown(&id);
            if let Some(rect) = rect {
                let mut roots = vec![rune::el()];
                state.browser.track(&mut roots, 0, "menu", modal);
                state
                    .browser
                    .overlay_rects
                    .borrow_mut()
                    .insert("menu#0".into(), rect);
            }
            state.browser_sync_visibility();
        };
        frame(&state, false, None);
        assert!(view.visible.get());
        // A menu over the sidebar does not reach the page.
        frame(&state, false, Some([10.0, 100.0, 200.0, 150.0]));
        assert!(view.visible.get());
        // One that does, hides it.
        frame(&state, false, Some([450.0, 100.0, 200.0, 150.0]));
        assert!(!view.visible.get());
        // A dialog always does.
        frame(&state, true, Some([0.0, 0.0, 1.0, 1.0]));
        assert!(!view.visible.get());
        // Another tab is active, so no placeholder is shown.
        state.browser.begin_frame([1000.0, 800.0]);
        state.browser_sync_visibility();
        assert!(!view.visible.get());
        frame(&state, false, None);
        assert!(view.visible.get());
    }

    #[test]
    fn overlays_hide_a_page_only_where_they_overlap_it() {
        let page = [500.0, 60.0, 300.0, 200.0];
        let entry = |id: &str, modal, count| OverlayEntry {
            id: id.to_owned(),
            modal,
            count,
        };
        let blocks = |entries: &[OverlayEntry], rects: &[(&str, [f32; 4])]| {
            overlays_block_page(page, [1000.0, 800.0], entries, &|id, i| {
                let key = format!("{id}#{i}");
                rects.iter().find(|(k, _)| *k == key).map(|(_, r)| *r)
            })
        };
        assert!(!blocks(&[], &[]));
        // A modal covers the window whatever it measures.
        assert!(blocks(&[entry("dialog", true, 2)], &[]));
        // A popover beside the page, one on it, one touching its edge only.
        let menu = [entry("menu", false, 1)];
        assert!(!blocks(&menu, &[("menu#0", [20.0, 20.0, 100.0, 100.0])]));
        assert!(blocks(&menu, &[("menu#0", [700.0, 200.0, 200.0, 100.0])]));
        assert!(!blocks(&menu, &[("menu#0", [800.0, 60.0, 100.0, 100.0])]));
        // Its full-window dismiss layer does not count; the surface beside it decides.
        let pair = [entry("popover", false, 2)];
        let whole = [0.0, 0.0, 1000.0, 800.0];
        assert!(!blocks(
            &pair,
            &[
                ("popover#0", whole),
                ("popover#1", [20.0, 20.0, 50.0, 50.0])
            ]
        ));
        assert!(blocks(
            &pair,
            &[
                ("popover#0", whole),
                ("popover#1", [600.0, 100.0, 50.0, 50.0])
            ]
        ));
        // Not measured yet counts as covering.
        assert!(blocks(&menu, &[]));
    }

    #[test]
    fn the_preview_has_focus_only_when_the_page_or_its_controls_do() {
        // Idle chat, page not focused: Ctrl+R must not refresh the page.
        assert!(!preview_has_focus(true, false, ""));
        assert!(!preview_has_focus(true, false, "composer"));
        assert!(!preview_has_focus(true, false, "terminal-input"));
        // The page, the address bar or a toolbar button.
        assert!(preview_has_focus(true, true, ""));
        assert!(preview_has_focus(true, false, "browser-address-input"));
        assert!(preview_has_focus(true, false, "browser-back"));
        // Not while another tab or no tab shows.
        assert!(!preview_has_focus(false, true, "browser-address-input"));
    }

    #[test]
    fn the_page_script_says_when_it_has_the_keyboard() {
        let mut state = state();
        let (id, _) = state
            .open_tab_core(Some("https://example.com/"))
            .expect("opens");
        state.show_tab(Tab::Browser(id.clone()));
        assert!(!state.preview_focus_context(""));
        state.apply_event(&id, ViewEvent::Focus(true));
        assert!(state.preview_focus_context(""));
        // A press in Ochre's own window takes the keyboard back.
        state.browser.pages[&id].visible.set(true);
        state.browser_focus_parent();
        assert!(!state.preview_focus_context(""));
    }

    #[test]
    fn the_preview_keys_run_the_preview_commands() {
        let state = state();
        let kb = state.client.keybindings();
        let focused = |name: &str| name == "previewFocus";
        let command = |combo| combo_command(&kb.rules, combo, &focused);
        assert_eq!(command("mod+shift+j").as_deref(), Some("preview.toggle"));
        assert_eq!(command("mod+r").as_deref(), Some("preview.refresh"));
        assert_eq!(command("mod+l").as_deref(), Some("preview.focusUrl"));
        assert_eq!(command("mod+=").as_deref(), Some("preview.zoomIn"));
        assert_eq!(command("mod++").as_deref(), Some("preview.zoomIn"));
        assert_eq!(command("mod+-").as_deref(), Some("preview.zoomOut"));
        assert_eq!(command("mod+0").as_deref(), Some("preview.resetZoom"));
        assert_eq!(command("mod+f").as_deref(), Some("preview.find"));
        // A page can say any key was pressed; it runs nothing but the window's own commands.
        assert!(page_may_run("preview.refresh") && page_may_run("chat.new"));
        for command in ["script.deploy.run", "composer.send", "thread.archive"] {
            assert!(!page_may_run(command), "{command}");
        }
        // Refresh and focus-URL belong to the preview only while it has the keyboard.
        assert_eq!(combo_command(&kb.rules, "mod+r", &|_| false), None);
        let combos = state.forwarded_combos();
        for wanted in ["mod+l", "mod+r", "mod+shift+j"] {
            assert!(combos.iter().any(|c| c == wanted), "{wanted} in {combos:?}");
        }
    }

    #[test]
    fn at_most_six_pages_stay_alive() {
        let mut state = state();
        let ids: Vec<String> = (0..8)
            .map(|i| {
                state
                    .open_tab_core(Some(&format!("localhost:{}", 3000 + i)))
                    .expect("opens")
                    .0
            })
            .collect();
        assert_eq!(state.browser.pages.len(), MAX_LIVE_PAGES);
        // The newest stay; the registry still has every tab to bring one back from.
        assert!(state.browser.has_page(&ids[7]));
        assert_eq!(state.browser.tabs.len(), 8);
    }

    #[test]
    fn zoom_appearance_and_size_reach_the_page() {
        use crate::browser_tools::ZoomChange;
        use ochre_wire::preview::Viewport;
        let mut state = state();
        let (id, _) = state
            .open_tab_core(Some("https://example.com/"))
            .expect("opens");
        let view = fake(&state).view(0).expect("view");
        let tab = |s: &AppState| s.browser.tab(&id).expect("tab").clone();
        state.browser_zoom(&id, ZoomChange::In);
        assert_eq!(tab(&state).zoom, 1.1);
        assert!(view.calls().contains(&"zoom 1.1".to_owned()));
        state.browser_zoom(&id, ZoomChange::Reset);
        assert_eq!(tab(&state).zoom, 1.0);
        state.browser_set_appearance(&id, "dark");
        assert_eq!(tab(&state).appearance, "dark");
        assert!(view.calls().contains(&"scheme dark".to_owned()));
        state.browser_set_appearance(&id, "system");
        assert!(view.calls().contains(&"scheme ".to_owned()));
        // A device size: the page is told the CSS size and sits centered in its area.
        state.browser_area(&id, [0.0, 100.0, 600.0, 800.0], 1.0);
        assert_eq!(view.bounds.get().width, 600.0);
        state.browser_set_viewport(&id, Viewport::freeform(375, 667));
        assert!(
            view.calls()
                .contains(&"device Some((375, 667, 1.0))".to_owned())
        );
        assert_eq!(view.bounds.get().width, 375.0);
        state.browser_rotate(&id);
        assert!(
            view.calls()
                .contains(&"device Some((667, 375, 0.87))".to_owned())
                || view
                    .calls()
                    .iter()
                    .any(|c| c.starts_with("device Some((667, 375,"))
        );
        state.browser_set_viewport(&id, Viewport::Fill);
        assert!(view.calls().contains(&"device None".to_owned()));
        assert_eq!(view.bounds.get().width, 600.0);
        // The toolbar shows for a device size, or when asked for.
        assert!(!state.device_toolbar_shown(&tab(&state)));
        state.browser_toggle_device_toolbar(&id);
        assert!(state.device_toolbar_shown(&tab(&state)));
        state.browser_toggle_device_toolbar(&id);
        assert!(!state.device_toolbar_shown(&tab(&state)));
    }

    #[test]
    fn find_runs_in_the_page_and_shows_its_count() {
        let mut state = state();
        let (id, _) = state
            .open_tab_core(Some("https://example.com/"))
            .expect("opens");
        let view = fake(&state).view(0).expect("view");
        let mut edit = rune::TextEdit::default();
        edit.replace_text("fake");
        state.browser.tools.finds.insert(
            id.clone(),
            crate::browser_tools::Find {
                edit,
                active: 0,
                matches: 0,
                searched: false,
            },
        );
        state.browser_find_run(&id, true, true);
        assert!(
            view.calls()
                .contains(&"find fake forward=true new=true".to_owned())
        );
        state.apply_event(
            &id,
            ViewEvent::FindResult {
                active: 2,
                matches: 5,
            },
        );
        let find = &state.browser.tools.finds[&id];
        assert_eq!((find.active, find.matches, find.searched), (2, 5, true));
        state.browser_find_run(&id, false, false);
        assert!(
            view.calls()
                .contains(&"find fake forward=false new=false".to_owned())
        );
        state.browser_find_close(&id);
        assert!(!state.browser.tools.finds.contains_key(&id));
        assert!(view.calls().contains(&"stop find".to_owned()));
    }

    #[test]
    fn a_sign_in_prompt_is_answered_by_the_person_or_dismissed_by_an_agent() {
        let mut state = state();
        let (id, _) = state
            .open_tab_core(Some("https://example.com/"))
            .expect("opens");
        let view = fake(&state).view(0).expect("view");
        state.browser_auth_asked(&id, 7, "http://a.test:8080", "Staging");
        let pending = state.agent_pending_auth(&id);
        assert_eq!(
            pending["message"],
            "http://a.test:8080 asks you to sign in. It says: Staging"
        );
        // A second request waits for nothing: only one prompt is answered at a time.
        state.browser_auth_asked(&id, 8, "http://a.test:8080", "");
        assert!(view.calls().contains(&"auth 8 cancel".to_owned()));
        let prompt = state.browser.tools.auth.get_mut(&id).expect("prompt");
        prompt.set_credentials("bob", "pw");
        state.browser_auth_answer(&id, true);
        assert!(view.calls().contains(&"auth 7 bob:pw".to_owned()));
        assert!(state.browser.tools.auth.is_empty());
        // An agent can only dismiss, with the id it read.
        state.browser_auth_asked(&id, 9, "http://a.test:8080", "");
        assert_eq!(
            state.agent_pending_auth(&id)["message"],
            "http://a.test:8080 asks you to sign in."
        );
        assert!(state.agent_dismiss_auth(&id, "stale").is_err());
        let current = state.agent_pending_auth(&id)["authChallengeId"]
            .as_str()
            .expect("id")
            .to_owned();
        state.agent_dismiss_auth(&id, &current).expect("dismissed");
        assert!(view.calls().contains(&"auth 9 cancel".to_owned()));
        // A new navigation ends a pending one.
        state.browser_auth_asked(&id, 10, "http://a.test:8080", "");
        state.browser_auth_dropped(&id);
        assert!(state.browser.tools.auth.is_empty());
    }

    #[test]
    fn viewport_rails_resize_the_page_and_a_locked_ratio_holds() {
        use ochre_wire::preview::{ResizeDirection, Viewport};
        let mut state = state();
        let (id, _) = state
            .open_tab_core(Some("https://example.com/"))
            .expect("opens");
        state.browser_set_viewport(&id, Viewport::freeform(400, 800));
        state
            .browser
            .tools
            .areas
            .insert(id.clone(), ([0.0, 0.0, 1000.0, 1000.0], 1.0));
        let size = |state: &AppState| state.browser.tab(&id).and_then(|t| t.viewport.size());
        state.viewport_rail_gesture(&id, ResizeDirection::East, rune::Phase::Down, 0.0, 0.0);
        // The page is centered, so its edge moves twice as far as the pointer.
        state.viewport_rail_gesture(&id, ResizeDirection::East, rune::Phase::Move, 50.0, 0.0);
        assert_eq!(size(&state), Some((500, 800)));
        state.viewport_rail_gesture(&id, ResizeDirection::East, rune::Phase::Up, 50.0, 0.0);
        assert!(state.browser.tools.rail.is_none());
        // Locking keeps the present ratio, and a typed width brings its height.
        state.browser_toggle_aspect(&id);
        assert!(state.browser.tools.aspect.contains_key(&id));
        state.browser.tools.width.replace_text("250");
        // The other field follows as the digits come, before anything is committed.
        state.device_field_typed(&id, true);
        assert_eq!(state.browser.tools.height.text, "400");
        assert_eq!(size(&state), Some((500, 800)));
        state.commit_device_fields(&id);
        assert_eq!(size(&state), Some((250, 400)));
        // Rotating turns the ratio with the page.
        state.browser_rotate(&id);
        assert_eq!(size(&state), Some((400, 250)));
        let ratio = state.browser.tools.aspect[&id];
        assert!((ratio - 1.6).abs() < 1e-9);
        state.browser_toggle_aspect(&id);
        assert!(state.browser.tools.aspect.is_empty());
    }

    /// T3 #62960.
    #[test]
    fn locking_or_rotating_keeps_a_typed_viewport_size() {
        use ochre_wire::preview::Viewport;
        let mut state = state();
        let (id, _) = state
            .open_tab_core(Some("https://example.com/"))
            .expect("opens");
        state.browser_set_viewport(&id, Viewport::freeform(400, 800));
        let size = |state: &AppState| state.browser.tab(&id).and_then(|t| t.viewport.size());
        state.browser.tools.width.replace_text("600");
        state.browser.tools.height.replace_text("300");
        state.browser_toggle_aspect(&id);
        assert_eq!(size(&state), Some((600, 300)));
        assert_eq!(state.browser.tools.aspect.get(&id), Some(&2.0));
        // Unlocking leaves whatever is typed alone.
        state.browser.tools.width.replace_text("700");
        state.browser_toggle_aspect(&id);
        assert_eq!(size(&state), Some((600, 300)));
        state.browser.tools.width.replace_text("500");
        state.browser.tools.height.replace_text("250");
        state.browser_rotate(&id);
        assert_eq!(size(&state), Some((250, 500)));
        // A size outside the limits is not applied.
        state.browser.tools.width.replace_text("1");
        state.browser_toggle_aspect(&id);
        assert_eq!(size(&state), Some((250, 500)));
        assert_eq!(state.browser.tools.aspect.get(&id), Some(&0.5));
    }

    #[test]
    fn a_tab_floats_out_of_the_panel_and_comes_back() {
        let mut state = state();
        let (id, _) = state
            .open_tab_core(Some("https://example.com/"))
            .expect("opens");
        state.browser_float(&id);
        assert!(state.files.tabs.is_empty());
        assert!(!state.right_panel_open());
        // The registry still has it; a refresh does not put it back in the panel.
        state.browser.seen_revision = u64::MAX;
        state.browser_refresh_tabs();
        assert!(state.files.tabs.is_empty());
        assert!(state.browser.has_page(&id));
        state.browser_unfloat(&id);
        assert_eq!(state.files.tabs, vec![Tab::Browser(id.clone())]);
        assert!(state.browser.tools.float.is_none());
        state.browser_float(&id);
        state.browser_close_float(&id);
        assert!(!state.browser.has_page(&id));
        assert!(state.browser.tabs.is_empty());
    }

    #[test]
    fn closing_the_panel_floats_the_browser_tab_when_asked_to() {
        let mut state = state();
        let (id, _) = state
            .open_tab_core(Some("https://example.com/"))
            .expect("opens");
        state.settings.browser.auto_show_floating_preview = false;
        state.hide_right_panel();
        assert!(state.browser.tools.float.is_none());
        state.files.hidden = false;
        state.settings.browser.auto_show_floating_preview = true;
        state.hide_right_panel();
        assert_eq!(
            state.browser.tools.float.as_ref().map(|f| f.tab.clone()),
            Some(id)
        );
    }

    #[test]
    fn an_agent_opens_a_tab_in_its_thread_and_the_page_floats() {
        let mut state = state();
        let thread = ThreadId::from("thread-a");
        let id = state
            .agent_open(&thread, Some("http://localhost:3000/"), true, "default")
            .expect("opens");
        assert!(state.browser.has_page(&id));
        assert_eq!(
            fake(&state).view(0).expect("view").calls(),
            vec!["load http://localhost:3000/", "muted true"]
        );
        // Settings > Browser floats what an agent opens; the panel does not take it too.
        assert_eq!(
            state.browser.tools.float.as_ref().map(|f| f.tab.clone()),
            Some(id.clone())
        );
        assert!(!state.files.tabs.contains(&Tab::Browser(id.clone())));
        // A tab opened for the background floats nothing.
        let quiet = state
            .agent_open(&thread, Some("http://localhost:3001/"), false, "default")
            .expect("opens");
        assert_eq!(
            state.browser.tools.float.as_ref().map(|f| f.tab.clone()),
            Some(id)
        );
        assert!(state.browser.has_page(&quiet));
    }

    #[test]
    fn protocol_calls_reach_the_page_and_its_events_come_back() {
        let mut state = state();
        state.browser_factory();
        let fake = fake(&state);
        *fake.cdp.borrow_mut() = Some(Rc::new(|method, params, _| {
            Ok(serde_json::json!({ "method": method, "params": params }))
        }));
        let thread = ThreadId::from("thread-a");
        let id = state
            .agent_open(&thread, Some("http://localhost:3000/"), false, "default")
            .expect("opens");
        let link = state.agent_attach(&thread, &id).expect("attached");
        let mut events = link.events();
        // The domains the tools read are turned on when the page is attached.
        let view = fake.view(0).expect("view");
        let calls = view.calls();
        for domain in [
            "Page.enable",
            "Runtime.enable",
            "Network.enable",
            "Log.enable",
        ] {
            assert!(
                calls
                    .iter()
                    .any(|c| c.starts_with(&format!("cdp {domain}"))),
                "{domain}"
            );
        }
        // A command is answered by the page.
        let (reply, mut answer) = tokio::sync::oneshot::channel();
        state.agent_cdp(
            &thread,
            &id,
            "Runtime.evaluate",
            serde_json::json!({"expression": "1 + 1"}),
            None,
            reply,
        );
        assert_eq!(
            answer.try_recv().expect("answered").expect("ok")["method"],
            "Runtime.evaluate"
        );
        // An event the page raises reaches the tools.
        view.raise(
            "Page.javascriptDialogOpening",
            serde_json::json!({"message": "hi"}),
        );
        let event = events.try_recv().expect("event");
        assert_eq!(event.method, "Page.javascriptDialogOpening");
        assert_eq!(event.params["message"], "hi");
    }

    #[test]
    fn a_page_the_window_let_go_of_is_made_again_for_a_call() {
        let mut state = state();
        state.browser_factory();
        let fake = fake(&state);
        *fake.cdp.borrow_mut() = Some(Rc::new(|_, _, _| Ok(serde_json::json!({}))));
        let thread = ThreadId::from("thread-a");
        let id = state
            .agent_open(&thread, Some("http://localhost:3000/"), false, "default")
            .expect("opens");
        state.agent_attach(&thread, &id).expect("attached");
        state.browser.pages.remove(&id);
        let (reply, mut answer) = tokio::sync::oneshot::channel();
        state.agent_cdp(
            &thread,
            &id,
            "Page.reload",
            serde_json::json!({}),
            None,
            reply,
        );
        assert!(answer.try_recv().expect("answered").is_ok());
        assert!(state.browser.has_page(&id));
        assert!(
            state.browser.pages[&id].agent_subscribed,
            "events follow the new page"
        );
        // A call for a tab that no longer exists fails instead of hanging.
        state.client.preview_close(&thread, Some(&id));
        state.browser.pages.remove(&id);
        let (reply, mut answer) = tokio::sync::oneshot::channel();
        state.agent_cdp(
            &thread,
            &id,
            "Page.reload",
            serde_json::json!({}),
            None,
            reply,
        );
        assert!(answer.try_recv().expect("answered").is_err());
    }

    #[test]
    fn agent_navigation_and_closing_follow_the_tabs_thread() {
        let mut state = state();
        let thread = ThreadId::from("thread-b");
        let id = state
            .agent_open(&thread, Some("http://localhost:3000/"), false, "default")
            .expect("opens");
        state
            .agent_navigate(&thread, &id, "http://localhost:3000/next")
            .expect("navigates");
        let view = fake(&state).view(0).expect("view");
        assert!(
            view.calls()
                .contains(&"load http://localhost:3000/next".to_owned())
        );
        assert!(matches!(
            state.client.preview_tabs(&thread)[0].nav,
            NavStatus::Loading { .. }
        ));
        state.client.preview_close(&thread, Some(&id));
        state.browser_refresh_tabs();
        assert!(!state.browser.has_page(&id));
    }

    /// A submitted annotation as the overlay returns it: one element, a region and a style
    /// change, its crop rect, and the pixel ratio of the capture.
    fn submitted(submission: &str) -> serde_json::Value {
        let element = serde_json::json!({
            "pageUrl": "http://localhost:3000/", "pageTitle": "App", "tagName": "button",
            "selector": "#go", "htmlPreview": "<button id=\"go\">Go</button>",
            "componentName": null, "source": null, "stack": [], "styles": "color: red;",
            "pickedAt": "now"
        });
        serde_json::json!({
            "status": "submitted",
            "annotation": {
                "id": "annotation_t_1", "pageUrl": "http://localhost:3000/", "pageTitle": "App",
                "comment": "Make it bigger",
                "elements": [{"id": "element_t_2", "element": element,
                              "rect": {"x": 10, "y": 10, "width": 80, "height": 24}}],
                "regions": [{"id": "region_t_3", "rect": {"x": 100, "y": 10, "width": 40, "height": 40}}],
                "strokes": [],
                "styleChanges": [{"targetId": "element_t_2", "selector": "#go", "property": "font-size",
                                   "previousValue": "16px", "value": "24px"}],
                "screenshot": null, "createdAt": "now"
            },
            "cropRect": {"x": -10, "y": -10, "width": 160, "height": 80},
            "submission": submission,
            "devicePixelRatio": 1
        })
    }

    fn capture_png() -> String {
        use base64::Engine;
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(300, 200, image::Rgba([240, 235, 225, 255]))
            .write_to(&mut out, image::ImageFormat::Png)
            .expect("png");
        base64::engine::general_purpose::STANDARD.encode(out.into_inner())
    }

    /// Opens a loaded tab and starts an annotation on it; returns the tab and its session.
    fn annotating(state: &mut AppState) -> (String, u64) {
        let (id, _) = state
            .open_tab_core(Some("http://localhost:3000/"))
            .expect("opens");
        state.apply_event(&id, ViewEvent::Loaded("http://localhost:3000/".into()));
        state.annotate_toggle(&id);
        let seq = state.browser.tools.annotate.as_ref().expect("running").seq;
        (id, seq)
    }

    #[test]
    fn an_annotation_runs_the_overlay_and_lands_in_the_composer() {
        use crate::browser_annotate::Step;
        let mut state = state();
        state.browser_factory();
        let (id, seq) = annotating(&mut state);
        let view = fake(&state).view(0).expect("view");
        let calls = || view.calls();
        // The page gets the keyboard and its own world; the frame is asked for.
        assert!(calls().contains(&"focus".to_owned()));
        assert!(
            calls()
                .iter()
                .any(|c| c.contains("ochre.annotate.pageWorld"))
        );
        assert!(
            calls()
                .iter()
                .any(|c| c.starts_with("cdp Page.getFrameTree"))
        );
        assert!(state.browser.tools.annotating(&id));
        // An answer for an older annotation changes nothing.
        assert!(!state.annotate_advance(&id, seq + 1, Step::Frame(Ok(serde_json::json!({})))));
        let frame = serde_json::json!({"frameTree": {"frame": {"id": "F1"}}});
        state.annotate_advance(&id, seq, Step::Frame(Ok(frame)));
        assert!(calls().iter().any(|c| {
            c.starts_with("cdp Page.createIsolatedWorld")
                && c.contains("\"frameId\":\"F1\"")
                && c.contains("ochre-annotate")
        }));
        state.annotate_advance(
            &id,
            seq,
            Step::World(Ok(serde_json::json!({"executionContextId": 7}))),
        );
        let start = calls()
            .into_iter()
            .find(|c| c.starts_with("cdp Runtime.evaluate") && c.contains("\"contextId\":7"))
            .expect("overlay started in its world");
        assert!(
            start.contains("\"awaitPromise\":true") && start.contains("data-ochre-annotation-ui")
        );
        // Submitted: the viewport is captured next.
        state.annotate_advance(&id, seq, Step::Result(Ok(submitted("attach"))));
        assert!(
            calls()
                .iter()
                .any(|c| c.starts_with("cdp Page.captureScreenshot"))
        );
        assert!(
            state.browser.tools.annotating(&id),
            "the overlay stays up for the capture"
        );
        let attached = state.annotate_advance(
            &id,
            seq,
            Step::Screenshot(Ok(serde_json::json!({"data": capture_png()}))),
        );
        assert!(attached);
        assert!(!state.browser.tools.annotating(&id));
        // Taken down in its world, and the page's own world let go.
        assert!(calls().iter().any(
            |c| c.contains("\"contextId\":7") && c.contains("__ochreAnnotateControl?.finish()")
        ));
        // The composer holds the chip, and the crop as an image.
        let pills: Vec<String> = state
            .cs()
            .edit
            .pills()
            .map(|(_, id)| id.to_owned())
            .collect();
        assert_eq!(pills.len(), 1);
        assert!(pills[0].starts_with(
            "<context kind=\"preview-annotation\" id=\"preview-annotation_annotation_t_1\">"
        ));
        assert!(pills[0].contains("screenshot: ref=preview-annotation-annotation_t_1.png"));
        assert!(state.cs().edit.text.contains("Make it bigger"));
        let pending = &state.cs().pending;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].name, "preview-annotation-annotation_t_1.png");
        assert!(pending[0].image());
        // The 160x80 crop rect starts above and left of the capture: clipped to its corner.
        let saved = state.platform.attachments_dir().join(&pending[0].file);
        let crop = image::open(saved).expect("png");
        assert_eq!((crop.width(), crop.height()), (150, 70));
        assert!(state.toasts.is_empty());
    }

    #[test]
    fn an_annotation_without_a_screenshot_is_kept_and_says_so() {
        use crate::browser_annotate::Step;
        let mut state = state();
        state.browser_factory();
        let (id, seq) = annotating(&mut state);
        state.annotate_advance(&id, seq, Step::Result(Ok(submitted("attach"))));
        // The capture failed.
        assert!(state.annotate_advance(&id, seq, Step::Screenshot(Err("gone".into()))));
        assert!(state.cs().pending.is_empty());
        let pill = state
            .cs()
            .edit
            .pills()
            .next()
            .map(|(_, id)| id.to_owned())
            .expect("chip");
        assert!(!pill.contains("screenshot: ref="));
        let toast = state.toasts.last().expect("toast");
        assert_eq!(toast.title, "Could not capture the picked element");
        assert_eq!(
            toast.description.as_deref(),
            Some("The annotation was kept without the screenshot.")
        );
        assert!(toast.error);
    }

    #[test]
    fn cancelling_takes_the_overlay_down_and_a_navigation_just_ends_it() {
        use crate::browser_annotate::Step;
        let mut state = state();
        state.browser_factory();
        let (id, seq) = annotating(&mut state);
        let view = fake(&state).view(0).expect("view");
        state.annotate_advance(
            &id,
            seq,
            Step::Frame(Ok(
                serde_json::json!({"frameTree": {"frame": {"id": "F1"}}}),
            )),
        );
        state.annotate_advance(
            &id,
            seq,
            Step::World(Ok(serde_json::json!({"executionContextId": 9}))),
        );
        // The button again is Esc: the overlay is cancelled in its world.
        state.annotate_toggle(&id);
        assert!(!state.browser.tools.annotating(&id));
        assert!(view.calls().iter().any(
            |c| c.contains("\"contextId\":9") && c.contains("__ochreAnnotateControl?.cancel()")
        ));
        // The settled promise of the cancelled overlay changes nothing.
        assert!(!state.annotate_advance(
            &id,
            seq,
            Step::Result(Ok(serde_json::json!({"status": "cancelled"})))
        ));
        assert!(state.cs().edit.pills().next().is_none());
        // A navigation drops the annotation with its document.
        state.annotate_toggle(&id);
        assert!(state.browser.tools.annotating(&id));
        state.annotate_dropped(&id);
        assert!(!state.browser.tools.annotating(&id));
        // A pick the overlay could not finish (its world was destroyed) ends it too.
        state.annotate_toggle(&id);
        let seq = state.browser.tools.annotate.as_ref().expect("running").seq;
        state.annotate_advance(&id, seq, Step::Result(Err("destroyed".into())));
        assert!(!state.browser.tools.annotating(&id));
    }

    #[test]
    fn the_button_is_off_until_the_page_has_rendered() {
        let mut state = state();
        state.browser_factory();
        let (id, _) = state
            .open_tab_core(Some("https://example.com/"))
            .expect("opens");
        let tab = |s: &AppState| s.browser.tab(&id).expect("tab").clone();
        state.apply_event(&id, ViewEvent::Loaded("https://example.com/".into()));
        assert!(state.annotate_available(&tab(&state)));
        state.apply_event(
            &id,
            ViewEvent::Failed {
                url: "https://example.com/".into(),
                description: "ERR_CONNECTION_REFUSED".into(),
            },
        );
        assert!(!state.annotate_available(&tab(&state)));
    }
}
