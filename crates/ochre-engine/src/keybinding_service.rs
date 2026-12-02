//! The user's keybindings file (`<home>/keybindings.json`, T3's server-side keybindings config):
//! seeded with the defaults on start, read again when it changes on disk, and edited by the
//! Settings page.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use crate::keybindings::{self, Issue, Resolved, Rule};
use crate::{Ochre, Update};

/// The file's rules merged with the defaults, what was wrong with it, and where it is.
#[derive(Clone, Debug, Default)]
pub struct Keybindings {
    pub rules: Vec<Resolved>,
    pub custom: Vec<Rule>,
    pub issues: Vec<Issue>,
    pub path: std::path::PathBuf,
}

#[derive(Default)]
pub(crate) struct Cache {
    state: Option<Arc<Keybindings>>,
    modified: Option<SystemTime>,
    checked: Option<Instant>,
}

/// How often the file's modified time is looked at.
const RECHECK: Duration = Duration::from_millis(500);

impl Ochre {
    pub(crate) fn sync_keybindings(&self) {
        if let Err(e) = keybindings::sync_defaults(&self.inner.config.home) {
            tracing::warn!("keybindings: {e}");
        }
    }

    fn read_keybindings(&self) -> Keybindings {
        let home = &self.inner.config.home;
        let (custom, issues) = keybindings::load(home);
        Keybindings {
            rules: keybindings::merge(&custom),
            custom,
            issues,
            path: keybindings::path(home),
        }
    }

    /// The bindings in force, read again when the file changed (T3 watches it).
    pub fn keybindings(&self) -> Arc<Keybindings> {
        let mut cache = self
            .inner
            .keybindings
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let due = cache.checked.is_none_or(|at| at.elapsed() >= RECHECK);
        if cache.state.is_some() && !due {
            return cache.state.clone().unwrap_or_default();
        }
        cache.checked = Some(Instant::now());
        let modified = std::fs::metadata(keybindings::path(&self.inner.config.home))
            .and_then(|m| m.modified())
            .ok();
        if cache.state.is_none() || modified != cache.modified {
            cache.modified = modified;
            let changed = cache.state.is_some();
            cache.state = Some(Arc::new(self.read_keybindings()));
            if changed {
                let _ = self.inner.updates.send(Update::Keybindings);
            }
        }
        cache.state.clone().unwrap_or_default()
    }

    fn keybindings_written(&self) {
        let mut cache = self
            .inner
            .keybindings
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cache.state = None;
        cache.checked = None;
        drop(cache);
        let _ = self.keybindings();
        let _ = self.inner.updates.send(Update::Keybindings);
    }

    /// Saves a rule, replacing `replace` (T3's `serverUpsertKeybinding`).
    pub fn upsert_keybinding(&self, rule: &Rule, replace: Option<&Rule>) -> Result<(), String> {
        let r = keybindings::upsert(&self.inner.config.home, rule, replace);
        self.keybindings_written();
        r
    }

    /// Deletes a rule from the file (T3's `serverRemoveKeybinding`).
    pub fn remove_keybinding(&self, rule: &Rule) -> Result<(), String> {
        let r = keybindings::remove(&self.inner.config.home, rule);
        self.keybindings_written();
        r
    }
}
