//! The window's half of the agent browser tools: the tools run anywhere (`ochre_engine::automation`),
//! the web views live on this thread, so every request travels here as a [`BrowserJob`] and its
//! answer goes back through a channel. A page's protocol events go the other way, into a
//! broadcast channel the tools read.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use ochre_core::ThreadId;
use ochre_engine::automation::{BoxFut, CdpEvent, PageLink, PreviewHost};
use ochre_wire::preview::{NavStatus, TabReport, Viewport};
use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot};

use crate::app::{AppState, Incoming};

type Reply<T> = oneshot::Sender<T>;

/// What the tools ask of the window.
pub(crate) enum BrowserJob {
    Open {
        thread: ThreadId,
        url: Option<String>,
        show: bool,
        profile: String,
        reply: Reply<Result<String, String>>,
    },
    Attach {
        thread: ThreadId,
        tab: String,
        reply: Reply<Result<Arc<dyn PageLink>, String>>,
    },
    Navigate {
        thread: ThreadId,
        tab: String,
        url: String,
        reply: Reply<Result<(), String>>,
    },
    Close {
        thread: ThreadId,
        tab: String,
        reply: Reply<()>,
    },
    Appearance {
        thread: ThreadId,
        tab: String,
        appearance: String,
        reply: Reply<()>,
    },
    Viewport {
        thread: ThreadId,
        tab: String,
        viewport: Viewport,
        reply: Reply<()>,
    },
    Reveal {
        thread: ThreadId,
        tab: String,
        reply: Reply<()>,
    },
    Cdp {
        thread: ThreadId,
        tab: String,
        method: String,
        params: Value,
        session: Option<String>,
        reply: Reply<Result<Value, String>>,
    },
}

/// The protocol events the tools read from a page; the domains they belong to are enabled when
/// the page is attached.
const EVENTS: [&str; 14] = [
    "Runtime.consoleAPICalled",
    "Runtime.exceptionThrown",
    "Log.entryAdded",
    "Network.requestWillBeSent",
    "Network.responseReceived",
    "Network.loadingFailed",
    "Page.frameNavigated",
    "Page.domContentEventFired",
    "Page.loadEventFired",
    "Page.javascriptDialogOpening",
    "Page.javascriptDialogClosed",
    "Page.fileChooserOpened",
    // A recording's frames and the reports of its page script.
    "Page.screencastFrame",
    "Runtime.bindingCalled",
];

const DOMAINS: [&str; 4] = [
    "Page.enable",
    "Runtime.enable",
    "Network.enable",
    "Log.enable",
];

/// Tabs a window shows right now, shared with the tools (`preview_status`'s `visible`).
pub(crate) type ShownTabs = Arc<Mutex<HashSet<String>>>;

pub(crate) struct WindowHost {
    sender: std::sync::mpsc::Sender<Incoming>,
    wake: rune::Waker,
    shown: ShownTabs,
}

impl WindowHost {
    pub(crate) fn new(
        sender: std::sync::mpsc::Sender<Incoming>,
        wake: rune::Waker,
        shown: ShownTabs,
    ) -> Self {
        Self {
            sender,
            wake,
            shown,
        }
    }

    fn ask<T: Send + 'static>(
        &self,
        make: impl FnOnce(Reply<T>) -> BrowserJob,
        closed: T,
    ) -> BoxFut<'_, T> {
        let (reply, answer) = oneshot::channel();
        let sent = self
            .sender
            .send(Incoming::AgentBrowser(Box::new(make(reply))))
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

fn window_closed() -> String {
    "Ochre's window is closed.".to_owned()
}

impl PreviewHost for WindowHost {
    fn open_tab(
        &self,
        thread: &ThreadId,
        url: Option<&str>,
        show: bool,
        profile: &str,
    ) -> BoxFut<'_, Result<String, String>> {
        let (thread, url, profile) = (thread.clone(), url.map(str::to_owned), profile.to_owned());
        self.ask(
            move |reply| BrowserJob::Open {
                thread,
                url,
                show,
                profile,
                reply,
            },
            Err(window_closed()),
        )
    }

    fn attach(
        &self,
        thread: &ThreadId,
        tab: &str,
    ) -> BoxFut<'_, Result<Arc<dyn PageLink>, String>> {
        let (thread, tab) = (thread.clone(), tab.to_owned());
        self.ask(
            move |reply| BrowserJob::Attach { thread, tab, reply },
            Err(window_closed()),
        )
    }

    fn navigate(&self, thread: &ThreadId, tab: &str, url: &str) -> BoxFut<'_, Result<(), String>> {
        let (thread, tab, url) = (thread.clone(), tab.to_owned(), url.to_owned());
        self.ask(
            move |reply| BrowserJob::Navigate {
                thread,
                tab,
                url,
                reply,
            },
            Err(window_closed()),
        )
    }

    fn close_tab(&self, thread: &ThreadId, tab: &str) -> BoxFut<'_, ()> {
        let (thread, tab) = (thread.clone(), tab.to_owned());
        self.ask(move |reply| BrowserJob::Close { thread, tab, reply }, ())
    }

    fn set_appearance(&self, thread: &ThreadId, tab: &str, appearance: &str) -> BoxFut<'_, ()> {
        let (thread, tab, appearance) = (thread.clone(), tab.to_owned(), appearance.to_owned());
        self.ask(
            move |reply| BrowserJob::Appearance {
                thread,
                tab,
                appearance,
                reply,
            },
            (),
        )
    }

    fn set_viewport(&self, thread: &ThreadId, tab: &str, viewport: Viewport) -> BoxFut<'_, ()> {
        let (thread, tab) = (thread.clone(), tab.to_owned());
        self.ask(
            move |reply| BrowserJob::Viewport {
                thread,
                tab,
                viewport,
                reply,
            },
            (),
        )
    }

    fn is_shown(&self, tab: &str) -> bool {
        self.shown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(tab)
    }

    fn reveal(&self, thread: &ThreadId, tab: &str) -> BoxFut<'_, ()> {
        let (thread, tab) = (thread.clone(), tab.to_owned());
        self.ask(move |reply| BrowserJob::Reveal { thread, tab, reply }, ())
    }
}

/// A page's protocol connection for the tools.
struct WindowLink {
    thread: ThreadId,
    tab: String,
    sender: std::sync::mpsc::Sender<Incoming>,
    wake: rune::Waker,
    events: broadcast::Sender<CdpEvent>,
}

impl PageLink for WindowLink {
    fn send(&self, method: &str, params: Value) -> BoxFut<'_, Result<Value, String>> {
        let (reply, answer) = oneshot::channel();
        let job = BrowserJob::Cdp {
            thread: self.thread.clone(),
            tab: self.tab.clone(),
            method: method.to_owned(),
            params,
            session: None,
            reply,
        };
        let sent = self
            .sender
            .send(Incoming::AgentBrowser(Box::new(job)))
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
                .unwrap_or_else(|_| Err("The page is closed.".to_owned()))
        })
    }

    fn events(&self) -> broadcast::Receiver<CdpEvent> {
        self.events.subscribe()
    }
}

impl AppState {
    /// The window as the host of the agent browser tools; the host runner claims the role with it.
    pub(crate) fn agent_browser_host(&self, wake: rune::Waker) -> Arc<dyn PreviewHost> {
        Arc::new(WindowHost::new(
            self.sender.clone(),
            wake,
            self.browser.shown_tabs.clone(),
        ))
    }

    /// Runs one request of the tools, on the UI thread.
    pub(crate) fn agent_browser_job(&mut self, job: BrowserJob) {
        match job {
            BrowserJob::Open {
                thread,
                url,
                show,
                profile,
                reply,
            } => {
                let _ = reply.send(self.agent_open(&thread, url.as_deref(), show, &profile));
            }
            BrowserJob::Attach { thread, tab, reply } => {
                let _ = reply.send(self.agent_attach(&thread, &tab));
            }
            BrowserJob::Navigate {
                thread,
                tab,
                url,
                reply,
            } => {
                let _ = reply.send(self.agent_navigate(&thread, &tab, &url));
            }
            BrowserJob::Close { thread, tab, reply } => {
                if self
                    .browser
                    .tools
                    .float
                    .as_ref()
                    .is_some_and(|f| f.tab == tab)
                {
                    self.browser.tools.float = None;
                }
                self.browser.agent_links.remove(&tab);
                self.close_browser_tab(&tab);
                // The thread may not be the one on screen.
                self.client.preview_close(&thread, Some(&tab));
                let _ = reply.send(());
            }
            BrowserJob::Appearance {
                thread,
                tab,
                appearance,
                reply,
            } => {
                self.client.preview_adjust(
                    &thread,
                    &tab,
                    ochre_wire::preview::PreviewPatch::appearance(appearance.clone()),
                );
                if let Some(page) = self.browser.pages.get(&tab) {
                    page.view()
                        .set_color_scheme(ochre_wire::preview::emulated_color_scheme(&appearance));
                }
                self.browser_refresh_tabs();
                let _ = reply.send(());
            }
            BrowserJob::Viewport {
                thread,
                tab,
                viewport,
                reply,
            } => {
                self.agent_viewport(&thread, &tab, viewport);
                let _ = reply.send(());
            }
            BrowserJob::Reveal { thread, tab, reply } => {
                self.agent_reveal(&thread, &tab);
                let _ = reply.send(());
            }
            BrowserJob::Cdp {
                thread,
                tab,
                method,
                params,
                session,
                reply,
            } => {
                self.agent_cdp(&thread, &tab, &method, params, session, reply);
            }
        }
    }

    /// Opens a tab for an agent's thread (not necessarily the one on screen).
    pub(crate) fn agent_open(
        &mut self,
        thread: &ThreadId,
        url: Option<&str>,
        show: bool,
        profile: &str,
    ) -> Result<String, String> {
        let tab = self.client.preview_open(thread, url, Some(profile))?;
        let id = tab.tab_id.clone();
        self.browser_refresh_tabs();
        if let Some(url) = tab.nav.url().map(str::to_owned) {
            self.ensure_page(&id, thread, Some(&url));
        }
        if show {
            self.agent_reveal(thread, &id);
        }
        Ok(id)
    }

    /// Brings an agent's tab to the user's eye: floating when the Browser setting says so,
    /// else in the panel. A thread that is not open shows it when the user opens it.
    fn agent_reveal(&mut self, thread: &ThreadId, tab: &str) {
        self.browser_refresh_tabs();
        if self.selected.as_ref() != Some(thread) {
            return;
        }
        if self.settings.browser.auto_show_floating_preview
            && !self.browser.tools.auth.contains_key(tab)
        {
            self.browser_float(tab);
        } else {
            self.show_tab(crate::files::Tab::Browser(tab.to_owned()));
        }
    }

    /// Makes sure the tab has a page and wires its protocol to the tools.
    pub(crate) fn agent_attach(
        &mut self,
        thread: &ThreadId,
        tab: &str,
    ) -> Result<Arc<dyn PageLink>, String> {
        let url = self
            .client
            .preview_tabs(thread)
            .into_iter()
            .find(|t| t.tab_id == tab)
            .ok_or_else(|| "The tab is closed.".to_owned())
            .map(|t| t.nav.url().map(str::to_owned))?;
        if !self.browser.pages.contains_key(tab) && !self.ensure_page(tab, thread, url.as_deref()) {
            return Err("The browser is not available.".to_owned());
        }
        let events = self
            .browser
            .agent_links
            .entry(tab.to_owned())
            .or_insert_with(|| broadcast::channel(1024).0)
            .clone();
        self.subscribe_agent_events(tab);
        Ok(Arc::new(WindowLink {
            thread: thread.clone(),
            tab: tab.to_owned(),
            sender: self.sender.clone(),
            wake: self.wake.clone(),
            events,
        }))
    }

    /// Subscribes the tab's page to the events the tools read, once per page.
    pub(crate) fn subscribe_agent_events(&mut self, tab: &str) {
        let Some(events) = self.browser.agent_links.get(tab).cloned() else {
            return;
        };
        let Some(page) = self.browser.pages.get_mut(tab) else {
            return;
        };
        if page.agent_subscribed {
            return;
        }
        page.agent_subscribed = true;
        for name in EVENTS {
            let events = events.clone();
            let method = name.to_owned();
            page.view().cdp_subscribe(
                name,
                std::rc::Rc::new(move |params, _session| {
                    let _ = events.send(CdpEvent {
                        method: method.clone(),
                        params,
                    });
                }),
            );
        }
        for domain in DOMAINS {
            page.view()
                .cdp_send(domain, json!({}), None, Box::new(|_| {}));
        }
    }

    pub(crate) fn agent_navigate(
        &mut self,
        thread: &ThreadId,
        tab: &str,
        url: &str,
    ) -> Result<(), String> {
        let current = self
            .client
            .preview_tabs(thread)
            .into_iter()
            .find(|t| t.tab_id == tab)
            .ok_or_else(|| "The tab is closed.".to_owned())?;
        self.client.preview_report(
            thread,
            tab,
            TabReport {
                nav: NavStatus::Loading {
                    url: url.to_owned(),
                    title: String::new(),
                },
                can_go_back: current.can_go_back,
                can_go_forward: current.can_go_forward,
            },
        );
        if !self.ensure_page(tab, thread, Some(url)) {
            return Err("The browser is not available.".to_owned());
        }
        if let Some(page) = self.browser.pages.get_mut(tab) {
            page.stage = 1;
        }
        self.browser_refresh_tabs();
        self.subscribe_agent_events(tab);
        Ok(())
    }

    /// A size for a tab the window may not be showing: the page gets the emulated size either way.
    fn agent_viewport(&mut self, thread: &ThreadId, tab: &str, viewport: Viewport) {
        self.client.preview_adjust(
            thread,
            tab,
            ochre_wire::preview::PreviewPatch::viewport(viewport.clone()),
        );
        self.browser_refresh_tabs();
        if self.browser.tools.areas.contains_key(tab) {
            self.relayout(tab);
        } else if let Some(page) = self.browser.pages.get(tab) {
            let device = viewport.size().map(|(w, h)| (w, h, 1.0));
            page.view().set_device(device);
            self.browser.tools.emulated.insert(tab.to_owned(), device);
        }
    }

    pub(crate) fn agent_cdp(
        &mut self,
        thread: &ThreadId,
        tab: &str,
        method: &str,
        params: Value,
        session: Option<String>,
        reply: Reply<Result<Value, String>>,
    ) {
        // The window's own questions, not the page's.
        match method {
            "Ochre.pendingAuth" => {
                let _ = reply.send(Ok(self.agent_pending_auth(tab)));
                return;
            }
            "Ochre.dismissAuth" => {
                let id = params["authChallengeId"].as_str().unwrap_or_default();
                let _ = reply.send(self.agent_dismiss_auth(tab, id));
                return;
            }
            _ => {}
        }
        // A page the window let go of (too many open) is made again for the call.
        if !self.browser.pages.contains_key(tab) {
            let Some(entry) = self
                .client
                .preview_tabs(thread)
                .into_iter()
                .find(|t| t.tab_id == tab)
            else {
                let _ = reply.send(Err("The tab is closed.".to_owned()));
                return;
            };
            let url = entry.nav.url().map(str::to_owned);
            if !self.ensure_page(tab, thread, url.as_deref()) {
                let _ = reply.send(Err("The page is closed.".to_owned()));
                return;
            }
            self.subscribe_agent_events(tab);
        }
        let Some(page) = self.browser.pages.get(tab) else {
            let _ = reply.send(Err("The page is closed.".to_owned()));
            return;
        };
        page.view().cdp_send(
            method,
            params,
            session.as_deref(),
            Box::new(move |answer| {
                let _ = reply.send(answer);
            }),
        );
    }

    /// The page says a person used it.
    pub(crate) fn agent_browser_human_input(&self, tab: &str) {
        if let Some(thread) = self.browser.page_thread(tab) {
            self.client.preview_human_input(&thread, tab);
        }
    }

    /// Records which tabs the window shows, for `preview_status`.
    pub(crate) fn publish_shown_tabs(&self) {
        let now: HashSet<String> = self
            .browser
            .pages
            .iter()
            .filter(|(_, p)| p.visible.get())
            .map(|(id, _)| id.clone())
            .collect();
        let mut shown = self
            .browser
            .shown_tabs
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if *shown != now {
            let mut tabs: Vec<String> = now.iter().cloned().collect();
            tabs.sort();
            *shown = now;
            self.client.host_shown(tabs);
        }
    }
}
