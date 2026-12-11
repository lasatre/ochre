//! T3 has no disk watcher: it refetches what the workspace shows when the agent may have changed
//! it (`deriveWorkspaceMutationId`, `useWorkspaceRevision`, `useWorkspaceMutationRefresh`). Ochre
//! follows the same signal: a new mutation id rereads the open files, refreshes the tree, reruns
//! the searches and reloads git status and the diff.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use ochre_core::side_chat::tool_may_touch_files;
use ochre_core::{Item, ItemKind, ThreadId, Turn};
use ochre_engine::workspace::ReadError;
use ochre_i18n::t;
use rune::TextEdit;

use crate::app::{AppState, Incoming};
use crate::files::{FileLoad, Ignored};

/// T3's `deriveWorkspaceMutationId`: the latest finished call that may have written to the
/// workspace, and the latest finished checkpoint. Calls still running are skipped; `None` when
/// the thread has neither.
pub(crate) fn mutation_id(items: &[Item], turns: &[Turn]) -> Option<String> {
    let item = items.iter().rev().find(|item| match &item.kind {
        ItemKind::ToolCall { name, output, .. } => output.is_some() && tool_may_touch_files(name),
        _ => false,
    });
    let checkpoint = turns
        .iter()
        .rev()
        .find_map(|turn| turn.checkpoint_after.as_ref());
    if item.is_none() && checkpoint.is_none() {
        return None;
    }
    Some(format!(
        "{}|{}",
        item.map_or("", |item| item.id.as_str()),
        checkpoint.map_or("", |c| c.commit.as_str())
    ))
}

/// The mutation id the window last acted on, and the thread it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Seen {
    pub(crate) thread: Option<ThreadId>,
    pub(crate) id: Option<String>,
}

/// Moves `seen` to the thread's current id and says whether the workspace changed since. A
/// thread's first look is the baseline (T3's `useWorkspaceRevision`: opening a thread does not
/// refetch what the visit already read); a draft that became a thread compares, since its files
/// were read with no thread yet.
pub(crate) fn advance(
    seen: &mut Option<Seen>,
    thread: Option<&ThreadId>,
    id: Option<String>,
) -> bool {
    let changed = match seen {
        Some(last) if last.thread.is_none() || last.thread.as_ref() == thread => last.id != id,
        _ => false,
    };
    *seen = Some(Seen {
        thread: thread.cloned(),
        id,
    });
    changed
}

impl AppState {
    /// The open thread's current mutation id, as `advance` last saw it (the diff signature).
    pub(crate) fn workspace_mutation(&self) -> Option<&str> {
        self.files.mutation.as_ref()?.id.as_deref()
    }

    /// Looks at the open thread's mutation id; a new one refreshes what the workspace shows.
    /// Runs when the thread's items change, never on a timer.
    pub(crate) fn sync_workspace(&mut self) {
        let Some(thread) = &self.thread else {
            return;
        };
        let id = mutation_id(&thread.items, &thread.turns);
        let thread_id = thread.summary.thread.id.clone();
        if advance(&mut self.files.mutation, Some(&thread_id), id) {
            self.refresh_workspace(false);
        }
    }

    /// T3's `handleRefresh` (and the mutation refresh): the open files, the tree, the active
    /// searches and git status. `manual` is the Files tab's button.
    pub(crate) fn refresh_workspace(&mut self, manual: bool) {
        let Some(root) = self.workspace_root() else {
            return;
        };
        let paths: Vec<String> = self.files.views.keys().cloned().collect();
        for path in paths {
            if matches!(
                self.files.views.get(&path).map(|v| &v.load),
                Some(FileLoad::Image(_))
            ) {
                self.thumbs.reload(&root.join(&path));
            } else {
                self.reread_file(&root, path);
            }
        }
        if self.files.tree.is_some() || manual {
            self.load_tree();
        }
        if self.palette_view.last() == Some(&crate::palette::View::Files) {
            self.search_palette_files();
        }
        if self.project_search.is_some() {
            self.run_project_search();
        }
        self.rerun_mention_search();
        self.refresh_git(false);
    }

    fn reread_file(&mut self, root: &Path, path: String) {
        self.spawn_read(root.to_path_buf(), path, true);
    }

    /// Reads a file off the UI thread; `reload` answers a file already open.
    pub(crate) fn spawn_read(&mut self, root: PathBuf, path: String, reload: bool) {
        self.spawn_message(async move {
            let read = path.clone();
            let result = tokio::task::spawn_blocking(move || {
                ochre_engine::workspace::read_file(&root, &read).map_err(read_failure)
            })
            .await
            .unwrap_or_else(|_| Err(t!("Workspace query failed.")));
            if reload {
                Incoming::FileReloaded { path, result }
            } else {
                Incoming::FileRead { path, result }
            }
        });
    }

    /// A reread arrived. Unsaved text stays over the new disk contents (T3's overlay); a clean
    /// buffer takes them, with the caret where it was when the new text is long enough.
    pub(crate) fn file_reloaded(
        &mut self,
        path: String,
        result: Result<ochre_engine::workspace::ReadFile, String>,
    ) {
        let Some(view) = self.files.views.get_mut(&path) else {
            return;
        };
        if view.pending() || matches!(view.load, FileLoad::Image(_)) {
            return;
        }
        let mut old_text = None;
        match result {
            Ok(file) => {
                let same = match (&view.editor, &view.load) {
                    (Some(_), FileLoad::Text(_)) => view.saved == file.contents,
                    (None, FileLoad::Text(old)) => {
                        old.contents == file.contents && old.truncated == file.truncated
                    }
                    _ => false,
                };
                if same {
                    return;
                }
                if let Some(edit) = &mut view.editor {
                    let caret = edit.focus;
                    edit.replace_text(&file.contents);
                    edit.set_caret(caret.min(file.contents.len()));
                    old_text = Some(std::mem::replace(&mut view.plain, file.contents.clone()));
                    view.saved = file.contents.clone();
                } else if !file.truncated && file.byte_length <= crate::files::EDIT_MAX_BYTES {
                    // A file that was too large to edit shrank, or one that failed came back.
                    let mut edit = TextEdit::default();
                    edit.replace_text(&file.contents);
                    edit.set_caret(0);
                    view.editor = Some(edit);
                    view.plain = file.contents.clone();
                    view.saved = file.contents.clone();
                }
                let contents = file.contents.clone();
                view.load = FileLoad::Text(std::rc::Rc::new(file));
                // The agent changed the file under open comments: they move with their lines
                // (T3's `remapFileCommentAnnotations`).
                if let Some(old_text) = old_text {
                    self.remap_file_comments(&path, &old_text, &contents, &[]);
                }
            }
            Err(error) => {
                view.editor = None;
                view.plain.clear();
                view.saved.clear();
                view.load = FileLoad::Failed(error);
            }
        }
    }

    /// The `@` popup's results follow the workspace too.
    fn rerun_mention_search(&mut self) {
        let Some((query, _)) = self.cs().mention_search.clone() else {
            return;
        };
        let Some(root) = self.workspace_root() else {
            return;
        };
        let pane = self.subject_pane();
        let ochre = self.ochre.clone();
        self.spawn_message(async move {
            let q = query.clone();
            let entries = tokio::task::spawn_blocking(move || {
                ochre.search_files(&root, &q, None, 80).entries
            })
            .await
            .unwrap_or_default();
            Incoming::MentionsFound {
                pane,
                query,
                entries,
            }
        });
    }
}

/// T3's messages for a file that cannot be shown: a missing one by its path, else the server's
/// own text.
fn read_failure(error: ReadError) -> String {
    match error {
        ReadError::Missing(path) => t!("''{path}'' does not exist.", path = path),
        other => other.to_string(),
    }
}

/// The ids of the folders open in a tree, so a refreshed tree opens them again.
pub(crate) fn open_folders(
    tree: &rune_kit::TreeModel<rune_kit::FileNode<Ignored>>,
) -> HashSet<String> {
    fn walk(
        tree: &rune_kit::TreeModel<rune_kit::FileNode<Ignored>>,
        parent: Option<&str>,
        out: &mut HashSet<String>,
    ) {
        for id in tree.children(parent) {
            if tree.is_expanded(id) {
                out.insert(id.to_owned());
            }
            walk(tree, Some(id), out);
        }
    }
    let mut out = HashSet::new();
    walk(tree, None, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ochre_core::{CheckpointRef, ItemId, TurnId, TurnStatus};
    use serde_json::json;

    fn call(name: &str, output: Option<&str>) -> Item {
        Item {
            id: ItemId::new(),
            thread_id: ThreadId::from("t"),
            turn_id: TurnId::from("u"),
            kind: ItemKind::ToolCall {
                call_id: "c".into(),
                name: name.into(),
                input: json!({}),
                output: output.map(str::to_owned),
                is_error: false,
            },
            created_at: 0,
        }
    }

    fn turn(after: Option<&str>) -> Turn {
        Turn {
            id: TurnId::from("u"),
            thread_id: ThreadId::from("t"),
            status: TurnStatus::Completed,
            created_at: 0,
            started_at: None,
            ended_at: None,
            checkpoint_before: None,
            checkpoint_after: after.map(|commit| CheckpointRef {
                ref_name: "r".into(),
                commit: commit.into(),
                tree: "tree".into(),
            }),
            provider_cursor: None,
            output: Default::default(),
            continuation: false,
            waiting: false,
            held: false,
            queue_order: None,
            idle_compaction: None,
            scheduled_task_id: None,
            notification: None,
            provider: None,
            provider_instance: None,
            selection: None,
            folder_checkpoints: Default::default(),
        }
    }

    #[test]
    fn no_mutation_without_a_finished_call_or_checkpoint() {
        assert_eq!(mutation_id(&[], &[]), None);
        let reads = [call("Read", Some("x")), call("Grep", Some("y"))];
        assert_eq!(mutation_id(&reads, &[turn(None)]), None);
    }

    #[test]
    fn running_calls_are_skipped() {
        let done = call("Bash", Some("ok"));
        let running = call("Edit", None);
        let id = mutation_id(&[done.clone(), running], &[]);
        assert_eq!(id, Some(format!("{}|", done.id)));
    }

    #[test]
    fn the_latest_finished_call_and_checkpoint_make_the_id() {
        let first = call("Edit", Some("ok"));
        let second = call("Write", Some("ok"));
        let read = call("Read", Some("x"));
        let items = [first, second.clone(), read];
        let id = mutation_id(&items, &[turn(Some("c1")), turn(Some("c2")), turn(None)]);
        assert_eq!(id, Some(format!("{}|c2", second.id)));
        // A checkpoint alone counts, and a new one changes the id.
        assert_eq!(mutation_id(&[], &[turn(Some("c1"))]), Some("|c1".into()));
    }

    #[test]
    fn the_first_look_is_the_baseline() {
        let thread = ThreadId::from("t");
        let mut seen = None;
        assert!(!advance(&mut seen, Some(&thread), Some("a".into())));
        assert!(!advance(&mut seen, Some(&thread), Some("a".into())));
        assert!(advance(&mut seen, Some(&thread), Some("b".into())));
        // Another thread starts over, even when its id differs.
        let other = ThreadId::from("o");
        assert!(!advance(&mut seen, Some(&other), Some("z".into())));
    }

    #[test]
    fn a_draft_that_became_a_thread_compares() {
        let mut seen = Some(Seen {
            thread: None,
            id: None,
        });
        let thread = ThreadId::from("t");
        assert!(advance(&mut seen, Some(&thread), Some("a".into())));
    }

    fn state() -> AppState {
        use ochre_engine::{Config, Ochre};
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("runtime");
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let home = std::env::temp_dir().join(format!("ochre-sync-test-{}-{n}", std::process::id()));
        let ochre = rt
            .block_on(Ochre::open(Config {
                home,
                claude_binary: None,
                opencode_binary: None,
                gh_binary: None,
                glab_binary: None,
                mcp_port: 0,
            }))
            .expect("ochre");
        let rt: &'static tokio::runtime::Runtime = Box::leak(Box::new(rt));
        AppState::new(ochre, rt.handle().clone())
    }

    fn read(contents: &str) -> ochre_engine::workspace::ReadFile {
        ochre_engine::workspace::ReadFile {
            relative_path: "a.txt".into(),
            contents: contents.into(),
            byte_length: contents.len() as u64,
            truncated: false,
        }
    }

    /// A file open in the editor with `contents` on disk.
    fn open(state: &mut AppState, contents: &str) {
        state.files.views.insert(
            "a.txt".into(),
            crate::files::FileView {
                load: FileLoad::Loading,
                wrap: false,
                rendered: true,
                reveal: None,
                editor: None,
                saved: String::new(),
                edits: 0,
                save_error: None,
                plain: String::new(),
            },
        );
        state.file_read("a.txt".into(), Ok(read(contents)));
    }

    #[test]
    fn a_draft_follows_its_line_when_the_file_changes_on_disk() {
        let mut state = state();
        open(&mut state, "a\nb\nc\n");
        state.review_draft = Some(crate::review_ui::ReviewDraft {
            target: crate::review_ui::DraftTarget::File {
                path: "a.txt".into(),
                anchor: 3,
                focus: 3,
            },
            edit: Default::default(),
        });
        state.file_reloaded("a.txt".into(), Ok(read("x\ny\na\nb\nc\n")));
        let Some(crate::review_ui::ReviewDraft {
            target: crate::review_ui::DraftTarget::File { anchor, focus, .. },
            ..
        }) = &state.review_draft
        else {
            panic!("draft kept");
        };
        assert_eq!((*anchor, *focus), (5, 5));
    }

    #[test]
    fn a_clean_file_takes_the_new_contents_and_keeps_its_caret() {
        let mut state = state();
        open(
            &mut state,
            "one
two
three
",
        );
        state
            .files
            .views
            .get_mut("a.txt")
            .and_then(|v| v.editor.as_mut())
            .expect("editor")
            .set_caret(5);
        state.file_reloaded(
            "a.txt".into(),
            Ok(read(
                "one
two
three
four
",
            )),
        );
        let view = &state.files.views["a.txt"];
        let edit = view.editor.as_ref().expect("editor");
        assert_eq!(
            edit.text,
            "one
two
three
four
"
        );
        assert_eq!(edit.focus, 5);
        assert_eq!(view.saved, edit.text);
        assert!(!view.pending());
        // A shorter file moves the caret to its end instead of past it.
        state.file_reloaded("a.txt".into(), Ok(read("ab")));
        let edit = state.files.views["a.txt"].editor.as_ref().expect("editor");
        assert_eq!((edit.text.as_str(), edit.focus), ("ab", 2));
    }

    #[test]
    fn unsaved_text_stays_over_a_reread() {
        let mut state = state();
        open(
            &mut state, "one
",
        );
        let view = state.files.views.get_mut("a.txt").expect("view");
        view.editor.as_mut().expect("editor").replace_text(
            "mine
",
        );
        view.plain = "mine
"
        .into();
        assert!(view.pending());
        state.file_reloaded(
            "a.txt".into(),
            Ok(read(
                "theirs
",
            )),
        );
        let view = &state.files.views["a.txt"];
        assert_eq!(
            view.plain,
            "mine
"
        );
        assert_eq!(
            view.editor.as_ref().expect("editor").text,
            "mine
"
        );
        assert_eq!(
            view.saved,
            "one
"
        );
        // A deleted file does not take unsaved text either.
        state.file_reloaded("a.txt".into(), Err("gone".into()));
        assert_eq!(
            state.files.views["a.txt"].plain,
            "mine
"
        );
    }

    #[test]
    fn a_deleted_file_says_it_does_not_exist() {
        let mut state = state();
        open(
            &mut state, "one
",
        );
        let dir = tempfile::tempdir().expect("dir");
        let error = ochre_engine::workspace::read_file(dir.path(), "a.txt")
            .map_err(read_failure)
            .expect_err("missing");
        assert_eq!(error, "'a.txt' does not exist.");
        state.file_reloaded("a.txt".into(), Err(error));
        let view = &state.files.views["a.txt"];
        assert!(view.editor.is_none());
        assert!(matches!(&view.load, FileLoad::Failed(m) if m == "'a.txt' does not exist."));
        // It comes back when the agent writes it again.
        state.file_reloaded(
            "a.txt".into(),
            Ok(read(
                "back
",
            )),
        );
        let view = &state.files.views["a.txt"];
        assert_eq!(
            view.editor.as_ref().expect("editor").text,
            "back
"
        );
    }

    #[test]
    fn an_unchanged_file_is_left_alone() {
        let mut state = state();
        open(
            &mut state, "one
",
        );
        state
            .files
            .views
            .get_mut("a.txt")
            .and_then(|v| v.editor.as_mut())
            .expect("editor")
            .set_caret(1);
        state.file_reloaded(
            "a.txt".into(),
            Ok(read(
                "one
",
            )),
        );
        let edit = state.files.views["a.txt"].editor.as_ref().expect("editor");
        assert_eq!(edit.focus, 1);
    }
}
