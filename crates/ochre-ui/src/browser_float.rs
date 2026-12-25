//! T3's floating preview (`ThreadPreviewMiniPlayer.tsx`, `previewMiniPlayerLayout.ts`,
//! `previewMiniPlayerGesture.ts`): the browser tab's page moves out of the right panel to a small
//! player over the chat. The web view is the same one; only its bounds change.
//!
//! The player keeps the page's shape (its source size), stays inside the chat column and out of
//! the way of the composer and the details card, and can be dragged by its header or resized from
//! any edge or corner. The chat column does not reflow around it as T3's canvas does.

use ochre_i18n::t;
use ochre_wire::preview::ResizeDirection;
use rune::{Cursor, Drag, El, Phase, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::browser_view::tab_title;
use crate::files::Tab;
use crate::icons;
use crate::view::glyph;

pub(crate) const EDGE_GAP: f32 = 12.0;
pub(crate) const CORNER_RADIUS: f32 = 12.0;
pub(crate) const HEADER: f32 = 28.0;
/// The window's header row above the chat column's content.
fn chat_header() -> f32 {
    crate::frame::bar(44.0)
}
const MIN_SIZE: (f32, f32) = (240.0, 150.0);
const DEFAULT_BOX: (f32, f32) = (320.0, 320.0);
/// The source size of a page that has none to go by (T3's fill viewport default).
const DEFAULT_SOURCE: (f32, f32) = (1280.0, 800.0);
/// How far the resize handles reach outside the player.
const HANDLE: f32 = 8.0;

type Size = (f32, f32);

/// The player: where its top-left is in the chat column, and the size of its page (the header is
/// above it, outside `height`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frame {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Frame {
    fn player(&self) -> Size {
        (self.width, self.height + HEADER)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    left: f32,
    right: f32,
}

fn span_of(x: f32, width: f32) -> Span {
    Span {
        left: x,
        right: x + width,
    }
}

fn overlap(a: Span, b: Span) -> bool {
    a.left < b.right && a.right > b.left
}

/// What the player keeps clear of: the composer along the bottom (its height from the bottom of
/// the column) and the details card in the top-right corner (its bottom edge).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Obstacles {
    composer: Option<(Span, f32)>,
    details: Option<(Span, f32)>,
}

fn floor_for(span: Span, container: Size, obstacles: &Obstacles) -> f32 {
    match obstacles.composer {
        Some((c, height)) if overlap(span, c) => container.1 - height.max(0.0),
        _ => container.1,
    }
}

fn ceiling_for(span: Span, obstacles: &Obstacles) -> f32 {
    match obstacles.details {
        Some((d, bottom)) if overlap(span, d) => bottom.max(0.0),
        _ => 0.0,
    }
}

/// The room the page may take (header included in the height).
fn available_area(container: Size, obstacles: &Obstacles, span: Option<Span>) -> Size {
    let height = match span {
        Some(span) => floor_for(span, container, obstacles) - ceiling_for(span, obstacles),
        None => container.1 - obstacles.composer.map_or(0.0, |(_, h)| h.max(0.0)),
    };
    (container.0 - EDGE_GAP * 2.0, height - EDGE_GAP * 2.0)
}

fn min_width(source: Size) -> f32 {
    MIN_SIZE.0.max(MIN_SIZE.1 * source.0 / source.1)
}

/// The page size nearest `desired` wide that keeps the source's shape inside `max` (the whole
/// player, header included).
fn fit_width(desired: f32, source: Size, max: Size, minimum: f32) -> Size {
    let aspect = source.0 / source.1;
    let width = desired
        .max(minimum)
        .min(max.0.max(1.0))
        .min(((max.1 - HEADER).max(1.0)) * aspect);
    (width.round(), (width / aspect).round())
}

fn default_width(source: Size) -> f32 {
    DEFAULT_BOX.0.min(DEFAULT_BOX.1 * source.0 / source.1)
}

fn clamp_to_container(pos: (f32, f32), container: Size, player: Size, min_x: f32) -> (f32, f32) {
    (
        pos.0
            .max(min_x)
            .max(EDGE_GAP)
            .min(EDGE_GAP.max(container.0 - player.0 - EDGE_GAP)),
        pos.1
            .max(EDGE_GAP)
            .min(EDGE_GAP.max(container.1 - player.1 - EDGE_GAP)),
    )
}

fn overlaps_obstacle(
    pos: (f32, f32),
    player: Size,
    container: Size,
    obstacles: &Obstacles,
) -> bool {
    let span = span_of(pos.0, player.0);
    pos.1 + player.1 > floor_for(span, container, obstacles) || pos.1 < ceiling_for(span, obstacles)
}

/// T3's `clampPreviewMiniPlayerPosition`: inside the column, and when that lands on the composer
/// or the card, the nearest free spot: moved up or down, or beside it.
fn clamp_position(
    pos: (f32, f32),
    container: Size,
    player: Size,
    obstacles: &Obstacles,
    min_x: f32,
) -> (f32, f32) {
    let inside = clamp_to_container(pos, container, player, min_x);
    if !overlaps_obstacle(inside, player, container, obstacles) {
        return inside;
    }
    let fit_rows = |x: f32| {
        let span = span_of(x, player.0);
        let y = (inside.1)
            .min(floor_for(span, container, obstacles) - EDGE_GAP - player.1)
            .max(ceiling_for(span, obstacles) + EDGE_GAP)
            .max(EDGE_GAP)
            .min(container.1 - EDGE_GAP - player.1);
        (x, y)
    };
    let fallback = fit_rows(inside.0);
    let span = span_of(inside.0, player.0);
    let beside: Vec<f32> = [obstacles.composer, obstacles.details]
        .into_iter()
        .flatten()
        .filter(|(o, _)| overlap(span, *o))
        .flat_map(|(o, _)| [o.left - EDGE_GAP - player.0, o.right + EDGE_GAP])
        .collect();
    let mut best = fallback;
    let mut best_distance = if overlaps_obstacle(fallback, player, container, obstacles) {
        f32::INFINITY
    } else {
        (fallback.1 - inside.1).abs()
    };
    for x in beside {
        let candidate = fit_rows(x);
        if clamp_to_container(candidate, container, player, min_x).0 != x
            || overlaps_obstacle(candidate, player, container, obstacles)
        {
            continue;
        }
        let distance = (x - inside.0).abs() + (candidate.1 - inside.1).abs();
        if distance < best_distance {
            best = candidate;
            best_distance = distance;
        }
    }
    best
}

/// T3's `resolvePreviewMiniPlayerFrame`: laid out per frame and never stored, so a narrow window
/// keeps the width that was chosen.
pub(crate) fn resolve_frame(
    width: Option<f32>,
    position: Option<(f32, f32)>,
    source: Size,
    container: Size,
    obstacles: &Obstacles,
) -> Frame {
    let held = position.zip(width);
    let area = available_area(
        container,
        &match held {
            Some(_) => Obstacles {
                composer: obstacles.composer,
                details: None,
            },
            None => *obstacles,
        },
        held.map(|(p, w)| span_of(clamp_to_container(p, container, (w, 0.0), EDGE_GAP).0, w)),
    );
    let (w, h) = fit_width(
        width.unwrap_or_else(|| default_width(source)),
        source,
        area,
        width.unwrap_or_else(|| min_width(source)),
    );
    let anchored = position.unwrap_or(match obstacles.details {
        Some((d, bottom)) => (d.right - w, bottom + EDGE_GAP),
        None => (container.0 - EDGE_GAP - w, EDGE_GAP),
    });
    let (x, y) = clamp_position(anchored, container, (w, h + HEADER), obstacles, EDGE_GAP);
    Frame {
        x,
        y,
        width: w,
        height: h,
    }
}

/// T3's `resizePreviewMiniPlayer`: the frame after a handle is dragged `delta` from `start`, in
/// the source's shape.
pub(crate) fn resize_frame(
    start: Frame,
    direction: ResizeDirection,
    delta: (f32, f32),
    source: Size,
    container: Size,
    obstacles: &Obstacles,
) -> Frame {
    use ResizeDirection::*;
    let east = matches!(direction, East | NorthEast | SouthEast);
    let west = matches!(direction, West | NorthWest | SouthWest);
    let north = matches!(direction, North | NorthEast | NorthWest);
    let south = matches!(direction, South | SouthEast | SouthWest);
    let player = start.player();
    let right = start.x + player.0;
    let bottom = start.y + player.1;
    let span = span_of(start.x, player.0);
    let floor = floor_for(span, container, obstacles);
    let ceiling = ceiling_for(span, obstacles);
    let max = (
        if west {
            right - EDGE_GAP
        } else if east {
            container.0 - EDGE_GAP - start.x
        } else {
            container.0 - EDGE_GAP * 2.0
        },
        if north {
            bottom - ceiling - EDGE_GAP
        } else if south {
            floor - EDGE_GAP - start.y
        } else {
            floor - ceiling - EDGE_GAP * 2.0
        },
    );
    let desired_width = start.width
        + if east {
            delta.0
        } else if west {
            -delta.0
        } else {
            0.0
        };
    let desired_height = start.height
        + if south {
            delta.1
        } else if north {
            -delta.1
        } else {
            0.0
        };
    let (horizontal, vertical) = (east || west, north || south);
    let aspect = source.0 / source.1;
    // Project onto the aspect-ratio diagonal; switching to the dominant axis jumps when the two
    // axes move in opposite directions.
    let desired = if horizontal && vertical {
        (desired_width + desired_height / aspect) / (1.0 + 1.0 / (aspect * aspect))
    } else if horizontal {
        desired_width
    } else {
        desired_height * aspect
    };
    let (w, h) = fit_width(desired, source, max, start.width.min(min_width(source)));
    let size_player = (w, h + HEADER);
    let position = clamp_position(
        (
            if west { right - w } else { start.x },
            if north {
                bottom - size_player.1
            } else {
                start.y
            },
        ),
        container,
        size_player,
        obstacles,
        EDGE_GAP,
    );
    Frame {
        x: position.0,
        y: position.1,
        width: w,
        height: h,
    }
}

/// A gesture in progress: the frame it began at and, for a resize, the handle's direction.
#[derive(Clone, Copy)]
struct Gesture {
    start: Frame,
    direction: Option<ResizeDirection>,
    source: Size,
}

/// The floating tab and what the person chose of its frame.
pub(crate) struct Float {
    pub(crate) tab: String,
    /// None until dragged: the player sits in the top-right corner, under the details card.
    position: Option<(f32, f32)>,
    width: Option<f32>,
    /// The page's size when it floated, whose shape the player keeps.
    source: Size,
    gesture: Option<Gesture>,
}

impl Float {
    fn new(tab: &str, source: Size) -> Self {
        Self {
            tab: tab.to_owned(),
            position: None,
            width: None,
            source,
            gesture: None,
        }
    }
}

/// The chat column's rect, and what the player keeps clear of, from the last layout.
struct Room {
    /// The column below its header: window coordinates.
    rect: [f32; 4],
    obstacles: Obstacles,
}

impl AppState {
    fn float_room(&self) -> Room {
        let window = self.browser.window_size();
        let main = self
            .row_rects
            .get("main-area")
            .copied()
            .unwrap_or([0.0, 0.0, window[0], window[1]]);
        let rect = [
            main[0],
            main[1] + chat_header(),
            main[2],
            (main[3] - chat_header()).max(1.0),
        ];
        let composer = self.row_rects.get("composer-area").map(|c| {
            (
                span_of(0.0, rect[2]),
                (rect[1] + rect[3] - c[1]).clamp(0.0, rect[3]),
            )
        });
        let details_shown = self.details_shown() && self.details_inline();
        let details = self
            .row_rects
            .get("details-card")
            .filter(|_| details_shown)
            .map(|d| {
                (
                    Span {
                        left: d[0] - rect[0],
                        right: d[0] + d[2] - rect[0],
                    },
                    d[1] + d[3] - rect[1],
                )
            });
        Room {
            rect,
            obstacles: Obstacles { composer, details },
        }
    }

    /// Moves a browser tab out of the panel into the player.
    pub(crate) fn browser_float(&mut self, tab: &str) {
        // T3 keeps the player's place and width when another page takes it over.
        let mut kept = None;
        if let Some(old) = self.browser.tools.float.as_ref().map(|f| f.tab.clone())
            && old != tab
        {
            kept = self
                .browser
                .tools
                .float
                .as_ref()
                .map(|f| (f.position, f.width));
            self.browser_unfloat(&old);
        }
        let source = self
            .browser
            .tab(tab)
            .and_then(|t| {
                t.viewport
                    .size()
                    .map(|(w, h)| (w as f32 * t.zoom as f32, h as f32 * t.zoom as f32))
            })
            .or_else(|| {
                self.browser
                    .tools
                    .areas
                    .get(tab)
                    .map(|(a, _)| (a[2], a[3]))
                    .filter(|s| s.0 > 0.0 && s.1 > 0.0)
            })
            .unwrap_or(DEFAULT_SOURCE);
        let at = self
            .files
            .tabs
            .iter()
            .position(|t| matches!(t, Tab::Browser(id) if id == tab));
        if let Some(at) = at {
            self.files.tabs.remove(at);
            self.files.active = self
                .files
                .active
                .min(self.files.tabs.len().saturating_sub(1));
        }
        let mut float = Float::new(tab, source);
        if let Some((position, width)) = kept {
            float.position = position;
            float.width = width;
        }
        self.browser.tools.float = Some(float);
    }

    /// "Open in right panel".
    pub(crate) fn browser_unfloat(&mut self, tab: &str) {
        if self
            .browser
            .tools
            .float
            .as_ref()
            .is_some_and(|f| f.tab == tab)
        {
            self.browser.tools.float = None;
            self.show_tab(Tab::Browser(tab.to_owned()));
        }
    }

    /// The close button of the player closes the tab.
    pub(crate) fn browser_close_float(&mut self, tab: &str) {
        if self
            .browser
            .tools
            .float
            .as_ref()
            .is_some_and(|f| f.tab == tab)
        {
            self.browser.tools.float = None;
            self.close_browser_tab(tab);
        }
    }

    /// Closing the right panel floats its browser tab when Settings > Browser says so.
    pub(crate) fn float_on_panel_close(&mut self) {
        if !self.settings.browser.auto_show_floating_preview {
            return;
        }
        if let Some(Tab::Browser(id)) = self.active_tab().cloned()
            && self
                .browser
                .tab(&id)
                .is_some_and(|t| !matches!(t.nav, ochre_wire::preview::NavStatus::Idle))
        {
            self.browser_float(&id);
        }
    }

    /// Where the shown player's left edge is in the chat column (window points from its left),
    /// for the chat column to make room beside it.
    pub(crate) fn float_player_x(&self) -> Option<f32> {
        let float = self.browser.tools.float.as_ref()?;
        self.browser.tab(&float.tab)?;
        if self.browser.window_size()[0] <= 0.0 {
            return None;
        }
        let room = self.float_room();
        Some(self.float_frame(float, &room).x)
    }

    /// The player's frame in the chat column now.
    fn float_frame(&self, float: &Float, room: &Room) -> Frame {
        resolve_frame(
            float.width,
            float.position,
            float.source,
            (room.rect[2], room.rect[3]),
            &room.obstacles,
        )
    }

    /// A drag of the header (`direction` none) or of a handle.
    fn float_gesture(
        &mut self,
        phase: Phase,
        dx: f32,
        dy: f32,
        direction: Option<ResizeDirection>,
    ) {
        let room = self.float_room();
        let container = (room.rect[2], room.rect[3]);
        let Some(float) = self.browser.tools.float.as_mut() else {
            return;
        };
        match phase {
            Phase::Down => {
                let start = resolve_frame(
                    float.width,
                    float.position,
                    float.source,
                    container,
                    &room.obstacles,
                );
                float.gesture = Some(Gesture {
                    start,
                    direction,
                    source: float.source,
                });
            }
            Phase::Move => {
                let Some(gesture) = float.gesture else {
                    return;
                };
                match gesture.direction {
                    None => {
                        float.position = Some(clamp_position(
                            (gesture.start.x + dx, gesture.start.y + dy),
                            container,
                            gesture.start.player(),
                            &room.obstacles,
                            EDGE_GAP,
                        ));
                    }
                    Some(direction) => {
                        let frame = resize_frame(
                            gesture.start,
                            direction,
                            (dx, dy),
                            gesture.source,
                            container,
                            &room.obstacles,
                        );
                        float.width = Some(frame.width);
                        float.position = Some((frame.x, frame.y));
                    }
                }
            }
            Phase::Up => float.gesture = None,
        }
    }
}

fn header_button(
    key: &str,
    icon: &'static rune::Icon,
    label: String,
    kit: &Kit,
    on: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    el().key(key.to_owned())
        .role("button")
        .label(label.clone())
        .help(label)
        .focusable(true)
        .size(22.0, 22.0)
        .center()
        .radius(kit.radius.sm)
        .hover(kit.c.hover)
        .on_press_tx(on)
        .child(glyph(icon, 13.0, kit.c.icon_muted))
}

/// One invisible handle around the player: where it sits and what it does.
fn handle(direction: ResizeDirection, at: [f32; 4], cursor: Cursor) -> El {
    el().key(format!("browser-float-resize-{direction:?}"))
        .absolute(at[0], at[1])
        .size(at[2], at[3])
        .hit()
        .cursor(cursor)
        .on_drag(move |state: &mut AppState, drag: &mut Drag, _tx: &mut Tx| {
            state.float_gesture(drag.phase, drag.dx, drag.dy, Some(direction));
        })
}

/// The player, over the chat; none while no tab floats in this thread.
pub(crate) fn player(state: &AppState, kit: &Kit) -> Option<El> {
    let float = state.browser.tools.float.as_ref()?;
    let tab = state.browser.tab(&float.tab)?;
    let window = state.browser.window_size();
    if window[0] <= 0.0 {
        return None;
    }
    let room = state.float_room();
    let frame = state.float_frame(float, &room);
    let (x, y) = (room.rect[0] + frame.x, room.rect[1] + frame.y);
    let (open_id, close_id, view_id) = (tab.tab_id.clone(), tab.tab_id.clone(), tab.tab_id.clone());
    state.browser.mark_shown(&tab.tab_id);
    let header = row()
        .key("browser-float-header")
        .w_full()
        .h(HEADER)
        .pl(10.0)
        .pr(6.0)
        .gap(4.0)
        .center_y()
        .fill(kit.c.layer_01)
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .cursor(Cursor::Grab)
        .on_drag(|state: &mut AppState, drag: &mut Drag, _tx: &mut Tx| {
            state.float_gesture(drag.phase, drag.dx, drag.dy, None);
        })
        .child(
            text(tab_title(Some(tab)))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(header_button(
            "browser-float-open",
            &icons::PANEL,
            t!("Open in right panel"),
            kit,
            move |state, _| state.browser_unfloat(&open_id),
        ))
        .child(header_button(
            "browser-float-close",
            &icons::CLOSE,
            t!("Close floating preview"),
            kit,
            move |state, _| state.browser_close_float(&close_id),
        ));
    let page = el()
        .key(format!("browser-view-{}", tab.tab_id))
        .w_full()
        .grow(1.0)
        .fill(kit.c.bg_base)
        .on_layout_tx(move |state: &mut AppState, rect, tx: &mut Tx| {
            state.browser_area(&view_id, rect, tx.scale());
        })
        .children(state.browser.page_element(&tab.tab_id));
    let (w, h) = (frame.width, frame.height + HEADER);
    let h2 = HANDLE * 2.0;
    use ResizeDirection::*;
    let player = col()
        .key("browser-float")
        .absolute(HANDLE, HANDLE)
        .w(w)
        .h(h)
        .radius(CORNER_RADIUS)
        .border(1.0, kit.c.border_base)
        .fill(kit.c.bg_base)
        .clip_rounded(CORNER_RADIUS)
        .child(header)
        .child(page);
    // The page is a native window, which covers whatever is drawn over it: the handles that reach
    // the page's edges lie in the margin outside the player.
    Some(
        el().key("browser-float-frame")
            .absolute(x - HANDLE, y - HANDLE)
            .size(w + h2, h + h2)
            .child(player)
            .child(handle(
                North,
                [HANDLE, HANDLE / 2.0, w, HANDLE],
                Cursor::ResizeNs,
            ))
            .child(handle(
                South,
                [HANDLE, HANDLE + h, w, HANDLE],
                Cursor::ResizeNs,
            ))
            .child(handle(West, [0.0, HANDLE, HANDLE, h], Cursor::ResizeEw))
            .child(handle(
                East,
                [HANDLE + w, HANDLE, HANDLE, h],
                Cursor::ResizeEw,
            ))
            .child(handle(
                NorthWest,
                [0.0, 0.0, 16.0, 16.0],
                Cursor::ResizeNwse,
            ))
            .child(handle(NorthEast, [w, 0.0, 16.0, 16.0], Cursor::ResizeNesw))
            .child(handle(SouthWest, [0.0, h, 16.0, 16.0], Cursor::ResizeNesw))
            .child(handle(SouthEast, [w, h, 16.0, 16.0], Cursor::ResizeNwse)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTAINER: Size = (900.0, 700.0);
    const SOURCE: Size = (1280.0, 800.0);

    fn composer() -> Obstacles {
        Obstacles {
            composer: Some((span_of(0.0, CONTAINER.0), 150.0)),
            details: None,
        }
    }

    #[test]
    fn the_player_starts_in_the_top_right_corner() {
        let frame = resolve_frame(None, None, SOURCE, CONTAINER, &Obstacles::default());
        // 320 wide at the source's shape.
        assert_eq!((frame.width, frame.height), (320.0, 200.0));
        assert_eq!((frame.x, frame.y), (900.0 - 12.0 - 320.0, 12.0));
    }

    #[test]
    fn the_player_starts_under_the_details_card() {
        let obstacles = Obstacles {
            composer: None,
            details: Some((
                Span {
                    left: 560.0,
                    right: 880.0,
                },
                140.0,
            )),
        };
        let frame = resolve_frame(None, None, SOURCE, CONTAINER, &obstacles);
        assert_eq!((frame.x, frame.y), (880.0 - 320.0, 152.0));
    }

    #[test]
    fn a_player_dragged_onto_the_composer_moves_off_it() {
        let player = (320.0, 228.0);
        // Dropped on the composer: it rests above it.
        let up = clamp_position((300.0, 600.0), CONTAINER, player, &composer(), EDGE_GAP);
        assert_eq!(up.1, 700.0 - 150.0 - 12.0 - 228.0);
        // Free space is left alone.
        let free = clamp_position((300.0, 100.0), CONTAINER, player, &composer(), EDGE_GAP);
        assert_eq!(free, (300.0, 100.0));
        // Outside the column it comes back to the gap.
        let out = clamp_position((-50.0, -50.0), CONTAINER, player, &composer(), EDGE_GAP);
        assert_eq!(out, (EDGE_GAP, EDGE_GAP));
    }

    #[test]
    fn a_player_beside_the_card_takes_the_free_side() {
        let obstacles = Obstacles {
            composer: None,
            details: Some((
                Span {
                    left: 560.0,
                    right: 880.0,
                },
                140.0,
            )),
        };
        let player = (320.0, 228.0);
        // Over the card, near its left edge: slides left of the card, or sits under it.
        let moved = clamp_position((520.0, 20.0), CONTAINER, player, &obstacles, EDGE_GAP);
        assert!(!overlaps_obstacle(moved, player, CONTAINER, &obstacles));
        assert!(moved.0 + player.0 <= 560.0 - EDGE_GAP + 0.01 || moved.1 >= 140.0 + EDGE_GAP);
    }

    #[test]
    fn resizing_keeps_the_pages_shape_and_the_opposite_corner() {
        let start = resolve_frame(
            Some(320.0),
            Some((500.0, 300.0)),
            SOURCE,
            CONTAINER,
            &Obstacles::default(),
        );
        let bigger = resize_frame(
            start,
            ResizeDirection::NorthWest,
            (-60.0, -60.0),
            SOURCE,
            CONTAINER,
            &Obstacles::default(),
        );
        assert!((bigger.width / bigger.height - 1.6).abs() < 0.02);
        assert!(bigger.width > start.width);
        // The bottom-right corner stays.
        assert_eq!(
            (bigger.x + bigger.width, bigger.y + bigger.height),
            (start.x + start.width, start.y + start.height)
        );
        // Never below the minimum.
        let small = resize_frame(
            start,
            ResizeDirection::East,
            (-1000.0, 0.0),
            SOURCE,
            CONTAINER,
            &Obstacles::default(),
        );
        assert_eq!(small.width, 240.0);
        // Never into the composer: dragging the bottom edge down stops above it.
        let tall = resize_frame(
            start,
            ResizeDirection::South,
            (0.0, 1000.0),
            SOURCE,
            CONTAINER,
            &composer(),
        );
        assert!(tall.y + tall.height + HEADER <= 700.0 - 150.0 - EDGE_GAP + 1.0);
    }

    #[test]
    fn a_chosen_width_survives_a_narrow_window() {
        let wide = resolve_frame(
            Some(500.0),
            Some((300.0, 100.0)),
            SOURCE,
            CONTAINER,
            &Obstacles::default(),
        );
        assert_eq!(wide.width, 500.0);
        let narrow = resolve_frame(
            Some(500.0),
            Some((300.0, 100.0)),
            SOURCE,
            (400.0, 700.0),
            &Obstacles::default(),
        );
        assert_eq!(narrow.width, 376.0);
        // Back in a wide window the width it was given is back.
        let again = resolve_frame(
            Some(500.0),
            Some((300.0, 100.0)),
            SOURCE,
            CONTAINER,
            &Obstacles::default(),
        );
        assert_eq!(again.width, 500.0);
    }

    #[test]
    fn another_page_takes_over_the_players_place_and_width() {
        let mut state = crate::browser_ui::tests::state();
        let thread = state.selected.clone().expect("thread");
        let mut open = || {
            let tab = state
                .client
                .preview_open(&thread, Some("https://example.com/"), None)
                .expect("opens");
            state.browser_refresh_tabs();
            tab.tab_id
        };
        let (first, second) = (open(), open());
        state.browser_float(&first);
        let float = state.browser.tools.float.as_mut().expect("floats");
        float.position = Some((40.0, 60.0));
        float.width = Some(500.0);
        state.browser_float(&second);
        let float = state.browser.tools.float.as_ref().expect("floats");
        assert_eq!(float.tab, second);
        assert_eq!(
            (float.position, float.width),
            (Some((40.0, 60.0)), Some(500.0))
        );
        // Closing the player forgets them.
        state.browser_unfloat(&second);
        state.browser_float(&second);
        let float = state.browser.tools.float.as_ref().expect("floats");
        assert_eq!((float.position, float.width), (None, None));
    }
}
