//! The Pi adapter end to end: the real facade, store and worker against `ochre-fake-pi`, which
//! speaks `pi --mode rpc` and keeps real session files (see the fake's header for its scripted
//! prompts). Nothing here has run against a real Pi; TESTING-LATER.md lists what to try with one.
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

async fn env_with(extra: &[(&str, &str)], args: &[&str]) -> Env {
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
        // No Claude to probe: its catalog would replace the one Pi reports.
        claude_binary: Some(PathBuf::from("ochre-no-such-claude")),
        opencode_binary: None,
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let mut settings = ochre.settings();
    let mut p = settings.provider(ProviderKind::Pi);
    p.enabled = true;
    p.binary = Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-pi")));
    p.args = args.iter().map(|a| (*a).to_owned()).collect();
    p.env.insert(
        "OCHRE_FAKE_PI_LOG".into(),
        scratch.path().join("log.jsonl").display().to_string(),
    );
    p.env.insert(
        "PI_CODING_AGENT_SESSION_DIR".into(),
        scratch.path().join("sessions").display().to_string(),
    );
    for (k, v) in extra {
        p.env.insert((*k).into(), (*v).into());
    }
    settings.providers.insert(ProviderKind::Pi, p);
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
    env_with(&[], &[]).await
}

impl Env {
    fn request(&self, mode: PermissionMode, prompt: &str) -> LaunchThread {
        LaunchThread {
            project_id: self.project.clone(),
            // Pi would write one: there is no Claude to.
            title: "A thread".into(),
            provider: ProviderKind::Pi,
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

    fn notices(&self, thread: &ThreadId) -> Vec<(String, String)> {
        self.ochre.read(|s| {
            s.items_of(thread)
                .filter_map(|i| match &i.kind {
                    ItemKind::Notice { title, message } => Some((title.clone(), message.clone())),
                    _ => None,
                })
                .collect()
        })
    }

    /// The fake's log: its arguments, Ochre's environment and every frame it read.
    fn log(&self) -> Vec<serde_json::Value> {
        std::fs::read_to_string(self.scratch.path().join("log.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                serde_json::from_str::<serde_json::Value>(
                    l.strip_prefix("ARGS ")
                        .or(l.strip_prefix("ENV "))
                        .unwrap_or(l),
                )
                .ok()
            })
            .collect()
    }

    /// The arguments Pi was started with, per start.
    fn starts(&self) -> Vec<Vec<String>> {
        self.log()
            .into_iter()
            .filter_map(|v| {
                v.as_array().map(|a| {
                    a.iter()
                        .filter_map(|s| s.as_str().map(str::to_owned))
                        .collect()
                })
            })
            .collect()
    }

    /// The commands Ochre sent, by `type`.
    fn sent(&self, kind: &str) -> Vec<serde_json::Value> {
        self.log()
            .into_iter()
            .filter(|v| v["type"] == kind)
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
    }

    async fn until(&self, what: &str, mut done: impl FnMut(&Env) -> bool) {
        for _ in 0..400 {
            if done(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("timed out waiting for {what}");
    }

    async fn answer(&self, thread: &ThreadId, decision: RequestDecision) {
        let request = self.ochre.pending_requests(Some(thread)).pop().unwrap();
        self.ochre.respond(&request.id, decision).await.unwrap();
        assert_eq!(
            self.ochre.wait(thread, WAIT).await.unwrap(),
            ThreadActivity::Idle
        );
    }
}

#[tokio::test]
async fn a_turn_streams_records_the_session_and_carries_the_threads_settings() {
    let e = env().await;
    let (thread, _) = e
        .ochre
        .launch_thread(LaunchThread {
            model: Some("fake/echo".into()),
            model_options: [
                ("thinking".to_owned(), "high".to_owned()),
                ("serviceTier".to_owned(), "fast".to_owned()),
            ]
            .into(),
            ..e.request(PermissionMode::Supervised, "hi")
        })
        .await
        .unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    assert_eq!(
        e.last_text(&thread),
        "echo: hi [model=fake/echo thinking=high tier=fast turns=1]"
    );
    let view = e.ochre.read_thread(&thread).unwrap();
    // Pi's session file is the thread's provider session.
    let session = view.summary.thread.provider_session_id.clone().unwrap();
    assert!(session.ends_with(".jsonl"), "{session}");
    assert!(Path::new(&session).is_file());
    assert_eq!(view.turns[0].status, TurnStatus::Completed);
    assert!(view.turns[0].provider_cursor.is_some());
    let context = view.summary.thread.context.unwrap();
    assert_eq!((context.used, context.window), (55, Some(100_000)));
    // The session starts as T3's `buildPiRpcLaunch` says: RPC mode and Ochre's extension.
    let starts = e.starts();
    let args = &starts[0];
    assert_eq!(&args[..2], ["--mode", "rpc"]);
    assert!(args.contains(&"--extension".to_owned()));
    assert!(
        !args.contains(&"--session".to_owned()),
        "a new thread has no session yet"
    );
    // The same process takes the next turn, with the settings already applied sent once.
    assert_eq!(e.send(&thread, "again").await, ThreadActivity::Idle);
    assert!(
        e.last_text(&thread).ends_with("tier=fast turns=2]"),
        "{}",
        e.last_text(&thread)
    );
    assert_eq!(e.sent("set_model").len(), 1);
    assert_eq!(e.sent("set_thinking_level").len(), 1);
    // The thread's slash commands and skills come from Pi.
    assert_eq!(e.ochre.catalog().unwrap().skills, ["review"]);
}

#[tokio::test]
async fn the_model_picker_lists_pis_models_with_thinking_and_speed_options() {
    let e = env().await;
    let _ = e.ochre.models(ProviderKind::Pi);
    let mut models = vec![];
    for _ in 0..200 {
        models = e.ochre.models(ProviderKind::Pi);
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
        [
            ("default", true),
            ("fake/echo", false),
            ("fake/plain", false)
        ]
    );
    assert_eq!(models[0].name, "Pi default");
    let options: Vec<_> = models[1]
        .options
        .iter()
        .map(|o| (o.id.as_str(), o.choices.len()))
        .collect();
    assert_eq!(options, [("thinking", 5), ("serviceTier", 2)]);
    assert!(models[2].options.is_empty());
    let names = e.ochre.model_names(ProviderKind::Pi);
    assert_eq!(names[1].sub_provider.as_deref(), Some("fake"));
}

#[tokio::test]
async fn a_signed_out_pi_says_how_to_sign_in_and_launch_arguments_are_checked() {
    let e = env_with(&[("OCHRE_FAKE_PI_NO_MODELS", "1")], &[]).await;
    let status = e.ochre.provider_status(ProviderKind::Pi, true).await;
    assert!(status.installed && status.needs_sign_in, "{status:?}");
    assert_eq!(
        status.message.as_deref(),
        Some(
            "Pi has no usable models. Run `pi` in a terminal and use /login, or configure an API key in ~/.pi/agent."
        )
    );
    let ok = env().await;
    let status = ok.ochre.provider_status(ProviderKind::Pi, true).await;
    assert!(!status.needs_sign_in, "{status:?}");
    assert_eq!(status.version.as_deref(), Some("0.99.0"));

    let old = env_with(&[("OCHRE_FAKE_PI_VERSION", "0.80.0")], &[]).await;
    let status = old.ochre.provider_status(ProviderKind::Pi, true).await;
    assert!(
        status.message.unwrap().contains("older than 0.84.3"),
        "an old Pi is refused"
    );

    // A flag Ochre manages fails the turn before Pi starts.
    let bad = env_with(&[], &["--session", "x.jsonl"]).await;
    let (thread, _) = bad.launch("hi").await;
    let TurnStatus::Failed { message } = bad.last_turn(&thread).status else {
        panic!("{:?}", bad.last_turn(&thread).status);
    };
    assert!(
        message.contains("'--session' is controlled by Ochre"),
        "{message}"
    );
    assert!(bad.sent("get_state").is_empty(), "Pi never started");
    let half = env_with(&[], &["--provider", "openai"]).await;
    let (thread, _) = half.launch("hi").await;
    let TurnStatus::Failed { message } = half.last_turn(&thread).status else {
        panic!();
    };
    assert_eq!(
        message,
        "Pi launch argument '--provider' requires '--model'."
    );
}

#[tokio::test]
async fn supervised_asks_before_commands_and_a_decline_blocks_them() {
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
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    let tools = e.tools(&thread);
    assert_eq!(
        (tools[0].0.as_str(), tools[0].2.as_deref(), tools[0].3),
        ("Bash", Some("ran: cargo test"), false)
    );
    assert_eq!(e.last_text(&thread), "done");

    e.ochre.send(&thread, "cmd:rm -rf x").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    e.answer(&thread, RequestDecision::Deny { message: None })
        .await;
    let declined = e.tools(&thread).pop().unwrap();
    assert_eq!(
        (declined.2.as_deref(), declined.3),
        (Some("bash was declined in Ochre."), true)
    );
}

#[tokio::test]
async fn allowing_for_the_session_answers_the_same_confirmation_without_asking_again() {
    let e = env().await;
    let (thread, activity) = e.launch("cmd:cargo test").await;
    assert_eq!(activity, ThreadActivity::WaitingOnRequest);
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    e.ochre
        .respond(&request.id, RequestDecision::AllowSession)
        .await
        .unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    // The same command no longer asks; a different one still does.
    e.ochre.send(&thread, "cmd:cargo test").await.unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    assert!(e.ochre.pending_requests(Some(&thread)).is_empty());
    e.ochre.send(&thread, "cmd:cargo build").await.unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::WaitingOnRequest
    );
}

#[tokio::test]
async fn accept_edits_allows_file_changes_but_asks_for_commands_and_full_access_never_asks() {
    let e = env().await;
    let (thread, activity) = e
        .launch_in(PermissionMode::AcceptEdits, "write:new.txt=hello")
        .await;
    assert_eq!(activity, ThreadActivity::Idle);
    assert_eq!(
        std::fs::read_to_string(e.repo.join("new.txt")).unwrap(),
        "hello"
    );
    // The edit tool is the Edit card of Ochre's other providers.
    let tools = e.tools(&thread);
    assert_eq!(tools[0].0, "Write");
    assert_eq!(tools[0].1["file_path"], "new.txt");
    // The turn's snapshots capture what Pi changed, as for any provider.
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
    e.ochre.send(&thread, "cmd:ls").await.unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::WaitingOnRequest
    );
    e.answer(&thread, RequestDecision::Allow).await;

    let (full, activity) = e.launch_in(PermissionMode::FullAccess, "cmd:ls").await;
    assert_eq!(activity, ThreadActivity::Idle);
    assert!(e.ochre.pending_requests(Some(&full)).is_empty());
    // Reads never ask in any mode.
    let (read, activity) = e.launch("read:readme.txt").await;
    assert_eq!(activity, ThreadActivity::Idle);
    assert_eq!(e.tools(&read)[0].2.as_deref(), Some("hi\n"));
}

#[tokio::test]
async fn the_extension_gets_the_mode_and_ochres_server_and_the_agent_instructions() {
    let e = env().await;
    e.ochre.set_mcp_port(4321);
    let (thread, _) = e.launch_in(PermissionMode::AcceptEdits, "env").await;
    let text = e.last_text(&thread);
    assert!(
        text.starts_with("env: mode=auto-accept-edits url=http://127.0.0.1:4321/"),
        "{text}"
    );
    assert!(text.contains("ext=true"), "{text}");
    let token = text
        .split("token=")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap();
    assert!(token.len() > 20 && token != "-", "{text}");
    let path = text.split("path=").nth(1).unwrap();
    let source = std::fs::read_to_string(path).unwrap();
    assert!(
        source.contains("## Ochre"),
        "the agent instructions are in the extension"
    );
    assert!(!source.contains("__OCHRE_INSTRUCTIONS__"));
    // Auto-style modes the thread cannot have fall back to asking.
    let (supervised, _) = e.launch("env").await;
    assert!(
        e.last_text(&supervised)
            .starts_with("env: mode=approval-required ")
    );
}

#[tokio::test]
async fn extension_dialogs_become_question_cards_and_answers_go_back() {
    let e = env().await;
    let (thread, activity) = e.launch("select").await;
    assert_eq!(activity, ThreadActivity::WaitingOnRequest);
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    let RequestKind::Questions { questions } = &request.kind else {
        panic!("{:?}", request.kind);
    };
    assert_eq!(questions[0].question, "Pick one");
    assert_eq!(
        questions[0]
            .options
            .iter()
            .map(|o| o.label.as_str())
            .collect::<Vec<_>>(),
        ["red", "green"]
    );
    e.answer(
        &thread,
        RequestDecision::Answer {
            answers: [("Pick one".to_owned(), "green".to_owned())].into(),
        },
    )
    .await;
    assert_eq!(e.last_text(&thread), "picked: green");

    // A confirm that is not a tool approval is a yes or no question.
    e.ochre.send(&thread, "confirm").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    let RequestKind::Questions { questions } = &request.kind else {
        panic!("{:?}", request.kind);
    };
    assert_eq!(questions[0].header, "Deploy?");
    assert!(questions[0].question.contains("Really deploy?"));
    e.answer(
        &thread,
        RequestDecision::Answer {
            answers: [(questions[0].question.clone(), "Yes".to_owned())].into(),
        },
    )
    .await;
    assert_eq!(e.last_text(&thread), "confirmed: true");

    for (prompt, question, typed, reply) in [
        ("input", "your name", "Ada", "typed: Ada"),
        (
            "editor",
            "Edit the note",
            "final text",
            "edited: final text",
        ),
    ] {
        e.ochre.send(&thread, prompt).await.unwrap();
        e.ochre.wait(&thread, WAIT).await.unwrap();
        if prompt == "editor" {
            // The editor dialog's text starts in the answer field.
            let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
            let RequestKind::Questions { questions } = &request.kind else {
                panic!("{:?}", request.kind);
            };
            assert_eq!(questions[0].initial_answer.as_deref(), Some("draft"));
        }
        e.answer(
            &thread,
            RequestDecision::Answer {
                answers: [(question.to_owned(), typed.to_owned())].into(),
            },
        )
        .await;
        assert_eq!(e.last_text(&thread), reply);
    }
    // A decline cancels the dialog.
    e.ochre.send(&thread, "select").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    e.answer(&thread, RequestDecision::Deny { message: None })
        .await;
    assert_eq!(e.last_text(&thread), "picked: cancelled");
    // Notifications are notices in the turn.
    e.send(&thread, "notify").await;
    assert_eq!(
        e.notices(&thread),
        [("Pi warning".to_owned(), "heads up".to_owned())]
    );
}

#[tokio::test]
async fn thinking_shows_as_reasoning_and_failures_end_the_turn_failed() {
    let e = env().await;
    let (thread, _) = e.launch("reason").await;
    let reasoning: Vec<String> = e.ochre.read(|s| {
        s.items_of(&thread)
            .filter_map(|i| match &i.kind {
                ItemKind::Reasoning { text } => Some(text.clone()),
                _ => None,
            })
            .collect()
    });
    assert_eq!(reasoning, ["hmm, let me think"]);
    assert_eq!(e.last_text(&thread), "thought about it");

    e.send(&thread, "fail").await;
    assert_eq!(
        e.last_turn(&thread).status,
        TurnStatus::Failed {
            message: "model exploded".into()
        }
    );
    e.send(&thread, "reject").await;
    assert_eq!(
        e.last_turn(&thread).status,
        TurnStatus::Failed {
            message: "prompt rejected".into()
        }
    );
    // The thread goes on after a failed turn.
    e.send(&thread, "fine").await;
    assert_eq!(e.last_turn(&thread).status, TurnStatus::Completed);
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
    e.until("the prompt", |e| !e.sent("prompt").is_empty())
        .await;
    e.ochre.interrupt(&thread).await.unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    assert_eq!(e.last_turn(&thread).status, TurnStatus::Interrupted);
    e.until("the abort", |e| e.sent("abort").len() == 1).await;

    e.ochre.send(&thread, "hang").await.unwrap();
    e.until("the second hang", |e| e.sent("prompt").len() == 2)
        .await;
    e.ochre.steer(&thread, "go left").await.unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    assert_eq!(e.last_text(&thread), "steered: go left");
    let steer = e.sent("prompt").pop().unwrap();
    assert_eq!(steer["streamingBehavior"], "steer");
}

#[tokio::test]
async fn compact_runs_pis_compaction() {
    let e = env().await;
    let (thread, _) = e.launch("hi").await;
    e.send(&thread, "/compact").await;
    assert_eq!(e.last_turn(&thread).status, TurnStatus::Completed);
    let compaction = e.ochre.read(|s| {
        s.items_of(&thread).find_map(|i| match &i.kind {
            ItemKind::Compaction {
                before,
                after,
                running,
                ..
            } => Some((*before, *after, *running)),
            _ => None,
        })
    });
    assert_eq!(compaction, Some((Some(900), Some(120), false)));
    assert_eq!(e.sent("compact").len(), 1);
}

#[tokio::test]
async fn a_rolled_back_thread_resumes_at_the_kept_turn_and_a_fork_starts_there() {
    let e = env().await;
    let (thread, _) = e.launch("one").await;
    e.send(&thread, "two").await;
    e.send(&thread, "three").await;
    let turns = e.ochre.read_thread(&thread).unwrap().turns;
    let cursors: Vec<String> = turns
        .iter()
        .map(|t| t.provider_cursor.clone().unwrap())
        .collect();
    assert_eq!(cursors.len(), 3);
    let original = e
        .ochre
        .read_thread(&thread)
        .unwrap()
        .summary
        .thread
        .provider_session_id
        .unwrap();
    e.ochre
        .rollback(&thread, &turns[1].id, false)
        .await
        .unwrap();
    assert_eq!(e.ochre.read_thread(&thread).unwrap().turns.len(), 1);
    e.send(&thread, "after").await;
    // Only the first turn's messages carried over, in a session file of its own.
    assert!(
        e.last_text(&thread).contains("turns=2]"),
        "{}",
        e.last_text(&thread)
    );
    let branched = e
        .ochre
        .read_thread(&thread)
        .unwrap()
        .summary
        .thread
        .provider_session_id
        .unwrap();
    assert_ne!(branched, original);
    let header: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(&branched)
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(header["parentSession"], original);
    // The original file is untouched.
    assert_eq!(
        std::fs::read_to_string(&original).unwrap().lines().count(),
        7
    );

    // A fork carries the turns up to the one it starts at, into a file of its own.
    let first = e.ochre.read_thread(&thread).unwrap().turns[0].id.clone();
    let fork = e.ochre.fork_thread(&thread, &first, "Fork").await.unwrap();
    e.send(&fork, "forked").await;
    assert!(
        e.last_text(&fork).contains("turns=2]"),
        "{}",
        e.last_text(&fork)
    );
    let forked = e
        .ochre
        .read_thread(&fork)
        .unwrap()
        .summary
        .thread
        .provider_session_id
        .unwrap();
    assert_ne!(forked, branched);
    // Each branch is a start on its own session file.
    let starts = e.starts();
    assert!(
        starts
            .iter()
            .skip(1)
            .all(|a| a.contains(&"--session".to_owned()))
    );
}

#[tokio::test]
async fn a_missing_session_file_starts_a_fresh_session_on_the_next_message() {
    let e = env().await;
    let (thread, _) = e.launch("one").await;
    let session = e
        .ochre
        .read_thread(&thread)
        .unwrap()
        .summary
        .thread
        .provider_session_id
        .unwrap();
    std::fs::remove_file(&session).unwrap();
    // A settings change ends the session, so the next turn resumes from the file.
    e.ochre
        .set_thread_settings(
            &thread,
            None,
            Default::default(),
            PermissionMode::AcceptEdits,
        )
        .await
        .unwrap();
    e.ochre.send(&thread, "two").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let TurnStatus::Failed { message } = e.last_turn(&thread).status else {
        panic!("{:?}", e.last_turn(&thread).status);
    };
    assert!(message.contains("is gone"), "{message}");
    e.send(&thread, "three").await;
    assert_eq!(e.last_turn(&thread).status, TurnStatus::Completed);
}

#[tokio::test]
async fn pi_writes_text_in_an_ephemeral_run_without_tools_or_extensions() {
    let dir = ochre_testdir::tempdir().unwrap();
    let log = dir.path().join("pi.log");
    let env = vec![
        ("OCHRE_FAKE_PI_LOG".to_owned(), log.display().to_string()),
        (
            "OCHRE_FAKE_PI_REPLY".to_owned(),
            r#"{"title":"A Pi title"}"#.to_owned(),
        ),
        (
            "PI_CODING_AGENT_DIR".to_owned(),
            dir.path().join("agent").display().to_string(),
        ),
    ];
    let reply = ochre_engine::textgen::generate_by(
        ochre_engine::textgen::Writer::Pi,
        Path::new(env!("CARGO_BIN_EXE_ochre-fake-pi")),
        &[],
        &env,
        dir.path(),
        "name it",
        &serde_json::json!({}),
        "fake/plain",
        Duration::from_secs(30),
    )
    .await
    .unwrap();
    assert_eq!(reply["title"], "A Pi title");
    let logged = std::fs::read_to_string(&log).unwrap();
    for flag in ["--no-session", "--no-extensions", "--no-tools"] {
        assert!(logged.contains(flag), "{flag} in {logged}");
    }
    assert!(logged.contains("set_model"), "{logged}");
    // A model Pi does not list is refused with its name.
    let err = ochre_engine::textgen::generate_by(
        ochre_engine::textgen::Writer::Pi,
        Path::new(env!("CARGO_BIN_EXE_ochre-fake-pi")),
        &[],
        &env,
        dir.path(),
        "name it",
        &serde_json::json!({}),
        "fake/missing",
        Duration::from_secs(30),
    )
    .await
    .unwrap_err();
    assert!(err.contains("fake/missing"), "{err}");
}

#[tokio::test]
async fn a_dialog_with_a_timeout_is_cancelled_and_its_card_closes() {
    let e = env().await;
    let (thread, _) = e.launch("expire").await;
    // Nobody answers: Pi's 300 ms timeout passes, the dialog is cancelled and the turn goes on.
    e.until("the turn to finish", |e| {
        e.last_turn(&thread).status == TurnStatus::Completed
    })
    .await;
    assert_eq!(e.last_text(&thread), "typed: cancelled");
    assert!(e.ochre.pending_requests(Some(&thread)).is_empty());
    let request = e
        .ochre
        .read(|s| s.requests.values().next().cloned())
        .unwrap();
    assert!(
        matches!(request.decision, Some(RequestDecision::Deny { .. })),
        "{request:?}"
    );
}

#[tokio::test]
async fn usage_reads_the_session_folder_a_launch_argument_names() {
    let e = env().await;
    let dir = ochre_testdir::tempdir().unwrap();
    std::fs::write(dir.path().join("s.jsonl"), "{}\n").unwrap();
    let mut settings = e.ochre.settings();
    let mut pi = settings.provider(ProviderKind::Pi);
    pi.args = vec!["--session-dir".into(), dir.path().display().to_string()];
    settings.providers.insert(ProviderKind::Pi, pi);
    e.ochre.update_settings(settings).unwrap();
    let asked = e.ochre.usage_access_requests();
    let pi = asked
        .iter()
        .find(|(p, _)| *p == ochre_engine::usage::Provider::Pi)
        .expect("Pi has files to read");
    assert!(
        pi.1.iter().any(|d| Path::new(d) == dir.path()),
        "{:?}",
        pi.1
    );
}

#[tokio::test]
async fn a_copy_of_the_session_predicts_the_next_message_when_the_setting_is_on() {
    let e = env_with(&[("OCHRE_FAKE_PI_SUGGESTION", "Now add tests for it")], &[]).await;
    // Off by default: one Pi, no copy.
    let (thread, _) = e.launch("hi").await;
    assert_eq!(e.ochre.prompt_suggestion(&thread), None);
    assert!(e.starts().iter().all(|a| !a.contains(&"--fork".to_owned())));

    let mut settings = e.ochre.settings();
    settings.prompt_suggestions = true;
    e.ochre.update_settings(settings).unwrap();
    let (thread, _) = e.launch("hi again").await;
    e.until("a suggestion", |e| {
        e.ochre.prompt_suggestion(&thread).is_some()
    })
    .await;
    let suggestion = e.ochre.prompt_suggestion(&thread).unwrap();
    assert_eq!(suggestion.text, "Now add tests for it");
    assert_eq!(suggestion.turn_id, e.last_turn(&thread).id);
    // The copy forked a snapshot of the session and loaded the guard that blocks tools.
    let copy = e
        .starts()
        .into_iter()
        .find(|a| a.contains(&"--fork".to_owned()))
        .expect("a copy started");
    assert!(
        copy.iter().any(|a| a.ends_with("suggestion-guard.ts")),
        "{copy:?}"
    );
    // The copy was asked once; the live Pi's own timeline holds only the user's turn.
    assert_eq!(e.texts(&thread).len(), 1);

    // A slash command is not conversation to carry on from.
    let before = e.starts().len();
    e.send(&thread, "/compact").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(e.starts().len(), before);
}

#[tokio::test]
async fn what_an_extension_says_after_the_turn_still_shows() {
    let e = env().await;
    let (thread, _) = e.launch("late").await;
    let turn = e.last_turn(&thread).id;
    e.until("the late notices", |e| e.notices(&thread).len() >= 2)
        .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        e.notices(&thread),
        [
            ("Pi warning".to_owned(), "late notice".to_owned()),
            ("Pi".to_owned(), "summary true".to_owned())
        ]
    );
    let on: Vec<TurnId> = e.ochre.read(|s| {
        s.items_of(&thread)
            .filter(|i| matches!(i.kind, ItemKind::Notice { .. }))
            .map(|i| i.turn_id.clone())
            .collect()
    });
    assert_eq!(on, [turn.clone(), turn]);
}

#[tokio::test]
async fn a_path_written_with_an_at_sign_shows_the_file_pi_changed() {
    let e = env().await;
    let (thread, _) = e
        .launch_in(PermissionMode::FullAccess, "write:@notes.txt=hi")
        .await;
    assert_eq!(
        std::fs::read_to_string(e.repo.join("notes.txt")).unwrap(),
        "hi"
    );
    let input = e.ochre.read(|s| {
        s.items_of(&thread)
            .find_map(|i| match &i.kind {
                ItemKind::ToolCall { name, input, .. } if name == "Write" => Some(input.clone()),
                _ => None,
            })
            .unwrap()
    });
    assert_eq!(input["file_path"], "notes.txt");
    assert_eq!(input["path"], "notes.txt");
}

#[tokio::test]
async fn pis_default_offers_the_options_of_the_model_it_runs() {
    let e = env().await;
    let _ = e.ochre.models(ProviderKind::Pi);
    e.until("Pi's models", |e| {
        !e.ochre.models(ProviderKind::Pi).is_empty()
    })
    .await;
    let models = e.ochre.models(ProviderKind::Pi);
    let ids = |slug: &str| -> Vec<String> {
        models
            .iter()
            .find(|m| m.slug == slug)
            .unwrap()
            .options
            .iter()
            .map(|o| o.id.clone())
            .collect()
    };
    let default = ids("default");
    assert!(!default.is_empty(), "{models:?}");
    // Pi's own state names the model it starts with.
    assert!(
        models
            .iter()
            .any(|m| m.slug != "default" && ids(&m.slug) == default)
    );
}
