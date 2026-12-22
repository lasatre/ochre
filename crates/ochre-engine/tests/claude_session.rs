//! What can go wrong between a thread and its Claude Code process: a crash, a conversation that
//! is gone, steers nobody read, turns Claude starts itself, a launcher script, changed settings.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::{Config, LaunchThread, Ochre};
use std::path::PathBuf;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(60);

struct Env {
    ochre: Ochre,
    project: ProjectId,
    dirs: (tempfile::TempDir, tempfile::TempDir),
}

async fn env() -> Env {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["commit", "-q", "--allow-empty", "-m", "init"],
    ] {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(repo.path())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }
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
    Env {
        ochre,
        project,
        dirs: (home, repo),
    }
}

impl Env {
    /// Changes what the next Claude process is started with.
    fn claude(&self, change: impl FnOnce(&mut ochre_engine::settings::ProviderSettings)) {
        let mut settings = self.ochre.settings();
        let mut claude = settings.provider(ProviderKind::ClaudeCode);
        change(&mut claude);
        settings.providers.insert(ProviderKind::ClaudeCode, claude);
        self.ochre.update_settings(settings).unwrap();
    }

    async fn start(&self, prompt: &str, model: Option<&str>) -> ThreadId {
        self.ochre
            .launch_thread(LaunchThread {
                project_id: self.project.clone(),
                title: String::new(),
                provider: ProviderKind::ClaudeCode,
                provider_instance: None,
                model: model.map(str::to_owned),
                model_options: Default::default(),
                permission_mode: PermissionMode::Supervised,
                prompt: Some(prompt.into()),
                delegated_from: None,
            })
            .await
            .unwrap()
            .0
    }

    async fn idle(&self, thread: &ThreadId) {
        let activity = self.ochre.wait(thread, Duration::from_secs(20)).await;
        assert!(
            matches!(activity, Ok(ThreadActivity::Idle)),
            "{activity:?}: {:?}",
            self.turns(thread)
        );
    }

    async fn launch(&self, prompt: &str) -> ThreadId {
        let thread = self.start(prompt, None).await;
        self.idle(&thread).await;
        thread
    }

    async fn send(&self, thread: &ThreadId, prompt: &str) {
        self.ochre.send(thread, prompt).await.unwrap();
        self.idle(thread).await;
    }

    async fn until<T>(&self, what: &str, found: impl Fn(&State) -> Option<T>) -> T {
        let deadline = std::time::Instant::now() + WAIT;
        loop {
            if let Some(found) = self.ochre.read(&found) {
                return found;
            }
            assert!(std::time::Instant::now() < deadline, "never: {what}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn until_running(&self, thread: &ThreadId) {
        self.until("a running turn", |s| {
            s.open_turn(thread)
                .filter(|t| t.status == TurnStatus::Running)
                .map(|_| ())
        })
        .await;
        // The prompt is on its way; the fake answers the steer only once it read it.
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    fn turns(&self, thread: &ThreadId) -> Vec<Turn> {
        self.ochre.read(|s| s.turns_of(thread).cloned().collect())
    }

    fn thread(&self, thread: &ThreadId) -> Thread {
        self.ochre.read(|s| s.threads[thread].clone())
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

    fn notices(&self, thread: &ThreadId) -> Vec<String> {
        self.ochre.read(|s| {
            s.items_of(thread)
                .filter_map(|i| match &i.kind {
                    ItemKind::Notice { message, .. } => Some(message.clone()),
                    _ => None,
                })
                .collect()
        })
    }

    /// Records the arguments of every process started from here on.
    fn log_args(&self) -> PathBuf {
        let log = self.dirs.0.path().join("claude-args.jsonl");
        let value = log.to_string_lossy().into_owned();
        self.claude(|c| {
            c.env.insert("OCHRE_FAKE_CLAUDE_ARGS_LOG".into(), value);
        });
        log
    }
}

fn logged(log: &std::path::Path) -> Vec<Vec<String>> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str::<Vec<String>>(l).unwrap())
        // Not the probe for the slash commands.
        .filter(|args| args.iter().any(|a| a == "--replay-user-messages"))
        .collect()
}

fn value_of(args: &[String], flag: &str) -> Option<String> {
    let at = args.iter().position(|a| a == flag)?;
    args.get(at + 1).cloned()
}

#[tokio::test]
async fn a_steer_claude_never_read_does_not_outlive_a_stop() {
    let e = env().await;
    let thread = e.start("hang", None).await;
    e.until_running(&thread).await;
    e.ochre.steer(&thread, "are you there?").await.unwrap();
    e.ochre.interrupt(&thread).await.unwrap();
    e.send(&thread, "after").await;
    assert_eq!(e.last_text(&thread), "echo: after [resume-at=none]");
    // Withdrawn from Claude Code too, so it is not answered as a turn of its own later.
    assert!(!e.texts(&thread).iter().any(|t| t.contains("are you there")));
    assert_eq!(e.turns(&thread).len(), 2);
}

#[tokio::test]
async fn a_steer_claude_never_read_does_not_outlive_its_process() {
    let e = env().await;
    let thread = e.start("die-steered", None).await;
    e.until_running(&thread).await;
    e.ochre.steer(&thread, "are you there?").await.unwrap();
    e.idle(&thread).await;
    assert!(matches!(
        e.turns(&thread)[0].status,
        TurnStatus::Failed { .. }
    ));
    e.send(&thread, "after").await;
    assert_eq!(e.last_text(&thread), "echo: after [resume-at=none]");
}

/// Both ways Claude Code says it: as a `result` error, and only on stderr as it exits.
#[tokio::test]
async fn a_thread_whose_conversation_is_gone_goes_on_with_its_history() {
    for how in ["result", "stderr"] {
        let e = env().await;
        let thread = e.launch("fix the parser").await;
        let session = e.thread(&thread).provider_session_id;
        assert!(session.is_some());
        e.claude(|c| {
            c.env.insert("OCHRE_FAKE_CLAUDE_LOST".into(), how.into());
        });
        // A new process has to resume the conversation.
        e.ochre
            .set_thread_settings(&thread, None, Default::default(), PermissionMode::Plan)
            .await
            .unwrap();
        e.send(&thread, "again").await;
        let failed = e.turns(&thread).pop().unwrap().status;
        assert!(
            matches!(&failed, TurnStatus::Failed { message }
                if message.starts_with("Claude Code no longer has this conversation.")),
            "{how}: {failed:?}"
        );
        e.send(&thread, "again").await;
        let said = e.last_text(&thread);
        assert!(said.contains("fix the parser"), "{how}: {said}");
        assert!(said.contains("User message:\nagain"), "{how}: {said}");
        assert_ne!(e.thread(&thread).provider_session_id, session);
        // The new conversation is resumed as usual.
        e.send(&thread, "once more").await;
        assert_eq!(e.last_text(&thread), "echo: once more [resume-at=none]");
    }
}

#[tokio::test]
async fn what_claude_does_by_itself_after_a_turn_is_a_turn() {
    let e = env().await;
    let thread = e.launch("later:300").await;
    assert_eq!(e.last_text(&thread), "started it");
    let wake = e
        .until("the turn Claude started", |s| {
            let turn = s.turns_of(&thread).nth(1)?;
            (!turn.status.is_open() && turn.checkpoint_after.is_some()).then(|| turn.clone())
        })
        .await;
    assert_eq!(wake.status, TurnStatus::Completed);
    assert!(wake.continuation && wake.checkpoint_before.is_some());
    assert_eq!(e.last_text(&thread), "the build finished");
    e.send(&thread, "thanks").await;
    assert_eq!(e.last_text(&thread), "echo: thanks [resume-at=none]");
    assert_eq!(e.turns(&thread).len(), 3);
}

async fn until_wake(e: &Env, thread: &ThreadId) {
    e.until("the turn Claude started", |s| {
        s.turns_of(thread)
            .nth(1)
            .filter(|t| t.status == TurnStatus::Running)
            .map(|_| ())
    })
    .await;
}

#[tokio::test]
async fn a_message_sent_while_claude_works_by_itself_is_answered() {
    let e = env().await;
    let thread = e.launch("later:300:1500").await;
    until_wake(&e, &thread).await;
    e.send(&thread, "thanks").await;
    assert_eq!(e.last_text(&thread), "echo: thanks [resume-at=none]");
    let turns = e.turns(&thread);
    assert_eq!(turns.len(), 3);
    assert!(turns.iter().all(|t| t.status == TurnStatus::Completed));

    let thread = e.launch("later:300:hang").await;
    until_wake(&e, &thread).await;
    e.ochre.interrupt(&thread).await.unwrap();
    e.send(&thread, "after").await;
    assert_eq!(e.last_text(&thread), "echo: after [resume-at=none]");
}

fn pending(s: &State, thread: &ThreadId) -> Option<Request> {
    s.pending_requests(Some(thread)).next().cloned()
}

#[tokio::test]
async fn a_background_agents_question_after_the_turn_is_asked() {
    let e = env().await;
    let thread = e.launch("later-ask").await;
    let request = e.until("the request", |s| pending(s, &thread)).await;
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    e.idle(&thread).await;
    assert_eq!(e.last_text(&thread), "the agent was allowed");

    // Stopping it answers the agent, and the next message is not left waiting for a result.
    let thread = e.launch("later-ask").await;
    e.until("the request", |s| pending(s, &thread)).await;
    e.ochre.interrupt(&thread).await.unwrap();
    e.until("the refusal", |s| {
        s.items_of(&thread)
            .any(|i| matches!(&i.kind, ItemKind::AssistantText { text } if text == "the agent was denied"))
            .then_some(())
    })
    .await;
    e.idle(&thread).await;
    e.send(&thread, "after").await;
    assert_eq!(e.last_text(&thread), "echo: after [resume-at=none]");
}

#[tokio::test]
async fn the_thread_follows_the_model_claude_code_switched_to() {
    let e = env().await;
    let log = e.log_args();
    let thread = e.start("fallback", Some("opus-5.5")).await;
    e.idle(&thread).await;
    assert_eq!(
        e.thread(&thread).model.as_deref(),
        Some("claude-sonnet-5-5")
    );
    assert_eq!(e.notices(&thread), ["Switched to Sonnet 5.5."]);
    // A process started after a crash uses it too.
    e.send(&thread, "die").await;
    e.send(&thread, "again").await;
    let models: Vec<_> = logged(&log)
        .iter()
        .map(|a| value_of(a, "--model").unwrap())
        .collect();
    assert_eq!(models, ["opus-5.5", "claude-sonnet-5-5"]);

    // The organization allows another model than the pick.
    let thread = e.start("restricted", Some("claude-opus-5-5")).await;
    e.idle(&thread).await;
    assert_eq!(e.thread(&thread).model.as_deref(), Some("claude-haiku-5-5"));
    // A fallback for a side request leaves the thread's model, and so does another model's.
    for prompt in ["fallback:local", "fallback:other"] {
        let thread = e.start(prompt, Some("claude-opus-5-5")).await;
        e.idle(&thread).await;
        assert_eq!(e.thread(&thread).model.as_deref(), Some("claude-opus-5-5"));
    }
}

#[tokio::test]
async fn an_open_thread_gets_changed_mcp_servers_with_its_next_message() {
    let e = env().await;
    let log = e.log_args();
    let docs = |url: &str| {
        let server = serde_json::json!({ "url": url });
        e.ochre
            .mcp_server_update(None, "docs", Some(&server))
            .unwrap();
    };
    let thread = e.launch("hello").await;
    let session = e.thread(&thread).provider_session_id;
    e.send(&thread, "unchanged").await;
    assert_eq!(logged(&log).len(), 1, "the same process");

    docs("https://docs.example/mcp");
    e.send(&thread, "again").await;
    assert_eq!(e.last_text(&thread), "echo: again [resume-at=none]");
    let runs = logged(&log);
    assert_eq!(runs.len(), 2);
    assert!(
        value_of(&runs[1], "--mcp-config")
            .unwrap()
            .contains("https://docs.example/mcp")
    );
    assert_eq!(value_of(&runs[1], "--resume"), session);
    assert_eq!(e.thread(&thread).provider_session_id, session);

    // A process with a background task keeps running; the change waits for it.
    e.send(&thread, "task:start").await;
    docs("https://docs.example/v2");
    e.send(&thread, "again").await;
    assert_eq!(logged(&log).len(), 2, "the task's process stays");
    e.send(&thread, "task:finish").await;
    e.send(&thread, "again").await;
    let runs = logged(&log);
    assert_eq!(runs.len(), 3);
    assert!(value_of(&runs[2], "--mcp-config").unwrap().contains("/v2"));
}

/// `claude.cmd` as npm installs it, with arguments `cmd.exe` would act on.
#[cfg(windows)]
#[tokio::test]
async fn claude_installed_as_an_npm_launcher_starts() {
    let e = env().await;
    let log = e.log_args();
    let npm = e.dirs.0.path().join("npm & co");
    let exe = npm.join(r"node_modules\@anthropic-ai\claude-code\bin\claude.exe");
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_ochre-fake-claude"), &exe).unwrap();
    let launcher = npm.join("claude.cmd");
    std::fs::write(
        &launcher,
        "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\"%dp0%\\node_modules\\@anthropic-ai\\claude-code\\bin\\claude.exe\"   %*\r\n",
    )
    .unwrap();
    let hostile = "\" & echo pwned > pwned.txt & rem %PATH%\n^| \\\"";
    e.claude(|c| {
        c.binary = Some(launcher);
        c.args = vec!["--note".into(), hostile.into()];
    });
    let thread = e.launch("hello").await;
    assert_eq!(e.last_text(&thread), "echo: hello [resume-at=none]");
    let args = &logged(&log)[0];
    assert_eq!(value_of(args, "--note").as_deref(), Some(hostile));
    assert!(!e.dirs.1.path().join("pwned.txt").exists());
}

/// T3 #33737: the provider refuses the resumed turn too, naming the reset that just passed.
#[tokio::test]
async fn a_resume_refused_right_after_the_reset_waits_before_the_next() {
    let e = env().await;
    let mut settings = e.ochre.settings();
    settings.auto_resume_limited = true;
    e.ochre.update_settings(settings).unwrap();
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as Millis
    };
    // Long enough for the first turn to be refused before it on a busy machine.
    let reset = now() / 1000 + 10;
    e.claude(|c| {
        c.env
            .insert("OCHRE_FAKE_CLAUDE_LIMIT_UNTIL".into(), reset.to_string());
    });
    let thread = e.launch("hello").await;
    assert_eq!(
        e.thread(&thread).usage_limit.unwrap().reset_at,
        Some(reset * 1000)
    );
    e.until("the resumed turn's refusal", |s| {
        s.turns_of(&thread)
            .nth(1)
            .filter(|t| !t.status.is_open())
            .map(|_| ())
    })
    .await;
    tokio::time::sleep(Duration::from_secs(4)).await;
    let turns = e.turns(&thread).len();
    assert_eq!(turns, 2, "resent at once");
    let limit = e.thread(&thread).usage_limit.unwrap();
    assert!(limit.auto_resume);
    let wait = limit.reset_at.unwrap() - now();
    assert!((100_000..=120_000).contains(&wait), "{wait}");
}
