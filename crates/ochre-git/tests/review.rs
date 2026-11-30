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
