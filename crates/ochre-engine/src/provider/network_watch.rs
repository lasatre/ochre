//! After a VPN or Wi-Fi change an agent waits minutes for an answer on a connection that is dead.
//! Between turns the session looks whether the machine's address changed since its process
//! started, and starts it again when so (T3 #62515, which leaves Windows out).

use std::net::Ipv4Addr;
use std::sync::Arc;

pub use ochre_os::network::{Network, read};

/// Reads the machine's network. Without one (tests, unless they bring their own) no connection
/// counts as dead.
#[derive(Clone, Default)]
pub struct NetworkReader(pub Option<Arc<dyn Fn() -> Network + Send + Sync>>);

impl std::fmt::Debug for NetworkReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NetworkReader")
    }
}

/// The address the process's connection to its model was opened from.
pub struct Connection {
    reader: NetworkReader,
    from: Option<Ipv4Addr>,
}

impl Connection {
    pub fn new(reader: NetworkReader) -> Self {
        Self { reader, from: None }
    }

    fn read(&self) -> Network {
        self.reader
            .0
            .as_ref()
            .map(|read| read())
            .unwrap_or_default()
    }

    /// The process starts now.
    pub fn opened(&mut self) {
        self.from = self.read().address;
    }

    /// Asked before each turn: whether the connection is dead by now. It says so once: a process
    /// that is kept all the same waits this one time and has a new connection then.
    pub fn lost(&mut self) -> bool {
        let now = self.read();
        let lost = self.from.is_some_and(|from| now.lost(from));
        if lost || self.from.is_none() {
            self.from = now.address;
        }
        lost
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn a_change_is_told_once_and_offline_is_none() {
        let at = |last: u8| Network {
            address: Some(Ipv4Addr::new(10, 0, 0, last)),
            cards: vec![Ipv4Addr::new(10, 0, 0, last)],
        };
        let now = Arc::new(Mutex::new(Network::default()));
        let read = now.clone();
        let reader = NetworkReader(Some(Arc::new(move || read.lock().unwrap().clone())));
        let mut connection = Connection::new(reader);
        connection.opened();
        // Started offline: the first address seen is the one it connects from.
        assert!(!connection.lost());
        *now.lock().unwrap() = at(1);
        assert!(!connection.lost());
        *now.lock().unwrap() = Network::default();
        assert!(!connection.lost());
        *now.lock().unwrap() = at(2);
        assert!(connection.lost());
        assert!(!connection.lost());
        // Without a reader nothing is ever lost.
        let mut blind = Connection::new(NetworkReader::default());
        blind.opened();
        assert!(!blind.lost());
    }
}
