//! Fuzzy matching for the command palette: a case-insensitive subsequence match with a score
//! that prefers word starts and consecutive runs, the way a person expects a filter to rank.
//! Both sides are folded as T3's palette search folds them (`shared/src/paletteSearch.ts`):
//! case, accents, curly apostrophes and decomposed or voiced kana mean nothing to a match.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Letters with a stroke or no dot do not decompose, so NFKD leaves them; each has one plain look-alike.
fn stroke_letter(c: char) -> char {
    match c {
        'ł' => 'l',
        'ø' => 'o',
        'đ' | 'ð' => 'd',
        'ħ' => 'h',
        'ı' => 'i',
        other => other,
    }
}

/// T3's `foldCharacter`: the letter without its accents, lowercase; a letter that folds to more
/// or less than one character ("ß", "ﬁ") stays as it is.
fn fold_character(c: char, out: &mut Vec<char>) {
    let mut folded = c
        .nfkd()
        .filter(|m| !is_combining_mark(*m))
        .flat_map(char::to_lowercase);
    match (folded.next(), folded.next()) {
        (Some(only), None) => out.push(match only {
            'ς' => 'σ',
            '\u{2018}' | '\u{2019}' => '\'',
            other => stroke_letter(other),
        }),
        _ => out.extend(c.to_lowercase()),
    }
}

/// `text` composed (so a decomposed accent or kana voicing mark joins its letter) and folded.
pub(crate) fn fold(text: &str) -> Vec<char> {
    let mut out = Vec::with_capacity(text.len());
    for c in text.nfc() {
        if c.is_ascii() {
            out.push(c.to_ascii_lowercase());
        } else {
            fold_character(c, &mut out);
        }
    }
    out
}

/// Whether `query` matches `text` as a subsequence (case-insensitive), and how well.
/// `None` when it does not match. An empty query matches everything at score 0.
pub(crate) fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    let query = fold(query.trim());
    if query.is_empty() {
        return Some(0);
    }
    let text = fold(text);
    let mut score = 0;
    let mut run = 0;
    let mut prev: Option<usize> = None;
    let mut at = 0;
    for want in query {
        let found = text[at..].iter().position(|c| *c == want)? + at;
        run = if prev.is_some_and(|p| found == p + 1) {
            run + 1
        } else {
            1
        };
        score += 8 + 4 * run;
        if found == 0 || !text[found - 1].is_alphanumeric() {
            score += 10;
        }
        prev = Some(found);
        at = found + 1;
    }
    // Shorter texts win ties, so "Settle" outranks "Settle thread settings" for "set".
    Some(score - (text.len() as i32).min(32))
}

/// Entries whose `title` (and then `keywords`) fuzzy-match `query`, best first.
/// An empty query keeps the given order.
pub(crate) fn ranked<T>(
    query: &str,
    entries: Vec<T>,
    text: impl Fn(&T) -> (String, String),
) -> Vec<T> {
    let query = query.trim();
    if query.is_empty() {
        return entries;
    }
    let mut scored: Vec<(i32, T)> = entries
        .into_iter()
        .filter_map(|entry| {
            let (title, keywords) = text(&entry);
            let score = fuzzy_score(query, &title).max(fuzzy_score(query, &keywords))?;
            Some((score, entry))
        })
        .collect();
    scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    scored.into_iter().map(|(_, entry)| entry).collect()
}

#[cfg(test)]
mod tests {
    use super::{fuzzy_score, ranked};

    #[test]
    fn empty_query_matches_everything_neutrally() {
        assert_eq!(fuzzy_score("", "anything"), Some(0));
        assert_eq!(fuzzy_score("   ", "anything"), Some(0));
    }

    #[test]
    fn accents_and_decomposed_kana_mean_nothing_to_a_match() {
        assert!(fuzzy_score("cafe", "Café notes").is_some());
        assert!(fuzzy_score("cafe", "Cafe\u{301} notes").is_some());
        assert!(fuzzy_score("caf\u{e9}", "cafe").is_some());
        // か゛ (decomposed) is が; either finds the other and the plain か.
        assert!(fuzzy_score("\u{304b}\u{3099}", "\u{304c}\u{3099}x").is_some());
        assert!(fuzzy_score("\u{304c}", "\u{304b}\u{3099}").is_some());
        assert!(fuzzy_score("\u{304b}", "\u{304c}").is_some());
        assert!(fuzzy_score("lodz", "Łódź").is_some());
        assert!(fuzzy_score("don't", "Don\u{2019}t").is_some());
    }

    #[test]
    fn subsequence_and_case_insensitive() {
        assert!(fuzzy_score("nt", "New thread").is_some());
        assert!(fuzzy_score("NT", "new thread").is_some());
        assert!(fuzzy_score("xyz", "New thread").is_none());
    }

    #[test]
    fn consecutive_runs_and_word_starts_score_higher() {
        let whole = fuzzy_score("thread", "thread settings").unwrap_or(0);
        let scattered = fuzzy_score("tras", "thread settings").unwrap_or(0);
        assert!(whole > scattered);
        let word_start = fuzzy_score("s", "thread settings").unwrap_or(0);
        let mid_word = fuzzy_score("s", "xsettings").unwrap_or(0);
        assert!(word_start > mid_word);
    }

    #[test]
    fn shorter_titles_win_ties() {
        assert!(
            fuzzy_score("set", "Settle").unwrap_or(0)
                > fuzzy_score("set", "Settle thread settings").unwrap_or(0)
        );
    }

    #[test]
    fn ranked_orders_by_score_and_keeps_order_for_blank_queries() {
        let titles = vec!["Toggle diff panel", "New thread", "Settings"];
        let blank = ranked("", titles.clone(), |t| (t.to_string(), String::new()));
        assert_eq!(blank, titles);

        let mut hit = ranked("sett", titles, |t| (t.to_string(), "action".into()));
        assert_eq!(hit.remove(0), "Settings");
    }

    #[test]
    fn ranked_falls_back_to_keywords() {
        let titles = vec!["Terminal", "Toggle diff panel"];
        let mut hit = ranked("diff", titles, |t| (t.to_string(), "changes files".into()));
        assert_eq!(hit.remove(0), "Toggle diff panel");
    }
}
