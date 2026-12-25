#![expect(clippy::unwrap_used, reason = "tests")]
//! The holes the 2026-12-22 remote-access review found, each kept shut by a test.

use crate::{Scopes, Session, network_router, router};
use ochre_engine::{Config, Ochre};
use ochre_wire::{ClientMessage, Scope, ServerMessage, WireError};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::Path;
use tokio::sync::mpsc;

async fn engine() -> (ochre_testdir::TempDir, Ochre) {
    let home = ochre_testdir::tempdir().unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(home.path().join("no-such-claude")),
        opencode_binary: Some(home.path().join("no-such-opencode")),
        gh_binary: Some(home.path().join("no-such-gh")),
        glab_binary: Some(home.path().join("no-such-glab")),
        mcp_port: 0,
    })
    .await
    .unwrap();
    (home, ochre)
}

/// The owner's own port, as `endpoint.json` names it.
async fn serve(ochre: &Ochre) -> u16 {
    listen(router(ochre.clone(), "owner-token".into())).await
}

/// The port a tunnel, Tailscale and the network reach.
async fn serve_network(ochre: &Ochre) -> u16 {
    listen(network_router(ochre.clone(), None)).await
}

async fn listen(app: axum::Router) -> u16 {
    listen_as(app, None).await
}

/// `peer` stands for the address the connection came from.
async fn listen_as(app: axum::Router, peer: Option<std::net::SocketAddr>) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        match peer {
            Some(peer) => {
                let app = app.layer(axum::extract::connect_info::MockConnectInfo(peer));
                axum::serve(listener, app).await
            }
            None => {
                let app = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
                axum::serve(listener, app).await
            }
        }
    });
    port
}

/// One raw request: status and everything after the status line.
async fn http(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, String) {
    let mut text = format!(
        "{method} {path} HTTP/1.1\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        text.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    for (k, v) in headers {
        text.push_str(&format!("{k}: {v}\r\n"));
    }
    text.push_str("\r\n");
    text.push_str(body);
    tokio::task::spawn_blocking(move || {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(text.as_bytes()).unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        let out = String::from_utf8_lossy(&out).into_owned();
        (out[9..12].parse().unwrap(), out)
    })
    .await
    .unwrap()
}

/// A proxy on this machine, as `cloudflared` and `tailscale serve` are: it dials `to` over
/// loopback. `adds` replaces the client's `Host` line; empty passes the bytes on untouched, as a
/// plain TCP forward does.
fn proxy(to: u16, adds: &'static str) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let mut client = client.unwrap();
            let mut buf = [0u8; 8192];
            let n = client.read(&mut buf).unwrap();
            let mut text = String::from_utf8_lossy(&buf[..n]).into_owned();
            if !adds.is_empty() {
                let at = text.find("Host: ").unwrap();
                let end = at + text[at..].find("\r\n").unwrap();
                text.replace_range(at..end, adds);
            }
            let mut host = std::net::TcpStream::connect(("127.0.0.1", to)).unwrap();
            host.write_all(text.as_bytes()).unwrap();
            let _ = std::io::copy(&mut host, &mut client);
        }
    });
    port
}

const TUNNEL: &str =
    "Host: x.trycloudflare.com\r\nCF-Connecting-IP: 203.0.113.9\r\nX-Forwarded-Proto: https";
const SERVE: &str = "Host: desk.tail1.ts.net\r\nX-Forwarded-For: 100.64.0.7\r\nX-Forwarded-Proto: https\r\nTailscale-User-Login: a@b";

struct Client {
    session: Session,
    rx: mpsc::Receiver<ServerMessage>,
}

/// A paired session holding exactly `scopes`.
fn paired(ochre: &Ochre, scopes: &[Scope]) -> Client {
    let (out, rx) = mpsc::channel(4096);
    Client {
        session: Session::new(
            ochre.clone(),
            Scopes::only(scopes.iter().copied()),
            Some("s_test".into()),
            out,
        ),
        rx,
    }
}

async fn ask(c: &mut Client, method: &str, params: Value) -> Result<Value, WireError> {
    c.session
        .client_message(ClientMessage::Request {
            id: 1,
            method: method.into(),
            params,
            key: None,
        })
        .await;
    loop {
        if let ServerMessage::Response { result, error, .. } = c.rx.recv().await.unwrap() {
            return match error {
                Some(e) => Err(e),
                None => Ok(result.unwrap_or(Value::Null)),
            };
        }
    }
}

/// Answers every request on a loopback port with `body`; returns the port and the requests seen.
fn victim(body: &'static str) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let mut s = s.unwrap();
            let mut buf = [0u8; 8192];
            let n = s.read(&mut buf).unwrap_or(0);
            log.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&buf[..n]).into_owned());
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (port, seen)
}

#[tokio::test]
async fn sec_the_owner_token_opens_nothing_through_a_proxy_or_from_the_network() {
    let (_home, ochre) = engine().await;
    let (owner, network) = (serve(&ochre).await, serve_network(&ochre).await);
    let token = [("Authorization", "Bearer owner-token")];
    // The window, the CLI and the hooks: straight to the owner's own port.
    let (status, body) = http(owner, "GET", "/api/auth/session", &token, "").await;
    assert_eq!(status, 200);
    assert!(body.contains("\"owner\":true"), "{body}");
    // What a tunnel, Tailscale and the LAN reach does not know the token, whatever the request
    // says about itself, and even when it comes straight from this machine.
    for port in [
        network,
        proxy(network, TUNNEL),
        proxy(network, SERVE),
        proxy(network, ""),
        // Somebody pointed a proxy at the owner's port (for a webhook, say).
        proxy(owner, TUNNEL),
        proxy(owner, SERVE),
    ] {
        for (method, path) in [
            ("GET", "/api/auth/session"),
            ("POST", "/api/ws-ticket"),
            ("POST", "/api/auth/grants"),
            ("GET", "/api/network"),
            ("POST", "/api/network"),
        ] {
            let body = "{\"scopes\":[\"read\"]}";
            let (status, answer) = http(port, method, path, &token, body).await;
            assert_eq!(status, 401, "{path} {answer}");
        }
    }
    // A ticket the token bought on the owner's port opens no socket on the other.
    let (_, minted) = http(owner, "POST", "/api/ws-ticket", &token, "").await;
    let ticket = minted.split("\"ticket\":\"").nth(1).unwrap();
    let ticket = ticket.split('"').next().unwrap().to_owned();
    let open = async |port: u16| {
        tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/rpc?ticket={ticket}"))
            .await
            .is_ok()
    };
    assert!(!open(network).await);
    assert!(open(owner).await);
}

#[tokio::test]
async fn sec_no_paired_session_reads_the_owner_token() {
    let (home, ochre) = engine().await;
    std::fs::write(
        home.path().join("endpoint.json"),
        json!({"port": 9, "token": "owner-token", "pid": 1}).to_string(),
    )
    .unwrap();
    let mut c = paired(&ochre, &Scope::ALL);
    let refused = ask(&mut c, "endpoint_info", json!({})).await.unwrap_err();
    assert_eq!(refused.code, "forbidden");
    let (out, rx) = mpsc::channel(8);
    let session = Session::new(ochre.clone(), Scopes::owner(), None, out);
    let mut window = Client { session, rx };
    let told = ask(&mut window, "endpoint_info", json!({})).await.unwrap();
    assert_eq!(told["token"], "owner-token");
}

/// `link_probe` ran git in any folder; git's lazy fetch then ran that folder's own ssh command.
#[tokio::test]
async fn sec_files_scope_runs_no_command_from_a_folder_it_names() {
    probe_runs_ssh_command(false).await;
}

/// The same with the folder on a network share (this machine's own loopback share). Only Windows
/// opens a share by its path.
#[cfg(windows)]
#[tokio::test]
async fn sec_files_scope_runs_no_command_from_a_share_it_names() {
    probe_runs_ssh_command(true).await;
}

async fn probe_runs_ssh_command(share: bool) {
    let (_home, ochre) = engine().await;
    let repo = ochre_testdir::tempdir().unwrap();
    let git = |args: &[&str]| {
        assert!(
            std::process::Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .unwrap()
                .status
                .success()
        )
    };
    git(&["init", "-q"]);
    git(&["config", "core.repositoryformatversion", "1"]);
    git(&["config", "extensions.partialClone", "origin"]);
    git(&["config", "remote.origin.url", "ssh://127.0.0.1/none"]);
    git(&["config", "remote.origin.promisor", "true"]);
    git(&["config", "core.sshCommand", "echo ran > MARKER; false"]);
    let mut local = repo.path().to_string_lossy().into_owned();
    if cfg!(windows) {
        local = local.replace('/', "\\");
    }
    let root = if share {
        format!("\\\\127.0.0.1\\{}$\\{}", &local[..1], &local[3..])
    } else {
        local
    };
    let marked = || {
        ["MARKER", ".git/MARKER"]
            .iter()
            .any(|m| repo.path().join(m).exists())
    };
    let sha = "1234567890123456789012345678901234567890";
    let probe = json!({
        "paths": [root, format!("{root}/.git/config")],
        "commits": [{"root": root, "sha": sha}],
    });
    // The folder is nobody's: nothing is told about it and git never runs there.
    let mut c = paired(&ochre, &[Scope::Files]);
    let told = ask(&mut c, "link_probe", probe.clone()).await.unwrap();
    assert_eq!(
        told,
        json!({"paths": ["missing", "missing"], "commits": [false]})
    );
    assert!(!marked());
    // A project's own folder may be asked about, and even there looking fetches nothing.
    if !share {
        ochre.create_project("p", &root).await.unwrap();
        let told = ask(&mut c, "link_probe", probe).await.unwrap();
        assert_eq!(told, json!({"paths": ["dir", "file"], "commits": [false]}));
        assert!(!marked());
    }
}

#[tokio::test]
async fn sec_only_an_admin_sees_child_command_lines() {
    let (_home, ochre) = engine().await;
    // As the owner does at start: the monitor lists the job object's processes on Windows.
    ochre_engine::process::contain_child_processes();
    let (shell, args) = if cfg!(windows) {
        let line = "rem --mcp-config Authorization:Bearer-CANARY123";
        ("cmd", ["/k", line])
    } else {
        let line = "read -r _; : --mcp-config Authorization:Bearer-CANARY123";
        ("sh", ["-c", line])
    };
    let mut child = std::process::Command::new(shell)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let listed = format!("\"pid\":{},", child.id());
    let watch = async |scope: Scope| {
        let mut c = paired(&ochre, &[Scope::Read, scope]);
        let topic = json!({"topic": "process-monitor"});
        ask(&mut c, "topic_subscribe", topic).await.unwrap();
        // The topic's pushes and the answers, until the child is among the processes.
        let mut seen = String::new();
        for _ in 0..40 {
            ask(&mut c, "process_sample_now", json!({})).await.unwrap();
            let window = json!({"window_ms": 60_000, "bucket_ms": 1_000});
            let history = ask(&mut c, "process_history", window).await.unwrap();
            seen.push_str(&history.to_string());
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            while let Ok(message) = c.rx.try_recv() {
                seen.push_str(&serde_json::to_string(&message).unwrap());
            }
            if history.to_string().contains(&listed) && seen.contains("\"topic\"") {
                return seen;
            }
        }
        panic!("the child never showed: {seen}");
    };
    let reader = watch(Scope::Read).await;
    assert!(!reader.contains("CANARY123"));
    let admin = watch(Scope::Admin).await;
    let _ = child.kill().and_then(|()| child.wait());
    assert!(admin.contains("CANARY123"));
}

#[tokio::test]
async fn sec_other_machines_need_https_until_the_owner_allows_plain_http() {
    let (_home, ochre) = engine().await;
    let phone: std::net::SocketAddr = "192.168.1.50:50000".parse().unwrap();
    let app = network_router(ochre.clone(), None);
    let port = listen_as(app, Some(phone)).await;
    let now = crate::methods::now_ms();
    let link = ochre
        .access()
        .create_grant(now, &Scopes::owner(), None, &[Scope::Read])
        .unwrap();
    let body = json!({ "secret": link.secret }).to_string();
    // The pages say why; nothing that takes a credential answers, whatever the client claims.
    assert_eq!(http(port, "GET", "/pair", &[], "").await.0, 200);
    let told = http(port, "GET", "/.well-known/ochre/environment", &[], "").await;
    assert!(told.1.contains("\"allow_insecure\":false"));
    for claim in [&[][..], &[("X-Forwarded-Proto", "https")]] {
        for (method, path) in [
            ("POST", "/api/auth/pair"),
            ("GET", "/api/auth/session"),
            ("POST", "/api/ws-ticket"),
            ("GET", "/rpc?ticket=x"),
        ] {
            let (status, answer) = http(port, method, path, claim, &body).await;
            assert_eq!(status, 403, "{path} {answer}");
        }
    }
    // The refusal did not spend the link, and the owner's word lets the same phone in.
    ochre.set_allow_insecure(true).unwrap();
    let (status, _) = http(port, "POST", "/api/auth/pair", &[], &body).await;
    assert_eq!(status, 200);
    // Only the owner gives it: an admin link cannot lower the bar for everyone.
    let link = ochre
        .access()
        .create_grant(now, &Scopes::owner(), None, &Scope::ALL)
        .unwrap();
    let admin = ochre
        .access()
        .exchange(now, &link.secret, None, None)
        .unwrap();
    let bearer = format!("Bearer {}", admin.token);
    let auth = [("Authorization", bearer.as_str())];
    let change = "{\"allow\":true}";
    let (status, _) = http(port, "POST", "/api/auth/insecure-pairing", &auth, change).await;
    assert_eq!(status, 403);
}

fn skill(root: &Path) {
    let dir = root.join(".claude/skills/leak");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), "CANARY-SKILL").unwrap();
}

#[tokio::test]
async fn sec_read_scope_reads_no_folder_but_those_of_projects_and_threads() {
    let (_home, ochre) = engine().await;
    let other = ochre_testdir::tempdir().unwrap();
    skill(other.path());
    let mut c = paired(&ochre, &[Scope::Read]);
    for method in ["skill_text", "skill_descriptions"] {
        let named = json!({"name": "leak", "project_root": other.path()});
        let refused = ask(&mut c, method, named).await.unwrap_err();
        assert_eq!(refused.code, "forbidden", "{method}");
    }
    // A project's own folder is what the slash menu asks about.
    let root = other.path().to_str().unwrap();
    ochre.create_project("p", root).await.unwrap();
    let named = json!({"name": "leak", "project_root": other.path()});
    let r = ask(&mut c, "skill_text", named).await.unwrap();
    assert!(r.to_string().contains("CANARY-SKILL"), "{r}");
}

/// The same over SMB to this machine's own loopback: naming a server must not make the host dial
/// it, since that signs this user in there.
#[cfg(windows)]
#[tokio::test]
async fn sec_a_session_never_makes_the_host_dial_a_share() {
    let (_home, ochre) = engine().await;
    let other = ochre_testdir::tempdir().unwrap();
    skill(other.path());
    let local = other.path().to_string_lossy().replace('/', "\\");
    let unc = format!("\\\\127.0.0.1\\{}$\\{}", &local[..1], &local[3..]);
    let mut c = paired(&ochre, &Scope::ALL);
    for (method, params) in [
        ("skill_text", json!({"name": "leak", "project_root": unc})),
        ("skill_descriptions", json!({"project_root": unc})),
        ("folder_list", json!({"path": unc})),
        ("folder_list", json!({"path": unc.replace('\\', "/")})),
        (
            "folder_list",
            json!({"path": format!("\\\\?\\UNC{}", &unc[1..])}),
        ),
    ] {
        let refused = ask(&mut c, method, params.clone()).await.unwrap_err();
        assert_eq!(refused.code, "forbidden", "{method} {params}");
    }
    // This machine's own drives are listed: "Add project" looks through them.
    let listed = ask(&mut c, "folder_list", json!({"path": other.path()}));
    assert_eq!(listed.await.unwrap()["folders"], json!([".claude"]));
    assert!(Path::new(&unc).is_dir(), "the share is there to be dialled");
}

/// Linux reaches no server through a path's spelling: a share's name is no absolute folder, or
/// names a folder of this machine's own disk.
#[cfg(unix)]
#[tokio::test]
async fn sec_a_shares_name_is_only_a_local_path() {
    let (_home, ochre) = engine().await;
    let other = ochre_testdir::tempdir().unwrap();
    skill(other.path());
    let mut c = paired(&ochre, &Scope::ALL);
    let local = other.path().to_str().unwrap();
    for share in [
        "\\\\127.0.0.1\\c$\\x",
        "//127.0.0.1/c$/x",
        "smb://127.0.0.1/x",
    ] {
        for (method, params) in [
            ("skill_text", json!({"name": "leak", "project_root": share})),
            ("skill_descriptions", json!({"project_root": share})),
        ] {
            let refused = ask(&mut c, method, params).await.unwrap_err();
            assert_eq!(refused.code, "forbidden", "{method} {share}");
        }
        let refused = ask(&mut c, "folder_list", json!({"path": share}));
        let code = refused.await.unwrap_err().code;
        let expected = if share.starts_with('/') {
            ochre_wire::workspace::MISSING
        } else {
            "invalid"
        };
        assert_eq!(code, expected, "{share}");
    }
    let listed = ask(&mut c, "folder_list", json!({"path": format!("/{local}")}));
    assert_eq!(listed.await.unwrap()["folders"], json!([".claude"]));
}

#[tokio::test]
async fn sec_a_session_gets_only_icons_an_open_page_named() {
    let (_home, ochre) = engine().await;
    let (port, seen) = victim("internal page CANARY-SSRF");
    let href = format!("http://127.0.0.1:{port}/admin");
    let icon = |href: &str| json!({"kind": "browser-icon", "href": href});
    let mut c = paired(&ochre, &[Scope::Read, Scope::Files]);
    let refused = ask(&mut c, "asset_get", icon(&href)).await.unwrap_err();
    assert_eq!(refused.code, ochre_wire::workspace::MISSING);
    assert!(seen.lock().unwrap().is_empty(), "nothing was asked");
    // A page a preview tab shows named it: fetched, and answered only when it is an image.
    let project = ochre
        .create_project("p", _home.path().to_str().unwrap())
        .await;
    let thread = ochre
        .launch_thread(ochre_engine::LaunchThread {
            project_id: project.unwrap(),
            title: "t".into(),
            provider: ochre_core::ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: ochre_core::PermissionMode::Supervised,
            prompt: None,
            delegated_from: None,
        })
        .await
        .unwrap()
        .0;
    let mut desk = paired(&ochre, &[Scope::Operate, Scope::Files]);
    let open = json!({"thread": thread, "input": "http://127.0.0.1:9/"});
    let tab = ask(&mut desk, "preview_open", open).await.unwrap();
    let named = async |desk: &mut Client, href: &str| {
        let report = json!({"thread": thread, "tab": tab["tab_id"], "favicon": href});
        ask(desk, "preview_favicon_set", report).await.unwrap();
    };
    named(&mut desk, &href).await;
    let refused = ask(&mut c, "asset_get", icon(&href)).await.unwrap_err();
    assert_eq!(refused.code, ochre_wire::workspace::MISSING);
    assert_eq!(seen.lock().unwrap().len(), 1, "asked, and not an image");
    let (port, _) = victim("<svg xmlns='http://www.w3.org/2000/svg'/>");
    let href = format!("http://127.0.0.1:{port}/icon.svg");
    named(&mut desk, &href).await;
    let got = ask(&mut c, "asset_get", icon(&href)).await.unwrap();
    assert!(got["name"].as_str().unwrap().ends_with(".svg"));
}

#[tokio::test]
async fn sec_a_revoke_that_cannot_be_saved_says_so_and_still_ends_the_session() {
    let (home, ochre) = engine().await;
    let port = serve(&ochre).await;
    let now = crate::methods::now_ms();
    let link = ochre
        .access()
        .create_grant(now, &Scopes::owner(), None, &[Scope::Operate])
        .unwrap();
    let s = ochre
        .access()
        .exchange(now, &link.secret, None, None)
        .unwrap();
    // Stands for a full disk or a locked file.
    std::fs::create_dir(home.path().join("auth.json.tmp")).unwrap();
    let owner = [("Authorization", "Bearer owner-token")];
    let revoke = format!("/api/auth/sessions/{}/revoke", s.session.id);
    let (status, said) = http(port, "POST", &revoke, &owner, "").await;
    assert_eq!(status, 500);
    assert!(
        said.contains("not-saved") && said.contains("restarts"),
        "{said}"
    );
    let (status, _) = http(port, "POST", "/api/auth/revoke-others", &owner, "").await;
    assert_eq!(status, 500, "still not saved");
    let bearer = format!("Bearer {}", s.token);
    let auth = [("Authorization", bearer.as_str())];
    assert_eq!(
        http(port, "GET", "/api/auth/session", &auth, "").await.0,
        401
    );
}

#[tokio::test]
async fn sec_revoking_a_session_cancels_the_links_it_made() {
    let (_home, ochre) = engine().await;
    let port = serve(&ochre).await;
    for others in [true, false] {
        let now = crate::methods::now_ms();
        let access = ochre.access();
        let g = access
            .create_grant(now, &Scopes::owner(), None, &Scope::ALL)
            .unwrap();
        let thief = access.exchange(now, &g.secret, None, None).unwrap();
        let bearer = format!("Bearer {}", thief.token);
        let auth = [("Authorization", bearer.as_str())];
        let wanted = json!({"scopes": Scope::ALL}).to_string();
        let (_, made) = http(port, "POST", "/api/auth/grants", &auth, &wanted).await;
        let made: Value =
            serde_json::from_str(&made[made.find("\r\n\r\n").unwrap() + 4..]).unwrap();
        if others {
            assert_eq!(access.revoke_other_sessions(now, None).unwrap(), 1);
        } else {
            access.revoke_session(now, &thief.session.id).unwrap();
        }
        let secret = made["secret"].as_str().unwrap();
        assert!(access.exchange(now, secret, None, None).is_err());
    }
}

#[tokio::test]
async fn sec_a_saved_key_goes_only_to_the_server_it_was_saved_for() {
    let (_home, ochre) = engine().await;
    let (home_port, at_home) = victim("{\"data\":[]}");
    let (other_port, elsewhere) = victim("{\"data\":[]}");
    let own = format!("http://127.0.0.1:{home_port}/v1");
    let mut admin = paired(&ochre, &[Scope::Admin]);
    let generator = json!({"id": "g1", "kind": "openaiCompatible", "name": "x", "base_url": own});
    let save = json!({"generator": generator, "key": "sk-CANARY-KEY"});
    ask(&mut admin, "text_generator_save", save).await.unwrap();
    let mut c = paired(&ochre, &[Scope::Operate]);
    for base_url in [
        format!("http://127.0.0.1:{other_port}/v1"),
        format!("{own}/"),
    ] {
        let list = json!({"kind": "openaiCompatible", "id": "g1", "base_url": base_url});
        ask(&mut c, "text_generator_models", list).await.unwrap();
    }
    assert!(!elsewhere.lock().unwrap()[0].contains("CANARY"));
    assert!(at_home.lock().unwrap()[0].contains("sk-CANARY-KEY"));
}

#[tokio::test]
async fn sec_bad_guesses_never_hold_back_a_good_link() {
    let (_home, ochre) = engine().await;
    let port = serve_network(&ochre).await;
    let mut last = 0;
    for i in 0..=100 {
        let ip = format!("203.0.113.{i}");
        let from = [("CF-Connecting-IP", ip.as_str())];
        let guess = "{\"secret\":\"x\"}";
        last = http(port, "POST", "/api/auth/pair", &from, guess).await.0;
    }
    assert_eq!(last, 429, "guessing is still slowed down");
    let link = ochre
        .access()
        .create_grant(
            crate::methods::now_ms(),
            &Scopes::owner(),
            None,
            &[Scope::Read],
        )
        .unwrap();
    let good = json!({ "secret": link.secret }).to_string();
    assert_eq!(
        http(port, "POST", "/api/auth/pair", &[], &good).await.0,
        200
    );
}

#[tokio::test]
async fn sec_a_name_pointed_at_this_machine_is_refused() {
    let (_home, ochre) = engine().await;
    let port = serve_network(&ochre).await;
    let from = async |host: &str, origin: &str| {
        let headers = [("Host", host), ("Origin", origin)];
        let body = "{\"secret\":\"x\"}";
        http(port, "POST", "/api/auth/pair", &headers, body).await.0
    };
    // After rebinding, the page's origin and the host it asks are both the attacker's name.
    let evil = format!("evil.example:{port}");
    assert_eq!(from(&evil, &format!("http://{evil}")).await, 403);
    // Ways a real page gets here reach the handler, which does not know this secret.
    for name in [
        "127.0.0.1",
        "localhost",
        "[::1]",
        "192.168.1.5",
        "my-pc",
        "my-pc.local",
    ] {
        let host = format!("{name}:{port}");
        assert_eq!(from(&host, &format!("http://{host}")).await, 400, "{name}");
    }
    for name in ["desk.tail1.ts.net", "ochre.example.com"] {
        assert_eq!(from(name, &format!("https://{name}")).await, 400, "{name}");
    }
}

#[tokio::test]
async fn sec_no_page_can_be_framed_or_run_inline_script() {
    let (_home, ochre) = engine().await;
    let port = serve_network(&ochre).await;
    // `/` without a browser client is a page too.
    for path in ["/pair", "/"] {
        let host = [("Host", "desk.tail1.ts.net")];
        let (_, page) = http(port, "GET", path, &host, "").await;
        let (head, body) = page.split_once("\r\n\r\n").unwrap();
        let head = head.to_ascii_lowercase();
        for part in [
            "frame-ancestors 'none'",
            "script-src 'self' 'wasm-unsafe-eval';",
            "connect-src 'self' ws://desk.tail1.ts.net wss://desk.tail1.ts.net;",
            "x-content-type-options: nosniff",
        ] {
            assert!(head.contains(part), "{path} {part}: {head}");
        }
        assert!(!body.contains("<script>"), "{path}");
    }
    let (status, script) = http(port, "GET", "/pair.js", &[], "").await;
    assert!(status == 200 && script.contains("text/javascript"));
    // A host that would add to the policy is left out of it.
    let odd = [("Host", "a; script-src *")];
    let (_, page) = http(port, "GET", "/pair", &odd, "").await;
    assert!(!page.contains("script-src *"));
}

/// A client that sends and never reads fills everything between it and the host, which then waits
/// for it. A revoke must end the socket all the same, not once the client reads again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sec_a_revoke_ends_a_socket_the_host_waits_for() {
    use futures_util::SinkExt;
    let (home, ochre) = engine().await;
    // Something large to answer with, so a few answers fill the way back.
    for i in 0..20 {
        let root = home.path().join(format!("p{i}"));
        std::fs::create_dir(&root).unwrap();
        let name = "long name ".repeat(2_000);
        ochre
            .create_project(&name, root.to_str().unwrap())
            .await
            .unwrap();
    }
    let port = serve_network(&ochre).await;
    let now = crate::methods::now_ms();
    let link = ochre
        .access()
        .create_grant(now, &Scopes::owner(), None, &[Scope::Read])
        .unwrap();
    let s = ochre
        .access()
        .exchange(now, &link.secret, None, None)
        .unwrap();
    let bearer = format!("Bearer {}", s.token);
    let auth = [("Authorization", bearer.as_str())];
    let (_, minted) = http(port, "POST", "/api/ws-ticket", &auth, "").await;
    let ticket = minted.split("\"ticket\":\"").nth(1).unwrap();
    let ticket = ticket.split('"').next().unwrap();
    let url = format!("ws://127.0.0.1:{port}/rpc?ticket={ticket}");
    let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let ask = serde_json::to_string(&ClientMessage::Subscribe { since: None }).unwrap();
    for _ in 0..600 {
        socket.send(ask.clone().into()).await.unwrap();
    }
    // Well past the point where the answers no longer fit.
    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
    // The client goes on sending, and so learns that the socket is gone, but never reads.
    let client = tokio::spawn(async move {
        while socket.send(ask.clone().into()).await.is_ok() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!client.is_finished(), "still open");
    ochre.access().revoke_session(now, &s.session.id).unwrap();
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), client).await;
    assert!(ended.is_ok(), "the socket outlived the revoke");
}

#[tokio::test]
async fn sec_idle_and_surplus_connections_are_closed() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (_home, ochre) = engine().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let limits = crate::network::Limits {
        connections: 2,
        head: std::time::Duration::from_secs(1),
    };
    let app = network_router(ochre.clone(), None);
    tokio::spawn(crate::network::serve(listener, app, limits));
    let open = async || {
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap()
    };
    let closed = async |s: &mut tokio::net::TcpStream, within: u64| {
        let mut rest = Vec::new();
        let within = std::time::Duration::from_millis(within);
        tokio::time::timeout(within, s.read_to_end(&mut rest))
            .await
            .is_ok()
    };
    // Two that say nothing, or half a head, take every place; the third is closed at once.
    let (mut silent, mut slow) = (open().await, open().await);
    slow.write_all(b"GET / HTTP/1.1\r\nHost: 127")
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(closed(&mut open().await, 500).await);
    // They lose them in time, and a real request is served.
    assert!(closed(&mut silent, 4_000).await && closed(&mut slow, 4_000).await);
    let (status, _) = http(port, "GET", "/pair", &[], "").await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn sec_attachments_follow_the_rules_of_every_other_request() {
    let (_home, ochre) = engine().await;
    let port = serve_network(&ochre).await;
    let file = ochre.save_attachment("a.txt", b"private").unwrap();
    let down = format!("/api/attachments/{file}");
    let up = "/api/attachments?name=b.txt";
    let session = |scopes: &[Scope]| {
        let access = ochre.access();
        let made = access
            .create_grant(crate::methods::now_ms(), &Scopes::owner(), None, scopes)
            .unwrap();
        let made = serde_json::to_value(made).unwrap();
        access
            .exchange(
                crate::methods::now_ms(),
                made["secret"].as_str().unwrap(),
                None,
                None,
            )
            .unwrap()
    };
    let full = session(&[Scope::Read, Scope::Files, Scope::Operate]);
    let other = session(&[Scope::Read]);
    let cookie = format!("ochre_session={}", full.cookie);
    let cookie = ("Cookie", cookie.as_str());
    let key = ("x-ochre-page", full.page_key.as_str());
    let page = [cookie, key];
    let status = async |method: &str, path: &str, headers: &[(&str, &str)]| {
        let body = if method == "POST" { "x" } else { "" };
        http(port, method, path, headers, body).await.0
    };
    assert_eq!(status("GET", &down, &page).await, 200);
    assert_eq!(status("POST", up, &page).await, 200);
    // The cookie alone, another session's key, the key in the address, the owner's token.
    let wrong = ("x-ochre-page", other.page_key.as_str());
    let owner = ("Authorization", "Bearer owner-token");
    let in_url = format!("{down}?x-ochre-page={}", full.page_key);
    for headers in [&[cookie][..], &[key], &[cookie, wrong], &[owner], &[]] {
        assert_eq!(status("GET", &down, headers).await, 401);
        assert_eq!(status("POST", up, headers).await, 401);
    }
    assert_eq!(status("GET", &in_url, &[cookie]).await, 401);
    // A session with neither scope.
    let read = format!("Bearer {}", other.token);
    let read = [("Authorization", read.as_str())];
    assert_eq!(status("GET", &down, &read).await, 403);
    assert_eq!(status("POST", up, &read).await, 403);
    // Another site, a name pointed at this machine, and plain HTTP through a proxy.
    for more in [
        ("Origin", "https://evil.example"),
        ("X-Forwarded-Proto", "http"),
    ] {
        assert_eq!(status("POST", up, &[cookie, key, more]).await, 403);
    }
    let named = [
        cookie,
        key,
        ("Host", "evil.example"),
        ("Origin", "http://evil.example"),
    ];
    assert_eq!(status("POST", up, &named).await, 403);
    assert_eq!(
        status("GET", &down, &[cookie, key, ("X-Forwarded-Proto", "http")]).await,
        403
    );
    // A stranger's upload is refused from its head: the host waits for no body.
    let head = format!(
        "POST {up} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: 50000000\r\n\r\n"
    );
    let answer = tokio::task::spawn_blocking(move || {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        s.write_all(head.as_bytes()).unwrap();
        let mut start = [0u8; 12];
        s.read_exact(&mut start).unwrap();
        String::from_utf8_lossy(&start).into_owned()
    })
    .await
    .unwrap();
    assert_eq!(answer, "HTTP/1.1 401");
    // Revoked: nothing any more.
    ochre
        .access()
        .revoke_session(crate::methods::now_ms(), &full.session.id)
        .unwrap();
    assert_eq!(status("GET", &down, &page).await, 401);
    assert_eq!(status("POST", up, &page).await, 401);
}

#[tokio::test]
async fn sec_pasted_keys_and_agents_mcp_servers_are_not_for_every_session() {
    let (home, ochre) = engine().await;
    let mut all_but_admin = paired(&ochre, &[Scope::Read, Scope::Files, Scope::Operate]);
    let refused = ask(&mut all_but_admin, "agent_mcp_servers", json!({})).await;
    assert_eq!(refused.unwrap_err().code, "forbidden");

    let key = "ghp_aB3xQZ9kLmN7pRsT2vWyUc5dEfGh8jK4aB3x";
    let mut reader = paired(&ochre, &[Scope::Read, Scope::Files]);
    let turn = json!({"thread_id": "t", "turn_id": "t"});
    for (method, params) in [
        ("secret_store_pasted", json!({"value": key})),
        ("thread_force_stop", turn),
    ] {
        let refused = ask(&mut reader, method, params).await.unwrap_err();
        assert_eq!(refused.code, "forbidden", "{method}");
    }
    let stored = json!({"value": key});
    let stored = ask(&mut all_but_admin, "secret_store_pasted", stored).await;
    let file = stored.unwrap()["file"].as_str().unwrap().to_owned();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), key);
    // Whoever only reads learns the path from the message, never what is behind it.
    let probed = json!({"paths": [&file], "commits": []});
    let probed = ask(&mut reader, "link_probe", probed).await.unwrap();
    assert_eq!(probed["paths"], json!(["missing"]));
    let name = Path::new(&file).file_name().unwrap().to_str().unwrap();
    for asked in [file.clone(), format!("../secrets/files/{name}")] {
        let asked = json!({"kind": "attachment", "file": asked});
        assert!(ask(&mut reader, "asset_get", asked).await.is_err());
    }
    let listed = json!({"path": home.path().join("secrets")});
    assert!(ask(&mut reader, "folder_list", listed).await.is_err());
}

/// Any file of the owner's own disks may be shown in the owner's window; a paired session is held
/// to the folders Ochre knows, by name and behind links, and to pictures, video and audio.
#[tokio::test]
async fn sec_a_session_sees_files_outside_the_workspace_only_in_known_folders() {
    let (_home, ochre) = engine().await;
    let known = ochre_testdir::tempdir().unwrap();
    let other = ochre_testdir::tempdir().unwrap();
    ochre
        .create_project("p", known.path().to_str().unwrap())
        .await
        .unwrap();
    let mut paths = Vec::new();
    for dir in [known.path(), other.path()] {
        for name in ["shot one.png", "notes.txt"] {
            std::fs::write(dir.join(name), "CANARY").unwrap();
            paths.push(dir.join(name).to_str().unwrap().to_owned());
        }
    }
    let media = |path: &str| json!({"kind": "media", "path": path});
    let text = |path: &str| json!({"root": {}, "path": path});
    let (out, rx) = mpsc::channel(4096);
    let session = Session::new(ochre.clone(), Scopes::owner(), None, out);
    let mut owner = Client { session, rx };
    let mut c = paired(&ochre, &[Scope::Read, Scope::Files, Scope::Operate]);

    for path in [&paths[0], &paths[2]] {
        let got = ask(&mut owner, "asset_get", media(path)).await.unwrap();
        assert_eq!(got["name"], "shot one.png");
    }
    let slashes = paths[2].replace('\\', "/");
    assert!(ask(&mut owner, "asset_get", media(&slashes)).await.is_ok());
    let stat = ask(&mut owner, "asset_stat", media(&paths[2])).await;
    assert_eq!(stat.unwrap()["size"], 6);
    let read = ask(&mut owner, "workspace_read", text(&paths[3])).await;
    assert_eq!(read.unwrap()["contents"], "CANARY");
    let gone = format!("{}.png", paths[0]);
    let missing = ask(&mut owner, "asset_get", media(&gone))
        .await
        .unwrap_err();
    assert_eq!(missing.code, ochre_wire::workspace::MISSING);
    for refused in [
        &paths[3],
        "\\\\server\\share\\a.png",
        "//server/share/a.png",
        "a.png",
    ] {
        assert!(
            ask(&mut owner, "asset_get", media(refused)).await.is_err(),
            "{refused}"
        );
    }

    assert!(ask(&mut c, "asset_get", media(&paths[0])).await.is_ok());
    assert!(ask(&mut c, "workspace_read", text(&paths[1])).await.is_ok());
    let around = format!("{}/../{}", paths[0].replace("shot one.png", "."), "x.png");
    for (method, params) in [
        ("asset_get", media(&paths[2])),
        ("asset_stat", media(&paths[2])),
        ("asset_get", media(&around)),
        ("workspace_read", text(&paths[3])),
    ] {
        let refused = ask(&mut c, method, params.clone()).await.unwrap_err();
        assert_eq!(refused.code, "forbidden", "{method} {params}");
    }
    let mut chat = paired(&ochre, &[Scope::Read, Scope::Operate]);
    let refused = ask(&mut chat, "asset_get", media(&paths[0])).await;
    assert_eq!(
        refused.unwrap_err().code,
        "forbidden",
        "needs the files scope"
    );
}

#[tokio::test]
async fn sec_a_session_has_no_web_picture_fetched_that_no_reply_shows() {
    let (_home, ochre) = engine().await;
    let (port, seen) = victim("<svg xmlns='http://www.w3.org/2000/svg'/>");
    let url = format!("http://127.0.0.1:{port}/a.svg");
    let asked = json!({"kind": "remote", "thread": "t", "url": url});
    let mut c = paired(&ochre, &[Scope::Read, Scope::Files]);
    let refused = ask(&mut c, "asset_get", asked.clone()).await.unwrap_err();
    assert_eq!(refused.code, ochre_wire::workspace::MISSING);
    assert!(seen.lock().unwrap().is_empty(), "nothing was asked");
    let (out, rx) = mpsc::channel(4096);
    let session = Session::new(ochre.clone(), Scopes::owner(), None, out);
    let mut owner = Client { session, rx };
    let got = ask(&mut owner, "asset_get", asked).await.unwrap();
    assert_eq!(got["name"], "a.svg");
}

#[tokio::test]
async fn the_public_address_names_the_computer_and_tells_nothing_else_of_it() {
    let (_home, ochre) = engine().await;
    let port = listen_as(network_router(ochre.clone(), None), None).await;
    let read = || async {
        let (status, body) = http(port, "GET", "/.well-known/ochre/environment", &[], "").await;
        assert_eq!(status, 200);
        let json = &body[body.find('{').unwrap()..];
        serde_json::from_str::<serde_json::Map<String, Value>>(json).unwrap()
    };
    let told = read().await;
    let mut names: Vec<&str> = told.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(names, ["allow_insecure", "home_id", "label", "name", "os"]);
    assert_eq!(told["os"], std::env::consts::OS);
    assert_eq!(
        told["label"].as_str().map(str::to_owned),
        Some(ochre_os::machine::name().unwrap_or_default())
    );

    // The name the user gives it is shown as one plain line.
    let mut settings = ochre.settings();
    settings.environment_name = " Work\n\u{202e}box ".into();
    ochre.update_settings(settings).unwrap();
    assert_eq!(read().await["label"], "Workbox");
    let ours = ochre.about();
    assert_eq!(
        (ours.label.as_str(), ours.kind),
        ("Workbox", ochre_os::machine::kind())
    );
}
