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
    _dirs: Vec<tempfile::TempDir>,
}

/// A checkout whose `origin` is `github.com/o/r`, served by a local bare repository that also
/// holds `refs/pull/1/head`.
async fn env(pulls: Value) -> Env {
    let home = tempfile::tempdir().unwrap();
    let repo_dir = tempfile::tempdir().unwrap();
    let bare_dir = tempfile::tempdir().unwrap();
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
