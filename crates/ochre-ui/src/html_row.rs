//! T3's `html-render` timeline row (`HtmlRenderTimelineRow`, `HtmlRenderFrame`), shown as a
//! picture of the page.
//!
//! T3 keeps each page live inline. A live child web view cannot be clipped by a scrolling list,
//! takes the wheel, covers overlays and costs tens of megabytes, so Ochre shows a PNG of the page
//! at the row's width in the theme the window paints with, and runs one live view only for full
//! screen (`html_dialog.rs`). A row asks for its picture when it is first on screen; the picture
//! is kept on disk beside the page (`ochre_wire::html_render::snapshot`).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use ochre_core::{Item, ItemId, ItemKind};
use ochre_i18n::{jsx, t};
use ochre_wire::html_render::snapshot::SnapshotKey;
use ochre_wire::html_render::{COLUMN_WIDTH, Reference, frame_height, reference_from_tool_call};
use ochre_wire::settings::HtmlPreviewWidth;
use rune::{El, Pixels, SurfaceFit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Kit};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::layout::tap;
use crate::mcp_app_ui::AppRow;
use crate::view::glyph;

/// T3's `MAX_MEASURED_CONTENT_HEIGHTS`: pages whose last height a remounted row opens at.
pub(crate) const MAX_HEIGHTS: usize = 200;
/// Decoded pictures kept once none of them is on screen; the ones on screen are never dropped.
const DECODED_KEPT: usize = 12;
const DECODED_BYTES: usize = 192 * 1024 * 1024;
/// A row counts as on screen this long after it was last built.
const SEEN_SECS: f64 = 3.0;
/// The padding at each side of the timeline column.
const LANE_PADDING: f32 = 24.0;
/// T3's `72rem`, what a Wide preview may grow to.
const WIDE: f32 = 1152.0;

/// The height each page last reported, least recently used out first.
#[derive(Default)]
pub(crate) struct HeightCache {
    entries: Vec<(String, u32)>,
}

impl HeightCache {
    pub(crate) fn remember(&mut self, attachment_id: &str, height: u32) {
        self.entries.retain(|(id, _)| id != attachment_id);
        self.entries.push((attachment_id.to_owned(), height));
        if self.entries.len() > MAX_HEIGHTS {
            self.entries.remove(0);
        }
    }

    pub(crate) fn get(&self, attachment_id: &str) -> Option<u32> {
        self.entries
            .iter()
            .find(|(id, _)| id == attachment_id)
            .map(|(_, height)| *height)
    }
}

/// Where a preview sits across the chat canvas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Lane {
    /// The preview's left edge relative to the chat column's.
    pub(crate) offset: f32,
    pub(crate) width: f32,
}

/// T3's `resolveChatCanvasLayout` for the preview lane, without a floating player (Ochre's does
/// not reflow the chat): a preview wider than the chat column stays centred on it while that
/// fits, and clear of the details card (`card_left`, the canvas's own x of the card's left edge).
pub(crate) fn lane(
    container: f32,
    chat_left: f32,
    chat_width: f32,
    padding: f32,
    max_width: f32,
    card_left: Option<f32>,
) -> Lane {
    // T3's `DETAILS_CARD_CLEARANCE`.
    const CLEARANCE: f32 = 32.0;
    let lane_end = card_left.map_or(container - padding, |left| left - CLEARANCE);
    let wanted = max_width.min(lane_end - padding);
    if wanted > chat_width {
        let left = padding.max((chat_left + (chat_width - wanted) / 2.0).min(lane_end - wanted));
        Lane {
            offset: left - chat_left,
            width: wanted,
        }
    } else {
        Lane {
            offset: 0.0,
            width: chat_width,
        }
    }
}

/// The reference a finished `html_render` call left in its item (T3's `htmlRenderFromToolItem`
/// for a completed dynamic tool); a call that failed or is still running has none and shows as
/// the ordinary tool row.
pub(crate) fn reference_of(item: &Item) -> Option<Reference> {
    match &item.kind {
        ItemKind::ToolCall {
            name,
            output: Some(output),
            is_error: false,
            ..
        } => reference_from_tool_call(name, Some(output)),
        _ => None,
    }
}

/// A rendered picture and its decoded image, which is let go of when it is far off screen.
struct Picture {
    content_height: u32,
    file: String,
    pixels: RefCell<Option<Pixels>>,
    bytes: usize,
    last_used: Cell<f64>,
}

/// What the timeline rows keep for their pictures.
#[derive(Default)]
pub(crate) struct HtmlRows {
    pictures: HashMap<SnapshotKey, Picture>,
    /// The picture each page shows: the newest one finished, while a newer one renders.
    shown: HashMap<String, SnapshotKey>,
    pending: HashSet<SnapshotKey>,
    failed: HashSet<SnapshotKey>,
    /// Pages whose latest picture could not be made, and which have none to show.
    broken: HashSet<String>,
    heights: RefCell<HeightCache>,
    /// Pages whose rows were built lately, by when.
    wanted: RefCell<HashMap<String, f64>>,
    /// The references of the rows built lately, for the debug hook that opens one full screen.
    #[cfg(debug_assertions)]
    debug_refs: RefCell<HashMap<String, Reference>>,
    #[cfg(debug_assertions)]
    debug_opened: bool,
    #[cfg(debug_assertions)]
    debug_app_opened: bool,
    #[cfg(debug_assertions)]
    debug_flipped: bool,
    /// Each row's column (its x and width) and the display scale, as last laid out.
    columns: HashMap<String, ([f32; 2], f32)>,
    /// The rows that show an MCP app rather than a page, by the app's document.
    apps: RefCell<HashMap<String, AppRow>>,
    /// Apps that asked to be closed: their rows say so until "Show app".
    closed: RefCell<HashSet<String>>,
}

impl HtmlRows {
    /// An app asked to be closed (T3 swaps its frame for "The {server} app was closed").
    pub(crate) fn close_app(&self, attachment_id: &str) {
        self.closed.borrow_mut().insert(attachment_id.to_owned());
    }

    /// Whether the app of this document was closed and its row says so.
    pub(crate) fn app_closed(&self, attachment_id: &str) -> bool {
        self.closed.borrow().contains(attachment_id)
    }

    /// Records where a row's column is; true when it moved, so the row is built again.
    pub(crate) fn set_column(
        &mut self,
        attachment_id: &str,
        x: f32,
        width: f32,
        scale: f32,
    ) -> bool {
        let now = ([x, width], scale);
        self.columns.insert(attachment_id.to_owned(), now) != Some(now)
    }

    /// The decoded picture to draw, started on a thread of its own when it is not decoded.
    fn pixels(
        &self,
        key: &SnapshotKey,
        clock: f64,
        client: &ochre_client::Client,
    ) -> Option<Pixels> {
        let picture = self.pictures.get(key)?;
        picture.last_used.set(clock);
        let mut slot = picture.pixels.borrow_mut();
        if slot.is_none() {
            let pixels = Pixels::new();
            let (reader, file, target) = (client.clone(), picture.file.clone(), pixels.clone());
            client.spawn(async move {
                use base64::Engine as _;
                let asset = ochre_wire::workspace::AssetRef::Attachment { file };
                let Ok(got) = reader.call::<ochre_wire::method::AssetGet>(asset).await else {
                    return;
                };
                let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(got.data) else {
                    return;
                };
                if let Ok(image) = crate::media_cache::load_picture(&bytes) {
                    let rgba = image.to_rgba8();
                    target.set(rgba.width(), rgba.height(), rgba.into_raw());
                }
            });
            *slot = Some(pixels);
        }
        slot.clone()
    }

    /// Lets go of decoded pictures of rows that are not on screen, oldest first, while there are
    /// too many or they take too much.
    fn evict(&self, clock: f64) {
        let mut decoded: Vec<(f64, usize, &Picture)> = self
            .pictures
            .values()
            .filter(|p| p.pixels.borrow().is_some())
            .map(|p| (p.last_used.get(), p.bytes, p))
            .collect();
        let mut bytes: usize = decoded.iter().map(|(_, b, _)| b).sum();
        let mut count = decoded.len();
        decoded.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (last, size, picture) in decoded {
            if count <= DECODED_KEPT && bytes <= DECODED_BYTES {
                break;
            }
            if clock - last < SEEN_SECS {
                break;
            }
            *picture.pixels.borrow_mut() = None;
            count -= 1;
            bytes = bytes.saturating_sub(size);
        }
    }
}

/// Where a page's row puts its picture: the lane in the canvas and the column it sits in.
fn lane_of(state: &AppState, x: f32, width: f32) -> Lane {
    let Some(main) = state.row_rects.get("main-area") else {
        return Lane { offset: 0.0, width };
    };
    let setting = state.settings.appearance.html_preview_width;
    let max = match setting {
        HtmlPreviewWidth::Chat => width,
        HtmlPreviewWidth::Wide => WIDE,
        HtmlPreviewWidth::Full => main[2],
    };
    let card_left = (state.thread.is_some()
        && state.details_inline()
        && state.settings.appearance.thread_details)
        .then(|| main[2] - crate::details_layout::CARD_WIDTH - crate::details_layout::CARD_GAP);
    lane(main[2], x - main[0], width, LANE_PADDING, max, card_left)
}

/// The row: the page's picture in its lane, as tall as the page is at that width.
pub(crate) fn render(
    state: &AppState,
    item_id: &ItemId,
    reference: &Reference,
    app: Option<&AppRow>,
    kit: &Kit,
) -> El {
    let rows = &*state.html_rows;
    let id = reference.attachment_id.clone();
    if let Some(app) = app {
        if rows.app_closed(&id) {
            return closed_row(item_id, app, &id, kit);
        }
        rows.apps.borrow_mut().insert(id.clone(), app.clone());
    }
    rows.wanted.borrow_mut().insert(id.clone(), state.clock);
    #[cfg(debug_assertions)]
    rows.debug_refs
        .borrow_mut()
        .insert(id.clone(), reference.clone());
    let column = rows.columns.get(&id).copied();
    let (x, width) = column.map_or((0.0, COLUMN_WIDTH as f32), |(c, _)| (c[0], c[1]));
    let lane = column.map_or(Lane { offset: 0.0, width }, |_| lane_of(state, x, width));
    let shown = rows.shown.get(&id).and_then(|key| {
        let picture = rows.pictures.get(key)?;
        Some((key, picture))
    });
    let pixels = shown.and_then(|(key, _)| rows.pixels(key, state.clock, &state.client));
    let picture_width = shown.map_or(lane.width, |(key, _)| (key.width as f32).min(lane.width));
    let content = shown
        .map(|(_, picture)| picture.content_height)
        .or_else(|| rows.heights.borrow().get(&id));
    let natural = frame_height(reference, lane.width as u32, content.map(f64::from)) as f32;
    // A picture made wider than the row is shown smaller until the right one arrives.
    let height = match shown {
        Some((key, _)) if key.width as f32 > picture_width => (natural * picture_width
            / key.width as f32)
            .round()
            .max(1.0),
        _ => natural,
    };
    let broken = shown.is_none() && rows.broken.contains(&id);
    let frame = if broken {
        let failed = if app.is_some() {
            t!(
                "Unable to load the {server} app",
                server = reference.title.as_str()
            )
        } else {
            t!("Unable to load {title}", title = reference.title.as_str())
        };
        col()
            .w(lane.width)
            .h(height)
            .center()
            .child(text(failed).font(kit.ty.small).color(kit.c.text_muted))
    } else if let Some(pixels) = pixels {
        el().w(picture_width)
            .h(height)
            .pixels_fit(&pixels, SurfaceFit::Fit)
    } else {
        // Nothing is animated while it renders: the page's place, at the height it will have.
        el().w(lane.width)
            .h(height)
            .radius(kit.radius.md)
            .fill(kit.c.layer_01.alpha(0.5))
    };
    let column_id = id.clone();
    let opened = reference.clone();
    let opened_app = app.cloned();
    let open_label = t!("Open full screen");
    // The timeline puts its own layout callback on a row's root, so this one sits inside it.
    col()
        .key(format!("html-render-{item_id}"))
        .w_full()
        .h(height)
        .hover_group()
        .child(
            col()
                .w_full()
                .h(height)
                .on_layout_tx(move |state: &mut AppState, rect, tx: &mut Tx| {
                    let moved =
                        state
                            .html_rows
                            .set_column(&column_id, rect[0], rect[2], tx.scale());
                    if !moved {
                        tx.live_only();
                    }
                })
                .child(row().ml(lane.offset).child(frame)),
        )
        .child(
            row()
                .absolute(0.0, 8.0)
                .w_full()
                .pr(8.0 + (width - lane.width - lane.offset).max(0.0))
                .child(el().grow(1.0))
                .child(
                    el().key(format!("html-open-{item_id}"))
                        .role("button")
                        .label(open_label.clone())
                        .help(open_label)
                        .help_side(rune::Side::Left)
                        .focusable(true)
                        .size(tap(24.0), tap(24.0))
                        .center()
                        .radius(kit.radius.md)
                        .fill(kit.c.surface_float)
                        .border(1.0, kit.c.border_base)
                        .hover(kit.c.hover)
                        .group_opacity(crate::layout::at_rest(), 1.0)
                        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| match &opened_app {
                            Some(app) => state.open_mcp_app_dialog(app.clone(), Some(tx)),
                            None => state.open_html_dialog(opened.clone(), Some(tx)),
                        })
                        .child(glyph(&icons::MAXIMIZE, 14.0, kit.c.icon_muted)),
                ),
        )
}

/// T3's closed app: a line saying so, and "Show app" to bring it back.
fn closed_row(item_id: &ItemId, app: &AppRow, attachment_id: &str, kit: &Kit) -> El {
    let id = attachment_id.to_owned();
    row()
        .key(format!("html-render-{item_id}"))
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_base)
        .child(
            text(t!(
                "The {server} app was closed",
                server = app.app.server.as_str()
            ))
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .grow(1.0)
            .shrink()
            .min_w(0.0),
        )
        .child(
            Button::new(jsx!("Show app"))
                .variant(ButtonVariant::Ghost)
                .on_press(move |state: &mut AppState| {
                    state.html_rows.closed.borrow_mut().remove(&id);
                })
                .build(kit),
        )
}

/// `OCHRE_DEBUG_HTML_SNAPSHOT=<png>`: every page's picture is this file, saved where the engine
/// looks, for headless checks that have no capture view (debug builds only).
#[cfg(debug_assertions)]
fn debug_premade_picture(
    platform: &dyn crate::platform::Platform,
    dir: &std::path::Path,
    key: &SnapshotKey,
) {
    let Some(png) = platform.env("OCHRE_DEBUG_HTML_SNAPSHOT") else {
        return;
    };
    let png = std::path::Path::new(&png);
    let Ok(bytes) = platform.read(png) else {
        return;
    };
    let Ok((_, pixels)) = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())
        .and_then(|reader| reader.into_dimensions().map_err(|e| e.to_string()))
    else {
        return;
    };
    let content = (pixels as f32 / (key.scale as f32 / 100.0)).round() as u32;
    let _ = platform.create_dir_all(dir);
    let _ = platform.copy(png, &dir.join(key.file_name(content)));
}

impl AppState {
    /// `OCHRE_DEBUG_FLIP_SCHEME=<secs>`: switches light and dark once after that long, for
    /// real-window checks that re-render pictures (debug builds).
    #[cfg(debug_assertions)]
    fn debug_flip_scheme(&mut self) {
        let Some(after) = self
            .platform
            .env("OCHRE_DEBUG_FLIP_SCHEME")
            .and_then(|v| v.trim().parse::<f64>().ok())
        else {
            return;
        };
        if self.html_rows.debug_flipped || self.clock < after {
            return;
        }
        self.html_rows.debug_flipped = true;
        let dark = crate::theme::is_dark(&self.settings.appearance, self.system_dark.get());
        let to = if dark {
            ochre_wire::settings::ColorScheme::Light
        } else {
            ochre_wire::settings::ColorScheme::Dark
        };
        self.set_appearance(true, |a| a.color_scheme = to);
    }

    /// `OCHRE_DEBUG_HTML_DIALOG=<zoom percent>`: opens the first HTML reply on screen full screen
    /// once (debug builds; real-window checks have no input to press the button with).
    #[cfg(debug_assertions)]
    fn debug_open_html_dialog(&mut self) {
        let Some(zoom) = self.platform.env("OCHRE_DEBUG_HTML_DIALOG") else {
            return;
        };
        if self.html_rows.debug_opened || self.html_dialog.is_some() {
            return;
        }
        let Some(reference) = self.html_rows.debug_refs.borrow().values().next().cloned() else {
            return;
        };
        self.html_rows.debug_opened = true;
        self.open_html_dialog(reference, None);
        if let Ok(percent) = zoom.trim().parse::<u32>() {
            self.html_dialog_zoom(percent);
        }
    }

    /// `OCHRE_DEBUG_MCP_APP_DIALOG=<secs>`: opens the first MCP app on screen live once, after
    /// that many seconds (debug builds; real-window checks have no input to press the button with).
    #[cfg(debug_assertions)]
    fn debug_open_mcp_dialog(&mut self) {
        let Some(after) = self
            .platform
            .env("OCHRE_DEBUG_MCP_APP_DIALOG")
            .and_then(|v| v.trim().parse::<f64>().ok())
        else {
            return;
        };
        if self.html_rows.debug_app_opened || self.clock < after || self.mcp_dialog.is_some() {
            return;
        }
        let Some(app) = self.html_rows.apps.borrow().values().next().cloned() else {
            return;
        };
        self.html_rows.debug_app_opened = true;
        self.open_mcp_app_dialog(app, None);
    }

    /// Asks for the pictures of the rows on screen at their width in the theme now, and lets go
    /// of decoded pictures nothing shows. Called every frame, cheap while nothing is wanted.
    pub(crate) fn html_rows_tick(&mut self) -> bool {
        let clock = self.clock;
        let wanted: Vec<String> = {
            let mut wanted = self.html_rows.wanted.borrow_mut();
            wanted.retain(|_, at| clock - *at < SEEN_SECS * 10.0);
            wanted
                .iter()
                .filter(|(_, at)| clock - **at < SEEN_SECS)
                .map(|(id, _)| id.clone())
                .collect()
        };
        self.html_rows.evict(clock);
        #[cfg(debug_assertions)]
        {
            self.debug_open_html_dialog();
            self.debug_open_mcp_dialog();
            self.debug_flip_scheme();
        }
        if wanted.is_empty() {
            return false;
        }
        let theme =
            crate::theme::html_theme(&self.settings.appearance, self.system_dark.get(), None);
        let mut changed = false;
        for id in wanted {
            let Some((column, scale)) = self.html_rows.columns.get(&id).copied() else {
                continue;
            };
            let lane = lane_of(self, column[0], column[1]);
            let key = SnapshotKey::new(&id, lane.width, scale, &theme);
            let rows = &mut *self.html_rows;
            if rows.pictures.contains_key(&key) {
                changed |= rows.shown.insert(id.clone(), key.clone()).as_ref() != Some(&key);
                continue;
            }
            if rows.pending.contains(&key) || rows.failed.contains(&key) {
                continue;
            }
            rows.pending.insert(key.clone());
            let (client, theme, width) = (self.client.clone(), theme.clone(), lane.width);
            let app = self.html_rows.apps.borrow().get(&id).cloned();
            #[cfg(debug_assertions)]
            let attachments = self.platform.data_dir().join("attachments");
            #[cfg(debug_assertions)]
            let platform = self.platform.clone();
            self.spawn_message(async move {
                #[cfg(debug_assertions)]
                debug_premade_picture(&*platform, &attachments, &key);
                let result = match app {
                    Some(app) => {
                        client
                            .call::<ochre_wire::method::McpAppSnapshotMethod>(
                                ochre_wire::mcp_app::SnapshotParams {
                                    thread: app.thread,
                                    item_id: app.item,
                                    width,
                                    scale,
                                    theme,
                                },
                            )
                            .await
                    }
                    None => {
                        client
                            .call::<ochre_wire::method::HtmlSnapshotMethod>(
                                ochre_wire::html_render::snapshot::SnapshotParams {
                                    attachment_id: key.attachment_id.clone(),
                                    width,
                                    scale,
                                    theme,
                                },
                            )
                            .await
                    }
                };
                Incoming::HtmlSnapshot {
                    key,
                    result: result
                        .map(|p| (p.file, p.content_height))
                        .map_err(|e| e.message()),
                }
            });
        }
        changed
    }

    /// A picture was made, or could not be.
    pub(crate) fn html_snapshot_ready(
        &mut self,
        key: SnapshotKey,
        result: Result<(String, u32), String>,
    ) {
        let rows = &mut *self.html_rows;
        rows.pending.remove(&key);
        match result {
            Ok((file, content_height)) => {
                rows.heights
                    .borrow_mut()
                    .remember(&key.attachment_id, content_height);
                let bytes = (key.width as usize * key.scale as usize / 100)
                    * (content_height as usize * key.scale as usize / 100)
                    * 4;
                // A new theme leaves nothing worth keeping of the old one.
                rows.pictures
                    .retain(|k, _| k.attachment_id != key.attachment_id || k.theme == key.theme);
                rows.pictures.insert(
                    key.clone(),
                    Picture {
                        content_height,
                        file,
                        pixels: RefCell::new(None),
                        bytes,
                        last_used: Cell::new(self.clock),
                    },
                );
                rows.broken.remove(&key.attachment_id);
                rows.shown.insert(key.attachment_id.clone(), key);
            }
            Err(reason) => {
                eprintln!("no picture of HTML reply {}: {reason}", key.attachment_id);
                if !rows.shown.contains_key(&key.attachment_id) {
                    rows.broken.insert(key.attachment_id.clone());
                }
                rows.failed.insert(key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remounted_row_opens_at_the_height_its_page_last_had() {
        let mut cache = HeightCache::default();
        cache.remember("a", 300);
        cache.remember("b", 400);
        assert_eq!(cache.get("a"), Some(300));
        cache.remember("a", 350);
        assert_eq!(cache.get("a"), Some(350));
        assert_eq!(cache.entries.len(), 2);
        assert_eq!(cache.get("none"), None);
    }

    #[test]
    fn the_height_cache_forgets_the_least_recently_used_page_past_200() {
        let mut cache = HeightCache::default();
        for n in 0..MAX_HEIGHTS {
            cache.remember(&format!("p{n}"), 100 + n as u32);
        }
        // Touching the oldest makes the next one the oldest.
        cache.remember("p0", 999);
        cache.remember("new", 1);
        assert_eq!(cache.entries.len(), MAX_HEIGHTS);
        assert_eq!(cache.get("p0"), Some(999));
        assert_eq!(cache.get("p1"), None);
        assert_eq!(cache.get("new"), Some(1));
    }

    #[test]
    fn a_preview_as_wide_as_the_chat_stays_in_the_chat_column() {
        let narrow = lane(1400.0, 356.0, 688.0, 24.0, 688.0, None);
        assert_eq!(
            narrow,
            Lane {
                offset: 0.0,
                width: 688.0
            }
        );
    }

    #[test]
    fn a_wide_preview_is_centred_on_the_chat_column() {
        // Canvas 1400, chat 688 wide at 356: 1152 wide fits with 24 padding at each side.
        let wide = lane(1400.0, 356.0, 688.0, 24.0, 1152.0, None);
        assert_eq!(wide.width, 1152.0);
        assert_eq!(wide.offset, -232.0);
        // The canvas bounds it: 1000 leaves 24 at each side, so 952.
        let tight = lane(1000.0, 156.0, 688.0, 24.0, 1152.0, None);
        assert_eq!(tight.width, 952.0);
        assert_eq!(tight.offset, -132.0);
    }

    #[test]
    fn a_wide_preview_keeps_clear_of_the_details_card() {
        // The card's left edge at 1400 - 280 - 12; the lane ends 32 before it.
        let card = 1400.0 - 280.0 - 12.0;
        let beside = lane(1400.0, 100.0, 688.0, 24.0, 1152.0, Some(card));
        assert_eq!(beside.width, card - 32.0 - 24.0);
        assert!(100.0 + beside.offset >= 24.0, "not past the padding");
        assert!(100.0 + beside.offset + beside.width <= card - 32.0);
    }

    #[test]
    fn no_room_for_a_wider_preview_leaves_the_chat_column() {
        let cramped = lane(730.0, 24.0, 688.0, 24.0, 1152.0, None);
        assert_eq!(
            cramped,
            Lane {
                offset: 0.0,
                width: 688.0
            }
        );
    }

    fn on_screen(state: &mut AppState, id: &str, width: f32) {
        state
            .html_rows
            .wanted
            .borrow_mut()
            .insert(id.into(), state.clock);
        state.html_rows.set_column(id, 100.0, width, 1.5);
    }

    #[test]
    fn a_row_on_screen_asks_once_for_its_picture_and_again_for_a_new_theme_or_width() {
        let mut state = crate::browser_ui::tests::state();
        on_screen(&mut state, "p-html", 688.0);
        state.html_rows_tick();
        assert_eq!(state.html_rows.pending.len(), 1);
        state.html_rows_tick();
        assert_eq!(state.html_rows.pending.len(), 1, "one request per picture");
        // A new theme is another picture.
        state.settings.appearance.contrast = 150;
        state.html_rows_tick();
        assert_eq!(state.html_rows.pending.len(), 2);
        // So is another width bucket, but not a pixel more.
        state.html_rows.set_column("p-html", 100.0, 693.0, 1.5);
        state.html_rows_tick();
        assert_eq!(state.html_rows.pending.len(), 2);
        state.html_rows.set_column("p-html", 100.0, 800.0, 1.5);
        state.html_rows_tick();
        assert_eq!(state.html_rows.pending.len(), 3);
    }

    #[test]
    fn a_row_that_is_not_on_screen_asks_for_nothing() {
        let mut state = crate::browser_ui::tests::state();
        on_screen(&mut state, "p-html", 688.0);
        state.clock = 60.0;
        state.html_rows_tick();
        assert!(state.html_rows.pending.is_empty());
    }

    fn key_in(state: &AppState, id: &str, width: f32) -> SnapshotKey {
        let theme = crate::theme::html_theme(&state.settings.appearance, false, None);
        SnapshotKey::new(id, width, 1.5, &theme)
    }

    #[test]
    fn a_finished_picture_is_shown_and_a_failed_one_says_so() {
        let mut state = crate::browser_ui::tests::state();
        let key = key_in(&state, "p-html", 688.0);
        state.html_snapshot_ready(key.clone(), Ok(("x.png".into(), 412)));
        assert_eq!(state.html_rows.shown.get("p-html"), Some(&key));
        assert_eq!(state.html_rows.heights.borrow().get("p-html"), Some(412));
        // A later failure keeps what is shown.
        let wider = key_in(&state, "p-html", 800.0);
        state.html_snapshot_ready(wider.clone(), Err("slow".into()));
        assert!(state.html_rows.failed.contains(&wider));
        assert!(!state.html_rows.broken.contains("p-html"));
        // A page with no picture and a failure is broken.
        let other = key_in(&state, "q-html", 688.0);
        state.html_snapshot_ready(other, Err("slow".into()));
        assert!(state.html_rows.broken.contains("q-html"));
    }

    #[test]
    fn a_new_theme_forgets_the_old_themes_pictures() {
        let mut state = crate::browser_ui::tests::state();
        let old = key_in(&state, "p-html", 688.0);
        state.html_snapshot_ready(old.clone(), Ok(("a.png".into(), 100)));
        state.settings.appearance.contrast = 150;
        let new = key_in(&state, "p-html", 688.0);
        assert_ne!(old, new);
        state.html_snapshot_ready(new.clone(), Ok(("b.png".into(), 100)));
        assert!(!state.html_rows.pictures.contains_key(&old));
        assert_eq!(state.html_rows.shown.get("p-html"), Some(&new));
    }

    #[test]
    fn decoded_pictures_far_off_screen_are_let_go_of_and_visible_ones_are_not() {
        let mut rows = HtmlRows::default();
        let theme = crate::theme::html_theme(&Default::default(), false, None);
        for n in 0..(DECODED_KEPT + 4) {
            let key = SnapshotKey::new(&format!("p{n}-html"), 688.0, 1.0, &theme);
            rows.pictures.insert(
                key,
                Picture {
                    content_height: 100,
                    file: String::new(),
                    pixels: RefCell::new(Some(Pixels::new())),
                    bytes: 1000,
                    last_used: Cell::new(100.0),
                },
            );
        }
        let decoded = |rows: &HtmlRows| {
            rows.pictures
                .values()
                .filter(|p| p.pixels.borrow().is_some())
                .count()
        };
        // All were used just now: none is far off screen.
        rows.evict(101.0);
        assert_eq!(decoded(&rows), DECODED_KEPT + 4);
        // Later, the oldest go until the limit holds.
        for (n, picture) in rows.pictures.values().enumerate() {
            picture.last_used.set(n as f64);
        }
        rows.evict(100.0);
        assert_eq!(decoded(&rows), DECODED_KEPT);
        let kept: Vec<f64> = rows
            .pictures
            .values()
            .filter(|p| p.pixels.borrow().is_some())
            .map(|p| p.last_used.get())
            .collect();
        assert!(
            kept.iter().all(|at| *at >= 4.0),
            "the oldest went: {kept:?}"
        );
    }
}
