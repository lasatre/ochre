//! Which repository a project is a checkout of, so that windows with several machines can tell
//! that two of them have the same one (T3's `RepositoryIdentity`).

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryIdentity {
    /// `host/owner/repository` in lower case: the same for every way to write the remote.
    pub key: String,
    /// The project's folder inside the repository, with `/`. Empty at its root.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// `owner/repository` as the remote writes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// What another machine can clone. Never has a password, a token or a person's login.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloneProtocol {
    Ssh,
    Https,
}

struct Address<'a> {
    protocol: CloneProtocol,
    host: &'a str,
    port: bool,
    path: &'a str,
    /// `host:path`, whose path is not percent-encoded.
    scp: bool,
}

fn address(url: &str) -> Option<Address<'_>> {
    let after = |scheme: &str| {
        url.get(..scheme.len())
            .filter(|start| start.eq_ignore_ascii_case(scheme))
            .map(|_| &url[scheme.len()..])
    };
    let https = after("https://").or_else(|| after("http://"));
    if let Some(rest) = after("ssh://").or(https) {
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit('@').next()?;
        let (host, port) = match host.rsplit_once(':') {
            Some((host, _)) if !host.ends_with(':') && !host.contains(':') => (host, true),
            _ => (host, host.contains("]:")),
        };
        let protocol = match https {
            Some(_) => CloneProtocol::Https,
            None => CloneProtocol::Ssh,
        };
        return (!host.is_empty() && !path.is_empty()).then_some(Address {
            protocol,
            host,
            port,
            path,
            scp: false,
        });
    }
    let (login, path) = url.split_once(':')?;
    let host = login.rsplit('@').next()?;
    // One letter is a Windows drive.
    let named = host.len() > 1 && !login.contains(['/', '\\']) && !path.starts_with("//");
    (named && !path.is_empty()).then_some(Address {
        protocol: CloneProtocol::Ssh,
        host,
        port: false,
        path,
        scp: true,
    })
}

pub fn clone_protocol(url: &str) -> Option<CloneProtocol> {
    address(url).map(|a| a.protocol)
}

/// `url` for the other protocol, because a machine may have only SSH keys or only an HTTPS login
/// (T3's `cloneUrlForProtocol`). `None` where the other address cannot be told from this one: a
/// port of its own, a path from the root, or Azure DevOps, whose two forms are too different.
pub fn clone_url_for(url: &str, protocol: CloneProtocol) -> Option<String> {
    let from = address(url)?;
    if from.protocol == protocol {
        return Some(url.to_owned());
    }
    let host = from.host.to_ascii_lowercase();
    let azure = host.ends_with("dev.azure.com") || host.ends_with("visualstudio.com");
    // What a percent sign, `?` or `#` stands for differs between the two forms.
    if from.port
        || azure
        || from.scp && from.path.starts_with('/')
        || from.path.contains(['%', '?', '#', ' '])
    {
        return None;
    }
    let bitbucket = matches!(
        &*host,
        "bitbucket.org" | "ssh.bitbucket.org" | "altssh.bitbucket.org"
    );
    let path = from.path;
    Some(match protocol {
        CloneProtocol::Ssh if bitbucket => format!("git@ssh.bitbucket.org:{path}"),
        CloneProtocol::Ssh => format!("git@{}:{path}", from.host),
        CloneProtocol::Https if bitbucket => format!("https://bitbucket.org/{path}"),
        CloneProtocol::Https => format!("https://{}/{path}", from.host),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_written_for_the_other_protocol_where_that_is_certain() {
        use CloneProtocol::{Https, Ssh};
        for (url, protocol, other) in [
            (
                "git@github.com:Acme/App.git",
                Https,
                Some("https://github.com/Acme/App.git"),
            ),
            (
                "https://github.com/Acme/App",
                Ssh,
                Some("git@github.com:Acme/App"),
            ),
            (
                "ssh://git@git.test/a/b.git",
                Https,
                Some("https://git.test/a/b.git"),
            ),
            (
                "https://bitbucket.org/a/b",
                Ssh,
                Some("git@ssh.bitbucket.org:a/b"),
            ),
            (
                "ssh://git@git.test:2222/a/b",
                Ssh,
                Some("ssh://git@git.test:2222/a/b"),
            ),
            ("ssh://git@git.test:2222/a/b", Https, None),
            ("git@nas:/srv/app.git", Https, None),
            ("https://dev.azure.com/o/p/_git/r", Ssh, None),
            ("https://git.test/a%20b/c", Ssh, None),
            ("C:/work/app", Https, None),
        ] {
            assert_eq!(clone_url_for(url, protocol).as_deref(), other, "{url}");
        }
    }
}
