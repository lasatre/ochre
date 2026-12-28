//! An Ochre on another computer: its address, and what is checked before it gets a credential.
//! An address is only a hint. The machine that answers has to be the one that was paired, over
//! a connection others cannot read.

use std::sync::Arc;
use std::time::Duration;

/// Where a machine is reached. The scheme is part of it: one saved as `https` is never tried
/// over plain `http`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    pub secure: bool,
    /// A name, an IPv4 address or an IPv6 address in brackets.
    pub host: String,
    pub port: u16,
}

impl Address {
    /// `http(s)://host[:port]`, and nothing else in it: Ochre is served at the root, and a user
    /// name in an address only serves to make it look like another one.
    pub fn parse(text: &str) -> Option<Self> {
        let url = url::Url::parse(text.trim()).ok()?;
        let secure = match url.scheme() {
            "https" => true,
            "http" => false,
            _ => return None,
        };
        let plain = url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none();
        plain.then_some(Self {
            secure,
            host: url.host_str()?.to_owned(),
            port: url.port_or_known_default()?,
        })
    }

    pub(crate) fn loopback(port: u16) -> Self {
        Self {
            secure: false,
            host: "127.0.0.1".to_owned(),
            port,
        }
    }

    pub(crate) fn http(&self, path: &str) -> String {
        let scheme = if self.secure { "https" } else { "http" };
        format!("{scheme}://{}:{}{path}", self.host, self.port)
    }

    pub(crate) fn ws(&self, path: &str) -> String {
        let scheme = if self.secure { "wss" } else { "ws" };
        format!("{scheme}://{}:{}{path}", self.host, self.port)
    }

    /// Whether others can read what is sent there.
    pub(crate) fn is_exposed(&self) -> bool {
        !self.secure && !self.is_loopback()
    }

    /// Whether what is sent there stays on this computer.
    pub(crate) fn is_loopback(&self) -> bool {
        let host = self.host.trim_start_matches('[').trim_end_matches(']');
        host.parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
    }
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let default = if self.secure { 443 } else { 80 };
        let scheme = if self.secure { "https" } else { "http" };
        write!(f, "{scheme}://{}", self.host)?;
        if self.port == default {
            Ok(())
        } else {
            write!(f, ":{}", self.port)
        }
    }
}

/// A paired machine.
#[derive(Clone, PartialEq, Eq)]
pub struct Remote {
    pub address: Address,
    pub token: String,
    /// The data folder it was paired with. Another one at the same address gets no token.
    pub home_id: String,
    /// The user accepted plain `http` for this machine. The machine has to allow it as well.
    pub accept_http: bool,
    /// The certificate authority (DER) to trust for it instead of the public ones.
    pub authority: Option<Arc<[u8]>>,
}

impl std::fmt::Debug for Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remote")
            .field("address", &self.address)
            .field("home_id", &self.home_id)
            .finish_non_exhaustive()
    }
}

/// What a machine says about itself to anyone who asks.
#[derive(serde::Deserialize)]
pub(crate) struct Environment {
    pub(crate) home_id: String,
    #[serde(default)]
    pub(crate) allow_insecure: bool,
    /// Older hosts say neither.
    #[serde(default)]
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) os: String,
}

/// Why nobody introduced themselves.
#[derive(Debug)]
pub(crate) enum Silence {
    NoAnswer(String),
    NotOchre(String),
}

impl std::fmt::Display for Silence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::NoAnswer(why) | Self::NotOchre(why)) = self;
        f.write_str(why)
    }
}

/// The most a short answer may hold.
pub(crate) const SMALL: u64 = 64 * 1024;

/// Asks who is at `address`; it is sent nothing but the question.
pub(crate) fn environment(agent: &ureq::Agent, address: &Address) -> Result<Environment, Silence> {
    let no_answer = |e: ureq::Error| Silence::NoAnswer(e.to_string());
    let mut response = agent
        .get(address.http("/.well-known/ochre/environment"))
        .call()
        .map_err(no_answer)?;
    if response.status() != 200 {
        let why = format!("no Ochre answered ({})", response.status());
        return Err(Silence::NotOchre(why));
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(SMALL)
        .read_to_string()
        .map_err(no_answer)?;
    serde_json::from_str(&body).map_err(|_| Silence::NotOchre("no Ochre answered".to_owned()))
}

const NOT_ENCRYPTED: &str = "the connection to this machine would not be encrypted";

impl Remote {
    /// Asks who is there, and says why it must not get the token.
    pub(crate) fn check(&self, agent: &ureq::Agent) -> Result<(), String> {
        if self.address.is_exposed() && !self.accept_http {
            return Err(NOT_ENCRYPTED.to_owned());
        }
        let environment = environment(agent, &self.address).map_err(|e| e.to_string())?;
        self.admit(&environment)
    }

    fn admit(&self, environment: &Environment) -> Result<(), String> {
        if environment.home_id != self.home_id {
            return Err(crate::link::ANOTHER_OCHRE.to_owned());
        }
        if self.address.is_exposed() && !environment.allow_insecure {
            return Err(NOT_ENCRYPTED.to_owned());
        }
        Ok(())
    }
}

/// An HTTP client for one host: no redirect takes a credential elsewhere, and no proxy from the
/// environment sees it (the socket has none either).
pub(crate) fn agent(authority: Option<&[u8]>, limit: Duration) -> ureq::Agent {
    let mut tls = ureq::tls::TlsConfig::builder();
    if let Some(der) = authority {
        tls = tls.root_certs(ureq::tls::RootCerts::new_with_certs(&[
            ureq::tls::Certificate::from_der(der).to_owned(),
        ]));
    }
    ureq::Agent::config_builder()
        .timeout_global(Some(limit))
        .http_status_as_error(false)
        .max_redirects(0)
        .proxy(None)
        .tls_config(tls.build())
        .build()
        .into()
}

/// The same trust for the socket.
pub(crate) fn connector(
    authority: Option<&[u8]>,
) -> Result<tokio_tungstenite::Connector, rustls::Error> {
    let mut roots = rustls::RootCertStore::empty();
    match authority {
        Some(der) => roots.add(der.to_vec().into())?,
        None => roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
    }
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(tokio_tungstenite::Connector::Rustls(Arc::new(config)))
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn an_address_is_a_scheme_a_host_and_a_port() {
        for (text, shown) in [
            ("https://box.example.ts.net", "https://box.example.ts.net"),
            ("https://box:443/", "https://box"),
            ("http://192.168.1.5:4317", "http://192.168.1.5:4317"),
            (" https://[fd7a::1]:8443 ", "https://[fd7a::1]:8443"),
        ] {
            let address = Address::parse(text).unwrap();
            assert_eq!(address.to_string(), shown);
            assert_eq!(Address::parse(shown), Some(address));
        }
        for text in [
            "box:4317",
            "ftp://box",
            "file:///c:/x",
            "https://known.example@other.example",
            "https://box/pair",
            "https://box?x=1",
            "https://box#secret",
            "",
        ] {
            assert_eq!(Address::parse(text), None, "{text}");
        }
    }

    #[test]
    fn plain_http_needs_both_sides_and_the_paired_machine() {
        let remote = |url: &str, accept_http| Remote {
            address: Address::parse(url).unwrap(),
            token: "secret".into(),
            home_id: "h".into(),
            accept_http,
            authority: None,
        };
        let says = |home: &str, allow_insecure| Environment {
            home_id: home.into(),
            allow_insecure,
            label: String::new(),
            os: String::new(),
        };
        let r = remote("http://192.0.2.1:4317", true);
        assert!(r.admit(&says("h", true)).is_ok());
        assert!(r.admit(&says("h", false)).is_err());
        let error = r.admit(&says("other", true)).unwrap_err();
        assert!(crate::ConnectionState::Reconnecting { attempt: 1, error }.is_another_ochre());
        assert!(!format!("{r:?}").contains("secret"));

        // Not accepted here: nothing is even asked (the address belongs to nobody).
        let agent = agent(None, Duration::from_millis(1));
        let refused = remote("http://192.0.2.1:4317", false).check(&agent);
        assert_eq!(refused, Err(NOT_ENCRYPTED.to_owned()));

        let local = |url: &str| Address::parse(url).unwrap().is_loopback();
        assert!(local("http://127.0.0.1:1") && local("http://[::1]:1"));
        assert!(!local("http://localhost.example:1") && !local("http://127.0.0.1.example:1"));
    }
}
