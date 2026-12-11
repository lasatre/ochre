//! T3's secret providers (`secretProviders`, `packages/secret-provider-onepassword`): a
//! configured 1Password account whose items a provider variable can point at (`op://vault/item/
//! field`), so the secret is read when the provider starts and never kept by Ochre. Behind T3's
//! feature flag: set `OCHRE_FEATURE_FLAGS=secretProviders` (or `T3CODE_FEATURE_FLAGS`).

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// The kind T3 gives its 1Password provider.
pub const ONE_PASSWORD: &str = "one_password";

/// T3's `READ_TIMEOUT`: long enough to reach for a fingerprint reader.
const READ_TIMEOUT: Duration = Duration::from_secs(45);
/// A read value is kept this long, so starting several agents asks 1Password once.
const CACHE_TTL: Duration = Duration::from_secs(600);

/// A configured provider (T3's `SecretProviderConfig`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretProvider {
    pub kind: String,
    pub label: String,
    /// 1Password: the account shorthand, sign-in address or id `op --account` takes.
    #[serde(default)]
    pub account: String,
}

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

fn valid_name(name: &str) -> bool {
    let edge = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    let (Some(first), Some(last)) = (name.chars().next(), name.chars().next_back()) else {
        return false;
    };
    edge(first) && edge(last) && name.chars().all(|c| edge(c) || c == ' ')
}

/// T3's `isReference`: `op://vault/item/field`, with a section or a query.
pub fn is_one_password_reference(reference: &str) -> bool {
    let Some(rest) = reference
        .strip_prefix("op://")
        .filter(|_| reference.len() <= 1024)
    else {
        return false;
    };
    let (path, query) = match rest.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (rest, None),
    };
    let query_ok = query.is_none_or(|q| {
        q.split_once('=').is_some_and(|(k, v)| {
            !k.is_empty()
                && k.chars().all(|c| c.is_ascii_lowercase() || c == '-')
                && !v.is_empty()
                && v.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        })
    });
    let segments: Vec<&str> = path.split('/').collect();
    query_ok && (3..=4).contains(&segments.len()) && segments.iter().all(|s| valid_name(s))
}

type Key = (String, String, String);

fn cache() -> &'static Mutex<HashMap<Key, (Instant, String)>> {
    static CACHE: std::sync::OnceLock<Mutex<HashMap<Key, (Instant, String)>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// The secret `reference` names, read with `op`; `None` when it cannot be read in time.
/// `--cache=false` skips the `op daemon`, which hangs on prompts a background process cannot
/// show.
pub fn read_one_password(
    binary: Option<&std::path::Path>,
    account: &str,
    reference: &str,
) -> Option<String> {
    valid_account(account).ok()?;
    if !is_one_password_reference(reference) {
        return None;
    }
    let key = (
        ONE_PASSWORD.to_owned(),
        account.to_owned(),
        reference.to_owned(),
    );
    if let Some((at, value)) = cache().lock().ok()?.get(&key)
        && at.elapsed() < CACHE_TTL
    {
        return Some(value.clone());
    }
    let program = binary
        .map(std::path::Path::to_path_buf)
        .or_else(|| which::which("op").ok())?;
    let mut command = Command::new(program);
    command
        .args([
            "--cache=false",
            "read",
            &format!("--account={account}"),
            "--no-newline",
            reference,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().ok()?;
    let deadline = Instant::now() + READ_TIMEOUT;
    let status = loop {
        match child.try_wait().ok()? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    if !status.success() {
        return None;
    }
    let mut out = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut out).ok()?;
    // A secret is passed on verbatim; only an empty one is no secret.
    if out.trim().is_empty() {
        return None;
    }
    cache()
        .lock()
        .ok()?
        .insert(key, (Instant::now(), out.clone()));
    Some(out)
}

/// Forgets what was read, after a provider changes.
pub fn forget_reads() {
    if let Ok(mut cache) = cache().lock() {
        cache.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_follow_t3s_syntax() {
        assert!(is_one_password_reference("op://Private/GitHub/token"));
        assert!(is_one_password_reference(
            "op://Dev Vault/Item 1/section/field"
        ));
        assert!(is_one_password_reference("op://v/i/f?attribute=otp"));
        assert!(!is_one_password_reference("op://vault/item"));
        assert!(!is_one_password_reference("op://v/i/f/g/h"));
        assert!(!is_one_password_reference("op://v/ i/f"));
        assert!(!is_one_password_reference("op://v/i/{{f}}"));
        assert!(!is_one_password_reference("https://v/i/f"));
    }

    #[test]
    fn accounts_and_ids_are_checked() {
        assert!(valid_account("my.1password.com").is_ok());
        assert!(valid_account("-evil").is_err());
        assert!(valid_account("has space").is_err());
        assert!(valid_id("1Password"));
        assert!(!valid_id("a b"));
    }
}
