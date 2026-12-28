//! Voice input in the app (T3's `useEnvironmentSpeechInput.ts`, `voiceInputSession.ts`,
//! `useDictationShortcut.ts`): which draft a dictation belongs to, starting and finishing it,
//! the shortcut and its Hold mode, Send while recording, where the transcript lands, and the
//! settings the Voice page and the setup dialog change. The recording itself is `ochre-voice`.

use ochre_core::time::Instant;
use std::sync::Arc;

use ochre_i18n::{msg, t};
use ochre_voice::capture::{Microphones, list_microphones};
use ochre_voice::cleanup::{self, Draft};
use ochre_voice::cloud::Cloud;
use ochre_voice::dictation::{
    self, Backend, Cleanup, Commit, DraftSnapshot, ErrorAction, Event, Handle, Lock, LockGuard,
    Phase, Start, State,
};
use ochre_voice::mic::{self, Microphone};
use ochre_voice::models::{self, DownloadError, Store};
use ochre_voice::options::TranscriptionOptions;
use ochre_voice::shortcut::{self, Mode};
use ochre_voice::whisper::{Engine, Local};
use ochre_voice::words;
use ochre_wire::voice::Destination;
use rune::{KeyEvent, Tx};

use crate::app::{AppState, Incoming};
use crate::composer::{Pane, SendAs};

/// How many bars the waveform has (T3's `WAVEFORM_BAR_COUNT`).
pub(crate) const BARS: usize = 24;

/// How long the microphone test records (T3's `LOOPBACK_SECONDS`).
pub(crate) const LOOPBACK_SECONDS: u32 = 10;

const MODEL_TEST_OWNER: &str = "model-test";
const REVIEW_OWNER: &str = "review-draft";

/// The text field a dictation writes into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// A composer: the main thread's or a side chat's.
    Composer(Pane),
    /// The citation comment editor.
    Cite,
    /// A diff or file comment draft.
    Review,
    /// A pull request's comment box (T3's `PullRequestCommentForm`), by the detail's key.
    PrComment(String),
    /// A pull request's review summary (T3's `PullRequestReviewForm`).
    PrReview(String),
    /// A line comment draft in a pull request's diff (T3's `PullRequestReviewAnnotation`).
    PrLine(String),
    /// An issue's comment box (T3's `IssueCommentComposer`), by the issue's key.
    IssueComment(String),
    /// The Voice page's "Test model": the words appear in its box and go nowhere else.
    ModelTest,
}

/// What a message from a background thread tells the voice state.
pub(crate) enum Message {
    /// A session's event; the number is the session, so a cancelled one's late events drop.
    Dictation(u64, Event),
    /// A model download ended.
    Download {
        id: String,
        result: Result<(), DownloadError>,
    },
    Microphones(Result<Vec<Microphone>, String>),
    OpenRouterModels(Result<Vec<ochre_voice::cloud::Model>, ochre_voice::cloud::CloudError>),
    MicTest(u64, crate::voice_page::MicTestEvent),
    /// "Use existing" found a model file at the path (its id), or none.
    Linked(Result<String, ()>),
}

/// A shortcut key being held for Hold mode.
struct Press {
    since: Instant,
    mode: Mode,
    /// The chord's key, to see its release; `None` when it cannot be read (a press is then a
    /// toggle, as in T3's Toggle mode).
    key: Option<u32>,
    /// Released before the recording began: stop as soon as it does.
    stop_when_recording: bool,
}

/// The dictation in progress.
struct Running {
    id: u64,
    handle: Handle,
    target: Target,
    owner: String,
    captured: DraftSnapshot,
    _guard: LockGuard,
    /// Send was pressed while recording: submit once the transcript has landed (`true`: and
    /// send, for a citation comment).
    submit_after: Option<bool>,
    /// How a composer's message goes then.
    how: SendAs,
}

/// What the app keeps for voice input.
pub(crate) struct Voice {
    pub(crate) store: Store,
    pub(crate) engine: Arc<Engine>,
    pub(crate) cloud: Arc<Cloud>,
    lock: Lock,
    next_id: u64,
    running: Option<Running>,
    /// The state the pill shows, and the field it belongs to.
    pub(crate) state: State,
    shown_for: Option<Target>,
    /// The newest levels, oldest first.
    pub(crate) levels: [f32; BARS],
    pub(crate) preview: Option<(String, String)>,
    pub(crate) since: Option<Instant>,
    /// The recording whose transcription failed, with its owner, for "Retry transcription".
    retry: Option<(String, Arc<Vec<f32>>)>,
    press: Option<Press>,
    /// The key the shortcut was last pressed with (set while resolving bindings).
    pub(crate) last_key: std::cell::RefCell<Option<String>>,
    pub(crate) next_check: f64,
    /// The setup dialog and the Voice page's own state.
    pub(crate) setup: Option<crate::voice_page::Setup>,
    pub(crate) page: crate::voice_page::Page,
}

impl Voice {
    pub(crate) fn new(home: &std::path::Path) -> Self {
        Self {
            store: Store::new(home.join("speech").join("models")),
            engine: Arc::new(Engine::default()),
            cloud: Arc::new(Cloud::default()),
            lock: Lock::default(),
            next_id: 0,
            running: None,
            state: State::IDLE,
            shown_for: None,
            levels: [0.0; BARS],
            preview: None,
            since: None,
            retry: None,
            press: None,
            last_key: Default::default(),
            next_check: 0.0,
            setup: None,
            page: Default::default(),
        }
    }

    /// Listens with what `own`, this computer's, has: there is one microphone, and the models are
    /// downloaded once.
    pub(crate) fn share(&mut self, own: &Self) {
        self.store = own.store.clone();
        self.engine = own.engine.clone();
        self.cloud = own.cloud.clone();
        self.lock = own.lock.clone();
    }

    pub(crate) fn recording_seconds(&self) -> u64 {
        self.since.map_or(0, |s| s.elapsed().as_secs())
    }

    /// A dictation is under way (recording, transcribing or cleaning up).
    pub(crate) fn active(&self) -> bool {
        self.running.is_some() && self.state.blocks_submission()
    }

    /// Whether `target` is the field the running dictation writes into.
    pub(crate) fn owns(&self, target: &Target) -> bool {
        self.running.as_ref().is_some_and(|r| r.target == *target)
    }

    /// The state to show for `target`: the dictation's or its error, else idle.
    pub(crate) fn state_for(&self, target: &Target) -> State {
        if self.shown_for.as_ref() == Some(target) {
            self.state.clone()
        } else {
            State::IDLE
        }
    }

    /// Another field's dictation holds the microphone.
    pub(crate) fn busy_elsewhere(&self, target: &Target) -> bool {
        self.active() && !self.owns(target)
    }

    /// The live words of the dictation in `target`.
    pub(crate) fn preview_for(&self, target: &Target) -> Option<&(String, String)> {
        let showing =
            self.state.phase == Phase::Recording || self.state.phase == Phase::Transcribing;
        (self.owns(target) && showing)
            .then_some(self.preview.as_ref())
            .flatten()
    }
}

pub(crate) fn mode_label(mode: Mode) -> String {
    match mode {
        Mode::Auto => msg!("Auto", context = "dictation shortcut mode").text(),
        Mode::Hold => msg!(
            "Hold",
            context = "dictation shortcut mode: record while the key is held"
        )
        .text(),
        Mode::Toggle => msg!(
            "Toggle",
            context = "dictation shortcut mode: tap to start and stop"
        )
        .text(),
    }
}

pub(crate) fn mode_hint(mode: Mode) -> String {
    match mode {
        Mode::Auto => msg!("Tap to toggle, hold to talk").text(),
        Mode::Hold => msg!("Record while held").text(),
        Mode::Toggle => msg!("Tap to start, tap to stop").text(),
    }
}

/// T3's pill label of an error code (`VOICE_ERROR_LABELS`).
pub(crate) fn error_label(code: Option<dictation::ErrorCode>) -> String {
    use dictation::ErrorCode as C;
    match code {
        Some(C::MicrophoneBlocked) => msg!("Mic blocked").text(),
        Some(C::DraftUnavailable) => msg!("Draft unavailable").text(),
        Some(C::AlreadyRecording) => msg!("Already recording").text(),
        Some(C::Unavailable) => msg!("Voice input unavailable").text(),
        Some(C::StillTranscribing) => msg!("Still transcribing").text(),
        Some(C::LanguageUnsupported) => msg!("Language unsupported").text(),
        Some(C::StartFailed) => msg!("Couldn\u{2019}t start").text(),
        Some(C::Interrupted) => msg!("Recording interrupted").text(),
        Some(C::FinishFailed) => msg!("Couldn\u{2019}t finish").text(),
        Some(C::TranscriptionFailed) => msg!("Transcription failed").text(),
        Some(C::DraftChanged) => msg!("Draft changed").text(),
        Some(C::NoSpeech) => msg!("No speech heard").text(),
        Some(C::MicrophoneFailed) => msg!("Mic failed").text(),
        Some(C::MicrophoneDisconnected) => msg!("Mic disconnected").text(),
        None => t!("Voice input failed"),
    }
}

/// An error message in the UI language where T3 localizes it; anything else (a provider's
/// own message) as it came.
pub(crate) fn localized(message: &str) -> String {
    match message {
        "No speech was detected." => t!("No speech was detected."),
        "Could not start voice recording." => t!("Could not start voice recording."),
        "The microphone disconnected." => t!("The microphone disconnected."),
        "Microphone processing failed." => t!("Microphone processing failed."),
        "Microphone access is required for voice input." => {
            t!("Microphone access is required for voice input.")
        }
        "This draft is no longer available." => t!("This draft is no longer available."),
        "Could not transcribe this recording." => t!("Could not transcribe this recording."),
        "Could not prepare voice transcription." => t!("Could not prepare voice transcription."),
        "Voice transcription is not available." => t!("Voice transcription is not available."),
        "The draft changed while voice input was running. The transcript was not added." => {
            t!("The draft changed while voice input was running. The transcript was not added.")
        }
        other => other.to_owned(),
    }
}

impl AppState {
    // ---- the fields a dictation can write into ----

    /// Where the draft of `target` is kept; changes when its editor shows something else.
    fn voice_owner(&mut self, target: &Target) -> Option<String> {
        match target {
            Target::Composer(None) => self.draft_key().map(|k| format!("composer:{k}")),
            Target::Composer(Some(id)) => Some(format!("side:{id}")),
            Target::Cite => self
                .cite_editor
                .as_ref()
                .map(|c| format!("cite:{}", c.link)),
            Target::Review => self.review_draft.as_ref().map(|_| REVIEW_OWNER.to_owned()),
            Target::PrComment(k) => self
                .pr
                .details
                .contains_key(k)
                .then(|| format!("pr-comment:{k}")),
            Target::PrReview(k) => self
                .pr
                .details
                .contains_key(k)
                .then(|| format!("pr-review:{k}")),
            Target::PrLine(k) => self
                .pr
                .details
                .get(k)
                .and_then(|v| v.code.open.as_ref())
                .map(|o| {
                    format!(
                        "pr-line:{k}:{}:{}",
                        o.range.file,
                        crate::pr_code::line_number(&o.range).0
                    )
                }),
            Target::IssueComment(k) => self
                .issues
                .details
                .contains_key(k)
                .then(|| format!("issue-comment:{k}")),
            Target::ModelTest => Some(MODEL_TEST_OWNER.to_owned()),
        }
    }

    fn voice_read(&mut self, target: &Target) -> Option<DraftSnapshot> {
        let owner = self.voice_owner(target)?;
        let snapshot = |edit: &rune::TextEdit| {
            let (start, end) = edit.range();
            DraftSnapshot {
                owner: owner.clone(),
                text: edit.text.clone(),
                start,
                end,
            }
        };
        match target {
            Target::Composer(pane) => self.as_pane(pane, |s| Some(snapshot(&s.cs().edit))),
            Target::Cite => self.cite_editor.as_ref().map(|c| snapshot(&c.edit)),
            Target::Review => self.review_draft.as_ref().map(|d| snapshot(&d.edit)),
            Target::PrComment(k) => self.pr_view_mut(k).map(|v| snapshot(&v.composer.comment)),
            Target::PrReview(k) => self.pr_view_mut(k).map(|v| snapshot(&v.composer.summary)),
            Target::PrLine(k) => self
                .pr_view_mut(k)
                .and_then(|v| v.code.open.as_ref())
                .map(|o| snapshot(&o.edit)),
            Target::IssueComment(k) => self.issue_view_mut(k).map(|v| snapshot(&v.comment)),
            Target::ModelTest => Some(DraftSnapshot {
                owner,
                text: String::new(),
                start: 0,
                end: 0,
            }),
        }
    }

    /// Puts the transcript in `target`.
    fn voice_insert(&mut self, target: &Target, commit: &Commit, tx: &mut Tx) {
        let Commit::Commit {
            start,
            end,
            insertion,
            ..
        } = commit
        else {
            return;
        };
        let place = |edit: &mut rune::TextEdit| {
            edit.set_selection(*start, *end);
            edit.insert(insertion);
        };
        match target {
            Target::Composer(pane) => {
                self.as_pane(pane, |s| {
                    place(&mut s.cs_mut().edit);
                    s.composer_changed();
                });
                tx.focus(crate::composer::key(pane, "composer"), false);
            }
            Target::Cite => {
                if let Some(editor) = &mut self.cite_editor {
                    place(&mut editor.edit);
                }
                tx.focus(crate::review_ui::CITE_INPUT, false);
            }
            Target::Review => {
                if let Some(draft) = &mut self.review_draft {
                    place(&mut draft.edit);
                }
                tx.focus(crate::review_ui::INPUT, false);
            }
            Target::PrComment(k) => {
                if let Some(v) = self.pr_view_mut(k) {
                    place(&mut v.composer.comment);
                }
                tx.focus("pr-comment-input", false);
            }
            Target::PrReview(k) => {
                if let Some(v) = self.pr_view_mut(k) {
                    place(&mut v.composer.summary);
                }
                tx.focus("pr-review-summary", false);
            }
            Target::PrLine(k) => {
                if let Some(open) = self.pr_view_mut(k).and_then(|v| v.code.open.as_mut()) {
                    place(&mut open.edit);
                }
                tx.focus("pr-draft-input", false);
            }
            Target::IssueComment(k) => {
                if let Some(v) = self.issue_view_mut(k) {
                    place(&mut v.comment);
                }
                tx.focus("issue-comment-input", false);
            }
            Target::ModelTest => {
                self.voice.page.test.transcript = Some(insertion.trim().to_owned());
            }
        }
    }

    // ---- availability ----

    pub(crate) fn voice_destination(&self) -> &Destination {
        &self.settings.voice.destination
    }

    /// Whether `target` shows a microphone button. A composer offers it before any destination
    /// is chosen (its first use opens Voice settings); a smaller field only once one is.
    pub(crate) fn voice_available(&self, target: &Target) -> bool {
        let chosen = *self.voice_destination() != Destination::Off;
        let offers = matches!(target, Target::Composer(_)) || chosen;
        self.voice_allowed() && offers && !self.voice.busy_elsewhere(target)
    }

    /// Whether this window may listen at all: its platform can, and the settings that say to what
    /// and where the sound goes are this computer's.
    pub(crate) fn voice_allowed(&self) -> bool {
        self.platform.capabilities().dictation && self.own_look()
    }

    // ---- start, stop, cancel ----

    fn voice_backend(&self) -> Result<Arc<dyn Backend>, String> {
        let v = &self.settings.voice;
        match &v.destination {
            Destination::Off => Err(t!("Voice transcription is not available.")),
            Destination::Local => {
                let model = models::find(&v.model_id)
                    .or_else(|| models::find(models::DEFAULT_MODEL_ID))
                    .ok_or_else(|| t!("Voice transcription is not available."))?;
                Ok(Arc::new(Local {
                    engine: self.voice.engine.clone(),
                    store: self.voice.store.clone(),
                    model,
                    acceleration: v.acceleration,
                }))
            }
            // This computer's host holds the key and makes the request (ADR-033).
            Destination::Cloud { provider, model } => Ok(Arc::new(HostCloud {
                client: self.client.here().clone(),
                provider: *provider,
                model: model.clone(),
            })),
        }
    }

    /// The project of the draft `target` is in: its dictionary and name steer recognition.
    fn voice_project(&mut self, target: &Target) -> Option<ochre_core::ProjectId> {
        let pane = match target {
            Target::Composer(pane) => pane.clone(),
            _ => None,
        };
        self.as_pane(&pane, |s| {
            s.view()
                .map(|v| v.summary.thread.project_id.clone())
                .or_else(|| s.draft_project.clone())
        })
    }

    fn voice_options(&mut self, target: &Target) -> TranscriptionOptions {
        let project = self.voice_project(target);
        let settings = match &project {
            Some(p) => self.settings.for_project(p.as_str()),
            None => self.settings.clone(),
        };
        let v = &settings.voice;
        let cleanup = v.cleanup && *target != Target::ModelTest;
        let cue = if cleanup {
            v.correction_word.trim()
        } else {
            ""
        };
        let name = project
            .as_ref()
            .and_then(|p| self.projects.iter().find(|x| &x.id == p))
            .map(|p| p.name.clone())
            .unwrap_or_default();
        let (custom_words, hints) =
            words::resolve_vocabulary(&v.custom_words, &v.project_words, &[cue.to_owned(), name]);
        TranscriptionOptions {
            language: v.language.clone(),
            translate_to_english: v.translate_to_english,
            custom_words,
            hints,
            remove_filler_words: v.remove_filler_words,
            correction_word: (!cue.is_empty()).then(|| cue.to_owned()),
            silence_filtering: v.silence_filtering,
        }
    }

    /// The microphone to record from: the first connected one in the priority list.
    fn voice_microphone(&mut self) -> Option<String> {
        let devices = list_microphones().unwrap_or_default();
        let current = mic::order(&self.settings.voice.microphones);
        let remembered = mic::remember(&current, &devices);
        if remembered != current {
            self.settings.voice.microphones = remembered.clone();
            self.save_settings();
        }
        mic::preferred_id(&remembered, &devices)
    }

    fn voice_cleanup(
        &mut self,
        target: &Target,
        options: &TranscriptionOptions,
    ) -> Option<Cleanup> {
        let v = &self.settings.voice;
        if !v.cleanup || *target == Target::ModelTest {
            return None;
        }
        let instructions = v.cleanup_prompt.instructions();
        let cue = options.correction_word.clone().unwrap_or_default();
        let aliases = options.custom_words.clone();
        let client = self.client.here().clone();
        let draft = self.voice_read(target)?;
        let chars = |bytes: usize| draft.text[..bytes.min(draft.text.len())].chars().count();
        let context = cleanup::context(&Draft {
            start: chars(draft.start),
            end: chars(draft.end),
            text: draft.text.clone(),
        });
        Some(Arc::new(move |transcript, _skip| {
            let prompt = cleanup::prompt(&instructions, transcript, &context, &cue);
            let cleaned = client
                .call_sync::<ochre_wire::method::CleanTranscript>(
                    ochre_wire::voice::CleanTranscript { prompt },
                )
                .map_err(|e| e.message())?
                .text;
            Ok(words::apply_aliases(&cleaned, &aliases))
        }))
    }

    /// Starts a dictation into `target` (T3's `start`).
    pub(crate) fn voice_start(&mut self, target: Target, tx: &mut Tx) {
        if !self.voice_allowed() {
            return;
        }
        if self.voice.active() || !self.voice.state.can_start() && self.voice.running.is_some() {
            return;
        }
        // Before any destination is chosen the first gesture opens Voice settings.
        if *self.voice_destination() == Destination::Off {
            if matches!(target, Target::Composer(_)) {
                self.open_voice_settings();
            }
            return;
        }
        let fake = self.platform.voice_fake();
        let fake = fake.as_ref();
        if fake.is_none()
            && matches!(self.voice_destination(), Destination::Local)
            && !self.voice.store.is_ready(&self.voice_model())
        {
            self.open_voice_setup();
            return;
        }
        let Some(captured) = self.voice_read(&target) else {
            self.voice_fail(
                &target,
                State::failed(
                    t!("This draft is no longer available."),
                    Some(ErrorAction::Retry),
                    Some(dictation::ErrorCode::DraftUnavailable),
                ),
            );
            return;
        };
        let Some(guard) = self.voice.lock.try_acquire() else {
            self.voice_fail(
                &target,
                State::failed(
                    t!("Another voice recording is already active."),
                    Some(ErrorAction::Retry),
                    Some(dictation::ErrorCode::AlreadyRecording),
                ),
            );
            return;
        };
        let backend = match self.voice_backend() {
            // Headless checks of the interface: a scripted waveform and a fixed sentence.
            Ok(backend) => match fake {
                Some(fake) => Arc::new(ochre_voice::fake::FakeBackend {
                    text: fake.text.clone(),
                    delay: fake.delay,
                }) as Arc<dyn Backend>,
                None => backend,
            },
            Err(message) => {
                self.voice_fail(
                    &target,
                    State::failed(message, None, Some(dictation::ErrorCode::Unavailable)),
                );
                return;
            }
        };
        let options = self.voice_options(&target);
        let retry = self
            .voice
            .retry
            .take()
            .filter(|(owner, _)| *owner == captured.owner)
            .map(|(_, samples)| samples);
        let device = if retry.is_some() || fake.is_some() {
            None
        } else {
            self.voice_microphone()
        };
        let cleanup = self.voice_cleanup(&target, &options);
        self.voice.next_id += 1;
        let id = self.voice.next_id;
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let source: Box<dyn dictation::AudioSource> = if fake.is_some() {
            Box::new(ochre_voice::fake::FakeSource::default())
        } else {
            Box::new(Microphones::default())
        };
        let handle = dictation::spawn(Start {
            source,
            backend,
            options,
            device,
            cleanup,
            retry,
            preview: self.settings.voice.streaming,
            emit: Box::new(move |event| {
                let message = Message::Dictation(id, event);
                if sender.send(Incoming::Voice(Box::new(message))).is_ok() {
                    wake();
                }
            }),
        });
        self.voice.running = Some(Running {
            id,
            handle,
            owner: captured.owner.clone(),
            captured,
            target: target.clone(),
            _guard: guard,
            submit_after: None,
            how: SendAs::default(),
        });
        self.voice.shown_for = Some(target);
        self.voice.state = State::of(Phase::Preparing);
        self.voice.levels = [0.0; BARS];
        self.voice.preview = None;
        self.voice.since = None;
        tx.wake_after(std::time::Duration::from_millis(250));
    }

    pub(crate) fn voice_model(&self) -> models::Model {
        models::find(&self.settings.voice.model_id)
            .or_else(|| models::find(models::DEFAULT_MODEL_ID))
            .unwrap_or_else(|| models::catalog().remove(0))
    }

    fn voice_fail(&mut self, target: &Target, state: State) {
        self.voice.shown_for = Some(target.clone());
        self.voice.state = state;
    }

    /// Finish and transcribe (T3's `stop`).
    pub(crate) fn voice_stop(&mut self) {
        if self.voice.state.phase == Phase::Recording
            && let Some(running) = &self.voice.running
        {
            running.handle.stop();
        }
    }

    /// Discard everything (T3's `cancel`): also dismisses an error.
    pub(crate) fn voice_cancel(&mut self) {
        if let Some(running) = self.voice.running.take() {
            running.handle.cancel();
        }
        if self.voice.state.phase == Phase::Error {
            self.voice.retry = None;
        }
        self.voice.state = State::IDLE;
        self.voice.shown_for = None;
        self.voice.preview = None;
        self.voice.since = None;
        self.voice.press = None;
    }

    /// Another machine comes to the front: what was said so far still becomes text, in the draft
    /// it was said for.
    pub(crate) fn voice_leave(&mut self) {
        self.voice.press = None;
        self.mic_test_stop_all();
        match self.voice.state.phase {
            Phase::Recording => self.voice_stop(),
            Phase::Preparing => self.voice_cancel(),
            _ => {}
        }
    }

    pub(crate) fn voice_skip_cleanup(&mut self) {
        if self.voice.state.phase == Phase::PostProcessing
            && let Some(running) = &self.voice.running
        {
            running.handle.skip_cleanup();
        }
    }

    /// Send while a dictation runs: it finishes, then the message goes (T3's `queueSubmission`).
    /// `true` when it took the press.
    pub(crate) fn voice_queue_submission(&mut self, pane: &Pane, how: SendAs) -> bool {
        let target = Target::Composer(pane.clone());
        let queued = self.voice_queue(&target, false);
        if queued && let Some(running) = &mut self.voice.running {
            running.how = how;
        }
        queued
    }

    /// [`Self::voice_queue_submission`] for any field's submit action.
    pub(crate) fn voice_queue(&mut self, target: &Target, send: bool) -> bool {
        if !self.voice.owns(target) || !self.voice.state.blocks_submission() {
            return false;
        }
        if self.voice.state.phase == Phase::Preparing {
            return true;
        }
        if let Some(running) = &mut self.voice.running {
            running.submit_after = Some(send);
        }
        self.voice_stop();
        true
    }

    /// Whether `pane`'s composer is frozen by its own dictation.
    pub(crate) fn voice_freezes(&self, pane: &Pane) -> bool {
        self.voice.owns(&Target::Composer(pane.clone())) && self.voice.state.blocks_submission()
    }

    // ---- what the session reports ----

    pub(crate) fn voice_message(&mut self, message: Message, tx: &mut Tx) {
        match message {
            Message::Dictation(id, event) => self.voice_event(id, event, tx),
            Message::Download { id, result } => self.voice_download_done(&id, result),
            Message::Microphones(result) => self.voice_microphones_listed(result),
            Message::OpenRouterModels(result) => self.voice_openrouter_listed(result),
            Message::MicTest(id, event) => self.mic_test_event(id, event),
            Message::Linked(result) => self.voice_linked(result),
        }
    }

    fn voice_event(&mut self, id: u64, event: Event, tx: &mut Tx) {
        if self.voice.running.as_ref().is_none_or(|r| r.id != id) {
            return;
        }
        match event {
            Event::Phase(phase) => {
                self.voice.state = State::of(phase);
                if phase == Phase::Recording {
                    self.voice.since = Some(Instant::now());
                    // A press released before the recording began ends it now.
                    if self
                        .voice
                        .press
                        .as_ref()
                        .is_some_and(|p| p.stop_when_recording)
                    {
                        self.voice.press = None;
                        self.voice_stop();
                    }
                }
            }
            Event::Level(level) => {
                self.voice.levels.copy_within(1.., 0);
                self.voice.levels[BARS - 1] = level;
            }
            Event::Preview {
                committed,
                tentative,
            } => self.voice.preview = Some((committed, tentative)),
            Event::CleanupFailed(detail) => {
                let added = t!("The original transcript was added.");
                self.toast(
                    t!("Transcript cleanup failed"),
                    Some(format!("{detail} {added}")),
                    false,
                    ochre_wire::source_control::Cta::None,
                );
            }
            Event::Done { text, locale } => self.voice_done(text, &locale, tx),
            Event::Failed { state, retry } => {
                let Some(running) = self.voice.running.take() else {
                    return;
                };
                if let Some(samples) = retry {
                    self.voice.retry = Some((running.owner.clone(), samples));
                }
                self.voice.shown_for = Some(running.target);
                self.voice.state = state;
                self.voice.preview = None;
                self.voice.since = None;
            }
            Event::Cancelled => {
                self.voice.running = None;
                self.voice.state = State::IDLE;
                self.voice.shown_for = None;
            }
        }
    }

    /// The transcript is ready: it lands in the draft as it is now (T3's
    /// `resolveTranscriptCommit`), then a queued Send goes.
    fn voice_done(&mut self, text: String, locale: &str, tx: &mut Tx) {
        let Some(running) = self.voice.running.take() else {
            return;
        };
        let Running {
            target,
            captured,
            submit_after,
            how,
            ..
        } = running;
        self.voice.preview = None;
        self.voice.since = None;
        if target == Target::ModelTest {
            self.voice.state = State::IDLE;
            self.voice.shown_for = None;
            self.voice.page.test.transcript = Some(text.trim().to_owned());
            return;
        }
        let current = self.voice_read(&target);
        match dictation::resolve_commit(&captured, current.as_ref(), &text, locale) {
            commit @ Commit::Commit { .. } => {
                self.voice_insert(&target, &commit, tx);
                self.voice.state = State::IDLE;
                self.voice.shown_for = None;
                match (submit_after, &target) {
                    (Some(_), Target::Composer(pane)) => {
                        self.as_pane(pane, |s| s.send_as(how));
                    }
                    (Some(send), Target::Cite) => self.save_cite_comment(send, tx),
                    (Some(_), Target::Review) => self.submit_review_draft(tx),
                    _ => {}
                }
            }
            Commit::Stale => self.voice_fail(
                &target,
                State::failed(
                    t!("The draft changed while voice input was running. The transcript was not added."),
                    Some(ErrorAction::Retry),
                    Some(dictation::ErrorCode::DraftChanged),
                ),
            ),
            Commit::Empty => self.voice_fail(
                &target,
                State::failed(
                    t!("No speech was detected."),
                    Some(ErrorAction::Retry),
                    Some(dictation::ErrorCode::NoSpeech),
                ),
            ),
        }
    }

    // ---- the shortcut ----

    /// Which field the shortcut dictates into: the busy one, else the focused one, else the
    /// open thread's composer (T3's `ownsShortcut`).
    fn voice_shortcut_target(&self, tx: &Tx) -> Target {
        if let Some(running) = &self.voice.running {
            return running.target.clone();
        }
        match tx.focused() {
            Some(key) if key == crate::review_ui::CITE_INPUT => Target::Cite,
            Some(key) if key == crate::review_ui::INPUT => Target::Review,
            Some("pr-comment-input") if self.open_pr_composer().is_some() => {
                Target::PrComment(self.open_pr_composer().unwrap_or_default())
            }
            Some("pr-review-summary") if self.open_pr_composer().is_some() => {
                Target::PrReview(self.open_pr_composer().unwrap_or_default())
            }
            Some("pr-draft-input") if self.open_pr_line_draft().is_some() => {
                Target::PrLine(self.open_pr_line_draft().unwrap_or_default())
            }
            Some("issue-comment-input") if self.shown_issue().is_some() => {
                Target::IssueComment(self.shown_issue().unwrap_or_default())
            }
            Some(key) => Target::Composer(crate::composer::pane_of_focus(key)),
            None => Target::Composer(None),
        }
    }

    /// The pull request whose diff has a line comment draft open.
    fn open_pr_line_draft(&self) -> Option<String> {
        self.pr
            .details
            .iter()
            .find(|(_, v)| v.code.open.is_some())
            .map(|(k, _)| k.clone())
    }

    /// The pull request whose comment and review composer is open.
    fn open_pr_composer(&self) -> Option<String> {
        self.pr
            .details
            .iter()
            .find(|(_, v)| v.composer.open)
            .map(|(k, _)| k.clone())
    }

    /// The issue whose comment box is on screen: the one beside the list, else any mounted.
    fn shown_issue(&self) -> Option<String> {
        self.issues
            .selected
            .clone()
            .filter(|k| self.issues.details.contains_key(k))
            .or_else(|| self.issues.details.keys().next().cloned())
    }

    /// Notes which key a `composer.dictation` press used, for Hold mode (read while the
    /// binding is resolved).
    pub(crate) fn voice_note_key(&self, event: &KeyEvent) {
        *self.voice.last_key.borrow_mut() = crate::keys::event_keys(event).into_iter().next();
    }

    /// `composer.dictation` (T3: Ctrl+Shift+D): tap to start or finish, hold to talk.
    pub(crate) fn voice_shortcut(&mut self, tx: &mut Tx) -> bool {
        let key = self
            .voice
            .last_key
            .borrow()
            .as_deref()
            .and_then(|name| self.platform.virtual_key(name));
        // Auto-repeat while the chord is still down is not another press.
        if let Some(press) = &self.voice.press
            && press.key.is_some()
            && press.key.and_then(|vk| self.key_is_down(vk)) == Some(true)
        {
            return true;
        }
        // Where a release cannot be seen (Wayland), every press toggles.
        let sees_release = self.platform.capabilities().modifier_hold;
        if !sees_release && tx.key_repeat() {
            return true;
        }
        self.voice.press = None;
        let target = self.voice_shortcut_target(tx);
        let state = self.voice.state_for(&target);
        if self.voice.active() {
            // Pressing during a recording finishes it.
            if self.voice.owns(&target) && state.phase == Phase::Recording {
                self.voice_stop();
            }
            return true;
        }
        if !self.voice_available(&target) {
            return false;
        }
        self.voice_start(target, tx);
        self.voice.press = Some(Press {
            since: Instant::now(),
            mode: if sees_release {
                self.settings.voice.shortcut_mode
            } else {
                Mode::Toggle
            },
            key,
            stop_when_recording: false,
        });
        true
    }

    /// Esc discards a dictation, and Enter in a frozen composer sends once it finishes
    /// (T3's `useDictationSubmissionShortcut`). `true` when the key was used.
    pub(crate) fn voice_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if !self.voice.active() && self.voice.press.is_none() {
            return false;
        }
        match event.key {
            rune::Key::Escape => {
                self.voice_cancel();
                true
            }
            rune::Key::Enter if !event.mods.shift => {
                let Some(Target::Composer(pane)) =
                    self.voice.running.as_ref().map(|r| r.target.clone())
                else {
                    return false;
                };
                let nothing_else_focused = tx
                    .focused()
                    .is_none_or(|k| k.ends_with("composer") || k.ends_with("composer-send"));
                if nothing_else_focused {
                    self.as_pane(&pane, |s| s.send_composer());
                }
                nothing_else_focused
            }
            _ => false,
        }
    }

    // ---- the tick ----

    /// Hold mode's release, an owner that changed under a recording, and the timer. Returns
    /// whether something to draw changed.
    pub(crate) fn voice_tick(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let mut changed = false;
        // The field the dictation belongs to now shows another draft: it cannot go on.
        if let Some(running) = &self.voice.running {
            let (target, owner) = (running.target.clone(), running.owner.clone());
            if self.voice_owner(&target).as_deref() != Some(owner.as_str()) {
                self.voice_cancel();
                changed = true;
            }
        }
        if let Some(press) = &self.voice.press {
            let down = press.key.and_then(|vk| self.key_is_down(vk));
            if down != Some(true) {
                let press = self.voice.press.take();
                if let Some(press) = press {
                    let held = press.since.elapsed().as_millis() as u64;
                    if shortcut::finishes_on_release(press.mode, held) {
                        if self.voice.state.phase == Phase::Recording {
                            self.voice_stop();
                        } else if self.voice.state.phase == Phase::Preparing {
                            self.voice.press = Some(Press {
                                stop_when_recording: true,
                                ..press
                            });
                        }
                    }
                }
                changed = true;
            } else {
                crate::app::wake_every(clock, &mut self.voice.next_check, 0.04, tx);
            }
        }
        if self.voice.state.phase == Phase::Recording {
            crate::app::wake_every(clock, &mut self.voice.next_check, 0.25, tx);
            changed = true;
        }
        changed |= self.voice_page_tick(clock, tx);
        changed
    }

    // ---- settings the page and the dialogs change ----

    pub(crate) fn voice_save(
        &mut self,
        change: impl FnOnce(&mut ochre_wire::voice::VoiceSettings),
    ) {
        change(&mut self.settings.voice);
        self.voice.engine.set_unload(self.settings.voice.unload);
        self.save_settings();
    }

    /// Opens Settings on the Voice page.
    pub(crate) fn open_voice_settings(&mut self) {
        if !self.settings_open {
            self.open_settings();
        }
        if let Some(index) = crate::settings_view::PAGES
            .iter()
            .position(|p| *p == "Voice")
        {
            self.settings_page = index;
        }
        self.refresh_voice_microphones();
    }

    /// The setup dialog: download a model once, then pick a microphone.
    pub(crate) fn open_voice_setup(&mut self) {
        self.voice.setup = Some(crate::voice_page::Setup::new(self));
        self.refresh_voice_microphones();
    }

    /// Reads the microphones off the UI thread.
    pub(crate) fn refresh_voice_microphones(&mut self) {
        if self.voice.page.listing || !self.voice_allowed() {
            return;
        }
        self.voice.page.listing = true;
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let fake = self.platform.voice_fake().is_some();
        std::thread::spawn(move || {
            let result = if fake {
                Ok(ochre_voice::fake::microphones())
            } else {
                list_microphones()
            };
            if sender
                .send(Incoming::Voice(Box::new(Message::Microphones(result))))
                .is_ok()
            {
                wake();
            }
        });
    }
}

/// Cloud transcription through the host, which holds the provider's key and makes the request,
/// so the key never reaches this window (ADR-033). Its calls block the dictation thread.
struct HostCloud {
    client: ochre_client::Client,
    provider: ochre_voice::cloud::Provider,
    model: Option<String>,
}

/// A failed call as the dictation reports it: the host's message, and "open Settings" when the
/// fix is there.
fn host_failure(
    error: &ochre_client::ClientError,
    code: dictation::ErrorCode,
) -> dictation::Failure {
    let settings = match error {
        ochre_client::ClientError::Wire(wire) if wire.code == ochre_wire::voice::VOICE_ERROR => {
            wire.data
                .clone()
                .and_then(|data| {
                    serde_json::from_value::<ochre_wire::voice::VoiceFailure>(data).ok()
                })
                .is_some_and(|failure| failure.settings)
        }
        _ => false,
    };
    let failure = dictation::Failure::new(error.message()).with_code(code);
    if settings {
        failure.settings()
    } else {
        failure
    }
}

impl Backend for HostCloud {
    fn locale(&self, options: &TranscriptionOptions) -> String {
        ochre_voice::language::effective(&ochre_voice::language::cloud(), &options.language)
    }

    fn prepare(&self, _: &std::sync::atomic::AtomicBool) -> Result<(), dictation::Failure> {
        self.client
            .call_sync::<ochre_wire::method::VoiceCloudReady>(ochre_wire::voice::CloudReady {
                provider: self.provider,
                model: self.model.clone(),
            })
            .map(|_| ())
            .map_err(|e| host_failure(&e, dictation::ErrorCode::Unavailable))
    }

    fn transcribe(
        &self,
        samples: &[f32],
        options: &TranscriptionOptions,
        _: &std::sync::atomic::AtomicBool,
    ) -> Result<String, dictation::Failure> {
        let audio = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            ochre_voice::wav::encode(samples),
        );
        self.client
            .call_sync::<ochre_wire::method::VoiceTranscribe>(ochre_wire::voice::Transcribe {
                provider: self.provider,
                model: self.model.clone(),
                audio,
                options: ochre_wire::voice::TranscribeOptions {
                    language: options.language.clone(),
                    translate_to_english: options.translate_to_english,
                    custom_words: options.custom_words.clone(),
                    hints: options.hints.clone(),
                    remove_filler_words: options.remove_filler_words,
                    correction_word: options.correction_word.clone(),
                    silence_filtering: options.silence_filtering,
                },
            })
            .map(|answer| answer.text)
            .map_err(|e| host_failure(&e, dictation::ErrorCode::TranscriptionFailed))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn cloud_dictation_asks_the_host_and_a_missing_key_points_at_settings() {
        let state = crate::browser_ui::tests::state();
        let backend = HostCloud {
            client: state.client.clone(),
            provider: ochre_voice::cloud::Provider::OpenAi,
            model: None,
        };
        let cancel = AtomicBool::new(false);
        let refused = backend.prepare(&cancel).unwrap_err();
        assert_eq!(refused.code, Some(dictation::ErrorCode::Unavailable));
        assert_eq!(refused.action, Some(dictation::ErrorAction::Settings));
        assert!(refused.message.contains("API key"), "{}", refused.message);
        let options = TranscriptionOptions::default();
        let failed = backend
            .transcribe(&[0.0; 1_600], &options, &cancel)
            .unwrap_err();
        assert_eq!(failed.code, Some(dictation::ErrorCode::TranscriptionFailed));
        assert_eq!(failed.action, Some(dictation::ErrorAction::Settings));
    }
}
