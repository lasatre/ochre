#![allow(clippy::unwrap_used, reason = "tests")]
use super::*;

fn say(markdown: &str) -> String {
    speech(markdown, true).text
}

#[test]
fn each_block_ends_in_punctuation_on_a_line_of_its_own() {
    assert_eq!(
        say("# Title\n\nSome **bold** words\n\n- one\n- two!\n\n1. first\n"),
        "Title.\nSome bold words.\none.\ntwo!\nfirst."
    );
}

#[test]
fn code_blocks_are_skipped_unless_asked_for() {
    let markdown = "Run this:\n\n```sh\ncargo test\n```\n\nThen `cargo fmt` it.";
    assert_eq!(say(markdown), "Run this:\nThen cargo fmt it.");
    assert_eq!(
        speech(markdown, false).text,
        "Run this:\ncargo test.\nThen cargo fmt it."
    );
    assert_eq!(say("```mermaid\ngraph TD\n```\nafter"), "after.");
}

#[test]
fn tables_read_a_row_at_a_time() {
    assert_eq!(say("| a | b |\n|---|---|\n| 1 | 2 |\n"), "a, b.\n1, 2.");
}

#[test]
fn links_read_their_label_and_bare_addresses_their_host() {
    assert_eq!(
        say("See [the docs](https://example.com/x/y/z)."),
        "See the docs."
    );
    assert_eq!(say("<https://www.example.com/docs/a/b>"), "example.com.");
    assert_eq!(
        say("[t3.codes/docs](https://t3.codes/docs)"),
        "t3.codes/docs."
    );
    assert_eq!(
        say("Open `crates/ochre-ui/src/view.rs:42` now"),
        "Open view.rs line 42 now."
    );
    assert_eq!(say("Open [`src/a.rs`](src/a.rs)"), "Open a.rs.");
}

#[test]
fn what_a_reader_does_not_hear_is_left_out() {
    assert_eq!(
        say(
            "Hello<br>there ![alt](x.png)<!-- c -->\n\n<div>html</div>\n\nNote[^1]\n\n[^1]: the note\n\n---\n"
        ),
        "Hello.\nthere.\nNote."
    );
    assert_eq!(say("> [!NOTE]\n> Careful here"), "Careful here.");
}

#[test]
fn every_spoken_character_knows_its_place_in_the_markdown() {
    let markdown = "A **bold** move.";
    let spoken = speech(markdown, true);
    assert_eq!(spoken.text, "A bold move.");
    let at = |word: &str| {
        let start = spoken.text.find(word).unwrap();
        spoken.sources[start] as usize
    };
    assert_eq!(&markdown[at("bold")..at("bold") + 4], "bold");
    assert_eq!(&markdown[at("move")..at("move") + 4], "move");
    // An added full stop belongs to no source.
    let added = speech("No stop", true);
    assert_eq!(added.text, "No stop.");
    assert_eq!(*added.sources.last().unwrap(), ADDED);
    assert_eq!(
        speech("One.\n\nTwo", true).blocks,
        vec![
            Block {
                spoken: 0..4,
                source: 0..4
            },
            Block {
                spoken: 5..9,
                source: 6..9
            },
        ]
    );
}

#[test]
fn long_text_splits_at_sentence_ends() {
    let text = "First one. Second one is longer. Third.";
    let spans = split(text, 12, 22);
    assert_eq!(
        spans
            .iter()
            .map(|s| (s.start, s.text.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (0, "First one."),
            (11, "Second one is longer."),
            (33, "Third.")
        ]
    );
    assert_eq!(
        split("short", 400, 1000),
        vec![Span {
            start: 0,
            text: "short".into()
        }]
    );
    // No sentence end or space: cut at the limit.
    assert_eq!(split("abcdefghij", 4, 4).len(), 3);
    assert!(split("   ", 10, 10).is_empty());
}

#[test]
fn reading_from_a_word_starts_at_its_sentence() {
    let text = "One two. Three four five.";
    assert_eq!(sentence_start(text, 15), 9);
    assert_eq!(sentence_start(text, 4), 0);
    let long = format!("{} end", "word ".repeat(100));
    assert_eq!(sentence_start(&long, 450), 450);
}
