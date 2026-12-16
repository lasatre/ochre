//! The window's half of `html_preview` and `html_render`: one hidden web view that renders every
//! page an agent writes, shared by previews (a PNG) and measuring (a page's height at several
//! widths), and later by timeline snapshots. The drive logic is plain async Rust in
//! `ochre_engine::html_render`; this side owns the view, which lives on the UI thread, so each
//! protocol call travels here as a [`CaptureJob`] and its answer goes back through a channel,
//! the way the agent browser tools reach their tabs (`browser_agent.rs`).
//!
//! The view is sandboxed (`ochre_webview::Sandbox`): its own private profile, scripts on, no
//! access to Ochre, every request through a proxy that refuses private addresses, and no
//! navigation off the page's own made-up address.

use std::sync::{Arc, Mutex};

use ochre_engine::automation::{BoxFut, CdpEvent, PageLink};
use ochre_engine::html_render::HtmlHost;
use ochre_engine::html_render::capture::{EVENTS, PAGE_ORIGIN};
use ochre_engine::html_render::proxy::PublicProxy;
use ochre_engine::html_render::theme::default_theme;
use ochre_webview::{Sandbox, View, ViewSpec};
use ochre_wire::html_render::theme::Theme;
use serde_json::Value;
use tokio::sync::{broadcast, oneshot};

use crate::app::{AppState, Incoming};

type Reply<T> = oneshot::Sender<T>;

/// What the capture drive asks of the window.
pub(crate) enum CaptureJob {
    /// The view's protocol link, with the view made first when it is not there.
    Link {
        reply: Reply<Result<Arc<dyn PageLink>, String>>,
    },
    Close {
        reply: Reply<()>,
    },
    /// The theme the window paints with, or in the asked-for appearance.
    Theme {
        dark: Option<bool>,
        reply: Reply<Theme>,
    },
    Cdp {
        target: Target,
        method: String,
        params: Value,
        reply: Reply<Result<Value, String>>,
    },
}

/// Which of the window's HTML views a protocol call is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// The hidden view that renders pictures.
    Capture,
    /// The live view of the full-screen dialog with this generation.
    Dialog(u64),
    /// The live view of the MCP app dialog with this generation.
    App(u64),
}

/// The capture view and where its protocol events go.
pub(crate) struct CaptureView {
    view: Box<dyn View>,
    events: broadcast::Sender<CdpEvent>,
}

/// What the window keeps for captures.
#[derive(Default)]
pub(crate) struct HtmlWindow {
    view: Option<Box<CaptureView>>,
    /// Shared with the host, which reads the proxy's notes from any thread.
    proxy: Arc<Mutex<Option<PublicProxy>>>,
}

fn window_closed() -> String {
    "Ochre's window is closed.".to_owned()
}

struct WindowHtmlHost {
    sender: std::sync::mpsc::Sender<Incoming>,
    wake: rune::Waker,
    proxy: Arc<Mutex<Option<PublicProxy>>>,
}

impl WindowHtmlHost {
    fn ask<T: Send + 'static>(
        &self,
        make: impl FnOnce(Reply<T>) -> CaptureJob,
        closed: T,
    ) -> BoxFut<'_, T> {
        let (reply, answer) = oneshot::channel();
        let sent = self
            .sender
            .send(Incoming::HtmlCapture(Box::new(make(reply))))
            .is_ok();
        if sent {
            (self.wake)();
        }
        Box::pin(async move {
            if !sent {
                return closed;
            }
            answer.await.unwrap_or(closed)
        })
    }
}

impl HtmlHost for WindowHtmlHost {
    fn capture_link(&self) -> BoxFut<'_, Result<Arc<dyn PageLink>, String>> {
        self.ask(|reply| CaptureJob::Link { reply }, Err(window_closed()))
    }

    fn close_capture(&self) -> BoxFut<'_, ()> {
        self.ask(|reply| CaptureJob::Close { reply }, ())
    }

    fn theme(&self, dark: Option<bool>) -> BoxFut<'_, Theme> {
        self.ask(
            |reply| CaptureJob::Theme { dark, reply },
            default_theme(dark.unwrap_or(true)),
        )
    }

    fn take_proxy_notes(&self) -> Vec<(String, String)> {
        self.proxy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(PublicProxy::take_fake_ip_notes)
            .unwrap_or_default()
    }
}

/// The capture view's protocol connection for the drive.
pub(crate) struct CaptureLink {
    pub(crate) sender: std::sync::mpsc::Sender<Incoming>,
    pub(crate) wake: rune::Waker,
    pub(crate) events: broadcast::Sender<CdpEvent>,
    pub(crate) target: Target,
}

impl PageLink for CaptureLink {
    fn send(&self, method: &str, params: Value) -> BoxFut<'_, Result<Value, String>> {
        let (reply, answer) = oneshot::channel();
        let job = CaptureJob::Cdp {
            target: self.target,
            method: method.to_owned(),
            params,
            reply,
        };
        let sent = self
            .sender
            .send(Incoming::HtmlCapture(Box::new(job)))
            .is_ok();
        if sent {
            (self.wake)();
        }
        Box::pin(async move {
            if !sent {
                return Err(window_closed());
            }
            answer
                .await
                .unwrap_or_else(|_| Err("The capture view is closed.".to_owned()))
        })
    }

    fn events(&self) -> broadcast::Receiver<CdpEvent> {
        self.events.subscribe()
    }
}

impl AppState {
    /// Makes the window the host of the HTML capture view.
    pub(crate) fn register_html_host(&mut self, wake: rune::Waker) {
        let host = WindowHtmlHost {
            sender: self.sender.clone(),
            wake,
            proxy: self.browser.html.proxy.clone(),
        };
        self.ochre.set_html_host(Some(Arc::new(host)));
    }

    /// Runs one request of the capture drive, on the UI thread.
    pub(crate) fn html_capture_job(&mut self, job: CaptureJob) {
        match job {
            CaptureJob::Link { reply } => {
                let link = self.ensure_capture_view().map(|events| {
                    Arc::new(CaptureLink {
                        sender: self.sender.clone(),
                        wake: self.wake.clone(),
                        events,
                        target: Target::Capture,
                    }) as Arc<dyn PageLink>
                });
                let _ = reply.send(link);
            }
            CaptureJob::Close { reply } => {
                self.browser.html.view = None;
                let _ = reply.send(());
            }
            CaptureJob::Theme { dark, reply } => {
                let theme = crate::theme::html_theme(
                    &self.settings.appearance,
                    self.system_dark.get(),
                    dark,
                );
                let _ = reply.send(theme);
            }
            CaptureJob::Cdp {
                target,
                method,
                params,
                reply,
            } => {
                let view = match target {
                    Target::Capture => self.browser.html.view.as_ref().map(|c| c.view.as_ref()),
                    Target::Dialog(generation) => self.html_dialog_view(generation),
                    Target::App(generation) => self.mcp_dialog_view(generation),
                };
                match view {
                    Some(view) => view.cdp_send(
                        &method,
                        params,
                        None,
                        Box::new(move |answer| {
                            let _ = reply.send(answer);
                        }),
                    ),
                    None => {
                        let _ = reply.send(Err("The capture view is closed.".to_owned()));
                    }
                }
            }
        }
    }

    /// The loopback proxy every HTML view goes through, started on first use.
    pub(crate) fn html_proxy_port(&self) -> Result<u16, String> {
        let mut proxy = self
            .browser
            .html
            .proxy
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if proxy.is_none() {
            *proxy = Some(
                PublicProxy::start()
                    .map_err(|e| format!("the capture proxy could not start: {e}"))?,
            );
        }
        Ok(proxy.as_ref().map(PublicProxy::port).unwrap_or_default())
    }

    /// Makes the capture view when it is not there; where its protocol events go.
    fn ensure_capture_view(&mut self) -> Result<broadcast::Sender<CdpEvent>, String> {
        if let Some(capture) = &self.browser.html.view {
            return Ok(capture.events.clone());
        }
        let proxy_port = self.html_proxy_port()?;
        let spec = ViewSpec {
            tab_id: "html-capture".to_owned(),
            zoom: 1.0,
            data_dir: Some(self.platform.data_dir().join("browser").join("capture")),
            incognito: true,
            sandbox: Some(Sandbox {
                proxy_port,
                origin: PAGE_ORIGIN.to_owned(),
            }),
            ..ViewSpec::default()
        };
        let view = match self.browser_factory() {
            Some(factory) => factory.create(spec, std::rc::Rc::new(|_| {}))?,
            None => return Err("The browser is not available in this build.".to_owned()),
        };
        // A view that is not shown is not painted, so a screenshot would wait for ever.
        view.set_bounds(
            ochre_webview::Bounds {
                x: -64.0,
                y: -64.0,
                width: 1.0,
                height: 1.0,
            },
            1.0,
        );
        view.set_visible(true);
        let events = relay_events(view.as_ref());
        self.browser.html.view = Some(Box::new(CaptureView {
            view,
            events: events.clone(),
        }));
        Ok(events)
    }
}

/// Sends the protocol events a capture reads from `view` into a channel the drive listens to.
pub(crate) fn relay_events(view: &dyn View) -> broadcast::Sender<CdpEvent> {
    let events = broadcast::channel(1024).0;
    for name in EVENTS {
        let (events, method) = (events.clone(), name.to_owned());
        view.cdp_subscribe(
            name,
            std::rc::Rc::new(move |params, _session| {
                let _ = events.send(CdpEvent {
                    method: method.clone(),
                    params,
                });
            }),
        );
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser_ui::tests::state;

    fn link(state: &mut AppState) -> Arc<dyn PageLink> {
        let (reply, answer) = oneshot::channel();
        state.html_capture_job(CaptureJob::Link { reply });
        answer
            .blocking_recv()
            .expect("an answer")
            .expect("the view is made")
    }

    #[test]
    fn the_capture_view_is_one_sandboxed_private_view_shared_by_every_capture() {
        let mut state = state();
        let _first = link(&mut state);
        let _second = link(&mut state);
        let factory = state.browser.fake.clone().expect("fake factory");
        let view = factory.view(0).expect("a view");
        assert!(factory.view(1).is_none(), "the view is shared");
        let sandbox = view.sandbox.clone().expect("sandboxed");
        assert!(sandbox.proxy_port > 0);
        assert_eq!(sandbox.origin, "http://ochre-page.localhost");
        assert!(view.incognito, "a private session");
        assert!(
            view.data_dir
                .as_ref()
                .is_some_and(|dir| dir.ends_with(std::path::Path::new("browser").join("capture"))),
            "its own profile, not a tab's"
        );
        assert!(view.visible.get(), "a hidden view would not paint");
        assert!(view.bounds.get().x < 0.0, "kept out of the window");
    }

    #[test]
    fn protocol_calls_and_events_travel_between_the_view_and_the_drive() {
        let mut state = state();
        let link = link(&mut state);
        let mut events = link.events();
        let view = state
            .browser
            .fake
            .clone()
            .expect("fake factory")
            .view(0)
            .expect("view");
        view.raise("Page.lifecycleEvent", serde_json::json!({"name": "load"}));
        let event = events.try_recv().expect("the event arrives");
        assert_eq!(event.method, "Page.lifecycleEvent");
        // The fake view has no protocol script: its refusal comes back as the answer.
        let (reply, answer) = oneshot::channel();
        state.html_capture_job(CaptureJob::Cdp {
            target: Target::Capture,
            method: "Page.enable".into(),
            params: serde_json::json!({}),
            reply,
        });
        assert!(answer.blocking_recv().expect("answered").is_err());
        // Closing drops the view; a call after that says so.
        let (reply, done) = oneshot::channel();
        state.html_capture_job(CaptureJob::Close { reply });
        done.blocking_recv().expect("closed");
        let (reply, answer) = oneshot::channel();
        state.html_capture_job(CaptureJob::Cdp {
            target: Target::Capture,
            method: "Page.enable".into(),
            params: serde_json::json!({}),
            reply,
        });
        assert_eq!(
            answer.blocking_recv().expect("answered"),
            Err("The capture view is closed.".to_owned())
        );
        // The window's own theme answers, and an asked-for appearance gets its half.
        let (reply, theme) = oneshot::channel();
        state.html_capture_job(CaptureJob::Theme { dark: None, reply });
        assert!(theme.blocking_recv().is_ok());
        let (reply, theme) = oneshot::channel();
        state.html_capture_job(CaptureJob::Theme {
            dark: Some(false),
            reply,
        });
        assert!(!theme.blocking_recv().expect("theme").dark);
    }
}
