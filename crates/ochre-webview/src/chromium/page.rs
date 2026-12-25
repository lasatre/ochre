//! One page: a target of its own in the browser, on a virtual screen of its own, whose pixel
//! ratio is the display's times the zoom. The page therefore draws at the size it is shown and
//! its text is as sharp as the window's.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use serde_json::{Value, json};

use super::Shared;
use super::browser::{Browser, Side};
use super::input;
use crate::{
    Bounds, Button, CdpEventHandler, CdpReply, EventSink, FrameSink, Input, KeyStroke, MenuTarget,
    Mods, PageAsks, PageDialog, ParentWindow, View, ViewEvent, ViewSpec,
};

/// The world of [`PAGE_SCRIPT`], which the page cannot reach.
const WORLD: &str = "ochre";
const PAGE_SCRIPT: &str = include_str!("page.js");
const MAIN_SCRIPT: &str = include_str!("main_world.js");
/// A sandboxed page's one way out, as on Windows.
const IPC_SCRIPT: &str = "Object.defineProperty(window, 'ipc', { value: Object.freeze({ postMessage: (m) => __ochreIpc(String(m)) }) });";

type Task = Box<dyn FnOnce(&Rc<Page>)>;

/// How the page is shown.
#[derive(Clone, Copy)]
struct Look {
    bounds: Bounds,
    scale: f32,
    zoom: f64,
    device: Option<(u32, u32, f32)>,
    visible: bool,
}

impl Look {
    /// Window points per CSS pixel.
    fn points(&self) -> f32 {
        let fit = self.device.map_or(1.0, |(_, _, s)| s);
        let points = self.zoom as f32 * fit;
        if points.is_finite() && points > 0.0 {
            points
        } else {
            1.0
        }
    }

    /// The page's size in CSS pixels and its pixel ratio.
    fn geometry(&self) -> (u32, u32, f64) {
        let zoom = if self.zoom > 0.0 { self.zoom } else { 1.0 };
        let (w, h) = match self.device {
            // The toolbar's sizes are already times the zoom.
            Some((w, h, _)) => (f64::from(w) / zoom, f64::from(h) / zoom),
            None => (
                f64::from(self.bounds.width) / zoom,
                f64::from(self.bounds.height) / zoom,
            ),
        };
        let whole = |v: f64| (v - 0.01).ceil().clamp(1.0, 16_000.0) as u32;
        let ratio = f64::from(if self.scale > 0.0 { self.scale } else { 1.0 } * self.points());
        (whole(w), whole(h), ratio)
    }
}

/// Where the page is in the browser. A page whose browser ended gets a new one.
#[derive(Default)]
struct Place {
    context: Option<String>,
    target: Option<String>,
    own: Option<String>,
    public: Option<String>,
    window: Option<i64>,
    screen: Option<String>,
    /// Set up: what waited in `waiting` was run.
    ready: bool,
    waiting: Vec<Task>,
    /// The JavaScript contexts of the main frame: ours and the page's.
    world: Option<i64>,
    main: Option<i64>,
}

/// The history as the browser last told it.
#[derive(Default)]
struct Trail {
    ids: Vec<i64>,
    at: usize,
}

#[derive(Default)]
struct Pointer {
    held: Option<Button>,
    at: (f32, f32),
    /// A move or a wheel turn is on its way; the newest wait for its answer.
    busy: bool,
    moved: Option<Input>,
    turned: Option<Input>,
    /// What a drag of the page's carries.
    dragging: Option<Value>,
}

pub struct Page {
    me: Weak<Page>,
    shared: Rc<Shared>,
    spec: ViewSpec,
    sink: EventSink,
    browser: RefCell<Rc<Browser>>,
    /// Counts the browsers this page has had: an answer of an earlier one is not for this one.
    life: Cell<u32>,
    place: RefCell<Place>,
    look: Cell<Look>,
    /// What the browser was last told: size and ratio, shown.
    told: Cell<Option<(u32, u32, f64)>>,
    arranging: Cell<bool>,
    shown: Cell<bool>,
    scheme: RefCell<String>,
    muted: Cell<bool>,
    paint: RefCell<Option<FrameSink>>,
    url: RefCell<Option<String>>,
    asked: RefCell<String>,
    trail: RefCell<Trail>,
    /// Why the load that is running failed, once the browser said it.
    failure: RefCell<Option<String>>,
    failed: Cell<bool>,
    loading: Cell<bool>,
    /// The load that began last, and whether its page is there.
    loader: RefCell<String>,
    arrived: Cell<bool>,
    /// Sign-ins the browser waits for, by the number the UI has.
    sign_ins: RefCell<Vec<(u64, String)>>,
    next_sign_in: Cell<u64>,
    pointer: RefCell<Pointer>,
    /// Input that waits for a paste to have its text.
    pasting: RefCell<Option<VecDeque<Input>>>,
    files_for: RefCell<Option<(String, Value)>>,
    handlers: RefCell<Vec<(String, CdpEventHandler)>>,
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

impl Page {
    pub fn open(shared: Rc<Shared>, spec: ViewSpec, sink: EventSink) -> Result<Rc<Self>, String> {
        let browser = shared.browser(&spec)?;
        let page = Rc::new_cyclic(|me| Self {
            me: me.clone(),
            shared,
            sink,
            browser: RefCell::new(browser),
            life: Cell::new(0),
            place: RefCell::default(),
            look: Cell::new(Look {
                bounds: Bounds {
                    width: 800.0,
                    height: 600.0,
                    ..Bounds::default()
                },
                scale: 1.0,
                zoom: spec.zoom,
                device: spec.device,
                visible: false,
            }),
            told: Cell::new(None),
            arranging: Cell::new(false),
            shown: Cell::new(true),
            scheme: RefCell::new(spec.color_scheme.clone()),
            muted: Cell::new(false),
            paint: RefCell::default(),
            url: RefCell::default(),
            asked: RefCell::default(),
            trail: RefCell::default(),
            failure: RefCell::default(),
            failed: Cell::new(false),
            loading: Cell::new(false),
            loader: RefCell::default(),
            arrived: Cell::new(false),
            sign_ins: RefCell::default(),
            next_sign_in: Cell::new(1),
            pointer: RefCell::default(),
            pasting: RefCell::default(),
            files_for: RefCell::default(),
            handlers: RefCell::default(),
            spec,
        });
        page.settle();
        if let Some(url) = page.spec.url.clone() {
            page.navigate(&url);
        }
        Ok(page)
    }

    fn browser(&self) -> Rc<Browser> {
        self.browser.borrow().clone()
    }

    fn say(&self, event: ViewEvent) {
        (self.sink)(event);
    }

    /// Calls the browser; the answer comes back only to a page that is still there and still in
    /// the same browser.
    fn ask(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
        then: impl FnOnce(&Rc<Page>, Result<Value, String>) + 'static,
    ) {
        let (me, life) = (self.me.clone(), self.life.get());
        self.browser().call(
            method,
            params,
            session,
            Box::new(move |answer| {
                if let Some(page) = me.upgrade().filter(|p| p.life.get() == life) {
                    then(&page, answer);
                }
            }),
        );
    }

    /// Tells our own session something once there is one.
    fn tell(&self, method: &'static str, params: Value) {
        self.when_ready(move |page| {
            let own = page.place.borrow().own.clone();
            page.browser().tell(method, params, own.as_deref());
        });
    }

    fn when_ready(&self, task: impl FnOnce(&Rc<Page>) + 'static) {
        let ready = self.place.borrow().ready;
        match self.me.upgrade() {
            Some(me) if ready => task(&me),
            _ => self.place.borrow_mut().waiting.push(Box::new(task)),
        }
    }

    // --- opening -----------------------------------------------------------------------------

    /// Makes the page's target: a private context first when it needs one.
    fn settle(&self) {
        self.browser()
            .join(&self.me.upgrade().unwrap_or_else(|| unreachable!()));
        let Some(sandbox) = &self.spec.sandbox else {
            if self.spec.incognito {
                return self.make_context(json!({"disposeOnDetach": true}));
            }
            return self.make_target(None);
        };
        self.make_context(json!({
            "disposeOnDetach": true,
            "proxyServer": format!("socks5://127.0.0.1:{}", sandbox.proxy_port),
            "proxyBypassList": "<-loopback>",
        }));
    }

    fn make_context(&self, params: Value) {
        self.ask(
            "Target.createBrowserContext",
            params,
            None,
            |page, answer| match answer {
                Ok(made) => page.make_target(Some(text(&made["browserContextId"]))),
                Err(error) => page.lost(&error),
            },
        );
    }

    fn make_target(&self, context: Option<String>) {
        let mut params =
            json!({"url": "about:blank", "newWindow": true, "width": 800, "height": 600});
        let mut downloads = if self.spec.sandbox.is_some() {
            json!({"behavior": "deny"})
        } else {
            json!({"behavior": "allowAndName", "downloadPath": self.shared.saves, "eventsEnabled": true})
        };
        if let Some(context) = &context {
            params["browserContextId"] = context.as_str().into();
            downloads["browserContextId"] = context.as_str().into();
        }
        let browser = self.browser();
        browser.tell("Browser.setDownloadBehavior", downloads, None);
        self.place.borrow_mut().context = context;
        let (me, life, held) = (self.me.clone(), self.life.get(), Rc::downgrade(&browser));
        browser.call(
            "Target.createTarget",
            params,
            None,
            Box::new(move |answer| {
                let page = me.upgrade().filter(|p| p.life.get() == life);
                match (page, answer) {
                    (Some(page), Ok(made)) => page.attach(text(&made["targetId"])),
                    (Some(page), Err(error)) => page.lost(&error),
                    // Closed before it was open.
                    (None, Ok(made)) => {
                        if let Some(browser) = held.upgrade() {
                            browser.tell("Target.closeTarget", made, None);
                        }
                    }
                    (None, Err(_)) => {}
                }
            }),
        );
    }

    fn attach(&self, target: String) {
        let params = json!({"targetId": target, "flatten": true});
        self.place.borrow_mut().target = Some(target.clone());
        self.ask(
            "Target.attachToTarget",
            params.clone(),
            None,
            |page, own| {
                let Ok(own) = own else {
                    return page.lost("the page did not open");
                };
                let session = text(&own["sessionId"]);
                page.browser().listen(&session, &page.me, Side::Own);
                page.place.borrow_mut().own = Some(session);
            },
        );
        self.ask("Target.attachToTarget", params, None, |page, public| {
            let Ok(public) = public else {
                return;
            };
            let session = text(&public["sessionId"]);
            page.browser().listen(&session, &page.me, Side::Public);
            page.place.borrow_mut().public = Some(session);
        });
        self.ask(
            "Browser.getWindowForTarget",
            json!({"targetId": target}),
            None,
            |page, window| {
                page.place.borrow_mut().window = window.ok().and_then(|w| w["windowId"].as_i64());
                page.set_up();
            },
        );
    }

    /// Both sessions are there: our scripts and switches, then what waited.
    fn set_up(&self) {
        let (own, public) = {
            let place = self.place.borrow();
            (place.own.clone(), place.public.clone())
        };
        let browser = self.browser();
        let own = own.unwrap_or_default();
        self.prepare_frames(&own);
        let tell = |method: &str, params: Value| browser.tell(method, params, Some(&own));
        tell(
            "Emulation.setUserAgentOverride",
            json!({"userAgent": *browser.user_agent.borrow()}),
        );
        tell(
            "Fetch.enable",
            json!({"patterns": [{"urlPattern": "*", "resourceType": "Document"}], "handleAuthRequests": true}),
        );
        tell("Input.setInterceptDrags", json!({"enabled": true}));
        if self.spec.sandbox.is_some() {
            tell("Runtime.addBinding", json!({"name": "__ochreIpc"}));
            tell(
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"source": IPC_SCRIPT, "runImmediately": true}),
            );
        }
        let scheme = self.scheme.borrow().clone();
        if !scheme.is_empty() {
            browser.tell(
                "Emulation.setEmulatedMedia",
                media(&scheme),
                public.as_deref(),
            );
        }
        // A load moves the page to another process, and only the switches this one has answered
        // move along. They are answered in order.
        self.ask(
            "Runtime.evaluate",
            json!({"expression": "0"}),
            Some(&own),
            |page, _| page.start(),
        );
    }

    fn start(&self) {
        let waiting = {
            let mut place = self.place.borrow_mut();
            place.ready = true;
            std::mem::take(&mut place.waiting)
        };
        self.arrange();
        if let Some(me) = self.me.upgrade() {
            for task in waiting {
                task(&me);
            }
        }
    }

    /// What every process that holds frames of the page gets.
    fn prepare_frames(&self, session: &str) {
        let browser = self.browser();
        let tell = |method: &str, params: Value| browser.tell(method, params, Some(session));
        tell("Page.enable", json!({}));
        tell(
            "Runtime.addBinding",
            json!({"name": "__ochrePost", "executionContextName": WORLD}),
        );
        tell("Runtime.enable", json!({}));
        tell(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source": PAGE_SCRIPT, "worldName": WORLD, "runImmediately": true}),
        );
        if self.spec.sandbox.is_none() {
            tell(
                "Page.addScriptToEvaluateOnNewDocument",
                json!({"source": MAIN_SCRIPT, "runImmediately": true}),
            );
        }
        tell(
            "Page.setInterceptFileChooserDialog",
            json!({"enabled": true}),
        );
        tell(
            "Target.setAutoAttach",
            json!({"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true,
                "filter": [{"type": "iframe"}]}),
        );
    }

    /// The browser is gone, or would not make the page.
    fn lost(&self, why: &str) {
        self.loading.set(false);
        self.say(ViewEvent::Failed {
            url: self.asked.borrow().clone(),
            description: why.to_owned(),
        });
    }

    pub fn browser_ended(&self) {
        self.lost("");
    }

    pub fn crashed(&self) {
        self.lost("");
    }

    /// Whether there is a browser to talk to; a page whose browser ended gets a new one.
    fn revive(&self) -> bool {
        if !self.browser().ended() {
            return true;
        }
        match self.shared.browser(&self.spec) {
            Ok(browser) => {
                self.life.set(self.life.get() + 1);
                let waiting = std::mem::take(&mut self.place.borrow_mut().waiting);
                *self.place.borrow_mut() = Place {
                    waiting,
                    ..Place::default()
                };
                *self.browser.borrow_mut() = browser;
                *self.pointer.borrow_mut() = Pointer::default();
                *self.pasting.borrow_mut() = None;
                *self.trail.borrow_mut() = Trail::default();
                self.told.set(None);
                self.arranging.set(false);
                self.shown.set(true);
                self.settle();
                true
            }
            Err(error) => {
                self.lost(&error);
                false
            }
        }
    }

    fn close(&self) {
        // Answers still on their way are for nobody.
        self.life.set(self.life.get() + 1);
        let place = self.place.take();
        let browser = self.browser();
        if let Some(own) = &place.own {
            browser.frames().hide(own);
        }
        if let Some(target) = place.target {
            browser.tell("Target.closeTarget", json!({"targetId": target}), None);
        }
        if let Some(screen) = place.screen {
            browser.tell("Emulation.removeScreen", json!({"screenId": screen}), None);
        }
        if let Some(context) = place.context {
            browser.tell(
                "Target.disposeBrowserContext",
                json!({"browserContextId": context}),
                None,
            );
        }
    }

    pub fn is_target(&self, target: &str) -> bool {
        self.place.borrow().target.as_deref() == Some(target)
    }

    // --- where it is shown -------------------------------------------------------------------

    fn change(&self, change: impl FnOnce(&mut Look)) {
        let mut look = self.look.get();
        change(&mut look);
        self.look.set(look);
        self.arrange();
    }

    /// Brings the browser's window to what the look says; one change at a time, the newest.
    fn arrange(&self) {
        let (own, window) = {
            let place = self.place.borrow();
            let (true, Some(own), Some(window)) = (place.ready, place.own.clone(), place.window)
            else {
                return;
            };
            (own, window)
        };
        if self.arranging.get() {
            return;
        }
        let look = self.look.get();
        let browser = self.browser();
        let wanted = look.geometry();
        let bounds = |bounds: Value| {
            browser.tell(
                "Browser.setWindowBounds",
                json!({"windowId": window, "bounds": bounds}),
                None,
            );
        };
        if self.told.get() == Some(wanted) {
            if look.visible != self.shown.replace(look.visible) {
                // A minimised window's page knows it is hidden and stops moving.
                let state = if look.visible { "normal" } else { "minimized" };
                bounds(json!({"windowState": state}));
            }
            match self.paint.borrow().as_ref().filter(|_| look.visible) {
                Some(sink) => browser.frames().show(&own, sink.clone()),
                None => browser.frames().hide(&own),
            }
            return;
        }
        let (w, h, ratio) = wanted;
        if !self.shown.replace(true) {
            bounds(json!({"windowState": "normal"}));
        }
        self.arranging.set(true);
        let size = move |page: &Rc<Page>, left_behind: Option<String>| {
            page.ask(
                "Browser.setContentsSize",
                json!({"windowId": window, "width": w, "height": h}),
                None,
                move |page, _| {
                    if let Some(id) = left_behind {
                        page.browser().tell(
                            "Emulation.removeScreen",
                            json!({"screenId": id}),
                            None,
                        );
                    }
                    page.arranging.set(false);
                    page.told.set(Some(wanted));
                    page.arrange();
                },
            );
        };
        if self.told.get().is_some_and(|(_, _, was)| was == ratio) {
            if let Some(me) = self.me.upgrade() {
                size(&me, None);
            }
            return;
        }
        // A screen that changes its ratio does not always tell the windows on it; a window that
        // is moved to another one always knows.
        let left = browser.next_screen();
        self.ask(
            "Emulation.addScreen",
            json!({"left": left, "top": 0, "width": w.max(1920), "height": h.max(1080),
                "devicePixelRatio": ratio}),
            Some(&own),
            move |page, added| {
                let Ok(added) = added else {
                    return size(page, None);
                };
                let id = text(&added["screenInfo"]["id"]);
                let old = page.place.borrow_mut().screen.replace(id);
                page.browser().tell(
                    "Browser.setWindowBounds",
                    json!({"windowId": window, "bounds": {"left": left, "top": 0}}),
                    None,
                );
                size(page, old);
            },
        );
    }

    // --- loading -----------------------------------------------------------------------------

    fn allowed(&self, url: &str) -> bool {
        self.spec.sandbox.as_ref().is_none_or(|sandbox| {
            url == "about:blank" || url.starts_with(&format!("{}/", sandbox.origin))
        })
    }

    fn navigate(&self, url: &str) {
        if !self.allowed(url) || !self.revive() {
            return;
        }
        url.clone_into(&mut self.asked.borrow_mut());
        let url = url.to_owned();
        self.when_ready(move |page| {
            let own = page.place.borrow().own.clone();
            let asked = url.clone();
            page.ask(
                "Page.navigate",
                json!({"url": url}),
                own.as_deref(),
                move |page, answer| match answer {
                    Ok(answer) => {
                        if let Some(error) = answer["errorText"].as_str() {
                            *page.failure.borrow_mut() = Some(crate::error_name(error));
                        }
                    }
                    Err(_) => page.say(ViewEvent::Failed {
                        url: asked,
                        description: "ERR_INVALID_URL".to_owned(),
                    }),
                },
            );
        });
    }

    fn step(&self, by: isize) {
        let trail = self.trail.borrow();
        let to = trail
            .at
            .checked_add_signed(by)
            .and_then(|i| trail.ids.get(i));
        if let Some(id) = to {
            self.tell("Page.navigateToHistoryEntry", json!({"entryId": id}));
        }
    }

    /// Asks where the page is in its history, then goes on: the UI reads both together.
    fn with_trail(&self, then: impl FnOnce(&Rc<Page>) + 'static) {
        let own = self.place.borrow().own.clone();
        self.ask(
            "Page.getNavigationHistory",
            json!({}),
            own.as_deref(),
            move |page, answer| {
                if let Ok(answer) = answer {
                    let entries = answer["entries"].as_array().cloned().unwrap_or_default();
                    // The page a target starts with is not one a person was on.
                    let first =
                        usize::from(entries.first().is_some_and(|e| e["url"] == "about:blank"));
                    let at = answer["currentIndex"].as_u64().unwrap_or(0) as usize;
                    *page.trail.borrow_mut() = Trail {
                        ids: entries[first.min(entries.len())..]
                            .iter()
                            .filter_map(|e| e["id"].as_i64())
                            .collect(),
                        at: at.saturating_sub(first),
                    };
                }
                then(page);
            },
        );
    }

    fn started(&self, params: &Value) {
        if !self.is_main(&params["frameId"]) || params["navigationType"] == "sameDocument" {
            return;
        }
        let url = text(&params["url"]);
        if url.starts_with("chrome-error:") || !self.allowed(&url) {
            return;
        }
        self.failed.set(false);
        *self.failure.borrow_mut() = None;
        self.loading.set(true);
        self.arrived.set(false);
        *self.loader.borrow_mut() = text(&params["loaderId"]);
        url.clone_into(&mut self.asked.borrow_mut());
        self.say(ViewEvent::Navigating(url));
    }

    fn navigated(&self, params: &Value) {
        let frame = &params["frame"];
        if !self.is_main(&frame["id"]) {
            return;
        }
        let expected = *self.loader.borrow() == frame["loaderId"].as_str().unwrap_or_default();
        if !expected && self.loading.get() {
            // The page before, `about:blank` at first.
            return;
        }
        self.arrived.set(true);
        self.tell("Network.disable", json!({}));
        let url = text(&frame["url"]) + frame["urlFragment"].as_str().unwrap_or_default();
        if !self.allowed(&url) && frame["unreachableUrl"].is_null() {
            // `blob:` of the page's own origin asks no one before it is there.
            return self.tell("Page.navigate", json!({"url": "about:blank"}));
        }
        self.failed.set(!frame["unreachableUrl"].is_null());
        if !self.failed.get() {
            *self.url.borrow_mut() = Some(url);
        }
    }

    fn stopped(&self, params: &Value) {
        if !self.is_main(&params["frameId"]) || !self.loading.get() {
            return;
        }
        // One that ends without a page (an answer without a body, or it was stopped) leaves the
        // page that is there.
        let arrived = self.arrived.get();
        if arrived {
            self.loading.set(false);
        } else if self.url.borrow().is_none() {
            return;
        }
        self.with_trail(move |page| {
            if !arrived && !page.loading.get() {
                // It became a file.
                return;
            }
            let url = page.url.borrow().clone().unwrap_or_default();
            if !page.failed.get() {
                return page.say(ViewEvent::Loaded(url));
            }
            page.say(ViewEvent::Loaded(
                "chrome-error://chromewebdata/".to_owned(),
            ));
            let description = page.failure.borrow_mut().take().unwrap_or_default();
            page.say(ViewEvent::Failed {
                url: page.asked.borrow().clone(),
                description,
            });
        });
    }

    /// A load turned into a file, which the browser saves; true when it is this page's.
    pub fn downloads(&self, frame: &str, url: &str, saved_to: &std::path::Path) -> bool {
        if !self.is_target(frame) {
            return false;
        }
        self.loading.set(false);
        self.downloaded(url, saved_to);
        true
    }

    pub fn saves(&self) -> &std::path::Path {
        &self.shared.saves
    }

    pub fn downloaded(&self, url: &str, saved_to: &std::path::Path) {
        self.say(ViewEvent::Download {
            url: url.to_owned(),
            file_name: saved_to
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            saved_to: saved_to.display().to_string(),
        });
    }

    /// The main frame has its target's id.
    fn is_main(&self, frame: &Value) -> bool {
        frame.as_str().is_some_and(|f| self.is_target(f))
    }

    // --- events ------------------------------------------------------------------------------

    pub fn event(&self, side: Side, method: &str, params: Value, session: &str) {
        if matches!(side, Side::Public | Side::PublicChild) {
            return self.public_event(side, method, params, session);
        }
        let own = side == Side::Own;
        match method {
            "Page.frameStartedNavigating" if own => self.started(&params),
            "Page.frameNavigated" if own => self.navigated(&params),
            "Page.frameStoppedLoading" if own => self.stopped(&params),
            "Page.navigatedWithinDocument" if own && self.is_main(&params["frameId"]) => {
                *self.url.borrow_mut() = Some(text(&params["url"]));
                self.with_trail(|page| page.say(ViewEvent::UrlChanged));
            }
            "Page.windowOpen" => self.say(ViewEvent::NewWindow(text(&params["url"]))),
            "Page.javascriptDialogOpening" if own => self.dialog(&params),
            "Page.javascriptDialogClosed" if own && self.spec.sandbox.is_none() => {
                self.say(ViewEvent::Painted(PageAsks::Dialog(None)));
            }
            "Page.fileChooserOpened" if self.spec.sandbox.is_none() => {
                *self.files_for.borrow_mut() =
                    Some((session.to_owned(), params["backendNodeId"].clone()));
                self.say(ViewEvent::Painted(PageAsks::Files {
                    multiple: params["mode"] == "selectMultiple",
                }));
            }
            "Network.loadingFailed" if own && params["type"] == "Document" => {
                let error = crate::error_name(params["errorText"].as_str().unwrap_or_default());
                self.failure.borrow_mut().get_or_insert(error);
            }
            "Fetch.requestPaused" if own => self.requested(&params),
            "Fetch.authRequired" if own => self.sign_in(&params),
            "Input.dragIntercepted" if own => self.drag_began(params),
            "Runtime.executionContextCreated" => self.context(own, &params["context"], session),
            "Runtime.executionContextsCleared" if own => {
                let mut place = self.place.borrow_mut();
                (place.world, place.main) = (None, None);
            }
            "Runtime.bindingCalled" => self.posted(own, &params),
            "Target.attachedToTarget" => {
                let framed = text(&params["sessionId"]);
                let browser = self.browser();
                browser.listen(&framed, &self.me, Side::Framed);
                self.prepare_frames(&framed);
                browser.tell("Runtime.runIfWaitingForDebugger", json!({}), Some(&framed));
            }
            _ => {}
        }
    }

    fn public_event(&self, side: Side, method: &str, params: Value, session: &str) {
        if method == "Target.attachedToTarget"
            && let Some(child) = params["sessionId"].as_str()
        {
            self.browser().listen(child, &self.me, Side::PublicChild);
        }
        let handlers: Vec<CdpEventHandler> = self
            .handlers
            .borrow()
            .iter()
            .filter(|(event, _)| event == method)
            .map(|(_, handler)| handler.clone())
            .collect();
        let from = (side == Side::PublicChild).then(|| session.to_owned());
        for handler in handlers {
            handler(params.clone(), from.clone());
        }
    }

    fn requested(&self, params: &Value) {
        let id = &params["requestId"];
        if !self.is_main(&params["frameId"]) {
            return self.tell("Fetch.continueRequest", json!({"requestId": id}));
        }
        if !self.allowed(params["request"]["url"].as_str().unwrap_or_default()) {
            return self.tell(
                "Fetch.failRequest",
                json!({"requestId": id, "errorReason": "Aborted"}),
            );
        }
        // Only the network events of this one request are wanted: they say why it failed.
        self.tell(
            "Network.enable",
            json!({"maxTotalBufferSize": 0, "maxResourceBufferSize": 0}),
        );
        self.tell("Fetch.continueRequest", json!({"requestId": id}));
    }

    fn sign_in(&self, params: &Value) {
        let request = text(&params["requestId"]);
        if self.spec.sandbox.is_some() {
            return self.tell(
                "Fetch.continueWithAuth",
                json!({"requestId": request, "authChallengeResponse": {"response": "CancelAuth"}}),
            );
        }
        let id = self.next_sign_in.replace(self.next_sign_in.get() + 1);
        self.sign_ins.borrow_mut().push((id, request));
        let challenge = &params["authChallenge"];
        self.say(ViewEvent::AuthRequired {
            id,
            origin: text(&challenge["origin"]),
            realm: text(&challenge["realm"]),
        });
    }

    fn dialog(&self, params: &Value) {
        if self.spec.sandbox.is_some() {
            return self.tell("Page.handleJavaScriptDialog", json!({"accept": false}));
        }
        self.say(ViewEvent::Painted(PageAsks::Dialog(Some(PageDialog {
            kind: text(&params["type"]),
            message: text(&params["message"]),
            text: text(&params["defaultPrompt"]),
        }))));
    }

    fn context(&self, own: bool, context: &Value, session: &str) {
        let Some(id) = context["id"].as_i64() else {
            return;
        };
        let ours = context["name"] == WORLD;
        if own && self.is_main(&context["auxData"]["frameId"]) {
            let mut place = self.place.borrow_mut();
            if ours {
                place.world = Some(id);
            } else if context["auxData"]["isDefault"] == true {
                place.main = Some(id);
            }
        }
        if ours && self.muted.get() {
            self.browser()
                .tell("Runtime.evaluate", mute_call(id, true), Some(session));
        }
    }

    /// A script posted something: ours from its world, or a sandboxed page.
    fn posted(&self, own: bool, params: &Value) {
        let payload = text(&params["payload"]);
        if params["name"] == "__ochreIpc" {
            // Its frames have the name too; only the page itself is heard.
            let main = self.place.borrow().main;
            if own && main.is_some() && params["executionContextId"].as_i64() == main {
                self.say(ViewEvent::Page(payload));
            }
            return;
        }
        let Ok(said) = serde_json::from_str::<Value>(&payload) else {
            return;
        };
        let asks = match said["t"].as_str() {
            Some("favicon") if self.spec.sandbox.is_none() => {
                return self.say(ViewEvent::Favicon(text(&said["href"])));
            }
            Some("title") if self.spec.sandbox.is_none() => {
                return self.say(ViewEvent::Title(text(&said["title"])));
            }
            Some("cursor") => PageAsks::Cursor(text(&said["shape"])),
            Some("copy") => PageAsks::Copied(text(&said["text"])),
            Some("menu") => PageAsks::Menu(MenuTarget {
                link: said["link"]
                    .as_str()
                    .filter(|l| !l.is_empty())
                    .map(str::to_owned),
                editable: said["editable"] == true,
                selection: said["selection"] == true,
            }),
            _ => return,
        };
        self.say(ViewEvent::Painted(asks));
    }

    /// Runs `call` in our script's world of the main frame.
    fn run(&self, call: String, then: impl FnOnce(&Rc<Page>, Value) + 'static) {
        let (own, world) = {
            let place = self.place.borrow();
            (place.own.clone(), place.world)
        };
        let Some(world) = world else {
            if let Some(me) = self.me.upgrade() {
                then(&me, Value::Null);
            }
            return;
        };
        self.ask(
            "Runtime.evaluate",
            json!({"expression": call, "contextId": world, "returnByValue": true, "userGesture": true}),
            own.as_deref(),
            |page, answer| {
                then(
                    page,
                    answer.map_or(Value::Null, |a| a["result"]["value"].clone()),
                );
            },
        );
    }

    // --- input -------------------------------------------------------------------------------

    fn send_input(&self, input: &Input) {
        let held = self.pointer.borrow().held;
        if let Some((method, params)) = input::command(input, self.look.get().points(), held) {
            self.tell(method, params);
        }
    }

    /// Sends the newest move and the turns since the last answer. One at a time, so a page that
    /// is slow gets fewer of them instead of a queue it works off after the hand has stopped.
    fn flow(&self) {
        let next = {
            let mut pointer = self.pointer.borrow_mut();
            if pointer.busy {
                return;
            }
            let next = pointer.moved.take().or_else(|| pointer.turned.take());
            pointer.busy = next.is_some();
            next
        };
        let Some(next) = next else {
            return;
        };
        let (held, dragging) = {
            let pointer = self.pointer.borrow();
            (pointer.held, pointer.dragging.clone())
        };
        let command = match (&next, dragging) {
            (Input::Move { x, y, mods }, Some(data)) => {
                Some(self.drag("dragOver", (*x, *y), *mods, &data))
            }
            _ => input::command(&next, self.look.get().points(), held),
        };
        let own = self.place.borrow().own.clone();
        if let Some((method, params)) = command {
            self.ask(method, params, own.as_deref(), |page, _| {
                page.pointer.borrow_mut().busy = false;
                page.flow();
            });
        }
    }

    /// Sends what waits in [`Self::flow`] at once: a press follows it.
    fn catch_up(&self) {
        let (moved, turned) = {
            let mut pointer = self.pointer.borrow_mut();
            (pointer.moved.take(), pointer.turned.take())
        };
        for input in [moved, turned].iter().flatten() {
            self.send_input(input);
        }
    }

    fn take_input(&self, input: Input) {
        if let Some(held) = self.pasting.borrow_mut().as_mut()
            && !matches!(input, Input::Move { .. })
        {
            return held.push_back(input);
        }
        match input {
            Input::Move { x, y, .. } => {
                let mut pointer = self.pointer.borrow_mut();
                pointer.at = (x, y);
                pointer.moved = Some(input);
                drop(pointer);
                self.when_ready(|page| page.flow());
            }
            Input::Wheel { x, y, dx, dy, mods } => {
                self.say(ViewEvent::Input);
                let mut pointer = self.pointer.borrow_mut();
                let (was_x, was_y) = match pointer.turned {
                    Some(Input::Wheel { dx, dy, .. }) => (dx, dy),
                    _ => (0.0, 0.0),
                };
                pointer.turned = Some(Input::Wheel {
                    x,
                    y,
                    dx: dx + was_x,
                    dy: dy + was_y,
                    mods,
                });
                drop(pointer);
                self.when_ready(|page| page.flow());
            }
            Input::Button {
                x,
                y,
                button,
                down,
                mods,
                ..
            } => {
                self.catch_up();
                self.pointer.borrow_mut().at = (x, y);
                if down {
                    self.say(ViewEvent::Input);
                    self.pointer.borrow_mut().held = Some(button);
                } else {
                    let mut pointer = self.pointer.borrow_mut();
                    pointer.held = None;
                    let dropped = pointer.dragging.take();
                    drop(pointer);
                    if let Some(data) = dropped {
                        let (method, params) = self.drag("drop", (x, y), mods, &data);
                        self.tell(method, params);
                    }
                }
                self.send_input(&input);
            }
            Input::Key(ref key) => {
                if key.down {
                    self.say(ViewEvent::Input);
                }
                self.send_input(&input);
            }
            Input::Paste(text) => {
                *self.pasting.borrow_mut() = Some(VecDeque::new());
                let call = script_call("__ochreClipboard", &[text.as_str().into()]);
                self.when_ready(|page| {
                    page.run(call, move |page, done| {
                        if done == true {
                            for down in [true, false] {
                                page.paste_key(down);
                            }
                        } else {
                            page.send_input(&Input::Text(text));
                        }
                        for input in page.pasting.take().unwrap_or_default() {
                            page.take_input(input);
                        }
                    });
                });
            }
            Input::Focus(on) => {
                self.tell("Emulation.setFocusEmulationEnabled", json!({"enabled": on}));
                self.say(ViewEvent::Focus(on));
            }
            Input::Compose { .. } | Input::Text(_) => {
                self.say(ViewEvent::Input);
                self.send_input(&input);
            }
        }
    }

    fn paste_key(&self, down: bool) {
        let key = KeyStroke {
            key: "v".to_owned(),
            code: "KeyV".to_owned(),
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
            down,
            repeat: false,
        };
        if let Some((method, mut params)) = input::command(&Input::Key(key), 1.0, None) {
            if down {
                params["commands"] = json!(["paste"]);
            }
            self.tell(method, params);
        }
    }

    fn drag(&self, kind: &str, at: (f32, f32), mods: Mods, data: &Value) -> (&'static str, Value) {
        let points = self.look.get().points();
        (
            "Input.dispatchDragEvent",
            json!({"type": kind, "x": at.0 / points, "y": at.1 / points, "data": data,
                "modifiers": input::bits(mods)}),
        )
    }

    fn drag_began(&self, params: Value) {
        let data = params["data"].clone();
        let at = self.pointer.borrow().at;
        let (method, enter) = self.drag("dragEnter", at, Mods::default(), &data);
        self.tell(method, enter);
        let mut pointer = self.pointer.borrow_mut();
        pointer.dragging = Some(data);
        // The move that began the drag gets no answer.
        pointer.busy = false;
        drop(pointer);
        self.flow();
    }
}

fn media(scheme: &str) -> Value {
    let features = if scheme.is_empty() {
        json!([])
    } else {
        json!([{"name": "prefers-color-scheme", "value": scheme}])
    };
    json!({"features": features})
}

fn mute_call(world: i64, on: bool) -> Value {
    json!({"expression": script_call("__ochreMute", &[on.into()]), "contextId": world})
}

/// A script call with its arguments as JSON.
fn script_call(name: &str, args: &[Value]) -> String {
    let args: Vec<String> = args.iter().map(ToString::to_string).collect();
    format!("{name}({})", args.join(", "))
}

/// The page as its owner holds it; dropping it closes the page.
pub struct PageView(pub Rc<Page>);

impl Drop for PageView {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl View for PageView {
    fn set_bounds(&self, bounds: Bounds, scale: f32) {
        self.0.change(|look| {
            look.bounds = bounds;
            look.scale = scale;
        });
    }
    fn set_visible(&self, visible: bool) {
        self.0.change(|look| look.visible = visible);
    }
    fn load_url(&self, url: &str) {
        self.0.navigate(url);
    }
    fn go_back(&self) {
        self.0.step(-1);
    }
    fn go_forward(&self) {
        self.0.step(1);
    }
    fn reload(&self) {
        if self.0.browser().ended() {
            let url = self.0.asked.borrow().clone();
            return self.0.navigate(&url);
        }
        self.0.tell("Page.reload", json!({}));
    }
    fn stop(&self) {
        self.0.tell("Page.stopLoading", json!({}));
    }
    fn evaluate(&self, script: &str) {
        self.0
            .tell("Runtime.evaluate", json!({"expression": script}));
    }
    fn url(&self) -> Option<String> {
        self.0.url.borrow().clone()
    }
    fn can_go_back(&self) -> bool {
        self.0.trail.borrow().at > 0
    }
    fn can_go_forward(&self) -> bool {
        let trail = self.0.trail.borrow();
        trail.at + 1 < trail.ids.len()
    }
    fn set_zoom(&self, factor: f64) {
        self.0.change(|look| look.zoom = factor);
    }
    fn set_color_scheme(&self, scheme: &str) {
        scheme.clone_into(&mut self.0.scheme.borrow_mut());
        let params = media(scheme);
        self.0.when_ready(move |page| {
            let public = page.place.borrow().public.clone();
            page.browser()
                .tell("Emulation.setEmulatedMedia", params, public.as_deref());
        });
    }
    fn set_device(&self, device: Option<(u32, u32, f32)>) {
        self.0.change(|look| look.device = device);
    }
    fn hard_reload(&self) {
        self.0.tell("Page.reload", json!({"ignoreCache": true}));
    }
    fn set_muted(&self, muted: bool) {
        if self.0.muted.replace(muted) != muted {
            self.0.when_ready(move |page| {
                page.run(script_call("__ochreMute", &[muted.into()]), |_, _| {});
            });
        }
    }
    /// The browser's own developer tools need a window of the browser's.
    fn open_devtools(&self) {}
    fn clear_cookies(&self) {
        self.0.tell("Network.clearBrowserCookies", json!({}));
    }
    fn clear_cache(&self) {
        self.0.tell("Network.clearBrowserCache", json!({}));
    }
    fn find(&self, text: &str, forward: bool, new_session: bool) {
        let call = script_call(
            "__ochreFind",
            &[text.into(), forward.into(), new_session.into()],
        );
        self.0.when_ready(|page| {
            page.run(call, |page, found| {
                let count = |i: usize| found[i].as_u64().unwrap_or(0) as u32;
                page.say(ViewEvent::FindResult {
                    active: count(0),
                    matches: count(1),
                });
            });
        });
    }
    fn stop_find(&self) {
        self.0
            .when_ready(|page| page.run(script_call("__ochreStopFind", &[]), |_, _| {}));
    }
    fn cdp_send(&self, method: &str, params: Value, session: Option<&str>, reply: CdpReply) {
        if self.0.browser().ended() {
            return reply(Err("the browser has ended".to_owned()));
        }
        let (method, session) = (method.to_owned(), session.map(str::to_owned));
        self.0.when_ready(move |page| {
            let session = session.or_else(|| page.place.borrow().public.clone());
            let own = page.place.borrow().own.clone();
            let reply = match own.filter(|_| method == "Page.captureScreenshot") {
                Some(own) => {
                    let frames = page.browser().frames().clone();
                    frames.capture(&own);
                    Box::new(move |answer| {
                        frames.captured(&own);
                        reply(answer);
                    })
                }
                None => reply,
            };
            page.browser()
                .call(&method, params, session.as_deref(), reply);
        });
    }
    fn cdp_subscribe(&self, event: &str, handler: CdpEventHandler) {
        self.0
            .handlers
            .borrow_mut()
            .push((event.to_owned(), handler));
    }
    /// The page has no window to move; whoever shows it paints it.
    fn move_to(&self, _parent: &ParentWindow) {}
    fn answer_auth(&self, id: u64, credentials: Option<(String, String)>) {
        let request = {
            let mut open = self.0.sign_ins.borrow_mut();
            let Some(at) = open.iter().position(|(i, _)| *i == id) else {
                return;
            };
            open.remove(at).1
        };
        let response = match credentials {
            Some((user, password)) => {
                json!({"response": "ProvideCredentials", "username": user, "password": password})
            }
            None => json!({"response": "CancelAuth"}),
        };
        self.0.tell(
            "Fetch.continueWithAuth",
            json!({"requestId": request, "authChallengeResponse": response}),
        );
    }
    fn focus(&self) {
        self.0.say(ViewEvent::Painted(PageAsks::Focus));
    }
    /// The keyboard follows the UI's own focus.
    fn focus_parent(&self) {}
    fn deliver_pending(&self) {}

    fn paint_to(&self, sink: FrameSink) -> bool {
        *self.0.paint.borrow_mut() = Some(sink);
        self.0.arrange();
        true
    }
    fn input(&self, input: Input) {
        self.0.take_input(input);
    }
    fn answer_dialog(&self, agreed: bool, text: &str) {
        self.0.tell(
            "Page.handleJavaScriptDialog",
            json!({"accept": agreed, "promptText": text}),
        );
    }
    fn choose_files(&self, files: Vec<PathBuf>) {
        if let Some((session, node)) = self.0.files_for.take()
            && !files.is_empty()
        {
            self.0.browser().tell(
                "DOM.setFileInputFiles",
                json!({"files": files, "backendNodeId": node}),
                Some(&session),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(width: f32, height: f32, scale: f32, zoom: f64) -> Look {
        Look {
            bounds: Bounds {
                x: 10.0,
                y: 10.0,
                width,
                height,
            },
            scale,
            zoom,
            device: None,
            visible: true,
        }
    }

    #[test]
    fn a_page_draws_at_the_size_it_is_shown() {
        assert_eq!(look(700.0, 500.0, 1.5, 1.0).geometry(), (700, 500, 1.5));
        // A part of a CSS pixel at the edge is drawn and cut, not stretched.
        assert_eq!(look(700.4, 500.0, 1.25, 1.0).geometry(), (701, 500, 1.25));
        assert_eq!(look(600.0, 300.0, 2.0, 1.5).geometry(), (400, 200, 3.0));
        assert_eq!(look(0.0, 0.0, 0.0, 0.0).geometry(), (1, 1, 1.0));
    }

    #[test]
    fn a_device_keeps_its_size_and_shrinks_to_fit() {
        let phone = Look {
            device: Some((780, 1688, 0.5)),
            ..look(390.0, 844.0, 1.5, 2.0)
        };
        assert_eq!(phone.geometry(), (390, 844, 1.5));
        assert_eq!(phone.points(), 1.0);
    }

    #[test]
    fn script_arguments_cannot_leave_their_quotes() {
        assert_eq!(
            script_call("f", &["\"); alert(1); (\"".into(), true.into()]),
            r#"f("\"); alert(1); (\"", true)"#
        );
    }
}
