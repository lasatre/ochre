//! What a recording carries with it (T3's `SpeechTranscriptionOptions`).

use crate::words::CustomWord;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptionOptions {
    /// `auto` or a language code.
    pub language: String,
    pub translate_to_english: bool,
    pub custom_words: Vec<CustomWord>,
    /// Recognition-only terms, such as the project name; they never rewrite the transcript.
    pub hints: Vec<String>,
    pub remove_filler_words: bool,
    /// Kept through filler removal so transcript cleanup can act on it.
    pub correction_word: Option<String>,
    pub silence_filtering: bool,
}

impl Default for TranscriptionOptions {
    /// T3's `DEFAULT_SPEECH_TRANSCRIPTION_OPTIONS`.
    fn default() -> Self {
        Self {
            language: "auto".into(),
            translate_to_english: false,
            custom_words: Vec::new(),
            hints: Vec::new(),
            remove_filler_words: true,
            correction_word: None,
            silence_filtering: true,
        }
    }
}
