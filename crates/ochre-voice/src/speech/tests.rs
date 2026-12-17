//! The request shapes, the error mapping and the word timings, against a fixture on the loopback
//! interface. No real service is ever called.
#![allow(clippy::unwrap_used, clippy::type_complexity, reason = "tests")]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use super::*;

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

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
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

struct Fixture {
    url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

fn serve(
    reply: impl Fn(&str) -> (u16, Vec<(&'static str, String)>, Vec<u8>) + Send + 'static,
) -> Fixture {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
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
            log.lock().unwrap().push(request);
            let (status, headers, body) = reply(&path);
            let mut response = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n",
                body.len()
            );
            for (name, value) in headers {
                response.push_str(&format!("{name}: {value}\r\n"));
            }
            response.push_str("\r\n");
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    Fixture { url, seen }
}

fn speech(base: &str) -> Speech {
    Speech::new(Endpoints {
        xai_speech: format!("{base}/xai/tts"),
        xai_voices: format!("{base}/xai/voices"),
        openrouter_speech: format!("{base}/openrouter/speech"),
        openrouter_models: format!("{base}/openrouter/models"),
        elevenlabs: format!("{base}/eleven"),
    })
}

fn key(value: &'static str) -> impl Fn() -> Result<Option<String>, ()> {
    move || Ok(Some(value.to_owned()))
}

fn request(provider: Provider, text: &str) -> SpeechSynthesize {
    SpeechSynthesize {
        provider,
        text: text.into(),
        model: String::new(),
        voice: String::new(),
        speed: 1.25,
        language: "en".into(),
    }
}

fn pcm_bytes(samples: usize) -> Vec<u8> {
    vec![0u8; samples * 2]
}

#[test]
fn grok_asks_for_pcm_and_estimates_the_words() {
    let fixture = serve(|_| (200, vec![], pcm_bytes(24_000)));
    let out = speech(&fixture.url)
        .synthesize(
            &request(Provider::Xai, "Hello there world."),
            &key("xai-key"),
        )
        .unwrap();
    assert_eq!(
        (out.rate, out.timings, out.speed_applied),
        (24_000, WordTimings::Estimated, true)
    );
    assert_eq!(out.words.len(), 3);
    assert_eq!((out.words[0].start, out.words[0].end), (0, 5));
    assert!((out.words[2].end_seconds - 1.0).abs() < 1e-9);
    let seen = fixture.seen.lock().unwrap();
    assert_eq!(seen[0].header("authorization"), Some("Bearer xai-key"));
    assert_eq!(
        seen[0].json(),
        json!({
            "text": "Hello there world.", "voice_id": "eve", "language": "en", "speed": 1.25,
            "output_format": { "codec": "pcm", "sample_rate": 24000 },
        })
    );
}

#[test]
fn openrouter_needs_a_model_and_pcm_back() {
    let fixture = serve(|path| {
        if path.ends_with("/models") {
            (
                200,
                vec![],
                json!({"data": [{"id": "a/tts", "name": "A", "supported_voices": ["nova"]}]})
                    .to_string()
                    .into_bytes(),
            )
        } else {
            (
                200,
                vec![("Content-Type", "audio/pcm;rate=16000".into())],
                pcm_bytes(16_000),
            )
        }
    });
    let client = speech(&fixture.url);
    let missing = client
        .synthesize(&request(Provider::OpenRouter, "Hi."), &key("k"))
        .unwrap_err();
    assert_eq!(missing.reason, Reason::ModelUnavailable);
    let mut asked = request(Provider::OpenRouter, "Hi.");
    asked.model = "a/tts".into();
    let out = client.synthesize(&asked, &key("k")).unwrap();
    assert_eq!((out.rate, out.speed_applied), (16_000, false));
    let seen = fixture.seen.lock().unwrap();
    // The first voice of the model's catalog is used when none is chosen.
    assert_eq!(
        seen.last().unwrap().json(),
        json!({"input": "Hi.", "model": "a/tts", "response_format": "pcm", "voice": "nova"})
    );
}

#[test]
fn encoded_audio_from_openrouter_is_refused() {
    let fixture = serve(|_| {
        (
            200,
            vec![("Content-Type", "audio/mpeg".into())],
            vec![1, 2, 3],
        )
    });
    let mut asked = request(Provider::OpenRouter, "Hi.");
    asked.model = "a/tts".into();
    asked.voice = "nova".into();
    let error = speech(&fixture.url)
        .synthesize(&asked, &key("k"))
        .unwrap_err();
    assert_eq!(error.reason, Reason::Unavailable);
}

#[test]
fn elevenlabs_words_come_from_the_alignment() {
    let chunk = |audio: &[u8], from: usize, text: &str| {
        let starts: Vec<f64> = (0..text.chars().count())
            .map(|i| (from + i) as f64 * 0.1)
            .collect();
        let ends: Vec<f64> = starts.iter().map(|s| s + 0.1).collect();
        json!({
            "audio_base64": base64::engine::general_purpose::STANDARD.encode(audio),
            "alignment": {
                "characters": text.chars().map(String::from).collect::<Vec<_>>(),
                "character_start_times_seconds": starts,
                "character_end_times_seconds": ends,
            },
        })
        .to_string()
    };
    let body = format!(
        "{}\n{}\n",
        chunk(&pcm_bytes(2400), 0, "Hi t"),
        chunk(&pcm_bytes(2400), 4, "here")
    );
    let fixture = serve(move |_| (200, vec![], body.clone().into_bytes()));
    let mut asked = request(Provider::ElevenLabs, "Hi there");
    asked.voice = "a b".into();
    let out = speech(&fixture.url)
        .synthesize(&asked, &key("el-key"))
        .unwrap();
    assert_eq!(out.timings, WordTimings::Provider);
    assert_eq!(out.words.len(), 2);
    assert_eq!((out.words[0].start, out.words[0].end), (0, 2));
    assert_eq!((out.words[1].start, out.words[1].end), (3, 8));
    assert!((out.words[1].start_seconds - 0.3).abs() < 1e-9);
    let seen = fixture.seen.lock().unwrap();
    assert_eq!(seen[0].header("xi-api-key"), Some("el-key"));
    assert!(
        seen[0]
            .request_line
            .contains("/v1/text-to-speech/a%20b/stream/with-timestamps?output_format=pcm_24000")
    );
    assert_eq!(
        seen[0].json(),
        json!({"text": "Hi there", "model_id": "eleven_multilingual_v2"})
    );
}

#[test]
fn a_mismatched_alignment_falls_back_to_an_estimate() {
    let line = json!({
        "audio_base64": base64::engine::general_purpose::STANDARD.encode(pcm_bytes(24_000)),
        "alignment": {"characters": ["X"], "character_start_times_seconds": [0.0], "character_end_times_seconds": [0.1]},
    })
    .to_string();
    let fixture = serve(move |_| (200, vec![], line.clone().into_bytes()));
    let out = speech(&fixture.url)
        .synthesize(&request(Provider::ElevenLabs, "Hi there"), &key("k"))
        .unwrap();
    assert_eq!(out.timings, WordTimings::Estimated);
    assert_eq!(out.words.len(), 2);
}

#[test]
fn statuses_map_to_t3s_reasons_and_messages() {
    for (status, reason, message) in [
        (
            401,
            Reason::RejectedKey,
            "Grok TTS rejected the API key. Check its permissions and billing.",
        ),
        (
            429,
            Reason::RateLimit,
            "Grok TTS reached a usage limit. Try again later.",
        ),
        (
            500,
            Reason::Unavailable,
            "Grok TTS could not generate speech. Try again later.",
        ),
    ] {
        let fixture = serve(move |_| (status, vec![], Vec::new()));
        let error = speech(&fixture.url)
            .synthesize(&request(Provider::Xai, "Hi"), &key("k"))
            .unwrap_err();
        assert_eq!(error.reason, reason);
        assert_eq!(error.to_string(), message);
    }
}

#[test]
fn keys_are_checked_before_anything_is_sent() {
    let fixture = serve(|_| (200, vec![], pcm_bytes(10)));
    let client = speech(&fixture.url);
    let none = || Ok(None);
    assert_eq!(
        client
            .synthesize(&request(Provider::Xai, "Hi"), &none)
            .unwrap_err()
            .reason,
        Reason::MissingKey
    );
    let locked = || Err(());
    assert_eq!(
        client
            .synthesize(&request(Provider::Xai, "Hi"), &locked)
            .unwrap_err()
            .reason,
        Reason::UnreadableKey
    );
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let changing = || {
        let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Some(if n == 0 {
            "old".to_owned()
        } else {
            "new".to_owned()
        }))
    };
    assert_eq!(
        client
            .synthesize(&request(Provider::Xai, "Hi"), &changing)
            .unwrap_err()
            .reason,
        Reason::KeyChanged
    );
    assert!(fixture.seen.lock().unwrap().is_empty());
}

#[test]
fn catalogs_list_models_and_voices() {
    let fixture = serve(|path| {
        let body = if path.starts_with("/xai/voices") {
            json!({"voices": [{"voice_id": "eve"}, {"voice_id": "ara"}]})
        } else if path.starts_with("/eleven/v1/models") {
            json!([{"model_id": "m1", "name": "M one"}, {"model_id": "stt", "can_do_text_to_speech": false}])
        } else if path.starts_with("/eleven/v2/voices") {
            json!({"voices": [{"voice_id": "v1", "name": "George"}]})
        } else {
            json!({"data": [{"id": "qwen/qwen-audio-3.0-tts-flash"}, {"id": "b/tts", "supported_voices": null}]})
        };
        (200, vec![], body.to_string().into_bytes())
    });
    let client = speech(&fixture.url);
    let xai = client.catalog(Provider::Xai, &key("k"));
    assert_eq!(
        (xai.default_model.as_str(), xai.models[0].voices.clone()),
        ("grok-tts", vec!["eve".to_owned(), "ara".to_owned()])
    );
    let eleven = client.catalog(Provider::ElevenLabs, &key("k"));
    assert_eq!(eleven.models.len(), 1);
    assert_eq!(eleven.models[0].voice_names["v1"], "George");
    assert_eq!(eleven.default_model, "eleven_multilingual_v2");
    let router = client.catalog(Provider::OpenRouter, &key("k"));
    assert_eq!(router.default_model, "qwen/qwen-audio-3.0-tts-flash");
    assert_eq!(router.models.len(), 2);
    let broken = client.catalog(Provider::Xai, &|| Ok(None));
    assert_eq!(
        broken.error.as_deref(),
        Some("Add your Grok TTS API key in Settings \u{2192} Voice.")
    );
}

#[test]
fn estimated_words_weigh_length_and_pauses() {
    let words = estimate_words("Hi, there you.", 4.0);
    assert_eq!(
        words.iter().map(|w| (w.start, w.end)).collect::<Vec<_>>(),
        vec![(0, 3), (4, 9), (10, 14)]
    );
    // Weights are 3+1+2, 5+1 and 4+1+4 over a total of 21.
    assert!((words[0].end_seconds - 4.0 * 6.0 / 21.0).abs() < 1e-9);
    assert!((words[2].end_seconds - 4.0).abs() < 1e-9);
    assert!(estimate_words("   ", 1.0).is_empty());
}
