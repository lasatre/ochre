//! T3's `composerRichTextEnabled`: the composer shows Markdown formatted as you type. The
//! text stays the Markdown that is sent, markers included; bold, italic, strikethrough and
//! code are drawn over it as marks, recomputed after every edit.

use std::ops::Range;

use rune::{Mark, MarkRange, TextEdit};

/// Marks for the Markdown in `text`. Nothing overlaps a range in `keep_clear` (a chip).
pub(crate) fn markdown_marks(text: &str, keep_clear: &[Range<usize>]) -> Vec<MarkRange> {
    let mut out = Vec::new();
    let mut fence: Option<char> = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let content = line.trim_end_matches(['\n', '\r']);
        let trimmed = content.trim_start();
        let marker = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'));
        let fenced = marker.is_some_and(|m| trimmed.chars().take_while(|c| *c == m).count() >= 3);
        match (fence, marker.filter(|_| fenced)) {
            (None, Some(m)) => {
                fence = Some(m);
                push(&mut out, offset..offset + content.len(), Mark::Code);
            }
            (Some(open), Some(m))
                if open == m && trimmed.trim_start_matches(m).trim().is_empty() =>
            {
                fence = None;
                push(&mut out, offset..offset + content.len(), Mark::Code);
            }
            (Some(_), _) => push(&mut out, offset..offset + content.len(), Mark::Code),
            (None, _) => scan(content, offset, &mut out),
        }
        offset += line.len();
    }
    out.retain(|m| {
        !keep_clear
            .iter()
            .any(|p| m.start < p.end && p.start < m.end)
    });
    out
}

fn push(out: &mut Vec<MarkRange>, range: Range<usize>, mark: Mark) {
    if range.start < range.end {
        out.push(MarkRange::new(range, mark));
    }
}

/// One line's spans, with the marks of the spans inside them.
fn scan(line: &str, base: usize, out: &mut Vec<MarkRange>) {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            b'\\' => i += 2,
            b'`' => {
                let run = bytes[i..].iter().take_while(|b| **b == b'`').count();
                match find_run(bytes, i + run, b'`', run) {
                    Some(end) => {
                        push(out, base + i..base + end + run, Mark::Code);
                        i = end + run;
                    }
                    None => i += run,
                }
            }
            b'*' | b'_' | b'~' => {
                let double = bytes.get(i + 1) == Some(&c);
                if c == b'~' && !double {
                    i += 1;
                    continue;
                }
                let len = if double { 2 } else { 1 };
                match closer(line, i, len, c) {
                    Some(end) => {
                        let mark = match (c, double) {
                            (b'~', _) => Mark::Strike,
                            (_, true) => Mark::Bold,
                            _ => Mark::Italic,
                        };
                        push(out, base + i..base + end + len, mark);
                        scan(&line[i + len..end], base + i + len, out);
                        i = end + len;
                    }
                    None => i += len,
                }
            }
            _ => i += 1,
        }
    }
}

/// Where a run of exactly `len` of `byte` starts at or after `from`.
fn find_run(bytes: &[u8], from: usize, byte: u8, len: usize) -> Option<usize> {
    let mut i = from;
    while i < bytes.len() {
        if bytes[i] == byte {
            let run = bytes[i..].iter().take_while(|b| **b == byte).count();
            if run == len {
                return Some(i);
            }
            i += run;
        } else {
            i += 1;
        }
    }
    None
}

/// The close of the span opened at `open` with `len` marker bytes of `c`: text that neither
/// starts nor ends with a space, and for `_` the edges of a word.
fn closer(line: &str, open: usize, len: usize, c: u8) -> Option<usize> {
    let bytes = line.as_bytes();
    let after = *bytes.get(open + len)?;
    if after.is_ascii_whitespace() || after == c {
        return None;
    }
    if c == b'_' {
        let before = line[..open].chars().next_back();
        if before.is_some_and(char::is_alphanumeric) {
            return None;
        }
    }
    let mut i = open + len;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == c {
            let run = bytes[i..].iter().take_while(|b| **b == c).count();
            let ends_text = i > open + len && !bytes[i - 1].is_ascii_whitespace();
            let word_end = c != b'_'
                || line[i + run..]
                    .chars()
                    .next()
                    .is_none_or(|n| !n.is_alphanumeric());
            if run >= len && ends_text && word_end {
                return Some(i);
            }
            i += run;
        } else {
            i += 1;
        }
    }
    None
}

/// Draws the Markdown in `edit` as marks, keeping its chips. `true` when the marks changed.
pub(crate) fn restyle(edit: &mut TextEdit) -> bool {
    let pills: Vec<Range<usize>> = edit
        .marks()
        .iter()
        .filter(|m| matches!(m.mark, Mark::Pill(_)))
        .map(|m| m.start..m.end)
        .collect();
    let mut marks: Vec<MarkRange> = edit
        .marks()
        .iter()
        .filter(|m| matches!(m.mark, Mark::Pill(_)))
        .cloned()
        .collect();
    let drawn = markdown_marks(&edit.text, &pills);
    let had_style = edit
        .marks()
        .iter()
        .filter(|m| !matches!(m.mark, Mark::Pill(_)))
        .cloned()
        .collect::<Vec<_>>();
    if had_style == drawn {
        return false;
    }
    marks.extend(drawn);
    edit.set_marks(marks);
    true
}

/// Takes the drawn Markdown off.
pub(crate) fn clear(edit: &mut TextEdit) -> bool {
    if edit.marks().iter().all(|m| matches!(m.mark, Mark::Pill(_))) {
        return false;
    }
    let pills: Vec<MarkRange> = edit
        .marks()
        .iter()
        .filter(|m| matches!(m.mark, Mark::Pill(_)))
        .cloned()
        .collect();
    edit.set_marks(pills);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans(text: &str) -> Vec<(String, Mark)> {
        markdown_marks(text, &[])
            .into_iter()
            .map(|m| (text[m.start..m.end].to_owned(), m.mark))
            .collect()
    }

    #[test]
    fn inline_formatting_is_marked_with_its_markers() {
        assert_eq!(
            spans("a **bold** and *it* and `code` and ~~gone~~"),
            [
                ("**bold**".to_owned(), Mark::Bold),
                ("*it*".to_owned(), Mark::Italic),
                ("`code`".to_owned(), Mark::Code),
                ("~~gone~~".to_owned(), Mark::Strike),
            ]
        );
    }

    #[test]
    fn nesting_and_plain_stars_behave() {
        let s = spans("**bold _and italic_**");
        assert!(s.contains(&("**bold _and italic_**".into(), Mark::Bold)));
        assert!(s.contains(&("_and italic_".into(), Mark::Italic)));
        assert!(spans("2 * 3 * 4").is_empty());
        assert!(spans("snake_case_name").is_empty());
        assert!(spans("**unclosed").is_empty());
    }

    #[test]
    fn a_fenced_block_is_code_and_its_inside_is_left_alone() {
        let s = spans("```rust\nlet a = **b**;\n```\nafter *x*");
        let kinds: Vec<_> = s.iter().map(|(_, m)| m.clone()).collect();
        assert_eq!(kinds[..3], [Mark::Code, Mark::Code, Mark::Code]);
        assert_eq!(s[3], ("*x*".to_owned(), Mark::Italic));
    }
}
