//! The folder a worktree thread of a multi-repository project works in (T3's
//! `workspace/TaskFolders.ts`): the project folder and each chosen repository at the same
//! relative places, every repository on the thread's branch. Plain files of the project folder
//! are linked, not copied. A project may lay the folder out itself with the `create` and `remove`
//! commands of its `t3.json`, which run only as approved (see [`approvals`]).
//!
//! Everything here blocks (git, file system, the project's commands); callers run it on a
//! blocking thread. The record of what a folder holds lives on the thread
//! ([`ochre_core::WorktreeRef::task_folder`]), not here.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ochre_core::{ProjectId, TaskFolder, TaskFolderRepository, TrackedFolder};
use serde::{Deserialize, Serialize};

use crate::workspace_folders::{
    clean, is_repository, is_within, parse_gitmodules_paths, real_path, resolve,
};

pub use ochre_wire::task_folders::{DEFAULT_REPOSITORIES_MAX, LayoutKind, relative};
/// A layout command has ten minutes.
pub const LAYOUT_COMMAND_TIMEOUT: Duration = Duration::from_secs(600);
const BRANCH_NAME_ATTEMPTS: usize = 50;
/// Each worktree is a checkout: enough at once to finish four repositories together.
const REPOSITORY_CONCURRENCY: usize = 4;

/// What a new task folder will hold, decided before anything is created.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub project_id: ProjectId,
    pub project_root: PathBuf,
    pub project_is_repository: bool,
    pub anchor: PathBuf,
    /// The tracked Git folders that get a worktree.
    pub repositories: Vec<TrackedFolder>,
    /// Every tracked Git folder. None is linked into a plain project folder: a link is the
    /// original.
    pub tracked_repositories: Vec<PathBuf>,
}

/// One checkout of a task folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkout {
    pub worktree_path: PathBuf,
    /// The checkout this is a worktree of.
    pub repository_path: PathBuf,
}

/// What removing a task folder did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Removal {
    pub removed: Vec<PathBuf>,
    /// What stayed, with why.
    pub kept: Vec<(PathBuf, String)>,
}

/// Who is asking for a worktree, as far as the project's own commands go: whether a person
/// approved the command's text and whether policy allows it are not the caller's to answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    Permitted,
    /// A link paired below full access, a scheduled task or a client without the terminal.
    RequestNotPermitted,
    /// An agent below Full access: its own commands wait for a person, so the project's do not
    /// run for it either.
    AgentBelowFullAccess,
}

/// Decides, each time a layout command's turn comes, whether it may run.
#[derive(Clone)]
pub struct LayoutGate {
    pub home: PathBuf,
    pub project_id: ProjectId,
    pub who: Arc<dyn Fn() -> Who + Send + Sync>,
    /// The organization's policy turned layout commands off ("Example Corp limits ...").
    pub policy_denial: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    /// Set when a policy leaves no thread in Full access.
    pub full_access_off: Option<String>,
}

impl LayoutGate {
    pub fn permitted(home: PathBuf, project_id: ProjectId) -> Self {
        Self {
            home,
            project_id,
            who: Arc::new(|| Who::Permitted),
            policy_denial: Arc::new(|| None),
            full_access_off: None,
        }
    }

    /// The project's command for `kind` as its file holds it now: `Ok(None)` when it declares
    /// none, `Ok(Some(text))` cleared to run, or the reason it stays unrun, worded to end a
    /// sentence about the command. The text checked is the text run.
    pub fn command(&self, project_root: &Path, kind: LayoutKind) -> Result<Option<String>, String> {
        let file = crate::project_file::read(project_root);
        let Some(text) = file.layout().and_then(|l| match kind {
            LayoutKind::Create => Some(l.create.clone()),
            LayoutKind::Remove => l.remove.clone(),
        }) else {
            return Ok(None);
        };
        match (self.who)() {
            Who::Permitted => {}
            Who::RequestNotPermitted => {
                return Err("which this request is not permitted to run.".into());
            }
            Who::AgentBelowFullAccess => {
                return Err(format!(
                    "which an agent can only have run from a thread in Full access. {}",
                    match &self.full_access_off {
                        None => "Switch the calling thread to Full access, or start the worktree thread yourself.".to_owned(),
                        Some(off) => format!("{off} Start the worktree thread yourself."),
                    }
                ));
            }
        }
        if let Some(denial) = (self.policy_denial)() {
            return Err(format!("and {denial}"));
        }
        if !approvals::is_approved(&self.home, self.project_id.as_str(), kind, &text) {
            return Err("which nobody has approved as it is written now. Review and approve it in Settings, under Worktree layout in the project's settings, or when starting a worktree thread there.".into());
        }
        Ok(Some(text))
    }
}

/// T3's `layoutRefusedDetail`.
fn refused(refusal: &str) -> String {
    format!(
        "This project lays out its worktrees with its own command (worktreeLayout in t3.json), {refusal}"
    )
}

/// Which of a project's `worktreeLayout` commands a person approved, by the hash of the exact
/// text (T3's `LayoutCommandApprovals`): one changed character asks again. Stored per machine in
/// the data folder.
pub mod approvals {
    use super::*;
    use sha2::{Digest, Sha256};

    fn file(home: &Path) -> PathBuf {
        home.join("layout-approvals.json")
    }

    pub fn hash(text: &str) -> String {
        Sha256::digest(text.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    type Stored = HashMap<String, HashMap<String, String>>;

    fn load(home: &Path) -> Stored {
        std::fs::read(file(home))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// An approval that cannot be read is not one.
    pub fn is_approved(home: &Path, project_id: &str, kind: LayoutKind, text: &str) -> bool {
        load(home)
            .get(project_id)
            .and_then(|m| m.get(kind.name()))
            .is_some_and(|stored| *stored == hash(text))
    }

    /// Approves `text` for the project, or withdraws the approval with `None`.
    pub fn set(
        home: &Path,
        project_id: &str,
        kind: LayoutKind,
        text: Option<&str>,
    ) -> Result<(), String> {
        let mut all = load(home);
        let entry = all.entry(project_id.to_owned()).or_default();
        match text {
            Some(text) => {
                entry.insert(kind.name().to_owned(), hash(text));
            }
            None => {
                entry.remove(kind.name());
            }
        }
        all.retain(|_, m| !m.is_empty());
        let bytes = serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(home).map_err(|e| e.to_string())?;
        std::fs::write(file(home), bytes).map_err(|e| e.to_string())
    }
}

// ---- Layout geometry -------------------------------------------------------------------------

/// The deepest folder that holds every one of `folders`, or `None` when they share none.
pub fn common_ancestor(folders: &[&Path]) -> Option<PathBuf> {
    let mut ancestor = folders.first()?.to_path_buf();
    for folder in &folders[1..] {
        while !is_within(folder, &ancestor) {
            ancestor = ancestor.parent()?.to_path_buf();
        }
    }
    Some(ancestor)
}

/// The folder a task folder mirrors: the deepest one holding the project and every tracked
/// repository that shares a root with it. The rest are `unreachable` and cannot be laid out.
pub fn layout_anchor(project_root: &Path, repositories: &[PathBuf]) -> (PathBuf, Vec<PathBuf>) {
    let mut anchor = project_root.to_path_buf();
    let mut unreachable = Vec::new();
    for repository in repositories {
        match common_ancestor(&[&anchor, repository]) {
            Some(shared) => anchor = shared,
            None => unreachable.push(repository.clone()),
        }
    }
    (anchor, unreachable)
}

fn mapped(root: &Path, anchor: &Path, source: &Path) -> PathBuf {
    // Joining nothing leaves a separator at the end, and `link\` is what the link leads to.
    root.join(relative(anchor, source)).components().collect()
}

fn depth(path: &Path) -> usize {
    path.components().count()
}

/// Where the project folder sits inside a task folder: the thread's `worktree.path`.
pub fn project_path(task_folder: &TaskFolder) -> PathBuf {
    mapped(
        Path::new(&task_folder.root),
        Path::new(&task_folder.anchor),
        Path::new(&task_folder.project_root),
    )
}

fn p(s: &str) -> PathBuf {
    PathBuf::from(s)
}

// ---- Git helpers ------------------------------------------------------------------------------

fn branches(repo: &Path) -> Result<Vec<String>, String> {
    ochre_git::local_branch_names(repo).map_err(|e| e.to_string())
}

/// Git stores branches as files, so a name also collides with one it nests under or contains,
/// and where file names fold, with one that differs only in case.
fn collides(existing: &str, candidate: &str) -> bool {
    let (existing, candidate) = (&existing.to_lowercase(), &candidate.to_lowercase());
    existing == candidate
        || existing.starts_with(&format!("{candidate}/"))
        || candidate.starts_with(&format!("{existing}/"))
}

fn nests_under(branch: &str, existing: &str) -> bool {
    branch
        .to_lowercase()
        .starts_with(&format!("{}/", existing.to_lowercase()))
}

/// Whether the names listed hold `branch`, or the file it would be where names fold.
fn holds_branch(names: &[String], branch: &str) -> bool {
    let branch = branch.to_lowercase();
    names.iter().any(|n| n.to_lowercase() == branch)
}

fn free_branch_name(branch: &str, names: &[Vec<String>]) -> Result<String, String> {
    // A branch named like a folder of this one blocks every suffix too, so the name is
    // flattened to stand beside it (T3 #57884).
    let blocked = names
        .iter()
        .any(|l| l.iter().any(|e| nests_under(branch, e)));
    let flat = branch.replace('/', "-");
    let branch = if blocked { &flat } else { branch };
    for attempt in 1..=BRANCH_NAME_ATTEMPTS {
        let candidate = if attempt == 1 {
            branch.to_owned()
        } else {
            format!("{branch}-{attempt}")
        };
        if !names
            .iter()
            .any(|l| l.iter().any(|e| collides(e, &candidate)))
        {
            return Ok(candidate);
        }
    }
    Err(format!(
        "No branch name based on \"{branch}\" is free in every repository."
    ))
}

fn git_dir_pointer(folder: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(folder.join(".git")).ok()?;
    let target = text
        .strip_prefix("gitdir: ")?
        .trim_end_matches(['\r', '\n']);
    (!target.is_empty()).then(|| resolve(folder, target))
}

/// A repository that is itself a linked worktree registers worktrees under the Git dir it
/// shares.
fn common_git_dir(repository: &Path) -> PathBuf {
    let Some(git_dir) = git_dir_pointer(repository) else {
        return repository.join(".git");
    };
    let common = std::fs::read_to_string(git_dir.join("commondir")).unwrap_or_default();
    let common = common.trim();
    if common.is_empty() {
        git_dir
    } else {
        resolve(&git_dir, common)
    }
}

/// The checkout's own Git directory when it is a worktree linked to its repository.
fn linked_git_dir(checkout: &Checkout) -> Option<PathBuf> {
    let resolved = git_dir_pointer(&checkout.worktree_path)?;
    if !is_within(
        &real_path(&resolved),
        &real_path(&common_git_dir(&checkout.repository_path).join("worktrees")),
    ) {
        return None;
    }
    // Git registers one path per worktree: a copy of the checkout elsewhere points here too.
    let registered = std::fs::read_to_string(resolved.join("gitdir")).unwrap_or_default();
    let registered = registered.trim();
    (!registered.is_empty()
        && real_path(Path::new(registered).parent()?) == real_path(&checkout.worktree_path))
    .then_some(resolved)
}

/// What a layout command leaves must be a checkout this module can later remove, restore and
/// rename: a worktree linked to the repository, on the thread's branch. `None` when it is.
fn unadoptable(checkout: &Checkout, branch: &str) -> Option<String> {
    if linked_git_dir(checkout).is_none() {
        return Some(format!(
            "{} is not a Git worktree of {}",
            checkout.worktree_path.display(),
            checkout.repository_path.display()
        ));
    }
    let head = ochre_git::checked_out_branch(&checkout.worktree_path)
        .ok()
        .flatten();
    (head.as_deref() != Some(branch)).then(|| {
        format!(
            "{} is not on the branch {branch}",
            checkout.worktree_path.display()
        )
    })
}

fn occupied(target: &Path) -> bool {
    if !target.exists() && target.symlink_metadata().is_err() {
        return false;
    }
    match std::fs::metadata(target) {
        Ok(m) if m.is_dir() => std::fs::read_dir(target)
            .map(|mut r| r.next().is_some())
            .unwrap_or(true),
        _ => true,
    }
}

/// The repository that pins a submodule owns its checkout: Git, a hook or a setup script puts
/// it in that repository's worktree, so it never gets one of its own here.
pub(crate) fn is_submodule(folder: &Path) -> bool {
    let mut owner = folder.parent();
    while let Some(dir) = owner {
        if is_repository(dir) {
            let declared = std::fs::read_to_string(dir.join(".gitmodules")).unwrap_or_default();
            let rel = relative(dir, folder).to_string_lossy().replace('\\', "/");
            return parse_gitmodules_paths(&declared).contains(&rel);
        }
        owner = dir.parent();
    }
    false
}

// ---- Plan -------------------------------------------------------------------------------------

/// What a new worktree thread of the project would hold. `None` when the project tracks no Git
/// folder and declares no layout: its worktree is then a single checkout, made as it always was.
/// Omitted `selected` takes every tracked Git folder up to [`DEFAULT_REPOSITORIES_MAX`], and
/// none beyond that.
pub fn plan(
    project_id: &ProjectId,
    title: &str,
    project_root: &str,
    added: &[TrackedFolder],
    selected: Option<&[String]>,
) -> Result<Option<Plan>, String> {
    let project_root = resolve(Path::new(project_root), "");
    struct Classified {
        name: String,
        path: PathBuf,
        git: bool,
        submodule: bool,
    }
    let classified: Vec<Classified> =
        crate::workspace_folders::project_folders(&clean(&project_root), added)
            .into_iter()
            .map(|(f, _)| {
                let path = resolve(Path::new(""), &f.path);
                Classified {
                    name: f.name,
                    git: is_repository(&path),
                    submodule: is_submodule(&path),
                    path,
                }
            })
            .collect();
    let same = |a: &Path, b: &Path| crate::workspace_folders::is_within(a, b) && is_within(b, a);
    let tracked: Vec<&Classified> = classified
        .iter()
        .filter(|f| f.git && !f.submodule && !same(&f.path, &project_root))
        .collect();
    let layout = crate::project_file::read(&project_root).layout().is_some();
    // A project that lays its own thread folder out gets one even with nothing else to check
    // out. An explicit choice still goes through the checks below, so it is refused, not dropped.
    if tracked.is_empty() && selected.is_none_or(<[String]>::is_empty) && !layout {
        return Ok(None);
    }
    let tracked_paths: Vec<PathBuf> = tracked.iter().map(|f| f.path.clone()).collect();
    // A repository on another Windows drive has no place in the folder; only choosing it fails.
    let (anchor, unreachable) = layout_anchor(&project_root, &tracked_paths);
    let reachable: Vec<&&Classified> = tracked
        .iter()
        .filter(|f| !unreachable.iter().any(|u| same(u, &f.path)))
        .collect();
    let mut repositories: Vec<TrackedFolder> = match selected {
        None if reachable.len() <= DEFAULT_REPOSITORIES_MAX => reachable
            .iter()
            .map(|f| TrackedFolder {
                path: clean(&f.path),
                name: f.name.clone(),
            })
            .collect(),
        None => Vec::new(),
        Some(requested) => {
            let mut chosen: Vec<TrackedFolder> = Vec::new();
            for r in requested {
                let rp = resolve(Path::new(""), r);
                let found = classified.iter().find(|c| same(&c.path, &rp));
                // A submodule comes with its repository's worktree; clients cannot tell one apart.
                if found.is_some_and(|f| f.submodule) {
                    continue;
                }
                let Some(folder) = found.filter(|f| f.git && !same(&f.path, &project_root)) else {
                    return Err(if found.is_none() {
                        format!("\"{r}\" is not a tracked folder of project \"{title}\".")
                    } else {
                        format!("\"{r}\" is not a Git repository, so it cannot get a worktree.")
                    });
                };
                if unreachable.iter().any(|u| same(u, &folder.path)) {
                    return Err(format!(
                        "\"{}\" shares no common root with the project folder {}, so the two cannot be laid out in one worktree folder.",
                        folder.path.display(),
                        project_root.display()
                    ));
                }
                if !chosen
                    .iter()
                    .any(|c| same(Path::new(&c.path), &folder.path))
                {
                    chosen.push(TrackedFolder {
                        path: clean(&folder.path),
                        name: folder.name.clone(),
                    });
                }
            }
            chosen
        }
    };
    // A repository with no commit yet has nothing to branch from, so it is left out.
    repositories.retain(|f| ochre_git::ref_has_commit(Path::new(&f.path), "HEAD"));
    Ok(Some(Plan {
        project_id: project_id.clone(),
        project_is_repository: is_repository(&project_root),
        project_root,
        anchor,
        repositories,
        tracked_repositories: reachable.iter().map(|f| f.path.clone()).collect(),
    }))
}

// ---- Links ------------------------------------------------------------------------------------

const LINK_MANIFEST: &str = ".ochre-linked.json";

/// Files that could not be symlinked (Windows without the privilege) and were hard linked or
/// copied instead, so removal can tell them from files the thread wrote.
#[derive(Default, Serialize, Deserialize)]
struct Manifest {
    files: Vec<ManifestFile>,
}

#[derive(Serialize, Deserialize)]
struct ManifestFile {
    path: String,
    hard: bool,
    len: u64,
    modified: u64,
}

fn modified_ms(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64)
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

fn read_link(path: &Path) -> Option<PathBuf> {
    if !is_link(path) {
        return None;
    }
    std::fs::read_link(path).ok().map(|l| clean(&l).into())
}

fn make_link(source: &Path, link: &Path, manifest: &mut Manifest) -> std::io::Result<()> {
    let dir = std::fs::metadata(source)?.is_dir();
    #[cfg(windows)]
    {
        use std::os::windows::fs::{symlink_dir, symlink_file};
        if dir {
            if symlink_dir(source, link).is_ok() {
                return Ok(());
            }
            // A junction needs no privilege.
            let out = std::process::Command::new("cmd")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(link)
                .arg(source)
                .output()?;
            return if out.status.success() {
                Ok(())
            } else {
                Err(std::io::Error::other(
                    String::from_utf8_lossy(&out.stdout).into_owned(),
                ))
            };
        }
        if symlink_file(source, link).is_ok() {
            return Ok(());
        }
        let hard = std::fs::hard_link(source, link).is_ok();
        if !hard {
            std::fs::copy(source, link)?;
        }
        let meta = std::fs::metadata(link)?;
        manifest.files.push(ManifestFile {
            path: link.to_string_lossy().into_owned(),
            hard,
            len: meta.len(),
            modified: modified_ms(link),
        });
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (dir, &manifest);
        std::os::unix::fs::symlink(source, link)
    }
}

/// Stands in for a folder that is not a repository: every entry links to the original, so
/// nothing is copied, except the folders that lead to a tracked repository, which are real so a
/// worktree can sit in them.
fn link_folder(
    source: &Path,
    target: &Path,
    tracked: &[PathBuf],
    manifest: &mut Manifest,
) -> Result<(), String> {
    std::fs::create_dir_all(target).map_err(|e| e.to_string())?;
    let entries = std::fs::read_dir(source).map_err(|e| e.to_string())?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let entry = source.join(&name);
        let link = target.join(&name);
        if name == ".git" || tracked.iter().any(|t| same_dir(t, &entry)) {
            continue;
        }
        if link.symlink_metadata().is_ok() {
            continue;
        }
        if tracked.iter().any(|t| is_within(t, &entry)) {
            link_folder(&entry, &link, tracked, manifest)?;
        } else {
            make_link(&entry, &link, manifest).map_err(|e| format!("{}: {e}", link.display()))?;
        }
    }
    Ok(())
}

fn same_dir(a: &Path, b: &Path) -> bool {
    is_within(a, b) && is_within(b, a)
}

fn write_manifest(root: &Path, manifest: &Manifest) {
    if manifest.files.is_empty() {
        return;
    }
    let path = root.join(LINK_MANIFEST);
    let mut all = read_manifest(root);
    all.files
        .extend(manifest.files.iter().map(|f| ManifestFile {
            path: f.path.clone(),
            hard: f.hard,
            len: f.len,
            modified: f.modified,
        }));
    if let Ok(bytes) = serde_json::to_vec(&all) {
        let _ = std::fs::write(path, bytes);
    }
}

fn read_manifest(root: &Path) -> Manifest {
    std::fs::read(root.join(LINK_MANIFEST))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// A linked file of the manifest, still as it was linked.
fn is_untouched_file(manifest: &Manifest, path: &Path) -> bool {
    manifest.files.iter().any(|f| {
        same_dir(Path::new(&f.path), path)
            && (f.hard
                || std::fs::metadata(path)
                    .is_ok_and(|m| m.len() == f.len && modified_ms(path) == f.modified))
    })
}

/// Makes room for a worktree at `relative` inside a linked folder: a link on the way becomes a
/// real folder linking its other entries. Anything there that this module did not link stays.
fn open_linked_path(
    source: &Path,
    target: &Path,
    rel: &Path,
    manifest: &mut Manifest,
) -> Result<bool, String> {
    let destination = source.join(rel);
    let (mut source, mut target) = (source.to_path_buf(), target.to_path_buf());
    let segments: Vec<_> = rel.components().collect();
    for (index, segment) in segments.iter().enumerate() {
        source.push(segment.as_os_str());
        target.push(segment.as_os_str());
        let last = index == segments.len() - 1;
        if let Some(link) = read_link(&target) {
            let resolved = if link.is_absolute() {
                link
            } else {
                target.parent().unwrap_or(&target).join(link)
            };
            if !same_dir(&lexical_path(&resolved), &source) {
                return Ok(false);
            }
            remove_link(&target)?;
            if !last {
                link_folder(
                    &source,
                    &target,
                    std::slice::from_ref(&destination),
                    manifest,
                )?;
            }
        } else if !last {
            std::fs::create_dir_all(&target).map_err(|e| e.to_string())?;
        }
    }
    Ok(true)
}

fn lexical_path(path: &Path) -> PathBuf {
    resolve(Path::new(""), &path.to_string_lossy())
}

/// Removes a symlink or junction without touching what it points at.
fn remove_link(path: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    let result =
        if meta.is_dir() || (cfg!(windows) && std::fs::metadata(path).is_ok_and(|m| m.is_dir())) {
            std::fs::remove_dir(path)
        } else {
            std::fs::remove_file(path)
        };
    result.map_err(|e| format!("{}: {e}", path.display()))
}

/// Unlinks links and removes the folders that leaves empty; files and checkouts stay.
fn remove_links(target: &Path, manifest: &Manifest) -> bool {
    if is_link(target) {
        return remove_link(target).is_ok();
    }
    let Ok(meta) = std::fs::metadata(target) else {
        return !target.exists();
    };
    if !meta.is_dir() {
        if is_untouched_file(manifest, target) {
            return std::fs::remove_file(target).is_ok();
        }
        return false;
    }
    if is_repository(target) {
        return false;
    }
    let mut empty = true;
    if let Ok(entries) = std::fs::read_dir(target) {
        for e in entries.flatten() {
            if e.file_name() == LINK_MANIFEST {
                continue;
            }
            if !remove_links(&target.join(e.file_name()), manifest) {
                empty = false;
            }
        }
    }
    if empty {
        let _ = std::fs::remove_file(target.join(LINK_MANIFEST));
        return std::fs::remove_dir(target).is_ok();
    }
    false
}

/// Whether `remove_links` would leave nothing: only links and folders of links are inside.
fn holds_only_links(target: &Path, manifest: &Manifest) -> bool {
    holds_only_links_beside(target, manifest, &[])
}

/// [`holds_only_links`] of a folder with checkouts in it that are looked at on their own.
fn holds_only_links_beside(target: &Path, manifest: &Manifest, checkouts: &[PathBuf]) -> bool {
    if is_link(target) || checkouts.iter().any(|c| c == target) {
        return true;
    }
    let Ok(meta) = std::fs::metadata(target) else {
        return !target.exists();
    };
    if !meta.is_dir() {
        return is_untouched_file(manifest, target);
    }
    if is_repository(target) {
        return false;
    }
    std::fs::read_dir(target).is_ok_and(|entries| {
        entries
            .flatten()
            .filter(|e| e.file_name() != LINK_MANIFEST)
            .all(|e| holds_only_links_beside(&target.join(e.file_name()), manifest, checkouts))
    })
}

// ---- The project's own commands --------------------------------------------------------------

fn layout_locks() -> &'static Mutex<HashMap<String, Arc<Mutex<()>>>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(Default::default)
}

/// What a layout command is told (T3's `T3_*` names, with Ochre's `OCHRE_*` beside them).
pub fn layout_env(
    project_root: &Path,
    root: &Path,
    project_path: &Path,
    branch: &str,
    base: Option<&str>,
    repositories: &[PathBuf],
) -> Vec<(String, String)> {
    let list = repositories
        .iter()
        .map(|r| clean(r))
        .collect::<Vec<_>>()
        .join("\n");
    let mut env = Vec::new();
    for prefix in ["T3", "OCHRE"] {
        env.push((format!("{prefix}_PROJECT_ROOT"), clean(project_root)));
        env.push((format!("{prefix}_WORKTREE_ROOT"), clean(root)));
        env.push((
            format!("{prefix}_WORKTREE_PROJECT_PATH"),
            clean(project_path),
        ));
        env.push((format!("{prefix}_WORKTREE_BRANCH"), branch.to_owned()));
        env.push((
            format!("{prefix}_WORKTREE_BASE"),
            base.unwrap_or_default().to_owned(),
        ));
        env.push((format!("{prefix}_WORKTREE_REPOSITORIES"), list.clone()));
    }
    env
}

/// `cmd.exe` stops finding programs once PATH passes 2047 characters (`cargo test` adds a build
/// script's output folders to it). A longer one is cut to its existing folders, each once; if that
/// is still too long, to the folders that hold a program, and then to the last that fit.
/// `None` when it is short enough already.
#[cfg(windows)]
fn short_path(path: &std::ffi::OsStr) -> Option<std::ffi::OsString> {
    const LIMIT: usize = 2047;
    if path.len() <= LIMIT {
        return None;
    }
    let holds_program = |dir: &Path| {
        std::fs::read_dir(dir).is_ok_and(|entries| {
            entries.flatten().any(|e| {
                e.path()
                    .extension()
                    .and_then(|x| x.to_str())
                    .is_some_and(|x| {
                        ["exe", "cmd", "bat", "com"].contains(&x.to_lowercase().as_str())
                    })
            })
        })
    };
    let mut seen = std::collections::HashSet::new();
    let mut kept: Vec<PathBuf> = std::env::split_paths(path)
        .filter(|p| p.is_dir() && seen.insert(p.to_string_lossy().to_lowercase()))
        .collect();
    let length = |dirs: &[PathBuf]| dirs.iter().map(|d| d.as_os_str().len() + 1).sum::<usize>();
    if length(&kept) > LIMIT {
        kept.retain(|d| holds_program(d));
    }
    while length(&kept) > LIMIT && kept.len() > 1 {
        kept.remove(0);
    }
    std::env::join_paths(kept).ok()
}

/// Runs `text` in `cwd` through the shell, one at a time per project, within `timeout`.
fn run_command(
    cwd: &Path,
    text: &str,
    env: &[(String, String)],
    timeout: Duration,
) -> Result<(), String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut command;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let system = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        command = Command::new(PathBuf::from(system).join("System32").join("cmd.exe"));
        // `/s` strips the outer quotes, so the command keeps its own.
        command
            .args(["/d", "/s", "/c"])
            .raw_arg(format!("\"{text}\""));
        command.creation_flags(0x0800_0000);
        if let Some(path) = std::env::var_os("PATH").and_then(|p| short_path(&p)) {
            command.env("PATH", path);
        }
    }
    #[cfg(not(windows))]
    {
        command = Command::new("sh");
        command.args(["-c", text]);
    }
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_PREFIX",
    ] {
        command.env_remove(var);
    }
    let mut child = command
        .current_dir(cwd)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("The project's worktree layout command failed: {e}"))?;
    let tail = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            let start = buf.len().saturating_sub(2000);
            String::from_utf8_lossy(&buf[start..]).trim().to_owned()
        })
    };
    let out = child.stdout.take().map(|s| tail(Box::new(s)));
    let err = child.stderr.take().map(|s| tail(Box::new(s)));
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() >= timeout => {
                kill_tree(&mut child);
                return Err(format!(
                    "The project's worktree layout command failed: it did not finish within {} minutes.",
                    timeout.as_secs() / 60
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(format!("The project's worktree layout command failed: {e}")),
        }
    };
    let stdout = out.and_then(|h| h.join().ok()).unwrap_or_default();
    let stderr = err.and_then(|h| h.join().ok()).unwrap_or_default();
    if status.success() {
        return Ok(());
    }
    let detail = [stderr, stdout]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    Err(format!(
        "The project's worktree layout command failed: exit code {}{}",
        status
            .code()
            .map_or_else(|| "unknown".to_owned(), |c| c.to_string()),
        if detail.is_empty() {
            String::new()
        } else {
            format!(": {detail}")
        }
    ))
}

fn kill_tree(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .output();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// What the caller does once the command's turn has come: `false` leaves it unrun.
type InItsTurn<'a> = &'a dyn Fn() -> Result<bool, String>;

#[allow(clippy::too_many_arguments)]
fn run_layout_command(
    gate: &LayoutGate,
    kind: LayoutKind,
    cleared: &str,
    project_root: &Path,
    root: &Path,
    project_path: &Path,
    branch: &str,
    base: Option<&str>,
    repositories: &[PathBuf],
    in_its_turn: InItsTurn,
    timeout: Duration,
) -> Result<(), String> {
    let lock = layout_locks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(clean(project_root))
        .or_default()
        .clone();
    // One at a time per project: the commands share the project folder and its workspace files.
    let _turn = lock.lock().unwrap_or_else(|e| e.into_inner());
    if !in_its_turn()? {
        return Ok(());
    }
    // The wait for a turn can be long: who asked, the file and the approval are read again once
    // it comes, and only the text that passes then is run.
    match gate.command(project_root, kind) {
        Ok(Some(now)) if now == cleared => {}
        Ok(Some(_) | None) => {
            return Err(refused(
                "which changed while this request waited for its turn. Try again.",
            ));
        }
        Err(refusal) => return Err(refused(&refusal)),
    }
    let env = layout_env(project_root, root, project_path, branch, base, repositories);
    run_command(project_root, cleared, &env, timeout)
}

// ---- Create -----------------------------------------------------------------------------------

/// What [`create`] needs beyond the plan.
pub struct CreateInput<'a> {
    pub plan: &'a Plan,
    pub branch: &'a str,
    /// Where the project folder's branch starts (its ref and the base to record); unused when it
    /// is not a repository.
    pub project_start: (String, String),
    /// The branch the thread starts from: a repository that has it starts there, one that does
    /// not starts from its own default branch.
    pub base_branch: Option<&'a str>,
    pub start_from_origin: bool,
    pub worktrees_dir: &'a Path,
    pub gate: &'a LayoutGate,
    pub layout_timeout: Duration,
    pub progress: &'a dyn Fn(&str, usize, usize),
}

#[derive(Clone, Debug)]
pub struct Created {
    pub task_folder: TaskFolder,
    pub branch: String,
    /// The project's own command made the checkouts, from whatever start it chose.
    pub laid_out_by_project: bool,
}

fn allocate_root(plan: &Plan, branch: &str, worktrees_dir: &Path) -> Result<PathBuf, String> {
    use sha2::{Digest, Sha256};
    if !worktrees_dir.is_absolute() || worktrees_dir.parent().is_none() {
        return Err("The worktree location must be an absolute folder on this machine, not a drive root. Change it in Settings → Worktrees.".into());
    }
    let digest = Sha256::digest(
        format!("{}\0{}\0{branch}", plan.project_id, clean(&plan.anchor)).as_bytes(),
    );
    let hash: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    let mut prefix = String::new();
    for c in branch.replace('/', "-").chars() {
        if prefix.len() + c.len_utf8() > 23 {
            break;
        }
        prefix.push(c);
    }
    let name = plan
        .anchor
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "workspace".to_owned());
    let base = worktrees_dir.join(name).join(format!("{prefix}-{hash}"));
    std::fs::create_dir_all(base.parent().unwrap_or(&base))
        .map_err(|e| format!("Could not create the worktree folder: {e}"))?;
    // Made here, not just found free: two creations on one branch must not share a folder.
    for suffix in 1.. {
        let root = if suffix == 1 {
            base.clone()
        } else {
            PathBuf::from(format!("{}-{suffix}", base.display()))
        };
        match std::fs::create_dir(&root) {
            Ok(()) => return Ok(root),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Could not create the worktree folder: {e}")),
        }
    }
    unreachable!()
}

/// Creates the folder and every worktree on one branch name, which is `input.branch` unless a
/// selected repository already has it. A failure removes what this call created.
pub fn create(input: &CreateInput) -> Result<Created, String> {
    let plan = input.plan;
    let names: Vec<Vec<String>> = plan
        .repositories
        .iter()
        .map(|r| branches(Path::new(&r.path)))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("Could not list branches: {e}"))?;
    let project_names = if plan.project_is_repository {
        branches(&plan.project_root).map_err(|e| format!("Could not list branches: {e}"))?
    } else {
        Vec::new()
    };
    // A temporary name nests under its prefix, which a repository may hold as a branch.
    let requested = if ochre_git::is_temporary_branch(input.branch)
        && names
            .iter()
            .chain([&project_names])
            .any(|l| l.iter().any(|e| nests_under(input.branch, e)))
    {
        ochre_git::flatten_temporary_branch_name(input.branch)
    } else {
        input.branch.to_owned()
    };
    // A name the project folder already has is Git's to refuse, as for a single worktree.
    let branch = if project_names.iter().any(|e| collides(e, &requested)) {
        requested
    } else {
        let mut all = names.clone();
        all.push(project_names.clone());
        free_branch_name(&requested, &all)?
    };
    let root = allocate_root(plan, &branch, input.worktrees_dir)?;
    let project_path = mapped(&root, &plan.anchor, &plan.project_root);
    let mut folder = TaskFolder {
        root: clean(&root),
        project_root: clean(&plan.project_root),
        anchor: clean(&plan.anchor),
        project_is_worktree: plan.project_is_repository,
        repositories: Vec::new(),
    };
    let mut state = CreateState::default();
    let result = create_inside(
        input,
        &branch,
        &root,
        &project_path,
        &names,
        &project_names,
        &mut folder,
        &mut state,
    );
    match result {
        Ok(created) => Ok(created),
        Err(error) => {
            // Whatever was checked out is recorded on the folder, so the rollback removes it.
            let gate = input.gate.clone();
            let removal = remove(
                &folder,
                &RemoveOptions {
                    force: true,
                    delete_branch: Some(&branch),
                    keep_branch_in: &state.had_branch,
                    gate: &gate,
                    inspect: None,
                    loose_files: true,
                    laid_out: state.layout_started,
                    forget: true,
                },
            );
            if !removal.kept.is_empty() {
                tracing::warn!(root = %root.display(), kept = ?removal.kept, "a failed task folder was not fully removed");
            }
            // A checkout the layout command made and this module refused was deleted as files.
            // Only then: a prune can delete a concurrent `git worktree add`'s folder.
            if state.layout_started {
                for cwd in checked_out_from(plan) {
                    let _ = ochre_git::prune_worktrees(&cwd);
                }
            }
            // Only now that no checkout is registered on it; most went with their checkout.
            for cwd in &state.branch_made_in {
                let _ = ochre_git::delete_local_branch(cwd, &branch);
            }
            let _ = std::fs::remove_dir(&root);
            Err(error)
        }
    }
}

fn checked_out_from(plan: &Plan) -> Vec<PathBuf> {
    plan.project_is_repository
        .then(|| plan.project_root.clone())
        .into_iter()
        .chain(plan.tracked_repositories.iter().cloned())
        .collect()
}

#[derive(Default)]
struct CreateState {
    had_branch: HashSet<PathBuf>,
    layout_started: bool,
    branch_made_in: Vec<PathBuf>,
}

#[allow(clippy::too_many_arguments)]
fn create_inside(
    input: &CreateInput,
    branch: &str,
    root: &Path,
    project_path: &Path,
    names: &[Vec<String>],
    project_names: &[String],
    folder: &mut TaskFolder,
    state: &mut CreateState,
) -> Result<Created, String> {
    let plan = input.plan;
    // Where this attempt may make the branch: none of them had it when listed.
    let missing_in: HashSet<PathBuf> = plan
        .repositories
        .iter()
        .zip(names)
        .filter(|(_, n)| !holds_branch(n, branch))
        .map(|(r, _)| PathBuf::from(&r.path))
        .chain(
            (plan.project_is_repository && !holds_branch(project_names, branch))
                .then(|| plan.project_root.clone()),
        )
        .collect();
    let mut record_branch = |cwd: &Path, ok_or_exists: bool| {
        if missing_in.contains(cwd) && ok_or_exists {
            state.branch_made_in.push(cwd.to_path_buf());
        }
    };
    match input.gate.command(&plan.project_root, LayoutKind::Create) {
        Err(refusal) => return Err(refused(&refusal)),
        Ok(Some(text)) => {
            let from = checked_out_from(plan);
            let repository_paths: Vec<PathBuf> = plan
                .repositories
                .iter()
                .map(|r| PathBuf::from(&r.path))
                .collect();
            let before = std::cell::RefCell::new(Vec::new());
            let started = std::cell::Cell::new(false);
            let ran = run_layout_command(
                input.gate,
                LayoutKind::Create,
                &text,
                &plan.project_root,
                root,
                project_path,
                branch,
                input.base_branch,
                &repository_paths,
                &|| {
                    // Listed only now: a branch that appeared during the wait is not this
                    // attempt's to delete.
                    *before.borrow_mut() = from
                        .iter()
                        .map(|f| branches(f))
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| format!("Could not list branches: {e}"))?;
                    started.set(true);
                    Ok(true)
                },
                input.layout_timeout,
            );
            if started.get() {
                for (index, repo) in from.iter().enumerate() {
                    if holds_branch(&before.borrow()[index], branch) {
                        state.had_branch.insert(repo.clone());
                    }
                }
                state.branch_made_in = from
                    .iter()
                    .filter(|f| !state.had_branch.contains(*f))
                    .cloned()
                    .collect();
                state.layout_started = true;
            }
            // Whatever the command checked out where a repository belongs is the thread's.
            // Adopted even when the command failed, so the rollback removes it.
            let mut refusals = Vec::new();
            for repository in &plan.tracked_repositories {
                let checkout = Checkout {
                    repository_path: repository.clone(),
                    worktree_path: mapped(root, &plan.anchor, repository),
                };
                if !is_repository(&checkout.worktree_path) {
                    continue;
                }
                match unadoptable(&checkout, branch) {
                    None => folder.repositories.push(TaskFolderRepository {
                        repository_path: clean(repository),
                        worktree_path: clean(&checkout.worktree_path),
                        name: repository
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    }),
                    Some(reason) => refusals.push(reason),
                }
            }
            ran?;
            if !project_path.exists() {
                return Err(format!(
                    "The project's worktree layout command left no folder at {}.",
                    project_path.display()
                ));
            }
            if plan.project_is_repository && is_repository(project_path) {
                let checkout = Checkout {
                    repository_path: plan.project_root.clone(),
                    worktree_path: project_path.to_path_buf(),
                };
                if let Some(reason) = unadoptable(&checkout, branch) {
                    refusals.push(reason);
                }
            }
            if !refusals.is_empty() {
                return Err(format!(
                    "The project's worktree layout command must make each checkout with git worktree add on the thread's branch: {}.",
                    refusals.join("; ")
                ));
            }
            folder.project_is_worktree = plan.project_is_repository && is_repository(project_path);
            return Ok(Created {
                task_folder: folder.clone(),
                branch: branch.to_owned(),
                laid_out_by_project: true,
            });
        }
        Ok(None) => {}
    }
    let mut manifest = Manifest::default();
    if plan.project_is_repository {
        std::fs::create_dir_all(project_path.parent().unwrap_or(project_path))
            .map_err(|e| e.to_string())?;
        let (start, _) = &input.project_start;
        let made =
            ochre_git::add_worktree_at(&plan.project_root, project_path, branch, Some(start));
        record_branch(&plan.project_root, made.is_ok() || project_path.exists());
        made.map_err(|e| e.to_string())?;
    } else {
        link_folder(
            &plan.project_root,
            project_path,
            &plan.tracked_repositories,
            &mut manifest,
        )?;
        write_manifest(root, &manifest);
    }
    // A repository inside another waits for the one that holds it.
    let mut levels: std::collections::BTreeMap<usize, Vec<&TrackedFolder>> = Default::default();
    for repository in &plan.repositories {
        let inside = plan
            .repositories
            .iter()
            .filter(|o| {
                !same_dir(Path::new(&o.path), Path::new(&repository.path))
                    && is_within(Path::new(&repository.path), Path::new(&o.path))
            })
            .count();
        levels.entry(inside).or_default().push(repository);
    }
    let total = plan.repositories.len();
    let mut finished = 0;
    // Whatever the project put at a skipped path also stands for the repositories inside it.
    let mut skipped: Vec<PathBuf> = Vec::new();
    for repositories in levels.values() {
        // Every checkout runs to its end: one stopped halfway is registered in its repository
        // without being known here, so nothing would remove it.
        let mut results: Vec<(&TrackedFolder, Result<Option<TaskFolderRepository>, String>)> =
            Vec::new();
        for chunk in repositories.chunks(REPOSITORY_CONCURRENCY) {
            results.extend(std::thread::scope(|scope| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|repository| {
                        let skip = skipped
                            .iter()
                            .any(|s| is_within(Path::new(&repository.path), s));
                        let (root, folder) = (root.to_path_buf(), folder.clone());
                        let (from_origin, base_branch) =
                            (input.start_from_origin, input.base_branch);
                        scope.spawn(move || {
                            if skip {
                                return (*repository, Ok(None));
                            }
                            (
                                *repository,
                                create_repository_worktree(
                                    &root,
                                    &folder,
                                    repository,
                                    branch,
                                    from_origin,
                                    base_branch,
                                ),
                            )
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .filter_map(|h| h.join().ok())
                    .collect::<Vec<_>>()
            }));
        }
        let mut failure = None;
        for (repository, result) in results {
            finished += 1;
            match result {
                Ok(None) => skipped.push(PathBuf::from(&repository.path)),
                Ok(Some(made)) => {
                    record_branch(Path::new(&repository.path), true);
                    folder.repositories.push(made);
                }
                Err(e) => {
                    // Git may or may not have made the branch before it failed.
                    record_branch(Path::new(&repository.path), true);
                    failure.get_or_insert(format!(
                        "Could not create the {} worktree: {e}",
                        repository.name
                    ));
                }
            }
            (input.progress)(&repository.name, finished, total);
        }
        if let Some(failure) = failure {
            return Err(failure);
        }
    }
    Ok(Created {
        task_folder: folder.clone(),
        branch: branch.to_owned(),
        laid_out_by_project: false,
    })
}

fn create_repository_worktree(
    root: &Path,
    folder: &TaskFolder,
    repository: &TrackedFolder,
    branch: &str,
    start_from_origin: bool,
    base_branch: Option<&str>,
) -> Result<Option<TaskFolderRepository>, String> {
    let repository_path = PathBuf::from(&repository.path);
    let worktree_path = mapped(root, Path::new(&folder.anchor), &repository_path);
    // The project's own checkout (a post-checkout hook, say) already provided this repository.
    // A link counts even to an empty folder: Git would write the worktree through it.
    if is_link(&worktree_path) || occupied(&worktree_path) {
        return Ok(None);
    }
    std::fs::create_dir_all(worktree_path.parent().unwrap_or(&worktree_path))
        .map_err(|e| e.to_string())?;
    let (start, _base) = ochre_git::start_point(&repository_path, start_from_origin, base_branch)
        .map_err(|e| e.to_string())?;
    if let Err(e) =
        ochre_git::add_worktree_at(&repository_path, &worktree_path, branch, Some(&start))
    {
        // Git keeps a worktree whose post-checkout hook failed. Remove that one by its path.
        if occupied(&worktree_path) {
            let _ = ochre_git::remove_worktree(&repository_path, &worktree_path, false, true);
        }
        return Err(e.to_string());
    }
    Ok(Some(TaskFolderRepository {
        repository_path: repository.path.clone(),
        worktree_path: clean(&worktree_path),
        name: repository.name.clone(),
    }))
}

// ---- Remove -----------------------------------------------------------------------------------

/// The work that exists only in this folder, as `(folder, reason)`: changes and commits of each
/// checkout, and files outside them that are not the links this module made.
pub fn unsaved(folder: &TaskFolder) -> Vec<(PathBuf, String)> {
    let root = p(&folder.root);
    let mut checkouts: Vec<PathBuf> = folder
        .repositories
        .iter()
        .map(|r| p(&r.worktree_path))
        .collect();
    if folder.project_is_worktree {
        checkouts.push(project_path(folder));
    }
    let mut found: Vec<(PathBuf, String)> = checkouts
        .iter()
        .filter(|c| c.exists())
        .filter_map(|c| Some((c.clone(), unsaved_in(c)?)))
        .collect();
    if !holds_only_links_beside(&root, &read_manifest(&root), &checkouts) {
        found.push((root, ONLY_HERE.into()));
    }
    found
}

/// Why removing a checkout loses work, or `None` when it does not.
pub fn unsaved_in(checkout: &Path) -> Option<String> {
    let keep_when = ochre_git::cleanup::KeepWhen::UncommittedChanges;
    ochre_git::cleanup::local_changes_reason(checkout, keep_when)
        .or_else(|| ochre_git::cleanup::unreachable_commits_reason(checkout))
}

const ONLY_HERE: &str = "has files that exist only in this folder";

/// What [`remove`] is asked to do.
pub struct RemoveOptions<'a> {
    pub force: bool,
    /// Delete this branch in every checkout's repository, except those in `keep_branch_in`.
    pub delete_branch: Option<&'a str>,
    pub keep_branch_in: &'a HashSet<PathBuf>,
    pub gate: &'a LayoutGate,
    /// May keep a checkout, with the reason to report, or allow forcing it; without it every
    /// checkout is removed with `force`.
    pub inspect: Option<&'a dyn Fn(&Checkout) -> Verdict>,
    /// Also deletes files that are in no checkout and only in this folder.
    pub loose_files: bool,
    /// False when the folder's layout command never started: nothing to tear down.
    pub laid_out: bool,
    pub forget: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Verdict {
    pub keep: Option<String>,
    pub force: bool,
}

/// Removes repository worktrees, then the project folder, then the links and the folder.
pub fn remove(folder: &TaskFolder, options: &RemoveOptions) -> Removal {
    let mut removal = Removal::default();
    let root = p(&folder.root);
    let project_root = p(&folder.project_root);
    let project_path = project_path(folder);
    let mut verdicts: HashMap<PathBuf, Verdict> = HashMap::new();
    let verdict = |checkout: &Checkout, verdicts: &mut HashMap<PathBuf, Verdict>| -> Verdict {
        if let Some(known) = verdicts.get(&checkout.worktree_path) {
            return known.clone();
        }
        let decided = match options.inspect {
            None => Verdict {
                keep: None,
                force: options.force,
            },
            Some(inspect) => inspect(checkout),
        };
        verdicts.insert(checkout.worktree_path.clone(), decided.clone());
        decided
    };
    let checkout_of = |r: &TaskFolderRepository| Checkout {
        worktree_path: p(&r.worktree_path),
        repository_path: p(&r.repository_path),
    };
    // The project's own teardown goes first; what it leaves is removed below as usual. Only when
    // every checkout may go: the command cannot be told which ones to keep.
    if options.laid_out {
        match options.gate.command(&project_root, LayoutKind::Remove) {
            Err(refusal) => {
                tracing::info!(root = %root.display(), %refusal, "the project's worktree layout remove command was left out");
            }
            Ok(Some(text)) => {
                let mut checkouts: Vec<Checkout> =
                    folder.repositories.iter().map(checkout_of).collect();
                if folder.project_is_worktree {
                    checkouts.push(Checkout {
                        worktree_path: project_path.clone(),
                        repository_path: project_root.clone(),
                    });
                }
                let all_go = |verdicts: &mut HashMap<PathBuf, Verdict>| {
                    checkouts
                        .iter()
                        .filter(|c| c.worktree_path.exists())
                        .all(|c| verdict(c, verdicts).keep.is_none())
                };
                if all_go(&mut verdicts) {
                    let repositories: Vec<PathBuf> = folder
                        .repositories
                        .iter()
                        .map(|r| p(&r.repository_path))
                        .collect();
                    // A checkout that gained work during the wait is looked at again, and the
                    // command stays unrun when one is now kept.
                    let verdicts_cell = std::cell::RefCell::new(&mut verdicts);
                    let ran = run_layout_command(
                        options.gate,
                        LayoutKind::Remove,
                        &text,
                        &project_root,
                        &root,
                        &project_path,
                        options.delete_branch.unwrap_or(""),
                        None,
                        &repositories,
                        &|| {
                            let mut v = verdicts_cell.borrow_mut();
                            v.clear();
                            Ok(all_go(&mut v))
                        },
                        LAYOUT_COMMAND_TIMEOUT,
                    );
                    if let Err(e) = ran {
                        tracing::warn!(error = %e, "the project's worktree layout remove command failed");
                    }
                    // The command took its time: what it left is looked at again.
                    verdicts.clear();
                }
            }
            Ok(None) => {}
        }
    }
    let remove_one = |checkout: &Checkout,
                      removal: &mut Removal,
                      verdicts: &mut HashMap<PathBuf, Verdict>|
     -> bool {
        if !checkout.worktree_path.exists() {
            // Before layout, a missing checkout is one Git never made. A prune then could delete
            // a concurrent `git worktree add`'s folder before Git locks it.
            if options.laid_out {
                let _ = ochre_git::prune_worktrees(&checkout.repository_path);
            }
            return true;
        }
        let v = verdict(checkout, verdicts);
        if let Some(reason) = v.keep {
            removal.kept.push((checkout.worktree_path.clone(), reason));
            return false;
        }
        match ochre_git::remove_worktree(
            &checkout.repository_path,
            &checkout.worktree_path,
            false,
            v.force,
        ) {
            Ok(()) => {
                if let Some(b) = options.delete_branch
                    && !options.keep_branch_in.contains(&checkout.repository_path)
                {
                    let _ = ochre_git::delete_local_branch(&checkout.repository_path, b);
                }
                removal.removed.push(checkout.worktree_path.clone());
                true
            }
            Err(e) => {
                removal
                    .kept
                    .push((checkout.worktree_path.clone(), e.to_string()));
                false
            }
        }
    };
    // Children first: a worktree nested in another must go before the one that holds it.
    let mut repositories: Vec<&TaskFolderRepository> = folder.repositories.iter().collect();
    repositories.sort_by_key(|r| std::cmp::Reverse(depth(Path::new(&r.worktree_path))));
    for repository in repositories {
        let at = p(&repository.worktree_path);
        let holds_kept = removal.kept.iter().any(|(k, _)| is_within(k, &at));
        if holds_kept {
            removal
                .kept
                .push((at, "holds a repository that was kept".into()));
            continue;
        }
        remove_one(&checkout_of(repository), &mut removal, &mut verdicts);
    }
    let project_holds_kept = removal
        .kept
        .iter()
        .any(|(k, _)| is_within(k, &project_path));
    let manifest = read_manifest(&root);
    if folder.project_is_worktree {
        if project_holds_kept {
            if project_path.exists() {
                removal.kept.push((
                    project_path.clone(),
                    "holds a repository that was kept".into(),
                ));
            }
        } else {
            remove_one(
                &Checkout {
                    worktree_path: project_path.clone(),
                    repository_path: project_root.clone(),
                },
                &mut removal,
                &mut verdicts,
            );
        }
    } else if !project_holds_kept {
        // A folder that stays keeps its links: restoring relinks only a folder that is gone.
        let mut gone =
            holds_only_links(&project_path, &manifest) && remove_links(&project_path, &manifest);
        if !gone && options.loose_files {
            // What is left are files the thread wrote beside the links.
            gone = remove_tree(&project_path);
        }
        if gone {
            removal.removed.push(project_path.clone());
        } else {
            removal.kept.push((project_path.clone(), ONLY_HERE.into()));
        }
    }
    if removal.kept.is_empty() {
        let mut gone = remove_links(&root, &manifest);
        if !gone && options.loose_files {
            gone = remove_tree(&root);
        }
        if !gone {
            removal.kept.push((root.clone(), ONLY_HERE.into()));
        }
    }
    let _ = options.forget;
    removal
}

/// Deletes a folder whole or leaves it as it was. Links go, not what they lead to.
fn remove_tree(path: &Path) -> bool {
    if is_link(path) {
        return remove_link(path).is_ok();
    }
    !path.exists() || ochre_git::cleanup::remove_folder(path).is_ok()
}

// ---- Rename -----------------------------------------------------------------------------------

/// Renames the branch in every checkout to one name free in all of them.
pub fn rename_branch(folder: &TaskFolder, old: &str, new: &str) -> Result<String, String> {
    let project_path = project_path(folder);
    let cwds: Vec<(PathBuf, PathBuf)> = folder
        .project_is_worktree
        .then(|| (project_path.clone(), p(&folder.project_root)))
        .into_iter()
        .chain(
            folder
                .repositories
                .iter()
                .map(|r| (p(&r.worktree_path), p(&r.repository_path))),
        )
        .collect();
    if cwds.is_empty() || old == new {
        return Ok(old.to_owned());
    }
    let fail = |e: String| format!("Could not rename the branch: {e}");
    let names: Vec<Vec<String>> = cwds
        .iter()
        .map(|(cwd, _)| {
            branches(cwd).map(|l| l.into_iter().filter(|b| b != old).collect::<Vec<_>>())
        })
        .collect::<Result<_, _>>()
        .map_err(fail)?;
    let branch = free_branch_name(new, &names).map_err(fail)?;
    let mut renamed: Vec<&PathBuf> = Vec::new();
    for (cwd, _) in &cwds {
        match ochre_git::rename_branch_in(cwd, old, &branch) {
            Ok(()) => renamed.push(cwd),
            Err(e) => {
                // One name everywhere or the old one everywhere.
                for done in renamed {
                    let _ = ochre_git::rename_branch_in(done, &branch, old);
                }
                return Err(fail(e.to_string()));
            }
        }
    }
    Ok(branch)
}

// ---- Add a repository ---------------------------------------------------------------------------

/// Gives a tracked Git folder its worktree in a thread's task folder, on the thread's branch.
pub fn add_repository(
    folder: &TaskFolder,
    recorded_branch: &str,
    repository: &TrackedFolder,
    start_from_origin: bool,
    base_branch: Option<&str>,
) -> Result<TaskFolder, String> {
    let refuse = |d: String| Err::<TaskFolder, String>(d);
    let project_path = project_path(folder);
    // The thread's record lags a rename of its branch, so a checkout says which one it is.
    let checked_out = if folder.project_is_worktree {
        Some(project_path.clone())
    } else {
        folder.repositories.first().map(|r| p(&r.worktree_path))
    };
    let branch = checked_out
        .and_then(|c| ochre_git::checked_out_branch(&c).ok().flatten())
        .unwrap_or_else(|| recorded_branch.to_owned());
    let repository_path = resolve(Path::new(""), &repository.path);
    if !is_repository(&repository_path) {
        return refuse(format!("\"{}\" is not a Git repository.", repository.path));
    }
    if is_submodule(&repository_path) {
        return refuse(format!(
            "{} is a submodule, so it comes with its repository.",
            repository.name
        ));
    }
    if folder
        .repositories
        .iter()
        .any(|r| same_dir(Path::new(&r.repository_path), &repository_path))
    {
        return refuse(format!(
            "{} already has a worktree in this thread.",
            repository.name
        ));
    }
    let (root, anchor) = (p(&folder.root), p(&folder.anchor));
    if !is_within(&repository_path, &anchor) {
        return refuse(format!(
            "{} lies outside the folders this thread's worktree was laid out for. Start a new worktree thread to include it.",
            repository.name
        ));
    }
    let worktree_path = mapped(&root, &anchor, &repository_path);
    let project_root = p(&folder.project_root);
    let inside_linked_project = !folder.project_is_worktree
        && is_within(&repository_path, &project_root)
        && !same_dir(&repository_path, &project_root);
    // The link can be the path itself or a folder above it.
    let was_linked = inside_linked_project
        && std::fs::canonicalize(&worktree_path)
            .ok()
            .zip(std::fs::canonicalize(&repository_path).ok())
            .is_some_and(|(a, b)| a == b);
    let mut manifest = Manifest::default();
    let opened = if inside_linked_project {
        open_linked_path(
            &project_root,
            &project_path,
            &relative(&project_root, &repository_path),
            &mut manifest,
        )
        .map_err(|e| format!("Could not prepare the folder: {e}"))?
    } else {
        true
    };
    write_manifest(&root, &manifest);
    if !opened || occupied(&worktree_path) {
        return refuse(format!(
            "{} already holds files, so no worktree can go there.",
            worktree_path.display()
        ));
    }
    // The link the worktree took the place of comes back when the worktree does not stay.
    let relink = || {
        if was_linked {
            let _ = std::fs::remove_dir(&worktree_path);
            let mut m = Manifest::default();
            let _ = make_link(&repository_path, &worktree_path, &mut m);
        }
    };
    let existing = branches(&repository_path)
        .map_err(|e| format!("Could not list branches: {e}"))?
        .contains(&branch.to_owned());
    let made = (|| -> Result<(), String> {
        std::fs::create_dir_all(worktree_path.parent().unwrap_or(&worktree_path))
            .map_err(|e| e.to_string())?;
        if existing {
            // The thread's branch is already there, so it is checked out, not started again.
            ochre_git::add_worktree_at(&repository_path, &worktree_path, &branch, None)
                .map_err(|e| e.to_string())
        } else {
            let (start, _) =
                ochre_git::start_point(&repository_path, start_from_origin, base_branch)
                    .map_err(|e| e.to_string())?;
            ochre_git::add_worktree_at(&repository_path, &worktree_path, &branch, Some(&start))
                .map_err(|e| e.to_string())
        }
    })();
    if let Err(e) = made {
        // Git keeps a worktree whose post-checkout hook failed; nothing records it, so it goes.
        if occupied(&worktree_path) {
            let _ = ochre_git::remove_worktree(&repository_path, &worktree_path, false, true);
            if !existing {
                let _ = ochre_git::delete_local_branch(&repository_path, &branch);
            }
        }
        relink();
        return refuse(format!(
            "Could not create the {} worktree: {e}",
            repository.name
        ));
    }
    let mut updated = folder.clone();
    updated.repositories.push(TaskFolderRepository {
        repository_path: clean(&repository_path),
        worktree_path: clean(&worktree_path),
        name: repository.name.clone(),
    });
    Ok(updated)
}

// ---- Restore ------------------------------------------------------------------------------------

/// A checkout that is not the thread's worktree sits where one of its worktrees belongs.
pub fn blocked_message(folder: &str) -> String {
    let which = if folder.is_empty() {
        "The thread's folder".to_owned()
    } else {
        format!("The {folder} folder")
    };
    format!(
        "{which} holds a separate checkout instead of the thread's worktree. Move it away and try again."
    )
}

/// Puts back whatever is missing: the project's layout command first, when it may run, then a
/// plain checkout of whatever is still missing. `recreate` checks a branch out again at a path.
pub fn restore(
    folder: &TaskFolder,
    branch: &str,
    gate: &LayoutGate,
    added: &[TrackedFolder],
    recreate: &dyn Fn(&Checkout) -> Result<(), String>,
) -> Result<TaskFolder, String> {
    let root = p(&folder.root);
    let project_root = p(&folder.project_root);
    let project_path = project_path(folder);
    let mut folder = folder.clone();
    // A package manager may replace an excluded dependency's worktree with its own clone. The
    // thread resumes without it instead of refusing the clone, unless the project tracks it by hand.
    let file = crate::project_file::read(&project_root);
    let ignored: Vec<PathBuf> = file
        .ignored_repositories()
        .iter()
        .map(|e| resolve(&project_root, e))
        .collect();
    folder.repositories.retain(|r| {
        let cloned = ignored
            .iter()
            .any(|i| is_within(Path::new(&r.repository_path), i))
            && is_within(Path::new(&r.repository_path), &project_root)
            && is_within(Path::new(&r.worktree_path), &project_path)
            && std::fs::symlink_metadata(Path::new(&r.worktree_path).join(".git"))
                .is_ok_and(|m| m.is_dir());
        let explicit = added
            .iter()
            .any(|a| same_dir(Path::new(&a.path), Path::new(&r.repository_path)));
        !cloned || explicit
    });
    let missing = !project_path.exists()
        || folder
            .repositories
            .iter()
            .any(|r| !Path::new(&r.worktree_path).exists());
    if missing {
        match gate.command(&project_root, LayoutKind::Create) {
            Err(refusal) => {
                tracing::info!(root = %root.display(), %refusal, "restoring plain checkouts in place of the project's worktree layout")
            }
            Ok(Some(text)) => {
                std::fs::create_dir_all(&root)
                    .map_err(|e| format!("Could not restore the worktrees: {e}"))?;
                let repositories: Vec<PathBuf> = folder
                    .repositories
                    .iter()
                    .map(|r| p(&r.repository_path))
                    .collect();
                if let Err(e) = run_layout_command(
                    gate,
                    LayoutKind::Create,
                    &text,
                    &project_root,
                    &root,
                    &project_path,
                    branch,
                    None,
                    &repositories,
                    &|| Ok(true),
                    LAYOUT_COMMAND_TIMEOUT,
                ) {
                    tracing::warn!(error = %e, "the project's worktree layout command failed on restore");
                }
            }
            Ok(None) => {}
        }
    }
    let recreate_missing = |checkout: &Checkout| -> Result<(), String> {
        if is_repository(&checkout.worktree_path) {
            // Another checkout in its place is not the thread's: resuming there would work on it.
            if linked_git_dir(checkout).is_some() {
                return Ok(());
            }
            let shown = if is_within(&checkout.worktree_path, &project_path) {
                relative(&project_path, &checkout.worktree_path)
                    .to_string_lossy()
                    .into_owned()
            } else {
                clean(&checkout.worktree_path)
            };
            return Err(blocked_message(&shown));
        }
        std::fs::create_dir_all(
            checkout
                .worktree_path
                .parent()
                .unwrap_or(&checkout.worktree_path),
        )
        .map_err(|e| format!("Could not restore the worktrees: {e}"))?;
        recreate(checkout)
    };
    if folder.project_is_worktree {
        recreate_missing(&Checkout {
            worktree_path: project_path.clone(),
            repository_path: project_root.clone(),
        })?;
    } else if !project_path.exists() {
        let tracked: Vec<PathBuf> =
            crate::workspace_folders::project_folders(&clean(&project_root), added)
                .into_iter()
                .map(|(f, _)| PathBuf::from(f.path))
                .filter(|f| is_repository(f))
                .chain(folder.repositories.iter().map(|r| p(&r.repository_path)))
                .collect();
        let mut manifest = Manifest::default();
        link_folder(&project_root, &project_path, &tracked, &mut manifest)
            .map_err(|e| format!("Could not restore the worktrees: {e}"))?;
        write_manifest(&root, &manifest);
    }
    let mut repositories: Vec<&TaskFolderRepository> = folder.repositories.iter().collect();
    repositories.sort_by_key(|r| depth(Path::new(&r.worktree_path)));
    for r in repositories {
        recreate_missing(&Checkout {
            worktree_path: p(&r.worktree_path),
            repository_path: p(&r.repository_path),
        })?;
    }
    Ok(folder)
}

#[cfg(test)]
#[path = "task_folders_tests.rs"]
mod tests;
