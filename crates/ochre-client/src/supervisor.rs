//! The reconnecting supervisor, the same code for the desktop's `tokio-tungstenite` socket and a
//! browser's `WebSocket` (ADR-033, 7.4). One supervisor owns every retry of a [`Link`]: it mints a
//! ticket, opens the socket, checks the host's `Hello` against [`PROTOCOL`], pumps frames both
//! ways, and on a drop fails the calls in flight and reconnects with a capped, jittered backoff.
//! What differs per target is behind three small traits: [`Transport`] (ticket and socket),
//! [`Socket`] and [`Clock`].

use crate::{ConnectionState, LinkEnd};
use ochre_core::marker::{MaybeSend, MaybeSync};
use ochre_wire::{ClientMessage, DISCONNECTED, INTERRUPTED, PROTOCOL, ServerMessage, WireError};
use std::collections::HashSet;
use std::future::Future;
use std::time::Duration;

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
    /// How long a socket may stay silent after the page asked "are you there?" (a nudge: the tab
    /// woke up, the network came back) before it is replaced without waiting for `dead_after`.
    pub probe_within: Duration,
    /// How long the link must have been down before a [`Takeover`] is asked.
    pub takeover_after: Duration,
    /// Set by a browser page, whose files belong to one build of the host: a host that says
    /// another version is [`Failure::Incompatible`]. A window of its own takes any version.
    pub version: Option<&'static str>,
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
            probe_within: Duration::from_secs(3),
            takeover_after: Duration::from_secs(3),
            version: None,
        }
    }
}

/// What takes over a link whose owner is gone: it carries the link's end on in this process.
pub type Serve = Box<dyn FnOnce(LinkEnd) + Send>;

/// Asked after a failed attempt once the link has been down for [`Options::takeover_after`]:
/// `Some` when this process has become the owner (it holds the home now) and `Serve` runs the
/// session over the same link, `None` while another owner holds the home or this process may not
/// own. The client sees a second `Hello` and resumes, so the window never notices a swap.
pub type Takeover = std::sync::Arc<
    dyn Fn() -> std::pin::Pin<Box<dyn Future<Output = Option<Serve>> + Send>> + Send + Sync,
>;

/// Why an attempt failed.
pub enum Failure {
    /// Worth another try after a backoff.
    Transient(String),
    /// The credential was refused.
    Refused(String),
    /// The host speaks another protocol version, or is another build than the page's.
    Incompatible(u32),
}

/// One frame of a socket.
pub enum Frame {
    /// A text frame: one JSON message.
    Text(String),
    /// Any other frame that shows the peer is alive (a pong, a binary frame to ignore).
    Alive,
    /// The peer closed the socket.
    Closed,
}

/// An open socket. `recv` must be cancel-safe: the pump drops it whenever another branch wins.
pub trait Socket: MaybeSend {
    fn recv(&mut self) -> impl Future<Output = Result<Frame, String>> + MaybeSend;
    fn send(&mut self, text: String) -> impl Future<Output = Result<(), String>> + MaybeSend;
    /// "Are you there?": a WebSocket ping frame natively; a browser cannot send one and asks
    /// with the wire method `ping` instead, swallowing the answer (a [`Frame::Alive`]).
    fn ping(&mut self) -> impl Future<Output = Result<(), String>> + MaybeSend;
    fn close(&mut self) -> impl Future<Output = ()> + MaybeSend;
}

/// How a socket is made: a ticket, then the socket that presents it.
pub trait Transport: MaybeSend + MaybeSync {
    type Ticket: MaybeSend;
    type Socket: Socket;
    /// What has to be there before an attempt, such as a tunnel. It has no time limit of the
    /// link's: a person may have to answer something.
    fn ready(&self) -> impl Future<Output = Result<(), Failure>> + MaybeSend {
        async { Ok(()) }
    }
    fn ticket(&self) -> impl Future<Output = Result<Self::Ticket, Failure>> + MaybeSend;
    fn connect(
        &self,
        ticket: Self::Ticket,
    ) -> impl Future<Output = Result<Self::Socket, Failure>> + MaybeSend;
}

/// Time. A fake one lets tests run the backoff without waiting.
pub trait Clock: MaybeSend + MaybeSync {
    /// Time since some fixed point (only differences are used).
    fn now(&self) -> Duration;
    fn sleep(&self, delay: Duration) -> impl Future<Output = ()> + MaybeSend;
    /// A factor around 1 (0.8 to 1.2) the backoff is multiplied by.
    fn jitter(&self) -> f64 {
        1.0
    }
}

/// `future`, or `None` when `limit` passes first.
async fn within<C: Clock, T>(
    clock: &C,
    limit: Duration,
    future: impl Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        value = future => Some(value),
        () = clock.sleep(limit) => None,
    }
}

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
            ClientMessage::Request { id, .. } => self.fail(id, DISCONNECTED).await,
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

    async fn fail(&self, id: u64, code: &str) -> bool {
        let error = WireError::new(code, "the connection to the host is down");
        self.end
            .outgoing
            .send(ServerMessage::err(id, error))
            .await
            .is_ok()
    }
}

/// Keeps `end`'s link up until the client is gone, or hands it to `takeover`'s [`Serve`].
pub async fn supervise<T: Transport, C: Clock>(
    transport: T,
    clock: C,
    mut end: LinkEnd,
    options: Options,
    takeover: Option<Takeover>,
) {
    if let Some(serve) = keep_connected(&transport, &clock, &mut end, &options, takeover).await {
        serve(end);
    }
}

/// Keeps the link up until the client is gone (`None`) or this process took the home over and
/// the link goes on in it (`Some`).
async fn keep_connected<T: Transport, C: Clock>(
    transport: &T,
    clock: &C,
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
    let mut down_since: Option<Duration> = None;
    loop {
        let opening = open(transport, clock, options);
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
                let up = clock.now();
                let reason = pump(socket, &mut ends, clock, options).await?;
                ever = true;
                if clock.now().saturating_sub(up) >= options.stable_after {
                    failures = 0;
                }
                failures += 1;
                reconnecting(&ends, failures, reason);
                Some(backoff(clock, options, failures))
            }
            Err(Failure::Transient(error)) => {
                failures += 1;
                reconnecting(&ends, failures, error);
                Some(backoff(clock, options, failures))
            }
            Err(Failure::Refused(why)) => {
                tracing::warn!(%why, "the host refused this client");
                ends.end
                    .connection
                    .send_replace(ConnectionState::Refused(why));
                None
            }
            Err(Failure::Incompatible(host)) => {
                tracing::warn!(host, ours = PROTOCOL, "the host does not fit this client");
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
            let since = *down_since.get_or_insert_with(|| clock.now());
            if let Some(takeover) = &takeover
                && clock.now().saturating_sub(since) >= options.takeover_after
                && let Some(serve) = takeover().await
            {
                ends.end.connection.send_replace(ConnectionState::Connected);
                return Some(serve);
            }
        }
        if !idle(&mut ends, clock, wait).await {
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
async fn idle<C: Clock>(ends: &mut Ends<'_>, clock: &C, delay: Option<Duration>) -> bool {
    let retry = ends.end.retry.clone();
    let wake = async {
        match delay {
            Some(delay) => clock.sleep(delay).await,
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
fn backoff<C: Clock>(clock: &C, options: &Options, failures: u32) -> Duration {
    let doubled = options
        .first_delay
        .saturating_mul(1u32 << failures.saturating_sub(1).min(16));
    doubled.min(options.max_delay).mul_f64(clock.jitter())
}

/// One attempt: ticket, upgrade, and the host's `Hello` checked against [`PROTOCOL`].
async fn open<T: Transport, C: Clock>(
    transport: &T,
    clock: &C,
    options: &Options,
) -> Result<(T::Socket, ServerMessage), Failure> {
    transport.ready().await?;
    let ticket = within(clock, options.open_timeout, transport.ticket())
        .await
        .ok_or_else(|| Failure::Transient("minting a ticket timed out".to_owned()))??;
    let mut socket = within(clock, options.open_timeout, transport.connect(ticket))
        .await
        .ok_or_else(|| Failure::Transient("opening the socket timed out".to_owned()))??;
    let hello = within(clock, options.open_timeout, async {
        loop {
            match socket.recv().await {
                Ok(Frame::Text(text)) => break serde_json::from_str::<ServerMessage>(&text).ok(),
                Ok(Frame::Alive) => {}
                _ => break None,
            }
        }
    })
    .await
    .flatten();
    let Some(hello @ ServerMessage::Hello { protocol, .. }) = hello else {
        return Err(Failure::Transient("the host did not say hello".to_owned()));
    };
    let other_build = match (&hello, options.version) {
        (ServerMessage::Hello { features, .. }, Some(ours)) => features
            .iter()
            .filter_map(|f| f.strip_prefix(ochre_wire::VERSION_FEATURE))
            .any(|theirs| theirs != ours),
        _ => false,
    };
    if protocol != PROTOCOL || other_build {
        socket.close().await;
        return Err(Failure::Incompatible(protocol));
    }
    Ok((socket, hello))
}

/// Moves messages both ways until the socket ends; returns why, or `None` when the client is
/// gone. The calls the socket left unanswered fail before it returns.
async fn pump<S: Socket, C: Clock>(
    mut socket: S,
    ends: &mut Ends<'_>,
    clock: &C,
    options: &Options,
) -> Option<String> {
    let mut inflight = HashSet::new();
    let mut last_heard = clock.now();
    let retry = ends.end.retry.clone();
    let mut ping = Box::pin(clock.sleep(options.ping_every));
    // Set by a nudge: the socket must be heard from before this fires or it is replaced.
    let mut probe = None;
    let mut outgoing = std::mem::take(&mut ends.held);
    let reason = 'socket: {
        for message in outgoing.drain(..) {
            if let Err(e) = send(&mut socket, &mut inflight, message).await {
                break 'socket e;
            }
        }
        loop {
            tokio::select! {
                message = ends.end.incoming.recv() => {
                    let message = message?;
                    if let Err(e) = send(&mut socket, &mut inflight, message).await {
                        break 'socket e;
                    }
                }
                frame = socket.recv() => match frame {
                    Ok(Frame::Text(text)) => {
                        last_heard = clock.now();
                        probe = None;
                        let Ok(message) = serde_json::from_str::<ServerMessage>(&text) else {
                            continue;
                        };
                        if let ServerMessage::Response { id, .. } = &message {
                            inflight.remove(id);
                        }
                        if ends.end.outgoing.send(message).await.is_err() {
                            return None;
                        }
                    }
                    Ok(Frame::Closed) => break 'socket "the host closed the socket".to_owned(),
                    Err(e) => break 'socket e,
                    Ok(Frame::Alive) => {
                        last_heard = clock.now();
                        probe = None;
                    }
                },
                () = &mut ping => {
                    ping = Box::pin(clock.sleep(options.ping_every));
                    if clock.now().saturating_sub(last_heard) > options.dead_after {
                        break 'socket "the host stopped answering".to_owned();
                    }
                    if let Err(e) = socket.ping().await {
                        break 'socket e;
                    }
                }
                // The page asks whether the socket still works (it woke up, or the network came
                // back): a socket that slept through a dead connection gives no close event, so
                // ask and replace it when nothing answers soon.
                () = retry.notified() => {
                    if let Err(e) = socket.ping().await {
                        break 'socket e;
                    }
                    if probe.is_none() {
                        probe = Some(Box::pin(clock.sleep(options.probe_within)));
                    }
                }
                () = async {
                    match probe.as_mut() {
                        Some(sleeping) => sleeping.await,
                        None => std::future::pending().await,
                    }
                } => break 'socket "the host did not answer".to_owned(),
                () = ends.end.outgoing.closed() => return None,
            }
        }
    };
    for id in inflight {
        if !ends.fail(id, INTERRUPTED).await {
            return None;
        }
    }
    Some(reason)
}

async fn send<S: Socket>(
    socket: &mut S,
    inflight: &mut HashSet<u64>,
    message: ClientMessage,
) -> Result<(), String> {
    if let ClientMessage::Request { id, .. } = &message {
        inflight.insert(*id);
    }
    let text = serde_json::to_string(&message).map_err(|e| e.to_string())?;
    socket.send(text).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::sync::mpsc;

    /// A socket the test drives: it pushes the frames the host "sends" and reads what the
    /// client sent.
    struct Fake {
        from_host: mpsc::UnboundedReceiver<Frame>,
        to_host: mpsc::UnboundedSender<String>,
        pings: Arc<AtomicUsize>,
    }

    struct Peer {
        host: mpsc::UnboundedSender<Frame>,
        sent: mpsc::UnboundedReceiver<String>,
        pings: Arc<AtomicUsize>,
    }

    fn socket() -> (Fake, Peer) {
        let (host, from_host) = mpsc::unbounded_channel();
        let (to_host, sent) = mpsc::unbounded_channel();
        let pings = Arc::new(AtomicUsize::new(0));
        (
            Fake {
                from_host,
                to_host,
                pings: pings.clone(),
            },
            Peer { host, sent, pings },
        )
    }

    impl Socket for Fake {
        async fn recv(&mut self) -> Result<Frame, String> {
            Ok(self.from_host.recv().await.unwrap_or(Frame::Closed))
        }
        async fn send(&mut self, text: String) -> Result<(), String> {
            let _ = self.to_host.send(text);
            Ok(())
        }
        async fn ping(&mut self) -> Result<(), String> {
            self.pings.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        async fn close(&mut self) {}
    }

    enum Step {
        Fail(&'static str),
        Refuse,
        Socket(Fake),
    }

    /// Attempts in order; once they run out an attempt hangs.
    struct Script {
        steps: Mutex<VecDeque<Step>>,
        attempts: Arc<AtomicUsize>,
    }

    impl Transport for Script {
        type Ticket = ();
        type Socket = Fake;
        async fn ticket(&self) -> Result<(), Failure> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            let refused = matches!(
                self.steps.lock().expect("steps").front(),
                Some(Step::Refuse)
            );
            if refused {
                self.steps.lock().expect("steps").pop_front();
                return Err(Failure::Refused("no".to_owned()));
            }
            Ok(())
        }
        async fn connect(&self, (): ()) -> Result<Fake, Failure> {
            let step = self.steps.lock().expect("steps").pop_front();
            match step {
                Some(Step::Fail(why)) => Err(Failure::Transient(why.to_owned())),
                Some(Step::Socket(socket)) => Ok(socket),
                Some(Step::Refuse) | None => std::future::pending().await,
            }
        }
    }

    struct Paused(tokio::time::Instant);

    impl Clock for Paused {
        fn now(&self) -> Duration {
            self.0.elapsed()
        }
        async fn sleep(&self, delay: Duration) {
            tokio::time::sleep(delay).await;
        }
    }

    fn hello(protocol: u32) -> Frame {
        let hello = ServerMessage::Hello {
            protocol,
            host_id: "h".to_owned(),
            home_id: "home".to_owned(),
            features: Vec::new(),
            about: None,
        };
        Frame::Text(serde_json::to_string(&hello).expect("hello"))
    }

    struct Run {
        link: crate::Link,
        attempts: Arc<AtomicUsize>,
    }

    fn run(steps: Vec<Step>) -> Run {
        run_with(steps, Options::default())
    }

    fn run_with(steps: Vec<Step>, options: Options) -> Run {
        let (link, end) = crate::Link::pair_at(ConnectionState::Connecting);
        let attempts = Arc::new(AtomicUsize::new(0));
        let script = Script {
            steps: Mutex::new(steps.into()),
            attempts: attempts.clone(),
        };
        tokio::spawn(supervise(
            script,
            Paused(tokio::time::Instant::now()),
            end,
            options,
            None,
        ));
        Run { link, attempts }
    }

    async fn state_is(link: &mut crate::Link, ok: impl Fn(&ConnectionState) -> bool) {
        loop {
            if ok(&link.connection.borrow()) {
                return;
            }
            link.connection.changed().await.expect("supervisor alive");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_host_that_says_hello_makes_the_link_connected_and_its_hello_arrives() {
        let (fake, peer) = socket();
        let mut run = run(vec![Step::Socket(fake)]);
        peer.host.send(hello(PROTOCOL)).expect("send");
        let first = run.link.incoming.recv().await.expect("hello");
        assert!(matches!(first, ServerMessage::Hello { .. }));
        assert!(run.link.connection.borrow().is_connected());
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_attempt_waits_and_tries_again_with_a_growing_delay() {
        let (fake, peer) = socket();
        let mut run = run(vec![Step::Fail("a"), Step::Fail("b"), Step::Socket(fake)]);
        state_is(&mut run.link, |s| {
            matches!(s, ConnectionState::Reconnecting { attempt: 1, .. })
        })
        .await;
        peer.host.send(hello(PROTOCOL)).expect("send");
        state_is(&mut run.link, ConnectionState::is_connected).await;
        assert_eq!(run.attempts.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn the_backoff_starts_over_only_after_a_connection_that_lasted() {
        let (first, first_peer) = socket();
        let (second, second_peer) = socket();
        let mut run = run(vec![
            Step::Socket(first),
            Step::Socket(second),
            Step::Fail("down"),
        ]);
        first_peer.host.send(hello(PROTOCOL)).expect("send");
        state_is(&mut run.link, ConnectionState::is_connected).await;
        // Up for under `stable_after`: the next failure counts as the second.
        tokio::time::sleep(Duration::from_secs(1)).await;
        first_peer.host.send(Frame::Closed).expect("close");
        state_is(&mut run.link, |s| {
            matches!(s, ConnectionState::Reconnecting { attempt: 1, .. })
        })
        .await;
        second_peer.host.send(hello(PROTOCOL)).expect("send");
        state_is(&mut run.link, ConnectionState::is_connected).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        second_peer.host.send(Frame::Closed).expect("close");
        state_is(&mut run.link, |s| {
            matches!(s, ConnectionState::Reconnecting { attempt: 2, .. })
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_socket_that_goes_silent_is_replaced_after_the_dead_time() {
        let (fake, peer) = socket();
        let (next, next_peer) = socket();
        let mut run = run(vec![Step::Socket(fake), Step::Socket(next)]);
        peer.host.send(hello(PROTOCOL)).expect("send");
        state_is(&mut run.link, ConnectionState::is_connected).await;
        state_is(&mut run.link, |s| {
            matches!(s, ConnectionState::Reconnecting { error, .. } if error.contains("stopped answering"))
        })
        .await;
        assert!(peer.pings.load(Ordering::SeqCst) >= 2);
        next_peer.host.send(hello(PROTOCOL)).expect("send");
        state_is(&mut run.link, ConnectionState::is_connected).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_nudge_probes_and_replaces_a_socket_that_does_not_answer() {
        let (fake, peer) = socket();
        let (next, _next_peer) = socket();
        let mut run = run(vec![Step::Socket(fake), Step::Socket(next)]);
        peer.host.send(hello(PROTOCOL)).expect("send");
        state_is(&mut run.link, ConnectionState::is_connected).await;
        let before = peer.pings.load(Ordering::SeqCst);
        run.link.retry.notify_one();
        state_is(&mut run.link, |s| {
            matches!(s, ConnectionState::Reconnecting { error, .. } if error.contains("did not answer"))
        })
        .await;
        assert_eq!(peer.pings.load(Ordering::SeqCst), before + 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_nudge_that_is_answered_keeps_the_socket() {
        let (fake, peer) = socket();
        let mut run = run(vec![Step::Socket(fake)]);
        peer.host.send(hello(PROTOCOL)).expect("send");
        state_is(&mut run.link, ConnectionState::is_connected).await;
        run.link.retry.notify_one();
        tokio::time::sleep(Duration::from_millis(100)).await;
        peer.host.send(Frame::Alive).expect("pong");
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(run.link.connection.borrow().is_connected());
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_ticket_waits_for_the_user_and_then_tries_again() {
        let (fake, peer) = socket();
        let mut run = run(vec![Step::Refuse, Step::Socket(fake)]);
        state_is(&mut run.link, |s| matches!(s, ConnectionState::Refused(_))).await;
        tokio::time::sleep(Duration::from_secs(120)).await;
        assert_eq!(run.attempts.load(Ordering::SeqCst), 1);
        run.link.retry.notify_one();
        peer.host.send(hello(PROTOCOL)).expect("send");
        state_is(&mut run.link, ConnectionState::is_connected).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_page_does_not_use_a_host_of_another_build() {
        let (fake, peer) = socket();
        let mut run = run_with(
            vec![Step::Socket(fake)],
            Options {
                version: Some("1.0.0"),
                ..Options::default()
            },
        );
        let newer = ServerMessage::Hello {
            protocol: PROTOCOL,
            host_id: "h".to_owned(),
            home_id: "home".to_owned(),
            features: vec![format!("{}2.0.0", ochre_wire::VERSION_FEATURE)],
            about: None,
        };
        let frame = Frame::Text(serde_json::to_string(&newer).expect("hello"));
        peer.host.send(frame).expect("send");
        state_is(&mut run.link, |s| {
            matches!(s, ConnectionState::Incompatible { .. })
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn another_protocol_version_is_not_used() {
        let (fake, peer) = socket();
        let mut run = run(vec![Step::Socket(fake)]);
        peer.host.send(hello(PROTOCOL + 1)).expect("send");
        state_is(
            &mut run.link,
            |s| matches!(s, ConnectionState::Incompatible { host, .. } if *host == PROTOCOL + 1),
        )
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn calls_in_flight_when_the_socket_ends_fail_as_interrupted() {
        let (fake, mut peer) = socket();
        let mut run = run(vec![Step::Socket(fake)]);
        peer.host.send(hello(PROTOCOL)).expect("send");
        let _ = run.link.incoming.recv().await;
        run.link
            .outgoing
            .send(ClientMessage::Request {
                id: 7,
                method: "ping".to_owned(),
                params: serde_json::Value::Null,
                key: None,
            })
            .expect("send");
        assert!(peer.sent.recv().await.is_some());
        peer.host.send(Frame::Closed).expect("close");
        let answer = run.link.incoming.recv().await.expect("failure");
        assert!(matches!(
            answer,
            ServerMessage::Response { id: 7, error: Some(e), .. } if e.code == INTERRUPTED
        ));
    }
}
