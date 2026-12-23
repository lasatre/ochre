//! The detail's Code tab and the review composer (T3's `PullRequestCodeTab.tsx`,
//! `PullRequestComposer.tsx`, `PullRequestReviewForm.tsx`, `pullRequestReviewStore.ts`): the
//! pull request's diff with line comments kept as a local draft until the review is submitted,
//! GitHub's per-file viewed marks, and the verdict.

use crate::broadcast::TextArea;
use ochre_i18n::{jsx, t};
use ochre_wire::github::PrState;
use ochre_wire::github_page::Detail;
use ochre_wire::pr_page_ops::PageRef;
use ochre_wire::pull_requests::ReviewLine;
use rune::{Color, El, Key, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::diff::{self, Annotation, DiffMode, DiffState, DiffView, LineRange, LineRef, Side};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, ScrollBar as _, SegmentedControl};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::layout::tap;
use crate::pr_detail::{DetailTab, DetailView};
use crate::pr_page::Reply;
use crate::view::glyph;

/// A line comment of the review in progress (T3's pending review comment).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DraftComment {
    pub(crate) id: String,
    pub(crate) path: String,
    pub(crate) start_line: Option<u32>,
    pub(crate) line: u32,
    pub(crate) side: Side,
    pub(crate) body: String,
}

/// A comment being written under a diff line.
pub(crate) struct OpenDraft {
    pub(crate) range: LineRange,
    pub(crate) edit: TextEdit,
}

#[derive(Default)]
pub(crate) struct CodeState {
    pub(crate) view: DiffState,
    pub(crate) drafts: Vec<DraftComment>,
    pub(crate) open: Option<OpenDraft>,
    pub(crate) next_id: u64,
    pub(crate) selected_file: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ComposerMode {
    #[default]
    Comment,
    Review,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Verdict {
    #[default]
    Comment,
    Approve,
    RequestChanges,
}

impl Verdict {
    fn key(self) -> &'static str {
        match self {
            Verdict::Comment => "comment",
            Verdict::Approve => "approve",
            Verdict::RequestChanges => "request-changes",
        }
    }
}

/// The comment and review composer's state (T3's `PullRequestComposer`).
#[derive(Default)]
pub(crate) struct Composer {
    pub(crate) open: bool,
    pub(crate) mode: ComposerMode,
    pub(crate) comment: TextEdit,
    pub(crate) summary: TextEdit,
    pub(crate) verdict: Verdict,
    pub(crate) pending: bool,
}

/// A patch's files in the order they are reviewed in, not the host's.
fn files_for_review(patch: &str) -> Vec<diff::FileDiff> {
    crate::changed_file_kind::order_for_review(diff::parse(patch), |file| file.path())
}

pub(crate) fn line_number(range: &LineRange) -> (u32, Option<u32>, Side) {
    let (a, b) = (range.start, range.end);
    let side = b.side;
    let (lo, hi) = (a.line.min(b.line), a.line.max(b.line));
    (hi, (lo != hi).then_some(lo), side)
}

impl AppState {
    pub(crate) fn pr_target_pub(&self, key: &str) -> Option<PageRef> {
        self.pr
            .tabs
            .iter()
            .find(|t| t.key() == key)
            .cloned()
            .or_else(|| self.pr_panel_ref(key))
    }

    pub(crate) fn pr_target_has_project(&self, key: &str) -> bool {
        self.pr_target_pub(key)
            .is_some_and(|t| self.workspace_root_of(None, Some(&t.project_id)).is_some())
    }

    /// A pull request opened from a thread's panel: its reference is in the key.
    pub(crate) fn pr_panel_ref(&self, key: &str) -> Option<PageRef> {
        self.pr_panel_refs.get(key).cloned()
    }

    /// The diff finished loading: parse it, keep the drafts, and mark them on their lines.
    pub(crate) fn pr_load_diff_state(&mut self, key: &str) {
        let mode = self.diff_mode();
        let wrap = self.diff_wrap;
        let Some(view) = self.pr_view_mut(key) else {
            return;
        };
        let patch = view
            .diff
            .data
            .as_ref()
            .map(|d| d.patch.clone())
            .unwrap_or_default();
        view.code.view = crate::diff_sources::fresh_diff_state(files_for_review(&patch));
        view.code.view.set_mode(mode);
        view.code.view.set_wrap(wrap);
        self.sync_pr_annotations(key);
    }

    /// Puts the open draft and the pending comments under their lines.
    pub(crate) fn sync_pr_annotations(&mut self, key: &str) {
        let Some(view) = self.pr_view_mut(key) else {
            return;
        };
        let code = &mut view.code;
        let mut annotations = vec![];
        for d in &code.drafts {
            if let Some(file) = code.view.file_index(&d.path) {
                annotations.push(Annotation::new(
                    file,
                    LineRef::new(d.side, d.line),
                    d.id.clone(),
                ));
            }
        }
        if let Some(open) = &code.open {
            annotations.push(Annotation::new(open.range.file, open.range.end, "draft"));
        }
        code.view.set_annotations(annotations);
    }

    fn begin_pr_comment(&mut self, key: &str, range: LineRange, tx: &mut Tx) {
        if let Some(view) = self.pr_view_mut(key) {
            view.code.open = Some(OpenDraft {
                range,
                edit: TextEdit::default(),
            });
        }
        self.sync_pr_annotations(key);
        tx.focus_when_shown("pr-draft-input", false);
    }

    fn cancel_pr_comment(&mut self, key: &str) {
        if let Some(view) = self.pr_view_mut(key) {
            view.code.open = None;
        }
        self.sync_pr_annotations(key);
    }

    /// "Add to review": the draft becomes a pending line comment.
    fn add_pr_comment(&mut self, key: &str) {
        let Some(view) = self.pr_view_mut(key) else {
            return;
        };
        let Some(open) = view.code.open.take() else {
            return;
        };
        let body = open.edit.text.trim().to_owned();
        let Some(file) = view.code.view.files().get(open.range.file) else {
            return;
        };
        if body.is_empty() {
            view.code.open = Some(open);
            return;
        }
        let path = file.path().to_owned();
        let (line, start, side) = line_number(&open.range);
        view.code.next_id += 1;
        let id = format!("pending-{}", view.code.next_id);
        view.code.drafts.push(DraftComment {
            id,
            path,
            start_line: start,
            line,
            side,
            body,
        });
        self.sync_pr_annotations(key);
    }

    /// "Add to agent": the lines under the open draft and its text go to a new thread.
    fn add_pr_selection_to_agent(&mut self, key: &str) {
        let Some(view) = self.pr_view_mut(key) else {
            return;
        };
        let Some(open) = view.code.open.take() else {
            return;
        };
        let request = open.edit.text.trim().to_owned();
        let picked = view
            .code
            .view
            .files()
            .get(open.range.file)
            .and_then(|file| {
                crate::review::ReviewComment::for_diff("selection", "", file, open.range, "")
            });
        let Some(picked) = picked else {
            view.code.open = Some(open);
            return;
        };
        self.sync_pr_annotations(key);
        self.pr_add_selection(
            key,
            &picked.file_path,
            &picked.range_label,
            &picked.diff,
            &request,
        );
    }

    pub(crate) fn remove_pr_comment(&mut self, key: &str, id: &str) {
        if let Some(view) = self.pr_view_mut(key) {
            view.code.drafts.retain(|d| d.id != id);
        }
        self.sync_pr_annotations(key);
    }

    fn discard_pr_comments(&mut self, key: &str) {
        if let Some(view) = self.pr_view_mut(key) {
            view.code.drafts.clear();
        }
        self.sync_pr_annotations(key);
    }

    /// Ticks or clears a file's viewed mark on GitHub, at once on screen.
    fn toggle_pr_viewed(&mut self, key: &str, path: &str) {
        let Some(target) = self.pr_target_pub(key) else {
            return;
        };
        let Some(view) = self.pr_view_mut(key) else {
            return;
        };
        let now_viewed = view.viewed.get(path).map(String::as_str) != Some("VIEWED");
        view.viewed.insert(
            path.to_owned(),
            if now_viewed { "VIEWED" } else { "UNVIEWED" }.to_owned(),
        );
        let (api, key_owned, path) = (self.pr_api(), key.to_owned(), path.to_owned());
        self.spawn_message(async move {
            let result = api.set_viewed(&target, &path, now_viewed).await;
            Incoming::Pr(Box::new(match result {
                Ok(()) => Reply::Acted {
                    key: key_owned,
                    action: "viewed",
                    result: Ok(()),
                },
                Err(e) => Reply::Acted {
                    key: key_owned,
                    action: "viewed",
                    result: Err(e),
                },
            }))
        });
    }

    /// Submits the review: the verdict, the summary and the pending line comments, pinned to the
    /// head the reader was shown.
    pub(crate) fn submit_pr_review(&mut self, key: &str) {
        let Some(target) = self.pr_target_pub(key) else {
            return;
        };
        let Some(view) = self.pr_view_mut(key) else {
            return;
        };
        if view.composer.pending {
            return;
        }
        let verdict = view.composer.verdict;
        let body = view.composer.summary.text.trim().to_owned();
        let comments: Vec<ReviewLine> = view
            .code
            .drafts
            .iter()
            .map(|d| ReviewLine {
                path: d.path.clone(),
                line: d.line as u64,
                start_line: d.start_line.map(u64::from),
                side: Some(if d.side == Side::Old { "old" } else { "new" }.to_owned()),
                body: d.body.clone(),
            })
            .collect();
        if !can_submit(verdict, &body, comments.len()) {
            return;
        }
        let head = view
            .seen_head
            .clone()
            .or_else(|| view.detail.data.as_ref().and_then(|d| d.head_sha.clone()));
        view.composer.pending = true;
        let (api, key_owned) = (self.pr_api(), key.to_owned());
        self.spawn_message(async move {
            let result = api
                .review(&target, verdict.key(), &body, comments, head)
                .await;
            Incoming::Pr(Box::new(Reply::Acted {
                key: key_owned,
                action: match verdict {
                    Verdict::Comment => "review-comment",
                    Verdict::Approve => "review-approve",
                    Verdict::RequestChanges => "review-changes",
                },
                result,
            }))
        });
    }

    /// A review finished: its text and line comments go, the pull request is read again.
    pub(crate) fn pr_review_done(&mut self, key: &str, ok: bool) {
        if let Some(view) = self.pr_view_mut(key) {
            view.composer.pending = false;
            if ok {
                view.composer.open = false;
                view.composer.summary = TextEdit::default();
                view.composer.verdict = Verdict::Comment;
                view.code.drafts.clear();
            }
        }
        self.sync_pr_annotations(key);
    }

    /// A comment on the pull request itself, optionally closing or reopening it with it.
    pub(crate) fn post_pr_comment(&mut self, key: &str, then: Option<&'static str>) {
        let Some(target) = self.pr_target_pub(key) else {
            return;
        };
        let Some(view) = self.pr_view_mut(key) else {
            return;
        };
        let body = view.composer.comment.text.trim().to_owned();
        if body.is_empty() || view.composer.pending {
            return;
        }
        view.composer.pending = true;
        view.armed = None;
        let (api, key_owned) = (self.pr_api(), key.to_owned());
        self.spawn_message(async move {
            let mut result = api.comment(&target, &body, None).await;
            if result.is_ok()
                && let Some(action) = then
            {
                let page = if action == "close" {
                    ochre_wire::pr_page_ops::PageAction::Close
                } else {
                    ochre_wire::pr_page_ops::PageAction::Reopen
                };
                result = api.act(&target, page).await;
            }
            Incoming::Pr(Box::new(Reply::Acted {
                key: key_owned,
                action: "comment",
                result,
            }))
        });
    }
}

fn can_submit(verdict: Verdict, summary: &str, comments: usize) -> bool {
    verdict == Verdict::Approve || !summary.trim().is_empty() || comments > 0
}

// ---- Views ----

/// The Code tab's controls in the tab bar: layout, and the review button.
pub(crate) fn tab_bar_extras(
    state: &AppState,
    bar: El,
    view: &DetailView,
    detail: &Detail,
    key: &str,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> El {
    let key_open = key.to_owned();
    let pending = view.code.drafts.len();
    let label = if pending > 0 {
        t!("Review ({count})", count = pending)
    } else {
        t!("Review", context = "noun, composer mode")
    };
    let layout = SegmentedControl::new(
        &[
            jsx!("Stacked", context = "diff layout"),
            jsx!("Split", context = "diff layout"),
        ],
        Some(match layout_index(view) {
            0 => 0,
            _ => 1,
        }),
    )
    .label(t!("Diff layout"))
    .fit()
    .on_pick(|state: &mut AppState, i, _| {
        state.set_diff_layout(if i == 0 {
            ochre_wire::settings::DiffLayout::Stacked
        } else {
            ochre_wire::settings::DiffLayout::Split
        });
    })
    .build(kit)
    .key("pr-diff-layout");
    let can_review = detail.state == PrState::Open || detail.state == PrState::Closed;
    let review = Button::new(label)
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .icon(&icons::MESSAGE_CIRCLE)
        .disabled(!can_review)
        .on_press(move |state: &mut AppState| {
            if let Some(v) = state.pr_view_mut(&key_open) {
                v.composer.open = true;
                v.composer.mode = if v.code.drafts.is_empty() {
                    ComposerMode::Comment
                } else {
                    ComposerMode::Review
                };
            }
        })
        .build(kit)
        .key("pr-review-open");
    let review = composer_popover(state, view, detail, key, kit, overlays, review);
    if state.compact() {
        return bar.child(review);
    }
    // One piece, so that a narrow panel moves both to a second line.
    let controls = row().grow(1.0).justify_end().gap(8.0).center_y();
    bar.child(controls.child(layout).child(review))
}

fn layout_index(view: &DetailView) -> usize {
    match view.code.view.mode() {
        DiffMode::Split => 1,
        _ => 0,
    }
}

pub(crate) fn code_tab(
    state: &AppState,
    view: &DetailView,
    detail: &Detail,
    key: &str,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> El {
    let _ = overlays;
    let message = |message: String, error: bool| {
        col()
            .key("pr-code")
            .w_full()
            .grow(1.0)
            .center()
            .gap(10.0)
            .child(
                text(message)
                    .font(kit.ty.small)
                    .color(if error {
                        kit.c.danger.fg
                    } else {
                        kit.c.text_muted
                    })
                    .wrap()
                    .max_w(420.0),
            )
    };
    if view.diff.data.is_none() {
        return match &view.diff.error {
            Some(error) => {
                let k = key.to_owned();
                message(t!("Couldn't load this diff."), true)
                    .child(
                        text(error.clone())
                            .font(kit.ty.small)
                            .color(kit.c.text_muted)
                            .wrap()
                            .max_w(420.0),
                    )
                    .child(
                        Button::new(jsx!("Retry"))
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(move |state: &mut AppState| state.load_pr_diff(&k))
                            .build(kit)
                            .key("pr-diff-retry"),
                    )
            }
            None => message(
                t!(
                    "Loading {term, select, mr {merge request} cr {change request} other {pull request}} diff...",
                    term = ochre_i18n::wording::term().icu()
                ),
                false,
            ),
        };
    }
    let files = view.code.view.files();
    if files.is_empty() {
        return message(t!("No text diff for this file."), false);
    }
    let _ = (state, detail);
    // The file list: each file's name, its counts and its viewed mark.
    let mut list = col()
        .key("pr-code-files")
        .w(220.0)
        .h_full()
        .shrink()
        .border_sides([0.0, 1.0, 0.0, 0.0], kit.c.border_muted)
        .child(
            row().w_full().h(34.0).px(10.0).center_y().child(
                text(t!(
                    "{count, plural, one {{count} file} other {{count} files}}",
                    count = files.len()
                ))
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted),
            ),
        );
    let mut rows = col()
        .key("pr-code-file-list")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::default());
    for (i, file) in files.iter().enumerate() {
        let path = file.path().to_owned();
        let mark = view.viewed.get(&path).map(String::as_str);
        let viewed = mark == Some("VIEWED");
        let changed = mark == Some("DISMISSED");
        let k = key.to_owned();
        rows = rows.child(
            row()
                .key(format!("pr-code-file-{i}"))
                .role("button")
                .label(path.clone())
                .help(path.clone())
                .focusable(true)
                .w_full()
                .h(tap(40.0))
                .px(10.0)
                .gap(8.0)
                .center_y()
                .hover(kit.c.hover)
                .fill(if view.code.selected_file == Some(i) {
                    kit.c.layer_02
                } else {
                    Color::TRANSPARENT
                })
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    if let Some(v) = state.pr_view_mut(&k) {
                        v.code.selected_file = Some(i);
                        v.code.view.scroll_to_file(i, tx);
                    }
                })
                .child(glyph(
                    if viewed { &icons::CHECK } else { &icons::FILE },
                    13.0,
                    if viewed {
                        kit.c.success.fg
                    } else {
                        kit.c.icon_muted
                    },
                ))
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .child(
                            text(path.rsplit('/').next().unwrap_or(&path).to_owned())
                                .font(kit.ty.small)
                                .color(if viewed {
                                    kit.c.text_muted
                                } else {
                                    kit.c.text_base
                                })
                                .truncate(),
                        )
                        .child(
                            text(if changed {
                                t!("Changed", context = "file changed since viewed")
                            } else {
                                format!(
                                    "+{} −{}",
                                    crate::diff_view::compact_count(file.additions() as u64),
                                    crate::diff_view::compact_count(file.deletions() as u64)
                                )
                            })
                            .font(kit.ty.small)
                            .color(if changed {
                                kit.c.warning.fg
                            } else {
                                kit.c.text_faint
                            })
                            .truncate(),
                        ),
                ),
        );
    }
    list = list.child(rows.scroll_bar(kit));

    let (k_get, k_mut, k_ann, k_head, k_comment) = (
        key.to_owned(),
        key.to_owned(),
        key.to_owned(),
        key.to_owned(),
        key.to_owned(),
    );
    let kit_ann = kit.clone();
    let kit_head = kit.clone();
    let diff_view = DiffView::new(
        move |s: &AppState| &s.pr.details[&k_get].code.view,
        move |s: &mut AppState| {
            &mut s
                .pr
                .details
                .get_mut(&k_mut)
                .expect("mounted pr diff")
                .code
                .view
        },
    )
    .key(format!("pr-diff-{key}"))
    .scroll_bar(true)
    .annotation(move |s: &AppState, a: &Annotation| annotation_card(s, &k_ann, &a.id, &kit_ann))
    .header_actions(move |s: &AppState, file: usize| viewed_toggle(s, &k_head, file, &kit_head))
    .on_comment(move |state: &mut AppState, lines, tx: &mut Tx| {
        state.begin_pr_comment(&k_comment, lines, tx)
    })
    .build(state, &crate::theme::diff_kit(kit));
    let _ = detail;
    row()
        .key("pr-code")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        // The diff names each file itself; a compact window has no room to list them beside it.
        .children((!state.compact()).then_some(list))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .min_h(0.0)
                .child(diff_view)
                .children(view.diff.data.as_ref().filter(|d| d.more).map(|_| {
                    let k = key.to_owned();
                    let loading = view.diff_more_loading;
                    row().w_full().py(10.0).center().child(
                        Button::new(if loading {
                            t!("Loading more files...")
                        } else {
                            t!("Load more files")
                        })
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .disabled(loading)
                        .on_press(move |state: &mut AppState| state.load_more_pr_diff(&k))
                        .build(kit)
                        .key("pr-load-more-files"),
                    )
                })),
        )
}

fn viewed_toggle(state: &AppState, key: &str, file: usize, kit: &Kit) -> El {
    let Some(view) = state.pr.details.get(key) else {
        return el();
    };
    let Some(f) = view.code.view.files().get(file) else {
        return el();
    };
    let path = f.path().to_owned();
    let mark = view.viewed.get(&path).map(String::as_str);
    let viewed = mark == Some("VIEWED");
    let k = key.to_owned();
    let p = path.clone();
    row()
        .key(format!("pr-viewed-{file}"))
        .role("checkbox")
        .label(t!("Viewed"))
        .checked(viewed)
        .focusable(true)
        .h(24.0)
        .px(6.0)
        .gap(5.0)
        .center_y()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press(move |state: &mut AppState| state.toggle_pr_viewed(&k, &p))
        .child(glyph(
            if viewed {
                &icons::CHECK
            } else {
                &icons::SQUARE
            },
            13.0,
            if viewed {
                kit.c.success.fg
            } else {
                kit.c.icon_muted
            },
        ))
        .child(
            text(if mark == Some("DISMISSED") {
                t!("Changed", context = "file changed since viewed")
            } else {
                t!("Viewed", context = "file marked as viewed")
            })
            .font(kit.ty.small)
            .color(kit.c.text_muted),
        )
}

fn annotation_card(state: &AppState, key: &str, id: &str, kit: &Kit) -> El {
    let Some(view) = state.pr.details.get(key) else {
        return el();
    };
    if id == "draft" {
        return draft_card(state, view, key, kit);
    }
    let Some(d) = view.code.drafts.iter().find(|d| d.id == id) else {
        return el();
    };
    let (k, did) = (key.to_owned(), d.id.clone());
    row()
        .key(format!("pr-pending-{id}"))
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .fill(kit.c.text_accent.alpha(0.045))
        .border_sides([0.0, 0.0, 0.0, 2.0], kit.c.text_accent.alpha(0.55))
        .child(glyph(
            &icons::MESSAGE_CIRCLE,
            14.0,
            kit.c.text_accent.alpha(0.7),
        ))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(t!("Pending"))
                        .font(kit.ty.small)
                        .color(kit.c.text_faint),
                )
                .child(
                    text(d.body.clone())
                        .font(kit.ty.ui)
                        .color(kit.c.text_base)
                        .wrap(),
                ),
        )
        .child(
            el().key(format!("pr-pending-delete-{id}"))
                .role("button")
                .label(t!("Delete comment"))
                .focusable(true)
                .size(tap(24.0), tap(24.0))
                .center()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| state.remove_pr_comment(&k, &did))
                .child(glyph(&icons::TRASH, 13.0, kit.c.icon_muted)),
        )
}

fn draft_card(state: &AppState, view: &DetailView, key: &str, kit: &Kit) -> El {
    let Some(open) = &view.code.open else {
        return el();
    };
    let (line, start, _) = line_number(&open.range);
    let range = match start {
        Some(s) => format!("L{s} to L{line}"),
        None => format!("L{line}"),
    };
    let empty = open.edit.text.trim().is_empty();
    let (k_edit, k_key, k_cancel, k_add, k_agent) = (
        key.to_owned(),
        key.to_owned(),
        key.to_owned(),
        key.to_owned(),
        key.to_owned(),
    );
    col()
        .key("pr-draft")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .fill(kit.c.bg_base)
        .keeps_text_selection()
        .child(
            TextArea::new(&open.edit)
                .label(t!("Comment on lines {rangeLabel}", rangeLabel = range))
                .placeholder(t!("Add a comment…"))
                .width(None)
                .auto_grow(2, 8)
                .on_edit(move |state: &mut AppState| {
                    &mut state
                        .pr
                        .details
                        .get_mut(&k_edit)
                        .expect("mounted pr diff")
                        .code
                        .open
                        .get_or_insert_with(|| OpenDraft {
                            range: LineRange::line(0, LineRef::new(Side::New, 1)),
                            edit: TextEdit::default(),
                        })
                        .edit
                })
                .on_key(move |state: &mut AppState, event, _| match event.key {
                    Key::Escape => {
                        state.cancel_pr_comment(&k_key);
                        true
                    }
                    Key::Enter if event.mods.ctrl || event.mods.cmd => {
                        state.add_pr_comment(&k_key);
                        true
                    }
                    _ => false,
                })
                .build(kit)
                .key("pr-draft-input"),
        )
        .child(
            // T3's `flex flex-wrap`: the hint leads and takes the slack, the dictation capsule
            // and buttons follow, and a narrow draft wraps them instead of overlapping.
            row()
                .w_full()
                .gap(4.0)
                .center_y()
                .flex_wrap()
                .child(
                    text(jsx!("⌘/Ctrl Enter to send"))
                        .font(kit.ty.small)
                        .color(kit.c.text_faint)
                        .grow(1.0),
                )
                .children(crate::voice_pill::controls(
                    state,
                    kit,
                    &crate::voice_ui::Target::PrLine(key.to_owned()),
                ))
                .child(
                    Button::new(jsx!("Cancel"))
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |state: &mut AppState| state.cancel_pr_comment(&k_cancel))
                        .build(kit)
                        .key("pr-draft-cancel"),
                )
                .child(
                    Button::new(t!("Add to agent"))
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |state: &mut AppState| {
                            state.add_pr_selection_to_agent(&k_agent)
                        })
                        .build(kit)
                        .key("pr-draft-agent"),
                )
                .child(
                    Button::new(t!("Add to review"))
                        .disabled(empty)
                        .on_press(move |state: &mut AppState| state.add_pr_comment(&k_add))
                        .build(kit)
                        .key("pr-draft-add"),
                ),
        )
}

/// The comment and review composer (T3's `PullRequestComposer`, a dialog here).
/// T3's composer popover, anchored to the Review button: Comment and Review in one surface.
fn composer_popover(
    state: &AppState,
    view: &DetailView,
    detail: &Detail,
    key: &str,
    kit: &Kit,
    overlays: &mut Vec<El>,
    trigger: El,
) -> El {
    let composer = &view.composer;
    let pending_comments = view.code.drafts.len();
    let (k_mode, k_close) = (key.to_owned(), key.to_owned());
    let modes = [
        t!("Comment", context = "noun, composer mode"),
        if pending_comments > 0 {
            t!("Review ({count})", count = pending_comments)
        } else {
            t!("Review", context = "noun, composer mode")
        },
    ];
    let mode_control = SegmentedControl::new(
        &modes,
        Some(match composer.mode {
            ComposerMode::Comment => 0,
            ComposerMode::Review => 1,
        }),
    )
    .label(t!("Composer mode"))
    .fit()
    .on_pick(move |state: &mut AppState, i, _| {
        if let Some(v) = state.pr_view_mut(&k_mode) {
            v.composer.mode = if i == 0 {
                ComposerMode::Comment
            } else {
                ComposerMode::Review
            };
        }
    })
    .build(kit)
    .key("pr-composer-mode");
    let body = match composer.mode {
        ComposerMode::Comment => comment_form(state, view, detail, key, kit),
        ComposerMode::Review => review_form(state, view, detail, key, kit),
    };
    // T3's popover is 520 points wide; the kit's default clamps at 320.
    let mut wide = kit.clone();
    wide.metrics.popover = Some(rune_kit::PopoverMetrics {
        min_width: 520.0,
        max_width: 520.0,
    });
    rune_kit::Popover::new("pr-composer")
        .label(t!(
            "{term, select, mr {Merge request} cr {Change request} other {Pull request}} composer",
            term = ochre_i18n::wording::term().icu()
        ))
        .trigger(trigger)
        .placement(rune_kit::Placement::BottomEnd)
        .open(composer.open)
        .on_close(move |state: &mut AppState| {
            if let Some(v) = state.pr_view_mut(&k_close) {
                v.composer.open = false;
            }
        })
        .child(
            col()
                .w_full()
                .gap(10.0)
                .child(row().w_full().gap(8.0).center_y().child(mode_control))
                .child(body),
        )
        .build(&wide, overlays)
}

fn comment_form(state: &AppState, view: &DetailView, detail: &Detail, key: &str, kit: &Kit) -> El {
    let c = &view.composer;
    let empty = c.comment.text.trim().is_empty();
    let k_edit = key.to_owned();
    let (k_post, k_then) = (key.to_owned(), key.to_owned());
    let open = detail.state == PrState::Open;
    let closed = detail.state == PrState::Closed;
    let armed = view.armed.is_some_and(|(a, _)| a == "comment-close");
    let mut actions = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .children(crate::voice_pill::controls(
            state,
            kit,
            &crate::voice_ui::Target::PrComment(key.to_owned()),
        ))
        .child(el().grow(1.0));
    if open || closed {
        let then: &'static str = if open { "close" } else { "reopen" };
        actions = actions.child(
            Button::new(if c.pending {
                if open {
                    t!("Closing...")
                } else {
                    t!("Reopening...")
                }
            } else if open {
                if armed {
                    t!("Confirm close?")
                } else {
                    jsx!("Close with comment")
                }
            } else {
                t!("Reopen with comment")
            })
            .variant(if open {
                ButtonVariant::Danger
            } else {
                ButtonVariant::Outline
            })
            .control_size(ControlSize::Small)
            .disabled(empty || c.pending)
            .on_press(move |state: &mut AppState| {
                let clock = state.clock;
                if then == "close" {
                    let ready = state
                        .pr_view_mut(&k_then)
                        .is_some_and(|v| v.armed.is_some_and(|(a, _)| a == "comment-close"));
                    if !ready {
                        if let Some(v) = state.pr_view_mut(&k_then) {
                            v.armed = Some(("comment-close", clock));
                        }
                        return;
                    }
                }
                state.post_pr_comment(&k_then, Some(then));
            })
            .build(kit)
            .key("pr-comment-then"),
        );
    }
    actions = actions.child(
        Button::new(if c.pending {
            t!("Posting...")
        } else {
            t!("Comment", context = "verb, submit button")
        })
        .control_size(ControlSize::Small)
        .disabled(empty || c.pending)
        .on_press(move |state: &mut AppState| state.post_pr_comment(&k_post, None))
        .build(kit)
        .key("pr-comment-post"),
    );
    col()
        .w_full()
        .gap(8.0)
        .child(
            TextArea::new(&c.comment)
                .label(t!(
                    "Comment on {term, select, mr {merge request} cr {change request} other {pull request}}",
                    term = ochre_i18n::wording::term().icu()
                ))
                .placeholder(t!("Leave a comment"))
                .width(None)
                .auto_grow(4, 10)
                .on_edit(move |state: &mut AppState| {
                    &mut state
                        .pr
                        .details
                        .get_mut(&k_edit)
                        .expect("mounted pr")
                        .composer
                        .comment
                })
                .build(kit)
                .key("pr-comment-input"),
        )
        .child(actions)
}

/// T3's `ApprovalNote`.
pub(crate) fn approval_note() -> String {
    jsx!(
        "Without write access, your approval is visible but doesn't count toward required reviews."
    )
}

fn review_form(state: &AppState, view: &DetailView, detail: &Detail, key: &str, kit: &Kit) -> El {
    let c = &view.composer;
    let pending = view.code.drafts.len();
    let can_verdict = !detail.permissions.author;
    let verdict = if can_verdict {
        c.verdict
    } else {
        Verdict::Comment
    };
    let ok = can_submit(verdict, &c.summary.text, pending);
    let placeholder = if ok || verdict == Verdict::Approve {
        t!("Summarize your review (optional)")
    } else {
        t!("Summarize your review or add line comments")
    };
    let (k_edit, k_submit, k_verdict, k_discard) = (
        key.to_owned(),
        key.to_owned(),
        key.to_owned(),
        key.to_owned(),
    );
    let mut verdict_labels = vec![
        t!("Comment", context = "review verdict"),
        t!("Approve", context = "review verdict"),
    ];
    let mut verdicts = vec![Verdict::Comment, Verdict::Approve];
    // GitLab has no request-changes verdict.
    if detail.forge.capabilities().request_changes {
        verdict_labels.push(t!("Request changes"));
        verdicts.push(Verdict::RequestChanges);
    }
    let mut actions = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .justify_end()
        .children(crate::voice_pill::controls(
            state,
            kit,
            &crate::voice_ui::Target::PrReview(key.to_owned()),
        ));
    if pending > 0 {
        actions = actions.child(
            el().key("pr-review-discard")
                .role("button")
                .label(t!("Discard pending line comments"))
                .help(t!("Discard pending line comments"))
                .focusable(true)
                .size(tap(24.0), tap(24.0))
                .center()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| state.discard_pr_comments(&k_discard))
                .child(glyph(&icons::TRASH, 13.0, kit.c.icon_muted)),
        );
    }
    actions = actions.child(el().grow(1.0));
    if can_verdict {
        actions = actions.child(
            SegmentedControl::new(&verdict_labels, verdicts.iter().position(|v| *v == verdict))
                .label(t!("Review verdict"))
                .fit()
                .on_pick(move |state: &mut AppState, i, _| {
                    if let Some(v) = state.pr_view_mut(&k_verdict) {
                        v.composer.verdict = verdicts[i];
                    }
                })
                .build(kit)
                .key("pr-review-verdict"),
        );
    }
    actions = actions.child(
        Button::new(if c.pending {
            t!("Submitting...")
        } else {
            t!("Submit review")
        })
        .control_size(ControlSize::Small)
        .disabled(!ok || c.pending)
        .on_press(move |state: &mut AppState| state.submit_pr_review(&k_submit))
        .build(kit)
        .key("pr-review-submit"),
    );
    col()
        .w_full()
        .gap(8.0)
        .child(
            TextArea::new(&c.summary)
                .label(t!("Review summary"))
                .placeholder(placeholder)
                .width(None)
                .auto_grow(3, 10)
                .on_edit(move |state: &mut AppState| {
                    &mut state
                        .pr
                        .details
                        .get_mut(&k_edit)
                        .expect("mounted pr")
                        .composer
                        .summary
                })
                .build(kit)
                .key("pr-review-summary"),
        )
        .children(
            (detail.permissions.approval_advisory && verdict == Verdict::Approve).then(|| {
                text(approval_note())
                    .key("pr-approval-note")
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap()
            }),
        )
        .child(actions)
}

#[allow(dead_code)]
fn unused(_: DetailTab) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_diffs_files_come_in_review_order() {
        let file = |path: &str| {
            format!(
                "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-a\n+b\n"
            )
        };
        let patch = ["Cargo.lock", "src/a.test.ts", "src/b.ts", "docs/x.md"]
            .map(file)
            .concat();
        let files = files_for_review(&patch);
        let paths: Vec<&str> = files.iter().map(|f| f.path()).collect();
        // The test joins its folder; the lockfile stays last.
        assert_eq!(
            paths,
            ["docs/x.md", "src/b.ts", "src/a.test.ts", "Cargo.lock"]
        );
    }
}
