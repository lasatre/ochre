//! What a client hears besides answers, after the replica has taken it in.

use crate::link::ConnectionState;
use ochre_core::{Event, ItemId, ThreadId, TurnId};
use ochre_wire::Reread;
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub enum ClientUpdate {
    /// Events the replica applied, in order: the shell's and those of watched threads.
    Committed(Arc<Vec<Event>>),
    /// Summaries of these threads changed (the replica already holds the new ones).
    Summaries(Vec<ThreadId>),
    TextDelta {
        thread_id: ThreadId,
        turn_id: TurnId,
        item_id: ItemId,
        text: String,
    },
    OutputDelta {
        thread_id: ThreadId,
        turn_id: TurnId,
        item_id: ItemId,
        text: String,
    },
    /// A terminal's copy changed ([`crate::Client::terminal`] reads it).
    Terminal {
        thread_id: ThreadId,
        terminal_id: String,
    },
    /// A key, resize or scroll sent to a terminal was refused.
    TerminalFailed(String),
    /// Something outside the log changed; read it again.
    Reread(Reread),
    PromptLink,
    PromptSuggestion(ThreadId),
    Reach,
    /// The host asks this window, which claimed a role, for something: answer with
    /// `Client::host_answer`.
    HostJob {
        id: u64,
        call: Box<ochre_wire::host_jobs::Call>,
    },
    Topic {
        topic: String,
        data: Value,
    },
    /// The link connected, dropped or gave up (see [`crate::Client::connection`]).
    Connection(ConnectionState),
    /// The replica was replaced by a fresh snapshot: read everything again.
    Resync,
    /// The slices were read after a connection came up (settings, key rules, themes, ...).
    Slices,
}
