//! Fuzzy matching for the command palette: a case-insensitive subsequence match with a score
//! that prefers word starts and consecutive runs, the way a person expects a filter to rank.

/// Whether `query` matches `text` as a subsequence (case-insensitive), and how well.
/// `None` when it does not match. An empty query matches everything at score 0.
pub(crate) fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    let query: Vec<char> = query.trim().chars().flat_map(char::to_lowercase).collect();
    if query.is_empty() {
        return Some(0);
    }
    let text: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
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
