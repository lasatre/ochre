//! The browser client (7.4, ADR-031): `ochre-ui` on the page's canvas. The page is a remote
//! window, so it has no files, programs or web views of its own (`Capabilities::BROWSER`); the
//! host it talks to is the one that served the page.

#[cfg(target_arch = "wasm32")]
mod platform;
#[cfg(target_arch = "wasm32")]
mod transport;

/// Where a browser page's flags come from: `?debug`, `?lang=de`. `query` is `location.search`.
pub fn query_flag(query: &str, name: &str) -> Option<String> {
    query
        .trim_start_matches('?')
        .split('&')
        .filter(|pair| !pair.is_empty())
        .find_map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (key == name).then(|| value.to_owned())
        })
}

/// The page's own origin, from which its socket URL is built.
pub struct Origin {
    /// The page came over HTTPS, so its socket is `wss` (Tailscale Serve and tunnels end TLS).
    pub secure: bool,
    /// `location.host`: name and port.
    pub host: String,
}

impl Origin {
    /// `ws(s)://host/rpc?ticket=...`
    pub fn socket_url(&self, ticket: &str) -> String {
        let scheme = if self.secure { "wss" } else { "ws" };
        format!("{scheme}://{}/rpc?ticket={ticket}", self.host)
    }
}

/// Why no ticket came out of `POST /api/ws-ticket`.
#[derive(Debug, PartialEq, Eq)]
pub enum TicketError {
    /// The cookie is missing, expired or revoked: the browser must pair again.
    Refused,
    /// Anything else; worth another try after a backoff.
    Other(String),
}

/// The ticket in the host's answer. It goes into a URL unescaped, so only the characters a
/// ticket is made of are accepted.
pub fn ticket_from(status: u16, body: &str) -> Result<String, TicketError> {
    if status == 401 || status == 403 {
        return Err(TicketError::Refused);
    }
    if !(200..300).contains(&status) {
        return Err(TicketError::Other(format!("the host answered {status}")));
    }
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| TicketError::Other("the host sent no ticket".to_owned()))?;
    value["ticket"]
        .as_str()
        .filter(|t| {
            !t.is_empty()
                && t.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .map(str::to_owned)
        .ok_or_else(|| TicketError::Other("the host sent no ticket".to_owned()))
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    platform::start();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_come_from_the_query_string() {
        assert_eq!(query_flag("?debug&lang=de", "debug").as_deref(), Some(""));
        assert_eq!(query_flag("?debug&lang=de", "lang").as_deref(), Some("de"));
        assert_eq!(query_flag("", "lang"), None);
        assert_eq!(query_flag("?language=de", "lang"), None);
    }

    #[test]
    fn the_socket_follows_the_page_scheme_and_host() {
        let plain = Origin {
            secure: false,
            host: "192.168.1.5:7000".to_owned(),
        };
        assert_eq!(
            plain.socket_url("t1"),
            "ws://192.168.1.5:7000/rpc?ticket=t1"
        );
        let tls = Origin {
            secure: true,
            host: "pc.tail1234.ts.net".to_owned(),
        };
        assert_eq!(
            tls.socket_url("t1"),
            "wss://pc.tail1234.ts.net/rpc?ticket=t1"
        );
    }

    #[test]
    fn a_ticket_answer_is_read_or_explained() {
        assert_eq!(
            ticket_from(200, r#"{"ticket":"ab-12_Z","expires_in":30}"#).as_deref(),
            Ok("ab-12_Z")
        );
        assert_eq!(ticket_from(401, "sign in first"), Err(TicketError::Refused));
        assert_eq!(ticket_from(403, ""), Err(TicketError::Refused));
        assert!(matches!(ticket_from(502, ""), Err(TicketError::Other(_))));
        assert!(matches!(
            ticket_from(200, "not json"),
            Err(TicketError::Other(_))
        ));
        assert!(matches!(
            ticket_from(200, r#"{"ticket":"a b"}"#),
            Err(TicketError::Other(_))
        ));
        assert!(matches!(
            ticket_from(200, r#"{"ticket":"a&b=c"}"#),
            Err(TicketError::Other(_))
        ));
        assert!(matches!(ticket_from(200, "{}"), Err(TicketError::Other(_))));
    }
}
