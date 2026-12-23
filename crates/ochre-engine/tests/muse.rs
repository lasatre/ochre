//! The Muse Code adapter end to end: the real facade, store and worker against `ochre-fake-muse`,
//! which speaks `muse serve` (see the fake's header for its scripted prompts). Nothing here has
//! run against a real Muse; TESTING-LATER.md lists what to try with one.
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
        // No Claude to probe: its catalog would replace the one Muse reports.
        claude_binary: Some(PathBuf::from("ochre-no-such-claude")),
        opencode_binary: None,
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let mut settings = ochre.settings();
    let mut p = settings.provider(ProviderKind::Muse);
    p.enabled = true;
    p.binary = Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-muse")));
    p.args = args.iter().map(|a| (*a).to_owned()).collect();
    p.env.insert(
        "OCHRE_FAKE_MUSE_LOG".into(),
        scratch.path().join("log.txt").display().to_string(),
    );
    p.env.insert(
        "OCHRE_FAKE_MUSE_HOME".into(),
        scratch.path().join("home").display().to_string(),
    );
    for (k, v) in extra {
        p.env.insert((*k).into(), (*v).into());
    }
    settings.providers.insert(ProviderKind::Muse, p);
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
            // Muse would write one: there is no Claude to.
            title: "A thread".into(),
            provider: ProviderKind::Muse,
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

    fn log_lines(&self) -> Vec<String> {
        std::fs::read_to_string(self.scratch.path().join("log.txt"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The frames Ochre sent, by method (a request's or a notification's).
    fn sent(&self, method: &str) -> Vec<serde_json::Value> {
        self.log_lines()
            .iter()
            .filter_map(|l| l.strip_prefix("in: "))
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|v| v["method"] == method)
            .collect()
    }

    /// The arguments Muse was started with, per start.
    fn starts(&self) -> Vec<String> {
        self.log_lines()
            .iter()
            .filter_map(|l| l.strip_prefix("args: "))
            .map(str::to_owned)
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
    let (thread, activity) = e.launch("hi").await;
    assert_eq!(activity, ThreadActivity::Idle);
    // The model Muse reports as its default, and that model's default effort.
    assert_eq!(
        e.last_text(&thread),
        "echo: hi [model=muse-spark-1.3 effort=medium turns=1 roots=1]"
    );
    let view = e.ochre.read_thread(&thread).unwrap();
    // Ochre names the session itself with a UUIDv7.
    let session = view.summary.thread.provider_session_id.clone().unwrap();
    assert_eq!(session.len(), 36, "{session}");
    assert_eq!(&session[14..15], "7", "{session}");
    assert_eq!(view.turns[0].status, TurnStatus::Completed);
    let context = view.summary.thread.context.unwrap();
    assert_eq!((context.used, context.window), (1240, Some(1_000_000)));
    // `muse serve` starts as T3 starts it: trusting the workspace, no sandbox flag.
    assert_eq!(e.starts(), ["serve --trust-workspace"]);
    let init = &e.sent("initialize")[0];
    assert_eq!(init["params"]["clientInfo"]["name"], "ochre");
    assert_eq!(
        init["params"]["capabilities"]["requestedCapabilities"][0],
        "sessionMcp"
    );
    assert_eq!(e.sent("initialized").len(), 1);
    let start = &e.sent("session/start")[0]["params"];
    assert_eq!(start["sessionId"], session);
    assert_eq!(start["providerId"], "meta");
    assert_eq!(start["approvalMode"], "promptUnmatched");
    assert_eq!(start["permissionProfile"], ":ask-me");
    assert_eq!(start["modelId"], "muse-spark-1.3");
    // Every command carries a client UUIDv7 command id; the turn's id is its command id.
    let turn = &e.sent("turn/start")[0]["params"];
    assert_eq!(turn["commandId"].as_str().unwrap().len(), 36);
    assert_eq!(turn["ifBusy"], "queue");
    assert_eq!(turn["displayText"], "hi");
    assert_eq!(turn["reasoningEffort"], "medium");
    let parts = turn["input"].as_array().unwrap();
    assert!(
        parts[0]["text"]
            .as_str()
            .unwrap()
            .starts_with("<runtime_info>")
    );
    assert_eq!(parts[1]["text"], "hi");
    // The same process takes the next turn: one start, one model list.
    assert_eq!(e.send(&thread, "again").await, ThreadActivity::Idle);
    assert!(e.last_text(&thread).ends_with("turns=2 roots=1]"));
    assert_eq!(e.sent("session/start").len(), 1);
    assert_eq!(e.sent("model/list").len(), 1);
    assert_eq!(e.starts().len(), 1);
}

#[tokio::test]
async fn a_chosen_model_and_effort_are_what_muse_runs() {
    let e = env().await;
    let (thread, _) = e
        .ochre
        .launch_thread(LaunchThread {
            model: Some("muse-spark-1.3-fast".into()),
            model_options: [("reasoningEffort".to_owned(), "max".to_owned())].into(),
            ..e.request(PermissionMode::Supervised, "go")
        })
        .await
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert!(
        e.last_text(&thread)
            .starts_with("echo: go [model=muse-spark-1.3-fast effort=max"),
        "{}",
        e.last_text(&thread)
    );
    // An effort the model does not offer falls back to its default.
    let (other, _) = e
        .ochre
        .launch_thread(LaunchThread {
            model_options: [("reasoningEffort".to_owned(), "max".to_owned())].into(),
            ..e.request(PermissionMode::Supervised, "go")
        })
        .await
        .unwrap();
    e.ochre.wait(&other, WAIT).await.unwrap();
    assert!(e.last_text(&other).contains("effort=medium"));
}

#[tokio::test]
async fn the_model_picker_lists_muses_models_with_reasoning_options() {
    let e = env().await;
    let _ = e.ochre.models(ProviderKind::Muse);
    let mut models = vec![];
    for _ in 0..200 {
        models = e.ochre.models(ProviderKind::Muse);
        if !models.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        models
            .iter()
            .map(|m| (m.slug.as_str(), m.name.as_str(), m.default))
            .collect::<Vec<_>>(),
        [
            ("muse-spark-1.3", "Muse Spark 1.3", true),
            ("muse-spark-1.3-fast", "Muse Spark Fast", false)
        ]
    );
    let first: Vec<_> = models[0]
        .options
        .iter()
        .map(|o| (o.id.as_str(), o.choices.len()))
        .collect();
    assert_eq!(first, [("reasoningEffort", 3)]);
    // A model that reports no variants offers T3's fallback efforts.
    assert_eq!(models[1].options[0].choices.len(), 5);
}

#[tokio::test]
async fn supervised_asks_before_commands_and_a_reject_ends_with_the_agents_answer() {
    let e = env().await;
    let (thread, activity) = e.launch("cmd:cargo test").await;
    assert_eq!(activity, ThreadActivity::WaitingOnRequest);
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    let RequestKind::ToolApproval {
        tool_name,
        input,
        session_grant,
    } = &request.kind
    else {
        panic!("{:?}", request.kind);
    };
    assert_eq!(tool_name, "Bash");
    assert_eq!(input["command"], "cargo test");
    // Muse offers an "allow for the session" choice, so Ochre offers it too.
    assert!(session_grant);
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    let decide = &e.sent("approval/decide")[0]["params"];
    assert_eq!(decide["choiceId"], "allow_once");
    assert_eq!(
        decide["requirementId"]["approvalId"],
        decide["approvalId"].clone()
    );
    let tools = e.tools(&thread);
    assert_eq!(
        (tools[0].0.as_str(), tools[0].2.as_deref(), tools[0].3),
        ("Bash", Some("ran: cargo test"), false)
    );
    assert_eq!(e.last_text(&thread), "DONE");

    e.ochre.send(&thread, "cmd:rm -rf x").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    e.answer(
        &thread,
        RequestDecision::Deny {
            message: Some("no".into()),
        },
    )
    .await;
    let decide = e.sent("approval/decide").pop().unwrap();
    // A shell approval offers no "denied": a decline is its abort, carrying the user's words.
    assert_eq!(decide["params"]["choiceId"], "abort");
    assert_eq!(decide["params"]["feedback"], "no");
    assert_eq!(e.last_text(&thread), "REJECTED");
    assert_eq!(e.last_turn(&thread).status, TurnStatus::Completed);
}

#[tokio::test]
async fn allowing_for_the_session_picks_musess_session_choice() {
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
        e.sent("approval/decide")[0]["params"]["choiceId"],
        "allow_session"
    );
}

#[tokio::test]
async fn full_access_never_asks_and_starts_muse_without_its_sandbox() {
    let e = env().await;
    let (thread, activity) = e.launch_in(PermissionMode::FullAccess, "cmd:ls").await;
    assert_eq!(activity, ThreadActivity::Idle);
    assert!(e.ochre.pending_requests(Some(&thread)).is_empty());
    assert_eq!(e.last_text(&thread), "DONE");
    assert_eq!(e.starts(), ["serve --trust-workspace --disable-sandbox"]);
    let start = &e.sent("session/start")[0]["params"];
    assert_eq!(start["approvalMode"], "allowAll");
    assert_eq!(start["permissionProfile"], ":unrestricted");
}

#[tokio::test]
async fn muse_has_two_permission_modes() {
    let e = env().await;
    // Accept edits is not offered: a thread that has it runs Supervised.
    let (thread, activity) = e.launch_in(PermissionMode::AcceptEdits, "cmd:ls").await;
    assert_eq!(activity, ThreadActivity::WaitingOnRequest);
    assert_eq!(e.starts(), ["serve --trust-workspace"]);
    let _ = thread;
}

#[tokio::test]
async fn muse_writes_files_after_approval_and_the_turn_is_checkpointed() {
    let e = env().await;
    let file = e.repo.join("out.txt");
    let (thread, activity) = e.launch("write:out.txt=hello").await;
    assert_eq!(activity, ThreadActivity::WaitingOnRequest);
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    let RequestKind::ToolApproval { tool_name, .. } = &request.kind else {
        panic!("{:?}", request.kind);
    };
    assert_eq!(tool_name, "Write");
    e.answer(&thread, RequestDecision::Allow).await;
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello");
    let write = e
        .tools(&thread)
        .into_iter()
        .find(|t| t.0 == "Write")
        .unwrap();
    assert_eq!(write.1["content"], "hello");
    assert_eq!(write.1["file_path"], "out.txt");
    // The turn's snapshots capture what Muse changed, as for any provider.
    let turn = loop {
        let turn = e.last_turn(&thread);
        if turn.checkpoint_after.is_some() {
            break turn;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert!(turn.checkpoint_before.is_some());
    let files = e.ochre.diff(&thread, Some(&turn.id), false).await.unwrap();
    assert_eq!(
        files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        ["out.txt"]
    );
}

#[tokio::test]
async fn questions_become_cards_and_answers_go_back_by_label() {
    let e = env().await;
    let (thread, activity) = e.launch("ask").await;
    assert_eq!(activity, ThreadActivity::WaitingOnRequest);
    let request = e.ochre.pending_requests(Some(&thread)).pop().unwrap();
    let RequestKind::Questions { questions } = &request.kind else {
        panic!("{:?}", request.kind);
    };
    assert_eq!(questions[0].question, "Pick a colour?");
    assert_eq!(questions[0].header, "Colour");
    assert_eq!(
        questions[0]
            .options
            .iter()
            .map(|o| o.label.as_str())
            .collect::<Vec<_>>(),
        ["Red", "Blue"]
    );
    assert_eq!(questions[0].options[1].description, "Blue");
    assert!(!questions[0].multi_select);
    e.answer(
        &thread,
        RequestDecision::Answer {
            answers: [("Pick a colour?".to_owned(), "Blue".to_owned())].into(),
        },
    )
    .await;
    let answer = &e.sent("userInput/answer")[0]["params"]["answers"][0];
    assert_eq!(answer["questionId"], "q1");
    assert_eq!(answer["selectedLabel"], "Blue");

    // Several choices go by label; what is not an option is a note.
    e.ochre.send(&thread, "askmulti").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    e.answer(
        &thread,
        RequestDecision::Answer {
            answers: [("Pick a colour?".to_owned(), "Red, Blue, teal".to_owned())].into(),
        },
    )
    .await;
    let answer = &e.sent("userInput/answer")[1]["params"]["answers"][0];
    assert_eq!(answer["selectedLabels"], serde_json::json!(["Red", "Blue"]));
    assert_eq!(answer["note"], "teal");

    // A free-text answer to a single-choice question.
    e.ochre.send(&thread, "ask").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    e.answer(
        &thread,
        RequestDecision::Answer {
            answers: [("Pick a colour?".to_owned(), "purple".to_owned())].into(),
        },
    )
    .await;
    assert_eq!(
        e.sent("userInput/answer")[2]["params"]["answers"][0]["freeText"],
        "purple"
    );
}

#[tokio::test]
async fn reasoning_plans_tools_and_retries_show_as_rows() {
    let e = env().await;
    let (thread, _) = e.launch("reason").await;
    assert!(e.ochre.read(|s| s.items_of(&thread).any(
        |i| matches!(&i.kind, ItemKind::Reasoning { text } if text == "Thinking it through")
    )));
    e.send(&thread, "todo").await;
    let plan = e
        .tools(&thread)
        .into_iter()
        .find(|t| t.0 == "update_plan")
        .unwrap();
    assert_eq!(plan.2.as_deref(), Some("[x] Plan\n[~] Build"));
    e.send(&thread, "web").await;
    let web = e
        .tools(&thread)
        .into_iter()
        .find(|t| t.0 == "WebSearch")
        .unwrap();
    assert_eq!(web.1["query"], "rust news");
    e.send(&thread, "retry").await;
    let notices = e.notices(&thread);
    assert_eq!(notices.len(), 1, "{notices:?}");
    // The row opened as a retry and ended once the model answered.
    assert_eq!(notices[0].0, "Retried");
    assert!(notices[0].1.contains("HTTP 503"), "{notices:?}");
    assert_eq!(e.last_text(&thread), "recovered");
}

#[tokio::test]
async fn subagents_and_workflows_are_recorded() {
    let e = env().await;
    let (thread, _) = e.launch("agent").await;
    assert_eq!(e.last_text(&thread), "delegated");
    let children = e.ochre.read(|s| {
        s.threads
            .values()
            .filter(|t| t.provider_subagent.is_some())
            .map(|t| t.id.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(children.len(), 1);
    assert_eq!(e.last_text(&children[0]), "hi from the subagent");
    e.send(&thread, "workflow").await;
    let workflow = e
        .tools(&thread)
        .into_iter()
        .find(|t| t.0 == "Workflow")
        .unwrap();
    assert_eq!(
        workflow.2.as_deref(),
        Some("ping: completed\npong: completed")
    );
}

#[tokio::test]
async fn failures_end_the_turn_failed_and_a_usage_limit_is_recorded() {
    let e = env().await;
    let (thread, _) = e.launch("fail").await;
    assert_eq!(
        e.last_turn(&thread).status,
        TurnStatus::Failed {
            message: "the model broke".into()
        }
    );
    // The same process is still good for the next message.
    e.send(&thread, "ok").await;
    assert_eq!(e.last_turn(&thread).status, TurnStatus::Completed);
    e.send(&thread, "limit").await;
    let TurnStatus::Failed { message } = e.last_turn(&thread).status else {
        panic!("{:?}", e.last_turn(&thread).status);
    };
    assert!(message.contains("429"), "{message}");
    let view = e.ochre.read_thread(&thread).unwrap();
    let limit = view.summary.thread.usage_limit.clone().unwrap();
    assert_eq!(limit.label, "Muse Code");
    assert!(limit.reset_at.is_some());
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
    e.until("the turn", |e| !e.sent("turn/start").is_empty())
        .await;
    e.ochre.interrupt(&thread).await.unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    assert_eq!(e.last_turn(&thread).status, TurnStatus::Interrupted);
    e.until("the interrupt", |e| !e.sent("turn/interrupt").is_empty())
        .await;
    let started = e.sent("turn/start")[0]["params"]["commandId"].clone();
    assert_eq!(e.sent("turn/interrupt")[0]["params"]["turnId"], started);

    e.ochre.send(&thread, "hang").await.unwrap();
    e.until("the second hang", |e| e.sent("turn/start").len() == 2)
        .await;
    e.ochre.steer(&thread, "go left").await.unwrap();
    assert_eq!(
        e.ochre.wait(&thread, WAIT).await.unwrap(),
        ThreadActivity::Idle
    );
    assert_eq!(e.last_text(&thread), "steered: go left");
    let steer = &e.sent("turn/steer")[0]["params"];
    assert_eq!(
        steer["expectedTurnId"],
        e.sent("turn/start")[1]["params"]["commandId"]
    );
    assert_eq!(steer["input"][0]["text"], "go left");
}

#[tokio::test]
async fn compact_runs_musess_compaction_and_a_noop_fails_the_turn() {
    let e = env().await;
    let (thread, _) = e.launch("hi").await;
    e.send(&thread, "/compact").await;
    assert_eq!(e.last_turn(&thread).status, TurnStatus::Completed);
    let compaction = e.ochre.read(|s| {
        s.items_of(&thread).find_map(|i| match &i.kind {
            ItemKind::Compaction {
                before,
                running,
                failed,
                ..
            } => Some((*before, *running, failed.clone())),
            _ => None,
        })
    });
    assert_eq!(compaction, Some((Some(1240), false, None)));
    assert_eq!(e.sent("session/compact").len(), 1);
    assert_eq!(e.sent("turn/start").len(), 1);

    let e = env_with(&[("OCHRE_FAKE_MUSE_COMPACT_NOOP", "1")], &[]).await;
    let (thread, _) = e.launch("hi").await;
    e.send(&thread, "/compact").await;
    assert_eq!(
        e.last_turn(&thread).status,
        TurnStatus::Failed {
            message: "Nothing to compact yet.".into()
        }
    );
}

#[tokio::test]
async fn a_new_session_process_resumes_the_saved_session_and_a_missing_one_starts_fresh() {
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
    // A settings change ends the process, so the next turn resumes the session.
    e.ochre
        .set_thread_settings(
            &thread,
            None,
            Default::default(),
            PermissionMode::FullAccess,
        )
        .await
        .unwrap();
    e.send(&thread, "two").await;
    assert!(
        e.last_text(&thread).contains("turns=2"),
        "{}",
        e.last_text(&thread)
    );
    let resume = &e.sent("session/resume")[0]["params"];
    assert_eq!(resume["sessionId"], session);
    assert_eq!(resume["excludeItems"], true);
    assert_eq!(resume["permissionProfile"], ":unrestricted");
    // The mode is set again on resume, as T3 does.
    assert_eq!(
        e.sent("session/setApprovalMode")[0]["params"]["mode"],
        "allowAll"
    );
    assert_eq!(e.starts().len(), 2);

    // The saved session disappears: the turn fails, the next message starts a fresh one.
    std::fs::remove_file(
        e.scratch
            .path()
            .join("home")
            .join("sessions")
            .join(format!("{session}.json")),
    )
    .unwrap();
    e.ochre
        .set_thread_settings(
            &thread,
            None,
            Default::default(),
            PermissionMode::Supervised,
        )
        .await
        .unwrap();
    e.ochre.send(&thread, "three").await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    let TurnStatus::Failed { message } = e.last_turn(&thread).status else {
        panic!("{:?}", e.last_turn(&thread).status);
    };
    assert!(message.contains("gone"), "{message}");
    e.send(&thread, "four").await;
    assert_eq!(e.last_turn(&thread).status, TurnStatus::Completed);
}

#[tokio::test]
async fn ochres_mcp_server_goes_in_as_an_optional_session_server() {
    let e = env().await;
    e.ochre.set_mcp_port(4321);
    let (thread, _) = e.launch("hi").await;
    let servers = &e.sent("session/start")[0]["params"]["config"]["mcpServers"]["ochre"];
    assert_eq!(servers["transport"], "streamableHttp");
    assert_eq!(servers["mode"], "optional");
    assert!(
        servers["url"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1")
    );
    assert!(
        servers["headers"]["Authorization"]
            .as_str()
            .unwrap()
            .starts_with("Bearer ")
    );
    // Its instructions lead the turn, after the runtime line.
    let first = e.sent("turn/start")[0]["params"]["input"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(first.contains("## Ochre"), "{first}");
    let _ = thread;
}

/// What Muse was told stays in its history: again only when that was summarized, or when the turn
/// that told it did not finish.
#[tokio::test]
async fn ochres_instructions_go_once_and_again_after_a_compaction() {
    let e = env().await;
    e.ochre.set_mcp_port(4321);
    let (thread, _) = e.launch("fail").await;
    for prompt in ["one", "two", "/compact", "three", "four"] {
        e.send(&thread, prompt).await;
    }
    let told: Vec<bool> = e
        .sent("turn/start")
        .iter()
        .map(|t| {
            let first = t["params"]["input"][0]["text"].as_str().unwrap();
            assert!(first.starts_with("<runtime_info>"), "every turn: {first}");
            first.contains("## Ochre")
        })
        .collect();
    assert_eq!(told, [true, true, false, true, false]);
}

#[tokio::test]
async fn a_muse_without_session_mcp_cannot_take_ochres_server() {
    let e = env_with(&[("OCHRE_FAKE_MUSE_NO_MCP", "1")], &[]).await;
    e.ochre.set_mcp_port(4321);
    let (thread, _) = e.launch("hi").await;
    let TurnStatus::Failed { message } = e.last_turn(&thread).status else {
        panic!("{:?}", e.last_turn(&thread).status);
    };
    assert!(message.contains("session MCP"), "{message}");
}

#[tokio::test]
async fn a_refused_turn_start_is_sent_again_with_the_same_command_id() {
    let e = env_with(&[("OCHRE_FAKE_MUSE_OVERLOAD", "1")], &[]).await;
    let (thread, _) = e.launch("hi").await;
    assert_eq!(e.last_turn(&thread).status, TurnStatus::Completed);
    let starts = e.sent("turn/start");
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[0]["params"], starts[1]["params"]);
}

#[tokio::test]
async fn muse_starts_a_turn_of_its_own_and_it_becomes_a_turn_of_the_thread() {
    let e = env().await;
    let (thread, _) = e.launch("wake").await;
    e.until("the woken turn", |e| {
        e.texts(&thread).iter().any(|t| t == "woke")
    })
    .await;
    e.until("it ends", |e| {
        matches!(e.last_turn(&thread).status, TurnStatus::Completed)
    })
    .await;
    assert_eq!(e.ochre.read_thread(&thread).unwrap().turns.len(), 2);
}

#[tokio::test]
async fn launch_arguments_come_first_and_the_environment_drops_the_inherited_api_key() {
    let e = env_with(&[("META_API_KEY", "from-settings")], &["--profile", "work"]).await;
    let (thread, _) = e.launch("env").await;
    let text = e.last_text(&thread);
    // The provider's own environment setting wins; Muse never self-updates under Ochre.
    assert!(text.contains("META_API_KEY=from-settings"), "{text}");
    assert!(text.contains("MUSE_NO_AUTO_UPDATE=1"), "{text}");
    assert_eq!(e.starts(), ["--profile work serve --trust-workspace"]);
}

#[tokio::test]
async fn text_generation_runs_a_read_only_host_and_reads_the_last_message() {
    let dir = ochre_testdir::tempdir().unwrap();
    let env = vec![
        (
            "OCHRE_FAKE_MUSE_LOG".to_owned(),
            dir.path().join("log.txt").display().to_string(),
        ),
        (
            "OCHRE_FAKE_MUSE_HOME".to_owned(),
            dir.path().join("home").display().to_string(),
        ),
        (
            "OCHRE_FAKE_MUSE_REPLY".to_owned(),
            r#"{"title":"A Muse title"}"#.to_owned(),
        ),
    ];
    let reply = ochre_engine::textgen::generate_by(
        ochre_engine::textgen::Writer::Muse,
        Path::new(env!("CARGO_BIN_EXE_ochre-fake-muse")),
        &[],
        &env,
        dir.path(),
        "name it",
        &serde_json::json!({ "type": "object" }),
        "default",
        Duration::from_secs(30),
    )
    .await
    .unwrap();
    assert_eq!(reply["title"], "A Muse title");
    let logged = std::fs::read_to_string(dir.path().join("log.txt")).unwrap();
    // No shell, no writes; approvals are denied; the catalog's default model at low effort.
    assert!(
        logged.contains("serve --disable-shell --disable-write"),
        "{logged}"
    );
    assert!(logged.contains("denyUnmatched"), "{logged}");
    assert!(logged.contains(r#""modelId":"muse-spark-1.3""#), "{logged}");
    assert!(logged.contains(r#""reasoningEffort":"low""#), "{logged}");
    assert!(logged.contains("Return only a JSON object"), "{logged}");
}
