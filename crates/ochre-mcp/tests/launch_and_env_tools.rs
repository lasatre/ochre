//! T3's `thread_launch`, `create_threads`, `send_to_user`, the environment preferences and the
//! project settings `project_update` keeps, as an agent in a thread and as an outside client.
#![expect(clippy::unwrap_used, reason = "tests")]

use std::path::Path;
use std::time::Duration;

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
    project: ProjectId,
    root: std::path::PathBuf,
    _dirs: Vec<ochre_testdir::TempDir>,
}

async fn env() -> Env {
    let home = ochre_testdir::tempdir().unwrap();
    let repo = ochre_testdir::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(repo.path().join("a.txt"), "a\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-qm", "init"]);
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
        root: repo.path().to_path_buf(),
        _dirs: vec![home, repo],
    }
}

impl Env {
    /// A thread in `mode` with a turn that hangs until interrupted, and is running.
    async fn hang(&self, mode: PermissionMode) -> ThreadId {
        let (thread, turn) = self
            .ochre
            .launch_thread(ochre_engine::LaunchThread {
                project_id: self.project.clone(),
                title: "hang".into(),
                provider: ProviderKind::ClaudeCode,
                provider_instance: None,
                model: Some("sonnet".into()),
                model_options: Default::default(),
                permission_mode: mode,
                prompt: Some("hang".into()),
                delegated_from: None,
            })
            .await
            .unwrap();
        let turn = turn.unwrap();
        for _ in 0..200 {
            if self
                .ochre
                .read(|s| s.turns[&turn].status == TurnStatus::Running)
            {
                return thread;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the turn never started");
    }
}

#[tokio::test]
async fn thread_launch_follows_t3s_arguments_and_reports_a_link() {
    let e = env().await;
    let missing = call(
        &e.ochre,
        "thread_launch",
        &json!({ "project_id": e.project }),
    )
    .await
    .unwrap_err();
    assert!(missing.0.contains("title"), "{}", missing.0);
    for (args, needle) in [
        (
            json!({ "project_id": e.project, "title": "t", "workspace_strategy": { "type": "sideways" } }),
            "workspace_strategy.type",
        ),
        (
            json!({ "project_id": e.project, "title": "t", "workspace_strategy": { "type": "existing_worktree" } }),
            "worktree_path",
        ),
        (
            json!({ "project_id": e.project, "title": "t", "generate_title": true }),
            "Title generation requires",
        ),
        (
            json!({ "project_id": e.project, "title": "t", "output_schema": { "type": "object" } }),
            "needs a message",
        ),
        (
            json!({ "project_id": e.project, "title": "t", "message": "x".repeat(120_001) }),
            "at most 120000",
        ),
        (json!({ "title": "t" }), "project_id"),
        (
            json!({ "project_id": e.project, "title": "t", "runtime_mode": "turbo" }),
            "runtime_mode",
        ),
    ] {
        let err = call(&e.ochre, "thread_launch", &args).await.unwrap_err();
        assert!(err.0.contains(needle), "{}: {needle}", err.0);
    }
    let args = json!({
        "project_id": e.project, "title": "Fix it", "client_request_id": "go",
        "model_selection": { "provider": "claude-code", "model": "sonnet" },
        "runtime_mode": "accept-edits",
    });
    let out = ok(call(&e.ochre, "thread_launch", &args).await);
    let thread = ThreadId::from(out["thread_id"].as_str().unwrap());
    assert_eq!(out["link"], format!("<ochre-thread://{thread}>"));
    assert_eq!(out["project_id"], json!(e.project));
    assert_eq!(out["model_selection"]["provider"], "claude-code");
    assert_eq!(out["model_selection"]["model"], "sonnet");
    assert_eq!(out["run_id"], Value::Null, "no message: the thread is idle");
    let t = e.ochre.read(|s| s.threads[&thread].clone());
    assert_eq!(
        (t.title.as_str(), t.permission_mode),
        ("Fix it", PermissionMode::AcceptEdits)
    );
    // A retry with the key returns the same thread.
    let again = ok(call(&e.ochre, "thread_launch", &args).await);
    assert_eq!(again["thread_id"], out["thread_id"]);
    assert_eq!(e.ochre.read(|s| s.threads.len()), 1);
    // `thread_list` finds it by the key without launching (T3 #57518).
    let ids = |args: Value, caller: Caller| {
        let ochre = e.ochre.clone();
        async move {
            let out = ok(call_as(&ochre, "thread_list", &args, &caller).await);
            out["threads"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["thread_id"].clone())
                .collect::<Vec<_>>()
        }
    };
    call(
        &e.ochre,
        "thread_launch",
        &json!({ "project_id": e.project, "title": "other", "client_request_id": "other" }),
    )
    .await
    .unwrap();
    let go = json!({ "all_projects": true, "client_request_id": "go" });
    assert_eq!(
        ids(go.clone(), Caller::Outside).await,
        [out["thread_id"].clone()]
    );
    // Not another caller's launch, an unknown key, or another project's threads.
    assert!(ids(go, Caller::Thread(thread.clone())).await.is_empty());
    for args in [
        json!({ "all_projects": true, "client_request_id": "never" }),
        json!({ "project_id": "nothing", "client_request_id": "go" }),
    ] {
        assert!(ids(args, Caller::Outside).await.is_empty());
    }
    // Plan mode is the interaction mode.
    let plan = ok(call(
        &e.ochre,
        "thread_launch",
        &json!({ "project_id": e.project, "title": "p", "interaction_mode": "plan" }),
    )
    .await);
    let plan = ThreadId::from(plan["thread_id"].as_str().unwrap());
    assert_eq!(
        e.ochre.read(|s| s.threads[&plan].permission_mode),
        PermissionMode::Plan
    );
    // A message starts a run, and attachments become part of it.
    std::fs::write(e.root.join("note.txt"), "note").unwrap();
    let started = ok(call(
        &e.ochre,
        "thread_launch",
        &json!({ "project_id": e.project, "title": "go", "message": "hang", "attachments": [{ "path": e.root.join("note.txt") }] }),
    )
    .await);
    assert!(started["run_id"].is_string());
    assert!(started["status"].is_string());
    let run = TurnId::from(started["run_id"].as_str().unwrap());
    let text = e.ochre.turn_message(&run).unwrap();
    assert!(text.starts_with("hang"), "{text}");
    assert!(text.contains("note.txt"), "{text}");
    call(
        &e.ochre,
        "thread_interrupt",
        &json!({ "thread_id": started["thread_id"], "stop": true }),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_thread_launches_within_its_own_modes_and_inherits_its_model() {
    let e = env().await;
    let me = e.hang(PermissionMode::Supervised).await;
    let who = Caller::Thread(me.clone());
    let refused = call_as(
        &e.ochre,
        "thread_launch",
        &json!({ "title": "t", "runtime_mode": "full-access" }),
        &who,
    )
    .await
    .unwrap_err();
    assert!(
        refused.0.contains("broader than this thread's supervised"),
        "{}",
        refused.0
    );
    let out = ok(call_as(
        &e.ochre,
        "thread_launch",
        &json!({ "title": "child" }),
        &who,
    )
    .await);
    let child = ThreadId::from(out["thread_id"].as_str().unwrap());
    let t = e.ochre.read(|s| s.threads[&child].clone());
    assert_eq!(t.project_id, e.project, "its own project");
    assert_eq!(t.model.as_deref(), Some("sonnet"), "its own model");
    assert_eq!(t.permission_mode, PermissionMode::Supervised);
    // Plan mode in the caller is inherited, not widened.
    let planner = Caller::Thread(e.hang(PermissionMode::Plan).await);
    let out = ok(call_as(
        &e.ochre,
        "thread_launch",
        &json!({ "title": "child" }),
        &planner,
    )
    .await);
    let planned = ThreadId::from(out["thread_id"].as_str().unwrap());
    assert_eq!(
        e.ochre.read(|s| s.threads[&planned].permission_mode),
        PermissionMode::Plan
    );
}

#[tokio::test]
async fn create_threads_makes_threads_in_the_callers_checkout() {
    let e = env().await;
    let me = e.hang(PermissionMode::AcceptEdits).await;
    let who = Caller::Thread(me.clone());
    let args = json!({
        "threads": [
            { "title": "one" },
            { "title": "two", "runtime_mode": "supervised", "target": { "model": "opus" } },
        ],
        "client_request_id": "batch",
    });
    let out = ok(call_as(&e.ochre, "create_threads", &args, &who).await);
    let made = out["threads"].as_array().unwrap();
    assert_eq!(made.len(), 2);
    assert_eq!(made[0]["title"], "one");
    assert!(
        made[0]["link"]
            .as_str()
            .unwrap()
            .starts_with("<ochre-thread://")
    );
    let id = |n: usize| ThreadId::from(made[n]["thread_id"].as_str().unwrap());
    e.ochre.read(|s| {
        assert_eq!(s.threads[&id(0)].project_id, e.project);
        assert_eq!(
            s.threads[&id(0)].permission_mode,
            PermissionMode::AcceptEdits,
            "its caller's"
        );
        assert_eq!(s.threads[&id(0)].model.as_deref(), Some("sonnet"));
        assert_eq!(
            s.threads[&id(1)].permission_mode,
            PermissionMode::Supervised
        );
        assert_eq!(s.threads[&id(1)].model.as_deref(), Some("opus"));
    });
    // A retry with the key makes nothing more.
    let before = e.ochre.read(|s| s.threads.len());
    let again = ok(call_as(&e.ochre, "create_threads", &args, &who).await);
    assert_eq!(again, out);
    assert_eq!(e.ochre.read(|s| s.threads.len()), before);
    // Limits, the caller's modes, and no outside use.
    let none = call_as(&e.ochre, "create_threads", &json!({ "threads": [] }), &who)
        .await
        .unwrap_err();
    assert!(none.0.contains("1 to 20"));
    let many = json!({ "threads": vec![json!({}); 21] });
    assert!(
        call_as(&e.ochre, "create_threads", &many, &who)
            .await
            .is_err()
    );
    let broad = json!({ "threads": [{ "title": "a" }, { "runtime_mode": "full-access" }] });
    let err = call_as(&e.ochre, "create_threads", &broad, &who)
        .await
        .unwrap_err();
    assert!(err.0.contains("No thread was created"), "{}", err.0);
    assert_eq!(e.ochre.read(|s| s.threads.len()), before, "all or none");
    assert!(call(&e.ochre, "create_threads", &args).await.is_err());
    // Not offered to outside clients.
    let listed = ochre_mcp::handle(
        &e.ochre,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    )
    .await
    .unwrap();
    let names: Vec<_> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    for hidden in [
        "create_threads",
        "send_to_user",
        "worktree_status",
        "task_cancel",
    ] {
        assert!(!names.iter().any(|n| n == hidden), "{hidden}");
    }
    assert!(names.iter().any(|n| n == "environment_preferences_update"));
    assert!(
        definitions()
            .iter()
            .any(|d| d["name"] == "send_to_user" && d["_meta"]["anthropic/alwaysLoad"] == true)
    );
}

#[tokio::test]
async fn send_to_user_returns_the_markdown_for_the_timeline() {
    let e = env().await;
    let live = Caller::Thread(e.hang(PermissionMode::Plan).await);
    let out = ok(call_as(
        &e.ochre,
        "send_to_user",
        &json!({ "message": "# Draft\n\nbody" }),
        &live,
    )
    .await);
    assert_eq!(out["sent_message"], "# Draft\n\nbody");
    assert_eq!(out["message"], "Shown to the user. Don't repeat it.");
    // The timeline reads it back from the call's result.
    let shown =
        ochre_engine::thread_mcp::sent_message("mcp__ochre__send_to_user", &out.to_string());
    assert_eq!(shown.as_deref(), Some("# Draft\n\nbody"));
    for message in ["", &"x".repeat(4001)] {
        assert!(
            call_as(
                &e.ochre,
                "send_to_user",
                &json!({ "message": message }),
                &live
            )
            .await
            .is_err()
        );
    }
    // It acts as its caller's turn: no live turn, no message.
    let idle = e
        .ochre
        .launch_thread(ochre_engine::LaunchThread {
            project_id: e.project.clone(),
            title: "idle".into(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            prompt: None,
            delegated_from: None,
        })
        .await
        .unwrap()
        .0;
    let err = call_as(
        &e.ochre,
        "send_to_user",
        &json!({ "message": "hi" }),
        &Caller::Thread(idle),
    )
    .await
    .unwrap_err();
    assert!(err.0.contains("no longer owns"));
    assert!(
        call(&e.ochre, "send_to_user", &json!({ "message": "hi" }))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn environment_preferences_update_changes_what_environment_read_shows() {
    let e = env().await;
    let read = ok(call(&e.ochre, "environment_read", &json!({})).await);
    assert_eq!(read["preferences"]["default_thread_env_mode"], "local");
    assert_eq!(read["preferences"]["enable_provider_update_checks"], true);
    assert_eq!(
        read["preferences"]["background_activity"]["profile"],
        "balanced"
    );
    let out = ok(call(
        &e.ochre,
        "environment_preferences_update",
        &json!({
            "default_thread_env_mode": "worktree",
            "new_worktrees_start_from_origin": false,
            "enable_provider_update_checks": false,
            "background_activity": { "profile": "battery-saver" },
            "source_control_writing_style": { "mode": "custom", "custom_instructions": "Be brief.", "follow_change_request_templates": false },
        }),
    )
    .await);
    assert_eq!(out["default_thread_env_mode"], "worktree");
    assert_eq!(out["new_worktrees_start_from_origin"], false);
    assert_eq!(out["enable_provider_update_checks"], false);
    assert_eq!(out["background_activity"]["profile"], "battery-saver");
    assert_eq!(out["source_control_writing_style"]["mode"], "custom");
    assert_eq!(
        out["source_control_writing_style"]["custom_instructions"],
        "Be brief."
    );
    assert_eq!(
        out["source_control_writing_style"]["follow_change_request_templates"],
        false
    );
    assert_eq!(
        ok(call(&e.ochre, "environment_read", &json!({})).await)["preferences"],
        out
    );
    // Omitted fields stay; an empty instruction text clears it.
    let out = ok(call(
        &e.ochre,
        "environment_preferences_update",
        &json!({ "source_control_writing_style": { "custom_instructions": "" } }),
    )
    .await);
    assert_eq!(
        out["source_control_writing_style"]["custom_instructions"],
        ""
    );
    assert_eq!(out["default_thread_env_mode"], "worktree");
    for bad in [
        json!({ "default_thread_env_mode": "cloud" }),
        json!({ "background_activity": { "profile": "turbo" } }),
        json!({ "source_control_writing_style": { "mode": "poetry" } }),
    ] {
        assert!(
            call(&e.ochre, "environment_preferences_update", &bad)
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn preferences_and_themes_need_a_full_access_thread() {
    let e = env().await;
    let supervised = Caller::Thread(e.hang(PermissionMode::Supervised).await);
    for (name, args) in [
        (
            "environment_preferences_update",
            json!({ "new_worktrees_start_from_origin": false }),
        ),
        ("theme_set", json!({ "appearance": "dark" })),
    ] {
        let err = call_as(&e.ochre, name, &args, &supervised)
            .await
            .unwrap_err();
        assert!(err.0.contains("full-access"), "{name}: {}", err.0);
    }
    let full = Caller::Thread(e.hang(PermissionMode::FullAccess).await);
    ok(call_as(
        &e.ochre,
        "environment_preferences_update",
        &json!({ "new_worktrees_start_from_origin": false }),
        &full,
    )
    .await);
    ok(call_as(
        &e.ochre,
        "theme_set",
        &json!({ "appearance": "dark" }),
        &full,
    )
    .await);
    assert!(!e.ochre.settings().new_worktrees_start_from_origin);
}

#[tokio::test]
async fn project_update_keeps_the_root_default_model_auto_pull_and_env_mode() {
    let e = env().await;
    let other = ochre_testdir::tempdir().unwrap();
    let out = ok(call(
        &e.ochre,
        "project_update",
        &json!({
            "project_id": e.project,
            "workspace_root": other.path(),
            "default_model_selection": { "provider": "codex", "model": "gpt-x" },
            "auto_pull": true,
            "default_thread_env_mode": "worktree",
        }),
    )
    .await);
    assert_eq!(
        out["project"]["root"].as_str().unwrap().replace('\\', "/"),
        other.path().to_str().unwrap().replace('\\', "/")
    );
    let settings = e.ochre.settings_for(&e.project);
    assert_eq!(settings.default_provider, ProviderKind::Codex);
    assert_eq!(settings.default_model.as_deref(), Some("gpt-x"));
    assert!(settings.auto_pull);
    assert_eq!(
        settings.default_thread_env_mode,
        ochre_engine::settings::ThreadEnvMode::Worktree
    );
    assert!(!e.ochre.settings().auto_pull, "only this project");
    // Null returns to the settings'.
    ok(call(
        &e.ochre,
        "project_update",
        &json!({ "project_id": e.project, "default_model_selection": null, "default_thread_env_mode": null }),
    )
    .await);
    let settings = e.ochre.settings_for(&e.project);
    assert_eq!(settings.default_provider, ProviderKind::ClaudeCode);
    assert_eq!(
        settings.default_thread_env_mode,
        ochre_engine::settings::ThreadEnvMode::Local
    );
    assert!(settings.auto_pull);
    // A folder that is missing, or another project's, is refused.
    let missing = call(
        &e.ochre,
        "project_update",
        &json!({ "project_id": e.project, "workspace_root": other.path().join("nope") }),
    )
    .await
    .unwrap_err();
    assert!(missing.0.contains("not an existing folder"));
    let second = ochre_testdir::tempdir().unwrap();
    let id = e
        .ochre
        .create_project("", second.path().to_str().unwrap())
        .await
        .unwrap();
    let taken = call(
        &e.ochre,
        "project_update",
        &json!({ "project_id": id, "workspace_root": other.path() }),
    )
    .await
    .unwrap_err();
    assert!(taken.0.contains("already uses"), "{}", taken.0);
}

#[tokio::test]
async fn auto_pull_fast_forwards_a_branch_that_is_only_behind() {
    let e = env().await;
    let remote = ochre_testdir::tempdir().unwrap();
    git(remote.path(), &["init", "-q", "--bare", "-b", "main"]);
    git(
        &e.root,
        &["remote", "add", "origin", remote.path().to_str().unwrap()],
    );
    git(&e.root, &["push", "-q", "-u", "origin", "main"]);
    // Someone else pushes a commit.
    let other = ochre_testdir::tempdir().unwrap();
    git(
        other.path(),
        &["clone", "-q", remote.path().to_str().unwrap(), "."],
    );
    std::fs::write(other.path().join("b.txt"), "b\n").unwrap();
    git(other.path(), &["add", "."]);
    git(other.path(), &["commit", "-qm", "more"]);
    git(other.path(), &["push", "-q", "origin", "main"]);
    let status = e.ochre.vcs_status(e.root.clone(), true).await;
    assert_eq!(status.behind, 1, "off by default: fetched, not pulled");
    assert!(!e.root.join("b.txt").exists());
    ok(call(
        &e.ochre,
        "project_update",
        &json!({ "project_id": e.project, "auto_pull": true }),
    )
    .await);
    // Uncommitted work stops it.
    std::fs::write(e.root.join("dirty.txt"), "x").unwrap();
    git(&e.root, &["add", "dirty.txt"]);
    assert_eq!(e.ochre.vcs_status(e.root.clone(), true).await.behind, 1);
    git(&e.root, &["reset", "-q"]);
    std::fs::remove_file(e.root.join("dirty.txt")).unwrap();
    let status = e.ochre.vcs_status(e.root.clone(), true).await;
    assert_eq!(status.behind, 0);
    assert!(e.root.join("b.txt").exists());
}

#[tokio::test]
async fn background_wait_is_for_claude_threads_and_names_what_it_waits_on() {
    let e = env().await;
    let claude = e.hang(PermissionMode::Supervised).await;
    let who = Caller::Thread(claude.clone());
    // The session reports no such task.
    let err = call_as(
        &e.ochre,
        "background_wait",
        &json!({ "task_ids": ["bg1"] }),
        &who,
    )
    .await
    .unwrap_err();
    assert!(
        err.0.contains("None of these is background work"),
        "{}",
        err.0
    );
    // Stopping a wait that never began is no error.
    let out = ok(call_as(
        &e.ochre,
        "background_wait",
        &json!({ "task_ids": ["bg1"], "waiting": false }),
        &who,
    )
    .await);
    assert_eq!(out["matched"], json!([]));
    assert_eq!(out["unmatched"], json!(["bg1"]));
    for bad in [
        json!({ "task_ids": [] }),
        json!({ "task_ids": vec!["x"; 21] }),
    ] {
        assert!(
            call_as(&e.ochre, "background_wait", &bad, &who)
                .await
                .is_err()
        );
    }
    assert!(
        call(&e.ochre, "background_wait", &json!({ "task_ids": ["a"] }))
            .await
            .is_err()
    );
    // The tool is listed to a Claude Code thread only.
    let listed = |caller: &Caller| {
        let ochre = e.ochre.clone();
        let caller = caller.clone();
        async move {
            let out = ochre_mcp::handle_as(
                &ochre,
                &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
                &caller,
            )
            .await
            .unwrap();
            out["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == "background_wait")
        }
    };
    assert!(listed(&who).await);
    let codex = e
        .ochre
        .launch_thread(ochre_engine::LaunchThread {
            project_id: e.project.clone(),
            title: "codex".into(),
            provider: ProviderKind::Codex,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            prompt: None,
            delegated_from: None,
        })
        .await
        .unwrap()
        .0;
    assert!(!listed(&Caller::Thread(codex)).await);
    assert!(!listed(&Caller::Outside).await);
}

#[tokio::test]
async fn project_create_takes_a_title_and_a_root_and_clone_a_repository_name() {
    let e = env().await;
    let parent = ochre_testdir::tempdir().unwrap();
    let fresh = parent.path().join("fresh");
    let missing = call(
        &e.ochre,
        "project_create",
        &json!({ "title": "Fresh", "workspace_root": fresh }),
    )
    .await
    .unwrap_err();
    assert!(
        missing.0.contains("create_workspace_root_if_missing"),
        "{}",
        missing.0
    );
    let out = ok(call(
        &e.ochre,
        "project_create",
        &json!({
            "title": "Fresh", "workspace_root": fresh, "create_workspace_root_if_missing": true,
            "default_model_selection": { "provider": "codex" }, "scripts": [{ "name": "Test", "command": "cargo test" }],
        }),
    )
    .await);
    let id = ProjectId::from(out["project_id"].as_str().unwrap());
    assert!(fresh.is_dir());
    assert_eq!(out["project"]["name"], "Fresh");
    assert_eq!(e.ochre.read(|s| s.projects[&id].scripts.len()), 1);
    assert_eq!(
        e.ochre.settings_for(&id).default_provider,
        ProviderKind::Codex
    );
    // No folder: a new repository named by the title; defaults it would drop are refused.
    let made = ok(call(&e.ochre, "project_create", &json!({ "title": "brand-new" })).await);
    let root = made["project"]["root"].as_str().unwrap().to_owned();
    assert!(Path::new(&root).join(".git").exists(), "{root}");
    let refused = call(
        &e.ochre,
        "project_create",
        &json!({ "title": "x", "scripts": [{ "name": "a", "command": "b" }] }),
    )
    .await
    .unwrap_err();
    assert!(refused.0.contains("need a `workspace_root`"));
    assert!(
        call(
            &e.ochre,
            "project_create",
            &json!({ "workspace_root": fresh })
        )
        .await
        .is_err()
    );
    // Clone by name needs one of `url` and `repository`, and a clean name.
    for args in [
        json!({}),
        json!({ "url": "u", "repository": "o/n" }),
        json!({ "repository": "nope" }),
        json!({ "repository": "o/n", "protocol": "ftp" }),
    ] {
        assert!(
            call(&e.ochre, "project_clone", &args).await.is_err(),
            "{args}"
        );
    }
}

#[tokio::test]
async fn thread_group_exists_only_while_groups_are_on_and_started_threads_join() {
    let e = env().await;
    let me = e.hang(PermissionMode::Supervised).await;
    let caller = Caller::Thread(me.clone());
    let offered = |caller: Caller| {
        let ochre = e.ochre.clone();
        async move {
            let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
            let answer = ochre_mcp::handle_as(&ochre, &list, &caller).await.unwrap();
            answer["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == "thread_group")
        }
    };
    let join = json!({ "action": "group", "group": { "id": "g", "name": "Billing", "icon": { "kind": "lucide", "name": "rocket", "color": "blue" } } });
    assert!(!offered(caller.clone()).await);
    let off = call_as(&e.ochre, "thread_group", &join, &caller).await;
    assert!(off.unwrap_err().0.contains("Thread groups is off"));

    let mut settings = e.ochre.settings();
    settings.thread_groups_enabled = true;
    e.ochre.update_settings(settings.clone()).unwrap();
    assert!(offered(caller.clone()).await && offered(Caller::Outside).await);

    // An ungrouped thread and the one it starts share a new group named after it.
    let launch = json!({ "title": "Helper", "client_request_id": "one" });
    let child = ok(call_as(&e.ochre, "thread_launch", &launch, &caller).await);
    let child: ThreadId = child["thread_id"].as_str().unwrap().into();
    let group = |t: &ThreadId| e.ochre.read(|s| s.threads[t].group.clone());
    let made = group(&me).unwrap();
    assert_eq!(made.name, "hang");
    assert_eq!(group(&child), Some(made.clone()));

    let moving = call_as(&e.ochre, "thread_group", &join, &caller).await;
    assert!(
        moving
            .unwrap_err()
            .0
            .contains("Use ungroup first to move it.")
    );
    ok(call_as(
        &e.ochre,
        "thread_group",
        &json!({ "action": "ungroup" }),
        &caller,
    )
    .await);
    ok(call_as(&e.ochre, "thread_group", &join, &caller).await);
    // A retried launch leaves the user's choice alone.
    ok(call_as(&e.ochre, "thread_launch", &launch, &caller).await);
    assert_eq!(group(&child), Some(made));
    // Renaming without the icon keeps it.
    let rename = json!({ "action": "group", "group": { "id": "g", "name": "Payments" } });
    ok(call_as(&e.ochre, "thread_group", &rename, &caller).await);
    let mine = group(&me).unwrap();
    assert!(mine.name == "Payments" && mine.icon.is_some());
    let threads = json!({ "threads": [{ "title": "a" }, { "title": "b" }] });
    let made = ok(call_as(&e.ochre, "create_threads", &threads, &caller).await);
    for t in made["threads"].as_array().unwrap() {
        assert_eq!(
            group(&t["thread_id"].as_str().unwrap().into()).unwrap().id,
            "g"
        );
    }

    let list = json!({ "all_projects": true });
    let seen = ok(call(&e.ochre, "thread_list", &list).await).to_string();
    assert!(seen.contains("Payments"));
    settings.thread_groups_enabled = false;
    e.ochre.update_settings(settings).unwrap();
    let hidden = ok(call(&e.ochre, "thread_list", &list).await).to_string();
    let read = ok(call(&e.ochre, "thread_read", &json!({ "thread_id": me })).await);
    assert!(!hidden.contains("Payments") && read["thread"].get("group").is_none());
    assert!(group(&me).is_some(), "the thread keeps it");
}

#[tokio::test]
async fn usage_is_read_as_one_json_report() {
    let e = env().await;
    // No agent is allowed yet, so there is nothing to wait for.
    let limits = ok(call(&e.ochre, "usage_read", &json!({ "report": "limits" })).await);
    assert_eq!(limits["accounts"], json!([]));
    assert_eq!(limits["cached"], true);
    for (args, needle) in [
        (json!({}), "limits, tokens or cost"),
        (
            json!({ "report": "cost", "since": "2026-02-30" }),
            "valid calendar date",
        ),
        (
            json!({ "report": "tokens", "since": "2026-02-02", "until": "2026-02-01" }),
            "must not be after",
        ),
    ] {
        let err = call(&e.ochre, "usage_read", &args).await.unwrap_err();
        assert!(err.0.contains(needle), "{}", err.0);
    }
}
