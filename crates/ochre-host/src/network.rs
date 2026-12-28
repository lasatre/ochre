//! The host's sockets (roadmap 7.5). The host router (`/rpc`, `/api/auth/*`, `/pair`) always
//! listens on `127.0.0.1:<host port>`, where Tailscale Serve, a Cloudflare tunnel and `ochre over-ssh` lead; MCP
//! and the hooks stay on the owner's own loopback port and are never served here. With Network
//! access on it also listens on the machine's private addresses (or the one the user chose),
//! one socket per address, the same port.
//!
//! A socket beyond loopback serves only a client that is on a private network itself: a router
//! port forward or a cloud VM would hand it public clients (T3's
//! `acceptsPrivateNetworkConnection`). Turning an address off, or Network access off, closes the
//! connections it already has.

use axum::Router;
use axum::serve::Listener;
use ochre_engine::Ochre;
use ochre_engine::reach::interfaces::accepts_private_connection;
use ochre_engine::reach::{Candidate, Listening, NetworkProblem, Reach, Tunnel};
use std::collections::BTreeMap;
use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

/// How often the machine's adapters are looked at again while Network access is on: a phone
/// hotspot, a VPN or a cable can come and go.
const ADAPTER_POLL: Duration = Duration::from_secs(15);

/// A connection that ends when its listener is switched off.
struct Guarded {
    io: TcpStream,
    gone: Pin<Box<dyn Future<Output = ()> + Send>>,
    dead: bool,
}

impl Guarded {
    fn check(&mut self, cx: &mut Context<'_>) -> bool {
        if !self.dead && self.gone.as_mut().poll(cx).is_ready() {
            self.dead = true;
        }
        self.dead
    }
}

fn aborted() -> std::io::Error {
    std::io::Error::from(std::io::ErrorKind::ConnectionAborted)
}

impl AsyncRead for Guarded {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.check(cx) {
            return Poll::Ready(Err(aborted()));
        }
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl AsyncWrite for Guarded {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        if self.check(cx) {
            return Poll::Ready(Err(aborted()));
        }
        Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        if self.check(cx) {
            return Poll::Ready(Err(aborted()));
        }
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

/// A listener that drops clients outside the private networks and tags each connection so it
/// can be cut off later. The closing of `off`'s sender is the cut.
struct Private {
    inner: TcpListener,
    off: watch::Receiver<()>,
    dropped: Arc<Dropped>,
}

/// Connections refused for being outside the private networks: the first is logged, then at most
/// one line a minute with a count, so a flood from outside cannot grow the log without bound.
#[derive(Default)]
struct Dropped {
    since_log: AtomicU64,
    last_log: std::sync::Mutex<Option<Instant>>,
}

impl Dropped {
    fn note(&self, local: SocketAddr, remote: SocketAddr) {
        let count = self.since_log.fetch_add(1, Ordering::Relaxed) + 1;
        let mut last = self
            .last_log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if last.is_none_or(|at| at.elapsed() >= Duration::from_secs(60)) {
            *last = Some(Instant::now());
            self.since_log.store(0, Ordering::Relaxed);
            tracing::warn!(%local, %remote, closed = count, "closed a connection outside the private network");
        }
    }
}

impl Listener for Private {
    type Io = Guarded;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.inner.accept().await {
                Ok((io, remote)) => {
                    let Ok(local) = io.local_addr() else { continue };
                    if !accepts_private_connection(local.ip(), remote.ip()) {
                        self.dropped.note(local, remote);
                        continue;
                    }
                    let mut off = self.off.clone();
                    let gone = Box::pin(async move {
                        // `changed` errors when the sender is dropped: the listener was switched off.
                        let _ = off.changed().await;
                    });
                    return (
                        Guarded {
                            io,
                            gone,
                            dead: false,
                        },
                        remote,
                    );
                }
                Err(e) => {
                    tracing::debug!(error = %e, "accept failed");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}

struct Bound {
    candidate: Candidate,
    task: tokio::task::JoinHandle<()>,
    /// Dropping it cuts the listener's connections.
    _off: watch::Sender<()>,
}

impl Drop for Bound {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Starts the listeners and keeps them as the settings and the machine's adapters say. Returns at
/// once; progress is reported through [`Reach::report_listening`].
pub fn start(ochre: &Ochre, router: Router) {
    tokio::spawn(run(ochre.reach().clone(), router));
}

/// Listens on the remembered port, or on a new one when another program has it. A named tunnel
/// is told its port at Cloudflare, not by Ochre, so while one is on Ochre does not move away and
/// leave the visitors to that program unsaid: it reports the problem and waits for the port.
async fn bind_loopback(reach: &Arc<Reach>) -> std::io::Result<TcpListener> {
    let mut settings = reach.subscribe();
    let mut stale = true;
    loop {
        let preferred = reach.settings().host_port;
        if preferred == 0 {
            break;
        }
        let Err(e) = (match TcpListener::bind((Ipv4Addr::LOCALHOST, preferred)).await {
            Ok(listener) => return Ok(listener),
            Err(e) => Err::<(), _>(e),
        }) else {
            break;
        };
        if std::mem::take(&mut stale) {
            reach.release_stale(preferred).await;
        }
        if !matches!(settings.borrow_and_update().tunnel, Tunnel::Named { .. }) {
            break;
        }
        reach.report_listening(
            0,
            Vec::new(),
            Some(NetworkProblem::Host {
                message: format!(
                    "another program has port {preferred}, where the named tunnel sends its visitors ({e}). Close that program, or turn the tunnel off"
                ),
            }),
        );
        tokio::select! {
            r = settings.changed() => if r.is_err() { break },
            () = tokio::time::sleep(ADAPTER_POLL) => {}
        }
    }
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await
}

/// What strangers may hold of a listener.
#[derive(Clone, Copy)]
pub(crate) struct Limits {
    /// Connections at once; more are closed as they come.
    pub(crate) connections: usize,
    /// How long a connection may take to send a request's head, the wait for one included.
    pub(crate) head: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connections: 256,
            head: Duration::from_secs(30),
        }
    }
}

/// `axum::serve` with [`Limits`], which it has no place for. HTTP/1.1 only: that is what
/// browsers without TLS, `cloudflared` and Tailscale Serve speak to a plain port.
pub(crate) async fn serve<L>(mut listener: L, router: Router, limits: Limits)
where
    L: Listener<Addr = SocketAddr>,
{
    let free = Arc::new(tokio::sync::Semaphore::new(limits.connections));
    loop {
        let (io, remote) = listener.accept().await;
        let Ok(slot) = free.clone().try_acquire_owned() else {
            tracing::debug!(%remote, "closed a connection: too many are open");
            continue;
        };
        let peer = axum::extract::connect_info::ConnectInfo(remote);
        let app = router.clone().layer(axum::Extension(peer));
        tokio::spawn(async move {
            let service = hyper_util::service::TowerToHyperService::new(app);
            let served = hyper::server::conn::http1::Builder::new()
                .timer(hyper_util::rt::TokioTimer::new())
                .header_read_timeout(limits.head)
                .serve_connection(hyper_util::rt::TokioIo::new(io), service)
                .with_upgrades()
                .await;
            if let Err(error) = served {
                tracing::debug!(%error, "a connection ended early");
            }
            drop(slot);
        });
    }
}

async fn run(reach: Arc<Reach>, router: Router) {
    let listener = match bind_loopback(&reach).await {
        Ok(l) => l,
        Err(e) => {
            reach.report_listening(
                0,
                Vec::new(),
                Some(NetworkProblem::Host {
                    message: e.to_string(),
                }),
            );
            return;
        }
    };
    let Ok(local) = listener.local_addr() else {
        return;
    };
    let port = local.port();
    tokio::spawn(serve(listener, router.clone(), Limits::default()));
    reach.report_listening(port, Vec::new(), None);

    let dropped = Arc::new(Dropped::default());
    let mut bound: BTreeMap<Ipv4Addr, Bound> = BTreeMap::new();
    let mut settings = reach.subscribe();
    let mut tick = tokio::time::interval(ADAPTER_POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let (listening, error) = reconcile(&reach, &router, port, &mut bound, &dropped).await;
        reach.report_listening(port, listening, error);
        tokio::select! {
            r = settings.changed() => if r.is_err() { return; },
            _ = tick.tick() => {}
        }
    }
}

/// Brings the listeners to what the settings want; returns what listens now and why anything
/// wanted does not.
async fn reconcile(
    reach: &Reach,
    router: &Router,
    port: u16,
    bound: &mut BTreeMap<Ipv4Addr, Bound>,
    dropped: &Arc<Dropped>,
) -> (Vec<Listening>, Option<NetworkProblem>) {
    let settings = reach.settings();
    let wanted = reach.wanted_addresses();
    bound.retain(|ip, _| wanted.iter().any(|c| c.ip == *ip));
    let mut error = None;
    for candidate in &wanted {
        if bound.contains_key(&candidate.ip) {
            continue;
        }
        match TcpListener::bind((candidate.ip, port)).await {
            Ok(inner) => {
                let (off_tx, off_rx) = watch::channel(());
                let private = Private {
                    inner,
                    off: off_rx,
                    dropped: dropped.clone(),
                };
                let task = tokio::spawn(serve(private, router.clone(), Limits::default()));
                bound.insert(
                    candidate.ip,
                    Bound {
                        candidate: candidate.clone(),
                        task,
                        _off: off_tx,
                    },
                );
            }
            Err(e) => {
                error.get_or_insert_with(|| NetworkProblem::Bind {
                    address: format!("{}:{port}", candidate.ip),
                    message: e.to_string(),
                });
            }
        }
    }
    if settings.network_access && wanted.is_empty() {
        error = Some(match &settings.interface {
            Some(ip) => NetworkProblem::AddressGone {
                address: ip.clone(),
            },
            None => NetworkProblem::NoAddress,
        });
    }
    let listening = bound
        .values()
        .map(|b| Listening {
            ip: b.candidate.ip,
            kind: b.candidate.kind,
            iface: b.candidate.iface.clone(),
        })
        .collect();
    (listening, error)
}
