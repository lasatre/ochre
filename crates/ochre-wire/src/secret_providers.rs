//!! A configured secret provider (T3's SecretProviderConfig).

use serde::{Deserialize, Serialize};

/// A configured provider (T3's `SecretProviderConfig`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretProvider {
    pub kind: String,
    pub label: String,
    /// 1Password: the account shorthand, sign-in address or id `op --account` takes.
    #[serde(default)]
    pub account: String,
}
