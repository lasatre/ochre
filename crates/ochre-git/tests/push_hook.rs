//! A push stopped by a pre-push hook says so (T3 #56389, #56643).

use std::fs;
use std::path::Path;
use std::process::Command;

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

fn clone_with_remote() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::TempDir::new().expect("ok");
    let remote = dir.path().join("remote.git");
    let work = dir.path().join("work");
    fs::create_dir_all(&remote).expect("ok");
    git(&remote, &["init", "-q", "--bare", "-b", "main"]);
    fs::create_dir_all(&work).expect("ok");
    git(&work, &["init", "-q", "-b", "main"]);
    git(&work, &["config", "user.email", "o@example.com"]);
    git(&work, &["config", "user.name", "O"]);
    git(
        &work,
        &["remote", "add", "origin", remote.to_str().expect("ok")],
    );
    fs::write(work.join("a.txt"), "a").expect("ok");
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "one"]);
    (dir, work)
}

#[test]
fn a_failing_pre_push_hook_is_named() {
    let (_dir, work) = clone_with_remote();
    let hook = work.join(".git/hooks/pre-push");
    fs::write(&hook, "#!/bin/sh\necho nope >&2\nexit 3\n").expect("ok");
    let err = ochre_git::vcs::push(&work).expect_err("fails").to_string();
    assert!(
        err.contains("The pre-push hook exited with status 3. Push this branch from a terminal"),
        "{err}"
    );
}

#[test]
fn a_passing_pre_push_hook_pushes() {
    let (_dir, work) = clone_with_remote();
    fs::write(work.join(".git/hooks/pre-push"), "#!/bin/sh\nexit 0\n").expect("ok");
    assert!(ochre_git::vcs::push(&work).is_ok());
}

#[test]
fn an_automatic_pull_that_is_no_longer_due_does_nothing() {
    let (_dir, work) = clone_with_remote();
    let ran = std::cell::Cell::new(false);
    let out = ochre_git::vcs::pull_if(&work, || {
        ran.set(true);
        false
    })
    .expect("ok");
    assert!(ran.get() && out.is_none());
}

fn head_of(cwd: &Path, rev: &str) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(["rev-parse", rev])
        .output()
        .expect("git runs");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// The remote branch was deleted (a merged pull request's), and a fetch pruned the tracking ref.
#[test]
fn a_branch_whose_tracking_ref_is_gone_is_pushed_again() {
    use ochre_git::vcs::{PushOutcome, local_status, push};
    let (dir, work) = clone_with_remote();
    git(&work, &["checkout", "-q", "-b", "feature"]);
    push(&work).expect("first push");
    assert_eq!(
        push(&work).expect("nothing new"),
        PushOutcome::UpToDate {
            branch: "feature".into()
        }
    );
    let remote = dir.path().join("remote.git");
    git(&remote, &["branch", "-D", "feature"]);
    git(&work, &["fetch", "-q", "--prune"]);
    fs::write(work.join("b.txt"), "b").expect("ok");
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "two"]);

    assert_eq!(local_status(&work).expect("status").upstream, None);
    let pushed = push(&work).expect("push");
    assert!(matches!(pushed, PushOutcome::Pushed { .. }), "{pushed:?}");
    assert_eq!(head_of(&remote, "feature"), head_of(&work, "HEAD"));
}

/// Nothing to compare on an unborn branch, which can still follow a fetched upstream.
#[test]
fn an_unborn_branch_keeps_its_upstream() {
    let (dir, work) = clone_with_remote();
    ochre_git::vcs::push(&work).expect("push");
    let fresh = dir.path().join("fresh");
    fs::create_dir_all(&fresh).expect("ok");
    git(&fresh, &["init", "-q", "-b", "main"]);
    let remote = dir.path().join("remote.git");
    git(
        &fresh,
        &["remote", "add", "origin", remote.to_str().expect("ok")],
    );
    git(&fresh, &["fetch", "-q"]);
    git(&fresh, &["config", "branch.main.remote", "origin"]);
    git(&fresh, &["config", "branch.main.merge", "refs/heads/main"]);
    let status = ochre_git::vcs::local_status(&fresh).expect("status");
    assert_eq!(status.upstream.as_deref(), Some("origin/main"));
}
