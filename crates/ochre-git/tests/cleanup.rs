//! Worktree cleanup keeps what a paused operation or a refused removal would lose (T3 #54284,
//! #54304).

use std::fs;
use std::path::Path;
use std::process::Command;

use ochre_git::cleanup::{operation_in_progress, remove_for_cleanup};

fn git(cwd: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn repo_with_worktree() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let dir = tempfile::TempDir::new().expect("ok");
    let main = dir.path().join("main");
    fs::create_dir_all(&main).expect("ok");
    git(&main, &["init", "-q", "-b", "main"]);
    git(&main, &["config", "user.email", "o@example.com"]);
    git(&main, &["config", "user.name", "O"]);
    fs::write(main.join("a.txt"), "a\n").expect("ok");
    git(&main, &["add", "-A"]);
    git(&main, &["commit", "-q", "-m", "one"]);
    let wt = dir.path().join("wt");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat",
            wt.to_str().expect("ok"),
        ],
    );
    (dir, main, wt)
}

#[test]
fn a_paused_merge_autostash_keeps_the_worktree() {
    let (_dir, main, wt) = repo_with_worktree();
    assert!(!operation_in_progress(&wt));
    let gitdir = Command::new("git")
        .current_dir(&wt)
        .args(["rev-parse", "--git-path", "MERGE_AUTOSTASH"])
        .output()
        .expect("ok");
    let path = wt.join(String::from_utf8_lossy(&gitdir.stdout).trim());
    fs::write(&path, "stash\n").expect("ok");
    assert!(operation_in_progress(&wt));
    let _ = main;
}

#[test]
fn a_refused_removal_leaves_untracked_files_and_a_clean_one_takes_them() {
    let (_dir, main, wt) = repo_with_worktree();
    fs::write(wt.join("scratch.log"), "x").expect("ok");
    fs::write(wt.join("a.txt"), "changed\n").expect("ok");
    let err = remove_for_cleanup(&main, &wt, true).expect_err("fails");
    assert!(err.contains("uncommitted"), "{err}");
    assert!(wt.join("scratch.log").exists(), "nothing was cleaned first");
    git(&wt, &["checkout", "--", "a.txt"]);
    remove_for_cleanup(&main, &wt, true).expect("ok");
    assert!(!wt.exists());
}
