//! What an app tells the agent (`ui/update-model-context`, T3's `McpAppModelContext`): one short
//! note per app, which rides in front of the next message the agent gets and is sent again only
//! when it changed.

use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// The largest note an app may leave (T3's `MCP_APP_MODEL_CONTEXT_MAX_BYTES`).
pub const MAX_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub item_id: String,
    pub server: String,
    pub tool: String,
    pub text: String,
    /// When the app last set the note, as an ISO time.
    pub updated_at: String,
}

/// A note as a provider turn carries it (T3's `forProvider`): the item id alone is unique and
/// needs no escaping, where server and tool names are free text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderNote {
    pub key: String,
    pub text: String,
    pub updated_at: String,
}

impl Note {
    pub fn for_provider(&self) -> ProviderNote {
        ProviderNote {
            key: format!(
                "mcp_app_{}",
                self.item_id
                    .chars()
                    .map(
                        |c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
                            c
                        } else {
                            '_'
                        }
                    )
                    .collect::<String>()
            ),
            text: self.text.clone(),
            updated_at: self.updated_at.clone(),
        }
    }
}

/// A note's identity for "already sent": the same text under the same key.
pub fn digest(note: &ProviderNote) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    note.text.hash(&mut hasher);
    hasher.finish()
}

/// The notes not yet seen (new, or changed since they were sent).
pub fn unseen<'a>(notes: &'a [ProviderNote], seen: &HashMap<String, u64>) -> Vec<&'a ProviderNote> {
    notes
        .iter()
        .filter(|n| seen.get(&n.key) != Some(&digest(n)))
        .collect()
}

/// The text blocks that carry notes ahead of a message. The notes are app-written, so they go
/// as quoted input, the way T3 hands them to the agent.
pub fn blocks(notes: &[&ProviderNote]) -> Vec<String> {
    notes
        .iter()
        .map(|n| {
            let at = if n.updated_at.is_empty() {
                String::new()
            } else {
                format!(" updated_at=\"{}\"", n.updated_at)
            };
            format!(
                "<external_{key}{at}>{text}</external_{key}>",
                key = n.key,
                text = n.text
            )
        })
        .collect()
}

/// The notes of every thread, kept in memory and in a file per thread so they outlive the
/// session.
#[derive(Default)]
pub struct Store {
    dir: Option<PathBuf>,
    notes: Mutex<HashMap<String, BTreeMap<String, Note>>>,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir: Some(dir),
            notes: Mutex::default(),
        }
    }

    fn file(&self, thread: &str) -> Option<PathBuf> {
        let name: String = thread
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.dir
            .as_ref()
            .map(|dir| dir.join(format!("{name}.json")))
    }

    fn load(&self, thread: &str) -> BTreeMap<String, Note> {
        let notes: Vec<Note> = self
            .file(thread)
            .and_then(|file| std::fs::read(file).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        notes.into_iter().map(|n| (n.item_id.clone(), n)).collect()
    }

    fn save(&self, thread: &str, notes: &BTreeMap<String, Note>) {
        let Some(file) = self.file(thread) else {
            return;
        };
        if notes.is_empty() {
            let _ = std::fs::remove_file(file);
            return;
        }
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let list: Vec<&Note> = notes.values().collect();
        if let Ok(bytes) = serde_json::to_vec(&list) {
            let _ = std::fs::write(file, bytes);
        }
    }

    /// Sets the app's note; empty text removes it.
    pub fn set(&self, thread: &str, note: Note) {
        let mut all = self.notes.lock().unwrap_or_else(|e| e.into_inner());
        let notes = all
            .entry(thread.to_owned())
            .or_insert_with(|| self.load(thread));
        if note.text.trim().is_empty() {
            notes.remove(&note.item_id);
        } else {
            notes.insert(note.item_id.clone(), note);
        }
        self.save(thread, notes);
    }

    /// The thread's notes, oldest first, keeping only those `exists` says still have their item
    /// (a rolled-back turn takes its notes with it).
    pub fn for_thread(&self, thread: &str, exists: impl Fn(&str) -> bool) -> Vec<Note> {
        let mut all = self.notes.lock().unwrap_or_else(|e| e.into_inner());
        let notes = all
            .entry(thread.to_owned())
            .or_insert_with(|| self.load(thread));
        let mut list: Vec<Note> = notes
            .values()
            .filter(|n| exists(&n.item_id))
            .cloned()
            .collect();
        list.sort_by(|a, b| {
            a.updated_at
                .cmp(&b.updated_at)
                .then(a.item_id.cmp(&b.item_id))
        });
        list
    }

    /// Drops every note of the thread: a `/clear` run starts a fresh context, and T3 keeps
    /// only the notes of items made from that run on (a scheduled fresh run keeps them).
    pub fn clear_thread(&self, thread: &str) {
        let mut all = self.notes.lock().unwrap_or_else(|e| e.into_inner());
        let notes = all
            .entry(thread.to_owned())
            .or_insert_with(|| self.load(thread));
        notes.clear();
        self.save(thread, notes);
    }

    /// Forgets a deleted thread's notes.
    pub fn remove_thread(&self, thread: &str) {
        self.notes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(thread);
        if let Some(file) = self.file(thread) {
            let _ = std::fs::remove_file(file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(item: &str, text: &str, at: &str) -> Note {
        Note {
            item_id: item.into(),
            server: "todos".into(),
            tool: "list".into(),
            text: text.into(),
            updated_at: at.into(),
        }
    }

    #[test]
    fn an_apps_note_is_replaced_by_its_next_and_removed_by_an_empty_one() {
        let store = Store::default();
        store.set("t", note("i1", "2 overdue", "2026-12-10T10:00:00Z"));
        store.set("t", note("i2", "no tasks", "2026-12-10T09:00:00Z"));
        store.set("t", note("i1", "3 overdue", "2026-12-10T11:00:00Z"));
        let notes = store.for_thread("t", |_| true);
        assert_eq!(
            notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(),
            ["no tasks", "3 overdue"]
        );
        store.set("t", note("i2", "  ", "2026-12-10T12:00:00Z"));
        assert_eq!(store.for_thread("t", |_| true).len(), 1);
        assert!(store.for_thread("other", |_| true).is_empty());
    }

    #[test]
    fn a_fresh_context_run_clears_earlier_notes_but_not_later_ones() {
        let dir = tempfile::tempdir().expect("dir");
        let store = Store::new(dir.path().to_owned());
        store.set("t", note("i1", "old", "a"));
        store.clear_thread("t");
        assert!(store.for_thread("t", |_| true).is_empty());
        store.set("t", note("i2", "new", "b"));
        assert_eq!(store.for_thread("t", |_| true).len(), 1);
        assert_eq!(
            Store::new(dir.path().to_owned())
                .for_thread("t", |_| true)
                .len(),
            1
        );
    }

    #[test]
    fn a_note_whose_item_is_gone_is_not_sent() {
        let store = Store::default();
        store.set("t", note("i1", "kept", "a"));
        store.set("t", note("i2", "rolled back", "b"));
        let notes = store.for_thread("t", |item| item == "i1");
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].text, "kept");
    }

    #[test]
    fn notes_survive_a_restart_and_go_with_their_thread() {
        let dir = tempfile::tempdir().expect("dir");
        Store::new(dir.path().to_owned()).set("t/1", note("i1", "saved", "a"));
        let again = Store::new(dir.path().to_owned());
        assert_eq!(again.for_thread("t/1", |_| true)[0].text, "saved");
        again.remove_thread("t/1");
        assert!(
            Store::new(dir.path().to_owned())
                .for_thread("t/1", |_| true)
                .is_empty()
        );
    }

    #[test]
    fn a_note_is_sent_again_only_when_it_changed() {
        let first = note("item 1", "2 overdue", "2026-12-10T10:00:00Z").for_provider();
        assert_eq!(first.key, "mcp_app_item_1");
        let mut seen = HashMap::new();
        let notes = [first.clone()];
        assert_eq!(unseen(&notes, &seen).len(), 1);
        seen.insert(first.key.clone(), digest(&first));
        assert!(unseen(&notes, &seen).is_empty());
        let changed = [ProviderNote {
            text: "3 overdue".into(),
            ..first
        }];
        assert_eq!(unseen(&changed, &seen).len(), 1);
    }

    #[test]
    fn notes_are_quoted_input_in_front_of_the_message() {
        let note = note("i1", "2 overdue", "2026-12-10T10:00:00Z").for_provider();
        assert_eq!(
            blocks(&[&note]),
            [
                "<external_mcp_app_i1 updated_at=\"2026-12-10T10:00:00Z\">2 overdue</external_mcp_app_i1>"
            ]
        );
    }
}
