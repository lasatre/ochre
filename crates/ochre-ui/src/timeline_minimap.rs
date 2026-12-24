//! T3's timeline minimap (`components/chat/TimelineMinimap.tsx`, `timelineMinimapItems.ts`,
//! and the `resolveTimelineMinimap*` helpers of `MessagesTimeline.logic.ts`): a rail of strips
//! in the timeline's left gutter, one per user message, that lights the turns on screen, shows
//! a card with the message and the reply on hover, and jumps to a turn.
//!
//! The first half is the pure decisions; the second draws the rail.

use std::rc::Rc;

use ochre_i18n::t;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use rune::{Key, Tx, col, el, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::view::glyph;

/// T3's `TIMELINE_MINIMAP_MIN_ITEMS`: a thread with fewer user messages shows no minimap.
pub(crate) const MIN_ITEMS: usize = 2;
/// T3's `TIMELINE_MINIMAP_TARGET_OFFSET`: where a jumped-to message lands below the top.
pub(crate) const TARGET_OFFSET: f32 = 24.0;
const ITEM_SPACING: f32 = 8.0;
/// `max(4rem, 100% - 14.75rem)`: the rail leaves room above and below for endpoint cards.
const MIN_HEIGHT: f32 = 64.0;
const HEIGHT_RESERVE: f32 = 236.0;
/// Strips are 2 px tall; centres closer than this merge into one bar.
const MIN_MARK_SPACING: f32 = 5.0;
const PERSISTENT_GUTTER: f32 = 48.0;
const HIT_STRIP_LEFT: f32 = 32.0;
const HIT_STRIP_MAX_WIDTH: f32 = 40.0;
const NAVIGATION_REACH: f32 = 14.0;
/// A strip's drawn length (`w-6`).
pub(crate) const STRIP_WIDTH: f32 = 24.0;
/// How much of a message the card reads (T3 bounds parsing work on long messages).
const PREVIEW_UNITS: usize = 1_500;

/// One user message: what a strip stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Item {
    /// The message row's key, which a jump scrolls to.
    pub(crate) key: String,
    /// Its place among the timeline's rows.
    pub(crate) row_index: usize,
    pub(crate) user_text: Option<String>,
    /// The turn's last assistant message.
    pub(crate) assistant_text: Option<String>,
}

/// A timeline row as far as the minimap cares.
pub(crate) enum RowRole<'a> {
    User(&'a str),
    Assistant(&'a str),
    Other,
}

/// T3's `deriveTimelineMinimapItems`: one item per user message, with the last assistant
/// message before the next one.
pub(crate) fn derive_items<'a>(rows: impl IntoIterator<Item = (String, RowRole<'a>)>) -> Vec<Item> {
    let mut items: Vec<Item> = Vec::new();
    for (row_index, (key, role)) in rows.into_iter().enumerate() {
        match role {
            RowRole::User(text) => items.push(Item {
                key,
                row_index,
                user_text: Some(text.to_owned()),
                assistant_text: None,
            }),
            RowRole::Assistant(text) => {
                if let Some(item) = items.last_mut() {
                    item.assistant_text = Some(text.to_owned());
                }
            }
            RowRole::Other => {}
        }
    }
    items
}

/// T3's `resolveTimelineMinimapHeightStyle`: the rail's height in a container of
/// `container_height`.
pub(crate) fn rail_height(item_count: usize, container_height: f32) -> f32 {
    let natural = (item_count.saturating_sub(1) as f32 * ITEM_SPACING).max(1.0);
    natural.min((container_height - HEIGHT_RESERVE).max(MIN_HEIGHT))
}

/// T3's `resolveTimelineMinimapTopPercent`, as a fraction of the rail.
pub(crate) fn top_fraction(index: usize, count: usize) -> f32 {
    if count <= 1 {
        return 0.0;
    }
    index.min(count - 1) as f32 / (count - 1) as f32
}

/// T3's `resolveTimelineMinimapMarkCount`: strips that fit the rail; past that, neighbouring
/// items share one.
pub(crate) fn mark_count(item_count: usize, rail_height: f32) -> usize {
    if rail_height <= 0.0 {
        return item_count;
    }
    let capacity = (rail_height / MIN_MARK_SPACING).floor() as usize + 1;
    item_count.min(capacity.max(2))
}

/// T3's `resolveTimelineMinimapMarkIndex`: the strip nearest the item's own position.
pub(crate) fn mark_index(item: usize, item_count: usize, marks: usize) -> usize {
    if marks >= item_count {
        return item;
    }
    (item as f32 / (item_count - 1) as f32 * (marks - 1) as f32).round() as usize
}

/// T3's `resolveTimelineMinimapIndexFromPointer`.
pub(crate) fn index_from_pointer(
    item_count: usize,
    rail_height: f32,
    pointer_y: f32,
) -> Option<usize> {
    if item_count == 0 || rail_height <= 0.0 {
        return None;
    }
    if item_count == 1 {
        return Some(0);
    }
    let progress = (pointer_y / rail_height).clamp(0.0, 1.0);
    Some(((progress * (item_count - 1) as f32).round() as usize).min(item_count - 1))
}

/// A turn spans its user message up to the next one, so a long reply keeps its strip lit
/// (T3's `isTimelineMinimapTurnVisible`).
pub(crate) fn turn_visible(
    turn_start: usize,
    next_turn_start: Option<usize>,
    visible: Option<(usize, usize)>,
) -> bool {
    visible.is_some_and(|(start, end)| {
        turn_start <= end && next_turn_start.is_none_or(|next| next > start)
    })
}

/// T3's `resolveTimelineMinimapCurrentIndex`: the first user message on screen, otherwise the
/// turn being read.
pub(crate) fn current_index(
    visible: Option<(usize, usize)>,
    row_indices: &[usize],
) -> Option<usize> {
    let (start, end) = visible?;
    let mut preceding = None;
    for (index, row) in row_indices.iter().enumerate() {
        if *row >= start {
            return if *row <= end { Some(index) } else { preceding };
        }
        preceding = Some(index);
    }
    preceding
}

/// T3's `resolveTimelineMinimapHasPersistentGutter`.
pub(crate) fn has_persistent_gutter(side_gutter: f32) -> bool {
    side_gutter >= PERSISTENT_GUTTER
}

/// T3's `resolveTimelineMinimapHitStrip`: where the rail's pointer target sits in the gutter,
/// as (left, width).
pub(crate) fn hit_strip(measured_side_gutter: f32) -> (f32, f32) {
    let gutter = if measured_side_gutter.is_finite() {
        measured_side_gutter.floor().max(0.0)
    } else {
        0.0
    };
    if gutter < HIT_STRIP_LEFT + NAVIGATION_REACH {
        // A hover target in the gutter, left of the sidebar's restore handle.
        return (0.0, gutter.min(8.0));
    }
    (
        HIT_STRIP_LEFT,
        HIT_STRIP_MAX_WIDTH.min(gutter - HIT_STRIP_LEFT),
    )
}

/// T3's `resolveTimelineMinimapNavigationInteractive`.
pub(crate) fn navigation_interactive(collapsed_width: f32) -> bool {
    collapsed_width >= NAVIGATION_REACH
}

/// The fisheye: how long a strip is, by its distance from the strip under the pointer (all
/// short while none is).
pub(crate) fn strip_scale(distance: Option<usize>) -> f32 {
    match distance {
        Some(0) => 1.0,
        Some(1) => 0.667,
        Some(2) => 0.417,
        _ => 0.333,
    }
}

// ---- The card's text ----

/// Whether `text` is a thread link (T3's `parseThreadLinkHref`), which previews as prose.
fn is_thread_link(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("t3-thread://") else {
        return false;
    };
    match rest.strip_prefix("v2/") {
        Some(path) => path
            .split_once('/')
            .is_some_and(|(env, thread)| !env.is_empty() && !thread.is_empty()),
        None => !rest.is_empty(),
    }
}

/// T3's `markdownPlainText`: one line of the text the Markdown renders, without markup or link
/// targets. Blocks, cells and breaks read as a space; a thread autolink reads "a thread".
pub(crate) fn plain_text(markdown: &str) -> String {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_TASKLISTS;
    let mut out = String::new();
    // Text of the link being read, which a thread link replaces.
    let mut link: Option<(usize, String)> = None;
    let mut footnote_depth = 0usize;
    let push = |out: &mut String, link: &mut Option<(usize, String)>, text: &str| {
        out.push_str(text);
        if let Some((_, read)) = link {
            read.push_str(text);
        }
    };
    for event in Parser::new_ext(markdown, options) {
        match event {
            Event::Start(Tag::FootnoteDefinition(_)) => footnote_depth += 1,
            Event::End(TagEnd::FootnoteDefinition) => {
                footnote_depth = footnote_depth.saturating_sub(1)
            }
            _ if footnote_depth > 0 => {}
            // Footnote markers are not part of the message's prose.
            Event::FootnoteReference(_) => {}
            Event::Start(Tag::Link { .. }) => link = Some((out.len(), String::new())),
            Event::End(TagEnd::Link) => {
                if let Some((at, read)) = link.take()
                    && is_thread_link(&read)
                {
                    out.truncate(at);
                    out.push_str("a thread");
                }
            }
            Event::Start(Tag::Image { .. }) | Event::End(TagEnd::Image) => {}
            Event::Text(text)
            | Event::Code(text)
            | Event::InlineMath(text)
            | Event::DisplayMath(text) => push(&mut out, &mut link, &text),
            Event::Html(_) | Event::InlineHtml(_) => {}
            Event::SoftBreak | Event::HardBreak => push(&mut out, &mut link, " "),
            Event::Start(Tag::Emphasis | Tag::Strong | Tag::Strikethrough)
            | Event::End(TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough) => {}
            Event::Start(_) | Event::End(_) | Event::Rule => out.push(' '),
            Event::TaskListMarker(_) => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// T3's `markdownMinimapPreview`: the plain text of the first 1,500 UTF-16 units of a message,
/// never splitting a character; `None` when nothing is left.
fn preview_text(markdown: Option<&str>) -> Option<String> {
    let markdown = markdown?;
    let mut units = 0;
    let end = markdown
        .char_indices()
        .find(|(_, c)| {
            units += c.len_utf16();
            units > PREVIEW_UNITS
        })
        .map_or(markdown.len(), |(at, _)| at);
    let compact = plain_text(&markdown[..end]);
    (!compact.is_empty()).then_some(compact)
}

/// What the card says of an item: the user's line and the reply's.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Preview {
    pub(crate) user_text: Option<String>,
    pub(crate) assistant_text: Option<String>,
}

/// T3's `resolveTimelineMinimapPreview`. `user_label` reads the user's message as the timeline
/// shows it (references and quotes as their labels).
pub(crate) fn preview(item: &Item, user_label: impl Fn(&str) -> String) -> Preview {
    Preview {
        user_text: preview_text(item.user_text.as_deref().map(user_label).as_deref()),
        assistant_text: preview_text(item.assistant_text.as_deref()),
    }
}

// ---- The rail ----

/// What the pointer, the keyboard and the timeline's scroll position say about the rail.
#[derive(Debug, Default)]
pub(crate) struct Live {
    /// The item under the pointer, or the one the keyboard is on.
    pub(crate) active: Option<usize>,
    /// The pointer is over the rail's target: with no persistent gutter, the rail shows only
    /// then.
    pub(crate) hover: bool,
    pub(crate) focused: bool,
    /// The timeline rows on screen, first to last.
    pub(crate) visible: Option<(usize, usize)>,
    /// The turn being read, and whether the timeline is at its end (so no next turn).
    pub(crate) current: Option<usize>,
    pub(crate) at_end: bool,
    /// The rail's turns as timeline row keys, for the previous and next turn shortcuts.
    turns: Vec<String>,
}

/// The header T3's rail container reaches up over, which centres the rail on header and chat.
const HEADER: f32 = 44.0;
/// The card (`w-80`), and the box it is centred in on its strip.
const CARD_WIDTH: f32 = 320.0;
const CARD_BOX: f32 = 128.0;
const NAV_SIZE: f32 = 20.0;

impl AppState {
    /// The timeline's visible rows changed: the turns lit, the turn being read and whether the
    /// timeline is at its end. `true` when the rail needs drawing again.
    pub(crate) fn minimap_visible_rows(
        &mut self,
        row_keys: &[String],
        row_indices: &[usize],
        range: std::ops::Range<usize>,
    ) -> bool {
        let visible = (range.start < range.end).then(|| (range.start, range.end - 1));
        let rect_of = |index: usize| self.row_rects.get(&format!("timeline/{}", row_keys[index]));
        let viewport = self.row_rects.get("timeline");
        // Rows ending within the offset a jump leaves above its target do not count, or Next
        // turn keeps retargeting the same row (1 px absorbs rounding).
        let reading = visible.map(|(start, end)| {
            let inset = TARGET_OFFSET + 1.0;
            let start = viewport
                .and_then(|viewport| {
                    (start..=end)
                        .find(|i| rect_of(*i).is_none_or(|r| r[1] + r[3] > viewport[1] + inset))
                })
                .unwrap_or(start);
            (start, end)
        });
        let current = current_index(reading, row_indices);
        if self.minimap.turns.len() != row_indices.len()
            || self
                .minimap
                .turns
                .iter()
                .zip(row_indices)
                .any(|(key, index)| row_keys.get(*index) != Some(key))
        {
            self.minimap.turns = row_indices
                .iter()
                .filter_map(|index| row_keys.get(*index).cloned())
                .collect();
        }
        // Streaming growth keeps the end within reach of the last row.
        let at_end = range.end >= row_keys.len()
            && match (row_keys.len().checked_sub(1).and_then(rect_of), viewport) {
                (Some(last), Some(viewport)) => {
                    last[1] + last[3] <= viewport[1] + viewport[3] + 40.0
                }
                _ => true,
            };
        let live = &mut self.minimap;
        let changed = live.visible != visible || live.current != current || live.at_end != at_end;
        live.visible = visible;
        live.current = current;
        live.at_end = at_end;
        changed
    }
}

impl AppState {
    /// T3's `thread.previousTurn` and `thread.nextTurn`: the jump of the rail's turn buttons.
    /// `false` when there is no turn that way (the key then goes on).
    pub(crate) fn step_turn(&mut self, next: bool, tx: &mut Tx) -> bool {
        let live = &self.minimap;
        let Some(current) = live.current.filter(|c| *c < live.turns.len()) else {
            return false;
        };
        let target = if next {
            (!live.at_end).then_some(current + 1)
        } else {
            current.checked_sub(1)
        };
        let Some(key) = target.and_then(|t| live.turns.get(t)) else {
            return false;
        };
        let key = key.clone();
        self.follow.jump("timeline");
        tx.scroll_key_to(key, TARGET_OFFSET);
        true
    }
}

/// The jump a click, Enter or a turn button makes: the message's row `TARGET_OFFSET` below the
/// timeline's top.
fn jump(state: &mut AppState, tx: &mut Tx, item: &Item) {
    state.follow.jump("timeline");
    tx.scroll_key_to(item.key.clone(), TARGET_OFFSET);
}

/// The rail, its turn buttons and the card, positioned in the timeline's own box (`timeline`
/// is its window rect) for `lane_left` points of gutter; none with fewer than two messages.
pub(crate) fn overlay(
    state: &AppState,
    kit: &Kit,
    items: &Rc<Vec<Item>>,
    timeline: [f32; 4],
    lane_left: f32,
) -> Vec<rune::El> {
    let count = items.len();
    if count < MIN_ITEMS {
        return Vec::new();
    }
    let live = &state.minimap;
    let persistent = has_persistent_gutter(lane_left);
    let (hit_left, hit_width) = hit_strip(lane_left);
    let [_, _, _, height] = timeline;
    let rail = rail_height(count, height + HEADER);
    let top = ((height - HEADER) / 2.0 - rail / 2.0).max(0.0);
    let shown = persistent || live.hover || live.focused || live.active.is_some();
    let active = live.active.filter(|a| *a < count);
    let current = live.current.filter(|c| *c < count);
    let marks = mark_count(count, rail);
    let active_mark = active.map(|a| mark_index(a, count, marks));
    let row_indices: Vec<usize> = items.iter().map(|i| i.row_index).collect();
    let mut lit = vec![false; marks];
    for (index, item) in items.iter().enumerate() {
        let next = row_indices.get(index + 1).copied();
        if turn_visible(item.row_index, next, live.visible) {
            lit[mark_index(index, count, marks)] = true;
        }
    }
    let interactive = navigation_interactive(hit_width);
    let preview_of = active.and_then(|a| items.get(a)).map(|item| {
        preview(item, |text| {
            let (words, _) = crate::view::inline_refs(text);
            if !words.trim().is_empty() {
                return words;
            }
            // Media alone: its names stand for it.
            let links = ochre_wire::attachments::references(text);
            links
                .into_iter()
                .map(|r| r.label)
                .collect::<Vec<_>>()
                .join(" ")
        })
    });
    let label = t!(
        "Jump to message: {text}",
        text = preview_of
            .as_ref()
            .and_then(|p| p.user_text.clone())
            .unwrap_or_else(|| t!("User message"))
    );

    let mut hit = el()
        .key("timeline-minimap")
        .role("button")
        .label(label)
        .focusable(true)
        .absolute(hit_left, top)
        .size(hit_width, rail)
        .wheel_scrolls("timeline")
        .on_hover_change({
            move |state: &mut AppState, inside: bool, _: &mut Tx| {
                state.minimap.hover = inside;
                if !inside && !state.minimap.focused {
                    state.minimap.active = None;
                }
            }
        })
        .on_pointer_move_local(
            move |state: &mut AppState, at: rune::PointerEvent, _: &mut Tx| {
                let next = index_from_pointer(count, at.h, at.y);
                if state.minimap.active != next {
                    state.minimap.active = next;
                }
            },
        )
        .on_focus_change({
            move |state: &mut AppState, focused: bool, _: &mut Tx| {
                state.minimap.focused = focused;
                state.minimap.active = if focused {
                    state.minimap.active.or(current).or(Some(0))
                } else {
                    None
                };
            }
        })
        .on_press_tx({
            let items = items.clone();
            move |state: &mut AppState, tx: &mut Tx| {
                let at = tx.press_point();
                let picked = at.and_then(|p| index_from_pointer(items.len(), p.h, p.y));
                if let Some(item) = picked.and_then(|i| items.get(i)) {
                    jump(state, tx, item);
                }
                state.minimap.active = None;
            }
        })
        .on_key({
            let items = items.clone();
            move |state: &mut AppState, event: &rune::KeyEvent, tx: &mut Tx| {
                let last = items.len() - 1;
                let live = &mut state.minimap;
                match &event.key {
                    Key::Down => live.active = Some((live.active.unwrap_or(0) + 1).min(last)),
                    Key::Up => live.active = Some(live.active.unwrap_or(0).saturating_sub(1)),
                    Key::Home => live.active = Some(0),
                    Key::End => live.active = Some(last),
                    Key::Enter => {
                        if let Some(item) = live.active.and_then(|a| items.get(a)) {
                            jump(state, tx, item);
                        }
                    }
                    Key::Text(space) if space == " " => {
                        if let Some(item) = live.active.and_then(|a| items.get(a)) {
                            jump(state, tx, item);
                        }
                    }
                    _ => return false,
                }
                true
            }
        });
    if shown {
        for (mark, lit) in lit.iter().enumerate() {
            let scale = strip_scale(active_mark.map(|a| mark.abs_diff(a)));
            let color = if *lit {
                kit.c.text_base.alpha(0.55)
            } else if active_mark == Some(mark) {
                kit.c.text_muted.alpha(0.6)
            } else {
                kit.c.text_muted.alpha(0.25)
            };
            let y = top_fraction(mark, marks) * rail;
            hit = hit.child(
                el().absolute(0.0, y - 1.0)
                    .size(STRIP_WIDTH * scale, 2.0)
                    .radius(1.0)
                    .fill(color),
            );
        }
    }
    let mut out = vec![hit];

    // Previous and next turn, past the rail's ends; they appear under the pointer.
    if shown && interactive {
        let button = |previous: bool, target: Option<usize>| {
            let name = if previous {
                t!("Previous turn")
            } else {
                t!("Next turn")
            };
            let y = if previous {
                top - 6.0 - NAV_SIZE
            } else {
                top + rail + 6.0
            };
            let items = items.clone();
            let mut b = el()
                .key(if previous {
                    "timeline-minimap-previous"
                } else {
                    "timeline-minimap-next"
                })
                .role("button")
                .label(name.clone())
                .help(name)
                .absolute(hit_left + 4.0 - NAV_SIZE / 2.0, y.max(0.0))
                .size(NAV_SIZE, NAV_SIZE)
                .center()
                .radius(6.0)
                .hover_group()
                .child(
                    glyph(
                        if previous {
                            &icons::CHEVRON_UP
                        } else {
                            &icons::CHEVRON_DOWN
                        },
                        16.0,
                        kit.c.text_base.alpha(0.9),
                    )
                    .group_opacity(0.0, 1.0),
                );
            if let Some(target) = target {
                b = b.focusable(true).hover(kit.c.hover).on_press_tx(
                    move |state: &mut AppState, tx: &mut Tx| {
                        if let Some(item) = items.get(target) {
                            jump(state, tx, item);
                        }
                    },
                );
            } else {
                b = b.inert().opacity(0.5);
            }
            b
        };
        let previous = current.and_then(|c| c.checked_sub(1));
        let next = current
            .filter(|_| !live.at_end)
            .map(|c| c + 1)
            .filter(|n| *n < count);
        out.push(button(true, previous));
        out.push(button(false, next));
    }

    // The card, display only: it overlaps the messages and the strip keeps tracking beneath it.
    if let (Some(index), Some(preview)) = (active, preview_of) {
        let y = top + top_fraction(index, count) * rail;
        let user = preview.user_text.unwrap_or_else(|| t!("User message"));
        let card = col()
            .w_full()
            .padding(12.0)
            .gap(4.0)
            .radius(12.0)
            .fill(kit.c.surface_float)
            .border(1.0, kit.c.border_muted)
            .shadow(8.0, 24.0, rune::Color::BLACK.alpha(0.25))
            .child(
                text(user)
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base)
                    .truncate(),
            )
            .children(preview.assistant_text.map(|reply| {
                text(reply)
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted)
                    .wrap()
                    .max_lines(3)
            }));
        out.push(
            col()
                .key("timeline-minimap-card")
                .absolute(hit_left + 32.0, (y - CARD_BOX / 2.0).max(0.0))
                .w(CARD_WIDTH)
                .h(CARD_BOX)
                .center()
                .child(card),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hit_strip_stays_inside_the_gutter() {
        for (gutter, left, width) in [
            (256.0, 32.0, 40.0),
            (48.0, 32.0, 16.0),
            (32.0, 0.0, 8.0),
            (24.0, 0.0, 8.0),
            (6.0, 0.0, 6.0),
            (0.0, 0.0, 0.0),
            (-4.0, 0.0, 0.0),
        ] {
            assert_eq!(hit_strip(gutter), (left, width), "gutter {gutter}");
        }
        assert_eq!(hit_strip(f32::NAN), (0.0, 0.0));
    }

    #[test]
    fn a_turn_stays_lit_while_only_its_reply_is_on_screen() {
        // Turn rows 10..499, viewport inside the reply.
        assert!(turn_visible(10, Some(500), Some((200, 210))));
        assert!(turn_visible(500, None, Some((600, 610))));
        assert!(!turn_visible(500, None, Some((200, 210))));
        assert!(!turn_visible(10, Some(500), Some((500, 510))));
        assert!(!turn_visible(10, Some(500), None));
    }

    #[test]
    fn the_current_turn_is_the_first_visible_message_or_the_one_being_read() {
        let rows = [0, 10, 30];
        assert_eq!(current_index(Some((8, 12)), &rows), Some(1));
        assert_eq!(current_index(Some((15, 20)), &rows), Some(1));
        assert_eq!(current_index(Some((0, 5)), &rows), Some(0));
        assert_eq!(current_index(Some((40, 50)), &rows), Some(2));
        assert_eq!(current_index(None, &rows), None);
        assert_eq!(current_index(Some((0, 5)), &[]), None);
    }

    #[test]
    fn the_rail_is_as_tall_as_its_items_until_the_timeline_is_short() {
        // Natural height: 8 px between neighbours.
        assert_eq!(rail_height(2, 800.0), 8.0);
        assert_eq!(rail_height(11, 800.0), 80.0);
        // Capped by the container less the card room, never under 4rem.
        assert_eq!(rail_height(200, 800.0), 800.0 - 236.0);
        assert_eq!(rail_height(200, 300.0), 64.0);
        assert_eq!(rail_height(1, 800.0), 1.0);
    }

    #[test]
    fn strips_group_when_the_rail_is_too_short_for_every_item() {
        // Capacity is one strip per 5 px, and at least two.
        assert_eq!(mark_count(10, 80.0), 10);
        assert_eq!(mark_count(100, 80.0), 17);
        assert_eq!(mark_count(100, 2.0), 2);
        assert_eq!(mark_count(100, 0.0), 100);
        assert_eq!(mark_index(3, 10, 10), 3);
        assert_eq!(mark_index(0, 100, 17), 0);
        assert_eq!(mark_index(99, 100, 17), 16);
        assert_eq!(mark_index(50, 100, 17), 8);
        assert_eq!(top_fraction(0, 5), 0.0);
        assert_eq!(top_fraction(2, 5), 0.5);
        assert_eq!(top_fraction(9, 5), 1.0);
        assert_eq!(top_fraction(0, 1), 0.0);
    }

    #[test]
    fn the_pointer_picks_the_nearest_item() {
        assert_eq!(index_from_pointer(0, 100.0, 10.0), None);
        assert_eq!(index_from_pointer(5, 0.0, 10.0), None);
        assert_eq!(index_from_pointer(1, 100.0, 10.0), Some(0));
        assert_eq!(index_from_pointer(5, 100.0, -20.0), Some(0));
        assert_eq!(index_from_pointer(5, 100.0, 50.0), Some(2));
        assert_eq!(index_from_pointer(5, 100.0, 500.0), Some(4));
        assert_eq!(index_from_pointer(5, 100.0, 87.0), Some(3));
    }

    #[test]
    fn the_fisheye_shortens_strips_away_from_the_pointer() {
        assert_eq!(strip_scale(Some(0)), 1.0);
        assert_eq!(strip_scale(Some(1)), 0.667);
        assert_eq!(strip_scale(Some(2)), 0.417);
        assert_eq!(strip_scale(Some(5)), 0.333);
        assert_eq!(strip_scale(None), 0.333);
        assert!(has_persistent_gutter(48.0) && !has_persistent_gutter(47.0));
        assert!(navigation_interactive(14.0) && !navigation_interactive(8.0));
    }

    #[test]
    fn one_item_per_user_message_with_the_turns_last_reply() {
        let rows = vec![
            ("link".to_owned(), RowRole::Other),
            ("u1".to_owned(), RowRole::User("first")),
            ("a1".to_owned(), RowRole::Assistant("thinking")),
            ("a2".to_owned(), RowRole::Assistant("done")),
            ("u2".to_owned(), RowRole::User("second")),
        ];
        let items = derive_items(rows);
        assert_eq!(
            items,
            [
                Item {
                    key: "u1".into(),
                    row_index: 1,
                    user_text: Some("first".into()),
                    assistant_text: Some("done".into()),
                },
                Item {
                    key: "u2".into(),
                    row_index: 4,
                    user_text: Some("second".into()),
                    assistant_text: None,
                },
            ]
        );
        // A reply before any message belongs to no turn.
        assert!(derive_items([("a".to_owned(), RowRole::Assistant("x"))]).is_empty());
    }

    fn assistant(text: &str) -> Item {
        Item {
            key: "turn-1".into(),
            row_index: 0,
            user_text: None,
            assistant_text: Some(text.into()),
        }
    }

    fn assistant_preview(text: &str) -> Option<String> {
        preview(&assistant(text), str::to_owned).assistant_text
    }

    #[test]
    fn a_thread_autolink_previews_as_prose_not_its_url() {
        assert_eq!(
            assistant_preview(
                "Started <t3-thread://v2/env-1/thread-1> and [Fix CI](t3-thread://v2/env-1/t2)."
            )
            .as_deref(),
            Some("Started a thread and Fix CI.")
        );
    }

    #[test]
    fn a_tight_list_items_inline_text_runs_together_as_in_a_paragraph() {
        assert_eq!(
            assistant_preview(
                "Done:\n\n- **Cache**: warm on start.\n- Run `vp test`, then [ship](https://example.com/ship)."
            )
            .as_deref(),
            Some("Done: Cache: warm on start. Run vp test, then ship.")
        );
        assert_eq!(
            assistant_preview("- **One**\n  - two\n\n  three\n- ```\n  four\n  ```").as_deref(),
            Some("One two three four")
        );
    }

    #[test]
    fn footnote_markers_and_the_footnote_list_stay_out_of_the_preview() {
        assert_eq!(
            assistant_preview(
                "Checked the cache first[^1] and it was stale.\n\n[^1]: Redis TTL is 60s."
            )
            .as_deref(),
            Some("Checked the cache first and it was stale.")
        );
    }

    #[test]
    fn the_preview_slice_does_not_split_a_surrogate_pair() {
        let start = "[Build log](https://example.com/builds/1042/log?sig=";
        let end = ") ";
        let pad = "a".repeat(1_499 - start.len() - end.len());
        let user = format!("{start}{pad}{end}\u{1f389} the release build passed");
        let item = Item {
            key: "turn-1".into(),
            row_index: 0,
            user_text: Some(user),
            assistant_text: None,
        };
        assert_eq!(
            preview(&item, str::to_owned).user_text.as_deref(),
            Some("Build log")
        );
    }

    #[test]
    fn an_empty_message_has_no_preview_and_the_user_label_applies_first() {
        let item = Item {
            key: "turn-1".into(),
            row_index: 0,
            user_text: Some("see ![x](attachment:a.png)".into()),
            assistant_text: Some("  \n ".into()),
        };
        let shown = preview(&item, |text| {
            text.replace("![x](attachment:a.png)", "a.png")
        });
        assert_eq!(shown.user_text.as_deref(), Some("see a.png"));
        assert_eq!(shown.assistant_text, None);
    }
}
