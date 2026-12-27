//! Attachments in the composer and the timeline, after T3's `ComposerAttachmentStrip.tsx`,
//! and `TimelineUserMessageRow.tsx`: pending files as 64px tiles or
//! rows, and sent images above the message.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

use std::rc::Rc;

use ochre_i18n::t;
use ochre_wire::workspace::AssetRef;
use rune::{Color, El, Pixels, SurfaceFit, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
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

/// Appends the links of the pending files that what was typed does not name itself.
pub(crate) fn message_with(text: &str, pending: &[Pending]) -> String {
    let named = ochre_wire::attachments::references(text);
    let links: Vec<String> = pending
        .iter()
        .filter(|p| !named.iter().any(|link| link.file == p.file))
        .map(Pending::link)
        .collect();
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
    drawings: Rc<RefCell<HashMap<&'static str, Pixels>>>,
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
    /// Lets go of the images decoded at `edge`.
    pub(crate) fn forget(&self, edge: u32) {
        self.images.borrow_mut().retain(|(_, e), _| *e != edge);
    }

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

    /// One of the app's own drawings, which an [`rune::Icon`] cannot hold for its gradients.
    pub(crate) fn drawing(&self, client: &ochre_client::Client, svg: &'static str) -> Pixels {
        /// Twice the 16 points most are shown at.
        const EDGE: u32 = 32;
        if let Some(p) = self.drawings.borrow().get(svg) {
            return p.clone();
        }
        let pixels = Pixels::new();
        self.drawings.borrow_mut().insert(svg, pixels.clone());
        let target = pixels.clone();
        client.spawn(async move {
            if let Some(img) = decode("drawing.svg", svg.as_bytes(), EDGE) {
                let rgba = img.to_rgba8();
                target.set(rgba.width(), rgba.height(), rgba.into_raw());
            }
        });
        pixels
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
    strip_of(state, kit, &state.cs().tray(), "", move |file| {
        Box::new(crate::composer::act(&pane, move |state: &mut AppState| {
            state.remove_attachment(&file)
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
    let gallery: Vec<(String, String)> = items
        .iter()
        .filter(|p| p.image())
        .map(|p| (p.file.clone(), p.name.clone()))
        .collect();
    let open = |file: String| {
        let gallery = gallery.clone();
        move |state: &mut AppState, tx: &mut Tx| {
            if let Some(index) = gallery.iter().position(|(f, _)| *f == file) {
                state.open_lightbox(gallery.clone(), index, tx);
            }
        }
    };
    for p in items {
        let remove = remove(p.file.clone());
        let name = state.cs().name_of(p);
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
                        .role("button")
                        .label(t!("Preview {name}", name = p.name.as_str()))
                        .on_press_tx(open(p.file.clone()))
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
                    .role("button")
                    .label(t!("Preview {name}", name = name.as_str()))
                    .help(name.clone())
                    .on_press_tx(open(p.file.clone()))
                    .child(el().absolute(42.0, 2.0).child(tile_close(
                        t!("Remove {name}", name = name.as_str()),
                        remove,
                    ))),
            );
        } else {
            // A draft keeps names only; the host knows the size.
            let size = match p.size {
                0 => state.host_fs.attachment_size(&p.file).flatten(),
                size => Some(size),
            };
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
                    .children(size.map(|size| {
                        text(human_size(size))
                            .font(kit.ty.small)
                            .color(kit.c.text_faint)
                    }))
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

/// T3's `LONE_IMAGE_MAX_HEIGHT_PX`; also what a picture of unknown size keeps free.
const LONE_HEIGHT: f32 = 192.0;
/// Keeps a sliver of a picture tappable (`LONE_IMAGE_MIN_SIDE_PX`).
const LONE_MIN_SIDE: f32 = 24.0;
/// The corners of media, and the ones that touch the bubble (`rounded-2xl`, `rounded-br-md`).
pub(crate) const CORNER: f32 = 16.0;
pub(crate) const TIGHT_CORNER: f32 = 6.0;

/// T3's `loneImageFrameSize`: a picture's own shape, at most 192 points tall and never enlarged.
pub(crate) fn lone_frame([w, h]: [f32; 2]) -> [f32; 2] {
    let height = h.min(LONE_HEIGHT);
    [(height * w / h).max(LONE_MIN_SIDE.min(w)), height]
}

/// The attachments that close a message, after its words: links alone in the last paragraph.
/// They show as media, so their names are not repeated in the text.
pub(crate) fn split_tail(source: &str) -> (&str, Vec<ochre_wire::attachments::Reference>) {
    let mut tail = ochre_wire::attachments::references(source);
    let mut end = source.trim_end().len();
    let mut first = tail.len();
    for (i, link) in tail.iter().enumerate().rev() {
        if link.range.end != end {
            break;
        }
        first = i;
        end = source[..link.range.start].trim_end().len();
        // What is written on the link's own line, or right above it, keeps it in the text.
        if source[end..link.range.start].contains("\n\n") {
            break;
        }
    }
    let alone = |start: usize| {
        let words = source[..start].trim_end().len();
        words == 0 || source[words..start].contains("\n\n")
    };
    match tail.get(first) {
        Some(link) if alone(link.range.start) => {
            let words = source[..link.range.start].trim_end();
            (words, tail.split_off(first))
        }
        _ => (source, Vec::new()),
    }
}

/// What a sent message carries, above its bubble (T3): one picture in its own shape, more in a
/// collage, and a card per other file ("TXT · 12 B"). Pictures open the lightbox; cards open the
/// file. `words`: a bubble follows, and the corner that touches it is tighter.
pub(crate) fn message_media(state: &AppState, source: &str, words: bool, kit: &Kit) -> Option<El> {
    use ochre_wire::attachments::{image_type, references};
    let mut refs: Vec<ochre_wire::attachments::Reference> = Vec::new();
    for r in references(source) {
        // A preview annotation's screenshot shows in its card (T3 does the same).
        let in_card = r
            .label
            .starts_with(crate::annotation_card::SCREENSHOT_PREFIX);
        if !in_card && !refs.iter().any(|known| known.file == r.file) {
            refs.push(r);
        }
    }
    if refs.is_empty() {
        return None;
    }
    let gallery: Vec<(String, String)> = refs
        .iter()
        .filter(|r| image_type(&r.file).is_some())
        .map(|r| (r.file.clone(), r.label.clone()))
        .collect();
    let files = refs.len() - gallery.len();
    let touching = if words { TIGHT_CORNER } else { CORNER };
    // Drawn inside the picture, so a dark screenshot keeps an edge on a dark background.
    let edge = if kit.dark {
        Color::WHITE.alpha(0.12)
    } else {
        Color::BLACK.alpha(0.09)
    };
    let cell = |i: usize| {
        let (file, name) = &gallery[i];
        let gallery = gallery.clone();
        el().key(format!("media-{file}"))
            .role("button")
            .label(t!("Preview {name}", name = name.as_str()))
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.open_lightbox(gallery.clone(), i, tx);
            })
    };
    let snap = |i: usize| state.snap_source(&gallery[i].0);
    let details = |i: usize| {
        snap(i).map(|source| {
            crate::snap_shot_ui::details_strip(
                &gallery[i].0,
                &source,
                state.thumbs.app_icon(&gallery[i].0, &source),
                kit,
            )
        })
    };
    // A picture in its own shape, narrower where the column is.
    let framed = |i: usize, corner: f32| {
        let file = &gallery[i].0;
        let pixels = state.thumb(attachment(file), 1024);
        let snapped = snap(i).is_some();
        let shape = match state.picture_size(file) {
            Some(size) => {
                let [w, h] = lone_frame(size);
                let (min_w, min_h) = if snapped { (96.0, 64.0) } else { (0.0, 0.0) };
                cell(i)
                    .aspect_fit(w / h)
                    .max_w(w.max(min_w))
                    .max_h(h.max(min_h))
                    .min_w(min_w)
                    .min_h(LONE_MIN_SIDE.min(h).max(min_h))
            }
            None => cell(i).h(LONE_HEIGHT).min_w(96.0),
        };
        shape
            .corners([CORNER, CORNER, corner, CORNER])
            .fill(kit.c.bg_base.alpha(0.7))
            .pixels_fit(&pixels, SurfaceFit::Fit)
            .border(1.0, edge)
            .children(details(i))
    };
    let filled = |i: usize| {
        let pixels = state.thumb(attachment(&gallery[i].0), 640);
        cell(i)
            .fill(kit.c.bg_base)
            .pixels_fit(&pixels, SurfaceFit::Fill)
    };
    let share = |el: El, part: f32| el.w(0.0).grow(part).min_w(0.0);
    let last_corner = if files == 0 { touching } else { CORNER };
    let mut out = col().w_frac(0.8).items_end().gap(4.0);
    let n = gallery.len();
    if n == 1 {
        out = out.child(framed(0, last_corner));
    } else if (0..n).any(|i| snap(i).is_some()) {
        // A SnapShot keeps its shape on a line of its own; the others stand two abreast.
        let mut list = col().w(320.0).shrink().min_w(0.0).items_end().gap(8.0);
        let plain: Vec<usize> = (0..n).filter(|i| snap(*i).is_none()).collect();
        for i in (0..n).filter(|i| snap(*i).is_some()) {
            list = list.child(framed(i, CORNER));
        }
        for pair in plain.chunks(2) {
            let cells: Vec<El> = pair
                .iter()
                .map(|&i| {
                    share(filled(i), 1.0)
                        .aspect_ratio(4.0 / 3.0)
                        .radius(CORNER)
                        .border(1.0, edge)
                })
                .collect();
            let odd = (cells.len() == 1).then(|| share(el(), 1.0));
            list = list.child(row().w_full().gap(8.0).children(cells).children(odd));
        }
        out = out.child(row().w_full().justify_end().child(list));
    } else if n > 1 {
        let grid = match n {
            2 => row()
                .h(LONE_HEIGHT)
                .children((0..2).map(|i| share(filled(i), 1.0).h_full())),
            3 => row()
                .h(LONE_HEIGHT)
                .child(share(filled(0), 3.0).h_full())
                .child(
                    share(col(), 2.0)
                        .h_full()
                        .gap(1.0)
                        .children((1..3).map(|i| filled(i).w_full().grow(1.0).min_h(0.0))),
                ),
            _ => col().children((0..n).collect::<Vec<_>>().chunks(2).map(|pair| {
                row().w_full().h(96.0).gap(1.0).children(
                    pair.iter()
                        .map(|&i| share(filled(i), 1.0).h_full())
                        .collect::<Vec<_>>(),
                )
            })),
        };
        let corners = [CORNER, CORNER, last_corner, CORNER];
        out = out.child(
            row().w_full().justify_end().child(
                grid.key("media-collage")
                    .w(320.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(1.0)
                    .corners(corners)
                    .clip_corners(corners)
                    .fill(edge),
            ),
        );
    }
    let cards = refs.iter().filter(|r| image_type(&r.file).is_none());
    for (i, r) in cards.enumerate() {
        let corner = if i + 1 == files { touching } else { CORNER };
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
                .gap(12.0)
                .center_y()
                .corners([CORNER, CORNER, corner, CORNER])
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

/// Decodes an image file: what the `image` crate reads, plus SVG (rendered at `edge`) and
/// ICNS (its largest embedded PNG, as T3 serves `.icns` project icons).
pub(crate) fn decode(name: &str, data: &[u8], edge: u32) -> Option<image::DynamicImage> {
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
                    && let Ok(img) = crate::media_cache::load_picture(body)
                    && best.as_ref().is_none_or(|b| img.width() > b.width())
                {
                    best = Some(img);
                }
                at += len;
            }
            best
        }
        _ => crate::media_cache::load_picture(data).ok(),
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
