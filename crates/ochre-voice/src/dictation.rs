//! One dictation, from the first press to the transcript (T3's `VoiceInputController` in
//! `packages/client-runtime/src/voice-input/controller.ts`).
//!
//! A [`Session`] runs on its own thread: it prepares the transcriber, records until told to stop
//! (or the microphone goes away; T3 dropped its five-minute cap), transcribes, optionally cleans the text
//! up, and reports each step as an [`Event`]. The audio comes from an [`AudioSource`] and the
//! words from a [`Backend`], so tests drive it with fakes and never open a microphone. Where the
//! transcript lands in the draft is [`resolve_commit`], plain text work on the owner's side.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, LazyLock, Mutex};

use fancy_regex::Regex;
use std::time::{Duration, Instant};

use crate::options::TranscriptionOptions;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Preparing,
    Recording,
    Transcribing,
    PostProcessing,
    Error,
}

/// T3's `VoiceInputErrorCode`: which known failure an error is, so the pill labels it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    MicrophoneBlocked,
    DraftUnavailable,
    AlreadyRecording,
    Unavailable,
    StillTranscribing,
    LanguageUnsupported,
    StartFailed,
    Interrupted,
    FinishFailed,
    TranscriptionFailed,
    DraftChanged,
    NoSpeech,
    MicrophoneFailed,
    MicrophoneDisconnected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorAction {
    Retry,
    Settings,
}

/// What the pill shows (T3's `VoiceInputState`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub phase: Phase,
    pub error: Option<String>,
    pub action: Option<ErrorAction>,
    pub code: Option<ErrorCode>,
}

impl State {
    pub const IDLE: State = State {
        phase: Phase::Idle,
        error: None,
        action: None,
        code: None,
    };

    pub fn of(phase: Phase) -> Self {
        Self {
            phase,
            error: None,
            action: None,
            code: None,
        }
    }

    pub fn failed(
        message: impl Into<String>,
        action: Option<ErrorAction>,
        code: Option<ErrorCode>,
    ) -> Self {
        Self {
            phase: Phase::Error,
            error: Some(message.into()),
            action,
            code,
        }
    }

    /// T3's `voiceInputBlocksSubmission`: a dictation is under way.
    pub fn blocks_submission(&self) -> bool {
        matches!(
            self.phase,
            Phase::Preparing | Phase::Recording | Phase::Transcribing | Phase::PostProcessing
        )
    }

    /// Whether a new recording may start.
    pub fn can_start(&self) -> bool {
        matches!(self.phase, Phase::Idle | Phase::Error)
    }
}

/// A failure the microphone reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceError {
    pub message: String,
    pub code: ErrorCode,
}

/// What the microphone sends.
#[derive(Debug)]
pub enum AudioEvent {
    /// Mono 16 kHz samples.
    Samples(Vec<f32>),
    /// A waveform level in 0..=1, every 50 ms.
    Level(f32),
    /// The device failed or was unplugged.
    Failed(SourceError),
}

/// Where audio comes from. The real one is [`crate::capture::Microphones`].
pub trait AudioSource: Send {
    fn start(&mut self, device: Option<&str>) -> Result<Receiver<AudioEvent>, SourceError>;
    fn stop(&mut self);
}

/// A failure the transcriber reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub message: String,
    pub code: Option<ErrorCode>,
    pub action: Option<ErrorAction>,
}

impl Failure {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: None,
            action: Some(ErrorAction::Retry),
        }
    }

    pub fn with_code(mut self, code: ErrorCode) -> Self {
        self.code = Some(code);
        self
    }

    pub fn settings(mut self) -> Self {
        self.action = Some(ErrorAction::Settings);
        self
    }
}

/// Where words come from: a cloud provider or the local engine.
pub trait Backend: Send + Sync {
    /// The language the transcript will be in, for spacing around it (`auto` when unknown).
    fn locale(&self, options: &TranscriptionOptions) -> String;

    /// Checks the destination is usable (a key is saved, a model is installed) before any
    /// microphone opens, so a failure costs nothing.
    fn prepare(&self, cancel: &AtomicBool) -> Result<(), Failure>;

    fn transcribe(
        &self,
        samples: &[f32],
        options: &TranscriptionOptions,
        cancel: &AtomicBool,
    ) -> Result<String, Failure>;

    /// Whether a live preview can run while recording.
    fn can_preview(&self, _options: &TranscriptionOptions) -> bool {
        false
    }

    /// A quick transcript of the audio so far; `None` when it is busy or cannot.
    fn preview(
        &self,
        _samples: &[f32],
        _options: &TranscriptionOptions,
        _cancel: &AtomicBool,
    ) -> Option<String> {
        None
    }
}

/// Cleans a transcript up (a text generation model). `skip` is raised when the person presses
/// Skip; an `Err` falls back to the raw transcript.
pub type Cleanup = Arc<dyn Fn(&str, &AtomicBool) -> Result<String, String> + Send + Sync>;

/// What a session tells its owner.
#[derive(Clone, Debug)]
pub enum Event {
    Phase(Phase),
    Level(f32),
    /// The live preview: words settled so far, and the words still moving.
    Preview {
        committed: String,
        tentative: String,
    },
    /// The transcript, after cleanup.
    Done {
        text: String,
        locale: String,
    },
    /// Cleanup failed; the raw transcript is used.
    CleanupFailed(String),
    /// The session ended in an error. A recording whose transcription failed comes back so a
    /// retry does not record again.
    Failed {
        state: State,
        retry: Option<Arc<Vec<f32>>>,
    },
    /// The person cancelled; nothing is left behind.
    Cancelled,
}

/// What a running session answers to.
#[derive(Default)]
pub struct Control {
    stop: AtomicBool,
    cancel: AtomicBool,
    /// Raised by stop and by cancel: a live preview in progress gives up.
    abort: AtomicBool,
    skip_cleanup: AtomicBool,
}

/// A handle on a running session.
#[derive(Clone)]
pub struct Handle {
    control: Arc<Control>,
}

impl Handle {
    /// Finish the recording and transcribe it.
    pub fn stop(&self) {
        self.control.stop.store(true, Ordering::SeqCst);
        self.control.abort.store(true, Ordering::SeqCst);
    }

    /// Discard everything.
    pub fn cancel(&self) {
        self.control.cancel.store(true, Ordering::SeqCst);
        self.control.abort.store(true, Ordering::SeqCst);
    }

    pub fn skip_cleanup(&self) {
        self.control.skip_cleanup.store(true, Ordering::SeqCst);
    }
}

/// How often the live preview looks at the recording.
const PREVIEW_EVERY: Duration = Duration::from_millis(2_000);
/// A preview window past this length is committed and a new one starts.
const PREVIEW_WINDOW: usize = 20 * crate::SAMPLE_RATE as usize;

pub struct Start {
    pub source: Box<dyn AudioSource>,
    pub backend: Arc<dyn Backend>,
    pub options: TranscriptionOptions,
    /// The microphone to open; `None` is System default.
    pub device: Option<String>,
    pub cleanup: Option<Cleanup>,
    /// A recording whose transcription failed earlier: transcribe it again, record nothing.
    pub retry: Option<Arc<Vec<f32>>>,
    pub preview: bool,
    pub emit: Box<dyn Fn(Event) + Send>,
}

/// Starts a dictation on its own thread.
pub fn spawn(start: Start) -> Handle {
    let control = Arc::new(Control::default());
    let handle = Handle {
        control: control.clone(),
    };
    let spawned = std::thread::Builder::new()
        .name("ochre-dictation".into())
        .spawn(move || {
            run(start, &control);
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "could not start the dictation thread");
    }
    handle
}

fn cancelled(control: &Control) -> bool {
    control.cancel.load(Ordering::SeqCst)
}

fn run(mut start: Start, control: &Control) {
    (start.emit)(Event::Phase(Phase::Preparing));
    if let Err(failure) = start.backend.prepare(&control.cancel) {
        if cancelled(control) {
            return (start.emit)(Event::Cancelled);
        }
        return (start.emit)(Event::Failed {
            state: State::failed(
                failure.message,
                failure.action,
                Some(failure.code.unwrap_or(ErrorCode::StartFailed)),
            ),
            retry: None,
        });
    }
    if cancelled(control) {
        return (start.emit)(Event::Cancelled);
    }

    let samples = match start.retry.take() {
        Some(previous) => (*previous).clone(),
        None => match record(&mut start, control) {
            Recorded::Samples(samples) => samples,
            Recorded::Cancelled => return (start.emit)(Event::Cancelled),
            Recorded::Failed(state) => return (start.emit)(Event::Failed { state, retry: None }),
        },
    };

    (start.emit)(Event::Phase(Phase::Transcribing));
    if samples.is_empty() {
        return (start.emit)(Event::Failed {
            state: State::failed(
                "No speech was detected.",
                Some(ErrorAction::Retry),
                Some(ErrorCode::NoSpeech),
            ),
            retry: None,
        });
    }
    let transcript = match start
        .backend
        .transcribe(&samples, &start.options, &control.cancel)
    {
        Ok(text) => text,
        Err(failure) => {
            if cancelled(control) {
                return (start.emit)(Event::Cancelled);
            }
            return (start.emit)(Event::Failed {
                state: State::failed(
                    failure.message,
                    failure.action,
                    Some(failure.code.unwrap_or(ErrorCode::TranscriptionFailed)),
                ),
                retry: Some(Arc::new(samples)),
            });
        }
    };
    if cancelled(control) {
        return (start.emit)(Event::Cancelled);
    }
    let locale = start.backend.locale(&start.options);
    let text = match start
        .cleanup
        .as_ref()
        .filter(|_| !transcript.trim().is_empty())
    {
        Some(cleanup) => {
            (start.emit)(Event::Phase(Phase::PostProcessing));
            clean(cleanup, &transcript, control, &start.emit)
        }
        None => transcript,
    };
    if cancelled(control) {
        return (start.emit)(Event::Cancelled);
    }
    (start.emit)(Event::Done { text, locale });
}

/// Runs cleanup while Skip and Cancel stay answerable: Skip returns the raw transcript at once.
fn clean(cleanup: &Cleanup, transcript: &str, control: &Control, emit: &dyn Fn(Event)) -> String {
    let skip = Arc::new(AtomicBool::new(false));
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    {
        let (cleanup, skip, text) = (cleanup.clone(), skip.clone(), transcript.to_owned());
        // Skip abandons the request: its answer, when it comes, goes nowhere.
        std::thread::spawn(move || {
            let _ = done_tx.send(cleanup(&text, &skip));
        });
    }
    let outcome = loop {
        match done_rx.recv_timeout(Duration::from_millis(40)) {
            Ok(result) => break Some(result),
            Err(RecvTimeoutError::Timeout) => {
                if control.skip_cleanup.load(Ordering::SeqCst) || cancelled(control) {
                    skip.store(true, Ordering::SeqCst);
                    break None;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break None,
        }
    };
    match outcome {
        Some(Ok(text)) if !text.trim().is_empty() => text,
        Some(Ok(_)) | None => transcript.to_owned(),
        Some(Err(message)) => {
            emit(Event::CleanupFailed(message));
            transcript.to_owned()
        }
    }
}

enum Recorded {
    Samples(Vec<f32>),
    Cancelled,
    Failed(State),
}

fn record(start: &mut Start, control: &Control) -> Recorded {
    let receiver = match start.source.start(start.device.as_deref()) {
        Ok(receiver) => receiver,
        Err(error) => {
            let action =
                (error.code == ErrorCode::MicrophoneBlocked).then_some(ErrorAction::Settings);
            return Recorded::Failed(State::failed(
                error.message,
                Some(action.unwrap_or(ErrorAction::Retry)),
                Some(error.code),
            ));
        }
    };
    (start.emit)(Event::Phase(Phase::Recording));
    let mut samples: Vec<f32> = Vec::new();
    let preview = start.preview && start.backend.can_preview(&start.options);
    let mut next_preview = Instant::now() + PREVIEW_EVERY;
    let mut committed = String::new();
    let mut window_start = 0usize;
    let outcome = loop {
        if cancelled(control) {
            break Recorded::Cancelled;
        }
        if control.stop.load(Ordering::SeqCst) {
            break Recorded::Samples(Vec::new());
        }
        match receiver.recv_timeout(Duration::from_millis(30)) {
            Ok(AudioEvent::Samples(chunk)) => {
                samples.extend(chunk);
            }
            Ok(AudioEvent::Level(level)) => (start.emit)(Event::Level(level)),
            Ok(AudioEvent::Failed(error)) => {
                break Recorded::Failed(State::failed(
                    error.message,
                    Some(ErrorAction::Retry),
                    Some(error.code),
                ));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                break Recorded::Failed(State::failed(
                    "The microphone disconnected.",
                    Some(ErrorAction::Retry),
                    Some(ErrorCode::MicrophoneDisconnected),
                ));
            }
        }
        if preview && Instant::now() >= next_preview && samples.len() > window_start + 8_000 {
            // A preview ends early when the recording is stopped or cancelled.
            if let Some(text) =
                start
                    .backend
                    .preview(&samples[window_start..], &start.options, &control.abort)
            {
                let mut last_preview = text.trim().to_owned();
                if samples.len() - window_start >= PREVIEW_WINDOW {
                    if !committed.is_empty() && !last_preview.is_empty() {
                        committed.push(' ');
                    }
                    committed.push_str(&last_preview);
                    last_preview.clear();
                    window_start = samples.len();
                }
                (start.emit)(Event::Preview {
                    committed: committed.clone(),
                    tentative: if committed.is_empty() || last_preview.is_empty() {
                        last_preview.clone()
                    } else {
                        format!(" {last_preview}")
                    },
                });
            }
            next_preview = Instant::now() + PREVIEW_EVERY;
        }
    };
    start.source.stop();
    // What the device had already captured when the person stopped still counts.
    let mut tail = Vec::new();
    while let Ok(event) = receiver.try_recv() {
        if let AudioEvent::Samples(chunk) = event {
            tail.extend(chunk);
        }
    }
    match outcome {
        Recorded::Samples(_) => {
            samples.extend(tail);
            Recorded::Samples(samples)
        }
        other => other,
    }
}

// ---- where the transcript lands -----------------------------------------------------------

/// The draft a recording belongs to, with the selection the transcript goes into (byte offsets
/// on character boundaries).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftSnapshot {
    pub owner: String,
    pub text: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Commit {
    /// Replace `start..end` of the draft with `insertion`; `text` is the draft afterwards and
    /// `cursor` where the caret goes.
    Commit {
        text: String,
        cursor: usize,
        start: usize,
        end: usize,
        insertion: String,
    },
    /// The draft is gone or belongs to someone else now.
    Stale,
    /// The transcript was empty.
    Empty,
}

/// Scripts whose words are separated by spaces; automatic language spaces only these.
const WORD_SCRIPTS: &str = r"\p{Script=Latin}\p{Script=Cyrillic}\p{Script=Greek}\p{Script=Hebrew}\p{Script=Hangul}\p{Script=Bengali}\p{Script=Devanagari}\p{Script=Arabic}";
const SENTENCE_MARKS: &str = r".!?,:;)\]}'\u{22}।॥؟،؛۔";

/// T3's boundary tests of `resolveTranscriptCommit`.
struct Edges {
    mark: Regex,
    left_auto: Regex,
    left_plain: Regex,
    right_auto: Regex,
    right_plain: Regex,
    closes: Regex,
    closes_fr: Regex,
    opens: Regex,
    opens_fr: Regex,
    first_word: Regex,
    last_word: Regex,
    punct_first: Regex,
}

static EDGES: LazyLock<Edges> = LazyLock::new(|| {
    let re = |p: String| Regex::new(&p).expect("a fixed pattern");
    let w = WORD_SCRIPTS;
    let m = SENTENCE_MARKS;
    Edges {
        mark: re(r"^\p{M}$".into()),
        // (?![\p{M}\p{Pd}]) keeps a Hebrew maqaf, a dash, joined to the next word.
        left_auto: re(format!(r"(?:(?![\p{{M}}\p{{Pd}}])[{w}0-9]\p{{M}}*|[{m}])$")),
        left_plain: re(format!(r"(?:\p{{L}}|\p{{M}}|\p{{N}}|[{m}])$")),
        right_auto: re(format!(r"^(?:[(\[{{'\u{{22}}]|(?!\p{{P}})[{w}0-9])")),
        right_plain: re(r"^[\p{L}\p{M}\p{N}(\[{'\u{22}]".into()),
        closes: re(r"[^\s\p{Ps}\p{Pi}](?:[\u{201C}\u{201D}«»‹›…]|[\u{A0}\u{202F}][»›])$".into()),
        closes_fr: re(r"(?:[^\s\p{Ps}\p{Pi}](?:[\u{201C}\u{201D}»›…]|\p{Zs}[»›])|[«‹])$".into()),
        opens: re(r"^(?:[\u{201C}\u{201D}«»‹›„]|[«‹][\u{A0}\u{202F}])[\p{L}\p{N}]".into()),
        opens_fr: re(r"^(?:[\u{201C}\u{201D}«»‹›„]|[«‹]\p{Zs})[\p{L}\p{N}]".into()),
        first_word: re(format!(r"^(?!\p{{P}})[{w}\p{{N}}]")),
        last_word: re(format!(r"(?![\p{{M}}\p{{Pd}}])[{w}\p{{N}}]\p{{M}}*$")),
        punct_first: re(r"^\p{P}".into()),
    }
});

const SPACELESS: [&str; 8] = ["ja", "zh", "cmn", "yue", "th", "lo", "km", "my"];

fn floor(text: &str, mut at: usize) -> usize {
    at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn ceil(text: &str, mut at: usize) -> usize {
    at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at += 1;
    }
    at
}

/// Where `position` in `before` lands in `text`, placed after anything inserted at it (T3's
/// `mapPosition`).
fn map_position(before: &str, text: &str, position: usize, suffix_first: bool) -> usize {
    let (b, t) = (before.as_bytes(), text.as_bytes());
    let shared = b.len().min(t.len());
    let mut prefix = 0usize;
    let mut suffix = 0usize;
    let scan_suffix = |suffix: &mut usize, limit: usize| {
        while *suffix < limit && b[b.len() - 1 - *suffix] == t[t.len() - 1 - *suffix] {
            *suffix += 1;
        }
    };
    if suffix_first {
        scan_suffix(&mut suffix, shared);
    }
    while prefix < shared - suffix && b[prefix] == t[prefix] {
        prefix += 1;
    }
    // Matching is per byte; never let a boundary split a character.
    prefix = floor(before, prefix);
    if !suffix_first {
        scan_suffix(&mut suffix, shared - prefix);
    }
    suffix = before.len() - ceil(before, before.len() - suffix);
    if position < prefix {
        return position;
    }
    if position >= before.len() - suffix {
        return position + text.len() - before.len();
    }
    text.len() - suffix
}

/// T3's `resolveTranscriptCommit`: where the transcript goes in the draft as it is now. An edit
/// made while recording (a citation, a paste) is never replaced.
pub fn resolve_commit(
    captured: &DraftSnapshot,
    current: Option<&DraftSnapshot>,
    transcript: &str,
    locale: &str,
) -> Commit {
    let Some(current) = current.filter(|c| c.owner == captured.owner) else {
        return Commit::Stale;
    };
    let replacement = transcript.trim();
    if replacement.is_empty() {
        return Commit::Empty;
    }
    let text = &current.text;
    let unchanged = *text == captured.text;
    let end = if unchanged {
        captured.end
    } else {
        // The edit's position is ambiguous over repeated text, so insert after the selection
        // under both extreme alignments.
        map_position(&captured.text, text, captured.end, false).max(map_position(
            &captured.text,
            text,
            captured.end,
            true,
        ))
    };
    let end = floor(text, end);
    let start = if unchanged {
        floor(text, captured.start)
    } else {
        end
    };
    let language = locale.split(['-', '_']).next().unwrap_or("").to_lowercase();
    let mut insertion = replacement.to_owned();
    if start == end && !SPACELESS.contains(&language.as_str()) {
        let auto = language == "auto";
        let edges = &*EDGES;
        // Bengali and Devanagari vowel signs are marks, so a caret just after one sits on its base.
        let chars: Vec<char> = text[..start].chars().collect();
        let mut left_base = chars.len();
        while left_base > 0
            && edges
                .mark
                .is_match(&chars[left_base - 1].to_string())
                .unwrap_or(false)
        {
            left_base -= 1;
        }
        let left: String = chars[left_base.saturating_sub(3)..].iter().collect();
        let right: String = text[start..].chars().take(3).collect();
        let hit = |re: &fancy_regex::Regex, s: &str| re.is_match(s).unwrap_or(false);
        let left_edge = if auto {
            hit(&edges.left_auto, &left)
        } else {
            hit(&edges.left_plain, &left)
        };
        let right_edge = if auto {
            hit(&edges.right_auto, &right)
        } else {
            hit(&edges.right_plain, &right)
        };
        // Curly quotes and guillemets point either way across languages, so a mark closes when it
        // hugs the text before it and opens when it hugs the text after. French spaces them.
        let french = language == "fr";
        let closes = hit(
            if french {
                &edges.closes_fr
            } else {
                &edges.closes
            },
            &left,
        );
        let opens = hit(
            if french {
                &edges.opens_fr
            } else {
                &edges.opens
            },
            &right,
        );
        let left_needs = (!auto || hit(&edges.first_word, replacement))
            && (left_edge || (closes && !hit(&edges.punct_first, replacement)))
            && right.chars().next().is_none_or(char::is_whitespace);
        let right_needs = (!auto || hit(&edges.last_word, replacement))
            && (right_edge || opens)
            && left.chars().last().is_none_or(char::is_whitespace);
        insertion = format!(
            "{}{replacement}{}",
            if left_needs { " " } else { "" },
            if right_needs { " " } else { "" }
        );
    }
    let mut result = String::with_capacity(text.len() + insertion.len());
    result.push_str(&text[..start]);
    result.push_str(&insertion);
    result.push_str(&text[end..]);
    Commit::Commit {
        text: result,
        cursor: start + insertion.len(),
        start,
        end,
        insertion,
    }
}

/// Shares one microphone across the app: only one dictation runs at a time (T3's
/// `acquireSession`).
#[derive(Clone, Default)]
pub struct Lock(Arc<Mutex<bool>>);

impl Lock {
    pub fn try_acquire(&self) -> Option<LockGuard> {
        let mut held = self.0.lock().ok()?;
        if *held {
            return None;
        }
        *held = true;
        Some(LockGuard(self.0.clone()))
    }
}

pub struct LockGuard(Arc<Mutex<bool>>);

impl Drop for LockGuard {
    fn drop(&mut self) {
        if let Ok(mut held) = self.0.lock() {
            *held = false;
        }
    }
}

/// Shorthand for the channel a UI listens on.
pub fn channel() -> (Sender<Event>, Receiver<Event>) {
    std::sync::mpsc::channel()
}

#[cfg(test)]
mod tests;
