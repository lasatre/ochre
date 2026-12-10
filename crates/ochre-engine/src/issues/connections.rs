//! Standalone issue trackers as Settings manages them (T3's `IssueTrackerConnections.ts`): one
//! credential per tracker account, and the per-project binding that puts an account's scope
//! beside the project's git-host issues. Disconnecting an account clears the bindings that
//! pointed at it.

use std::collections::BTreeMap;

use serde::Serialize;

use super::store::{Account, Binding, Store};
use super::{Credential, JIRA, LINEAR, Probe, Scope, TrackerError, jira, linear};

#[derive(Clone, Debug, Serialize)]
pub struct CredentialField {
    pub key: &'static str,
    pub label: &'static str,
    pub placeholder: Option<&'static str>,
}

/// Everything a client needs to draw the connect flow for any standalone tracker.
#[derive(Clone, Debug, Serialize)]
pub struct Descriptor {
    pub tracker: &'static str,
    pub display_name: &'static str,
    /// Where the tracker is served from; what an issue's `host` carries.
    pub host: &'static str,
    /// What the tracker calls its container, in the singular.
    pub scope_noun: &'static str,
    /// What the tracker calls the credential.
    pub credential_label: &'static str,
    pub help_url: Option<&'static str>,
    pub fields: Vec<CredentialField>,
}

/// The standalone trackers, in registration order.
pub fn descriptors() -> Vec<Descriptor> {
    vec![
        Descriptor {
            tracker: LINEAR,
            display_name: "Linear",
            host: linear::HOST,
            scope_noun: "team",
            credential_label: "Personal API key",
            help_url: Some("https://linear.app/settings/account/security"),
            fields: vec![],
        },
        Descriptor {
            tracker: JIRA,
            display_name: "Jira",
            host: jira::HOST,
            scope_noun: "project",
            credential_label: "API token",
            help_url: Some("https://id.atlassian.com/manage-profile/security/api-tokens"),
            fields: vec![
                CredentialField {
                    key: "site",
                    label: "Site",
                    placeholder: Some("yourteam.atlassian.net"),
                },
                CredentialField {
                    key: "email",
                    label: "Account email",
                    placeholder: Some("you@example.com"),
                },
            ],
        },
    ]
}

pub fn descriptor(tracker: &str) -> Option<Descriptor> {
    descriptors().into_iter().find(|d| d.tracker == tracker)
}

/// One tracker account as the settings page sees it.
#[derive(Clone, Debug, Serialize)]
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

#[derive(Clone, Debug, Serialize)]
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

#[derive(Clone, Debug, PartialEq, Eq)]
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

/// Asks the tracker who a credential signs in as, which scopes it reaches.
pub fn probe(tracker: &str, credential: &Credential) -> Result<Probe, TrackerError> {
    match tracker {
        LINEAR => linear::probe(credential),
        JIRA => jira::probe(credential),
        _ => Err(TrackerError::failed(
            LINEAR,
            "probeCredential",
            "This server has no such issue tracker.",
        )),
    }
}

fn disconnected(d: Descriptor, account_id: Option<&str>) -> Connection {
    Connection {
        descriptor: d,
        account_id: account_id.map(str::to_owned),
        connected: false,
        account: None,
        detail: None,
        workspace: None,
        scopes: vec![],
        fields: BTreeMap::new(),
    }
}

/// The tracker's view of a stored credential; a refusal is status, not a failure.
fn status(d: Descriptor, account_id: Option<&str>, credential: Credential) -> Connection {
    let mut c = disconnected(d.clone(), account_id);
    c.connected = true;
    c.fields = credential.fields.clone();
    match probe(d.tracker, &credential) {
        Ok(p) => {
            c.account = Some(p.account);
            c.workspace = p.workspace;
            c.scopes = p.scopes;
        }
        Err(e) => c.detail = Some(e.text()),
    }
    c
}

fn current(store: &Store, d: Descriptor, account_id: Option<&str>) -> Connection {
    match store.credential(d.tracker, account_id) {
        None => disconnected(d, account_id),
        Some(credential) => status(d, account_id, credential),
    }
}

/// Every standalone tracker account, each probed against its stored credential, and the
/// bindings.
pub fn list(store: &Store) -> ConnectionList {
    let file = store.load();
    let trackers = std::thread::scope(|s| {
        let handles: Vec<_> = descriptors()
            .into_iter()
            .map(|d| s.spawn(move || current(store, d, None)))
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    let accounts = std::thread::scope(|s| {
        let handles: Vec<_> = file
            .accounts
            .iter()
            .filter_map(|a| Some((descriptor(&a.tracker)?, a.account_id.clone())))
            .map(|(d, id)| s.spawn(move || current(store, d, Some(&id))))
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    let (own, added): (BTreeMap<_, _>, BTreeMap<_, _>) = file
        .bindings
        .into_iter()
        .partition(|(_, b)| b.account_id.is_none());
    ConnectionList {
        trackers,
        accounts,
        bindings: own,
        account_bindings: added,
    }
}

/// The saved account, or an error when it is not one.
fn require_account(
    store: &Store,
    tracker: &str,
    account_id: Option<&str>,
) -> Result<Option<String>, ConnectError> {
    let Some(id) = account_id else {
        return Ok(None);
    };
    let known = store
        .load()
        .accounts
        .iter()
        .any(|a| a.tracker == tracker && a.account_id == id);
    if known {
        Ok(Some(id.to_owned()))
    } else {
        Err(ConnectError::Failed(
            "This account is not saved on the server.".to_owned(),
        ))
    }
}

/// Removes an account's credential and unbinds every project that pointed at it.
fn disconnect(store: &Store, tracker: &str, account_id: Option<&str>) -> Result<(), ConnectError> {
    store
        .remove_credential(tracker, account_id)
        .map_err(|_| ConnectError::Failed("The credential could not be removed.".into()))?;
    store
        .edit(|f| {
            f.bindings
                .retain(|_, b| !(b.tracker == tracker && b.account_id.as_deref() == account_id));
            if let Some(id) = account_id {
                f.accounts
                    .retain(|a| !(a.tracker == tracker && a.account_id == id));
            }
        })
        .map_err(|_| ConnectError::Failed("The project bindings could not be cleared.".into()))
}

/// Whether another of the tracker's accounts already holds this exact credential.
fn held_elsewhere(
    store: &Store,
    tracker: &str,
    account_id: Option<&str>,
    credential: &Credential,
) -> bool {
    let wanted = super::store::encode_credential(credential);
    let others = std::iter::once(None).chain(
        store
            .load()
            .accounts
            .into_iter()
            .filter(|a| a.tracker == tracker)
            .map(|a| Some(a.account_id)),
    );
    for other in others {
        if other.as_deref() == account_id {
            continue;
        }
        if store
            .credential(tracker, other.as_deref())
            .is_some_and(|c| super::store::encode_credential(&c) == wanted)
        {
            return true;
        }
    }
    false
}

pub struct ConnectInput {
    pub tracker: String,
    pub account_id: Option<String>,
    pub add_account: bool,
    /// `None` disconnects the account and unbinds its projects.
    pub token: Option<String>,
    pub fields: BTreeMap<String, String>,
}

/// Vets the credential with the tracker and stores it only when the tracker accepts it.
pub fn connect(store: &Store, input: ConnectInput) -> Result<Connection, ConnectError> {
    let d = descriptor(&input.tracker).ok_or(ConnectError::UnknownTracker)?;
    let Some(token) = input
        .token
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    else {
        if input.add_account {
            return Err(ConnectError::Failed(
                "A new account needs a credential.".into(),
            ));
        }
        let existing = require_account(store, d.tracker, input.account_id.as_deref())?;
        disconnect(store, d.tracker, existing.as_deref())?;
        return Ok(disconnected(d, existing.as_deref()));
    };
    if let Some(missing) = d.fields.iter().find(|f| !input.fields.contains_key(f.key)) {
        return Err(ConnectError::Rejected(format!(
            "{} needs its {} too.",
            d.display_name,
            missing.label.to_lowercase()
        )));
    }
    let credential = Credential {
        token: token.to_owned(),
        fields: d
            .fields
            .iter()
            .map(|f| (f.key.to_owned(), input.fields[f.key].trim().to_owned()))
            .collect(),
    };
    let probed = probe(d.tracker, &credential).map_err(|e| {
        if e.reason == super::Reason::Unauthenticated {
            ConnectError::Rejected(e.text())
        } else {
            ConnectError::Failed(e.text())
        }
    })?;
    let account_id = if input.add_account {
        Some(uuid::Uuid::new_v4().to_string())
    } else {
        require_account(store, d.tracker, input.account_id.as_deref())?
    };
    if held_elsewhere(store, d.tracker, account_id.as_deref(), &credential) {
        return Err(ConnectError::Failed(
            "This credential is already connected as another account.".into(),
        ));
    }
    store
        .set_credential(d.tracker, account_id.as_deref(), &credential)
        .map_err(|_| ConnectError::Failed("The credential could not be stored.".into()))?;
    if input.add_account
        && let Some(id) = &account_id
    {
        let saved = store.edit(|f| {
            f.accounts.push(Account {
                tracker: d.tracker.to_owned(),
                account_id: id.clone(),
                created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            });
        });
        if saved.is_err() {
            let _ = store.remove_credential(d.tracker, Some(id));
            return Err(ConnectError::Failed(
                "The account could not be saved.".into(),
            ));
        }
    }
    let mut c = disconnected(d, account_id.as_deref());
    c.connected = true;
    c.account = Some(probed.account);
    c.workspace = probed.workspace;
    c.scopes = probed.scopes;
    c.fields = credential.fields;
    Ok(c)
}

/// Binds a project to one of an account's scopes, or unbinds it (`binding: None`). `account_id`
/// names the account an unbind is for; an unbind that does not name the binding's account
/// leaves it alone.
pub fn bind_project(
    store: &Store,
    project_id: &str,
    binding: Option<Binding>,
    account_id: Option<&str>,
) -> Result<(), ConnectError> {
    match &binding {
        None => {
            let current = store.load().bindings.get(project_id).cloned();
            if current.is_some_and(|c| c.account_id.as_deref() != account_id) {
                return Ok(());
            }
        }
        Some(b) => {
            descriptor(&b.tracker).ok_or(ConnectError::UnknownTracker)?;
            require_account(store, &b.tracker, b.account_id.as_deref())?;
        }
    }
    store
        .edit(|f| match binding {
            Some(b) => {
                f.bindings.insert(project_id.to_owned(), b);
            }
            None => {
                f.bindings.remove(project_id);
            }
        })
        .map_err(|_| ConnectError::Failed("The project binding could not be saved.".into()))
}
