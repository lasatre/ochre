//! A safe WebView2 child window for Ochre's preview browser.
//!
//! The UI talks to a [`View`] made by a [`ViewFactory`]; tests use [`fake::FakeFactory`]. The
//! WebView2 glue (`wry`) lives behind `cfg(windows)` in [`wry_view`]; everything here is safe
//! code and everything runs on the UI thread, where WebView2 requires it.

#[cfg(windows)]
pub mod cdp;
pub mod fake;
#[cfg(windows)]
pub mod wry_view;

use std::rc::Rc;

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
    /// A find in the page: the match shown (1-based, 0 for none) of this many.
    FindResult {
        active: u32,
        matches: u32,
    },
}

pub type EventSink = Rc<dyn Fn(ViewEvent)>;

/// What a new view starts with.
#[derive(Clone, Default)]
pub struct ViewSpec {
    /// Names the view to the debugging session.
    pub tab_id: String,
    pub url: Option<String>,
    /// Page zoom, color scheme (`light`, `dark`, none for the system's) and emulated size
    /// (`width`, `height`, `scale`) to start with.
    pub zoom: f64,
    pub color_scheme: String,
    pub device: Option<(u32, u32, f32)>,
    /// A private session that keeps nothing.
    pub incognito: bool,
    /// Shortcuts (`mod+l`) the view forwards as [`ViewEvent::Key`] instead of letting the page
    /// handle them.
    pub forward_keys: Vec<String>,
    /// Called from any thread when the view has something for `deliver_pending` to hand over.
    pub wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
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
    fn open_devtools(&self);
    fn clear_cookies(&self);
    fn clear_cache(&self);
    /// Finds `text` in the page and shows a match; results arrive as `FindResult`.
    fn find(&self, text: &str, forward: bool, new_session: bool);
    fn stop_find(&self);
    /// Gives the page keyboard focus.
    fn focus(&self);
    /// Takes keyboard focus back to the window's own UI.
    fn focus_parent(&self);
    /// Turns what the view collected off the callbacks' thread into events; the UI calls it
    /// after the `wake` it gave.
    fn deliver_pending(&self);
}

/// Makes views; `Err` says why it cannot (no WebView2 runtime, no window yet).
pub trait ViewFactory {
    fn create(&self, spec: ViewSpec, sink: EventSink) -> Result<Box<dyn View>, String>;
}

/// The port Chromium's remote debugging protocol listens on for views made by the WebView2
/// factory whose data folder is `data_dir`, once the first view started.
pub fn debugging_port(data_dir: &std::path::Path) -> Option<u16> {
    let file = data_dir.join("EBWebView").join("DevToolsActivePort");
    std::fs::read_to_string(file)
        .ok()?
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()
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
    fn error_names_come_out_of_the_error_page() {
        assert_eq!(
            error_name("Hmmm… can't reach this page\nERR_CONNECTION_REFUSED\nTry:"),
            "ERR_CONNECTION_REFUSED"
        );
        assert_eq!(error_name("nothing here"), "");
    }

    #[test]
    fn the_debugging_port_is_the_first_line_of_the_port_file() {
        let dir = std::env::temp_dir().join(format!("ochre-wv-port-{}", std::process::id()));
        let inner = dir.join("EBWebView");
        std::fs::create_dir_all(&inner).unwrap_or_default();
        std::fs::write(
            inner.join("DevToolsActivePort"),
            "53742\n/devtools/browser/x",
        )
        .unwrap_or_default();
        assert_eq!(debugging_port(&dir), Some(53742));
        std::fs::remove_dir_all(&dir).unwrap_or_default();
        assert_eq!(debugging_port(&dir), None);
    }
}
