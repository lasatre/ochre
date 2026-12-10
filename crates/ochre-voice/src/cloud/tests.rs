//! The request bodies and the error mapping, against a fixture on the loopback interface. No
//! real service is ever called.
#![allow(clippy::unwrap_used, clippy::type_complexity, reason = "tests")]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use super::*;
use crate::words::CustomWord;

#[derive(Clone, Debug)]
struct Seen {
    request_line: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// A fixture server: answers each connection with `reply(path)`, recording what it saw.
struct Fixture {
    url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

fn read_request(stream: &mut TcpStream) -> Option<Seen> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(at) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?.to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    let length = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0);
    while buffer.len() < header_end + length {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    Some(Seen {
        request_line,
        headers,
        body: buffer[header_end..].to_vec(),
    })
}

fn serve(
    reply: impl Fn(&str) -> (u16, Vec<(&'static str, String)>, String) + Send + 'static,
) -> Fixture {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let Some(request) = read_request(&mut stream) else {
                continue;
            };
            let path = request
                .request_line
                .split(' ')
                .nth(1)
                .unwrap_or("/")
                .to_owned();
            log.lock().expect("log").push(request);
            let (status, headers, body) = reply(&path);
            let mut response = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n",
                body.len()
            );
            for (name, value) in headers {
                response.push_str(&format!("{name}: {value}\r\n"));
            }
            response.push_str("\r\n");
            response.push_str(&body);
            let _ = stream.write_all(response.as_bytes());
        }
    });
    Fixture { url, seen }
}

fn endpoints(base: &str) -> Endpoints {
    Endpoints {
        openai: format!("{base}/openai"),
        xai: format!("{base}/xai"),
        openrouter: format!("{base}/openrouter"),
        openrouter_catalog: format!("{base}/catalog"),
    }
}

fn ok(text: &str) -> (u16, Vec<(&'static str, String)>, String) {
    (200, vec![], json!({ "text": text }).to_string())
}

fn key(value: &'static str) -> impl Fn() -> Result<Option<String>, ()> {
    move || Ok(Some(value.to_owned()))
}

fn audio() -> Vec<f32> {
    vec![0.1; 1600]
}

fn parts(body: &str, boundary: &str) -> Vec<(String, String)> {
    body.split(&format!("--{boundary}"))
        .filter_map(|part| {
            let (head, value) = part.split_once("\r\n\r\n")?;
            let name = head.split("name=\"").nth(1)?.split('"').next()?;
            Some((name.to_owned(), value.trim_end_matches("\r\n").to_owned()))
        })
        .collect()
}

fn boundary_of(seen: &Seen) -> String {
    seen.header("content-type")
        .and_then(|c| c.split("boundary=").nth(1))
        .expect("a multipart boundary")
        .to_owned()
}

fn word(term: &str) -> CustomWord {
    CustomWord {
        term: term.into(),
        aliases: vec![],
    }
}

#[test]
fn openai_sends_the_form_t3_sends() {
    let server = serve(|_| ok("hello there"));
    let cloud = Cloud::new(endpoints(&server.url));
    let options = TranscriptionOptions {
        language: "de".into(),
        custom_words: vec![word("Ochre"), word("Bad<Term>")],
        hints: vec!["Project".into()],
        ..Default::default()
    };
    let text = cloud
        .transcribe(Provider::OpenAi, &key("sk-test"), &audio(), &options, None)
        .expect("transcribed");
    assert_eq!(text, "hello there");
    let seen = server.seen.lock().expect("log")[0].clone();
    assert_eq!(seen.request_line, "POST /openai HTTP/1.1");
    assert_eq!(seen.header("authorization"), Some("Bearer sk-test"));
    let body = seen.text();
    let form = parts(&body, &boundary_of(&seen));
    let names: Vec<&str> = form.iter().map(|(n, _)| n.as_str()).collect();
    // The file is last; hints come before dictionary terms; a term with markup is skipped.
    assert_eq!(
        names,
        ["model", "languages[]", "keywords[]", "keywords[]", "file"]
    );
    assert_eq!(form[0].1, "gpt-transcribe");
    assert_eq!(form[1].1, "de");
    assert_eq!(form[2].1, "Project");
    assert_eq!(form[3].1, "Ochre");
    assert!(body.contains("filename=\"dictation.wav\""));
    assert!(body.contains("Content-Type: audio/wav"));
    assert!(body.contains("RIFF"));
}

#[test]
fn openai_auto_language_sends_no_language() {
    let server = serve(|_| ok("x"));
    let cloud = Cloud::new(endpoints(&server.url));
    cloud
        .transcribe(
            Provider::OpenAi,
            &key("k"),
            &audio(),
            &Default::default(),
            None,
        )
        .expect("transcribed");
    let seen = server.seen.lock().expect("log")[0].clone();
    let names: Vec<String> = parts(&seen.text(), &boundary_of(&seen))
        .into_iter()
        .map(|p| p.0)
        .collect();
    assert_eq!(names, ["model", "file"]);
}

#[test]
fn xai_sends_its_own_fields_and_the_file_last() {
    let server = serve(|_| ok("hi"));
    let cloud = Cloud::new(endpoints(&server.url));
    let options = TranscriptionOptions {
        language: "fr".into(),
        custom_words: vec![word("Ochre")],
        silence_filtering: false,
        ..Default::default()
    };
    cloud
        .transcribe(Provider::Xai, &key("xai-key"), &audio(), &options, None)
        .expect("transcribed");
    let seen = server.seen.lock().expect("log")[0].clone();
    assert_eq!(seen.request_line, "POST /xai HTTP/1.1");
    let form = parts(&seen.text(), &boundary_of(&seen));
    let pairs: Vec<(&str, &str)> = form
        .iter()
        .filter(|(n, _)| n != "file")
        .map(|(n, v)| (n.as_str(), v.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [
            ("model", "grok-voice-transcribe-2.0"),
            ("language", "fr"),
            ("keyterm", "Ochre"),
            ("format", "true"),
            ("filler_words", "false"),
            ("vad_threshold", "0"),
        ]
    );
    assert_eq!(form.last().map(|p| p.0.as_str()), Some("file"));
}

#[test]
fn xai_keeps_filler_words_when_asked_or_when_a_cue_is_set() {
    let request = |options: &TranscriptionOptions| {
        let built = audio_request(Provider::Xai, "http://x", b"wav", "auto", options);
        let boundary = built
            .content_type
            .split("boundary=")
            .nth(1)
            .unwrap()
            .to_owned();
        parts(&String::from_utf8_lossy(&built.body), &boundary)
    };
    let value = |form: &[(String, String)], name: &str| {
        form.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone())
    };
    let plain = request(&TranscriptionOptions::default());
    assert_eq!(value(&plain, "filler_words").as_deref(), Some("false"));
    assert_eq!(value(&plain, "format"), None);
    assert_eq!(value(&plain, "vad_threshold"), None);
    let keep = request(&TranscriptionOptions {
        remove_filler_words: false,
        ..Default::default()
    });
    assert_eq!(value(&keep, "filler_words").as_deref(), Some("true"));
    let cue = request(&TranscriptionOptions {
        correction_word: Some("sorry".into()),
        ..Default::default()
    });
    assert_eq!(value(&cue, "filler_words").as_deref(), Some("true"));
}

fn catalog_reply(path: &str) -> (u16, Vec<(&'static str, String)>, String) {
    if path.starts_with("/catalog") {
        (
            200,
            vec![],
            json!({ "data": [
                { "id": "openai/whisper-1", "name": " Whisper " },
                { "id": "x/y" },
                { "id": "openrouter/auto", "name": "Router" },
                { "id": "bad id" },
            ] })
            .to_string(),
        )
    } else {
        ok("routed text")
    }
}

#[test]
fn openrouter_sends_json_with_zero_data_retention() {
    let server = serve(catalog_reply);
    let cloud = Cloud::new(endpoints(&server.url));
    let options = TranscriptionOptions {
        language: "es".into(),
        ..Default::default()
    };
    let text = cloud
        .transcribe(
            Provider::OpenRouter,
            &key("or-key"),
            &audio(),
            &options,
            Some("openai/whisper-1"),
        )
        .expect("transcribed");
    assert_eq!(text, "routed text");
    let seen = server.seen.lock().expect("log").clone();
    assert!(seen[0].request_line.starts_with("GET /catalog"));
    let post = &seen[1];
    assert_eq!(post.request_line, "POST /openrouter HTTP/1.1");
    assert_eq!(post.header("authorization"), Some("Bearer or-key"));
    assert_eq!(post.header("content-type"), Some("application/json"));
    let body: Value = serde_json::from_slice(&post.body).expect("json");
    assert_eq!(body["model"], "openai/whisper-1");
    assert_eq!(body["input_audio"]["format"], "wav");
    assert_eq!(body["language"], "es");
    assert_eq!(body["provider"], json!({ "zdr": true }));
    let data = base64::engine::general_purpose::STANDARD
        .decode(body["input_audio"]["data"].as_str().expect("data"))
        .expect("base64");
    assert_eq!(&data[0..4], b"RIFF");
}

#[test]
fn openrouter_auto_language_has_no_language_key() {
    let built = openrouter_request("http://x", "a/b", b"wav", "auto");
    let body: Value = serde_json::from_slice(&built.body).expect("json");
    assert!(body.get("language").is_none());
}

#[test]
fn the_catalog_keeps_only_real_models_and_is_cached() {
    let server = serve(catalog_reply);
    let cloud = Cloud::new(endpoints(&server.url));
    let first = cloud.models().expect("catalog");
    assert_eq!(
        first,
        vec![
            Model {
                id: "openai/whisper-1".into(),
                name: "Whisper".into()
            },
            Model {
                id: "x/y".into(),
                name: "x/y".into()
            },
        ]
    );
    cloud.models().expect("cached");
    assert_eq!(
        server.seen.lock().expect("log").len(),
        1,
        "the second read is cached"
    );
}

#[test]
fn a_failed_catalog_is_not_cached() {
    let server = serve(|_| (503, vec![], String::new()));
    let cloud = Cloud::new(endpoints(&server.url));
    for _ in 0..2 {
        let error = cloud.models().expect_err("unavailable");
        assert_eq!(error.reason, Reason::Unavailable);
    }
    assert_eq!(server.seen.lock().expect("log").len(), 2);
}

#[test]
fn an_unlisted_openrouter_model_is_unavailable() {
    let server = serve(catalog_reply);
    let cloud = Cloud::new(endpoints(&server.url));
    let error = cloud
        .transcribe(
            Provider::OpenRouter,
            &key("k"),
            &audio(),
            &Default::default(),
            Some("nobody/model"),
        )
        .expect_err("unlisted");
    assert_eq!(
        error,
        TranscribeError::Cloud(CloudError {
            provider: Provider::OpenRouter,
            reason: Reason::ModelUnavailable
        })
    );
    // Only the catalog was asked; no audio was sent.
    assert_eq!(server.seen.lock().expect("log").len(), 1);
}

#[test]
fn openrouter_needs_a_model() {
    let cloud = Cloud::new(Endpoints::default());
    for model in [None, Some("openrouter/auto"), Some("nonsense")] {
        let error = cloud
            .transcribe(
                Provider::OpenRouter,
                &key("k"),
                &audio(),
                &Default::default(),
                model,
            )
            .expect_err("no model");
        assert!(matches!(
            error,
            TranscribeError::Cloud(CloudError {
                reason: Reason::ModelUnavailable,
                ..
            })
        ));
    }
}

fn reason_of(status: u16, provider: Provider) -> Reason {
    let server = serve(move |path| {
        if path.starts_with("/catalog") {
            catalog_reply(path)
        } else {
            (status, vec![], "{}".into())
        }
    });
    let cloud = Cloud::new(endpoints(&server.url));
    match cloud.transcribe(
        provider,
        &key("k"),
        &audio(),
        &Default::default(),
        Some("openai/whisper-1"),
    ) {
        Err(TranscribeError::Cloud(error)) => error.reason,
        other => panic!("expected an error, got {other:?}"),
    }
}

#[test]
fn http_statuses_map_to_t3s_reasons() {
    assert_eq!(reason_of(401, Provider::OpenAi), Reason::RejectedKey);
    assert_eq!(reason_of(402, Provider::Xai), Reason::RejectedKey);
    assert_eq!(reason_of(403, Provider::OpenAi), Reason::RejectedKey);
    assert_eq!(reason_of(429, Provider::OpenAi), Reason::RateLimit);
    assert_eq!(reason_of(404, Provider::OpenAi), Reason::Unavailable);
    assert_eq!(
        reason_of(404, Provider::OpenRouter),
        Reason::ModelUnavailable
    );
    assert_eq!(reason_of(500, Provider::Xai), Reason::Unavailable);
    assert_eq!(reason_of(422, Provider::OpenRouter), Reason::Unavailable);
}

#[test]
fn a_redirect_is_never_followed() {
    let target = serve(|_| ok("from the redirect target"));
    let target_url = format!("{}/stolen", target.url);
    let server = serve(move |_| (302, vec![("Location", target_url.clone())], String::new()));
    let cloud = Cloud::new(endpoints(&server.url));
    let error = cloud
        .transcribe(
            Provider::OpenAi,
            &key("sk-secret"),
            &audio(),
            &Default::default(),
            None,
        )
        .expect_err("redirect");
    assert!(matches!(
        error,
        TranscribeError::Cloud(CloudError {
            reason: Reason::Unavailable,
            ..
        })
    ));
    assert!(
        target.seen.lock().expect("log").is_empty(),
        "the key must not reach the target"
    );
}

#[test]
fn an_unreachable_service_is_unavailable() {
    let closed = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}", closed.local_addr().expect("address"));
    drop(closed);
    let cloud = Cloud::new(endpoints(&url));
    let error = cloud
        .transcribe(
            Provider::OpenAi,
            &key("k"),
            &audio(),
            &Default::default(),
            None,
        )
        .expect_err("refused");
    assert!(matches!(
        error,
        TranscribeError::Cloud(CloudError {
            reason: Reason::Unavailable,
            ..
        })
    ));
}

#[test]
fn a_reply_without_text_is_unavailable() {
    let server = serve(|_| (200, vec![], "{\"nope\":1}".into()));
    let cloud = Cloud::new(endpoints(&server.url));
    let error = cloud
        .transcribe(
            Provider::OpenAi,
            &key("k"),
            &audio(),
            &Default::default(),
            None,
        )
        .expect_err("no text");
    assert!(matches!(
        error,
        TranscribeError::Cloud(CloudError {
            reason: Reason::Unavailable,
            ..
        })
    ));
}

#[test]
fn key_problems_never_send_audio() {
    let server = serve(|_| ok("x"));
    let cloud = Cloud::new(endpoints(&server.url));
    let run = |read: &dyn Fn() -> Result<Option<String>, ()>| match cloud.transcribe(
        Provider::OpenAi,
        read,
        &audio(),
        &Default::default(),
        None,
    ) {
        Err(TranscribeError::Cloud(error)) => error.reason,
        other => panic!("expected an error, got {other:?}"),
    };
    assert_eq!(run(&|| Ok(None)), Reason::MissingKey);
    assert_eq!(run(&|| Ok(Some(String::new()))), Reason::MissingKey);
    assert_eq!(run(&|| Err(())), Reason::UnreadableKey);
    assert_eq!(
        run(&|| Ok(Some("https://example.com/key".into()))),
        Reason::UnreadableKey
    );
    assert_eq!(run(&|| Ok(Some(" padded ".into()))), Reason::UnreadableKey);
    assert_eq!(run(&|| Ok(Some("has space".into()))), Reason::UnreadableKey);
    assert!(server.seen.lock().expect("log").is_empty());
}

#[test]
fn a_key_that_changes_before_sending_aborts() {
    let server = serve(|_| ok("x"));
    let cloud = Cloud::new(endpoints(&server.url));
    let calls = std::cell::Cell::new(0);
    let read = || {
        calls.set(calls.get() + 1);
        Ok(Some(
            if calls.get() == 1 { "first" } else { "second" }.to_owned(),
        ))
    };
    let error = cloud
        .transcribe(Provider::OpenAi, &read, &audio(), &Default::default(), None)
        .expect_err("changed");
    assert_eq!(
        error,
        TranscribeError::Cloud(CloudError {
            provider: Provider::OpenAi,
            reason: Reason::KeyChanged
        })
    );
    assert!(server.seen.lock().expect("log").is_empty());
}

#[test]
fn a_key_removed_before_sending_is_missing() {
    let server = serve(|_| ok("x"));
    let cloud = Cloud::new(endpoints(&server.url));
    let calls = std::cell::Cell::new(0);
    let read = || {
        calls.set(calls.get() + 1);
        Ok((calls.get() == 1).then(|| "first".to_owned()))
    };
    let error = cloud
        .transcribe(Provider::OpenAi, &read, &audio(), &Default::default(), None)
        .expect_err("removed");
    assert!(matches!(
        error,
        TranscribeError::Cloud(CloudError {
            reason: Reason::MissingKey,
            ..
        })
    ));
}

#[test]
fn invalid_audio_is_refused_before_any_request() {
    let server = serve(|_| ok("x"));
    let cloud = Cloud::new(endpoints(&server.url));
    let error = cloud
        .transcribe(Provider::OpenAi, &key("k"), &[], &Default::default(), None)
        .expect_err("empty");
    assert!(matches!(error, TranscribeError::Audio(_)));
    assert!(server.seen.lock().expect("log").is_empty());
}

#[test]
fn the_text_gets_aliases_and_filler_removal() {
    let server = serve(|_| ok("um deploy to cooper netties uh now"));
    let cloud = Cloud::new(endpoints(&server.url));
    let options = TranscriptionOptions {
        language: "en".into(),
        custom_words: vec![CustomWord {
            term: "Kubernetes".into(),
            aliases: vec!["cooper netties".into()],
        }],
        ..Default::default()
    };
    let text = cloud
        .transcribe(Provider::OpenAi, &key("k"), &audio(), &options, None)
        .expect("transcribed");
    assert_eq!(text, "deploy to Kubernetes now");
    let kept = TranscriptionOptions {
        remove_filler_words: false,
        ..options
    };
    let text = cloud
        .transcribe(Provider::OpenAi, &key("k"), &audio(), &kept, None)
        .expect("transcribed");
    assert_eq!(text, "um deploy to Kubernetes uh now");
}

#[test]
fn messages_are_t3s() {
    let message = |provider, reason| CloudError { provider, reason }.to_string();
    assert_eq!(
        message(Provider::OpenAi, Reason::MissingKey),
        "Add your OpenAI API key in Settings \u{2192} Voice."
    );
    assert_eq!(
        message(Provider::Xai, Reason::RejectedKey),
        "xAI rejected this API key. Check its permissions and billing in Settings \u{2192} Voice."
    );
    assert_eq!(
        message(Provider::OpenRouter, Reason::RateLimit),
        "OpenRouter reached a usage limit. Check the account's quota or try again later."
    );
    assert_eq!(
        message(Provider::OpenRouter, Reason::ModelUnavailable),
        "The chosen model isn\u{2019}t available on OpenRouter. Choose another model in Settings \u{2192} Voice."
    );
    assert_eq!(
        message(Provider::OpenAi, Reason::Unavailable),
        "OpenAI couldn\u{2019}t transcribe this recording. Try again later."
    );
    assert_eq!(
        message(Provider::OpenAi, Reason::KeyChanged),
        "The OpenAI key changed before your recording was sent. Try again."
    );
    assert!(message(Provider::Xai, Reason::UnreadableKey).ends_with("No audio was sent to xAI."));
}

#[test]
fn api_key_and_model_id_rules() {
    assert!(is_api_key("sk-abc_123"));
    assert!(!is_api_key("scheme://host"));
    assert!(is_api_key("a:b//c"));
    assert!(!is_api_key(""));
    assert!(!is_api_key(&"a".repeat(4097)));
    assert!(is_model_id("openai/whisper-1"));
    assert!(is_model_id("a-b.c/d_e-f.1"));
    assert!(!is_model_id("openrouter/auto"));
    assert!(!is_model_id("OpenRouter/auto"));
    assert!(!is_model_id("nope"));
    assert!(!is_model_id("a/b:nitro"));
    assert!(!is_model_id("-a/b"));
}

#[test]
fn provider_ids_round_trip() {
    for provider in Provider::ALL {
        assert_eq!(Provider::from_id(provider.id()), Some(provider));
    }
    assert_eq!(Provider::from_id("other"), None);
    assert_eq!(Provider::Xai.label(), "Grok Voice Transcribe");
}

#[test]
fn the_catalog_address_is_t3s() {
    assert_eq!(
        Endpoints::default().openrouter_catalog,
        "https://openrouter.ai/api/v1/models?output_modalities=transcription&zdr=true"
    );
    assert_eq!(
        Endpoints::default().openai,
        "https://api.openai.com/v1/audio/transcriptions"
    );
    assert_eq!(Endpoints::default().xai, "https://api.x.ai/v1/stt");
    assert_eq!(
        Endpoints::default().openrouter,
        "https://openrouter.ai/api/v1/audio/transcriptions"
    );
}

fn backend(
    provider: Provider,
    model: Option<&str>,
    base: &str,
    key: Option<&'static str>,
) -> CloudBackend {
    CloudBackend {
        cloud: std::sync::Arc::new(Cloud::new(endpoints(base))),
        provider,
        model: model.map(str::to_owned),
        read_key: std::sync::Arc::new(move || Ok(key.map(str::to_owned))),
    }
}

#[test]
fn the_backend_checks_the_key_and_model_before_any_microphone_opens() {
    use crate::dictation::{Backend, ErrorAction, ErrorCode};
    let none = AtomicBool::new(false);
    let missing = backend(Provider::OpenAi, None, "http://127.0.0.1:9", None);
    let failure = missing.prepare(&none).expect_err("no key");
    assert_eq!(
        failure.message,
        "Add your OpenAI API key in Settings \u{2192} Voice."
    );
    assert_eq!(failure.action, Some(ErrorAction::Settings));
    assert_eq!(failure.code, Some(ErrorCode::Unavailable));
    let no_model = backend(Provider::OpenRouter, None, "http://127.0.0.1:9", Some("k"));
    assert_eq!(
        no_model.prepare(&none).expect_err("no model").message,
        "Choose an OpenRouter model in Settings \u{2192} Voice."
    );
    assert!(
        backend(Provider::Xai, None, "http://127.0.0.1:9", Some("k"))
            .prepare(&none)
            .is_ok()
    );
}

#[test]
fn the_backend_transcribes_and_maps_errors_to_settings_actions() {
    use crate::dictation::{Backend, ErrorAction, ErrorCode};
    let none = AtomicBool::new(false);
    let ok_server = serve(|_| ok("hello"));
    let good = backend(Provider::OpenAi, None, &ok_server.url, Some("sk-1"));
    assert_eq!(
        good.transcribe(&audio(), &Default::default(), &none)
            .expect("text"),
        "hello"
    );
    assert_eq!(
        good.locale(&TranscriptionOptions {
            language: "de".into(),
            ..Default::default()
        }),
        "de"
    );
    let denied = serve(|_| (401, vec![], "{}".into()));
    let rejected = backend(Provider::OpenAi, None, &denied.url, Some("sk-1"));
    let failure = rejected
        .transcribe(&audio(), &Default::default(), &none)
        .expect_err("401");
    assert_eq!(failure.code, Some(ErrorCode::TranscriptionFailed));
    assert_eq!(failure.action, Some(ErrorAction::Settings));
    let busy = serve(|_| (429, vec![], "{}".into()));
    let limited = backend(Provider::OpenAi, None, &busy.url, Some("sk-1"));
    let failure = limited
        .transcribe(&audio(), &Default::default(), &none)
        .expect_err("429");
    assert_eq!(failure.action, Some(ErrorAction::Retry));
}
