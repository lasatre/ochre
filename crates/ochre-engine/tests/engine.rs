//! End-to-end engine tests: the real facade, store, worker and Claude adapter, driving the
//! scripted `ochre-fake-claude` instead of a real model.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::{Config, LaunchThread, Ochre};
use std::path::{Path, PathBuf};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(30);

struct Env {
    ochre: Ochre,
    project: ProjectId,
    repo: PathBuf,
    _dirs: (ochre_testdir::TempDir, ochre_testdir::TempDir),
}

fn git(repo: &Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(repo)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn git_out(repo: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

async fn env() -> Env {
    let home = ochre_testdir::tempdir().unwrap();
    let repo_dir = ochre_testdir::tempdir().unwrap();
    let repo = repo_dir.path().to_path_buf();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("readme.txt"), "hi\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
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
        _dirs: (home, repo_dir),
    }
}

impl Env {
    async fn launch(&self, prompt: &str) -> (ThreadId, ThreadActivity) {
        let (thread, _) = self
            .ochre
            .launch_thread(LaunchThread {
                project_id: self.project.clone(),
                title: String::new(),
                provider: ProviderKind::ClaudeCode,
                provider_instance: None,
                model: None,
                model_options: Default::default(),
                permission_mode: PermissionMode::Supervised,
                prompt: Some(prompt.into()),
                delegated_from: None,
            })
            .await
            .unwrap();
        let activity = self.ochre.wait(&thread, WAIT).await.unwrap();
        (thread, activity)
    }

    async fn send(&self, thread: &ThreadId, prompt: &str) -> ThreadActivity {
        self.ochre.send(thread, prompt).await.unwrap();
        self.ochre.wait(thread, WAIT).await.unwrap()
    }

    fn last_text(&self, thread: &ThreadId) -> String {
        let view = self.ochre.read_thread(thread).unwrap();
        view.items
            .iter()
            .rev()
            .find_map(|i| match &i.kind {
                ItemKind::AssistantText { text } => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// The generated title lands shortly after launch; waits for it (or the deadline).
    async fn title_becomes(&self, thread: &ThreadId, want: &str) -> String {
        self.title_within(thread, want, WAIT).await
    }

    async fn title_within(&self, thread: &ThreadId, want: &str, limit: Duration) -> String {
        let deadline = tokio::time::Instant::now() + limit;
        let mut rx = self.ochre.subscribe();
        loop {
            let title = self.ochre.read_thread(thread).unwrap().summary.thread.title;
            if title == want || tokio::time::Instant::now() > deadline {
                return title;
            }
            let _ = tokio::time::timeout_at(deadline, rx.recv()).await;
        }
    }

    fn last_turn(&self, thread: &ThreadId) -> Turn {
        self.ochre
            .read_thread(thread)
            .unwrap()
            .turns
            .last()
            .cloned()
            .unwrap()
    }

    /// Turn checkpoints land just after the turn ends; wait for the after-checkpoint.
    async fn settled(&self, thread: &ThreadId) -> Turn {
        let deadline = tokio::time::Instant::now() + WAIT;
        let mut rx = self.ochre.subscribe();
        loop {
            let turn = self.last_turn(thread);
            if turn.checkpoint_after.is_some() || tokio::time::Instant::now() > deadline {
                return turn;
            }
            let _ = tokio::time::timeout_at(deadline, rx.recv()).await;
        }
    }
}

#[tokio::test]
async fn adding_a_folder_that_is_already_a_project_opens_that_project() {
    let e = env().await;
    let again = format!("{}/./", e.repo.display());
    let reopened = e.ochre.create_project("", &again).await.unwrap();
    assert_eq!(reopened, e.project);
    assert_eq!(e.ochre.list_projects().len(), 1);
}

#[tokio::test]
async fn new_projects_are_fresh_repositories_and_clones_add_the_clone() {
    let e = env().await;
    let fresh = e.ochre.new_project("scratch").await.unwrap();
    let project = e
        .ochre
        .list_projects()
        .into_iter()
        .find(|p| p.id == fresh)
        .unwrap();
    assert!(Path::new(&project.root).join(".git").exists());
    assert!(
        e.ochre.new_project("scratch").await.is_err(),
        "names are not reused"
    );
    assert!(e.ochre.new_project("../escape").await.is_err());

    let parent = ochre_testdir::tempdir().unwrap();
    let cloned = e
        .ochre
        .clone_project(
            &e.repo.to_string_lossy(),
            &parent.path().to_string_lossy(),
            None,
        )
        .await
        .unwrap();
    let clone = e
        .ochre
        .list_projects()
        .into_iter()
        .find(|p| p.id == cloned)
        .unwrap();
    assert!(Path::new(&clone.root).join("readme.txt").exists());

    // A folder of the repository, and what is no folder in it.
    std::fs::create_dir_all(e.repo.join("apps/web")).unwrap();
    std::fs::write(e.repo.join("apps/web/index.html"), "hi").unwrap();
    git(&e.repo, &["add", "."]);
    git(&e.repo, &["commit", "-m", "web"]);
    let all = e.repo.file_name().unwrap().to_string_lossy().into_owned();
    for (inside, name) in [
        ("apps/web", "web"),
        ("gone", &*all),
        ("../..", &*all),
        ("apps/../..", &*all),
    ] {
        let parent = ochre_testdir::tempdir().unwrap();
        let (from, to) = (e.repo.to_string_lossy(), parent.path().to_string_lossy());
        let id = e
            .ochre
            .clone_project(&from, &to, Some(inside))
            .await
            .unwrap();
        let made = e.ochre.list_projects().into_iter().find(|p| p.id == id);
        assert_eq!(made.unwrap().name, name, "{inside}");
    }
}

#[tokio::test]
async fn a_proposed_plan_waits_and_implement_builds_it() {
    let e = env().await;
    let (thread, _) = e
        .ochre
        .launch_thread(LaunchThread {
            project_id: e.project.clone(),
            title: String::new(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Plan,
            prompt: Some("plan".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let view = e.ochre.read_thread(&thread).unwrap();
    assert!(view.summary.plan_ready, "the plan waits for the user");
    assert_eq!(e.last_text(&thread), "waiting for feedback");
    assert!(view.items.iter().any(|i| matches!(
        &i.kind,
        ItemKind::ProposedPlan { markdown } if markdown.starts_with("# Paint the fence")
    )));

    e.ochre
        .implement_plan(&thread, PermissionMode::AcceptEdits)
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let view = e.ochre.read_thread(&thread).unwrap();
    assert_eq!(
        view.summary.thread.permission_mode,
        PermissionMode::AcceptEdits
    );
    assert!(!view.summary.plan_ready);
    assert!(e.last_text(&thread).starts_with(
        "echo: PLEASE IMPLEMENT THIS PLAN:
# Paint the fence"
    ));
}

async fn until_running(e: &Env, thread: &ThreadId) {
    for _ in 0..200 {
        if e.ochre.read_thread(thread).unwrap().summary.activity == ThreadActivity::Running
            && e.ochre
                .read_thread(thread)
                .unwrap()
                .turns
                .iter()
                .any(|t| t.status == TurnStatus::Running)
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the turn never started");
}

#[tokio::test]
async fn a_steer_joins_the_running_turn() {
    let e = env().await;
    let (thread, _) = e
        .ochre
        .launch_thread(LaunchThread {
            project_id: e.project.clone(),
            title: String::new(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::FullAccess,
            prompt: Some("slow".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    until_running(&e, &thread).await;
    e.ochre.steer(&thread, "also this").await.unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    let view = e.ochre.read_thread(&thread).unwrap();
    assert_eq!(view.turns.len(), 1, "the steer is part of the one turn");
    assert_eq!(view.turns[0].status, TurnStatus::Completed);
    assert_eq!(e.last_text(&thread), "steered: also this");
}

#[tokio::test]
async fn stop_holds_follow_ups_and_resume_runs_them() {
    let e = env().await;
    let (thread, _) = e
        .ochre
        .launch_thread(LaunchThread {
            project_id: e.project.clone(),
            title: String::new(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::FullAccess,
            prompt: Some("hang".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    until_running(&e, &thread).await;
    let queued = e.ochre.send(&thread, "after").await.unwrap();
    e.ochre.interrupt(&thread).await.unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    let turn = |id: &TurnId| {
        e.ochre
            .read_thread(&thread)
            .unwrap()
            .turns
            .into_iter()
            .find(|t| &t.id == id)
            .unwrap()
    };
    assert!(turn(&queued).held, "Stop holds the queue");
    e.ochre.resume_queue(&thread).await.unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    assert_eq!(turn(&queued).status, TurnStatus::Completed);
    assert!(e.last_text(&thread).starts_with("echo: after"));
}

fn provider_session(e: &Env, thread: &ThreadId) -> Option<String> {
    e.ochre
        .read(|s| s.threads[thread].provider_session_id.clone())
}

#[tokio::test]
async fn a_thread_keeps_its_claude_conversation_when_the_process_dies() {
    let e = env().await;
    let (thread, _) = e.launch("hello").await;
    let last_turn = |t: &ThreadId| e.ochre.read(|s| s.turns_of(t).last().cloned()).unwrap();
    let session = provider_session(&e, &thread);
    assert!(session.is_some());
    e.send(&thread, "die").await;
    let died = last_turn(&thread);
    assert!(
        matches!(&died.status, TurnStatus::Failed { message } if message.contains("the fake crashed")),
        "{died:?}"
    );
    e.send(&thread, "again").await;
    assert_eq!(e.last_text(&thread), "echo: again [resume-at=none]");
    assert_eq!(provider_session(&e, &thread), session);

    // A fork that has its own conversation goes on with it instead of branching off again.
    let at = last_turn(&thread).id;
    let fork = e.ochre.fork_thread(&thread, &at, "").await.unwrap();
    e.send(&fork, "forked").await;
    let forked = provider_session(&e, &fork);
    assert_ne!(forked, session);
    e.send(&fork, "die").await;
    e.send(&fork, "again").await;
    assert_eq!(e.last_text(&fork), "echo: again [resume-at=none]");
    assert_eq!(provider_session(&e, &fork), forked);
}

#[tokio::test]
async fn context_is_tracked_and_a_usage_limit_resumes_at_reset() {
    let e = env().await;
    let (thread, _) = e.launch("hello").await;
    let t = e.ochre.read_thread(&thread).unwrap().summary.thread;
    let context = t.context.expect("context reported");
    // The window of the default model, as the catalog has it.
    assert_eq!((context.used, context.window), (45013, Some(1_000_000)));

    e.send(&thread, "limit").await;
    let t = e.ochre.read_thread(&thread).unwrap().summary.thread;
    let limit = t.usage_limit.expect("the limit is recorded");
    assert_eq!(limit.label, "5-hour");
    assert!(limit.reset_at.is_some());
    assert!(!e.ochre.waits_for_later());
    e.ochre.set_auto_resume(&thread, true).await.unwrap();
    assert!(e.ochre.waits_for_later());
    for _ in 0..200 {
        if e.last_text(&thread)
            .starts_with("echo: Continue where you left off.")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        e.last_text(&thread)
            .starts_with("echo: Continue where you left off.")
    );
    assert!(
        e.ochre
            .read_thread(&thread)
            .unwrap()
            .summary
            .thread
            .usage_limit
            .is_none()
    );
}

#[tokio::test]
async fn compaction_and_fresh_sessions_leave_their_rows() {
    let e = env().await;
    let (thread, _) = e.launch("hello").await;
    e.send(&thread, "/compact").await;
    let view = e.ochre.read_thread(&thread).unwrap();
    assert!(view.items.iter().any(|i| matches!(
        i.kind,
        ItemKind::Compaction {
            before: Some(968_000),
            after: Some(21_900),
            running: false,
            ..
        }
    )));
    assert_eq!(
        view.summary.thread.context.as_ref().map(|c| c.used),
        Some(21_900)
    );
    let session = view.summary.thread.provider_session_id.clone();
    assert!(session.is_some());

    e.ochre.send_fresh(&thread, "start over").await.unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    let view = e.ochre.read_thread(&thread).unwrap();
    let last_turn = view.turns.last().unwrap().id.clone();
    assert!(
        view.items
            .iter()
            .any(|i| i.turn_id == last_turn && matches!(i.kind, ItemKind::NewSession))
    );
    assert_ne!(
        view.summary.thread.provider_session_id, session,
        "a new provider session"
    );
    assert!(e.last_text(&thread).starts_with("echo: start over"));
}

#[tokio::test]
async fn a_turn_streams_completes_and_records_the_session() {
    let e = env().await;
    let (thread, activity) = e.launch("hello there").await;
    assert_eq!(activity, ThreadActivity::Idle);
    assert_eq!(e.last_text(&thread), "echo: hello there [resume-at=none]");
    assert_eq!(e.last_turn(&thread).status, TurnStatus::Completed);
    let t = e.ochre.read_thread(&thread).unwrap();
    assert!(t.summary.thread.provider_session_id.is_some());
    let _ = t;
    assert_eq!(
        e.title_becomes(&thread, "Fake Generated Title").await,
        "Fake Generated Title"
    );
}

#[tokio::test]
async fn sessions_get_expanded_servers_stored_secrets_and_ochre_with_the_threads_token() {
    let e = env().await;
    e.ochre
        .mcp_server_save(
            None,
            None,
            "docs",
            Some(&serde_json::json!({ "command": "docs-mcp", "env": { "P": "${PATH}", "TOKEN": { "secret": "s3" } } })),
            true,
        )
        .unwrap();
    e.ochre.set_mcp_port(4321);
    let (thread, _) = e.launch("show-args").await;
    let shown: serde_json::Value = serde_json::from_str(&e.last_text(&thread)).unwrap();
    let config: serde_json::Value =
        serde_json::from_str(shown["mcp_config"].as_str().unwrap()).unwrap();
    let docs = &config["mcpServers"]["docs"]["env"];
    assert_eq!(docs["TOKEN"], "s3", "the stored secret is filled in");
    assert!(
        !docs["P"].as_str().unwrap().contains("${"),
        "${{PATH}} is expanded from the environment"
    );
    let ochre = &config["mcpServers"]["ochre"];
    assert_eq!(ochre["url"], "http://127.0.0.1:4321/mcp");
    let token = ochre["headers"]["Authorization"]
        .as_str()
        .unwrap()
        .strip_prefix("Bearer ")
        .unwrap()
        .to_owned();
    assert_eq!(e.ochre.thread_for_token(&token), Some(thread.clone()));
    assert_eq!(shown["allowed_tools"], "mcp__ochre");
    assert_eq!(shown["instructed"], true);
    // Ending the session (a tools change detaches it) revokes it.
    let mut overrides = ToolOverrides::default();
    overrides.mcp_servers.insert("docs".into(), false);
    e.ochre
        .set_thread_tool_overrides(&thread, overrides)
        .await
        .unwrap();
    // The stop runs as an effect, after the command returns.
    tokio::time::timeout(WAIT, async {
        while e.ochre.thread_for_token(&token).is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the token is revoked when the session stops");
}

#[tokio::test]
async fn delegated_tasks_wake_their_parent_or_hand_the_result_to_a_wait() {
    use ochre_engine::delegation::DelegateTask;
    let e = env().await;
    let (parent, _) = e.launch("hello").await;

    // Mode async: the child's result comes back to the parent as a message.
    let view = e
        .ochre
        .delegate_task(
            &parent,
            DelegateTask {
                task: "child work".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(view.title, "child work");
    assert_eq!(view.next, Some(ochre_engine::delegation::RUNNING_TASK_NEXT));
    let child = view.task_id.clone();
    e.ochre.wait(&child, WAIT).await.unwrap();
    let woke = tokio::time::timeout(WAIT, async {
        loop {
            let text = e.ochre.read(|s| {
                s.items
                    .values()
                    .filter(|i| i.thread_id == parent)
                    .filter_map(|i| match &i.kind {
                        ItemKind::UserMessage { text, .. } => Some(text.clone()),
                        _ => None,
                    })
                    .find(|t| t.starts_with("Delegated task"))
            });
            if let Some(t) = text {
                break t;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the parent is woken");
    // The agent reads all of it; the turn says that nobody wrote it.
    assert!(
        woke.starts_with(&format!(
            "Delegated task {child} (child work) in child thread {child} [completed]:\necho: child work"
        )),
        "{woke}"
    );
    e.ochre.wait(&parent, WAIT).await.unwrap();
    let (news, heard, seen) = e.ochre.read(|s| {
        let turn = s.turns_of(&parent).last().unwrap();
        let heard = s.items_of(&parent).any(|i| {
            matches!(&i.kind, ItemKind::AssistantText { text } if text.starts_with(&format!("echo: {woke}")))
        });
        let seen = ochre_engine::thread_notify::see(s, &parent, 0).unwrap();
        (turn.notification.clone().unwrap(), heard, seen)
    });
    assert_eq!(
        news,
        ochre_core::task_news::notification(&child, "child work", "completed")
    );
    assert!(heard, "the agent read other words");
    // As in T3, its end is told like any turn's.
    assert!(seen.observation.settled && !seen.observation.background_wake);
    let hits = e
        .ochre
        .read(|s| ochre_engine::thread_search::search(s, "in child thread", None, 10, 0));
    assert!(
        hits.iter()
            .all(|m| !matches!(m.source, ochre_engine::thread_search::Source::User)),
        "{hits:?}"
    );
    let done = e.ochre.task_view(&parent, &child, true).unwrap();
    assert_eq!(done.work_state, "result_available");
    assert!(done.summary.unwrap().starts_with("echo: child work"));
    e.ochre.wait(&parent, WAIT).await.unwrap();

    // Mode wait: the result comes back to the call, and no wake repeats it.
    let before = e.ochre.read(|s| s.turns_of(&parent).count());
    let view = e
        .ochre
        .delegate_task(
            &parent,
            DelegateTask {
                task: "quick".into(),
                wait_ms: Some(20_000),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(view.status, "completed");
    assert!(view.summary.unwrap().starts_with("echo: quick"));
    assert_eq!(e.ochre.read(|s| s.turns_of(&parent).count()), before);

    // A child never runs in a broader mode than its parent.
    let err = e
        .ochre
        .delegate_task(
            &parent,
            DelegateTask {
                task: "x".into(),
                permission_mode: Some(PermissionMode::FullAccess),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("broader than parent mode supervised")
    );

    // Isolation worktree: its own checkout; a question it asks reaches the parent.
    let view = e
        .ochre
        .delegate_task(
            &parent,
            DelegateTask {
                task: "ask".into(),
                worktree: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let child = view.task_id;
    let worktree = e
        .ochre
        .read(|s| s.threads.get(&child).and_then(|t| t.worktree.clone()))
        .expect("the child works in its own worktree");
    assert!(std::path::Path::new(&worktree.path).is_dir());
    tokio::time::timeout(WAIT, async {
        while !e.ochre.read(|s| {
            s.items.values().any(|i| {
                i.thread_id == parent
                    && matches!(&i.kind, ItemKind::UserMessage { text, .. } if text.contains("is blocked on a question"))
            })
        }) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the parent hears of the question");
    let asked = e.ochre.read(|s| {
        s.turns_of(&parent)
            .filter_map(|t| t.notification.as_ref())
            .any(|n| {
                n.outcome == ochre_core::task_news::QUESTION
                    && n.task.as_ref().is_some_and(|t| t.thread_id == child)
            })
    });
    assert!(asked);
    e.ochre.task_cancel(&parent, &child).await.unwrap();
}

/// The secret card waiting in the thread, once it opens.
async fn pending_card(e: &Env) -> ItemId {
    tokio::time::timeout(WAIT, async {
        loop {
            let found = e.ochre.read(|s| {
                s.items
                    .values()
                    .find(|i| {
                        matches!(
                            &i.kind,
                            ItemKind::SecretRequest {
                                status: SecretStatus::Pending,
                                ..
                            }
                        )
                    })
                    .map(|i| i.id.clone())
            });
            if let Some(id) = found {
                break id;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the card opens")
}

/// Every file under `dir`, read as bytes.
fn files_under(dir: &std::path::Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut found = vec![];
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files_under(&path));
        } else if let Ok(bytes) = std::fs::read(&path) {
            found.push((path, bytes));
        }
    }
    found
}

#[tokio::test]
async fn a_pasted_key_lives_in_its_private_file_and_nowhere_else() {
    let e = env().await;
    let key = "ghp_aB3xQZ9kLmN7pRsT2vWyUc5dEfGh8jK4aB3x";
    let (thread, _) = e.launch("hello").await;
    let file = e
        .ochre
        .store_pasted_secret(Some(&thread), &format!(" {key}\n"))
        .unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), key);
    let again = e.ochre.store_pasted_secret(None, key).unwrap();
    assert_ne!(file, again, "every paste has a file of its own");
    std::fs::remove_file(again).unwrap();
    // The message carries the path; the agent, its title and its suggestions see only that.
    let text = format!("use TOKEN (saved in `{}`)", file.display());
    e.launch(&text).await;
    let home = file.ancestors().nth(3).unwrap();
    let holding: Vec<_> = files_under(home)
        .into_iter()
        .filter(|(_, bytes)| bytes.windows(key.len()).any(|w| w == key.as_bytes()))
        .map(|(path, _)| path)
        .collect();
    assert_eq!(holding, [file]);
    assert!(e.ochre.store_pasted_secret(None, "  ").is_err());
    assert!(
        e.ochre
            .store_pasted_secret(None, &"x".repeat(5000))
            .is_err()
    );
}

#[tokio::test]
async fn secret_cards_hand_over_one_use_refs_and_files_never_the_value() {
    use ochre_engine::secret_requests::{SecretAnswer, SecretAsk};
    let e = env().await;
    let (thread, _) = e
        .ochre
        .launch_thread(LaunchThread {
            project_id: e.project.clone(),
            title: String::new(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            prompt: Some("hang".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    until_running(&e, &thread).await;
    // A secret_ref: spent once, for this project only.
    let ochre = e.ochre.clone();
    let t = thread.clone();
    let asked = tokio::spawn(async move {
        ochre
            .request_secret(
                &t,
                SecretAsk {
                    label: "GitHub token".into(),
                    reason: "For the webhook".into(),
                    ..Default::default()
                },
            )
            .await
    });
    let id = pending_card(&e).await;
    e.ochre
        .answer_secret_request(&id, SecretAnswer::Save("  ghp_123  ".into()))
        .await
        .unwrap();
    let answer = asked.await.unwrap().unwrap();
    assert_eq!(answer["status"], "saved");
    let secret_ref = answer["secret_ref"].as_str().unwrap().to_owned();
    assert!(
        !e.ochre
            .read(|s| format!("{:?}", s.items))
            .contains("ghp_123"),
        "never in the thread"
    );
    let other = ProjectId::from("someone-else");
    assert!(e.ochre.consume_secret_ref(&secret_ref, &other).is_err());
    assert_eq!(
        e.ochre.consume_secret_ref(&secret_ref, &e.project).unwrap(),
        "ghp_123"
    );
    assert!(
        e.ochre
            .consume_secret_ref(&secret_ref, &e.project)
            .unwrap_err()
            .to_string()
            .contains("already used")
    );

    // Fields come back as files, one per name.
    let ochre = e.ochre.clone();
    let t = thread.clone();
    let asked = tokio::spawn(async move {
        ochre
            .request_secret(
                &t,
                SecretAsk {
                    label: "Login".into(),
                    reason: "r".into(),
                    file: true,
                    fields: vec![
                        SecretField {
                            name: "email".into(),
                            label: "Email".into(),
                            placeholder: None,
                            secret: false,
                        },
                        SecretField {
                            name: "password".into(),
                            label: "Password".into(),
                            placeholder: None,
                            secret: true,
                        },
                    ],
                    ..Default::default()
                },
            )
            .await
    });
    let id = pending_card(&e).await;
    let mut values = std::collections::BTreeMap::new();
    values.insert("email".to_owned(), "a@b.c".to_owned());
    values.insert("password".to_owned(), "pw".to_owned());
    e.ochre
        .answer_secret_request(&id, SecretAnswer::SaveFields(values))
        .await
        .unwrap();
    let answer = asked.await.unwrap().unwrap();
    let file = answer["files"]["password"].as_str().unwrap();
    assert_eq!(std::fs::read_to_string(file).unwrap(), "pw");

    // Declined, and a card open when the run stops closes with it.
    let ochre = e.ochre.clone();
    let t = thread.clone();
    let asked = tokio::spawn(async move {
        ochre
            .request_secret(
                &t,
                SecretAsk {
                    label: "x".into(),
                    reason: "y".into(),
                    ..Default::default()
                },
            )
            .await
    });
    let id = pending_card(&e).await;
    e.ochre
        .answer_secret_request(&id, SecretAnswer::Decline)
        .await
        .unwrap();
    assert_eq!(asked.await.unwrap().unwrap()["status"], "declined");
    let ochre = e.ochre.clone();
    let t = thread.clone();
    let asked = tokio::spawn(async move {
        ochre
            .request_secret(
                &t,
                SecretAsk {
                    label: "x".into(),
                    reason: "y".into(),
                    ..Default::default()
                },
            )
            .await
    });
    let _ = pending_card(&e).await;
    e.ochre.interrupt(&thread).await.unwrap();
    assert_eq!(asked.await.unwrap().unwrap()["status"], "cancelled");
    e.ochre.wait(&thread, WAIT).await.unwrap();
}

#[tokio::test]
async fn claudes_own_subagents_become_read_only_child_threads() {
    let e = env().await;
    let (parent, _) = e.launch("subagent").await;
    let (child, title, turns) = e.ochre.read(|s| {
        let c = s
            .threads
            .values()
            .find(|t| {
                t.provider_subagent
                    .as_ref()
                    .is_some_and(|p| p.parent_thread_id == parent)
            })
            .expect("a child thread");
        (
            c.id.clone(),
            c.title.clone(),
            s.turns_of(&c.id)
                .map(|t| t.status.clone())
                .collect::<Vec<_>>(),
        )
    });
    assert_eq!(title, "Look around");
    assert_eq!(turns, [TurnStatus::Completed]);
    let kinds: Vec<String> = e.ochre.read(|s| {
        s.items
            .values()
            .filter(|i| i.thread_id == child)
            .map(|i| match &i.kind {
                ItemKind::UserMessage { text } => format!("user:{text}"),
                ItemKind::AssistantText { text } => format!("assistant:{text}"),
                ItemKind::ToolCall { name, output, .. } => {
                    format!("tool:{name}:{}", output.clone().unwrap_or_default())
                }
                other => format!("{other:?}"),
            })
            .collect()
    });
    assert_eq!(
        kinds,
        [
            "user:Find the config file",
            "assistant:Looking for it",
            "tool:Read:key = 1",
            "assistant:Found config.toml"
        ]
    );
    // The parent keeps only its own items; the subagent's stay in the child.
    assert!(e.last_text(&parent).starts_with("the subagent found it"));
    assert!(
        e.ochre.send(&child, "hi").await.is_err(),
        "a provider subagent takes no messages"
    );
}

#[tokio::test]
async fn scheduled_tasks_run_bind_and_answer_webhooks() {
    use ochre_engine::scheduled_tasks::{RunStatus, Schedule, TaskInput, ThreadMode};
    use ochre_engine::scheduled_webhooks::{
        Dedupe, Filter, FilterOp, WebhookConfig, WebhookRequest,
    };
    let e = env().await;
    let user_text = |thread: &ThreadId| {
        e.ochre.read(|s| {
            s.items
                .values()
                .filter(|i| &i.thread_id == thread)
                .filter_map(|i| match &i.kind {
                    ItemKind::UserMessage { text } => Some(text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };

    // Run now: a new thread named after the task, its turn marked with the task.
    let task = e
        .ochre
        .upsert_scheduled_task(TaskInput {
            prompt: Some("check things".into()),
            schedule: Some(Schedule::Interval {
                every_ms: 3_600_000,
            }),
            project_id: Some(e.project.clone()),
            thread_mode: Some(ThreadMode::Continue),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(task.title, "check things");
    assert!(task.next_run_at.is_some());
    let thread = e
        .ochre
        .run_scheduled_task_now(&task.id)
        .await
        .unwrap()
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let marked = e.ochre.read(|s| {
        s.turns_of(&thread)
            .any(|t| t.scheduled_task_id.as_deref() == Some(task.id.as_str()))
    });
    assert!(marked);
    let after = e.ochre.scheduled_task(&task.id).unwrap();
    assert_eq!(
        (after.last_run_status, after.run_count),
        (RunStatus::Succeeded, 1)
    );
    assert_eq!(
        after.thread_id.as_ref(),
        Some(&thread),
        "continue binds the first run's thread"
    );
    // The next run posts in the same thread.
    assert_eq!(
        e.ochre.run_scheduled_task_now(&task.id).await.unwrap(),
        Some(thread.clone())
    );
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert_eq!(user_text(&thread), ["check things", "check things"]);

    // A once task goes after its run completes.
    let once = e
        .ochre
        .upsert_scheduled_task(TaskInput {
            prompt: Some("one time".into()),
            schedule: Some(Schedule::Once {
                run_at: "2099-01-01T00:00:00Z".into(),
            }),
            project_id: Some(e.project.clone()),
            ..Default::default()
        })
        .unwrap();
    let t = e
        .ochre
        .run_scheduled_task_now(&once.id)
        .await
        .unwrap()
        .unwrap();
    e.ochre.wait(&t, WAIT).await.unwrap();
    tokio::time::timeout(WAIT, async {
        while e.ochre.scheduled_task(&once.id).is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the once task is deleted");

    // A webhook: token, prompt from the body, replay dedupe, filters.
    let hook = e
        .ochre
        .upsert_scheduled_task(TaskInput {
            prompt: Some("Handle {{body.action}}".into()),
            schedule: Some(Schedule::Webhook(WebhookConfig {
                dedupe: Some(Dedupe {
                    replay_key: Some("{{headers.delivery-id}}".into()),
                    ..Default::default()
                }),
                filters: vec![Filter {
                    path: "body.action".into(),
                    op: FilterOp::NotEquals,
                    value: Some(serde_json::json!("closed")),
                }],
                ..Default::default()
            })),
            project_id: Some(e.project.clone()),
            ..Default::default()
        })
        .unwrap();
    let token = hook.webhook_token.clone().unwrap();
    let request = |action: &str, id: &str| WebhookRequest {
        method: "POST".into(),
        path: "/api/hooks/x/y".into(),
        headers: vec![("delivery-id".into(), id.into())],
        body: format!(r#"{{"action":"{action}"}}"#).into_bytes(),
        received_at: 0,
        ..Default::default()
    };
    assert_eq!(
        e.ochre
            .trigger_webhook(&hook.id, "wrong", request("opened", "1"))
            .await
            .status,
        404
    );
    let first = e
        .ochre
        .trigger_webhook(&hook.id, &token, request("opened", "1"))
        .await;
    assert_eq!((first.status, first.outcome), (202, "accepted"));
    let again = e
        .ochre
        .trigger_webhook(&hook.id, &token, request("opened", "1"))
        .await;
    assert_eq!(again.outcome, "duplicate");
    let closed = e
        .ochre
        .trigger_webhook(&hook.id, &token, request("closed", "2"))
        .await;
    assert_eq!(closed.outcome, "filtered");
    let ran = tokio::time::timeout(WAIT, async {
        loop {
            let found = e.ochre.read(|s| {
                s.turns
                    .values()
                    .find(|t| t.scheduled_task_id.as_deref() == Some(hook.id.as_str()))
                    .map(|t| t.thread_id.clone())
            });
            if let Some(t) = found {
                break t;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the webhook ran");
    let text = user_text(&ran).join("");
    assert!(text.starts_with("Handle <webhook-data-") && text.contains(">opened</webhook-data-"));
    let log: Vec<String> = e
        .ochre
        .webhook_deliveries(&hook.id)
        .iter()
        .map(|d| d.outcome.clone())
        .collect();
    assert_eq!(log, ["filtered", "duplicate", "accepted"]);
    e.ochre.wait(&ran, WAIT).await.unwrap();
}

#[tokio::test]
async fn an_approval_and_a_finished_turn_are_milestones() {
    use ochre_engine::milestones::{Filter, FollowItem};
    let e = env().await;
    let hub = e.ochre.milestones();
    let start = hub.read(None, None, &Filter::default(), 1, 0).cursor;
    let (thread, _) = e.launch("write:new.txt").await;
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let mut follow = hub.follow(Some(&start), None, Filter::default(), 0);
    let mut seen = vec![];
    while seen.len() < 3 {
        match tokio::time::timeout(WAIT, follow.next()).await.unwrap() {
            Some(FollowItem::Milestone(m, _)) => seen.push(m),
            Some(_) => {}
            None => break,
        }
    }
    let types: Vec<_> = seen.iter().map(|m| m["type"].as_str().unwrap()).collect();
    assert_eq!(
        types,
        [
            "thread.needs_input",
            "thread.input_resolved",
            "thread.run_settled"
        ]
    );
    assert_eq!(seen[0]["kind"], "approval");
    assert_eq!(seen[0]["requestId"], request.id.to_string());
    assert_eq!(seen[1]["resolution"], "resolved");
    assert_eq!(seen[1]["actor"]["type"], "user");
    assert_eq!(seen[2]["outcome"], "completed");
    assert_eq!(seen[2]["threadId"], thread.to_string());
    assert_eq!(seen[2]["actor"]["id"], "claudeAgent");
}

#[tokio::test]
async fn allowing_for_the_session_sends_the_sessions_permission_update() {
    let e = env().await;
    let (thread, _) = e.launch("write:new.txt").await;
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    assert!(matches!(
        request.kind,
        RequestKind::ToolApproval {
            session_grant: true,
            ..
        }
    ));
    e.ochre
        .respond(&request.id, RequestDecision::AllowSession)
        .await
        .unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    assert_eq!(e.last_text(&thread), "wrote it, allowed for the session");
}

#[tokio::test]
async fn approving_a_write_changes_the_workspace_and_the_turn_diff_shows_it() {
    let e = env().await;
    let (thread, activity) = e.launch("write:new.txt").await;
    assert_eq!(activity, ThreadActivity::WaitingOnRequest);
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    assert!(matches!(request.kind, RequestKind::ToolApproval { .. }));
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    assert!(e.repo.join("new.txt").exists());
    let turn = e.settled(&thread).await;
    let files = e.ochre.diff(&thread, Some(&turn.id), false).await.unwrap();
    assert_eq!(
        files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        ["new.txt"]
    );
    // The git sources see the same untracked file; a commit moves it out of Uncommitted.
    let uncommitted = e
        .ochre
        .review_diff(&thread, ochre_engine::git::ReviewSource::Uncommitted, true)
        .await
        .unwrap();
    assert_eq!(uncommitted.files.len(), 1);
    git(&e.repo, &["add", "-A"]);
    git(&e.repo, &["commit", "-q", "-m", "Add new"]);
    let after = e
        .ochre
        .review_diff(&thread, ochre_engine::git::ReviewSource::Uncommitted, true)
        .await
        .unwrap();
    assert!(after.files.is_empty());
    // main with no remote has no other base branch; an explicit base lists the commit.
    assert!(
        e.ochre
            .review_commits(&thread, None)
            .await
            .unwrap()
            .commits
            .is_empty()
    );
    let commits = e
        .ochre
        .review_commits(&thread, Some("HEAD~1".into()))
        .await
        .unwrap();
    assert_eq!(commits.commits[0].subject, "Add new");
}

#[tokio::test]
async fn a_finished_turn_refreshes_the_file_index() {
    let e = env().await;
    // Build the index now: without a refresh, quick open and `@` would not see new files for 30 s.
    let root = e.ochre.workspace_root(None, Some(&e.project)).unwrap();
    let before = e.ochre.search_files(&root, "new.txt", None, 10);
    assert!(before.entries.is_empty());
    let (thread, _) = e.launch("write:new.txt=hello").await;
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(e.repo.join("new.txt")).unwrap(),
        "hello"
    );
    let after = e.ochre.search_files(&root, "new.txt", None, 10);
    assert_eq!(
        after
            .entries
            .iter()
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>(),
        ["new.txt"]
    );
}

#[tokio::test]
async fn denying_a_write_leaves_the_workspace_alone() {
    let e = env().await;
    let (thread, _) = e.launch("write:nope.txt").await;
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    e.ochre
        .respond(&request.id, RequestDecision::Deny { message: None })
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert!(!e.repo.join("nope.txt").exists());
    assert_eq!(e.last_text(&thread), "not allowed");
}

#[tokio::test]
async fn questions_are_answered_not_approved() {
    let e = env().await;
    let (thread, activity) = e.launch("ask").await;
    assert_eq!(activity, ThreadActivity::WaitingOnRequest);
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    let RequestKind::Questions { questions } = &request.kind else {
        panic!("expected questions, got {:?}", request.kind);
    };
    assert_eq!(questions[0].options.len(), 2);
    assert!(
        e.ochre
            .respond(&request.id, RequestDecision::Allow)
            .await
            .is_err()
    );
    let answers = [("Which color?".to_owned(), "Blue".to_owned())]
        .into_iter()
        .collect();
    e.ochre
        .respond(&request.id, RequestDecision::Answer { answers })
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert_eq!(e.last_text(&thread), "you picked Blue");
}

#[tokio::test]
async fn a_predicted_next_message_is_kept_when_the_setting_is_on() {
    let e = env().await;
    // Off by default: no flag, no suggestion.
    let (thread, _) = e.launch("hello").await;
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert_eq!(e.ochre.prompt_suggestion(&thread), None);

    let mut settings = e.ochre.settings();
    settings.prompt_suggestions = true;
    e.ochre.update_settings(settings).unwrap();
    let (thread, _) = e.launch("hello").await;
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let mut got = None;
    for _ in 0..500 {
        got = e.ochre.prompt_suggestion(&thread);
        if got.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let suggestion = got.expect("a suggestion");
    assert_eq!(suggestion.text, "Now add tests for it");
    let latest = e
        .ochre
        .read(|s| s.turns_of(&thread).last().map(|t| t.id.clone()))
        .expect("a turn");
    assert_eq!(suggestion.turn_id, latest);
}

#[tokio::test]
async fn a_newer_claude_is_found_and_installed() {
    use std::io::{Read, Write};
    // A release channel stand-in that answers every request with the latest version.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/latest", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            // The release channel's answer: the version alone.
            let body = "99.0.0\n";
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let e = env().await;
    let version_file = e._dirs.0.path().join("claude-version.txt");
    let mut settings = e.ochre.settings();
    let mut claude = settings.provider(ProviderKind::ClaudeCode);
    claude.env.extend([
        ("OCHRE_CLAUDE_INSTALL".to_owned(), "native".to_owned()),
        ("OCHRE_CLAUDE_LATEST_URL".to_owned(), url),
        (
            "OCHRE_FAKE_CLAUDE_VERSION_FILE".to_owned(),
            version_file.display().to_string(),
        ),
    ]);
    settings.providers.insert(ProviderKind::ClaudeCode, claude);
    e.ochre.update_settings(settings.clone()).unwrap();

    let found = e
        .ochre
        .provider_update(ProviderKind::ClaudeCode, false)
        .await
        .unwrap()
        .expect("an update");
    assert_eq!(
        (found.current.as_str(), found.latest.as_str()),
        ("2.9.0", "99.0.0")
    );
    assert!(found.command.ends_with(" update"), "{}", found.command);
    // Other providers have none, and the switch turns the check off.
    assert_eq!(
        e.ochre.provider_update(ProviderKind::OpenCode, false).await,
        Ok(None)
    );
    let mut off = settings.clone();
    off.provider_update_checks = false;
    e.ochre.update_settings(off).unwrap();
    assert_eq!(
        e.ochre
            .provider_update(ProviderKind::ClaudeCode, false)
            .await,
        Ok(None)
    );
    e.ochre.update_settings(settings).unwrap();

    e.ochre
        .update_provider(ProviderKind::ClaudeCode)
        .await
        .unwrap();
    assert_eq!(
        e.ochre
            .provider_status(ProviderKind::ClaudeCode, false)
            .await
            .version
            .as_deref(),
        Some("99.0.0 (Claude Code, fake)")
    );
    assert_eq!(
        e.ochre
            .provider_update(ProviderKind::ClaudeCode, true)
            .await,
        Ok(None)
    );
    // An unreachable registry is an error for the check asked for by hand.
    let mut broken = e.ochre.settings();
    let mut claude = broken.provider(ProviderKind::ClaudeCode);
    claude.env.insert(
        "OCHRE_CLAUDE_LATEST_URL".into(),
        "http://127.0.0.1:1/latest".into(),
    );
    broken.providers.insert(ProviderKind::ClaudeCode, claude);
    e.ochre.update_settings(broken).unwrap();
    assert!(
        e.ochre
            .provider_update(ProviderKind::ClaudeCode, true)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_fork_merges_back_into_the_thread_it_came_from() {
    use ochre_core::merge::SourcePoint;
    let e = env().await;
    let (parent, _) = e.launch("first").await;
    let turn = e
        .ochre
        .read(|s| s.turns_of(&parent).last().map(|t| t.id.clone()))
        .unwrap();
    let fork = e.ochre.fork_thread(&parent, &turn, "").await.unwrap();
    // A thread that is not a fork of the target is refused.
    let stranger = e.launch("other").await.0;
    let err = e
        .ochre
        .merge_back(&stranger, &parent, None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("is not a fork of"), "{err}");
    // A fork with no finished work of its own still has its copied turns; give it some.
    e.send(&fork, "explore the cache").await;
    e.ochre.merge_back(&fork, &parent, None).await.unwrap();
    let transfers = e.ochre.thread_transfers(&parent);
    assert!(
        transfers
            .iter()
            .any(|t| t.kind == "merge_back" && t.status == "pending" && t.source_thread_id == fork),
        "{transfers:?}"
    );
    // The next message to the parent carries what the fork did, and consumes the merge.
    e.send(&parent, "what did you find").await;
    let said = e.last_text(&parent);
    assert!(
        said.contains("Context handoff (merge_back / fork_delta_summary)"),
        "{said}"
    );
    assert!(said.contains("explore the cache"), "{said}");
    let transfers = e.ochre.thread_transfers(&parent);
    assert!(
        transfers
            .iter()
            .any(|t| t.kind == "merge_back" && t.status == "consumed"),
        "{transfers:?}"
    );
    // T3 leaves a context handoff row on the turn that carried it.
    let notice = e.ochre.read(|s| {
        s.items
            .values()
            .filter(|i| i.thread_id == parent)
            .find_map(|i| match &i.kind {
                ochre_core::ItemKind::Notice { title, message }
                    if title == ochre_core::merge::MERGED_TITLE =>
                {
                    Some(message.clone())
                }
                _ => None,
            })
    });
    assert!(notice.is_some_and(|m| m.contains("went to the agent")));
    // A source point that names no turn is refused.
    let err = e
        .ochre
        .merge_back(
            &fork,
            &parent,
            Some(SourcePoint::Turn {
                turn_id: "nope".into(),
            }),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("No stable source run"), "{err}");
}

#[tokio::test]
async fn a_failed_turn_reads_as_failed_until_the_thread_is_visited() {
    let e = env().await;
    let (thread, _) = e.launch("fail").await;
    let failed = |e: &Env| {
        e.ochre
            .list_threads(None, false)
            .into_iter()
            .find(|s| s.thread.id == thread)
            .map(|s| s.failed)
            .unwrap()
    };
    assert!(failed(&e));
    e.ochre.visit_thread(&thread).await.unwrap();
    assert!(!failed(&e));
    e.ochre.send(&thread, "hello").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert!(!failed(&e), "a later turn that completed is not a failure");
}

#[tokio::test]
async fn a_completed_thread_is_unread_until_visited_and_can_be_marked_unread() {
    let e = env().await;
    let (thread, _) = e.launch("hello").await;
    let unread = |e: &Env| {
        e.ochre
            .list_threads(None, false)
            .into_iter()
            .find(|s| s.thread.id == thread)
            .map(|s| s.unread)
            .unwrap()
    };
    // A thread made here starts as seen; its turn completed after that.
    assert!(unread(&e));
    e.ochre.visit_thread(&thread).await.unwrap();
    assert!(!unread(&e));
    e.ochre.mark_unread(&thread).await.unwrap();
    assert!(unread(&e));
    let (fresh, _) = e
        .ochre
        .launch_thread(LaunchThread {
            project_id: e.project.clone(),
            title: "idle".into(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            prompt: None,
            delegated_from: None,
        })
        .await
        .unwrap();
    let err = e.ochre.mark_unread(&fresh).await.unwrap_err();
    assert!(
        err.to_string()
            .contains("has no completed run to mark unread"),
        "{err}"
    );
}

#[tokio::test]
async fn a_turn_returns_its_result_as_data() {
    let e = env().await;
    let (thread, _) = e.launch("hello").await;
    let schema = serde_json::json!({
        "type": "object",
        "properties": { "ok": { "type": "boolean" } },
        "required": ["ok"],
        "additionalProperties": false
    });
    // A command cannot be asked for a result, and a bad schema is refused before any turn.
    let err = e
        .ochre
        .send_for_output(&thread, "/compact", schema.clone())
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("A command cannot be asked for a result"),
        "{err}"
    );
    let err = e
        .ochre
        .send_for_output(&thread, "x", serde_json::json!({"type": 5}))
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("not a usable JSON Schema"),
        "{err}"
    );
    // The prompt tells the agent how to return it.
    e.ochre
        .send_for_output(&thread, "summarize", schema.clone())
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let said = e.last_text(&thread);
    assert!(
        said.contains("`submit_output`") && said.contains("summarize"),
        "{said}"
    );
    // Nothing is open now, so there is nothing to submit to.
    assert!(
        e.ochre
            .submit_output(&thread, "{\"ok\":true}")
            .await
            .unwrap_err()
            .contains("was not asked for a result")
    );
    // While a turn that asked for one runs, a submission is checked and kept.
    e.ochre
        .send_for_output(&thread, "hang", schema)
        .await
        .unwrap();
    for _ in 0..100 {
        if e.ochre.read(|s| s.open_turn(&thread).is_some()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let rejected = e
        .ochre
        .submit_output(&thread, "{\"ok\":1}")
        .await
        .unwrap_err();
    assert!(
        rejected.starts_with("The result does not match the schema."),
        "{rejected}"
    );
    assert_eq!(
        e.ochre.submit_output(&thread, "nope").await.unwrap_err(),
        "`json` is not valid JSON text."
    );
    let turn = e
        .ochre
        .submit_output(&thread, "{\"ok\":true}")
        .await
        .unwrap();
    let kept = e
        .ochre
        .read(|s| s.turns.get(&turn).and_then(|t| t.output.value.clone()))
        .unwrap();
    assert_eq!(kept, serde_json::json!({"ok": true}));
    e.ochre.interrupt(&thread).await.unwrap();
}

#[tokio::test]
async fn a_thread_settles_itself_when_its_turn_ends_well() {
    let e = env().await;
    // "slow" waits for a steered message and then completes.
    let (thread, _) = e
        .ochre
        .launch_thread(LaunchThread {
            project_id: e.project.clone(),
            title: String::new(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::FullAccess,
            prompt: Some("slow".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    until_running(&e, &thread).await;
    e.ochre.settle_when_turn_ends(&thread);
    let settled = |e: &Env| {
        e.ochre
            .list_threads(None, false)
            .into_iter()
            .find(|s| s.thread.id == thread)
            .is_some_and(|s| s.thread.shelf.settled_at.is_some())
    };
    assert!(!settled(&e), "not while the turn runs");
    e.ochre.steer(&thread, "go").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    for _ in 0..100 {
        if settled(&e) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(settled(&e));
}

#[tokio::test]
async fn question_answers_carry_attached_files() {
    use ochre_engine::provider::attachments::AnswerFile;
    let e = env().await;
    let (thread, _) = e.launch("ask").await;
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    let saved = e.ochre.save_attachment("notes.txt", b"hello").unwrap();
    let question = "Which color?".to_owned();
    let gone = [(
        question.clone(),
        vec![AnswerFile {
            file: "missing.txt".into(),
            name: "missing.txt".into(),
        }],
    )]
    .into_iter()
    .collect();
    let err = e
        .ochre
        .respond_answer(&request.id, Default::default(), gone)
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("Attachment 'missing.txt' is no longer available. Attach it again."),
        "{err}"
    );
    // A file alone answers the question.
    let files = [(
        question,
        vec![AnswerFile {
            file: saved.clone(),
            name: "notes.txt".into(),
        }],
    )]
    .into_iter()
    .collect();
    e.ochre
        .respond_answer(&request.id, Default::default(), files)
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let path = e.ochre.attachments_dir().join(&saved);
    let line = format!(
        "Attached file \"notes.txt\": {}",
        serde_json::to_string(&path.display().to_string()).unwrap()
    );
    assert_eq!(e.last_text(&thread), format!("you picked {line}"));
}

#[tokio::test]
async fn a_provider_error_fails_the_turn_with_its_message() {
    let e = env().await;
    let (thread, _) = e.launch("fail").await;
    assert_eq!(
        e.last_turn(&thread).status,
        TurnStatus::Failed {
            message: "boom".into()
        }
    );
}

#[tokio::test]
async fn disconnecting_a_session_stops_the_turn_and_a_later_message_starts_a_new_one() {
    let e = env().await;
    let (thread, _) = e.launch("hello").await;
    assert!(e.ochre.has_live_session(&thread));
    e.ochre.disconnect_session(&thread).await.unwrap();
    assert!(!e.ochre.has_live_session(&thread));
    // The history stays and the next message starts a session again.
    assert_eq!(e.send(&thread, "again").await, ThreadActivity::Idle);
    assert!(e.last_text(&thread).starts_with("echo: again"));
    assert!(e.ochre.has_live_session(&thread));
}

#[tokio::test]
async fn interrupt_stops_a_running_turn() {
    let e = env().await;
    let (thread, _) = e
        .ochre
        .launch_thread(LaunchThread {
            project_id: e.project.clone(),
            title: String::new(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            prompt: Some("hang".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    // Wait until the provider has the turn, then stop it.
    let mut rx = e.ochre.subscribe();
    while e.last_turn(&thread).status != TurnStatus::Running {
        tokio::time::timeout(WAIT, rx.recv())
            .await
            .unwrap()
            .unwrap();
    }
    e.ochre.interrupt(&thread).await.unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    assert_eq!(e.last_turn(&thread).status, TurnStatus::Interrupted);
    // The session keeps working after an interrupt.
    assert_eq!(e.send(&thread, "again").await, ThreadActivity::Idle);
    assert!(e.last_text(&thread).starts_with("echo: again"));
}

#[tokio::test]
async fn rollback_keeps_shared_files_and_resumes_at_the_previous_turn() {
    let e = env().await;
    let (thread, _) = e.launch("first").await;
    let first = e.settled(&thread).await;
    e.ochre.send(&thread, "write:later.txt").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let second = e.settled(&thread).await;
    assert!(e.repo.join("later.txt").exists());

    // T3 restores files only in the thread's own worktree; the project folder keeps them.
    let shared = e.ochre.rollback(&thread, &second.id, true).await;
    assert!(
        shared
            .unwrap_err()
            .to_string()
            .contains("File restore requires an isolated worktree")
    );
    e.ochre.rollback(&thread, &second.id, false).await.unwrap();
    assert!(
        e.repo.join("later.txt").exists(),
        "Revert and keep changes leaves the files"
    );
    assert_eq!(e.ochre.read_thread(&thread).unwrap().turns.len(), 1);

    e.send(&thread, "after").await;
    let cursor = first.provider_cursor.unwrap();
    assert_eq!(
        e.last_text(&thread),
        format!("echo: after [resume-at={cursor}]")
    );
}

#[tokio::test]
async fn a_restart_resumes_the_cut_short_turn() {
    let home = ochre_testdir::tempdir().unwrap();
    let config = Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: None,
        gh_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-gh"))),
        glab_binary: None,
        mcp_port: 0,
    };
    let repo = ochre_testdir::tempdir().unwrap();
    for args in [
        &["init", "-q"][..],
        &[
            "-c",
            "user.name=o",
            "-c",
            "user.email=o@o",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ],
    ] {
        let git = std::process::Command::new("git")
            .current_dir(repo.path())
            .args(args)
            .status();
        assert!(git.unwrap().success());
    }
    let thread = {
        let ochre = Ochre::open(config.clone()).await.unwrap();
        let project = ochre
            .create_project("", repo.path().to_str().unwrap())
            .await
            .unwrap();
        let (thread, _) = ochre
            .launch_thread(LaunchThread {
                project_id: project,
                title: String::new(),
                provider: ProviderKind::ClaudeCode,
                provider_instance: None,
                model: None,
                model_options: Default::default(),
                permission_mode: PermissionMode::Supervised,
                prompt: Some("write:x.txt".into()),
                delegated_from: None,
            })
            .await
            .unwrap();
        assert_eq!(
            ochre.wait(&thread, WAIT).await.unwrap(),
            ThreadActivity::WaitingOnRequest
        );
        thread
    };
    // A second engine over the same data stands in for Ochre starting again.
    let ochre = Ochre::open(config).await.unwrap();
    assert_eq!(
        ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    let view = ochre.read_thread(&thread).unwrap();
    assert!(matches!(view.turns[0].status, TurnStatus::Failed { .. }));
    assert!(
        view.requests.iter().all(|r| r.decision.is_some()),
        "open requests are settled"
    );
    assert!(view.turns[1].continuation && view.turns[1].status == TurnStatus::Completed);
    let reply = view.items.iter().rev().find_map(|i| match &i.kind {
        ItemKind::AssistantText { text } => Some(text.clone()),
        _ => None,
    });
    assert!(
        reply
            .unwrap()
            .starts_with("echo: Continue where you left off.")
    );

    // Cut short, it has no closing checkpoint: its changes end where the next turn began
    // (T3 #60931).
    assert!(view.turns[0].checkpoint_after.is_none());
    std::fs::write(repo.path().join("later.txt"), "later").unwrap();
    let files = ochre.diff(&thread, Some(&view.turns[0].id), false).await;
    assert_eq!(files.unwrap(), []);
}

/// The next turn's opening checkpoint bounds a turn that was cut off, but not once the thread
/// has moved: that one is of another repository.
#[tokio::test]
async fn a_turn_cut_off_before_a_move_is_not_compared_with_the_new_folder() {
    use ochre_wire::threads::WorkspaceTarget;
    let home = ochre_testdir::tempdir().unwrap();
    let dirs = ochre_testdir::tempdir().unwrap();
    let config = Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: None,
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    };
    let repo = |name: &str| {
        let path = dirs.path().join(name);
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join(format!("{name}.txt")), name).unwrap();
        for args in [
            "init -q",
            "add .",
            "-c user.name=o -c user.email=o@o commit -qm x",
        ] {
            let git = std::process::Command::new("git")
                .current_dir(&path)
                .args(args.split(' '))
                .status();
            assert!(git.unwrap().success());
        }
        path
    };
    let (old, new) = (repo("old"), repo("new"));
    let (thread, cut) = {
        let ochre = Ochre::open(config.clone()).await.unwrap();
        let mut settings = ochre.settings();
        settings.continue_threads_after_restart = false;
        ochre.update_settings(settings).unwrap();
        let project = ochre
            .create_project("", old.to_str().unwrap())
            .await
            .unwrap();
        let (thread, turn) = ochre
            .launch_thread(scratch_launch(&project, Some("write:x.txt")))
            .await
            .unwrap();
        ochre.wait(&thread, WAIT).await.unwrap();
        (thread, turn.unwrap())
    };
    let ochre = Ochre::open(config).await.unwrap();
    ochre.wait(&thread, WAIT).await.unwrap();
    assert!(ochre.read(|s| s.turns[&cut].checkpoint_after.is_none()));
    let to = WorkspaceTarget::Directory {
        path: new.to_string_lossy().into_owned(),
    };
    ochre.move_thread_workspace(&thread, to).await.unwrap();
    ochre.send(&thread, "hello").await.unwrap();
    ochre.wait(&thread, WAIT).await.unwrap();
    assert!(ochre.read(|s| {
        s.turns_of(&thread)
            .last()
            .unwrap()
            .checkpoint_before
            .is_some()
    }));
    let files = ochre.diff(&thread, Some(&cut), false).await.unwrap();
    assert_eq!(files, []);
}

/// T3 #60931: a turn that failed is a turn with changes of its own.
#[tokio::test]
async fn a_turn_whose_process_died_shows_only_its_own_changes() {
    let e = env().await;
    let (thread, _) = e.launch("die").await;
    let died = e.settled(&thread).await;
    assert!(matches!(died.status, TurnStatus::Failed { .. }));
    std::fs::write(e.repo.join("mine.txt"), "written by the user").unwrap();
    let diff = async || {
        let files = e.ochre.diff(&thread, Some(&died.id), false).await.unwrap();
        files.into_iter().map(|f| f.path).collect::<Vec<_>>()
    };
    assert!(diff().await.is_empty());
    e.send(&thread, "again").await;
    assert!(diff().await.is_empty());
}

/// T3 #49704.
#[tokio::test]
async fn a_finished_subagent_does_not_block_file_restore() {
    let e = env().await;
    let (thread, path) = worktree_thread(&e).await;
    e.send(&thread, "subagent").await;
    let child = e.ochre.read(|s| {
        s.threads
            .values()
            .find(|t| t.provider_subagent.is_some())
            .cloned()
            .unwrap()
    });
    assert_eq!(child.worktree.unwrap().path, path);
    assert!(e.ochre.restore_isolated(&thread));
    // Another thread in the folder still does, also when it is a fork.
    let turn = e.settled(&thread).await;
    let fork = e.ochre.fork_thread(&thread, &turn.id, "").await.unwrap();
    assert!(!e.ochre.restore_isolated(&thread));
    e.ochre.delete_thread(&fork).await.unwrap();
    assert!(e.ochre.restore_isolated(&thread));
}

#[tokio::test]
async fn titles_are_generated_and_regenerated_but_never_over_a_rename() {
    let e = env().await;
    let (thread, _) = e.launch("make the settings page scroll").await;
    assert_eq!(
        e.title_becomes(&thread, "Fake Generated Title").await,
        "Fake Generated Title"
    );
    assert_eq!(
        e.ochre.regenerate_title(&thread).await.unwrap(),
        "Regenerated Fake Title"
    );

    // A user's rename made before the generated title lands is kept.
    let (renamed, _) = e
        .ochre
        .launch_thread(LaunchThread {
            project_id: e.project.clone(),
            title: String::new(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            prompt: Some("another task".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    e.ochre.rename_thread(&renamed, "Mine").await.unwrap();
    e.ochre.wait(&renamed, WAIT).await.unwrap();
    // The fake answers in milliseconds; a few seconds without a change shows the rename held.
    let held = e
        .title_within(&renamed, "never", Duration::from_secs(3))
        .await;
    assert_eq!(held, "Mine");
}

#[tokio::test]
async fn a_new_worktree_branch_is_named_from_the_first_message() {
    let e = env().await;
    let (thread, _) = e
        .ochre
        .launch_thread_in(
            LaunchThread {
                project_id: e.project.clone(),
                title: String::new(),
                provider: ProviderKind::ClaudeCode,
                provider_instance: None,
                model: None,
                model_options: Default::default(),
                permission_mode: PermissionMode::Supervised,
                prompt: Some("fix the login timeout".into()),
                delegated_from: None,
            },
            Some(ochre_engine::NewWorktree::default()),
        )
        .await
        .unwrap();
    let want = "ochre/fake-fix-the-login";
    let deadline = tokio::time::Instant::now() + WAIT;
    let mut rx = e.ochre.subscribe();
    let branch = loop {
        let w = e
            .ochre
            .read_thread(&thread)
            .unwrap()
            .summary
            .thread
            .worktree;
        let branch = w.map(|w| w.branch).unwrap_or_default();
        if branch == want || tokio::time::Instant::now() > deadline {
            break branch;
        }
        let _ = tokio::time::timeout_at(deadline, rx.recv()).await;
    };
    assert_eq!(branch, want);
    e.ochre.wait(&thread, WAIT).await.unwrap();
}

#[tokio::test]
async fn a_worktree_launch_reports_its_stages_for_the_thread() {
    use ochre_engine::worktree_setup::{SetupPhase, SetupStageId, SetupStatus};
    let e = env().await;
    let (thread, _) = e
        .ochre
        .launch_thread_in(
            LaunchThread {
                project_id: e.project.clone(),
                title: String::new(),
                provider: ProviderKind::ClaudeCode,
                provider_instance: None,
                model: None,
                model_options: Default::default(),
                permission_mode: PermissionMode::Supervised,
                prompt: Some("fix the login timeout".into()),
                delegated_from: None,
            },
            Some(ochre_engine::NewWorktree::default()),
        )
        .await
        .unwrap();
    let setup = e
        .ochre
        .worktree_setup_of(&thread)
        .expect("the launch's setup");
    assert_eq!(setup.phase, SetupPhase::Done);
    assert!(setup.ended_at.is_some() && setup.branch.is_some() && setup.path.is_some());
    let status = |id| setup.stages.iter().find(|s| s.id == id).unwrap().status;
    assert_eq!(status(SetupStageId::Fetch), SetupStatus::Skipped);
    assert_eq!(status(SetupStageId::Checkout), SetupStatus::Done);
    // No submodules and no setup action in this project.
    assert_eq!(status(SetupStageId::Submodules), SetupStatus::Skipped);
    assert_eq!(status(SetupStageId::Script), SetupStatus::Skipped);
    assert_eq!(status(SetupStageId::Agent), SetupStatus::Done);
    let checkout = setup
        .stages
        .iter()
        .find(|s| s.id == SetupStageId::Checkout)
        .unwrap();
    assert!(checkout.started_at.is_some() && checkout.ended_at >= checkout.started_at);
    e.ochre.wait(&thread, WAIT).await.unwrap();
}

#[tokio::test]
async fn cancelling_a_worktree_setup_removes_the_worktree_and_makes_no_thread() {
    use ochre_engine::worktree_setup::CANCELLED;
    let e = env().await;
    let before = e.ochre.list_threads(None, true).len();
    let launch = {
        let (ochre, project) = (e.ochre.clone(), e.project.clone());
        tokio::spawn(async move {
            ochre
                .launch_thread_in(
                    LaunchThread {
                        project_id: project,
                        title: String::new(),
                        provider: ProviderKind::ClaudeCode,
                        provider_instance: None,
                        model: None,
                        model_options: Default::default(),
                        permission_mode: PermissionMode::Supervised,
                        prompt: Some("never starts".into()),
                        delegated_from: None,
                    },
                    Some(ochre_engine::NewWorktree::default()),
                )
                .await
        })
    };
    // The card exists as soon as the launch begins; ask for the cancel until it is heard.
    let deadline = tokio::time::Instant::now() + WAIT;
    while !e.ochre.cancel_worktree_setup(&e.project) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the launch never began"
        );
        tokio::task::yield_now().await;
    }
    let result = launch.await.unwrap();
    assert!(result.unwrap_err().to_string().ends_with(CANCELLED));
    assert_eq!(e.ochre.list_threads(None, true).len(), before);
    assert!(e.ochre.worktree_setup(&e.project).is_none());
    let listed = git_out(&e.repo, &["worktree", "list", "--porcelain"]);
    assert_eq!(listed.matches("worktree ").count(), 1, "{listed}");
}

/// The branch of a cancelled setup would refuse the next try (T3 #29781).
#[tokio::test]
async fn cancelling_after_the_checkout_takes_the_new_branch_away_too() {
    let e = env().await;
    // Holds the checkout until the cancel is in.
    ochre_testdir::write_script(
        e.repo.join(".git/hooks/post-checkout"),
        "#!/bin/sh\ntouch \"$(git rev-parse --git-common-dir)/made\"\nsleep 2\n",
    )
    .unwrap();
    let launch = {
        let (ochre, project) = (e.ochre.clone(), e.project.clone());
        tokio::spawn(async move {
            let worktree = ochre_engine::NewWorktree {
                branch: Some("asked-for".into()),
                ..Default::default()
            };
            let args = LaunchThread {
                project_id: project,
                title: String::new(),
                provider: ProviderKind::ClaudeCode,
                provider_instance: None,
                model: None,
                model_options: Default::default(),
                permission_mode: PermissionMode::Supervised,
                prompt: None,
                delegated_from: None,
            };
            ochre.launch_thread_in(args, Some(worktree)).await
        })
    };
    let deadline = tokio::time::Instant::now() + WAIT;
    while !e.repo.join(".git/made").exists() {
        assert!(tokio::time::Instant::now() < deadline, "no checkout");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(e.ochre.cancel_worktree_setup(&e.project));
    assert!(launch.await.unwrap().is_err());
    let left = git_out(&e.repo, &["branch", "--list", "asked-for"]);
    assert_eq!(left, "");
}

#[tokio::test]
async fn picking_a_branch_from_another_worktree_moves_the_thread_there_and_back() {
    let e = env().await;
    let (thread, _) = e.launch("hello").await;
    let side_dir = ochre_testdir::tempdir().unwrap();
    let side = side_dir.path().join("side");
    git(
        &e.repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            side.to_str().unwrap(),
        ],
    );

    let picked = e
        .ochre
        .switch_ref(&e.project, Some(&thread), None, "side", false)
        .await
        .unwrap();
    assert_eq!(picked.branch, "side");
    let moved = e
        .ochre
        .read_thread(&thread)
        .unwrap()
        .summary
        .thread
        .worktree
        .unwrap();
    assert!(ochre_engine::git::same_folder(
        Path::new(&moved.path),
        &side
    ));
    assert_eq!(moved.branch, "side");
    // The session restarts in the new folder and the conversation carries on.
    assert_eq!(e.send(&thread, "again").await, ThreadActivity::Idle);
    assert!(e.last_text(&thread).starts_with("echo: again"));

    let default = e
        .ochre
        .refs(&e.project, Some(&thread), None)
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.default && !r.remote)
        .unwrap()
        .name;
    let back = e
        .ochre
        .switch_ref(&e.project, Some(&thread), None, &default, false)
        .await
        .unwrap();
    assert_eq!(back.worktree_path, None);
    assert!(
        e.ochre
            .read_thread(&thread)
            .unwrap()
            .summary
            .thread
            .worktree
            .is_none()
    );

    // A draft listing from a folder that is no worktree of the project is refused.
    assert!(
        e.ochre
            .refs(&e.project, None, Some(side_dir.path().to_str().unwrap()))
            .await
            .is_err()
    );
}

async fn screen_shows(terminal: &ochre_engine::terminal::Terminal, needle: &str) -> bool {
    for _ in 0..200 {
        if terminal.history_text(5_000, 8 << 20).contains(needle) {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    false
}

#[tokio::test]
async fn terminals_are_per_id_and_keep_their_history_until_closed() {
    let e = env().await;
    let (thread, _) = e.launch("hello").await;
    let one = e.ochre.open_terminal(&thread, "term-1", 80, 24).unwrap();
    let two = e.ochre.open_terminal(&thread, "term-2", 80, 24).unwrap();
    assert!(!std::sync::Arc::ptr_eq(&one, &two));
    assert_eq!(e.ochre.terminal_ids(&thread), ["term-1", "term-2"]);
    one.write(b"echo ochre-first-shell\r").unwrap();
    assert!(screen_shows(&one, "ochre-first-shell").await);

    // A new shell for term-1 (after a restart, here a kill) starts below the saved history.
    e.ochre.save_terminal_histories();
    one.kill();
    for _ in 0..100 {
        if one.exit_status().is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let again = e.ochre.open_terminal(&thread, "term-1", 80, 24).unwrap();
    assert!(!std::sync::Arc::ptr_eq(&one, &again));
    assert!(screen_shows(&again, "ochre-first-shell").await);

    // Close ends the shell and forgets its history.
    e.ochre.close_terminal(&thread, "term-1");
    assert_eq!(e.ochre.terminal_ids(&thread), ["term-2"]);
    let fresh = e.ochre.open_terminal(&thread, "term-1", 80, 24).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(
        !fresh
            .history_text(5_000, 8 << 20)
            .contains("ochre-first-shell")
    );
    e.ochre.close_terminal(&thread, "term-1");
    e.ochre.close_terminal(&thread, "term-2");
}

#[tokio::test]
async fn project_actions_run_in_a_terminal_and_the_setup_one_on_a_new_worktree() {
    use ochre_core::{ProjectScript, ScriptIcon};
    let e = env().await;
    let print_root = if cfg!(windows) {
        "echo ochre-root=$env:T3CODE_PROJECT_ROOT"
    } else {
        "echo \"ochre-root=$T3CODE_PROJECT_ROOT\""
    };
    let script = |id: &str, command: &str, setup: bool| ProjectScript {
        id: id.into(),
        name: id.into(),
        command: command.into(),
        icon: ScriptIcon::Play,
        run_on_worktree_create: setup,
        keybinding: None,
        ..Default::default()
    };
    e.ochre
        .set_project_scripts(
            &e.project,
            vec![
                script("setup", "echo ochre-setup-ran", true),
                script("root", print_root, false),
            ],
        )
        .await
        .unwrap();
    let (thread, _) = e
        .ochre
        .launch_thread_in(
            LaunchThread {
                project_id: e.project.clone(),
                title: "t".into(),
                provider: ProviderKind::ClaudeCode,
                provider_instance: None,
                model: None,
                model_options: Default::default(),
                permission_mode: PermissionMode::Supervised,
                prompt: None,
                delegated_from: None,
            },
            Some(ochre_engine::NewWorktree::default()),
        )
        .await
        .unwrap();
    let setup = e
        .ochre
        .terminal(&thread, "setup-setup")
        .expect("the setup action's terminal");
    assert!(screen_shows(&setup, "ochre-setup-ran").await);

    e.ochre
        .run_project_script(&thread, "root", "term-1")
        .unwrap();
    let term = e.ochre.terminal(&thread, "term-1").unwrap();
    let repo = e.repo.to_string_lossy().into_owned();
    // The typed command already shows "ochre-root="; wait for the expanded path itself.
    assert!(screen_shows(&term, &format!("ochre-root={repo}")).await);
    assert!(
        e.ochre
            .run_project_script(&thread, "missing", "term-2")
            .is_err()
    );
    e.ochre.close_terminal(&thread, "setup-setup");
    e.ochre.close_terminal(&thread, "term-1");
}

#[tokio::test]
async fn commit_push_and_pr_run_as_t3s_stacked_action() {
    use ochre_engine::source_control::{ActionProgress, Cta, StackedAction, StackedRequest};
    let e = env().await;
    let bare = ochre_testdir::tempdir().unwrap();
    git(bare.path(), &["init", "-q", "--bare"]);
    // A GitHub-looking remote that really pushes to the bare repository.
    let url = "https://github.com/acme/widgets.git";
    git(&e.repo, &["remote", "add", "origin", url]);
    let rewrite = format!("url.{}.insteadOf", bare.path().display());
    git(&e.repo, &["config", &rewrite, url]);
    git(&e.repo, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
    git(&e.repo, &["fetch", "-q", "origin"]);
    git(&e.repo, &["checkout", "-q", "-b", "feature/x"]);
    std::fs::write(e.repo.join("readme.txt"), "hi\nthere\n").unwrap();

    let status = e.ochre.vcs_status(e.repo.clone(), true).await;
    assert!(
        status.is_repo
            && status.forge == Some(ochre_engine::forge::ForgeKind::GitHub)
            && status.local.has_working_tree_changes
    );
    let known = e.ochre.known_vcs_status(&e.repo, false).await;
    assert_eq!(known.as_ref(), Some(&status), "no Git is needed again");
    git(&e.repo, &["config", "ochre.test", "1"]);
    assert_eq!(e.ochre.known_vcs_status(&e.repo, false).await, None);
    assert!(!status.local.is_default_ref && !status.has_upstream);

    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = seen.clone();
    let result = e
        .ochre
        .run_git_action(
            e.repo.clone(),
            None,
            StackedAction::CommitPushPr,
            StackedRequest::default(),
            move |p| sink.lock().unwrap().push(p),
        )
        .await
        .expect("action");
    assert_eq!(
        result.commit_subject.as_deref(),
        Some("Fake commit subject")
    );
    assert_eq!(result.pushed_branch.as_deref(), Some("feature/x"));
    let pr = result.pr.clone().expect("pr");
    assert_eq!(
        (pr.number, pr.title.as_str(), pr.base_ref.as_str()),
        (1, "Fake PR title", "main")
    );
    assert_eq!(result.title, "Created PR #1");
    assert!(matches!(result.cta, Cta::OpenPr { .. }));
    let labels: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .filter_map(|p| match p {
            ActionProgress::Phase { label, .. } => Some(label.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        labels,
        [
            "Generating commit message...",
            "Committing...",
            "Pushing...",
            "Preparing PR...",
            "Generating PR content...",
            "Creating pull request...",
        ]
    );

    // The branch now has a pull request: status shows it, and another PR action opens it.
    let status = e.ochre.vcs_status(e.repo.clone(), true).await;
    assert_eq!(status.pr.as_ref().map(|p| p.number), Some(1));
    let again = e
        .ochre
        .run_git_action(
            e.repo.clone(),
            None,
            StackedAction::CreatePr,
            StackedRequest::default(),
            |_| {},
        )
        .await
        .expect("existing");
    assert_eq!(again.title, "Opened PR #1");

    // A feature branch from the default branch, named by the writer.
    git(&e.repo, &["checkout", "-q", "main"]);
    std::fs::write(e.repo.join("new.txt"), "n\n").unwrap();
    let r = e
        .ochre
        .run_git_action(
            e.repo.clone(),
            None,
            StackedAction::Commit,
            StackedRequest {
                feature_branch: true,
                ..Default::default()
            },
            |_| {},
        )
        .await
        .expect("feature branch");
    assert_eq!(r.created_branch.as_deref(), Some("feature/fake-change"));
    assert!(matches!(r.cta, Cta::RunAction { .. }));
}

#[tokio::test]
async fn an_opencode_writer_model_writes_over_acp_without_tools() {
    use ochre_engine::source_control::{StackedAction, StackedRequest};
    let home = ochre_testdir::tempdir().unwrap();
    let repo = ochre_testdir::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    std::fs::write(repo.path().join("a.txt"), "a\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-qm", "init"]);
    std::fs::write(repo.path().join("a.txt"), "b\n").unwrap();
    let fake = PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"));
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(fake.clone()),
        opencode_binary: Some(fake),
        gh_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-gh"))),
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let mut settings = ochre.settings();
    settings.source_control.writer_model = Some("acme/model".into());
    settings.source_control.writer_provider = ProviderKind::OpenCode;
    ochre.update_settings(settings).unwrap();
    let r = ochre
        .run_git_action(
            repo.path().to_path_buf(),
            None,
            StackedAction::Commit,
            StackedRequest::default(),
            |_| {},
        )
        .await
        .expect("commit");
    assert_eq!(r.commit_subject.as_deref(), Some("OpenCode commit subject"));
}

async fn worktree_thread(e: &Env) -> (ThreadId, String) {
    let (thread, _) = e
        .ochre
        .launch_thread_in(
            LaunchThread {
                project_id: e.project.clone(),
                title: String::new(),
                provider: ProviderKind::ClaudeCode,
                provider_instance: None,
                model: None,
                model_options: Default::default(),
                permission_mode: PermissionMode::Supervised,
                prompt: None,
                delegated_from: None,
            },
            Some(ochre_engine::NewWorktree::default()),
        )
        .await
        .unwrap();
    let w = e
        .ochre
        .read_thread(&thread)
        .unwrap()
        .summary
        .thread
        .worktree
        .unwrap();
    (thread, w.path)
}

/// Waits for the next cleanup sweep to finish and returns its report.
async fn next_cleanup(
    e: &Env,
    rx: &mut tokio::sync::broadcast::Receiver<ochre_engine::Update>,
) -> ochre_engine::cleanup::CleanupReport {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Ok(ochre_engine::Update::Cleanup)) => return e.ochre.cleanup_report().unwrap(),
            Ok(_) => {}
            Err(_) => panic!("no cleanup report"),
        }
    }
}

fn branch_exists(repo: &Path, branch: &str) -> bool {
    std::process::Command::new("git")
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .current_dir(repo)
        .status()
        .unwrap()
        .success()
}

#[tokio::test]
async fn a_deleted_threads_worktree_stays_unless_cleanup_removes_it() {
    use ochre_engine::cleanup::CleanupOutcome;
    let e = env().await;
    let (kept, kept_path) = worktree_thread(&e).await;
    assert_eq!(
        e.ochre.sole_worktree(&kept).as_deref(),
        Some(kept_path.as_str())
    );
    e.send(&kept, "hello").await;
    e.ochre.delete_thread(&kept).await.unwrap();
    assert!(
        Path::new(&kept_path).is_dir(),
        "without a rule the worktree stays"
    );

    let mut rx = e.ochre.subscribe();
    let mut settings = e.ochre.settings();
    settings.worktree_cleanup.on_delete = true;
    e.ochre.update_settings(settings).unwrap();
    next_cleanup(&e, &mut rx).await;

    let (dirty, dirty_path) = worktree_thread(&e).await;
    e.send(&dirty, "hello").await;
    std::fs::write(
        Path::new(&dirty_path).join("notes.txt"),
        "mine
",
    )
    .unwrap();
    e.ochre.delete_thread(&dirty).await.unwrap();
    let report = next_cleanup(&e, &mut rx).await;
    let entry = report
        .entries
        .iter()
        .find(|x| x.path == dirty_path)
        .unwrap();
    assert_eq!(entry.outcome, CleanupOutcome::Kept);
    assert_eq!(entry.reason, "Has uncommitted changes (1 file)");
    assert!(Path::new(&dirty_path).is_dir());

    let (clean, clean_path) = worktree_thread(&e).await;
    let branch = e
        .ochre
        .read_thread(&clean)
        .unwrap()
        .summary
        .thread
        .worktree
        .unwrap()
        .branch;
    e.send(&clean, "hello").await;
    e.ochre.delete_thread(&clean).await.unwrap();
    let report = next_cleanup(&e, &mut rx).await;
    let entry = report
        .entries
        .iter()
        .find(|x| x.path == clean_path)
        .unwrap();
    assert_eq!(
        (entry.outcome, entry.reason.as_str()),
        (CleanupOutcome::Removed, "Thread was deleted")
    );
    assert!(!Path::new(&clean_path).exists());
    assert!(branch_exists(&e.repo, &branch), "cleanup keeps the branch");
}

#[tokio::test]
async fn delete_now_removes_an_unchanged_worktree_and_a_send_recreates_it() {
    use ochre_engine::cleanup::CleanupOutcome;
    let e = env().await;
    let mut rx = e.ochre.subscribe();
    let mut settings = e.ochre.settings();
    settings.worktree_cleanup.unchanged = true;
    e.ochre.update_settings(settings).unwrap();
    next_cleanup(&e, &mut rx).await;

    let (thread, path) = worktree_thread(&e).await;
    let branch = e
        .ochre
        .read_thread(&thread)
        .unwrap()
        .summary
        .thread
        .worktree
        .unwrap()
        .branch;
    let report = e.ochre.run_cleanup().await;
    let entry = report.entries.iter().find(|x| x.path == path).unwrap();
    assert_eq!(
        (entry.outcome, entry.reason.as_str()),
        (CleanupOutcome::Kept, "Not settled")
    );

    e.ochre.set_archived(&thread, true).await.unwrap();
    let report = e.ochre.run_cleanup().await;
    let entry = report.entries.iter().find(|x| x.path == path).unwrap();
    assert_eq!(
        (entry.outcome, entry.reason.as_str()),
        (
            CleanupOutcome::Removed,
            "No commits beyond the project branch"
        )
    );
    assert!(!Path::new(&path).exists());

    e.ochre.set_archived(&thread, false).await.unwrap();
    e.send(&thread, "hello again").await;
    assert!(Path::new(&path).is_dir(), "the send recreated the worktree");
    let head = std::process::Command::new("git")
        .args(["symbolic-ref", "--short", "HEAD"])
        .current_dir(&path)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&head.stdout).trim(), branch);
}

#[tokio::test]
async fn projects_pin_archive_take_icons_and_override_settings() {
    let e = env().await;
    e.ochre
        .update_project(
            &e.project,
            ProjectPatch {
                name: Some("Renamed".into()),
                pinned: Some(true),
                archived: Some(true),
                icon: Some(Some(ProjectIcon::Monogram {
                    text: "RN".into(),
                    color: "teal".into(),
                })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let p = e.ochre.read(|s| s.projects[&e.project].clone());
    assert_eq!(p.name, "Renamed");
    assert!(p.pinned_at.is_some() && p.archived_at.is_some());
    let bad = e
        .ochre
        .update_project(
            &e.project,
            ProjectPatch {
                icon: Some(Some(ProjectIcon::Monogram {
                    text: "ABC".into(),
                    color: "teal".into(),
                })),
                ..Default::default()
            },
        )
        .await;
    assert!(bad.is_err(), "a monogram has one or two letters");

    // Adding the folder again brings the project back from the archive.
    let again = e
        .ochre
        .create_project("", e.repo.to_str().unwrap())
        .await
        .unwrap();
    assert_eq!(again, e.project);
    assert!(
        e.ochre
            .read(|s| s.projects[&e.project].archived_at.is_none())
    );

    assert_eq!(e.ochre.project_favicon(&e.project), None);
    std::fs::create_dir_all(e.repo.join("public")).unwrap();
    std::fs::write(e.repo.join("public/favicon.png"), b"png").unwrap();
    let chosen = e.repo.join("readme.txt");
    e.ochre
        .update_project(
            &e.project,
            ProjectPatch {
                favicon_path: Some(Some(chosen.to_string_lossy().into_owned())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    // A chosen file that is not an image falls back to the one found in the project.
    assert_eq!(
        e.ochre.project_favicon(&e.project),
        Some(e.repo.join("public/favicon.png"))
    );

    let mut settings = e.ochre.settings();
    settings.project_overrides.insert(
        e.project.as_str().to_owned(),
        ochre_engine::settings::ProjectOverrides {
            default_permission_mode: Some(PermissionMode::Supervised),
            ..Default::default()
        },
    );
    e.ochre.update_settings(settings).unwrap();
    assert_eq!(
        e.ochre.settings_for(&e.project).default_permission_mode,
        PermissionMode::Supervised
    );
    // T3's default runtime mode is full access.
    assert_eq!(
        e.ochre.settings().default_permission_mode,
        PermissionMode::FullAccess
    );
}

#[tokio::test]
async fn revert_files_too_restores_the_threads_own_worktree() {
    let e = env().await;
    let (thread, path) = worktree_thread(&e).await;
    e.send(&thread, "first").await;
    e.ochre.send(&thread, "write:later.txt").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let second = e.settled(&thread).await;
    let file = Path::new(&path).join("later.txt");
    assert!(file.exists());
    assert!(e.ochre.restore_isolated(&thread));
    e.ochre.rollback(&thread, &second.id, true).await.unwrap();
    assert!(!file.exists(), "the file the undone turn wrote is gone");
}

#[tokio::test]
async fn a_waited_setup_that_fails_stops_the_start_and_settling_runs_the_settle_action() {
    use ochre_core::ProjectScript;
    let e = env().await;
    let launch = || {
        e.ochre.launch_thread_in(
            LaunchThread {
                project_id: e.project.clone(),
                title: "t".into(),
                provider: ProviderKind::ClaudeCode,
                provider_instance: None,
                model: None,
                model_options: Default::default(),
                permission_mode: PermissionMode::Supervised,
                prompt: Some("hello".into()),
                delegated_from: None,
            },
            Some(ochre_engine::NewWorktree::default()),
        )
    };
    e.ochre
        .set_project_scripts(
            &e.project,
            vec![ProjectScript {
                name: "setup".into(),
                command: "exit 3".into(),
                run_on_worktree_create: true,
                wait_for_setup: true,
                ..Default::default()
            }],
        )
        .await
        .unwrap();
    let failed = launch().await.expect_err("the setup failed").to_string();
    assert!(failed.contains("exited with code 3"), "{failed}");

    e.ochre
        .set_project_scripts(
            &e.project,
            vec![ProjectScript {
                name: "wrap up".into(),
                command: "echo done > settled.txt".into(),
                run_on_settle: true,
                ..Default::default()
            }],
        )
        .await
        .unwrap();
    let (thread, _) = launch().await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let path = e
        .ochre
        .read_thread(&thread)
        .unwrap()
        .summary
        .thread
        .worktree
        .unwrap()
        .path;
    e.ochre
        .shelve(&thread, ochre_engine::ShelfAction::Settle)
        .await
        .unwrap();
    let file = Path::new(&path).join("settled.txt");
    let deadline = tokio::time::Instant::now() + WAIT;
    while !file.exists() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(file.exists(), "the settle action ran in the worktree");
}

#[tokio::test]
async fn a_servers_own_oauth_client_keeps_its_secret_in_the_store() {
    let e = env().await;
    let save = |previous: Option<&str>, name: &str, secret: serde_json::Value| {
        let server = serde_json::json!({
            "url": "https://mcp.example/x",
            "oauth": { "client_id": "app-1", "client_secret": secret },
        });
        e.ochre
            .mcp_server_save(None, previous, name, Some(&server), true)
    };
    // An agent's plain value is a secret here too.
    save(None, "mail", serde_json::json!("hush")).unwrap();
    let file = || std::fs::read_to_string(e._dirs.0.path().join("settings.json")).unwrap();
    assert!(file().contains("app-1") && !file().contains("hush"));
    save(Some("mail"), "post", serde_json::json!({ "stored": true })).unwrap();
    assert_eq!(
        e.ochre.mcp_servers_read(None)["servers"]["post"]["oauth"],
        serde_json::json!({ "client_id": "app-1", "client_secret": { "stored": true } })
    );
    let kept = |name: &str| {
        let name = ochre_engine::secrets::client_secret_name("env", name);
        e.ochre.secrets().get(&name).unwrap()
    };
    assert_eq!(
        (kept("mail"), kept("post").as_deref()),
        (None, Some("hush"))
    );
    // Automatic again: the secret goes.
    let plain = serde_json::json!({ "url": "https://mcp.example/x" });
    e.ochre
        .mcp_server_save(None, None, "post", Some(&plain), true)
        .unwrap();
    assert_eq!(kept("post"), None);
    let nameless = serde_json::json!({ "url": "https://x", "oauth": { "client_id": " " } });
    assert!(
        e.ochre
            .mcp_server_save(None, None, "bad", Some(&nameless), true)
            .is_err()
    );
}

#[tokio::test]
async fn mcp_servers_and_tool_switches_follow_settings_project_and_thread() {
    let e = env().await;
    e.ochre
        .mcp_server_update(
            None,
            "docs",
            Some(&serde_json::json!({ "command": "docs-mcp", "args": ["--stdio"], "env": { "TOKEN": "secret" } })),
        )
        .unwrap();
    assert!(
        e.ochre
            .mcp_server_update(
                None,
                "ochre",
                Some(&serde_json::json!({ "url": "https://x" }))
            )
            .is_err(),
        "ochre is reserved"
    );
    // An agent's plain string is saved as written, as T3's.
    let read = e.ochre.mcp_servers_read(None);
    assert_eq!(read["servers"]["docs"]["command"], "docs-mcp");
    assert_eq!(read["servers"]["docs"]["env"]["TOKEN"], "secret");
    assert!(
        e.ochre
            .mcp_server_update(
                None,
                "docs",
                Some(&serde_json::json!({ "command": "docs-mcp", "env": { "TOKEN": { "stored": true } } })),
            )
            .is_err(),
        "nothing is stored for a plain value"
    );

    // The Tools page types a secret: it goes to the store, never to settings.json, and a rename
    // carries it.
    e.ochre
        .mcp_server_save(
            None,
            None,
            "docs",
            Some(&serde_json::json!({ "command": "docs-mcp", "args": ["--stdio"], "env": { "TOKEN": { "secret": "hunter2" } } })),
            true,
        )
        .unwrap();
    let file = std::fs::read_to_string(e._dirs.0.path().join("settings.json")).unwrap();
    assert!(!file.contains("hunter2") && file.contains("value_redacted"));
    e.ochre
        .mcp_server_save(
            None,
            Some("docs"),
            "docs2",
            Some(&serde_json::json!({ "command": "docs-mcp", "env": { "KEY": { "stored": true, "as": "TOKEN" } } })),
            true,
        )
        .unwrap();
    let read = e.ochre.mcp_servers_read(None);
    assert!(read["servers"].get("docs").is_none());
    assert_eq!(
        read["servers"]["docs2"]["env"]["KEY"],
        serde_json::json!({ "stored": true })
    );
    let stored = e.ochre.secrets();
    assert_eq!(
        stored
            .get(&ochre_engine::secrets::mcp_name(
                "env", "docs2", false, "KEY"
            ))
            .unwrap()
            .as_deref(),
        Some("hunter2")
    );
    assert_eq!(
        stored
            .get(&ochre_engine::secrets::mcp_name(
                "env", "docs", false, "TOKEN"
            ))
            .unwrap(),
        None
    );
    e.ochre
        .mcp_server_save(
            None,
            Some("docs2"),
            "docs",
            Some(&serde_json::json!({ "command": "docs-mcp", "args": ["--stdio"], "env": { "KEY": { "stored": true } } })),
            true,
        )
        .unwrap();

    // The project switches the inherited server off.
    e.ochre
        .mcp_server_update(
            Some(&e.project),
            "docs",
            Some(&serde_json::json!({ "enabled": false })),
        )
        .unwrap();
    let listed = e.ochre.tools_list(None, Some(&e.project));
    assert!(!listed.mcp_servers[0].enabled);

    // A thread switches it back on for itself; its turns still run.
    let (thread, _) = e.launch("hello").await;
    let mut overrides = ToolOverrides::default();
    overrides.mcp_servers.insert("docs".into(), true);
    e.ochre
        .set_thread_tool_overrides(&thread, overrides)
        .await
        .unwrap();
    let listed = e.ochre.tools_list(Some(&thread), None);
    assert!(listed.mcp_servers[0].enabled && !listed.mcp_servers[0].settings_enabled);
    e.send(&thread, "again").await;
    assert!(e.last_text(&thread).starts_with("echo: again"));
}

#[tokio::test]
async fn a_watched_pull_request_wakes_its_thread_and_ends_on_merge() {
    use ochre_engine::milestones::Filter;
    use ochre_engine::pr_watch::Target;
    let e = env().await;
    let hub = e.ochre.milestones();
    let start = hub.read(None, None, &Filter::default(), 1, 0).cursor;
    let (thread, _) = e.launch("hello").await;
    let state = e.repo.join(".git/ochre-fake-gh.json");
    let mut pr = serde_json::json!({
        "number": 1, "title": "Add x", "html_url": "https://github.com/o/r/pull/1",
        "base": { "ref": "main" }, "head": { "ref": "f", "sha": "aaa1111" },
        "state": "open", "merged_at": null, "user": { "login": "tester" },
    });
    let write = |pr: &serde_json::Value, ci: serde_json::Value| {
        std::fs::write(
            &state,
            serde_json::json!({ "pulls": [pr], "check_runs": [ci] }).to_string(),
        )
        .unwrap();
    };
    let ci = |status: &str, conclusion: serde_json::Value| serde_json::json!({ "name": "ci", "status": status, "conclusion": conclusion, "html_url": "https://github.com/o/r/actions/runs/5/job/1" });
    write(&pr, ci("in_progress", serde_json::Value::Null));
    let target = Target {
        host: "github.com".into(),
        repository: "o/r".into(),
        number: 1,
        url: "https://github.com/o/r/pull/1".into(),
    };
    let outcome = e
        .ochre
        .watch_pull_request(&thread, &target, true, None)
        .await
        .unwrap();
    assert!(outcome.watching && !outcome.was_watching);
    assert_eq!(outcome.checks_state.as_deref(), Some("pending"));
    let links = e.ochre.thread_pull_requests(&thread).unwrap();
    assert_eq!(links[0].title.as_deref(), Some("Add x"));
    assert_eq!(links[0].watch.as_ref().unwrap().checks_pending, Some(true));

    // CI fails and a reviewer comments: one wake with both.
    pr["comments"] = serde_json::json!([{ "id": 9, "user": { "login": "reviewer" }, "body": "Please add a test", "created_at": "2099-01-01T00:00:00Z", "updated_at": "2099-01-01T00:00:00Z", "html_url": "https://github.com/o/r/pull/1#c9" }]);
    write(&pr, ci("completed", serde_json::json!("failure")));
    e.ochre.sweep_pull_request_watches_now().await;
    let wake = e.ochre.read(|s| {
        s.turns_of(&thread)
            .find(|t| t.notification.is_some())
            .cloned()
    });
    let wake = wake.expect("a wake");
    let n = wake.notification.clone().unwrap();
    assert_eq!(n.outcome, "failed");
    assert_eq!(n.summary, "#1: checks failed, new comments");
    let text = e.ochre.read(|s| {
        s.items_of(&thread)
            .find(|i| i.turn_id == wake.id)
            .map(|i| match &i.kind {
                ItemKind::UserMessage { text } => text.clone(),
                _ => String::new(),
            })
    });
    let text = text.unwrap();
    assert!(text.starts_with("Update on pull request #1 (https://github.com/o/r/pull/1), which Ochre is watching for you:\n- Checks failed on aaa1111:\n  - ci https://github.com/o/r/actions/runs/5/job/1\n- 1 new comment:\n  - reviewer: \"Please add a test\" https://github.com/o/r/pull/1#c9"), "{text}");
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let m = hub.read(Some(&start), None, &Filter::default(), 100, 0);
    let wake_milestone = m
        .events
        .iter()
        .map(|(m, _)| m.clone())
        .find(|m| m["type"] == "pr.watch_wake")
        .expect("milestone");
    assert_eq!(wake_milestone["pullRequests"][0]["number"], 1);
    assert_eq!(wake_milestone["watchEnded"], false);

    // Nothing new: no wake.
    let turns = e.ochre.read(|s| s.turns_of(&thread).count());
    e.ochre.sweep_pull_request_watches_now().await;
    assert_eq!(e.ochre.read(|s| s.turns_of(&thread).count()), turns);

    // It merges: one last wake and the watch ends; watching again reports the end.
    pr["state"] = "closed".into();
    pr["merged_at"] = "2099-01-02T00:00:00Z".into();
    pr["merged_by"] = serde_json::json!({ "login": "octo" });
    pr["merge_commit_sha"] = "1234567890".into();
    write(&pr, ci("completed", serde_json::json!("failure")));
    e.ochre.sweep_pull_request_watches_now().await;
    let last = e.ochre.read(|s| {
        s.turns_of(&thread)
            .filter_map(|t| t.notification.clone())
            .last()
    });
    assert_eq!(last.unwrap().summary, "#1: merged, stopped watching");
    let links = e.ochre.thread_pull_requests(&thread).unwrap();
    assert!(links[0].watch.is_none() && links[0].ended_watch.is_some());
    assert_eq!(links[0].state.as_deref(), Some("merged"));
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let again = e
        .ochre
        .watch_pull_request(&thread, &target, true, None)
        .await
        .unwrap();
    assert_eq!(again.state.as_deref(), Some("merged"));
    assert!(!again.watching);
}

#[tokio::test]
async fn acp_sessions_get_the_threads_model_reasoning_and_mode() {
    let home = ochre_testdir::tempdir().unwrap();
    let repo = ochre_testdir::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-acp"))),
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let project = ochre
        .create_project("", repo.path().to_str().unwrap())
        .await
        .unwrap();
    // The picker's catalog comes from a probe session.
    let _ = ochre.models(ProviderKind::OpenCode);
    let mut models = vec![];
    for _ in 0..200 {
        models = ochre.models(ProviderKind::OpenCode);
        if !models.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let names: Vec<_> = models
        .iter()
        .map(|m| (m.slug.as_str(), m.default))
        .collect();
    assert_eq!(names, [("small", true), ("big", false)]);
    let roles: Vec<_> = models[0]
        .options
        .iter()
        .map(|o| (o.id.as_str(), o.role.as_deref()))
        .collect();
    assert_eq!(
        roles,
        [
            ("effort", Some("reasoning")),
            ("_t3/session-mode", Some("mode"))
        ]
    );

    let (thread, _) = ochre
        .launch_thread(LaunchThread {
            project_id: project,
            title: String::new(),
            provider: ProviderKind::OpenCode,
            provider_instance: None,
            model: Some("big".into()),
            model_options: [
                ("effort".to_owned(), "high".to_owned()),
                ("_t3/session-mode".to_owned(), "auto".to_owned()),
            ]
            .into(),
            permission_mode: PermissionMode::Supervised,
            prompt: Some("hi".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    ochre.wait(&thread, WAIT).await.unwrap();
    let said = ochre.read(|s| {
        s.items_of(&thread)
            .filter_map(|i| match &i.kind {
                ItemKind::AssistantText { text } => Some(text.clone()),
                _ => None,
            })
            .last()
    });
    assert_eq!(
        said.as_deref(),
        Some("echo: hi [model=big effort=high mode=auto auth=none args=acp]")
    );
}

#[tokio::test]
async fn kiro_grok_and_fx_launch_with_t3s_flags() {
    let home = ochre_testdir::tempdir().unwrap();
    let repo = ochre_testdir::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: None,
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let project = ochre
        .create_project("", repo.path().to_str().unwrap())
        .await
        .unwrap();
    // Off until turned on, as in T3.
    assert!(!ochre.settings().provider(ProviderKind::Kiro).enabled);
    let mut settings = ochre.settings();
    for kind in [ProviderKind::Kiro, ProviderKind::Grok, ProviderKind::Fx] {
        let mut p = settings.provider(kind);
        p.enabled = true;
        p.binary = Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-acp")));
        p.env
            .insert("OCHRE_FAKE_ACP_AUTH".into(), "cached_token".into());
        settings.providers.insert(kind, p);
    }
    ochre.update_settings(settings).unwrap();
    for (kind, mode, expected) in [
        (
            ProviderKind::Kiro,
            PermissionMode::FullAccess,
            "mode=ask auth=none args=acp --agent-engine=v3 --auth-method=cli",
        ),
        (
            ProviderKind::Grok,
            PermissionMode::Supervised,
            "mode=ask auth=cached_token args=--permission-mode default agent stdio",
        ),
        (
            ProviderKind::Grok,
            PermissionMode::FullAccess,
            "mode=ask auth=cached_token args=agent --always-approve stdio",
        ),
        (
            ProviderKind::Fx,
            PermissionMode::Supervised,
            "mode=ask auth=none args=acp",
        ),
    ] {
        let (thread, _) = ochre
            .launch_thread(LaunchThread {
                project_id: project.clone(),
                title: String::new(),
                provider: kind,
                provider_instance: None,
                model: None,
                model_options: Default::default(),
                permission_mode: mode,
                prompt: Some("hi".into()),
                delegated_from: None,
            })
            .await
            .unwrap();
        ochre.wait(&thread, WAIT).await.unwrap();
        let said = ochre.read(|s| {
            s.items_of(&thread)
                .filter_map(|i| match &i.kind {
                    ItemKind::AssistantText { text } => Some(text.clone()),
                    _ => None,
                })
                .last()
        });
        assert!(
            said.as_deref()
                .unwrap_or_default()
                .ends_with(&format!("{expected}]")),
            "{kind:?}: {said:?}"
        );
    }
}

#[tokio::test]
async fn registry_agents_install_checked_and_run_as_instances() {
    use sha2::Digest as _;
    let dir = ochre_testdir::tempdir().unwrap();
    // A release archive of the fake agent, as the registry would list it.
    let stage = dir.path().join("stage");
    std::fs::create_dir_all(stage.join("bin")).unwrap();
    let exe = if cfg!(windows) {
        "fake-agent.exe"
    } else {
        "fake-agent"
    };
    ochre_testdir::copy_program(
        env!("CARGO_BIN_EXE_ochre-fake-acp"),
        stage.join("bin").join(exe),
    )
    .unwrap();
    let archive = dir.path().join("fake-agent.tar.gz");
    let tar = std::env::var_os("SystemRoot")
        .map(|r| PathBuf::from(r).join("System32").join("tar.exe"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("tar"));
    assert!(
        std::process::Command::new(&tar)
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&stage)
            .arg("bin")
            .status()
            .unwrap()
            .success()
    );
    let sha = sha2::Sha256::digest(std::fs::read(&archive).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let url = format!(
        "file:///{}",
        archive
            .display()
            .to_string()
            .replace(std::path::MAIN_SEPARATOR, "/")
            .trim_start_matches('/')
    );
    let targets: serde_json::Value = ochre_engine::acp_registry::platform_targets()
        .into_iter()
        .map(|t| (t.to_owned(), serde_json::json!({ "archive": url, "cmd": format!("./bin/{exe}"), "args": ["acp"], "sha256": sha })))
        .collect::<serde_json::Map<_, _>>()
        .into();
    let mut bad_targets = targets.clone();
    for t in bad_targets.as_object_mut().unwrap().values_mut() {
        t["sha256"] = serde_json::json!("00");
    }
    let registry = dir.path().join("registry.json");
    std::fs::write(
        &registry,
        serde_json::json!({ "version": "1.0.0", "agents": [
            { "id": "fake-agent", "name": "Fake Agent", "version": "1.2.3", "description": "A test agent",
              "distribution": { "binary": targets } },
            { "id": "tampered", "name": "Tampered", "version": "1.0.0", "description": "Wrong hash",
              "distribution": { "binary": bad_targets } },
            { "id": "opencode", "name": "OpenCode", "version": "1.0.0", "description": "First-class",
              "distribution": { "binary": {} } }
        ] })
        .to_string(),
    )
    .unwrap();

    let home = ochre_testdir::tempdir().unwrap();
    let repo = ochre_testdir::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: None,
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    ochre.use_acp_registry(registry.to_str().unwrap());
    let found = ochre.acp_registry_search("agent").await.unwrap();
    let ids: Vec<_> = found
        .iter()
        .map(|r| (r.agent.id.as_str(), r.integrity.as_str()))
        .collect();
    assert_eq!(ids, [("fake-agent", "sha256")]);

    let err = ochre
        .add_acp_registry_agent("tampered", None, Default::default())
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("did not match its declared SHA-256"),
        "{err}"
    );
    let added = ochre
        .add_acp_registry_agent("fake-agent", None, Default::default())
        .await
        .unwrap();
    assert_eq!(
        (added.id.as_str(), added.label.as_str()),
        ("fake-agent", "Fake Agent")
    );
    assert_eq!(
        ochre.acp_agent_status("fake-agent").1.as_deref(),
        Some("1.2.3")
    );

    let project = ochre
        .create_project("", repo.path().to_str().unwrap())
        .await
        .unwrap();
    let (thread, _) = ochre
        .launch_thread(LaunchThread {
            project_id: project,
            title: String::new(),
            provider: ProviderKind::Acp,
            provider_instance: Some("fake-agent".into()),
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            prompt: Some("hi".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    ochre.wait(&thread, WAIT).await.unwrap();
    let said = ochre.read(|s| {
        s.items_of(&thread)
            .filter_map(|i| match &i.kind {
                ItemKind::AssistantText { text } => Some(text.clone()),
                _ => None,
            })
            .last()
    });
    assert!(said.unwrap_or_default().ends_with("args=acp]"));

    // A new registry version is installed on the next update pass.
    let text = std::fs::read_to_string(&registry)
        .unwrap()
        .replace("1.2.3", "1.2.4");
    std::fs::write(&registry, text).unwrap();
    assert_eq!(ochre.update_acp_agents().await, ["fake-agent"]);
    assert_eq!(
        ochre.acp_agent_status("fake-agent").1.as_deref(),
        Some("1.2.4")
    );
    assert!(ochre.update_acp_agents().await.is_empty());

    ochre.remove_acp_agent("fake-agent").await.unwrap();
    assert!(!home.path().join("tools").join("fake-agent").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn agents_sign_in_through_a_browser_link_or_a_login_terminal() {
    use ochre_engine::acp_auth::{Interaction, Phase, Target};
    let home = ochre_testdir::tempdir().unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: None,
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let marker = home.path().join("signed-in");
    let mut agent = ochre
        .add_local_acp_agent(
            "Fake",
            env!("CARGO_BIN_EXE_ochre-fake-acp"),
            vec!["acp".into()],
        )
        .unwrap();
    agent.env.insert(
        "OCHRE_FAKE_ACP_SIGNED_IN".into(),
        marker.display().to_string(),
    );
    ochre.update_acp_agent(agent.clone()).unwrap();
    let target = Target::Agent(agent.id.clone());
    let wait_for = |what: &'static str, ok: &dyn Fn(&ochre_engine::acp_auth::AuthState) -> bool| {
        let deadline = std::time::Instant::now() + WAIT;
        loop {
            let s = ochre.auth_state(&target);
            if ok(&s) {
                return s;
            }
            assert!(std::time::Instant::now() < deadline, "{what}: {s:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };

    ochre.discover_auth(&agent.id, false);
    let s = wait_for("methods", &|s| {
        s.methods.as_ref().is_some_and(|m| !m.is_empty())
    });
    let ids: Vec<_> = s.methods.unwrap().into_iter().map(|m| m.id).collect();
    assert_eq!(ids, ["browser", "terminal"]);
    assert!(!s.signed_in);

    // The agent hands over a link; opening it signs in, and a session proves it.
    ochre
        .start_sign_in(target.clone(), Some("browser".into()))
        .unwrap();
    let s = wait_for("link", &|s| {
        matches!(s.interaction, Interaction::Browser { .. })
    });
    assert!(
        matches!(&s.interaction, Interaction::Browser { url, .. } if url == "https://example.com/fake-sign-in")
    );
    ochre.answer_sign_in_link(&target, true);
    let s = wait_for("signed in", &|s| s.phase == Phase::Succeeded);
    assert!(s.signed_in && s.can_logout && marker.exists());

    ochre.sign_out(&target).await.unwrap();
    assert!(!marker.exists() && !ochre.auth_state(&target).signed_in);

    // The login command runs in a terminal; its exit with 0 and a session finish the sign-in.
    ochre
        .start_sign_in(target.clone(), Some("terminal".into()))
        .unwrap();
    let s = wait_for("terminal done", &|s| {
        matches!(s.phase, Phase::Succeeded | Phase::Failed)
    });
    assert_eq!(s.phase, Phase::Succeeded, "{:?}", s.message);
    assert!(marker.exists() && ochre.auth_confirmed(&target));

    // A changed launch forgets the confirmation.
    let mut changed = agent.clone();
    changed.args.push("--verbose".into());
    changed.env.insert(
        "OCHRE_FAKE_ACP_SIGNED_IN".into(),
        marker.display().to_string(),
    );
    ochre.update_acp_agent(changed).unwrap();
    assert!(!ochre.auth_confirmed(&target));
}

#[tokio::test]
async fn agent_sessions_list_import_with_history_and_delete() {
    let home = ochre_testdir::tempdir().unwrap();
    let repo = ochre_testdir::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: None,
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let project = ochre
        .create_project("", repo.path().to_str().unwrap())
        .await
        .unwrap();
    let mut agent = ochre
        .add_local_acp_agent(
            "Fake",
            env!("CARGO_BIN_EXE_ochre-fake-acp"),
            vec!["acp".into()],
        )
        .unwrap();
    agent
        .env
        .insert("OCHRE_FAKE_ACP_SESSIONS".into(), "1".into());
    agent.custom_models.push("my-model".into());
    ochre.update_acp_agent(agent.clone()).unwrap();

    let page = ochre.acp_sessions(&agent.id, &project, None).await.unwrap();
    assert!(page.capabilities.list && page.capabilities.load && page.capabilities.delete);
    let titles: Vec<_> = page
        .sessions
        .iter()
        .map(|s| s.title.clone().unwrap_or_default())
        .collect();
    assert_eq!(titles, ["Fix the parser", "Write docs"]);

    let (thread, fresh) = ochre
        .import_acp_session(&agent.id, &project, &page.sessions[0])
        .await
        .unwrap();
    assert!(fresh);
    let view = ochre.read_thread(&thread).unwrap();
    assert_eq!(view.summary.thread.title, "Fix the parser");
    assert_eq!(
        view.summary.thread.provider_session_id.as_deref(),
        Some("old-1")
    );
    let texts: Vec<String> = view
        .items
        .iter()
        .map(|i| match &i.kind {
            ItemKind::UserMessage { text } => format!("user: {text}"),
            ItemKind::AssistantText { text } => format!("agent: {text}"),
            _ => String::new(),
        })
        .collect();
    assert_eq!(texts, ["user: Fix the parser", "agent: Fixed it."]);
    // Importing again finds the same thread; its session cannot be deleted under it.
    let (again, fresh) = ochre
        .import_acp_session(&agent.id, &project, &page.sessions[0])
        .await
        .unwrap();
    assert!(!fresh && again == thread);
    assert!(
        ochre
            .delete_acp_session(&agent.id, &project, "old-1")
            .await
            .is_err()
    );
    ochre
        .delete_acp_session(&agent.id, &project, "old-2")
        .await
        .unwrap();

    // Custom models are listed after the agent's own.
    let mut models = vec![];
    for _ in 0..200 {
        models = ochre.models_for(ProviderKind::Acp, Some(&agent.id));
        if models.len() > 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(models.last().map(|m| m.slug.as_str()), Some("my-model"));
}

/// A release of the fake `agy` as Google's manifest would list it: (manifest path, sha512).
fn fake_agy_release(dir: &Path, version: &str, sha_override: Option<&str>) -> PathBuf {
    use sha2::Digest as _;
    let stage = dir.join("agy-stage");
    std::fs::create_dir_all(&stage).unwrap();
    let asset = if cfg!(windows) {
        let a = dir.join("cli_windows_x64.exe");
        ochre_testdir::copy_program(env!("CARGO_BIN_EXE_ochre-fake-agy"), &a).unwrap();
        a
    } else {
        ochre_testdir::copy_program(
            env!("CARGO_BIN_EXE_ochre-fake-agy"),
            stage.join("antigravity"),
        )
        .unwrap();
        let a = dir.join("cli.tar.gz");
        assert!(
            std::process::Command::new("tar")
                .arg("-czf")
                .arg(&a)
                .arg("-C")
                .arg(&stage)
                .arg("antigravity")
                .status()
                .unwrap()
                .success()
        );
        a
    };
    let sha = sha2::Sha512::digest(std::fs::read(&asset).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let url = format!(
        "file:///{}",
        asset
            .display()
            .to_string()
            .replace(std::path::MAIN_SEPARATOR, "/")
            .trim_start_matches('/')
    );
    let manifest = dir.join(format!("manifest-{version}.json"));
    std::fs::write(
        &manifest,
        serde_json::json!({ "version": version, "url": url, "sha512": sha_override.unwrap_or(&sha) })
            .to_string(),
    )
    .unwrap();
    manifest
}

async fn antigravity_installed(ochre: &Ochre) -> ochre_engine::antigravity::InstallState {
    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    loop {
        let s = ochre.antigravity_install();
        if !s.installing() || std::time::Instant::now() > deadline {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn antigravitys_runtime_installs_checked_and_comes_off() {
    use ochre_engine::antigravity::InstallPhase;
    let dir = ochre_testdir::tempdir().unwrap();
    let home = ochre_testdir::tempdir().unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: None,
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let mut settings = ochre.settings();
    settings.providers.insert(
        ProviderKind::Antigravity,
        ochre_engine::settings::ProviderSettings {
            enabled: true,
            ..Default::default()
        },
    );
    ochre.update_settings(settings).unwrap();
    let status = ochre.provider_status(ProviderKind::Antigravity, true).await;
    assert!(!status.installed, "{status:?}");

    // A download that fails its checksum installs nothing.
    let bad = fake_agy_release(dir.path(), "1.5.21", Some(&"0".repeat(128)));
    ochre.use_antigravity_manifest(bad.to_str().unwrap());
    ochre.install_antigravity().unwrap();
    let s = antigravity_installed(&ochre).await;
    assert_eq!(s.phase, InstallPhase::Failed, "{s:?}");
    assert_eq!(
        s.message.as_deref(),
        Some("The Antigravity download failed its size or checksum check. Nothing was installed.")
    );
    assert_eq!(s.installed_version, None);

    // A runtime that is not the release it claims to be is refused.
    let wrong = fake_agy_release(dir.path(), "1.5.30", None);
    ochre.use_antigravity_manifest(wrong.to_str().unwrap());
    ochre.install_antigravity().unwrap();
    let s = antigravity_installed(&ochre).await;
    assert_eq!(s.phase, InstallPhase::Failed, "{s:?}");
    assert_eq!(
        s.message.as_deref(),
        Some("The downloaded runtime did not identify as the expected Google Antigravity release.")
    );

    let good = fake_agy_release(dir.path(), "1.5.21", None);
    ochre.use_antigravity_manifest(good.to_str().unwrap());
    ochre.install_antigravity().unwrap();
    let s = antigravity_installed(&ochre).await;
    assert_eq!(s.phase, InstallPhase::Succeeded, "{s:?}");
    assert_eq!(s.installed_version.as_deref(), Some("1.5.21"));
    assert!(s.can_remove);
    let status = ochre.provider_status(ProviderKind::Antigravity, true).await;
    assert!(status.installed, "{status:?}");
    assert_eq!(status.version.as_deref(), Some("1.5.21"));
    assert!(status.needs_sign_in);
    assert_eq!(
        status.message.as_deref(),
        Some("Sign in with Google to use Antigravity.")
    );

    ochre.remove_antigravity_runtime().await.unwrap();
    let s = ochre.antigravity_install();
    assert_eq!(s.installed_version, None);
    assert!(!s.can_remove);
    assert!(
        !ochre
            .provider_status(ProviderKind::Antigravity, true)
            .await
            .installed
    );
}

/// Installs Google's real current release into a throwaway home (network; about 1 GB unpacked
/// on its handshake): `cargo test -p ochre-engine --test engine live_antigravity -- --ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads Google's Antigravity runtime"]
async fn live_antigravity_install() {
    ochre_engine::outside::allow(None);
    use ochre_engine::antigravity::InstallPhase;
    let home = ochre_testdir::tempdir().unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: None,
        opencode_binary: None,
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let release = ochre.check_antigravity_release(true).await.unwrap();
    eprintln!("release {release:?}");
    ochre.install_antigravity().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(1800);
    let s = loop {
        let s = ochre.antigravity_install();
        if !s.installing() || std::time::Instant::now() > deadline {
            break s;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    };
    eprintln!("install {s:?}");
    assert_eq!(s.phase, InstallPhase::Succeeded, "{s:?}");
    assert_eq!(s.installed_version, Some(release.version));
    ochre.remove_antigravity_runtime().await.unwrap();
}

struct Agy {
    ochre: Ochre,
    project: ProjectId,
    _home: ochre_testdir::TempDir,
    _repo: ochre_testdir::TempDir,
    _bin: ochre_testdir::TempDir,
}

impl Agy {
    async fn new() -> Agy {
        let home = ochre_testdir::tempdir().unwrap();
        let repo = ochre_testdir::tempdir().unwrap();
        let bin = ochre_testdir::tempdir().unwrap();
        git(repo.path(), &["init", "-q"]);
        // A custom runtime must be named as the CLI is.
        let agy = bin
            .path()
            .join(if cfg!(windows) { "agy.exe" } else { "agy" });
        ochre_testdir::copy_program(env!("CARGO_BIN_EXE_ochre-fake-agy"), &agy).unwrap();
        let ochre = Ochre::open(Config {
            home: home.path().to_path_buf(),
            claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
            opencode_binary: None,
            gh_binary: None,
            glab_binary: None,
            mcp_port: 0,
        })
        .await
        .unwrap();
        let mut settings = ochre.settings();
        settings.providers.insert(
            ProviderKind::Antigravity,
            ochre_engine::settings::ProviderSettings {
                enabled: true,
                binary: Some(agy),
                ..Default::default()
            },
        );
        ochre.update_settings(settings).unwrap();
        let project = ochre
            .create_project("", repo.path().to_str().unwrap())
            .await
            .unwrap();
        Agy {
            ochre,
            project,
            _home: home,
            _repo: repo,
            _bin: bin,
        }
    }

    fn sign_in(&self) {
        let data = ochre_engine::antigravity::profile_dir(&self.ochre.config().home)
            .join("antigravity-acp");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("acp_token.json"), "{}").unwrap();
    }

    async fn start(
        &self,
        prompt: &str,
        mode: PermissionMode,
        model: Option<&str>,
        options: &[(&str, &str)],
    ) -> ThreadId {
        let (thread, _) = self
            .ochre
            .launch_thread(LaunchThread {
                project_id: self.project.clone(),
                title: String::new(),
                provider: ProviderKind::Antigravity,
                provider_instance: None,
                model: model.map(str::to_owned),
                model_options: options
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
                permission_mode: mode,
                prompt: Some(prompt.into()),
                delegated_from: None,
            })
            .await
            .unwrap();
        thread
    }

    async fn launch(
        &self,
        prompt: &str,
        mode: PermissionMode,
        model: Option<&str>,
        options: &[(&str, &str)],
    ) -> (ThreadId, ThreadActivity) {
        let thread = self.start(prompt, mode, model, options).await;
        let activity = self.ochre.wait(&thread, WAIT).await.unwrap();
        (thread, activity)
    }

    fn texts(&self, thread: &ThreadId) -> Vec<String> {
        self.ochre.read(|s| {
            s.items_of(thread)
                .filter_map(|i| match &i.kind {
                    ItemKind::AssistantText { text } => Some(text.clone()),
                    _ => None,
                })
                .collect()
        })
    }

    fn last_text(&self, thread: &ThreadId) -> String {
        self.texts(thread).last().cloned().unwrap_or_default()
    }

    fn last_status(&self, thread: &ThreadId) -> TurnStatus {
        self.ochre
            .read(|s| s.turns_of(thread).last().map(|t| t.status.clone()))
            .unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn antigravity_threads_sign_in_choose_models_and_ask() {
    let a = Agy::new().await;
    // Not signed in: the thread says to sign in in Settings.
    let (thread, _) = a.launch("hi", PermissionMode::Supervised, None, &[]).await;
    assert_eq!(
        a.last_status(&thread),
        TurnStatus::Failed {
            message: ochre_engine::antigravity::SIGN_IN_REQUIRED.into()
        }
    );
    assert!(
        a.ochre
            .provider_status(ProviderKind::Antigravity, true)
            .await
            .needs_sign_in
    );

    a.sign_in();
    // The model first, then its own thinking level; agy's mode stays `default`.
    let (thread, activity) = a
        .launch(
            "hi",
            PermissionMode::Supervised,
            Some("gemini-3-pro"),
            &[("thinking", "high")],
        )
        .await;
    assert_eq!(
        activity,
        ThreadActivity::Idle,
        "{:?}",
        a.last_status(&thread)
    );
    assert_eq!(
        a.last_text(&thread),
        "echo: hi [model=gemini-3-pro thinking=high mode=default auth=oauth-personal]"
    );
    // A session that opened proves the sign-in.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !a.ochre
            .provider_status(ProviderKind::Antigravity, true)
            .await
            .needs_sign_in
    );

    // A model the account does not have.
    let (thread, _) = a
        .launch("hi", PermissionMode::Supervised, Some("gpt-9"), &[])
        .await;
    assert_eq!(
        a.last_status(&thread),
        TurnStatus::Failed {
            message: "Antigravity model 'gpt-9' is unavailable for this Google account. Select an available model.".into()
        }
    );

    // Supervised: the command asks; it runs as a command with its output.
    let (thread, activity) = a
        .launch("run it", PermissionMode::Supervised, None, &[])
        .await;
    assert_eq!(activity, ThreadActivity::WaitingOnRequest);
    let request = a.ochre.pending_requests(Some(&thread)).pop().unwrap();
    a.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    a.ochre.wait(&thread, WAIT).await.unwrap();
    assert_eq!(a.last_text(&thread), "permission: run-this-time");
    let tool = a.ochre.read(|s| {
        s.items_of(&thread).find_map(|i| match &i.kind {
            ItemKind::ToolCall {
                name,
                input,
                output,
                ..
            } => Some((name.clone(), input.clone(), output.clone())),
            _ => None,
        })
    });
    assert_eq!(
        tool,
        Some((
            "command".into(),
            serde_json::json!({ "command": "cat probe.txt", "cwd": "/workspace" }),
            Some("after\n".into())
        ))
    );

    // Full access: Ochre answers agy's request itself.
    let (thread, activity) = a
        .launch("run it", PermissionMode::FullAccess, None, &[])
        .await;
    assert_eq!(activity, ThreadActivity::Idle);
    assert_eq!(a.last_text(&thread), "permission: run-this-time");

    // agy's own question, through the permission method.
    let (thread, activity) = a
        .launch("question", PermissionMode::Supervised, None, &[])
        .await;
    assert_eq!(activity, ThreadActivity::WaitingOnRequest);
    let request = a.ochre.pending_requests(Some(&thread)).pop().unwrap();
    let RequestKind::Questions { questions } = &request.kind else {
        panic!("expected a question, got {:?}", request.kind);
    };
    assert_eq!(questions[0].question, "Which color?");
    let answers = [("Which color?".to_owned(), "Blue".to_owned())]
        .into_iter()
        .collect();
    a.ochre
        .respond(&request.id, RequestDecision::Answer { answers })
        .await
        .unwrap();
    a.ochre.wait(&thread, WAIT).await.unwrap();
    assert_eq!(a.last_text(&thread), "picked 2");

    // `ask_question`: in number order, typed answers in `qN_other`.
    let (thread, activity) = a.launch("ask", PermissionMode::Supervised, None, &[]).await;
    assert_eq!(activity, ThreadActivity::WaitingOnRequest);
    let request = a.ochre.pending_requests(Some(&thread)).pop().unwrap();
    let answers = [
        ("Which target?".to_owned(), "staging".to_owned()),
        ("Which stages?".to_owned(), "Tests".to_owned()),
        ("Ship it?".to_owned(), "Later".to_owned()),
    ]
    .into_iter()
    .collect();
    a.ochre
        .respond(&request.id, RequestDecision::Answer { answers })
        .await
        .unwrap();
    a.ochre.wait(&thread, WAIT).await.unwrap();
    let said = a.last_text(&thread);
    let content: serde_json::Value =
        serde_json::from_str(said.strip_prefix("form: ").unwrap()).unwrap();
    assert_eq!(
        content,
        serde_json::json!({ "action": "accept", "content": { "q1": "1", "q2": ["2"], "q10_other": "Later" } })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn antigravity_reads_quota_failures_from_its_log_and_takes_steering() {
    let a = Agy::new().await;
    a.sign_in();
    let (thread, _) = a
        .launch("quota", PermissionMode::Supervised, None, &[])
        .await;
    assert_eq!(
        a.last_status(&thread),
        TurnStatus::Failed {
            message: "You have reached your Antigravity quota for this period.".into()
        }
    );
    let limit = a
        .ochre
        .read(|s| s.threads.get(&thread).and_then(|t| t.usage_limit.clone()));
    assert!(limit.is_some(), "the thread is marked limited");

    // A message during the turn joins it.
    let thread = a.start("slow", PermissionMode::Supervised, None, &[]).await;
    let deadline = std::time::Instant::now() + WAIT;
    // Running, and agy has started answering ("working").
    while !a
        .ochre
        .read(|s| s.turns_of(&thread).any(|t| t.status == TurnStatus::Running))
    {
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    a.ochre.steer(&thread, "go").await.unwrap();
    assert_eq!(
        a.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    assert_eq!(a.last_status(&thread), TurnStatus::Completed);
    assert!(
        a.last_text(&thread).ends_with("then steered: go"),
        "{:?}",
        a.texts(&thread)
    );
}

async fn auth_settled(ochre: &Ochre) -> ochre_engine::acp_auth::AuthState {
    let target = ochre_engine::acp_auth::Target::Builtin(ProviderKind::Antigravity);
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        let s = ochre.auth_state(&target);
        if !s.active() || std::time::Instant::now() > deadline {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn antigravity_signs_in_with_a_google_code_a_key_or_enterprise() {
    use ochre_engine::acp_auth::{Interaction, Phase, Target};
    let a = Agy::new().await;
    let target = Target::Builtin(ProviderKind::Antigravity);

    // Google account: agy's link shows with a field for the code its page gives.
    a.ochre.start_sign_in(target.clone(), None).unwrap();
    let deadline = std::time::Instant::now() + WAIT;
    let url = loop {
        if let Interaction::Code { url, .. } = a.ochre.auth_state(&target).interaction {
            break url;
        }
        assert!(std::time::Instant::now() < deadline, "no sign-in link");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(url.starts_with("https://accounts.google.com/o/oauth2/auth?"));
    let err = a
        .ochre
        .submit_sign_in_code(&target, "not a code")
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("Paste the code from the Antigravity page")
    );
    a.ochre
        .submit_sign_in_code(
            &target,
            "https://antigravity.google/oauth-callback?code=good-code&state=fakestate",
        )
        .unwrap();
    let s = auth_settled(&a.ochre).await;
    assert_eq!(s.phase, Phase::Succeeded, "{s:?}");
    assert_eq!(s.message.as_deref(), Some("Signed in with Google."));
    assert!(s.signed_in);
    assert!(
        !a.ochre
            .provider_status(ProviderKind::Antigravity, true)
            .await
            .needs_sign_in
    );

    // Sign-out goes through agy's own logout.
    a.ochre.sign_out(&target).await.unwrap();
    let s = a.ochre.auth_state(&target);
    assert!(!s.signed_in);
    assert_eq!(s.message.as_deref(), Some("Signed out of Google."));
    let (thread, _) = a.launch("hi", PermissionMode::Supervised, None, &[]).await;
    assert_eq!(
        a.last_status(&thread),
        TurnStatus::Failed {
            message: ochre_engine::antigravity::SIGN_IN_REQUIRED.into()
        }
    );

    // A Gemini API key: none set cannot launch; with one, sign-in checks it.
    let mut settings = a.ochre.settings();
    settings.antigravity.auth_method = "gemini-api-key".into();
    a.ochre.update_settings(settings).unwrap();
    assert!(a.ochre.start_sign_in(target.clone(), None).is_err());
    a.ochre.set_antigravity_api_key(Some("k-123")).unwrap();
    a.ochre.start_sign_in(target.clone(), None).unwrap();
    let s = auth_settled(&a.ochre).await;
    assert_eq!(s.phase, Phase::Succeeded, "{s:?}");
    assert_eq!(s.message.as_deref(), Some("Connected to Antigravity."));
    let (thread, _) = a.launch("hi", PermissionMode::Supervised, None, &[]).await;
    assert!(a.last_text(&thread).ends_with("auth=gemini-api-key]"));

    // Gemini Enterprise needs its project; agy's printed link shows for the browser.
    let mut settings = a.ochre.settings();
    settings.antigravity.auth_method = "oauth-business".into();
    a.ochre.update_settings(settings).unwrap();
    assert!(a.ochre.start_sign_in(target.clone(), None).is_err());
    let mut settings = a.ochre.settings();
    settings.antigravity.gcp_project = Some("proj".into());
    settings.antigravity.gcp_location = Some("us-central1".into());
    a.ochre.update_settings(settings).unwrap();
    a.ochre.start_sign_in(target.clone(), None).unwrap();
    let s = auth_settled(&a.ochre).await;
    assert_eq!(s.phase, Phase::Succeeded, "{s:?}");
    let written = std::fs::read_to_string(
        ochre_engine::antigravity::profile_dir(&a.ochre.config().home)
            .join("antigravity-acp")
            .join("settings.json"),
    )
    .unwrap();
    assert!(written.contains("\"oauth-business\"") && written.contains("\"proj\""));
}

/// Sums this computer's real agent logs (read only; the cache goes to a throwaway home):
/// `cargo test -p ochre-engine --release --test engine live_usage -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "reads this computer's agent logs"]
async fn live_usage_summary() {
    ochre_engine::outside::allow(None);
    let home = ochre_testdir::tempdir().unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: None,
        opencode_binary: None,
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let asked: Vec<_> = ochre
        .usage_access_requests()
        .into_iter()
        .map(|(p, _)| (p, true))
        .collect();
    ochre.answer_usage_access(&asked).unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    for pass in 0..2 {
        let t = std::time::Instant::now();
        let s = ochre
            .usage_summary(ochre_engine::usage::Window::days(
                30,
                now,
                &ochre_engine::usage::LocalZone,
            ))
            .await
            .unwrap();
        let v = ochre_engine::usage::View::new(&s, &[], None, &ochre_engine::usage::LocalZone);
        eprintln!(
            "pass {pass}: {:?} buckets={} cost=${:.2} tokens={} records={} sessions={} pricing={:?}/{}",
            t.elapsed(),
            s.buckets.len(),
            v.cost_usd,
            v.total_tokens,
            v.records,
            v.sessions,
            s.pricing.status,
            s.pricing.known_models
        );
        for p in &v.providers {
            eprintln!(
                "  {:?} ${:.2} {} tokens",
                p.provider, p.cost_usd, p.total_tokens
            );
        }
        for m in v.models.iter().take(6) {
            eprintln!(
                "  {} ${:.2} unknown={}",
                m.model,
                m.cost_usd,
                m.cost_unknown()
            );
        }
        for src in &s.sources {
            eprintln!(
                "  {} {:?} files={} {:?}",
                src.dir, src.status, src.scanned_files, src.message
            );
        }
    }
}

/// Reads this computer's Claude limit windows with Claude Code's sign-in:
/// `cargo test -p ochre-engine --test engine live_claude_limits -- --ignored --nocapture`.
#[test]
#[ignore = "asks Anthropic for this account's limits"]
fn live_claude_limits() {
    ochre_engine::outside::allow(None);
    let l = ochre_engine::usage::limits::claude(None, chrono::Utc::now().timestamp_millis());
    for w in &l.windows {
        eprintln!(
            "{} {:?} used={} resets={:?} mins={:?}",
            w.label, w.kind, w.used_percent, w.resets_at, w.window_duration_mins
        );
    }
    eprintln!(
        "plan={:?} unavailable={:?} email set={}",
        l.plan,
        l.unavailable,
        l.email.is_some()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_status_reports_a_signed_out_cli() {
    let home = ochre_testdir::tempdir().unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: None,
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let status = ochre.provider_status(ProviderKind::ClaudeCode, true).await;
    assert!(status.installed && !status.needs_sign_in, "{status:?}");
    assert_eq!(status.message, None);

    // The CLI's own environment says it is signed out.
    let mut settings = ochre.settings();
    let mut claude = settings.provider(ProviderKind::ClaudeCode);
    claude
        .env
        .insert("OCHRE_FAKE_CLAUDE_AUTH".into(), "out".into());
    settings.providers.insert(ProviderKind::ClaudeCode, claude);
    ochre.update_settings(settings).unwrap();
    let status = ochre.provider_status(ProviderKind::ClaudeCode, true).await;
    assert!(status.installed && status.needs_sign_in, "{status:?}");
    assert_eq!(
        status.message.as_deref(),
        Some("Claude Code is not authenticated. Run `claude auth login` and try again.")
    );
}

#[tokio::test]
async fn a_requested_reclaim_runs_when_the_next_ochre_opens() {
    let home = ochre_testdir::tempdir().unwrap();
    let config = Config {
        home: home.path().to_path_buf(),
        claude_binary: None,
        opencode_binary: None,
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    };
    // Ochre stopped with a request left behind: the database exists and nothing has it open.
    drop(ochre_engine::store::Store::open(&home.path().join("ochre.sqlite")).unwrap());
    ochre_engine::reclaim::request(home.path()).unwrap();
    let ochre = Ochre::open(config).await.unwrap();
    let storage = ochre.database_storage().unwrap();
    assert!(storage.status.incremental_vacuum_enabled);
    assert!(!storage.requested);
    assert_eq!(storage.failure, None);
}

async fn bare_ochre(home: &Path) -> Ochre {
    Ochre::open(Config {
        home: home.to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: None,
        gh_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-gh"))),
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap()
}

/// The generated title lands after the turn: waits for the event that carries it, so a read of
/// the title is of the one that stays.
async fn generated_title(ochre: &Ochre, thread: &ThreadId) -> String {
    let mut rx = ochre.subscribe();
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let title = ochre.read_thread(thread).unwrap().summary.thread.title;
        if title == "Fake Generated Title" || tokio::time::Instant::now() > deadline {
            return title;
        }
        let _ = tokio::time::timeout_at(deadline, rx.recv()).await;
    }
}

fn scratch_launch(project: &ProjectId, prompt: Option<&str>) -> LaunchThread {
    LaunchThread {
        project_id: project.clone(),
        title: String::new(),
        provider: ProviderKind::ClaudeCode,
        provider_instance: None,
        model: None,
        model_options: Default::default(),
        permission_mode: PermissionMode::Supervised,
        prompt: prompt.map(Into::into),
        delegated_from: None,
    }
}

#[tokio::test]
async fn scratch_is_off_when_the_home_is_inside_a_git_repository() {
    let outer = ochre_testdir::tempdir().unwrap();
    git(outer.path(), &["init", "-q"]);
    let home = outer.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let ochre = bare_ochre(&home).await;
    assert!(ochre.scratch_root().is_none());
    let error = ochre.ensure_scratch_project().await.unwrap_err();
    let text = error.to_string();
    assert!(
        text.starts_with("Threads without a project are off because the Ochre home "),
        "{text}"
    );
    assert!(text.contains("is inside the Git repository"), "{text}");
    assert!(
        text.ends_with("point OCHRE_HOME at a folder outside it. Then restart Ochre."),
        "{text}"
    );
    assert!(ochre.list_projects().is_empty());
    assert!(!home.join("scratch").exists());

    // Moving the repository out of the way makes the next ask succeed: failures are not cached.
    std::fs::rename(outer.path().join(".git"), outer.path().join("moved-git")).unwrap();
    assert!(ochre.scratch_root().is_some());
    assert!(ochre.ensure_scratch_project().await.is_ok());
}

#[tokio::test]
async fn ensure_scratch_project_is_idempotent_and_sets_the_icon_once() {
    let home = ochre_testdir::tempdir().unwrap();
    let ochre = bare_ochre(home.path()).await;
    let root = ochre.scratch_root().expect("outside any repository");
    assert!(root.ends_with("scratch"));
    let id = ochre.ensure_scratch_project().await.unwrap();
    let project = ochre
        .list_projects()
        .into_iter()
        .find(|p| p.id == id)
        .unwrap();
    assert_eq!(project.name, "No project");
    assert_eq!(
        project.icon,
        Some(ProjectIcon::Lucide {
            name: "message-square-dashed".into(),
            color: "gray".into()
        })
    );
    assert!(root.is_dir());
    assert!(ochre.is_scratch_project(&id));

    // The user picks their own icon; asking again changes nothing.
    ochre
        .update_project(
            &id,
            ProjectPatch {
                icon: Some(Some(ProjectIcon::Emoji { emoji: "x".into() })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(ochre.ensure_scratch_project().await.unwrap(), id);
    assert_eq!(ochre.list_projects().len(), 1);
    let again = ochre.list_projects().remove(0);
    assert_eq!(again.icon, Some(ProjectIcon::Emoji { emoji: "x".into() }));
    assert_eq!(ochre.scratch_project().unwrap().id, id);

    let other = ochre_testdir::tempdir().unwrap();
    let plain = ochre
        .create_project("plain", other.path().to_str().unwrap())
        .await
        .unwrap();
    assert!(!ochre.is_scratch_project(&plain));
}

#[tokio::test]
async fn a_scratch_thread_gets_its_own_folder_and_a_worktree_request_becomes_a_root_launch() {
    let home = ochre_testdir::tempdir().unwrap();
    let ochre = bare_ochre(home.path()).await;
    let project = ochre.ensure_scratch_project().await.unwrap();
    let root = ochre.scratch_root().unwrap();

    let (a, _) = ochre
        .launch_thread_in(
            scratch_launch(&project, Some("Fix the Login timeout")),
            Some(ochre_engine::NewWorktree::default()),
        )
        .await
        .unwrap();
    let wa = ochre
        .read_thread(&a)
        .unwrap()
        .summary
        .thread
        .worktree
        .unwrap();
    assert_eq!(wa.branch, "");
    assert_eq!(wa.base_ref, "");
    let folder = PathBuf::from(&wa.path);
    assert_eq!(folder.parent().unwrap(), root);
    let name = folder.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.contains("-fix-the-login-timeout-"), "{name}");
    assert!(folder.is_dir());
    ochre.wait(&a, WAIT).await.unwrap();
    assert!(
        !folder.join(".git").exists(),
        "scratch folders are not repositories"
    );
    assert!(
        ochre
            .diff(&a, None, false)
            .await
            .map(|d| d.is_empty())
            .unwrap_or(true),
        "no checkpoints, no diff"
    );

    // A second thread gets another folder; the facade shortcut finds the same project.
    let (b, _) = ochre
        .launch_scratch_thread(scratch_launch(&ProjectId::new(), None))
        .await
        .unwrap();
    let t = ochre.read_thread(&b).unwrap().summary.thread;
    assert_eq!(t.project_id, project);
    assert_ne!(t.worktree.unwrap().path, wa.path);
    assert_eq!(ochre.list_projects().len(), 1);
}

#[tokio::test]
async fn a_scratch_thread_becomes_a_project_with_every_thread_in_its_folder() {
    use ochre_engine::scheduled_tasks::{Schedule, TaskInput, ThreadMode};
    let home = ochre_testdir::tempdir().unwrap();
    let ochre = bare_ochre(home.path()).await;
    let scratch = ochre.ensure_scratch_project().await.unwrap();
    let (a, _) = ochre
        .launch_thread(scratch_launch(&scratch, Some("Fix the login timeout")))
        .await
        .unwrap();
    ochre.wait(&a, WAIT).await.unwrap();
    let folder = ochre
        .read_thread(&a)
        .unwrap()
        .summary
        .thread
        .worktree
        .unwrap();
    // The project is named for the title, so the generated one has to have landed.
    let title = generated_title(&ochre, &a).await;

    // A second thread in the same folder, archived, and a task that posts in the first.
    let (b, _) = ochre
        .launch_thread(scratch_launch(&scratch, Some("another")))
        .await
        .unwrap();
    ochre.wait(&b, WAIT).await.unwrap();
    ochre
        .dispatch(Command::SetThreadWorktree {
            thread_id: b.clone(),
            worktree: Some(folder.clone()),
        })
        .await
        .unwrap();
    ochre.set_archived(&b, true).await.unwrap();
    let task = ochre
        .upsert_scheduled_task(TaskInput {
            prompt: Some("check things".into()),
            schedule: Some(Schedule::Interval {
                every_ms: 3_600_000,
            }),
            project_id: Some(scratch.clone()),
            thread_id: Some(Some(a.clone())),
            thread_mode: Some(ThreadMode::Continue),
            ..Default::default()
        })
        .unwrap();

    let project = ochre.create_project_from_thread(&a).await.unwrap();
    assert_ne!(project, scratch);
    let made = ochre
        .list_projects()
        .into_iter()
        .find(|p| p.id == project)
        .unwrap();
    assert_eq!(made.name, title);
    assert!(ochre_core::same_path(&made.root, &folder.path));
    for id in [&a, &b] {
        let t = ochre.read_thread(id).unwrap().summary.thread;
        assert_eq!(
            (t.project_id.clone(), t.worktree.clone()),
            (project.clone(), None)
        );
    }
    assert_eq!(ochre.scheduled_task(&task.id).unwrap().project_id, project);
    // The other threads of No project are not touched, and the project stays.
    assert!(ochre.is_scratch_project(&scratch));

    // Running it again changes nothing: the thread is already in its project.
    let projects = ochre.list_projects().len();
    assert_eq!(ochre.create_project_from_thread(&a).await.unwrap(), project);
    assert_eq!(ochre.list_projects().len(), projects);

    // An ordinary project's thread cannot be turned into one.
    let error = ochre
        .create_project_from_thread(&ThreadId::new())
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "Thread not found.");
}

#[tokio::test]
async fn a_scratch_thread_that_is_working_cannot_become_a_project() {
    let home = ochre_testdir::tempdir().unwrap();
    let ochre = bare_ochre(home.path()).await;
    let scratch = ochre.ensure_scratch_project().await.unwrap();
    let (a, _) = ochre
        .launch_thread(scratch_launch(&scratch, Some("hang")))
        .await
        .unwrap();
    for _ in 0..200 {
        if ochre
            .read_thread(&a)
            .unwrap()
            .turns
            .iter()
            .any(|t| t.status == TurnStatus::Running)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let title = ochre.read_thread(&a).unwrap().summary.thread.title;
    let error = ochre.create_project_from_thread(&a).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("\"{title}\" is still working. Finish or stop it first.")
    );
    assert_eq!(ochre.list_projects().len(), 1, "no project was made");
    ochre.interrupt(&a).await.unwrap();

    // A thread of a project that is not No project, or without a folder, is refused too.
    let plain = ochre.new_project("plain").await.unwrap();
    let (p, _) = ochre
        .launch_thread(scratch_launch(&plain, None))
        .await
        .unwrap();
    assert_eq!(
        ochre
            .create_project_from_thread(&p)
            .await
            .unwrap_err()
            .to_string(),
        "Only a No project thread with its own folder can become a project."
    );
}

#[tokio::test]
async fn cleanup_removes_an_empty_deleted_scratch_folder_and_keeps_one_with_files() {
    use ochre_engine::cleanup::CleanupOutcome;
    let home = ochre_testdir::tempdir().unwrap();
    let ochre = bare_ochre(home.path()).await;
    let project = ochre.ensure_scratch_project().await.unwrap();
    let mut rx = ochre.subscribe();
    let mut settings = ochre.settings();
    settings.worktree_cleanup.on_delete = true;
    ochre.update_settings(settings).unwrap();
    async fn next(
        ochre: &Ochre,
        rx: &mut tokio::sync::broadcast::Receiver<ochre_engine::Update>,
    ) -> ochre_engine::cleanup::CleanupReport {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Ok(ochre_engine::Update::Cleanup)) => return ochre.cleanup_report().unwrap(),
                Ok(_) => {}
                Err(_) => panic!("no cleanup report"),
            }
        }
    }
    let folder_of = |thread: &ThreadId| {
        ochre
            .read_thread(thread)
            .unwrap()
            .summary
            .thread
            .worktree
            .unwrap()
            .path
    };
    // The settings change starts a sweep; wait it out.
    next(&ochre, &mut rx).await;

    let (full, _) = ochre
        .launch_thread(scratch_launch(&project, None))
        .await
        .unwrap();
    let full_path = folder_of(&full);
    std::fs::write(Path::new(&full_path).join("notes.txt"), "mine\n").unwrap();
    ochre.delete_thread(&full).await.unwrap();
    let report = next(&ochre, &mut rx).await;
    let entry = report.entries.iter().find(|x| x.path == full_path).unwrap();
    assert_eq!(entry.outcome, CleanupOutcome::Kept);
    assert_eq!(entry.reason, "Has local files (notes.txt)");
    assert!(Path::new(&full_path).is_dir());

    let (empty, _) = ochre
        .launch_thread(scratch_launch(&project, None))
        .await
        .unwrap();
    let empty_path = folder_of(&empty);
    ochre.delete_thread(&empty).await.unwrap();
    let report = next(&ochre, &mut rx).await;
    let entry = report
        .entries
        .iter()
        .find(|x| x.path == empty_path)
        .unwrap();
    assert_eq!(
        (entry.outcome, entry.reason.as_str()),
        (CleanupOutcome::Removed, "Thread was deleted")
    );
    assert!(!Path::new(&empty_path).exists());
}

#[tokio::test]
async fn cleanup_reports_a_scratch_folder_no_thread_uses_and_leaves_a_live_threads_alone() {
    let home = ochre_testdir::tempdir().unwrap();
    let ochre = bare_ochre(home.path()).await;
    let project = ochre.ensure_scratch_project().await.unwrap();
    let (live, _) = ochre
        .launch_thread(scratch_launch(&project, None))
        .await
        .unwrap();
    let live_path = ochre
        .read_thread(&live)
        .unwrap()
        .summary
        .thread
        .worktree
        .unwrap()
        .path;
    let orphan = ochre.scratch_root().unwrap().join("orphan");
    std::fs::create_dir_all(&orphan).unwrap();
    // Folders are reported only once they are an hour old.
    let old = std::time::SystemTime::now() - Duration::from_secs(7200);
    // A folder opens only with backup semantics on Windows, and only to read on Unix.
    let mut options = std::fs::OpenOptions::new();
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(options.write(true), 0x0200_0000);
    #[cfg(unix)]
    options.read(true);
    options.open(&orphan).unwrap().set_modified(old).unwrap();
    let report = ochre.run_cleanup().await;
    let orphan_entry = report
        .entries
        .iter()
        .find(|x| Path::new(&x.path) == orphan)
        .unwrap();
    assert_eq!(orphan_entry.reason, "No thread uses this folder");
    let live_entry = report.entries.iter().find(|x| x.path == live_path).unwrap();
    assert_eq!(live_entry.reason, "No rules apply");
    assert!(orphan.is_dir(), "orphans are reported, never removed");
    assert!(Path::new(&live_path).is_dir());
}

async fn side_chat_env() -> (Env, ThreadId, String) {
    let e = env().await;
    let (parent, _) = e.launch("first").await;
    let first = e.settled(&parent).await;
    (e, parent, first.provider_cursor.unwrap())
}

#[tokio::test]
async fn a_side_chat_branches_beside_its_parent_and_stays_out_of_lists_and_search() {
    let (e, parent, cursor) = side_chat_env().await;
    let parent_session = e
        .ochre
        .read_thread(&parent)
        .unwrap()
        .summary
        .thread
        .provider_session_id
        .unwrap();
    let side = e
        .ochre
        .start_side_chat(&parent, Some("what is it doing?"), None)
        .await
        .unwrap();
    e.ochre.wait(&side, WAIT).await.unwrap();

    // The agent got the framing note and the question; the transcript shows only the question.
    let reply = e.last_text(&side);
    assert!(
        reply.starts_with("echo: You are in a side chat beside the main thread."),
        "{reply}"
    );
    assert!(reply.contains(&format!(
        "Use thread_read on thread {parent} to see the main thread's live state."
    )));
    // Native fork: the conversation branched at the parent's latest turn.
    assert!(
        reply.ends_with(&format!("what is it doing? [resume-at={cursor}]")),
        "{reply}"
    );
    let view = e.ochre.read_thread(&side).unwrap();
    let said: Vec<_> = view
        .items
        .iter()
        .filter_map(|i| match &i.kind {
            ItemKind::UserMessage { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(said, ["what is it doing?"]);
    let thread = &view.summary.thread;
    assert_ne!(
        thread.provider_session_id.as_deref(),
        Some(parent_session.as_str())
    );
    assert_eq!(
        thread.worktree,
        e.ochre
            .read_thread(&parent)
            .unwrap()
            .summary
            .thread
            .worktree
    );
    // The context goes out once.
    e.send(&side, "and now?").await;
    let again = e.last_text(&side);
    assert!(again.starts_with("echo: and now? ["), "{again}");

    // The first message replaced the title.
    assert_eq!(
        e.title_becomes(&side, "Fake Generated Title").await,
        "Fake Generated Title"
    );

    // Hidden from search and the lineage keeps it out of lists.
    let found = e
        .ochre
        .read(|s| ochre_engine::thread_search::search(s, "Fake Generated Title", None, 10, 0));
    assert!(found.iter().all(|m| m.thread_id != side), "{found:?}");
    assert!(!view.summary.thread.is_listed());

    // Only one side chat level, and a parent's rollback ignores an idle one that only talked.
    let nested = e.ochre.start_side_chat(&side, None, None).await;
    assert!(
        nested
            .unwrap_err()
            .to_string()
            .contains("A side chat cannot start another side chat.")
    );
}

#[tokio::test]
async fn deleting_the_parent_deletes_its_side_chats_and_an_unused_one_deletes_on_request() {
    let (e, parent, _) = side_chat_env().await;
    let used = e
        .ochre
        .start_side_chat(&parent, Some("hi"), None)
        .await
        .unwrap();
    e.ochre.wait(&used, WAIT).await.unwrap();
    let empty = e.ochre.start_side_chat(&parent, None, None).await.unwrap();
    assert!(
        !e.ochre.delete_thread_if_unused(&used).await.unwrap(),
        "it has a message"
    );
    assert!(e.ochre.read_thread(&used).is_some());
    assert!(e.ochre.delete_thread_if_unused(&empty).await.unwrap());
    assert!(e.ochre.read_thread(&empty).is_none());
    assert!(
        !e.ochre.delete_thread_if_unused(&empty).await.unwrap(),
        "already gone"
    );

    e.ochre.delete_thread(&parent).await.unwrap();
    assert!(e.ochre.read_thread(&used).is_none());
}

#[tokio::test]
async fn a_side_chat_in_a_worktree_blocks_file_restore_only_once_it_worked_there() {
    let e = env().await;
    let (parent, path) = worktree_thread(&e).await;
    e.send(&parent, "first").await;
    let side = e
        .ochre
        .start_side_chat(&parent, Some("just a question"), None)
        .await
        .unwrap();
    e.ochre.wait(&side, WAIT).await.unwrap();
    assert_eq!(
        e.ochre
            .read_thread(&side)
            .unwrap()
            .summary
            .thread
            .worktree
            .unwrap()
            .path,
        path,
        "it shares the parent's folder"
    );
    assert!(
        e.ochre.restore_isolated(&parent),
        "an idle side chat that only talked"
    );
    e.ochre.send(&side, "write:side.txt").await.unwrap();
    e.ochre.wait(&side, WAIT).await.unwrap();
    let request = e.ochre.pending_requests(Some(&side)).pop().unwrap();
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    e.ochre.wait(&side, WAIT).await.unwrap();
    assert!(
        !e.ochre.restore_isolated(&parent),
        "it ran a tool in the folder"
    );
    // A side chat takes no checkpoints of the folder it shares.
    assert!(
        e.ochre
            .read_thread(&side)
            .unwrap()
            .turns
            .iter()
            .all(|t| t.checkpoint_before.is_none())
    );
}

#[tokio::test]
async fn a_side_chat_of_a_parent_on_its_first_turn_starts_from_the_digest_alone() {
    let e = env().await;
    let (parent, _) = e
        .ochre
        .launch_thread(LaunchThread {
            project_id: e.project.clone(),
            title: String::new(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            prompt: Some("hang".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    until_running(&e, &parent).await;
    let side = e
        .ochre
        .start_side_chat(&parent, Some("status?"), None)
        .await
        .unwrap();
    e.ochre.wait(&side, WAIT).await.unwrap();
    let reply = e.last_text(&side);
    assert!(reply.contains("- User: hang"), "{reply}");
    assert!(
        reply.ends_with("status? [resume-at=none]"),
        "no native fork: {reply}"
    );
    let thread = e.ochre.read_thread(&side).unwrap().summary.thread;
    assert!(thread.side_chat.unwrap().source_turn_id.is_none());
    e.ochre.interrupt(&parent).await.unwrap();
}

/// A capture view that answers like a page: it loads, is as tall as its width says and shoots a
/// PNG, so the facade's whole flow runs without a window.
struct ScriptedPage {
    width: std::sync::Mutex<u32>,
    sent: std::sync::Mutex<Vec<(String, serde_json::Value)>>,
    events: tokio::sync::broadcast::Sender<ochre_engine::automation::CdpEvent>,
}

impl ochre_engine::automation::PageLink for ScriptedPage {
    fn send(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> ochre_engine::automation::BoxFut<'_, Result<serde_json::Value, String>> {
        self.sent
            .lock()
            .unwrap()
            .push((method.to_owned(), params.clone()));
        let answer = match method {
            "Page.getFrameTree" => serde_json::json!({"frameTree": {"frame": {"id": "main"}}}),
            "Emulation.setDeviceMetricsOverride" => {
                *self.width.lock().unwrap() = params["width"].as_u64().unwrap_or(0) as u32;
                serde_json::json!({})
            }
            "Page.navigate" if params["url"] == "about:blank" => {
                serde_json::json!({"loaderId": "blank"})
            }
            "Page.navigate" => {
                let _ = self.events.send(ochre_engine::automation::CdpEvent {
                    method: "Page.lifecycleEvent".into(),
                    params: serde_json::json!({"name": "load", "loaderId": "page"}),
                });
                serde_json::json!({"loaderId": "page"})
            }
            "Runtime.evaluate"
                if params["expression"]
                    .as_str()
                    .is_some_and(|e| e.contains("scrollHeight")) =>
            {
                let width = *self.width.lock().unwrap();
                serde_json::json!({"result": {"type": "number", "value": 2000.0 - f64::from(width)}})
            }
            "Page.captureScreenshot" => serde_json::json!({"data": "UE5H"}),
            _ => serde_json::json!({}),
        };
        Box::pin(async move { Ok(answer) })
    }

    fn events(&self) -> tokio::sync::broadcast::Receiver<ochre_engine::automation::CdpEvent> {
        self.events.subscribe()
    }
}

struct FakeHtmlHost {
    dark: bool,
    page: std::sync::Arc<ScriptedPage>,
}

impl ochre_engine::html_render::HtmlHost for FakeHtmlHost {
    fn capture_link(
        &self,
    ) -> ochre_engine::automation::BoxFut<
        '_,
        Result<std::sync::Arc<dyn ochre_engine::automation::PageLink>, String>,
    > {
        let page = self.page.clone();
        Box::pin(async move { Ok(page as std::sync::Arc<dyn ochre_engine::automation::PageLink>) })
    }
    fn close_capture(&self) -> ochre_engine::automation::BoxFut<'_, ()> {
        Box::pin(async {})
    }
    fn theme(
        &self,
        dark: Option<bool>,
    ) -> ochre_engine::automation::BoxFut<'_, ochre_engine::html_render::theme::Theme> {
        let dark = dark.unwrap_or(self.dark);
        Box::pin(async move { ochre_engine::html_render::theme::default_theme(dark) })
    }
    fn take_proxy_notes(&self) -> Vec<(String, String)> {
        Vec::new()
    }
}

fn page_files(e: &Env) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(e.ochre.attachments_dir())
        .map(|d| {
            d.flatten()
                .map(|f| f.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// T3 #49265: the server reads the image, so the thread must be one that reads without asking.
#[tokio::test]
async fn only_a_full_access_thread_has_local_images_inlined() {
    use ochre_engine::html_render::HtmlSource;
    let e = env().await;
    let (thread, _) = e.launch("hello").await;
    let image = e.repo.join("private.png");
    std::fs::write(&image, b"\x89PNG\r\n\x1a\nnot for the agent").unwrap();
    let image = image.to_string_lossy().replace('\\', "/");
    let html = format!("<!doctype html><img src=\"{image}\">");
    let render = || {
        e.ochre
            .html_render(&thread, HtmlSource::Html(html.clone()), "img", 300)
    };
    for mode in [
        PermissionMode::Supervised,
        PermissionMode::AcceptEdits,
        PermissionMode::Plan,
    ] {
        e.ochre
            .set_thread_settings(&thread, None, Default::default(), mode)
            .await
            .unwrap();
        let refused = render().await.expect_err("refused").message;
        assert!(refused.contains("Only full-access threads"), "{refused}");
        let preview = e
            .ochre
            .html_preview(&thread, HtmlSource::Html(html.clone()), None, None)
            .await
            .err()
            .expect("refused")
            .message;
        assert!(preview.contains("Only full-access threads"), "{preview}");
    }
    assert!(page_files(&e).is_empty());

    e.ochre
        .set_thread_settings(
            &thread,
            None,
            Default::default(),
            PermissionMode::FullAccess,
        )
        .await
        .unwrap();
    let page = render().await.unwrap();
    let file = e.ochre.html_render_file(&page.attachment_id).unwrap();
    assert!(
        std::fs::read_to_string(file)
            .unwrap()
            .contains("data:image/png;base64,")
    );
}

#[tokio::test]
async fn html_render_publishes_a_page_and_the_thread_takes_it_along_when_deleted() {
    use ochre_engine::html_render::HtmlSource;
    let e = env().await;
    let (one, _) = e.launch("hello").await;
    let (two, _) = e.launch("hello").await;
    let html = "<!doctype html><html><head></head><body><p>Hi</p></body></html>";

    // No window: the page is published without measured heights.
    let reference = e
        .ochre
        .html_render(&one, HtmlSource::Html(html.into()), "  Chart  ", 5000)
        .await
        .unwrap();
    assert_eq!(reference.title, "Chart");
    assert_eq!(reference.height, 2000);
    assert!(reference.heights.is_none());
    assert!(reference.attachment_id.ends_with("-html"));
    let file = e
        .ochre
        .html_render_file(&reference.attachment_id)
        .expect("a path");
    let published = std::fs::read_to_string(&file).unwrap();
    assert!(published.contains("<style id=\"ochre-theme\">"));
    assert!(published.contains("<p>Hi</p>"));

    // The tool's result text carries the reference, which the timeline reads back.
    let output = serde_json::json!({ "htmlRender": reference }).to_string();
    let read = ochre_engine::html_render::reference_from_tool_call(
        "mcp__ochre__html_render",
        Some(&output),
    );
    assert_eq!(read.as_ref(), Some(&reference));

    // A page that fails validation leaves no file behind.
    let before = page_files(&e);
    let refused = e
        .ochre
        .html_render(
            &one,
            HtmlSource::Html("<style>a{height:100vh}</style>".into()),
            "vh",
            300,
        )
        .await
        .unwrap_err();
    assert!(refused.invalid_request);
    assert!(
        refused
            .message
            .starts_with("The page uses a viewport height unit (100vh).")
    );
    e.ochre
        .set_thread_settings(&one, None, Default::default(), PermissionMode::FullAccess)
        .await
        .unwrap();
    let missing = e
        .ochre
        .html_render(
            &one,
            HtmlSource::Html("<img src=\"/ochre-no-such/a.png\">".into()),
            "img",
            300,
        )
        .await
        .unwrap_err();
    assert_eq!(
        missing.message,
        "These local images could not be read: /ochre-no-such/a.png. Use absolute paths to existing image files, or remove them."
    );
    assert_eq!(page_files(&e), before);

    // Previewing needs a window.
    let unavailable = e
        .ochre
        .html_preview(&one, HtmlSource::Html(html.into()), None, None)
        .await
        .err()
        .expect("no host");
    assert!(
        unavailable
            .message
            .starts_with("No HTML capture view is available.")
    );

    // Another thread's page stays when this one is deleted.
    let other = e
        .ochre
        .html_render(&two, HtmlSource::Html(html.into()), "Other", 300)
        .await
        .unwrap();
    e.ochre.delete_thread(&one).await.unwrap();
    let mut gone = false;
    for _ in 0..100 {
        if !file.exists() {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(gone, "the deleted thread's page is removed");
    assert!(
        e.ochre
            .html_render_file(&other.attachment_id)
            .unwrap()
            .exists()
    );
}

#[tokio::test]
async fn a_window_measures_the_page_at_each_width_and_previews_it() {
    use ochre_engine::html_render::HtmlSource;
    let e = env().await;
    let (thread, _) = e.launch("hello").await;
    let page = std::sync::Arc::new(ScriptedPage {
        width: Default::default(),
        sent: Default::default(),
        events: tokio::sync::broadcast::channel(64).0,
    });
    e.ochre
        .set_html_host(Some(std::sync::Arc::new(FakeHtmlHost {
            dark: false,
            page: page.clone(),
        })));
    let html = "<!doctype html><p>Hi</p>";
    let reference = e
        .ochre
        .html_render(&thread, HtmlSource::Html(html.into()), "Measured", 600)
        .await
        .unwrap();
    let heights = reference.heights.expect("measured with a window");
    assert_eq!(
        heights.iter().map(|(w, _)| *w).collect::<Vec<_>>(),
        [320, 375, 430, 520, 640, 728, 860, 1000, 1144]
    );
    assert_eq!(heights[0], (320, 80 + 1600));
    // The frame takes the agent's height as a cap while the page measures taller in the column.
    assert_eq!(
        ochre_engine::html_render::frame_height(&reference_with(&heights, 600), 728, None),
        600
    );

    let preview = e
        .ochre
        .html_preview(&thread, HtmlSource::Html(html.into()), Some(100_000), None)
        .await
        .unwrap();
    assert_eq!(preview.width, 1600, "the width is held to 1600");
    assert_eq!(preview.content_height, 400);
    assert_eq!(preview.png, "UE5H");
    // Without an appearance the window's own (light here) is used for the page's media and theme.
    let sent = page.sent.lock().unwrap().clone();
    let media = sent
        .iter()
        .rev()
        .find(|(m, _)| m == "Emulation.setEmulatedMedia")
        .expect("media");
    assert_eq!(media.1["features"][0]["value"], "light");
    let dark = e
        .ochre
        .html_preview(
            &thread,
            HtmlSource::Html(html.into()),
            Some(10),
            Some("dark"),
        )
        .await
        .unwrap();
    assert_eq!(dark.width, 240, "the width is at least 240");
    let sent = page.sent.lock().unwrap().clone();
    let media = sent
        .iter()
        .rev()
        .find(|(m, _)| m == "Emulation.setEmulatedMedia")
        .expect("media");
    assert_eq!(media.1["features"][0]["value"], "dark");
}

#[tokio::test]
async fn a_timeline_snapshot_is_rendered_once_per_width_and_theme_and_goes_with_its_thread() {
    use ochre_engine::html_render::HtmlSource;
    use ochre_engine::html_render::theme::default_theme;
    let e = env().await;
    let (thread, _) = e.launch("hello").await;
    let page = std::sync::Arc::new(ScriptedPage {
        width: Default::default(),
        sent: Default::default(),
        events: tokio::sync::broadcast::channel(64).0,
    });
    e.ochre
        .set_html_host(Some(std::sync::Arc::new(FakeHtmlHost {
            dark: false,
            page: page.clone(),
        })));
    let reference = e
        .ochre
        .html_render(
            &thread,
            HtmlSource::Html("<!doctype html><p>Hi</p>".into()),
            "Snap",
            300,
        )
        .await
        .unwrap();
    let shots = |page: &ScriptedPage| {
        page.sent
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == "Page.captureScreenshot")
            .cloned()
            .collect::<Vec<_>>()
    };
    let dark = default_theme(true);
    let first = e
        .ochre
        .html_snapshot(&reference.attachment_id, 733.0, 1.5, &dark)
        .await
        .unwrap();
    // Rendered at the width rounded down to a step, as tall as the page is there.
    assert_eq!(first.content_height, 2000 - 728);
    assert_eq!(std::fs::read(&first.path).unwrap(), b"PNG");
    let sent = shots(&page);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1["clip"]["width"], 728);
    assert_eq!(sent[0].1["clip"]["height"], 1272);
    assert_eq!(sent[0].1["clip"]["scale"], 1.5);
    // The same width bucket, scale and theme finds the saved picture.
    let again = e
        .ochre
        .html_snapshot(&reference.attachment_id, 735.0, 1.5, &dark)
        .await
        .unwrap();
    assert_eq!(again, first);
    assert_eq!(shots(&page).len(), 1);
    // Another theme renders again and the old theme's picture is removed.
    let light = e
        .ochre
        .html_snapshot(&reference.attachment_id, 733.0, 1.5, &default_theme(false))
        .await
        .unwrap();
    assert_ne!(light.path, first.path);
    assert_eq!(shots(&page).len(), 2);
    assert!(!first.path.exists());
    assert!(light.path.exists());
    // A page that is not there says so.
    let missing = e
        .ochre
        .html_snapshot(
            "nobody-00000000-0000-0000-0000-000000000000-html",
            733.0,
            1.5,
            &dark,
        )
        .await;
    assert!(missing.is_err());
    // Deleting the thread takes the picture along.
    e.ochre.delete_thread(&thread).await.unwrap();
    let mut gone = false;
    for _ in 0..100 {
        if !light.path.exists() {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(gone, "the thread's picture is removed with it");
}

fn reference_with(heights: &[(u32, u32)], height: u32) -> ochre_engine::html_render::Reference {
    ochre_engine::html_render::Reference {
        attachment_id: "a".into(),
        title: "t".into(),
        height,
        heights: Some(heights.to_vec()),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn opening_in_an_editor_stays_inside_the_threads_folder() {
    let e = env().await;
    let (thread, _) = e.launch("hello").await;
    let outside = e
        .ochre
        .open_thread_in_editor(
            &thread,
            Some("../elsewhere.txt"),
            Some("vscode"),
            None,
            false,
        )
        .unwrap_err()
        .to_string();
    assert!(outside.contains("outside the thread's folder"), "{outside}");
    let absolute = std::env::temp_dir().join("elsewhere.txt");
    assert!(
        e.ochre
            .open_thread_in_editor(&thread, absolute.to_str(), Some("vscode"), None, false)
            .is_err()
    );
    let unknown = e
        .ochre
        .open_thread_in_editor(&thread, Some("readme.txt"), Some("nano"), None, false)
        .unwrap_err()
        .to_string();
    assert!(unknown.contains("unknown editor"), "{unknown}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_notifier_sees_completions_and_approvals_and_ignores_child_threads() {
    use ochre_engine::thread_notify::{Need, see};
    let e = env().await;
    let (done, _) = e.launch("hello").await;
    let seen = e.ochre.read(|s| see(s, &done, 1)).unwrap();
    assert!(seen.observation.settled && seen.observation.completed_at.is_some());
    assert_eq!(seen.need, None);
    assert!(!seen.options.archived && !seen.options.quiet && !seen.options.snoozed);
    let (asking, activity) = e.launch("write:new.txt").await;
    assert_eq!(activity, ThreadActivity::WaitingOnRequest);
    let seen = e.ochre.read(|s| see(s, &asking, 1)).unwrap();
    assert_eq!(seen.need, Some(Need::Approval));
    assert!(!seen.observation.settled && seen.observation.request_id.is_some());
    assert!(
        seen.observation
            .attention
            .as_deref()
            .is_some_and(|a| a.starts_with("approval:"))
    );
    assert!(
        e.ochre
            .read(|s| see(s, &ThreadId::from("nope"), 1))
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_summary_carries_what_the_window_used_to_read_from_the_state() {
    use ochre_engine::thread_notify::{Need, see};
    let e = env().await;
    let summary = |id: &ThreadId| e.ochre.thread_summaries(std::slice::from_ref(id)).remove(0);
    // The notifier's view from the summary is the one `see` reads from the state.
    let same = |id: &ThreadId| {
        let now = 1_700_000_000_000;
        let (from_state, from_summary) = (e.ochre.read(|s| see(s, id, now)), summary(id).seen(now));
        assert_eq!(from_state, from_summary);
        from_summary
    };

    let (done, _) = e.launch("hello").await;
    let s = summary(&done);
    assert!(s.has_completed_turn && !s.last_failed && !s.has_user_message);
    let timing = s.timing.unwrap();
    assert!(timing.end.is_some_and(|end| end >= timing.start));
    assert_eq!(s.child_status, None);
    assert!(same(&done).unwrap().observation.settled);

    let (failed, _) = e.launch("fail").await;
    let s = summary(&failed);
    assert!(s.last_failed && !s.has_completed_turn);
    assert_eq!(same(&failed).unwrap().need, Some(Need::Failed));

    let (asking, _) = e.launch("write:new.txt").await;
    assert_eq!(same(&asking).unwrap().need, Some(Need::Approval));

    let (hanging, _) = e
        .ochre
        .launch_thread(LaunchThread {
            project_id: e.project.clone(),
            title: String::new(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::FullAccess,
            prompt: Some("hang".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    until_running(&e, &hanging).await;
    let s = summary(&hanging);
    assert_eq!(s.timing.map(|t| t.end), Some(None));
    assert!(!s.has_completed_turn);
    same(&hanging);
    e.ochre.interrupt(&hanging).await.unwrap();

    // Only side chats say whether the user wrote in them (they are the one place it is asked).
    let side = e
        .ochre
        .start_side_chat(&done, Some("what is it doing?"), None)
        .await
        .unwrap();
    e.ochre.wait(&side, WAIT).await.unwrap();
    assert!(summary(&side).has_user_message);
    assert!(same(&side).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_summary_names_the_turns_and_words_the_window_asked_the_state_for() {
    let e = env().await;
    let summary = |id: &ThreadId| e.ochre.thread_summaries(std::slice::from_ref(id)).remove(0);
    // The functions the window ran over the state, kept here as the oracle.
    let fork_point = |id: &ThreadId| {
        e.ochre.read(|s| {
            s.turns_of(id)
                .filter(|t| !t.status.is_open())
                .last()
                .map(|t| t.id.clone())
        })
    };
    let diff_turn = |id: &ThreadId| {
        e.ochre.read(|s| {
            s.turns_of(id)
                .filter(|t| !t.status.is_open() && ochre_wire::turn_signature(t).is_some())
                .max_by_key(|t| t.created_at)
                .map(|t| (t.id.clone(), ochre_wire::turn_signature(t).unwrap()))
        })
    };
    let completed = |id: &ThreadId| {
        e.ochre
            .read(|s| ochre_core::merge::latest_completed_at(s, id).is_some())
    };

    // A thread with a turn that wrote, then one that did not: two ended turns, one that diffs.
    let (thread, _) = e.launch("write:a.txt=one").await;
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    e.send(&thread, "second message").await;
    e.settled(&thread).await;
    let s = summary(&thread);
    assert_eq!(s.fork_turn, fork_point(&thread));
    assert!(s.fork_turn.is_some() && s.diff_turn.is_some());
    assert_eq!(s.diff_turn.map(|d| (d.id, d.signature)), diff_turn(&thread));
    assert_eq!(s.has_completed_turn, completed(&thread));

    // A thread that failed has a turn to fork from, never one that completed.
    let (failed, _) = e.launch("fail").await;
    let s = summary(&failed);
    assert_eq!(s.fork_turn, fork_point(&failed));
    assert_eq!(s.has_completed_turn, completed(&failed));
    assert_eq!(s.diff_turn.map(|d| (d.id, d.signature)), diff_turn(&failed));

    // A thread still working has none of them yet.
    let (hanging, _) = e
        .ochre
        .launch_thread(LaunchThread {
            project_id: e.project.clone(),
            title: String::new(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::FullAccess,
            prompt: Some("hang".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    until_running(&e, &hanging).await;
    assert_eq!(summary(&hanging).fork_turn, fork_point(&hanging));
    assert_eq!(summary(&hanging).fork_turn, None);
    e.ochre.interrupt(&hanging).await.unwrap();

    // What a provider's subagent last said is carried for it alone.
    let (parent, _) = e.launch("subagent").await;
    let child = e.ochre.read(|s| {
        s.threads
            .values()
            .find(|t| {
                t.provider_subagent
                    .as_ref()
                    .is_some_and(|p| p.parent_thread_id == parent)
            })
            .map(|t| t.id.clone())
            .expect("a child thread")
    });
    let last_said = e.ochre.read(|s| {
        s.items
            .values()
            .filter(|i| i.thread_id == child)
            .filter_map(|i| match &i.kind {
                ItemKind::AssistantText { text } => Some(text.clone()),
                _ => None,
            })
            .next_back()
    });
    assert!(last_said.is_some());
    assert_eq!(summary(&child).last_reply, last_said);
    assert_eq!(summary(&parent).last_reply, None);
}

fn goal_of(e: &Env, thread: &ThreadId) -> Option<ProviderGoal> {
    e.ochre
        .read(|s| s.threads.get(thread).and_then(|t| t.goal.clone()))
}

#[tokio::test(flavor = "multi_thread")]
async fn goals_are_set_checked_completed_and_cleared_from_the_transcript() {
    let e = env().await;
    let (thread, activity) = e.launch("/goal ship it").await;
    assert_eq!(activity, ThreadActivity::Idle);
    // The CLI's confirmation is not a chat message, and the check passed: the goal is done.
    let texts: Vec<String> = e.ochre.read(|s| {
        s.items_of(&thread)
            .filter_map(|i| match &i.kind {
                ItemKind::AssistantText { text } => Some(text.clone()),
                _ => None,
            })
            .collect()
    });
    assert_eq!(texts, ["working on the goal"]);
    let goal = goal_of(&e, &thread).unwrap();
    assert_eq!(
        (goal.objective.as_str(), goal.status),
        ("ship it", GoalStatus::Complete)
    );

    // An unmet check counts and keeps what the check said; the turn ends once it passes.
    e.send(&thread, "/goal all unmet tests pass").await;
    let goal = goal_of(&e, &thread).unwrap();
    assert_eq!(goal.objective, "all unmet tests pass");
    assert_eq!(
        (goal.checks, goal.last_check.as_deref()),
        (1, Some("tests still fail"))
    );
    assert_eq!(goal.status, GoalStatus::Complete);

    // Showing it answers in the chat; clearing removes it.
    e.send(&thread, "/goal").await;
    assert_eq!(goal_of(&e, &thread).unwrap().checks, 1);
    e.send(&thread, "/goal clear").await;
    assert_eq!(goal_of(&e, &thread), None);

    // Claude cannot pause or resume a goal; the message is refused and nothing is sent.
    let turns = e.ochre.read_thread(&thread).unwrap().turns.len();
    let refused = e
        .ochre
        .send(&thread, "/goal pause")
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.contains("cannot be paused or resumed"), "{refused}");
    assert_eq!(e.ochre.read_thread(&thread).unwrap().turns.len(), turns);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_goal_sent_into_running_work_stops_it_first_and_never_steers() {
    let e = env().await;
    let (thread, _) = e
        .ochre
        .launch_thread(LaunchThread {
            project_id: e.project.clone(),
            title: String::new(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            prompt: Some("hang".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    until_running(&e, &thread).await;
    e.ochre
        .steer(&thread, "/goal finish the port")
        .await
        .unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    let turns = e.ochre.read_thread(&thread).unwrap().turns;
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].status, TurnStatus::Interrupted);
    assert_eq!(turns[1].status, TurnStatus::Completed);
    assert_eq!(goal_of(&e, &thread).unwrap().objective, "finish the port");
}

#[tokio::test]
async fn a_theme_collection_is_replaced_as_a_set_and_cannot_take_another_themes_id() {
    use ochre_engine::themes::parse_file;
    let e = env().await;
    let make = |id: &str, name: &str, collection: Option<&str>| {
        let mut file = serde_json::json!({
            "version": 1, "id": id, "name": name, "appearance": "dark",
            "canvas": "#101018", "accent": "#6688ff", "colors": { "canvas": "#101018" },
        });
        if let Some(c) = collection {
            file["collection"] = serde_json::json!({ "id": c, "label": "Night" });
        }
        parse_file(&file).unwrap()
    };
    let coll = "open-vsx:acme.night";
    e.ochre.install_theme(make("mine", "Mine", None)).unwrap();
    e.ochre
        .replace_theme_collection(
            coll,
            vec![
                make("night-a", "Night A", Some(coll)),
                make("night-b", "Night B", Some(coll)),
            ],
        )
        .unwrap();
    assert_eq!(e.ochre.custom_themes().len(), 3);
    e.ochre.use_theme("night-b").unwrap();
    // An update drops the variant that is gone, and the theme in use falls back to the default.
    e.ochre
        .replace_theme_collection(coll, vec![make("night-a", "Night A", Some(coll))])
        .unwrap();
    let ids: Vec<String> = e
        .ochre
        .custom_themes()
        .iter()
        .map(|t| t.id.clone())
        .collect();
    assert_eq!(ids, ["mine", "night-a"]);
    assert_eq!(e.ochre.settings().appearance.dark_theme, "default");
    // The collection may not take the id of a theme outside it.
    let err = e
        .ochre
        .replace_theme_collection(coll, vec![make("mine", "Mine", Some(coll))])
        .unwrap_err();
    assert!(err.contains("already installed"), "{err}");
    assert_eq!(e.ochre.custom_themes().len(), 2);
}

#[tokio::test]
async fn an_agent_hands_its_thread_off_to_a_new_worktree() {
    let e = env().await;
    let (thread, _) = e.launch("hello").await;
    let input = |branch: &str| ochre_engine::worktree_handoff::HandoffInput {
        branch: branch.into(),
        continuation_prompt: Some("carry on".into()),
        ..Default::default()
    };
    let done = e
        .ochre
        .worktree_handoff(&thread, input("feature/handoff"))
        .await
        .unwrap();
    assert_eq!(done["branch"], "feature/handoff");
    assert_eq!(done["continuation"]["status"], "scheduled");
    let path = done["worktree_path"].as_str().unwrap().to_owned();
    // The move waits for the turn to end; here none is running, so it follows at once, and the
    // continuation starts the next turn inside the worktree.
    let deadline = tokio::time::Instant::now() + WAIT;
    let mut rx = e.ochre.subscribe();
    let moved = loop {
        let w = e
            .ochre
            .read_thread(&thread)
            .unwrap()
            .summary
            .thread
            .worktree;
        if w.is_some() || tokio::time::Instant::now() > deadline {
            break w;
        }
        let _ = tokio::time::timeout_at(deadline, rx.recv()).await;
    };
    assert_eq!(moved.map(|w| w.path), Some(path));
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let again = e
        .ochre
        .worktree_handoff(&thread, input("feature/other"))
        .await;
    assert!(again.unwrap_err().starts_with("already_in_worktree"));
    let (other, _) = e.launch("hello").await;
    let taken = e
        .ochre
        .worktree_handoff(&other, input("feature/handoff"))
        .await;
    assert!(taken.unwrap_err().starts_with("invalid_request"));
}

#[tokio::test]
async fn a_pull_request_link_finds_the_newest_thread_that_has_it_linked() {
    let e = env().await;
    let (older, _) = e.launch("one").await;
    let (newer, _) = e.launch("two").await;
    let link = |number| PullRequestLink {
        url: format!("https://github.com/acme/app/pull/{number}"),
        host: "github.com".into(),
        repository: "acme/app".into(),
        number,
        linked_at: 1,
        state: None,
        title: None,
        watch: None,
        ended_watch: None,
    };
    for thread in [&older, &newer] {
        e.ochre
            .dispatch(Command::SetThreadPullRequests {
                thread_id: thread.clone(),
                pull_requests: vec![link(7)],
            })
            .await
            .unwrap();
    }
    assert_eq!(
        e.ochre.thread_linked_to_pull_request("ACME/app", 7),
        Some(newer.clone())
    );
    assert_eq!(e.ochre.thread_linked_to_pull_request("acme/app", 8), None);
    e.ochre
        .dispatch(Command::SetThreadArchived {
            thread_id: newer.clone(),
            archived: true,
        })
        .await
        .unwrap();
    assert_eq!(
        e.ochre.thread_linked_to_pull_request("acme/app", 7),
        Some(older)
    );
}

#[tokio::test]
async fn a_providers_models_follow_its_hidden_favorite_and_custom_settings() {
    use ochre_engine::settings::{CustomModel, ModelPrefs};
    let e = env().await;
    let all = e.ochre.models_unfiltered(ProviderKind::ClaudeCode);
    assert!(all.len() > 2, "Claude lists several models");
    let (first, other) = (
        all.iter()
            .find(|m| !m.default)
            .expect("a model")
            .slug
            .clone(),
        all.last().expect("a model").slug.clone(),
    );
    let mut settings = e.ochre.settings();
    settings
        .favorite_models
        .push(ochre_engine::settings::favorite_model_key(
            ProviderKind::ClaudeCode,
            None,
            &other,
        ));
    settings.model_prefs.insert(
        ProviderKind::ClaudeCode,
        ModelPrefs {
            hidden: vec![first.clone()],
            custom: vec![CustomModel {
                slug: "my-model".into(),
                name: "Mine".into(),
            }],
        },
    );
    e.ochre.update_settings(settings).unwrap();
    let shown = e.ochre.models_for(ProviderKind::ClaudeCode, None);
    assert_eq!(shown[0].slug, other, "favorites come first");
    assert!(
        !shown.iter().any(|m| m.slug == first),
        "hidden models leave the picker"
    );
    assert!(
        shown
            .iter()
            .any(|m| m.slug == "my-model" && m.name == "Mine")
    );
    // Settings still lists what is hidden, and not what was added.
    let unfiltered = e.ochre.models_unfiltered(ProviderKind::ClaudeCode);
    assert!(unfiltered.iter().any(|m| m.slug == first));
    assert!(!unfiltered.iter().any(|m| m.slug == "my-model"));
}

/// A thread whose first turn hangs until interrupted, and is running.
async fn hanging_thread(e: &Env) -> (ThreadId, TurnId) {
    let (thread, turn) = e
        .ochre
        .launch_thread(LaunchThread {
            project_id: e.project.clone(),
            title: "hang".into(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            prompt: Some("hang".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    let turn = turn.expect("a turn");
    for _ in 0..200 {
        if e.ochre
            .read(|s| s.turns[&turn].status == TurnStatus::Running)
        {
            return (thread, turn);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the turn never started");
}

#[tokio::test]
async fn a_gate_script_decides_whether_a_timed_run_starts() {
    use ochre_engine::scheduled_tasks::{Schedule, TaskInput};
    let e = env().await;
    let dir = ochre_testdir::tempdir().unwrap();
    let out = dir.path().join("where it ran.txt");
    let threads = || e.ochre.read(|s| s.threads.len());
    let task = e
        .ochre
        .upsert_scheduled_task(TaskInput {
            prompt: Some("check things".into()),
            schedule: Some(Schedule::Interval {
                every_ms: 3_600_000,
            }),
            project_id: Some(e.project.clone()),
            gate_script: Some(Some("exit 1".into())),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(task.gate_script.as_deref(), Some("exit 1"));
    let before = threads();
    // Any other exit skips the slot without a word and moves on.
    assert_eq!(
        e.ochre.run_scheduled_task_as_due(&task.id).await.unwrap(),
        None
    );
    assert_eq!(threads(), before);
    let skipped = e.ochre.scheduled_task(&task.id).unwrap();
    assert_eq!(
        (skipped.run_count, skipped.last_run_error.clone()),
        (0, None),
        "a skip is not a run and not a failure"
    );
    assert!(skipped.next_run_at.is_some());
    // "Run now" is an explicit request: no gate.
    let now = e.ochre.run_scheduled_task_now(&task.id).await.unwrap();
    assert!(now.is_some());
    // Exit 0 passes, in the folder the run works in, through a line with quotes (it reaches
    // cmd.exe as written).
    let record = if cfg!(windows) {
        format!("\"%ComSpec%\" /c cd > \"{}\"", out.display())
    } else {
        format!("pwd > \"{}\"", out.display())
    };
    e.ochre
        .upsert_scheduled_task(TaskInput {
            id: Some(task.id.clone()),
            gate_script: Some(Some(record)),
            ..Default::default()
        })
        .unwrap();
    let ran = e.ochre.run_scheduled_task_as_due(&task.id).await.unwrap();
    let thread = ran.expect("the gate passed");
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let seen = std::fs::read_to_string(&out).unwrap();
    assert!(
        ochre_core::same_path(seen.trim(), e.repo.to_str().unwrap()),
        "{seen}"
    );
    // A blank command clears the gate.
    let cleared = e
        .ochre
        .upsert_scheduled_task(TaskInput {
            id: Some(task.id.clone()),
            gate_script: Some(Some("  ".into())),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(cleared.gate_script, None);
}

#[tokio::test]
async fn steer_or_start_reaches_an_agent_in_one_long_turn_and_queue_waits() {
    use ochre_engine::scheduled_tasks::{RunStatus, Schedule, SendMode, TaskInput, ThreadMode};
    let e = env().await;
    let (thread, running) = hanging_thread(&e).await;
    let task = |mode: SendMode| TaskInput {
        prompt: Some("any news?".into()),
        schedule: Some(Schedule::Interval {
            every_ms: 3_600_000,
        }),
        project_id: Some(e.project.clone()),
        thread_id: Some(Some(thread.clone())),
        thread_mode: Some(ThreadMode::Continue),
        send_mode: Some(mode),
        ..Default::default()
    };
    let turns = || e.ochre.read(|s| s.turns_of(&thread).count());
    // Queue: a copy waits behind the running turn, and the task says so.
    let queueing = e
        .ochre
        .upsert_scheduled_task(task(SendMode::Queue))
        .unwrap();
    e.ochre
        .run_scheduled_task_as_due(&queueing.id)
        .await
        .unwrap();
    assert_eq!(turns(), 2);
    let waiting = e.ochre.scheduled_task(&queueing.id).unwrap();
    assert!(waiting.last_run_queued && waiting.last_run_in_progress);
    assert_eq!(waiting.last_run_status, RunStatus::Succeeded);
    assert_eq!(waiting.reported_status(), RunStatus::Running);
    // The next tick sends the waiting copy no second one: queue mode leaves it queued.
    e.ochre
        .run_scheduled_task_as_due(&queueing.id)
        .await
        .unwrap();
    assert_eq!(turns(), 2);
    e.ochre
        .cancel_queued(&waiting_turn(&e, &thread))
        .await
        .unwrap();

    // Steer or start: the prompt joins the running turn as it is.
    let steering = e.ochre.upsert_scheduled_task(task(SendMode::Auto)).unwrap();
    assert_eq!(steering.send_mode, SendMode::Auto);
    e.ochre
        .run_scheduled_task_as_due(&steering.id)
        .await
        .unwrap();
    assert_eq!(turns(), 1, "no second turn: the message steered in");
    let joined = e.ochre.scheduled_task(&steering.id).unwrap();
    assert_eq!(joined.pending_turn.as_deref(), Some(running.as_str()));
    assert!(joined.last_run_in_progress && !joined.last_run_queued);
    let steered = e.ochre.read(|s| {
        s.items_of(&thread)
            .filter(|i| matches!(&i.kind, ItemKind::UserMessage { text } if text == "any news?"))
            .count()
    });
    assert!(steered >= 1);
    // The run reads Running until the turn ends, then settles.
    e.ochre.interrupt(&thread).await.unwrap();
    tokio::time::timeout(WAIT, async {
        while e
            .ochre
            .scheduled_task(&steering.id)
            .is_some_and(|t| t.last_run_in_progress)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the run settles when its turn ends");
    // Only a task that continues one thread has a turn to join.
    let fresh = e
        .ochre
        .upsert_scheduled_task(TaskInput {
            thread_mode: Some(ThreadMode::FreshSession),
            ..task(SendMode::Auto)
        })
        .unwrap();
    assert_eq!(fresh.effective_send_mode(), SendMode::Queue);
}

fn waiting_turn(e: &Env, thread: &ThreadId) -> TurnId {
    e.ochre.read(|s| {
        s.turns_of(thread)
            .find(|t| t.waiting)
            .map(|t| t.id.clone())
            .expect("a queued turn")
    })
}

#[tokio::test]
async fn a_scheduled_check_that_says_nothing_settles_its_thread_and_a_reply_does_not() {
    use ochre_engine::scheduled_tasks::{Schedule, TaskInput};
    let e = env().await;
    let make = |prompt: &str| TaskInput {
        prompt: Some(prompt.into()),
        schedule: Some(Schedule::Interval {
            every_ms: 3_600_000,
        }),
        project_id: Some(e.project.clone()),
        ..Default::default()
    };
    let settled = |thread: &ThreadId| {
        e.ochre.read(|s| {
            s.threads
                .get(thread)
                .is_some_and(|t| t.shelf.settled_at.is_some())
        })
    };
    let quiet = e.ochre.upsert_scheduled_task(make("quiet")).unwrap();
    let quiet_thread = e
        .ochre
        .run_scheduled_task_now(&quiet.id)
        .await
        .unwrap()
        .unwrap();
    e.ochre.wait(&quiet_thread, WAIT).await.unwrap();
    tokio::time::timeout(WAIT, async {
        while !settled(&quiet_thread) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a run with no reply settles its thread");
    // Nobody is told a quiet run finished.
    let notice = e
        .ochre
        .read(|s| ochre_engine::thread_notify::see(s, &quiet_thread, 0));
    assert!(notice.is_some_and(|n| n.options.quiet));

    // A command it left running may still have something to report.
    let working = e.ochre.upsert_scheduled_task(make("quiet-task")).unwrap();
    let thread = e
        .ochre
        .run_scheduled_task_now(&working.id)
        .await
        .unwrap()
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!settled(&thread), "its background work keeps the thread");

    let talkative = e
        .ochre
        .upsert_scheduled_task(make("say something"))
        .unwrap();
    let thread = e
        .ochre
        .run_scheduled_task_now(&talkative.id)
        .await
        .unwrap()
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!settled(&thread), "a reply keeps the thread where it is");
}

/// A release channel that says 99.0.0 is the latest, and how often it was asked.
fn latest_release() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{Read, Write};
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = asked.clone();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/latest", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut stream = stream;
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let body = "99.0.0\n";
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, asked)
}

#[tokio::test]
async fn a_provider_that_is_turned_off_is_neither_checked_nor_updated() {
    const DAY: u64 = 86_400_000;
    let (url, asked) = latest_release();
    let e = env().await;
    let version_file = e._dirs.0.path().join("claude-version.txt");
    let mut settings = e.ochre.settings();
    settings.auto_update_providers = true;
    let mut claude = settings.provider(ProviderKind::ClaudeCode);
    claude.enabled = false;
    claude.env.extend([
        ("OCHRE_CLAUDE_INSTALL".to_owned(), "native".to_owned()),
        ("OCHRE_CLAUDE_LATEST_URL".to_owned(), url),
        (
            "OCHRE_FAKE_CLAUDE_VERSION_FILE".to_owned(),
            version_file.display().to_string(),
        ),
    ]);
    settings
        .providers
        .insert(ProviderKind::ClaudeCode, claude.clone());
    e.ochre.update_settings(settings.clone()).unwrap();
    let check = |e: &Env| {
        let ochre = e.ochre.clone();
        async move { ochre.provider_update(ProviderKind::ClaudeCode, true).await }
    };
    assert_eq!(check(&e).await, Ok(None));
    e.ochre.provider_auto_update_sweep(0).await;
    e.ochre.provider_auto_update_sweep(DAY).await;
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(!version_file.exists(), "not updated");
    // Turned on again, it is.
    claude.enabled = true;
    settings.providers.insert(ProviderKind::ClaudeCode, claude);
    e.ochre.update_settings(settings).unwrap();
    assert!(check(&e).await.unwrap().is_some());
}

#[tokio::test]
async fn a_new_provider_release_is_installed_a_day_later_when_no_agent_works() {
    let (url, _) = latest_release();
    let e = env().await;
    let version_file = e._dirs.0.path().join("claude-version.txt");
    let mut settings = e.ochre.settings();
    let mut claude = settings.provider(ProviderKind::ClaudeCode);
    claude.env.extend([
        ("OCHRE_CLAUDE_INSTALL".to_owned(), "native".to_owned()),
        ("OCHRE_CLAUDE_LATEST_URL".to_owned(), url),
        (
            "OCHRE_FAKE_CLAUDE_VERSION_FILE".to_owned(),
            version_file.display().to_string(),
        ),
    ]);
    settings.providers.insert(ProviderKind::ClaudeCode, claude);
    e.ochre.update_settings(settings.clone()).unwrap();
    let version = || async {
        e.ochre
            .provider_status(ProviderKind::ClaudeCode, true)
            .await
            .version
    };
    const DAY: u64 = 86_400_000;
    // Off by default: nothing is installed, however long it waits.
    e.ochre.provider_auto_update_sweep(0).await;
    e.ochre.provider_auto_update_sweep(3 * DAY).await;
    assert_eq!(
        version().await.as_deref(),
        Some("2.9.0 (Claude Code, fake)")
    );

    settings.auto_update_providers = true;
    e.ochre.update_settings(settings.clone()).unwrap();
    // The release is seen and its day starts; an hour short of it, nothing happens.
    let start = 10 * DAY;
    e.ochre.provider_auto_update_sweep(start).await;
    e.ochre.provider_auto_update_sweep(start + DAY - 1).await;
    assert_eq!(
        version().await.as_deref(),
        Some("2.9.0 (Claude Code, fake)")
    );
    // An agent working holds it back even after the day.
    let (thread, _) = hanging_thread(&e).await;
    e.ochre.provider_auto_update_sweep(start + DAY).await;
    assert_eq!(
        version().await.as_deref(),
        Some("2.9.0 (Claude Code, fake)")
    );
    e.ochre.interrupt(&thread).await.unwrap();
    // Ochre was closed and opened again since it saw the release.
    let again = Ochre::open(Config {
        home: e._dirs.0.path().to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: None,
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    again.provider_auto_update_sweep(start + DAY).await;
    assert_eq!(
        version().await.as_deref(),
        Some("99.0.0 (Claude Code, fake)")
    );
}

/// The fake's writes ask first: allows them and waits for the turn to end.
async fn allow_and_wait(ochre: &Ochre, thread: &ThreadId) {
    while ochre.wait(thread, WAIT).await.unwrap() == ThreadActivity::WaitingOnRequest {
        let request = ochre.pending_requests(Some(thread)).pop().unwrap();
        ochre
            .respond(&request.id, RequestDecision::Allow)
            .await
            .unwrap();
    }
}

fn groups_on(ochre: &Ochre) {
    let mut settings = ochre.settings();
    settings.thread_groups_enabled = true;
    ochre.update_settings(settings).unwrap();
}

fn group_of(ochre: &Ochre, thread: &ThreadId) -> Option<ThreadGroup> {
    ochre.read(|s| s.threads[thread].group.clone())
}

#[tokio::test]
async fn thread_groups_follow_their_switch_and_reach_new_threads_and_forks() {
    let e = env().await;
    let group = ThreadGroup::new("Billing");
    let launch = || async {
        e.ochre
            .launch_thread_grouped(
                ThreadId::new(),
                scratch_launch(&e.project, None),
                None,
                Some(group.clone()),
            )
            .await
            .unwrap()
            .0
    };
    // Off: a new thread starts without the group, and one that is there cannot join.
    let off = launch().await;
    assert_eq!(group_of(&e.ochre, &off), None);
    let refused = e
        .ochre
        .set_thread_group(&off, Some(group.clone()), None)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("Thread groups is off"));
    let (source, _) = e.launch("hello").await;
    let turn = e.last_turn(&source).id;
    let fork = e.ochre.fork_thread(&source, &turn, "").await.unwrap();
    assert_eq!(group_of(&e.ochre, &fork), None);

    groups_on(&e.ochre);
    let on = launch().await;
    assert_eq!(group_of(&e.ochre, &on), Some(group.clone()));
    e.ochre
        .set_thread_group(&source, Some(group.clone()), Some(None))
        .await
        .unwrap();
    let fork = e.ochre.fork_thread(&source, &turn, "").await.unwrap();
    assert_eq!(group_of(&e.ochre, &fork), Some(group.clone()));
    e.ochre.join_spawned_thread(&source, &off).await;
    assert_eq!(group_of(&e.ochre, &off), Some(group.clone()));
    e.ochre.edit_thread_group(&group.id, None).await.unwrap();
    assert_eq!(group_of(&e.ochre, &on), None);
}

#[tokio::test]
async fn a_thread_moves_to_another_project_and_keeps_its_conversation_and_old_diffs() {
    use ochre_engine::scheduled_tasks::{Schedule, TaskInput, ThreadMode};
    use ochre_wire::threads::WorkspaceTarget;
    let e = env().await;
    let (thread, _) = e.launch("hello").await;
    e.ochre.send(&thread, "write:first.txt").await.unwrap();
    allow_and_wait(&e.ochre, &thread).await;
    let turn = e.last_turn(&thread).id;
    checkpointed(&e, &thread, &turn).await;
    let before = e.ochre.diff(&thread, Some(&turn), false).await.unwrap();
    assert_eq!(before.len(), 1);
    let task = e
        .ochre
        .upsert_scheduled_task(TaskInput {
            prompt: Some("check".into()),
            schedule: Some(Schedule::Interval {
                every_ms: 3_600_000,
            }),
            project_id: Some(e.project.clone()),
            thread_id: Some(Some(thread.clone())),
            thread_mode: Some(ThreadMode::Continue),
            ..Default::default()
        })
        .unwrap();

    let other = e.ochre.new_project("other").await.unwrap();
    let root = e.ochre.read(|s| s.projects[&other].root.clone());
    let moved = e
        .ochre
        .move_thread_workspace(
            &thread,
            WorkspaceTarget::Project {
                project_id: other.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!((moved.project_id, &moved.cwd), (other.clone(), &root));
    assert_eq!(e.ochre.scheduled_task(&task.id).unwrap().project_id, other);
    // The turn's own changes are still read in the folder it ran in.
    assert_eq!(
        e.ochre.diff(&thread, Some(&turn), false).await.unwrap(),
        before
    );
    assert!(e.ochre.diff(&thread, None, false).await.unwrap().is_empty());
    e.ochre.send(&thread, "write:second.txt").await.unwrap();
    allow_and_wait(&e.ochre, &thread).await;
    assert!(Path::new(&root).join("second.txt").exists());
    assert!(!e.repo.join("second.txt").exists());

    // A folder of its own, then no project at all.
    let folder = ochre_testdir::tempdir().unwrap();
    let to = |path: &str| WorkspaceTarget::Directory { path: path.into() };
    let error = e
        .ochre
        .move_thread_workspace(&thread, to("relative"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Enter an absolute path"));
    let gone = folder.path().join("nope");
    let error = e
        .ochre
        .move_thread_workspace(&thread, to(gone.to_str().unwrap()))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("directory is unavailable"));
    let moved = e
        .ochre
        .move_thread_workspace(&thread, to(folder.path().to_str().unwrap()))
        .await
        .unwrap();
    assert_eq!(moved.project_id, other);
    let restore = e.ochre.rollback(&thread, &turn, true).await.unwrap_err();
    assert!(restore.to_string().contains("isolated worktree"));
    let moved = e
        .ochre
        .move_thread_workspace(&thread, WorkspaceTarget::Scratch)
        .await
        .unwrap();
    assert!(e.ochre.is_scratch_project(&moved.project_id));
    assert!(Path::new(&moved.cwd).is_dir());
    let again = e
        .ochre
        .move_thread_workspace(&thread, WorkspaceTarget::Scratch)
        .await
        .unwrap();
    assert_eq!(again, moved, "it keeps the folder it has");
}

/// The snapshot after a turn lands just after the turn ends.
async fn checkpointed(e: &Env, thread: &ThreadId, turn: &TurnId) {
    let mut rx = e.ochre.subscribe();
    let deadline = tokio::time::Instant::now() + WAIT;
    while e.ochre.read(|s| s.turns[turn].checkpoint_after.is_none()) {
        assert!(tokio::time::Instant::now() < deadline, "{thread}");
        let _ = tokio::time::timeout_at(deadline, rx.recv()).await;
    }
}

#[tokio::test]
async fn a_missing_project_folder_pauses_the_thread_until_it_gets_another() {
    use ochre_wire::threads::WorkspaceTarget;
    let home = ochre_testdir::tempdir().unwrap();
    let ochre = bare_ochre(home.path()).await;
    let dirs = ochre_testdir::tempdir().unwrap();
    let (old, new) = (dirs.path().join("old"), dirs.path().join("new"));
    std::fs::create_dir(&old).unwrap();
    let project = ochre
        .create_project("", old.to_str().unwrap())
        .await
        .unwrap();
    let (thread, _) = ochre
        .launch_thread(scratch_launch(&project, None))
        .await
        .unwrap();
    let missing = || {
        ochre
            .read_thread(&thread)
            .unwrap()
            .summary
            .workspace_missing
    };
    assert!(!ochre.check_thread_workspace(&thread).await.unwrap().missing);
    let to = |path: &Path| WorkspaceTarget::ProjectDirectory {
        path: path.to_string_lossy().into_owned(),
    };
    std::fs::create_dir(&new).unwrap();
    let error = ochre
        .move_thread_workspace(&thread, to(&new))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("directory is available"));

    std::fs::remove_dir(&old).unwrap();
    let turn = ochre.send(&thread, "write:found.txt").await.unwrap();
    ochre.wait(&thread, WAIT).await.unwrap();
    let found = missing().expect("the turn failed for its folder");
    assert_eq!(found.turn_id, turn);
    let check = ochre.check_thread_workspace(&thread).await.unwrap();
    assert!(check.missing && check.change_project && check.can_move && check.can_leave_project);
    assert!(ochre_core::same_path(&check.path, &found.path));

    let nowhere = dirs.path().join("nowhere");
    let error = ochre
        .move_thread_workspace(&thread, to(&nowhere))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Workspace root does not exist"));
    ochre
        .move_thread_workspace(&thread, to(&new))
        .await
        .unwrap();
    assert!(missing().is_none());
    // Resuming sends the message the agent never saw, in the new folder.
    ochre.resume_queue(&thread).await.unwrap();
    allow_and_wait(&ochre, &thread).await;
    let view = ochre.read_thread(&thread).unwrap();
    assert_eq!(view.turns.len(), 1);
    assert_eq!(view.turns[0].status, TurnStatus::Completed);
    assert!(new.join("found.txt").exists());
}

#[tokio::test]
async fn a_restored_folder_lets_the_thread_go_on_and_a_lost_worktree_can_be_replaced() {
    use ochre_wire::threads::WorkspaceTarget;
    let e = env().await;
    let (thread, _) = e.launch("hello").await;
    // A folder Ochre did not make: it cannot put it back by itself.
    let dirs = ochre_testdir::tempdir().unwrap();
    let own = dirs.path().join("own");
    std::fs::create_dir(&own).unwrap();
    let target = WorkspaceTarget::Directory {
        path: own.to_string_lossy().into_owned(),
    };
    e.ochre
        .move_thread_workspace(&thread, target.clone())
        .await
        .unwrap();
    std::fs::remove_dir(&own).unwrap();
    e.send(&thread, "write:x.txt").await;
    let check = e.ochre.check_thread_workspace(&thread).await.unwrap();
    assert!(check.missing && !check.change_project);
    let failed = e.last_turn(&thread);
    assert!(
        matches!(&failed.status, TurnStatus::Failed { message } if message.starts_with("This thread's workspace folder no longer exists"))
    );

    std::fs::create_dir(&own).unwrap();
    assert!(
        !e.ochre
            .check_thread_workspace(&thread)
            .await
            .unwrap()
            .missing
    );
    e.ochre.resume_queue(&thread).await.unwrap();
    allow_and_wait(&e.ochre, &thread).await;
    assert!(own.join("x.txt").exists());

    // "Move thread" back to its own project leaves the folder and the worktree reference.
    let moved = e
        .ochre
        .move_thread_workspace(
            &thread,
            WorkspaceTarget::Project {
                project_id: e.project.clone(),
            },
        )
        .await
        .unwrap();
    assert!(ochre_core::same_path(
        &moved.cwd,
        &e.ochre.read(|s| s.projects[&e.project].root.clone())
    ));
    assert!(own.is_dir());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_a_tool_answers_with_is_stored_and_one_it_read_is_not() {
    use base64::Engine as _;
    let e = env().await;
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend([7; 40]);
    let block = serde_json::json!([{ "type": "image", "source": {
        "type": "base64", "media_type": "image/png",
        "data": base64::engine::general_purpose::STANDARD.encode(&png) } }]);
    let calls = serde_json::json!([
        { "name": "mcp__web__shot", "input": {}, "output": block },
        { "name": "Read", "input": { "file_path": "a.png" }, "output": block },
    ]);
    let list = e.repo.join("calls.json");
    std::fs::write(&list, calls.to_string()).unwrap();
    let (thread, activity) = e.launch(&format!("replay-tools:{}", list.display())).await;
    assert_eq!(activity, ThreadActivity::Idle);
    let detail = e.ochre.read_thread(&thread).unwrap();
    let outputs: Vec<String> = detail
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::ToolCall { output, .. } => output.clone(),
            _ => None,
        })
        .collect();
    let (text, files) = ochre_wire::media::split_tool_images(&outputs[0]);
    assert_eq!((text, files.len()), ("", 1));
    let stored = std::fs::read(e.ochre.attachments_dir().join(files[0])).unwrap();
    assert_eq!(stored, png);
    assert_eq!(outputs[1], "", "the file itself is shown");
}
