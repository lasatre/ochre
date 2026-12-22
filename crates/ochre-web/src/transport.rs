//! The browser's side of the supervisor's traits (7.4 W7): `fetch` mints the ticket (the HttpOnly
//! session cookie rides along), a `WebSocket` carries the frames, and `setTimeout` is the clock.
//! A browser cannot send ping frames, so liveness uses the wire method `ping` as a request whose
//! answer is swallowed here.

use std::rc::Rc;
use std::time::Duration;

use ochre_client::supervisor::{Clock, Failure, Frame, Socket, Transport};
use ochre_wire::{ClientMessage, ServerMessage};
use tokio::sync::mpsc;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{CloseEvent, MessageEvent, RequestCredentials, RequestInit, Response, WebSocket};

use crate::keep::Keep;

/// Ids of `ping` requests start here, far above the client's counter (which starts at 1).
const PING_BASE: u64 = 1 << 62;

pub(crate) fn window() -> web_sys::Window {
    web_sys::window().expect("a page has a window")
}

/// Loads the page again; the loader decides what it becomes.
pub(crate) fn reload() {
    let _ = window().location().reload();
}

pub(crate) struct Web {
    base: crate::Origin,
    keep: Rc<Keep>,
}

impl Web {
    pub(crate) fn here(keep: Rc<Keep>) -> Self {
        let location = window().location();
        Self {
            keep,
            base: crate::Origin {
                secure: location.protocol().is_ok_and(|p| p == "https:"),
                host: location.host().unwrap_or_default(),
            },
        }
    }
}

impl Transport for Web {
    type Ticket = String;
    type Socket = Browser;

    async fn ticket(&self) -> Result<String, Failure> {
        let init = RequestInit::new();
        init.set_method("POST");
        init.set_credentials(RequestCredentials::SameOrigin);
        init.set_headers(&page_key_header());
        let response = JsFuture::from(window().fetch_with_str_and_init("/api/ws-ticket", &init))
            .await
            .map_err(|e| Failure::Transient(describe(&e)))?;
        let response: Response = response
            .dyn_into()
            .map_err(|_| Failure::Transient("the host sent no response".to_owned()))?;
        let status = response.status();
        let text = JsFuture::from(
            response
                .text()
                .map_err(|e| Failure::Transient(describe(&e)))?,
        )
        .await
        .map_err(|e| Failure::Transient(describe(&e)))?
        .as_string()
        .unwrap_or_default();
        match crate::ticket_from(status, &text) {
            Ok(got) if self.keep.accepted(&got.home, &got.session).await => Ok(got.ticket),
            // The page is on its way to being loaded again as somebody else.
            Ok(_) => Err(Failure::Transient("another session is here".to_owned())),
            Err(crate::TicketError::Refused) => {
                self.keep.refused().await;
                Err(Failure::Refused("this browser is not signed in".to_owned()))
            }
            Err(crate::TicketError::Other(why)) => Err(Failure::Transient(why)),
        }
    }

    async fn connect(&self, ticket: String) -> Result<Browser, Failure> {
        let url = self.base.socket_url(&ticket);
        Browser::open(&url).await.map_err(Failure::Transient)
    }
}

/// The header that goes with the session cookie on every request that needs the session: the key
/// `/pair` left in this origin's storage.
fn page_key_header() -> JsValue {
    let stored = window().local_storage().ok().flatten();
    let key = stored.and_then(|s| s.get_item(ochre_wire::PAGE_KEY_ENTRY).ok().flatten());
    let headers = js_sys::Object::new();
    let _ = js_sys::Reflect::set(
        &headers,
        &ochre_wire::PAGE_KEY_HEADER.into(),
        &key.unwrap_or_default().into(),
    );
    headers.into()
}

fn describe(value: &JsValue) -> String {
    value
        .as_string()
        .or_else(|| {
            js_sys::Reflect::get(value, &"message".into())
                .ok()
                .and_then(|m| m.as_string())
        })
        .unwrap_or_else(|| "the request failed".to_owned())
}

enum Event {
    Open,
    Text(String),
    Closed,
    Failed,
}

/// An open `WebSocket`; its handlers feed one channel, so `recv` is cancel-safe.
pub(crate) struct Browser {
    socket: WebSocket,
    events: mpsc::UnboundedReceiver<Event>,
    next_ping: u64,
    _handlers: Handlers,
}

/// The socket's four callbacks, kept alive as long as the socket is.
type Handlers = (
    Closure<dyn FnMut()>,
    Closure<dyn FnMut(MessageEvent)>,
    Closure<dyn FnMut(CloseEvent)>,
    Closure<dyn FnMut()>,
);

impl Browser {
    async fn open(url: &str) -> Result<Self, String> {
        let socket = WebSocket::new(url).map_err(|e| describe(&e))?;
        let (sender, events) = mpsc::unbounded_channel();
        let on_open = {
            let sender = sender.clone();
            Closure::<dyn FnMut()>::new(move || {
                let _ = sender.send(Event::Open);
            })
        };
        let on_message = {
            let sender = sender.clone();
            Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
                if let Some(text) = event.data().as_string() {
                    let _ = sender.send(Event::Text(text));
                }
            })
        };
        let on_close = {
            let sender = sender.clone();
            Closure::<dyn FnMut(CloseEvent)>::new(move |_| {
                let _ = sender.send(Event::Closed);
            })
        };
        let on_error = Closure::<dyn FnMut()>::new(move || {
            let _ = sender.send(Event::Failed);
        });
        socket.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        socket.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        socket.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        socket.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        let mut browser = Self {
            socket,
            events,
            next_ping: 0,
            _handlers: (on_open, on_message, on_close, on_error),
        };
        match browser.events.recv().await {
            Some(Event::Open) => Ok(browser),
            _ => Err("the host did not open the socket".to_owned()),
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.socket.set_onopen(None);
        self.socket.set_onmessage(None);
        self.socket.set_onclose(None);
        self.socket.set_onerror(None);
        let _ = self.socket.close();
    }
}

/// Whether `text` answers one of our `ping` requests.
fn is_pong(text: &str) -> bool {
    text.len() < 256
        && matches!(
            serde_json::from_str::<ServerMessage>(text),
            Ok(ServerMessage::Response { id, .. }) if id >= PING_BASE
        )
}

impl Socket for Browser {
    async fn recv(&mut self) -> Result<Frame, String> {
        match self.events.recv().await {
            Some(Event::Text(text)) if is_pong(&text) => Ok(Frame::Alive),
            Some(Event::Text(text)) => Ok(Frame::Text(text)),
            Some(Event::Open) => Ok(Frame::Alive),
            Some(Event::Failed) => Err("the connection failed".to_owned()),
            Some(Event::Closed) | None => Ok(Frame::Closed),
        }
    }

    async fn send(&mut self, text: String) -> Result<(), String> {
        self.socket.send_with_str(&text).map_err(|e| describe(&e))
    }

    async fn ping(&mut self) -> Result<(), String> {
        self.next_ping += 1;
        let ping = ClientMessage::Request {
            id: PING_BASE + self.next_ping,
            method: "ping".to_owned(),
            params: serde_json::json!({}),
            key: None,
        };
        let text = serde_json::to_string(&ping).map_err(|e| e.to_string())?;
        self.send(text).await
    }

    async fn close(&mut self) {
        let _ = self.socket.close();
    }
}

pub(crate) struct Timers;

impl Clock for Timers {
    fn now(&self) -> Duration {
        let ms = window().performance().map_or(0.0, |p| p.now());
        Duration::from_secs_f64(ms / 1000.0)
    }

    async fn sleep(&self, delay: Duration) {
        let ms = i32::try_from(delay.as_millis()).unwrap_or(i32::MAX);
        let promise = js_sys::Promise::new(&mut |resolve, _| {
            let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
        });
        let _ = JsFuture::from(promise).await;
    }

    fn jitter(&self) -> f64 {
        0.8 + js_sys::Math::random() * 0.4
    }
}
