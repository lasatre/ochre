//! What T3's Browser tab does beyond loading pages: the More menu (`PreviewMoreMenu.tsx`), zoom,
//! appearance, find in page (`PreviewFindBar.tsx`) and the device toolbar with its viewport
//! (`BrowserDeviceToolbar.tsx`, `browserViewportLayout.ts`).

use std::collections::{HashMap, HashSet};

use ochre_engine::preview::{
    NavStatus, PreviewTab, VIEWPORT_RESIZE_RAIL, Viewport, emulated_color_scheme, next_zoom_level,
    viewport_layout,
};
use ochre_i18n::{jsx, t};
use ochre_webview::Bounds;
use rune::{PopupItem, PopupMenu, TextEdit, Tx};

use crate::app::AppState;
use crate::files::Tab;

/// One tab's find bar.
pub(crate) struct Find {
    pub(crate) edit: TextEdit,
    pub(crate) active: u32,
    pub(crate) matches: u32,
    /// A result has come for the query.
    pub(crate) searched: bool,
}

#[derive(Default)]
pub(crate) struct BrowserTools {
    pub(crate) finds: HashMap<String, Find>,
    /// Tabs whose page waits for an HTTP sign-in.
    pub(crate) auth: HashMap<String, Box<crate::browser_auth::AuthPrompt>>,
    /// Tabs whose device toolbar was opened on a responsive viewport.
    pub(crate) device_toolbar: HashSet<String>,
    /// Where each tab's placeholder is, and the display scale.
    pub(crate) areas: HashMap<String, ([f32; 4], f32)>,
    /// The device size each page was last told.
    pub(crate) emulated: HashMap<String, Option<(u32, u32, f32)>>,
    pub(crate) width: TextEdit,
    pub(crate) height: TextEdit,
    pub(crate) preset_open: bool,
    /// The tab floating over the chat, if any.
    pub(crate) float: Option<crate::browser_float::Float>,
    /// The Settings select that is open.
    pub(crate) select_open: Option<&'static str>,
    /// The custom search engine's template field.
    pub(crate) custom_url: TextEdit,
    /// Settings > Browser profiles.
    pub(crate) profiles: Box<crate::browser_profiles::ProfilesUi>,
    /// Tabs whose page is in a window of its own.
    pub(crate) popouts: HashMap<String, std::rc::Rc<crate::browser_popout::Popout>>,
    /// Which tab the width and height fields show.
    pub(crate) fields_for: Option<(String, Viewport)>,
    /// The Annotate tool's running annotation, and how many have started.
    pub(crate) annotate: Option<Box<crate::browser_annotate::Annotate>>,
    pub(crate) annotate_seq: u64,
    /// The camera button's captures in flight.
    pub(crate) capture: crate::browser_capture::Capture,
    #[cfg(debug_assertions)]
    pub(crate) debug_annotate: Option<Box<crate::browser_annotate::DebugScript>>,
    #[cfg(debug_assertions)]
    pub(crate) debug_annotate_started: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ZoomChange {
    In,
    Out,
    Reset,
}

/// Where a page goes in the area its placeholder was given, and the device size to tell it (CSS
/// size and the scale it is shown at): the whole area for a responsive tab, a centered, shrunk
/// viewport between the rails for a device.
pub(crate) fn page_bounds(
    area: [f32; 4],
    viewport: &Viewport,
    zoom: f64,
) -> (Bounds, Option<(u32, u32, f32)>) {
    let Some((w, h)) = viewport.size() else {
        return (
            Bounds {
                x: area[0],
                y: area[1],
                width: area[2],
                height: area[3],
            },
            None,
        );
    };
    let rail = VIEWPORT_RESIZE_RAIL;
    let layout = viewport_layout(
        ((area[2] - rail * 2.0).max(1.0), (area[3] - rail).max(1.0)),
        viewport,
        zoom,
    );
    (
        Bounds {
            x: area[0] + rail + layout.x,
            y: area[1] + layout.y,
            width: layout.width,
            height: layout.height,
        },
        Some((w, h, layout.scale)),
    )
}

impl BrowserTools {
    /// A new page has not been told a device yet.
    pub(crate) fn forget_emulation(&mut self, tab: &str) {
        self.emulated.remove(tab);
    }
}

impl AppState {
    /// Whether the device toolbar shows for the tab: asked for, or a device size is set.
    pub(crate) fn device_toolbar_shown(&self, tab: &PreviewTab) -> bool {
        self.browser.tools.device_toolbar.contains(&tab.tab_id) || tab.viewport != Viewport::Fill
    }

    /// The tab's placeholder was laid out at `rect`: puts the page in it.
    pub(crate) fn browser_area(&mut self, tab: &str, rect: [f32; 4], scale: f32) {
        self.browser
            .tools
            .areas
            .insert(tab.to_owned(), (rect, scale));
        self.relayout(tab);
    }

    /// Places the page for the tab's zoom and size; tells it the device it emulates.
    pub(crate) fn relayout(&mut self, tab: &str) {
        let Some((area, scale)) = self.browser.tools.areas.get(tab).copied() else {
            return;
        };
        let Some(current) = self.browser.tab(tab) else {
            return;
        };
        let zoom = current.zoom;
        let (bounds, device) = page_bounds(area, &current.viewport, zoom);
        // The browser's override counts pixels before the page zoom, so the page sees the CSS size.
        let device = device.map(|(w, h, s)| {
            (
                (f64::from(w) * zoom).round() as u32,
                (f64::from(h) * zoom).round() as u32,
                s,
            )
        });
        #[cfg(debug_assertions)]
        if std::env::var_os("OCHRE_DEBUG_BROWSER_LOG").is_some() {
            eprintln!(
                "browser relayout {tab} area={area:?} zoom={zoom} bounds={bounds:?} device={device:?}"
            );
        }
        self.browser.set_page_bounds(tab, bounds, scale);
        if self.browser.tools.emulated.get(tab) != Some(&device)
            && let Some(page) = self.browser.pages.get(tab)
        {
            page.view().set_device(device);
            self.browser.tools.emulated.insert(tab.to_owned(), device);
        }
    }

    fn tab_thread(&self, tab: &str) -> Option<ochre_core::ThreadId> {
        self.browser
            .page_thread(tab)
            .or_else(|| self.selected.clone())
    }

    pub(crate) fn browser_zoom(&mut self, tab: &str, change: ZoomChange) {
        let (Some(thread), Some(current)) = (self.tab_thread(tab), self.browser.tab(tab).cloned())
        else {
            return;
        };
        let zoom = match change {
            ZoomChange::In => next_zoom_level(current.zoom, true),
            ZoomChange::Out => next_zoom_level(current.zoom, false),
            ZoomChange::Reset => 1.0,
        };
        self.ochre.preview_adjust(&thread, tab, |t| t.zoom = zoom);
        if let Some(page) = self.browser.pages.get(tab) {
            page.view().set_zoom(zoom);
        }
        self.browser_refresh_tabs();
        self.relayout(tab);
    }

    pub(crate) fn browser_set_appearance(&mut self, tab: &str, appearance: &str) {
        let Some(thread) = self.tab_thread(tab) else {
            return;
        };
        self.ochre
            .preview_adjust(&thread, tab, |t| t.appearance = appearance.to_owned());
        if let Some(page) = self.browser.pages.get(tab) {
            page.view()
                .set_color_scheme(emulated_color_scheme(appearance));
        }
        self.browser_refresh_tabs();
    }

    pub(crate) fn browser_set_viewport(&mut self, tab: &str, viewport: Viewport) {
        let Some(thread) = self.tab_thread(tab) else {
            return;
        };
        self.ochre
            .preview_adjust(&thread, tab, |t| t.viewport = viewport.clone());
        self.browser_refresh_tabs();
        self.relayout(tab);
    }

    pub(crate) fn browser_hard_reload(&mut self, tab: &str) {
        if let Some(page) = self.browser.pages.get(tab) {
            page.view().hard_reload();
        }
    }

    pub(crate) fn browser_toggle_device_toolbar(&mut self, tab: &str) {
        let Some(current) = self.browser.tab(tab).cloned() else {
            return;
        };
        if self.device_toolbar_shown(&current) {
            self.browser.tools.device_toolbar.remove(tab);
            self.browser_set_viewport(tab, Viewport::Fill);
        } else {
            self.browser.tools.device_toolbar.insert(tab.to_owned());
        }
    }

    /// T3's More menu, as a native menu: it floats above the page.
    pub(crate) fn browser_menu(&mut self, tab: &str, tx: &mut Tx) {
        let Some(current) = self.browser.tab(tab).cloned() else {
            return;
        };
        let live = self.browser.pages.contains_key(tab) && !matches!(current.nav, NavStatus::Idle);
        let toolbar = self.device_toolbar_shown(&current);
        let mut menu = PopupMenu::new()
            .item(PopupItem::new("find", jsx!("Find on page")).enabled(live))
            .item(PopupItem::new("hard-reload", jsx!("Hard reload")).enabled(live))
            .item(PopupItem::new("devtools", jsx!("Open DevTools")).enabled(live))
            .item(
                PopupItem::new(
                    "popout",
                    if self.browser.popped(tab) {
                        t!("Close separate preview window")
                    } else {
                        t!("Open separate preview window")
                    },
                )
                .enabled(live),
            )
            .item(
                PopupItem::new(
                    "device-toolbar",
                    if toolbar {
                        t!("Hide device toolbar")
                    } else {
                        t!("Show device toolbar")
                    },
                )
                .enabled(live),
            )
            .separator()
            .item(PopupItem::new("appearance", jsx!("Appearance")).enabled(false));
        for (id, label) in [
            ("system", t!("System", context = "color scheme")),
            ("light", t!("Light", context = "color scheme")),
            ("dark", t!("Dark", context = "color scheme")),
        ] {
            menu = menu.item(
                PopupItem::new(format!("appearance-{id}"), label)
                    .checked(current.appearance == id)
                    .enabled(live),
            );
        }
        menu = menu
            .separator()
            .item(
                PopupItem::new(
                    "zoom",
                    format!(
                        "{} {}%",
                        jsx!("Zoom"),
                        (current.zoom * 100.0).round() as i64
                    ),
                )
                .enabled(false),
            )
            .item(PopupItem::new("zoom-out", t!("Zoom out")).enabled(live))
            .item(PopupItem::new("zoom-in", t!("Zoom in")).enabled(live))
            .item(PopupItem::new("zoom-reset", t!("Reset zoom")).enabled(live))
            .separator()
            .item(
                PopupItem::new(
                    "profile",
                    t!("Profile: {name}", name = self.tab_profile(&current).name),
                )
                .enabled(false),
            )
            .item(PopupItem::new("clear-cookies", jsx!("Clear cookies")).enabled(live))
            .item(PopupItem::new("clear-cache", jsx!("Clear cache")).enabled(live));
        let tab = tab.to_owned();
        tx.popup_menu(
            menu,
            "browser-menu",
            move |state: &mut AppState, picked, tx: &mut Tx| {
                let Some(id) = picked else {
                    return;
                };
                match id {
                    "find" => state.browser_find_open(&tab, tx),
                    "hard-reload" => state.browser_hard_reload(&tab),
                    "devtools" => {
                        if let Some(page) = state.browser.pages.get(&tab) {
                            page.view().open_devtools();
                        }
                    }
                    "popout" => state.browser_popout_toggle(&tab),
                    "device-toolbar" => state.browser_toggle_device_toolbar(&tab),
                    "zoom-out" => state.browser_zoom(&tab, ZoomChange::Out),
                    "zoom-in" => state.browser_zoom(&tab, ZoomChange::In),
                    "zoom-reset" => state.browser_zoom(&tab, ZoomChange::Reset),
                    "clear-cookies" => {
                        if let Some(page) = state.browser.pages.get(&tab) {
                            page.view().clear_cookies();
                        }
                    }
                    "clear-cache" => {
                        if let Some(page) = state.browser.pages.get(&tab) {
                            page.view().clear_cache();
                        }
                    }
                    other => {
                        if let Some(appearance) = other.strip_prefix("appearance-") {
                            state.browser_set_appearance(&tab, appearance);
                        }
                    }
                }
            },
        );
    }

    // --- find --------------------------------------------------------------------------------

    /// `preview.find`, and the menu's "Find on page".
    pub(crate) fn browser_find_open(&mut self, tab: &str, tx: &mut Tx) {
        if !self.browser.pages.contains_key(tab) {
            self.toast(
                t!("Find on page isn't available for this page"),
                None,
                false,
                ochre_engine::source_control::Cta::None,
            );
            return;
        }
        self.browser
            .tools
            .finds
            .entry(tab.to_owned())
            .or_insert_with(|| Find {
                edit: TextEdit::default(),
                active: 0,
                matches: 0,
                searched: false,
            });
        if let Some(page) = self.browser.pages.get(tab) {
            page.view().focus_parent();
        }
        tx.focus("browser-find-input", false);
        tx.select_all_text("browser-find-input");
    }

    pub(crate) fn browser_find_close(&mut self, tab: &str) {
        if self.browser.tools.finds.remove(tab).is_some()
            && let Some(page) = self.browser.pages.get(tab)
        {
            page.view().stop_find();
            page.focus_page();
        }
    }

    /// Searches for what the bar holds; `new_session` starts over from the top.
    pub(crate) fn browser_find_run(&mut self, tab: &str, forward: bool, new_session: bool) {
        let Some(find) = self.browser.tools.finds.get_mut(tab) else {
            return;
        };
        let text = find.edit.text.clone();
        if text.is_empty() {
            find.active = 0;
            find.matches = 0;
            find.searched = false;
            if let Some(page) = self.browser.pages.get(tab) {
                page.view().stop_find();
            }
            return;
        }
        if let Some(page) = self.browser.pages.get(tab) {
            page.view().find(&text, forward, new_session);
        }
    }

    pub(crate) fn browser_find_result(&mut self, tab: &str, active: u32, matches: u32) {
        if let Some(find) = self.browser.tools.finds.get_mut(tab) {
            find.active = active;
            find.matches = matches;
            find.searched = true;
        }
    }

    // --- commands ----------------------------------------------------------------------------

    fn active_browser_id(&self) -> Option<String> {
        match self.active_tab() {
            Some(Tab::Browser(id)) if self.right_panel_open() => Some(id.clone()),
            _ => None,
        }
    }

    /// `preview.zoomIn`, `zoomOut`, `resetZoom`.
    pub(crate) fn zoom_browser(&mut self, change: ZoomChange) -> bool {
        let Some(id) = self.active_browser_id() else {
            return false;
        };
        self.browser_zoom(&id, change);
        true
    }

    /// `preview.find`.
    pub(crate) fn find_in_browser(&mut self, tx: &mut Tx) -> bool {
        let Some(id) = self.active_browser_id() else {
            return false;
        };
        self.browser_find_open(&id, tx);
        true
    }

    // --- device toolbar ----------------------------------------------------------------------

    /// Keeps the width and height fields on the tab's size unless they are being edited.
    pub(crate) fn sync_device_fields(&mut self, tab: &PreviewTab) {
        let key = Some((tab.tab_id.clone(), tab.viewport.clone()));
        if self.browser.tools.fields_for == key {
            return;
        }
        let (w, h) = tab.viewport.size().unwrap_or((0, 0));
        let tools = &mut self.browser.tools;
        tools
            .width
            .replace_text(&if w == 0 { String::new() } else { w.to_string() });
        tools
            .height
            .replace_text(&if h == 0 { String::new() } else { h.to_string() });
        tools.fields_for = key;
    }

    /// Applies what the width and height fields hold.
    pub(crate) fn commit_device_fields(&mut self, tab: &str) {
        let parse = |edit: &TextEdit| edit.text.trim().parse::<u32>().ok();
        let current = self.browser.tab(tab).and_then(|t| t.viewport.size());
        let width = parse(&self.browser.tools.width).or(current.map(|s| s.0));
        let height = parse(&self.browser.tools.height).or(current.map(|s| s.1));
        if let (Some(w), Some(h)) = (width, height) {
            self.browser.tools.fields_for = None;
            self.browser_set_viewport(tab, Viewport::freeform(w, h));
        }
    }

    pub(crate) fn browser_rotate(&mut self, tab: &str) {
        if let Some(rotated) = self.browser.tab(tab).map(|t| t.viewport.rotated()) {
            self.browser.tools.fields_for = None;
            self.browser_set_viewport(tab, rotated);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_responsive_tab_gets_its_whole_area() {
        let (bounds, device) = page_bounds([10.0, 80.0, 500.0, 400.0], &Viewport::Fill, 1.0);
        assert_eq!(
            (bounds.x, bounds.y, bounds.width, bounds.height),
            (10.0, 80.0, 500.0, 400.0)
        );
        assert_eq!(device, None);
    }

    #[test]
    fn a_device_is_centered_between_the_rails_and_told_its_size() {
        let phone = Viewport::freeform(375, 667);
        // Plenty of room: its own size, centered.
        let (bounds, device) = page_bounds([0.0, 0.0, 600.0, 800.0], &phone, 1.0);
        assert_eq!(device, Some((375, 667, 1.0)));
        assert_eq!((bounds.width, bounds.height), (375.0, 667.0));
        assert_eq!(bounds.x, 10.0 + ((580.0 - 375.0) / 2.0_f32).round());
        // A short area shrinks it, and says so.
        let (bounds, device) = page_bounds([0.0, 0.0, 600.0, 400.0], &phone, 1.0);
        let scale = device.expect("device").2;
        assert!(scale < 1.0 && bounds.height <= 390.0);
    }
}
