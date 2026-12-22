//! The WebSocket link to a running owner (ADR-033). A ticket is minted with the owner's token,
//! the socket opens with it, the host's `Hello` is checked against `PROTOCOL`, and the socket
//! is pumped into one [`Link`] for the whole life of the [`Client`]. The supervisor that owns
//! every retry is `crate::supervisor`, shared with the browser; this file is the native side of
//! its three traits (`tokio-tungstenite`, `ureq`, tokio's clock).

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

type Source = Arc<dyn Fn() -> Option<Endpoint> + Send + Sync>;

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
    let source: Source = Arc::new(endpoint);
    let files = source.clone();
    let _ = client
        .inner
        .upload
        .set(Arc::new(move |name, bytes, capture| {
            upload(files().ok_or(ClientError::Closed)?, name, bytes, capture)
        }));
    let transport = Native {
        source,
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
    endpoint: Endpoint,
    name: &str,
    bytes: &[u8],
    source: Option<&ochre_wire::snapshot::Source>,
) -> Result<String, ClientError> {
    let mut url = format!(
        "http://{}:{}/api/attachments?name=",
        endpoint.host, endpoint.port
    );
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
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(UPLOAD_LIMIT))
        .http_status_as_error(false)
        .build()
        .into();
    let sent = agent
        .post(&url)
        .header("Authorization", format!("Bearer {}", endpoint.token))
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
    open_timeout: Duration,
}

type Stream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

impl Transport for Native {
    type Ticket = (Endpoint, String);
    type Socket = Tungstenite;

    /// `POST /api/ws-ticket` with the token, off the runtime's threads.
    async fn ticket(&self) -> Result<Self::Ticket, Failure> {
        let Some(endpoint) = (self.source)() else {
            return Err(Failure::Transient("no Ochre is running here".to_owned()));
        };
        let url = format!("http://{}:{}/api/ws-ticket", endpoint.host, endpoint.port);
        let bearer = format!("Bearer {}", endpoint.token);
        let limit = self.open_timeout;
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
                .map(|ticket| (endpoint, ticket))
                .ok_or_else(|| Failure::Transient("the host sent no ticket".to_owned())),
            Err(ureq::Error::StatusCode(401 | 403)) => {
                Err(Failure::Refused("the host refused the token".to_owned()))
            }
            Err(e) => Err(Failure::Transient(e.to_string())),
        }
    }

    async fn connect(&self, (endpoint, ticket): Self::Ticket) -> Result<Self::Socket, Failure> {
        let url = format!(
            "ws://{}:{}/rpc?ticket={ticket}",
            endpoint.host, endpoint.port
        );
        let (stream, _) = tokio_tungstenite::connect_async(url)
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
