#![expect(clippy::unwrap_used, reason = "tests")]
use super::*;
use serde_json::json;
use std::io::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering as Order};

const HOUR: i64 = 60 * 60 * 1000;
const MINUTE: i64 = 60 * 1000;

fn manifest(updated_at: &str, slug: &str) -> Value {
    json!({
        "version": 1,
        "updatedAt": updated_at,
        "currentModels": { "claudeAgent": [slug] },
        "providers": { "claudeAgent": {
            "defaults": { "chat": slug },
            "profiles": { "p": {
                "capabilities": { "optionDescriptors": [
                    { "id": "effort", "label": "Reasoning", "type": "select", "options": [
                        { "id": "low", "label": "Low" },
                        { "id": "extreme", "label": "Extreme", "isDefault": true } ] } ] },
                "adapter": { "claudeCode": { "effortMap": { "extreme": "high" } } } } },
            "models": [ { "slug": slug, "name": "Remote", "status": "current", "profile": "p",
                "aliases": ["remote"] } ]
        } }
    })
}

/// Changes the first (Claude) model or another part of a good file, and decodes it.
fn with(path: &str, value: Value) -> Result<Manifest, String> {
    let mut json = manifest("2099-01-01T00:00:00Z", "remote-1");
    *json.pointer_mut(path).unwrap() = value;
    decode(&json)
}

#[test]
fn the_built_in_manifest_decodes() {
    let m = bundled();
    assert!(m.updated_at > 0);
    assert!(m.claude().models.len() > 5);
    assert!(m.claude().find(&m.claude().default).is_some());
    assert!(
        m.catalog(ProviderKind::Codex)
            .is_some_and(|c| c.models.iter().any(|m| m.legacy))
    );
    assert!(m.catalog(ProviderKind::Antigravity).is_some());
}

#[test]
fn fields_from_a_later_t3_are_ignored_and_values_it_added_refuse_the_file() {
    let mut json = manifest("2099-01-01T00:00:00Z", "remote-1");
    json["somethingNew"] = json!({ "a": [1] });
    json["compatibility"] = json!("another shape");
    json["providers"]["claudeAgent"]["models"][0]["price"] = json!(3);
    json["providers"]["claudeAgent"]["profiles"]["p"]["adapter"]["claudeCode"]["later"] = json!(1);
    json["providers"]["claudeAgent"]["profiles"]["p"]["capabilities"]["optionDescriptors"][0]["hint"] =
        json!("x");
    json["providers"]["nextAgent"] = json!({ "profiles": {}, "models": [] });
    let read = decode(&json).unwrap();
    assert_eq!(
        read.claude(),
        decode(&manifest("2099-01-01T00:00:00Z", "remote-1"))
            .unwrap()
            .claude()
    );

    let model = "/providers/claudeAgent/models/0";
    let option = "/providers/claudeAgent/profiles/p/capabilities/optionDescriptors/0";
    assert!(with("/version", json!(2)).is_err());
    assert!(with(&format!("{model}/status"), json!("preview")).is_err());
    assert!(with(&format!("{option}/type"), json!("slider")).is_err());
}

#[test]
fn a_file_that_contradicts_itself_is_refused() {
    let claude = "/providers/claudeAgent";
    let effort = format!("{claude}/profiles/p/adapter/claudeCode/effortMap/extreme");
    assert!(with(&effort, json!(123)).is_err());
    assert!(with(&format!("{claude}/profiles"), json!({})).is_err());
    assert!(with(&format!("{claude}/defaults/chat"), json!("absent")).is_err());
    assert!(with(&format!("{claude}/models"), json!([])).is_err());
    let model = manifest("", "remote-1")["providers"]["claudeAgent"]["models"][0].clone();
    assert!(with(&format!("{claude}/models"), json!([model, model])).is_err());
    let versions = |range: Value| {
        let mut m = model.clone();
        m["adapter"] = json!({ "claudeCode": range });
        with(&format!("{claude}/models/0"), m)
    };
    assert!(versions(json!({ "minVersion": "2.x" })).is_err());
    assert!(versions(json!({ "maxVersionExclusive": "2.x" })).is_err());
    assert!(versions(json!({ "minVersion": "2.2", "maxVersionExclusive": "2.1" })).is_err());
    assert!(versions(json!({ "minVersion": "2.1", "maxVersionExclusive": "2.2" })).is_ok());
}

#[test]
fn nothing_in_the_file_can_become_a_flag_or_a_second_argument() {
    let claude = "/providers/claudeAgent";
    let bad = [
        "--dangerously-skip-permissions",
        "-p",
        "a b",
        "a\" --x",
        "a&calc",
        "a%PATH%",
        "a\nb",
        "a;b",
        "[1m]",
        "",
        "modèle",
    ];
    for value in bad {
        for path in [
            "models/0/slug",
            "models/0/aliases/0",
            "profiles/p/adapter/claudeCode/effortMap/extreme",
            "profiles/p/capabilities/optionDescriptors/0/options/0/id",
            "profiles/p/capabilities/optionDescriptors/0/id",
        ] {
            assert!(
                with(&format!("{claude}/{path}"), json!(value)).is_err(),
                "{path} {value:?}"
            );
        }
    }
    let suffix = |value: &str| {
        with(
            &format!("{claude}/profiles/p/adapter/claudeCode"),
            json!({ "modelSuffixes": { "contextWindow": { "1m": value } } }),
        )
    };
    assert!(suffix("[1m]").is_ok());
    for value in [" --x", "\"", "&calc", ""] {
        assert!(suffix(value).is_err(), "{value:?}");
    }
    // Names are only shown, but not with characters that could rewrite a line.
    assert!(
        with(
            &format!("{claude}/models/0/name"),
            json!("Claude (new) & co")
        )
        .is_ok()
    );
    assert!(with(&format!("{claude}/models/0/name"), json!("a\u{1b}[2J")).is_err());
    assert!(with(&format!("{claude}/models/0/name"), json!("x".repeat(400))).is_err());
}

#[test]
fn versions_compare_as_t3_compares_them() {
    use Ordering::*;
    for (a, b, want) in [
        ("2.1.9", "2.1.10", Some(Less)),
        ("2.1", "2.1.0", Some(Equal)),
        ("v3.0.0", "2.9.9", Some(Greater)),
        ("1.0.0-beta.2", "1.0.0", Some(Less)),
        ("1.0.0-beta.10", "1.0.0-beta.2", Some(Greater)),
        ("1.0.0+a", "1.0.0+b", Some(Equal)),
        ("1.x", "1.0.0", None),
        ("1.2.3.4", "1.0.0", None),
    ] {
        assert_eq!(compare_versions(a, b), want, "{a} {b}");
    }
}

#[test]
fn a_model_needs_its_version_and_is_new_for_a_week() {
    let mut json = manifest("2099-01-01T00:00:00Z", "remote-1");
    let entry = &mut json["providers"]["claudeAgent"]["models"][0];
    entry["adapter"] = json!({ "claudeCode": { "minVersion": "3.2.0" } });
    entry["releasedAt"] = json!("2026-12-01");
    let read = decode(&json).unwrap();
    let model = read.claude().find("REMOTE").unwrap();
    assert!(model.runs_on(None));
    assert!(model.runs_on(Some("3.2.0")));
    assert!(!model.runs_on(Some("3.1.9")));
    assert_eq!(model.update_needed(Some("3.1.9")), Some("3.2.0"));
    assert_eq!(model.update_needed(Some("3.2.0")), None);
    assert_eq!(model.update_needed(None), None);
    let released = date_ms("2026-12-01").unwrap();
    assert!(!model.is_new(released - 1));
    assert!(model.is_new(released));
    assert!(!model.is_new(released + NEW_BADGE_MS));
}

#[test]
fn only_the_app_without_a_fake_claude_uses_the_network() {
    let fake = Path::new("C:/run/bin/ochre-fake-claude.exe");
    assert_eq!(Source::default(), Source::Off);
    assert_eq!(Source::choose(None, None), Source::Url(URL.into()));
    assert_eq!(
        Source::choose(None, Some(Path::new("claude.exe"))),
        Source::Url(URL.into())
    );
    assert_eq!(Source::choose(None, Some(fake)), Source::Off);
    assert_eq!(Source::choose(Some("off"), None), Source::Off);
    assert_eq!(Source::choose(Some(""), None), Source::Off);
    assert_eq!(
        Source::choose(Some("http://127.0.0.1:1/m"), Some(fake)),
        Source::Url("http://127.0.0.1:1/m".into())
    );
}

/// A web server on loopback that answers with the body it holds and keeps each request.
struct Server {
    url: String,
    body: Arc<Mutex<Vec<u8>>>,
    hits: Arc<AtomicUsize>,
    last: Arc<Mutex<String>>,
}

impl Server {
    fn start(delay: Duration) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/m.json", listener.local_addr().unwrap());
        let body = Arc::new(Mutex::new(Vec::new()));
        let hits = Arc::new(AtomicUsize::new(0));
        let last = Arc::new(Mutex::new(String::new()));
        let (b, h, l) = (body.clone(), hits.clone(), last.clone());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = Vec::new();
                let mut chunk = [0u8; 1024];
                while !request.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut chunk) {
                        Ok(n) if n > 0 => request.extend(&chunk[..n]),
                        _ => break,
                    }
                }
                *l.lock().unwrap() = String::from_utf8(request).unwrap();
                h.fetch_add(1, Order::SeqCst);
                std::thread::sleep(delay);
                let body = b.lock().unwrap().clone();
                let status = if body.is_empty() { "503 No" } else { "200 OK" };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&body);
            }
        });
        Self {
            url,
            body,
            hits,
            last,
        }
    }

    fn serve(&self, json: &Value) {
        *self.body.lock().unwrap() = serde_json::to_vec(json).unwrap();
    }

    fn hits(&self) -> usize {
        self.hits.load(Order::SeqCst)
    }

    fn service(&self, home: &Path) -> Service {
        let service = Service::open(home);
        service.set_source(Source::Url(self.url.clone()));
        service
    }
}

fn default_of(service: &Service) -> String {
    service.current().claude().default.clone()
}

#[tokio::test]
async fn a_newer_manifest_is_used_kept_and_not_asked_for_again_within_the_hour() {
    let home = ochre_testdir::tempdir().unwrap();
    let server = Server::start(Duration::ZERO);
    server.serve(&manifest("2099-01-01T00:00:00Z", "remote-1"));
    let service = server.service(home.path());
    let t = 1_000 * HOUR;
    assert!(
        !service.refresh(Refresh::Due, t, || false).await,
        "the setting is off"
    );
    assert_eq!(server.hits(), 0);
    assert!(service.refresh(Refresh::Due, t, || true).await);
    assert_eq!(default_of(&service), "remote-1");

    // The request says nothing about this machine.
    let request = server.last.lock().unwrap().to_lowercase();
    let mut names: Vec<&str> = request
        .lines()
        .skip(1)
        .filter_map(|l| l.split_once(':').map(|(name, _)| name))
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["accept", "accept-encoding", "host", "user-agent"]);
    assert!(request.contains("user-agent: ochre\r\n"), "{request}");

    // A restart uses the copy, and its age.
    let files: Vec<_> = std::fs::read_dir(home.path())
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(files, ["model-manifest.json"]);
    let service = server.service(home.path());
    assert_eq!(default_of(&service), "remote-1");
    for (how, at, hits) in [
        (Refresh::Due, t + HOUR - 1, 1),
        (Refresh::OnDemand, t + 5 * MINUTE - 1, 1),
        (Refresh::OnDemand, t + 5 * MINUTE, 2),
        (Refresh::Now, t + 5 * MINUTE + 1, 3),
        (Refresh::Due, t + HOUR + 5 * MINUTE + 1, 4),
        // The clock was set back.
        (Refresh::Due, t, 5),
    ] {
        assert!(!service.refresh(how, at, || true).await, "nothing new");
        assert_eq!(server.hits(), hits, "{how:?} {at}");
    }
}

#[tokio::test]
async fn a_failure_waits_five_minutes_and_keeps_what_there_was() {
    let home = ochre_testdir::tempdir().unwrap();
    let server = Server::start(Duration::ZERO);
    let service = server.service(home.path());
    let built_in = default_of(&service);
    let mut t = 1_000 * HOUR;
    assert!(!service.refresh(Refresh::Due, t, || true).await);
    server.serve(&manifest("2099-01-01T00:00:00Z", "remote-1"));
    assert!(
        !service
            .refresh(Refresh::Due, t + 5 * MINUTE - 1, || true)
            .await
    );
    assert!(
        !service
            .refresh(Refresh::OnDemand, t + 5 * MINUTE - 1, || true)
            .await
    );
    assert_eq!((server.hits(), default_of(&service)), (1, built_in));
    assert!(service.refresh(Refresh::Due, t + 5 * MINUTE, || true).await);

    // Refused later: another shape, too big, older.
    let mut huge = manifest("2099-01-02T00:00:00Z", "remote-2");
    huge["padding"] = json!("x".repeat(MAX_BYTES as usize));
    for bad in [
        json!({ "version": 2 }),
        json!("text"),
        huge,
        manifest("2098-01-01T00:00:00Z", "remote-2"),
        json!({ "version": 1, "currentModels": {} }),
    ] {
        server.serve(&bad);
        t += 2 * HOUR;
        let before = server.hits();
        assert!(!service.refresh(Refresh::Due, t, || true).await);
        assert_eq!(
            (server.hits(), default_of(&service)),
            (before + 1, "remote-1".into())
        );
    }
    assert_eq!(default_of(&Service::open(home.path())), "remote-1");
}

#[tokio::test]
async fn a_saved_copy_that_is_old_or_broken_is_not_used() {
    let home = ochre_testdir::tempdir().unwrap();
    let built_in = bundled().claude().default.clone();
    let path = home.path().join("model-manifest.json");
    let mut undated = manifest("2099-01-01T00:00:00Z", "remote-1");
    undated.as_object_mut().unwrap().remove("updatedAt");
    for old in [undated, manifest("2000-01-01T00:00:00Z", "remote-1")] {
        save(&path, 0, old).unwrap();
        assert_eq!(default_of(&Service::open(home.path())), built_in);
    }
    std::fs::write(&path, "{\"fetchedAtMs\": 0, \"manif").unwrap();
    assert_eq!(default_of(&Service::open(home.path())), built_in);
    save(&path, 0, manifest("2099-01-01T00:00:00Z", "remote-1")).unwrap();
    assert_eq!(default_of(&Service::open(home.path())), "remote-1");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_download_runs_at_a_time_and_reading_never_waits_for_it() {
    let home = ochre_testdir::tempdir().unwrap();
    let server = Server::start(Duration::from_millis(500));
    server.serve(&manifest("2099-01-01T00:00:00Z", "remote-1"));
    let service = Arc::new(server.service(home.path()));
    let running: Vec<_> = (0..6)
        .map(|i| {
            let service = service.clone();
            let how = if i % 2 == 0 {
                Refresh::Now
            } else {
                Refresh::Due
            };
            tokio::spawn(async move { service.refresh(how, 1_000 * HOUR, || true).await })
        })
        .collect();
    while server.hits() == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let started = std::time::Instant::now();
    assert_ne!(default_of(&service), "remote-1");
    assert!(started.elapsed() < Duration::from_millis(200));
    let mut changed = 0;
    for task in running {
        changed += usize::from(task.await.unwrap());
    }
    assert_eq!((changed, server.hits()), (1, 1));
}

/// Reads T3's live file; run by hand: `cargo test -p ochre-engine live_manifest -- --ignored`.
#[test]
#[ignore = "reads GitHub"]
fn the_live_manifest_decodes() {
    crate::outside::allow(None);
    let (json, read) = fetch(URL).unwrap();
    println!(
        "updatedAt {}, {} bytes, default {}, {:?}",
        json["updatedAt"],
        json.to_string().len(),
        read.claude().default,
        read.claude()
            .models
            .iter()
            .map(|m| &m.slug)
            .collect::<Vec<_>>()
    );
    println!("same as the built-in one: {}", read == *bundled());
}
