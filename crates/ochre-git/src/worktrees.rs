//! Thread worktrees: the temporary checkouts a thread runs in, ported from T3 Code's
//! `ThreadLaunchService` provisioning and `GitVcsDriver`'s worktree commands.
//!
//! The semantics kept from the original:
//!
//! - A launch that names no branch gets a temporary one, `ochre/<8 hex>` where T3 builds
//!   `t3/<8 hex>`; [is_temporary_branch] recognizes it and its flattened `ochre-<8 hex>` form.
//! - Git cannot create a ref whose path is the parent or child of an existing ref, so a branch
//!   named `ochre` flattens temporary names, and an explicit name that would nest under or over
//!   an existing branch is refused before Git can fail cryptically.
//! - `git worktree add` reads `-` as the previous checkout and accepts remote-tracking branches;
//!   both are validated the way the original does (`-` probed as `@{-1}`, `:/text` never probed).
//! - Removal refuses uncommitted changes unless forced, and already-gone removals are no-ops.

pub use ochre_wire::git::GitRef;
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::{CheckpointError, WorktreeError};
use crate::process::{GitOutput, RepoInfo, git, git_config_write, os_args};
use crate::removal::remove_linked_worktree;
use crate::vcs::split_remote_branch;
pub use ochre_wire::git::BranchNamingMode;

/// Where T3 spells temporary worktree branches `t3/…`, Ochre spells them `ochre/…`.
const WORKTREE_BRANCH_PREFIX: &str = "ochre";
/// The random token inside a temporary branch name.
const TEMPORARY_TOKEN_HEX: usize = 8;
/// Conventional default-branch names, tried when a remote records no default.
const CONVENTIONAL_DEFAULT_BRANCHES: [&str; 2] = ["main", "master"];
/// Suffixes tried when a rename's target name is taken, as in the original.
const RENAME_SUFFIX_LIMIT: u32 = 100;

/// A worktree created by [create_worktree].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Worktree {
    /// The worktree's checkout path.
    pub path: PathBuf,
    /// The branch checked out in it.
    pub branch: String,
    /// The base the branch started from, as the caller named it.
    pub base_ref: String,
    /// What checking out the submodules did and how long it took, for a setup card; not stored.
    #[serde(skip)]
    pub submodules: Option<(SubmoduleOutcome, std::time::Duration)>,
}

/// One entry of `git worktree list --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WorktreeInfo {
    pub path: PathBuf,
    /// The commit HEAD sits at.
    pub head: Option<String>,
    /// The checked-out branch, `None` for a detached or bare entry.
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
    pub locked: bool,
    pub prunable: bool,
}

/// The ref a new worktree starts from: the current branch when HEAD sits on one, else the
/// primary remote's default branch, following T3's scheduled-task base resolution.
pub fn default_base(repo: &Path) -> Result<String, WorktreeError> {
    let info = RepoInfo::resolve(repo)?;
    if info.head.is_some()
        && let Some(branch) = current_branch(repo)?
    {
        return Ok(branch);
    }
    if let Some(remote) = primary_remote_name(repo)? {
        let mut candidates = resolve_default_branch_name(repo, &remote)?
            .map(|default| vec![default])
            .unwrap_or_default();
        candidates.extend(
            CONVENTIONAL_DEFAULT_BRANCHES
                .iter()
                .map(|name| (*name).to_owned()),
        );
        for branch in candidates {
            if ref_exists(repo, &format!("refs/remotes/{remote}/{branch}"))? {
                return Ok(format!("{remote}/{branch}"));
            }
        }
    }
    for branch in CONVENTIONAL_DEFAULT_BRANCHES {
        if ref_exists(repo, &format!("refs/heads/{branch}"))? {
            return Ok(branch.to_owned());
        }
    }
    Ok(CONVENTIONAL_DEFAULT_BRANCHES[0].to_owned())
}

/// Early validation of a worktree base, as T3's `checkWorktreeBase` does: missing repository,
/// then a base that resolves to nothing. A base that names any ref is accepted because
/// `git worktree add` decides; a repository without commits accepts everything here and
/// reports at creation.
pub fn check_base(repo: &Path, base_ref: &str) -> Result<(), WorktreeError> {
    let info = RepoInfo::resolve(repo)?;
    refuse_option_like_base(base_ref)?;
    // `:/text` is a commit search, which cannot be asked for a commit type.
    if base_ref.starts_with(':') {
        return Ok(());
    }
    if has_commit(repo, base_probe(base_ref))? {
        return Ok(());
    }
    // git worktree add accepts remote-tracking branches; let Git decide when any matching ref exists.
    if has_ref_named(repo, base_ref)? {
        return Ok(());
    }
    if info.head.is_none() {
        return Ok(());
    }
    Err(WorktreeError::BaseRefDoesNotResolve {
        base_ref: base_ref.to_owned(),
        repo: repo.to_path_buf(),
    })
}

/// Creates a worktree of `repo` at a fresh path under `worktrees_dir`, checking out `base_ref`
/// on a new branch: a temporary `ochre/<hex>` name when `branch` is `None`.
pub fn create_worktree(
    repo: &Path,
    worktrees_dir: &Path,
    base_ref: &str,
    branch: Option<&str>,
) -> Result<Worktree, WorktreeError> {
    create_worktree_with_prefix(repo, worktrees_dir, base_ref, branch, None)
}

/// [create_worktree] where a generated temporary name may take `static_prefix` (T3's static
/// branch naming, `<prefix>/<hex>`; an empty prefix gives a bare `<hex>`) instead of `ochre/`.
pub fn create_worktree_with_prefix(
    repo: &Path,
    worktrees_dir: &Path,
    base_ref: &str,
    branch: Option<&str>,
    static_prefix: Option<&str>,
) -> Result<Worktree, WorktreeError> {
    refuse_option_like_base(base_ref)?;
    if let Some(branch) = branch {
        refuse_option_like_branch(branch)?;
    }
    let info = RepoInfo::resolve(repo)?;
    // A tracked subfolder is a monorepo package; an untracked one only sits inside the repository.
    if !info.prefix.is_empty() && !subfolder_is_tracked(repo)? {
        return Err(WorktreeError::UntrackedSubfolder {
            cwd: repo.to_path_buf(),
        });
    }
    if info.head.is_none() {
        return Err(WorktreeError::NoCommits {
            repo: repo.to_path_buf(),
        });
    }

    let generated_temporary = branch.is_none();
    let mut branch_name = match branch {
        Some(name) => name.to_owned(),
        None => match static_prefix {
            Some(prefix) => {
                let token = build_temporary_branch_name(scratch_hex);
                let token = token.rsplit('/').next().unwrap_or_default().to_owned();
                format_generated_branch_name(&token, BranchNamingMode::Static, prefix)
            }
            None => build_temporary_branch_name(scratch_hex),
        },
    };
    let temporary = generated_temporary || is_temporary_branch(&branch_name);

    if let Some(requested) = branch {
        // Provisioning flattens temporary names that collide, so only explicit ones are refused.
        if local_branches(repo)?
            .iter()
            .any(|existing| existing == requested)
        {
            return Err(WorktreeError::BranchExists {
                branch: requested.to_owned(),
                repo: repo.to_path_buf(),
            });
        }
    }
    if temporary {
        // Git cannot create a ref nested under an existing one (`refs/heads/ochre` blocks
        // `refs/heads/ochre/<hex>`), so a colliding prefix flattens the name to a sibling.
        let parts: Vec<&str> = branch_name.split('/').collect();
        for depth in 1..parts.len() {
            let prefix = parts[..depth].join("/");
            if has_commit(repo, &format!("refs/heads/{prefix}"))? {
                branch_name = if generated_temporary {
                    branch_name.replace('/', "-")
                } else {
                    flatten_temporary_branch_name(&branch_name)
                };
                break;
            }
        }
    } else if let Some(requested) = branch {
        // A branch nested under a name (`ochre-fix/child`) blocks it as surely as one with it.
        let conflicting = local_branches(repo)?.into_iter().find(|existing| {
            existing.starts_with(&format!("{requested}/"))
                || requested.starts_with(&format!("{existing}/"))
        });
        if let Some(conflicting) = conflicting {
            return Err(WorktreeError::BranchRefConflict {
                branch: requested.to_owned(),
                conflicting_branch: conflicting,
            });
        }
    }

    if !base_ref.starts_with(':') {
        let probe = base_probe(base_ref);
        if !has_commit(repo, probe)? && !has_ref_named(repo, base_ref)? {
            return Err(WorktreeError::BaseRefDoesNotResolve {
                base_ref: base_ref.to_owned(),
                repo: repo.to_path_buf(),
            });
        }
    }

    let path = worktree_path(repo, worktrees_dir, &branch_name)?;
    add_with_branch(repo, &path, &branch_name, base_ref)?;

    let started = std::time::Instant::now();
    let submodules = init_submodules(&path);
    let took = started.elapsed();
    Ok(Worktree {
        path,
        branch: branch_name,
        base_ref: base_ref.to_owned(),
        submodules: Some((submodules, took)),
    })
}

/// A free folder under `worktrees_dir` for a worktree of `branch`.
pub fn worktree_path(
    repo: &Path,
    worktrees_dir: &Path,
    branch: &str,
) -> Result<PathBuf, WorktreeError> {
    if !worktrees_dir.is_absolute() || worktrees_dir.parent().is_none() {
        return Err(WorktreeError::InvalidWorktreesDir {
            dir: worktrees_dir.to_path_buf(),
        });
    }
    let repo_name = repository_root(repo)?
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    // The same repository and branch always produce the same folder, so a folder left by an
    // earlier worktree must not block it; the suffix loop keeps the name unique.
    let common_dir = RepoInfo::resolve(repo)?.common_dir;
    let identity = format!("{}\0{branch}", common_dir.display());
    let slug = branch_slug(branch);
    let parent = worktrees_dir.join(&repo_name);
    let stem = format!("{slug}-{:016x}", stable_hash(&identity));
    let mut path = parent.join(&stem);
    let mut suffix = 2;
    while path.exists() {
        path = parent.join(format!("{stem}-{suffix}"));
        suffix += 1;
    }
    Ok(path)
}

/// Renames the branch checked out in `worktree` to `new_name` — promoting a temporary branch —
/// with T3's conflict handling: a name blocked by a parent ref flattens to a sibling, a taken
/// name takes the first free `-<n>` suffix.
pub fn rename_branch(worktree: &Path, new_name: &str) -> Result<String, WorktreeError> {
    if new_name.is_empty() || new_name.starts_with('-') {
        return Err(WorktreeError::InvalidRef {
            name: new_name.to_owned(),
            reason: "Git parses a leading dash as an option".to_owned(),
        });
    }
    let old = current_branch(worktree)?.ok_or_else(|| WorktreeError::DetachedHead {
        path: worktree.to_path_buf(),
    })?;
    rename_branch_from(worktree, &old, new_name)
}

/// [`rename_branch`] of `old` only, refused when `worktree` is on another branch: an agent can have
/// made one of its own, or checked out someone's, since the caller looked.
pub fn rename_branch_from(
    worktree: &Path,
    old: &str,
    new_name: &str,
) -> Result<String, WorktreeError> {
    if current_branch(worktree)?.as_deref() != Some(old) {
        return Err(WorktreeError::NotCheckedOut {
            branch: old.to_owned(),
            path: worktree.to_path_buf(),
        });
    }
    if old == new_name {
        return Ok(old.to_owned());
    }
    let target = resolve_available_branch_name(worktree, new_name)?;
    let renamed = git(
        worktree,
        &os_args(&["branch", "-m", "--", old, &target]),
        &[],
        None,
        true,
    )?;
    if renamed.code == 0 {
        return Ok(target);
    }
    // Git exits non-zero after moving the ref when it cannot rewrite the locked config.
    let old_exists = ref_exists(worktree, &format!("refs/heads/{old}"))?;
    let target_exists = ref_exists(worktree, &format!("refs/heads/{target}"))?;
    if !old_exists && target_exists {
        return Ok(target);
    }
    Err(git_failure("git branch -m", &renamed))
}

/// Removes the worktree at `path`, refusing uncommitted changes unless `force`. When
/// `delete_branch_if_temporary` is set, a temporary branch the worktree had is deleted too.
/// Removing a worktree that is already gone is a no-op, as outside Git can remove worktrees. One
/// that cannot be removed whole, as when a program has a file in it open, stays as it was.
pub fn remove_worktree(
    repo: &Path,
    path: &Path,
    delete_branch_if_temporary: bool,
    force: bool,
) -> Result<(), WorktreeError> {
    // Git also matches a worktree by its short name, which can name a different folder than
    // this path; joining keeps Git and the branch read below on one directory.
    let target = repo.join(path);
    // Best-effort: a worktree that is already gone has no branch to read, and Git's own
    // refusal below reports an unreadable one.
    let branch = current_branch(&target).ok().flatten();
    if !force {
        // Git's own refusal honors `status.showUntrackedFiles=no` and would delete them; ours
        // must not.
        let status = git(
            &target,
            &os_args(&[
                "-c",
                "status.showUntrackedFiles=normal",
                "status",
                "--porcelain",
                "--ignore-submodules=none",
            ]),
            &[],
            None,
            true,
        );
        if let Ok(status) = status
            && !status.text().is_empty()
        {
            return Err(WorktreeError::WorktreeDirty { path: target });
        }
    }

    if let Err(stderr) = remove_linked_worktree(repo, &target, force) {
        if target.symlink_metadata().is_err() && stderr.contains("is not a working tree") {
            let _ = git(repo, &os_args(&["worktree", "prune"]), &[], None, true);
            return Ok(());
        }
        return Err(CheckpointError::Git {
            operation: "worktree remove".to_owned(),
            code: 128,
            stderr,
        }
        .into());
    }

    if delete_branch_if_temporary
        && let Some(branch) = branch.filter(|name| is_temporary_branch(name))
        && !has_commits_of_its_own(repo, &branch)?
    {
        git(
            repo,
            &os_args(&["branch", "-D", "--", &branch]),
            &[],
            None,
            false,
        )?;
    }
    Ok(())
}

/// Whether deleting `branch` would leave commits that no other branch, tag or remote has.
fn has_commits_of_its_own(repo: &Path, branch: &str) -> Result<bool, CheckpointError> {
    let own = git(
        repo,
        &os_args(&[
            "rev-list",
            "--max-count=1",
            &format!("refs/heads/{branch}"),
            "--not",
            &format!("--exclude={branch}"),
            "--branches",
            "--remotes",
            "--tags",
        ]),
        &[],
        None,
        true,
    )?;
    Ok(own.code != 0 || !own.text().is_empty())
}

/// Lists the repository's worktrees, parsed from `git worktree list --porcelain -z` (older Git
/// falls back to line output, normalized to the same NUL-separated records).
pub fn list_worktrees(repo: &Path) -> Result<Vec<WorktreeInfo>, WorktreeError> {
    RepoInfo::resolve(repo)?;
    let zipped = git(
        repo,
        &os_args(&["worktree", "list", "--porcelain", "-z"]),
        &[],
        None,
        true,
    )?;
    let raw = if zipped.code == 0 {
        zipped.stdout
    } else {
        let lines = git(
            repo,
            &os_args(&["worktree", "list", "--porcelain"]),
            &[],
            None,
            false,
        )?;
        lines
            .stdout
            .into_iter()
            .map(|byte| if byte == b'\n' { 0 } else { byte })
            .collect()
    };
    Ok(parse_worktree_list(&raw))
}

/// True for a temporary worktree branch: `ochre/<8 hex>`, its flattened `ochre-<8 hex>` form,
/// or a `ochre/<uuid v4>` name from an older build, spelled with either separator and any case.
pub fn is_temporary_branch(name: &str) -> bool {
    let normalized = name.trim().to_lowercase();
    let Some(rest) = normalized.strip_prefix(WORKTREE_BRANCH_PREFIX) else {
        return false;
    };
    let Some(after_separator) = rest.strip_prefix(['-', '/']) else {
        return false;
    };
    let separator = &rest[..1];
    is_hex_token(after_separator) || (separator == "/" && is_uuid_v4(after_separator))
}

/// Builds a temporary branch name from `random_hex`, ported from T3's
/// `buildTemporaryWorktreeBranchName`: the first 8 hex characters of `random_hex(4)`.
pub fn build_temporary_branch_name(random_hex: impl FnOnce(usize) -> String) -> String {
    let token: String = random_hex(4)
        .to_lowercase()
        .chars()
        .filter(|c| matches!(c, '0'..='9' | 'a'..='f'))
        .take(TEMPORARY_TOKEN_HEX)
        .collect();
    format!("{WORKTREE_BRANCH_PREFIX}/{token}")
}

/// Flattens a temporary `ochre/<hex>` name to `ochre-<hex>` because an existing `ochre`
/// branch blocks nested refs, ported from T3's `flattenTemporaryWorktreeBranchName`.
pub fn flatten_temporary_branch_name(name: &str) -> String {
    let normalized = name.trim().to_lowercase();
    let token_start = normalized
        .find(['-', '/'])
        .map_or(0, |position| position + 1);
    let token_end = (token_start + TEMPORARY_TOKEN_HEX).min(normalized.len());
    let token = &normalized[token_start..token_end];
    format!("{WORKTREE_BRANCH_PREFIX}-{token}")
}

/// `git worktree add` reads `-` as the previous checkout, so probes resolve it the same way.
fn base_probe(base_ref: &str) -> &str {
    if base_ref == "-" { "@{-1}" } else { base_ref }
}

/// `base_ref` as Git should read it: a local branch by its full name, since a tag of the same
/// name comes first (T3 #61238).
fn qualified_branch(repo: &Path, base_ref: &str) -> Result<String, CheckpointError> {
    let full = format!("refs/heads/{base_ref}");
    let is_branch = !base_ref.starts_with([':', '-']) && ref_exists(repo, &full)?;
    Ok(if is_branch { full } else { base_ref.to_owned() })
}

/// `git worktree add` at `path` with a new branch `branch` started at `base_ref`. A failure takes
/// the branch away again, which would refuse the next try (T3 #28373); Git keeps it when a failed
/// hook left the checkout.
fn add_with_branch(
    repo: &Path,
    path: &Path,
    branch: &str,
    base_ref: &str,
) -> Result<(), WorktreeError> {
    // Tracking is written afterwards: Git makes no worktree at all while the config is locked.
    let mut add = os_args(&["worktree", "add", "--no-track", "-b", branch, "--"]);
    add.push(OsString::from(path.as_os_str()));
    add.push(OsString::from(qualified_branch(repo, base_ref)?));
    let existed = ref_exists(repo, &format!("refs/heads/{branch}"))?;
    let added = git(repo, &add, &[], None, true)?;
    if added.code != 0 {
        if !existed {
            let _ = delete_local_branch(repo, branch);
        }
        return Err(git_failure("git worktree add", &added));
    }
    let _ = record_branch_base(repo, branch, base_ref);
    Ok(())
}

/// Writes down which branch `branch` was cut from, without which a pull request falls back to the
/// default branch: under T3's keys its name on the host, and for a remote branch the ref too, as
/// the upstream as well. A commit or a tag is no branch to merge into.
fn record_branch_base(repo: &Path, branch: &str, base_ref: &str) -> Result<(), CheckpointError> {
    let full = git(
        repo,
        &os_args(&[
            "rev-parse",
            "--symbolic-full-name",
            "--verify",
            "--quiet",
            &qualified_branch(repo, base_probe(base_ref))?,
        ]),
        &[],
        None,
        true,
    )?;
    if full.code != 0 {
        return Ok(());
    }
    let full = full.text();
    let set = |key: &str, value: &str| {
        let key = format!("branch.{branch}.{key}");
        git_config_write(repo, &["config", &key, value])
    };
    if let Some(name) = full.strip_prefix("refs/heads/") {
        set("t3-merge-base", name)?;
    } else if let Some(rest) = full.strip_prefix("refs/remotes/") {
        let track = format!("--set-upstream-to={full}");
        git_config_write(repo, &["branch", &track, "--", branch])?;
        if let Ok(Some((_, name))) = split_remote_branch(repo, rest) {
            set("t3-merge-base", &name)?;
            set("t3-merge-base-ref", &full)?;
        }
    }
    Ok(())
}

fn refuse_option_like_base(base_ref: &str) -> Result<(), WorktreeError> {
    if base_ref.is_empty() {
        return Err(WorktreeError::InvalidRef {
            name: base_ref.to_owned(),
            reason: "a base ref is required".to_owned(),
        });
    }
    // Pre-2.44 Git cannot guard with --end-of-options, and a lone dash still means the
    // previous checkout.
    if base_ref.starts_with('-') && base_ref != "-" {
        return Err(WorktreeError::InvalidRef {
            name: base_ref.to_owned(),
            reason: "Git parses a leading dash as an option; only '-' meaning the previous \
                    checkout is allowed"
                .to_owned(),
        });
    }
    Ok(())
}

fn refuse_option_like_branch(branch: &str) -> Result<(), WorktreeError> {
    if branch.is_empty() {
        return Err(WorktreeError::InvalidRef {
            name: branch.to_owned(),
            reason: "a branch name is required".to_owned(),
        });
    }
    if branch.starts_with('-') {
        return Err(WorktreeError::InvalidRef {
            name: branch.to_owned(),
            reason: "Git parses a leading dash as an option".to_owned(),
        });
    }
    Ok(())
}

/// The branch HEAD sits on, `None` when HEAD is detached; takes the full ref and strips the
/// prefix itself because `--abbrev-ref` prints `heads/<name>` when a tag shares the name.
fn current_branch(worktree: &Path) -> Result<Option<String>, CheckpointError> {
    let out = git(
        worktree,
        &os_args(&["symbolic-ref", "--quiet", "HEAD"]),
        &[],
        None,
        true,
    )?;
    if out.code != 0 {
        return Ok(None);
    }
    Ok(out
        .text()
        .strip_prefix("refs/heads/")
        .filter(|name| !name.is_empty())
        .map(str::to_owned))
}

fn has_commit(repo: &Path, ref_name: &str) -> Result<bool, CheckpointError> {
    let probe = format!("{ref_name}^{{commit}}");
    let out = git(
        repo,
        &os_args(&["rev-parse", "--verify", "-q", &probe]),
        &[],
        None,
        true,
    )?;
    Ok(out.code == 0)
}

fn ref_exists(repo: &Path, full_ref: &str) -> Result<bool, CheckpointError> {
    let out = git(
        repo,
        &os_args(&["show-ref", "--verify", "-q", full_ref]),
        &[],
        None,
        true,
    )?;
    Ok(out.code == 0)
}

fn local_branches(repo: &Path) -> Result<Vec<String>, CheckpointError> {
    let out = git(
        repo,
        &os_args(&["for-each-ref", "--format=%(refname:strip=2)", "refs/heads/"]),
        &[],
        None,
        false,
    )?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect())
}

fn has_ref_named(repo: &Path, ref_name: &str) -> Result<bool, CheckpointError> {
    // Pattern characters would widen the ref match.
    if ref_name.contains(['*', '?', '[', '\\']) {
        return Ok(false);
    }
    let pattern = format!("refs/**/{ref_name}");
    let out = git(
        repo,
        &os_args(&["for-each-ref", "--count=1", "--format=%(refname)", &pattern]),
        &[],
        None,
        false,
    )?;
    Ok(!out.text().is_empty())
}

fn repository_root(repo: &Path) -> Result<PathBuf, CheckpointError> {
    let out = git(
        repo,
        &os_args(&["rev-parse", "--show-toplevel"]),
        &[],
        None,
        false,
    )?;
    Ok(PathBuf::from(out.text()))
}

/// A tracked subfolder can host a worktree; `HEAD:./` fails from an untracked one.
fn subfolder_is_tracked(repo: &Path) -> Result<bool, CheckpointError> {
    let out = git(
        repo,
        &os_args(&["rev-parse", "--verify", "-q", "HEAD:./"]),
        &[],
        None,
        true,
    )?;
    Ok(out.code == 0)
}

/// The first configured remote, preferring `origin`, as T3's primary-remote resolution does.
fn primary_remote_name(repo: &Path) -> Result<Option<String>, CheckpointError> {
    let out = git(repo, &os_args(&["remote"]), &[], None, false)?;
    let names: Vec<String> = out
        .text()
        .lines()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    Ok(names
        .iter()
        .find(|name| name.as_str() == "origin")
        .cloned()
        .or_else(|| names.first().cloned()))
}

/// The branch `refs/remotes/<remote>/HEAD` points at, `None` when the remote records no
/// default. Unlike `symbolic-ref`, `rev-parse --verify` fails when the branch is gone.
fn resolve_default_branch_name(
    repo: &Path,
    remote: &str,
) -> Result<Option<String>, CheckpointError> {
    let head_ref = format!("refs/remotes/{remote}/HEAD");
    let out = git(
        repo,
        &os_args(&[
            "rev-parse",
            "--verify",
            "-q",
            "--symbolic-full-name",
            &head_ref,
        ]),
        &[],
        None,
        true,
    )?;
    if out.code != 0 {
        return Ok(None);
    }
    let prefix = format!("refs/remotes/{remote}/");
    let head = out.text();
    let branch = head.strip_prefix(&prefix);
    Ok(branch
        .filter(|name| !name.is_empty() && *name != "HEAD")
        .map(str::to_owned))
}

/// Picks the branch name `git branch -m` can actually move to, ported from T3's
/// `resolveAvailableBranchName`: case variants are reserved, ancestor refs flatten to a
/// sibling, and a taken name takes the first free `-<n>` suffix.
fn resolve_available_branch_name(repo: &Path, requested: &str) -> Result<String, WorktreeError> {
    let names = local_branches(repo)?;
    let lowercased: Vec<String> = names.iter().map(|name| name.to_lowercase()).collect();
    // A branch nested under a name blocks it as surely as one with the name.
    let mut blocked: HashSet<String> = lowercased.iter().cloned().collect();
    for name in &lowercased {
        let segments: Vec<&str> = name.split('/').collect();
        for index in 1..segments.len() {
            blocked.insert(segments[..index].join("/"));
        }
    }
    let segments: Vec<&str> = requested.split('/').collect();
    // An ancestor ref blocks every suffix beneath it, so flatten to a sibling.
    let blocked_by_parent = (1..segments.len())
        .any(|index| lowercased.contains(&segments[..index].join("/").to_lowercase()));
    let desired = if blocked_by_parent {
        segments.join("-")
    } else {
        requested.to_owned()
    };
    if !blocked.contains(&desired.to_lowercase()) {
        return Ok(desired);
    }
    for suffix in 1..=RENAME_SUFFIX_LIMIT {
        let candidate = format!("{desired}-{suffix}");
        if !blocked.contains(&candidate.to_lowercase()) {
            return Ok(candidate);
        }
    }
    Err(WorktreeError::BranchNameUnavailable {
        requested: requested.to_owned(),
    })
}

/// The worktree folder stem: the branch with `/` flattened, trimmed to 23 UTF-8 bytes so the
/// hash suffix leaves room for files on Windows.
fn branch_slug(branch: &str) -> String {
    let flattened = branch.replace('/', "-");
    let mut slug = String::new();
    for character in flattened.chars() {
        if slug.len() + character.len_utf8() > 23 {
            break;
        }
        slug.push(character);
    }
    slug
}

/// The worktree folder's identity hash: T3 hashes `<common dir>\0<branch>` with SHA-256; Ochre
/// uses FNV-1a so the crate keeps no crypto dependency. Uniqueness comes from the suffix loop.
fn stable_hash(identity: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in identity.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// A hex token for temporary branch names, unique within and across processes, like the
/// checkpoint scratch index's name. The length parameter mirrors the original's
/// `randomHex(byteLength)`.
fn scratch_hex(byte_length: usize) -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    // Every varying input feeds the low 32 bits the token is cut from.
    let mixed = nanos ^ (u64::from(std::process::id()) << 16) ^ sequence;
    format!(
        "{:0width$x}",
        (mixed as u32) as u64,
        width = byte_length * 2
    )
}

fn git_failure(operation: &str, out: &GitOutput) -> WorktreeError {
    CheckpointError::Git {
        operation: operation.to_owned(),
        code: out.code,
        stderr: out.stderr_text(),
    }
    .into()
}

fn is_hex_token(value: &str) -> bool {
    value.len() == TEMPORARY_TOKEN_HEX
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// `xxxxxxxx-xxxx-4xxx-[89ab]xxx-xxxxxxxxxxxx`, the UUID form of the original's pattern.
fn is_uuid_v4(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-'
        && bytes[14] == b'4'
        && matches!(bytes[19], b'8'..=b'9' | b'a'..=b'b')
        && [
            0, 1, 2, 3, 4, 5, 6, 7, 9, 10, 11, 12, 15, 16, 17, 20, 21, 22, 24, 25, 26, 27, 28, 29,
            30, 31, 32, 33, 34, 35,
        ]
        .into_iter()
        .all(|index| matches!(bytes[index], b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Default)]
struct WorktreeRecord {
    path: Option<PathBuf>,
    head: Option<String>,
    branch: Option<String>,
    detached: bool,
    bare: bool,
    locked: bool,
    prunable: bool,
}

impl WorktreeRecord {
    /// Records end with an empty field; one without a path is not a worktree entry.
    fn finish(&mut self, entries: &mut Vec<WorktreeInfo>) {
        if let Some(path) = self.path.take() {
            entries.push(WorktreeInfo {
                path,
                head: self.head.take(),
                branch: self.branch.take(),
                detached: self.detached,
                bare: self.bare,
                locked: self.locked,
                prunable: self.prunable,
            });
        }
        self.detached = false;
        self.bare = false;
        self.locked = false;
        self.prunable = false;
    }
}

fn parse_worktree_list(raw: &[u8]) -> Vec<WorktreeInfo> {
    let mut entries = Vec::new();
    let mut record = WorktreeRecord::default();
    for field in String::from_utf8_lossy(raw).split('\0') {
        if field.is_empty() {
            record.finish(&mut entries);
        } else if let Some(path) = field.strip_prefix("worktree ") {
            record.path = Some(PathBuf::from(path));
        } else if let Some(head) = field.strip_prefix("HEAD ") {
            record.head = Some(head.to_owned());
        } else if let Some(branch) = field.strip_prefix("branch refs/heads/") {
            record.branch = Some(branch.to_owned());
        } else if field == "detached" {
            record.detached = true;
        } else if field == "bare" {
            record.bare = true;
        } else if field == "locked" || field.starts_with("locked ") {
            record.locked = true;
        } else if field == "prunable" || field.starts_with("prunable ") {
            record.prunable = true;
        }
    }
    record.finish(&mut entries);
    entries
}

/// The refs of the repository at `cwd`, most recently committed first, with the current branch
/// and then the default branch on top. Remote `HEAD` aliases are left out.
pub fn list_refs(cwd: &Path) -> Result<Vec<GitRef>, WorktreeError> {
    let out = git(
        cwd,
        &os_args(&[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)%00%(HEAD)%00%(worktreepath)",
            "refs/heads",
            "refs/remotes",
        ]),
        &[],
        None,
        false,
    )?;
    let here = repository_root(cwd).ok();
    let remote = primary_remote_name(cwd)?;
    let default = match &remote {
        Some(r) => resolve_default_branch_name(cwd, r)?,
        None => None,
    }
    .or_else(|| {
        let locals = local_branches(cwd).ok()?;
        CONVENTIONAL_DEFAULT_BRANCHES
            .iter()
            .find(|b| locals.iter().any(|l| l == *b))
            .map(|b| (*b).to_owned())
    });
    let mut refs: Vec<GitRef> = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut parts = line.split('\0');
        let (Some(full), Some(head), worktree) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let (name, is_remote) = if let Some(n) = full.strip_prefix("refs/heads/") {
            (n, false)
        } else if let Some(n) = full.strip_prefix("refs/remotes/") {
            if n.ends_with("/HEAD") {
                continue;
            }
            (n, true)
        } else {
            continue;
        };
        let worktree_path = worktree
            .filter(|w| !w.is_empty())
            .filter(|w| here.as_ref().is_none_or(|h| !same_dir(h, Path::new(w))))
            .map(str::to_owned);
        let is_default = default.as_deref().is_some_and(|d| {
            if is_remote {
                remote
                    .as_deref()
                    .is_some_and(|r| name == format!("{r}/{d}"))
            } else {
                name == d
            }
        });
        refs.push(GitRef {
            name: name.to_owned(),
            remote: is_remote,
            current: head == "*",
            default: is_default,
            worktree_path,
        });
    }
    // A detached worktree that is rebasing or bisecting a branch still holds it (T3 #58009).
    for info in list_worktrees(cwd).unwrap_or_default() {
        if !info.detached || info.prunable || info.bare {
            continue;
        }
        if here.as_ref().is_some_and(|h| same_dir(h, &info.path)) {
            continue;
        }
        let Some(held) = operation_branch(&info.path) else {
            continue;
        };
        if let Some(r) = refs
            .iter_mut()
            .find(|r| !r.remote && r.name == held && r.worktree_path.is_none())
        {
            r.worktree_path = Some(info.path.to_string_lossy().into_owned());
        }
    }
    // T3's `dedupeRemoteBranchesWithLocalMatches`: `origin/x` hides behind a local `x`.
    let locals: std::collections::HashSet<String> = refs
        .iter()
        .filter(|r| !r.remote)
        .map(|r| r.name.clone())
        .collect();
    refs.retain(|r| {
        !r.remote
            || r.name
                .strip_prefix("origin/")
                .is_none_or(|local| local.is_empty() || !locals.contains(local))
    });
    refs.sort_by_key(|r| (!r.current, !r.default));
    Ok(refs)
}

/// The branch a detached worktree is rebasing or bisecting, read from its git directory.
fn operation_branch(worktree: &Path) -> Option<String> {
    let read = |file: &Path| {
        std::fs::read_to_string(file)
            .map(|c| c.trim().to_owned())
            .unwrap_or_default()
    };
    let dot_git = worktree.join(".git");
    let pointer = read(&dot_git);
    let git_dir = match pointer.strip_prefix("gitdir: ") {
        Some(dir) => worktree.join(dir),
        None => dot_git,
    };
    for state in ["rebase-merge", "rebase-apply"] {
        if git_dir.join(state).is_dir() {
            let head_name = read(&git_dir.join(state).join("head-name"));
            if let Some(branch) = head_name.strip_prefix("refs/heads/") {
                return Some(branch.to_owned());
            }
        }
    }
    let start = read(&git_dir.join("BISECT_START"));
    (!start.is_empty()).then_some(start)
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        p.to_string_lossy()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_lowercase()
    };
    norm(a) == norm(b)
}

/// Checks out `name` in `cwd`. A remote-tracking ref (`origin/x`) checks out its local branch `x`,
/// made to follow it when missing, as T3's `switchRef` does. An `x` that follows something else is
/// other work and is refused, except for `origin`, whose branches [list_refs] shows as one with the
/// local ones. Returns the branch now checked out.
pub fn switch_ref(cwd: &Path, name: &str) -> Result<String, WorktreeError> {
    refuse_option_like_branch(name)?;
    let remote_ref = format!("refs/remotes/{name}");
    let is_remote =
        !ref_exists(cwd, &format!("refs/heads/{name}"))? && ref_exists(cwd, &remote_ref)?;
    let mut local = name.to_owned();
    let mut create = false;
    if is_remote {
        let (remote, branch) = split_remote_branch(cwd, name)
            .ok()
            .flatten()
            .or_else(|| {
                let (remote, branch) = name.split_once('/')?;
                Some((remote.to_owned(), branch.to_owned()))
            })
            .unwrap_or_default();
        create = !ref_exists(cwd, &format!("refs/heads/{branch}"))?;
        if !create && remote != "origin" && upstream_ref(cwd, &branch)? != remote_ref {
            return Err(WorktreeError::BranchExists {
                branch,
                repo: cwd.to_path_buf(),
            });
        }
        local = branch;
    }
    let args = if create {
        vec!["switch", "-c", &local, "--track", &remote_ref]
    } else {
        vec!["switch", &local]
    };
    let out = git(cwd, &os_args(&args), &[], None, true)?;
    if out.code != 0 {
        return Err(git_failure("git switch", &out));
    }
    Ok(local)
}

/// The full ref a local branch follows, empty when it follows none.
fn upstream_ref(repo: &Path, branch: &str) -> Result<String, CheckpointError> {
    let full = format!("refs/heads/{branch}");
    let out = git(
        repo,
        &os_args(&["for-each-ref", "--format=%(refname)%09%(upstream)", &full]),
        &[],
        None,
        false,
    )?;
    // Branches below that name are listed too.
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .find(|(name, _)| *name == full)
        .map(|(_, upstream)| upstream.to_owned())
        .unwrap_or_default())
}

/// Creates branch `name` at HEAD in `cwd` and checks it out (T3's "Create new ref").
pub fn create_ref(cwd: &Path, name: &str) -> Result<String, WorktreeError> {
    let name = sanitize_new_ref_name(name);
    refuse_option_like_branch(&name)?;
    let out = git(cwd, &os_args(&["switch", "-c", &name]), &[], None, true)?;
    if out.code != 0 {
        return Err(git_failure("git switch -c", &out));
    }
    Ok(name)
}

pub use ochre_wire::git::sanitize_new_ref_name;

/// T3's `sanitizeBranchFragment`: lowercase, quotes dropped, anything outside `[a-z0-9/_-]`
/// as `-`, runs of separators collapsed, edges trimmed, at most 64 characters, `update` when
/// nothing is left.
pub fn sanitize_branch_fragment(raw: &str) -> String {
    let lowered = ochre_wire::search_fold::fold_latin_diacritics(raw)
        .trim()
        .to_lowercase();
    let mut out = String::new();
    for c in lowered.chars().filter(|c| !matches!(c, '\'' | '"' | '`')) {
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '/' | '_' | '-') {
            c
        } else {
            '-'
        };
        let last = out.chars().last();
        if (c == '-' || c == '/') && last == Some(c) {
            continue;
        }
        out.push(c);
    }
    let trim = |s: &str| s.trim_matches(['.', '/', '_', '-']).to_owned();
    let mut slug = trim(&out);
    if slug.chars().count() > 64 {
        slug = trim(&slug.chars().take(64).collect::<String>());
    }
    if slug.is_empty() {
        "update".to_owned()
    } else {
        slug
    }
}

/// A generated worktree branch name under Ochre's prefix (T3's static mode): `ochre/<slug>`.
pub fn generated_branch_name(raw: &str) -> String {
    let slug = sanitize_branch_fragment(raw);
    let slug = slug
        .strip_prefix(&format!("{WORKTREE_BRANCH_PREFIX}/"))
        .unwrap_or(&slug);
    format!("{WORKTREE_BRANCH_PREFIX}/{slug}")
}

/// T3's `formatGeneratedBranchName`: custom keeps the model's answer, semantic sanitizes it,
/// static also puts the sanitized `prefix` (segments cleaned, empty ones dropped) before it.
pub fn format_generated_branch_name(raw: &str, mode: BranchNamingMode, prefix: &str) -> String {
    if mode == BranchNamingMode::Custom {
        return raw.trim().to_owned();
    }
    let branch = sanitize_branch_fragment(raw);
    if mode != BranchNamingMode::Static {
        return branch;
    }
    let prefix: Vec<String> = prefix
        .split('/')
        .map(|part| {
            let mut out = String::new();
            for c in part.chars() {
                let c = if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                    c
                } else {
                    '-'
                };
                if c == '-' && out.ends_with('-') {
                    continue;
                }
                out.push(c);
            }
            out.trim_matches('-').to_owned()
        })
        .filter(|part| !part.is_empty())
        .collect();
    if prefix.is_empty() {
        branch
    } else {
        format!("{}/{branch}", prefix.join("/"))
    }
}

/// T3's "Start from remote" (`resolveWorktreeBaseRemote` + `fetchWorktreeBaseCommit`): fetches
/// the branch `base` tracks (or the same-named branch on `origin`) and returns its
/// remote-tracking ref (`origin/main`) to start a worktree from. `None` when there is no such
/// remote branch or the fetch fails; the caller then starts from `base` itself.
pub fn fetch_worktree_base(repo: &Path, base: &str) -> Result<Option<String>, WorktreeError> {
    let remotes_out = git(repo, &os_args(&["remote"]), &[], None, false)?;
    let mut remotes: Vec<String> = remotes_out
        .text()
        .lines()
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .collect();
    remotes.sort_by_key(|r| std::cmp::Reverse(r.len()));
    let local_ref = format!("refs/heads/{base}");
    let out = git(
        repo,
        &os_args(&[
            "for-each-ref",
            "--format=%(refname)%09%(upstream:remotename)%09%(upstream:remoteref)",
            &local_ref,
        ]),
        &[],
        None,
        false,
    )?;
    let text = out.text();
    let local = text
        .lines()
        .map(|l| l.split('\t').collect::<Vec<_>>())
        .find(|parts| parts.first() == Some(&local_ref.as_str()));
    let target = match local {
        // A remote of "." tracks another local branch; it is no remote.
        Some(parts) => {
            let (remote, merge) = (parts.get(1).copied().unwrap_or(""), parts.get(2).copied());
            merge
                .and_then(|m| m.strip_prefix("refs/heads/"))
                .filter(|_| remotes.iter().any(|r| r == remote))
                .map(|b| (remote.to_owned(), b.to_owned()))
        }
        None => remotes.iter().find_map(|r| {
            base.strip_prefix(&format!("{r}/"))
                .filter(|b| !b.is_empty())
                .map(|b| (r.clone(), b.to_owned()))
        }),
    };
    let (remote, branch) = target.unwrap_or_else(|| ("origin".to_owned(), base.to_owned()));
    let bad = branch == "HEAD"
        || branch.starts_with('-')
        || branch.contains("..")
        || branch.contains("@{")
        || branch
            .chars()
            .any(|c| c <= ' ' || matches!(c, '\x7f' | '~' | '^' | ':' | '?' | '*' | '[' | '\\'));
    if bad || !remotes.contains(&remote) {
        return Ok(None);
    }
    let spec = format!("+refs/heads/{branch}:refs/remotes/{remote}/{branch}");
    let fetched = git(
        repo,
        &os_args(&["fetch", "--quiet", "--no-tags", "--", &remote, &spec]),
        &[],
        None,
        true,
    )?;
    if fetched.code != 0 {
        return Ok(None);
    }
    let remote_ref = format!("{remote}/{branch}");
    Ok(has_commit(repo, &format!("refs/remotes/{remote_ref}"))?.then_some(remote_ref))
}

/// Where picking a ref leaves a thread or draft (T3's `resolveBranchSelectionTarget`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionTarget {
    /// The folder to check the ref out in; unused when `reuse` is set.
    pub checkout_cwd: PathBuf,
    /// The worktree the thread works in afterwards; `None` is the project folder.
    pub next_worktree: Option<PathBuf>,
    /// The ref is already checked out in `next_worktree` (or the project folder): move there
    /// instead of checking out.
    pub reuse: bool,
}

/// A ref checked out in another worktree moves the thread there (back to the project folder
/// when that is the project's own checkout). Otherwise the ref is checked out where the thread
/// is, except that the default branch picked from a worktree returns to the project folder.
pub fn selection_target(
    project_root: &Path,
    active_worktree: Option<&Path>,
    picked: &GitRef,
) -> SelectionTarget {
    if let Some(path) = picked.worktree_path.as_deref().map(Path::new) {
        let next = (!same_dir(path, project_root)).then(|| path.to_path_buf());
        return SelectionTarget {
            checkout_cwd: path.to_path_buf(),
            next_worktree: next,
            reuse: true,
        };
    }
    let next = active_worktree
        .filter(|_| !picked.default)
        .map(Path::to_path_buf);
    SelectionTarget {
        checkout_cwd: next.clone().unwrap_or_else(|| project_root.to_path_buf()),
        next_worktree: next,
        reuse: false,
    }
}

/// The branch checked out at `path`, `None` when detached.
pub fn checked_out_branch(path: &Path) -> Result<Option<String>, WorktreeError> {
    Ok(current_branch(path)?)
}

/// Whether `path` is a linked worktree of the repository at `repo` (not its main checkout).
pub fn is_linked_worktree_of(repo: &Path, path: &Path) -> Result<bool, WorktreeError> {
    let root = repository_root(repo)?;
    Ok(list_worktrees(repo)?
        .iter()
        .any(|w| same_dir(&w.path, path) && !same_dir(&w.path, &root)))
}

/// Same folder, ignoring case, separators and a trailing slash (Windows paths).
pub fn same_folder(a: &Path, b: &Path) -> bool {
    same_dir(a, b)
}

// ---- Worktrees at a chosen path (a multi-repository thread folder) ---------------------------

/// The names of the repository's local branches.
pub fn local_branch_names(repo: &Path) -> Result<Vec<String>, WorktreeError> {
    Ok(local_branches(repo)?)
}

/// Whether `ref_name` resolves to a commit in `repo`.
pub fn ref_has_commit(repo: &Path, ref_name: &str) -> bool {
    has_commit(repo, ref_name).unwrap_or(false)
}

/// `git worktree add` at exactly `path`: a new branch `branch` started at `start`, or, with no
/// `start`, the existing branch `branch`. The caller makes `path`'s parent.
pub fn add_worktree_at(
    repo: &Path,
    path: &Path,
    branch: &str,
    start: Option<&str>,
) -> Result<(), WorktreeError> {
    refuse_option_like_branch(branch)?;
    match start {
        Some(start) => {
            refuse_option_like_base(start)?;
            add_with_branch(repo, path, branch, start)?;
        }
        None => {
            let mut add = os_args(&["worktree", "add", "--"]);
            add.push(OsString::from(path.as_os_str()));
            add.push(OsString::from(branch));
            let added = git(repo, &add, &[], None, true)?;
            if added.code != 0 {
                return Err(git_failure("git worktree add", &added));
            }
        }
    }
    let _ = init_submodules(path);
    Ok(())
}

/// T3's `worktreeSubmodules` modes: how a new worktree populates its submodules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmoduleMode {
    /// Nested submodules too (the default).
    Recursive,
    /// Only the ones the repository itself declares.
    TopLevel,
    /// Leaves them empty for a setup script.
    None,
}

/// The mode a `t3.json` in the worktree's HEAD asks for; recursive when it says nothing.
/// HEAD, not the folder: sparse patterns can leave the file out of the working tree.
fn submodule_mode(worktree: &Path) -> SubmoduleMode {
    let read = git(
        worktree,
        &os_args(&["show", "HEAD:t3.json"]),
        &[],
        None,
        true,
    );
    let mode = read.ok().filter(|out| out.code == 0).and_then(|out| {
        let file: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
        file["worktreeSubmodules"].as_str().map(str::to_owned)
    });
    match mode.as_deref() {
        Some("none") => SubmoduleMode::None,
        Some("top-level") => SubmoduleMode::TopLevel,
        _ => SubmoduleMode::Recursive,
    }
}

/// What a submodule checkout did, for a progress line or a log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubmoduleOutcome {
    /// The repository declares no submodules.
    NotNeeded,
    /// `t3.json` turned them off.
    Disabled,
    Done,
    /// Git failed; the worktree is still usable, with some submodules empty.
    Incomplete(String),
}

/// `git submodule update --init` in a new worktree (T3's `createWorktree` does the same,
/// since `git worktree add` leaves submodules empty). A failure never fails the worktree.
pub fn init_submodules(worktree: &Path) -> SubmoduleOutcome {
    init_submodules_with(worktree, &[])
}

/// [init_submodules] with extra `-c name=value` git settings (a test allows `file:` clones).
pub fn init_submodules_with(worktree: &Path, config: &[&str]) -> SubmoduleOutcome {
    let declared = git(
        worktree,
        &os_args(&["cat-file", "-e", "HEAD:.gitmodules"]),
        &[],
        None,
        true,
    )
    .is_ok_and(|out| out.code == 0);
    if !declared {
        return SubmoduleOutcome::NotNeeded;
    }
    let mode = submodule_mode(worktree);
    if mode == SubmoduleMode::None {
        return SubmoduleOutcome::Disabled;
    }
    let mut prefix = Vec::new();
    for setting in config {
        prefix.extend(os_args(&["-c", setting]));
    }
    let with_prefix = |rest: &[&str]| {
        let mut args = prefix.clone();
        args.extend(os_args(rest));
        args
    };
    let mut update_args = vec!["submodule", "update", "--init"];
    if mode == SubmoduleMode::Recursive {
        update_args.push("--recursive");
    }
    let update = with_prefix(&update_args);
    let run = |args: &[OsString]| -> Result<(), String> {
        let out = git(worktree, args, &[], None, true).map_err(|e| e.to_string())?;
        match out.code {
            0 => Ok(()),
            _ => Err(out.stderr_text()),
        }
    };
    match run(&with_prefix(&["submodule", "init"])).and_then(|()| run(&update)) {
        Ok(()) => SubmoduleOutcome::Done,
        Err(detail) => SubmoduleOutcome::Incomplete(detail),
    }
}

/// Force-deletes the local branch `branch`.
pub fn delete_local_branch(repo: &Path, branch: &str) -> Result<(), WorktreeError> {
    let out = git(
        repo,
        &os_args(&["branch", "-D", "--", branch]),
        &[],
        None,
        true,
    )?;
    if out.code != 0 {
        return Err(git_failure("git branch -D", &out));
    }
    Ok(())
}

/// Forgets worktrees whose folders are gone.
pub fn prune_worktrees(repo: &Path) -> Result<(), WorktreeError> {
    git(repo, &os_args(&["worktree", "prune"]), &[], None, true)?;
    Ok(())
}

/// Renames the local branch `old` to `new` in the repository `repo` (every worktree sees it).
pub fn rename_branch_in(repo: &Path, old: &str, new: &str) -> Result<(), WorktreeError> {
    refuse_option_like_branch(new)?;
    let out = git(
        repo,
        &os_args(&["branch", "-m", "--", old, new]),
        &[],
        None,
        true,
    )?;
    if out.code == 0 {
        return Ok(());
    }
    if !ref_exists(repo, &format!("refs/heads/{old}"))?
        && ref_exists(repo, &format!("refs/heads/{new}"))?
    {
        return Ok(());
    }
    Err(git_failure("git branch -m", &out))
}

/// Where a repository's thread branch starts: `base_branch` when the repository has it, else its
/// own default branch (T3's `repositoryStart`); with `from_origin` the remote commit of either.
/// Returns the ref to start at and the base name to record.
pub fn start_point(
    repo: &Path,
    from_origin: bool,
    base_branch: Option<&str>,
) -> Result<(String, String), WorktreeError> {
    let wanted = base_branch
        .map(|b| {
            let b = b.strip_prefix("refs/heads/").unwrap_or(b);
            b.strip_prefix("origin/").unwrap_or(b)
        })
        .filter(|b| !b.is_empty() && *b != "HEAD");
    let chosen = wanted
        .filter(|w| {
            has_commit(repo, &format!("refs/heads/{w}")).unwrap_or(false)
                || has_commit(repo, &format!("refs/remotes/origin/{w}")).unwrap_or(false)
        })
        .map(str::to_owned);
    let default = match chosen {
        Some(c) => Some(c),
        None => default_base(repo).ok(),
    };
    let mut base = "HEAD".to_owned();
    if let Some(d) = default {
        if has_commit(repo, &format!("refs/heads/{d}")).unwrap_or(false) {
            base = d;
        } else if has_commit(repo, &format!("refs/remotes/origin/{d}")).unwrap_or(false) {
            base = format!("origin/{d}");
        }
    }
    if from_origin
        && base != "HEAD"
        && let Some(remote) = fetch_worktree_base(repo, &base)?
    {
        return Ok((remote, base));
    }
    Ok((base.clone(), base))
}
