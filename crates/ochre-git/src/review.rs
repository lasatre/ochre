//! T3's review diffs (`GitVcsDriverCore.getReviewDiffPreview`): what a thread's folder changed
//! against its base branch, since HEAD, or in one commit, with the base branch picked the way
//! `resolveBaseBranchForNoUpstream` picks it.

use std::ffi::OsString;
use std::path::Path;

use crate::capture::ensure_cone_sparse;
use crate::diff::{FileDiff, diff_trees, working_tree_tree};
use crate::error::CheckpointError;
use crate::process::{RepoInfo, git, os_args};

/// T3's `REVIEW_BRANCH_COMMIT_LIMIT`.
pub const REVIEW_COMMIT_LIMIT: usize = 100;
const SUBJECT_LIMIT: usize = 300;
const DEFAULT_BASE_CANDIDATES: [&str; 2] = ["main", "master"];

/// What the diff panel compares.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ReviewSource {
    /// The working tree against its merge base with `base` (or the automatic base branch).
    Changes {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<String>,
    },
    /// The working tree against HEAD, untracked files included.
    Uncommitted,
    /// One commit against its first parent.
    Commit { sha: String },
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ReviewDiff {
    pub files: Vec<FileDiff>,
    /// The branch "Changes" compared against; `None` when there was none (then it is HEAD).
    pub base: Option<String>,
    /// The checked-out branch "Changes" compared from; `None` when HEAD is detached.
    pub head: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ReviewCommit {
    pub sha: String,
    pub subject: String,
    /// Committer date, ISO 8601.
    pub committed_at: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ReviewCommits {
    /// Newest first, at most [REVIEW_COMMIT_LIMIT].
    pub commits: Vec<ReviewCommit>,
    pub truncated: bool,
    pub base: Option<String>,
    /// `https://host/owner/name/commit/`, when origin is a GitHub repository (T3's commit link).
    pub commit_url_base: Option<String>,
}

fn commit_url_base(cwd: &Path) -> Option<String> {
    let (host, repo) = crate::vcs::github_repo(cwd, "origin").ok().flatten()?;
    Some(format!("https://{host}/{repo}/commit/"))
}

struct Base {
    /// What the user sees: `origin/main`, `main`.
    name: String,
    /// What git compares: `refs/remotes/origin/main`.
    full: String,
}

pub fn review_diff(
    cwd: &Path,
    source: &ReviewSource,
    ignore_whitespace: bool,
) -> Result<ReviewDiff, CheckpointError> {
    let info = RepoInfo::resolve(cwd)?;
    ensure_cone_sparse(&info)?;
    match source {
        ReviewSource::Changes { base } => {
            let (base, merge_base) = merge_base(cwd, &info, base.as_deref())?;
            let from = match merge_base {
                Some(commit) => tree_of(cwd, &commit)?,
                None => empty_tree(cwd)?,
            };
            let to = working_tree_tree(cwd, &info, &from)?;
            Ok(ReviewDiff {
                files: diff_trees(cwd, &from, &to, ignore_whitespace)?,
                base: base.map(|b| b.name),
                head: current_branch(cwd)?,
            })
        }
        ReviewSource::Uncommitted => {
            let from = match &info.head {
                Some(head) => tree_of(cwd, head)?,
                None => empty_tree(cwd)?,
            };
            let to = working_tree_tree(cwd, &info, &from)?;
            Ok(ReviewDiff {
                files: diff_trees(cwd, &from, &to, ignore_whitespace)?,
                base: None,
                head: None,
            })
        }
        ReviewSource::Commit { sha } => {
            let commit = resolve_commit(cwd, sha)?;
            let from = match first_parent(cwd, &commit)? {
                Some(parent) => tree_of(cwd, &parent).map_err(|_| {
                    CheckpointError::Project(
                        "Selected commit's parent is not available locally.".to_owned(),
                    )
                })?,
                None => empty_tree(cwd)?,
            };
            let to = tree_of(cwd, &commit)?;
            Ok(ReviewDiff {
                files: diff_trees(cwd, &from, &to, ignore_whitespace)?,
                base: None,
                head: None,
            })
        }
    }
}

/// The commits on this branch since its merge base, as T3's `getReviewBranchCommits` lists them.
pub fn review_commits(cwd: &Path, base: Option<&str>) -> Result<ReviewCommits, CheckpointError> {
    let info = RepoInfo::resolve(cwd)?;
    let (base, merge_base) = merge_base(cwd, &info, base)?;
    let base = base.map(|b| b.name);
    let (Some(_), Some(merge_base)) = (&info.head, merge_base) else {
        return Ok(ReviewCommits {
            commits: Vec::new(),
            truncated: false,
            base,
            commit_url_base: commit_url_base(cwd),
        });
    };
    let range = format!("{merge_base}..HEAD");
    let max = format!("--max-count={}", REVIEW_COMMIT_LIMIT + 1);
    let out = git(
        cwd,
        &os_args(&[
            "log",
            "-z",
            "--no-notes",
            "--no-show-signature",
            "--format=%H%x00%s%x00%cI",
            &max,
            &range,
        ]),
        &[],
        None,
        false,
    )?;
    let text = String::from_utf8_lossy(&out.stdout);
    // `-z` ends each record with NUL and the format adds two more: three fields per commit,
    // each record after the first starting with the newline git puts between them.
    let fields: Vec<&str> = text.split('\0').collect();
    let mut commits: Vec<ReviewCommit> = fields
        .chunks(3)
        .filter(|chunk| chunk.len() == 3)
        .filter_map(|chunk| {
            let sha = chunk[0].trim();
            (!sha.is_empty()).then(|| ReviewCommit {
                sha: sha.to_owned(),
                subject: chunk[1].chars().take(SUBJECT_LIMIT).collect(),
                committed_at: chunk[2].trim().to_owned(),
            })
        })
        .collect();
    let truncated = commits.len() > REVIEW_COMMIT_LIMIT;
    commits.truncate(REVIEW_COMMIT_LIMIT);
    Ok(ReviewCommits {
        commits,
        truncated,
        base,
        commit_url_base: commit_url_base(cwd),
    })
}

/// T3's `resolveReviewMergeBase`: the base branch and where HEAD left it. No base means HEAD;
/// an unborn HEAD has no merge base at all.
fn merge_base(
    cwd: &Path,
    info: &RepoInfo,
    explicit: Option<&str>,
) -> Result<(Option<Base>, Option<String>), CheckpointError> {
    let base = match explicit {
        Some(name) => Some(explicit_base(cwd, name)?),
        None => match current_branch(cwd)? {
            Some(branch) => automatic_base(cwd, &branch)?,
            None => None,
        },
    };
    let Some(head) = &info.head else {
        if let Some(base) = &base
            && explicit.is_some()
        {
            return Err(no_common_commit(&base.name));
        }
        return Ok((None, None));
    };
    let Some(found) = base else {
        return Ok((None, Some(head.clone())));
    };
    let out = git(
        cwd,
        &os_args(&["merge-base", "--end-of-options", &found.full, "HEAD"]),
        &[],
        None,
        true,
    )?;
    let commit = out.text();
    if out.code != 0 || commit.is_empty() {
        return Err(no_common_commit(&found.name));
    }
    Ok((Some(found), Some(commit)))
}

fn no_common_commit(base: &str) -> CheckpointError {
    CheckpointError::Project(format!(
        "Could not find a common commit between '{base}' and HEAD."
    ))
}

/// A base the user picked: a full ref, `remote/branch`, or a local branch.
fn explicit_base(cwd: &Path, name: &str) -> Result<Base, CheckpointError> {
    if name.starts_with('-') {
        return Err(CheckpointError::Project(format!("'{name}' is not a ref")));
    }
    if name.starts_with("refs/heads/") || name.starts_with("refs/remotes/") {
        return Ok(Base {
            name: name.to_owned(),
            full: name.to_owned(),
        });
    }
    if name.contains('/') && ref_exists(cwd, &format!("refs/remotes/{name}"))? {
        return Ok(Base {
            name: name.to_owned(),
            full: format!("refs/remotes/{name}"),
        });
    }
    if ref_exists(cwd, &format!("refs/heads/{name}"))? {
        return Ok(Base {
            name: name.to_owned(),
            full: format!("refs/heads/{name}"),
        });
    }
    Ok(Base {
        name: name.to_owned(),
        full: name.to_owned(),
    })
}

/// The primary remote's default branch, then `main`, then `master`: the remote copy first, then
/// the local branch. For the branch itself (a thread working on `main`), its upstream or the
/// remote copy.
fn automatic_base(cwd: &Path, branch: &str) -> Result<Option<Base>, CheckpointError> {
    let remote = primary_remote(cwd)?;
    let mut candidates = Vec::new();
    if let Some(remote) = &remote
        && let Some(default) = remote_default_branch(cwd, remote)?
    {
        candidates.push(default);
    }
    candidates.extend(DEFAULT_BASE_CANDIDATES.iter().map(|c| (*c).to_owned()));
    for candidate in candidates {
        let name = match &remote {
            Some(remote) => candidate
                .strip_prefix(&format!("{remote}/"))
                .unwrap_or(&candidate),
            None => &candidate,
        }
        .to_owned();
        if name.is_empty() {
            continue;
        }
        let remote_base = |remote: &str| Base {
            name: format!("{remote}/{name}"),
            full: format!("refs/remotes/{remote}/{name}"),
        };
        if name == branch {
            if let Some(upstream) = upstream(cwd, branch)? {
                return Ok(Some(upstream));
            }
            if let Some(remote) = &remote
                && ref_exists(cwd, &format!("refs/remotes/{remote}/{name}"))?
            {
                return Ok(Some(remote_base(remote)));
            }
            continue;
        }
        if let Some(remote) = &remote
            && ref_exists(cwd, &format!("refs/remotes/{remote}/{name}"))?
        {
            return Ok(Some(remote_base(remote)));
        }
        if ref_exists(cwd, &format!("refs/heads/{name}"))? {
            return Ok(Some(Base {
                full: format!("refs/heads/{name}"),
                name,
            }));
        }
    }
    Ok(None)
}

fn upstream(cwd: &Path, branch: &str) -> Result<Option<Base>, CheckpointError> {
    let probe = format!("{branch}@{{upstream}}");
    let out = git(
        cwd,
        &os_args(&["rev-parse", "--symbolic-full-name", &probe]),
        &[],
        None,
        true,
    )?;
    let full = out.text();
    Ok(match full.strip_prefix("refs/remotes/") {
        Some(name) if out.code == 0 => Some(Base {
            name: name.to_owned(),
            full: full.clone(),
        }),
        _ => None,
    })
}

fn current_branch(cwd: &Path) -> Result<Option<String>, CheckpointError> {
    let out = git(
        cwd,
        &os_args(&["symbolic-ref", "--quiet", "--short", "HEAD"]),
        &[],
        None,
        true,
    )?;
    Ok((out.code == 0)
        .then(|| out.text())
        .filter(|b| !b.is_empty()))
}

fn primary_remote(cwd: &Path) -> Result<Option<String>, CheckpointError> {
    let out = git(cwd, &os_args(&["remote"]), &[], None, false)?;
    let text = out.text();
    let names: Vec<&str> = text.lines().filter(|n| !n.is_empty()).collect();
    Ok(names
        .iter()
        .find(|n| **n == "origin")
        .or(names.first())
        .map(|n| (*n).to_owned()))
}

fn remote_default_branch(cwd: &Path, remote: &str) -> Result<Option<String>, CheckpointError> {
    let head = format!("refs/remotes/{remote}/HEAD");
    let out = git(
        cwd,
        &os_args(&["symbolic-ref", "--quiet", &head]),
        &[],
        None,
        true,
    )?;
    let prefix = format!("refs/remotes/{remote}/");
    Ok((out.code == 0)
        .then(|| out.text())
        .and_then(|full| full.strip_prefix(&prefix).map(str::to_owned))
        .filter(|b| !b.is_empty()))
}

fn ref_exists(cwd: &Path, full: &str) -> Result<bool, CheckpointError> {
    let out = git(
        cwd,
        &os_args(&["show-ref", "--verify", "--quiet", full]),
        &[],
        None,
        true,
    )?;
    Ok(out.code == 0)
}

fn resolve_commit(cwd: &Path, sha: &str) -> Result<String, CheckpointError> {
    let valid = (4..=64).contains(&sha.len()) && sha.chars().all(|c| c.is_ascii_hexdigit());
    let probe = format!("{sha}^{{commit}}");
    let out = if valid {
        Some(git(
            cwd,
            &os_args(&["rev-parse", "--verify", "--quiet", &probe]),
            &[],
            None,
            true,
        )?)
    } else {
        None
    };
    match out {
        Some(out) if out.code == 0 => Ok(out.text()),
        _ => Err(CheckpointError::Project(format!(
            "commit {sha} is not in this repository"
        ))),
    }
}

/// The first `parent` line of the raw commit object, as T3's `resolveReviewCommit` reads it.
fn first_parent(cwd: &Path, commit: &str) -> Result<Option<String>, CheckpointError> {
    let out = git(
        cwd,
        &os_args(&["cat-file", "commit", commit]),
        &[],
        None,
        false,
    )?;
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text
        .lines()
        .take_while(|line| !line.is_empty())
        .find_map(|line| line.strip_prefix("parent "))
        .map(|p| p.trim().to_owned()))
}

fn tree_of(cwd: &Path, commit: &str) -> Result<String, CheckpointError> {
    let probe = format!("{commit}^{{tree}}");
    let out = git(
        cwd,
        &os_args(&["rev-parse", "--verify", "--quiet", &probe]),
        &[],
        None,
        false,
    )?;
    Ok(out.text())
}

/// The empty tree in this repository's hash, which git knows without storing it.
fn empty_tree(cwd: &Path) -> Result<String, CheckpointError> {
    let args: Vec<OsString> = os_args(&["hash-object", "-t", "tree", "--stdin"]);
    Ok(git(cwd, &args, &[], Some(Vec::new()), false)?.text())
}
