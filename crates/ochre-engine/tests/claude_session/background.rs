//! What a thread's agent leaves running beside its turns, as a window lists it.

use super::*;

impl Env {
    /// The prompt that has the fake make `calls`.
    fn script(&self, name: &str, calls: serde_json::Value) -> String {
        let file = self.dirs.0.path().join(name);
        std::fs::write(&file, calls.to_string()).unwrap();
        format!("replay-tools:{}", file.display())
    }

    async fn until_background(
        &self,
        thread: &ThreadId,
        what: &str,
        is: impl Fn(&BackgroundWork) -> bool,
    ) -> BackgroundWork {
        self.until(what, |s| {
            Some(s.threads[thread].track.background.clone()).filter(|w| is(w))
        })
        .await
    }
}

fn starts() -> serde_json::Value {
    serde_json::json!([
        { "task": "b1", "input": { "command": "cargo test --all", "description": "Run the tests" } },
        { "task": "m1", "name": "Monitor", "input": { "command": "tail -f app.log", "description": "Watch the log" } },
    ])
}

#[tokio::test]
async fn a_thread_lists_the_commands_and_monitors_it_left_running() {
    let e = env().await;
    let thread = e.launch(&e.script("start.json", starts())).await;
    let work = e
        .until_background(&thread, "the tasks", |w| w.tasks.len() == 2)
        .await;
    assert!(!work.turn_over, "no turn is open");
    let turn = e.turns(&thread)[0].id.clone();
    let told: Vec<_> = work
        .tasks
        .iter()
        .map(|t| (t.kind, t.label.as_deref(), t.command.as_deref()))
        .collect();
    assert_eq!(
        told,
        [
            (
                BackgroundKind::Command,
                Some("Run the tests"),
                Some("cargo test --all")
            ),
            (
                BackgroundKind::Monitor,
                Some("Watch the log"),
                Some("tail -f app.log")
            ),
        ]
    );
    assert!(
        work.tasks
            .iter()
            .all(|t| t.turn_id.as_ref() == Some(&turn) && !t.awaited && t.started_at > 0)
    );
    // The call it came from is on the timeline.
    let call = work.tasks[0].call_id.clone().unwrap();
    assert!(e.ochre.read(|s| {
        s.items_of(&thread)
            .any(|i| matches!(&i.kind, ItemKind::ToolCall { call_id, .. } if *call_id == call))
    }));

    // One that ends leaves the list.
    e.send(
        &thread,
        &e.script("end.json", serde_json::json!([{ "end_task": "b1" }])),
    )
    .await;
    let work = e
        .until_background(&thread, "one task", |w| w.tasks.len() == 1)
        .await;
    assert_eq!(work.tasks[0].id, "m1");

    // Stop ends the rest with the process, and the conversation goes on.
    let session = e.thread(&thread).provider_session_id;
    e.ochre.interrupt(&thread).await.unwrap();
    e.until_background(&thread, "no task after Stop", BackgroundWork::is_empty)
        .await;
    e.send(&thread, "again").await;
    assert_eq!(e.last_text(&thread), "echo: again [resume-at=none]");
    assert_eq!(e.thread(&thread).provider_session_id, session);
}

#[tokio::test]
async fn a_turn_that_only_waits_on_its_tasks_says_so() {
    let e = env().await;
    let mut calls = starts();
    // The turn goes on long enough for the agent to say what it waits on.
    calls
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({ "sleep_ms": 3000 }));
    let thread = e.start(&e.script("wait.json", calls), None).await;
    e.until_background(&thread, "the tasks", |w| w.tasks.len() == 2)
        .await;
    for (task, needs_user) in [("b1", false), ("m1", true)] {
        let (known, _) = e
            .ochre
            .await_background(&thread, &[task.to_owned()], true, needs_user)
            .await
            .unwrap();
        assert_eq!(known, [task]);
    }
    let work = e
        .until_background(&thread, "the resting turn", |w| w.turn_over)
        .await;
    assert_eq!(
        e.ochre.read(|s| s.activity(&thread)),
        ThreadActivity::Running
    );
    let waits: Vec<_> = work
        .tasks
        .iter()
        .map(|t| (t.id.as_str(), t.awaited, t.needs_user))
        .collect();
    assert_eq!(waits, [("b1", true, false), ("m1", true, true)]);

    e.ochre.interrupt(&thread).await.unwrap();
    e.until_background(&thread, "no task after Stop", BackgroundWork::is_empty)
        .await;
    e.idle(&thread).await;
}

#[tokio::test]
async fn a_message_to_a_turn_that_only_waits_starts_one_of_its_own() {
    let e = env().await;
    let calls = serde_json::json!([starts()[0], { "sleep_ms": 1500 }]);
    let thread = e.start(&e.script("wait.json", calls), None).await;
    e.until_background(&thread, "the task", |w| w.tasks.len() == 1)
        .await;
    e.ochre
        .await_background(&thread, &["b1".to_owned()], true, false)
        .await
        .unwrap();
    e.until_background(&thread, "the resting turn", |w| w.turn_over)
        .await;

    e.ochre.steer(&thread, "how is it going?").await.unwrap();
    e.until("the second turn's answer", |s| {
        s.items_of(&thread)
            .any(|i| {
                matches!(&i.kind, ItemKind::AssistantText { text }
                    if text.starts_with("echo: how is it going?"))
            })
            .then_some(())
    })
    .await;
    let turns = e.turns(&thread);
    assert_eq!(turns.len(), 2, "the message has a turn of its own");
    assert_eq!(turns[0].status, TurnStatus::Completed);
    // The task goes on, and the agent still waits on it.
    let work = e
        .until_background(&thread, "the second rest", |w| w.turn_over)
        .await;
    assert!(work.tasks.len() == 1 && work.tasks[0].awaited);
    e.ochre.interrupt(&thread).await.unwrap();
    e.idle(&thread).await;
}

#[tokio::test]
async fn a_task_result_starts_a_turn_when_its_parent_only_waits() {
    let e = env().await;
    let calls = serde_json::json!([starts()[0], { "sleep_ms": 1500 }]);
    let thread = e.start(&e.script("news.json", calls), None).await;
    e.until_background(&thread, "the task", |w| w.tasks.len() == 1)
        .await;
    e.ochre
        .await_background(&thread, &["b1".to_owned()], true, false)
        .await
        .unwrap();
    e.until_background(&thread, "the resting turn", |w| w.turn_over)
        .await;

    let task = ochre_engine::delegation::DelegateTask {
        task: "child work".into(),
        ..Default::default()
    };
    e.ochre.delegate_task(&thread, task).await.unwrap();
    e.until("the agent's answer to the result", |s| {
        s.items_of(&thread)
            .any(|i| {
                matches!(&i.kind, ItemKind::AssistantText { text }
                    if text.starts_with("echo: Delegated task "))
            })
            .then_some(())
    })
    .await;
    let turns = e.turns(&thread);
    assert_eq!(turns.len(), 2, "the result has a turn of its own");
    assert_eq!(turns[0].status, TurnStatus::Completed);
    e.ochre.interrupt(&thread).await.unwrap();
    e.idle(&thread).await;
}
