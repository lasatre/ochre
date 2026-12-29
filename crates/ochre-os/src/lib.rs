//! Ochre's Windows-native pieces for SnapShots (T3's `apps/desktop/src/snapShot`): the both-Shift
//! (or other modifier pair) keyboard hook, the foreground window and its owner, a capture of a
//! window's pixels, its UI Automation tree, and the flash that shows which window was captured.
//! Unsafe code is allowed here only (ADR-021, amended); every unsafe block says why it is sound,
//! and the rest of Ochre sees the safe API below. On Linux the same comes from the X server and
//! AT-SPI; under Wayland only the desktop can do it (see `linux::portal`). Where there is no way
//! the functions answer "nothing".

pub mod chord;
pub mod clean_env;
pub mod compat_layer;
pub mod editors;
mod family;
pub mod file_manager;
pub mod host_power;
pub mod keys;
pub mod machine;
pub mod network;
pub mod private;
pub mod programs;
pub mod shell_env;
pub mod snapshot;
pub mod speech;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::{awake, console, listeners, processes};

/// A window of the test's own to capture (feature `scratch`).
#[cfg(all(windows, any(test, feature = "scratch")))]
pub use win::scratch;

/// How many hard links the file has (1 for an ordinary file); none when it cannot be read.
pub fn hard_link_count(path: &std::path::Path) -> Option<u32> {
    #[cfg(windows)]
    {
        win::links::hard_link_count(path)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let links = path.metadata().ok()?.nlink();
        Some(u32::try_from(links).unwrap_or(u32::MAX))
    }
}

/// Tells `tell` whether this session's screen is on, at once and at every change, until the
/// process ends; `false` when it cannot.
pub fn watch_display(tell: Box<dyn Fn(bool) + Send + Sync>) -> bool {
    #[cfg(windows)]
    {
        win::display::watch(tell)
    }
    #[cfg(target_os = "linux")]
    {
        linux::display::watch(tell)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        drop(tell);
        false
    }
}

/// The user's `PATH` as the registry stores it (`%VARIABLES%` unexpanded); `None` when unset or
/// off Windows.
pub fn user_path() -> Option<String> {
    #[cfg(windows)]
    {
        win::user_path::read()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Replaces the user's `PATH` and tells running programs it changed. Off Windows it fails.
pub fn set_user_path(value: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::user_path::write(value)
    }
    #[cfg(not(windows))]
    {
        let _ = value;
        Err("Only Windows keeps a user PATH.".into())
    }
}

/// Names this process to the taskbar, so its windows belong to the shortcut that carries the same
/// AppUserModelID. Call it before the first window. Off Windows it does nothing.
pub fn set_app_identity(app_id: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::identity::set(app_id)
    }
    #[cfg(not(windows))]
    {
        let _ = app_id;
        Ok(())
    }
}

/// A window's icons, changed while it is open. The window gets its own back when this is dropped.
/// Use it on the window's thread.
#[cfg(windows)]
pub struct WindowIcon(win::window_icon::Icons);

#[cfg(windows)]
impl WindowIcon {
    /// For the window with this handle (`HWND`).
    pub fn new(window: isize) -> Self {
        Self(win::window_icon::Icons::new(window))
    }

    /// Shows `small` in the title bar and `big` on the taskbar and in Alt+Tab, at most 256
    /// pixels a side. On an error the window keeps what it shows.
    pub fn show(&mut self, small: &Image, big: &Image) -> Result<(), String> {
        self.0.show(small, big)
    }
}

/// Gives what starts this program (on Windows its Start menu and taskbar shortcuts, on Linux its
/// desktop entry) another icon file, which has to lie right in `ours`; None gives it the
/// program's own icon back. An icon that is neither from `ours` nor the installer's (on Windows
/// its file name is `shipped`) stays. It waits for the disk.
#[cfg(any(windows, target_os = "linux"))]
pub fn set_shortcut_icon(
    ours: &std::path::Path,
    shipped: &str,
    icon: Option<&std::path::Path>,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::shortcut_icon::set(win::shortcut_icon::Change {
            exe: std::env::current_exe().map_err(|error| error.to_string())?,
            ours: ours.to_owned(),
            shipped: shipped.to_owned(),
            icon: icon.map(Into::into),
        })
    }
    #[cfg(target_os = "linux")]
    {
        let _ = shipped;
        linux::entry_icon::set(ours, icon)
    }
}

/// A desktop notification with the tag and group Windows replaces by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    /// The AppUserModelID the toast comes from.
    pub app_id: String,
    pub title: String,
    pub body: String,
    /// A later toast with the same tag and group takes the place of this one in Notification
    /// Center (Windows keeps at most 64 characters).
    pub tag: String,
    pub group: String,
    /// Stays up for 25 seconds instead of 7.
    pub long: bool,
}

/// Shows a silent toast; `on_activated` runs on a thread of the system's when it is clicked, so it
/// must only send a message. It gets what lets a window come to the front, where the desktop asks
/// for that. Blocks for the desktop's answer on Linux.
pub fn show_toast(
    toast: &Toast,
    on_activated: impl Fn(Option<String>) + Send + Sync + 'static,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::toast::show(toast, move || on_activated(None))
    }
    #[cfg(target_os = "linux")]
    {
        linux::notify::show(toast, std::sync::Arc::new(on_activated))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (toast, on_activated);
        Ok(())
    }
}

/// Takes a toast away that is not wanted any more. On Windows it stays in Notification Center.
pub fn close_toast(tag: &str, group: &str) {
    #[cfg(target_os = "linux")]
    linux::notify::close(tag, group);
    #[cfg(not(target_os = "linux"))]
    let _ = (tag, group);
}

/// Shows `count` on the app's icon in the dock, nothing for 0. Linux only: elsewhere the window
/// does it. Blocks for the bus.
pub fn set_badge(count: usize) {
    #[cfg(target_os = "linux")]
    linux::notify::badge(count);
    #[cfg(not(target_os = "linux"))]
    let _ = count;
}

/// What a Linux desktop knows Ochre by: its windows' class, the name of its desktop entry and the
/// name of its icon. They have to be the same for a window to get the icon.
pub const APP_ID: &str = "codes.ochre.desktop";

/// A line in the desktop entry Ochre writes, so that one of a package or of the user is never
/// taken for it.
pub const ENTRY_MARK: &str = "X-Ochre-Written=true";

pub use family::Family;

/// `tell` runs, on a thread of its own, when the desktop session or the machine is about to end.
/// Linux only: Windows tells the window or the console.
pub fn watch_session_end(tell: impl Fn() + Send + Sync + 'static) {
    #[cfg(target_os = "linux")]
    linux::session_end::watch(std::sync::Arc::new(tell));
    #[cfg(not(target_os = "linux"))]
    drop(tell);
}

/// The machine's half of [`watch_session_end`], for what goes on after a logout.
pub fn watch_shutdown(tell: impl Fn() + Send + Sync + 'static) {
    #[cfg(target_os = "linux")]
    linux::session_end::watch_shutdown(std::sync::Arc::new(tell));
    #[cfg(not(target_os = "linux"))]
    drop(tell);
}

/// Makes `command` start in a session of its own, so that closing the terminal it was started
/// from does not end it. Unix only: on Windows the way it is started decides.
pub fn detach(command: &mut std::process::Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `setsid` is safe to call between fork and exec, and touches no memory.
        unsafe {
            command.pre_exec(|| {
                // It fails only for a leader of a process group, which a new child is not.
                libc::setsid();
                Ok(())
            });
        }
    }
    #[cfg(not(unix))]
    let _ = command;
}

/// Asks the process to end (SIGTERM). Unix only.
#[cfg(unix)]
pub fn terminate(pid: u32) {
    // 0 and negative numbers would name whole groups of processes.
    if let Ok(pid) = i32::try_from(pid)
        && pid > 1
    {
        // SAFETY: `kill` takes no memory.
        unsafe { libc::kill(pid, libc::SIGTERM) };
    }
}

pub use ochre_wire::snapshot::{AccessibilityNode, AccessibilityState, Rect};

/// A top-level window and the program that owns it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowInfo {
    /// The window handle (`HWND`).
    pub id: isize,
    pub title: String,
    pub process_id: u32,
    /// The owner's executable; empty when it cannot be read.
    pub exe_path: String,
    /// What the program calls itself (X11's WM_CLASS); empty where windows have no such name.
    pub name: String,
    pub bounds: Rect,
}

impl WindowInfo {
    /// The owner's name as the shortcut reports it: the file name, `.exe` stripped (T3's
    /// `snapShotAppName`).
    pub fn app_name(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        let file = self
            .exe_path
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or_default()
            .trim();
        let stem = match file.len().checked_sub(4) {
            Some(at) if file.is_char_boundary(at) && file[at..].eq_ignore_ascii_case(".exe") => {
                &file[..at]
            }
            _ => file,
        };
        let stem = stem.trim();
        if stem.is_empty() { file } else { stem }.to_owned()
    }
}

/// The pixels of a window, RGBA, top row first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Limits of an accessibility read.
#[derive(Clone, Copy, Debug)]
pub struct TreeLimits {
    pub max_nodes: usize,
    pub max_depth: usize,
    pub budget: std::time::Duration,
}

/// The tree of a window and whether the limits cut it short.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tree {
    pub root: AccessibilityNode,
    pub truncated: bool,
}

/// A running keyboard watch; dropping it stops it.
pub struct KeyWatch {
    #[cfg(windows)]
    _inner: win::hook::Hook,
    #[cfg(target_os = "linux")]
    _inner: linux::Watch,
}

/// Starts watching for a deliberate press of `pair` (see [`chord`]); `on_press` runs on the
/// hook's thread, so it must return quickly (send a message, wake the UI). Keys are observed,
/// never blocked or altered, and injected (synthetic) key events are ignored.
pub fn watch_modifier_pair(
    pair: (u32, u32),
    on_press: impl Fn() + Send + Sync + 'static,
) -> Result<KeyWatch, String> {
    #[cfg(windows)]
    {
        Ok(KeyWatch {
            _inner: win::hook::start(pair, std::sync::Arc::new(on_press))?,
        })
    }
    #[cfg(target_os = "linux")]
    {
        let hook = linux::x11::start(pair, std::sync::Arc::new(on_press))?;
        Ok(KeyWatch {
            _inner: linux::Watch::Keys(hook),
        })
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (pair, on_press);
        Err("SnapShots capture is only available on Windows.".into())
    }
}

/// Asks the desktop for a shortcut of its own, where programs may not watch the keyboard
/// (Wayland). Returns at once; the person may be asked first. `tell` runs on another thread.
pub fn watch_desktop_shortcut(
    tell: impl Fn(ochre_wire::snapshot::DesktopShortcut) + Send + 'static,
) -> Result<KeyWatch, String> {
    #[cfg(target_os = "linux")]
    {
        let shortcut = linux::portal::watch(tell).map_err(|e| e.to_string())?;
        Ok(KeyWatch {
            _inner: linux::Watch::Desktop(shortcut),
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = tell;
        Err("This desktop has no shortcuts for other apps.".into())
    }
}

/// The window the user is working in.
pub fn foreground_window() -> Option<WindowInfo> {
    #[cfg(windows)]
    {
        win::window::foreground()
    }
    #[cfg(target_os = "linux")]
    {
        linux::x11::foreground()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// What is known of a window by handle.
pub fn window_info(id: isize) -> Option<WindowInfo> {
    #[cfg(windows)]
    {
        win::window::info(win::hwnd(id))
    }
    #[cfg(target_os = "linux")]
    {
        linux::x11::info(id)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = id;
        None
    }
}

/// The pixels of a window.
pub fn capture_window(id: isize) -> Option<Image> {
    #[cfg(windows)]
    {
        win::capture::capture(id)
    }
    #[cfg(target_os = "linux")]
    {
        linux::x11::capture(id)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = id;
        None
    }
}

/// The icon of the program at `exe_path`, as Explorer or the desktop's menu shows it. On Linux it
/// may be a desktop entry too.
pub fn file_icon(exe_path: &str) -> Option<Image> {
    #[cfg(windows)]
    {
        win::icon::of_file(exe_path)
    }
    #[cfg(target_os = "linux")]
    {
        linux::icons::of_file(exe_path)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = exe_path;
        None
    }
}

/// The icon of the program that owns `window`.
pub fn window_icon(window: &WindowInfo) -> Option<Image> {
    #[cfg(target_os = "linux")]
    {
        linux::x11::icon(window.id).or_else(|| file_icon(&window.exe_path))
    }
    #[cfg(not(target_os = "linux"))]
    {
        file_icon(&window.exe_path)
    }
}

/// A window's accessibility tree, with bounds relative to the window's own top-left corner (the
/// captured image's origin).
pub fn accessibility_tree(id: isize, limits: TreeLimits) -> Option<Tree> {
    #[cfg(windows)]
    {
        win::uia::tree(id, limits)
    }
    #[cfg(target_os = "linux")]
    {
        linux::atspi::tree(&linux::x11::info(id)?, limits)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (id, limits);
        None
    }
}

/// Brings this process's main window to the front (T3 shows itself after a capture).
pub fn focus_own_window() {
    #[cfg(windows)]
    win::window::focus_own();
    #[cfg(target_os = "linux")]
    linux::x11::focus_own();
}

/// A brief white wash over `bounds`, fading out, that does not take focus or input (T3's
/// `showWindowsCaptureOverlay`). Returns at once; the overlay runs on a thread of its own.
pub fn flash(bounds: Rect) {
    #[cfg(windows)]
    win::flash::flash(bounds);
    #[cfg(target_os = "linux")]
    linux::x11::flash(bounds);
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = bounds;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_names_drop_the_exe_extension_like_t3() {
        let named = |path: &str| {
            WindowInfo {
                id: 1,
                title: String::new(),
                process_id: 1,
                exe_path: path.into(),
                name: String::new(),
                bounds: Rect::default(),
            }
            .app_name()
        };
        assert_eq!(named(r"C:\Program Files\Foo\Foo App.EXE"), "Foo App");
        assert_eq!(named("C:/x/notepad.exe"), "notepad");
        assert_eq!(named("tool"), "tool");
        assert_eq!(named(".exe"), ".exe");
        assert_eq!(named(""), "");
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use crate::win::scratch::Scratch;

    #[test]
    fn a_windows_pixels_and_accessibility_tree_come_out_of_its_own_scratch_window() {
        let scratch = Scratch::open("Ochre scratch window");
        let image = capture_window(scratch.id).expect("captured");
        assert_eq!((image.width, image.height), (320, 200));
        assert_eq!(image.rgba.len(), 320 * 200 * 4);
        assert!(image.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        // The client area is the window colour, not black: the window really was drawn.
        assert!(
            image
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[0] > 200 && p[1] > 200 && p[2] > 200)
                .count()
                > 1000,
            "the capture is blank"
        );

        let tree = accessibility_tree(
            scratch.id,
            TreeLimits {
                max_nodes: 500,
                max_depth: 20,
                budget: std::time::Duration::from_secs(5),
            },
        )
        .expect("tree");
        assert_eq!(tree.root.role, "window");
        assert_eq!(tree.root.name.as_deref(), Some("Ochre scratch window"));
        fn find<'a>(n: &'a AccessibilityNode, name: &str) -> Option<&'a AccessibilityNode> {
            if n.name.as_deref() == Some(name) {
                return Some(n);
            }
            n.children.iter().find_map(|c| find(c, name))
        }
        let label = find(&tree.root, "hello snapshot").expect("the label is in the tree");
        assert_eq!(label.role, "static_text");
        let button = find(&tree.root, "Press me").expect("the button is in the tree");
        assert_eq!(button.role, "button");
        let b = button.bounds.expect("bounds");
        // Bounds are relative to the captured image, inside it.
        assert!(
            b.x >= 0 && b.y >= 0 && b.x + b.width <= 320 && b.y + b.height <= 200,
            "{b:?}"
        );
        // The node limit cuts a tree short and says so.
        let cut = accessibility_tree(
            scratch.id,
            TreeLimits {
                max_nodes: 2,
                max_depth: 20,
                budget: std::time::Duration::from_secs(5),
            },
        )
        .expect("tree");
        assert!(cut.truncated);
        // Reading the foreground window, whichever it is, does not fail.
        let _ = foreground_window();
        // The scratch window reports its owner: this test's executable.
        let info = win::window::info(win::hwnd(scratch.id)).expect("info");
        assert_eq!(info.title, "Ochre scratch window");
        assert_eq!(info.process_id, std::process::id());
        assert!(
            info.app_name().starts_with("ochre_os"),
            "{}",
            info.app_name()
        );
    }

    #[test]
    fn a_programs_icon_comes_out_as_pixels() {
        let icon = file_icon(r"C:\Windows\explorer.exe").expect("explorer has an icon");
        assert!(icon.width >= 16 && icon.width == icon.height);
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
        let painted = icon
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] > 0)
            .count();
        assert!(painted > 50, "the icon is blank");
        assert!(file_icon(r"C:\no\such\program.exe").is_none_or(|i| i.width > 0));
    }

    #[test]
    fn the_keyboard_watch_starts_and_stops() {
        // Starting hooks the keyboard for the test's duration and sends no input: the press
        // logic itself is tested in `chord`.
        let watch = watch_modifier_pair(chord::SHIFT, || {}).expect("hook");
        assert!(
            watch_modifier_pair(chord::SHIFT, || {}).is_err(),
            "one watch at a time"
        );
        drop(watch);
        drop(watch_modifier_pair(chord::SHIFT, || {}).expect("hook again"));
    }

    #[test]
    fn the_flash_runs_without_taking_focus() {
        flash(Rect {
            x: 200,
            y: 200,
            width: 40,
            height: 40,
        });
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

#[cfg(test)]
mod link_tests {
    #[test]
    fn a_second_name_raises_the_link_count() {
        let scratch = tempfile::tempdir().expect("dir");
        let dir = scratch.path().to_owned();
        let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
        std::fs::write(&a, "x").expect("write");
        assert_eq!(super::hard_link_count(&a), Some(1));
        std::fs::hard_link(&a, &b).expect("link");
        assert_eq!(super::hard_link_count(&a), Some(2));
        assert_eq!(super::hard_link_count(&dir.join("none")), None);
    }
}
