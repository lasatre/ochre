//! Filler-word removal (T3's `fillerWords.ts`).

use fancy_regex::Regex;

const UNIVERSAL: [&str; 13] = [
    "uh", "uhm", "umm", "uhh", "uhhh", "ehh", "ehm", "ahm", "hmm", "hm", "mmm", "хм", "ммм",
];

fn for_language(base: &str) -> &'static [&'static str] {
    match base {
        "en" => &["um", "ah", "eh"],
        "de" => &["äh", "ähm"],
        "fr" => &["euh"],
        _ => &[],
    }
}

/// `text` without hesitation sounds. `correction_cue` (the phrase the person says to fix a
/// mistake) is kept even where it spells a filler.
pub fn remove_filler_words(
    text: &str,
    language: Option<&str>,
    correction_cue: Option<&str>,
) -> String {
    let base = language
        .and_then(|l| l.split(['-', '_']).next())
        .map(str::to_lowercase);
    let words: Vec<String> = UNIVERSAL
        .iter()
        .chain(base.as_deref().map(for_language).unwrap_or(&[]).iter())
        .map(|w| fancy_regex::escape(w).into_owned())
        .collect();
    let cue = correction_cue
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(|c| {
            c.split_whitespace()
                .map(|w| fancy_regex::escape(w).into_owned())
                .collect::<Vec<_>>()
                .join(r"\s+")
        });
    let edge = r"(?![\p{L}\p{M}\p{N}_])";
    let cue_branch = cue.map(|c| format!("({c}){edge}|")).unwrap_or_default();
    let pattern = format!(
        r"(?i)(?<![\p{{L}}\p{{M}}\p{{N}}_])(?:{cue_branch}(?:{}){edge}[,.]?)",
        words.join("|")
    );
    let Ok(filler) = Regex::new(&pattern) else {
        return text.trim().to_owned();
    };
    let mut filtered = String::new();
    let mut last = 0;
    for found in filler.captures_iter(text).flatten() {
        let Some(whole) = found.get(0) else { continue };
        filtered.push_str(&text[last..whole.start()]);
        // The cue stays; a filler goes.
        if let Some(cue) = found.get(1) {
            filtered.push_str(cue.as_str());
        }
        last = whole.end();
    }
    filtered.push_str(&text[last..]);
    collapse(&filtered)
}

/// T3's tidy-up: runs of blanks become one space, blanks around line breaks go, ends trimmed.
fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blanks = 0usize;
    let mut pending = String::new();
    let flush = |out: &mut String, pending: &mut String, blanks: &mut usize| {
        match *blanks {
            0 => {}
            1 => out.push_str(pending),
            _ => out.push(' '),
        }
        pending.clear();
        *blanks = 0;
    };
    for c in text.chars() {
        if c == '\r' || c == '\n' {
            // Blanks before a line break are dropped.
            pending.clear();
            blanks = 0;
            out.push(c);
            // Blanks after it are skipped by the branch below.
            continue;
        }
        if c.is_whitespace() {
            if out.ends_with(['\r', '\n']) && blanks == 0 {
                continue;
            }
            blanks += 1;
            pending.push(c);
        } else {
            flush(&mut out, &mut pending, &mut blanks);
            out.push(c);
        }
    }
    flush(&mut out, &mut pending, &mut blanks);
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn drops_hesitations_and_their_comma() {
        assert_eq!(
            remove_filler_words("So, um, I think uh we should go.", Some("en"), None),
            "So, I think we should go."
        );
    }

    #[test]
    fn a_name_in_decomposed_accents_is_not_a_filler() {
        // "Ah" followed by a combining accent is the start of a name, not a hesitation.
        assert_eq!(
            remove_filler_words("ask Ah\u{0301}mad now", Some("en"), None),
            "ask Ah\u{0301}mad now"
        );
    }

    #[test]
    fn words_that_merely_contain_a_filler_stay() {
        assert_eq!(
            remove_filler_words("the human hummed ahead", Some("en"), None),
            "the human hummed ahead"
        );
    }

    #[test]
    fn language_specific_fillers_need_that_language() {
        assert_eq!(
            remove_filler_words("euh bonjour", Some("fr"), None),
            "bonjour"
        );
        assert_eq!(
            remove_filler_words("euh bonjour", Some("en"), None),
            "euh bonjour"
        );
        assert_eq!(remove_filler_words("äh ja", Some("de-DE"), None), "ja");
        assert_eq!(remove_filler_words("um yes", None, None), "um yes");
    }

    #[test]
    fn the_correction_cue_is_kept() {
        assert_eq!(
            remove_filler_words("make it 42 hm sorry 24", Some("en"), Some("hm")),
            "make it 42 hm sorry 24"
        );
        assert_eq!(
            remove_filler_words("make it 42 hm sorry 24", Some("en"), None),
            "make it 42 sorry 24"
        );
    }

    #[test]
    fn spacing_is_tidied_but_line_breaks_stay() {
        assert_eq!(
            remove_filler_words("one um\n  two uh  three", Some("en"), None),
            "one\ntwo three"
        );
        assert_eq!(remove_filler_words("  um  ", Some("en"), None), "");
    }

    #[test]
    fn filler_matching_ignores_case() {
        assert_eq!(remove_filler_words("Um okay", Some("en"), None), "okay");
    }
}
