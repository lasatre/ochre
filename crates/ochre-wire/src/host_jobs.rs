//! The reverse channel (ADR-033): the engine runs the agent's browser tools and renders HTML
//! pages, but the web views belong to a window. A window claims a role; the host then pushes it
//! one job at a time (`Push::HostJob`) and the window answers each with `host_result`. The pages'
//! protocol events go back with `host_event`.

use crate::preview::Viewport;
use ochre_core::ThreadId;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What a window can do for the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    /// Show the browser tabs and drive them for the agent's tools.
    Preview,
    /// Own the hidden view that renders HTML pages.
    Html,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleParams {
    pub role: Role,
    /// Names the claiming window across its sockets.
    #[serde(default)]
    pub window: String,
    /// The window held the role before its connection dropped and wants it back: another window
    /// that took it meanwhile keeps it.
    #[serde(default)]
    pub again: bool,
}

/// One thing the host asks of the window that claimed the role.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "call", rename_all = "kebab-case")]
pub enum Call {
    /// Opens a tab; answers its id (a string).
    Open {
        thread: ThreadId,
        url: Option<String>,
        show: bool,
        profile: String,
    },
    /// Makes the tab's page ready for protocol commands; they go through `Cdp` with the tab's id
    /// as `link`.
    Attach {
        thread: ThreadId,
        tab: String,
    },
    Navigate {
        thread: ThreadId,
        tab: String,
        url: String,
    },
    Close {
        thread: ThreadId,
        tab: String,
    },
    Appearance {
        thread: ThreadId,
        tab: String,
        appearance: String,
    },
    SetViewport {
        thread: ThreadId,
        tab: String,
        viewport: Viewport,
    },
    Reveal {
        thread: ThreadId,
        tab: String,
    },
    /// Makes the capture view ready; its protocol link is named [`CAPTURE_LINK`].
    CaptureLink,
    CloseCapture,
    /// The theme the window paints with (a `html_render::theme::Theme`).
    Theme {
        dark: Option<bool>,
    },
    /// A protocol command to the page behind `link`; answers the command's result.
    Cdp {
        link: String,
        method: String,
        params: Value,
    },
}

/// The name of the capture view's protocol link.
pub const CAPTURE_LINK: &str = "capture";

impl Call {
    pub fn role(&self) -> Role {
        match self {
            Self::CaptureLink | Self::CloseCapture | Self::Theme { .. } => Role::Html,
            Self::Cdp { link, .. } if link == CAPTURE_LINK => Role::Html,
            _ => Role::Preview,
        }
    }
}

/// `host_result`: how job `id` ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobResult {
    pub id: u64,
    #[serde(default)]
    pub ok: Option<Value>,
    #[serde(default)]
    pub error: Option<String>,
}

/// `host_event`: a protocol event a page raised.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinkEvent {
    pub link: String,
    pub method: String,
    pub params: Value,
}

/// `host_shown`: the tabs the window shows right now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shown {
    pub tabs: Vec<String>,
}

/// `host_proxy_note`: a host only a fake-IP DNS answered, with the address it gave.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyNote {
    pub host: String,
    pub address: String,
}
