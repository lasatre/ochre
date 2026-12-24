//! Worktree cleanup keeps what a paused operation or a refused removal would lose (T3 #54284,
//! #54304).

use std::fs;
use std::path::Path;
use std::process::Command;

use ochre_git::cleanup::{
    KeepWhen, is_integrated, local_changes_reason, local_changes_reason_beside,
    nested_gitlinks_only, operation_in_progress, remove_for_cleanup,
};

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

/// T3 #62016: a project folder on a branch without commits.
#[test]
fn a_worktree_is_recreated_while_the_project_sits_on_an_unborn_branch() {
    let (_dir, repo, _) = repo_with_worktree();
    let other = tempfile::TempDir::new().expect("temp dir");
    let bare = other.path().join("remote.git");
    git(
        &repo,
        &["clone", "-q", "--bare", ".", &bare.to_string_lossy()],
    );
    git(&repo, &["remote", "add", "origin", &bare.to_string_lossy()]);
    git(&repo, &["fetch", "-q", "origin"]);
    git(&repo, &["remote", "set-head", "origin", "--auto"]);
    git(&repo, &["checkout", "-q", "--orphan", "fresh"]);
    let path = other.path().join("wt");
    ochre_git::cleanup::recreate_worktree(&repo, &path, "ochre/gone").expect("recreated");
    assert!(path.join(".git").exists());
}

fn text(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("git runs");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// T3 #51445: a rebase or cherry-pick gives landed commits new ids.
#[test]
fn a_branch_landed_by_cherry_pick_is_integrated() {
    let (_dir, main, wt) = repo_with_worktree();
    fs::write(wt.join("b.txt"), "b\n").expect("ok");
    git(&wt, &["add", "-A"]);
    git(&wt, &["commit", "-q", "-m", "work"]);
    let head = text(&wt, &["rev-parse", "HEAD"]);
    assert!(!is_integrated(&wt, &head, "main"));
    fs::write(main.join("c.txt"), "c\n").expect("ok");
    git(&main, &["add", "-A"]);
    git(&main, &["commit", "-q", "-m", "other"]);
    git(&main, &["cherry-pick", &head]);
    assert!(is_integrated(&wt, &head, "main"));
    fs::write(wt.join("b.txt"), "more\n").expect("ok");
    git(&wt, &["commit", "-qam", "more"]);
    let head = text(&wt, &["rev-parse", "HEAD"]);
    assert!(!is_integrated(&wt, &head, "main"));
}

/// T3 #50153: a checkout inside another that records it as a gitlink.
#[test]
fn a_nested_checkout_recorded_as_a_gitlink_does_not_keep_its_parent() {
    let (_dir, main, wt) = repo_with_worktree();
    let (_other_dir, other, _) = repo_with_worktree();
    let nested = wt.join("nested");
    let at = nested.to_string_lossy().into_owned();
    git(&other, &["worktree", "add", "-q", "-b", "inner", &at]);
    git(
        &wt,
        &["-c", "advice.addEmbeddedRepo=false", "add", "nested"],
    );
    git(&wt, &["commit", "-q", "-m", "gitlink"]);
    fs::write(nested.join("a.txt"), "changed\n").expect("ok");
    git(&nested, &["commit", "-qam", "ahead"]);
    let names = ["nested".to_owned()];
    let keep = KeepWhen::AnyLocalFiles;
    assert!(local_changes_reason(&wt, keep).is_some());
    assert_eq!(local_changes_reason_beside(&wt, keep, &names), None);
    assert!(nested_gitlinks_only(&wt, &names));
    assert!(!nested_gitlinks_only(&wt, &["elsewhere".to_owned()]));
    ochre_git::remove_worktree(&other, &nested, false, false).expect("the nested one goes first");
    assert_eq!(local_changes_reason_beside(&wt, keep, &names), None);
    fs::write(wt.join("a.txt"), "mine\n").expect("ok");
    assert!(local_changes_reason_beside(&wt, keep, &names).is_some());
    git(&wt, &["checkout", "--", "a.txt"]);
    assert!(
        remove_for_cleanup(&main, &wt, false).is_err(),
        "only by force"
    );
    ochre_git::remove_worktree(&main, &wt, false, true).expect("removed");
    assert!(!wt.exists());
}

/// A separator at the end would put the name to move it to inside the folder, which then moved
/// into itself without end.
#[test]
fn a_folder_named_with_a_separator_at_the_end_goes_whole() {
    let dir = tempfile::TempDir::new().expect("ok");
    let folder = dir.path().join("gone");
    fs::create_dir_all(folder.join("sub")).expect("ok");
    fs::write(folder.join("sub/a.txt"), "a").expect("ok");
    ochre_git::cleanup::remove_folder(&folder.join("")).expect("ok");
    assert_eq!(fs::read_dir(dir.path()).expect("ok").count(), 0);
}

/// The work of a thread whose branch was pushed only to a fork comes back from there, not as an
/// empty branch (T3 #35769, #47709).
#[test]
fn a_worktree_is_recreated_from_the_remote_that_has_its_branch() {
    let (dir, main, wt) = repo_with_worktree();
    fs::write(wt.join("work.txt"), "work\n").expect("ok");
    git(&wt, &["add", "-A"]);
    git(&wt, &["commit", "-q", "-m", "work"]);
    let work = text(&wt, &["rev-parse", "HEAD"]);
    for (name, branch) in [("origin", "main"), ("fork", "feat")] {
        let bare = dir.path().join(name);
        fs::create_dir_all(&bare).expect("ok");
        git(&bare, &["init", "-q", "--bare"]);
        git(&main, &["remote", "add", name, bare.to_str().expect("ok")]);
        git(&main, &["push", "-q", name, branch]);
    }
    git(
        &main,
        &["worktree", "remove", "--force", wt.to_str().expect("ok")],
    );
    git(&main, &["branch", "-q", "-D", "feat"]);
    ochre_git::cleanup::recreate_worktree(&main, &wt, "feat").expect("recreated");
    assert_eq!(text(&wt, &["rev-parse", "HEAD"]), work);
}

/// Git's status says nothing of a repository in an ignored folder, whose commits may be nowhere
/// else (T3 #25241).
#[test]
fn an_ignored_repository_inside_keeps_the_worktree() {
    let (_dir, _main, wt) = repo_with_worktree();
    fs::write(wt.join(".gitignore"), "scratch/\n").expect("ok");
    git(&wt, &["add", "-A"]);
    git(&wt, &["commit", "-q", "-m", "ignore"]);
    let keep = |when| local_changes_reason(&wt, when);
    assert_eq!(keep(KeepWhen::UncommittedChanges), None);
    let inner = wt.join("scratch/clone");
    fs::create_dir_all(&inner).expect("ok");
    git(&inner, &["init", "-q"]);
    for when in [KeepWhen::TrackedChanges, KeepWhen::UncommittedChanges] {
        assert_eq!(
            keep(when).as_deref(),
            Some("contains a nested Git repository")
        );
    }
}
