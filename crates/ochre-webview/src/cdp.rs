//! The Chrome DevTools Protocol, spoken through WebView2's own COM API: the page's
//! `ICoreWebView2` takes `CallDevToolsProtocolMethod` and raises protocol events in the process,
//! so the browser opens no debugging port that another process could attach to.
//!
//! COM objects belong to the UI thread: every call here is made there and every completion and
//! event handler runs there, from the window's message loop. Callers that live elsewhere hand
//! their requests over a channel (see `ochre-ui`'s preview automation).
//!
//! This is the one module of Ochre that needs `unsafe`: the generated bindings mark every COM
//! call unsafe. Each block says why it holds.

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::Value;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2_8, ICoreWebView2_11,
    ICoreWebView2DevToolsProtocolEventReceivedEventArgs2,
    ICoreWebView2DevToolsProtocolEventReceiver,
};
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, DevToolsProtocolEventReceivedEventHandler,
    take_pwstr,
};
use windows_core::{HSTRING, Interface, PWSTR};

use crate::{CdpEventHandler, CdpReply};

/// One page's protocol connection; dropping it unsubscribes its handlers.
pub struct Cdp {
    webview: ICoreWebView2,
    receivers: RefCell<Vec<(ICoreWebView2DevToolsProtocolEventReceiver, i64)>>,
}

impl Cdp {
    pub fn new(webview: ICoreWebView2) -> Self {
        Self {
            webview,
            receivers: RefCell::default(),
        }
    }

    /// Mutes or unmutes the page's audio; nothing on a runtime too old to have it.
    pub fn set_muted(&self, muted: bool) {
        if let Ok(webview) = self.webview.cast::<ICoreWebView2_8>() {
            // SAFETY: the webview is alive (we hold it) and we are on its UI thread.
            let _ = unsafe { webview.SetIsMuted(muted) };
        }
    }

    /// Sends a command; its answer is ignored.
    pub fn call(&self, method: &str, params: Value) {
        self.send(method, params, None, Box::new(|_| {}));
    }

    /// Sends a command to the page, or to one of its attached `session`s; `reply` runs once, on
    /// the UI thread, when the browser answers (or at once if the call cannot be made).
    pub fn send(&self, method: &str, params: Value, session: Option<&str>, reply: CdpReply) {
        let slot = Rc::new(RefCell::new(Some(reply)));
        let name = method.to_owned();
        let handler = {
            let slot = slot.clone();
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |status, json| {
                if let Some(reply) = slot.borrow_mut().take() {
                    reply(match status {
                        Ok(()) => Ok(serde_json::from_str(&json).unwrap_or(Value::Null)),
                        Err(error) => Err(format!("{name} failed: {error}")),
                    });
                }
                Ok(())
            }))
        };
        let method = HSTRING::from(method);
        let params = HSTRING::from(params.to_string());
        let started = match session {
            None => {
                // SAFETY: the webview is alive (we hold it), we are on its UI thread, and the
                // strings and the handler outlive the call, which copies them.
                unsafe {
                    self.webview
                        .CallDevToolsProtocolMethod(&method, &params, &handler)
                }
            }
            Some(session) => match self.webview.cast::<ICoreWebView2_11>() {
                // SAFETY: as above, on the interface that takes a session.
                Ok(webview) => unsafe {
                    webview.CallDevToolsProtocolMethodForSession(
                        &HSTRING::from(session),
                        &method,
                        &params,
                        &handler,
                    )
                },
                Err(error) => Err(error),
            },
        };
        if let Err(error) = started
            && let Some(reply) = slot.borrow_mut().take()
        {
            reply(Err(format!("the protocol call could not start: {error}")));
        }
    }

    /// Calls `handler` for every `event` (`Page.javascriptDialogOpening`) the page raises. The
    /// event's domain must be enabled (`Page.enable`) for the browser to raise it.
    pub fn subscribe(&self, event: &str, handler: CdpEventHandler) -> Result<(), String> {
        let name = HSTRING::from(event);
        // SAFETY: the webview is alive and we are on its UI thread.
        let receiver = unsafe { self.webview.GetDevToolsProtocolEventReceiver(&name) }
            .map_err(|error| error.to_string())?;
        let on_event =
            DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let mut json = PWSTR::null();
                // SAFETY: `args` is the live event argument; the string it hands over is ours
                // to free, which `take_pwstr` does.
                let params = unsafe { args.ParameterObjectAsJson(&mut json) }
                    .map(|()| take_pwstr(json))
                    .unwrap_or_default();
                let session = args
                    .cast::<ICoreWebView2DevToolsProtocolEventReceivedEventArgs2>()
                    .ok()
                    .and_then(|args| {
                        let mut id = PWSTR::null();
                        // SAFETY: as above.
                        unsafe { args.SessionId(&mut id) }
                            .ok()
                            .map(|()| take_pwstr(id))
                    })
                    .filter(|id| !id.is_empty());
                handler(
                    serde_json::from_str(&params).unwrap_or(Value::Null),
                    session,
                );
                Ok(())
            }));
        let mut token = 0i64;
        // SAFETY: the receiver is alive; the handler is a COM object the receiver keeps its own
        // reference to; the token is a local the call writes.
        unsafe { receiver.add_DevToolsProtocolEventReceived(&on_event, &mut token) }
            .map_err(|error| error.to_string())?;
        self.receivers.borrow_mut().push((receiver, token));
        Ok(())
    }
}

impl Drop for Cdp {
    fn drop(&mut self) {
        for (receiver, token) in self.receivers.take() {
            // SAFETY: the token came from this receiver's `add`; a failure means the browser is
            // already gone, which is what we wanted anyway.
            unsafe { receiver.remove_DevToolsProtocolEventReceived(token) }.unwrap_or_default();
        }
    }
}
