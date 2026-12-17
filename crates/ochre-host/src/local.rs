//! The in-process link: a [`Session`] on a task of this process, talking to the window's
//! [`ochre_client::Client`] over channels. It is the same session and the same dispatcher a
//! socket uses, so a window on this link and one on the WebSocket cannot drift (ADR-033).

use crate::session::Session;
use ochre_client::{Link, LinkEnd};
use ochre_engine::Ochre;
use ochre_wire::Scopes;
use std::time::Duration;
use tokio::sync::broadcast;

/// A busy terminal is one frame per this, as on a socket.
const TERMINAL_TICK: Duration = Duration::from_millis(50);

/// Starts a session for `scopes` on `runtime` and returns the client's end of it. The session
/// ends when the link is dropped.
pub fn link(ochre: Ochre, scopes: Scopes, runtime: &tokio::runtime::Handle) -> Link {
    let (link, end) = Link::pair();
    serve_end(ochre, scopes, end, runtime);
    link
}

/// Starts a session on a link whose client end exists already: a window that was attached to
/// another owner and became the owner itself carries on over the same [`ochre_client::Client`].
/// The session's `Hello` is a second one for that client, which then resumes from its replica.
pub fn serve_end(ochre: Ochre, scopes: Scopes, end: LinkEnd, runtime: &tokio::runtime::Handle) {
    // Subscribed before the task runs, so nothing committed after this returns is missed.
    let updates = ochre.subscribe();
    runtime.spawn(serve(ochre, scopes, end, updates));
}

async fn serve(
    ochre: Ochre,
    scopes: Scopes,
    end: LinkEnd,
    mut updates: broadcast::Receiver<ochre_engine::Update>,
) {
    let LinkEnd {
        mut incoming,
        outgoing,
        ..
    } = end;
    let mut session = Session::new(ochre, scopes, None, outgoing.clone());
    if outgoing.send(session.hello()).await.is_err() {
        return;
    }
    let mut tick = tokio::time::interval(TERMINAL_TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            message = incoming.recv() => match message {
                Some(message) => session.client_message(message).await,
                None => break,
            },
            update = updates.recv() => match update {
                Ok(update) => session.update(update).await,
                Err(broadcast::error::RecvError::Lagged(_)) => session.lagged().await,
                Err(broadcast::error::RecvError::Closed) => break,
            },
            _ = tick.tick(), if session.has_dirty_terminals() => session.flush_terminals().await,
            _ = session.terminals_requested() => session.flush_terminals().await,
            _ = outgoing.closed() => break,
        }
    }
}
