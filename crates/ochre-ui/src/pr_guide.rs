//! The detail's Guide tab (T3's `PullRequestGuideTab.tsx` and `guide/*`): the tour an agent wrote
//! through the change, stop by stop. A rail lists the stops; the open stop shows its title,
//! summary, what to judge, the code excerpts (read from the pull request's diff), the other
//! files, notes lettered on the excerpt lines, and questions to hand to an agent.

use std::collections::BTreeSet;

use ochre_i18n::{jsx, t};
use ochre_wire::pr_handoff::{HandoffPr, StopContext};
use ochre_wire::review_guide::{
    Excerpt, Guide, GuideResult, LineKind, Note, Run, Stop, excerpt_lines,
};
use rune::{Color, El, ScrollSpec, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, ScrollBar as _};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::layout::tap;
use crate::pr_detail::{DetailTab, DetailView};
use crate::pr_page::Reply;
use crate::view::glyph;

/// How often a running guide is asked about (T3 polls its query the same way).
const POLL_SECS: f64 = 3.0;

/// Where the reader is in the tour (T3's `GuideProgress`).
#[derive(Default)]
pub(crate) struct GuideUi {
    pub(crate) position: usize,
    pub(crate) seen: BTreeSet<usize>,
    /// "Write guide" was pressed and the start has not answered yet.
    pub(crate) starting: bool,
    pub(crate) next_poll: f64,
    /// The `generated_at` of the guide the reader was last told about.
    pub(crate) announced: Option<String>,
    /// Whether the last read showed a run in flight (to announce its end).
    pub(crate) was_running: bool,
    /// A comment being written under a line of an excerpt (T3's `ExcerptCommenting`).
    pub(crate) draft: Option<Box<ExcerptDraft>>,
}

pub(crate) struct ExcerptDraft {
    /// The stop's excerpt and the line number on the excerpt's side.
    pub(crate) excerpt: usize,
    pub(crate) line: u64,
    pub(crate) edit: rune::TextEdit,
}

impl DetailView {
    pub(crate) fn guide_running(&self) -> bool {
        self.guide_ui.starting
            || matches!(
                self.guide.data.as_ref().and_then(|g| g.run.as_ref()),
                Some(Run::Running { .. })
            )
    }

    pub(crate) fn guide_written(&self) -> bool {
        self.guide.data.as_ref().is_some_and(|g| g.guide.is_some())
    }
}

fn stale(result: &GuideResult) -> bool {
    match (&result.guide, &result.current_head_sha) {
        (Some(g), Some(head)) => g.head_sha != *head,
        _ => false,
    }
}

/// A failure that is about the head the pull request has now (an older one is not news).
fn failure(result: &GuideResult) -> Option<&str> {
    match (&result.run, &result.current_head_sha) {
        (
            Some(Run::Failed {
                head_sha, detail, ..
            }),
            Some(head),
        ) if head_sha == head => Some(detail),
        _ => None,
    }
}

impl AppState {
    pub(crate) fn load_pr_guide(&mut self, key: &str) {
        let Some(target) = self.pr_target_pub(key) else {
            return;
        };
        let Some(view) = self.pr_view_mut(key) else {
            return;
        };
        view.guide.loading = true;
        let (api, key_owned) = (self.pr_api(), key.to_owned());
        self.spawn_message(async move {
            Incoming::Pr(Box::new(Reply::Guide {
                key: key_owned,
                result: api.guide_get(&target).await.map(Box::new),
            }))
        });
    }

    /// "Write guide" / "Rewrite": starts a run and reads its state until it ends.
    pub(crate) fn write_pr_guide(&mut self, key: &str) {
        let Some(target) = self.pr_target_pub(key) else {
            return;
        };
        let Some(view) = self.pr_view_mut(key) else {
            return;
        };
        if view.guide_running() {
            return;
        }
        view.guide_ui.starting = true;
        let (api, key_owned) = (self.pr_api(), key.to_owned());
        self.spawn_message(async move {
            Incoming::Pr(Box::new(Reply::GuideStarted {
                key: key_owned,
                result: api
                    .guide_generate(&target)
                    .await
                    .map(|(result, _)| Box::new(result)),
            }))
        });
    }

    pub(crate) fn pr_guide_reply(&mut self, reply: Reply) {
        match reply {
            Reply::GuideStarted { key, result } => {
                let error = result.as_ref().err().cloned();
                if let Some(view) = self.pr_view_mut(&key) {
                    view.guide_ui.starting = false;
                    if let Ok(started) = result {
                        view.guide_ui.was_running = true;
                        view.guide.data = Some(started);
                        view.guide.error = None;
                    }
                }
                if let Some(error) = error {
                    self.toast(
                        t!("Could not start a review guide"),
                        Some(error),
                        true,
                        ochre_wire::source_control::Cta::None,
                    );
                }
            }
            Reply::Guide { key, result } => {
                let title = self
                    .pr
                    .details
                    .get(&key)
                    .and_then(|v| v.detail.data.as_ref().map(|d| d.title.clone()));
                let Some(view) = self.pr_view_mut(&key) else {
                    return;
                };
                let was_running = view.guide_ui.was_running;
                let announced = view.guide_ui.announced.clone();
                let shown = view.tab == DetailTab::Guide;
                view.guide.loading = false;
                match result {
                    Ok(now) => {
                        let running = matches!(now.run, Some(Run::Running { .. }));
                        view.guide_ui.was_running = running;
                        let written = now
                            .guide
                            .as_ref()
                            .map(|g| g.generated_at.clone())
                            .filter(|at| Some(at) != announced.as_ref());
                        let failed = failure(&now).map(str::to_owned);
                        if was_running && !running {
                            if let Some(at) = &written {
                                view.guide_ui.announced = Some(at.clone());
                            }
                            // The reader on the tab sees it appear; anyone else is told.
                            if !shown {
                                let name = title.unwrap_or_default();
                                let (heading, body, error) = match (&written, failed) {
                                    (_, Some(detail)) => (
                                        t!("Review guide failed"),
                                        format!("{name}: {detail}"),
                                        true,
                                    ),
                                    (Some(_), None) => (t!("Review guide ready"), name, false),
                                    (None, None) => return,
                                };
                                view.guide.data = Some(now);
                                view.guide.error = None;
                                self.toast(
                                    heading,
                                    Some(body),
                                    error,
                                    ochre_wire::source_control::Cta::None,
                                );
                                return;
                            }
                        }
                        let head = now.guide.as_ref().map(|g| g.head_sha.clone());
                        view.guide.data = Some(now);
                        view.guide.error = None;
                        // A guide reopened where the reader left it, if it is for the same head.
                        let fresh = view.guide_ui.position == 0 && view.guide_ui.seen.is_empty();
                        if let (true, Some(head)) = (fresh, head)
                            && let Some((position, seen)) = self
                                .pr
                                .guide_progress
                                .get(&format!("{key}:{head}"))
                                .cloned()
                            && let Some(view) = self.pr_view_mut(&key)
                        {
                            view.guide_ui.position = position;
                            view.guide_ui.seen = seen;
                        }
                    }
                    Err(error) => view.guide.error = Some(error),
                }
            }
            _ => {}
        }
    }

    /// Polls a guide while a run is going.
    pub(crate) fn pr_guide_tick(&mut self, clock: f64, tx: &mut rune::Tx) {
        let mut due = vec![];
        for (key, view) in &mut self.pr.details {
            if view.guide_running() && !view.guide_ui.starting {
                let fire = clock >= view.guide_ui.next_poll;
                crate::app::wake_every(clock, &mut view.guide_ui.next_poll, POLL_SECS, tx);
                if fire && !view.guide.loading {
                    due.push(key.clone());
                }
            }
        }
        for key in due {
            self.load_pr_guide(&key);
        }
    }

    /// Hands a prompt to a new thread in the pull request's project (T3's "Ask in a thread").
    pub(crate) fn pr_handoff(&mut self, key: &str, prompt: String) {
        let Some(project) = self.pr_target_pub(key).map(|t| t.project_id) else {
            return;
        };
        self.close_pr_page();
        self.new_thread(project);
        self.cs_mut().edit.replace_text(&prompt);
        self.composer_changed();
        self.toast(
            t!("Asked in a thread"),
            Some(t!(
                "The question is in the composer. Read it over, then send."
            )),
            false,
            ochre_wire::source_control::Cta::None,
        );
    }

    pub(crate) fn handoff_pr(&self, key: &str) -> Option<HandoffPr> {
        let detail = self.pr.details.get(key)?.detail.data.as_deref()?;
        Some(HandoffPr {
            number: detail.number,
            title: detail.title.clone(),
            url: detail.url.clone(),
            head_branch: detail.head_branch.clone(),
            base_branch: detail.base_branch.clone(),
        })
    }

    fn ask_about_stop(&mut self, key: &str, index: usize, question: &str) {
        let (Some(pr), Some(guide)) = (
            self.handoff_pr(key),
            self.pr
                .details
                .get(key)
                .and_then(|v| v.guide.data.as_ref().and_then(|g| g.guide.clone())),
        ) else {
            return;
        };
        let Some(stop) = guide.stops.get(index) else {
            return;
        };
        let context = StopContext {
            index,
            title: &stop.title,
            summary: &stop.summary,
            attention: stop.attention.as_ref().map(|a| a.note.as_str()),
            excerpts: stop
                .excerpts
                .iter()
                .map(|e| (e.path.as_str(), e.side == "old", e.start, e.end))
                .collect(),
        };
        let prompt = ochre_wire::pr_handoff::ask_about_stop(&pr, &context, question);
        self.pr_handoff(key, prompt);
    }

    fn guide_step(&mut self, key: &str, to: usize) {
        if let Some(view) = self.pr_view_mut(key) {
            let from = view.guide_ui.position;
            if to > from {
                view.guide_ui.seen.insert(from);
            }
            view.guide_ui.position = to;
        }
    }
}

fn attention_label(kind: &str) -> String {
    match kind {
        "tradeoff" => t!("A tradeoff to weigh"),
        "contract" => t!("A contract to check"),
        "product" => t!("A product call"),
        "risk" => t!("A risk to judge"),
        _ => t!("An accessibility call"),
    }
}

fn notice(title: String, body: String, actions: Vec<El>, kit: &Kit) -> El {
    col()
        .key("pr-guide")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .center()
        .gap(8.0)
        .child(
            text(title)
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .wrap(),
        )
        .child(
            text(body)
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap()
                .max_w(440.0),
        )
        .children(actions)
}

fn write_button(key: &str, label: String, running: bool, kit: &Kit) -> El {
    let k = key.to_owned();
    let mut b = Button::new(if running {
        t!("Reading the change...")
    } else {
        label
    })
    .variant(ButtonVariant::Outline)
    .control_size(ControlSize::Small);
    if !running {
        b = b.on_press(move |state: &mut AppState| state.write_pr_guide(&k));
    }
    b.build(kit).key("pr-guide-write")
}

/// The Guide tab.
pub(crate) fn guide_tab(
    state: &AppState,
    view: &DetailView,
    key: &str,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> El {
    let _ = overlays;
    let running = view.guide_running();
    let can_write = true;
    let Some(result) = view.guide.data.as_deref() else {
        if let Some(error) = &view.guide.error {
            return notice(
                t!("Could not write a review guide"),
                error.clone(),
                vec![],
                kit,
            );
        }
        return notice(t!("Loading..."), String::new(), vec![], kit);
    };
    let failed = failure(result);
    let Some(guide) = result.guide.as_ref() else {
        let (title, body) = if running {
            (
                t!("Writing a review guide"),
                t!(
                    "An agent is reading the change. A large one takes a few minutes. You can leave; you will be told when it is ready."
                ),
            )
        } else if failed.is_some() {
            (
                t!("Could not write a review guide"),
                t!("Check the review guide model in Settings → Commits & pull requests."),
            )
        } else {
            (
                t!("No review guide yet"),
                t!(
                    "A guide is a tour of the change: stops through the code in reading order, with the calls only a maintainer can make."
                ),
            )
        };
        let mut actions = vec![];
        if can_write {
            actions.push(write_button(
                key,
                if failed.is_some() {
                    t!("Try again")
                } else {
                    t!("Write guide")
                },
                running,
                kit,
            ));
        }
        if let (Some(detail), false) = (failed, running) {
            actions.push(
                text(detail.to_owned())
                    .font(kit.ty.mono)
                    .color(kit.c.text_muted)
                    .wrap()
                    .max_w(520.0),
            );
        }
        return notice(title, body, actions, kit);
    };
    tour(
        state, view, key, guide, result, running, failed, can_write, kit,
    )
}

#[allow(clippy::too_many_arguments)]
fn tour(
    state: &AppState,
    view: &DetailView,
    key: &str,
    guide: &Guide,
    result: &GuideResult,
    running: bool,
    failed: Option<&str>,
    can_write: bool,
    kit: &Kit,
) -> El {
    let count = guide.stops.len();
    let position = view.guide_ui.position.min(count.saturating_sub(1));
    // The rail.
    let mut rail = col()
        .key("pr-guide-rail")
        .w(240.0)
        .shrink()
        .h_full()
        .gap(2.0)
        .px(12.0)
        .py(12.0)
        .border_sides([0.0, 1.0, 0.0, 0.0], kit.c.border_muted)
        .child(
            text(t!(
                "{total, plural, one {{reviewed} of {total} read} other {{reviewed} of {total} read}}",
                reviewed = view.guide_ui.seen.len(),
                total = count
            ))
            .font(kit.ty.small)
            .color(kit.c.text_muted),
        );
    for (i, stop) in guide.stops.iter().enumerate() {
        let k = key.to_owned();
        let seen = view.guide_ui.seen.contains(&i);
        let files = stop_files(stop);
        let mut detail = row().gap(6.0).center_y().wrap();
        if stop.attention.is_some() {
            detail = detail.child(
                el().px(6.0)
                    .py(1.0)
                    .radius(kit.radius.md)
                    .fill(kit.c.warning.bg)
                    .child(
                        text(t!("Look closely"))
                            .font(kit.ty.small)
                            .color(kit.c.warning.fg),
                    ),
            );
        }
        detail = detail.child(
            text(if files == 0 {
                t!("Context, no code")
            } else {
                t!(
                    "{count, plural, one {{count} file} other {{count} files}}",
                    count = files
                )
            })
            .font(kit.ty.small)
            .color(kit.c.text_muted),
        );
        rail = rail.child(
            row()
                .key(format!("pr-guide-stop-{i}"))
                .role("button")
                .label(stop.title.clone())
                .focusable(true)
                .w_full()
                .px(8.0)
                .py(6.0)
                .gap(8.0)
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .fill(if i == position {
                    kit.c.layer_02
                } else {
                    Color::TRANSPARENT
                })
                .on_press(move |state: &mut AppState| state.guide_step(&k, i))
                .child(
                    el().size(20.0, 20.0)
                        .center()
                        .shrink()
                        .radius(10.0)
                        .border(
                            1.0,
                            if seen {
                                kit.c.success.border
                            } else {
                                kit.c.border_base
                            },
                        )
                        .child(if seen {
                            glyph(&icons::CHECK, 11.0, kit.c.success.fg)
                        } else {
                            text((i + 1).to_string())
                                .font(kit.ty.small)
                                .color(kit.c.text_muted)
                        }),
                )
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(stop.title.clone())
                                .font(kit.ty.small)
                                .color(kit.c.text_base)
                                .wrap(),
                        )
                        .child(detail),
                ),
        );
    }

    // The banner above the open stop.
    let mut main = col()
        .key("pr-guide-main")
        .w_full()
        .gap(14.0)
        .px(24.0)
        .py(16.0);
    if running || stale(result) || failed.is_some() {
        let message = if running {
            t!("Rewriting this guide. You will be told when the new one is ready.")
        } else if let Some(detail) = failed {
            format!(
                "{} {detail}",
                t!(
                    "Could not rewrite this guide. Check the review guide model in Settings → Commits & pull requests."
                )
            )
        } else {
            t!("Written before the latest push.")
        };
        let mut banner = row()
            .key("pr-guide-banner")
            .w_full()
            .px(12.0)
            .py(8.0)
            .gap(8.0)
            .center_y()
            .radius(kit.radius.md)
            .fill(if running {
                kit.c.layer_02
            } else {
                kit.c.warning.bg
            })
            .child(glyph(
                &icons::ALERT,
                14.0,
                if running {
                    kit.c.icon_muted
                } else {
                    kit.c.warning.fg
                },
            ))
            .child(
                text(message)
                    .font(kit.ty.small)
                    .color(kit.c.text_base)
                    .wrap()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            );
        if !running && can_write {
            banner = banner.child(write_button(key, t!("Rewrite"), false, kit));
        }
        main = main.child(banner);
    }
    if let Some(stop) = guide.stops.get(position) {
        main = main.child(stop_view(state, view, key, guide, stop, position, kit));
    } else {
        main = main.child(
            text(t!("This change has no files to tour."))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
    }
    row()
        .key("pr-guide")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(
            col()
                .w(240.0)
                .shrink()
                .h_full()
                .scroll(ScrollSpec::default())
                .child(rail)
                .scroll_bar(kit),
        )
        .child(
            col()
                .key("pr-guide-scroll")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .h_full()
                .scroll(ScrollSpec::default())
                .child(main)
                .scroll_bar(kit),
        )
}

fn stop_files(stop: &Stop) -> usize {
    let mut paths: BTreeSet<&str> = stop.excerpts.iter().map(|e| e.path.as_str()).collect();
    paths.extend(stop.files.iter().map(|f| f.path.as_str()));
    paths.len()
}

/// A note's marker: A to Z, then its number.
fn marker(index: usize) -> String {
    if index < 26 {
        char::from(b'A' + index as u8).to_string()
    } else {
        (index + 1).to_string()
    }
}

fn marker_dot(label: &str, kit: &Kit) -> El {
    el().size(18.0, 18.0)
        .center()
        .shrink()
        .radius(9.0)
        .fill(kit.c.info.bg)
        .child(
            text(label.to_owned())
                .font(kit.ty.small)
                .color(kit.c.info.fg),
        )
}

fn stop_view(
    state: &AppState,
    view: &DetailView,
    key: &str,
    guide: &Guide,
    stop: &Stop,
    position: usize,
    kit: &Kit,
) -> El {
    let count = guide.stops.len();
    let k_prev = key.to_owned();
    let k_next = key.to_owned();
    let mut step_prev = Button::new(t!("Previous stop"))
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small);
    if position > 0 {
        step_prev =
            step_prev.on_press(move |state: &mut AppState| state.guide_step(&k_prev, position - 1));
    }
    let mut step_next = Button::new(t!("Next stop"))
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small);
    if position + 1 < count {
        step_next =
            step_next.on_press(move |state: &mut AppState| state.guide_step(&k_next, position + 1));
    }
    let mut body = col().w_full().gap(14.0).child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                text(t!(
                    "Stop {index} of {total}",
                    index = position + 1,
                    total = count
                ))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .grow(1.0),
            )
            .child(step_prev.build(kit).key("pr-guide-prev"))
            .child(step_next.build(kit).key("pr-guide-next")),
    );
    body = body.child(
        col()
            .w_full()
            .gap(6.0)
            .child(
                text(stop.title.clone())
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base)
                    .wrap(),
            )
            .children(
                (!stop.summary.trim().is_empty())
                    .then(|| crate::pr_tabs::markdown_pub(&stop.summary, kit)),
            ),
    );
    if let Some(attention) = &stop.attention {
        body = body.child(
            row()
                .key("pr-guide-attention")
                .w_full()
                .px(12.0)
                .py(10.0)
                .gap(10.0)
                .radius(kit.radius.md)
                .border(1.0, kit.c.border_base)
                .child(glyph(&icons::EYE, 15.0, kit.c.icon_muted))
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            text(attention_label(&attention.kind))
                                .font(kit.ty.small_medium)
                                .color(kit.c.text_base),
                        )
                        .child(crate::pr_tabs::markdown_pub(&attention.note, kit)),
                ),
        );
    }
    // Notes get letters in the order the stop lists them.
    let lettered: Vec<(String, &Note)> = stop
        .notes
        .iter()
        .enumerate()
        .map(|(i, n)| (marker(i), n))
        .collect();
    let patch = view.diff.data.as_ref().map(|d| d.patch.as_str());
    for (i, excerpt) in stop.excerpts.iter().enumerate() {
        body = body.child(excerpt_view(state, key, excerpt, i, patch, &lettered, kit));
    }
    if !lettered.is_empty() {
        let mut notes = col().key("pr-guide-notes").w_full().gap(10.0).child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    text(t!("Notes on this stop"))
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base)
                        .grow(1.0),
                )
                .child(
                    text(t!(
                        "{count, plural, one {{count} note} other {{count} notes}}",
                        count = lettered.len()
                    ))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
                ),
        );
        for (letter, note) in &lettered {
            let file = note.path.rsplit('/').next().unwrap_or(&note.path);
            notes = notes.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(marker_dot(letter, kit))
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                row()
                                    .gap(8.0)
                                    .center_y()
                                    .wrap()
                                    .child(
                                        text(note.title.clone())
                                            .font(kit.ty.small_medium)
                                            .color(kit.c.text_base),
                                    )
                                    .child(
                                        text(format!("{file}:{}", note.line))
                                            .font(kit.ty.mono)
                                            .color(kit.c.text_muted),
                                    ),
                            )
                            .children(
                                (!note.body.trim().is_empty())
                                    .then(|| crate::pr_tabs::markdown_pub(&note.body, kit)),
                            ),
                    ),
            );
        }
        body = body.child(notes);
    }
    let excerpted: BTreeSet<&str> = stop.excerpts.iter().map(|e| e.path.as_str()).collect();
    let others: Vec<_> = stop
        .files
        .iter()
        .filter(|f| !excerpted.contains(f.path.as_str()))
        .collect();
    if !others.is_empty() {
        let mut files = col().key("pr-guide-files").w_full().gap(4.0).child(
            text(if stop.excerpts.is_empty() {
                t!("Files in this stop")
            } else {
                t!("Also in this stop")
            })
            .font(kit.ty.small_medium)
            .color(kit.c.text_muted),
        );
        for (i, file) in others.iter().enumerate() {
            let (k, path) = (key.to_owned(), file.path.clone());
            files = files.child(
                row()
                    .key(format!("pr-guide-file-{i}"))
                    .role("button")
                    .label(file.path.clone())
                    .focusable(true)
                    .w_full()
                    .px(10.0)
                    .py(6.0)
                    .gap(8.0)
                    .center_y()
                    .radius(kit.radius.md)
                    .border(1.0, kit.c.border_muted)
                    .hover(kit.c.hover)
                    .on_press_tx(move |state: &mut AppState, tx: &mut rune::Tx| {
                        state.open_pr_file(&k, &path, tx)
                    })
                    .child(glyph(&icons::FILE, 13.0, kit.c.icon_muted))
                    .child(
                        text(file.path.clone())
                            .font(kit.ty.mono)
                            .color(kit.c.text_base)
                            .truncate()
                            .shrink()
                            .min_w(0.0),
                    )
                    .child(el().grow(1.0))
                    .children(
                        file.note
                            .as_ref()
                            .filter(|n| !n.trim().is_empty())
                            .map(|n| {
                                text(n.clone())
                                    .font(kit.ty.small)
                                    .color(kit.c.text_muted)
                                    .truncate()
                                    .shrink()
                                    .min_w(0.0)
                            }),
                    ),
            );
        }
        body = body.child(files);
    }
    // Questions go to an agent in a thread.
    let mut questions = col().w_full().gap(6.0);
    if !stop.questions.is_empty() {
        questions = questions.child(
            text(t!("Questions to consider"))
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted),
        );
    }
    for (i, question) in stop.questions.iter().enumerate() {
        let (k, q) = (key.to_owned(), question.clone());
        questions = questions.child(
            row()
                .key(format!("pr-guide-question-{i}"))
                .role("button")
                .label(t!("Ask an agent: ") + question)
                .focusable(true)
                .w_full()
                .px(10.0)
                .py(6.0)
                .gap(8.0)
                .radius(kit.radius.md)
                .border(1.0, kit.c.border_muted)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| state.ask_about_stop(&k, position, &q))
                .child(glyph(&icons::MESSAGE_CIRCLE, 13.0, kit.c.icon_muted))
                .child(
                    text(question.clone())
                        .font(kit.ty.small)
                        .color(kit.c.text_base)
                        .wrap()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                ),
        );
    }
    let k_ask = key.to_owned();
    questions = questions.child(
        Button::new(t!("Ask about this stop"))
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(move |state: &mut AppState| state.ask_about_stop(&k_ask, position, ""))
            .build(kit)
            .key("pr-guide-ask"),
    );
    body = body.child(questions);
    let footer = match guide.stops.get(position + 1) {
        Some(next) => {
            let k = key.to_owned();
            Button::new(t!("Next: {title}", title = next.title.clone()))
                .control_size(ControlSize::Small)
                .on_press(move |state: &mut AppState| state.guide_step(&k, position + 1))
                .build(kit)
                .key("pr-guide-next-footer")
        }
        None => {
            let k = key.to_owned();
            Button::new(t!("Finish review"))
                .control_size(ControlSize::Small)
                .on_press(move |state: &mut AppState| {
                    if let Some(view) = state.pr_view_mut(&k) {
                        view.guide_ui.seen.insert(position);
                    }
                    state.finish_guide_review(&k);
                })
                .build(kit)
                .key("pr-guide-finish")
        }
    };
    body.child(
        row()
            .w_full()
            .pt(12.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
            .child(el().grow(1.0))
            .child(footer),
    )
}

fn excerpt_view(
    state: &AppState,
    key: &str,
    excerpt: &Excerpt,
    index: usize,
    patch: Option<&str>,
    notes: &[(String, &Note)],
    kit: &Kit,
) -> El {
    let view = state.pr.details.get(key);
    let open_draft = view
        .and_then(|v| v.guide_ui.draft.as_deref())
        .filter(|d| d.excerpt == index);
    let side = if excerpt.side == "old" {
        rune_kit::diff::Side::Old
    } else {
        rune_kit::diff::Side::New
    };
    let lines = patch.and_then(|p| excerpt_lines(p, excerpt));
    let (k, path) = (key.to_owned(), excerpt.path.clone());
    let mut card = col()
        .key(format!("pr-guide-excerpt-{index}"))
        .w_full()
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_muted);
    let mut header = row()
        .w_full()
        .px(10.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .fill(kit.c.layer_01)
        .child(
            text(excerpt.path.clone())
                .font(kit.ty.mono)
                .color(kit.c.text_base)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .child(
            text(if excerpt.side == "old" {
                t!("removed code")
            } else {
                String::new()
            })
            .font(kit.ty.small)
            .color(kit.c.text_muted),
        )
        .child(el().grow(1.0));
    header = header.child(
        el().key(format!("pr-guide-open-{index}"))
            .role("button")
            .label(t!("Open {path} in Code", path = excerpt.path.clone()))
            .help(t!("Open {path} in Code", path = excerpt.path.clone()))
            .focusable(true)
            .size(tap(22.0), tap(22.0))
            .center()
            .radius(kit.radius.md)
            .hover(kit.c.hover)
            .on_press_tx(move |state: &mut AppState, tx: &mut rune::Tx| {
                state.open_pr_file(&k, &path, tx)
            })
            .child(glyph(&icons::EXTERNAL_LINK, 13.0, kit.c.icon_muted)),
    );
    let caption = excerpt.caption.trim();
    if !caption.is_empty() {
        card = card.child(
            row().w_full().px(10.0).pt(6.0).child(
                text(caption.to_owned())
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap(),
            ),
        );
    }
    card = card.child(header);
    let Some(lines) = lines else {
        return card.child(
            row().w_full().px(10.0).py(8.0).child(
                text(if patch.is_none() {
                    t!("Loading {path}...", path = excerpt.path.clone())
                } else {
                    t!(
                        "{path} lines {start}-{end} are not in the loaded diff.",
                        path = excerpt.path.clone(),
                        start = excerpt.start,
                        end = excerpt.end
                    )
                })
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap(),
            ),
        );
    };
    for line in lines {
        let (fill, sign) = match line.kind {
            LineKind::Added => (kit.c.success.bg.alpha(0.2), "+"),
            LineKind::Removed => (kit.c.danger.bg.alpha(0.2), "-"),
            LineKind::Context => (Color::TRANSPARENT, " "),
        };
        let marks: Vec<&str> = notes
            .iter()
            .filter(|(_, n)| n.path == excerpt.path && n.line == line.number)
            .map(|(l, _)| l.as_str())
            .collect();
        let mut r = row()
            .w_full()
            .px(8.0)
            .gap(8.0)
            .fill(fill)
            .child({
                let (k, n) = (key.to_owned(), line.number);
                text(line.number.to_string())
                    .key(format!("pr-guide-line-{index}-{}", line.number))
                    .role("button")
                    .label(t!(
                        "Comment on lines {rangeLabel}",
                        rangeLabel = format!("L{}", line.number)
                    ))
                    .help(t!(
                        "Comment on lines {rangeLabel}",
                        rangeLabel = format!("L{}", line.number)
                    ))
                    .focusable(true)
                    .hover(kit.c.hover)
                    .font(kit.ty.mono)
                    .color(kit.c.text_faint)
                    .w(40.0)
                    .shrink()
                    .on_press_tx(move |state: &mut AppState, tx: &mut rune::Tx| {
                        state.begin_excerpt_draft(&k, index, n, tx)
                    })
            })
            .child(
                text(format!("{sign}{}", line.text))
                    .font(kit.ty.mono)
                    .color(kit.c.text_base)
                    .wrap()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            );
        for mark in marks {
            r = r.child(marker_dot(mark, kit));
        }
        card = card.child(r);
        // The pending comments on this line, then the draft being written.
        for pending in view.into_iter().flat_map(|v| &v.code.drafts).filter(|d| {
            d.path == excerpt.path && u64::from(d.line) == line.number && d.side == side
        }) {
            let (k, id) = (key.to_owned(), pending.id.clone());
            card = card.child(
                row()
                    .key(format!("pr-guide-pending-{}", pending.id))
                    .w_full()
                    .px(12.0)
                    .py(8.0)
                    .gap(10.0)
                    .fill(kit.c.text_accent.alpha(0.045))
                    .border_sides([0.0, 0.0, 0.0, 2.0], kit.c.text_accent.alpha(0.55))
                    .child(glyph(
                        &icons::MESSAGE_CIRCLE,
                        14.0,
                        kit.c.text_accent.alpha(0.7),
                    ))
                    .child(
                        text(pending.body.clone())
                            .font(kit.ty.small)
                            .color(kit.c.text_base)
                            .wrap()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0),
                    )
                    .child(
                        Button::new(jsx!("Remove"))
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(move |state: &mut AppState| state.remove_pr_comment(&k, &id))
                            .build(kit)
                            .key(format!("pr-guide-unpend-{}", pending.id)),
                    ),
            );
        }
        if let Some(draft) = open_draft.filter(|d| d.line == line.number) {
            card = card.child(excerpt_draft(key, draft, kit));
        }
    }
    card
}

/// The comment form under an excerpt line.
fn excerpt_draft(key: &str, draft: &ExcerptDraft, kit: &Kit) -> El {
    let empty = draft.edit.text.trim().is_empty();
    let (k_edit, k_cancel, k_agent, k_add) = (
        key.to_owned(),
        key.to_owned(),
        key.to_owned(),
        key.to_owned(),
    );
    col()
        .key("pr-guide-draft")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .fill(kit.c.bg_base)
        .child(
            crate::broadcast::TextArea::new(&draft.edit)
                .label(t!(
                    "Comment on lines {rangeLabel}",
                    rangeLabel = format!("L{}", draft.line)
                ))
                .placeholder(t!("Add a comment…"))
                .width(None)
                .auto_grow(2, 8)
                .on_edit(move |state: &mut AppState| {
                    &mut state
                        .pr
                        .details
                        .get_mut(&k_edit)
                        .and_then(|v| v.guide_ui.draft.as_deref_mut())
                        .expect("open excerpt draft")
                        .edit
                })
                .build(kit)
                .key("pr-guide-draft-input"),
        )
        .child(
            row()
                .w_full()
                .gap(4.0)
                .center_y()
                .child(el().grow(1.0))
                .child(
                    Button::new(jsx!("Cancel"))
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |state: &mut AppState| state.cancel_excerpt_draft(&k_cancel))
                        .build(kit)
                        .key("pr-guide-draft-cancel"),
                )
                .child(
                    Button::new(t!("Add to agent"))
                        .variant(ButtonVariant::Ghost)
                        .on_press(move |state: &mut AppState| state.excerpt_to_agent(&k_agent))
                        .build(kit)
                        .key("pr-guide-draft-agent"),
                )
                .child(
                    Button::new(t!("Add to review"))
                        .disabled(empty)
                        .on_press(move |state: &mut AppState| state.add_excerpt_comment(&k_add))
                        .build(kit)
                        .key("pr-guide-draft-add"),
                ),
        )
}

impl AppState {
    fn excerpt_of(&self, key: &str, index: usize) -> Option<Excerpt> {
        let view = self.pr.details.get(key)?;
        let stop = view
            .guide
            .data
            .as_ref()?
            .guide
            .as_ref()?
            .stops
            .get(view.guide_ui.position)?;
        stop.excerpts.get(index).cloned()
    }

    pub(crate) fn begin_excerpt_draft(
        &mut self,
        key: &str,
        excerpt: usize,
        line: u64,
        tx: &mut rune::Tx,
    ) {
        if let Some(view) = self.pr_view_mut(key) {
            view.guide_ui.draft = Some(Box::new(ExcerptDraft {
                excerpt,
                line,
                edit: Default::default(),
            }));
        }
        tx.focus_when_shown("pr-guide-draft-input", false);
    }

    fn cancel_excerpt_draft(&mut self, key: &str) {
        if let Some(view) = self.pr_view_mut(key) {
            view.guide_ui.draft = None;
        }
    }

    /// "Add to review": the draft becomes a pending line comment, the same as one made in Code.
    fn add_excerpt_comment(&mut self, key: &str) {
        let Some(draft) = self.pr_view_mut(key).and_then(|v| v.guide_ui.draft.take()) else {
            return;
        };
        let body = draft.edit.text.trim().to_owned();
        let Some(excerpt) = self.excerpt_of(key, draft.excerpt) else {
            return;
        };
        if let Some(view) = self.pr_view_mut(key) {
            if body.is_empty() {
                view.guide_ui.draft = Some(draft);
                return;
            }
            view.code.next_id += 1;
            let id = format!("pending-{}", view.code.next_id);
            view.code.drafts.push(crate::pr_code::DraftComment {
                id,
                path: excerpt.path.clone(),
                start_line: None,
                line: draft.line as u32,
                side: if excerpt.side == "old" {
                    rune_kit::diff::Side::Old
                } else {
                    rune_kit::diff::Side::New
                },
                body,
            });
        }
        self.sync_pr_annotations(key);
    }

    /// "Add to agent": the line and the request go to a new thread.
    fn excerpt_to_agent(&mut self, key: &str) {
        let Some(draft) = self.pr_view_mut(key).and_then(|v| v.guide_ui.draft.take()) else {
            return;
        };
        let Some(excerpt) = self.excerpt_of(key, draft.excerpt) else {
            return;
        };
        let code = self
            .pr
            .details
            .get(key)
            .and_then(|v| v.diff.data.as_ref())
            .and_then(|d| excerpt_lines(&d.patch, &excerpt))
            .and_then(|lines| {
                lines
                    .into_iter()
                    .find(|l| l.number == draft.line)
                    .map(|l| l.text)
            })
            .unwrap_or_default();
        self.pr_add_selection(
            key,
            &excerpt.path,
            &format!("L{}", draft.line),
            &code,
            draft.edit.text.trim(),
        );
    }

    /// "Open in Code": the Code tab at the file.
    pub(crate) fn open_pr_file(&mut self, key: &str, path: &str, tx: &mut rune::Tx) {
        self.select_pr_tab(key, DetailTab::Code);
        if let Some(view) = self.pr_view_mut(key)
            && let Some(i) = view.code.view.file_index(path)
        {
            view.code.selected_file = Some(i);
            view.code.view.scroll_to_file(i, tx);
        }
    }

    /// "Finish review": the Code tab with the review composer open.
    pub(crate) fn finish_guide_review(&mut self, key: &str) {
        self.select_pr_tab(key, DetailTab::Code);
        if let Some(view) = self.pr_view_mut(key) {
            view.composer.open = true;
            view.composer.mode = crate::pr_code::ComposerMode::Review;
        }
    }
}
