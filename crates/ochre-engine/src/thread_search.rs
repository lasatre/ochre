//! T3's thread search for agents (`apps/server/src/orchestration-v2/ThreadSearch.ts`, scoring
//! from `packages/shared/src/paletteSearch.ts`): titles, branches and projects first, then the
//! text of messages, with a fifth of the slots kept for message hits. Archived threads are left
//! out. Ochre has no palette open counts or typo matching, so neither weighs in.

use std::collections::BTreeMap;

use ochre_core::{ItemKind, Millis, ProjectId, State, ThreadId};
use serde::Serialize;
use unicode_normalization::UnicodeNormalization;

pub const QUERY_MIN: usize = 2;
pub const QUERY_MAX: usize = 200;
pub const LIMIT_MAX: usize = 50;
const SNIPPET: usize = 240;
const SNIPPET_LEAD: usize = 24;
// Without an index, the newest messages are scanned.
const MESSAGES_SCANNED: usize = 20_000;
const DAY_MS: f64 = 86_400_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Title,
    User,
    Assistant,
}

#[derive(Clone, Debug, Serialize)]
pub struct Match {
    pub thread_id: ThreadId,
    pub project_id: ProjectId,
    pub title: String,
    pub source: Source,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_created_at: Option<Millis>,
}

/// T3's `foldSearchQuery`: accents and case folded, whitespace collapsed.
pub fn fold(text: &str) -> String {
    let folded: String = text
        .nfkd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect();
    folded.split_whitespace().collect::<Vec<_>>().join(" ")
}

struct Query {
    tokens: Vec<String>,
    whole: String,
    exact: bool,
}

fn parse(query: &str) -> Query {
    let trimmed = query.trim();
    let exact = trimmed.len() > 2 && trimmed.starts_with('"') && trimmed.ends_with('"');
    let inner = if exact {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    let whole = fold(inner);
    let tokens = if exact {
        vec![whole.clone()]
    } else {
        whole.split(' ').map(str::to_owned).collect()
    };
    Query {
        tokens,
        whole,
        exact,
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric()
}

/// How well `token` appears in `text` (both folded): 1 a whole word, 0.8 a word start, 0.3
/// inside a word, 0.6 written across words ("dark mode" for "darkmode").
fn quality(token: &str, text: &str, mid_word: bool) -> Option<(f64, usize)> {
    let mut best: Option<(f64, usize)> = None;
    for (at, _) in text.match_indices(token) {
        let before = text[..at].chars().next_back();
        let after = text[at + token.len()..].chars().next();
        let starts = before.is_none_or(|c| !is_word(c));
        let ends = after.is_none_or(|c| !is_word(c));
        let q = match (starts, ends) {
            (true, true) => 1.0,
            (true, false) => 0.8,
            _ if mid_word => 0.3,
            _ => continue,
        };
        if best.is_none_or(|(b, _)| q > b) {
            best = Some((q, at));
        }
    }
    if best.is_none() && token.chars().count() >= 4 {
        let joined: String = text.chars().filter(|c| is_word(*c)).collect();
        if joined.contains(token) {
            best = Some((0.6, 0));
        }
    }
    best
}

/// Recency on a 14-day half-life (T3's usage boost without palette opens).
fn boost(updated_at: Millis, now: Millis) -> f64 {
    let age_days = ((now - updated_at).max(0) as f64) / DAY_MS;
    (1.0 + 0.5f64.powf(age_days / 14.0)).min(2.5)
}

/// A worktree branch without Ochre's temporary prefix, as T3 strips `t3/`.
fn branch_words(branch: &str) -> &str {
    branch
        .strip_prefix("ochre/")
        .or_else(|| branch.strip_prefix("t3code/"))
        .or_else(|| branch.strip_prefix("t3/"))
        .unwrap_or(branch)
}

/// The text around the first match: 240 characters starting a little before it, whitespace
/// collapsed, Markdown emphasis, code marks and link targets removed.
fn snippet(text: &str, token: &str) -> String {
    let plain = strip_markdown(text);
    let flat = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = flat.chars().collect();
    // The folded text, and for each of its bytes the original character it came from.
    let mut folded = String::new();
    let mut origin: Vec<usize> = vec![];
    for (i, c) in chars.iter().enumerate() {
        let f: String = std::iter::once(*c)
            .nfkd()
            .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
            .flat_map(char::to_lowercase)
            .collect();
        origin.extend(std::iter::repeat_n(i, f.len()));
        folded.push_str(&f);
    }
    let at = folded
        .find(token)
        .and_then(|b| origin.get(b).copied())
        .unwrap_or(0);
    // About 24 characters before the match, from the start of a word.
    let mut start = at.saturating_sub(SNIPPET_LEAD);
    while start > 0 && !chars[start - 1].is_whitespace() {
        start -= 1;
    }
    let end = (start + SNIPPET).min(chars.len());
    let mut out: String = chars[start..end].iter().collect();
    if start > 0 {
        out.insert(0, '\u{2026}');
    }
    if end < chars.len() {
        out.push('\u{2026}');
    }
    out
}

fn strip_markdown(text: &str) -> String {
    let text = text.replace("**", "").replace('`', "");
    // [label](target) -> label
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find("](").map(|c| open + c) else {
            break;
        };
        let Some(end) = rest[close..].find(')').map(|e| close + e) else {
            break;
        };
        out.push_str(&rest[..open]);
        out.push_str(&rest[open + 1..close]);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

struct TitleHit {
    thread_id: ThreadId,
    class: u8,
    score: f64,
}

struct MessageHit {
    thread_id: ThreadId,
    quality: f64,
    user: bool,
    at: Millis,
    hits: usize,
    snippet: String,
}

/// Searches the threads of `project` (all projects when `None`), at most `limit` matches.
pub fn search(
    state: &State,
    query: &str,
    project: Option<&ProjectId>,
    limit: usize,
    now: Millis,
) -> Vec<Match> {
    let scope: Vec<ProjectId> = project.into_iter().cloned().collect();
    search_in(state, query, &scope, limit, now)
}

/// Searches the threads of any of `projects` (all projects when empty), at most `limit` matches.
pub fn search_in(
    state: &State,
    query: &str,
    projects: &[ProjectId],
    limit: usize,
    now: Millis,
) -> Vec<Match> {
    let q = parse(query);
    let limit = limit.clamp(1, LIMIT_MAX);
    if q.whole.chars().count() < QUERY_MIN {
        return vec![];
    }
    let eligible: BTreeMap<&ThreadId, &ochre_core::Thread> = state
        .threads
        .iter()
        // Subagents', side chats' and workflow steps' threads are left out, as the sidebar's.
        .filter(|(_, t)| {
            !t.archived
                && t.is_listed()
                && t.workflow.is_none()
                && state.projects.contains_key(&t.project_id)
        })
        .filter(|(_, t)| projects.is_empty() || projects.contains(&t.project_id))
        .collect();

    // Titles, branches and projects.
    let mut titles: Vec<TitleHit> = vec![];
    for (id, t) in &eligible {
        if id.as_str() == query.trim() {
            titles.push(TitleHit {
                thread_id: (*id).clone(),
                class: 3,
                score: 2.0,
            });
            continue;
        }
        let title = fold(&t.title);
        let branch = t
            .worktree
            .as_ref()
            .map(|w| w.branch.as_str())
            .map(|b| fold(&branch_words(b).replace(['/', '-', '_'], " ")))
            .unwrap_or_default();
        let project_name = state
            .projects
            .get(&t.project_id)
            .map(|p| fold(&p.name))
            .unwrap_or_default();
        let fields = [
            (&title, 1.0, true),
            (&branch, 0.6, false),
            (&project_name, 0.25, false),
        ];
        let mut total = 0.0;
        let mut best_quality: f64 = 0.0;
        let mut all = true;
        for token in &q.tokens {
            let best = fields
                .iter()
                .filter_map(|(text, weight, mid)| {
                    quality(token, text, *mid).map(|(qy, _)| (qy, qy * weight))
                })
                .fold(None::<(f64, f64)>, |acc, x| match acc {
                    Some(a) if a.1 >= x.1 => Some(a),
                    _ => Some(x),
                });
            match best {
                Some((qy, s)) => {
                    total += s;
                    best_quality = best_quality.max(qy);
                }
                None => {
                    all = false;
                    break;
                }
            }
        }
        if !all {
            continue;
        }
        let mut quality_score = total / q.tokens.len() as f64;
        if title == q.whole {
            quality_score = 1.5;
        }
        let class = if best_quality >= 1.0 {
            2
        } else if best_quality >= 0.8 {
            1
        } else {
            0
        };
        titles.push(TitleHit {
            thread_id: (*id).clone(),
            class,
            score: quality_score * boost(t.updated_at, now),
        });
    }
    titles.sort_by(|a, b| {
        b.class
            .cmp(&a.class)
            .then(b.score.total_cmp(&a.score))
            .then(a.thread_id.cmp(&b.thread_id))
    });

    // Message text, newest first, one best message per thread not already found by title.
    let found: std::collections::HashSet<&ThreadId> = titles.iter().map(|h| &h.thread_id).collect();
    let mut messages: Vec<&ochre_core::Item> = state
        .items
        .values()
        .filter(|i| eligible.contains_key(&i.thread_id) && !found.contains(&i.thread_id))
        .filter(|i| {
            matches!(
                i.kind,
                ItemKind::UserMessage { .. } | ItemKind::AssistantText { .. }
            )
        })
        .collect();
    messages.sort_by_key(|i| std::cmp::Reverse(i.created_at));
    messages.truncate(MESSAGES_SCANNED);
    let mut best: BTreeMap<ThreadId, MessageHit> = BTreeMap::new();
    for item in messages {
        let (text, user) = match &item.kind {
            ItemKind::UserMessage { text, .. } => (text, true),
            ItemKind::AssistantText { text, .. } => (text, false),
            _ => continue,
        };
        let folded = fold(text);
        let mut sum = 0.0;
        let mut first: Option<(usize, &str)> = None;
        let mut positions = vec![];
        let mut ok = true;
        for token in &q.tokens {
            // Inside a word only for tokens of 4 or more characters.
            match quality(token, &folded, token.chars().count() >= 4) {
                Some((qy, at)) => {
                    sum += qy;
                    positions.push(at);
                    if first.is_none_or(|(f, _)| at < f) {
                        first = Some((at, token));
                    }
                }
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        let mut qy = sum / q.tokens.len() as f64;
        if q.tokens.len() > 1 {
            if folded.contains(&q.whole) {
                qy += 0.25;
            } else if positions
                .iter()
                .max()
                .zip(positions.iter().min())
                .is_some_and(|(a, b)| a - b <= 60)
            {
                qy += 0.1;
            }
        }
        if q.exact && !folded.contains(&q.whole) {
            continue;
        }
        let token = first.map_or(q.tokens[0].as_str(), |(_, t)| t);
        let entry = best.entry(item.thread_id.clone());
        match entry {
            std::collections::btree_map::Entry::Vacant(v) => {
                v.insert(MessageHit {
                    thread_id: item.thread_id.clone(),
                    quality: qy,
                    user,
                    at: item.created_at,
                    hits: 1,
                    snippet: snippet(text, token),
                });
            }
            std::collections::btree_map::Entry::Occupied(mut o) => {
                let h = o.get_mut();
                if (qy - h.quality).abs() < f64::EPSILON {
                    h.hits += 1;
                }
                // By quality, then a person's message over the agent's, then newest (already).
                if qy > h.quality + f64::EPSILON
                    || ((qy - h.quality).abs() < f64::EPSILON && user && !h.user)
                {
                    let hits = if qy > h.quality + f64::EPSILON {
                        1
                    } else {
                        h.hits
                    };
                    *h = MessageHit {
                        thread_id: item.thread_id.clone(),
                        quality: qy,
                        user,
                        at: item.created_at,
                        hits,
                        snippet: snippet(text, token),
                    };
                }
            }
        }
    }
    let mut message_hits: Vec<MessageHit> = best.into_values().collect();
    let rank = |h: &MessageHit| {
        let t = eligible.get(&h.thread_id).map_or(0, |t| t.updated_at);
        (1.0 + (1.0 + h.hits as f64).log2()) * boost(t, now)
    };
    message_hits.sort_by(|a, b| {
        (b.quality >= 0.8)
            .cmp(&(a.quality >= 0.8))
            .then(b.quality.total_cmp(&a.quality))
            .then(rank(b).total_cmp(&rank(a)))
            .then(b.at.cmp(&a.at))
    });

    // A fifth of the slots go to message hits.
    let message_slots = message_hits.len().min(limit / 5);
    let to_match = |id: &ThreadId, source, snippet, at| {
        eligible.get(id).map(|t| Match {
            thread_id: id.clone(),
            project_id: t.project_id.clone(),
            title: t.title.clone(),
            source,
            snippet,
            message_created_at: at,
        })
    };
    let mut out: Vec<Match> = titles
        .iter()
        .take(limit - message_slots)
        .filter_map(|h| to_match(&h.thread_id, Source::Title, None, None))
        .collect();
    out.extend(message_hits.into_iter().filter_map(|h| {
        let source = if h.user {
            Source::User
        } else {
            Source::Assistant
        };
        to_match(&h.thread_id, source, Some(h.snippet), Some(h.at))
    }));
    out.truncate(limit);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_and_word_quality_follow_t3() {
        assert_eq!(fold("  Café   Déjà "), "cafe deja");
        assert_eq!(quality("dark", "dark mode", true).map(|q| q.0), Some(1.0));
        assert_eq!(quality("dar", "dark mode", true).map(|q| q.0), Some(0.8));
        assert_eq!(quality("ark", "dark mode", true).map(|q| q.0), Some(0.3));
        assert_eq!(quality("ark", "dark mode", false), None);
        assert_eq!(
            quality("darkmode", "dark mode", false).map(|q| q.0),
            Some(0.6)
        );
    }

    #[test]
    fn snippets_start_before_the_match_and_drop_markdown() {
        let text = format!(
            "{} the **needle** is [here](https://x) `now`",
            "x ".repeat(40)
        );
        let s = snippet(&text, "needle");
        assert!(s.starts_with('\u{2026}'));
        assert!(s.contains("the needle is here now"));
    }
}
