//! The Codex adapter end to end: the real facade, store and worker against `ochre-fake-codex`,
//! which speaks `codex app-server`'s JSON-RPC (see the fake's header for its scripted prompts).
//! Nothing here has run against a real Codex; TESTING-LATER.md lists what to try with one.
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
    scratch: ochre_testdir::TempDir,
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

async fn env_with(extra: &[(&str, &str)]) -> Env {
    let home = ochre_testdir::tempdir().unwrap();
    let repo_dir = ochre_testdir::tempdir().unwrap();
    let scratch = ochre_testdir::tempdir().unwrap();
    let repo = repo_dir.path().to_path_buf();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("readme.txt"), "hi\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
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
    let mut p = settings.provider(ProviderKind::Codex);
    p.enabled = true;
    p.binary = Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-codex")));
    p.env.insert(
        "OCHRE_FAKE_CODEX_LOG".into(),
        scratch.path().join("log.jsonl").display().to_string(),
    );
    p.env.insert(
        "OCHRE_FAKE_CODEX_STATE".into(),
        scratch.path().join("state.json").display().to_string(),
    );
    for (k, v) in extra {
        p.env.insert((*k).into(), (*v).into());
    }
    settings.providers.insert(ProviderKind::Codex, p);
    ochre.update_settings(settings).unwrap();
    let project = ochre
        .create_project("", repo.to_str().unwrap())
        .await
        .unwrap();
    Env {
        ochre,
        project,
        repo,
        scratch,
        _dirs: (home, repo_dir),
    }
}

async fn env() -> Env {
    env_with(&[]).await
}

impl Env {
    fn request(&self, mode: PermissionMode, prompt: &str) -> LaunchThread {
        LaunchThread {
            project_id: self.project.clone(),
            title: String::new(),
            provider: ProviderKind::Codex,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: mode,
            prompt: Some(prompt.into()),
            delegated_from: None,
        }
    }

    async fn launch(&self, prompt: &str) -> (ThreadId, ThreadActivity) {
        self.launch_in(PermissionMode::Supervised, prompt).await
    }

    async fn launch_in(&self, mode: PermissionMode, prompt: &str) -> (ThreadId, ThreadActivity) {
        let (thread, _) = self
            .ochre
            .launch_thread(self.request(mode, prompt))
            .await
            .unwrap();
        let activity = self.ochre.wait(&thread, WAIT).await.unwrap();
        (thread, activity)
    }

    async fn send(&self, thread: &ThreadId, prompt: &str) -> ThreadActivity {
        self.ochre.send(thread, prompt).await.unwrap();
        self.ochre.wait(thread, WAIT).await.unwrap()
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
        self.texts(thread).pop().unwrap_or_default()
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

    fn tools(&self, thread: &ThreadId) -> Vec<(String, serde_json::Value, Option<String>, bool)> {
        self.ochre.read(|s| {
            s.items_of(thread)
                .filter_map(|i| match &i.kind {
                    ItemKind::ToolCall {
                        name,
                        input,
                        output,
                        is_error,
                        ..
                    } => Some((name.clone(), input.clone(), output.clone(), *is_error)),
                    _ => None,
                })
                .collect()
        })
    }

    fn goal(&self, thread: &ThreadId) -> Option<ProviderGoal> {
        self.ochre.read(|s| s.threads[thread].goal.clone())
    }

    /// The requests the fake logged (what Ochre sent), as `(method, params)`.
    fn sent(&self) -> Vec<(String, serde_json::Value)> {
        std::fs::read_to_string(self.scratch.path().join("log.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter_map(|v| Some((v["method"].as_str()?.to_owned(), v["params"].clone())))
            .collect()
    }

    async fn until_running(&self, thread: &ThreadId) {
        let mut rx = self.ochre.subscribe();
        while self.last_turn(thread).status != TurnStatus::Running {
            tokio::time::timeout(WAIT, rx.recv())
                .await
                .unwrap()
                .unwrap();
        }
        // The fake has the turn once its prompt is logged.
        for _ in 0..200 {
            if self.sent().iter().any(|(m, _)| m == "turn/start") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn until(&self, what: &str, mut done: impl FnMut(&Env) -> bool) {
        for _ in 0..2_400 {
            if done(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("timed out waiting for {what}");
    }
}

#[tokio::test]
async fn a_turn_streams_records_the_thread_and_carries_the_threads_settings() {
    let e = env().await;
    let (thread, activity) = e
        .ochre
        .launch_thread(LaunchThread {
            model: Some("gpt-fake-mini".into()),
            model_options: [
                ("reasoningEffort".to_owned(), "high".to_owned()),
                ("serviceTier".to_owned(), "fast".to_owned()),
            ]
            .into(),
            ..e.request(PermissionMode::Supervised, "hi")
        })
        .await
        .unwrap();
    let _ = activity;
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    assert_eq!(
        e.last_text(&thread),
        "echo: hi [model=gpt-fake-mini effort=high tier=fast mode=default approval=untrusted sandbox=readOnly]"
    );
    let view = e.ochre.read_thread(&thread).unwrap();
    assert_eq!(
        view.summary.thread.provider_session_id.as_deref(),
        Some("thr-1")
    );
    assert_eq!(view.turns[0].status, TurnStatus::Completed);
    assert_eq!(view.turns[0].provider_cursor.as_deref(), Some("turn-1"));
    let context = view.summary.thread.context.unwrap();
    assert_eq!((context.used, context.window), (1000, Some(400_000)));
    // The handshake opens the way T3's client does.
    let sent = e.sent();
    let init = &sent.iter().find(|(m, _)| m == "initialize").unwrap().1;
    assert_eq!(init["capabilities"]["experimentalApi"], true);
    assert_eq!(init["clientInfo"]["name"], "Ochre");
    let start = &sent.iter().find(|(m, _)| m == "thread/start").unwrap().1;
    assert_eq!(start["config"]["tools.update_plan.enabled"], true);
    assert_eq!(start["config"]["model_reasoning_effort"], "high");
    assert_eq!(
        start["config"][format!(
            "shell_environment_policy.set.{}",
            ochre_engine::port_scanner::AGENT_THREAD_ENV
        )],
        thread.as_str()
    );
    // The same session takes the next turn, and the other permission modes map to T3's policies.
    assert_eq!(e.send(&thread, "again").await, ThreadActivity::Idle);
    assert!(e.last_text(&thread).starts_with("echo: again"));
    assert_eq!(
        e.sent().iter().filter(|(m, _)| m == "thread/start").count(),
        1
    );
    let (plan, _) = e.launch_in(PermissionMode::Plan, "p").await;
    assert!(
        e.last_text(&plan)
            .contains("mode=plan approval=untrusted sandbox=readOnly")
    );
    let (edits, _) = e.launch_in(PermissionMode::AcceptEdits, "p").await;
    assert!(
        e.last_text(&edits)
            .contains("approval=on-request sandbox=workspaceWrite")
    );
    let (full, _) = e.launch_in(PermissionMode::FullAccess, "p").await;
    assert!(
        e.last_text(&full)
            .contains("approval=granular sandbox=dangerFullAccess")
    );
}

#[tokio::test]
async fn the_model_picker_lists_the_app_servers_models_and_their_options() {
    let e = env().await;
    let _ = e.ochre.models(ProviderKind::Codex);
    let mut models = vec![];
    for _ in 0..200 {
        models = e.ochre.models(ProviderKind::Codex);
        if !models.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        models
            .iter()
            .map(|m| (m.slug.as_str(), m.default))
            .collect::<Vec<_>>(),
        [("gpt-fake", true), ("gpt-fake-mini", false)]
    );
    assert_eq!(models[0].name, "GPT Fake");
    let options: Vec<_> = models[0]
        .options
        .iter()
        .map(|o| (o.id.as_str(), o.role.as_deref()))
        .collect();
    assert_eq!(
        options,
        [
            ("reasoningEffort", Some("reasoning")),
            ("serviceTier", None)
        ]
    );
    assert_eq!(
        models[1].options.len(),
        1,
        "the mini model has no service tier"
    );
}

#[tokio::test]
async fn a_command_allowed_for_the_session_is_answered_acceptforsession() {
    let e = env().await;
    let (thread, _) = e.launch("cmd:cargo test").await;
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    e.ochre
        .respond(&request.id, RequestDecision::AllowSession)
        .await
        .unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    assert_eq!(
        e.tools(&thread)[0].2.as_deref(),
        Some("ran for the session\n")
    );
}

#[tokio::test]
async fn a_command_asks_first_and_runs_on_approval_or_is_declined() {
    let e = env().await;
    let (thread, activity) = e.launch("cmd:cargo test").await;
    assert_eq!(activity, ThreadActivity::WaitingOnRequest);
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    let RequestKind::ToolApproval {
        tool_name, input, ..
    } = &request.kind
    else {
        panic!("{:?}", request.kind);
    };
    assert_eq!(tool_name, "Bash");
    assert_eq!(input["command"], "cargo test");
    assert!(input["prompt"].as_str().unwrap().starts_with("cargo test"));
    // The command's row is there while it waits, without output.
    assert_eq!(e.tools(&thread)[0].2, None);
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    let tools = e.tools(&thread);
    assert_eq!(tools.len(), 1);
    assert_eq!(
        (tools[0].0.as_str(), tools[0].2.as_deref(), tools[0].3),
        ("Bash", Some("ran\n"), false)
    );
    assert_eq!(e.last_text(&thread), "done");

    e.ochre.send(&thread, "cmd:rm -rf x").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    e.ochre
        .respond(&request.id, RequestDecision::Deny { message: None })
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let declined = e.tools(&thread).pop().unwrap();
    assert_eq!(
        (declined.2.as_deref(), declined.3),
        (Some("Declined."), true)
    );
    assert_eq!(e.last_text(&thread), "the command was declined");
}

#[tokio::test]
async fn full_access_runs_commands_without_asking() {
    let e = env().await;
    let (thread, activity) = e.launch_in(PermissionMode::FullAccess, "cmd:ls").await;
    assert_eq!(activity, ThreadActivity::Idle);
    assert!(e.ochre.pending_requests(Some(&thread)).is_empty());
    assert_eq!(e.tools(&thread)[0].2.as_deref(), Some("ran\n"));
}

#[tokio::test]
async fn a_file_change_waits_for_approval_and_lands_in_the_workspace_and_the_turn_diff() {
    let e = env().await;
    let (thread, activity) = e.launch("write:new.txt=hello\\n").await;
    assert_eq!(activity, ThreadActivity::WaitingOnRequest);
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    let RequestKind::ToolApproval {
        tool_name, input, ..
    } = &request.kind
    else {
        panic!("{:?}", request.kind);
    };
    assert_eq!(
        (tool_name.as_str(), input["file_path"].as_str()),
        ("Edit", Some("new.txt"))
    );
    assert!(!e.repo.join("new.txt").exists());
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    assert_eq!(
        std::fs::read_to_string(e.repo.join("new.txt")).unwrap(),
        "hello\n"
    );
    let tools = e.tools(&thread);
    assert_eq!(
        (tools[0].0.as_str(), tools[0].2.as_deref()),
        ("Edit", Some("add new.txt"))
    );
    // The turn's snapshots capture what Codex changed, as for any provider.
    let turn = loop {
        let turn = e.last_turn(&thread);
        if turn.checkpoint_after.is_some() {
            break turn;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    let files = e.ochre.diff(&thread, Some(&turn.id), false).await.unwrap();
    assert_eq!(
        files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        ["new.txt"]
    );
}

#[tokio::test]
async fn permission_requests_are_granted_for_the_turn_or_refused() {
    let e = env().await;
    let (thread, _) = e.launch("perm").await;
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    let RequestKind::ToolApproval {
        tool_name, input, ..
    } = &request.kind
    else {
        panic!("{:?}", request.kind);
    };
    assert_eq!(tool_name, "Permissions");
    assert!(
        input["permissions"]
            .as_str()
            .unwrap()
            .contains("write C:\\data\\out")
    );
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert_eq!(e.last_text(&thread), "permissions granted scope=turn");
    e.ochre.send(&thread, "perm").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    e.ochre
        .respond(&request.id, RequestDecision::Deny { message: None })
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert_eq!(e.last_text(&thread), "permissions refused scope=turn");
}

#[tokio::test]
async fn questions_are_answered_by_their_text() {
    let e = env().await;
    let (thread, activity) = e.launch("ask").await;
    assert_eq!(activity, ThreadActivity::WaitingOnRequest);
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    let RequestKind::Questions { questions } = &request.kind else {
        panic!("{:?}", request.kind);
    };
    assert_eq!(
        questions
            .iter()
            .map(|q| (q.header.as_str(), q.question.as_str(), q.options.len()))
            .collect::<Vec<_>>(),
        [("Color", "Which color?", 2), ("Name", "What name?", 0)]
    );
    let answers = [
        ("Which color?".to_owned(), "Blue".to_owned()),
        ("What name?".to_owned(), "Ada".to_owned()),
    ]
    .into_iter()
    .collect();
    e.ochre
        .respond(&request.id, RequestDecision::Answer { answers })
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert_eq!(e.last_text(&thread), "color=Blue name=Ada");
}

#[tokio::test]
async fn an_mcp_elicitation_is_an_approval_and_full_access_answers_it_itself() {
    let e = env().await;
    let (thread, _) = e.launch("elicit").await;
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    let RequestKind::ToolApproval {
        tool_name, input, ..
    } = &request.kind
    else {
        panic!("{:?}", request.kind);
    };
    assert_eq!(tool_name, "mcp:docs");
    assert_eq!(
        input["message"],
        "Allow the docs server to read your notes?"
    );
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert_eq!(e.last_text(&thread), "elicitation accept");
    e.ochre.send(&thread, "elicit").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    e.ochre
        .respond(&request.id, RequestDecision::Deny { message: None })
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert_eq!(e.last_text(&thread), "elicitation decline");
    let (full, activity) = e.launch_in(PermissionMode::FullAccess, "elicit").await;
    assert_eq!(activity, ThreadActivity::Idle);
    assert_eq!(e.last_text(&full), "elicitation accept");
}

#[tokio::test]
async fn reasoning_plans_web_searches_and_failures_become_timeline_rows() {
    let e = env().await;
    let (thread, _) = e.launch("reason").await;
    let reasoning = e.ochre.read(|s| {
        s.items_of(&thread)
            .filter_map(|i| match &i.kind {
                ItemKind::Reasoning { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(reasoning, ["Checking the files"]);
    e.send(&thread, "plan").await;
    let (plan_tools, proposed) = e.ochre.read(|s| {
        (
            s.items_of(&thread)
                .filter(
                    |i| matches!(&i.kind, ItemKind::ToolCall { name, .. } if name == "update_plan"),
                )
                .count(),
            s.items_of(&thread)
                .filter_map(|i| match &i.kind {
                    ItemKind::ProposedPlan { markdown } => Some(markdown.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
        )
    });
    assert_eq!(plan_tools, 1);
    assert_eq!(proposed, ["1. Read\n2. Write\n"]);
    e.send(&thread, "search").await;
    let search = e.tools(&thread).pop().unwrap();
    assert_eq!(
        (
            search.0.as_str(),
            search.1["query"].as_str(),
            search.2.as_deref()
        ),
        ("WebSearch", Some("rust news"), Some("rust news"))
    );
    e.send(&thread, "fail").await;
    assert_eq!(
        e.last_turn(&thread).status,
        TurnStatus::Failed {
            message: "the model failed".into()
        }
    );
    // The session goes on after a failed turn.
    e.send(&thread, "after").await;
    assert!(e.last_text(&thread).starts_with("echo: after"));
}

#[tokio::test]
async fn interrupt_stops_a_running_turn_and_steer_joins_it() {
    let e = env().await;
    let (thread, _) = e
        .ochre
        .launch_thread(e.request(PermissionMode::Supervised, "hang"))
        .await
        .unwrap();
    e.until_running(&thread).await;
    e.ochre.interrupt(&thread).await.unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    assert_eq!(e.last_turn(&thread).status, TurnStatus::Interrupted);
    e.until("the interrupt", |e| {
        e.sent().iter().any(|(m, _)| m == "turn/interrupt")
    })
    .await;
    let sent = e.sent();
    let interrupt = &sent.iter().find(|(m, _)| m == "turn/interrupt").unwrap().1;
    assert_eq!(interrupt["turnId"], "turn-1");

    e.ochre.send(&thread, "hang").await.unwrap();
    e.until("the second hang", |e| {
        e.sent().iter().filter(|(m, _)| m == "turn/start").count() == 2
    })
    .await;
    e.ochre.steer(&thread, "go left").await.unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    assert_eq!(e.last_text(&thread), "steered: go left");
    let sent = e.sent();
    let steer = &sent.iter().find(|(m, _)| m == "turn/steer").unwrap().1;
    assert_eq!(steer["expectedTurnId"], "turn-2");
}

#[tokio::test]
async fn a_usage_limit_stops_the_turn_with_its_reset_and_live_windows_reach_the_usage_page() {
    let e = env().await;
    let (thread, _) = e.launch("limit").await;
    let turn = e.last_turn(&thread);
    assert_eq!(
        turn.status,
        TurnStatus::Failed {
            message: "Codex usage limit reached. Send the message again once the limit resets."
                .into()
        }
    );
    let limit = e
        .ochre
        .read(|s| s.threads[&thread].usage_limit.clone())
        .unwrap();
    assert_eq!(limit.label, "Codex");
    assert!(limit.reset_at.is_some());
    // The rate-limit notifications fill the Codex windows of the Usage page.
    let windows = |e: &Env| {
        let limits = e.ochre.usage_limits();
        let codex = limits
            .get(&ochre_engine::usage::Provider::Codex)
            .unwrap()
            .clone();
        (
            codex.plan,
            codex
                .windows
                .iter()
                .map(|w| (w.label.clone(), w.used_percent as i64))
                .collect::<Vec<_>>(),
        )
    };
    let (plan, now) = windows(&e);
    assert_eq!(plan.as_deref(), Some("plus"));
    assert_eq!(
        now,
        [("Session".to_owned(), 100), ("Weekly".to_owned(), 40)]
    );
    e.send(&thread, "hi").await;
    e.until("the new windows", |e| windows(e).1[0].1 == 15)
        .await;
}

#[tokio::test]
async fn goals_are_set_shown_paused_resumed_and_cleared_through_the_app_server() {
    let e = env().await;
    let (thread, _) = e.launch("hello").await;
    assert_eq!(e.send(&thread, "/goal").await, ThreadActivity::Idle);
    assert_eq!(e.last_text(&thread), "No goal is set.");
    // Setting a goal clears, sets paused, starts a turn and activates the goal; the fake then
    // starts the goal's next turn itself, which completes it, inside the same Ochre turn.
    e.ochre
        .send(&thread, "/goal ship the release")
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert!(
        e.last_text(&thread)
            .starts_with("goal turn: ship the release")
    );
    let goal = e.goal(&thread).unwrap();
    assert_eq!(
        (goal.objective.as_str(), goal.status),
        ("ship the release", GoalStatus::Complete)
    );
    assert_eq!(
        (goal.tokens_used, goal.token_budget, goal.time_used_seconds),
        (Some(61_500), Some(200_000), Some(125))
    );
    let sent = e.sent();
    let sets: Vec<_> = sent
        .iter()
        .filter(|(m, _)| m == "thread/goal/set")
        .map(|(_, p)| p.clone())
        .collect();
    assert_eq!(sets[0]["status"], "paused");
    assert_eq!(sets[0]["objective"], "ship the release");
    assert_eq!(sets.last().unwrap()["status"], "active");
    let turn_start = sent.iter().rev().find(|(m, _)| m == "turn/start").unwrap();
    assert!(
        turn_start.1["input"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Do not call create_goal")
    );

    e.send(&thread, "/goal").await;
    assert_eq!(e.last_text(&thread), "Goal complete: ship the release");
    e.send(&thread, "/goal pause").await;
    assert_eq!(e.goal(&thread).unwrap().status, GoalStatus::Paused);
    e.send(&thread, "/goal clear").await;
    assert!(e.goal(&thread).is_none());
    e.send(&thread, "/goal clear").await;
    assert_eq!(e.last_text(&thread), "No goal is set.");
    // An objective over T3's limit is refused before anything changes.
    let long = format!("/goal {}", "x".repeat(4_001));
    e.ochre.send(&thread, &long).await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let TurnStatus::Failed { message } = e.last_turn(&thread).status else {
        panic!("{:?}", e.last_turn(&thread).status);
    };
    assert!(
        message.starts_with("The goal objective is 4001 characters; Codex supports at most 4000.")
    );
}

/// Today's Codex copies a goal only for a client that asks; one that always did changes nothing.
#[tokio::test]
async fn a_side_chat_and_a_fork_leave_the_goal_to_their_source() {
    let e = env_with(&[("OCHRE_FAKE_CODEX_FORK_GOAL", "1")]).await;
    let (parent, _) = e.launch("/goal ship the release").await;
    e.send(&parent, "/goal pause").await;
    e.send(&parent, "hello").await;
    let goal = e.goal(&parent);
    assert!(goal.is_some());
    let side = e.ochre.start_side_chat(&parent, None, None).await.unwrap();
    let turn = e.last_turn(&parent).id;
    let fork = e.ochre.fork_thread(&parent, &turn, "").await.unwrap();
    for thread in [side, fork] {
        assert!(e.ochre.read(|s| s.threads[&thread].provider_fork));
        let from = e.sent().len();
        e.send(&thread, "a question").await;
        assert!(e.last_text(&thread).starts_with("echo: "));
        assert_eq!(e.goal(&thread), None);
        let sent: Vec<String> = e.sent()[from..].iter().map(|(m, _)| m.clone()).collect();
        let at = |method: &str| sent.iter().position(|m| m == method).unwrap();
        assert!(at("thread/fork") < at("thread/goal/clear"));
        assert!(at("thread/goal/clear") < at("turn/start"));
    }
    assert_eq!(e.goal(&parent), goal);
    // The side chat's own goal is its own.
    let side = e.ochre.start_side_chat(&parent, None, None).await.unwrap();
    assert!(e.ochre.read(|s| s.threads[&side].provider_fork));
    e.send(&side, "/goal answer it").await;
    assert_eq!(e.goal(&side).unwrap().objective, "answer it");
    assert_eq!(e.goal(&parent), goal);
}

#[tokio::test]
async fn a_codex_without_goals_still_forks() {
    let e = env_with(&[("OCHRE_FAKE_CODEX_NO_GOALS", "1")]).await;
    let (parent, _) = e.launch("hello").await;
    let side = e.ochre.start_side_chat(&parent, None, None).await.unwrap();
    assert!(e.ochre.read(|s| s.threads[&side].provider_fork));
    e.send(&side, "a question").await;
    assert!(e.last_text(&side).contains("a question"));
}

#[tokio::test]
async fn a_rolled_back_thread_resumes_at_the_kept_turn_and_a_fork_starts_there() {
    let e = env().await;
    let (thread, _) = e.launch("one").await;
    e.send(&thread, "two").await;
    e.send(&thread, "three").await;
    let turns = e.ochre.read_thread(&thread).unwrap().turns;
    assert_eq!(
        turns
            .iter()
            .map(|t| t.provider_cursor.clone().unwrap())
            .collect::<Vec<_>>(),
        ["turn-1", "turn-2", "turn-3"]
    );
    e.ochre
        .rollback(&thread, &turns[1].id, false)
        .await
        .unwrap();
    assert_eq!(e.ochre.read_thread(&thread).unwrap().turns.len(), 1);
    e.send(&thread, "after").await;
    assert!(e.last_text(&thread).starts_with("echo: after"));
    let sent = e.sent();
    let resume = &sent.iter().find(|(m, _)| m == "thread/resume").unwrap().1;
    assert_eq!(resume["threadId"], "thr-1");
    // Turns two and three went: the oldest of them is where the thread was reverted to.
    let revert = &sent.iter().find(|(m, _)| m == "thread/revert").unwrap().1;
    assert_eq!(revert["beforeTurnId"], "turn-2");

    // A fork carries the turns up to the one it starts at.
    let first = e.ochre.read_thread(&thread).unwrap().turns[0].id.clone();
    let fork = e.ochre.fork_thread(&thread, &first, "Fork").await.unwrap();
    e.send(&fork, "forked").await;
    let sent = e.sent();
    let fork_request = &sent.iter().find(|(m, _)| m == "thread/fork").unwrap().1;
    assert_eq!(fork_request["threadId"], "thr-1");
    assert_eq!(fork_request["lastTurnId"], "turn-1");
    assert!(e.last_text(&fork).starts_with("echo: forked"));
}

#[tokio::test]
async fn a_thread_that_cannot_be_resumed_starts_fresh_with_a_new_session_row() {
    let e = env().await;
    let (thread, _) = e.launch("one").await;
    e.send(&thread, "two").await;
    let two = e.ochre.read_thread(&thread).unwrap().turns[1].id.clone();
    // The saved thread goes missing: the next process cannot resume it.
    let mut settings = e.ochre.settings();
    let mut p = settings.provider(ProviderKind::Codex);
    p.env
        .insert("OCHRE_FAKE_CODEX_NO_RESUME".into(), "1".into());
    settings.providers.insert(ProviderKind::Codex, p);
    e.ochre.update_settings(settings).unwrap();
    e.ochre.rollback(&thread, &two, false).await.unwrap();
    e.ochre.send(&thread, "again").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let TurnStatus::Failed { message } = e.last_turn(&thread).status else {
        panic!("{:?}", e.last_turn(&thread).status);
    };
    assert!(
        message.starts_with(
            "Codex could not resume this conversation (no rollout found for thread id)."
        ),
        "{message}"
    );
    // The next message starts a new thread, and the conversation so far goes with it.
    let mut settings = e.ochre.settings();
    let mut p = settings.provider(ProviderKind::Codex);
    p.env.remove("OCHRE_FAKE_CODEX_NO_RESUME");
    settings.providers.insert(ProviderKind::Codex, p);
    e.ochre.update_settings(settings).unwrap();
    e.send(&thread, "once more").await;
    assert!(
        e.last_text(&thread).contains("once more"),
        "{}",
        e.last_text(&thread)
    );
    assert_eq!(
        e.ochre
            .read_thread(&thread)
            .unwrap()
            .summary
            .thread
            .provider_session_id
            .as_deref(),
        Some("thr-2")
    );
}

#[tokio::test]
async fn compact_runs_as_a_compaction_row() {
    let e = env().await;
    let (thread, _) = e.launch("hi").await;
    assert_eq!(e.send(&thread, "/compact").await, ThreadActivity::Idle);
    let rows = e.ochre.read(|s| {
        s.items_of(&thread)
            .filter_map(|i| match &i.kind {
                ItemKind::Compaction {
                    before,
                    after,
                    running,
                    ..
                } => Some((*before, *after, *running)),
                _ => None,
            })
            .collect::<Vec<_>>()
    });
    // Running first, then done with the size after it (the next token count).
    assert_eq!(
        rows.last().unwrap(),
        &(Some(1000), Some(1200), false),
        "{rows:?}"
    );
    assert!(e.sent().iter().any(|(m, _)| m == "thread/compact/start"));
}

#[tokio::test]
async fn the_sign_in_check_reads_the_apps_account_and_names_codex_home() {
    let signed_out = env_with(&[("OCHRE_FAKE_CODEX_AUTH", "out")]).await;
    let status = signed_out
        .ochre
        .provider_status(ProviderKind::Codex, true)
        .await;
    assert!(status.installed && status.needs_sign_in, "{status:?}");
    assert_eq!(
        status.message.as_deref(),
        Some("Codex CLI is not authenticated. Run `codex login` and try again.")
    );
    assert_eq!(status.version.as_deref(), Some("codex-cli 0.0.0-fake"));
    let mut settings = signed_out.ochre.settings();
    let mut p = settings.provider(ProviderKind::Codex);
    p.env.insert("CODEX_HOME".into(), "C:\\codex-work".into());
    settings.providers.insert(ProviderKind::Codex, p);
    signed_out.ochre.update_settings(settings).unwrap();
    let status = signed_out
        .ochre
        .provider_status(ProviderKind::Codex, true)
        .await;
    assert_eq!(
        status.message.as_deref(),
        Some(
            "Codex CLI is not authenticated. Run `codex login` with CODEX_HOME set to \"C:\\\\codex-work\" and try again."
        )
    );
    let signed_in = env().await;
    let status = signed_in
        .ochre
        .provider_status(ProviderKind::Codex, true)
        .await;
    assert!(status.installed && !status.needs_sign_in, "{status:?}");
}

fn app_scenario(dir: &Path) -> PathBuf {
    let file = dir.join("apps.json");
    std::fs::write(
        &file,
        serde_json::json!({ "servers": [{
            "name": "docs",
            "tools": [
                { "name": "card", "output": "A card", "_meta": { "ui": { "resourceUri": "ui://docs/card" } } },
                { "name": "refresh", "_meta": { "ui": { "visibility": ["model"] } } },
                { "name": "poll", "_meta": { "ui": { "visibility": ["model", "app"] } },
                  "annotations": { "readOnlyHint": true } },
            ],
            "resources": { "ui://docs/card": { "uri": "ui://docs/card", "mimeType": "text/html;profile=mcp-app", "text": "<p>card</p>" } },
            "calls": { "poll": { "content": [{ "type": "text", "text": "polled" }], "structuredContent": { "n": 1 } } },
        }] })
        .to_string(),
    )
    .unwrap();
    file
}

#[tokio::test]
async fn an_mcp_tool_with_an_app_gets_its_document_and_the_app_can_call_its_server() {
    let dir = ochre_testdir::tempdir().unwrap();
    let scenario = app_scenario(dir.path());
    let e = env_with(&[("OCHRE_FAKE_CODEX_MCP_APPS", scenario.to_str().unwrap())]).await;
    let (thread, _) = e.launch("mcp:docs/card").await;
    let item = e.ochre.read(|s| {
        s.items_of(&thread)
            .find(|i| matches!(&i.kind, ItemKind::ToolCall { name, .. } if name == "docs.card"))
            .map(|i| i.id.clone())
    });
    let item = item.unwrap();
    // The document is read after the call finishes; the item is then replaced with its app.
    e.until("the app", |e| e.ochre.mcp_app_call(&item).is_some())
        .await;
    let app = e.ochre.mcp_app_call(&item).unwrap();
    assert_eq!(
        (
            app.reference.server.as_str(),
            app.reference.resource_uri.as_str()
        ),
        ("docs", "ui://docs/card")
    );
    let file = e.ochre.mcp_app_file(&app.reference.attachment_id).unwrap();
    assert!(
        std::fs::read_to_string(file)
            .unwrap()
            .ends_with("<p>card</p>")
    );
    // The app asks about and calls tools of its own server through the session.
    let hidden = e
        .ochre
        .mcp_app_tool_info(&thread, &item, "refresh")
        .await
        .unwrap();
    assert!(!hidden.callable);
    let poll = e
        .ochre
        .mcp_app_tool_info(&thread, &item, "poll")
        .await
        .unwrap();
    assert!(poll.callable && poll.read_only);
    let result = e
        .ochre
        .mcp_app_call_tool(&thread, &item, "poll", &serde_json::Map::new())
        .await
        .unwrap();
    assert_eq!(result["structuredContent"], serde_json::json!({ "n": 1 }));
    assert!(matches!(
        e.ochre
            .mcp_app_call_tool(&thread, &item, "refresh", &serde_json::Map::new())
            .await,
        Err(ochre_engine::mcp_app::McpAppError::ToolNotCallable)
    ));
    let read = e
        .ochre
        .mcp_app_read_resource(&thread, &item, "ui://docs/card")
        .await
        .unwrap();
    assert_eq!(read["contents"][0]["text"], "<p>card</p>");
}

#[tokio::test]
async fn the_users_reasoning_summary_setting_replaces_auto() {
    let e = env_with(&[("OCHRE_FAKE_CODEX_SUMMARY", "concise")]).await;
    let (thread, _) = e.launch("hi").await;
    assert!(
        e.last_text(&thread).contains("summary=concise"),
        "{:?}",
        e.texts(&thread)
    );
    let e = env().await;
    let (thread, _) = e.launch("hi").await;
    assert!(!e.last_text(&thread).contains("summary="));
}

#[tokio::test]
async fn an_image_generation_item_is_a_tool_row_with_the_saved_path() {
    let e = env().await;
    let (thread, _) = e.launch("imagegen").await;
    let row = e
        .tools(&thread)
        .into_iter()
        .find(|t| t.0 == "image_gen.imagegen")
        .unwrap();
    assert_eq!(row.1["prompt"], "a red fox");
    assert!(
        row.2.as_deref().unwrap().ends_with("generated.png"),
        "{row:?}"
    );
    assert!(!row.3);
    assert!(e.repo.join("generated.png").exists());
}

#[tokio::test]
async fn a_spawned_subagent_thread_becomes_a_provider_subagent_with_its_work() {
    let e = env().await;
    let (thread, _) = e.launch("spawn").await;
    assert_eq!(e.last_text(&thread), "spawned");
    let row = e
        .tools(&thread)
        .into_iter()
        .find(|t| t.0 == "spawn_agent")
        .unwrap();
    assert_eq!(row.1["description"], "Check the docs");
    let child = e
        .ochre
        .read(|s| {
            s.threads
                .values()
                .find(|t| {
                    t.provider_subagent
                        .as_ref()
                        .is_some_and(|p| p.parent_thread_id == thread)
                })
                .map(|t| t.id.clone())
        })
        .expect("a child thread");
    e.until("the subagent to finish", |e| {
        e.ochre.read(|s| s.open_turn(&child).is_none())
            && e.last_turn(&child).status == TurnStatus::Completed
    })
    .await;
    assert_eq!(e.last_text(&child), "the docs are fine");
    let work = e.tools(&child);
    assert_eq!(work[0].0, "Bash");
    assert_eq!(work[0].2.as_deref(), Some("docs\n"));
}

#[tokio::test]
async fn a_turn_codex_starts_on_its_own_becomes_a_turn_of_the_thread() {
    let e = env().await;
    let (thread, _) = e.launch("wake").await;
    e.until("the wake turn", |e| {
        e.ochre.read(|s| s.turns_of(&thread).count() == 2)
            && e.last_turn(&thread).status == TurnStatus::Completed
    })
    .await;
    assert_eq!(e.last_text(&thread), "the subagent finished");
    // The message the user sends next still goes through.
    assert_eq!(e.send(&thread, "after").await, ThreadActivity::Idle);
    assert!(e.last_text(&thread).starts_with("echo: after"));
}

#[tokio::test]
async fn a_running_commands_output_streams_before_the_row_has_it() {
    let e = env().await;
    let mut rx = e.ochre.subscribe();
    let (thread, _) = e.launch("slow").await;
    let mut seen = String::new();
    while let Ok(update) = rx.try_recv() {
        if let ochre_engine::Update::OutputDelta { text, .. } = update {
            seen.push_str(&text);
        }
    }
    assert_eq!(seen, "compiling\nlinking\n");
    assert_eq!(
        e.tools(&thread)[0].2.as_deref(),
        Some("compiling\nlinking\n")
    );
}

#[tokio::test]
async fn text_generation_runs_codex_exec_with_a_strict_schema() {
    let dir = ochre_testdir::tempdir().unwrap();
    let log = dir.path().join("log.txt");
    // SAFETY-free: the fake reads its log path from the process environment it is given.
    let env = vec![("OCHRE_FAKE_CODEX_LOG".to_owned(), log.display().to_string())];
    let schema = serde_json::json!({
        "type": "object",
        "properties": { "title": { "type": "string" }, "hint": { "type": "string" } },
        "required": ["title"],
    });
    let reply = ochre_engine::textgen::generate_codex(
        Path::new(env!("CARGO_BIN_EXE_ochre-fake-codex")),
        &env,
        dir.path(),
        "name it",
        &schema,
        "gpt-fake-mini",
        Duration::from_secs(30),
    )
    .await
    .unwrap();
    // The fake answers each property of the schema it was given; both were there, and `hint`
    // (optional) was kept as a nullable property.
    assert_eq!(reply["title"], "fake title");
    assert_eq!(reply["hint"], "fake hint");
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(logged.contains("prompt name it"), "{logged}");
    assert!(logged.contains("--model gpt-fake-mini"), "{logged}");
}

/// How often Codex was sent `text`, as a turn or a steer that it read.
fn asked(e: &Env, text: &str) -> usize {
    e.sent()
        .iter()
        .filter(|(m, p)| m == "turn/start" && p["input"].to_string().contains(text))
        .count()
}

/// T3 95b847df7: Codex says it took a steer, and proves it read it by recording it.
const PROVES_STEERS: &[(&str, &str)] = &[("OCHRE_FAKE_CODEX_VERSION", "0.170.0")];

#[tokio::test]
async fn a_steer_codex_never_read_is_its_next_turn() {
    let e = env_with(PROVES_STEERS).await;
    let (thread, _) = e
        .ochre
        .launch_thread(e.request(PermissionMode::Supervised, "deaf"))
        .await
        .unwrap();
    e.until_running(&thread).await;
    e.ochre.steer(&thread, "and the tests").await.unwrap();
    e.until("the steer is answered", |e| {
        e.last_text(&thread).starts_with("echo: and the tests")
    })
    .await;
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert_eq!(asked(&e, "and the tests"), 1);
    let view = e.ochre.read_thread(&thread).unwrap();
    assert_eq!(view.turns.len(), 2);
    let shown = view
        .items
        .iter()
        .filter(|i| matches!(&i.kind, ItemKind::UserMessage { text } if text == "and the tests"))
        .count();
    assert_eq!(shown, 1, "it moves to the turn that answers it");

    // One it read stays where it was.
    let (thread, _) = e
        .ochre
        .launch_thread(e.request(PermissionMode::Supervised, "hang"))
        .await
        .unwrap();
    e.until("the turn runs", |e| asked(e, "hang") == 1).await;
    e.ochre.steer(&thread, "read me").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    e.send(&thread, "next").await;
    assert_eq!(asked(&e, "read me"), 0);
}

#[tokio::test]
async fn a_restart_carries_the_steer_codex_never_read_and_a_stop_drops_it() {
    use ochre_engine::thread_run::SendMode;
    let e = env_with(PROVES_STEERS).await;
    let (thread, _) = e
        .ochre
        .launch_thread(e.request(PermissionMode::Supervised, "deaf-hang"))
        .await
        .unwrap();
    e.until_running(&thread).await;
    e.ochre.steer(&thread, "first this").await.unwrap();
    e.until("Codex has the steer", |e| {
        e.sent().iter().any(|(m, _)| m == "turn/steer")
    })
    .await;
    e.ochre
        .send_in_mode(&thread, "now that", SendMode::Restart, false, None)
        .await
        .unwrap();
    e.until("both are answered", |e| {
        let texts = e.texts(&thread);
        ["echo: first this", "echo: now that"]
            .iter()
            .all(|want| texts.iter().any(|t| t.starts_with(want)))
    })
    .await;
    assert_eq!((asked(&e, "first this"), asked(&e, "now that")), (1, 1));

    let (thread, _) = e
        .ochre
        .launch_thread(e.request(PermissionMode::Supervised, "deaf-hang"))
        .await
        .unwrap();
    e.until("the turn runs", |e| asked(e, "deaf-hang") == 2)
        .await;
    e.ochre.steer(&thread, "never mind").await.unwrap();
    e.until("Codex has the steer", |e| {
        e.sent().iter().filter(|(m, _)| m == "turn/steer").count() == 2
    })
    .await;
    e.ochre.interrupt(&thread).await.unwrap();
    e.send(&thread, "after the stop").await;
    assert!(e.last_text(&thread).starts_with("echo: after the stop"));
    assert_eq!(asked(&e, "never mind"), 0);
}

/// T3's fallback: without a Claude Code that can write, Codex does, on its small model.
#[tokio::test]
async fn codex_writes_the_titles_when_claude_code_cannot() {
    for signed_out in [true, false] {
        let e = env().await;
        let mut settings = e.ochre.settings();
        let mut claude = settings.provider(ProviderKind::ClaudeCode);
        if signed_out {
            claude
                .env
                .insert("OCHRE_FAKE_CLAUDE_AUTH".into(), "out".into());
        } else {
            claude.binary = Some("ochre-no-such-claude".into());
        }
        settings.providers.insert(ProviderKind::ClaudeCode, claude);
        e.ochre.update_settings(settings).unwrap();
        let (thread, _) = e.launch("hello").await;
        let title = || e.ochre.read(|s| s.threads[&thread].title.clone());
        let deadline = std::time::Instant::now() + WAIT;
        while title() != "fake title" {
            assert!(
                std::time::Instant::now() < deadline,
                "signed out: {signed_out}, titled {}",
                title()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let log = std::fs::read_to_string(e.scratch.path().join("log.jsonl")).unwrap();
        assert!(log.contains("gpt-6-luna"), "{log}");
    }
}

/// What leads a Codex conversation is the same for every process of a thread, so OpenAI's prompt
/// cache holds across them.
#[tokio::test]
async fn two_processes_of_a_thread_open_it_the_same() {
    let e = env().await;
    e.ochre.set_mcp_port(4321);
    let (thread, _) = e.launch("hello").await;
    for text in ["again", "and again"] {
        e.ochre.disconnect_session(&thread).await.unwrap();
        e.ochre.rename_thread(&thread, text).await.unwrap();
        e.send(&thread, text).await;
    }
    let opened: Vec<serde_json::Value> = e
        .sent()
        .into_iter()
        .filter(|(method, _)| method == "thread/resume")
        .map(|(_, mut params)| {
            let text = params.to_string();
            // Only the token is the session's own.
            if let Some(at) = text.find("Bearer ") {
                let token = text[at..].split('"').next().unwrap().to_owned();
                params = serde_json::from_str(&text.replace(&token, "Bearer x")).unwrap();
            }
            params
        })
        .collect();
    assert_eq!(opened.len(), 2);
    assert_eq!(opened[0].to_string(), opened[1].to_string());
    let told: Vec<String> = e
        .sent()
        .into_iter()
        .filter(|(method, _)| method == "turn/start")
        .map(|(_, params)| params["additionalContext"].to_string())
        .collect();
    assert_eq!(told.len(), 3);
    assert!(told.iter().all(|t| t == &told[0] && t.contains("## Ochre")));
}

impl Env {
    /// The threads of Codex's own subagents directly under `thread`, oldest first.
    fn subagents(&self, thread: &ThreadId) -> Vec<Thread> {
        let mut found: Vec<Thread> = self.ochre.read(|s| {
            s.threads
                .values()
                .filter(|t| {
                    t.provider_subagent
                        .as_ref()
                        .is_some_and(|p| &p.parent_thread_id == thread)
                })
                .cloned()
                .collect()
        });
        found.sort_by(|a, b| a.id.cmp(&b.id));
        found
    }

    /// A second engine over the same data, as after a restart.
    async fn reopen(self) -> Env {
        let ochre = Ochre::open(Config {
            home: self._dirs.0.path().to_path_buf(),
            claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
            opencode_binary: None,
            gh_binary: None,
            glab_binary: None,
            mcp_port: 0,
        })
        .await
        .unwrap();
        Env { ochre, ..self }
    }

    async fn request_of(&self, thread: &ThreadId) -> Request {
        self.until("a request", |e| {
            !e.ochre.pending_requests(Some(thread)).is_empty()
        })
        .await;
        self.ochre.pending_requests(Some(thread)).pop().unwrap()
    }

    fn sends(&self, method: &str) -> usize {
        self.sent().iter().filter(|(m, _)| m == method).count()
    }
}

#[tokio::test]
async fn a_subagents_approval_shows_on_the_thread_that_started_it() {
    let e = env().await;
    let (thread, activity) = e.launch("subagent:cmd:touch x").await;
    assert_eq!(activity, ThreadActivity::WaitingOnRequest);
    let request = e.request_of(&thread).await;
    let RequestKind::ToolApproval {
        tool_name, input, ..
    } = &request.kind
    else {
        panic!("{:?}", request.kind);
    };
    assert_eq!(tool_name, "Bash");
    assert_eq!(input["command"], "touch x");
    assert_eq!(input["subagent"], "/root/helper");
    let child = e.subagents(&thread).pop().unwrap();
    assert_eq!(child.title, "/root/helper");
    assert!(e.ochre.pending_requests(Some(&child.id)).is_empty());
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    assert_eq!(e.last_text(&thread), "the subagent said: Written.");
    assert_eq!(e.tools(&child.id)[0].2.as_deref(), Some("ran\n"));
    assert_eq!(e.last_text(&child.id), "Written.");
    assert_eq!(e.last_turn(&child.id).status, TurnStatus::Completed);
    // It is not told again what it heard inside its turn.
    assert_eq!(e.ochre.read(|s| s.turns_of(&thread).count()), 1);

    // Declined, the subagent goes on without having run it.
    e.ochre.send(&thread, "subagent:cmd:rm x").await.unwrap();
    let request = e.request_of(&thread).await;
    e.ochre
        .respond(&request.id, RequestDecision::Deny { message: None })
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert_eq!(e.last_text(&thread), "the subagent said: It was declined.");
}

#[tokio::test]
async fn a_nested_subagents_requests_and_questions_reach_the_top_thread() {
    let e = env().await;
    let (thread, _) = e.launch("subagent:subagent:cmd:ls").await;
    let request = e.request_of(&thread).await;
    let RequestKind::ToolApproval { input, .. } = &request.kind else {
        panic!("{:?}", request.kind);
    };
    assert_eq!(input["subagent"], "/root/helper/helper");
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    // The inner one belongs to the outer one, not to the thread.
    let outer = e.subagents(&thread);
    assert_eq!(outer.len(), 1);
    let inner = e.subagents(&outer[0].id);
    assert_eq!(inner.len(), 1);
    assert_eq!(e.tools(&inner[0].id)[0].2.as_deref(), Some("ran\n"));
    assert_eq!(e.last_text(&outer[0].id), "Written.");
    assert!(e.tools(&outer[0].id).iter().any(|t| t.0 == "spawn_agent"));

    e.ochre.send(&thread, "subagent:ask").await.unwrap();
    let request = e.request_of(&thread).await;
    assert!(
        matches!(&request.kind, RequestKind::Questions { questions } if questions[0].question == "Which branch?")
    );
    let answers = [("Which branch?".to_owned(), "dev".to_owned())].into();
    e.ochre
        .respond(&request.id, RequestDecision::Answer { answers })
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert_eq!(e.last_text(&thread), "the subagent said: branch=dev");
}

#[tokio::test]
async fn a_subagent_follows_the_permission_mode_of_its_thread() {
    let e = env().await;
    // Full access asks for nothing, for the subagent as for the thread.
    let (thread, activity) = e
        .launch_in(PermissionMode::FullAccess, "background:wait")
        .await;
    assert_eq!(activity, ThreadActivity::Idle);
    let child = e.subagents(&thread).pop().unwrap().id;
    assert!(e.ochre.read(|s| s.open_turn(&child).is_some()));
    // Stricter now: what started under Full access does not go on with it.
    e.ochre
        .set_thread_settings(
            &thread,
            None,
            Default::default(),
            PermissionMode::Supervised,
        )
        .await
        .unwrap();
    e.until("the subagent stops", |e| {
        e.last_turn(&child).status == TurnStatus::Interrupted
    })
    .await;
    // And one it starts, or takes up again, asks.
    for prompt in ["poke:cmd:one", "subagent:cmd:two"] {
        e.ochre.send(&thread, prompt).await.unwrap();
        let request = e.request_of(&thread).await;
        e.ochre
            .respond(&request.id, RequestDecision::Deny { message: None })
            .await
            .unwrap();
        e.ochre.wait(&thread, WAIT).await.unwrap();
        assert_eq!(e.last_text(&thread), "the subagent said: It was declined.");
    }
    assert_eq!(e.subagents(&thread).len(), 2);
    assert_eq!(e.ochre.read(|s| s.turns_of(&child).count()), 2);
}

#[tokio::test]
async fn a_stop_ends_a_subagent_that_waits_for_an_answer() {
    let e = env().await;
    let (thread, _) = e.launch("subagent:cmd:ls").await;
    e.request_of(&thread).await;
    let child = e.subagents(&thread).pop().unwrap().id;
    e.ochre.interrupt(&thread).await.unwrap();
    e.until("both stop", |e| {
        e.last_turn(&thread).status == TurnStatus::Interrupted
            && e.last_turn(&child).status == TurnStatus::Interrupted
            && e.sends("turn/interrupt") == 2
    })
    .await;
    assert!(e.ochre.pending_requests(None).is_empty());
    e.send(&thread, "hello").await;
    assert!(e.last_text(&thread).starts_with("echo: hello"));
}

#[tokio::test]
async fn a_subagent_outlives_its_turn_and_its_result_wakes_the_thread() {
    let e = env().await;
    let (thread, _) = e.launch("background:wait").await;
    assert_eq!(e.last_text(&thread), "started it");
    let child = e.subagents(&thread).pop().unwrap().id;
    assert!(e.ochre.read(|s| s.open_turn(&child).is_some()));
    // The thread takes messages meanwhile; one of them lets the subagent end.
    e.send(&thread, "hello").await;
    assert!(e.ochre.read(|s| s.open_turn(&child).is_some()));
    e.send(&thread, "release").await;
    e.until("the result", |e| {
        e.last_turn(&child).status == TurnStatus::Completed
            && e.ochre.read(|s| s.turns_of(&thread).count()) == 4
            && e.last_turn(&thread).status == TurnStatus::Completed
    })
    .await;
    assert_eq!(e.last_text(&child), "Waited.");
    let notice = e.last_turn(&thread).notification.unwrap();
    assert_eq!(
        (notice.outcome.as_str(), notice.summary.as_str()),
        ("completed", "Subagent \"/root/helper\" finished")
    );
    assert_eq!(asked(&e, "Subagent completed: /root/helper"), 1);
}

#[tokio::test]
async fn a_subagent_asks_after_its_turn_and_a_stop_ends_it() {
    let e = env().await;
    let (thread, _) = e.launch("background:cmd:ls").await;
    let child = e.subagents(&thread).pop().unwrap().id;
    // Nothing runs on the thread to ask on: the card is the subagent's, and shows on the parent.
    let request = e.request_of(&child).await;
    let family = e.ochre.family_approvals(&thread);
    assert_eq!(family.len(), 1);
    assert_eq!(family[0].0, "/root/helper");
    assert_eq!(e.ochre.read(|s| s.activity(&thread)), ThreadActivity::Idle);
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    e.until("the subagent ends", |e| {
        e.last_turn(&child).status == TurnStatus::Completed
    })
    .await;
    assert_eq!(e.tools(&child)[0].2.as_deref(), Some("ran\n"));
    e.until("the wake", |e| {
        e.ochre.read(|s| s.turns_of(&thread).count()) == 2
            && e.ochre.read(|s| s.activity(&thread)) == ThreadActivity::Idle
    })
    .await;

    // Stop on the thread, which runs nothing itself, ends the next one; nobody is told.
    e.send(&thread, "background:wait").await;
    let child = e.subagents(&thread).pop().unwrap().id;
    e.until("it runs", |e| {
        e.ochre.read(|s| s.open_turn(&child).is_some())
    })
    .await;
    e.ochre.interrupt(&thread).await.unwrap();
    assert_eq!(e.last_turn(&child).status, TurnStatus::Interrupted);
    e.until("Codex hears", |e| e.sends("turn/interrupt") == 1)
        .await;
    e.send(&thread, "hello").await;
    assert_eq!(e.ochre.read(|s| s.turns_of(&thread).count()), 4);

    // And Stop on the subagent's own thread.
    e.send(&thread, "background:wait").await;
    let child = e.subagents(&thread).pop().unwrap().id;
    e.ochre.interrupt(&child).await.unwrap();
    e.until("Codex hears", |e| e.sends("turn/interrupt") == 2)
        .await;
    e.send(&thread, "hello again").await;
    assert_eq!(e.last_turn(&child).status, TurnStatus::Interrupted);
}

#[tokio::test]
async fn a_restart_ends_a_working_subagent_and_the_next_session_takes_it_up_again() {
    let e = env().await;
    let (thread, _) = e.launch("background:wait").await;
    let child = e.subagents(&thread).pop().unwrap().id;
    let e = e.reopen().await;
    assert!(matches!(
        e.last_turn(&child).status,
        TurnStatus::Failed { .. }
    ));
    e.send(&thread, "poke:carry on").await;
    assert_eq!(
        e.last_text(&thread),
        "the subagent said: agent echo: carry on"
    );
    // The same thread goes on, with what its agent was told.
    assert_eq!(e.subagents(&thread).len(), 1);
    let view = e.ochre.read_thread(&child).unwrap();
    assert_eq!(view.turns.len(), 2);
    assert!(
        view.items
            .iter()
            .any(|i| matches!(&i.kind, ItemKind::UserMessage { text } if text == "carry on"))
    );
    assert_eq!(e.last_text(&child), "agent echo: carry on");
}

fn aside(e: &Env, thread: &ThreadId) -> Request {
    let request = e.ochre.pending_requests(Some(thread)).pop().unwrap();
    assert!(request.by_message());
    let RequestKind::Questions { questions } = &request.kind else {
        panic!("{:?}", request.kind);
    };
    assert_eq!(questions[0].question, "Which branch?");
    assert_eq!(questions[0].options[1].label, "dev");
    request
}

async fn answer(e: &Env, request: &Request, text: &str) {
    let answers = [("Which branch?".to_owned(), text.to_owned())].into();
    e.ochre
        .respond(&request.id, RequestDecision::Answer { answers })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_question_codex_does_not_wait_on_is_answered_with_a_message() {
    let e = env().await;
    // The turn goes on and ends; the question outlasts it, and a restart.
    let (thread, activity) = e.launch("aside").await;
    assert_eq!(activity, ThreadActivity::Idle);
    assert_eq!(e.texts(&thread), ["going on meanwhile"]);
    aside(&e, &thread);
    let e = e.reopen().await;
    let request = aside(&e, &thread);
    answer(&e, &request, "dev").await;
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert!(e.last_text(&thread).starts_with("echo: Which branch?\ndev"));
    assert!(e.ochre.pending_requests(None).is_empty());

    // While the turn runs, the answer joins it.
    let (thread, _) = e
        .ochre
        .launch_thread(e.request(PermissionMode::Supervised, "aside-hang"))
        .await
        .unwrap();
    e.until("the turn goes on", |e| {
        e.last_text(&thread) == "going on meanwhile"
    })
    .await;
    assert_eq!(
        e.ochre.read(|s| s.activity(&thread)),
        ThreadActivity::Running,
        "the agent is not waiting"
    );
    let request = aside(&e, &thread);
    answer(&e, &request, "main").await;
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert_eq!(e.last_text(&thread), "steered: Which branch?\nmain");

    // Dismissed, nothing is sent.
    e.send(&thread, "aside").await;
    let request = aside(&e, &thread);
    let turns = e.ochre.read(|s| s.turns_of(&thread).count());
    e.ochre
        .respond(&request.id, RequestDecision::Deny { message: None })
        .await
        .unwrap();
    assert!(e.ochre.pending_requests(None).is_empty());
    assert_eq!(e.ochre.read(|s| s.turns_of(&thread).count()), turns);
}

#[tokio::test]
async fn an_mcp_server_that_needs_a_sign_in_says_so_and_can_be_signed_in() {
    let e = env_with(&[("OCHRE_FAKE_CODEX_MCP_AUTH", "linear")]).await;
    let row = |e: &Env, thread: &ThreadId| -> Vec<McpSignInStatus> {
        e.ochre.read(|s| {
            s.items_of(thread)
                .filter_map(|i| match &i.kind {
                    ItemKind::McpSignIn { server, status } if server == "linear" => {
                        Some(status.clone())
                    }
                    _ => None,
                })
                .collect()
        })
    };
    let (thread, _) = e.launch("hi").await;
    assert_eq!(row(&e, &thread), [McpSignInStatus::Needed]);
    let approved = e.scratch.path().join("state.approved");

    let page = e.ochre.mcp_sign_in(&thread, "linear").await.unwrap();
    assert_eq!(
        page.as_deref(),
        Some("https://linear.example/authorize?state=s1")
    );
    std::fs::write(&approved, "no").unwrap();
    e.until("the refusal", |e| {
        matches!(&row(e, &thread)[..], [McpSignInStatus::Failed { message }] if message == "linear didn't accept the sign-in. Start again.")
    })
    .await;
    // The next turn says it again on the same row.
    e.send(&thread, "again").await;
    assert_eq!(row(&e, &thread).len(), 1);

    e.ochre.mcp_sign_in(&thread, "linear").await.unwrap();
    std::fs::write(&approved, "yes").unwrap();
    e.until("the sign-in", |e| {
        row(e, &thread) == [McpSignInStatus::SignedIn]
    })
    .await;
    assert_eq!(e.ochre.mcp_sign_in(&thread, "linear").await.unwrap(), None);
    e.ochre.disconnect_session(&thread).await.unwrap();
    let refused = e.ochre.mcp_sign_in(&thread, "linear").await.unwrap_err();
    assert!(refused.to_string().contains("Codex is not running"));
}

#[tokio::test]
async fn a_command_that_outlives_its_turn_reports_when_it_ends() {
    let e = env().await;
    let mut rx = e.ochre.subscribe();
    let (thread, activity) = e.launch("bg:npm run dev").await;
    assert_eq!(activity, ThreadActivity::Idle);
    let row = e.tools(&thread).pop().unwrap();
    assert_eq!(row.1["command"], "npm run dev");
    assert_eq!(row.2.as_deref(), Some(ItemKind::RUNS_IN_BACKGROUND));
    assert!(!row.3);
    e.until("Codex names what is alive", |e| {
        e.sends("thread/backgroundTerminals/list") == 1
    })
    .await;
    // A second one: Codex names them a page at a time, and both stay.
    e.send(&thread, "bg:cargo watch").await;
    e.until("both pages", |e| {
        e.sends("thread/backgroundTerminals/list") == 3
    })
    .await;
    e.send(&thread, "release").await;
    let told = |e: &Env, command: &str| {
        let news = format!("Background command completed (exit 0): {command}");
        e.ochre.read(|s| {
            s.items_of(&thread)
                .filter(|i| {
                    // The second may end while the turn about the first still runs.
                    matches!(&i.kind, ItemKind::UserMessage { text } | ItemKind::NoticeMessage { text, .. } if text.starts_with(&news))
                })
                .count()
        })
    };
    e.until("both are told", |e| {
        told(e, "npm run dev") == 1
            && told(e, "cargo watch") == 1
            && e.ochre.read(|s| s.activity(&thread)) == ThreadActivity::Idle
    })
    .await;
    for (_, _, output, failed) in e.tools(&thread) {
        assert_eq!(output.as_deref(), Some("listening\nserved 3 requests\n"));
        assert!(!failed);
    }
    let notices: Vec<String> = e.ochre.read(|s| {
        s.turns_of(&thread)
            .filter_map(|t| Some(t.notification.as_ref()?.summary.clone()))
            .chain(s.items_of(&thread).filter_map(|i| match &i.kind {
                ItemKind::NoticeMessage { notification, .. } => Some(notification.summary.clone()),
                _ => None,
            }))
            .collect()
    });
    assert!(
        notices.contains(&"Command \"npm run dev\" finished (exit 0)".to_owned()),
        "{notices:?}"
    );
    let mut streamed = 0;
    while let Ok(update) = rx.try_recv() {
        streamed += usize::from(matches!(update, ochre_engine::Update::OutputDelta { .. }));
    }
    assert_eq!(streamed, 2);
}

/// The user's Stop is for the whole piece of work: what the thread's Codex left running, its
/// delegated tasks, and what their Codex left running.
#[tokio::test]
async fn a_stop_reaches_codexs_own_work_in_the_thread_and_in_its_delegated_tasks() {
    let e = env().await;
    let (parent, _) = e.launch("bg:npm run dev").await;
    e.send(&parent, "background:wait").await;
    let task = ochre_engine::delegation::DelegateTask {
        task: "background:wait".into(),
        provider: Some(ProviderKind::Codex),
        ..Default::default()
    };
    let child = e.ochre.delegate_task(&parent, task).await.unwrap().task_id;
    e.until("the task's subagent runs", |e| {
        !e.subagents(&child).is_empty()
            && e.last_turn(&child).status == TurnStatus::Completed
            && e.ochre.read(|s| s.activity(&parent)) == ThreadActivity::Idle
    })
    .await;
    let working = [&parent, &child].map(|t| e.subagents(t).pop().unwrap().id);
    assert!(
        e.ochre
            .read(|s| working.iter().all(|t| s.open_turn(t).is_some()))
    );
    let turns = |e: &Env| {
        e.ochre
            .read(|s| [&parent, &child].map(|t| s.turns_of(t).count()))
    };
    let before = turns(&e);

    e.ochre.interrupt(&parent).await.unwrap();
    for subagent in &working {
        assert_eq!(e.last_turn(subagent).status, TurnStatus::Interrupted);
    }
    e.until("Codex ends all of it", |e| {
        e.sends("turn/interrupt") == 2 && e.tools(&parent)[0].2.as_deref() == Some("cut off\n")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(turns(&e), before, "nobody is woken");
}

#[tokio::test]
async fn a_stop_ends_background_commands_and_a_lost_one_is_not_left_running() {
    let e = env().await;
    // Codex ended the turn without saying that this one's shell had exited.
    let (thread, _) = e.launch("bg-gone:sleep 1").await;
    e.until("the row settles", |e| {
        e.tools(&thread)[0].2.as_deref() == Some("Ended. Codex did not report a result.")
    })
    .await;
    // Stop on the idle thread reaches the command, and nobody is woken by its end.
    e.send(&thread, "bg:npm run dev").await;
    e.ochre.interrupt(&thread).await.unwrap();
    e.until("Codex ends it", |e| {
        e.tools(&thread)[1].2.as_deref() == Some("cut off\n")
    })
    .await;
    e.send(&thread, "hello").await;
    assert_eq!(e.ochre.read(|s| s.turns_of(&thread).count()), 3);
}

#[tokio::test]
async fn a_background_command_ends_with_codex_and_with_ochre() {
    let e = env().await;
    let (thread, _) = e.launch("bg:npm run dev").await;
    e.ochre.disconnect_session(&thread).await.unwrap();
    e.until("the row says so", |e| {
        e.tools(&thread)[0].2.as_deref() == Some("Ended when Codex stopped.")
    })
    .await;
    e.send(&thread, "bg:npm start").await;
    let e = e.reopen().await;
    assert_eq!(
        e.tools(&thread)[1].2.as_deref(),
        Some("Ended when Ochre stopped.")
    );
}

#[tokio::test]
async fn background_compaction_is_asked_for_when_the_lab_is_on() {
    for (version, wanted) in [
        ("0.162.0", serde_json::json!(true)),
        (
            "0.170.0",
            serde_json::json!({ "enabled": true, "model_async_compact_threshold_percent": 85 }),
        ),
    ] {
        let e = env_with(&[("OCHRE_FAKE_CODEX_VERSION", version)]).await;
        e.launch("hi").await;
        let opened = |e: &Env| {
            let sent = e.sent();
            let last = sent.iter().rev().find(|(m, _)| m == "thread/start");
            last.unwrap().1["config"].clone()
        };
        assert!(opened(&e).get("features.async_compaction").is_none());
        let mut settings = e.ochre.settings();
        settings.background_compaction = true;
        e.ochre.update_settings(settings).unwrap();
        e.launch("hi").await;
        assert_eq!(opened(&e)["features.async_compaction"], wanted);
        assert_eq!(opened(&e)["suppress_unstable_features_warning"], true);
    }
}

/// T3 #62515, with made-up network tables.
#[tokio::test]
async fn an_idle_codex_starts_again_after_a_network_change() {
    use ochre_engine::provider::network_watch::Network;
    use std::sync::{Arc, Mutex};
    let at = |last: u8| {
        let address = std::net::Ipv4Addr::new(10, 0, 0, last);
        Network {
            address: Some(address),
            cards: vec![address],
        }
    };
    let e = env().await;
    let network = Arc::new(Mutex::new(at(1)));
    let read = network.clone();
    e.ochre.watch_network(move || read.lock().unwrap().clone());
    let processes = || {
        let log = std::fs::read_to_string(e.scratch.path().join("log.jsonl")).unwrap_or_default();
        log.lines()
            .filter(|l| l.contains("\"method\":\"initialize\""))
            .count()
    };
    let (thread, _) = e.launch("hello").await;
    let before = processes();
    e.send(&thread, "same network").await;
    assert_eq!(processes(), before);
    *network.lock().unwrap() = at(2);
    e.send(&thread, "elsewhere").await;
    assert_eq!(processes(), before + 1, "a new process");
    e.send(&thread, "still there").await;
    assert_eq!(processes(), before + 1);
    // A command that goes on after its turn would end with the process.
    e.send(&thread, "bg:sleep 60").await;
    *network.lock().unwrap() = at(3);
    e.send(&thread, "again").await;
    assert_eq!(processes(), before + 1);
}
