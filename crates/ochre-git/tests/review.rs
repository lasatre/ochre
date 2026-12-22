//! Review diffs (T3's diff panel sources) against real temp repositories.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ochre_git::{FileStatus, ReviewSource, review_commits, review_diff};

fn run_git(ws: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(ws)
        .args(args)
        .output()
        .expect("git should run");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn write(ws: &Path, name: &str, content: &str) {
    fs::write(ws.join(name), content).expect("write file");
}

fn repo() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::TempDir::new().expect("temp dir");
    let path = dir.path().to_path_buf();
    run_git(&path, &["init", "-q", "-b", "main"]);
    run_git(&path, &["config", "core.autocrlf", "false"]);
    run_git(&path, &["config", "user.email", "ochre@example.com"]);
    run_git(&path, &["config", "user.name", "Ochre Test"]);
    write(&path, "base.txt", "one\ntwo\n");
    commit(&path, "base");
    (dir, path)
}

fn commit(ws: &Path, message: &str) {
    run_git(ws, &["add", "-A"]);
    run_git(ws, &["commit", "-q", "-m", message]);
}

fn paths(files: &[ochre_git::FileDiff]) -> Vec<&str> {
    files.iter().map(|f| f.path.as_str()).collect()
}

#[test]
fn changes_cover_branch_commits_and_the_working_tree() {
    let (_dir, ws) = repo();
    run_git(&ws, &["checkout", "-q", "-b", "feature"]);
    write(&ws, "committed.txt", "c\n");
    commit(&ws, "Add committed");
    write(&ws, "base.txt", "one\nTWO\n");
    write(&ws, "untracked.txt", "u\n");

    let changes = review_diff(&ws, &ReviewSource::Changes { base: None }, false).expect("diff");
    assert_eq!(changes.base.as_deref(), Some("main"));
    assert_eq!(changes.head.as_deref(), Some("feature"));
    assert_eq!(
        paths(&changes.files),
        ["base.txt", "committed.txt", "untracked.txt"]
    );

    let uncommitted = review_diff(&ws, &ReviewSource::Uncommitted, false).expect("diff");
    assert_eq!(paths(&uncommitted.files), ["base.txt", "untracked.txt"]);
    assert_eq!(uncommitted.files[1].status, FileStatus::Added);

    let log = review_commits(&ws, None).expect("commits");
    assert_eq!(log.base.as_deref(), Some("main"));
    assert_eq!(log.commits.len(), 1);
    assert_eq!(log.commits[0].subject, "Add committed");
    assert!(!log.truncated);

    let one = review_diff(
        &ws,
        &ReviewSource::Commit {
            sha: log.commits[0].sha.clone(),
        },
        false,
    )
    .expect("commit diff");
    assert_eq!(paths(&one.files), ["committed.txt"]);
    // The user's index and HEAD are untouched by the review index.
    assert_eq!(
        run_git(&ws, &["status", "--porcelain"]),
        "M base.txt\n?? untracked.txt".trim()
    );
}

#[test]
fn the_remote_copy_of_the_default_branch_wins_and_an_explicit_base_is_used() {
    let (_dir, ws) = repo();
    let remote = tempfile::TempDir::new().expect("remote dir");
    run_git(remote.path(), &["init", "-q", "--bare"]);
    let url = remote.path().to_string_lossy().into_owned();
    run_git(&ws, &["remote", "add", "origin", &url]);
    run_git(&ws, &["push", "-q", "origin", "main"]);
    run_git(&ws, &["fetch", "-q", "origin"]);
    // Local main moves ahead; the review still compares with origin/main.
    write(&ws, "local-main.txt", "m\n");
    commit(&ws, "Local main");
    run_git(&ws, &["checkout", "-q", "-b", "feature"]);
    write(&ws, "feature.txt", "f\n");
    commit(&ws, "Feature");

    let auto = review_commits(&ws, None).expect("commits");
    assert_eq!(auto.base.as_deref(), Some("origin/main"));
    assert_eq!(auto.commits.len(), 2);

    let explicit = review_commits(&ws, Some("main")).expect("commits");
    assert_eq!(explicit.base.as_deref(), Some("main"));
    assert_eq!(explicit.commits.len(), 1);

    // On main itself the base is its remote copy.
    run_git(&ws, &["checkout", "-q", "main"]);
    let on_main = review_diff(&ws, &ReviewSource::Changes { base: None }, false).expect("diff");
    assert_eq!(on_main.base.as_deref(), Some("origin/main"));
    assert_eq!(paths(&on_main.files), ["local-main.txt"]);
}

#[test]
fn hiding_whitespace_drops_whitespace_only_files() {
    let (_dir, ws) = repo();
    write(&ws, "base.txt", "one  \ntwo\n");
    write(&ws, "real.txt", "new\n");

    let all = review_diff(&ws, &ReviewSource::Uncommitted, false).expect("diff");
    assert_eq!(paths(&all.files), ["base.txt", "real.txt"]);
    let hidden = review_diff(&ws, &ReviewSource::Uncommitted, true).expect("diff");
    assert_eq!(paths(&hidden.files), ["real.txt"]);
    assert_eq!(hidden.files[0].additions, 1);
}

#[test]
fn a_root_commit_diffs_against_the_empty_tree_and_no_base_means_head() {
    let (_dir, ws) = repo();
    let root = run_git(&ws, &["rev-parse", "HEAD"]);
    let diff = review_diff(&ws, &ReviewSource::Commit { sha: root }, false).expect("diff");
    assert_eq!(paths(&diff.files), ["base.txt"]);

    // On main with no remote there is no other base: Changes is the uncommitted work.
    write(&ws, "base.txt", "changed\n");
    let changes = review_diff(&ws, &ReviewSource::Changes { base: None }, false).expect("diff");
    assert_eq!(changes.base, None);
    assert_eq!(paths(&changes.files), ["base.txt"]);
    assert!(
        review_commits(&ws, None)
            .expect("commits")
            .commits
            .is_empty()
    );

    let missing = review_diff(
        &ws,
        &ReviewSource::Changes {
            base: Some("nope".into()),
        },
        false,
    )
    .expect_err("unknown base");
    assert_eq!(
        missing.to_string(),
        "Could not find a common commit between 'nope' and HEAD."
    );
}

/// T3 #61245.
#[test]
fn submodule_updates_show_whatever_the_repository_ignores() {
    let (_sub, sub) = repo();
    let (_dir, ws) = repo();
    let url = sub.to_string_lossy().replace('\\', "/");
    let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q"];
    run_git(&ws, &[&add[..], &[&url, "mod.pdf"]].concat());
    run_git(
        &ws,
        &[
            "config",
            "-f",
            ".gitmodules",
            "submodule.mod.pdf.ignore",
            "all",
        ],
    );
    commit(&ws, "Add the submodule");
    let module = ws.join("mod.pdf");
    run_git(&module, &["config", "user.email", "ochre@example.com"]);
    run_git(&module, &["config", "user.name", "Ochre Test"]);
    write(&module, "base.txt", "newer\n");
    commit(&module, "newer");
    run_git(&ws, &["add", "-f", "mod.pdf"]);
    run_git(&ws, &["commit", "-q", "-m", "Update"]);
    let sha = run_git(&ws, &["rev-parse", "HEAD"]);
    let one = review_diff(&ws, &ReviewSource::Commit { sha }, false).expect("diff");
    assert_eq!(paths(&one.files), ["mod.pdf"]);
    // A commit id, not a document.
    assert!(one.files[0].patch.contains("+Subproject commit"));
    assert_eq!((one.files[0].additions, one.files[0].deletions), (1, 1));
}

/// T3 #53190: Git calls a file binary only for a NUL in its first 8 KB.
#[test]
fn a_document_that_looks_like_text_has_no_line_counts() {
    let (_dir, ws) = repo();
    write(&ws, "doc.PDF", "%PDF-1.4\none\n");
    write(&ws, "old.png", "an old picture\n");
    commit(&ws, "Add");
    write(&ws, "doc.PDF", "%PDF-1.4\ntwo\nthree\n");
    fs::remove_file(ws.join("old.png")).expect("ok");
    write(&ws, "icon.svg", "<svg/>\n");
    write(&ws, "new.zip", "files\n");
    let diff = review_diff(&ws, &ReviewSource::Uncommitted, false).expect("diff");
    let seen: Vec<_> = diff
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.additions, f.deletions))
        .collect();
    assert_eq!(
        seen,
        [
            ("doc.PDF", 0, 0),
            ("icon.svg", 1, 0),
            ("new.zip", 0, 0),
            ("old.png", 0, 0)
        ]
    );
    assert!(
        diff.files[0]
            .patch
            .ends_with("\nBinary files a/doc.PDF and b/doc.PDF differ\n"),
        "{}",
        diff.files[0].patch
    );
    assert!(
        diff.files[2]
            .patch
            .contains("Binary files /dev/null and b/new.zip differ")
    );
}

/// T3 #49131 is its cousin: the folder has no copy of what sparse checkout leaves out, so the
/// index says what is there.
#[test]
fn changes_in_a_sparse_checkout_include_commits_outside_the_cone() {
    let (_dir, ws) = repo();
    fs::create_dir_all(ws.join("in")).expect("ok");
    fs::create_dir_all(ws.join("out")).expect("ok");
    write(&ws, "in/a.txt", "one\n");
    write(&ws, "out/b.txt", "one\n");
    commit(&ws, "Folders");
    run_git(&ws, &["checkout", "-q", "-b", "feature"]);
    write(&ws, "out/b.txt", "two\n");
    commit(&ws, "Outside");
    run_git(&ws, &["sparse-checkout", "init", "--cone"]);
    run_git(&ws, &["sparse-checkout", "set", "in"]);
    assert!(!ws.join("out").exists());
    write(&ws, "in/a.txt", "two\n");
    let changes = review_diff(&ws, &ReviewSource::Changes { base: None }, false).expect("diff");
    assert_eq!(paths(&changes.files), ["in/a.txt", "out/b.txt"]);
    // An untracked file outside the cone does not stop the diff.
    fs::create_dir_all(ws.join("out")).expect("ok");
    write(&ws, "out/loose.txt", "x\n");
    let changes = review_diff(&ws, &ReviewSource::Changes { base: None }, false).expect("diff");
    assert!(paths(&changes.files).contains(&"out/b.txt"));
}

/// T3 #48809.
#[test]
fn a_stray_core_worktree_is_not_no_repository() {
    let (_dir, ws) = repo();
    let elsewhere = tempfile::TempDir::new().expect("ok");
    let to = elsewhere.path().to_string_lossy().replace('\\', "/");
    run_git(&ws, &["config", "core.worktree", &to]);
    for to in [to.clone(), format!("{to}/gone")] {
        run_git(&ws, &["config", "core.worktree", &to]);
        let error = review_diff(&ws, &ReviewSource::Uncommitted, false).expect_err("unusable");
        assert!(error.to_string().contains("core.worktree"), "{error}");
    }
    // A bare repository and a plain folder have none.
    let bare = elsewhere.path().join("bare");
    fs::create_dir_all(&bare).expect("ok");
    for init in [false, true] {
        if init {
            run_git(&bare, &["init", "-q", "--bare"]);
        }
        let error = review_diff(&bare, &ReviewSource::Uncommitted, false).expect_err("none");
        assert!(matches!(
            error,
            ochre_git::CheckpointError::NotARepository(_)
        ));
    }
}
