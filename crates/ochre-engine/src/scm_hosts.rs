//! T3's Source control page (`SourceControlSettings.tsx`, `SourceControlAccountSettings.tsx`,
//! `SourceControlTokenSettings.tsx`): the hosts `gh` is signed in to, which login is active, a
//! token to use instead, and a rescan. The same list carries the hosts `glab` and `az` are signed
//! in to; only GitHub's accounts can be switched and given a token here.

use std::collections::BTreeMap;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::Ochre;
use crate::secrets::SecretStore;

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

/// The secret a host's token is kept under.
pub fn token_secret(host: &str) -> String {
    format!("scm-token-{}", crate::secrets::encode(&host.to_lowercase()))
}

/// What `glab auth status` prints (to either stream): a host's name alone on a line, then
/// `Logged in to HOST as USER` or a failure line such as `x HOST: API call failed`.
pub fn parse_glab_status(text: &str) -> Vec<HostStatus> {
    let mut hosts: Vec<HostStatus> = Vec::new();
    let mut host: Option<String> = None;
    for raw in text.lines() {
        let line = raw.trim_end();
        if line.trim().is_empty() {
            continue;
        }
        let new = |host: &str| HostStatus {
            provider: Provider::GitLab,
            host: host.to_owned(),
            accounts: vec![],
            token_saved: false,
        };
        if !line.starts_with([' ', '\t']) {
            if !line.contains(' ') && line.contains('.') {
                host = Some(line.to_owned());
                if !hosts.iter().any(|h| h.host == line) {
                    hosts.push(new(line));
                }
            }
            continue;
        }
        let trimmed = line
            .trim()
            .trim_start_matches(['\u{2713}', '\u{2717}', 'x', 'X', '-'])
            .trim();
        let push = |hosts: &mut Vec<HostStatus>, name: &str, login: String, failed: bool| {
            let at = hosts
                .iter()
                .position(|h| h.host == name)
                .unwrap_or_else(|| {
                    hosts.push(new(name));
                    hosts.len() - 1
                });
            if !hosts[at].accounts.iter().any(|a| a.login == login) {
                hosts[at].accounts.push(Account {
                    login,
                    active: true,
                    failed,
                });
            }
        };
        if let Some(rest) = trimmed.strip_prefix("Logged in to ")
            && let Some((name, after)) = rest.split_once(" as ")
        {
            let login = after.split_whitespace().next().unwrap_or("").to_owned();
            host = Some(name.to_owned());
            push(&mut hosts, name, login, false);
        } else if let Some((name, why)) = trimmed.split_once(": ")
            && name.contains('.')
            && !name.contains(' ')
            && (why.contains("failed") || why.contains("401") || why.contains("invalid"))
        {
            host = Some(name.to_owned());
            push(&mut hosts, name, String::new(), true);
        } else if trimmed.starts_with("Token found")
            && let Some(name) = host.clone()
            && !hosts
                .iter()
                .any(|h| h.host == name && !h.accounts.is_empty())
        {
            push(&mut hosts, &name, String::new(), false);
        }
    }
    hosts
}

/// What `gh auth status` prints, as hosts and their logins.
pub fn parse_status(text: &str) -> Vec<HostStatus> {
    let mut hosts: BTreeMap<String, Vec<Account>> = BTreeMap::new();
    let mut host: Option<String> = None;
    for raw in text.lines() {
        let line = raw.trim_end();
        if line.is_empty() {
            continue;
        }
        if !line.starts_with([' ', '\t']) {
            // A host's name stands alone on its line.
            if !line.contains(' ') && line.contains('.') {
                host = Some(line.to_owned());
                hosts.entry(line.to_owned()).or_default();
            }
            continue;
        }
        let trimmed = line
            .trim()
            .trim_start_matches(['\u{2713}', '\u{2717}', 'X', '-'])
            .trim();
        let failed = trimmed.starts_with("Failed to log in to");
        if let Some(rest) = trimmed
            .strip_prefix("Logged in to ")
            .or_else(|| trimmed.strip_prefix("Failed to log in to "))
            && let Some((name, after)) = rest.split_once(" account ")
        {
            let login = after.split_whitespace().next().unwrap_or("").to_owned();
            let name = name.to_owned();
            host = Some(name.clone());
            hosts.entry(name).or_default().push(Account {
                login,
                active: false,
                failed,
            });
        } else if let Some(value) = trimmed.strip_prefix("Active account:")
            && let Some(accounts) = host.as_ref().and_then(|h| hosts.get_mut(h))
            && let Some(last) = accounts.last_mut()
        {
            last.active = value.trim() == "true";
        }
    }
    hosts
        .into_iter()
        .filter(|(_, accounts)| !accounts.is_empty())
        .map(|(host, accounts)| HostStatus {
            provider: Provider::GitHub,
            host,
            accounts,
            token_saved: false,
        })
        .collect()
}

impl Ochre {
    fn gh_command(&self, args: &[&str]) -> Option<Command> {
        let binary = self
            .config()
            .gh_binary
            .clone()
            .or_else(|| which::which("gh").ok())?;
        let mut command = Command::new(binary);
        command
            .args(args)
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        Some(command)
    }

    /// The hosts `gh` is signed in to, GitHub first and always listed; a saved token counts.
    /// Reads `gh` again each time, which is what "Rescan Git and hosting integrations" does.
    pub fn scm_hosts(&self) -> Vec<HostStatus> {
        let text = self
            .gh_command(&["auth", "status"])
            .and_then(|mut c| c.output().ok())
            .map(|o| {
                // Older `gh` prints to stderr, newer to stdout.
                format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                )
            })
            .unwrap_or_default();
        let mut hosts = parse_status(&text);
        let store = SecretStore::new(&self.config().home);
        if !hosts.iter().any(|h| h.host == "github.com") {
            hosts.insert(
                0,
                HostStatus {
                    provider: Provider::GitHub,
                    host: "github.com".into(),
                    accounts: vec![],
                    token_saved: false,
                },
            );
        }
        for h in &mut hosts {
            h.token_saved = store
                .get(&token_secret(&h.host))
                .ok()
                .flatten()
                .is_some_and(|t| !t.trim().is_empty());
        }
        hosts.sort_by_key(|h| h.host != "github.com");
        hosts.extend(self.gitlab_hosts());
        hosts.push(self.azure_host());
        hosts
    }

    fn cli_output(binary: &std::path::Path, args: &[&str]) -> Option<(bool, String)> {
        let mut command = Command::new(binary);
        command
            .args(args)
            .env("GLAB_NO_PROMPT", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let out = command.output().ok()?;
        Some((
            out.status.success(),
            format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        ))
    }

    /// The hosts `glab` is signed in to; gitlab.com is listed even when it is not.
    fn gitlab_hosts(&self) -> Vec<HostStatus> {
        let mut hosts = self
            .forge_env_base()
            .glab
            .and_then(|b| Self::cli_output(&b, &["auth", "status"]))
            .map(|(_, text)| parse_glab_status(&text))
            .unwrap_or_default();
        if !hosts.iter().any(|h| h.host == "gitlab.com") {
            hosts.insert(
                0,
                HostStatus {
                    provider: Provider::GitLab,
                    host: "gitlab.com".into(),
                    accounts: vec![],
                    token_saved: false,
                },
            );
        }
        hosts.sort_by_key(|h| h.host != "gitlab.com");
        hosts
    }

    /// Whether `az` is signed in (`az account show`), as one account of Azure DevOps.
    fn azure_host(&self) -> HostStatus {
        let user = self
            .forge_env_base()
            .az
            .and_then(|b| {
                Self::cli_output(
                    &b,
                    &["account", "show", "--query", "user.name", "--output", "tsv"],
                )
            })
            .filter(|(ok, _)| *ok)
            .and_then(|(_, text)| {
                text.lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .map(str::to_owned)
            });
        HostStatus {
            provider: Provider::Azure,
            host: "dev.azure.com".into(),
            accounts: user
                .map(|login| Account {
                    login,
                    active: true,
                    failed: false,
                })
                .into_iter()
                .collect(),
            token_saved: false,
        }
    }

    /// Makes `login` the active account on `host` (T3's account picker).
    pub fn scm_use_account(&self, host: &str, login: &str) -> Result<(), String> {
        let out = self
            .gh_command(&["auth", "switch", "--hostname", host, "--user", login])
            .ok_or("The GitHub CLI is not installed.")?
            .output()
            .map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
        }
    }

    /// Saves a token for `host`; `gh` runs with it from then on. An empty token removes it.
    pub fn scm_save_token(&self, host: &str, token: &str) -> Result<(), String> {
        let store = SecretStore::new(&self.config().home);
        let token = token.trim();
        let name = token_secret(host);
        let done = if token.is_empty() {
            store.remove(&name)
        } else {
            store.set(&name, token)
        };
        done.map_err(|e| e.to_string())?;
        crate::github::set_host_token(host, (!token.is_empty()).then(|| token.to_owned()));
        Ok(())
    }

    /// Loads the saved tokens into `gh`'s environment, at start.
    pub(crate) fn load_scm_tokens(&self) {
        use base64::Engine as _;
        let store = SecretStore::new(&self.config().home);
        for entry in std::fs::read_dir(store.dir())
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(encoded) = name
                .strip_prefix("scm-token-")
                .and_then(|n| n.strip_suffix(".bin"))
            else {
                continue;
            };
            let host = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(encoded)
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok());
            if let (Some(host), Ok(Some(token))) =
                (host, store.get(&format!("scm-token-{encoded}")))
            {
                crate::github::set_host_token(&host, Some(token));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glab_auth_status_reads_hosts_and_logins() {
        let text = "gitlab.com\n  \u{2713} Logged in to gitlab.com as octo (/home/o/.config/glab-cli/config.yml)\n  \u{2713} Git operations for gitlab.com configured to use ssh protocol.\n  \u{2713} Token found: **********\n\ngl.example.com\n  x gl.example.com: API call failed: 401 Unauthorized\n";
        let hosts = parse_glab_status(text);
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].host, "gitlab.com");
        assert_eq!(hosts[0].accounts.len(), 1);
        assert_eq!(hosts[0].active().map(|a| a.login.as_str()), Some("octo"));
        assert!(hosts[0].authenticated());
        assert!(hosts[1].accounts[0].failed && !hosts[1].authenticated());
    }

    #[test]
    fn gh_auth_status_reads_hosts_and_logins() {
        let text = "github.com\n  \u{2713} Logged in to github.com account octo (keyring)\n  - Active account: true\n  - Git operations protocol: https\n  - Token: gho_************\n\n  \u{2713} Logged in to github.com account cat (keyring)\n  - Active account: false\n\nghe.example.com\n  X Failed to log in to ghe.example.com account work (GH_ENTERPRISE_TOKEN)\n  - Active account: true\n";
        let hosts = parse_status(text);
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].host, "ghe.example.com");
        assert!(hosts[0].accounts[0].failed && !hosts[0].authenticated());
        assert_eq!(hosts[1].host, "github.com");
        assert_eq!(hosts[1].accounts.len(), 2);
        assert_eq!(hosts[1].active().map(|a| a.login.as_str()), Some("octo"));
        assert!(hosts[1].authenticated());
    }
}
