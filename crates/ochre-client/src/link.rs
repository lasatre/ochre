//! A link is a duplex of messages: the transport (a WebSocket, or a channel to a session on a
//! task in the same process) owns one end, the [`crate::Client`] the other.

use ochre_wire::{ClientMessage, ServerMessage};
use tokio::sync::mpsc;

/// Frames the host may queue for a client that reads slowly before it waits for it.
const OUTBOX: usize = 256;

/// The client's end.
pub struct Link {
    pub outgoing: mpsc::UnboundedSender<ClientMessage>,
    pub incoming: mpsc::Receiver<ServerMessage>,
}

/// The transport's end: what the client sent, and where to put what the host says.
pub struct LinkEnd {
    pub incoming: mpsc::UnboundedReceiver<ClientMessage>,
    pub outgoing: mpsc::Sender<ServerMessage>,
}

impl Link {
    /// Two ends of one link. Tests drive the [`LinkEnd`] by hand; a transport pumps it.
    pub fn pair() -> (Link, LinkEnd) {
        let (to_host, from_client) = mpsc::unbounded_channel();
        let (to_client, from_host) = mpsc::channel(OUTBOX);
        (
            Link {
                outgoing: to_host,
                incoming: from_host,
            },
            LinkEnd {
                incoming: from_client,
                outgoing: to_client,
            },
        )
    }
}
