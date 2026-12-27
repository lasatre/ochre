//! Read aloud (T3's `readAloud.ts` controller, `ReadAloudButton`, `ReadAloudBar` and
//! `ReadAloudSettingsSection`): a finished reply is read with a system voice or a hosted one, the
//! word being said is lit in the reply, and a player above the composer pauses, stops and changes
//! the speed.
//!
//! A reply is split into pieces (`read_aloud_text`); each is made into audio with its word
//! positions, the next ones while one plays, and played piece by piece through the `Platform`'s
//! speakers. System voices run in this window (`Platform::speech_speak`); hosted ones go through
//! the host, which holds the key (`speech_synthesize`).
//!
//! Not ported: T3's local models (Kokoro, Qwen, Piper) and the word-timing model, since Windows'
//! own voices need no download; reading from a clicked word; reading from the selection; maths
//! and emoji read as words.
#![cfg_attr(
    target_arch = "wasm32",
    allow(
        dead_code,
        reason = "the browser build has no voice page to set read aloud up in"
    )
)]

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use base64::Engine as _;
use ochre_core::time::Instant;
use ochre_i18n::{jsx, t};
use ochre_wire::read_aloud::{
    READ_ALOUD_SPEEDS, ReadAloudProvider, ReadAloudSettings, SpeechCatalog, SpeechCatalogRequest,
    SpeechSynthesize, SpeechWord, Synthesized, SystemVoice,
};
use rune::{El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Highlight, Kit};

use crate::app::{AppState, Incoming, wake_every};
use crate::icons;
use crate::layout::tap;
use crate::platform::AudioPlay;
use crate::read_aloud_text::{self as speak, ADDED, Span, Spoken};
use crate::settings_view::{owned_select, plain_row, settings_row, switch_row};
use crate::view::glyph;

type Marks = Vec<(Vec<Range<usize>>, Highlight)>;

/// T3's `read-aloud-preview`: the sample the settings play.
const PREVIEW_ID: &str = "read-aloud-preview";
/// The first piece is short so reading starts soon; later ones are what a hosted voice takes.
const FIRST_PIECE: usize = 400;
const PIECE: usize = 1000;
/// Pieces made ahead of the one being played.
const AHEAD: usize = 2;
/// A word counts as started this soon before its time (T3's `WORD_START_TOLERANCE_SECONDS`).
const WORD_TOLERANCE: f64 = 0.06;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Loading,
    Playing,
    Paused,
}

/// A piece made into audio at one speed.
struct Prepared {
    rate: u32,
    samples: Vec<f32>,
    /// Offsets are characters of the piece's text.
    words: Vec<SpeechWord>,
}

enum Piece {
    Waiting,
    Asked,
    Ready(Arc<Prepared>),
}

struct Reading {
    id: String,
    spoken: Spoken,
    settings: ReadAloudSettings,
    spans: Vec<Span>,
    pieces: Vec<Piece>,
    /// Which piece is playing, or waited for.
    current: usize,
    status: Status,
    player: Option<Box<dyn AudioPlay>>,
    /// Seconds of the piece played before the last pause, and when it last resumed.
    played: f64,
    resumed: Option<Instant>,
    generation: u64,
}

/// A catalog of a hosted provider, or the wait for it.
enum Catalog {
    Loading,
    Ready(SpeechCatalog),
}

pub(crate) struct KeyDialog {
    provider: ReadAloudProvider,
    saved: bool,
    pub(crate) key: TextEdit,
    error: Option<String>,
}

#[derive(Default)]
pub(crate) struct ReadAloud {
    reading: Option<Reading>,
    generation: u64,
    voices: Option<Vec<SystemVoice>>,
    catalogs: BTreeMap<ReadAloudProvider, Catalog>,
    pub(crate) key: Option<KeyDialog>,
    next_tick: f64,
    /// The word lit now, to repaint only when it moves.
    lit: Option<(String, Range<usize>)>,
}

impl Reading {
    fn position(&self) -> f64 {
        self.played + self.resumed.map_or(0.0, |at| at.elapsed().as_secs_f64())
    }

    fn prepared(&self) -> Option<&Arc<Prepared>> {
        match self.pieces.get(self.current) {
            Some(Piece::Ready(prepared)) => Some(prepared),
            _ => None,
        }
    }

    /// The word being said, in characters of the spoken text.
    fn word(&self) -> Option<Range<usize>> {
        let prepared = self.prepared()?;
        let at = self.position() + WORD_TOLERANCE;
        let index = prepared.words.partition_point(|w| w.start_seconds <= at);
        let word = prepared.words.get(index.checked_sub(1)?)?;
        let offset = self.spans.get(self.current)?.start;
        Some(offset + word.start..offset + word.end)
    }
}

fn speed_label(speed: f32) -> String {
    let text = format!("{speed:.2}");
    format!("{}\u{d7}", text.trim_end_matches('0').trim_end_matches('.'))
}

// ---- starting and stopping ----

impl AppState {
    /// T3's `ReadAloudButton` press: stop what this reply is saying, resume it, or read it.
    pub(crate) fn read_aloud_toggle(&mut self, id: &str, markdown: &str) {
        match self.read_aloud.reading.as_ref() {
            Some(reading) if reading.id == id && reading.status == Status::Paused => {
                self.read_aloud_resume()
            }
            Some(reading) if reading.id == id => self.read_aloud_stop(),
            _ => self.read_aloud_start(id, markdown),
        }
    }

    pub(crate) fn read_aloud_start(&mut self, id: &str, markdown: &str) {
        let settings = self.settings.voice.read_aloud.clone();
        if settings.provider == ReadAloudProvider::Off {
            return;
        }
        let spoken = if id == PREVIEW_ID {
            // The sample is plain words, never Markdown.
            Spoken {
                text: markdown.to_owned(),
                sources: vec![ADDED; markdown.chars().count()],
                blocks: Vec::new(),
            }
        } else {
            speak::speech(markdown, settings.skip_code_blocks)
        };
        self.read_aloud_run(id, spoken, settings, 0);
    }

    /// Reads `spoken` from character `from`, the start of a sentence.
    fn read_aloud_run(
        &mut self,
        id: &str,
        spoken: Spoken,
        settings: ReadAloudSettings,
        from: usize,
    ) {
        self.read_aloud_stop();
        let tail: String = spoken.text.chars().skip(from).collect();
        let spans: Vec<Span> = speak::split(&tail, FIRST_PIECE, PIECE)
            .into_iter()
            .map(|span| Span {
                start: span.start + from,
                text: span.text,
            })
            .collect();
        if spans.is_empty() {
            self.toast(
                t!("Could not read aloud"),
                Some(t!("There is no text to read.")),
                true,
                ochre_wire::source_control::Cta::None,
            );
            return;
        }
        self.read_aloud.generation += 1;
        let generation = self.read_aloud.generation;
        let pieces = spans.iter().map(|_| Piece::Waiting).collect();
        self.read_aloud.reading = Some(Reading {
            id: id.to_owned(),
            spoken,
            settings,
            spans,
            pieces,
            current: 0,
            status: Status::Loading,
            player: None,
            played: 0.0,
            resumed: None,
            generation,
        });
        self.read_aloud_prepare();
    }

    pub(crate) fn read_aloud_stop(&mut self) {
        if let Some(reading) = self.read_aloud.reading.take()
            && let Some(player) = reading.player
        {
            player.stop();
        }
        self.read_aloud.lit = None;
        self.read_aloud.generation += 1;
    }

    pub(crate) fn read_aloud_pause(&mut self) {
        let Some(reading) = self.read_aloud.reading.as_mut() else {
            return;
        };
        if reading.status != Status::Playing {
            return;
        }
        if let Some(player) = &reading.player {
            player.pause();
        }
        reading.played = reading.position();
        reading.resumed = None;
        reading.status = Status::Paused;
    }

    pub(crate) fn read_aloud_resume(&mut self) {
        let Some(reading) = self.read_aloud.reading.as_mut() else {
            return;
        };
        if reading.status != Status::Paused {
            return;
        }
        if let Some(player) = &reading.player {
            player.resume();
        }
        reading.resumed = Some(Instant::now());
        reading.status = Status::Playing;
    }

    /// The player's speed: the voice speaks at the new speed from the sentence being read (T3
    /// keeps the reply's place).
    pub(crate) fn read_aloud_set_speed(&mut self, speed: f32) {
        self.voice_save(|v| v.read_aloud.speed = speed);
        let Some(reading) = self.read_aloud.reading.as_ref() else {
            return;
        };
        let paused = reading.status == Status::Paused;
        let id = reading.id.clone();
        let at = reading
            .word()
            .map_or(reading.spans[reading.current].start, |w| w.start);
        let from = speak::sentence_start(&reading.spoken.text, at);
        let spoken = reading.spoken.clone();
        let mut settings = reading.settings.clone();
        settings.speed = speed;
        self.read_aloud_run(&id, spoken, settings, from);
        if paused && let Some(reading) = self.read_aloud.reading.as_mut() {
            reading.status = Status::Paused;
        }
    }

    // ---- making the audio ----

    /// Asks for the pieces from the current one to `AHEAD` after it that nobody asked for.
    fn read_aloud_prepare(&mut self) {
        let Some(reading) = self.read_aloud.reading.as_mut() else {
            return;
        };
        let last = (reading.current + AHEAD).min(reading.pieces.len() - 1);
        let mut asks = Vec::new();
        for index in reading.current..=last {
            if matches!(reading.pieces[index], Piece::Waiting) {
                reading.pieces[index] = Piece::Asked;
                asks.push((index, reading.spans[index].text.clone()));
            }
        }
        let (settings, generation) = (reading.settings.clone(), reading.generation);
        for (index, piece) in asks {
            self.read_aloud_synthesize(generation, index, piece, settings.clone());
        }
    }

    fn read_aloud_synthesize(
        &mut self,
        generation: u64,
        index: usize,
        piece: String,
        settings: ReadAloudSettings,
    ) {
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let deliver = move |result: Result<Prepared, String>| {
            let apply: Box<dyn FnOnce(&mut AppState) + Send> = Box::new(move |state| {
                state.read_aloud_prepared(generation, index, result.map(Arc::new));
            });
            if sender.send(Incoming::Settings(apply)).is_ok() {
                wake();
            }
        };
        if settings.provider == ReadAloudProvider::System {
            let platform = self.platform.clone();
            self.spawn_blocking(move || {
                deliver(
                    platform
                        .speech_speak(&piece, &settings.voice, settings.speed)
                        .map(|spoken| Prepared {
                            rate: spoken.rate,
                            samples: spoken.samples,
                            words: spoken.words,
                        }),
                );
            });
            return;
        }
        let client = self.client.here().clone();
        let speed = settings.speed;
        let request = SpeechSynthesize {
            provider: settings.provider,
            text: piece,
            model: settings.model,
            voice: settings.voice,
            speed,
            language: settings.language,
        };
        self.spawn(async move {
            let answer = client
                .call::<ochre_wire::method::SpeechSynthesizeMethod>(request)
                .await
                .map_err(|e| crate::client_calls::engine_text(&e));
            deliver(answer.and_then(|audio| decode(audio, speed)));
        });
    }

    fn read_aloud_prepared(
        &mut self,
        generation: u64,
        index: usize,
        result: Result<Arc<Prepared>, String>,
    ) {
        let Some(reading) = self.read_aloud.reading.as_mut() else {
            return;
        };
        if reading.generation != generation {
            return;
        }
        match result {
            Ok(prepared) => {
                reading.pieces[index] = Piece::Ready(prepared);
                if reading.status == Status::Loading && index == reading.current {
                    self.read_aloud_play_current();
                }
            }
            Err(message) => {
                self.read_aloud_stop();
                self.toast(
                    t!("Could not read aloud"),
                    Some(message),
                    true,
                    ochre_wire::source_control::Cta::None,
                );
            }
        }
    }

    /// Starts the current piece, and asks for the ones after it.
    fn read_aloud_play_current(&mut self) {
        let Some(output) = self.platform.audio_output() else {
            self.read_aloud_stop();
            self.toast(
                t!("Could not read aloud"),
                Some(t!("There is no sound output.")),
                true,
                ochre_wire::source_control::Cta::None,
            );
            return;
        };
        let Some(reading) = self.read_aloud.reading.as_mut() else {
            return;
        };
        let Some(prepared) = reading.prepared().cloned() else {
            return;
        };
        let paused = reading.status == Status::Paused;
        reading.player = Some(output.start(prepared.samples.clone(), prepared.rate, paused));
        reading.played = 0.0;
        reading.resumed = (!paused).then(Instant::now);
        if !paused {
            reading.status = Status::Playing;
        }
        self.read_aloud_prepare();
    }

    // ---- the tick ----

    /// Moves on when a piece ends and lights the word being said.
    pub(crate) fn read_aloud_tick(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let Some(reading) = self.read_aloud.reading.as_mut() else {
            return false;
        };
        // Leaving the thread stops reading it (the settings' sample belongs to no thread).
        if reading.id != PREVIEW_ID
            && !self
                .thread
                .as_ref()
                .is_some_and(|t| t.items.iter().any(|i| i.id.to_string() == reading.id))
        {
            self.read_aloud_stop();
            return true;
        }
        let mut changed = false;
        if reading.status == Status::Playing
            && reading.player.as_ref().is_some_and(|p| p.finished())
        {
            reading.player = None;
            reading.current += 1;
            reading.played = 0.0;
            reading.resumed = None;
            changed = true;
            if reading.current >= reading.pieces.len() {
                self.read_aloud_stop();
                return true;
            }
            reading.status = Status::Loading;
            if reading.prepared().is_some() {
                self.read_aloud_play_current();
            } else {
                self.read_aloud_prepare();
            }
        }
        let Some(reading) = self.read_aloud.reading.as_ref() else {
            return changed;
        };
        let lit = reading.word().map(|w| (reading.id.clone(), w));
        if lit != self.read_aloud.lit {
            self.read_aloud.lit = lit;
            changed = true;
        }
        if reading.status != Status::Paused {
            wake_every(clock, &mut self.read_aloud.next_tick, 0.05, tx);
        }
        changed
    }

    // ---- lists and keys ----

    /// Lists what the provider in use offers: this machine's voices, or a hosted catalog.
    pub(crate) fn read_aloud_load(&mut self) {
        let provider = self.settings.voice.read_aloud.provider;
        // Asked again while there are none: they can be installed.
        if provider == ReadAloudProvider::System
            && self.read_aloud.voices.as_ref().is_none_or(Vec::is_empty)
        {
            let platform = self.platform.clone();
            self.spawn_blocking_then(
                move || platform.speech_voices(),
                |state, voices| state.read_aloud.voices = Some(voices),
            );
        }
        self.read_aloud_catalog(provider);
    }

    /// Runs `work` off the UI thread and hands its answer to `then` on it.
    fn spawn_blocking_then<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + ochre_core::marker::MaybeSend + 'static,
        then: impl FnOnce(&mut AppState, T) + Send + 'static,
    ) {
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        self.spawn_blocking(move || {
            let answer = work();
            let apply: Box<dyn FnOnce(&mut AppState) + Send> =
                Box::new(move |state| then(state, answer));
            if sender.send(Incoming::Settings(apply)).is_ok() {
                wake();
            }
        });
    }

    fn read_aloud_catalog(&mut self, provider: ReadAloudProvider) {
        if !provider.is_cloud() || self.read_aloud.catalogs.contains_key(&provider) {
            return;
        }
        self.read_aloud.catalogs.insert(provider, Catalog::Loading);
        let client = self.client.here().clone();
        self.ask_then(
            async move {
                client
                    .call::<ochre_wire::method::SpeechCatalogMethod>(SpeechCatalogRequest {
                        provider,
                    })
                    .await
                    .unwrap_or_else(|e| SpeechCatalog {
                        error: Some(crate::client_calls::engine_text(&e)),
                        ..SpeechCatalog::default()
                    })
            },
            move |state, catalog| {
                state
                    .read_aloud
                    .catalogs
                    .insert(provider, Catalog::Ready(catalog));
            },
        );
    }
}

/// The audio of a hosted answer, at the speed asked: a provider that did not speak at it gets
/// its audio stretched here.
fn decode(audio: Synthesized, speed: f32) -> Result<Prepared, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(audio.pcm.as_bytes())
        .map_err(|_| t!("The speech could not be read."))?;
    let mut samples: Vec<f32> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|s| f32::from(i16::from_le_bytes(*s)) / 32_768.0)
        .collect();
    let mut words = audio.words;
    if !audio.speed_applied && (speed - 1.0).abs() > 0.01 {
        samples = crate::read_aloud_audio::stretch(&samples, audio.rate, speed);
        for word in &mut words {
            word.start_seconds /= f64::from(speed);
            word.end_seconds /= f64::from(speed);
        }
    }
    Ok(Prepared {
        rate: audio.rate,
        samples,
        words,
    })
}

// ---- the reply ----

/// The paragraph and word being read, as highlights of the reply's Markdown.
pub(crate) fn highlights(state: &AppState, item_id: &str, source: &str, kit: &Kit) -> Marks {
    let Some(reading) = state
        .read_aloud
        .reading
        .as_ref()
        .filter(|r| r.id == item_id)
    else {
        return Vec::new();
    };
    let Some(word) = reading.word() else {
        return Vec::new();
    };
    let dark = kit.c.text_base.luminance() > 0.5;
    let paragraph = Highlight::new().bg(kit.c.info.bg).radius(0.0).pad(0.0);
    let word_mark = Highlight::new()
        .bg(kit.c.bg_accent)
        .fg(
            if dark && crate::theme::contrast(kit.c.text_base, kit.c.bg_accent) >= 4.5 {
                kit.c.text_base
            } else {
                kit.c.submit_icon
            },
        )
        .radius(0.0)
        .pad(0.0);
    let mut marks = Vec::new();
    if let Some(block) = reading
        .spoken
        .blocks
        .iter()
        .find(|b| b.spoken.start <= word.start && word.start < b.spoken.end)
        && block.source.end <= source.len()
    {
        marks.push((vec![block.source.clone()], paragraph));
    }
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for index in word {
        let Some(&at) = reading.spoken.sources.get(index) else {
            break;
        };
        if at == ADDED {
            continue;
        }
        let at = at as usize;
        let Some(c) = source.get(at..).and_then(|rest| rest.chars().next()) else {
            continue;
        };
        let end = at + c.len_utf8();
        match ranges.last_mut() {
            Some(last) if last.end == at => last.end = end,
            _ => ranges.push(at..end),
        }
    }
    if !ranges.is_empty() {
        marks.push((ranges, word_mark));
    }
    marks
}

/// T3's `ReadAloudButton`: a speaker beside Copy that reads the reply, stops it, or resumes it.
pub(crate) fn button(state: &AppState, item_id: &str, source: &str, kit: &Kit) -> Option<El> {
    if state.settings.voice.read_aloud.provider == ReadAloudProvider::Off {
        return None;
    }
    let reading = state
        .read_aloud
        .reading
        .as_ref()
        .filter(|r| r.id == item_id);
    let (label, active) = match reading.map(|r| r.status) {
        Some(Status::Loading) => (t!("Cancel speech generation"), true),
        Some(Status::Playing) => (t!("Stop reading"), true),
        Some(Status::Paused) => (t!("Resume reading"), true),
        None => (t!("Read aloud"), false),
    };
    let (id, markdown) = (item_id.to_owned(), source.to_owned());
    Some(
        el().key(format!("read-aloud-{item_id}"))
            .role("button")
            .label(label.clone())
            .help(label)
            .size(tap(28.0), tap(28.0))
            .center()
            .radius(kit.radius.md)
            .focusable(true)
            .hover(kit.c.hover)
            .on_press(move |state: &mut AppState| state.read_aloud_toggle(&id, &markdown))
            .child(glyph(
                &icons::VOLUME_2,
                15.0,
                if active {
                    kit.c.text_accent
                } else {
                    kit.c.icon_muted
                },
            )),
    )
}

/// T3's `ReadAloudBar`: what reading is doing, and its pause, speed and stop controls.
pub(crate) fn bar(state: &AppState, kit: &Kit) -> Option<El> {
    let reading = state
        .read_aloud
        .reading
        .as_ref()
        .filter(|r| r.id != PREVIEW_ID)?;
    let paused = reading.status == Status::Paused;
    let toggle = if paused {
        t!("Resume reading")
    } else {
        t!("Pause reading")
    };
    let round = |key: &'static str, label: String, icon: &'static rune::Icon| {
        el().key(key)
            .role("button")
            .label(label.clone())
            .help(label)
            .size(tap(24.0), tap(24.0))
            .center()
            .radius(kit.radius.sm)
            .focusable(true)
            .hover(kit.c.hover)
            .child(glyph(icon, 13.0, kit.c.icon_muted))
    };
    let speed = state.settings.voice.read_aloud.speed;
    let mut speeds: Vec<(String, String)> = READ_ALOUD_SPEEDS
        .iter()
        .map(|s| (s.to_string(), speed_label(*s)))
        .collect();
    let current = speed.to_string();
    if !speeds.iter().any(|(id, _)| *id == current) {
        speeds.push((current.clone(), speed_label(speed)));
    }
    Some(
        row()
            .key("read-aloud-bar")
            .role("toolbar")
            .label(t!("Read aloud"))
            .w_full()
            .min_h(32.0)
            .px(4.0)
            .gap(6.0)
            .center_y()
            .child(
                round(
                    "read-aloud-toggle",
                    toggle,
                    if paused { &icons::PLAY } else { &icons::PAUSE },
                )
                .on_press(move |s: &mut AppState| {
                    if paused {
                        s.read_aloud_resume()
                    } else {
                        s.read_aloud_pause()
                    }
                }),
            )
            .child(
                text(match reading.status {
                    Status::Loading => t!("Preparing to read"),
                    Status::Paused => t!("Paused"),
                    Status::Playing => t!("Reading aloud"),
                })
                .key("read-aloud-status")
                .role("status")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
            )
            .child(owned_select(
                kit,
                "read-aloud-speed",
                &t!("Read-aloud speed"),
                speeds,
                current,
                |s: &mut AppState, id: &str| {
                    if let Ok(speed) = id.parse::<f32>() {
                        s.read_aloud_set_speed(speed);
                    }
                },
            ))
            .child(
                round("read-aloud-stop", t!("Stop reading"), &icons::SQUARE)
                    .on_press(|s: &mut AppState| s.read_aloud_stop()),
            ),
    )
}

// ---- Settings → Voice → Read aloud ----

fn provider_items() -> Vec<(String, String)> {
    ReadAloudProvider::ALL
        .into_iter()
        .map(|p| {
            let label = match p {
                ReadAloudProvider::Off => t!("Off"),
                ReadAloudProvider::System => t!("System voices"),
                other => other.label().to_owned(),
            };
            (p.id().to_owned(), label)
        })
        .collect()
}

pub(crate) fn rows(state: &AppState, kit: &Kit) -> Vec<El> {
    let settings = state.settings.voice.read_aloud.clone();
    let provider = settings.provider;
    let voices = (provider == ReadAloudProvider::System)
        .then(|| state.read_aloud.voices.clone().unwrap_or_default());
    let voiceless = provider == ReadAloudProvider::System
        && state.read_aloud.voices.as_ref().is_some_and(Vec::is_empty);
    let description = t!(
        "Read completed replies with the play button beside Copy. Hosted providers receive the response text through Ochre; system voices run on your computer."
    );
    let select = owned_select(
        kit,
        "settings-read-aloud-provider",
        &t!("Read-aloud provider"),
        provider_items(),
        provider.id().to_owned(),
        |s: &mut AppState, id: &str| {
            let next = ReadAloudProvider::from_id(id).unwrap_or_default();
            s.read_aloud_stop();
            s.voice_save(|v| {
                v.read_aloud.provider = next;
                v.read_aloud.model.clear();
                v.read_aloud.voice.clear();
            });
            s.read_aloud_load();
            if next.is_cloud() {
                s.open_read_aloud_key(next);
            }
        },
    );
    let control = row()
        .gap(6.0)
        .center_y()
        .child(select)
        .children(provider.is_cloud().then(|| {
            el().key("read-aloud-manage-key")
                .role("button")
                .label(t!("Manage read-aloud key"))
                .help(t!("Manage key"))
                .size(tap(24.0), tap(24.0))
                .center()
                .radius(kit.radius.sm)
                .focusable(true)
                .hover(kit.c.hover)
                .on_press(move |s: &mut AppState| s.open_read_aloud_key(provider))
                .child(glyph(&icons::KEY_ROUND, 13.0, kit.c.icon_muted))
        }));
    let mut rows = vec![settings_row(
        kit,
        &t!("Speech provider"),
        Some(&description),
        control,
    )];
    if provider == ReadAloudProvider::Off {
        return rows;
    }
    if voiceless {
        rows.push(plain_row(
            kit,
            &t!("Voice"),
            Some(&if cfg!(target_os = "linux") {
                t!("This computer has no system voices. Install espeak-ng to add some.")
            } else {
                t!("This computer has no system voices.")
            }),
            el(),
        ));
        return rows;
    }
    let catalog = match state.read_aloud.catalogs.get(&provider) {
        Some(Catalog::Ready(catalog)) => Some(catalog.clone()),
        _ => None,
    };
    if let Some(error) = catalog.as_ref().and_then(|c| c.error.clone()) {
        rows.push(plain_row(
            kit,
            &t!("Speech models"),
            Some(&t!(
                "Could not load speech models. Check the selected environment and provider configuration."
            )),
            text(error)
                .role("alert")
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap()
                .max_w(320.0),
        ));
    }
    if let Some(catalog) = catalog.as_ref().filter(|c| !c.models.is_empty()) {
        let model = if settings.model.is_empty() {
            catalog.default_model.clone()
        } else {
            settings.model.clone()
        };
        if provider != ReadAloudProvider::Xai {
            rows.push(settings_row(
                kit,
                &t!("Model", context = "text-to-speech model setting"),
                Some(&t!(
                    "The {company} model that reads replies aloud.",
                    company = provider.company()
                )),
                owned_select(
                    kit,
                    "settings-read-aloud-model",
                    &t!("Read-aloud model"),
                    catalog
                        .models
                        .iter()
                        .map(|m| (m.id.clone(), m.name.clone()))
                        .collect(),
                    model.clone(),
                    |s: &mut AppState, id: &str| {
                        s.read_aloud_stop();
                        s.voice_save(|v| {
                            v.read_aloud.model = id.to_owned();
                            v.read_aloud.voice.clear();
                        })
                    },
                ),
            ));
        }
        if let Some(entry) = catalog.models.iter().find(|m| m.id == model)
            && !entry.voices.is_empty()
        {
            let mut items = vec![(String::new(), t!("Default", context = "default voice"))];
            items.extend(entry.voices.iter().map(|id| {
                (
                    id.clone(),
                    entry
                        .voice_names
                        .get(id)
                        .cloned()
                        .unwrap_or_else(|| id.clone()),
                )
            }));
            rows.push(voice_row(kit, items, settings.voice.clone()));
        }
    }
    if let Some(voices) = voices {
        let mut items = vec![(String::new(), t!("Default", context = "default voice"))];
        items.extend(voices.iter().map(|v| (v.id.clone(), v.name.clone())));
        rows.push(voice_row(kit, items, settings.voice.clone()));
    }
    let speeds: Vec<(String, String)> = READ_ALOUD_SPEEDS
        .iter()
        .map(|s| (s.to_string(), speed_label(*s)))
        .collect();
    rows.push(settings_row(
        kit,
        &t!("Speed"),
        Some(&t!("Playback speed.")),
        owned_select(
            kit,
            "settings-read-aloud-speed",
            &t!("Read-aloud speed"),
            speeds,
            settings.speed.to_string(),
            |s: &mut AppState, id: &str| {
                if let Ok(speed) = id.parse::<f32>() {
                    s.read_aloud_set_speed(speed);
                }
            },
        ),
    ));
    rows.push(settings_row(
        kit,
        &t!("Skip code blocks"),
        Some(&t!(
            "Read the prose and inline identifiers without narrating fenced code blocks."
        )),
        switch_row(
            &t!("Skip code blocks when reading"),
            settings.skip_code_blocks,
            |s: &mut AppState| {
                s.voice_save(|v| v.read_aloud.skip_code_blocks = !v.read_aloud.skip_code_blocks)
            },
        )
        .build(kit),
    ));
    let previewing = state
        .read_aloud
        .reading
        .as_ref()
        .is_some_and(|r| r.id == PREVIEW_ID);
    rows.push(settings_row(
        kit,
        &t!("Preview", context = "noun, a sample of the voice"),
        Some(&t!(
            "Play a short sample using the selected speech provider."
        )),
        Button::new(if previewing {
            t!("Stop preview")
        } else {
            t!("Play preview")
        })
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut AppState| {
            if previewing {
                s.read_aloud_stop();
            } else {
                s.read_aloud_start(
                    PREVIEW_ID,
                    &t!("This is Ochre. Your agent\u{2019}s response is ready to read aloud."),
                );
            }
        })
        .build(kit)
        .key("read-aloud-preview"),
    ));
    rows
}

fn voice_row(kit: &Kit, items: Vec<(String, String)>, current: String) -> El {
    settings_row(
        kit,
        &t!(
            "Voice",
            context = "the speaker voice used to read text aloud"
        ),
        Some(&t!(
            "An empty value uses the provider\u{2019}s default voice."
        )),
        owned_select(
            kit,
            "settings-read-aloud-voice",
            &t!("Read-aloud voice"),
            items,
            current,
            |s: &mut AppState, id: &str| {
                s.read_aloud_stop();
                s.voice_save(|v| v.read_aloud.voice = id.to_owned())
            },
        ),
    )
}

// ---- the key dialog ----

impl AppState {
    pub(crate) fn open_read_aloud_key(&mut self, provider: ReadAloudProvider) {
        let Some(name) = provider.key_name() else {
            return;
        };
        self.read_aloud.key = Some(KeyDialog {
            provider,
            saved: false,
            key: TextEdit::default(),
            error: None,
        });
        let client = self.client.here().clone();
        self.ask_then(
            async move { crate::client_calls::secret_present(&client, &name).await },
            move |state, saved| {
                if let Some(dialog) = state
                    .read_aloud
                    .key
                    .as_mut()
                    .filter(|d| d.provider == provider)
                {
                    dialog.saved = saved;
                }
            },
        );
    }

    pub(crate) fn read_aloud_key_submit(&mut self, remove: bool) {
        let Some(dialog) = self.read_aloud.key.take() else {
            return;
        };
        let provider = dialog.provider;
        let Some(name) = provider.key_name() else {
            return;
        };
        let typed = dialog.key.text.trim().to_owned();
        let op = if remove {
            Some(crate::client_calls::SecretOp::Remove(name))
        } else if !typed.is_empty() {
            Some(crate::client_calls::SecretOp::Set(name, typed))
        } else {
            None
        };
        let client = self.client.here().clone();
        self.ask_then(
            async move {
                match op {
                    Some(op) => crate::client_calls::secrets(&client, vec![op]).await,
                    None => Ok(()),
                }
            },
            move |state, result| match result {
                // The catalog of a provider is asked again with its new key.
                Ok(()) => {
                    state.read_aloud.catalogs.remove(&provider);
                    state.read_aloud_load();
                }
                Err(error) => {
                    state.read_aloud.key = Some(KeyDialog {
                        error: Some(error),
                        ..dialog
                    });
                }
            },
        );
    }
}

pub(crate) fn key_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(dialog) = &state.read_aloud.key else {
        return;
    };
    let company = dialog.provider.company();
    let typed = dialog.key.text.trim();
    let valid = typed.is_empty() || key_ok(typed);
    let help = if !valid {
        t!("Enter an API key, not a URL or secret reference.")
    } else if dialog.saved {
        t!("Leave blank to keep the saved key.")
    } else {
        t!(
            "Anyone with dictation access to {environment} can bill this key.",
            environment = "Ochre"
        )
    };
    let mut body = col()
        .w_full()
        .gap(6.0)
        .child(
            text(t!("API key"))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(
            TextInput::new(&dialog.key)
                .label(t!("{company} API key", company = company))
                .placeholder(t!("Enter API key"))
                .secure()
                .on_edit(|s: &mut AppState| {
                    &mut s
                        .read_aloud
                        .key
                        .get_or_insert_with(|| KeyDialog {
                            provider: ReadAloudProvider::Xai,
                            saved: false,
                            key: TextEdit::default(),
                            error: None,
                        })
                        .key
                })
                .build(kit)
                .key("read-aloud-key"),
        )
        .child(
            text(help)
                .font(kit.ty.small)
                .color(if valid {
                    kit.c.text_muted
                } else {
                    kit.c.danger.fg
                })
                .wrap(),
        );
    if let Some(error) = &dialog.error {
        body = body.child(
            text(error.clone())
                .role("alert")
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap(),
        );
    }
    let mut buttons = row().w_full().padding(16.0).gap(8.0).center_y();
    if dialog.saved {
        buttons = buttons.child(
            Button::new(jsx!("Remove key\u{2026}"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut AppState| s.read_aloud_key_submit(true))
                .build(kit)
                .key("read-aloud-key-remove"),
        );
    }
    buttons = buttons
        .child(el().grow(1.0))
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut AppState| s.read_aloud.key = None)
                .build(kit)
                .key("read-aloud-key-cancel"),
        )
        .child(
            Button::new(t!("Save key"))
                .control_size(ControlSize::Small)
                .disabled(typed.is_empty() || !valid)
                .on_press(|s: &mut AppState| s.read_aloud_key_submit(false))
                .build(kit)
                .key("read-aloud-key-save"),
        );
    Dialog::new(
        "read-aloud-key",
        t!("Manage {company} key", company = company),
    )
    .description(t!(
        "After you press play, Ochre sends the reply text to {provider}.",
        provider = company
    ))
    .width(448.0)
    .fit()
    .open(true)
    .on_close(|s: &mut AppState| s.read_aloud.key = None)
    .child(col().w_full().px(16.0).py(8.0).child(body))
    .child(buttons)
    .build(kit, overlays);
}

/// T3's `CloudSpeechApiKey`: visible ASCII, trimmed, not a URL.
fn key_ok(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 4096
        && key.bytes().all(|b| (0x21..=0x7e).contains(&b))
        && !key.contains("://")
}

#[cfg(test)]
mod tests;
