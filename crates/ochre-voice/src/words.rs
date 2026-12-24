//! The dictionary: preferred spellings, the aliases that rewrite to them, and the fuzzy matcher
//! that corrects near-misses (T3's `customWords.ts` and `resolveSpeechVocabulary`).

use fancy_regex::Regex;
pub use ochre_wire::voice::CustomWord;
use std::collections::HashSet;
use unicode_normalization::UnicodeNormalization;

/// T3's limits: 100 entries, 8 aliases each, 50 characters a spelling.
pub const MAX_ENTRIES: usize = 100;
pub const MAX_ALIASES: usize = 8;
pub const MAX_SPELLING: usize = 50;

const UNSPACED: &str = r"\p{scx=Han}\p{scx=Hiragana}\p{scx=Katakana}";

fn letter() -> String {
    format!(r"[\p{{L}}\p{{M}}\p{{N}}&&[^{UNSPACED}]]")
}

fn word_character() -> String {
    format!(r"[\p{{L}}\p{{M}}\p{{N}}\p{{Pc}}&&[^{UNSPACED}]]")
}

fn spelling_key(value: &str) -> String {
    value.trim().nfc().collect::<String>().to_lowercase()
}

/// T3's `normalizeWord`: one space between words.
fn normalize_word(word: &str) -> String {
    word.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// T3's `normalizeSpeechCustomWords`: trimmed, unique, within the limits.
pub fn normalize(words: &[CustomWord]) -> Vec<CustomWord> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for CustomWord { term, aliases } in words {
        let preferred = normalize_word(term);
        let key = preferred.to_lowercase();
        if preferred.is_empty() || preferred.chars().count() > MAX_SPELLING || !seen.insert(key) {
            continue;
        }
        let mut kept = Vec::new();
        for alias in aliases {
            let value = normalize_word(alias);
            if value.is_empty()
                || value.chars().count() > MAX_SPELLING
                || !seen.insert(value.to_lowercase())
            {
                continue;
            }
            kept.push(value);
        }
        kept.truncate(MAX_ALIASES);
        out.push(CustomWord {
            term: preferred,
            aliases: kept,
        });
    }
    out.truncate(MAX_ENTRIES);
    out
}

/// Whether `words` is a dictionary T3's schema accepts (unique, nonempty, in limits).
pub fn validate(words: &[CustomWord]) -> Result<(), &'static str> {
    if words.len() > MAX_ENTRIES {
        return Err("A dictionary holds at most 100 entries.");
    }
    let mut keys = HashSet::new();
    for CustomWord { term, aliases } in words {
        if aliases.len() > MAX_ALIASES {
            return Err("An entry holds at most 8 aliases.");
        }
        for spelling in std::iter::once(term).chain(aliases) {
            let key = spelling_key(spelling);
            if key.is_empty() || spelling.chars().count() > MAX_SPELLING {
                return Err("Dictionary terms and aliases must be unique and nonempty.");
            }
            if !keys.insert(key) {
                return Err("Dictionary terms and aliases must be unique and nonempty.");
            }
        }
    }
    Ok(())
}

/// Project spellings win over personal ones. Hint terms (the project name, the correction cue)
/// only steer recognition, so they travel apart from the dictionary (T3's
/// `resolveSpeechVocabulary`).
pub fn resolve_vocabulary(
    personal: &[CustomWord],
    project: &[CustomWord],
    hints: &[String],
) -> (Vec<CustomWord>, Vec<String>) {
    let mut seen = HashSet::new();
    let mut words = Vec::new();
    for CustomWord { term, aliases } in project.iter().chain(personal) {
        if !seen.insert(spelling_key(term)) {
            continue;
        }
        let aliases = aliases
            .iter()
            .filter(|alias| seen.insert(spelling_key(alias)))
            .cloned()
            .collect();
        words.push(CustomWord {
            term: term.clone(),
            aliases,
        });
    }
    words.truncate(MAX_ENTRIES);
    let mut known: HashSet<String> = words
        .iter()
        .flat_map(|w| std::iter::once(&w.term).chain(&w.aliases))
        .map(|s| spelling_key(s))
        .collect();
    let mut out = Vec::new();
    for hint in hints {
        let term = normalize_word(hint);
        if term.is_empty()
            || term.chars().count() > MAX_SPELLING
            || !known.insert(spelling_key(&term))
        {
            continue;
        }
        out.push(term);
    }
    (words, out)
}

/// The terms a recognizer is told to expect: hints first, so they survive the 100-term cap, and a
/// repeated hint takes no second place (T3's `speechRecognitionWords`).
pub fn recognition_words(hints: &[String], terms: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    hints
        .iter()
        .chain(terms)
        .filter(|word| seen.insert(word.as_str()))
        .take(100)
        .cloned()
        .collect()
}

fn match_key(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_alphabetic() || c.is_numeric())
        .collect::<String>()
        .to_lowercase()
}

fn is_ascii_key(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn soundex(value: &str) -> String {
    let upper = value.to_uppercase();
    let mut chars = upper.chars();
    let Some(first) = chars.next() else {
        return "0000".into();
    };
    let code = |c: char| match c {
        'B' | 'F' | 'P' | 'V' => '1',
        'C' | 'G' | 'J' | 'K' | 'Q' | 'S' | 'X' | 'Z' => '2',
        'D' | 'T' => '3',
        'L' => '4',
        'M' | 'N' => '5',
        'R' => '6',
        _ => '0',
    };
    let mut previous = code(first);
    let mut result = String::from(first);
    for c in chars {
        let next = code(c);
        if next != '0' && next != previous {
            result.push(next);
        }
        previous = next;
    }
    result.push_str("000");
    result.chars().take(4).collect()
}

fn edit_distance(left: &[u8], right: &[u8]) -> usize {
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    for (i, l) in left.iter().enumerate() {
        let mut current = vec![i + 1];
        for (j, r) in right.iter().enumerate() {
            current.push(
                (current[j] + 1)
                    .min(previous[j + 1] + 1)
                    .min(previous[j] + usize::from(l != r)),
            );
        }
        previous = current;
    }
    previous[right.len()]
}

fn preserve_case(original: &str, replacement: &str) -> String {
    let letters: Vec<char> = original.chars().filter(|c| c.is_alphabetic()).collect();
    if !letters.is_empty()
        && letters
            .iter()
            .all(|c| c.to_uppercase().eq(std::iter::once(*c)))
    {
        return replacement.to_uppercase();
    }
    // A term with its own capitals (iOS, macOS) keeps its spelling.
    if let Some(first) = letters.first()
        && first.to_uppercase().eq(std::iter::once(*first))
        && replacement == replacement.to_lowercase()
    {
        let mut chars = replacement.chars();
        return match chars.next() {
            Some(c) => c.to_uppercase().chain(chars).collect(),
            None => String::new(),
        };
    }
    replacement.to_owned()
}

struct Key {
    word: String,
    key: String,
}

fn custom_word_keys(words: &[String]) -> Vec<Key> {
    let mut out = Vec::new();
    for word in words {
        let mut sources = vec![word.clone()];
        if word.contains('&') {
            sources.push(word.replace('&', " and "));
        }
        let mut keys: Vec<String> = Vec::new();
        for source in sources {
            let key = match_key(&source);
            // A term that loses its symbols to one letter (C# -> c) would claim every letter.
            let lost = key != source.split_whitespace().collect::<String>().to_lowercase();
            if key.chars().count() < 2 && lost {
                continue;
            }
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        out.extend(keys.into_iter().filter(|k| is_ascii_key(k)).map(|key| Key {
            word: word.clone(),
            key,
        }));
    }
    out
}

fn ends_with_possessive(value: &str) -> bool {
    let lower = value.to_lowercase();
    lower.ends_with("'s") || lower.ends_with("\u{2019}s")
}

fn inner_possessives(value: &str) -> usize {
    let chars: Vec<char> = value.chars().collect();
    let mut count = 0;
    for i in 0..chars.len().saturating_sub(2) {
        if (chars[i] == '\'' || chars[i] == '\u{2019}')
            && chars[i + 1].eq_ignore_ascii_case(&'s')
            && chars[i + 2].is_whitespace()
        {
            count += 1;
        }
    }
    count
}

struct Match {
    word: String,
    score: f64,
    suffix: String,
}

fn best_match(phrase: &str, keys: &[Key]) -> Option<Match> {
    const THRESHOLD: f64 = 0.18;
    let key = match_key(phrase);
    let suffix = if ends_with_possessive(phrase) {
        phrase[phrase.char_indices().nth(phrase.chars().count() - 2)?.0..].to_owned()
    } else {
        String::new()
    };
    let stem = if suffix.is_empty() {
        key.clone()
    } else {
        key.chars()
            .take(key.chars().count().saturating_sub(1))
            .collect()
    };
    if !is_ascii_key(&stem) || stem.len() > 50 {
        return None;
    }
    let inner = inner_possessives(phrase);
    let mut best: Option<Match> = None;
    for custom in keys {
        if inner > 0 && inner > inner_possessives(&custom.word) {
            continue;
        }
        let keep_suffix = !suffix.is_empty() && !ends_with_possessive(&custom.word);
        let candidate = if keep_suffix { &stem } else { &key };
        if candidate.len().min(custom.key.len()) < 4 && *candidate != custom.key {
            continue;
        }
        let longest = candidate.len().max(custom.key.len()) as f64;
        if (candidate.len() as f64 - custom.key.len() as f64).abs() > (longest * 0.25).max(2.0) {
            continue;
        }
        let distance = edit_distance(candidate.as_bytes(), custom.key.as_bytes()) as f64 / longest;
        let phonetic = candidate.bytes().all(|b| b.is_ascii_alphabetic())
            && custom.key.bytes().all(|b| b.is_ascii_alphabetic());
        let score = if phonetic && soundex(candidate) == soundex(&custom.key) {
            distance * 0.3
        } else {
            distance
        };
        if score < THRESHOLD && best.as_ref().is_none_or(|b| score < b.score) {
            best = Some(Match {
                word: custom.word.clone(),
                score,
                suffix: if keep_suffix {
                    suffix.clone()
                } else {
                    String::new()
                },
            });
        }
    }
    best
}

/// Fuzzy-matches preferred terms and rewrites aliases to their preferred spelling (T3's
/// `makeSpeechTextCorrector`).
pub struct Corrector {
    keys: Vec<Key>,
    token: Regex,
    aliases: Option<(Regex, std::collections::HashMap<String, String>)>,
}

impl Corrector {
    pub fn new(words: &[String], dictionary: &[CustomWord]) -> Self {
        let letter = letter();
        let token = Regex::new(&format!(r"{letter}(?:[^\s{UNSPACED}]*{letter})?"))
            .unwrap_or_else(|_| Regex::new(r"\w+").expect("a plain word pattern"));
        let mut spellings: Vec<(&str, &str)> = dictionary
            .iter()
            .flat_map(|w| {
                std::iter::once(w.term.as_str())
                    .chain(w.aliases.iter().map(String::as_str))
                    .map(|s| (s, w.term.as_str()))
            })
            .collect();
        spellings.sort_by_key(|(spelling, _)| std::cmp::Reverse(spelling.chars().count()));
        let aliases = (!spellings.is_empty())
            .then(|| {
                let word = word_character();
                // A straight and a curly apostrophe match each other (T3's `escapeSpelling`).
                let mut alternatives: Vec<String> = Vec::new();
                for (s, _) in &spellings {
                    let branch = fancy_regex::escape(s)
                        .chars()
                        .map(|c| match c {
                            '\'' | '\u{2019}' => "['\u{2019}]".to_owned(),
                            other => other.to_string(),
                        })
                        .collect::<String>();
                    if !alternatives.contains(&branch) {
                        alternatives.push(branch);
                    }
                }
                let pattern = format!("(?i)(?<!{word})(?:{})(?!{word})", alternatives.join("|"));
                let mut lookup = std::collections::HashMap::new();
                for (s, t) in &spellings {
                    lookup
                        .entry(fold_apostrophes(&s.to_lowercase()))
                        .or_insert_with(|| (*t).to_owned());
                }
                Regex::new(&pattern).ok().map(|re| (re, lookup))
            })
            .flatten();
        Self {
            keys: custom_word_keys(words),
            token,
            aliases,
        }
    }

    fn apply_fuzzy(&self, text: &str) -> String {
        if self.keys.is_empty() {
            return text.to_owned();
        }
        let tokens: Vec<(usize, usize)> = self
            .token
            .find_iter(text)
            .flatten()
            .filter(|m| {
                m.as_str().chars().all(|c| {
                    c.is_alphanumeric() || c == '\'' || c == '\u{2019}' || c == '-' || is_mark(c)
                })
            })
            .map(|m| (m.start(), m.end()))
            .collect();
        let mut output = String::new();
        let mut cursor = 0;
        let mut index = 0;
        while index < tokens.len() {
            let mut best: Option<(usize, Match)> = None;
            for count in (1..=4.min(tokens.len() - index)).rev() {
                let slice = &tokens[index..index + count];
                let joined = slice.windows(2).all(|pair| {
                    text[pair[0].1..pair[1].0]
                        .chars()
                        .all(|c| c == '\t' || (c.is_whitespace() && c != '\n' && c != '\r'))
                });
                if !joined {
                    continue;
                }
                let phrase = &text[slice[0].0..slice[count - 1].1];
                if let Some(found) = best_match(phrase, &self.keys)
                    && best.as_ref().is_none_or(|(c, b)| {
                        found.score < b.score || (found.score == b.score && count < *c)
                    })
                {
                    // The longest exact match wins; fuzzy ties go shorter so they do not
                    // swallow the next word.
                    let exact = found.score == 0.0;
                    best = Some((count, found));
                    if exact {
                        break;
                    }
                }
            }
            let Some((count, found)) = best else {
                index += 1;
                continue;
            };
            let first = tokens[index];
            let last = tokens[index + count - 1];
            let matched_end = last.1 - found.suffix.len();
            output.push_str(&text[cursor..first.0]);
            output.push_str(&preserve_case(&text[first.0..matched_end], &found.word));
            output.push_str(&found.suffix);
            cursor = last.1;
            index += count;
        }
        output.push_str(&text[cursor..]);
        output
    }

    /// `text` with aliases rewritten and near-misses of the preferred terms corrected.
    pub fn correct(&self, text: &str) -> String {
        let Some((pattern, lookup)) = &self.aliases else {
            return self.apply_fuzzy(text);
        };
        let mut output = String::new();
        let mut cursor = 0;
        for found in pattern.find_iter(text).flatten() {
            output.push_str(&self.apply_fuzzy(&text[cursor..found.start()]));
            match lookup.get(&fold_apostrophes(&found.as_str().to_lowercase())) {
                Some(term) => output.push_str(term),
                None => output.push_str(found.as_str()),
            }
            cursor = found.end();
        }
        output.push_str(&self.apply_fuzzy(&text[cursor..]));
        output
    }
}

fn fold_apostrophes(text: &str) -> String {
    text.replace('\u{2019}', "'")
}

fn is_mark(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
        || c.is_alphabetic()
}

/// T3's `applySpeechAliases`: aliases only, no fuzzy matching.
pub fn apply_aliases(text: &str, dictionary: &[CustomWord]) -> String {
    Corrector::new(&[], dictionary).correct(text)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn entry(term: &str, aliases: &[&str]) -> CustomWord {
        CustomWord {
            term: term.into(),
            aliases: aliases.iter().map(|a| (*a).to_owned()).collect(),
        }
    }

    fn fuzzy(words: &[&str], text: &str) -> String {
        let words: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
        Corrector::new(&words, &[]).correct(text)
    }

    /// T3 #62860.
    #[test]
    fn the_longest_exact_match_wins_and_fuzzy_ties_stay_short() {
        assert_eq!(
            fuzzy(&["GitHub", "GitHub Actions"], "git hub actions"),
            "GitHub Actions"
        );
        assert_eq!(fuzzy(&["T3", "T3 Code"], "t 3 codex"), "T3 codex");
        assert_eq!(
            fuzzy(&["PostgreSQL"], "postgres is fast"),
            "PostgreSQL is fast"
        );
    }

    #[test]
    fn aliases_match_straight_and_curly_apostrophes() {
        let dictionary = [entry("Dockerfile", &["docker's file"])];
        assert_eq!(
            Corrector::new(&[], &dictionary).correct("edit the docker\u{2019}s file now"),
            "edit the Dockerfile now"
        );
        assert_eq!(
            Corrector::new(&[], &dictionary).correct("edit the docker's file now"),
            "edit the Dockerfile now"
        );
    }

    #[test]
    fn a_repeated_hint_takes_one_place_in_the_recognition_words() {
        let hints = vec!["Ochre".to_owned(), "Ochre".to_owned()];
        let terms = vec!["Ochre".to_owned(), "Rune".to_owned()];
        assert_eq!(recognition_words(&hints, &terms), vec!["Ochre", "Rune"]);
    }

    #[test]
    fn aliases_become_their_term() {
        let dictionary = [entry("Kubernetes", &["cooper netties", "kubernetis"])];
        assert_eq!(
            apply_aliases("deploy to cooper netties now", &dictionary),
            "deploy to Kubernetes now"
        );
        assert_eq!(
            apply_aliases("Kubernetis rocks", &dictionary),
            "Kubernetes rocks"
        );
    }

    #[test]
    fn an_alias_inside_a_longer_word_is_left_alone() {
        let dictionary = [entry("Ochre", &["oker"])];
        assert_eq!(apply_aliases("a smoker", &dictionary), "a smoker");
        assert_eq!(apply_aliases("an oker app", &dictionary), "an Ochre app");
    }

    #[test]
    fn the_longest_spelling_wins() {
        let dictionary = [entry("T3 Code", &["tee three", "tee three code"])];
        assert_eq!(
            apply_aliases("open tee three code", &dictionary),
            "open T3 Code"
        );
    }

    #[test]
    fn near_misses_of_a_term_are_corrected() {
        assert_eq!(
            fuzzy(&["Kubernetes"], "we use kubernetis here"),
            "we use Kubernetes here"
        );
        assert_eq!(fuzzy(&["Postgres"], "the postgress db"), "the Postgres db");
    }

    #[test]
    fn unrelated_words_are_not_touched() {
        assert_eq!(
            fuzzy(&["Kubernetes"], "we use docker here"),
            "we use docker here"
        );
        assert_eq!(fuzzy(&["Rust"], "a trust fund"), "a trust fund");
    }

    #[test]
    fn short_terms_must_match_exactly() {
        assert_eq!(fuzzy(&["Zed"], "a red zed"), "a red Zed");
    }

    #[test]
    fn a_term_split_over_words_is_joined() {
        assert_eq!(fuzzy(&["GitHub"], "push to git hub"), "push to GitHub");
    }

    #[test]
    fn possessives_survive() {
        assert_eq!(fuzzy(&["Ochre"], "ochre's colors"), "Ochre's colors");
    }

    #[test]
    fn case_follows_the_spoken_word() {
        assert_eq!(fuzzy(&["Kubernetes"], "KUBERNETIS"), "KUBERNETES");
    }

    #[test]
    fn normalize_enforces_the_limits() {
        let words = vec![
            entry("  A   b ", &["x", "X", "a b"]),
            entry("a B", &[]),
            entry(&"z".repeat(51), &[]),
            entry("", &[]),
        ];
        assert_eq!(normalize(&words), vec![entry("A b", &["x"])]);
        let many: Vec<_> = (0..120).map(|n| entry(&format!("w{n}"), &[])).collect();
        assert_eq!(normalize(&many).len(), 100);
    }

    #[test]
    fn validate_rejects_duplicates_and_empties() {
        assert!(validate(&[entry("a", &["b"]), entry("c", &[])]).is_ok());
        assert!(validate(&[entry("a", &[]), entry("A", &[])]).is_err());
        assert!(validate(&[entry("a", &["a"])]).is_err());
        assert!(validate(&[entry("  ", &[])]).is_err());
        assert!(validate(&[entry("a", &["1", "2", "3", "4", "5", "6", "7", "8", "9"])]).is_err());
    }

    #[test]
    fn project_spellings_win_over_personal_ones() {
        let personal = [entry("Foo", &["fu"]), entry("Bar", &[])];
        let project = [entry("foo", &["phoo"])];
        let (words, hints) = resolve_vocabulary(
            &personal,
            &project,
            &["Bar".into(), "Ochre".into(), "  ".into(), "ochre".into()],
        );
        assert_eq!(words, vec![entry("foo", &["phoo"]), entry("Bar", &[])]);
        // "Bar" is already an entry, and "ochre" repeats "Ochre".
        assert_eq!(hints, vec!["Ochre".to_owned()]);
    }

    #[test]
    fn hints_come_first_and_the_list_is_capped() {
        let terms: Vec<String> = (0..120).map(|n| format!("t{n}")).collect();
        let words = recognition_words(&["Hint".into()], &terms);
        assert_eq!(words.len(), 100);
        assert_eq!(words[0], "Hint");
    }

    #[test]
    fn soundex_matches_the_reference() {
        assert_eq!(soundex("robert"), "R163");
        assert_eq!(soundex("rupert"), "R163");
    }
}
