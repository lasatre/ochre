//! Integration tests: real temp repositories, real `git`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ochre_git::{
    Checkpoint, CheckpointError, FileStatus, capture, checkpoint_ref, delete_refs, diff, is_repo,
    restore,
};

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
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Runs git and reports whether it exited successfully.
fn try_git(ws: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .current_dir(ws)
        .args(args)
        .output()
        .expect("git should run")
        .status
        .success()
}

fn write_file(ws: &Path, name: &str, content: &str) {
    let path = ws.join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(path, content).expect("write file");
}

fn read_file(ws: &Path, name: &str) -> String {
    fs::read_to_string(ws.join(name)).expect("read file")
}

fn remove_file(ws: &Path, name: &str) {
    fs::remove_file(ws.join(name)).expect("remove file");
}

fn repo() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::TempDir::new().expect("temp dir");
    let path = dir.path().to_path_buf();
    run_git(dir.path(), &["init", "-q"]);
    // Keep blob content equal to what the tests write, whatever the host's global config is.
    run_git(dir.path(), &["config", "core.autocrlf", "false"]);
    run_git(dir.path(), &["config", "user.email", "ochre@example.com"]);
    run_git(dir.path(), &["config", "user.name", "Ochre Test"]);
    (dir, path)
}

fn commit_all(ws: &Path) {
    run_git(ws, &["add", "-A"]);
    run_git(ws, &["commit", "-q", "-m", "user commit"]);
}

/// Captures under the `t1` thread prefix.
fn snap(ws: &Path, turn: &str) -> Checkpoint {
    capture(ws, &checkpoint_ref("t1", turn)).expect("capture")
}

fn head(ws: &Path) -> String {
    run_git(ws, &["rev-parse", "HEAD"])
}

fn status(ws: &Path) -> String {
    run_git(ws, &["status", "--porcelain"])
}

#[test]
fn capture_diff_restore_round_trip() {
    let (_dir, ws) = repo();
    write_file(&ws, "tracked.txt", "one\n");
    commit_all(&ws);
    let c0 = snap(&ws, "t0");
    let head_before = head(&ws);

    write_file(&ws, "tracked.txt", "two\n");
    write_file(&ws, "extra.txt", "new\n");
    let c1 = snap(&ws, "t1");

    let changes = diff(&ws, &c0, Some(&c1)).expect("diff");
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert_eq!(changes[0].path, "extra.txt");
    assert_eq!(changes[0].status, FileStatus::Added);
    assert_eq!(changes[0].additions, 1);
    assert!(changes[0].patch.contains("+++ b/extra.txt"));
    assert_eq!(changes[1].path, "tracked.txt");
    assert_eq!(changes[1].status, FileStatus::Modified);
    assert!(changes[1].patch.contains("+++ b/tracked.txt"));

    // Restoring the older checkpoint deletes the file it doesn't have.
    restore(&ws, &c0).expect("restore c0");
    assert!(!ws.join("extra.txt").exists());
    assert_eq!(read_file(&ws, "tracked.txt"), "one\n");
    assert_eq!(status(&ws), "", "the repo should be clean after restore");
    assert_eq!(head(&ws), head_before, "HEAD must not move");

    // And forward again.
    restore(&ws, &c1).expect("restore c1");
    assert_eq!(read_file(&ws, "extra.txt"), "new\n");
    assert_eq!(read_file(&ws, "tracked.txt"), "two\n");
}

#[test]
fn capture_respects_gitignore_and_includes_untracked() {
    let (_dir, ws) = repo();
    write_file(&ws, ".gitignore", "secret.txt\n");
    write_file(&ws, "keep.txt", "keep\n");
    commit_all(&ws);
    let c0 = snap(&ws, "t0");

    write_file(&ws, "secret.txt", "ignored\n");
    write_file(&ws, "untracked.txt", "u\n");
    let status_before = status(&ws);
    let c1 = snap(&ws, "t1");

    let changes = diff(&ws, &c0, Some(&c1)).expect("diff");
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(changes[0].path, "untracked.txt");
    assert_eq!(changes[0].status, FileStatus::Added);

    // The capture must not touch the working tree or its status.
    assert_eq!(status(&ws), status_before);
    assert_eq!(read_file(&ws, "secret.txt"), "ignored\n");
}

#[test]
fn restore_brings_back_deleted_files() {
    let (_dir, ws) = repo();
    write_file(&ws, "a.txt", "a\n");
    write_file(&ws, "b.txt", "b\n");
    commit_all(&ws);
    let c0 = snap(&ws, "t0");

    remove_file(&ws, "b.txt");
    let c1 = snap(&ws, "t1");

    let changes = diff(&ws, &c0, Some(&c1)).expect("diff");
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(changes[0].path, "b.txt");
    assert_eq!(changes[0].status, FileStatus::Deleted);
    assert!(changes[0].patch.contains("--- a/b.txt"));

    restore(&ws, &c0).expect("restore");
    assert_eq!(read_file(&ws, "b.txt"), "b\n");
    assert_eq!(status(&ws), "");
}

#[test]
fn rename_is_detected() {
    let (_dir, ws) = repo();
    write_file(&ws, "moved.txt", "line1\nline2\nline3\nline4\nline5\n");
    commit_all(&ws);
    let c0 = snap(&ws, "t0");

    remove_file(&ws, "moved.txt");
    write_file(&ws, "renamed.txt", "line1\nline2\nline3\nline4\nCHANGED\n");
    let c1 = snap(&ws, "t1");

    let changes = diff(&ws, &c0, Some(&c1)).expect("diff");
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(changes[0].status, FileStatus::Renamed);
    assert_eq!(changes[0].path, "renamed.txt");
    assert_eq!(changes[0].previous_path.as_deref(), Some("moved.txt"));
    assert_eq!(changes[0].additions, 1);
    assert_eq!(changes[0].deletions, 1);
}

#[test]
fn non_repository_is_reported() {
    let dir = tempfile::TempDir::new().expect("temp dir");
    let ws = dir.path().to_path_buf();
    assert!(!is_repo(&ws));

    let capture_error = capture(&ws, &checkpoint_ref("t1", "t0")).expect_err("must fail");
    assert!(matches!(capture_error, CheckpointError::NotARepository(_)));

    let from = Checkpoint {
        ref_name: checkpoint_ref("t1", "t0"),
        commit: "0".repeat(40),
        tree: "0".repeat(40),
    };
    let diff_error = diff(&ws, &from, None).expect_err("must fail");
    assert!(matches!(diff_error, CheckpointError::NotARepository(_)));
    let restore_error = restore(&ws, &from).expect_err("must fail");
    assert!(matches!(restore_error, CheckpointError::NotARepository(_)));
}

#[test]
fn empty_repository_without_head_captures() {
    let dir = tempfile::TempDir::new().expect("temp dir");
    run_git(dir.path(), &["init", "-q"]);
    run_git(dir.path(), &["config", "core.autocrlf", "false"]);
    let ws = dir.path().to_path_buf();
    assert!(is_repo(&ws));

    // A repository with no files and no HEAD is a valid capture target.
    let empty = snap(&ws, "t0");
    assert!(
        !try_git(&ws, &["rev-parse", "--verify", "-q", "HEAD"]),
        "HEAD must still be unborn"
    );

    write_file(&ws, "file.txt", "hello\n");
    let c0 = snap(&ws, "t1");

    let changes = diff(&ws, &empty, None).expect("diff");
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(changes[0].path, "file.txt");
    assert_eq!(changes[0].status, FileStatus::Added);

    write_file(&ws, "file2.txt", "two\n");
    let changes = diff(&ws, &c0, None).expect("diff");
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(changes[0].path, "file2.txt");
    assert_eq!(changes[0].status, FileStatus::Added);

    // Restoring the empty checkpoint deletes everything the checkpoint doesn't have.
    restore(&ws, &empty).expect("restore empty");
    assert!(!ws.join("file.txt").exists());
    assert!(!ws.join("file2.txt").exists());

    restore(&ws, &c0).expect("restore");
    assert_eq!(read_file(&ws, "file.txt"), "hello\n");
    assert!(!ws.join("file2.txt").exists());
}

#[test]
fn capture_leaves_head_index_and_status_untouched() {
    let (_dir, ws) = repo();
    write_file(&ws, "tracked.txt", "one\n");
    write_file(&ws, "other.txt", "other\n");
    commit_all(&ws);

    // One staged change, one unstaged change, one untracked file.
    write_file(&ws, "tracked.txt", "staged change\n");
    run_git(&ws, &["add", "tracked.txt"]);
    write_file(&ws, "other.txt", "unstaged change\n");
    write_file(&ws, "untracked.txt", "u\n");

    let head_before = head(&ws);
    let cached_before = run_git(&ws, &["diff", "--cached", "--name-status"]);
    let worktree_before = run_git(&ws, &["diff", "--name-status"]);
    let status_before = status(&ws);
    let stash_before = run_git(&ws, &["stash", "list"]);

    let checkpoint = snap(&ws, "t0");
    run_git(&ws, &["rev-parse", "--verify", "-q", &checkpoint.ref_name]);

    assert_eq!(head(&ws), head_before, "HEAD must not move");
    assert_eq!(
        run_git(&ws, &["diff", "--cached", "--name-status"]),
        cached_before,
        "the user's staged state must not change"
    );
    assert_eq!(run_git(&ws, &["diff", "--name-status"]), worktree_before);
    assert_eq!(status(&ws), status_before, "git status must not change");
    assert_eq!(run_git(&ws, &["stash", "list"]), stash_before);
}

#[test]
fn diff_to_working_tree_reflects_untracked_and_edits() {
    let (_dir, ws) = repo();
    write_file(&ws, "tracked.txt", "one\n");
    commit_all(&ws);
    let c0 = snap(&ws, "t0");

    write_file(&ws, "tracked.txt", "two\n");
    write_file(&ws, "fresh.txt", "f\n");
    let changes = diff(&ws, &c0, None).expect("diff");
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert_eq!(changes[0].path, "fresh.txt");
    assert_eq!(changes[0].status, FileStatus::Added);
    assert_eq!(changes[1].path, "tracked.txt");
    assert_eq!(changes[1].status, FileStatus::Modified);
}

#[test]
fn delete_refs_removes_only_the_prefix() {
    let (_dir, ws) = repo();
    write_file(&ws, "file.txt", "one\n");
    commit_all(&ws);

    let thread_a = checkpoint_ref("thread-a", "t0");
    let thread_b = checkpoint_ref("thread-b", "t0");
    capture(&ws, &thread_a).expect("capture");
    capture(&ws, &thread_b).expect("capture");

    delete_refs(&ws, "refs/ochre/checkpoints/thread-a/").expect("delete");

    assert_eq!(
        run_git(&ws, &["for-each-ref", "refs/ochre/checkpoints/thread-a/"]),
        "",
        "thread-a's refs are gone"
    );
    assert!(
        !run_git(&ws, &["for-each-ref", "refs/ochre/checkpoints/thread-b/"]).is_empty(),
        "thread-b's refs must survive"
    );
    assert!(
        !run_git(&ws, &["for-each-ref", "refs/heads/"]).is_empty(),
        "branches must survive"
    );
}

#[test]
fn restore_with_missing_ref_fails() {
    let (_dir, ws) = repo();
    write_file(&ws, "file.txt", "one\n");
    commit_all(&ws);

    let checkpoint = Checkpoint {
        ref_name: checkpoint_ref("gone", "t9"),
        commit: "0".repeat(40),
        tree: "0".repeat(40),
    };
    let error = restore(&ws, &checkpoint).expect_err("must fail");
    assert!(matches!(error, CheckpointError::RefMissing { .. }));
}

#[test]
fn paths_with_spaces_and_unicode_round_trip() {
    let (_dir, ws) = repo();
    write_file(&ws, "dir with space/файл.txt", "alpha\n");
    write_file(&ws, "日本語 テスト.txt", "beta\n");
    commit_all(&ws);
    let c0 = snap(&ws, "t0");

    write_file(&ws, "dir with space/файл.txt", "ALPHA\n");
    write_file(&ws, "日本語 テスト.txt", "BETA\n");
    let c1 = snap(&ws, "t1");

    let changes = diff(&ws, &c0, Some(&c1)).expect("diff");
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert_eq!(changes[0].path, "dir with space/файл.txt");
    assert_eq!(changes[1].path, "日本語 テスト.txt");
    assert!(
        changes
            .iter()
            .all(|change| change.status == FileStatus::Modified)
    );

    restore(&ws, &c0).expect("restore");
    assert_eq!(read_file(&ws, "dir with space/файл.txt"), "alpha\n");
    assert_eq!(read_file(&ws, "日本語 テスト.txt"), "beta\n");
    assert_eq!(status(&ws), "");
}

#[test]
fn uncommitted_embedded_repo_is_left_out() {
    let (_dir, ws) = repo();
    write_file(&ws, "base.txt", "base\n");
    commit_all(&ws);
    let c0 = snap(&ws, "t0");

    // An embedded repository with no commits cannot be staged; capture must work around it.
    let subrepo = ws.join("subrepo");
    fs::create_dir_all(&subrepo).expect("mkdir");
    run_git(&subrepo, &["init", "-q"]);
    write_file(&ws, "subrepo/inner.txt", "inner\n");
    write_file(&ws, "extra.txt", "extra\n");

    let c1 = snap(&ws, "t1");
    let changes = diff(&ws, &c0, Some(&c1)).expect("diff");
    assert!(
        changes
            .iter()
            .all(|change| !change.path.starts_with("subrepo")),
        "{changes:?}"
    );
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(changes[0].path, "extra.txt");
}

#[test]
fn invalid_ref_names_are_rejected() {
    let (_dir, ws) = repo();
    for name in [
        "notrefs/x",
        "refs/ochre/x/../y",
        "refs/ochre//y",
        "refs/ochre/x.lock",
    ] {
        let error = capture(&ws, name).expect_err("must fail");
        assert!(
            matches!(error, CheckpointError::InvalidRefName { .. }),
            "{name}"
        );
    }
}

#[test]
fn nested_workspace_captures_its_subtree() {
    let (_dir, ws) = repo();
    write_file(&ws, "root.txt", "root\n");
    commit_all(&ws);
    write_file(&ws, "sub/sub.txt", "sub\n");

    let sub = ws.join("sub");
    let c0 = capture(&sub, &checkpoint_ref("t1", "t0")).expect("capture");

    // The tree holds repository-relative paths, and the user's worktree is untouched.
    let contents = run_git(&ws, &["ls-tree", "-r", "--name-only", &c0.commit]);
    assert!(contents.contains("root.txt"), "{contents}");
    assert!(contents.contains("sub/sub.txt"), "{contents}");
    assert!(try_git(&ws, &["diff", "--quiet"]));

    write_file(&ws, "sub/sub.txt", "edited\n");
    let changes = diff(&sub, &c0, None).expect("diff");
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!(changes[0].path, "sub/sub.txt");
}

/// Whether the volume the tests run on folds case, like Windows and macOS do by default.
fn folds_case(ws: &Path) -> bool {
    write_file(ws, "CaseProbe", "");
    let folds = ws.join("caseprobe").exists();
    remove_file(ws, "CaseProbe");
    folds
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read dir")
        .map(|e| {
            e.expect("entry")
                .file_name()
                .into_string()
                .expect("utf-8 name")
        })
        .filter(|n| n != ".git")
        .collect();
    names.sort();
    names
}

#[test]
fn restore_keeps_files_renamed_only_in_case() {
    let (_dir, ws) = repo();
    write_file(&ws, "File.txt", "one\n");
    write_file(&ws, "Components/a.txt", "a\n");
    write_file(&ws, "keep.txt", "k\n");
    commit_all(&ws);
    let before = snap(&ws, "t0");

    run_git(&ws, &["mv", "File.txt", "file.txt"]);
    run_git(&ws, &["mv", "Components", "tmp"]);
    run_git(&ws, &["mv", "tmp", "components"]);
    write_file(&ws, "file.txt", "two\n");
    restore(&ws, &before).expect("restore");

    assert_eq!(read_file(&ws, "File.txt"), "one\n");
    assert_eq!(read_file(&ws, "Components/a.txt"), "a\n");
    assert_eq!(read_file(&ws, "keep.txt"), "k\n");
    assert!(names_in(&ws).contains(&"File.txt".to_owned()));
}

#[test]
fn restore_keeps_an_untracked_folder_renamed_only_in_case() {
    let (_dir, ws) = repo();
    write_file(&ws, "tracked.txt", "t\n");
    commit_all(&ws);
    write_file(&ws, "Notes/a.txt", "a\n");
    let before = snap(&ws, "t0");

    fs::rename(ws.join("Notes"), ws.join("n2")).expect("rename");
    fs::rename(ws.join("n2"), ws.join("notes")).expect("rename");
    restore(&ws, &before).expect("restore");
    assert_eq!(read_file(&ws, "Notes/a.txt"), "a\n");
}

#[test]
fn restore_still_deletes_a_new_name_that_only_differs_in_case_where_both_can_exist() {
    let (_dir, ws) = repo();
    if folds_case(&ws) {
        return;
    }
    write_file(&ws, "File.txt", "one\n");
    commit_all(&ws);
    let before = snap(&ws, "t0");
    write_file(&ws, "file.txt", "two\n");
    restore(&ws, &before).expect("restore");
    assert_eq!(names_in(&ws), ["File.txt"]);
}

#[test]
fn restore_keeps_ignored_files_added_by_force_before_the_checkpoint() {
    let (_dir, ws) = repo();
    write_file(&ws, ".gitignore", "*.env\nbuild/\n");
    commit_all(&ws);
    write_file(&ws, "a.env", "staged\n");
    write_file(&ws, "build/out é.txt", "out\n");
    write_file(&ws, "plain.env", "never added\n");
    run_git(&ws, &["add", "-f", "a.env", "build/out é.txt"]);
    write_file(&ws, "a.env", "edited since\n");
    let index_before = run_git(&ws, &["ls-files", "-s"]);
    let before = snap(&ws, "t0");
    assert_eq!(run_git(&ws, &["ls-files", "-s"]), index_before);

    assert_eq!(diff(&ws, &before, None).expect("diff"), vec![]);
    write_file(&ws, "a.env", "the agent's\n");
    let changes = diff(&ws, &before, None).expect("diff");
    assert_eq!(changes.len(), 1, "{changes:?}");
    restore(&ws, &before).expect("restore");

    assert_eq!(read_file(&ws, "a.env"), "edited since\n");
    assert_eq!(read_file(&ws, "build/out é.txt"), "out\n");
    assert_eq!(read_file(&ws, "plain.env"), "never added\n");
}

#[test]
fn a_force_added_file_renamed_only_in_case_is_captured_once() {
    let (_dir, ws) = repo();
    write_file(&ws, ".gitignore", "*.env\n");
    write_file(&ws, "Local.env", "one\n");
    run_git(&ws, &["add", "-f", "Local.env", ".gitignore"]);
    run_git(&ws, &["commit", "-q", "-m", "c"]);
    run_git(&ws, &["mv", "Local.env", "local.env"]);
    let before = snap(&ws, "t0");
    let captured = run_git(&ws, &["ls-tree", "-r", "--name-only", &before.commit]);
    assert_eq!(captured, ".gitignore\nlocal.env\n");
    write_file(&ws, "local.env", "two\n");
    restore(&ws, &before).expect("restore");
    assert_eq!(read_file(&ws, "local.env"), "one\n");
}

#[test]
fn restore_in_a_subfolder_keeps_untracked_files_of_the_checkpoint() {
    let (_dir, top) = repo();
    write_file(&top, "outside.txt", "o\n");
    write_file(&top, "scratch/tracked.txt", "t\n");
    commit_all(&top);
    let ws = top.join("scratch");
    write_file(&ws, "notes/mine.txt", "mine\n");
    let before = snap(&ws, "t0");

    write_file(&ws, "tracked.txt", "changed\n");
    write_file(&ws, "new.txt", "the agent's\n");
    write_file(&top, "outside-new.txt", "not this workspace's\n");
    restore(&ws, &before).expect("restore");

    assert_eq!(read_file(&ws, "notes/mine.txt"), "mine\n");
    assert_eq!(read_file(&ws, "tracked.txt"), "t\n");
    assert!(!ws.join("new.txt").exists());
    assert!(top.join("outside-new.txt").exists());
}

/// A folder outside the workspace, linked into it with a junction, which Git walks through.
#[cfg(windows)]
fn junction(link: &Path, target: &Path) {
    let made = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([link, target].map(|p| p.to_string_lossy().replace('/', "\\")))
        .output()
        .expect("cmd runs");
    assert!(made.status.success(), "{made:?}");
}

#[cfg(windows)]
#[test]
fn reverting_never_deletes_through_a_junction() {
    let (_dir, ws) = repo();
    let outside = tempfile::TempDir::new().expect("temp dir");
    let out = outside.path();
    write_file(out, "keep.txt", "keep\n");
    write_file(out, "sub/deep.txt", "deep\n");
    write_file(&ws, "a.txt", "one\n");
    commit_all(&ws);
    let before = snap(&ws, "0");
    for staged in [false, true] {
        junction(&ws.join("link"), out);
        write_file(&ws, "nested/new.txt", "new\n");
        junction(&ws.join("nested/link"), out);
        write_file(&ws, "a.txt", "two\n");
        if staged {
            run_git(&ws, &["add", "-A"]);
        }
        restore(&ws, &before).expect("restore");
        assert_eq!(read_file(out, "keep.txt"), "keep\n");
        assert_eq!(read_file(out, "sub/deep.txt"), "deep\n");
        assert_eq!(read_file(&ws, "a.txt"), "one\n");
        assert!(ws.join("link").symlink_metadata().is_err());
        assert!(ws.join("nested").symlink_metadata().is_err());
    }
}

/// What a link from before the turn leads to is not the thread's own.
#[cfg(windows)]
#[test]
fn a_junction_from_before_the_turn_stays_with_what_is_behind_it() {
    let (_dir, ws) = repo();
    let outside = tempfile::TempDir::new().expect("temp dir");
    let out = outside.path();
    write_file(out, "keep.txt", "keep\n");
    write_file(&ws, "a.txt", "one\n");
    commit_all(&ws);
    junction(&ws.join("link"), out);
    let before = snap(&ws, "0");
    write_file(out, "keep.txt", "changed elsewhere\n");
    write_file(out, "added.txt", "added elsewhere\n");
    write_file(&ws, "a.txt", "two\n");
    write_file(&ws, "b.txt", "two\n");
    run_git(&ws, &["add", "-A"]);
    restore(&ws, &before).expect("restore");
    assert_eq!(read_file(&ws, "a.txt"), "one\n");
    assert!(!ws.join("b.txt").exists());
    assert_eq!(read_file(out, "keep.txt"), "changed elsewhere\n");
    assert_eq!(read_file(out, "added.txt"), "added elsewhere\n");
}

/// The agent moved a folder away and linked it back.
#[cfg(windows)]
#[test]
fn a_folder_the_turn_replaced_with_a_junction_comes_back() {
    let (_dir, ws) = repo();
    let outside = tempfile::TempDir::new().expect("temp dir");
    write_file(&ws, "data/x.txt", "one\n");
    commit_all(&ws);
    let before = snap(&ws, "0");
    // A link's age is compared in whole seconds.
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let moved = outside.path().join("data");
    fs::create_dir_all(&moved).expect("ok");
    fs::copy(ws.join("data/x.txt"), moved.join("x.txt")).expect("ok");
    fs::remove_dir_all(ws.join("data")).expect("ok");
    fs::create_dir(ws.join("data")).expect("ok");
    fs::remove_dir(ws.join("data")).expect("ok");
    junction(&ws.join("linked"), &moved);
    fs::rename(ws.join("linked"), ws.join("data")).expect("ok");
    write_file(&moved, "x.txt", "two\n");
    restore(&ws, &before).expect("restore");
    assert_eq!(read_file(&ws, "data/x.txt"), "one\n");
    assert!(!ws.join("data").is_symlink());
    assert_eq!(read_file(&moved, "x.txt"), "two\n");
}

/// Git refuses to stage a file outside a sparse checkout's cone, which failed every checkpoint.
#[test]
fn a_file_outside_the_sparse_cone_is_captured_and_nothing_reads_as_deleted() {
    let (_dir, ws) = repo();
    write_file(&ws, "in/a.txt", "one\n");
    write_file(&ws, "out/b.txt", "one\n");
    commit_all(&ws);
    run_git(&ws, &["sparse-checkout", "init", "--cone"]);
    run_git(&ws, &["sparse-checkout", "set", "in"]);
    write_file(&ws, "out/loose.txt", "loose\n");
    let before = snap(&ws, "0");
    write_file(&ws, "in/a.txt", "two\n");
    write_file(&ws, "out/later.txt", "later\n");
    let changed = diff(&ws, &before, None).expect("diff");
    let seen: Vec<_> = changed.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(seen, ["in/a.txt", "out/later.txt"]);
    restore(&ws, &before).expect("restore");
    assert_eq!(read_file(&ws, "in/a.txt"), "one\n");
    assert_eq!(read_file(&ws, "out/loose.txt"), "loose\n");
    assert!(!ws.join("out/later.txt").exists());
}

/// The tree of the repository names only a submodule's commit, so a turn's edits inside one need a
/// checkpoint of their own to be reverted (T3 #30829).
#[test]
fn restore_reverts_edits_inside_a_submodule() {
    let (_inner_dir, inner) = repo();
    write_file(&inner, "lib.txt", "one\n");
    commit_all(&inner);
    let (_dir, ws) = repo();
    write_file(&ws, "a.txt", "a\n");
    let url = inner.to_string_lossy().into_owned();
    run_git(
        &ws,
        &[
            "-c",
            "protocol.file.allow=always",
            // Set before the checkout: git may trust a file it wrote moments ago with other line ends.
            "-c",
            "core.autocrlf=false",
            "submodule",
            "add",
            "-q",
            &url,
            "lib",
        ],
    );
    commit_all(&ws);
    run_git(&ws.join("lib"), &["config", "core.autocrlf", "false"]);
    let committed = read_file(&ws, "lib/lib.txt");
    write_file(&ws, "lib/mine.txt", "mine\n");
    let before = snap(&ws, "t1");
    write_file(&ws, "lib/lib.txt", "turn\n");
    write_file(&ws, "lib/new.txt", "turn\n");
    remove_file(&ws, "lib/mine.txt");
    restore(&ws, &before).expect("restore");
    assert_eq!(read_file(&ws, "lib/lib.txt"), committed);
    assert_eq!(read_file(&ws, "lib/mine.txt"), "mine\n");
    assert!(!ws.join("lib/new.txt").exists());

    // One that was not captured is left alone, not put back to its commit.
    delete_refs(&ws.join("lib"), "refs/ochre/checkpoints").expect("delete");
    write_file(&ws, "lib/lib.txt", "kept\n");
    restore(&ws, &before).expect("restore");
    assert_eq!(read_file(&ws, "lib/lib.txt"), "kept\n");

    snap(&ws, "t2");
    delete_refs(&ws, "refs/ochre/checkpoints").expect("delete");
    let left = run_git(&ws.join("lib"), &["for-each-ref", "refs/ochre"]);
    assert_eq!(left, "");
}

/// Linux allows any bytes in a name, and names that differ only in case.
#[cfg(target_os = "linux")]
#[test]
fn names_that_are_not_text_and_names_apart_by_case_restore() {
    use std::os::unix::ffi::OsStrExt as _;
    let (_dir, ws) = repo();
    let named = |bytes: &[u8]| ws.join(std::ffi::OsStr::from_bytes(bytes));
    std::fs::write(named(b"old\xff"), "old").expect("works");
    write_file(&ws, "Readme", "upper");
    write_file(&ws, "readme", "lower");
    let before = snap(&ws, "names");
    std::fs::write(named(b"old\xff"), "changed").expect("works");
    std::fs::write(named(b"new\xfe"), "new").expect("works");
    std::fs::create_dir(named(b"dir\xfd")).expect("works");
    std::fs::write(named(b"dir\xfd/x"), "new").expect("works");
    remove_file(&ws, "readme");
    write_file(&ws, "Readme", "changed");
    write_file(&ws, "README", "new");
    restore(&ws, &before).expect("works");
    assert_eq!(std::fs::read(named(b"old\xff")).expect("works"), b"old");
    assert!(!named(b"new\xfe").exists() && !named(b"dir\xfd").exists());
    assert_eq!(read_file(&ws, "Readme"), "upper");
    assert_eq!(read_file(&ws, "readme"), "lower");
    assert!(!ws.join("README").exists());
}
