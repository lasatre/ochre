//! GitCafe, Cursor Origin and TanStack Source over loopback servers answering with T3's JSON
//! shapes: the reads the page and the watch need, the writes, the credentials and their limits.
#![expect(clippy::unwrap_used, reason = "tests")]

use std::path::PathBuf;

use ochre_engine::forge::fakes::MockServer;
use ochre_engine::forge::generic::Generic;
use ochre_engine::forge::niche::{GitCafeHost, OriginHost, TanStackHost};
use ochre_engine::forge::{Forge, ForgeErrorReason};
use ochre_engine::github::{CheckStatus, PrState};
use ochre_engine::github_pr::{MergeRequest, checks_summary};
use serde_json::{Value, json};

fn tmp() -> PathBuf {
    std::env::temp_dir()
}

fn merge_req(method: &str, auto: bool) -> MergeRequest {
    MergeRequest {
        method: method.into(),
        auto,
        expected_head_sha: String::new(),
        remove_agent_credits: false,
        stack: None,
    }
}

fn body_of(server: &MockServer, method: &str, suffix: &str) -> Value {
    let log = server.log();
    let l = log
        .iter()
        .find(|l| l.method == method && l.target.split('?').next().unwrap().ends_with(suffix))
        .unwrap_or_else(|| panic!("no {method} {suffix} in {:?}", server.calls()));
    serde_json::from_str(&l.body).unwrap_or(Value::Null)
}

mod gitcafe {
    use super::*;

    const HOST: &str = "git.cafe";
    const R: &str = "o/r";

    fn actor(handle: &str) -> Value {
        json!({ "kind": "local", "actorId": format!("a-{handle}"), "handle": handle, "displayName": handle.to_uppercase(), "avatarUrl": null })
    }

    fn pull() -> Value {
        json!({ "id": "p7", "number": 7, "title": "Add x", "state": "open", "draft": false,
            "sourceBranch": "f1", "targetBranch": "main", "headOid": "abc", "author": actor("tess"),
            "createdAt": "2026-12-01T00:00:00.000Z", "updatedAt": "2026-12-02T00:00:00.000Z", "version": 3,
            "description": "Body", "closedAt": null, "mergedAt": null, "sourceRepo": null, "mergeRoute": "native",
            "reviewers": [{ "actor": actor("al") }], "labels": [{ "name": "bug", "color": "d73a4a" }] })
    }

    fn routes() -> Value {
        json!([
            { "path": "/api/auth/principal", "body": { "actorId": "a-tess", "handle": "tess" } },
            { "path": "/api/repos/o/r", "body": { "defaultBranch": "main" } },
            { "path": "/api/repos/o/r/pulls/7", "body": pull() },
            { "path": "/api/repos/o/r/pulls/7/status", "body": { "merge": { "conflicts": "conflicting", "fastForward": null, "strategies": [] }, "checks": { "pending": 0, "failing": 1, "total": 2 } } },
            { "path": "/api/repos/o/r/pulls?limit=30&sort=newest&state=open", "body": { "items": [pull()], "next": null } },
            { "path": "/api/repos/o/r/pulls?limit=10&sort=newest&state=open", "body": { "items": [pull()], "next": null } },
            { "path": "/api/repos/o/r/commits/abc/checks*", "body": { "items": [
                { "name": "build", "status": "completed", "conclusion": "success", "summary": null, "detailsUrl": "u1" },
                { "name": "lint", "status": "completed", "conclusion": "failure", "summary": "bad", "detailsUrl": "u2" }], "next": null } },
            { "path": "/api/repos/o/r/pulls/7/comments*", "body": { "items": [
                { "id": "c1", "threadId": "c1", "author": actor("al"), "body": "why?", "createdAt": "2026-12-01T01:00:00.000Z", "path": "a.rs", "line": 7, "side": "right", "resolvedAt": null, "version": 1 },
                { "id": "c2", "threadId": "c1", "author": actor("tess"), "body": "because", "createdAt": "2026-12-01T02:00:00.000Z", "path": "a.rs", "line": 7, "side": "right", "resolvedAt": null }], "next": null } },
            { "path": "/api/repos/o/r/pulls/7/reviews*", "body": { "items": [
                { "id": "r1", "author": actor("al"), "body": "", "verdict": "approve", "dismissedAt": null, "createdAt": "2026-12-01T03:00:00.000Z" }], "next": null } },
            { "path": "/api/repos/o/r/pulls/7/commits", "body": { "items": [{ "oid": "abc", "summary": "Add x", "time": 1_764_547_200 }], "truncated": false, "next": null, "headOid": "abc" } },
            { "path": "/api/repos/o/r/pulls/7/changes*", "body": { "items": [{ "path": "a.rs", "additions": 1, "deletions": 1 }], "next": null, "version": 3, "headOid": "abc", "comparisonBaseOid": "base" } },
            { "method": "POST", "path": "/api/repos/o/r/pulls/7/diff-files", "body": { "version": 3, "headOid": "abc", "comparisonBaseOid": "base", "items": [
                { "path": "a.rs", "hunks": [{ "oldStart": 1, "oldLines": 1, "newStart": 1, "newLines": 1, "lines": [{ "origin": "-", "content": "a\n" }, { "origin": "+", "content": "b\n" }] }] }] } },
            { "path": "/api/repos/o/r/commit?ref=refs%2Fheads%2Fmain", "body": { "oid": "base" } },
            { "method": "POST", "path": "/api/repos/o/r/pulls/7/merge", "body": { "state": "merged" } },
            { "method": "POST", "path": "/api/repos/o/r/pulls/7/close", "body": {} },
            { "method": "POST", "path": "/api/repos/o/r/pulls/7/comments/", "status": 201, "body": { "id": "c9" } },
            { "method": "POST", "path": "/api/repos/o/r/pulls/7/reviews", "status": 201, "body": { "id": "r9" } },
            { "path": "/api/repos/o/r/pulls/404", "status": 404, "body": { "detail": "gone" } },
        ])
    }

    fn gc(token: Option<&str>) -> (Generic<GitCafeHost>, MockServer) {
        let server = MockServer::start(routes());
        let f = Generic(GitCafeHost::new(
            token.map(str::to_owned),
            Some(format!("{}/api", server.base)),
            tmp(),
        ));
        (f, server)
    }

    #[test]
    fn a_view_with_its_checks_conflicts_and_review() {
        let (f, s) = gc(Some("cafe-secret"));
        let v = f.pr_view(HOST, R, 7).unwrap();
        assert_eq!(
            (v.title.as_str(), v.state, v.is_draft),
            ("Add x", PrState::Open, false)
        );
        assert_eq!(v.author.as_deref(), Some("tess"));
        assert_eq!(v.head_sha.as_deref(), Some("abc"));
        assert_eq!(v.mergeability, "conflicting");
        assert_eq!(
            checks_summary(&v.checks, v.checks_incomplete),
            json!({ "passed": 1, "pending": 0, "failed": ["lint"] })
        );
        assert!(
            s.log()
                .iter()
                .all(|l| l.authorization.as_deref() == Some("Bearer cafe-secret"))
        );
        assert_eq!(f.login(HOST).unwrap(), "tess");
        let rows = f
            .search_pull_requests(HOST, R, "open", "all", None, 30, None)
            .unwrap()
            .rows;
        assert_eq!(rows[0].number, 7);
        let found = f.pull_requests(HOST, R, "o:f1", true).unwrap();
        assert_eq!(found[0].number, 7);
        let a = f.page_activity(HOST, R, 7).unwrap();
        assert_eq!(a.comments.len(), 3);
        assert_eq!(
            (a.threads[0].id.as_str(), a.threads[0].comments.len()),
            ("c1", 2)
        );
        assert_eq!(a.verdicts, [("al".to_owned(), "approved".to_owned())]);
        let d = f.page_detail(HOST, R, 7).unwrap();
        assert_eq!(d.labels[0].name, "bug");
    }

    #[test]
    fn the_diff_is_rendered_from_hunks_and_writes_are_fenced_by_version() {
        let (f, s) = gc(Some("t"));
        let patch = f.pr_diff(HOST, R, 7, None).unwrap().patch;
        assert!(
            patch.contains("diff --git a/a.rs b/a.rs") && patch.contains("-a\n+b\n"),
            "{patch}"
        );
        f.merge_pull_request(HOST, R, 7, &merge_req("squash", false))
            .unwrap();
        let merge = body_of(&s, "POST", "/merge");
        assert_eq!(
            (
                merge["strategy"].as_str(),
                merge["baseOid"].as_str(),
                merge["headOid"].as_str()
            ),
            (Some("squash"), Some("base"), Some("abc"))
        );
        assert_eq!(merge["expectedVersion"], 3);
        f.set_open(HOST, R, 7, false).unwrap();
        assert_eq!(body_of(&s, "POST", "/close")["expectedVersion"], 3);
        f.comment(HOST, R, 7, "hi").unwrap();
        f.submit_review(HOST, R, 7, "request-changes", "no", &[], None)
            .unwrap();
        assert_eq!(
            body_of(&s, "POST", "/reviews")["verdict"],
            "request_changes"
        );
    }

    #[test]
    fn refusals_hosts_and_credentials() {
        let (f, s) = gc(Some("t"));
        let caps = f.capabilities();
        assert!(!caps.inline_comment && !caps.draft && !caps.auto_merge);
        let e = f
            .submit_review(
                HOST,
                R,
                7,
                "comment",
                "x",
                &[ochre_engine::github_pr::LineComment {
                    path: "a".into(),
                    line: 1,
                    start_line: None,
                    side: "RIGHT",
                    old_path: None,
                    other_line: None,
                    body: "b".into(),
                }],
                None,
            )
            .unwrap_err();
        assert!(e.contains("line comments are not supported"), "{e}");
        let e = f
            .merge_pull_request(HOST, R, 7, &merge_req("merge", true))
            .unwrap_err();
        assert!(e.starts_with("GitCafe does not support this"), "{e}");
        let e = f.pr_view(HOST, R, 404).unwrap_err();
        assert_eq!(ForgeErrorReason::classify(&e), ForgeErrorReason::NotFound);
        let none = gc(None).0;
        let e = none.login(HOST).unwrap_err();
        assert_eq!(
            ForgeErrorReason::classify(&e),
            ForgeErrorReason::Unauthenticated
        );
        // A token never goes to another host: with no base override, only GitCafe's hosts.
        let real = Generic(GitCafeHost::new(Some("t".into()), None, tmp()));
        let e = real.login("evil.example").unwrap_err();
        assert!(e.contains("git.cafe and staging.git.cafe"), "{e}");
        assert!(!s.calls().iter().any(|c| c.contains("evil")));
        let e = f.pr_view(HOST, "no-slash", 7).unwrap_err();
        assert!(e.contains("owner/name"), "{e}");
    }
}

mod origin {
    use super::*;

    const HOST: &str = "origin.cursor.com";
    const R: &str = "o/r";
    const P: &str = "/v1/origin/repos/o/r";

    fn pull() -> Value {
        json!({ "number": "7", "state": "open", "draft": true, "title": "Add x", "body": "Body",
            "head": { "ref": "f1", "sha": "abc" }, "base": { "ref": "main", "sha": "base" },
            "author": { "user": { "id": "u1", "handle": "tess", "displayName": "Tess" } },
            "createdAt": "2026-12-01T00:00:00Z", "updatedAt": "2026-12-02T00:00:00Z",
            "additions": "3", "deletions": 1, "changedFiles": 1, "labels": [{ "name": "bug" }],
            "webUrl": "https://cursor.com/codebase/o/r/pull/7",
            "version": { "headSha": "abc", "baseSha": "base", "potentialMergeCommit": { "state": "prepared" } } })
    }

    fn routes() -> Value {
        json!([
            { "path": "/v1/origin/user", "body": { "handle": "tess" } },
            { "path": P, "body": { "name": "r", "defaultBranch": "main", "allowMergeCommit": true, "allowSquashMerge": false } },
            { "path": format!("{P}/pulls/7"), "body": pull() },
            { "path": format!("{P}/pulls?state=open&pageSize=30&sortBy=updated"), "body": { "pullRequests": [pull()], "nextPageToken": "tok2" } },
            { "path": format!("{P}/pulls?state=open&pageSize=10&sortBy=updated"), "body": { "pullRequests": [pull()] } },
            { "path": format!("{P}/commits/abc/check-runs*"), "body": { "checkRuns": [
                { "name": "build", "status": "completed", "conclusion": "success", "detailsUrl": "u1" },
                { "name": "lint", "status": "failing", "output": { "title": "2 errors" } }] } },
            { "path": format!("{P}/pulls/7/comments*"), "body": { "comments": [
                { "id": "c1", "thread": { "id": "t1", "path": "a.rs", "side": "right", "endLine": "7" }, "body": "why?", "author": { "user": { "handle": "al" } }, "createdAt": "2026-12-01T01:00:00Z" }] } },
            { "path": format!("{P}/pulls/7/reviews*"), "body": { "reviews": [
                { "id": "r1", "author": { "user": { "handle": "al" } }, "verdict": "request_changes", "body": "fix", "submittedAt": "2026-12-01T02:00:00Z" }] } },
            { "path": format!("{P}/pulls/7/commits*"), "body": { "commits": [{ "sha": "abc", "commit": { "message": "Add x\n\nmore", "committer": { "date": "2026-12-01T00:00:00Z" } } }] } },
            { "path": format!("{P}/pulls/7/files*"), "body": { "files": [{ "filename": "a.rs", "status": "modified", "patch": "@@ -1 +1 @@\n-a\n+b" }] } },
            { "method": "POST", "path": format!("{P}/pulls/7/merge"), "body": {} },
            { "method": "PATCH", "path": format!("{P}/pulls/7"), "body": {} },
            { "method": "POST", "path": format!("{P}/pulls/7/comments"), "status": 201, "body": {} },
            { "method": "POST", "path": format!("{P}/pulls/7/reviews"), "status": 201, "body": {} },
            { "method": "PATCH", "path": format!("{P}/pulls/threads/t1"), "body": {} },
            { "method": "POST", "path": format!("{P}/pulls"), "status": 201, "body": pull() },
            { "path": format!("{P}/pulls/404"), "status": 404, "body": {} },
        ])
    }

    fn og(token: Option<&str>, origin: Option<PathBuf>) -> (Generic<OriginHost>, MockServer) {
        let server = MockServer::start(routes());
        let f = Generic(OriginHost::new(
            token.map(str::to_owned),
            origin,
            Some(format!("{}/v1/origin", server.base)),
            tmp(),
        ));
        (f, server)
    }

    #[test]
    fn int64_strings_a_prepared_merge_and_failing_runs() {
        let (f, s) = og(Some("tok"), None);
        let v = f.pr_view(HOST, R, 7).unwrap();
        assert_eq!((v.number, v.is_draft, v.state), (7, true, PrState::Open));
        assert_eq!(v.author.as_deref(), Some("tess"));
        assert_eq!(
            v.mergeability, "mergeable",
            "the prepared merge commit answers for the head"
        );
        assert_eq!(v.checks[0].status, CheckStatus::Failure);
        assert_eq!(v.checks[0].description.as_deref(), Some("2 errors"));
        let d = f.page_detail(HOST, R, 7).unwrap();
        assert_eq!((d.additions, d.deletions), (3, 1));
        assert!(d.merge_methods.merge && !d.merge_methods.squash && !d.merge_methods.rebase);
        let rows = f
            .search_pull_requests(HOST, R, "open", "all", None, 30, None)
            .unwrap();
        assert_eq!(rows.next_cursor.as_deref(), Some("2"));
        let a = f.page_activity(HOST, R, 7).unwrap();
        assert_eq!(
            (a.threads[0].id.as_str(), a.threads[0].line),
            ("t1", Some(7))
        );
        assert_eq!(
            a.verdicts,
            [("al".to_owned(), "changes-requested".to_owned())]
        );
        let patch = f.pr_diff(HOST, R, 7, None).unwrap().patch;
        assert!(
            patch.starts_with(
                "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-a\n+b\n"
            ),
            "{patch}"
        );
        assert!(
            s.log()
                .iter()
                .all(|l| l.authorization.as_deref() == Some("Bearer tok"))
        );
    }

    #[test]
    fn writes_and_the_minimal_capability_set() {
        let (f, s) = og(Some("tok"), None);
        f.merge_pull_request(HOST, R, 7, &merge_req("squash", false))
            .unwrap();
        assert_eq!(body_of(&s, "POST", "/merge")["mergeMethod"], "squash");
        f.set_ready(HOST, R, 7, true).unwrap();
        assert_eq!(body_of(&s, "PATCH", "/pulls/7")["draft"], false);
        f.set_open(HOST, R, 7, false).unwrap();
        f.set_thread_resolved(HOST, R, 7, "t1", true).unwrap();
        assert_eq!(body_of(&s, "PATCH", "/pulls/threads/t1")["resolved"], true);
        f.reply_to_thread(HOST, R, 7, "t1", "re").unwrap();
        f.submit_review(HOST, R, 7, "request-changes", "no", &[], None)
            .unwrap();
        assert_eq!(
            body_of(&s, "POST", "/reviews")["verdict"],
            "request_changes"
        );
        let pr = f
            .open_pull_request(HOST, R, "main", "f1", "T", "B", false)
            .unwrap();
        assert_eq!(pr.number, 7);
        assert_eq!(
            body_of(&s, "POST", "/pulls")["draft"],
            false,
            "draft is always sent"
        );
        let caps = f.capabilities();
        assert!(!caps.reviewers && !caps.labels && !caps.auto_merge && !caps.reactions);
        for e in [
            f.request_reviewers(HOST, R, 7, &["al".into()]).unwrap_err(),
            f.merge_pull_request(HOST, R, 7, &merge_req("merge", true))
                .unwrap_err(),
            f.merge_pull_request(HOST, R, 7, &merge_req("rebase", false))
                .unwrap_err(),
        ] {
            assert!(e.starts_with("Cursor Origin does not support this"), "{e}");
        }
    }

    #[test]
    fn the_token_comes_from_the_origin_cli_and_a_missing_one_is_unauthenticated() {
        let (f, s) = og(
            None,
            Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-origin"))),
        );
        assert_eq!(f.login(HOST).unwrap(), "tess");
        assert_eq!(
            s.log()[0].authorization.as_deref(),
            Some("Bearer origin-session-token")
        );
        let (none, s) = og(None, None);
        let e = none.login(HOST).unwrap_err();
        assert_eq!(
            ForgeErrorReason::classify(&e),
            ForgeErrorReason::Unauthenticated
        );
        assert!(e.contains("origin auth login"), "{e}");
        assert!(s.log().is_empty());
        let (f, _server) = og(Some("t"), None);
        let missing = f.pr_view(HOST, R, 404).unwrap_err();
        assert_eq!(
            ForgeErrorReason::classify(&missing),
            ForgeErrorReason::NotFound,
            "{missing}"
        );
    }
}

mod tanstack {
    use super::*;

    const HOST: &str = "source.tanstack.com";
    const R: &str = "owner/repo";
    const P: &str = "/api/v1/repos/owner/repo";

    fn pull() -> Value {
        json!({ "number": 7, "title": "Add x", "state": "open", "draft": false, "author": "tess", "labels": ["bug"],
            "head": "owner:f1", "createdAt": 1_764_547_200_000_i64, "body": "Body", "base": "main", "headRepo": null,
            "headSha": "abc", "baseSha": "base", "mergeCommitSha": null, "mergedAt": null, "mergedBy": null,
            "mergeable": true, "changedFiles": 1, "reviewRequests": ["al"], "autoMerge": { "method": "squash" } })
    }

    fn routes() -> Value {
        json!([
            { "path": "/api/v1/user", "body": { "username": "tess" } },
            { "path": P, "body": { "defaultBranch": "main" } },
            { "path": format!("{P}/pulls/7"), "body": pull() },
            { "path": format!("{P}/pulls?state=open"), "body": { "items": [pull()], "next": null } },
            { "path": format!("{P}/pulls?state=closed"), "body": { "items": [], "next": null } },
            { "path": format!("{P}/pulls?state=merged"), "body": { "items": [], "next": null } },
            { "path": format!("{P}/check-runs?sha=abc"), "body": [
                { "jobId": "j1", "name": "build", "status": "completed", "conclusion": "success", "url": null },
                { "name": "lint", "status": "in_progress", "conclusion": null }] },
            { "path": format!("{P}/pulls/7/checks"), "body": { "headSha": "abc", "checks": [
                { "name": "lint", "state": "pending" }, { "name": "deploy", "state": "failure", "reason": "red" }], "mayMerge": false } },
            { "path": format!("{P}/issues/7"), "body": { "timeline": [
                { "id": 1, "comment": "hi", "author": "al", "at": 1_764_547_300_000_i64 }, { "event": "head_updated" },
                { "id": 2, "comment": "spam", "author": "x", "at": 1_764_547_400_000_i64, "moderation": "hidden" }], "next": null } },
            { "path": format!("{P}/pulls/7/comments"), "body": [{ "id": 5, "path": "a.rs", "side": "new", "line": 3, "outdated": false, "resolved": true,
                "comments": [{ "id": 5, "comment": "nit", "author": "al", "at": 1_764_547_300_000_i64 }] }] },
            { "path": format!("{P}/pulls/7/commits"), "body": { "commits": [{ "sha": "abc", "title": "Add x", "author": { "name": "Tess", "timestamp": 1_764_547_200_000_i64 } }] } },
            { "path": format!("{P}/pulls/7/diff"), "body": { "patch": "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y\n", "truncated": false } },
            { "method": "PUT", "path": format!("{P}/pulls/7/merge"), "body": {} },
            { "method": "PUT", "path": format!("{P}/pulls/7/auto-merge"), "body": {} },
            { "method": "DELETE", "path": format!("{P}/pulls/7/auto-merge"), "status": 204 },
            { "method": "PATCH", "path": format!("{P}/pulls/7"), "body": {} },
            { "method": "POST", "path": format!("{P}/issues/7/comments"), "status": 201, "body": {} },
            { "method": "POST", "path": format!("{P}/pulls/7/reviews"), "status": 201, "body": {} },
            { "method": "POST", "path": format!("{P}/pulls"), "status": 201, "body": pull() },
        ])
    }

    fn ts(token: Option<&str>) -> (Generic<TanStackHost>, MockServer) {
        let server = MockServer::start(routes());
        let f = Generic(TanStackHost::new(
            token.map(str::to_owned),
            Some(format!("{}/api/v1", server.base)),
            tmp(),
        ));
        (f, server)
    }

    #[test]
    fn a_view_reads_epoch_times_required_checks_and_auto_merge() {
        let (f, s) = ts(Some("src-secret"));
        let v = f.pr_view(HOST, R, 7).unwrap();
        assert_eq!(
            (v.title.as_str(), v.head_branch.as_str(), v.state),
            ("Add x", "f1", PrState::Open)
        );
        assert_eq!(v.auto_merge_enabled, Some(true));
        assert_eq!(v.mergeability, "mergeable");
        let by = |n: &str| v.checks.iter().find(|c| c.name == n).unwrap();
        assert_eq!(by("build").status, CheckStatus::Success);
        assert!(by("lint").required && by("lint").status == CheckStatus::Pending);
        assert!(
            by("deploy").required && by("deploy").status == CheckStatus::Failure,
            "a required check no run reported"
        );
        assert!(
            s.log()
                .iter()
                .all(|l| l.authorization.as_deref() == Some("Bearer src-secret"))
        );
        let d = f.page_detail(HOST, R, 7).unwrap();
        assert_eq!(d.created_at, "2025-12-01T00:00:00.000Z");
        assert_eq!(d.labels[0].name, "bug");
        let a = f.page_activity(HOST, R, 7).unwrap();
        assert_eq!(
            a.comments.len(),
            1,
            "events and hidden comments are not shown"
        );
        assert_eq!(
            (a.threads[0].is_resolved, a.threads[0].line),
            (true, Some(3))
        );
        assert!(f.pr_diff(HOST, R, 7, None).unwrap().patch.contains("+y"));
        let rows = f
            .search_pull_requests(HOST, R, "all", "all", None, 30, None)
            .unwrap()
            .rows;
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn writes_name_their_routes_with_the_pinned_head() {
        let (f, s) = ts(Some("t"));
        f.merge_pull_request(HOST, R, 7, &merge_req("squash", false))
            .unwrap();
        let m = body_of(&s, "PUT", "/merge");
        assert_eq!(
            (m["merge_method"].as_str(), m["sha"].as_str()),
            (Some("squash"), Some("abc"))
        );
        f.merge_pull_request(HOST, R, 7, &merge_req("merge", true))
            .unwrap();
        assert_eq!(body_of(&s, "PUT", "/auto-merge")["merge_method"], "merge");
        f.disable_auto_merge(HOST, R, 7).unwrap();
        f.set_open(HOST, R, 7, false).unwrap();
        f.comment(HOST, R, 7, "hi").unwrap();
        f.submit_review(HOST, R, 7, "approve", "", &[], None)
            .unwrap();
        assert_eq!(body_of(&s, "POST", "/reviews")["verdict"], "approved");
        assert!(
            f.merge_pull_request(HOST, R, 7, &merge_req("rebase", false))
                .is_err()
        );
        let pr = f
            .open_pull_request(HOST, R, "main", "f1", "T", "", true)
            .unwrap();
        assert_eq!(pr.number, 7);
        let created = body_of(&s, "POST", "/pulls");
        assert_eq!(
            (created["draft"].as_bool(), created.get("body")),
            (Some(true), None)
        );
    }

    #[test]
    fn the_credential_stays_with_sources_host() {
        let none = ts(None).0;
        let e = none.login(HOST).unwrap_err();
        assert_eq!(
            ForgeErrorReason::classify(&e),
            ForgeErrorReason::Unauthenticated
        );
        assert!(e.contains("SRC_TOKEN"), "{e}");
        let real = Generic(TanStackHost::new(Some("t".into()), None, tmp()));
        let e = real.login("evil.example").unwrap_err();
        assert!(e.contains("lives on source.tanstack.com"), "{e}");
    }
}
