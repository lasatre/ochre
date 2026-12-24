//! Integration tests for thread worktrees: real temp repositories, real `git`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ochre_git::{
    CheckpointError, FileStatus, WorktreeError, capture, check_base, checkpoint_ref, create_ref,
    create_worktree, default_base, diff, fetch_worktree_base, generated_branch_name,
    is_temporary_branch, list_refs, list_worktrees, remove_worktree, rename_branch,
    rename_branch_from, restore, sanitize_branch_fragment, switch_ref,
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

fn write_file(ws: &Path, name: &str, content: &str) {
    let path = ws.join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(path, content).expect("write file");
}

fn repo() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::TempDir::new().expect("temp dir");
    let path = dir.path().to_path_buf();
    run_git(dir.path(), &["init", "-q", "-b", "main"]);
    run_git(dir.path(), &["config", "core.autocrlf", "false"]);
    run_git(dir.path(), &["config", "user.email", "ochre@example.com"]);
    run_git(dir.path(), &["config", "user.name", "Ochre Test"]);
    (dir, path)
}

fn commit_all(ws: &Path) {
    run_git(ws, &["add", "-A"]);
    run_git(ws, &["commit", "-q", "-m", "user commit"]);
}

fn branches(ws: &Path) -> Vec<String> {
    run_git(
        ws,
        &["for-each-ref", "--format=%(refname:strip=2)", "refs/heads/"],
    )
    .lines()
    .filter(|name| !name.is_empty())
    .map(str::to_owned)
    .collect()
}

fn same_path(left: &Path, right: &Path) -> bool {
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(a), Ok(b)) => a == b,
        _ => left == right,
    }
}

#[test]
fn create_from_current_branch_and_default_base() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);

    assert_eq!(default_base(&ws).expect("default base"), "main");

    let worktrees_dir = dir.path().join("worktrees");
    let worktree =
        create_worktree(&ws, &worktrees_dir, "main", None).expect("create from current branch");
    assert_eq!(worktree.base_ref, "main");
    assert!(is_temporary_branch(&worktree.branch), "{}", worktree.branch);
    assert!(worktree.branch.starts_with("ochre/"), "{}", worktree.branch);
    assert!(
        worktree.path.starts_with(&worktrees_dir),
        "{:?}",
        worktree.path
    );
    // The worktree folder sits under the repository's own name, like T3's layout.
    assert_eq!(
        worktree.path.parent().and_then(Path::file_name),
        ws.file_name(),
        "{:?}",
        worktree.path
    );
    assert!(worktree.path.join("hello.txt").exists());
    assert_eq!(
        run_git(&worktree.path, &["rev-parse", "HEAD"]).trim(),
        head_sha(&ws),
        "the worktree starts at the base's tip"
    );
    assert_eq!(
        run_git(&worktree.path, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        worktree.branch
    );
}

fn head_sha(ws: &Path) -> String {
    run_git(ws, &["rev-parse", "HEAD"]).trim().to_owned()
}

#[test]
fn create_from_explicit_branch() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    run_git(&ws, &["branch", "feature/x"]);

    let worktree = create_worktree(
        &ws,
        &dir.path().join("worktrees"),
        "feature/x",
        Some("work/from-feature"),
    )
    .expect("create from explicit branch");
    assert_eq!(worktree.branch, "work/from-feature");
    assert_eq!(worktree.base_ref, "feature/x");
    assert!(worktree.path.join("hello.txt").exists());
    assert!(branches(&ws).contains(&"work/from-feature".to_owned()));
}

#[test]
fn create_in_repo_without_commits_fails_clearly() {
    let (dir, ws) = repo();

    // T3 also lets an empty repository pass early validation; creation reports the failure.
    check_base(&ws, "main").expect("empty repo accepts any base");

    let error = create_worktree(&ws, &dir.path().join("worktrees"), "main", None)
        .expect_err("must fail without commits");
    assert!(matches!(error, WorktreeError::NoCommits { .. }), "{error}");
}

#[test]
fn temporary_name_is_generated_and_promoted() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);

    let worktree = create_worktree(&ws, &dir.path().join("worktrees"), "main", None)
        .expect("create with temporary branch");
    assert!(is_temporary_branch(&worktree.branch));
    let temporary = worktree.branch.clone();

    let renamed = rename_branch(&worktree.path, "feature/promoted").expect("rename");
    assert_eq!(renamed, "feature/promoted");
    assert_eq!(
        run_git(&worktree.path, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "feature/promoted"
    );
    assert!(!branches(&ws).contains(&temporary), "the old name is gone");
    assert!(branches(&ws).contains(&"feature/promoted".to_owned()));
}

#[test]
fn rename_flattens_when_blocked_and_suffixes_when_taken() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    // `feature` exists, so `feature/promoted` would nest under it and Git cannot create that ref.
    run_git(&ws, &["branch", "feature"]);

    let first = create_worktree(&ws, &dir.path().join("worktrees"), "main", None).expect("create");
    let renamed = rename_branch(&first.path, "feature/promoted").expect("rename flattens");
    assert_eq!(renamed, "feature-promoted");

    // The flattened name is now taken, so the second rename takes the first free suffix.
    let second = create_worktree(&ws, &dir.path().join("worktrees"), "main", None).expect("create");
    let renamed = rename_branch(&second.path, "feature/promoted").expect("rename suffixes");
    assert_eq!(renamed, "feature-promoted-1");
}

#[test]
fn rename_exhausts_suffixes() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    let mut taken: Vec<String> = vec!["taken".to_owned()];
    taken.extend((1..=100).map(|suffix| format!("taken-{suffix}")));
    for name in &taken {
        run_git(&ws, &["branch", name]);
    }

    let worktree =
        create_worktree(&ws, &dir.path().join("worktrees"), "main", None).expect("create");
    let error = rename_branch(&worktree.path, "taken").expect_err("no name left");
    assert!(
        matches!(error, WorktreeError::BranchNameUnavailable { .. }),
        "{error}"
    );
}

#[test]
fn rename_refuses_detached_head_and_option_like_names() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    let worktree =
        create_worktree(&ws, &dir.path().join("worktrees"), "main", None).expect("create");

    let error = rename_branch(&worktree.path, "-bad").expect_err("option-like name");
    assert!(matches!(error, WorktreeError::InvalidRef { .. }), "{error}");

    run_git(&worktree.path, &["checkout", "-q", "--detach"]);
    let error = rename_branch(&worktree.path, "feature/x").expect_err("detached HEAD");
    assert!(
        matches!(error, WorktreeError::DetachedHead { .. }),
        "{error}"
    );
}

#[test]
fn rename_to_same_name_is_a_no_op() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    let worktree =
        create_worktree(&ws, &dir.path().join("worktrees"), "main", None).expect("create");

    assert_eq!(
        rename_branch(&worktree.path, &worktree.branch).expect("no-op"),
        worktree.branch
    );
}

#[test]
fn two_worktrees_from_the_same_base() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    let worktrees_dir = dir.path().join("worktrees");

    let first = create_worktree(&ws, &worktrees_dir, "main", None).expect("create first");
    let second = create_worktree(&ws, &worktrees_dir, "main", None).expect("create second");

    assert_ne!(first.path, second.path, "paths are unique");
    assert_ne!(first.branch, second.branch, "branches are unique");
    assert!(first.path.join("hello.txt").exists());
    assert!(second.path.join("hello.txt").exists());

    let listed = list_worktrees(&ws).expect("list");
    assert_eq!(listed.len(), 3, "{listed:?}");
    assert!(
        listed
            .iter()
            .any(|entry| same_path(&entry.path, &first.path))
    );
    assert!(
        listed
            .iter()
            .any(|entry| same_path(&entry.path, &second.path))
    );
}

#[test]
fn removal_refuses_changes_then_forces() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    let worktree =
        create_worktree(&ws, &dir.path().join("worktrees"), "main", None).expect("create");
    write_file(&worktree.path, "dirty.txt", "uncommitted\n");

    let error = remove_worktree(&ws, &worktree.path, false, false).expect_err("dirty removal");
    assert!(
        matches!(error, WorktreeError::WorktreeDirty { .. }),
        "{error}"
    );
    assert!(worktree.path.exists(), "the worktree is kept");
    assert!(list_worktrees(&ws).expect("list").len() >= 2);

    remove_worktree(&ws, &worktree.path, true, true).expect("forced removal");
    assert!(!worktree.path.exists());
    assert!(
        !branches(&ws).contains(&worktree.branch),
        "temporary branch deleted"
    );

    // Outside Git can remove worktrees; removing one that is already gone is a no-op.
    remove_worktree(&ws, &worktree.path, false, false).expect("already gone is a no-op");
}

#[test]
fn removal_without_force_allows_a_clean_worktree_and_keeps_permanent_branches() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    let worktree = create_worktree(
        &ws,
        &dir.path().join("worktrees"),
        "main",
        Some("work/keep"),
    )
    .expect("create");

    remove_worktree(&ws, &worktree.path, true, false).expect("clean removal without force");
    assert!(!worktree.path.exists());
    assert!(
        branches(&ws).contains(&"work/keep".to_owned()),
        "a named branch survives removal even when branch deletion is requested"
    );
}

#[test]
fn list_parses_paths_with_spaces_and_lock_state() {
    let dir = tempfile::TempDir::new().expect("temp dir");
    let ws = dir.path().join("my repo");
    fs::create_dir_all(&ws).expect("mkdir");
    run_git(&ws, &["init", "-q", "-b", "main"]);
    run_git(&ws, &["config", "core.autocrlf", "false"]);
    run_git(&ws, &["config", "user.email", "ochre@example.com"]);
    run_git(&ws, &["config", "user.name", "Ochre Test"]);
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);

    let worktrees_dir = dir.path().join("work trees");
    let worktree =
        create_worktree(&ws, &worktrees_dir, "main", Some("work/deep/name")).expect("create");

    let listed = list_worktrees(&ws).expect("list");
    assert_eq!(listed.len(), 2, "{listed:?}");
    let main = listed
        .iter()
        .find(|entry| entry.branch.as_deref() == Some("main"))
        .expect("main checkout listed");
    assert!(same_path(&main.path, &ws), "{:?} vs {:?}", main.path, ws);
    assert_eq!(main.head.as_deref(), Some(head_sha(&ws).as_str()));
    assert!(!main.bare && !main.locked && !main.prunable && !main.detached);

    let linked = listed
        .iter()
        .find(|entry| entry.branch.as_deref() == Some("work/deep/name"))
        .expect("linked worktree listed");
    assert!(same_path(&linked.path, &worktree.path), "{:?}", linked.path);
    assert!(!linked.locked);

    run_git(
        &ws,
        &["worktree", "lock", "--", &worktree.path.to_string_lossy()],
    );
    let locked = list_worktrees(&ws)
        .expect("list")
        .into_iter()
        .find(|entry| same_path(&entry.path, &worktree.path))
        .expect("locked entry");
    assert!(locked.locked);
}

#[test]
fn branch_conflicts_are_refused_before_git() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    run_git(&ws, &["branch", "feature"]);
    run_git(&ws, &["branch", "nested/child"]);

    // Git cannot create a ref whose path is a parent or child of an existing ref.
    let error = create_worktree(
        &ws,
        &dir.path().join("worktrees"),
        "main",
        Some("feature/x"),
    )
    .expect_err("child conflict");
    assert!(
        matches!(
            error,
            WorktreeError::BranchRefConflict {
                ref conflicting_branch,
                ..
            } if conflicting_branch == "feature"
        ),
        "{error}"
    );

    let error = create_worktree(&ws, &dir.path().join("worktrees"), "main", Some("nested"))
        .expect_err("parent conflict");
    assert!(
        matches!(
            error,
            WorktreeError::BranchRefConflict {
                ref conflicting_branch,
                ..
            } if conflicting_branch == "nested/child"
        ),
        "{error}"
    );

    let error = create_worktree(&ws, &dir.path().join("worktrees"), "main", Some("main"))
        .expect_err("existing branch");
    assert!(
        matches!(error, WorktreeError::BranchExists { .. }),
        "{error}"
    );
}

#[test]
fn temporary_name_flattens_when_ochre_is_a_branch() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    run_git(&ws, &["branch", "ochre"]);

    let worktree =
        create_worktree(&ws, &dir.path().join("worktrees"), "main", None).expect("create");
    assert!(
        worktree.branch.starts_with("ochre-"),
        "flattened away from refs/heads/ochre: {}",
        worktree.branch
    );
    assert!(is_temporary_branch(&worktree.branch));
    assert!(worktree.path.join("hello.txt").exists());
}

#[test]
fn explicit_temporary_name_is_flattened_not_refused() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    run_git(&ws, &["branch", "ochre"]);

    let worktree = create_worktree(
        &ws,
        &dir.path().join("worktrees"),
        "main",
        Some("ochre/abcdef12"),
    )
    .expect("explicit temporary name flattens instead of colliding");
    assert_eq!(worktree.branch, "ochre-abcdef12");
}

#[test]
fn check_base_reports_missing_refs_and_special_bases() {
    let (_dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);

    check_base(&ws, "main").expect("a branch resolves");

    let error = check_base(&ws, "no-such-branch").expect_err("missing base");
    assert!(
        matches!(error, WorktreeError::BaseRefDoesNotResolve { .. }),
        "{error}"
    );

    // `:/text` is a commit search, which cannot be asked for a commit type.
    check_base(&ws, ":/user commit").expect("commit searches are never probed");

    // A base equal to `-` reads as the previous checkout.
    let error = check_base(&ws, "-").expect_err("no previous checkout yet");
    assert!(
        matches!(error, WorktreeError::BaseRefDoesNotResolve { .. }),
        "{error}"
    );
    run_git(&ws, &["checkout", "-q", "-b", "other"]);
    check_base(&ws, "-").expect("the previous checkout resolves");

    let error = check_base(&ws, "-x").expect_err("option-like base");
    assert!(matches!(error, WorktreeError::InvalidRef { .. }), "{error}");

    let plain = tempfile::TempDir::new().expect("temp dir");
    let error = check_base(plain.path(), "main").expect_err("not a repository");
    assert!(
        matches!(
            error,
            WorktreeError::Git(CheckpointError::NotARepository(_))
        ),
        "{error}"
    );
}

#[test]
fn create_refuses_option_like_names_and_missing_bases() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);

    let error = create_worktree(&ws, &dir.path().join("worktrees"), "-x", None)
        .expect_err("option-like base");
    assert!(matches!(error, WorktreeError::InvalidRef { .. }), "{error}");

    let error = create_worktree(&ws, &dir.path().join("worktrees"), "main", Some("-bad"))
        .expect_err("option-like branch");
    assert!(matches!(error, WorktreeError::InvalidRef { .. }), "{error}");

    let error = create_worktree(&ws, &dir.path().join("worktrees"), "no-such-branch", None)
        .expect_err("missing base");
    assert!(
        matches!(error, WorktreeError::BaseRefDoesNotResolve { .. }),
        "{error}"
    );

    // A filesystem root is refused the way T3 refuses drive roots.
    let root = if cfg!(windows) {
        PathBuf::from("C:\\")
    } else {
        PathBuf::from("/")
    };
    let error = create_worktree(&ws, &root, "main", None).expect_err("root worktree dir");
    assert!(
        matches!(error, WorktreeError::InvalidWorktreesDir { .. }),
        "{error}"
    );
}

#[test]
fn create_from_previous_checkout_dash() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    let main_tip = head_sha(&ws);
    run_git(&ws, &["checkout", "-q", "-b", "topic"]);

    // `git worktree add` reads `-` as the previous checkout, so `@{-1}` is main.
    let worktree = create_worktree(&ws, &dir.path().join("worktrees"), "-", None)
        .expect("create from previous checkout");
    assert_eq!(worktree.base_ref, "-");
    assert_eq!(
        run_git(&worktree.path, &["rev-parse", "HEAD"]).trim(),
        main_tip
    );
}

#[test]
fn default_base_follows_the_current_branch_then_the_remote_default() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    assert_eq!(default_base(&ws).expect("default base"), "main");

    run_git(&ws, &["checkout", "-q", "-b", "topic"]);
    assert_eq!(default_base(&ws).expect("default base"), "topic");

    // A remote's default branch takes over once HEAD is detached and the local branch is gone.
    let origin = dir.path().join("origin.git");
    run_git(
        dir.path(),
        &[
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            &origin.to_string_lossy(),
        ],
    );
    run_git(&ws, &["remote", "add", "origin", &origin.to_string_lossy()]);
    run_git(&ws, &["push", "-q", "origin", "main"]);
    run_git(&ws, &["remote", "set-head", "origin", "main"]);
    run_git(&ws, &["checkout", "-q", "--detach"]);
    run_git(&ws, &["branch", "-D", "main"]);
    run_git(&ws, &["branch", "-D", "topic"]);

    assert_eq!(default_base(&ws).expect("default base"), "origin/main");

    // git worktree add accepts a remote-tracking branch as the base.
    let worktree = create_worktree(&ws, &dir.path().join("worktrees"), "origin/main", None)
        .expect("create from remote-tracking base");
    assert_eq!(worktree.base_ref, "origin/main");
    assert!(worktree.path.join("hello.txt").exists());
}

#[test]
fn create_from_an_untracked_subfolder_is_refused() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    // `sub` was never committed, so it only sits inside the repository.
    let sub = ws.join("sub");
    fs::create_dir_all(&sub).expect("mkdir");
    write_file(&sub, "inner.txt", "inner\n");

    let error = create_worktree(&sub, &dir.path().join("worktrees"), "main", None)
        .expect_err("untracked subfolder");
    assert!(
        matches!(error, WorktreeError::UntrackedSubfolder { .. }),
        "{error}"
    );
}

#[test]
fn checkpoints_work_inside_a_worktree() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    let worktree =
        create_worktree(&ws, &dir.path().join("worktrees"), "main", None).expect("create");
    let head_before = head_sha(&ws);

    let c0 = capture(&worktree.path, &checkpoint_ref("t1", "t0")).expect("capture in worktree");
    write_file(&worktree.path, "hello.txt", "two\n");
    write_file(&worktree.path, "fresh.txt", "new\n");
    let c1 = capture(&worktree.path, &checkpoint_ref("t1", "t1")).expect("capture again");

    let changes = diff(&worktree.path, &c0, Some(&c1)).expect("diff in worktree");
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert_eq!(changes[0].path, "fresh.txt");
    assert_eq!(changes[0].status, FileStatus::Added);
    assert_eq!(changes[1].path, "hello.txt");
    assert_eq!(changes[1].status, FileStatus::Modified);

    restore(&worktree.path, &c0).expect("restore in worktree");
    assert_eq!(
        fs::read_to_string(worktree.path.join("hello.txt")).expect("read"),
        "one\n"
    );
    assert!(!worktree.path.join("fresh.txt").exists());
    assert_eq!(run_git(&worktree.path, &["status", "--porcelain"]), "");

    // The captures never touched the main checkout.
    assert_eq!(head_sha(&ws), head_before);
}

#[test]
fn temporary_branch_name_helpers_match_t3_shapes() {
    use ochre_git::{build_temporary_branch_name, flatten_temporary_branch_name};

    let built = build_temporary_branch_name(|_| "ABCDEF1234567890".to_owned());
    assert_eq!(built, "ochre/abcdef12");

    assert!(is_temporary_branch("ochre/abcdef12"));
    assert!(is_temporary_branch("OCHRE-ABCDEF12 "));
    assert!(is_temporary_branch(
        "ochre/abcdef12-4a1b-4c2d-89ab-0123456789ab"
    ));
    assert!(!is_temporary_branch("ochre"));
    assert!(!is_temporary_branch("ochre/abcdef1"));
    assert!(!is_temporary_branch("ochre/abcdef123"));
    assert!(!is_temporary_branch(
        "ochre/abcdef12-1a1b-1c1d-11ab-0123456789ab"
    ));
    assert!(!is_temporary_branch("other/abcdef12"));

    assert_eq!(
        flatten_temporary_branch_name("ochre/AbcDef12"),
        "ochre-abcdef12"
    );
    assert_eq!(
        flatten_temporary_branch_name(" ochre-abcdef12 "),
        "ochre-abcdef12"
    );
}

#[test]
fn refs_carry_t3s_badges_and_switch_and_create_like_its_picker() {
    let (_upstream_dir, upstream) = repo();
    write_file(&upstream, "a.txt", "a");
    commit_all(&upstream);
    run_git(&upstream, &["branch", "feature"]);
    let (_clone_dir, ws) = repo();
    fs::remove_dir_all(ws.join(".git")).expect("reset clone dir");
    run_git(
        &ws,
        &["clone", "-q", upstream.to_str().expect("utf-8 path"), "."],
    );
    let (_wt_dir, wt_root) = repo();
    let other = wt_root.join("other");
    run_git(
        &ws,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            other.to_str().expect("utf-8"),
        ],
    );

    let refs = list_refs(&ws).expect("list refs");
    let find = |name: &str| refs.iter().find(|r| r.name == name).cloned();
    let main = find("main").expect("main");
    assert!(main.current && main.default && !main.remote);
    assert_eq!(refs[0].name, "main", "current branch first");
    assert!(
        find("origin/main").is_none(),
        "hidden behind the local main"
    );
    assert!(find("origin/feature").is_some_and(|r| r.remote && !r.default));
    assert!(refs.iter().all(|r| !r.name.ends_with("/HEAD")));
    assert!(find("side").is_some_and(|r| r.worktree_path.is_some()));
    assert!(
        main.worktree_path.is_none(),
        "this folder is not another worktree"
    );

    assert_eq!(
        switch_ref(&ws, "origin/feature").expect("switch"),
        "feature"
    );
    assert!(
        list_refs(&ws)
            .expect("refs")
            .iter()
            .any(|r| r.name == "feature" && r.current)
    );
    assert_eq!(
        create_ref(&ws, "my new  idea").expect("create"),
        "my-new-idea"
    );
    assert!(branches(&ws).contains(&"my-new-idea".to_owned()));
    assert!(switch_ref(&ws, "no-such-branch").is_err());
}

#[test]
fn generated_branch_names_follow_t3s_slug_rules() {
    assert_eq!(
        sanitize_branch_fragment("  Add \"Search\" Bar!! "),
        "add-search-bar"
    );
    assert_eq!(
        sanitize_branch_fragment("feat//login--timeout"),
        "feat/login-timeout"
    );
    assert_eq!(sanitize_branch_fragment("..."), "update");
    assert_eq!(sanitize_branch_fragment("Café Straße"), "cafe-strasse");
    assert_eq!(sanitize_branch_fragment(&"x".repeat(80)).len(), 64);
    assert_eq!(generated_branch_name("fix-login"), "ochre/fix-login");
    assert_eq!(generated_branch_name("ochre/fix-login"), "ochre/fix-login");
}

#[test]
fn start_from_remote_fetches_the_tracked_branch() {
    let (_upstream_dir, upstream) = repo();
    write_file(&upstream, "a.txt", "a");
    commit_all(&upstream);
    let (_clone_dir, ws) = repo();
    fs::remove_dir_all(ws.join(".git")).expect("reset clone dir");
    run_git(
        &ws,
        &["clone", "-q", upstream.to_str().expect("utf-8 path"), "."],
    );
    write_file(&upstream, "b.txt", "b");
    commit_all(&upstream);
    let upstream_head = run_git(&upstream, &["rev-parse", "HEAD"]);

    assert_eq!(
        fetch_worktree_base(&ws, "main").expect("fetch").as_deref(),
        Some("origin/main")
    );
    assert_eq!(run_git(&ws, &["rev-parse", "origin/main"]), upstream_head);
    assert_eq!(fetch_worktree_base(&ws, "no-such").expect("fetch"), None);
    assert_eq!(fetch_worktree_base(&ws, "HEAD").expect("fetch"), None);
}

#[test]
fn rename_from_a_temporary_branch_keeps_the_prefix_folder() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    // The temporary `ochre/<hex>` branch sits under `ochre/`; only a branch named `ochre`
    // would block `ochre/fix-login`.
    let wt = create_worktree(&ws, &dir.path().join("worktrees"), "main", None).expect("create");
    let renamed = rename_branch(&wt.path, &generated_branch_name("fix login")).expect("rename");
    assert_eq!(renamed, "ochre/fix-login");
}

#[test]
fn picking_a_ref_moves_like_t3s_branch_picker() {
    use ochre_git::{GitRef, selection_target};
    let root = Path::new("C:/src/app");
    let wt = Path::new("C:/wt/app-fix");
    let r = |name: &str, default: bool, worktree: Option<&str>| GitRef {
        name: name.into(),
        remote: false,
        current: false,
        default,
        worktree_path: worktree.map(str::to_owned),
    };
    // Checked out in another worktree: move there, no checkout.
    let t = selection_target(root, None, &r("fix", false, Some("C:/wt/app-fix")));
    assert_eq!((t.next_worktree.as_deref(), t.reuse), (Some(wt), true));
    // Checked out in the project's own folder: back to the project folder.
    let t = selection_target(root, Some(wt), &r("main", true, Some(r"C:\src\app\")));
    assert_eq!((t.next_worktree, t.reuse), (None, true));
    // The default branch from a worktree: checked out in the project folder.
    let t = selection_target(root, Some(wt), &r("main", true, None));
    assert_eq!(
        (t.checkout_cwd.as_path(), t.next_worktree, t.reuse),
        (root, None, false)
    );
    // Any other branch: checked out where the thread is.
    let t = selection_target(root, Some(wt), &r("dev", false, None));
    assert_eq!(
        (t.checkout_cwd.as_path(), t.next_worktree.as_deref()),
        (wt, Some(wt))
    );
    let t = selection_target(root, None, &r("dev", false, None));
    assert_eq!((t.checkout_cwd.as_path(), t.next_worktree), (root, None));
}

#[test]
fn branch_naming_modes_format_like_t3() {
    use ochre_git::{BranchNamingMode as Mode, format_generated_branch_name as format};
    assert_eq!(
        format("Add Search!", Mode::Static, "ochre"),
        "ochre/add-search"
    );
    assert_eq!(
        format("add search", Mode::Static, "team//fx/"),
        "team/fx/add-search"
    );
    assert_eq!(format("add search", Mode::Static, "  "), "add-search");
    assert_eq!(
        format("add search", Mode::Static, "a b$c"),
        "a-b-c/add-search"
    );
    assert_eq!(
        format("Feat/Add Search", Mode::Semantic, "ochre"),
        "feat/add-search"
    );
    assert_eq!(
        format("  jv/ABC-12 Add_Search ", Mode::Custom, "x"),
        "jv/ABC-12 Add_Search"
    );
}

#[test]
fn a_static_prefix_names_the_temporary_branch_and_custom_names_stay_as_written() {
    let (dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    let worktrees_dir = dir.path().join("worktrees");

    let prefixed =
        ochre_git::create_worktree_with_prefix(&ws, &worktrees_dir, "main", None, Some("team"))
            .expect("create");
    let token = prefixed.branch.strip_prefix("team/").expect("prefixed");
    assert_eq!(token.len(), 8, "{}", prefixed.branch);
    let bare = ochre_git::create_worktree_with_prefix(&ws, &worktrees_dir, "main", None, Some(""))
        .expect("create");
    assert_eq!(bare.branch.len(), 8, "{}", bare.branch);

    run_git(&ws, &["branch", "taken"]);
    // A name that is taken gets a suffix here too, instead of leaving the temporary one (T3
    // #60626); its case and separators stay as written.
    for (wanted, given) in [
        ("taken", "taken-1"),
        ("jv/ABC-12-add-search", "jv/ABC-12-add-search"),
    ] {
        assert_eq!(
            rename_branch(&prefixed.path, wanted).expect("rename"),
            given
        );
    }
}

const ALLOW_FILE: &str = "protocol.file.allow=always";

/// A repository with one local submodule; `t3_json` lands in the superproject's first commit.
fn repo_with_submodule(t3_json: Option<&str>) -> (tempfile::TempDir, PathBuf, tempfile::TempDir) {
    let (dir, ws) = repo();
    let lib_dir = tempfile::TempDir::new().expect("temp dir");
    let lib = lib_dir.path().to_path_buf();
    run_git(&lib, &["init", "-q", "-b", "main"]);
    run_git(&lib, &["config", "user.email", "ochre@example.com"]);
    run_git(&lib, &["config", "user.name", "Ochre Test"]);
    write_file(&lib, "inner.txt", "inner\n");
    commit_all(&lib);
    // Git blocks `file:` clones for submodules unless a `-c` allows them.
    run_git(
        &ws,
        &[
            "-c",
            ALLOW_FILE,
            "submodule",
            "add",
            "-q",
            lib.to_str().expect("utf8"),
            "vendor/lib",
        ],
    );
    if let Some(json) = t3_json {
        write_file(&ws, "t3.json", json);
    }
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    (dir, ws, lib_dir)
}

#[test]
fn a_new_worktree_checks_out_its_submodules() {
    let (dir, ws, _lib) = repo_with_submodule(None);
    let worktree =
        create_worktree(&ws, &dir.path().join("worktrees"), "main", None).expect("create worktree");
    // The checkout inside `create_worktree` cannot clone a `file:` submodule, and must not fail.
    assert!(!worktree.path.join("vendor/lib/inner.txt").exists());
    assert_eq!(
        ochre_git::init_submodules_with(&worktree.path, &[ALLOW_FILE]),
        ochre_git::SubmoduleOutcome::Done
    );
    assert!(worktree.path.join("vendor/lib/inner.txt").exists());
}

#[test]
fn t3_json_can_leave_submodules_empty() {
    let (dir, ws, _lib) = repo_with_submodule(Some("{\"worktreeSubmodules\":\"none\"}"));
    let worktree =
        create_worktree(&ws, &dir.path().join("worktrees"), "main", None).expect("create worktree");
    assert_eq!(
        ochre_git::init_submodules_with(&worktree.path, &[ALLOW_FILE]),
        ochre_git::SubmoduleOutcome::Disabled
    );
    assert!(!worktree.path.join("vendor/lib/inner.txt").exists());
}

#[test]
fn a_repository_without_submodules_needs_none() {
    let (_dir, ws) = repo();
    write_file(&ws, "hello.txt", "one\n");
    commit_all(&ws);
    assert_eq!(
        ochre_git::init_submodules(&ws),
        ochre_git::SubmoduleOutcome::NotNeeded
    );
}

#[test]
fn a_branch_being_bisected_in_a_detached_worktree_stays_held() {
    let (_dir, ws) = repo();
    for n in 1..=4 {
        write_file(&ws, "f.txt", &format!("{n}\n"));
        commit_all(&ws);
    }
    let holder = _dir.path().join("holder");
    run_git(
        &ws,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat",
            holder.to_str().expect("ok"),
        ],
    );
    run_git(&holder, &["bisect", "start"]);
    run_git(&holder, &["bisect", "bad"]);
    run_git(&holder, &["bisect", "good", "HEAD~3"]);
    assert!(
        !Command::new("git")
            .current_dir(&holder)
            .args(["symbolic-ref", "-q", "HEAD"])
            .status()
            .expect("ok")
            .success(),
        "the bisect detaches HEAD"
    );

    let refs = list_refs(&ws).expect("list refs");
    let feat = refs.iter().find(|r| r.name == "feat").expect("feat listed");
    assert!(
        feat.worktree_path
            .as_deref()
            .is_some_and(|p| same_path(Path::new(p), &holder)),
        "{feat:?}"
    );
}

/// T3 #61238: Git takes the tag for a name a tag and a branch share.
#[test]
fn a_tag_named_like_the_base_branch_is_not_the_base() {
    let (dir, ws) = repo();
    write_file(&ws, "a.txt", "one\n");
    commit_all(&ws);
    run_git(&ws, &["tag", "main"]);
    write_file(&ws, "a.txt", "two\n");
    commit_all(&ws);
    let tip = run_git(&ws, &["rev-parse", "refs/heads/main"]);
    assert_eq!(default_base(&ws).expect("base"), "main");
    assert_eq!(
        ochre_git::vcs::current_branch(&ws).expect("ok").as_deref(),
        Some("main")
    );
    let made = create_worktree(&ws, &dir.path().join("wt"), "main", None).expect("created");
    assert_eq!(run_git(&made.path, &["rev-parse", "HEAD"]), tip);
    let path = dir.path().join("task");
    ochre_git::add_worktree_at(&ws, &path, "task", Some("main")).expect("created");
    assert_eq!(run_git(&path, &["rev-parse", "HEAD"]), tip);
    let current = ochre_git::review_diff(
        &path,
        &ochre_git::ReviewSource::Changes { base: None },
        false,
    )
    .expect("diff");
    assert_eq!(current.files, []);
}

/// A repository with a worktree on `ochre/deadbeef`, which has a folder of its own.
fn with_worktree() -> ([tempfile::TempDir; 2], PathBuf, PathBuf) {
    let (dir, ws) = repo();
    write_file(&ws, "a.txt", "one\n");
    write_file(&ws, "z/last.txt", "last\n");
    write_file(&ws, ".gitignore", "ignored/\n");
    commit_all(&ws);
    let outer = tempfile::TempDir::new().expect("temp dir");
    let made = create_worktree(&ws, outer.path(), "main", Some("ochre/deadbeef")).expect("made");
    let path = made.path;
    write_file(&path, "loose/new.txt", "untracked\n");
    write_file(&path, "ignored/cache.txt", "ignored\n");
    ([dir, outer], ws, path)
}

fn is_listed(ws: &Path, path: &Path) -> bool {
    list_worktrees(ws)
        .expect("list")
        .iter()
        .any(|w| same_path(&w.path, path) || w.path == path)
}

/// T3 #53508: with a file held open, a removal used to delete half the folder and forget it.
#[cfg(windows)]
#[test]
fn a_removal_stopped_by_an_open_file_leaves_the_worktree_as_it_was() {
    use std::os::windows::fs::OpenOptionsExt;
    let (_dir, ws, path) = with_worktree();
    let everything = |path: &Path| {
        [
            "a.txt",
            "z/last.txt",
            "loose/new.txt",
            "ignored/cache.txt",
            ".git",
        ]
        .map(|f| fs::read_to_string(path.join(f)).ok())
    };
    let before = everything(&path);
    assert!(before.iter().all(Option::is_some));
    let remove: [&dyn Fn() -> bool; 3] = [
        &|| remove_worktree(&ws, &path, true, true).is_ok(),
        &|| remove_worktree(&ws, &path, true, false).is_ok(),
        &|| ochre_git::cleanup::remove_for_cleanup(&ws, &path, true).is_ok(),
    ];
    for held in ["z/last.txt", "ignored/cache.txt", "a.txt"] {
        // Shared for reading and writing but not for deleting, as most programs open files.
        let open = fs::File::options()
            .read(true)
            .share_mode(3)
            .open(path.join(held))
            .expect("open");
        for remove in &remove {
            assert!(!remove(), "{held} is open");
            assert_eq!(everything(&path), before, "{held} is open");
            assert!(is_listed(&ws, &path));
            run_git(&path, &["status", "--porcelain"]);
        }
        drop(open);
    }
    let parent = path.parent().expect("parent").to_path_buf();
    assert_eq!(
        fs::read_dir(&parent).expect("ok").count(),
        1,
        "no leftovers"
    );
    remove_worktree(&ws, &path, true, true).expect("nothing is open now");
    assert!(!path.exists() && !is_listed(&ws, &path));
    assert!(!branches(&ws).contains(&"ochre/deadbeef".to_owned()));
    assert_eq!(
        fs::read_dir(&parent).expect("ok").count(),
        0,
        "no leftovers"
    );
}

/// A process working in the folder keeps the folder, not only its files.
#[cfg(windows)]
#[test]
fn a_removal_stopped_by_a_working_directory_leaves_the_worktree_as_it_was() {
    let (_dir, ws, path) = with_worktree();
    let mut shell = Command::new("cmd")
        .args(["/c", "pause"])
        .current_dir(path.join("z"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("cmd runs");
    let refused = remove_worktree(&ws, &path, true, true);
    let kept = fs::read_to_string(path.join("z/last.txt")).ok();
    let listed = is_listed(&ws, &path);
    drop(shell.stdin.take());
    let _ = shell.wait();
    assert!(refused.is_err());
    assert_eq!(kept.as_deref(), Some("last\n"));
    assert!(listed);
    remove_worktree(&ws, &path, true, true).expect("the shell is gone");
}

/// Git for Windows before 2.54 deletes what a junction leads to along with the worktree.
#[cfg(windows)]
#[test]
fn a_removal_takes_links_away_and_not_what_they_lead_to() {
    let outside = tempfile::TempDir::new().expect("temp dir");
    write_file(outside.path(), "deep/keep.txt", "keep\n");
    let link = |link: &Path, target: &Path| {
        let made = Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([link, target].map(|p| p.to_string_lossy().replace('/', "\\")))
            .output()
            .expect("cmd runs");
        assert!(made.status.success(), "{made:?}");
    };
    for cleanup in [false, true] {
        let (_dir, ws, path) = with_worktree();
        link(&path.join("link"), outside.path());
        link(&path.join("ignored/link"), &outside.path().join("deep"));
        // One into the worktree itself leads nowhere once the folder has moved.
        link(&path.join("ignored/self"), &path.join("z"));
        let mut readonly = fs::metadata(path.join("a.txt")).expect("ok").permissions();
        readonly.set_readonly(true);
        fs::set_permissions(path.join("a.txt"), readonly).expect("ok");
        if cleanup {
            ochre_git::cleanup::remove_for_cleanup(&ws, &path, true).expect("removed");
        } else {
            remove_worktree(&ws, &path, false, true).expect("removed");
        }
        assert!(!path.exists() && !is_listed(&ws, &path));
        assert_eq!(
            fs::read_to_string(outside.path().join("deep/keep.txt")).expect("kept"),
            "keep\n"
        );
    }
}

/// What Git refuses is still refused, before any file moves.
#[test]
fn a_removal_keeps_locked_and_foreign_and_dirty_worktrees() {
    let (_dir, ws, path) = with_worktree();
    let (_other_dir, other) = repo();
    write_file(&other, "b.txt", "one\n");
    commit_all(&other);
    let clean = |ws: &Path| ochre_git::cleanup::remove_for_cleanup(ws, &path, false);
    let dirty = clean(&ws).expect_err("untracked files");
    assert!(dirty.contains("modified or untracked files"), "{dirty}");
    let foreign = remove_worktree(&other, &path, false, true).expect_err("another repository's");
    assert!(
        foreign.to_string().contains("is not a working tree"),
        "{foreign}"
    );
    run_git(
        &ws,
        &[
            "worktree",
            "lock",
            "--reason",
            "mine",
            &path.to_string_lossy(),
        ],
    );
    let locked = remove_worktree(&ws, &path, false, true).expect_err("locked");
    assert!(locked.to_string().contains("lock reason: mine"), "{locked}");
    assert!(path.join("loose/new.txt").exists() && path.join("ignored/cache.txt").exists());
    run_git(&ws, &["worktree", "unlock", &path.to_string_lossy()]);
    // The project's own checkout is never a worktree to remove.
    assert!(remove_worktree(&ws, &ws, false, true).is_err());
    assert!(ws.join("a.txt").exists());
    // A folder someone else deleted is only forgotten.
    fs::remove_dir_all(&path).expect("ok");
    remove_worktree(&ws, &path, true, false).expect("already gone");
    assert!(!is_listed(&ws, &path));
}

/// A repository with `main` pushed to a remote of each name.
fn with_remotes(names: &[&str]) -> (tempfile::TempDir, Vec<tempfile::TempDir>, PathBuf) {
    let (dir, ws) = repo();
    write_file(&ws, "a.txt", "a\n");
    commit_all(&ws);
    let remotes = names
        .iter()
        .map(|name| {
            let bare = tempfile::TempDir::new().expect("temp dir");
            run_git(bare.path(), &["init", "-q", "--bare", "-b", "main"]);
            let url = bare.path().to_string_lossy().into_owned();
            run_git(&ws, &["remote", "add", name, &url]);
            run_git(&ws, &["push", "-q", name, "main"]);
            bare
        })
        .collect();
    (dir, remotes, ws)
}

/// The local branch of a remote one is named as on that remote, whose own name can have a slash
/// (T3 #42193), and a branch of that name which follows another remote does not stand in for it.
#[test]
fn picking_a_remote_branch_never_lands_on_another_branch() {
    let (_dir, _remotes, ws) = with_remotes(&["origin", "team/fork"]);
    let upstream = |b: &str| {
        run_git(
            &ws,
            &["rev-parse", "--symbolic-full-name", &format!("{b}@{{u}}")],
        )
        .trim()
        .to_owned()
    };
    run_git(&ws, &["push", "-q", "team/fork", "main:fix"]);
    assert_eq!(switch_ref(&ws, "team/fork/fix").expect("switch"), "fix");
    assert_eq!(upstream("fix"), "refs/remotes/team/fork/fix");

    // Someone else's `main` is not this repository's own.
    run_git(&ws, &["switch", "-q", "main"]);
    run_git(&ws, &["config", "branch.main.remote", "origin"]);
    run_git(&ws, &["config", "branch.main.merge", "refs/heads/main"]);
    run_git(&ws, &["switch", "-q", "fix"]);
    assert!(switch_ref(&ws, "team/fork/main").is_err());
    assert_eq!(run_git(&ws, &["branch", "--show-current"]).trim(), "fix");
    run_git(&ws, &["config", "branch.main.remote", "team/fork"]);
    assert_eq!(switch_ref(&ws, "team/fork/main").expect("switch"), "main");
}

/// A local branch whose name reads like a remote's branch is the one picked (T3 #45817).
#[test]
fn a_local_branch_named_like_a_remote_one_is_preferred() {
    let (_dir, _remotes, ws) = with_remotes(&["origin"]);
    run_git(&ws, &["push", "-q", "origin", "main:fix"]);
    run_git(&ws, &["branch", "-q", "--no-track", "origin/fix", "main"]);
    assert_eq!(switch_ref(&ws, "origin/fix").expect("switch"), "origin/fix");
    assert_eq!(
        run_git(&ws, &["branch", "--show-current"]).trim(),
        "origin/fix"
    );
}

/// A checkout that fails leaves no branch behind to refuse the next try (T3 #28373).
#[test]
fn a_failed_worktree_leaves_no_branch() {
    let (_dir, ws) = repo();
    write_file(&ws, "a.txt", "a\n");
    write_file(&ws, ".gitattributes", "a.txt filter=broken\n");
    commit_all(&ws);
    run_git(&ws, &["config", "filter.broken.smudge", "exit 1"]);
    run_git(&ws, &["config", "filter.broken.required", "true"]);
    let trees = tempfile::TempDir::new().expect("temp dir");
    assert!(create_worktree(&ws, trees.path(), "main", Some("feature")).is_err());
    assert_eq!(branches(&ws), ["main"]);
}

/// Several worktrees made at once, or a Git command of an agent, hold the shared config for a
/// moment (T3 #25700).
#[test]
fn a_worktree_is_made_while_another_program_writes_the_config() {
    let (_dir, _remotes, ws) = with_remotes(&["origin"]);
    let lock = ws.join(".git/config.lock");
    fs::write(&lock, "").expect("lock");
    let held = std::thread::spawn({
        let lock = lock.clone();
        move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            fs::remove_file(lock).expect("unlock");
        }
    });
    let trees = tempfile::TempDir::new().expect("temp dir");
    let made = create_worktree(&ws, trees.path(), "origin/main", Some("feature"));
    held.join().expect("unlocked");
    made.expect("worktree");
    let config = |key: &str| run_git(&ws, &["config", key]).trim().to_owned();
    assert_eq!(config("branch.feature.merge"), "refs/heads/main");
    assert_eq!(config("branch.feature.t3-merge-base"), "main");
}

/// The name written from the first message is for the temporary branch, not for one the agent has
/// made or checked out meanwhile.
#[test]
fn a_generated_name_is_not_given_to_another_branch() {
    let (_dir, ws) = repo();
    write_file(&ws, "a.txt", "a\n");
    commit_all(&ws);
    let trees = tempfile::TempDir::new().expect("temp dir");
    let made = create_worktree(&ws, trees.path(), "main", None).expect("worktree");
    run_git(&made.path, &["switch", "-q", "-c", "mine"]);
    let renamed = rename_branch_from(&made.path, &made.branch, "generated");
    assert!(renamed.is_err());
    assert_eq!(
        run_git(&made.path, &["branch", "--show-current"]).trim(),
        "mine"
    );
    run_git(&made.path, &["switch", "-q", &made.branch]);
    let renamed = rename_branch_from(&made.path, &made.branch, "generated");
    assert_eq!(renamed.expect("renamed"), "generated");
}

/// The branch of a removed worktree goes only when that loses no commit.
#[test]
fn removing_a_worktree_keeps_a_temporary_branch_with_commits_of_its_own() {
    let (_dir, ws) = repo();
    write_file(&ws, "a.txt", "a\n");
    commit_all(&ws);
    let trees = tempfile::TempDir::new().expect("temp dir");
    let with_work = create_worktree(&ws, trees.path(), "main", None).expect("worktree");
    write_file(&with_work.path, "b.txt", "b\n");
    commit_all(&with_work.path);
    let without = create_worktree(&ws, trees.path(), "main", None).expect("worktree");
    for made in [&with_work, &without] {
        remove_worktree(&ws, &made.path, true, false).expect("removed");
    }
    let left = branches(&ws);
    assert!(left.contains(&with_work.branch), "{left:?}");
    assert!(!left.contains(&without.branch), "{left:?}");
}

/// The branch of a repository added to a thread's folder has a base too.
#[test]
fn a_worktree_at_a_chosen_path_records_its_base() {
    let (_dir, ws) = repo();
    write_file(&ws, "a.txt", "a\n");
    commit_all(&ws);
    run_git(&ws, &["branch", "parent"]);
    let trees = tempfile::TempDir::new().expect("temp dir");
    ochre_git::add_worktree_at(&ws, &trees.path().join("ws"), "child", Some("parent"))
        .expect("worktree");
    let base = ochre_git::vcs::pr_base(&ws, "child", Some("main")).expect("base");
    assert_eq!(base, "parent");
}
