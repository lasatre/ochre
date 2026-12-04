//! T3's floating preview (`ThreadPreviewMiniPlayer.tsx`, `previewMiniPlayerLayout.ts`): the
//! browser tab's page moves out of the right panel to a small player over the chat. The web view
//! is the same one; only its bounds change.

use ochre_i18n::t;
use rune::{Drag, El, Phase, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::browser_view::tab_title;
use crate::files::Tab;
use crate::icons;
use crate::view::glyph;

pub(crate) const EDGE_GAP: f32 = 12.0;
pub(crate) const CORNER_RADIUS: f32 = 12.0;
pub(crate) const HEADER: f32 = 28.0;
const MIN_SIZE: (f32, f32) = (240.0, 150.0);
const DEFAULT_SIZE: (f32, f32) = (360.0, 240.0);
/// About the composer's height: the default player sits above it.
const DEFAULT_BOTTOM: f32 = 150.0;

/// Where the player is: its distance from the window's right and bottom edges, and the size of
/// its page (the header is above it).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frame {
    pub right: f32,
    pub bottom: f32,
    pub width: f32,
    pub height: f32,
}

impl Frame {
    pub(crate) fn initial() -> Self {
        Self {
            right: EDGE_GAP,
            bottom: DEFAULT_BOTTOM,
            width: DEFAULT_SIZE.0,
            height: DEFAULT_SIZE.1,
        }
    }

    /// Top-left in the window.
    pub(crate) fn origin(&self, window: [f32; 2]) -> (f32, f32) {
        (
            window[0] - self.right - self.width,
            window[1] - self.bottom - self.height - HEADER,
        )
    }
}

/// The frame after the header is dragged `(dx, dy)` from `start`, kept inside the window with the
/// edge gap.
pub(crate) fn dragged(start: Frame, dx: f32, dy: f32, window: [f32; 2]) -> Frame {
    let max_right = (window[0] - start.width - EDGE_GAP).max(EDGE_GAP);
    let max_bottom = (window[1] - start.height - HEADER - EDGE_GAP).max(EDGE_GAP);
    Frame {
        right: (start.right - dx).clamp(EDGE_GAP, max_right),
        bottom: (start.bottom - dy).clamp(EDGE_GAP, max_bottom),
        ..start
    }
}

/// The frame after the top-left corner is dragged `(dx, dy)` from `start`: the bottom-right
/// corner stays, so the player grows up and to the left; never smaller than the minimum nor out of
/// the window.
pub(crate) fn resized(start: Frame, dx: f32, dy: f32, window: [f32; 2]) -> Frame {
    let max_width = (window[0] - EDGE_GAP - start.right).max(MIN_SIZE.0);
    let max_height = (window[1] - EDGE_GAP - start.bottom - HEADER).max(MIN_SIZE.1);
    Frame {
        width: (start.width - dx).clamp(MIN_SIZE.0, max_width),
        height: (start.height - dy).clamp(MIN_SIZE.1, max_height),
        ..start
    }
}

/// The floating tab and its frame.
pub(crate) struct Float {
    pub(crate) tab: String,
    pub(crate) frame: Frame,
    /// The frame when the gesture in progress began.
    start: Option<Frame>,
}

impl AppState {
    /// Moves a browser tab out of the panel into the player.
    pub(crate) fn browser_float(&mut self, tab: &str) {
        if let Some(old) = self.browser.tools.float.as_ref().map(|f| f.tab.clone())
            && old != tab
        {
            self.browser_unfloat(&old);
        }
        let at = self
            .files
            .tabs
            .iter()
            .position(|t| matches!(t, Tab::Browser(id) if id == tab));
        if let Some(at) = at {
            self.files.tabs.remove(at);
            self.files.active = self
                .files
                .active
                .min(self.files.tabs.len().saturating_sub(1));
        }
        self.browser.tools.float = Some(Float {
            tab: tab.to_owned(),
            frame: Frame::initial(),
            start: None,
        });
    }

    /// "Open in right panel".
    pub(crate) fn browser_unfloat(&mut self, tab: &str) {
        if self
            .browser
            .tools
            .float
            .as_ref()
            .is_some_and(|f| f.tab == tab)
        {
            self.browser.tools.float = None;
            self.show_tab(Tab::Browser(tab.to_owned()));
        }
    }

    /// The close button of the player closes the tab.
    pub(crate) fn browser_close_float(&mut self, tab: &str) {
        if self
            .browser
            .tools
            .float
            .as_ref()
            .is_some_and(|f| f.tab == tab)
        {
            self.browser.tools.float = None;
            self.close_browser_tab(tab);
        }
    }

    /// Closing the right panel floats its browser tab when Settings > Browser says so.
    pub(crate) fn float_on_panel_close(&mut self) {
        if !self.settings.browser.auto_show_floating_preview {
            return;
        }
        if let Some(Tab::Browser(id)) = self.active_tab().cloned()
            && self
                .browser
                .tab(&id)
                .is_some_and(|t| !matches!(t.nav, ochre_engine::preview::NavStatus::Idle))
        {
            self.browser_float(&id);
        }
    }

    fn float_gesture(&mut self, drag: &Drag, resize: bool) {
        let window = self.browser.window_size();
        let Some(float) = self.browser.tools.float.as_mut() else {
            return;
        };
        match drag.phase {
            Phase::Down => float.start = Some(float.frame),
            Phase::Move => {
                if let Some(start) = float.start {
                    float.frame = if resize {
                        resized(start, drag.dx, drag.dy, window)
                    } else {
                        dragged(start, drag.dx, drag.dy, window)
                    };
                }
            }
            Phase::Up => float.start = None,
        }
    }
}

fn header_button(
    key: &str,
    icon: &'static rune::Icon,
    label: String,
    kit: &Kit,
    on: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    el().key(key.to_owned())
        .role("button")
        .label(label.clone())
        .help(label)
        .focusable(true)
        .size(22.0, 22.0)
        .center()
        .radius(kit.radius.sm)
        .hover(kit.c.hover)
        .on_press_tx(on)
        .child(glyph(icon, 13.0, kit.c.icon_muted))
}

/// The player, over the chat; none while no tab floats in this thread.
pub(crate) fn player(state: &AppState, kit: &Kit) -> Option<El> {
    let float = state.browser.tools.float.as_ref()?;
    let tab = state.browser.tab(&float.tab)?;
    let window = state.browser.window_size();
    if window[0] <= 0.0 {
        return None;
    }
    let (x, y) = float.frame.origin(window);
    let (open_id, close_id, view_id) = (tab.tab_id.clone(), tab.tab_id.clone(), tab.tab_id.clone());
    state.browser.mark_shown(&tab.tab_id);
    let header = row()
        .key("browser-float-header")
        .w_full()
        .h(HEADER)
        .pl(22.0)
        .pr(6.0)
        .gap(4.0)
        .center_y()
        .fill(kit.c.layer_01)
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .on_drag(|state: &mut AppState, drag: &mut Drag, _tx: &mut Tx| {
            state.float_gesture(drag, false);
        })
        .child(
            text(tab_title(Some(tab)))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(header_button(
            "browser-float-open",
            &icons::PANEL,
            t!("Open in right panel"),
            kit,
            move |state, _| state.browser_unfloat(&open_id),
        ))
        .child(header_button(
            "browser-float-close",
            &icons::CLOSE,
            t!("Close floating preview"),
            kit,
            move |state, _| state.browser_close_float(&close_id),
        ));
    let page = el()
        .key(format!("browser-view-{}", tab.tab_id))
        .w_full()
        .grow(1.0)
        .fill(kit.c.bg_base)
        .on_layout_tx(move |state: &mut AppState, rect, tx: &mut Tx| {
            state.browser_area(&view_id, rect, tx.scale());
        });
    let grip = el()
        .key("browser-float-resize")
        .absolute(2.0, 2.0)
        .size(16.0, 16.0)
        .center()
        .on_drag(|state: &mut AppState, drag: &mut Drag, _tx: &mut Tx| {
            state.float_gesture(drag, true);
        })
        .child(glyph(&icons::MAXIMIZE, 10.0, kit.c.icon_faint));
    Some(
        col()
            .key("browser-float")
            .absolute(x, y)
            .w(float.frame.width)
            .h(float.frame.height + HEADER)
            .radius(CORNER_RADIUS)
            .border(1.0, kit.c.border_base)
            .fill(kit.c.bg_base)
            .clip_rounded(CORNER_RADIUS)
            .child(header)
            .child(page)
            .child(grip),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: [f32; 2] = [1200.0, 800.0];

    #[test]
    fn the_player_starts_bottom_right_above_the_composer() {
        let frame = Frame::initial();
        let (x, y) = frame.origin(WINDOW);
        assert_eq!(x, 1200.0 - 12.0 - 360.0);
        assert_eq!(y, 800.0 - 150.0 - 240.0 - HEADER);
    }

    #[test]
    fn dragging_keeps_the_player_inside_the_window() {
        let start = Frame::initial();
        // Left and up by 100.
        let moved = dragged(start, -100.0, -100.0, WINDOW);
        assert_eq!((moved.right, moved.bottom), (112.0, 250.0));
        // Past the right and bottom edges: stops at the gap.
        let edge = dragged(start, 500.0, 500.0, WINDOW);
        assert_eq!((edge.right, edge.bottom), (EDGE_GAP, EDGE_GAP));
        // Past the left and top edges.
        let far = dragged(start, -5000.0, -5000.0, WINDOW);
        assert_eq!(far.right, 1200.0 - 360.0 - EDGE_GAP);
        assert_eq!(far.bottom, 800.0 - 240.0 - HEADER - EDGE_GAP);
    }

    #[test]
    fn resizing_from_the_top_left_keeps_the_bottom_right_corner() {
        let start = Frame::initial();
        let bigger = resized(start, -40.0, -30.0, WINDOW);
        assert_eq!((bigger.width, bigger.height), (400.0, 270.0));
        assert_eq!((bigger.right, bigger.bottom), (start.right, start.bottom));
        let small = resized(start, 500.0, 500.0, WINDOW);
        assert_eq!((small.width, small.height), (240.0, 150.0));
        // Not past the window's top-left.
        let huge = resized(start, -5000.0, -5000.0, WINDOW);
        let (left, top) = huge.origin(WINDOW);
        assert!(left >= EDGE_GAP - 0.01 && top >= EDGE_GAP - 0.01);
    }
}
