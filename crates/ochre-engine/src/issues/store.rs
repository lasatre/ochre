//! What Settings keeps for the standalone trackers (T3's `IssueTrackerHostLive.ts` and
//! `IssueTrackerBindings`): one credential per tracker account in the secret store, and a
//! `<home>/issue-trackers.json` of the added accounts and each project's binding. A tracker's
//! first account predates accounts and has no id; each added one gets its own.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use super::Credential;
use crate::secrets::SecretStore;

static LOCK: Mutex<()> = Mutex::new(());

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
pub struct Account {
    pub tracker: String,
    pub account_id: String,
    pub created_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct File {
    pub accounts: Vec<Account>,
    pub bindings: BTreeMap<String, Binding>,
}

#[derive(Clone, Debug)]
pub struct Store {
    home: PathBuf,
}

/// T3's `issueTrackerSecretName`, stable across releases so a saved key survives upgrades.
pub fn secret_name(tracker: &str, account_id: Option<&str>) -> String {
    let kind = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(tracker);
    match account_id {
        None => format!("issue-tracker-{kind}-token"),
        Some(id) => format!("issue-tracker-{kind}-account-{id}-token"),
    }
}

/// A key alone is stored as itself, which is how Linear's was saved before trackers had fields;
/// one with fields is stored as JSON, which no API key reads as.
pub fn encode_credential(c: &Credential) -> String {
    if c.fields.is_empty() {
        c.token.clone()
    } else {
        serde_json::to_string(c).unwrap_or_default()
    }
}

pub fn decode_credential(text: &str) -> Credential {
    serde_json::from_str(text).unwrap_or_else(|_| Credential {
        token: text.to_owned(),
        fields: Default::default(),
    })
}

impl Store {
    pub fn new(home: &Path) -> Self {
        Store {
            home: home.to_path_buf(),
        }
    }

    fn path(&self) -> PathBuf {
        self.home.join("issue-trackers.json")
    }

    pub fn secrets(&self) -> SecretStore {
        SecretStore::new(&self.home)
    }

    pub fn load(&self) -> File {
        std::fs::read_to_string(self.path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    /// Reads, changes and writes the file under one lock.
    pub fn edit<T>(&self, f: impl FnOnce(&mut File) -> T) -> std::io::Result<T> {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut file = self.load();
        let out = f(&mut file);
        let tmp = self
            .home
            .join(format!("issue-trackers.json.{}.tmp", std::process::id()));
        std::fs::create_dir_all(&self.home)?;
        std::fs::write(
            &tmp,
            serde_json::to_string_pretty(&file).unwrap_or_default(),
        )?;
        std::fs::rename(&tmp, self.path())?;
        Ok(out)
    }

    /// The stored credential of a tracker's account, if any.
    pub fn credential(&self, tracker: &str, account_id: Option<&str>) -> Option<Credential> {
        self.secrets()
            .get(&secret_name(tracker, account_id))
            .ok()
            .flatten()
            .map(|t| decode_credential(&t))
    }

    pub fn set_credential(
        &self,
        tracker: &str,
        account_id: Option<&str>,
        credential: &Credential,
    ) -> std::io::Result<()> {
        self.secrets().set(
            &secret_name(tracker, account_id),
            &encode_credential(credential),
        )
    }

    pub fn remove_credential(
        &self,
        tracker: &str,
        account_id: Option<&str>,
    ) -> std::io::Result<()> {
        self.secrets().remove(&secret_name(tracker, account_id))
    }
}
