#![expect(clippy::unwrap_used, reason = "tests")]

use crate::{Scopes, Session, network_router, router, transport_allowed};
use futures_util::StreamExt;
use ochre_engine::{Config, Ochre};
use ochre_wire::{ClientMessage, Scope, ServerMessage};
use serde_json::{Value, json};
use tokio::sync::mpsc;

struct Served {
    _home: ochre_testdir::TempDir,
    ochre: Ochre,
    port: u16,
}

async fn served() -> Served {
    let home = ochre_testdir::tempdir().unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(home.path().join("no-such-claude")),
        opencode_binary: Some(home.path().join("no-such-opencode")),
        gh_binary: Some(home.path().join("no-such-gh")),
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = router(ochre.clone(), "owner-token".into());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });
    Served {
        _home: home,
        ochre,
        port,
    }
}

struct Reply {
    status: u16,
    set_cookie: Option<String>,
    body: Value,
}

async fn http(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Reply {
    let (method, path) = (method.to_owned(), path.to_owned());
    let headers: Vec<(String, String)> = headers
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let url = format!("http://127.0.0.1:{port}{path}");
        let mut request = ureq::http::Request::builder()
            .method(method.as_str())
            .uri(url);
        for (k, v) in &headers {
            request = request.header(k, v);
        }
        let request = request
            .header("content-type", "application/json")
            .body(body.map(|b| b.to_string()).unwrap_or_default())
            .unwrap();
        let mut response = agent.run(request).unwrap();
        let status = response.status().as_u16();
        let set_cookie = response
            .headers()
            .get("set-cookie")
            .map(|v| v.to_str().unwrap().to_owned());
        let text = response.body_mut().read_to_string().unwrap();
        Reply {
            status,
            set_cookie,
            body: serde_json::from_str(&text).unwrap_or(Value::String(text)),
        }
    })
    .await
    .unwrap()
}

const OWNER: (&str, &str) = ("authorization", "Bearer owner-token");

async fn grant(s: &Served, scopes: &[&str]) -> Value {
    let r = http(
        s.port,
        "POST",
        "/api/auth/grants",
        &[OWNER],
        Some(json!({ "label": "phone", "scopes": scopes })),
    )
    .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    r.body
}

async fn pair(s: &Served, secret: &str, scopes: Option<Value>) -> Reply {
    http(
        s.port,
        "POST",
        "/api/auth/pair",
        &[],
        Some(json!({ "secret": secret, "scopes": scopes })),
    )
    .await
}

fn bearer(token: &Value) -> String {
    format!("Bearer {}", token.as_str().unwrap())
}

#[tokio::test]
async fn a_link_pairs_into_a_cookie_and_a_bearer_session_that_can_mint_tickets() {
    let s = served().await;
    let g = grant(&s, &["read", "operate"]).await;
    let mut settings = s.ochre.settings();
    settings.language = "de".into();
    settings.webhook =
        serde_json::from_value(json!({ "url": "http://hush/", "token": "hush" })).unwrap();
    s.ochre.update_settings(settings).unwrap();
    let r = pair(&s, g["secret"].as_str().unwrap(), None).await;
    assert_eq!(r.status, 200);
    let cookie = r.set_cookie.unwrap();
    assert!(
        cookie.starts_with("ochre_session=ochc_")
            && cookie.contains("HttpOnly")
            && cookie.contains("SameSite=Strict"),
        "{cookie}"
    );
    assert!(!cookie.contains("Secure"), "plain HTTP on loopback");
    let token = r.body["token"].clone();
    assert_eq!(r.body["session"]["scopes"], json!(["read", "operate"]));

    // The link is spent.
    assert_eq!(
        pair(&s, g["secret"].as_str().unwrap(), None).await.status,
        400
    );
    // Bearer and cookie both identify the session, and either mints a ticket.
    let by_bearer = bearer(&token);
    let me = http(
        s.port,
        "GET",
        "/api/auth/session",
        &[("authorization", &by_bearer)],
        None,
    )
    .await;
    assert_eq!((me.status, me.body["owner"].clone()), (200, json!(false)));
    let by_cookie = cookie.split(';').next().unwrap().to_owned();
    assert!(
        !r.body
            .to_string()
            .contains(&by_cookie["ochre_session=".len()..]),
        "scripts never see the cookie"
    );
    let page = ("x-ochre-page", r.body["page_key"].as_str().unwrap());
    // Another server on this host is sent the cookie too; it opens nothing by itself.
    for wrong in [None, Some(("x-ochre-page", "ochp_guess"))] {
        let headers: Vec<_> = [("cookie", &*by_cookie)].into_iter().chain(wrong).collect();
        let me = http(s.port, "GET", "/api/auth/session", &headers, None).await;
        assert_eq!(me.status, 401);
        let t = http(s.port, "POST", "/api/ws-ticket", &headers, None).await;
        assert_eq!(t.status, 401);
    }
    let me = http(
        s.port,
        "GET",
        "/api/auth/session",
        &[("cookie", &by_cookie), page],
        None,
    )
    .await;
    assert_eq!(me.body["scopes"], json!(["read", "operate"]));
    // What the page paints its first frame with: the look, and no settings.
    assert_eq!(me.body["opening"]["looks"]["language"], "de");
    assert_eq!(me.body["opening"]["settings"], Value::Null);
    let t = http(
        s.port,
        "POST",
        "/api/ws-ticket",
        &[("cookie", &by_cookie), page],
        None,
    )
    .await;
    assert_eq!(t.status, 200);
    assert!(t.body["ticket"].is_string());
    // The owner's token is the owner, with every scope.
    let owner = http(s.port, "GET", "/api/auth/session", &[OWNER], None).await;
    assert_eq!(owner.body["owner"], json!(true));
    assert_eq!(owner.body["scopes"].as_array().unwrap().len(), 5);
    // Even here only the look: the settings themselves come over the link.
    assert_eq!(owner.body["opening"]["settings"]["language"], "de");
    assert!(!owner.body.to_string().contains("hush"));
}

#[tokio::test]
async fn nothing_is_served_without_a_credential() {
    let s = served().await;
    for (method, path) in [
        ("POST", "/api/ws-ticket"),
        ("GET", "/api/auth/session"),
        ("GET", "/api/auth/access"),
        ("POST", "/api/auth/revoke-others"),
    ] {
        assert_eq!(
            http(s.port, method, path, &[], None).await.status,
            401,
            "{path}"
        );
        let bad = [("authorization", "Bearer nope")];
        assert_eq!(
            http(s.port, method, path, &bad, None).await.status,
            401,
            "{path}"
        );
    }
    let r = http(s.port, "GET", "/pair", &[], None).await;
    assert_eq!(r.status, 200, "the pairing page is open");
}

#[tokio::test]
async fn pairing_can_narrow_a_link_and_never_widen_it() {
    let s = served().await;
    let g = grant(&s, &["read", "operate"]).await;
    let r = pair(
        &s,
        g["secret"].as_str().unwrap(),
        Some(json!(["read", "admin"])),
    )
    .await;
    assert_eq!(r.body["session"]["scopes"], json!(["read"]));
    let g = grant(&s, &["read"]).await;
    let r = pair(&s, g["secret"].as_str().unwrap(), Some(json!(["admin"]))).await;
    assert_eq!(r.status, 400);
    // The refused request did not use the link up.
    assert_eq!(
        pair(&s, g["secret"].as_str().unwrap(), None).await.status,
        200
    );
}

#[tokio::test]
async fn only_an_admin_creates_links_and_only_for_scopes_it_holds() {
    let s = served().await;
    let reader = pair(
        &s,
        grant(&s, &["read"]).await["secret"].as_str().unwrap(),
        None,
    )
    .await;
    let reader_auth = bearer(&reader.body["token"]);
    let attempt = http(
        s.port,
        "POST",
        "/api/auth/grants",
        &[("authorization", &reader_auth)],
        Some(json!({ "scopes": ["read"] })),
    )
    .await;
    assert_eq!(attempt.status, 403);
    let list = http(
        s.port,
        "GET",
        "/api/auth/access",
        &[("authorization", &reader_auth)],
        None,
    )
    .await;
    assert_eq!(list.status, 403);

    let admin = pair(
        &s,
        grant(&s, &["admin", "read"]).await["secret"]
            .as_str()
            .unwrap(),
        None,
    )
    .await;
    let admin_auth = bearer(&admin.body["token"]);
    let wider = http(
        s.port,
        "POST",
        "/api/auth/grants",
        &[("authorization", &admin_auth)],
        Some(json!({ "scopes": ["read", "operate"] })),
    )
    .await;
    assert_eq!(
        wider.status, 403,
        "operate is not the admin session's to give"
    );
    let ok = http(
        s.port,
        "POST",
        "/api/auth/grants",
        &[("authorization", &admin_auth)],
        Some(json!({ "scopes": ["read"] })),
    )
    .await;
    assert_eq!(ok.status, 200);
}

#[tokio::test]
async fn the_list_has_metadata_only_and_revoking_ends_a_session() {
    let s = served().await;
    let g = grant(&s, &["read"]).await;
    let secret = g["secret"].as_str().unwrap().to_owned();
    let list = http(s.port, "GET", "/api/auth/access", &[OWNER], None).await;
    assert_eq!(list.body["grants"].as_array().unwrap().len(), 1);
    assert!(!list.body.to_string().contains(&secret));
    let r = pair(&s, &secret, None).await;
    let auth = bearer(&r.body["token"]);
    let list = http(s.port, "GET", "/api/auth/access", &[OWNER], None).await;
    assert!(
        !list
            .body
            .to_string()
            .contains(r.body["token"].as_str().unwrap())
    );
    let id = list.body["sessions"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(list.body["grants"].as_array().unwrap().len(), 0);

    let revoke = http(
        s.port,
        "POST",
        &format!("/api/auth/sessions/{id}/revoke"),
        &[OWNER],
        None,
    )
    .await;
    assert_eq!(revoke.status, 200);
    let me = http(
        s.port,
        "GET",
        "/api/auth/session",
        &[("authorization", &auth)],
        None,
    )
    .await;
    assert_eq!(me.status, 401);
    let again = http(
        s.port,
        "POST",
        &format!("/api/auth/sessions/{id}/revoke"),
        &[OWNER],
        None,
    )
    .await;
    assert_eq!(again.status, 404);
}

#[tokio::test]
async fn revoking_a_session_closes_its_live_socket_and_refuses_its_unspent_tickets() {
    use tokio_tungstenite::tungstenite::Message;
    let s = served().await;
    let r = pair(
        &s,
        grant(&s, &["read"]).await["secret"].as_str().unwrap(),
        None,
    )
    .await;
    let auth = bearer(&r.body["token"]);
    let id = r.body["session"]["id"].as_str().unwrap().to_owned();
    let mint = async || {
        http(
            s.port,
            "POST",
            "/api/ws-ticket",
            &[("authorization", &auth)],
            None,
        )
        .await
        .body["ticket"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (live, unspent) = (mint().await, mint().await);
    let (mut socket, _) =
        tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}/rpc?ticket={live}", s.port))
            .await
            .unwrap();
    // Hello arrives: the socket is up.
    assert!(matches!(
        socket.next().await.unwrap().unwrap(),
        Message::Text(_)
    ));
    s.ochre
        .access()
        .revoke_session(crate::methods::now_ms(), &id)
        .unwrap();
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match socket.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                Some(Ok(_)) => {}
            }
        }
    })
    .await;
    assert!(ended.is_ok(), "the socket stayed open after the revoke");
    let late =
        tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}/rpc?ticket={unspent}", s.port))
            .await;
    assert!(late.is_err(), "a ticket of a revoked session");
}

#[tokio::test]
async fn revoke_others_keeps_the_caller() {
    let s = served().await;
    let a = pair(
        &s,
        grant(&s, &["admin"]).await["secret"].as_str().unwrap(),
        None,
    )
    .await;
    let b = pair(
        &s,
        grant(&s, &["read"]).await["secret"].as_str().unwrap(),
        None,
    )
    .await;
    let auth_a = bearer(&a.body["token"]);
    let r = http(
        s.port,
        "POST",
        "/api/auth/revoke-others",
        &[("authorization", &auth_a)],
        None,
    )
    .await;
    assert_eq!(r.body["revoked"], json!(1));
    let me = http(
        s.port,
        "GET",
        "/api/auth/session",
        &[("authorization", &auth_a)],
        None,
    )
    .await;
    assert_eq!(me.status, 200);
    let gone = http(
        s.port,
        "GET",
        "/api/auth/session",
        &[("authorization", &bearer(&b.body["token"]))],
        None,
    )
    .await;
    assert_eq!(gone.status, 401);
}

#[tokio::test]
async fn pairing_over_plain_http_from_elsewhere_is_refused_unless_allowed() {
    // The rule itself.
    let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
    assert!(
        transport_allowed(ip("127.0.0.1"), None, false),
        "this machine"
    );
    assert!(
        transport_allowed(ip("127.0.0.1"), Some("https"), false),
        "a TLS proxy on this machine"
    );
    assert!(
        !transport_allowed(ip("127.0.0.1"), Some("http"), false),
        "a proxy that saw plain http"
    );
    for device in ["192.168.1.77", "100.100.1.2"] {
        assert!(!transport_allowed(ip(device), None, false), "{device}");
        assert!(!transport_allowed(ip(device), Some("https"), false));
        assert!(transport_allowed(ip(device), None, true), "{device}");
    }
    assert!(
        !transport_allowed(ip("198.51.100.4"), None, false),
        "a public address over plain http"
    );
    assert!(
        !transport_allowed(ip("198.51.100.4"), Some("https"), false),
        "a header from a stranger proves nothing"
    );
    assert!(!transport_allowed(ip("192.168.1.77"), Some("http"), false));
    assert!(
        transport_allowed(ip("198.51.100.4"), None, true),
        "the owner allowed it"
    );
    assert!(transport_allowed(ip("127.0.0.1"), Some("http"), true));

    // And it is wired in: a forwarded `http` is refused until the owner opts in.
    let s = served().await;
    let g = grant(&s, &["read"]).await;
    let secret = g["secret"].as_str().unwrap();
    let body = json!({ "secret": secret });
    let refused = http(
        s.port,
        "POST",
        "/api/auth/pair",
        &[("x-forwarded-proto", "http")],
        Some(body.clone()),
    )
    .await;
    assert_eq!(refused.status, 403);
    s.ochre.set_allow_insecure(true).unwrap();
    let allowed = http(
        s.port,
        "POST",
        "/api/auth/pair",
        &[("x-forwarded-proto", "http")],
        Some(body),
    )
    .await;
    assert_eq!(allowed.status, 200, "the refusal did not spend the link");
    // Behind HTTPS the cookie is Secure.
    let g = grant(&s, &["read"]).await;
    let https = http(
        s.port,
        "POST",
        "/api/auth/pair",
        &[("x-forwarded-proto", "https")],
        Some(json!({ "secret": g["secret"] })),
    )
    .await;
    assert!(https.set_cookie.unwrap().contains("; Secure"));
}

#[tokio::test]
async fn wire_access_methods_need_the_admin_scope() {
    let s = served().await;
    let call = async |scopes: Scopes, method: &str, params: Value| {
        let (out, mut rx) = mpsc::channel(8);
        let mut session = Session::new(s.ochre.clone(), scopes, Some("s_me".into()), out);
        session
            .client_message(ClientMessage::Request {
                id: 1,
                method: method.into(),
                params,
                key: None,
            })
            .await;
        match rx.recv().await.unwrap() {
            ServerMessage::Response { result, error, .. } => (result, error),
            other => panic!("{other:?}"),
        }
    };
    let (_, error) = call(
        Scopes::only([Scope::Read, Scope::Operate, Scope::Files]),
        "access_list",
        Value::Null,
    )
    .await;
    assert_eq!(error.unwrap().code, "forbidden");
    let admin = Scopes::only([Scope::Admin, Scope::Read]);
    let (list, _) = call(admin.clone(), "access_list", Value::Null).await;
    assert!(list.unwrap()["sessions"].is_array());
    let (made, _) = call(
        admin.clone(),
        "access_create_grant",
        json!({ "scopes": ["read"] }),
    )
    .await;
    let made = made.unwrap();
    assert!(made["secret"].is_string());
    let (_, error) = call(
        admin.clone(),
        "access_create_grant",
        json!({ "scopes": ["operate"] }),
    )
    .await;
    assert_eq!(
        error.unwrap().code,
        "forbidden",
        "an admin cannot give what it lacks"
    );
    let (_, error) = call(
        admin.clone(),
        "access_revoke_grant",
        json!({ "id": made["id"] }),
    )
    .await;
    assert!(error.is_none());
    let (_, error) = call(admin, "access_revoke_session", json!({ "id": "s_none" })).await;
    assert_eq!(error.unwrap().code, "not-found");
}

#[tokio::test]
async fn the_owner_scope_is_held_by_the_owner_alone_and_cannot_be_handed_out() {
    let s = served().await;
    let call = async |scopes: Scopes, method: &str, params: Value| {
        let (out, mut rx) = mpsc::channel(8);
        let mut session = Session::new(s.ochre.clone(), scopes, Some("s_me".into()), out);
        session
            .client_message(ClientMessage::Request {
                id: 1,
                method: method.into(),
                params,
                key: None,
            })
            .await;
        match rx.recv().await.unwrap() {
            ServerMessage::Response { result, error, .. } => (result, error),
            other => panic!("{other:?}"),
        }
    };
    // Every other scope together does not reach the network methods.
    let everything_else = Scopes::only(ochre_wire::Scope::ALL);
    for (method, params) in [
        ("network_view", Value::Null),
        ("network_addresses", Value::Null),
        ("network_apply", json!({ "network_access": true })),
    ] {
        let (_, error) = call(everything_else.clone(), method, params.clone()).await;
        assert_eq!(error.unwrap().code, "forbidden", "{method}");
    }
    assert!(!s.ochre.reach().settings().network_access);
    let (view, error) = call(Scopes::owner(), "network_view", Value::Null).await;
    assert!(error.is_none());
    assert_eq!(view.unwrap()["settings"]["network_access"], false);
    let (_, error) = call(
        Scopes::owner(),
        "network_apply",
        json!({ "tailscale_port": 0 }),
    )
    .await;
    assert_eq!(error.unwrap().code, "invalid");
    // The owner cannot mint a link that carries it, and no name parses to it.
    let (_, error) = call(
        Scopes::owner(),
        "access_create_grant",
        json!({ "scopes": ["read", "owner"] }),
    )
    .await;
    assert_eq!(error.unwrap().code, "forbidden");
    assert!(ochre_wire::Scope::parse("owner").is_none());
    assert!(!ochre_wire::Scope::ALL.contains(&ochre_wire::Scope::Owner));
    assert!(
        !Scopes::owner()
            .without_owner()
            .allows(ochre_wire::Scope::Owner)
    );
}

struct Net {
    s: Served,
}

/// A host with its own listeners, as the owner starts it, and a fake adapter list that offers a
/// loopback address (the only one a test machine surely has): 127.0.0.2.
async fn served_net() -> Net {
    let s = served().await;
    let app = network_router(s.ochre.clone(), None);
    let tools = s.ochre.reach().tools().with_addresses(|| {
        vec![ochre_engine::reach::Candidate {
            ip: "127.0.0.2".parse().unwrap(),
            kind: ochre_engine::reach::AddrKind::Lan,
            iface: "test".into(),
        }]
    });
    s.ochre.reach().set_tools(tools);
    crate::network::start(&s.ochre, app);
    for _ in 0..200 {
        if s.ochre.reach().status().host_port != 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    Net { s }
}

async fn status_until(
    ochre: &ochre_engine::Ochre,
    ok: impl Fn(&ochre_engine::reach::ReachStatus) -> bool,
) -> ochre_engine::reach::ReachStatus {
    for _ in 0..200 {
        let status = ochre.reach().status();
        if ok(&status) {
            return status;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("status never settled: {:?}", ochre.reach().status());
}

async fn http_at(host: &str, port: u16, path: &str) -> Option<(u16, String)> {
    let url = format!("http://{host}:{port}{path}");
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(std::time::Duration::from_secs(3)))
            .build()
            .into();
        let mut r = agent.get(&url).call().ok()?;
        Some((r.status().as_u16(), r.body_mut().read_to_string().ok()?))
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn the_host_listens_on_loopback_always_and_on_the_network_only_when_asked() {
    let net = served_net().await;
    let reach = net.s.ochre.reach();
    let port = status_until(&net.s.ochre, |s| s.host_port != 0)
        .await
        .host_port;
    // Loopback answers as this Ochre, with its id, before any credential.
    let (code, body) = http_at("127.0.0.1", port, "/.well-known/ochre/environment")
        .await
        .unwrap();
    assert_eq!(code, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["home_id"],
        reach.home_id()
    );
    // Off: nothing on the other address, and the loopback port is remembered.
    assert!(
        http_at("127.0.0.2", port, "/.well-known/ochre/environment")
            .await
            .is_none()
    );
    assert_eq!(reach.settings().host_port, port);

    reach.change(|s| s.network_access = true).unwrap();
    let status = status_until(&net.s.ochre, |s| !s.listening.is_empty()).await;
    assert_eq!(status.listening[0].ip.to_string(), "127.0.0.2");
    let (code, _) = http_at("127.0.0.2", port, "/.well-known/ochre/environment")
        .await
        .unwrap();
    assert_eq!(code, 200);
    let routes = reach.routes();
    assert!(
        routes
            .iter()
            .any(|r| r.id == "lan:127.0.0.2" && r.url == format!("http://127.0.0.2:{port}/"))
    );
    // Plain HTTP: a link points there only once the owner allows that.
    assert!(reach.default_route().is_none());
    net.s.ochre.set_allow_insecure(true).unwrap();
    assert_eq!(reach.default_route().unwrap().id, "lan:127.0.0.2");
    // Not MCP, not the hooks: only the host routes are served here.
    let (code, _) = http_at("127.0.0.2", port, "/mcp").await.unwrap();
    assert_eq!(code, 404);
    // Credentials are still needed.
    let (code, _) = http_at("127.0.0.2", port, "/api/auth/session")
        .await
        .unwrap();
    assert_eq!(code, 401);

    // A connection held open is cut when Network access goes off, and the address stops answering.
    let mut held = tokio::net::TcpStream::connect(("127.0.0.2", port))
        .await
        .unwrap();
    reach.change(|s| s.network_access = false).unwrap();
    status_until(&net.s.ochre, |s| s.listening.is_empty()).await;
    let mut buf = [0u8; 8];
    let read = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        tokio::io::AsyncReadExt::read(&mut held, &mut buf),
    )
    .await
    .expect("the held connection ended");
    assert!(matches!(read, Ok(0) | Err(_)));
    assert!(
        http_at("127.0.0.2", port, "/.well-known/ochre/environment")
            .await
            .is_none()
    );
    assert!(
        http_at("127.0.0.1", port, "/.well-known/ochre/environment")
            .await
            .is_some(),
        "loopback stays"
    );
}

#[tokio::test]
async fn a_chosen_address_that_is_gone_is_reported() {
    let net = served_net().await;
    let reach = net.s.ochre.reach();
    reach
        .change(|s| {
            s.network_access = true;
            s.interface = Some("10.9.9.9".into());
        })
        .unwrap();
    let status = status_until(&net.s.ochre, |s| s.network_error.is_some()).await;
    assert_eq!(
        status.network_error,
        Some(ochre_engine::reach::NetworkProblem::AddressGone {
            address: "10.9.9.9".into()
        })
    );
    assert!(status.listening.is_empty());
}

#[tokio::test]
async fn network_settings_belong_to_the_owner_on_this_machine() {
    let net = served_net().await;
    let network = status_until(&net.s.ochre, |s| s.host_port != 0)
        .await
        .host_port;
    let s = &net.s;
    let port = s.port;
    assert_eq!(
        http(port, "GET", "/api/network", &[], None).await.status,
        401
    );
    // A paired device, even with every permission, does not change what the machine exposes.
    let g = grant(s, &["read", "operate", "files", "admin"]).await;
    let paired = pair(s, g["secret"].as_str().unwrap(), None).await;
    let token = bearer(&paired.body["token"]);
    let r = http(
        port,
        "POST",
        "/api/network",
        &[("authorization", &token)],
        Some(json!({"network_access": true})),
    )
    .await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    assert!(!net.s.ochre.reach().settings().network_access);
    // Nor does the owner's token, on the port the network reaches.
    let r = http(network, "GET", "/api/network", &[OWNER], None).await;
    assert_eq!(r.status, 401);
    // The owner can, on its own port.
    let r = http(
        port,
        "POST",
        "/api/network",
        &[OWNER],
        Some(json!({"network_access": true})),
    )
    .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["settings"]["network_access"], true);
    assert_eq!(r.body["status"]["listening"][0]["ip"], "127.0.0.2");
    assert!(
        r.body["routes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["kind"] == "lan")
    );
    // A named tunnel without a token is refused with the reason.
    let r = http(
        port,
        "POST",
        "/api/network",
        &[OWNER],
        Some(json!({"tunnel": {"mode": "named"}})),
    )
    .await;
    assert_eq!(r.status, 400);
    assert!(r.body["message"].as_str().unwrap().contains("token"));
    let r = http(port, "GET", "/api/network", &[OWNER], None).await;
    assert_eq!(r.body["has_tunnel_token"], false);
}

#[tokio::test]
async fn guessing_pairing_secrets_is_slowed_down_per_client() {
    let s = served().await;
    for _ in 0..crate::throttle::PER_CLIENT {
        let r = pair(&s, "not-a-secret", None).await;
        assert_eq!(r.status, 400, "{:?}", r.body);
    }
    let r = pair(&s, "not-a-secret", None).await;
    assert_eq!(r.status, 429, "{:?}", r.body);
    // Another client (as a proxy names it) is not held.
    let other = http(
        s.port,
        "POST",
        "/api/auth/pair",
        &[("cf-connecting-ip", "203.0.113.51")],
        Some(json!({"secret": "not-a-secret"})),
    )
    .await;
    assert_eq!(other.status, 400);
    // The right secret pairs all the same.
    let g = grant(&s, &["read"]).await;
    let other = http(
        s.port,
        "POST",
        "/api/auth/pair",
        &[("cf-connecting-ip", "203.0.113.50")],
        Some(json!({"secret": g["secret"]})),
    )
    .await;
    assert_eq!(other.status, 200, "{:?}", other.body);
}

#[tokio::test]
async fn a_named_tunnels_port_is_waited_for_and_not_left_to_another_program() {
    use ochre_engine::reach::{NetworkProblem, Tunnel};
    let s = served().await;
    let squatter = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let taken = squatter.local_addr().unwrap().port();
    let reach = s.ochre.reach();
    reach
        .change(|r| {
            r.host_port = taken;
            r.tunnel = Tunnel::Named { hostname: None };
        })
        .unwrap();
    crate::network::start(&s.ochre, network_router(s.ochre.clone(), None));
    let status = status_until(&s.ochre, |s| s.network_error.is_some()).await;
    assert_eq!(status.host_port, 0, "not listening elsewhere");
    let Some(NetworkProblem::Host { message }) = status.network_error else {
        panic!("{:?}", status.network_error);
    };
    assert!(message.contains(&taken.to_string()), "{message}");
    assert_eq!(reach.settings().host_port, taken, "still remembered");
    // The port is free again, and the next look (here a change) takes it.
    drop(squatter);
    reach.change(|r| r.tailscale_port = 8443).unwrap();
    let status = status_until(&s.ochre, |s| s.host_port != 0).await;
    assert_eq!((status.host_port, status.network_error), (taken, None));
}

#[tokio::test]
async fn without_a_named_tunnel_a_taken_port_is_replaced() {
    let s = served().await;
    let squatter = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let taken = squatter.local_addr().unwrap().port();
    s.ochre.reach().change(|r| r.host_port = taken).unwrap();
    crate::network::start(&s.ochre, network_router(s.ochre.clone(), None));
    let status = status_until(&s.ochre, |s| s.host_port != 0).await;
    assert_ne!(status.host_port, taken);
}

#[tokio::test]
async fn a_page_learns_whose_ticket_it_holds_and_can_sign_itself_out() {
    let s = served().await;
    let g = grant(&s, &["read"]).await;
    let paired = pair(&s, g["secret"].as_str().unwrap(), None).await;
    let cookie = paired.set_cookie.unwrap();
    let cookie = ("cookie", cookie.split(';').next().unwrap());
    let key = ("x-ochre-page", paired.body["page_key"].as_str().unwrap());
    let page = [cookie, key];
    let who = http(s.port, "GET", "/api/auth/session", &page, None).await;
    let ticket = http(s.port, "POST", "/api/ws-ticket", &page, None).await;
    for answer in [&who.body, &ticket.body] {
        assert_eq!(answer["home_id"], s.ochre.reach().home_id());
        assert_eq!(answer["session_id"], paired.body["session"]["id"]);
    }
    // Another port's page holds the cookie too, but not the key: it cannot end the session.
    http(s.port, "POST", "/api/auth/sign-out", &[cookie], None).await;
    let still = http(s.port, "GET", "/api/auth/session", &page, None).await;
    assert_eq!(still.status, 200);
    let out = http(s.port, "POST", "/api/auth/sign-out", &page, None).await;
    assert_eq!(out.status, 200);
    let gone = out.set_cookie.unwrap();
    assert!(gone.starts_with("ochre_session=;") && gone.contains("Max-Age=0"));
    let after = http(s.port, "GET", "/api/auth/session", &page, None).await;
    assert_eq!(after.status, 401);
    // Signing out twice, or with no session at all, still takes the cookie back.
    let again = http(s.port, "POST", "/api/auth/sign-out", &[], None).await;
    assert!(again.status == 200 && again.set_cookie.is_some());
    // The owner's own token is not a session to end.
    http(s.port, "POST", "/api/auth/sign-out", &[OWNER], None).await;
    let owner = http(s.port, "GET", "/api/auth/session", &[OWNER], None).await;
    assert_eq!(owner.status, 200);
}

#[tokio::test]
async fn the_pairing_page_drops_what_the_app_kept_before_it_pairs() {
    let page = include_str!("pair.js");
    let dropped = page.find("removeItem(\"ochre-cache\")").unwrap();
    assert!(dropped < page.find("\"/api/auth/pair\"").unwrap());
}
