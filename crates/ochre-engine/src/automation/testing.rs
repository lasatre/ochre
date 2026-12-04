//! A scripted page and window for tests: answers protocol commands from a closure, raises events
//! on demand and keeps a registry like the real window does.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ochre_core::ThreadId;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::{BoxFut, CdpEvent, PageLink, PreviewHost};
use crate::preview::{NavStatus, PreviewRegistry, TabReport, Viewport};

pub type Script = dyn Fn(&str, &Value) -> Result<Value, String> + Send + Sync;

pub struct FakeLink {
    script: Box<Script>,
    pub calls: Mutex<Vec<(String, Value)>>,
    events: broadcast::Sender<CdpEvent>,
}

impl FakeLink {
    pub fn new(
        script: impl Fn(&str, &Value) -> Result<Value, String> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            script: Box::new(script),
            calls: Mutex::new(Vec::new()),
            events: broadcast::channel(256).0,
        })
    }

    pub fn raise(&self, method: &str, params: Value) {
        let _ = self.events.send(CdpEvent {
            method: method.to_owned(),
            params,
        });
    }

    pub fn params_of(&self, method: &str) -> Vec<Value> {
        self.calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(m, _)| m == method)
            .map(|(_, p)| p.clone())
            .collect()
    }
}

impl PageLink for FakeLink {
    fn send(&self, method: &str, params: Value) -> BoxFut<'_, Result<Value, String>> {
        self.calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((method.to_owned(), params.clone()));
        let answer = (self.script)(method, &params);
        Box::pin(async move { answer })
    }

    fn events(&self) -> broadcast::Receiver<CdpEvent> {
        self.events.subscribe()
    }
}

pub struct FakeHost {
    pub registry: Arc<PreviewRegistry>,
    pub link: Arc<FakeLink>,
    pub log: Mutex<Vec<String>>,
    pub shown: Mutex<Vec<String>>,
    /// The error name the next navigation ends in, as the browser's error page.
    pub fail_with: Mutex<Option<String>>,
    /// A page that finished loading before anything attached: no load events are raised.
    pub quiet_open: AtomicBool,
}

impl FakeHost {
    pub fn new(registry: Arc<PreviewRegistry>, link: Arc<FakeLink>) -> Arc<Self> {
        Arc::new(Self {
            registry,
            link,
            log: Mutex::new(Vec::new()),
            shown: Mutex::new(Vec::new()),
            fail_with: Mutex::new(None),
            quiet_open: AtomicBool::new(false),
        })
    }

    fn note(&self, line: String) {
        self.log
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(line);
    }

    pub fn log(&self) -> Vec<String> {
        self.log.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl PreviewHost for FakeHost {
    fn open_tab(
        &self,
        thread: &ThreadId,
        url: Option<&str>,
        show: bool,
        profile: &str,
    ) -> BoxFut<'_, Result<String, String>> {
        let tab = self
            .registry
            .open_with(thread, url, 1.0, "system", Viewport::Fill, profile);
        self.note(format!(
            "open {} show={show} profile={profile}",
            url.unwrap_or("-")
        ));
        if show {
            self.shown
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(tab.tab_id.clone());
        }
        // The page loads at once.
        if let Some(url) = url {
            self.registry.report(
                thread,
                &tab.tab_id,
                TabReport {
                    nav: NavStatus::Success {
                        url: url.to_owned(),
                        title: "Test page".into(),
                    },
                    can_go_back: false,
                    can_go_forward: false,
                },
            );
            let link = self.link.clone();
            let quiet = self.quiet_open.load(Ordering::SeqCst);
            tokio::spawn(async move {
                if quiet {
                    return;
                }
                tokio::task::yield_now().await;
                link.raise("Page.frameNavigated", json!({"frame": {"id": "main"}}));
                link.raise("Page.loadEventFired", json!({}));
            });
        }
        Box::pin(async move { Ok(tab.tab_id) })
    }

    fn attach(&self, _: &ThreadId, _: &str) -> BoxFut<'_, Result<Arc<dyn PageLink>, String>> {
        let link: Arc<dyn PageLink> = self.link.clone();
        Box::pin(async move { Ok(link) })
    }

    fn navigate(&self, thread: &ThreadId, tab: &str, url: &str) -> BoxFut<'_, Result<(), String>> {
        self.note(format!("navigate {url}"));
        let report = |nav: NavStatus| TabReport {
            nav,
            can_go_back: true,
            can_go_forward: false,
        };
        self.registry.report(
            thread,
            tab,
            report(NavStatus::Loading {
                url: url.to_owned(),
                title: String::new(),
            }),
        );
        let fail = self
            .fail_with
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let (link, registry) = (self.link.clone(), self.registry.clone());
        let (thread, tab, url) = (thread.clone(), tab.to_owned(), url.to_owned());
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            link.raise("Page.frameNavigated", json!({"frame": {"id": "main"}}));
            link.raise("Page.loadEventFired", json!({}));
            let nav = match fail {
                Some(description) => NavStatus::LoadFailed {
                    url,
                    title: String::new(),
                    description,
                    download: None,
                },
                None => NavStatus::Success {
                    url,
                    title: "Test page".into(),
                },
            };
            registry.report(&thread, &tab, report(nav));
        });
        Box::pin(async { Ok(()) })
    }

    fn close_tab(&self, thread: &ThreadId, tab: &str) -> BoxFut<'_, ()> {
        self.note(format!("close {tab}"));
        self.registry.close(thread, Some(tab));
        Box::pin(async {})
    }

    fn set_appearance(&self, thread: &ThreadId, tab: &str, appearance: &str) -> BoxFut<'_, ()> {
        self.note(format!("appearance {appearance}"));
        let appearance = appearance.to_owned();
        self.registry
            .adjust(thread, tab, |t| t.appearance = appearance);
        Box::pin(async {})
    }

    fn set_viewport(&self, thread: &ThreadId, tab: &str, viewport: Viewport) -> BoxFut<'_, ()> {
        self.note(format!("viewport {viewport:?}"));
        self.registry.adjust(thread, tab, |t| t.viewport = viewport);
        Box::pin(async {})
    }

    fn is_shown(&self, tab: &str) -> bool {
        self.shown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|t| t == tab)
    }

    fn reveal(&self, _: &ThreadId, tab: &str) -> BoxFut<'_, ()> {
        self.shown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(tab.to_owned());
        Box::pin(async {})
    }
}
