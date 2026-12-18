#![allow(clippy::unwrap_used, reason = "tests")]
use super::*;
use ochre_wire::read_aloud::WordTimings;

fn word(start: usize, end: usize, from: f64, to: f64) -> SpeechWord {
    SpeechWord {
        start,
        end,
        start_seconds: from,
        end_seconds: to,
    }
}

/// A reading of "Hello **big** world." with the audio already made, `seconds` into the piece.
fn reading(seconds: f64) -> Reading {
    let spoken = speak::speech("Hello **big** world.", true);
    assert_eq!(spoken.text, "Hello big world.");
    let spans = vec![Span {
        start: 0,
        text: spoken.text.clone(),
    }];
    let prepared = Prepared {
        rate: 8_000,
        samples: vec![0.0; 24_000],
        words: vec![
            word(0, 5, 0.0, 1.0),
            word(6, 9, 1.0, 2.0),
            word(10, 15, 2.0, 3.0),
        ],
    };
    Reading {
        id: "item".into(),
        spoken,
        settings: ReadAloudSettings::default(),
        spans,
        pieces: vec![Piece::Ready(Arc::new(prepared))],
        current: 0,
        status: Status::Paused,
        player: None,
        played: seconds,
        resumed: None,
        generation: 1,
    }
}

#[test]
fn the_word_being_said_follows_the_clock() {
    assert_eq!(reading(0.0).word(), Some(0..5));
    assert_eq!(reading(1.5).word(), Some(6..9));
    // A word counts as started a little before its time.
    assert_eq!(reading(0.96).word(), Some(6..9));
    // After the last word it stays lit.
    assert_eq!(reading(9.0).word(), Some(10..15));
}

#[test]
fn nothing_is_lit_before_the_audio_is_ready() {
    let mut waiting = reading(0.0);
    waiting.pieces = vec![Piece::Asked];
    assert_eq!(waiting.word(), None);
}

#[test]
fn the_lit_word_maps_back_into_the_markdown() {
    let state = crate::browser_ui::tests::state();
    let kit = rune_kit::Kit::neutral(true);
    let mut state = state;
    state.read_aloud.reading = Some(reading(1.5));
    let source = "Hello **big** world.";
    let marks = highlights(&state, "item", source, &kit);
    // The paragraph, then the word: "big" inside its bold markers.
    assert_eq!(marks.len(), 2);
    assert_eq!(marks[0].0, vec![0..source.len()]);
    assert_eq!(&source[marks[1].0[0].clone()], "big");
    assert!(highlights(&state, "another", source, &kit).is_empty());
}

#[test]
fn a_provider_that_ignored_the_speed_is_stretched_here() {
    let pcm: Vec<u8> = (0..16_000i32)
        .flat_map(|i| (((i as f32 * 0.05).sin() * 8_000.0) as i16).to_le_bytes())
        .collect();
    let answer = |speed_applied| Synthesized {
        rate: 16_000,
        pcm: base64::engine::general_purpose::STANDARD.encode(&pcm),
        words: vec![word(0, 5, 0.0, 0.5), word(6, 9, 0.5, 1.0)],
        timings: WordTimings::Estimated,
        speed_applied,
    };
    let applied = decode(answer(true), 1.5).unwrap();
    assert_eq!(applied.samples.len(), 16_000);
    assert_eq!(applied.words[1].start_seconds, 0.5);
    let stretched = decode(answer(false), 1.5).unwrap();
    let ratio = stretched.samples.len() as f32 / (16_000.0 / 1.5);
    assert!((0.9..1.1).contains(&ratio), "{ratio}");
    assert!((stretched.words[1].start_seconds - 0.5 / 1.5).abs() < 1e-9);
    assert!(
        decode(
            Synthesized {
                pcm: "!".into(),
                ..answer(true)
            },
            1.0
        )
        .is_err()
    );
}

#[test]
fn speeds_read_as_multipliers() {
    assert_eq!(speed_label(1.0), "1\u{d7}");
    assert_eq!(speed_label(1.25), "1.25\u{d7}");
    assert_eq!(speed_label(0.75), "0.75\u{d7}");
}

#[test]
fn the_button_waits_for_a_provider() {
    let mut state = crate::browser_ui::tests::state();
    let kit = rune_kit::Kit::neutral(true);
    assert!(button(&state, "item", "Hello.", &kit).is_none());
    state.settings.voice.read_aloud.provider = ReadAloudProvider::System;
    assert!(button(&state, "item", "Hello.", &kit).is_some());
    assert!(bar(&state, &kit).is_none());
}
