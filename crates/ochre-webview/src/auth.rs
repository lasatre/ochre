//! HTTP sign-in prompts (Basic and Digest) through WebView2's `BasicAuthenticationRequested`:
//! the browser's own prompt is held back, the UI is told, and the person's answer is handed to
//! the held request. Like [`crate::cdp`], every call and handler is on the UI thread.
//!
//! Unsafe is needed for the same reason as there: the COM bindings are unsafe to call.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2_10, ICoreWebView2BasicAuthenticationRequestedEventArgs,
    ICoreWebView2Deferral,
};
use webview2_com::{BasicAuthenticationRequestedEventHandler, take_pwstr};
use windows_core::{HSTRING, Interface, PWSTR};

use crate::{EventSink, ViewEvent};

struct Held {
    args: ICoreWebView2BasicAuthenticationRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
}

/// The held requests of one page; dropping it stops listening.
pub struct Auth {
    webview: ICoreWebView2_10,
    token: i64,
    held: Rc<RefCell<HashMap<u64, Held>>>,
}

impl Auth {
    /// Starts holding the page's sign-in requests and reporting them; none when the runtime is
    /// too old to have the event.
    pub fn new(webview: &ICoreWebView2, sink: EventSink) -> Option<Self> {
        let webview = webview.cast::<ICoreWebView2_10>().ok()?;
        let held: Rc<RefCell<HashMap<u64, Held>>> = Rc::default();
        let next = Rc::new(RefCell::new(0u64));
        let on_request = {
            let held = held.clone();
            BasicAuthenticationRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let (mut uri, mut challenge) = (PWSTR::null(), PWSTR::null());
                // SAFETY: `args` is the live event argument; the strings it hands over are ours
                // to free, which `take_pwstr` does.
                let (uri, challenge) = unsafe {
                    (
                        args.Uri(&mut uri)
                            .map(|()| take_pwstr(uri))
                            .unwrap_or_default(),
                        args.Challenge(&mut challenge)
                            .map(|()| take_pwstr(challenge))
                            .unwrap_or_default(),
                    )
                };
                // SAFETY: as above; the deferral keeps the request waiting until we complete it.
                let Ok(deferral) = (unsafe { args.GetDeferral() }) else {
                    return Ok(());
                };
                let id = {
                    let mut next = next.borrow_mut();
                    *next += 1;
                    *next
                };
                held.borrow_mut().insert(id, Held { args, deferral });
                let (origin, realm) = crate::challenge_parts(&uri, &challenge);
                sink(ViewEvent::AuthRequired { id, origin, realm });
                Ok(())
            }))
        };
        let mut token = 0i64;
        // SAFETY: the webview is alive and we are on its UI thread; the handler is a COM object
        // the webview keeps its own reference to; the token is a local the call writes.
        unsafe { webview.add_BasicAuthenticationRequested(&on_request, &mut token) }.ok()?;
        Some(Self {
            webview,
            token,
            held,
        })
    }

    /// Answers a held request with credentials, or cancels it.
    pub fn answer(&self, id: u64, credentials: Option<(String, String)>) {
        let Some(Held { args, deferral }) = self.held.borrow_mut().remove(&id) else {
            return;
        };
        // SAFETY: the held arguments and deferral are live COM objects of this page, used on
        // its UI thread. A request the browser already abandoned fails these calls harmlessly.
        unsafe {
            match credentials {
                Some((user, password)) => {
                    if let Ok(response) = args.Response() {
                        response
                            .SetUserName(&HSTRING::from(user))
                            .unwrap_or_default();
                        response
                            .SetPassword(&HSTRING::from(password))
                            .unwrap_or_default();
                    }
                }
                None => args.SetCancel(true).unwrap_or_default(),
            }
            deferral.Complete().unwrap_or_default();
        }
    }
}

impl Drop for Auth {
    fn drop(&mut self) {
        // SAFETY: the token came from this webview's `add`; a failure means the browser is
        // already gone.
        unsafe { self.webview.remove_BasicAuthenticationRequested(self.token) }.unwrap_or_default();
    }
}
