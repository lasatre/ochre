//! A push stopped by a pre-push hook says so (T3 #56389, #56643).

use std::fs;
use std::path::Path;
use std::process::Command;

use ochre_testdir::write_script;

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
    write_script(&hook, "#!/bin/sh\necho nope >&2\nexit 3\n").expect("ok");
    let err = ochre_git::vcs::push(&work).expect_err("fails").to_string();
    assert!(
        err.contains("The pre-push hook exited with status 3. Push this branch from a terminal"),
        "{err}"
    );
}

#[test]
fn a_passing_pre_push_hook_pushes() {
    let (_dir, work) = clone_with_remote();
    write_script(work.join(".git/hooks/pre-push"), "#!/bin/sh\nexit 0\n").expect("ok");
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

fn commit_file(work: &Path, name: &str) {
    fs::write(work.join(name), name).expect("ok");
    git(work, &["add", "-A"]);
    git(work, &["commit", "-q", "-m", name]);
}

/// Adds the bare repository `name` beside the clone as the remote `remote`.
fn add_remote(work: &Path, name: &str, remote: &str) -> std::path::PathBuf {
    let bare = work.parent().expect("ok").join(name);
    fs::create_dir_all(&bare).expect("ok");
    git(&bare, &["init", "-q", "--bare", "-b", "main"]);
    git(work, &["remote", "add", remote, bare.to_str().expect("ok")]);
    bare
}

/// A branch that is level with its upstream can still be missing on the remote it is pushed to
/// (T3 #24047).
#[test]
fn a_separate_push_remote_gets_what_the_upstream_already_has() {
    use ochre_git::vcs::{PushOutcome, push};
    let (_dir, work) = clone_with_remote();
    push(&work).expect("push main");
    let fork = add_remote(&work, "fork.git", "fork");
    git(&work, &["config", "branch.main.pushRemote", "fork"]);
    assert!(matches!(
        push(&work).expect("push"),
        PushOutcome::Pushed { .. }
    ));
    assert_eq!(head_of(&fork, "main"), head_of(&work, "HEAD"));
    assert!(matches!(
        push(&work).expect("nothing new"),
        PushOutcome::UpToDate { .. }
    ));
}

/// A branch deleted on the remote, as after a merge, is still known here until a prune: Push
/// publishes it again instead of saying that there is nothing to do (T3 #29619).
#[test]
fn a_branch_deleted_on_the_remote_is_pushed_again() {
    use ochre_git::vcs::{PushOutcome, push};
    let (dir, work) = clone_with_remote();
    push(&work).expect("push main");
    git(&work, &["checkout", "-q", "-b", "feature"]);
    commit_file(&work, "b.txt");
    push(&work).expect("push feature");
    let remote = dir.path().join("remote.git");
    git(&remote, &["update-ref", "-d", "refs/heads/feature"]);
    assert!(matches!(
        push(&work).expect("push again"),
        PushOutcome::Pushed { .. }
    ));
    assert_eq!(head_of(&remote, "feature"), head_of(&work, "HEAD"));
}

/// A base that was merged and deleted is no branch to open a pull request into, and a recorded
/// name can be a remote's branch (T3's `resolvePrBase`).
#[test]
fn a_pull_request_base_is_a_branch_that_exists() {
    use ochre_git::vcs::{pr_base, push};
    let (_dir, work) = clone_with_remote();
    push(&work).expect("push main");
    git(&work, &["branch", "parent"]);
    git(&work, &["push", "-q", "origin", "parent"]);
    let base = |key: &str, value: &str| {
        git(&work, &["branch", "-f", "child", "main"]);
        git(&work, &["config", &format!("branch.child.{key}"), value]);
        let base = pr_base(&work, "child", Some("trunk")).expect("base");
        git(&work, &["branch", "-q", "-D", "child"]);
        base
    };
    assert_eq!(base("t3-merge-base", "parent"), "parent");
    assert_eq!(base("gh-merge-base", "origin/parent"), "parent");
    git(&work, &["branch", "-q", "-D", "parent"]);
    assert_eq!(base("t3-merge-base", "parent"), "parent", "on the remote");
    git(&work, &["update-ref", "-d", "refs/remotes/origin/parent"]);
    assert_eq!(base("t3-merge-base", "parent"), "trunk");
    assert_eq!(
        base("t3-merge-base-ref", "refs/remotes/origin/parent"),
        "trunk"
    );

    add_remote(&work, "team.git", "team/fork");
    git(&work, &["push", "-q", "team/fork", "main:base"]);
    assert_eq!(
        base("t3-merge-base-ref", "refs/remotes/team/fork/base"),
        "base"
    );
}

/// `origin/HEAD` outlives the branch it names when the remote renames its default branch.
#[test]
fn a_default_branch_the_remote_deleted_is_not_the_default() {
    use ochre_git::vcs::{default_branch, push};
    let (_dir, work) = clone_with_remote();
    push(&work).expect("push main");
    git(
        &work,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/old",
        ],
    );
    assert_eq!(default_branch(&work).expect("ok").as_deref(), Some("main"));
}

/// The remote copy of the upstream can be missing here while the remote still has the branch,
/// also before the first commit (T3 #49250).
#[test]
fn a_pull_fetches_an_upstream_that_is_not_here_yet() {
    use ochre_git::vcs::{pull, push};
    let (dir, work) = clone_with_remote();
    push(&work).expect("push main");
    let (first, _) = (head_of(&work, "HEAD"), commit_file(&work, "b.txt"));
    push(&work).expect("push more");
    let newest = head_of(&work, "HEAD");
    git(&work, &["reset", "-q", "--hard", &first]);
    git(&work, &["update-ref", "-d", "refs/remotes/origin/main"]);
    assert!(pull(&work).expect("pull").pulled);
    assert_eq!(head_of(&work, "HEAD"), newest);

    let empty = dir.path().join("empty");
    fs::create_dir_all(&empty).expect("ok");
    git(&empty, &["init", "-q", "-b", "main"]);
    let url = dir.path().join("remote.git");
    git(
        &empty,
        &["remote", "add", "origin", url.to_str().expect("ok")],
    );
    git(&empty, &["config", "branch.main.remote", "origin"]);
    git(&empty, &["config", "branch.main.merge", "refs/heads/main"]);
    assert!(pull(&empty).expect("first pull").pulled);
    assert_eq!(head_of(&empty, "HEAD"), newest);
}
