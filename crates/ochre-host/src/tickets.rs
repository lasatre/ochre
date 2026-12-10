use crate::session::Scopes;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a ticket can wait for its socket (T3's `WS_TICKET_TTL`).
pub const TTL: Duration = Duration::from_secs(30);

/// One-use socket tickets and the scopes each was minted with.
#[derive(Clone, Default)]
pub struct Tickets {
    open: Arc<Mutex<HashMap<String, (Instant, Scopes)>>>,
}

impl Tickets {
    pub fn mint(&self, scopes: Scopes) -> String {
        let ticket = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        open.retain(|_, (made, _)| now.duration_since(*made) < TTL);
        open.insert(ticket.clone(), (now, scopes));
        ticket
    }

    /// Spends the ticket: the scopes it carried, once, if it is known and young enough.
    pub fn redeem(&self, ticket: &str) -> Option<Scopes> {
        let (made, scopes) = self
            .open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(ticket)?;
        (made.elapsed() < TTL).then_some(scopes)
    }
}
