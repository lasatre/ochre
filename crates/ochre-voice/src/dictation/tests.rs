//! The dictation session with a fake microphone and a fake transcriber: no audio device, no model.
#![allow(clippy::unwrap_used, clippy::type_complexity, reason = "tests")]

use std::sync::atomic::AtomicUsize;
use std::sync::mpsc::{Sender, channel};

use super::*;
use crate::SAMPLE_RATE;

enum Script {
    /// Sends these events as soon as the stream opens, then idles until stopped.
    Events(Vec<AudioEvent>),
    Fail(SourceError),
}

struct FakeSource {
    script: Option<Script>,
    opened: Arc<AtomicUsize>,
    keep_open: Option<Sender<AudioEvent>>,
    device: Arc<Mutex<Option<Option<String>>>>,
}

impl FakeSource {
    fn new(script: Script) -> (Self, Arc<AtomicUsize>, Arc<Mutex<Option<Option<String>>>>) {
        let opened = Arc::new(AtomicUsize::new(0));
        let device = Arc::new(Mutex::new(None));
        (
            Self {
                script: Some(script),
                opened: opened.clone(),
                keep_open: None,
                device: device.clone(),
            },
            opened,
            device,
        )
    }
}

impl AudioSource for FakeSource {
    fn start(&mut self, device: Option<&str>) -> Result<Receiver<AudioEvent>, SourceError> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        *self.device.lock().expect("device") = Some(device.map(str::to_owned));
        match self.script.take() {
            Some(Script::Events(events)) => {
                let (tx, rx) = channel();
                for event in events {
                    tx.send(event).expect("send");
                }
                // The stream stays open, like a real microphone, until `stop`.
                self.keep_open = Some(tx);
                Ok(rx)
            }
            Some(Script::Fail(error)) => Err(error),
            None => Err(SourceError {
                message: "reused".into(),
                code: ErrorCode::StartFailed,
            }),
        }
    }

    fn stop(&mut self) {
        self.keep_open = None;
    }
}

struct FakeBackend {
    prepared: Result<(), Failure>,
    result: Result<String, Failure>,
    transcribed: Arc<Mutex<Vec<usize>>>,
    preview: Option<String>,
}

impl FakeBackend {
    fn saying(text: &str) -> Self {
        Self {
            prepared: Ok(()),
            result: Ok(text.into()),
            transcribed: Arc::default(),
            preview: None,
        }
    }
}

impl Backend for FakeBackend {
    fn locale(&self, options: &TranscriptionOptions) -> String {
        options.language.clone()
    }

    fn prepare(&self, _: &AtomicBool) -> Result<(), Failure> {
        self.prepared.clone()
    }

    fn transcribe(
        &self,
        samples: &[f32],
        _: &TranscriptionOptions,
        _: &AtomicBool,
    ) -> Result<String, Failure> {
        self.transcribed.lock().expect("log").push(samples.len());
        self.result.clone()
    }

    fn can_preview(&self, _: &TranscriptionOptions) -> bool {
        self.preview.is_some()
    }

    fn preview(&self, _: &[f32], _: &TranscriptionOptions, _: &AtomicBool) -> Option<String> {
        self.preview.clone()
    }
}

struct Run {
    handle: Handle,
    events: Receiver<Event>,
}

impl Run {
    fn next(&self) -> Event {
        self.events
            .recv_timeout(Duration::from_secs(5))
            .expect("an event")
    }

    /// Events up to and including the first that satisfies `done`.
    fn until(&self, done: impl Fn(&Event) -> bool) -> Vec<Event> {
        let mut seen = Vec::new();
        loop {
            let event = self.next();
            let last = done(&event);
            seen.push(event);
            if last {
                return seen;
            }
        }
    }

    fn finish(&self) -> Vec<Event> {
        self.until(|e| {
            matches!(
                e,
                Event::Done { .. } | Event::Failed { .. } | Event::Cancelled
            )
        })
    }
}

fn begin(source: FakeSource, backend: FakeBackend, tweak: impl FnOnce(&mut Start)) -> Run {
    let (tx, rx) = channel();
    let mut start = Start {
        source: Box::new(source),
        backend: Arc::new(backend),
        options: TranscriptionOptions::default(),
        device: None,
        cleanup: None,
        retry: None,
        preview: false,
        emit: Box::new(move |event| {
            let _ = tx.send(event);
        }),
    };
    tweak(&mut start);
    Run {
        handle: spawn(start),
        events: rx,
    }
}

fn speech(n: usize) -> AudioEvent {
    AudioEvent::Samples(vec![0.2; n])
}

fn phases(events: &[Event]) -> Vec<Phase> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Phase(p) => Some(*p),
            _ => None,
        })
        .collect()
}

#[test]
fn a_dictation_runs_through_its_phases() {
    let (source, opened, device) = FakeSource::new(Script::Events(vec![
        speech(8_000),
        AudioEvent::Level(0.5),
        speech(8_000),
    ]));
    let backend = FakeBackend::saying("hello world");
    let seen = backend.transcribed.clone();
    let run = begin(source, backend, |s| s.device = Some("mic-1".into()));
    run.until(|e| matches!(e, Event::Level(_)));
    run.handle.stop();
    let events = run.finish();
    assert_eq!(phases(&events), [Phase::Transcribing]);
    match events.last() {
        Some(Event::Done { text, locale }) => {
            assert_eq!(text, "hello world");
            assert_eq!(locale, "auto");
        }
        other => panic!("expected the transcript, got {other:?}"),
    }
    assert_eq!(seen.lock().expect("log").as_slice(), [16_000]);
    assert_eq!(opened.load(Ordering::SeqCst), 1);
    assert_eq!(
        *device.lock().expect("device"),
        Some(Some("mic-1".to_owned()))
    );
}

#[test]
fn the_phases_start_with_preparing_then_recording() {
    let (source, _, _) = FakeSource::new(Script::Events(vec![speech(100)]));
    let run = begin(source, FakeBackend::saying("x"), |_| {});
    let first = run.until(|e| matches!(e, Event::Phase(Phase::Recording)));
    assert_eq!(phases(&first), [Phase::Preparing, Phase::Recording]);
    run.handle.stop();
    run.finish();
}

#[test]
fn cancelling_discards_the_recording_and_never_transcribes() {
    let (source, _, _) = FakeSource::new(Script::Events(vec![speech(8_000)]));
    let backend = FakeBackend::saying("never");
    let seen = backend.transcribed.clone();
    let run = begin(source, backend, |_| {});
    run.until(|e| matches!(e, Event::Phase(Phase::Recording)));
    run.handle.cancel();
    let events = run.finish();
    assert!(matches!(events.last(), Some(Event::Cancelled)));
    assert!(seen.lock().expect("log").is_empty());
}

#[test]
fn a_destination_that_is_not_ready_never_opens_the_microphone() {
    let (source, opened, _) = FakeSource::new(Script::Events(vec![]));
    let mut backend = FakeBackend::saying("x");
    backend.prepared =
        Err(Failure::new("Add your OpenAI API key in Settings \u{2192} Voice.").settings());
    let run = begin(source, backend, |_| {});
    let events = run.finish();
    match events.last() {
        Some(Event::Failed { state, retry }) => {
            assert_eq!(state.phase, Phase::Error);
            assert_eq!(state.action, Some(ErrorAction::Settings));
            assert_eq!(state.code, Some(ErrorCode::StartFailed));
            assert!(retry.is_none());
        }
        other => panic!("expected a failure, got {other:?}"),
    }
    assert_eq!(opened.load(Ordering::SeqCst), 0);
}

#[test]
fn a_blocked_microphone_points_to_settings() {
    let (source, _, _) = FakeSource::new(Script::Fail(SourceError {
        message: "Microphone access is required for voice input.".into(),
        code: ErrorCode::MicrophoneBlocked,
    }));
    let run = begin(source, FakeBackend::saying("x"), |_| {});
    match run.finish().last() {
        Some(Event::Failed { state, .. }) => {
            assert_eq!(state.code, Some(ErrorCode::MicrophoneBlocked));
            assert_eq!(state.action, Some(ErrorAction::Settings));
        }
        other => panic!("expected a failure, got {other:?}"),
    }
}

#[test]
fn an_unplugged_microphone_ends_the_recording_with_an_error() {
    let (source, _, _) = FakeSource::new(Script::Events(vec![
        speech(1_000),
        AudioEvent::Failed(SourceError {
            message: "The microphone disconnected.".into(),
            code: ErrorCode::MicrophoneDisconnected,
        }),
    ]));
    let backend = FakeBackend::saying("x");
    let seen = backend.transcribed.clone();
    let run = begin(source, backend, |_| {});
    match run.finish().last() {
        Some(Event::Failed { state, retry }) => {
            assert_eq!(state.code, Some(ErrorCode::MicrophoneDisconnected));
            assert_eq!(state.error.as_deref(), Some("The microphone disconnected."));
            assert!(retry.is_none());
        }
        other => panic!("expected a failure, got {other:?}"),
    }
    assert!(seen.lock().expect("log").is_empty());
}

#[test]
fn a_long_recording_is_not_cut_off() {
    let long = SAMPLE_RATE as usize * 6 * 60;
    let (source, _, _) = FakeSource::new(Script::Events(vec![
        speech(long),
        speech(50_000),
        AudioEvent::Level(0.1),
    ]));
    let backend = FakeBackend::saying("long");
    let seen = backend.transcribed.clone();
    let run = begin(source, backend, |_| {});
    // The level comes after every sample, so the stop lands after all of them.
    run.until(|e| matches!(e, Event::Level(_)));
    run.handle.stop();
    match run.finish().last() {
        Some(Event::Done { text, .. }) => assert_eq!(text, "long"),
        other => panic!("expected the transcript, got {other:?}"),
    }
    assert_eq!(seen.lock().expect("log").as_slice(), [long + 50_000]);
}

#[test]
fn nothing_recorded_is_no_speech() {
    let (source, _, _) = FakeSource::new(Script::Events(vec![]));
    let run = begin(source, FakeBackend::saying("x"), |_| {});
    run.until(|e| matches!(e, Event::Phase(Phase::Recording)));
    run.handle.stop();
    match run.finish().last() {
        Some(Event::Failed { state, .. }) => assert_eq!(state.code, Some(ErrorCode::NoSpeech)),
        other => panic!("expected a failure, got {other:?}"),
    }
}

#[test]
fn a_failed_transcription_keeps_the_recording_for_a_retry_without_recording_again() {
    let (source, opened, _) = FakeSource::new(Script::Events(vec![speech(4_000)]));
    let mut backend = FakeBackend::saying("x");
    backend.result = Err(Failure::new("Transcription failed"));
    let run = begin(source, backend, |_| {});
    run.until(|e| matches!(e, Event::Phase(Phase::Recording)));
    run.handle.stop();
    let retry = match run.finish().pop() {
        Some(Event::Failed { state, retry }) => {
            assert_eq!(state.code, Some(ErrorCode::TranscriptionFailed));
            retry.expect("the recording comes back")
        }
        other => panic!("expected a failure, got {other:?}"),
    };
    assert_eq!(retry.len(), 4_000);
    assert_eq!(opened.load(Ordering::SeqCst), 1);

    // The retry transcribes the same audio and opens no microphone.
    let (second, reopened, _) = FakeSource::new(Script::Events(vec![]));
    let backend = FakeBackend::saying("now it works");
    let seen = backend.transcribed.clone();
    let run = begin(second, backend, |s| s.retry = Some(retry.clone()));
    match run.finish().last() {
        Some(Event::Done { text, .. }) => assert_eq!(text, "now it works"),
        other => panic!("expected the transcript, got {other:?}"),
    }
    assert_eq!(reopened.load(Ordering::SeqCst), 0);
    assert_eq!(seen.lock().expect("log").as_slice(), [4_000]);
}

#[test]
fn cleanup_replaces_the_transcript() {
    let (source, _, _) = FakeSource::new(Script::Events(vec![speech(100)]));
    let run = begin(source, FakeBackend::saying("make it 42 sorry 24"), |s| {
        s.cleanup = Some(Arc::new(|text, _| Ok(format!("cleaned: {text}"))));
    });
    run.until(|e| matches!(e, Event::Phase(Phase::Recording)));
    run.handle.stop();
    let events = run.finish();
    assert_eq!(
        phases(&events),
        [Phase::Transcribing, Phase::PostProcessing]
    );
    match events.last() {
        Some(Event::Done { text, .. }) => assert_eq!(text, "cleaned: make it 42 sorry 24"),
        other => panic!("expected the transcript, got {other:?}"),
    }
}

#[test]
fn a_cleanup_error_falls_back_to_the_raw_transcript_and_says_so() {
    let (source, _, _) = FakeSource::new(Script::Events(vec![speech(100)]));
    let run = begin(source, FakeBackend::saying("raw words"), |s| {
        s.cleanup = Some(Arc::new(|_, _| Err("model offline".into())));
    });
    run.until(|e| matches!(e, Event::Phase(Phase::Recording)));
    run.handle.stop();
    let events = run.finish();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::CleanupFailed(m) if m == "model offline"))
    );
    assert!(matches!(events.last(), Some(Event::Done { text, .. }) if text == "raw words"));
}

#[test]
fn skipping_cleanup_inserts_the_raw_transcript_at_once() {
    let (source, _, _) = FakeSource::new(Script::Events(vec![speech(100)]));
    let started = Arc::new(AtomicBool::new(false));
    let seen = started.clone();
    let run = begin(source, FakeBackend::saying("raw words"), move |s| {
        s.cleanup = Some(Arc::new(move |_, skip| {
            seen.store(true, Ordering::SeqCst);
            while !skip.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok("never used".into())
        }));
    });
    run.until(|e| matches!(e, Event::Phase(Phase::Recording)));
    run.handle.stop();
    run.until(|e| matches!(e, Event::Phase(Phase::PostProcessing)));
    run.handle.skip_cleanup();
    let events = run.finish();
    assert!(started.load(Ordering::SeqCst));
    assert!(matches!(events.last(), Some(Event::Done { text, .. }) if text == "raw words"));
}

#[test]
fn an_empty_transcript_skips_cleanup() {
    let (source, _, _) = FakeSource::new(Script::Events(vec![speech(100)]));
    let run = begin(source, FakeBackend::saying("   "), |s| {
        s.cleanup = Some(Arc::new(|_, _| panic!("cleanup must not run")));
    });
    run.until(|e| matches!(e, Event::Phase(Phase::Recording)));
    run.handle.stop();
    assert!(
        matches!(run.finish().last(), Some(Event::Done { text, .. }) if text.trim().is_empty())
    );
}

#[test]
fn a_live_preview_reports_words_while_recording() {
    let (source, _, _) = FakeSource::new(Script::Events(vec![speech(16_000)]));
    let mut backend = FakeBackend::saying("final");
    backend.preview = Some("partial words".into());
    let run = begin(source, backend, |s| s.preview = true);
    let events = run.until(|e| matches!(e, Event::Preview { .. }));
    match events.last() {
        Some(Event::Preview {
            committed,
            tentative,
        }) => {
            assert_eq!(committed, "");
            assert_eq!(tentative, "partial words");
        }
        other => panic!("expected a preview, got {other:?}"),
    }
    run.handle.stop();
    assert!(matches!(run.finish().last(), Some(Event::Done { text, .. }) if text == "final"));
}

#[test]
fn only_one_dictation_holds_the_microphone() {
    let lock = Lock::default();
    let first = lock.try_acquire().expect("free");
    assert!(lock.try_acquire().is_none());
    drop(first);
    assert!(lock.try_acquire().is_some());
}

#[test]
fn state_rules() {
    assert!(!State::IDLE.blocks_submission());
    assert!(State::of(Phase::Recording).blocks_submission());
    assert!(State::of(Phase::PostProcessing).blocks_submission());
    assert!(!State::failed("x", None, None).blocks_submission());
    assert!(State::failed("x", None, None).can_start());
    assert!(!State::of(Phase::Transcribing).can_start());
}

// ---- where the transcript lands ----

fn snap(owner: &str, text: &str, start: usize, end: usize) -> DraftSnapshot {
    DraftSnapshot {
        owner: owner.into(),
        text: text.into(),
        start,
        end,
    }
}

fn commit(
    captured: &DraftSnapshot,
    current: &DraftSnapshot,
    transcript: &str,
    locale: &str,
) -> Commit {
    resolve_commit(captured, Some(current), transcript, locale)
}

fn landed(result: Commit) -> (String, usize) {
    match result {
        Commit::Commit { text, cursor, .. } => (text, cursor),
        other => panic!("expected a commit, got {other:?}"),
    }
}

#[test]
fn a_missing_or_foreign_draft_is_stale() {
    let draft = snap("a", "x", 1, 1);
    assert_eq!(resolve_commit(&draft, None, "hi", "en"), Commit::Stale);
    assert_eq!(
        resolve_commit(&draft, Some(&snap("b", "x", 1, 1)), "hi", "en"),
        Commit::Stale
    );
}

#[test]
fn an_empty_transcript_is_empty() {
    let draft = snap("a", "x", 1, 1);
    assert_eq!(commit(&draft, &draft, "  \n ", "en"), Commit::Empty);
}

#[test]
fn text_goes_in_at_the_cursor_with_spaces_where_words_would_touch() {
    let draft = snap("a", "Fix the bug", 11, 11);
    assert_eq!(
        landed(commit(&draft, &draft, "in the parser", "en")),
        ("Fix the bug in the parser".to_owned(), 25)
    );
    // A transcript between two words gets a space on each side.
    let middle = snap("a", "ab cd", 2, 2);
    assert_eq!(landed(commit(&middle, &middle, "X", "en")).0, "ab X cd");
}

#[test]
fn already_spaced_places_get_no_extra_space() {
    let draft = snap("a", "Fix the bug ", 12, 12);
    assert_eq!(
        landed(commit(&draft, &draft, "now", "en")).0,
        "Fix the bug now"
    );
    let empty = snap("a", "", 0, 0);
    assert_eq!(
        landed(commit(&empty, &empty, "hello", "en")),
        ("hello".to_owned(), 5)
    );
}

#[test]
fn a_selection_is_replaced_without_added_spaces() {
    let draft = snap("a", "replace THIS now", 8, 12);
    assert_eq!(
        landed(commit(&draft, &draft, "that", "en")).0,
        "replace that now"
    );
}

#[test]
fn languages_written_without_spaces_get_none() {
    let draft = snap("a", "你好", 6, 6);
    assert_eq!(landed(commit(&draft, &draft, "世界", "zh")).0, "你好世界");
    let before = snap("a", "abc", 3, 3);
    assert_eq!(landed(commit(&before, &before, "def", "ja")).0, "abcdef");
}

#[test]
fn typing_while_recording_is_never_replaced() {
    // The person pasted a citation at the start while the recording ran.
    let captured = snap("a", "tail", 4, 4);
    let current = snap("a", "[cite] tail", 11, 11);
    let (text, _) = landed(commit(&captured, &current, "words", "en"));
    assert_eq!(text, "[cite] tail words");
}

#[test]
fn an_edit_at_the_cursor_keeps_the_transcript_after_it() {
    let captured = snap("a", "one two", 3, 3);
    let current = snap("a", "one TYPED two", 3, 3);
    let (text, _) = landed(commit(&captured, &current, "mid", "en"));
    assert!(
        text.contains("TYPED") && text.contains("mid") && text.contains("two"),
        "{text}"
    );
}

#[test]
fn a_selection_is_not_replaced_once_the_draft_changed() {
    let captured = snap("a", "replace THIS now", 8, 12);
    let current = snap("a", "replace THIS now!", 8, 12);
    let (text, _) = landed(commit(&captured, &current, "that", "en"));
    assert!(text.contains("THIS"), "{text}");
}

#[test]
fn multibyte_text_is_never_split() {
    let captured = snap("a", "héllo wörld", 7, 7);
    let current = snap("a", "ñ héllo wörld", 9, 9);
    let (text, cursor) = landed(commit(&captured, &current, "ok", "en"));
    assert!(text.is_char_boundary(cursor));
    assert!(text.contains("ok"));
}

#[test]
fn auto_only_spaces_around_latin_text() {
    let draft = snap("a", "你好", 6, 6);
    // Auto does not know the language: a CJK neighbour gets no space before Latin text.
    assert_eq!(
        landed(commit(&draft, &draft, "hello", "auto")).0,
        "你好hello"
    );
    let latin = snap("a", "ab", 2, 2);
    assert_eq!(landed(commit(&latin, &latin, "cd", "auto")).0, "ab cd");
}

#[test]
fn word_spacing_follows_the_script_and_the_recorded_language() {
    // T3's table of cases: (text, caret in characters, spoken, locale, result).
    let cases = [
        ("Hello", 5, "world", "auto", "Hello world"),
        ("Привет", 6, "мир", "auto", "Привет мир"),
        ("Γεια", 4, "σου", "auto", "Γεια σου"),
        ("שלום", 4, "עולם", "auto", "שלום עולם"),
        ("코드를", 3, "검토해 주세요", "auto", "코드를 검토해 주세요"),
        ("আগে", 3, "কোড দেখো", "auto", "আগে কোড দেখো"),
        ("पहले", 4, "कोड देखो", "auto", "पहले कोड देखो"),
        ("मैं ठीक हूँ।", 12, "आप कैसे हैं", "auto", "मैं ठीक हूँ। आप कैसे हैं"),
        ("مرحبا", 5, "كيف حالك", "auto", "مرحبا كيف حالك"),
        ("كيف حالك؟", 9, "أنا بخير", "auto", "كيف حالك؟ أنا بخير"),
        ("你好", 2, "世界", "auto", "你好世界"),
        (
            "코드를",
            3,
            "검토해 주세요",
            "ko_KR",
            "코드를 검토해 주세요",
        ),
        ("мир", 0, "Привет", "auto", "Привет мир"),
        ("σου", 0, "Γεια", "auto", "Γεια σου"),
        ("עולם", 0, "שלום", "auto", "שלום עולם"),
        ("רב־", 3, "לשוני", "auto", "רב־לשוני"),
        ("לשוני", 0, "רב־", "auto", "רב־לשוני"),
        ("검토해 주세요", 0, "코드를", "auto", "코드를 검토해 주세요"),
        ("Änderungen", 0, "Weitere", "de_DE", "Weitere Änderungen"),
        ("কোডটা", 0, "আগে", "auto", "আগে কোডটা"),
        ("कोड देखो", 0, "पहले", "auto", "पहले कोड देखो"),
        ("श्लोक॥", 6, "अगला", "hi-IN", "श्लोक॥ अगला"),
        ("كيف حالك", 0, "مرحبا", "auto", "مرحبا كيف حالك"),
        (
            "ٹھیک ہے۔",
            8,
            "آپ کیسے ہیں",
            "ur-PK",
            "ٹھیک ہے۔ آپ کیسے ہیں",
        ),
        ("ٹھیک ۔", 5, "تھا", "auto", "ٹھیک تھا۔"),
        ("ٹھیک ہے", 7, "۔", "auto", "ٹھیک ہے۔"),
        ("آپ کیسے ہیں", 0, "ٹھیک ہے۔", "auto", "ٹھیک ہے۔ آپ کیسے ہیں"),
        ("50٪", 3, "من الملفات", "auto", "50٪ من الملفات"),
        (
            "He said \u{201C}hi\u{201D}",
            12,
            "then",
            "en-US",
            "He said \u{201C}hi\u{201D} then",
        ),
        (
            "He said \u{201C}hi\u{201D}",
            12,
            ".",
            "en-US",
            "He said \u{201C}hi\u{201D}.",
        ),
        ("Han sa: \u{201D}", 9, "hej", "sv-SE", "Han sa: \u{201D}hej"),
        ("Wait\u{2026}", 5, "then", "auto", "Wait\u{2026} then"),
        (
            "\u{201C}hi\u{201D}",
            0,
            "then",
            "auto",
            "then \u{201C}hi\u{201D}",
        ),
        (
            "\u{AB}bonjour\u{BB}",
            9,
            "puis",
            "fr-FR",
            "\u{AB}bonjour\u{BB} puis",
        ),
        (
            "\u{AB}bonjour\u{BB}",
            0,
            "puis",
            "auto",
            "puis \u{AB}bonjour\u{BB}",
        ),
        (
            "Il dit \u{AB}",
            8,
            "bonjour",
            "fr-FR",
            "Il dit \u{AB} bonjour",
        ),
        (
            "Han sagde \u{BB}",
            11,
            "hej",
            "da-DK",
            "Han sagde \u{BB}hej",
        ),
        (
            "\u{201E}Hallo \u{201C}",
            7,
            "Welt",
            "de-DE",
            "\u{201E}Hallo Welt\u{201C}",
        ),
        (
            "修正キャッシュ",
            7,
            "テストも",
            "ja-JP",
            "修正キャッシュテストも",
        ),
    ];
    for (text, caret, spoken, locale, expected) in cases {
        let at = text
            .char_indices()
            .nth(caret)
            .map_or(text.len(), |(i, _)| i);
        let draft = snap("a", text, at, at);
        assert_eq!(
            landed(commit(&draft, &draft, spoken, locale)).0,
            expected,
            "{text:?} + {spoken:?} ({locale})"
        );
    }
}
