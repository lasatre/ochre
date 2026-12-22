//! The window-facing half of `html_render`: the capture drive, the page bootstrap and theme, the
//! protocol a page speaks and the proxy of the capture view.

pub mod bootstrap;
pub mod capture;
pub mod protocol;
#[cfg(not(target_arch = "wasm32"))]
pub mod proxy;
#[cfg(target_arch = "wasm32")]
#[path = "proxy_web.rs"]
pub mod proxy;
pub mod theme;

pub use ochre_wire::html_render::{COLUMN_WIDTH, MAX_TITLE_LENGTH};

use std::sync::Arc;

use crate::link::{BoxFut, PageLink};
use theme::Theme;

/// The window's side of the capture view: one hidden web view that renders every page.
pub trait HtmlHost: Send + Sync {
    /// Names the window behind this host across its connections; empty when it has no name.
    fn window(&self) -> &str {
        ""
    }
    /// The protocol link to the capture view, which the window makes on first use.
    fn capture_link(&self) -> BoxFut<'_, Result<Arc<dyn PageLink>, String>>;
    /// Closes the capture view (it is made again on next use).
    fn close_capture(&self) -> BoxFut<'_, ()>;
    /// The theme the window paints with now, or with `dark` as the appearance when one is given:
    /// what a page is shown in, so pictures match what the person sees.
    fn theme(&self, dark: Option<bool>) -> BoxFut<'_, Theme>;
    /// The hosts only a fake-IP DNS answered since the last call, with the address it gave.
    fn take_proxy_notes(&self) -> Vec<(String, String)>;
}
