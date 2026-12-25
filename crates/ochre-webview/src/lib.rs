//! A safe WebView2 child window for Ochre's preview browser.
//!
//! The UI talks to a [`View`] made by a [`ViewFactory`]; tests use [`fake::FakeFactory`]. The
//! WebView2 glue (`wry`) lives behind `cfg(windows)` in [`wry_view`]; everything here is safe
//! code and everything runs on the UI thread, where WebView2 requires it.
//!
//! On Linux a page is a headless Chromium's ([`chromium`]): no window of its own, so the UI
//! paints its pictures ([`View::paint_to`]) and sends it the input ([`View::input`]).

#[cfg(windows)]
pub mod auth;
#[cfg(windows)]
pub mod cdp;
#[cfg(target_os = "linux")]
pub mod chromium;
pub mod fake;
mod painted;
#[cfg(windows)]
pub mod wry_view;

use std::rc::Rc;

pub use painted::{
    Button, FrameSink, Input, Install, KeyStroke, MenuTarget, Mods, PageDialog, Problem,
};
pub use raw_window_handle::WindowHandle;

/// Lends a window's native handle to the closure it is given.
pub type ParentWindow = Rc<dyn Fn(&mut dyn for<'a> FnMut(WindowHandle<'a>))>;

/// The `HWND` in a window's native handle.
#[cfg(windows)]
pub fn window_id(handle: WindowHandle<'_>) -> Option<isize> {
    match handle.as_raw() {
        raw_window_handle::RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
        _ => None,
    }
}

/// Where a view sits in its parent window, in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Bounds {
    /// The rect in physical pixels (`logical` times the display scale), rounded as the window
    /// system wants it.
    pub fn physical(self, scale: f32) -> (i32, i32, u32, u32) {
        let s = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        (
            (self.x * s).round() as i32,
            (self.y * s).round() as i32,
            (self.width * s).round().max(0.0) as u32,
            (self.height * s).round().max(0.0) as u32,
        )
    }
}

/// What a view reports. Events arrive on the UI thread, from inside the platform's message loop.
#[derive(Clone, Debug, PartialEq)]
pub enum ViewEvent {
    /// A top-level navigation began; the page is loading.
    Navigating(String),
    /// The page finished loading (also after a failed load, which then follows as `Failed`).
    Loaded(String),
    /// The address changed without a load (history API, hash).
    UrlChanged,
    Title(String),
    /// The page's icon address.
    Favicon(String),
    /// The page asked for a new window; the view refused it.
    NewWindow(String),
    /// A navigation failed: the address that was asked for and the browser's error name
    /// (`ERR_CONNECTION_REFUSED`), empty when it could not be read.
    Failed {
        url: String,
        description: String,
    },
    /// A navigation turned into a file download.
    Download {
        url: String,
        file_name: String,
        /// Where the browser is saving it.
        saved_to: String,
    },
    /// A shortcut the page would have swallowed, as the key rules write it (`mod+l`).
    Key(String),
    /// The page took (`true`) or lost the keyboard.
    Focus(bool),
    /// A sandboxed view's page posted this text (`window.ipc.postMessage`); the host reads it as
    /// untrusted input.
    Page(String),
    /// A person used the page (a press, a key, the wheel); input a script sent does not count.
    Input,
    /// The page asked for an HTTP sign-in (Basic or Digest): the site that asks and what it says
    /// (the realm), held until `answer_auth` with this `id`.
    AuthRequired {
        id: u64,
        origin: String,
        realm: String,
    },
    /// A find in the page: the match shown (1-based, 0 for none) of this many.
    FindResult {
        active: u32,
        matches: u32,
    },
    /// A painted page wants something of the UI that a page window does itself.
    Painted(PageAsks),
}

/// What only a painted page (see [`View::paint_to`]) asks of the UI.
#[derive(Clone, Debug, PartialEq)]
pub enum PageAsks {
    /// The pointer's shape over the page, as CSS names it.
    Cursor(String),
    /// Text a person copied in the page.
    Copied(String),
    /// A right press the page left to the browser.
    Menu(MenuTarget),
    /// The page waits for an answer to this; none when it no longer does.
    Dialog(Option<PageDialog>),
    /// The page asked for files.
    Files { multiple: bool },
    /// [`View::focus`] was called.
    Focus,
}

pub type EventSink = Rc<dyn Fn(ViewEvent)>;

/// The answer to one protocol call: its result object, or what went wrong.
pub type CdpReply = Box<dyn FnOnce(Result<serde_json::Value, String>)>;

/// Handles one protocol event: its parameters and the session it came from (none for the page).
pub type CdpEventHandler = Rc<dyn Fn(serde_json::Value, Option<String>)>;

/// What a view runs under when it renders pages an agent wrote: no access to Ochre (no page
/// script of ours, no developer tools, no new windows, no downloads), a private session, only
/// the loopback proxy as its network, and no navigation off the page's own address. The page's
/// own IPC posts arrive as [`ViewEvent::Page`] for the host to check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sandbox {
    /// The SOCKS5 proxy on the loopback every request goes through, which refuses private
    /// addresses.
    pub proxy_port: u16,
    /// The only origin (`http://host`) the view's top document may be at, besides `about:blank`.
    pub origin: String,
}

/// What a new view starts with.
#[derive(Clone, Default)]
pub struct ViewSpec {
    /// The tab the view belongs to.
    pub tab_id: String,
    pub url: Option<String>,
    /// Page zoom, color scheme (`light`, `dark`, none for the system's) and emulated size
    /// (`width`, `height`, `scale`) to start with.
    pub zoom: f64,
    pub color_scheme: String,
    pub device: Option<(u32, u32, f32)>,
    /// The folder this view's cookies and logins live in (a browser profile). Views with the
    /// same folder share them; none uses the platform's default.
    pub data_dir: Option<std::path::PathBuf>,
    /// A private session that keeps nothing.
    pub incognito: bool,
    /// Shortcuts (`mod+l`) the view forwards as [`ViewEvent::Key`] instead of letting the page
    /// handle them.
    pub forward_keys: Vec<String>,
    /// Called from any thread when the view has something for `deliver_pending` to hand over.
    pub wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    /// Runs the view sandboxed (see [`Sandbox`]).
    pub sandbox: Option<Sandbox>,
}

/// One embedded browser page. Every method is a request; results come back as events.
pub trait View {
    fn set_bounds(&self, bounds: Bounds, scale: f32);
    fn set_visible(&self, visible: bool);
    fn load_url(&self, url: &str);
    fn go_back(&self);
    fn go_forward(&self);
    fn reload(&self);
    fn stop(&self);
    /// Runs a script in the page.
    fn evaluate(&self, script: &str);
    /// The page's current address.
    fn url(&self) -> Option<String>;
    fn can_go_back(&self) -> bool;
    fn can_go_forward(&self) -> bool;
    /// Page zoom (1.0 is 100%).
    fn set_zoom(&self, factor: f64);
    /// Tells pages which color scheme to prefer (`light`, `dark`; empty follows the system).
    fn set_color_scheme(&self, scheme: &str);
    /// Emulates a device of this CSS size (`width`, `height`) shown at `scale`; none ends it.
    fn set_device(&self, device: Option<(u32, u32, f32)>);
    fn hard_reload(&self);
    /// Mutes or unmutes the page's audio.
    fn set_muted(&self, muted: bool);
    fn open_devtools(&self);
    fn clear_cookies(&self);
    fn clear_cache(&self);
    /// Finds `text` in the page and shows a match; results arrive as `FindResult`.
    fn find(&self, text: &str, forward: bool, new_session: bool);
    fn stop_find(&self);
    /// Sends the page a Chrome DevTools Protocol command (to one of its attached sessions when
    /// `session` is given); `reply` runs once, on the UI thread, with the result object.
    fn cdp_send(
        &self,
        method: &str,
        params: serde_json::Value,
        session: Option<&str>,
        reply: CdpReply,
    );
    /// Calls `handler` for every protocol `event` the page raises; the event's domain must be
    /// enabled first.
    fn cdp_subscribe(&self, event: &str, handler: CdpEventHandler);
    /// Moves the page into another window (it keeps loading and stays interactive). Its bounds
    /// are then in that window's coordinates.
    fn move_to(&self, parent: &ParentWindow);
    /// Answers a held HTTP sign-in request with a user name and password, or cancels it.
    fn answer_auth(&self, id: u64, credentials: Option<(String, String)>);
    /// Gives the page keyboard focus.
    fn focus(&self);
    /// Takes keyboard focus back to the window's own UI.
    fn focus_parent(&self);
    /// Turns what the view collected off the callbacks' thread into events; the UI calls it
    /// after the `wake` it gave.
    fn deliver_pending(&self);
    /// Shows a page that has no window of its own through `sink`, while it is visible; false
    /// when the page paints itself. The methods below are for such a page.
    fn paint_to(&self, sink: FrameSink) -> bool {
        let _ = sink;
        false
    }
    /// What a person did over the page.
    fn input(&self, input: Input) {
        let _ = input;
    }
    /// Answers the dialog the page waits for: agreed or not, and a prompt's text.
    fn answer_dialog(&self, agreed: bool, text: &str) {
        let _ = (agreed, text);
    }
    /// Gives the page the files it asked for; none cancels.
    fn choose_files(&self, files: Vec<std::path::PathBuf>) {
        let _ = files;
    }
}

/// Makes views; `Err` says why it cannot (no WebView2 runtime, no window yet).
pub trait ViewFactory {
    fn create(&self, spec: ViewSpec, sink: EventSink) -> Result<Box<dyn View>, String>;
    /// Hands over what arrived for the views; the UI calls it on its thread after a wake.
    fn pump(&self) {}
    /// Why no page can be shown, once that is known.
    fn problem(&self) -> Option<Problem> {
        None
    }
    /// Downloads a browser, after a person asked for it.
    fn install(&self) {}
    fn installing(&self) -> Install {
        Install::Idle
    }
}

/// The site that asks for a sign-in (`http://host:port` of the request's address) and the realm
/// its challenge names (`Basic realm="Staging"`), empty when it names none.
pub fn challenge_parts(uri: &str, challenge: &str) -> (String, String) {
    let origin = match uri.split_once("://") {
        Some((scheme, rest)) => {
            let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
            let host = authority
                .rsplit_once('@')
                .map_or(authority, |(_, host)| host);
            format!("{scheme}://{host}")
        }
        None => uri.to_owned(),
    };
    let realm = challenge
        .find("realm=")
        .map(|at| &challenge[at + "realm=".len()..])
        .map(|rest| match rest.strip_prefix('"') {
            Some(quoted) => quoted.split('"').next().unwrap_or_default(),
            None => rest.split([',', ' ']).next().unwrap_or_default(),
        })
        .unwrap_or_default()
        .to_owned();
    (origin, realm)
}

/// The error name Chromium's error page shows (`ERR_CONNECTION_REFUSED`) in the text it renders.
pub fn error_name(page_text: &str) -> String {
    let Some(start) = page_text.find("ERR_") else {
        return String::new();
    };
    page_text[start..]
        .chars()
        .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_')
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_bounds_scale_and_round() {
        let b = Bounds {
            x: 240.4,
            y: 44.0,
            width: 560.0,
            height: 300.2,
        };
        assert_eq!(b.physical(1.5), (361, 66, 840, 450));
        assert_eq!(b.physical(0.0), (240, 44, 560, 300));
    }

    #[test]
    fn a_challenge_names_its_origin_and_realm() {
        assert_eq!(
            challenge_parts(
                "http://user@127.0.0.1:8765/secret/x?y=1",
                "Basic realm=\"Staging area\""
            ),
            (
                "http://127.0.0.1:8765".to_owned(),
                "Staging area".to_owned()
            )
        );
        assert_eq!(
            challenge_parts(
                "https://a.test/",
                "Digest qop=\"auth\", realm=\"r1\", nonce=\"x\""
            ),
            ("https://a.test".to_owned(), "r1".to_owned())
        );
        assert_eq!(
            challenge_parts("https://a.test", "Basic"),
            ("https://a.test".to_owned(), String::new())
        );
    }

    #[test]
    fn error_names_come_out_of_the_error_page() {
        assert_eq!(
            error_name("Hmmm… can't reach this page\nERR_CONNECTION_REFUSED\nTry:"),
            "ERR_CONNECTION_REFUSED"
        );
        assert_eq!(error_name("nothing here"), "");
    }
}
