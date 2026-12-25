//! What SnapShots need from an X server: the window in use, its pixels and icon, the keyboard as
//! it is, and a cue over the captured window. Keys are only watched, never grabbed. Under
//! Wayland the X server sees only its own programs, so none of this is used there.

mod flash;
mod hook;
mod keyboard;
mod window;

pub(crate) use flash::flash;
pub(crate) use hook::{Hook, start};
pub(crate) use keyboard::key_down;
pub(crate) use window::{capture, focus_own, foreground, icon, info};

use x11rb::connection::Connection as _;
use x11rb::rust_connection::RustConnection;

x11rb::atom_manager! {
    /// The names this module asks for.
    pub(crate) Atoms: AtomsCookie {
        UTF8_STRING,
        WM_STATE,
        _GTK_FRAME_EXTENTS,
        _NET_ACTIVE_WINDOW,
        _NET_CLIENT_LIST,
        _NET_WM_ICON,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WM_STATE,
        _NET_WM_STATE_SKIP_TASKBAR,
        _NET_WM_WINDOW_OPACITY,
    }
}

/// A connection to the X server of this session.
struct Server {
    connection: RustConnection,
    root: u32,
    atoms: Atoms,
}

impl Server {
    fn connect() -> Option<Self> {
        #[cfg(not(test))]
        let display = if super::wayland() {
            return None;
        } else {
            None
        };
        #[cfg(test)]
        let display = Some(tests::display()?);
        let (connection, screen) = x11rb::connect(display).ok()?;
        let root = connection.setup().roots.get(screen)?.root;
        let atoms = Atoms::new(&connection).ok()?.reply().ok()?;
        Some(Self {
            connection,
            root,
            atoms,
        })
    }
}

#[cfg(test)]
mod tests;
