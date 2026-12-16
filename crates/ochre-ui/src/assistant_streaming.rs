//! T3's paragraph streaming (`orchestration-v2/assistantStreaming.ts`): of the text an agent is
//! still writing, only whole Markdown blocks show. A block ends at a blank line, a closing code
//! fence, or where the next list item or top-level heading starts; a section title waits for the
//! content that follows it, and a code fence stays hidden until it closes.

struct Fence {
    marker: String,
    indent: usize,
    /// A fence opened on a list item line ends with the item, at a line indented less than this.
    min_indent: usize,
}

struct Scan {
    /// Start of the partial line; every line before it was scanned.
    line_start: usize,
    open_fence: Option<Fence>,
    boundary: Option<usize>,
    title_awaiting_content: bool,
}

fn is_blank(line: &str) -> bool {
    line.chars().all(|c| c == ' ' || c == '\t')
}

/// Skips spaces and tabs from byte `i`, counting columns with CommonMark's 4-column tab stops.
fn skip_indent(line: &str, mut i: usize, mut col: usize) -> (usize, usize) {
    for byte in line.as_bytes()[i..].iter() {
        match byte {
            b' ' => col += 1,
            b'\t' => col += 4 - (col % 4),
            _ => break,
        }
        i += 1;
    }
    (i, col)
}

fn leading_indent(line: &str) -> usize {
    skip_indent(line, 0, 0).1
}

/// A fence line: its indentation, and the run of backticks (with no backtick after it) or
/// tildes.
fn fence_match(line: &str) -> Option<(&str, &str)> {
    let rest = line.trim_start_matches([' ', '\t']);
    let prefix = &line[..line.len() - rest.len()];
    let first = rest.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let run = rest.chars().take_while(|c| *c == first).count();
    if run < 3 {
        return None;
    }
    if first == '`' && rest[run..].contains('`') {
        return None;
    }
    Some((prefix, &rest[..run]))
}

/// A list marker at byte `i`: its length.
fn list_marker_at(line: &str, i: usize) -> Option<usize> {
    let rest = &line[i..];
    let first = rest.chars().next()?;
    if matches!(first, '-' | '*' | '+') {
        return Some(1);
    }
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    (1..=9).contains(&digits).then_some(())?;
    matches!(rest[digits..].chars().next(), Some('.' | ')')).then_some(digits + 1)
}

/// A fence opened after list markers ("- ```", "1. - ~~~"): its marker and content column.
fn list_item_fence(line: &str) -> Option<(String, usize)> {
    let (mut i, mut col) = skip_indent(line, 0, 0);
    let mut matched = false;
    while let Some(len) = list_marker_at(line, i) {
        let after = col + len;
        (i, col) = skip_indent(line, i + len, after);
        if col == after || col - after > 4 {
            return None;
        }
        matched = true;
    }
    if !matched {
        return None;
    }
    fence_match(&line[i..]).map(|(_, marker)| (marker.to_owned(), col))
}

/// A list item start: indentation, a marker, then a space or tab.
fn is_list_item_start(line: &str) -> bool {
    let (i, _) = skip_indent(line, 0, 0);
    list_marker_at(line, i)
        .is_some_and(|len| matches!(line[i + len..].chars().next(), Some(' ' | '\t')))
}

/// The same on a partial line: the marker, a space or tab, and some text after it.
fn is_partial_list_item_start(line: &str) -> bool {
    let (i, _) = skip_indent(line, 0, 0);
    let Some(len) = list_marker_at(line, i) else {
        return false;
    };
    let rest = &line[i + len..];
    let Some(rest) = rest.strip_prefix([' ', '\t']) else {
        return false;
    };
    rest.trim_start_matches([' ', '\t', '\r'])
        .chars()
        .next()
        .is_some()
}

fn is_top_level_heading(line: &str) -> bool {
    let hashes = line.chars().take_while(|c| *c == '#').count();
    (1..=6).contains(&hashes) && matches!(line[hashes..].chars().next(), None | Some(' ' | '\t'))
}

/// A heading, or a line that is only bold text (with an optional colon).
fn is_section_title(line: &str) -> bool {
    let spaces = line.chars().take_while(|c| *c == ' ').count();
    if spaces > 3 {
        return false;
    }
    let body = &line[spaces..];
    let hashes = body.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes) && matches!(body[hashes..].chars().next(), None | Some(' ' | '\t'))
    {
        return true;
    }
    let Some(inner) = body.strip_prefix("**") else {
        return false;
    };
    let inner = inner
        .strip_suffix("**:")
        .or_else(|| inner.strip_suffix("**"));
    inner.is_some_and(|inner| !inner.is_empty() && !inner.contains("**") && !inner.ends_with('*'))
}

fn scan(text: &str) -> Scan {
    let bytes = text.as_bytes();
    let mut s = Scan {
        line_start: 0,
        open_fence: None,
        boundary: None,
        title_awaiting_content: false,
    };
    let mut from = 0;
    while let Some(offset) = bytes[from..]
        .iter()
        .position(|b| *b == b'\n' || *b == b'\r')
    {
        let at = from + offset;
        let end = if bytes[at] == b'\r' && bytes.get(at + 1) == Some(&b'\n') {
            at + 1
        } else {
            at
        };
        let line = text[s.line_start..at].trim_end_matches([' ', '\t', '\r']);
        if let Some(fence) = &s.open_fence
            && fence.min_indent > 0
            && !line.is_empty()
            && leading_indent(line) < fence.min_indent
        {
            s.open_fence = None;
        }
        if s.open_fence.is_none()
            && s.line_start > 0
            && !s.title_awaiting_content
            && is_list_item_start(line)
        {
            s.boundary = Some(s.line_start);
        }
        let fence = fence_match(line);
        let list_fence = if s.open_fence.is_none() && fence.is_none() {
            list_item_fence(line)
        } else {
            None
        };
        if let Some((prefix, marker)) = fence {
            let indent = leading_indent(prefix);
            match &s.open_fence {
                None => {
                    s.open_fence = Some(Fence {
                        marker: marker.to_owned(),
                        indent,
                        min_indent: 0,
                    });
                    s.title_awaiting_content = false;
                }
                Some(open)
                    if marker.chars().next() == open.marker.chars().next()
                        && marker.len() >= open.marker.len()
                        && indent <= open.indent + 3
                        && line.len() == prefix.len() + marker.len() =>
                {
                    // A closing fence carries no info string.
                    s.open_fence = None;
                    s.boundary = Some(end + 1);
                }
                Some(_) => {}
            }
        } else if let Some((marker, indent)) = list_fence {
            s.open_fence = Some(Fence {
                marker,
                indent,
                min_indent: indent,
            });
            s.title_awaiting_content = false;
        } else if s.open_fence.is_none() && is_blank(line) && s.line_start > 0 {
            if !s.title_awaiting_content {
                s.boundary = Some(end + 1);
            }
        } else if s.open_fence.is_none() {
            if s.line_start > 0 && !s.title_awaiting_content && is_top_level_heading(line) {
                s.boundary = Some(s.line_start);
            }
            s.title_awaiting_content = is_section_title(line);
        }
        s.line_start = end + 1;
        from = s.line_start;
    }
    s
}

/// How much of `text`, still being written, is ready to show: up to the last block boundary.
/// T3 also lets a list item that has started on a partial line close the block before it.
pub fn ready_len(text: &str) -> usize {
    let s = scan(text);
    if s.open_fence.is_none()
        && s.line_start > 0
        && !s.title_awaiting_content
        && is_partial_list_item_start(&text[s.line_start..])
    {
        return s.line_start;
    }
    s.boundary.unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::ready_len;

    fn ready(text: &str) -> &str {
        &text[..ready_len(text)]
    }

    #[test]
    fn a_paragraph_shows_once_its_blank_line_arrives() {
        assert_eq!(ready("First para"), "");
        assert_eq!(ready("First para\n"), "");
        assert_eq!(ready("First para\n\nSecond"), "First para\n\n");
    }

    #[test]
    fn a_code_block_shows_when_it_closes() {
        assert_eq!(ready("Intro\n\n```rust\nfn a() {}\n"), "Intro\n\n");
        assert_eq!(
            ready("Intro\n\n```rust\nfn a() {}\n\n```\nafter"),
            "Intro\n\n```rust\nfn a() {}\n\n```\n"
        );
    }

    #[test]
    fn a_section_title_waits_for_its_content() {
        assert_eq!(ready("Intro\n\n## Title\n\nBody"), "Intro\n\n");
        assert_eq!(ready("## Title\n\nBody\n\nNext"), "## Title\n\nBody\n\n");
    }

    #[test]
    fn list_items_close_the_block_before_them() {
        assert_eq!(ready("Steps:\n- one\n- two"), "Steps:\n- one\n");
        assert_eq!(ready("Steps:\n- one\n- tw"), "Steps:\n- one\n");
        assert_eq!(ready("Steps:\n- one\n-"), "Steps:\n");
    }
}
