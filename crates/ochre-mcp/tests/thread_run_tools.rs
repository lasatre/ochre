//! T3's thread tools on runs: `thread_wait`, `thread_read` paging, `thread_interrupt`, the
//! queue's edit and reorder, `task_cancel` reaching a task's own delegates, and the tool hints.
#![expect(clippy::unwrap_used, reason = "tests")]

use std::time::{Duration, Instant};

use ochre_core::*;
use ochre_engine::{Config, Ochre};
use ochre_mcp::tools::{Caller, ToolError, call, call_as, definitions};
use serde_json::{Value, json};

fn ok(result: Result<Value, ToolError>) -> Value {
    result.unwrap_or_else(|e| panic!("{}", e.0))
}

fn fake(bin: &str) -> std::path::PathBuf {
    let exe = std::env::current_exe().unwrap();
    let name = if cfg!(windows) {
        format!("{bin}.exe")
    } else {
        bin.to_owned()
    };
    let beside = || {
        exe.ancestors()
            .skip(1)
            .map(|d| d.join(&name))
            .find(|p| p.exists())
    };
    if let Some(found) = beside() {
        return found;
    }
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let built = std::process::Command::new(cargo)
        .args(["build", "-q", "-p", "ochre-engine", "--bin", bin])
        .status()
        .unwrap()
        .success();
    assert!(built, "{bin} builds");
    beside().expect("the fake is built beside the tests")
}

struct Env {
    ochre: Ochre,
    project: ProjectId,
    _dirs: Vec<ochre_testdir::TempDir>,
}

async fn env() -> Env {
    let home = ochre_testdir::tempdir().unwrap();
    let repo = ochre_testdir::tempdir().unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(fake("ochre-fake-claude")),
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
        _dirs: vec![home, repo],
    }
}

impl Env {
    /// A thread whose first turn hangs until interrupted, and is running.
    async fn hang(&self, delegated_from: Option<&ThreadId>) -> (ThreadId, TurnId) {
        let (thread, turn) = self
            .ochre
            .launch_thread(ochre_engine::LaunchThread {
                project_id: self.project.clone(),
                title: "hang".into(),
                provider: ProviderKind::ClaudeCode,
                provider_instance: None,
                model: None,
                model_options: Default::default(),
                permission_mode: PermissionMode::Supervised,
                prompt: Some("hang".into()),
                delegated_from: delegated_from.map(|p| Delegation {
                    parent_thread_id: p.clone(),
                    wake: true,
                    delivered: false,
                }),
            })
            .await
            .unwrap();
        let turn = turn.expect("the first prompt makes a turn");
        for _ in 0..200 {
            if self
                .ochre
                .read(|s| s.turns[&turn].status == TurnStatus::Running)
            {
                return (thread, turn);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the turn never started");
    }

    fn status(&self, turn: &TurnId) -> TurnStatus {
        self.ochre.read(|s| s.turns[turn].status.clone())
    }

    /// A thread with the given turns `(id, state, waiting)` and one user message each.
    async fn thread(&self, id: &str, extra: Value, turns: &[(&str, &str, bool)]) -> ThreadId {
        let mut thread = json!({
            "id": id, "project_id": self.project, "title": id, "provider": "claude-code",
            "model": null, "permission_mode": "supervised", "provider_session_id": null,
            "archived": false, "created_at": 1, "updated_at": 1,
        });
        for (k, v) in extra.as_object().into_iter().flatten() {
            thread[k] = v.clone();
        }
        let thread: Thread = serde_json::from_value(thread).unwrap();
        let mut rows = vec![];
        let mut items = vec![];
        for (n, (turn, state, waiting)) in turns.iter().enumerate() {
            let turn = format!("{id}-{turn}");
            rows.push(
                serde_json::from_value::<Turn>(json!({
                    "id": turn, "thread_id": id, "status": { "state": state },
                    "created_at": n + 1, "started_at": 1, "ended_at": 2, "waiting": waiting,
                }))
                .unwrap(),
            );
            items.push(
                serde_json::from_value::<Item>(json!({
                    "id": format!("{turn}-1u"), "thread_id": id, "turn_id": turn,
                    "kind": { "type": "user-message", "text": format!("question {n}") },
                    "created_at": n * 2 + 1,
                }))
                .unwrap(),
            );
            if !waiting {
                items.push(
                    serde_json::from_value::<Item>(json!({
                        "id": format!("{turn}-2a"), "thread_id": id, "turn_id": turn,
                        "kind": { "type": "assistant-text", "text": format!("answer {n}") },
                        "created_at": n * 2 + 2,
                    }))
                    .unwrap(),
                );
                items.push(
                    serde_json::from_value::<Item>(json!({
                        "id": format!("{turn}-3t"), "thread_id": id, "turn_id": turn,
                        "kind": { "type": "interrupt", "message": "tool-ish" },
                        "created_at": n * 2 + 2,
                    }))
                    .unwrap(),
                );
            }
        }
        self.ochre
            .dispatch(Command::ImportHistory {
                projects: self.ochre.list_projects(),
                threads: vec![thread],
                turns: rows,
                items,
            })
            .await
            .unwrap();
        ThreadId::from(id)
    }
}

#[tokio::test]
async fn thread_read_pages_by_position_newest_first() {
    let e = env().await;
    let turns: Vec<_> = (0..6)
        .map(|n| (format!("t{n}"), "completed", false))
        .collect();
    let turns: Vec<(&str, &str, bool)> =
        turns.iter().map(|(a, b, c)| (a.as_str(), *b, *c)).collect();
    let t = e.thread("th", json!({}), &turns).await;
    // Messages by default: two per turn, the newest 4 first page.
    let page = ok(call(
        &e.ochre,
        "thread_read",
        &json!({ "thread_id": t, "limit": 4 }),
    )
    .await);
    let positions: Vec<_> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["position"].as_u64().unwrap())
        .collect();
    assert_eq!(positions, vec![8, 9, 10, 11]);
    assert_eq!(page["next_position"], 11);
    assert_eq!(page["has_more"], false);
    assert_eq!(page["earlier_position"], 8);
    assert_eq!(page["thread"]["link"], format!("<ochre-thread://{t}>"));
    assert_eq!(page["recent_runs"].as_array().unwrap().len(), 6);
    // Older: before_position = earlier_position.
    let older = ok(call(
        &e.ochre,
        "thread_read",
        &json!({ "thread_id": t, "limit": 4, "before_position": 8 }),
    )
    .await);
    assert_eq!(older["items"][0]["position"], 4);
    assert_eq!(older["items"][3]["position"], 7);
    // From the start.
    let first = ok(call(
        &e.ochre,
        "thread_read",
        &json!({ "thread_id": t, "limit": 5, "after_position": -1 }),
    )
    .await);
    assert_eq!(first["items"][0]["position"], 0);
    assert_eq!(first["next_position"], 4);
    assert_eq!(first["has_more"], true);
    assert_eq!(first["earlier_position"], Value::Null);
    let rest = ok(call(
        &e.ochre,
        "thread_read",
        &json!({ "thread_id": t, "after_position": 4, "limit": 100 }),
    )
    .await);
    assert_eq!(rest["items"].as_array().unwrap().len(), 7);
    // Activity counts every item; text is cut to `max_chars_per_item`.
    let all = ok(call(
        &e.ochre,
        "thread_read",
        &json!({ "thread_id": t, "view": "activity", "limit": 100, "max_chars_per_item": 3 }),
    )
    .await);
    assert_eq!(all["items"].as_array().unwrap().len(), 18);
    assert_eq!(all["items"][0]["kind"]["text"], "que");
    assert_eq!(all["items"][0]["text_truncated"], true);
    assert_eq!(all["items"][0]["next_text_offset"], 3);
    let two = ok(call(
        &e.ochre,
        "thread_read",
        &json!({ "thread_id": t, "run_limit": 2 }),
    )
    .await);
    assert_eq!(two["recent_runs"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn thread_wait_takes_a_run_refuses_a_long_timeout_and_reports_the_outcome() {
    let e = env().await;
    let idle = e
        .thread("idle", json!({}), &[("a", "completed", false)])
        .await;
    let out = ok(call(&e.ochre, "thread_wait", &json!({ "thread_id": idle })).await);
    assert_eq!(out["run_id"], "idle-a");
    assert_eq!(out["status"], "completed");
    assert_eq!(out["timed_out"], false);
    assert_eq!(out["activity"], "idle");
    let named = ok(call(
        &e.ochre,
        "thread_wait",
        &json!({ "thread_id": idle, "run_id": "idle-a" }),
    )
    .await);
    assert_eq!(named["run_id"], "idle-a");
    for (ms, why) in [
        (60_000, "exceeds the 45000 ms maximum for thread_wait"),
        (0, "must be between 1 and 45000 ms"),
    ] {
        let refused = call(
            &e.ochre,
            "thread_wait",
            &json!({ "thread_id": idle, "timeout_ms": ms }),
        )
        .await
        .unwrap_err()
        .0;
        assert!(refused.contains(why), "{refused}");
    }
    assert!(
        call(
            &e.ochre,
            "thread_wait",
            &json!({ "thread_id": idle, "run_id": "other" })
        )
        .await
        .is_err()
    );
    let none = e.thread("fresh", json!({}), &[]).await;
    let out = ok(call(&e.ochre, "thread_wait", &json!({ "thread_id": none })).await);
    assert_eq!(out["status"], "idle");
    assert_eq!(out["run_id"], Value::Null);

    // A running run times out; the timeout is in milliseconds.
    let (busy, turn) = e.hang(None).await;
    let started = Instant::now();
    let out = ok(call(
        &e.ochre,
        "thread_wait",
        &json!({ "thread_id": busy, "timeout_ms": 80 }),
    )
    .await);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(out["timed_out"], true);
    assert_eq!(out["status"], "running");
    assert_eq!(out["run_id"], json!(turn));
    assert!(out.get("next").is_none(), "not a task of the caller's");
    // It ends when the run is interrupted while the call waits.
    let ochre = e.ochre.clone();
    let waiting = tokio::spawn({
        let busy = busy.clone();
        async move {
            call(
                &ochre,
                "thread_wait",
                &json!({ "thread_id": busy, "timeout_ms": 20000 }),
            )
            .await
        }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    ok(call(&e.ochre, "thread_interrupt", &json!({ "thread_id": busy })).await);
    let out = ok(waiting.await.unwrap());
    assert_eq!(out["timed_out"], false);
    assert_eq!(out["status"], "interrupted");
}

#[tokio::test]
async fn a_task_of_the_callers_that_times_out_says_what_to_do_next() {
    let e = env().await;
    let (parent, _) = e.hang(None).await;
    let (child, _) = e.hang(Some(&parent)).await;
    let out = ok(call_as(
        &e.ochre,
        "thread_wait",
        &json!({ "thread_id": child, "timeout_ms": 50 }),
        &Caller::Thread(parent),
    )
    .await);
    assert_eq!(out["timed_out"], true);
    assert!(
        out["next"]
            .as_str()
            .unwrap()
            .starts_with("Completion wakes this thread.")
    );
}

#[tokio::test]
async fn thread_wait_until_delegated_work_settled_waits_for_the_children() {
    let e = env().await;
    let lead = e
        .thread("lead", json!({}), &[("a", "completed", false)])
        .await;
    let (kid, _) = e.hang(Some(&lead)).await;
    let out = ok(call(
        &e.ochre,
        "thread_wait",
        &json!({ "thread_id": lead, "until_delegated_work_settled": true, "timeout_ms": 80 }),
    )
    .await);
    assert_eq!(out["timed_out"], true, "its task still works");
    let ochre = e.ochre.clone();
    let waiting = tokio::spawn({
        let lead = lead.clone();
        async move {
            call(&ochre, "thread_wait", &json!({ "thread_id": lead, "until_delegated_work_settled": true, "timeout_ms": 20000 })).await
        }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    e.ochre.interrupt(&kid).await.unwrap();
    // The task's result is handed over by hand, as a reader does.
    e.ochre.task_view(&lead, &kid, true).unwrap();
    let out = ok(waiting.await.unwrap());
    assert_eq!(out["timed_out"], false);
    assert_eq!(out["result_run"]["run_id"], "lead-a");
    assert_eq!(out["result_run"]["status"], "completed");
}

#[tokio::test]
async fn thread_interrupt_takes_a_run_a_reason_and_stop_and_replays_a_retry() {
    let e = env().await;
    let (t, first) = e.hang(None).await;
    let queued = e.ochre.send(&t, "hang").await.unwrap();
    let none = ok(call(
        &e.ochre,
        "thread_interrupt",
        &json!({ "thread_id": t, "run_id": queued }),
    )
    .await);
    assert_eq!(
        none["status"], "no_active_run",
        "a queued run is not interrupted"
    );
    let args = json!({ "thread_id": t, "run_id": first, "reason": "wrong plan", "client_request_id": "k1" });
    let out = ok(call(&e.ochre, "thread_interrupt", &args).await);
    assert_eq!(out["status"], "interrupt_requested");
    assert_eq!(out["run_id"], json!(first));
    let again = ok(call(&e.ochre, "thread_interrupt", &args).await);
    assert_eq!(
        again, out,
        "a retry with the same key returns the first answer"
    );
    let said = e.ochre.read(|s| {
        s.items.values().any(|i| matches!(&i.kind, ItemKind::Interrupt { message } if message == "Stopped by an agent: wrong plan"))
    });
    assert!(said);
    // The queue went on: the queued run was handed over.
    for _ in 0..100 {
        if e.status(&queued) == TurnStatus::Running {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(e.status(&queued), TurnStatus::Running);
    let stopped = ok(call(
        &e.ochre,
        "thread_interrupt",
        &json!({ "thread_id": t, "stop": true }),
    )
    .await);
    assert_eq!(stopped["run_id"], json!(queued));
    let idle = ok(call(&e.ochre, "thread_interrupt", &json!({ "thread_id": t })).await);
    assert_eq!(idle["status"], "no_active_run");
    assert!(
        call(
            &e.ochre,
            "thread_interrupt",
            &json!({ "thread_id": t, "reason": "x".repeat(2001) })
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn stop_holds_the_queue_and_stops_delegates() {
    let e = env().await;
    let (lead, first) = e.hang(None).await;
    let queued = e.ochre.send(&lead, "hang").await.unwrap();
    let (_, kid_turn) = e.hang(Some(&lead)).await;
    let out = ok(call(
        &e.ochre,
        "thread_interrupt",
        &json!({ "thread_id": lead, "stop": true }),
    )
    .await);
    assert_eq!(out["run_id"], json!(first));
    assert!(e.ochre.read(|s| s.turns[&queued].held));
    assert_eq!(e.status(&kid_turn), TurnStatus::Interrupted);
}

#[tokio::test]
async fn task_cancel_reaches_the_tasks_own_delegates_and_task_status_shows_waiting_for_children() {
    let e = env().await;
    let (lead, _) = e.hang(None).await;
    let kid = e.thread("kid", json!({ "delegated_from": { "parent_thread_id": lead, "wake": true, "delivered": false } }), &[("a", "completed", false)]).await;
    let (_, grandkid_turn) = e.hang(Some(&kid)).await;
    let me = Caller::Thread(lead);
    let status = ok(call_as(&e.ochre, "task_status", &json!({ "task_id": kid }), &me).await);
    assert_eq!(status["work_state"], "waiting_for_children");
    assert_eq!(status["has_pending_child_runs"], true);
    assert!(status["next"].is_string());
    assert!(status["summary"].is_null());
    let out = ok(call_as(
        &e.ochre,
        "task_cancel",
        &json!({ "task_id": kid, "reason": "not needed", "client_request_id": "c" }),
        &me,
    )
    .await);
    assert_eq!(out["status"], "cancel_requested");
    assert_eq!(e.status(&grandkid_turn), TurnStatus::Interrupted);
    // A thread that is a task is stopped with `task_cancel`, not `thread_interrupt`.
    let refused = call_as(
        &e.ochre,
        "thread_interrupt",
        &json!({ "thread_id": kid }),
        &me,
    )
    .await
    .unwrap_err();
    assert!(refused.0.contains("task_cancel"));
}

#[tokio::test]
async fn the_queue_edits_reorders_and_cancels() {
    let e = env().await;
    let (t, running) = e.hang(None).await;
    let a = e.ochre.send(&t, "first").await.unwrap();
    let b = e.ochre.send(&t, "second").await.unwrap();
    let c = e.ochre.send(&t, "third").await.unwrap();
    let ids = |v: &Value| -> Vec<String> {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["queued_run_id"].as_str().unwrap().to_owned())
            .collect()
    };
    let want = |order: &[&TurnId]| order.iter().map(|id| id.to_string()).collect::<Vec<_>>();
    let list = ok(call(
        &e.ochre,
        "queue",
        &json!({ "thread_id": t, "action": "list" }),
    )
    .await);
    assert_eq!(ids(&list), want(&[&a, &b, &c]));
    ok(call(
        &e.ochre,
        "queue",
        &json!({ "thread_id": t, "action": "edit", "queued_run_id": b, "text": "changed" }),
    )
    .await);
    let read = ok(call(
        &e.ochre,
        "queue",
        &json!({ "thread_id": t, "action": "read", "queued_run_id": b }),
    )
    .await);
    assert_eq!(read["text"], "changed");
    assert!(call(&e.ochre, "queue", &json!({ "thread_id": t, "action": "edit", "queued_run_id": b, "text": "x".repeat(100_001) })).await.is_err());
    ok(call(
        &e.ochre,
        "queue",
        &json!({ "thread_id": t, "action": "reorder", "queued_run_id": c, "before_run_id": a }),
    )
    .await);
    let list = ok(call(
        &e.ochre,
        "queue",
        &json!({ "thread_id": t, "action": "list" }),
    )
    .await);
    assert_eq!(ids(&list), want(&[&c, &a, &b]));
    ok(call(
        &e.ochre,
        "queue",
        &json!({ "thread_id": t, "action": "reorder", "queued_run_id": c, "before_run_id": null }),
    )
    .await);
    let list = ok(call(
        &e.ochre,
        "queue",
        &json!({ "thread_id": t, "action": "list" }),
    )
    .await);
    assert_eq!(ids(&list), want(&[&a, &b, &c]));
    ok(call(
        &e.ochre,
        "queue",
        &json!({ "thread_id": t, "action": "cancel", "queued_run_id": a }),
    )
    .await);
    let list = ok(call(
        &e.ochre,
        "queue",
        &json!({ "thread_id": t, "action": "list" }),
    )
    .await);
    assert_eq!(ids(&list), want(&[&b, &c]));
    // A run that is not queued is refused.
    assert!(
        call(
            &e.ochre,
            "queue",
            &json!({ "thread_id": t, "action": "edit", "queued_run_id": running, "text": "x" })
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn thread_send_checks_its_arguments() {
    let e = env().await;
    let t = e.thread("s", json!({}), &[("a", "completed", false)]).await;
    for (args, needle) in [
        (
            json!({ "thread_id": t, "message": "hi", "mode": "later" }),
            "`mode` is auto, queue, steer or restart",
        ),
        (
            json!({ "thread_id": t, "message": "hi", "mode": "steer", "fresh_context": true }),
            "never steers",
        ),
        (
            json!({ "thread_id": t, "message": "x".repeat(120_001) }),
            "at most 120000",
        ),
        (json!({ "thread_id": t }), "give `message`"),
    ] {
        let err = call(&e.ochre, "thread_send", &args).await.unwrap_err();
        assert!(err.0.contains(needle), "{}: {needle}", err.0);
    }
}

#[test]
fn tool_hints_are_t3s() {
    let defs = definitions();
    let hint = |name: &str, key: &str| -> Value {
        defs.iter().find(|d| d["name"] == name).unwrap()["annotations"][key].clone()
    };
    assert_eq!(hint("thread_wait", "title"), "Wait for an Ochre thread");
    assert_eq!(hint("thread_wait", "readOnlyHint"), true);
    assert_eq!(hint("thread_wait", "idempotentHint"), true);
    assert_eq!(
        hint("thread_read", "readOnlyHint"),
        false,
        "reading a result marks it delivered"
    );
    assert_eq!(hint("thread_read", "destructiveHint"), false);
    assert_eq!(hint("thread_send", "destructiveHint"), true);
    assert_eq!(hint("thread_send", "openWorldHint"), true);
    assert_eq!(hint("thread_interrupt", "destructiveHint"), true);
    assert_eq!(hint("task_cancel", "title"), "Cancel delegated task");
    assert_eq!(hint("task_status", "readOnlyHint"), false);
    assert_eq!(hint("worktree_status", "openWorldHint"), false);
    assert_eq!(hint("request_secret", "destructiveHint"), false);
    assert_eq!(hint("project_list", "readOnlyHint"), true);
    assert_eq!(hint("project_delete", "destructiveHint"), true);
    assert_eq!(hint("queue", "destructiveHint"), true);
    // Every tool says all four hints, and the outside list leaves out what only threads use.
    for d in &defs {
        assert!(
            d["annotations"]["destructiveHint"].is_boolean(),
            "{}",
            d["name"]
        );
    }
}

#[tokio::test]
async fn thread_send_modes_report_how_the_message_was_delivered() {
    let e = env().await;
    let (t, first) = e.hang(None).await;
    let queued = ok(call(
        &e.ochre,
        "thread_send",
        &json!({ "thread_id": t, "message": "hang", "mode": "queue" }),
    )
    .await);
    assert_eq!(queued["delivery"], "queued");
    assert_eq!(queued["status"], "queued");
    assert_eq!(queued["link"], format!("<ochre-thread://{t}>"));
    assert!(queued["message_id"].is_string());
    let again = ok(call(
        &e.ochre,
        "thread_send",
        &json!({ "thread_id": t, "message": "hang", "mode": "queue", "client_request_id": "once" }),
    )
    .await);
    let replay = ok(call(
        &e.ochre,
        "thread_send",
        &json!({ "thread_id": t, "message": "hang", "mode": "queue", "client_request_id": "once" }),
    )
    .await);
    assert_eq!(again, replay, "one run for one key");
    assert_eq!(e.ochre.read(|s| s.turns_of(&t).count()), 3);
    let restarted = ok(call(
        &e.ochre,
        "thread_send",
        &json!({ "thread_id": t, "message": "hang", "mode": "restart" }),
    )
    .await);
    assert_eq!(restarted["delivery"], "restarted");
    assert_eq!(e.status(&first), TurnStatus::Interrupted);
}

#[tokio::test]
async fn thread_update_shelve_and_list_follow_t3s_shapes() {
    let e = env().await;
    let t = e.thread("m", json!({}), &[("a", "completed", false)]).await;
    let out = ok(call(
        &e.ochre,
        "thread_update",
        &json!({ "thread_id": t, "action": "rename", "title": "New name\nsecond line" }),
    )
    .await);
    assert_eq!(out["title"], "New name");
    assert!(
        call(
            &e.ochre,
            "thread_update",
            &json!({ "thread_id": t, "action": "rename" })
        )
        .await
        .is_err()
    );
    assert!(
        call(
            &e.ochre,
            "thread_update",
            &json!({ "thread_id": t, "action": "regenerate_title", "title": "x" })
        )
        .await
        .is_err()
    );
    assert!(
        call(
            &e.ochre,
            "thread_shelve",
            &json!({ "thread_id": t, "action": "snooze" })
        )
        .await
        .unwrap_err()
        .0
        .contains("snoozed_until")
    );
    ok(call(
        &e.ochre,
        "thread_shelve",
        &json!({ "thread_id": t, "action": "snooze", "snoozed_until": "2099-01-01T00:00:00Z" }),
    )
    .await);
    ok(call(
        &e.ochre,
        "thread_shelve",
        &json!({ "thread_id": t, "action": "unsnooze" }),
    )
    .await);
    // The tool's `action` is required for transfers.
    assert!(
        call(&e.ochre, "thread_fork", &json!({ "thread_id": t }))
            .await
            .is_err()
    );
    // Listing: links, and `all_projects` leaves the project filter off.
    let list = ok(call(
        &e.ochre,
        "thread_list",
        &json!({ "project_id": "nothing", "all_projects": true }),
    )
    .await);
    assert_eq!(list["project_id"], Value::Null);
    assert_eq!(list["threads"][0]["link"], format!("<ochre-thread://{t}>"));
    assert_eq!(list["threads"][0]["thread_id"], json!(t));
    let none = ok(call(&e.ochre, "thread_list", &json!({ "project_id": "nothing" })).await);
    assert_eq!(none["total"], 0);
    let projects = ok(call(&e.ochre, "project_list", &json!({ "limit": 1 })).await);
    assert_eq!(projects["projects"].as_array().unwrap().len(), 1);
    assert_eq!(projects["next_cursor"], Value::Null);
}

#[tokio::test]
async fn force_stop_lets_go_of_the_agent_and_refuses_when_a_newer_run_started() {
    let e = env().await;
    let (t, first) = e.hang(None).await;
    assert!(e.ochre.has_live_session(&t));
    // It is for outside clients: an agent in a thread neither sees nor may call it.
    let me = Caller::Thread(t.clone());
    let refused = call_as(
        &e.ochre,
        "thread_force_stop",
        &json!({ "thread_id": t, "run_id": first }),
        &me,
    )
    .await
    .unwrap_err();
    assert!(refused.0.contains("external MCP client"), "{}", refused.0);
    let listed = ochre_mcp::handle(
        &e.ochre,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    )
    .await
    .unwrap();
    assert!(
        listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["name"] == "thread_force_stop")
    );
    let out = ok(call(
        &e.ochre,
        "thread_force_stop",
        &json!({ "thread_id": t, "run_id": first }),
    )
    .await);
    assert_eq!(
        out,
        json!({ "outcome": "released", "shared_with_thread_ids": [] })
    );
    assert_eq!(e.status(&first), TurnStatus::Interrupted);
    assert!(!e.ochre.has_live_session(&t));
    // A run that started after the one named is not stopped by a stale request.
    let (t2, old) = e.hang(None).await;
    ok(call(&e.ochre, "thread_interrupt", &json!({ "thread_id": t2 })).await);
    let newer = e.ochre.send(&t2, "hang").await.unwrap();
    for _ in 0..100 {
        if e.status(&newer) == TurnStatus::Running {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let stale = call(
        &e.ochre,
        "thread_force_stop",
        &json!({ "thread_id": t2, "run_id": old }),
    )
    .await
    .unwrap_err();
    assert!(stale.0.contains("nothing was force stopped"), "{}", stale.0);
    assert_eq!(e.status(&newer), TurnStatus::Running);
    // A task is stopped with `task_cancel`.
    let (kid, kid_run) = e.hang(Some(&t2)).await;
    let task = call(
        &e.ochre,
        "thread_force_stop",
        &json!({ "thread_id": kid, "run_id": kid_run }),
    )
    .await
    .unwrap_err();
    assert!(task.0.contains("task_cancel"), "{}", task.0);
}

#[tokio::test]
async fn a_launched_thread_wakes_its_caller_when_it_ends() {
    let e = env().await;
    let (me, _) = e.hang(None).await;
    let who = Caller::Thread(me.clone());
    let started = ok(call_as(
        &e.ochre,
        "thread_launch",
        &json!({ "title": "child", "message": "hang", "notify_on_completion": true }),
        &who,
    )
    .await);
    let child = ThreadId::from(started["thread_id"].as_str().unwrap());
    ok(call(&e.ochre, "thread_interrupt", &json!({ "thread_id": child })).await);
    // The caller is still in its turn, so the notice joins it.
    let mut text = None;
    for _ in 0..200 {
        text = e.ochre.read(|s| {
            s.items_of(&me).find_map(|i| match &i.kind {
                ItemKind::UserMessage { text } | ItemKind::NoticeMessage { text, .. }
                    if text.starts_with("The thread you launched") =>
                {
                    Some(text.clone())
                }
                _ => None,
            })
        });
        if text.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let text = text.expect("a notice for the caller");
    assert_eq!(e.ochre.read(|s| s.turns_of(&me).count()), 1);
    assert!(
        text.contains(&format!(
            "ended: interrupted. Read it with thread_read thread_id {child}"
        )),
        "{text}"
    );
}

#[tokio::test]
async fn a_thread_list_page_stays_under_the_output_limit_and_resumes_where_it_stopped() {
    let e = env().await;
    let big = "x".repeat(9_000);
    for n in 0..6 {
        e.thread(
            &format!("t{n}"),
            json!({ "title": format!("{n} {big}") }),
            &[("a", "completed", false)],
        )
        .await;
    }
    let first = ok(call(&e.ochre, "thread_list", &json!({ "limit": 6 })).await);
    let shown = first["threads"].as_array().unwrap().len();
    assert!((1..6).contains(&shown), "{shown}");
    assert!(first.to_string().len() <= 31_000);
    assert_eq!(first["next_cursor"], shown);
    let second = ok(call(
        &e.ochre,
        "thread_list",
        &json!({ "limit": 6, "cursor": shown }),
    )
    .await);
    let ids = |v: &Value| -> Vec<String> {
        v["threads"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["thread_id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert!(ids(&first).iter().all(|id| !ids(&second).contains(id)));
    assert_eq!(first["total"], second["total"]);
}

#[tokio::test]
async fn a_send_retry_key_is_not_reused_for_another_message() {
    let e = env().await;
    let (thread, _) = e.hang(None).await;
    let (other, _) = e.hang(None).await;
    let send = |thread: &ThreadId, message: &str| json!({ "thread_id": thread, "message": message, "mode": "queue", "client_request_id": "k1" });
    let first = ok(call(&e.ochre, "thread_send", &send(&thread, "one")).await);
    let again = ok(call(&e.ochre, "thread_send", &send(&thread, "one")).await);
    assert_eq!(
        first["run_id"], again["run_id"],
        "a retry is not sent twice"
    );
    for args in [send(&thread, "two"), send(&other, "one")] {
        let refused = call(&e.ochre, "thread_send", &args).await.unwrap_err().0;
        assert!(
            refused.contains("client_request_id k1 was already used for a different message, so this message was not sent."),
            "{refused}"
        );
    }
}

#[tokio::test]
async fn an_agents_messages_keep_their_order_and_a_long_queue_goes_first() {
    let e = env().await;
    let (target, running) = e.hang(None).await;
    let (sender, _) = e.hang(None).await;
    let send = async |message: &str, extra: Value| {
        let mut args = json!({ "thread_id": target, "message": message });
        for (k, v) in extra.as_object().unwrap() {
            args[k] = v.clone();
        }
        let sent = call_as(
            &e.ochre,
            "thread_send",
            &args,
            &Caller::Thread(sender.clone()),
        )
        .await;
        ok(sent)["delivery"].clone()
    };
    // One explicitly queued as a later turn holds nothing back.
    assert_eq!(
        send("a turn of its own", json!({ "mode": "queue" })).await,
        "queued"
    );
    assert_eq!(send("now", json!({})).await, "steered");
    // One that had to wait does: the next would overtake it.
    let schema = json!({ "output_schema": { "type": "object" } });
    assert_eq!(send("first", schema).await, "queued");
    assert_eq!(send("second", json!({})).await, "queued");
    assert_eq!(e.status(&running), TurnStatus::Running);
}

/// The tool definitions lead every request, so an agent that gets other ones than last time reads
/// its whole conversation again at full price (`two_launches_of_a_thread_start_claude_code_the_same`
/// in ochre-engine guards the rest). For every provider, whatever happens to the thread meanwhile.
#[tokio::test]
async fn a_threads_tools_are_the_same_bytes_every_time() {
    let e = env().await;
    let list = async |thread: &ThreadId| {
        let answer = ochre_mcp::handle_as(
            &e.ochre,
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
            &Caller::Thread(thread.clone()),
        )
        .await
        .unwrap();
        answer["result"]["tools"].to_string()
    };
    let mut settings = e.ochre.settings();
    for provider in ProviderKind::SUPPORTED {
        let mut p = settings.provider(provider);
        p.enabled = true;
        settings.providers.insert(provider, p);
    }
    e.ochre.update_settings(settings).unwrap();
    for provider in ProviderKind::SUPPORTED {
        let start = async || {
            e.ochre
                .launch_thread(ochre_engine::LaunchThread {
                    project_id: e.project.clone(),
                    title: "one".into(),
                    provider,
                    provider_instance: None,
                    model: None,
                    model_options: Default::default(),
                    permission_mode: PermissionMode::Supervised,
                    prompt: None,
                    delegated_from: None,
                })
                .await
                .unwrap()
                .0
        };
        let thread = start().await;
        let first = list(&thread).await;
        assert!(first.len() > 10_000, "{provider:?}: {}", first.len());
        e.ochre.rename_thread(&thread, "two").await.unwrap();
        e.ochre
            .set_thread_settings(
                &thread,
                Some("another".into()),
                Default::default(),
                PermissionMode::FullAccess,
            )
            .await
            .unwrap();
        assert_eq!(list(&thread).await, first, "{provider:?}");
        assert_eq!(list(&start().await).await, first, "{provider:?}");
    }
}
