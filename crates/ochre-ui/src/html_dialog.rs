//! T3's `HtmlRenderDialog`: an HTML reply full screen, live. The timeline shows a picture
//! (`html_row.rs`); this is the one place the page runs, in a sandboxed view of its own (the
//! capture view's sandbox: a private session, every request through the proxy that refuses
//! private addresses, the top document pinned to the page's made-up address), inside a modal that
//! reserves the view's rect. A native view draws above rune, so the modal is the only overlay:
//! the view steps aside for anything built above it.
//!
//! What the page asks for (a link, an image, a shortcut) is acted on only while someone is
//! using the page, which the browser says in a world the page cannot reach
//! (`capture::user_is_active`), T3's activation rule.

use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ochre_core::ThreadId;
use ochre_i18n::t;
use ochre_page::html_render::bootstrap::{SHORTCUTS_METHOD, deliver_script, theme_message};
use ochre_page::html_render::capture::{Capturer, user_is_active};
use ochre_page::html_render::protocol::{
    ImageRequest, KeyDown, LinkRequest, PageMessage, read_ipc,
};
use ochre_page::link::PageLink;
use ochre_webview::{Sandbox, View, ViewEvent, ViewSpec};
use ochre_wire::html_render::theme::Theme;
use ochre_wire::html_render::{Reference, frame_height};
use ochre_wire::keybindings::Resolved;
use rune::{Color, El, Key, Tx, col, el, row, text};
use rune_kit::Kit;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::app::{AppState, Incoming};
use crate::html_capture::{CaptureLink, Target, relay_events};
use crate::icons;
use crate::page_surface::Painted;
use crate::view::glyph;

pub(crate) const ZOOM_MIN: u32 = 50;
pub(crate) const ZOOM_MAX: u32 = 200;
pub(crate) const ZOOM_STEP: u32 = 25;
/// T3's `w-[min(92vw,1176px)]`: 1144px is the widest the server measures a page.
const CARD_MAX_WIDTH: f32 = 1176.0;
/// T3's `p-4`.
const CARD_PADDING: f32 = 16.0;
/// A load that has not finished by then is given up.
const LOAD_TIMEOUT: Duration = Duration::from_secs(20);

pub(crate) fn zoom_in(percent: u32) -> u32 {
    (percent + ZOOM_STEP).min(ZOOM_MAX)
}

pub(crate) fn zoom_out(percent: u32) -> u32 {
    percent.saturating_sub(ZOOM_STEP).max(ZOOM_MIN)
}

/// Where the card's page area sits and how big it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Layout {
    pub(crate) card_width: f32,
    /// The page area inside the card's padding.
    pub(crate) width: f32,
    pub(crate) height: f32,
}

/// T3's dialog sizes. The card is `min(92vw, 1176px)` wide and at most `min(86vh, 100vh - 160px)`
/// tall; zoom divides the page's layout width, so the page reflows to fill the card, and the
/// frame is as tall as the page so only the card scrolls (here the page scrolls in its view).
pub(crate) fn layout(
    window: [f32; 2],
    reference: &Reference,
    zoom: u32,
    content_height: Option<f64>,
) -> Layout {
    let zoom = zoom.clamp(ZOOM_MIN, ZOOM_MAX) as f32 / 100.0;
    let card_width = (window[0] * 0.92).min(CARD_MAX_WIDTH);
    let width = (card_width - CARD_PADDING * 2.0).max(1.0);
    let page = frame_height(reference, (width / zoom).round() as u32, content_height) as f32;
    let tallest = (window[1] * 0.86).min(window[1] - 160.0) - CARD_PADDING * 2.0;
    Layout {
        card_width,
        width,
        height: (page * zoom).min(tallest.max(80.0)).max(1.0),
    }
}

// ---- shortcuts --------------------------------------------------------------------------------

/// T3's `HTML_RENDER_SHORTCUT_COMMANDS`: the commands a page may hand shortcuts to.
fn forwardable(command: &str) -> bool {
    matches!(
        command,
        "commandPalette.toggle"
            | "filePicker.toggle"
            | "projectSearch.toggle"
            | "chat.find"
            | "sidebar.toggle"
            | "rightPanel.toggle"
            | "rightPanel.toggleMaximized"
            | "threadPanel.toggle"
            | "terminal.toggle"
            | "preview.toggle"
            | "navigation.back"
            | "navigation.forward"
            | "thread.previous"
            | "thread.next"
    ) || command.starts_with("thread.jump.")
        || command.starts_with("modelPicker.jump.")
}

fn shortcut_json(rule: &Resolved) -> Value {
    let s = &rule.shortcut;
    json!({
        "key": s.key,
        "metaKey": s.meta,
        "ctrlKey": s.ctrl || s.r#mod,
        "shiftKey": s.shift,
        "altKey": s.alt,
    })
}

/// What the page is told: the chords it may hand back (the forwardable commands' with Ctrl or
/// the Windows key, as T3 requires Cmd or Ctrl) and Escape, which closes the dialog, and every
/// other bound chord, which it must keep.
pub(crate) fn shortcuts_message(rules: &[Resolved]) -> Value {
    let on = |r: &&Resolved| r.rule.when.as_deref() != Some("false");
    let mut allowed: Vec<Value> = Vec::new();
    let mut blocked: Vec<Value> = Vec::new();
    for rule in rules.iter().filter(on) {
        let s = &rule.shortcut;
        if forwardable(&rule.rule.command) {
            if s.meta || s.ctrl || s.r#mod {
                let json = shortcut_json(rule);
                if !allowed.contains(&json) {
                    allowed.push(json);
                }
            }
        } else {
            blocked.push(shortcut_json(rule));
        }
    }
    allowed.push(json!({
        "key": "escape", "metaKey": false, "ctrlKey": false, "shiftKey": false, "altKey": false,
    }));
    json!({
        "jsonrpc": "2.0",
        "method": SHORTCUTS_METHOD,
        "params": { "shortcuts": allowed, "blocked": blocked },
    })
}

/// What a forwarded key means: `Close` for Escape, or the command to run. A page can forge key
/// and code pairs, so a key counts only when it matches an allowed chord and no other binding,
/// and a named key matches by name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PageKey {
    Close,
    Command(String),
}

pub(crate) fn page_key(
    rules: &[Resolved],
    key: &KeyDown,
    context: &dyn Fn(&str) -> bool,
) -> Option<PageKey> {
    let lower = key.key.to_lowercase();
    if lower == "escape" && !(key.ctrl_key || key.meta_key || key.alt_key || key.shift_key) {
        return Some(PageKey::Close);
    }
    let mut keys = vec![lower.clone()];
    if let Some(letter) = key.code.strip_prefix("Key") {
        keys.push(letter.to_lowercase());
    }
    if let Some(digit) = key.code.strip_prefix("Digit") {
        keys.push(digit.to_owned());
    }
    let mods = (key.ctrl_key, key.meta_key, key.alt_key, key.shift_key);
    let on = |r: &&Resolved| r.rule.when.as_deref() != Some("false");
    let matches = |r: &Resolved| {
        keys.iter()
            .any(|k| r.shortcut.matches(k, mods.0, mods.1, mods.2, mods.3))
    };
    let allowed: Vec<&Resolved> = rules
        .iter()
        .filter(on)
        .filter(|r| forwardable(&r.rule.command) && matches(r))
        .collect();
    let blocked = rules
        .iter()
        .filter(on)
        .any(|r| !forwardable(&r.rule.command) && matches(r));
    let named = lower.chars().count() == 1
        || lower == "dead"
        || allowed.iter().any(|r| r.shortcut.key == lower);
    if allowed.is_empty() || blocked || !named {
        return None;
    }
    let resolved = keys.iter().find_map(|k| {
        ochre_wire::keybindings::resolve(rules, k, mods, context)
            .filter(|r| forwardable(&r.rule.command))
    })?;
    Some(PageKey::Command(resolved.rule.command.clone()))
}

// ---- images -----------------------------------------------------------------------------------

/// The bytes and file extension of an inline image address (`data:image/png;base64,...`), for the
/// image viewer; none for a type the viewer cannot show.
pub(crate) fn data_image(src: &str) -> Option<(Vec<u8>, &'static str)> {
    use base64::Engine as _;
    let rest = src.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let mut parts = meta.split(';');
    let kind = parts.next()?.to_ascii_lowercase();
    let base64 = parts.any(|p| p.eq_ignore_ascii_case("base64"));
    let extension = match kind.as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/svg+xml" => "svg",
        _ => return None,
    };
    let bytes = if base64 {
        base64::engine::general_purpose::STANDARD
            .decode(data.trim())
            .ok()?
    } else {
        percent_decode(data)?
    };
    (!bytes.is_empty()).then_some((bytes, extension))
}

fn percent_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = text.get(at + 1..at + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    Some(out)
}

// ---- state ------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Load {
    Loading,
    Ready,
    Failed,
}

/// What the page's side of the dialog sends the window.
pub(crate) enum DialogEvent {
    /// The view reported something.
    View(ViewEvent),
    /// The page loaded, or could not.
    Ready(Result<(), String>),
    /// Someone is using the page and it asked for these.
    Link(LinkRequest),
    Image(ImageRequest),
    Key(KeyDown),
}

pub(crate) struct HtmlDialog {
    generation: u64,
    thread: Option<ThreadId>,
    reference: Reference,
    /// The page itself, when it is not one of the host's stored ones.
    document: Option<Arc<String>>,
    zoom: u32,
    content_height: Option<f64>,
    load: Load,
    view: Option<std::rc::Rc<dyn View>>,
    /// Its picture, for a page without a window of its own.
    painted: Option<std::rc::Rc<Painted>>,
    link: Option<Arc<dyn PageLink>>,
    /// Ends the task that serves the page, which closes its protocol session.
    stop: Option<oneshot::Sender<()>>,
    /// The page area's rect and the display scale, as last laid out.
    rect: Option<([f32; 4], f32)>,
    /// The page area was built in this frame.
    placed: Cell<bool>,
    visible: Cell<bool>,
    /// The theme the page has, to tell when it needs the next.
    theme: u64,
    /// Image files made for the viewer.
    images: Vec<PathBuf>,
}

pub(crate) fn theme_key(theme: &Theme) -> u64 {
    let mut hasher = DefaultHasher::new();
    ochre_wire::html_render::snapshot::theme_hash(theme).hash(&mut hasher);
    hasher.finish()
}

impl AppState {
    /// The pictures of the open dialogs' pages.
    pub(crate) fn dialog_painted(&self) -> impl Iterator<Item = std::rc::Rc<Painted>> {
        let html = self.html_dialog.as_ref().and_then(|d| d.painted.clone());
        html.into_iter()
            .chain(self.mcp_dialog.as_ref().and_then(|d| d.painted.clone()))
    }

    pub(crate) fn html_dialog_view(&self, generation: u64) -> Option<&dyn View> {
        self.html_dialog
            .as_ref()
            .filter(|d| d.generation == generation)
            .and_then(|d| d.view.as_deref())
    }

    fn send_dialog(&self, generation: u64, event: DialogEvent) {
        if self
            .sender
            .send(Incoming::HtmlDialog { generation, event })
            .is_ok()
        {
            (self.wake)();
        }
    }

    /// Opens a page full screen (T3's "Open full screen").
    pub(crate) fn open_html_dialog(&mut self, reference: Reference, tx: Option<&mut Tx>) {
        self.open_dialog(reference, None, tx);
    }

    /// Opens a page the window already holds, such as a pull request's artifact.
    pub(crate) fn open_html_document(&mut self, title: String, html: String, tx: &mut Tx) {
        let reference = Reference {
            attachment_id: String::new(),
            title,
            height: 0,
            heights: None,
        };
        self.open_dialog(reference, Some(Arc::new(html)), Some(tx));
    }

    fn open_dialog(
        &mut self,
        reference: Reference,
        document: Option<Arc<String>>,
        tx: Option<&mut Tx>,
    ) {
        self.close_html_dialog();
        self.close_mcp_dialog();
        self.html_dialog_generation += 1;
        let generation = self.html_dialog_generation;
        let mut dialog = HtmlDialog {
            generation,
            thread: self.selected.clone(),
            reference,
            document,
            zoom: 100,
            content_height: None,
            load: Load::Loading,
            view: None,
            painted: None,
            link: None,
            stop: None,
            rect: None,
            placed: Cell::new(false),
            visible: Cell::new(false),
            theme: 0,
            images: Vec::new(),
        };
        match self.start_dialog_view(&mut dialog) {
            Ok(()) => {}
            Err(reason) => {
                eprintln!("the page could not be opened full screen: {reason}");
                dialog.load = Load::Failed;
            }
        }
        self.html_dialog = Some(Box::new(dialog));
        if let Some(tx) = tx {
            tx.focus_when_shown("html-dialog", true);
        }
    }

    /// Makes the live view and starts serving the page into it.
    fn start_dialog_view(&mut self, dialog: &mut HtmlDialog) -> Result<(), String> {
        let generation = dialog.generation;
        let (client, attachment_id) = (self.client.clone(), dialog.reference.attachment_id.clone());
        let document = dialog.document.clone();
        let proxy_port = self.html_proxy_port()?;
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let sink: ochre_webview::EventSink = {
            let (sender, wake) = (sender.clone(), wake.clone());
            std::rc::Rc::new(move |event| {
                let event = Incoming::HtmlDialog {
                    generation,
                    event: DialogEvent::View(event),
                };
                if sender.send(event).is_ok() {
                    wake();
                }
            })
        };
        let spec = ViewSpec {
            tab_id: "html-dialog".to_owned(),
            zoom: 1.0,
            data_dir: Some(self.platform.data_dir().join("browser").join("capture")),
            incognito: true,
            sandbox: Some(Sandbox {
                proxy_port,
                origin: ochre_page::html_render::capture::PAGE_ORIGIN.to_owned(),
            }),
            ..ViewSpec::default()
        };
        let view = match self.browser_factory() {
            Some(factory) => factory.create(spec, sink)?,
            None => return Err("The browser is not available in this build.".to_owned()),
        };
        let events = relay_events(view.as_ref());
        let link: Arc<dyn PageLink> = Arc::new(CaptureLink {
            sender,
            wake,
            events,
            target: Target::Dialog(generation),
        });
        let theme =
            crate::theme::html_theme(&self.settings.appearance, self.system_dark.get(), None);
        dialog.theme = theme_key(&theme);
        let (stop, stopped) = oneshot::channel::<()>();
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let served = link.clone();
        self.spawn(async move {
            let opened = async {
                let html = match document {
                    Some(html) => html,
                    None => Arc::new(
                        client
                            .call::<ochre_wire::method::HtmlDocument>(
                                ochre_wire::mcp_app::DocumentParams { attachment_id },
                            )
                            .await
                            .map_err(|e| e.message())?
                            .html,
                    ),
                };
                let capturer = Capturer::open(served).await?;
                tokio::time::timeout(
                    LOAD_TIMEOUT,
                    capturer.show(html, theme.dark, &theme.fragment()),
                )
                .await
                .map_err(|_| "the page did not finish loading".to_owned())??;
                Ok::<_, String>(capturer)
            }
            .await;
            let tell = |result| {
                let event = Incoming::HtmlDialog {
                    generation,
                    event: DialogEvent::Ready(result),
                };
                if sender.send(event).is_ok() {
                    wake();
                }
            };
            match opened {
                Ok(capturer) => {
                    tell(Ok(()));
                    let _ = stopped.await;
                    capturer.close().await;
                }
                Err(reason) => tell(Err(reason)),
            }
        });
        let view: std::rc::Rc<dyn View> = view.into();
        dialog.painted = Painted::new(&view, "html", Vec::new(), self.wake.clone());
        dialog.view = Some(view);
        dialog.link = Some(link);
        dialog.stop = Some(stop);
        Ok(())
    }

    /// Closes the dialog, its view and its image files.
    pub(crate) fn close_html_dialog(&mut self) {
        let Some(mut dialog) = self.html_dialog.take() else {
            return;
        };
        drop(dialog.stop.take());
        if self.lightbox.is_none() {
            for file in dialog.images.drain(..) {
                let _ = self.platform.remove_file(&file);
            }
        } else {
            self.html_stale_images.append(&mut dialog.images);
        }
        // The view goes with the dialog; the focus goes back to Ochre's own window.
        if let Some(view) = &dialog.view {
            view.set_visible(false);
            view.focus_parent();
        }
    }

    pub(crate) fn html_dialog_zoom(&mut self, percent: u32) {
        let Some(dialog) = self.html_dialog.as_mut() else {
            return;
        };
        dialog.zoom = percent.clamp(ZOOM_MIN, ZOOM_MAX);
        if let Some(view) = &dialog.view {
            view.set_zoom(f64::from(dialog.zoom) / 100.0);
        }
    }

    /// Where the page area is: the view goes there.
    fn html_dialog_placed(&mut self, rect: [f32; 4], scale: f32) {
        let Some(dialog) = self.html_dialog.as_mut() else {
            return;
        };
        if dialog.rect == Some((rect, scale)) {
            return;
        }
        dialog.rect = Some((rect, scale));
        if let Some(view) = &dialog.view {
            view.set_bounds(
                ochre_webview::Bounds {
                    x: rect[0],
                    y: rect[1],
                    width: rect[2],
                    height: rect[3],
                },
                scale,
            );
        }
    }

    /// Shows the view over the page area while it is built and nothing above the dialog covers
    /// it; called at the end of every frame.
    pub(crate) fn html_dialog_sync_visibility(&self) {
        let Some(dialog) = &self.html_dialog else {
            return;
        };
        let placed = dialog.placed.replace(false);
        let rect = dialog.rect.map(|(r, _)| r);
        let want = placed
            && dialog.load == Load::Ready
            && rect.is_some_and(|r| {
                dialog.painted.is_some() || !self.browser.overlays_above("html-dialog", r)
            });
        if want != dialog.visible.get() {
            dialog.visible.set(want);
            if let Some(view) = &dialog.view {
                view.set_visible(want);
            }
        }
    }

    /// Follows the theme and the open thread; called every frame.
    pub(crate) fn html_dialog_tick(&mut self) -> bool {
        let Some(dialog) = &self.html_dialog else {
            return false;
        };
        if dialog.thread != self.selected {
            self.close_html_dialog();
            return true;
        }
        if dialog.load != Load::Ready {
            return false;
        }
        let theme =
            crate::theme::html_theme(&self.settings.appearance, self.system_dark.get(), None);
        let key = theme_key(&theme);
        let Some(dialog) = self.html_dialog.as_mut() else {
            return false;
        };
        if key != dialog.theme {
            dialog.theme = key;
            if let Some(view) = &dialog.view {
                view.evaluate(&deliver_script(&theme_message(&theme)));
            }
        }
        false
    }

    pub(crate) fn html_dialog_event(&mut self, generation: u64, event: DialogEvent, tx: &mut Tx) {
        let Some(dialog) = self.html_dialog.as_mut() else {
            return;
        };
        if dialog.generation != generation {
            return;
        }
        match event {
            DialogEvent::Ready(Ok(())) => {
                dialog.load = Load::Ready;
                let rules = self.client.keybindings().rules.clone();
                if let Some(view) = &dialog.view {
                    view.set_zoom(f64::from(dialog.zoom) / 100.0);
                    view.evaluate(&deliver_script(&shortcuts_message(&rules)));
                }
            }
            DialogEvent::Ready(Err(reason)) => {
                eprintln!("the page could not be shown full screen: {reason}");
                dialog.load = Load::Failed;
            }
            DialogEvent::View(ViewEvent::Page(text)) => self.html_dialog_message(generation, &text),
            DialogEvent::View(ViewEvent::Painted(asks)) => {
                if let Some(painted) = dialog.painted.clone() {
                    painted.asked(self, asks, true, tx);
                }
            }
            DialogEvent::View(_) => {}
            DialogEvent::Link(request) => {
                // T3: Ctrl or Cmd opens in the system browser, a plain click follows the
                // setting (the Browser tab or the system browser).
                self.open_link(&request.url, request.ctrl_key || request.meta_key, tx);
                self.html_dialog_reply(generation, &request);
            }
            DialogEvent::Image(request) => self.html_dialog_image(request, tx),
            DialogEvent::Key(key) => {
                let rules = self.client.keybindings().rules.clone();
                let context = self.key_context(tx);
                match page_key(&rules, &key, &context) {
                    Some(PageKey::Close) => self.close_html_dialog(),
                    Some(PageKey::Command(command)) => {
                        self.run_command(&command, tx);
                    }
                    None => {}
                }
            }
        }
    }

    /// Reads what the page posted. A height is taken at once; links, images and keys wait for
    /// the check that someone is using the page.
    fn html_dialog_message(&mut self, generation: u64, text: &str) {
        let Some(message) = read_ipc(text) else {
            return;
        };
        let Some(dialog) = self.html_dialog.as_mut() else {
            return;
        };
        let event = match message {
            PageMessage::Height(height) => {
                dialog.content_height = Some(height);
                return;
            }
            PageMessage::Link(request) => DialogEvent::Link(request),
            PageMessage::OpenImage(request) => DialogEvent::Image(request),
            PageMessage::Key(key) => {
                // Escape is not a user activation in the browser's eyes.
                if key.key.eq_ignore_ascii_case("escape") {
                    self.send_dialog(generation, DialogEvent::Key(key));
                    return;
                }
                DialogEvent::Key(key)
            }
        };
        let Some(link) = dialog.link.clone() else {
            return;
        };
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        self.spawn(async move {
            if user_is_active(&link).await {
                let event = Incoming::HtmlDialog { generation, event };
                if sender.send(event).is_ok() {
                    wake();
                }
            }
        });
    }

    /// T3 answers an open-link request so the page knows it was handled.
    fn html_dialog_reply(&self, generation: u64, request: &LinkRequest) {
        let Some(view) = self.html_dialog_view(generation) else {
            return;
        };
        let reply = json!({"jsonrpc": "2.0", "id": request.id, "result": {}});
        view.evaluate(&deliver_script(&reply));
    }

    /// Opens a page image in Ochre's image viewer. Inline images are saved for it; an image at
    /// a web address opens through the link rules, as the viewer reads files only.
    fn html_dialog_image(&mut self, request: ImageRequest, tx: &mut Tx) {
        let clicked = &request.images[request.index.min(request.images.len() - 1)];
        if data_image(&clicked.src).is_none() {
            self.open_link(&clicked.src, false, tx);
            return;
        }
        let dir = self.platform.data_dir().join("attachments");
        let _ = self.platform.create_dir_all(&dir);
        let mut gallery: Vec<(String, String)> = Vec::new();
        let mut shown = 0;
        let mut files: Vec<PathBuf> = Vec::new();
        for (position, image) in request.images.iter().enumerate() {
            let Some((bytes, extension)) = data_image(&image.src) else {
                continue;
            };
            let mut hasher = DefaultHasher::new();
            image.src.hash(&mut hasher);
            // The host serves the files of its attachments folder by their plain name.
            let name = format!("html-image-{:016x}.{extension}", hasher.finish());
            let path = dir.join(&name);
            if self.platform.write(&path, &bytes).is_err() {
                continue;
            }
            if position == request.index {
                shown = gallery.len();
            }
            files.push(path);
            gallery.push((name, image.name.clone()));
        }
        if gallery.is_empty() {
            return;
        }
        if let Some(dialog) = self.html_dialog.as_mut() {
            dialog.images.extend(files);
        }
        self.open_lightbox(gallery, shown, tx);
    }

    /// Image files an earlier dialog left for a viewer that was still open.
    pub(crate) fn html_images_sweep(&mut self) {
        if self.lightbox.is_none() {
            for file in self.html_stale_images.drain(..) {
                let _ = self.platform.remove_file(&file);
            }
        }
    }
}

// ---- view -------------------------------------------------------------------------------------

fn round_button(
    key: &'static str,
    label: String,
    icon: &'static rune::Icon,
    enabled: bool,
    kit: &Kit,
    on: impl Fn(&mut AppState) + 'static,
) -> El {
    let _ = kit;
    let button = el()
        .key(key)
        .role("button")
        .label(label.clone())
        .help(label)
        .size(28.0, 28.0)
        .center()
        .radius(14.0)
        .fill(Color::WHITE.alpha(if enabled { 0.12 } else { 0.05 }))
        .child(glyph(
            icon,
            14.0,
            Color::WHITE.alpha(if enabled { 0.9 } else { 0.35 }),
        ));
    if enabled {
        button.hover(Color::WHITE.alpha(0.22)).on_press(on)
    } else {
        button
    }
}

/// The dialog: a dismiss layer, then the card with its close button above and the title and
/// zoom controls below. The page area inside the card is the view's rect.
pub(crate) fn dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(dialog) = &state.html_dialog else {
        return;
    };
    let window = state.browser.window_size();
    let title = dialog.reference.title.clone();
    let l = layout(
        window,
        &dialog.reference,
        dialog.zoom,
        dialog.content_height,
    );
    let zoom = dialog.zoom;
    dialog.placed.set(true);
    let close_row = row()
        .w_full()
        .h(40.0)
        .items_end()
        .child(el().grow(1.0))
        .child(round_button(
            "html-dialog-close",
            t!("Close"),
            &icons::CLOSE,
            true,
            kit,
            |state: &mut AppState| state.close_html_dialog(),
        ));
    let area = match dialog.load {
        Load::Failed => col().w(l.width).h(l.height).center().child(
            text(t!("Unable to load {title}", title = title.as_str()))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        ),
        _ => el().w(l.width).h(l.height).children(
            dialog
                .painted
                .as_ref()
                .filter(|_| dialog.load == Load::Ready)
                .map(|p| p.filling::<AppState>([l.width, l.height])),
        ),
    }
    .key("html-dialog-page")
    .on_layout_tx(|state: &mut AppState, rect, tx: &mut Tx| {
        state.html_dialog_placed(rect, tx.scale());
        tx.live_only();
    });
    let card = col()
        .w(l.card_width)
        .padding(CARD_PADDING)
        .radius(8.0)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .child(area);
    let footer = row()
        .w_full()
        .h(36.0)
        .gap(12.0)
        .center()
        .child(
            text(title.clone())
                .font(kit.ty.small)
                .color(Color::WHITE.alpha(0.8))
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(round_button(
                    "html-dialog-zoom-out",
                    t!("Zoom out"),
                    &icons::MINUS,
                    zoom > ZOOM_MIN,
                    kit,
                    move |state: &mut AppState| state.html_dialog_zoom(zoom_out(zoom)),
                ))
                .child(
                    el().key("html-dialog-zoom-reset")
                        .role("button")
                        .label(t!("Reset zoom"))
                        .help(t!("Reset zoom"))
                        .h(28.0)
                        .px(10.0)
                        .center()
                        .radius(14.0)
                        .fill(Color::WHITE.alpha(0.12))
                        .hover(Color::WHITE.alpha(0.22))
                        .on_press(|state: &mut AppState| state.html_dialog_zoom(100))
                        .child(
                            text(format!("{zoom}%"))
                                .font(kit.ty.small)
                                .color(Color::WHITE.alpha(0.9)),
                        ),
                )
                .child(round_button(
                    "html-dialog-zoom-in",
                    t!("Zoom in"),
                    &icons::PLUS,
                    zoom < ZOOM_MAX,
                    kit,
                    move |state: &mut AppState| state.html_dialog_zoom(zoom_in(zoom)),
                )),
        );
    let total = 40.0 + l.height + CARD_PADDING * 2.0 + 2.0 + 36.0;
    let x = ((window[0] - l.card_width) / 2.0).max(0.0);
    let y = ((window[1] - total) / 2.0).max(0.0);
    overlays.push(
        el().key("html-dialog-dismiss")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(kit.c.scrim)
            .on_press(|state: &mut AppState| state.close_html_dialog())
            .a11y_hidden(),
    );
    overlays.push(
        col()
            .key("html-dialog")
            .role("dialog")
            .label(t!("Expanded {title} preview", title = title.as_str()))
            .focusable(true)
            .absolute(x, y)
            .w(l.card_width)
            .on_key(|state: &mut AppState, event, _| {
                if event.key == Key::Escape {
                    state.close_html_dialog();
                    return true;
                }
                false
            })
            .child(close_row)
            .child(card)
            .child(footer),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ochre_wire::keybindings::{Rule, compile};

    fn reference(height: u32) -> Reference {
        Reference {
            attachment_id: "t-1-html".into(),
            title: "Chart".into(),
            height,
            heights: None,
        }
    }

    #[test]
    fn zoom_goes_in_quarters_between_half_and_double() {
        let mut up = vec![100];
        while *up.last().unwrap_or(&0) < ZOOM_MAX {
            up.push(zoom_in(*up.last().unwrap_or(&0)));
        }
        assert_eq!(up, [100, 125, 150, 175, 200]);
        assert_eq!(zoom_in(200), 200);
        let mut down = vec![100];
        while *down.last().unwrap_or(&100) > ZOOM_MIN {
            down.push(zoom_out(*down.last().unwrap_or(&100)));
        }
        assert_eq!(down, [100, 75, 50]);
        assert_eq!(zoom_out(50), 50);
    }

    #[test]
    fn the_card_is_92_percent_of_the_window_to_1176_and_the_page_fills_it() {
        let wide = layout([2000.0, 1000.0], &reference(600), 100, None);
        assert_eq!(wide.card_width, 1176.0);
        assert_eq!(wide.width, 1144.0);
        let narrow = layout([800.0, 1000.0], &reference(600), 100, None);
        assert_eq!(narrow.card_width, 736.0);
        assert_eq!(narrow.width, 704.0);
    }

    #[test]
    fn zoom_reflows_the_page_and_the_card_is_capped_in_height() {
        // A 400px page at 200% is 800px tall on screen; the card allows min(86%, h - 160).
        let tall = layout([1400.0, 900.0], &reference(400), 200, Some(400.0));
        assert_eq!(tall.height, 740.0 - 32.0);
        // At 50% the page is half as tall.
        let small = layout([1400.0, 900.0], &reference(400), 50, Some(400.0));
        assert_eq!(small.height, 200.0);
        // The page reflowing wider at 50% can be shorter than the agent measured.
        let measured = Reference {
            heights: Some(vec![(728, 500), (1144, 300)]),
            ..reference(600)
        };
        let reflowed = layout([2000.0, 2000.0], &measured, 50, None);
        let plain = layout([2000.0, 2000.0], &measured, 100, None);
        assert!(reflowed.height < plain.height);
    }

    fn rules(list: &[(&str, &str)]) -> Vec<Resolved> {
        list.iter()
            .filter_map(|(key, command)| {
                compile(&Rule {
                    key: (*key).into(),
                    command: (*command).into(),
                    when: None,
                })
            })
            .collect()
    }

    fn pressed(key: &str, code: &str, ctrl: bool) -> KeyDown {
        KeyDown {
            key: key.into(),
            code: code.into(),
            meta_key: false,
            ctrl_key: ctrl,
            shift_key: false,
            alt_key: false,
            repeat: false,
        }
    }

    #[test]
    fn the_page_may_hand_back_only_t3s_commands_and_escape() {
        let bound = rules(&[
            ("mod+k", "commandPalette.toggle"),
            ("mod+b", "sidebar.toggle"),
            ("mod+1", "thread.jump.1"),
            ("mod+s", "composer.stash"),
            ("mod+d", "diff.toggle"),
            ("f6", "workspace.focusNext"),
        ]);
        let message = shortcuts_message(&bound);
        assert_eq!(message["method"], SHORTCUTS_METHOD);
        let allowed = message["params"]["shortcuts"].as_array().expect("list");
        let keys: Vec<&str> = allowed.iter().filter_map(|s| s["key"].as_str()).collect();
        assert_eq!(keys, ["k", "b", "1", "escape"]);
        assert!(allowed[0]["ctrlKey"] == true && allowed[0]["metaKey"] == false);
        let blocked = message["params"]["blocked"].as_array().expect("list");
        let keys: Vec<&str> = blocked.iter().filter_map(|s| s["key"].as_str()).collect();
        assert_eq!(keys, ["s", "d", "f6"]);
    }

    #[test]
    fn a_forwarded_key_runs_only_an_allowed_command_and_escape_closes() {
        let bound = rules(&[
            ("mod+k", "commandPalette.toggle"),
            ("mod+s", "composer.stash"),
            ("mod+1", "thread.jump.1"),
        ]);
        let always = |_: &str| true;
        assert_eq!(
            page_key(&bound, &pressed("k", "KeyK", true), &always),
            Some(PageKey::Command("commandPalette.toggle".into()))
        );
        assert_eq!(
            page_key(&bound, &pressed("1", "Digit1", true), &always),
            Some(PageKey::Command("thread.jump.1".into()))
        );
        // A chord for another command, or none, or a forged pair, is dropped.
        assert_eq!(page_key(&bound, &pressed("s", "KeyS", true), &always), None);
        assert_eq!(
            page_key(&bound, &pressed("k", "KeyK", false), &always),
            None
        );
        assert_eq!(page_key(&bound, &pressed("x", "KeyX", true), &always), None);
        assert_eq!(
            page_key(&bound, &pressed("Escape", "Escape", false), &always),
            Some(PageKey::Close)
        );
        assert_eq!(
            page_key(&bound, &pressed("Escape", "Escape", true), &always),
            None
        );
    }

    #[test]
    fn inline_images_become_files_for_the_viewer_and_others_do_not() {
        let (png, extension) = data_image("data:image/png;base64,AAEC").expect("png");
        assert_eq!((png, extension), (vec![0, 1, 2], "png"));
        let (svg, extension) = data_image("data:image/svg+xml,%3Csvg%3E%3C/svg%3E").expect("svg");
        assert_eq!(
            (svg.as_slice(), extension),
            (b"<svg></svg>".as_slice(), "svg")
        );
        assert!(data_image("data:text/html;base64,AAEC").is_none());
        assert!(data_image("https://example.com/a.png").is_none());
        assert!(data_image("data:image/png;base64,").is_none());
        assert!(data_image("data:image/png;base64,***").is_none());
    }

    #[test]
    fn full_screen_makes_one_sandboxed_view_that_steps_aside_for_overlays_above_the_dialog() {
        let mut state = crate::browser_ui::tests::state();
        state.open_html_dialog(reference(300), None);
        let fake = state.browser.fake.clone().expect("fake factory");
        let view = fake.view(0).expect("a view");
        assert!(
            view.sandbox.is_some() && view.incognito,
            "the capture view's sandbox"
        );
        state.html_dialog_zoom(150);
        assert!(view.calls().contains(&"zoom 1.5".to_owned()));
        state.html_dialog_zoom(900);
        assert!(view.calls().contains(&"zoom 2".to_owned()), "held to 200%");
        // The page area tells the view where it is; the view shows while nothing is above.
        state.html_dialog_placed([100.0, 80.0, 700.0, 400.0], 1.0);
        assert_eq!(view.bounds.get().width, 700.0);
        let dialog = state.html_dialog.as_mut().expect("open");
        dialog.load = Load::Ready;
        let frame = |state: &AppState, above: bool| {
            state.browser.begin_frame([1400.0, 900.0]);
            let mut roots = vec![rune::el()];
            state.browser.track(&mut roots, 0, "html-dialog", true);
            if above {
                let mut more = vec![rune::el()];
                state
                    .browser
                    .track(&mut more, 0, "crate::palette::overlay", true);
            }
            if let Some(dialog) = &state.html_dialog {
                dialog.placed.set(true);
            }
            state.html_dialog_sync_visibility();
        };
        frame(&state, false);
        assert!(view.visible.get());
        frame(&state, true);
        assert!(
            !view.visible.get(),
            "an overlay above the dialog covers the page"
        );
        // The dialog not built in a frame hides the view.
        frame(&state, false);
        state.html_dialog_sync_visibility();
        assert!(!view.visible.get());
        state.close_html_dialog();
        assert!(state.html_dialog.is_none());
    }
}
