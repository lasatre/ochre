//! T3's focus emulation: a page an agent drives behaves as focused (focus events fire, `:focus`
//! matches, `document.hasFocus()` is true) while the agent uses it, and stays so between tool
//! calls until its turn ends, and for as long as the page is being recorded (T3's screencast
//! hold). Otherwise it follows the person's real focus, which sits in the composer, so an agent's
//! `focus()` would do nothing visible; a hidden page paints nothing at all, so a recording of one
//! would be two pictures.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use ochre_core::ThreadId;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::{BoxFut, CdpEvent, PageLink};

/// How long a tab stays focus-emulated after the agent's last command outside a turn (T3's
/// `FOCUS_IDLE`).
const IDLE_MS: u64 = 5_000;

/// The agent turns running now, by thread. A thread's tabs stay focused while it has one
/// (T3's `PreviewAgentActivity`; background commands outlive a turn and do not count).
pub struct Activity {
    turns: Mutex<HashMap<ThreadId, HashSet<String>>>,
    idle_ms: AtomicU64,
}

impl Default for Activity {
    fn default() -> Self {
        Self {
            turns: Mutex::default(),
            idle_ms: AtomicU64::new(IDLE_MS),
        }
    }
}

impl Activity {
    pub fn begin(&self, thread: &ThreadId, turn: &str) {
        self.turns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(thread.clone())
            .or_default()
            .insert(turn.to_owned());
    }

    /// Overlapping turns on one thread end it only when the last does.
    pub fn end(&self, thread: &ThreadId, turn: &str) {
        let mut turns = self.turns.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(set) = turns.get_mut(thread) {
            set.remove(turn);
            if set.is_empty() {
                turns.remove(thread);
            }
        }
    }

    pub fn active(&self, thread: &ThreadId) -> bool {
        self.turns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(thread)
    }

    #[cfg(test)]
    pub fn set_idle_ms(&self, ms: u64) {
        self.idle_ms.store(ms, Ordering::Relaxed);
    }
}

/// The commands that count as the agent using the page (T3's `AGENT_INPUT_METHOD`).
fn is_agent_input(method: &str) -> bool {
    method.starts_with("Input.")
        || matches!(
            method,
            "Page.navigate" | "Runtime.evaluate" | "Runtime.callFunctionOn"
        )
}

struct State {
    inner: Arc<dyn PageLink>,
    thread: ThreadId,
    activity: Arc<Activity>,
    emulated: AtomicBool,
    /// Bumped by every agent command, so an idle wait can tell whether the page was used.
    uses: AtomicU64,
    releasing: AtomicBool,
    /// Screencasts running: the page stays focused while one does.
    recordings: AtomicUsize,
}

/// A page link that keeps the page focus-emulated while the agent drives it.
pub struct FocusLink(Arc<State>);

impl FocusLink {
    pub fn wrap(
        inner: Arc<dyn PageLink>,
        thread: ThreadId,
        activity: Arc<Activity>,
    ) -> Arc<dyn PageLink> {
        Arc::new(Self(Arc::new(State {
            inner,
            thread,
            activity,
            emulated: AtomicBool::new(false),
            uses: AtomicU64::new(0),
            releasing: AtomicBool::new(false),
            recordings: AtomicUsize::new(0),
        })))
    }
}

impl State {
    async fn set(&self, enabled: bool) {
        if self.emulated.swap(enabled, Ordering::SeqCst) == enabled {
            return;
        }
        // A page that refuses it, or one already gone, behaves as unfocused.
        let _ = self
            .inner
            .send(
                "Emulation.setFocusEmulationEnabled",
                json!({"enabled": enabled}),
            )
            .await;
    }
}

fn release_when_idle(state: &Arc<State>) {
    if state.releasing.swap(true, Ordering::SeqCst) {
        return;
    }
    let weak: Weak<State> = Arc::downgrade(state);
    tokio::spawn(async move {
        loop {
            let Some(state) = weak.upgrade() else { return };
            let uses = state.uses.load(Ordering::SeqCst);
            let wait = Duration::from_millis(state.activity.idle_ms.load(Ordering::Relaxed));
            drop(state);
            tokio::time::sleep(wait).await;
            let Some(state) = weak.upgrade() else { return };
            // The agent pauses to think between steps; its page stays focused until the turn ends.
            if uses != state.uses.load(Ordering::SeqCst)
                || state.activity.active(&state.thread)
                || state.recordings.load(Ordering::SeqCst) > 0
            {
                continue;
            }
            state.releasing.store(false, Ordering::SeqCst);
            state.set(false).await;
            return;
        }
    });
}

impl PageLink for FocusLink {
    fn send(&self, method: &str, params: Value) -> BoxFut<'_, Result<Value, String>> {
        let recording = method == "Page.startScreencast";
        let used = recording || is_agent_input(method);
        let ended = method == "Page.stopScreencast";
        let method = method.to_owned();
        Box::pin(async move {
            if recording {
                self.0.recordings.fetch_add(1, Ordering::SeqCst);
            }
            if ended {
                let mut held = self.0.recordings.load(Ordering::SeqCst);
                while held > 0 {
                    match self.0.recordings.compare_exchange(
                        held,
                        held - 1,
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    ) {
                        Ok(_) => break,
                        Err(now) => held = now,
                    }
                }
            }
            if used {
                self.0.uses.fetch_add(1, Ordering::SeqCst);
                self.0.set(true).await;
                release_when_idle(&self.0);
            }
            self.0.inner.send(&method, params).await
        })
    }

    fn events(&self) -> broadcast::Receiver<CdpEvent> {
        self.0.inner.events()
    }
}
