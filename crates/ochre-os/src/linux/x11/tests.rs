//! Against an X server of the tests' own, never the one a person works on.
#![expect(clippy::unwrap_used, reason = "tests")]

use std::io::BufRead;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use x11rb::protocol::composite::{ConnectionExt as _, Redirect};
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt as _, CreateWindowAux, InputFocus, PropMode, StackMode, WindowClass,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::*;
use crate::{Image, Rect, chord};

/// The server the tests share, started once; `None` when `Xvfb` is not installed.
pub(super) fn display() -> Option<&'static str> {
    static XVFB: OnceLock<Option<(String, RustConnection)>> = OnceLock::new();
    XVFB.get_or_init(|| {
        // `-terminate`: it ends with its last client, which is this process.
        let mut server = Command::new("Xvfb")
            .args(["-displayfd", "1", "-terminate", "-nolisten", "tcp"])
            .args(["-screen", "0", "800x600x24"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut number = String::new();
        std::io::BufReader::new(server.stdout.take()?)
            .read_line(&mut number)
            .ok()?;
        let name = format!(":{}", number.trim());
        let (keep, _) = x11rb::connect(Some(&name)).ok()?;
        std::thread::spawn(move || server.wait());
        Some((name, keep))
    })
    .as_ref()
    .map(|(name, _)| name.as_str())
}

/// One test at a time: they share a screen, a keyboard and the focus.
fn server() -> Option<(MutexGuard<'static, ()>, Server)> {
    static ONE: Mutex<()> = Mutex::new(());
    let turn = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let server = Server::connect();
    if server.is_none() {
        eprintln!("skipped: these tests need `Xvfb`");
    }
    server.map(|server| (turn, server))
}

fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < until, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl Server {
    fn open(&self, bounds: Rect, colour: u32, title: &str) -> u32 {
        let window = self.connection.generate_id().unwrap();
        self.connection
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                self.root,
                bounds.x as i16,
                bounds.y as i16,
                bounds.width as u16,
                bounds.height as u16,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new().background_pixel(colour),
            )
            .unwrap();
        self.connection
            .change_property8(
                PropMode::REPLACE,
                window,
                self.atoms._NET_WM_NAME,
                self.atoms.UTF8_STRING,
                title.as_bytes(),
            )
            .unwrap();
        self.connection
            .change_property8(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_CLASS,
                AtomEnum::STRING,
                b"scratch\0Scratch\0",
            )
            .unwrap();
        self.connection.map_window(window).unwrap();
        self.settle();
        window
    }

    /// Returns when the server has done everything asked of it.
    fn settle(&self) {
        self.connection.sync().unwrap();
    }

    fn key(&self, keycode: u8, down: bool) {
        // 2 and 3 are the core protocol's KeyPress and KeyRelease.
        self.connection
            .xtest_fake_input(if down { 2 } else { 3 }, keycode, 0, x11rb::NONE, 0, 0, 0)
            .unwrap();
        self.settle();
    }
}

const BOUNDS: Rect = Rect {
    x: 40,
    y: 30,
    width: 120,
    height: 80,
};

fn all(image: &Image, rgb: [u8; 3]) -> bool {
    image
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .all(|p| *p == [rgb[0], rgb[1], rgb[2], 255])
}

#[test]
fn the_window_in_use_is_found_with_its_owner_title_and_pixels() {
    let Some((_turn, server)) = server() else {
        return;
    };
    let window = server.open(BOUNDS, 0x0011_88ff, "Größe – notes");
    server
        .connection
        .set_input_focus(InputFocus::POINTER_ROOT, window, x11rb::CURRENT_TIME)
        .unwrap();
    server.settle();
    let info = foreground().unwrap();
    assert_eq!(info.id, window as isize);
    assert_eq!(info.title, "Größe – notes");
    assert_eq!(info.app_name(), "Scratch");
    assert_eq!(info.process_id, std::process::id());
    assert!(info.exe_path.contains("ochre_os"), "{}", info.exe_path);
    assert_eq!(info.bounds, BOUNDS);
    let image = capture(info.id).unwrap();
    assert_eq!((image.width, image.height), (120, 80));
    assert!(all(&image, [0x11, 0x88, 0xff]));
    server.connection.destroy_window(window).unwrap();
    server.settle();
    assert!(capture(info.id).is_none(), "a closed window has no picture");
}

#[test]
fn a_covered_window_is_whole_where_a_compositor_keeps_it() {
    let Some((_turn, server)) = server() else {
        return;
    };
    let window = server.open(BOUNDS, 0x0000_ff00, "below");
    server
        .connection
        .composite_redirect_window(window, Redirect::AUTOMATIC)
        .unwrap()
        .check()
        .unwrap();
    let cover = server.open(BOUNDS, 0x00ff_0000, "above");
    server
        .connection
        .configure_window(
            cover,
            &x11rb::protocol::xproto::ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
        )
        .unwrap();
    server.settle();
    assert!(all(&capture(window as isize).unwrap(), [0, 0xff, 0]));
    server.connection.destroy_window(cover).unwrap();
    server.connection.destroy_window(window).unwrap();
    server.settle();
}

#[test]
fn what_hangs_off_the_screen_is_black_and_the_rest_in_its_place() {
    let Some((_turn, server)) = server() else {
        return;
    };
    let window = server.open(Rect { x: -20, ..BOUNDS }, 0x00ff_ffff, "edge");
    let image = capture(window as isize).unwrap();
    assert_eq!((image.width, image.height), (120, 80));
    let red = |x: usize| image.rgba[x * 4];
    assert_eq!((red(19), red(20), red(119)), (0, 0xff, 0xff));
    server.connection.destroy_window(window).unwrap();
    server.settle();
}

#[test]
fn both_shifts_are_noticed_and_typing_is_not() {
    let Some((_turn, server)) = server() else {
        return;
    };
    // The places of both Shift keys and of A on every PC keyboard.
    const LEFT: u8 = 50;
    const RIGHT: u8 = 62;
    const A: u8 = 38;
    let presses = Arc::new(AtomicUsize::new(0));
    let count = presses.clone();
    let hook = start(
        chord::SHIFT,
        Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }),
    )
    .unwrap();
    let play = |keys: &[(u8, bool)]| {
        keys.iter()
            .for_each(|(code, down)| server.key(*code, *down))
    };
    // Capitals typed with one Shift after the other.
    play(&[(LEFT, true), (A, true), (A, false), (RIGHT, true)]);
    play(&[(LEFT, false), (RIGHT, false)]);
    // On purpose, twice.
    for _ in 0..2 {
        play(&[(LEFT, true), (RIGHT, true), (RIGHT, false), (LEFT, false)]);
    }
    eventually("two presses arrive", || presses.load(Ordering::SeqCst) >= 2);
    assert_eq!(presses.load(Ordering::SeqCst), 2);
    drop(hook);
    play(&[(LEFT, true), (RIGHT, true), (RIGHT, false), (LEFT, false)]);
    assert_eq!(presses.load(Ordering::SeqCst), 2, "the watch ended");
}

#[test]
fn a_held_key_is_seen_until_it_is_let_go() {
    let Some((_turn, server)) = server() else {
        return;
    };
    let d = crate::keys::virtual_key("d").unwrap();
    assert_eq!(key_down(d), Some(false));
    server.key(40, true);
    assert_eq!(key_down(d), Some(true));
    server.key(40, false);
    assert_eq!(key_down(d), Some(false));
}

#[test]
fn the_flash_covers_the_window_takes_no_focus_and_goes_away() {
    let Some((_turn, server)) = server() else {
        return;
    };
    let covers = || {
        let tree = server.connection.query_tree(server.root).unwrap().reply();
        tree.unwrap().children.into_iter().any(|window| {
            let at = |w| server.connection.get_geometry(w).ok()?.reply().ok();
            at(window).is_some_and(|g| (g.x, g.y, g.width, g.height) == (40, 30, 120, 80))
        })
    };
    let focus = || {
        let focus = server.connection.get_input_focus().unwrap().reply();
        focus.unwrap().focus
    };
    let before = focus();
    flash(BOUNDS);
    eventually("the flash shows", covers);
    assert_eq!(focus(), before);
    eventually("the flash ends", || !covers());
}
