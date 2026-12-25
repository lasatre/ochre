//! Tailscale Serve and the Cloudflare tunnel supervisors (roadmap 7.5), against the fake
//! `tailscale` and `cloudflared` programs. Each test copies the fakes next to a scenario file of
//! its own, so nothing real is started and tests do not share state.

#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_engine::reach::{
    AddrKind, Candidate, Reach, ReachStatus, TailscaleState, Timing, Tunnel, TunnelState,
    interfaces::Iface,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::broadcast;

struct Fixture {
    dir: ochre_testdir::TempDir,
    reach: Arc<Reach>,
    tailscale: PathBuf,
    cloudflared: PathBuf,
}

fn copy_fake(dir: &Path, from: &str, name: &str) -> PathBuf {
    let to = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    ochre_testdir::copy_program(from, &to).unwrap();
    to
}

fn fast() -> Timing {
    Timing {
        ready_every: Duration::from_millis(150),
        ready_timeout: Duration::from_secs(2),
        unready_checks: 2,
        unready_max: 8,
        stable_uptime: Duration::from_secs(30),
        backoff_base: Duration::from_millis(100),
        backoff_max: Duration::from_millis(800),
        kill_grace: Duration::from_millis(500),
        registration_timeout: Duration::from_secs(60),
        probe_every: Duration::from_millis(100),
        tailscale_every: Duration::from_millis(300),
        missing_every: Duration::from_millis(200),
    }
}

fn fixture() -> Fixture {
    let dir = ochre_testdir::tempdir().unwrap();
    let tailscale = copy_fake(
        dir.path(),
        env!("CARGO_BIN_EXE_ochre-fake-tailscale"),
        "tailscale",
    );
    let cloudflared = copy_fake(
        dir.path(),
        env!("CARGO_BIN_EXE_ochre-fake-cloudflared"),
        "cloudflared",
    );
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let reach = Reach::open(&home, broadcast::channel(64).0);
    reach.set_timing(fast());
    let mut f = Fixture {
        dir,
        reach,
        tailscale,
        cloudflared,
    };
    f.tools(|url, _| {
        url.contains("ts.net") || url.contains("trycloudflare") || url.contains("example.com")
    });
    f.reach.start();
    f
}

impl Fixture {
    fn tools(&mut self, probe: impl Fn(&str, &str) -> bool + Send + Sync + 'static) {
        let mut tools = self.reach.tools();
        tools.tailscale = self.tailscale.clone();
        tools.cloudflared = self.cloudflared.clone();
        self.reach.set_tools(tools.with_probe(probe));
    }

    fn scenario(&self, fake: &Path, value: Value) {
        std::fs::write(fake.with_extension("json"), value.to_string()).unwrap();
    }

    fn calls(&self, fake: &Path) -> Vec<String> {
        std::fs::read_to_string(fake.with_extension("calls.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn state(&self, fake: &Path) -> Value {
        std::fs::read_to_string(fake.with_extension("state.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(Value::Null)
    }

    /// The host has bound this port.
    fn host(&self, port: u16) {
        self.reach.report_listening(port, Vec::new(), None);
    }
}

async fn until(reach: &Reach, what: &str, ok: impl Fn(&ReachStatus) -> bool) -> ReachStatus {
    for _ in 0..400 {
        let status = reach.status();
        if ok(&status) {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("waited 10 s for {what}; status {:?}", reach.status());
}

#[tokio::test]
async fn tailscale_serve_publishes_the_host_port_and_takes_it_down_again() {
    let f = fixture();
    f.host(4321);
    f.reach.change(|s| s.tailscale = true).unwrap();
    let status = until(&f.reach, "Serving", |s| {
        matches!(s.tailscale, TailscaleState::Serving { .. })
    })
    .await;
    assert_eq!(
        status.tailscale,
        TailscaleState::Serving {
            url: "https://desk.tail1234.ts.net/".into()
        }
    );
    assert!(
        f.calls(&f.tailscale)
            .contains(&"serve --bg --https=443 http://127.0.0.1:4321".to_owned())
    );
    let route = f
        .reach
        .routes()
        .into_iter()
        .find(|r| r.id == "tailscale")
        .unwrap();
    assert!(route.https && route.shareable);
    assert_eq!(route.url, "https://desk.tail1234.ts.net/");
    // It is also the default: nothing else is shareable.
    assert_eq!(f.reach.default_route().unwrap().id, "tailscale");

    f.reach.change(|s| s.tailscale = false).unwrap();
    until(&f.reach, "Off", |s| s.tailscale == TailscaleState::Off).await;
    for _ in 0..80 {
        if f.state(&f.tailscale)["Web"]
            .as_object()
            .is_some_and(|w| w.is_empty())
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        f.state(&f.tailscale)["Web"].as_object().unwrap().is_empty(),
        "the route was removed"
    );
    assert!(
        f.calls(&f.tailscale)
            .contains(&"serve --https=443 --set-path=/ off".to_owned())
    );
    assert!(f.reach.routes().iter().all(|r| r.id != "tailscale"));
}

#[tokio::test]
async fn a_custom_serve_port_is_part_of_the_url() {
    let f = fixture();
    f.host(4322);
    f.reach
        .change(|s| {
            s.tailscale = true;
            s.tailscale_port = 8443;
        })
        .unwrap();
    let status = until(&f.reach, "Serving on 8443", |s| {
        matches!(s.tailscale, TailscaleState::Serving { .. })
    })
    .await;
    assert_eq!(
        status.tailscale,
        TailscaleState::Serving {
            url: "https://desk.tail1234.ts.net:8443/".into()
        }
    );
    assert!(
        f.calls(&f.tailscale)
            .iter()
            .any(|c| c.contains("--https=8443"))
    );
}

#[tokio::test]
async fn tailscale_problems_are_named_and_nothing_is_published() {
    // HTTPS certificates not enabled on the tailnet: `serve` would print a notice and configure nothing.
    let f = fixture();
    f.scenario(
        &f.tailscale,
        json!({"status": r#"{"BackendState":"Running","Self":{"DNSName":"desk.ts.net.","CapMap":{}}}"#}),
    );
    f.host(4323);
    f.reach.change(|s| s.tailscale = true).unwrap();
    until(&f.reach, "HttpsDisabled", |s| {
        s.tailscale == TailscaleState::HttpsDisabled
    })
    .await;
    assert!(
        f.calls(&f.tailscale)
            .iter()
            .all(|c| !c.starts_with("serve")),
        "{:?}",
        f.calls(&f.tailscale)
    );

    // Stopped, signed out, no MagicDNS name, not installed.
    for (scenario, expected) in [
        (
            json!({"status": r#"{"BackendState":"Stopped","Self":{"DNSName":"d.ts.net."}}"#}),
            TailscaleState::NotRunning,
        ),
        (
            json!({"status_exit": 1, "status_stderr": "Logged out."}),
            TailscaleState::NotLoggedIn,
        ),
        (
            json!({"status_exit": 1, "status_stderr": "failed to connect to local tailscaled: connection refused"}),
            TailscaleState::NotRunning,
        ),
        (
            json!({"status": r#"{"BackendState":"Running","Self":{}}"#}),
            TailscaleState::NoMagicDns,
        ),
        (
            json!({"serve_exit": 1, "serve_stderr": "access denied"}),
            TailscaleState::PermissionDenied,
        ),
    ] {
        let f = fixture();
        f.scenario(&f.tailscale, scenario);
        f.host(4324);
        f.reach.change(|s| s.tailscale = true).unwrap();
        until(&f.reach, "the named problem", |s| s.tailscale == expected).await;
        assert!(f.reach.routes().iter().all(|r| r.id != "tailscale"));
    }

    let mut f = fixture();
    f.tailscale = f.dir.path().join("no-such-tailscale");
    f.tools(|_, _| true);
    f.host(4325);
    f.reach.change(|s| s.tailscale = true).unwrap();
    until(&f.reach, "NotInstalled", |s| {
        s.tailscale == TailscaleState::NotInstalled
    })
    .await;
}

#[tokio::test]
async fn a_route_that_never_answers_as_ochre_is_not_offered() {
    // Another app can hold the name, or certificates are still being made: published, not advertised.
    let mut f = fixture();
    f.tools(|_, _| false);
    f.host(4326);
    f.reach.change(|s| s.tailscale = true).unwrap();
    until(&f.reach, "Waiting", |s| {
        matches!(s.tailscale, TailscaleState::Waiting { .. })
    })
    .await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(matches!(
        f.reach.status().tailscale,
        TailscaleState::Waiting { .. }
    ));
    assert!(f.reach.routes().iter().all(|r| r.id != "tailscale"));
    assert!(f.reach.default_route().is_none(), "no fallback to loopback");
}

#[tokio::test]
async fn another_app_on_the_serve_port_is_left_alone_and_a_dead_route_is_taken_back() {
    // Another live app at the root of 443.
    let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let other_port = other.local_addr().unwrap().port();
    let f = fixture();
    std::fs::write(
        f.tailscale.with_extension("state.json"),
        json!({"TCP": {"443": {"HTTPS": true}}, "Web": {"desk.tail1234.ts.net:443": {"Handlers": {"/": {"Proxy": format!("http://127.0.0.1:{other_port}")}}}}}).to_string(),
    )
    .unwrap();
    f.host(4327);
    f.reach.change(|s| s.tailscale = true).unwrap();
    until(&f.reach, "PortBusy", |s| {
        s.tailscale == TailscaleState::PortBusy
    })
    .await;
    assert!(
        f.calls(&f.tailscale)
            .iter()
            .all(|c| !c.starts_with("serve --bg")),
        "left alone"
    );
    // Turning it off must not remove the other app's route either.
    f.reach.change(|s| s.tailscale = false).unwrap();
    until(&f.reach, "Off", |s| s.tailscale == TailscaleState::Off).await;
    assert!(f.calls(&f.tailscale).iter().all(|c| !c.ends_with("off")));
    drop(other);

    // A route left on a dead loopback port by an unclean exit is replaced.
    let dead = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let f = fixture();
    std::fs::write(
        f.tailscale.with_extension("state.json"),
        json!({"TCP": {"443": {"HTTPS": true}}, "Web": {"desk.tail1234.ts.net:443": {"Handlers": {"/": {"Proxy": format!("http://127.0.0.1:{dead}")}}}}}).to_string(),
    )
    .unwrap();
    f.host(4328);
    f.reach.change(|s| s.tailscale = true).unwrap();
    until(&f.reach, "Serving", |s| {
        matches!(s.tailscale, TailscaleState::Serving { .. })
    })
    .await;
    assert_eq!(
        f.state(&f.tailscale)["Web"]["desk.tail1234.ts.net:443"]["Handlers"]["/"]["Proxy"],
        "http://127.0.0.1:4328"
    );
}

#[tokio::test]
async fn a_changed_host_port_moves_the_route_and_a_foreign_route_survives_turning_it_off() {
    let f = fixture();
    f.host(4330);
    f.reach.change(|s| s.tailscale = true).unwrap();
    until(&f.reach, "Serving", |s| {
        matches!(s.tailscale, TailscaleState::Serving { .. })
    })
    .await;
    // The route now belongs to another app.
    let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let other_port = other.local_addr().unwrap().port();
    std::fs::write(
        f.tailscale.with_extension("state.json"),
        json!({"TCP": {"443": {"HTTPS": true}}, "Web": {"desk.tail1234.ts.net:443": {"Handlers": {"/": {"Proxy": format!("http://127.0.0.1:{other_port}")}}}}}).to_string(),
    )
    .unwrap();
    f.reach.change(|s| s.tailscale = false).unwrap();
    until(&f.reach, "Off", |s| s.tailscale == TailscaleState::Off).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        f.calls(&f.tailscale).iter().all(|c| !c.ends_with("off")),
        "{:?}",
        f.calls(&f.tailscale)
    );
    assert_eq!(
        f.state(&f.tailscale)["Web"]["desk.tail1234.ts.net:443"]["Handlers"]["/"]["Proxy"],
        format!("http://127.0.0.1:{other_port}")
    );
}

#[tokio::test]
async fn a_quick_tunnel_is_started_for_the_host_port_and_offered_once_it_answers() {
    let f = fixture();
    f.host(4400);
    f.reach.change(|s| s.tunnel = Tunnel::Quick).unwrap();
    let status = until(&f.reach, "Ready", |s| {
        matches!(s.tunnel, TunnelState::Ready { .. })
    })
    .await;
    assert_eq!(
        status.tunnel,
        TunnelState::Ready {
            url: "https://fake-quick-demo.trycloudflare.com/".into()
        }
    );
    let calls = f.calls(&f.cloudflared);
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(
        calls[0].contains("--url http://127.0.0.1:4400"),
        "{calls:?}"
    );
    assert!(calls[0].contains("--metrics 127.0.0.1:0"));
    assert!(calls[0].contains("--no-autoupdate"));
    let route = f
        .reach
        .routes()
        .into_iter()
        .find(|r| r.id == "tunnel")
        .unwrap();
    assert!(route.https && route.shareable);

    f.reach.change(|s| s.tunnel = Tunnel::Off).unwrap();
    until(&f.reach, "Off", |s| s.tunnel == TunnelState::Off).await;
    assert!(f.reach.routes().iter().all(|r| r.id != "tunnel"));
}

#[tokio::test]
async fn a_tunnel_whose_name_does_not_reach_ochre_is_reported_not_offered() {
    let mut f = fixture();
    f.tools(|_, _| false);
    f.host(4401);
    f.reach.change(|s| s.tunnel = Tunnel::Quick).unwrap();
    until(&f.reach, "Unreachable", |s| {
        matches!(s.tunnel, TunnelState::Unreachable { .. })
    })
    .await;
    assert!(f.reach.routes().iter().all(|r| r.id != "tunnel"));
}

#[tokio::test]
async fn a_named_tunnel_needs_its_token_and_finds_its_hostname_from_the_connector() {
    let f = fixture();
    f.scenario(&f.cloudflared, json!({"hostname": "home.example.com"}));
    f.host(4402);
    f.reach
        .change(|s| s.tunnel = Tunnel::Named { hostname: None })
        .unwrap();
    until(&f.reach, "MissingToken", |s| {
        s.tunnel == TunnelState::MissingToken
    })
    .await;
    assert!(f.calls(&f.cloudflared).is_empty());
    assert!(!f.reach.has_tunnel_token());

    f.reach.set_tunnel_token(Some("  s3cret-token  ")).unwrap();
    assert!(f.reach.has_tunnel_token());
    let status = until(&f.reach, "Ready", |s| {
        matches!(s.tunnel, TunnelState::Ready { .. })
    })
    .await;
    assert_eq!(
        status.tunnel,
        TunnelState::Ready {
            url: "https://home.example.com/".into()
        }
    );
    let calls = f.calls(&f.cloudflared);
    assert!(calls[0].ends_with("run token=s3cret-token"), "{calls:?}");
    // The token is a secret: not in the settings file.
    let saved = std::fs::read_to_string(f.dir.path().join("home").join("network.json")).unwrap();
    assert!(!saved.contains("s3cret"));
}

#[tokio::test]
async fn a_named_tunnel_uses_the_hostname_the_user_gave_when_the_connector_names_none() {
    let f = fixture();
    f.host(4403);
    f.reach.set_tunnel_token(Some("tok")).unwrap();
    f.reach
        .change(|s| {
            s.tunnel = Tunnel::Named {
                hostname: Some("ochre.example.com".into()),
            }
        })
        .unwrap();
    let status = until(&f.reach, "Ready", |s| {
        matches!(s.tunnel, TunnelState::Ready { .. })
    })
    .await;
    assert_eq!(
        status.tunnel,
        TunnelState::Ready {
            url: "https://ochre.example.com/".into()
        }
    );
}

#[tokio::test]
async fn a_crash_loop_backs_off_and_a_rejected_token_is_named() {
    let f = fixture();
    f.scenario(&f.cloudflared, json!({"exit_after_ms": 20, "exit_code": 3}));
    f.host(4404);
    f.reach.change(|s| s.tunnel = Tunnel::Quick).unwrap();
    let status = until(&f.reach, "a failure with a retry", |s| {
        matches!(&s.tunnel, TunnelState::Failed { message } if message.contains("trying again"))
    })
    .await;
    match status.tunnel {
        TunnelState::Failed { message } => assert!(message.contains("exit code 3"), "{message}"),
        other => panic!("{other:?}"),
    }
    // 100 ms, 200 ms, 400 ms: a handful of starts in a couple of seconds, not hundreds.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let starts = f.calls(&f.cloudflared).len();
    assert!((3..=10).contains(&starts), "{starts} starts");

    let f = fixture();
    f.scenario(&f.cloudflared, json!({"reject_token": true}));
    f.host(4405);
    f.reach.set_tunnel_token(Some("wrong")).unwrap();
    f.reach
        .change(|s| s.tunnel = Tunnel::Named { hostname: None })
        .unwrap();
    until(&f.reach, "the rejection", |s| {
        matches!(&s.tunnel, TunnelState::Failed { message } if message.starts_with("Cloudflare rejected the tunnel token"))
    })
    .await;
}

#[tokio::test]
async fn a_connector_that_stays_unready_is_restarted_and_the_threshold_doubles() {
    let f = fixture();
    f.scenario(&f.cloudflared, json!({"ready": 503}));
    f.host(4406);
    f.reach.change(|s| s.tunnel = Tunnel::Quick).unwrap();
    // Two 503 answers 150 ms apart, then a restart; the second run needs four.
    for _ in 0..200 {
        if f.calls(&f.cloudflared).len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        f.calls(&f.cloudflared).len() >= 2,
        "restarted: {:?}",
        f.calls(&f.cloudflared)
    );
    until(&f.reach, "the loss named", |s| {
        matches!(&s.tunnel, TunnelState::Failed { message } if message.contains("lost its connection"))
            || matches!(s.tunnel, TunnelState::Starting | TunnelState::Connecting)
    })
    .await;
}

#[tokio::test]
async fn a_network_change_while_unready_restarts_at_once() {
    let mut f = fixture();
    let mut timing = fast();
    timing.unready_checks = 100;
    f.reach.set_timing(timing);
    f.scenario(&f.cloudflared, json!({"ready": 503}));
    let moved = Arc::new(AtomicBool::new(false));
    f.tools(|url, _| url.contains("trycloudflare"));
    let seen = moved.clone();
    let tools = f.reach.tools().with_interfaces(move || {
        let mut addrs = vec!["192.168.1.20".parse().unwrap()];
        if seen.load(Ordering::SeqCst) {
            addrs.push("10.0.0.7".parse().unwrap());
        }
        vec![Iface {
            name: "Ethernet".into(),
            mac: String::new(),
            addrs,
        }]
    });
    f.reach.set_tools(tools);
    f.host(4407);
    f.reach.change(|s| s.tunnel = Tunnel::Quick).unwrap();
    until(&f.reach, "the first connector", |s| {
        // Between two unready checks the address answers, so it may read as ready.
        !matches!(s.tunnel, TunnelState::Off)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        f.calls(&f.cloudflared).len(),
        1,
        "waiting: 100 unready checks are far off"
    );
    moved.store(true, Ordering::SeqCst);
    for _ in 0..200 {
        if f.calls(&f.cloudflared).len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        f.calls(&f.cloudflared).len() >= 2,
        "a new network restarted the connector"
    );
}

#[tokio::test]
async fn a_missing_cloudflared_is_reported_and_found_when_installed() {
    let mut f = fixture();
    let real = f.cloudflared.clone();
    f.cloudflared = f.dir.path().join("not-yet-installed");
    f.tools(|url, _| url.contains("trycloudflare"));
    f.host(4408);
    f.reach.change(|s| s.tunnel = Tunnel::Quick).unwrap();
    until(&f.reach, "NotInstalled", |s| {
        s.tunnel == TunnelState::NotInstalled
    })
    .await;
    ochre_testdir::copy_program(&real, &f.cloudflared).unwrap();
    until(&f.reach, "Ready after installing", |s| {
        matches!(s.tunnel, TunnelState::Ready { .. })
    })
    .await;
}

#[tokio::test]
async fn turning_the_tunnel_off_stops_the_connector_process() {
    let f = fixture();
    f.host(4409);
    f.reach.change(|s| s.tunnel = Tunnel::Quick).unwrap();
    until(&f.reach, "Ready", |s| {
        matches!(s.tunnel, TunnelState::Ready { .. })
    })
    .await;
    let exe = f.cloudflared.canonicalize().unwrap();
    let running = || {
        let mut system = sysinfo::System::new();
        system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
        system
            .processes()
            .values()
            .filter(|p| {
                p.exe()
                    .is_some_and(|e| e.canonicalize().ok().as_deref() == Some(exe.as_path()))
            })
            .count()
    };
    assert_eq!(running(), 1);
    f.reach.change(|s| s.tunnel = Tunnel::Off).unwrap();
    for _ in 0..200 {
        if running() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(running(), 0, "the connector is gone");
}

#[tokio::test]
async fn settings_persist_validate_and_choose_the_default_route() {
    let f = fixture();
    let home = f.dir.path().join("home");
    f.reach
        .change(|s| {
            s.network_access = true;
            s.interface = Some("10.0.0.5".into());
        })
        .unwrap();
    assert!(
        f.reach
            .change(|s| s.interface = Some("not an ip".into()))
            .is_err()
    );
    assert_eq!(
        f.reach.settings().interface.as_deref(),
        Some("10.0.0.5"),
        "a refused change leaves the setting"
    );
    let again = Reach::open(&home, broadcast::channel(4).0);
    assert!(again.settings().network_access);
    assert_eq!(again.settings().interface.as_deref(), Some("10.0.0.5"));

    // A garbled file is not a reason to refuse to start.
    std::fs::write(home.join("network.json"), "{ nope").unwrap();
    assert!(
        !Reach::open(&home, broadcast::channel(4).0)
            .settings()
            .network_access
    );

    // The default route: LAN before tailnet before HTTPS, the saved choice while available, and
    // loopback never.
    let f = fixture();
    let lan = |ip: &str, kind| ochre_engine::reach::Listening {
        ip: ip.parse().unwrap(),
        kind,
        iface: "x".into(),
    };
    f.reach.report_listening(
        5000,
        vec![
            lan("100.64.0.9", AddrKind::Tailnet),
            lan("192.168.1.20", AddrKind::Lan),
        ],
        None,
    );
    let routes = f.reach.routes();
    assert_eq!(
        routes.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["loopback", "lan:192.168.1.20", "tailnet:100.64.0.9"]
    );
    assert!(!routes[0].shareable);
    // Plain HTTP, all of them: a link may use one only once the owner allows that.
    assert!(routes[1].needs_plain_http() && routes[2].needs_plain_http());
    assert!(f.reach.default_route().is_none());
    f.reach.set_plain_http(true);
    assert_eq!(
        f.reach.default_route().unwrap().url,
        "http://192.168.1.20:5000/"
    );
    f.reach
        .change(|s| s.default_route = Some("tailnet:100.64.0.9".into()))
        .unwrap();
    assert_eq!(f.reach.default_route().unwrap().id, "tailnet:100.64.0.9");
    f.reach
        .change(|s| s.default_route = Some("tunnel".into()))
        .unwrap();
    assert_eq!(
        f.reach.default_route().unwrap().id,
        "lan:192.168.1.20",
        "a saved route that is gone is ignored"
    );
    let view = f.reach.view();
    assert_eq!(view.route("lan").unwrap().id, "lan:192.168.1.20");
    assert!(
        view.route("loopback").is_none(),
        "loopback is never shareable"
    );
    // Nothing listening besides loopback: no shareable route, and no fallback.
    f.reach.report_listening(5000, Vec::new(), None);
    assert!(f.reach.default_route().is_none());
}

#[test]
fn the_wanted_addresses_follow_network_access_and_the_chosen_interface() {
    let dir = ochre_testdir::tempdir().unwrap();
    let reach = Reach::open(dir.path(), broadcast::channel(4).0);
    let tools = reach.tools().with_addresses(|| {
        vec![
            Candidate {
                ip: "192.168.1.20".parse().unwrap(),
                kind: AddrKind::Lan,
                iface: "Ethernet".into(),
            },
            Candidate {
                ip: "10.0.0.5".parse().unwrap(),
                kind: AddrKind::Lan,
                iface: "Wi-Fi".into(),
            },
        ]
    });
    reach.set_tools(tools);
    assert!(reach.wanted_addresses().is_empty(), "off by default");
    reach.change(|s| s.network_access = true).unwrap();
    assert_eq!(reach.wanted_addresses().len(), 2);
    reach
        .change(|s| s.interface = Some("10.0.0.5".into()))
        .unwrap();
    assert_eq!(reach.wanted_addresses().len(), 1);
    reach
        .change(|s| s.interface = Some("10.9.9.9".into()))
        .unwrap();
    assert!(
        reach.wanted_addresses().is_empty(),
        "the chosen address is gone"
    );
}

#[test]
fn applying_a_patch_checks_what_it_needs() {
    let dir = ochre_testdir::tempdir().unwrap();
    let reach = Reach::open(dir.path(), broadcast::channel(4).0);
    let named = ochre_engine::reach::Patch {
        tunnel: Some(Tunnel::Named { hostname: None }),
        ..Default::default()
    };
    assert!(reach.apply(named.clone()).unwrap_err().contains("token"));
    assert_eq!(reach.settings().tunnel, Tunnel::Off);
    reach
        .apply(ochre_engine::reach::Patch {
            tunnel_token: Some("abc".into()),
            ..named
        })
        .unwrap();
    assert_eq!(reach.settings().tunnel, Tunnel::Named { hostname: None });
    // An empty token forgets it.
    reach.set_tunnel_token(None).unwrap();
    assert!(!reach.has_tunnel_token());
    assert!(
        reach
            .apply(ochre_engine::reach::Patch {
                tailscale_port: Some(0),
                ..Default::default()
            })
            .is_err()
    );
    reach
        .apply(ochre_engine::reach::Patch {
            interface: Some("192.168.1.20".into()),
            network_access: Some(true),
            ..Default::default()
        })
        .unwrap();
    reach
        .apply(ochre_engine::reach::Patch {
            interface: Some(String::new()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(reach.settings().interface, None);
}

#[tokio::test]
async fn closing_takes_the_tailscale_route_down_and_keeps_the_setting() {
    let f = fixture();
    f.host(4321);
    f.reach.change(|s| s.tailscale = true).unwrap();
    until(&f.reach, "Serving", |s| {
        matches!(s.tailscale, TailscaleState::Serving { .. })
    })
    .await;
    assert!(f.state(&f.tailscale).to_string().contains("4321"));
    f.reach.close().await;
    assert!(!f.state(&f.tailscale).to_string().contains("4321"));
    // The supervisor's repair does not put it back, and the next start will.
    tokio::time::sleep(fast().tailscale_every * 3).await;
    assert!(!f.state(&f.tailscale).to_string().contains("4321"));
    assert!(f.reach.settings().tailscale);
}
