//! A brake on guessing pairing secrets. A link's secret is 192 random bits, so guessing it is
//! hopeless in any case; the brake keeps a client that tries anyway from filling the log and
//! costing work, now that `/api/auth/pair` can be reached from other machines (T3 has no such
//! throttle). It holds back failures only: a good link always pairs.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Failed attempts one client may make in a window before it is told to wait.
pub const PER_CLIENT: u32 = 10;
/// Failed attempts from everyone together; a spread-out guesser meets this instead.
pub const IN_TOTAL: u32 = 100;
pub const WINDOW: Duration = Duration::from_secs(60);
/// The table never holds more clients than this; the oldest window goes first.
const MAX_CLIENTS: usize = 1024;

#[derive(Default)]
pub struct Throttle {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    clients: HashMap<String, Window>,
    total: Window,
}

#[derive(Clone, Copy, Default)]
struct Window {
    since: Option<Instant>,
    failures: u32,
}

impl Window {
    fn current(&self, now: Instant) -> u32 {
        match self.since {
            Some(at) if now.duration_since(at) < WINDOW => self.failures,
            _ => 0,
        }
    }

    fn wait(&self, now: Instant) -> Duration {
        self.since.map_or(Duration::ZERO, |at| {
            WINDOW.saturating_sub(now.duration_since(at))
        })
    }

    fn add(&mut self, now: Instant) {
        if self.current(now) == 0 {
            self.since = Some(now);
            self.failures = 0;
        }
        self.failures += 1;
    }
}

impl Throttle {
    /// `Err(wait)` when `client` (or everyone) has failed too often lately.
    pub fn check(&self, client: &str, now: Instant) -> Result<(), Duration> {
        let inner = self.lock();
        if inner.total.current(now) >= IN_TOTAL {
            return Err(inner.total.wait(now));
        }
        match inner.clients.get(client) {
            Some(w) if w.current(now) >= PER_CLIENT => Err(w.wait(now)),
            _ => Ok(()),
        }
    }

    pub fn failed(&self, client: &str, now: Instant) {
        let mut inner = self.lock();
        inner.total.add(now);
        if inner.clients.len() >= MAX_CLIENTS && !inner.clients.contains_key(client) {
            inner.clients.retain(|_, w| w.current(now) > 0);
            if inner.clients.len() >= MAX_CLIENTS
                && let Some(oldest) = inner
                    .clients
                    .iter()
                    .min_by_key(|(_, w)| w.since)
                    .map(|(k, _)| k.clone())
            {
                inner.clients.remove(&oldest);
            }
        }
        inner.clients.entry(client.to_owned()).or_default().add(now);
    }

    /// A good pairing clears the client's count.
    pub fn succeeded(&self, client: &str) {
        self.lock().clients.remove(client);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn a_client_is_told_to_wait_after_ten_failures_and_released_after_the_window() {
        let t = Throttle::default();
        let start = Instant::now();
        for _ in 0..PER_CLIENT {
            assert!(t.check("a", start).is_ok());
            t.failed("a", start);
        }
        let wait = t.check("a", start).unwrap_err();
        assert!(wait > Duration::from_secs(50));
        assert!(t.check("b", start).is_ok(), "another client is not held");
        assert!(t.check("a", start + WINDOW).is_ok(), "the window passed");
    }

    #[test]
    fn a_good_pairing_clears_the_count_and_everyone_together_have_a_cap() {
        let t = Throttle::default();
        let now = Instant::now();
        for _ in 0..5 {
            t.failed("a", now);
        }
        t.succeeded("a");
        for _ in 0..PER_CLIENT - 1 {
            t.failed("a", now);
        }
        assert!(t.check("a", now).is_ok());
        let t = Throttle::default();
        for i in 0..IN_TOTAL {
            t.failed(&format!("client-{i}"), now);
        }
        assert!(
            t.check("a stranger", now).is_err(),
            "a spread-out guesser meets the total"
        );
    }

    #[test]
    fn the_table_stays_bounded() {
        let t = Throttle::default();
        let now = Instant::now();
        for i in 0..(MAX_CLIENTS + 50) {
            t.failed(&format!("c{i}"), now);
        }
        assert!(t.lock().clients.len() <= MAX_CLIENTS);
    }
}
