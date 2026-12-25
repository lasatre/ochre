//! The capture flash: a white layer over the captured window that fades out in about a quarter
//! of a second and lets every click through. Only a compositor can draw it see-through; without
//! one a white outline shows instead, so nothing is covered.

use std::time::Duration;

use x11rb::connection::Connection as _;
use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
use x11rb::protocol::xproto::{
    AtomEnum, ClipOrdering, ConnectionExt as _, CreateWindowAux, PropMode, Rectangle, WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;

use super::Server;
use crate::Rect;

const START_ALPHA: u32 = 110;
const STEPS: u32 = 14;
const STEP: Duration = Duration::from_millis(18);
/// The outline's width in pixels.
const EDGE: u16 = 4;

pub(crate) fn flash(bounds: Rect) {
    let _ = std::thread::Builder::new()
        .name("ochre-capture-flash".into())
        .spawn(move || run(bounds));
}

fn run(bounds: Rect) -> Option<()> {
    let server = Server::connect()?;
    let connection = &server.connection;
    let screen = connection
        .setup()
        .roots
        .iter()
        .position(|screen| screen.root == server.root)?;
    let selection = format!("_NET_WM_CM_S{screen}");
    let compositor = connection
        .intern_atom(false, selection.as_bytes())
        .ok()?
        .reply()
        .ok()?
        .atom;
    let composited = connection
        .get_selection_owner(compositor)
        .ok()?
        .reply()
        .ok()?
        .owner
        != x11rb::NONE;
    let (width, height) = (
        u16::try_from(bounds.width).ok().filter(|side| *side > 0)?,
        u16::try_from(bounds.height).ok().filter(|side| *side > 0)?,
    );
    let window = connection.generate_id().ok()?;
    let white = connection.setup().roots.get(screen)?.white_pixel;
    connection
        .create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            server.root,
            i16::try_from(bounds.x).ok()?,
            i16::try_from(bounds.y).ok()?,
            width,
            height,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            // The window manager leaves such a window alone: no title bar, no focus.
            &CreateWindowAux::new()
                .override_redirect(1)
                .background_pixel(white),
        )
        .ok()?;
    let through = connection.shape_rectangles(
        SO::SET,
        SK::INPUT,
        ClipOrdering::UNSORTED,
        window,
        0,
        0,
        &[],
    );
    // Without it the layer would swallow clicks: better none.
    through.ok()?.check().ok()?;
    if !composited {
        connection
            .shape_rectangles(
                SO::SET,
                SK::BOUNDING,
                ClipOrdering::UNSORTED,
                window,
                0,
                0,
                &outline(width, height),
            )
            .ok()?;
    }
    let fade = |alpha: u32| {
        connection.change_property32(
            PropMode::REPLACE,
            window,
            server.atoms._NET_WM_WINDOW_OPACITY,
            AtomEnum::CARDINAL,
            &[alpha * 0x0101_0101],
        )
    };
    fade(START_ALPHA).ok()?;
    connection.map_window(window).ok()?;
    connection.flush().ok()?;
    for step in 1..=STEPS {
        std::thread::sleep(STEP);
        fade(START_ALPHA * (STEPS - step) / STEPS).ok()?;
        connection.flush().ok()?;
    }
    connection.destroy_window(window).ok()?;
    connection.flush().ok()
}

fn outline(width: u16, height: u16) -> [Rectangle; 4] {
    let edge = EDGE.min(width).min(height);
    let part = |x: u16, y: u16, width, height| Rectangle {
        x: x as i16,
        y: y as i16,
        width,
        height,
    };
    [
        part(0, 0, width, edge),
        part(0, height - edge, width, edge),
        part(0, 0, edge, height),
        part(width - edge, 0, edge, height),
    ]
}
