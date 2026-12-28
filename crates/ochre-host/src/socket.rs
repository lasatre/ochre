use crate::Host;
use crate::session::Session;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use ochre_wire::Scopes;
use ochre_wire::{ClientMessage, ServerMessage};
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};

/// Frames the host holds for a client that reads slowly before it waits for it.
const OUTBOX: usize = 256;
/// A busy terminal is one frame per this.
const TERMINAL_TICK: Duration = Duration::from_millis(50);

pub async fn upgrade(
    State(host): State<Host>,
    Query(query): Query<HashMap<String, String>>,
    ws: WebSocketUpgrade,
) -> Response {
    let Some((scopes, session_id)) = query.get("ticket").and_then(|t| host.tickets.redeem(t))
    else {
        return (StatusCode::UNAUTHORIZED, "invalid or used ticket").into_response();
    };
    // Listening before the look, and until the socket ends: a revoke is seen by one or the other.
    let revoked = host.ochre.access().revocations();
    // The session may have been revoked since the ticket was made.
    if let Some(id) = &session_id
        && !host.ochre.access().is_live(crate::methods::now_ms(), id)
    {
        return (StatusCode::UNAUTHORIZED, "session revoked").into_response();
    }
    ws.max_message_size(8 * 1024 * 1024)
        .on_upgrade(move |socket| serve(host, scopes, session_id, revoked, socket))
}

async fn serve(
    host: Host,
    scopes: Scopes,
    session_id: Option<String>,
    mut revoked: broadcast::Receiver<String>,
    socket: WebSocket,
) {
    use futures_util::{SinkExt, StreamExt};
    let _user = ochre_engine::in_use::enter();
    let (mut sink, mut stream) = socket.split();
    let (out, mut outbox) = mpsc::channel::<ServerMessage>(OUTBOX);
    let mut session = Session::new(host.ochre.clone(), scopes, session_id.clone(), out.clone())
        .with_answers(host.answers.clone());
    let mut updates = host.ochre.subscribe();
    // Subscribed before the hello, so nothing committed after it is missed.
    let writer = tokio::spawn(async move {
        while let Some(message) = outbox.recv().await {
            let Ok(text) = serde_json::to_string(&message) else {
                continue;
            };
            if sink.send(Message::text(text)).await.is_err() {
                return;
            }
        }
        let _ = sink
            .send(Message::Close(Some(CloseFrame {
                code: 1000,
                reason: "".into(),
            })))
            .await;
    });
    let _ = out.send(session.hello()).await;
    let mut tick = tokio::time::interval(TERMINAL_TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // One question for the whole loop: what waits for a slow client (its outbox is full) must not
    // keep a revoke from being seen.
    let ended = async {
        loop {
            match revoked.recv().await {
                Ok(id) if session_id.as_deref() == Some(id.as_str()) => return,
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let live = session_id
                        .as_deref()
                        .is_none_or(|id| host.ochre.access().is_live(crate::methods::now_ms(), id));
                    if !live {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => return,
                Ok(_) => {}
            }
        }
    };
    let pump = async {
        loop {
            tokio::select! {
                frame = stream.next() => match frame {
                    Some(Ok(Message::Text(text))) => match serde_json::from_str::<ClientMessage>(&text) {
                        Ok(message) => session.client_message(message).await,
                        Err(e) => tracing::debug!(error = %e, "ignoring an unreadable client message"),
                    },
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                },
                update = updates.recv() => match update {
                    Ok(update) => session.update(update).await,
                    Err(broadcast::error::RecvError::Lagged(_)) => session.lagged().await,
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                _ = tick.tick(), if session.has_dirty_terminals() => session.flush_terminals().await,
                _ = session.terminals_requested() => session.flush_terminals().await,
                _ = out.closed() => break,
            }
        }
    };
    tokio::select! {
        biased;
        () = ended => {}
        () = pump => {}
    }
    drop(session);
    drop(out);
    writer.abort();
}
