//! Settings → Voice (T3's `VoiceSettingsPanel.tsx`): Input (the microphone list, the microphone
//! test, the shortcut mode), Transcription (where audio goes, language, filtering, the model
//! list with its test), Advanced, Dictionary and Cleanup. The setup dialog and the cloud key
//! dialog are in `voice_dialogs`.

use ochre_core::time::Instant;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use crate::broadcast::{TextArea, TextInput};
use crate::platform::Platform;
use ochre_i18n::{jsx, msg, t};
use ochre_voice::capture::Microphones;
use ochre_voice::cloud::Provider;
use ochre_voice::dictation::{AudioEvent, AudioSource};
use ochre_voice::language;
use ochre_voice::mic::{self, Entry, Microphone};
use ochre_voice::models::{self, DownloadError, Model, Progress};
use ochre_voice::shortcut::Mode;
use ochre_voice::whisper::{Acceleration, Unload};
use ochre_voice::words::{self, CustomWord};
use ochre_wire::voice::{CleanupPrompt, Destination};
use rune::{Color, El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Slider};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::settings_view::{owned_select, plain_row, section, settings_row, switch_row};
use crate::view::glyph;
use crate::voice_ui::{BARS, LOOPBACK_SECONDS, Message, Target, mode_hint, mode_label};

pub(crate) use crate::voice_dialogs::{CloudDialog, Setup};

// ---- state ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Sort {
    #[default]
    Recommended,
    Smallest,
    Accurate,
    Fastest,
}

impl Sort {
    const ALL: [Sort; 4] = [
        Sort::Recommended,
        Sort::Smallest,
        Sort::Accurate,
        Sort::Fastest,
    ];

    fn id(self) -> &'static str {
        match self {
            Sort::Recommended => "recommended",
            Sort::Smallest => "size",
            Sort::Accurate => "accuracy",
            Sort::Fastest => "speed",
        }
    }

    fn label(self) -> String {
        match self {
            Sort::Recommended => t!("Recommended"),
            Sort::Smallest => t!("Smallest"),
            Sort::Accurate => t!("Most accurate"),
            Sort::Fastest => t!("Fastest"),
        }
    }
}

/// The Voice page's "Test model" box.
#[derive(Default)]
pub(crate) struct ModelTest {
    pub(crate) shown: bool,
    pub(crate) transcript: Option<String>,
}

/// What the microphone test reports.
pub(crate) enum MicTestEvent {
    Level(f32),
    Finished(Vec<f32>),
    Failed(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum MicPhase {
    #[default]
    Idle,
    Starting,
    Recording,
    Ready,
}

/// T3's 10-second loopback: record, then play it back here. The audio is never transcribed.
#[derive(Default)]
pub(crate) struct MicTest {
    pub(crate) phase: MicPhase,
    id: u64,
    pub(crate) levels: [f32; BARS],
    started: Option<Instant>,
    stop: Option<Arc<AtomicBool>>,
    pub(crate) samples: Option<Arc<Vec<f32>>>,
    pub(crate) error: Option<String>,
    player: Option<Arc<Player>>,
}

/// A playback in progress.
pub(crate) struct Player {
    stop: AtomicBool,
    paused: AtomicBool,
    /// When the samples at offset zero would have started, so that `elapsed` is the position.
    started: std::sync::Mutex<Instant>,
    paused_for: std::sync::Mutex<(Option<Instant>, Duration)>,
    done: AtomicBool,
    /// A seek the playback thread still has to apply, in milliseconds; `NO_SEEK` for none.
    seek: AtomicU64,
}

const NO_SEEK: u64 = u64::MAX;

impl Player {
    fn position(&self) -> Duration {
        let (since, total) = *self.paused_for.lock().unwrap_or_else(|e| e.into_inner());
        let paused = total + since.map_or(Duration::ZERO, |s| s.elapsed());
        let started = *self.started.lock().unwrap_or_else(|e| e.into_inner());
        started.elapsed().saturating_sub(paused)
    }

    /// Moves the position now; `apply` also has the audio jump (the end of a drag).
    fn seek_to(&self, to: Duration, apply: bool) {
        let now = Instant::now();
        *self.started.lock().unwrap_or_else(|e| e.into_inner()) =
            now.checked_sub(to).unwrap_or(now);
        let paused = self.paused.load(Ordering::SeqCst);
        *self.paused_for.lock().unwrap_or_else(|e| e.into_inner()) =
            (paused.then_some(now), Duration::ZERO);
        if apply {
            self.seek.store(to.as_millis() as u64, Ordering::SeqCst);
        }
    }
}

#[derive(Default)]
pub(crate) struct Page {
    pub(crate) listing: bool,
    pub(crate) microphones: Vec<Microphone>,
    pub(crate) mic_error: Option<String>,
    pub(crate) search: TextEdit,
    pub(crate) sort: Sort,
    pub(crate) downloaded_only: bool,
    /// The languages the model list is filtered to (none: all).
    pub(crate) languages: Vec<String>,
    pub(crate) existing: TextEdit,
    pub(crate) downloads: BTreeMap<String, Arc<Progress>>,
    pub(crate) model_error: Option<String>,
    pub(crate) test: ModelTest,
    pub(crate) mic_test: MicTest,
    pub(crate) term: TextEdit,
    pub(crate) project_term: TextEdit,
    /// The alias being typed: the term it is for, and whether the project dictionary has it.
    pub(crate) alias: Option<(String, bool, TextEdit)>,
    pub(crate) cue: TextEdit,
    pub(crate) instructions: TextEdit,
    pub(crate) seeded: bool,
    pub(crate) cloud: Option<CloudDialog>,
    pub(crate) openrouter: Option<Result<Vec<ochre_voice::cloud::Model>, String>>,
    pub(crate) next_check: f64,
}

// ---- state changes ----

impl AppState {
    /// The page's text fields start from the saved settings once.
    fn voice_seed(&mut self) {
        if self.voice.page.seeded {
            return;
        }
        self.voice.page.seeded = true;
        let v = &self.settings.voice;
        self.voice.page.cue.replace_text(&v.correction_word);
        self.voice
            .page
            .instructions
            .replace_text(&v.cleanup_prompt.custom_instructions);
    }

    pub(crate) fn voice_microphones_listed(&mut self, result: Result<Vec<Microphone>, String>) {
        self.voice.page.listing = false;
        match result {
            Ok(devices) => {
                let current = mic::order(&self.settings.voice.microphones);
                let remembered = mic::remember(&current, &devices);
                self.voice.page.microphones = devices;
                self.voice.page.mic_error = None;
                if remembered != current {
                    self.voice_save(|v| v.microphones = remembered);
                }
                if let Some(setup) = &mut self.voice.setup {
                    setup.loading_microphones = false;
                }
            }
            Err(_) => {
                self.voice.page.microphones.clear();
                self.voice.page.mic_error = Some(t!(
                    "Couldn\u{2019}t list microphones. The system default still works."
                ));
                if let Some(setup) = &mut self.voice.setup {
                    setup.loading_microphones = false;
                }
            }
        }
    }

    pub(crate) fn voice_openrouter_listed(
        &mut self,
        result: Result<Vec<ochre_voice::cloud::Model>, ochre_voice::cloud::CloudError>,
    ) {
        self.voice.page.openrouter = Some(result.map_err(|e| e.to_string()));
    }

    /// Reads OpenRouter's transcription catalog off the UI thread.
    pub(crate) fn voice_load_openrouter(&mut self) {
        self.voice.page.openrouter = None;
        let cloud = self.voice.cloud.clone();
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let result = cloud.models();
            if sender
                .send(Incoming::Voice(Box::new(Message::OpenRouterModels(result))))
                .is_ok()
            {
                wake();
            }
        });
    }

    // ---- models ----

    /// Starts a download off the UI thread.
    pub(crate) fn voice_download(&mut self, id: &str) {
        let Some(model) = models::find(id) else {
            return;
        };
        if self.voice.page.downloads.contains_key(id) {
            return;
        }
        let progress = Arc::new(Progress::default());
        self.voice
            .page
            .downloads
            .insert(id.to_owned(), progress.clone());
        self.voice.page.model_error = None;
        let (store, id) = (self.voice.store.clone(), id.to_owned());
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let result = store.download(&model, &progress).map(|_| ());
            let message = Message::Download { id, result };
            if sender.send(Incoming::Voice(Box::new(message))).is_ok() {
                wake();
            }
        });
    }

    pub(crate) fn voice_cancel_download(&mut self, id: &str) {
        if let Some(progress) = self.voice.page.downloads.get(id) {
            progress.cancel();
        }
    }

    pub(crate) fn voice_download_done(&mut self, id: &str, result: Result<(), DownloadError>) {
        self.voice.page.downloads.remove(id);
        match result {
            Ok(()) => {
                let selected_ready = models::find(&self.settings.voice.model_id)
                    .is_some_and(|m| self.voice.store.is_ready(&m));
                let in_setup = self.voice.setup.as_ref().is_some_and(|s| s.model == id);
                // T3's setup flow selects what it downloaded; a download from the list only
                // does when nothing usable is selected yet.
                if in_setup || !selected_ready {
                    self.voice_select_model(id);
                }
                if let Some(setup) = &mut self.voice.setup
                    && setup.model == id
                {
                    setup.downloading = false;
                    setup.error = None;
                    setup.step = 1;
                }
            }
            Err(DownloadError::Cancelled) => {
                if let Some(setup) = &mut self.voice.setup {
                    setup.downloading = false;
                }
            }
            Err(error) => {
                let message = match error {
                    DownloadError::Verification => {
                        t!("The model is not ready. Try downloading it again.")
                    }
                    _ => t!(
                        "Could not download the model. Check this environment's connection and try again."
                    ),
                };
                if let Some(setup) = &mut self.voice.setup {
                    setup.downloading = false;
                    setup.error = Some(message.clone());
                }
                self.voice.page.model_error = Some(message);
                let _ = error;
            }
        }
    }

    pub(crate) fn voice_select_model(&mut self, id: &str) {
        let Some(model) = models::find(id) else {
            return;
        };
        if !self.voice.store.is_ready(&model) {
            return;
        }
        self.voice.engine.unload();
        let id = id.to_owned();
        self.voice_save(|v| v.model_id = id);
    }

    pub(crate) fn voice_delete_model(&mut self, id: &str) {
        let Some(model) = models::find(id) else {
            return;
        };
        if self.voice.store.remove(&model).is_err() {
            self.voice.page.model_error = Some(t!("Could not delete the model"));
            return;
        }
        self.voice.engine.unload();
        if self.settings.voice.model_id == id {
            let replacement = models::catalog()
                .into_iter()
                .find(|m| m.id != id && self.voice.store.is_ready(m));
            if let Some(next) = replacement {
                self.voice_save(|v| v.model_id = next.id);
            }
        }
    }

    /// "Use existing": a model file or a folder to search, taken as it is.
    pub(crate) fn voice_use_existing(&mut self) {
        let path = self.voice.page.existing.text.trim().to_owned();
        if path.is_empty() {
            return;
        }
        let path = std::path::PathBuf::from(path);
        let store = self.voice.store.clone();
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        self.voice.page.model_error = None;
        std::thread::spawn(move || {
            let result = store.link(&models::catalog(), &path);
            let message = Message::Linked(match result {
                Ok(linked) if !linked.is_empty() => Ok(linked[0].clone()),
                _ => Err(()),
            });
            if sender.send(Incoming::Voice(Box::new(message))).is_ok() {
                wake();
            }
        });
        self.voice.page.existing.replace_text("");
    }

    /// "Use existing" finished.
    pub(crate) fn voice_linked(&mut self, result: Result<String, ()>) {
        match result {
            Ok(id) => {
                let selected_ready = models::find(&self.settings.voice.model_id)
                    .is_some_and(|m| self.voice.store.is_ready(&m));
                if !selected_ready {
                    self.voice_select_model(&id);
                }
            }
            Err(()) => {
                self.voice.page.model_error = Some(t!("Could not use a model from that path"));
            }
        }
    }

    // ---- the microphone list ----

    pub(crate) fn voice_move_microphone(&mut self, key: &str, steps: isize) {
        let order = mic::order(&self.settings.voice.microphones);
        let next = mic::move_entry(&order, key, steps);
        self.voice_save(|v| v.microphones = next);
    }

    pub(crate) fn voice_forget_microphone(&mut self, key: &str) {
        let order = mic::order(&self.settings.voice.microphones);
        let next = mic::forget(&order, key);
        self.voice_save(|v| v.microphones = next);
    }

    // ---- the dictionaries ----

    pub(crate) fn voice_words(&self, project: bool) -> Vec<CustomWord> {
        if project {
            self.scoped().voice.project_words
        } else {
            self.settings.voice.custom_words.clone()
        }
    }

    pub(crate) fn voice_set_words(&mut self, project: bool, next: Vec<CustomWord>) {
        if words::validate(&next).is_err() {
            return;
        }
        if project {
            self.apply_scoped(|s| s.voice.project_words = next);
            self.voice.engine.set_unload(self.settings.voice.unload);
            self.save_settings();
        } else {
            self.voice_save(|v| v.custom_words = next);
        }
    }

    pub(crate) fn voice_add_terms(&mut self, project: bool) {
        let draft = if project {
            self.voice.page.project_term.text.clone()
        } else {
            self.voice.page.term.text.clone()
        };
        let current = self.voice_words(project);
        let new = new_terms(&draft, &current);
        if new.is_empty() || current.len() + new.len() > words::MAX_ENTRIES {
            return;
        }
        let mut next = current;
        next.extend(new.into_iter().map(|term| CustomWord {
            term,
            aliases: vec![],
        }));
        self.voice_set_words(project, next);
        if project {
            self.voice.page.project_term.replace_text("");
        } else {
            self.voice.page.term.replace_text("");
        }
    }

    pub(crate) fn voice_add_alias(&mut self) {
        let Some((term, project, edit)) = self.voice.page.alias.take() else {
            return;
        };
        let value = words::normalize(&[CustomWord {
            term: edit.text.clone(),
            aliases: vec![],
        }])
        .into_iter()
        .next()
        .map(|w| w.term)
        .unwrap_or_default();
        let current = self.voice_words(project);
        let taken = spellings(&current);
        if value.is_empty()
            || value.chars().count() > words::MAX_SPELLING
            || taken.contains(&value.to_lowercase())
        {
            self.voice.page.alias = Some((term, project, edit));
            return;
        }
        let next = current
            .into_iter()
            .map(|mut entry| {
                if entry.term == term && entry.aliases.len() < words::MAX_ALIASES {
                    entry.aliases.push(value.clone());
                }
                entry
            })
            .collect();
        self.voice_set_words(project, next);
    }

    // ---- the microphone test ----

    pub(crate) fn mic_test_start(&mut self) {
        if !self.voice_allowed() {
            return;
        }
        self.mic_test_stop_all();
        let fake = self.platform.voice_fake().is_some();
        let order = mic::order(&self.settings.voice.microphones);
        let device = mic::preferred_id(&order, &self.voice.page.microphones);
        let test = &mut self.voice.page.mic_test;
        test.id += 1;
        let id = test.id;
        test.phase = MicPhase::Starting;
        test.error = None;
        test.levels = [0.0; BARS];
        test.samples = None;
        let stop = Arc::new(AtomicBool::new(false));
        test.stop = Some(stop.clone());
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let send = move |event: MicTestEvent| {
            if sender
                .send(Incoming::Voice(Box::new(Message::MicTest(id, event))))
                .is_ok()
            {
                wake();
            }
        };
        std::thread::spawn(move || {
            let mut source: Box<dyn AudioSource> = if fake {
                Box::new(ochre_voice::fake::FakeSource::default())
            } else {
                Box::new(Microphones::default())
            };
            let receiver = match source.start(device.as_deref()) {
                Ok(receiver) => receiver,
                Err(error) => return send(MicTestEvent::Failed(error.message)),
            };
            let mut samples: Vec<f32> = Vec::new();
            let limit = ochre_voice::SAMPLE_RATE as usize * LOOPBACK_SECONDS as usize;
            loop {
                if stop.load(Ordering::SeqCst) || samples.len() >= limit {
                    break;
                }
                match receiver.recv_timeout(Duration::from_millis(30)) {
                    Ok(AudioEvent::Samples(chunk)) => samples.extend(chunk),
                    Ok(AudioEvent::Level(level)) => send(MicTestEvent::Level(level)),
                    Ok(AudioEvent::Failed(error)) => {
                        source.stop();
                        return send(MicTestEvent::Failed(error.message));
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            source.stop();
            samples.truncate(limit);
            send(MicTestEvent::Finished(samples));
        });
    }

    pub(crate) fn mic_test_event(&mut self, id: u64, event: MicTestEvent) {
        let test = &mut self.voice.page.mic_test;
        if test.id != id || test.phase == MicPhase::Idle {
            return;
        }
        match event {
            MicTestEvent::Level(level) => {
                if test.phase == MicPhase::Starting {
                    test.phase = MicPhase::Recording;
                    test.started = Some(Instant::now());
                }
                test.levels.copy_within(1.., 0);
                test.levels[BARS - 1] = level;
            }
            MicTestEvent::Finished(samples) => {
                test.stop = None;
                test.levels = [0.0; BARS];
                if samples.is_empty() {
                    test.phase = MicPhase::Idle;
                    test.error = Some(t!("No audio was recorded. Try again."));
                } else {
                    test.samples = Some(Arc::new(samples));
                    test.phase = MicPhase::Ready;
                }
            }
            MicTestEvent::Failed(message) => {
                test.stop = None;
                test.levels = [0.0; BARS];
                test.phase = MicPhase::Idle;
                test.error = Some(match message.as_str() {
                    "No microphone found." => t!("No microphone found."),
                    "The microphone disconnected." => t!("The microphone disconnected."),
                    "Microphone access is required for voice input." => {
                        t!("Microphone access is required for voice input.")
                    }
                    _ => t!("Could not record microphone audio. Try again."),
                });
            }
        }
    }

    pub(crate) fn mic_test_stop(&mut self) {
        if let Some(stop) = &self.voice.page.mic_test.stop {
            stop.store(true, Ordering::SeqCst);
        }
    }

    /// Stops a recording or playback and forgets the recording.
    pub(crate) fn mic_test_stop_all(&mut self) {
        let test = &mut self.voice.page.mic_test;
        if let Some(stop) = test.stop.take() {
            stop.store(true, Ordering::SeqCst);
        }
        if let Some(player) = test.player.take() {
            player.stop.store(true, Ordering::SeqCst);
        }
        test.id += 1;
        test.phase = MicPhase::Idle;
        test.samples = None;
        test.error = None;
        test.levels = [0.0; BARS];
    }

    pub(crate) fn mic_test_toggle_playback(&mut self) {
        let test = &mut self.voice.page.mic_test;
        if let Some(player) = &test.player
            && !player.done.load(Ordering::SeqCst)
        {
            let now_paused = !player.paused.load(Ordering::SeqCst);
            player.paused.store(now_paused, Ordering::SeqCst);
            let mut guard = player.paused_for.lock().unwrap_or_else(|e| e.into_inner());
            if now_paused {
                guard.0 = Some(Instant::now());
            } else if let Some(since) = guard.0.take() {
                guard.1 += since.elapsed();
            }
            return;
        }
        let Some(samples) = test.samples.clone() else {
            return;
        };
        let player = Arc::new(new_player(false));
        test.player = Some(player.clone());
        let platform = self.platform.clone();
        std::thread::spawn(move || play(&*platform, &samples, &player));
    }

    /// T3's playback position slider: the audio jumps when the drag ends. Seeking a finished
    /// playback starts it again, paused at that point.
    pub(crate) fn mic_test_seek(&mut self, seconds: f32, done: bool) {
        let test = &mut self.voice.page.mic_test;
        let Some(samples) = test.samples.clone() else {
            return;
        };
        let to = Duration::from_secs_f32(seconds.max(0.0));
        if let Some(player) = &test.player
            && !player.done.load(Ordering::SeqCst)
        {
            player.seek_to(to, done);
            return;
        }
        if !done {
            return;
        }
        let player = Arc::new(new_player(true));
        player.seek_to(to, true);
        test.player = Some(player.clone());
        let platform = self.platform.clone();
        std::thread::spawn(move || play(&*platform, &samples, &player));
    }

    // ---- the page's ticks ----

    pub(crate) fn voice_page_tick(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let downloading = !self.voice.page.downloads.is_empty();
        let recording = self.voice.page.mic_test.phase == MicPhase::Recording;
        let playing = self
            .voice
            .page
            .mic_test
            .player
            .as_ref()
            .is_some_and(|p| !p.done.load(Ordering::SeqCst));
        let mut changed = false;
        // The test ends by itself after ten seconds (the recording thread stops at the limit).
        if recording || playing || downloading {
            crate::app::wake_every(clock, &mut self.voice.page.next_check, 0.25, tx);
            changed = true;
        }
        changed
    }
}

fn new_player(paused: bool) -> Player {
    let now = Instant::now();
    Player {
        stop: AtomicBool::new(false),
        paused: AtomicBool::new(paused),
        started: std::sync::Mutex::new(now),
        paused_for: std::sync::Mutex::new((paused.then_some(now), Duration::ZERO)),
        done: AtomicBool::new(false),
        seek: AtomicU64::new(NO_SEEK),
    }
}

/// Plays 16 kHz mono samples until they end or `player.stop` is set.
fn play(platform: &dyn Platform, samples: &[f32], player: &Player) {
    let Some(output) = platform.audio_output() else {
        player.done.store(true, Ordering::SeqCst);
        return;
    };
    let rate = ochre_voice::SAMPLE_RATE;
    let start = |from: usize, paused: bool| {
        output.start(samples[from.min(samples.len())..].to_vec(), rate, paused)
    };
    let at = |ms: u64| (ms as u128 * u128::from(rate) / 1000) as usize;
    let first = match player.seek.swap(NO_SEEK, Ordering::SeqCst) {
        NO_SEEK => 0,
        ms => at(ms),
    };
    let mut was_paused = player.paused.load(Ordering::SeqCst);
    let mut sink = start(first, was_paused);
    while !sink.finished() && !player.stop.load(Ordering::SeqCst) {
        let seek = player.seek.swap(NO_SEEK, Ordering::SeqCst);
        if seek != NO_SEEK {
            sink.stop();
            was_paused = player.paused.load(Ordering::SeqCst);
            sink = start(at(seek), was_paused);
        }
        let paused = player.paused.load(Ordering::SeqCst);
        if paused != was_paused {
            if paused {
                sink.pause();
            } else {
                sink.resume();
            }
            was_paused = paused;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    sink.stop();
    player.done.store(true, Ordering::SeqCst);
}

// ---- dictionary text helpers ----

fn spellings(words: &[CustomWord]) -> std::collections::HashSet<String> {
    words
        .iter()
        .flat_map(|w| std::iter::once(&w.term).chain(&w.aliases))
        .map(|s| s.to_lowercase())
        .collect()
}

/// The terms of a comma- or line-separated draft that are new (T3's `newTerms`).
pub(crate) fn new_terms(draft: &str, words: &[CustomWord]) -> Vec<String> {
    let mut seen = spellings(words);
    let mut out = Vec::new();
    for part in draft.split([',', '\n']) {
        let term = part.split_whitespace().collect::<Vec<_>>().join(" ");
        let key = term.to_lowercase();
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        out.push(term);
    }
    out
}

// ---- the page ----

/// A row with a body under its title line.
fn block_row(
    kit: &Kit,
    title: &str,
    description: Option<&str>,
    control: Option<El>,
    body: El,
) -> El {
    col()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(24.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(title)
                                .font(kit.ty.ui_medium)
                                .color(kit.c.text_base)
                                .truncate(),
                        )
                        .children(
                            description
                                .map(|d| text(d).font(kit.ty.small).color(kit.c.text_muted).wrap()),
                        ),
                )
                .children(control),
        )
        .child(body)
}

fn small_button(kit: &Kit, key: String, label: String, icon: Option<&'static rune::Icon>) -> El {
    let mut button = row()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(true)
        .h(28.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_strong)
        .hover(kit.c.hover);
    if let Some(icon) = icon {
        button = button.child(glyph(icon, 13.0, kit.c.icon_muted));
    }
    button.child(text(label).font(kit.ty.small_medium).color(kit.c.text_base))
}

fn icon_button(
    kit: &Kit,
    key: String,
    label: String,
    icon: &'static rune::Icon,
    enabled: bool,
) -> El {
    let button = el()
        .key(key)
        .role("button")
        .label(label.clone())
        .help(label)
        .focusable(enabled)
        .size(24.0, 24.0)
        .center()
        .radius(kit.radius.sm)
        .child(glyph(icon, 13.0, kit.c.icon_muted));
    if enabled {
        button.hover(kit.c.hover)
    } else {
        button.opacity(0.4).disabled(true)
    }
}

pub(crate) fn page(state: &AppState, kit: &Kit) -> El {
    let v = &state.settings.voice;
    let mut input = vec![
        microphone_row(state, kit),
        mic_test_row(state, kit),
        shortcut_row(state, kit),
    ];
    let mut transcription = vec![destination_row(state, kit)];
    let local = v.destination == Destination::Local;
    let cloud = matches!(v.destination, Destination::Cloud { .. });
    if local || cloud {
        transcription.push(language_row(state, kit));
    }
    if local && model_of(state).supports_translation {
        transcription.push(settings_row(
            kit,
            &t!("Translate to English"),
            Some(&t!("Speak any language and get English text.")),
            switch_row(
                &t!("Translate to English"),
                v.translate_to_english,
                |s: &mut AppState| {
                    s.voice_save(|v| v.translate_to_english = !v.translate_to_english)
                },
            )
            .build(kit),
        ));
    }
    let openai = matches!(
        v.destination,
        Destination::Cloud {
            provider: Provider::OpenAi,
            ..
        }
    );
    transcription.push(settings_row(
        kit,
        &t!("Silence filtering"),
        Some(&if openai {
            t!("OpenAI handles silence itself.")
        } else {
            t!("Skip silence and background noise before transcribing.")
        }),
        {
            let mut toggle = switch_row(
                &t!("Silence filtering"),
                v.silence_filtering,
                |s: &mut AppState| s.voice_save(|v| v.silence_filtering = !v.silence_filtering),
            )
            .build(kit);
            if openai {
                toggle = toggle.inert().opacity(0.5);
            }
            toggle
        },
    ));
    transcription.push(settings_row(
        kit,
        &t!("Remove filler words"),
        Some(&t!(
            "Drop \u{201c}um\u{201d} and \u{201c}uh\u{201d} from transcripts."
        )),
        switch_row(
            &t!("Remove filler words"),
            v.remove_filler_words,
            |s: &mut AppState| s.voice_save(|v| v.remove_filler_words = !v.remove_filler_words),
        )
        .build(kit),
    ));
    if local {
        transcription.push(models_row(state, kit));
        transcription.extend(advanced_rows(state, kit));
    }
    input.shrink_to_fit();
    col()
        .w_full()
        .gap(24.0)
        .child(section(kit, &t!("Input"), "", input))
        .child(section(kit, &t!("Transcription"), "", transcription))
        .child(section(
            kit,
            &t!("Dictionary"),
            "",
            dictionary_rows(state, kit),
        ))
        .child(section(kit, &t!("Cleanup"), "", cleanup_rows(state, kit)))
        .child(section(
            kit,
            &t!("Read aloud"),
            "",
            crate::read_aloud_ui::rows(state, kit),
        ))
}

fn model_of(state: &AppState) -> Model {
    state.voice_model()
}

fn microphone_row(state: &AppState, kit: &Kit) -> El {
    let order = mic::order(&state.settings.voice.microphones);
    let devices = &state.voice.page.microphones;
    let in_use = mic::key(&mic::preferred(&order, devices));
    let known = !devices.is_empty();
    let mut list = col()
        .key("voice-mic-list")
        .role("list")
        .label(t!("Microphones, preferred first"))
        .w_full()
        .radius(kit.radius.lg)
        .border(1.0, kit.c.border_muted);
    let count = order.len();
    for (index, entry) in order.iter().enumerate() {
        let key = mic::key(entry);
        let name = match entry {
            Entry::Default => t!("System default"),
            Entry::Device { device_id, label } => devices
                .iter()
                .find(|d| d.id == *device_id)
                .map(|d| d.label.clone())
                .filter(|l| !l.is_empty())
                .unwrap_or_else(|| {
                    if label.is_empty() {
                        t!("Saved microphone")
                    } else {
                        label.clone()
                    }
                }),
        };
        let connected = match entry {
            Entry::Default => true,
            Entry::Device { device_id, .. } => devices.iter().any(|d| d.id == *device_id),
        };
        let (up, down, forget) = (key.clone(), key.clone(), key.clone());
        let mut line = row()
            .key(format!("voice-mic-{key}"))
            .w_full()
            .min_h(32.0)
            .px(12.0)
            .gap(8.0)
            .center_y()
            .child(
                text((index + 1).to_string())
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .w(14.0),
            )
            .child(
                text(name.clone())
                    .font(kit.ty.ui)
                    .color(kit.c.text_base)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
            );
        if key == in_use {
            line = line.child(
                text(t!("In use"))
                    .font(kit.ty.small)
                    .color(kit.c.success.fg)
                    .px(4.0)
                    .radius(3.0)
                    .fill(kit.c.success.bg),
            );
        } else if known && !connected {
            line = line.child(
                text(t!("Not connected"))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            );
        }
        line = line
            .child(
                icon_button(
                    kit,
                    format!("voice-mic-up-{key}"),
                    t!("Move {name} up", name = name.as_str()),
                    &icons::ARROW_UP,
                    index > 0,
                )
                .on_press(move |s: &mut AppState| s.voice_move_microphone(&up, -1)),
            )
            .child(
                icon_button(
                    kit,
                    format!("voice-mic-down-{key}"),
                    t!("Move {name} down", name = name.as_str()),
                    &icons::ARROW_DOWN,
                    index + 1 < count,
                )
                .on_press(move |s: &mut AppState| s.voice_move_microphone(&down, 1)),
            );
        line = line.child(if matches!(entry, Entry::Device { .. }) {
            icon_button(
                kit,
                format!("voice-mic-forget-{key}"),
                t!("Forget {name}", name = name.as_str()),
                &icons::CLOSE,
                true,
            )
            .on_press(move |s: &mut AppState| s.voice_forget_microphone(&forget))
        } else {
            el().size(24.0, 24.0)
        });
        list = list.child(if index == 0 {
            line
        } else {
            line.border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
        });
    }
    block_row(
        kit,
        &t!("Microphone"),
        Some(&t!(
            "Voice input uses the first connected microphone in this list."
        )),
        Some(
            icon_button(
                kit,
                "voice-mic-refresh".into(),
                t!("Refresh microphones"),
                &icons::REFRESH,
                !state.voice.page.listing,
            )
            .on_press(|s: &mut AppState| s.refresh_voice_microphones()),
        ),
        col()
            .w_full()
            .gap(6.0)
            .child(list)
            .children(state.voice.page.mic_error.as_ref().map(|e| {
                text(e.clone())
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap()
            })),
    )
}

fn clock(seconds: f32) -> String {
    let s = seconds.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn mic_test_row(state: &AppState, kit: &Kit) -> El {
    let test = &state.voice.page.mic_test;
    let control = match test.phase {
        MicPhase::Recording | MicPhase::Starting => {
            let mut stop = small_button(
                kit,
                "voice-mic-test-stop".into(),
                t!("Stop"),
                Some(&icons::SQUARE),
            );
            if test.phase == MicPhase::Recording {
                stop = stop.on_press(|s: &mut AppState| s.mic_test_stop());
            } else {
                stop = stop.opacity(0.5).disabled(true);
            }
            stop
        }
        phase => small_button(
            kit,
            "voice-mic-test-record".into(),
            if phase == MicPhase::Ready {
                t!("Record again")
            } else {
                t!("Record")
            },
            Some(if phase == MicPhase::Ready {
                &icons::UNDO
            } else {
                &icons::MIC
            }),
        )
        .on_press(|s: &mut AppState| s.mic_test_start()),
    };
    let panel: Option<El> = if let Some(error) = &test.error {
        Some(
            text(error.clone())
                .key("voice-mic-test-error")
                .role("alert")
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .wrap(),
        )
    } else {
        match test.phase {
            MicPhase::Starting => Some(
                text(jsx!("Opening microphone\u{2026}"))
                    .role("status")
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            ),
            MicPhase::Recording => {
                let seconds = test
                    .started
                    .map_or(0.0, |s| s.elapsed().as_secs_f32())
                    .min(LOOPBACK_SECONDS as f32);
                Some(
                    row()
                        .grow(1.0)
                        .gap(10.0)
                        .center_y()
                        .child(el().size(6.0, 6.0).radius(3.0).fill(kit.c.danger.fg))
                        .child(
                            row()
                                .w(96.0)
                                .child(crate::voice_pill::waveform(&test.levels, kit)),
                        )
                        .child(el().grow(1.0))
                        .child(
                            text(format!(
                                "{} / {}",
                                clock(seconds),
                                clock(LOOPBACK_SECONDS as f32)
                            ))
                            .label(t!("Recording time"))
                            .font(kit.ty.small)
                            .color(kit.c.text_muted),
                        ),
                )
            }
            MicPhase::Ready => Some(playback(test, kit)),
            MicPhase::Idle => None,
        }
    };
    let body = match panel {
        Some(panel) => row()
            .w_full()
            .min_h(40.0)
            .px(12.0)
            .py(4.0)
            .gap(12.0)
            .center_y()
            .radius(kit.radius.lg)
            .border(1.0, kit.c.border_muted)
            .fill(kit.c.layer_02)
            .child(panel)
            .child(
                icon_button(
                    kit,
                    "voice-mic-test-close".into(),
                    if test.phase == MicPhase::Ready {
                        t!("Discard recording")
                    } else {
                        t!("Cancel microphone test")
                    },
                    &icons::CLOSE,
                    true,
                )
                .on_press(|s: &mut AppState| s.mic_test_stop_all()),
            ),
        None => el(),
    };
    block_row(
        kit,
        &t!("Test microphone"),
        Some(&t!(
            "Record ten seconds and play it back. The audio stays on this device."
        )),
        Some(control),
        body,
    )
}

fn playback(test: &MicTest, kit: &Kit) -> El {
    let duration = test
        .samples
        .as_ref()
        .map_or(0.0, |s| s.len() as f32 / ochre_voice::SAMPLE_RATE as f32);
    let (position, playing) = match &test.player {
        Some(p) if !p.done.load(Ordering::SeqCst) => (
            p.position().as_secs_f32().min(duration),
            !p.paused.load(Ordering::SeqCst),
        ),
        _ => (0.0, false),
    };
    row()
        .grow(1.0)
        .gap(10.0)
        .center_y()
        .child(
            el().key("voice-mic-test-play")
                .role("button")
                .label(if playing {
                    t!("Pause recording")
                } else {
                    t!("Play recording")
                })
                .focusable(true)
                .size(28.0, 28.0)
                .center()
                .radius(14.0)
                .border(1.0, kit.c.border_strong)
                .hover(kit.c.hover)
                .on_press(|s: &mut AppState| s.mic_test_toggle_playback())
                .child(glyph(
                    if playing { &icons::PAUSE } else { &icons::PLAY },
                    12.0,
                    kit.c.icon_muted,
                )),
        )
        .child(
            Slider::new("voice-mic-test-seek", position)
                .range(0.0..=duration.max(0.01))
                .step(0.01)
                .label(t!("Recording playback position"))
                .hide_label()
                .control_size(ControlSize::Small)
                .width(220.0)
                .disabled(duration <= 0.0)
                .on_change(|state: &mut AppState, seconds, done| state.mic_test_seek(seconds, done))
                .build(kit),
        )
        .child(el().grow(1.0))
        .child(
            text(format!("{} / {}", clock(position), clock(duration)))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        )
}

fn shortcut_row(state: &AppState, kit: &Kit) -> El {
    let sees_release = state.platform.capabilities().modifier_hold;
    let mode = if sees_release {
        state.settings.voice.shortcut_mode
    } else {
        Mode::Toggle
    };
    settings_row(
        kit,
        &t!("Dictation shortcut"),
        Some(&format!("{}.", mode_hint(mode))),
        owned_select(
            kit,
            "settings-voice-shortcut-mode",
            &t!("Dictation shortcut mode"),
            Mode::ALL
                .into_iter()
                .filter(|m| sees_release || *m == Mode::Toggle)
                .map(|m| {
                    (
                        m.id().to_owned(),
                        format!("{} \u{2014} {}", mode_label(m), mode_hint(m)),
                    )
                })
                .collect(),
            mode.id().to_owned(),
            |s: &mut AppState, id: &str| s.voice_save(|v| v.shortcut_mode = Mode::from_id(id)),
        ),
    )
}

// ---- transcription ----

const OFF: &str = "off";
const LOCAL: &str = "local";

fn destination_id(destination: &Destination) -> String {
    match destination {
        Destination::Off => OFF.into(),
        Destination::Local => LOCAL.into(),
        Destination::Cloud { provider, .. } => format!("cloud:{}", provider.id()),
    }
}

fn destination_row(state: &AppState, kit: &Kit) -> El {
    let v = &state.settings.voice;
    let mut items = vec![
        (OFF.to_owned(), t!("Off")),
        (LOCAL.to_owned(), t!("Local environment")),
    ];
    for provider in Provider::ALL {
        items.push((
            format!("cloud:{}", provider.id()),
            format!(
                "{} \u{b7} {}",
                provider.label(),
                t!(
                    "Cloud via {environment}",
                    environment = t!("Local environment")
                )
            ),
        ));
    }
    let manage = match &v.destination {
        Destination::Cloud { provider, .. } => Some(*provider),
        _ => None,
    };
    let description = t!("Where your speech is turned into text.");
    let select = owned_select(
        kit,
        "settings-voice-destination",
        &t!("Transcribe with"),
        items,
        destination_id(&v.destination),
        |s: &mut AppState, id: &str| match id {
            OFF => s.voice_save(|v| v.destination = Destination::Off),
            LOCAL => s.voice_save(|v| v.destination = Destination::Local),
            other => {
                if let Some(provider) = other.strip_prefix("cloud:").and_then(Provider::from_id) {
                    s.open_cloud_dialog(provider);
                }
            }
        },
    );
    let control = row()
        .gap(6.0)
        .center_y()
        .child(select)
        .children(manage.map(|provider| {
            let label = if provider == Provider::OpenRouter {
                t!("Manage OpenRouter")
            } else {
                t!("Manage key")
            };
            icon_button(
                kit,
                "voice-manage-key".into(),
                label,
                &icons::KEY_ROUND,
                true,
            )
            .on_press(move |s: &mut AppState| s.open_cloud_dialog(provider))
        }));
    settings_row(kit, &t!("Transcribe with"), Some(&description), control)
}

fn language_row(state: &AppState, kit: &Kit) -> El {
    let v = &state.settings.voice;
    let languages = match &v.destination {
        Destination::Cloud { .. } => language::cloud(),
        _ => model_of(state).languages(),
    };
    let resolved = language::effective(&languages, &v.language);
    let description = match &v.destination {
        Destination::Cloud { .. } => t!("The provider detects your language automatically."),
        _ => {
            let model = model_of(state);
            if model.supports_language_detection {
                t!(
                    "{model} detects the language automatically.",
                    model = model.name.as_str()
                )
            } else {
                t!(
                    "{model} uses one fixed language.",
                    model = model.name.as_str()
                )
            }
        }
    };
    let mut items = vec![(
        "auto".to_owned(),
        t!("Auto", context = "automatic language detection"),
    )];
    let mut codes = languages.languages.clone();
    codes.sort_by_key(|c| language::label(c));
    items.extend(codes.iter().map(|c| (c.clone(), language::label(c))));
    let current = if languages.languages.contains(&v.language) || v.language == "auto" {
        v.language.clone()
    } else {
        "auto".to_owned()
    };
    let _ = resolved;
    settings_row(
        kit,
        &t!("Language"),
        Some(&description),
        owned_select(
            kit,
            "settings-voice-language",
            &t!("Transcription language"),
            items,
            current,
            |s: &mut AppState, id: &str| {
                let id = id.to_owned();
                s.voice_save(|v| v.language = id)
            },
        ),
    )
}

// ---- models ----

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModelState {
    Downloadable,
    Downloading,
    Verifying,
    Installed,
}

fn model_state(state: &AppState, model: &Model) -> ModelState {
    if let Some(progress) = state.voice.page.downloads.get(&model.id) {
        return if progress.verifying() {
            ModelState::Verifying
        } else {
            ModelState::Downloading
        };
    }
    if state.voice.store.is_ready(model) {
        ModelState::Installed
    } else {
        ModelState::Downloadable
    }
}

/// The model list after the page's search, language filter and sort (T3's `filterSpeechModels`).
pub(crate) fn visible_models(state: &AppState) -> Vec<Model> {
    let page = &state.voice.page;
    let query = ochre_wire::search_fold::fold_search(page.search.text.trim());
    let active = state.settings.voice.model_id.clone();
    let rank = |m: &Model| -> usize {
        if m.id == active && state.voice.store.is_ready(m) {
            0
        } else if state.voice.store.is_ready(m) {
            1
        } else if state.voice.page.downloads.contains_key(&m.id) {
            2
        } else {
            3
        }
    };
    let accuracy = |m: &Model| -> usize {
        match m.id.as_str() {
            "ggml-large-v3-q5_0" => 0,
            id if id.contains("large-v3-turbo") => 1,
            id if id.contains("medium") => 2,
            id if id.contains("small") => 3,
            id if id.contains("base") => 4,
            _ => 5,
        }
    };
    let mut all: Vec<Model> = models::catalog()
        .into_iter()
        .filter(|m| {
            page.languages.iter().all(|l| m.languages.contains(l))
                && (!page.downloaded_only || state.voice.store.is_ready(m))
                && (query.is_empty()
                    || ochre_wire::search_fold::fold_search(&format!(
                        "{} {}",
                        m.name, m.description
                    ))
                    .contains(&query))
        })
        .collect();
    all.sort_by_key(|m| match page.sort {
        Sort::Recommended => (rank(m) * 4 + usize::from(!m.recommended), 0, m.size),
        Sort::Smallest => (0, 0, m.size),
        Sort::Accurate => (accuracy(m), 0, m.size),
        Sort::Fastest => (0, 0, m.size),
    });
    all
}

fn models_row(state: &AppState, kit: &Kit) -> El {
    let page = &state.voice.page;
    let list = visible_models(state);
    let active = models::find(&state.settings.voice.model_id);
    let rows: Vec<Model> = match &active {
        Some(a) if !list.iter().any(|m| m.id == a.id) && state.voice.store.is_ready(a) => {
            std::iter::once(a.clone()).chain(list.clone()).collect()
        }
        _ => list.clone(),
    };
    let search = TextInput::new(&page.search)
        .label(t!("Search transcription models"))
        .placeholder(t!("Search models"))
        .on_edit(|s: &mut AppState| &mut s.voice.page.search)
        .build(kit);
    let sort_items: Vec<(String, String)> = Sort::ALL
        .into_iter()
        .map(|s| (s.id().to_owned(), s.label()))
        .collect();
    let sort = owned_select(
        kit,
        "voice-models-sort",
        &jsx!("Sort by"),
        sort_items,
        page.sort.id().to_owned(),
        |s: &mut AppState, id: &str| {
            s.voice.page.sort = Sort::ALL
                .into_iter()
                .find(|x| x.id() == id)
                .unwrap_or_default()
        },
    );
    let language_label = if page.languages.is_empty() {
        t!("All languages")
    } else {
        page.languages
            .iter()
            .map(|c| language::label(c))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut lang_items = vec![("all".to_owned(), t!("All languages"))];
    let mut codes: Vec<&(&str, &str)> = language::WHISPER_LANGUAGES.iter().collect();
    codes.sort_by_key(|(_, name)| *name);
    lang_items.extend(
        codes
            .iter()
            .map(|(c, n)| ((*c).to_owned(), (*n).to_owned())),
    );
    let current_language = page
        .languages
        .first()
        .cloned()
        .unwrap_or_else(|| "all".into());
    let languages = owned_select(
        kit,
        "voice-models-language",
        &t!(
            "Filter by language: {languagesLabel}",
            languagesLabel = language_label.as_str()
        ),
        lang_items,
        current_language,
        |s: &mut AppState, id: &str| {
            s.voice.page.languages = if id == "all" {
                vec![]
            } else {
                vec![id.to_owned()]
            };
        },
    );
    let downloaded = row()
        .gap(8.0)
        .center_y()
        .child(
            switch_row(
                &jsx!("Downloaded only"),
                page.downloaded_only,
                |s: &mut AppState| s.voice.page.downloaded_only = !s.voice.page.downloaded_only,
            )
            .build(kit),
        )
        .child(
            text(jsx!("Downloaded only"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
    let mut cards = col()
        .key("voice-models")
        .role("region")
        .label(t!("Transcription models"))
        .w_full()
        .radius(kit.radius.lg)
        .border(1.0, kit.c.border_muted);
    if rows.is_empty() {
        cards = cards.child(
            text(jsx!("No models match."))
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .px(12.0)
                .py(12.0),
        );
    }
    for (index, model) in rows.iter().enumerate() {
        let card = model_card(state, kit, model);
        cards = cards.child(if index == 0 {
            card
        } else {
            card.border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
        });
    }
    let existing = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            col().grow(1.0).shrink().min_w(0.0).child(
                TextInput::new(&page.existing)
                    .label(t!(
                        "Path to a model file or folder already on this environment"
                    ))
                    .placeholder(t!(
                        "Already downloaded elsewhere? Paste the model file or folder path"
                    ))
                    .on_edit(|s: &mut AppState| &mut s.voice.page.existing)
                    .on_submit(|s: &mut AppState, _| s.voice_use_existing())
                    .build(kit),
            ),
        )
        .child(
            Button::new(jsx!("Use existing"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(page.existing.text.trim().is_empty())
                .on_press(|s: &mut AppState| s.voice_use_existing())
                .build(kit)
                .key("voice-use-existing"),
        );
    block_row(
        kit,
        &t!("Models"),
        Some(&t!(
            "Whisper models run on this computer. Select languages for balanced recommendations."
        )),
        None,
        col()
            .w_full()
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(col().grow(1.0).shrink().min_w(0.0).child(search))
                    .child(languages)
                    .child(sort),
            )
            .child(downloaded)
            .child(cards)
            .children(page.model_error.as_ref().map(|e| {
                text(e.clone())
                    .role("alert")
                    .font(kit.ty.small)
                    .color(kit.c.danger.fg)
                    .wrap()
            }))
            .child(existing),
    )
}

fn badge(kit: &Kit, label: String, help: String, icon: &'static rune::Icon) -> El {
    row()
        .help(help)
        .h(20.0)
        .px(6.0)
        .gap(4.0)
        .center_y()
        .radius(kit.radius.sm)
        .border(1.0, kit.c.border_muted)
        .child(glyph(icon, 11.0, kit.c.icon_muted))
        .child(text(label).font(kit.ty.small).color(kit.c.text_muted))
}

fn model_card(state: &AppState, kit: &Kit, model: &Model) -> El {
    let status = model_state(state, model);
    let installed = status == ModelState::Installed;
    let active = installed && state.settings.voice.model_id == model.id;
    let progress = state.voice.page.downloads.get(&model.id);
    let percent = progress.map_or(0, |p| models::download_percent(p.downloaded(), model.size));
    let (select_id, download_id, cancel_id, delete_id) = (
        model.id.clone(),
        model.id.clone(),
        model.id.clone(),
        model.id.clone(),
    );
    let mut badges = row().gap(6.0).wrap().center_y();
    if model.recommended {
        badges = badges.child(badge(
            kit,
            t!("Recommended"),
            t!("Balanced accuracy and speed for your selected languages on Handy\u{2019}s reference benchmarks."),
            &icons::STAR,
        ));
    }
    if model.supports_streaming {
        badges = badges.child(badge(
            kit,
            t!("Live preview"),
            t!("Shows words in your draft as you speak, before the recording finishes."),
            &icons::AUDIO_LINES,
        ));
    }
    if model.supports_translation {
        badges = badges.child(badge(
            kit,
            t!("Translate"),
            t!("Can write English text from speech in another language. Turn on Translate to English to use it."),
            &icons::LANGUAGES,
        ));
    }
    let facts = {
        let mut facts = Vec::new();
        if model.languages.len() > 1 {
            facts.push(t!(
                "{count, plural, one {{count} language} other {{count} languages}}",
                count = model.languages.len()
            ));
        } else if let Some(only) = model.languages.first() {
            facts.push(language::label(only));
        }
        facts.push(t!("{size} MB", size = models::megabytes(model.size)));
        facts.join(" \u{b7} ")
    };
    let mut details = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .child(
            row()
                .gap(6.0)
                .wrap()
                .center_y()
                .child(
                    text(model.name.clone())
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base),
                )
                .child(badges),
        )
        .child(
            text(model.description.clone())
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap(),
        );
    if let Some(from) = state.voice.store.linked_from(model) {
        details = details.child(
            text(t!(
                "Using your file at {path}",
                path = from.to_string_lossy().as_ref()
            ))
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .wrap(),
        );
    }
    details = details.child(text(facts).font(kit.ty.small).color(kit.c.text_muted));
    if matches!(status, ModelState::Downloading | ModelState::Verifying) {
        details = details
            .child(
                col()
                    .key(format!("voice-download-{}", model.id))
                    .role("progressbar")
                    .label(t!("{name} download progress", name = model.name.as_str()))
                    .child(crate::voice_pill::bar(kit, percent as f32 / 100.0, 260.0)),
            )
            .child(
                text(if status == ModelState::Verifying {
                    t!("Verifying download\u{2026}")
                } else {
                    t!("{percent}% downloaded", percent = percent)
                })
                .font(kit.ty.small)
                .color(kit.c.text_muted),
            );
    }
    let mut actions = row().gap(6.0).center_y();
    if active {
        actions = actions.child(test_button(state, kit));
    }
    actions = actions.child(match status {
        ModelState::Downloading | ModelState::Verifying => icon_button(
            kit,
            format!("voice-cancel-{}", model.id),
            t!("Cancel {name} download", name = model.name.as_str()),
            &icons::CLOSE,
            true,
        )
        .on_press(move |s: &mut AppState| s.voice_cancel_download(&cancel_id)),
        ModelState::Downloadable => small_button(
            kit,
            format!("voice-download-btn-{}", model.id),
            jsx!("Download"),
            Some(&icons::DOWNLOAD),
        )
        .on_press(move |s: &mut AppState| s.voice_download(&download_id)),
        ModelState::Installed if active => small_button(
            kit,
            format!("voice-selected-{}", model.id),
            jsx!("Selected"),
            Some(&icons::CHECK),
        )
        .opacity(0.6)
        .disabled(true),
        ModelState::Installed => small_button(
            kit,
            format!("voice-use-{}", model.id),
            jsx!("Use model"),
            None,
        )
        .on_press(move |s: &mut AppState| s.voice_select_model(&select_id)),
    });
    if installed {
        let linked = state.voice.store.linked_from(model).is_some();
        actions = actions.child(
            icon_button(
                kit,
                format!("voice-delete-{}", model.id),
                if linked {
                    t!(
                        "Stop using your {name} file; the file stays on disk",
                        name = model.name.as_str()
                    )
                } else {
                    t!("Delete {name}", name = model.name.as_str())
                },
                if linked {
                    &icons::UNLINK_2
                } else {
                    &icons::TRASH
                },
                true,
            )
            .on_press(move |s: &mut AppState| s.voice_delete_model(&delete_id)),
        );
    }
    let mut card = col().w_full().px(12.0).py(12.0).gap(8.0).child(
        row()
            .w_full()
            .gap(12.0)
            .items_start()
            .child(details)
            .child(actions),
    );
    if active && state.voice.page.test.shown {
        card = card.child(test_box(state, kit));
    }
    card
}

/// T3's "Test model": say a sentence and see exactly what the model heard.
fn test_button(state: &AppState, kit: &Kit) -> El {
    let target = Target::ModelTest;
    let shown = state.voice.state_for(&target);
    if shown.phase != ochre_voice::dictation::Phase::Idle {
        return crate::voice_pill::pill(state, kit, &target).unwrap_or_else(el);
    }
    small_button(
        kit,
        "voice-test-model".into(),
        jsx!("Test model"),
        Some(&icons::MIC),
    )
    .opacity(if state.voice.busy_elsewhere(&target) {
        0.5
    } else {
        1.0
    })
    .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
        s.voice.page.test.shown = true;
        s.voice.page.test.transcript = None;
        s.voice_start(Target::ModelTest, tx);
    })
}

fn test_box(state: &AppState, kit: &Kit) -> El {
    let test = &state.voice.page.test;
    let preview = state.voice.preview_for(&Target::ModelTest);
    let body: El = if let Some((committed, tentative)) = preview {
        col()
            .child(
                text(committed.clone())
                    .font(kit.ty.ui)
                    .color(kit.c.text_base)
                    .wrap(),
            )
            .child(
                text(tentative.clone())
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted)
                    .wrap(),
            )
    } else if let Some(transcript) = &test.transcript {
        col().child(
            text(if transcript.is_empty() {
                t!("No speech recognized. Try again.")
            } else {
                transcript.clone()
            })
            .key("voice-test-transcript")
            .role("status")
            .label(t!("Test transcript"))
            .font(kit.ty.ui)
            .color(kit.c.text_base)
            .wrap()
            .selectable(true),
        )
    } else {
        col().child(
            text(jsx!(
                "Say a sentence. Cleanup is skipped, so you see exactly what the model heard."
            ))
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .wrap(),
        )
    };
    row()
        .w_full()
        .gap(12.0)
        .px(12.0)
        .py(6.0)
        .radius(kit.radius.lg)
        .border(1.0, kit.c.border_muted)
        .fill(kit.c.layer_02)
        .child(body.grow(1.0).shrink().min_w(0.0))
        .child(
            icon_button(
                kit,
                "voice-test-close".into(),
                t!("Close model test"),
                &icons::CLOSE,
                true,
            )
            .on_press(|s: &mut AppState| {
                s.voice_cancel();
                s.voice.page.test.shown = false;
            }),
        )
}

// ---- advanced ----

fn advanced_rows(state: &AppState, kit: &Kit) -> Vec<El> {
    let v = &state.settings.voice;
    vec![
        settings_row(
            kit,
            &t!("Streaming transcription"),
            Some(&t!(
                "Transcribe while recording. Turn off to transcribe after stopping, which may help when live transcription falls behind."
            )),
            switch_row(
                &t!("Streaming transcription"),
                v.streaming,
                |s: &mut AppState| s.voice_save(|v| v.streaming = !v.streaming),
            )
            .build(kit),
        ),
        settings_row(
            kit,
            &t!("Hardware"),
            Some(&t!(
                "Auto uses the environment\u{2019}s GPU when it has one."
            )),
            owned_select(
                kit,
                "settings-voice-hardware",
                &t!("Transcription hardware"),
                vec![("auto".into(), t!("Auto")), ("cpu".into(), t!("CPU"))],
                v.acceleration.id().to_owned(),
                |s: &mut AppState, id: &str| {
                    s.voice.engine.unload();
                    s.voice_save(|v| v.acceleration = Acceleration::from_id(id))
                },
            ),
        ),
        settings_row(
            kit,
            &t!("Unload model"),
            Some(&t!(
                "Release the model\u{2019}s memory on the environment after it sits idle."
            )),
            owned_select(
                kit,
                "settings-voice-unload",
                &t!("Unload model"),
                Unload::ALL
                    .into_iter()
                    .map(|u| (u.id().to_owned(), unload_label(u)))
                    .collect(),
                v.unload.id().to_owned(),
                |s: &mut AppState, id: &str| s.voice_save(|v| v.unload = Unload::from_id(id)),
            ),
        ),
        model_memory_row(state, kit),
    ]
}

/// T3's `SpeechModelMemoryRow`: what the engine holds, and a button that frees it now.
fn model_memory_row(state: &AppState, kit: &Kit) -> El {
    let (loaded, busy) = (state.voice.engine.is_loaded(), state.voice.engine.is_busy());
    let description = if busy {
        t!("The speech engine is busy.")
    } else if !loaded {
        t!("No speech model is loaded.")
    } else {
        t!("The model reloads the next time you transcribe.")
    };
    settings_row(
        kit,
        &t!("Model memory"),
        Some(&description),
        Button::new(t!("Unload now"))
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .disabled(!loaded || busy)
            .on_press(|s: &mut AppState| s.voice.engine.unload())
            .build(kit)
            .key("voice-unload-now"),
    )
}

fn unload_label(unload: Unload) -> String {
    match unload {
        Unload::Never => msg!("Never", context = "unload the speech model").text(),
        Unload::Immediately => msg!("Immediately").text(),
        Unload::Min2 => msg!("After 2 minutes").text(),
        Unload::Min5 => msg!("After 5 minutes").text(),
        Unload::Min10 => msg!("After 10 minutes").text(),
        Unload::Min15 => msg!("After 15 minutes").text(),
        Unload::Hour1 => msg!("After 1 hour").text(),
    }
}

// ---- dictionary ----

fn dictionary_rows(state: &AppState, kit: &Kit) -> Vec<El> {
    let mut rows = vec![block_row(
        kit,
        &t!("Your dictionary"),
        Some(&t!(
            "Names and terms to spell your way, saved on this device."
        )),
        None,
        dictionary_editor(state, kit, false),
    )];
    let project = state.settings_project.is_some();
    let (title, description) = if project {
        let name = state
            .settings_project
            .as_ref()
            .and_then(|id| state.projects.iter().find(|p| &p.id == id))
            .map(|p| p.name.clone())
            .unwrap_or_default();
        (
            t!("Project dictionary"),
            t!(
                "Used by everyone who dictates in {label}.",
                label = name.as_str()
            ),
        )
    } else {
        (
            t!("Shared dictionary"),
            t!("Used by everyone who dictates on this environment."),
        )
    };
    rows.push(crate::settings_view::scoped_block(
        state,
        kit,
        crate::settings_view::Scoped::SpeechWords,
        &title,
        Some(&description),
        dictionary_editor(state, kit, true),
    ));
    rows
}

fn dictionary_editor(state: &AppState, kit: &Kit, project: bool) -> El {
    let label = if project {
        if state.settings_project.is_some() {
            t!("project dictionary")
        } else {
            t!("shared dictionary")
        }
    } else {
        "dictionary".to_owned()
    };
    let words = state.voice_words(project);
    let draft = if project {
        &state.voice.page.project_term
    } else {
        &state.voice.page.term
    };
    let can_add = {
        let new = new_terms(&draft.text, &words);
        !new.is_empty()
            && new.iter().all(|t| t.chars().count() <= words::MAX_SPELLING)
            && words.len() + new.len() <= words::MAX_ENTRIES
    };
    let input = TextArea::new(draft)
        .label(t!(
            "Add a word or phrase to the {label}",
            label = label.as_str()
        ))
        .placeholder(t!("Add words, separated by commas"))
        .width(None)
        .auto_grow(1, 4)
        .on_edit(move |s: &mut AppState| {
            if project {
                &mut s.voice.page.project_term
            } else {
                &mut s.voice.page.term
            }
        })
        .on_key(move |s: &mut AppState, event, _| {
            if matches!(event.key, rune::Key::Enter) && !event.mods.shift {
                s.voice_add_terms(project);
                true
            } else {
                false
            }
        })
        .build(kit)
        .key(if project {
            "voice-project-term"
        } else {
            "voice-term"
        });
    let add = Button::new(jsx!("Add"))
        .variant(ButtonVariant::Outline)
        .disabled(!can_add)
        .on_press(move |s: &mut AppState| s.voice_add_terms(project))
        .build(kit)
        .key(if project {
            "voice-project-add"
        } else {
            "voice-add"
        });
    let mut entries = row()
        .key(format!("voice-entries-{project}"))
        .w_full()
        .gap(6.0)
        .wrap();
    for CustomWord { term, aliases } in &words {
        let editing = state
            .voice
            .page
            .alias
            .as_ref()
            .filter(|(t, p, _)| t == term && *p == project);
        let (alias_term, remove_term) = (term.clone(), term.clone());
        let mut chip = row()
            .gap(4.0)
            .h(28.0)
            .pl(8.0)
            .pr(2.0)
            .center_y()
            .radius(kit.radius.md)
            .border(1.0, kit.c.border_muted)
            .fill(kit.c.layer_02)
            .child(
                text(term.clone())
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base),
            );
        if !aliases.is_empty() {
            chip = chip.child(
                text(format!("\u{2190} {}", aliases.join(", ")))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            );
        }
        chip = chip.child(match editing {
            Some((_, _, edit)) => TextInput::new(edit)
                .label(t!("Alias for {term}", term = term.as_str()))
                .placeholder(t!("Misspelling"))
                .width(Some(128.0))
                .on_edit(|s: &mut AppState| {
                    &mut s
                        .voice
                        .page
                        .alias
                        .get_or_insert_with(|| (String::new(), false, TextEdit::default()))
                        .2
                })
                .on_submit(|s: &mut AppState, _| s.voice_add_alias())
                .build(kit)
                .key(format!("voice-alias-input-{term}")),
            None => el()
                .key(format!("voice-alias-{project}-{term}"))
                .role("button")
                .label(t!("Add an alias for {term}", term = term.as_str()))
                .focusable(aliases.len() < words::MAX_ALIASES)
                .h(24.0)
                .px(6.0)
                .center()
                .radius(kit.radius.sm)
                .hover(kit.c.hover)
                .opacity(if aliases.len() < words::MAX_ALIASES {
                    1.0
                } else {
                    0.4
                })
                .on_press(move |s: &mut AppState| {
                    s.voice.page.alias = Some((alias_term.clone(), project, TextEdit::default()));
                })
                .child(
                    text(jsx!("Alias"))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                ),
        });
        chip = chip.child(
            icon_button(
                kit,
                format!("voice-remove-{project}-{term}"),
                t!("Remove {term}", term = term.as_str()),
                &icons::CLOSE,
                true,
            )
            .on_press(move |s: &mut AppState| {
                let next = s
                    .voice_words(project)
                    .into_iter()
                    .filter(|w| w.term != remove_term)
                    .collect();
                s.voice_set_words(project, next);
            }),
        );
        entries = entries.child(chip);
    }
    col()
        .w_full()
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_start()
                .child(col().grow(1.0).shrink().min_w(0.0).child(input))
                .child(add),
        )
        .children((!words.is_empty()).then_some(entries))
}

// ---- cleanup ----

fn cleanup_rows(state: &AppState, kit: &Kit) -> Vec<El> {
    let v = &state.settings.voice;
    let mut rows = vec![settings_row(
        kit,
        &t!("Clean up transcripts"),
        Some(&t!(
            "Off by default. Sends the transcript and nearby draft text, never audio, to the cleanup model."
        )),
        switch_row(
            &t!("Clean up transcripts"),
            v.cleanup,
            |s: &mut AppState| s.voice_save(|v| v.cleanup = !v.cleanup),
        )
        .build(kit),
    )];
    if !v.cleanup {
        return rows;
    }
    let custom = v.cleanup_prompt.custom;
    let mut instructions = vec![owned_select(
        kit,
        "settings-voice-cleanup-instructions",
        &t!("Cleanup instructions"),
        vec![
            ("default".into(), jsx!("Built-in")),
            ("custom".into(), jsx!("Custom")),
        ],
        if custom { "custom" } else { "default" }.to_owned(),
        |s: &mut AppState, id: &str| {
            let custom = id == "custom";
            s.voice_save(|v| {
                v.cleanup_prompt.custom = custom;
                if custom && v.cleanup_prompt.custom_instructions.trim().is_empty() {
                    v.cleanup_prompt.custom_instructions =
                        ochre_voice::cleanup::DEFAULT_PROMPT.to_owned();
                }
            });
            let text = s.settings.voice.cleanup_prompt.custom_instructions.clone();
            s.voice.page.instructions.replace_text(&text);
        },
    )];
    let mut row_el = settings_row(
        kit,
        &t!("Instructions"),
        Some(&if custom {
            t!("Your own instructions for cleanup.")
        } else {
            t!("Fix punctuation, numbers, lists, and spoken corrections.")
        }),
        instructions.remove(0),
    );
    if custom {
        row_el = col().w_full().child(row_el).child(
            col().w_full().px(16.0).pb(12.0).child(
                TextArea::new(&state.voice.page.instructions)
                    .label(t!("Custom cleanup instructions"))
                    .width(None)
                    .auto_grow(4, 12)
                    .on_edit(|s: &mut AppState| &mut s.voice.page.instructions)
                    .on_change(|s: &mut AppState, _| {
                        let text: String = s
                            .voice
                            .page
                            .instructions
                            .text
                            .chars()
                            .take(10_000)
                            .collect();
                        s.voice_save(|v| {
                            v.cleanup_prompt = CleanupPrompt {
                                custom: true,
                                custom_instructions: text,
                            }
                        });
                    })
                    .build(kit)
                    .key("voice-cleanup-text"),
            ),
        );
    }
    rows.push(row_el);
    rows.push(cleanup_model_row(state, kit));
    rows.push(settings_row(
        kit,
        &t!("Correction cue"),
        Some(&t!(
            "The phrase you say to fix a mistake, like \u{201c}scratch that\u{201d}."
        )),
        TextInput::new(&state.voice.page.cue)
            .label(t!("Correction cue"))
            .placeholder("sorry")
            .width(Some(160.0))
            .on_edit(|s: &mut AppState| &mut s.voice.page.cue)
            .on_change(|s: &mut AppState, _| {
                let cue: String = s.voice.page.cue.text.trim().chars().take(50).collect();
                s.voice_save(|v| v.correction_word = cue);
            })
            .build(kit),
    ));
    let _ = (plain_row, Color::WHITE);
    rows
}

fn cleanup_model_row(state: &AppState, kit: &Kit) -> El {
    let v = &state.settings.voice;
    let dedicated = v.cleanup_model.is_some();
    let mut control = row().gap(8.0).center_y();
    if let Some((kind, model)) = &v.cleanup_model {
        control = control.child(
            text(format!("{} \u{b7} {}", kind.label(), model))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
    }
    control = control.child(
        switch_row(
            &t!("Use a separate cleanup model"),
            dedicated,
            |s: &mut AppState| {
                let sc = s.settings.source_control.clone();
                s.voice_save(|v| {
                    v.cleanup_model = if v.cleanup_model.is_some() {
                        None
                    } else {
                        Some((
                            sc.writer_provider,
                            sc.writer_model.unwrap_or_else(|| "haiku".into()),
                        ))
                    }
                })
            },
        )
        .build(kit),
    );
    settings_row(
        kit,
        &t!("Cleanup model"),
        Some(&t!(
            "Model for transcript cleanup, such as a cheaper or faster one. When disabled, use the text generation model configured for this environment."
        )),
        control,
    )
}

impl AppState {
    /// The page opens with its fields filled from the settings.
    pub(crate) fn voice_page_opened(&mut self) {
        self.voice_seed();
        self.read_aloud_load();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeking_moves_the_position_and_asks_the_audio_to_follow_when_the_drag_ends() {
        let player = new_player(false);
        player.seek_to(Duration::from_secs(4), false);
        assert!(player.position() >= Duration::from_secs(4));
        assert!(player.position() < Duration::from_secs(5));
        assert_eq!(player.seek.load(Ordering::SeqCst), NO_SEEK, "mid-drag");
        player.seek_to(Duration::from_millis(2500), true);
        assert_eq!(player.seek.load(Ordering::SeqCst), 2500);
        // A paused player keeps the point it was moved to.
        let paused = new_player(true);
        paused.seek_to(Duration::from_secs(3), true);
        std::thread::sleep(Duration::from_millis(30));
        let at = paused.position();
        assert!(
            at >= Duration::from_secs(3) && at < Duration::from_millis(3020),
            "{at:?}"
        );
    }
}
