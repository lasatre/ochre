#![expect(clippy::unwrap_used, reason = "tests")]

use super::*;
use std::fs;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn repo(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    fs::write(dir.join("a.txt"), "a\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", "init"]);
}

struct World {
    _dir: tempfile::TempDir,
    root: PathBuf,
    worktrees: PathBuf,
    home: PathBuf,
}

/// A plain folder `shop` with the repositories `api` and `web` and a loose file.
fn shop() -> World {
    let dir = tempfile::tempdir().unwrap();
    let base = real_path(dir.path());
    let root = base.join("shop");
    repo(&root.join("api"));
    repo(&root.join("web"));
    fs::write(root.join("README.md"), "readme\n").unwrap();
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(root.join("docs").join("guide.md"), "guide\n").unwrap();
    let worktrees = base.join("worktrees");
    let home = base.join("home");
    fs::create_dir_all(&home).unwrap();
    World {
        _dir: dir,
        root,
        worktrees,
        home,
    }
}

fn project_id() -> ProjectId {
    ProjectId::from("project-1")
}

fn plan_of(w: &World, selected: Option<&[String]>) -> Plan {
    plan(&project_id(), "Shop", &clean(&w.root), &[], selected)
        .unwrap()
        .expect("a plan")
}

fn input<'a>(
    w: &'a World,
    plan: &'a Plan,
    gate: &'a LayoutGate,
    branch: &'a str,
) -> CreateInput<'a> {
    CreateInput {
        plan,
        branch,
        project_start: ("HEAD".into(), "HEAD".into()),
        base_branch: None,
        start_from_origin: false,
        worktrees_dir: &w.worktrees,
        gate,
        layout_timeout: Duration::from_secs(60),
        progress: &|_, _, _| {},
    }
}

fn gate(w: &World) -> LayoutGate {
    LayoutGate::permitted(w.home.clone(), project_id())
}

fn branch_of(dir: &Path) -> String {
    git(dir, &["branch", "--show-current"])
}

#[test]
fn no_tracked_repository_and_no_layout_means_a_single_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("solo");
    repo(&root);
    assert!(
        plan(&project_id(), "Solo", &clean(&root), &[], None)
            .unwrap()
            .is_none()
    );
}

#[test]
fn every_repository_is_selected_up_to_eight_and_none_beyond() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("many");
    for i in 0..8 {
        repo(&root.join(format!("r{i}")));
    }
    let eight = plan(&project_id(), "Many", &clean(&root), &[], None)
        .unwrap()
        .unwrap();
    assert_eq!(eight.repositories.len(), 8);
    repo(&root.join("r8"));
    let nine = plan(&project_id(), "Many", &clean(&root), &[], None)
        .unwrap()
        .unwrap();
    assert!(nine.repositories.is_empty());
    assert_eq!(nine.tracked_repositories.len(), 9);
    // An explicit choice is taken as it is, and in the order of the project's folders.
    let chosen = plan(
        &project_id(),
        "Many",
        &clean(&root),
        &[],
        Some(&[clean(&root.join("r3")), clean(&root.join("r1"))]),
    )
    .unwrap()
    .unwrap();
    let names: Vec<_> = chosen
        .repositories
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    assert_eq!(names, ["r3", "r1"]);
    let refused = plan(
        &project_id(),
        "Many",
        &clean(&root),
        &[],
        Some(&[clean(&dir.path().join("elsewhere"))]),
    )
    .unwrap_err();
    assert!(refused.contains("is not a tracked folder"), "{refused}");
}

#[test]
fn a_repository_without_commits_is_left_out() {
    let w = shop();
    let empty = w.root.join("fresh");
    fs::create_dir_all(&empty).unwrap();
    git(&empty, &["init", "-q", "-b", "main"]);
    let plan = plan_of(&w, None);
    let names: Vec<_> = plan.repositories.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["api", "web"]);
}

#[test]
fn a_plain_project_gets_a_worktree_per_repository_on_one_branch_and_linked_files() {
    let w = shop();
    let plan = plan_of(&w, None);
    let gate = gate(&w);
    let created = create(&input(&w, &plan, &gate, "ochre/abcd1234")).unwrap();
    let folder = &created.task_folder;
    assert!(!folder.project_is_worktree);
    assert_eq!(folder.repositories.len(), 2);
    let project = project_path(folder);
    for name in ["api", "web"] {
        let checkout = project.join(name);
        assert_eq!(branch_of(&checkout), created.branch, "{name}");
        assert!(checkout.join("a.txt").exists());
        assert!(is_repository(&checkout));
    }
    // Files outside repositories are linked, not copied: an edit through the link reaches the
    // original.
    assert!(project.join("README.md").exists());
    fs::write(project.join("docs").join("guide.md"), "edited\n").unwrap();
    assert_eq!(
        fs::read_to_string(w.root.join("docs").join("guide.md")).unwrap(),
        "edited\n"
    );
    // The originals stay on their branch.
    assert_eq!(branch_of(&w.root.join("api")), "main");
    // Removing takes the worktrees and the links away and the original files stay.
    let removal = remove(
        folder,
        &RemoveOptions {
            force: false,
            delete_branch: Some(&created.branch),
            keep_branch_in: &HashSet::new(),
            gate: &gate,
            inspect: None,
            loose_files: false,
            laid_out: true,
            forget: true,
        },
    );
    assert!(removal.kept.is_empty(), "{:?}", removal.kept);
    assert!(!Path::new(&folder.root).exists());
    assert!(w.root.join("README.md").exists());
    assert_eq!(
        fs::read_to_string(w.root.join("docs").join("guide.md")).unwrap(),
        "edited\n"
    );
    assert!(
        !ochre_git::local_branch_names(&w.root.join("api"))
            .unwrap()
            .contains(&created.branch)
    );
}

#[test]
fn a_repository_project_gets_its_own_worktree_with_the_others_beside_it() {
    let dir = tempfile::tempdir().unwrap();
    let base = real_path(dir.path());
    let root = base.join("mono");
    repo(&root);
    fs::write(root.join(".gitignore"), "vendor/\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "ignore"]);
    repo(&root.join("vendor").join("lib"));
    let worktrees = base.join("wt");
    let w = World {
        _dir: dir,
        root: root.clone(),
        worktrees,
        home: base.join("home"),
    };
    let plan = plan_of(&w, None);
    assert!(plan.project_is_repository);
    let gate = gate(&w);
    let created = create(&input(&w, &plan, &gate, "ochre/11112222")).unwrap();
    let project = project_path(&created.task_folder);
    assert!(created.task_folder.project_is_worktree);
    assert_eq!(branch_of(&project), created.branch);
    assert_eq!(
        branch_of(&project.join("vendor").join("lib")),
        created.branch
    );
}

#[test]
fn a_branch_name_free_in_every_repository_is_found() {
    let w = shop();
    git(&w.root.join("web"), &["branch", "feature"]);
    let plan = plan_of(&w, None);
    let gate = gate(&w);
    let created = create(&input(&w, &plan, &gate, "feature")).unwrap();
    assert_eq!(created.branch, "feature-2");
    assert_eq!(
        branch_of(&project_path(&created.task_folder).join("api")),
        "feature-2"
    );
}

#[test]
fn a_failed_checkout_rolls_everything_back() {
    let w = shop();
    let plan = plan_of(&w, None);
    // A file where web's worktree must go makes the second checkout fail.
    let gate = gate(&w);
    let mut broken = plan.clone();
    broken.repositories.push(TrackedFolder {
        path: clean(&w.root.join("api")),
        name: "again".into(),
    });
    let error = create(&input(&w, &broken, &gate, "ochre/deadbeef")).unwrap_err();
    assert!(error.contains("Could not create"), "{error}");
    for name in ["api", "web"] {
        let branches = ochre_git::local_branch_names(&w.root.join(name)).unwrap();
        assert_eq!(branches, ["main"], "{name}");
        assert_eq!(
            git(&w.root.join(name), &["worktree", "list"])
                .lines()
                .count(),
            1
        );
    }
    let left: Vec<_> = fs::read_dir(w.worktrees.join("shop"))
        .map(|r| r.count())
        .into_iter()
        .collect();
    assert!(left.iter().all(|n| *n == 0), "{left:?}");
}

#[test]
fn a_dirty_checkout_is_kept_when_the_caller_inspects() {
    let w = shop();
    let plan = plan_of(&w, None);
    let gate = gate(&w);
    let created = create(&input(&w, &plan, &gate, "ochre/aaaa0000")).unwrap();
    let folder = &created.task_folder;
    let project = project_path(folder);
    fs::write(project.join("api").join("new.txt"), "work\n").unwrap();
    let inspect = |c: &Checkout| Verdict {
        keep: ochre_git::vcs::local_status(&c.worktree_path)
            .ok()
            .filter(|s| s.has_working_tree_changes)
            .map(|_| "has uncommitted changes".to_owned()),
        force: false,
    };
    let removal = remove(
        folder,
        &RemoveOptions {
            force: false,
            delete_branch: None,
            keep_branch_in: &HashSet::new(),
            gate: &gate,
            inspect: Some(&inspect),
            loose_files: false,
            laid_out: true,
            forget: false,
        },
    );
    let kept: Vec<_> = removal.kept.iter().map(|(p, _)| p.clone()).collect();
    assert!(kept.iter().any(|p| p.ends_with("api")), "{kept:?}");
    assert!(project.join("api").join("new.txt").exists());
    assert!(!project.join("web").exists(), "the clean one went");
}

#[test]
fn the_branch_is_renamed_in_every_checkout_or_in_none() {
    let w = shop();
    let plan = plan_of(&w, None);
    let gate = gate(&w);
    let created = create(&input(&w, &plan, &gate, "ochre/bbbb1111")).unwrap();
    let project = project_path(&created.task_folder);
    git(&w.root.join("web"), &["branch", "taken"]);
    let renamed = rename_branch(&created.task_folder, &created.branch, "taken").unwrap();
    assert_eq!(renamed, "taken-2");
    assert_eq!(branch_of(&project.join("api")), "taken-2");
    assert_eq!(branch_of(&project.join("web")), "taken-2");
    // The second checkout holds its ref locked, so the first gets its name back.
    let lock = w.root.join("web/.git/refs/heads/taken-2.lock");
    fs::write(&lock, "").unwrap();
    let refused = rename_branch(&created.task_folder, "taken-2", "other");
    fs::remove_file(&lock).unwrap();
    assert!(refused.is_err());
    assert_eq!(branch_of(&project.join("api")), "taken-2", "rolled back");
    assert_eq!(branch_of(&project.join("web")), "taken-2");
}

/// T3 #57884: `feature` leaves no name under `feature/` free, whatever its suffix.
#[test]
fn a_branch_under_another_ones_name_is_flattened_in_every_repository() {
    let w = shop();
    git(&w.root.join("web"), &["branch", "feature"]);
    git(&w.root.join("api"), &["branch", "feature-x"]);
    let plan = plan_of(&w, None);
    let gate = gate(&w);
    let created = create(&input(&w, &plan, &gate, "feature/x")).unwrap();
    assert_eq!(created.branch, "feature-x-2");
    let renamed = rename_branch(&created.task_folder, &created.branch, "feature/y").unwrap();
    assert_eq!(renamed, "feature-y");
}

#[test]
fn a_repository_can_be_added_later_on_the_threads_branch() {
    let w = shop();
    let web = w.root.join("web");
    git(&web, &["checkout", "-q", "-b", "release"]);
    git(&web, &["commit", "-q", "--allow-empty", "-m", "release"]);
    git(&web, &["checkout", "-q", "main"]);
    let plan = plan_of(&w, Some(&[clean(&w.root.join("api"))]));
    let gate = gate(&w);
    let created = create(&input(&w, &plan, &gate, "ochre/cccc2222")).unwrap();
    let project = project_path(&created.task_folder);
    // The repository that was not chosen is not linked in either: a link would be the original.
    assert!(!project.join("web").exists());
    assert!(project.join("README.md").exists());
    let updated = add_repository(
        &created.task_folder,
        &created.branch,
        &TrackedFolder {
            path: clean(&w.root.join("web")),
            name: "web".into(),
        },
        false,
        Some("origin/release"),
    )
    .unwrap();
    // It starts where the thread did, not at the repository's own branch (T3 #60870).
    let start = git(&w.root.join("web"), &["rev-parse", "release"]);
    assert_eq!(
        git(&project_path(&updated).join("web"), &["rev-parse", "HEAD"]),
        start
    );
    assert_eq!(updated.repositories.len(), 2);
    assert_eq!(branch_of(&project.join("web")), created.branch);
    // Twice is refused.
    let again = add_repository(
        &updated,
        &created.branch,
        &TrackedFolder {
            path: clean(&w.root.join("web")),
            name: "web".into(),
        },
        false,
        None,
    );
    assert!(again.unwrap_err().contains("already has a worktree"));
}

#[test]
fn a_missing_worktree_is_restored_and_a_separate_checkout_blocks_it() {
    let w = shop();
    let plan = plan_of(&w, None);
    let gate = gate(&w);
    let created = create(&input(&w, &plan, &gate, "ochre/dddd3333")).unwrap();
    let project = project_path(&created.task_folder);
    ochre_git::remove_worktree(&w.root.join("web"), &project.join("web"), false, true).unwrap();
    assert!(!project.join("web").exists());
    let branch = created.branch.clone();
    let recreate = |c: &Checkout| {
        ochre_git::add_worktree_at(&c.repository_path, &c.worktree_path, &branch, None)
            .map_err(|e| e.to_string())
    };
    restore(&created.task_folder, &created.branch, &gate, &[], &recreate).unwrap();
    assert_eq!(branch_of(&project.join("web")), created.branch);
    // A clone where the worktree belongs is not the thread's.
    ochre_git::remove_worktree(&w.root.join("web"), &project.join("web"), false, true).unwrap();
    repo(&project.join("web"));
    let blocked =
        restore(&created.task_folder, &created.branch, &gate, &[], &recreate).unwrap_err();
    assert!(blocked.contains("holds a separate checkout"), "{blocked}");
}

// ---- The project's own layout commands ----------------------------------------------------------

/// A command that checks the project's repositories out on the thread's branch the way the
/// docs ask, in the shell the platform uses.
fn layout_script() -> String {
    if cfg!(windows) {
        "git -C api worktree add -b %T3_WORKTREE_BRANCH% \"%T3_WORKTREE_PROJECT_PATH%\\api\" HEAD && git -C web worktree add -b %T3_WORKTREE_BRANCH% \"%T3_WORKTREE_PROJECT_PATH%\\web\" HEAD && echo %OCHRE_WORKTREE_BRANCH%> \"%T3_WORKTREE_ROOT%\\seen.txt\"".to_owned()
    } else {
        "git -C api worktree add -b \"$T3_WORKTREE_BRANCH\" \"$T3_WORKTREE_PROJECT_PATH/api\" HEAD && git -C web worktree add -b \"$T3_WORKTREE_BRANCH\" \"$T3_WORKTREE_PROJECT_PATH/web\" HEAD && printf '%s' \"$OCHRE_WORKTREE_BRANCH\" > \"$T3_WORKTREE_ROOT/seen.txt\"".to_owned()
    }
}

fn write_layout(w: &World, create: &str, remove: Option<&str>) {
    let layout = serde_json::json!({
        "worktreeLayout": { "create": create, "remove": remove }
    });
    let mut value = layout;
    if remove.is_none() {
        value["worktreeLayout"]
            .as_object_mut()
            .unwrap()
            .remove("remove");
    }
    fs::write(w.root.join("t3.json"), value.to_string()).unwrap();
}

#[test]
fn an_unapproved_layout_command_blocks_the_worktree_and_an_approved_one_runs() {
    let w = shop();
    let script = layout_script();
    write_layout(&w, &script, None);
    let plan = plan_of(&w, None);
    let gate = gate(&w);
    let refused = create(&input(&w, &plan, &gate, "ochre/eeee4444")).unwrap_err();
    assert!(refused.contains("nobody has approved"), "{refused}");
    assert!(
        fs::read_dir(w.worktrees.join("shop")).map_or(true, |mut r| r.next().is_none()),
        "nothing is left behind"
    );
    approvals::set(&w.home, "project-1", LayoutKind::Create, Some(&script)).unwrap();
    let created = create(&input(&w, &plan, &gate, "ochre/eeee4444")).unwrap();
    assert!(created.laid_out_by_project);
    let folder = &created.task_folder;
    assert_eq!(folder.repositories.len(), 2);
    let project = project_path(folder);
    assert_eq!(branch_of(&project.join("api")), "ochre/eeee4444");
    // The command saw the Ochre names beside T3's.
    let seen = fs::read_to_string(Path::new(&folder.root).join("seen.txt")).unwrap();
    assert!(seen.contains("ochre/eeee4444"), "{seen}");
    // A changed command needs approval again.
    write_layout(&w, &format!("{script} "), None);
    write_layout(&w, &format!("{script} && echo changed"), None);
    let again = create(&input(&w, &plan, &gate, "ochre/ffff5555")).unwrap_err();
    assert!(again.contains("nobody has approved"), "{again}");
}

#[test]
fn a_layout_command_may_only_leave_worktrees_on_the_threads_branch() {
    let w = shop();
    // Clones are refused: a plain `git clone` is no worktree of the repository.
    let script = if cfg!(windows) {
        "git clone -q api \"%T3_WORKTREE_PROJECT_PATH%\\api\"".to_owned()
    } else {
        "git clone -q api \"$T3_WORKTREE_PROJECT_PATH/api\"".to_owned()
    };
    write_layout(&w, &script, None);
    approvals::set(&w.home, "project-1", LayoutKind::Create, Some(&script)).unwrap();
    let plan = plan_of(&w, None);
    let gate = gate(&w);
    let error = create(&input(&w, &plan, &gate, "ochre/1234abcd")).unwrap_err();
    assert!(
        error.contains("must make each checkout with git worktree add"),
        "{error}"
    );
    assert!(
        fs::read_dir(w.worktrees.join("shop")).map_or(true, |mut r| r.next().is_none()),
        "the rollback removed what the command made"
    );
}

#[test]
fn the_remove_command_runs_before_the_checkouts_are_taken_down() {
    let w = shop();
    let create_text = layout_script();
    let remove_text = if cfg!(windows) {
        "echo gone> \"%T3_PROJECT_ROOT%\\removed.txt\"".to_owned()
    } else {
        "echo gone > \"$T3_PROJECT_ROOT/removed.txt\"".to_owned()
    };
    write_layout(&w, &create_text, Some(&remove_text));
    approvals::set(&w.home, "project-1", LayoutKind::Create, Some(&create_text)).unwrap();
    approvals::set(&w.home, "project-1", LayoutKind::Remove, Some(&remove_text)).unwrap();
    let plan = plan_of(&w, None);
    let gate = gate(&w);
    let created = create(&input(&w, &plan, &gate, "ochre/9999aaaa")).unwrap();
    let removal = remove(
        &created.task_folder,
        &RemoveOptions {
            force: true,
            delete_branch: Some(&created.branch),
            keep_branch_in: &HashSet::new(),
            gate: &gate,
            inspect: None,
            loose_files: true,
            laid_out: true,
            forget: true,
        },
    );
    assert!(removal.kept.is_empty(), "{:?}", removal.kept);
    assert!(w.root.join("removed.txt").exists());
    assert!(!Path::new(&created.task_folder.root).exists());
}

#[test]
fn agents_below_full_access_and_policy_keep_layout_commands_from_running() {
    let w = shop();
    let script = layout_script();
    write_layout(&w, &script, None);
    approvals::set(&w.home, "project-1", LayoutKind::Create, Some(&script)).unwrap();
    let plan = plan_of(&w, None);
    let mut gate = gate(&w);
    gate.who = Arc::new(|| Who::AgentBelowFullAccess);
    let error = create(&input(&w, &plan, &gate, "ochre/0a0a0a0a")).unwrap_err();
    assert!(
        error.contains("only have run from a thread in Full access"),
        "{error}"
    );
    gate.who = Arc::new(|| Who::RequestNotPermitted);
    let error = create(&input(&w, &plan, &gate, "ochre/0a0a0a0b")).unwrap_err();
    assert!(error.contains("not permitted to run"), "{error}");
    gate.who = Arc::new(|| Who::Permitted);
    gate.policy_denial =
        Arc::new(|| Some("Example Corp does not allow project worktree layout commands.".into()));
    let error = create(&input(&w, &plan, &gate, "ochre/0a0a0a0c")).unwrap_err();
    assert!(error.contains("Example Corp"), "{error}");
}

#[test]
fn layout_commands_are_told_where_they_work_under_both_names() {
    let env = layout_env(
        Path::new("/p"),
        Path::new("/r"),
        Path::new("/r/p"),
        "b",
        Some("main"),
        &[PathBuf::from("/p/a"), PathBuf::from("/p/b")],
    );
    let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    for prefix in ["T3", "OCHRE"] {
        assert_eq!(
            get(&format!("{prefix}_WORKTREE_BRANCH")).as_deref(),
            Some("b")
        );
        assert_eq!(
            get(&format!("{prefix}_WORKTREE_BASE")).as_deref(),
            Some("main")
        );
        assert_eq!(
            get(&format!("{prefix}_WORKTREE_REPOSITORIES"))
                .unwrap()
                .lines()
                .count(),
            2
        );
        assert!(get(&format!("{prefix}_PROJECT_ROOT")).is_some());
        assert!(get(&format!("{prefix}_WORKTREE_ROOT")).is_some());
        assert!(get(&format!("{prefix}_WORKTREE_PROJECT_PATH")).is_some());
    }
}

#[test]
fn a_layout_command_has_a_time_limit_and_is_killed_at_it() {
    let dir = tempfile::tempdir().unwrap();
    let text = if cfg!(windows) {
        "ping -n 30 127.0.0.1 > nul"
    } else {
        "sleep 30"
    };
    let started = Instant::now();
    let error = run_command(dir.path(), text, &[], Duration::from_millis(600)).unwrap_err();
    assert!(error.contains("did not finish"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(LAYOUT_COMMAND_TIMEOUT, Duration::from_secs(600));
}

#[test]
fn approvals_are_by_the_exact_text() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!approvals::is_approved(
        dir.path(),
        "p",
        LayoutKind::Create,
        "x"
    ));
    approvals::set(dir.path(), "p", LayoutKind::Create, Some("x")).unwrap();
    assert!(approvals::is_approved(
        dir.path(),
        "p",
        LayoutKind::Create,
        "x"
    ));
    assert!(!approvals::is_approved(
        dir.path(),
        "p",
        LayoutKind::Create,
        "x "
    ));
    assert!(!approvals::is_approved(
        dir.path(),
        "p",
        LayoutKind::Remove,
        "x"
    ));
    assert!(!approvals::is_approved(
        dir.path(),
        "q",
        LayoutKind::Create,
        "x"
    ));
    approvals::set(dir.path(), "p", LayoutKind::Create, None).unwrap();
    assert!(!approvals::is_approved(
        dir.path(),
        "p",
        LayoutKind::Create,
        "x"
    ));
}

#[test]
fn the_anchor_is_the_deepest_folder_holding_everything() {
    let a = Path::new(if cfg!(windows) {
        "C:\\w\\shop"
    } else {
        "/w/shop"
    });
    let b = Path::new(if cfg!(windows) {
        "C:\\w\\shop\\api"
    } else {
        "/w/shop/api"
    });
    let c = Path::new(if cfg!(windows) {
        "C:\\w\\other\\lib"
    } else {
        "/w/other/lib"
    });
    let (anchor, unreachable) = layout_anchor(a, &[b.to_path_buf(), c.to_path_buf()]);
    assert_eq!(anchor, a.parent().unwrap());
    assert!(unreachable.is_empty());
    if cfg!(windows) {
        let (anchor, unreachable) = layout_anchor(a, &[PathBuf::from("D:\\x")]);
        assert_eq!(anchor, a);
        assert_eq!(unreachable.len(), 1);
    }
}
