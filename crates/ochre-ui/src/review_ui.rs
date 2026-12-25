//! T3's review comments in the diff and file views (`AnnotatableCodeView.tsx`,
//! `DiffCommentAnnotation.tsx`, `FilePreviewPanel.tsx`) and its "Cite" button over selected
//! assistant text (`AssistantSelectionToolbar.tsx`). Saved comments live only as composer
//! chips: the cards show the chips, so deleting either removes both, as in T3.

use ochre_i18n::t;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::broadcast::TextArea;
use rune::{El, Key, SelectionChange, TextEdit, Tx, col, el, row, text};
use rune_kit::diff::{Annotation, LineRange};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, Kit};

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
pub(crate) const INPUT: &str = "review-draft-input";

/// T3's comment ids: `file-comment-<ms>-<n>`.
pub(crate) fn next_id(kind: &str) -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{kind}-comment-{}-{n}", crate::view::now_millis())
}

impl AppState {
    /// The composer's review comment chips.
    pub(crate) fn composer_reviews(&self) -> Vec<ReviewComment> {
        self.cs()
            .edit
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
        self.insert_chip(id, label, at_caret);
        tx.focus("composer", false);
    }

    /// [`add_chip`](Self::add_chip) without moving focus.
    pub(crate) fn insert_chip(&mut self, id: String, label: &str, at_caret: bool) {
        if !at_caret {
            let end = self.cs().edit.text.len();
            self.cs_mut().edit.set_caret(end);
        }
        let before = &self.cs().edit.text[..self.cs().edit.focus.min(self.cs().edit.text.len())];
        if !before.is_empty() && !before.ends_with([' ', '\n']) {
            self.cs_mut().edit.insert(" ");
        }
        self.cs_mut().edit.insert_pill(id, label);
        self.cs_mut().edit.insert(" ");
        self.composer_changed();
    }

    /// The "+" by a diff line: a draft under the selection's last line.
    pub(crate) fn begin_diff_comment(&mut self, lines: LineRange, tx: &mut Tx) {
        self.review_draft = Some(ReviewDraft {
            target: DraftTarget::Diff(lines),
            edit: TextEdit::default(),
        });
        tx.focus_when_shown(INPUT, false);
    }

    /// A press on a file line's number: a draft on that line (T3 opens it as the selection
    /// ends). Off while the file has a draft open, as T3's line selection is.
    pub(crate) fn begin_file_comment(&mut self, path: &str, line: usize, tx: &mut Tx) {
        if self.file_draft_open(path) {
            return;
        }
        self.open_file_draft(path, line, line, tx);
    }

    pub(crate) fn cancel_review_draft(&mut self) {
        self.review_draft = None;
    }

    /// "Comment": the draft becomes a chip in the composer.
    pub(crate) fn submit_review_draft(&mut self, tx: &mut Tx) {
        // T3: Comment while dictating finishes the dictation first.
        if self.voice_queue(&crate::voice_ui::Target::Review, false) {
            return;
        }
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
                    (Some(_), _) => view.plain.clone(),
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
        let range = self.cs().edit.pills().find_map(|(range, id)| {
            ReviewComment::parse(id)
                .filter(|c| c.context_id == context_id)
                .map(|_| range)
        });
        let Some(range) = range else {
            return;
        };
        let end = if self.cs().edit.text[range.end..].starts_with(' ') {
            range.end + 1
        } else {
            range.end
        };
        self.cs_mut().edit.set_selection(range.start, end);
        self.cs_mut().edit.insert("");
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

    /// T3's `chat.citeSelection`: the Cite button's action from the keyboard, while a finished
    /// selection offers it and no text field has focus. The comment editor opens in the middle
    /// of the timeline, as the button's own point is only known while it draws.
    pub(crate) fn cite_selection_key(&mut self, tx: &mut Tx) -> bool {
        let typing = tx.focused().is_some_and(|key| {
            key.ends_with("composer") || key.ends_with("input") || key.ends_with("search")
        });
        if typing || !matches!(self.cite_source, Some((_, false))) {
            return false;
        }
        let at = self
            .row_rects
            .get("timeline")
            .map_or((200.0, 200.0), |r| (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0));
        self.cite_selection(at, tx);
        true
    }

    /// "Cite": the selected text goes into the composer as T3's assistant quote.
    fn cite_selection(&mut self, at: (f32, f32), tx: &mut Tx) {
        let (Some((message_id, false)), Some(thread)) = (self.cite_source.take(), &self.thread)
        else {
            return;
        };
        let thread_id = thread.summary.thread.id.to_string();
        let Some(selection) = tx.text_selection() else {
            return;
        };
        let source = thread.items.iter().find_map(|i| match &i.kind {
            ochre_core::ItemKind::AssistantText { text } if i.id.to_string() == message_id => {
                Some(text.clone())
            }
            _ => None,
        });
        let (shown, raw) = source
            .and_then(|source| in_message(&source, selection))
            .unwrap_or_else(|| shown_selection(selection));
        let Some(citation) = Citation::new(&thread_id, &message_id, &shown, raw) else {
            return;
        };
        tx.clear_text_selection();
        let label = citation.label();
        let link = citation.link();
        self.add_chip(link.clone(), &label, true, tx);
        // T3 opens the comment editor under the cited text.
        self.open_cite_editor(link, at, true, tx);
    }

    fn open_cite_editor(&mut self, link: String, at: (f32, f32), below: bool, tx: &mut Tx) {
        let comment = Citation::parse(&link)
            .and_then(|c| c.comment)
            .unwrap_or_default();
        let mut edit = TextEdit::default();
        edit.replace_text(&comment);
        let end = edit.text.len();
        edit.set_caret(end);
        self.cite_editor = Some(CiteEditor {
            link,
            edit,
            at,
            below,
        });
        tx.focus_when_shown(CITE_INPUT, false);
    }

    /// A press on a composer chip: a quote shows where it came from and opens T3's comment
    /// editor over the chip (T3's chip links to the source and has a pencil for the editor).
    pub(crate) fn press_chip(&mut self, id: &str, press: rune::PointerPress, tx: &mut Tx) -> bool {
        if let Some(link) = crate::inline_attachments::of_chip(id) {
            self.open_pending(&link.file, tx);
            return true;
        }
        let Some(citation) = Citation::parse(id) else {
            return false;
        };
        if self
            .thread
            .as_ref()
            .is_some_and(|t| t.summary.thread.id.to_string() == citation.thread_id)
        {
            self.follow.jump("timeline");
            tx.scroll_into_view(citation.message_id.clone());
        }
        self.open_cite_editor(id.to_owned(), (press.x, press.y - 8.0), false, tx);
        true
    }

    /// Save: the chip carries the comment (an empty one removes it), as T3's
    /// `withAssistantCitationComment`.
    pub(crate) fn save_cite_comment(&mut self, send: bool, tx: &mut Tx) {
        if self.voice_queue(&crate::voice_ui::Target::Cite, send) {
            return;
        }
        let Some(editor) = &self.cite_editor else {
            return;
        };
        let comment = editor.edit.text.trim().to_owned();
        if comment.encode_utf16().count() > MAX_CITATION_LENGTH {
            return;
        }
        let link = editor.link.clone();
        self.cite_editor = None;
        let range = self
            .cs()
            .edit
            .pills()
            .find_map(|(r, id)| (id == link).then_some(r));
        if let (Some(range), Some(mut citation)) = (range, Citation::parse(&link)) {
            citation.comment = (!comment.is_empty()).then_some(comment);
            let caret = self.cs().edit.focus;
            self.cs_mut()
                .edit
                .replace_with_pill(range, citation.link(), &citation.label());
            let end = self.cs().edit.text.len();
            self.cs_mut().edit.set_caret(caret.min(end));
            self.composer_changed();
        }
        if send {
            self.send_composer();
        } else {
            tx.focus("composer", false);
        }
    }

    /// A press outside the editor: T3 keeps a changed comment, unless it is too long.
    fn dismiss_cite_editor(&mut self, tx: &mut Tx) {
        let Some(editor) = &self.cite_editor else {
            return;
        };
        let saved = Citation::parse(&editor.link)
            .and_then(|c| c.comment)
            .unwrap_or_default();
        let draft = editor.edit.text.clone();
        if draft.trim() == saved.trim() {
            self.cite_editor = None;
        } else if draft.encode_utf16().count() <= MAX_CITATION_LENGTH {
            self.save_cite_comment(false, tx);
        }
    }
}

/// The message's shown text (its rendered blocks, as T3 reads the message's DOM text) and
/// where the selection sits in it, so the quote's offsets and context are the message's.
fn in_message(
    source: &str,
    selection: &rune::TextSelection,
) -> Option<(String, std::ops::Range<usize>)> {
    let rendered = rune_kit::markdown::Rendered::new(source);
    let blocks: Vec<&str> = rendered.texts().collect();
    let shown = blocks.join("\n");
    let quote = selection.text();
    let first = selection.texts().iter().find(|t| t.is_selected())?;
    let mut offset = 0;
    let mut start = None;
    for block in &blocks {
        if block.len() == first.len() && block.get(first.range()) == Some(first.text()) {
            start = Some(offset + first.range().start);
            break;
        }
        offset += block.len() + 1;
    }
    let start = start.or_else(|| shown.find(quote))?;
    let end = start + quote.len();
    (shown.get(start..end) == Some(quote)).then_some((shown, start..end))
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
            row().group_opacity(crate::layout::at_rest(), 1.0).child(
                IconButton::new(&icons::TRASH)
                    .label(t!("Delete comment"))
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
                .label(t!("Comment on lines {rangeLabel}", rangeLabel = range))
                .placeholder(t!("Add a comment…"))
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
                    Key::Escape if state.voice.active() => {
                        state.voice_cancel();
                        true
                    }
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
                .children(crate::voice_pill::controls(
                    state,
                    kit,
                    &crate::voice_ui::Target::Review,
                ))
                .child(
                    text("⌘/Ctrl Enter to send")
                        .font(kit.ty.small)
                        .color(kit.c.text_faint)
                        .grow(1.0),
                )
                .child(
                    Button::new(t!("Cancel"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Regular)
                        .on_press(|state: &mut AppState| state.cancel_review_draft())
                        .build(kit)
                        .key("review-cancel"),
                )
                .child(
                    Button::new(t!("Comment", context = "verb, submit button"))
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

/// The cards under file line `line`: its saved comments, then the open draft ending there.
pub(crate) fn file_line_cards(state: &AppState, path: &str, line: usize, kit: &Kit) -> Vec<El> {
    let mut cards: Vec<El> = state
        .composer_reviews()
        .into_iter()
        .filter(|c| {
            c.section_title == "File comment" && c.file_path == path && c.file_lines().1 == line
        })
        .map(|c| card(state, &c.context_id, kit))
        .collect();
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
        && (*anchor).max(*focus) == line
    {
        cards.push(draft_card(state, kit));
    }
    if cards.is_empty() {
        return cards;
    }
    vec![col().w_full().py(4.0).children(cards)]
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
    let end_at = (last[0] + last[2], last[1] + last[3]);
    let (w, h) = (if *too_long { 148.0 } else { 72.0 }, 36.0);
    let x = (last[0] + last[2] - w / 2.0).clamp(8.0, (window.0 - w - 8.0).max(8.0));
    let y = (last[1] + last[3] + 6.0).clamp(8.0, (window.1 - h - 8.0).max(8.0));
    // T3 disables it past 8,000 characters.
    let (label, help) = if *too_long {
        (
            &t!("Shorten selection"),
            &t!("Selection is too long to cite"),
        )
    } else {
        (
            &t!(
                "Cite",
                context = "verb, button that quotes the selected text"
            ),
            &t!("Cite selection in composer"),
        )
    };
    Some(
        el().key("cite-layer")
            .absolute(x, y)
            .keeps_text_selection()
            .padding(4.0)
            .radius(kit.radius.lg)
            .fill(kit.c.surface_float.alpha(1.0))
            .border(1.0, kit.c.border_muted)
            .shadow(4.0, 16.0, rune::Color::BLACK.alpha(0.18))
            .child(
                Button::new(label)
                    .icon(&icons::QUOTE)
                    .control_size(ControlSize::Regular)
                    .variant(ButtonVariant::Ghost)
                    .help(help)
                    .disabled(*too_long)
                    .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                        state.cite_selection(end_at, tx)
                    })
                    .build(kit)
                    .key("cite-selection"),
            ),
    )
}

pub(crate) const CITE_INPUT: &str = "cite-comment-input";

/// T3's citation comment editor, open over a quote chip or under the cited text.
pub(crate) struct CiteEditor {
    /// The chip's id as it stands.
    pub(crate) link: String,
    pub(crate) edit: TextEdit,
    /// The window point it hangs from, and whether it opens below that point.
    pub(crate) at: (f32, f32),
    pub(crate) below: bool,
}

/// `AssistantCitationCommentEditor.tsx`: "Add an optional comment...", Enter saves,
/// Ctrl+Enter saves and sends, Shift+Enter breaks the line, Escape cancels.
pub(crate) fn cite_editor(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(editor) = &state.cite_editor else {
        return;
    };
    let too_long = editor.edit.text.encode_utf16().count() > MAX_CITATION_LENGTH;
    let editing = Citation::parse(&editor.link).is_some_and(|c| c.comment.is_some());
    let body = col()
        .key("cite-editor")
        .role("dialog")
        .label(if editing {
            t!("Edit citation comment")
        } else {
            t!("Add comment to citation")
        })
        .w(320.0)
        .padding(8.0)
        .gap(8.0)
        .child(
            TextArea::new(&editor.edit)
                .label(t!("Comment on selected text"))
                .description(
                    t!("Enter to save the citation comment; Command/Ctrl+Enter to save and send; Shift+Enter for a new line."),
                )
                .placeholder(t!("Add an optional comment..."))
                .plain()
                .width(None)
                .auto_grow(2, 8)
                .invalid(too_long)
                .on_edit(|state: &mut AppState| {
                    &mut state
                        .cite_editor
                        .get_or_insert_with(|| CiteEditor {
                            link: String::new(),
                            edit: TextEdit::default(),
                            at: (0.0, 0.0),
                            below: false,
                        })
                        .edit
                })
                .on_key(|state: &mut AppState, event, tx: &mut Tx| match event.key {
                    Key::Escape if state.voice.active() => {
                        state.voice_cancel();
                        true
                    }
                    Key::Escape => {
                        state.cite_editor = None;
                        tx.focus("composer", false);
                        true
                    }
                    Key::Enter if !event.mods.shift => {
                        state.save_cite_comment(event.mods.ctrl || event.mods.cmd, tx);
                        true
                    }
                    _ => false,
                })
                .build(kit)
                .key(CITE_INPUT),
        )
        .children(too_long.then(|| {
            text(t!("Comments can contain up to {value} characters.", value = "8,000"))
            .key("cite-comment-error")
            .role("status")
            .font(kit.ty.small)
            .color(kit.c.danger.fg)
        }))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .children(crate::voice_pill::controls(
                    state,
                    kit,
                    &crate::voice_ui::Target::Cite,
                ))
                .child(el().grow(1.0))
                .child(
                    Button::new(t!("Cancel"))
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Regular)
                        .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                            state.cite_editor = None;
                            tx.focus("composer", false);
                        })
                        .build(kit)
                        .key("cite-comment-cancel"),
                )
                .child(
                    Button::new(if too_long { t!("Shorten comment") } else { t!("Save") })
                        .control_size(ControlSize::Regular)
                        .disabled(too_long)
                        .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                            state.save_cite_comment(false, tx)
                        })
                        .build(kit)
                        .key("cite-comment-save"),
                ),
        );
    overlays.push(
        el().key("cite-editor-dismiss")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.dismiss_cite_editor(tx))
            .a11y_hidden(),
    );
    overlays.push(
        el().key("cite-editor-anchor")
            .absolute(editor.at.0, editor.at.1)
            .size(1.0, 1.0)
            .a11y_hidden(),
    );
    overlays.push(rune_kit::popover::anchored(
        kit,
        rune_kit::popover::raised(kit, body, kit.radius.lg),
        "cite-editor-anchor",
        if editor.below {
            rune_kit::Placement::BottomEnd
        } else {
            rune_kit::Placement::TopEnd
        },
        6.0,
    ));
}

#[cfg(test)]
mod cite_button_tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn no_text_shows_through_the_cite_button() {
        fn view(state: &AppState, _: &mut rune::Cx<AppState>) -> El {
            let look = crate::theme::look(&state.settings.appearance, false);
            let button = cite_button(
                state,
                &[[100.0, 100.0, 80.0, 20.0]],
                (800.0, 600.0),
                &look.kit,
            );
            el().w_full().h_full().children(button)
        }
        for glass in [40, 80, 100] {
            let mut state = crate::palette::tests::state_with_threads();
            state.settings.appearance.glass_opacity = glass;
            state.cite_source = Some(("m1".into(), false));
            let mut ui = Runtime::new(state, view, (800.0, 600.0), Env::new(true, 1.0));
            for _ in 0..10 {
                ui.frame(1.0 / 60.0);
            }
            let layer = ui
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("cite-layer"))
                .expect("the button's card");
            assert_eq!(layer.fill.a, 1.0, "glass {glass}");
            assert!(layer.border_color.is_some());
        }
    }
}
