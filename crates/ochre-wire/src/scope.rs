//! What a session may call. The host checks the table on every request; 7.2 hands sessions their
//! scopes at pairing.

use serde::{Deserialize, Serialize};

/// T3's session scopes (`contracts/auth.ts`), in Ochre's words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    /// See projects, threads, diffs and terminal screens.
    Read,
    /// Send messages, answer approvals, type in terminals, change threads and projects.
    Operate,
    /// Read files of a thread's workspace.
    Files,
    /// Pair devices, change settings.
    Admin,
}

/// Every wire method and the scope it needs. A method missing here is refused with
/// `unknown-method`; a test keeps this table and the host's dispatcher in step.
pub const METHODS: &[(&str, Scope)] = &[
    ("ping", Scope::Read),
    ("list_threads", Scope::Read),
    ("read_thread", Scope::Read),
    ("pending_requests", Scope::Read),
    ("thread_diff", Scope::Read),
    ("terminal_read", Scope::Read),
    ("dispatch", Scope::Operate),
    ("send", Scope::Operate),
    ("respond_request", Scope::Operate),
    ("terminal_open", Scope::Operate),
    ("terminal_write", Scope::Operate),
    ("terminal_resize", Scope::Operate),
    ("file_list", Scope::Files),
    ("file_read", Scope::Files),
];

pub fn scope_of(method: &str) -> Option<Scope> {
    METHODS
        .iter()
        .find(|(name, _)| *name == method)
        .map(|(_, scope)| *scope)
}
