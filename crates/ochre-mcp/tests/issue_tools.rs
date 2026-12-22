//! The issue tools over the agent surface: a thread agent works on its own project by default,
//! an outside client names a project, writes need a live run, and each tool is wired to the
//! engine, against the fake `gh`.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::{Config, Ochre};
use ochre_mcp::tools::{Caller, call, call_as};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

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

async fn env() -> Env {
    let home = ochre_testdir::tempdir().unwrap();
    let repo_dir = ochre_testdir::tempdir().unwrap();
    let repo = repo_dir.path().to_path_buf();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
    git(
        &repo,
        &["remote", "add", "origin", "https://github.com/o/r.git"],
    );
    // Never the real host.
    git(&repo, &["config", "http.proxy", "http://127.0.0.1:9"]);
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

    fn seed(&self) {
        std::fs::write(
            self.repo.join(".git/ochre-fake-gh.json"),
            json!({ "pulls": [], "issues": [{
                "repo": "o/r", "number": 1, "title": "First", "body": "Body one", "state": "OPEN",
                "created_at": "2026-12-01T10:00:00Z", "updated_at": "2026-12-02T10:00:00Z",
                "author": "ada", "assignees": ["grace"], "labels": ["bug"],
                "comments": [], "events": [], "closing_prs": [],
            }] })
            .to_string(),
        )
        .unwrap();
    }
    fn state(&self) -> Value {
        serde_json::from_str(
            &std::fs::read_to_string(self.repo.join(".git/ochre-fake-gh.json")).unwrap(),
        )
        .unwrap()
    }
}

const TOOLS: [&str; 8] = [
    "list_issues",
    "read_issue",
    "create_issue",
    "comment_on_issue",
    "set_issue_state",
    "link_issue",
    "unlink_issue",
    "list_thread_issues",
];

#[tokio::test]
async fn the_tools_are_listed_for_threads_and_outside_clients() {
    let e = env().await;
    let t = e.thread("t1", "supervised").await;
    for caller in [Caller::Thread(t), Caller::Outside] {
        let reply = ochre_mcp::handle_as(
            &e.ochre,
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
            &caller,
        )
        .await
        .unwrap();
        let seen: Vec<String> = reply["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect();
        assert!(
            TOOLS.iter().all(|n| seen.contains(&(*n).to_owned())),
            "{seen:?}"
        );
    }
}

#[tokio::test]
async fn a_thread_agent_reads_and_works_on_its_own_projects_issues() {
    let e = env().await;
    e.seed();
    let t = e.thread("t1", "supervised").await;
    let me = Caller::Thread(t.clone());
    let listed = call_as(&e.ochre, "list_issues", &json!({}), &me)
        .await
        .unwrap();
    assert_eq!(listed["issues"][0]["display_key"], "#1");
    assert_eq!(listed["issues"][0]["labels"], json!(["bug"]));
    assert_eq!(listed["issues"][0]["assignees"], json!(["grace"]));
    assert_eq!(listed["issues"][0]["state"]["name"], "Open");
    assert_eq!(listed["errors"], json!([]));
    let read = call_as(&e.ochre, "read_issue", &json!({ "key": "1" }), &me)
        .await
        .unwrap();
    assert_eq!(read["title"], "First");
    assert_eq!(read["body"], "Body one");
    assert_eq!(read["writable"], true);
    assert_eq!(read["scope"], "o/r");
    assert_eq!(read["comments_truncated"], false);
    assert_eq!(read["states"][0]["name"], "Open");
    let by_url = call_as(
        &e.ochre,
        "read_issue",
        &json!({ "url": "https://github.com/o/r/issues/1" }),
        &me,
    )
    .await
    .unwrap();
    assert_eq!(by_url["url"], "https://github.com/o/r/issues/1");
    // Another repository on GitHub is readable but not writable.
    let foreign = call_as(
        &e.ochre,
        "read_issue",
        &json!({ "url": "https://github.com/x/y/issues/1" }),
        &me,
    )
    .await;
    assert!(foreign.is_err() || foreign.as_ref().unwrap()["writable"] == false);

    // Writes need a live run of the calling thread.
    let idle = call_as(
        &e.ochre,
        "comment_on_issue",
        &json!({ "key": "1", "body": "hi" }),
        &me,
    )
    .await
    .unwrap_err();
    assert_eq!(
        idle.0,
        "The calling provider no longer owns an active thread run."
    );
    let live = e.running_thread(PermissionMode::Supervised).await;
    let live_me = Caller::Thread(live.clone());
    let commented = call_as(
        &e.ochre,
        "comment_on_issue",
        &json!({ "key": "1", "body": "On it" }),
        &live_me,
    )
    .await
    .unwrap();
    assert_eq!(commented["key"], "1");
    assert_eq!(e.state()["issues"][0]["comments"][0]["body"], "On it");
    let created = call_as(
        &e.ochre,
        "create_issue",
        &json!({ "title": "Filed", "labels": ["bug"] }),
        &live_me,
    )
    .await
    .unwrap();
    assert_eq!(created["key"], "2");
    assert_eq!(created["display_key"], "#2");
    call_as(
        &e.ochre,
        "set_issue_state",
        &json!({ "key": "1", "state": "Completed" }),
        &live_me,
    )
    .await
    .unwrap();
    assert_eq!(e.state()["issues"][0]["state"], "CLOSED");
    let bad = call_as(
        &e.ochre,
        "set_issue_state",
        &json!({ "key": "1" }),
        &live_me,
    )
    .await
    .unwrap_err();
    assert!(bad.0.contains("state"), "{}", bad.0);
    let long = call_as(
        &e.ochre,
        "create_issue",
        &json!({ "title": "x".repeat(1025) }),
        &live_me,
    )
    .await
    .unwrap_err();
    assert!(long.0.contains("1024"), "{}", long.0);

    // Linking names the thread's own by default.
    let linked = call_as(&e.ochre, "link_issue", &json!({ "key": "1" }), &live_me)
        .await
        .unwrap();
    assert_eq!(linked["already_linked"], false);
    assert_eq!(linked["url"], "https://github.com/o/r/issues/1");
    let again = call_as(
        &e.ochre,
        "link_issue",
        &json!({ "url": "https://github.com/o/r/issues/1" }),
        &live_me,
    )
    .await
    .unwrap();
    assert_eq!(again["already_linked"], true);
    let mine = call_as(&e.ochre, "list_thread_issues", &json!({}), &live_me)
        .await
        .unwrap();
    assert_eq!(mine["issues"][0]["display_key"], "#1");
    assert_eq!(mine["issues"][0]["source"], "agent");
    let gone = call_as(&e.ochre, "unlink_issue", &json!({ "key": "1" }), &live_me)
        .await
        .unwrap();
    assert_eq!(gone["was_linked"], true);
    let none = call_as(&e.ochre, "unlink_issue", &json!({ "key": "1" }), &live_me)
        .await
        .unwrap();
    assert_eq!(none["was_linked"], false);
    assert_eq!(
        call_as(&e.ochre, "list_thread_issues", &json!({}), &live_me)
            .await
            .unwrap()["issues"],
        json!([])
    );
}

#[tokio::test]
async fn an_outside_client_names_the_project_and_the_thread() {
    let e = env().await;
    e.seed();
    let t = e.thread("t1", "supervised").await;
    let err = call(&e.ochre, "list_issues", &json!({})).await.unwrap_err();
    assert!(err.0.starts_with("Pass project_id"), "{}", err.0);
    let err = call(&e.ochre, "read_issue", &json!({ "key": "1" }))
        .await
        .unwrap_err();
    assert!(err.0.starts_with("Pass project_id"), "{}", err.0);
    let neither = call(&e.ochre, "read_issue", &json!({ "project_id": e.project }))
        .await
        .unwrap_err();
    assert_eq!(
        neither.0,
        "Pass either url, or key (with project_id when not running inside an Ochre thread)."
    );
    let listed = call(
        &e.ochre,
        "list_issues",
        &json!({ "project_id": e.project, "state": "all" }),
    )
    .await
    .unwrap();
    assert_eq!(listed["issues"].as_array().unwrap().len(), 1);
    let read = call(
        &e.ochre,
        "read_issue",
        &json!({ "project_id": e.project, "key": "1" }),
    )
    .await
    .unwrap();
    assert_eq!(read["title"], "First");
    let no_thread = call(
        &e.ochre,
        "link_issue",
        &json!({ "key": "1", "project_id": e.project }),
    )
    .await
    .unwrap_err();
    assert!(no_thread.0.starts_with("Pass thread_id"), "{}", no_thread.0);
    let linked = call(
        &e.ochre,
        "link_issue",
        &json!({ "thread_id": t, "key": "1" }),
    )
    .await
    .unwrap();
    assert_eq!(linked["already_linked"], false);
    let list = call(&e.ochre, "list_thread_issues", &json!({ "thread_id": t }))
        .await
        .unwrap();
    assert_eq!(list["issues"][0]["key"], "1");
    let missing = call(
        &e.ochre,
        "list_thread_issues",
        &json!({ "thread_id": "nope" }),
    )
    .await
    .unwrap_err();
    assert_eq!(missing.0, "Thread nope was not found.");
    // A project with no tracker is not found.
    let plain = ochre_testdir::tempdir().unwrap();
    git(plain.path(), &["init", "-q", "-b", "main"]);
    let p2 = e
        .ochre
        .create_project("", plain.path().to_str().unwrap())
        .await
        .unwrap();
    let none = call(&e.ochre, "list_issues", &json!({ "project_id": p2 }))
        .await
        .unwrap_err();
    assert!(
        none.0.contains("was not found or has no issue tracker."),
        "{}",
        none.0
    );
}

#[tokio::test]
async fn an_issue_only_another_projects_tracker_can_read_is_not_linked() {
    let home = ochre_testdir::tempdir().unwrap();
    let (web, lab) = (
        ochre_testdir::tempdir().unwrap(),
        ochre_testdir::tempdir().unwrap(),
    );
    for (dir, url) in [
        (&web, "https://github.com/o/r.git"),
        (&lab, "https://gitlab.com/acme/web.git"),
    ] {
        git(dir.path(), &["init", "-q", "-b", "main"]);
        git(dir.path(), &["remote", "add", "origin", url]);
    }
    std::fs::write(
        lab.path().join(".git/ochre-fake-glab.json"),
        json!({
            "user": "tester",
            "projects": { "other/repo": { "id": 9, "access_level": 40 }, "acme/web": { "id": 7, "access_level": 40 } },
            "issues": [{ "project": "other/repo", "iid": 5, "title": "Elsewhere", "state": "opened",
                "web_url": "https://gitlab.com/other/repo/-/issues/5",
                "created_at": "2026-12-01T10:00:00Z", "updated_at": "2026-12-01T10:00:00Z" }],
        })
        .to_string(),
    )
    .unwrap();
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(fake("ochre-fake-claude")),
        opencode_binary: None,
        gh_binary: Some(fake("ochre-fake-gh")),
        glab_binary: Some(fake("ochre-fake-glab")),
        mcp_port: 0,
    })
    .await
    .unwrap();
    let project = ochre
        .create_project("", web.path().to_str().unwrap())
        .await
        .unwrap();
    ochre
        .create_project("", lab.path().to_str().unwrap())
        .await
        .unwrap();
    let e = Env {
        ochre,
        repo: web.path().to_path_buf(),
        project: project.clone(),
        _dirs: vec![home, web, lab],
    };
    let live = e.running_thread(PermissionMode::FullAccess).await;
    let me = Caller::Thread(live);
    let refused = call_as(
        &e.ochre,
        "link_issue",
        &json!({ "url": "https://gitlab.com/other/repo/-/issues/5" }),
        &me,
    )
    .await
    .unwrap_err();
    assert!(
        refused
            .0
            .contains("has no gitlab.com issue tracker for other/repo"),
        "{}",
        refused.0
    );
    assert_eq!(
        call_as(&e.ochre, "list_thread_issues", &json!({}), &me)
            .await
            .unwrap()["issues"],
        json!([])
    );
}
