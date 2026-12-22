//! Forgejo through both of its transports, over a route table: `gt api` (the fake `gt`) and
//! `fj`'s stored token over HTTP (a loopback server). One set of routes answers both.
#![expect(clippy::unwrap_used, reason = "tests")]

use std::path::PathBuf;

use ochre_engine::forge::fakes::MockServer;
use ochre_engine::forge::forgejo::{Api, ForgejoHost};
use ochre_engine::forge::generic::Generic;
use ochre_engine::forge::{Forge, ForgeErrorReason};
use ochre_engine::github::{CheckStatus, PrState};
use ochre_engine::github_pr::{MergeRequest, checks_summary};
use serde_json::{Value, json};

const P: &str = "/api/v1/repos/o/r";

fn user(login: &str) -> Value {
    json!({ "login": login, "full_name": login.to_uppercase() })
}

fn routes() -> Value {
    json!([
        { "path": "/api/v1/user", "body": user("tester") },
        { "path": P, "body": {
            "full_name": "o/r", "default_branch": "main", "permissions": { "push": true, "admin": false },
            "allow_merge_commits": true, "allow_squash_merge": true, "allow_rebase": false,
            "default_delete_branch_after_merge": false } },
        { "path": format!("{P}/pulls/7"), "body": {
            "number": 7, "title": "Add x", "body": "Body", "html_url": "https://codeberg.org/o/r/pulls/7",
            "user": user("tester"), "state": "open", "merged": false, "mergeable": true,
            "head": { "ref": "f1", "sha": "0000001aaaa", "repo": { "full_name": "o/r" } },
            "base": { "ref": "main", "sha": "b1", "repo": { "full_name": "o/r" } }, "merge_base": "b1",
            "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-02T00:00:00Z",
            "closed_at": null, "merged_at": null, "additions": 3, "deletions": 1, "changed_files": 1,
            "comments": 1, "labels": [{ "id": 4, "name": "bug", "color": "d73a4a" }],
            "requested_reviewers": [user("alice")] } },
        { "path": format!("{P}/pulls?state=open&sort=recentupdate&limit=30&page=1"), "body": [{
            "number": 7, "title": "Add x", "body": "Body", "html_url": "https://codeberg.org/o/r/pulls/7",
            "user": user("tester"), "state": "open", "merged": false,
            "head": { "ref": "f1", "sha": "0000001aaaa", "repo": null },
            "base": { "ref": "main", "sha": "b1", "repo": null },
            "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-02T00:00:00Z",
            "closed_at": null, "merged_at": null, "labels": [] }] },
        { "path": format!("{P}/pulls?state=open&sort=recentupdate&limit=10&page=1"), "body": [{
            "number": 7, "title": "Add x", "body": "Body", "html_url": "https://codeberg.org/o/r/pulls/7",
            "user": user("tester"), "state": "open", "merged": false,
            "head": { "ref": "f1", "sha": "0000001aaaa", "repo": null },
            "base": { "ref": "main", "sha": "b1", "repo": null },
            "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-02T00:00:00Z",
            "closed_at": null, "merged_at": null, "labels": [] }] },
        { "path": format!("{P}/statuses/0000001aaaa*"), "body": [
            { "id": 2, "context": "ci/build", "status": "success", "description": "ok", "target_url": null, "updated_at": "2026-12-02T00:00:02Z" },
            { "id": 3, "context": "ci/lint", "status": "failure", "description": "bad", "target_url": null, "updated_at": "2026-12-02T00:00:03Z" }] },
        { "path": format!("{P}/branches/main"), "body": { "enable_status_check": true, "status_check_contexts": ["ci/*"] } },
        { "path": format!("{P}/issues/7/timeline*"), "body": [{ "type": "comment" }, { "type": "pull_scheduled_merge" }] },
        { "path": format!("{P}/issues/7/comments"), "body": [
            { "id": 11, "body": "looks fine", "user": user("alice"), "created_at": "2026-12-02T01:00:00Z", "updated_at": "2026-12-02T01:00:00Z" }] },
        { "path": format!("{P}/pulls/7/reviews*"), "body": [
            { "id": 21, "body": "", "user": user("alice"), "state": "APPROVED", "submitted_at": "2026-12-02T02:00:00Z", "comments_count": 0 }] },
        { "path": format!("{P}/pulls/7/commits*"), "body": [
            { "sha": "0000001aaaa", "author": user("tester"), "commit": { "message": "Add x\n\nmore", "committer": { "date": "2026-12-01T00:00:00Z" } }, "parents": [] }] },
        { "path": format!("{P}/pulls/7.diff"), "text": "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1,3 @@\n-old\n+new\n+newer\n+newest\n" },
        { "method": "POST", "path": format!("{P}/pulls/7/merge"), "status": 200 },
        { "method": "POST", "path": format!("{P}/issues/7/comments"), "status": 201, "body": {} },
        { "method": "PATCH", "path": format!("{P}/pulls/7"), "body": {} },
        { "method": "POST", "path": format!("{P}/pulls"), "status": 201, "body": {
            "number": 8, "title": "WIP: New", "html_url": "https://codeberg.org/o/r/pulls/8", "state": "open", "merged": false,
            "head": { "ref": "feat", "sha": "abc", "repo": null }, "base": { "ref": "main", "sha": "b", "repo": null },
            "created_at": "2026-12-03T00:00:00Z", "updated_at": "2026-12-03T00:00:00Z", "closed_at": null, "merged_at": null, "labels": [] } },
        { "path": format!("{P}/pulls/404"), "status": 404, "body": { "message": "not found" } },
    ])
}

struct Gt {
    forge: Generic<ForgejoHost>,
    dir: ochre_testdir::TempDir,
}

impl Gt {
    fn new(routes: Value) -> Self {
        let dir = ochre_testdir::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let g = Self {
            forge: Generic(ForgejoHost::new(
                Api {
                    gt: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-gt"))),
                    cwd: dir.path().to_path_buf(),
                    ..Default::default()
                },
                dir.path().to_path_buf(),
            )),
            dir,
        };
        std::fs::write(
            g.dir.path().join(".git/ochre-fake-gt.json"),
            json!({
                "accounts": [{ "host": "https://codeberg.org", "user": "tester", "active": true }],
                "routes": routes,
            })
            .to_string(),
        )
        .unwrap();
        g
    }

    fn log(&self) -> Vec<Value> {
        let t = std::fs::read_to_string(self.dir.path().join(".git/ochre-fake-gt.json")).unwrap();
        serde_json::from_str::<Value>(&t).unwrap()["log"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }
}

#[test]
fn a_view_through_gt_has_state_head_and_required_checks() {
    let g = Gt::new(routes());
    let v = g.forge.pr_view("codeberg.org", "o/r", 7).unwrap();
    assert_eq!(
        (v.title.as_str(), v.state, v.is_draft),
        ("Add x", PrState::Open, false)
    );
    assert_eq!(v.author.as_deref(), Some("tester"));
    assert_eq!(v.head_sha.as_deref(), Some("0000001aaaa"));
    assert_eq!(v.mergeability, "mergeable");
    assert_eq!(
        v.auto_merge_enabled,
        Some(true),
        "the timeline's last event schedules a merge"
    );
    assert_eq!(
        checks_summary(&v.checks, v.checks_incomplete),
        json!({ "passed": 1, "pending": 0, "failed": ["ci/lint"] })
    );
    assert!(
        v.checks.iter().all(|c| c.required),
        "branch protection requires ci/*"
    );
    assert_eq!(
        v.checks[0].status,
        CheckStatus::Failure,
        "failures sort first"
    );
    // Every call named the server and the account.
    assert!(
        g.log()
            .iter()
            .all(|l| l["host"] == "https://codeberg.org" && l["user"] == "tester")
    );
}

#[test]
fn lists_finds_and_details() {
    let g = Gt::new(routes());
    let rows = g
        .forge
        .search_pull_requests("codeberg.org", "o/r", "open", "all", None, 30, None)
        .unwrap()
        .rows;
    assert_eq!(rows.iter().map(|r| r.number).collect::<Vec<_>>(), [7]);
    let found = g
        .forge
        .pull_requests("codeberg.org", "o/r", "o:f1", true)
        .unwrap();
    assert_eq!(found[0].number, 7);
    assert!(
        g.forge
            .pull_requests("codeberg.org", "o/r", "o:nope", true)
            .unwrap()
            .is_empty()
    );
    let d = g.forge.page_detail("codeberg.org", "o/r", 7).unwrap();
    assert!(d.merge_methods.merge && d.merge_methods.squash && !d.merge_methods.rebase);
    assert!(d.permissions.write && d.permissions.author);
    assert_eq!(d.reviewers[0].login, "alice");
    assert_eq!(d.commit_count, 1);
    let a = g.forge.page_activity("codeberg.org", "o/r", 7).unwrap();
    assert_eq!(a.comments.len(), 2, "an issue comment and a review");
    assert_eq!(a.verdicts, [("alice".to_owned(), "approved".to_owned())]);
    assert_eq!(a.commits[0].headline, "Add x");
    assert_eq!(d.head_repository.as_deref(), Some("o/r"));
    let detail = g.forge.pr_detail("codeberg.org", "o/r", 7).unwrap();
    assert_eq!(
        (detail.additions, detail.deletions, detail.changed_files),
        (3, 1, 1)
    );
}

#[test]
fn a_deleted_fork_is_not_read_as_the_base_repository() {
    let mut routes = routes();
    routes[2]["body"]["head"]["repo"] = Value::Null;
    let d = Gt::new(routes)
        .forge
        .page_detail("codeberg.org", "o/r", 7)
        .unwrap();
    assert_eq!(d.head_repository, None);
}

#[test]
fn writes_name_their_routes_and_the_merge_is_pinned() {
    let g = Gt::new(routes());
    g.forge
        .merge_pull_request(
            "codeberg.org",
            "o/r",
            7,
            &MergeRequest {
                method: "squash".into(),
                auto: true,
                expected_head_sha: "0000001aaaa".into(),
                remove_agent_credits: false,
                stack: None,
            },
        )
        .unwrap();
    g.forge.comment("codeberg.org", "o/r", 7, "hi").unwrap();
    g.forge.set_open("codeberg.org", "o/r", 7, false).unwrap();
    let log = g.log();
    let merge = log
        .iter()
        .find(|l| l["target"].as_str().unwrap().ends_with("/merge"))
        .unwrap();
    let body: Value = serde_json::from_str(merge["body"].as_str().unwrap()).unwrap();
    assert_eq!(body["Do"], "squash");
    assert_eq!(body["head_commit_id"], "0000001aaaa");
    assert_eq!(body["merge_when_checks_succeed"], true);
    assert_eq!(body["delete_branch_after_merge"], false);
    let patch = log.iter().find(|l| l["method"] == "PATCH").unwrap();
    assert_eq!(patch["body"], r#"{"state":"closed"}"#);
    let pr = g
        .forge
        .open_pull_request("codeberg.org", "o/r", "main", "feat", "New", "Text", true)
        .unwrap();
    assert_eq!(pr.number, 8);
    let created = log_body(&g, "POST", "/pulls");
    assert_eq!(created["title"], "WIP: New");
}

fn log_body(g: &Gt, method: &str, suffix: &str) -> Value {
    let log = g.log();
    let l = log
        .iter()
        .find(|l| l["method"] == method && l["target"].as_str().unwrap().ends_with(suffix))
        .unwrap();
    serde_json::from_str(l["body"].as_str().unwrap()).unwrap()
}

#[test]
fn what_forgejo_lacks_is_refused_in_words() {
    let g = Gt::new(routes());
    let caps = g.forge.capabilities();
    assert!(!caps.reply && !caps.resolve && !caps.draft && !caps.ready);
    for e in [
        g.forge
            .reply_to_thread("codeberg.org", "o/r", 7, "1", "x")
            .unwrap_err(),
        g.forge
            .set_thread_resolved("codeberg.org", "o/r", 7, "1", true)
            .unwrap_err(),
        g.forge
            .set_ready("codeberg.org", "o/r", 7, true)
            .unwrap_err(),
    ] {
        assert!(e.starts_with("Forgejo does not support this"), "{e}");
    }
    let e = g
        .forge
        .submit_review("codeberg.org", "o/r", 7, "request-changes", "", &[], None)
        .unwrap_err();
    assert!(e.contains("needs a summary"), "{e}");
}

#[test]
fn failures_carry_t3s_reasons() {
    let g = Gt::new(routes());
    let e = g.forge.pr_view("codeberg.org", "o/r", 404).unwrap_err();
    assert_eq!(ForgeErrorReason::classify(&e), ForgeErrorReason::NotFound);
    // A server gt has no account for.
    let e = g.forge.pr_view("other.example", "o/r", 7).unwrap_err();
    assert_eq!(
        ForgeErrorReason::classify(&e),
        ForgeErrorReason::Unauthenticated
    );
    // gt signed out.
    let path = g.dir.path().join(".git/ochre-fake-gt.json");
    let mut state: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    state["accounts"] = json!([]);
    std::fs::write(&path, state.to_string()).unwrap();
    let e = g.forge.login("codeberg.org").unwrap_err();
    assert_eq!(
        ForgeErrorReason::classify(&e),
        ForgeErrorReason::Unauthenticated
    );
    // No gt at all.
    let none = Generic(ForgejoHost::new(Api::default(), g.dir.path().to_path_buf()));
    let e = none.login("codeberg.org").unwrap_err();
    assert_eq!(
        ForgeErrorReason::classify(&e),
        ForgeErrorReason::MissingTool
    );
}

struct Fj {
    forge: Generic<ForgejoHost>,
    server: MockServer,
    _dir: ochre_testdir::TempDir,
}

fn fj(routes: Value) -> Fj {
    let server = MockServer::start(routes);
    let dir = ochre_testdir::tempdir().unwrap();
    let keys = dir.path().join("keys.json");
    std::fs::write(
        &keys,
        json!({ "hosts": { "codeberg.org": { "type": "Application", "token": "fj-secret" } } })
            .to_string(),
    )
    .unwrap();
    Fj {
        forge: Generic(ForgejoHost::new(
            Api {
                keys: Some(keys),
                cwd: dir.path().to_path_buf(),
                base: Some(server.base.clone()),
                ..Default::default()
            },
            dir.path().to_path_buf(),
        )),
        server,
        _dir: dir,
    }
}

#[test]
fn fj_sends_its_token_to_the_api_and_reads_the_same_shapes() {
    let f = fj(routes());
    let v = f.forge.pr_view("codeberg.org", "o/r", 7).unwrap();
    assert_eq!(v.title, "Add x");
    assert_eq!(v.checks.len(), 2);
    assert!(
        f.server
            .log()
            .iter()
            .all(|l| l.authorization.as_deref() == Some("token fj-secret"))
    );
    assert_eq!(f.forge.login("codeberg.org").unwrap(), "tester");
}

#[test]
fn fj_follows_a_same_origin_redirect_with_method_and_body_and_never_leaves() {
    let mut r = routes().as_array().unwrap().clone();
    r.insert(
        0,
        json!({ "method": "POST", "path": format!("{P}/issues/7/comments"), "status": 307,
            "headers": { "location": "/api/v1/repos/o/renamed/issues/7/comments" } }),
    );
    r.insert(
        1,
        json!({ "method": "POST", "path": "/api/v1/repos/o/renamed/issues/7/comments", "status": 201, "body": {} }),
    );
    let f = fj(Value::Array(r.clone()));
    f.forge.comment("codeberg.org", "o/r", 7, "hello").unwrap();
    let log = f.server.log();
    assert_eq!(log.len(), 2);
    assert_eq!(log[1].target, "/api/v1/repos/o/renamed/issues/7/comments");
    assert_eq!(log[1].body, r#"{"body":"hello"}"#);
    assert_eq!(log[1].authorization.as_deref(), Some("token fj-secret"));

    r[0] = json!({ "method": "POST", "path": format!("{P}/issues/7/comments"), "status": 302,
        "headers": { "location": "https://evil.example/steal" } });
    let f = fj(Value::Array(r));
    let e = f
        .forge
        .comment("codeberg.org", "o/r", 7, "hello")
        .unwrap_err();
    assert!(e.contains("Redirected away"), "{e}");
    assert_eq!(
        f.server.log().len(),
        1,
        "nothing was sent to the other origin"
    );
}

#[test]
fn fj_statuses_are_words() {
    let f = fj(
        json!([{ "path": "/api/v1/user", "status": 401 }, { "path": "/api/v1/repos/o/r", "status": 429, "headers": { "retry-after": "12" } }]),
    );
    let e = f.forge.login("codeberg.org").unwrap_err();
    assert_eq!(
        ForgeErrorReason::classify(&e),
        ForgeErrorReason::Unauthenticated
    );
    let e = f.forge.default_branch("codeberg.org", "o/r").unwrap_err();
    assert_eq!(
        ForgeErrorReason::classify(&e),
        ForgeErrorReason::RateLimited
    );
    assert!(e.contains("12 seconds"), "{e}");
}

mod tracker {
    use super::*;
    use ochre_engine::issues::forgejo::ForgejoTracker;
    use ochre_engine::issues::{
        Create, Involvement, ListQuery, ListState, Sort, Target, Tracker, Update, Whose,
    };

    fn issue(n: u64, state: &str) -> Value {
        json!({ "number": n, "title": format!("Issue {n}"), "body": "Body", "html_url": format!("https://codeberg.org/o/r/issues/{n}"),
            "state": state, "comments": 1, "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-02T00:00:00Z",
            "closed_at": null, "user": user("tester"), "assignees": [user("alice")], "labels": [{ "id": 4, "name": "bug", "color": "d73a4a" }] })
    }

    fn tracker_routes() -> Value {
        json!([
            { "path": "/api/v1/user", "body": user("tester") },
            { "path": P, "body": { "permissions": { "push": true } } },
            { "path": format!("{P}/issues?type=issues&state=open&sort=recentupdate&limit=50&page=1"), "body": [issue(3, "open"), { "number": 9, "pull_request": {} }] },
            { "path": format!("{P}/issues/3"), "body": issue(3, "open") },
            { "path": format!("{P}/issues/3/timeline*"), "body": [
                { "id": 1, "type": "label", "body": "1", "label": { "name": "bug" }, "created_at": "2026-12-01T01:00:00Z", "user": user("alice") },
                { "id": 2, "type": "pull_ref", "created_at": "2026-12-01T02:00:00Z", "ref_issue": { "number": 8, "pull_request": {}, "repository": { "full_name": "o/r" } } }] },
            { "path": format!("{P}/pulls/8"), "body": { "number": 8, "title": "Fix", "html_url": "https://codeberg.org/o/r/pulls/8", "state": "closed", "merged": true } },
            { "path": format!("{P}/issues/3/reactions"), "body": [{ "content": "+1", "user": user("alice") }] },
            { "path": format!("{P}/issues/3/comments"), "body": [{ "id": 31, "body": "hi", "user": user("alice"), "created_at": "2026-12-01T03:00:00Z" }] },
            { "path": format!("{P}/issues/comments/31/reactions"), "body": [] },
            { "path": format!("{P}/labels?limit=50&page=1"), "body": [{ "id": 4, "name": "bug", "color": "d73a4a" }] },
            { "path": "/api/v1/orgs/o/labels?limit=50&page=1", "status": 404 },
            { "method": "POST", "path": format!("{P}/issues"), "status": 201, "body": issue(4, "open") },
            { "method": "PATCH", "path": format!("{P}/issues/3"), "body": issue(3, "closed") },
        ])
    }

    fn t() -> (ForgejoTracker, Gt) {
        let g = Gt::new(tracker_routes());
        (
            ForgejoTracker {
                api: Api {
                    gt: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-gt"))),
                    cwd: g.dir.path().to_path_buf(),
                    ..Default::default()
                },
            },
            g,
        )
    }

    fn target(key: &str) -> Target {
        Target {
            host: "codeberg.org".into(),
            scope: "o/r".into(),
            key: key.into(),
        }
    }

    #[test]
    fn lists_without_pull_requests_and_reads_a_detail() {
        let (t, _g) = t();
        let page = t
            .list(&ListQuery {
                host: "codeberg.org".into(),
                scope: "o/r".into(),
                state: ListState::Open,
                whose: Whose {
                    involvement: Involvement::All,
                    viewer: "tester".into(),
                },
                limit: 30,
                query: None,
                labels: vec![],
                assignee: None,
                sort: Sort::Updated,
                cursor: None,
            })
            .unwrap();
        assert_eq!(
            page.items
                .iter()
                .map(|i| i.display_key.as_str())
                .collect::<Vec<_>>(),
            ["#3"]
        );
        let d = t.issue(&target("3")).unwrap();
        assert_eq!(d.summary.title, "Issue 3");
        assert_eq!(d.comments.len(), 1);
        assert_eq!(d.events[0].kind, "labeled");
        assert_eq!(d.linked_pull_requests[0].state, "merged");
        assert_eq!(d.reactions.as_ref().unwrap()[0].content, "+1");
        assert!(d.viewer_permissions.labels && d.viewer_permissions.set_state);
        assert!(t.issue(&target("abc")).is_err());
    }

    #[test]
    fn writes_resolve_labels_first() {
        let (t, g) = t();
        let made = t
            .create(&Create {
                host: "codeberg.org".into(),
                scope: "o/r".into(),
                title: "New".into(),
                body: "b".into(),
                labels: vec!["bug".into()],
                assignees: vec!["alice".into()],
            })
            .unwrap();
        assert_eq!(made.display_key, "#4");
        let body = log_body(&g, "POST", "/issues");
        assert_eq!(body["labels"], json!([4]));
        let err = t
            .update(
                &target("3"),
                &Update {
                    labels: Some(vec!["nope".into()]),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(err.detail.contains("no label"), "{}", err.detail);
        t.set_state(&target("3"), "closed").unwrap();
        assert_eq!(log_body(&g, "PATCH", "/issues/3")["state"], "closed");
        assert!(t.set_state(&target("3"), "wontfix").is_err());
    }
}

fn org_label_routes(attached: Value) -> Value {
    let mut r = routes();
    let list = r.as_array_mut().unwrap();
    for l in list.iter_mut() {
        if l["path"] == format!("{P}/pulls/7").as_str() && l["method"].is_null() {
            l["body"]["labels"] = attached.clone();
        }
    }
    list.extend([
        json!({ "path": format!("{P}/labels*"), "body": [{ "id": 4, "name": "bug" }] }),
        json!({ "path": "/api/v1/orgs/o/labels*", "body": [{ "id": 90, "name": "team/web" }] }),
        json!({ "method": "POST", "path": format!("{P}/issues/7/labels"), "body": [] }),
        json!({ "method": "PUT", "path": format!("{P}/issues/7/labels"), "body": [] }),
        json!({ "method": "DELETE", "path": format!("{P}/issues/7/labels/4"), "status": 204 }),
        // Forgejo refuses deleting an organization's label by id.
        json!({ "method": "DELETE", "path": format!("{P}/issues/7/labels/90"), "status": 422, "body": { "message": "no" } }),
    ]);
    r
}

#[test]
fn organization_labels_are_applied_and_removed() {
    let (h, r) = ("codeberg.org", "o/r");
    let bug = json!({ "id": 4, "name": "bug" });
    let team = json!({ "id": 90, "name": "team/web" });
    let g = Gt::new(org_label_routes(json!([bug])));
    g.forge
        .set_labels(h, r, 7, &["team/web".into()], true)
        .unwrap();
    assert_eq!(
        log_body(&g, "POST", "/issues/7/labels"),
        json!({ "labels": [90] })
    );
    assert!(g.forge.set_labels(h, r, 7, &["nope".into()], true).is_err());

    let g = Gt::new(org_label_routes(json!([bug, team])));
    g.forge
        .set_labels(h, r, 7, &["team/web".into()], false)
        .unwrap();
    assert_eq!(
        log_body(&g, "PUT", "/issues/7/labels"),
        json!({ "labels": [4] })
    );
    g.forge.set_labels(h, r, 7, &["bug".into()], false).unwrap();
    assert!(
        g.log().iter().any(
            |l| l["method"] == "DELETE" && l["target"].as_str().unwrap().ends_with("/labels/4")
        )
    );
    // Taking off a label that is not there asks for nothing.
    let writes = g.log().len();
    g.forge
        .set_labels(h, r, 7, &["gone".into()], false)
        .unwrap();
    assert!(g.log()[writes..].iter().all(|l| l["method"] == "GET"));
}

#[test]
fn an_issue_opens_on_its_newest_comments_and_pages_back() {
    use ochre_engine::issues::{Target, Tracker, forgejo::ForgejoTracker};
    let comments: Vec<Value> = (1..=120)
        .map(|n| {
            json!({ "id": n, "body": format!("c{n}"), "user": user("alice"),
                "created_at": format!("2026-12-02T{:02}:{:02}:00Z", n / 60, n % 60),
                "updated_at": "2026-12-02T23:00:00Z" })
        })
        .collect();
    let mut r = routes();
    r.as_array_mut().unwrap().extend([
        json!({ "path": format!("{P}/issues/9"), "body": {
            "number": 9, "title": "Long", "body": "", "state": "open", "user": user("alice"),
            "html_url": "https://codeberg.org/o/r/issues/9", "comments": 120, "labels": [], "assignees": [],
            "created_at": "2026-12-01T00:00:00Z", "updated_at": "2026-12-02T00:00:00Z" } }),
        json!({ "path": format!("{P}/issues/9/timeline*"), "body": [] }),
        json!({ "path": format!("{P}/issues/9/comments"), "body": comments }),
    ]);
    let g = Gt::new(r);
    let tracker = ForgejoTracker {
        api: Api {
            gt: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-gt"))),
            cwd: g.dir.path().to_path_buf(),
            ..Default::default()
        },
    };
    let t = Target {
        host: "codeberg.org".into(),
        scope: "o/r".into(),
        key: "9".into(),
    };
    let bodies = |l: &[ochre_engine::issues::Comment]| {
        (
            l.len(),
            l.first().unwrap().body.clone(),
            l.last().unwrap().body.clone(),
        )
    };
    let d = tracker.issue(&t).unwrap();
    assert_eq!(bodies(&d.comments), (50, "c71".into(), "c120".into()));
    let next = tracker.comments(&t, &d.comments_cursor.unwrap()).unwrap();
    assert_eq!(bodies(&next.comments), (50, "c21".into(), "c70".into()));
    let last = tracker.comments(&t, &next.next_cursor.unwrap()).unwrap();
    assert_eq!(bodies(&last.comments), (20, "c1".into(), "c20".into()));
    assert_eq!(last.next_cursor, None);
    assert!(tracker.comments(&t, "2").is_err());
    // The comment a cursor names may be gone by then: its time and id still say where it was.
    let gone = tracker.comments(&t, "1796173860000.1000").unwrap();
    assert_eq!(bodies(&gone.comments), (50, "c22".into(), "c71".into()));
}
