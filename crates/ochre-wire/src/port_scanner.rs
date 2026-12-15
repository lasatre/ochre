//! Plain data of the process monitor, host load, port scanner, database notice, cleanup report and
//! trace diagnostics (ADR-033): what the Diagnostics pages show and the feeds carry.

use ochre_core::ThreadId;
use serde::{Deserialize, Serialize};

// ---- The wire shape (T3's `DiscoveredLocalServer`) ----------------------------------------

/// A terminal that started a server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalOwner {
    pub thread_id: ThreadId,
    pub terminal_id: String,
}

/// The thread whose agent started a server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentOwner {
    pub thread_id: ThreadId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredLocalServer {
    pub host: String,
    pub port: u16,
    pub url: String,
    pub process_name: Option<String>,
    pub pid: Option<u32>,
    pub terminal: Option<TerminalOwner>,
    pub agent: Option<AgentOwner>,
}

impl DiscoveredLocalServer {
    pub fn is_owned(&self) -> bool {
        self.terminal.is_some() || self.agent.is_some()
    }

    /// Whether `thread_id` started it: its terminal or its agent.
    pub fn belongs_to(&self, thread_id: &ThreadId) -> bool {
        self.terminal
            .as_ref()
            .is_some_and(|t| &t.thread_id == thread_id)
            || self
                .agent
                .as_ref()
                .is_some_and(|a| &a.thread_id == thread_id)
    }
}

/// T3's `PreviewStopLocalServerError` reasons; the UI words them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StopError {
    NotFound,
    SharedGroup,
    Unsupported,
    SignalFailed,
}

impl StopError {
    /// T3's messages, with "T3 Code" as Ochre. The UI shows these translated.
    pub fn message(&self) -> &'static str {
        match self {
            StopError::NotFound => "This server is no longer running.",
            StopError::SharedGroup => {
                "This server shares a process group with Ochre, an agent, or a terminal shell, so it can't be stopped on its own."
            }
            StopError::Unsupported => {
                "Stopping servers is not supported on this environment's platform."
            }
            StopError::SignalFailed => "The server's processes could not be signaled.",
        }
    }
}

impl std::fmt::Display for StopError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for StopError {}

/// The topic the scanned local servers arrive on while a client watches it.
pub const TOPIC: &str = "port-scanner";

/// What the port scanner topic carries; `seq` moves only when the servers changed.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Feed {
    pub seq: u64,
    pub servers: Vec<DiscoveredLocalServer>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopParams {
    pub pid: u32,
    pub port: u16,
}

impl StopError {
    /// The code a refused stop travels under on the wire.
    pub fn code(&self) -> &'static str {
        match self {
            StopError::NotFound => "server-not-found",
            StopError::SharedGroup => "server-shared-group",
            StopError::Unsupported => "server-unsupported",
            StopError::SignalFailed => "server-signal-failed",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Some(match code {
            "server-not-found" => StopError::NotFound,
            "server-shared-group" => StopError::SharedGroup,
            "server-unsupported" => StopError::Unsupported,
            "server-signal-failed" => StopError::SignalFailed,
            _ => return None,
        })
    }
}
