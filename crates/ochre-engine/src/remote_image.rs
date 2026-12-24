//! A picture a reply shows from the web, fetched for the window: T3's page loads one as any
//! `<img>` does, the native window has the host ask. Nothing but the address goes out.

use std::io::Read as _;
use std::time::Duration;

const REDIRECTS: usize = 5;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    #[error("The address could not be loaded.")]
    Unreachable,
    #[error("Addresses of the host's own network are not loaded for another device.")]
    Private,
    #[error("The address is not a picture.")]
    NotAnImage,
    #[error("The file is too large.")]
    TooLarge,
}

/// Whether `url` names this machine or its network: by number, or by a name without a domain.
fn is_private(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => {
            ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1])
        }
        Some(url::Host::Ipv6(ip)) => {
            let head = ip.segments()[0];
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.to_ipv4_mapped().is_some()
                || head & 0xfe00 == 0xfc00
                || head & 0xffc0 == 0xfe80
        }
        Some(url::Host::Domain(name)) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            !name.contains('.')
                || [".localhost", ".local", ".internal", ".lan"]
                    .iter()
                    .any(|end| name.ends_with(end))
        }
        None => true,
    }
}

/// The bytes at `url` when they are a picture of at most `max` bytes, and its file extension.
/// `public_only` refuses this machine's own network, also after a redirect.
pub fn fetch(
    url: &str,
    max: u64,
    public_only: bool,
) -> Result<(&'static str, Vec<u8>), FetchError> {
    let agent: ureq::Agent = crate::outside::agent()
        .timeout_global(Some(Duration::from_secs(20)))
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .build()
        .into();
    let mut at = url::Url::parse(url).map_err(|_| FetchError::Unreachable)?;
    for _ in 0..=REDIRECTS {
        if !matches!(at.scheme(), "http" | "https") {
            return Err(FetchError::Unreachable);
        }
        if public_only && is_private(&at) {
            return Err(FetchError::Private);
        }
        let mut response = agent
            .get(at.as_str())
            .header("Accept", "image/*")
            .call()
            .map_err(|_| FetchError::Unreachable)?;
        if response.status().is_redirection() {
            let next = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .and_then(|to| at.join(to).ok());
            at = next.ok_or(FetchError::Unreachable)?;
            continue;
        }
        if !response.status().is_success() {
            return Err(FetchError::Unreachable);
        }
        let mut bytes = Vec::new();
        response
            .body_mut()
            .as_reader()
            .take(max + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| FetchError::Unreachable)?;
        if bytes.len() as u64 > max {
            return Err(FetchError::TooLarge);
        }
        let ext = ochre_wire::preview::sniff_image_extension(&bytes)
            .or_else(|| bytes.starts_with(b"BM").then_some("bmp"))
            .ok_or(FetchError::NotAnImage)?;
        return Ok((ext, bytes));
    }
    Err(FetchError::Unreachable)
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use std::io::Write as _;

    /// Answers `/a.png` with a picture, `/to` with a redirect to it and the rest with a page.
    fn server() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let asked = String::from_utf8_lossy(&buf[..n]).into_owned();
                let (head, body): (&str, &[u8]) = if asked.starts_with("GET /a.png") {
                    ("200 OK", b"\x89PNG\r\n\x1a\nrest")
                } else if asked.starts_with("GET /to") {
                    ("302 Found\r\nLocation: /a.png", b"")
                } else if asked.starts_with("GET /gone") {
                    ("404 Not Found", b"\x89PNG\r\n\x1a\n")
                } else {
                    ("200 OK", b"<html></html>")
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(body);
            }
        });
        port
    }

    #[test]
    fn only_a_picture_of_a_fair_size_comes_back() {
        let port = server();
        let own = format!("http://127.0.0.1:{port}/a.png");
        assert_eq!(fetch(&own, 100, true), Err(FetchError::Private));
        let get = |path: &str, max| fetch(&format!("http://127.0.0.1:{port}{path}"), max, false);
        assert_eq!(get("/a.png", 100).unwrap().0, "png");
        assert_eq!(get("/to", 100).unwrap().1.len(), 12);
        assert_eq!(get("/a.png", 5), Err(FetchError::TooLarge));
        assert_eq!(get("/page", 100), Err(FetchError::NotAnImage));
        assert_eq!(get("/gone", 100), Err(FetchError::Unreachable));
        assert_eq!(
            fetch("file:///C:/a.png", 9, false),
            Err(FetchError::Unreachable)
        );
    }

    #[test]
    fn the_hosts_own_network_is_told_by_its_address() {
        for own in [
            "http://localhost/a",
            "http://127.1/a",
            "http://192.168.1.1/a",
            "http://10.0.0.2/a",
            "http://100.100.1.1/",
            "http://[::1]/",
            "http://[fd00::1]/",
            "http://router/a",
            "http://[::ffff:10.0.0.1]/",
            "http://nas.local/a",
            "http://169.254.169.254/",
        ] {
            assert!(is_private(&url::Url::parse(own).unwrap()), "{own}");
        }
        for web in [
            "https://example.com/a.png",
            "https://1.1.1.1/",
            "http://[2606:4700::1]/",
        ] {
            assert!(!is_private(&url::Url::parse(web).unwrap()), "{web}");
        }
    }
}
