//! Where T3's thread details card sits relative to the chat column
//! (`chat/threadDetailsCardLayout.ts`, `chat/chatCanvasLayout.ts`, `chat/canvasStore.ts`).
//!
//! The card floats inline at the canvas's top-right only while the chat column still keeps its
//! minimum width beside it; the column then shifts left so its edge clears the card by
//! `CLEARANCE`. On a narrower canvas the card is a popover that opens over the chat on demand.

use rune::{El, el, row};
use rune_kit::Kit;

use crate::app::AppState;

pub(crate) const CARD_WIDTH: f32 = 280.0;
pub(crate) const CARD_GAP: f32 = 12.0;
const CLEARANCE: f32 = 32.0;
/// T3's chat lane padding and the chat column's minimum width.
pub(crate) const LANE_PADDING: f32 = 48.0;
const MIN_CHAT_WIDTH: f32 = 640.0;

/// T3's `resolveThreadDetailsCardLayout`: the card sits inline only when the chat column keeps
/// its minimum width beside it.
pub(crate) fn fits_inline(container_width: f32) -> bool {
    container_width - CARD_WIDTH - CARD_GAP - CLEARANCE - LANE_PADDING >= MIN_CHAT_WIDTH
}

/// T3's `resolveChatCanvasLayout` with an inline card: the extra inset on the right that moves
/// the centred chat column left of the card. `max_width` is the column's own cap.
pub(crate) fn lane_inset_end(container_width: f32, max_width: f32) -> f32 {
    let lane_right = container_width - CARD_WIDTH - CARD_GAP - CLEARANCE;
    let centered = max_width.min(container_width - LANE_PADDING * 2.0).max(0.0);
    let width = centered.min(lane_right - LANE_PADDING).max(0.0);
    let center_left = (container_width - width) / 2.0;
    let left = LANE_PADDING.max(center_left.min(lane_right - width));
    (container_width - left * 2.0 - width).max(0.0)
}

/// T3's `chatBeside` for a floating player whose left edge is at `player_x`: the extra inset on
/// the right that narrows the chat column to the left of it, or `None` when the player is clear
/// of the column, or the column would fall under its minimum width (the player then floats over
/// it and keeps off the composer instead).
pub(crate) fn lane_inset_beside_player(
    container_width: f32,
    max_width: f32,
    card: bool,
    player_x: f32,
) -> Option<f32> {
    let lane_right = if card {
        container_width - CARD_WIDTH - CARD_GAP - CLEARANCE
    } else {
        container_width - LANE_PADDING
    };
    let centered = max_width.min(container_width - LANE_PADDING * 2.0).max(0.0);
    let normal_width = centered.min(lane_right - LANE_PADDING).max(0.0);
    let center_left = (container_width - normal_width) / 2.0;
    let normal_left = LANE_PADDING.max(center_left.min(lane_right - normal_width));
    if player_x >= normal_left + normal_width + CARD_GAP {
        return None;
    }
    let width = max_width.min(player_x - CARD_GAP - LANE_PADDING);
    if width < MIN_CHAT_WIDTH {
        return None;
    }
    let left = normal_left.min(player_x - CARD_GAP - width);
    Some((container_width - left * 2.0 - width).max(0.0))
}

/// The popover form of the card, over everything but the menus it opens; a press outside closes
/// it.
pub(crate) fn popover(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    if !state.details_popover || state.details_inline() || state.thread.is_none() {
        return;
    }
    let Some(card) = state
        .thread
        .as_ref()
        .and_then(|t| crate::usage::details_card(state, &t.summary.thread, kit))
    else {
        return;
    };
    if state.compact() {
        if state.top_screen() == crate::layout::Screen::Chat {
            sheet(state, card, kit, overlays);
        }
        return;
    }
    overlays.push(
        el().key("details-popover-dismiss")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .on_press(|state: &mut AppState| state.details_popover = false)
            .a11y_hidden(),
    );
    let below_find = if state.find.is_some() { 44.0 } else { 0.0 };
    overlays.push(
        row()
            .absolute(0.0, crate::frame::bar(44.0) + 12.0 + below_find)
            .w_full()
            .pr(CARD_GAP)
            .child(el().grow(1.0))
            .child(card),
    );
}

/// A compact window shows the card as a sheet from the bottom, within reach of a thumb.
fn sheet(state: &AppState, card: El, kit: &Kit, overlays: &mut Vec<El>) {
    let layout = state.phone.layout.get();
    let [_, right, bottom, left] = layout.insets;
    overlays.push(
        el().key("details-popover-dismiss")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(kit.c.scrim)
            .on_press(|state: &mut AppState| state.details_popover = false)
            .a11y_hidden(),
    );
    overlays.push(
        rune::col()
            .key("details-sheet")
            .pin(Some(0.0), None, Some(0.0), Some(0.0))
            .max_h(layout.height * 0.8)
            .pl(left + 4.0)
            .pr(right + 4.0)
            .pb(bottom)
            .corners([16.0, 16.0, 0.0, 0.0])
            .fill(kit.c.bg_base)
            .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
            .child(
                row()
                    .w_full()
                    .h(20.0)
                    .center()
                    .child(el().w(36.0).h(4.0).radius(2.0).fill(kit.c.border_strong)),
            )
            .child(
                rune::col()
                    .key("details-sheet-scroll")
                    .w_full()
                    .shrink()
                    .min_h(0.0)
                    .scroll(rune::ScrollSpec::default())
                    .child(
                        card.w_full()
                            .fill(rune::Color::TRANSPARENT)
                            .border(0.0, rune::Color::TRANSPARENT),
                    ),
            ),
    );
}

impl AppState {
    /// The chat canvas's width as last laid out, if known.
    fn canvas_width(&self) -> Option<f32> {
        self.row_rects.get("main-area").map(|r| r[2])
    }

    /// Whether the card would sit inline (T3 `detailsCardMode`); unmeasured counts as roomy.
    pub(crate) fn details_inline(&self) -> bool {
        self.canvas_width().is_none_or(fits_inline)
    }

    /// Whether the card is on screen: the setting when inline, the popover flag otherwise.
    pub(crate) fn details_shown(&self) -> bool {
        if self.details_inline() {
            self.settings.appearance.thread_details
        } else {
            self.details_popover
        }
    }

    /// The header button and `threadPanel.toggle`: T3 toggles the inline card or the popover,
    /// whichever the canvas currently allows.
    pub(crate) fn toggle_thread_details(&mut self) {
        if self.details_inline() {
            self.set_appearance(true, |a| a.thread_details = !a.thread_details);
        } else {
            self.details_popover = !self.details_popover;
        }
    }

    /// Makes the card visible (a shortcut that needs it, such as the branch picker).
    pub(crate) fn show_thread_details(&mut self) {
        if self.details_inline() {
            if !self.settings.appearance.thread_details {
                self.set_appearance(true, |a| a.thread_details = true);
            }
        } else {
            self.details_popover = true;
        }
    }

    /// The right inset the timeline and composer lanes take so the chat clears an inline card
    /// and a floating player beside it.
    pub(crate) fn details_lane_inset(&self, max_width: f32) -> f32 {
        let Some(width) = self.canvas_width() else {
            return 0.0;
        };
        let card = self.thread.is_some()
            && self.details_inline()
            && self.settings.appearance.thread_details;
        let max_width = max_width.min(width);
        if let Some(x) = self.float_player_x()
            && let Some(inset) = lane_inset_beside_player(width, max_width, card, x)
        {
            return inset;
        }
        if card {
            lane_inset_end(width, max_width)
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_is_inline_only_with_room_for_the_chat_column() {
        // 640 + 48 + 32 + 12 + 280
        assert!(!fits_inline(1011.0));
        assert!(fits_inline(1012.0));
        assert!(!fits_inline(700.0));
    }

    #[test]
    fn the_chat_column_clears_the_card() {
        for container in [1012.0_f32, 1100.0, 1280.0, 1600.0, 1900.0] {
            let max = 768.0;
            let inset = lane_inset_end(container, max);
            let card_left = container - CARD_WIDTH - CARD_GAP;
            let width = max
                .min(container - LANE_PADDING * 2.0)
                .min(container - inset - LANE_PADDING * 2.0);
            let left = (container - inset - width) / 2.0;
            assert!(left + width <= card_left - CLEARANCE + 0.01, "{container}");
            assert!(left >= LANE_PADDING - 0.01, "{container}");
        }
    }

    #[test]
    fn a_player_beside_the_column_narrows_it_and_a_crowded_one_does_not() {
        // A player far to the right leaves the column alone.
        assert_eq!(lane_inset_beside_player(1600.0, 768.0, false, 1500.0), None);
        // Close to the column's right edge, the column moves left to clear it.
        let inset = lane_inset_beside_player(1600.0, 768.0, false, 1000.0).expect("narrows");
        // The column is centred in what the inset leaves, at its own cap.
        let width = 768.0_f32;
        let left = (1600.0 - inset - width) / 2.0;
        assert!(left + width <= 1000.0 - CARD_GAP + 0.01, "{left}");
        assert!(left >= LANE_PADDING - 0.01 && width >= MIN_CHAT_WIDTH);
        // No room for 640 beside it: the player floats over the column instead.
        assert_eq!(lane_inset_beside_player(1600.0, 768.0, false, 600.0), None);
        // An inline card counts as before when the player is clear of the column.
        assert_eq!(lane_inset_beside_player(1600.0, 768.0, true, 1580.0), None);
    }

    #[test]
    fn a_wide_canvas_keeps_the_column_centred() {
        assert!(lane_inset_end(1900.0, 768.0) < 1.0);
        assert!(lane_inset_end(1100.0, 768.0) > 100.0);
    }
}
