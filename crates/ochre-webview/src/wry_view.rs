//! The WebView2 factory: `wry` child webviews in the app window, one shared user data folder.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use raw_window_handle::RawWindowHandle;
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::{
    NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder,
    WebViewBuilderExtWindows, WebViewExtWindows,
};

use crate::auth::Auth;
use crate::cdp::Cdp;
use crate::{Bounds, CdpEventHandler, CdpReply, EventSink, View, ViewEvent, ViewFactory, ViewSpec};

pub use crate::ParentWindow;

/// The page's own scripts: report address changes, the icon and the shortcuts the UI owns.
const PAGE_SCRIPT: &str = r#"(() => {
  if (window.__ochre) return;
  window.__ochre = true;
  const post = (m) => { try { window.ipc.postMessage(m); } catch (e) {} };
  const nav = () => post('nav');
  for (const name of ['pushState', 'replaceState']) {
    const original = history[name];
    history[name] = function () { const r = original.apply(this, arguments); nav(); return r; };
  }
  let lastInput = 0;
  for (const type of ['pointerdown', 'keydown', 'wheel']) {
    addEventListener(type, (e) => {
      if (!e.isTrusted) return;
      const now = Date.now();
      if (now - lastInput < 250) return;
      lastInput = now;
      post('input');
    }, true);
  }
  addEventListener('focus', () => post('focus:1'));
  addEventListener('blur', () => post('focus:0'));
  addEventListener('popstate', nav);
  addEventListener('hashchange', nav);
  document.addEventListener('DOMContentLoaded', () => {
    if (!/^https?:/.test(location.protocol)) return;
    const link = document.querySelector('link[rel~="icon" i]');
    post('favicon:' + (link ? link.href : location.origin + '/favicon.ico'));
  });
  const find = { text: '', active: 0 };
  const countMatches = (text) => {
    const needle = text.toLowerCase();
    let total = 0;
    const walker = document.createTreeWalker(document.body || document.documentElement, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const parent = node.parentElement;
      if (!parent || /^(SCRIPT|STYLE|NOSCRIPT)$/.test(parent.tagName)) continue;
      const hay = node.nodeValue.toLowerCase();
      for (let at = hay.indexOf(needle); at !== -1; at = hay.indexOf(needle, at + needle.length)) total++;
    }
    return total;
  };
  window.__ochreFind = (text, forward, fresh) => {
    if (fresh || text !== find.text) { getSelection().removeAllRanges(); find.text = text; find.active = 0; }
    const total = countMatches(text);
    if (total === 0) { post('find:0/0'); return; }
    if (!window.find(text, false, !forward, true, false, false, false)) {
      getSelection().removeAllRanges();
      window.find(text, false, !forward, true, false, false, false);
    }
    find.active = forward ? (find.active % total) + 1 : ((find.active + total - 2) % total) + 1;
    post('find:' + find.active + '/' + total);
  };
  window.__ochreStopFind = () => { find.text = ''; find.active = 0; getSelection().removeAllRanges(); };
  const forwarded = new Set(__KEYS__);
  addEventListener('keydown', (e) => {
    if (!e.isTrusted) return;
    if (!(e.ctrlKey || e.metaKey || e.altKey)) return;
    const key = (e.key || '').toLowerCase();
    if (!key || key === 'control' || key === 'shift' || key === 'alt' || key === 'meta') return;
    const combo = [(e.ctrlKey || e.metaKey) ? 'mod' : '', e.altKey ? 'alt' : '', e.shiftKey ? 'shift' : '', key]
      .filter(Boolean).join('+');
    if (forwarded.has(combo)) {
      e.preventDefault();
      e.stopPropagation();
      post('key:' + combo);
    }
  }, true);
})();"#;

/// What the load probe asks a finished page: its address, then its text. Chromium's error page
/// has an address of its own and names the error in its text.
const PROBE: &str =
    "document.URL + '\\n' + (document.body ? document.body.innerText.slice(0, 2000) : '')";

pub struct WryFactory {
    parent: ParentWindow,
    /// One context, so one WebView2 environment, per profile folder.
    contexts: RefCell<HashMap<PathBuf, WebContext>>,
}

impl WryFactory {
    /// Views get their own profile folders from their [`ViewSpec`], never the user's Edge
    /// profile.
    pub fn new(parent: ParentWindow) -> Self {
        Self {
            parent,
            contexts: RefCell::new(HashMap::new()),
        }
    }
}

/// The webview sits in a shared slot so its own handlers can ask it questions; they hold the
/// slot weakly, so closing the view frees it.
struct WryView {
    cdp: Cdp,
    auth: Option<Auth>,
    slot: Rc<RefCell<Option<WebView>>>,
    /// Page texts the load probe read, waiting for the UI thread to turn them into events.
    probes: Arc<Mutex<Vec<String>>>,
    asked: Rc<RefCell<String>>,
    sink: EventSink,
}

impl WryView {
    fn with(&self, f: impl FnOnce(&WebView) -> wry::Result<()>) {
        if let Some(webview) = self.slot.borrow().as_ref() {
            f(webview).unwrap_or_default();
        }
    }
}

impl View for WryView {
    fn set_bounds(&self, bounds: Bounds, scale: f32) {
        self.with(|w| w.set_bounds(rect(bounds, scale)));
    }
    fn set_visible(&self, visible: bool) {
        self.with(|w| w.set_visible(visible));
    }
    fn load_url(&self, url: &str) {
        self.with(|w| w.load_url(url));
    }
    fn go_back(&self) {
        self.with(|w| w.go_back());
    }
    fn go_forward(&self) {
        self.with(|w| w.go_forward());
    }
    fn reload(&self) {
        self.with(|w| w.reload());
    }
    fn stop(&self) {
        self.with(|w| w.evaluate_script("window.stop()"));
    }
    fn evaluate(&self, script: &str) {
        self.with(|w| w.evaluate_script(script));
    }
    fn url(&self) -> Option<String> {
        self.slot.borrow().as_ref()?.url().ok()
    }
    fn can_go_back(&self) -> bool {
        self.slot
            .borrow()
            .as_ref()
            .is_some_and(|w| w.can_go_back().unwrap_or(false))
    }
    fn can_go_forward(&self) -> bool {
        self.slot
            .borrow()
            .as_ref()
            .is_some_and(|w| w.can_go_forward().unwrap_or(false))
    }
    fn set_zoom(&self, factor: f64) {
        self.with(|w| w.zoom(factor));
    }
    fn set_color_scheme(&self, scheme: &str) {
        self.cdp
            .call("Emulation.setEmulatedMedia", color_scheme_params(scheme));
    }
    fn set_device(&self, device: Option<(u32, u32, f32)>) {
        match device {
            Some(device) => self
                .cdp
                .call("Emulation.setDeviceMetricsOverride", device_params(device)),
            None => self.cdp.call(
                "Emulation.clearDeviceMetricsOverride",
                serde_json::json!({}),
            ),
        }
    }
    fn hard_reload(&self) {
        self.cdp
            .call("Page.reload", serde_json::json!({"ignoreCache": true}));
    }
    fn set_muted(&self, muted: bool) {
        self.cdp.set_muted(muted);
    }
    fn open_devtools(&self) {
        if let Some(webview) = self.slot.borrow().as_ref() {
            webview.open_devtools();
        }
    }
    fn clear_cookies(&self) {
        self.cdp
            .call("Network.clearBrowserCookies", serde_json::json!({}));
    }
    fn clear_cache(&self) {
        self.cdp
            .call("Network.clearBrowserCache", serde_json::json!({}));
    }
    fn find(&self, text: &str, forward: bool, new_session: bool) {
        let call = script_call(
            "__ochreFind",
            &[text.into(), forward.into(), new_session.into()],
        );
        self.with(|w| w.evaluate_script(&call));
    }
    fn stop_find(&self) {
        self.with(|w| w.evaluate_script(&script_call("__ochreStopFind", &[])));
    }
    fn cdp_send(
        &self,
        method: &str,
        params: serde_json::Value,
        session: Option<&str>,
        reply: CdpReply,
    ) {
        self.cdp.send(method, params, session, reply);
    }
    fn cdp_subscribe(&self, event: &str, handler: CdpEventHandler) {
        self.cdp.subscribe(event, handler).unwrap_or_default();
    }
    fn move_to(&self, parent: &ParentWindow) {
        let mut hwnd = None;
        parent(&mut |handle| {
            if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                hwnd = Some(win32.hwnd.get());
            }
        });
        if let Some(hwnd) = hwnd {
            self.with(|w| w.reparent(hwnd));
        }
    }
    fn answer_auth(&self, id: u64, credentials: Option<(String, String)>) {
        if let Some(auth) = &self.auth {
            auth.answer(id, credentials);
        }
    }
    fn focus(&self) {
        self.with(|w| w.focus());
    }
    fn focus_parent(&self) {
        self.with(|w| w.focus_parent());
    }
    fn deliver_pending(&self) {
        let texts = std::mem::take(&mut *self.probes.lock().unwrap_or_else(|p| p.into_inner()));
        for text in texts {
            let (page, body) = text.split_once('\n').unwrap_or((text.as_str(), ""));
            if page.starts_with("chrome-error:") {
                (self.sink)(ViewEvent::Failed {
                    url: self.asked.borrow().clone(),
                    description: crate::error_name(body),
                });
            }
        }
    }
}

fn rect(bounds: Bounds, scale: f32) -> Rect {
    let (x, y, width, height) = bounds.physical(scale);
    Rect {
        position: PhysicalPosition::new(x, y).into(),
        size: PhysicalSize::new(width, height).into(),
    }
}

/// The script with its forwarded shortcuts filled in.
fn page_script(keys: &[String]) -> String {
    let list = serde_json::to_string(keys).unwrap_or_else(|_| "[]".to_owned());
    PAGE_SCRIPT.replace("__KEYS__", &list)
}

fn color_scheme_params(scheme: &str) -> serde_json::Value {
    let features = if scheme.is_empty() {
        serde_json::json!([])
    } else {
        serde_json::json!([{"name": "prefers-color-scheme", "value": scheme}])
    };
    serde_json::json!({"features": features})
}

fn device_params((width, height, scale): (u32, u32, f32)) -> serde_json::Value {
    serde_json::json!({
        "width": width,
        "height": height,
        "deviceScaleFactor": 0,
        "mobile": false,
        "scale": scale,
    })
}

/// The browser switches of a sandboxed view: WebView2's own defaults, then every request through
/// the loopback proxy (loopback included), and no WebRTC UDP, which no proxy carries.
fn sandbox_args(sandbox: &crate::Sandbox) -> String {
    format!(
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --proxy-server=socks5://127.0.0.1:{} --proxy-bypass-list=<-loopback> --force-webrtc-ip-handling-policy=disable_non_proxied_udp",
        sandbox.proxy_port
    )
}

/// A script call with its arguments as JSON.
fn script_call(name: &str, args: &[serde_json::Value]) -> String {
    let args: Vec<String> = args.iter().map(ToString::to_string).collect();
    format!("window.{name} && window.{name}({})", args.join(", "))
}

impl ViewFactory for WryFactory {
    fn create(&self, spec: ViewSpec, sink: EventSink) -> Result<Box<dyn View>, String> {
        // The address a load was asked for: the error page forgets it.
        let asked = Rc::new(RefCell::new(String::new()));
        let slot: Rc<RefCell<Option<WebView>>> = Rc::default();

        let on_navigate = {
            let (sink, asked) = (sink.clone(), asked.clone());
            let origin = spec.sandbox.as_ref().map(|s| s.origin.clone());
            move |url: String| {
                // A sandboxed view stays on `about:blank` and its own made-up address.
                if let Some(origin) = &origin
                    && url != "about:blank"
                    && !url.starts_with(&format!("{origin}/"))
                {
                    return false;
                }
                if !url.starts_with("chrome-error:") {
                    *asked.borrow_mut() = url.clone();
                    sink(ViewEvent::Navigating(url));
                }
                true
            }
        };
        let probes: Arc<Mutex<Vec<String>>> = Arc::default();
        let on_load = {
            let (sink, slot, probes) = (sink.clone(), Rc::downgrade(&slot), probes.clone());
            let wake = spec.wake.clone();
            move |event: PageLoadEvent, url: String| {
                if !matches!(event, PageLoadEvent::Finished) {
                    return;
                }
                sink(ViewEvent::Loaded(url));
                let Some(slot) = slot.upgrade() else {
                    return;
                };
                let (probes, wake) = (probes.clone(), wake.clone());
                let reply = move |value: String| {
                    // The callback gets JSON; the probe's answer is one string.
                    let text = serde_json::from_str::<String>(&value).unwrap_or_default();
                    probes.lock().unwrap_or_else(|p| p.into_inner()).push(text);
                    if let Some(wake) = &wake {
                        wake();
                    }
                };
                if let Some(view) = slot.borrow().as_ref() {
                    view.evaluate_script_with_callback(PROBE, reply)
                        .unwrap_or_default();
                }
            }
        };
        let sandboxed = spec.sandbox.is_some();
        let on_ipc = {
            let sink = sink.clone();
            let forward_keys = spec.forward_keys.clone();
            move |request: wry::http::Request<String>| {
                let body = request.body().as_str();
                if sandboxed {
                    sink(ViewEvent::Page(body.to_owned()));
                } else if body == "nav" {
                    sink(ViewEvent::UrlChanged);
                } else if let Some(href) = body.strip_prefix("favicon:") {
                    sink(ViewEvent::Favicon(href.to_owned()));
                } else if let Some(found) = body.strip_prefix("find:") {
                    let (active, matches) = found.split_once('/').unwrap_or(("0", "0"));
                    sink(ViewEvent::FindResult {
                        active: active.parse().unwrap_or(0),
                        matches: matches.parse().unwrap_or(0),
                    });
                } else if body == "input" {
                    sink(ViewEvent::Input);
                } else if let Some(on) = body.strip_prefix("focus:") {
                    sink(ViewEvent::Focus(on == "1"));
                } else if let Some(combo) = body.strip_prefix("key:")
                    // The page can post here too, so only what the script would.
                    && forward_keys.iter().any(|k| k == combo)
                {
                    sink(ViewEvent::Key(combo.to_owned()));
                }
            }
        };

        let mut contexts = self.contexts.borrow_mut();
        let context = contexts
            .entry(spec.data_dir.clone().unwrap_or_default())
            .or_insert_with(|| WebContext::new(spec.data_dir.clone()));
        let mut built = None;
        (self.parent)(&mut |handle| {
            let mut builder = WebViewBuilder::new_with_web_context(context)
                .with_visible(false)
                .with_devtools(spec.sandbox.is_none())
                .with_incognito(spec.incognito || spec.sandbox.is_some())
                .with_navigation_handler(on_navigate.clone())
                .with_on_page_load_handler(on_load.clone())
                .with_ipc_handler(on_ipc.clone())
                .with_document_title_changed_handler({
                    let sink = sink.clone();
                    move |title| sink(ViewEvent::Title(title))
                })
                .with_new_window_req_handler({
                    let sink = sink.clone();
                    move |url, _| {
                        sink(ViewEvent::NewWindow(url));
                        NewWindowResponse::Deny
                    }
                })
                .with_download_started_handler({
                    let sink = sink.clone();
                    move |url, path| {
                        if sandboxed {
                            return false;
                        }
                        let file_name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        let saved_to = path.display().to_string();
                        sink(ViewEvent::Download {
                            url,
                            file_name,
                            saved_to,
                        });
                        true
                    }
                });
            builder = match &spec.sandbox {
                Some(sandbox) => builder.with_additional_browser_args(sandbox_args(sandbox)),
                None => builder.with_initialization_script_for_main_only(
                    page_script(&spec.forward_keys),
                    true,
                ),
            };
            if let Some(url) = &spec.url {
                builder = builder.with_url(url.clone());
            }
            built = Some(builder.build_as_child(&handle));
        });
        match built {
            Some(Ok(webview)) => {
                webview.zoom(spec.zoom).unwrap_or_default();
                let cdp = Cdp::new(webview.webview());
                let auth = Auth::new(&webview.webview(), sink.clone());
                if !spec.color_scheme.is_empty() {
                    cdp.call(
                        "Emulation.setEmulatedMedia",
                        color_scheme_params(&spec.color_scheme),
                    );
                }
                if let Some(device) = spec.device {
                    cdp.call("Emulation.setDeviceMetricsOverride", device_params(device));
                }
                *slot.borrow_mut() = Some(webview);
                Ok(Box::new(WryView {
                    cdp,
                    auth,
                    slot,
                    probes,
                    asked,
                    sink,
                }))
            }
            Some(Err(error)) => Err(error.to_string()),
            None => Err("the window is not ready".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sandboxed_view_reaches_the_network_only_through_the_proxy() {
        let args = sandbox_args(&crate::Sandbox {
            proxy_port: 4242,
            origin: "http://page.localhost".into(),
        });
        assert!(args.contains("--proxy-server=socks5://127.0.0.1:4242"));
        assert!(args.contains("--proxy-bypass-list=<-loopback>"));
    }

    #[test]
    fn the_page_script_reports_a_persons_input_only() {
        let script = page_script(&[]);
        assert!(script.contains("post('input')"));
        assert!(script.contains("if (!e.isTrusted) return;"));
    }
}
