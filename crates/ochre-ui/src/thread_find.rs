//! Searching the text of messages from the sidebar and the palette, after T3's
//! `useThreadSearch`: the engine's `thread_search` runs off the UI thread, results are kept per
//! query, and a hit shows "You:" or "Agent:" with the words found in bold.

use std::collections::BTreeSet;

use ochre_core::ProjectId;
use ochre_engine::thread_search::{self, Match, Source};
use rune::{Color, El, Span};
use rune_kit::Kit;

use crate::app::{AppState, Incoming};
use ochre_i18n::t;

/// The answers kept: the sidebar and the palette each ask about their own text.
const KEPT: usize = 6;

#[derive(Default)]
pub(crate) struct Finds {
    answered: Vec<(String, Vec<Match>)>,
    pending: BTreeSet<String>,
}

/// What a search is keyed by: the scope and the words.
fn key_of(query: &str, scope: &[ProjectId]) -> String {
    let mut ids: Vec<&str> = scope.iter().map(ProjectId::as_str).collect();
    ids.sort_unstable();
    format!("{}\n{}", ids.join(","), query.trim())
}

/// Whether a query is long enough for the engine to look at messages.
pub(crate) fn searchable(query: &str) -> bool {
    let n = query.trim().chars().count();
    (thread_search::QUERY_MIN..=thread_search::QUERY_MAX).contains(&n)
}

impl AppState {
    /// Starts looking through messages for `query` in `scope` (every project when empty).
    pub(crate) fn find_messages(&mut self, query: &str, scope: &[ProjectId]) {
        if !searchable(query) {
            return;
        }
        let key = key_of(query, scope);
        if self.finds.pending.contains(&key) || self.finds.answered.iter().any(|(k, _)| *k == key) {
            return;
        }
        self.finds.pending.insert(key.clone());
        let ochre = self.ochre.clone();
        let (query, scope) = (query.trim().to_owned(), scope.to_vec());
        self.spawn_message(async move {
            let matches = tokio::task::spawn_blocking(move || {
                let now = crate::view::now_millis();
                ochre.read(|s| {
                    thread_search::search_in(s, &query, &scope, thread_search::LIMIT_MAX, now)
                })
            })
            .await
            .ok();
            Incoming::MessageHits { key, matches }
        });
    }

    pub(crate) fn message_hits_arrived(&mut self, key: String, matches: Option<Vec<Match>>) {
        self.finds.pending.remove(&key);
        if let Some(matches) = matches {
            self.finds.answered.retain(|(k, _)| *k != key);
            self.finds.answered.push((key, matches));
            if self.finds.answered.len() > KEPT {
                self.finds.answered.remove(0);
            }
        }
    }

    /// What the engine found for `query` in `scope`, once it has answered.
    pub(crate) fn message_hits(&self, query: &str, scope: &[ProjectId]) -> Option<&[Match]> {
        let key = key_of(query, scope);
        self.finds
            .answered
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, m)| m.as_slice())
    }

    /// Whether the answer for `query` is still on its way (T3's "Searching thread messages…").
    pub(crate) fn message_search_pending(&self, query: &str, scope: &[ProjectId]) -> bool {
        self.finds.pending.contains(&key_of(query, scope))
    }
}

/// The byte ranges of `text` that hold a word of `query` (T3's `findSearchTokenRanges`, without
/// typo tolerance): case folded, a quoted query is one phrase.
pub(crate) fn highlights(text: &str, query: &str) -> Vec<(usize, usize)> {
    let lower = text.to_lowercase();
    // A character whose lower case has another length would shift every range after it.
    if lower.len() != text.len() {
        return vec![];
    }
    let query = query.trim();
    let phrase = query.len() > 2 && query.starts_with('"') && query.ends_with('"');
    let folded = query.trim_matches('"').to_lowercase();
    let tokens: Vec<&str> = if phrase {
        vec![folded.as_str()]
    } else {
        folded.split_whitespace().collect()
    };
    let mut ranges = vec![];
    for token in tokens.into_iter().filter(|t| !t.is_empty()) {
        for (at, _) in lower.match_indices(token) {
            ranges.push((at, at + token.len()));
        }
    }
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = vec![];
    for (a, b) in ranges {
        match merged.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    merged
}

/// `label` and then `body` with the found words in bold, on one clipped line: T3's
/// `ThreadSearchMatchExcerpt` and `SearchMatchHintLine`.
pub(crate) fn excerpt(
    label: String,
    label_color: Color,
    body: &str,
    query: &str,
    kit: &Kit,
    muted: Color,
    bold: Color,
) -> El {
    let line = format!("{label} {body}");
    let offset = label.len() + 1;
    let mut spans = vec![Span::new(0, label.len()).color(label_color)];
    spans.extend(
        highlights(body, query)
            .into_iter()
            .map(|(a, b)| Span::new(offset + a, offset + b).color(bold).bold()),
    );
    rune::rich(line, spans)
        .font(kit.ty.small)
        .color(muted)
        .max_lines(1)
        .w_full()
}

/// "You:" or "Agent:" in the colours T3 gives them.
pub(crate) fn source_label(source: Source, kit: &Kit) -> Option<(String, Color)> {
    match source {
        Source::Title => None,
        Source::User => Some((t!("You:"), kit.c.info.fg)),
        Source::Assistant => Some((t!("Agent:"), kit.c.success.fg)),
    }
}
