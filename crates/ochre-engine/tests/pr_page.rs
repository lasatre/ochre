//! The pull request page's operations on the facade against the fake `gh`.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_engine::pr_page::{Involvement, ListState, parse_query};
use ochre_engine::pr_page_ops::{
    CheckoutMode, PageAction, PageListInput, PageRef, local_branch_name,
};
use ochre_engine::{Config, Ochre};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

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
    project: ochre_core::ProjectId,
    repo: PathBuf,
    bare: PathBuf,
    _dirs: Vec<ochre_testdir::TempDir>,
}

/// A checkout whose `origin` is `github.com/o/r`, served by a local bare repository that also
/// holds `refs/pull/1/head`.
async fn env(pulls: Value) -> Env {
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
    git(&repo, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(repo.join("feature.txt"), "x\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "feature"]);
    git(&repo, &["push", "-q", "origin", "feature:refs/pull/1/head"]);
    git(&repo, &["checkout", "-q", "main"]);
    git(&repo, &["branch", "-q", "-D", "feature"]);
    std::fs::write(
        repo.join(".git/ochre-fake-gh.json"),
        json!({ "pulls": pulls }).to_string(),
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
    let project = ochre
        .create_project("", repo.to_str().unwrap())
        .await
        .unwrap();
    Env {
        ochre,
        project,
        repo,
        bare: bare_dir.path().to_path_buf(),
        _dirs: vec![home, repo_dir, bare_dir],
    }
}

impl Env {
    fn state(&self) -> Value {
        serde_json::from_str(
            &std::fs::read_to_string(self.repo.join(".git/ochre-fake-gh.json")).unwrap(),
        )
        .unwrap()
    }
    fn page_ref(&self, number: u64) -> PageRef {
        PageRef {
            project_id: self.project.clone(),
            host: "github.com".into(),
            repository: "o/r".into(),
            number,
        }
    }
}

fn pull(number: u64, title: &str) -> Value {
    json!({
        "number": number,
        "title": title,
        "body": "Body of it.",
        "html_url": format!("https://github.com/o/r/pull/{number}"),
        "base": { "ref": "main" },
        "head": { "ref": "feature", "sha": "abc1234def5678", "repo": { "full_name": "o/r" } },
        "state": "open",
        "merged_at": null,
        "draft": false,
        "user": { "login": "ada" },
        "created_at": "2026-12-01T00:00:00Z",
        "updated_at": format!("2026-12-0{number}T00:00:00Z"),
    })
}

#[tokio::test]
async fn the_list_reads_rows_with_their_project_labels_and_review_state() {
    let mut a = pull(1, "Add feature");
    a["labels"] = json!([{ "name": "bug", "color": "d73a4a" }]);
    a["review_decision"] = json!("APPROVED");
    a["rollup"] = json!("SUCCESS");
    a["requested_reviewers"] = json!([{ "login": "tester" }]);
    let mut b = pull(2, "Fix crash");
    b["draft"] = json!(true);
    b["user"] = json!({ "login": "tester" });
    let e = env(json!([a, b])).await;
    let list = e
        .ochre
        .pr_page_list(PageListInput::default())
        .await
        .unwrap();
    assert!(list.errors.is_empty(), "{:?}", list.errors);
    assert_eq!(list.viewers["github.com"], "tester");
    let numbers: Vec<u64> = list.entries.iter().map(|e| e.number).collect();
    assert_eq!(numbers, vec![2, 1], "newest update first");
    let first = list.entries.iter().find(|e| e.number == 1).unwrap();
    assert!(!first.project_title.is_empty());
    assert_eq!(first.project_id, e.project.to_string());
    assert!(first.viewer_review_requested);
    assert_eq!(first.labels[0].name, "bug");
    assert_eq!(first.review_decision.map(|d| d.key()), Some("approved"));

    // Typed qualifiers narrow on the host.
    let q = parse_query("label:bug");
    let bugs = e
        .ochre
        .pr_page_list(PageListInput {
            filters: q.filters,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(bugs.entries.len(), 1);
    // Involvement and state.
    let mine = e
        .ochre
        .pr_page_list(PageListInput {
            involvement: Involvement::Authored,
            state: ListState::All,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(mine.entries.len(), 1);
    assert_eq!(mine.entries[0].number, 2);
}

#[tokio::test]
async fn detail_activity_diff_and_viewed_marks_are_read() {
    let mut a = pull(1, "Add feature");
    a["requested_reviewers"] = json!([{ "login": "grace" }]);
    a["comments"] = json!([{
        "id": 1, "user": { "login": "grace" }, "body": "Looks fine.",
        "created_at": "2026-12-02T00:00:00Z", "updated_at": "2026-12-02T00:00:00Z",
    }]);
    a["viewed_files"] = json!({ "src/lib.rs": "VIEWED" });
    let e = env(json!([a])).await;
    let r = e.page_ref(1);
    let detail = e.ochre.pr_page_detail(&r).await.unwrap();
    assert_eq!(detail.title, "Add feature");
    assert_eq!(detail.reviewers[0].login, "grace");
    assert!(detail.permissions.write);
    assert_eq!(detail.viewer.as_deref(), Some("tester"));
    let activity = e.ochre.pr_page_activity(&r).await.unwrap();
    assert_eq!(activity.comments.len(), 1);
    assert_eq!(activity.commits[0].headline, "Add the thing");
    let diff = e.ochre.pr_page_diff(&r).await.unwrap();
    assert!(diff.patch.contains("+fn c() {}") && !diff.more);
    let viewed = e.ochre.pr_page_files_viewed(&r).await.unwrap();
    assert_eq!(viewed["src/lib.rs"], "VIEWED");
    e.ochre
        .pr_page_set_viewed(&r, "src/lib.rs", false)
        .await
        .unwrap();
    let viewed = e.ochre.pr_page_files_viewed(&r).await.unwrap();
    assert_eq!(viewed["src/lib.rs"], "UNVIEWED");
}

#[tokio::test]
async fn artifacts_come_five_to_a_page_for_the_head_commit() {
    let mut a = pull(1, "Add feature");
    let head = a["head"]["sha"].as_str().unwrap_or_default().to_owned();
    let row = |n: u64, kind: &str, body: &str, sha: &str| {
        json!({
            "number": n, "name": format!("report-{n}"), "type": kind, "body": body,
            "commit_oid": sha, "updated_at": "2026-12-02T00:00:00Z",
            "updated_by_actor": { "login": "bot" },
        })
    };
    let mut list: Vec<Value> = (1..=5).map(|n| row(n, "generic", "# ok", &head)).collect();
    list.push(row(6, "embedded_html", "<b>hi</b>", &head));
    list.push(row(7, "generic", "old", "0000000"));
    list.push(row(8, "generic", &"x".repeat(70_000), &head));
    a["artifacts"] = json!(list);
    let e = env(json!([a])).await;
    let ask = |page, html| ochre_wire::github_page::ArtifactsParams {
        target: e.page_ref(1),
        page,
        head_sha: (!head.is_empty()).then(|| head.clone()),
        html,
    };
    let first = e.ochre.pr_page_artifacts(ask(1, None)).await.unwrap();
    assert_eq!((first.items.len(), first.has_next_page), (5, true));
    assert_eq!(first.items[0].markdown.as_deref(), Some("# ok"));
    let second = e.ochre.pr_page_artifacts(ask(2, None)).await.unwrap();
    let numbers: Vec<u64> = second.items.iter().map(|a| a.number).collect();
    assert_eq!((numbers, second.has_next_page), (vec![6, 8], false));
    assert!(second.html.is_none() && second.items[0].markdown.is_none());
    assert!(second.items[1].markdown.is_none(), "too long to show");
    let version = second.items[0].html_updated_at.clone().unwrap();
    let html = |at: String| e.ochre.pr_page_artifacts(ask(2, Some((6, at))));
    assert_eq!(
        html(version).await.unwrap().html.as_deref(),
        Some("<b>hi</b>")
    );
    assert_eq!(html("2027".into()).await.unwrap().html, None, "it changed");
}

#[tokio::test]
async fn a_viewer_without_write_access_is_told_the_approval_does_not_count() {
    let mut mine = pull(2, "My change");
    mine["user"] = json!({ "login": "tester" });
    let e = env(json!([pull(1, "Add feature"), mine])).await;
    let advisory = async |n| {
        let detail = e.ochre.pr_page_detail(&e.page_ref(n)).await.unwrap();
        detail.permissions.approval_advisory
    };
    assert!(!advisory(1).await, "a writer's approval counts");
    let mut state = e.state();
    state["repo"] = json!({ "permissions": { "push": false, "pull": true } });
    std::fs::write(e.repo.join(".git/ochre-fake-gh.json"), state.to_string()).unwrap();
    assert!(advisory(1).await);
    assert!(!advisory(2).await, "nobody approves their own");
}

#[tokio::test]
async fn actions_approve_workflows_update_the_branch_and_delete_it() {
    let mut a = pull(1, "Add feature");
    a["behind_by"] = json!(3);
    let e = env(json!([a])).await;
    let mut state = e.state();
    state["approval_runs"] = json!([{ "id": 77 }]);
    std::fs::write(e.repo.join(".git/ochre-fake-gh.json"), state.to_string()).unwrap();
    let r = e.page_ref(1);
    let detail = e.ochre.pr_page_detail(&r).await.unwrap();
    assert_eq!(detail.workflow_approvals_required, 1);
    assert_eq!(detail.behind_by, Some(3));
    let head = detail.head_sha.clone().unwrap();
    e.ochre
        .pr_page_act(
            &r,
            PageAction::ApproveWorkflows {
                expected_head: head.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(e.state()["approvals"][0]["run"], 77);
    let moved = e
        .ochre
        .pr_page_act(
            &r,
            PageAction::UpdateBranch {
                rebase: true,
                expected_head: "ffffffffff".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(moved.contains("The head is now"), "{moved}");
    e.ochre
        .pr_page_act(
            &r,
            PageAction::UpdateBranch {
                rebase: true,
                expected_head: head,
            },
        )
        .await
        .unwrap();
    assert_eq!(e.state()["branch_updates"][0]["method"], "REBASE");
    e.ochre.pr_page_act(&r, PageAction::Draft).await.unwrap();
    assert_eq!(e.state()["pulls"][0]["draft"], true);
    e.ochre.pr_page_act(&r, PageAction::Close).await.unwrap();
    assert_eq!(e.state()["pulls"][0]["state"], "closed");
    e.ochre
        .pr_page_act(&r, PageAction::DeleteBranch)
        .await
        .unwrap();
    assert_eq!(e.state()["deleted_branches"][0], "feature");
    e.ochre.pr_page_act(&r, PageAction::Revert).await.unwrap();
    assert_eq!(e.state()["reverts"][0], 1);
}

#[tokio::test]
async fn review_comment_and_merge_go_through_the_tool_operations() {
    let e = env(json!([pull(1, "Add feature")])).await;
    let r = e.page_ref(1);
    let head = e.ochre.pr_page_detail(&r).await.unwrap().head_sha.unwrap();
    e.ochre.pr_page_comment(&r, "Thanks!", None).await.unwrap();
    assert_eq!(e.state()["pulls"][0]["comments"][0]["body"], "Thanks!");
    e.ochre
        .pr_page_review(&r, "approve", "", vec![], Some(head.clone()))
        .await
        .unwrap();
    assert_eq!(
        e.state()["submitted_reviews"][0]["review"]["event"],
        "APPROVE"
    );
    e.ochre
        .pr_page_merge(&r, &head, "squash", false, false)
        .await
        .unwrap();
    assert_eq!(e.state()["merges"][0]["input"]["mergeMethod"], "SQUASH");
}

#[tokio::test]
async fn checkout_switches_this_repository_or_makes_a_worktree() {
    let e = env(json!([pull(1, "Add feature")])).await;
    let r = e.page_ref(1);
    let made = e
        .ochre
        .pr_page_checkout(&r, CheckoutMode::Worktree)
        .await
        .unwrap();
    assert_eq!(made.branch, "feature");
    let folder = PathBuf::from(made.worktree.clone().unwrap());
    assert!(folder.join("feature.txt").exists());
    // A second checkout reuses the worktree.
    let again = e
        .ochre
        .pr_page_checkout(&r, CheckoutMode::Worktree)
        .await
        .unwrap();
    let slashes = |w: Option<String>| w.map(|w| w.replace('\\', "/"));
    assert_eq!(slashes(again.worktree), slashes(made.worktree));
    // Local mode refuses uncommitted tracked changes with T3's words.
    std::fs::write(e.repo.join("readme.txt"), "changed\n").unwrap();
    let refused = e
        .ochre
        .pr_page_checkout(&r, CheckoutMode::Local)
        .await
        .unwrap_err();
    assert!(refused.contains("uncommitted changes"), "{refused}");
    git(&e.repo, &["checkout", "--", "readme.txt"]);
    // The branch is held by the worktree, so this repository cannot switch to it: git says so.
    assert!(
        e.ochre
            .pr_page_checkout(&r, CheckoutMode::Local)
            .await
            .is_err()
    );
    assert_eq!(local_branch_name("fix", false, 7), "pr-7-fix");
    assert_eq!(local_branch_name("fix", true, 7), "fix");
}

/// T3 #47947: with the fork gone its name is unknown, and its `main` is not this repository's.
#[tokio::test]
async fn a_deleted_forks_main_is_checked_out_beside_the_local_main() {
    let mut fork = pull(1, "From a fork");
    fork["head"] = json!({ "ref": "main", "sha": "abc1234def5678", "repo": null });
    let e = env(json!([fork])).await;
    let main = head_of(&e.repo, "main");
    let made = e
        .ochre
        .pr_page_checkout(&e.page_ref(1), CheckoutMode::Local)
        .await
        .unwrap();
    assert_eq!(made.branch, "pr-1-main");
    assert_eq!(head_of(&e.repo, "main"), main, "local main must not move");
    assert_ne!(head_of(&e.repo, "HEAD"), main);
}

fn head_of(dir: &Path, rev: &str) -> String {
    let out = std::process::Command::new("git")
        .args(["rev-parse", rev])
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// Two stacked layers, `one` (#1) and `two` (#2), on a `main` that has moved on since.
async fn stacked() -> (Env, String, String) {
    let e = env(json!([pull(1, "One"), pull(2, "Two")])).await;
    let r = &e.repo;
    git(r, &["checkout", "-q", "-b", "one"]);
    std::fs::write(r.join("one.txt"), "1\n").unwrap();
    git(r, &["add", "."]);
    git(r, &["commit", "-qm", "one"]);
    git(r, &["checkout", "-q", "-b", "two"]);
    std::fs::write(r.join("two.txt"), "2\n").unwrap();
    git(r, &["add", "."]);
    git(r, &["commit", "-qm", "two"]);
    git(r, &["push", "-q", "origin", "main", "one", "two"]);
    git(r, &["checkout", "-q", "main"]);
    std::fs::write(r.join("main.txt"), "m\n").unwrap();
    git(r, &["add", "."]);
    git(r, &["commit", "-qm", "main moves"]);
    git(r, &["push", "-q", "origin", "main"]);
    let (one, two) = (head_of(r, "one"), head_of(r, "two"));
    let mut state = e.state();
    state["pulls"][0]["head"] = json!({ "ref": "one", "sha": one });
    state["pulls"][1]["head"] = json!({ "ref": "two", "sha": two });
    state["stacks"] = json!([{ "number": 40, "base": "main", "pull_requests": [
        { "number": 1, "state": "open", "merged_at": null, "draft": false, "head": { "ref": "one", "sha": one } },
        { "number": 2, "state": "open", "merged_at": null, "draft": false, "head": { "ref": "two", "sha": two } },
    ]}]);
    std::fs::write(e.repo.join(".git/ochre-fake-gh.json"), state.to_string()).unwrap();
    (e, one, two)
}

#[tokio::test]
async fn rebasing_a_stack_replays_every_layer_and_pushes_it() {
    let (e, one, two) = stacked().await;
    let done = e
        .ochre
        .pr_page_rebase_stack(&e.page_ref(2), 40, vec![(1, one.clone()), (2, two.clone())])
        .await
        .unwrap();
    assert_eq!(done, 2);
    let main = head_of(&e.bare, "main");
    assert_eq!(head_of(&e.bare, "one~1"), main);
    assert_eq!(head_of(&e.bare, "two~1"), head_of(&e.bare, "one"));
    assert_ne!(head_of(&e.bare, "one"), one);
}

#[tokio::test]
async fn a_stack_that_changed_or_cannot_be_written_is_refused() {
    let (e, one, two) = stacked().await;
    let changed = "The stack changed. Refresh it before trying again.";
    // A head the reader was not shown, a wrong stack, and a layer that is not the top.
    let wrong_head = e
        .ochre
        .pr_page_rebase_stack(
            &e.page_ref(2),
            40,
            vec![(1, "dead".into()), (2, two.clone())],
        )
        .await;
    assert_eq!(wrong_head.unwrap_err(), changed);
    let pins = vec![(1, one.clone()), (2, two.clone())];
    let wrong_stack = e
        .ochre
        .pr_page_rebase_stack(&e.page_ref(2), 41, pins.clone())
        .await;
    assert_eq!(wrong_stack.unwrap_err(), changed);
    let middle = e
        .ochre
        .pr_page_rebase_stack(&e.page_ref(1), 40, pins.clone())
        .await;
    assert_eq!(middle.unwrap_err(), changed);
    // No write access and no maintainer edits.
    let mut state = e.state();
    state["viewer_permission"] = json!("READ");
    state["pulls"][0]["maintainer_can_modify"] = json!(false);
    std::fs::write(e.repo.join(".git/ochre-fake-gh.json"), state.to_string()).unwrap();
    let denied = e.ochre.pr_page_rebase_stack(&e.page_ref(2), 40, pins).await;
    assert!(
        denied
            .unwrap_err()
            .starts_with("You cannot update every branch")
    );
    assert_eq!(head_of(&e.bare, "one"), one, "nothing was pushed");
}

#[tokio::test]
async fn titles_bodies_labels_reviewers_and_maintainer_edits_change_the_pull_request() {
    let mut a = pull(1, "Add feature");
    a["labels"] = json!([{ "name": "bug", "color": "d73a4a" }]);
    a["requested_reviewers"] = json!([{ "login": "ada" }]);
    let e = env(json!([a])).await;
    let r = e.page_ref(1);
    e.ochre
        .pr_page_edit(&r, Some("New title".into()), Some("New body".into()))
        .await
        .unwrap();
    e.ochre
        .pr_page_set_labels(&r, vec!["enhancement".into()], vec!["bug".into()])
        .await
        .unwrap();
    e.ochre
        .pr_page_set_reviewers(&r, vec!["grace".into()], vec!["ada".into()])
        .await
        .unwrap();
    e.ochre
        .pr_page_set_maintainer_edits(&r, true)
        .await
        .unwrap();
    let state = e.state();
    let p = &state["pulls"][0];
    assert_eq!(
        (p["title"].clone(), p["body"].clone()),
        (json!("New title"), json!("New body"))
    );
    assert_eq!(p["labels"], json!([{ "name": "enhancement" }]));
    assert_eq!(p["requested_reviewers"], json!([{ "login": "grace" }]));
    assert_eq!(p["maintainer_can_modify"], true);
    let labels = e.ochre.pr_page_repo_labels(&r).await.unwrap();
    assert_eq!(labels[0].0, "bug");
    let people = e.ochre.pr_page_reviewer_candidates(&r).await.unwrap();
    assert!(people.contains(&"grace".to_owned()));
}

#[tokio::test]
async fn a_diff_past_ten_pages_continues_from_its_cursor() {
    let mut a = pull(1, "Huge");
    a["files"] = json!(
        (0..1005)
            .map(|i| json!({
                "filename": format!("f{i}.txt"), "status": "added", "additions": 1, "deletions": 0,
                "patch": "@@ -0,0 +1 @@\n+x",
            }))
            .collect::<Vec<_>>()
    );
    let e = env(json!([a])).await;
    let mut state = e.state();
    state["diff_too_large"] = json!(true);
    std::fs::write(e.repo.join(".git/ochre-fake-gh.json"), state.to_string()).unwrap();
    let r = e.page_ref(1);
    let first = e.ochre.pr_page_diff(&r).await.unwrap();
    assert!(first.more);
    assert_eq!(first.patch.matches("diff --git").count(), 1000);
    let rest = e
        .ochre
        .pr_page_diff_from(&r, first.next_cursor.clone())
        .await
        .unwrap();
    assert!(!rest.more);
    assert_eq!(rest.patch.matches("diff --git").count(), 5);
}

#[tokio::test]
async fn the_author_picker_searches_the_host() {
    let e = env(json!([pull(1, "A")])).await;
    let found = e
        .ochre
        .pr_page_author_search("github.com", None, "gra")
        .await
        .unwrap();
    assert_eq!(found, ["grace"]);
}

#[tokio::test]
async fn reactions_are_read_added_and_withdrawn() {
    let e = env(json!([pull(1, "A")])).await;
    let r = e.page_ref(1);
    let none = e.ochre.pr_page_reactions(&r, vec![None]).await.unwrap();
    assert!(none[0].1.is_empty());
    e.ochre
        .pr_page_react(&r, None, "heart", true)
        .await
        .unwrap();
    e.ochre
        .pr_page_react(&r, Some("comment:7".into()), "+1", true)
        .await
        .unwrap();
    let read = e
        .ochre
        .pr_page_reactions(&r, vec![None, Some("comment:7".into())])
        .await
        .unwrap();
    assert_eq!(
        (read[0].1[0].content.as_str(), read[0].1[0].count),
        ("heart", 1)
    );
    assert!(read[0].1[0].mine.is_some());
    assert_eq!(read[1].1[0].content, "+1");
    e.ochre
        .pr_page_react(&r, None, "heart", false)
        .await
        .unwrap();
    let after = e.ochre.pr_page_reactions(&r, vec![None]).await.unwrap();
    assert!(after[0].1.is_empty());
    assert!(
        e.ochre
            .pr_page_react(&r, Some("thread:3".into()), "eyes", true)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_review_takes_reactions_through_graphql() {
    let e = env(json!([pull(1, "A")])).await;
    let r = e.page_ref(1);
    let review = || Some("review:3".to_owned());
    e.ochre
        .pr_page_react(&r, review(), "eyes", true)
        .await
        .unwrap();
    let read = e.ochre.pr_page_reactions(&r, vec![review()]).await.unwrap();
    assert_eq!(
        (read[0].1[0].content.as_str(), read[0].1[0].count),
        ("eyes", 1)
    );
    assert!(read[0].1[0].mine.is_some());
    e.ochre
        .pr_page_react(&r, review(), "eyes", false)
        .await
        .unwrap();
    let after = e.ochre.pr_page_reactions(&r, vec![review()]).await.unwrap();
    assert!(after[0].1.is_empty());
}

/// A pull request of the repository a fork came from is not the fork's of the same number.
#[tokio::test]
async fn a_checkout_fetches_from_the_pull_requests_own_repository() {
    let e = env(json!([pull(1, "Add feature")])).await;
    let r = &e.repo;
    let upstream = ochre_testdir::tempdir().unwrap();
    git(upstream.path(), &["init", "-q", "--bare"]);
    let bare = upstream.path().to_string_lossy().replace('\\', "/");
    let url = "https://github.com/team/r.git";
    git(r, &["config", &format!("url.{bare}.insteadOf"), url]);
    git(r, &["remote", "add", "team", url]);
    git(r, &["checkout", "-q", "-b", "theirs"]);
    std::fs::write(r.join("theirs.txt"), "t\n").unwrap();
    git(r, &["add", "."]);
    git(r, &["commit", "-qm", "theirs"]);
    git(r, &["push", "-q", "team", "theirs:refs/pull/1/head"]);
    git(r, &["checkout", "-q", "main"]);
    let of = |repository: &str| PageRef {
        repository: repository.into(),
        ..e.page_ref(1)
    };
    let made = e
        .ochre
        .pr_page_checkout(&of("team/r"), CheckoutMode::Worktree)
        .await
        .unwrap();
    let folder = PathBuf::from(made.worktree.unwrap());
    assert!(folder.join("theirs.txt").exists());
    // A repository no remote names cannot be fetched from another.
    let err = e
        .ochre
        .pr_page_checkout(&of("else/r"), CheckoutMode::Worktree)
        .await
        .unwrap_err();
    assert!(err.contains("else/r"), "{err}");
}

/// Opening a pull request again shows what was pushed to it since, unless there is work in its
/// worktree.
#[tokio::test]
async fn a_reused_worktree_follows_the_pull_request() {
    let e = env(json!([pull(1, "Add feature")])).await;
    let r = &e.repo;
    // The name is taken by a branch of the project's own.
    git(r, &["branch", "feature"]);
    let open = || async {
        let made = e
            .ochre
            .pr_page_checkout(&e.page_ref(1), CheckoutMode::Worktree)
            .await
            .unwrap();
        assert_eq!(made.branch, "pr-1-feature");
        PathBuf::from(made.worktree.unwrap())
    };
    let folder = open().await;
    let push = |name: &str| {
        git(
            &e.bare,
            &["update-ref", "refs/heads/work", "refs/pull/1/head"],
        );
        git(r, &["fetch", "-q", "origin", "+work:work"]);
        git(r, &["checkout", "-q", "work"]);
        std::fs::write(r.join(name), "x\n").unwrap();
        git(r, &["add", "."]);
        git(r, &["commit", "-qm", name]);
        git(r, &["push", "-q", "origin", "work:refs/pull/1/head"]);
        git(r, &["checkout", "-q", "main"]);
    };
    push("second.txt");
    assert_eq!(open().await, folder);
    assert!(folder.join("second.txt").exists());
    std::fs::write(folder.join("readme.txt"), "mine\n").unwrap();
    push("third.txt");
    open().await;
    assert!(!folder.join("third.txt").exists());
    assert_eq!(
        std::fs::read_to_string(folder.join("readme.txt")).unwrap(),
        "mine\n"
    );
}

/// The project's own folder is no worktree to start a thread in.
#[tokio::test]
async fn a_pull_request_checked_out_here_has_no_worktree_to_open() {
    let e = env(json!([pull(1, "Add feature")])).await;
    git(&e.repo, &["checkout", "-q", "-b", "feature"]);
    let err = e
        .ochre
        .pr_page_checkout(&e.page_ref(1), CheckoutMode::Worktree)
        .await
        .unwrap_err();
    assert!(err.contains("already checked out"), "{err}");
}
