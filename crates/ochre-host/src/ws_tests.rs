#![expect(clippy::unwrap_used, reason = "tests")]

//! The two links against one host: the in-process one and the WebSocket one, over real sockets
//! on loopback. A small TCP proxy sits in front of the host so a test can cut or stall the
//! connection the way a network does.

use crate::{Scopes, router};
use ochre_client::ws::{self, Endpoint, Options};
use ochre_client::{Client, ClientError, ClientUpdate, ConnectionState};
use ochre_core::{Command, Event, PermissionMode, ProjectId, ProviderKind, ThreadId};
use ochre_engine::{Config, Ochre};
use ochre_wire::{Empty, method};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};

pub(crate) const TOKEN: &str = "owner-token";
const LIMIT: Duration = Duration::from_secs(20);

pub(crate) async fn engine() -> (ochre_testdir::TempDir, Ochre) {
    engine_with(None).await
}

async fn engine_with(claude: Option<std::path::PathBuf>) -> (ochre_testdir::TempDir, Ochre) {
    let home = ochre_testdir::tempdir().unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(claude.unwrap_or_else(|| home.path().join("no-such-claude"))),
        opencode_binary: Some(home.path().join("no-such-opencode")),
        gh_binary: Some(home.path().join("no-such-gh")),
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    (home, ochre)
}

/// The host's routes on a loopback port.
pub(crate) async fn serve(ochre: &Ochre) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = router(ochre.clone(), TOKEN.into());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });
    port
}

/// Forwards loopback connections to the host, and can cut them, swallow what they carry or turn
/// new ones away.
struct Proxy {
    port: u16,
    target: Arc<AtomicU16>,
    up: Arc<AtomicBool>,
    stalled: Arc<AtomicBool>,
    /// Swallow only what the host says.
    muted: Arc<AtomicBool>,
    swallowed: Arc<Notify>,
    cut: watch::Sender<u64>,
}

impl Proxy {
    async fn start(target: u16) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = Self {
            port: listener.local_addr().unwrap().port(),
            target: Arc::new(AtomicU16::new(target)),
            up: Arc::new(AtomicBool::new(true)),
            stalled: Arc::new(AtomicBool::new(false)),
            muted: Arc::new(AtomicBool::new(false)),
            swallowed: Arc::new(Notify::new()),
            cut: watch::channel(0).0,
        };
        let (target, up, stalled, muted, swallowed, cut) = (
            proxy.target.clone(),
            proxy.up.clone(),
            proxy.stalled.clone(),
            proxy.muted.clone(),
            proxy.swallowed.clone(),
            proxy.cut.clone(),
        );
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                if !up.load(Ordering::SeqCst) {
                    continue;
                }
                let Ok(host) =
                    TcpStream::connect(("127.0.0.1", target.load(Ordering::SeqCst))).await
                else {
                    continue;
                };
                let (client_read, client_write) = client.into_split();
                let (host_read, host_write) = host.into_split();
                let never = Arc::new(AtomicBool::new(false));
                for (read, write, muted) in [
                    (
                        Box::new(client_read) as Half,
                        Box::new(host_write) as Sink,
                        never,
                    ),
                    (Box::new(host_read), Box::new(client_write), muted.clone()),
                ] {
                    tokio::spawn(forward(
                        read,
                        write,
                        [stalled.clone(), muted],
                        swallowed.clone(),
                        cut.subscribe(),
                    ));
                }
            }
        });
        proxy
    }

    fn endpoint(&self) -> Endpoint {
        Endpoint {
            host: "127.0.0.1".into(),
            port: self.port,
            token: TOKEN.into(),
        }
    }

    /// Closes every connection now open.
    fn cut(&self) {
        self.cut.send_modify(|n| *n += 1);
    }
}

type Half = Box<dyn tokio::io::AsyncRead + Unpin + Send>;
type Sink = Box<dyn tokio::io::AsyncWrite + Unpin + Send>;

/// Copies until the connection ends or is cut; while stalled the bytes go nowhere.
async fn forward(
    mut read: Half,
    mut write: Sink,
    stalled: [Arc<AtomicBool>; 2],
    swallowed: Arc<Notify>,
    mut cut: watch::Receiver<u64>,
) {
    let mut buffer = vec![0u8; 16 * 1024];
    loop {
        tokio::select! {
            // A cut connection carries nothing more, even what has arrived already.
            biased;
            _ = cut.changed() => return,
            n = read.read(&mut buffer) => match n {
                Ok(0) | Err(_) => return,
                Ok(n) => {
                    if stalled.iter().any(|s| s.load(Ordering::SeqCst)) {
                        swallowed.notify_one();
                    } else if write.write_all(&buffer[..n]).await.is_err() {
                        return;
                    }
                }
            },
        }
    }
}

pub(crate) fn quick() -> Options {
    Options {
        first_delay: Duration::from_millis(20),
        max_delay: Duration::from_millis(200),
        stable_after: Duration::from_millis(100),
        request_timeout: Duration::from_secs(10),
        open_timeout: Duration::from_secs(5),
        ..Options::default()
    }
}

#[derive(Clone, Copy, Debug)]
enum Link {
    Local,
    Ws,
}

/// A client on the engine over `link`, and the proxy it goes through (the socket link only).
async fn client(link: Link, ochre: &Ochre) -> (Client, Option<Proxy>) {
    let handle = tokio::runtime::Handle::current();
    match link {
        Link::Local => (
            Client::over(
                crate::local::link(ochre.clone(), Scopes::owner(), &handle),
                &handle,
            ),
            None,
        ),
        Link::Ws => {
            let proxy = Proxy::start(serve(ochre).await).await;
            let endpoint = proxy.endpoint();
            (
                ws::connect(move || Some(endpoint.clone()), &handle, quick()),
                Some(proxy),
            )
        }
    }
}

pub(crate) async fn with_limit<T>(what: &str, future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(LIMIT, future)
        .await
        .unwrap_or_else(|_| panic!("timed out: {what}"))
}

/// Waits until `ready` holds, looking again at every update.
async fn until(client: &Client, what: &str, ready: impl Fn(&Client) -> bool) {
    let mut updates = client.listen();
    with_limit(what, async {
        while !ready(client) {
            let _ = updates.recv().await;
        }
    })
    .await;
}

pub(crate) async fn state_is(client: &Client, what: &str, ok: impl Fn(&ConnectionState) -> bool) {
    let mut state = client.watch_connection();
    with_limit(what, state.wait_for(|s| ok(s))).await.unwrap();
}

async fn make_project(ochre: &Ochre, name: &str) -> ProjectId {
    let id = ProjectId::new();
    ochre
        .dispatch(Command::CreateProject {
            project_id: id.clone(),
            name: name.into(),
            root: std::env::temp_dir()
                .join(name)
                .to_string_lossy()
                .into_owned(),
        })
        .await
        .unwrap();
    id
}

async fn make_thread(ochre: &Ochre, project_id: &ProjectId) -> ThreadId {
    make_thread_of(ochre, project_id, ProviderKind::ClaudeCode).await
}

async fn make_thread_of(ochre: &Ochre, project_id: &ProjectId, provider: ProviderKind) -> ThreadId {
    let id = ThreadId::new();
    ochre
        .dispatch(Command::CreateThread {
            thread_id: id.clone(),
            project_id: project_id.clone(),
            title: "first".into(),
            provider,
            provider_instance: None,
            model: None,
            permission_mode: PermissionMode::Supervised,
            worktree: None,
            model_options: Default::default(),
            delegated_from: None,
            group: None,
        })
        .await
        .unwrap();
    id
}

async fn rename(ochre: &Ochre, thread_id: &ThreadId, title: &str) {
    ochre
        .dispatch(Command::RenameThread {
            thread_id: thread_id.clone(),
            title: title.into(),
        })
        .await
        .unwrap();
}

fn title(client: &Client, thread_id: &ThreadId) -> Option<String> {
    client.summary(thread_id).map(|s| s.thread.title)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_file_arrives_over_both_links_and_the_socket_stays() {
    for link in [Link::Local, Link::Ws] {
        let (_home, ochre) = engine().await;
        let (client, _proxy) = client(link, &ochre).await;
        with_limit("first sync", client.synced()).await;
        let drops = Arc::new(AtomicUsize::new(0));
        let (seen, mut state) = (drops.clone(), client.watch_connection());
        tokio::spawn(async move {
            while state.changed().await.is_ok() {
                if !state.borrow_and_update().is_connected() {
                    seen.fetch_add(1, Ordering::SeqCst);
                }
            }
        });
        // Over the 8 MiB a message holds once it is base64, so the socket could not carry it.
        let bytes: Vec<u8> = (0..7 * 1024 * 1024u32)
            .map(|i| i.to_le_bytes()[0])
            .collect();
        let source = ochre_wire::snapshot::Source {
            kind: "snap-shot".into(),
            captured_at: "2026-12-22T00:00:00Z".into(),
            app_name: "Notes & co".into(),
            window_title: "Notes".into(),
            accessible_text: None,
            accessibility: None,
            app_icon_data_url: None,
        };
        let sender = client.clone();
        let sent = bytes.clone();
        let (plain, capture) = with_limit(
            "the upload",
            tokio::task::spawn_blocking(move || {
                (
                    sender.save_attachment("r\u{e9}sum\u{e9} & 1.txt", &sent, None),
                    sender.save_attachment("window.png", &sent, Some(&source)),
                )
            }),
        )
        .await
        .unwrap();
        let dir = ochre.attachments_dir();
        let capture = capture.unwrap();
        for file in [plain.unwrap(), capture.clone()] {
            assert_eq!(std::fs::read(dir.join(file)).unwrap(), bytes, "{link:?}");
        }
        let kept = ochre_engine::snapshot::read_source(&dir, &capture);
        assert_eq!(kept.map(|s| s.app_name).as_deref(), Some("Notes & co"));
        assert_eq!(drops.load(Ordering::SeqCst), 0, "{link:?}");
        // The host's own refusal is what the window hears.
        let refused = tokio::task::spawn_blocking(move || {
            client.save_attachment("big.bin", &vec![1; 51 * 1024 * 1024], None)
        })
        .await
        .unwrap();
        assert!(refused.is_err(), "{link:?}");
    }
}

#[tokio::test]
async fn both_links_sync_answer_and_follow_a_thread() {
    for link in [Link::Local, Link::Ws] {
        let (_home, ochre) = engine().await;
        let project = make_project(&ochre, "one").await;
        let thread = make_thread(&ochre, &project).await;
        let (client, _proxy) = client(link, &ochre).await;
        with_limit("first sync", client.synced()).await;
        assert_eq!(client.list_projects().len(), 1, "{link:?}");
        assert!(matches!(
            client.hello().await.as_deref(),
            Some(ochre_wire::ServerMessage::Hello { protocol, .. }) if *protocol == ochre_wire::PROTOCOL
        ));
        assert_eq!(client.connection(), ConnectionState::Connected, "{link:?}");
        with_limit("ping", client.call::<method::Ping>(Empty {}))
            .await
            .unwrap();
        let watch = client.watch(&thread);
        with_limit("thread", client.thread_ready(&thread)).await;
        rename(&ochre, &thread, "second").await;
        until(&client, "a live rename", |c| {
            title(c, &thread).as_deref() == Some("second")
        })
        .await;
        drop(watch);
    }
}

#[tokio::test]
async fn the_socket_resumes_after_a_drop_without_losing_or_repeating_events() {
    let (_home, ochre) = engine().await;
    let project = make_project(&ochre, "one").await;
    let thread = make_thread(&ochre, &project).await;
    let (client, proxy) = client(Link::Ws, &ochre).await;
    let proxy = proxy.unwrap();
    with_limit("first sync", client.synced()).await;
    let _watch = client.watch(&thread);
    with_limit("thread", client.thread_ready(&thread)).await;

    let mut updates = client.listen();
    rename(&ochre, &thread, "before the drop").await;
    until(&client, "the rename", |c| {
        title(c, &thread).as_deref() == Some("before the drop")
    })
    .await;

    // The socket goes, and the host does not take new ones for a while.
    proxy.up.store(false, Ordering::SeqCst);
    proxy.cut();
    state_is(&client, "reconnecting", |s| {
        matches!(s, ConnectionState::Reconnecting { .. })
    })
    .await;
    // A call made now fails at once instead of waiting for the socket.
    assert_eq!(
        client.call::<method::Ping>(Empty {}).await,
        Err(ClientError::Closed)
    );
    // The replica stays readable offline, and the host moves on meanwhile.
    assert_eq!(title(&client, &thread).as_deref(), Some("before the drop"));
    rename(&ochre, &thread, "during the drop").await;
    let other = make_project(&ochre, "two").await;
    rename(&ochre, &thread, "after the drop").await;

    proxy.up.store(true, Ordering::SeqCst);
    state_is(&client, "connected again", ConnectionState::is_connected).await;
    until(&client, "catching up", |c| {
        title(c, &thread).as_deref() == Some("after the drop")
            && c.list_projects().iter().any(|p| p.id == other)
    })
    .await;
    // One more change shows the live stream is back too.
    rename(&ochre, &thread, "live again").await;
    until(&client, "live again", |c| {
        title(c, &thread).as_deref() == Some("live again")
    })
    .await;

    // Every event arrived once and no snapshot was needed.
    let mut seen = Vec::new();
    while let Ok(update) = updates.try_recv() {
        match update {
            ClientUpdate::Committed(events) => seen.extend(events.iter().cloned()),
            ClientUpdate::Resync => panic!("a resume should not need a snapshot"),
            _ => {}
        }
    }
    let thread_id_of_interest = thread.clone();
    let renames: Vec<String> = seen
        .iter()
        .filter_map(|e| match e {
            Event::ThreadUpserted { thread } if thread.id == thread_id_of_interest => {
                Some(thread.title.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        renames,
        [
            "before the drop",
            "during the drop",
            "after the drop",
            "live again"
        ]
    );
    assert_eq!(
        seen.iter()
            .filter(|e| matches!(e, Event::ProjectCreated { project } if project.id == other))
            .count(),
        1
    );
}

#[tokio::test]
async fn a_call_in_flight_when_the_socket_drops_fails_as_closed() {
    let (_home, ochre) = engine().await;
    let (client, proxy) = client(Link::Ws, &ochre).await;
    let proxy = proxy.unwrap();
    with_limit("first sync", client.synced()).await;
    // The host stops hearing from us, so the call has no answer to wait for.
    proxy.stalled.store(true, Ordering::SeqCst);
    let swallowed = proxy.swallowed.clone();
    let call = tokio::spawn({
        let client = client.clone();
        async move { client.call::<method::Ping>(Empty {}).await }
    });
    with_limit("the call leaves", swallowed.notified()).await;
    proxy.cut();
    assert_eq!(
        with_limit("the call fails", call).await.unwrap(),
        Err(ClientError::Closed)
    );
    proxy.stalled.store(false, Ordering::SeqCst);
    state_is(&client, "connected again", ConnectionState::is_connected).await;
    with_limit("a call after", client.call::<method::Ping>(Empty {}))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_slow_host_times_a_call_out() {
    let (_home, ochre) = engine().await;
    let proxy = Proxy::start(serve(&ochre).await).await;
    let endpoint = proxy.endpoint();
    let options = Options {
        request_timeout: Duration::from_millis(200),
        ..quick()
    };
    let client = ws::connect(
        move || Some(endpoint.clone()),
        &tokio::runtime::Handle::current(),
        options,
    );
    with_limit("first sync", client.synced()).await;
    proxy.stalled.store(true, Ordering::SeqCst);
    assert_eq!(
        client.call::<method::Ping>(Empty {}).await,
        Err(ClientError::Timeout)
    );
}

#[tokio::test]
async fn another_data_folder_replaces_the_replica_with_a_snapshot() {
    let (_home_a, a) = engine().await;
    let (_home_b, b) = engine().await;
    make_project(&a, "from a").await;
    let in_b = make_project(&b, "from b").await;
    let (client, proxy) = client(Link::Ws, &a).await;
    let proxy = proxy.unwrap();
    with_limit("first sync", client.synced()).await;
    assert_eq!(client.list_projects().len(), 1);

    // Seqs of one folder mean nothing in another: the resume must start over.
    let mut updates = client.listen();
    proxy.target.store(serve(&b).await, Ordering::SeqCst);
    proxy.cut();
    until(&client, "b's project", |c| {
        c.list_projects().iter().any(|p| p.id == in_b)
    })
    .await;
    assert_eq!(client.list_projects().len(), 1);
    let mut resynced = false;
    while let Ok(update) = updates.try_recv() {
        resynced |= matches!(update, ClientUpdate::Resync);
    }
    assert!(resynced);
}

#[tokio::test]
async fn a_wrong_token_is_refused_until_told_to_try_again() {
    let (_home, ochre) = engine().await;
    let port = serve(&ochre).await;
    let right = std::sync::Arc::new(std::sync::Mutex::new("wrong".to_owned()));
    let token = right.clone();
    let client = ws::connect(
        move || {
            Some(Endpoint {
                host: "127.0.0.1".into(),
                port,
                token: token.lock().unwrap().clone(),
            })
        },
        &tokio::runtime::Handle::current(),
        quick(),
    );
    state_is(&client, "refused", |s| {
        matches!(s, ConnectionState::Refused(_))
    })
    .await;
    // Calls fail at once, they do not wait for a link that will not come.
    assert_eq!(
        client.call::<method::Ping>(Empty {}).await,
        Err(ClientError::Closed)
    );
    *right.lock().unwrap() = TOKEN.to_owned();
    client.reconnect();
    state_is(&client, "connected", ConnectionState::is_connected).await;
    with_limit("first sync", client.synced()).await;
    with_limit("a call", client.call::<method::Ping>(Empty {}))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_session_without_the_scope_is_refused_the_method_not_the_link() {
    let (_home, ochre) = engine().await;
    let port = serve(&ochre).await;
    let token = tokio::task::spawn_blocking(move || {
        let post = |path: &str, bearer: Option<&str>, body: serde_json::Value| {
            let mut request = ureq::post(format!("http://127.0.0.1:{port}{path}"))
                .content_type("application/json");
            if let Some(bearer) = bearer {
                request = request.header("Authorization", format!("Bearer {bearer}"));
            }
            let text = request
                .send(body.to_string())
                .unwrap()
                .body_mut()
                .read_to_string()
                .unwrap();
            serde_json::from_str::<serde_json::Value>(&text).unwrap()
        };
        let grant = post(
            "/api/auth/grants",
            Some(TOKEN),
            json!({ "label": "reader", "scopes": ["read"] }),
        );
        let paired = post(
            "/api/auth/pair",
            None,
            json!({ "secret": grant["secret"], "scopes": null }),
        );
        paired["token"].as_str().unwrap().to_owned()
    })
    .await
    .unwrap();
    let client = ws::connect(
        move || {
            Some(Endpoint {
                host: "127.0.0.1".into(),
                port,
                token: token.clone(),
            })
        },
        &tokio::runtime::Handle::current(),
        quick(),
    );
    with_limit("first sync", client.synced()).await;
    let refused = client.call_raw("project_new", json!({})).await.unwrap_err();
    assert!(
        matches!(&refused, ClientError::Wire(e) if e.code == "forbidden"),
        "{refused:?}"
    );
    assert!(client.connection().is_connected());
}

/// A host that says hello in another protocol version.
async fn old_host() -> (u16, Arc<AtomicU16>) {
    use futures_util::SinkExt;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let opened = Arc::new(AtomicU16::new(0));
    let count = opened.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut first = [0u8; 4];
            stream.peek(&mut first).await.unwrap();
            if &first == b"POST" {
                let mut head = vec![0u8; 4096];
                let _ = stream.read(&mut head).await.unwrap();
                let body = r#"{"ticket":"t"}"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(reply.as_bytes()).await.unwrap();
                continue;
            }
            count.fetch_add(1, Ordering::SeqCst);
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let hello = ochre_wire::ServerMessage::Hello {
                protocol: ochre_wire::PROTOCOL + 1,
                host_id: "h".into(),
                home_id: "x".into(),
                features: vec![],
                about: None,
            };
            let _ = socket
                .send(tokio_tungstenite::tungstenite::Message::text(
                    serde_json::to_string(&hello).unwrap(),
                ))
                .await;
            // Held open: the client must be the one to leave.
            tokio::spawn(async move {
                let _socket = socket;
                std::future::pending::<()>().await;
            });
        }
    });
    (port, opened)
}

#[tokio::test]
async fn a_host_with_another_protocol_version_is_not_used() {
    let (port, opened) = old_host().await;
    let client = ws::connect(
        move || {
            Some(Endpoint {
                host: "127.0.0.1".into(),
                port,
                token: TOKEN.into(),
            })
        },
        &tokio::runtime::Handle::current(),
        quick(),
    );
    state_is(&client, "incompatible", |s| {
        matches!(s, ConnectionState::Incompatible { .. })
    })
    .await;
    assert_eq!(
        client.connection(),
        ConnectionState::Incompatible {
            host: ochre_wire::PROTOCOL + 1,
            client: ochre_wire::PROTOCOL
        }
    );
    assert_eq!(opened.load(Ordering::SeqCst), 1);
    assert_eq!(
        client.call::<method::Ping>(Empty {}).await,
        Err(ClientError::Closed)
    );
    // It is not retried by itself; only a person's retry tries again.
    client.reconnect();
    let mut state = client.watch_connection();
    with_limit(
        "a second try",
        state.wait_for(|s| matches!(s, ConnectionState::Connecting)),
    )
    .await
    .unwrap();
    state_is(&client, "incompatible again", |s| {
        matches!(s, ConnectionState::Incompatible { .. })
    })
    .await;
    assert_eq!(opened.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn an_owner_that_starts_late_is_found_by_the_backoff() {
    let (_home, ochre) = engine().await;
    let proxy = Proxy::start(serve(&ochre).await).await;
    proxy.up.store(false, Ordering::SeqCst);
    let endpoint = proxy.endpoint();
    let client = ws::connect(
        move || Some(endpoint.clone()),
        &tokio::runtime::Handle::current(),
        quick(),
    );
    state_is(
        &client,
        "failing",
        |s| matches!(s, ConnectionState::Reconnecting { attempt, .. } if *attempt >= 2),
    )
    .await;
    proxy.up.store(true, Ordering::SeqCst);
    with_limit("first sync", client.synced()).await;
    assert!(client.connection().is_connected());
}

#[tokio::test]
async fn a_window_whose_owner_is_gone_takes_the_home_over_and_carries_on() {
    let (_home, ochre) = engine().await;
    let project = make_project(&ochre, "one").await;
    let thread = make_thread(&ochre, &project).await;
    let proxy = Proxy::start(serve(&ochre).await).await;
    let endpoint = proxy.endpoint();
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // The owner this process becomes is the same engine here: a home keeps its state across owners.
    let takeover: ws::Takeover = {
        let (asked, ochre) = (asked.clone(), ochre.clone());
        Arc::new(move || {
            let (asked, ochre) = (asked.clone(), ochre.clone());
            Box::pin(async move {
                // The first two asks find the lock held.
                if asked.fetch_add(1, Ordering::SeqCst) < 2 {
                    return None;
                }
                let handle = tokio::runtime::Handle::current();
                let serve: ws::Serve = Box::new(move |end| {
                    crate::local::serve_end(ochre, Scopes::owner(), end, &handle);
                });
                Some(serve)
            })
        })
    };
    let client = ws::connect_or_own(
        move || Some(endpoint.clone()),
        &tokio::runtime::Handle::current(),
        Options {
            takeover_after: Duration::ZERO,
            ..quick()
        },
        Some(takeover),
    );
    with_limit("first sync", client.synced()).await;
    assert_eq!(
        asked.load(Ordering::SeqCst),
        0,
        "nothing to take over while the owner is up"
    );
    proxy.up.store(false, Ordering::SeqCst);
    proxy.cut();
    state_is(&client, "offline", |s| {
        matches!(s, ConnectionState::Reconnecting { .. })
    })
    .await;
    state_is(&client, "back", ConnectionState::is_connected).await;
    assert!(
        asked.load(Ordering::SeqCst) >= 3,
        "it kept asking while the lock was held"
    );
    // The replica is the one it had, and the new session keeps it current.
    assert_eq!(title(&client, &thread).as_deref(), Some("first"));
    rename(&ochre, &thread, "after").await;
    until(&client, "a rename on the new owner", |c| {
        title(c, &thread).as_deref() == Some("after")
    })
    .await;
    with_limit("ping", client.call::<method::Ping>(Empty {}))
        .await
        .unwrap();
}

/// A project whose folder holds `a.txt`, and a thread in it.
async fn project_with_file(ochre: &Ochre, folder: &std::path::Path) -> (ProjectId, ThreadId) {
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(folder.join("a.txt"), "hello").unwrap();
    let project = ProjectId::new();
    ochre
        .dispatch(Command::CreateProject {
            project_id: project.clone(),
            name: "files".into(),
            root: folder.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    let thread = make_thread(ochre, &project).await;
    (project, thread)
}

#[tokio::test]
async fn both_links_show_a_threads_messages_in_the_same_order() {
    let mut seen = Vec::new();
    for link in [Link::Local, Link::Ws] {
        let (_home, ochre) = engine().await;
        let project = make_project(&ochre, "order").await;
        let thread = make_thread(&ochre, &project).await;
        let (client, _proxy) = client(link, &ochre).await;
        with_limit("first sync", client.synced()).await;
        let _watch = client.watch(&thread);
        with_limit("thread", client.thread_ready(&thread)).await;
        for text in ["one", "two", "three"] {
            with_limit("send", client.send_message(&thread, text))
                .await
                .unwrap();
        }
        until(&client, "the three messages", |c| {
            c.thread(&thread).is_some_and(|t| {
                t.items
                    .iter()
                    .filter(|i| matches!(i.kind, ochre_core::ItemKind::UserMessage { .. }))
                    .count()
                    == 3
            })
        })
        .await;
        let texts: Vec<String> = client
            .thread(&thread)
            .unwrap()
            .items
            .iter()
            .filter_map(|i| match &i.kind {
                ochre_core::ItemKind::UserMessage { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        seen.push((link, texts));
    }
    assert_eq!(seen[0].1, ["one", "two", "three"], "{:?}", seen[0].0);
    assert_eq!(
        seen[0].1, seen[1].1,
        "{:?} against {:?}",
        seen[0].0, seen[1].0
    );
}

#[tokio::test]
async fn both_links_read_files_inside_a_workspace_and_refuse_outside_it() {
    for link in [Link::Local, Link::Ws] {
        let (home, ochre) = engine().await;
        let (_project, thread) = project_with_file(&ochre, &home.path().join("work")).await;
        let (client, _proxy) = client(link, &ochre).await;
        with_limit("first sync", client.synced()).await;
        let read = with_limit(
            "read",
            client.call_raw("file_read", json!({ "thread_id": thread, "path": "a.txt" })),
        )
        .await
        .unwrap();
        assert_eq!(read["contents"], "hello", "{link:?}");
        let list = with_limit(
            "list",
            client.call_raw("file_list", json!({ "thread_id": thread })),
        )
        .await
        .unwrap();
        assert_eq!(list[0]["path"], "a.txt", "{link:?}");
        let tree = with_limit(
            "tree",
            client.call_raw("workspace_tree", json!({ "thread": thread })),
        )
        .await
        .unwrap();
        assert!(tree.to_string().contains("a.txt"), "{link:?} {tree}");
        let outside = with_limit(
            "outside",
            client.call_raw(
                "file_read",
                json!({ "thread_id": thread, "path": "../secret" }),
            ),
        )
        .await;
        assert!(outside.is_err(), "{link:?} {outside:?}");
    }
}

#[tokio::test]
async fn both_links_open_resize_and_close_a_terminal() {
    for link in [Link::Local, Link::Ws] {
        let (home, ochre) = engine().await;
        let (_project, thread) = project_with_file(&ochre, &home.path().join("term")).await;
        let (client, _proxy) = client(link, &ochre).await;
        with_limit("first sync", client.synced()).await;
        with_limit("open", client.terminal_open(&thread, "term-1", 60, 12))
            .await
            .unwrap();
        let mut updates = client.listen();
        with_limit("the first screen", async {
            while client.terminal(&thread, "term-1").is_none() {
                let _ = updates.recv().await;
            }
        })
        .await;
        let screen = client.terminal(&thread, "term-1").unwrap().screen;
        assert_eq!((screen.cols, screen.rows), (60, 12), "{link:?}");
        client.terminal_input(
            &thread,
            "term-1",
            ochre_client::TerminalInput::Resize { cols: 90, rows: 20 },
        );
        with_limit("the resized screen", async {
            while client
                .terminal(&thread, "term-1")
                .is_none_or(|t| t.screen.cols != 90)
            {
                let _ = updates.recv().await;
            }
        })
        .await;
        let ids = with_limit("ids", client.terminal_ids(&thread))
            .await
            .unwrap();
        assert_eq!(ids, ["term-1"], "{link:?}");
        with_limit("close", client.terminal_close(&thread, "term-1"))
            .await
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn both_links_keep_the_same_preview_tabs() {
    for link in [Link::Local, Link::Ws] {
        let (_home, ochre) = engine().await;
        let (client, _proxy) = client(link, &ochre).await;
        with_limit("first sync", client.synced()).await;
        let thread = ThreadId::new();
        let opened = {
            let (client, thread) = (client.clone(), thread.clone());
            tokio::task::spawn_blocking(move || {
                client.preview_open(&thread, Some("localhost:3000/app"), None)
            })
            .await
            .unwrap()
            .unwrap()
        };
        assert_eq!(
            opened.nav.url(),
            Some("http://localhost:3000/app"),
            "{link:?}"
        );
        assert_eq!(client.preview_tabs(&thread).len(), 1, "{link:?}");
        let bad = {
            let (client, thread) = (client.clone(), thread.clone());
            tokio::task::spawn_blocking(move || {
                client.preview_open(&thread, Some("ftp://no"), None)
            })
            .await
            .unwrap()
        };
        assert!(bad.is_err(), "{link:?}");
        // Another view of the host's tabs sees the one this client opened.
        let view = with_limit("tabs", client.call::<method::PreviewTabsRead>(Empty {}))
            .await
            .unwrap();
        assert_eq!(view.tabs.len(), 1, "{link:?}");
        assert_eq!(view.revision, ochre.preview_revision(), "{link:?}");
        client.preview_close(&thread, Some(&opened.tab_id));
        until(&client, "the tab to close", |c| {
            c.preview_tabs(&thread).is_empty()
        })
        .await;
    }
}

/// What the person sent to the thread, as the host recorded it.
fn sent(ochre: &Ochre, thread: &ThreadId) -> Vec<String> {
    let view = ochre.read_thread(thread).unwrap();
    let messages = view.items.iter().filter_map(|i| match &i.kind {
        ochre_core::ItemKind::UserMessage { text, .. } => Some(text.clone()),
        _ => None,
    });
    messages.collect()
}

async fn until_sent(ochre: &Ochre, thread: &ThreadId, count: usize) {
    let mut updates = ochre.subscribe();
    with_limit("the host records the message", async {
        while sent(ochre, thread).len() < count {
            let _ = updates.recv().await;
        }
    })
    .await;
}

fn send(
    client: &Client,
    thread: &ThreadId,
    text: &'static str,
) -> tokio::task::JoinHandle<Result<ochre_core::TurnId, ClientError>> {
    let (client, thread) = (client.clone(), thread.clone());
    tokio::spawn(async move { client.send_message(&thread, text).await })
}

#[tokio::test]
async fn a_message_whose_answer_was_lost_is_sent_once_and_the_call_gets_its_result() {
    let (_home, ochre) = engine().await;
    let project = make_project(&ochre, "one").await;
    let thread = make_thread(&ochre, &project).await;
    let (client, proxy) = client(Link::Ws, &ochre).await;
    let proxy = proxy.unwrap();
    with_limit("first sync", client.synced()).await;
    // The host hears the message and acts, but its answer never arrives.
    proxy.muted.store(true, Ordering::SeqCst);
    let call = send(&client, &thread, "once");
    until_sent(&ochre, &thread, 1).await;
    proxy.cut();
    proxy.muted.store(false, Ordering::SeqCst);
    let turn = with_limit("the answer", call).await.unwrap().unwrap();
    let view = ochre.read_thread(&thread).unwrap();
    assert_eq!(view.turns.len(), 1);
    assert_eq!(view.turns[0].id, turn);
    assert_eq!(sent(&ochre, &thread), ["once"]);
    // The same text sent on purpose is another message.
    with_limit("a second message", client.send_message(&thread, "once"))
        .await
        .unwrap();
    assert_eq!(sent(&ochre, &thread), ["once", "once"]);
    // The replica took everything the drop hid.
    let _watch = client.watch(&thread);
    until(&client, "both messages", |c| {
        c.thread(&thread).is_some_and(|t| t.turns.len() == 2)
    })
    .await;
}

/// Runs a call whose answer is lost: the host has acted (`acted`) when the connection drops.
async fn with_lost_answer<T: Send + 'static>(
    proxy: &Proxy,
    call: impl Future<Output = Result<T, ClientError>> + Send + 'static,
    acted: impl Fn() -> bool,
) -> T {
    proxy.muted.store(true, Ordering::SeqCst);
    let call = tokio::spawn(call);
    until_true("the host acts", acted).await;
    proxy.cut();
    proxy.muted.store(false, Ordering::SeqCst);
    with_limit("the answer", call).await.unwrap().unwrap()
}

/// Where the re-send paths meet: the client asks again after each lost answer, and the engine
/// sends a message again that found its folder gone. The agent still gets it once.
#[tokio::test]
async fn a_message_that_found_its_folder_gone_reaches_the_agent_once_though_answers_are_lost() {
    use ochre_core::{ItemKind, TurnStatus};
    use ochre_wire::threads::WorkspaceTarget;
    let claude = crate::tests::fake_binary("ochre-fake-claude");
    let (home, ochre) = engine_with(Some(claude)).await;
    let (old, new) = (home.path().join("old"), home.path().join("new"));
    std::fs::create_dir(&old).unwrap();
    std::fs::create_dir(&new).unwrap();
    let project = ochre
        .create_project("", old.to_str().unwrap())
        .await
        .unwrap();
    let thread = make_thread(&ochre, &project).await;
    std::fs::remove_dir(&old).unwrap();
    let (client, proxy) = client(Link::Ws, &ochre).await;
    let proxy = proxy.unwrap();
    with_limit("first sync", client.synced()).await;

    let paused = || {
        let view = ochre.read_thread(&thread).unwrap();
        view.summary.workspace_missing.is_some()
    };
    let (c, t) = (client.clone(), thread.clone());
    let send = async move { c.send_message(&t, "hello").await };
    let turn = with_lost_answer(&proxy, send, paused).await;
    assert_eq!(sent(&ochre, &thread), ["hello"]);

    // A move run twice would be refused: the project's folder is there by then.
    let (c, t) = (client.clone(), thread.clone());
    let path = new.to_string_lossy().into_owned();
    let repair = async move {
        let target = WorkspaceTarget::ProjectDirectory { path };
        c.move_thread_workspace(&t, target).await
    };
    let moved = with_lost_answer(&proxy, repair, || !paused()).await;
    assert!(ochre_core::same_path(&moved.cwd, new.to_str().unwrap()));

    let status = || ochre.read(|s| s.turns[&turn].status.clone());
    let (c, t) = (client.clone(), thread.clone());
    let resume = async move { c.resume_queue(&t).await };
    with_lost_answer(&proxy, resume, || status() == TurnStatus::Completed).await;

    let view = ochre.read_thread(&thread).unwrap();
    assert_eq!(view.turns.len(), 1);
    assert_eq!(view.turns[0].id, turn);
    assert_eq!(sent(&ochre, &thread), ["hello"]);
    let replies = view.items.iter().filter_map(|i| match &i.kind {
        ItemKind::AssistantText { text } => Some(text.as_str()),
        _ => None,
    });
    assert_eq!(
        replies.collect::<Vec<_>>(),
        ["echo: hello [resume-at=none]"]
    );
}

/// The agent drops a steer whose answer the client never got: the engine moves it to a turn of its
/// own, the client asks again under its key, and it is still one message, answered once.
#[tokio::test]
async fn a_steer_that_is_moved_and_asked_again_is_one_message() {
    use ochre_core::TurnStatus;
    let (home, ochre) = engine().await;
    let mut settings = ochre.settings();
    let mut codex = settings.provider(ProviderKind::Codex);
    codex.enabled = true;
    codex.binary = Some(crate::tests::fake_binary("ochre-fake-codex"));
    let in_home = |name: &str| home.path().join(name).display().to_string();
    for (name, value) in [
        ("OCHRE_FAKE_CODEX_VERSION", "0.170.0".to_owned()),
        ("OCHRE_FAKE_CODEX_LOG", in_home("log.jsonl")),
        ("OCHRE_FAKE_CODEX_STATE", in_home("state.json")),
    ] {
        codex.env.insert(name.into(), value);
    }
    settings.providers.insert(ProviderKind::Codex, codex);
    ochre.update_settings(settings).unwrap();
    let folder = home.path().join("one");
    std::fs::create_dir(&folder).unwrap();
    let project = ochre
        .create_project("", folder.to_str().unwrap())
        .await
        .unwrap();
    let thread = make_thread_of(&ochre, &project, ProviderKind::Codex).await;
    let (client, proxy) = client(Link::Ws, &ochre).await;
    let proxy = proxy.unwrap();
    with_limit("first sync", client.synced()).await;
    client.send_message(&thread, "deaf").await.unwrap();
    let turns = || ochre.read_thread(&thread).unwrap().turns;
    until_true("the turn runs", || turns()[0].status == TurnStatus::Running).await;

    let (c, t) = (client.clone(), thread.clone());
    let steer = async move { c.steer(&t, "and the tests").await };
    with_lost_answer(&proxy, steer, || {
        let turns = turns();
        turns.len() == 2 && turns[1].status == TurnStatus::Completed
    })
    .await;
    assert_eq!(turns().len(), 2);
    assert_eq!(sent(&ochre, &thread), ["deaf", "and the tests"]);
}

#[tokio::test]
async fn a_message_the_host_never_heard_is_sent_on_the_next_connection() {
    let (_home, ochre) = engine().await;
    let project = make_project(&ochre, "one").await;
    let thread = make_thread(&ochre, &project).await;
    let (client, proxy) = client(Link::Ws, &ochre).await;
    let proxy = proxy.unwrap();
    with_limit("first sync", client.synced()).await;
    proxy.stalled.store(true, Ordering::SeqCst);
    let swallowed = proxy.swallowed.clone();
    let call = send(&client, &thread, "late");
    with_limit("the call leaves", swallowed.notified()).await;
    proxy.cut();
    proxy.stalled.store(false, Ordering::SeqCst);
    with_limit("the answer", call).await.unwrap().unwrap();
    assert_eq!(sent(&ochre, &thread), ["late"]);
}

#[tokio::test]
async fn a_message_is_not_repeated_to_a_host_that_would_not_know_its_key() {
    let (_home, ochre) = engine().await;
    let project = make_project(&ochre, "one").await;
    let thread = make_thread(&ochre, &project).await;
    let (client, proxy) = client(Link::Ws, &ochre).await;
    let proxy = proxy.unwrap();
    with_limit("first sync", client.synced()).await;
    proxy.muted.store(true, Ordering::SeqCst);
    let call = send(&client, &thread, "once");
    until_sent(&ochre, &thread, 1).await;
    // The owner restarts: the same data, another process.
    proxy.target.store(serve(&ochre).await, Ordering::SeqCst);
    proxy.cut();
    proxy.muted.store(false, Ordering::SeqCst);
    let answer = with_limit("the answer", call).await.unwrap();
    assert_eq!(answer, Err(ClientError::Closed));
    assert_eq!(sent(&ochre, &thread), ["once"]);
}

/// Answers the host's jobs as a window with one page would, and keeps what was asked.
fn run_jobs(client: &Client) -> Arc<std::sync::Mutex<Vec<ochre_wire::host_jobs::Call>>> {
    use ochre_wire::host_jobs::Call;
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (client, kept, mut updates) = (client.clone(), seen.clone(), client.listen());
    tokio::spawn(async move {
        while let Ok(update) = updates.recv().await {
            let ClientUpdate::HostJob { id, call } = update else {
                continue;
            };
            let answer = match &*call {
                Call::Cdp { method, .. } => Err(format!("{method}: no page")),
                _ => Ok(serde_json::Value::Null),
            };
            kept.lock().unwrap().push(*call);
            client.host_answer(id, answer);
        }
    });
    seen
}

/// Waits for the host's side of a claim, which nothing announces.
async fn until_true(what: &str, ready: impl Fn() -> bool) {
    with_limit(what, async {
        while !ready() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_window_has_its_roles_back_after_a_reconnect() {
    use ochre_wire::host_jobs::{Call, Role};
    let (_home, ochre) = engine().await;
    let (window, proxy) = client(Link::Ws, &ochre).await;
    let proxy = proxy.unwrap();
    with_limit("first sync", window.synced()).await;
    let seen = run_jobs(&window);
    for role in [Role::Preview, Role::Html] {
        with_limit("claim", window.host_claim(role)).await.unwrap();
    }
    let thread = ThreadId::new();
    let tab = {
        let (window, thread) = (window.clone(), thread.clone());
        tokio::task::spawn_blocking(move || window.preview_open(&thread, Some("localhost:1"), None))
            .await
            .unwrap()
            .unwrap()
            .tab_id
    };
    window.host_shown(vec![tab.clone()]);
    until_true("the shown tab", || {
        ochre.preview_host().is_some_and(|h| h.is_shown(&tab))
    })
    .await;
    let attached = || {
        let seen = seen.lock().unwrap();
        seen.iter()
            .filter(|c| matches!(c, Call::Attach { .. }))
            .count()
    };
    let look = || {
        let mut request = ochre_engine::automation::Request::new(
            thread.clone(),
            ochre_engine::automation::Op::Snapshot,
            json!({}),
        );
        request.tab_id = Some(tab.clone());
        ochre.preview_automation(request)
    };
    let _ = with_limit("a look at the page", look()).await;
    assert_eq!(attached(), 1);

    let (preview, html) = (ochre.preview_host().unwrap(), ochre.html_host().unwrap());
    proxy.cut();
    until_true("both roles again", || {
        ochre
            .preview_host()
            .is_some_and(|h| !Arc::ptr_eq(&h, &preview) && h.is_shown(&tab))
            && ochre.html_host().is_some_and(|h| !Arc::ptr_eq(&h, &html))
    })
    .await;
    // The page is reached through the new connection, not through the dead one.
    let _ = with_limit("another look", look()).await;
    assert_eq!(attached(), 2);

    // A released role is not claimed again.
    window.host_release(Role::Preview);
    until_true("the release", || ochre.preview_host().is_none()).await;
    let html = ochre.html_host().unwrap();
    proxy.cut();
    until_true("the html role again", || {
        ochre.html_host().is_some_and(|h| !Arc::ptr_eq(&h, &html))
    })
    .await;
    assert!(ochre.preview_host().is_none());
}

#[tokio::test]
async fn a_reconnect_does_not_take_a_role_from_another_window_or_claim_one_for_a_page() {
    use ochre_wire::host_jobs::Role;
    let (_home, ochre) = engine().await;
    let (older, older_proxy) = client(Link::Ws, &ochre).await;
    let older_proxy = older_proxy.unwrap();
    let (newer, _newer_proxy) = client(Link::Ws, &ochre).await;
    // A browser page holds no web views, so it never asked for a role.
    let (page, page_proxy) = client(Link::Ws, &ochre).await;
    let page_proxy = page_proxy.unwrap();
    for client in [&older, &newer, &page] {
        with_limit("first sync", client.synced()).await;
    }
    with_limit("claim", older.host_claim(Role::Html))
        .await
        .unwrap();
    with_limit("claim", older.host_claim(Role::Preview))
        .await
        .unwrap();
    with_limit("claim", newer.host_claim(Role::Preview))
        .await
        .unwrap();
    let (preview, html) = (ochre.preview_host().unwrap(), ochre.html_host().unwrap());
    page_proxy.cut();
    older_proxy.cut();
    until_true("the older window's own role", || {
        ochre.html_host().is_some_and(|h| !Arc::ptr_eq(&h, &html))
    })
    .await;
    for (client, name) in [(&older, "older"), (&page, "page")] {
        state_is(client, name, ConnectionState::is_connected).await;
        with_limit(name, client.call::<method::Ping>(Empty {}))
            .await
            .unwrap();
    }
    assert!(ochre.preview_host_is(&preview));
    drop((older, older_proxy));
    until_true("nobody renders pages", || ochre.html_host().is_none()).await;
}

/// `threads` finished one-turn threads of `items` rows each, as an import writes them.
async fn import_threads(
    ochre: &Ochre,
    project: &ProjectId,
    threads: usize,
    items: usize,
) -> Vec<ThreadId> {
    let mut history = (Vec::new(), Vec::new(), Vec::new());
    for n in 0..threads {
        let (thread, turn) = (ThreadId::new(), ochre_core::TurnId::new());
        history.0.push(
            serde_json::from_value(json!({
                "id": thread, "project_id": project, "title": format!("imported {n}"),
                "provider": "claude-code", "model": null, "permission_mode": "supervised",
                "provider_session_id": null, "archived": false, "created_at": n, "updated_at": n,
            }))
            .unwrap(),
        );
        history.1.push(
            serde_json::from_value(json!({
                "id": turn, "thread_id": thread, "status": { "state": "completed" },
                "created_at": 1, "started_at": 1, "ended_at": 2,
            }))
            .unwrap(),
        );
        for i in 0..items {
            history.2.push(
                serde_json::from_value(json!({
                    "id": ochre_core::ItemId::new(), "thread_id": thread, "turn_id": turn,
                    "kind": { "type": "assistant-text", "text": format!("row {i}") },
                    "created_at": i,
                }))
                .unwrap(),
            );
        }
    }
    let ids = history.0.iter().map(|t: &ochre_core::Thread| t.id.clone());
    let ids = ids.collect();
    ochre
        .dispatch(Command::ImportHistory {
            projects: ochre.list_projects(),
            threads: history.0,
            turns: history.1,
            items: history.2,
        })
        .await
        .unwrap();
    ids
}

async fn say(ochre: &Ochre, thread: &ThreadId) {
    ochre
        .dispatch(Command::SendMessage {
            thread_id: thread.clone(),
            turn_id: ochre_core::TurnId::new(),
            item_id: ochre_core::ItemId::new(),
            text: "hello".into(),
            scheduled_task_id: None,
            notification: None,
            selection: None,
            output_schema: None,
        })
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn threads_imported_under_an_attached_window_open_with_their_history() {
    for link in [Link::Local, Link::Ws] {
        let (_home, ochre) = engine().await;
        let project = make_project(&ochre, "one").await;
        let busy = make_thread(&ochre, &project).await;
        let (client, _proxy) = client(link, &ochre).await;
        with_limit("first sync", client.synced()).await;
        // The window is on a thread that streams its first turn while the import lands.
        let watch = client.watch(&busy);
        with_limit("the busy thread", client.thread_ready(&busy)).await;
        say(&ochre, &busy).await;
        until(&client, "the live turn", |c| {
            c.thread(&busy).is_some_and(|t| t.turns.len() == 1)
        })
        .await;
        let imported = import_threads(&ochre, &project, 45, 100).await;
        until(&client, "the imported threads", |c| {
            c.list_threads(true).len() == imported.len() + 1
        })
        .await;
        drop(watch);
        let streaming = tokio::spawn({
            let (ochre, busy) = (ochre.clone(), busy.clone());
            async move {
                loop {
                    say(&ochre, &busy).await;
                    tokio::task::yield_now().await;
                }
            }
        });
        let mut opened = None;
        for (n, id) in imported.iter().enumerate() {
            let next = client.watch(id);
            // The previous watch goes once the next is held, as the window does it.
            opened = Some(next);
            // Some are left before their history is here.
            if n % 3 == 1 {
                continue;
            }
            with_limit("a history", client.thread_ready(id)).await;
            let view = client.thread(id).unwrap();
            assert_eq!(
                (view.turns.len(), view.items.len()),
                (1, 100),
                "{link:?}, thread {n}"
            );
            // Back to the streaming thread and to this one again.
            if n % 5 == 0 {
                let back = client.watch(&busy);
                drop(opened.take());
                with_limit("the busy thread", client.thread_ready(&busy)).await;
                assert!(!client.thread(&busy).unwrap().turns.is_empty(), "{link:?}");
                opened = Some(client.watch(id));
                drop(back);
                with_limit("the history again", client.thread_ready(id)).await;
                assert_eq!(client.thread(id).unwrap().items.len(), 100, "{link:?}");
            }
        }
        streaming.abort();
        drop(opened);
    }
}

/// Messages queue up and are withdrawn while the window goes back and forth between threads:
/// whenever it looks, it holds what the host holds.
#[tokio::test(flavor = "multi_thread")]
async fn a_window_that_switches_threads_never_keeps_a_withdrawn_message() {
    for link in [Link::Local, Link::Ws] {
        let (_home, ochre) = engine().await;
        let project = make_project(&ochre, "one").await;
        let busy = make_thread(&ochre, &project).await;
        let other = make_thread(&ochre, &project).await;
        let (client, _proxy) = client(link, &ochre).await;
        with_limit("first sync", client.synced()).await;
        let mut withdrawn = 0;
        let mut watch = client.watch(&busy);
        for round in 0..60 {
            let work = tokio::spawn({
                let (ochre, busy, client) = (ochre.clone(), busy.clone(), client.clone());
                async move {
                    let mut withdrawn = 0;
                    for n in 0..4 {
                        say(&ochre, &busy).await;
                        let waits = ochre.read(|s| {
                            let mut turns = s.turns_of(&busy);
                            turns.find(|t| t.waiting).map(|t| t.id.clone())
                        });
                        if let Some(turn) = waits {
                            // From the window, or by somebody else.
                            let done = match (round + n) % 2 {
                                0 => client.cancel_queued(&turn).await.is_ok(),
                                _ => ochre.cancel_queued(&turn).await.is_ok(),
                            };
                            withdrawn += usize::from(done);
                        }
                    }
                    withdrawn
                }
            });
            if round % 3 != 0 {
                let away = client.watch(&other);
                drop(watch);
                if round % 3 == 1 {
                    tokio::task::yield_now().await;
                } else {
                    with_limit("the other thread", client.thread_ready(&other)).await;
                }
                watch = client.watch(&busy);
                drop(away);
            }
            withdrawn += work.await.unwrap();
            until(&client, "the host's turns", |c| {
                let held: Option<Vec<_>> = c.thread(&busy).map(|t| {
                    let items = t.items.into_iter().map(|i| i.id.to_string());
                    t.turns
                        .into_iter()
                        .map(|t| t.id.to_string())
                        .chain(items)
                        .collect()
                });
                let theirs: Vec<_> = ochre.read(|s| {
                    let items = s.items_of(&busy).map(|i| i.id.to_string());
                    s.turns_of(&busy)
                        .map(|t| t.id.to_string())
                        .chain(items)
                        .collect()
                });
                held == Some(theirs)
            })
            .await;
        }
        assert!(withdrawn > 20, "{link:?}: only {withdrawn} were withdrawn");
    }
}
