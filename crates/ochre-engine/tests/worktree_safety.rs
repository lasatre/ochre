//! Threads that share a checkout or a worktree: what one does to it waits for the others.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::cleanup::CleanupOutcome;
use ochre_engine::source_control::{StackedAction, StackedRequest};
use ochre_engine::{Config, LaunchThread, NewWorktree, Ochre};
use ochre_wire::threads::WorkspaceTarget;
use std::path::{Path, PathBuf};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(60);

struct Env {
    ochre: Ochre,
    project: ProjectId,
    repo: PathBuf,
    _dirs: (ochre_testdir::TempDir, ochre_testdir::TempDir),
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

async fn env() -> Env {
    let home = ochre_testdir::tempdir().unwrap();
    let work = ochre_testdir::tempdir().unwrap();
    let repo = work.path().join("repo");
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@t"]);
    std::fs::write(repo.join("sub/a.txt"), "a\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
    git(&repo, &["branch", "other"]);
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: None,
        gh_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-gh"))),
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let project = ochre
        .create_project("", repo.to_str().unwrap())
        .await
        .unwrap();
    Env {
        ochre,
        project,
        repo,
        _dirs: (home, work),
    }
}

impl Env {
    fn thread(&self, project: &ProjectId, title: &str, prompt: Option<&str>) -> LaunchThread {
        LaunchThread {
            project_id: project.clone(),
            title: title.into(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            prompt: prompt.map(str::to_owned),
            delegated_from: None,
        }
    }

    async fn hang(&self, project: &ProjectId, title: &str) -> ThreadId {
        let args = self.thread(project, title, Some("hang"));
        let (thread, turn) = self.ochre.launch_thread(args).await.unwrap();
        let turn = turn.unwrap();
        for _ in 0..600 {
            if self
                .ochre
                .read(|s| s.turns[&turn].status == TurnStatus::Running)
            {
                return thread;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the turn never started");
    }

    async fn stop(&self, thread: &ThreadId) {
        self.ochre.interrupt(thread).await.unwrap();
        self.ochre.wait(thread, WAIT).await.unwrap();
    }

    async fn worktree(&self, title: &str) -> (ThreadId, WorktreeRef) {
        let args = self.thread(&self.project, title, None);
        let (thread, _) = self
            .ochre
            .launch_thread_in(args, Some(NewWorktree::default()))
            .await
            .unwrap();
        let w = self.ochre.read(|s| s.threads[&thread].worktree.clone());
        (thread, w.unwrap())
    }

    /// Another thread, moved to `worktree`.
    async fn joins(&self, title: &str, worktree: WorktreeRef) -> ThreadId {
        let args = self.thread(&self.project, title, None);
        let (thread, _) = self.ochre.launch_thread(args).await.unwrap();
        self.ochre
            .dispatch(Command::SetThreadWorktree {
                thread_id: thread.clone(),
                worktree: Some(worktree),
            })
            .await
            .unwrap();
        thread
    }

    async fn settle(&self, thread: &ThreadId) {
        let shelf = Shelf {
            settled_at: Some(1),
            ..Default::default()
        };
        self.ochre.set_shelf(thread, shelf).await.unwrap();
    }
}

/// T3 #38271, #49294 and #61368.
#[tokio::test]
async fn a_branch_is_not_switched_under_a_thread_that_works_in_the_checkout() {
    let e = env().await;
    let sub = e.repo.join("sub");
    let nested = e
        .ochre
        .create_project("", sub.to_str().unwrap())
        .await
        .unwrap();
    let pick = |name: &'static str, create| {
        let e = &e;
        async move {
            e.ochre
                .switch_ref(&e.project, None, None, name, create)
                .await
                .map_err(|x| x.to_string())
        }
    };
    let commit_on_new_branch = || {
        e.ochre.run_git_action(
            e.repo.clone(),
            None,
            StackedAction::Commit,
            StackedRequest {
                commit_message: Some("Change it".into()),
                feature_branch: true,
                files: None,
                expected_branch: None,
            },
            |_| {},
        )
    };
    std::fs::write(e.repo.join("new.txt"), "new\n").unwrap();
    let busy = "is still working in this checkout. Wait for it to finish, or use a worktree for a separate branch.";
    for project in [&e.project, &nested] {
        let thread = e.hang(project, "Busy one").await;
        for (name, create) in [("other", false), ("fresh", true)] {
            let error = pick(name, create).await.unwrap_err();
            assert!(error.ends_with(&format!("'Busy one' {busy}")), "{error}");
        }
        let error = commit_on_new_branch().await.unwrap_err();
        assert!(error.message.contains(busy), "{}", error.message);
        assert_eq!(git(&e.repo, &["branch", "--show-current"]), "main");
        // Its own checkout is not theirs.
        let (_, own) = e.worktree("Elsewhere").await;
        e.ochre
            .switch_ref(&e.project, None, Some(&own.path), "other", false)
            .await
            .unwrap();
        git(Path::new(&own.path), &["checkout", "-q", "--detach"]);
        e.stop(&thread).await;
    }
    // A thread in a worktree of the repository works in another checkout.
    let (away, _) = e.worktree("Away").await;
    e.ochre.send(&away, "hang").await.unwrap();
    assert_eq!(pick("other", false).await.unwrap().branch, "other");
    assert_eq!(git(&e.repo, &["branch", "--show-current"]), "other");
    e.stop(&away).await;
    commit_on_new_branch().await.unwrap();
}

/// T3 #59129 and #52116: "Delete the worktree too?" is asked before the answer.
#[tokio::test]
async fn a_worktree_someone_still_uses_is_not_deleted() {
    let e = env().await;
    let (first, w) = e.worktree("First").await;
    let path = PathBuf::from(&w.path);
    assert_eq!(e.ochre.sole_worktree(&first).as_ref(), Some(&w.path));
    let inside = WorktreeRef {
        path: path.join("sub").to_string_lossy().into_owned(),
        ..w.clone()
    };
    e.ochre.delete_thread(&first).await.unwrap();
    for at in [w.clone(), inside] {
        let joined = e.joins("Joined", at).await;
        let refused = e
            .ochre
            .remove_worktree(&e.project, w.path.clone(), vec![])
            .await;
        assert_eq!(
            refused.unwrap_err(),
            "The worktree is still used by a thread."
        );
        assert!(path.join("sub/a.txt").exists());
        e.ochre.delete_thread(&joined).await.unwrap();
    }
    let project = e
        .ochre
        .create_project("Inner", path.join("sub").to_str().unwrap())
        .await
        .unwrap();
    let (keeper, same) = (e.joins("Keeper", w.clone()).await, e.ochre.clone());
    assert_eq!(same.sole_worktree(&keeper), None, "a project lives in it");
    same.delete_thread(&keeper).await.unwrap();
    let refused = e
        .ochre
        .remove_worktree(&e.project, w.path.clone(), vec![])
        .await;
    assert!(refused.unwrap_err().contains("still used by the project"));
    e.ochre.delete_project(&project).await.unwrap();
    e.ochre
        .remove_worktree(&e.project, w.path.clone(), vec![])
        .await
        .unwrap();
    assert!(!path.exists());
}

/// A thread of another project can move into a worktree; the project it came from does not take
/// it along when it goes.
#[tokio::test]
async fn deleting_a_project_keeps_a_worktree_a_thread_of_another_project_moved_to() {
    let e = env().await;
    let (_, shared) = e.worktree("Shared").await;
    let (_, unused) = e.worktree("Unused").await;
    let (_, linked) = e.worktree("Linked").await;
    // What an agent linked into a worktree is not the worktree's.
    let outside = ochre_testdir::tempdir().unwrap();
    std::fs::write(outside.path().join("mine.txt"), "mine").unwrap();
    std::fs::write(
        e.repo.join(".git/info/exclude"),
        "link
",
    )
    .unwrap();
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(Path::new(&linked.path).join("link"))
            .arg(outside.path())
            .output()
            .unwrap()
            .status
            .success()
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), Path::new(&linked.path).join("link")).unwrap();

    let other = ochre_testdir::tempdir().unwrap();
    let other = e
        .ochre
        .create_project("Other", other.path().to_str().unwrap())
        .await
        .unwrap();
    let args = e.thread(&other, "Guest", None);
    let (guest, _) = e.ochre.launch_thread(args).await.unwrap();
    let target = WorkspaceTarget::Directory {
        path: shared.path.clone(),
    };
    e.ochre.move_thread_workspace(&guest, target).await.unwrap();

    e.ochre.delete_project(&e.project).await.unwrap();
    for gone in [&unused.path, &linked.path] {
        for _ in 0..400 {
            if !Path::new(gone).exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!Path::new(gone).exists(), "{gone}");
    }
    assert!(Path::new(&shared.path).join("sub/a.txt").exists());
    assert_eq!(
        std::fs::read_to_string(outside.path().join("mine.txt")).unwrap(),
        "mine"
    );
}

/// T3 #50790.
#[tokio::test]
async fn cleanup_keeps_a_worktree_with_a_thread_in_a_folder_inside_it() {
    let e = env().await;
    let (owner, w) = e.worktree("Owner").await;
    let inside = Path::new(&w.path).join("sub");
    e.joins(
        "Inside",
        WorktreeRef {
            path: inside.to_string_lossy().into_owned(),
            ..w.clone()
        },
    )
    .await;
    let mut settings = e.ochre.settings();
    settings.worktree_cleanup.unchanged = true;
    e.ochre.update_settings(settings).unwrap();
    e.ochre.set_archived(&owner, true).await.unwrap();
    let report = e.ochre.run_cleanup().await;
    let entry = report.entries.iter().find(|x| x.path == w.path).unwrap();
    assert_eq!(
        (entry.outcome, entry.reason.as_str()),
        (CleanupOutcome::Kept, "Shared by 2 threads")
    );
    assert!(inside.is_dir());
}

/// T3 #55841.
#[tokio::test]
async fn the_settle_action_waits_for_the_last_open_thread_in_the_worktree() {
    let e = env().await;
    e.ochre
        .set_project_scripts(
            &e.project,
            vec![ProjectScript {
                name: "wrap up".into(),
                command: "echo done >> settled.txt".into(),
                run_on_settle: true,
                ..Default::default()
            }],
        )
        .await
        .unwrap();
    let ran = |w: &WorktreeRef| {
        std::fs::read(Path::new(&w.path).join("settled.txt"))
            .map_or(0, |b| b.iter().filter(|b| **b == b'\n').count())
    };
    let runs = async |w: &WorktreeRef| {
        for _ in 0..600 {
            if ran(w) > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // Long enough for a second one to show.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        ran(w)
    };
    // The last one settles: once for both.
    let (first, w) = e.worktree("First").await;
    let second = e.joins("Second", w.clone()).await;
    e.settle(&first).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(ran(&w), 0, "the second one still works there");
    e.settle(&second).await;
    assert_eq!(runs(&w).await, 1);
    // The last one goes: the first one's runs then.
    let (first, w) = e.worktree("First").await;
    let second = e.joins("Second", w.clone()).await;
    e.settle(&first).await;
    e.ochre.delete_thread(&second).await.unwrap();
    assert_eq!(runs(&w).await, 1);
}

/// Deleting a project takes clean worktrees along, and a clean one can still hold commits that
/// are nowhere else.
#[tokio::test]
async fn deleting_a_project_loses_no_commits() {
    let e = env().await;
    let (_, on_branch) = e.worktree("On a branch").await;
    let (_, detached) = e.worktree("Detached").await;
    git(Path::new(&detached.path), &["checkout", "-q", "--detach"]);
    let commit = |w: &WorktreeRef| {
        let path = Path::new(&w.path);
        std::fs::write(path.join("work.txt"), &w.path).unwrap();
        git(path, &["add", "."]);
        git(path, &["commit", "-qm", "work"]);
    };
    commit(&on_branch);
    commit(&detached);
    let work = git(Path::new(&on_branch.path), &["rev-parse", "HEAD"]);
    e.ochre.delete_project(&e.project).await.unwrap();
    for _ in 0..400 {
        if !Path::new(&on_branch.path).exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!Path::new(&on_branch.path).exists());
    let branch = format!("refs/heads/{}", on_branch.branch);
    assert_eq!(git(&e.repo, &["rev-parse", &branch]), work);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(Path::new(&detached.path).join("work.txt").exists());
}

/// Cleanup can have removed the worktree since; "Revert files too" brings it back first
/// (T3 #35194).
#[tokio::test]
async fn reverting_a_turn_brings_a_removed_worktree_back() {
    let e = env().await;
    let (thread, w) = e.worktree("Removed").await;
    let turn = e.ochre.send(&thread, "hello").await.unwrap();
    e.ochre
        .wait(&thread, Duration::from_secs(30))
        .await
        .unwrap();
    e.ochre.disconnect_session(&thread).await.unwrap();
    // Until the agent's process has let go of the folder.
    for _ in 0..200 {
        if ochre_git::remove_worktree(&e.repo, Path::new(&w.path), false, true).is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!Path::new(&w.path).exists());
    e.ochre.rollback(&thread, &turn, true).await.unwrap();
    assert!(Path::new(&w.path).join("sub/a.txt").exists());
}
