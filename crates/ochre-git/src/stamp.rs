//! Whether Git's own files in a checkout changed, told without starting Git.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Size and time of the files a commit, checkout, stage, fetch, push or config change writes.
/// An edit of a tracked file does not show here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp(Vec<Option<(SystemTime, u64)>>);

impl Stamp {
    /// This stamp with the index as it is in `later`. Reading a status writes the index, which
    /// must not count as a change; what is staged does not show in a status here.
    #[must_use]
    pub fn with_index_of(mut self, later: Option<&Stamp>) -> Self {
        if let (Some(mine), Some(later)) =
            (self.0.get_mut(INDEX), later.and_then(|l| l.0.get(INDEX)))
        {
            *mine = *later;
        }
        self
    }
}

/// Where the index is among the files of a stamp.
const INDEX: usize = 1;

/// `None` when `cwd` is in no repository this can read.
pub fn stamp(cwd: &Path) -> Option<Stamp> {
    let git_dir = cwd.ancestors().find_map(git_dir)?;
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let common = match fs::read_to_string(git_dir.join("commondir")) {
        Ok(path) => git_dir.join(path.trim()),
        Err(_) => git_dir.clone(),
    };
    let mut files = vec![
        git_dir.join("HEAD"),
        git_dir.join("index"),
        git_dir.join("logs/HEAD"),
        git_dir.join("config.worktree"),
        common.join("config"),
        common.join("packed-refs"),
        common.join("reftable/tables.list"),
    ];
    if let Some(branch) = head.trim().strip_prefix("ref: refs/heads/") {
        files.push(common.join("refs/heads").join(branch));
        let mut remotes: Vec<PathBuf> = fs::read_dir(common.join("refs/remotes"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|remote| remote.path().join(branch))
            .collect();
        remotes.sort();
        files.extend(remotes);
    }
    Some(Stamp(
        files
            .iter()
            .map(|file| {
                let meta = fs::metadata(file).ok()?;
                Some((meta.modified().ok()?, meta.len()))
            })
            .collect(),
    ))
}

fn git_dir(dir: &Path) -> Option<PathBuf> {
    let dot = dir.join(".git");
    if dot.is_dir() {
        return Some(dot);
    }
    // A worktree or submodule names its folder in a file.
    let text = fs::read_to_string(dot).ok()?;
    Some(dir.join(text.trim().strip_prefix("gitdir:")?.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stamp_changes_with_gits_files_only() {
        let folder = ochre_testdir::labelled("stamp").expect("folder");
        let root = folder.path();
        assert_eq!(stamp(root), None);
        let git = root.join(".git");
        fs::create_dir_all(git.join("refs/heads")).expect("folders");
        fs::write(git.join("HEAD"), "ref: refs/heads/main\n").expect("HEAD");
        let below = root.join("src");
        fs::create_dir(&below).expect("folder");
        let first = stamp(&below).expect("a repository");
        fs::write(below.join("a.txt"), "edit").expect("file");
        assert_eq!(stamp(&below).as_ref(), Some(&first));
        fs::write(git.join("refs/heads/main"), "1".repeat(40)).expect("ref");
        let committed = stamp(&below).expect("a repository");
        assert_ne!(committed, first);

        // A linked worktree has its own HEAD and shares the refs.
        let admin = git.join("worktrees/w");
        fs::create_dir_all(&admin).expect("folder");
        fs::write(admin.join("HEAD"), "ref: refs/heads/main\n").expect("HEAD");
        fs::write(admin.join("commondir"), "../..\n").expect("commondir");
        let linked = root.join("linked");
        fs::create_dir(&linked).expect("folder");
        fs::write(
            linked.join(".git"),
            format!("gitdir: {}\n", admin.display()),
        )
        .expect(".git");
        let before = stamp(&linked).expect("a worktree");
        fs::write(git.join("packed-refs"), "# pack-refs\n").expect("refs");
        assert_ne!(stamp(&linked), Some(before));
    }
}
