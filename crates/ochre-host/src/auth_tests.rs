#![expect(clippy::unwrap_used, reason = "tests")]

use crate::{Scopes, Session, pairing_allowed, router};
use futures_util::StreamExt;
use ochre_engine::{Config, Ochre};
use ochre_wire::{ClientMessage, Scope, ServerMessage};
use serde_json::{Value, json};
use tokio::sync::mpsc;

struct Served {
    _home: tempfile::TempDir,
    ochre: Ochre,
    port: u16,
}

async fn served() -> Served {
    let home = tempfile::tempdir().unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(home.path().join("no-such-claude")),
        opencode_binary: Some(home.path().join("no-such-opencode")),
        gh_binary: Some(home.path().join("no-such-gh")),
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
    let r = pair(&s, g["secret"].as_str().unwrap(), None).await;
    assert_eq!(r.status, 200);
    let cookie = r.set_cookie.unwrap();
    assert!(
        cookie.starts_with("ochre_session=ochs_")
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
    let by_cookie = format!("ochre_session={}", token.as_str().unwrap());
    let me = http(
        s.port,
        "GET",
        "/api/auth/session",
        &[("cookie", &by_cookie)],
        None,
    )
    .await;
    assert_eq!(me.body["scopes"], json!(["read", "operate"]));
    let t = http(
        s.port,
        "POST",
        "/api/ws-ticket",
        &[("cookie", &by_cookie)],
        None,
    )
    .await;
    assert_eq!(t.status, 200);
    assert!(t.body["ticket"].is_string());
    // The owner's token is the owner, with every scope.
    let owner = http(s.port, "GET", "/api/auth/session", &[OWNER], None).await;
    assert_eq!(owner.body["owner"], json!(true));
    assert_eq!(owner.body["scopes"].as_array().unwrap().len(), 4);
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
    assert!(pairing_allowed(true, None, false), "this machine");
    assert!(
        pairing_allowed(true, Some("https"), false),
        "a TLS proxy on this machine"
    );
    assert!(
        !pairing_allowed(true, Some("http"), false),
        "a proxy that saw plain http"
    );
    assert!(
        !pairing_allowed(false, None, false),
        "another machine over plain http"
    );
    assert!(
        !pairing_allowed(false, Some("https"), false),
        "a header from a stranger proves nothing"
    );
    assert!(pairing_allowed(false, None, true), "the owner allowed it");
    assert!(pairing_allowed(true, Some("http"), true));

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
    s.ochre.access().set_allow_insecure_pairing(true);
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
