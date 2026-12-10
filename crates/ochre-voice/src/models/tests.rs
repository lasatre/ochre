//! The model store against a fixture: download with resume, verification, cancel, linking.
#![allow(clippy::unwrap_used, clippy::type_complexity, reason = "tests")]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use super::*;

fn bytes(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

fn sha(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn fixture_model(data: &[u8]) -> Model {
    Model {
        id: "fixture".into(),
        repository: "someone/models".into(),
        revision: "abc123".into(),
        filename: "ggml-fixture.bin".into(),
        name: "Fixture".into(),
        description: String::new(),
        size: data.len() as u64,
        sha256: sha(data),
        languages: vec!["en".into()],
        recommended: false,
        supports_translation: false,
        supports_streaming: true,
        supports_language_detection: false,
    }
}

#[derive(Clone, Copy)]
enum Behaviour {
    Serve,
    /// Close the first connection after this many body bytes, then serve normally.
    Drop(usize),
    Status(u16),
    Slow,
}

struct Server {
    base: String,
    requests: Arc<Mutex<Vec<(String, Option<String>)>>>,
}

fn serve(data: Vec<u8>, behaviour: Behaviour) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    std::thread::spawn(move || {
        let mut dropped = false;
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut head = Vec::new();
            let mut one = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                if stream.read(&mut one).unwrap_or(0) == 0 {
                    break;
                }
                head.push(one[0]);
            }
            let text = String::from_utf8_lossy(&head).into_owned();
            let path = text.split(' ').nth(1).unwrap_or("/").to_owned();
            let range = text
                .lines()
                .find_map(|l| {
                    l.strip_prefix("Range: ")
                        .or_else(|| l.strip_prefix("range: "))
                })
                .map(|r| r.trim().to_owned());
            log.lock().expect("log").push((path, range.clone()));
            if let Behaviour::Status(code) = behaviour {
                let _ = stream.write_all(
                    format!("HTTP/1.1 {code} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .as_bytes(),
                );
                continue;
            }
            let from = range
                .as_deref()
                .and_then(|r| r.strip_prefix("bytes="))
                .and_then(|r| r.trim_end_matches('-').parse::<usize>().ok())
                .unwrap_or(0);
            let body = &data[from..];
            let header = if from > 0 {
                format!(
                    "HTTP/1.1 206 Partial\r\nContent-Range: bytes {from}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    data.len() - 1,
                    data.len(),
                    body.len()
                )
            } else {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
            };
            let _ = stream.write_all(header.as_bytes());
            match behaviour {
                Behaviour::Drop(limit) if !dropped => {
                    dropped = true;
                    let _ = stream.write_all(&body[..limit.min(body.len())]);
                }
                Behaviour::Slow => {
                    for chunk in body.chunks(4096) {
                        if stream.write_all(chunk).is_err() {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                }
                _ => {
                    let _ = stream.write_all(body);
                }
            }
        }
    });
    Server { base, requests }
}

fn store(dir: &Path, base: &str) -> Store {
    Store::with_source(dir.to_path_buf(), base.to_owned(), vec![])
}

#[test]
fn the_catalog_is_pinned() {
    let all = catalog();
    assert_eq!(all.len(), 10);
    assert!(find(DEFAULT_MODEL_ID).is_some());
    for model in &all {
        assert_eq!(model.sha256.len(), 64);
        assert!(model.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(model.filename.starts_with("ggml-") && model.filename.ends_with(".bin"));
        assert!(model.size > 1_000_000);
        assert_eq!(model.revision, REVISION);
    }
    // One recommendation, English-only models know one language, turbo cannot translate.
    assert_eq!(all.iter().filter(|m| m.recommended).count(), 1);
    assert_eq!(find("ggml-tiny.en").expect("tiny").languages, ["en"]);
    assert!(find("ggml-small-q5_1").expect("small").languages.len() > 90);
    assert!(
        !find("ggml-large-v3-turbo-q5_0")
            .expect("turbo")
            .supports_translation
    );
    assert!(
        find("ggml-large-v3-q5_0")
            .expect("large")
            .supports_translation
    );
    let ids: std::collections::HashSet<_> = all.iter().map(|m| &m.id).collect();
    assert_eq!(ids.len(), all.len());
}

#[test]
fn urls_follow_hugging_faces_resolve_scheme() {
    let model = find("ggml-tiny").expect("tiny");
    assert_eq!(
        model.url("https://huggingface.co"),
        format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/{REVISION}/ggml-tiny.bin")
    );
}

#[test]
fn sizes_and_percentages() {
    assert_eq!(megabytes(190_085_487), 181);
    assert_eq!(download_percent(50, 100), 50);
    assert_eq!(download_percent(100, 100), 99);
    assert_eq!(download_percent(0, 0), 0);
}

#[test]
fn a_download_is_verified_and_installed() {
    let data = bytes(300_000);
    let model = fixture_model(&data);
    let server = serve(data.clone(), Behaviour::Serve);
    let dir = tempfile::tempdir().expect("dir");
    let store = store(dir.path(), &server.base);
    assert!(!store.is_ready(&model));
    let progress = Progress::default();
    let path = store.download(&model, &progress).expect("downloaded");
    assert_eq!(std::fs::read(&path).expect("read"), data);
    assert!(store.is_ready(&model));
    assert_eq!(progress.downloaded(), data.len() as u64);
    assert_eq!(
        server.requests.lock().expect("log")[0].0,
        "/someone/models/resolve/abc123/ggml-fixture.bin"
    );
    // No partial file is left behind.
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .expect("list")
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
        .collect();
    assert!(leftovers.is_empty());
    // A second call needs no network.
    let before = server.requests.lock().expect("log").len();
    store
        .download(&model, &Progress::default())
        .expect("installed");
    assert_eq!(server.requests.lock().expect("log").len(), before);
    assert_eq!(store.installed_path(&model, None), Some(path));
}

#[test]
fn an_interrupted_transfer_resumes_with_a_range_request() {
    let data = bytes(400_000);
    let model = fixture_model(&data);
    let server = serve(data.clone(), Behaviour::Drop(100_000));
    let dir = tempfile::tempdir().expect("dir");
    let path = store(dir.path(), &server.base)
        .download(&model, &Progress::default())
        .expect("resumed");
    assert_eq!(std::fs::read(path).expect("read"), data);
    let log = server.requests.lock().expect("log");
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].1, None);
    assert!(
        log[1]
            .1
            .as_deref()
            .is_some_and(|r| r.starts_with("bytes=") && r.ends_with('-'))
    );
}

#[test]
fn a_file_that_fails_its_hash_is_rejected_and_removed() {
    let data = bytes(10_000);
    let mut model = fixture_model(&data);
    model.sha256 = sha(b"something else");
    let server = serve(data, Behaviour::Serve);
    let dir = tempfile::tempdir().expect("dir");
    let store = store(dir.path(), &server.base);
    let error = store
        .download(&model, &Progress::default())
        .expect_err("bad hash");
    assert_eq!(error, DownloadError::Verification);
    assert!(!store.is_ready(&model));
    assert!(
        std::fs::read_dir(dir.path())
            .expect("list")
            .next()
            .is_none(),
        "nothing is left"
    );
}

#[test]
fn an_error_status_is_reported_without_retrying() {
    let data = bytes(1_000);
    let server = serve(data.clone(), Behaviour::Status(404));
    let dir = tempfile::tempdir().expect("dir");
    let error = store(dir.path(), &server.base)
        .download(&fixture_model(&data), &Progress::default())
        .expect_err("404");
    assert_eq!(error, DownloadError::Status(404));
    assert_eq!(server.requests.lock().expect("log").len(), 1);
}

#[test]
fn cancelling_stops_the_transfer_and_removes_the_partial_file() {
    let data = bytes(2_000_000);
    let model = fixture_model(&data);
    let server = serve(data, Behaviour::Slow);
    let dir = tempfile::tempdir().expect("dir");
    let store = store(dir.path(), &server.base);
    let progress = Arc::new(Progress::default());
    let worker = {
        let (store, model, progress) = (store.clone(), model.clone(), progress.clone());
        std::thread::spawn(move || store.download(&model, &progress))
    };
    while progress.downloaded() < 20_000 {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    progress.cancel();
    assert_eq!(
        worker.join().expect("joined"),
        Err(DownloadError::Cancelled)
    );
    assert!(!store.is_ready(&model));
    assert!(
        std::fs::read_dir(dir.path())
            .expect("list")
            .next()
            .is_none()
    );
}

#[test]
fn a_corrupt_file_is_not_ready_once_it_has_been_hashed() {
    let data = bytes(5_000);
    let model = fixture_model(&data);
    let dir = tempfile::tempdir().expect("dir");
    let store = Store::with_source(
        dir.path().to_path_buf(),
        "http://127.0.0.1:9".into(),
        vec![],
    );
    let mut wrong = data.clone();
    wrong[10] ^= 0xff;
    std::fs::write(dir.path().join(&model.filename), &wrong).expect("write");
    // The size matches, so it looks ready until the hash says otherwise.
    assert!(store.is_ready(&model));
    assert_eq!(store.installed_path(&model, None), None);
    assert!(!store.is_ready(&model));
}

#[test]
fn use_existing_links_a_matching_file_without_copying() {
    let data = bytes(70_000);
    let model = fixture_model(&data);
    let elsewhere = tempfile::tempdir().expect("elsewhere");
    let folder = elsewhere.path().join("nested");
    std::fs::create_dir_all(&folder).expect("mkdir");
    std::fs::write(folder.join("whatever-name.bin"), &data).expect("write");
    std::fs::write(
        folder.join("other.bin"),
        bytes(70_000).iter().rev().copied().collect::<Vec<_>>(),
    )
    .expect("write");
    let dir = tempfile::tempdir().expect("dir");
    let store = Store::with_source(
        dir.path().to_path_buf(),
        "http://127.0.0.1:9".into(),
        vec![],
    );
    let linked = store
        .link(std::slice::from_ref(&model), elsewhere.path())
        .expect("linked");
    assert_eq!(linked, ["fixture"]);
    assert!(store.is_ready(&model));
    assert!(
        !dir.path().join(&model.filename).exists(),
        "the bytes were not copied"
    );
    let from = store.linked_from(&model).expect("linked from");
    assert!(from.ends_with("whatever-name.bin"));
    assert_eq!(store.installed_path(&model, None), Some(from.clone()));
    // Removing the model leaves the person's file where it is.
    store.remove(&model).expect("removed");
    assert!(!store.is_ready(&model));
    assert!(from.exists());
}

#[test]
fn use_existing_ignores_files_that_do_not_hash_to_the_catalog() {
    let data = bytes(70_000);
    let model = fixture_model(&data);
    let elsewhere = tempfile::tempdir().expect("elsewhere");
    let mut wrong = data.clone();
    wrong[5] ^= 1;
    std::fs::write(elsewhere.path().join("m.bin"), wrong).expect("write");
    let dir = tempfile::tempdir().expect("dir");
    let store = Store::with_source(
        dir.path().to_path_buf(),
        "http://127.0.0.1:9".into(),
        vec![],
    );
    assert!(
        store
            .link(std::slice::from_ref(&model), elsewhere.path())
            .expect("linked")
            .is_empty()
    );
    assert!(!store.is_ready(&model));
}

#[test]
fn a_copy_in_the_hugging_face_cache_is_reused_instead_of_downloaded() {
    let data = bytes(40_000);
    let model = fixture_model(&data);
    let cache = tempfile::tempdir().expect("cache");
    let snapshot = cache.path().join("some-revision");
    std::fs::create_dir_all(&snapshot).expect("mkdir");
    std::fs::write(snapshot.join(&model.filename), &data).expect("write");
    let server = serve(data, Behaviour::Status(500));
    let dir = tempfile::tempdir().expect("dir");
    let store = Store::with_source(
        dir.path().to_path_buf(),
        server.base.clone(),
        vec![cache.path().to_path_buf()],
    );
    let path = store
        .download(&model, &Progress::default())
        .expect("reused");
    assert!(path.ends_with(&model.filename));
    assert!(
        server.requests.lock().expect("log").is_empty(),
        "no network use"
    );
    assert!(store.is_ready(&model));
}

#[test]
fn leftover_partial_files_are_swept_when_the_store_opens() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("ggml-x.bin.deadbeef.part"), b"half").expect("write");
    std::fs::write(dir.path().join("ggml-x.bin"), b"keep").expect("write");
    let _ = Store::with_source(dir.path().to_path_buf(), String::new(), vec![]);
    assert!(!dir.path().join("ggml-x.bin.deadbeef.part").exists());
    assert!(dir.path().join("ggml-x.bin").exists());
}

#[test]
fn content_ranges_parse() {
    assert_eq!(
        parse_content_range("bytes 100-199/200"),
        Some((100, 199, 200))
    );
    assert_eq!(parse_content_range("bytes */200"), None);
    assert_eq!(parse_content_range("nonsense"), None);
}

#[test]
fn setup_offers_the_selected_model_without_a_language_hint() {
    let (model, language, recommended) =
        choose_setup_model("ggml-base", "auto", &[]).expect("a model");
    assert_eq!(model.id, "ggml-base");
    assert_eq!((language, recommended), (None, false));
    assert!(choose_setup_model("nonsense", "auto", &[]).is_none());
}

#[test]
fn setup_picks_a_model_that_hears_the_language() {
    // The selected English-only model cannot hear German; the recommended one can.
    let (model, language, recommended) =
        choose_setup_model("ggml-tiny.en", "de", &[]).expect("a model");
    assert_eq!(model.id, DEFAULT_MODEL_ID);
    assert_eq!(language.as_deref(), Some("de"));
    assert!(recommended);
    // English keeps the selected English-only model.
    let (model, _, _) = choose_setup_model("ggml-tiny.en", "en", &[]).expect("a model");
    assert_eq!(model.id, "ggml-tiny.en");
    // Auto uses the system's languages in order.
    let (model, language, _) =
        choose_setup_model("ggml-tiny.en", "auto", &["fr".into(), "en".into()]).expect("a model");
    assert_eq!(language.as_deref(), Some("fr"));
    assert!(model.languages.contains(&"fr".to_owned()));
    // A language no model knows has no offer.
    assert!(choose_setup_model("ggml-base", "xx", &[]).is_none());
}
