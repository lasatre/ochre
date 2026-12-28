//! A link is a duplex of messages: the transport (a WebSocket, or a channel to a session on a
//! task in the same process) owns one end, the [`crate::Client`] the other.

use ochre_wire::{ClientMessage, ServerMessage};
use std::sync::Arc;
use tokio::sync::{Notify, mpsc, watch};

/// Frames the host may queue for a client that reads slowly before it waits for it.
const OUTBOX: usize = 256;

/// Where a link stands, for the window to show. A link in this process is always `Connected`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ConnectionState {
    /// The first attempt is under way.
    Connecting,
    #[default]
    Connected,
    /// The socket dropped or an attempt failed; the next one is `attempt`, after a backoff. The
    /// replica stays readable and calls fail with [`crate::ClientError::Closed`] meanwhile.
    Reconnecting { attempt: u32, error: String },
    /// The host refused the credential or the ticket. Nothing is retried until
    /// [`crate::Client::reconnect`] (the user fixed it).
    Refused(String),
    /// The host speaks another protocol version. Nothing is retried until
    /// [`crate::Client::reconnect`].
    Incompatible { host: u32, client: u32 },
}

/// Why a paired machine gets no token: the data folder that answers is not the one it was paired
/// with. Its owner reset it, or something else has the address now; the next try asks again.
pub(crate) const ANOTHER_OCHRE: &str = "another Ochre answered at this address";

impl ConnectionState {
    /// Something answers where the machine was, and it is not that machine.
    pub fn is_another_ochre(&self) -> bool {
        matches!(self, Self::Reconnecting { error, .. } if error == ANOTHER_OCHRE)
    }

    /// No attempt follows until someone asks for one.
    pub fn is_final(&self) -> bool {
        matches!(self, Self::Refused(_) | Self::Incompatible { .. })
    }

    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected)
    }
}

/// The client's end.
pub struct Link {
    pub outgoing: mpsc::UnboundedSender<ClientMessage>,
    pub incoming: mpsc::Receiver<ServerMessage>,
    pub connection: watch::Receiver<ConnectionState>,
    /// Wakes a transport that waits for the user (or for its backoff).
    pub retry: Arc<Notify>,
}

/// The transport's end: what the client sent, and where to put what the host says.
pub struct LinkEnd {
    pub incoming: mpsc::UnboundedReceiver<ClientMessage>,
    pub outgoing: mpsc::Sender<ServerMessage>,
    pub connection: watch::Sender<ConnectionState>,
    pub retry: Arc<Notify>,
}

impl Link {
    /// Two ends of one link, connected. Tests drive the [`LinkEnd`] by hand; a transport pumps it.
    pub fn pair() -> (Link, LinkEnd) {
        Self::pair_at(ConnectionState::Connected)
    }

    /// [`Self::pair`] for a transport that has yet to connect.
    pub fn pair_at(state: ConnectionState) -> (Link, LinkEnd) {
        let (to_host, from_client) = mpsc::unbounded_channel();
        let (to_client, from_host) = mpsc::channel(OUTBOX);
        let (connection, watched) = watch::channel(state);
        let retry = Arc::new(Notify::new());
        (
            Link {
                outgoing: to_host,
                incoming: from_host,
                connection: watched,
                retry: retry.clone(),
            },
            LinkEnd {
                incoming: from_client,
                outgoing: to_client,
                connection,
                retry,
            },
        )
    }
}
