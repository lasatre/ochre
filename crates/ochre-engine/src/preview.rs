//! Browser previews: the pure rules and shapes are `ochre-wire`'s; this file adds what touches
//! the network and the disk.

use std::path::Path;

pub use ochre_wire::preview::*;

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
    use ochre_core::ThreadId;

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
