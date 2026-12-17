//! The WebSocket link to a running owner (ADR-033). A ticket is minted with the owner's token,
//! the socket opens with it, the host's `Hello` is checked against [`PROTOCOL`], and the socket
//! is pumped into one [`Link`] for the whole life of the [`Client`]. One supervisor owns every
//! retry: a drop fails the calls in flight, then reconnects with a capped, jittered backoff, and
//! the client resumes from its replica's seq (`Client::resume`), so a drop costs the events it
//! missed and not a snapshot.

use crate::{Client, ConnectionState, Link, LinkEnd};
use futures_util::{SinkExt, StreamExt};
use ochre_wire::{ClientMessage, DISCONNECTED, PROTOCOL, ServerMessage, WireError};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::time::{interval_at, sleep, timeout};
use tokio_tungstenite::tungstenite::{self, Message};

/// Where an owner listens and the credential for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub token: String,
}

impl Endpoint {
    /// The owner of `home`, from its `endpoint.json` (loopback).
    pub fn read(home: &Path) -> Option<Self> {
        let file: serde_json::Value =
            serde_json::from_slice(&std::fs::read(home.join("endpoint.json")).ok()?).ok()?;
        Some(Self {
            host: "127.0.0.1".to_owned(),
            port: u16::try_from(file["port"].as_u64()?).ok()?,
            token: file["token"].as_str()?.to_owned(),
        })
    }
}

/// How patient the link is. The defaults are for a person at a window; tests shrink them.
#[derive(Clone, Debug)]
pub struct Options {
    /// The wait after the first failure; it doubles up to `max_delay`.
    pub first_delay: Duration,
    pub max_delay: Duration,
    /// A connection must stay up this long before the backoff starts over.
    pub stable_after: Duration,
    /// How long a call waits for its answer.
    pub request_timeout: Duration,
    /// How long the ticket, the upgrade and the host's `Hello` may each take.
    pub open_timeout: Duration,
    /// A ping goes out this often; a socket that has said nothing for `dead_after` is dropped.
    pub ping_every: Duration,
    pub dead_after: Duration,
    /// How long the link must have been down before a [`Takeover`] is asked.
    pub takeover_after: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            first_delay: Duration::from_millis(250),
            max_delay: Duration::from_secs(10),
            stable_after: Duration::from_secs(5),
            request_timeout: Duration::from_secs(120),
            open_timeout: Duration::from_secs(10),
            ping_every: Duration::from_secs(10),
            dead_after: Duration::from_secs(30),
            takeover_after: Duration::from_secs(3),
        }
    }
}

type Source = Arc<dyn Fn() -> Option<Endpoint> + Send + Sync>;

/// What takes over a link whose owner is gone: it carries the link's end on in this process.
pub type Serve = Box<dyn FnOnce(LinkEnd) + Send>;

/// Asked after a failed attempt once the link has been down for [`Options::takeover_after`]:
/// `Some` when this process has become the owner (it holds the home now) and `Serve` runs the
/// session over the same link, `None` while another owner holds the home or this process may not
/// own. The client sees a second `Hello` and resumes, so the window never notices a swap.
pub type Takeover = Arc<
    dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Serve>> + Send>>
        + Send
        + Sync,
>;

/// A client on the owner of `home`; `endpoint.json` is read again at every attempt, so an owner
/// that restarts on another port is found.
pub fn connect_home(home: &Path, runtime: &tokio::runtime::Handle, options: Options) -> Client {
    connect_home_or_own(home, runtime, options, None)
}

/// [`connect_home`] that also takes the home over when its owner goes away and `takeover`
/// can become the owner.
pub fn connect_home_or_own(
    home: &Path,
    runtime: &tokio::runtime::Handle,
    options: Options,
    takeover: Option<Takeover>,
) -> Client {
    let home = home.to_path_buf();
    connect_or_own(move || Endpoint::read(&home), runtime, options, takeover)
}

/// A client on whatever `endpoint` names now. Returns at once; [`Client::connection`] says how
/// it is doing and calls wait for the first connection.
pub fn connect(
    endpoint: impl Fn() -> Option<Endpoint> + Send + Sync + 'static,
    runtime: &tokio::runtime::Handle,
    options: Options,
) -> Client {
    connect_or_own(endpoint, runtime, options, None)
}

/// [`connect`] that also takes the owner's place when `takeover` can (see [`Takeover`]).
pub fn connect_or_own(
    endpoint: impl Fn() -> Option<Endpoint> + Send + Sync + 'static,
    runtime: &tokio::runtime::Handle,
    options: Options,
    takeover: Option<Takeover>,
) -> Client {
    let (link, end) = Link::pair_at(ConnectionState::Connecting);
    let client = Client::over_with(link, runtime, Some(options.request_timeout));
    runtime.spawn(supervise(Arc::new(endpoint), end, options, takeover));
    client
}

enum Failure {
    /// Worth another try after a backoff.
    Transient(String),
    /// The credential was refused.
    Refused(String),
    Incompatible(u32),
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// What the supervisor holds across sockets.
struct Ends<'a> {
    end: &'a mut LinkEnd,
    /// What the client sent while the first attempt runs, in order.
    held: Vec<ClientMessage>,
}

impl Ends<'_> {
    /// A message from the client while no socket is up: it waits for the first attempt, and
    /// fails once that has failed (a stream message is dropped; the next hello restarts them).
    async fn offline(&mut self, message: ClientMessage) -> bool {
        if *self.end.connection.borrow() == ConnectionState::Connecting {
            self.held.push(message);
            return true;
        }
        match message {
            ClientMessage::Request { id, .. } => self.fail(id).await,
            _ => true,
        }
    }

    /// The first attempt failed: what waited for it fails with it.
    async fn give_up_held(&mut self) -> bool {
        for message in std::mem::take(&mut self.held) {
            if !self.offline(message).await {
                return false;
            }
        }
        true
    }

    async fn fail(&self, id: u64) -> bool {
        let error = WireError::new(DISCONNECTED, "the connection to the host is down");
        self.end
            .outgoing
            .send(ServerMessage::err(id, error))
            .await
            .is_ok()
    }
}

async fn supervise(source: Source, mut end: LinkEnd, options: Options, takeover: Option<Takeover>) {
    if let Some(serve) = keep_connected(&source, &mut end, &options, takeover).await {
        serve(end);
    }
}

/// Keeps the link up until the client is gone (`None`) or this process took the home over and
/// the link goes on in it (`Some`).
async fn keep_connected(
    source: &Source,
    end: &mut LinkEnd,
    options: &Options,
    takeover: Option<Takeover>,
) -> Option<Serve> {
    let mut ends = Ends {
        end,
        held: Vec::new(),
    };
    let mut failures = 0u32;
    let mut ever = false;
    let mut down_since: Option<Instant> = None;
    loop {
        let opening = open(source, options);
        tokio::pin!(opening);
        let opened = loop {
            tokio::select! {
                opened = &mut opening => break opened,
                message = ends.end.incoming.recv() => match message {
                    Some(message) => { if !ends.offline(message).await { return None; } }
                    None => return None,
                },
            }
        };
        let wait = match opened {
            Ok((socket, hello)) => {
                ends.end.connection.send_replace(ConnectionState::Connected);
                if ends.end.outgoing.send(hello).await.is_err() {
                    return None;
                }
                down_since = None;
                let up = Instant::now();
                let reason = pump(socket, &mut ends, options).await?;
                ever = true;
                if up.elapsed() >= options.stable_after {
                    failures = 0;
                }
                failures += 1;
                reconnecting(&ends, failures, reason);
                Some(backoff(options, failures))
            }
            Err(Failure::Transient(error)) => {
                failures += 1;
                reconnecting(&ends, failures, error);
                Some(backoff(options, failures))
            }
            Err(Failure::Refused(why)) => {
                tracing::warn!(%why, "the host refused this client");
                ends.end
                    .connection
                    .send_replace(ConnectionState::Refused(why));
                None
            }
            Err(Failure::Incompatible(host)) => {
                tracing::warn!(host, ours = PROTOCOL, "the host speaks another protocol");
                ends.end
                    .connection
                    .send_replace(ConnectionState::Incompatible {
                        host,
                        client: PROTOCOL,
                    });
                None
            }
        };
        if !ends.give_up_held().await {
            return None;
        }
        if wait.is_some() {
            let since = *down_since.get_or_insert_with(Instant::now);
            if let Some(takeover) = &takeover
                && since.elapsed() >= options.takeover_after
                && let Some(serve) = takeover().await
            {
                ends.end.connection.send_replace(ConnectionState::Connected);
                return Some(serve);
            }
        }
        if !idle(&mut ends, wait).await {
            return None;
        }
        if wait.is_none() {
            // Told to try again after a refusal: start the backoff over.
            failures = 0;
            let state = if ever {
                ConnectionState::Reconnecting {
                    attempt: 1,
                    error: String::new(),
                }
            } else {
                ConnectionState::Connecting
            };
            ends.end.connection.send_replace(state);
        }
    }
}

fn reconnecting(ends: &Ends<'_>, attempt: u32, error: String) {
    tracing::info!(attempt, %error, "the host link is down");
    ends.end
        .connection
        .send_replace(ConnectionState::Reconnecting { attempt, error });
}

/// Waits out `delay` (forever when `None`) or until told to retry, answering the client's calls
/// meanwhile. False when the client is gone.
async fn idle(ends: &mut Ends<'_>, delay: Option<Duration>) -> bool {
    let retry = ends.end.retry.clone();
    let wake = async {
        match delay {
            Some(delay) => sleep(delay).await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(wake);
    loop {
        tokio::select! {
            () = &mut wake => return true,
            () = retry.notified() => return true,
            message = ends.end.incoming.recv() => match message {
                Some(message) => { if !ends.offline(message).await { return false; } }
                None => return false,
            },
        }
    }
}

/// Capped exponential backoff with up to a fifth of jitter either way.
fn backoff(options: &Options, failures: u32) -> Duration {
    let doubled = options
        .first_delay
        .saturating_mul(1u32 << failures.saturating_sub(1).min(16));
    let base = doubled.min(options.max_delay);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let jitter = 0.8 + f64::from(nanos % 400) / 1000.0;
    base.mul_f64(jitter)
}

/// One attempt: ticket, upgrade, and the host's `Hello` checked against [`PROTOCOL`].
async fn open(source: &Source, options: &Options) -> Result<(Socket, ServerMessage), Failure> {
    let Some(endpoint) = source() else {
        return Err(Failure::Transient("no Ochre is running here".to_owned()));
    };
    let ticket = timeout(options.open_timeout, ticket(&endpoint, options))
        .await
        .map_err(|_| Failure::Transient("minting a ticket timed out".to_owned()))??;
    let url = format!(
        "ws://{}:{}/rpc?ticket={ticket}",
        endpoint.host, endpoint.port
    );
    let (mut socket, _) = timeout(options.open_timeout, tokio_tungstenite::connect_async(url))
        .await
        .map_err(|_| Failure::Transient("opening the socket timed out".to_owned()))?
        .map_err(|e| match e {
            tungstenite::Error::Http(response) if response.status().as_u16() == 401 => {
                Failure::Refused("the ticket was refused".to_owned())
            }
            other => Failure::Transient(other.to_string()),
        })?;
    let hello = timeout(options.open_timeout, async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Text(text))) => {
                    break serde_json::from_str::<ServerMessage>(text.as_str()).ok();
                }
                Some(Ok(_)) => {}
                _ => break None,
            }
        }
    })
    .await
    .ok()
    .flatten();
    let Some(hello @ ServerMessage::Hello { protocol, .. }) = hello else {
        return Err(Failure::Transient("the host did not say hello".to_owned()));
    };
    if protocol != PROTOCOL {
        let _ = socket.close(None).await;
        return Err(Failure::Incompatible(protocol));
    }
    Ok((socket, hello))
}

/// `POST /api/ws-ticket` with the token, off the runtime's threads.
async fn ticket(endpoint: &Endpoint, options: &Options) -> Result<String, Failure> {
    let url = format!("http://{}:{}/api/ws-ticket", endpoint.host, endpoint.port);
    let bearer = format!("Bearer {}", endpoint.token);
    let limit = options.open_timeout;
    let answer = tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(limit))
            .build()
            .into();
        let mut response = agent
            .post(&url)
            .header("Authorization", &bearer)
            .send_empty()?;
        response.body_mut().read_to_string()
    })
    .await
    .map_err(|e| Failure::Transient(e.to_string()))?;
    match answer {
        Ok(body) => serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v["ticket"].as_str().map(str::to_owned))
            .ok_or_else(|| Failure::Transient("the host sent no ticket".to_owned())),
        Err(ureq::Error::StatusCode(401 | 403)) => {
            Err(Failure::Refused("the host refused the token".to_owned()))
        }
        Err(e) => Err(Failure::Transient(e.to_string())),
    }
}

/// Moves messages both ways until the socket ends; returns why, or `None` when the client is
/// gone. The calls the socket left unanswered fail before it returns.
async fn pump(socket: Socket, ends: &mut Ends<'_>, options: &Options) -> Option<String> {
    let (mut sink, mut stream) = socket.split();
    let mut inflight = HashSet::new();
    let mut last_heard = Instant::now();
    let mut ping = interval_at(
        tokio::time::Instant::now() + options.ping_every,
        options.ping_every,
    );
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut outgoing = std::mem::take(&mut ends.held);
    let reason = 'socket: {
        for message in outgoing.drain(..) {
            if let Err(e) = send(&mut sink, &mut inflight, message).await {
                break 'socket e;
            }
        }
        loop {
            tokio::select! {
                message = ends.end.incoming.recv() => {
                    let message = message?;
                    if let Err(e) = send(&mut sink, &mut inflight, message).await {
                        break 'socket e;
                    }
                }
                frame = stream.next() => match frame {
                    Some(Ok(Message::Text(text))) => {
                        last_heard = Instant::now();
                        let Ok(message) = serde_json::from_str::<ServerMessage>(text.as_str()) else {
                            continue;
                        };
                        if let ServerMessage::Response { id, .. } = &message {
                            inflight.remove(id);
                        }
                        if ends.end.outgoing.send(message).await.is_err() {
                            return None;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break 'socket "the host closed the socket".to_owned(),
                    Some(Err(e)) => break 'socket e.to_string(),
                    Some(Ok(_)) => last_heard = Instant::now(),
                },
                _ = ping.tick() => {
                    if last_heard.elapsed() > options.dead_after {
                        break 'socket "the host stopped answering".to_owned();
                    }
                    if let Err(e) = sink.send(Message::Ping(Default::default())).await {
                        break 'socket e.to_string();
                    }
                }
                () = ends.end.outgoing.closed() => return None,
            }
        }
    };
    for id in inflight {
        if !ends.fail(id).await {
            return None;
        }
    }
    Some(reason)
}

async fn send(
    sink: &mut futures_util::stream::SplitSink<Socket, Message>,
    inflight: &mut HashSet<u64>,
    message: ClientMessage,
) -> Result<(), String> {
    if let ClientMessage::Request { id, .. } = &message {
        inflight.insert(*id);
    }
    let text = serde_json::to_string(&message).map_err(|e| e.to_string())?;
    sink.send(Message::text(text))
        .await
        .map_err(|e| e.to_string())
}
