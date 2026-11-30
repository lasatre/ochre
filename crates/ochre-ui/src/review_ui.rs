//! T3's review comments in the diff and file views (`AnnotatableCodeView.tsx`,
//! `DiffCommentAnnotation.tsx`, `FilePreviewPanel.tsx`) and its "Cite" button over selected
//! assistant text (`AssistantSelectionToolbar.tsx`). Saved comments live only as composer
//! chips: the cards show the chips, so deleting either removes both, as in T3.

use std::sync::atomic::{AtomicU64, Ordering};

use rune::{El, Key, SelectionChange, TextEdit, Tx, col, el, row, text};
use rune_kit::diff::{Annotation, LineRange};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, Kit, TextArea};

use crate::app::AppState;
use crate::icons;
use crate::review::{Citation, MAX_CITATION_LENGTH, ReviewComment};
use crate::view::glyph;

/// Where an open comment draft points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DraftTarget {
    Diff(LineRange),
    /// 1-based lines, `anchor` where the selection started.
    File {
        path: String,
        anchor: usize,
        focus: usize,
    },
}

pub(crate) struct ReviewDraft {
    pub(crate) target: DraftTarget,
    pub(crate) edit: TextEdit,
}

/// The annotation id of the open draft.
const DRAFT: &str = "draft";
const INPUT: &str = "review-draft-input";

/// T3's comment ids: `file-comment-<ms>-<n>`.
fn next_id(kind: &str) -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{kind}-comment-{}-{n}", crate::view::now_millis())
}

impl AppState {
    /// The composer's review comment chips.
    pub(crate) fn composer_reviews(&self) -> Vec<ReviewComment> {
        self.composer
            .pills()
            .filter_map(|(_, id)| match crate::review::chip_kind(id) {
                Some(crate::review::ChipKind::Review(c)) => Some(c),
                _ => None,
            })
            .collect()
    }

    /// A chip in the composer, at its end (review comments, as T3's `addReviewComment`) or
    /// at the caret (quotes), with a space on either side.
    pub(crate) fn add_chip(&mut self, id: String, label: &str, at_caret: bool, tx: &mut Tx) {
        if !at_caret {
            let end = self.composer.text.len();
            self.composer.set_caret(end);
        }
        let before = &self.composer.text[..self.composer.focus.min(self.composer.text.len())];
        if !before.is_empty() && !before.ends_with([' ', '\n']) {
            self.composer.insert(" ");
        }
        self.composer.insert_pill(id, label);
        self.composer.insert(" ");
        self.composer_changed();
        tx.focus("composer", false);
    }

    /// The "+" by a diff line: a draft under the selection's last line.
    pub(crate) fn begin_diff_comment(&mut self, lines: LineRange, tx: &mut Tx) {
        self.review_draft = Some(ReviewDraft {
            target: DraftTarget::Diff(lines),
            edit: TextEdit::default(),
        });
        tx.focus_when_shown(INPUT, false);
    }

    /// A press on a file line's number: a draft for that line, or with Shift the open draft
    /// stretched to it (T3 opens the draft as the selection ends).
    pub(crate) fn begin_file_comment(&mut self, path: &str, line: usize, tx: &mut Tx) {
        let shift = tx.mods().shift;
        let text = match &mut self.review_draft {
            Some(ReviewDraft {
                target: DraftTarget::File { path: p, focus, .. },
                ..
            }) if shift && p == path => {
                *focus = line;
                return;
            }
            Some(d) => std::mem::take(&mut d.edit),
            None => TextEdit::default(),
        };
        self.review_draft = Some(ReviewDraft {
            target: DraftTarget::File {
                path: path.to_owned(),
                anchor: line,
                focus: line,
            },
            edit: text,
        });
        tx.focus_when_shown(INPUT, false);
    }

    pub(crate) fn cancel_review_draft(&mut self) {
        self.review_draft = None;
    }

    /// "Comment": the draft becomes a chip in the composer.
    pub(crate) fn submit_review_draft(&mut self, tx: &mut Tx) {
        let Some(draft) = &self.review_draft else {
            return;
        };
        let body = draft.edit.text.trim().to_owned();
        if body.is_empty() {
            return;
        }
        let comment = match &draft.target {
            DraftTarget::Diff(range) => {
                let title = self.diff_source_label();
                self.diff_panel.as_ref().and_then(|panel| {
                    let file = panel.view.files().get(range.file)?;
                    ReviewComment::for_diff(&next_id("diff"), &title, file, *range, &body)
                })
            }
            DraftTarget::File {
                path,
                anchor,
                focus,
            } => self.files.views.get(path).and_then(|view| {
                let contents = match (&view.editor, &view.load) {
                    (Some(e), _) => e.text.clone(),
                    (None, crate::files::FileLoad::Text(f)) => f.contents.clone(),
                    _ => return None,
                };
                Some(ReviewComment::for_file(
                    &next_id("file"),
                    path,
                    *anchor,
                    *focus,
                    &body,
                    &contents,
                ))
            }),
        };
        let Some(comment) = comment else {
            return;
        };
        self.review_draft = None;
        self.add_chip(comment.element(), &comment.label(), false, tx);
    }

    /// The card's delete: the chip goes, and with it the card.
    pub(crate) fn delete_review_comment(&mut self, context_id: &str) {
        let range = self.composer.pills().find_map(|(range, id)| {
            ReviewComment::parse(id)
                .filter(|c| c.context_id == context_id)
                .map(|_| range)
        });
        let Some(range) = range else {
            return;
        };
        let end = if self.composer.text[range.end..].starts_with(' ') {
            range.end + 1
        } else {
            range.end
        };
        self.composer.set_selection(range.start, end);
        self.composer.insert("");
        self.composer_changed();
    }

    /// Puts the draft and the composer's comments on this diff under their lines. Runs each
    /// frame (from `poll`); true when they moved.
    pub(crate) fn sync_review_annotations(&mut self) -> bool {
        if self.diff_panel.is_none() {
            return false;
        }
        let title = self.diff_source_label();
        let reviews = self.composer_reviews();
        let draft = match &self.review_draft {
            Some(ReviewDraft {
                target: DraftTarget::Diff(range),
                ..
            }) => Some(*range),
            _ => None,
        };
        let Some(panel) = &mut self.diff_panel else {
            return false;
        };
        let mut annotations: Vec<Annotation> = reviews
            .iter()
            .filter(|c| c.fence_language == "diff" && c.section_title == title)
            .filter_map(|c| {
                let file = panel.view.file_index(&c.file_path)?;
                Some(Annotation::new(
                    file,
                    c.diff_anchor()?,
                    c.context_id.clone(),
                ))
            })
            .collect();
        if let Some(range) = draft.filter(|r| r.file < panel.view.files().len()) {
            annotations.push(Annotation::new(range.file, range.end, DRAFT));
        }
        if panel.view.annotations() == annotations.as_slice() {
            return false;
        }
        panel.view.set_annotations(annotations);
        true
    }

    /// The selection in an assistant message changed: T3's toolbar waits for the release.
    pub(crate) fn assistant_selection(&mut self, message_id: &str, change: &SelectionChange) {
        self.cite_source = match change.selection() {
            Some(selection) if !change.dragging() => Some((
                message_id.to_owned(),
                selection.text().encode_utf16().count() > MAX_CITATION_LENGTH,
            )),
            _ if self
                .cite_source
                .as_ref()
                .is_some_and(|(m, _)| m == message_id) =>
            {
                None
            }
            _ => self.cite_source.take(),
        };
    }

    /// "Cite": the selected text goes into the composer as T3's assistant quote.
    fn cite_selection(&mut self, tx: &mut Tx) {
        let (Some((message_id, false)), Some(thread)) = (self.cite_source.take(), &self.thread)
        else {
            return;
        };
        let thread_id = thread.summary.thread.id.to_string();
        let Some(selection) = tx.text_selection() else {
            return;
        };
        let (shown, raw) = shown_selection(selection);
        let Some(citation) = Citation::new(&thread_id, &message_id, &shown, raw) else {
            return;
        };
        tx.clear_text_selection();
        let label = citation.label();
        self.add_chip(citation.link(), &label, true, tx);
    }
}

/// The selection's texts joined as copying joins them, and the selected byte range in that.
fn shown_selection(selection: &rune::TextSelection) -> (String, std::ops::Range<usize>) {
    let mut shown = String::new();
    let (mut start, mut end) = (None, 0);
    for (i, t) in selection.texts().iter().enumerate() {
        if i > 0 {
            shown.push('\n');
        }
        let at = shown.len();
        if t.is_selected() {
            start.get_or_insert(at + t.range().start);
            end = at + t.range().end;
        }
        shown.push_str(t.text());
    }
    (shown, start.unwrap_or(0)..end)
}

/// A comment card under a diff or file line: the open draft, or a saved comment.
pub(crate) fn card(state: &AppState, id: &str, kit: &Kit) -> El {
    if id == DRAFT {
        return draft_card(state, kit);
    }
    let Some(comment) = state
        .composer_reviews()
        .into_iter()
        .find(|c| c.context_id == id)
    else {
        return el();
    };
    let context_id = comment.context_id.clone();
    row()
        .key(format!("review-card-{id}"))
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .hover_group()
        .fill(kit.c.text_accent.alpha(0.045))
        .border_sides([0.0, 0.0, 0.0, 2.0], kit.c.text_accent.alpha(0.55))
        .child(glyph(
            &icons::MESSAGE_CIRCLE,
            14.0,
            kit.c.text_accent.alpha(0.7),
        ))
        .child(
            text(comment.text.clone())
                .font(kit.ty.ui)
                .color(kit.c.text_base)
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(
            row().group_opacity(0.0, 1.0).child(
                IconButton::new(&icons::TRASH)
                    .label("Delete comment")
                    .control_size(ControlSize::Small)
                    .variant(rune_kit::IconButtonVariant::Ghost)
                    .on_press(move |state: &mut AppState| state.delete_review_comment(&context_id))
                    .build(kit)
                    .key(format!("review-delete-{id}")),
            ),
        )
}

/// T3's draft: "Add a comment…", "⌘/Ctrl Enter to send", Cancel and Comment.
fn draft_card(state: &AppState, kit: &Kit) -> El {
    let Some(draft) = &state.review_draft else {
        return el();
    };
    let range = match &draft.target {
        DraftTarget::Diff(range) => {
            let (a, b) = (
                range.start.line.min(range.end.line),
                range.start.line.max(range.end.line),
            );
            if a == b {
                format!("L{a}")
            } else {
                format!("L{a} to L{b}")
            }
        }
        DraftTarget::File { anchor, focus, .. } => {
            let (a, b) = ((*anchor).min(*focus), (*anchor).max(*focus));
            if a == b {
                format!("L{a}")
            } else {
                format!("L{a} to L{b}")
            }
        }
    };
    let empty = draft.edit.text.trim().is_empty();
    col()
        .key("review-draft")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .fill(kit.c.bg_base)
        .keeps_text_selection()
        .child(
            TextArea::new(&draft.edit)
                .label(format!("Comment on lines {range}"))
                .placeholder("Add a comment…")
                .width(None)
                .auto_grow(2, 8)
                .on_edit(|state: &mut AppState| {
                    &mut state
                        .review_draft
                        .get_or_insert_with(|| ReviewDraft {
                            target: DraftTarget::File {
                                path: String::new(),
                                anchor: 1,
                                focus: 1,
                            },
                            edit: TextEdit::default(),
                        })
                        .edit
                })
                .on_key(|state: &mut AppState, event, tx: &mut Tx| match event.key {
                    Key::Escape => {
                        state.cancel_review_draft();
                        true
                    }
                    Key::Enter if event.mods.ctrl || event.mods.cmd => {
                        state.submit_review_draft(tx);
                        true
                    }
                    _ => false,
                })
                .build(kit)
                .key(INPUT),
        )
        .child(
            row()
                .w_full()
                .gap(4.0)
                .center_y()
                .child(
                    text("⌘/Ctrl Enter to send")
                        .font(kit.ty.small)
                        .color(kit.c.text_faint)
                        .grow(1.0),
                )
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Regular)
                        .on_press(|state: &mut AppState| state.cancel_review_draft())
                        .build(kit)
                        .key("review-cancel"),
                )
                .child(
                    Button::new("Comment")
                        .control_size(ControlSize::Regular)
                        .disabled(empty)
                        .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                            state.submit_review_draft(tx)
                        })
                        .build(kit)
                        .key("review-submit"),
                ),
        )
}

/// A file's open draft and saved comments, under its lines.
pub(crate) fn file_cards(state: &AppState, path: &str, kit: &Kit) -> Option<El> {
    let draft = matches!(
        &state.review_draft,
        Some(ReviewDraft { target: DraftTarget::File { path: p, .. }, .. }) if p == path
    );
    let saved: Vec<ReviewComment> = state
        .composer_reviews()
        .into_iter()
        .filter(|c| c.section_title == "File comment" && c.file_path == path)
        .collect();
    if !draft && saved.is_empty() {
        return None;
    }
    let mut list = col()
        .key("file-comments")
        .w_full()
        .max_h(320.0)
        .shrink()
        .scroll(rune::ScrollSpec::default())
        .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted);
    for comment in &saved {
        let (a, b) = comment.file_lines();
        let lines = if a == b {
            format!("L{a}")
        } else {
            format!("L{a} to L{b}")
        };
        list = list.child(
            col()
                .w_full()
                .child(
                    text(lines)
                        .font(kit.ty.small)
                        .color(kit.c.text_faint)
                        .px(12.0)
                        .pt(6.0),
                )
                .child(card(state, &comment.context_id, kit)),
        );
    }
    if draft {
        list = list.child(draft_card(state, kit));
    }
    Some(list)
}

/// Whether file line `n` is in the open draft's lines or a saved comment's.
pub(crate) fn file_line_marked(state: &AppState, path: &str, n: usize) -> bool {
    if let Some(ReviewDraft {
        target:
            DraftTarget::File {
                path: p,
                anchor,
                focus,
            },
        ..
    }) = &state.review_draft
        && p == path
        && ((*anchor).min(*focus)..=(*anchor).max(*focus)).contains(&n)
    {
        return true;
    }
    false
}

/// T3's "Cite" over a finished selection in an assistant message, by the selection's end.
pub(crate) fn cite_button(
    state: &AppState,
    rects: &[[f32; 4]],
    window: (f32, f32),
    kit: &Kit,
) -> Option<El> {
    let (_, too_long) = state.cite_source.as_ref()?;
    let last = rects.last()?;
    let (w, h) = (if *too_long { 140.0 } else { 64.0 }, 28.0);
    let x = (last[0] + last[2] - w / 2.0).clamp(8.0, (window.0 - w - 8.0).max(8.0));
    let y = (last[1] + last[3] + 6.0).clamp(8.0, (window.1 - h - 8.0).max(8.0));
    // T3 disables it past 8,000 characters.
    let (label, help) = if *too_long {
        ("Shorten selection", "Selection is too long to cite")
    } else {
        ("Cite", "Cite selection in composer")
    };
    Some(
        el().key("cite-layer")
            .absolute(x, y)
            .keeps_text_selection()
            .child(
                Button::new(label)
                    .icon(&icons::QUOTE)
                    .control_size(ControlSize::Regular)
                    .variant(ButtonVariant::Outline)
                    .help(help)
                    .disabled(*too_long)
                    .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.cite_selection(tx))
                    .build(kit)
                    .key("cite-selection"),
            ),
    )
}
