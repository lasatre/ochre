//! What the automation remembers about one tab: its owner, the refs a snapshot handed out and
//! what the page reported since (console, network, dialog, file chooser).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ochre_core::ThreadId;
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast};

use super::page::exception_text;
use super::snapshot::without_data_payload;
use super::{CdpEvent, Control, PageLink};

/// T3's buffer limits: console and network entries a snapshot reports, and its action timeline.
pub const DIAGNOSTIC_BUFFER_LIMIT: usize = 200;
pub const ACTION_TIMELINE_LIMIT: usize = 50;

#[derive(Clone, Debug, PartialEq)]
pub struct Dialog {
    pub kind: String,
    pub message: String,
    pub default_value: String,
    /// An HTTP sign-in prompt (`kind` is `auth`): the id that dismisses it. A person answers
    /// with credentials; an agent can only dismiss.
    pub auth_challenge_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chooser {
    pub multiple: bool,
    pub backend_node_id: Option<i64>,
    /// The input's `accept` attribute (at most 1024 characters), read when first asked for.
    pub accept: Option<String>,
}

#[derive(Default)]
pub struct TabData {
    /// The generation the live refs belong to, and the node each names.
    pub ref_generation: String,
    pub refs: HashMap<String, i64>,
    pub console: VecDeque<Value>,
    pub network: VecDeque<Value>,
    pub timeline: VecDeque<Value>,
    requests: HashMap<String, (String, String)>,
    pub dialog: Option<Dialog>,
    pub chooser: Option<Chooser>,
    pub frame_id: Option<String>,
    /// Main-frame navigations and load events seen, for readiness waits.
    pub navigations: u64,
    pub loads: u64,
    pub dom_loads: u64,
    pub attached: bool,
}

pub struct TabAuto {
    pub thread: ThreadId,
    pub tab_id: String,
    pub control: Control,
    /// Agent actions on the tab run one at a time.
    pub queue: tokio::sync::Mutex<()>,
    pub data: Mutex<TabData>,
    pub link: Mutex<Option<Arc<dyn PageLink>>>,
    pub dialog_notify: Notify,
    pub load_notify: Notify,
    /// When an agent last used the tab, for reclaiming idle ones (T3's `usedAt`).
    pub used_at: Mutex<std::time::Instant>,
}

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// A compact namespace keeps refs from an earlier run of Ochre from aliasing.
fn namespace() -> &'static str {
    static NAMESPACE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAMESPACE.get_or_init(|| uuid::Uuid::new_v4().simple().to_string()[..8].to_owned())
}

pub fn next_ref_generation() -> String {
    let n = SEQUENCE.fetch_add(1, Ordering::Relaxed) + 1;
    format!("{}-{}", namespace(), to_base36(n))
}

fn to_base36(mut n: u64) -> String {
    if n == 0 {
        return "0".into();
    }
    let mut digits = Vec::new();
    while n > 0 {
        digits.push(char::from_digit((n % 36) as u32, 36).unwrap_or('0'));
        n /= 36;
    }
    digits.iter().rev().collect()
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn push_bounded(list: &mut VecDeque<Value>, entry: Value, limit: usize) {
    list.push_back(entry);
    while list.len() > limit {
        list.pop_front();
    }
}

impl TabAuto {
    pub fn new(thread: ThreadId, tab_id: String, agent: Option<ThreadId>) -> Arc<Self> {
        let tab = Arc::new(Self {
            thread,
            tab_id,
            control: Control::new(agent),
            queue: tokio::sync::Mutex::new(()),
            data: Mutex::new(TabData::default()),
            link: Mutex::new(None),
            dialog_notify: Notify::new(),
            load_notify: Notify::new(),
            used_at: Mutex::new(std::time::Instant::now()),
        });
        tab.data().ref_generation = next_ref_generation();
        tab
    }

    pub fn data(&self) -> std::sync::MutexGuard<'_, TabData> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn link(&self) -> Option<Arc<dyn PageLink>> {
        self.link.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Revokes every ref handed out (a navigation, a dialog, a new snapshot, a handoff).
    pub fn invalidate_refs(&self) {
        let mut data = self.data();
        data.ref_generation = next_ref_generation();
        data.refs.clear();
    }

    /// An action the agent took, for the snapshot's timeline.
    pub fn record_start(&self, action: &str) -> String {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let event = json!({
            "id": id, "action": action, "status": "running", "startedAt": now_iso(),
        });
        push_bounded(&mut self.data().timeline, event, ACTION_TIMELINE_LIMIT);
        id
    }

    pub fn record_end(&self, id: &str, outcome: Result<(), &str>) {
        let mut data = self.data();
        if let Some(event) = data.timeline.iter_mut().find(|e| e["id"] == id) {
            let (status, error) = match outcome {
                Ok(()) => ("succeeded", None),
                Err(message) => ("failed", Some(message)),
            };
            event["status"] = json!(status);
            event["completedAt"] = json!(now_iso());
            if let Some(error) = error {
                event["error"] = json!(error.lines().next().unwrap_or_default());
            }
        }
    }

    /// Turns what the page reports into the state above, until the page goes away.
    pub fn pump(self: &Arc<Self>, mut events: broadcast::Receiver<CdpEvent>) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) => {
                        let Some(tab) = weak.upgrade() else { return };
                        tab.apply(&event);
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
    }

    /// Takes in a pending sign-in prompt (one dialog at a time: a JavaScript dialog keeps its place).
    pub fn sign_in_asked(&self, p: &Value) {
        let Some(id) = p["authChallengeId"].as_str() else {
            return;
        };
        let mut data = self.data();
        if data.dialog.is_some() {
            return;
        }
        data.dialog = Some(Dialog {
            kind: "auth".to_owned(),
            message: p["message"].as_str().unwrap_or_default().to_owned(),
            default_value: String::new(),
            auth_challenge_id: Some(id.to_owned()),
        });
        drop(data);
        self.dialog_notify.notify_waiters();
        self.load_notify.notify_waiters();
    }

    pub fn apply(&self, event: &CdpEvent) {
        let p = &event.params;
        match event.method.as_str() {
            "Runtime.consoleAPICalled" => {
                let level = match p["type"].as_str().unwrap_or("log") {
                    "warning" => "warning",
                    "error" | "assert" => "error",
                    "debug" => "debug",
                    "info" => "info",
                    _ => "log",
                };
                let text = p["args"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|a| match &a["value"] {
                        Value::String(s) => s.clone(),
                        Value::Null => a["description"]
                            .as_str()
                            .or(a["unserializableValue"].as_str())
                            .unwrap_or("undefined")
                            .to_owned(),
                        other => other.to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                let entry = json!({"level": level, "text": text, "timestamp": now_iso()});
                push_bounded(&mut self.data().console, entry, DIAGNOSTIC_BUFFER_LIMIT);
            }
            "Runtime.exceptionThrown" => {
                let text = exception_text(&p["exceptionDetails"]);
                let entry = json!({"level": "error", "text": text, "timestamp": now_iso(), "source": "exception"});
                push_bounded(&mut self.data().console, entry, DIAGNOSTIC_BUFFER_LIMIT);
            }
            "Log.entryAdded" => {
                let e = &p["entry"];
                // Chromium's own messages quote data: URLs whole; keep only their type.
                let text = e["text"].as_str().unwrap_or_default();
                let text = match text.to_ascii_lowercase().find("data:") {
                    Some(at) => format!("{}{}", &text[..at], without_data_payload(&text[at..])),
                    None => text.to_owned(),
                };
                let entry = json!({
                    "level": e["level"].as_str().unwrap_or("info"),
                    "text": text,
                    "timestamp": now_iso(),
                    "source": e["source"].as_str().unwrap_or("browser"),
                });
                push_bounded(&mut self.data().console, entry, DIAGNOSTIC_BUFFER_LIMIT);
            }
            "Network.requestWillBeSent" => {
                if let Some(id) = p["requestId"].as_str() {
                    let url =
                        without_data_payload(p["request"]["url"].as_str().unwrap_or_default());
                    let method = p["request"]["method"].as_str().unwrap_or("GET").to_owned();
                    self.data().requests.insert(id.to_owned(), (url, method));
                }
            }
            "Network.responseReceived" => {
                if let Some(id) = p["requestId"].as_str() {
                    let mut data = self.data();
                    if let Some((url, method)) = data.requests.remove(id) {
                        let entry = json!({
                            "url": url, "method": method,
                            "status": p["response"]["status"].as_i64(), "failed": false,
                            "timestamp": now_iso(),
                        });
                        push_bounded(&mut data.network, entry, DIAGNOSTIC_BUFFER_LIMIT);
                    }
                }
            }
            "Network.loadingFailed" => {
                if let Some(id) = p["requestId"].as_str() {
                    let mut data = self.data();
                    if let Some((url, method)) = data.requests.remove(id) {
                        let entry = json!({
                            "url": url, "method": method, "status": Value::Null, "failed": true,
                            "errorText": p["errorText"].as_str().unwrap_or("failed"),
                            "timestamp": now_iso(),
                        });
                        push_bounded(&mut data.network, entry, DIAGNOSTIC_BUFFER_LIMIT);
                    }
                }
            }
            "Page.frameNavigated" => {
                if p["frame"]["parentId"].is_null() {
                    {
                        let mut data = self.data();
                        data.navigations += 1;
                        data.frame_id = p["frame"]["id"].as_str().map(str::to_owned);
                    }
                    self.invalidate_refs();
                    self.load_notify.notify_waiters();
                }
            }
            "Page.domContentEventFired" => {
                self.data().dom_loads += 1;
                self.load_notify.notify_waiters();
            }
            "Page.loadEventFired" => {
                self.data().loads += 1;
                self.load_notify.notify_waiters();
            }
            "Page.javascriptDialogOpening" => {
                self.data().dialog = Some(Dialog {
                    kind: p["type"].as_str().unwrap_or("alert").to_owned(),
                    message: p["message"].as_str().unwrap_or_default().to_owned(),
                    default_value: p["defaultPrompt"].as_str().unwrap_or_default().to_owned(),
                    auth_challenge_id: None,
                });
                self.dialog_notify.notify_waiters();
            }
            // The window's own events: an HTTP sign-in prompt showed or was answered.
            "Ochre.authRequired" => self.sign_in_asked(p),
            "Ochre.authResolved" => {
                let mut data = self.data();
                if data.dialog.as_ref().is_some_and(|d| d.kind == "auth") {
                    data.dialog = None;
                    drop(data);
                    self.invalidate_refs();
                    self.dialog_notify.notify_waiters();
                    self.load_notify.notify_waiters();
                }
            }
            "Page.javascriptDialogClosed" => {
                self.data().dialog = None;
                self.invalidate_refs();
                self.dialog_notify.notify_waiters();
            }
            "Page.fileChooserOpened" => {
                self.data().chooser = Some(Chooser {
                    multiple: p["mode"] == "selectMultiple",
                    backend_node_id: p["backendNodeId"].as_i64(),
                    accept: None,
                });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thrown_string_is_kept_in_the_console() {
        let tab = TabAuto::new(ThreadId::from("thr_me"), "t".into(), None);
        tab.apply(&CdpEvent {
            method: "Runtime.exceptionThrown".into(),
            params: json!({"exceptionDetails": {"text": "Uncaught", "exception": {"type": "string", "value": "boom"}}}),
        });
        assert_eq!(tab.data().console[0]["text"], "Uncaught boom");
    }
}
