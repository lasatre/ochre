//! The desktop Ochre's window stands on under Linux: whether the window can have a bar of its
//! own there, which buttons the desktop puts on a title bar, and the icon of an open window.

use std::path::Path;

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, PropMode};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::own_frame::Layout;

fn set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

/// The choice winit makes: Wayland wherever its socket is named.
pub(crate) fn wayland() -> bool {
    set("WAYLAND_DISPLAY") || set("WAYLAND_SOCKET")
}

/// Whether the window draws its own bar. On X11 the window manager has to move and resize the
/// window for it (`_NET_WM_MOVERESIZE`); one that can't keeps its own frame around Ochre, as
/// `OCHRE_SYSTEM_FRAME=1` asks for anywhere.
pub(crate) fn draws_own_frame() -> bool {
    if set("OCHRE_SYSTEM_FRAME") {
        return false;
    }
    // Without a display this is a headless run, which draws what a window would show.
    wayland() || !set("DISPLAY") || moves_windows().unwrap_or(false)
}

fn moves_windows() -> Option<bool> {
    let (x, screen) = RustConnection::connect(None).ok()?;
    let root = x.setup().roots.get(screen)?.root;
    let supported = x.intern_atom(false, b"_NET_SUPPORTED").ok()?;
    let wanted = x.intern_atom(false, b"_NET_WM_MOVERESIZE").ok()?;
    let (supported, wanted) = (supported.reply().ok()?.atom, wanted.reply().ok()?.atom);
    let atoms = x
        .get_property(false, root, supported, AtomEnum::ATOM, 0, 4096)
        .ok()?
        .reply()
        .ok()?;
    Some(atoms.value32()?.any(|atom| atom == wanted))
}

/// The X11 window behind a native handle.
pub(crate) fn x11_window(handle: raw_window_handle::WindowHandle<'_>) -> Option<u32> {
    match handle.as_raw() {
        raw_window_handle::RawWindowHandle::Xlib(w) => u32::try_from(w.window).ok(),
        raw_window_handle::RawWindowHandle::Xcb(w) => Some(w.window.get()),
        _ => None,
    }
}

/// Gives an open X11 window another icon: square images of ARGB pixels, or none for the one its
/// desktop entry names.
pub(crate) fn set_x11_icon(window: u32, images: &[(u32, Vec<u8>)]) -> Result<(), String> {
    let send = || -> Result<(), Box<dyn std::error::Error>> {
        let (x, _) = RustConnection::connect(None)?;
        let icon = x.intern_atom(false, b"_NET_WM_ICON")?.reply()?.atom;
        x.change_property32(
            PropMode::REPLACE,
            window,
            icon,
            AtomEnum::CARDINAL,
            &cardinals(images),
        )?
        .check()?;
        x.flush()?;
        Ok(())
    };
    send().map_err(|error| error.to_string())
}

fn cardinals(images: &[(u32, Vec<u8>)]) -> Vec<u32> {
    let mut out = Vec::new();
    for (px, rgba) in images {
        out.extend([*px, *px]);
        out.extend(
            rgba.as_chunks::<4>()
                .0
                .iter()
                .map(|&[r, g, b, a]| u32::from_be_bytes([a, r, g, b])),
        );
    }
    out
}

/// The desktops whose title bars follow GNOME's `button-layout`. Elsewhere the settings portal
/// may still answer with GNOME's default, a lone Close, that nobody there chose.
fn follows_gnome(desktops: &str) -> bool {
    desktops.split(':').any(|name| {
        ["gnome", "unity", "pantheon", "budgie", "ubuntu"]
            .iter()
            .any(|known| name.to_ascii_lowercase().starts_with(known))
    })
}

/// Reads the desktop's title bar buttons and follows them while the watch lives.
pub(crate) fn watch_buttons(
    config: Option<&Path>,
    tell: impl Fn(Layout) + Send + 'static,
) -> Option<rune::DesktopSettingWatch> {
    let desktops = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    if follows_gnome(&desktops) {
        return Some(rune::desktop_setting(
            "org.gnome.desktop.wm.preferences",
            "button-layout",
            move |value| {
                if let Some(layout) = value.as_str() {
                    tell(Layout::parse(layout));
                }
            },
        ));
    }
    if let Some(layout) = config.and_then(|dir| from_files(dir, &desktops)) {
        tell(layout);
    }
    None
}

/// KDE's own setting, else the one desktops leave for GTK's programs.
fn from_files(config: &Path, desktops: &str) -> Option<Layout> {
    let read = |file: &str| std::fs::read_to_string(config.join(file)).ok();
    let kde = desktops
        .split(':')
        .any(|name| name.eq_ignore_ascii_case("kde"));
    if kde && let Some(layout) = read("kwinrc").and_then(|text| kwin_layout(&text)) {
        return Some(layout);
    }
    let gtk = read("gtk-4.0/settings.ini").or_else(|| read("gtk-3.0/settings.ini"))?;
    ini(&gtk, "Settings", "gtk-decoration-layout").map(Layout::parse)
}

fn ini<'a>(text: &'a str, section: &str, key: &str) -> Option<&'a str> {
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            inside = name == section;
        } else if inside
            && let Some((name, value)) = line.split_once('=')
            && name.trim() == key
        {
            return Some(value.trim());
        }
    }
    None
}

/// KWin names each button with a letter: I minimizes, A maximizes, X closes. A side that was
/// never changed isn't written.
fn kwin_layout(text: &str) -> Option<Layout> {
    let side = |key| ini(text, "org.kde.kdecoration2", key);
    let (left, right) = (side("ButtonsOnLeft"), side("ButtonsOnRight"));
    if left.is_none() && right.is_none() {
        return None;
    }
    let names = |letters: &str| {
        let names: Vec<&str> = letters
            .chars()
            .filter_map(|c| match c {
                'I' => Some("minimize"),
                'A' => Some("maximize"),
                'X' => Some("close"),
                _ => None,
            })
            .collect();
        names.join(",")
    };
    Some(Layout::parse(&format!(
        "{}:{}",
        names(left.unwrap_or("MS")),
        names(right.unwrap_or("HIAX"))
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kwins_letters_name_the_buttons() {
        let text = "[Windows]\nButtonsOnLeft=A\n[org.kde.kdecoration2]\nButtonsOnLeft=XIA\nButtonsOnRight=H\n";
        assert_eq!(
            kwin_layout(text),
            Some(Layout::parse("close,minimize,maximize:"))
        );
        // Only the left side changed: the right one is KWin's default.
        let text = "[org.kde.kdecoration2]\nButtonsOnLeft=M\n";
        assert_eq!(
            kwin_layout(text),
            Some(Layout::parse(":minimize,maximize,close"))
        );
        assert_eq!(kwin_layout("[org.kde.kdecoration2]\ntheme=Breeze\n"), None);
    }

    #[test]
    fn a_desktop_without_a_setting_of_its_own_is_read_from_gtks() {
        let dir = crate::test_home::new("desktop");
        std::fs::create_dir_all(dir.join("gtk-3.0")).expect("folder");
        std::fs::write(
            dir.join("gtk-3.0/settings.ini"),
            "[Settings]\ngtk-theme-name=X\ngtk-decoration-layout = close:menu\n",
        )
        .expect("file");
        assert_eq!(
            from_files(dir.as_path(), "XFCE"),
            Some(Layout::parse("close:"))
        );
        assert_eq!(from_files(&dir.join("missing"), "KDE"), None);
    }

    #[test]
    fn only_gnomes_family_follows_gnomes_setting() {
        assert!(follows_gnome("ubuntu:GNOME"));
        assert!(follows_gnome("Budgie:GNOME"));
        assert!(!follows_gnome("KDE"));
        assert!(!follows_gnome(""));
    }

    #[test]
    fn an_icon_is_its_size_and_then_argb() {
        assert_eq!(
            cardinals(&[(1, vec![0x11, 0x22, 0x33, 0xff])]),
            [1, 1, 0xff11_2233]
        );
    }
}
