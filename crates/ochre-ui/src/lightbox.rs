//! T3's `ExpandedImageDialog.tsx` and `ZoomableImage.tsx`: a picture at its own size at most,
//! shrunk to fit the window, with its name and a close button over it. A click zooms, a drag or
//! the wheel pans, and a press beside it closes.

use ochre_i18n::t;
use ochre_wire::workspace::AssetRef;
use rune::{Color, Cursor, El, Key, MagnifyEvent, Phase, SurfaceFit, Tx, WheelEvent, col, el, row};
use rune::{KeyEvent, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::attachments::attachment;
use crate::icons;
use crate::layout::tap;
use crate::media_cache::Shown;
use crate::view::glyph;

/// The longest side a picture is decoded at: enough for a big window and some zoom.
pub(crate) const EDGE: u32 = 4096;
const MAX_ZOOM: f32 = 8.0;
/// How far an arrow key moves a zoomed picture.
const KEY_PAN: f32 = 40.0;
/// A press that travels further than this pans instead of zooming.
const CLICK_SLOP: f32 = 4.0;

pub(crate) struct Lightbox {
    /// `(file, label)` of each picture.
    pub(crate) gallery: Vec<(String, String)>,
    pub(crate) index: usize,
    zoom: f32,
    /// The zoomed picture's top left corner that shows, in points from its own.
    pan: [f32; 2],
    grabbed: Option<[f32; 2]>,
    /// The window the zoom was made in: another size fits the picture again.
    window: [f32; 2],
    /// What had the focus, to give it back.
    back: Option<String>,
}

/// Where a picture may stand in a window, after T3's `--media-width` and `ZoomableImage`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Room {
    width: f32,
    height: f32,
}

impl Room {
    fn of(window: [f32; 2], caption: f32) -> Self {
        let inset = if window[0] >= 640.0 { 96.0 } else { 0.0 };
        let height = window[1] - caption;
        Self {
            width: (window[0] * 0.92 - inset).max(1.0),
            height: (height * 0.86).min(height - 160.0).max(1.0),
        }
    }

    /// The size of a picture that is never enlarged.
    fn fit(self, natural: [f32; 2]) -> [f32; 2] {
        let k = (self.width / natural[0])
            .min(self.height / natural[1])
            .min(1.0);
        [(natural[0] * k).max(1.0), (natural[1] * k).max(1.0)]
    }

    fn view(self, size: [f32; 2]) -> [f32; 2] {
        [size[0].min(self.width), size[1].min(self.height)]
    }
}

impl AppState {
    pub(crate) fn open_lightbox(
        &mut self,
        gallery: Vec<(String, String)>,
        index: usize,
        tx: &mut Tx,
    ) {
        if gallery.is_empty() {
            return;
        }
        self.lightbox = Some(Box::new(Lightbox {
            index: index.min(gallery.len() - 1),
            gallery,
            zoom: 1.0,
            pan: [0.0; 2],
            grabbed: None,
            window: self.browser.window_size(),
            back: tx.focused().map(str::to_owned),
        }));
        tx.focus_when_shown("lightbox", false);
    }

    pub(crate) fn close_lightbox(&mut self, tx: &mut Tx) {
        let Some(shown) = self.lightbox.take() else {
            return;
        };
        self.thumbs.forget(EDGE);
        match shown.back {
            Some(key) => tx.focus(key, false),
            None => tx.blur(),
        }
    }

    pub(crate) fn lightbox_step(&mut self, step: isize) {
        if let Some(shown) = &mut self.lightbox {
            let n = shown.gallery.len() as isize;
            shown.index = (shown.index as isize + step).rem_euclid(n) as usize;
            shown.zoom = 1.0;
            shown.pan = [0.0; 2];
        }
    }

    /// The fitted size of the picture shown and the room it has; `None` while its size is
    /// not known.
    fn lightbox_fit(&self) -> Option<([f32; 2], Room)> {
        let shown = self.lightbox.as_ref()?;
        let natural = self.picture_size(&shown.gallery[shown.index].0)?;
        let room = Room::of(self.browser.window_size(), crate::frame::below(0.0));
        Some((room.fit(natural), room))
    }

    /// The zoom in force: a window of another size starts over.
    fn lightbox_zoom(&self) -> (f32, [f32; 2]) {
        match &self.lightbox {
            Some(s) if s.window == self.browser.window_size() => (s.zoom, s.pan),
            _ => (1.0, [0.0; 2]),
        }
    }

    /// Zooms and keeps what is at `at` (in points of the visible part) where it is.
    fn lightbox_zoom_to(&mut self, next: f32, at: Option<[f32; 2]>) {
        let Some((fit, room)) = self.lightbox_fit() else {
            return;
        };
        let (zoom, pan) = self.lightbox_zoom();
        let next = next.clamp(1.0, MAX_ZOOM);
        let window = self.browser.window_size();
        let view = |zoom: f32| room.view([fit[0] * zoom, fit[1] * zoom]);
        let (old, new) = (view(zoom), view(next));
        let at = at.unwrap_or([old[0] / 2.0, old[1] / 2.0]);
        let Some(shown) = &mut self.lightbox else {
            return;
        };
        shown.zoom = next;
        shown.window = window;
        // The visible part grows from its middle.
        shown.pan = std::array::from_fn(|i| {
            let point = at[i] + (new[i] - old[i]) / 2.0;
            ((pan[i] + at[i]) / zoom * next - point).clamp(0.0, fit[i] * next - new[i])
        });
    }

    fn lightbox_pan_to(&mut self, to: [f32; 2]) {
        let Some((fit, room)) = self.lightbox_fit() else {
            return;
        };
        let (zoom, _) = self.lightbox_zoom();
        let size = fit.map(|side| side * zoom);
        let view = room.view(size);
        if let Some(shown) = &mut self.lightbox {
            shown.pan = std::array::from_fn(|i| to[i].clamp(0.0, size[i] - view[i]));
        }
    }

    fn lightbox_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if event.key == Key::Escape {
            self.close_lightbox(tx);
            return true;
        }
        if event.mods.ctrl || event.mods.cmd || event.mods.alt {
            return false;
        }
        let (zoom, pan) = self.lightbox_zoom();
        let wider = self
            .lightbox_fit()
            .is_some_and(|(fit, room)| fit[0] * zoom > room.width);
        let mut move_by = |dx: f32, dy: f32| self.lightbox_pan_to([pan[0] + dx, pan[1] + dy]);
        match &event.key {
            Key::Left if wider => move_by(-KEY_PAN, 0.0),
            Key::Right if wider => move_by(KEY_PAN, 0.0),
            Key::Up if zoom > 1.0 => move_by(0.0, -KEY_PAN),
            Key::Down if zoom > 1.0 => move_by(0.0, KEY_PAN),
            Key::Left => self.lightbox_step(-1),
            Key::Right => self.lightbox_step(1),
            Key::Enter => self.lightbox_toggle(None),
            Key::Text(t) => match t.as_str() {
                " " => self.lightbox_toggle(None),
                "+" | "=" => self.lightbox_zoom_to(zoom * 1.5, None),
                "-" => self.lightbox_zoom_to(zoom / 1.5, None),
                "0" => self.lightbox_zoom_to(1.0, None),
                _ => return false,
            },
            _ => return false,
        }
        true
    }

    fn lightbox_toggle(&mut self, at: Option<[f32; 2]>) {
        let next = if self.lightbox_zoom().0 > 1.0 {
            1.0
        } else {
            2.0
        };
        self.lightbox_zoom_to(next, at);
    }
}

/// T3's `media-action` button: white on the dark backdrop.
fn action(key: &str, icon: &'static rune::Icon, label: String, size: f32) -> El {
    el().key(key.to_owned())
        .role("button")
        .label(label.clone())
        .help(label)
        .focusable(true)
        .size(tap(32.0), tap(32.0))
        .center()
        .radius(8.0)
        .hover(Color::WHITE.alpha(0.1))
        .child(glyph(icon, size, Color::WHITE.alpha(0.9)))
}

fn picture(state: &AppState, file: &str, name: &str, kit: &Kit) -> El {
    let gone = match attachment(file) {
        AssetRef::Attachment { file } => state.host_fs.attachment_size(&file) == Some(None),
        asset => matches!(state.shown_asset(asset), Shown::Failed),
    };
    if gone {
        let room = Room::of(state.browser.window_size(), crate::frame::below(0.0));
        return col()
            .key("lightbox-missing")
            .w(room.width.min(512.0))
            .h(192.0)
            .padding(24.0)
            .center()
            .radius(8.0)
            .fill(Color::BLACK)
            .border(1.0, kit.c.border_base.alpha(0.7 * kit.c.border_base.a))
            .on_press(|_: &mut AppState| {})
            .child(
                text(t!(
                    "Image unavailable. The file may have been moved or deleted."
                ))
                .font(kit.ty.ui)
                .color(Color::WHITE.alpha(0.7))
                .wrap(),
            );
    }
    let pixels = state.thumb(attachment(file), EDGE);
    let Some((fit, room)) = state.lightbox_fit() else {
        // Not loaded, or a drawing without a size of its own, which T3 fits to the window.
        let room = Room::of(state.browser.window_size(), crate::frame::below(0.0));
        return el()
            .key("lightbox-image")
            .label(t!("{name}, zoomable image", name = name))
            .size(room.width, room.height)
            .pixels_fit(&pixels, SurfaceFit::Fit);
    };
    let (zoom, pan) = state.lightbox_zoom();
    let size = fit.map(|side| side * zoom);
    let view = room.view(size);
    let grabbed = state.lightbox.as_ref().is_some_and(|s| s.grabbed.is_some());
    el().key("lightbox-image")
        .role("img")
        .label(t!("{name}, zoomable image", name = name))
        .size(view[0], view[1])
        .radius(8.0)
        .clip_rounded(8.0)
        .fill(kit.c.bg_base)
        .cursor(match (zoom > 1.0, grabbed) {
            (false, _) => Cursor::ZoomIn,
            (true, false) => Cursor::Grab,
            (true, true) => Cursor::Grabbing,
        })
        .on_drag(|state: &mut AppState, d, _: &mut Tx| {
            let (zoom, pan) = state.lightbox_zoom();
            let travelled = d.dx.hypot(d.dy) > CLICK_SLOP;
            match d.phase {
                Phase::Down => {
                    if let Some(shown) = &mut state.lightbox {
                        shown.grabbed = (zoom > 1.0).then_some(pan);
                    }
                }
                Phase::Move => {
                    if let Some([x, y]) = state.lightbox.as_ref().and_then(|s| s.grabbed)
                        && travelled
                    {
                        state.lightbox_pan_to([x - d.dx, y - d.dy]);
                    }
                }
                Phase::Up => {
                    if let Some(shown) = &mut state.lightbox {
                        shown.grabbed = None;
                    }
                    if !d.cancelled() && !travelled && d.clicks < 2 {
                        state.lightbox_toggle(Some([d.x, d.y]));
                    }
                }
            }
        })
        .on_wheel(|state: &mut AppState, e: WheelEvent, _| {
            let (zoom, pan) = state.lightbox_zoom();
            if zoom > 1.0 {
                state.lightbox_pan_to([pan[0] - e.dx, pan[1] - e.dy]);
            }
            true
        })
        .on_magnify(|state: &mut AppState, e: MagnifyEvent, _| {
            let (zoom, _) = state.lightbox_zoom();
            state.lightbox_zoom_to(zoom * (1.0 + e.delta), Some([e.x, e.y]));
            true
        })
        .child(
            el().absolute(-pan[0], -pan[1])
                .size(size[0], size[1])
                .pixels_fit(&pixels, SurfaceFit::Fill),
        )
        // The edge lies over the picture.
        .child(
            el().absolute(0.0, 0.0)
                .size(view[0], view[1])
                .radius(8.0)
                .border(1.0, kit.c.border_base.alpha(0.7 * kit.c.border_base.a)),
        )
}

pub(crate) fn overlay(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(shown) = &state.lightbox else {
        return;
    };
    let (file, name) = &shown.gallery[shown.index];
    let count = shown.gallery.len();
    let window = state.browser.window_size();
    let caption = crate::frame::below(0.0);
    let room = Room::of(window, caption);
    let width = match state.lightbox_fit() {
        Some((fit, _)) => room.view(fit.map(|s| s * state.lightbox_zoom().0))[0],
        None => room.width,
    };
    let title = if count > 1 {
        format!("{name} ({}/{count})", shown.index + 1)
    } else {
        name.clone()
    };
    let header = row()
        .w(width.max(224.0).min(room.width))
        .pb(8.0)
        .gap(8.0)
        .center_y()
        .on_press(|_: &mut AppState| {})
        .child(
            text(title)
                .key("lightbox-name")
                .font(kit.ty.ui_medium)
                .color(Color::WHITE.alpha(0.9))
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .child(
            action(
                "lightbox-close",
                &icons::CLOSE,
                t!("Close image preview"),
                16.0,
            )
            .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.close_lightbox(tx)),
        );
    // T3's `media-navigation`: at the sides, or in the bottom corners of a narrow window.
    let edge = window[0] * 0.04;
    let step = |key: &str, icon, label, by: isize| {
        let size = tap(32.0);
        let top = if window[0] >= 640.0 {
            caption + (window[1] - caption - size) / 2.0
        } else {
            window[1] - size - 24.0
        };
        let left = if by < 0 {
            edge
        } else {
            window[0] - edge - size
        };
        el().absolute(left, top).child(
            action(key, icon, label, 20.0)
                .on_press(move |state: &mut AppState| state.lightbox_step(by)),
        )
    };
    overlays.push(
        col()
            .key("lightbox")
            .role("dialog")
            .label(t!("Expanded image preview"))
            .focusable(true)
            .modal_trap()
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .pt(caption)
            .center()
            .fill(Color::BLACK.alpha(0.75))
            .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.close_lightbox(tx))
            .on_key(|state: &mut AppState, event, tx| state.lightbox_key(event, tx))
            .child(header)
            .child(picture(state, file, name, kit))
            .children((count > 1).then(|| {
                step(
                    "lightbox-previous",
                    &icons::CHEVRON_LEFT,
                    t!("Previous media"),
                    -1,
                )
            }))
            .children(
                (count > 1)
                    .then(|| step("lightbox-next", &icons::CHEVRON_RIGHT, t!("Next media"), 1)),
            ),
    );
}

#[cfg(test)]
#[path = "lightbox_tests.rs"]
mod tests;
