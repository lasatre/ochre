//! T3's issue trackers on the facade: GitHub through the fake `gh`, Linear and Jira against
//! small local HTTP servers (never the real services), the connection settings, and the issues
//! linked to threads.
#![expect(clippy::unwrap_used, reason = "tests")]

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ochre_core::*;
use ochre_engine::issues::connections::{self, ConnectInput};
use ochre_engine::issues::service::{
    CreateInput, Ctx, IssueError, ListInput, ProjectInfo, Ref, ScopeRef, Unavailable,
};
use ochre_engine::issues::store::{Binding, Store};
use ochre_engine::issues::{Category, Involvement, ListState, Sort, Update};
use ochre_engine::{Config, LaunchThread, Ochre};
use serde_json::{Value, json};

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

/// A checkout whose `origin` is `github.com/o/r`.
fn checkout(origin: &str) -> ochre_testdir::TempDir {
    let dir = ochre_testdir::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(dir.path().join("a.txt"), "x\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "init"]);
    git(dir.path(), &["remote", "add", "origin", origin]);
    dir
}

fn fake_gh() -> Option<PathBuf> {
    Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-gh")))
}

fn seed(repo: &Path, state: Value) {
    std::fs::write(
        repo.join(".git").join("ochre-fake-gh.json"),
        serde_json::to_string_pretty(&state).unwrap(),
    )
    .unwrap();
}

fn read_state(repo: &Path) -> Value {
    serde_json::from_str(
        &std::fs::read_to_string(repo.join(".git").join("ochre-fake-gh.json")).unwrap(),
    )
    .unwrap()
}

fn issue(number: u64, title: &str, state: &str, updated: &str) -> Value {
    json!({
        "repo": "o/r", "number": number, "title": title, "body": format!("Body of {title}"),
        "state": state, "created_at": "2026-12-01T10:00:00Z", "updated_at": updated,
        "author": "ada", "assignees": [], "labels": [], "comments": [], "events": [],
        "closing_prs": [],
    })
}

fn pid(id: &str) -> ProjectId {
    ProjectId::from(id)
}

fn ctx(home: &Path, projects: &[(&str, &str, &Path)]) -> Ctx {
    Ctx {
        projects: projects
            .iter()
            .map(|(id, title, root)| ProjectInfo {
                forge: None,
                id: pid(id),
                title: (*title).to_owned(),
                root: root.to_path_buf(),
            })
            .collect(),
        store: Store::new(home),
        gh_binary: fake_gh(),
        glab_binary: None,
        env: Default::default(),
    }
}

fn gh_ref(key: &str) -> Ref {
    Ref {
        project_id: pid("p1"),
        tracker: "github".into(),
        host: None,
        scope: "o/r".into(),
        key: key.into(),
    }
}

#[test]
fn github_lists_filters_and_reads_issues() {
    let home = ochre_testdir::tempdir().unwrap();
    let repo = checkout("https://github.com/o/r.git");
    let mut bug = issue(1, "Crash on start", "OPEN", "2026-12-02T10:00:00Z");
    bug["labels"] = json!(["bug"]);
    bug["assignees"] = json!(["grace"]);
    bug["comments"] = json!([
        { "id": "IC_1", "author": "grace", "body": "Looking", "created_at": "2026-12-02T10:30:00Z" }
    ]);
    bug["events"] = json!([
        { "__typename": "LabeledEvent", "id": "E1", "createdAt": "2026-12-02T10:01:00Z",
          "actor": { "login": "ada", "avatarUrl": null }, "label": { "name": "bug" } },
        { "__typename": "CrossReferencedEvent", "id": "E2", "createdAt": "2026-12-02T10:02:00Z",
          "actor": { "login": "ada", "avatarUrl": null },
          "source": { "__typename": "PullRequest", "number": 9, "title": "Fix it", "url": "https://github.com/o/r/pull/9",
                      "state": "OPEN", "isDraft": false, "repository": { "nameWithOwner": "o/r" } } }
    ]);
    bug["closing_prs"] = json!([
        { "number": 7, "title": "Closes it", "url": "https://github.com/o/r/pull/7", "state": "MERGED",
          "isDraft": false, "repository": { "nameWithOwner": "o/r" } }
    ]);
    let mut done = issue(2, "Old thing", "CLOSED", "2026-11-30T10:00:00Z");
    done["state_reason"] = json!("COMPLETED");
    let mut mention = issue(3, "Ask tester", "OPEN", "2026-12-03T10:00:00Z");
    mention["body"] = json!("cc @tester please");
    mention["author"] = json!("tester");
    seed(
        repo.path(),
        json!({ "pulls": [], "issues": [bug, done, mention] }),
    );
    let c = ctx(home.path(), &[("p1", "Proj", repo.path())]);

    // Open issues, newest update first.
    let list = c.list(&ListInput::default());
    assert!(list.errors.is_empty(), "{:?}", list.errors);
    let keys: Vec<_> = list
        .entries
        .iter()
        .map(|e| e.summary.key.as_str())
        .collect();
    assert_eq!(keys, ["3", "1"]);
    let first = &list.entries[1];
    assert_eq!(first.summary.display_key, "#1");
    assert_eq!(first.summary.tracker, "github");
    assert_eq!(first.summary.host, "github.com");
    assert_eq!(first.summary.scope, "o/r");
    assert_eq!(first.summary.labels[0].name, "bug");
    assert_eq!(first.summary.assignees[0].login, "grace");
    assert_eq!(first.summary.comment_count, 1);
    assert_eq!(first.project_title, "Proj");
    assert_eq!(list.trackers.len(), 1);
    assert!(list.trackers[0].configured);
    assert!(list.scopes.iter().any(|s| s.scope == "o/r"));

    // Closed and all.
    let closed = c.list(&ListInput {
        state: ListState::Closed,
        ..ListInput::default()
    });
    assert_eq!(closed.entries.len(), 1);
    assert_eq!(closed.entries[0].summary.state.name, "Completed");
    assert_eq!(closed.entries[0].summary.state.category, Category::Closed);
    assert_eq!(
        c.list(&ListInput {
            state: ListState::All,
            ..ListInput::default()
        })
        .entries
        .len(),
        3
    );

    // Involvement compares against the signed-in account, which the answer names.
    let mine = c.list(&ListInput {
        involvement: Involvement::Mentioned,
        ..ListInput::default()
    });
    assert_eq!(mine.entries.len(), 1);
    assert_eq!(mine.entries[0].summary.key, "3");
    assert_eq!(
        mine.viewers.get("github.com").map(String::as_str),
        Some("tester")
    );
    let authored = c.list(&ListInput {
        involvement: Involvement::Authored,
        state: ListState::All,
        ..ListInput::default()
    });
    assert_eq!(authored.entries.len(), 1);
    assert_eq!(authored.entries[0].summary.key, "3");

    // Labels, assignee, search text, sort and paging.
    let by_label = c.list(&ListInput {
        labels: vec!["bug".into()],
        ..ListInput::default()
    });
    assert_eq!(by_label.entries.len(), 1);
    let by_assignee = c.list(&ListInput {
        assignee: Some("grace".into()),
        ..ListInput::default()
    });
    assert_eq!(by_assignee.entries[0].summary.key, "1");
    let found = c.list(&ListInput {
        query: Some("crash".into()),
        ..ListInput::default()
    });
    assert_eq!(found.entries.len(), 1);
    let oldest_first_page = c.list(&ListInput {
        state: ListState::All,
        sort: Sort::Created,
        limit: Some(2),
        ..ListInput::default()
    });
    assert_eq!(oldest_first_page.entries.len(), 2);
    let cursors = oldest_first_page.next_cursors.clone();
    assert_eq!(cursors.len(), 1, "a second page exists");
    let next = c.list(&ListInput {
        state: ListState::All,
        sort: Sort::Created,
        limit: Some(2),
        cursors: Some(cursors),
        ..ListInput::default()
    });
    assert_eq!(next.entries.len(), 1);
    assert!(next.next_cursors.is_empty());

    // The detail: body, comments, events, linked pull requests, the plain states.
    let d = c.detail(&gh_ref("1")).unwrap();
    assert_eq!(d.summary.title, "Crash on start");
    assert_eq!(d.body, "Body of Crash on start");
    assert!(d.writable);
    assert_eq!(d.project_title, "Proj");
    assert_eq!(d.viewer.as_deref(), Some("tester"));
    assert_eq!(d.comments.len(), 1);
    assert_eq!(d.comments[0].author.as_ref().unwrap().login, "grace");
    assert!(d.comments_cursor.is_none());
    assert_eq!(
        d.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        ["labeled", "referenced"]
    );
    assert_eq!(d.events[1].detail.as_deref(), Some("o/r#9"));
    assert_eq!(d.events[1].reference.as_ref().unwrap().kind, "pull-request");
    let prs: Vec<_> = d
        .linked_pull_requests
        .iter()
        .map(|p| (p.number, p.closes_issue, p.state.as_str()))
        .collect();
    assert_eq!(prs, [(7, true, "merged"), (9, false, "open")]);
    assert_eq!(
        d.states.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        ["Open", "Completed", "Not planned", "Duplicate"]
    );
    assert!(d.capabilities.create && d.capabilities.linked_pull_requests);
    assert!(d.viewer_permissions.set_state && d.viewer_permissions.labels);

    // An issue that is not there, and a repository GitHub cannot address.
    let missing = c.detail(&gh_ref("99")).unwrap_err();
    assert!(missing.is_not_found(), "{missing}");
    assert!(c.detail(&gh_ref("abc")).unwrap_err().is_not_found());
    let outside = Ref {
        scope: "bad scope".into(),
        ..gh_ref("1")
    };
    assert!(c.detail(&outside).is_err());

    // Link metadata names the issue for a thread.
    let link = c.link_metadata(&gh_ref("3")).unwrap();
    assert_eq!(link.display_key, "#3");
    assert_eq!(link.url, "https://github.com/o/r/issues/3");

    // Candidates for the pickers.
    let cands = c
        .candidates(
            &ScopeRef {
                project_id: pid("p1"),
                tracker: "github".into(),
                host: None,
                scope: "o/r".into(),
            },
            None,
        )
        .unwrap();
    assert_eq!(cands.labels[0].name, "bug");
    assert!(cands.assignees.iter().any(|a| a.id == "grace"));
}

#[test]
fn github_writes_pass_through_the_capability_and_scope_checks() {
    let home = ochre_testdir::tempdir().unwrap();
    let repo = checkout("https://github.com/o/r.git");
    seed(
        repo.path(),
        json!({ "pulls": [], "issues": [issue(1, "One", "OPEN", "2026-12-02T10:00:00Z")] }),
    );
    let c = ctx(home.path(), &[("p1", "Proj", repo.path())]);

    let created = c
        .create(&CreateInput {
            scope: ScopeRef {
                project_id: pid("p1"),
                tracker: "github".into(),
                host: None,
                scope: "o/r".into(),
            },
            title: "Filed by an agent".into(),
            body: "Details".into(),
            labels: vec!["bug".into()],
            assignees: vec!["ada".into()],
        })
        .unwrap();
    assert_eq!(created.key, "2");
    assert_eq!(created.display_key, "#2");
    assert_eq!(created.url, "https://github.com/o/r/issues/2");
    let state = read_state(repo.path());
    assert_eq!(state["issues"][1]["title"], "Filed by an agent");
    assert_eq!(state["issues"][1]["labels"], json!(["bug"]));

    c.comment(&gh_ref("1"), "Thanks", None).unwrap();
    assert_eq!(
        read_state(repo.path())["issues"][0]["comments"][0]["body"],
        "Thanks"
    );
    // Text is needed, and an internal note needs a tracker with them.
    assert!(
        c.comment(&gh_ref("1"), "  ", None)
            .unwrap_err()
            .to_string()
            .contains("needs some text")
    );
    let internal = c.comment(&gh_ref("1"), "x", Some("internal")).unwrap_err();
    assert!(
        internal
            .to_string()
            .contains("does not support internal notes"),
        "{internal}"
    );

    c.update(
        &gh_ref("1"),
        &Update {
            title: Some("Renamed".into()),
            labels: Some(vec!["docs".into()]),
            ..Update::default()
        },
    )
    .unwrap();
    let state = read_state(repo.path());
    assert_eq!(state["issues"][0]["title"], "Renamed");
    assert_eq!(state["issues"][0]["labels"], json!(["docs"]));
    assert!(
        c.update(&gh_ref("1"), &Update::default())
            .unwrap_err()
            .to_string()
            .contains("Nothing to change")
    );

    // Closing picks GitHub's reason; reopening clears it.
    c.set_state(&gh_ref("1"), "Not planned").unwrap();
    let state = read_state(repo.path());
    assert_eq!(state["issues"][0]["state"], "CLOSED");
    assert_eq!(state["issues"][0]["state_reason"], "NOT_PLANNED");
    // GitHub cannot change why a closed issue closed.
    let again = c.set_state(&gh_ref("1"), "Completed").unwrap_err();
    assert!(
        again
            .to_string()
            .contains("Reopen it, then close it again."),
        "{again}"
    );
    c.set_state(&gh_ref("1"), "Open").unwrap();
    assert_eq!(read_state(repo.path())["issues"][0]["state"], "OPEN");
    assert!(
        c.set_state(&gh_ref("1"), "Sideways")
            .unwrap_err()
            .to_string()
            .contains("A GitHub issue has no \"Sideways\" state.")
    );

    // Without triage access GitHub drops labels and says nothing; the tracker says it.
    let mut state = read_state(repo.path());
    state["no_triage"] = json!(true);
    seed(repo.path(), state);
    let dropped = c
        .update(
            &gh_ref("1"),
            &Update {
                labels: Some(vec!["bug".into()]),
                ..Update::default()
            },
        )
        .unwrap_err();
    assert!(
        dropped.to_string().contains("needs triage access"),
        "{dropped}"
    );

    // A scope of another repository is readable but not writable.
    let foreign = Ref {
        scope: "other/repo".into(),
        ..gh_ref("1")
    };
    let denied = c.comment(&foreign, "hi", None).unwrap_err();
    assert!(
        matches!(
            denied,
            IssueError::Operation {
                reason: Some("read-only"),
                ..
            }
        ),
        "{denied}"
    );
}

#[test]
fn github_reactions_are_read_and_written_on_the_issue_and_its_comments() {
    let home = ochre_testdir::tempdir().unwrap();
    let repo = checkout("https://github.com/o/r.git");
    let mut one = issue(1, "One", "OPEN", "2026-12-02T10:00:00Z");
    one["reactions"] = json!({ "heart": ["ada"] });
    one["comments"] = json!([{ "id": "IC_1", "author": "ada", "body": "Hi", "created_at": "2026-12-02T10:00:00Z", "reactions": { "+1": ["ada", "grace"] } }]);
    seed(
        repo.path(),
        json!({ "pulls": [], "issues": [one, issue(2, "Two", "OPEN", "2026-12-02T09:00:00Z")] }),
    );
    let c = ctx(home.path(), &[("p1", "Proj", repo.path())]);
    let detail = c.detail(&gh_ref("1")).unwrap();
    assert!(detail.capabilities.reactions);
    let issue_reactions = detail.reactions.clone().unwrap();
    assert_eq!(
        (
            issue_reactions[0].content.as_str(),
            issue_reactions[0].count
        ),
        ("heart", 1)
    );
    assert!(issue_reactions[0].mine.is_none());
    let on_comment = detail.comments[0].reactions.clone().unwrap();
    assert_eq!(
        (on_comment[0].content.as_str(), on_comment[0].actors.clone()),
        ("+1", vec!["ada".to_owned(), "grace".to_owned()])
    );

    c.set_reaction(&gh_ref("1"), None, "heart", true).unwrap();
    c.set_reaction(&gh_ref("1"), Some("IC_1"), "+1", true)
        .unwrap();
    let detail = c.detail(&gh_ref("1")).unwrap();
    let mine = detail.reactions.unwrap();
    assert_eq!((mine[0].count, mine[0].mine.is_some()), (2, true));
    let mine = detail.comments[0].reactions.clone().unwrap();
    assert_eq!((mine[0].count, mine[0].mine.is_some()), (3, true));
    c.set_reaction(&gh_ref("1"), Some("IC_1"), "+1", false)
        .unwrap();
    assert_eq!(
        read_state(repo.path())["issues"][0]["comments"][0]["reactions"]["+1"],
        json!(["ada", "grace"])
    );
    // A comment of another issue is refused, since node ids are global.
    let mut other = read_state(repo.path());
    other["issues"][1]["comments"] = json!([{ "id": "IC_9", "author": "ada", "body": "x", "created_at": "2026-12-02T10:00:00Z" }]);
    seed(repo.path(), other);
    let refused = c
        .set_reaction(&gh_ref("1"), Some("IC_9"), "heart", true)
        .unwrap_err();
    assert!(
        refused
            .to_string()
            .ends_with("The comment does not belong to the selected issue."),
        "{refused}"
    );
}

#[test]
fn github_uses_issue_statuses_where_the_host_has_them() {
    let home = ochre_testdir::tempdir().unwrap();
    let repo = checkout("https://github.com/o/r.git");
    let statuses = json!([
        { "id": "S1", "name": "Backlog", "category": { "key": "backlog", "state": "OPEN", "stateReason": null } },
        { "id": "S2", "name": "In Review", "category": { "key": "started", "state": "OPEN", "stateReason": null } },
        { "id": "S3", "name": "Shipped", "category": { "key": "done", "state": "CLOSED", "stateReason": "COMPLETED" } },
    ]);
    let mut one = issue(1, "One", "OPEN", "2026-12-02T10:00:00Z");
    one["status"] = json!("In Review");
    seed(
        repo.path(),
        json!({ "pulls": [], "issues": [one], "planning_statuses": statuses }),
    );
    let c = ctx(home.path(), &[("p1", "Proj", repo.path())]);
    let d = c.detail(&gh_ref("1")).unwrap();
    assert_eq!(d.summary.state.name, "In Review");
    assert_eq!(
        d.states.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        ["Backlog", "In Review", "Shipped"]
    );
    assert_eq!(d.states[2].category, Category::Closed);
    let list = c.list(&ListInput::default());
    assert_eq!(list.entries[0].summary.state.name, "In Review");
    c.set_state(&gh_ref("1"), "Shipped").unwrap();
    let state = read_state(repo.path());
    assert_eq!(state["issues"][0]["state"], "CLOSED");
    assert_eq!(state["issues"][0]["status"], "Shipped");
    // A status the repository does not have.
    assert!(
        c.set_state(&gh_ref("1"), "Completed")
            .unwrap_err()
            .to_string()
            .contains("This repository has no \"Completed\" issue status.")
    );
}

#[test]
fn issue_urls_resolve_through_the_project_that_is_on_the_host() {
    let home = ochre_testdir::tempdir().unwrap();
    let repo = checkout("https://github.com/o/r.git");
    seed(
        repo.path(),
        json!({ "pulls": [], "issues": [issue(4, "Four", "OPEN", "2026-12-02T10:00:00Z")] }),
    );
    let c = ctx(home.path(), &[("p1", "Proj", repo.path())]);
    let own = c
        .resolve_url("https://github.com/o/r/issues/4", None)
        .unwrap();
    assert_eq!(
        (own.scope.as_str(), own.key.as_str(), own.writable),
        ("o/r", "4", true)
    );
    // Another repository on the same host is served read-only.
    let other = c
        .resolve_url("https://github.com/x/y/issues/1", None)
        .unwrap();
    assert_eq!((other.scope.as_str(), other.writable), ("x/y", false));
    // Not an issue link, and a host no project is on.
    assert!(
        c.resolve_url("https://example.com/a", None)
            .unwrap_err()
            .to_string()
            .contains("not a recognised issue URL")
    );
    let ghes = c
        .resolve_url("https://ghe.example.com/o/r/issues/1", None)
        .unwrap_err();
    assert!(
        ghes.to_string().contains("not a recognised issue URL"),
        "{ghes}"
    );
    // A key within the project's tracker, and a scope it does not have.
    let scope = c.project_scope(&pid("p1"), Some("4"), None).unwrap();
    assert_eq!(
        (
            scope.tracker.as_str(),
            scope.host.as_str(),
            scope.scope.as_str()
        ),
        ("github", "github.com", "o/r")
    );
    let bad = c.project_scope(&pid("p1"), None, Some("a/b")).unwrap_err();
    assert!(
        bad.to_string()
            .contains("This project does not track a/b. Use one of: o/r."),
        "{bad}"
    );
    // A project with no tracker.
    let plain = ochre_testdir::tempdir().unwrap();
    let c2 = ctx(home.path(), &[("p2", "Plain", plain.path())]);
    assert!(matches!(
        c2.project_scope(&pid("p2"), None, None).unwrap_err(),
        IssueError::Unavailable {
            reason: Unavailable::TrackerUnsupported,
            ..
        }
    ));
}

// --- Mock HTTP servers -------------------------------------------------------------------------

type Calls = Arc<Mutex<Vec<(String, String, String, Value)>>>;

/// A local HTTP server answering with `handler(method, path_and_query, body)`; every request is
/// kept as (method, path, authorization, body).
fn serve(handler: impl Fn(&str, &str, &Value) -> (u16, Value) + Send + 'static) -> (String, Calls) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let calls: Calls = Arc::default();
    let log = calls.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                continue;
            }
            let mut parts = line.split_whitespace();
            let (method, path) = (
                parts.next().unwrap_or_default().to_owned(),
                parts.next().unwrap_or_default().to_owned(),
            );
            let (mut length, mut auth) = (0usize, String::new());
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap_or(0);
                let header = header.trim_end().to_owned();
                if header.is_empty() {
                    break;
                }
                let lower = header.to_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap_or(0);
                }
                if lower.starts_with("authorization:") {
                    auth = header["authorization:".len()..].trim().to_owned();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap_or_default();
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            log.lock()
                .unwrap()
                .push((method.clone(), path.clone(), auth, body.clone()));
            let (status, answer) = handler(&method, &path, &body);
            let text = if status == 204 {
                String::new()
            } else {
                answer.to_string()
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    (base, calls)
}

fn user(id: &str, display: &str) -> Value {
    json!({ "id": id, "name": format!("{display} Person"), "displayName": display,
            "email": format!("{display}@example.com"), "avatarUrl": null })
}

fn linear_issue(identifier: &str, state_type: &str, state: &str, team: &str) -> Value {
    json!({
        "id": format!("id-{identifier}"), "identifier": identifier, "number": 1,
        "title": format!("Issue {identifier}"),
        "url": format!("https://linear.app/acme/issue/{identifier}/slug"),
        "createdAt": "2026-12-01T10:00:00.000Z", "updatedAt": "2026-12-02T10:00:00.000Z",
        "completedAt": null, "canceledAt": null,
        "state": { "id": format!("st-{state}"), "name": state, "type": state_type, "position": 1 },
        "team": { "key": team }, "creator": user("u2", "grace"), "botActor": null,
        "assignee": user("u1", "ada"),
        "labels": { "nodes": [{ "id": "l1", "name": "bug", "color": "#f00" }] },
    })
}

fn linear_handler(method: &str, _path: &str, body: &Value) -> (u16, Value) {
    assert_eq!(method, "POST");
    let query = body["query"].as_str().unwrap_or_default();
    let vars = &body["variables"];
    let op = [
        "T3Viewer",
        "T3IssueCreate",
        "T3IssueUpdate",
        "T3CommentCreate",
        "T3Issues",
        "T3Issue(",
        "T3Comments",
        "T3Team",
    ]
    .iter()
    .find(|op| query.contains(&format!("query {op}")) || query.contains(&format!("mutation {op}")))
    .copied()
    .unwrap_or("?");
    let data = match op {
        "T3Viewer" => json!({
            "viewer": user("u1", "ada"), "organization": { "urlKey": "acme" },
            "teams": { "nodes": [{ "id": "t1", "key": "ENG", "name": "Engineering" }] },
        }),
        "T3Issues" => {
            let filter = &vars["filter"];
            assert_eq!(filter["team"]["key"]["eq"], "ENG");
            let closed = filter["state"]["type"]["in"].is_array();
            let nodes = if closed {
                vec![linear_issue("ENG-2", "completed", "Done", "ENG")]
            } else {
                vec![linear_issue("ENG-1", "started", "In Progress", "ENG")]
            };
            json!({ "issues": { "nodes": nodes, "pageInfo": { "hasNextPage": false, "endCursor": null } } })
        }
        "T3Issue(" => {
            let id = vars["id"].as_str().unwrap_or_default();
            if id == "ENG-404" {
                return (
                    200,
                    json!({ "errors": [{ "message": "Entity not found: Issue" }] }),
                );
            }
            let team = if id == "OPS-9" { "OPS" } else { "ENG" };
            let mut i = linear_issue(id, "started", "In Progress", team);
            i["description"] = json!("The description");
            i["team"]["states"] = json!({ "nodes": [
                { "id": "s-done", "name": "Done", "type": "completed", "position": 2 },
                { "id": "s-todo", "name": "Todo", "type": "unstarted", "position": 1 },
                { "id": "s-prog", "name": "In Progress", "type": "started", "position": 1 },
                { "id": "s-cancel", "name": "Canceled", "type": "canceled", "position": 3 },
            ] });
            i["comments"] = json!({ "nodes": [{
                "id": "c1", "body": "First", "createdAt": "2026-12-02T10:00:00.000Z",
                "url": "https://linear.app/acme/issue/ENG-1#comment-c1", "user": user("u2", "grace"), "botActor": null,
            }], "pageInfo": { "hasNextPage": true, "endCursor": "cur1" } });
            i["attachments"] = json!({ "nodes": [
                { "url": "https://github.com/o/r/pull/12", "title": "Fix", "sourceType": "github", "metadata": { "status": "merged" } },
                { "url": "https://example.com/other", "title": "Other", "sourceType": "x", "metadata": {} },
            ] });
            i["history"] = json!({ "nodes": [{
                "id": "h1", "createdAt": "2026-12-02T11:00:00.000Z", "actor": user("u2", "grace"), "botActor": null,
                "fromState": { "id": "s-todo", "name": "Todo", "type": "unstarted", "position": 1 },
                "toState": { "id": "s-done", "name": "Done", "type": "completed", "position": 2 },
                "fromAssignee": null, "toAssignee": user("u1", "ada"),
                "addedLabels": [{ "id": "l1", "name": "bug", "color": "#f00" }], "removedLabels": [],
                "fromTitle": null, "toTitle": null,
            }] });
            json!({ "issue": i })
        }
        "T3Comments" => json!({ "issue": { "comments": { "nodes": [{
            "id": "c2", "body": "Second", "createdAt": "2026-12-03T10:00:00.000Z", "url": null,
            "user": null, "botActor": { "name": "GitHub", "userDisplayName": "GitHub", "avatarUrl": null },
        }], "pageInfo": { "hasNextPage": false, "endCursor": null } } } }),
        "T3Team" => json!({
            "teams": { "nodes": [{
                "id": "t1", "key": "ENG", "name": "Engineering",
                "states": { "nodes": [
                    { "id": "s-todo", "name": "Todo", "type": "unstarted", "position": 1 },
                    { "id": "s-done", "name": "Done", "type": "completed", "position": 2 },
                ], "pageInfo": { "hasNextPage": false, "endCursor": null } },
                "labels": { "nodes": [{ "id": "l1", "name": "bug", "color": "#f00", "description": "A defect" }],
                            "pageInfo": { "hasNextPage": false, "endCursor": null } },
                "members": { "nodes": [user("u1", "ada"), user("u2", "grace")],
                             "pageInfo": { "hasNextPage": false, "endCursor": null } },
            }] },
            "issueLabels": { "nodes": [], "pageInfo": { "hasNextPage": false, "endCursor": null } },
        }),
        "T3IssueCreate" => json!({ "issueCreate": { "success": true,
            "issue": { "identifier": "ENG-3", "url": "https://linear.app/acme/issue/ENG-3/new" } } }),
        "T3IssueUpdate" => json!({ "issueUpdate": { "success": true } }),
        "T3CommentCreate" => json!({ "commentCreate": { "success": true } }),
        _ => {
            return (
                200,
                json!({ "errors": [{ "message": format!("unexpected {query}") }] }),
            );
        }
    };
    (200, json!({ "data": data }))
}

fn linear_ref(key: &str, scope: &str) -> Ref {
    Ref {
        project_id: pid("p1"),
        tracker: "linear".into(),
        host: None,
        scope: scope.into(),
        key: key.into(),
    }
}

#[test]
fn linear_is_read_and_written_over_graphql_with_the_raw_key() {
    let (base, calls) = serve(linear_handler);
    // This is the only test that points Linear anywhere.
    ochre_engine::issues::linear::set_api_url(Some(format!("{base}/graphql")));
    let home = ochre_testdir::tempdir().unwrap();
    let plain = ochre_testdir::tempdir().unwrap();
    let store = Store::new(home.path());

    // Connecting vets the key with Linear before storing it.
    let rejected = connections::connect(
        &store,
        ConnectInput {
            tracker: "linear".into(),
            account_id: None,
            add_account: false,
            token: Some(" lin_api_key ".into()),
            fields: BTreeMap::new(),
        },
    )
    .unwrap();
    assert!(rejected.connected);
    assert_eq!(rejected.account.as_deref(), Some("ada"));
    assert_eq!(rejected.workspace.as_deref(), Some("acme"));
    assert_eq!(rejected.scopes[0].key, "ENG");
    {
        let log = calls.lock().unwrap();
        assert_eq!(
            log[0].2, "lin_api_key",
            "the key goes in as it is, without Bearer"
        );
    }
    connections::bind_project(
        &store,
        "p1",
        Some(Binding {
            tracker: "linear".into(),
            account_id: None,
            scope: "ENG".into(),
            additional_scopes: vec![],
        }),
        None,
    )
    .unwrap();
    let c = ctx(home.path(), &[("p1", "Proj", plain.path())]);

    let list = c.list(&ListInput::default());
    assert!(list.errors.is_empty(), "{:?}", list.errors);
    assert_eq!(list.entries.len(), 1);
    let e = &list.entries[0].summary;
    assert_eq!(
        (e.tracker.as_str(), e.host.as_str(), e.key.as_str()),
        ("linear", "linear.app", "ENG-1")
    );
    assert_eq!(e.display_key, "ENG-1");
    assert_eq!(e.author.as_ref().unwrap().login, "grace");
    assert_eq!(e.assignees[0].login, "ada");
    assert_eq!(e.state.name, "In Progress");
    assert_eq!(e.state.category, Category::Open);
    let closed = c.list(&ListInput {
        state: ListState::Closed,
        ..ListInput::default()
    });
    assert_eq!(
        closed.entries[0].summary.state.close_reason.as_deref(),
        Some("completed")
    );

    // Involvement names the account's handle; the filter is the handle, not the id.
    let mine = c.list(&ListInput {
        involvement: Involvement::Assigned,
        ..ListInput::default()
    });
    assert_eq!(
        mine.viewers.get("linear.app").map(String::as_str),
        Some("ada")
    );
    let sent = calls
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|c| {
            c.3["query"]
                .as_str()
                .is_some_and(|q| q.contains("query T3Issues"))
        })
        .map(|c| c.3.clone())
        .unwrap();
    assert_eq!(
        sent["variables"]["filter"]["assignee"]["displayName"]["eq"],
        "ada"
    );

    // The detail, with states in workflow order, a bot's comment, events and attachments.
    let d = c.detail(&linear_ref("ENG-1", "ENG")).unwrap();
    assert_eq!(d.body, "The description");
    assert_eq!(
        d.states.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        ["Todo", "In Progress", "Done", "Canceled"]
    );
    assert_eq!(d.comments[0].author.as_ref().unwrap().login, "grace");
    assert_eq!(d.comments_cursor.as_deref(), Some("cur1"));
    assert_eq!(d.events[0].kind, "closed");
    assert!(
        d.events
            .iter()
            .any(|e| e.kind == "assigned" && e.detail.as_deref() == Some("ada"))
    );
    assert!(d.events.iter().any(|e| e.kind == "labeled"));
    assert_eq!(d.linked_pull_requests.len(), 1);
    assert_eq!(d.linked_pull_requests[0].repository, "o/r");
    assert_eq!(d.linked_pull_requests[0].state, "merged");
    let page = c.comments(&linear_ref("ENG-1", "ENG"), "cur1").unwrap();
    assert!(page.comments[0].author.as_ref().unwrap().is_bot);
    assert!(page.next_cursor.is_none());
    // An unknown identifier is not found, and a key that is no identifier never asks.
    assert!(
        c.detail(&linear_ref("ENG-404", "ENG"))
            .unwrap_err()
            .is_not_found()
    );
    assert!(
        c.detail(&linear_ref("nope", "ENG"))
            .unwrap_err()
            .is_not_found()
    );

    // Writes: create resolves labels and the assignee by name, and refuses a stranger.
    let created = c
        .create(&CreateInput {
            scope: ScopeRef {
                project_id: pid("p1"),
                tracker: "linear".into(),
                host: None,
                scope: "ENG".into(),
            },
            title: "From the agent".into(),
            body: "Why".into(),
            labels: vec!["Bug".into()],
            assignees: vec!["grace".into()],
        })
        .unwrap();
    assert_eq!(
        (created.key.as_str(), created.display_key.as_str()),
        ("ENG-3", "ENG-3")
    );
    let input = calls
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|c| {
            c.3["query"]
                .as_str()
                .is_some_and(|q| q.contains("mutation T3IssueCreate"))
        })
        .map(|c| c.3["variables"]["input"].clone())
        .unwrap();
    assert_eq!(input["teamId"], "t1");
    assert_eq!(input["labelIds"], json!(["l1"]));
    assert_eq!(input["assigneeId"], "u2");
    let no_label = c
        .create(&CreateInput {
            scope: ScopeRef {
                project_id: pid("p1"),
                tracker: "linear".into(),
                host: None,
                scope: "ENG".into(),
            },
            title: "t".into(),
            body: String::new(),
            labels: vec!["nope".into()],
            assignees: vec![],
        })
        .unwrap_err();
    assert!(
        no_label
            .to_string()
            .contains("Linear has no label named \"nope\" for this team."),
        "{no_label}"
    );
    c.comment(&linear_ref("ENG-1", "ENG"), "On it", None)
        .unwrap();
    let wrong_team = c
        .comment(&linear_ref("OPS-9", "ENG"), "x", None)
        .unwrap_err();
    assert!(
        wrong_team
            .to_string()
            .contains("OPS-9 belongs to Linear team OPS, not ENG."),
        "{wrong_team}"
    );
    c.set_state(&linear_ref("ENG-1", "ENG"), "Done").unwrap();
    let state_update = calls
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|c| {
            c.3["query"]
                .as_str()
                .is_some_and(|q| q.contains("mutation T3IssueUpdate"))
        })
        .map(|c| c.3["variables"].clone())
        .unwrap();
    assert_eq!(state_update["input"]["stateId"], "s-done");
    assert_eq!(state_update["id"], "ENG-1");
    assert!(
        c.set_state(&linear_ref("ENG-1", "ENG"), "Sideways")
            .unwrap_err()
            .to_string()
            .contains("This team's workflow has no \"Sideways\" state.")
    );

    // A Linear URL resolves through the binding whose workspace it names.
    let resolved = c
        .resolve_url("https://linear.app/acme/issue/ENG-1/slug", None)
        .unwrap();
    assert_eq!(
        (
            resolved.tracker.as_str(),
            resolved.scope.as_str(),
            resolved.writable
        ),
        ("linear", "ENG", true)
    );
    assert!(resolved.issue.is_some());
    let elsewhere = c
        .resolve_url("https://linear.app/other/issue/ENG-1/slug", None)
        .unwrap_err();
    assert!(
        elsewhere
            .to_string()
            .contains("does not belong to the connected workspace"),
        "{elsewhere}"
    );

    // Disconnecting removes the key and unbinds the project.
    connections::connect(
        &store,
        ConnectInput {
            tracker: "linear".into(),
            account_id: None,
            add_account: false,
            token: None,
            fields: BTreeMap::new(),
        },
    )
    .unwrap();
    assert!(store.credential("linear", None).is_none());
    assert!(store.load().bindings.is_empty());
    assert!(c.list(&ListInput::default()).entries.is_empty());
}

fn jira_issue(key: &str, status: &str, category: &str) -> Value {
    json!({
        "id": "10001", "key": key,
        "fields": {
            "summary": format!("Jira {key}"),
            "status": { "name": status, "statusCategory": { "key": category } },
            "project": { "key": "ENG", "projectTypeKey": if key == "ENG-1" { "service_desk" } else { "software" } },
            "reporter": { "accountId": "a2", "displayName": "Grace", "accountType": "atlassian" },
            "assignee": { "accountId": "a1", "displayName": "Ada", "emailAddress": "ada@example.com" },
            "labels": ["backend"],
            "created": "2026-12-01T10:00:00.000+0000",
            "updated": "2026-12-02T10:00:00.000+0000",
            "resolutiondate": null,
            "description": { "type": "doc", "version": 1, "content": [
                { "type": "paragraph", "content": [{ "type": "text", "text": "Hello ", "marks": [] },
                    { "type": "text", "text": "world", "marks": [{ "type": "strong" }] }] }
            ] },
        },
        "transitions": [
            { "id": "11", "name": "Start", "to": { "name": "In Progress", "statusCategory": { "key": "indeterminate" } } },
            { "id": "21", "name": "Finish", "to": { "name": "Done", "statusCategory": { "key": "done" } } },
        ],
        "changelog": { "histories": [{
            "id": "900", "created": "2026-12-02T09:00:00.000+0000",
            "author": { "accountId": "a2", "displayName": "Grace" },
            "items": [
                { "field": "status", "fromString": "To Do", "toString": "Done" },
                { "field": "resolution", "fromString": null, "toString": "Done" },
                { "field": "labels", "fromString": "a", "toString": "a b" },
            ],
        }] },
    })
}

fn jira_handler(method: &str, path: &str, body: &Value) -> (u16, Value) {
    let route = path.split('?').next().unwrap_or_default();
    match (method, route) {
        ("GET", "/rest/api/3/myself") => (
            200,
            json!({ "accountId": "a1", "displayName": "Ada", "emailAddress": "ada@example.com" }),
        ),
        ("GET", "/rest/api/3/project/search") => (
            200,
            json!({ "values": [{ "key": "ENG", "name": "Engineering" }] }),
        ),
        ("POST", "/rest/api/3/search/jql") => {
            assert!(
                body["jql"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("project = \"ENG\"")
            );
            (
                200,
                json!({ "issues": [jira_issue("ENG-1", "To Do", "new")], "nextPageToken": null }),
            )
        }
        ("GET", "/rest/api/3/issue/ENG-1")
            if path.contains("fields=project") && !path.contains("summary") =>
        {
            (
                200,
                json!({ "fields": { "project": { "key": "ENG", "projectTypeKey": "service_desk" } } }),
            )
        }
        ("GET", "/rest/api/3/issue/ENG-1") => (200, jira_issue("ENG-1", "To Do", "new")),
        ("GET", "/rest/api/3/issue/ENG-2")
            if path.contains("fields=project") && !path.contains("summary") =>
        {
            (
                200,
                json!({ "fields": { "project": { "key": "ENG", "projectTypeKey": "software" } } }),
            )
        }
        ("GET", "/rest/api/3/issue/ENG-404") => (
            404,
            json!({ "errorMessages": ["Issue does not exist or you do not have permission to see it."] }),
        ),
        ("GET", "/rest/api/3/issue/ENG-1/comment") => (
            200,
            json!({ "total": 2, "comments": [
            { "id": "c9", "created": "2026-12-02T12:00:00.000+0000", "author": { "accountId": "a2", "displayName": "Grace" },
              "body": { "type": "doc", "version": 1, "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": "Internal note" }] }] },
              "jsdPublic": false },
        ] }),
        ),
        ("GET", "/rest/api/3/mypermissions") => (
            200,
            json!({ "permissions": {
            "TRANSITION_ISSUES": { "havePermission": true }, "ADD_COMMENTS": { "havePermission": true },
            "EDIT_ISSUES": { "havePermission": false }, "ASSIGN_ISSUES": { "havePermission": true } } }),
        ),
        ("GET", "/rest/api/3/issue/createmeta/ENG/issuetypes") => (
            200,
            json!({ "issueTypes": [
            { "id": "1", "name": "Bug", "subtask": false }, { "id": "3", "name": "Task", "subtask": false } ] }),
        ),
        ("GET", "/rest/api/3/user/assignable/search") => {
            if path.contains("startAt=0") {
                (
                    200,
                    json!([{ "accountId": "a1", "displayName": "Ada", "emailAddress": "ada@example.com" }]),
                )
            } else {
                (200, json!([]))
            }
        }
        ("GET", "/rest/api/3/user/search") => (200, json!([])),
        ("GET", "/rest/api/3/label") => (200, json!({ "values": ["backend"] })),
        ("POST", "/rest/api/3/issue") => (201, json!({ "key": "ENG-5" })),
        ("PUT", "/rest/api/3/issue/ENG-1") => (204, Value::Null),
        ("POST", "/rest/api/3/issue/ENG-1/transitions") => (204, Value::Null),
        ("POST", "/rest/api/3/issue/ENG-1/comment") => (201, json!({ "id": "c10" })),
        ("POST", "/rest/api/3/issue/ENG-2/comment") => (201, json!({ "id": "c11" })),
        _ => (
            404,
            json!({ "errorMessages": [format!("unexpected {method} {path}")] }),
        ),
    }
}

fn jira_ref(key: &str) -> Ref {
    Ref {
        project_id: pid("p1"),
        tracker: "jira".into(),
        host: None,
        scope: "ENG".into(),
        key: key.into(),
    }
}

#[test]
fn jira_is_read_and_written_over_rest_with_basic_auth() {
    let (base, calls) = serve(jira_handler);
    let home = ochre_testdir::tempdir().unwrap();
    let plain = ochre_testdir::tempdir().unwrap();
    let store = Store::new(home.path());
    let fields: BTreeMap<String, String> = [
        ("site".to_owned(), base.clone()),
        ("email".to_owned(), "ada@example.com".to_owned()),
    ]
    .into();

    // A site and an email are needed beside the token.
    let missing = connections::connect(
        &store,
        ConnectInput {
            tracker: "jira".into(),
            account_id: None,
            add_account: false,
            token: Some("tok".into()),
            fields: BTreeMap::new(),
        },
    )
    .unwrap_err();
    assert_eq!(missing.to_string(), "Jira needs its site too.");
    let connected = connections::connect(
        &store,
        ConnectInput {
            tracker: "jira".into(),
            account_id: None,
            add_account: false,
            token: Some("tok".into()),
            fields: fields.clone(),
        },
    )
    .unwrap();
    assert_eq!(connected.account.as_deref(), Some("Ada"));
    assert_eq!(connected.scopes[0].name, "Engineering");
    assert_eq!(
        calls.lock().unwrap()[0].2,
        "Basic YWRhQGV4YW1wbGUuY29tOnRvaw==",
        "email:token as basic auth"
    );
    // The same credential cannot be another account.
    let twice = connections::connect(
        &store,
        ConnectInput {
            tracker: "jira".into(),
            account_id: None,
            add_account: true,
            token: Some("tok".into()),
            fields: fields.clone(),
        },
    )
    .unwrap_err();
    assert!(
        twice
            .to_string()
            .contains("already connected as another account"),
        "{twice}"
    );
    connections::bind_project(
        &store,
        "p1",
        Some(Binding {
            tracker: "jira".into(),
            account_id: None,
            scope: "ENG".into(),
            additional_scopes: vec![],
        }),
        None,
    )
    .unwrap();
    let c = ctx(home.path(), &[("p1", "Proj", plain.path())]);

    let list = c.list(&ListInput::default());
    assert!(list.errors.is_empty(), "{:?}", list.errors);
    let e = &list.entries[0].summary;
    assert_eq!(
        (e.tracker.as_str(), e.host.as_str(), e.key.as_str()),
        ("jira", "atlassian.net", "ENG-1")
    );
    assert_eq!(e.url, format!("{base}/browse/ENG-1"));
    assert_eq!(
        e.created_at, "2026-12-01T10:00:00.000Z",
        "Jira's +0000 is read as UTC"
    );
    assert_eq!(e.state.category, Category::Open);
    assert_eq!(e.labels[0].name, "backend");
    assert_eq!(e.author.as_ref().unwrap().login, "Grace");

    let d = c.detail(&jira_ref("ENG-1")).unwrap();
    assert_eq!(d.body, "Hello **world**");
    assert!(
        d.comment_audiences,
        "a service desk project has customer replies"
    );
    assert_eq!(d.comments[0].body, "Internal note");
    assert!(d.comments[0].internal);
    assert_eq!(d.comments_cursor.as_deref(), Some("1"));
    assert_eq!(
        d.states.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        ["To Do", "In Progress", "Done"]
    );
    assert!(
        d.viewer_permissions.set_state
            && !d.viewer_permissions.edit
            && d.viewer_permissions.assignees
    );
    assert!(
        d.events
            .iter()
            .any(|e| e.kind == "closed" && e.detail.as_deref() == Some("Done"))
    );
    assert!(
        d.events
            .iter()
            .any(|e| e.kind == "labeled" && e.detail.as_deref() == Some("b"))
    );
    assert!(c.detail(&jira_ref("ENG-404")).unwrap_err().is_not_found());

    // A comment on a service desk issue is internal unless public.
    c.comment(&jira_ref("ENG-1"), "Hidden **note**", Some("internal"))
        .unwrap();
    let posted = calls
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|c| c.0 == "POST" && c.1 == "/rest/api/3/issue/ENG-1/comment")
        .map(|c| c.3.clone())
        .unwrap();
    assert_eq!(posted["properties"][0]["value"]["internal"], true);
    assert_eq!(posted["body"]["type"], "doc");
    c.comment(&jira_ref("ENG-1"), "To the customer", Some("public"))
        .unwrap();
    let public = calls
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|c| c.0 == "POST" && c.1 == "/rest/api/3/issue/ENG-1/comment")
        .map(|c| c.3.clone())
        .unwrap();
    assert_eq!(public["properties"][0]["value"]["internal"], false);
    // A software project has no internal notes.
    let none = c
        .comment(&jira_ref("ENG-2"), "x", Some("internal"))
        .unwrap_err();
    assert!(
        none.to_string()
            .contains("ENG-2 is not in a Service Management project"),
        "{none}"
    );
    c.comment(&jira_ref("ENG-2"), "plain", None).unwrap();
    // Another project's key is refused before anything is sent.
    let foreign = c.comment(&jira_ref("OPS-1"), "x", None).unwrap_err();
    assert!(
        foreign
            .to_string()
            .contains("OPS-1 does not belong to Jira project ENG."),
        "{foreign}"
    );

    // Moving follows the workflow's transitions.
    c.set_state(&jira_ref("ENG-1"), "Done").unwrap();
    let moved = calls
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|c| c.1.ends_with("/transitions"))
        .map(|c| c.3.clone())
        .unwrap();
    assert_eq!(moved["transition"]["id"], "21");
    assert!(
        c.set_state(&jira_ref("ENG-1"), "Archived")
            .unwrap_err()
            .to_string()
            .contains("has no move to \"Archived\" from \"To Do\"")
    );

    // Create files a Task, with the description as ADF and the assignee by account id.
    let created = c
        .create(&CreateInput {
            scope: ScopeRef {
                project_id: pid("p1"),
                tracker: "jira".into(),
                host: None,
                scope: "ENG".into(),
            },
            title: "Filed".into(),
            body: "Some *text*".into(),
            labels: vec!["backend".into()],
            assignees: vec!["Ada".into()],
        })
        .unwrap();
    assert_eq!(created.key, "ENG-5");
    assert_eq!(created.url, format!("{base}/browse/ENG-5"));
    let body = calls
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|c| c.0 == "POST" && c.1 == "/rest/api/3/issue")
        .map(|c| c.3.clone())
        .unwrap();
    assert_eq!(body["fields"]["issuetype"]["id"], "3");
    assert_eq!(body["fields"]["assignee"]["accountId"], "a1");
    assert_eq!(body["fields"]["description"]["type"], "doc");
    let spaced = c
        .create(&CreateInput {
            scope: ScopeRef {
                project_id: pid("p1"),
                tracker: "jira".into(),
                host: None,
                scope: "ENG".into(),
            },
            title: "t".into(),
            body: String::new(),
            labels: vec!["two words".into()],
            assignees: vec![],
        })
        .unwrap_err();
    assert!(
        spaced.to_string().contains("A Jira label has no spaces"),
        "{spaced}"
    );

    // Update writes the summary and refuses a description Markdown cannot keep.
    c.update(
        &jira_ref("ENG-1"),
        &Update {
            title: Some("Retitled".into()),
            ..Update::default()
        },
    )
    .unwrap();
    let put = calls
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|c| c.0 == "PUT")
        .map(|c| c.3.clone())
        .unwrap();
    assert_eq!(put["fields"]["summary"], "Retitled");

    // Candidates: labels and assignable people.
    let cands = c
        .candidates(
            &ScopeRef {
                project_id: pid("p1"),
                tracker: "jira".into(),
                host: None,
                scope: "ENG".into(),
            },
            None,
        )
        .unwrap();
    assert_eq!(cands.labels[0].name, "backend");
    assert!(cands.assignee_search);
    assert_eq!(cands.assignees[0].id, "a1");

    // Disconnecting clears the credential.
    connections::connect(
        &store,
        ConnectInput {
            tracker: "jira".into(),
            account_id: None,
            add_account: false,
            token: None,
            fields: BTreeMap::new(),
        },
    )
    .unwrap();
    assert!(store.credential("jira", None).is_none());
    let unconnected = c.list(&ListInput::default());
    assert!(unconnected.entries.is_empty());
}

#[test]
fn a_second_account_and_a_rejected_credential_are_kept_apart() {
    let (base, _) = serve(|_, path, _| {
        if path.starts_with("/rest/api/3/myself") {
            (401, json!({ "message": "Basic auth failed" }))
        } else {
            (200, json!({ "values": [] }))
        }
    });
    let home = ochre_testdir::tempdir().unwrap();
    let store = Store::new(home.path());
    let fields: BTreeMap<String, String> = [
        ("site".to_owned(), base),
        ("email".to_owned(), "a@b.c".to_owned()),
    ]
    .into();
    let rejected = connections::connect(
        &store,
        ConnectInput {
            tracker: "jira".into(),
            account_id: None,
            add_account: true,
            token: Some("bad".into()),
            fields,
        },
    )
    .unwrap_err();
    assert_eq!(
        rejected,
        connections::ConnectError::Rejected("Jira rejected the email or API token.".into())
    );
    assert!(
        store.load().accounts.is_empty(),
        "nothing is stored for a refused credential"
    );
    // An unknown tracker, and an account that is not saved.
    assert_eq!(
        connections::connect(
            &store,
            ConnectInput {
                tracker: "nothing".into(),
                account_id: None,
                add_account: false,
                token: Some("x".into()),
                fields: BTreeMap::new(),
            }
        )
        .unwrap_err(),
        connections::ConnectError::UnknownTracker
    );
    let stranger = connections::bind_project(
        &store,
        "p1",
        Some(Binding {
            tracker: "linear".into(),
            account_id: Some("ghost".into()),
            scope: "ENG".into(),
            additional_scopes: vec![],
        }),
        None,
    )
    .unwrap_err();
    assert_eq!(
        stranger,
        connections::ConnectError::Failed("This account is not saved on the server.".into())
    );
}

// --- Thread links ------------------------------------------------------------------------------

#[tokio::test]
async fn issues_are_linked_to_threads_and_found_from_the_issue() {
    let home = ochre_testdir::tempdir().unwrap();
    let repo = checkout("https://github.com/o/r.git");
    seed(
        repo.path(),
        json!({ "pulls": [], "issues": [issue(5, "Five", "OPEN", "2026-12-02T10:00:00Z")] }),
    );
    let ochre = Ochre::open(Config {
        home: home.path().to_path_buf(),
        claude_binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-claude"))),
        opencode_binary: None,
        gh_binary: fake_gh(),
        glab_binary: None,
        mcp_port: 0,
    })
    .await
    .unwrap();
    let project = ochre
        .create_project("", repo.path().to_str().unwrap())
        .await
        .unwrap();
    let launch = |title: &str| LaunchThread {
        project_id: project.clone(),
        title: title.to_owned(),
        provider: ProviderKind::ClaudeCode,
        provider_instance: None,
        model: None,
        model_options: Default::default(),
        permission_mode: PermissionMode::Supervised,
        prompt: None,
        delegated_from: None,
    };
    let (thread, _) = ochre.launch_thread(launch("Fix five")).await.unwrap();
    let (other, _) = ochre.launch_thread(launch("Other")).await.unwrap();

    let resolved = ochre
        .issue_resolve_url(
            "https://github.com/o/r/issues/5".into(),
            Some(project.clone()),
        )
        .await
        .unwrap();
    assert_eq!(resolved.project_id, project);
    let r = Ref {
        project_id: resolved.project_id.clone(),
        tracker: resolved.tracker.clone(),
        host: Some(resolved.host.clone()),
        scope: resolved.scope.clone(),
        key: resolved.key.clone(),
    };
    let info = ochre.issue_link_metadata(r.clone()).await.unwrap();
    let link = IssueLink {
        tracker: resolved.tracker.clone(),
        host: resolved.host.clone(),
        scope: resolved.scope.clone(),
        key: resolved.key.clone(),
        project_id: project.clone(),
        url: info.url.clone(),
        source: "agent".into(),
        linked_at: 0,
        display_key: info.display_key.clone(),
        title: info.title.clone(),
    };
    assert!(
        !ochre
            .link_thread_issue(&thread, link.clone())
            .await
            .unwrap()
    );
    assert!(
        ochre
            .link_thread_issue(&thread, link.clone())
            .await
            .unwrap(),
        "linking twice is a no-op"
    );
    let links = ochre.thread_issues(&thread).unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].display_key, "#5");
    assert!(links[0].linked_at > 0);
    // The same issue spelled with another case of the scope is the same link.
    let shouted = IssueLink {
        scope: "O/R".into(),
        host: "GitHub.com".into(),
        ..link.clone()
    };
    assert!(ochre.link_thread_issue(&thread, shouted).await.unwrap());
    // Found from the issue, and gone once unlinked.
    ochre.link_thread_issue(&other, link.clone()).await.unwrap();
    let linked = ochre.linked_issue_threads(&link.identity());
    assert_eq!(linked.len(), 2);
    assert!(
        ochre
            .unlink_thread_issue(&other, &link.identity())
            .await
            .unwrap()
    );
    assert!(
        !ochre
            .unlink_thread_issue(&other, &link.identity())
            .await
            .unwrap()
    );
    assert_eq!(ochre.linked_issue_threads(&link.identity()).len(), 1);
    // The links survive a restart of the app.
    drop(ochre);
}
