//! The pull request and CI tools over the agent surface: who sees them, who may call them, and
//! that each is wired to the engine, against the fake `gh`.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::{Config, Ochre};
use ochre_mcp::tools::{Caller, call, call_as};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const TOOLS: [&str; 11] = [
    "pull_request_list",
    "pull_request_read",
    "pull_request_create",
    "pull_request_update",
    "pull_request_respond",
    "pull_request_review",
    "pull_request_merge",
    "ci_logs",
    "ci_rerun",
    "write_pull_request_guides",
    "read_pull_request_guide",
];

/// A fake the engine's own tests use, built beside this test's binary.
fn fake(bin: &str) -> PathBuf {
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
    let ok = std::process::Command::new(cargo)
        .args(["build", "-q", "-p", "ochre-engine", "--bin", bin])
        .status()
        .unwrap()
        .success();
    assert!(ok, "{bin} builds");
    beside().expect("the fake is built beside the tests")
}

fn git(dir: &Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

struct Env {
    ochre: Ochre,
    repo: PathBuf,
    project: ProjectId,
    _dirs: Vec<ochre_testdir::TempDir>,
}

/// A checkout on branch `feat`; `github` gives it an `origin` on GitHub.
async fn env(github: bool) -> Env {
    let home = ochre_testdir::tempdir().unwrap();
    let repo_dir = ochre_testdir::tempdir().unwrap();
    let repo = repo_dir.path().to_path_buf();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
    if github {
        git(
            &repo,
            &["remote", "add", "origin", "https://github.com/o/r.git"],
        );
        // Never the real host.
        git(&repo, &["config", "http.proxy", "http://127.0.0.1:9"]);
    }
    git(&repo, &["checkout", "-q", "-b", "feat"]);
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(fake("ochre-fake-claude")),
        opencode_binary: None,
        gh_binary: Some(fake("ochre-fake-gh")),
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let project = ochre
        .create_project("", repo.to_str().unwrap())
        .await
        .unwrap();
    Env {
        ochre,
        repo,
        project,
        _dirs: vec![home, repo_dir],
    }
}

impl Env {
    /// An idle thread with a permission mode.
    async fn thread(&self, id: &str, mode: &str) -> ThreadId {
        let thread: Thread = serde_json::from_value(json!({
            "id": id, "project_id": self.project, "title": id, "provider": "claude-code",
            "model": null, "permission_mode": mode, "provider_session_id": null,
            "archived": false, "created_at": 1, "updated_at": 1,
        }))
        .unwrap();
        let status = json!({ "state": "completed" });
        let turn: Turn = serde_json::from_value(json!({
            "id": format!("{id}-turn"), "thread_id": id, "status": status,
            "created_at": 1, "started_at": 1, "ended_at": 2,
        }))
        .unwrap();
        let items: Vec<Item> = serde_json::from_value(json!([
            { "id": format!("{id}-item"), "thread_id": id, "turn_id": format!("{id}-turn"),
              "kind": { "type": "user-message", "text": "hi" }, "created_at": 1 },
        ]))
        .unwrap();
        self.ochre
            .dispatch(Command::ImportHistory {
                projects: self.ochre.list_projects(),
                threads: vec![thread],
                turns: vec![turn],
                items,
            })
            .await
            .unwrap();
        ThreadId::from(id)
    }

    /// A thread whose turn is running (the fake agent waits for an interrupt).
    async fn running_thread(&self, mode: PermissionMode) -> ThreadId {
        let (thread, _) = self
            .ochre
            .launch_thread(ochre_engine::LaunchThread {
                project_id: self.project.clone(),
                title: String::new(),
                provider: ProviderKind::ClaudeCode,
                provider_instance: None,
                model: None,
                model_options: Default::default(),
                permission_mode: mode,
                prompt: Some("hang".into()),
                delegated_from: None,
            })
            .await
            .unwrap();
        for _ in 0..400 {
            if self.ochre.read(|s| s.open_turn(&thread).is_some()) {
                return thread;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("the turn never started");
    }

    fn state_path(&self) -> PathBuf {
        self.repo.join(".git/ochre-fake-gh.json")
    }
    fn state(&self) -> Value {
        std::fs::read_to_string(self.state_path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_else(|| json!({ "pulls": [] }))
    }
    fn set_state(&self, v: Value) {
        std::fs::write(self.state_path(), v.to_string()).unwrap();
    }
    fn open_pull(&self) {
        self.set_state(json!({ "pulls": [{
            "number": 1, "title": "Add x", "body": "Body",
            "html_url": "https://github.com/o/r/pull/1",
            "base": { "ref": "main" }, "head": { "ref": "feat", "sha": "abc123" },
            "state": "open", "merged_at": null, "draft": false, "user": { "login": "tester" },
        }] }));
    }
}

fn names(list: &Value) -> Vec<String> {
    list["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

async fn tools_for(e: &Env, caller: &Caller) -> Vec<String> {
    let reply = ochre_mcp::handle_as(
        &e.ochre,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
        caller,
    )
    .await
    .unwrap();
    names(&reply["result"])
}

#[tokio::test]
async fn a_thread_without_a_forge_does_not_see_or_reach_the_pull_request_tools() {
    let e = env(false).await;
    let t = e.thread("t1", "supervised").await;
    let seen = tools_for(&e, &Caller::Thread(t.clone())).await;
    assert!(
        TOOLS.iter().all(|n| !seen.contains(&(*n).to_owned())),
        "{seen:?}"
    );
    assert!(
        seen.contains(&"link_pull_request".to_owned()),
        "linking stays"
    );
    let err = call_as(
        &e.ochre,
        "pull_request_list",
        &json!({}),
        &Caller::Thread(t.clone()),
    )
    .await
    .unwrap_err();
    assert_eq!(err.0, "unknown tool pull_request_list");
    let found = call_as(
        &e.ochre,
        "tool_search",
        &json!({ "query": "pull_request_read ci_logs" }),
        &Caller::Thread(t),
    )
    .await
    .unwrap();
    assert_eq!(found["tools"], json!([]));
}

#[tokio::test]
async fn a_thread_on_github_sees_them_and_so_does_an_outside_client() {
    let e = env(true).await;
    let t = e.thread("t1", "supervised").await;
    let seen = tools_for(&e, &Caller::Thread(t.clone())).await;
    assert!(
        TOOLS.iter().all(|n| seen.contains(&(*n).to_owned())),
        "{seen:?}"
    );
    let outside = tools_for(&e, &Caller::Outside).await;
    assert!(TOOLS.iter().all(|n| outside.contains(&(*n).to_owned())));
    let found = call_as(
        &e.ochre,
        "tool_search",
        &json!({ "query": "ci_rerun" }),
        &Caller::Thread(t),
    )
    .await
    .unwrap();
    assert_eq!(found["tools"][0]["name"], "ci_rerun");
}

#[tokio::test]
async fn reads_use_the_calling_threads_branch_and_outside_clients_name_a_thread() {
    let e = env(true).await;
    e.open_pull();
    let t = e.thread("t1", "supervised").await;
    // A thread agent needs no live turn to read, and defaults to its own branch's PR.
    let read = call_as(
        &e.ochre,
        "pull_request_read",
        &json!({}),
        &Caller::Thread(t.clone()),
    )
    .await
    .unwrap();
    assert_eq!(read["number"], 1);
    assert_eq!(read["head_sha"], "abc123");
    assert_eq!(read["repository"], "o/r");
    let listed = call_as(
        &e.ochre,
        "pull_request_list",
        &json!({}),
        &Caller::Thread(t.clone()),
    )
    .await
    .unwrap();
    assert_eq!(listed["pull_requests"][0]["title"], "Add x");
    // Outside, a thread or project says where.
    let err = call(
        &e.ochre,
        "pull_request_read",
        &json!({ "number": 1, "repository": "o/r" }),
    )
    .await
    .unwrap_err();
    assert!(err.0.starts_with("Pass thread_id"), "{}", err.0);
    let by_thread = call(&e.ochre, "pull_request_read", &json!({ "thread_id": t }))
        .await
        .unwrap();
    assert_eq!(by_thread["number"], 1);
    let by_project = call(
        &e.ochre,
        "pull_request_list",
        &json!({ "project_id": e.project }),
    )
    .await
    .unwrap();
    assert_eq!(by_project["pull_requests"].as_array().unwrap().len(), 1);
    let by_url = call(
        &e.ochre,
        "pull_request_read",
        &json!({ "thread_id": t, "url": "https://github.com/o/r/pull/1", "include": ["body"] }),
    )
    .await
    .unwrap();
    assert_eq!(by_url["body"], "Body");
}

#[tokio::test]
async fn bad_arguments_are_refused_before_github_is_asked() {
    let e = env(true).await;
    e.open_pull();
    let t = e.thread("t1", "supervised").await;
    let bad = |name: &'static str, args: Value| {
        let (ochre, t) = (&e.ochre, t.clone());
        async move {
            let mut args = args;
            args["thread_id"] = json!(t);
            call(ochre, name, &args).await.unwrap_err().0
        }
    };
    assert!(
        bad("pull_request_list", json!({ "limit": 101 }))
            .await
            .contains("`limit`")
    );
    assert!(
        bad("pull_request_list", json!({ "state": "nope" }))
            .await
            .contains("`state`")
    );
    assert!(
        bad("pull_request_list", json!({ "query": "x".repeat(201) }))
            .await
            .contains("200")
    );
    assert!(
        bad("pull_request_read", json!({ "include": ["secrets"] }))
            .await
            .contains("`include`")
    );
    assert!(
        bad("pull_request_update", json!({ "add_labels": [] }))
            .await
            .contains("1 to 25")
    );
    assert!(
        bad("pull_request_review", json!({ "verdict": "maybe" }))
            .await
            .contains("`verdict`")
    );
    assert!(
        bad("pull_request_merge", json!({}))
            .await
            .contains("expected_head_sha")
    );
    assert!(
        bad("ci_logs", json!({ "tail_lines": 2001 }))
            .await
            .contains("`tail_lines`")
    );
    assert!(
        bad("pull_request_create", json!({ "title": "t" }))
            .await
            .contains("`body`")
    );
}

#[tokio::test]
async fn writes_need_the_callers_live_turn_and_stay_within_its_mode() {
    let e = env(true).await;
    e.open_pull();
    let idle = e.thread("idle", "supervised").await;
    let err = call_as(
        &e.ochre,
        "pull_request_update",
        &json!({ "title": "New" }),
        &Caller::Thread(idle.clone()),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.0,
        "The calling provider no longer owns an active thread run."
    );
    assert_eq!(e.state()["pulls"][0]["title"], "Add x", "nothing was sent");

    let busy = e.running_thread(PermissionMode::Supervised).await;
    let done = call_as(
        &e.ochre,
        "pull_request_update",
        &json!({ "title": "New" }),
        &Caller::Thread(busy.clone()),
    )
    .await
    .unwrap();
    assert_eq!(done["number"], 1);
    assert_eq!(e.state()["pulls"][0]["title"], "New");

    // Another thread above the caller's own mode is refused, as for every write.
    let powerful = e.thread("powerful", "full-access").await;
    let err = call_as(
        &e.ochre,
        "pull_request_update",
        &json!({ "thread_id": powerful, "title": "Hijack" }),
        &Caller::Thread(busy.clone()),
    )
    .await
    .unwrap_err();
    assert!(
        err.0.contains("above this caller's supervised limit"),
        "{}",
        err.0
    );
    assert_eq!(e.state()["pulls"][0]["title"], "New");
    e.ochre.interrupt(&busy).await.unwrap();
}

#[tokio::test]
async fn an_outside_client_drives_a_pull_request_from_open_to_merged() {
    let e = env(true).await;
    e.open_pull();
    let t = e.thread("t1", "supervised").await;
    let go = |name: &'static str, args: Value| {
        let (ochre, t) = (&e.ochre, t.clone());
        async move {
            let mut args = args;
            args["thread_id"] = json!(t);
            call(ochre, name, &args)
                .await
                .unwrap_or_else(|e| panic!("{name}: {}", e.0))
        }
    };
    let responded = go("pull_request_respond", json!({ "body": "Thanks" })).await;
    assert_eq!(
        (responded["replied"].clone(), responded["resolved"].clone()),
        (json!(true), Value::Null)
    );
    go(
        "pull_request_review",
        json!({ "verdict": "approve", "expected_head_sha": "abc123" }),
    )
    .await;
    assert_eq!(
        e.state()["submitted_reviews"][0]["review"]["event"],
        "APPROVE"
    );
    let merged = go(
        "pull_request_merge",
        json!({ "expected_head_sha": "abc123", "method": "squash" }),
    )
    .await;
    assert_eq!(merged["state"], "merged");
    assert_eq!(merged["url"], "https://github.com/o/r/pull/1");
    // CI tools answer the same shapes.
    let logs = go("ci_logs", json!({})).await;
    assert_eq!(logs["checks"], json!([]));
    let rerun = go("ci_rerun", json!({})).await;
    assert_eq!(rerun["checks"], json!([]));
}

#[tokio::test]
async fn artifacts_are_named_then_read_one_at_a_time() {
    let e = env(true).await;
    e.open_pull();
    let path = e.repo.join(".git/ochre-fake-gh.json");
    let mut state: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let rows: Vec<Value> = (1..=7)
        .map(|n| {
            json!({
                "number": n, "name": format!("report-{n}"), "type": "generic",
                "body": format!("body {n}"), "commit_oid": "abc123",
                "updated_at": "2026-12-02T00:00:00Z", "updated_by_actor": null,
            })
        })
        .collect();
    state["pulls"][0]["artifacts"] = json!(rows);
    std::fs::write(&path, state.to_string()).unwrap();
    let t = e.thread("t1", "supervised").await;
    let read = async |mut args: Value| {
        args["thread_id"] = json!(t);
        call(&e.ochre, "pull_request_read", &args).await.unwrap()["artifacts"].clone()
    };
    let first = read(json!({ "include": ["artifacts"] })).await;
    assert_eq!(first["items"].as_array().unwrap().len(), 5);
    assert!(first["items"][0].get("body").is_none());
    let next = read(json!({ "cursor": first["next_cursor"] })).await;
    assert_eq!(next["items"][1]["name"], "report-7");
    assert!(next["next_cursor"].is_null());
    // One on a later page: the cursor keeps the name.
    let named = read(json!({ "artifact": "report-7" })).await;
    assert_eq!(named["items"], json!([]));
    let found = read(json!({ "cursor": named["next_cursor"] })).await;
    assert_eq!(found["items"][0]["body"], "body 7");
    assert_eq!(
        read(json!({ "artifact": 2 })).await["items"][0]["body"],
        "body 2"
    );
}
