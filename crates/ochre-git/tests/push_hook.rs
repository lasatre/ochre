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

/// A branch cut from `origin/main` follows `main`; its commits must never land there (T3 #8228).
#[test]
fn a_branch_that_follows_its_base_is_pushed_under_its_own_name() {
    use ochre_git::vcs::{PushOutcome, check_published, pr_base, push};
    let (dir, work) = clone_with_remote();
    push(&work).expect("push main");
    let remote = dir.path().join("remote.git");
    let main = head_of(&remote, "main");
    git(&work, &["checkout", "-q", "-b", "feature", "origin/main"]);
    fs::write(work.join("b.txt"), "b").expect("ok");
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "two"]);
    assert_eq!(pr_base(&work, "feature", None).expect("base"), "main");
    assert!(check_published(&work, "feature").is_err());

    assert_eq!(
        push(&work).expect("push"),
        PushOutcome::Pushed {
            branch: "feature".into(),
            upstream_branch: "feature".into(),
            set_upstream: true
        }
    );
    assert_eq!(head_of(&remote, "main"), main, "main stays as it was");
    assert_eq!(head_of(&remote, "feature"), head_of(&work, "HEAD"));
    check_published(&work, "feature").expect("published");
    assert_eq!(pr_base(&work, "feature", None).expect("base"), "main");
    assert_eq!(
        push(&work).expect("nothing new"),
        PushOutcome::UpToDate {
            branch: "feature".into()
        }
    );
}

/// A branch named after its remote one (`fork/fix` for `fix` on `fork`) still goes back there,
/// and a local branch as the upstream is a base too.
#[test]
fn an_upstream_of_the_same_name_is_kept_and_a_local_one_is_a_base() {
    use ochre_git::vcs::{PushOutcome, push};
    let (dir, work) = clone_with_remote();
    push(&work).expect("push main");
    let remote = dir.path().join("remote.git");
    let commit = |name: &str| {
        fs::write(work.join(name), name).expect("ok");
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-q", "-m", name]);
    };
    git(&work, &["checkout", "-q", "-b", "fix"]);
    commit("fix.txt");
    push(&work).expect("push fix");
    git(&work, &["checkout", "-q", "-b", "origin/fix", "origin/fix"]);
    commit("more.txt");
    push(&work).expect("push the alias");
    assert_eq!(
        head_of(&remote, "refs/heads/fix"),
        head_of(&work, "HEAD"),
        "back to its own branch"
    );

    let main = head_of(&remote, "main");
    git(&work, &["checkout", "-q", "main"]);
    git(&work, &["checkout", "-q", "--track", "-b", "local", "main"]);
    commit("local.txt");
    assert!(matches!(
        push(&work).expect("push"),
        PushOutcome::Pushed { upstream_branch, .. } if upstream_branch == "local"
    ));
    assert_eq!(head_of(&remote, "main"), main);
}

/// A worktree's branch remembers what it was cut from, so a stacked pull request targets the
/// branch below it (T3's `createWorktree`).
#[test]
fn a_worktrees_pull_request_targets_the_branch_it_was_cut_from() {
    use ochre_git::vcs::{pr_base, push};
    use ochre_git::{create_worktree, rename_branch};
    let (dir, work) = clone_with_remote();
    push(&work).expect("push main");
    let trees = dir.path().join("trees");
    git(&work, &["branch", "parent"]);
    let base = |from: &str, name: &str| {
        let tree = create_worktree(&work, &trees, from, Some(name)).expect("worktree");
        let renamed = rename_branch(&tree.path, &format!("{name}-renamed")).expect("rename");
        pr_base(&tree.path, &renamed, Some("trunk")).expect("base")
    };
    assert_eq!(base("parent", "one"), "parent");
    assert_eq!(base("origin/main", "two"), "main");
    assert_eq!(base("HEAD", "three"), "main");
    let commit = head_of(&work, "HEAD");
    assert_eq!(base(&commit, "four"), "trunk", "a commit names no branch");
}
