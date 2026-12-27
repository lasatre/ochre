//! A client's copy of the browser tabs and the "Recently used" history. The window reads them in
//! the render path and changes them as the page moves, so a change lands in the copy at once and
//! goes to the host through one ordered queue (reports of the same tab coalesce). The host's
//! view arrives on the `preview-tabs` topic and replaces the copy whenever nothing of ours is on
//! its way, so the copy cannot be overwritten by a view older than a change we made.

use crate::client::Client;
use ochre_core::{ProjectId, ThreadId};
use ochre_wire::method;
use ochre_wire::preview::{
    AdjustParams, BrowserHistory, CloseParams, FaviconParams, PreviewPatch, PreviewRegistry,
    PreviewTab, RecordingTab, ReportParams, TabParams, TabReport, TabsView, TitleParams,
    VisitParams,
};
use serde_json::Value;
use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;

/// One change on its way to the host.
pub(crate) struct Op {
    method: &'static str,
    params: Value,
    /// Reports and adjustments of one tab coalesce while they wait.
    key: Option<(&'static str, ThreadId, String)>,
}

#[derive(Default)]
pub(crate) struct Queue {
    ops: VecDeque<Op>,
    running: bool,
    /// Changes made to the copy whose message is not in `ops` yet.
    changing: usize,
    /// Moves with every message, so a view read before the last one is told apart.
    sent: u64,
}

/// Held from a change to the copy until its message is queued.
struct Changing<'a>(&'a Mirror);

impl Drop for Changing<'_> {
    fn drop(&mut self) {
        self.0.lock_queue().changing -= 1;
    }
}

#[derive(Default)]
pub(crate) struct Mirror {
    registry: PreviewRegistry,
    recording: Mutex<Vec<RecordingTab>>,
    history: Mutex<(BrowserHistory, HashSet<ProjectId>)>,
    queue: Mutex<Queue>,
    /// What a window that claimed a role owes the host (answers, events); in order, never read back.
    pub(crate) host_queue: Mutex<Queue>,
    /// The last server addresses sent, so a tick that repeats them sends nothing.
    urls: Mutex<Option<Vec<String>>>,
}

fn now_ms() -> i64 {
    ochre_core::time::now_millis()
}

impl Mirror {
    fn queue_of(&self, host: bool) -> &Mutex<Queue> {
        if host { &self.host_queue } else { &self.queue }
    }

    fn lock_queue(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn change(&self) -> Changing<'_> {
        self.lock_queue().changing += 1;
        Changing(self)
    }

    /// Takes in the host's view unless a change of ours is still on its way.
    pub(crate) fn accept(&self, view: TabsView) {
        self.accept_read_at(view, None);
    }

    /// [`Self::accept`] of a view asked for when `sent` messages had gone out: an answer from
    /// before our last change would take it back until the next one lands.
    fn accept_read_at(&self, view: TabsView, sent: Option<u64>) {
        let queue = self.lock_queue();
        let idle = queue.ops.is_empty() && !queue.running && queue.changing == 0;
        if idle && sent.is_none_or(|sent| sent == queue.sent) {
            self.apply(view);
        }
    }

    fn apply(&self, view: TabsView) {
        let moved = self.registry.replace(view.tabs);
        let recording_moved = {
            let mut held = self.recording.lock().unwrap_or_else(|e| e.into_inner());
            let moved = *held != view.recording;
            *held = view.recording;
            moved
        };
        if recording_moved && !moved {
            self.registry.touch();
        }
    }
}

impl Client {
    /// Reads the tabs once and starts following the host's (hold the guard for the window's
    /// life). The desktop's own window blocks for the first read; a browser page and a window on a
    /// paired machine never do, so their copy fills when the read lands.
    pub fn preview_follow(&self) -> crate::TopicWatch {
        #[cfg(not(target_arch = "wasm32"))]
        if self.may_wait()
            && let Ok(view) = self.call_bounded::<method::PreviewTabsRead>(Default::default())
        {
            self.inner.preview.apply(view);
        }
        if !self.may_wait() {
            let client = self.clone();
            self.spawn(async move {
                if let Ok(view) = client
                    .call::<method::PreviewTabsRead>(Default::default())
                    .await
                {
                    client.inner.preview.apply(view);
                }
            });
        }
        self.watch_topic(ochre_wire::preview::TOPIC)
    }

    /// A thread's tabs, oldest first.
    pub fn preview_tabs(&self, thread: &ThreadId) -> Vec<PreviewTab> {
        self.inner.preview.registry.list(thread)
    }

    /// The tabs of every thread that use a browser profile.
    pub fn preview_tabs_in_profile(&self, profile: &str) -> Vec<PreviewTab> {
        self.inner.preview.registry.in_profile(profile)
    }

    /// Moves whenever a tab opens, closes or changes, here or on the host.
    pub fn preview_revision(&self) -> u64 {
        self.inner.preview.registry.revision()
    }

    /// The thread's tabs being recorded now.
    pub fn preview_recording_tabs(&self, thread: &ThreadId) -> Vec<String> {
        self.inner
            .preview
            .recording
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|r| &r.thread == thread)
            .map(|r| r.tab.clone())
            .collect()
    }

    /// Opens a tab on the host (it names the tab) and puts it in the copy. The error is the
    /// host's message. Blocks for the answer, so a browser page, which never blocks and shows
    /// no web views of its own, always gets an error.
    pub fn preview_open(
        &self,
        thread: &ThreadId,
        input: Option<&str>,
        profile: Option<&str>,
    ) -> Result<PreviewTab, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (thread, input, profile);
            Err("A browser page opens no tabs; use the host's window.".to_owned())
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.may_wait() {
            self.preview_open_blocking(thread, input, profile)
        } else {
            Err("This window opens no tabs for another machine.".to_owned())
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn preview_open_blocking(
        &self,
        thread: &ThreadId,
        input: Option<&str>,
        profile: Option<&str>,
    ) -> Result<PreviewTab, String> {
        let tab = self
            .call_bounded::<method::PreviewOpen>(ochre_wire::preview::OpenParams {
                thread: thread.clone(),
                input: input.map(str::to_owned),
                profile: profile.map(str::to_owned),
            })
            .map_err(|e| e.message())?;
        self.inner.preview.registry.insert(tab.clone());
        Ok(tab)
    }

    /// Records where a tab is now; says whether that changed it.
    pub fn preview_report(&self, thread: &ThreadId, tab: &str, report: TabReport) -> bool {
        let _changing = self.inner.preview.change();
        let changed = self
            .inner
            .preview
            .registry
            .report(thread, tab, report.clone());
        self.enqueue(
            "preview_report",
            &ReportParams {
                thread: thread.clone(),
                tab: tab.to_owned(),
                report,
            },
            Some(("report", thread.clone(), tab.to_owned())),
        );
        changed
    }

    /// Changes a tab's zoom, appearance or size.
    pub fn preview_adjust(&self, thread: &ThreadId, tab: &str, patch: PreviewPatch) -> bool {
        let _changing = self.inner.preview.change();
        let changed = self
            .inner
            .preview
            .registry
            .adjust(thread, tab, |t| patch.apply(t));
        self.enqueue(
            "preview_adjust",
            &AdjustParams {
                thread: thread.clone(),
                tab: tab.to_owned(),
                patch,
            },
            None,
        );
        changed
    }

    pub fn preview_set_favicon(&self, thread: &ThreadId, tab: &str, favicon: &str) {
        let _changing = self.inner.preview.change();
        self.inner
            .preview
            .registry
            .set_favicon(thread, tab, favicon);
        self.enqueue(
            "preview_favicon_set",
            &FaviconParams {
                thread: thread.clone(),
                tab: tab.to_owned(),
                favicon: favicon.to_owned(),
            },
            Some(("favicon", thread.clone(), tab.to_owned())),
        );
    }

    /// Closes one tab, or every tab of the thread; returns the ids closed.
    pub fn preview_close(&self, thread: &ThreadId, tab: Option<&str>) -> Vec<String> {
        let _changing = self.inner.preview.change();
        let closed = self.inner.preview.registry.close(thread, tab);
        self.enqueue(
            "preview_close",
            &CloseParams {
                thread: thread.clone(),
                tab: tab.map(str::to_owned),
            },
            None,
        );
        closed
    }

    /// A person's input reached the page: they take control from the agent for a moment.
    pub fn preview_human_input(&self, thread: &ThreadId, tab: &str) {
        self.enqueue(
            "preview_human_input",
            &TabParams {
                thread: thread.clone(),
                tab: tab.to_owned(),
            },
            Some(("input", thread.clone(), tab.to_owned())),
        );
    }

    /// The pages a project's previews visited, newest first. The first read of a project asks the
    /// host (blocking in the desktop's own window; others show nothing until the answer lands); the copy
    /// follows this client's own visits after that.
    pub fn browser_history(&self, project: &ProjectId) -> Vec<ochre_wire::preview::HistoryEntry> {
        let known = self
            .inner
            .preview
            .history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .1
            .contains(project);
        if !known {
            #[cfg(not(target_arch = "wasm32"))]
            if self.may_wait() {
                let entries = self
                    .call_bounded::<method::BrowserHistoryRead>(
                        ochre_wire::projects::ProjectParams {
                            project_id: project.clone(),
                        },
                    )
                    .unwrap_or_default();
                let mut held = self
                    .inner
                    .preview
                    .history
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                held.0.set_entries(project.as_str(), entries);
                held.1.insert(project.clone());
            }
            if !self.may_wait() {
                self.inner
                    .preview
                    .history
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .1
                    .insert(project.clone());
                let (client, project) = (self.clone(), project.clone());
                self.spawn(async move {
                    let entries = client
                        .call::<method::BrowserHistoryRead>(ochre_wire::projects::ProjectParams {
                            project_id: project.clone(),
                        })
                        .await
                        .unwrap_or_default();
                    let mut held = client
                        .inner
                        .preview
                        .history
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    held.0.set_entries(project.as_str(), entries);
                    drop(held);
                    client.inner.preview.registry.touch();
                });
            }
        }
        self.inner
            .preview
            .history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0
            .entries(project.as_str())
            .to_vec()
    }

    pub fn browser_record_visit(&self, project: &ProjectId, url: &str) {
        self.inner
            .preview
            .history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0
            .record_visit(project.as_str(), url, now_ms());
        self.enqueue(
            "browser_visit_record",
            &VisitParams {
                project: project.clone(),
                url: url.to_owned(),
            },
            None,
        );
    }

    pub fn browser_record_title(
        &self,
        project: &ProjectId,
        url: &str,
        title: &str,
        only_if_untitled: bool,
    ) {
        self.inner
            .preview
            .history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0
            .set_title(project.as_str(), url, title, only_if_untitled);
        self.enqueue(
            "browser_title_record",
            &TitleParams {
                project: project.clone(),
                url: url.to_owned(),
                title: title.to_owned(),
                only_if_untitled,
            },
            None,
        );
    }

    pub fn browser_remove_history_url(&self, project: &ProjectId, url: &str) {
        self.inner
            .preview
            .history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0
            .remove_url(project.as_str(), url);
        self.enqueue(
            "browser_history_remove",
            &VisitParams {
                project: project.clone(),
                url: url.to_owned(),
            },
            None,
        );
    }

    /// The addresses the empty state also probes; an empty list stops probing. Sends only a change.
    pub fn preview_server_urls(&self, urls: &[String]) {
        {
            let mut last = self
                .inner
                .preview
                .urls
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if last.as_deref() == Some(urls) {
                return;
            }
            *last = Some(urls.to_vec());
        }
        self.enqueue(
            "preview_server_urls_set",
            &ochre_wire::preview::ServerUrls {
                urls: urls.to_vec(),
            },
            None,
        );
    }

    /// The window's colours, for the agent's cursor and the click ring in recordings.
    pub fn set_recording_theme(&self, primary: [u8; 3], background: [u8; 3]) {
        self.enqueue(
            "recording_theme_set",
            &ochre_wire::preview::RecordingColors {
                primary,
                background,
            },
            None,
        );
    }

    /// Queues a change for the host. Changes go in order, one at a time; one that is still
    /// waiting and has the same key is replaced by the newer.
    fn enqueue(
        &self,
        method: &'static str,
        params: &impl serde::Serialize,
        key: Option<(&'static str, ThreadId, String)>,
    ) {
        self.enqueue_on(false, method, params, key);
    }

    pub(crate) fn enqueue_on(
        &self,
        host: bool,
        method: &'static str,
        params: &impl serde::Serialize,
        key: Option<(&'static str, ThreadId, String)>,
    ) {
        let Ok(params) = serde_json::to_value(params) else {
            return;
        };
        let start = {
            let mut queue = self
                .inner
                .preview
                .queue_of(host)
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match (&key, queue.ops.back_mut()) {
                (Some(key), Some(last)) if last.key.as_ref() == Some(key) => {
                    last.params = params;
                }
                _ => queue.ops.push_back(Op {
                    method,
                    params,
                    key,
                }),
            }
            queue.sent += 1;
            !std::mem::replace(&mut queue.running, true)
        };
        if start {
            let client = self.clone();
            self.inner
                .spawner
                .spawn(async move { client.drain(host).await });
        }
    }

    async fn drain(&self, host: bool) {
        let sent = loop {
            let op = {
                let mut queue = self
                    .inner
                    .preview
                    .queue_of(host)
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                match queue.ops.pop_front() {
                    Some(op) => op,
                    None => {
                        queue.running = false;
                        break queue.sent;
                    }
                }
            };
            let _ = self.call_raw(op.method, op.params).await;
        };
        if host {
            return;
        }
        // Our changes are all on the host: its view is the truth again.
        if let Ok(view) = self
            .call::<method::PreviewTabsRead>(Default::default())
            .await
        {
            self.inner.preview.accept_read_at(view, Some(sent));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_tab(url: &str) -> TabsView {
        let registry = PreviewRegistry::default();
        let mut tab = registry.open_with(
            &ThreadId::from("t"),
            None,
            1.0,
            "system",
            ochre_wire::preview::Viewport::Fill,
            "default",
        );
        tab.nav = ochre_wire::preview::NavStatus::Loading {
            url: url.to_owned(),
            title: String::new(),
        };
        registry.insert(tab);
        TabsView {
            tabs: registry.all(),
            ..Default::default()
        }
    }

    #[test]
    fn a_view_from_before_our_last_change_does_not_take_it_back() {
        let mirror = Mirror::default();
        mirror.apply(with_tab("https://new.example/"));
        let shown = || mirror.registry.all()[0].nav.url().map(str::to_owned);
        // The change is in the copy, its message is not queued yet.
        let changing = mirror.change();
        mirror.accept(with_tab("https://old.example/"));
        assert_eq!(shown().as_deref(), Some("https://new.example/"));
        drop(changing);
        // The view was asked for before the last message, which has landed since.
        mirror.lock_queue().sent = 2;
        mirror.accept_read_at(with_tab("https://old.example/"), Some(1));
        assert_eq!(shown().as_deref(), Some("https://new.example/"));
        mirror.accept_read_at(with_tab("https://now.example/"), Some(2));
        assert_eq!(shown().as_deref(), Some("https://now.example/"));
    }
}
