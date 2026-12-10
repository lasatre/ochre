//! What a session may call. The host checks the table on every request; 7.2 hands sessions their
//! scopes at pairing.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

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

impl Scope {
    pub const ALL: [Scope; 4] = [Scope::Read, Scope::Operate, Scope::Files, Scope::Admin];

    /// The name used on the command line and in `auth.json`.
    pub fn name(self) -> &'static str {
        match self {
            Scope::Read => "read",
            Scope::Operate => "operate",
            Scope::Files => "files",
            Scope::Admin => "admin",
        }
    }

    pub fn parse(name: &str) -> Option<Scope> {
        Scope::ALL.into_iter().find(|s| s.name() == name.trim())
    }
}

/// The scopes one session holds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scopes(BTreeSet<Scope>);

impl Scopes {
    pub fn owner() -> Self {
        Self::only(Scope::ALL)
    }

    pub fn only(scopes: impl IntoIterator<Item = Scope>) -> Self {
        Self(scopes.into_iter().collect())
    }

    pub fn allows(&self, scope: Scope) -> bool {
        self.0.contains(&scope)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The scopes both hold: what a pairing may narrow a grant to.
    pub fn intersect(&self, other: &Scopes) -> Scopes {
        Scopes(self.0.intersection(&other.0).copied().collect())
    }

    pub fn contains_all(&self, other: &Scopes) -> bool {
        other.0.is_subset(&self.0)
    }

    pub fn iter(&self) -> impl Iterator<Item = Scope> + '_ {
        self.0.iter().copied()
    }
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
    ("access_list", Scope::Admin),
    ("access_create_grant", Scope::Admin),
    ("access_revoke_session", Scope::Admin),
    ("access_revoke_grant", Scope::Admin),
    ("access_revoke_others", Scope::Admin),
];

pub fn scope_of(method: &str) -> Option<Scope> {
    METHODS
        .iter()
        .find(|(name, _)| *name == method)
        .map(|(_, scope)| *scope)
}
