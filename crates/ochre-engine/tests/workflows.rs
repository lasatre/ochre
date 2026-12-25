//! Workflows on the real facade: an agent step runs a thread on the scripted `ochre-fake-claude`,
//! hidden from lists, and the run reads its reply.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::workflows::StartSpec;
use ochre_engine::{Config, Ochre};
use serde_json::json;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_agent_step_runs_in_a_hidden_thread_and_returns_its_reply() {
    let home = ochre_testdir::tempdir().unwrap();
    let work = ochre_testdir::tempdir().unwrap();
    let workflows = home.path().join("workflows");
    std::fs::create_dir_all(&workflows).unwrap();
    std::fs::write(
        workflows.join("hello.ts"),
        r#"
const { workflow, agent, title } = T3;
workflow("hello", { version: 1, payload: Schema.Struct({ who: Schema.String }) },
  Effect.fn(function* (p: { who: string }) {
    yield* title(`Hello ${p.who}`);
    const r = yield* agent("greet", { project: process_root, brief: `say hi to ${p.who}` });
    return r.value;
  }));
"#
        .replace(
            "process_root",
            &format!("{:?}", work.path().to_string_lossy()),
        )
        .replace("\\\\", "/"),
    )
    .unwrap();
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
        .create_project("", work.path().to_str().unwrap())
        .await
        .unwrap();
    let mut settings = ochre.settings();
    settings.workflows_enabled = true;
    ochre.update_settings(settings).unwrap();
    let engine = ochre.workflows().unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !engine.enabled() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(engine.enabled());
    engine.reload();
    let started = engine
        .start(StartSpec {
            workflow: "hello".into(),
            payload: json!({ "who": "Ada" }),
            ..Default::default()
        })
        .unwrap();
    let mut status = String::new();
    while Instant::now() < deadline {
        status = engine.run(&started.run_id).unwrap().run.status;
        if status == "completed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let view = engine.run(&started.run_id).unwrap();
    assert_eq!(status, "completed", "{:?}", view.run.error);
    assert_eq!(view.run.title, "Hello Ada");
    let result = view.run.result.unwrap();
    assert!(
        result.as_str().unwrap().starts_with("echo: say hi to Ada"),
        "{result}"
    );
    // The agent's thread is linked to its step, so lists leave it out.
    let thread = engine.step_thread(&started.run_id, "greet").unwrap();
    let linked = ochre.read(|s| {
        s.threads
            .get(&ThreadId::from(thread.as_str()))
            .and_then(|t| t.workflow.clone())
    });
    assert_eq!(linked.unwrap().step, "greet");
    assert_eq!(engine.thread_owner(&thread).unwrap().1, "greet");
    let _ = project;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_agent_with_returns_hands_its_result_in_through_submit_output() {
    let home = ochre_testdir::tempdir().unwrap();
    let work = ochre_testdir::tempdir().unwrap();
    let workflows = home.path().join("workflows");
    std::fs::create_dir_all(&workflows).unwrap();
    std::fs::write(
        workflows.join("audit.ts"),
        r#"
const { workflow, agent } = T3;
workflow("audit", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () {
    const r = yield* agent("scan", { project: "PROJECT", brief: "list things, take your time",
      returns: Schema.Struct({ items: Schema.Array(Schema.String) }) });
    return r.value;
  }));
"#
        .replace("PROJECT", &work.path().to_string_lossy().replace('\\', "/")),
    )
    .unwrap();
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
    ochre
        .create_project("", work.path().to_str().unwrap())
        .await
        .unwrap();
    let mut settings = ochre.settings();
    settings.workflows_enabled = true;
    ochre.update_settings(settings).unwrap();
    let engine = ochre.workflows().unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !engine.enabled() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    engine.reload();
    let started = engine
        .start(StartSpec {
            workflow: "audit".into(),
            payload: json!({}),
            ..Default::default()
        })
        .unwrap();
    // The agent's turn carries the schema, so the instructions name `submit_output`.
    let thread = loop {
        if let Some(t) = engine.step_thread(&started.run_id, "scan") {
            break ThreadId::from(t.as_str());
        }
        assert!(Instant::now() < deadline, "the agent never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    // The agent hands in a result that does not fit, then one that does.
    let bad = loop {
        match ochre.submit_output(&thread, r#"{"items":3}"#).await {
            Err(e) if e.contains("not asked") => {
                assert!(Instant::now() < deadline);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            other => break other,
        }
    };
    assert!(bad.unwrap_err().contains("does not match"));
    ochre
        .submit_output(&thread, r#"{"items":["a","b"]}"#)
        .await
        .unwrap();
    let mut status = String::new();
    while Instant::now() < deadline {
        status = engine.run(&started.run_id).unwrap().run.status;
        if status == "completed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let view = engine.run(&started.run_id).unwrap();
    assert_eq!(status, "completed", "{:?}", view.run.error);
    assert_eq!(view.run.result, Some(json!({ "items": ["a", "b"] })));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issues_go_through_the_tracker_layer_and_pull_requests_take_the_other_actions() {
    let home = ochre_testdir::tempdir().unwrap();
    let work = ochre_testdir::tempdir().unwrap();
    let git = |args: &[&str]| {
        assert!(
            std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(work.path())
                .status()
                .unwrap()
                .success()
        );
    };
    git(&["init", "-q"]);
    git(&["commit", "-q", "--allow-empty", "-m", "init"]);
    git(&["remote", "add", "origin", "https://github.com/o/r.git"]);
    // Never the real host.
    git(&["config", "http.proxy", "http://127.0.0.1:9"]);
    let state = work.path().join(".git/ochre-fake-gh.json");
    std::fs::write(
        &state,
        json!({
            "pulls": [{
                "number": 3, "title": "Done", "body": "", "state": "closed",
                "merged_at": "2026-12-01T00:00:00Z", "draft": false,
                "html_url": "https://github.com/o/r/pull/3",
                "base": { "ref": "main" },
                "head": { "ref": "feature", "sha": "abc1234def5678", "repo": { "full_name": "o/r" } },
                "user": { "login": "tester" }, "updated_at": "2026-12-02T00:00:00Z",
            }],
            "issues": [{
                "repo": "o/r", "number": 5, "title": "Crash", "body": "It crashes",
                "state": "OPEN", "created_at": "2026-12-01T10:00:00Z",
                "updated_at": "2026-12-02T10:00:00Z", "author": "ada", "assignees": [],
                "labels": ["bug"], "comments": [], "events": [], "closing_prs": [],
            }],
        })
        .to_string(),
    )
    .unwrap();
    let workflows = home.path().join("workflows");
    std::fs::create_dir_all(&workflows).unwrap();
    std::fs::write(
        workflows.join("triage.ts"),
        r#"
const { workflow, step, issues, pullRequests } = T3;
workflow("triage", { version: 1, payload: Schema.Struct({}) },
  Effect.fn(function* () {
    return yield* step("act", { returns: Schema.Struct({ count: Schema.Number, state: Schema.String, states: Schema.Array(Schema.String) }) },
      Effect.gen(function* () {
        const rows = yield* issues.list({ project: "PROJECT" });
        const read = yield* issues.read(rows[0]);
        yield* issues.comment(rows[0], "Looking");
        yield* issues.setState(rows[0], "Not planned");
        yield* pullRequests.act({ project: "PROJECT", url: "https://github.com/o/r/pull/3" }, "delete-branch");
        return { count: rows.length, state: read.state.name, states: read.states.map((s: { name: string }) => s.name) };
      }));
  }));
"#
        .replace("PROJECT", &work.path().to_string_lossy().replace('\\', "/")),
    )
    .unwrap();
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
    ochre
        .create_project("", work.path().to_str().unwrap())
        .await
        .unwrap();
    let mut settings = ochre.settings();
    settings.workflows_enabled = true;
    ochre.update_settings(settings).unwrap();
    let engine = ochre.workflows().unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !engine.enabled() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    engine.reload();
    let started = engine
        .start(StartSpec {
            workflow: "triage".into(),
            payload: json!({}),
            ..Default::default()
        })
        .unwrap();
    let mut status = String::new();
    while Instant::now() < deadline {
        status = engine.run(&started.run_id).unwrap().run.status;
        if status == "completed" || status == "failed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let view = engine.run(&started.run_id).unwrap();
    assert_eq!(status, "completed", "{:?}", view.run.error);
    let result = view.run.result.unwrap();
    assert_eq!(result["count"], 1);
    assert_eq!(result["state"], "Open");
    assert!(
        result["states"]
            .as_array()
            .unwrap()
            .contains(&json!("Not planned")),
        "{result}"
    );
    let after: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
    assert_eq!(after["issues"][0]["comments"][0]["body"], "Looking");
    assert_eq!(after["issues"][0]["state"], "CLOSED");
    assert_eq!(after["issues"][0]["state_reason"], "NOT_PLANNED");
    assert_eq!(after["deleted_branches"], json!(["feature"]));
}
