//! A finished thought in the work log: its beginning on the one line of a row, and all of it as
//! the message text it is when opened, in place. A thought the provider kept to itself is a
//! plain "Thought".

use crate::app::AppState;

use crate::icons;
use crate::view::glyph;
use ochre_core::{Item, ItemKind};
use ochre_i18n::t;
use rune::{El, Tx, col, el, row, text};
use rune_kit::Kit;

/// More than any row shows of a thought, so a long one is not read whole for one line.
const BEGINNING: usize = 600;

pub(crate) fn source(item: &Item) -> Option<&str> {
    match &item.kind {
        ItemKind::Reasoning { text } => Some(text.trim()).filter(|t| !t.is_empty()),
        _ => None,
    }
}

/// The start of a thought as one line, without markup.
fn beginning(source: &str) -> String {
    let mut end = source.len().min(BEGINNING);
    while !source.is_char_boundary(end) {
        end -= 1;
    }
    let plain = crate::timeline_minimap::plain_text(&source[..end]);
    plain.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The rows of a run of thoughts and nothing else: each with something to say for itself, or one
/// line for all when none has.
pub(crate) fn run(items: &[Item]) -> Vec<&Item> {
    let telling: Vec<&Item> = items.iter().filter(|i| source(i).is_some()).collect();
    if telling.is_empty() {
        items.iter().take(1).collect()
    } else {
        telling
    }
}

/// A thought nobody can read: no button, nothing to open.
pub(crate) fn untold(key: String, label: String, kit: &Kit) -> El {
    line(label, kit).key(key).w_full().min_h(24.0).px(2.0)
}

fn line(label: String, kit: &Kit) -> El {
    row()
        .gap(6.0)
        .center_y()
        .child(lead(kit))
        .child(one_line(label, kit))
}

fn lead(kit: &Kit) -> El {
    el().size(24.0, 24.0)
        .center()
        .child(glyph(&icons::BRAIN, 16.0, kit.c.icon_muted))
}

fn one_line(label: String, kit: &Kit) -> El {
    text(label)
        .font(kit.ty.ui)
        .color(kit.c.text_faint)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .truncate()
}

pub(crate) fn render(item: &Item, expanded: bool, state: &AppState, kit: &Kit) -> El {
    let thought = t!("Thought", context = "noun, a reasoning step");
    let key = item.id.to_string();
    let Some(source) = source(item) else {
        return untold(key, thought, kit);
    };
    let press = {
        let (key, turn) = (key.clone(), item.turn_id.clone());
        move |state: &mut AppState, tx: &mut Tx| state.toggle_row(key.clone(), &turn, tx)
    };
    // The same button in both states, so the keyboard stays on it.
    let toggle = row()
        .key(format!("{key}-toggle"))
        .role("button")
        .focusable(true)
        .expanded(expanded)
        .min_h(24.0)
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press_tx(press.clone());
    let whole = row().key(key.clone()).w_full().px(2.0).items_start();
    if !expanded {
        let beginning = beginning(source);
        return whole.child(
            toggle
                .label(format!("{thought}: {beginning}"))
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(lead(kit))
                .child(one_line(beginning, kit))
                .child(glyph(&icons::CHEVRON_RIGHT, 14.0, kit.c.icon_faint)),
        );
    }
    whole
        .gap(6.0)
        .child(toggle.label(thought).child(lead(kit)))
        .child(body(&key, source, state, kit).pt(2.0).pb(6.0))
        .child(
            el().h(24.0)
                .center()
                .on_press_tx(press)
                .child(glyph(&icons::CHEVRON_DOWN, 14.0, kit.c.icon_faint))
                .a11y_hidden(),
        )
}

/// All of a thought, as a reply's text is drawn but muted.
pub(crate) fn body(key: &str, source: &str, state: &AppState, kit: &Kit) -> El {
    let mut muted = kit.clone();
    muted.c.text_base = kit.c.text_muted;
    col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(crate::view::message_markdown(
            state,
            key,
            source,
            false,
            Vec::new(),
            &muted,
        ))
}
