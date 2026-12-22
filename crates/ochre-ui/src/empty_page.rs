//! T3's `PageEmptyState.tsx`: a page with nothing on it yet, and the hint tiles under it.

use rune::{El, Icon, col, row, text};
use rune_kit::Kit;

use crate::view::glyph;

/// The icon, title and line in the middle of an empty page.
pub(crate) fn empty_state(kit: &Kit, icon: &'static Icon, title: &str, description: &str) -> El {
    col()
        .w_full()
        .py(32.0)
        .px(16.0)
        .gap(20.0)
        .items_center()
        .child(
            row()
                .w(36.0)
                .h(36.0)
                .center()
                .radius(kit.radius.md)
                .border(1.0, kit.c.border_muted)
                .fill(kit.c.layer_01)
                .child(glyph(icon, 16.0, kit.c.text_base)),
        )
        .child(
            col()
                .max_w(480.0)
                .gap(6.0)
                .items_center()
                .child(text(title).font(kit.ty.ui_medium).color(kit.c.text_base))
                .child(
                    text(description)
                        .font(kit.ty.ui)
                        .color(kit.c.text_muted)
                        .align(rune::Align::Center)
                        .wrap(),
                ),
        )
}

/// Equal tiles in a row under a heading.
pub(crate) fn tiles(kit: &Kit, title: &str, tiles: Vec<El>) -> El {
    col()
        .w_full()
        .gap(8.0)
        .child(text(title).font(kit.ty.ui).color(kit.c.text_muted))
        .child(row().w_full().gap(12.0).children(tiles))
}

/// `aside` sits at the tile's top right; `action` is pinned to its bottom.
pub(crate) fn tile(
    kit: &Kit,
    icon: &'static Icon,
    title: &str,
    description: &str,
    aside: Option<El>,
    action: Option<El>,
) -> El {
    let icon = glyph(icon, 14.0, kit.c.icon_muted);
    let (top, icon) = match aside {
        Some(aside) => (
            Some(
                row()
                    .w_full()
                    .justify_between()
                    .center_y()
                    .child(icon)
                    .child(aside),
            ),
            None,
        ),
        None => (None, Some(icon)),
    };
    col()
        .grow(1.0)
        .shrink()
        .w(0.0)
        .min_w(0.0)
        .gap(4.0)
        .padding(12.0)
        .radius(kit.radius.xl)
        .border(1.0, kit.c.border_muted)
        .fill(kit.c.layer_01)
        .children(top)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .children(icon)
                .child(text(title).font(kit.ty.ui).color(kit.c.text_base).wrap()),
        )
        .child(
            text(description)
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap(),
        )
        .children(action.map(|a| row().grow(1.0).pt(8.0).ml(-8.0).items_end().child(a)))
}
