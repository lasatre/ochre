//! The pull request page's Artifacts tab (T3's `PullRequestArtifactsTab`): the reports left on
//! the commit on screen, five to a page. Markdown shows in place. HTML shows as source; Preview
//! runs it full screen in the sandboxed view agents' pages use, since a live view cannot sit in
//! a scrolling list (`html_row.rs`).

use ochre_i18n::{jsx, t};
use ochre_wire::github_page::{Artifact, ArtifactPage, Detail};
use rune::{El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::icons;
use crate::pr_detail::{DetailView, Slot, Tone, xs_button};
use crate::view::glyph;

#[derive(Default)]
pub(crate) struct ArtifactsUi {
    /// The commit `slot` was read for.
    head: Option<String>,
    page: u64,
    slot: Slot<ArtifactPage>,
    expanded: Option<u64>,
    /// The expanded HTML artifact's source.
    html: Slot<String>,
    /// The read an answer belongs to.
    seq: u64,
}

/// T3's `pullRequestArtifactDocument`: the page in a frame of its own, with nothing to load from.
pub(crate) fn preview_document(html: &str) -> String {
    const POLICY: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; worker-src 'none'; form-action 'none'; base-uri 'none'";
    let escaped = html
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;");
    format!(
        "<!doctype html><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{POLICY}\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta name=\"color-scheme\" content=\"light dark\"><body style=\"margin:0\"><iframe sandbox=\"allow-scripts\" referrerpolicy=\"no-referrer\" srcdoc=\"{escaped}\" style=\"display:block;width:100%;height:100dvh;border:0\"></iframe>"
    )
}

impl AppState {
    /// Reads the open page of artifacts unless it is there for this commit.
    pub(crate) fn load_pr_artifacts(&mut self, key: &str, force: bool) {
        let Some(target) = self.pr_target_pub(key) else {
            return;
        };
        let Some(view) = self.pr_view_mut(key) else {
            return;
        };
        let head = view.seen_head.clone();
        let ui = &mut view.artifacts;
        if ui.head != head {
            *ui = ArtifactsUi {
                head: head.clone(),
                seq: ui.seq,
                ..Default::default()
            };
        } else if !force && (ui.slot.loading || ui.slot.data.is_some()) {
            return;
        }
        ui.page = ui.page.max(1);
        ui.seq += 1;
        ui.slot.loading = true;
        let (page, seq, key) = (ui.page, ui.seq, key.to_owned());
        let api = self.pr_api();
        self.ask_with_tx(
            async move { api.artifacts(&target, page, head, None).await },
            move |state, _, result| {
                if let Some(view) = state.pr_view_mut(&key)
                    && view.artifacts.seq == seq
                {
                    view.artifacts.slot.answer(result);
                }
            },
        );
    }

    fn turn_artifact_page(&mut self, key: &str, by: i64) {
        if let Some(view) = self.pr_view_mut(key) {
            let ui = &mut view.artifacts;
            ui.page = ui.page.saturating_add_signed(by).max(1);
            ui.slot = Slot::default();
            ui.expanded = None;
            self.load_pr_artifacts(key, true);
        }
    }

    fn toggle_artifact(&mut self, key: &str, number: u64) {
        let Some(target) = self.pr_target_pub(key) else {
            return;
        };
        let Some(view) = self.pr_view_mut(key) else {
            return;
        };
        let ui = &mut view.artifacts;
        ui.html = Slot::default();
        if ui.expanded == Some(number) {
            ui.expanded = None;
            return;
        }
        ui.expanded = Some(number);
        let version = ui.slot.data.as_ref().and_then(|p| {
            let item = p.items.iter().find(|a| a.number == number)?;
            item.html_updated_at.clone()
        });
        let Some(version) = version else {
            return;
        };
        ui.html.loading = true;
        let (page, head, key) = (ui.page, ui.head.clone(), key.to_owned());
        let api = self.pr_api();
        self.ask_with_tx(
            async move {
                let read = api
                    .artifacts(&target, page, head, Some((number, version)))
                    .await?;
                read.html.ok_or_else(|| t!("Preview unavailable"))
            },
            move |state, _, result| {
                if let Some(view) = state.pr_view_mut(&key)
                    && view.artifacts.expanded == Some(number)
                {
                    view.artifacts.html.answer(result);
                }
            },
        );
    }
}

pub(crate) fn tab(view: &DetailView, detail: &Detail, key: &str, kit: &Kit) -> El {
    let ui = &view.artifacts;
    let url = detail.artifacts_url().unwrap_or_default();
    let centered = || col().key("pr-artifacts").w_full().grow(1.0).center();
    let Some(page) = &ui.slot.data else {
        let Some(error) = &ui.slot.error else {
            return centered().child(
                text(t!("Loading..."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            );
        };
        let key = key.to_owned();
        return centered()
            .gap(8.0)
            .padding(24.0)
            .child(
                text(t!("Could not load artifacts"))
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base),
            )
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
                    .on_press(move |state: &mut AppState| state.load_pr_artifacts(&key, true))
                    .build(kit)
                    .key("pr-artifacts-retry"),
            );
    };
    if page.items.is_empty() && ui.page <= 1 {
        return centered()
            .gap(8.0)
            .child(glyph(&icons::PACKAGE, 24.0, kit.c.icon_faint))
            .child(
                text(jsx!("No artifacts for this revision"))
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base),
            );
    }
    let mut body = col().w_full().px(16.0).pb(80.0);
    for item in &page.items {
        body = body.child(artifact_row(ui, item, &url, key, kit));
    }
    if ui.page > 1 || page.has_next_page {
        let turn = |id: &str, label: String, by: i64, off: bool| {
            let key = key.to_owned();
            Button::new(label)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(off)
                .on_press(move |state: &mut AppState| state.turn_artifact_page(&key, by))
                .build(kit)
                .key(id.to_owned())
        };
        body = body.child(
            row()
                .w_full()
                .py(12.0)
                .child(turn(
                    "pr-artifacts-previous",
                    t!("Previous"),
                    -1,
                    ui.page <= 1,
                ))
                .child(el().grow(1.0))
                .child(turn(
                    "pr-artifacts-next",
                    t!("Next"),
                    1,
                    !page.has_next_page,
                )),
        );
    }
    col()
        .key("pr-artifacts")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(body)
}

fn artifact_row(ui: &ArtifactsUi, item: &Artifact, url: &str, key: &str, kit: &Kit) -> El {
    let number = item.number;
    let expandable = item.markdown.is_some() || item.html_updated_at.is_some();
    let open = expandable && ui.expanded == Some(number);
    let link = format!("{url}/{number}");
    let byline = [
        item.author.as_ref().map(|a| format!("@{a}")),
        item.commit_sha
            .as_ref()
            .map(|sha| sha.chars().take(7).collect()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("  ");
    let mut head = row()
        .key(format!("pr-artifact-{number}"))
        .label(item.name.clone())
        .w_full()
        .px(8.0)
        .py(10.0)
        .gap(12.0)
        .center_y()
        .radius(kit.radius.md)
        .focusable(true)
        .hover(kit.c.hover)
        .child(glyph(
            if item.html_updated_at.is_some() {
                &icons::CODE
            } else {
                &icons::FILE_TEXT
            },
            16.0,
            kit.c.icon_muted,
        ))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(
                    text(item.name.clone())
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .wrap_anywhere(),
                )
                .child(
                    text(byline)
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .truncate(),
                ),
        );
    head = if expandable {
        let key = key.to_owned();
        head.role("button")
            .on_press(move |state: &mut AppState| state.toggle_artifact(&key, number))
            .child(glyph(
                if open {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                16.0,
                kit.c.icon_muted,
            ))
    } else {
        let link = link.clone();
        head.role("link")
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.open_link(&link, false, tx);
            })
            .child(glyph(&icons::EXTERNAL_LINK, 14.0, kit.c.icon_muted))
    };
    let mut section = col()
        .w_full()
        .py(4.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(head);
    if !open {
        return section;
    }
    if let Some(markdown) = &item.markdown {
        section = section.child(
            col()
                .w_full()
                .padding(8.0)
                .child(crate::pr_tabs::markdown_pub(markdown, kit)),
        );
    }
    if item.html_updated_at.is_some() {
        section = section.child(html_source(ui, &item.name, kit));
    }
    section.child(
        row()
            .key(format!("pr-artifact-open-{number}"))
            .role("link")
            .focusable(true)
            .min_h(crate::layout::tap(0.0))
            .padding(8.0)
            .gap(4.0)
            .center_y()
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.open_link(&link, false, tx);
            })
            .child(
                text(t!("Open on {host}", host = "GitHub"))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            )
            .child(glyph(&icons::EXTERNAL_LINK, 14.0, kit.c.icon_muted)),
    )
}

fn html_source(ui: &ArtifactsUi, name: &str, kit: &Kit) -> El {
    let Some(html) = &ui.html.data else {
        return row().padding(12.0).child(
            text(ui.html.error.clone().unwrap_or_else(|| t!("Loading...")))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap(),
        );
    };
    let (title, document) = (name.to_owned(), html.clone());
    col().w_full().px(8.0).child(
        col()
            .w_full()
            .radius(kit.radius.lg)
            .border(1.0, kit.c.border_base)
            .child(
                row()
                    .w_full()
                    .padding(6.0)
                    .gap(8.0)
                    .center_y()
                    .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
                    .child(
                        xs_button(
                            "pr-artifact-preview".into(),
                            Some(&icons::EYE),
                            jsx!("Preview"),
                            Tone::Outline,
                            kit,
                        )
                        .on_press_tx(
                            move |state: &mut AppState, tx: &mut Tx| {
                                state.open_html_document(
                                    title.clone(),
                                    preview_document(&document),
                                    tx,
                                )
                            },
                        ),
                    )
                    .child(el().grow(1.0))
                    .child(text("HTML").font(kit.ty.mono).color(kit.c.text_muted)),
            )
            .child(
                col()
                    .key("pr-artifact-source")
                    .w_full()
                    .max_h(320.0)
                    .padding(12.0)
                    .scroll(ScrollSpec::default())
                    .child(
                        text(html.clone())
                            .font(kit.ty.mono)
                            .color(kit.c.text_base)
                            .wrap()
                            .wrap_anywhere()
                            .selectable(true),
                    ),
            ),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_previewed_page_cannot_leave_its_frame() {
        let page = super::preview_document("<script>a(\"b\")&amp;</script></iframe>");
        assert!(
            page.contains(
                "srcdoc=\"&lt;script>a(&quot;b&quot;)&amp;amp;&lt;/script>&lt;/iframe>\""
            )
        );
        assert!(page.contains("default-src 'none'"));
        assert!(page.contains("sandbox=\"allow-scripts\""));
    }
}
