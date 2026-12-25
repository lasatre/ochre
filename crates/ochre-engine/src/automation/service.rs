//! The browser tools' operations: which tab a call means, who may act on it, and what each
//! operation does (T3's `PreviewAutomationBroker.ts` and `ServerBrowser.ts` `runOperation`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ochre_core::ThreadId;
use serde_json::{Value, json};

use super::errors::{AutomationError, ControlReason};
use super::page::{Button, DEFAULT_TIMEOUT_MS, Run, Selector};
use super::tab::{TabAuto, TabData};
use super::{Owner, PageLink, PreviewHost};
use crate::browser_profile::{self, BrowserProfile};
use crate::preview::{
    NavStatus, PreviewRegistry, PreviewTab, Viewport, normalize_preview_url, viewport_preset,
};
use crate::recording::{self, Artifact, Env, Recordings};

/// T3's per-agent and overall tab limits.
pub const AGENT_TAB_LIMIT: usize = 8;
pub const TAB_LIMIT: usize = 32;
/// An agent's hidden tab idle this long gives its slot to a new tab when the browser is full
/// (T3's `AGENT_TAB_IDLE_MS`).
const AGENT_TAB_IDLE: Duration = Duration::from_secs(30 * 60);
/// The deadline for ending a recording and handing the file over (T3's own).
pub const PREVIEW_RECORDING_STOP_TIMEOUT_MS: u64 = 120_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Status,
    Open,
    Navigate,
    Snapshot,
    Click,
    Type,
    Press,
    Scroll,
    Evaluate,
    WaitFor,
    Resize,
    SetColorScheme,
    Dialog,
    Close,
    Upload,
    Hover,
    Select,
    Drag,
    RecordingStart,
    RecordingStop,
}

impl Op {
    /// T3's operation name, as its error messages say it.
    pub fn name(self) -> &'static str {
        match self {
            Op::Status => "status",
            Op::Open => "open",
            Op::Navigate => "navigate",
            Op::Snapshot => "snapshot",
            Op::Click => "click",
            Op::Type => "type",
            Op::Press => "press",
            Op::Scroll => "scroll",
            Op::Evaluate => "evaluate",
            Op::WaitFor => "waitFor",
            Op::Resize => "resize",
            Op::SetColorScheme => "setColorScheme",
            Op::Dialog => "dialog",
            Op::Close => "close",
            Op::Upload => "upload",
            Op::Hover => "hover",
            Op::Select => "select",
            Op::Drag => "drag",
            Op::RecordingStart => "recordingStart",
            Op::RecordingStop => "recordingStop",
        }
    }

    /// Reads stay available while a person or another agent has the tab.
    fn is_read(self) -> bool {
        matches!(self, Op::Status | Op::Snapshot | Op::WaitFor)
    }

    /// Whether the call records an entry on the tab's timeline.
    fn records(self) -> bool {
        matches!(
            self,
            Op::Navigate
                | Op::Click
                | Op::Type
                | Op::Press
                | Op::Scroll
                | Op::Upload
                | Op::Hover
                | Op::Select
                | Op::Drag
        )
    }
}

pub struct Request {
    pub thread: ThreadId,
    pub op: Op,
    pub input: Value,
    /// A tab the caller named; none means its current one.
    pub tab_id: Option<String>,
    pub timeout_ms: Option<u64>,
    /// Background metadata reads must not change the agent's current tab.
    pub update_current: bool,
    /// Where recordings go and how they are made; the facade fills it in.
    pub recording: Option<Env>,
}

impl Request {
    pub fn new(thread: ThreadId, op: Op, input: Value) -> Self {
        Self {
            thread,
            op,
            input,
            tab_id: None,
            timeout_ms: None,
            update_current: true,
            recording: None,
        }
    }
}

#[derive(Default)]
pub struct PreviewAutomation {
    host: Mutex<Option<Arc<dyn PreviewHost>>>,
    tabs: Mutex<HashMap<(ThreadId, String), Arc<TabAuto>>>,
    current: Mutex<HashMap<ThreadId, String>>,
    recordings: Recordings,
    profiles: Mutex<Profiles>,
    activity: Arc<super::focus::Activity>,
}

/// The browser profiles an agent can open a tab in, and the one a tab opens in unless it
/// says (the facade fills them in before every call).
pub struct Profiles {
    pub all: Vec<BrowserProfile>,
    pub default_id: String,
}

impl Default for Profiles {
    fn default() -> Self {
        Self {
            all: browser_profile::resolve(&[]),
            default_id: browser_profile::DEFAULT_ID.to_owned(),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn s(input: &Value, key: &str) -> Option<String> {
    input[key].as_str().map(str::to_owned)
}

fn selector_of(input: &Value) -> Selector {
    Selector {
        locator: s(input, "locator"),
        selector: s(input, "selector"),
    }
}

fn setting_json(viewport: &Viewport) -> Value {
    match viewport {
        Viewport::Fill => json!({"_tag": "fill"}),
        Viewport::Freeform { width, height } => {
            json!({"_tag": "freeform", "width": width, "height": height})
        }
        Viewport::Preset { id, width, height } => {
            json!({"_tag": "preset", "width": width, "height": height, "presetId": id})
        }
    }
}

fn nav_json(nav: &NavStatus) -> Value {
    match nav {
        NavStatus::Idle => json!({"_tag": "Idle"}),
        NavStatus::Loading { url, title } => json!({"_tag": "Loading", "url": url, "title": title}),
        NavStatus::Success { url, title } => json!({"_tag": "Success", "url": url, "title": title}),
        NavStatus::LoadFailed {
            url,
            title,
            description,
            download,
        } => {
            let mut v = json!({"_tag": "LoadFailed", "url": url, "title": title, "code": net_error_code(description), "description": description});
            if let Some(d) = download {
                v["download"] = json!({"id": d.file_name, "fileName": d.file_name});
            }
            v
        }
    }
}

/// T3's table of net error names to Chromium's codes.
fn net_error_code(name: &str) -> i64 {
    match name {
        "ERR_FAILED" => -2,
        "ERR_TIMED_OUT" => -7,
        "ERR_CONNECTION_CLOSED" => -100,
        "ERR_CONNECTION_RESET" => -101,
        "ERR_CONNECTION_REFUSED" => -102,
        "ERR_NAME_NOT_RESOLVED" => -105,
        "ERR_INTERNET_DISCONNECTED" => -106,
        "ERR_ADDRESS_UNREACHABLE" => -109,
        "ERR_CERT_AUTHORITY_INVALID" => -202,
        "ERR_EMPTY_RESPONSE" => -324,
        _ => -2,
    }
}

fn iso(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default()
}

/// What a navigation resolves to: `url`, or a dev server's port on this machine.
pub fn resolve_navigation_url(input: &Value) -> Result<String, AutomationError> {
    let normalize = |raw: &str| {
        normalize_preview_url(raw)
            .map_err(|e| AutomationError::execution("navigate", e.to_string()))
    };
    if let Some(url) = input["url"].as_str() {
        return normalize(url);
    }
    let target = &input["target"];
    if target["kind"] == "url" {
        return normalize(target["url"].as_str().unwrap_or_default());
    }
    let port = target["port"].as_u64().unwrap_or(0);
    let path = target["path"].as_str().unwrap_or_default();
    let protocol = target["protocol"].as_str().unwrap_or("http");
    let slash = if path.starts_with('/') || path.is_empty() {
        ""
    } else {
        "/"
    };
    Ok(format!("{protocol}://localhost:{port}{slash}{path}"))
}

impl PreviewAutomation {
    /// The pages are reached through the window that shows them, so a change of window drops
    /// their links; the next tool call connects through the new one.
    pub fn set_host(&self, host: Option<Arc<dyn PreviewHost>>) {
        *lock(&self.host) = host;
        for tab in lock(&self.tabs).values() {
            *lock(&tab.link) = None;
        }
    }

    pub fn host(&self) -> Option<Arc<dyn PreviewHost>> {
        lock(&self.host).clone()
    }

    /// Whether `host` is the one that is set now.
    pub fn host_is(&self, host: &Arc<dyn PreviewHost>) -> bool {
        lock(&self.host)
            .as_ref()
            .is_some_and(|set| Arc::ptr_eq(set, host))
    }

    /// The page's human input, reported by the window.
    pub fn human_input(&self, thread: &ThreadId, tab: &str) {
        if let Some(tab) = lock(&self.tabs).get(&(thread.clone(), tab.to_owned())) {
            tab.control.human_input();
        }
    }

    /// An agent turn began or ended on the thread: its tabs stay focused while one runs.
    pub fn agent_turn(&self, thread: &ThreadId, turn: &str, active: bool) {
        if active {
            self.activity.begin(thread, turn);
        } else {
            self.activity.end(thread, turn);
        }
    }

    /// The open file chooser, with the `accept` list of its input (T3 reports it in `preview_status`).
    async fn chooser_with_accept(&self, tab: &Arc<TabAuto>) -> Option<super::tab::Chooser> {
        let chooser = tab.data().chooser.clone()?;
        if chooser.accept.is_some() {
            return Some(chooser);
        }
        let mut accept = None;
        if let (Some(node), Some(link)) = (chooser.backend_node_id, tab.link()) {
            let read = async {
                let resolved = link
                    .send("DOM.resolveNode", json!({"backendNodeId": node}))
                    .await
                    .ok()?;
                let object = resolved["object"]["objectId"].as_str()?.to_owned();
                let value = link
                    .send(
                        "Runtime.callFunctionOn",
                        json!({
                            "objectId": object,
                            "functionDeclaration": "function () { return this.getAttribute('accept') || ''; }",
                            "returnByValue": true,
                        }),
                    )
                    .await
                    .ok()?;
                value["result"]["value"].as_str().map(str::to_owned)
            };
            if let Ok(Some(found)) = tokio::time::timeout(Duration::from_millis(500), read).await {
                accept = Some(found.chars().take(1024).collect::<String>());
            }
        }
        // A read that failed is tried again on the next status.
        if accept.is_some() {
            let mut data = tab.data();
            if let Some(current) = data.chooser.as_mut()
                && current.backend_node_id == chooser.backend_node_id
            {
                current.accept.clone_from(&accept);
            }
        }
        Some(super::tab::Chooser { accept, ..chooser })
    }

    /// T3's `markUsed`: the agent's own tabs, and the one named, were just used.
    fn mark_used(&self, thread: &ThreadId, tab_id: Option<&str>) {
        let now = Instant::now();
        for tab in lock(&self.tabs).values() {
            if &tab.thread == thread
                && (tab.control.agent_id.as_ref() == Some(thread) || tab_id == Some(&tab.tab_id))
            {
                *lock(&tab.used_at) = now;
            }
        }
    }

    /// T3's `freeIdleAgentSlot`: a full browser closes the agent-owned hidden tab idle longest
    /// past the idle limit, when this agent has room for another tab.
    async fn free_idle_slot(
        &self,
        host: &Arc<dyn PreviewHost>,
        me: &ThreadId,
        reg: &PreviewRegistry,
    ) {
        while lock(&self.tabs).len() >= TAB_LIMIT && self.owned_by(me).len() < AGENT_TAB_LIMIT {
            let longest_idle = {
                let tabs: Vec<_> = lock(&self.tabs).values().cloned().collect();
                tabs.into_iter()
                    .filter(|t| {
                        t.control.agent_id.is_some()
                            && !host.is_shown(&t.tab_id)
                            && lock(&t.used_at).elapsed() > AGENT_TAB_IDLE
                    })
                    .max_by_key(|t| lock(&t.used_at).elapsed())
            };
            let Some(tab) = longest_idle else { return };
            self.recordings.discard(&tab.tab_id).await;
            reg.touch();
            host.close_tab(&tab.thread, &tab.tab_id).await;
            self.forget(&tab.thread, &tab.tab_id);
        }
    }

    fn forget(&self, thread: &ThreadId, tab_id: &str) {
        if let Some(tab) = lock(&self.tabs).remove(&(thread.clone(), tab_id.to_owned())) {
            tab.control.close();
        }
        let mut current = lock(&self.current);
        if current.get(thread).is_some_and(|c| c == tab_id) {
            current.remove(thread);
        }
    }

    /// The thread's tab by id, tracked here (a tab the user opened is unclaimed).
    fn tab_of(&self, reg: &PreviewRegistry, thread: &ThreadId, id: &str) -> Option<Arc<TabAuto>> {
        let mut tabs = lock(&self.tabs);
        // Tabs closed behind our back are not tracked any more.
        let live = reg.list(thread);
        tabs.retain(|(t, tab), auto| {
            if t == thread && !live.iter().any(|l| &l.tab_id == tab) {
                auto.control.close();
                return false;
            }
            true
        });
        reg.get(thread, id)?;
        Some(
            tabs.entry((thread.clone(), id.to_owned()))
                .or_insert_with(|| TabAuto::new(thread.clone(), id.to_owned(), None))
                .clone(),
        )
    }

    fn owned_by(&self, thread: &ThreadId) -> Vec<Arc<TabAuto>> {
        lock(&self.tabs)
            .values()
            .filter(|t| &t.thread == thread && t.control.owned_by(thread))
            .cloned()
            .collect()
    }

    /// T3's `latestThreadTab`: the current tab, else the newest the agent owns, else the
    /// thread's newest.
    fn latest_tab(&self, reg: &PreviewRegistry, thread: &ThreadId) -> Option<Arc<TabAuto>> {
        let current = lock(&self.current).get(thread).cloned();
        if let Some(tab) = current.and_then(|id| self.tab_of(reg, thread, &id)) {
            return Some(tab);
        }
        let tabs = reg.list(thread);
        let owned = tabs.iter().rev().find(|t| {
            lock(&self.tabs)
                .get(&(thread.clone(), t.tab_id.clone()))
                .is_some_and(|a| a.control.owned_by(thread))
        });
        let pick = owned.or(tabs.last())?;
        self.tab_of(reg, thread, &pick.tab_id)
    }

    fn require_tab(
        &self,
        reg: &PreviewRegistry,
        req: &Request,
    ) -> Result<Arc<TabAuto>, AutomationError> {
        let op = req.op.name();
        if req.tab_id.is_none() && self.owned_by(&req.thread).len() > 1 {
            return Err(AutomationError::control(ControlReason::TabRequired));
        }
        let tab = match &req.tab_id {
            Some(id) => self.tab_of(reg, &req.thread, id),
            None => self.latest_tab(reg, &req.thread),
        };
        let tab = tab.ok_or_else(|| AutomationError::tab_not_found(op, req.tab_id.as_deref()))?;
        if !req.op.is_read() && !tab.control.agent_may_act(&req.thread) {
            return Err(AutomationError::control(ControlReason::AgentMismatch));
        }
        Ok(tab)
    }

    /// The page's protocol link, connecting (and turning on the domains events need) once.
    async fn attach(
        &self,
        host: &Arc<dyn PreviewHost>,
        tab: &Arc<TabAuto>,
    ) -> Result<Arc<dyn PageLink>, AutomationError> {
        if let Some(link) = tab.link() {
            return Ok(link);
        }
        let link = host
            .attach(&tab.thread, &tab.tab_id)
            .await
            .map_err(|e| AutomationError::execution("attach", e))?;
        let link = super::focus::FocusLink::wrap(link, tab.thread.clone(), self.activity.clone());
        {
            let mut slot = tab.link.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = slot.as_ref() {
                return Ok(existing.clone());
            }
            *slot = Some(link.clone());
        }
        tab.pump(link.events());
        for domain in [
            "Page.enable",
            "Runtime.enable",
            "Network.enable",
            "Log.enable",
        ] {
            let _ =
                tokio::time::timeout(Duration::from_secs(3), link.send(domain, json!({}))).await;
        }
        // A sign-in prompt that came before the agent did.
        if let Ok(Ok(pending)) = tokio::time::timeout(
            Duration::from_secs(1),
            link.send("Ochre.pendingAuth", json!({})),
        )
        .await
        {
            tab.sign_in_asked(&pending);
        }
        tab.data().attached = true;
        Ok(link)
    }

    pub async fn run(&self, reg: &PreviewRegistry, req: Request) -> Result<Value, AutomationError> {
        let op = req.op;
        let host = self
            .host()
            .ok_or_else(|| AutomationError::no_host(op.name()))?;
        let timeout_ms = req.timeout_ms.unwrap_or(match op {
            Op::Open => 30_000,
            Op::RecordingStop => PREVIEW_RECORDING_STOP_TIMEOUT_MS,
            _ => DEFAULT_TIMEOUT_MS,
        });
        let update = req.update_current;
        let thread = req.thread.clone();
        let explicit = req.tab_id.clone();
        self.mark_used(&thread, explicit.as_deref());
        let work = self.dispatch(reg, &host, req, timeout_ms);
        let result =
            match tokio::time::timeout(Duration::from_millis(timeout_ms + 1000), work).await {
                Ok(result) => result,
                Err(_) => Err(AutomationError::timeout(op.name(), timeout_ms, &[], None)),
            }?;
        if update {
            if op == Op::Close {
                if let Some(id) = explicit {
                    let mut current = lock(&self.current);
                    if current.get(&thread) == Some(&id) {
                        current.remove(&thread);
                    }
                }
            } else if let Some(id) = result["tabId"].as_str().map(str::to_owned).or(explicit) {
                lock(&self.current).insert(thread, id);
            }
        }
        Ok(result)
    }

    async fn dispatch(
        &self,
        reg: &PreviewRegistry,
        host: &Arc<dyn PreviewHost>,
        req: Request,
        timeout_ms: u64,
    ) -> Result<Value, AutomationError> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let me = req.thread.clone();
        match req.op {
            Op::Status => {
                let tab = match &req.tab_id {
                    Some(id) => self.tab_of(reg, &me, id),
                    None => self.latest_tab(reg, &me),
                };
                return Ok(self.status(reg, host, tab, &me).await);
            }
            Op::Open => return self.open(reg, host, req, deadline, timeout_ms).await,
            _ => {}
        }
        let tab = self.require_tab(reg, &req)?;
        let op = req.op;
        match op {
            Op::Close => {
                if tab.control.agent_id.is_none() {
                    return Err(AutomationError::control(ControlReason::UnclaimedTab));
                }
                if tab.control.owner() == Owner::Human {
                    return Err(AutomationError::control(ControlReason::HumanControl));
                }
                self.recordings.discard(&tab.tab_id).await;
                reg.touch();
                host.close_tab(&me, &tab.tab_id).await;
                self.forget(&me, &tab.tab_id);
                return Ok(json!({}));
            }
            Op::Dialog => return self.dialog(reg, host, &tab, &req).await,
            Op::Resize => {
                return self
                    .resize(reg, host, &tab, &req, deadline, timeout_ms)
                    .await;
            }
            Op::SetColorScheme => {
                admit_acting(&tab, &me)?;
                let scheme = s(&req.input, "colorScheme").unwrap_or_else(|| "system".into());
                host.set_appearance(&me, &tab.tab_id, &scheme).await;
                return Ok(json!({"tabId": tab.tab_id, "colorScheme": scheme}));
            }
            Op::RecordingStart => return self.recording_start(reg, host, &tab, &req).await,
            Op::RecordingStop => return self.recording_stop(reg, &tab, &req).await,
            _ => {}
        }
        // Everything else works the page.
        let link = self.attach(host, &tab).await?;
        let run = Run {
            tab: tab.clone(),
            link,
            op: op.name(),
            deadline,
            timeout_ms,
        };
        if op.is_read() && tab.control.admit(&me).is_err() {
            // Observing needs no control and queues behind nothing.
            if tab.data().dialog.is_some() {
                return Err(AutomationError::control(ControlReason::DialogPending));
            }
            return self.execute(reg, host, &tab, &run, &req).await;
        }
        let generation = tab.control.admit(&me)?;
        let _queue = tokio::time::timeout(
            deadline.saturating_duration_since(Instant::now()),
            tab.queue.lock(),
        )
        .await
        .map_err(|_| AutomationError::timeout(op.name(), timeout_ms, &[], None))?;
        tab.control.still(generation)?;
        if tab.data().dialog.is_some() {
            return Err(AutomationError::control(ControlReason::DialogPending));
        }
        let _action = (!op.is_read()).then(|| tab.control.begin_action());
        // A file picker the page opens during an action is answered with `upload`, not shown.
        if !op.is_read() {
            intercept_file_chooser(&run.link, true).await;
        }
        let result = self.execute(reg, host, &tab, &run, &req).await;
        if !op.is_read() {
            intercept_file_chooser(&run.link, false).await;
        }
        if generation != tab.control.generation() {
            tab.invalidate_refs();
        }
        result
    }

    async fn execute(
        &self,
        reg: &PreviewRegistry,
        host: &Arc<dyn PreviewHost>,
        tab: &Arc<TabAuto>,
        run: &Run,
        req: &Request,
    ) -> Result<Value, AutomationError> {
        let input = &req.input;
        let op = req.op;
        let record = op.records().then(|| tab.record_start(op.name()));
        let result = self.execute_inner(reg, host, tab, run, req, input).await;
        if let Some(id) = record {
            tab.record_end(
                &id,
                result.as_ref().map(|_| ()).map_err(|e| e.message.as_str()),
            );
        }
        result
    }

    async fn execute_inner(
        &self,
        reg: &PreviewRegistry,
        host: &Arc<dyn PreviewHost>,
        tab: &Arc<TabAuto>,
        run: &Run,
        req: &Request,
        input: &Value,
    ) -> Result<Value, AutomationError> {
        let sel = selector_of(input);
        let x = input["x"].as_f64();
        let y = input["y"].as_f64();
        match req.op {
            Op::Navigate => {
                let url = resolve_navigation_url(input)?;
                let readiness = s(input, "readiness").unwrap_or_else(|| "load".into());
                self.navigate(reg, host, tab, run, &url, &readiness).await?;
                Ok(self.status(reg, host, Some(tab.clone()), &req.thread).await)
            }
            Op::Snapshot => {
                let pixels = input["pixelsRequired"].as_bool().unwrap_or(true);
                let full = input["fullScreenshot"].as_bool().unwrap_or(false);
                let mut snapshot = run.snapshot(pixels, full).await?;
                if let Some(PreviewTab {
                    nav:
                        NavStatus::LoadFailed {
                            url, description, ..
                        },
                    ..
                }) = reg.get(&req.thread, &tab.tab_id)
                {
                    snapshot["loadError"] = json!({"url": url, "code": net_error_code(&description), "description": description});
                    snapshot["url"] = json!(url);
                }
                Ok(snapshot)
            }
            Op::Click => {
                let button = match s(input, "button").as_deref() {
                    Some("right") => Button::Right,
                    Some("middle") => Button::Middle,
                    _ => Button::Left,
                };
                let count = input["clickCount"].as_u64().unwrap_or(1).clamp(1, 3) as u32;
                run.click(&sel, x, y, button, count).await?;
                Ok(json!({}))
            }
            Op::Hover => {
                run.hover(&sel, x, y).await?;
                Ok(json!({}))
            }
            Op::Drag => {
                let source = Selector {
                    locator: s(input, "source"),
                    selector: None,
                };
                let target = Selector {
                    locator: s(input, "target"),
                    selector: None,
                };
                run.drag(&source, &target).await?;
                Ok(json!({}))
            }
            Op::Type => {
                let text = s(input, "text").unwrap_or_default();
                run.type_text(&sel, &text, input["clear"].as_bool().unwrap_or(false))
                    .await?;
                Ok(json!({}))
            }
            Op::Press => {
                let mods: Vec<String> = input["modifiers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|m| m.as_str().map(str::to_owned))
                    .collect();
                run.press(&s(input, "key").unwrap_or_default(), &mods)
                    .await?;
                Ok(json!({}))
            }
            Op::Scroll => {
                run.scroll(
                    &sel,
                    input["deltaX"].as_f64().unwrap_or(0.0),
                    input["deltaY"].as_f64().unwrap_or(0.0),
                )
                .await?;
                Ok(json!({}))
            }
            Op::Select => {
                let values: Vec<String> = input["values"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                let selected = run.select(&sel, &values).await?;
                Ok(json!({"selected": selected}))
            }
            Op::Upload => {
                let paths: Vec<String> = input["paths"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                run.upload(&paths, &sel).await?;
                Ok(json!({}))
            }
            Op::Evaluate => {
                let expression = s(input, "expression").unwrap_or_default();
                run.evaluate(&expression, input["awaitPromise"].as_bool().unwrap_or(true))
                    .await
            }
            Op::WaitFor => {
                run.wait_for(&sel, input["text"].as_str(), input["urlIncludes"].as_str())
                    .await?;
                Ok(json!({}))
            }
            Op::Status
            | Op::Open
            | Op::Resize
            | Op::SetColorScheme
            | Op::Dialog
            | Op::Close
            | Op::RecordingStart
            | Op::RecordingStop => Err(AutomationError::execution(
                req.op.name(),
                "not a page operation",
            )),
        }
    }

    // --- recording ----------------------------------------------------------------------------

    async fn recording_start(
        &self,
        reg: &PreviewRegistry,
        host: &Arc<dyn PreviewHost>,
        tab: &Arc<TabAuto>,
        req: &Request,
    ) -> Result<Value, AutomationError> {
        let env = req.recording.as_ref().ok_or_else(|| {
            AutomationError::execution("recordingStart", "recording is unavailable")
        })?;
        admit_acting(tab, &req.thread)?;
        let link = self.attach(host, tab).await?;
        let started = self.start_recording(env, &req.thread, tab, link).await?;
        reg.touch();
        Ok(json!({"tabId": tab.tab_id, "recording": true, "startedAt": started}))
    }

    async fn recording_stop(
        &self,
        reg: &PreviewRegistry,
        tab: &Arc<TabAuto>,
        req: &Request,
    ) -> Result<Value, AutomationError> {
        let env = req.recording.as_ref().ok_or_else(|| {
            AutomationError::execution("recordingStop", "recording is unavailable")
        })?;
        let stopped = self.recordings.stop(&tab.tab_id).await;
        reg.touch();
        let artifact = recording::claim(&env.attachments, &req.thread, stopped?)?;
        Ok(artifact.json())
    }

    async fn start_recording(
        &self,
        env: &Env,
        thread: &ThreadId,
        tab: &Arc<TabAuto>,
        link: Arc<dyn PageLink>,
    ) -> Result<String, AutomationError> {
        let acting = tab.clone();
        self.recordings
            .start(
                env,
                thread,
                &tab.tab_id,
                link,
                Arc::new(move || acting.control.agent_active()),
            )
            .await
    }

    /// The tabs of `thread` being recorded now.
    pub fn recording_tabs(&self, thread: &ThreadId) -> Vec<String> {
        self.recordings.tabs_of(thread)
    }

    /// Every tab being recorded, with its thread.
    pub fn recording_all(&self) -> Vec<(ThreadId, String)> {
        self.recordings.all()
    }

    /// A person's screenshot of one of their tabs (the camera button).
    pub async fn capture_screenshot(
        &self,
        reg: &PreviewRegistry,
        thread: &ThreadId,
        tab_id: &str,
        env: &Env,
    ) -> Result<Artifact, String> {
        let (host, tab) = self.human_tab(reg, thread, tab_id)?;
        let link = self.attach(&host, &tab).await.map_err(|e| e.message)?;
        let shot = link
            .send("Page.captureScreenshot", json!({"format": "png"}))
            .await?;
        let png = shot["data"]
            .as_str()
            .and_then(|d| {
                use base64::Engine;
                base64::engine::general_purpose::STANDARD.decode(d).ok()
            })
            .ok_or("the page returned no picture")?;
        let url = link
            .send("Runtime.evaluate", json!({"expression": "location.href"}))
            .await
            .ok()
            .and_then(|r| r["result"]["value"].as_str().map(str::to_owned))
            .unwrap_or_default();
        recording::save_screenshot(&env.artifacts, tab_id, &url, &png)
    }

    /// A person starts recording one of their tabs.
    pub async fn start_human_recording(
        &self,
        reg: &PreviewRegistry,
        thread: &ThreadId,
        tab_id: &str,
        env: &Env,
    ) -> Result<String, String> {
        let (host, tab) = self.human_tab(reg, thread, tab_id)?;
        let link = self.attach(&host, &tab).await.map_err(|e| e.message)?;
        let started = self
            .start_recording(env, thread, &tab, link)
            .await
            .map_err(|e| e.message);
        reg.touch();
        started
    }

    /// A person ends the recording of one of their tabs; the file stays in the artifacts folder.
    pub async fn stop_human_recording(
        &self,
        reg: &PreviewRegistry,
        tab_id: &str,
    ) -> Result<Artifact, String> {
        let stopped = self.recordings.stop(tab_id).await.map_err(|e| e.message);
        reg.touch();
        stopped
    }

    fn human_tab(
        &self,
        reg: &PreviewRegistry,
        thread: &ThreadId,
        tab_id: &str,
    ) -> Result<(Arc<dyn PreviewHost>, Arc<TabAuto>), String> {
        let host = self.host().ok_or("The preview window is not available.")?;
        let tab = self
            .tab_of(reg, thread, tab_id)
            .ok_or("The browser tab is gone.")?;
        Ok((host, tab))
    }

    // --- status -------------------------------------------------------------------------------

    async fn status(
        &self,
        reg: &PreviewRegistry,
        host: &Arc<dyn PreviewHost>,
        tab: Option<Arc<TabAuto>>,
        me: &ThreadId,
    ) -> Value {
        let Some(tab) = tab else {
            return self.with_profiles(json!({
                "available": true, "visible": false, "tabId": null, "url": null,
                "title": null, "loading": false,
            }));
        };
        let Some(entry) = reg.get(&tab.thread, &tab.tab_id) else {
            return self.with_profiles(json!({"available": true, "visible": false, "tabId": null, "url": null, "title": null, "loading": false}));
        };
        // An agent's own tab is connected, so its dialogs and the page size are known.
        if tab.control.owned_by(me) && tab.link().is_none() {
            let _ = self.attach(host, &tab).await;
        }
        let load_failed = match &entry.nav {
            NavStatus::LoadFailed {
                url,
                description,
                download: None,
                ..
            } => Some(
                json!({"url": url, "code": net_error_code(description), "description": description}),
            ),
            _ => None,
        };
        let url = entry
            .nav
            .url()
            .map(crate::automation::snapshot::without_data_payload);
        let title = Some(entry.nav.title().to_owned()).filter(|t| !t.is_empty() && url.is_some());
        let dialog = tab.data().dialog.clone();
        let chooser = self.chooser_with_accept(&tab).await;
        let viewport = if dialog.is_none() && tab.link().is_some() {
            let run = Run {
                tab: tab.clone(),
                link: tab.link().unwrap_or_else(|| unreachable_link()),
                op: "status",
                deadline: Instant::now() + Duration::from_millis(250),
                timeout_ms: 250,
            };
            run.viewport().await.ok()
        } else {
            None
        };
        let mut out = json!({
            "available": true,
            "visible": host.is_shown(&tab.tab_id),
            "tabId": tab.tab_id,
            "url": url,
            "title": title,
            "loading": entry.nav.is_loading(),
            "control": {
                "owner": tab.control.owner().name(),
                "ownedByCaller": tab.control.owned_by(me),
                "generation": tab.control.generation(),
            },
            "dialog": dialog.map(|d| {
                let mut out = json!({"type": d.kind, "message": cut(&d.message, 4000), "defaultValue": cut(&d.default_value, 4000)});
                if let Some(id) = d.auth_challenge_id {
                    out["authChallengeId"] = json!(id);
                }
                out
            }),
            "fileChooser": chooser.map(|c| json!({"multiple": c.multiple, "accept": c.accept.unwrap_or_default()})),
            "viewportSetting": setting_json(&entry.viewport),
        });
        if let Some(e) = load_failed {
            out["loadError"] = e;
            out["url"] = out["loadError"]["url"].clone();
        }
        if let Some((w, h)) = viewport {
            out["viewport"] = json!({"width": w, "height": h});
        }
        let thread_tabs: Vec<Value> = reg
            .list(&tab.thread)
            .iter()
            .map(|t| {
                let auto = lock(&self.tabs)
                    .get(&(t.thread_id.clone(), t.tab_id.clone()))
                    .cloned();
                let owner = auto
                    .as_ref()
                    .map_or(Owner::Unclaimed, |a| a.control.owner());
                json!({
                    "tabId": t.tab_id,
                    "url": t.nav.url(),
                    "owner": owner.name(),
                    "ownedByCaller": auto.as_ref().is_some_and(|a| a.control.owned_by(me)),
                    "visible": host.is_shown(&t.tab_id),
                    "profileId": t.profile_id,
                })
            })
            .collect();
        out["tabs"] = Value::Array(thread_tabs);
        out = self.with_profiles(out);
        if let NavStatus::LoadFailed {
            url,
            download: Some(d),
            ..
        } = &entry.nav
        {
            let path = d.saved_to.clone().unwrap_or_default();
            let size = std::fs::metadata(&path).map_or(0, |m| m.len());
            out["downloads"] = json!([{
                "fileName": d.file_name, "path": path, "sizeBytes": size, "url": url,
                "completedAt": iso(entry.updated_at),
            }]);
        } else {
            out["downloads"] = json!([]);
        }
        out
    }

    // --- open and navigate -------------------------------------------------------------------

    async fn open(
        &self,
        reg: &PreviewRegistry,
        host: &Arc<dyn PreviewHost>,
        req: Request,
        deadline: Instant,
        timeout_ms: u64,
    ) -> Result<Value, AutomationError> {
        let me = req.thread.clone();
        let input = &req.input;
        let url = match s(input, "url") {
            Some(raw) => Some(
                normalize_preview_url(&raw)
                    .map_err(|e| AutomationError::execution("open", e.to_string()))?,
            ),
            None => None,
        };
        let reuse = input["reuseExistingTab"].as_bool().unwrap_or(true);
        if reuse && req.tab_id.is_none() && self.owned_by(&me).len() > 1 {
            return Err(AutomationError::control(ControlReason::TabRequired));
        }
        let found = if reuse {
            match &req.tab_id {
                Some(id) => Some(
                    self.tab_of(reg, &me, id)
                        .ok_or_else(|| AutomationError::tab_not_found("open", Some(id)))?,
                ),
                None => self
                    .latest_tab(reg, &me)
                    .filter(|t| t.control.owned_by(&me)),
            }
        } else {
            None
        };
        let show = input["open"].as_bool().or(input["show"].as_bool());
        let existing = found.filter(|t| req.tab_id.is_some() || t.control.owned_by(&me));
        if let Some(tab) = &existing
            && tab.data().dialog.is_some()
        {
            return Err(AutomationError::control(ControlReason::DialogPending));
        }
        let tab = match existing {
            Some(tab) => {
                let generation = tab.control.admit(&me)?;
                let link = self.attach(host, &tab).await?;
                if let Some(url) = &url {
                    let run = Run {
                        tab: tab.clone(),
                        link,
                        op: "open",
                        deadline,
                        timeout_ms,
                    };
                    let _queue = tab.queue.lock().await;
                    tab.control.still(generation)?;
                    self.navigate(reg, host, &tab, &run, url, "load").await?;
                }
                if show != Some(false) {
                    host.reveal(&me, &tab.tab_id).await;
                }
                tab
            }
            None => {
                self.free_idle_slot(host, &me, reg).await;
                let mine = self.owned_by(&me).len();
                let total = lock(&self.tabs).len();
                if mine >= AGENT_TAB_LIMIT || total >= TAB_LIMIT {
                    return Err(AutomationError::control(ControlReason::TabLimit));
                }
                let profile = self.profile_for_open(input)?;
                let id = host
                    .open_tab(&me, url.as_deref(), show != Some(false), &profile)
                    .await
                    .map_err(|e| AutomationError::execution("open", e))?;
                let tab = TabAuto::new(me.clone(), id.clone(), Some(me.clone()));
                lock(&self.tabs).insert((me.clone(), id.clone()), tab.clone());
                let link = self.attach(host, &tab).await?;
                if let Some(url) = &url {
                    let run = Run {
                        tab: tab.clone(),
                        link,
                        op: "open",
                        deadline,
                        timeout_ms,
                    };
                    let load = deadline.min(Instant::now() + Duration::from_secs(15));
                    wait_for_opened_page(&tab, &run.link, load).await;
                    if let Err(error) = navigation_failure(reg, &me, &tab.tab_id, url).await {
                        // A failed open returns no tabId; a leftover tab would block later reuse.
                        host.close_tab(&me, &tab.tab_id).await;
                        self.forget(&me, &tab.tab_id);
                        let _ = run;
                        return Err(error);
                    }
                }
                tab
            }
        };
        Ok(self.status(reg, host, Some(tab), &me).await)
    }

    /// The profile a new tab opens in: the one `profileId` names (an id or a name), else the
    /// default. An existing tab keeps its own profile.
    fn profile_for_open(&self, input: &Value) -> Result<String, AutomationError> {
        let profiles = lock(&self.profiles);
        match s(input, "profileId") {
            Some(requested) => browser_profile::resolve_requested(&profiles.all, &requested)
                .map_err(AutomationError::unknown_profile),
            None => Ok(profiles.default_id.clone()),
        }
    }

    /// T3's `profiles` and `defaultProfileId` of a status.
    fn profile_status(&self) -> (Value, String) {
        let profiles = lock(&self.profiles);
        let list = profiles
            .all
            .iter()
            .map(|p| {
                let mut v = json!({"id": p.id, "name": p.name});
                if p.incognito() {
                    v["incognito"] = json!(true);
                }
                v
            })
            .collect();
        (Value::Array(list), profiles.default_id.clone())
    }

    fn with_profiles(&self, mut status: Value) -> Value {
        let (profiles, default_id) = self.profile_status();
        status["profiles"] = profiles;
        status["defaultProfileId"] = json!(default_id);
        status
    }

    /// Tells the tools which profiles exist.
    pub fn set_profiles(&self, profiles: Profiles) {
        *lock(&self.profiles) = profiles;
    }

    async fn navigate(
        &self,
        reg: &PreviewRegistry,
        host: &Arc<dyn PreviewHost>,
        tab: &Arc<TabAuto>,
        run: &Run,
        url: &str,
        readiness: &str,
    ) -> Result<(), AutomationError> {
        // A script that never yields would hold a same-site navigation uncommitted.
        let busy = tokio::time::timeout(
            Duration::from_millis(1000),
            run.link
                .send("Runtime.evaluate", json!({"expression": "0"})),
        )
        .await
        .is_err();
        if busy && !tab.data().dialog.is_some() {
            let _ = tokio::time::timeout(
                Duration::from_millis(300),
                run.link.send("Runtime.terminateExecution", json!({})),
            )
            .await;
        }
        let before = {
            let d = tab.data();
            (d.navigations, d.loads, d.dom_loads)
        };
        host.navigate(&tab.thread, &tab.tab_id, url)
            .await
            .map_err(|e| AutomationError::execution("navigate", e))?;
        if readiness == "none" {
            return Ok(());
        }
        let kind = if readiness == "domContentLoaded" {
            "dom"
        } else {
            "load"
        };
        let mark = if kind == "dom" { before.2 } else { before.1 };
        wait_for_load(tab, kind, mark, run.deadline).await;
        navigation_failure(reg, &tab.thread, &tab.tab_id, url).await
    }

    async fn dialog(
        &self,
        reg: &PreviewRegistry,
        host: &Arc<dyn PreviewHost>,
        tab: &Arc<TabAuto>,
        req: &Request,
    ) -> Result<Value, AutomationError> {
        if tab.control.owner() == Owner::Human {
            return Err(AutomationError::control(ControlReason::HumanControl));
        }
        let link = tab
            .link()
            .ok_or_else(|| AutomationError::execution("dialog", "No dialog is pending."))?;
        let dialog = tab.data().dialog.clone();
        let Some(dialog) = dialog else {
            return Err(AutomationError::execution(
                "dialog",
                "No dialog is pending.",
            ));
        };
        let accept = req.input["accept"].as_bool().unwrap_or(false);
        if dialog.kind == "auth" && accept {
            return Err(AutomationError::sign_in_in_panel());
        }
        if dialog.auth_challenge_id.as_deref() != req.input["authChallengeId"].as_str() {
            return Err(AutomationError::execution(
                "dialog",
                "The browser dialog has changed. Read its current status before responding.",
            ));
        }
        if let Some(id) = &dialog.auth_challenge_id {
            tokio::time::timeout(
                Duration::from_secs(5),
                link.send("Ochre.dismissAuth", json!({"authChallengeId": id})),
            )
            .await
            .map_err(|_| AutomationError::timeout("dialog", 5000, &[], None))?
            .map_err(|e| AutomationError::execution("dialog", e))?;
            tab.data().dialog = None;
            tab.invalidate_refs();
            return Ok(self.status(reg, host, Some(tab.clone()), &req.thread).await);
        }
        let mut params = json!({"accept": accept});
        if let Some(text) = req.input["promptText"].as_str() {
            params["promptText"] = json!(text);
        } else if accept && dialog.kind == "prompt" {
            params["promptText"] = json!(dialog.default_value);
        }
        tokio::time::timeout(
            Duration::from_secs(5),
            link.send("Page.handleJavaScriptDialog", params),
        )
        .await
        .map_err(|_| AutomationError::timeout("dialog", 5000, &[], None))?
        .map_err(|e| AutomationError::execution("dialog", e))?;
        tab.data().dialog = None;
        tab.invalidate_refs();
        // Let the page settle: the click that opened the dialog finishes now.
        tokio::time::sleep(Duration::from_millis(50)).await;
        Ok(self.status(reg, host, Some(tab.clone()), &req.thread).await)
    }

    async fn resize(
        &self,
        reg: &PreviewRegistry,
        host: &Arc<dyn PreviewHost>,
        tab: &Arc<TabAuto>,
        req: &Request,
        deadline: Instant,
        timeout_ms: u64,
    ) -> Result<Value, AutomationError> {
        admit_acting(tab, &req.thread)?;
        let setting = resolve_viewport(&req.input)?;
        host.set_viewport(&req.thread, &tab.tab_id, setting.clone())
            .await;
        let _ = reg;
        let mut out = json!({"tabId": tab.tab_id, "setting": setting_json(&setting)});
        if let Some(link) = tab.link() {
            // The page draws the new size a moment after the request.
            tokio::time::sleep(Duration::from_millis(300)).await;
            let run = Run {
                tab: tab.clone(),
                link,
                op: "resize",
                deadline,
                timeout_ms,
            };
            if let Ok((w, h)) = run.viewport().await {
                out["viewport"] = json!({"width": w, "height": h});
            }
        }
        Ok(out)
    }

    // --- list ---------------------------------------------------------------------------------

    /// The thread's tabs as T3's `PreviewListResult`.
    pub fn list(&self, reg: &PreviewRegistry, thread: &ThreadId) -> Vec<Value> {
        reg.list(thread)
            .iter()
            .map(|t| {
                let owner = lock(&self.tabs)
                    .get(&(thread.clone(), t.tab_id.clone()))
                    .and_then(|a| a.control.agent_id.clone());
                let mut v = json!({
                    "threadId": t.thread_id,
                    "tabId": t.tab_id,
                    "navStatus": nav_json(&t.nav),
                    "canGoBack": t.can_go_back,
                    "canGoForward": t.can_go_forward,
                    "viewport": setting_json(&t.viewport),
                    "colorScheme": t.appearance,
                    "zoomFactor": t.zoom,
                    "updatedAt": iso(t.updated_at),
                });
                if let Some(owner) = owner {
                    v["automationOwner"] = json!(owner);
                }
                v
            })
            .collect()
    }
}

async fn intercept_file_chooser(link: &Arc<dyn PageLink>, on: bool) {
    let _ = tokio::time::timeout(
        Duration::from_millis(500),
        link.send("Page.setInterceptFileChooserDialog", json!({"enabled": on})),
    )
    .await;
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn unreachable_link() -> Arc<dyn PageLink> {
    struct Gone;
    impl PageLink for Gone {
        fn send(&self, _: &str, _: Value) -> super::BoxFut<'_, Result<Value, String>> {
            Box::pin(async { Err("The page is gone.".to_owned()) })
        }
        fn events(&self) -> tokio::sync::broadcast::Receiver<super::CdpEvent> {
            tokio::sync::broadcast::channel(1).1
        }
    }
    Arc::new(Gone)
}

fn admit_acting(tab: &Arc<TabAuto>, me: &ThreadId) -> Result<(), AutomationError> {
    tab.control.admit(me).map(|_| ())?;
    if tab.data().dialog.is_some() {
        return Err(AutomationError::control(ControlReason::DialogPending));
    }
    Ok(())
}

/// T3's `resolvePreviewViewport` and the checks of its input schema.
pub fn resolve_viewport(input: &Value) -> Result<Viewport, AutomationError> {
    let mode = input["mode"].as_str().unwrap_or("fill");
    let width = input["width"].as_u64();
    let height = input["height"].as_u64();
    let preset = input["preset"].as_str();
    if width.is_some() != height.is_some() {
        return Err(AutomationError::invalid_request(
            "Custom dimensions require both width and height.",
        ));
    }
    match mode {
        "fill" => {
            if preset.is_some() || width.is_some() || input["orientation"].is_string() {
                return Err(AutomationError::invalid_request(
                    "Fill mode does not accept a preset, dimensions, or orientation.",
                ));
            }
            Ok(Viewport::Fill)
        }
        "freeform" => {
            let (Some(w), Some(h)) = (width, height) else {
                return Err(AutomationError::invalid_request(
                    "Freeform mode requires width and height and does not accept a preset or orientation.",
                ));
            };
            if preset.is_some() || input["orientation"].is_string() {
                return Err(AutomationError::invalid_request(
                    "Freeform mode requires width and height and does not accept a preset or orientation.",
                ));
            }
            check_size(w, h)?;
            Ok(Viewport::Freeform {
                width: w as u32,
                height: h as u32,
            })
        }
        _ => {
            let Some(id) = preset else {
                return Err(AutomationError::invalid_request(
                    "Preset mode requires a preset and does not accept custom dimensions.",
                ));
            };
            if width.is_some() {
                return Err(AutomationError::invalid_request(
                    "Preset mode requires a preset and does not accept custom dimensions.",
                ));
            }
            let p = viewport_preset(id).ok_or_else(|| {
                AutomationError::invalid_request(format!("Unknown preview viewport preset: {id}"))
            })?;
            let native_portrait = p.height >= p.width;
            let landscape = input["orientation"] == "landscape";
            let portrait = input["orientation"] == "portrait";
            let swap = (landscape && native_portrait) || (portrait && !native_portrait);
            let (w, h) = if swap {
                (p.height, p.width)
            } else {
                (p.width, p.height)
            };
            Ok(Viewport::Preset {
                id: p.id.to_owned(),
                width: w,
                height: h,
            })
        }
    }
}

fn check_size(w: u64, h: u64) -> Result<(), AutomationError> {
    use crate::preview::{VIEWPORT_MAX_AREA, VIEWPORT_MAX_DIMENSION, VIEWPORT_MIN_DIMENSION};
    let range = u64::from(VIEWPORT_MIN_DIMENSION)..=u64::from(VIEWPORT_MAX_DIMENSION);
    if !range.contains(&w) || !range.contains(&h) {
        return Err(AutomationError::invalid_request(format!(
            "Viewport sides must be between {VIEWPORT_MIN_DIMENSION} and {VIEWPORT_MAX_DIMENSION} pixels."
        )));
    }
    if w * h > u64::from(VIEWPORT_MAX_AREA) {
        return Err(AutomationError::invalid_request(format!(
            "Custom viewport area must not exceed {VIEWPORT_MAX_AREA} pixels."
        )));
    }
    Ok(())
}

/// A sign-in prompt holds its navigation, so waiting for the load ends when it shows (T3's
/// `settleOnAuth`).
fn signing_in(data: &TabData) -> bool {
    data.dialog.as_ref().is_some_and(|d| d.kind == "auth")
}

/// Waits until the main frame has navigated and then loaded since `mark` (or `deadline`).
async fn wait_for_load(tab: &Arc<TabAuto>, kind: &str, mark: u64, deadline: Instant) {
    loop {
        let done = {
            let d = tab.data();
            (if kind == "dom" { d.dom_loads } else { d.loads }) > mark || signing_in(&d)
        };
        if done || Instant::now() >= deadline {
            return;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let _ = tokio::time::timeout(
            Duration::from_millis(50).min(left),
            tab.load_notify.notified(),
        )
        .await;
    }
}

/// Waits for a page made with its address to finish loading. The page starts loading before the
/// agent attaches, so its load event may already be gone: the document's own state settles it.
async fn wait_for_opened_page(tab: &Arc<TabAuto>, link: &Arc<dyn PageLink>, deadline: Instant) {
    loop {
        if tab.data().loads > 0 || signing_in(&tab.data()) || Instant::now() >= deadline {
            return;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let state = tokio::time::timeout(
            Duration::from_millis(500).min(left),
            link.send(
                "Runtime.evaluate",
                json!({"expression": "location.href !== 'about:blank' && document.readyState === 'complete'", "returnByValue": true}),
            ),
        )
        .await;
        if let Ok(Ok(v)) = state
            && v["result"]["value"] == json!(true)
        {
            return;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let _ = tokio::time::timeout(
            Duration::from_millis(50).min(left),
            tab.load_notify.notified(),
        )
        .await;
    }
}

/// A load that ended in the browser's error page, or in a download, is a failure.
async fn navigation_failure(
    reg: &PreviewRegistry,
    thread: &ThreadId,
    tab: &str,
    url: &str,
) -> Result<(), AutomationError> {
    // The window reads the error page a moment after the load.
    for _ in 0..8 {
        match reg.get(thread, tab).map(|t| t.nav) {
            Some(NavStatus::Loading { .. }) => tokio::time::sleep(Duration::from_millis(50)).await,
            _ => break,
        }
    }
    match reg.get(thread, tab).map(|t| t.nav) {
        Some(NavStatus::LoadFailed {
            download: Some(_), ..
        }) => Err(AutomationError::execution(
            "navigate",
            format!(
                "{url} is a file this browser cannot show, so it was downloaded instead. preview_status lists it under downloads."
            ),
        )),
        Some(NavStatus::LoadFailed {
            url: failed,
            description,
            ..
        }) => {
            let shown = crate::automation::snapshot::without_data_payload(&failed);
            let description = if description.is_empty() {
                "ERR_FAILED".to_owned()
            } else {
                description
            };
            Err(AutomationError::execution(
                "navigate",
                format!("Navigation to {shown} failed: {description}"),
            ))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::testing::{FakeHost, FakeLink};
    use base64::Engine;

    fn png_1000x700() -> String {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13];
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&1000u32.to_be_bytes());
        png.extend_from_slice(&700u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        base64::engine::general_purpose::STANDARD.encode(png)
    }

    /// A small login page, as `Accessibility.getFullAXTree` reports it.
    fn ax_nodes() -> Value {
        let node = |id: &str, role: &str, name: &str, backend: Option<i64>, children: &[&str]| {
            let mut n = json!({"nodeId": id, "ignored": false, "role": {"value": role}, "name": {"value": name}, "childIds": children});
            if let Some(b) = backend {
                n["backendDOMNodeId"] = json!(b);
            }
            n
        };
        json!({"nodes": [
            node("1", "RootWebArea", "Login", Some(1), &["2", "3", "4"]),
            node("2", "heading", "Sign in", Some(2), &["5"]),
            node("3", "button", "Submit", Some(3), &["6"]),
            node("4", "textbox", "Email", Some(4), &[]),
            node("5", "StaticText", "Sign in", None, &[]),
            node("6", "StaticText", "Submit", None, &[]),
        ]})
    }

    fn script(method: &str, params: &Value) -> Result<Value, String> {
        Ok(match method {
            "Page.getFrameTree" => json!({"frameTree": {"frame": {"id": "main"}}}),
            "Page.createIsolatedWorld" => json!({"executionContextId": 7}),
            "Page.getLayoutMetrics" => json!({"cssVisualViewport": {"zoom": 1.0}}),
            "Page.captureScreenshot" => json!({"data": png_1000x700()}),
            "Accessibility.getFullAXTree" => ax_nodes(),
            "DOMSnapshot.captureSnapshot" => json!({
                "strings": ["pointer"],
                "documents": [{"scrollOffsetX": 0.0, "scrollOffsetY": 0.0,
                    "nodes": {"backendNodeId": [1, 2, 3, 4], "attributes": [[], [], [], []]},
                    "layout": {"nodeIndex": [2], "bounds": [[20.0, 100.0, 90.0, 30.0]], "styles": [[0]]}}]}),
            "DOM.resolveNode" => {
                json!({"object": {"objectId": format!("obj-{}", params["backendNodeId"])}})
            }
            "DOM.scrollIntoViewIfNeeded"
            | "Input.dispatchMouseEvent"
            | "Input.dispatchKeyEvent"
            | "Page.enable"
            | "Runtime.enable"
            | "Network.enable"
            | "Log.enable"
            | "Accessibility.enable"
            | "Ochre.dismissAuth"
            | "Page.startScreencast"
            | "Page.stopScreencast"
            | "Page.handleJavaScriptDialog" => json!({}),
            "Runtime.callFunctionOn" => {
                let f = params["functionDeclaration"].as_str().unwrap_or_default();
                if f.contains("getAttribute('accept')") {
                    json!({"result": {"value": "image/*,.pdf"}})
                } else if f.contains("intercepts pointer events") {
                    json!({"result": {"value": {"x": 55.0, "y": 115.0}}})
                } else {
                    json!({"result": {"value": true}})
                }
            }
            "Runtime.evaluate" => {
                let e = params["expression"].as_str().unwrap_or_default();
                if e.contains("location.href !== 'about:blank'") {
                    json!({"result": {"value": true}})
                } else if e.contains("devicePixelRatio") {
                    json!({"result": {"value": {"ratio": 1.0, "width": 1000.0, "height": 700.0}}})
                } else if e.contains("document.readyState") {
                    json!({"result": {"value": {"url": "https://app.test/login", "title": "Login", "loading": false, "visibleText": "Sign in\nSubmit"}}})
                } else if e.contains("-webkit-text-security") {
                    json!({"result": {"value": []}})
                } else if e.contains("__ochre_agent_cursor") {
                    json!({"result": {}})
                } else {
                    json!({"result": {"value": 42}})
                }
            }
            other => return Err(format!("unscripted {other}")),
        })
    }

    struct Rig {
        reg: Arc<PreviewRegistry>,
        link: Arc<FakeLink>,
        host: Arc<FakeHost>,
        auto: PreviewAutomation,
        me: ThreadId,
    }

    fn rig() -> Rig {
        let reg = Arc::new(PreviewRegistry::default());
        let link = FakeLink::new(script);
        let host = FakeHost::new(reg.clone(), link.clone());
        let auto = PreviewAutomation::default();
        auto.set_host(Some(host.clone()));
        Rig {
            reg,
            link,
            host,
            auto,
            me: ThreadId::from("thr_me"),
        }
    }

    impl Rig {
        async fn run(
            &self,
            thread: &ThreadId,
            op: Op,
            input: Value,
            tab: Option<&str>,
        ) -> Result<Value, AutomationError> {
            let mut req = Request::new(thread.clone(), op, input);
            req.tab_id = tab.map(str::to_owned);
            req.timeout_ms = Some(2000);
            self.auto.run(&self.reg, req).await
        }

        async fn open(&self) -> String {
            let status = self
                .run(
                    &self.me,
                    Op::Open,
                    json!({"url": "https://app.test/login", "reuseExistingTab": false}),
                    None,
                )
                .await
                .expect("open");
            status["tabId"].as_str().expect("tab id").to_owned()
        }
    }

    fn ref_of(tree: &str, role: &str) -> String {
        tree.lines()
            .find(|l| l.contains(role))
            .and_then(|l| l.split("[ref=").nth(1))
            .and_then(|r| r.split(']').next())
            .expect("a ref")
            .to_owned()
    }

    #[tokio::test]
    async fn a_new_tab_opens_in_the_profile_the_agent_names_and_status_lists_them() {
        let rig = rig();
        let work = BrowserProfile {
            id: "profile-w".into(),
            name: "Work".into(),
            kind: browser_profile::ProfileKind::Persistent,
        };
        rig.auto.set_profiles(Profiles {
            all: browser_profile::resolve(&[work]),
            default_id: "profile-w".into(),
        });
        let open = |input: Value| rig.run(&rig.me, Op::Open, input, None);
        let by_default = open(json!({"url": "https://app.test/a", "reuseExistingTab": false}))
            .await
            .expect("default");
        let by_name = open(json!({"url": "https://app.test/b", "reuseExistingTab": false, "profileId": "incognito"}))
            .await
            .expect("by id");
        let tab_profile = |status: &Value, tab: &Value| {
            status["tabs"]
                .as_array()
                .and_then(|tabs| tabs.iter().find(|t| &t["tabId"] == tab))
                .map(|t| t["profileId"].clone())
        };
        assert_eq!(
            tab_profile(&by_name, &by_default["tabId"]),
            Some(json!("profile-w"))
        );
        assert_eq!(
            tab_profile(&by_name, &by_name["tabId"]),
            Some(json!("incognito"))
        );
        assert_eq!(by_name["defaultProfileId"], "profile-w");
        assert_eq!(
            by_name["profiles"],
            json!([
                {"id": "default", "name": "Default"},
                {"id": "incognito", "name": "Incognito", "incognito": true},
                {"id": "profile-w", "name": "Work"},
            ])
        );
        let by_work_name = open(json!({"reuseExistingTab": false, "profileId": "work"}))
            .await
            .expect("by name");
        let id = by_work_name["tabId"].clone();
        assert_eq!(tab_profile(&by_work_name, &id), Some(json!("profile-w")));
        let unknown = open(json!({"reuseExistingTab": false, "profileId": "Nope"}))
            .await
            .expect_err("unknown");
        assert_eq!(unknown.tag, "PreviewAutomationUnknownProfileError");
        assert!(
            unknown.message.starts_with(
                "No browser profile is named \"Nope\". Use one of: Default (id default)"
            )
        );
        // A status with no tab still lists them.
        let none = rig
            .run(&ThreadId::from("thr_other"), Op::Status, json!({}), None)
            .await
            .expect("status");
        assert_eq!(none["tabId"], Value::Null);
        assert_eq!(none["profiles"].as_array().map(Vec::len), Some(3));
    }

    #[tokio::test]
    async fn a_snapshot_reads_as_t3s_with_refs_namespaced_by_generation() {
        let rig = rig();
        let tab = rig.open().await;
        let snap = rig
            .run(&rig.me, Op::Snapshot, json!({}), Some(&tab))
            .await
            .expect("snapshot");
        let tree = snap["accessibilityTree"].as_str().expect("tree");
        let generation = rig
            .auto
            .tab_of(&rig.reg, &rig.me, &tab)
            .expect("tab")
            .data()
            .ref_generation
            .clone();
        let expected = format!(
            "- heading \"Sign in\" [ref=ochre-{g}-e1]\n- button \"Submit\" [ref=ochre-{g}-e2] [cursor=pointer] [box=20,100,90,30]\n- textbox \"Email\" [ref=ochre-{g}-e3]\n",
            g = generation
        );
        assert_eq!(tree, expected);
        assert_eq!(snap["url"], "https://app.test/login");
        assert_eq!(snap["visibleText"], "Sign in\nSubmit");
        assert_eq!(snap["screenshot"]["mimeType"], "image/png");
        assert_eq!(snap["screenshot"]["width"], 1000);
    }

    #[tokio::test]
    async fn refs_die_on_a_new_snapshot_and_on_navigation() {
        let rig = rig();
        let tab = rig.open().await;
        let first = rig
            .run(&rig.me, Op::Snapshot, json!({}), Some(&tab))
            .await
            .expect("snapshot");
        let button = ref_of(first["accessibilityTree"].as_str().expect("tree"), "button");
        let click = |r: &str| json!({"action": "click", "locator": format!("aria-ref={r}")});
        rig.run(&rig.me, Op::Click, click(&button), Some(&tab))
            .await
            .expect("click by ref");
        let presses = rig.link.params_of("Input.dispatchMouseEvent");
        assert!(
            presses
                .iter()
                .any(|p| p["type"] == "mousePressed" && p["x"] == 55.0 && p["y"] == 115.0)
        );
        // A new snapshot replaces every ref.
        rig.run(&rig.me, Op::Snapshot, json!({}), Some(&tab))
            .await
            .expect("second snapshot");
        let stale = rig
            .run(&rig.me, Op::Click, click(&button), Some(&tab))
            .await
            .expect_err("stale");
        assert!(
            stale.message.starts_with("This element ref is stale."),
            "{}",
            stale.message
        );
        assert_eq!(stale.detail, Some(json!({"staleRef": true})));
        // Navigation does too.
        let again = rig
            .run(&rig.me, Op::Snapshot, json!({}), Some(&tab))
            .await
            .expect("third snapshot");
        let fresh = ref_of(again["accessibilityTree"].as_str().expect("tree"), "button");
        rig.link
            .raise("Page.frameNavigated", json!({"frame": {"id": "main"}}));
        tokio::time::sleep(Duration::from_millis(30)).await;
        let gone = rig
            .run(&rig.me, Op::Click, click(&fresh), Some(&tab))
            .await
            .expect_err("stale after navigation");
        assert_eq!(gone.tag, "PreviewAutomationInvalidSelectorError");
    }

    #[tokio::test]
    async fn a_tab_belongs_to_the_thread_that_opened_it() {
        let rig = rig();
        let tab = rig.open().await;
        let other = ThreadId::from("thr_other");
        // Tabs are a thread's own: another thread's agent does not see this one.
        let foreign = rig
            .run(&other, Op::Snapshot, json!({}), Some(&tab))
            .await
            .expect_err("not found");
        assert_eq!(foreign.tag, "PreviewAutomationTabNotFoundError");
        // A person's input in the page takes control from the owner.
        rig.auto.human_input(&rig.me, &tab);
        let blocked = rig
            .run(&rig.me, Op::Click, json!({"x": 1.0, "y": 2.0}), Some(&tab))
            .await
            .expect_err("human");
        assert_eq!(
            blocked.message,
            "A human controls this browser tab. Wait until they release control."
        );
        let status = rig
            .run(&rig.me, Op::Status, json!({}), Some(&tab))
            .await
            .expect("status");
        assert_eq!(status["control"]["owner"], "human");
        assert_eq!(status["control"]["ownedByCaller"], true);
        // Reads still work.
        assert!(
            rig.run(&rig.me, Op::Snapshot, json!({}), Some(&tab))
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn tabs_are_limited_per_agent_and_reused_by_default() {
        let rig = rig();
        let first = rig.open().await;
        // Without reuseExistingTab=false, open reuses the current tab.
        let reused = rig
            .run(
                &rig.me,
                Op::Open,
                json!({"url": "https://app.test/next"}),
                None,
            )
            .await
            .expect("reuse");
        assert_eq!(reused["tabId"], first);
        assert!(
            rig.host
                .log()
                .iter()
                .any(|l| l.starts_with("navigate https://app.test/next"))
        );
        for _ in 1..AGENT_TAB_LIMIT {
            rig.open().await;
        }
        let over = rig
            .run(&rig.me, Op::Open, json!({"reuseExistingTab": false}), None)
            .await
            .expect_err("limit");
        assert_eq!(
            over.message,
            "Too many browser tabs are open. Close one with preview_close, or reuse a tabId from preview_status tabs."
        );
        let ambiguous = rig
            .run(&rig.me, Op::Snapshot, json!({}), None)
            .await
            .expect_err("tab required");
        assert!(
            ambiguous
                .message
                .starts_with("Multiple browser tabs belong to this session.")
        );
        // Closing one frees a slot.
        rig.run(&rig.me, Op::Close, json!({}), Some(&first))
            .await
            .expect("close");
        assert!(
            rig.run(&rig.me, Op::Open, json!({"reuseExistingTab": false}), None)
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn a_file_chooser_is_reported_with_its_accept_list() {
        let rig = rig();
        let tab = rig.open().await;
        rig.run(&rig.me, Op::Status, json!({}), Some(&tab))
            .await
            .expect("status attaches");
        rig.link.raise(
            "Page.fileChooserOpened",
            json!({"mode": "selectMultiple", "backendNodeId": 5}),
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
        let status = rig
            .run(&rig.me, Op::Status, json!({}), Some(&tab))
            .await
            .expect("status");
        assert_eq!(
            status["fileChooser"],
            json!({"multiple": true, "accept": "image/*,.pdf"})
        );
    }

    #[tokio::test]
    async fn an_http_sign_in_is_reported_and_an_agent_can_only_dismiss_it() {
        let rig = rig();
        let tab = rig.open().await;
        rig.run(&rig.me, Op::Status, json!({}), Some(&tab))
            .await
            .expect("status attaches");
        rig.link.raise(
            "Ochre.authRequired",
            json!({"authChallengeId": "auth-1", "message": "http://a.test asks you to sign in. It says: Secret"}),
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
        let status = rig
            .run(&rig.me, Op::Status, json!({}), Some(&tab))
            .await
            .expect("status");
        assert_eq!(
            status["dialog"],
            json!({"type": "auth", "message": "http://a.test asks you to sign in. It says: Secret",
                "defaultValue": "", "authChallengeId": "auth-1"})
        );
        let accepted = rig
            .run(
                &rig.me,
                Op::Dialog,
                json!({"accept": true, "authChallengeId": "auth-1"}),
                Some(&tab),
            )
            .await
            .expect_err("only a person signs in");
        assert_eq!(
            accepted.message,
            "Enter HTTP sign-in credentials in the Browser panel."
        );
        let stale = rig
            .run(&rig.me, Op::Dialog, json!({"accept": false}), Some(&tab))
            .await
            .expect_err("needs its id");
        assert_eq!(
            stale.message,
            "Preview automation dialog failed: The browser dialog has changed. Read its current status before responding."
        );
        let dismissed = rig
            .run(
                &rig.me,
                Op::Dialog,
                json!({"accept": false, "authChallengeId": "auth-1"}),
                Some(&tab),
            )
            .await
            .expect("dismiss");
        assert_eq!(dismissed["dialog"], Value::Null);
        assert_eq!(
            rig.link.params_of("Ochre.dismissAuth"),
            vec![json!({"authChallengeId": "auth-1"})]
        );
    }

    #[tokio::test]
    async fn a_dialog_blocks_actions_until_it_is_answered() {
        let rig = rig();
        let tab = rig.open().await;
        rig.run(&rig.me, Op::Status, json!({}), Some(&tab))
            .await
            .expect("status attaches");
        rig.link.raise(
            "Page.javascriptDialogOpening",
            json!({"type": "confirm", "message": "Delete it?", "defaultPrompt": ""}),
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
        let status = rig
            .run(&rig.me, Op::Status, json!({}), Some(&tab))
            .await
            .expect("status");
        assert_eq!(
            status["dialog"],
            json!({"type": "confirm", "message": "Delete it?", "defaultValue": ""})
        );
        let blocked = rig
            .run(&rig.me, Op::Click, json!({"x": 1.0, "y": 1.0}), Some(&tab))
            .await
            .expect_err("dialog pending");
        assert_eq!(
            blocked.message,
            "A browser dialog is pending. Read preview_status and resolve it with preview_dialog."
        );
        let answered = rig
            .run(&rig.me, Op::Dialog, json!({"accept": true}), Some(&tab))
            .await
            .expect("dialog");
        assert_eq!(answered["dialog"], Value::Null);
        assert_eq!(
            rig.link.params_of("Page.handleJavaScriptDialog"),
            vec![json!({"accept": true})]
        );
        assert!(
            rig.run(&rig.me, Op::Click, json!({"x": 1.0, "y": 1.0}), Some(&tab))
                .await
                .is_ok()
        );
        let none = rig
            .run(&rig.me, Op::Dialog, json!({"accept": true}), Some(&tab))
            .await
            .expect_err("none pending");
        assert_eq!(
            none.message,
            "Preview automation dialog failed: No dialog is pending."
        );
    }

    #[tokio::test]
    async fn open_returns_when_the_page_loaded_before_the_agent_attached() {
        let rig = rig();
        rig.host
            .quiet_open
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let started = Instant::now();
        rig.open().await;
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn a_full_browser_closes_the_longest_idle_hidden_agent_tab() {
        let rig = rig();
        let others: Vec<ThreadId> = (0..4)
            .map(|i| ThreadId::from(format!("thr_{i}").as_str()))
            .collect();
        let mut first = String::new();
        for thread in &others {
            for _ in 0..AGENT_TAB_LIMIT {
                let status = rig
                    .run(
                        thread,
                        Op::Open,
                        json!({"url": "https://app.test/", "reuseExistingTab": false, "open": false}),
                        None,
                    )
                    .await
                    .expect("open");
                if first.is_empty() {
                    first = status["tabId"].as_str().expect("id").to_owned();
                }
            }
        }
        let thread = others[0].clone();
        let busy = rig
            .run(&rig.me, Op::Open, json!({"reuseExistingTab": false}), None)
            .await
            .expect_err("full");
        assert!(busy.message.starts_with("Too many browser tabs are open."));
        // One tab idles past 30 minutes; a hidden tab of another agent gives its slot up.
        let old = Instant::now() - AGENT_TAB_IDLE - Duration::from_secs(1);
        *lock(
            &rig.auto
                .tab_of(&rig.reg, &thread, &first)
                .expect("tab")
                .used_at,
        ) = old;
        rig.run(&rig.me, Op::Open, json!({"reuseExistingTab": false}), None)
            .await
            .expect("room now");
        assert!(rig.host.log().contains(&format!("close {first}")));
    }

    fn focus_calls(rig: &Rig) -> Vec<bool> {
        rig.link
            .params_of("Emulation.setFocusEmulationEnabled")
            .iter()
            .map(|p| p["enabled"] == json!(true))
            .collect()
    }

    /// Waits (bounded) until the page's focus emulation has been switched `count` times.
    async fn focus_switched(rig: &Rig, count: usize) -> Vec<bool> {
        for _ in 0..200 {
            if focus_calls(rig).len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        focus_calls(rig)
    }

    #[tokio::test]
    async fn an_agent_tab_stays_focused_until_its_turn_ends() {
        let rig = rig();
        rig.auto.activity.set_idle_ms(30);
        rig.auto.agent_turn(&rig.me, "turn_1", true);
        let tab = rig.open().await;
        rig.run(&rig.me, Op::Click, json!({"x": 1.0, "y": 1.0}), Some(&tab))
            .await
            .expect("click");
        assert_eq!(focus_switched(&rig, 1).await, vec![true]);
        // Idle past the wait, but the turn still runs: still focused.
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(focus_calls(&rig), vec![true]);
        rig.auto.agent_turn(&rig.me, "turn_1", false);
        assert_eq!(focus_switched(&rig, 2).await, vec![true, false]);
    }

    #[tokio::test]
    async fn a_recorded_tab_stays_focused_until_the_recording_ends() {
        let rig = rig();
        rig.auto.activity.set_idle_ms(30);
        let tab = rig.open().await;
        let link = rig.auto.tab_of(&rig.reg, &rig.me, &tab).expect("tab");
        rig.run(&rig.me, Op::Status, json!({}), Some(&tab))
            .await
            .expect("status attaches");
        let link = link.link().expect("link");
        link.send("Page.startScreencast", json!({}))
            .await
            .expect("start");
        assert_eq!(focus_switched(&rig, 1).await, vec![true]);
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(focus_calls(&rig), vec![true]);
        link.send("Page.stopScreencast", json!({}))
            .await
            .expect("stop");
        assert_eq!(focus_switched(&rig, 2).await, vec![true, false]);
    }

    #[tokio::test]
    async fn a_tab_used_outside_a_turn_is_released_after_the_idle_wait() {
        let rig = rig();
        rig.auto.activity.set_idle_ms(30);
        let tab = rig.open().await;
        rig.run(&rig.me, Op::Click, json!({"x": 1.0, "y": 1.0}), Some(&tab))
            .await
            .expect("click");
        assert_eq!(focus_switched(&rig, 2).await, vec![true, false]);
    }

    #[tokio::test]
    async fn navigation_waits_for_load_and_reports_a_failed_page() {
        let rig = rig();
        let tab = rig.open().await;
        let ok = rig
            .run(
                &rig.me,
                Op::Navigate,
                json!({"target": {"kind": "environment-port", "port": 5173, "path": "docs"}}),
                Some(&tab),
            )
            .await
            .expect("navigate");
        assert!(
            rig.host
                .log()
                .iter()
                .any(|l| l == "navigate http://localhost:5173/docs")
        );
        assert_eq!(ok["tabId"], json!(tab));
        // A load that ends in the error page fails the call with the error name.
        *rig.host.fail_with.lock().expect("lock") = Some("ERR_CONNECTION_REFUSED".into());
        let failed = rig
            .run(
                &rig.me,
                Op::Navigate,
                json!({"url": "http://localhost:9/"}),
                Some(&tab),
            )
            .await
            .expect_err("refused");
        assert_eq!(
            failed.message,
            "Preview automation navigate failed: Navigation to http://localhost:9/ failed: ERR_CONNECTION_REFUSED"
        );
    }

    #[tokio::test]
    async fn resize_and_appearance_go_through_the_window() {
        let rig = rig();
        let tab = rig.open().await;
        let sized = rig
            .run(
                &rig.me,
                Op::Resize,
                json!({"mode": "preset", "preset": "iphone-se", "orientation": "landscape"}),
                Some(&tab),
            )
            .await
            .expect("resize");
        assert_eq!(
            sized["setting"],
            json!({"_tag": "preset", "width": 667, "height": 375, "presetId": "iphone-se"})
        );
        let dark = rig
            .run(
                &rig.me,
                Op::SetColorScheme,
                json!({"colorScheme": "dark"}),
                Some(&tab),
            )
            .await
            .expect("scheme");
        assert_eq!(dark, json!({"tabId": tab, "colorScheme": "dark"}));
        assert_eq!(
            rig.reg.get(&rig.me, &tab).map(|t| t.appearance),
            Some("dark".to_owned())
        );
        let bad = resolve_viewport(&json!({"mode": "freeform", "width": 3840, "height": 3840}))
            .expect_err("area");
        assert!(bad.message.contains("area must not exceed"));
        assert!(resolve_viewport(&json!({"mode": "fill", "preset": "pixel-7"})).is_err());
    }

    #[tokio::test]
    async fn without_a_window_the_tools_say_so() {
        let reg = PreviewRegistry::default();
        let auto = PreviewAutomation::default();
        let error = auto
            .run(
                &reg,
                Request::new(ThreadId::from("thr_me"), Op::Status, json!({})),
            )
            .await
            .expect_err("no host");
        assert!(
            error
                .message
                .starts_with("No preview automation host is available for status.")
        );
    }

    fn recording_rig() -> Rig {
        let reg = Arc::new(PreviewRegistry::default());
        let link = FakeLink::new(|method, params| match method {
            "Page.captureScreenshot" if params["format"] == "jpeg" => {
                Ok(json!({"data": crate::recording::test_jpeg(80)}))
            }
            "Page.addScriptToEvaluateOnNewDocument" => Ok(json!({"identifier": "s1"})),
            "Runtime.evaluate" if params["expression"] == "location.href" => {
                Ok(json!({"result": {"value": "https://app.test/login"}}))
            }
            "Runtime.addBinding"
            | "Runtime.removeBinding"
            | "Page.removeScriptToEvaluateOnNewDocument"
            | "Page.startScreencast"
            | "Page.stopScreencast"
            | "Page.screencastFrameAck" => Ok(json!({})),
            _ => script(method, params),
        });
        let host = FakeHost::new(reg.clone(), link.clone());
        let auto = PreviewAutomation::default();
        auto.set_host(Some(host.clone()));
        Rig {
            reg,
            link,
            host,
            auto,
            me: ThreadId::from("thr_me"),
        }
    }

    fn env(dir: &std::path::Path, max: Option<u64>) -> Env {
        Env {
            artifacts: dir.join("artifacts"),
            attachments: dir.join("attachments"),
            options: recording::Options {
                fps: 30,
                show_keys: false,
                show_mouse: false,
                max_bytes: max,
            },
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_records_a_tab_and_gets_the_file_among_its_attachments() {
        if ochre_video::encoder_name().is_none() {
            eprintln!("skipped: this machine has no H.264 encoder");
            return;
        }
        let rig = recording_rig();
        let dir = tempfile::tempdir().expect("dir");
        let tab = rig.open().await;
        let run = |op: Op| {
            let mut req = Request::new(rig.me.clone(), op, json!({}));
            req.tab_id = Some(tab.clone());
            req.timeout_ms = Some(5000);
            req.recording = Some(env(dir.path(), Some(recording::MAX_AGENT_BYTES)));
            rig.auto.run(&rig.reg, req)
        };
        let stopped = run(Op::RecordingStop)
            .await
            .expect_err("nothing recorded yet");
        assert_eq!(stopped.tag, "PreviewAutomationRecordingNotActiveError");
        assert_eq!(stopped.message, "No recording is active for this tab.");
        let started = run(Op::RecordingStart).await.expect("starts");
        assert_eq!(
            (started["tabId"].as_str(), started["recording"].as_bool()),
            (Some(tab.as_str()), Some(true))
        );
        let at = started["startedAt"].as_str().expect("time").to_owned();
        // Starting again says since when, and records nothing twice.
        assert_eq!(
            run(Op::RecordingStart).await.expect("again")["startedAt"],
            at.as_str()
        );
        assert_eq!(rig.auto.recording_tabs(&rig.me), std::slice::from_ref(&tab));
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        let artifact = run(Op::RecordingStop).await.expect("stops");
        let path = std::path::PathBuf::from(artifact["path"].as_str().expect("path"));
        assert!(path.starts_with(dir.path().join("attachments")), "{path:?}");
        assert_eq!(artifact["mimeType"], "video/mp4");
        assert_eq!(artifact["tabId"], tab.as_str());
        let id = artifact["id"].as_str().expect("id");
        assert!(id.starts_with("thr_me-") && id.ends_with("-mp4"), "{id}");
        let bytes = std::fs::read(&path).expect("file");
        assert_eq!(artifact["sizeBytes"], bytes.len());
        assert_eq!(&bytes[4..8], b"ftyp");
        assert!(rig.auto.recording_tabs(&rig.me).is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_person_records_and_screenshots_into_the_artifacts_folder() {
        if ochre_video::encoder_name().is_none() {
            eprintln!("skipped: this machine has no H.264 encoder");
            return;
        }
        let rig = recording_rig();
        let dir = tempfile::tempdir().expect("dir");
        let env = env(dir.path(), None);
        let tab = rig.open().await;
        let shot = rig
            .auto
            .capture_screenshot(&rig.reg, &rig.me, &tab, &env)
            .await
            .expect("screenshot");
        assert!(
            shot.path.starts_with(&env.artifacts)
                && shot.path.extension().is_some_and(|e| e == "png")
        );
        assert!(
            shot.id.starts_with("browser-screenshot-app-test-"),
            "{}",
            shot.id
        );
        rig.auto
            .start_human_recording(&rig.reg, &rig.me, &tab, &env)
            .await
            .expect("starts");
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let video = rig
            .auto
            .stop_human_recording(&rig.reg, &tab)
            .await
            .expect("stops");
        assert!(
            video.path.starts_with(&env.artifacts) && video.id.starts_with("browser-recording-")
        );
        assert!(video.size_bytes > 0 && video.path.exists());
        assert!(rig.auto.stop_human_recording(&rig.reg, &tab).await.is_err());
    }

    #[tokio::test]
    async fn evaluate_returns_the_value() {
        let rig = rig();
        let tab = rig.open().await;
        let value = rig
            .run(
                &rig.me,
                Op::Evaluate,
                json!({"expression": "6 * 7"}),
                Some(&tab),
            )
            .await
            .expect("evaluate");
        assert_eq!(value, json!(42));
    }

    #[test]
    fn a_dev_server_target_is_a_localhost_address() {
        assert_eq!(
            resolve_navigation_url(&json!({"url": "example.com"}))
                .ok()
                .as_deref(),
            Some("https://example.com/")
        );
        assert_eq!(
            resolve_navigation_url(&json!({"target": {"kind": "environment-port", "port": 3000}}))
                .ok()
                .as_deref(),
            Some("http://localhost:3000")
        );
    }
}
