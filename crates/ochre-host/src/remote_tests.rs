//! The link to a paired machine, against this host behind TLS: who gets the token, and who not.

#![expect(clippy::unwrap_used, reason = "tests")]

use crate::ws_tests::{TOKEN, engine, quick, serve, state_is, with_limit};
use ochre_client::remote::{Address, Remote};
use ochre_client::{Client, ConnectionState, ws};
use ochre_wire::method;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// What a server was sent, all connections together.
#[derive(Clone, Default)]
pub(crate) struct Heard(Arc<Mutex<Vec<u8>>>);

impl Heard {
    fn add(&self, bytes: &[u8]) {
        self.0.lock().unwrap().extend_from_slice(bytes);
    }

    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// TLS in front of the host on `target`, with a certificate for 127.0.0.1 that only its own
/// authority vouches for.
pub(crate) async fn tls_front(target: u16) -> (u16, Arc<[u8]>, Heard) {
    let made = rcgen::generate_simple_self_signed(["127.0.0.1".to_owned()]).unwrap();
    let der = made.cert.der().clone();
    let key =
        tokio_rustls::rustls::pki_types::PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
    let config = tokio_rustls::rustls::ServerConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![der.clone()], key.into())
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let heard = Heard::default();
    let log = heard.clone();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let (acceptor, log) = (acceptor.clone(), log.clone());
            tokio::spawn(async move {
                if let Ok(client) = acceptor.accept(client).await {
                    let host = TcpStream::connect(("127.0.0.1", target)).await.unwrap();
                    pass(client, host, log).await;
                }
            });
        }
    });
    (port, der.as_ref().into(), heard)
}

async fn pass(client: impl AsyncRead + AsyncWrite, host: TcpStream, log: Heard) {
    let (mut from_client, mut to_client) = tokio::io::split(client);
    let (mut from_host, mut to_host) = host.into_split();
    let up = async {
        let mut buffer = vec![0u8; 16 * 1024];
        while let Ok(n @ 1..) = from_client.read(&mut buffer).await {
            log.add(&buffer[..n]);
            if to_host.write_all(&buffer[..n]).await.is_err() {
                break;
            }
        }
    };
    tokio::select! {
        () = up => {}
        _ = tokio::io::copy(&mut from_host, &mut to_client) => {}
    }
}

/// Whether an HTTP request is there with all of its body; what is no request counts as whole.
fn is_whole(request: &str) -> bool {
    if !request.is_empty() && !request.starts_with(|c: char| c.is_ascii_uppercase()) {
        return true;
    }
    let Some((head, body)) = request.split_once("\r\n\r\n") else {
        return false;
    };
    let head = head.to_ascii_lowercase();
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .map_or(0, |n| n.trim().parse().unwrap());
    body.len() >= length
}

/// A plain server that answers each request with what `answer` says for its first line.
pub(crate) async fn plain(answer: impl Fn(&str) -> String + Send + Sync + 'static) -> (u16, Heard) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let heard = Heard::default();
    let log = heard.clone();
    let answer = Arc::new(answer);
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let (answer, log) = (answer.clone(), log.clone());
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 16 * 1024];
                let mut text = String::new();
                // Closing on a request that was not read to its end resets the connection.
                while !is_whole(&text) {
                    let n = client.read(&mut buffer).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    log.add(&buffer[..n]);
                    text.push_str(&String::from_utf8_lossy(&buffer[..n]));
                }
                let said = answer(text.lines().next().unwrap_or_default());
                let _ = client.write_all(said.as_bytes()).await;
            });
        }
    });
    (port, heard)
}

fn remote(secure: bool, port: u16, home_id: &str, authority: Option<Arc<[u8]>>) -> Remote {
    let scheme = if secure { "https" } else { "http" };
    Remote {
        address: Address::parse(&format!("{scheme}://127.0.0.1:{port}")).unwrap(),
        token: TOKEN.into(),
        home_id: home_id.into(),
        accept_http: false,
        authority,
    }
}

fn connect(remote: Remote) -> Client {
    let handle = tokio::runtime::Handle::current();
    ws::connect_remote(move || Some(remote.clone()), &handle, quick())
}

async fn fails_with(client: &Client, why: &str) {
    state_is(
        client,
        why,
        |s| matches!(s, ConnectionState::Reconnecting { error, attempt } if *attempt > 1 && error.contains(why)),
    )
    .await;
}

#[tokio::test]
async fn a_paired_machine_is_used_over_tls() {
    let (_home, ochre) = engine().await;
    let (port, authority, heard) = tls_front(serve(&ochre).await).await;
    let home_id = ochre.reach().home_id().to_string();
    let client = connect(remote(true, port, &home_id, Some(authority)));
    with_limit("first sync", client.synced()).await;
    with_limit("a call", client.call::<method::Ping>(Default::default()))
        .await
        .unwrap();
    let uploading = client.clone();
    let saved =
        tokio::task::spawn_blocking(move || uploading.save_attachment("note.txt", b"hello", None));
    assert!(with_limit("an upload", saved).await.unwrap().is_ok());
    let asked = heard.text();
    let (who, token) = (
        asked.find("/.well-known/ochre/environment").unwrap(),
        asked.find(TOKEN).unwrap(),
    );
    assert!(who < token);
}

#[tokio::test]
async fn a_large_file_of_a_paired_machine_arrives() {
    let (_home, ochre) = engine().await;
    let (port, authority, _) = tls_front(serve(&ochre).await).await;
    let client = connect(remote(true, port, ochre.reach().home_id(), Some(authority)));
    with_limit("first sync", client.synced()).await;
    let bytes = vec![7u8; 20 * 1024 * 1024];
    let (uploading, sent) = (client.clone(), bytes.clone());
    let file =
        tokio::task::spawn_blocking(move || uploading.save_attachment("big.bin", &sent, None))
            .await
            .unwrap()
            .unwrap();
    let asset = ochre_wire::workspace::AssetRef::Attachment { file };
    let got = client.call::<method::AssetGet>(asset).await.unwrap();
    assert!(got.data.len() > bytes.len());
}

#[tokio::test]
async fn a_certificate_nobody_vouches_for_ends_it_before_a_word_is_said() {
    let (_home, ochre) = engine().await;
    let (port, _, heard) = tls_front(serve(&ochre).await).await;
    let client = connect(remote(true, port, ochre.reach().home_id(), None));
    fails_with(&client, "certificate").await;
    assert_eq!(heard.text(), "");
}

#[tokio::test]
async fn another_ochre_at_the_address_gets_no_token() {
    let (_home, ochre) = engine().await;
    let (port, authority, heard) = tls_front(serve(&ochre).await).await;
    let client = connect(remote(true, port, "the-paired-one", Some(authority)));
    fails_with(&client, "another Ochre").await;
    assert!(!heard.text().contains(TOKEN));
}

#[tokio::test]
async fn a_machine_saved_as_https_is_never_spoken_to_in_the_clear() {
    let (port, heard) = plain(|_| "HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n".into()).await;
    let client = connect(remote(true, port, "h", None));
    fails_with(&client, "").await;
    let said = heard.text();
    assert!(!said.contains("HTTP/1.1") && !said.contains(TOKEN));
}

#[tokio::test]
async fn a_redirect_takes_the_token_nowhere() {
    let (elsewhere, heard) = plain(|_| String::new()).await;
    let (port, _) = plain(move |line| {
        if line.contains("environment") {
            let body = r#"{"name":"Ochre","home_id":"h"}"#;
            let length = body.len();
            format!("HTTP/1.1 200 OK\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}")
        } else {
            format!(
                "HTTP/1.1 307 Moved\r\nlocation: http://127.0.0.1:{elsewhere}/\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            )
        }
    })
    .await;
    let client = connect(remote(false, port, "h", None));
    fails_with(&client, "307").await;
    assert_eq!(heard.text(), "");
}

#[tokio::test]
async fn a_revoked_machine_waits_for_the_user() {
    let (_home, ochre) = engine().await;
    let port = serve(&ochre).await;
    let mut machine = remote(false, port, ochre.reach().home_id(), None);
    machine.token = "revoked".into();
    let client = connect(machine);
    state_is(&client, "refused", |s| {
        matches!(s, ConnectionState::Refused(_))
    })
    .await;
}
