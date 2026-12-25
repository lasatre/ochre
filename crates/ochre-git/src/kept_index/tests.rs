//! A snapshot through a kept index equals one through a rebuilt index, whatever happened between.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use super::{DIRECTORY, set_modified};
use crate::capture::snapshot;
use crate::process::{RepoInfo, git, os_args};

struct Repo {
    _dir: tempfile::TempDir,
    top: PathBuf,
}

impl Repo {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("dir");
        let top = dir.path().join("repo");
        fs::create_dir_all(top.join("nested")).expect("folder");
        let repo = Self { _dir: dir, top };
        repo.git(&["init", "-q"]);
        for (key, value) in [
            ("core.autocrlf", "false"),
            ("user.name", "t"),
            ("user.email", "t@example.com"),
        ] {
            repo.git(&["config", key, value]);
        }
        repo.write("file.txt", "tracked\n");
        repo.git(&["add", "."]);
        repo.git(&["commit", "-qm", "init"]);
        repo.write("nested/large.txt", &"line\r\n".repeat(1000));
        repo.write("nested/small.txt", "small\n");
        repo
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.top, &os_args(args), &[], None, false)
            .expect("git")
            .text()
    }

    fn write(&self, path: &str, text: &str) {
        fs::write(self.top.join(path), text).expect("write");
    }

    fn remove(&self, path: &str) {
        fs::remove_file(self.top.join(path)).expect("remove");
    }

    fn commit(&self, what: &[&str]) {
        self.git(&[&["add", "-f"], what].concat());
        self.git(&["commit", "-qm", "more"]);
    }

    fn nested_repository(&self) {
        self.git(&["init", "-q", "nested"]);
        let author = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        let commit = ["commit", "-q", "--allow-empty", "-m", "nested"];
        self.git(&[&["-C", "nested"], &author[..], &commit[..]].concat());
    }

    /// The tree, and whether the kept index served.
    fn snapshot(&self, folder: &str, seed: Option<&str>) -> (String, bool) {
        let folder = self.top.join(folder);
        let info = RepoInfo::resolve(&folder).expect("info");
        let seed = seed.or(info.head.as_deref());
        snapshot(&folder, &info, seed).expect("snapshot")
    }

    fn store(&self) -> PathBuf {
        self.top.join(".git").join(DIRECTORY)
    }

    fn kept_files(&self) -> Vec<PathBuf> {
        let folders = fs::read_dir(self.store()).expect("store").flatten();
        folders
            .flat_map(|folder| fs::read_dir(folder.path()).expect("folder").flatten())
            .map(|entry| entry.path())
            .filter(|path| path.file_stem().is_some_and(|stem| stem == "index"))
            .collect()
    }

    /// Prepares, takes a snapshot, changes, and compares the next one with a rebuilt one.
    #[track_caller]
    fn check(&self, folder: &str, served: bool, change: impl FnOnce(&Self)) {
        self.snapshot(folder, None);
        let (_, warm) = self.snapshot(folder, None);
        assert!(warm, "nothing changed");
        change(self);
        let (tree, fast) = self.snapshot(folder, None);
        fs::remove_dir_all(self.store()).expect("forget");
        let (rebuilt, cold) = self.snapshot(folder, None);
        assert!(!cold);
        let listed = |tree: &str| self.git(&["ls-tree", "-r", tree]);
        assert_eq!(listed(&tree), listed(&rebuilt));
        assert_eq!(fast, served, "whether the kept index served");
        self.git(&["fsck", "--connectivity-only"]);
    }
}

#[test]
fn files_come_go_and_change() {
    Repo::new().check("", true, |r| {
        r.write("nested/new.txt", "new\n");
        r.write("file.txt", "edited\n");
        r.remove("nested/small.txt");
        r.write("nested/large.txt", &"LINE\r\n".repeat(1000));
    });
    Repo::new().check("", true, |r| r.remove("file.txt"));
}

#[test]
fn an_edit_that_keeps_size_and_time_is_seen() {
    let r = Repo::new();
    r.git(&["config", "core.checkStat", "minimal"]);
    r.git(&["config", "core.trustctime", "false"]);
    // Not older than the index that will hold it: only Git's own second look tells.
    let later = SystemTime::now() + Duration::from_secs(60);
    let file = r.top.join("nested/small.txt");
    set_modified(&file, later).expect("time");
    r.check("", true, |r| {
        r.write("nested/small.txt", "SMALL\n");
        set_modified(&file, later).expect("time");
    });
}

#[test]
fn ignore_rules_change() {
    Repo::new().check("", true, |r| r.write(".gitignore", "nested/\n"));
    let r = Repo::new();
    r.write(".gitignore", "*.log\n");
    r.write("nested/build.log", "log\n");
    r.check("", true, |r| r.write(".gitignore", "other\n"));
}

#[test]
fn head_moves() {
    Repo::new().check("", true, |r| r.commit(&["nested/large.txt"]));
    let r = Repo::new();
    r.write(".gitignore", "*.log\n");
    r.write("nested/build.log", "log\n");
    r.check("", true, |r| r.commit(&["nested/build.log"]));
    let r = Repo::new();
    r.write(".gitignore", "*.log\n");
    r.write("nested/build.log", "log\n");
    r.commit(&["nested/build.log"]);
    r.check("", true, |r| {
        r.git(&["reset", "-q", "--soft", "HEAD~1"]);
    });
    Repo::new().check("", true, |r| {
        r.git(&["rm", "-q", "--cached", "-f", "file.txt"]);
        r.git(&["commit", "-qm", "drop"]);
    });
    Repo::new().check("", true, |r| {
        r.git(&["update-index", "--chmod=+x", "file.txt"]);
        r.git(&["commit", "-qm", "mode"]);
    });
}

#[test]
fn an_ignored_file_added_by_force_stays() {
    let r = Repo::new();
    r.write(".gitignore", "*.log\n");
    r.write("nested/build.log", "log\n");
    r.git(&["add", "-f", "nested/build.log"]);
    r.check("", true, |r| r.write("nested/build.log", "log 2\n"));
}

#[test]
fn a_file_and_a_folder_trade_places() {
    Repo::new().check("", true, |r| {
        fs::remove_dir_all(r.top.join("nested")).expect("remove");
        r.write("nested", "a file now\n");
        r.remove("file.txt");
        fs::create_dir(r.top.join("file.txt")).expect("folder");
        r.write("file.txt/inside", "inside\n");
    });
    Repo::new().check("", true, |r| {
        fs::remove_dir_all(r.top.join("nested")).expect("remove");
        r.write("nested", "a file now\n");
        r.commit(&["nested"]);
    });
}

#[test]
fn a_new_name_that_differs_only_in_case_is_the_new_name() {
    Repo::new().check("", true, |r| {
        let nested = r.top.join("nested");
        fs::rename(nested.join("small.txt"), nested.join("Small.txt")).expect("rename");
    });
    Repo::new().check("", true, |r| {
        fs::rename(r.top.join("nested"), r.top.join("Nested")).expect("rename");
    });
}

#[test]
fn folders_become_repositories_and_back() {
    Repo::new().check("", true, Repo::nested_repository);
    let r = Repo::new();
    r.nested_repository();
    r.check("", true, |r| {
        fs::remove_dir_all(r.top.join("nested/.git")).expect("remove");
    });
    let r = Repo::new();
    r.nested_repository();
    r.check("", false, |r| {
        r.git(&["-C", "nested", "symbolic-ref", "HEAD", "refs/heads/unborn"]);
    });
}

#[test]
fn conversion_rules_change() {
    let rule = "*.txt text eol=lf\n";
    Repo::new().check("", false, |r| r.write(".gitattributes", rule));
    // Below the folder only the tree tells.
    Repo::new().check("", false, |r| r.write("nested/.gitattributes", rule));
    Repo::new().check("", false, |r| {
        r.git(&["config", "core.autocrlf", "true"]);
    });
    Repo::new().check("", false, |r| {
        fs::create_dir_all(r.top.join(".git/info")).expect("folder");
        r.write(".git/info/attributes", "*.txt filter=upper\n");
        r.git(&["config", "filter.upper.clean", "tr a-z A-Z"]);
    });
    let r = Repo::new();
    r.write(".git/rules", "");
    r.git(&["config", "core.attributesFile", ".git/rules"]);
    r.check("nested", false, |r| r.write(".git/rules", rule));
    // An ignored one is in no tree, and lies above the folder.
    let r = Repo::new();
    r.write(".gitignore", ".gitattributes\n");
    r.write(".gitattributes", "");
    r.check("nested", false, |r| r.write(".gitattributes", rule));
    let r = Repo::new();
    r.write(".gitignore", ".gitattributes\n");
    r.write("nested/.gitattributes", "");
    r.check("nested", false, |r| r.write("nested/.gitattributes", rule));
}

#[test]
fn a_subfolder_keeps_what_is_outside_as_committed() {
    Repo::new().check("nested", true, |r| {
        r.write("file.txt", "edited outside\n");
        r.write("nested/small.txt", "edited\n");
        r.write("beside.txt", "beside\n");
        r.commit(&["beside.txt"]);
    });
}

#[test]
fn a_kept_index_that_is_gone_or_broken_is_rebuilt() {
    Repo::new().check("", false, |r| {
        for file in r.kept_files() {
            fs::write(file, "DIRC garbage").expect("write");
        }
    });
    Repo::new().check("", false, |r| {
        for file in r.kept_files() {
            fs::remove_file(file).expect("remove");
        }
    });
    // No ref holds the snapshot's blobs here.
    Repo::new().check("", false, |r| {
        r.git(&["prune", "--expire=now"]);
    });
}

#[test]
fn any_tree_can_be_the_start() {
    let r = Repo::new();
    let first = r.git(&["rev-parse", "HEAD"]);
    r.write("second.txt", "second\n");
    r.commit(&["second.txt"]);
    let (now, _) = r.snapshot("", None);
    let (tree, fast) = r.snapshot("", Some(&first));
    assert!(fast);
    assert_eq!(tree, now);
}

#[test]
fn an_index_no_folder_uses_goes_and_scratch_files_do_not_stay() {
    let r = Repo::new();
    r.snapshot("", None);
    let old = r.store().join("0000000000000000");
    fs::create_dir(&old).expect("folder");
    fs::write(old.join("meta.json"), "{}").expect("write");
    r.snapshot("", None);
    assert!(old.exists(), "used a moment ago");
    let month = Duration::from_secs(30 * 24 * 60 * 60);
    set_modified(&old.join("meta.json"), SystemTime::now() - month).expect("time");
    r.snapshot("nested", None);
    r.write("file.txt", "edited\n");
    r.snapshot("", None);
    assert!(!old.exists());
    assert_eq!(r.kept_files().len(), 2, "one for each folder");
    let left: Vec<_> = fs::read_dir(r.top.join(".git"))
        .expect("list")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("ochre-checkpoint-index-"))
        .collect();
    assert_eq!(left, Vec::<String>::new());
}

#[test]
fn many_snapshots_at_once_agree() {
    let r = Repo::new();
    r.snapshot("", None);
    std::thread::scope(|scope| {
        let all: Vec<_> = (0..6)
            .map(|_| scope.spawn(|| (0..4).map(|_| r.snapshot("", None).0).collect::<Vec<_>>()))
            .collect();
        let mut trees: Vec<String> = all
            .into_iter()
            .flat_map(|run| run.join().expect("snapshot"))
            .collect();
        trees.dedup();
        assert_eq!(trees.len(), 1);
    });
}

/// A first snapshot equals one that knows nothing of the user's index.
#[track_caller]
fn check_first(change: impl FnOnce(&Repo)) {
    let r = Repo::new();
    change(&r);
    let status = r.git(&["status", "--porcelain"]);
    let (tree, _) = r.snapshot("", None);
    assert_eq!(r.git(&["status", "--porcelain"]), status);
    fs::remove_dir_all(r.store()).expect("forget");
    fs::rename(r.top.join(".git/index"), r.top.join(".git/away")).expect("rename");
    let (alone, _) = r.snapshot("", None);
    let listed = |tree: &str| r.git(&["ls-tree", "-r", tree]);
    assert_eq!(listed(&tree), listed(&alone));
}

#[test]
fn a_first_snapshot_starts_from_the_users_index_and_not_with_its_changes() {
    check_first(|_| {});
    check_first(|r| r.write("file.txt", "edited\n"));
    check_first(|r| {
        r.write("file.txt", "staged\n");
        r.git(&["add", "file.txt", "nested/small.txt"]);
        r.write("file.txt", "edited since\n");
        r.remove("nested/small.txt");
    });
    check_first(|r| {
        r.git(&["rm", "-q", "--cached", "file.txt"]);
    });
    check_first(|r| {
        r.write("nested/intent.txt", "intent\n");
        r.git(&["add", "--intent-to-add", "nested/intent.txt"]);
    });
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        check_first(|r| {
            r.git(&["update-index", flag, "file.txt"]);
            r.write("file.txt", "hidden from status\n");
        });
    }
    check_first(|r| {
        r.git(&["config", "core.splitIndex", "true"]);
        r.git(&["update-index", "--split-index"]);
        r.write("file.txt", "edited\n");
    });
}

#[test]
fn a_first_snapshot_does_not_read_committed_files_again() {
    let r = Repo::new();
    r.git(&["config", "filter.probe.clean", "echo read >> ../reads; cat"]);
    r.write(".gitattributes", "*.txt filter=probe\n");
    let hour = SystemTime::now() - Duration::from_secs(3600);
    set_modified(&r.top.join("file.txt"), hour).expect("time");
    r.commit(&["."]);
    let reads = r.top.join("../reads");
    assert!(reads.exists());
    fs::remove_file(&reads).expect("remove");
    // Written a moment before the index: Git looks at those again itself.
    for file in ["nested/large.txt", "nested/small.txt"] {
        set_modified(&r.top.join(file), hour).expect("time");
    }
    r.git(&["add", "."]);
    r.git(&["status"]);
    let _ = fs::remove_file(&reads);
    r.snapshot("", None);
    assert!(!reads.exists(), "{:?}", fs::read_to_string(&reads));
}
