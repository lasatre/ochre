//! Voice input, ported from T3 Code's dictation (`apps/server/src/speech`, `apps/web/src/speech`,
//! `packages/client-runtime/src/voice-input`).
//!
//! Everything that can be checked without a microphone or a model is plain code here: the audio
//! format, the resampler and meter, the silence gate, the dictionary and filler-word cleanup, the
//! cloud request shapes, the model store, the dictation state machine and the shortcut rules. The
//! parts that touch hardware are small: [`capture`] (the microphone, on its own thread) and
//! [`whisper`] (the local engine, on a worker thread).

pub mod capture;
pub mod cleanup;
pub mod cloud;
pub mod dictation;
pub mod fake;
pub mod filler;
pub mod gate;
pub mod language;
pub mod mic;
pub mod models;
pub mod options;
pub mod resample;
pub mod shortcut;
pub mod wav;
pub mod words;

#[cfg(feature = "local")]
pub mod whisper;

/// The sample rate every transcriber takes (T3's `SPEECH_SAMPLE_RATE`).
pub const SAMPLE_RATE: u32 = 16_000;

/// T3's `MAX_SPEECH_DURATION_SECONDS`: a recording stops at five minutes.
pub const MAX_RECORDING_SECONDS: u32 = 5 * 60;

/// The most samples one recording can hold.
pub const MAX_SAMPLES: usize = SAMPLE_RATE as usize * MAX_RECORDING_SECONDS as usize;
