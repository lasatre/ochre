//! T3's card for a preview annotation in a sent message (`UserMessageContextChips.tsx`,
//! `UserMessagePreviewAnnotationDetails`): the screenshot, the page, the comment, what was
//! marked and the elements picked. The screenshot is the message's image named
//! `preview-annotation-<id>.png`, which the media strip leaves to the card.

use ochre_engine::provider::attachments::references;
use ochre_i18n::{jsx, t};
use rune::{El, SurfaceFit, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::annotation::{ElementDetails, PreviewAnnotation, localized_summary};
use crate::app::AppState;
use crate::icons;
use crate::review::{ChipKind, chip_kind};
use crate::view::glyph;

/// The prefix of the image a sent annotation carries (T3 names it the same).
pub(crate) const SCREENSHOT_PREFIX: &str = "preview-annotation-";

/// One card per preview annotation the message carries, with the screenshot it came with.
pub(crate) fn cards(state: &AppState, source: &str, kit: &Kit) -> Vec<El> {
    let (_, chips) = crate::commands::chips(source);
    let images = references(source);
    let dir = state.ochre.attachments_dir();
    let mut out = Vec::new();
    for (_, id, _) in chips {
        let Some(ChipKind::Preview(record)) = chip_kind(&id) else {
            continue;
        };
        let producer = record
            .context_id
            .strip_prefix("preview-annotation_")
            .unwrap_or(&record.context_id);
        let name = format!("{SCREENSHOT_PREFIX}{producer}.png");
        let shot = record
            .screenshot_context_id
            .is_some()
            .then(|| images.iter().find(|r| r.label == name))
            .flatten()
            .map(|r| (r.file.clone(), r.label.clone()));
        out.push(card(state, &record, shot, &dir, kit));
    }
    out
}

fn source_label(element: &ElementDetails) -> Option<String> {
    let source = element.source.as_ref()?;
    let file = source.file_name.as_deref()?;
    Some(match source.line_number {
        Some(line) => format!("{file}:{line}"),
        None => file.to_owned(),
    })
}

fn card(
    state: &AppState,
    record: &PreviewAnnotation,
    shot: Option<(String, String)>,
    dir: &std::path::Path,
    kit: &Kit,
) -> El {
    let shown = match shot {
        Some((file, label)) => {
            let pixels = state.thumbs.get(&dir.join(&file), 640);
            el().key(format!("annotation-shot-{file}"))
                .role("button")
                .label(t!("Preview {name}", name = label.as_str()))
                .w_full()
                .h(160.0)
                .fill(kit.c.layer_02)
                .pixels_fit(&pixels, SurfaceFit::Fit)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.lightbox = Some((vec![(file.clone(), label.clone())], 0));
                    tx.focus_when_shown("lightbox", true);
                })
        }
        None => row().w_full().px(12.0).py(8.0).fill(kit.c.layer_01).child(
            text(jsx!("Screenshot unavailable"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        ),
    };
    let summary = localized_summary(&record.target_summary);
    let mut details = col().w_full().px(12.0).py(10.0).gap(4.0).child(
        text(record.page().to_owned())
            .font(kit.ty.small_medium)
            .color(kit.c.text_base)
            .truncate(),
    );
    if !record.comment.is_empty() {
        details = details.child(
            text(record.comment.clone())
                .font(kit.ty.ui)
                .color(kit.c.text_base)
                .wrap(),
        );
    }
    let mut meta = row().gap(8.0).center_y();
    if !summary.is_empty() {
        meta = meta.child(
            text(summary)
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .truncate(),
        );
    }
    if !record.style_changes.is_empty() {
        meta = meta.child(
            row()
                .gap(4.0)
                .center_y()
                .child(glyph(&icons::PAINTBRUSH, 12.0, kit.c.text_muted))
                .child(
                    text(record.style_changes.len().to_string())
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                ),
        );
    }
    details = details.child(meta);
    if !record.elements.is_empty() {
        let mut list = col().w_full().gap(8.0);
        for element in &record.elements {
            let selector = element
                .selector
                .clone()
                .unwrap_or_else(|| format!("<{}>", element.tag_name));
            let mut head = row().w_full().gap(8.0).center_y().child(
                text(selector)
                    .font(kit.ty.mono)
                    .color(kit.c.text_base)
                    .truncate()
                    .shrink()
                    .min_w(0.0),
            );
            if let Some(label) = source_label(element) {
                head = head.child(
                    text(label)
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .truncate(),
                );
            }
            let mut item = col().w_full().gap(4.0).child(head);
            if !element.html_preview.trim().is_empty() {
                item = item.child(
                    el().w_full()
                        .max_h(96.0)
                        .px(8.0)
                        .py(6.0)
                        .radius(4.0)
                        .clip_rounded(4.0)
                        .fill(kit.c.layer_01)
                        .child(
                            text(element.html_preview.trim().to_owned())
                                .font(kit.ty.small)
                                .color(kit.c.text_base)
                                .wrap(),
                        ),
                );
            }
            list = list.child(item);
        }
        details = details
            .child(el().w_full().h(1.0).mt(4.0).fill(kit.c.border_muted))
            .child(list);
    }
    col()
        .key(format!("annotation-card-{}", record.context_id))
        .w_fit()
        .w(380.0)
        .max_w(380.0)
        .shrink()
        .radius(10.0)
        .clip_rounded(10.0)
        .border(1.0, kit.c.border_muted)
        .fill(kit.c.layer_01.alpha(0.7))
        .child(shown)
        .child(details)
}
