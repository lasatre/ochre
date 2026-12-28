//! What the composer remembers, after T3: per-thread drafts (`composerDraftStore.ts`), prompt
//! history on ↑/↓ (`composerPromptHistory.ts`) and the Ctrl+S stash (`promptStashStore.ts`).
//! Drafts and the stash live in small JSON files in the data dir, where T3 uses localStorage.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ochre_i18n::t;
use serde::{Deserialize, Serialize};

use crate::platform::Platform;

/// T3's `MAX_STASH_ENTRIES`.
pub(crate) const MAX_STASH: usize = 100;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct StashEntry {
    pub(crate) id: String,
    pub(crate) created_at: i64,
    pub(crate) prompt: String,
}

fn load<T: for<'de> Deserialize<'de> + Default>(platform: &dyn Platform, path: &Path) -> T {
    platform
        .read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save<T: Serialize>(platform: &dyn Platform, path: &Path, value: &T) {
    if let Ok(bytes) = serde_json::to_vec_pretty(value) {
        let _ = platform.write_atomic(path, &bytes);
    }
}

/// The side chats open as tabs of a thread's right panel, which T3 keeps per thread
/// (`rightPanelStore`), and which one was showing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SideTabs {
    pub(crate) tabs: Vec<String>,
    #[serde(default)]
    pub(crate) active: Option<String>,
}

pub(crate) struct ComposerMemory {
    drafts_path: PathBuf,
    stash_path: PathBuf,
    side_tabs_path: PathBuf,
    thread_branches_path: PathBuf,
    unsent_path: PathBuf,
    /// A page's messages that wait for the connection: the draft each came from, and its text.
    unsent: BTreeMap<u64, (String, String)>,
    platform: Arc<dyn Platform>,
    /// The branch of the local checkout each thread last ran on (T3's thread `branch`).
    pub(crate) thread_branches: BTreeMap<String, String>,
    /// Side chat tabs by the thread they sit beside.
    pub(crate) side_tabs: BTreeMap<String, SideTabs>,
    /// Unsent composer text by location (a thread id, or `draft:<project>`).
    pub(crate) drafts: BTreeMap<String, String>,
    /// Counts the changes of the texts that are for new threads.
    pub(crate) drafts_seq: u64,
    /// Newest first.
    pub(crate) stash: Vec<StashEntry>,
    /// The sidebar's last searches, newest first.
    searches: Vec<String>,
    searches_path: PathBuf,
}

/// T3 keeps ten.
const SEARCHES: usize = 10;

impl ComposerMemory {
    pub(crate) fn open(platform: Arc<dyn Platform>) -> Self {
        let home = platform.data_dir();
        let drafts_path = home.join("composer-drafts.json");
        let stash_path = home.join("prompt-stash.json");
        let side_tabs_path = home.join("side-chat-tabs.json");
        let thread_branches_path = home.join("thread-branches.json");
        let searches_path = home.join("recent-searches.json");
        let unsent_path = home.join("composer-unsent.json");
        let unsent: BTreeMap<u64, (String, String)> = load(&*platform, &unsent_path);
        let mut memory = Self {
            unsent_path,
            unsent: BTreeMap::new(),
            searches: load(&*platform, &searches_path),
            searches_path,
            thread_branches: load(&*platform, &thread_branches_path),
            thread_branches_path,
            drafts: load(&*platform, &drafts_path),
            drafts_seq: 0,
            stash: load(&*platform, &stash_path),
            side_tabs: load(&*platform, &side_tabs_path),
            drafts_path,
            stash_path,
            side_tabs_path,
            platform,
        };
        // The page closed while these waited, so they never left: they are drafts again.
        for (key, text) in unsent.values().rev() {
            let draft = memory.draft(key);
            let since = if draft.is_empty() {
                &draft
            } else {
                &format!("\n\n{draft}")
            };
            memory.set_draft(key, &format!("{text}{since}"));
        }
        if !unsent.is_empty() {
            let _ = memory.platform.remove_file(&memory.unsent_path);
        }
        memory
    }

    pub(crate) fn hold_unsent(&mut self, id: u64, key: &str, text: &str) {
        self.unsent.insert(id, (key.to_owned(), text.to_owned()));
        save(&*self.platform, &self.unsent_path, &self.unsent);
    }

    pub(crate) fn drop_unsent(&mut self, id: u64) {
        if self.unsent.remove(&id).is_some() {
            save(&*self.platform, &self.unsent_path, &self.unsent);
        }
    }

    /// Keeps (or, with no tabs, forgets) the side chat tabs beside `parent`.
    pub(crate) fn set_side_tabs(&mut self, parent: &str, tabs: SideTabs) {
        let changed = if tabs.tabs.is_empty() {
            self.side_tabs.remove(parent).is_some()
        } else {
            self.side_tabs.insert(parent.to_owned(), tabs.clone()) != Some(tabs)
        };
        if changed {
            save(&*self.platform, &self.side_tabs_path, &self.side_tabs);
        }
    }

    pub(crate) fn searches(&self) -> &[String] {
        &self.searches
    }

    pub(crate) fn remember_search(&mut self, query: &str) {
        if query.is_empty() || self.searches.first().is_some_and(|q| q == query) {
            return;
        }
        self.searches.retain(|q| q != query);
        self.searches.insert(0, query.to_owned());
        self.searches.truncate(SEARCHES);
        save(&*self.platform, &self.searches_path, &self.searches);
    }

    pub(crate) fn clear_searches(&mut self) {
        self.searches.clear();
        save(&*self.platform, &self.searches_path, &self.searches);
    }

    /// Keeps (or, when blank, forgets) the draft for `key`.
    pub(crate) fn set_draft(&mut self, key: &str, text: &str) {
        let changed = if text.trim().is_empty() {
            self.drafts.remove(key).is_some()
        } else {
            self.drafts
                .insert(key.to_owned(), text.to_owned())
                .as_deref()
                != Some(text)
        };
        if changed {
            // A thread's own text only marks its row, which is read as the row is drawn.
            self.drafts_seq += u64::from(key.starts_with("draft:"));
            save(&*self.platform, &self.drafts_path, &self.drafts);
        }
    }

    /// Notes the branch a local thread runs on; `false` when that is what it already had.
    pub(crate) fn set_thread_branch(&mut self, thread: &str, branch: &str) -> bool {
        if self.thread_branches.get(thread).map(String::as_str) == Some(branch) {
            return false;
        }
        self.thread_branches
            .insert(thread.to_owned(), branch.to_owned());
        save(
            &*self.platform,
            &self.thread_branches_path,
            &self.thread_branches,
        );
        true
    }

    pub(crate) fn draft_keys(&self) -> impl Iterator<Item = &str> {
        self.drafts.keys().map(String::as_str)
    }

    pub(crate) fn has_draft(&self, key: &str) -> bool {
        self.drafts.contains_key(key)
    }

    pub(crate) fn draft(&self, key: &str) -> String {
        self.drafts.get(key).cloned().unwrap_or_default()
    }

    /// Stashes a prompt at the front; `false` when the stash is full.
    pub(crate) fn stash(&mut self, prompt: &str, now: i64) -> bool {
        if self.stash.len() >= MAX_STASH {
            return false;
        }
        self.stash.insert(
            0,
            StashEntry {
                id: uuid::Uuid::now_v7().to_string(),
                created_at: now,
                prompt: prompt.to_owned(),
            },
        );
        save(&*self.platform, &self.stash_path, &self.stash);
        true
    }

    pub(crate) fn take_stashed(&mut self, id: &str) -> Option<StashEntry> {
        let index = self.stash.iter().position(|e| e.id == id)?;
        let entry = self.stash.remove(index);
        save(&*self.platform, &self.stash_path, &self.stash);
        Some(entry)
    }
}

/// T3's restore: appended after a blank line, or in place of a blank composer.
pub(crate) fn restored(current: &str, prompt: &str) -> String {
    if current.trim().is_empty() {
        prompt.to_owned()
    } else {
        format!("{}\n\n{prompt}", current.trim_end())
    }
}

/// A stash row's snippet: whitespace collapsed, at most 90 characters.
pub(crate) fn snippet(prompt: &str) -> String {
    let collapsed = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return t!("(empty)");
    }
    if collapsed.chars().count() > 90 {
        format!("{}…", collapsed.chars().take(90).collect::<String>())
    } else {
        collapsed
    }
}

/// The prompts ↑/↓ recall: the thread's user messages, oldest first, consecutive repeats
/// collapsed.
pub(crate) fn history(messages: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for text in messages {
        let text = text.trim().to_owned();
        if text.is_empty() || out.last() == Some(&text) {
            continue;
        }
        out.push(text);
    }
    out
}

/// One ↑ (`older`) or ↓ step from `position` (counted back from the newest; `None` = not
/// browsing). Returns the new position and the text to show; ↓ past the newest gives `None`
/// and an empty composer.
pub(crate) fn step(
    entries: &[String],
    position: Option<usize>,
    older: bool,
) -> Option<(Option<usize>, String)> {
    if entries.is_empty() {
        return None;
    }
    let next = match (position, older) {
        (None, true) => Some(0),
        (None, false) => return None,
        (Some(p), true) => Some((p + 1).min(entries.len() - 1)),
        (Some(0), false) => None,
        (Some(p), false) => Some(p - 1),
    };
    let text = next
        .map(|p| entries[entries.len() - 1 - p].clone())
        .unwrap_or_default();
    Some((next, text))
}

/// Whether the caret sits on the first (`up`) or last line of `text`.
pub(crate) fn caret_on_edge(text: &str, caret: usize, up: bool) -> bool {
    let caret = caret.min(text.len());
    if up {
        !text[..caret].contains('\n')
    } else {
        !text[caret..].contains('\n')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_steps_like_t3() {
        let entries = history([
            "one".into(),
            "two".into(),
            "two".into(),
            " ".into(),
            "three".into(),
        ]);
        assert_eq!(entries, ["one", "two", "three"]);
        let (p, t) = step(&entries, None, true).expect("a step");
        assert_eq!((p, t.as_str()), (Some(0), "three"));
        let (p, t) = step(&entries, p, true).expect("a step");
        assert_eq!((p, t.as_str()), (Some(1), "two"));
        let (p, _) = step(&entries, Some(2), true).expect("a step");
        assert_eq!(p, Some(2), "stops at the oldest");
        let (p, t) = step(&entries, Some(0), false).expect("a step");
        assert_eq!((p, t.as_str()), (None, ""));
        assert!(step(&entries, None, false).is_none());
    }

    #[test]
    fn carets_on_edges_and_restores() {
        assert!(caret_on_edge("a\nb", 1, true));
        assert!(!caret_on_edge("a\nb", 3, true));
        assert!(caret_on_edge("a\nb", 3, false));
        assert_eq!(restored("", "x"), "x");
        assert_eq!(restored("draft ", "x"), "draft\n\nx");
        assert_eq!(snippet("a\n  b"), "a b");
        assert!(snippet(&"x".repeat(100)).ends_with('…'));
    }

    #[test]
    fn drafts_and_stash_persist() {
        let dir = ochre_testdir::tempdir().expect("temp dir");
        let platform = crate::platform::native_at(dir.path().to_path_buf());
        let mut m = ComposerMemory::open(platform.clone());
        m.set_draft("t1", "half a thought");
        assert!(m.stash("later", 5));
        let m2 = ComposerMemory::open(platform.clone());
        assert_eq!(m2.draft("t1"), "half a thought");
        assert_eq!(m2.stash[0].prompt, "later");
        let mut m2 = m2;
        m2.set_draft("t1", "  ");
        let id = m2.stash[0].id.clone();
        assert_eq!(m2.take_stashed(&id).expect("stashed").prompt, "later");
        let m3 = ComposerMemory::open(platform);
        assert!(m3.drafts.is_empty() && m3.stash.is_empty());
    }
}
