use ochre_wire::Scopes;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a ticket can wait for its socket (T3's `WS_TICKET_TTL`).
pub const TTL: Duration = Duration::from_secs(30);

type Open = HashMap<String, (Instant, Scopes, Option<String>)>;

/// One-use socket tickets and the scopes each was minted with.
#[derive(Clone, Default)]
pub struct Tickets {
    open: Arc<Mutex<Open>>,
}

impl Tickets {
    /// A ticket for a socket with `scopes`; `session` is the paired session it belongs to, so
    /// revoking that session closes the socket (`None` for the owner).
    pub fn mint(&self, scopes: Scopes, session: Option<String>) -> String {
        let ticket = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        open.retain(|_, (made, _, _)| now.duration_since(*made) < TTL);
        open.insert(ticket.clone(), (now, scopes, session));
        ticket
    }

    /// Spends the ticket: what it carried, once, if it is known and young enough.
    pub fn redeem(&self, ticket: &str) -> Option<(Scopes, Option<String>)> {
        let (made, scopes, session) = self
            .open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(ticket)?;
        (made.elapsed() < TTL).then_some((scopes, session))
    }
}
