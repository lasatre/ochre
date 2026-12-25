//! T3's pull request and CI tools on the facade, end to end against the fake `gh` and a local
//! bare repository standing in for GitHub's git side.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_core::*;
use ochre_engine::pr_watch::TargetInput;
use ochre_engine::pull_requests::{
    CreateArgs, ListArgs, MergeArgs, PrScope, ReadArgs, RespondArgs, ReviewArgs, ReviewLine,
    UpdateArgs,
};
use ochre_engine::{Config, LaunchThread, Ochre};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(30);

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
    thread: ThreadId,
    repo: PathBuf,
    scope: PrScope,
    _dirs: Vec<ochre_testdir::TempDir>,
}

/// A checkout on branch `feat` whose `origin` is `github.com/o/r`, with pushes going to a local
/// bare repository.
async fn env() -> Env {
    let home = ochre_testdir::tempdir().unwrap();
    let repo_dir = ochre_testdir::tempdir().unwrap();
    let bare_dir = ochre_testdir::tempdir().unwrap();
    let repo = repo_dir.path().to_path_buf();
    git(bare_dir.path(), &["init", "-q", "--bare"]);
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("readme.txt"), "hi\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "init"]);
    git(
        &repo,
        &["remote", "add", "origin", "https://github.com/o/r.git"],
    );
    // Never the real host.
    git(&repo, &["config", "http.proxy", "http://127.0.0.1:9"]);
    let bare = bare_dir.path().to_string_lossy().replace('\\', "/");
    git(
        &repo,
        &[
            "config",
            &format!("url.{bare}.insteadOf"),
            "https://github.com/o/r.git",
        ],
    );
    git(&repo, &["checkout", "-q", "-b", "feat"]);
    std::fs::write(repo.join("feature.txt"), "x\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "feature"]);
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
        .create_project("", repo.to_str().unwrap())
        .await
        .unwrap();
    let (thread, _) = ochre
        .launch_thread(LaunchThread {
            project_id: project,
            title: String::new(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            prompt: Some("hello".into()),
            delegated_from: None,
        })
        .await
        .unwrap();
    ochre.wait(&thread, WAIT).await.unwrap();
    let scope = ochre.pr_scope(Some(&thread), None).unwrap();
    Env {
        ochre,
        thread,
        repo,
        scope,
        _dirs: vec![home, repo_dir, bare_dir],
    }
}

impl Env {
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
    /// Edits the fake's pull request `n`.
    fn edit(&self, n: u64, f: impl FnOnce(&mut Value)) {
        let mut state = self.state();
        let pulls = state["pulls"].as_array_mut().unwrap();
        f(pulls.iter_mut().find(|p| p["number"] == n).unwrap());
        self.set_state(state);
    }
    async fn open_pr(&self) -> Value {
        let created = self
            .ochre
            .pr_create(
                &self.thread,
                &CreateArgs {
                    title: "Add feature".into(),
                    body: "Does x.".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(created["created"], true, "{created}");
        created
    }
}

fn target(n: u64) -> TargetInput {
    TargetInput {
        number: Some(n),
        ..Default::default()
    }
}

#[tokio::test]
async fn creating_pushes_opens_links_and_a_second_call_answers_the_open_pr() {
    let e = env().await;
    let created = e.open_pr().await;
    assert_eq!(created["number"], 1);
    assert_eq!(created["url"], "https://github.com/o/r/pull/1");
    assert_eq!(created["host"], "github.com");
    assert_eq!(created["repository"], "o/r");
    assert!(
        created.get("next").is_none(),
        "only a delegated child is asked to report"
    );
    let pr = e.state()["pulls"][0].clone();
    assert_eq!(pr["base"]["ref"], "main");
    assert_eq!(pr["head"]["ref"], "feat");
    assert_eq!(pr["draft"], false);
    let links = e.ochre.thread_pull_requests(&e.thread).unwrap();
    assert_eq!(
        (links.len(), links[0].number),
        (1, 1),
        "linked to the thread"
    );
    // The branch really went to the bare repository.
    let pushed = std::process::Command::new("git")
        .args(["ls-remote", "origin", "feat"])
        .current_dir(&e.repo)
        .output()
        .unwrap();
    assert!(!pushed.stdout.is_empty());

    let again = e
        .ochre
        .pr_create(
            &e.thread,
            &CreateArgs {
                title: "Another".into(),
                body: String::new(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (again["created"].clone(), again["number"].clone()),
        (json!(false), json!(1))
    );
    assert_eq!(e.state()["pulls"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn creating_can_draft_label_and_refuses_a_private_pr_or_the_base_branch() {
    let e = env().await;
    let err = e
        .ochre
        .pr_create(
            &e.thread,
            &CreateArgs {
                title: "t".into(),
                private: true,
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        err,
        "GitHub has no private pull requests. Nothing was pushed. Leave out private to open a public one."
    );
    let err = e
        .ochre
        .pr_create(
            &e.thread,
            &CreateArgs {
                title: "t".into(),
                base: Some("feat".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(err.contains("feat is the base branch"), "{err}");
    assert!(
        e.state()["pulls"].as_array().is_none_or(Vec::is_empty),
        "nothing opened"
    );

    // A labelled draft; the fake has no PR 1 yet for the label call to find, so open it first.
    let created = e
        .ochre
        .pr_create(
            &e.thread,
            &CreateArgs {
                title: "Draft".into(),
                body: "b".into(),
                draft: true,
                labels: Some(vec!["wip".into()]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(created["created"], true);
    let pr = e.state()["pulls"][0].clone();
    assert_eq!(pr["draft"], true);
    assert_eq!(pr["labels"], json!([{ "name": "wip" }]));
}

#[tokio::test]
async fn a_delegated_childs_create_asks_for_its_report() {
    let e = env().await;
    let (child, _) = e
        .ochre
        .launch_thread(LaunchThread {
            project_id: e
                .ochre
                .read(|s| s.threads.get(&e.thread).unwrap().project_id.clone()),
            title: String::new(),
            provider: ProviderKind::ClaudeCode,
            provider_instance: None,
            model: None,
            model_options: Default::default(),
            permission_mode: PermissionMode::Supervised,
            prompt: Some("hello".into()),
            delegated_from: Some(ochre_core::Delegation {
                parent_thread_id: e.thread.clone(),
                wake: true,
                delivered: false,
            }),
        })
        .await
        .unwrap();
    e.ochre.wait(&child, WAIT).await.unwrap();
    let created = e
        .ochre
        .pr_create(
            &child,
            &CreateArgs {
                title: "From child".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        created["next"],
        "End your reply with: PR <full URL>, head <SHA>, checks and reviews <state>."
    );
}

#[tokio::test]
async fn reading_defaults_to_the_branchs_pr_and_expands_by_section() {
    let e = env().await;
    e.open_pr().await;
    e.edit(1, |p| {
        p["head"]["sha"] = json!("aaaaaaa1111");
        p["review_threads"] = json!([
            { "id": "T1", "path": "a.rs", "line": 3, "isResolved": false, "isOutdated": false,
              "comments": [{ "author": { "login": "rev" }, "body": "Why?", "createdAt": "2026-12-01T00:00:00Z" }] },
            { "id": "T2", "path": "b.rs", "line": 5, "isResolved": true, "isOutdated": true,
              "comments": [{ "author": { "login": "rev" }, "body": "Done", "createdAt": "2026-12-01T00:00:00Z" }] },
        ]);
        p["comments"] = json!([{ "id": 7, "user": { "login": "bob" }, "body": "Looks good", "created_at": "2026-12-02T00:00:00Z", "updated_at": "2026-12-02T00:00:00Z" }]);
        p["reviews"] = json!([{ "id": 8, "user": { "login": "amy" }, "body": "Ship it", "state": "APPROVED", "submitted_at": "2026-12-03T00:00:00Z" }]);
    });
    let plain = e
        .ochre
        .pr_read(&e.scope, &TargetInput::default(), &ReadArgs::default())
        .await
        .unwrap();
    assert_eq!(plain["number"], 1);
    assert_eq!(plain["title"], "Add feature");
    assert_eq!(plain["head_sha"], "aaaaaaa1111");
    assert_eq!(plain["head_branch"], "feat");
    assert_eq!(plain["unresolved_threads"], 1);
    assert_eq!(plain["mergeability"], "mergeable");
    assert!(plain.get("body").is_none() && plain.get("conversation").is_none());
    assert_eq!(
        plain["checks"],
        json!({ "passed": 1, "pending": 1, "failed": [] })
    );

    let full = e
        .ochre
        .pr_read(
            &e.scope,
            &target(1),
            &ReadArgs {
                include: vec![
                    "body".into(),
                    "checks".into(),
                    "threads".into(),
                    "comments".into(),
                    "diff".into(),
                ],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(full["body"], "Does x.");
    assert_eq!(full["check_runs"].as_array().unwrap().len(), 2);
    let threads = full["conversation"]["review_threads"].as_array().unwrap();
    assert_eq!(threads.len(), 1, "resolved threads are left out");
    assert_eq!(threads[0]["comments"][0]["body"], "Why?");
    assert_eq!(threads[0]["more_comments"], false);
    let comments = full["conversation"]["comments"].as_array().unwrap();
    assert_eq!(comments.len(), 2);
    assert_eq!(comments[0]["kind"], "issue-comment");
    assert_eq!(comments[1]["kind"], "review");
    assert_eq!(comments[1]["review_state"], "approved");
    assert!(full["conversation"]["next_cursor"].is_null());
    assert!(
        full["diff"]["patch"]
            .as_str()
            .unwrap()
            .starts_with("diff --git")
    );

    let with_resolved = e
        .ochre
        .pr_read(
            &e.scope,
            &target(1),
            &ReadArgs {
                include: vec!["threads".into()],
                include_resolved: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        with_resolved["conversation"]["review_threads"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let by_url = e
        .ochre
        .pr_read(
            &e.scope,
            &TargetInput {
                url: Some("https://github.com/o/r/pull/1".into()),
                ..Default::default()
            },
            &ReadArgs::default(),
        )
        .await
        .unwrap();
    assert_eq!(by_url["number"], 1);
    let err = e
        .ochre
        .pr_read(
            &e.scope,
            &TargetInput::default(),
            &ReadArgs {
                cursor: Some("zzz".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        err,
        "This cursor is not from this tool. Pass a nextCursor from its last result."
    );
}

#[tokio::test]
async fn a_long_conversation_pages_with_a_cursor() {
    let e = env().await;
    e.open_pr().await;
    e.edit(1, |p| {
        p["review_threads"] = json!((0..5).map(|i| json!({
            "id": format!("T{i}"), "path": "a.rs", "line": i + 1, "isResolved": false, "isOutdated": false,
            "comments": [{ "author": { "login": "rev" }, "body": "x".repeat(15_000), "createdAt": "2026-12-01T00:00:00Z" }],
        })).collect::<Vec<_>>());
    });
    let args = |cursor: Option<String>| ReadArgs {
        include: vec!["threads".into()],
        cursor,
        ..Default::default()
    };
    let first = e
        .ochre
        .pr_read(&e.scope, &target(1), &args(None))
        .await
        .unwrap();
    let got = first["conversation"]["review_threads"]
        .as_array()
        .unwrap()
        .len();
    assert!(got < 5);
    let mut cursor = first["conversation"]["next_cursor"]
        .as_str()
        .map(str::to_owned);
    let mut seen = got;
    while let Some(c) = cursor {
        let page = e
            .ochre
            .pr_read(&e.scope, &target(1), &args(Some(c)))
            .await
            .unwrap();
        seen += page["conversation"]["review_threads"]
            .as_array()
            .unwrap()
            .len();
        cursor = page["conversation"]["next_cursor"]
            .as_str()
            .map(str::to_owned);
    }
    assert_eq!(seen, 5);
}

#[tokio::test]
async fn the_listing_covers_this_threads_repository() {
    let e = env().await;
    e.open_pr().await;
    let listed = e
        .ochre
        .pr_list(&e.scope, &ListArgs::default())
        .await
        .unwrap();
    assert_eq!(listed["pull_requests"][0]["title"], "Add feature");
    assert_eq!(listed["pull_requests"][0]["head_branch"], "feat");
    assert_eq!(listed["pull_requests"][0]["state"], "open");
    assert_eq!(listed["pull_requests"][0]["author"], "tester");
    assert!(listed["next_cursor"].is_null() && listed["truncated"] == false);
    let none = e
        .ochre
        .pr_list(
            &e.scope,
            &ListArgs {
                state: Some("merged".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(none["pull_requests"], json!([]));
    let err = e
        .ochre
        .pr_list(
            &e.scope,
            &ListArgs {
                cursor: Some("bad".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(err.starts_with("This cursor is not from this tool"));
}

#[tokio::test]
async fn updating_edits_labels_reviewers_drafts_and_state() {
    let e = env().await;
    e.open_pr().await;
    let none = e
        .ochre
        .pr_update(&e.scope, &target(1), &UpdateArgs::default())
        .await
        .unwrap_err();
    assert_eq!(
        none,
        "Pass title, body, ready, state, add_labels, remove_labels, or request_reviewers."
    );
    e.ochre
        .pr_update(
            &e.scope,
            &TargetInput::default(),
            &UpdateArgs {
                title: Some("Better".into()),
                body: Some("Longer".into()),
                add_labels: Some(vec!["bug".into(), "ci".into()]),
                request_reviewers: Some(vec!["alice".into()]),
                ready: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let pr = e.state()["pulls"][0].clone();
    assert_eq!(
        (pr["title"].clone(), pr["body"].clone()),
        (json!("Better"), json!("Longer"))
    );
    assert_eq!(pr["draft"], true);
    assert_eq!(pr["requested_reviewers"], json!([{ "login": "alice" }]));
    e.ochre
        .pr_update(
            &e.scope,
            &target(1),
            &UpdateArgs {
                remove_labels: Some(vec!["bug".into()]),
                ready: Some(true),
                state: Some("closed".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let pr = e.state()["pulls"][0].clone();
    assert_eq!(pr["labels"], json!([{ "name": "ci" }]));
    assert_eq!(
        (pr["draft"].clone(), pr["state"].clone()),
        (json!(false), json!("closed"))
    );
    e.ochre
        .pr_update(
            &e.scope,
            &target(1),
            &UpdateArgs {
                state: Some("open".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(e.state()["pulls"][0]["state"], "open");
}

#[tokio::test]
async fn responding_comments_replies_and_resolves() {
    let e = env().await;
    e.open_pr().await;
    e.edit(1, |p| {
        p["review_threads"] = json!([{ "id": "T1", "path": "a.rs", "line": 3, "isResolved": false,
            "isOutdated": false, "comments": [{ "author": { "login": "rev" }, "body": "Why?", "createdAt": "2026-12-01T00:00:00Z" }] }]);
    });
    let r = |body: Option<&str>, thread: Option<&str>, resolved: Option<bool>| RespondArgs {
        body: body.map(str::to_owned),
        review_thread_id: thread.map(str::to_owned),
        resolved,
    };
    assert_eq!(
        e.ochre
            .pr_respond(&e.scope, &target(1), &r(None, Some("T1"), None))
            .await
            .unwrap_err(),
        "Pass body, or review_thread_id with resolved."
    );
    assert_eq!(
        e.ochre
            .pr_respond(&e.scope, &target(1), &r(Some("x"), None, Some(true)))
            .await
            .unwrap_err(),
        "resolved needs review_thread_id."
    );
    let commented = e
        .ochre
        .pr_respond(&e.scope, &target(1), &r(Some("Thanks all"), None, None))
        .await
        .unwrap();
    assert_eq!(
        (commented["replied"].clone(), commented["resolved"].clone()),
        (json!(true), Value::Null)
    );
    assert_eq!(e.state()["pulls"][0]["comments"][0]["body"], "Thanks all");
    let both = e
        .ochre
        .pr_respond(
            &e.scope,
            &target(1),
            &r(Some("Fixed"), Some("T1"), Some(true)),
        )
        .await
        .unwrap();
    assert_eq!(
        (both["replied"].clone(), both["resolved"].clone()),
        (json!(true), json!(true))
    );
    let thread = e.state()["pulls"][0]["review_threads"][0].clone();
    assert_eq!(thread["isResolved"], true);
    assert_eq!(thread["comments"][1]["body"], "Fixed");
    let reopened = e
        .ochre
        .pr_respond(&e.scope, &target(1), &r(None, Some("T1"), Some(false)))
        .await
        .unwrap();
    assert_eq!(reopened["replied"], false);
    assert_eq!(
        e.state()["pulls"][0]["review_threads"][0]["isResolved"],
        false
    );
    let err = e
        .ochre
        .pr_respond(
            &e.scope,
            &target(1),
            &r(Some("x"), Some("T404"), Some(true)),
        )
        .await
        .unwrap_err();
    assert!(err.contains("did not belong"), "{err}");
}

#[tokio::test]
async fn reviewing_needs_the_head_to_approve_and_places_comments_by_the_diff() {
    let e = env().await;
    e.open_pr().await;
    let head = "abc123";
    let review = |verdict: &str, head: Option<&str>, comments: Vec<ReviewLine>| ReviewArgs {
        verdict: verdict.into(),
        expected_head_sha: head.map(str::to_owned),
        body: Some("Notes".into()),
        comments,
    };
    let err = e
        .ochre
        .pr_review(&e.scope, &target(1), &review("approve", None, vec![]))
        .await
        .unwrap_err();
    assert!(
        err.starts_with("Approving needs expected_head_sha"),
        "{err}"
    );
    let line = |path: &str, line: u64, side: Option<&str>| ReviewLine {
        path: path.into(),
        line,
        start_line: None,
        side: side.map(str::to_owned),
        body: "Hmm".into(),
    };
    let err = e
        .ochre
        .pr_review(
            &e.scope,
            &target(1),
            &review("comment", None, vec![line("src/lib.rs", 40, None)]),
        )
        .await
        .unwrap_err();
    assert_eq!(
        err,
        "src/lib.rs line 40 (new side) is not in this PR's diff. Comment on a changed line or one shown around it."
    );
    assert!(e.state()["submitted_reviews"].is_null());
    e.ochre
        .pr_review(
            &e.scope,
            &target(1),
            &review(
                "request-changes",
                Some(head),
                vec![
                    line("src/lib.rs", 3, None),
                    line("src/lib.rs", 2, Some("old")),
                ],
            ),
        )
        .await
        .unwrap();
    let sent = e.state()["submitted_reviews"][0]["review"].clone();
    assert_eq!(sent["event"], "REQUEST_CHANGES");
    assert_eq!(sent["comments"][0]["side"], "RIGHT");
    assert_eq!(sent["comments"][1]["side"], "LEFT");
    let err = e
        .ochre
        .pr_review(
            &e.scope,
            &target(1),
            &review("approve", Some("deadbeef"), vec![]),
        )
        .await
        .unwrap_err();
    assert!(
        err.starts_with("The head is now abc123, not deadbeef."),
        "{err}"
    );
}

#[tokio::test]
async fn merging_reports_the_state_after_and_follows_the_head() {
    let e = env().await;
    e.open_pr().await;
    let merge = |sha: &str, method: Option<&str>, auto: bool| MergeArgs {
        expected_head_sha: sha.into(),
        method: method.map(str::to_owned),
        auto,
        stack: false,
    };
    let err = e
        .ochre
        .pr_merge(&e.scope, &target(1), &merge("bad1234", None, false))
        .await
        .unwrap_err();
    assert!(err.contains("Review the new commits first."), "{err}");
    e.edit(1, |p| p["merge_state_status"] = json!("BLOCKED"));
    let armed = e
        .ochre
        .pr_merge(&e.scope, &target(1), &merge("abc123", Some("squash"), true))
        .await
        .unwrap();
    assert_eq!(armed["state"], "open", "auto-merge waits for checks");
    assert_eq!(
        e.state()["auto_merges"][0]["input"]["mergeMethod"],
        "SQUASH"
    );
    e.edit(1, |p| p["merge_state_status"] = json!("CLEAN"));
    let merged = e
        .ochre
        .pr_merge(
            &e.scope,
            &TargetInput::default(),
            &merge("abc123", None, false),
        )
        .await
        .unwrap();
    assert_eq!(merged["state"], "merged");
    assert_eq!(merged["number"], 1);
}

#[tokio::test]
async fn merging_a_stack_pins_every_open_layer() {
    let e = env().await;
    e.open_pr().await;
    e.set_state({
        let mut s = e.state();
        s["pulls"][0]["head"]["sha"] = json!("2222222b");
        s["stacks"] = json!([{ "number": 40, "base": "main", "pull_requests": [
            { "number": 7, "state": "closed", "merged_at": "2026-12-01T00:00:00Z", "draft": false, "head": { "ref": "a", "sha": "7777777" } },
            { "number": 8, "state": "open", "merged_at": null, "draft": false, "head": { "ref": "b", "sha": "8888888" } },
            { "number": 1, "state": "open", "merged_at": null, "draft": false, "head": { "ref": "feat", "sha": "2222222b" } },
        ]}]);
        s
    });
    let merged = e
        .ochre
        .pr_merge(
            &e.scope,
            &target(1),
            &MergeArgs {
                expected_head_sha: "2222222".into(),
                method: Some("squash".into()),
                stack: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(merged["state"], "merged");
    assert_eq!(e.state()["merges"][0]["async"]["sha"], "2222222b");
    // Outside a stack the option is refused.
    let e2 = env().await;
    e2.open_pr().await;
    let err = e2
        .ochre
        .pr_merge(
            &e2.scope,
            &target(1),
            &MergeArgs {
                expected_head_sha: "abc123".into(),
                stack: true,
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        err,
        "PR #1 is not in a stack this host can merge. Merge it without stack."
    );
}

fn ci_state() -> Value {
    json!({
        "check_runs": [
            { "name": "build", "status": "completed", "conclusion": "failure", "html_url": "https://github.com/o/r/actions/runs/5/job/10" },
            { "name": "test", "status": "completed", "conclusion": "failure", "html_url": "https://github.com/o/r/actions/runs/5/job/11" },
            { "name": "lint", "status": "completed", "conclusion": "success", "html_url": "https://github.com/o/r/actions/runs/6/job/12" },
        ],
        "jobs": {
            "10": { "run_id": 5, "conclusion": "failure", "log": "a\nb\nc\nboom\n" },
            "11": { "run_id": 5, "conclusion": "failure", "log": "t1\nt2\n" },
            "12": { "run_id": 6, "conclusion": "success", "log": "fine\n" },
        },
    })
}

#[tokio::test]
async fn ci_logs_read_the_failing_checks_or_the_named_one() {
    let e = env().await;
    e.open_pr().await;
    let mut s = e.state();
    for (k, v) in ci_state().as_object().unwrap() {
        s[k] = v.clone();
    }
    e.set_state(s);
    let logs = e
        .ochre
        .ci_logs(&e.scope, &target(1), None, Some(2))
        .await
        .unwrap();
    let checks = logs["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 2, "only the failing checks");
    assert_eq!(checks[0]["name"], "build");
    assert_eq!(checks[0]["log"], "c\nboom");
    assert_eq!(checks[0]["truncated"], true);
    assert_eq!(checks[1]["log"], "t1\nt2");
    let named = e
        .ochre
        .ci_logs(&e.scope, &target(1), Some("LINT"), None)
        .await
        .unwrap();
    assert_eq!(named["checks"][0]["log"], "fine");
    let err = e
        .ochre
        .ci_logs(&e.scope, &target(1), Some("nope"), None)
        .await
        .unwrap_err();
    assert_eq!(err, "No check is named nope. Checks: build, test, lint.");
}

#[tokio::test]
async fn many_failures_read_five_logs_and_name_the_rest() {
    let e = env().await;
    e.open_pr().await;
    let mut s = e.state();
    s["check_runs"] = json!(
        (0..7)
            .map(|i| json!({
                "name": format!("job{i}"), "status": "completed", "conclusion": "failure",
                "html_url": format!("https://github.com/o/r/actions/runs/5/job/{}", 20 + i),
            }))
            .collect::<Vec<_>>()
    );
    s["jobs"] = json!(
        (0..7)
            .map(|i| (
                format!("{}", 20 + i),
                json!({ "run_id": 5, "conclusion": "failure", "log": format!("log {i}\n") })
            ))
            .collect::<serde_json::Map<_, _>>()
    );
    e.set_state(s);
    let logs = e
        .ochre
        .ci_logs(&e.scope, &target(1), None, None)
        .await
        .unwrap();
    let checks = logs["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 7);
    assert_eq!(checks[4]["log"], "log 4");
    assert!(checks[5]["log"].is_null());
    assert_eq!(
        checks[5]["detail"],
        "Not read, to keep the reply short. Ask for this check by name."
    );
}

#[tokio::test]
async fn a_rerun_restarts_failures_and_reopens_a_watched_threads_checks() {
    let e = env().await;
    e.open_pr().await;
    // Checks still running when the watch starts, so it expects their result.
    let mut s = e.state();
    s["check_runs"] = json!([{ "name": "slow", "status": "in_progress", "conclusion": null }]);
    e.set_state(s);
    let t = ochre_engine::pr_watch::Target {
        host: "github.com".into(),
        repository: "o/r".into(),
        number: 1,
        url: "https://github.com/o/r/pull/1".into(),
    };
    e.ochre
        .watch_pull_request(&e.thread, &t, true, None)
        .await
        .unwrap();
    let pending_before = e.ochre.thread_pull_requests(&e.thread).unwrap()[0]
        .watch
        .as_ref()
        .unwrap()
        .checks_pending;
    assert!(pending_before.is_some());
    let mut s = e.state();
    for (k, v) in ci_state().as_object().unwrap() {
        s[k] = v.clone();
    }
    e.set_state(s);
    let result = e.ochre.ci_rerun(&e.scope, &target(1), None).await.unwrap();
    let checks = result["checks"].as_array().unwrap();
    assert!(checks.iter().all(|c| c["rerun"] == true), "{result}");
    assert_eq!(
        e.state()["reruns"],
        json!([{ "run": "5" }]),
        "both failed jobs of the run together"
    );
    let after = e.ochre.thread_pull_requests(&e.thread).unwrap()[0]
        .watch
        .as_ref()
        .unwrap()
        .checks_pending;
    assert_eq!(after, None, "the watch no longer trusts the old answer");
    let none = e
        .ochre
        .ci_rerun(&e.scope, &target(1), Some("lint"))
        .await
        .unwrap();
    assert_eq!(none["checks"][0]["rerun"], true);
}

#[tokio::test]
async fn a_scope_needs_a_thread_or_project() {
    let e = env().await;
    assert!(
        e.ochre
            .pr_scope(None, None)
            .unwrap_err()
            .contains("not running inside an Ochre thread")
    );
    assert!(e.ochre.thread_has_forge(&e.thread));
}

#[tokio::test]
async fn an_open_pr_into_another_base_is_left_alone() {
    let e = env().await;
    e.open_pr().await;
    let created = e
        .ochre
        .pr_create(
            &e.thread,
            &CreateArgs {
                title: "Backport".into(),
                base: Some("release".into()),
                draft: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(created["number"], 2, "{created}");
    assert_eq!(created["created"], true);
    let state = e.state();
    assert_eq!(state["pulls"][0]["draft"], false, "the PR into main stays");
    assert_eq!(state["pulls"][1]["base"]["ref"], "release");
}

#[tokio::test]
async fn a_merge_that_cannot_be_read_back_is_not_a_failed_merge() {
    let e = env().await;
    e.open_pr().await;
    let mut state = e.state();
    state["no_read_after_merge"] = json!(true);
    e.set_state(state);
    let merged = e
        .ochre
        .pr_merge(
            &e.scope,
            &target(1),
            &MergeArgs {
                expected_head_sha: "abc123".into(),
                method: None,
                auto: false,
                stack: false,
            },
        )
        .await
        .unwrap();
    assert!(e.state()["pulls"][0]["merged_at"].is_string());
    assert_eq!(merged["state"], Value::Null);
    let note = merged["note"].as_str().unwrap();
    assert!(note.contains("Do not merge again."), "{note}");
}

#[tokio::test]
async fn linking_a_linked_pull_request_again_reads_its_state() {
    let e = env().await;
    e.open_pr().await;
    e.edit(1, |p| {
        p["state"] = json!("closed");
        p["merged_at"] = json!("2026-12-10T00:00:00Z");
        p["title"] = json!("Renamed");
    });
    let to = e.ochre.resolve_pull_request(&e.thread, &target(1)).unwrap();
    e.ochre
        .link_pull_requests(&e.thread, std::slice::from_ref(&to))
        .await
        .unwrap();
    let links = e.ochre.thread_pull_requests(&e.thread).unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].state.as_deref(), Some("merged"));
    assert_eq!(links[0].title.as_deref(), Some("Renamed"));
}

/// A clone that fetches only `main` never gets a remote-tracking ref for the branch it pushed.
#[tokio::test]
async fn a_single_branch_clone_opens_its_pull_request() {
    use ochre_engine::source_control::{StackedAction, StackedRequest};
    let e = env().await;
    git(
        &e.repo,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/main:refs/remotes/origin/main",
        ],
    );
    let act = |action| {
        e.ochre.run_git_action(
            e.repo.clone(),
            None,
            action,
            StackedRequest::default(),
            |_| {},
        )
    };
    let done = act(StackedAction::CreatePr).await.expect("opened");
    assert_eq!(done.pr.map(|p| p.number), Some(1));

    let tracking = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "-q", "refs/remotes/origin/feat"])
        .current_dir(&e.repo)
        .output()
        .unwrap();
    assert!(!tracking.status.success(), "no tracking ref was made");
}

/// Another client switches the checkout while Git pushes.
#[tokio::test]
async fn a_checkout_that_moves_during_the_push_does_not_open_the_other_branchs_request() {
    use ochre_engine::source_control::{StackedAction, StackedRequest};
    let e = env().await;
    git(&e.repo, &["branch", "other"]);
    e.set_state(json!({ "pulls": [{
        "number": 7, "title": "Other work", "html_url": "https://github.com/o/r/pull/7",
        "state": "open", "draft": false, "merged_at": null,
        "head": { "ref": "other", "sha": "abc123" }, "base": { "ref": "main" },
    }] }));
    ochre_testdir::write_script(
        e.repo.join(".git/hooks/pre-push"),
        "#!/bin/sh\ngit switch --quiet other\n",
    )
    .unwrap();
    let err = e
        .ochre
        .run_git_action(
            e.repo.clone(),
            None,
            StackedAction::CreatePr,
            StackedRequest::default(),
            |_| {},
        )
        .await
        .map(|r| r.pr.map(|p| p.number))
        .unwrap_err();
    assert!(
        err.message.contains("feat is no longer checked out"),
        "{}",
        err.message
    );
}

/// Another client switches the checkout just before a step runs.
#[tokio::test]
async fn a_commit_or_push_stops_when_the_checkout_moved() {
    use ochre_engine::source_control::{ActionProgress, StackedAction, StackedRequest};
    let e = env().await;
    git(&e.repo, &["branch", "other"]);
    let rev = |name: &str| {
        let out = std::process::Command::new("git")
            .args(["rev-parse", name])
            .current_dir(&e.repo)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let before = (rev("feat"), rev("other"));
    std::fs::write(e.repo.join("more.txt"), "x\n").unwrap();
    for (action, step, outcome) in [
        (
            StackedAction::Commit,
            "Committing...",
            "Nothing was committed.",
        ),
        (StackedAction::Push, "Pushing...", "Nothing was pushed."),
    ] {
        git(&e.repo, &["switch", "-q", "feat"]);
        let repo = e.repo.clone();
        let err = e
            .ochre
            .run_git_action(
                e.repo.clone(),
                None,
                action,
                StackedRequest::default(),
                move |p| {
                    if matches!(&p, ActionProgress::Phase { label, .. } if label == step) {
                        git(&repo, &["switch", "-q", "other"]);
                    }
                },
            )
            .await
            .map(|r| r.title)
            .unwrap_err();
        assert!(err.message.contains(outcome), "{}", err.message);
    }
    assert_eq!((rev("feat"), rev("other")), before);
    let sent = std::process::Command::new("git")
        .args(["ls-remote", "origin"])
        .current_dir(&e.repo)
        .output()
        .unwrap();
    assert!(sent.stdout.is_empty(), "nothing reached the remote");
}

impl Env {
    /// Adds the remote `name` at `github.com/<repo>`, served by a local bare repository.
    fn add_remote(&mut self, name: &str, repo: &str) -> PathBuf {
        let bare = ochre_testdir::tempdir().unwrap();
        git(bare.path(), &["init", "-q", "--bare"]);
        let url = format!("https://github.com/{repo}.git");
        let at = bare.path().to_string_lossy().replace('\\', "/");
        git(
            &self.repo,
            &["config", &format!("url.{at}.insteadOf"), &url],
        );
        git(&self.repo, &["remote", "add", name, &url]);
        let path = bare.path().to_path_buf();
        self._dirs.push(bare);
        path
    }
}

fn has_branch(dir: &Path, branch: &str) -> bool {
    std::process::Command::new("git")
        .args(["rev-parse", "--verify", "-q"])
        .arg(format!("refs/heads/{branch}"))
        .current_dir(dir)
        .output()
        .unwrap()
        .status
        .success()
}

/// The usual fork workflow: branches go to the fork, requests to the repository it came from
/// (T3 #24047, #35055).
#[tokio::test]
async fn a_branch_pushed_to_a_fork_opens_its_request_upstream() {
    use ochre_engine::source_control::{StackedAction, StackedRequest};
    let mut e = env().await;
    let fork = e.add_remote("fork", "me/r");
    git(&e.repo, &["config", "remote.pushDefault", "fork"]);
    let done = e
        .ochre
        .run_git_action(
            e.repo.clone(),
            None,
            StackedAction::CreatePr,
            StackedRequest::default(),
            |_| {},
        )
        .await
        .expect("opened");
    assert!(has_branch(&fork, "feat"), "pushed to the fork");
    assert_eq!(done.pr.unwrap().url, "https://github.com/o/r/pull/1");
    let pr = e.state()["pulls"][0].clone();
    assert_eq!(pr["head"]["label"], "me:feat");
    // The tools find the same one.
    let again = e
        .ochre
        .pr_create(&e.thread, &CreateArgs::default())
        .await
        .unwrap();
    assert_eq!(again["created"], false, "{again}");
}

/// With the fork as `origin`, `upstream` is where requests go, as `gh` does, unless
/// `gh repo set-default` says otherwise.
#[tokio::test]
async fn a_request_from_a_fork_goes_to_the_remote_named_upstream() {
    let mut e = env().await;
    e.add_remote("upstream", "team/r");
    let created = e.open_pr().await;
    assert_eq!(created["url"], "https://github.com/team/r/pull/1");
    assert_eq!(e.state()["pulls"][0]["head"]["label"], "o:feat");
    git(&e.repo, &["config", "remote.origin.gh-resolved", "base"]);
    e.set_state(json!({ "pulls": [] }));
    let created = e.open_pr().await;
    assert_eq!(created["url"], "https://github.com/o/r/pull/1");
}

/// A branch named after its remote one is on the host under the remote's name.
#[tokio::test]
async fn a_request_names_the_branch_as_the_host_has_it() {
    let e = env().await;
    git(&e.repo, &["push", "-q", "origin", "feat:fix"]);
    git(&e.repo, &["fetch", "-q", "origin"]);
    git(
        &e.repo,
        &[
            "checkout",
            "-q",
            "-b",
            "origin/fix",
            "--track",
            "refs/remotes/origin/fix",
        ],
    );
    e.open_pr().await;
    assert_eq!(e.state()["pulls"][0]["head"]["ref"], "fix");
}

/// Publishing to a new repository pushes there and not to the one the project already has.
#[tokio::test]
async fn publishing_pushes_to_the_remote_it_made() {
    let e = env().await;
    let name = format!("ochre-publish-{}", std::process::id());
    let (_, pushed) = e
        .ochre
        .vcs_publish(
            e.repo.clone(),
            ochre_engine::forge::ForgeKind::GitHub,
            "tester".into(),
            name.clone(),
            true,
            "mine".into(),
            false,
        )
        .await
        .unwrap();
    assert_eq!(pushed.as_deref(), Some("feat"));
    let made = std::env::temp_dir().join(format!("{name}.git"));
    let there = has_branch(&made, "feat");
    let _ = std::fs::remove_dir_all(&made);
    assert!(there, "the new repository has the branch");
    let old = std::process::Command::new("git")
        .args(["ls-remote", "origin"])
        .current_dir(&e.repo)
        .output()
        .unwrap();
    assert!(old.stdout.is_empty(), "nothing went to the old one");
}

/// Writing the message takes a while; a branch picked meanwhile is not what the new one starts
/// from (T3 #47617).
#[tokio::test]
async fn a_new_branch_is_not_cut_from_a_checkout_that_moved() {
    use ochre_engine::source_control::{ActionProgress, StackedAction, StackedRequest};
    let e = env().await;
    git(&e.repo, &["branch", "other", "main"]);
    std::fs::write(e.repo.join("more.txt"), "x\n").unwrap();
    let repo = e.repo.clone();
    let err = e
        .ochre
        .run_git_action(
            e.repo.clone(),
            None,
            StackedAction::Commit,
            StackedRequest {
                feature_branch: true,
                ..Default::default()
            },
            move |p| {
                if matches!(&p, ActionProgress::Phase { label, .. } if label.starts_with("Generating")) {
                    git(&repo, &["switch", "-q", "other"]);
                }
            },
        )
        .await
        .map(|r| r.created_branch)
        .unwrap_err();
    assert!(
        err.message.contains("feat is no longer checked out"),
        "{}",
        err.message
    );
    let branch = std::process::Command::new("git")
        .args(["branch", "--show-current"])
        .current_dir(&e.repo)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&branch.stdout).trim(), "other");
}

/// Auto pull keeps the default branch current; a branch cut from it is the thread's own.
#[tokio::test]
async fn auto_pull_leaves_other_branches_alone() {
    let e = env().await;
    let rev = |name: &str| {
        let out = std::process::Command::new("git")
            .args(["rev-parse", name])
            .current_dir(&e.repo)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    // `main` on the remote is a commit ahead of `next`, which was cut from it.
    git(&e.repo, &["push", "-q", "origin", "feat:main"]);
    git(&e.repo, &["fetch", "-q", "origin"]);
    git(&e.repo, &["checkout", "-q", "-b", "next", "main"]);
    git(&e.repo, &["branch", "-q", "--set-upstream-to=origin/main"]);
    let mut settings = e.ochre.settings();
    settings.auto_pull = true;
    e.ochre.update_settings(settings).unwrap();
    let before = rev("next");
    let status = e.ochre.vcs_status(e.repo.clone(), true).await;
    assert_eq!((status.behind, rev("next")), (1, before));
    git(&e.repo, &["checkout", "-q", "main"]);
    git(&e.repo, &["branch", "-q", "--set-upstream-to=origin/main"]);
    let status = e.ochre.vcs_status(e.repo.clone(), true).await;
    assert_eq!((status.behind, rev("main")), (0, rev("origin/main")));
}

/// A question about `main` can stay open while the checkout moves (T3 #47392).
#[tokio::test]
async fn an_action_only_touches_the_branch_that_was_shown() {
    use ochre_engine::source_control::{StackedAction, StackedRequest};
    let e = env().await;
    let request = StackedRequest {
        expected_branch: Some("main".into()),
        ..Default::default()
    };
    let err = e
        .ochre
        .run_git_action(e.repo.clone(), None, StackedAction::Push, request, |_| {})
        .await
        .map(|r| r.title)
        .unwrap_err();
    assert!(
        err.message.contains("main is no longer checked out"),
        "{}",
        err.message
    );
}
