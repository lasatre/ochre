//! T3's agent browser tools (`preview_*`) over Ochre's native preview tabs.
//!
//! The web views live on the UI thread; this module is plain async Rust that drives one through
//! a [`PageLink`] (the Chrome DevTools Protocol, marshalled to the UI thread by whoever
//! implements [`PreviewHost`]). T3 does the same work in `ServerBrowser.ts` /
//! `ServerBrowserPage.ts` with Playwright; here the snapshot, the actionability checks and the
//! input are built on CDP directly.

mod control;
mod errors;
mod focus;
mod page;
mod service;
pub mod snapshot;
mod tab;

pub use control::{Control, HUMAN_WINDOW, Owner};
pub use errors::{AutomationError, ControlReason};
pub use service::{
    Op, PREVIEW_RECORDING_STOP_TIMEOUT_MS, PreviewAutomation, Profiles, Request, resolve_viewport,
};

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use ochre_core::ThreadId;
use serde_json::Value;
use tokio::sync::broadcast;

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// One protocol event a page raised.
#[derive(Clone, Debug)]
pub struct CdpEvent {
    pub method: String,
    pub params: Value,
}

/// A page's protocol connection, usable from any thread.
pub trait PageLink: Send + Sync {
    /// Sends a command to the page; the answer is its result object.
    fn send(&self, method: &str, params: Value) -> BoxFut<'_, Result<Value, String>>;
    /// Every event the page raises from now on (domains must be enabled to raise them).
    fn events(&self) -> broadcast::Receiver<CdpEvent>;
}

/// The window that shows the tabs.
pub trait PreviewHost: Send + Sync {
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
        viewport: crate::preview::Viewport,
    ) -> BoxFut<'_, ()>;
    /// Whether a window shows the tab right now.
    fn is_shown(&self, tab: &str) -> bool;
    /// Draws the agent's pointer over the page is up to the page (see `page.rs`); this brings
    /// the tab to the user's eye when an agent starts working in it.
    fn reveal(&self, thread: &ThreadId, tab: &str) -> BoxFut<'_, ()>;
}

#[cfg(test)]
pub(crate) mod testing;
