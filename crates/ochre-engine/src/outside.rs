//! Whether this process may ask servers on the internet. Everything the engine requests goes
//! through [`agent`]. Only the app opens it ([`allow`], called by its owner), so no test and no
//! headless run with fake agents asks npm, GitHub or an update server for anything: a new lookup
//! is quiet there without anyone thinking of it.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use ureq::middleware::MiddlewareNext;
use ureq::typestate::AgentScope;
use ureq::{Body, SendBody, http};

/// `1` keeps an Ochre with real agents off the internet too.
pub const OFFLINE_ENV: &str = "OCHRE_OFFLINE";

static ALLOWED: AtomicBool = AtomicBool::new(false);

/// Lets this process ask the internet, unless it is told not to or its Claude Code is the fake.
pub fn allow(claude_binary: Option<&Path>) {
    let offline = std::env::var(OFFLINE_ENV).is_ok_and(|v| v == "1") || is_fake(claude_binary);
    ALLOWED.store(!offline, Ordering::Relaxed);
}

/// Whether [`allow`] opened the way out.
pub(crate) fn is_open() -> bool {
    ALLOWED.load(Ordering::Relaxed)
}

/// Whether an agent's program is one of the repository's fakes.
pub(crate) fn is_fake(binary: Option<&Path>) -> bool {
    binary
        .and_then(Path::file_name)
        .is_some_and(|n| n.to_string_lossy().starts_with("ochre-fake-"))
}

/// A client's settings to go on from. Its requests stay on this machine until [`allow`].
pub(crate) fn agent() -> ureq::config::ConfigBuilder<AgentScope> {
    ureq::Agent::config_builder().middleware(stay_here)
}

fn stay_here(
    request: http::Request<SendBody>,
    next: MiddlewareNext,
) -> Result<http::Response<Body>, ureq::Error> {
    if is_open() || is_here(request.uri().host()) {
        return next.handle(request);
    }
    Err(ureq::Error::HostNotFound)
}

fn is_here(host: Option<&str>) -> bool {
    host.is_some_and(|host| {
        let host = host.trim_start_matches('[').trim_end_matches(']');
        host == "localhost"
            || host.ends_with(".localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_reaches_this_machine_only() {
        let agent: ureq::Agent = agent().build().into();
        let refused = agent.get("https://registry.npmjs.org/x").call();
        assert!(matches!(refused, Err(ureq::Error::HostNotFound)));
        assert!(is_here(Some("127.0.0.2")) && is_here(Some("[::1]")) && is_here(Some("localhost")));
        for host in ["127.0.0.1.example", "10.0.0.1", "localhost.example"] {
            assert!(!is_here(Some(host)), "{host}");
        }
    }
}
