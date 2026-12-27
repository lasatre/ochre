//! Pictures, video and audio in a reply (T3's `MarkdownImage` and `ChatMarkdownMedia`): what a
//! `![alt](address)` shows, the row several in one paragraph make, the state while a picture
//! loads and the chip of one that cannot be shown, the full-screen gallery and the menu.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use ochre_client::Client;
use ochre_i18n::t;
use ochre_wire::media::{self, MediaKind, Source};
use ochre_wire::workspace::{AssetRef, Root};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use rune::image::{Image, ImageCache};
use rune::{Cursor, El, PointerPress, PopupItem, PopupMenu, SurfaceFit, Tx, col, el, row, text};
use rune_kit::{Kit, Markdown};

use crate::app::AppState;
use crate::icons;
use crate::media_cache::{MAX_SIDE, MediaCache, Shown};
use crate::media_player::{self, Players};
use crate::reply_html::Sizes;
use crate::view::glyph;

/// One file or address a reply or a tool call shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Media {
    pub(crate) asset: AssetRef,
    pub(crate) kind: MediaKind,
    pub(crate) alt: String,
    /// The host path or web address, for the tooltip and the menu; empty when it has neither.
    place: String,
    /// The path below the workspace, when it is there.
    relative: Option<String>,
}

impl Media {
    /// The file's own name, else what the reply calls it.
    pub(crate) fn name(&self) -> String {
        let place = self.place.split(['?', '#']).next().unwrap_or("");
        let file = place.rsplit(['/', '\\']).next().unwrap_or("");
        if !self.alt.trim().is_empty() {
            self.alt.trim().to_owned()
        } else {
            file.to_owned()
        }
    }

    pub(crate) fn address(&self) -> String {
        if self.place.is_empty() {
            self.name()
        } else {
            self.place.clone()
        }
    }

    /// Names its element: by the file or address, not the thread it is shown in.
    pub(crate) fn key(&self) -> String {
        let name = match &self.asset {
            AssetRef::Attachment { file } => file,
            AssetRef::Remote { url, .. } => url,
            _ => &self.place,
        };
        format!("media-{:x}", crate::media_cache::revision_of(Some(name)))
    }

    /// What the save dialog proposes.
    fn file_name(&self) -> String {
        let place = self.place.split(['?', '#']).next().unwrap_or("");
        let file = place.rsplit(['/', '\\']).next().unwrap_or("");
        match &self.asset {
            AssetRef::Attachment { file } => file.clone(),
            _ if media::kind_of(file).is_some() => file.to_owned(),
            _ => "image.png".to_owned(),
        }
    }
}

/// What the closures of a drawn reply need of the window, without borrowing it.
#[derive(Clone)]
pub(crate) struct Look {
    cache: MediaCache,
    players: Players,
    client: Client,
    wake: rune::Waker,
    root: Option<String>,
    root_ref: Root,
    /// Moves when the agent may have changed the workspace.
    revision: u64,
    /// Where paths are of this machine, so a player can open them.
    local: bool,
    /// The widest a picture or clip may be here: T3's 30rem, or the column where that is
    /// narrower.
    room: f32,
    kit: Kit,
}

fn room(state: &AppState) -> f32 {
    const PADDING: f32 = 40.0;
    let column = if state.compact() {
        state.phone.layout.get().width
    } else if state.subject.borrow().is_some() {
        state.panel_width(crate::resize::Panel::Right)
    } else {
        state
            .row_rects
            .get("main-area")
            .map_or(f32::MAX, |rect| rect[2])
    };
    (column - PADDING).clamp(120.0, MAX_SIDE)
}

/// What an address in a reply comes to.
enum Found {
    Media(Media),
    /// A file that is no picture, video or audio: T3 shows a link to it.
    File(String),
    Blocked,
}

impl Look {
    pub(crate) fn new(state: &AppState, kit: &Kit) -> Self {
        Self {
            cache: state.media.clone(),
            players: state.players.clone(),
            client: state.client.clone(),
            wake: state.wake.clone(),
            root: state
                .workspace_root()
                .map(|root| root.to_string_lossy().into_owned()),
            root_ref: state.root_ref(),
            revision: crate::media_cache::revision_of(state.workspace_mutation()),
            local: state.platform.host_is_local(),
            room: room(state),
            kit: kit.clone(),
        }
    }

    fn host_file(&self, path: String, kind: MediaKind, alt: &str) -> Media {
        // Shown and copied with one kind of separator.
        let path = if path.contains('\\') {
            path.replace('/', "\\")
        } else {
            path
        };
        let relative = self
            .root
            .as_deref()
            .and_then(|root| media::relative_to(root, &path));
        let asset = match &relative {
            Some(relative) => AssetRef::Workspace {
                root: self.root_ref.clone(),
                path: relative.clone(),
            },
            None => AssetRef::Media { path: path.clone() },
        };
        Media {
            asset,
            kind,
            alt: alt.to_owned(),
            place: path,
            relative,
        }
    }

    fn find(&self, src: &str, alt: &str) -> Found {
        match media::classify(src, self.root.as_deref()) {
            Source::Blocked => Found::Blocked,
            Source::File(path) => match media::kind_of(&path) {
                Some(kind) => Found::Media(self.host_file(path, kind, alt)),
                None => Found::File(src.to_owned()),
            },
            Source::Direct(url) => {
                let data = url
                    .get(..5)
                    .is_some_and(|s| s.eq_ignore_ascii_case("data:"));
                Found::Media(Media {
                    // An address without a known extension is a badge or a picture service.
                    kind: media::kind_of_url(&url).unwrap_or(MediaKind::Image),
                    alt: alt.to_owned(),
                    place: if data { String::new() } else { url.clone() },
                    relative: None,
                    asset: AssetRef::Remote {
                        thread: self.root_ref.thread.clone(),
                        url,
                    },
                })
            }
        }
    }

    /// The picture a tool call read, by the path it reported.
    pub(crate) fn viewed(&self, path: &str) -> Option<Media> {
        match media::literal_path(path, self.root.as_deref()) {
            Source::File(path) => Some(self.host_file(path, MediaKind::Image, "")),
            _ => None,
        }
    }

    /// A picture a tool answered with.
    pub(crate) fn kept(&self, file: &str) -> Media {
        Media {
            asset: AssetRef::Attachment {
                file: file.to_owned(),
            },
            kind: MediaKind::Image,
            alt: t!("Tool output image"),
            place: String::new(),
            relative: None,
        }
    }

    fn path_of<'a>(&self, media: &'a Media) -> Option<&'a str> {
        let file = matches!(
            media.asset,
            AssetRef::Workspace { .. } | AssetRef::Media { .. }
        );
        (self.local && file).then_some(media.place.as_str())
    }

    fn shown(&self, media: &Media) -> Shown {
        // Only a file can change under its name.
        let file = matches!(
            media.asset,
            AssetRef::Workspace { .. } | AssetRef::Media { .. }
        );
        let revision = if file { self.revision } else { 0 };
        self.cache
            .get(&self.client, &self.wake, &media.asset, revision)
    }
}

/// How a picture is fitted: at its own size, at most this wide and tall.
#[derive(Clone, Copy)]
pub(crate) struct Fit {
    pub(crate) width: f32,
    pub(crate) height: f32,
    /// The only thing in its paragraph: its place is kept while it loads and when it fails.
    pub(crate) standalone: bool,
}

fn fitted([w, h]: [f32; 2], fit: Fit) -> [f32; 2] {
    let (w, h) = (w.max(1.0), h.max(1.0));
    let scale = (fit.width / w).min(fit.height / h).min(1.0);
    [(w * scale).max(1.0), (h * scale).max(1.0)]
}

/// The pictures of a strip or a reply, for paging in the full-screen view.
pub(crate) type Gallery = Rc<Vec<(String, String)>>;

pub(crate) fn gallery<'a>(media: impl Iterator<Item = &'a Media>) -> Gallery {
    let mut out: Vec<(String, String)> = Vec::new();
    for one in media.filter(|m| m.kind == MediaKind::Image) {
        let key = crate::attachments::gallery_key(&one.asset);
        if !out.iter().any(|(k, _)| *k == key) {
            out.push((key, one.name()));
        }
    }
    Rc::new(out)
}

/// One picture: the picture, its place while it loads, or that it is unavailable. Nothing while
/// one of several loads for the first time: its size is not known yet.
pub(crate) fn picture(look: &Look, media: &Media, gallery: &Gallery, fit: Fit) -> Option<El> {
    let kit = &look.kit;
    let line = kit.c.border_base.alpha(0.4 * kit.c.border_base.a);
    let menu = {
        let media = media.clone();
        move |state: &mut AppState, press: PointerPress, tx: &mut Tx| {
            state.media_menu(media.clone(), press, tx)
        }
    };
    Some(match look.shown(media) {
        Shown::Ready(image, size) => {
            let [w, h] = fitted(size, fit);
            let key = crate::attachments::gallery_key(&media.asset);
            let at = gallery.iter().position(|(k, _)| *k == key).unwrap_or(0);
            let pages = gallery.clone();
            let name = media.name();
            el().key(media.key())
                .role("button")
                .label(if name.is_empty() {
                    t!("Preview image")
                } else {
                    t!("Preview {name}", name = name)
                })
                .help(media.address())
                .focusable(true)
                .cursor(Cursor::ZoomIn)
                .w(w)
                .aspect_ratio(w / h)
                .radius(kit.radius.lg)
                .clip_rounded(kit.radius.lg)
                .border(1.0, line)
                .pixels_fit(image.pixels(), SurfaceFit::Fit)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.open_lightbox(pages.as_ref().clone(), at, tx);
                })
                .on_secondary_press(menu)
        }
        Shown::Loading(size) => {
            let place = match size {
                Some(size) => Some(fitted(size, fit)),
                None => fit
                    .standalone
                    .then_some([fit.width, fit.width * 9.0 / 16.0]),
            };
            let [w, h] = place?;
            el().key(media.key())
                .role("status")
                .label(t!("Loading image"))
                .w(w)
                .aspect_ratio(w / h)
                .radius(kit.radius.lg)
                .border(1.0, line)
                .fill(kit.c.layer_02.alpha(0.6 * kit.c.layer_02.a))
        }
        Shown::Failed => unavailable(&media.name(), fit, kit)
            .key(media.key())
            .help(media.address())
            .on_secondary_press(menu),
    })
}

/// T3's fallback: a warning, "Image unavailable" and what the picture was called.
fn unavailable(name: &str, fit: Fit, kit: &Kit) -> El {
    let mut said = t!("Image unavailable");
    if !name.is_empty() {
        said = format!("{said} \u{b7} {name}");
    }
    let line = kit.c.border_base.alpha(0.4 * kit.c.border_base.a);
    let content = row()
        .gap(6.0)
        .center_y()
        .child(glyph(&icons::ALERT, 14.0, kit.c.icon_muted))
        .child(
            text(said.clone())
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .max_w((fit.width - 48.0).max(0.0))
                .truncate(),
        );
    let base = el()
        .role("image")
        .label(said)
        .border(1.0, line)
        .fill(kit.c.layer_02.alpha(0.6 * kit.c.layer_02.a));
    if fit.standalone {
        base.w(fit.width)
            .aspect_ratio(16.0 / 9.0)
            .radius(kit.radius.lg)
            .center()
            .padding(12.0)
            .child(content)
    } else {
        base.radius(kit.radius.md).px(8.0).py(4.0).child(content)
    }
}

/// An image of the source, as the renderer will ask for it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Named {
    src: String,
    alt: String,
}

/// Images that follow each other with nothing but blanks between: one row.
#[derive(Debug, Default, PartialEq, Eq)]
struct Run {
    images: Vec<Named>,
    /// The paragraph holds nothing else.
    alone: bool,
    /// The block before is a row of pictures too.
    follows: bool,
}

/// The rows of images in `source`, in the order the renderer draws them. Images inside a link,
/// emphasis, a heading or a table stay text there and are left out.
fn runs(source: &str) -> Vec<Run> {
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut out: Vec<Run> = Vec::new();
    let mut run: Vec<Named> = Vec::new();
    // Depth of what keeps an image text, and whether the paragraph has other content.
    let (mut inside, mut other, mut first) = (0usize, false, 0usize);
    let mut image: Option<Named> = None;
    let mut ended_with_run = false;
    let flush = |run: &mut Vec<Named>, out: &mut Vec<Run>| {
        if !run.is_empty() {
            out.push(Run {
                images: std::mem::take(run),
                ..Run::default()
            });
        }
    };
    for event in Parser::new_ext(source, options) {
        if let Some(named) = &mut image {
            match event {
                Event::End(TagEnd::Image) => {
                    run.extend(image.take().filter(|n| !n.src.is_empty()));
                }
                Event::Text(t) | Event::Code(t) => named.alt.push_str(&t),
                Event::SoftBreak | Event::HardBreak => named.alt.push(' '),
                _ => {}
            }
            continue;
        }
        match event {
            Event::Start(Tag::Paragraph) => {
                (other, first) = (false, out.len());
            }
            Event::End(TagEnd::Paragraph) => {
                flush(&mut run, &mut out);
                let rows = out.len() - first;
                if rows == 1 && !other {
                    out[first].alone = true;
                    out[first].follows = ended_with_run;
                }
                ended_with_run = rows > 0 && !other;
            }
            Event::Start(Tag::Image { dest_url, .. }) if inside == 0 => {
                image = Some(Named {
                    src: dest_url.into_string(),
                    alt: String::new(),
                });
            }
            Event::Start(
                Tag::Link { .. }
                | Tag::Emphasis
                | Tag::Strong
                | Tag::Strikethrough
                | Tag::Heading { .. }
                | Tag::Table(_),
            ) => {
                inside += 1;
                other = true;
                flush(&mut run, &mut out);
            }
            Event::End(
                TagEnd::Link
                | TagEnd::Emphasis
                | TagEnd::Strong
                | TagEnd::Strikethrough
                | TagEnd::Heading(_)
                | TagEnd::Table,
            ) => {
                inside = inside.saturating_sub(1);
                ended_with_run = false;
            }
            Event::Text(t) if t.trim().is_empty() => {}
            Event::Text(_) | Event::Code(_) => {
                other = true;
                ended_with_run = false;
                flush(&mut run, &mut out);
            }
            Event::SoftBreak | Event::HardBreak => {}
            Event::Start(_) | Event::End(_) => {
                // A tight list's items have no paragraph of their own.
                flush(&mut run, &mut out);
                ended_with_run = false;
            }
            _ => ended_with_run = false,
        }
    }
    flush(&mut run, &mut out);
    out
}

/// Where the renderer is in the rows: each image it asks for is looked up from here on, so one
/// it drew as text does not shift the others.
struct Place {
    runs: Vec<Run>,
    at: (usize, usize),
}

impl Place {
    /// The row that begins with this image, or none when an earlier image already drew its row.
    fn next(&mut self, src: &str) -> Option<usize> {
        let (mut run, mut image) = self.at;
        while run < self.runs.len() {
            if let Some(found) = self.runs[run].images[image..]
                .iter()
                .position(|n| n.src == src)
            {
                let index = image + found;
                self.at = if index + 1 < self.runs[run].images.len() {
                    (run, index + 1)
                } else {
                    (run + 1, 0)
                };
                return (index == 0).then_some(run);
            }
            (run, image) = (run + 1, 0);
        }
        None
    }
}

/// A picture that is always there: the renderer hands an image to `image_frame` only when it has
/// one, and everything about loading and failing is drawn there.
fn placeholder(wake: &rune::Waker) -> Image {
    thread_local! {
        static IMAGE: RefCell<Option<Image>> = const { RefCell::new(None) };
    }
    IMAGE.with_borrow_mut(|held| {
        held.get_or_insert_with(|| ImageCache::new(wake.clone()).rgba(1, 1, vec![0u8; 4]))
            .clone()
    })
}

/// A reply or plan as it is shown: its math, code blocks, links and media, with `marks` (ranges
/// of `source`) moved to match. `scope` names the message.
pub(crate) fn markdown(
    source: &str,
    marks: Vec<(Vec<std::ops::Range<usize>>, rune_kit::Highlight)>,
    scope: &str,
    state: &AppState,
    kit: &Kit,
) -> Markdown {
    let (rewrites, sizes) = crate::reply_html::rewrites(source, kit.dark);
    let pictured = crate::md::Prepared::replaced(source, rewrites);
    let prepared = crate::md::prepare(&pictured.text, state.settings.appearance.render_math);
    let marks = prepared.map_marks(pictured.map_marks(marks));
    let marks = crate::broadcast::marks(&prepared.text, marks);
    let source = prepared.text.as_ref();
    let markdown = crate::md::with_fence_titles(Markdown::new(source), source, state, scope, kit);
    with_media(markdown, source, &sizes, state, kit).highlights(marks)
}

/// Shows the pictures, video and audio of a reply; `source` is what the renderer reads.
fn with_media(
    markdown: Markdown,
    source: &str,
    sizes: &Sizes,
    state: &AppState,
    kit: &Kit,
) -> Markdown {
    if !source.contains("![") {
        return markdown;
    }
    let runs = runs(source);
    if runs.is_empty() {
        return markdown;
    }
    let look = Look::new(state, kit);
    let found: Vec<Vec<(Named, Found)>> = runs
        .iter()
        .map(|run| {
            run.images
                .iter()
                .map(|n| (n.clone(), look.find(&n.src, &n.alt)))
                .collect()
        })
        .collect();
    let pages = gallery(found.iter().flatten().filter_map(|(_, found)| match found {
        Found::Media(media) => Some(media),
        _ => None,
    }));
    let place = RefCell::new(Place { runs, at: (0, 0) });
    let sizes = sizes.clone();
    let blank = placeholder(&state.wake);
    markdown
        .images(move |_| Some(blank.clone()))
        .image_frame(move |_, frame| {
            let mut place = place.borrow_mut();
            let Some(at) = place.next(frame.src) else {
                return el().w_full().h(0.0);
            };
            let run = &place.runs[at];
            let fit = Fit {
                width: look.room,
                height: MAX_SIDE,
                standalone: run.alone && run.images.len() == 1,
            };
            let mut line = row().w_full().flex_wrap().gap(4.0).items_start();
            if run.follows {
                // The renderer puts no space between two rows of pictures.
                line = line.pt(0.65 * look.kit.ty.ui.size / 0.875);
            }
            for (named, found) in &found[at] {
                let asked = sizes.iter().find(|(src, _)| *src == named.src);
                let mut fit = fit;
                if let Some((_, [width, height])) = asked {
                    fit.width = width.unwrap_or(MAX_SIDE).min(look.room);
                    fit.height = height.unwrap_or(MAX_SIDE).min(MAX_SIDE);
                }
                line = line.children(shown(&look, named, found, &pages, fit));
            }
            line
        })
}

fn shown(look: &Look, named: &Named, found: &Found, pages: &Gallery, fit: Fit) -> Option<El> {
    let kit = &look.kit;
    Some(match found {
        Found::Blocked => unavailable(&named.alt, fit, kit),
        Found::File(src) => {
            let (href, name) = (src.clone(), src.rsplit(['/', '\\']).next().unwrap_or(src));
            let label = if named.alt.trim().is_empty() {
                name.to_owned()
            } else {
                named.alt.clone()
            };
            text(label)
                .role("link")
                .font(kit.ty.ui)
                .color(kit.c.info.fg)
                .focusable(true)
                .cursor(Cursor::Pointer)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    let mods = tx.mods();
                    state.open_chat_link(&href, mods.cmd || mods.ctrl, tx)
                })
        }
        Found::Media(media) => {
            let path = look.path_of(media);
            match media.kind {
                MediaKind::Image => return picture(look, media, pages, fit),
                kind => {
                    let menu = media.clone();
                    let player = if kind == MediaKind::Video {
                        media_player::video(&look.players, &look.wake, media, path, look.room, kit)
                    } else {
                        media_player::audio(&look.players, &look.wake, media, path, kit)
                    };
                    player.on_secondary_press(
                        move |state: &mut AppState, press: PointerPress, tx: &mut Tx| {
                            state.media_menu(menu.clone(), press, tx)
                        },
                    )
                }
            }
        }
    })
}

impl AppState {
    /// Where an asset's file is on this machine, when the host is this machine.
    pub(crate) fn local_path(&self, asset: &AssetRef) -> Option<PathBuf> {
        if !self.platform.host_is_local() {
            return None;
        }
        match asset {
            AssetRef::Media { path } => Some(PathBuf::from(path)),
            AssetRef::Workspace { path, .. } => Some(self.workspace_root()?.join(path)),
            AssetRef::Attachment { file } => Some(self.platform.attachments_dir().join(file)),
            _ => None,
        }
    }

    /// The video or audio file a Files tab plays.
    pub(crate) fn playable(&self, path: &str) -> Option<Media> {
        let kind = media::kind_of(path).filter(|kind| *kind != MediaKind::Image)?;
        let look = Look::new(self, &Kit::neutral(true));
        let place = match (media::is_host_path(path), self.workspace_root()) {
            (false, Some(root)) => root.join(path).to_string_lossy().into_owned(),
            _ => path.to_owned(),
        };
        Some(look.host_file(place, kind, ""))
    }

    /// The link's file as something the full-screen view shows (T3's `onOpenMedia`).
    pub(crate) fn linked_media(&self, path: &str) -> Option<Media> {
        let kind = media::kind_of(path)?;
        let look = Look::new(self, &Kit::neutral(true));
        (kind != MediaKind::Audio).then(|| look.host_file(path.to_owned(), kind, ""))
    }

    /// A web address of a picture or video, likewise.
    pub(crate) fn linked_web_media(&self, url: &str) -> Option<Media> {
        let kind = media::kind_of_url(url).filter(|kind| *kind != MediaKind::Audio)?;
        let web = url.starts_with("http://") || url.starts_with("https://");
        web.then(|| Media {
            asset: AssetRef::Remote {
                thread: self.subject_id(),
                url: url.to_owned(),
            },
            kind,
            alt: String::new(),
            place: url.to_owned(),
            relative: None,
        })
    }

    /// A picture of the full-screen view that is no attachment.
    pub(crate) fn shown_asset(&self, asset: AssetRef) -> Shown {
        Look::new(self, &Kit::neutral(true)).shown(&Media {
            asset,
            kind: MediaKind::Image,
            alt: String::new(),
            place: String::new(),
            relative: None,
        })
    }

    pub(crate) fn open_media(&mut self, media: Media, tx: &mut Tx) {
        if media.kind == MediaKind::Video {
            self.open_video(media, tx);
            return;
        }
        let key = crate::attachments::gallery_key(&media.asset);
        self.open_lightbox(vec![(key, media.name())], 0, tx);
    }

    /// Opens a file that does not play here: in the system's own program, in the browser for an
    /// address, else it is saved.
    pub(crate) fn open_media_file(&mut self, media: &Media, tx: &mut Tx) {
        if let Some(path) = self.local_path(&media.asset) {
            let url = crate::chat_links::file_url(&path);
            if self.try_host_url(&url, tx).is_err() {
                self.say(t!("Could not open file"));
            }
        } else if let AssetRef::Remote { url, .. } = &media.asset {
            let url = url.clone();
            self.open_link(&url, true, tx);
        } else {
            self.save_media(media, tx);
        }
    }

    /// T3's menu on a picture or video.
    pub(crate) fn media_menu(&mut self, media: Media, press: PointerPress, tx: &mut Tx) {
        let mut menu = PopupMenu::new();
        let file = matches!(
            media.asset,
            AssetRef::Workspace { .. } | AssetRef::Media { .. }
        );
        if file {
            menu = menu.item(PopupItem::new("copy-full", t!("Copy full path")));
            if media.relative.is_some() {
                menu = menu.item(PopupItem::new("copy-relative", t!("Copy relative path")));
            }
        } else if !media.place.is_empty() {
            menu = menu.item(PopupItem::new("copy-url", t!("Copy URL")));
        }
        if media.relative.is_some() {
            menu = menu.item(PopupItem::new("open", t!("Open in file viewer")));
        }
        menu = menu.item(PopupItem::new(
            "save",
            match media.kind {
                MediaKind::Image => t!("Save image"),
                MediaKind::Video => t!("Save video"),
                MediaKind::Audio => t!("Save file"),
            },
        ));
        if media.kind == MediaKind::Image {
            menu = menu.item(PopupItem::new("copy-image", t!("Copy image")));
        }
        self.show_menu(
            tx,
            menu,
            press,
            move |state: &mut AppState, picked, tx: &mut Tx| match picked {
                Some("copy-full" | "copy-url") => tx.copy(media.place.clone()),
                Some("copy-relative") => tx.copy(media.relative.clone().unwrap_or_default()),
                Some("open") => {
                    if let Some(path) = &media.relative {
                        state.open_file(path, None);
                    }
                }
                Some("save") => state.save_media(&media, tx),
                Some("copy-image") => state.copy_media(&media),
                _ => {}
            },
        );
    }

    /// Copies the picture at its own size: what a reply shows is scaled down.
    fn copy_media(&mut self, media: &Media) {
        let (client, asset, wake) = (self.client.clone(), media.asset.clone(), self.wake.clone());
        self.ask_while_here(
            async move {
                let (_, bytes) = crate::media_cache::read(&client, &asset).await?;
                Some(ImageCache::new(wake).load(bytes))
            },
            |state, tx, image| match image {
                Some(image) => state.copy_when_decoded(image, tx),
                None => state.say(t!("Could not copy image")),
            },
        );
    }

    fn copy_when_decoded(&mut self, image: Image, tx: &mut Tx) {
        if image.is_ready() {
            let told =
                |state: &mut AppState, copied: Result<(), rune::CopyImageError>, _: &mut Tx| {
                    if copied.is_err() {
                        state.say(t!("Could not copy image"));
                    }
                };
            tx.copy_image_then(&image, crate::machines::for_here(told));
            return;
        }
        // Decoding wakes the window; look again then.
        self.media_copy = Some(image);
    }

    /// The picture to copy has decoded: puts it on the clipboard.
    pub(crate) fn media_copy_tick(&mut self, tx: &mut Tx) {
        if let Some(image) = self.media_copy.take() {
            self.copy_when_decoded(image, tx);
        }
    }

    fn save_media(&mut self, media: &Media, tx: &mut Tx) {
        let failed = match media.kind {
            MediaKind::Image => t!("Could not save image"),
            _ => t!("Could not save video"),
        };
        let options = rune::FileDialogOptions {
            title: t!("Save file"),
            file_name: Some(media.file_name()),
            ..Default::default()
        };
        let (client, asset) = (self.client.clone(), media.asset.clone());
        #[cfg(target_arch = "wasm32")]
        crate::file_menus::save_in_page(options, tx, async move {
            crate::media_cache::read(&client, &asset)
                .await
                .map(|(_, bytes)| bytes)
                .ok_or(failed)
        });
        #[cfg(not(target_arch = "wasm32"))]
        {
            let source = self.local_path(&asset);
            crate::dialogs::save_file(tx, options, move |state, picked| {
                let Some(target) = crate::dialogs::told(state, picked) else {
                    return;
                };
                if let Some(source) = &source {
                    if state.platform.copy(source, &target).is_err() {
                        state.say(failed.clone());
                    }
                    return;
                }
                let (platform, client, asset) =
                    (state.platform.clone(), client.clone(), asset.clone());
                let failed = failed.clone();
                state.ask_then(
                    async move {
                        let (_, bytes) = crate::media_cache::read(&client, &asset).await?;
                        platform.write(&target, &bytes).ok()
                    },
                    move |state, saved| {
                        if saved.is_none() {
                            state.say(failed);
                        }
                    },
                );
            });
        }
    }
}

/// The player of a Files tab.
pub(crate) fn player(state: &AppState, media: &Media, kit: &Kit) -> El {
    let look = Look::new(state, kit);
    let path = look.path_of(media);
    match media.kind {
        MediaKind::Audio => media_player::audio(&look.players, &look.wake, media, path, kit),
        _ => media_player::video(&look.players, &look.wake, media, path, look.room, kit),
    }
}

/// A row of pictures under a group of tool calls.
pub(crate) fn strip(look: &Look, media: &[Media]) -> El {
    let pages = gallery(media.iter());
    row()
        .w_full()
        .flex_wrap()
        .gap(8.0)
        .items_start()
        .px(2.0)
        .pb(8.0)
        .children(media.iter().filter_map(|one| {
            picture(
                look,
                one,
                &pages,
                Fit {
                    width: look.room,
                    height: 160.0,
                    standalone: false,
                },
            )
        }))
}

/// The pictures of one opened call, larger than in the strip.
pub(crate) fn opened(look: &Look, media: &[Media], pages: &Gallery) -> El {
    col()
        .w_full()
        .gap(8.0)
        .items_start()
        .children(media.iter().filter_map(|one| {
            picture(
                look,
                one,
                pages,
                Fit {
                    // Under the call's line, past its icon.
                    width: if look.room < MAX_SIDE {
                        look.room - 32.0
                    } else {
                        MAX_SIDE
                    },
                    height: 256.0,
                    standalone: false,
                },
            )
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(source: &str) -> Vec<(usize, bool, bool)> {
        runs(source)
            .iter()
            .map(|run| (run.images.len(), run.alone, run.follows))
            .collect()
    }

    #[test]
    fn images_of_one_paragraph_make_one_row() {
        assert_eq!(rows("![a](a.png)"), [(1, true, false)]);
        assert_eq!(
            rows("![a](a.png) ![b](b.png)\n![c](c.png)"),
            [(3, true, false)]
        );
        assert_eq!(
            rows("![a](a.png)\n\n![b](b.png)\n\ntext\n\n![c](c.png)"),
            [(1, true, false), (1, true, true), (1, true, false)]
        );
        assert_eq!(
            rows("see ![a](a.png) and ![b](b.png)"),
            [(1, false, false), (1, false, false)]
        );
        assert_eq!(
            rows("- ![a](a.png)\n- ![b](b.png)"),
            [(1, false, false), (1, false, false)]
        );
        assert!(rows("[![a](a.png)](x) # `![b](b.png)`\n\n```\n![c](c.png)\n```").is_empty());
        assert!(rows("| ![a](a.png) |\n|---|\n").is_empty());
    }

    #[test]
    fn each_row_is_drawn_by_its_first_image_only() {
        let source = "![a](a.png) ![b](b.png)\n\n![a](a.png)";
        let mut place = Place {
            runs: runs(source),
            at: (0, 0),
        };
        assert_eq!(place.next("a.png"), Some(0));
        assert_eq!(place.next("b.png"), None);
        assert_eq!(place.next("a.png"), Some(1));
        assert_eq!(place.next("a.png"), None);
    }

    #[test]
    fn a_picture_is_shown_at_its_own_size_within_its_bounds() {
        let fit = Fit {
            width: 480.0,
            height: 160.0,
            standalone: false,
        };
        assert_eq!(fitted([100.0, 50.0], fit), [100.0, 50.0]);
        assert_eq!(fitted([1600.0, 800.0], fit), [320.0, 160.0]);
        assert_eq!(fitted([4800.0, 100.0], fit), [480.0, 10.0]);
    }
}
