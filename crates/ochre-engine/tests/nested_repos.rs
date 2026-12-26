//! A project folder that is no repository but holds one, or several, through the real facade with
//! the fake agent: status, branches, the diff sources, commit, push and pull request, worktree
//! threads, checkpoints and rewind.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::source_control::{StackedAction, StackedRequest};
use ochre_engine::{Config, LaunchThread, NewWorktree, Ochre};
use ochre_git::ReviewSource;
use std::path::{Path, PathBuf};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(60);

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "git {args:?}: {said}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    for (key, value) in [("user.name", "t"), ("user.email", "t@example.com")] {
        git(dir, &["config", key, value]);
    }
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    git(dir, &["add", "a.txt"]);
    git(dir, &["commit", "-qm", "init"]);
    git(dir, &["branch", "side"]);
}

struct Env {
    ochre: Ochre,
    project: ProjectId,
    shop: PathBuf,
    base: PathBuf,
    _dirs: [ochre_testdir::TempDir; 2],
}

/// A project folder `shop` with the given repositories in it (`.` is the folder itself).
async fn env(repositories: &[&str]) -> Env {
    let home = ochre_testdir::tempdir().unwrap();
    let work = ochre_testdir::tempdir().unwrap();
    let base = std::fs::canonicalize(work.path()).unwrap();
    let base = PathBuf::from(base.to_string_lossy().trim_start_matches(r"\\?\"));
    let shop = base.join("shop");
    std::fs::create_dir_all(&shop).unwrap();
    std::fs::write(shop.join("README.md"), "readme\n").unwrap();
    for at in repositories {
        repo(&if *at == "." {
            shop.clone()
        } else {
            shop.join(at)
        });
    }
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
        .create_project("", shop.to_str().unwrap())
        .await
        .unwrap();
    Env {
        ochre,
        project,
        shop,
        base,
        _dirs: [home, work],
    }
}

impl Env {
    async fn thread(&self, worktree: Option<NewWorktree>) -> ThreadId {
        let args = LaunchThread {
            project_id: self.project.clone(),
            title: "t".into(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            prompt: Some("hello".into()),
            delegated_from: None,
        };
        let (thread, _) = self.ochre.launch_thread_in(args, worktree).await.unwrap();
        self.ochre.wait(&thread, WAIT).await.unwrap();
        // The generated branch name lands beside the turn.
        for _ in 0..200 {
            let named = self
                .worktree(&thread)
                .is_none_or(|w| !ochre_git::is_temporary_branch(&w.branch));
            if named {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        thread
    }

    fn worktree(&self, thread: &ThreadId) -> Option<WorktreeRef> {
        let view = self.ochre.read_thread(thread).unwrap();
        view.summary.thread.worktree
    }

    fn folder(&self, thread: &ThreadId) -> PathBuf {
        self.ochre.git_folder(Some(thread), None).unwrap()
    }

    async fn branches(&self, thread: Option<&ThreadId>) -> Vec<String> {
        let refs = self.ochre.refs(&self.project, thread, None).await.unwrap();
        refs.into_iter().map(|r| r.name).collect()
    }

    async fn switch(&self, thread: &ThreadId, name: &str, create: bool) -> Result<String, String> {
        self.ochre
            .switch_ref(&self.project, Some(thread), None, name, create)
            .await
            .map(|s| s.branch)
            .map_err(|e| e.to_string())
    }

    /// One write the fake agent asks about, allowed; returns once the turn has its checkpoints.
    async fn write(&self, thread: &ThreadId, file: &str) -> Turn {
        let o = &self.ochre;
        o.send(thread, &format!("write:{file}")).await.unwrap();
        o.wait(thread, WAIT).await.unwrap();
        let request = o.pending_requests(Some(thread)).pop().unwrap();
        o.respond(&request.id, RequestDecision::Allow)
            .await
            .unwrap();
        o.wait(thread, WAIT).await.unwrap();
        let deadline = tokio::time::Instant::now() + WAIT;
        let mut updates = o.subscribe();
        loop {
            let turn = o.read_thread(thread).unwrap().turns.pop().unwrap();
            let taken = &turn.folder_checkpoints;
            if !taken.is_empty() && taken.iter().all(|c| c.after.is_some())
                || tokio::time::Instant::now() > deadline
            {
                return turn;
            }
            let _ = tokio::time::timeout_at(deadline, updates.recv()).await;
        }
    }
}

fn names(files: &[ochre_git::FileDiff]) -> Vec<String> {
    files.iter().map(|f| f.path.clone()).collect()
}

/// Every flow in a plain folder whose only repository is at `at`, as in a repository.
async fn the_only_repository(at: &str) {
    let e = env(&[at]).await;
    let o = &e.ochre;
    let repo = e.shop.join(at);
    let thread = e.thread(None).await;
    assert!(ochre_git::same_folder(
        &o.git_folder(None, Some(&e.project)).unwrap(),
        &repo
    ));
    assert!(ochre_git::same_folder(&e.folder(&thread), &repo));
    // The agent stays in the project folder.
    assert!(ochre_git::same_folder(
        &o.workspace_root(Some(&thread), None).unwrap(),
        &e.shop
    ));

    // Status and the diff sources.
    std::fs::write(repo.join("a.txt"), "a\nb\n").unwrap();
    let status = o.vcs_status(e.folder(&thread), false).await;
    assert!(status.is_repo);
    assert_eq!(status.local.ref_name.as_deref(), Some("main"));
    assert_eq!(status.local.files.len(), 1);
    let review = o.review_diff(&thread, ReviewSource::Uncommitted, false);
    assert_eq!(names(&review.await.unwrap().files), ["a.txt"]);
    assert!(o.review_commits(&thread, None).await.is_ok());

    // Branches: list, create, switch. A thread in the project folder gets no worktree of it.
    assert_eq!(e.branches(None).await.len(), 2);
    assert_eq!(e.branches(Some(&thread)).await.len(), 2);
    assert_eq!(e.switch(&thread, "made", true).await.unwrap(), "made");
    assert_eq!(e.switch(&thread, "side", false).await.unwrap(), "side");
    assert_eq!(git(&repo, &["branch", "--show-current"]), "side");
    assert!(e.worktree(&thread).is_none());
    git(&repo, &["checkout", "-q", "--", "a.txt"]);
    e.switch(&thread, "main", false).await.unwrap();

    // The agent's change is named from the folder it works in.
    let turn = e.write(&thread, &format!("{at}/new.txt")).await;
    assert_eq!(turn.folder_checkpoints.len(), 1);
    let changed = o.diff_all(&thread, Some(&turn.id), false).await.unwrap();
    assert_eq!(names(&changed), [format!("{at}/new.txt")]);
    std::fs::remove_file(repo.join("new.txt")).unwrap();

    // A new worktree is one of the repository, inside a copy of the folder's layout.
    let own = e
        .thread(Some(NewWorktree {
            base_ref: Some("side".into()),
            ..Default::default()
        }))
        .await;
    let w = e.worktree(&own).unwrap();
    let checkout = Path::new(&w.path).join(at);
    assert!(ochre_git::same_folder(&e.folder(&own), &checkout));
    assert_eq!(git(&checkout, &["branch", "--show-current"]), w.branch);
    let turn = e.write(&own, &format!("{at}/own.txt")).await;
    assert!(checkout.join("own.txt").exists());
    o.rollback(&own, &turn.id, true).await.unwrap();
    assert!(!checkout.join("own.txt").exists());

    // A branch made there is the worktree's, and the record follows.
    assert_eq!(e.switch(&own, "renamed", true).await.unwrap(), "renamed");
    let after = e.worktree(&own).unwrap();
    assert_eq!(
        (after.path, after.branch),
        (w.path.clone(), "renamed".into())
    );

    // A branch another worktree has checked out moves the thread there, and the default branch
    // brings it back to the project folder, as in a repository.
    e.switch(&thread, "renamed", false).await.unwrap();
    let joined = e.worktree(&thread).unwrap();
    assert_eq!(joined.path, w.path);
    assert!(joined.task_folder.is_some());
    e.switch(&thread, "main", false).await.unwrap();
    assert!(e.worktree(&thread).is_none());

    // A draft can work in that worktree too.
    let draft = o.refs(&e.project, None, Some(&w.path)).await.unwrap();
    let current = draft.iter().find(|r| r.current).unwrap();
    assert_eq!(current.name, "renamed");

    // So can a thread in a worktree of the repository made by hand.
    let linked = e.base.join("linked");
    let to = linked.to_string_lossy().into_owned();
    git(&repo, &["worktree", "add", "-q", "-b", "by-hand", &to]);
    let there = e
        .thread(Some(NewWorktree {
            path: Some(to),
            ..Default::default()
        }))
        .await;
    assert_eq!(e.worktree(&there).unwrap().branch, "by-hand");
    assert!(ochre_git::same_folder(&e.folder(&there), &linked));
}

#[tokio::test]
async fn a_plain_folder_stands_for_its_only_repository() {
    the_only_repository("api").await;
}

#[tokio::test]
async fn a_plain_folder_stands_for_its_only_repository_two_levels_down() {
    the_only_repository("src/api").await;
}

#[tokio::test]
async fn a_plain_folder_stands_for_its_only_repository_three_levels_down() {
    the_only_repository("code/src/api").await;
}

#[tokio::test]
async fn the_only_repository_is_committed_pushed_and_gets_its_pull_request() {
    let e = env(&["src/api"]).await;
    let o = &e.ochre;
    let repo = e.shop.join("src/api");
    let bare = e.base.join("bare.git");
    git(&e.base, &["init", "-q", "--bare", "-b", "main", "bare.git"]);
    let github = "https://github.com/o/r.git";
    git(&repo, &["remote", "add", "origin", github]);
    let instead = format!(
        "url.{}.insteadOf",
        bare.to_string_lossy().replace('\\', "/")
    );
    git(&repo, &["config", &instead, github]);
    git(&repo, &["push", "-q", "-u", "origin", "main"]);
    let thread = e.thread(None).await;
    e.switch(&thread, "feat", true).await.unwrap();
    std::fs::write(repo.join("b.txt"), "b\n").unwrap();
    let request = StackedRequest {
        commit_message: Some("add b".into()),
        feature_branch: false,
        files: None,
        expected_branch: Some("feat".into()),
    };
    let done = o.run_git_action(
        e.folder(&thread),
        Some(thread.clone()),
        StackedAction::CommitPushPr,
        request,
        |_| {},
    );
    done.await.map_err(|f| f.message).unwrap();
    assert_eq!(git(&bare, &["log", "-1", "--format=%s", "feat"]), "add b");
    // It is found by the branch, and by the agent's own tools.
    let status = o.vcs_status(e.folder(&thread), true).await;
    let number = status.pr.unwrap().number;
    assert!(o.thread_has_forge(&thread));
    let scope = o.pr_scope(Some(&thread), None).unwrap();
    assert!(ochre_git::same_folder(&scope.cwd, &repo));
    let pages = o.pr_page_projects();
    assert_eq!(pages[0].repository, "o/r");
    assert!(number > 0);
}

#[tokio::test]
async fn with_several_repositories_each_is_named_and_switches_in_place() {
    let e = env(&["api", "web"]).await;
    let o = &e.ochre;
    let (api, web) = (e.shop.join("api"), e.shop.join("web"));
    let web_text = web.to_string_lossy().into_owned();
    let thread = e.thread(None).await;

    // A list says which repository it read; a switch has to be told.
    let listed = o.refs_in(&e.project, Some(&thread), None, None);
    let listed = listed.await.unwrap();
    assert!(listed.plain_folder);
    assert!(ochre_git::same_folder(
        Path::new(&listed.repository.unwrap()),
        &api
    ));
    assert_eq!(listed.repositories.len(), 2);
    let refused = e.switch(&thread, "side", false).await.unwrap_err();
    assert!(refused.contains("several repositories"), "{refused}");
    let in_web = |thread: ThreadId, name: &'static str, create| {
        let (o, project, web) = (o.clone(), e.project.clone(), web_text.clone());
        async move {
            o.switch_ref_in(&project, Some(&thread), None, Some(&web), name, create)
                .await
                .map_err(|e| e.to_string())
        }
    };
    in_web(thread.clone(), "side", false).await.unwrap();
    assert_eq!(git(&web, &["branch", "--show-current"]), "side");
    assert_eq!(git(&api, &["branch", "--show-current"]), "main");

    // Agents name one by path or name, and are told the choice.
    let named = o.git_folder_in(Some(&thread), None, Some("web")).unwrap();
    assert!(ochre_git::same_folder(&named, &web));
    let open = o.git_folder_in(Some(&thread), None, None).unwrap_err();
    assert!(open.to_string().contains("api"), "{open}");
    assert!(o.git_folder_in(Some(&thread), None, Some("nope")).is_err());
    o.review_commits_in(&thread, None, Some("web"))
        .await
        .unwrap();
    let by_name = o.refs_in(&e.project, Some(&thread), None, Some("web"));
    let read = by_name.await.unwrap().repository.unwrap();
    assert!(ochre_git::same_folder(Path::new(&read), &web));

    // In a worktree thread one repository's branch changes without moving the thread.
    let own = e.thread(Some(NewWorktree::default())).await;
    let before = e.worktree(&own).unwrap();
    let web_there = Path::new(&before.path).join("web");
    let text = web_there.to_string_lossy().into_owned();
    let made = o.switch_ref_in(&e.project, Some(&own), None, Some(&text), "extra", true);
    made.await.unwrap();
    assert_eq!(git(&web_there, &["branch", "--show-current"]), "extra");
    assert_eq!(e.worktree(&own).unwrap(), before);
    // One that is checked out elsewhere is refused.
    let refused = in_web(thread.clone(), "extra", false).await.unwrap_err();
    assert!(refused.contains("checked out in"), "{refused}");
    assert!(e.worktree(&thread).is_none());
}

#[tokio::test]
async fn a_repository_inside_a_repository_is_a_choice_beside_it() {
    let e = env(&[".", "tools"]).await;
    let o = &e.ochre;
    let thread = e.thread(None).await;
    assert!(ochre_git::same_folder(&e.folder(&thread), &e.shop));
    let listed = o.refs_in(&e.project, Some(&thread), None, None);
    let listed = listed.await.unwrap();
    assert!(!listed.plain_folder);
    assert_eq!(listed.repositories.len(), 2);
    let tools = listed.repositories[1].path.clone();
    let pick = o.switch_ref_in(&e.project, Some(&thread), None, Some(&tools), "side", false);
    pick.await.unwrap();
    assert_eq!(
        git(Path::new(&tools), &["branch", "--show-current"]),
        "side"
    );
    assert_eq!(git(&e.shop, &["branch", "--show-current"]), "main");
    // Unnamed, the folder's own switches, as before.
    e.switch(&thread, "side", false).await.unwrap();
    assert_eq!(git(&e.shop, &["branch", "--show-current"]), "side");
}

#[tokio::test]
async fn a_submodule_stays_its_repositorys() {
    let e = env(&["."]).await;
    repo(&e.base.join("lib"));
    let lib = e.base.join("lib").to_string_lossy().into_owned();
    git(&e.shop, &["submodule", "add", "-q", &lib, "lib"]);
    git(&e.shop, &["commit", "-qm", "sub"]);
    let thread = e.thread(None).await;
    let listed = e.ochre.refs_in(&e.project, Some(&thread), None, None);
    assert_eq!(listed.await.unwrap().repositories.len(), 1);
    assert!(ochre_git::same_folder(&e.folder(&thread), &e.shop));
}

#[tokio::test]
async fn a_folder_without_any_repository_stays_plain_until_one_appears() {
    let e = env(&[]).await;
    let o = &e.ochre;
    let thread = e.thread(None).await;
    assert!(ochre_git::same_folder(&e.folder(&thread), &e.shop));
    assert!(o.refs(&e.project, Some(&thread), None).await.is_err());
    repo(&e.shop.join("late"));
    // Naming it looks again at once.
    let found = o.git_folder_in(Some(&thread), None, Some("late")).unwrap();
    assert!(ochre_git::same_folder(&found, &e.shop.join("late")));
    assert_eq!(e.branches(Some(&thread)).await.len(), 2);
}
