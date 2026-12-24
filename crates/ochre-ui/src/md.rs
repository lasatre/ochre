//! Markdown as T3 shows it: math typeset only when "Render math" is on (T3's default is off),
//! and Mermaid diagrams with T3's "Show code" / "Show diagram" toggle and "Expand diagram".
//!
//! The renderer always reads math, so with the setting off its delimiters are made literal
//! outside code before rendering: `$` as `\$`, `\(` and `\[` as the characters Markdown would
//! show for them. Ranges into the original (find highlights) are moved to match.

use std::borrow::Cow;
use std::collections::HashSet;

use crate::dialog::Dialog;
use ochre_i18n::t;
use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Markdown, MarkdownStyle};

use crate::app::AppState;

/// One change to the source: `len` bytes at `at` became `with`.
struct Change {
    at: usize,
    len: usize,
    with: &'static str,
}

/// The source with math made literal, and how to move positions into it.
pub(crate) struct Prepared<'a> {
    pub(crate) text: Cow<'a, str>,
    changes: Vec<Change>,
}

impl Prepared<'_> {
    /// Where an original byte position lands.
    pub(crate) fn map(&self, pos: usize) -> usize {
        let mut shift: isize = 0;
        for c in &self.changes {
            if c.at >= pos {
                break;
            }
            if pos < c.at + c.len {
                return (c.at as isize + shift) as usize;
            }
            shift += c.with.len() as isize - c.len as isize;
        }
        (pos as isize + shift) as usize
    }

    pub(crate) fn map_marks(
        &self,
        marks: Vec<(Vec<std::ops::Range<usize>>, rune_kit::Highlight)>,
    ) -> Vec<(Vec<std::ops::Range<usize>>, rune_kit::Highlight)> {
        if self.changes.is_empty() {
            return marks;
        }
        marks
            .into_iter()
            .map(|(ranges, h)| {
                (
                    ranges
                        .into_iter()
                        .map(|r| self.map(r.start)..self.map(r.end))
                        .collect(),
                    h,
                )
            })
            .collect()
    }
}

fn fence_of(line: &str) -> Option<(u8, usize)> {
    let t = line.trim_start_matches(' ');
    if line.len() - t.len() > 3 {
        return None;
    }
    let c = *t.as_bytes().first()?;
    if c != b'`' && c != b'~' {
        return None;
    }
    let n = t.bytes().take_while(|b| *b == c).count();
    (n >= 3).then_some((c, n))
}

fn escaped(s: &[u8], i: usize) -> bool {
    s[..i].iter().rev().take_while(|c| **c == b'\\').count() % 2 == 1
}

/// `src` as the renderer should read it: unchanged with math on.
pub(crate) fn prepare(src: &str, math: bool) -> Prepared<'_> {
    if math
        || !(src.contains('$')
            || src.contains("\\(")
            || src.contains("\\[")
            || src.contains("math")
            || src.contains("latex"))
    {
        return Prepared {
            text: Cow::Borrowed(src),
            changes: vec![],
        };
    }
    let bytes = src.as_bytes();
    let mut changes = vec![];
    let mut fence: Option<(u8, usize)> = None;
    let mut start = 0;
    for line in src.split_inclusive('\n') {
        let line_start = start;
        start += line.len();
        if let Some((c, n)) = fence {
            if let Some((c2, n2)) = fence_of(line)
                && c2 == c
                && n2 >= n
                && line.trim().bytes().all(|b| b == c)
            {
                fence = None;
            }
            continue;
        }
        if let Some(f) = fence_of(line) {
            fence = Some(f);
            // A math fence shows as code, as Markdown without math shows it.
            let t = line.trim_start_matches(' ');
            let info_at = line_start + (line.len() - t.len()) + f.1;
            let info = src[info_at..]
                .split(['\n', '\r', ' '])
                .next()
                .unwrap_or_default();
            if matches!(info, "math" | "latex") {
                changes.push(Change {
                    at: info_at,
                    len: info.len(),
                    with: "tex",
                });
            }
            continue;
        }
        // Inline code spans stay as typed.
        let mut i = line_start;
        let end = line_start + line.len();
        while i < end {
            let b = bytes[i];
            if b == b'`' {
                let n = bytes[i..end].iter().take_while(|c| **c == b'`').count();
                let closer = (i + n..end).find(|&j| {
                    bytes[j..end].iter().take_while(|c| **c == b'`').count() == n
                        && (j == 0 || bytes[j - 1] != b'`')
                });
                i = match closer {
                    Some(j) => j + n,
                    None => i + n,
                };
                continue;
            }
            if b == b'$' && !escaped(bytes, i) {
                changes.push(Change {
                    at: i,
                    len: 1,
                    with: "\\$",
                });
            } else if b == b'\\' && !escaped(bytes, i) && i + 1 < end {
                match bytes[i + 1] {
                    b'(' => changes.push(Change {
                        at: i,
                        len: 2,
                        with: "&#40;",
                    }),
                    b'[' => changes.push(Change {
                        at: i,
                        len: 2,
                        with: "&#91;",
                    }),
                    _ => {}
                }
                i += 2;
                continue;
            }
            i += 1;
        }
    }
    if changes.is_empty() {
        return Prepared {
            text: Cow::Borrowed(src),
            changes,
        };
    }
    let mut out = String::with_capacity(src.len() + changes.len() * 4);
    let mut at = 0;
    for c in &changes {
        out.push_str(&src[at..c.at]);
        out.push_str(c.with);
        at = c.at + c.len;
    }
    out.push_str(&src[at..]);
    Prepared {
        text: Cow::Owned(out),
        changes,
    }
}

/// T3's `blankCodexQuestionFences`: Codex ends a reply with `:::question_for_user{…}`, the
/// question and a closing `:::`. Those two lines become spaces, so every offset stays valid.
pub(crate) fn blank_question_fences(markdown: &str) -> Cow<'_, str> {
    const OPENER: &str = ":::question_for_user";
    let kept = Cow::Borrowed(markdown);
    let end = markdown
        .trim_end_matches(|c: char| matches!(c, ' ' | '\t'..='\r'))
        .len();
    let Some(closer) = end
        .checked_sub(4)
        .filter(|&c| markdown[c..].starts_with("\n:::"))
    else {
        return kept;
    };
    let Some(opener) = markdown[..closer]
        .rfind(OPENER)
        .filter(|&at| at == 0 || markdown.as_bytes()[at - 1] == b'\n')
    else {
        return kept;
    };
    let Some(opener_end) = markdown[opener..].find('\n').map(|i| opener + i) else {
        return kept;
    };
    // What may follow the name: `{recommend=1}`.
    let rest = markdown[opener + OPENER.len()..opener_end].trim_end_matches([' ', '\t', '\r']);
    let attributes = rest.is_empty()
        || rest
            .strip_prefix('{')
            .and_then(|r| r.strip_suffix('}'))
            .is_some_and(|inner| !inner.contains(['{', '}']));
    // Another container's line in between means the last `:::` does not close this block.
    if markdown[opener_end..].find("\n:::") != Some(closer - opener_end)
        || !attributes
        || inside_code_fence(&markdown[..opener])
    {
        return kept;
    }
    let mut out = String::with_capacity(markdown.len());
    out.push_str(&markdown[..opener]);
    out.extend(std::iter::repeat_n(' ', opener_end - opener));
    out.push_str(&markdown[opener_end..=closer]);
    out.push_str("   ");
    out.push_str(&markdown[end..]);
    Cow::Owned(out)
}

fn inside_code_fence(markdown: &str) -> bool {
    let mut open: Option<(char, usize)> = None;
    for line in markdown.lines() {
        let body = line.trim_start_matches(' ');
        if line.len() - body.len() > 3 {
            continue;
        }
        let Some(marker) = body.chars().next().filter(|c| matches!(c, '`' | '~')) else {
            continue;
        };
        let run = body.chars().take_while(|c| *c == marker).count();
        if run < 3 {
            continue;
        }
        let info = &body[run..];
        match open {
            None if marker == '~' || !info.contains('`') => open = Some((marker, run)),
            Some((m, len)) if m == marker && run >= len && info.trim().is_empty() => open = None,
            _ => {}
        }
    }
    open.is_some()
}

/// T3's controls on a diagram: "Show code" / "Show diagram" and "Expand diagram". `scope`
/// names the document (a message), so each diagram's toggle is its own.
pub(crate) fn with_diagrams(
    markdown: Markdown,
    state: &AppState,
    scope: &str,
    kit: &Kit,
) -> Markdown {
    with_fence_titles(markdown, "", state, scope, kit)
}

/// [`with_diagrams`] whose code blocks are headed by the file their fence names; `source` is the
/// Markdown being shown.
pub(crate) fn with_fence_titles(
    markdown: Markdown,
    source: &str,
    state: &AppState,
    scope: &str,
    kit: &Kit,
) -> Markdown {
    let titles = crate::code_block::fence_titles(source);
    let (small, mono, muted) = (kit.ty.small, kit.ty.mono, kit.c.text_muted);
    let shown_code: HashSet<usize> = state
        .diagram_code
        .iter()
        .filter_map(|k| k.strip_prefix(&format!("{scope}#"))?.parse().ok())
        .collect();
    let scope = scope.to_owned();
    // T3's `useOpenLink`: a link opens where "Open links in" says; Ctrl or ⌘ forces the system
    // browser.
    let root = state.workspace_root();
    let (look_root, look_fs) = (root.clone(), state.host_fs.clone());
    let (help_root, help_fs) = (root.clone(), state.host_fs.clone());
    let (code_root, code_fs) = (root.clone(), state.host_fs.clone());
    let (text_base, accent, muted_link) = (kit.c.text_base, kit.c.text_accent, kit.c.text_muted);
    let (chip_fill, chip_hover) = (kit.c.layer_02, kit.c.hover);
    let markdown = markdown
        .wrap_code(state.settings.appearance.typography.word_wrap)
        .link_style(move |url| {
            let paint = rune::LinkPaint::new();
            if url == crate::message_actions::LABEL_LINK {
                return Some((rune::Span::new(0, 0).color(muted_link), paint));
            }
            if url.starts_with(crate::message_actions::ATTACHMENT_LINK)
                || url.starts_with(crate::view::THREAD_CHIP)
                || crate::message_actions::thread_link_id(url).is_some()
            {
                let span = rune::Span::new(0, 0)
                    .color(accent)
                    .underline(accent.alpha(0.5));
                return Some((span, paint));
            }
            if url == crate::message_actions::SECRET_LINK {
                // The bubble has the file chip's own fill.
                let span = rune::Span::new(0, 0)
                    .color(text_base)
                    .bg(text_base.alpha(0.1 * text_base.a), 3.0);
                return Some((span, paint));
            }
            // T3's file link chip.
            let root = look_root.as_deref()?;
            crate::chat_links::resolve(&look_fs, root, url)?;
            Some((
                rune::Span::new(0, 0).color(text_base).bg(chip_fill, 3.0),
                paint.bg(chip_hover),
            ))
        })
        .link_help(move |url| {
            if url == crate::message_actions::SECRET_LINK {
                return Some(crate::pasted_keys::privacy_note());
            }
            let target = crate::chat_links::resolve(&help_fs, help_root.as_deref()?, url)?;
            Some(target.path.display().to_string())
        })
        .code_link(accent, move |code| {
            let text = code.trim();
            let pathlike = !text.is_empty()
                && !text.contains(char::is_whitespace)
                && (text.contains(['/', '\\'])
                    || text.rsplit_once('.').is_some_and(|(_, e)| {
                        (1..=6).contains(&e.len()) && e.chars().all(|c| c.is_ascii_alphanumeric())
                    }));
            (pathlike
                && crate::chat_links::resolve(&code_fs, code_root.as_deref()?, text).is_some())
            .then(|| text.to_owned())
        })
        .on_link_secondary(
            |state: &mut AppState, url: &str, press, tx: &mut rune::Tx| {
                if let Some(target) = state.file_link(url) {
                    state.file_link_menu(target, press, tx);
                } else if is_web(url) {
                    state.web_link_menu(url.to_owned(), press, tx);
                }
            },
        )
        .link_menu(false)
        .on_link_tx(|state: &mut AppState, url: &str, tx: &mut rune::Tx| {
            let mods = tx.mods();
            state.open_chat_link(url, mods.cmd || mods.ctrl, tx);
        })
        // A thread chip's hover card.
        .on_link_hover(
            |state: &mut AppState, url: Option<&str>, rect, _: &mut Tx| {
                let next = url
                    .and_then(|u| u.strip_prefix(crate::view::THREAD_CHIP))
                    .zip(rect)
                    .map(|(id, rect)| (ochre_core::ThreadId::from(id), rect));
                if state.chip_hover != next {
                    state.chip_hover = next;
                }
            },
        );
    let wraps = state.chat.wrap_override.clone();
    let default_wrap = state.settings.appearance.typography.word_wrap;
    let wrap_scope = scope.clone();
    let frame_scope = scope.clone();
    let can_run = state.selected.is_some();
    let copied = state.chat.copied.clone();
    let kit_for_code = kit.clone();
    let markdown = markdown
        .style(
            MarkdownStyle::from_kit(kit)
                .code_block(kit.c.layer_01.alpha(0.0), kit.c.border_muted.alpha(0.0)),
        )
        .code_wrap(move |index, _| {
            wraps
                .get(&format!("{wrap_scope}#{index}"))
                .copied()
                .unwrap_or(default_wrap)
        })
        .code_frame(move |card, frame| {
            let title = crate::code_block::title_of(&titles, frame.index, frame.source);
            crate::code_block::frame(
                card,
                frame,
                &frame_scope,
                can_run,
                copied.as_deref(),
                title,
                &kit_for_code,
            )
        });
    markdown.diagram_frame(move |diagram, frame| {
        let key = format!("{scope}#{}", frame.index);
        let code = shown_code.contains(&frame.index);
        let source = frame.source.to_owned();
        let toggle_key = key.clone();
        let label = if code {
            t!("Show diagram")
        } else {
            t!("Show code")
        };
        let mut bar = row().w_full().gap(4.0).justify_end().child(
            text(label.clone())
                .key(format!("diagram-toggle-{key}"))
                .role("button")
                .label(label)
                .focusable(true)
                .font(small)
                .color(muted)
                .on_press(move |state: &mut AppState| {
                    if !state.diagram_code.remove(&toggle_key) {
                        state.diagram_code.insert(toggle_key.clone());
                    }
                }),
        );
        if !code && !frame.open {
            let expand = source.clone();
            bar = bar.child(
                text(t!("Expand diagram"))
                    .key(format!("diagram-expand-{key}"))
                    .role("button")
                    .label(t!("Expand diagram"))
                    .focusable(true)
                    .font(small)
                    .color(muted)
                    .pl(10.0)
                    .on_press(move |state: &mut AppState| {
                        state.diagram_expanded = Some(expand.clone());
                    }),
            );
        }
        let body = if code {
            text(source.clone())
                .font(mono)
                .selectable(true)
                .wrap()
                .padding(12.0)
                .w_full()
        } else {
            diagram
        };
        col().w_full().gap(4.0).child(bar).child(body)
    })
}

fn is_web(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// The expanded diagram (T3's lightbox).
pub(crate) fn expanded_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(src) = &state.diagram_expanded else {
        return;
    };
    let style = MarkdownStyle::from_kit(kit);
    let body = match rune_kit::mermaid::try_render(src, &style) {
        Ok(el) => el,
        Err(e) => text(t!(
            "Unable to render diagram: {message}",
            message = e.to_string()
        ))
        .font(kit.ty.small)
        .color(kit.c.danger.fg)
        .wrap(),
    };
    Dialog::new("diagram-expanded", t!("Mermaid diagram"))
        .width(1100.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.diagram_expanded = None)
        .child(
            col().w_full().padding(16.0).gap(12.0).child(body).child(
                row().w_full().justify_end().child(
                    Button::new(t!("Close"))
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Outline)
                        .on_press_tx(|state: &mut AppState, _tx: &mut Tx| {
                            state.diagram_expanded = None;
                        })
                        .build(kit),
                ),
            ),
        )
        .build(kit, overlays);
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_codex_question_block_loses_its_delimiters_only() {
        use super::blank_question_fences as blank;
        let opener = ":::question_for_user{recommend=1}";
        let question = "### How often?\n\n1. **Weekly**";
        let spaces = " ".repeat(opener.len());
        assert_eq!(
            blank(&format!("{opener}\n\n{question}\n\n:::")),
            format!("{spaces}\n\n{question}\n\n   ")
        );
        assert_eq!(
            blank(&format!("Weekly.\n{opener}\r\n{question}\n:::\n\n")),
            format!(
                "Weekly.\n{}\n{question}\n   \n\n",
                " ".repeat(opener.len() + 1)
            )
        );
        for kept in [
            format!("{opener}\n\n{question}"),
            format!("{opener}\n\n{question}\n\n:::\n\nLet me know."),
            format!("{question}\n\n:::"),
            format!("Write {opener}\n\n{question}\n\n:::"),
            format!("{opener} now\n\n{question}\n\n:::"),
            format!(":::question_for_users\n\n{question}\n\n:::"),
            format!("{opener}\n\n{question}\n\n:::\n\n:::note\n\nMore.\n\n:::"),
            format!("```md\n{opener}\n\n{question}\n\n:::"),
            format!("{opener}\n\n{question}\n\n::::"),
            ":::".to_owned(),
            String::new(),
        ] {
            assert_eq!(blank(&kept), kept);
        }
    }

    use super::*;

    #[test]
    fn math_off_keeps_code_and_moves_ranges() {
        let src = "costs $5 and `$x$` then \\(y\\)\n```math\nx^2\n```\n$$z$$";
        let p = prepare(src, false);
        assert_eq!(
            p.text,
            "costs \\$5 and `$x$` then &#40;y\\)\n```tex\nx^2\n```\n\\$\\$z\\$\\$"
        );
        // "and" after the escaped dollar moves one byte.
        let and = src.find("and").unwrap_or_default();
        assert_eq!(&p.text[p.map(and)..p.map(and) + 3], "and");
        assert_eq!(prepare(src, true).text, src);
        let plain = "no math here";
        assert!(matches!(prepare(plain, false).text, Cow::Borrowed(_)));
    }
}
