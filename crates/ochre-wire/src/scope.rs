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
    /// Only the owner's own window and CLI: network exposure (Network access, Tailscale, the
    /// tunnel). Never in [`Scope::ALL`], so a pairing link cannot carry it and `parse` refuses it
    /// (ADR-032).
    Owner,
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
            Scope::Owner => "owner",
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
        Self::only(Scope::ALL.into_iter().chain([Scope::Owner]))
    }

    /// The same scopes without `owner`: what any paired session is held to.
    pub fn without_owner(&self) -> Scopes {
        Scopes(
            self.0
                .iter()
                .copied()
                .filter(|s| *s != Scope::Owner)
                .collect(),
        )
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

pub fn scope_of(method: &str) -> Option<Scope> {
    crate::methods::METHODS
        .iter()
        .find(|(name, _)| *name == method)
        .map(|(_, scope)| *scope)
}
