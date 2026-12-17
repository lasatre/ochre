//! The capture view's proxy needs a TCP listener, which a browser page does not have; the
//! browser build renders no HTML views of its own (ADR-031), so starting one says so.

pub struct PublicProxy;

impl PublicProxy {
    pub fn start() -> std::io::Result<Self> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "a browser page cannot run the capture proxy",
        ))
    }

    pub fn port(&self) -> u16 {
        0
    }

    pub fn take_fake_ip_notes(&self) -> Vec<(String, String)> {
        Vec::new()
    }
}

pub fn fake_ip_warning(host: &str, address: &str) -> String {
    format!(
        "DNS returned blocked 198.18.0.0/15 addresses, which may come from Clash or Mihomo fake-IP DNS. Inline the resource, add its host to fake-ip-filter, or switch DNS to redir-host. Affected host: {host} ({address})"
    )
}
