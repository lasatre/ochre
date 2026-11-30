//! T3's file comments between an editable file's lines (`FilePreviewPanel.tsx`: the editor's
//! `lineAnnotations`, remapped as the file is edited). Rune's text field can't open a gap
//! between its lines, so a file with comments is edited as parts: one field per run of lines
//! ending at a commented line, with the comment cards between them. The parts join back into
//! the one text the editor saves; arrows, Backspace and Delete cross the joins.

use rune::{Drag, El, Key, KeyEvent, LineFill, Phase, ScrollSpec, TextEdit, Tx, col, row};
use rune_kit::Kit;

use crate::app::AppState;
use crate::review::ReviewComment;
use crate::review_ui::{DraftTarget, ReviewDraft};

/// An editable file split at its commented lines.
pub(crate) struct Parts {
    pub(crate) edits: Vec<TextEdit>,
    /// How many leading parts end at a commented line; a last part after them holds the rest.
    pub(crate) anchored: usize,
}

fn line_count(text: &str) -> usize {
    text.split('\n').count()
}

impl Parts {
    /// Splits `text` after each of `anchors` (1-based lines, ascending).
    pub(crate) fn split(text: &str, anchors: &[usize]) -> Parts {
        let lines: Vec<&str> = text.split('\n').collect();
        let mut edits = Vec::new();
        let mut at = 0;
        for &a in anchors {
            let mut e = TextEdit::default();
            e.replace_text(lines[at..a].join("\n"));
            e.set_caret(0);
            edits.push(e);
            at = a;
        }
        let anchored = edits.len();
        if at < lines.len() {
            let mut e = TextEdit::default();
            e.replace_text(lines[at..].join("\n"));
            e.set_caret(0);
            edits.push(e);
        }
        Parts { edits, anchored }
    }

    /// The commented lines the anchored parts end at.
    pub(crate) fn anchors(&self) -> Vec<usize> {
        let mut out = Vec::new();
        let mut total = 0;
        for e in &self.edits[..self.anchored] {
            total += line_count(&e.text);
            out.push(total);
        }
        out
    }

    pub(crate) fn joined(&self) -> String {
        self.edits
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The first line of part `k`.
    fn first_line(&self, k: usize) -> usize {
        1 + self.edits[..k]
            .iter()
            .map(|e| line_count(&e.text))
            .sum::<usize>()
    }
}

/// Where a line of `old` lands in `new`: unchanged before the edit, moved by the edit after
/// it, inside the edit held at its first line.
fn map_line(old: &[&str], new: &[&str], line: usize) -> usize {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let room = old.len().min(new.len()) - prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(room)
        .take_while(|(a, b)| a == b)
        .count();
    if line <= prefix {
        line
    } else if line > old.len() - suffix {
        line + new.len() - old.len()
    } else {
        (prefix + 1).min(new.len())
    }
}

impl AppState {
    /// The lines a file's comments and its open draft end at, ascending, within `total`.
    fn comment_anchors(&self, path: &str, total: usize) -> Vec<usize> {
        let mut anchors: Vec<usize> = self
            .composer_reviews()
            .iter()
            .filter(|c| c.section_title == "File comment" && c.file_path == path)
            .map(|c| c.file_lines().1)
            .collect();
        if let Some(ReviewDraft {
            target:
                DraftTarget::File {
                    path: p,
                    anchor,
                    focus,
                },
            ..
        }) = &self.review_draft
            && p == path
        {
            anchors.push((*anchor).max(*focus));
        }
        anchors.retain(|&a| a >= 1 && a <= total);
        anchors.sort_unstable();
        anchors.dedup();
        anchors
    }

    /// Splits each open editor at its comments (or joins it when they go). Runs each frame
    /// from `poll`; true when a split changed.
    pub(crate) fn sync_file_parts(&mut self) -> bool {
        let wanted: Vec<(String, Vec<usize>)> = self
            .files
            .views
            .iter()
            .filter_map(|(path, view)| {
                let edit = view.editor.as_ref()?;
                Some((
                    path.clone(),
                    self.comment_anchors(path, line_count(&edit.text)),
                ))
            })
            .collect();
        let mut changed = false;
        for (path, anchors) in wanted {
            let Some(view) = self.files.views.get_mut(&path) else {
                continue;
            };
            let current = view.parts.as_ref().map(Parts::anchors).unwrap_or_default();
            if current == anchors {
                continue;
            }
            let text = match &view.parts {
                Some(parts) => parts.joined(),
                None => view
                    .editor
                    .as_ref()
                    .map(|e| e.text.clone())
                    .unwrap_or_default(),
            };
            view.parts = (!anchors.is_empty()).then(|| Parts::split(&text, &anchors));
            changed = true;
        }
        changed
    }

    /// After the parts changed: the editor takes their text, and each comment and the draft
    /// move with their lines (T3's `remapFileCommentAnnotations`), their records rebuilt from
    /// the new text. `index` maps an old anchor's index to its part now.
    fn parts_changed(&mut self, path: &str, index: impl Fn(usize) -> usize) {
        let Some(old_text) = self
            .files
            .views
            .get(path)
            .and_then(|v| v.editor.as_ref())
            .map(|e| e.text.clone())
        else {
            return;
        };
        let old_anchors = self.comment_anchors(path, line_count(&old_text));
        let Some(view) = self.files.views.get_mut(path) else {
            return;
        };
        let (Some(parts), Some(editor)) = (&view.parts, &mut view.editor) else {
            return;
        };
        let new_text = parts.joined();
        let new_anchors = parts.anchors();
        editor.replace_text(new_text.clone());
        let (old, new): (Vec<&str>, Vec<&str>) = (
            old_text.split('\n').collect(),
            new_text.split('\n').collect(),
        );
        let end_of = |e: usize| {
            old_anchors
                .iter()
                .position(|&a| a == e)
                .and_then(|j| new_anchors.get(index(j)).copied())
                .unwrap_or_else(|| map_line(&old, &new, e))
        };
        let moved: Vec<(std::ops::Range<usize>, ReviewComment)> = self
            .composer
            .pills()
            .filter_map(|(range, id)| {
                let c = ReviewComment::parse(id)?;
                (c.section_title == "File comment" && c.file_path == path).then_some((range, c))
            })
            .collect();
        for (range, c) in moved.into_iter().rev() {
            let (s, e) = c.file_lines();
            let e2 = end_of(e);
            let s2 = map_line(&old, &new, s).clamp(1, e2);
            let id = c.context_id.trim_start_matches("review-comment_");
            let next = ReviewComment::for_file(id, path, s2, e2, &c.text, &new_text);
            if next != c {
                self.composer
                    .replace_with_pill(range, next.element(), &next.label());
            }
        }
        if let Some(ReviewDraft {
            target:
                DraftTarget::File {
                    path: p,
                    anchor,
                    focus,
                },
            ..
        }) = &mut self.review_draft
            && p == path
        {
            let end = (*anchor).max(*focus);
            let (a, f) = (end_of(end), map_line(&old, &new, (*anchor).min(*focus)));
            (*anchor, *focus) = (f.min(a), a);
        }
        self.composer_changed();
        self.file_edited(path);
    }

    /// Typing in a part.
    pub(crate) fn part_edited(&mut self, path: &str) {
        self.parts_changed(path, |j| j);
    }

    /// Arrows, Backspace and Delete at a part's edge cross into the next part.
    fn part_key(&mut self, path: &str, k: usize, event: &KeyEvent, tx: &mut Tx) -> bool {
        let plain = !(event.mods.shift || event.mods.ctrl || event.mods.cmd || event.mods.alt);
        let Some(parts) = self
            .files
            .views
            .get_mut(path)
            .and_then(|v| v.parts.as_mut())
        else {
            return false;
        };
        let count = parts.edits.len();
        let e = &parts.edits[k];
        let (a, b) = e.range();
        let caret = e.focus;
        let line_start = e.text[..caret].rfind('\n').map_or(0, |i| i + 1);
        let column = caret - line_start;
        match event.key {
            Key::Up if plain && k > 0 && !e.text[..caret].contains('\n') => {
                let prev = &mut parts.edits[k - 1];
                let start = prev.text.rfind('\n').map_or(0, |i| i + 1);
                let to = (start + column).min(prev.text.len());
                prev.set_caret(to);
                tx.focus(part_key_name(path, k - 1), false);
                true
            }
            Key::Down if plain && k + 1 < count && !e.text[caret..].contains('\n') => {
                let next = &mut parts.edits[k + 1];
                let end = next.text.find('\n').unwrap_or(next.text.len());
                next.set_caret(column.min(end));
                tx.focus(part_key_name(path, k + 1), false);
                true
            }
            Key::Backspace if a == b && caret == 0 && k > 0 => {
                self.merge_parts(path, k - 1, tx);
                true
            }
            Key::Delete if a == b && caret == e.text.len() && k + 1 < count => {
                self.merge_parts(path, k, tx);
                true
            }
            _ => false,
        }
    }

    /// Joins part `a`'s last line with the next part's first, as deleting that line break
    /// does: the comment on part `a`'s last line stays on the joined line.
    fn merge_parts(&mut self, path: &str, a: usize, tx: &mut Tx) {
        let Some(parts) = self
            .files
            .views
            .get_mut(path)
            .and_then(|v| v.parts.as_mut())
        else {
            return;
        };
        let next = std::mem::take(&mut parts.edits[a + 1].text);
        let (first, rest) = next
            .split_once('\n')
            .map_or((next.as_str(), None), |(f, r)| (f, Some(r)));
        let caret = parts.edits[a].text.len();
        let joined = format!("{}{first}", parts.edits[a].text);
        parts.edits[a].replace_text(joined);
        parts.edits[a].set_caret(caret);
        let removed = match rest {
            Some(rest) => {
                parts.edits[a + 1].replace_text(rest.to_owned());
                parts.edits[a + 1].set_caret(0);
                false
            }
            None => {
                parts.edits.remove(a + 1);
                if a + 1 < parts.anchored {
                    parts.anchored -= 1;
                }
                true
            }
        };
        tx.focus(part_key_name(path, a), false);
        self.parts_changed(path, move |j| if removed && j > a { j - 1 } else { j });
    }

    /// A drag down a file's line numbers selects lines; letting go opens the draft on them
    /// (T3's `onLineSelectionEnd`). Off while a draft is open, as T3's line selection is.
    pub(crate) fn line_drag(
        &mut self,
        path: &str,
        line: usize,
        drag: &Drag,
        line_h: f32,
        tx: &mut Tx,
    ) {
        if self.file_draft_open(path) {
            return;
        }
        let total = self
            .files
            .views
            .get(path)
            .and_then(|v| v.editor.as_ref().map(|e| line_count(&e.text)))
            .unwrap_or(usize::MAX);
        match drag.phase {
            Phase::Down => self.file_line_drag = Some((path.to_owned(), line, line)),
            Phase::Move => {
                if let Some((p, anchor, focus)) = &mut self.file_line_drag
                    && p == path
                {
                    let moved = (drag.dy / line_h).round() as isize;
                    *focus = (*anchor as isize + moved).clamp(1, total as isize) as usize;
                }
            }
            Phase::Up => {
                if let Some((p, anchor, focus)) = self.file_line_drag.take()
                    && !drag.cancelled()
                {
                    self.open_file_draft(&p, anchor, focus, tx);
                }
            }
        }
    }

    pub(crate) fn file_draft_open(&self, path: &str) -> bool {
        matches!(
            &self.review_draft,
            Some(ReviewDraft { target: DraftTarget::File { path: p, .. }, .. }) if p == path
        )
    }

    pub(crate) fn open_file_draft(&mut self, path: &str, anchor: usize, focus: usize, tx: &mut Tx) {
        self.review_draft = Some(ReviewDraft {
            target: DraftTarget::File {
                path: path.to_owned(),
                anchor,
                focus,
            },
            edit: TextEdit::default(),
        });
        tx.focus_when_shown(crate::review_ui::INPUT, false);
    }
}

fn part_key_name(path: &str, k: usize) -> String {
    format!("file-editor-{path}-{k}")
}

/// The lines a draft or a drag covers, for marking.
pub(crate) fn marked_lines(state: &AppState, path: &str) -> Option<(usize, usize)> {
    if let Some((p, a, f)) = &state.file_line_drag
        && p == path
    {
        return Some(((*a).min(*f), (*a).max(*f)));
    }
    match &state.review_draft {
        Some(ReviewDraft {
            target:
                DraftTarget::File {
                    path: p,
                    anchor,
                    focus,
                },
            ..
        }) if p == path => Some(((*anchor).min(*focus), (*anchor).max(*focus))),
        _ => None,
    }
}

/// Line fills over the marked lines of a field showing lines `first..`.
pub(crate) fn mark_fills(
    state: &AppState,
    path: &str,
    text: &str,
    first: usize,
    kit: &Kit,
) -> Vec<LineFill> {
    let Some((a, b)) = marked_lines(state, path) else {
        return Vec::new();
    };
    let mut fills = Vec::new();
    let mut at = 0;
    for (i, line) in text.split('\n').enumerate() {
        let n = first + i;
        if (a..=b).contains(&n) {
            fills.push(
                LineFill::new(at, at + line.len().max(1).min(text.len() - at))
                    .bg(kit.c.text_accent.alpha(0.12))
                    .radius(0.0),
            );
        }
        at += line.len() + 1;
    }
    fills
}

/// The parts with their numbers, each commented line's cards after its part.
pub(crate) fn parts_view(
    state: &AppState,
    path: &str,
    parts: &Parts,
    wrap: bool,
    reveal: Option<usize>,
    kit: &Kit,
    number: impl Fn(usize, bool) -> El,
) -> El {
    let mono = kit.ty.mono;
    let full = parts.joined();
    let highlights = rune_kit::syntax::highlight(crate::files::language(path), &full);
    let theme = rune_kit::syntax::SyntaxTheme::from_kit(kit);
    let total = line_count(&full);
    let digits = total.to_string().len().max(3) as f32;
    let anchors = parts.anchors();
    let mut body = col().w_full().py(8.0);
    let mut offset = 0;
    for (k, edit) in parts.edits.iter().enumerate() {
        let first = parts.first_line(k);
        let lines = line_count(&edit.text);
        let mut numbers = col().w(digits * 8.0 + 16.0).items_end();
        for n in first..first + lines {
            numbers = numbers.child(number(n, reveal == Some(n)));
        }
        let end = offset + edit.text.len();
        let local: Vec<_> = highlights
            .iter()
            .filter(|(r, _)| r.start < end && r.end > offset)
            .map(|(r, p)| (r.start.max(offset) - offset..r.end.min(end) - offset, *p))
            .collect();
        let (p_edit, p_change, p_key, p_submit) = (
            path.to_owned(),
            path.to_owned(),
            path.to_owned(),
            path.to_owned(),
        );
        let mut field = rune::text_input(edit, mono)
            .key(part_key_name(path, k))
            .label(format!("Edit {path}"))
            .focusable(true)
            .color(kit.c.text_base)
            .spans(theme.spans(&local, 0))
            .line_fills(mark_fills(state, path, &edit.text, first, kit))
            .grow(1.0)
            .min_w(0.0)
            .on_edit(move |state: &mut AppState| {
                &mut state
                    .files
                    .views
                    .get_mut(&p_edit)
                    .and_then(|v| v.parts.as_mut())
                    .expect("open parts")
                    .edits[k]
            })
            .on_input_change(move |state: &mut AppState, _tx: &mut Tx| state.part_edited(&p_change))
            .on_input_key(move |state: &mut AppState, event: &KeyEvent, tx: &mut Tx| {
                state.part_key(&p_key, k, event, tx)
            })
            .on_submit(move |state: &mut AppState, _tx: &mut Tx| {
                if let Some(e) = state
                    .files
                    .views
                    .get_mut(&p_submit)
                    .and_then(|v| v.parts.as_mut())
                    .and_then(|p| p.edits.get_mut(k))
                {
                    e.insert("\n");
                }
                state.part_edited(&p_submit);
            });
        if !wrap {
            field = field.nowrap();
        }
        body = body.child(row().w_full().child(numbers).child(field));
        if let Some(&line) = anchors.get(k) {
            body = body.children(crate::review_ui::file_line_cards(state, path, line, kit));
        }
        offset = end + 1;
    }
    let viewport = col()
        .key(format!("file-edit-{path}"))
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::default());
    let viewport = if wrap { viewport } else { viewport.scroll_xy() };
    viewport.child(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_split_at_comments_and_join_back() {
        let text = "a\nb\nc\nd";
        let parts = Parts::split(text, &[2, 4]);
        assert_eq!(parts.edits.len(), 2);
        assert_eq!(parts.anchored, 2);
        assert_eq!(parts.edits[0].text, "a\nb");
        assert_eq!(parts.anchors(), vec![2, 4]);
        assert_eq!(parts.joined(), text);
        let parts = Parts::split(text, &[1]);
        assert_eq!(parts.edits.len(), 2);
        assert_eq!(parts.edits[1].text, "b\nc\nd");
        assert_eq!(parts.first_line(1), 2);
    }

    #[test]
    fn lines_move_with_edits() {
        let old = ["a", "b", "c", "d"];
        let new = ["a", "x", "y", "b", "c", "d"];
        assert_eq!(map_line(&old, &new, 1), 1);
        assert_eq!(map_line(&old, &new, 2), 4);
        assert_eq!(map_line(&old, &new, 4), 6);
        let new = ["a", "c", "d"];
        assert_eq!(map_line(&old, &new, 3), 2);
        assert_eq!(map_line(&old, &new, 2), 2);
    }
}
