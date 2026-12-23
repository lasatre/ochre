//! T3's git actions control in the thread details panel (`GitActionsControl.tsx`,
//! `GitActionsControl.logic.ts`): the quick action split button and its menu, the Changes row,
//! the commit dialog, the default-branch confirmation, progress and success, "Initialize Git",
//! "Publish repository", the branch's pull request row, and the toasts these raise.

use ochre_i18n::{jsx, t};
use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::broadcast::TextArea;
use ochre_wire::github::PrState;
use ochre_wire::github::{CheckStatus, PrDetail, PullRequest};
use ochre_wire::source_control::{
    ActionError, ActionProgress, ActionResult, Cta, StackedAction, StackedRequest, VcsStatus,
};
use rune::{Color, El, Icon, Key, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, Kit, Placement, Spinner, popover};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;

/// How long a success stays in place of the quick action (T3's `GIT_ACTION_SUCCESS_VISIBLE_MS`).
const SUCCESS_SECS: f64 = 10.0;
/// How often local status refreshes while a thread is open.
const LOCAL_SECS: f64 = 5.0;

// ---- T3's decisions ----------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum QuickKind {
    Run(StackedAction),
    Pull,
    Publish,
    Hint,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QuickAction {
    pub(crate) label: String,
    pub(crate) disabled: bool,
    pub(crate) kind: QuickKind,
    pub(crate) hint: Option<String>,
}

fn hint(label: &str, hint: &str) -> QuickAction {
    QuickAction {
        label: label.into(),
        disabled: true,
        kind: QuickKind::Hint,
        hint: Some(hint.into()),
    }
}

fn run(label: &str, action: StackedAction) -> QuickAction {
    QuickAction {
        label: label.into(),
        disabled: false,
        kind: QuickKind::Run(action),
        hint: None,
    }
}

/// T3's `isBranchPullRequestLinkedElsewhere`: threads in a project's own checkout all sit on its
/// branch, so each finds the branch's pull request. Once one of them links it, the others leave
/// it to that thread.
pub(crate) fn pr_linked_elsewhere(
    threads: &[ochre_wire::ThreadSummary],
    thread: &ochre_core::Thread,
    url: &str,
    number: u64,
) -> bool {
    let by_number = |t: &ochre_core::Thread| {
        t.project_id == thread.project_id && t.pull_requests.iter().any(|l| l.number == number)
    };
    // The number alone rules out most pull requests without reading their addresses.
    if thread.worktree.is_some() || !threads.iter().any(|t| by_number(&t.thread)) {
        return false;
    }
    let Some((_, target)) = ochre_wire::pr_watch::parse_change_request_url(url) else {
        return false;
    };
    let links = |t: &ochre_core::Thread| {
        t.pull_requests.iter().any(|l| {
            l.number == target.number
                && l.host.eq_ignore_ascii_case(&target.host)
                && l.repository.eq_ignore_ascii_case(&target.repository)
        })
    };
    !links(thread)
        && threads
            .iter()
            .any(|t| t.thread.project_id == thread.project_id && links(&t.thread))
}

/// T3's `resolveQuickAction`.
pub(crate) fn quick_action(st: Option<&VcsStatus>, busy: bool) -> QuickAction {
    if busy {
        return hint(
            &t!("Commit", context = "verb, git action"),
            &t!("Git action in progress."),
        );
    }
    let Some(st) = st else {
        return hint(
            &t!("Commit", context = "verb, git action"),
            &t!("Git status is unavailable."),
        );
    };
    let has_primary_remote = st.local.has_primary_remote;
    let is_default = st.local.is_default_ref;
    // A remote on no known host has no change requests to open, which reads as one already open.
    let has_open_pr =
        st.forge.is_none() || st.pr.as_ref().is_some_and(|p| p.state == PrState::Open);
    let ahead = st.ahead > 0;
    let behind = st.behind > 0;
    let default_delta = st.ahead_of_default.unwrap_or(st.ahead) > 0;
    if st.local.ref_name.is_none() {
        return hint(
            &t!("Commit", context = "verb, git action"),
            &t!("Create and checkout a ref before pushing or opening a pull request."),
        );
    }
    if st.local.has_working_tree_changes {
        if behind || !has_primary_remote {
            return run(
                &t!("Commit", context = "verb, git action"),
                StackedAction::Commit,
            );
        }
        if has_open_pr || is_default {
            return run(&t!("Commit & push"), StackedAction::CommitPush);
        }
        return run(&t!("Commit, push & PR"), StackedAction::CommitPushPr);
    }
    let publish = || QuickAction {
        label: t!("Publish repository"),
        disabled: false,
        kind: QuickKind::Publish,
        hint: None,
    };
    if !st.has_upstream {
        if !has_primary_remote {
            return publish();
        }
        if !ahead {
            if has_open_pr {
                return hint(
                    &t!("Commit", context = "verb, git action"),
                    &t!("Branch is up to date. No action needed."),
                );
            }
            return hint(
                &t!("Push", context = "verb, git action"),
                &t!("No local commits to push."),
            );
        }
        if has_open_pr || is_default {
            return run(
                &t!("Push", context = "verb, git action"),
                StackedAction::Push,
            );
        }
        return run(&t!("Push & create PR"), StackedAction::CreatePr);
    }
    if ahead && behind {
        return hint(
            &t!("Sync ref"),
            &t!("Branch has diverged from upstream. Rebase/merge first."),
        );
    }
    if behind {
        return QuickAction {
            label: t!("Pull"),
            disabled: false,
            kind: QuickKind::Pull,
            hint: None,
        };
    }
    // An upstream can be a branch of this very repository: there is still nowhere to push.
    if !has_primary_remote && (ahead || (default_delta && !is_default)) {
        return publish();
    }
    if ahead {
        if has_open_pr || is_default {
            return run(
                &t!("Push", context = "verb, git action"),
                StackedAction::Push,
            );
        }
        return run(&t!("Push & create PR"), StackedAction::CreatePr);
    }
    if has_open_pr {
        return hint(
            &t!("Commit", context = "verb, git action"),
            &t!("Branch is up to date. No action needed."),
        );
    }
    if default_delta && !is_default {
        return run(&t!("Create PR"), StackedAction::CreatePr);
    }
    hint(
        &t!("Commit", context = "verb, git action"),
        &t!("Branch is up to date. No action needed."),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MenuId {
    Commit,
    Push,
    Pr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MenuItem {
    pub(crate) id: MenuId,
    pub(crate) label: String,
    pub(crate) disabled: bool,
}

/// T3's `buildMenuItems`.
pub(crate) fn menu_items(st: Option<&VcsStatus>, busy: bool) -> Vec<MenuItem> {
    let Some(st) = st else {
        return Vec::new();
    };
    let has_branch = st.local.ref_name.is_some();
    let has_open_pr = st.pr.as_ref().is_some_and(|p| p.state == PrState::Open);
    let behind = st.behind > 0;
    let default_delta = st.ahead_of_default.unwrap_or(st.ahead) > 0;
    let remote = st.local.has_primary_remote;
    let commit = MenuItem {
        id: MenuId::Commit,
        label: t!("Commit", context = "verb, git action"),
        disabled: busy || !st.local.has_working_tree_changes,
    };
    if !remote {
        return vec![commit];
    }
    let push = MenuItem {
        id: MenuId::Push,
        label: t!("Push", context = "verb, git action"),
        disabled: !(!busy && has_branch && !behind && st.ahead > 0),
    };
    if has_open_pr || st.forge.is_none() {
        return vec![commit, push];
    }
    let pr = MenuItem {
        id: MenuId::Pr,
        label: t!("Create PR"),
        disabled: !(!busy && has_branch && default_delta && !behind),
    };
    vec![commit, push, pr]
}

/// T3's `getMenuActionDisabledReason`.
pub(crate) fn menu_disabled_reason(
    item: &MenuItem,
    st: Option<&VcsStatus>,
    busy: bool,
) -> Option<String> {
    if !item.disabled {
        return None;
    }
    if busy {
        return Some(t!("Git action in progress."));
    }
    let Some(st) = st else {
        return Some(t!("Git status is unavailable."));
    };
    let has_branch = st.local.ref_name.is_some();
    let behind = st.behind > 0;
    let remote = st.local.has_primary_remote;
    Some(match item.id {
        MenuId::Commit if !st.local.has_working_tree_changes => {
            t!("Worktree is clean. Make changes before committing.")
        }
        MenuId::Commit => t!("Commit is currently unavailable."),
        MenuId::Push if !has_branch => t!("Detached HEAD: check out a branch before pushing."),
        MenuId::Push if behind => t!("Branch is behind upstream. Pull/rebase before pushing."),
        MenuId::Push if !remote => {
            t!("Add an \"origin\" remote before pushing.")
        }
        MenuId::Push if st.ahead == 0 => t!("No local commits to push."),
        MenuId::Push => t!("Push is currently unavailable."),
        MenuId::Pr if !has_branch => {
            t!(
                "Detached HEAD: check out a branch before creating a {term, select, mr {merge request} cr {change request} other {pull request}}.",
                term = ochre_i18n::wording::term().icu()
            )
        }
        MenuId::Pr if !remote => {
            t!(
                "Add an \"origin\" remote before creating a {term, select, mr {merge request} cr {change request} other {pull request}}.",
                term = ochre_i18n::wording::term().icu()
            )
        }
        MenuId::Pr if st.ahead_of_default.unwrap_or(st.ahead) == 0 => {
            t!(
                "No local commits to include in a {term, select, mr {merge request} cr {change request} other {pull request}}.",
                term = ochre_i18n::wording::term().icu()
            )
        }
        MenuId::Pr if behind => {
            t!(
                "Branch is behind upstream. Pull/rebase before creating a {term, select, mr {merge request} cr {change request} other {pull request}}.",
                term = ochre_i18n::wording::term().icu()
            )
        }
        MenuId::Pr => t!("Create pull request is currently unavailable."),
    })
}

/// T3's `requiresDefaultBranchConfirmation`.
fn needs_confirm(action: StackedAction, is_default: bool) -> bool {
    is_default && action != StackedAction::Commit
}

/// T3's `resolveDefaultBranchActionDialogCopy`: title, description and continue label.
pub(crate) fn default_branch_copy(
    action: StackedAction,
    branch: &str,
    commits: bool,
) -> (String, String, String) {
    let pushes_only = matches!(action, StackedAction::Push | StackedAction::CommitPush);
    match (pushes_only, commits) {
        (true, true) => (
            t!("Commit & push to default ref?"),
            t!(
                "This action will commit and push changes on \"{branch}\". You can continue on this ref or create a feature ref and run the same action there.",
                branch = branch
            ),
            t!("Commit & push to {branch}", branch = branch),
        ),
        (true, false) => (
            t!("Push to default ref?"),
            t!(
                "This action will push local commits on \"{branch}\". You can continue on this ref or create a feature ref and run the same action there.",
                branch = branch
            ),
            t!("Push to {branch}", branch = branch),
        ),
        (false, true) => (
            t!("Commit, push & create PR from default ref?"),
            t!(
                "This action will commit, push, and create a pull request on \"{branch}\". You can continue on this ref or create a feature ref and run the same action there.",
                branch = branch
            ),
            t!("Commit, push & create PR"),
        ),
        (false, false) => (
            t!("Push & create PR from default ref?"),
            t!(
                "This action will push local commits and create a pull request on \"{branch}\". You can continue on this ref or create a feature ref and run the same action there.",
                branch = branch
            ),
            t!("Push & create PR"),
        ),
    }
}

/// T3's `resolveFeatureBranchUnavailableReason`.
pub(crate) fn feature_branch_unavailable(
    action: StackedAction,
    branch: &str,
    has_changes: bool,
) -> Option<String> {
    if !has_changes {
        return Some(t!(
            "There are no changes to commit, so a feature branch can't be named. Create a branch yourself or continue on {branch}.",
            branch = branch
        ));
    }
    if matches!(action, StackedAction::Push | StackedAction::CreatePr) {
        return Some(t!(
            "This action doesn't commit your changes, so a feature branch can't be named. Create a branch yourself or continue on {branch}.",
            branch = branch
        ));
    }
    None
}

/// T3's `formatGitActionElapsed`.
pub(crate) fn elapsed(started: f64, now: f64) -> String {
    let s = (now - started).max(0.0).floor() as u64;
    if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m {}s", s / 60, s % 60)
    }
}

/// T3's `formatDiffCount`: grouped as the user's locale groups.
pub(crate) fn count(n: u64) -> String {
    ochre_i18n::format::Formats::current().integer(n as i64)
}

/// T3's `classifyChangedFile` (`packages/shared/src/changedFileKind.ts`): the breakdown row a
/// changed file counts under.
pub(crate) fn classify(path: &str) -> &'static str {
    let path = path.replace('\\', "/");
    let mut segments: Vec<&str> = path.split('/').collect();
    let name = segments.pop().unwrap_or_default();
    let lower = name.to_lowercase();
    let dirs: Vec<String> = segments.iter().map(|s| s.to_lowercase()).collect();
    let in_dir = |set: &[&str]| dirs.iter().any(|d| set.contains(&d.as_str()));
    const GENERATED_FILES: [&str; 20] = [
        "bun.lock",
        "bun.lockb",
        "cargo.lock",
        "composer.lock",
        "deno.lock",
        "flake.lock",
        "gemfile.lock",
        "go.sum",
        "gradle.lockfile",
        "mix.lock",
        "npm-shrinkwrap.json",
        "package-lock.json",
        "packages.lock.json",
        "pipfile.lock",
        "pnpm-lock.yaml",
        "podfile.lock",
        "poetry.lock",
        "pubspec.lock",
        "uv.lock",
        "yarn.lock",
    ];
    let generated_name = lower.contains(".generated.")
        || lower.contains(".gen.")
        || lower.ends_with(".g.dart")
        || lower.ends_with(".pb.go")
        || lower.ends_with("_pb2.py")
        || lower.ends_with("_pb2_grpc.py")
        || lower.ends_with(".pb.cc")
        || lower.ends_with(".pb.h")
        || lower.ends_with(".min.js")
        || lower.ends_with(".min.css")
        || lower.ends_with(".js.map")
        || lower.ends_with(".css.map");
    if GENERATED_FILES.contains(&lower.as_str())
        || generated_name
        || in_dir(&["__generated__", "_generated", "generated"])
    {
        return "generated";
    }
    let ext_mid = |words: &[&str]| {
        let parts: Vec<&str> = lower.split('.').collect();
        parts.len() >= 3 && words.contains(&parts[parts.len() - 2])
    };
    let mock_prefix = [
        "Mock", "mock", "Mocks", "mocks", "Fixture", "fixture", "Fixtures", "fixtures", "Stub",
        "stub", "Stubs", "stubs", "Fake", "fake", "Fakes", "fakes",
    ]
    .iter()
    .any(|p| {
        name.strip_prefix(p).is_some_and(|rest| {
            rest.is_empty()
                || rest.starts_with(['-', '_', '.'])
                || rest.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        })
    });
    if lower.ends_with(".snap")
        || ext_mid(&[
            "mock", "mocks", "fixture", "fixtures", "stub", "stubs", "fake", "fakes",
        ])
        || mock_prefix
        || in_dir(&[
            "__fixtures__",
            "__mocks__",
            "__snapshots__",
            "fakes",
            "fixture",
            "fixtures",
            "mock",
            "mocks",
            "stubs",
            "testdata",
        ])
    {
        return "mocks";
    }
    let stem_suffix = |sfx: &[&str]| {
        lower
            .rsplit_once('.')
            .is_some_and(|(stem, _)| sfx.iter().any(|s| stem.ends_with(s)))
    };
    let class_test = [
        "java", "kt", "kts", "scala", "groovy", "cs", "php", "swift", "m",
    ]
    .iter()
    .any(|ext| {
        ["Test", "Tests", "Spec"]
            .iter()
            .any(|t| name.ends_with(&format!("{t}.{ext}")))
    });
    if ext_mid(&["test", "spec", "e2e", "eval", "stories"])
        || stem_suffix(&["_test", "_tests", "_spec"])
        || (lower.starts_with("test_") && lower.ends_with(".py"))
        || lower == "conftest.py"
        || lower.starts_with("vitest.setup.")
        || lower.starts_with("jest.setup.")
        || class_test
        || in_dir(&[
            "__tests__",
            "__test__",
            "cypress",
            "e2e",
            "evals",
            "spec",
            "specs",
            "test",
            "tests",
        ])
    {
        return "tests";
    }
    let docs = [".md", ".mdx", ".markdown", ".rst", ".adoc", ".txt"]
        .iter()
        .any(|e| lower.ends_with(e));
    let not_docs = lower.ends_with(".txt")
        && ["requirements", "constraints"]
            .iter()
            .any(|p| lower.starts_with(p))
        || ["cmakelists.txt", "robots.txt", "llms.txt"].contains(&lower.as_str());
    if docs && !not_docs {
        return "docs";
    }
    "code"
}

// ---- State ---------------------------------------------------------------------------------

/// An action or pull while it runs.
pub(crate) struct Running {
    pub(crate) pull: bool,
    pub(crate) label: Option<String>,
    pub(crate) output: Option<String>,
    pub(crate) started: f64,
    pub(crate) hook_started: Option<f64>,
}

pub(crate) struct CommitDialog {
    pub(crate) message: TextEdit,
    pub(crate) editing: bool,
    pub(crate) excluded: BTreeSet<String>,
}

pub(crate) struct Confirm {
    pub(crate) action: StackedAction,
    pub(crate) request: StackedRequest,
}

pub(crate) struct Publish {
    pub(crate) step: u8,
    /// Where the repository is created, and the namespaces that host offers (GitLab's).
    pub(crate) kind: ochre_wire::forge::ForgeKind,
    pub(crate) namespaces: Vec<String>,
    pub(crate) repo: TextEdit,
    pub(crate) private: bool,
    pub(crate) advanced: bool,
    pub(crate) remote: TextEdit,
    pub(crate) ssh: bool,
    pub(crate) running: bool,
    pub(crate) error: Option<String>,
    /// Name with owner, page URL, pushed branch.
    pub(crate) result: Option<(String, String, Option<String>, String)>,
}

#[derive(Default)]
pub(crate) struct GitPanel {
    pub(crate) cwd: Option<PathBuf>,
    pub(crate) status: Option<VcsStatus>,
    pub(crate) remote_at: f64,
    pub(crate) local_at: f64,
    pub(crate) loading: bool,
    pub(crate) running: Option<Running>,
    pub(crate) success: Option<(String, Option<String>, f64)>,
    pub(crate) menu: bool,
    pub(crate) commit: Option<CommitDialog>,
    pub(crate) confirm: Option<Confirm>,
    pub(crate) publish: Option<Publish>,
    pub(crate) initializing: bool,
    /// The row whose card shows while the pointer is over it (T3's tooltips).
    pub(crate) hover: Option<HoverOn>,
    /// The pull request detail the PR card shows, by number.
    pub(crate) pr_detail: Option<(u64, Option<PrDetail>)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HoverOn {
    Pr,
    Changes,
}

/// A toast in the top-right stack (T3's sonner toasts).
pub(crate) struct ToastItem {
    pub(crate) id: u64,
    pub(crate) title: String,
    pub(crate) description: Option<String>,
    pub(crate) error: bool,
    pub(crate) cta: Cta,
    /// Buttons that act on the app itself (the multiple-model send's recovery actions).
    pub(crate) actions: Vec<(String, crate::fanout::ToastAction)>,
    /// When it leaves on its own; error toasts stay until closed.
    pub(crate) until: Option<f64>,
    /// T3's `type: "loading"`: a spinner instead of an icon, closed by whoever opened it.
    pub(crate) loading: bool,
    /// An action that copies text: its label and the text.
    pub(crate) copy: Option<(String, String)>,
    /// T3's `threadRef`: the toast shows only while this thread is open.
    pub(crate) thread: Option<ochre_core::ThreadId>,
    /// An error's full text is showing (T3's "Show details").
    pub(crate) expanded: bool,
    /// The error text was copied (T3's check mark).
    pub(crate) copied: bool,
}

/// T3's `ERROR_DESCRIPTION_CLAMP_MIN_CHARS`: an error description this long is clamped.
const CLAMP_FROM: usize = 180;
/// About four lines of a toast's description.
const CLAMPED_CHARS: usize = 140;

// ---- Behavior ------------------------------------------------------------------------------

impl AppState {
    pub(crate) fn toast(
        &mut self,
        title: impl Into<String>,
        description: Option<String>,
        error: bool,
        cta: Cta,
    ) {
        self.toast_seq += 1;
        let until = (!error).then_some(self.clock + 6.0);
        self.toasts.push(ToastItem {
            id: self.toast_seq,
            title: title.into(),
            description,
            error,
            cta,
            actions: Vec::new(),
            until,
            loading: false,
            copy: None,
            thread: None,
            expanded: false,
            copied: false,
        });
    }

    /// A toast with app actions. It returns the toast's id.
    pub(crate) fn toast_with(
        &mut self,
        title: impl Into<String>,
        description: Option<String>,
        error: bool,
        actions: Vec<(String, crate::fanout::ToastAction)>,
    ) -> u64 {
        self.toast(title, description, error, Cta::None);
        if let Some(toast) = self.toasts.last_mut() {
            toast.actions = actions;
        }
        self.toast_seq
    }

    /// Opens a toast and returns its id; the caller closes it with `close_toast`.
    pub(crate) fn toast_edit(&mut self, edit: impl FnOnce(&mut ToastItem)) -> u64 {
        self.toast_seq += 1;
        let mut item = ToastItem {
            id: self.toast_seq,
            title: String::new(),
            description: None,
            error: false,
            cta: Cta::None,
            actions: Vec::new(),
            until: None,
            loading: false,
            copy: None,
            thread: None,
            expanded: false,
            copied: false,
        };
        edit(&mut item);
        self.toasts.push(item);
        self.toast_seq
    }

    pub(crate) fn close_toast(&mut self, id: u64) {
        self.toasts.retain(|t| t.id != id);
    }

    fn git_folder(&self) -> Option<PathBuf> {
        self.thread.as_ref()?;
        if self.in_scratch() {
            return None;
        }
        // One of the thread's other repositories, while its section is open.
        if let Some(target) = self.repos.target() {
            return Some(target);
        }
        self.workspace_root()
    }

    /// Loads the status for the open thread's folder (with `remote`, fetching and looking up
    /// its pull request too).
    pub(crate) fn refresh_git(&mut self, remote: bool) {
        let Some(cwd) = self.git_folder() else {
            return;
        };
        self.git.loading = true;
        self.git.local_at = self.clock;
        if remote {
            self.git.remote_at = self.clock;
        }
        let (client, root) = (self.client.clone(), self.root_for_folder(&cwd));
        self.spawn_message(async move {
            let status = client
                .call::<ochre_wire::method::VcsStatusRead>(
                    ochre_wire::source_control::StatusParams { root, remote },
                )
                .await
                .unwrap_or_default();
            Incoming::GitStatus { cwd, status }
        });
    }

    pub(crate) fn git_status_loaded(&mut self, cwd: PathBuf, status: VcsStatus) {
        self.folder_prs
            .insert(cwd.clone(), (self.clock, status.pr.clone()));
        if self.git_folder().as_ref() == Some(&cwd) {
            self.git.loading = false;
            self.git.status = Some(status);
        }
    }

    /// Keeps the status fresh: on a new folder at once, the remote half every Git fetch
    /// interval, the local half every few seconds. Returns when to look again.
    pub(crate) fn git_tick(&mut self) -> Option<f64> {
        self.refresh_one_folder_pr();
        let cwd = self.git_folder();
        if cwd != self.git.cwd {
            self.git = GitPanel {
                cwd: cwd.clone(),
                ..Default::default()
            };
            if cwd.is_some() {
                self.refresh_git(true);
            }
            return None;
        }
        cwd.as_ref()?;
        if let Some((_, _, until)) = &self.git.success
            && self.clock >= *until
        {
            self.git.success = None;
        }
        // A page without its host keeps the last answer rather than read "no repository".
        if self.git.loading || self.git.running.is_some() || self.offline() {
            return Some(self.clock + 1.0);
        }
        let interval = self.background_resolved().git_fetch_secs as f64;
        if interval > 0.0 && self.clock - self.git.remote_at >= interval && self.background_allows()
        {
            self.refresh_git(true);
        } else if self.clock - self.git.local_at >= LOCAL_SECS {
            self.refresh_git(false);
        }
        let next = [
            Some(self.git.local_at + LOCAL_SECS),
            self.git.success.as_ref().map(|s| s.2),
        ];
        next.into_iter().flatten().reduce(f64::min)
    }

    /// Drops toasts whose time is up and returns when the next one is due. T3 counts a toast's
    /// time only while the window is visible and focused, so nothing expires unseen.
    pub(crate) fn toast_tick(&mut self) -> Option<f64> {
        if !self.window_focused {
            return None;
        }
        self.toasts
            .retain(|t| t.until.is_none_or(|u| self.clock < u));
        self.toasts.iter().filter_map(|t| t.until).reduce(f64::min)
    }

    /// The window lost or regained focus: the clock on every timed toast stops and resumes.
    pub(crate) fn toasts_focus_changed(&mut self, focused: bool) {
        if !focused {
            self.extra.toasts_paused_at.get_or_insert(self.clock);
        } else if let Some(at) = self.extra.toasts_paused_at.take() {
            let away = (self.clock - at).max(0.0);
            for toast in &mut self.toasts {
                if let Some(until) = &mut toast.until {
                    *until += away;
                }
            }
        }
    }

    /// A toast about a thread: shown only while that thread is open (T3's `threadRef`).
    pub(crate) fn toast_in_thread(
        &mut self,
        title: impl Into<String>,
        description: Option<String>,
        error: bool,
    ) {
        self.toast(title, description, error, Cta::None);
        let open = self.selected.clone();
        if let Some(toast) = self.toasts.last_mut() {
            toast.thread = open;
        }
    }

    /// Looks up the pull request of one listed thread folder that has gone stale (each one
    /// every Git fetch interval), so the sidebar shows each thread's PR as T3's does.
    fn refresh_one_folder_pr(&mut self) {
        let interval = self.background_resolved().git_fetch_secs as f64;
        if interval <= 0.0 || self.folder_pr_pending || !self.background_allows() {
            return;
        }
        let stale = self
            .threads
            .iter()
            .filter(|t| !t.thread.archived)
            .filter_map(|t| {
                self.workspace_root_of(Some(&t.thread.id), None)
                    .map(|cwd| (t.thread.id.clone(), cwd))
            })
            .find(|(_, cwd)| {
                self.folder_prs
                    .get(cwd)
                    .is_none_or(|(at, _)| self.clock - at >= interval)
            });
        let Some((thread, cwd)) = stale else {
            return;
        };
        self.folder_pr_pending = true;
        self.folder_prs.insert(
            cwd.clone(),
            (
                self.clock,
                self.folder_prs.get(&cwd).and_then(|p| p.1.clone()),
            ),
        );
        let client = self.client.clone();
        self.spawn_message(async move {
            let status = client
                .call::<ochre_wire::method::VcsStatusRead>(
                    ochre_wire::source_control::StatusParams {
                        root: ochre_wire::workspace::Root::thread(Some(thread), None),
                        remote: true,
                    },
                )
                .await
                .unwrap_or_default();
            Incoming::FolderPr { cwd, pr: status.pr }
        });
    }

    /// The open thread's branch pull request, unless another thread of its checkout linked it.
    pub(crate) fn branch_pr(&self) -> Option<&ochre_wire::github::PullRequest> {
        let pr = self.git.status.as_ref()?.pr.as_ref()?;
        let here = self.thread.as_ref().map(|t| &t.summary.thread);
        (!here.is_some_and(|t| pr_linked_elsewhere(&self.threads, t, &pr.url, pr.number)))
            .then_some(pr)
    }

    /// The pointer entered or left the PR or Changes row: its card shows while it is over it,
    /// and the PR card loads the pull request's detail once (T3 reads it on hover).
    pub(crate) fn git_hover(&mut self, on: HoverOn, over: bool) {
        if !over {
            if self.git.hover == Some(on) {
                self.git.hover = None;
            }
            return;
        }
        self.git.hover = Some(on);
        if on != HoverOn::Pr {
            return;
        }
        let (Some(cwd), Some(number)) = (self.git_folder(), self.branch_pr().map(|p| p.number))
        else {
            return;
        };
        if self
            .git
            .pr_detail
            .as_ref()
            .is_some_and(|(n, _)| *n == number)
        {
            return;
        }
        self.git.pr_detail = Some((number, None));
        let (client, root) = (self.client.clone(), self.root_for_folder(&cwd));
        self.spawn_message(async move {
            let detail = client
                .call::<ochre_wire::method::PrDetailRead>(
                    ochre_wire::source_control::DetailParams { root, number },
                )
                .await
                .ok();
            Incoming::PrDetail { number, detail }
        });
    }

    pub(crate) fn pr_detail_loaded(&mut self, number: u64, detail: Option<PrDetail>) {
        if self
            .git
            .pr_detail
            .as_ref()
            .is_some_and(|(n, _)| *n == number)
        {
            self.git.pr_detail = Some((number, detail));
        }
    }

    fn busy(&self) -> bool {
        self.git.running.is_some()
    }

    /// The quick action button.
    pub(crate) fn run_quick(&mut self) {
        let q = quick_action(self.git.status.as_ref(), self.busy());
        match q.kind {
            QuickKind::Run(action) => self.request_git_action(action, StackedRequest::default()),
            QuickKind::Pull => self.git_pull(),
            QuickKind::Publish => self.open_publish(),
            QuickKind::Hint => self.toast(q.label, q.hint, false, Cta::None),
        }
    }

    /// An action, after T3's default-branch confirmation where it asks for one.
    pub(crate) fn request_git_action(&mut self, action: StackedAction, request: StackedRequest) {
        let is_default = self
            .git
            .status
            .as_ref()
            .is_some_and(|s| s.local.is_default_ref);
        if needs_confirm(action, is_default) && !request.feature_branch {
            self.git.confirm = Some(Confirm { action, request });
            return;
        }
        self.start_git_action(action, request);
    }

    fn start_git_action(&mut self, action: StackedAction, request: StackedRequest) {
        let Some(cwd) = self.git_folder() else {
            return;
        };
        self.git.menu = false;
        self.git.success = None;
        self.git.running = Some(Running {
            pull: false,
            label: None,
            output: None,
            started: self.clock,
            hook_started: None,
        });
        let client = self.client.clone();
        let thread = self.selected.clone();
        let root = self.root_for_folder(&cwd);
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let message = request.commit_message.clone();
        self.spawn_message(async move {
            let result = client
                .call_with_progress::<ochre_wire::method::GitActionRun, ActionProgress>(
                    ochre_wire::source_control::ActionRunParams {
                        root,
                        thread_id: thread,
                        action,
                        request,
                    },
                    move |p| {
                        if sender.send(Incoming::GitProgress(p)).is_ok() {
                            wake();
                        }
                    },
                )
                .await
                .map_err(|error| match error {
                    ochre_client::ClientError::Wire(wire) if wire.code == "git-action" => wire
                        .data
                        .and_then(|data| serde_json::from_value::<ActionError>(data).ok())
                        .unwrap_or(ActionError {
                            phase: None,
                            message: wire.message,
                            created_branch: None,
                        }),
                    other => ActionError {
                        phase: None,
                        message: other.message(),
                        created_branch: None,
                    },
                });
            Incoming::GitDone { result, message }
        });
    }

    pub(crate) fn git_progress(&mut self, p: ActionProgress) {
        let clock = self.clock;
        let Some(run) = &mut self.git.running else {
            return;
        };
        match p {
            ActionProgress::Phase { label, .. } => {
                run.label = Some(label);
                run.started = clock;
                run.hook_started = None;
            }
            ActionProgress::HookStarted { .. } => run.hook_started = Some(clock),
            ActionProgress::HookOutput { text } => {
                let t = text.trim();
                if !t.is_empty() {
                    run.output = Some(t.chars().take(500).collect());
                }
            }
            ActionProgress::HookFinished { .. } | ActionProgress::Started { .. } => {}
        }
    }

    pub(crate) fn git_done(
        &mut self,
        result: Result<ActionResult, ActionError>,
        message: Option<String>,
    ) {
        self.git.running = None;
        match result {
            Ok(r) => {
                // T3 shows the result in place of the quick action, a new PR as "Created PR".
                let (title, description) = if r.pr_status.as_deref() == Some("created") {
                    (t!("Created PR"), None)
                } else {
                    (r.title, r.description)
                };
                self.git.success = Some((title, description, self.clock + SUCCESS_SECS));
            }
            Err(e) => {
                // T3 puts a typed message back for the retry.
                if let Some(m) = message {
                    let mut edit = TextEdit::default();
                    edit.replace_text(m);
                    self.git.commit = Some(CommitDialog {
                        message: edit,
                        editing: false,
                        excluded: BTreeSet::new(),
                    });
                }
                self.toast_in_thread(t!("Action failed"), Some(e.message), true);
            }
        }
        self.refresh_git(true);
    }

    pub(crate) fn git_pull(&mut self) {
        let Some(cwd) = self.git_folder() else {
            return;
        };
        self.git.menu = false;
        self.git.running = Some(Running {
            pull: true,
            label: None,
            output: None,
            started: self.clock,
            hook_started: None,
        });
        let (client, root) = (self.client.clone(), self.root_for_folder(&cwd));
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::VcsPull>(root)
                .await
                .map_err(|e| crate::client_calls::engine_text(&e));
            Incoming::GitPulled(result)
        });
    }

    pub(crate) fn git_pulled(&mut self, result: Result<ochre_wire::git::PullOutcome, String>) {
        self.git.running = None;
        match result {
            Ok(p) => {
                let (title, description) = if p.pulled {
                    (
                        &t!("Pulled"),
                        match &p.upstream {
                            Some(u) => {
                                t!("Updated {ref_name} from {u}", ref_name = p.ref_name, u = u)
                            }
                            None => t!("Updated {ref} from upstream", ref = p.ref_name),
                        },
                    )
                } else {
                    (
                        &t!("Already up to date"),
                        t!("{ref} is already synchronized.", ref = p.ref_name),
                    )
                };
                self.git.success =
                    Some((title.into(), Some(description), self.clock + SUCCESS_SECS));
            }
            Err(e) => self.toast_in_thread(t!("Pull failed"), Some(e), true),
        }
        self.refresh_git(true);
    }

    pub(crate) fn git_init(&mut self) {
        let Some(cwd) = self.git_folder() else {
            return;
        };
        self.git.initializing = true;
        let (client, root) = (self.client.clone(), self.root_for_folder(&cwd));
        self.spawn_message(async move {
            Incoming::GitInit(
                client
                    .call::<ochre_wire::method::VcsInit>(root)
                    .await
                    .map(|_| ())
                    .map_err(|e| crate::client_calls::engine_text(&e)),
            )
        });
    }

    pub(crate) fn git_initialized(&mut self, result: Result<(), String>) {
        self.git.initializing = false;
        if let Err(e) = result {
            self.toast_in_thread(t!("Git initialization failed"), Some(e), true);
        }
        self.sync_refs(true);
        self.refresh_git(true);
    }

    pub(crate) fn open_commit_dialog(&mut self, tx: &mut Tx) {
        self.git.menu = false;
        self.git.commit = Some(CommitDialog {
            message: TextEdit::default(),
            editing: false,
            excluded: BTreeSet::new(),
        });
        tx.focus_when_shown("git-commit-message", false);
    }

    /// The dialog's Commit or "Commit on new branch".
    pub(crate) fn submit_commit(&mut self, feature_branch: bool) {
        let Some(dialog) = self.git.commit.take() else {
            return;
        };
        let files = self.git.status.as_ref().map(|s| &s.local.files);
        let selected: Option<Vec<String>> = (!dialog.excluded.is_empty()).then(|| {
            files
                .map(|f| {
                    f.iter()
                        .filter(|f| !dialog.excluded.contains(&f.path))
                        .map(|f| f.path.clone())
                        .collect()
                })
                .unwrap_or_default()
        });
        let message = dialog.message.text.trim().to_owned();
        self.start_git_action(
            StackedAction::Commit,
            StackedRequest {
                commit_message: (!message.is_empty()).then_some(message),
                feature_branch,
                files: selected,
            },
        );
    }

    pub(crate) fn confirm_default(&mut self, feature_branch: bool) {
        let Some(c) = self.git.confirm.take() else {
            return;
        };
        let mut request = c.request;
        request.feature_branch = feature_branch;
        self.start_git_action(c.action, request);
    }

    pub(crate) fn run_cta(&mut self, cta: &Cta, tx: &mut Tx) {
        match cta {
            Cta::OpenPr { url, .. } => {
                self.open_link(url, false, tx);
            }
            Cta::RunAction { action, .. } => {
                self.request_git_action(*action, StackedRequest::default())
            }
            Cta::None => {}
        }
    }

    pub(crate) fn open_publish(&mut self) {
        self.git.menu = false;
        let mut remote = TextEdit::default();
        remote.replace_text("origin");
        self.git.publish = Some(Publish {
            step: 0,
            kind: ochre_wire::forge::ForgeKind::GitHub,
            namespaces: vec![],
            repo: TextEdit::default(),
            private: true,
            advanced: false,
            remote,
            ssh: true,
            running: false,
            error: None,
            result: None,
        });
        // The hosts' logins say which can publish; the list may be from before a sign-in.
        self.scan_scm_hosts();
        self.load_publish_host();
    }

    /// The hosts were read: a host that is not signed in gives way to one that is (T3's
    /// `firstReadyPublishProvider`).
    pub(crate) fn publish_hosts_loaded(&mut self) {
        use ochre_wire::forge::ForgeKind::{GitHub, GitLab};
        let Some((step, kind)) = self.git.publish.as_ref().map(|p| (p.step, p.kind)) else {
            return;
        };
        if step == 0
            && (publish_hint(self, kind).is_some() || !offered(self, kind))
            && let Some(ready) = [GitHub, GitLab]
                .into_iter()
                .find(|k| offered(self, *k) && publish_hint(self, *k).is_none())
        {
            self.pick_publish_host(ready);
        }
    }

    /// The signed-in account (it names the owner) and, for GitLab, the namespaces to pick from.
    fn load_publish_host(&mut self) {
        let Some(cwd) = self.git_folder() else {
            return;
        };
        let Some(kind) = self.git.publish.as_ref().map(|p| p.kind) else {
            return;
        };
        let params = ochre_wire::source_control::PublishHostParams {
            root: self.root_for_folder(&cwd),
            provider: kind,
        };
        let (client, client2, params2) = (self.client.clone(), self.client.clone(), params.clone());
        self.spawn_message(async move {
            let login = client
                .call::<ochre_wire::method::PublishLogin>(params)
                .await
                .ok()
                .and_then(|answer| answer.login);
            Incoming::GitLogin(login)
        });
        if kind == ochre_wire::forge::ForgeKind::GitLab {
            self.spawn_message(async move {
                Incoming::GitNamespaces(
                    client2
                        .call::<ochre_wire::method::PublishNamespaces>(params2)
                        .await
                        .map(|answer| answer.namespaces)
                        .unwrap_or_default(),
                )
            });
        }
    }

    pub(crate) fn pick_publish_host(&mut self, kind: ochre_wire::forge::ForgeKind) {
        if let Some(p) = &mut self.git.publish {
            if p.kind == kind {
                return;
            }
            p.kind = kind;
            p.repo = TextEdit::default();
            p.namespaces.clear();
        }
        self.load_publish_host();
    }

    /// Puts the namespace picked in front of the repository's name.
    pub(crate) fn pick_publish_namespace(&mut self, namespace: &str) {
        if let Some(p) = &mut self.git.publish {
            let name = p.repo.text.rsplit('/').next().unwrap_or("").to_owned();
            p.repo.replace_text(format!("{namespace}/{name}"));
        }
    }

    pub(crate) fn publish_namespaces_loaded(&mut self, list: Vec<String>) {
        let folder = self
            .git_folder()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        if let Some(p) = &mut self.git.publish {
            // The first namespace is the account's own; the repository starts there.
            if p.repo.text.is_empty()
                && let Some(first) = list.first()
            {
                p.repo.replace_text(format!("{first}/{folder}"));
            }
            p.namespaces = list;
        }
    }

    pub(crate) fn github_login_loaded(&mut self, login: Option<String>) {
        let folder = self
            .git_folder()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        if let (Some(p), Some(login)) = (&mut self.git.publish, login)
            && p.repo.text.is_empty()
        {
            p.repo.replace_text(format!("{login}/{folder}"));
        }
    }

    pub(crate) fn publish_repository(&mut self) {
        let Some(cwd) = self.git_folder() else {
            return;
        };
        let Some(p) = &mut self.git.publish else {
            return;
        };
        let Some((owner, name)) = p.repo.text.trim().rsplit_once('/') else {
            return;
        };
        let (owner, name) = (owner.trim().to_owned(), name.trim().to_owned());
        let remote = Some(p.remote.text.trim().to_owned())
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| "origin".into());
        let (private, ssh, kind) = (p.private, p.ssh, p.kind);
        p.running = true;
        p.error = None;
        let (client, root) = (self.client.clone(), self.root_for_folder(&cwd));
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::VcsPublish>(ochre_wire::source_control::PublishParams {
                    root,
                    provider: kind,
                    owner,
                    name,
                    private,
                    remote: remote.clone(),
                    ssh,
                })
                .await
                .map(|done| {
                    (
                        done.repository.name_with_owner,
                        done.repository.url,
                        done.pushed,
                        remote,
                    )
                })
                .map_err(|e| crate::client_calls::engine_text(&e));
            Incoming::GitPublished(result)
        });
    }

    pub(crate) fn published(
        &mut self,
        result: Result<(String, String, Option<String>, String), String>,
    ) {
        if let Some(p) = &mut self.git.publish {
            p.running = false;
            match result {
                Ok(r) => {
                    p.result = Some(r);
                    p.step = 2;
                }
                Err(e) => p.error = Some(e),
            }
        }
        self.refresh_git(true);
    }
}

// ---- View ----------------------------------------------------------------------------------

/// How the checkout's host words a change request.
fn git_term(state: &AppState) -> ochre_i18n::wording::Term {
    ochre_i18n::wording::Term::of_hosts([state
        .git
        .status
        .as_ref()
        .is_some_and(|s| s.forge == Some(ochre_wire::forge::ForgeKind::GitLab))])
}

fn quick_icon(q: &QuickAction) -> &'static Icon {
    match &q.kind {
        QuickKind::Run(StackedAction::Commit) => &icons::GIT_COMMIT,
        QuickKind::Run(StackedAction::Push | StackedAction::CommitPush) | QuickKind::Publish => {
            &icons::CLOUD_UPLOAD
        }
        QuickKind::Run(StackedAction::CreatePr | StackedAction::CommitPushPr) => &icons::GITHUB,
        QuickKind::Pull => &icons::CLOUD_DOWNLOAD,
        QuickKind::Hint => &icons::INFO,
    }
}

pub(crate) fn pr_glyph(pr: &PullRequest) -> (&'static Icon, Color) {
    pr_icon(pr)
}

/// "PR #n - Open": T3's sidebar status lead.
pub(crate) fn pr_lead(pr: &PullRequest) -> String {
    format!("PR #{} - {}", pr.number, state_word(pr))
}

fn pr_icon(pr: &PullRequest) -> (&'static Icon, Color) {
    match (pr.state, pr.is_draft) {
        (PrState::Open, true) => (&icons::GIT_PR_DRAFT, crate::theme::color("#a1a1aa")),
        (PrState::Open, false) => (&icons::GIT_PR, crate::theme::color("#6ee7b7")),
        (PrState::Closed, _) => (&icons::GIT_PR_CLOSED, crate::theme::color("#fca5a5")),
        (PrState::Merged, _) => (&icons::GIT_MERGE, crate::theme::color("#c4b5fd")),
    }
}

fn state_word(pr: &PullRequest) -> String {
    match (pr.state, pr.is_draft) {
        (PrState::Open, true) => t!("Draft", context = "pull request state"),
        (PrState::Open, false) => jsx!("Open"),
        (PrState::Closed, _) => t!("Closed"),
        (PrState::Merged, _) => t!("Merged", context = "pull request state"),
    }
}

/// The sidebar's PR glyph tooltip lead: "PR #n - Open".
pub(crate) fn pr_tooltip(pr: &PullRequest) -> String {
    format!("PR #{} - {} | {}", pr.number, state_word(pr), pr.title)
}

fn panel_row(key: &'static str) -> El {
    row()
        .key(key)
        .w_full()
        .h(32.0)
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
}

fn row_label(t: String, color: Color, kit: &Kit) -> El {
    text(t)
        .font(kit.ty.ui_medium)
        .color(color)
        .truncate()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
}

/// The version control rows under the branch: the branch's pull request, the actions control
/// and the Changes row; "Initialize Git" outside a repository.
pub(crate) fn details_rows(state: &AppState, kit: &Kit) -> Option<El> {
    // The folder's own controls give way while one of the other repositories is open, which
    // the one control follows. A plain folder that holds repositories is not asked to become
    // one itself.
    let own = if state.repos.target().is_some() {
        None
    } else {
        rows(state, kit, !state.thread_spans_repositories())
    };
    let sections = crate::repositories_ui::details_sections(state, kit);
    match (own, sections) {
        (None, None) => None,
        (own, sections) => Some(col().w_full().children(own).children(sections)),
    }
}

/// The git controls of the repository an open section names.
pub(crate) fn section_rows(state: &AppState, kit: &Kit) -> Option<El> {
    rows(state, kit, false)
}

fn rows(state: &AppState, kit: &Kit, offer_init: bool) -> Option<El> {
    ochre_i18n::wording::scoped(git_term(state), || rows_scoped(state, kit, offer_init))
}

fn rows_scoped(state: &AppState, kit: &Kit, offer_init: bool) -> Option<El> {
    state.thread.as_ref()?;
    if state.in_scratch() {
        return None;
    }
    let st = state.git.status.as_ref();
    let hover = kit.c.text_base.alpha(0.08);
    // An open repository section is a repository whatever the thread's own folder is.
    let own_folder_is_git = state.is_git_folder() || state.repos.target().is_some();
    if st.is_some_and(|s| !s.is_repo) || !own_folder_is_git {
        // Without its host a page does not know; it must not say "no repository".
        if !offer_init || state.offline() {
            return None;
        }
        return Some(
            panel_row("git-init")
                .role("button")
                .label(jsx!("Initialize Git"))
                .focusable(true)
                .hover(hover)
                .opacity(if state.git.initializing { 0.64 } else { 1.0 })
                .on_press(|state: &mut AppState| {
                    if !state.git.initializing {
                        state.git_init();
                    }
                })
                .child(glyph(&icons::GIT_BRANCH_PLUS, 16.0, kit.c.text_muted))
                .child(row_label(
                    if state.git.initializing {
                        jsx!("Initializing...")
                    } else {
                        jsx!("Initialize Git")
                    },
                    kit.c.text_base.alpha(0.8),
                    kit,
                )),
        );
    }
    let st = st?;
    // T3 keeps the control quiet for a thread with no work yet.
    let quiet = state.thread.as_ref().is_some_and(|t| t.turns.is_empty())
        && !st.local.has_working_tree_changes;
    let mut rows = col().key("git-rows").w_full();
    // A pull request another thread of this checkout linked is left to that thread.
    let pr = state.branch_pr();
    if let Some(pr) = pr {
        let (icon, color) = pr_icon(pr);
        let url = pr.url.clone();
        let watched = crate::pr_watch_ui::link_for(state, &pr.url)
            .filter(|l| l.watch.is_some() && pr.state == PrState::Open);
        rows = rows.child(
            panel_row("git-pr")
                .role("link")
                .label(t!(
                    "Pull request #{number}, {state_word}: {title}",
                    number = pr.number,
                    state_word = state_word(pr),
                    title = pr.title
                ))
                .focusable(true)
                .hover(hover)
                .on_hover_change(|state: &mut AppState, over, _tx: &mut Tx| {
                    state.git_hover(HoverOn::Pr, over)
                })
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.open_link(&url, false, tx);
                })
                .child(glyph(icon, 16.0, color))
                .child(row_label(
                    format!("#{}: {}", pr.number, pr.title),
                    kit.c.text_base.alpha(0.8),
                    kit,
                ))
                .children(
                    watched.map(|l| crate::pr_watch_ui::watch_eye("git-pr-watch".into(), l, kit)),
                ),
        );
    }
    if let Some(linked) = crate::pr_watch_ui::linked_rows(state, kit, pr.map(|p| p.url.as_str())) {
        rows = rows.child(linked);
    }
    if quiet {
        return Some(rows);
    }
    let appearance = &state.settings.appearance;
    if crate::details_items::visible(appearance, "gitActions") {
        rows = rows.child(control(state, st, kit));
    }
    if let Some(changes) = st
        .changes
        .as_ref()
        .filter(|_| crate::details_items::visible(appearance, "changes"))
    {
        let base = match &changes.base_ref {
            Some(b) => t!("vs {ref}", ref = b),
            None => t!("Uncommitted"),
        };
        let colored = |n: u64, c: Color| if n > 0 { c } else { kit.c.text_muted };
        rows = rows.child(
            panel_row("git-changes")
                .role("button")
                .label(t!("Changes {base}", base = base))
                .focusable(true)
                .hover(hover)
                .on_hover_change(|state: &mut AppState, over, _tx: &mut Tx| {
                    state.git_hover(HoverOn::Changes, over)
                })
                .on_press_tx(|state: &mut AppState, tx: &mut Tx| state.toggle_diff_panel(tx))
                .child(glyph(&icons::FILE_DIFF, 16.0, kit.c.text_muted))
                .child(
                    text(t!("Changes"))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base.alpha(0.8)),
                )
                .child(
                    text(base)
                        .font(kit.ty.ui)
                        .color(kit.c.text_muted)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    text(format!("+{}", count(changes.insertions)))
                        .font(kit.ty.mono)
                        .color(colored(changes.insertions, kit.c.success.fg)),
                )
                .child(
                    text(format!("-{}", count(changes.deletions)))
                        .font(kit.ty.mono)
                        .color(colored(changes.deletions, kit.c.danger.fg)),
                ),
        );
    }
    Some(rows)
}

/// The split button: the quick action (or progress, or the last success) and the menu chevron.
fn control(state: &AppState, st: &VcsStatus, kit: &Kit) -> El {
    let hover = kit.c.text_base.alpha(0.08);
    let busy = state.git.running.is_some();
    let q = quick_action(Some(st), busy);
    let primary = if let Some(run) = &state.git.running {
        let status = run.label.clone().unwrap_or_else(|| {
            if run.pull {
                t!("Pulling latest changes...")
            } else {
                t!("Starting source control action...")
            }
        });
        let started = if run.pull {
            run.started
        } else {
            run.hook_started.unwrap_or(run.started)
        };
        col()
            .key("git-progress")
            .role("status")
            .label(status.clone())
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .px(10.0)
            .py(6.0)
            .gap(2.0)
            .child(
                row()
                    .w_full()
                    .gap(10.0)
                    .center_y()
                    .child(Spinner::new().size(14.0).color(kit.c.text_muted).build(kit))
                    .child(row_label(status, kit.c.text_base.alpha(0.8), kit))
                    .child(
                        text(elapsed(started, state.clock))
                            .font(kit.ty.small)
                            .color(kit.c.text_muted),
                    ),
            )
            .children(run.output.clone().filter(|_| !run.pull).map(|o| {
                text(o.clone())
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .help(o)
                    .truncate()
                    .w_full()
                    .pl(26.0)
            }))
    } else if let Some((title, description, _)) = &state.git.success {
        col()
            .key("git-success")
            .role("status")
            .label(title.clone())
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .px(10.0)
            .py(6.0)
            .gap(2.0)
            .child(
                row()
                    .w_full()
                    .gap(10.0)
                    .center_y()
                    .child(glyph(&icons::CHECK, 16.0, kit.c.success.fg))
                    .child(row_label(title.clone(), kit.c.text_base.alpha(0.8), kit)),
            )
            .children(description.clone().map(|d| {
                text(d.clone())
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .help(d)
                    .truncate()
                    .w_full()
                    .pl(26.0)
            }))
    } else {
        let disabled = q.disabled;
        let reason = q.hint.clone().filter(|_| disabled);
        row()
            .key("git-quick")
            .role("button")
            .label(q.label.clone())
            .help(reason.unwrap_or_else(|| q.label.clone()))
            .focusable(true)
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .h(tap(32.0))
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(8.0)
            .hover(hover)
            .on_press(|state: &mut AppState| state.run_quick())
            .child(glyph(quick_icon(&q), 16.0, kit.c.text_muted))
            .child(row_label(
                q.label.clone(),
                if disabled {
                    kit.c.text_muted
                } else {
                    kit.c.text_base.alpha(0.8)
                },
                kit,
            ))
    };
    let menu_items = menu_items(Some(st), busy);
    let usable = st.local.ref_name.is_some() && st.behind > 0
        || menu_items.iter().any(|i| !i.disabled)
        || !st.local.has_primary_remote;
    let open = state.git.menu;
    let mut group = row()
        .key("git-actions")
        .role("group")
        .label(t!("Git actions"))
        .w_full()
        .radius(8.0)
        .fill(if open || busy {
            hover
        } else {
            Color::TRANSPARENT
        })
        .child(primary);
    if !busy {
        group = group.child(
            el().key("git-menu-trigger")
                .role("button")
                .label(t!("Git action options"))
                .help(t!("Git action options"))
                .focusable(usable)
                .size(tap(32.0), tap(32.0))
                .center()
                .radius(8.0)
                .fill(if open { hover } else { Color::TRANSPARENT })
                .hover(hover)
                .opacity(if usable { 1.0 } else { 0.5 })
                .on_press(move |state: &mut AppState| {
                    if usable {
                        state.git.menu = !state.git.menu;
                        if state.git.menu {
                            state.refresh_git(true);
                        }
                    }
                })
                .child(glyph(&icons::CHEVRON_DOWN, 16.0, kit.c.text_muted)),
        );
    }
    group
}

fn menu(state: &AppState, kit: &Kit) -> El {
    ochre_i18n::wording::scoped(git_term(state), || menu_scoped(state, kit))
}

fn menu_scoped(state: &AppState, kit: &Kit) -> El {
    let st = state.git.status.as_ref();
    let busy = state.git.running.is_some();
    let mut list = col().key("git-menu").w(268.0).padding(4.0).gap(1.0);
    for item in menu_items(st, busy) {
        let icon: &'static Icon = match item.id {
            MenuId::Commit => &icons::GIT_COMMIT,
            MenuId::Push => &icons::CLOUD_UPLOAD,
            MenuId::Pr => &icons::GITHUB,
        };
        let reason = menu_disabled_reason(&item, st, busy);
        let id = item.id;
        list = list.child(
            row()
                .key(match id {
                    MenuId::Commit => "git-menu-commit",
                    MenuId::Push => "git-menu-push",
                    MenuId::Pr => "git-menu-pr",
                })
                .role("menuitem")
                .label(&item.label)
                .help(reason.unwrap_or_default())
                .w_full()
                .h(tap(32.0))
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.sm)
                .hover(if item.disabled {
                    Color::TRANSPARENT
                } else {
                    kit.c.text_base.alpha(0.09)
                })
                .focusable(!item.disabled)
                .opacity(if item.disabled { 0.5 } else { 1.0 })
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    if item.disabled {
                        return;
                    }
                    match id {
                        MenuId::Commit => state.open_commit_dialog(tx),
                        MenuId::Push => {
                            state.request_git_action(StackedAction::Push, StackedRequest::default())
                        }
                        MenuId::Pr => state
                            .request_git_action(StackedAction::CreatePr, StackedRequest::default()),
                    }
                })
                .child(glyph(icon, 16.0, kit.c.text_muted))
                .child(text(item.label).font(kit.ty.ui).color(kit.c.text_base)),
        );
    }
    // T3's "Offer when adding or publishing a project": a host turned off is not offered.
    let any_host = offered(state, ochre_wire::forge::ForgeKind::GitHub)
        || offered(state, ochre_wire::forge::ForgeKind::GitLab);
    if any_host && st.is_some_and(|s| !s.local.has_primary_remote) {
        list = list.child(
            row()
                .key("git-menu-publish")
                .role("menuitem")
                .label(jsx!("Publish repository..."))
                .w_full()
                .h(tap(32.0))
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.sm)
                .hover(kit.c.text_base.alpha(0.09))
                .focusable(true)
                .on_press(|state: &mut AppState| state.open_publish())
                .child(glyph(&icons::CLOUD_UPLOAD, 16.0, kit.c.text_muted))
                .child(
                    text(jsx!("Publish repository..."))
                        .font(kit.ty.ui)
                        .color(kit.c.text_base),
                ),
        );
    }
    let notice = |t: &str, c: Color| {
        text(t.to_owned())
            .font(kit.ty.small)
            .color(c)
            .wrap()
            .w_full()
            .px(8.0)
            .py(6.0)
    };
    if let Some(st) = st {
        if st.local.ref_name.is_none() {
            list = list.child(notice(
                &t!("Detached HEAD: create and check out a branch to enable push and pull request actions."),
                kit.c.warning.fg,
            ));
        } else if st.behind > 0 && !st.local.has_working_tree_changes && st.ahead == 0 {
            list = list.child(notice(
                &jsx!("Behind upstream. Pull/rebase first."),
                kit.c.warning.fg,
            ));
        }
    }
    list
}

/// The menu, dialogs and toasts, in the overlay layer.
pub(crate) fn overlay(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let menu_from = overlays.len();
    if state.git.menu {
        overlays.push(
            el().key("git-menu-dismiss")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .on_press(|state: &mut AppState| state.git.menu = false)
                .a11y_hidden(),
        );
        overlays.push(popover::anchored(
            kit,
            popover::raised(kit, menu(state, kit), kit.radius.lg),
            "git-actions",
            Placement::BottomStart,
            4.0,
        ));
    }
    state.browser.track(overlays, menu_from, "git-menu", false);
    let part = |overlays: &mut Vec<El>,
                id: &'static str,
                modal: bool,
                build: fn(&AppState, &Kit, &mut Vec<El>)| {
        let from = overlays.len();
        build(state, kit, overlays);
        state.browser.track(overlays, from, id, modal);
    };
    part(overlays, "git-hover-cards", false, hover_cards);
    part(overlays, "git-commit-dialog", true, commit_dialog);
    part(overlays, "git-confirm-dialog", true, confirm_dialog);
    part(overlays, "git-publish-dialog", true, publish_dialog);
    part(overlays, "toasts", false, toasts);
}

/// T3's `ChangeBreakdownGrid`: a row per kind of changed file with lines added and removed,
/// then a rule and the total when given.
fn breakdown_grid<'a>(
    files: impl Iterator<Item = (&'a str, u64, u64)>,
    total: Option<(u64, u64)>,
    kit: &Kit,
) -> El {
    let mut sums: Vec<(&str, String, u64, u64)> = [
        ("code", t!("Code")),
        ("tests", t!("Tests", context = "kind of changed file")),
        ("mocks", t!("Mocks", context = "kind of changed file")),
        (
            "generated",
            t!("Generated", context = "kind of changed file"),
        ),
        ("docs", jsx!("Docs")),
    ]
    .into_iter()
    .map(|(k, l)| (k, l, 0, 0))
    .collect();
    for (path, a, d) in files {
        let kind = classify(path);
        if let Some(s) = sums.iter_mut().find(|s| s.0 == kind) {
            s.2 += a;
            s.3 += d;
        }
    }
    let line = |label: &str, a: u64, d: u64| {
        row()
            .gap(16.0)
            .center_y()
            .child(
                text(label.to_owned())
                    .font(kit.ty.small)
                    .color(kit.c.text_base.alpha(0.75))
                    .w(72.0),
            )
            .child(
                row().w(56.0).justify_end().child(
                    text(format!("+{}", count(a)))
                        .font(kit.ty.mono)
                        .color(kit.c.success.fg),
                ),
            )
            .child(
                row().w(56.0).justify_end().child(
                    text(format!("-{}", count(d)))
                        .font(kit.ty.mono)
                        .color(kit.c.danger.fg),
                ),
            )
    };
    let mut grid = col().gap(4.0).py(2.0);
    for (_, label, a, d) in &sums {
        if a + d > 0 {
            grid = grid.child(line(label, *a, *d));
        }
    }
    if let Some((a, d)) = total {
        grid = grid
            .child(el().w(232.0).h(1.0).fill(kit.c.border_muted))
            .child(line(&jsx!("Total"), a, d));
    }
    grid
}

/// The PR row's card (T3's pull request tooltip) and the Changes row's breakdown, while hovered.
fn hover_cards(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    ochre_i18n::wording::scoped(git_term(state), || hover_cards_scoped(state, kit, overlays))
}

fn hover_cards_scoped(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(on) = state.git.hover else {
        return;
    };
    let Some(st) = state.git.status.as_ref() else {
        return;
    };
    let muted = kit.c.text_base.alpha(0.75);
    let (body, anchor, placement) = match on {
        HoverOn::Changes => {
            let Some(c) = st
                .changes
                .as_ref()
                .filter(|c| c.insertions + c.deletions > 0)
            else {
                return;
            };
            (
                breakdown_grid(
                    c.files
                        .iter()
                        .map(|f| (f.path.as_str(), f.insertions, f.deletions)),
                    Some((c.insertions, c.deletions)),
                    kit,
                )
                .padding(8.0),
                "git-changes",
                Placement::BottomStart,
            )
        }
        HoverOn::Pr => {
            let Some(pr) = state.branch_pr() else {
                return;
            };
            let detail = state
                .git
                .pr_detail
                .as_ref()
                .filter(|(n, _)| *n == pr.number)
                .and_then(|(_, d)| d.as_ref());
            let (icon, color) = pr_icon(pr);
            let line = |i: &'static Icon, c: Color, t: String| {
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(glyph(i, 12.0, c))
                    .child(
                        text(t)
                            .font(kit.ty.small)
                            .color(muted)
                            .truncate()
                            .shrink()
                            .min_w(0.0),
                    )
            };
            let mut card = col()
                .w(300.0)
                .px(4.0)
                .py(8.0)
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .child(
                            text(pr.title.clone())
                                .font(kit.ty.small_medium)
                                .color(kit.c.text_base)
                                .truncate()
                                .shrink()
                                .min_w(0.0),
                        )
                        .child(
                            text(format!("#{}", pr.number))
                                .font(kit.ty.small)
                                .color(kit.c.text_muted),
                        ),
                )
                .child(line(icon, color, state_word(pr)))
                .child(line(
                    &icons::GIT_BRANCH,
                    kit.c.text_muted,
                    format!("{} ← {}", pr.base_ref, pr.head_ref),
                ));
            if let Some(d) = detail {
                if pr.state == PrState::Open && !d.checks.is_empty() {
                    let (i, c) = match checks_state(&d.checks) {
                        "failing" => (&icons::CLOSE, kit.c.danger.fg),
                        "pending" => (&icons::CLOCK, kit.c.warning.fg),
                        _ => (&icons::CHECK, kit.c.success.fg),
                    };
                    card = card.child(line(i, c, describe_checks(&d.checks)));
                }
                if pr.is_draft && d.conflicting {
                    card = card.child(
                        row()
                            .gap(8.0)
                            .child(glyph(&icons::ALERT, 12.0, kit.c.danger.fg))
                            .child(
                                text(t!(
                                    "Merge conflicts with {base_ref}",
                                    base_ref = pr.base_ref
                                ))
                                .font(kit.ty.small)
                                .color(kit.c.danger.fg)
                                .wrap(),
                            ),
                    );
                }
                card = card.child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(glyph(&icons::FILE_DIFF, 12.0, kit.c.text_muted))
                        .child(
                            text(format!(
                                "{} {}",
                                count(d.changed_files),
                                if d.changed_files == 1 {
                                    "file"
                                } else {
                                    "files"
                                }
                            ))
                            .font(kit.ty.small)
                            .color(muted),
                        )
                        .child(
                            text(format!("+{}", count(d.additions)))
                                .font(kit.ty.mono)
                                .color(kit.c.success.fg),
                        )
                        .child(
                            text(format!("-{}", count(d.deletions)))
                                .font(kit.ty.mono)
                                .color(kit.c.danger.fg),
                        ),
                );
                if d.additions + d.deletions > 0 && !d.files.is_empty() {
                    card = card.child(row().pl(20.0).child(breakdown_grid(
                        d.files.iter().map(|(p, a, r)| (p.as_str(), *a, *r)),
                        None,
                        kit,
                    )));
                }
            }

            (card, "git-pr", Placement::TopStart)
        }
    };
    overlays.push(popover::anchored(
        kit,
        popover::raised(
            kit,
            body.key("git-hover-card").role("tooltip"),
            kit.radius.lg,
        ),
        anchor,
        placement,
        4.0,
    ));
}

/// T3's `classifyPullRequestChecks`.
fn checks_state(checks: &[CheckStatus]) -> &'static str {
    if checks
        .iter()
        .any(|c| matches!(c, CheckStatus::Failure | CheckStatus::Cancelled))
    {
        "failing"
    } else if checks
        .iter()
        .any(|c| matches!(c, CheckStatus::Pending | CheckStatus::ActionRequired))
    {
        "pending"
    } else {
        "passing"
    }
}

/// T3's `describePullRequestChecks`.
pub(crate) fn describe_checks(checks: &[CheckStatus]) -> String {
    if checks.is_empty() {
        return t!("No checks reported");
    }
    let total = checks.len();
    let n = |f: &dyn Fn(&CheckStatus) -> bool| checks.iter().filter(|c| f(c)).count();
    let failed = n(&|c| matches!(c, CheckStatus::Failure | CheckStatus::Cancelled));
    let pending = n(&|c| *c == CheckStatus::Pending);
    let action = n(&|c| *c == CheckStatus::ActionRequired);
    let passed = n(&|c| *c == CheckStatus::Success);
    let mut parts = Vec::new();
    if pending > 0 {
        parts.push(t!(
            "{pending} of {total} running",
            pending = pending,
            total = total
        ));
    }
    if action > 0 {
        parts.push(t!(
            "{actionRequired} of {total} awaiting action",
            actionRequired = action,
            total = total
        ));
    }
    if failed > 0 {
        parts.push(if parts.is_empty() {
            t!(
                "{failed} of {total} failing",
                failed = failed,
                total = total
            )
        } else {
            t!("{failed} failed", failed = failed)
        });
    }
    if parts.is_empty() {
        return if passed == total {
            t!("All checks passed")
        } else {
            t!(
                "{passed} of {total} passing",
                passed = passed,
                total = total
            )
        };
    }
    parts.join(" · ")
}

fn commit_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    ochre_i18n::wording::scoped(git_term(state), || {
        commit_dialog_scoped(state, kit, overlays)
    })
}

fn commit_dialog_scoped(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(dialog) = &state.git.commit else {
        return;
    };
    let st = state.git.status.as_ref();
    let files = st.map(|s| s.local.files.clone()).unwrap_or_default();
    let selected: Vec<_> = files
        .iter()
        .filter(|f| !dialog.excluded.contains(&f.path))
        .collect();
    let folder = state
        .git_folder()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let branch = st
        .and_then(|s| s.local.ref_name.clone())
        .unwrap_or_else(|| t!("(detached HEAD)"));
    let is_default = st.is_some_and(|s| s.local.is_default_ref);
    let close = |state: &mut AppState| state.git.commit = None;
    let fact = |label: &str, value: El| {
        row()
            .w_full()
            .gap(8.0)
            .child(
                text(label.to_owned())
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .w(64.0),
            )
            .child(value)
    };
    let mut file_list = col()
        .key("git-commit-files")
        .w_full()
        .max_h(200.0)
        .scroll(rune::ScrollSpec::default());
    if files.is_empty() {
        file_list = file_list.child(
            text(jsx!("none", context = "no files"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
    }
    for f in &files {
        let excluded = dialog.excluded.contains(&f.path);
        let path = f.path.clone();
        let toggle_path = f.path.clone();
        let open_path = f.path.clone();
        let mut r = row()
            .key(format!("git-commit-file-{}", f.path))
            .w_full()
            .h(26.0)
            .gap(8.0)
            .center_y()
            .px(4.0)
            .radius(6.0);
        if dialog.editing {
            r = r.child(
                el().role("checkbox")
                    .label(t!("Include {path}", path = f.path))
                    .checked(!excluded)
                    .focusable(true)
                    .size(14.0, 14.0)
                    .radius(3.0)
                    .border(1.0, kit.c.border_muted)
                    .fill(if excluded {
                        Color::TRANSPARENT
                    } else {
                        kit.c.text_accent
                    })
                    .on_press(move |state: &mut AppState| {
                        if let Some(d) = &mut state.git.commit
                            && !d.excluded.remove(&toggle_path)
                        {
                            d.excluded.insert(toggle_path.clone());
                        }
                    }),
            );
        }
        r = r
            .child(
                text(f.path.clone())
                    .font(kit.ty.small)
                    .color(if excluded {
                        kit.c.text_muted
                    } else {
                        kit.c.text_base
                    })
                    .truncate_head()
                    .role("button")
                    .label(t!("Open {path} in editor", path = path))
                    .help(t!("Open {path} in editor", path = path))
                    .focusable(true)
                    .cursor(rune::Cursor::Pointer)
                    .on_press(move |state: &mut AppState| state.open_file(&open_path, None))
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .children(if excluded {
                vec![
                    text(jsx!("Excluded"))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                ]
            } else {
                vec![
                    text(format!("+{}", count(f.insertions)))
                        .font(kit.ty.mono)
                        .color(kit.c.success.fg),
                    text("/").font(kit.ty.mono).color(kit.c.text_muted),
                    text(format!("-{}", count(f.deletions)))
                        .font(kit.ty.mono)
                        .color(kit.c.danger.fg),
                ]
            });
        let _ = path;
        file_list = file_list.child(r);
    }
    let (ins, del) = selected
        .iter()
        .fold((0, 0), |(i, d), f| (i + f.insertions, d + f.deletions));
    let files_title = if selected.len() == files.len() {
        t!("Files")
    } else {
        t!(
            "Files ({selected} of {files})",
            selected = selected.len(),
            files = files.len()
        )
    };
    let all = dialog.excluded.is_empty();
    let none_selected = selected.is_empty();
    let header = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .children(dialog.editing.then(|| {
            el().key("git-commit-all")
                .role("checkbox")
                .label(t!("Include all files"))
                .checked(all)
                .focusable(true)
                .size(14.0, 14.0)
                .radius(3.0)
                .border(1.0, kit.c.border_muted)
                .fill(if all {
                    kit.c.text_accent
                } else {
                    Color::TRANSPARENT
                })
                .on_press(|state: &mut AppState| {
                    let files: Vec<String> = state
                        .git
                        .status
                        .as_ref()
                        .map(|s| s.local.files.iter().map(|f| f.path.clone()).collect())
                        .unwrap_or_default();
                    if let Some(d) = &mut state.git.commit {
                        if d.excluded.is_empty() {
                            d.excluded = files.into_iter().collect();
                        } else {
                            d.excluded.clear();
                        }
                    }
                })
        }))
        .child(
            text(files_title)
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .grow(1.0),
        )
        .child(
            Button::new(if dialog.editing {
                t!("Done")
            } else {
                jsx!("Edit")
            })
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(|state: &mut AppState| {
                if let Some(d) = &mut state.git.commit {
                    d.editing = !d.editing;
                }
            })
            .build(kit)
            .key("git-commit-edit"),
        );
    let card = col()
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_muted)
        .child(fact(
            &jsx!("Folder"),
            text(folder).font(kit.ty.small).color(kit.c.text_base),
        ))
        .child(fact(
            &t!("Branch"),
            row()
                .gap(6.0)
                .child(text(branch).font(kit.ty.small).color(kit.c.text_base))
                .children(is_default.then(|| {
                    text(jsx!("Default branch"))
                        .font(kit.ty.small)
                        .color(kit.c.warning.fg)
                })),
        ))
        .child(header)
        .child(file_list)
        .child(
            row()
                .gap(6.0)
                .child(
                    text(format!("+{}", count(ins)))
                        .font(kit.ty.mono)
                        .color(kit.c.success.fg),
                )
                .child(
                    text(format!("-{}", count(del)))
                        .font(kit.ty.mono)
                        .color(kit.c.danger.fg),
                ),
        );
    let body = col()
        .w_full()
        .px(16.0)
        .gap(12.0)
        .child(card)
        .child(
            text(jsx!("Commit message (optional)"))
                .font(kit.ty.small_medium)
                .color(kit.c.text_base),
        )
        .child(
            TextArea::new(&dialog.message)
                .label(jsx!("Commit message (optional)"))
                .placeholder(t!("Leave empty to auto-generate"))
                .width(None)
                .auto_grow(3, 8)
                .on_edit(|state: &mut AppState| {
                    &mut state
                        .git
                        .commit
                        .get_or_insert_with(|| CommitDialog {
                            message: TextEdit::default(),
                            editing: false,
                            excluded: BTreeSet::new(),
                        })
                        .message
                })
                .on_key(|state: &mut AppState, event, _tx: &mut Tx| {
                    if event.key == Key::Escape {
                        state.git.commit = None;
                        return true;
                    }
                    false
                })
                .build(kit)
                .key("git-commit-message"),
        );
    let can_feature = st.is_some_and(|s| s.local.ref_name.is_some());
    let footer = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .center_y()
        .child(el().grow(1.0))
        .child(
            Button::new(t!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(close)
                .build(kit),
        )
        .child(
            Button::new(jsx!("Commit on new branch"))
                .variant(ButtonVariant::Outline)
                .disabled(!can_feature || none_selected)
                .on_press(|state: &mut AppState| state.submit_commit(true))
                .build(kit)
                .key("git-commit-new-branch"),
        )
        .child(
            Button::new(t!("Commit", context = "verb, git action"))
                .disabled(none_selected)
                .on_press(|state: &mut AppState| state.submit_commit(false))
                .build(kit)
                .key("git-commit-submit"),
        );
    Dialog::new("git-commit", t!("Commit changes"))
        .description(t!(
            "Review and confirm your commit. Leave the message blank to auto-generate one."
        ))
        .width(480.0)
        .fit()
        .open(true)
        .on_close(close)
        .child(body)
        .child(footer)
        .build(kit, overlays);
}

fn confirm_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(c) = &state.git.confirm else {
        return;
    };
    let st = state.git.status.as_ref();
    let branch = st
        .and_then(|s| s.local.ref_name.clone())
        .unwrap_or_default();
    let commits =
        c.action.commits_changes() && st.is_some_and(|s| s.local.has_working_tree_changes);
    let (title, description, continue_label) = default_branch_copy(c.action, &branch, commits);
    let unavailable = feature_branch_unavailable(
        c.action,
        &branch,
        st.is_some_and(|s| s.local.has_working_tree_changes),
    );
    let close = |state: &mut AppState| state.git.confirm = None;
    let footer = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(
            Button::new(jsx!("Abort"))
                .variant(ButtonVariant::Ghost)
                .on_press(close)
                .build(kit),
        )
        .child(el().grow(1.0))
        .child(
            Button::new(continue_label)
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.confirm_default(false))
                .build(kit)
                .key("git-confirm-continue"),
        )
        .child(
            Button::new(jsx!("Check out feature branch & continue"))
                .disabled(unavailable.is_some())
                .help(unavailable.unwrap_or_default())
                .on_press(|state: &mut AppState| state.confirm_default(true))
                .build(kit)
                .key("git-confirm-feature"),
        );
    Dialog::new("git-confirm", title)
        .description(description)
        .width(520.0)
        .fit()
        .open(true)
        .on_close(close)
        .child(footer)
        .build(kit, overlays);
}

/// T3's "Offer when adding or publishing a project" of a host.
fn offered(state: &AppState, kind: ochre_wire::forge::ForgeKind) -> bool {
    let host = match kind {
        ochre_wire::forge::ForgeKind::GitLab => "gitlab.com",
        _ => "github.com",
    };
    state
        .settings
        .offered_scm
        .get(host)
        .copied()
        .unwrap_or(true)
}

/// Why nothing can be published to `kind` now; `None` when it can, or is not known yet (T3's
/// `getPublishProviderReadiness`).
fn publish_hint(state: &AppState, kind: ochre_wire::forge::ForgeKind) -> Option<String> {
    use ochre_wire::scm_hosts::Provider;
    let provider = match kind {
        ochre_wire::forge::ForgeKind::GitLab => Provider::GitLab,
        _ => Provider::GitHub,
    };
    let hosts = state.extra.scm.list.as_ref()?;
    let ready = hosts
        .iter()
        .any(|h| h.provider == provider && h.authenticated());
    (!ready).then(|| {
        t!(
            "{provider} is not authenticated. Open Settings -> Source control & issues for setup guidance.",
            provider = kind.label()
        )
    })
}

fn publish_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    use ochre_wire::forge::ForgeKind::{GitHub, GitLab};
    let Some(p) = &state.git.publish else {
        return;
    };
    let close = |state: &mut AppState| state.git.publish = None;
    let steps = [&t!("Provider"), &t!("Repository"), &t!("Summary")];
    let stepper = row()
        .w_full()
        .px(16.0)
        .pb(8.0)
        .gap(12.0)
        .children(steps.iter().enumerate().map(|(i, s)| {
            text(format!("{}. {s}", i + 1))
                .font(kit.ty.small_medium)
                .color(if i as u8 == p.step {
                    kit.c.text_base
                } else {
                    kit.c.text_muted
                })
        }));
    let body = match p.step {
        0 => {
            let radio = |key: &'static str,
                         label: &'static str,
                         kind: ochre_wire::forge::ForgeKind,
                         icon: &'static Icon| {
                if let Some(hint) = publish_hint(state, kind) {
                    return row()
                        .key(key)
                        .label(label)
                        .w_full()
                        .padding(12.0)
                        .gap(10.0)
                        .center_y()
                        .radius(kit.radius.md)
                        .border(1.0, kit.c.border_muted)
                        .child(glyph(icon, 18.0, kit.c.icon_faint))
                        .child(
                            text(label)
                                .font(kit.ty.ui_medium)
                                .color(kit.c.text_muted)
                                .grow(1.0),
                        )
                        .child(
                            crate::pr_detail::xs_button(
                                format!("{key}-setup"),
                                None,
                                jsx!("Setup Required"),
                                crate::pr_detail::Tone::Warning,
                                kit,
                            )
                            .help(hint)
                            .on_press(|state: &mut AppState| {
                                state.git.publish = None;
                                state.settings_page =
                                    crate::settings_view::page_index("Source control");
                                state.open_settings();
                            }),
                        );
                }
                row()
                    .key(key)
                    .role("radio")
                    .label(label)
                    .checked(p.kind == kind)
                    .focusable(true)
                    .w_full()
                    .padding(12.0)
                    .gap(10.0)
                    .center_y()
                    .radius(kit.radius.md)
                    .border(
                        1.0,
                        if p.kind == kind {
                            kit.c.text_accent
                        } else {
                            kit.c.border_muted
                        },
                    )
                    .on_press(move |state: &mut AppState| state.pick_publish_host(kind))
                    .child(glyph(icon, 18.0, kit.c.text_base))
                    .child(text(label).font(kit.ty.ui_medium).color(kit.c.text_base))
            };
            col()
                .w_full()
                .px(16.0)
                .gap(8.0)
                .children(
                    offered(state, GitHub)
                        .then(|| radio("git-publish-github", "GitHub", GitHub, &icons::GITHUB)),
                )
                .children(
                    offered(state, GitLab)
                        .then(|| radio("git-publish-gitlab", "GitLab", GitLab, &icons::GITLAB)),
                )
        }
        1 => {
            let card = |key: &'static str, label: &str, desc: &str, on: bool, private: bool| {
                col()
                    .key(key)
                    .role("radio")
                    .label(label)
                    .checked(on)
                    .focusable(true)
                    .grow(1.0)
                    .padding(12.0)
                    .gap(2.0)
                    .radius(kit.radius.md)
                    .border(
                        1.0,
                        if on {
                            kit.c.text_accent
                        } else {
                            kit.c.border_muted
                        },
                    )
                    .on_press(move |state: &mut AppState| {
                        if let Some(p) = &mut state.git.publish {
                            p.private = private;
                        }
                    })
                    .child(text(label).font(kit.ty.ui_medium).color(kit.c.text_base))
                    .child(text(desc).font(kit.ty.small).color(kit.c.text_muted))
            };
            let mut c = col()
                .w_full()
                .px(16.0)
                .gap(10.0)
                .child(
                    text(t!("Repository"))
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base),
                )
                .child(
                    crate::broadcast::TextInput::new(&p.repo)
                        .label(t!("Repository"))
                        .placeholder(match p.kind {
                            ochre_wire::forge::ForgeKind::GitLab => "group/project",
                            _ => "owner/repo",
                        })
                        .width(None)
                        .on_edit(|state: &mut AppState| {
                            &mut state.git.publish.as_mut().expect("publish").repo
                        })
                        .build(kit)
                        .key("git-publish-repo"),
                )
                .child(
                    text(ochre_wire::source_control::publish_host(p.kind))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                )
                .children((!p.namespaces.is_empty()).then(|| {
                    let current = p
                        .repo
                        .text
                        .rsplit_once('/')
                        .map(|(o, _)| o.to_owned())
                        .unwrap_or_default();
                    crate::settings_view::owned_select(
                        kit,
                        "git-publish-namespace",
                        &t!("Namespace"),
                        p.namespaces
                            .iter()
                            .map(|n| (n.clone(), n.clone()))
                            .collect(),
                        current,
                        |state: &mut AppState, id: &str| state.pick_publish_namespace(id),
                    )
                }))
                .child(
                    text(jsx!("Visibility"))
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base),
                )
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(card(
                            "git-publish-private",
                            &t!("Private"),
                            &t!("Only invited people"),
                            p.private,
                            true,
                        ))
                        .child(card(
                            "git-publish-public",
                            &t!("Public"),
                            &t!("Anyone on the web"),
                            !p.private,
                            false,
                        )),
                )
                .child(
                    row()
                        .key("git-publish-advanced")
                        .role("button")
                        .label(t!("Advanced"))
                        .focusable(true)
                        .gap(6.0)
                        .center_y()
                        .on_press(|state: &mut AppState| {
                            if let Some(p) = &mut state.git.publish {
                                p.advanced = !p.advanced;
                            }
                        })
                        .child(glyph(
                            if p.advanced {
                                &icons::CHEVRON_DOWN
                            } else {
                                &icons::CHEVRON_RIGHT
                            },
                            14.0,
                            kit.c.text_muted,
                        ))
                        .child(
                            text(t!("Advanced"))
                                .font(kit.ty.small_medium)
                                .color(kit.c.text_muted),
                        ),
                );
            if p.advanced {
                let proto = |label: &'static str, ssh: bool| {
                    let on = p.ssh == ssh;
                    row()
                        .key(if ssh {
                            "git-publish-ssh"
                        } else {
                            "git-publish-https"
                        })
                        .role("radio")
                        .label(label)
                        .checked(on)
                        .focusable(true)
                        .px(10.0)
                        .h(tap(28.0))
                        .center_y()
                        .radius(kit.radius.sm)
                        .fill(if on {
                            kit.c.layer_03
                        } else {
                            Color::TRANSPARENT
                        })
                        .on_press(move |state: &mut AppState| {
                            if let Some(p) = &mut state.git.publish {
                                p.ssh = ssh;
                            }
                        })
                        .child(text(label).font(kit.ty.small).color(kit.c.text_base))
                };
                c = c
                    .child(
                        text(t!("Remote", context = "machine location"))
                            .font(kit.ty.small_medium)
                            .color(kit.c.text_base),
                    )
                    .child(
                        crate::broadcast::TextInput::new(&p.remote)
                            .label(t!("Remote", context = "machine location"))
                            .placeholder("origin")
                            .width(None)
                            .on_edit(|state: &mut AppState| {
                                &mut state.git.publish.as_mut().expect("publish").remote
                            })
                            .build(kit)
                            .key("git-publish-remote"),
                    )
                    .child(
                        text(jsx!("Protocol"))
                            .font(kit.ty.small_medium)
                            .color(kit.c.text_base),
                    )
                    .child(
                        row()
                            .gap(4.0)
                            .child(proto("SSH", true))
                            .child(proto("HTTPS", false)),
                    );
            }
            if p.running {
                c = c.child(
                    text(t!(
                        "Publishing repository to {provider}...",
                        provider = p.kind.label()
                    ))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
                );
            }
            if let Some(e) = &p.error {
                c = c.child(
                    col()
                        .key("git-publish-error")
                        .role("alert")
                        .w_full()
                        .padding(10.0)
                        .radius(kit.radius.md)
                        .fill(kit.c.danger.bg)
                        .child(
                            text(jsx!("Publish failed"))
                                .font(kit.ty.small_medium)
                                .color(kit.c.danger.fg),
                        )
                        .child(
                            text(e.clone())
                                .font(kit.ty.small)
                                .color(kit.c.danger.fg)
                                .wrap(),
                        ),
                );
            }
            c
        }
        _ => match &p.result {
            Some((name, url, pushed, remote)) => {
                let url = url.clone();
                col()
                    .w_full()
                    .px(16.0)
                    .gap(8.0)
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(glyph(&icons::CHECK, 18.0, kit.c.success.fg))
                            .child(
                                text(if pushed.is_some() { t!("Repository published") } else { t!("Repository created") })
                                    .font(kit.ty.ui_medium)
                                    .color(kit.c.text_base),
                            ),
                    )
                    .child(
                        text(match pushed {
                            Some(b) => t!("{branch} is now live on {provider}.", branch = b, provider = p.kind.label()),
                            None => t!("Remote \"{remote}\" is set up. Make a commit and push it to share your code.", remote = remote),
                        })
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .wrap(),
                    )
                    .child(text(name.clone()).font(kit.ty.mono).color(kit.c.text_base))
                    .child(
                        Button::new(t!("Open on {provider}", provider = p.kind.label()))
                            .variant(ButtonVariant::Outline)
                            .on_press_tx(move |_: &mut AppState, tx: &mut Tx| {
                                let _ = tx.open_url(&url);
                            })
                            .build(kit),
                    )
            }
            None => col().px(16.0).child(
                text(jsx!("Publish result unavailable."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            ),
        },
    };
    let valid = p
        .repo
        .text
        .trim()
        .split_once('/')
        .is_some_and(|(o, n)| !o.trim().is_empty() && !n.trim().is_empty());
    let mut footer = row().w_full().padding(16.0).gap(8.0).center_y();
    match p.step {
        0 => {
            footer = footer
                .child(
                    Button::new(t!("Cancel"))
                        .variant(ButtonVariant::Outline)
                        .on_press(close)
                        .build(kit),
                )
                .child(el().grow(1.0))
                .child(
                    Button::new(jsx!("Next"))
                        .disabled(publish_hint(state, p.kind).is_some())
                        .on_press(|state: &mut AppState| {
                            if let Some(p) = &mut state.git.publish {
                                p.step = 1;
                            }
                        })
                        .build(kit)
                        .key("git-publish-next"),
                );
        }
        1 => {
            footer = footer
                .child(
                    Button::new(t!("Back"))
                        .variant(ButtonVariant::Outline)
                        .disabled(p.running)
                        .on_press(|state: &mut AppState| {
                            if let Some(p) = &mut state.git.publish {
                                p.step = 0;
                            }
                        })
                        .build(kit),
                )
                .child(el().grow(1.0))
                .child(
                    Button::new(if p.running {
                        jsx!("Publishing...")
                    } else {
                        t!("Publish")
                    })
                    .disabled(!valid || p.running)
                    .on_press(|state: &mut AppState| state.publish_repository())
                    .build(kit)
                    .key("git-publish-submit"),
                );
        }
        _ => {
            footer = footer.child(el().grow(1.0)).child(
                Button::new(t!("Done"))
                    .on_press(close)
                    .build(kit)
                    .key("git-publish-done"),
            );
        }
    }
    Dialog::new("git-publish", t!("Publish repository"))
        .description(t!(
            "Pick where to host it, then point us at a repo to push to."
        ))
        .width(480.0)
        .fit()
        .open(true)
        .on_close(close)
        .child(stepper)
        .child(body)
        .child(footer)
        .build(kit, overlays);
}

fn toasts(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    if state.toasts.is_empty() {
        return;
    }
    let mut region = col()
        .key("toast-region")
        .role("region")
        .label(t!("Notifications"))
        .pin(None, Some(16.0), Some(16.0), None)
        .gap(12.0);
    for t in &state.toasts {
        // T3: a toast about a thread shows only while that thread is open.
        if t.thread
            .as_ref()
            .is_some_and(|x| state.selected.as_ref() != Some(x))
        {
            continue;
        }
        let id = t.id;
        let long_error = t.error
            && t.description
                .as_ref()
                .is_some_and(|d| d.chars().count() >= CLAMP_FROM);
        let mut toast = rune_kit::Toast::new(format!("toast-{id}"), t.title.clone())
            .on_close(move |state: &mut AppState| state.toasts.retain(|x| x.id != id));
        toast = if t.loading {
            toast.lead(Spinner::new().size(16.0).color(kit.c.icon_muted).build(kit))
        } else if t.error {
            toast.lead(glyph(&icons::ALERT, 16.0, kit.c.danger.fg))
        } else {
            toast.lead(glyph(&icons::INFO, 16.0, kit.c.icon_muted))
        };
        if let Some(d) = &t.description {
            if long_error && t.expanded {
                // The full text is in the panel below.
            } else if long_error {
                let clamped: String = d.chars().take(CLAMPED_CHARS).collect();
                toast = toast.description(format!("{}…", clamped.trim_end()));
            } else {
                toast = toast.description(d.clone());
            }
        }
        let cta = t.cta.clone();
        let label = match &cta {
            Cta::OpenPr { label, .. } | Cta::RunAction { label, .. } => Some(label.clone()),
            Cta::None => None,
        };
        if let Some(label) = label {
            toast = toast.action(
                kit,
                &label,
                true,
                move |state: &mut AppState, tx: &mut Tx| {
                    state.toasts.retain(|x| x.id != id);
                    state.run_cta(&cta, tx);
                },
            );
        }
        for (index, (label, action)) in t.actions.iter().enumerate() {
            let action = action.clone();
            toast = toast.action(
                kit,
                label,
                index == 0,
                move |state: &mut AppState, tx: &mut Tx| state.run_toast_action(&action, id, tx),
            );
        }
        if let Some((label, text)) = t.copy.clone() {
            toast = toast.action(
                kit,
                &label,
                true,
                move |state: &mut AppState, tx: &mut Tx| {
                    state.toasts.retain(|x| x.id != id);
                    let command = text.clone();
                    tx.copy_then(text.clone(), move |state: &mut AppState, result, _| {
                        if result.is_err() {
                            state.toast(
                                t!("Could not copy. Type {command} instead.", command = command),
                                None,
                                true,
                                Cta::None,
                            );
                        }
                    });
                },
            );
        }
        let mut built = toast.build(kit);
        if t.error
            && let Some(description) = t.description.clone()
        {
            built = built.child(error_extras(
                kit,
                id,
                &description,
                long_error,
                t.expanded,
                t.copied,
            ));
        }
        region = region.child(built);
    }
    overlays.push(region);
}

/// An error toast's "Show details" / "Hide details" toggle, its full text, and "Copy error".
fn error_extras(
    kit: &Kit,
    id: u64,
    description: &str,
    long: bool,
    expanded: bool,
    copied: bool,
) -> El {
    let label = if copied {
        t!("Copied error")
    } else {
        t!("Copy error")
    };
    let text_to_copy = description.to_owned();
    let copy = crate::view::icon_action_tx(
        if copied { &icons::CHECK } else { &icons::COPY },
        label,
        kit,
        move |state: &mut AppState, tx: &mut Tx| {
            tx.copy(text_to_copy.clone());
            if let Some(t) = state.toasts.iter_mut().find(|t| t.id == id) {
                t.copied = true;
            }
        },
    )
    .key(format!("toast-{id}-copy"));
    let mut bar = row().w_full().pl(28.0).center_y().justify_between();
    if long {
        bar = bar.child(
            row()
                .key(format!("toast-{id}-details"))
                .role("button")
                .label(if expanded {
                    t!("Hide details")
                } else {
                    t!("Show details")
                })
                .focusable(true)
                .gap(4.0)
                .center_y()
                .child(glyph(
                    if expanded {
                        &icons::CHEVRON_UP
                    } else {
                        &icons::CHEVRON_DOWN
                    },
                    14.0,
                    kit.c.icon_muted,
                ))
                .child(
                    text(if expanded {
                        t!("Hide details")
                    } else {
                        t!("Show details")
                    })
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
                )
                .on_press(move |state: &mut AppState| {
                    if let Some(t) = state.toasts.iter_mut().find(|t| t.id == id) {
                        t.expanded = !t.expanded;
                    }
                }),
        );
    } else {
        bar = bar.child(el());
    }
    let mut column = col().w_full().gap(6.0);
    if long && expanded {
        column = column.child(
            col()
                .key(format!("toast-{id}-text"))
                .w_full()
                .max_h(160.0)
                .pl(28.0)
                .scroll(rune::ScrollSpec::default())
                .child(
                    text(description)
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .wrap()
                        .w_full(),
                ),
        );
    }
    column.child(bar.child(copy))
}

trait Commits {
    fn commits_changes(self) -> bool;
}

impl Commits for StackedAction {
    fn commits_changes(self) -> bool {
        matches!(
            self,
            StackedAction::Commit | StackedAction::CommitPush | StackedAction::CommitPushPr
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ochre_wire::git::LocalStatus;

    fn status(f: impl FnOnce(&mut VcsStatus)) -> VcsStatus {
        let mut s = VcsStatus {
            is_repo: true,
            forge: Some(ochre_wire::forge::ForgeKind::GitHub),
            local: LocalStatus {
                ref_name: Some("feature".into()),
                has_primary_remote: true,
                ..Default::default()
            },
            ..Default::default()
        };
        f(&mut s);
        s
    }

    #[test]
    fn quick_actions_follow_t3() {
        let changes = status(|s| s.local.has_working_tree_changes = true);
        assert_eq!(
            quick_action(Some(&changes), false).label,
            "Commit, push & PR"
        );
        let on_default = status(|s| {
            s.local.has_working_tree_changes = true;
            s.local.is_default_ref = true;
        });
        assert_eq!(
            quick_action(Some(&on_default), false).label,
            "Commit & push"
        );
        let ahead = status(|s| s.ahead = 2);
        assert_eq!(quick_action(Some(&ahead), false).label, "Push & create PR");
        let behind = status(|s| {
            s.has_upstream = true;
            s.behind = 1;
        });
        assert_eq!(quick_action(Some(&behind), false).kind, QuickKind::Pull);
        let no_remote = status(|s| s.local.has_primary_remote = false);
        assert_eq!(
            quick_action(Some(&no_remote), false).label,
            "Publish repository"
        );
        // Tracking a local branch is no remote to push to (T3's #61715).
        let local_tracking = |f: fn(&mut VcsStatus)| {
            status(|s| {
                s.local.has_primary_remote = false;
                s.has_upstream = true;
                s.ahead = 1;
                f(s);
            })
        };
        for st in [
            local_tracking(|_| {}),
            local_tracking(|s| {
                s.ahead = 0;
                s.ahead_of_default = Some(1);
            }),
        ] {
            assert_eq!(quick_action(Some(&st), false).label, "Publish repository");
        }
        let changed = local_tracking(|s| s.local.has_working_tree_changes = true);
        assert_eq!(quick_action(Some(&changed), false).label, "Commit");
        let diverged = status(|s| {
            s.has_upstream = true;
            s.ahead = 1;
            s.behind = 1;
        });
        assert_eq!(quick_action(Some(&diverged), false).label, "Sync ref");
        assert_eq!(
            quick_action(None, true).hint.as_deref(),
            Some("Git action in progress.")
        );
    }

    #[test]
    fn a_shared_checkouts_pull_request_is_left_to_the_thread_that_linked_it() {
        let url = "https://github.com/pingdotgg/t3code/pull/42";
        let thread = |id: &str, linked: bool, worktree: bool| {
            let mut t = crate::side_chat_ui::tests::fixture(id);
            t.side_chat = None;
            if linked {
                t.pull_requests.push(ochre_core::PullRequestLink {
                    url: url.into(),
                    host: "github.com".into(),
                    repository: "pingdotgg/t3code".into(),
                    number: 42,
                    linked_at: 0,
                    state: None,
                    title: None,
                    watch: None,
                    ended_watch: None,
                });
            }
            if worktree {
                t.worktree = Some(ochre_core::WorktreeRef {
                    path: "/worktrees/feature".into(),
                    branch: "feature".into(),
                    ..Default::default()
                });
            }
            t
        };
        let elsewhere = |target: &ochre_core::Thread, other: &ochre_core::Thread| {
            let all: Vec<_> = [target, other]
                .map(|t| {
                    crate::relationships_ui::tests::summary(
                        t.clone(),
                        ochre_core::ThreadActivity::Idle,
                    )
                })
                .into();
            pr_linked_elsewhere(&all, target, url, 42)
        };
        let owner = thread("owner", true, false);
        let bystander = thread("bystander", false, false);
        assert!(elsewhere(&bystander, &owner));
        assert!(!elsewhere(&owner, &bystander));
        assert!(!elsewhere(&bystander, &thread("third", false, false)));
        assert!(!elsewhere(&thread("tree", false, true), &owner));
        let mut other = owner.clone();
        other.project_id = ochre_core::ProjectId::from("other");
        assert!(!elsewhere(&bystander, &other));
    }

    #[test]
    fn menus_and_reasons_follow_t3() {
        let clean = status(|s| s.has_upstream = true);
        let items = menu_items(Some(&clean), false);
        assert_eq!(
            items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(),
            ["Commit", "Push", "Create PR"]
        );
        assert_eq!(
            menu_disabled_reason(&items[0], Some(&clean), false).as_deref(),
            Some("Worktree is clean. Make changes before committing.")
        );
        assert_eq!(
            menu_disabled_reason(&items[1], Some(&clean), false).as_deref(),
            Some("No local commits to push.")
        );
        let (title, _, cont) = default_branch_copy(StackedAction::CommitPush, "main", true);
        assert_eq!(
            (title.as_str(), cont.as_str()),
            ("Commit & push to default ref?", "Commit & push to main")
        );
    }

    #[test]
    fn checks_are_described_like_t3() {
        use CheckStatus::*;
        assert_eq!(describe_checks(&[]), "No checks reported");
        assert_eq!(describe_checks(&[Success, Success]), "All checks passed");
        assert_eq!(describe_checks(&[Success, Pending]), "1 of 2 running");
        assert_eq!(
            describe_checks(&[Failure, Pending, Success]),
            "1 of 3 running · 1 failed"
        );
        assert_eq!(describe_checks(&[Failure, Success]), "1 of 2 failing");
        assert_eq!(describe_checks(&[Success, Skipped]), "1 of 2 passing");
    }

    #[test]
    fn files_are_classified_like_t3() {
        assert_eq!(classify("Cargo.lock"), "generated");
        assert_eq!(classify("src/__mocks__/x.ts"), "mocks");
        assert_eq!(classify("src/a.test.ts"), "tests");
        assert_eq!(classify("FooTest.java"), "tests");
        assert_eq!(classify("Latest.java"), "code");
        assert_eq!(classify("README.md"), "docs");
        assert_eq!(classify("requirements.txt"), "code");
        assert_eq!(count(1234567), "1,234,567");
        assert_eq!(elapsed(0.0, 65.0), "1m 5s");
    }
}
