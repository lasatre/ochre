//! T3's file comments between an editable file's lines (`FilePreviewPanel.tsx`: the editor's
//! `lineAnnotations`, remapped as the file is edited).
//!
//! Rune's text field can't open a gap between its lines, so the file stays one field (one
//! selection, one undo history) and a commented line ends in a zero-width "gap" chip whose
//! inline image is as tall as the line's cards: that line grows to make room. The chip is a
//! mark, so it moves with edits, and it tells each comment where its line went. Behind the
//! field, a gutter lays each line out again, invisibly and at the field's width, so the line
//! numbers sit beside wrapped lines and the cards can be placed over the gaps above the field.

use ochre_i18n::t;
use rune::{
    Color, Drag, El, InlineImage, Key, KeyEvent, LineFill, Mark, MarkRange, Phase, Pixels,
    ScrollSpec, TextEdit, Tx, col, el, row, text,
};
use rune_kit::Kit;

use crate::app::AppState;
use crate::files::FileView;
use crate::review::ReviewComment;
use crate::review_ui::{DraftTarget, ReviewDraft};

/// The gap chip's label: a word joiner, which draws nothing.
const GAP: &str = "\u{2060}";
const GAP_ID: &str = "gap:";
/// The open draft's id in a gap chip.
const DRAFT_ID: &str = "draft";

pub(crate) fn is_gap(id: &str) -> bool {
    id.starts_with(GAP_ID)
}

/// The gap chips in `edit`: their byte ranges and the comment ids they hold room for.
fn gaps(edit: &TextEdit) -> Vec<(std::ops::Range<usize>, Vec<String>)> {
    edit.pills()
        .filter_map(|(range, id)| {
            let ids = id.strip_prefix(GAP_ID)?;
            Some((range, ids.split(',').map(str::to_owned).collect()))
        })
        .collect()
}

/// The 1-based line byte `at` of `text` is on.
fn line_at(text: &str, at: usize) -> usize {
    1 + text[..at].bytes().filter(|&b| b == b'\n').count()
}

/// The file's text: `edit` without its gap chips.
pub(crate) fn plain(edit: &TextEdit) -> String {
    let mut out = String::with_capacity(edit.text.len());
    let mut at = 0;
    for (range, _) in gaps(edit) {
        out.push_str(&edit.text[at..range.start]);
        at = range.end;
    }
    out.push_str(&edit.text[at..]);
    out
}

/// Puts a gap chip at the end of each of `wanted`'s lines (line, ids) and none elsewhere,
/// keeping the caret where it was in the file's text. It changes no undo history: the chips
/// are layout, not the user's edit.
fn set_gaps(edit: &mut TextEdit, wanted: &[(usize, String)]) {
    let old = gaps(edit);
    let to_plain = |raw: usize| {
        raw - old
            .iter()
            .map(|(r, _)| raw.clamp(r.start, r.end) - r.start)
            .sum::<usize>()
    };
    let (anchor, focus) = (to_plain(edit.anchor), to_plain(edit.focus));
    let file = plain(edit);
    let mut text = String::with_capacity(file.len() + wanted.len() * GAP.len());
    let mut marks = Vec::new();
    // Where each gap went in the file's text, for the caret.
    let mut at_plain = Vec::new();
    let mut offset = 0;
    for (i, line) in file.split('\n').enumerate() {
        if i > 0 {
            text.push('\n');
            offset += 1;
        }
        text.push_str(line);
        offset += line.len();
        if let Some((_, ids)) = wanted.iter().find(|(n, _)| *n == i + 1) {
            let start = text.len();
            text.push_str(GAP);
            marks.push(MarkRange::new(
                start..text.len(),
                Mark::Pill(format!("{GAP_ID}{ids}")),
            ));
            at_plain.push(offset);
        }
    }
    let to_raw = |p: usize| p + GAP.len() * at_plain.iter().filter(|&&g| g < p).count();
    edit.text = text;
    edit.set_marks(marks);
    edit.set_selection(to_raw(anchor), to_raw(focus));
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
    /// The lines a file's comments and its open draft end at, each with their ids, in order.
    fn wanted_gaps(&self, path: &str, total: usize) -> Vec<(usize, String)> {
        let mut by_line: Vec<(usize, Vec<String>)> = Vec::new();
        let mut add = |line: usize, id: String| {
            if !(1..=total).contains(&line) {
                return;
            }
            match by_line.iter_mut().find(|(n, _)| *n == line) {
                Some((_, ids)) => ids.push(id),
                None => by_line.push((line, vec![id])),
            }
        };
        for c in self.composer_reviews() {
            if c.section_title == "File comment" && c.file_path == path {
                add(c.file_lines().1, c.context_id);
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
        }) = &self.review_draft
            && p == path
        {
            add((*anchor).max(*focus), DRAFT_ID.to_owned());
        }
        by_line.sort_by_key(|(n, _)| *n);
        by_line
            .into_iter()
            .map(|(n, ids)| (n, ids.join(",")))
            .collect()
    }

    /// Gives each open editor a gap at each commented line and nowhere else. Runs each frame
    /// from `poll`; true when a gap changed.
    pub(crate) fn sync_file_gaps(&mut self) -> bool {
        let wanted: Vec<(String, Vec<(usize, String)>)> = self
            .files
            .views
            .iter()
            .filter(|(_, v)| v.editor.is_some())
            .map(|(path, v)| {
                let total = v.plain.split('\n').count();
                (path.clone(), self.wanted_gaps(path, total))
            })
            .collect();
        let mut changed = false;
        for (path, wanted) in wanted {
            let Some(edit) = self
                .files
                .views
                .get_mut(&path)
                .and_then(|v| v.editor.as_mut())
            else {
                continue;
            };
            let current: Vec<(usize, String)> = gaps(edit)
                .into_iter()
                .map(|(r, ids)| (line_at(&edit.text, r.start), ids.join(",")))
                .collect();
            if current != wanted {
                set_gaps(edit, &wanted);
                changed = true;
            }
        }
        changed
    }

    /// The file changed: each comment and the draft move with their lines (their gap chip
    /// says where; T3's `remapFileCommentAnnotations`), their records rebuilt from the new
    /// text, and the file saves once typing rests.
    pub(crate) fn file_text_changed(&mut self, path: &str) {
        let Some(view) = self.files.views.get_mut(path) else {
            return;
        };
        let Some(edit) = &view.editor else {
            return;
        };
        let new_text = plain(edit);
        let moved_to: Vec<(String, usize)> = gaps(edit)
            .into_iter()
            .flat_map(|(r, ids)| {
                let line = line_at(&edit.text, r.start);
                ids.into_iter().map(move |id| (id, line))
            })
            .collect();
        let old_text = std::mem::replace(&mut view.plain, new_text.clone());
        self.remap_file_comments(path, &old_text, &new_text, &moved_to);
        self.file_edited(path);
    }

    /// Moves a file's comments and its open draft from where `old_text` had them to where
    /// `new_text` has those lines; `moved_to` holds the lines the gap chips already say.
    pub(crate) fn remap_file_comments(
        &mut self,
        path: &str,
        old_text: &str,
        new_text: &str,
        moved_to: &[(String, usize)],
    ) {
        let (old, new): (Vec<&str>, Vec<&str>) = (
            old_text.split('\n').collect(),
            new_text.split('\n').collect(),
        );
        let end_of = |id: &str, e: usize| {
            moved_to
                .iter()
                .find(|(i, _)| i == id)
                .map_or_else(|| map_line(&old, &new, e), |(_, line)| *line)
        };
        let comments: Vec<(std::ops::Range<usize>, ReviewComment)> = self
            .cs()
            .edit
            .pills()
            .filter_map(|(range, id)| {
                let c = ReviewComment::parse(id)?;
                (c.section_title == "File comment" && c.file_path == path).then_some((range, c))
            })
            .collect();
        let mut rebuilt = false;
        for (range, c) in comments.into_iter().rev() {
            let (s, e) = c.file_lines();
            let e2 = end_of(&c.context_id, e);
            let s2 = map_line(&old, &new, s).clamp(1, e2);
            let id = c.context_id.trim_start_matches("review-comment_");
            let next = ReviewComment::for_file(id, path, s2, e2, &c.text, new_text);
            if next != c {
                self.cs_mut()
                    .edit
                    .replace_with_pill(range, next.element(), &next.label());
                rebuilt = true;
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
            let end = end_of(DRAFT_ID, (*anchor).max(*focus));
            let start = map_line(&old, &new, (*anchor).min(*focus)).min(end);
            (*anchor, *focus) = (start, end);
        }
        if rebuilt {
            self.composer_changed();
        }
    }

    /// Keys at a gap chip pass over it, so it never takes a keypress: Backspace after it
    /// deletes what is before it, Return at a commented line's end keeps the comment there.
    pub(crate) fn gap_key(&mut self, path: &str, event: &KeyEvent) -> bool {
        let Some(edit) = self
            .files
            .views
            .get_mut(path)
            .and_then(|v| v.editor.as_mut())
        else {
            return false;
        };
        let (a, b) = edit.range();
        if a != b || event.mods.shift {
            return false;
        }
        for (r, _) in gaps(edit) {
            let to = match event.key {
                Key::Backspace | Key::Left if a == r.end => r.start,
                Key::Delete | Key::Right | Key::Enter if a == r.start => r.end,
                _ => continue,
            };
            edit.set_caret(to);
            return false;
        }
        false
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
            .map_or(usize::MAX, |v| v.plain.split('\n').count());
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
                anchor: anchor.min(focus),
                focus: anchor.max(focus),
            },
            edit: TextEdit::default(),
        });
        tx.focus_when_shown(crate::review_ui::INPUT, false);
    }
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

/// Line fills over the marked lines of `text` (which starts at line 1).
fn mark_fills(state: &AppState, path: &str, text: &str, kit: &Kit) -> Vec<LineFill> {
    let Some((a, b)) = marked_lines(state, path) else {
        return Vec::new();
    };
    let mut fills = Vec::new();
    let mut at = 0;
    for (i, line) in text.split('\n').enumerate() {
        if (a..=b).contains(&(i + 1)) && at < text.len() {
            let end = (at + line.len()).max(at + 1).min(text.len());
            fills.push(
                LineFill::new(at, end)
                    .bg(kit.c.text_accent.alpha(0.12))
                    .radius(0.0),
            );
        }
        at += line.len() + 1;
    }
    fills
}

fn card_key(path: &str, ids: &str) -> String {
    format!("file-cards-{path}-{ids}")
}

const CALIBRATE: &str = "file-gap-calibration";
/// The calibration line's image depth.
const PROBE: f32 = 100.0;

/// The room a gap makes: its line grows by its cards' height as last laid out (a guess
/// before). An image `d` below the baseline makes a line `d - below` taller, `below` being
/// what the line already had under its baseline, which the calibration line measures.
fn gap_image(path: &str, ids: &str, line_h: f32) -> InlineImage {
    let guess =
        44.0 * ids.split(',').count() as f32 + if ids.contains(DRAFT_ID) { 60.0 } else { 0.0 };
    let cards = rune::memo::layout_size(&card_key(path, ids)).map_or(guess, |[_, h]| h);
    let probed = rune::memo::layout_size(CALIBRATE).map_or(line_h + PROBE * 0.75, |[_, h]| h);
    // `probed` is the line's height above its baseline plus PROBE.
    let below = line_h - (probed - PROBE);
    InlineImage::new(Pixels::new(), 0.5, 0.0, cards + below.max(0.0))
}

/// The editable file: numbered lines beside one field, each commented line's cards in the
/// room its gap makes.
pub(crate) fn editor_view(
    state: &AppState,
    path: &str,
    view: &FileView,
    edit: &TextEdit,
    kit: &Kit,
    number: impl Fn(usize, bool) -> El,
) -> El {
    let mono = kit.ty.mono;
    let line_h = mono.line_px();
    let lines: Vec<&str> = edit.text.split('\n').collect();
    let digits = lines.len().to_string().len().max(3) as f32;
    let number_w = digits * 8.0 + 16.0;
    let gap_list = gaps(edit);
    let gap_on = |n: usize| {
        gap_list
            .iter()
            .find(|(r, _)| line_at(&edit.text, r.start) == n)
            .map(|(r, ids)| (r.clone(), ids.join(",")))
    };
    // The gutter: each line again, invisibly, so its row is as tall as the field's line, and
    // each commented line's cards after it, over the room its gap makes in the field.
    let mut gutter = col().w_full();
    for (i, line) in lines.iter().enumerate() {
        let n = i + 1;
        let gap = gap_on(n);
        let copy = if view.wrap || gap.is_some() {
            let t = text((*line).to_owned())
                .font(mono)
                .color(Color::TRANSPARENT)
                .a11y_hidden();
            let t = if view.wrap { t.wrap() } else { t.nowrap() };
            t.grow(1.0).shrink().min_w(0.0)
        } else {
            el().h(line_h).grow(1.0)
        };
        gutter = gutter.child(
            row()
                .key(format!("{path}:{n}"))
                .w_full()
                .items_start()
                .child(
                    row()
                        .w(number_w)
                        .justify_end()
                        .child(number(n, view.reveal == Some(n))),
                )
                .child(copy),
        );
        if let Some((_, ids)) = gap {
            gutter = gutter.child(
                col()
                    .key(card_key(path, &ids))
                    .w_full()
                    .fill(kit.c.bg_base)
                    .children(crate::review_ui::file_line_cards(state, path, n, kit)),
            );
        }
    }
    let highlights = rune_kit::syntax::highlight(crate::files::language(path), &edit.text);
    let spans = rune_kit::syntax::SyntaxTheme::from_kit(kit).spans(&highlights, 0);
    let (edit_path, change_path, key_path, submit_path, image_path) = (
        path.to_owned(),
        path.to_owned(),
        path.to_owned(),
        path.to_owned(),
        path.to_owned(),
    );
    let mut field = rune::text_input(edit, mono)
        .key(format!("file-editor-{path}"))
        .label(t!("Edit {path}", path = path))
        .focusable(true)
        .color(kit.c.text_base)
        .spans(spans)
        .line_fills(mark_fills(state, path, &edit.text, kit))
        .pill_inline_image(move |id| {
            id.strip_prefix(GAP_ID)
                .map(|ids| gap_image(&image_path, ids, line_h))
        })
        .pill_copy_text(|id| is_gap(id).then(String::new))
        .pin(Some(number_w), Some(0.0), Some(0.0), None)
        .on_edit(move |state: &mut AppState| {
            state
                .files
                .views
                .get_mut(&edit_path)
                .and_then(|v| v.editor.as_mut())
                .expect("open editor")
        })
        .on_input_key(move |state: &mut AppState, event: &KeyEvent, tx: &mut Tx| {
            // T3's `fileEditorDismissal`: Escape drops the selection and leaves the field.
            if event.key == rune::Key::Escape {
                if let Some(e) = state
                    .files
                    .views
                    .get_mut(&key_path)
                    .and_then(|v| v.editor.as_mut())
                {
                    let caret = e.focus;
                    e.set_caret(caret);
                }
                tx.blur();
                return true;
            }
            state.gap_key(&key_path, event)
        })
        .on_input_change(move |state: &mut AppState, _tx: &mut Tx| {
            state.file_text_changed(&change_path)
        })
        // A code editor breaks lines on Return and indents on Tab.
        .on_submit(move |state: &mut AppState, _tx: &mut Tx| {
            if let Some(e) = state
                .files
                .views
                .get_mut(&submit_path)
                .and_then(|v| v.editor.as_mut())
            {
                e.insert("\n");
            }
            state.file_text_changed(&submit_path);
        });
    if !view.wrap {
        field = field.nowrap();
    }
    // The field behind; the gutter over it (its copies of the lines take no presses).
    let calibrate = text(GAP)
        .key(CALIBRATE)
        .font(mono)
        .inline_image(
            0..GAP.len(),
            InlineImage::new(Pixels::new(), 0.5, 0.0, PROBE),
        )
        .color(Color::TRANSPARENT)
        .absolute(0.0, 0.0)
        .a11y_hidden();
    let body = col()
        .key(format!("file-body-{path}"))
        .w_full()
        .child(field)
        .child(calibrate)
        .child(gutter);
    let viewport = col()
        .key(format!("file-edit-{path}"))
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::default());
    let viewport = if view.wrap {
        viewport
    } else {
        viewport.scroll_xy()
    };
    viewport.child(col().w_full().py(8.0).child(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaps_sit_at_line_ends_and_keep_the_caret() {
        let mut edit = TextEdit::default();
        edit.replace_text("a\nbb\nc");
        edit.set_caret(4);
        set_gaps(&mut edit, &[(2, "x".into())]);
        assert_eq!(edit.text, format!("a\nbb{GAP}\nc"));
        assert_eq!(plain(&edit), "a\nbb\nc");
        assert_eq!(edit.focus, 4);
        assert_eq!(gaps(&edit)[0].1, vec!["x".to_owned()]);
        set_gaps(&mut edit, &[(3, "x".into())]);
        assert_eq!(edit.text, format!("a\nbb\nc{GAP}"));
        set_gaps(&mut edit, &[]);
        assert_eq!(edit.text, "a\nbb\nc");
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
