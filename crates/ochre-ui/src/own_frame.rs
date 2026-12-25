//! The window's buttons and resize edges where Ochre draws its whole frame: on Linux, under X11
//! and Wayland alike. rune draws them on Windows, and on Linux only for a Wayland compositor
//! that has no frame to offer, so the window opens bare there and this stands in for both.

use std::cell::{Cell, RefCell};

use rune::{Color, Cx, El, ResizeEdge, Tx, el, row};

/// Points along the window's edges, inside it, that resize it.
const EDGE: f32 = 5.0;
/// Points from a corner, along either edge, that resize it both ways.
const CORNER: f32 = 16.0;
/// A button's circle, the room it takes, and the room between the row and the window's edge.
const CIRCLE: f32 = 24.0;
const CELL: f32 = 34.0;
const PAD: f32 = 6.0;

/// rune's own names for these parts: what carries them stays usable while a dialog is open, as
/// a window's frame does.
const FRAME: &str = "rune-frame";
const BUTTONS: &str = "rune-caption";
const EDGES: &str = "rune-frame-edges";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Control {
    Minimize,
    Maximize,
    Close,
}

/// The buttons at either end of the bar, each from left to right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    left: Vec<Control>,
    right: Vec<Control>,
}

impl Default for Layout {
    fn default() -> Self {
        Self::parse(":minimize,maximize,close")
    }
}

impl Layout {
    /// GNOME's `button-layout`: the left side's names, a colon, the right side's. What isn't a
    /// button (`appmenu`, `icon`) is skipped, and so is a second mention of one.
    pub(crate) fn parse(text: &str) -> Self {
        let mut seen = Vec::new();
        let mut side = |names: &str| -> Vec<Control> {
            names
                .split(',')
                .filter_map(|name| {
                    let control = match name.trim() {
                        "minimize" => Control::Minimize,
                        "maximize" => Control::Maximize,
                        "close" => Control::Close,
                        _ => return None,
                    };
                    (!seen.contains(&control)).then(|| {
                        seen.push(control);
                        control
                    })
                })
                .collect()
        };
        let (left, right) = text.split_once(':').unwrap_or((text, ""));
        Self {
            left: side(left),
            right: side(right),
        }
    }
}

thread_local! {
    static DRAWN: Cell<bool> = const { Cell::new(false) };
    static LAYOUT: RefCell<Layout> = RefCell::new(Layout::default());
}

/// The windows of this process open bare, with this frame in them.
pub(crate) fn turn_on() {
    DRAWN.set(true);
}

pub(crate) fn is_on() -> bool {
    DRAWN.get()
}

/// Notes the desktop's buttons; the caller draws the window again.
pub(crate) fn set_layout(layout: Layout) {
    LAYOUT.set(layout);
}

/// The buttons shown at each end now: none in full screen, and not what the compositor refuses.
fn shown<S>(cx: &Cx<S>) -> Layout {
    if cx.is_full_screen() {
        return Layout::parse(":");
    }
    let actions = cx.window_actions();
    let can = |control: &Control| match control {
        Control::Minimize => actions.minimize != Some(false),
        Control::Maximize => actions.maximize != Some(false),
        Control::Close => true,
    };
    let mut layout = LAYOUT.with_borrow(Clone::clone);
    layout.left.retain(can);
    layout.right.retain(can);
    layout
}

fn width(buttons: &[Control]) -> f32 {
    if buttons.is_empty() {
        0.0
    } else {
        PAD + CELL * buttons.len() as f32
    }
}

/// What the buttons take of the bar's left and right end.
pub(crate) fn insets<S>(cx: &Cx<S>) -> [f32; 2] {
    let shown = shown(cx);
    [width(&shown.left), width(&shown.right)]
}

/// `root` in the frame. `ink` colours the buttons at the left and the right end, and `line` the
/// window's outline, which no shadow draws.
pub(crate) fn around<S: 'static>(
    root: El,
    cx: &Cx<S>,
    height: f32,
    ink: [Color; 2],
    line: Color,
    close: fn(&mut S, &mut Tx),
) -> El {
    let shown = shown(cx);
    let maximized = cx.is_maximized();
    let sides = [(&shown.left, ink[0], true), (&shown.right, ink[1], false)];
    el().key(FRAME)
        .child(root.w_full().h_full())
        .children((!maximized && !cx.is_full_screen()).then(|| edges(cx, line)))
        .child(
            // One row across the bar, so both ends carry the name dialogs spare.
            el().key(BUTTONS)
                .pin(Some(0.0), Some(0.0), Some(0.0), None)
                .h(0.0)
                .children(sides.into_iter().filter(|(b, ..)| !b.is_empty()).map(
                    |(buttons, ink, left)| {
                        let end = row().h(height).center_y().children(
                            buttons
                                .iter()
                                .map(|&control| button(control, maximized, ink, close)),
                        );
                        if left {
                            end.pin(Some(0.0), Some(0.0), None, None).pl(PAD)
                        } else {
                            end.pin(None, Some(0.0), Some(0.0), None).pr(PAD)
                        }
                    },
                )),
        )
}

/// `root` in a frame that only resizes the window, for one that draws its own buttons.
pub(crate) fn resizable<S>(root: El, cx: &Cx<S>, line: Color) -> El {
    el().key(FRAME)
        .child(root)
        .children((!cx.is_maximized() && !cx.is_full_screen()).then(|| edges(cx, line)))
}

fn button<S: 'static>(
    control: Control,
    maximized: bool,
    ink: Color,
    close: fn(&mut S, &mut Tx),
) -> El {
    let (key, label, icon) = match control {
        Control::Minimize => (
            "window-minimize",
            rune::Label::Minimize,
            &crate::icons::WINDOW_MINIMIZE,
        ),
        Control::Maximize if maximized => (
            "window-maximize",
            rune::Label::Restore,
            &crate::icons::WINDOW_RESTORE,
        ),
        Control::Maximize => (
            "window-maximize",
            rune::Label::Maximize,
            &crate::icons::WINDOW_MAXIMIZE,
        ),
        Control::Close => ("window-close", rune::Label::Close, &crate::icons::CLOSE),
    };
    let wash = |share: f32| ink.alpha(ink.a * share);
    row().size(CELL, CIRCLE).center().child(
        el().key(key)
            .role("button")
            .label(crate::frame::label(label).unwrap_or_default())
            .focusable(false)
            .size(CIRCLE, CIRCLE)
            .radius(CIRCLE / 2.0)
            .center()
            .fill(wash(0.08))
            .hover_fill(wash(0.16))
            .press_fill(wash(0.28))
            .on_press_tx(move |state: &mut S, tx: &mut Tx| match control {
                Control::Minimize => tx.minimize(),
                Control::Maximize => tx.toggle_maximized(),
                Control::Close => close(state, tx),
            })
            .child(crate::view::glyph(icon, 14.0, ink)),
    )
}

/// The bands that resize the window, on the sides nothing is tiled against.
fn edges<S>(cx: &Cx<S>, line: Color) -> El {
    use ResizeEdge::{East, North, NorthEast, NorthWest, South, SouthEast, SouthWest, West};
    let tiled = cx.tiled_edges().unwrap_or_default();
    let (top, right, bottom, left) = (!tiled.top, !tiled.right, !tiled.bottom, !tiled.left);
    let near = Some(0.0);
    let band = |key: &'static str, edge, [l, t, r, b]: [Option<f32>; 4], w: Option<f32>, h| {
        let part = el()
            .key(key)
            .pin(l, t, r, b)
            .window_resize(edge)
            .a11y_hidden();
        let part = match w {
            Some(w) => part.w(w),
            None => part,
        };
        match h {
            Some(h) => part.h(h),
            None => part,
        }
    };
    let (e, c) = (Some(EDGE), Some(CORNER));
    let sides = [
        (
            top,
            band("edge-n", North, [near, near, near, None], None, e),
        ),
        (
            bottom,
            band("edge-s", South, [near, None, near, near], None, e),
        ),
        (
            left,
            band("edge-w", West, [near, near, None, near], e, None),
        ),
        (
            right,
            band("edge-e", East, [None, near, near, near], e, None),
        ),
    ];
    // Over the sides: a corner is an arm along each of its two.
    let corners = [
        (
            top && left,
            NorthWest,
            ["edge-nw-x", "edge-nw-y"],
            [near, near, None, None],
        ),
        (
            top && right,
            NorthEast,
            ["edge-ne-x", "edge-ne-y"],
            [None, near, near, None],
        ),
        (
            bottom && left,
            SouthWest,
            ["edge-sw-x", "edge-sw-y"],
            [near, None, None, near],
        ),
        (
            bottom && right,
            SouthEast,
            ["edge-se-x", "edge-se-y"],
            [None, None, near, near],
        ),
    ];
    let outline = |shown: bool| if shown { 1.0 } else { 0.0 };
    el().key(EDGES)
        .pin(near, near, near, near)
        .border_sides(
            [outline(top), outline(right), outline(bottom), outline(left)],
            line,
        )
        .children(sides.into_iter().filter(|(on, _)| *on).map(|(_, el)| el))
        .children(
            corners
                .into_iter()
                .filter(|(on, ..)| *on)
                .flat_map(|(_, edge, [x, y], at)| {
                    [band(x, edge, at, c, e), band(y, edge, at, e, c)]
                }),
        )
}

#[cfg(test)]
#[path = "own_frame_tests.rs"]
mod tests;
