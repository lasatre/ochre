//! What can go wrong between a thread and its Claude Code process: a crash, a conversation that
//! is gone, steers nobody read, turns Claude starts itself, a launcher script, changed settings.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::{Config, LaunchThread, Ochre};
use std::path::PathBuf;
use std::time::Duration;

#[path = "claude_session/background.rs"]
mod background;
#[path = "claude_session/goals.rs"]
mod goals;
#[path = "claude_session/settings.rs"]
mod settings;
#[path = "claude_session/steers.rs"]
mod steers;

const WAIT: Duration = Duration::from_secs(60);

struct Env {
    ochre: Ochre,
    project: ProjectId,
    dirs: (ochre_testdir::TempDir, ochre_testdir::TempDir),
}

async fn open(home: &std::path::Path) -> Ochre {
    Ochre::open(Config {
        home: home.to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: None,
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap()
}

async fn env() -> Env {
    let home = ochre_testdir::tempdir().unwrap();
    let repo = ochre_testdir::tempdir().unwrap();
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
    let ochre = open(home.path()).await;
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
        e.ochre.disconnect_session(&thread).await.unwrap();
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
    // The question can come before anyone sees the turn end.
    let thread = e.start("later-ask", None).await;
    let request = e.until("the request", |s| pending(s, &thread)).await;
    e.ochre
        .respond(&request.id, RequestDecision::Allow)
        .await
        .unwrap();
    e.idle(&thread).await;
    assert_eq!(e.last_text(&thread), "the agent was allowed");

    // Stopping it answers the agent, and the next message is not left waiting for a result.
    let thread = e.start("later-ask", None).await;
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
    ochre_testdir::copy_program(env!("CARGO_BIN_EXE_ochre-fake-claude"), &exe).unwrap();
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

impl Env {
    /// Gives the thread a folder of its own, which Ochre cannot put back when it goes.
    async fn own_folder(&self, thread: &ThreadId) -> PathBuf {
        let own = self.dirs.0.path().join(format!("own-{thread}"));
        std::fs::create_dir(&own).unwrap();
        let path = own.to_string_lossy().into_owned();
        let target = ochre_wire::threads::WorkspaceTarget::Directory { path };
        self.ochre
            .move_thread_workspace(thread, target)
            .await
            .unwrap();
        own
    }

    async fn resume(&self, thread: &ThreadId) {
        self.ochre.resume_queue(thread).await.unwrap();
        self.idle(thread).await;
    }

    fn unsent(&self, thread: &ThreadId) -> Option<TurnId> {
        self.ochre
            .read(|s| s.unsent_turn(thread).map(|m| m.turn.id.clone()))
    }
}

/// A process that has just ended may hold its folder a moment longer.
async fn remove(folder: &std::path::Path) {
    let deadline = std::time::Instant::now() + WAIT;
    while let Err(e) = std::fs::remove_dir_all(folder) {
        assert!(std::time::Instant::now() < deadline, "{e}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// T3 #62600: the old process may still be writing the conversation the new one resumes.
#[cfg(windows)]
#[tokio::test]
async fn a_new_process_waits_until_the_old_one_of_its_conversation_is_gone() {
    let e = env().await;
    let both = e.dirs.0.path().join("both.jsonl");
    let log = e.log_args();
    e.claude(|c| {
        let value = both.to_string_lossy().into_owned();
        c.env.insert("OCHRE_FAKE_CLAUDE_WRITERS".into(), value);
        c.env
            .insert("OCHRE_FAKE_CLAUDE_LINGER".into(), "3000".into());
    });
    let thread = e.launch("hello").await;
    let server = serde_json::json!({ "url": "https://docs.example/mcp" });
    e.ochre
        .mcp_server_update(None, "docs", Some(&server))
        .unwrap();
    // The session closes its process for this message, and is let go while that one lingers.
    e.ochre.send(&thread, "again").await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    e.ochre.disconnect_session(&thread).await.unwrap();
    e.idle(&thread).await;
    let started = std::time::Instant::now();
    e.send(&thread, "after").await;
    assert_eq!(e.last_text(&thread), "echo: after [resume-at=none]");
    assert!(logged(&log).len() >= 2);
    let overlaps = std::fs::read_to_string(&both).unwrap_or_default();
    assert_eq!(overlaps, "", "after {:?}", started.elapsed());
    // Nobody waits for a process that is gone.
    let started = std::time::Instant::now();
    e.ochre.disconnect_session(&thread).await.unwrap();
    e.send(&thread, "once more").await;
    assert!(started.elapsed() < Duration::from_secs(8));
    assert_eq!(std::fs::read_to_string(&both).unwrap_or_default(), "");
}

/// T3 #63367: without a notice nobody learns of it in the thread that was to receive it.
#[tokio::test]
async fn a_held_message_of_another_session_shows_also_after_the_turn() {
    let e = env().await;
    let thread = e.launch("peer-hold").await;
    e.until("both notices", |s| {
        let notices = s.items_of(&thread);
        (notices
            .filter(|i| matches!(i.kind, ItemKind::Notice { .. }))
            .count()
            >= 2)
            .then_some(())
    })
    .await;
    assert_eq!(
        e.notices(&thread),
        [
            "Cross-session message from Sender thread is held and has not been delivered: the sender runs in a different permission mode.",
            "Cross-session message from Sender thread expired before it was delivered.",
        ]
    );
    assert_eq!(e.turns(&thread).len(), 1);
}

/// T3 #62515, with made-up network tables: a connection dies with its network, so an idle process
/// starts again. One with work of its own stays, and so does one whose network is the same.
#[tokio::test]
async fn an_idle_process_starts_again_after_a_network_change() {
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
    let log = e.log_args();
    let network = Arc::new(Mutex::new(at(1)));
    let read = network.clone();
    e.ochre.watch_network(move || read.lock().unwrap().clone());
    let thread = e.launch("hello").await;
    let session = e.thread(&thread).provider_session_id;
    e.send(&thread, "same network").await;
    assert_eq!(logged(&log).len(), 1);

    *network.lock().unwrap() = at(2);
    e.send(&thread, "elsewhere").await;
    assert_eq!(e.last_text(&thread), "echo: elsewhere [resume-at=none]");
    let runs = logged(&log);
    assert_eq!(runs.len(), 2, "a new process");
    assert_eq!(value_of(&runs[1], "--resume"), session);
    e.send(&thread, "still there").await;
    assert_eq!(logged(&log).len(), 2);

    // Never in the middle of a turn: a steer goes to the process that runs it.
    e.ochre.send(&thread, "slow").await.unwrap();
    e.until_running(&thread).await;
    *network.lock().unwrap() = at(3);
    e.ochre.steer(&thread, "hi").await.unwrap();
    e.idle(&thread).await;
    assert_eq!(e.last_text(&thread), "steered: hi");
    assert_eq!(logged(&log).len(), 2);
    e.send(&thread, "task:start").await;
    assert_eq!(logged(&log).len(), 3, "with the next message");

    // A background task would end with its process.
    *network.lock().unwrap() = at(4);
    e.send(&thread, "again").await;
    e.send(&thread, "task:finish").await;
    e.send(&thread, "again").await;
    assert_eq!(logged(&log).len(), 3);
}

/// The agent dies with an unread steer while messages wait, and their folder goes: the waiting
/// messages go out once each, in order, and neither the steer nor the turn that died does.
#[tokio::test]
async fn a_crash_and_a_missing_folder_neither_lose_nor_repeat_a_message() {
    let e = env().await;
    let thread = e.launch("hello").await;
    let own = e.own_folder(&thread).await;
    e.ochre.send(&thread, "die-steered").await.unwrap();
    e.until_running(&thread).await;
    e.ochre.send(&thread, "one").await.unwrap();
    e.ochre.send(&thread, "two").await.unwrap();
    e.ochre.steer(&thread, "are you there?").await.unwrap();
    e.idle(&thread).await;
    assert_eq!(e.unsent(&thread), None, "the agent had that message");
    remove(&own).await;

    e.resume(&thread).await;
    let turns = e.turns(&thread);
    assert_eq!(e.unsent(&thread), Some(turns[2].id.clone()));
    assert!(turns[3].waiting && turns[3].held);
    std::fs::create_dir(&own).unwrap();
    e.resume(&thread).await;
    e.until("the last message's answer", |s| {
        let done = |t: &Turn| t.status == TurnStatus::Completed;
        s.turns_of(&thread).nth(3).filter(|t| done(t)).map(|_| ())
    })
    .await;
    assert_eq!(
        e.texts(&thread)[1..],
        ["echo: one [resume-at=none]", "echo: two [resume-at=none]"]
    );
    assert_eq!(e.turns(&thread).len(), 4);
}

/// The message found the folder gone, and once it is back the conversation is gone too.
#[tokio::test]
async fn a_message_sent_again_into_a_lost_conversation_is_in_the_next_ones_history() {
    let e = env().await;
    let thread = e.launch("fix the parser").await;
    let own = e.own_folder(&thread).await;
    remove(&own).await;
    e.send(&thread, "and the lexer").await;
    assert!(e.unsent(&thread).is_some());
    e.claude(|c| {
        c.env
            .insert("OCHRE_FAKE_CLAUDE_LOST".into(), "result".into());
    });
    std::fs::create_dir(&own).unwrap();
    e.resume(&thread).await;
    let failed = e.turns(&thread).pop().unwrap().status;
    assert!(
        matches!(&failed, TurnStatus::Failed { message }
            if message.starts_with("Claude Code no longer has this conversation.")),
        "{failed:?}"
    );
    // It reached a session this time, so nothing sends it by itself again.
    e.resume(&thread).await;
    assert_eq!(e.turns(&thread).len(), 2);
    e.send(&thread, "go on").await;
    let said = e.last_text(&thread);
    assert!(said.contains("fix the parser"), "{said}");
    assert_eq!(said.matches("and the lexer").count(), 1, "{said}");
    assert!(said.contains("User message:\ngo on"), "{said}");
}

#[tokio::test]
async fn a_fork_whose_folder_is_gone_still_branches_the_conversation_when_it_is_back() {
    let e = env().await;
    let source = e.launch("hello").await;
    let turn = e.turns(&source).pop().unwrap().id;
    let fork = e.ochre.fork_thread(&source, &turn, "").await.unwrap();
    assert!(e.thread(&fork).provider_fork);
    let own = e.own_folder(&fork).await;
    remove(&own).await;
    e.send(&fork, "after").await;
    assert!(e.thread(&fork).provider_fork, "nothing was branched yet");
    std::fs::create_dir(&own).unwrap();
    e.resume(&fork).await;
    assert_eq!(e.turns(&fork).pop().unwrap().status, TurnStatus::Completed);
    let last = e.last_text(&fork);
    assert!(
        last.starts_with("echo: after"),
        "no history was handed over: {last}"
    );
}

/// What `--model` was for each process, `None` where none was passed.
fn models(log: &std::path::Path) -> Vec<Option<String>> {
    logged(log).iter().map(|a| value_of(a, "--model")).collect()
}

const DEFAULT: &str = "claude-opus-5-6";

/// T3 always passes the model, so what runs is what the picker shows.
#[tokio::test]
async fn claude_is_told_the_default_model_however_a_thread_starts() {
    use ochre_engine::scheduled_tasks::{Schedule, TaskInput, ThreadMode};
    let e = env().await;
    let log = e.log_args();
    let told = |n: usize| {
        let models = models(&log);
        assert_eq!(models.len(), n, "{models:?}");
        assert!(
            models.iter().all(|m| m.as_deref() == Some(DEFAULT)),
            "{models:?}"
        );
    };
    let shown = e.ochre.models(ProviderKind::ClaudeCode);
    assert_eq!(shown.iter().find(|m| m.default).unwrap().slug, DEFAULT);

    // Launch, and a new process that resumes the conversation.
    let thread = e.launch("hello").await;
    assert_eq!(e.thread(&thread).model.as_deref(), Some(DEFAULT));
    e.ochre.disconnect_session(&thread).await.unwrap();
    e.send(&thread, "again").await;
    told(2);
    assert!(value_of(&logged(&log)[1], "--resume").is_some());

    let task = ochre_engine::delegation::DelegateTask {
        task: "look around".into(),
        ..Default::default()
    };
    let child = e
        .ochre
        .delegate_task(&thread, task)
        .await
        .unwrap()
        .child_thread_id;
    e.idle(&child).await;
    told(3);

    let side = e.ochre.start_side_chat(&thread, None, None).await.unwrap();
    e.send(&side, "a question").await;
    told(4);

    let task = e
        .ochre
        .upsert_scheduled_task(TaskInput {
            prompt: Some("check".into()),
            schedule: Some(Schedule::Interval {
                every_ms: 3_600_000,
            }),
            project_id: Some(e.project.clone()),
            thread_mode: Some(ThreadMode::NewThread),
            ..Default::default()
        })
        .unwrap();
    let run = e.ochre.run_scheduled_task_now(&task.id).await.unwrap();
    e.idle(&run.unwrap()).await;
    told(5);
}

#[tokio::test]
async fn the_environments_model_is_left_to_claude_code() {
    let e = env().await;
    let log = e.log_args();
    let default_shown = || {
        let models = e.ochre.models(ProviderKind::ClaudeCode);
        let default: Vec<_> = models.into_iter().filter(|m| m.default).collect();
        assert_eq!(default.len(), 1);
        default[0].slug.clone()
    };
    for (value, shown) in [
        ("sonnet", "claude-sonnet-5-6"),
        ("my-gateway/model", "my-gateway/model"),
    ] {
        e.claude(|c| {
            c.env.insert("ANTHROPIC_MODEL".into(), value.into());
        });
        assert_eq!(default_shown(), shown);
        let before = models(&log).len();
        let thread = e.launch("hello").await;
        e.send(&thread, "die").await;
        e.send(&thread, "again").await;
        assert_eq!(e.thread(&thread).model, None);
        assert_eq!(models(&log)[before..], [None, None]);
        let side = e.ochre.start_side_chat(&thread, None, None).await.unwrap();
        e.send(&side, "a question").await;
        assert_eq!(models(&log)[before + 2..], [None]);
        // A pick still counts.
        let picked = e.start("hello", Some("claude-haiku-5-5")).await;
        e.idle(&picked).await;
        assert_eq!(
            models(&log).pop().unwrap().as_deref(),
            Some("claude-haiku-5-5")
        );
    }
    // A value kept in the secret store is not shown.
    e.claude(|c| {
        c.env.remove("ANTHROPIC_MODEL");
        c.sensitive_env.insert(
            "ANTHROPIC_MODEL".into(),
            ochre_engine::settings::SensitiveVar::Local,
        );
    });
    assert_eq!(default_shown(), "");
}

/// A conversation from before threads were given a default model goes on with the one it has.
#[tokio::test]
async fn an_older_conversation_keeps_the_model_claude_code_picked() {
    let e = env().await;
    let log = e.log_args();
    e.claude(|c| {
        c.env
            .insert("ANTHROPIC_MODEL".into(), "claude-haiku-5-5".into());
    });
    let thread = e.launch("hello").await;
    assert_eq!(e.thread(&thread).model, None);
    // Without the variable nothing says what it runs on: as a thread an older Ochre left.
    e.claude(|c| {
        c.env.remove("ANTHROPIC_MODEL");
    });
    e.ochre.disconnect_session(&thread).await.unwrap();
    assert_eq!(e.thread(&thread).model, None);
    e.send(&thread, "again").await;
    assert_eq!(models(&log), [None, None]);
    // The fake's own pick. The picker shows it from here on, and it is passed from here on.
    assert_eq!(
        e.thread(&thread).model.as_deref(),
        Some("claude-sonnet-5-5")
    );
    e.send(&thread, "die").await;
    e.send(&thread, "again").await;
    assert_eq!(
        models(&log).pop().unwrap().as_deref(),
        Some("claude-sonnet-5-5")
    );
}

/// Force stop is offered for an agent that was told to stop and never said it did.
#[tokio::test]
async fn a_stop_stays_unanswered_until_the_agent_confirms_it_or_is_let_go() {
    let e = env().await;
    let running = async |thread: &ThreadId| {
        for _ in 0..400 {
            let turn = e.ochre.read(|s| {
                s.turns_of(thread)
                    .find(|t| t.status == TurnStatus::Running)
                    .map(|t| t.id.clone())
            });
            if let Some(turn) = turn {
                return turn;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the turn never ran");
    };
    let answered = async |thread: &ThreadId| {
        for _ in 0..400 {
            if e.ochre.unanswered_stop(thread).is_none() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        false
    };
    let polite = e.start("hang", None).await;
    running(&polite).await;
    e.ochre.interrupt(&polite).await.unwrap();
    assert!(answered(&polite).await);

    let deaf = e.start("deaf", None).await;
    let turn = running(&deaf).await;
    assert_eq!(e.ochre.unanswered_stop(&deaf), None, "nobody asked yet");
    e.ochre.interrupt(&deaf).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(e.ochre.unanswered_stop(&deaf), Some(turn.clone()));
    e.ochre.force_stop(&deaf, &turn).await.unwrap();
    assert_eq!(e.ochre.unanswered_stop(&deaf), None);
    assert!(!e.ochre.has_live_session(&deaf));
}

/// Serves T3's manifest as built in, but dated later, with a Claude Opus 9 that is the default
/// and what `opus` means, and a model Claude Code 2.9.0 is too old for. Counts the requests.
fn newer_manifest() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{Read as _, Write as _};
    let mut json: serde_json::Value =
        serde_json::from_str(include_str!("../resources/model-manifest.json")).unwrap();
    json["updatedAt"] = "2099-01-01T00:00:00Z".into();
    let claude = &mut json["providers"]["claudeAgent"];
    claude["defaults"]["chat"] = "claude-opus-9".into();
    let models = claude["models"].as_array_mut().unwrap();
    models[0]["aliases"] = serde_json::json!([]);
    for (slug, aliases, min) in [
        ("claude-opus-9", &["opus"][..], "2.1.0"),
        ("claude-opus-10", &[][..], "3.0.0"),
    ] {
        models.push(serde_json::json!({
            "slug": slug, "name": slug, "aliases": aliases, "status": "current",
            "profile": "opus-5-6", "adapter": { "claudeCode": { "minVersion": min } }
        }));
    }
    let body = json.to_string();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/m.json", listener.local_addr().unwrap());
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = hits.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.read(&mut [0u8; 4096]);
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, hits)
}

#[tokio::test]
async fn a_new_model_list_reaches_the_pickers_and_moves_no_conversation() {
    use ochre_engine::model_manifest::{Refresh, Source};
    use std::sync::atomic::Ordering::SeqCst;
    let e = env().await;
    let log = e.log_args();
    let chosen = e.launch("hello").await;
    let alias = e.start("hello", Some("opus")).await;
    e.idle(&alias).await;
    assert_eq!(
        models(&log),
        [Some(DEFAULT.to_owned()), Some("opus".to_owned())]
    );

    // Off with the update checks, for a check asked for by hand too.
    let (url, hits) = newer_manifest();
    let mut settings = e.ochre.settings();
    settings.provider_update_checks = false;
    e.ochre.update_settings(settings.clone()).unwrap();
    e.ochre.use_model_manifest(Source::Url(url));
    assert!(!e.ochre.refresh_models(Refresh::Now).await);
    assert_eq!(hits.load(SeqCst), 0);
    settings.provider_update_checks = true;
    e.ochre.update_settings(settings).unwrap();

    // A provider check looks for a new list in the background, and every client hears of it.
    let mut updates = e.ochre.subscribe();
    e.ochre
        .provider_status(ProviderKind::ClaudeCode, true)
        .await;
    tokio::time::timeout(WAIT, async {
        while !matches!(updates.recv().await, Ok(ochre_engine::Update::Catalog)) {}
    })
    .await
    .unwrap();
    assert_eq!(hits.load(SeqCst), 1);
    let list = e
        .ochre
        .model_lists()
        .into_iter()
        .find(|l| l.kind == ProviderKind::ClaudeCode)
        .unwrap();
    let default: Vec<_> = list.models.iter().filter(|m| m.default).collect();
    assert_eq!(default.len(), 1);
    assert_eq!(default[0].slug, "claude-opus-9");
    assert!(list.models.iter().all(|m| m.slug != "claude-opus-10"));
    let missing: Vec<_> = list
        .update_required
        .iter()
        .map(|m| (m.slug.as_str(), m.min_version.as_str()))
        .collect();
    assert_eq!(missing, [("claude-opus-10", "3.0.0")]);

    // The next processes of both conversations are told what the first ones were.
    for thread in [&chosen, &alias] {
        e.ochre.disconnect_session(thread).await.unwrap();
        e.send(thread, "again").await;
    }
    e.launch("a new thread").await;
    assert_eq!(
        models(&log)[2..],
        [
            Some(DEFAULT.to_owned()),
            Some("opus".to_owned()),
            Some("claude-opus-9".to_owned())
        ]
    );
}
