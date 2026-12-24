//! T3's find in thread (`chat/ThreadFindBar.tsx`, `shared/threadSearch.ts`): Ctrl+F opens a bar
//! over the chat's top-right corner that counts matches in user messages, assistant replies and
//! proposed plans, paints them, and steps through them with Enter / Shift+Enter.

use std::ops::Range;

use crate::broadcast::TextInput;
use ochre_core::{Item, ItemId, ItemKind};
use ochre_i18n::t;
use rune::TextEdit;
use rune::{Color, El, Key, Tx, oklch, row, text};
use rune_kit::{Case, Kit, markdown};

use crate::app::AppState;
use crate::icons;
use crate::view::icon_action_tx;

/// Matches as (item, its n-th match), in timeline order.
pub(crate) type Matches = std::rc::Rc<Vec<(ItemId, usize)>>;

#[derive(Default)]
pub(crate) struct Find {
    pub(crate) edit: TextEdit,
    /// Index of the current match across the thread.
    pub(crate) active: usize,
}

/// T3's folding: lowercase, final sigma as sigma, curly apostrophes as straight ones.
fn fold(c: char) -> char {
    match c {
        'ς' => 'σ',
        '\u{2018}' | '\u{2019}' => '\'',
        c => {
            let mut lower = c.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(l), None) => l,
                _ => c,
            }
        }
    }
}

/// Non-overlapping byte ranges of `query` in plain `text`.
pub(crate) fn plain_matches(text: &str, query: &str) -> Vec<Range<usize>> {
    let needle: Vec<char> = query.chars().map(fold).collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let chars: Vec<(usize, char)> = text.char_indices().map(|(i, c)| (i, fold(c))).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + needle.len() <= chars.len() {
        if chars[i..i + needle.len()]
            .iter()
            .zip(&needle)
            .all(|((_, c), n)| c == n)
        {
            let end = chars
                .get(i + needle.len())
                .map_or(text.len(), |(at, _)| *at);
            out.push(chars[i].0..end);
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

/// What find searches in an item, and whether it is Markdown.
fn searchable(item: &Item) -> Option<(String, bool)> {
    match &item.kind {
        // Its row does not show the words.
        ItemKind::UserMessage { text } if ochre_core::task_news::recognise(text).is_some() => None,
        ItemKind::UserMessage { text } => Some((crate::view::inline_refs(text).0, false)),
        ItemKind::AssistantText { text } => {
            Some((crate::md::blank_question_fences(text).into_owned(), true))
        }
        ItemKind::ProposedPlan { markdown } => Some((crate::plan_card::body(markdown), true)),
        _ => None,
    }
}

/// Each match in an item, as the ranges it paints (a Markdown match can span formatting).
fn item_matches(item: &Item, query: &str) -> Vec<Vec<Range<usize>>> {
    match searchable(item) {
        Some((source, true)) => markdown::find(&source, query, Case::Insensitive),
        Some((source, false)) => plain_matches(&source, query)
            .into_iter()
            .map(|r| vec![r])
            .collect(),
        None => Vec::new(),
    }
}

impl Find {
    pub(crate) fn query(&self) -> &str {
        self.edit.text.trim()
    }
}

/// Every match in the thread's shown items, in timeline order: (item, its n-th match).
pub(crate) fn all_matches(items: &[Item], query: &str) -> Vec<(ItemId, usize)> {
    if query.is_empty() {
        return Vec::new();
    }
    items
        .iter()
        .flat_map(|item| (0..item_matches(item, query).len()).map(|n| (item.id.clone(), n)))
        .collect()
}

/// T3's search-match colours (`--app-theme-search-match-*`).
fn colors(kit: &Kit) -> (Color, Color, Color, Color) {
    let dark = kit.c.text_base.luminance() > 0.5;
    let ink = oklch(0.216164, 0.028283, 77.423);
    let (bg, fg) = if dark {
        (oklch(0.55, 0.1, 85.0), oklch(0.970151, 0.0, 0.0))
    } else {
        (oklch(0.915, 0.11, 85.0), ink)
    };
    (bg, fg, oklch(0.774202, 0.151946, 74.331), ink)
}

/// The n-th match of `item` that is current, if any.
pub(crate) fn current_in(state: &AppState, item: &ItemId) -> Option<usize> {
    let find = state.find.as_ref()?;
    let matches = state.find_matches();
    let (id, n) = matches.get(find.active.min(matches.len().saturating_sub(1)))?;
    (id == item).then_some(*n)
}

/// Highlights for a user message's plain text, drawn as Markdown: each range is mapped by `map`
/// into the Markdown source.
pub(crate) fn plain_marks(
    state: &AppState,
    item: &Item,
    body: &str,
    kit: &Kit,
    map: impl Fn(Range<usize>) -> Range<usize>,
) -> Vec<(Vec<Range<usize>>, rune_kit::Highlight)> {
    let Some(query) = state
        .find
        .as_ref()
        .map(Find::query)
        .filter(|q| !q.is_empty())
    else {
        return Vec::new();
    };
    let (bg, fg, active_bg, active_fg) = colors(kit);
    let current = current_in(state, &item.id);
    plain_matches(body, query)
        .into_iter()
        .enumerate()
        .map(|(n, r)| {
            let on = current == Some(n);
            let h = rune_kit::Highlight::new()
                .bg(if on { active_bg } else { bg })
                .fg(if on { active_fg } else { fg })
                .radius(0.0)
                .pad(0.0);
            (vec![map(r)], h)
        })
        .collect()
}

/// Highlights for an item's Markdown (an assistant reply or a plan).
pub(crate) fn markdown_highlights(
    state: &AppState,
    item: &ItemId,
    source: &str,
    kit: &Kit,
) -> Vec<(Vec<Range<usize>>, rune_kit::Highlight)> {
    let Some(query) = state
        .find
        .as_ref()
        .map(Find::query)
        .filter(|q| !q.is_empty())
    else {
        return Vec::new();
    };
    let (bg, fg, active_bg, active_fg) = colors(kit);
    let current = current_in(state, item);
    markdown::find(source, query, Case::Insensitive)
        .into_iter()
        .enumerate()
        .map(|(n, ranges)| {
            let on = current == Some(n);
            let h = rune_kit::Highlight::new()
                .bg(if on { active_bg } else { bg })
                .fg(if on { active_fg } else { fg })
                .radius(0.0)
                .pad(0.0);
            (ranges, h)
        })
        .collect()
}

/// The bar: input, "3/12", previous / next and close.
pub(crate) fn bar(state: &AppState, kit: &Kit) -> Option<El> {
    let find = state.find.as_ref()?;
    let total = state.find_matches().len();
    let count = (!find.query().is_empty()).then(|| {
        let label = if total == 0 {
            "0/0".to_owned()
        } else {
            format!("{}/{total}", find.active.min(total - 1) + 1)
        };
        text(label)
            .key("find-count")
            .font(kit.ty.small)
            .color(if total == 0 {
                kit.c.danger.fg
            } else {
                kit.c.text_muted
            })
            .min_w(40.0)
    });
    let step = |icon: &'static rune::Icon, label: String, delta: isize| {
        let button = icon_action_tx(icon, label, kit, move |state, tx| {
            state.find_step(delta);
            state.reveal_find_match(tx);
        });
        if total == 0 {
            button.opacity(0.5)
        } else {
            button
        }
    };
    Some(
        row()
            .key("find-bar")
            .role("search")
            .w(280.0)
            .h(36.0)
            .pl(12.0)
            .pr(4.0)
            .gap(2.0)
            .center_y()
            .radius(16.0)
            .fill(kit.c.surface_float)
            .border(1.0, kit.c.border_muted)
            .shadow(4.0, 16.0, Color::BLACK.alpha(0.18))
            .child(
                TextInput::new(&find.edit)
                    .label(t!("Find in thread"))
                    .placeholder(t!("Find in thread"))
                    .plain()
                    .width(None)
                    .on_edit(|state: &mut AppState| {
                        &mut state.find.get_or_insert_with(Find::default).edit
                    })
                    .on_change(|state: &mut AppState, _: &mut Tx| state.find_from_view())
                    .on_key(|state: &mut AppState, event, tx: &mut Tx| match event.key {
                        Key::Enter => {
                            state.find_step(if event.mods.shift { -1 } else { 1 });
                            state.reveal_find_match(tx);
                            true
                        }
                        Key::Escape => {
                            state.close_find(tx);
                            true
                        }
                        _ => false,
                    })
                    .build(kit)
                    .key("find-input")
                    .grow(1.0),
            )
            .children(count)
            .child(step(&icons::CHEVRON_UP, t!("Previous match"), -1))
            .child(step(&icons::CHEVRON_DOWN, t!("Next match"), 1))
            .child(icon_action_tx(
                &icons::CLOSE,
                t!("Close find"),
                kit,
                |state, tx| state.close_find(tx),
            )),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_matches_fold_like_t3_and_never_overlap() {
        assert_eq!(plain_matches("Hello hello", "HELLO"), [0..5, 6..11]);
        assert_eq!(plain_matches("aaaa", "aa"), [0..2, 2..4]);
        assert_eq!(plain_matches("it\u{2019}s", "it's"), vec![0..6]);
        assert_eq!(plain_matches("ΟΔΟΣ", "οδος"), vec![0..8]);
        assert!(plain_matches("abc", "").is_empty());
    }
}
