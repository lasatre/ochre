//! Drives the capture view over the DevTools protocol (T3's `headlessChrome.ts`): the page is
//! served from a made-up origin by request interception, so it runs with an address of its own
//! and the main frame cannot leave it; a measure loads it at each width, a preview loads it at
//! one and takes a screenshot.
//!
//! The view itself belongs to the window (`ochre-ui`); this module is plain async Rust over a
//! [`PageLink`], like the agent browser tools.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast};

use crate::link::{CdpEvent, PageLink};

/// The made-up origin pages are served from; browser-only `.localhost` permits secure contexts
/// and HTTP resources.
pub const PAGE_ORIGIN: &str = "http://ochre-page.localhost";
pub const PAGE_URL: &str = "http://ochre-page.localhost/page.html";
const PAGE_NAME: &str = "page.html";
const VIEWPORT_HEIGHT: u32 = 800;
pub const MAX_CAPTURE_HEIGHT: u32 = 4_000;
pub const CAPTURE_TIMEOUT: Duration = Duration::from_secs(20);
pub const MEASURE_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_CONSOLE_MESSAGES: usize = 20;
const MAX_CONSOLE_TEXT_CHARS: usize = 500;

/// Whether a person is using the page right now: it has the keyboard and a press or key of theirs
/// is recent. Asked in a world of its own, so the page's scripts cannot change the answer; a
/// message the page posts by itself, with no one at the page, is told apart this way. A page the
/// host navigated to counts as activated (a browser-started navigation carries a gesture) for
/// its first seconds, so nothing counts before the document is 5.5 s old.
pub async fn user_is_active(link: &Arc<dyn PageLink>) -> bool {
    let Ok(tree) = call(link, "Page.getFrameTree", json!({})).await else {
        return false;
    };
    let Some(frame) = tree["frameTree"]["frame"]["id"].as_str() else {
        return false;
    };
    let Ok(world) = call(
        link,
        "Page.createIsolatedWorld",
        json!({"frameId": frame, "worldName": "ochre-host"}),
    )
    .await
    else {
        return false;
    };
    let Some(context) = world["executionContextId"].as_i64() else {
        return false;
    };
    let answer = call(
        link,
        "Runtime.evaluate",
        json!({
            "expression": "document.hasFocus() && navigator.userActivation.isActive && performance.now() > 5500",
            "contextId": context,
            "returnByValue": true,
        }),
    )
    .await;
    answer.is_ok_and(|answer| answer["result"]["value"] == true)
}

/// The binding an MCP app's page posts its messages through (`Runtime.addBinding`): the page is
/// the top document of a view, so the host reads its `postMessage` calls from the protocol.
pub const IPC_BINDING: &str = "ochreIpc";

// Makes `window.parent` a stand-in whose `postMessage` reaches the host, and gives the host a way
// to deliver a message the app's listeners see as coming from it (`source` is the stand-in, so
// the MCP Apps SDK's check on the sender passes). Runs before the page's scripts.
const APP_SHIM: &str = r#"(function(){if(window.self!==window.top)return;var post=window.ochreIpc;var parent={postMessage:function(message){try{(post||window.ochreIpc)(JSON.stringify(message));}catch(e){}}};try{Object.defineProperty(window,"parent",{value:parent,configurable:true});}catch(e){}window.__ochreDeliver=function(message){var event=new MessageEvent("message",{data:message,origin:location.origin});try{Object.defineProperty(event,"source",{value:parent});}catch(e){}window.dispatchEvent(event);};})();"#;
/// The most one page message may carry before it is dropped unread.
const MAX_IPC_BYTES: usize = 4 * 1024 * 1024;

/// The protocol events a capture reads; the window subscribes the view to them.
pub const EVENTS: [&str; 8] = [
    "Runtime.bindingCalled",
    "Runtime.consoleAPICalled",
    "Runtime.exceptionThrown",
    "Log.entryAdded",
    "Page.lifecycleEvent",
    "Page.javascriptDialogOpening",
    "Fetch.requestPaused",
    "Page.loadEventFired",
];

// Wait for fonts and two paint frames to capture late layout.
const SETTLE: &str = "document.fonts.ready.then(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true)))))";
// scrollHeight is at least viewport height; use the root box for shorter pages.
const MEASURE: &str = "(() => { const root = document.documentElement; return root.scrollHeight > root.clientHeight ? root.scrollHeight : root.getBoundingClientRect().height; })()";
// Previews have no use for WebRTC, whose ICE servers can make the browser resolve names outside
// the proxy. Runs before page scripts in every frame.
const NO_WEBRTC: &str = "delete window.RTCPeerConnection; delete window.webkitRTCPeerConnection;";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleMessage {
    pub level: &'static str,
    pub text: String,
}

fn clip(text: &str) -> String {
    if text.encode_utf16().count() <= MAX_CONSOLE_TEXT_CHARS {
        return text.to_owned();
    }
    let mut units = 0;
    let head: String = text
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= MAX_CONSOLE_TEXT_CHARS
        })
        .collect();
    format!("{head}…")
}

fn object_text(object: &Value) -> String {
    if let Some(text) = object["value"].as_str() {
        return text.to_owned();
    }
    if let Some(description) = object["description"].as_str() {
        return description.to_owned();
    }
    match object.get("value") {
        None => object["type"].as_str().unwrap_or_default().to_owned(),
        Some(value) => value.to_string(),
    }
}

/// `format` cut into plain text and placeholders, last first, to be popped in order.
fn format_tokens(format: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let (mut plain, mut at) = (0, 0);
    let bytes = format.as_bytes();
    while at + 1 < bytes.len() {
        if bytes[at] == b'%' && b"%sdifoOc".contains(&bytes[at + 1]) {
            tokens.push(format[plain..at].to_owned());
            tokens.push(format[at..at + 2].to_owned());
            at += 2;
            plain = at;
        } else {
            at += 1;
        }
    }
    tokens.push(format[plain..].to_owned());
    tokens.reverse();
    tokens
}

/// Chrome sends a format string and its values apart; `%c` only styles the text.
fn console_args_text(args: &[Value]) -> String {
    let join = |values: &[Value]| values.iter().map(object_text).collect::<Vec<_>>().join(" ");
    let Some((first, mut rest)) = args.split_first().filter(|(f, _)| f["type"] == "string") else {
        return join(args);
    };
    let mut text = String::new();
    let mut tokens = format_tokens(&object_text(first));
    while let Some(token) = tokens.pop() {
        let placeholder = matches!(
            token.as_str(),
            "%s" | "%d" | "%i" | "%f" | "%o" | "%O" | "%c"
        );
        if token == "%%" {
            text.push('%');
        } else if !placeholder {
            text.push_str(&token);
        } else if let Some((value, after)) = rest.split_first() {
            rest = after;
            match token.as_str() {
                // Text filled in by `%s` can hold placeholders of its own.
                "%s" => tokens.extend(format_tokens(&object_text(value))),
                "%c" => {}
                _ => text.push_str(&object_text(value)),
            }
        } else {
            text.push_str(&token);
        }
    }
    if !rest.is_empty() {
        text = format!("{text} {}", join(rest));
    }
    text
}

fn console_level(kind: &str) -> Option<&'static str> {
    Some(match kind {
        // Chrome sends a count's or a timer's label already formatted with its number.
        "log" | "debug" | "dir" | "dirxml" | "table" | "trace" | "count" | "timeEnd" => "log",
        "info" => "info",
        "warning" => "warning",
        "error" | "assert" => "error",
        _ => return None,
    })
}

/// T3's `consoleMessageFromEvent`.
pub fn console_message(method: &str, params: &Value) -> Option<ConsoleMessage> {
    match method {
        "Runtime.consoleAPICalled" => {
            let kind = params["type"].as_str()?;
            let level = console_level(kind)?;
            let args = params["args"].as_array()?;
            // `console.dir` shows a value as it is, never as a format string.
            let text = if kind == "dir" {
                args.iter().map(object_text).collect::<Vec<_>>().join(" ")
            } else {
                console_args_text(args)
            };
            Some(ConsoleMessage { level, text })
        }
        "Runtime.exceptionThrown" => {
            let details = &params["exceptionDetails"];
            let exception = &details["exception"];
            let text = match exception["description"].as_str() {
                Some(description) => description.to_owned(),
                // A thrown string, boolean, null or undefined has no description.
                None => {
                    let text = details["text"].as_str()?;
                    if exception.is_object() {
                        format!("{text} {}", object_text(exception))
                    } else {
                        text.to_owned()
                    }
                }
            };
            Some(ConsoleMessage {
                level: "error",
                text,
            })
        }
        "Log.entryAdded" => {
            let entry = &params["entry"];
            let level = match entry["level"].as_str()? {
                "error" => "error",
                "warning" => "warning",
                _ => return None,
            };
            let text = entry["text"].as_str()?;
            Some(ConsoleMessage {
                level,
                text: match entry["url"].as_str().filter(|u| !u.is_empty()) {
                    Some(url) => format!("{text} {url}"),
                    None => text.to_owned(),
                },
            })
        }
        _ => None,
    }
}

#[derive(Default)]
struct State {
    /// The page the next request for [`PAGE_URL`] gets.
    body: Option<Arc<String>>,
    main_frame: String,
    /// Where a page's messages go, once an app bridge is installed.
    ipc: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    /// The shim's script id, to take it out again.
    shim: Option<String>,
    /// Set when the page's main frame tried to go elsewhere and was held where it is.
    left: Option<tokio::sync::watch::Sender<bool>>,
    console: Vec<ConsoleMessage>,
    omitted: usize,
    loaded: HashSet<String>,
}

/// One capture of the shared view: the protocol link and what the page raised on it.
pub struct Capturer {
    link: Arc<dyn PageLink>,
    state: Arc<Mutex<State>>,
    changed: Arc<Notify>,
    pump: tokio::task::JoinHandle<()>,
}

fn locked(state: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

async fn call(link: &Arc<dyn PageLink>, method: &str, params: Value) -> Result<Value, String> {
    link.send(method, params).await
}

/// Answers the page's requests: its own address gets the page, subframes may show other sites,
/// the main frame stays where it is, and nothing else on the made-up origin exists.
async fn on_request(link: &Arc<dyn PageLink>, state: &Mutex<State>, params: &Value) {
    let Some(request_id) = params["requestId"].as_str() else {
        return;
    };
    let url = params["request"]["url"]
        .as_str()
        .unwrap_or_default()
        .split('#')
        .next()
        .unwrap_or_default();
    let body = locked(state).body.clone();
    if url == PAGE_URL
        && let Some(body) = body
    {
        let encoded = base64::engine::general_purpose::STANDARD.encode(body.as_bytes());
        let _ = call(
            link,
            "Fetch.fulfillRequest",
            json!({
                "requestId": request_id,
                "responseCode": 200,
                "responseHeaders": [{"name": "Content-Type", "value": "text/html; charset=utf-8"}],
                "body": encoded,
            }),
        )
        .await;
        return;
    }
    // A browser asks every page for an icon; none is no news, not a console error.
    if url == format!("{PAGE_ORIGIN}/favicon.ico") {
        let _ = call(
            link,
            "Fetch.fulfillRequest",
            json!({"requestId": request_id, "responseCode": 204}),
        )
        .await;
        return;
    }
    let frame = params["frameId"].as_str().unwrap_or_default();
    let document = params["resourceType"] == "Document";
    let other_site_frame = document
        && frame != locked(state).main_frame
        && !url.starts_with(&format!("{PAGE_ORIGIN}/"));
    let _ = if other_site_frame {
        call(
            link,
            "Fetch.continueRequest",
            json!({"requestId": request_id}),
        )
        .await
    } else if document {
        // The page tried to go elsewhere. No Content leaves the page where it is, where an
        // error would replace it.
        if frame == locked(state).main_frame
            && let Some(left) = &locked(state).left
        {
            let _ = left.send(true);
        }
        call(
            link,
            "Fetch.fulfillRequest",
            json!({"requestId": request_id, "responseCode": 204}),
        )
        .await
    } else {
        call(
            link,
            "Fetch.failRequest",
            json!({"requestId": request_id, "errorReason": "AccessDenied"}),
        )
        .await
    };
}

impl Capturer {
    /// Opens a capture on the view: its protocol domains on, interception on.
    pub async fn open(link: Arc<dyn PageLink>) -> Result<Self, String> {
        let state: Arc<Mutex<State>> = Arc::default();
        let changed = Arc::new(Notify::new());
        let mut events = link.events();
        let pump = {
            let (link, state, changed) = (link.clone(), state.clone(), changed.clone());
            tokio::spawn(async move {
                loop {
                    let event = match events.recv().await {
                        Ok(event) => event,
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    };
                    handle_event(&link, &state, &changed, event).await;
                }
            })
        };
        let capturer = Self {
            link,
            state,
            changed,
            pump,
        };
        capturer.setup().await?;
        Ok(capturer)
    }

    async fn setup(&self) -> Result<(), String> {
        let link = &self.link;
        for domain in ["Page.enable", "Runtime.enable", "Log.enable"] {
            call(link, domain, json!({})).await?;
        }
        call(
            link,
            "Page.setLifecycleEventsEnabled",
            json!({"enabled": true}),
        )
        .await?;
        // A page that is not shown is not painted: pretend the view is focused and live.
        let _ = call(
            link,
            "Emulation.setFocusEmulationEnabled",
            json!({"enabled": true}),
        )
        .await;
        call(
            link,
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source": NO_WEBRTC, "runImmediately": true}),
        )
        .await?;
        // Intercept the page and all document navigations, to keep the main frame on it.
        call(
            link,
            "Fetch.enable",
            json!({"patterns": [
                {"urlPattern": format!("{PAGE_ORIGIN}/*")},
                {"urlPattern": "*", "resourceType": "Document"},
            ]}),
        )
        .await?;
        let tree = call(link, "Page.getFrameTree", json!({})).await?;
        locked(&self.state).main_frame = tree["frameTree"]["frame"]["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        Ok(())
    }

    /// Loads `html` at `width` as the page `fragment` themes, and says how tall it is. A fresh
    /// document each time, since pages may lay out only at load.
    pub async fn load(
        &self,
        html: Arc<String>,
        width: u32,
        dark: bool,
        fragment: &str,
    ) -> Result<u32, String> {
        let link = &self.link;
        self.prefer_scheme(dark).await?;
        call(
            link,
            "Emulation.setDeviceMetricsOverride",
            json!({"width": width, "height": VIEWPORT_HEIGHT, "deviceScaleFactor": 1, "mobile": false}),
        )
        .await?;
        self.navigate(html, fragment).await?;
        call(
            link,
            "Runtime.evaluate",
            json!({"expression": SETTLE, "awaitPromise": true}),
        )
        .await?;
        let measured = call(
            link,
            "Runtime.evaluate",
            json!({"expression": MEASURE, "returnByValue": true}),
        )
        .await?;
        let height = measured["result"]["value"]
            .as_f64()
            .filter(|h| h.is_finite())
            .ok_or("the page's height could not be measured")?;
        Ok(height.ceil().max(0.0) as u32)
    }

    async fn prefer_scheme(&self, dark: bool) -> Result<(), String> {
        call(
            &self.link,
            "Emulation.setEmulatedMedia",
            json!({"features": [{"name": "prefers-color-scheme", "value": if dark { "dark" } else { "light" }}]}),
        )
        .await
        .map(|_| ())
    }

    /// Leaves for a blank page, then opens `html` as the page's own address with the theme in
    /// its fragment, and waits for it to load.
    async fn navigate(&self, html: Arc<String>, fragment: &str) -> Result<(), String> {
        let link = &self.link;
        // Leaving first makes the next address a new document, not a fragment move.
        call(link, "Page.navigate", json!({"url": "about:blank"})).await?;
        locked(&self.state).body = Some(html);
        let navigation = call(
            link,
            "Page.navigate",
            json!({"url": format!("{PAGE_URL}{fragment}")}),
        )
        .await?;
        if navigation["errorText"]
            .as_str()
            .is_some_and(|e| !e.is_empty())
        {
            return Err("the page could not be opened".to_owned());
        }
        let loader = navigation["loaderId"]
            .as_str()
            .ok_or("the page could not be opened")?
            .to_owned();
        loop {
            let notified = self.changed.notified();
            if locked(&self.state).loaded.contains(&loader) {
                break;
            }
            notified.await;
        }
        Ok(())
    }

    /// Lets the page post messages to the host (as the `window.parent` an MCP app expects) and
    /// returns them as they arrive. Installed for this capture only; [`Capturer::close`] takes it
    /// out, since the view is shared.
    pub async fn install_app_bridge(
        &self,
    ) -> Result<tokio::sync::mpsc::UnboundedReceiver<String>, String> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        locked(&self.state).ipc = Some(tx);
        call(
            &self.link,
            "Runtime.addBinding",
            json!({"name": IPC_BINDING}),
        )
        .await?;
        let added = call(
            &self.link,
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source": APP_SHIM}),
        )
        .await?;
        locked(&self.state).shim = added["identifier"].as_str().map(str::to_owned);
        Ok(rx)
    }

    /// Resolves when the page's main frame tries to leave its page (T3's "left its page"): it
    /// stays where it is, but it is no longer the app that was started.
    pub fn navigation_blocked(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let mut left = {
            let mut state = locked(&self.state);
            state
                .left
                .get_or_insert_with(|| tokio::sync::watch::channel(false).0)
                .subscribe()
        };
        async move {
            while !*left.borrow_and_update() {
                if left.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        }
    }

    /// Delivers a message to the app, as if its host had posted it.
    pub async fn post(&self, message: &Value) -> Result<(), String> {
        let expression = format!("window.__ochreDeliver&&window.__ochreDeliver({message})");
        call(
            &self.link,
            "Runtime.evaluate",
            json!({"expression": expression}),
        )
        .await
        .map(|_| ())
    }

    /// The value of a script the page runs, by value.
    pub async fn eval(&self, expression: &str) -> Result<Value, String> {
        let answer = call(
            &self.link,
            "Runtime.evaluate",
            json!({"expression": expression, "returnByValue": true, "awaitPromise": true}),
        )
        .await?;
        Ok(answer["result"]["value"].clone())
    }

    /// Whether a person is using the page right now (see [`user_is_active`]).
    pub async fn user_is_active(&self) -> bool {
        user_is_active(&self.link).await
    }

    /// Sizes the view like a frame `width` wide and `height` tall.
    pub async fn set_frame(&self, width: u32, height: u32) -> Result<(), String> {
        call(
            &self.link,
            "Emulation.setDeviceMetricsOverride",
            json!({"width": width, "height": height, "deviceScaleFactor": 1, "mobile": false}),
        )
        .await
        .map(|_| ())
    }

    /// Opens `html` in a frame `width` wide and waits for its load, with no measuring: an app
    /// sizes itself by telling the host.
    pub async fn open_app(
        &self,
        html: Arc<String>,
        width: u32,
        dark: bool,
        fragment: &str,
    ) -> Result<(), String> {
        self.prefer_scheme(dark).await?;
        self.set_frame(width, VIEWPORT_HEIGHT).await?;
        self.navigate(html, fragment).await
    }

    /// Shows `html` in the view as it is sized, for a person to use: the page's own scrolling,
    /// links and images. The capturer keeps serving the page until it is closed.
    pub async fn show(&self, html: Arc<String>, dark: bool, fragment: &str) -> Result<(), String> {
        self.prefer_scheme(dark).await?;
        self.navigate(html, fragment).await
    }

    /// The loaded page's top `height` pixels as a base64 PNG.
    pub async fn screenshot(&self, width: u32, height: u32) -> Result<String, String> {
        self.screenshot_scaled(width, height, 1.0).await
    }

    /// The same at `scale` pixels per CSS pixel, so text stays sharp on a dense display.
    pub async fn screenshot_scaled(
        &self,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<String, String> {
        let shot = call(
            &self.link,
            "Page.captureScreenshot",
            json!({
                "format": "png",
                "captureBeyondViewport": true,
                "clip": {"x": 0, "y": 0, "width": width, "height": height, "scale": scale},
            }),
        )
        .await?;
        shot["data"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "Page.captureScreenshot returned an unexpected result".to_owned())
    }

    /// What the page logged, with a note when it logged more than is kept.
    pub fn console(&self) -> Vec<ConsoleMessage> {
        let state = locked(&self.state);
        let mut messages = state.console.clone();
        if state.omitted > 0 {
            messages.push(ConsoleMessage {
                level: "warning",
                text: format!("{} more console messages were omitted.", state.omitted),
            });
        }
        messages
    }

    /// Lets go of the page: interception off, the document gone.
    pub async fn close(self) {
        let shim = locked(&self.state).shim.take();
        if let Some(identifier) = shim {
            let _ = call(
                &self.link,
                "Page.removeScriptToEvaluateOnNewDocument",
                json!({"identifier": identifier}),
            )
            .await;
            let _ = call(
                &self.link,
                "Runtime.removeBinding",
                json!({"name": IPC_BINDING}),
            )
            .await;
        }
        let _ = call(&self.link, "Fetch.disable", json!({})).await;
        let _ = call(&self.link, "Page.navigate", json!({"url": "about:blank"})).await;
    }
}

impl Drop for Capturer {
    fn drop(&mut self) {
        self.pump.abort();
    }
}

async fn handle_event(
    link: &Arc<dyn PageLink>,
    state: &Mutex<State>,
    changed: &Notify,
    event: CdpEvent,
) {
    match event.method.as_str() {
        "Fetch.requestPaused" => on_request(link, state, &event.params).await,
        "Page.lifecycleEvent" => {
            if event.params["name"] == "load"
                && let Some(loader) = event.params["loaderId"].as_str()
            {
                locked(state).loaded.insert(loader.to_owned());
                changed.notify_waiters();
            }
        }
        // A page's alert would hold every call; it gets no answer.
        "Runtime.bindingCalled" => {
            if event.params["name"] == IPC_BINDING
                && let Some(payload) = event.params["payload"].as_str()
                && payload.len() <= MAX_IPC_BYTES
                && let Some(ipc) = &locked(state).ipc
            {
                let _ = ipc.send(payload.to_owned());
            }
        }
        "Page.javascriptDialogOpening" => {
            let _ = call(
                link,
                "Page.handleJavaScriptDialog",
                json!({"accept": false}),
            )
            .await;
        }
        method => {
            if let Some(message) = console_message(method, &event.params) {
                let mut state = locked(state);
                if state.console.len() >= MAX_CONSOLE_MESSAGES {
                    state.omitted += 1;
                } else {
                    state.console.push(ConsoleMessage {
                        level: message.level,
                        text: clip(&message.text.replace(PAGE_URL, PAGE_NAME)),
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::BoxFut;
    use std::collections::VecDeque;
    use tokio::sync::broadcast;

    /// A page that answers a scripted conversation: it logs what it was sent and raises the
    /// events a real page would.
    struct FakePage {
        sent: Mutex<Vec<(String, Value)>>,
        events: broadcast::Sender<CdpEvent>,
        heights: Mutex<VecDeque<f64>>,
    }

    impl FakePage {
        fn new(heights: &[f64]) -> Arc<Self> {
            Arc::new(Self {
                sent: Mutex::default(),
                events: broadcast::channel(256).0,
                heights: Mutex::new(heights.iter().copied().collect()),
            })
        }

        fn methods(&self) -> Vec<String> {
            self.sent
                .lock()
                .expect("lock")
                .iter()
                .map(|(m, _)| m.clone())
                .collect()
        }
    }

    impl PageLink for FakePage {
        fn send(&self, method: &str, params: Value) -> BoxFut<'_, Result<Value, String>> {
            self.sent
                .lock()
                .expect("lock")
                .push((method.to_owned(), params.clone()));
            let answer = match method {
                "Page.getFrameTree" => json!({"frameTree": {"frame": {"id": "main"}}}),
                "Page.navigate" if params["url"] == "about:blank" => json!({"loaderId": "blank"}),
                "Page.navigate" => {
                    let events = self.events.clone();
                    // The page loads, and asks for itself first.
                    let _ = events.send(CdpEvent {
                        method: "Fetch.requestPaused".into(),
                        params: json!({"requestId": "r1", "request": {"url": PAGE_URL}, "frameId": "main", "resourceType": "Document"}),
                    });
                    let _ = events.send(CdpEvent {
                        method: "Runtime.consoleAPICalled".into(),
                        params: json!({"type": "log", "args": [{"type": "string", "value": "hello"}, {"type": "number", "value": 3, "description": "3"}]}),
                    });
                    let _ = events.send(CdpEvent {
                        method: "Page.lifecycleEvent".into(),
                        params: json!({"name": "load", "loaderId": "L1"}),
                    });
                    json!({"loaderId": "L1"})
                }
                "Runtime.evaluate" if params["expression"] == MEASURE => {
                    let height = self
                        .heights
                        .lock()
                        .expect("lock")
                        .pop_front()
                        .unwrap_or(10.0);
                    json!({"result": {"type": "number", "value": height}})
                }
                "Page.captureScreenshot" => json!({"data": "UE5H"}),
                _ => json!({}),
            };
            Box::pin(async move { Ok(answer) })
        }

        fn events(&self) -> broadcast::Receiver<CdpEvent> {
            self.events.subscribe()
        }
    }

    #[tokio::test]
    async fn a_page_loads_from_its_made_up_origin_and_is_measured() {
        let page = FakePage::new(&[412.2]);
        let capturer = Capturer::open(page.clone()).await.expect("open");
        let html = Arc::new("<!doctype html><p>hi</p>".to_owned());
        let height = capturer
            .load(html, 728, true, "#ochre-theme=x")
            .await
            .expect("load");
        assert_eq!(height, 413);
        let png = capturer.screenshot(728, 413).await.expect("shot");
        assert_eq!(png, "UE5H");
        let console = capturer.console();
        assert_eq!(
            console,
            [ConsoleMessage {
                level: "log",
                text: "hello 3".into()
            }]
        );
        capturer.close().await;
        let sent = page.sent.lock().expect("lock").clone();
        let fulfilled = sent
            .iter()
            .find(|(m, _)| m == "Fetch.fulfillRequest")
            .expect("the page is served by interception");
        assert_eq!(fulfilled.1["requestId"], "r1");
        let body = base64::engine::general_purpose::STANDARD
            .decode(fulfilled.1["body"].as_str().expect("body"))
            .expect("base64");
        assert_eq!(body, b"<!doctype html><p>hi</p>");
        let navigations: Vec<&str> = sent
            .iter()
            .filter(|(m, _)| m == "Page.navigate")
            .filter_map(|(_, p)| p["url"].as_str())
            .collect();
        assert_eq!(
            navigations,
            [
                "about:blank",
                "http://ochre-page.localhost/page.html#ochre-theme=x",
                "about:blank"
            ]
        );
        let metrics = sent
            .iter()
            .find(|(m, _)| m == "Emulation.setDeviceMetricsOverride")
            .expect("size");
        assert_eq!(metrics.1["width"], 728);
        assert!(page.methods().contains(&"Fetch.enable".to_owned()));
    }

    #[tokio::test]
    async fn other_requests_are_refused_and_subframes_may_go_elsewhere() {
        let page = FakePage::new(&[]);
        let capturer = Capturer::open(page.clone()).await.expect("open");
        let paused = |id: &str, url: &str, frame: &str, kind: &str| CdpEvent {
            method: "Fetch.requestPaused".into(),
            params: json!({"requestId": id, "request": {"url": url}, "frameId": frame, "resourceType": kind}),
        };
        for event in [
            paused(
                "f",
                "http://ochre-page.localhost/favicon.ico",
                "main",
                "Other",
            ),
            paused("a", "https://evil.test/", "main", "Document"),
            paused("b", "https://other.test/", "child", "Document"),
            paused("c", "http://ochre-page.localhost/secret", "main", "XHR"),
        ] {
            let _ = page.events.send(event);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let sent = page.sent.lock().expect("lock").clone();
        let answer = |id: &str| {
            sent.iter()
                .find(|(_, p)| p["requestId"] == id)
                .map(|(m, p)| (m.clone(), p["errorReason"].clone()))
        };
        assert_eq!(
            answer("a").map(|a| a.0),
            Some("Fetch.fulfillRequest".into()),
            "a main frame that tries to leave stays where it is"
        );
        assert_eq!(
            answer("b").map(|a| a.0),
            Some("Fetch.continueRequest".into())
        );
        assert_eq!(
            answer("c"),
            Some(("Fetch.failRequest".into(), json!("AccessDenied")))
        );
        capturer.close().await;
    }

    #[test]
    fn console_events_read_as_t3s_messages() {
        let exception = json!({"exceptionDetails": {"text": "Uncaught", "exception": {"type": "object", "description": "ReferenceError: x is not defined"}}});
        assert_eq!(
            console_message("Runtime.exceptionThrown", &exception),
            Some(ConsoleMessage {
                level: "error",
                text: "ReferenceError: x is not defined".into()
            })
        );
        let log = json!({"entry": {"level": "error", "text": "Failed to load resource", "url": "https://a.test/x.png"}});
        assert_eq!(
            console_message("Log.entryAdded", &log).map(|m| m.text),
            Some("Failed to load resource https://a.test/x.png".into())
        );
        let verbose = json!({"entry": {"level": "verbose", "text": "x"}});
        assert_eq!(console_message("Log.entryAdded", &verbose), None);
        let assert = json!({"type": "assert", "args": [{"type": "string", "value": "no"}]});
        assert_eq!(
            console_message("Runtime.consoleAPICalled", &assert).map(|m| m.level),
            Some("error")
        );
        assert_eq!(
            console_message(
                "Runtime.consoleAPICalled",
                &json!({"type": "startGroup", "args": []})
            ),
            None
        );
    }

    /// What each thrown value reads as: only an `Error` carries a description (T3 #62567).
    #[test]
    fn a_thrown_value_is_reported_with_the_exception() {
        let thrown = |exception: Value| {
            console_message(
                "Runtime.exceptionThrown",
                &json!({"exceptionDetails": {"text": "Uncaught", "exception": exception}}),
            )
            .map(|m| m.text)
        };
        for (exception, text) in [
            (json!({"type": "string", "value": "boom"}), "Uncaught boom"),
            (json!({"type": "boolean", "value": false}), "Uncaught false"),
            (
                json!({"type": "object", "subtype": "null", "value": null}),
                "Uncaught null",
            ),
            (json!({"type": "undefined"}), "Uncaught undefined"),
        ] {
            assert_eq!(thrown(exception).as_deref(), Some(text));
        }
    }

    #[test]
    fn counts_and_timers_are_reported() {
        for kind in ["count", "timeEnd"] {
            let params = json!({"type": kind, "args": [{"type": "string", "value": "a: 1"}]});
            assert_eq!(
                console_message("Runtime.consoleAPICalled", &params),
                Some(ConsoleMessage {
                    level: "log",
                    text: "a: 1".into()
                })
            );
        }
    }

    /// T3's cases for `consoleArgsText` (#63126), with the values as Chrome sends them: it has
    /// already made `%i`'s 7.9 a 7.
    #[test]
    fn format_strings_are_filled_as_the_console_does() {
        let text = |kind: &str, args: Value| {
            console_message(
                "Runtime.consoleAPICalled",
                &json!({"type": kind, "args": args}),
            )
            .map(|m| m.text)
            .unwrap_or_default()
        };
        let s = |value: &str| json!({"type": "string", "value": value});
        let n = |value: f64, shown: &str| json!({"type": "number", "value": value, "description": shown});
        assert_eq!(
            text("log", json!([s("%c Loaded"), s("color: green")])),
            " Loaded"
        );
        assert_eq!(
            text(
                "error",
                json!([
                    s("Invalid DOM property '%s'. Did you mean '%s'?%s"),
                    s("class"),
                    s("className"),
                    s(" at ul")
                ])
            ),
            "Invalid DOM property 'class'. Did you mean 'className'? at ul"
        );
        assert_eq!(
            text(
                "log",
                json!([
                    s("%d of %i rows, %f%%"),
                    n(3.0, "3"),
                    n(7.0, "7"),
                    n(42.5, "42.5"),
                    s("extra")
                ])
            ),
            "3 of 7 rows, 42.5% extra"
        );
        assert_eq!(text("log", json!([s("100% done %s")])), "100% done %s");
        assert_eq!(
            text(
                "log",
                json!([s("%s: %d"), s("%s"), s("item"), n(42.0, "42")])
            ),
            "item: 42"
        );
        assert_eq!(
            text(
                "dir",
                json!([s("literal %c"), {"type": "object", "description": "Object"}])
            ),
            "literal %c Object"
        );
        // Not a format string unless the first value is a string.
        assert_eq!(text("log", json!([n(1.0, "1"), s("%s")])), "1 %s");
    }

    #[test]
    fn long_console_text_is_clipped_on_a_character() {
        let text = format!("{}😀tail", "a".repeat(499));
        let clipped = clip(&text);
        assert_eq!(clipped, format!("{}…", "a".repeat(499)));
        assert_eq!(clip("short"), "short");
    }
}
