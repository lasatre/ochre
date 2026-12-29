//! Hidden ref helpers: validation, resolution, listing and deletion.

use std::path::{Path, PathBuf};

use crate::error::CheckpointError;
use crate::process::git;

/// Characters and sequences a ref name must never contain; the rest of `check-ref-format`'s rules
/// only matter for names users type, and checkpoint refs are built here.
const FORBIDDEN_CHARS: &[char] = &[' ', '~', '^', ':', '?', '*', '[', '\\', '\x7f'];

pub fn validate_ref_name(name: &str) -> Result<(), CheckpointError> {
    validate_ref_component(name)
}

pub fn validate_ref_prefix(prefix: &str) -> Result<(), CheckpointError> {
    let trimmed = prefix.trim_end_matches('/');
    validate_ref_component(trimmed)
}

fn validate_ref_component(name: &str) -> Result<(), CheckpointError> {
    let reject = |reason: &str| {
        Err(CheckpointError::InvalidRefName {
            name: name.to_owned(),
            reason: reason.to_owned(),
        })
    };
    if !name.starts_with("refs/") {
        return reject("must start with 'refs/'");
    }
    if name.ends_with('/') || name.ends_with('.') {
        return reject("must not end with '/' or '.'");
    }
    if name.contains("..") || name.contains("//") || name.contains("@{") {
        return reject("must not contain '..', '//' or '@{'");
    }
    if name
        .chars()
        .any(|c| FORBIDDEN_CHARS.contains(&c) || c.is_control())
    {
        return reject("contains a forbidden character");
    }
    for component in name.split('/') {
        if component.is_empty() || component.starts_with('.') {
            return reject("has an empty or dot-leading component");
        }
        if component.ends_with(".lock") {
            return reject("has a component ending in '.lock'");
        }
    }
    Ok(())
}

/// Resolves a checkpoint ref to its commit, failing when the ref is gone (a deleted thread).
pub fn resolve_commit(workspace: &Path, ref_name: &str) -> Result<String, CheckpointError> {
    let probe = format!("{ref_name}^{{commit}}");
    let out = git(
        workspace,
        &crate::process::os_args(&["rev-parse", "--verify", "-q", &probe]),
        &[],
        None,
        true,
    )?;
    if out.code != 0 {
        return Err(CheckpointError::RefMissing {
            ref_name: ref_name.to_owned(),
        });
    }
    Ok(out.text())
}

/// The checked out submodules inside `workspace`, whose checkpoints are refs of their own.
pub(crate) fn submodules(workspace: &Path) -> Result<Vec<PathBuf>, CheckpointError> {
    let run = |args: &[&str]| git(workspace, &crate::process::os_args(args), &[], None, true);
    let top = match crate::facts::of(workspace) {
        Some(facts) => facts.top_level.clone(),
        None => run(&["rev-parse", "--show-toplevel"])?.text().into(),
    };
    if !top.join(".gitmodules").exists() {
        return Ok(Vec::new());
    }
    // `$displaypath` is relative to the workspace: `../` is a submodule outside it.
    let list = r#"printf "%s\\0" "$displaypath""#;
    let out = run(&["submodule", "foreach", "--quiet", list])?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|path| !path.is_empty() && !path.starts_with("../"))
        .map(|path| workspace.join(path))
        .collect())
}

/// Deletes every checkpoint ref under `prefix`, e.g. when a thread is deleted. Missing refs are
/// ignored; only refs under the prefix are touched.
pub fn delete_refs(workspace: &Path, prefix: &str) -> Result<(), CheckpointError> {
    validate_ref_prefix(prefix)?;
    let pattern = prefix.trim_end_matches('/');
    let listed = git(
        workspace,
        &crate::process::os_args(&["for-each-ref", "--format=%(refname)", pattern]),
        &[],
        None,
        false,
    )?;
    let refs: Vec<String> = String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter(|ref_name| !ref_name.is_empty())
        .map(|ref_name| ref_name.to_owned())
        .collect();
    for ref_name in refs {
        git(
            workspace,
            &crate::process::os_args(&["update-ref", "-d", &ref_name]),
            &[],
            None,
            true,
        )?;
    }
    for submodule in submodules(workspace).unwrap_or_default() {
        delete_refs(&submodule, prefix)?;
    }
    Ok(())
}

/// True when `path` sits inside a repository's working tree (a bare repository has none). An
/// unusable `git` install also reads as false, so callers can treat it as "nothing to checkpoint".
pub fn is_repo(path: &Path) -> bool {
    if crate::facts::of(path).is_some() {
        return true;
    }
    git(
        path,
        &crate::process::os_args(&["rev-parse", "--is-inside-work-tree"]),
        &[],
        None,
        true,
    )
    .map(|out| out.code == 0 && out.text() == "true")
    .unwrap_or(false)
}

/// Whether the repository at `repo` holds the commit `sha` (checked to be hexadecimal). Only looks:
/// git fetches a commit a partial clone lacks when asked about it, with whatever transport and
/// `core.sshCommand` the repository's own configuration names, so no transport is allowed here.
/// (`GIT_NO_LAZY_FETCH` says the same, but only to newer versions of git.)
pub fn has_local_commit(repo: &Path, sha: &str) -> bool {
    let hex = (4..=64).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit());
    let env = [
        ("GIT_NO_LAZY_FETCH", "1".into()),
        ("GIT_ALLOW_PROTOCOL", "none".into()),
        ("GIT_TERMINAL_PROMPT", "0".into()),
    ];
    hex && repo.is_dir()
        && git(
            repo,
            &crate::process::os_args(&["cat-file", "-e", &format!("{sha}^{{commit}}")]),
            &env,
            None,
            true,
        )
        .is_ok_and(|out| out.code == 0)
}

/// Why Git has no work tree in `dir` ([is_repo] says no): there is no repository, or there is one
/// Git cannot use there, as with a stray `core.worktree` (T3 #48809).
pub fn no_work_tree(dir: &Path) -> CheckpointError {
    let ask = |what: &str| {
        git(
            dir,
            &crate::process::os_args(&["rev-parse", what]),
            // The answer is told apart by Git's words.
            &[("LC_ALL", "C".into())],
            None,
            true,
        )
    };
    let unusable = match ask("--is-inside-work-tree") {
        // A bare repository, or a folder inside `.git`, has no work tree and is not broken.
        Ok(out) if out.code == 0 => ["--is-bare-repository", "--is-inside-git-dir"]
            .iter()
            .all(|q| ask(q).is_ok_and(|o| o.text() == "false")),
        Ok(out) => !out
            .stderr_text()
            .to_lowercase()
            .contains("not a git repository"),
        Err(_) => false,
    };
    if unusable {
        CheckpointError::UnusableRepository(dir.to_path_buf())
    } else {
        CheckpointError::NotARepository(dir.to_path_buf())
    }
}

/// The top of the work tree `dir` sits in; `None` when it is in no repository or git is not
/// installed. Any other git failure is an error, so a caller does not mistake it for "no
/// repository".
pub fn work_tree_root(dir: &Path) -> Result<Option<std::path::PathBuf>, CheckpointError> {
    if !dir.is_dir() {
        return Err(CheckpointError::Io {
            operation: format!("read {}", dir.display()),
            source: std::io::Error::from(std::io::ErrorKind::NotFound),
        });
    }
    match git(
        dir,
        &crate::process::os_args(&["rev-parse", "--show-toplevel"]),
        &[],
        None,
        true,
    ) {
        Ok(out) => {
            let top = out.text();
            Ok((out.code == 0 && !top.is_empty()).then(|| std::path::PathBuf::from(top)))
        }
        Err(CheckpointError::GitSpawn { source, .. })
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// The commit `HEAD` names in `dir`, when it has one.
pub fn head_commit(dir: &std::path::Path) -> Option<String> {
    let out = crate::process::git(
        dir,
        &crate::process::os_args(&["rev-parse", "--verify", "-q", "HEAD"]),
        &[],
        None,
        true,
    )
    .ok()?;
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.code == 0 && !sha.is_empty()).then_some(sha)
}
