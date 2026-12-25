//! What T3's Browser tab does beyond loading pages: the More menu (`PreviewMoreMenu.tsx`), zoom,
//! appearance, find in page (`PreviewFindBar.tsx`) and the device toolbar with its viewport
//! (`BrowserDeviceToolbar.tsx`, `browserViewportLayout.ts`).

use std::collections::{HashMap, HashSet};

use ochre_i18n::{jsx, t};
use ochre_webview::Bounds;
use ochre_wire::preview::{
    NavStatus, PreviewPatch, PreviewTab, ResizeDirection, VIEWPORT_RESIZE_RAIL, Viewport,
    emulated_color_scheme, next_zoom_level, resize_freeform_viewport, resize_viewport_from_rail,
    viewport_layout,
};
use rune::{Drag, Key, KeyEvent, Phase, PopupItem, PopupMenu, TextEdit, Tx};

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

impl RailDrag {
    pub(crate) fn is_for(&self, tab: &str) -> bool {
        self.tab == tab
    }
}

/// A drag of one of the viewport's rails: where it began and what it was given.
pub(crate) struct RailDrag {
    tab: String,
    start: (u32, u32),
    /// The area the page may take, and the scale it was shrunk by, as the drag began.
    available: (f32, f32),
    scale: f32,
}

#[derive(Default)]
pub(crate) struct BrowserTools {
    pub(crate) finds: HashMap<String, Find>,
    /// Tabs whose viewport keeps this width-to-height ratio (T3's "Lock aspect ratio").
    pub(crate) aspect: HashMap<String, f64>,
    /// The appearance the recording colours were last taken from.
    pub(crate) theme_for: Option<Box<(ochre_wire::settings::Appearance, bool)>>,
    /// The viewport rail being dragged.
    pub(crate) rail: Option<Box<RailDrag>>,
    /// Tabs whose page waits for an HTTP sign-in.
    pub(crate) auth: HashMap<String, Box<crate::browser_auth::AuthPrompt>>,
    /// Tabs whose page waits for the answer to a dialog of its own.
    pub(crate) dialogs: HashMap<String, Box<crate::page_surface::WaitingDialog>>,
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
        if self.platform.env("OCHRE_DEBUG_BROWSER_LOG").is_some() {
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
        self.client
            .preview_adjust(&thread, tab, PreviewPatch::zoom(zoom));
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
        self.client
            .preview_adjust(&thread, tab, PreviewPatch::appearance(appearance));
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
        self.client
            .preview_adjust(&thread, tab, PreviewPatch::viewport(viewport.clone()));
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
            .item(PopupItem::new("hard-reload", jsx!("Hard reload")).enabled(live));
        // They are a window of the browser's, which one that only paints has not.
        if self.browser.painted(tab).is_none() {
            menu =
                menu.item(PopupItem::new("devtools", jsx!("Open DevTools")).enabled(live));
        }
        menu = menu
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
        self.show_menu(
            tx,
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
                ochre_wire::source_control::Cta::None,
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

    /// Whether a browser tab is open in the right panel, for the palette's find row.
    pub(crate) fn browser_find_available(&self) -> bool {
        self.active_browser_id().is_some()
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

    /// A digit typed in a size field: with the ratio locked, the other field follows at once
    /// (T3 updates its draft per keystroke; the page changes on Enter or blur).
    pub(crate) fn device_field_typed(&mut self, tab: &str, width: bool) {
        use ochre_wire::preview::{VIEWPORT_MAX_DIMENSION, VIEWPORT_MIN_DIMENSION};
        let Some(ratio) = self.browser.tools.aspect.get(tab).copied() else {
            return;
        };
        let Some((cw, ch)) = self.browser.tab(tab).and_then(|t| t.viewport.size()) else {
            return;
        };
        let tools = &mut self.browser.tools;
        let typed = if width { &tools.width } else { &tools.height };
        let Ok(n) = typed.text.trim().parse::<u32>() else {
            return;
        };
        if !(VIEWPORT_MIN_DIMENSION..=VIEWPORT_MAX_DIMENSION).contains(&n) {
            return;
        }
        let (w, h) = if width {
            let delta = (f64::from(n) - f64::from(cw), 0.0);
            resize_freeform_viewport((cw, ch), delta, 1.0, ResizeDirection::East, Some(ratio))
        } else {
            let delta = (0.0, f64::from(n) - f64::from(ch));
            resize_freeform_viewport((cw, ch), delta, 1.0, ResizeDirection::South, Some(ratio))
        };
        let (other, value) = if width {
            (&mut tools.height, h)
        } else {
            (&mut tools.width, w)
        };
        other.replace_text(value.to_string());
    }

    /// Applies what the width and height fields hold.
    pub(crate) fn commit_device_fields(&mut self, tab: &str) {
        let parse = |edit: &TextEdit| edit.text.trim().parse::<u32>().ok();
        let current = self.browser.tab(tab).and_then(|t| t.viewport.size());
        let width = parse(&self.browser.tools.width).or(current.map(|s| s.0));
        let height = parse(&self.browser.tools.height).or(current.map(|s| s.1));
        if let (Some(mut w), Some(mut h)) = (width, height) {
            // A locked ratio keeps the other side in step with the one that was typed.
            if let (Some(ratio), Some((cw, ch))) = (self.browser.tools.aspect.get(tab), current) {
                let ratio = Some(*ratio);
                (w, h) = if w != cw {
                    resize_freeform_viewport(
                        (cw, ch),
                        (f64::from(w) - f64::from(cw), 0.0),
                        1.0,
                        ResizeDirection::East,
                        ratio,
                    )
                } else {
                    resize_freeform_viewport(
                        (cw, ch),
                        (0.0, f64::from(h) - f64::from(ch)),
                        1.0,
                        ResizeDirection::South,
                        ratio,
                    )
                };
            }
            self.browser.tools.fields_for = None;
            self.browser_set_viewport(tab, Viewport::freeform(w, h));
        }
    }

    /// A size in the width and height fields that the page does not have yet.
    fn typed_viewport_size(&self, tab: &str) -> Option<(u32, u32)> {
        use ochre_wire::preview::{
            VIEWPORT_MAX_AREA, VIEWPORT_MAX_DIMENSION, VIEWPORT_MIN_DIMENSION,
        };
        let parse = |edit: &TextEdit| {
            let n = edit.text.trim().parse::<u32>().ok()?;
            (VIEWPORT_MIN_DIMENSION..=VIEWPORT_MAX_DIMENSION)
                .contains(&n)
                .then_some(n)
        };
        let current = self.browser.tab(tab)?.viewport.size()?;
        let tools = &self.browser.tools;
        // The fields belong to the tab they were last filled for.
        if tools.fields_for.as_ref().is_some_and(|(id, _)| id != tab) {
            return None;
        }
        let typed = (parse(&tools.width)?, parse(&tools.height)?);
        (typed != current && typed.0 * typed.1 <= VIEWPORT_MAX_AREA).then_some(typed)
    }

    pub(crate) fn browser_rotate(&mut self, tab: &str) {
        let typed = self
            .typed_viewport_size(tab)
            .map(|(w, h)| Viewport::freeform(w, h).rotated());
        let rotated = typed.or_else(|| self.browser.tab(tab).map(|t| t.viewport.rotated()));
        if let Some(rotated) = rotated {
            self.browser.tools.fields_for = None;
            // A locked ratio turns with the page.
            if let Some(ratio) = self.browser.tools.aspect.get_mut(tab) {
                *ratio = 1.0 / *ratio;
            }
            self.browser_set_viewport(tab, rotated);
        }
    }

    /// "Lock aspect ratio" / "Unlock aspect ratio": keeps the ratio of the viewport, or of a
    /// size typed but not yet applied, which locking then applies.
    pub(crate) fn browser_toggle_aspect(&mut self, tab: &str) {
        if self.browser.tools.aspect.remove(tab).is_some() {
            return;
        }
        let typed = self.typed_viewport_size(tab);
        if let Some((w, h)) = typed {
            self.browser.tools.fields_for = None;
            self.browser_set_viewport(tab, Viewport::freeform(w, h));
        }
        if let Some((w, h)) = self.browser.tab(tab).and_then(|t| t.viewport.size()) {
            self.browser
                .tools
                .aspect
                .insert(tab.to_owned(), f64::from(w) / f64::from(h));
        }
    }

    /// A rail of the viewport was dragged (T3's `useBrowserViewportResize`).
    pub(crate) fn viewport_rail_drag(
        &mut self,
        tab: &str,
        direction: ResizeDirection,
        drag: &Drag,
    ) {
        self.viewport_rail_gesture(tab, direction, drag.phase, drag.dx, drag.dy);
    }

    pub(crate) fn viewport_rail_gesture(
        &mut self,
        tab: &str,
        direction: ResizeDirection,
        phase: Phase,
        dx: f32,
        dy: f32,
    ) {
        match phase {
            Phase::Down => {
                let Some((tab_state, area)) = self
                    .browser
                    .tab(tab)
                    .cloned()
                    .zip(self.browser.tools.areas.get(tab).map(|(a, _)| *a))
                else {
                    return;
                };
                let Some(start) = tab_state.viewport.size() else {
                    return;
                };
                let (_, device) = page_bounds(area, &tab_state.viewport, tab_state.zoom);
                self.browser.tools.rail = Some(Box::new(RailDrag {
                    tab: tab.to_owned(),
                    start,
                    available: (
                        (area[2] - VIEWPORT_RESIZE_RAIL * 2.0).max(1.0),
                        (area[3] - VIEWPORT_RESIZE_RAIL).max(1.0),
                    ),
                    scale: device.map_or(1.0, |d| d.2),
                }));
            }
            Phase::Move => {
                let Some(rail) = self.browser.tools.rail.as_ref().filter(|r| r.tab == tab) else {
                    return;
                };
                let zoom = self.browser.tab(tab).map_or(1.0, |t| t.zoom);
                let next = resize_viewport_from_rail(
                    rail.start,
                    (f64::from(dx), f64::from(dy)),
                    (f64::from(rail.available.0), f64::from(rail.available.1)),
                    zoom * f64::from(rail.scale),
                    direction,
                    self.browser.tools.aspect.get(tab).copied(),
                );
                self.browser_resize_to(tab, next);
            }
            Phase::Up => self.browser.tools.rail = None,
        }
    }

    /// Arrow keys on a focused rail: 10 CSS pixels, 50 with Shift.
    pub(crate) fn viewport_rail_key(
        &mut self,
        tab: &str,
        direction: ResizeDirection,
        event: &KeyEvent,
    ) -> bool {
        let Some(current) = self.browser.tab(tab).cloned() else {
            return false;
        };
        let Some(base) = current.viewport.size() else {
            return false;
        };
        let (horizontal, vertical) = (
            matches!(
                direction,
                ResizeDirection::East
                    | ResizeDirection::West
                    | ResizeDirection::SouthEast
                    | ResizeDirection::SouthWest
            ),
            matches!(
                direction,
                ResizeDirection::South | ResizeDirection::SouthEast | ResizeDirection::SouthWest
            ),
        );
        let step = if event.mods.shift { 50.0 } else { 10.0 } * current.zoom;
        let delta = match event.key {
            Key::Left if horizontal => (-step, 0.0),
            Key::Right if horizontal => (step, 0.0),
            Key::Up if vertical => (0.0, -step),
            Key::Down if vertical => (0.0, step),
            _ => return false,
        };
        let next = resize_freeform_viewport(
            base,
            delta,
            current.zoom,
            direction,
            self.browser.tools.aspect.get(tab).copied(),
        );
        self.browser_resize_to(tab, next);
        true
    }

    fn browser_resize_to(&mut self, tab: &str, size: (u32, u32)) {
        if self.browser.tab(tab).and_then(|t| t.viewport.size()) != Some(size) {
            self.browser.tools.fields_for = None;
            self.browser_set_viewport(tab, Viewport::freeform(size.0, size.1));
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
