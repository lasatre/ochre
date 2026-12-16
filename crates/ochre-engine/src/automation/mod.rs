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

pub use ochre_page::link::{BoxFut, CdpEvent, PageLink, PreviewHost};

#[cfg(test)]
pub(crate) mod testing;
