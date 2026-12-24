//! Projects that span several repositories, through the real facade with the fake agent (T3's
//! `docs/user/multi-repo-projects.md`): worktree threads with one worktree per repository, turn
//! diffs and rewind per repository, the project's layout commands and who may run them.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::policy::{ManagedPolicy, PolicyDocument};
use ochre_engine::store::Store;
use ochre_engine::task_folders::LayoutKind;
use ochre_engine::{Config, LaunchThread, NewWorktree, Ochre};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(60);

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", "init"]);
}

/// A junction on Windows, which needs no privilege, and a symbolic link elsewhere.
fn link_dir(to: &Path, at: &Path) {
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            // It takes a slash for a switch.
            .args([at, to].map(|p| p.to_string_lossy().replace('/', "\\")))
            .output()
            .unwrap();
        assert!(made.status.success());
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, at).unwrap();
}

struct Env {
    ochre: Ochre,
    project: ProjectId,
    shop: PathBuf,
    base: PathBuf,
    _dirs: (ochre_testdir::TempDir, ochre_testdir::TempDir),
}

async fn env_with(policy: Option<serde_json::Value>) -> Env {
    let home = ochre_testdir::tempdir().unwrap();
    let work = ochre_testdir::tempdir().unwrap();
    let base = std::fs::canonicalize(work.path()).unwrap();
    let base = PathBuf::from(base.to_string_lossy().trim_start_matches(r"\\?\"));
    let shop = base.join("shop");
    repo(&shop.join("api"));
    repo(&shop.join("web"));
    std::fs::write(shop.join("README.md"), "readme\n").unwrap();
    let config = Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: None,
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    };
    let ochre = match policy {
        None => Ochre::open(config).await.unwrap(),
        Some(document) => {
            let store = Store::open(&home.path().join("ochre.sqlite")).unwrap();
            let policy = ManagedPolicy::from_document(
                "test",
                Some(PolicyDocument::decode(&document).unwrap()),
            )
            .unwrap();
            Ochre::with_policy(config, store, policy).await.unwrap()
        }
    };
    let project = ochre
        .create_project("", shop.to_str().unwrap())
        .await
        .unwrap();
    Env {
        ochre,
        project,
        shop,
        base,
        _dirs: (home, work),
    }
}

async fn env() -> Env {
    env_with(None).await
}

fn launch(e: &Env, prompt: Option<&str>, mode: PermissionMode) -> LaunchThread {
    LaunchThread {
        project_id: e.project.clone(),
        title: String::new(),
        provider: ProviderKind::ClaudeCode,
        provider_instance: None,
        model: None,
        model_options: Default::default(),
        permission_mode: mode,
        prompt: prompt.map(str::to_owned),
        delegated_from: None,
    }
}

async fn worktree_thread(e: &Env, w: NewWorktree) -> ThreadId {
    let (thread, _) = e
        .ochre
        .launch_thread_in(
            launch(e, Some("hello"), PermissionMode::Supervised),
            Some(w),
        )
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    thread
}

fn worktree(e: &Env, thread: &ThreadId) -> WorktreeRef {
    e.ochre
        .read_thread(thread)
        .unwrap()
        .summary
        .thread
        .worktree
        .unwrap()
}

/// One write the fake agent asks about, allowed; the turn then settles with its checkpoints.
async fn write(e: &Env, thread: &ThreadId, file: &str) -> Turn {
    e.ochre
        .send(thread, &format!("write:{file}"))
        .await
        .unwrap();
    e.ochre.wait(thread, WAIT).await.unwrap();
    let request = e.ochre.pending_requests(Some(thread)).pop().unwrap();
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    e.ochre.wait(thread, WAIT).await.unwrap();
    let deadline = tokio::time::Instant::now() + WAIT;
    let mut rx = e.ochre.subscribe();
    loop {
        let turn = e
            .ochre
            .read_thread(thread)
            .unwrap()
            .turns
            .last()
            .cloned()
            .unwrap();
        // The project folder of a plain project is no repository: only its repositories have
        // checkpoints.
        if !turn.folder_checkpoints.is_empty()
            && turn.folder_checkpoints.iter().all(|c| c.after.is_some())
            || tokio::time::Instant::now() > deadline
        {
            return turn;
        }
        let _ = tokio::time::timeout_at(deadline, rx.recv()).await;
    }
}

fn names(files: &[ochre_git::FileDiff]) -> Vec<String> {
    files.iter().map(|f| f.path.clone()).collect()
}

#[tokio::test]
async fn a_worktree_thread_gets_a_worktree_per_repository_and_diffs_and_rewinds_per_repository() {
    let e = env().await;
    let thread = worktree_thread(&e, NewWorktree::default()).await;
    let w = worktree(&e, &thread);
    let folder = w.task_folder.clone().expect("a task folder");
    assert_eq!(folder.repositories.len(), 2);
    assert!(!folder.project_is_worktree);
    let project = PathBuf::from(&w.path);
    for name in ["api", "web"] {
        assert_eq!(
            git(&project.join(name), &["branch", "--show-current"]),
            w.branch
        );
    }
    assert!(
        project.join("README.md").exists(),
        "plain files are linked in"
    );
    assert_eq!(
        git(&e.shop.join("api"), &["branch", "--show-current"]),
        "main"
    );

    // The thread's folders: its repositories, granted to the agent (outside its own folder).
    let reached = e.ochre.thread_folders(&thread);
    assert_eq!(reached.folders.len(), 2);
    assert!(reached.folders.iter().all(|f| f.is_git_repository));

    let first = write(&e, &thread, "api/one.txt").await;
    let second = write(&e, &thread, "web/two.txt").await;
    assert_eq!(first.folder_checkpoints.len(), 2);
    let api = project.join("api").to_string_lossy().into_owned();
    let web = project.join("web").to_string_lossy().into_owned();
    let in_api = e
        .ochre
        .diff_in(&thread, Some(&first.id), false, Some(&api))
        .await
        .unwrap();
    let in_web = e
        .ochre
        .diff_in(&thread, Some(&first.id), false, Some(&web))
        .await
        .unwrap();
    assert_eq!(names(&in_api), ["one.txt"]);
    assert!(in_web.is_empty(), "the first turn left web alone");
    let whole = e
        .ochre
        .diff_in(&thread, None, false, Some(&web))
        .await
        .unwrap();
    assert_eq!(names(&whole), ["two.txt"]);
    assert!(
        e.ochre
            .diff_in(&thread, None, false, Some("C:/elsewhere"))
            .await
            .is_err(),
        "a folder the thread does not reach is refused"
    );
    let repositories = e.ochre.thread_repositories(&thread);
    assert_eq!(repositories.len(), 2);

    // Rewinding the second turn puts web back and leaves api's file.
    assert!(project.join("web").join("two.txt").exists());
    let report = e
        .ochre
        .rollback_report(&thread, &second.id, true)
        .await
        .unwrap();
    assert!(report.unrestored.is_empty());
    assert!(!project.join("web").join("two.txt").exists());
    assert!(project.join("api").join("one.txt").exists());
    // Rewinding the first removes api's.
    e.ochre.rollback(&thread, &first.id, true).await.unwrap();
    assert!(!project.join("api").join("one.txt").exists());
}

#[tokio::test]
async fn a_repository_added_later_has_nothing_to_rewind_to_and_says_so() {
    let e = env().await;
    let api = e.shop.join("api").to_string_lossy().into_owned();
    let thread = worktree_thread(
        &e,
        NewWorktree {
            repositories: Some(vec![api]),
            ..Default::default()
        },
    )
    .await;
    let w = worktree(&e, &thread);
    assert_eq!(w.task_folder.as_ref().unwrap().repositories.len(), 1);
    let first = write(&e, &thread, "api/one.txt").await;
    let web = e.shop.join("web").to_string_lossy().into_owned();
    e.ochre
        .add_task_folder_repository(&thread, &web)
        .await
        .unwrap();
    let w = worktree(&e, &thread);
    assert_eq!(w.task_folder.as_ref().unwrap().repositories.len(), 2);
    assert_eq!(
        git(
            &PathBuf::from(&w.path).join("web"),
            &["branch", "--show-current"]
        ),
        w.branch,
        "the new worktree is on the thread's branch"
    );
    assert!(
        e.ochre
            .add_task_folder_repository(&thread, &web)
            .await
            .is_err()
    );
    let _second = write(&e, &thread, "web/two.txt").await;
    let report = e
        .ochre
        .rollback_report(&thread, &first.id, true)
        .await
        .unwrap();
    assert_eq!(report.unrestored, ["web"]);
    assert!(
        PathBuf::from(&w.path).join("web").join("two.txt").exists(),
        "web kept its contents"
    );
    assert!(!PathBuf::from(&w.path).join("api").join("one.txt").exists());
}

#[tokio::test]
async fn deleting_the_thread_with_cleanup_removes_every_worktree() {
    let e = env().await;
    let mut settings = e.ochre.settings();
    settings.worktree_cleanup.on_delete = true;
    e.ochre.update_settings(settings).unwrap();
    let thread = worktree_thread(&e, NewWorktree::default()).await;
    let w = worktree(&e, &thread);
    let folder = w.task_folder.clone().unwrap();
    assert!(Path::new(&folder.root).exists());
    e.ochre.delete_thread(&thread).await.unwrap();
    let deadline = tokio::time::Instant::now() + WAIT;
    while Path::new(&folder.root).exists() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!Path::new(&folder.root).exists(), "the whole folder went");
    assert_eq!(
        git(&e.shop.join("api"), &["worktree", "list"])
            .lines()
            .count(),
        1
    );
    assert!(e.shop.join("README.md").exists());
}

/// "Delete the worktree too?" answered with yes: the whole folder goes, as in T3.
#[tokio::test]
async fn deleting_the_worktree_too_removes_the_whole_task_folder() {
    let e = env().await;
    let thread = worktree_thread(&e, NewWorktree::default()).await;
    let w = worktree(&e, &thread);
    let folder = w.task_folder.clone().unwrap();
    e.ochre.delete_thread(&thread).await.unwrap();
    let answer = e
        .ochre
        .remove_worktree(&e.project, w.path.clone(), vec![])
        .await;
    assert_eq!(answer, Ok(()));
    assert!(!Path::new(&folder.root).exists(), "the whole folder went");
    for name in ["api", "web"] {
        let source = e.shop.join(name);
        assert_eq!(git(&source, &["worktree", "list"]).lines().count(), 1);
        assert!(source.join("a.txt").exists());
        git(&source, &["rev-parse", &w.branch]);
    }
    assert!(e.shop.join("README.md").exists());
}

/// Work saved nowhere else is named in the question, and goes only when it was.
#[tokio::test]
async fn deleting_the_worktree_too_keeps_work_the_user_was_not_told_of() {
    let e = env().await;
    let thread = worktree_thread(&e, NewWorktree::default()).await;
    let w = worktree(&e, &thread);
    let root = PathBuf::from(w.task_folder.clone().unwrap().root);
    let at = PathBuf::from(&w.path);
    assert_eq!(e.ochre.unsaved_in_worktree(&thread).await, vec![]);

    // The branch keeps a commit; nothing keeps one made on a detached HEAD.
    std::fs::write(at.join("api/b.txt"), "b").unwrap();
    git(&at.join("api"), &["add", "."]);
    git(&at.join("api"), &["commit", "-qm", "on the branch"]);
    assert_eq!(e.ochre.unsaved_in_worktree(&thread).await, vec![]);
    git(&at.join("api"), &["checkout", "-q", "--detach"]);
    std::fs::write(at.join("api/c.txt"), "c").unwrap();
    git(&at.join("api"), &["add", "."]);
    git(&at.join("api"), &["commit", "-qm", "on no branch"]);
    std::fs::write(at.join("web/a.txt"), "changed").unwrap();
    std::fs::write(at.join("notes.txt"), "beside the links").unwrap();
    let unsaved = e.ochre.unsaved_in_worktree(&thread).await;
    let reasons: Vec<&str> = unsaved.iter().map(|u| u.reason.as_str()).collect();
    assert_eq!(
        reasons,
        [
            "has 1 commit on no branch",
            "has uncommitted changes (1 file)",
            "has files that exist only in this folder"
        ]
    );
    let told: Vec<String> = unsaved.into_iter().map(|u| u.path).collect();
    e.ochre.delete_thread(&thread).await.unwrap();

    // Leaving any one out keeps all of it.
    for left_out in 0..told.len() {
        let mut some = told.clone();
        let missing = some.remove(left_out);
        let kept = e.ochre.remove_worktree(&e.project, w.path.clone(), some);
        let kept = kept.await.unwrap_err();
        assert!(kept.starts_with(&format!("Kept {missing} (")), "{kept}");
        for file in ["api/c.txt", "web/a.txt", "notes.txt", "README.md"] {
            assert!(at.join(file).exists(), "{file}");
        }
    }
    let answer = e.ochre.remove_worktree(&e.project, w.path.clone(), told);
    assert_eq!(answer.await, Ok(()));
    assert!(!root.exists());
}

/// What a link in the folder leads to is never deleted, nor a folder the record does not mean.
#[tokio::test]
async fn deleting_the_worktree_too_does_not_follow_links_or_leave_the_worktrees_folder() {
    let e = env().await;
    let precious = e.base.join("precious");
    std::fs::create_dir_all(precious.join("sub")).unwrap();
    std::fs::write(precious.join("sub/keep.txt"), "keep").unwrap();
    let thread = worktree_thread(&e, NewWorktree::default()).await;
    let w = worktree(&e, &thread);
    let root = PathBuf::from(w.task_folder.clone().unwrap().root);
    let at = PathBuf::from(&w.path);
    link_dir(&precious, &at.join("web/linked"));
    link_dir(&precious, &at.join("linked"));
    std::fs::write(at.join("notes.txt"), "mine").unwrap();
    let told = e.ochre.unsaved_in_worktree(&thread).await;
    let told: Vec<String> = told.into_iter().map(|u| u.path).collect();
    e.ochre.delete_thread(&thread).await.unwrap();

    // The folder swapped for a link to somewhere else.
    let away = e.base.join("away");
    // The agent's process may still be on its way out of the folder.
    let deadline = std::time::Instant::now() + WAIT;
    while let Err(error) = std::fs::rename(&root, &away) {
        assert!(std::time::Instant::now() < deadline, "{error}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    link_dir(&away, &root);
    let again = |told: Vec<String>| e.ochre.remove_worktree(&e.project, w.path.clone(), told);
    assert!(again(told.clone()).await.is_err());
    let inside = at.strip_prefix(&root).unwrap();
    assert!(away.join(inside).join("notes.txt").exists());
    assert!(away.join(inside).join("web/a.txt").exists());
    std::fs::remove_dir(&root)
        .or_else(|_| std::fs::remove_file(&root))
        .unwrap();
    std::fs::rename(&away, &root).unwrap();

    assert_eq!(again(told).await, Ok(()));
    assert!(!root.exists());
    assert!(precious.join("sub/keep.txt").exists());
    assert!(e.shop.join("README.md").exists());
    assert!(e.shop.join("web/a.txt").exists());
}

/// A thread anywhere in the folder keeps all of it, and is not asked about the others' work.
#[tokio::test]
async fn deleting_the_worktree_too_keeps_a_folder_another_thread_is_in() {
    let e = env().await;
    let thread = worktree_thread(&e, NewWorktree::default()).await;
    let w = worktree(&e, &thread);
    let web = Path::new(&w.path).join("web");
    let inner = e
        .ochre
        .create_project("Inner", web.to_str().unwrap())
        .await
        .unwrap();
    assert_eq!(e.ochre.sole_worktree(&thread), None);
    e.ochre.delete_thread(&thread).await.unwrap();
    let again = || e.ochre.remove_worktree(&e.project, w.path.clone(), vec![]);
    let refused = again().await.unwrap_err();
    assert_eq!(
        refused,
        "The worktree is still used by the project \"Inner\"."
    );
    assert!(web.join("a.txt").exists() && Path::new(&w.path).join("api/a.txt").exists());
    e.ochre.delete_project(&inner).await.unwrap();
    assert_eq!(again().await, Ok(()));
}

/// A worktree nobody was told has unsaved work stays; one with a single repository too.
#[tokio::test]
async fn a_single_worktree_with_untold_work_stays() {
    let e = env().await;
    let api = e.shop.join("api");
    let project = e.ochre.create_project("", api.to_str().unwrap());
    let project = project.await.unwrap();
    let tree = e._dirs.0.path().join("worktrees").join("api").join("one");
    git(
        &api,
        &["worktree", "add", "-q", "-b", "one", tree.to_str().unwrap()],
    );
    std::fs::write(tree.join("new.txt"), "x").unwrap();
    let path = tree.to_string_lossy().into_owned();
    let kept = e
        .ochre
        .remove_worktree(&project, path.clone(), vec![])
        .await;
    assert_eq!(
        kept.unwrap_err(),
        format!("Kept {path} (has uncommitted changes (1 file)).")
    );
    assert!(tree.join("new.txt").exists());
    let told = vec![path.clone()];
    assert_eq!(e.ochre.remove_worktree(&project, path, told).await, Ok(()));
    assert!(!tree.exists());
}

#[tokio::test]
async fn a_missing_task_folder_comes_back_before_the_next_turn() {
    let e = env().await;
    // A named branch: no background agent is started in the folder to name it.
    let thread = worktree_thread(
        &e,
        NewWorktree {
            branch: Some("feature/restore".into()),
            ..Default::default()
        },
    )
    .await;
    let w = worktree(&e, &thread);
    let folder = w.task_folder.clone().unwrap();
    // The repositories' worktrees go missing, as when something else cleaned them up.
    for r in &folder.repositories {
        ochre_git::remove_worktree(
            Path::new(&r.repository_path),
            Path::new(&r.worktree_path),
            false,
            true,
        )
        .unwrap();
        assert!(!Path::new(&r.worktree_path).exists());
    }
    // The next session start puts them back.
    e.ochre.set_archived(&thread, true).await.unwrap();
    e.ochre.set_archived(&thread, false).await.unwrap();
    e.ochre.send(&thread, "again").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let project = PathBuf::from(&w.path);
    for name in ["api", "web"] {
        assert_eq!(
            git(&project.join(name), &["branch", "--show-current"]),
            w.branch
        );
    }
}

#[tokio::test]
async fn tracked_folders_are_added_and_removed_per_machine() {
    let e = env().await;
    let outside = e.base.join("elsewhere");
    repo(&outside);
    let found = e.ochre.project_folders(&e.project).unwrap();
    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|f| f.discovered));
    e.ochre
        .track_folders(
            &e.project,
            vec![TrackedFolder {
                path: outside.to_string_lossy().into_owned(),
                name: String::new(),
            }],
        )
        .await
        .unwrap();
    let held = e.ochre.project_folders(&e.project).unwrap();
    assert_eq!(held.len(), 3);
    assert_eq!(held[2].name, "elsewhere");
    assert!(!held[2].discovered);
    // Inside the project, around it, relative and missing folders are refused.
    for bad in [
        e.shop.join("api").to_string_lossy().into_owned(),
        e.base.to_string_lossy().into_owned(),
        "relative/folder".to_owned(),
        e.base.join("nope").to_string_lossy().into_owned(),
    ] {
        let result = e
            .ochre
            .track_folders(
                &e.project,
                vec![TrackedFolder {
                    path: bad.clone(),
                    name: String::new(),
                }],
            )
            .await;
        assert!(result.is_err(), "{bad} was accepted");
    }
    // The tracked folder takes part in a worktree thread and its worktree is laid out beside
    // the project folder (the anchor is their common parent).
    let thread = worktree_thread(&e, NewWorktree::default()).await;
    let w = worktree(&e, &thread);
    let folder = w.task_folder.unwrap();
    assert_eq!(folder.repositories.len(), 3);
    let there = Path::new(&folder.root).join("elsewhere");
    assert_eq!(git(&there, &["branch", "--show-current"]), w.branch);
    e.ochre
        .untrack_folders(&e.project, vec![outside.to_string_lossy().into_owned()])
        .await
        .unwrap();
    assert_eq!(e.ochre.project_folders(&e.project).unwrap().len(), 2);
    assert!(
        outside.join("a.txt").exists(),
        "removing never deletes files"
    );
    // Cloning a repository into the project folder shows at once.
    repo(&e.shop.join("docs-site"));
    assert_eq!(e.ochre.project_folders(&e.project).unwrap().len(), 3);
}

fn layout_script() -> String {
    if cfg!(windows) {
        "git -C api worktree add -b %T3_WORKTREE_BRANCH% \"%T3_WORKTREE_PROJECT_PATH%\\api\" HEAD && git -C web worktree add -b %T3_WORKTREE_BRANCH% \"%T3_WORKTREE_PROJECT_PATH%\\web\" HEAD".to_owned()
    } else {
        "git -C api worktree add -b \"$T3_WORKTREE_BRANCH\" \"$T3_WORKTREE_PROJECT_PATH/api\" HEAD && git -C web worktree add -b \"$T3_WORKTREE_BRANCH\" \"$T3_WORKTREE_PROJECT_PATH/web\" HEAD".to_owned()
    }
}

#[tokio::test]
async fn a_layout_command_runs_only_as_approved_and_agents_need_full_access() {
    let e = env().await;
    let script = layout_script();
    std::fs::write(
        e.shop.join("t3.json"),
        json!({ "worktreeLayout": { "create": script } }).to_string(),
    )
    .unwrap();
    let shown = e.ochre.layout_commands(&e.project).unwrap();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].kind, LayoutKind::Create);
    assert!(!shown[0].approved);

    let attempt = |requested_by: Option<ThreadId>| {
        e.ochre.launch_thread_in(
            launch(&e, None, PermissionMode::Supervised),
            Some(NewWorktree {
                requested_by,
                ..Default::default()
            }),
        )
    };
    let refused = attempt(None).await.unwrap_err().to_string();
    assert!(refused.contains("nobody has approved"), "{refused}");

    // Approval is of the text that was shown.
    let stale = e.ochre.approve_layout_commands(
        &e.project,
        vec![(LayoutKind::Create, Some("something else".into()))],
    );
    assert!(stale.is_err());
    e.ochre
        .approve_layout_commands(&e.project, vec![(LayoutKind::Create, Some(script.clone()))])
        .unwrap();
    assert!(e.ochre.layout_commands(&e.project).unwrap()[0].approved);

    // An agent below Full access cannot have it run, even approved.
    let (agent, _) = e
        .ochre
        .launch_thread(launch(&e, None, PermissionMode::Supervised))
        .await
        .unwrap();
    let denied = attempt(Some(agent.clone())).await.unwrap_err().to_string();
    assert!(
        denied.contains("only have run from a thread in Full access"),
        "{denied}"
    );
    let (full, _) = e
        .ochre
        .launch_thread(launch(&e, None, PermissionMode::FullAccess))
        .await
        .unwrap();
    let (thread, _) = attempt(Some(full)).await.unwrap();
    let w = worktree(&e, &thread);
    assert!(w.task_folder.is_some());
    assert_eq!(
        git(
            &PathBuf::from(&w.path).join("api"),
            &["branch", "--show-current"]
        ),
        w.branch
    );

    // Withdrawing the approval blocks the next one; a changed command needs a new approval.
    e.ochre
        .approve_layout_commands(&e.project, vec![(LayoutKind::Create, None)])
        .unwrap();
    assert!(attempt(None).await.is_err());
}

#[tokio::test]
async fn the_managed_policy_turns_layout_commands_off() {
    let e = env_with(Some(json!({
        "schemaVersion": 1,
        "organization": "Example Corp",
        "limits": { "worktreeLayoutCommands": false }
    })))
    .await;
    let script = layout_script();
    std::fs::write(
        e.shop.join("t3.json"),
        json!({ "worktreeLayout": { "create": script } }).to_string(),
    )
    .unwrap();
    e.ochre
        .approve_layout_commands(&e.project, vec![(LayoutKind::Create, Some(script))])
        .unwrap();
    let error = e
        .ochre
        .launch_thread_in(
            launch(&e, None, PermissionMode::Supervised),
            Some(NewWorktree::default()),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("Example Corp"), "{error}");
    assert!(
        error.contains("project worktree layout commands"),
        "{error}"
    );
}

/// T3 #61279. Refs are files, so where names fold `feature` is the existing `Feature`.
#[tokio::test]
async fn a_branch_that_differs_only_in_case_is_left_alone() {
    let e = env().await;
    let api = e.shop.join("api");
    git(&api, &["checkout", "-q", "-b", "Feature"]);
    std::fs::write(api.join("work.txt"), "unmerged\n").unwrap();
    git(&api, &["add", "."]);
    git(&api, &["commit", "-qm", "work"]);
    let work = git(&api, &["rev-parse", "HEAD"]);
    git(&api, &["checkout", "-q", "main"]);

    let thread = worktree_thread(
        &e,
        NewWorktree {
            branch: Some("feature".into()),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(worktree(&e, &thread).branch, "feature-2");
    assert_eq!(git(&api, &["rev-parse", "refs/heads/Feature"]), work);
}

/// The branch is only this launch's to delete when no name it folds to was there before.
#[tokio::test]
async fn a_failed_launch_keeps_a_project_branch_that_differs_only_in_case() {
    let e = env().await;
    git(&e.shop, &["init", "-q", "-b", "main"]);
    std::fs::write(e.shop.join(".gitignore"), "api/\nweb/\n").unwrap();
    git(&e.shop, &["add", "."]);
    git(&e.shop, &["commit", "-qm", "init"]);
    git(&e.shop, &["branch", "Feature"]);
    let launched = e
        .ochre
        .launch_thread_in(
            launch(&e, None, PermissionMode::Supervised),
            Some(NewWorktree {
                branch: Some("feature".into()),
                ..Default::default()
            }),
        )
        .await;
    let branches = git(&e.shop, &["branch", "--format=%(refname:short)"]);
    assert!(
        branches.lines().any(|b| b == "Feature"),
        "{branches} after {launched:?}"
    );
}

/// Commits made on a detached HEAD are on no branch, and go with their worktree.
#[tokio::test]
async fn commits_on_no_branch_keep_their_repository_in_the_folder() {
    let e = env().await;
    let swept = worktree_thread(&e, NewWorktree::default()).await;
    let web = Path::new(&worktree(&e, &swept).path).join("web");
    git(&web, &["checkout", "-q", "--detach"]);
    std::fs::write(web.join("work.txt"), "work").unwrap();
    git(&web, &["add", "."]);
    git(&web, &["commit", "-qm", "work"]);
    let mut settings = e.ochre.settings();
    settings.worktree_cleanup.settled_after_days = Some(0);
    e.ochre.update_settings(settings).unwrap();
    let shelf = ochre_core::Shelf {
        settled_at: Some(1),
        ..Default::default()
    };
    e.ochre.set_shelf(&swept, shelf).await.unwrap();
    let report = e.ochre.run_cleanup().await;
    assert!(web.join("work.txt").exists(), "{:?}", report.entries);
}
