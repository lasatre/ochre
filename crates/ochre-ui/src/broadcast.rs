//! T3's Broadcast mode (`useBroadcastMode.ts`, `broadcast.css`, Labs): while the screen is shared,
//! what looks like an email, an IP address, a key, a password or an amount of money is painted
//! over, and what is always private (a pairing link, its code, who is connected) is left out.
//! Only the paint changes: sent, saved and copied text stays as it is.
//!
//! The view covers what it built itself in one pass ([`hide`] at the root). What it cannot reach
//! asks here: rows a virtual list builds later, fields ([`TextInput`], [`TextArea`]), terminals
//! ([`rows`]), diffs ([`highlighter`]), tooltips, window titles and system notifications.

use std::cell::Cell;
use std::ops::Range;
use std::sync::LazyLock;

use fancy_regex::Regex;
use ochre_i18n::t;
use rune::{Color, El, TextEdit, TextHighlight};
use rune_kit::Kit;
use rune_kit::syntax::{Highlight, Highlighter};

use crate::app::AppState;

/// What stands for the app wherever a title or a notification would say more.
pub(crate) const APP: &str = "Ochre";

/// T3's `#808080`: the glyphs under it get the same colour, so nothing shows through.
const COVER: Color = Color {
    r: 0.216,
    g: 0.216,
    b: 0.216,
    a: 1.0,
};

/// T3's `sensitive`.
static SENSITIVE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        "(?i){}",
        [
            r"[0-9A-Za-z_.+%-]{1,64}@[0-9A-Za-z_.-]+\.[a-z]{2,}",
            r"\b(?:[0-9]{1,3}\.){3}[0-9]{1,3}\b",
            r"(?:[0-9a-f]{0,4}:){3,7}[0-9a-f]{0,4}|[0-9a-f]{0,4}::[0-9a-f]{1,4}\b",
            r"\b(?:sk[-_]|gh[pousr]_|github_pat_|glpat-|xox[baprs]-|AIza|AKIA|npm_|hf_)[0-9A-Za-z_-]{8,}",
            r#"\b(?:bearer\s+|[0-9A-Za-z_-]{0,64}(?:api[_-]?key|token|password|secret)\b["']?\s*[:=]\s*["']?)[0-9A-Za-z_.+/%=~-]{6,}"#,
            r"(?:US\$|[$€£])\s?[0-9][0-9,.\u{a0}\u{202f}]*|\b[0-9][0-9,.\u{a0}\u{202f}]{0,32}\s?(?:US\$|\$US\b|[$€£]|USD\b)",
        ]
        .join("|")
    ))
    .expect("the pattern")
});

thread_local! {
    /// The mode as the frame being built sees it. The builders of fields and lists have no state
    /// at hand.
    static ON: Cell<bool> = const { Cell::new(false) };
}

fn on() -> bool {
    ON.with(Cell::get)
}

/// The byte ranges of `text` to cover.
fn sensitive(text: &str) -> Vec<Range<usize>> {
    if text.len() < 3 {
        return Vec::new();
    }
    SENSITIVE
        .find_iter(text)
        .map_while(Result::ok)
        .map(|m| m.range())
        .collect()
}

fn cover(range: Range<usize>) -> TextHighlight {
    TextHighlight::new(range, COVER).color(COVER)
}

/// Covers the sensitive parts of every text in `element`, as built so far.
pub(crate) fn hide(element: El) -> El {
    if !on() {
        return element;
    }
    element.highlight_texts(|text| sensitive(text).into_iter().map(cover).collect::<Vec<_>>())
}

/// The marks of a Markdown text with its covers on top. The kit keeps a drawn document, which
/// [`hide`] cannot reach into. It is searched as it reads, so an address with one half in bold is
/// found whole.
pub(crate) fn marks(
    source: &str,
    mut marks: Vec<(Vec<Range<usize>>, rune_kit::Highlight)>,
) -> Vec<(Vec<Range<usize>>, rune_kit::Highlight)> {
    if !on() {
        return marks;
    }
    let read = rune_kit::markdown::Rendered::new(source);
    for (block, text) in read.texts().enumerate() {
        for found in sensitive(text) {
            let look = rune_kit::Highlight::new()
                .bg(COVER)
                .fg(COVER)
                .key(format!("covered-{}", marks.len()));
            marks.push((read.source_ranges(source, block, found), look));
        }
    }
    marks
}

/// Something always private, such as a pairing code: its place stays, empty (T3's
/// `data-broadcast-private`).
pub(crate) fn private(element: El) -> El {
    if on() {
        element.opacity(0.0).inert().a11y_hidden()
    } else {
        element
    }
}

/// Whether private things and what acts on them are left out.
pub(crate) fn hides_private() -> bool {
    on()
}

fn spans(text: &str) -> Vec<rune::Span> {
    sensitive(text)
        .into_iter()
        .map(|r| rune::Span::new(r.start, r.end).color(COVER).bg(COVER, 1.0))
        .collect()
}

/// [`crate::fields::TextInput`], whose text is covered like any other. Every field of the app is
/// made here or by [`TextArea`].
pub(crate) struct TextInput;

impl TextInput {
    #[expect(clippy::new_ret_no_self, reason = "stands in for the field")]
    pub(crate) fn new(edit: &TextEdit) -> crate::fields::TextInput {
        let field = crate::fields::TextInput::new(edit);
        match on() {
            true => field.spans(spans(&edit.text)),
            false => field,
        }
    }

    /// A field that holds nothing but something private (T3's `data-broadcast-field`).
    pub(crate) fn private(edit: &TextEdit) -> crate::fields::TextInput {
        let field = crate::fields::TextInput::new(edit);
        match on() && !edit.text.is_empty() {
            true => field.spans(vec![
                rune::Span::new(0, edit.text.len())
                    .color(COVER)
                    .bg(COVER, 1.0),
            ]),
            false => field,
        }
    }
}

/// [`crate::fields::TextArea`]; see [`TextInput`].
pub(crate) struct TextArea;

impl TextArea {
    #[expect(clippy::new_ret_no_self, reason = "stands in for the field")]
    pub(crate) fn new(edit: &TextEdit) -> crate::fields::TextArea {
        let field = crate::fields::TextArea::new(edit);
        match on() {
            true => field.spans(spans(&edit.text)),
            false => field,
        }
    }
}

/// The columns to cover in each of a terminal's rows. A row that is full to its last column goes
/// on in the next one, so a long key is found whole.
pub(crate) fn rows(rows: &[impl AsRef<[char]>]) -> Vec<Vec<Range<usize>>> {
    let mut out: Vec<Vec<Range<usize>>> = rows.iter().map(|_| Vec::new()).collect();
    if !on() {
        return out;
    }
    let mut first = 0;
    while first < rows.len() {
        let mut text = String::new();
        // Where each character of the joined text is: its row and column.
        let mut at: Vec<(usize, usize, usize)> = Vec::new();
        let mut last = first;
        loop {
            let row = rows[last].as_ref();
            for (column, c) in row.iter().enumerate() {
                at.push((text.len(), last, column));
                text.push(*c);
            }
            let full = row.last().is_some_and(|c| !c.is_whitespace() && *c != '\0');
            if !full || last + 1 == rows.len() {
                break;
            }
            last += 1;
        }
        for found in sensitive(&text) {
            for (byte, row, column) in &at {
                if !found.contains(byte) {
                    continue;
                }
                match out[*row].last_mut() {
                    Some(range) if range.end == *column => range.end += 1,
                    _ => out[*row].push(*column..*column + 1),
                }
            }
        }
        first = last + 1;
    }
    out
}

/// Whether a name holds something to cover, for a list that draws its own rows.
pub(crate) fn covers(name: &str) -> bool {
    on() && !sensitive(name).is_empty()
}

/// `syntax::highlight` for an editor, which paints its text by the colours alone.
pub(crate) fn highlight(lang: Option<&str>, code: &str) -> std::rc::Rc<[Highlight]> {
    highlighter(on()).highlight(lang, code)
}

/// Code in a diff: the kit draws its lines itself, so their colours are what can hide them. The
/// parts are clear, without the grey box.
fn highlighter(on: bool) -> Highlighter {
    if !on {
        return Highlighter::builtin();
    }
    Highlighter::new(|lang: Option<&str>, code: &str| -> Vec<Highlight> {
        let hidden = sensitive(code);
        if hidden.is_empty() {
            return rune_kit::syntax::highlight(lang, code).to_vec();
        }
        let mut out: Vec<Highlight> = Vec::new();
        for (range, paint) in rune_kit::syntax::highlight(lang, code).iter() {
            // What is left of a coloured token beside the hidden parts.
            let mut start = range.start;
            for h in hidden
                .iter()
                .filter(|h| h.start < range.end && h.end > range.start)
            {
                if start < h.start {
                    out.push((start..h.start, *paint));
                }
                start = start.max(h.end);
            }
            if start < range.end {
                out.push((start..range.end, *paint));
            }
        }
        out.extend(hidden.into_iter().map(|r| (r, Color::TRANSPARENT.into())));
        out.sort_by_key(|(r, _)| r.start);
        out
    })
}

/// A diff's state with its code drawn for the mode in use.
pub(crate) fn diff(state: &mut rune_kit::diff::DiffState, on: bool) {
    state.set_highlighter(highlighter(on));
}

/// Seconds before help shows while the mode is on: 30 years. `f64::MAX` panics in the kit's timer.
const NO_HELP: f64 = 1e9;

/// Tells the frame's builders the mode, and keeps tooltips out of a share: they are drawn
/// outside the view, so nothing can be covered in them.
pub(crate) fn begin_frame(state: &AppState, cx: &mut rune::Cx<AppState>, dark: bool) {
    let mode = state.settings.broadcast_mode;
    ON.with(|on| on.set(mode));
    if mode {
        cx.help_look(rune::HelpLook::system(dark).delay(NO_HELP).on_focus(false));
    }
}

/// The Labs row.
pub(crate) fn labs_row(state: &AppState, kit: &Kit) -> El {
    crate::settings_rows::switch_setting(
        state,
        kit,
        None,
        &t!("Broadcast mode"),
        &t!(
            "Hide detected emails, IP addresses and API keys on screen. Some details may still be visible. Sent and copied text stays unchanged."
        ),
        &t!("Broadcast mode"),
        &t!("Reset broadcast mode to default"),
        state.settings.broadcast_mode,
        state.defaults.broadcast_mode,
        |s, on| s.broadcast_mode = on,
    )
}

impl AppState {
    /// Brings what keeps its own drawing in line with the mode: diffs, and the titles of windows
    /// that are open.
    pub(crate) fn broadcast_tick(&mut self) -> bool {
        let mode = self.settings.broadcast_mode;
        if std::mem::replace(&mut self.extra.broadcast, mode) == mode {
            return false;
        }
        if let Some(panel) = &mut self.diff_panel {
            diff(&mut panel.view, mode);
        }
        for view in self.pr.details.values_mut() {
            diff(&mut view.code.view, mode);
        }
        self.browser_popout_titles();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<&str> {
        sensitive(text).into_iter().map(|r| &text[r]).collect()
    }

    #[test]
    fn the_wait_for_help_is_one_a_clock_can_hold() {
        assert!(std::time::Duration::try_from_secs_f64(NO_HELP).is_ok());
    }

    #[test]
    fn what_t3_covers_is_covered() {
        assert_eq!(found("Contact demo@example.org now"), ["demo@example.org"]);
        assert_eq!(found("at 192.0.2.1:8080"), ["192.0.2.1"]);
        assert_eq!(
            found("on fe80::1 or 2001:db8:0:0:0:0:2:1"),
            ["fe80::1", "2001:db8:0:0:0:0:2:1"]
        );
        assert_eq!(
            found("key sk-ant-api03-fakeSecret!"),
            ["sk-ant-api03-fakeSecret"]
        );
        assert_eq!(
            found("ghp_0123456789abc glpat-abcdefgh1"),
            ["ghp_0123456789abc", "glpat-abcdefgh1"]
        );
        assert_eq!(
            found("Authorization: Bearer abc.def-123"),
            ["Bearer abc.def-123"]
        );
        assert_eq!(found("DB_PASSWORD=hunter22 x"), ["DB_PASSWORD=hunter22"]);
        assert_eq!(found("\"apiKey\": \"abcdef12\""), ["apiKey\": \"abcdef12"]);
        assert_eq!(
            found("cost $12.50, 8.00 USD or €3"),
            ["$12.50,", "8.00 USD", "€3"]
        );
    }

    #[test]
    fn ordinary_text_is_left_alone() {
        for text in [
            "v1.2.3 of the app",
            "12:30:45",
            "std::collections::HashMap",
            "tokens: 61k / 200k",
            "a@b",
            "src/main.rs:12:4",
            "Fix the skip button",
            "password: x",
        ] {
            assert_eq!(found(text), Vec::<&str>::new(), "{text}");
        }
    }

    #[test]
    fn an_address_split_by_formatting_is_covered_in_the_source() {
        ON.with(|on| on.set(true));
        let source = "Ask demo@**example.org** now";
        let covered = marks(source, vec![]);
        ON.with(|on| on.set(false));
        let parts: Vec<&str> = covered
            .iter()
            .flat_map(|(ranges, _)| ranges.iter().map(|r| &source[r.clone()]))
            .collect();
        assert_eq!(parts, ["demo@", "example.org"]);
        assert!(marks(source, vec![]).is_empty(), "off");
    }

    #[test]
    fn a_key_that_wraps_in_a_terminal_is_covered_on_both_rows() {
        let row = |s: &str| s.chars().collect::<Vec<char>>();
        let screen = [
            row("$ echo sk-ant-ab"),
            row("cdefgh ok       "),
            row("done            "),
        ];
        assert_eq!(rows(&screen), [vec![], vec![], Vec::<Range<usize>>::new()]);
        ON.with(|on| on.set(true));
        let covered = rows(&screen);
        assert_eq!(covered[0].first(), Some(&(7..16)));
        assert_eq!(covered[1].first(), Some(&(0..6)));
        assert!(covered[2].is_empty());
        ON.with(|on| on.set(false));
    }

    #[test]
    fn a_covered_token_keeps_the_colour_of_its_other_parts() {
        let code = "let who = \"me demo@example.org\";";
        let at = code.find("demo").expect("the address");
        let painted = highlighter(true).highlight(Some("rust"), code);
        let clear: Vec<_> = painted
            .iter()
            .filter(|(_, p)| *p == Color::TRANSPARENT.into())
            .map(|(r, _)| r.clone())
            .collect();
        assert_eq!(clear.len(), 1);
        assert_eq!(&code[clear[0].clone()], "demo@example.org");
        assert!(painted.windows(2).all(|w| w[0].0.end <= w[1].0.start));
        assert!(painted.iter().any(|(r, _)| r.end == at));
    }
}
