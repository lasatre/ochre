//! The source-control hosts the command line tools are signed in to, as the Source control page lists them.

use serde::{Deserialize, Serialize};

/// One login `gh` knows on a host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub login: String,
    pub active: bool,
    /// The login's last check failed (an expired token).
    pub failed: bool,
}

/// The command line tool a host's login belongs to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provider {
    #[default]
    GitHub,
    GitLab,
    Azure,
}

/// A host `gh` is signed in to, or the default one it is not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostStatus {
    #[serde(default)]
    pub provider: Provider,
    pub host: String,
    pub accounts: Vec<Account>,
    /// A token saved here is used instead of `gh`'s own login.
    pub token_saved: bool,
}

impl HostStatus {
    pub fn authenticated(&self) -> bool {
        self.token_saved || self.accounts.iter().any(|a| a.active && !a.failed)
    }

    pub fn active(&self) -> Option<&Account> {
        self.accounts.iter().find(|a| a.active)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hosts {
    pub hosts: Vec<HostStatus>,
}

/// `scm_use_account`: makes `login` the active account of `host`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UseAccount {
    pub host: String,
    pub login: String,
}

/// `scm_save_token`: a token for `host`; an empty one removes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveToken {
    pub host: String,
    pub token: String,
}
