//! The GitHub operations behind the pull request tools, against `ochre-fake-gh`.
#![expect(clippy::unwrap_used, reason = "tests")]

use std::path::PathBuf;

use ochre_engine::github::{Gh, PrState};
use ochre_engine::github_pr::{CheckRef, LineComment, MergeRequest};
use serde_json::{Value, json};

struct Fake {
    gh: Gh,
    dir: ochre_testdir::TempDir,
}

impl Fake {
    fn new(state: Value) -> Self {
        let dir = ochre_testdir::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let fake = Self {
            gh: Gh {
                binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-gh"))),
                cwd: dir.path().to_path_buf(),
            },
            dir,
        };
        fake.set(state);
        fake
    }
    fn path(&self) -> PathBuf {
        self.dir.path().join(".git/ochre-fake-gh.json")
    }
    fn set(&self, state: Value) {
        std::fs::write(self.path(), state.to_string()).unwrap();
    }
    fn state(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.path()).unwrap()).unwrap()
    }
    fn pr(&self, n: u64) -> Value {
        self.state()["pulls"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["number"] == n)
            .cloned()
            .unwrap()
    }
}

fn pr(number: u64, title: &str) -> Value {
    json!({
        "number": number, "title": title, "body": "Body",
        "html_url": format!("https://github.com/o/r/pull/{number}"),
        "base": { "ref": "main" }, "head": { "ref": format!("f{number}"), "sha": format!("{number:0>7}aaaa") },
        "state": "open", "merged_at": null, "draft": false, "user": { "login": "tester" },
        "updated_at": format!("2026-12-0{number}T00:00:00Z"),
    })
}

fn merge(method: &str, auto: bool, expected: &str) -> MergeRequest {
    MergeRequest {
        method: method.into(),
        auto,
        expected_head_sha: expected.into(),
        remove_agent_credits: false,
        stack: None,
    }
}

#[test]
fn a_view_summarizes_state_checks_and_mergeability() {
    let mut p = pr(3, "Add x");
    p["mergeable_state"] = json!("dirty");
    p["behind_by"] = json!(4);
    p["auto_merge"] = json!({ "merge_method": "squash" });
    p["draft"] = json!(true);
    let f = Fake::new(json!({
        "pulls": [p],
        "check_runs": [
            { "name": "build", "status": "completed", "conclusion": "success", "html_url": "https://github.com/o/r/actions/runs/1/job/10" },
            { "name": "lint", "status": "completed", "conclusion": "failure", "html_url": "https://github.com/o/r/actions/runs/1/job/11" },
            { "name": "e2e", "status": "in_progress", "conclusion": null },
        ],
    }));
    let v = f.gh.pr_view("github.com", "o/r", 3).unwrap();
    assert_eq!(
        (v.title.as_str(), v.state, v.is_draft),
        ("Add x", PrState::Open, true)
    );
    assert_eq!(v.author.as_deref(), Some("tester"));
    assert_eq!(v.mergeability, "conflicting");
    assert_eq!(v.behind_by, Some(4));
    assert_eq!(v.auto_merge_enabled, Some(true));
    assert_eq!(v.head_sha.as_deref(), Some("0000003aaaa"));
    let summary = ochre_engine::github_pr::checks_summary(&v.checks, v.checks_incomplete);
    assert_eq!(
        summary,
        json!({ "passed": 1, "pending": 1, "failed": ["lint"] })
    );
}

#[test]
fn the_listing_filters_pages_and_reads_decisions() {
    let mut merged = pr(1, "Old fix");
    merged["state"] = json!("closed");
    merged["merged_at"] = json!("2026-12-01T00:00:00Z");
    let mut other = pr(2, "Add parser");
    other["user"] = json!({ "login": "someone" });
    other["requested_reviewers"] = json!([{ "login": "tester" }]);
    other["review_decision"] = json!("CHANGES_REQUESTED");
    other["rollup"] = json!("FAILURE");
    let mut closed = pr(4, "Dropped");
    closed["state"] = json!("closed");
    let f = Fake::new(json!({ "pulls": [merged, other, pr(3, "Add cache"), closed] }));
    let list = |state: &str, who: &str, query: Option<&str>, limit, after: Option<&str>| {
        f.gh.search_pull_requests("github.com", "o/r", state, who, query, limit, after)
            .unwrap()
    };
    let open = list("open", "all", None, 30, None);
    assert_eq!(
        open.rows.iter().map(|r| r.number).collect::<Vec<_>>(),
        [3, 2],
        "recently updated first"
    );
    let row = &open.rows[1];
    assert_eq!(row.review_decision, Some("changes-requested"));
    assert_eq!(row.checks_state, Some("failing"));
    assert_eq!(row.author.as_deref(), Some("someone"));
    assert_eq!(list("merged", "all", None, 30, None).rows[0].number, 1);
    assert_eq!(list("closed", "all", None, 30, None).rows[0].number, 4);
    assert_eq!(list("all", "all", None, 30, None).rows.len(), 4);
    assert_eq!(
        list("open", "authored", None, 30, None)
            .rows
            .iter()
            .map(|r| r.number)
            .collect::<Vec<_>>(),
        [3]
    );
    assert_eq!(list("open", "reviewing", None, 30, None).rows[0].number, 2);
    assert_eq!(
        list("open", "all", Some("parser"), 30, None).rows[0].number,
        2
    );
    let first = list("all", "all", None, 2, None);
    assert_eq!(first.rows.len(), 2);
    let second = list("all", "all", None, 2, first.next_cursor.as_deref());
    assert_eq!(second.rows.len(), 2);
    assert!(second.next_cursor.is_none());
}

fn thread(id: &str, path: &str, resolved: bool, comments: usize) -> Value {
    json!({
        "id": id, "path": path, "line": 7, "isResolved": resolved, "isOutdated": false,
        "comments": (0..comments).map(|i| json!({
            "author": { "login": "reviewer" }, "body": format!("remark {i}"),
            "createdAt": "2026-12-01T00:00:00Z"
        })).collect::<Vec<_>>(),
    })
}

#[test]
fn review_threads_page_their_comments_and_resolve() {
    let mut p = pr(5, "Threads");
    p["review_threads"] = json!([
        thread("T1", "a.rs", false, 12),
        thread("T2", "b.rs", true, 1),
    ]);
    let mut other = pr(6, "Other");
    other["review_threads"] = json!([thread("T9", "z.rs", false, 1)]);
    let f = Fake::new(json!({ "pulls": [p, other] }));
    let (threads, truncated) = f.gh.review_threads("github.com", "o/r", 5).unwrap();
    assert!(!truncated);
    assert_eq!(threads.len(), 2);
    assert_eq!(threads[0].comments.len(), 10);
    let cursor = threads[0].next_comments_cursor.clone().unwrap();
    let (rest, next) = f.gh.thread_comments("github.com", "T1", &cursor).unwrap();
    assert_eq!(rest.len(), 2);
    assert!(next.is_none());
    assert!(threads[1].is_resolved && threads[1].next_comments_cursor.is_none());

    f.gh.reply_to_thread("github.com", "o/r", 5, "T1", "Fixed.")
        .unwrap();
    let t = f.pr(5)["review_threads"][0].clone();
    assert_eq!(
        t["comments"].as_array().unwrap().last().unwrap()["body"],
        "Fixed."
    );
    f.gh.set_thread_resolved("github.com", "o/r", 5, "T1", true)
        .unwrap();
    assert_eq!(f.pr(5)["review_threads"][0]["isResolved"], true);
    f.gh.set_thread_resolved("github.com", "o/r", 5, "T1", false)
        .unwrap();
    assert_eq!(f.pr(5)["review_threads"][0]["isResolved"], false);
    // A thread of another pull request is refused.
    let err =
        f.gh.reply_to_thread("github.com", "o/r", 5, "T9", "x")
            .unwrap_err();
    assert!(err.contains("did not belong"), "{err}");
    let err =
        f.gh.set_thread_resolved("github.com", "o/r", 5, "T9", true)
            .unwrap_err();
    assert!(err.contains("did not belong"), "{err}");
    assert!(
        f.gh.reply_to_thread("github.com", "o/r", 5, "T1", "  ")
            .unwrap_err()
            .contains("empty")
    );
}

#[test]
fn the_diff_comes_whole_or_by_pages_of_files() {
    let mut p = pr(2, "Diff");
    p["diff"] = json!("diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n");
    p["files"] =
        json!((0..130).map(|i| json!({
        "filename": format!("f{i}.rs"), "status": "modified", "patch": "@@ -1 +1 @@\n-a\n+b"
    })).collect::<Vec<_>>());
    let f = Fake::new(json!({ "pulls": [p] }));
    let whole = f.gh.pr_diff("github.com", "o/r", 2, None).unwrap();
    assert!(whole.patch.starts_with("diff --git a/x b/x"));
    assert!(whole.next_cursor.is_none() && !whole.truncated);

    let mut state = f.state();
    state["diff_too_large"] = json!(true);
    f.set(state);
    let first = f.gh.pr_diff("github.com", "o/r", 2, None).unwrap();
    assert!(
        first
            .patch
            .contains("diff --git a/f0.rs b/f0.rs\n--- a/f0.rs\n+++ b/f0.rs\n@@ -1 +1 @@")
    );
    assert_eq!(first.next_cursor.as_deref(), Some("2"));
    let second = f.gh.pr_diff("github.com", "o/r", 2, Some("2")).unwrap();
    assert!(second.patch.contains("f129.rs") && !second.patch.contains("f0.rs"));
    assert!(second.next_cursor.is_none());
    assert!(f.gh.pr_diff("github.com", "o/r", 2, Some("abc")).is_err());
}

#[test]
fn edits_labels_reviewers_drafts_and_comments_reach_github() {
    let mut p = pr(1, "Old");
    p["labels"] = json!([{ "name": "bug" }]);
    let f = Fake::new(json!({ "pulls": [p], "known_users": ["alice"], "teams": ["team-a"] }));
    let (h, r) = ("github.com", "o/r");
    f.gh.edit_pull_request(h, r, 1, Some("New title"), Some("New body"))
        .unwrap();
    assert_eq!(
        (f.pr(1)["title"].clone(), f.pr(1)["body"].clone()),
        (json!("New title"), json!("New body"))
    );
    f.gh.edit_pull_request(h, r, 1, None, Some("Only body"))
        .unwrap();
    assert_eq!(f.pr(1)["title"], "New title");

    f.gh.set_labels(h, r, 1, &["ci".into(), "bug".into()], true)
        .unwrap();
    f.gh.set_labels(h, r, 1, &["bug".into()], false).unwrap();
    let names: Vec<_> = f.pr(1)["labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["ci"]);

    f.gh.request_reviewers(h, r, 1, &["alice".into(), "o/team-a".into()])
        .unwrap();
    let asked = f.pr(1)["requested_reviewers"].clone();
    assert_eq!(asked, json!([{ "login": "alice" }, { "team": "team-a" }]));
    let err =
        f.gh.request_reviewers(h, r, 1, &["mallory".into()])
            .unwrap_err();
    assert_eq!(
        err,
        "No reviewer named mallory can be requested on this PR."
    );

    f.gh.set_ready(h, r, 1, false).unwrap();
    assert_eq!(f.pr(1)["draft"], true);
    f.gh.set_ready(h, r, 1, true).unwrap();
    assert_eq!(f.pr(1)["draft"], false);
    f.gh.set_open(h, r, 1, false).unwrap();
    assert_eq!(f.pr(1)["state"], "closed");
    f.gh.set_open(h, r, 1, true).unwrap();
    assert_eq!(f.pr(1)["state"], "open");

    f.gh.comment(h, r, 1, "Thanks!").unwrap();
    assert_eq!(f.pr(1)["comments"][0]["body"], "Thanks!");
    assert!(f.gh.comment(h, r, 1, " ").is_err());
}

#[test]
fn a_review_is_pinned_to_the_head_and_places_line_comments() {
    let f = Fake::new(json!({ "pulls": [pr(1, "Review")] }));
    let (h, r) = ("github.com", "o/r");
    let head = f.pr(1)["head"]["sha"].as_str().unwrap().to_owned();
    let comments = [
        LineComment {
            path: "a.rs".into(),
            line: 9,
            start_line: Some(7),
            side: "RIGHT",
            old_path: None,
            other_line: None,
            body: "Range".into(),
        },
        LineComment {
            path: "a.rs".into(),
            line: 3,
            start_line: Some(3),
            side: "LEFT",
            old_path: None,
            other_line: None,
            body: "One line".into(),
        },
    ];
    f.gh.submit_review(
        h,
        r,
        1,
        "request-changes",
        "Please fix",
        &comments,
        Some(&head[..7]),
    )
    .unwrap();
    let sent = f.state()["submitted_reviews"][0]["review"].clone();
    assert_eq!(sent["event"], "REQUEST_CHANGES");
    assert_eq!(
        sent["commit_id"],
        head.as_str(),
        "the full head, not the prefix given"
    );
    assert_eq!(
        sent["comments"][0],
        json!({ "path": "a.rs", "line": 9, "side": "RIGHT", "start_line": 7, "start_side": "RIGHT", "body": "Range" })
    );
    assert_eq!(
        sent["comments"][1],
        json!({ "path": "a.rs", "line": 3, "side": "LEFT", "body": "One line" })
    );

    f.gh.submit_review(h, r, 1, "approve", "", &[], Some(&head))
        .unwrap();
    assert_eq!(
        f.state()["submitted_reviews"][1]["review"]["event"],
        "APPROVE"
    );
    let err =
        f.gh.submit_review(h, r, 1, "approve", "", &[], Some("deadbeef"))
            .unwrap_err();
    assert_eq!(
        err,
        format!("The head is now {head}, not deadbeef. Review the new commits first.")
    );
    let err =
        f.gh.submit_review(h, r, 1, "comment", " ", &[], None)
            .unwrap_err();
    assert_eq!(err, "A review needs a summary or at least one comment.");
    assert_eq!(
        f.state()["submitted_reviews"].as_array().unwrap().len(),
        2,
        "refusals send nothing"
    );
}

#[test]
fn a_merge_is_pinned_and_arms_auto_merge_only_when_blocked() {
    let mut blocked = pr(2, "Blocked");
    blocked["merge_state_status"] = json!("BLOCKED");
    let f = Fake::new(json!({ "pulls": [pr(1, "Ready"), blocked] }));
    let (h, r) = ("github.com", "o/r");
    let head1 = f.pr(1)["head"]["sha"].as_str().unwrap().to_owned();
    let head2 = f.pr(2)["head"]["sha"].as_str().unwrap().to_owned();

    let err =
        f.gh.merge_pull_request(h, r, 1, &merge("squash", false, "deadbeef"))
            .unwrap_err();
    assert!(
        err.starts_with(&format!("The head is now {head1}, not deadbeef.")),
        "{err}"
    );
    assert!(f.state()["merges"].is_null());

    // Auto-merge on a PR that can merge now merges it, like `gh pr merge --auto`.
    f.gh.merge_pull_request(h, r, 1, &merge("squash", true, &head1))
        .unwrap();
    assert_eq!(f.state()["merges"][0]["input"]["mergeMethod"], "SQUASH");
    assert_eq!(
        f.state()["merges"][0]["input"]["expectedHeadOid"],
        head1.as_str()
    );
    assert!(f.pr(1)["merged_at"].is_string());

    f.gh.merge_pull_request(h, r, 2, &merge("rebase", true, &head2))
        .unwrap();
    assert_eq!(
        f.state()["auto_merges"][0]["input"]["mergeMethod"],
        "REBASE"
    );
    assert_eq!(f.pr(2)["state"], "open");

    let err =
        f.gh.merge_pull_request(h, r, 2, &merge("fast-forward", false, &head2))
            .unwrap_err();
    assert_eq!(
        err,
        "This host cannot merge with the fast-forward strategy."
    );
}

#[test]
fn a_merge_queue_and_repository_rules_decide_how_it_goes() {
    let f = Fake::new(json!({
        "pulls": [pr(1, "Queued"), pr(2, "Squash banned")],
        "merge_queue": true,
        "repo": { "allow_squash_merge": false, "allow_auto_merge": false },
    }));
    let (h, r) = ("github.com", "o/r");
    let head1 = f.pr(1)["head"]["sha"].as_str().unwrap().to_owned();
    let head2 = f.pr(2)["head"]["sha"].as_str().unwrap().to_owned();
    f.gh.merge_pull_request(h, r, 1, &merge("merge", false, &head1))
        .unwrap();
    assert_eq!(
        f.state()["auto_merges"][0]["number"],
        1,
        "a queue always arms auto-merge"
    );
    let err =
        f.gh.merge_pull_request(h, r, 2, &merge("squash", false, &head2))
            .unwrap_err();
    assert!(err.contains("does not allow squash merges"), "{err}");
    let err =
        f.gh.merge_pull_request(h, r, 2, &merge("merge", true, &head2))
            .unwrap_err();
    assert!(err.contains("Auto-merge needs write access"), "{err}");
}

fn stack_of(layers: &[(u64, &str)]) -> Value {
    json!([{
        "number": 40, "base": "main",
        "pull_requests": layers.iter().map(|(n, sha)| json!({
            "number": n, "title": format!("L{n}"), "draft": false, "state": "open",
            "head": { "ref": format!("f{n}"), "sha": sha }, "merged_at": null
        })).collect::<Vec<_>>(),
    }])
}

#[test]
fn a_stack_merges_every_open_layer_below_at_once() {
    let (mut one, mut two) = (pr(1, "Bottom"), pr(2, "Top"));
    one["head"]["sha"] = json!("1111111a");
    two["head"]["sha"] = json!("2222222b");
    let f = Fake::new(json!({
        "pulls": [one, two],
        "stacks": stack_of(&[(1, "1111111a"), (2, "2222222b")]),
    }));
    let (h, r) = ("github.com", "o/r");
    let stack = f.gh.stack_of(h, r, 2).unwrap().unwrap();
    assert_eq!((stack.number, stack.layers.len()), (40, 2));
    let mut req = merge("squash", false, "2222222b");
    req.stack = Some((40, vec![(1, "1111111a".into()), (2, "2222222b".into())]));
    f.gh.merge_pull_request(h, r, 2, &req).unwrap();
    assert_eq!(f.state()["merges"][0]["async"]["merge_method"], "squash");
    assert_eq!(f.state()["merges"][0]["async"]["sha"], "2222222b");
    assert!(f.pr(1)["merged_at"].is_string() && f.pr(2)["merged_at"].is_string());

    // A layer pinned to an older head means the stack changed.
    let f = Fake::new(json!({
        "pulls": [pr(1, "Bottom"), pr(2, "Top")],
        "stacks": stack_of(&[(1, "9999999c"), (2, "2222222b")]),
    }));
    let mut req = merge("merge", false, f.pr(2)["head"]["sha"].as_str().unwrap());
    req.stack = Some((40, vec![(1, "1111111a".into()), (2, "2222222b".into())]));
    let err = f.gh.merge_pull_request(h, r, 2, &req).unwrap_err();
    assert_eq!(err, "The stack changed. Refresh it before trying again.");
}

#[test]
fn a_stack_arms_auto_merge_for_every_layer() {
    let mut two = pr(2, "Top");
    two["head"]["sha"] = json!("2222222b");
    two["merge_state_status"] = json!("BLOCKED");
    let f = Fake::new(json!({
        "pulls": [pr(1, "Bottom"), two],
        "stacks": stack_of(&[(1, "0000001aaaa"), (2, "2222222b")]),
    }));
    let mut req = merge("merge", true, "2222222b");
    req.stack = Some((40, vec![(1, "0000001aaaa".into()), (2, "2222222b".into())]));
    f.gh.merge_pull_request("github.com", "o/r", 2, &req)
        .unwrap();
    let armed = f.state()["auto_merges"][0]["input"].clone();
    assert_eq!(armed["includeStack"], true);
    assert_eq!(armed["expectedHeadOid"], "2222222b");
}

fn jobs_state() -> Value {
    json!({
        "pulls": [pr(1, "CI")],
        "check_runs": [
            { "name": "build", "status": "completed", "conclusion": "failure", "html_url": "https://github.com/o/r/actions/runs/5/job/10" },
            { "name": "test", "status": "completed", "conclusion": "failure", "html_url": "https://github.com/o/r/actions/runs/5/job/11" },
            { "name": "lint", "status": "completed", "conclusion": "success", "html_url": "https://github.com/o/r/actions/runs/6/job/12" },
            { "name": "external", "status": "completed", "conclusion": "failure", "html_url": "https://ci.example.com/b/1" },
        ],
        "jobs": {
            "10": { "run_id": 5, "conclusion": "failure", "log": "l1\nl2\nl3\n\u{1b}[31ml4\u{1b}[0m\n" },
            "11": { "run_id": 5, "conclusion": "failure", "log_missing": true,
                    "output": { "title": "Job failed", "summary": "Out of minutes" },
                    "annotations": [{ "annotation_level": "failure", "message": "Billing block" }] },
            "12": { "run_id": 6, "conclusion": "success", "log": "ok\n" },
        },
    })
}

fn failing(gh: &Gh) -> Vec<CheckRef> {
    gh.pr_view("github.com", "o/r", 1)
        .unwrap()
        .checks
        .into_iter()
        .filter(|c| c.status == ochre_engine::github::CheckStatus::Failure)
        .map(|c| CheckRef {
            name: c.name,
            url: c.url,
        })
        .collect()
}

#[test]
fn check_logs_end_with_the_last_lines_and_say_why_one_is_missing() {
    let f = Fake::new(jobs_state());
    let logs =
        f.gh.check_logs("github.com", "o/r", &failing(&f.gh), 2)
            .unwrap();
    assert_eq!(logs.len(), 3);
    assert_eq!(logs[0].log.as_deref(), Some("l3\n\u{1b}[31ml4\u{1b}[0m"));
    assert!(logs[0].truncated && logs[0].detail.is_none());
    assert!(logs[1].log.is_none());
    assert_eq!(
        logs[1].detail.as_deref(),
        Some(
            "GitHub returned no log for this job; it concluded failure.\nJob failed\nOut of minutes\nfailure: Billing block"
        )
    );
    assert_eq!(
        logs[2].detail.as_deref(),
        Some("This check is not a GitHub Actions job, so GitHub holds no log for it.")
    );
}

#[test]
fn reruns_group_a_runs_failed_jobs_else_go_one_job_at_a_time() {
    let f = Fake::new(jobs_state());
    // Both failed jobs of run 5 are exactly the selection: one request for the run.
    let selection = &failing(&f.gh)[..2];
    let result = f.gh.rerun_checks("github.com", "o/r", selection);
    assert!(
        result.iter().all(|c| c.rerun && c.detail.is_none()),
        "{result:?}"
    );
    assert_eq!(f.state()["reruns"], json!([{ "run": "5" }]));

    // A passing job in the selection means the run's failed jobs are not the selection.
    let mut state = f.state();
    state["reruns"] = json!([]);
    f.set(state);
    let lint = CheckRef {
        name: "lint".into(),
        url: Some("https://github.com/o/r/actions/runs/6/job/12".into()),
    };
    let other = CheckRef {
        name: "external".into(),
        url: Some("https://ci.example.com/b/1".into()),
    };
    let result = f.gh.rerun_checks("github.com", "o/r", &[lint, other]);
    assert!(result[0].rerun);
    assert!(!result[1].rerun);
    assert_eq!(
        result[1].detail.as_deref(),
        Some("This check is not a GitHub Actions job, so GitHub cannot re-run it.")
    );
    assert_eq!(f.state()["reruns"], json!([{ "job": "12" }]));

    // Two jobs of one run that are not all its failures: only the first is re-run.
    let mut state = f.state();
    state["reruns"] = json!([]);
    state["jobs"]["12"]["run_id"] = json!(5);
    f.set(state);
    let two = [
        CheckRef {
            name: "build".into(),
            url: Some("https://github.com/o/r/actions/runs/5/job/10".into()),
        },
        CheckRef {
            name: "lint".into(),
            url: Some("https://github.com/o/r/actions/runs/5/job/12".into()),
        },
    ];
    let result = f.gh.rerun_checks("github.com", "o/r", &two);
    assert!(result[0].rerun && !result[1].rerun);
    assert_eq!(
        result[1].detail.as_deref(),
        Some(
            "GitHub re-runs one job of a run at a time. Re-run this one after the other finishes."
        )
    );
}

#[test]
fn opening_a_pull_request_can_start_it_as_a_draft() {
    let f = Fake::new(json!({ "pulls": [] }));
    let pr =
        f.gh.open_pull_request("github.com", "o/r", "main", "feat", "T", "B", true)
            .unwrap();
    assert!(pr.is_draft && pr.number == 1 && pr.head_ref == "feat");
}

#[test]
fn a_conversation_says_when_the_comment_reader_stopped_at_its_cap() {
    let comment = |i: u64| {
        json!({
            "id": i, "user": { "login": "a" }, "body": "x",
            "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-01T00:00:00Z",
        })
    };
    let mut p = pr(3, "Add x");
    p["comments"] = json!((1..=120).map(comment).collect::<Vec<_>>());
    let f = Fake::new(json!({ "pulls": [p.clone()] }));
    let (all, capped) = f.gh.conversation_capped("github.com", "o/r", 3).unwrap();
    assert_eq!((all.len(), capped), (120, false));
    p["comments"] = json!((1..=520).map(comment).collect::<Vec<_>>());
    f.set(json!({ "pulls": [p] }));
    let (all, capped) = f.gh.conversation_capped("github.com", "o/r", 3).unwrap();
    assert_eq!((all.len(), capped), (500, true));
}

#[test]
fn actions_the_viewer_may_not_take_are_refused_before_the_host_is_asked() {
    let mut p = pr(3, "Add x");
    p["user"] = json!({ "login": "someone-else" });
    let f = Fake::new(json!({
        "pulls": [p],
        "repo": { "permissions": { "pull": true, "push": false } },
    }));
    let e =
        f.gh.set_labels("github.com", "o/r", 3, &["bug".into()], true);
    assert_eq!(
        e.unwrap_err(),
        "You need triage access on this repository to change its labels."
    );
    let e = f.gh.set_open("github.com", "o/r", 3, false).unwrap_err();
    assert!(e.contains("to close it."), "{e}");
    let e =
        f.gh.request_reviewers("github.com", "o/r", 3, &["grace".into()])
            .unwrap_err();
    assert_eq!(
        e,
        "You need write access on this repository to ask for a review."
    );
    let e =
        f.gh.merge_pull_request(
            "github.com",
            "o/r",
            3,
            &merge("merge", false, "0000003aaaa"),
        )
        .unwrap_err();
    assert_eq!(e, "You need write access on this repository to merge.");
    assert_eq!(f.pr(3)["state"], "open");
    // The pull request's own author may close it without write access.
    let mut mine = pr(4, "Mine");
    mine["user"] = json!({ "login": "tester" });
    f.set(json!({
        "pulls": [mine],
        "repo": { "permissions": { "pull": true, "push": false } },
    }));
    f.gh.set_open("github.com", "o/r", 4, false).unwrap();
    assert_eq!(f.pr(4)["state"], "closed");
}

#[test]
fn reviewers_are_matched_to_the_hosts_logins_and_teams() {
    let f = Fake::new(json!({
        "pulls": [pr(3, "Add x")],
        "known_users": ["ada", "Grace"],
        "teams": ["core"],
    }));
    assert_eq!(
        f.gh.reviewer_candidates("github.com", "o/r").unwrap(),
        ["ada", "Grace", "o/core"]
    );
    f.gh.request_reviewers("github.com", "o/r", 3, &["grace".into(), "O/Core".into()])
        .unwrap();
    assert_eq!(
        f.pr(3)["requested_reviewers"],
        json!([{ "login": "Grace" }, { "team": "core" }])
    );
    let e =
        f.gh.request_reviewers("github.com", "o/r", 3, &["nobody".into()])
            .unwrap_err();
    assert_eq!(e, "No reviewer named nobody can be requested on this PR.");
}

#[test]
fn checks_are_kept_per_workflow_and_name_with_the_newest_run_winning() {
    let run = |suite: u64, name: &str, status: &str, conclusion: Value, at: &str| {
        json!({
            "name": name, "status": status, "conclusion": conclusion, "completed_at": at,
            "check_suite": { "id": suite },
        })
    };
    let f = Fake::new(json!({
        "pulls": [pr(3, "Add x")],
        "approval_runs": [
            { "id": 1, "check_suite_id": 10, "name": "CI" },
            { "id": 2, "check_suite_id": 20, "name": "Lint" },
        ],
        "check_runs": [
            run(10, "build", "completed", json!("failure"), "2026-12-01T00:00:00Z"),
            run(10, "build", "completed", json!("success"), "2026-12-01T01:00:00Z"),
            run(20, "build", "in_progress", Value::Null, "2026-12-01T00:30:00Z"),
            run(10, "test", "completed", json!("success"), "2026-12-01T01:00:00Z"),
        ],
        "statuses": [{ "context": "deploy", "state": "success", "description": "Deployed " }],
    }));
    let view = f.gh.pr_view("github.com", "o/r", 3).unwrap();
    let names: Vec<_> = view
        .checks
        .iter()
        .map(|c| (c.name.as_str(), c.description.as_deref()))
        .collect();
    assert_eq!(
        names,
        [
            ("CI / build", None),
            ("Lint / build", None),
            ("test", None),
            ("deploy", Some("Deployed")),
        ]
    );
    assert_eq!(
        view.checks[0].status,
        ochre_engine::github::CheckStatus::Success
    );
}

#[test]
fn comments_on_one_line_are_sent_as_one() {
    let f = Fake::new(json!({ "pulls": [pr(1, "Review")] }));
    let at = |line, start_line, body: &str| LineComment {
        path: "a.rs".into(),
        line,
        start_line,
        side: "RIGHT",
        old_path: None,
        other_line: None,
        body: body.into(),
    };
    f.gh.submit_review(
        "github.com",
        "o/r",
        1,
        "comment",
        "",
        &[
            at(9, None, "One"),
            at(9, Some(9), "Two"),
            at(9, Some(7), "Range"),
        ],
        None,
    )
    .unwrap();
    let sent = f.state()["submitted_reviews"][0]["review"]["comments"].clone();
    assert_eq!(
        sent,
        json!([
            { "path": "a.rs", "line": 9, "side": "RIGHT", "body": "One\n\nTwo" },
            { "path": "a.rs", "line": 9, "side": "RIGHT", "start_line": 7, "start_side": "RIGHT", "body": "Range" },
        ])
    );
}
