//! A page's protocol connection and the hosts that own web views (T3's `preview_*` tools run
//! over them).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use ochre_core::ThreadId;
use serde_json::Value;
use tokio::sync::broadcast;

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub use ochre_wire::cdp::CdpEvent;

/// A page's protocol connection, usable from any thread.
pub trait PageLink: Send + Sync {
    /// Sends a command to the page; the answer is its result object.
    fn send(&self, method: &str, params: Value) -> BoxFut<'_, Result<Value, String>>;
    /// Every event the page raises from now on (domains must be enabled to raise them).
    fn events(&self) -> broadcast::Receiver<CdpEvent>;
}

/// The window that shows the tabs.
pub trait PreviewHost: Send + Sync {
    /// Names the window behind this host across its connections; empty when it has no name.
    fn window(&self) -> &str {
        ""
    }
    /// Opens a tab in the thread on `url` (already normalized) in the browser profile `profile`
    /// and says whether to show it; returns the new tab's id.
    fn open_tab(
        &self,
        thread: &ThreadId,
        url: Option<&str>,
        show: bool,
        profile: &str,
    ) -> BoxFut<'_, Result<String, String>>;
    /// Makes sure the tab has a live page and connects to it.
    fn attach(&self, thread: &ThreadId, tab: &str)
    -> BoxFut<'_, Result<Arc<dyn PageLink>, String>>;
    fn navigate(&self, thread: &ThreadId, tab: &str, url: &str) -> BoxFut<'_, Result<(), String>>;
    fn close_tab(&self, thread: &ThreadId, tab: &str) -> BoxFut<'_, ()>;
    fn set_appearance(&self, thread: &ThreadId, tab: &str, appearance: &str) -> BoxFut<'_, ()>;
    fn set_viewport(
        &self,
        thread: &ThreadId,
        tab: &str,
        viewport: ochre_wire::preview::Viewport,
    ) -> BoxFut<'_, ()>;
    /// Whether a window shows the tab right now.
    fn is_shown(&self, tab: &str) -> bool;
    /// Draws the agent's pointer over the page is up to the page (see `page.rs`); this brings
    /// the tab to the user's eye when an agent starts working in it.
    fn reveal(&self, thread: &ThreadId, tab: &str) -> BoxFut<'_, ()>;
}
