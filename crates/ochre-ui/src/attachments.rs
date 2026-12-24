//! Attachments in the composer and the timeline, after T3's `ComposerAttachmentStrip.tsx`,
//! `TimelineUserMessageRow.tsx` and `ExpandedImageDialog.tsx`: pending files as 64px tiles or
//! rows, sent images above the message, and a lightbox.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

use std::rc::Rc;

use ochre_i18n::t;
use ochre_wire::workspace::AssetRef;
use rune::{Color, El, Key, Pixels, SurfaceFit, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;

/// T3's large-paste threshold (`PASTED_TEXT_ATTACHMENT_THRESHOLD_BYTES`).
pub(crate) const LARGE_PASTE: usize = 32 * 1024;
/// T3's file limit (`PROVIDER_SEND_TURN_MAX_FILE_BYTES`).
pub(crate) const MAX_FILE_BYTES: u64 = ochre_wire::attachments::MAX_FILE_BYTES;

/// A file saved for the next message.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pending {
    /// Its name in the attachments folder.
    pub(crate) file: String,
    pub(crate) name: String,
    pub(crate) size: u64,
}

impl Pending {
    pub(crate) fn image(&self) -> bool {
        ochre_wire::attachments::image_type(&self.file).is_some()
    }

    /// The message link T3 sends for it.
    pub(crate) fn link(&self) -> String {
        let bang = if self.image() { "!" } else { "" };
        format!(
            "{bang}[{}](attachment:{})",
            self.name.replace(['[', ']'], ""),
            self.file
        )
    }
}

/// Appends the pending files' links to what was typed.
pub(crate) fn message_with(text: &str, pending: &[Pending]) -> String {
    let links: Vec<String> = pending.iter().map(Pending::link).collect();
    match (text.trim().is_empty(), links.is_empty()) {
        (_, true) => text.to_owned(),
        (true, false) => links.join(" "),
        (false, false) => format!("{}\n\n{}", text.trim_end(), links.join(" ")),
    }
}

/// A unique `pasted-text.txt`, `pasted-text-2.txt`, ... among `pending` (T3's names).
pub(crate) fn pasted_name(pending: &[Pending]) -> String {
    let taken = |n: &str| pending.iter().any(|p| p.name.eq_ignore_ascii_case(n));
    if !taken("pasted-text.txt") {
        return "pasted-text.txt".into();
    }
    (2..)
        .map(|i| format!("pasted-text-{i}.txt"))
        .find(|n| !taken(n))
        .unwrap_or_default()
}

pub(crate) fn human_size(bytes: u64) -> String {
    match bytes {
        b if b < 1024 => format!("{b} B"),
        b if b < 1024 * 1024 => format!("{:.1} KB", b as f64 / 1024.0),
        b => format!("{:.1} MB", b as f64 / 1024.0 / 1024.0),
    }
}

/// Begins a lightbox entry that is no attachment but any [`AssetRef`], as JSON after it.
const ASSET_KEY: &str = "asset:";

/// How `asset` is named in the lightbox's gallery.
pub(crate) fn gallery_key(asset: &AssetRef) -> String {
    match asset {
        AssetRef::Attachment { file } => file.clone(),
        asset => serde_json::to_string(asset)
            .map(|json| format!("{ASSET_KEY}{json}"))
            .unwrap_or_default(),
    }
}

pub(crate) fn attachment(file: &str) -> AssetRef {
    if let Some(asset) = file
        .strip_prefix(ASSET_KEY)
        .and_then(|json| serde_json::from_str(json).ok())
    {
        return asset;
    }
    AssetRef::Attachment {
        file: file.to_owned(),
    }
}

/// Decoded images by asset, filled off the UI thread; `Pixels` redraws when it arrives.
#[derive(Clone, Default)]
pub(crate) struct Thumbnails {
    images: Rc<RefCell<HashMap<(AssetRef, u32), Pixels>>>,
    icons: Rc<RefCell<HashMap<String, Pixels>>>,
    /// The full-size ones, oldest first: a picture looked at once does not stay for good.
    full: Rc<RefCell<VecDeque<(AssetRef, u32)>>>,
}

/// From this edge on a picture fills the window; each takes up to 16 MB.
const FULL_SIZE: u32 = 2000;
const FULL_KEPT: usize = 8;

/// Reads an asset from the host and decodes it, at most `edge` pixels on the longer side.
async fn load(
    client: &ochre_client::Client,
    asset: &AssetRef,
    edge: u32,
) -> Option<image::RgbaImage> {
    let (name, bytes) = crate::media_cache::read(client, asset).await?;
    #[cfg(target_arch = "wasm32")]
    if let Some((w, h, rgba)) = crate::page::decode_image(&bytes, edge).await {
        return image::RgbaImage::from_raw(w, h, rgba);
    }
    let img = decode(&name, &bytes, edge)?;
    let img = if img.width().max(img.height()) > edge {
        img.thumbnail(edge, edge)
    } else {
        img
    };
    Some(img.to_rgba8())
}

impl Thumbnails {
    /// The image `asset` names, at most `edge` pixels on its longer side.
    pub(crate) fn get(&self, client: &ochre_client::Client, asset: &AssetRef, edge: u32) -> Pixels {
        let key = (asset.clone(), edge);
        if let Some(p) = self.images.borrow().get(&key) {
            return p.clone();
        }
        let pixels = Pixels::new();
        if edge >= FULL_SIZE {
            let mut full = self.full.borrow_mut();
            full.push_back(key.clone());
            if full.len() > FULL_KEPT
                && let Some(oldest) = full.pop_front()
            {
                self.images.borrow_mut().remove(&oldest);
            }
        }
        self.images.borrow_mut().insert(key, pixels.clone());
        let (reader, asset, target) = (client.clone(), asset.clone(), pixels.clone());
        client.spawn(async move {
            if let Some(rgba) = load(&reader, &asset, edge).await {
                target.set(rgba.width(), rgba.height(), rgba.into_raw());
            }
        });
        pixels
    }
}

impl Thumbnails {
    /// The icon of the app a SnapShot captured (64 pixels, kept in its sidecar), decoded once.
    pub(crate) fn app_icon(
        &self,
        file: &str,
        source: &ochre_wire::snapshot::Source,
    ) -> Option<Pixels> {
        if let Some(p) = self.icons.borrow().get(file) {
            return (p.size().0 > 0).then(|| p.clone());
        }
        let pixels = Pixels::new();
        if let Some(rgba) = source
            .app_icon_png()
            .and_then(|png| image::load_from_memory(&png).ok())
            .map(|img| img.to_rgba8())
        {
            pixels.set(rgba.width(), rgba.height(), rgba.into_raw());
        }
        self.icons
            .borrow_mut()
            .insert(file.to_owned(), pixels.clone());
        (pixels.size().0 > 0).then_some(pixels)
    }

    /// Decodes a changed image again into the pixels already on screen, so it updates in place.
    pub(crate) fn reload(&self, client: &ochre_client::Client, asset: &AssetRef) {
        let known: Vec<(u32, Pixels)> = self
            .images
            .borrow()
            .iter()
            .filter(|((a, _), _)| a == asset)
            .map(|((_, edge), pixels)| (*edge, pixels.clone()))
            .collect();
        for (edge, target) in known {
            let (reader, asset) = (client.clone(), asset.clone());
            client.spawn(async move {
                if let Some(rgba) = load(&reader, &asset, edge).await {
                    target.set(rgba.width(), rgba.height(), rgba.into_raw());
                }
            });
        }
    }
}

fn tile_close(label: String, on_press: impl Fn(&mut AppState) + 'static) -> El {
    // T3's `media-close`: a dark round button in the tile's corner.
    el().role("button")
        .label(label.clone())
        .help(label)
        .size(20.0, 20.0)
        .center()
        .radius(10.0)
        .fill(Color::BLACK.alpha(0.65))
        .border(1.0, Color::WHITE.alpha(0.2))
        .on_press(on_press)
        .child(glyph(&icons::CLOSE, 11.0, Color::WHITE))
}

/// The pending attachments above the composer input.
pub(crate) fn strip(state: &AppState, kit: &Kit, pane: &crate::composer::Pane) -> Option<El> {
    let pane = pane.clone();
    strip_of(state, kit, &state.cs().pending, "", move |file| {
        Box::new(crate::composer::act(&pane, move |state: &mut AppState| {
            state.cs_mut().pending.retain(|x| x.file != file)
        }))
    })
}

/// A strip of `items`; `remove` makes the press handler that drops one by its file name, and
/// `scope` keeps the tiles' keys apart from another strip's.
pub(crate) fn strip_of(
    state: &AppState,
    kit: &Kit,
    items: &[Pending],
    scope: &str,
    remove: impl Fn(String) -> Box<dyn Fn(&mut AppState)>,
) -> Option<El> {
    if items.is_empty() {
        return None;
    }
    let mut media = row().w_full().gap(8.0).wrap();
    let mut files = col().w_full().gap(4.0);
    for p in items {
        let remove = remove(p.file.clone());
        if p.image() {
            // A SnapShot is a wide tile with its window's details over the lower edge (T3's
            // `SNAP_SHOT_ATTACHMENT_FRAME_CLASS`).
            if let Some(source) = state.snap_source(&p.file) {
                let pixels = state.thumb(attachment(&p.file), 640);
                media = media.child(
                    el().key(state.ckey(&format!("pending-{}", p.file)))
                        .size(208.0, 112.0)
                        .radius(8.0)
                        .clip_rounded(8.0)
                        .border(1.0, kit.c.border_base)
                        .fill(kit.c.bg_base)
                        .pixels_fit(&pixels, SurfaceFit::Fill)
                        .child(crate::snap_shot_ui::details_strip(
                            &p.file,
                            &source,
                            state.thumbs.app_icon(&p.file, &source),
                            kit,
                        ))
                        .child(el().absolute(186.0, 4.0).child(tile_close(
                            t!("Remove {name}", name = p.name.as_str()),
                            remove,
                        ))),
                );
                continue;
            }
            let pixels = state.thumb(attachment(&p.file), 256);
            media = media.child(
                el().key(state.ckey(&format!("{scope}pending-{}", p.file)))
                    .size(64.0, 64.0)
                    .radius(8.0)
                    .border(1.0, kit.c.border_base)
                    .fill(kit.c.bg_base)
                    .pixels_fit(&pixels, SurfaceFit::Fill)
                    .child(el().absolute(42.0, 2.0).child(tile_close(
                        t!("Remove {name}", name = p.name.as_str()),
                        remove,
                    ))),
            );
        } else {
            files = files.child(
                row()
                    .key(state.ckey(&format!("{scope}pending-{}", p.file)))
                    .w_full()
                    .h(26.0)
                    .gap(8.0)
                    .center_y()
                    .child(glyph(&icons::FILE_TEXT, 14.0, kit.c.icon_muted))
                    .child(
                        text(p.name.clone())
                            .font(kit.ty.ui)
                            .color(kit.c.text_base)
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(
                        text(human_size(p.size))
                            .font(kit.ty.small)
                            .color(kit.c.text_faint),
                    )
                    .child(
                        el().role("button")
                            .label(t!("Remove {name}", name = p.name.as_str()))
                            .size(20.0, 20.0)
                            .center()
                            .radius(kit.radius.sm)
                            .hover(kit.c.hover)
                            .on_press(remove)
                            .child(glyph(&icons::CLOSE, 11.0, kit.c.icon_faint)),
                    ),
            );
        }
    }
    Some(col().w_full().gap(8.0).pb(8.0).child(media).child(files))
}

/// What a sent message carries, above its bubble (T3): one image 192px tall at its own width,
/// more in a two-column collage, and a card per other file ("TXT · 12 B"). Images open the
/// lightbox; cards open the file.
pub(crate) fn message_media(state: &AppState, source: &str, kit: &Kit) -> Option<El> {
    use ochre_wire::attachments::{image_type, references};
    // A preview annotation's screenshot shows in its card (T3 does the same).
    let refs: Vec<_> = references(source)
        .into_iter()
        .filter(|r| {
            !r.label
                .starts_with(crate::annotation_card::SCREENSHOT_PREFIX)
        })
        .collect();
    if refs.is_empty() {
        return None;
    }
    let gallery: Vec<(String, String)> = refs
        .iter()
        .filter(|r| image_type(&r.file).is_some())
        .map(|r| (r.file.clone(), r.label.clone()))
        .collect();
    let open = |index: usize| {
        let gallery = gallery.clone();
        move |state: &mut AppState, tx: &mut Tx| {
            state.lightbox = Some((gallery.clone(), index));
            tx.focus_when_shown("lightbox", true);
        }
    };
    let mut out = col().w_full().items_end().gap(8.0);
    match gallery.len() {
        0 => {}
        1 => {
            let pixels = state.thumb(attachment(&gallery[0].0), 640);
            out = out.child(
                el().key(format!("media-{}", gallery[0].0))
                    .role("button")
                    .label(t!("Preview {name}", name = gallery[0].1.as_str()))
                    .h(192.0)
                    .min_w(96.0)
                    .max_w(560.0)
                    .radius(16.0)
                    .pixels_fit(&pixels, SurfaceFit::Fit)
                    .border(1.0, kit.c.text_base.alpha(0.12))
                    .on_press_tx(open(0))
                    .children(state.snap_source(&gallery[0].0).map(|source| {
                        crate::snap_shot_ui::details_strip(
                            &gallery[0].0,
                            &source,
                            state.thumbs.app_icon(&gallery[0].0, &source),
                            kit,
                        )
                    })),
            );
        }
        n => {
            let mut grid = col().w(320.0).gap(1.0).radius(16.0).clip_rounded(16.0);
            for pair in (0..n).collect::<Vec<_>>().chunks(2) {
                let mut line = row().w_full().gap(1.0);
                for &i in pair {
                    let pixels = state.thumb(attachment(&gallery[i].0), 480);
                    line = line.child(
                        el().key(format!("media-{}", gallery[i].0))
                            .role("button")
                            .label(t!("Preview {name}", name = gallery[i].1.as_str()))
                            .grow(1.0)
                            .h(if n == 2 { 192.0 } else { 96.0 })
                            .fill(kit.c.layer_02)
                            .pixels_fit(&pixels, SurfaceFit::Fill)
                            .on_press_tx(open(i))
                            .children(state.snap_source(&gallery[i].0).map(|source| {
                                crate::snap_shot_ui::details_strip(
                                    &gallery[i].0,
                                    &source,
                                    state.thumbs.app_icon(&gallery[i].0, &source),
                                    kit,
                                )
                            })),
                    );
                }
                grid = grid.child(line);
            }
            out = out.child(grid);
        }
    }
    for r in refs.iter().filter(|r| image_type(&r.file).is_none()) {
        let size = state.host_fs.attachment_size(&r.file);
        let ext = r
            .file
            .rsplit_once('.')
            .map(|(_, e)| e.to_uppercase())
            .unwrap_or_default();
        let subtitle = match size {
            Some(Some(size)) => format!("{ext} · {}", human_size(size)),
            Some(None) => t!("Unavailable"),
            None => ext,
        };
        let file = r.file.clone();
        out = out.child(
            row()
                .key(format!("file-{}", r.file))
                .role("button")
                .label(t!("Open {title}", title = r.label.as_str()))
                .w(256.0)
                .py(8.0)
                .pl(8.0)
                .pr(4.0)
                .gap(8.0)
                .center_y()
                .radius(16.0)
                .fill(kit.c.layer_02)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.open_attachment(&file, tx);
                })
                .child(
                    el().size(36.0, 36.0)
                        .center()
                        .radius(8.0)
                        .fill(kit.c.bg_base.alpha(0.6))
                        .child(glyph(&icons::FILE_TEXT, 16.0, kit.c.icon_muted)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .child(
                            text(r.label.clone())
                                .font(kit.ty.ui_medium)
                                .color(kit.c.text_base)
                                .truncate(),
                        )
                        .child(text(subtitle).font(kit.ty.small).color(kit.c.text_muted)),
                ),
        );
    }
    Some(out)
}

/// T3's lightbox: the image large on a dark backdrop, its name and place, arrows and close.
pub(crate) fn lightbox(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some((gallery, index)) = &state.lightbox else {
        return;
    };
    let (file, name) = &gallery[*index];
    let pixels = state.thumb(attachment(file), 2000);
    let count = gallery.len();
    let nav = |icon: &'static rune::Icon, label: String, step: isize| {
        el().role("button")
            .label(label)
            .size(tap(40.0), tap(40.0))
            .center()
            .radius(20.0)
            .fill(Color::BLACK.alpha(0.5))
            .hover(Color::BLACK.alpha(0.7))
            .on_press(move |state: &mut AppState| state.lightbox_step(step))
            .child(glyph(icon, 20.0, Color::WHITE))
    };
    overlays.push(
        col()
            .key("lightbox")
            .role("dialog")
            .label(t!("Image preview"))
            .focusable(true)
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .padding(24.0)
            .pt(crate::frame::below(24.0))
            .gap(8.0)
            .center()
            .fill(Color::BLACK.alpha(0.85))
            .on_key(|state: &mut AppState, event, _| match event.key {
                Key::Escape => {
                    state.lightbox = None;
                    true
                }
                Key::Left => {
                    state.lightbox_step(-1);
                    true
                }
                Key::Right => {
                    state.lightbox_step(1);
                    true
                }
                _ => false,
            })
            .child(
                row().w_full().child(el().grow(1.0)).child(
                    el().role("button")
                        .label(t!("Close image preview"))
                        .key("lightbox-close")
                        .size(tap(32.0), tap(32.0))
                        .center()
                        .radius(16.0)
                        .fill(Color::BLACK.alpha(0.65))
                        .border(1.0, Color::WHITE.alpha(0.2))
                        .on_press(|state: &mut AppState| state.lightbox = None)
                        .child(glyph(&icons::CLOSE, 16.0, Color::WHITE)),
                ),
            )
            .child(
                row()
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .gap(12.0)
                    .center_y()
                    .children(
                        (count > 1).then(|| nav(&icons::ARROW_LEFT, t!("Previous media"), -1)),
                    )
                    .child(el().grow(1.0).h_full().pixels_fit(&pixels, SurfaceFit::Fit))
                    .children((count > 1).then(|| nav(&icons::ARROW_RIGHT, t!("Next media"), 1))),
            )
            .child(
                text(if count > 1 {
                    format!("{name} ({}/{count})", index + 1)
                } else {
                    name.clone()
                })
                .font(kit.ty.small)
                .color(Color::WHITE.alpha(0.8)),
            ),
    );
}

/// Decodes an image file: what the `image` crate reads, plus SVG (rendered at `edge`) and
/// ICNS (its largest embedded PNG, as T3 serves `.icns` project icons).
fn decode(name: &str, data: &[u8], edge: u32) -> Option<image::DynamicImage> {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "svg" => {
            // A drawing's own pictures only: an address in it could name any file, or a share.
            let options = resvg::usvg::Options {
                image_href_resolver: resvg::usvg::ImageHrefResolver {
                    resolve_string: Box::new(|_, _| None),
                    ..Default::default()
                },
                ..Default::default()
            };
            let tree = resvg::usvg::Tree::from_data(data, &options).ok()?;
            let size = tree.size();
            let scale = edge as f32 / size.width().max(size.height()).max(1.0);
            let (w, h) = (
                (size.width() * scale).ceil().max(1.0) as u32,
                (size.height() * scale).ceil().max(1.0) as u32,
            );
            let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h)?;
            resvg::render(
                &tree,
                resvg::tiny_skia::Transform::from_scale(scale, scale),
                &mut pixmap.as_mut(),
            );
            let rgba: Vec<u8> = pixmap
                .pixels()
                .iter()
                .flat_map(|p| {
                    let c = p.demultiply();
                    [c.red(), c.green(), c.blue(), c.alpha()]
                })
                .collect();
            image::RgbaImage::from_raw(w, h, rgba).map(image::DynamicImage::ImageRgba8)
        }
        "icns" => {
            let mut best: Option<image::DynamicImage> = None;
            let mut at = 8;
            while at + 8 <= data.len() {
                let len = u32::from_be_bytes(data[at + 4..at + 8].try_into().ok()?) as usize;
                if len < 8 || at + len > data.len() {
                    break;
                }
                let body = &data[at + 8..at + len];
                if body.starts_with(&[0x89, b'P', b'N', b'G'])
                    && let Ok(img) = image::load_from_memory(body)
                    && best.as_ref().is_none_or(|b| img.width() > b.width())
                {
                    best = Some(img);
                }
                at += len;
            }
            best
        }
        _ => image::load_from_memory(data).ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending(name: &str, file: &str) -> Pending {
        Pending {
            file: file.into(),
            name: name.into(),
            size: 3,
        }
    }

    #[test]
    fn messages_carry_t3_style_links() {
        let list = [pending("shot.png", "a.png"), pending("notes.txt", "b.txt")];
        assert_eq!(
            message_with("look", &list),
            "look\n\n![shot.png](attachment:a.png) [notes.txt](attachment:b.txt)"
        );
        assert_eq!(
            message_with("", &list[..1]),
            "![shot.png](attachment:a.png)"
        );
        assert_eq!(message_with("hi", &[]), "hi");
        assert_eq!(pasted_name(&[]), "pasted-text.txt");
        assert_eq!(
            pasted_name(&[pending("pasted-text.txt", "x")]),
            "pasted-text-2.txt"
        );
        assert_eq!(human_size(2048), "2.0 KB");
    }
}
