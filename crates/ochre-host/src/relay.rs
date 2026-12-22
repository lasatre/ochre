//! The host's half of the reverse channel (ADR-033). A window claims the preview or html role;
//! the engine's tools then talk to [`RemotePreviewHost`] and [`RemoteHtmlHost`], which turn each
//! call into a `Push::HostJob` to that window and wait for its `host_result`. The pages'
//! protocol events come back with `host_event` and reach the tools through a [`RemoteLink`].
//! One window holds a role at a time (the last claim wins); when its socket closes, every job it
//! still owed fails with a clear message and the role is free again.

use ochre_core::ThreadId;
use ochre_engine::Ochre;
use ochre_engine::automation::{BoxFut, CdpEvent, PageLink, PreviewHost};
use ochre_engine::html_render::HtmlHost;
use ochre_engine::html_render::theme::{Theme, default_theme};
use ochre_wire::host_jobs::{
    CAPTURE_LINK, Call, JobResult, LinkEvent, ProxyNote, Role, RoleParams, Shown,
};
use ochre_wire::preview::Viewport;
use ochre_wire::{Push, ServerMessage};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, mpsc, oneshot};

const CLOSED: &str = "Ochre's window is closed.";

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

type Answer = oneshot::Sender<Result<Value, String>>;

/// The jobs one window owes the host, the pages it has attached and what it reported.
pub struct Relay {
    /// The window's name for itself, the same on every socket it opens.
    window: String,
    out: mpsc::Sender<ServerMessage>,
    next: AtomicU64,
    pending: Mutex<HashMap<u64, Answer>>,
    closed: AtomicBool,
    links: Mutex<HashMap<String, broadcast::Sender<CdpEvent>>>,
    shown: Mutex<HashSet<String>>,
    notes: Mutex<Vec<(String, String)>>,
}

impl Relay {
    fn new(out: mpsc::Sender<ServerMessage>, window: String) -> Arc<Self> {
        Arc::new(Self {
            window,
            out,
            next: AtomicU64::new(1),
            pending: Mutex::default(),
            closed: AtomicBool::new(false),
            links: Mutex::default(),
            shown: Mutex::default(),
            notes: Mutex::default(),
        })
    }

    /// Asks the window; ends with its answer, or with the closed message when it goes away.
    pub async fn job(&self, call: Call) -> Result<Value, String> {
        if self.closed.load(Ordering::Acquire) {
            return Err(CLOSED.to_owned());
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (answer, answered) = oneshot::channel();
        lock(&self.pending).insert(id, answer);
        let sent = self
            .out
            .send(ServerMessage::Push {
                push: Push::HostJob { id, call },
            })
            .await;
        if sent.is_err() {
            lock(&self.pending).remove(&id);
            return Err(CLOSED.to_owned());
        }
        // `close` may have run between the check and the insert.
        if self.closed.load(Ordering::Acquire) {
            self.fail_all();
        }
        answered.await.unwrap_or_else(|_| Err(CLOSED.to_owned()))
    }

    /// A window's answer; false when no such job waits.
    pub fn answer(&self, result: JobResult) -> bool {
        let Some(answer) = lock(&self.pending).remove(&result.id) else {
            return false;
        };
        let _ = answer.send(match result.error {
            Some(error) => Err(error),
            None => Ok(result.ok.unwrap_or(Value::Null)),
        });
        true
    }

    fn fail_all(&self) {
        for (_, answer) in lock(&self.pending).drain() {
            let _ = answer.send(Err(CLOSED.to_owned()));
        }
    }

    /// The window is gone: every job it owed fails.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.fail_all();
    }

    pub fn event(&self, event: LinkEvent) {
        if let Some(events) = lock(&self.links).get(&event.link) {
            let _ = events.send(CdpEvent {
                method: event.method,
                params: event.params,
            });
        }
    }

    pub fn set_shown(&self, shown: Shown) {
        *lock(&self.shown) = shown.tabs.into_iter().collect();
    }

    pub fn note(&self, note: ProxyNote) {
        lock(&self.notes).push((note.host, note.address));
    }

    fn link(self: &Arc<Self>, key: &str) -> Arc<dyn PageLink> {
        lock(&self.links)
            .entry(key.to_owned())
            .or_insert_with(|| broadcast::channel(256).0);
        Arc::new(RemoteLink {
            relay: self.clone(),
            key: key.to_owned(),
        })
    }
}

/// A page's protocol connection, run by the window that owns the page.
struct RemoteLink {
    relay: Arc<Relay>,
    key: String,
}

impl PageLink for RemoteLink {
    fn send(&self, method: &str, params: Value) -> BoxFut<'_, Result<Value, String>> {
        let call = Call::Cdp {
            link: self.key.clone(),
            method: method.to_owned(),
            params,
        };
        Box::pin(async move { self.relay.job(call).await })
    }

    fn events(&self) -> broadcast::Receiver<CdpEvent> {
        lock(&self.relay.links)
            .entry(self.key.clone())
            .or_insert_with(|| broadcast::channel(256).0)
            .subscribe()
    }
}

/// The agent's browser tools' window, as the window that claimed the preview role.
pub struct RemotePreviewHost(Arc<Relay>);

impl PreviewHost for RemotePreviewHost {
    fn window(&self) -> &str {
        &self.0.window
    }

    fn open_tab(
        &self,
        thread: &ThreadId,
        url: Option<&str>,
        show: bool,
        profile: &str,
    ) -> BoxFut<'_, Result<String, String>> {
        let call = Call::Open {
            thread: thread.clone(),
            url: url.map(str::to_owned),
            show,
            profile: profile.to_owned(),
        };
        Box::pin(async move {
            let id = self.0.job(call).await?;
            id.as_str()
                .map(str::to_owned)
                .ok_or_else(|| "The window did not name the tab.".to_owned())
        })
    }

    fn attach(
        &self,
        thread: &ThreadId,
        tab: &str,
    ) -> BoxFut<'_, Result<Arc<dyn PageLink>, String>> {
        let call = Call::Attach {
            thread: thread.clone(),
            tab: tab.to_owned(),
        };
        let key = tab.to_owned();
        Box::pin(async move {
            self.0.job(call).await?;
            Ok(self.0.link(&key))
        })
    }

    fn navigate(&self, thread: &ThreadId, tab: &str, url: &str) -> BoxFut<'_, Result<(), String>> {
        let call = Call::Navigate {
            thread: thread.clone(),
            tab: tab.to_owned(),
            url: url.to_owned(),
        };
        Box::pin(async move { self.0.job(call).await.map(|_| ()) })
    }

    fn close_tab(&self, thread: &ThreadId, tab: &str) -> BoxFut<'_, ()> {
        let call = Call::Close {
            thread: thread.clone(),
            tab: tab.to_owned(),
        };
        Box::pin(async move {
            let _ = self.0.job(call).await;
        })
    }

    fn set_appearance(&self, thread: &ThreadId, tab: &str, appearance: &str) -> BoxFut<'_, ()> {
        let call = Call::Appearance {
            thread: thread.clone(),
            tab: tab.to_owned(),
            appearance: appearance.to_owned(),
        };
        Box::pin(async move {
            let _ = self.0.job(call).await;
        })
    }

    fn set_viewport(&self, thread: &ThreadId, tab: &str, viewport: Viewport) -> BoxFut<'_, ()> {
        let call = Call::SetViewport {
            thread: thread.clone(),
            tab: tab.to_owned(),
            viewport,
        };
        Box::pin(async move {
            let _ = self.0.job(call).await;
        })
    }

    fn is_shown(&self, tab: &str) -> bool {
        lock(&self.0.shown).contains(tab)
    }

    fn reveal(&self, thread: &ThreadId, tab: &str) -> BoxFut<'_, ()> {
        let call = Call::Reveal {
            thread: thread.clone(),
            tab: tab.to_owned(),
        };
        Box::pin(async move {
            let _ = self.0.job(call).await;
        })
    }
}

/// The capture view that renders HTML pages, as the window that claimed the html role.
pub struct RemoteHtmlHost(Arc<Relay>);

impl HtmlHost for RemoteHtmlHost {
    fn window(&self) -> &str {
        &self.0.window
    }

    fn capture_link(&self) -> BoxFut<'_, Result<Arc<dyn PageLink>, String>> {
        Box::pin(async move {
            self.0.job(Call::CaptureLink).await?;
            Ok(self.0.link(CAPTURE_LINK))
        })
    }

    fn close_capture(&self) -> BoxFut<'_, ()> {
        Box::pin(async move {
            let _ = self.0.job(Call::CloseCapture).await;
        })
    }

    fn theme(&self, dark: Option<bool>) -> BoxFut<'_, Theme> {
        Box::pin(async move {
            self.0
                .job(Call::Theme { dark })
                .await
                .ok()
                .and_then(|value| serde_json::from_value(value).ok())
                .unwrap_or_else(|| default_theme(dark.unwrap_or(true)))
        })
    }

    fn take_proxy_notes(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *lock(&self.0.notes))
    }
}

/// What one session claimed. Dropping it (the socket closed) fails the jobs it owed and gives
/// its roles back, unless a newer window took them.
pub struct Claims {
    ochre: Ochre,
    out: mpsc::Sender<ServerMessage>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    relay: Option<Arc<Relay>>,
    preview: Option<Arc<dyn PreviewHost>>,
    html: Option<Arc<dyn HtmlHost>>,
}

impl Claims {
    pub fn new(ochre: Ochre, out: mpsc::Sender<ServerMessage>) -> Self {
        Self {
            ochre,
            out,
            state: Mutex::default(),
        }
    }

    /// The relay of this session's window, once it claimed something.
    pub fn relay(&self) -> Option<Arc<Relay>> {
        lock(&self.state).relay.clone()
    }

    /// This window takes the role, whoever had it. One that lost its connection asks `again`:
    /// it gets the role back when nobody holds it or its own dead socket still does, never from
    /// another window that claimed it meanwhile.
    pub fn claim(&self, claim: RoleParams) {
        let RoleParams {
            role,
            window,
            again,
        } = claim;
        let mut state = lock(&self.state);
        let holder = match role {
            Role::Preview => self.ochre.preview_host().map(|h| h.window().to_owned()),
            Role::Html => self.ochre.html_host().map(|h| h.window().to_owned()),
        };
        let mine = match role {
            Role::Preview => state
                .preview
                .as_ref()
                .is_some_and(|h| self.ochre.preview_host_is(h)),
            Role::Html => state
                .html
                .as_ref()
                .is_some_and(|h| self.ochre.html_host_is(h)),
        };
        if mine {
            return;
        }
        if again && holder.is_some_and(|holder| holder.is_empty() || holder != window) {
            return;
        }
        let relay = state
            .relay
            .get_or_insert_with(|| Relay::new(self.out.clone(), window))
            .clone();
        match role {
            Role::Preview => {
                let host: Arc<dyn PreviewHost> = Arc::new(RemotePreviewHost(relay));
                self.ochre.set_preview_host(Some(host.clone()));
                state.preview = Some(host);
            }
            Role::Html => {
                let host: Arc<dyn HtmlHost> = Arc::new(RemoteHtmlHost(relay));
                self.ochre.set_html_host(Some(host.clone()));
                state.html = Some(host);
            }
        }
    }

    /// This window gives the role up (a newer window's claim stays).
    pub fn release(&self, role: Role) {
        let mut state = lock(&self.state);
        match role {
            Role::Preview => {
                if let Some(host) = state.preview.take()
                    && self.ochre.preview_host_is(&host)
                {
                    self.ochre.set_preview_host(None);
                }
            }
            Role::Html => {
                if let Some(host) = state.html.take()
                    && self.ochre.html_host_is(&host)
                {
                    self.ochre.set_html_host(None);
                }
            }
        }
    }
}

impl Drop for Claims {
    fn drop(&mut self) {
        self.release(Role::Preview);
        self.release(Role::Html);
        if let Some(relay) = lock(&self.state).relay.take() {
            relay.close();
        }
    }
}
