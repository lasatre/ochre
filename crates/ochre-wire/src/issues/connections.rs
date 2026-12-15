//! The issue tracker accounts the settings page lists and edits, and the bindings of projects
//! to a tracker scope.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CredentialField {
    pub key: String,
    pub label: String,
    pub placeholder: Option<String>,
}

/// Everything a client needs to draw the connect flow for any standalone tracker.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Descriptor {
    pub tracker: String,
    pub display_name: String,
    /// Where the tracker is served from; what an issue's `host` carries.
    pub host: String,
    /// What the tracker calls its container, in the singular.
    pub scope_noun: String,
    /// What the tracker calls the credential.
    pub credential_label: String,
    pub help_url: Option<String>,
    pub fields: Vec<CredentialField>,
}

/// One tracker account as the settings page sees it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Connection {
    #[serde(flatten)]
    pub descriptor: Descriptor,
    /// Which of the tracker's accounts this is; absent for its first.
    pub account_id: Option<String>,
    /// A credential is stored. It may still be rejected, which `account` being null reports.
    pub connected: bool,
    /// Who the credential signs in as, or none when there is none or it was refused.
    pub account: Option<String>,
    /// Why a stored credential did not work, when it did not.
    pub detail: Option<String>,
    /// The workspace the credential reaches, as its issue URLs name it.
    pub workspace: Option<String>,
    pub scopes: Vec<Scope>,
    /// What was saved for each of the credential's fields.
    pub fields: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConnectionList {
    /// Each tracker's first account.
    pub trackers: Vec<Connection>,
    /// The accounts added beside a tracker's first, oldest first.
    pub accounts: Vec<Connection>,
    /// Projects bound with a tracker's first account.
    pub bindings: BTreeMap<String, Binding>,
    /// Projects bound with an added account.
    pub account_bindings: BTreeMap<String, Binding>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectError {
    UnknownTracker,
    /// The tracker refused the credential.
    Rejected(String),
    Failed(String),
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnectError::UnknownTracker => f.write_str("This server has no such issue tracker."),
            ConnectError::Rejected(d) | ConnectError::Failed(d) => f.write_str(d),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConnectInput {
    pub tracker: String,
    pub account_id: Option<String>,
    pub add_account: bool,
    /// `None` disconnects the account and unbinds its projects.
    pub token: Option<String>,
    pub fields: BTreeMap<String, String>,
}

/// Which standalone tracker scopes a project's issues come from, beside its git host's own.
/// `scope` is where agents file new issues; `additional_scopes` are listed and written too.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub tracker: String,
    /// The account the scope is read with; `None` for the tracker's first account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_scopes: Vec<String>,
}

impl Binding {
    /// T3's `issueTrackerBindingScopes`.
    pub fn scopes(&self) -> Vec<String> {
        std::iter::once(self.scope.clone())
            .chain(self.additional_scopes.iter().cloned())
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    pub key: String,
    pub name: String,
}
