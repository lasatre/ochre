//! A view that does nothing but remember what it was asked, for headless tests.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::{Bounds, CdpEventHandler, CdpReply, EventSink, View, ViewEvent, ViewFactory, ViewSpec};

/// What one fake view was asked, and what it answers.
pub struct FakeState {
    pub calls: RefCell<Vec<String>>,
    pub bounds: Cell<Bounds>,
    pub visible: Cell<bool>,
    pub url: RefCell<Option<String>>,
    pub can_back: Cell<bool>,
    pub can_forward: Cell<bool>,
    /// The profile folder and privacy the view was made with.
    pub data_dir: Option<std::path::PathBuf>,
    pub incognito: bool,
    /// The sandbox the view was made under, if any.
    pub sandbox: Option<crate::Sandbox>,
    sink: EventSink,
    responder: Option<Responder>,
    cdp: Option<CdpScript>,
    handlers: RefCell<Vec<(String, CdpEventHandler)>>,
}

/// How a fake page answers a protocol command: method, params, session.
pub type CdpScript =
    Rc<dyn Fn(&str, &serde_json::Value, Option<&str>) -> Result<serde_json::Value, String>>;

/// What a fake page says when it is asked to load an address.
pub type Responder = Rc<dyn Fn(&str) -> Vec<ViewEvent>>;

impl FakeState {
    /// Sends the UI an event, as the page would.
    pub fn emit(&self, event: ViewEvent) {
        (self.sink)(event);
    }

    /// Raises a protocol event to whoever subscribed to it.
    pub fn raise(&self, event: &str, params: serde_json::Value) {
        let handlers: Vec<CdpEventHandler> = self
            .handlers
            .borrow()
            .iter()
            .filter(|(name, _)| name == event)
            .map(|(_, handler)| handler.clone())
            .collect();
        for handler in handlers {
            handler(params.clone(), None);
        }
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }

    fn log(&self, call: impl Into<String>) {
        self.calls.borrow_mut().push(call.into());
    }

    fn loaded(&self, url: &str) {
        *self.url.borrow_mut() = Some(url.to_owned());
        self.log(format!("load {url}"));
        if let Some(responder) = &self.responder {
            for event in responder(url) {
                self.emit(event);
            }
        }
    }
}

struct FakeView(Rc<FakeState>);

impl View for FakeView {
    fn set_bounds(&self, bounds: Bounds, _scale: f32) {
        self.0.bounds.set(bounds);
    }
    fn set_visible(&self, visible: bool) {
        self.0.visible.set(visible);
        self.0.log(format!("visible {visible}"));
    }
    fn load_url(&self, url: &str) {
        self.0.loaded(url);
    }
    fn go_back(&self) {
        self.0.log("back");
    }
    fn go_forward(&self) {
        self.0.log("forward");
    }
    fn reload(&self) {
        self.0.log("reload");
    }
    fn stop(&self) {
        self.0.log("stop");
    }
    fn evaluate(&self, script: &str) {
        self.0.log(format!("eval {script}"));
    }
    fn url(&self) -> Option<String> {
        self.0.url.borrow().clone()
    }
    fn can_go_back(&self) -> bool {
        self.0.can_back.get()
    }
    fn can_go_forward(&self) -> bool {
        self.0.can_forward.get()
    }
    fn set_zoom(&self, factor: f64) {
        self.0.log(format!("zoom {factor}"));
    }
    fn set_color_scheme(&self, scheme: &str) {
        self.0.log(format!("scheme {scheme}"));
    }
    fn set_device(&self, device: Option<(u32, u32, f32)>) {
        self.0.log(format!("device {device:?}"));
    }
    fn hard_reload(&self) {
        self.0.log("hard reload");
    }
    fn open_devtools(&self) {
        self.0.log("devtools");
    }
    fn clear_cookies(&self) {
        self.0.log("clear cookies");
    }
    fn clear_cache(&self) {
        self.0.log("clear cache");
    }
    fn set_muted(&self, muted: bool) {
        self.0.log(format!("muted {muted}"));
    }
    fn find(&self, text: &str, forward: bool, new_session: bool) {
        self.0
            .log(format!("find {text} forward={forward} new={new_session}"));
    }
    fn stop_find(&self) {
        self.0.log("stop find");
    }
    fn cdp_send(
        &self,
        method: &str,
        params: serde_json::Value,
        session: Option<&str>,
        reply: CdpReply,
    ) {
        self.0.log(format!("cdp {method} {params}"));
        let answer = match &self.0.cdp {
            Some(script) => script(method, &params, session),
            None => Err(format!("{method}: no protocol in a fake view")),
        };
        reply(answer);
    }
    fn cdp_subscribe(&self, event: &str, handler: CdpEventHandler) {
        self.0
            .handlers
            .borrow_mut()
            .push((event.to_owned(), handler));
    }
    fn move_to(&self, _parent: &crate::ParentWindow) {
        self.0.log("move to window");
    }
    fn answer_auth(&self, id: u64, credentials: Option<(String, String)>) {
        self.0.log(match credentials {
            Some((user, password)) => format!("auth {id} {user}:{password}"),
            None => format!("auth {id} cancel"),
        });
    }
    fn focus(&self) {
        self.0.log("focus");
    }
    fn focus_parent(&self) {
        self.0.log("focus parent");
    }
    fn deliver_pending(&self) {}
}

impl Drop for FakeView {
    fn drop(&mut self) {
        self.0.log("closed");
    }
}

/// Makes fake views and keeps their states for the test to read.
#[derive(Default)]
pub struct FakeFactory {
    pub views: RefCell<Vec<Rc<FakeState>>>,
    /// How its pages answer a load; none answers nothing.
    pub responder: RefCell<Option<Responder>>,
    /// How its pages answer protocol commands; none fails them.
    pub cdp: RefCell<Option<CdpScript>>,
}

impl FakeFactory {
    pub fn view(&self, index: usize) -> Option<Rc<FakeState>> {
        self.views.borrow().get(index).cloned()
    }
}

impl ViewFactory for Rc<FakeFactory> {
    fn create(&self, spec: ViewSpec, sink: EventSink) -> Result<Box<dyn View>, String> {
        let state = Rc::new(FakeState {
            calls: RefCell::new(Vec::new()),
            bounds: Cell::new(Bounds::default()),
            visible: Cell::new(false),
            url: RefCell::new(spec.url.clone()),
            can_back: Cell::new(false),
            can_forward: Cell::new(false),
            data_dir: spec.data_dir.clone(),
            incognito: spec.incognito,
            sandbox: spec.sandbox.clone(),
            sink,
            responder: self.responder.borrow().clone(),
            cdp: self.cdp.borrow().clone(),
            handlers: RefCell::default(),
        });
        if let Some(url) = &spec.url {
            state.loaded(url);
        }
        self.views.borrow_mut().push(state.clone());
        Ok(Box::new(FakeView(state)))
    }
}
