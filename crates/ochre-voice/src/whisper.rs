//! Local transcription with whisper.cpp through `whisper-rs`, on a worker thread of its own so
//! the model stays loaded between dictations and unloads after the idle time the person chose
//! (T3's `SpeechService.ts` unload timer and its `native.ts` worker).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use crate::dictation::{Backend, ErrorCode, Failure};
use crate::models::{Model, Progress, Store};
use crate::options::TranscriptionOptions;
use crate::{filler, gate, language, words};

/// T3's `SpeechModelUnloadTimeout`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unload {
    Never,
    Immediately,
    #[serde(rename = "min_2")]
    Min2,
    #[serde(rename = "min_5")]
    Min5,
    #[serde(rename = "min_10")]
    Min10,
    #[default]
    #[serde(rename = "min_15")]
    Min15,
    #[serde(rename = "hour_1")]
    Hour1,
}

impl Unload {
    pub const ALL: [Unload; 7] = [
        Unload::Never,
        Unload::Immediately,
        Unload::Min2,
        Unload::Min5,
        Unload::Min10,
        Unload::Min15,
        Unload::Hour1,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Unload::Never => "never",
            Unload::Immediately => "immediately",
            Unload::Min2 => "min_2",
            Unload::Min5 => "min_5",
            Unload::Min10 => "min_10",
            Unload::Min15 => "min_15",
            Unload::Hour1 => "hour_1",
        }
    }

    pub fn from_id(id: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|u| u.id() == id)
            .unwrap_or_default()
    }

    /// How long the model sits idle before it unloads; `None` keeps it.
    pub fn after(self) -> Option<Duration> {
        match self {
            Unload::Never => None,
            Unload::Immediately => Some(Duration::ZERO),
            Unload::Min2 => Some(Duration::from_secs(2 * 60)),
            Unload::Min5 => Some(Duration::from_secs(5 * 60)),
            Unload::Min10 => Some(Duration::from_secs(10 * 60)),
            Unload::Min15 => Some(Duration::from_secs(15 * 60)),
            Unload::Hour1 => Some(Duration::from_secs(60 * 60)),
        }
    }
}

/// Whether the engine may use a graphics card (`auto`) or never (`cpu`). This build has no GPU
/// backend unless it was built with the `gpu` feature.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Acceleration {
    #[default]
    Auto,
    Cpu,
}

impl Acceleration {
    pub fn id(self) -> &'static str {
        match self {
            Acceleration::Auto => "auto",
            Acceleration::Cpu => "cpu",
        }
    }

    pub fn from_id(id: &str) -> Self {
        if id == "cpu" { Self::Cpu } else { Self::Auto }
    }

    /// Whether this build can use a graphics card at all.
    pub const GPU_BUILT: bool = cfg!(feature = "gpu");

    fn use_gpu(self) -> bool {
        Self::GPU_BUILT && self == Acceleration::Auto
    }
}

struct Job {
    path: PathBuf,
    acceleration: Acceleration,
    samples: Vec<f32>,
    language: Option<String>,
    translate: bool,
    prompt: Option<String>,
    abort: Arc<AtomicBool>,
    reply: Sender<Result<String, String>>,
}

enum Message {
    Run(Job),
    Load {
        path: PathBuf,
        acceleration: Acceleration,
        reply: Sender<Result<(), String>>,
    },
    Unload,
    SetIdle(Unload),
}

/// The loaded model and what it was loaded for.
struct Loaded {
    path: PathBuf,
    acceleration: Acceleration,
    context: WhisperContext,
}

static HOOKS: Once = Once::new();

fn load(path: &std::path::Path, acceleration: Acceleration) -> Result<Loaded, String> {
    HOOKS.call_once(whisper_rs::install_logging_hooks);
    let mut params = WhisperContextParameters::default();
    params.use_gpu(acceleration.use_gpu());
    let context = WhisperContext::new_with_params(path, params)
        .map_err(|e| format!("Could not load the speech model: {e}"))?;
    Ok(Loaded {
        path: path.to_path_buf(),
        acceleration,
        context,
    })
}

fn infer(loaded: &Loaded, job: &Job) -> Result<String, String> {
    let mut state = loaded
        .context
        .create_state()
        .map_err(|e| format!("Could not prepare the speech model: {e}"))?;
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
    params.set_n_threads(threads as i32);
    params.set_language(Some(job.language.as_deref().unwrap_or("auto")));
    params.set_translate(job.translate);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params.set_no_timestamps(true);
    params.set_suppress_blank(true);
    params.set_suppress_nst(true);
    params.set_no_context(true);
    if let Some(prompt) = &job.prompt {
        params.set_initial_prompt(prompt);
    }
    let abort = job.abort.clone();
    params.set_abort_callback_safe::<_, Box<dyn FnMut() -> bool>>(Box::new(move || {
        abort.load(Ordering::Relaxed)
    })
        as Box<dyn FnMut() -> bool>);
    state
        .full(params, &job.samples)
        .map_err(|e| format!("Transcription failed: {e}"))?;
    if job.abort.load(Ordering::Relaxed) {
        return Err("cancelled".into());
    }
    let mut text = String::new();
    for segment in state.as_iter() {
        let piece = segment.to_str_lossy().map_err(|e| e.to_string())?;
        if let Some(kept) = keep_segment(&piece, segment.no_speech_probability()) {
            if !text.is_empty() && !kept.starts_with(char::is_whitespace) {
                text.push(' ');
            }
            text.push_str(&kept);
        }
    }
    Ok(text.trim().to_owned())
}

/// A segment without speech: whisper writes `[BLANK_AUDIO]`, `(music)` and the like for it.
pub fn keep_segment(piece: &str, no_speech: f32) -> Option<String> {
    let trimmed = piece.trim();
    if trimmed.is_empty() {
        return None;
    }
    let annotation = (trimmed.starts_with('[') && trimmed.ends_with(']'))
        || (trimmed.starts_with('(') && trimmed.ends_with(')'))
        || (trimmed.starts_with('*') && trimmed.ends_with('*') && trimmed.len() > 2);
    if annotation || no_speech > 0.9 {
        return None;
    }
    Some(piece.to_owned())
}

fn worker(receiver: Receiver<Message>, loaded_flag: Arc<AtomicBool>) {
    let mut loaded: Option<Loaded> = None;
    let mut idle = Unload::default();
    let mut last_used = Instant::now();
    loop {
        let message = match (idle.after(), loaded.is_some()) {
            (Some(after), true) => {
                let deadline = last_used + after;
                match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(message) => message,
                    Err(RecvTimeoutError::Timeout) => {
                        loaded = None;
                        loaded_flag.store(false, Ordering::SeqCst);
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
            _ => match receiver.recv() {
                Ok(message) => message,
                Err(_) => return,
            },
        };
        let ensure =
            |loaded: &mut Option<Loaded>, path: &PathBuf, acceleration| -> Result<(), String> {
                if loaded
                    .as_ref()
                    .is_some_and(|l| l.path == *path && l.acceleration == acceleration)
                {
                    return Ok(());
                }
                *loaded = None;
                *loaded = Some(load(path, acceleration)?);
                Ok(())
            };
        match message {
            Message::Load {
                path,
                acceleration,
                reply,
            } => {
                let result = ensure(&mut loaded, &path, acceleration);
                loaded_flag.store(loaded.is_some(), Ordering::SeqCst);
                last_used = Instant::now();
                let _ = reply.send(result);
            }
            Message::Run(job) => {
                let result = ensure(&mut loaded, &job.path, job.acceleration)
                    .and_then(|()| infer(loaded.as_ref().expect("just loaded"), &job));
                loaded_flag.store(loaded.is_some(), Ordering::SeqCst);
                last_used = Instant::now();
                if idle == Unload::Immediately {
                    loaded = None;
                    loaded_flag.store(false, Ordering::SeqCst);
                }
                let _ = job.reply.send(result);
            }
            Message::Unload => {
                loaded = None;
                loaded_flag.store(false, Ordering::SeqCst);
            }
            Message::SetIdle(next) => {
                idle = next;
                if idle == Unload::Immediately && loaded.is_some() {
                    loaded = None;
                    loaded_flag.store(false, Ordering::SeqCst);
                }
            }
        }
    }
}

/// The local engine: one worker thread, one model loaded at a time.
pub struct Engine {
    sender: Mutex<Sender<Message>>,
    loaded: Arc<AtomicBool>,
    /// Jobs queued or running, so a preview never queues behind another.
    busy: AtomicUsize,
}

impl Default for Engine {
    fn default() -> Self {
        let (sender, receiver) = channel();
        let loaded = Arc::new(AtomicBool::new(false));
        let flag = loaded.clone();
        let _ = std::thread::Builder::new()
            .name("ochre-whisper".into())
            .spawn(move || worker(receiver, flag));
        Self {
            sender: Mutex::new(sender),
            loaded,
            busy: AtomicUsize::new(0),
        }
    }
}

impl Engine {
    fn send(&self, message: Message) -> bool {
        self.sender.lock().is_ok_and(|s| s.send(message).is_ok())
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded.load(Ordering::SeqCst)
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst) > 0
    }

    pub fn set_unload(&self, unload: Unload) {
        self.send(Message::SetIdle(unload));
    }

    pub fn unload(&self) {
        self.send(Message::Unload);
    }

    /// Loads the model now; waits for it, polling `cancel`.
    pub fn load(
        &self,
        path: &std::path::Path,
        acceleration: Acceleration,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        let (reply, answer) = channel();
        if !self.send(Message::Load {
            path: path.to_path_buf(),
            acceleration,
            reply,
        }) {
            return Err("The speech engine stopped.".into());
        }
        loop {
            match answer.recv_timeout(Duration::from_millis(40)) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Timeout) if cancel.load(Ordering::SeqCst) => {
                    return Err("cancelled".into());
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("The speech engine stopped.".into());
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &self,
        path: &std::path::Path,
        acceleration: Acceleration,
        samples: Vec<f32>,
        language: Option<String>,
        translate: bool,
        prompt: Option<String>,
        cancel: &AtomicBool,
    ) -> Result<String, String> {
        let (reply, answer) = channel();
        let abort = Arc::new(AtomicBool::new(false));
        self.busy.fetch_add(1, Ordering::SeqCst);
        let sent = self.send(Message::Run(Job {
            path: path.to_path_buf(),
            acceleration,
            samples,
            language,
            translate,
            prompt,
            abort: abort.clone(),
            reply,
        }));
        let result = if sent {
            loop {
                match answer.recv_timeout(Duration::from_millis(40)) {
                    Ok(result) => break result,
                    Err(RecvTimeoutError::Timeout) => {
                        if cancel.load(Ordering::SeqCst) {
                            abort.store(true, Ordering::SeqCst);
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        break Err("The speech engine stopped.".into());
                    }
                }
            }
        } else {
            Err("The speech engine stopped.".into())
        };
        self.busy.fetch_sub(1, Ordering::SeqCst);
        result
    }
}

/// The settings a local transcription needs, read when a dictation starts.
#[derive(Clone)]
pub struct Local {
    pub engine: Arc<Engine>,
    pub store: Store,
    pub model: Model,
    pub acceleration: Acceleration,
}

impl Local {
    fn language(&self, options: &TranscriptionOptions) -> String {
        language::effective(&self.model.languages(), &options.language)
    }

    fn translates(&self, options: &TranscriptionOptions) -> bool {
        options.translate_to_english
            && self.model.supports_translation
            && self.language(options) != "en"
    }

    fn infer(
        &self,
        samples: Vec<f32>,
        options: &TranscriptionOptions,
        cancel: &AtomicBool,
    ) -> Result<String, Failure> {
        let path = self
            .store
            .installed_path(&self.model, None)
            .ok_or_else(|| {
                Failure::new("The speech model is not installed.").with_code(ErrorCode::Unavailable)
            })?;
        let language = self.language(options);
        let translate = self.translates(options);
        let terms: Vec<String> = options
            .custom_words
            .iter()
            .map(|w| w.term.clone())
            .collect();
        let recognition = words::recognition_words(&options.hints, &terms);
        let prompt = (!translate && !recognition.is_empty()).then(|| recognition.join(", "));
        let text = self
            .engine
            .run(
                &path,
                self.acceleration,
                samples,
                (language != "auto").then(|| language.clone()),
                translate,
                prompt,
                cancel,
            )
            .map_err(|e| Failure::new(e).with_code(ErrorCode::TranscriptionFailed))?;
        let corrector = words::Corrector::new(&terms, &options.custom_words);
        let corrected = corrector.correct(&text);
        let spoken = if translate {
            Some("en".to_owned())
        } else {
            (language != "auto").then_some(language)
        };
        Ok(if options.remove_filler_words {
            filler::remove_filler_words(
                &corrected,
                spoken.as_deref(),
                options.correction_word.as_deref(),
            )
        } else {
            corrected
        }
        .trim()
        .to_owned())
    }
}

impl Backend for Local {
    fn locale(&self, options: &TranscriptionOptions) -> String {
        if self.translates(options) {
            "en".into()
        } else {
            self.language(options)
        }
    }

    fn prepare(&self, cancel: &AtomicBool) -> Result<(), Failure> {
        let progress = Progress::default();
        let path = self
            .store
            .installed_path(&self.model, Some(&progress))
            .ok_or_else(|| {
                Failure::new("The speech model is not installed.").with_code(ErrorCode::Unavailable)
            })?;
        self.engine
            .load(&path, self.acceleration, cancel)
            .map_err(|e| Failure::new(e).with_code(ErrorCode::StartFailed))
    }

    fn transcribe(
        &self,
        samples: &[f32],
        options: &TranscriptionOptions,
        cancel: &AtomicBool,
    ) -> Result<String, Failure> {
        let speech = if options.silence_filtering {
            gate::filter_silence(samples)
        } else {
            samples.to_vec()
        };
        if speech.is_empty() {
            return Ok(String::new());
        }
        self.infer(speech, options, cancel)
    }

    fn can_preview(&self, _: &TranscriptionOptions) -> bool {
        true
    }

    fn preview(
        &self,
        samples: &[f32],
        options: &TranscriptionOptions,
        cancel: &AtomicBool,
    ) -> Option<String> {
        // A preview never waits behind another job.
        if self.engine.is_busy() {
            return None;
        }
        let speech = if options.silence_filtering {
            gate::filter_silence(samples)
        } else {
            samples.to_vec()
        };
        if speech.len() < 8_000 {
            return Some(String::new());
        }
        self.infer(speech, options, cancel).ok()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn sound_annotations_are_dropped() {
        assert_eq!(keep_segment(" [BLANK_AUDIO]", 0.1), None);
        assert_eq!(keep_segment(" (music)", 0.1), None);
        assert_eq!(keep_segment(" *sigh*", 0.1), None);
        assert_eq!(keep_segment("   ", 0.1), None);
        assert_eq!(keep_segment(" hello", 0.95), None);
        assert_eq!(
            keep_segment(" hello (there)", 0.1).as_deref(),
            Some(" hello (there)")
        );
    }

    #[test]
    fn unload_times_follow_t3() {
        assert_eq!(Unload::default(), Unload::Min15);
        assert_eq!(Unload::Never.after(), None);
        assert_eq!(Unload::Immediately.after(), Some(Duration::ZERO));
        assert_eq!(Unload::Min2.after(), Some(Duration::from_secs(120)));
        assert_eq!(Unload::Hour1.after(), Some(Duration::from_secs(3600)));
        for unload in Unload::ALL {
            assert_eq!(Unload::from_id(unload.id()), unload);
        }
        assert_eq!(serde_json::to_string(&Unload::Min15).unwrap(), "\"min_15\"");
    }

    #[test]
    fn this_build_has_no_gpu_backend_unless_asked() {
        assert_eq!(Acceleration::GPU_BUILT, cfg!(feature = "gpu"));
        assert_eq!(Acceleration::from_id("cpu"), Acceleration::Cpu);
        assert_eq!(Acceleration::from_id("anything"), Acceleration::Auto);
    }
}
