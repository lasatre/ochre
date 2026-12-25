//! Top-level windows: which one is in use, who owns it, and what it looks like.

use x11rb::connection::Connection as _;
use x11rb::protocol::composite::ConnectionExt as _;
use x11rb::protocol::res::{ClientIdMask, ClientIdSpec, ConnectionExt as _};
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, ImageFormat, ImageOrder,
};

use super::Server;
use crate::{Image, Rect, WindowInfo};

/// The largest side of a picture taken.
const MAX_SIDE: i32 = 16_384;
/// An icon as large as the one stored, or the next one up.
const ICON_EDGE: u32 = 64;

impl Server {
    /// The 32-bit numbers of a window's property.
    fn numbers(&self, window: u32, property: u32) -> Vec<u32> {
        self.connection
            .get_property(false, window, property, AtomEnum::ANY, 0, 1 << 20)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| reply.value32().map(Iterator::collect))
            .unwrap_or_default()
    }

    fn text(&self, window: u32, property: u32) -> Option<String> {
        let reply = self
            .connection
            .get_property(false, window, property, AtomEnum::ANY, 0, 4_096)
            .ok()?
            .reply()
            .ok()?;
        if reply.value.is_empty() {
            return None;
        }
        Some(if reply.type_ == u32::from(AtomEnum::STRING) {
            // Latin-1, whose characters are the first ones of Unicode.
            reply.value.iter().map(|b| char::from(*b)).collect()
        } else {
            String::from_utf8_lossy(&reply.value).into_owned()
        })
    }

    fn has_state(&self, window: u32) -> bool {
        !self.numbers(window, self.atoms.WM_STATE).is_empty()
    }

    fn parent(&self, window: u32) -> Option<u32> {
        let tree = self.connection.query_tree(window).ok()?.reply().ok()?;
        (tree.parent != self.root && tree.parent != x11rb::NONE).then_some(tree.parent)
    }

    /// The program window in use: what the window manager says, else the one with the keyboard.
    fn active(&self) -> Option<u32> {
        let named = self
            .numbers(self.root, self.atoms._NET_ACTIVE_WINDOW)
            .first()
            .copied()
            .filter(|window| *window != x11rb::NONE);
        if named.is_some() {
            return named;
        }
        let focus = self.connection.get_input_focus().ok()?.reply().ok()?.focus;
        // 0 and 1 are "none" and "wherever the pointer is".
        if focus <= 1 || focus == self.root {
            return None;
        }
        // The keyboard may be in a part of the window; the window itself carries WM_STATE.
        let mut window = focus;
        loop {
            if self.has_state(window) {
                return Some(window);
            }
            match self.parent(window) {
                Some(parent) => window = parent,
                None => return Some(window),
            }
        }
    }

    /// The window with the title bar the window manager put around `window`, if it did.
    fn frame(&self, window: u32) -> u32 {
        let mut frame = window;
        while let Some(parent) = self.parent(frame) {
            frame = parent;
        }
        frame
    }

    fn rect(&self, window: u32) -> Option<Rect> {
        let size = self.connection.get_geometry(window).ok()?.reply().ok()?;
        let at = self
            .connection
            .translate_coordinates(window, self.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        Some(Rect {
            x: i32::from(at.dst_x),
            y: i32::from(at.dst_y),
            width: i32::from(size.width),
            height: i32::from(size.height),
        })
    }

    /// Where a person sees the window: with its title bar, without the shadow that programs
    /// which draw their own title bar keep around it.
    fn visible(&self, window: u32) -> Option<Rect> {
        let frame = self.rect(self.frame(window))?;
        let shadow = self.numbers(window, self.atoms._GTK_FRAME_EXTENTS);
        let [left, right, top, bottom] = shadow[..] else {
            return Some(frame);
        };
        let [left, right, top, bottom] = [left, right, top, bottom].map(|v| v.min(1_000) as i32);
        let inner = Rect {
            x: frame.x + left,
            y: frame.y + top,
            width: frame.width - left - right,
            height: frame.height - top - bottom,
        };
        Some(if inner.width > 0 && inner.height > 0 {
            inner
        } else {
            frame
        })
    }

    /// The process that opened the window's connection. The server knows it even for a program
    /// in a sandbox, whose own `_NET_WM_PID` is a number of another process namespace.
    fn process(&self, window: u32) -> u32 {
        let spec = ClientIdSpec {
            client: window,
            mask: ClientIdMask::LOCAL_CLIENT_PID,
        };
        self.connection
            .res_query_client_ids(&[spec])
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| reply.ids.first()?.value.first().copied())
            .filter(|pid| *pid != 0)
            .or_else(|| {
                self.numbers(window, self.atoms._NET_WM_PID)
                    .first()
                    .copied()
            })
            .unwrap_or(0)
    }

    /// The program's name from WM_CLASS, which holds two: "navigator" and "Firefox".
    fn class(&self, window: u32) -> String {
        let both = self
            .text(window, AtomEnum::WM_CLASS.into())
            .unwrap_or_default();
        let mut names = both.split('\0').map(str::trim);
        let first = names.next().unwrap_or_default();
        let second = names.next().unwrap_or_default();
        if second.is_empty() { first } else { second }.to_owned()
    }

    fn describe(&self, window: u32) -> Option<WindowInfo> {
        let bounds = self.visible(window)?;
        let title = self
            .text(window, self.atoms._NET_WM_NAME)
            .or_else(|| self.text(window, AtomEnum::WM_NAME.into()))
            .unwrap_or_default();
        let process_id = self.process(window);
        let exe_path = std::fs::read_link(format!("/proc/{process_id}/exe"))
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        Some(WindowInfo {
            id: window as isize,
            title,
            process_id,
            exe_path,
            name: self.class(window),
            bounds,
        })
    }

    /// The pixels of a part of `drawable`.
    fn pixels(&self, drawable: u32, area: Rect) -> Option<Image> {
        let reply = self
            .connection
            .get_image(
                ImageFormat::Z_PIXMAP,
                drawable,
                i16::try_from(area.x).ok()?,
                i16::try_from(area.y).ok()?,
                u16::try_from(area.width).ok()?,
                u16::try_from(area.height).ok()?,
                u32::MAX,
            )
            .ok()?
            .reply()
            .ok()?;
        let setup = self.connection.setup();
        let bits = setup
            .pixmap_formats
            .iter()
            .find(|format| format.depth == reply.depth)?
            .bits_per_pixel;
        // Every desktop of today: 8 bits a colour in 32.
        if !matches!(reply.depth, 24 | 32) || bits != 32 {
            return None;
        }
        let little = setup.image_byte_order == ImageOrder::LSB_FIRST;
        let rgba: Vec<u8> = reply
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|&[a, b, c, d]| {
                if little {
                    [c, b, a, 255]
                } else {
                    [b, c, d, 255]
                }
            })
            .collect();
        let (width, height) = (area.width as u32, area.height as u32);
        (rgba.len() == width as usize * height as usize * 4).then_some(Image {
            width,
            height,
            rgba,
        })
    }

    /// The window as the compositor keeps it: whole, also where another window covers it.
    fn kept_pixels(&self, window: u32, visible: Rect) -> Option<Image> {
        let frame = self.frame(window);
        let at = self.rect(frame)?;
        let border = self.connection.get_geometry(frame).ok()?.reply().ok()?;
        self.connection
            .composite_query_version(0, 4)
            .ok()?
            .reply()
            .ok()?;
        let pixmap = self.connection.generate_id().ok()?;
        // An error means that no compositor runs, so there is no such picture.
        self.connection
            .composite_name_window_pixmap(frame, pixmap)
            .ok()?
            .check()
            .ok()?;
        let edge = i32::from(border.border_width);
        let image = self.pixels(
            pixmap,
            Rect {
                x: visible.x - at.x + edge,
                y: visible.y - at.y + edge,
                ..visible
            },
        );
        let _ = self.connection.free_pixmap(pixmap);
        image
    }

    /// The window as it is on the screen.
    fn shown_pixels(&self, visible: Rect) -> Option<Image> {
        let screen = self.rect(self.root)?;
        let (left, top) = (visible.x.max(0), visible.y.max(0));
        let right = (visible.x + visible.width).min(screen.width);
        let bottom = (visible.y + visible.height).min(screen.height);
        if right <= left || bottom <= top {
            return None;
        }
        let part = self.pixels(
            self.root,
            Rect {
                x: left,
                y: top,
                width: right - left,
                height: bottom - top,
            },
        )?;
        if (part.width as i32, part.height as i32) == (visible.width, visible.height) {
            return Some(part);
        }
        // What hangs off the screen is black, so that places in the picture stay right.
        let row = visible.width as usize * 4;
        let mut rgba = [0, 0, 0, 255].repeat(visible.width as usize * visible.height as usize);
        let from = (left - visible.x) as usize * 4;
        let width = part.width as usize * 4;
        for (y, line) in part.rgba.chunks_exact(width).enumerate() {
            let at = ((top - visible.y) as usize + y) * row + from;
            rgba[at..at + width].copy_from_slice(line);
        }
        Some(Image {
            width: visible.width as u32,
            height: visible.height as u32,
            rgba,
        })
    }
}

pub(crate) fn foreground() -> Option<WindowInfo> {
    let server = Server::connect()?;
    server.describe(server.active()?)
}

pub(crate) fn info(id: isize) -> Option<WindowInfo> {
    Server::connect()?.describe(u32::try_from(id).ok()?)
}

pub(crate) fn capture(id: isize) -> Option<Image> {
    let window = u32::try_from(id).ok()?;
    let server = Server::connect()?;
    let visible = server.visible(window)?;
    if visible.width > MAX_SIDE || visible.height > MAX_SIDE {
        return None;
    }
    server
        .kept_pixels(window, visible)
        .or_else(|| server.shown_pixels(visible))
}

/// The icon the window gives its window manager.
pub(crate) fn icon(id: isize) -> Option<Image> {
    let server = Server::connect()?;
    let numbers = server.numbers(u32::try_from(id).ok()?, server.atoms._NET_WM_ICON);
    pick_icon(&numbers)
}

/// The icon to use from `_NET_WM_ICON`: width, height and pixels (ARGB), one after the other.
fn pick_icon(mut numbers: &[u32]) -> Option<Image> {
    let mut best: Option<(u32, u32, &[u32])> = None;
    while let [width, height, rest @ ..] = numbers {
        let count = (*width as usize).checked_mul(*height as usize)?;
        if count == 0 || count > rest.len() {
            break;
        }
        let (pixels, next) = rest.split_at(count);
        let better = best.is_none_or(|(known, ..)| {
            if known >= ICON_EDGE {
                *width >= ICON_EDGE && *width < known
            } else {
                *width > known
            }
        });
        if better {
            best = Some((*width, *height, pixels));
        }
        numbers = next;
    }
    let (width, height, pixels) = best?;
    Some(Image {
        width,
        height,
        rgba: pixels
            .iter()
            .flat_map(|argb| {
                let [a, r, g, b] = argb.to_be_bytes();
                [r, g, b, a]
            })
            .collect(),
    })
}

/// Asks the window manager to bring this process's main window to the front.
pub(crate) fn focus_own() {
    let Some(server) = Server::connect() else {
        return;
    };
    let own = std::process::id();
    let windows = server.numbers(server.root, server.atoms._NET_CLIENT_LIST);
    let Some(window) = windows.into_iter().find(|window| {
        server.process(*window) == own
            // A popped-out page stays off the taskbar: not the main window.
            && !server
                .numbers(*window, server.atoms._NET_WM_STATE)
                .contains(&server.atoms._NET_WM_STATE_SKIP_TASKBAR)
    }) else {
        return;
    };
    // Source 2: asked for by the person, so the window manager does not only flash the taskbar.
    let message = ClientMessageEvent::new(
        32,
        window,
        server.atoms._NET_ACTIVE_WINDOW,
        [2, x11rb::CURRENT_TIME, 0, 0, 0],
    );
    let _ = server.connection.send_event(
        false,
        server.root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        message,
    );
    let _ = server.connection.flush();
}

#[cfg(test)]
mod icon_tests {
    use super::*;

    fn icon(edge: u32, colour: u32) -> Vec<u32> {
        let mut out = vec![edge, edge];
        out.extend(std::iter::repeat_n(colour, (edge * edge) as usize));
        out
    }

    #[test]
    fn the_smallest_icon_that_is_large_enough_is_used() {
        let all = [
            icon(16, 1),
            icon(128, 2),
            icon(64, 0x8011_2233),
            icon(32, 3),
        ]
        .concat();
        let picked = pick_icon(&all).expect("an icon");
        assert_eq!((picked.width, picked.height), (64, 64));
        assert_eq!(picked.rgba[..4], [0x11, 0x22, 0x33, 0x80]);
        let small = [icon(16, 1), icon(32, 2)].concat();
        assert_eq!(pick_icon(&small).map(|i| i.width), Some(32));
        assert_eq!(pick_icon(&[]), None);
        assert_eq!(pick_icon(&[64, 64, 1, 2]), None, "cut short");
    }
}
