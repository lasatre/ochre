//! A configured secret provider (T3's SecretProviderConfig).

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

/// The kind T3 gives its 1Password provider.
pub const ONE_PASSWORD: &str = "one_password";

/// Whether the settings page and the readers are on.
pub fn feature_enabled() -> bool {
    ["OCHRE_FEATURE_FLAGS", "T3CODE_FEATURE_FLAGS"]
        .iter()
        .any(|name| {
            std::env::var(name).is_ok_and(|v| {
                v.split(',')
                    .any(|f| f.trim().eq_ignore_ascii_case("secretProviders"))
            })
        })
}

/// T3's name part: base64url of the UTF-8 text, so a name never holds a path separator.
pub fn encode(text: &str) -> String {
    {
        use base64::Engine as _;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(text)
    }
}

/// T3's provider id: letters, digits, `-` and `_`, up to 64, starting with a letter or digit.
pub fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    id.len() <= 64
        && chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// T3's `OnePasswordAccount`: no spaces, never a leading `-`, up to 253 characters.
pub fn valid_account(account: &str) -> Result<(), String> {
    let mut chars = account.chars();
    let ok = account.len() <= 253
        && chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if ok {
        Ok(())
    } else {
        Err("1Password account must be a shorthand, sign-in address, or ID with no spaces.".into())
    }
}
