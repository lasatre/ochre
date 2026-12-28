//! Scheduled tasks across restarts, clock changes and held queues, on a clock the test moves.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::scheduled_tasks::{RunStatus, Schedule, ScheduledTask, TaskInput, ThreadMode};
use ochre_engine::{Config, Ochre};
use std::path::{Path, PathBuf};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(60);
const MINUTE: i64 = 60_000;

async fn open(home: &Path) -> Ochre {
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

struct Env {
    ochre: Ochre,
    project: ProjectId,
    home: ochre_testdir::TempDir,
    _root: ochre_testdir::TempDir,
}

async fn env() -> Env {
    let home = ochre_testdir::tempdir().unwrap();
    let root = ochre_testdir::tempdir().unwrap();
    let ochre = open(home.path()).await;
    let project = ochre
        .create_project("", root.path().to_str().unwrap())
        .await
        .unwrap();
    Env {
        ochre,
        project,
        home,
        _root: root,
    }
}

impl Env {
    fn task(&self, prompt: &str, schedule: Schedule, mode: ThreadMode) -> ScheduledTask {
        self.ochre
            .upsert_scheduled_task(TaskInput {
                prompt: Some(prompt.into()),
                schedule: Some(schedule),
                project_id: Some(self.project.clone()),
                thread_mode: Some(mode),
                ..Default::default()
            })
            .unwrap()
    }

    async fn until(&self, id: &str, what: &str, done: impl Fn(&ScheduledTask) -> bool) {
        let deadline = std::time::Instant::now() + WAIT;
        while !self.ochre.scheduled_task(id).is_some_and(|t| done(&t)) {
            assert!(
                std::time::Instant::now() < deadline,
                "never: {what}: {:?}",
                self.ochre.scheduled_task(id)
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The home as a crash would leave it, with the task's saved row changed by `f`.
    async fn after_crash(
        &self,
        f: impl FnOnce(&mut serde_json::Value),
    ) -> (ochre_testdir::TempDir, Ochre) {
        let copy = ochre_testdir::tempdir().unwrap();
        for entry in std::fs::read_dir(self.home.path()).unwrap().flatten() {
            if entry.file_type().unwrap().is_file() {
                let _ = std::fs::copy(entry.path(), copy.path().join(entry.file_name()));
            }
        }
        let file = copy.path().join("scheduled-tasks.json");
        let mut saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let list = if saved.is_array() {
            &mut saved
        } else {
            &mut saved["tasks"]
        };
        f(&mut list[0]);
        std::fs::write(&file, serde_json::to_vec(&saved).unwrap()).unwrap();
        let ochre = open(copy.path()).await;
        (copy, ochre)
    }
}

fn hourly() -> Schedule {
    Schedule::Interval {
        every_ms: 60 * MINUTE as u64,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_during_the_first_run_keeps_its_thread() {
    for mode in [ThreadMode::Continue, ThreadMode::FreshSession] {
        let e = env().await;
        let task = e.task("hello", hourly(), mode);
        let thread = e
            .ochre
            .run_scheduled_task_now(&task.id)
            .await
            .unwrap()
            .unwrap();
        e.ochre.wait(&thread, WAIT).await.unwrap();
        // The process died after the message went out and before the outcome was saved.
        let (_copy, again) = e
            .after_crash(|t| {
                t["thread_id"] = serde_json::Value::Null;
                t["last_run_status"] = serde_json::json!("running");
                t["pending_turn"] = serde_json::Value::Null;
                t["run_count"] = serde_json::json!(0);
            })
            .await;
        let recovered = again.scheduled_task(&task.id).unwrap();
        assert_eq!(recovered.last_run_status, RunStatus::Failed);
        assert_eq!(recovered.thread_id.as_ref(), Some(&thread), "{mode:?}");
        let next = again.run_scheduled_task_now(&task.id).await.unwrap();
        assert_eq!(next, Some(thread));
    }
    // A task that opens a thread for every run is bound to none.
    let e = env().await;
    assert!(!e.ochre.waits_for_later());
    let task = e.task("hello", hourly(), ThreadMode::NewThread);
    assert!(e.ochre.waits_for_later());
    let thread = e.ochre.run_scheduled_task_now(&task.id).await.unwrap();
    e.ochre.wait(&thread.unwrap(), WAIT).await.unwrap();
    let (_copy, again) = e
        .after_crash(|t| t["last_run_status"] = serde_json::json!("running"))
        .await;
    assert_eq!(again.scheduled_task(&task.id).unwrap().thread_id, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_held_warning_goes_once_the_held_run_completed() {
    let e = env().await;
    let task = e.task("hello", hourly(), ThreadMode::Continue);
    let thread = e
        .ochre
        .run_scheduled_task_now(&task.id)
        .await
        .unwrap()
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    // The user stops a long turn, which holds what waits behind it.
    e.ochre.send(&thread, "hang").await.unwrap();
    e.ochre.run_scheduled_task_as_due(&task.id).await.unwrap();
    let waiting = e
        .ochre
        .read(|s| {
            s.turns_of(&thread)
                .find(|t| t.waiting)
                .map(|t| t.id.clone())
        })
        .unwrap();
    e.ochre.interrupt(&thread).await.unwrap();
    let deadline = std::time::Instant::now() + WAIT;
    while !e.ochre.read(|s| s.turns[&waiting].held) {
        assert!(std::time::Instant::now() < deadline, "never held");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    e.ochre.run_scheduled_task_as_due(&task.id).await.unwrap();
    let held = e.ochre.scheduled_task(&task.id).unwrap();
    assert!(
        held.last_run_error
            .as_deref()
            .unwrap_or_default()
            .contains("is held"),
        "{held:?}"
    );
    e.ochre.send_queued_now(&waiting).await.unwrap();
    e.until(&task.id, "the warning goes", |t| {
        t.last_run_error.is_none() && t.last_run_status == RunStatus::Succeeded
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn missed_and_late_runs_on_a_clock_that_jumps() {
    let e = env().await;
    let task = e.task("hello", hourly(), ThreadMode::Continue);
    let due = task.next_run_at.unwrap();
    let runs = || e.ochre.scheduled_task(&task.id).unwrap().run_count;
    e.ochre.run_due_tasks().await;
    assert_eq!(runs(), 0);
    // Asleep for five and a half hours: one run, and the next is on the hour it always was.
    e.ochre.skew_task_clock(5 * 60 * MINUTE + 90 * MINUTE);
    e.ochre.run_due_tasks().await;
    e.until(&task.id, "the late run", |t| {
        t.run_count == 1 && !t.last_run_in_progress
    })
    .await;
    let next = e.ochre.scheduled_task(&task.id).unwrap().next_run_at;
    assert_eq!(next, Some(due + 6 * 60 * MINUTE));
    // The clock goes back an hour: nothing runs twice.
    e.ochre.skew_task_clock(-60 * MINUTE);
    e.ochre.run_due_tasks().await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(runs(), 1);
    assert_eq!(e.ochre.scheduled_task(&task.id).unwrap().next_run_at, next);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daily_run_missed_by_hours_is_skipped_and_said() {
    let e = env().await;
    let at = chrono::Local::now() + chrono::Duration::hours(2);
    let task = e.task(
        "hello",
        Schedule::FixedTime {
            time_of_day: at.format("%H:%M").to_string(),
            weekdays: vec![],
        },
        ThreadMode::Continue,
    );
    let due = task.next_run_at.unwrap();
    e.ochre.skew_task_clock(5 * 60 * MINUTE);
    e.ochre.run_due_tasks().await;
    let missed = e.ochre.scheduled_task(&task.id).unwrap();
    assert_eq!(
        (missed.run_count, missed.last_run_status),
        (0, RunStatus::Failed)
    );
    assert!(missed.last_run_error.unwrap().starts_with("Missed"));
    assert!(missed.next_run_at.unwrap() > due + 20 * 60 * MINUTE);
    // Two minutes late the next day is on time.
    e.ochre
        .skew_task_clock(missed.next_run_at.unwrap() - due - 3 * 60 * MINUTE + 2 * MINUTE);
    e.ochre.run_due_tasks().await;
    e.until(&task.id, "the on-time run", |t| t.run_count == 1)
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_after_fresh_runs_goes_on_in_the_threads_own_conversation() {
    async fn say(ochre: &Ochre, thread: &ThreadId, text: &str) -> Option<String> {
        ochre.send(thread, text).await.unwrap();
        ochre.wait(thread, WAIT).await.unwrap();
        session(ochre, thread)
    }
    fn session(ochre: &Ochre, thread: &ThreadId) -> Option<String> {
        ochre.read(|s| s.threads[thread].provider_session_id.clone())
    }
    let e = env().await;
    let task = e.task("hello", hourly(), ThreadMode::FreshSession);
    let thread = e
        .ochre
        .run_scheduled_task_now(&task.id)
        .await
        .unwrap()
        .unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    // Somebody replies to the first run: a conversation of the thread's own.
    let talk = say(&e.ochre, &thread, "remember 7319").await;
    assert!(talk.is_some());
    let mut runs = vec![talk.clone()];
    for _ in 0..2 {
        e.ochre.run_scheduled_task_now(&task.id).await.unwrap();
        e.ochre.wait(&thread, WAIT).await.unwrap();
        let own = session(&e.ochre, &thread);
        assert!(own.is_some() && !runs.contains(&own), "{own:?} in {runs:?}");
        runs.push(own);
    }
    // Ochre closes in between.
    let (_copy, again) = e.after_crash(|_| {}).await;
    assert_eq!(say(&again, &thread, "what was it?").await, talk);
    assert_eq!(say(&e.ochre, &thread, "what was it?").await, talk);
    // A run that goes on when the message is sent, and one that is stopped.
    e.ochre
        .upsert_scheduled_task(TaskInput {
            id: Some(task.id.clone()),
            prompt: Some("hang".into()),
            ..Default::default()
        })
        .unwrap();
    e.ochre.run_scheduled_task_now(&task.id).await.unwrap();
    e.ochre.send(&thread, "and now?").await.unwrap();
    e.ochre.interrupt(&thread).await.unwrap();
    e.ochre.resume_queue(&thread).await.unwrap();
    e.ochre.wait(&thread, WAIT).await.unwrap();
    assert_eq!(session(&e.ochre, &thread), talk);
}
