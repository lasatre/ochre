//! T3's branch toolbar (`BranchToolbar*.tsx`, `BranchPicker.tsx`, `BranchToolbar.logic.ts`):
//! the draft's workspace and branch strip under the composer, the workspace and branch rows of
//! the thread details card, and the "Search refs..." picker both open.

use crate::broadcast::TextInput;
use crate::motion::Switch;
use ochre_core::{ProjectId, ThreadId};
use ochre_i18n::{jsx, t};
use ochre_wire::git::GitRef;
use ochre_wire::git::sanitize_new_ref_name;
use ochre_wire::multi_repo::ThreadFolder;
use rune::{Color, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use rune_kit::{Kit, Placement, popover};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;

/// T3's `VCS_REF_LIST_LIMIT`: refs shown per page.
pub(crate) const REF_PAGE: usize = 100;

/// Of how many threads left the refs are kept.
const KNOWN_REFS: usize = 30;

/// Whose folder the refs were listed from: a draft's project, or a thread's worktree or folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RefScope {
    pub(crate) project_id: ProjectId,
    pub(crate) thread_id: Option<ThreadId>,
    /// The thread's recorded worktree branch: a rename or switch lists the refs again.
    pub(crate) branch: Option<String>,
    /// A draft's existing worktree, listed instead of the project folder.
    pub(crate) draft_worktree: Option<String>,
    /// The repository picked where the folder holds several; `None` leaves it to the host.
    pub(crate) repository: Option<String>,
}

impl RefScope {
    /// The host's name for this scope.
    pub(crate) fn params(&self) -> ochre_wire::git::RefsParams {
        ochre_wire::git::RefsParams {
            project_id: self.project_id.clone(),
            thread_id: self.thread_id.clone(),
            draft_worktree: self.draft_worktree.clone(),
            repository: self.repository.clone(),
        }
    }
}

pub(crate) enum RefLoad {
    Loading,
    Loaded(Vec<GitRef>),
    /// Not a git repository, or git failed: no branch controls.
    Failed,
}

pub(crate) struct Refs {
    pub(crate) scope: RefScope,
    pub(crate) load: RefLoad,
    pub(crate) place: Place,
}

/// The repositories of the folder the refs were listed for.
#[derive(Clone, Default)]
pub(crate) struct Place {
    /// The one the refs are of.
    pub(crate) repository: Option<String>,
    pub(crate) repositories: Vec<ThreadFolder>,
    /// The folder is no repository itself.
    pub(crate) plain: bool,
    /// The project holds repositories the thread's worktree has none of.
    pub(crate) more: bool,
}

/// Which trigger the picker hangs from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Anchor {
    Strip,
    Card,
}

impl Anchor {
    fn key(self) -> &'static str {
        match self {
            Anchor::Strip => "branch-trigger",
            Anchor::Card => "details-branch",
        }
    }
}

pub(crate) struct BranchPicker {
    pub(crate) anchor: Anchor,
    pub(crate) query: TextEdit,
    pub(crate) active: usize,
    pub(crate) limit: usize,
    /// The repositories are listed instead of the refs.
    pub(crate) repositories: bool,
}

/// One picker row: a ref, or T3's `Create new ref "<name>"`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Item {
    Ref(GitRef),
    Create(String),
    /// T3's "Checkout pull request" row for a typed reference.
    PullRequest(String),
}

/// T3's badge priority: current, worktree, remote, default.
pub(crate) fn badge(r: &GitRef) -> Option<&'static str> {
    if r.current {
        Some("current")
    } else if r.worktree_path.is_some() {
        Some("worktree")
    } else if r.remote {
        Some("remote")
    } else if r.default {
        Some("default")
    } else {
        None
    }
}

/// T3's `shouldIncludeBranchPickerItem` for a ref name.
fn matches(name: &str, query: &str) -> bool {
    let query = ochre_wire::search_fold::fold_search(query.trim());
    if query.is_empty() {
        return true;
    }
    let name = ochre_wire::search_fold::fold_search(name);
    if name.contains(&query) {
        return true;
    }
    let sanitized = sanitize_new_ref_name(&query);
    !sanitized.is_empty() && sanitized != query && name.contains(&sanitized)
}

/// The rows for `query`: matching refs, then a create row when `can_create`, the query is not
/// empty and no ref already has the sanitized name. Also the count of matching refs.
pub(crate) fn items(refs: &[GitRef], query: &str, can_create: bool) -> (Vec<Item>, usize) {
    let mut out: Vec<Item> = refs
        .iter()
        .filter(|r| matches(&r.name, query))
        .cloned()
        .map(Item::Ref)
        .collect();
    let total = out.len();
    let name = sanitize_new_ref_name(query);
    if can_create && !name.is_empty() && !refs.iter().any(|r| r.name == name) {
        out.push(Item::Create(name));
    }
    (out, total)
}

/// T3's `resolveDefaultWorktreeBaseBranch`: the default ref, else the current one.
pub(crate) fn default_base(refs: &[GitRef]) -> Option<&str> {
    refs.iter()
        .find(|r| r.default)
        .or_else(|| refs.iter().find(|r| r.current))
        .map(|r| r.name.as_str())
}

/// T3's `resolveBranchTriggerLabel`.
pub(crate) fn trigger_label(
    branch: Option<&str>,
    selecting_base: bool,
    start_from_origin: bool,
    is_remote: Option<bool>,
) -> String {
    match branch {
        None => t!("Select ref"),
        Some(b) if selecting_base => {
            if start_from_origin && is_remote == Some(false) {
                t!("From {branch} (remote)", branch = b)
            } else {
                t!("From {branch}", branch = b)
            }
        }
        Some(b) => b.to_owned(),
    }
}

/// T3's `resolveLockedWorkspaceLabel` for a started thread: the worktree folder's name, or
/// "Local checkout".
pub(crate) fn locked_workspace_label(worktree_path: Option<&str>) -> String {
    match worktree_path {
        Some(path) => path
            .split(['/', '\\'])
            .rfind(|s| !s.is_empty())
            .unwrap_or(&t!("Worktree"))
            .to_owned(),
        None => t!("Local checkout"),
    }
}

impl AppState {
    /// The refs of the open draft's project or thread, when listed.
    pub(crate) fn listed_refs(&self) -> Option<&[GitRef]> {
        match &self.refs {
            Some(Refs {
                load: RefLoad::Loaded(refs),
                ..
            }) => Some(refs),
            _ => None,
        }
    }

    /// Whether the open folder is a git repository, or stands for the only one inside it
    /// (unknown while loading counts as yes). A No project folder never is, even while its refs
    /// load.
    pub(crate) fn is_git_folder(&self) -> bool {
        self.has_branches()
            && self
                .refs
                .as_ref()
                .is_none_or(|r| !r.place.plain || r.place.repositories.len() < 2)
    }

    /// Whether the folder is a plain one that stands for the only repository inside it.
    pub(crate) fn only_repository(&self) -> bool {
        self.refs
            .as_ref()
            .is_some_and(|r| r.place.plain && r.place.repositories.len() == 1)
    }

    /// Whether the refs are of the folder's own (or only) repository, not of one picked beside it.
    pub(crate) fn lists_own_branch(&self) -> bool {
        self.is_git_folder()
            && self.refs.as_ref().is_some_and(|r| {
                r.place.repositories.first().map(|f| &f.path) == r.place.repository.as_ref()
            })
    }

    /// The repository the branch controls act on, where there is a choice: always named in a
    /// plain folder, and beside a repository of the folder's own only once another is picked.
    pub(crate) fn branch_repository(&self) -> Option<&ThreadFolder> {
        let place = &self.refs.as_ref()?.place;
        let listed = place.repository.as_deref()?;
        if place.repositories.len() < 2 || self.selecting_worktree_base() {
            return None;
        }
        place
            .repositories
            .iter()
            .enumerate()
            .find(|(_, r)| ochre_core::same_path(&r.path, listed))
            .filter(|(index, _)| place.plain || *index > 0)
            .map(|(_, r)| r)
    }

    /// The branch trigger's text: the branch, behind its repository's name where one is picked.
    fn branch_text(&self) -> String {
        let branch = self.branch_label();
        match self.branch_repository() {
            Some(r) => format!("{} \u{b7} {branch}", r.name),
            None => branch,
        }
    }

    /// Points the branch controls at one of the folder's repositories.
    pub(crate) fn pick_branch_repository(&mut self, path: String, tx: &mut Tx) {
        let Some(scope) = self.ref_scope() else {
            return;
        };
        self.repos.branch_pick = Some((scope.project_id, scope.thread_id, path));
        if let Some(p) = self.branch_picker.as_mut() {
            p.repositories = false;
            p.active = 0;
            p.query = TextEdit::default();
        }
        self.sync_refs(false);
        tx.focus_when_shown("branch-search", true);
    }

    /// Whether there are branches to show and switch.
    pub(crate) fn has_branches(&self) -> bool {
        !self.in_scratch()
            && !matches!(
                self.refs,
                Some(Refs {
                    load: RefLoad::Failed,
                    ..
                })
            )
    }

    /// The branch the trigger names (for "Copy branch name"); `None` before refs load.
    pub(crate) fn listed_branch(&self) -> Option<String> {
        self.current_branch().or_else(|| {
            self.thread
                .as_ref()?
                .summary
                .thread
                .worktree
                .as_ref()
                .map(|w| w.branch.clone())
        })
    }

    pub(crate) fn current_branch(&self) -> Option<String> {
        self.listed_refs()
            .and_then(|refs| refs.iter().find(|r| r.current))
            .map(|r| r.name.clone())
    }

    /// A draft in "New worktree" mode picks the worktree's base instead of checking out.
    pub(crate) fn selecting_worktree_base(&self) -> bool {
        self.thread.is_none() && (self.draft_worktree || self.multi_models().is_some())
    }

    /// The draft's base: the one picked, else T3's default base.
    pub(crate) fn draft_base_ref(&self) -> Option<String> {
        self.draft_base.clone().or_else(|| {
            self.listed_refs()
                .filter(|_| self.is_git_folder())
                .and_then(default_base)
                .map(str::to_owned)
        })
    }

    /// The branch trigger's label for the open draft or thread.
    pub(crate) fn branch_label(&self) -> String {
        if self.selecting_worktree_base() {
            let base = self.draft_base_ref();
            let is_remote = base.as_ref().and_then(|b| {
                self.listed_refs()?
                    .iter()
                    .find(|r| &r.name == b)
                    .map(|r| r.remote)
            });
            return trigger_label(
                base.as_deref(),
                true,
                self.draft_start_from_origin,
                is_remote,
            );
        }
        let worktree_branch = self
            .thread
            .as_ref()
            .and_then(|t| t.summary.thread.worktree.as_ref())
            .map(|w| w.branch.clone());
        trigger_label(
            self.current_branch().or(worktree_branch).as_deref(),
            false,
            false,
            None,
        )
    }

    /// The key of a branch button. A script that waits for its answer (`OCHRE_UI_SETTLE_MARKS`)
    /// finds the button only once it names the branch, unless the picker hangs from it.
    fn branch_button_key(&self, anchor: Anchor) -> &'static str {
        let answered = self
            .refs
            .as_ref()
            .is_some_and(|r| !matches!(r.load, RefLoad::Loading));
        if crate::view::settle_keys() && !answered && self.branch_picker.is_none() {
            return "branch-loading";
        }
        anchor.key()
    }

    pub(crate) fn ref_scope(&self) -> Option<RefScope> {
        let picked = |project: &ProjectId, thread: Option<&ThreadId>| {
            let (p, t, path) = self.repos.branch_pick.as_ref()?;
            (p == project && t.as_ref() == thread).then(|| path.clone())
        };
        match (&self.thread, &self.draft_project) {
            (Some(t), _) => Some(RefScope {
                project_id: t.summary.thread.project_id.clone(),
                thread_id: Some(t.summary.thread.id.clone()),
                branch: t.summary.thread.worktree.as_ref().map(|w| w.branch.clone()),
                draft_worktree: None,
                // The branch controls follow the open repository section until one is picked.
                repository: picked(&t.summary.thread.project_id, Some(&t.summary.thread.id))
                    .or_else(|| {
                        let open = self.repos.thread.as_ref()?;
                        (open.thread == t.summary.thread.id)
                            .then(|| self.repos.expanded.clone())
                            .flatten()
                    }),
            }),
            (None, Some(p)) => Some(RefScope {
                project_id: p.clone(),
                thread_id: None,
                branch: None,
                // Each model of a multiple-model send gets a new worktree, whatever the draft chose.
                draft_worktree: if self.multi_models().is_some() {
                    None
                } else {
                    self.draft_worktree_path.clone()
                },
                // A new worktree's base is the project folder's.
                repository: picked(p, None).filter(|_| !self.selecting_worktree_base()),
            }),
            _ => None,
        }
    }

    /// Lists the refs of the open draft or thread when it changed, or always with `force`.
    pub(crate) fn sync_refs(&mut self, force: bool) {
        let scope = self.ref_scope().filter(|_| !self.in_scratch());
        if !force && self.refs.as_ref().map(|r| &r.scope) == scope.as_ref() {
            return;
        }
        let left = self.refs.take();
        let Some(scope) = scope else {
            self.keep_refs(left);
            return;
        };
        let place = left
            .as_ref()
            .filter(|r| {
                r.scope.project_id == scope.project_id && r.scope.thread_id == scope.thread_id
            })
            .map(|r| Place {
                repository: scope
                    .repository
                    .clone()
                    .or_else(|| r.place.repositories.first().map(|f| f.path.clone())),
                ..r.place.clone()
            });
        self.keep_refs(left);
        let known = self
            .known_refs
            .iter()
            .position(|r| r.scope == scope)
            .and_then(|i| self.known_refs.remove(i));
        let (load, known_place) =
            known.map_or((RefLoad::Loading, None), |r| (r.load, Some(r.place)));
        self.refs = Some(Refs {
            scope: scope.clone(),
            load,
            place: place.or(known_place).unwrap_or_default(),
        });
        let client = self.client.clone();
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::GitRefs>(scope.params())
                .await
                .map_err(|e| crate::client_calls::engine_text(&e));
            crate::app::Incoming::RefsLoaded { scope, result }
        });
    }

    fn keep_refs(&mut self, left: Option<Refs>) {
        if let Some(left) = left.filter(|r| !matches!(r.load, RefLoad::Loading)) {
            self.known_refs.retain(|r| r.scope != left.scope);
            self.known_refs.push_front(left);
            self.known_refs.truncate(KNOWN_REFS);
        }
    }

    pub(crate) fn refs_loaded(
        &mut self,
        scope: RefScope,
        result: Result<ochre_wire::git::Refs, String>,
    ) {
        if self.refs.as_ref().is_some_and(|r| r.scope == scope) {
            // A picked repository that is gone leaves the choice to the host again.
            if result.is_err() && self.repos.branch_pick.take().is_some() {
                self.sync_refs(true);
                return;
            }
            self.refs = Some(match result {
                Ok(found) => Refs {
                    scope,
                    load: RefLoad::Loaded(found.refs),
                    place: Place {
                        repository: found.repository,
                        repositories: found.repositories,
                        plain: found.plain_folder,
                        more: found.more,
                    },
                },
                Err(_) => Refs {
                    scope,
                    load: RefLoad::Failed,
                    place: Place::default(),
                },
            });
            self.take_wanted_base();
            self.record_thread_branch(false);
        }
    }

    pub(crate) fn take_wanted_base(&mut self) {
        let Some((project, base)) = self.extra.wanted_base.take() else {
            return;
        };
        let known = self
            .listed_refs()
            .is_some_and(|refs| refs.iter().any(|r| r.name == base));
        if self.draft_base.is_some() || self.draft_project != Some(project) {
            return;
        }
        if known {
            self.draft_base = Some(base);
        } else {
            self.base_is_missing(&base);
        }
    }

    pub(crate) fn open_branch_picker(&mut self, anchor: Anchor, tx: &mut Tx) {
        if self
            .branch_picker
            .as_ref()
            .is_some_and(|p| p.anchor == anchor)
        {
            self.branch_picker = None;
            return;
        }
        self.workspace_menu_open = false;
        self.branch_picker = Some(BranchPicker {
            anchor,
            query: TextEdit::default(),
            active: 0,
            limit: REF_PAGE,
            repositories: false,
        });
        self.sync_refs(true);
        tx.focus_when_shown("branch-search", true);
    }

    pub(crate) fn close_branch_picker(&mut self) {
        self.branch_picker = None;
    }

    /// The picker's rows. Creating is offered where a pick checks out (not for a worktree base).
    pub(crate) fn picker_items(&self) -> (Vec<Item>, usize) {
        let query = self
            .branch_picker
            .as_ref()
            .map_or("", |p| p.query.text.as_str());
        let refs = self.listed_refs().unwrap_or(&[]);
        let (mut found, total) = items(refs, query, !self.selecting_worktree_base());
        let reference = query.trim();
        if crate::pr_checkout_dialog::parse_reference(reference).is_some() {
            found.insert(0, Item::PullRequest(reference.to_owned()));
        }
        (found, total)
    }

    pub(crate) fn branch_query_changed(&mut self, tx: &mut Tx) {
        if let Some(p) = self.branch_picker.as_mut() {
            p.active = 0;
            p.limit = REF_PAGE;
        }
        tx.scroll_into_view("branch-row-0");
    }

    pub(crate) fn branch_key(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        let shown = self.shown_items().len();
        let Some(picker) = self.branch_picker.as_mut() else {
            return false;
        };
        match event.key {
            Key::Escape => {
                self.branch_picker = None;
                true
            }
            Key::Down | Key::Up if shown > 0 => {
                let down = matches!(event.key, Key::Down);
                picker.active = if down {
                    (picker.active + 1) % shown
                } else {
                    (picker.active + shown - 1) % shown
                };
                // Reaching the end loads the next page, like T3's list.
                if down && picker.active + 1 == shown {
                    picker.limit += REF_PAGE;
                }
                tx.scroll_into_view(format!("branch-row-{}", picker.active));
                true
            }
            Key::Enter => {
                let active = picker.active;
                if let Some(item) = self.shown_items().into_iter().nth(active) {
                    self.pick_branch_item(item, tx);
                }
                true
            }
            _ => false,
        }
    }

    /// The rows on screen: the first page(s) of refs plus the create row.
    fn shown_items(&self) -> Vec<Item> {
        let limit = self.branch_picker.as_ref().map_or(REF_PAGE, |p| p.limit);
        let (all, _) = self.picker_items();
        let mut refs = 0;
        all.into_iter()
            .filter(|item| match item {
                Item::Ref(_) => {
                    refs += 1;
                    refs <= limit
                }
                Item::Create(_) | Item::PullRequest(_) => true,
            })
            .collect()
    }

    pub(crate) fn pick_branch_item(&mut self, item: Item, tx: &mut Tx) {
        if self.item_blocked(&item) {
            return;
        }
        let (name, create) = match item {
            Item::Ref(r) => (r.name, false),
            Item::Create(name) => (name, true),
            Item::PullRequest(reference) => {
                self.branch_picker = None;
                self.open_pr_checkout(&reference);
                return;
            }
        };
        self.branch_picker = None;
        tx.focus("composer", false);
        let remote = |r: &GitRef| r.remote && r.name == name;
        // Any machine finds a remote branch; another one is on this machine alone.
        if !self.selecting_worktree_base()
            || !self.listed_refs().is_some_and(|l| l.iter().any(remote))
        {
            self.keep_draft_here();
        }
        if self.selecting_worktree_base() {
            self.draft_base = Some(name);
            return;
        }
        let Some(scope) = self.switch_scope() else {
            return;
        };
        if self.branch_busy {
            return;
        }
        self.branch_busy = true;
        let client = self.client.clone();
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::GitRefSwitch>(ochre_wire::git::SwitchParams {
                    scope,
                    name,
                    create,
                })
                .await
                .map_err(|e| crate::client_calls::engine_text(&e));
            crate::app::Incoming::BranchSwitched { result, create }
        });
    }

    /// Where a pick is checked out. Beside other repositories it is named, so the one on screen
    /// is the one that switches.
    pub(crate) fn switch_scope(&self) -> Option<ochre_wire::git::RefsParams> {
        let mut params = self.ref_scope()?.params();
        if let Some(refs) = &self.refs
            && refs.place.repositories.len() > 1
        {
            params.repository = refs.place.repository.clone();
        }
        Some(params)
    }

    pub(crate) fn branch_switched(
        &mut self,
        result: Result<ochre_wire::git::RefSelection, String>,
        create: bool,
    ) {
        self.branch_busy = false;
        self.chat.restoring_branch = false;
        match &result {
            // A draft follows the pick into (or out of) the worktree that has the branch.
            Ok(selection) if self.thread.is_none() => {
                self.draft_worktree_path = selection.worktree_path.clone();
            }
            _ => {}
        }
        if let Err(error) = result {
            self.error = Some(format!(
                "{} {error}",
                if create {
                    t!("Failed to create and switch ref.")
                } else {
                    t!("Failed to switch ref.")
                }
            ));
        }
        self.sync_refs(true);
    }

    pub(crate) fn set_draft_worktree(&mut self, worktree: bool) {
        self.draft_worktree = worktree && !self.in_scratch();
        self.workspace_menu_open = false;
        if worktree {
            self.draft_worktree_path = None;
        } else {
            self.draft_start_from_origin = self.settings.new_worktrees_start_from_origin;
        }
        self.sync_refs(false);
    }

    /// A started thread can't change branches while it works (Ochre refuses every switch then,
    /// not only those that change the worktree).
    pub(crate) fn switch_blocked(&self) -> bool {
        self.thread.is_some() && self.is_running()
    }

    /// T3's `isWorktreeChangeBlocked` for a row: a running turn keeps the thread where it is,
    /// so only a pick that stays in the same worktree goes through.
    pub(crate) fn item_blocked(&self, item: &Item) -> bool {
        if !self.switch_blocked() {
            return false;
        }
        let Item::Ref(r) = item else {
            return matches!(item, Item::PullRequest(_));
        };
        let norm = |p: &str| {
            let path = p.replace('\\', "/").trim_end_matches('/').to_owned();
            // Two folders on Linux may differ in case alone.
            if cfg!(target_os = "linux") {
                path
            } else {
                path.to_lowercase()
            }
        };
        let current = self
            .thread
            .as_ref()
            .and_then(|t| t.summary.thread.worktree.as_ref())
            .map(|w| norm(&w.path));
        let root = self.ref_scope().and_then(|s| {
            self.projects
                .iter()
                .find(|p| p.id == s.project_id)
                .map(|p| norm(&p.root))
        });
        // Checked out where the refs are listed: the thread stays.
        let listed = self
            .refs
            .as_ref()
            .and_then(|r| r.place.repository.as_deref());
        if let (Some(path), Some(listed)) = (&r.worktree_path, listed)
            && ochre_core::same_path(path, listed)
        {
            return false;
        }
        let next = match &r.worktree_path {
            Some(path) => Some(norm(path)).filter(|p| Some(p) != root.as_ref()),
            None if current.is_some() && r.default => None,
            None => current.clone(),
        };
        next != current
    }

    /// T3's `resolvePreviousWorktreeSeed`: the worktree of the project's most recently updated
    /// thread that is not the one the draft already uses. `(path, branch)`.
    pub(crate) fn previous_worktree(&self) -> Option<(String, String)> {
        let project = self.draft_project.as_ref()?;
        self.threads
            .iter()
            .filter(|s| &s.thread.project_id == project)
            .filter_map(|s| Some((s.thread.updated_at, s.thread.worktree.as_ref()?)))
            .filter(|(_, w)| self.draft_worktree_path.as_deref() != Some(w.path.as_str()))
            .max_by_key(|(at, _)| *at)
            .map(|(_, w)| (w.path.clone(), w.branch.clone()))
    }

    /// T3's "Previous worktree": the draft works in that worktree.
    pub(crate) fn use_previous_worktree(&mut self) {
        if self.thread.is_some() || !self.is_git_folder() || self.multi_models().is_some() {
            return;
        }
        if let Some((path, _)) = self.previous_worktree() {
            self.draft_worktree = false;
            self.draft_worktree_path = Some(path);
            self.draft_start_from_origin = false;
            self.workspace_menu_open = false;
            self.sync_refs(false);
        }
    }

    /// Ctrl+Shift+G: the draft's strip picker, or the details card's for a thread.
    pub(crate) fn open_branch_picker_from_key(&mut self, tx: &mut Tx) {
        if self.thread.is_some() {
            self.show_thread_details();
            self.open_branch_picker(Anchor::Card, tx);
        } else {
            self.open_branch_picker(Anchor::Strip, tx);
        }
    }
}

/// A strip control: T3's `ComposerControl size="xs"` (h-6, px-1.75, gap-1.5, text-xs,
/// muted, hover accent, `size-3` icon).
pub(crate) fn strip_control(
    kit: &Kit,
    key: &'static str,
    label: String,
    icon: &'static rune::Icon,
) -> El {
    row()
        .key(key)
        .role("button")
        .focusable(true)
        .h(tap(24.0))
        .px(7.0)
        .gap(6.0)
        .min_w(0.0)
        .center_y()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .child(glyph(icon, 12.0, kit.c.text_muted))
        .child(
            text(label)
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
}

/// T3's composer context strip under a new thread's composer: the workspace on the left, the
/// branch on the right, and the machine first when there is more than one.
pub(crate) fn strip(state: &AppState, kit: &Kit) -> Option<El> {
    let git = git_strip(state, kit);
    let Some(machine) = crate::machines::composer_chip(state, kit) else {
        return git;
    };
    let line = row().w_full().pl(8.0).center_y().child(machine);
    Some(line.children(git.map(|git| git.pl(4.0).grow(1.0).shrink().min_w(0.0))))
}

/// `None` where there is no git, or nothing to choose.
fn git_strip(state: &AppState, kit: &Kit) -> Option<El> {
    if let Some(thread) = &state.thread {
        return started_strip(state, thread, kit);
    }
    state.draft_project.as_ref()?;
    let mut strip = row().w_full().px(8.0).gap(4.0).center_y();
    // A plain folder that holds repositories is not asked to become one itself: it keeps the
    // workspace and repositories controls, without a branch of its own.
    let folder_is_git = state.is_git_folder();
    if folder_is_git || state.spans_repositories() {
        if state.multi_models().is_some() {
            strip = strip.child(
                strip_control(
                    kit,
                    "workspace-locked",
                    t!("New worktree"),
                    &icons::FOLDER_GIT_2,
                )
                .label(t!("Workspace"))
                .help(crate::fanout::LOCKED_WORKSPACE.text()),
            );
        }
        let (label, icon) = if state.draft_worktree {
            (&t!("New worktree"), &icons::FOLDER_GIT_2)
        } else if state.draft_worktree_path.is_some() {
            (&t!("Current worktree"), &icons::FOLDER_GIT)
        } else {
            (&t!("Current checkout"), &icons::CHECKOUT)
        };
        let multi = state.multi_models().is_some();
        strip = strip
            .children((!multi).then(|| {
                strip_control(kit, "workspace-trigger", label.to_owned(), icon)
                    .label(t!("Workspace"))
                    .help(format!("{label} \u{b7} Ctrl+Shift+X"))
                    .fill(if state.workspace_menu_open {
                        kit.c.hover
                    } else {
                        Color::TRANSPARENT
                    })
                    .on_press(|state: &mut AppState| {
                        state.workspace_menu_open = !state.workspace_menu_open;
                        state.branch_picker = None;
                    })
            }))
            .children(crate::repositories_ui::strip_control(state, kit))
            .child(el().grow(1.0));
        // The repositories control names the base of a plain folder's new worktrees.
        if !folder_is_git && (state.selecting_worktree_base() || !state.has_branches()) {
            return Some(strip);
        }
        let branch = state.branch_text();
        strip = strip.child(
            strip_control(
                kit,
                state.branch_button_key(Anchor::Strip),
                branch.clone(),
                &icons::GIT_BRANCH,
            )
            .label(t!("Branch: {branch}", branch = branch))
            .fill(
                if state
                    .branch_picker
                    .as_ref()
                    .is_some_and(|p| p.anchor == Anchor::Strip)
                {
                    kit.c.hover
                } else {
                    Color::TRANSPARENT
                },
            )
            .opacity(if state.branch_busy { 0.64 } else { 1.0 })
            .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                if !state.branch_busy {
                    state.open_branch_picker(Anchor::Strip, tx);
                }
            })
            .on_secondary_press(copy_branch_menu(state.listed_branch())),
        );
    }
    Some(strip)
}

/// T3's composer context after a thread starts (with the setting on, in a git project): the
/// workspace as a locked label, the branch still switchable.
fn started_strip(state: &AppState, thread: &ochre_wire::ThreadView, kit: &Kit) -> Option<El> {
    if !state.settings.appearance.composer_context || !state.has_branches() {
        return None;
    }
    let t = &thread.summary.thread;
    let label = locked_workspace_label(t.worktree.as_ref().map(|w| w.path.as_str()));
    let icon = if t.worktree.is_some() {
        &icons::FOLDER_GIT
    } else {
        &icons::CHECKOUT
    };
    let branch = state.branch_text();
    Some(
        row()
            .w_full()
            .px(8.0)
            .gap(4.0)
            .center_y()
            .child(
                strip_control(kit, "workspace-locked", label.clone(), icon)
                    .label(t!("Run context: {label}", label = label))
                    .focusable(false),
            )
            .child(el().grow(1.0))
            .child(
                strip_control(
                    kit,
                    state.branch_button_key(Anchor::Strip),
                    branch.clone(),
                    &icons::GIT_BRANCH,
                )
                .label(t!("Branch: {branch}", branch = branch))
                .opacity(if state.branch_busy { 0.64 } else { 1.0 })
                .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                    if !state.branch_busy {
                        state.open_branch_picker(Anchor::Strip, tx);
                    }
                })
                .on_secondary_press(copy_branch_menu(state.listed_branch())),
            ),
    )
}

/// The thread details card's Environment and worktree block.
pub(crate) fn details_workspace(state: &AppState, kit: &Kit) -> Option<El> {
    details_part(state, kit, true)
}

/// The thread details card's Branch and pull request block.
pub(crate) fn details_branch(state: &AppState, kit: &Kit) -> Option<El> {
    details_part(state, kit, false)
}

/// One of the card's git blocks for a started thread: the workspace, or the branch.
fn details_part(state: &AppState, kit: &Kit, workspace_part: bool) -> Option<El> {
    let thread = &state.thread.as_ref()?.summary.thread;
    if !state.has_branches() && !(workspace_part && state.thread_spans_repositories()) {
        return None;
    }
    let worktree = thread.worktree.as_ref();
    let workspace = locked_workspace_label(worktree.map(|w| w.path.as_str()));
    let path = worktree.map_or_else(
        || {
            state
                .projects
                .iter()
                .find(|p| p.id == thread.project_id)
                .map(|p| p.root.clone())
                .unwrap_or_default()
        },
        |w| w.path.clone(),
    );
    let card_row = |key: &'static str| {
        row()
            .key(key)
            .w_full()
            .h(32.0)
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(8.0)
    };
    let branch = state.branch_text();
    let open = state
        .branch_picker
        .as_ref()
        .is_some_and(|p| p.anchor == Anchor::Card);
    if workspace_part {
        return Some(
            card_row("details-workspace")
                .role("text")
                .label(t!("Workspace: {workspace}", workspace = workspace))
                .help(path)
                .child(glyph(
                    if worktree.is_some() {
                        &icons::FOLDER_GIT
                    } else {
                        &icons::CHECKOUT
                    },
                    16.0,
                    kit.c.text_muted,
                ))
                .child(
                    text(workspace)
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_muted.alpha(0.7 * kit.c.text_muted.a))
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                ),
        );
    }
    Some(
        card_row(state.branch_button_key(Anchor::Card))
            .role("button")
            .focusable(true)
            .label(t!("Branch: {branch}", branch = branch))
            .fill(if open {
                kit.c.text_base.alpha(0.08)
            } else {
                Color::TRANSPARENT
            })
            .hover(kit.c.text_base.alpha(0.08))
            .opacity(if state.branch_busy { 0.64 } else { 1.0 })
            .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                if !state.branch_busy {
                    state.open_branch_picker(Anchor::Card, tx);
                }
            })
            .on_secondary_press(copy_branch_menu(state.listed_branch()))
            .child(glyph(&icons::GIT_BRANCH, 16.0, kit.c.text_muted))
            .child(
                text(branch)
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base.alpha(0.8))
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .child(glyph(&icons::CHEVRON_DOWN, 16.0, kit.c.text_muted)),
    )
}

/// The workspace menu and the branch picker, pushed into the overlay layer while open.
pub(crate) fn overlay(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    if state.workspace_menu_open {
        overlays.push(dismiss("workspace-menu-dismiss", |state| {
            state.workspace_menu_open = false;
        }));
        overlays.push(popover::anchored(
            kit,
            popover::raised(kit, workspace_menu(state, kit), kit.radius.lg),
            "workspace-trigger",
            Placement::TopStart,
            6.0,
        ));
    }
    if let Some(picker) = &state.branch_picker {
        overlays.push(dismiss("branch-picker-dismiss", |state| {
            state.close_branch_picker()
        }));
        let (placement, width) = match picker.anchor {
            Anchor::Strip => (Placement::TopEnd, 320.0),
            Anchor::Card => (Placement::BottomStart, 268.0),
        };
        overlays.push(popover::anchored(
            kit,
            popover::raised(kit, picker_body(state, picker, width, kit), kit.radius.lg),
            picker.anchor.key(),
            placement,
            6.0,
        ));
    }
}

fn dismiss(key: &'static str, on: impl Fn(&mut AppState) + 'static) -> El {
    el().key(key)
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .on_press(on)
        .a11y_hidden()
}

/// T3's workspace Select: a "Workspace" group with Current checkout and New worktree.
fn workspace_menu(state: &AppState, kit: &Kit) -> El {
    let option = |key: &'static str, label: &str, icon, worktree: bool| {
        let selected = state.draft_worktree == worktree;
        row()
            .key(key)
            .role("option")
            .label(label)
            .focusable(true)
            .w_full()
            .h(tap(28.0))
            .px(8.0)
            .gap(8.0)
            .center_y()
            .radius(kit.radius.sm)
            .fill(if selected {
                kit.c.text_base.alpha(0.09)
            } else {
                Color::TRANSPARENT
            })
            .hover_fill(kit.c.text_base.alpha(0.09))
            .on_press(move |state: &mut AppState| state.set_draft_worktree(worktree))
            .child(glyph(icon, 14.0, kit.c.text_base))
            .child(text(label).font(kit.ty.ui).color(kit.c.text_base))
    };
    let previous = state.previous_worktree().map(|(_, branch)| {
        row()
            .key("workspace-previous")
            .role("option")
            .label(t!("Previous worktree ({branch})", branch = branch))
            .help("Ctrl+Shift+L")
            .focusable(true)
            .w_full()
            .px(8.0)
            .py(5.0)
            .gap(8.0)
            .radius(kit.radius.sm)
            .hover(kit.c.text_base.alpha(0.09))
            .on_press(|state: &mut AppState| state.use_previous_worktree())
            .child(
                el().pt(3.0)
                    .child(glyph(&icons::HISTORY, 12.0, kit.c.text_base)),
            )
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(
                        text(t!("Previous worktree"))
                            .font(kit.ty.ui)
                            .color(kit.c.text_base),
                    )
                    .child(
                        text(branch)
                            .font(kit.ty.small)
                            .color(kit.c.text_muted)
                            .truncate_middle(),
                    ),
            )
    });
    let current = if state.draft_worktree_path.is_some() {
        (&t!("Current worktree"), &icons::FOLDER_GIT)
    } else {
        (&t!("Current checkout"), &icons::CHECKOUT)
    };
    col()
        .key("workspace-menu")
        .role("listbox")
        .label(t!("Workspace"))
        .w(if previous.is_some() { 336.0 } else { 196.0 })
        .padding(4.0)
        .child(
            text(t!("Workspace"))
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted)
                .px(8.0)
                .py(6.0),
        )
        .child(option("workspace-local", current.0, current.1, false))
        .child(option(
            "workspace-worktree",
            &t!("New worktree"),
            &icons::FOLDER_GIT_2,
            true,
        ))
        .children(previous)
}

/// The picker's first row where the folder holds several repositories: the one whose branches
/// are listed, which opens the list of them.
fn repository_row(state: &AppState, picker: &BranchPicker, kit: &Kit) -> Option<El> {
    let place = &state.refs.as_ref()?.place;
    if place.repositories.len() < 2 || state.selecting_worktree_base() {
        return None;
    }
    let listed = place.repository.as_deref()?;
    let name = place
        .repositories
        .iter()
        .find(|r| ochre_core::same_path(&r.path, listed))
        .map(|r| r.name.clone())?;
    Some(
        row()
            .key("branch-repository")
            .role("button")
            .label(t!("Repository {name}", name = name.as_str()))
            .focusable(true)
            .w_full()
            .h(tap(32.0))
            .px(12.0)
            .gap(6.0)
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
            .hover_fill(kit.c.text_base.alpha(0.09))
            .on_press(|state: &mut AppState| {
                if let Some(p) = state.branch_picker.as_mut() {
                    p.repositories = !p.repositories;
                }
            })
            .child(glyph(&icons::FOLDER_GIT, 14.0, kit.c.text_muted))
            .child(
                text(name)
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base)
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .child(glyph(
                if picker.repositories {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                14.0,
                kit.c.text_muted,
            )),
    )
}

/// The repositories to pick from, each with its place in the folder where its name is not that.
fn repository_list(state: &AppState, kit: &Kit) -> El {
    let mut list = col().w_full();
    let Some(refs) = &state.refs else {
        return list;
    };
    let root = state
        .workspace_root()
        .map(|r| r.to_string_lossy().into_owned())
        .unwrap_or_default();
    for (index, r) in refs.place.repositories.iter().enumerate() {
        let on = refs
            .place
            .repository
            .as_deref()
            .is_some_and(|p| ochre_core::same_path(p, &r.path));
        let path = r.path.clone();
        let place = crate::repositories_ui::relative_label(&root, &r.path)
            .filter(|p| *p != r.name && !p.is_empty() && p != ".");
        list = list.child(
            row()
                .key(format!("branch-repository-{index}"))
                .role("option")
                .label(r.name.clone())
                .focusable(true)
                .w_full()
                .h(tap(28.0))
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.sm)
                .fill(if on {
                    kit.c.text_base.alpha(0.09)
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(kit.c.text_base.alpha(0.09))
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.pick_branch_repository(path.clone(), tx)
                })
                .child(
                    text(r.name.clone())
                        .font(kit.ty.ui)
                        .color(kit.c.text_base)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .children(place.map(|p| {
                    text(p)
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .truncate_middle()
                        .shrink()
                        .min_w(0.0)
                })),
        );
    }
    list
}

fn picker_body(state: &AppState, picker: &BranchPicker, width: f32, kit: &Kit) -> El {
    let repository = repository_row(state, picker, kit);
    if picker.repositories && repository.is_some() {
        return col()
            .key("branch-picker")
            .role("dialog")
            .label(t!("Branch picker"))
            .w(width)
            .children(repository)
            .child(
                col()
                    .key("branch-repositories")
                    .role("listbox")
                    .label(t!("Repositories"))
                    .w_full()
                    .max_h(260.0)
                    .scroll(rune::ScrollSpec::default())
                    .px(4.0)
                    .py(8.0)
                    .child(repository_list(state, kit)),
            );
    }
    let search = row().w_full().px(12.0).pt(10.0).child(
        row()
            .w_full()
            .pb(6.0)
            .gap(6.0)
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_focus)
            .child(glyph(
                &icons::SEARCH,
                16.0,
                kit.c.text_muted.alpha(0.55 * kit.c.text_muted.a),
            ))
            .child(
                TextInput::new(&picker.query)
                    .label(t!("Search refs"))
                    .placeholder(t!("Search refs..."))
                    .plain()
                    .width(None)
                    .on_edit(|state: &mut AppState| {
                        &mut state
                            .branch_picker
                            .get_or_insert_with(|| BranchPicker {
                                anchor: Anchor::Strip,
                                query: TextEdit::default(),
                                active: 0,
                                limit: REF_PAGE,
                                repositories: false,
                            })
                            .query
                    })
                    .on_change(|state: &mut AppState, tx: &mut Tx| state.branch_query_changed(tx))
                    .on_key(|state: &mut AppState, event, tx: &mut Tx| state.branch_key(event, tx))
                    .build(kit)
                    .key("branch-search")
                    .grow(1.0),
            ),
    );
    let loading = matches!(
        state.refs,
        Some(crate::branches::Refs {
            load: RefLoad::Loading,
            ..
        })
    );
    let shown = state.shown_items();
    let (_, total) = state.picker_items();
    let shown_refs = shown.iter().filter(|i| matches!(i, Item::Ref(_))).count();
    let mut list = col().w_full();
    if shown.is_empty() && !loading {
        list = list.child(
            row().w_full().padding(8.0).center().child(
                text(jsx!("No refs found."))
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted),
            ),
        );
    }
    let mut blocked = false;
    for (index, item) in shown.into_iter().enumerate() {
        let row_blocked = state.item_blocked(&item);
        blocked |= row_blocked;
        list = list.child(picker_row(
            kit,
            index,
            index == picker.active,
            row_blocked,
            item,
        ));
    }
    let mut body = col()
        .key("branch-picker")
        .role("dialog")
        .label(t!("Branch picker"))
        .w(width)
        .children(repository)
        .child(search)
        .child(
            col()
                .key("branch-list")
                .w_full()
                .max_h(224.0)
                .scroll(rune::ScrollSpec::default())
                .pl(4.0)
                .pr(4.0)
                .py(8.0)
                .child(list),
        );
    if state.selecting_worktree_base() {
        body = body.child(
            row()
                .key("start-from-remote")
                .w_full()
                .px(12.0)
                .py(8.0)
                .gap(6.0)
                .center_y()
                .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
                .child(glyph(&icons::REFRESH, 12.0, kit.c.text_muted))
                .child(
                    text(t!("Start from remote"))
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_muted)
                        .help(t!("Uses the latest commit of the base branch\u{2019}s tracked remote branch, even if its name differs. Otherwise uses the same-named branch on origin. Uses your local branch if that remote branch is missing.")),
                )
                .child(el().grow(1.0)
                )
                .child(
                    Switch::new(state.draft_start_from_origin)
                        .web()
                        .label(t!("Start worktree from remote"))
                        .hide_label()
                        .on_toggle(|state: &mut AppState| {
                            state.draft_start_from_origin = !state.draft_start_from_origin
                        })
                        .build(kit)
                        .key("start-from-remote-switch"),
                ),
        );
    }
    // T3's notice above the status line when a pick is blocked.
    let notice = blocked.then(|| {
        text(t!("Stop the current turn to switch worktrees."))
            .key("branch-notice")
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .px(12.0)
            .pt(8.0)
    });
    let body = body.children(notice);
    let status = if loading && total == 0 {
        Some(t!("Loading refs..."))
    } else if total > shown_refs {
        Some(t!(
            "Showing {shown_refs} of {total} refs",
            shown_refs = shown_refs,
            total = total
        ))
    } else {
        None
    };
    body.children(status.map(|s| {
        text(s)
            .key("branch-status")
            .font(kit.ty.small_medium)
            .color(kit.c.text_muted)
            .px(12.0)
            .py(8.0)
    }))
}

fn picker_row(kit: &Kit, index: usize, active: bool, blocked: bool, item: Item) -> El {
    let (label, trailing) = match &item {
        Item::Ref(r) => (r.name.clone(), badge(r)),
        Item::Create(name) => (t!("Create new ref \"{name}\"", name = name), None),
        Item::PullRequest(reference) => (
            format!(
                "{} \u{b7} {reference}",
                t!(
                    "Checkout {term, select, mr {merge request} cr {change request} other {pull request}}",
                    term = "other"
                )
            ),
            None,
        ),
    };
    let name = text(label.clone())
        .font(kit.ty.ui)
        .color(kit.c.text_base)
        .grow(1.0)
        .shrink()
        .min_w(0.0);
    let name = if matches!(item, Item::Create(_) | Item::PullRequest(_)) {
        name.truncate()
    } else {
        name.truncate_middle()
    };
    let copy = match &item {
        Item::Ref(r) => Some(r.name.clone()),
        Item::Create(_) | Item::PullRequest(_) => None,
    };
    let row = row()
        .key(format!("branch-row-{index}"))
        .role("option")
        .label(label)
        .w_full()
        .h(tap(28.0))
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(kit.radius.sm)
        .fill(if active && !blocked {
            kit.c.text_base.alpha(0.09)
        } else {
            Color::TRANSPARENT
        })
        .on_secondary_press(copy_branch_menu(copy))
        .child(name)
        .children(trailing.map(|b| {
            text(b)
                .font(rune::TextStyle::new(10.0, 400.0).lh(14.0))
                .color(kit.c.text_muted.alpha(0.45 * kit.c.text_muted.a))
        }));
    if blocked {
        row.opacity(0.64)
    } else {
        row.hover_fill(kit.c.text_base.alpha(0.09))
            .on_hover(move |state: &mut AppState| {
                if let Some(p) = state.branch_picker.as_mut() {
                    p.active = index;
                }
            })
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.pick_branch_item(item.clone(), tx)
            })
    }
}

/// T3's right-click menu on the branch trigger and the picker rows: "Copy branch name".
fn copy_branch_menu(
    branch: Option<String>,
) -> impl Fn(&mut AppState, rune::PointerPress, &mut Tx) + 'static {
    move |state: &mut AppState, press: rune::PointerPress, tx: &mut Tx| {
        let Some(branch) = branch.clone() else {
            return;
        };
        let menu = rune::PopupMenu::new().item(rune::PopupItem::new(
            "copy-branch-name",
            t!("Copy branch name"),
        ));
        state.show_menu(
            tx,
            menu,
            press,
            move |_: &mut AppState, picked, tx: &mut Tx| {
                if picked == Some("copy-branch-name") {
                    tx.copy(branch.clone());
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(name: &str) -> GitRef {
        GitRef {
            name: name.into(),
            remote: name.starts_with("origin/"),
            current: false,
            default: false,
            worktree_path: None,
        }
    }

    #[test]
    fn badges_follow_t3s_priority() {
        let mut main = r("main");
        main.current = true;
        main.default = true;
        assert_eq!(badge(&main), Some("current"));
        main.current = false;
        assert_eq!(badge(&main), Some("default"));
        let mut wt = r("side");
        wt.worktree_path = Some("C:/wt".into());
        assert_eq!(badge(&wt), Some("worktree"));
        assert_eq!(badge(&r("origin/x")), Some("remote"));
        assert_eq!(badge(&r("plain")), None);
    }

    #[test]
    fn items_filter_and_offer_create_like_t3() {
        let refs = [r("main"), r("feature/new-idea"), r("origin/fix")];
        let (all, total) = items(&refs, "", true);
        assert_eq!(
            (all.len(), total),
            (3, 3),
            "no create row for an empty query"
        );
        let (found, total) = items(&refs, "new idea", true);
        assert_eq!(total, 1, "the sanitized query matches too");
        assert_eq!(found[0], Item::Ref(r("feature/new-idea")));
        assert_eq!(found[1], Item::Create("new-idea".into()));
        let (exact, _) = items(&refs, "main", true);
        assert_eq!(
            exact,
            vec![Item::Ref(r("main"))],
            "no create for an existing name"
        );
        let (none, total) = items(&refs, "zzz", false);
        assert!(none.is_empty() && total == 0);
    }

    #[test]
    fn labels_match_t3() {
        assert_eq!(trigger_label(None, true, false, None), "Select ref");
        assert_eq!(
            trigger_label(Some("main"), true, false, Some(false)),
            "From main"
        );
        assert_eq!(
            trigger_label(Some("main"), true, true, Some(false)),
            "From main (remote)"
        );
        assert_eq!(
            trigger_label(Some("origin/main"), true, true, Some(true)),
            "From origin/main"
        );
        assert_eq!(trigger_label(Some("main"), false, true, None), "main");
        assert_eq!(locked_workspace_label(None), "Local checkout");
        assert_eq!(
            locked_workspace_label(Some("C:\\wt\\demo\\fix-login-1a2b\\")),
            "fix-login-1a2b"
        );
        let mut current = r("dev");
        current.current = true;
        let mut default = r("main");
        default.default = true;
        assert_eq!(default_base(&[current.clone(), default]), Some("main"));
        assert_eq!(default_base(&[current]), Some("dev"));
    }

    fn listed(state: &mut AppState, plain: bool, names: &[&str], repository: &str) {
        let mut main = r("main");
        main.current = true;
        state.refs = Some(Refs {
            scope: RefScope {
                project_id: ProjectId::from("p"),
                thread_id: None,
                branch: None,
                draft_worktree: None,
                repository: None,
            },
            load: RefLoad::Loaded(vec![main]),
            place: Place {
                repository: Some(format!("C:/shop/{repository}")),
                repositories: names
                    .iter()
                    .map(|n| ThreadFolder {
                        name: (*n).into(),
                        path: format!("C:/shop/{n}"),
                        is_git_repository: true,
                        repository_path: None,
                    })
                    .collect(),
                plain,
                more: false,
            },
        });
    }

    #[test]
    fn the_branch_names_its_repository_only_where_there_is_a_choice() {
        let mut state = crate::browser_ui::tests::state();
        listed(&mut state, true, &["api"], "api");
        assert!(state.is_git_folder() && state.only_repository() && state.lists_own_branch());
        assert_eq!(state.branch_text(), "main", "the only one needs no name");

        listed(&mut state, true, &["api", "web"], "api");
        assert!(!state.is_git_folder() && !state.only_repository());
        assert_eq!(state.branch_text(), "api \u{b7} main");
        listed(&mut state, true, &["api", "web"], "web");
        assert_eq!(state.branch_text(), "web \u{b7} main");

        // A repository with another inside: its own branch stays unnamed.
        listed(&mut state, false, &["shop", "docs"], "shop");
        assert!(state.is_git_folder() && state.lists_own_branch());
        assert_eq!(state.branch_text(), "main");
        listed(&mut state, false, &["shop", "docs"], "docs");
        assert!(!state.lists_own_branch());
        assert_eq!(state.branch_text(), "docs \u{b7} main");
    }
}
