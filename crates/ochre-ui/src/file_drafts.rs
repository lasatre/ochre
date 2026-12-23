//! What a person typed in an open file and is not on disk yet (T3's `fileSaveSessions.ts` and
//! the unsaved overlay of `projectFilesQueryState.ts`). A draft lives outside the open tab, so
//! closing the tab or picking another thread neither loses the text nor stops its save. A save
//! names the texts it may replace; when the file holds another one, somebody else wrote it, and
//! the person chooses.

use ochre_i18n::t;
use ochre_wire::workspace::{Root, revision};
use rune::{El, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::{AppState, Incoming};
use crate::files::{FileLoad, FileView, Tab};
use ochre_wire::source_control::Cta;

/// T3's autosave debounce (`fileSaveSessions.ts`).
const SAVE_AFTER: std::time::Duration = std::time::Duration::from_millis(500);

pub(crate) struct FileDraft {
    id: u64,
    root: Root,
    path: String,
    pub(crate) text: String,
    /// The number of the last edit: only its timer saves.
    edit: u64,
    /// Revisions of the texts a save may replace: what the person saw before the edit, and what
    /// a save that got no answer may have left. `None` is the person's decision to replace
    /// anything.
    replaces: Option<Vec<String>>,
    /// The file has another text on disk, so only a save the person decided on goes out.
    pub(crate) changed_on_disk: bool,
    /// The text of the save that has no answer yet.
    sending: Option<String>,
    /// The debounce ran out during that save.
    due: bool,
    /// The last save got no answer.
    unanswered: bool,
    pub(crate) error: Option<String>,
}

impl FileDraft {
    /// The person decided to save over the file, and the save has no answer yet.
    fn overwriting(&self) -> bool {
        self.replaces.is_none()
    }
}

#[derive(Default)]
pub(crate) struct FileDrafts {
    list: Vec<FileDraft>,
    /// Numbers drafts and edits.
    next: u64,
}

impl FileDrafts {
    fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn at(&self, root: &Root, path: &str) -> Option<usize> {
        self.list
            .iter()
            .position(|d| d.path == path && d.root == *root)
    }
}

/// Why a save did not land.
pub(crate) enum SaveFailure {
    ChangedOnDisk,
    /// It may have landed without an answer.
    Unanswered(String),
    Failed(String),
}

impl From<ochre_client::ClientError> for SaveFailure {
    fn from(error: ochre_client::ClientError) -> Self {
        use ochre_client::ClientError;
        match &error {
            ClientError::Wire(e) if e.code == ochre_wire::workspace::CHANGED => Self::ChangedOnDisk,
            ClientError::Wire(_) => Self::Failed(error.message()),
            ClientError::Closed | ClientError::Timeout | ClientError::Decode(_) => {
                Self::Unanswered(error.message())
            }
        }
    }
}

impl AppState {
    /// The workspace the open files are in (`root_ref` follows the composer being handled).
    pub(crate) fn files_root(&self) -> Root {
        Root::thread(self.selected.clone(), self.draft_project.clone())
    }

    pub(crate) fn file_draft(&self, path: &str) -> Option<&FileDraft> {
        let at = self.file_drafts.at(&self.files_root(), path)?;
        self.file_drafts.list.get(at)
    }

    /// An edit: save once typing rests.
    pub(crate) fn file_edited(&mut self, path: &str) {
        let root = self.files_root();
        let Some(view) = self.files.views.get(path) else {
            return;
        };
        let edit = self.file_drafts.number();
        let at = self.file_drafts.at(&root, path);
        if let Some(at) = at {
            let draft = &mut self.file_drafts.list[at];
            draft.text.clone_from(&view.plain);
            draft.edit = edit;
            // Taken back before anything was sent: nothing to save. The rereads this draft held
            // off are made up for.
            let untouched = draft.sending.is_none()
                && !draft.changed_on_disk
                && draft.replaces.as_ref().is_some_and(|r| r.len() == 1);
            if untouched && draft.text == view.saved {
                self.file_drafts.list.remove(at);
                self.spawn_read(path.to_owned(), true);
                return;
            }
        } else if view.pending() {
            self.file_drafts.list.push(FileDraft {
                id: edit,
                root,
                path: path.to_owned(),
                text: view.plain.clone(),
                edit,
                replaces: Some(vec![revision(&view.saved)]),
                changed_on_disk: false,
                sending: None,
                due: false,
                unanswered: false,
                error: None,
            });
        } else {
            return;
        }
        self.spawn_message(async move {
            crate::sleep::sleep(SAVE_AFTER).await;
            Incoming::SaveDue { edit }
        });
    }

    /// Sends again what a dropped connection kept from the host.
    pub(crate) fn retry_file_drafts(&mut self) {
        for at in 0..self.file_drafts.list.len() {
            let draft = &self.file_drafts.list[at];
            if draft.unanswered {
                self.save_file_draft(at);
            }
        }
    }

    pub(crate) fn save_due(&mut self, edit: u64) {
        if let Some(at) = self.file_drafts.list.iter().position(|d| d.edit == edit) {
            self.save_file_draft(at);
        }
    }

    /// One save at a time per file, so each is made from what the one before it left.
    fn save_file_draft(&mut self, at: usize) {
        let draft = &mut self.file_drafts.list[at];
        if draft.changed_on_disk && !draft.overwriting() {
            return;
        }
        if draft.sending.is_some() {
            draft.due = true;
            return;
        }
        draft.sending = Some(draft.text.clone());
        let id = draft.id;
        let params = ochre_wire::workspace::WriteParams {
            root: draft.root.clone(),
            path: draft.path.clone(),
            contents: draft.text.clone(),
            replaces: draft.replaces.clone(),
        };
        let client = self.client.clone();
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::WorkspaceWrite>(params)
                .await
                .map(|_| ())
                .map_err(SaveFailure::from);
            Incoming::FileSaved { id, result }
        });
    }

    pub(crate) fn file_saved(&mut self, id: u64, result: Result<(), SaveFailure>) {
        let Some(at) = self.file_drafts.list.iter().position(|d| d.id == id) else {
            return;
        };
        let files_root = self.files_root();
        let draft = &mut self.file_drafts.list[at];
        let Some(sent) = draft.sending.take() else {
            return;
        };
        let due = std::mem::take(&mut draft.due);
        draft.unanswered = matches!(result, Err(SaveFailure::Unanswered(_)));
        match result {
            Ok(()) => {
                if draft.root == files_root
                    && let Some(view) = self.files.views.get_mut(&draft.path)
                {
                    view.saved.clone_from(&sent);
                    view.saves += 1;
                }
                if draft.text == sent {
                    self.file_drafts.list.remove(at);
                    return;
                }
                // The newer text replaces what this save left on disk.
                draft.replaces = Some(vec![revision(&sent)]);
                draft.changed_on_disk = false;
                draft.error = None;
            }
            Err(failure) => {
                let decided = draft.overwriting();
                let changed = matches!(failure, SaveFailure::ChangedOnDisk);
                draft.error = match &failure {
                    SaveFailure::ChangedOnDisk => None,
                    SaveFailure::Unanswered(e) | SaveFailure::Failed(e) => Some(e.clone()),
                };
                if decided {
                    // The decision covers one save, so the question is open again.
                    draft.replaces = Some(Vec::new());
                } else if changed {
                    draft.changed_on_disk = true;
                } else if matches!(failure, SaveFailure::Unanswered(_))
                    && let Some(replaces) = &mut draft.replaces
                {
                    // It must not look like somebody else's change.
                    replaces.push(revision(&sent));
                }
                self.report_failed_save(at, changed);
            }
        }
        if due {
            self.save_file_draft(at);
        }
    }

    /// The open file says itself that a save failed, and asks which text to keep. A file that is
    /// out of sight cannot, so a toast does.
    fn report_failed_save(&mut self, at: usize, changed: bool) {
        let draft = &self.file_drafts.list[at];
        let in_sight = draft.root == self.files_root()
            && !self.files.hidden
            && self
                .active_tab()
                .is_some_and(|tab| matches!(tab, Tab::File(path) if *path == draft.path));
        if in_sight {
            return;
        }
        let reason = if changed {
            t!(
                "{path} changed on disk while you were editing. Open it again to choose which version to keep.",
                path = draft.path.clone()
            )
        } else {
            draft.error.clone().unwrap_or_default()
        };
        self.toast(t!("Could not save file"), Some(reason), true, Cta::None);
    }

    /// The person decided that their text wins, whatever the file holds by now.
    pub(crate) fn save_over_changed_file(&mut self, path: &str) {
        let Some(at) = self.file_drafts.at(&self.files_root(), path) else {
            return;
        };
        self.file_drafts.list[at].replaces = None;
        self.save_file_draft(at);
    }

    /// The person takes the text on disk, and their own is dropped.
    pub(crate) fn drop_file_draft(&mut self, path: &str) {
        let Some(at) = self.file_drafts.at(&self.files_root(), path) else {
            return;
        };
        self.file_drafts.list.remove(at);
        let Some(view) = self.files.views.get_mut(path) else {
            return;
        };
        let (typed, disk) = (view.plain.clone(), view.saved.clone());
        view.show(disk.clone());
        self.remap_file_comments(path, &typed, &disk, &[]);
        self.spawn_read(path.to_owned(), true);
    }

    /// Puts an unsaved draft over what a file just opened holds on disk, or over the reason it
    /// cannot be read.
    pub(crate) fn recover_file_draft(&mut self, path: &str) {
        let Some(at) = self.file_drafts.at(&self.files_root(), path) else {
            return;
        };
        let draft = &self.file_drafts.list[at];
        let Some(view) = self.files.views.get_mut(path) else {
            return;
        };
        if draft.sending.is_none() && view.editor.is_some() && draft.text == view.saved {
            self.file_drafts.list.remove(at);
            return;
        }
        view.load = FileLoad::Text(std::rc::Rc::new(ochre_wire::ReadFile {
            relative_path: path.to_owned(),
            contents: draft.text.clone(),
            byte_length: draft.text.len() as u64,
            truncated: false,
        }));
        view.show(draft.text.clone());
        // One whose save failed gets another try.
        self.save_file_draft(at);
    }

    /// A project's draft became a thread and its open files stay: their unsaved text goes along.
    pub(crate) fn move_file_drafts(&mut self, from: &Root) {
        let to = self.files_root();
        for draft in &mut self.file_drafts.list {
            if draft.root == *from && self.files.views.contains_key(&draft.path) {
                draft.root = to.clone();
            }
        }
    }
}

impl FileView {
    /// Puts `text` in the editor, with the caret where it was when the text is long enough.
    pub(crate) fn show(&mut self, text: String) {
        let edit = self.editor.get_or_insert_with(|| {
            let mut edit = rune::TextEdit::default();
            edit.set_caret(0);
            edit
        });
        let caret = edit.focus.min(text.len());
        edit.replace_text(&text);
        edit.set_caret(caret);
        self.plain = text;
    }
}

/// T3's question over a file that somebody else changed while the person was typing.
pub(crate) fn changed_notice(draft: &FileDraft, kit: &Kit) -> El {
    let overwriting = draft.overwriting();
    let (save, load) = (draft.path.clone(), draft.path.clone());
    row()
        .key("file-changed")
        .role("status")
        .w_full()
        .flex_wrap()
        .center_y()
        .gap(8.0)
        .px(12.0)
        .py(6.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(
            text(t!(
                "The file changed on disk while you were editing. Saving replaces that change."
            ))
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .wrap()
            .grow(1.0)
            .shrink()
            .min_w(192.0),
        )
        .child(
            Button::new(t!("Save"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(overwriting)
                .on_press(move |state: &mut AppState| state.save_over_changed_file(&save))
                .build(kit)
                .key("file-changed-save"),
        )
        .child(
            Button::new(t!("Load the file and drop my changes"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(overwriting)
                .on_press(move |state: &mut AppState| state.drop_file_draft(&load))
                .build(kit)
                .key("file-changed-load"),
        )
}

#[cfg(test)]
mod tests {
    use crate::app::AppState;
    use std::path::PathBuf;
    use std::time::Duration;

    struct Editing {
        state: AppState,
        root: PathBuf,
    }

    impl Editing {
        /// `a.txt` with `contents`, open in the editor of a project's draft.
        fn new(contents: &str) -> Self {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("runtime");
            let root = crate::test_home::new("edited");
            std::fs::write(root.join("a.txt"), contents).expect("write");
            let (ochre, project) = rt.block_on(async {
                let ochre = ochre_engine::Ochre::open(ochre_engine::Config {
                    home: crate::test_home::new("drafts"),
                    claude_binary: Some("no-such-claude".into()),
                    opencode_binary: Some("no-such-opencode".into()),
                    gh_binary: None,
                    glab_binary: None,
                    mcp_port: 0,
                })
                .await
                .expect("ochre");
                let project = ochre
                    .create_project("p", &root.to_string_lossy())
                    .await
                    .expect("project");
                (ochre, project)
            });
            let rt = crate::test_home::keep(rt);
            let mut state = AppState::over_engine(ochre, rt.clone());
            state.draft_project = Some(project);
            state.refresh();
            let mut editing = Self { state, root };
            editing.state.open_file("a.txt", None);
            editing.until(|e| e.state.files.views["a.txt"].editor.is_some());
            editing
        }

        fn poll(&mut self) {
            std::thread::sleep(Duration::from_millis(10));
            let _ = self.state.poll(1.0, &mut rune::Tx::default());
        }

        fn until(&mut self, done: impl Fn(&Self) -> bool) {
            for _ in 0..1500 {
                if done(self) {
                    return;
                }
                self.poll();
            }
            panic!("never happened");
        }

        /// Long enough for the debounce and a save to be over.
        fn rest(&mut self) {
            for _ in 0..90 {
                self.poll();
            }
        }

        fn typed(&mut self, text: &str) {
            let view = self.state.files.views.get_mut("a.txt").expect("view");
            view.editor.as_mut().expect("editor").replace_text(text);
            self.state.file_text_changed("a.txt");
        }

        fn disk(&self) -> String {
            std::fs::read_to_string(self.root.join("a.txt")).expect("read")
        }

        fn agent(&self, text: &str) {
            std::fs::write(self.root.join("a.txt"), text).expect("write");
        }

        fn shown(&self) -> &str {
            &self.state.files.views["a.txt"].plain
        }
    }

    #[test]
    fn autosave_never_replaces_an_agents_change() {
        let mut e = Editing::new("read\r\n");
        e.typed("read, mine\r\n");
        e.until(|e| e.disk() == "read, mine\r\n");
        e.agent("from an agent\r\n");
        e.typed("read, mine, more\r\n");
        e.rest();
        assert_eq!(e.disk(), "from an agent\r\n");
        assert_eq!(e.shown(), "read, mine, more\r\n");
    }

    /// One save at a time, and each is made from what the one before it left.
    #[test]
    fn quick_saves_follow_each_other() {
        let mut e = Editing::new("0");
        for n in 1..=5 {
            e.typed(&"x".repeat(n));
            // The debounce is over at once, also while the save before is under way.
            let edit = e.state.file_drafts.next;
            e.state.save_due(edit);
        }
        e.until(|e| e.state.file_drafts.list.is_empty());
        assert_eq!(e.disk(), "xxxxx");
        assert!(!e.state.files.views["a.txt"].pending());
        assert!(e.state.toasts.is_empty());
        // Taking an edit back during its save puts the old text back on disk.
        e.typed("later");
        e.state.save_due(e.state.file_drafts.next);
        e.typed("xxxxx");
        e.until(|e| e.state.file_drafts.list.is_empty());
        assert_eq!(e.disk(), "xxxxx");
        // Taken back before any save: nothing to do.
        e.typed("y");
        e.typed("xxxxx");
        assert!(e.state.file_drafts.list.is_empty());
    }

    #[test]
    fn the_person_chooses_between_their_text_and_the_agents() {
        let mut e = Editing::new("read");
        let conflict = |e: &mut Editing, agent: &str, mine: &str| {
            e.agent(agent);
            e.typed(mine);
            e.until(|e| {
                e.state
                    .file_draft("a.txt")
                    .is_some_and(|d| d.changed_on_disk)
            });
            e.typed(&format!("{mine}, still"));
            e.rest();
            assert_eq!(e.disk(), agent);
            assert_eq!(e.shown(), format!("{mine}, still"));
            // In sight, the file asks itself.
            assert!(e.state.toasts.is_empty());
        };
        conflict(&mut e, "agent 1", "mine 1");
        // The decision covers one save. When that fails, the next must not remove a later change.
        e.state.save_over_changed_file("a.txt");
        let id = e.state.file_drafts.list[0].id;
        e.state
            .file_saved(id, Err(super::SaveFailure::Failed("no".into())));
        e.rest();
        e.agent("agent 2");
        e.typed("mine 2");
        e.rest();
        assert_eq!(e.disk(), "agent 2");
        assert!(e.state.file_draft("a.txt").expect("draft").changed_on_disk);
        e.state.save_over_changed_file("a.txt");
        e.until(|e| e.state.file_drafts.list.is_empty());
        assert_eq!(e.disk(), "mine 2");

        conflict(&mut e, "agent 3", "mine 3");
        e.state.drop_file_draft("a.txt");
        e.until(|e| e.shown() == "agent 3");
        assert_eq!(e.disk(), "agent 3");
        assert!(!e.state.files.views["a.txt"].pending());
        // And the next edit saves again.
        e.typed("agent 3, mine");
        e.until(|e| e.disk() == "agent 3, mine");
    }

    #[test]
    fn a_deleted_file_is_a_change_too_and_the_person_may_bring_it_back() {
        let mut e = Editing::new("read");
        std::fs::remove_file(e.root.join("a.txt")).expect("remove");
        e.typed("mine");
        e.rest();
        assert!(!e.root.join("a.txt").exists());
        assert_eq!(e.shown(), "mine");
        // Closed and opened again, the text is still there, with the question.
        e.state.close_tab(0);
        e.state.open_file("a.txt", None);
        e.until(|e| e.state.files.views["a.txt"].editor.is_some());
        assert_eq!(e.shown(), "mine");
        assert!(e.state.file_draft("a.txt").expect("draft").changed_on_disk);
        e.state.save_over_changed_file("a.txt");
        e.until(|e| e.state.file_drafts.list.is_empty());
        assert_eq!(e.disk(), "mine");

        std::fs::remove_file(e.root.join("a.txt")).expect("remove");
        e.typed("mine again");
        e.rest();
        e.state.drop_file_draft("a.txt");
        e.until(|e| {
            matches!(
                &e.state.files.views["a.txt"].load,
                crate::files::FileLoad::Failed(_)
            )
        });
    }

    #[test]
    fn a_closed_file_still_saves_and_says_when_it_cannot() {
        let mut e = Editing::new("read");
        e.typed("mine");
        e.state.close_tab(0);
        e.until(|e| e.disk() == "mine");
        e.until(|e| e.state.file_drafts.list.is_empty());
        e.state.open_file("a.txt", None);
        e.until(|e| e.state.files.views["a.txt"].editor.is_some());
        e.typed("mine, more");
        e.agent("agent");
        e.state.close_tab(0);
        e.until(|e| !e.state.toasts.is_empty());
        assert_eq!(e.disk(), "agent");
        assert_eq!(
            e.state.toasts[0].description.as_deref(),
            Some(
                "a.txt changed on disk while you were editing. Open it again to choose which version to keep."
            )
        );
        e.state.open_file("a.txt", None);
        e.until(|e| e.state.files.views["a.txt"].editor.is_some());
        assert_eq!(e.shown(), "mine, more");
    }

    /// A save can arrive while its answer is lost. The next is no conflict with it.
    #[test]
    fn a_save_whose_answer_was_lost_is_not_somebody_elses_change() {
        let mut e = Editing::new("read");
        e.typed("arrived");
        e.state.save_due(e.state.file_drafts.next);
        let id = e.state.file_drafts.list[0].id;
        e.state
            .file_saved(id, Err(super::SaveFailure::Unanswered("gone".into())));
        for _ in 0..200 {
            if e.disk() == "arrived" {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        e.typed("arrived, more");
        e.until(|e| e.disk() == "arrived, more");
        e.until(|e| e.state.file_drafts.list.is_empty());
    }

    /// A read that began before a save, answered after it, must not bring the old text back.
    #[test]
    fn a_reread_older_than_a_save_is_read_again() {
        let mut e = Editing::new("read");
        e.typed("mine");
        e.until(|e| e.state.file_drafts.list.is_empty() && e.disk() == "mine");
        let old = ochre_wire::ReadFile {
            relative_path: "a.txt".into(),
            contents: "read".into(),
            byte_length: 4,
            truncated: false,
        };
        let root = e.state.files_root();
        for (root, saves) in [(root, 0), (Default::default(), 1)] {
            let late = crate::app::Incoming::FileReloaded {
                root,
                path: "a.txt".into(),
                saves,
                result: Ok(old.clone()),
            };
            assert!(e.state.sender.send(late).is_ok());
            e.poll();
            assert_eq!(e.shown(), "mine");
        }
    }
}
