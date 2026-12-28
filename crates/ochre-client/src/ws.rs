//! The WebSocket link to a running owner (ADR-033). A ticket is minted with the owner's token,
//! the socket opens with it, the host's `Hello` is checked against `PROTOCOL`, and the socket
//! is pumped into one [`Link`] for the whole life of the [`Client`]. The supervisor that owns
//! every retry is `crate::supervisor`, shared with the browser; this file is the native side of
//! its three traits (`tokio-tungstenite`, `ureq`, tokio's clock).

use crate::machines::Line;
use crate::remote::{self, Address, Remote};
use crate::supervisor::{Clock, Failure, Frame, Socket, Transport, supervise};
use crate::{Client, ClientError, ConnectionState, Link};
use futures_util::{SinkExt, StreamExt};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::{self, Message};

pub use crate::supervisor::{Options, Serve, Takeover};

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

type Source = Arc<dyn Fn() -> Result<Target, Failure> + Send + Sync>;

/// The host of the next attempt.
struct Target {
    address: Address,
    token: String,
    /// What has to hold before it gets the token (not asked of this computer's own Ochre, whose
    /// address and token come from the same private file).
    remote: Option<Remote>,
}

impl Target {
    fn authority(&self) -> Option<&[u8]> {
        self.remote.as_ref()?.authority.as_deref()
    }
}

impl From<Endpoint> for Target {
    fn from(endpoint: Endpoint) -> Self {
        Self {
            address: Address {
                secure: false,
                host: endpoint.host,
                port: endpoint.port,
            },
            token: endpoint.token,
            remote: None,
        }
    }
}

impl From<Remote> for Target {
    fn from(remote: Remote) -> Self {
        Self {
            address: remote.address.clone(),
            token: remote.token.clone(),
            remote: Some(remote),
        }
    }
}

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
    let source: Source = Arc::new(move || {
        let none = || Failure::Transient("no Ochre is running here".to_owned());
        endpoint().map(Target::from).ok_or_else(none)
    });
    connect_to(source, None, runtime, options, takeover)
}

/// A client on a paired machine; `remote` is asked at every attempt, so a machine that was paired
/// again or got another address is found. `None` is a machine without a usable token: the client
/// waits in [`ConnectionState::Refused`] until it is told to try again.
pub fn connect_remote(
    remote: impl Fn() -> Option<Remote> + Send + Sync + 'static,
    runtime: &tokio::runtime::Handle,
    options: Options,
) -> Client {
    connect_remote_by(remote, None, runtime, options)
}

/// [`connect_remote`] where `line` leads to a machine that is not reached directly.
pub(crate) fn connect_remote_by(
    remote: impl Fn() -> Option<Remote> + Send + Sync + 'static,
    line: Option<Line>,
    runtime: &tokio::runtime::Handle,
    options: Options,
) -> Client {
    let source: Source = Arc::new(move || {
        let none = || Failure::Refused("this machine has to be paired again".to_owned());
        remote().map(Target::from).ok_or_else(none)
    });
    connect_to(source, line, runtime, options, None)
}

fn connect_to(
    source: Source,
    line: Option<Line>,
    runtime: &tokio::runtime::Handle,
    options: Options,
    takeover: Option<Takeover>,
) -> Client {
    let (link, end) = Link::pair_at(ConnectionState::Connecting);
    let client = Client::over_with(link, runtime, Some(options.request_timeout));
    let files = source.clone();
    let _ = client
        .inner
        .upload
        .set(Arc::new(move |name, bytes, capture| {
            upload(
                files().map_err(|_| ClientError::Closed)?,
                name,
                bytes,
                capture,
            )
        }));
    let transport = Native {
        source,
        line,
        open_timeout: options.open_timeout,
    };
    runtime.spawn(supervise(transport, TokioClock, end, options, takeover));
    client
}

/// Long enough for 50 MB over a slow network, and short enough that a host that hangs is told.
const UPLOAD_LIMIT: Duration = Duration::from_secs(120);

/// `POST /api/attachments` with the token. A capture's data goes in front of its image, its
/// length in the address.
fn upload(
    target: Target,
    name: &str,
    bytes: &[u8],
    source: Option<&ochre_wire::snapshot::Source>,
) -> Result<String, ClientError> {
    let mut url = target.address.http("/api/attachments?name=");
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            url.push(char::from(b));
        } else {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    let mut body = Vec::new();
    if let Some(source) = source {
        body = serde_json::to_vec(source).map_err(|e| ClientError::Decode(e.to_string()))?;
        url.push_str(&format!("&source={}", body.len()));
        body.extend_from_slice(bytes);
    }
    let agent = remote::agent(target.authority(), UPLOAD_LIMIT);
    if let Some(remote) = &target.remote {
        remote.check(&agent).map_err(|_| ClientError::Closed)?;
    }
    let sent = agent
        .post(&url)
        .header("Authorization", format!("Bearer {}", target.token))
        .content_type("application/octet-stream")
        .send(if source.is_some() { &body } else { bytes });
    let mut response = sent.map_err(|e| match e {
        ureq::Error::Timeout(_) => ClientError::Timeout,
        _ => ClientError::Closed,
    })?;
    let ok = response.status().is_success();
    let answer = response
        .body_mut()
        .read_to_string()
        .map_err(|_| ClientError::Closed)?;
    if ok {
        return serde_json::from_str::<ochre_wire::workspace::AttachmentSaved>(&answer)
            .map(|saved| saved.file)
            .map_err(|e| ClientError::Decode(e.to_string()));
    }
    Err(ClientError::Wire(
        serde_json::from_str(&answer)
            .unwrap_or_else(|_| ochre_wire::WireError::new("internal", answer)),
    ))
}

struct TokioClock;

impl Clock for TokioClock {
    fn now(&self) -> Duration {
        // Tokio's own clock, so a test that pauses time moves the supervisor's deadlines too.
        static START: std::sync::OnceLock<tokio::time::Instant> = std::sync::OnceLock::new();
        tokio::time::Instant::now()
            .saturating_duration_since(*START.get_or_init(tokio::time::Instant::now))
    }

    async fn sleep(&self, delay: Duration) {
        tokio::time::sleep(delay).await;
    }

    fn jitter(&self) -> f64 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        0.8 + f64::from(nanos % 400) / 1000.0
    }
}

struct Native {
    source: Source,
    line: Option<Line>,
    open_timeout: Duration,
}

type Stream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

impl Transport for Native {
    type Ticket = (Target, String);
    type Socket = Tungstenite;

    async fn ready(&self) -> Result<(), Failure> {
        match &self.line {
            Some(line) => line.ready().await.map_err(Failure::Transient),
            None => Ok(()),
        }
    }

    /// `POST /api/ws-ticket` with the token, off the runtime's threads.
    async fn ticket(&self) -> Result<Self::Ticket, Failure> {
        let target = (self.source)()?;
        let limit = self.open_timeout;
        tokio::task::spawn_blocking(move || mint(target, limit))
            .await
            .map_err(|e| Failure::Transient(e.to_string()))?
    }

    async fn connect(&self, (target, ticket): Self::Ticket) -> Result<Self::Socket, Failure> {
        let url = target.address.ws(&format!("/rpc?ticket={ticket}"));
        let connector = if target.address.secure {
            let made = remote::connector(target.authority());
            Some(made.map_err(|e| Failure::Transient(e.to_string()))?)
        } else {
            None
        };
        let (stream, _) =
            tokio_tungstenite::connect_async_tls_with_config(url, Some(limits()), false, connector)
                .await
                .map_err(|e| match e {
                    tungstenite::Error::Http(response) if response.status().as_u16() == 401 => {
                        Failure::Refused("the ticket was refused".to_owned())
                    }
                    other => Failure::Transient(other.to_string()),
                })?;
        Ok(Tungstenite(stream))
    }
}

/// A ticket for the socket, from a host that may have the token.
fn mint(target: Target, limit: Duration) -> Result<(Target, String), Failure> {
    let agent = remote::agent(target.authority(), limit);
    if let Some(remote) = &target.remote {
        remote.check(&agent).map_err(Failure::Transient)?;
    }
    let failed = |e: ureq::Error| Failure::Transient(e.to_string());
    let mut response = agent
        .post(target.address.http("/api/ws-ticket"))
        .header("Authorization", format!("Bearer {}", target.token))
        .send_empty()
        .map_err(failed)?;
    match response.status().as_u16() {
        200 => {}
        401 | 403 => return Err(Failure::Refused("the host refused the token".to_owned())),
        other => return Err(Failure::Transient(format!("the host answered {other}"))),
    }
    let body = response.body_mut().read_to_string().map_err(failed)?;
    let ticket = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v["ticket"].as_str().map(str::to_owned));
    match ticket {
        Some(ticket) => Ok((target, ticket)),
        None => Err(Failure::Transient("the host sent no ticket".to_owned())),
    }
}

/// The largest message taken from a host: a file of the largest size `asset_get` sends, as base64
/// in one frame, with room for what is around it.
const MESSAGE_MAX: usize = 48 * 1024 * 1024;

fn limits() -> tungstenite::protocol::WebSocketConfig {
    tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(MESSAGE_MAX))
        .max_frame_size(Some(MESSAGE_MAX))
}

struct Tungstenite(Stream);

impl Socket for Tungstenite {
    async fn recv(&mut self) -> Result<Frame, String> {
        match self.0.next().await {
            Some(Ok(Message::Text(text))) => Ok(Frame::Text(text.as_str().to_owned())),
            Some(Ok(Message::Close(_))) | None => Ok(Frame::Closed),
            Some(Ok(_)) => Ok(Frame::Alive),
            Some(Err(e)) => Err(e.to_string()),
        }
    }

    async fn send(&mut self, text: String) -> Result<(), String> {
        self.0
            .send(Message::text(text))
            .await
            .map_err(|e| e.to_string())
    }

    async fn ping(&mut self) -> Result<(), String> {
        self.0
            .send(Message::Ping(Default::default()))
            .await
            .map_err(|e| e.to_string())
    }

    async fn close(&mut self) {
        let _ = self.0.close(None).await;
    }
}
