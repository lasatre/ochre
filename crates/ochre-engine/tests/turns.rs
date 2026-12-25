//! Turns that wait for each other: a delegated task and its parent, a message and the turn it
//! joins, a request and what frees it. Every order is forced by the fake, not by timing.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::delegation::DelegateTask;
use ochre_engine::thread_run::{SendMode, WaitOutcome, WaitRun};
use ochre_engine::{Config, LaunchThread, Ochre, OchreError};
use std::path::PathBuf;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(20);

struct Env {
    ochre: Ochre,
    project: ProjectId,
    home: ochre_testdir::TempDir,
    repo: ochre_testdir::TempDir,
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
        .create_project("", repo.path().to_str().unwrap())
        .await
        .unwrap();
    Env {
        ochre,
        project,
        home,
        repo,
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

    async fn child(&self, parent: &ThreadId, task: DelegateTask) -> ThreadId {
        self.ochre
            .delegate_task(parent, task)
            .await
            .unwrap()
            .task_id
    }

    /// What users, agents and Ochre said to the thread, oldest first.
    fn asked(&self, thread: &ThreadId) -> Vec<String> {
        self.ochre.read(|s| {
            s.items_of(thread)
                .filter_map(|i| match &i.kind {
                    ItemKind::UserMessage { text } | ItemKind::NoticeMessage { text, .. } => {
                        Some(text.clone())
                    }
                    _ => None,
                })
                .collect()
        })
    }

    /// The results of `child` its parent was handed.
    fn results(&self, parent: &ThreadId, child: &ThreadId) -> Vec<String> {
        self.asked(parent)
            .into_iter()
            .filter(|t| t.starts_with(&format!("Delegated task {child} (")))
            .collect()
    }

    async fn until_results(&self, parent: &ThreadId, child: &ThreadId, count: usize) {
        let start = format!("Delegated task {child} (");
        self.until("the result reaches the parent", |s| {
            let got = s
                .items_of(parent)
                .filter(|i| {
                    matches!(&i.kind, ItemKind::UserMessage { text } | ItemKind::NoticeMessage { text, .. }
                        if text.starts_with(&start))
                })
                .count();
            (got >= count).then_some(())
        })
        .await;
    }

    async fn queue(&self, thread: &ThreadId, text: &str) -> TurnId {
        self.ochre
            .send_in_mode(thread, text, SendMode::Queue, false, None)
            .await
            .unwrap()
            .turn_id
    }

    async fn request(&self, thread: &ThreadId) -> RequestId {
        self.until("a question", |s| {
            s.pending_requests(Some(thread))
                .next()
                .map(|r| r.id.clone())
        })
        .await
    }

    /// Lets the fake's `ask` turn finish.
    async fn answer(&self, thread: &ThreadId) {
        let request = self.request(thread).await;
        let answers = self.ochre.read(|s| match &s.requests[&request].kind {
            RequestKind::Questions { questions } => questions
                .iter()
                .map(|q| (q.question.clone(), "Red".to_owned()))
                .collect(),
            other => panic!("{other:?}"),
        });
        self.ochre
            .respond(&request, RequestDecision::Answer { answers })
            .await
            .unwrap();
        self.idle(thread).await;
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
}

fn task(text: &str) -> DelegateTask {
    DelegateTask {
        task: text.into(),
        ..Default::default()
    }
}

fn link(number: u64, started_at: i64) -> PullRequestLink {
    PullRequestLink {
        url: format!("https://github.com/o/r/pull/{number}"),
        host: "github.com".into(),
        repository: "o/r".into(),
        number,
        linked_at: started_at,
        state: Some("open".into()),
        title: None,
        watch: Some(PullRequestWatch {
            started_at,
            ..Default::default()
        }),
        ended_watch: None,
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

#[tokio::test]
async fn a_failed_task_with_a_queued_follow_up_reports_both_results_once() {
    let e = env().await;
    let parent = e.launch("hello").await;
    let child = e.child(&parent, task("die-steered")).await;
    e.until_running(&child).await;
    e.queue(&child, "the follow-up").await;
    e.ochre.steer(&child, "go").await.unwrap();
    e.until_results(&parent, &child, 1).await;
    let first = e.results(&parent, &child).remove(0);
    assert!(first.contains("[failed]:\nClaude Code"), "{first}");
    let view = e.ochre.task_view(&parent, &child, false).unwrap();
    assert_eq!(
        (view.status, view.work_state),
        ("failed", "result_available")
    );

    // The queue goes on: the follow-up owes a result of its own.
    e.ochre.resume_queue(&child).await.unwrap();
    e.until_results(&parent, &child, 2).await;
    e.idle(&parent).await;
    let results = e.results(&parent, &child);
    assert_eq!(results.len(), 2, "{results:?}");
    assert!(
        results[1].contains("[completed]:\necho: the follow-up"),
        "{}",
        results[1]
    );
}

/// As in T3: the running turn reads it, ahead of what the user queued.
#[tokio::test]
async fn a_result_joins_the_turn_its_parent_is_working_on() {
    let e = env().await;
    let parent = e.start("slow", None).await;
    e.until_running(&parent).await;
    e.queue(&parent, "after that").await;
    let child = e.child(&parent, task("child work")).await;
    e.until_results(&parent, &child, 1).await;
    let turn = e.ochre.read(|s| {
        s.items_of(&parent).find_map(|i| match &i.kind {
            ItemKind::NoticeMessage { text, .. } if text.contains("[completed]:") => {
                Some(i.turn_id.clone())
            }
            _ => None,
        })
    });
    assert_eq!(turn.as_ref(), Some(&e.turns(&parent)[0].id));
    e.idle(&parent).await;
    assert_eq!(e.results(&parent, &child).len(), 1);
    assert_eq!(e.turns(&parent).len(), 2, "no turn of its own");
}

#[tokio::test]
async fn a_stopped_task_with_a_queued_follow_up_reports_that_it_was_stopped() {
    let e = env().await;
    let parent = e.launch("hello").await;
    let child = e.child(&parent, task("hang")).await;
    e.until_running(&child).await;
    e.queue(&child, "the follow-up").await;
    e.ochre.interrupt(&child).await.unwrap();
    e.until_results(&parent, &child, 1).await;
    let first = e.results(&parent, &child).remove(0);
    assert!(first.contains("[interrupted]:"), "{first}");
}

/// Stop is for the whole piece of work: what the thread delegated, and what that delegated.
#[tokio::test]
async fn the_users_stop_reaches_every_delegated_task_and_none_wakes_its_parent() {
    let e = env().await;
    let parent = e.start("hang", None).await;
    e.until_running(&parent).await;
    let child = e.child(&parent, task("hang")).await;
    let grandchild = e.child(&child, task("hang")).await;
    let other = e.child(&parent, task("hang")).await;
    for thread in [&child, &grandchild, &other] {
        e.until_running(thread).await;
    }
    // Asked for by the parent's agent: owes a result of its own if it runs.
    let follow_up = e.queue(&child, "the follow-up").await;
    let queued = e.queue(&parent, "for later").await;
    e.ochre
        .dispatch(Command::SetThreadPullRequests {
            thread_id: parent.clone(),
            pull_requests: vec![link(7, now())],
        })
        .await
        .unwrap();

    e.ochre.interrupt(&parent).await.unwrap();
    for thread in [&parent, &child, &grandchild, &other] {
        assert_eq!(e.turns(thread)[0].status, TurnStatus::Interrupted);
    }
    for turn in [&follow_up, &queued] {
        assert!(e.ochre.read(|s| s.turns[turn].held), "waits for Resume");
    }
    assert!(e.thread(&parent).pull_requests[0].watch.is_none());
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(e.turns(&parent).len(), 2, "{:?}", e.asked(&parent));
    assert_eq!(e.turns(&child).len(), 2, "{:?}", e.asked(&child));
    let said = e.ochre.read(|s| {
        s.items_of(&grandchild).find_map(|i| match &i.kind {
            ItemKind::Interrupt { message } => Some(message.clone()),
            _ => None,
        })
    });
    assert_eq!(said.as_deref(), Some("Stopped by user"));
}

/// A wake that failed to start is tried again later, but not once the user stopped the parent.
#[tokio::test]
async fn a_stop_calls_off_a_result_that_was_to_be_handed_over_again() {
    let e = env().await;
    let parent = e.launch("hello").await;
    let child = e.child(&parent, task("die-steered")).await;
    e.until_running(&child).await;
    e.ochre.disconnect_session(&parent).await.unwrap();
    let gone = e.home.path().join("claude-being-updated.exe");
    e.claude(|c| c.binary = Some(gone.clone()));
    e.ochre.steer(&child, "go").await.unwrap();
    e.until("the wake fails", |s| {
        s.turns_of(&parent)
            .any(|t| matches!(t.status, TurnStatus::Failed { .. }) && t.started_at.is_none())
            .then_some(())
    })
    .await;
    e.ochre.interrupt(&parent).await.unwrap();
    ochre_testdir::copy_program(env!("CARGO_BIN_EXE_ochre-fake-claude"), &gone).unwrap();
    tokio::time::sleep(Duration::from_millis(6000)).await;
    assert_eq!(e.results(&parent, &child).len(), 1);
}

#[tokio::test]
async fn a_result_whose_wake_could_not_start_is_handed_over_again() {
    let e = env().await;
    let parent = e.launch("hello").await;
    let child = e.child(&parent, task("die-steered")).await;
    e.until_running(&child).await;
    // The parent's next turn needs a new process, which will not start.
    e.ochre.disconnect_session(&parent).await.unwrap();
    let gone = e.home.path().join("claude-being-updated.exe");
    e.claude(|c| c.binary = Some(gone.clone()));
    e.ochre.steer(&child, "go").await.unwrap();
    e.until("the wake fails", |s| {
        s.turns_of(&parent)
            .any(|t| matches!(t.status, TurnStatus::Failed { .. }) && t.started_at.is_none())
            .then_some(())
    })
    .await;
    ochre_testdir::copy_program(env!("CARGO_BIN_EXE_ochre-fake-claude"), &gone).unwrap();
    e.until("the parent reads the result", |s| {
        s.items_of(&parent)
            .any(|i| {
                matches!(&i.kind, ItemKind::AssistantText { text }
                    if text.starts_with(&format!("echo: Delegated task {child}")))
            })
            .then_some(())
    })
    .await;
    e.idle(&parent).await;
    assert_eq!(e.results(&parent, &child).len(), 2, "one failed, one read");
}

#[tokio::test]
async fn a_role_does_not_hide_a_slash_command() {
    let e = env().await;
    let parent = e.launch("hello").await;
    let with_role = |text: &str| DelegateTask {
        role: Some("review".into()),
        ..task(text)
    };
    let child = e.child(&parent, with_role(" /code-review high")).await;
    assert_eq!(e.asked(&child)[0].trim(), "/code-review high");
    let child = e.child(&parent, with_role("look at /src/main.rs")).await;
    assert!(e.asked(&child)[0].starts_with("Act as the review sub-agent"));
}

#[tokio::test]
async fn an_agents_message_is_refused_while_the_thread_waits_on_a_question() {
    let e = env().await;
    let thread = e.start("ask", None).await;
    let request = e.request(&thread).await;
    for mode in [SendMode::Auto, SendMode::Steer] {
        let refused = e
            .ochre
            .send_in_mode(&thread, "Red, I think", mode, false, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains(&format!(
                "Nothing was sent: thread {thread} is waiting on a question"
            )) && refused.contains(request.as_str()),
            "{refused}"
        );
    }
    assert_eq!(e.asked(&thread), ["ask"]);
    // A turn of its own can wait.
    e.queue(&thread, "later").await;
    e.answer(&thread).await;
}

#[tokio::test]
async fn a_users_steer_frees_an_agent_that_waits_on_a_secret_card() {
    let e = env().await;
    let thread = e.start("hang", None).await;
    e.until_running(&thread).await;
    let asking = {
        let (ochre, thread) = (e.ochre.clone(), thread.clone());
        tokio::spawn(async move {
            ochre
                .request_secret(
                    &thread,
                    ochre_engine::secret_requests::SecretAsk {
                        label: "Key".into(),
                        reason: "deploy".into(),
                        ..Default::default()
                    },
                )
                .await
        })
    };
    let pending = |s: &State| {
        s.items_of(&thread).any(|i| {
            matches!(
                i.kind,
                ItemKind::SecretRequest {
                    status: SecretStatus::Pending,
                    ..
                }
            )
        })
    };
    e.until("the card opens", |s| pending(s).then_some(()))
        .await;
    // An agent's message leaves the card to the user.
    e.ochre
        .send_in_mode(&thread, "any news?", SendMode::Auto, false, None)
        .await
        .unwrap();
    assert!(e.ochre.read(pending));
    e.ochre.steer(&thread, "skip the key").await.unwrap();
    assert!(!e.ochre.read(pending), "the card closes with the steer");
    let answer = asking.await.unwrap().unwrap();
    assert_eq!(answer["status"], "cancelled");
}

#[tokio::test]
async fn a_launch_notice_reaches_a_caller_that_is_still_in_its_turn() {
    let e = env().await;
    let caller = e.start("hang", None).await;
    e.until_running(&caller).await;
    let launched = e.start("ask", None).await;
    e.request(&launched).await;
    let run = e.turns(&launched)[0].id.clone();
    e.ochre
        .notify_when_launch_ends(caller.clone(), launched.clone(), run, None);
    e.answer(&launched).await;
    e.until("the notice", |s| {
        s.items_of(&caller)
            .any(|i| matches!(&i.kind, ItemKind::NoticeMessage { text, notification }
                if text.starts_with("The thread you launched") && notification.outcome == "completed"))
            .then_some(())
    })
    .await;
    let turns = e.turns(&caller);
    assert_eq!(turns.len(), 1, "it joins the running turn: {turns:?}");

    // Stopped before the agent read it: it waits in the queue instead of being lost.
    e.ochre.interrupt(&caller).await.unwrap();
    e.until("the notice waits", |s| {
        s.turns_of(&caller)
            .find(|t| t.waiting && t.held)
            .map(|_| ())
    })
    .await;
    let notices = e
        .asked(&caller)
        .iter()
        .filter(|t| t.starts_with("The thread you launched"))
        .count();
    assert_eq!(notices, 1);
}

#[tokio::test]
async fn unsettling_or_a_new_watch_calls_off_a_settle_asked_for_earlier() {
    let e = env().await;
    // Nothing in between: it settles.
    let thread = e.start("ask", None).await;
    e.request(&thread).await;
    e.ochre.settle_when_turn_ends(&thread);
    e.answer(&thread).await;
    e.until("it settles", |s| s.threads[&thread].shelf.settled_at)
        .await;

    for how in ["unsettle", "watch"] {
        let thread = e.start("ask", None).await;
        e.request(&thread).await;
        e.ochre.settle_when_turn_ends(&thread);
        if how == "unsettle" {
            e.ochre
                .shelve(&thread, ochre_engine::ShelfAction::Unsettle)
                .await
                .unwrap();
        } else {
            e.ochre
                .dispatch(Command::SetThreadPullRequests {
                    thread_id: thread.clone(),
                    pull_requests: vec![link(7, now() + 1)],
                })
                .await
                .unwrap();
        }
        e.answer(&thread).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let t = e.thread(&thread);
        assert_eq!(t.shelf.settled_at, None, "{how}");
        assert_eq!(
            t.pull_requests.iter().any(|l| l.watch.is_some()),
            how == "watch"
        );
    }
}

#[tokio::test]
async fn the_agent_is_told_once_that_stop_ended_its_watches() {
    let e = env().await;
    let thread = e.start("hang", None).await;
    e.until_running(&thread).await;
    e.ochre
        .dispatch(Command::SetThreadPullRequests {
            thread_id: thread.clone(),
            pull_requests: vec![link(7, now())],
        })
        .await
        .unwrap();
    e.ochre.stop_thread(&thread, None).await.unwrap();
    e.send(&thread, "go on").await;
    let told = e.last_text(&thread);
    assert!(
        told.contains("Note: Stop on this thread also stopped watching these pull requests.")
            && told.contains("- #7 (https://github.com/o/r/pull/7)")
            && told.contains("go on"),
        "{told}"
    );
    assert_eq!(e.asked(&thread).last().unwrap(), "go on");
    e.send(&thread, "again").await;
    assert!(!e.last_text(&thread).contains("Note: Stop"));
}

#[tokio::test]
async fn compacting_does_not_bring_back_a_removed_worktree() {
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
                prompt: Some("hello".into()),
                delegated_from: None,
            },
            Some(ochre_engine::NewWorktree {
                base_ref: None,
                branch: Some("side".into()),
                start_from_origin: false,
                path: None,
                repositories: None,
                requested_by: None,
            }),
        )
        .await
        .unwrap();
    e.idle(&thread).await;
    let folder = PathBuf::from(e.thread(&thread).worktree.unwrap().path);
    e.ochre.disconnect_session(&thread).await.unwrap();
    // The process lets go of its folder a moment after it is stopped.
    let deadline = std::time::Instant::now() + WAIT;
    while folder.exists() {
        assert!(std::time::Instant::now() < deadline);
        let _ = std::process::Command::new("git")
            .args(["worktree", "remove", "--force"])
            .arg(&folder)
            .current_dir(e.repo.path())
            .output();
        let _ = std::fs::remove_dir_all(&folder);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    e.send(&thread, "/compact").await;
    let last = e.turns(&thread).pop().unwrap();
    assert!(
        matches!(&last.status, TurnStatus::Failed { message }
            if message == "This thread's worktree was removed. Send a message to recreate it before compacting."),
        "{:?}",
        last.status
    );
    assert!(!folder.exists());
    e.send(&thread, "go on").await;
    assert!(folder.is_dir(), "an ordinary message recreates it");
}

#[tokio::test]
async fn waiting_on_a_removed_follow_up_says_so() {
    let e = env().await;
    let thread = e.start("ask", None).await;
    e.request(&thread).await;
    let queued = e.queue(&thread, "later").await;
    let waiting = {
        let (ochre, thread, run) = (e.ochre.clone(), thread.clone(), queued.clone());
        tokio::spawn(async move {
            ochre
                .wait_run(
                    &thread,
                    WaitRun {
                        run_id: Some(run),
                        timeout: WAIT,
                        until_delegated_work_settled: true,
                        until_output: false,
                    },
                )
                .await
        })
    };
    // Current-thread runtime: the wait looks at the queued turn before this goes on.
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    e.ochre.cancel_queued(&queued).await.unwrap();
    e.answer(&thread).await;
    let waited = waiting.await.unwrap().unwrap();
    assert_eq!(waited.status, "cancelled");
    assert_eq!(waited.run_id, Some(queued.clone()));
    assert_eq!(waited.result_run, Some((queued, "cancelled")));
}

/// A wait for one run of the thread, as `thread_wait` with a `run_id` does it.
fn waits(
    e: &Env,
    thread: &ThreadId,
    run: &TurnId,
    until_delegated_work_settled: bool,
) -> tokio::task::JoinHandle<Result<WaitOutcome, OchreError>> {
    let (ochre, thread, run) = (e.ochre.clone(), thread.clone(), run.clone());
    tokio::spawn(async move {
        ochre
            .wait_run(
                &thread,
                WaitRun {
                    run_id: Some(run),
                    timeout: WAIT,
                    until_delegated_work_settled,
                    until_output: false,
                },
            )
            .await
    })
}

#[tokio::test]
async fn a_wait_follows_a_queued_message_sent_into_the_running_turn() {
    for settled in [false, true] {
        let e = env().await;
        let thread = e.start("slow", None).await;
        e.until_running(&thread).await;
        let running = e.turns(&thread)[0].id.clone();
        let queued = e.queue(&thread, "and this").await;
        let before = waits(&e, &thread, &queued, settled);
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        e.ochre.send_queued_now(&queued).await.unwrap();
        // The agent may ask only after the user pressed the button.
        let after = waits(&e, &thread, &queued, settled);
        for waited in [before, after] {
            let waited = waited.await.unwrap().unwrap();
            assert_eq!(
                (waited.run_id, waited.status),
                (Some(running.clone()), "completed")
            );
            if settled {
                assert_eq!(waited.result_run, Some((running.clone(), "completed")));
            }
        }
        assert_eq!(e.last_text(&thread), "steered: and this");
    }
}

#[tokio::test]
async fn a_wait_goes_on_while_the_message_sent_into_a_turn_is_unread() {
    for settled in [false, true] {
        let e = env().await;
        let thread = e.start("hang", None).await;
        e.until_running(&thread).await;
        let queued = e.queue(&thread, "later").await;
        e.ochre.send_queued_now(&queued).await.unwrap();
        // The turn is stopped for a more urgent message before the agent read this one.
        e.ochre
            .send_in_mode(&thread, "urgent", SendMode::Restart, false, None)
            .await
            .unwrap();
        let waited = waits(&e, &thread, &queued, settled).await.unwrap().unwrap();
        e.idle(&thread).await;
        let last = e.ochre.read(|s| {
            let later =
                |i: &&Item| matches!(&i.kind, ItemKind::UserMessage { text } if text == "later");
            let item = s.items_of(&thread).find(later).unwrap();
            s.turns[&item.turn_id].clone()
        });
        assert_eq!(
            (waited.run_id, waited.status),
            (Some(last.id), "completed"),
            "settled: {settled}"
        );
        assert!(last.started_at.is_some(), "a turn of its own");
    }
}

#[tokio::test]
async fn a_schedules_prompt_asks_for_no_suggestion() {
    let e = env().await;
    let mut settings = e.ochre.settings();
    settings.prompt_suggestions = true;
    e.ochre.update_settings(settings).unwrap();
    let thread = e.launch("hello").await;
    let of = |e: &Env| e.ochre.prompt_suggestion(&thread).map(|p| p.turn_id);
    let first = e.turns(&thread)[0].id.clone();
    for _ in 0..200 {
        if of(&e).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(of(&e), Some(first.clone()), "a person's prompt gets one");
    let sent = e
        .ochre
        .send_as(&thread, "check the build", Some("task".into()))
        .await
        .unwrap();
    e.idle(&thread).await;
    // The fake sends its suggestion right behind the result; a second turn is a barrier.
    e.ochre
        .send_as(&thread, "once more", Some("task".into()))
        .await
        .unwrap();
    e.idle(&thread).await;
    assert_ne!(of(&e), Some(sent));
}

#[tokio::test]
async fn a_task_for_another_provider_starts_on_the_starred_model() {
    let e = env().await;
    let parent = e.launch("hello").await;
    e.ochre
        .switch_provider(
            &parent,
            ProviderSelection {
                provider: ProviderKind::OpenCode,
                instance: None,
                model: None,
                model_options: Default::default(),
            },
        )
        .await
        .unwrap();
    let mut settings = e.ochre.settings();
    settings
        .favorite_models
        .push(ochre_engine::settings::favorite_model_key(
            ProviderKind::ClaudeCode,
            None,
            "claude-haiku-5-5",
        ));
    e.ochre.update_settings(settings).unwrap();
    let to_claude = DelegateTask {
        provider: Some(ProviderKind::ClaudeCode),
        ..task("child work")
    };
    let child = e.child(&parent, to_claude).await;
    assert_eq!(e.thread(&child).model.as_deref(), Some("claude-haiku-5-5"));
}

fn target(number: u64) -> ochre_engine::pr_watch::Target {
    ochre_engine::pr_watch::Target {
        host: "github.com".into(),
        repository: "o/r".into(),
        number,
        url: format!("https://github.com/o/r/pull/{number}"),
    }
}

impl Env {
    /// What the fake `gh` reads, and where it is held.
    fn github(&self, ci: &str) -> PathBuf {
        let state = self.repo.path().join(".git").join("ochre-fake-gh.json");
        let pr = serde_json::json!({
            "number": 7, "title": "Add x", "html_url": "https://github.com/o/r/pull/7",
            "base": { "ref": "main" }, "head": { "ref": "f", "sha": "aaa1111" },
            "state": "open", "merged_at": null, "user": { "login": "tester" },
        });
        let check = serde_json::json!({ "name": "ci", "status": "completed", "conclusion": ci,
            "html_url": "https://github.com/o/r/actions/runs/5/job/1" });
        std::fs::write(
            &state,
            serde_json::json!({ "pulls": [pr], "check_runs": [check] }).to_string(),
        )
        .unwrap();
        state
    }

    fn watched(&self, thread: &ThreadId) -> bool {
        self.thread(thread)
            .pull_requests
            .iter()
            .any(|l| l.watch.is_some())
    }
}

#[tokio::test]
async fn a_watch_called_off_while_it_starts_stays_off() {
    let e = env().await;
    let thread = e.launch("hello").await;
    let state = e.github("success");
    let (hold, held) = (state.with_extension("hold"), state.with_extension("held"));
    for how in ["unwatch", "stop", "settle"] {
        std::fs::write(&hold, "").unwrap();
        let starting = {
            let (ochre, thread) = (e.ochre.clone(), thread.clone());
            tokio::spawn(async move {
                ochre
                    .watch_pull_request(&thread, &target(7), true, None)
                    .await
            })
        };
        let deadline = std::time::Instant::now() + WAIT;
        while !held.exists() {
            assert!(std::time::Instant::now() < deadline, "gh is never asked");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        match how {
            "unwatch" => {
                let off = e
                    .ochre
                    .watch_pull_request(&thread, &target(7), false, None)
                    .await
                    .unwrap();
                assert!(!off.watching);
            }
            "stop" => drop(e.ochre.stop_thread(&thread, None).await.unwrap()),
            _ => drop(
                e.ochre
                    .shelve(&thread, ochre_engine::ShelfAction::Settle)
                    .await
                    .unwrap(),
            ),
        }
        std::fs::remove_file(&hold).unwrap();
        let started = starting.await.unwrap().unwrap();
        assert!(!started.watching && !e.watched(&thread), "{how}");
        std::fs::remove_file(&held).unwrap();
    }
    // One started afterwards is a watch like any other.
    let on = e
        .ochre
        .watch_pull_request(&thread, &target(7), true, None)
        .await
        .unwrap();
    assert!(on.watching && e.watched(&thread));
}

#[tokio::test]
async fn pull_request_news_joins_a_turn_that_a_goal_keeps_going() {
    let e = env().await;
    for goal in [true, false] {
        e.github("success");
        let thread = e.start("hang", None).await;
        e.until_running(&thread).await;
        e.ochre
            .watch_pull_request(&thread, &target(7), true, None)
            .await
            .unwrap();
        e.ochre.sweep_pull_request_watches_now().await;
        if goal {
            e.ochre
                .dispatch(Command::RecordProviderGoal {
                    thread_id: thread.clone(),
                    goal: Some(ProviderGoal::active("ship it", 0)),
                })
                .await
                .unwrap();
        }
        assert_eq!(e.asked(&thread).len(), 1);
        e.github("failure");
        e.ochre.sweep_pull_request_watches_now().await;
        assert!(e.asked(&thread)[1].starts_with("Update on pull request #7"));
        assert_eq!(e.turns(&thread).len(), if goal { 1 } else { 2 });
        e.ochre.interrupt(&thread).await.unwrap();
        e.ochre.end_pull_request_watches(&thread).await.unwrap();
    }
}

#[tokio::test]
async fn a_sender_hears_when_stop_dropped_its_steer() {
    let e = env().await;
    let sender = e.launch("hello").await;
    let thread = e.start("hang", None).await;
    e.until_running(&thread).await;
    let sent = e
        .ochre
        .send_from(
            Some(&sender),
            &thread,
            "check one more case",
            SendMode::Auto,
            false,
            None,
        )
        .await
        .unwrap();
    assert_eq!(sent.delivery, "steered");
    e.ochre.steer(&thread, "from the user").await.unwrap();
    e.ochre.interrupt(&thread).await.unwrap();
    e.until("the sender hears of it", |s| {
        s.items_of(&sender)
            .any(|i| {
                matches!(&i.kind, ItemKind::UserMessage { text }
                    if text.starts_with(&format!("Your steer to thread {thread} may not have been delivered"))
                        && text.ends_with("\"check one more case\""))
            })
            .then_some(())
    })
    .await;
    e.idle(&sender).await;
    assert_eq!(e.asked(&sender).len(), 2, "one notice, for its own message");
    assert_eq!(e.turns(&thread).len(), 1, "nothing is sent again");
    assert_eq!(
        e.turns(&thread)[0].cancelled_steers.len(),
        2,
        "both steers may never have reached the agent"
    );
}

#[tokio::test]
async fn what_closing_would_stop_is_listed_by_thread() {
    use ochre_wire::closing::WorkKind;
    let e = env().await;
    let kinds = || -> Vec<WorkKind> {
        let work = e.ochre.work_in_progress();
        work.into_iter().map(|w| w.kind).collect()
    };
    let done = e.start("hello", None).await;
    e.idle(&done).await;
    assert_eq!(kinds(), [], "an idle thread");
    let thread = e.start("hang", None).await;
    e.until_running(&thread).await;
    e.queue(&thread, "later").await;
    assert_eq!(kinds(), [WorkKind::Turn], "one thread, named once");
    // Stop holds the queued message for the user; it is kept, so nothing is lost.
    e.ochre.interrupt(&thread).await.unwrap();
    e.idle(&thread).await;
    assert_eq!(kinds(), [], "a held message");
    let left = e.start("quiet-task", None).await;
    e.idle(&left).await;
    assert_eq!(kinds(), [WorkKind::Background], "a command left running");
}
