//! The window's own title bar. On Windows and Linux there is no native one: the page's bars reach
//! the top edge, minimize, maximize and close stand over the top corner in the theme's colours
//! (T3's `titleBarOverlay`; rune draws them on Windows, `own_frame` on Linux), and the empty parts
//! of the top band move the window.
//!
//! A bar at the top of the window takes its height from [`bar`]; one that also reaches the right
//! edge ends with [`end`], and one that reaches the left edge begins with [`start`], where some
//! Linux desktops put the buttons; what hangs from the top edge starts at [`below`]. Where the
//! window keeps a frame of the system's (a browser page) all give back what they were given.

use std::cell::Cell;

use ochre_i18n::t;
use rune::{Color, Cx, El, el};

use crate::app::AppState;
use crate::theme::Look;

/// T3's `WINDOWS_TITLEBAR_HEIGHT`, which its bars take there (`--workspace-topbar-height`).
#[cfg_attr(
    target_arch = "wasm32",
    allow(dead_code, reason = "a page has the browser's frame")
)]
pub(crate) const HEIGHT: f32 = 40.0;
/// Between a bar's last button and the window's (`--workspace-native-controls-inset`).
const GAP: f32 = 12.0;
/// rune-kit's margin around a dialog.
const DIALOG_MARGIN: f32 = 16.0;
/// How strong the buttons' symbols are while another window is in front.
const INACTIVE: f32 = 0.5;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Frame {
    /// The band's height; 0 where the window has the system's title bar.
    height: f32,
    /// What the window's buttons take of its left end.
    leading: f32,
    /// What they take of its right end.
    buttons: f32,
    /// The window's width; 0 until it has been laid out.
    width: f32,
}

thread_local! {
    static FRAME: Cell<Frame> = const { Cell::new(Frame { height: 0.0, leading: 0.0, buttons: 0.0, width: 0.0 }) };
    /// The colours of `own_frame`'s buttons at either end, and of its outline.
    #[cfg(target_os = "linux")]
    static INK: Cell<[Color; 3]> = const { Cell::new([Color::WHITE; 3]) };
}

/// Reads this frame's band and colours the window's buttons.
pub(crate) fn begin(state: &AppState, cx: &mut Cx<AppState>, look: &Look) {
    let width = state.browser.window_size()[0];
    #[cfg(target_os = "linux")]
    if crate::own_frame::is_on() {
        let [leading, buttons] = crate::own_frame::insets(cx);
        FRAME.set(Frame {
            height: HEIGHT,
            leading,
            buttons,
            width,
        });
        let dim = state.bg.focused == Some(false) && !cx.system_increased_contrast();
        INK.set([
            symbol(under_left(state, look), dim),
            symbol(under(state, look), dim),
            look.kit.c.border_muted,
        ]);
        return;
    }
    let insets = cx.chrome_insets();
    FRAME.set(Frame {
        height: insets.height,
        leading: insets.leading,
        buttons: insets.trailing,
        width,
    });
    if insets.height > 0.0 {
        let dim = state.bg.focused == Some(false) && !cx.system_increased_contrast();
        cx.caption_color(symbol(under(state, look), dim));
    }
}

/// The text colour of what the buttons stand on.
fn under(state: &AppState, look: &Look) -> Color {
    if state.lightbox.is_some() {
        Color::WHITE
    } else if state.compact() && state.top_screen() == crate::layout::Screen::List {
        look.side.fg
    } else {
        look.kit.c.text_base
    }
}

/// The text colour at the window's left end, where the sidebar mostly is.
#[cfg(target_os = "linux")]
fn under_left(state: &AppState, look: &Look) -> Color {
    let sidebar = !state.compact() && !state.sidebar_hidden && state.welcome.is_none();
    if sidebar && state.lightbox.is_none() {
        look.side.fg
    } else {
        under(state, look)
    }
}

/// The window's content with the frame Ochre draws around it, where it draws one.
pub(crate) fn around(root: El, cx: &Cx<AppState>) -> El {
    #[cfg(target_os = "linux")]
    if crate::own_frame::is_on() {
        let [left, right, line] = INK.get();
        return crate::own_frame::around(root, cx, HEIGHT, [left, right], line, close);
    }
    let _ = cx;
    root
}

/// The close button's press, which asks first as a system title bar's would.
#[cfg(target_os = "linux")]
fn close(state: &mut AppState, tx: &mut rune::Tx) {
    if !state.ask_before_close(tx) {
        tx.close_window();
    }
}

pub(crate) fn symbol(text: Color, dim: bool) -> Color {
    if dim {
        text.alpha(text.a * INACTIVE)
    } else {
        text
    }
}

/// The height of a bar at the top of the window, `points` under a system title bar. A finger's
/// targets need the taller bar in a narrow window.
pub(crate) fn bar(points: f32) -> f32 {
    match FRAME.get().height {
        height if height > 0.0 => crate::layout::touch_or(height, points),
        _ => points,
    }
}

/// The left padding of a bar in the window's top left corner.
pub(crate) fn start(points: f32) -> f32 {
    match FRAME.get().leading {
        leading if leading > 0.0 => points.max(leading + GAP),
        _ => points,
    }
}

/// [`start`] for a page's bar, which only reaches the left edge without the sidebar.
pub(crate) fn start_of_page(state: &AppState, points: f32) -> f32 {
    if state.sidebar_hidden || state.compact() {
        start(points)
    } else {
        points
    }
}

/// The right padding of a bar in the window's top right corner.
pub(crate) fn end(points: f32) -> f32 {
    match FRAME.get().buttons {
        buttons if buttons > 0.0 => points.max(buttons + GAP),
        _ => points,
    }
}

/// `points` from the top edge, counted from under the window's buttons.
pub(crate) fn below(points: f32) -> f32 {
    points + FRAME.get().height
}

/// `top`, moved down to where the window's buttons end: for a panel in that corner.
pub(crate) fn clear_of_buttons(top: f32) -> f32 {
    match FRAME.get().height {
        height if height > 0.0 => top.max(height + 8.0),
        _ => top,
    }
}

/// The top margin of a centred dialog `width` points wide, where it is broad enough to reach the
/// window's buttons.
pub(crate) fn dialog_top(width: f32) -> Option<f32> {
    let frame = FRAME.get();
    let beside = (frame.width - width.min(frame.width - 2.0 * DIALOG_MARGIN)) / 2.0;
    let buttons = frame.buttons.max(frame.leading);
    (buttons > 0.0 && frame.width > 0.0 && beside < buttons).then_some(frame.height + DIALOG_MARGIN)
}

/// The band that moves the window, maximizes it on a double click and opens its menu on a right
/// click. It lies under a page: whatever takes a press of its own keeps it.
pub(crate) fn strip() -> Option<El> {
    let height = FRAME.get().height;
    (height > 0.0).then(|| {
        el().key("window-drag")
            .pin(Some(0.0), Some(0.0), Some(0.0), None)
            .h(height)
            .window_drag()
            .a11y_hidden()
    })
}

/// rune's names for the window's buttons, in the app's language.
pub(crate) fn label(label: rune::Label<'_>) -> Option<String> {
    match label {
        rune::Label::Minimize => Some(t!("Minimize", context = "window button")),
        rune::Label::Maximize => Some(t!("Maximize", context = "window button")),
        rune::Label::Restore => Some(t!("Restore", context = "window button")),
        rune::Label::Close => Some(t!("Close")),
        _ => None,
    }
}

#[cfg(test)]
#[path = "frame_tests.rs"]
mod tests;
