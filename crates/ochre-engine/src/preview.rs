//! Browser previews: the pure rules and shapes are `ochre-wire`'s; this file adds what touches
//! the network and the disk.

use std::path::Path;

pub use ochre_wire::preview::*;

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use ochre_core::ThreadId;

/// An icon's bytes from a `data:` or http(s) address; none when it is large or does not answer.
pub fn fetch_favicon(href: &str) -> Option<Vec<u8>> {
    const MAX: usize = 512 * 1024;
    if let Some(rest) = href.strip_prefix("data:") {
        let (meta, data) = rest.split_once(',')?;
        if !meta.ends_with(";base64") {
            return None;
        }
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data.trim())
            .ok()?;
        return (bytes.len() <= MAX).then_some(bytes);
    }
    if !(href.starts_with("http://") || href.starts_with("https://")) {
        return None;
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(4)))
        .build()
        .into();
    let mut response = agent.get(href).call().ok()?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX as u64)
        .read_to_vec()
        .ok()?;
    (!bytes.is_empty()).then_some(bytes)
}

/// The tabs of every thread, in the order they were opened (T3's `PreviewManager`).
#[derive(Default)]
pub struct PreviewRegistry {
    tabs: Mutex<Vec<PreviewTab>>,
    sequence: AtomicU64,
    revision: AtomicU64,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn to_base36(mut n: u64) -> String {
    if n == 0 {
        return "0".to_owned();
    }
    let mut digits = Vec::new();
    while n > 0 {
        digits.push(char::from_digit((n % 36) as u32, 36).unwrap_or('0'));
        n /= 36;
    }
    digits.iter().rev().collect()
}

impl PreviewRegistry {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<PreviewTab>> {
        self.tabs.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn bump(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    /// Tells watchers something about the tabs changed that the registry does not hold (a
    /// recording began or ended).
    pub fn touch(&self) {
        self.bump();
    }

    /// Moves whenever a tab opens, closes or changes.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    /// Opens a tab on `url` (already normalized) or on nothing.
    pub fn open(&self, thread: &ThreadId, url: Option<&str>) -> PreviewTab {
        self.open_with(
            thread,
            url,
            1.0,
            "system",
            Viewport::Fill,
            crate::browser_profile::DEFAULT_ID,
        )
    }

    /// [`Self::open`] with the zoom, appearance and size a new tab starts with.
    pub fn open_with(
        &self,
        thread: &ThreadId,
        url: Option<&str>,
        zoom: f64,
        appearance: &str,
        viewport: Viewport,
        profile_id: &str,
    ) -> PreviewTab {
        let n = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let tab = PreviewTab {
            tab_id: format!("tab_{}", to_base36(n)),
            thread_id: thread.clone(),
            nav: url.map_or(NavStatus::Idle, |url| NavStatus::Loading {
                url: url.to_owned(),
                title: String::new(),
            }),
            can_go_back: false,
            can_go_forward: false,
            favicon: None,
            zoom,
            appearance: appearance.to_owned(),
            viewport,
            profile_id: profile_id.to_owned(),
            updated_at: now_ms(),
        };
        self.lock().push(tab.clone());
        self.bump();
        tab
    }

    pub fn get(&self, thread: &ThreadId, tab_id: &str) -> Option<PreviewTab> {
        self.lock()
            .iter()
            .find(|t| &t.thread_id == thread && t.tab_id == tab_id)
            .cloned()
    }

    /// Every thread's tabs that use a browser profile.
    pub fn in_profile(&self, profile_id: &str) -> Vec<PreviewTab> {
        self.lock()
            .iter()
            .filter(|t| t.profile_id == profile_id)
            .cloned()
            .collect()
    }

    /// A thread's tabs, oldest first.
    pub fn list(&self, thread: &ThreadId) -> Vec<PreviewTab> {
        self.lock()
            .iter()
            .filter(|t| &t.thread_id == thread)
            .cloned()
            .collect()
    }

    /// Records where a tab is now; `false` when the tab is gone or nothing changed.
    pub fn report(&self, thread: &ThreadId, tab_id: &str, report: TabReport) -> bool {
        let changed = {
            let mut tabs = self.lock();
            let Some(tab) = tabs
                .iter_mut()
                .find(|t| &t.thread_id == thread && t.tab_id == tab_id)
            else {
                return false;
            };
            let same = tab.nav == report.nav
                && tab.can_go_back == report.can_go_back
                && tab.can_go_forward == report.can_go_forward;
            if !same {
                tab.nav = report.nav;
                tab.can_go_back = report.can_go_back;
                tab.can_go_forward = report.can_go_forward;
                tab.updated_at = now_ms();
            }
            !same
        };
        if changed {
            self.bump();
        }
        changed
    }

    /// Changes a tab's zoom, appearance or size; `false` when the tab is gone or nothing changed.
    pub fn adjust(
        &self,
        thread: &ThreadId,
        tab_id: &str,
        change: impl FnOnce(&mut PreviewTab),
    ) -> bool {
        let changed = {
            let mut tabs = self.lock();
            let Some(tab) = tabs
                .iter_mut()
                .find(|t| &t.thread_id == thread && t.tab_id == tab_id)
            else {
                return false;
            };
            let before = (tab.zoom, tab.appearance.clone(), tab.viewport.clone());
            change(tab);
            let same = before == (tab.zoom, tab.appearance.clone(), tab.viewport.clone());
            if !same {
                tab.updated_at = now_ms();
            }
            !same
        };
        if changed {
            self.bump();
        }
        changed
    }

    pub fn set_favicon(&self, thread: &ThreadId, tab_id: &str, favicon: &str) {
        let changed = {
            let mut tabs = self.lock();
            tabs.iter_mut()
                .find(|t| &t.thread_id == thread && t.tab_id == tab_id)
                .is_some_and(|tab| {
                    let same = tab.favicon.as_deref() == Some(favicon);
                    tab.favicon = Some(favicon.to_owned());
                    !same
                })
        };
        if changed {
            self.bump();
        }
    }

    /// Closes one tab, or every tab of the thread; returns the ids closed.
    pub fn close(&self, thread: &ThreadId, tab_id: Option<&str>) -> Vec<String> {
        let mut closed = Vec::new();
        self.lock().retain(|t| {
            let target = &t.thread_id == thread && tab_id.is_none_or(|id| id == t.tab_id);
            if target {
                closed.push(t.tab_id.clone());
            }
            !target
        });
        if !closed.is_empty() {
            self.bump();
        }
        closed
    }
}

/// The saved history at `path`; empty when it is missing or unreadable.
pub fn load_history(path: &Path) -> BrowserHistory {
    std::fs::read_to_string(path).map_or_else(
        |_| BrowserHistory::default(),
        |t| BrowserHistory::from_text(&t),
    )
}

pub fn save_history(history: &BrowserHistory, path: &Path) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap_or_default();
    }
    let Some(text) = history.to_text() else {
        return;
    };
    let temp = path.with_extension("json.tmp");
    if std::fs::write(&temp, text).is_ok() {
        std::fs::rename(&temp, path).unwrap_or_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_data_address_needs_no_network() {
        // A data address needs no network.
        assert_eq!(
            fetch_favicon("data:image/png;base64,iVBORw0=").map(|b| b.len()),
            Some(5)
        );
        assert_eq!(fetch_favicon("data:image/png,raw"), None);
        assert_eq!(fetch_favicon("ftp://x/y"), None);
    }

    #[test]
    fn a_tab_keeps_its_zoom_appearance_and_size() {
        let registry = PreviewRegistry::default();
        let thread = ThreadId::from("a");
        let tab = registry.open_with(
            &thread,
            None,
            1.25,
            "dark",
            Viewport::freeform(375, 667),
            "work",
        );
        assert_eq!((tab.zoom, tab.appearance.as_str()), (1.25, "dark"));
        assert_eq!(tab.profile_id, "work");
        assert!(registry.adjust(&thread, &tab.tab_id, |t| t.zoom = 1.5));
        assert!(!registry.adjust(&thread, &tab.tab_id, |t| t.zoom = 1.5));
        assert_eq!(
            registry.get(&thread, &tab.tab_id).map(|t| t.zoom),
            Some(1.5)
        );
    }

    #[test]
    fn tabs_belong_to_their_thread() {
        let registry = PreviewRegistry::default();
        let (a, b) = (ThreadId::from("a"), ThreadId::from("b"));
        let t1 = registry.open(&a, Some("http://localhost:3000/"));
        let t2 = registry.open(&a, None);
        let t3 = registry.open(&b, None);
        assert_eq!(t1.tab_id, "tab_1");
        assert_eq!(t2.nav, NavStatus::Idle);
        assert!(t1.nav.is_loading());
        assert_eq!(registry.list(&a).len(), 2);
        assert_eq!(registry.list(&b).len(), 1);
        let before = registry.revision();
        let report = TabReport {
            nav: NavStatus::Success {
                url: "http://localhost:3000/".into(),
                title: "App".into(),
            },
            can_go_back: true,
            can_go_forward: false,
        };
        assert!(registry.report(&a, &t1.tab_id, report.clone()));
        assert!(!registry.report(&a, &t1.tab_id, report.clone()));
        assert!(!registry.report(&b, &t1.tab_id, report));
        assert!(registry.revision() > before);
        assert_eq!(
            registry.close(&a, Some(&t1.tab_id)),
            vec![t1.tab_id.clone()]
        );
        assert_eq!(registry.list(&a).len(), 1);
        assert_eq!(registry.close(&a, None), vec![t2.tab_id.clone()]);
        assert_eq!(registry.list(&b)[0].tab_id, t3.tab_id);
        assert!(registry.close(&a, None).is_empty());
    }

    #[test]
    fn history_survives_a_round_trip_and_drops_junk() {
        let dir = std::env::temp_dir().join(format!("ochre-hist-{}", std::process::id()));
        let path = dir.join("history.json");
        let mut history = BrowserHistory::default();
        history.record_visit("p", "https://a.dev/", 5);
        save_history(&history, &path);
        assert_eq!(load_history(&path), history);
        std::fs::write(
            &path,
            r#"{"byProject":{"p":[{"url":"file:///x","lastVisitedAt":1},{"url":"https://ok.dev/","lastVisitedAt":2}]}}"#,
        )
        .unwrap_or_default();
        let loaded = load_history(&path);
        assert_eq!(loaded.entries("p").len(), 1);
        assert_eq!(loaded.entries("p")[0].url, "https://ok.dev/");
        std::fs::remove_dir_all(&dir).unwrap_or_default();
    }
}
