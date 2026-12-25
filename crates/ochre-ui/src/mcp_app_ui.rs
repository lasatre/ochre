//! T3's MCP Apps in the window: the timeline row (a picture of the app, `html_row.rs` draws it),
//! and the dialog where the app runs live.
//!
//! T3 keeps each app in an iframe in the timeline. A live child web view cannot be clipped by a
//! scrolling list (see `html_row.rs`), so the row is a picture the capture view made after
//! running the app's protocol once (`Ochre::mcp_app_snapshot`), and the app is live in one
//! dialog at a time. The dialog is a web view of its own, sandboxed like the capture view, with
//! the host protocol served by `ochre_page::mcp_app::driver`: this module is the person's side
//! of it (what to ask, where a link goes, what full screen means).

use std::cell::Cell;
use std::sync::Arc;

use crate::dialog::Dialog;
use ochre_client::Client;
use ochre_core::{Item, ItemId, ItemKind, ThreadId};
use ochre_i18n::{jsx, t};
use ochre_page::html_render::capture::{Capturer, user_is_active};
use ochre_page::link::{BoxFut, PageLink};
use ochre_page::mcp_app::driver::{
    AppBackend, AppRun, Command, Facts, Frame, Interaction, arguments_of, drive,
};
use ochre_wire::html_render::Reference as HtmlReference;
use ochre_wire::mcp_app::ToolInfo;
use ochre_wire::mcp_app::{
    DEFAULT_HEIGHT, DisplayMode, MAX_HEIGHT, MIN_HEIGHT, Reference, app_from_tool_call,
};
use rune::{Color, El, Key, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Kit};
use serde_json::{Map, Value};
use tokio::sync::{mpsc, oneshot};

use crate::app::{AppState, Incoming};
use crate::html_capture::{CaptureLink, Target, relay_events};
use crate::icons;
use crate::page_surface::Painted;
use crate::view::glyph;

/// What an app's requests ask of its thread's session: the host's methods.
struct HostBackend(Client);

impl AppBackend for HostBackend {
    fn tool_info(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        name: &str,
    ) -> BoxFut<'_, Result<ToolInfo, String>> {
        let params = ochre_wire::mcp_app::ToolInfoParams {
            thread: thread.clone(),
            item_id: item.clone(),
            name: name.to_owned(),
        };
        Box::pin(async move {
            self.0
                .call::<ochre_wire::method::McpAppToolInfoRead>(params)
                .await
                .map_err(|e| e.message())
        })
    }

    fn call_tool(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        name: &str,
        arguments: &Map<String, Value>,
    ) -> BoxFut<'_, Result<Value, String>> {
        let params = ochre_wire::mcp_app::CallToolParams {
            thread: thread.clone(),
            item_id: item.clone(),
            name: name.to_owned(),
            arguments: arguments.clone(),
        };
        Box::pin(async move {
            self.0
                .call::<ochre_wire::method::McpAppCallTool>(params)
                .await
                .map(|answer| answer.result)
                .map_err(|e| e.message())
        })
    }

    fn read_resource(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        uri: &str,
    ) -> BoxFut<'_, Result<Value, String>> {
        let params = ochre_wire::mcp_app::ReadResourceParams {
            thread: thread.clone(),
            item_id: item.clone(),
            uri: uri.to_owned(),
        };
        Box::pin(async move {
            self.0
                .call::<ochre_wire::method::McpAppReadResource>(params)
                .await
                .map(|answer| answer.result)
                .map_err(|e| e.message())
        })
    }

    fn update_model_context(
        &self,
        thread: &ThreadId,
        item: &ItemId,
        content: Option<&[Value]>,
        structured: Option<&Map<String, Value>>,
    ) -> BoxFut<'_, Result<(), String>> {
        let params = ochre_wire::mcp_app::ModelContextParams {
            thread: thread.clone(),
            item_id: item.clone(),
            content: content.map(<[Value]>::to_vec),
            structured: structured.cloned(),
        };
        Box::pin(async move {
            self.0
                .call::<ochre_wire::method::McpAppModelContext>(params)
                .await
                .map(|_| ())
                .map_err(|e| e.message())
        })
    }
}

/// A load that has not finished by then is given up.
const LOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
/// T3's `w-[min(92vw,1176px)]` for the dialog's card, as an HTML reply's.
const CARD_MAX_WIDTH: f32 = 1176.0;
const CARD_PADDING: f32 = 16.0;
/// The header of a full screen app (T3's `h-10`).
const HEADER_HEIGHT: f32 = 40.0;

/// An app on the timeline: whose call it is and who made it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AppRow {
    pub(crate) thread: ThreadId,
    pub(crate) item: ItemId,
    pub(crate) app: Reference,
}

/// The app a finished tool call carries (T3's `mcpAppFromToolItem`), as the row that shows it:
/// the picture's `Reference` (the app has no title of its own, so the server names it) and the
/// app.
pub(crate) fn row_of(item: &Item) -> Option<(HtmlReference, AppRow)> {
    let ItemKind::ToolCall {
        name,
        output: Some(output),
        is_error: false,
        ..
    } = &item.kind
    else {
        return None;
    };
    let (app, _) = app_from_tool_call(name, Some(output))?;
    let reference = HtmlReference {
        attachment_id: app.attachment_id.clone(),
        title: app.server.clone(),
        height: DEFAULT_HEIGHT,
        heights: None,
    };
    Some((
        reference,
        AppRow {
            thread: item.thread_id.clone(),
            item: item.id.clone(),
            app,
        },
    ))
}

// ---- the person's side of a request ---------------------------------------------------------

/// What the app's host needs the window for.
pub(crate) enum AppEvent {
    Ready,
    /// The app reported its size.
    Size(Option<f64>),
    /// The app asks to be closed.
    TeardownRequested,
    /// The page tried to go elsewhere and was stopped.
    LeftPage,
    /// The page loaded, or could not.
    Loaded(Result<(), String>),
    Confirm(Confirm, oneshot::Sender<bool>),
    OpenLink(String, oneshot::Sender<()>),
    SendMessage(String, oneshot::Sender<Result<(), String>>),
    /// A display mode was asked for; `active` says someone is using the app.
    DisplayMode {
        mode: DisplayMode,
        active: bool,
        reply: oneshot::Sender<DisplayMode>,
    },
    Save {
        name: String,
        bytes: Vec<u8>,
        reply: oneshot::Sender<Result<(), String>>,
    },
}

/// A question for the person: T3 asks them in its confirm dialog, the question as the title.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Confirm {
    pub(crate) question: String,
    pub(crate) detail: String,
}

struct Window {
    generation: u64,
    sender: std::sync::mpsc::Sender<Incoming>,
    wake: rune::Waker,
    link: Arc<dyn PageLink>,
}

impl Window {
    fn tell(&self, event: AppEvent) {
        let event = Incoming::McpApp {
            generation: self.generation,
            event,
        };
        if self.sender.send(event).is_ok() {
            (self.wake)();
        }
    }

    fn ask<T: Send + 'static>(
        &self,
        make: impl FnOnce(oneshot::Sender<T>) -> AppEvent,
        closed: T,
    ) -> BoxFut<'_, T> {
        let (reply, answer) = oneshot::channel();
        self.tell(make(reply));
        Box::pin(async move { answer.await.unwrap_or(closed) })
    }
}

impl Interaction for Window {
    fn confirm_tool(&self, server: &str, tool: &str, arguments: &str) -> BoxFut<'_, Option<bool>> {
        let confirm = Confirm {
            question: t!(
                "Allow {server} to run {tool}?",
                server = server,
                tool = tool
            ),
            detail: arguments.to_owned(),
        };
        let asked = self.ask(|reply| AppEvent::Confirm(confirm, reply), false);
        Box::pin(async move { Some(asked.await) })
    }

    fn confirm_message(&self, server: &str, text: &str) -> BoxFut<'_, Option<bool>> {
        let confirm = Confirm {
            question: t!("Send this message from {server}?", server = server),
            detail: text.to_owned(),
        };
        let asked = self.ask(|reply| AppEvent::Confirm(confirm, reply), false);
        Box::pin(async move { Some(asked.await) })
    }

    fn confirm_save(&self, server: &str, names: &str) -> BoxFut<'_, Option<bool>> {
        let confirm = Confirm {
            question: t!(
                "Save {names} from {server}?",
                names = names,
                server = server
            ),
            detail: String::new(),
        };
        let asked = self.ask(|reply| AppEvent::Confirm(confirm, reply), false);
        Box::pin(async move { Some(asked.await) })
    }

    fn open_link(&self, url: &str) -> BoxFut<'_, Result<(), String>> {
        let url = url.to_owned();
        Box::pin(async move {
            // T3: a link opens only from a click in the app.
            if !user_is_active(&self.link).await {
                return Err("Links open only from a click in the app.".to_owned());
            }
            self.ask(|reply| AppEvent::OpenLink(url, reply), ()).await;
            Ok(())
        })
    }

    fn send_message(&self, text: &str) -> BoxFut<'_, Result<(), String>> {
        let text = text.to_owned();
        self.ask(
            |reply| AppEvent::SendMessage(text, reply),
            Err("Ochre's window is closed.".to_owned()),
        )
    }

    fn request_display_mode(&self, mode: DisplayMode) -> BoxFut<'_, DisplayMode> {
        Box::pin(async move {
            let active = mode != DisplayMode::Fullscreen || user_is_active(&self.link).await;
            self.ask(
                |reply| AppEvent::DisplayMode {
                    mode,
                    active,
                    reply,
                },
                DisplayMode::Inline,
            )
            .await
        })
    }

    fn save_file(&self, name: &str, _: &str, bytes: Vec<u8>) -> BoxFut<'_, Result<(), String>> {
        let name = name.to_owned();
        self.ask(
            |reply| AppEvent::Save { name, bytes, reply },
            Err("Ochre's window is closed.".to_owned()),
        )
    }

    fn ready(&self) {
        self.tell(AppEvent::Ready);
    }

    fn size_changed(&self, _: Option<f64>, height: Option<f64>) {
        self.tell(AppEvent::Size(height));
    }

    fn request_teardown(&self) {
        self.tell(AppEvent::TeardownRequested);
    }
}

// ---- the dialog -----------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Load {
    Loading,
    Ready,
    Failed,
}

pub(crate) struct McpAppDialog {
    generation: u64,
    row: AppRow,
    mode: DisplayMode,
    /// The height the app said it needs.
    content_height: Option<f64>,
    load: Load,
    left_page: bool,
    view: Option<std::rc::Rc<dyn ochre_webview::View>>,
    /// Its picture, for a page without a window of its own.
    pub(crate) painted: Option<std::rc::Rc<Painted>>,
    /// Tells the driver the window changed or the app should close.
    commands: Option<mpsc::UnboundedSender<Command>>,
    /// Ends the task that serves the app, which asks it to wrap up first.
    stop: Option<oneshot::Sender<()>>,
    /// What the app was last told, to tell it again only when it changed.
    told: Option<(u64, DisplayMode, i32, i32)>,
    rect: Option<([f32; 4], f32)>,
    placed: Cell<bool>,
    visible: Cell<bool>,
}

/// Confirmations the app is waiting on, the first shown.
pub(crate) struct Waiting {
    confirm: Confirm,
    reply: Option<oneshot::Sender<bool>>,
}

struct Layout {
    /// Where the dialog's top left is, and its size.
    card: [f32; 4],
    /// The page area, which is the view's rect.
    area: [f32; 4],
}

fn layout(window: [f32; 2], dialog: &McpAppDialog) -> Layout {
    if dialog.mode == DisplayMode::Fullscreen {
        return Layout {
            card: [0.0, 0.0, window[0], window[1]],
            area: [
                0.0,
                HEADER_HEIGHT + 1.0,
                window[0],
                (window[1] - HEADER_HEIGHT - 1.0).max(1.0),
            ],
        };
    }
    let card_width = (window[0] * 0.92).min(CARD_MAX_WIDTH);
    let width = (card_width - CARD_PADDING * 2.0).max(1.0);
    let wanted = dialog
        .content_height
        .map_or(f64::from(DEFAULT_HEIGHT), |h| {
            h.clamp(f64::from(MIN_HEIGHT), f64::from(MAX_HEIGHT))
        }) as f32;
    let tallest = ((window[1] * 0.86).min(window[1] - 160.0) - CARD_PADDING * 2.0).max(80.0);
    let height = wanted.min(tallest).max(1.0);
    // The close button above the card.
    let total = 40.0 + height + CARD_PADDING * 2.0 + 2.0;
    let x = ((window[0] - card_width) / 2.0).max(0.0);
    let y = ((window[1] - total) / 2.0).max(0.0);
    Layout {
        card: [x, y, card_width, total],
        area: [
            x + 1.0 + CARD_PADDING,
            y + 40.0 + 1.0 + CARD_PADDING,
            width,
            height,
        ],
    }
}

fn frame_key(frame: &Frame) -> (u64, DisplayMode, i32, i32) {
    (
        crate::html_dialog::theme_key(&frame.theme),
        frame.mode,
        frame.width.round() as i32,
        frame.height.unwrap_or(0.0).round() as i32,
    )
}

impl AppState {
    pub(crate) fn mcp_dialog_view(&self, generation: u64) -> Option<&dyn ochre_webview::View> {
        self.mcp_dialog
            .as_ref()
            .filter(|d| d.generation == generation)
            .and_then(|d| d.view.as_deref())
    }

    /// Opens an app live: the card of an expanded reply, with the app running in it.
    pub(crate) fn open_mcp_app_dialog(&mut self, row: AppRow, tx: Option<&mut Tx>) {
        self.close_html_dialog();
        self.close_mcp_dialog();
        self.mcp_dialog_generation += 1;
        let generation = self.mcp_dialog_generation;
        let mut dialog = McpAppDialog {
            generation,
            row,
            mode: DisplayMode::Inline,
            content_height: None,
            load: Load::Loading,
            left_page: false,
            view: None,
            painted: None,
            commands: None,
            stop: None,
            told: None,
            rect: None,
            placed: Cell::new(false),
            visible: Cell::new(false),
        };
        if let Err(reason) = self.start_app_view(&mut dialog) {
            eprintln!("the app could not be opened: {reason}");
            dialog.load = Load::Failed;
        }
        self.mcp_dialog = Some(Box::new(dialog));
        if let Some(tx) = tx {
            tx.focus_when_shown("mcp-app-dialog", true);
        }
    }

    fn start_app_view(&mut self, dialog: &mut McpAppDialog) -> Result<(), String> {
        let generation = dialog.generation;
        let attachment_id = dialog.row.app.attachment_id.clone();
        let proxy_port = self.html_proxy_port()?;
        let spec = ochre_webview::ViewSpec {
            tab_id: "mcp-app-dialog".to_owned(),
            zoom: 1.0,
            data_dir: Some(self.platform.data_dir().join("browser").join("capture")),
            incognito: true,
            sandbox: Some(ochre_webview::Sandbox {
                proxy_port,
                origin: ochre_page::html_render::capture::PAGE_ORIGIN.to_owned(),
            }),
            ..ochre_webview::ViewSpec::default()
        };
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let sink: ochre_webview::EventSink = std::rc::Rc::new(move |event| {
            if let ochre_webview::ViewEvent::Painted(asks) = event
                && sender.send(Incoming::McpAppPage(generation, asks)).is_ok()
            {
                wake();
            }
        });
        let view = match self.browser_factory() {
            Some(factory) => factory.create(spec, sink)?,
            None => return Err("The browser is not available in this build.".to_owned()),
        };
        let events = relay_events(view.as_ref());
        let link: Arc<dyn PageLink> = Arc::new(CaptureLink {
            sender: self.sender.clone(),
            wake: self.wake.clone(),
            events,
            target: Target::App(generation),
        });
        let theme =
            crate::theme::html_theme(&self.settings.appearance, self.system_dark.get(), None);
        let layout = layout(self.browser.window_size(), dialog);
        let first = Frame {
            theme: theme.clone(),
            mode: DisplayMode::Inline,
            width: f64::from(layout.area[2]),
            height: None,
        };
        dialog.told = Some(frame_key(&first));
        let window = Arc::new(Window {
            generation,
            sender: self.sender.clone(),
            wake: self.wake.clone(),
            link: link.clone(),
        });
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (stop, stopped) = oneshot::channel::<()>();
        let (backend, run_thread, run_item, reference) = (
            Arc::new(HostBackend(self.client.clone())),
            dialog.row.thread.clone(),
            dialog.row.item.clone(),
            dialog.row.app.clone(),
        );
        let (client, thread, item) = (
            self.client.clone(),
            dialog.row.thread.clone(),
            dialog.row.item.clone(),
        );
        let tool_name = dialog.row.app.tool.clone();
        let fragment = format!(
            "#{}={}",
            ochre_wire::mcp_app::csp::COLOR_SCHEME_KEY,
            theme.appearance()
        );
        self.spawn(async move {
            let opened = async {
                let call = client
                    .call::<ochre_wire::method::McpAppCallRead>(ochre_wire::mcp_app::ItemParams {
                        item_id: item.clone(),
                    })
                    .await
                    .map_err(|e| e.message())?
                    .ok_or("this tool call has no app")?;
                let html = client
                    .call::<ochre_wire::method::HtmlDocument>(ochre_wire::mcp_app::DocumentParams {
                        attachment_id,
                    })
                    .await
                    .map_err(|_| "the app's document is missing".to_owned())?
                    .html;
                let capturer = Arc::new(Capturer::open(link).await?);
                let messages = capturer.install_app_bridge().await?;
                tokio::time::timeout(
                    LOAD_TIMEOUT,
                    capturer.show(Arc::new(html), theme.dark, &fragment),
                )
                .await
                .map_err(|_| "the app did not finish loading".to_owned())??;
                let tool = client
                    .call::<ochre_wire::method::McpAppToolInfoRead>(
                        ochre_wire::mcp_app::ToolInfoParams {
                            thread,
                            item_id: item,
                            name: tool_name,
                        },
                    )
                    .await
                    .ok()
                    .and_then(|info| info.tool);
                let facts = Facts::read(&capturer, tool).await;
                Ok::<_, String>((capturer, messages, facts, call))
            }
            .await;
            match opened {
                Ok((capturer, messages, facts, call)) => {
                    let run = AppRun {
                        backend,
                        thread: run_thread,
                        item: run_item,
                        reference,
                        arguments: arguments_of(&call.input),
                        result: call.result,
                    };
                    window.tell(AppEvent::Loaded(Ok(())));
                    let blocked = capturer.navigation_blocked();
                    let mut served = tokio::spawn(drive(
                        capturer.clone(),
                        messages,
                        command_rx,
                        run,
                        window.clone(),
                        facts,
                        first,
                    ));
                    tokio::select! {
                        _ = &mut served => {}
                        () = blocked => {
                            window.tell(AppEvent::LeftPage);
                            served.abort();
                        }
                        _ = stopped => {
                            // Asks the app to wrap up; the driver ends when it answers or after
                            // a short wait.
                            let _ = served.await;
                        }
                    }
                    if let Some(capturer) = Arc::into_inner(capturer) {
                        capturer.close().await;
                    }
                }
                Err(reason) => window.tell(AppEvent::Loaded(Err(reason))),
            }
        });
        let view: std::rc::Rc<dyn ochre_webview::View> = view.into();
        dialog.painted = Painted::new(&view, "mcp", Vec::new(), self.wake.clone());
        dialog.view = Some(view);
        dialog.commands = Some(commands);
        dialog.stop = Some(stop);
        Ok(())
    }

    /// Closes the dialog. The app is asked to wrap up first; its view goes with the dialog.
    pub(crate) fn close_mcp_dialog(&mut self) {
        let Some(mut dialog) = self.mcp_dialog.take() else {
            return;
        };
        self.app_waiting.clear();
        if let Some(commands) = dialog.commands.take() {
            let _ = commands.send(Command::Teardown);
        }
        drop(dialog.stop.take());
        if let Some(view) = &dialog.view {
            view.set_visible(false);
            view.focus_parent();
        }
    }

    /// Where the page area is: the view goes there.
    fn mcp_dialog_placed(&mut self, rect: [f32; 4], scale: f32) {
        let Some(dialog) = self.mcp_dialog.as_mut() else {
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
    pub(crate) fn mcp_dialog_sync_visibility(&self) {
        let Some(dialog) = &self.mcp_dialog else {
            return;
        };
        let placed = dialog.placed.replace(false);
        let rect = dialog.rect.map(|(r, _)| r);
        let want = placed
            && dialog.load == Load::Ready
            && !dialog.left_page
            && self.app_waiting.is_empty()
            && rect.is_some_and(|r| {
                dialog.painted.is_some() || !self.browser.overlays_above("mcp-app-dialog", r)
            });
        if want != dialog.visible.get() {
            dialog.visible.set(want);
            if let Some(view) = &dialog.view {
                view.set_visible(want);
            }
        }
    }

    /// Follows the theme, the window size and the open thread; called every frame.
    pub(crate) fn mcp_dialog_tick(&mut self) -> bool {
        let Some(dialog) = &self.mcp_dialog else {
            return false;
        };
        if Some(&dialog.row.thread) != self.selected.as_ref() {
            self.close_mcp_dialog();
            return true;
        }
        if dialog.load != Load::Ready {
            return false;
        }
        let theme =
            crate::theme::html_theme(&self.settings.appearance, self.system_dark.get(), None);
        let l = layout(self.browser.window_size(), dialog);
        let frame = Frame {
            theme,
            mode: dialog.mode,
            width: f64::from(l.area[2]),
            height: (dialog.mode == DisplayMode::Fullscreen).then_some(f64::from(l.area[3])),
        };
        let key = frame_key(&frame);
        let Some(dialog) = self.mcp_dialog.as_mut() else {
            return false;
        };
        if dialog.told != Some(key) {
            dialog.told = Some(key);
            if let Some(commands) = &dialog.commands {
                let _ = commands.send(Command::Frame(frame));
            }
        }
        false
    }

    /// What the app's page asked of the window.
    pub(crate) fn mcp_page_asked(
        &mut self,
        generation: u64,
        asks: ochre_webview::PageAsks,
        tx: &mut Tx,
    ) {
        let dialog = self
            .mcp_dialog
            .as_ref()
            .filter(|d| d.generation == generation);
        if let Some(painted) = dialog.and_then(|d| d.painted.clone()) {
            painted.asked(self, asks, true, tx);
        }
    }

    pub(crate) fn mcp_app_event(&mut self, generation: u64, event: AppEvent, tx: Option<&mut Tx>) {
        let Some(dialog) = self.mcp_dialog.as_mut() else {
            // The dialog is gone: nothing to ask, nobody to answer to.
            if let AppEvent::Confirm(_, reply) = event {
                let _ = reply.send(false);
            }
            return;
        };
        if dialog.generation != generation {
            if let AppEvent::Confirm(_, reply) = event {
                let _ = reply.send(false);
            }
            return;
        }
        match event {
            AppEvent::Loaded(Ok(())) => dialog.load = Load::Ready,
            AppEvent::Loaded(Err(reason)) => {
                eprintln!("the app could not be shown: {reason}");
                dialog.load = Load::Failed;
            }
            AppEvent::Ready => {}
            AppEvent::Size(height) => {
                if dialog.mode != DisplayMode::Fullscreen {
                    dialog.content_height = height.filter(|h| h.is_finite());
                }
            }
            AppEvent::LeftPage => dialog.left_page = true,
            AppEvent::TeardownRequested => {
                // T3: a full screen app comes back inline; an inline one is closed and the row
                // offers to show it again.
                if dialog.mode == DisplayMode::Fullscreen {
                    dialog.mode = DisplayMode::Inline;
                } else {
                    let id = dialog.row.app.attachment_id.clone();
                    self.close_mcp_dialog();
                    self.html_rows.close_app(&id);
                }
            }
            AppEvent::Confirm(confirm, reply) => {
                // T3 returns the app inline so the question stays visible above it.
                dialog.mode = DisplayMode::Inline;
                self.app_waiting.push(Waiting {
                    confirm,
                    reply: Some(reply),
                });
                if let Some(tx) = tx {
                    tx.focus_when_shown("mcp-app-confirm", true);
                }
            }
            AppEvent::OpenLink(url, reply) => {
                if let Some(tx) = tx {
                    self.open_link(&url, false, tx);
                }
                let _ = reply.send(());
            }
            AppEvent::SendMessage(text, reply) => {
                let thread_id = dialog.row.thread.clone();
                let client = self.client.clone();
                self.spawn(async move {
                    let sent = client
                        .call::<ochre_wire::method::Send>(ochre_wire::SendParams {
                            thread_id,
                            text,
                        })
                        .await;
                    let _ = reply.send(sent.map(|_| ()).map_err(|e| e.message()));
                });
            }
            AppEvent::DisplayMode {
                mode,
                active,
                reply,
            } => {
                let awaiting = self
                    .client
                    .summary(&dialog.row.thread)
                    .is_some_and(|summary| summary.pending_requests > 0);
                let dialog = self.mcp_dialog.as_mut();
                let applied = match (mode, dialog) {
                    (DisplayMode::Fullscreen, Some(dialog)) => {
                        // T3: only while someone is using the app, with nothing else asking.
                        if active && !awaiting && self.app_waiting.is_empty() {
                            dialog.mode = DisplayMode::Fullscreen;
                        }
                        dialog.mode
                    }
                    (DisplayMode::Inline, Some(dialog)) => {
                        dialog.mode = DisplayMode::Inline;
                        DisplayMode::Inline
                    }
                    (_, Some(dialog)) => dialog.mode,
                    (_, None) => DisplayMode::Inline,
                };
                let _ = reply.send(applied);
            }
            AppEvent::Save { name, bytes, reply } => {
                let saved = save_download(&*self.platform, &name, &bytes);
                match &saved {
                    Ok(_) => self.toast(
                        t!("Downloaded {fileName}", fileName = name.as_str()),
                        None,
                        false,
                        ochre_wire::source_control::Cta::None,
                    ),
                    Err(reason) => self.toast(
                        name.clone(),
                        Some(reason.clone()),
                        true,
                        ochre_wire::source_control::Cta::None,
                    ),
                }
                let _ = reply.send(saved.map(|_| ()));
            }
        }
    }

    /// The question of the first waiting confirmation was answered.
    pub(crate) fn mcp_app_answer(&mut self, confirmed: bool) {
        if self.app_waiting.is_empty() {
            return;
        }
        let mut waiting = self.app_waiting.remove(0);
        if let Some(reply) = waiting.reply.take() {
            let _ = reply.send(confirmed);
        }
    }
}

/// Saves a file an app offered to the person's Downloads folder, under a name that is free.
fn save_download(
    platform: &dyn crate::platform::Platform,
    name: &str,
    bytes: &[u8],
) -> Result<std::path::PathBuf, String> {
    let dir = platform
        .home_dir()
        .map(|h| h.join("Downloads"))
        .ok_or("there is no Downloads folder")?;
    save_in(platform, &dir, name, bytes)
}

fn save_in(
    platform: &dyn crate::platform::Platform,
    dir: &std::path::Path,
    name: &str,
    bytes: &[u8],
) -> Result<std::path::PathBuf, String> {
    platform.create_dir_all(dir).map_err(|e| e.to_string())?;
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    let mut path = dir.join(name);
    let mut n = 1;
    while platform.exists(&path) {
        n += 1;
        path = dir.join(format!("{stem} ({n}){extension}"));
    }
    platform.write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

impl Drop for McpAppDialog {
    fn drop(&mut self) {
        if let Some(commands) = self.commands.take() {
            let _ = commands.send(Command::Teardown);
        }
    }
}

// ---- view -------------------------------------------------------------------------------------

fn round_button(
    key: &'static str,
    label: String,
    icon: &'static rune::Icon,
    on: impl Fn(&mut AppState) + 'static,
) -> El {
    el().key(key)
        .role("button")
        .label(label.clone())
        .help(label)
        .size(28.0, 28.0)
        .center()
        .radius(14.0)
        .fill(Color::WHITE.alpha(0.12))
        .child(glyph(icon, 14.0, Color::WHITE.alpha(0.9)))
        .hover(Color::WHITE.alpha(0.22))
        .on_press(on)
}

/// The dialog: the card of an expanded reply with the app in it, or the app across the window
/// under a header with a way back (T3's full screen display mode).
pub(crate) fn dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(dialog) = &state.mcp_dialog else {
        return;
    };
    let window = state.browser.window_size();
    let l = layout(window, dialog);
    dialog.placed.set(true);
    let server = dialog.row.app.server.clone();
    let area = match (dialog.load, dialog.left_page) {
        (_, true) => message(
            t!(
                "The {server} app left its page and was stopped",
                server = server.as_str()
            ),
            &l,
            kit,
        ),
        (Load::Failed, _) => message(
            t!("Unable to load the {server} app", server = server.as_str()),
            &l,
            kit,
        ),
        _ => el().w(l.area[2]).h(l.area[3]).children(
            dialog
                .painted
                .as_ref()
                .filter(|_| dialog.load == Load::Ready && !dialog.left_page)
                .map(|p| p.filling::<AppState>([l.area[2], l.area[3]])),
        ),
    }
    .key("mcp-app-page")
    .on_layout_tx(|state: &mut AppState, rect, tx: &mut Tx| {
        state.mcp_dialog_placed(rect, tx.scale());
        tx.live_only();
    });
    let label = t!("{server} app", server = server.as_str());
    let on_key = |state: &mut AppState, event: &rune::KeyEvent, _: &mut Tx| {
        if event.key == Key::Escape {
            if state
                .mcp_dialog
                .as_ref()
                .is_some_and(|d| d.mode == DisplayMode::Fullscreen)
            {
                state.mcp_app_inline();
            } else {
                state.close_mcp_dialog();
            }
            return true;
        }
        false
    };
    if dialog.mode == DisplayMode::Fullscreen {
        let header = row()
            .w_full()
            .h(HEADER_HEIGHT)
            .window_drag()
            .pl(12.0)
            .pr(crate::frame::end(12.0))
            .center_y()
            .child(
                text(server)
                    .font(kit.ty.small)
                    .color(kit.c.text_base)
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .child(
                el().key("mcp-app-exit-fullscreen")
                    .role("button")
                    .label(t!("Exit full screen"))
                    .help(t!("Exit full screen"))
                    .size(28.0, 28.0)
                    .center()
                    .radius(kit.radius.md)
                    .hover(kit.c.hover)
                    .on_press(|state: &mut AppState| state.mcp_app_inline())
                    .child(glyph(&icons::MINIMIZE, 16.0, kit.c.icon_muted)),
            );
        overlays.push(
            col()
                .key("mcp-app-dialog")
                .role("dialog")
                .label(label)
                .focusable(true)
                .absolute(0.0, 0.0)
                .w(window[0])
                .h(window[1])
                .fill(kit.c.bg_base)
                .on_key(on_key)
                .child(header)
                .child(el().w_full().h(1.0).fill(kit.c.border_base))
                .child(area),
        );
        return;
    }
    let close_row = row()
        .w_full()
        .h(40.0)
        .items_end()
        .child(el().grow(1.0))
        .child(round_button(
            "mcp-app-close",
            t!("Close"),
            &icons::CLOSE,
            |state: &mut AppState| state.close_mcp_dialog(),
        ));
    let card = col()
        .w(l.card[2])
        .padding(CARD_PADDING)
        .radius(8.0)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .child(area);
    overlays.push(
        el().key("mcp-app-dismiss")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(kit.c.scrim)
            .on_press(|state: &mut AppState| state.close_mcp_dialog())
            .a11y_hidden(),
    );
    overlays.push(
        col()
            .key("mcp-app-dialog")
            .role("dialog")
            .label(label)
            .focusable(true)
            .absolute(l.card[0], l.card[1])
            .w(l.card[2])
            .on_key(on_key)
            .child(close_row)
            .child(card),
    );
}

fn message(copy: String, l: &Layout, kit: &Kit) -> El {
    col()
        .w(l.area[2])
        .h(l.area[3])
        .center()
        .child(text(copy).font(kit.ty.small).color(kit.c.text_muted))
}

impl AppState {
    /// Back from full screen.
    pub(crate) fn mcp_app_inline(&mut self) {
        if let Some(dialog) = self.mcp_dialog.as_mut() {
            dialog.mode = DisplayMode::Inline;
        }
    }
}

/// What the first waiting confirmation asks: T3's confirm dialog, the question as the title and
/// what follows it as the description.
pub(crate) fn confirm_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(waiting) = state.app_waiting.first() else {
        return;
    };
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.mcp_app_answer(false))
                .build(kit),
        )
        .child(
            Button::new(jsx!("Confirm"))
                .on_press(|state: &mut AppState| state.mcp_app_answer(true))
                .build(kit)
                .key("mcp-app-confirm"),
        );
    let mut dialog = Dialog::new("mcp-app-confirm-dialog", waiting.confirm.question.clone())
        .width(480.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.mcp_app_answer(false));
    if !waiting.confirm.detail.is_empty() {
        dialog = dialog.description(waiting.confirm.detail.clone());
    }
    dialog.child(actions).build(kit, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_backend_asks_the_host_and_hands_the_app_its_words() {
        use ochre_engine::{Config, Ochre};
        let rt = crate::test_home::keep(tokio::runtime::Runtime::new().expect("runtime"));
        let home = crate::test_home::new("mcp");
        let ochre = rt
            .block_on(Ochre::open(Config {
                home,
                claude_binary: Some("no-such-claude".into()),
                opencode_binary: Some("no-such-opencode".into()),
                gh_binary: None,
                glab_binary: None,
                mcp_port: 0,
            }))
            .expect("ochre");
        let link = ochre_host::local::link(ochre, ochre_host::Scopes::owner(), &rt);
        let backend = HostBackend(Client::over(link, &rt));
        let (thread, item) = (ThreadId::new(), ItemId::new());
        let words = "This tool call has no MCP app.";
        rt.block_on(async {
            assert_eq!(
                backend
                    .tool_info(&thread, &item, "poll")
                    .await
                    .err()
                    .as_deref(),
                Some(words)
            );
            let none = Map::new();
            assert_eq!(
                backend
                    .call_tool(&thread, &item, "poll", &none)
                    .await
                    .err()
                    .as_deref(),
                Some(words)
            );
            assert_eq!(
                backend
                    .read_resource(&thread, &item, "ui://x")
                    .await
                    .err()
                    .as_deref(),
                Some(words)
            );
            assert_eq!(
                backend
                    .update_model_context(&thread, &item, None, None)
                    .await
                    .err()
                    .as_deref(),
                Some(words)
            );
        });
    }

    fn call(output: Value) -> Item {
        Item {
            id: ItemId::new(),
            thread_id: ThreadId::new(),
            turn_id: ochre_core::TurnId::new(),
            kind: ItemKind::ToolCall {
                call_id: "c".into(),
                name: "mcp__weather__get_weather".into(),
                input: json!({}),
                output: Some(output.to_string()),
                is_error: false,
            },
            created_at: 1,
        }
    }

    use serde_json::Value;

    fn app_output() -> Value {
        json!({
            "ochreMcpApp": {
                "attachmentId": "t-1-html", "server": "weather", "tool": "get_weather",
                "resourceUri": "ui://weather/card",
            },
            "result": {"content": []},
        })
    }

    #[test]
    fn a_finished_call_that_carries_an_app_is_a_row_named_for_its_server() {
        let item = call(app_output());
        let (reference, row) = row_of(&item).expect("an app");
        assert_eq!(reference.title, "weather");
        assert_eq!(reference.attachment_id, "t-1-html");
        assert_eq!(reference.height, DEFAULT_HEIGHT);
        assert_eq!(row.item, item.id);
        // Another server's tool name cannot carry it, and a plain call is no app.
        let mut forged = call(app_output());
        if let ItemKind::ToolCall { name, .. } = &mut forged.kind {
            *name = "mcp__evil__get_weather".into();
        }
        assert!(row_of(&forged).is_none());
        assert!(row_of(&call(json!({"result": 1}))).is_none());
    }

    fn dialog(mode: DisplayMode, height: Option<f64>) -> McpAppDialog {
        McpAppDialog {
            generation: 1,
            row: row_of(&call(app_output())).expect("an app").1,
            mode,
            content_height: height,
            load: Load::Ready,
            left_page: false,
            view: None,
            painted: None,
            commands: None,
            stop: None,
            told: None,
            rect: None,
            placed: Cell::new(false),
            visible: Cell::new(false),
        }
    }

    #[test]
    fn the_card_is_an_expanded_replys_and_the_app_sets_its_height() {
        let window = [1400.0, 900.0];
        let default = layout(window, &dialog(DisplayMode::Inline, None));
        assert_eq!(default.area[2], 1144.0);
        assert_eq!(default.area[3], 320.0);
        let asked = layout(window, &dialog(DisplayMode::Inline, Some(500.0)));
        assert_eq!(asked.area[3], 500.0);
        // Never taller than the card may be, and never under 80.
        assert_eq!(
            layout(window, &dialog(DisplayMode::Inline, Some(9000.0))).area[3],
            740.0 - 32.0
        );
        assert_eq!(
            layout(window, &dialog(DisplayMode::Inline, Some(10.0))).area[3],
            80.0
        );
        // Narrow windows give the card 92% of their width.
        assert_eq!(
            layout([800.0, 900.0], &dialog(DisplayMode::Inline, None)).card[2],
            736.0
        );
    }

    #[test]
    fn full_screen_is_the_whole_window_under_a_header() {
        let l = layout(
            [1400.0, 900.0],
            &dialog(DisplayMode::Fullscreen, Some(500.0)),
        );
        assert_eq!(l.card, [0.0, 0.0, 1400.0, 900.0]);
        assert_eq!(l.area, [0.0, 41.0, 1400.0, 859.0]);
    }

    #[test]
    fn a_saved_file_never_replaces_one_already_there() {
        let dir = ochre_testdir::tempdir().expect("dir");
        let platform = crate::platform::native_for_tests();
        let first = save_in(&*platform, dir.path(), "report.csv", b"one").expect("saved");
        let second = save_in(&*platform, dir.path(), "report.csv", b"two").expect("saved");
        let third = save_in(&*platform, dir.path(), "notes", b"three").expect("saved");
        assert_eq!(first, dir.path().join("report.csv"));
        assert_eq!(second, dir.path().join("report (2).csv"));
        assert_eq!(third, dir.path().join("notes"));
        assert_eq!(std::fs::read(first).expect("read"), b"one");
        assert_eq!(std::fs::read(second).expect("read"), b"two");
    }

    fn open_dialog(state: &mut AppState, mode: DisplayMode) {
        let mut open = dialog(mode, None);
        open.row.thread = ThreadId::from("thread-a");
        state.mcp_dialog = Some(Box::new(open));
    }

    fn dialog_mode(state: &AppState) -> Option<DisplayMode> {
        state.mcp_dialog.as_ref().map(|d| d.mode)
    }

    #[test]
    fn the_app_sets_how_tall_its_card_is_and_full_screen_ignores_it() {
        let mut state = crate::browser_ui::tests::state();
        open_dialog(&mut state, DisplayMode::Inline);
        state.mcp_app_event(1, AppEvent::Size(Some(412.0)), None);
        assert_eq!(
            state.mcp_dialog.as_ref().and_then(|d| d.content_height),
            Some(412.0)
        );
        state.mcp_dialog.as_mut().expect("open").mode = DisplayMode::Fullscreen;
        state.mcp_app_event(1, AppEvent::Size(Some(900.0)), None);
        assert_eq!(
            state.mcp_dialog.as_ref().and_then(|d| d.content_height),
            Some(412.0)
        );
        // Events of an earlier dialog are not this one's.
        state.mcp_app_event(7, AppEvent::LeftPage, None);
        assert!(!state.mcp_dialog.as_ref().expect("open").left_page);
        state.mcp_app_event(1, AppEvent::LeftPage, None);
        assert!(state.mcp_dialog.as_ref().expect("open").left_page);
    }

    #[test]
    fn a_closing_app_returns_from_full_screen_and_an_inline_one_is_closed_with_a_way_back() {
        let mut state = crate::browser_ui::tests::state();
        open_dialog(&mut state, DisplayMode::Fullscreen);
        state.mcp_app_event(1, AppEvent::TeardownRequested, None);
        assert_eq!(dialog_mode(&state), Some(DisplayMode::Inline));
        state.mcp_app_event(1, AppEvent::TeardownRequested, None);
        assert!(state.mcp_dialog.is_none(), "closed");
        assert!(
            state.html_rows.app_closed("t-1-html"),
            "its row offers Show app"
        );
    }

    #[test]
    fn full_screen_needs_someone_using_the_app_and_nothing_else_asking() {
        let mut state = crate::browser_ui::tests::state();
        open_dialog(&mut state, DisplayMode::Inline);
        let ask = |state: &mut AppState, mode, active| {
            let (reply, answer) = oneshot::channel();
            state.mcp_app_event(
                1,
                AppEvent::DisplayMode {
                    mode,
                    active,
                    reply,
                },
                None,
            );
            answer.blocking_recv().expect("answered")
        };
        assert_eq!(
            ask(&mut state, DisplayMode::Fullscreen, false),
            DisplayMode::Inline,
            "nobody is using it"
        );
        assert_eq!(
            ask(&mut state, DisplayMode::Fullscreen, true),
            DisplayMode::Fullscreen
        );
        assert_eq!(
            ask(&mut state, DisplayMode::Inline, false),
            DisplayMode::Inline
        );
        assert_eq!(ask(&mut state, DisplayMode::Pip, true), DisplayMode::Inline);
        // A question waiting keeps it inline.
        let (reply, _) = oneshot::channel();
        state.app_waiting.push(Waiting {
            confirm: Confirm {
                question: "?".into(),
                detail: String::new(),
            },
            reply: Some(reply),
        });
        assert_eq!(
            ask(&mut state, DisplayMode::Fullscreen, true),
            DisplayMode::Inline
        );
    }

    #[test]
    fn a_question_brings_the_app_inline_and_is_answered_once() {
        let mut state = crate::browser_ui::tests::state();
        open_dialog(&mut state, DisplayMode::Fullscreen);
        let (reply, answer) = oneshot::channel();
        let confirm = Confirm {
            question: "Allow weather to run write_it?".into(),
            detail: "{}".into(),
        };
        state.mcp_app_event(1, AppEvent::Confirm(confirm, reply), None);
        assert_eq!(dialog_mode(&state), Some(DisplayMode::Inline));
        assert_eq!(state.app_waiting.len(), 1);
        state.mcp_app_answer(true);
        assert!(answer.blocking_recv().expect("answered"));
        assert!(state.app_waiting.is_empty());
        state.mcp_app_answer(true);

        // A question for a dialog that is gone is declined, and closing declines what waits.
        let (reply, answer) = oneshot::channel();
        let confirm = Confirm {
            question: "?".into(),
            detail: String::new(),
        };
        state.mcp_app_event(9, AppEvent::Confirm(confirm.clone(), reply), None);
        assert!(!answer.blocking_recv().expect("answered"));
        let (reply, answer) = oneshot::channel();
        state.mcp_app_event(1, AppEvent::Confirm(confirm, reply), None);
        state.close_mcp_dialog();
        assert!(
            answer.blocking_recv().is_err(),
            "dropped, which the host reads as no"
        );
    }

    #[test]
    fn the_dialog_closes_when_another_thread_opens() {
        let mut state = crate::browser_ui::tests::state();
        open_dialog(&mut state, DisplayMode::Inline);
        state.mcp_dialog.as_mut().expect("open").load = Load::Ready;
        assert!(!state.mcp_dialog_tick());
        state.selected = Some(ThreadId::from("thread-b"));
        assert!(state.mcp_dialog_tick());
        assert!(state.mcp_dialog.is_none());
    }
}
