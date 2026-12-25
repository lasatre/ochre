//! Voices on Linux: the eSpeak NG library, the one speech-dispatcher speaks with on the common
//! desktops. It is asked directly because speech-dispatcher plays what it says itself and hands
//! out neither the sound nor the place of each word. It is loaded when it is there; Ochre does
//! not need it to start.

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char, c_int, c_short, c_uint, c_void};
use std::sync::{Mutex, MutexGuard, OnceLock};

use libloading::Library;
use ochre_wire::read_aloud::{SpeechWord, SystemVoice};

use crate::speech::Spoken;

const LIBRARIES: [&str; 2] = ["libespeak-ng.so.1", "libespeak.so.1"];
/// `espeakRATE_NORMAL` and its limits, in words a minute.
const NORMAL_RATE: f32 = 175.0;
const RATES: (f32, f32) = (80.0, 450.0);

// Values of `speak_lib.h`, whose interface has not changed since eSpeak 1.
const SYNCHRONOUS: c_int = 2;
const DONT_EXIT: c_int = 0x8000;
const POSITION_CHARACTER: c_int = 1;
const UTF8_END_PAUSE: c_uint = 0x1001;
const RATE: c_int = 1;
const EVENT_END_OF_LIST: c_int = 0;
const EVENT_WORD: c_int = 1;

/// `espeak_EVENT`.
#[repr(C)]
struct Event {
    kind: c_int,
    message: c_uint,
    /// Counted in characters from 1.
    text_position: c_int,
    length: c_int,
    /// Milliseconds since the start of the speech.
    audio_position: c_int,
    sample: c_int,
    user_data: *mut c_void,
    id: [u8; 8],
}

/// `espeak_VOICE`.
#[repr(C)]
struct Voice {
    name: *const c_char,
    /// A priority byte and a language, zero-terminated, as often as there are languages.
    languages: *const c_char,
    identifier: *const c_char,
    gender: u8,
    age: u8,
    variant: u8,
    reserved: u8,
    score: c_int,
    spare: *mut c_void,
}

type Callback = unsafe extern "C" fn(*mut c_short, c_int, *mut Event) -> c_int;

/// The library, started. Its state is global, so one caller uses it at a time.
struct Engine {
    rate: u32,
    list: unsafe extern "C" fn(*mut Voice) -> *const *const Voice,
    by_name: unsafe extern "C" fn(*const c_char) -> c_int,
    by_properties: unsafe extern "C" fn(*mut Voice) -> c_int,
    set: unsafe extern "C" fn(c_int, c_int, c_int) -> c_int,
    synth: unsafe extern "C" fn(
        *const c_void,
        usize,
        c_uint,
        c_int,
        c_uint,
        c_uint,
        *mut c_uint,
        *mut c_void,
    ) -> c_int,
    /// Keeps the functions above where they are.
    _library: Library,
}

#[derive(Default)]
struct Heard {
    samples: Vec<f32>,
    words: Vec<Word>,
}

struct Word {
    start: usize,
    length: usize,
    millis: i32,
}

thread_local! {
    /// What the library said during the call that runs on this thread.
    static HEARD: RefCell<Heard> = RefCell::default();
}

unsafe extern "C" fn hear(samples: *mut c_short, count: c_int, events: *mut Event) -> c_int {
    HEARD.with_borrow_mut(|heard| {
        if let (false, Ok(count)) = (samples.is_null(), usize::try_from(count)) {
            // SAFETY: the library hands over `count` samples that live for this call.
            let new = unsafe { std::slice::from_raw_parts(samples, count) };
            heard
                .samples
                .extend(new.iter().map(|s| f32::from(*s) / 32_768.0));
        }
        let mut at = events;
        while !at.is_null() {
            // SAFETY: the list lives for this call and ends with an event of kind 0, where the
            // loop stops.
            let event = unsafe { &*at };
            match event.kind {
                EVENT_END_OF_LIST => break,
                EVENT_WORD => heard.words.push(Word {
                    start: usize::try_from(event.text_position - 1).unwrap_or(0),
                    length: usize::try_from(event.length).unwrap_or(0),
                    millis: event.audio_position,
                }),
                _ => {}
            }
            // SAFETY: this was not the last event, so another one follows it.
            at = unsafe { at.add(1) };
        }
    });
    0
}

impl Engine {
    fn load() -> Option<Self> {
        // SAFETY: loading eSpeak runs no code of its own beyond the C runtime's, and the
        // signatures are those of its public header.
        unsafe {
            let library = LIBRARIES
                .into_iter()
                .find_map(|name| Library::new(name).ok())?;
            let start = library
                .get::<unsafe extern "C" fn(c_int, c_int, *const c_char, c_int) -> c_int>(
                    b"espeak_Initialize\0",
                )
                .ok()?;
            let listen = library
                .get::<unsafe extern "C" fn(Callback)>(b"espeak_SetSynthCallback\0")
                .ok()?;
            let list = *library.get(b"espeak_ListVoices\0").ok()?;
            let by_name = *library.get(b"espeak_SetVoiceByName\0").ok()?;
            let by_properties = *library.get(b"espeak_SetVoiceByProperties\0").ok()?;
            let set = *library.get(b"espeak_SetParameter\0").ok()?;
            let synth = *library.get(b"espeak_Synth\0").ok()?;
            // Fails when the voice data is not installed.
            let rate = start(SYNCHRONOUS, 0, std::ptr::null(), DONT_EXIT);
            let rate = u32::try_from(rate).ok().filter(|rate| *rate > 0)?;
            listen(hear);
            Some(Self {
                rate,
                list,
                by_name,
                by_properties,
                set,
                synth,
                _library: library,
            })
        }
    }

    fn voices(&self) -> Vec<SystemVoice> {
        let text = |at: *const c_char| {
            // SAFETY: a string of the library's voice list, zero-terminated.
            (!at.is_null()).then(|| unsafe { CStr::from_ptr(at) }.to_string_lossy().into_owned())
        };
        let mut voices = Vec::new();
        // SAFETY: the list ends with a null pointer and stays until the next call of this
        // function, which needs the lock the caller holds.
        unsafe {
            let mut at = (self.list)(std::ptr::null_mut());
            while !at.is_null() && !(*at).is_null() {
                let voice = &**at;
                at = at.add(1);
                let (Some(name), Some(id)) = (text(voice.name), text(voice.identifier)) else {
                    continue;
                };
                // MBROLA voices are listed whether or not their data is installed.
                if id.starts_with("mb/") || id.starts_with("!v/") || voice.languages.is_null() {
                    continue;
                }
                // The first byte is the priority.
                let language = text(voice.languages.add(1)).unwrap_or_default();
                voices.push(SystemVoice { id, name, language });
            }
        }
        voices.sort_by(|a, b| a.name.cmp(&b.name));
        voices
    }

    /// Uses the voice `id`, or for an empty or unknown one the best for the user's language.
    fn choose(&self, id: &str) -> Result<(), String> {
        if !id.is_empty()
            && let Ok(name) = CString::new(id)
            // SAFETY: a zero-terminated string that outlives the call.
            && unsafe { (self.by_name)(name.as_ptr()) } == 0
        {
            return Ok(());
        }
        let own = language(&|name| std::env::var(name).ok());
        for language in [own.as_str(), "en"] {
            let Ok(language) = CString::new(language) else {
                continue;
            };
            let mut wanted = Voice {
                name: std::ptr::null(),
                languages: language.as_ptr(),
                identifier: std::ptr::null(),
                gender: 0,
                age: 0,
                variant: 0,
                reserved: 0,
                score: 0,
                spare: std::ptr::null_mut(),
            };
            // SAFETY: `wanted` and its string outlive the call, which copies what it needs.
            if unsafe { (self.by_properties)(&mut wanted) } == 0 {
                return Ok(());
            }
        }
        Err("The voice could not be used.".to_owned())
    }

    fn speak(&self, text: &str, voice: &str, speed: f32) -> Result<Spoken, String> {
        self.choose(voice)?;
        let rate = (NORMAL_RATE * speed).clamp(RATES.0, RATES.1);
        let said = CString::new(text.replace('\0', " ")).map_err(|e| e.to_string())?;
        HEARD.take();
        // SAFETY: the text is zero-terminated and as long as said; in synchronous mode the call
        // returns after the last callback, which runs on this thread.
        let result = unsafe {
            (self.set)(RATE, rate.round() as c_int, 0);
            (self.synth)(
                said.as_ptr().cast(),
                said.as_bytes_with_nul().len(),
                0,
                POSITION_CHARACTER,
                0,
                UTF8_END_PAUSE,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        let heard = HEARD.take();
        if result != 0 {
            return Err("The voice could not speak this text.".to_owned());
        }
        let end = heard.samples.len() as f64 / f64::from(self.rate);
        Ok(Spoken {
            rate: self.rate,
            words: timed(&heard.words, text, end),
            samples: heard.samples,
        })
    }
}

/// Each word lasts until the next one starts.
fn timed(words: &[Word], text: &str, end: f64) -> Vec<SpeechWord> {
    let chars: Vec<char> = text.chars().collect();
    let seconds = |millis: i32| f64::from(millis.max(0)) / 1_000.0;
    words
        .iter()
        .enumerate()
        .filter_map(|(n, word)| {
            let to = (word.start + word.length).min(chars.len());
            // The library counts the punctuation behind a word in at times.
            let part = chars.get(word.start..to)?;
            let kept = part.iter().rposition(|c| c.is_alphanumeric())? + 1;
            Some(SpeechWord {
                start: word.start,
                end: word.start + kept,
                start_seconds: seconds(word.millis),
                end_seconds: words.get(n + 1).map_or(end, |next| seconds(next.millis)),
            })
        })
        .collect()
}

/// The user's language as eSpeak names them ("de-at"), from the variables that set it.
fn language(get: &dyn Fn(&str) -> Option<String>) -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(get)
        .find(|value| !value.is_empty())
        .and_then(|value| value.split(['.', '@']).next().map(str::to_owned))
        .filter(|name| !matches!(name.as_str(), "C" | "POSIX" | ""))
        .map_or_else(
            || "en".to_owned(),
            |name| name.replace('_', "-").to_lowercase(),
        )
}

fn engine() -> Option<MutexGuard<'static, Engine>> {
    static ENGINE: OnceLock<Mutex<Engine>> = OnceLock::new();
    if ENGINE.get().is_none() {
        // Asked again as long as there is none: it can be installed while Ochre runs.
        static LOADING: Mutex<()> = Mutex::new(());
        let _one = LOADING.lock().unwrap_or_else(|e| e.into_inner());
        if ENGINE.get().is_none() {
            let _ = ENGINE.set(Mutex::new(Engine::load()?));
        }
    }
    Some(ENGINE.get()?.lock().unwrap_or_else(|e| e.into_inner()))
}

pub(crate) fn voices() -> Vec<SystemVoice> {
    engine().map(|engine| engine.voices()).unwrap_or_default()
}

pub(crate) fn speak(text: &str, voice: &str, speed: f32) -> Result<Spoken, String> {
    engine()
        .ok_or("This computer has no system voices. Install espeak-ng to add some.")?
        .speak(text, voice, speed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_is_the_one_messages_are_in() {
        let with = |name: &'static str, value: &'static str| {
            language(&move |asked| (asked == name).then(|| value.to_owned()))
        };
        assert_eq!(with("LANG", "de_AT.UTF-8"), "de-at");
        assert_eq!(with("LC_ALL", "sr_RS@latin"), "sr-rs");
        assert_eq!(with("LANG", "C.UTF-8"), "en");
        assert_eq!(with("NOTHING", ""), "en");
    }

    #[test]
    fn a_word_ends_before_its_punctuation_and_when_the_next_starts() {
        let word = |start, length, millis| Word {
            start,
            length,
            millis,
        };
        let words = timed(
            &[word(0, 5, 0), word(6, 6, 400), word(13, 1, 900)],
            "Hello world. -",
            1.5,
        );
        let places: Vec<_> = words.iter().map(|w| (w.start, w.end)).collect();
        assert_eq!(places, [(0, 5), (6, 11)]);
        assert_eq!(words[0].end_seconds, 0.4);
        assert_eq!(words[1].end_seconds, 0.9);
    }
}
