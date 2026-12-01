//! Making project folders: a fresh repository from a name, or a clone of a remote (T3's "New
//! project" and "Git URL" sources).

use std::path::{Path, PathBuf};

use crate::error::CheckpointError;
use crate::process::{git, os_args};

/// The folder name a clone of `url` gets, as `git clone` would pick it.
pub fn repo_name_from_url(url: &str) -> Option<String> {
    let trimmed = url.trim().trim_end_matches(['/', '\\']);
    let last = trimmed.rsplit(['/', '\\', ':']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    (!name.is_empty() && name != "." && name != "..").then(|| name.to_owned())
}

/// Creates `dir` (which must not exist yet) as an empty repository.
pub fn init_repo(dir: &Path) -> Result<(), CheckpointError> {
    std::fs::create_dir_all(dir).map_err(|e| CheckpointError::Project(e.to_string()))?;
    git(dir, &os_args(&["init", "--quiet"]), &[], None, false)?;
    Ok(())
}

/// Clones `url` into `parent/<repo name>` and returns that folder.
pub fn clone_repo(url: &str, parent: &Path) -> Result<PathBuf, CheckpointError> {
    let name = repo_name_from_url(url).ok_or_else(|| {
        CheckpointError::Project(format!("cannot tell the repository name of {url}"))
    })?;
    let target = parent.join(&name);
    if target.exists() {
        return Err(CheckpointError::Project(format!(
            "{} already exists",
            target.display()
        )));
    }
    std::fs::create_dir_all(parent).map_err(|e| CheckpointError::Project(e.to_string()))?;
    let mut args = os_args(&["clone", "--quiet", "--", url.trim()]);
    args.push(target.clone().into_os_string());
    git(parent, &args, &[], None, false)?;
    Ok(target)
}

/// Clones `url` into exactly `target`, which must be new or an empty folder (T3's
/// `cloneRepository` with a destination path, and its messages).
pub fn clone_into(url: &str, target: &Path) -> Result<(), CheckpointError> {
    let fail = |m: &str| Err(CheckpointError::Project(m.into()));
    if target.as_os_str().is_empty() {
        return fail("Choose a destination path before cloning.");
    }
    if url.trim().is_empty() {
        return fail("Enter a repository path or clone URL before cloning.");
    }
    if target.exists() {
        if !target.is_dir() {
            return fail("Destination path already exists and is not a directory.");
        }
        let empty = std::fs::read_dir(target)
            .map(|mut d| d.next().is_none())
            .unwrap_or(false);
        if !empty {
            return fail("Destination path already exists and is not empty.");
        }
    }
    let parent = target.parent().unwrap_or(target);
    std::fs::create_dir_all(parent).map_err(|e| CheckpointError::Project(e.to_string()))?;
    let mut args = os_args(&["clone", "--quiet", "--", url.trim()]);
    args.push(target.as_os_str().to_owned());
    git(parent, &args, &[], None, false)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clone_names_follow_git() {
        assert_eq!(
            repo_name_from_url("https://github.com/anomalyco/rune.git").as_deref(),
            Some("rune")
        );
        assert_eq!(
            repo_name_from_url("git@github.com:owner/tool").as_deref(),
            Some("tool")
        );
        assert_eq!(
            repo_name_from_url("https://example.com/a/b/").as_deref(),
            Some("b")
        );
        assert_eq!(repo_name_from_url("  "), None);
    }

    #[test]
    fn a_new_project_is_a_repository_and_clones_land_beside_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        let source = dir.path().join("origin");
        init_repo(&source).expect("init");
        assert!(crate::is_repo(&source));
        let parent = dir.path().join("clones");
        let cloned = clone_repo(&source.to_string_lossy(), &parent).expect("clone");
        assert_eq!(cloned, parent.join("origin"));
        assert!(crate::is_repo(&cloned));
        assert!(clone_repo(&source.to_string_lossy(), &parent).is_err());
    }
}
