//! What the thread details card shows, and in what order (T3's `threadDetailsItems` and
//! `threadDetailsOrder`): a checklist in Settings and on the card's right-click, and a grip on
//! each block to drag it elsewhere.

use crate::fields::SelectBox as _;
use ochre_i18n::{Msg, jsx, msg, t};
use ochre_wire::settings::Appearance;
use rune::{El, Phase, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::layout::{MouseDrag as _, tap};

/// (item id, label, shown by default), in T3's menu order: the items Ochre's card has.
pub(crate) const ITEMS: [(&str, Msg, bool); 14] = [
    ("environment", msg!("Environment and worktree"), true),
    ("openIn", msg!("Open in editor"), true),
    ("scripts", msg!("Project scripts"), true),
    ("branch", msg!("Branch and pull request"), true),
    ("gitActions", msg!("Git actions"), false),
    (
        "changes",
        msg!(
            "Changes",
            context = "thread details item: version control changes"
        ),
        true,
    ),
    (
        "servers",
        msg!(
            "Servers",
            context = "thread details item: running dev servers"
        ),
        true,
    ),
    ("automations", msg!("Automations"), true),
    (
        "lineage",
        msg!(
            "Lineage",
            context = "thread details item: parent and child agents"
        ),
        true,
    ),
    ("sideChats", msg!("Side chats"), true),
    ("tasks", msg!("Agent tasks"), false),
    ("usage", msg!("Usage limits"), false),
    ("context", msg!("Context window"), false),
    (
        "machineLoad",
        msg!(
            "Machine load",
            context = "thread details item: CPU, memory and disk use"
        ),
        false,
    ),
];

/// The card's blocks in T3's default order, with their item and group.
const BLOCKS: [(&str, &str, &str); 12] = [
    ("environment", "environment", "workspace"),
    ("openIn", "openIn", "workspace"),
    ("scripts", "scripts", "workspace"),
    ("branch", "branch", "versionControl"),
    ("git", "gitActions", "versionControl"),
    ("servers", "servers", ""),
    ("automations", "automations", ""),
    // Lineage and Side chats are two items of one block.
    ("relationships", "lineage", ""),
    ("tasks", "tasks", ""),
    ("usage", "usage", ""),
    ("context", "context", ""),
    ("machineLoad", "machineLoad", ""),
];

/// A block's height while dragging, to place it among the others.
const BLOCK_STEP: f32 = 36.0;

pub(crate) fn visible(a: &Appearance, item: &str) -> bool {
    a.thread_details_items
        .get(item)
        .copied()
        .unwrap_or_else(|| ITEMS.iter().find(|i| i.0 == item).is_some_and(|i| i.2))
}

/// The blocks in the user's order: a saved order, with any block it never names placed after
/// its default predecessor.
pub(crate) fn ordered(a: &Appearance) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = a
        .thread_details_order
        .iter()
        .filter_map(|id| BLOCKS.iter().find(|b| b.0 == id).map(|b| b.0))
        .collect();
    for (i, b) in BLOCKS.iter().enumerate() {
        if out.contains(&b.0) {
            continue;
        }
        let at = (0..i)
            .rev()
            .find_map(|j| out.iter().position(|o| *o == BLOCKS[j].0))
            .map_or(0, |p| p + 1);
        out.insert(at, b.0);
    }
    out
}

fn group_of(block: &str) -> &'static str {
    BLOCKS.iter().find(|b| b.0 == block).map_or("", |b| b.2)
}

fn item_of(block: &str) -> &'static str {
    BLOCKS.iter().find(|b| b.0 == block).map_or("", |b| b.1)
}

/// Whether a block shows: its item is on, or either of the two items of the relationships block.
fn block_visible(a: &Appearance, block: &str) -> bool {
    if block == "relationships" {
        visible(a, "lineage") || visible(a, "sideChats")
    } else if block == "git" {
        visible(a, "gitActions") || visible(a, "changes")
    } else {
        visible(a, item_of(block))
    }
}

fn label_of(block: &str) -> String {
    let item = item_of(block);
    if block == "relationships" {
        return block_label(block);
    }
    ITEMS
        .iter()
        .find(|i| i.0 == item)
        .map_or_else(|| block_label(block), |i| i.1.text())
}

fn block_label(block: &str) -> String {
    match block {
        "git" => t!("Git actions"),
        "relationships" => t!("Lineage and side chats"),
        _ => t!("Block"),
    }
}

fn is_default(a: &Appearance, default: &Appearance) -> bool {
    a.thread_details_items == default.thread_details_items
        && a.thread_details_order == default.thread_details_order
}

fn reset(a: &mut Appearance, default: &Appearance) {
    a.thread_details_items
        .clone_from(&default.thread_details_items);
    a.thread_details_order
        .clone_from(&default.thread_details_order);
}

/// The checklist (T3's `ThreadDetailsItemsMenuItems`).
pub(crate) fn menu(a: &Appearance, default: &Appearance) -> rune::PopupMenu {
    let mut m = rune::PopupMenu::new()
        .item(rune::PopupItem::new("_title", jsx!("Show in thread details")).enabled(false));
    for (id, label, _) in ITEMS {
        m = m.item(rune::PopupItem::new(id, label.text()).checked(visible(a, id)));
    }
    m.separator().item(
        rune::PopupItem::new("_reset", jsx!("Reset to default")).enabled(!is_default(a, default)),
    )
}

fn pick(state: &mut AppState, picked: Option<&str>) {
    match picked {
        Some("_reset") => {
            let default = state.defaults.appearance.clone();
            state.set_appearance(true, |a| reset(a, &default));
        }
        Some(id) if ITEMS.iter().any(|i| i.0 == id) => {
            let id = id.to_owned();
            state.set_appearance(true, move |a| {
                let now = !visible(a, &id);
                let default = ITEMS.iter().find(|i| i.0 == id).is_some_and(|i| i.2);
                // Stored sparsely: a choice equal to its default is not kept.
                if now == default {
                    a.thread_details_items.remove(&id);
                } else {
                    a.thread_details_items.insert(id, now);
                }
            });
        }
        _ => {}
    }
}

pub(crate) fn open_menu(state: &mut AppState, press: rune::PointerPress, tx: &mut Tx) {
    let menu = menu(&state.settings.appearance, &state.defaults.appearance);
    state.show_menu(tx, menu, press, |state: &mut AppState, picked, _| {
        pick(state, picked)
    });
}

/// The Settings row's control: "{n} of {total} on", opening the checklist.
pub(crate) fn settings_control(state: &AppState, kit: &Kit) -> El {
    let a = &state.settings.appearance;
    let on = ITEMS.iter().filter(|i| visible(a, i.0)).count();
    let label = t!("{enabled} of {total} on", enabled = on, total = ITEMS.len());
    let default = state.defaults.appearance.clone();
    let menu = menu(a, &default);
    row()
        .gap(8.0)
        .center_y()
        .children(crate::appearance_ui::reset_button(
            !is_default(a, &default),
            t!("Reset thread details to default"),
            kit,
            move |a| reset(a, &default),
        ))
        .child(
            row()
                .key("appearance-thread-details")
                .role("button")
                .label(t!(
                    "Thread details: {enabled} of {total} on",
                    enabled = on,
                    total = ITEMS.len()
                ))
                .focusable(true)
                .w(160.0)
                .h(tap(28.0))
                .px(10.0)
                .gap(6.0)
                .center_y()
                .select_box(kit)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.show_menu(
                        tx,
                        menu.clone(),
                        "appearance-thread-details",
                        |state: &mut AppState, picked, _| pick(state, picked),
                    );
                })
                .child(text(label).font(kit.ty.ui).color(kit.c.text_base).grow(1.0))
                .child(rune::icon(&icons::CHEVRON_DOWN, 12.0).color(kit.c.icon_faint)),
        )
}

/// The card's visible blocks in order, each with its grip; blocks of one group sit together and
/// groups are set apart by a line. `None` when nothing shows.
pub(crate) fn compose(
    state: &AppState,
    kit: &Kit,
    block: impl Fn(&str) -> Option<El>,
) -> Option<El> {
    let a = &state.settings.appearance;
    let shown: Vec<(&str, El)> = ordered(a)
        .into_iter()
        .filter(|b| block_visible(a, b))
        .filter_map(|b| block(b).map(|el| (b, el)))
        .collect();
    if shown.is_empty() {
        return None;
    }
    let ids: Vec<&str> = shown.iter().map(|(b, _)| *b).collect();
    // Where a dragged block would land.
    let drop_at = state.details_drag.as_ref().and_then(|(id, dy)| {
        let from = ids.iter().position(|b| b == id)?;
        let to = (from as f32 + dy / BLOCK_STEP)
            .round()
            .clamp(0.0, ids.len() as f32 - 1.0) as usize;
        (to != from).then_some((from, to))
    });
    let mut out = col().w_full();
    let mut last_group: Option<&str> = None;
    for (i, (b, el_)) in shown.into_iter().enumerate() {
        let group = group_of(b);
        if let Some(prev) = last_group
            && (group.is_empty() || prev != group)
        {
            out = out.child(el().w_full().h(1.0).my(4.0).fill(kit.c.border_muted));
        }
        last_group = Some(group);
        if drop_at.is_some_and(|(from, to)| to == i && to < from) {
            out = out.child(el().w_full().h(2.0).radius(1.0).fill(kit.c.border_focus));
        }
        out = out.child(with_grip(b, el_, kit, ids.clone()));
        if drop_at.is_some_and(|(from, to)| to == i && to > from) {
            out = out.child(el().w_full().h(2.0).radius(1.0).fill(kit.c.border_focus));
        }
    }
    Some(out)
}

/// A block with T3's grip in the left gutter (shown on hover), which drags it.
fn with_grip(block: &'static str, body: El, kit: &Kit, ids: Vec<&'static str>) -> El {
    let label = label_of(block);
    let grip = el()
        .key(format!("details-grip-{block}"))
        .role("button")
        .label(t!("Move {label}", label = label.as_str()))
        .help(t!("Move {label}", label = label.as_str()))
        .absolute(-6.0, 0.0)
        .w(10.0)
        .h(tap(32.0))
        .center()
        .group_opacity(0.0, 1.0)
        .on_mouse_drag(
            move |state: &mut AppState, d: &mut rune::Drag, _tx: &mut Tx| match d.phase {
                Phase::Down => state.details_drag = Some((block.to_owned(), 0.0)),
                Phase::Move => {
                    if let Some(drag) = state.details_drag.as_mut() {
                        drag.1 = d.dy;
                    }
                }
                Phase::Up => {
                    let drag = state.details_drag.take();
                    if d.cancelled() {
                        return;
                    }
                    if let Some((id, dy)) = drag
                        && let Some(from) = ids.iter().position(|b| *b == id)
                    {
                        let to = (from as f32 + dy / BLOCK_STEP)
                            .round()
                            .clamp(0.0, ids.len() as f32 - 1.0)
                            as usize;
                        if to != from {
                            state.move_details_block(&ids, from, to);
                        }
                    }
                }
            },
        )
        .child(rune::icon(&icons::GRIP, 12.0).color(kit.c.icon_faint));
    col().w_full().child(body).child(grip)
}

impl AppState {
    /// Moves a shown block from one place to another; the order of every block is saved.
    pub(crate) fn move_details_block(&mut self, shown: &[&str], from: usize, to: usize) {
        let mut all = ordered(&self.settings.appearance);
        let (moving, target) = (shown[from], shown[to]);
        let Some(i) = all.iter().position(|b| *b == moving) else {
            return;
        };
        all.remove(i);
        let j = all.iter().position(|b| *b == target).unwrap_or(all.len());
        all.insert(if to > from { j + 1 } else { j }, moving);
        let default: Vec<&str> = BLOCKS.iter().map(|b| b.0).collect();
        let order: Vec<String> = if all == default {
            vec![]
        } else {
            all.into_iter().map(str::to_owned).collect()
        };
        self.set_appearance(true, move |a| a.thread_details_order = order);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_fills_in_and_defaults_hide() {
        let mut a = Appearance::default();
        assert_eq!(
            ordered(&a),
            [
                "environment",
                "openIn",
                "scripts",
                "branch",
                "git",
                "servers",
                "automations",
                "relationships",
                "tasks",
                "usage",
                "context",
                "machineLoad"
            ]
        );
        a.thread_details_order = vec!["context".into(), "branch".into(), "bogus".into()];
        assert_eq!(
            ordered(&a),
            [
                "environment",
                "openIn",
                "scripts",
                "context",
                "machineLoad",
                "branch",
                "git",
                "servers",
                "automations",
                "relationships",
                "tasks",
                "usage"
            ]
        );
        assert!(!visible(&a, "usage") && visible(&a, "branch"));
        assert!(visible(&a, "lineage") && visible(&a, "sideChats"));
    }
}
