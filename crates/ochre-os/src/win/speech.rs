//! Windows' own voices (`Windows.Media.SpeechSynthesis`): the installed voices, and a text spoken
//! into audio with the position of every word. Nothing is played here, so nothing is heard.

use ochre_wire::read_aloud::{SpeechWord, SystemVoice};
use windows::Media::Core::{IMediaCue, SpeechCue};
use windows::Media::SpeechSynthesis::{SpeechSynthesizer, VoiceInformation};
use windows::Storage::Streams::DataReader;
use windows::core::{HSTRING, Interface};

use crate::speech::Spoken;

fn fail(e: windows::core::Error) -> String {
    e.message()
}

pub(crate) fn voices() -> Vec<SystemVoice> {
    let Ok(all) = SpeechSynthesizer::AllVoices() else {
        return Vec::new();
    };
    all.into_iter()
        .filter_map(|voice| {
            Some(SystemVoice {
                id: voice.Id().ok()?.to_string(),
                name: voice.DisplayName().ok()?.to_string(),
                language: voice.Language().ok()?.to_string(),
            })
        })
        .collect()
}

fn voice_of(id: &str) -> Option<VoiceInformation> {
    SpeechSynthesizer::AllVoices()
        .ok()?
        .into_iter()
        .find(|voice| voice.Id().is_ok_and(|v| v == id))
}

/// Windows' rate is a multiplier of the voice's own, 0.5 to 6.
fn rate(speed: f32) -> f64 {
    f64::from(speed).clamp(0.5, 6.0)
}

pub(crate) fn speak(text: &str, voice: &str, speed: f32) -> Result<Spoken, String> {
    let synthesizer = SpeechSynthesizer::new().map_err(fail)?;
    if let Some(voice) = voice_of(voice) {
        synthesizer.SetVoice(&voice).map_err(fail)?;
    }
    let options = synthesizer.Options().map_err(fail)?;
    options.SetIncludeWordBoundaryMetadata(true).map_err(fail)?;
    options.SetSpeakingRate(rate(speed)).map_err(fail)?;
    let stream = synthesizer
        .SynthesizeTextToStreamAsync(&HSTRING::from(text))
        .map_err(fail)?
        .join()
        .map_err(fail)?;
    let size = u32::try_from(stream.Size().map_err(fail)?)
        .map_err(|_| "The speech is too long.".to_owned())?;
    let reader =
        DataReader::CreateDataReader(&stream.GetInputStreamAt(0).map_err(fail)?).map_err(fail)?;
    reader.LoadAsync(size).map_err(fail)?.join().map_err(fail)?;
    let mut bytes = vec![0u8; size as usize];
    reader.ReadBytes(&mut bytes).map_err(fail)?;
    let (rate, samples) = crate::speech::decode_wav(&bytes)?;

    // Word starts are UTF-16 offsets in the input; callers count characters.
    let chars: Vec<usize> = {
        let mut at = 0;
        let mut starts = Vec::new();
        for c in text.chars() {
            starts.push(at);
            at += c.len_utf16();
        }
        starts.push(at);
        starts
    };
    let character_at = |utf16: usize| chars.partition_point(|start| *start < utf16);
    let mut words = Vec::new();
    for track in stream.TimedMetadataTracks().map_err(fail)? {
        let is_words = track.Label().is_ok_and(|label| label == "SpeechWord");
        if !is_words {
            continue;
        }
        for cue in track.Cues().map_err(fail)? {
            let Ok(cue) = IMediaCue::cast::<SpeechCue>(&cue) else {
                continue;
            };
            let (Some(start), Some(end)) = (
                cue.StartPositionInInput().ok().and_then(|v| v.Value().ok()),
                cue.EndPositionInInput().ok().and_then(|v| v.Value().ok()),
            ) else {
                continue;
            };
            let begin = cue.StartTime().map_err(fail)?.Duration;
            let length = cue.Duration().map_err(fail)?.Duration;
            // Both are inclusive in the input; time is in 100 ns ticks.
            let seconds = |ticks: i64| ticks as f64 / 10_000_000.0;
            words.push(SpeechWord {
                start: character_at(start.max(0) as usize),
                end: character_at(end.max(0) as usize + 1),
                start_seconds: seconds(begin),
                end_seconds: seconds(begin + length),
            });
        }
    }
    words.sort_by_key(|word| word.start);
    Ok(Spoken {
        rate,
        samples,
        words,
    })
}
