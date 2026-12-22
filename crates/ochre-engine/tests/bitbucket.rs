//! Bitbucket Cloud over a loopback server standing in for `api.bitbucket.org/2.0`: the
//! credential kinds, the pull request reads and writes, T3's refusals, and its limits.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_engine::forge::bitbucket::BitbucketHost;
use ochre_engine::forge::creds::Creds;
use ochre_engine::forge::fakes::MockServer;
use ochre_engine::forge::generic::Generic;
use ochre_engine::forge::{Forge, ForgeErrorReason};
use ochre_engine::github::{CheckStatus, PrState};
use ochre_engine::github_pr::{CheckRef, LineComment, MergeRequest, checks_summary};
use serde_json::{Value, json};

const HOST: &str = "bitbucket.org";
const REPO: &str = "o/r";
const P: &str = "/repositories/o/r/pullrequests/5";

fn pr(state: &str) -> Value {
    json!({
        "id": 5, "title": "Add x", "description": "Body", "state": state, "draft": false,
        "author": { "nickname": "tess", "display_name": "Tess", "uuid": "{1}" },
        "source": { "branch": { "name": "f1" }, "commit": { "hash": "0000001aaaa" }, "repository": { "full_name": "o/r" } },
        "destination": { "branch": { "name": "main" } },
        "created_on": "2026-12-01T00:00:00.000000+00:00", "updated_on": "2026-12-02T00:00:00.000000+00:00",
        "closed_on": null,
        "reviewers": [{ "nickname": "al", "uuid": "{2}" }],
        "participants": [{ "user": { "nickname": "al" }, "approved": true, "state": "approved" }],
        "links": { "html": { "href": "https://bitbucket.org/o/r/pull-requests/5" } },
    })
}

fn routes() -> Value {
    json!([
        { "path": "/user", "body": { "nickname": "tess", "display_name": "Tess" } },
        { "path": "/repositories/o/r", "body": { "mainbranch": { "name": "main" } } },
        { "path": format!("{P}?fields=%2Bclosed_on"), "body": pr("OPEN") },
        { "path": P, "body": pr("OPEN") },
        { "path": "/repositories/o/r/pullrequests/404*", "status": 404, "body": { "error": { "message": "No pull request" } } },
        { "path": "/repositories/o/r/pullrequests?state=OPEN*", "body": { "values": [pr("OPEN")], "next": "https://api.bitbucket.org/2.0/x?page=2" } },
        { "path": format!("{P}/statuses*"), "body": { "values": [
            { "key": "build", "name": "Build", "state": "SUCCESSFUL", "url": "u1" },
            { "key": "lint", "name": "Lint", "state": "FAILED", "url": "u2" }] } },
        { "path": format!("{P}/diffstat*"), "body": { "values": [{ "lines_added": 3, "lines_removed": 1 }] } },
        { "path": format!("{P}/conflicts"), "body": { "values": [] } },
        { "path": format!("{P}/comments*"), "body": { "values": [
            { "id": 1, "content": { "raw": "why?" }, "user": { "nickname": "al" }, "created_on": "2026-12-01T00:00:00+00:00", "inline": { "path": "a.rs", "to": 7 } },
            { "id": 2, "content": { "raw": "ok" }, "user": { "nickname": "tess" }, "created_on": "2026-12-01T01:00:00+00:00", "parent": { "id": 1 } }] } },
        { "path": format!("{P}/commits*"), "body": { "values": [
            { "hash": "bbb", "message": "second\n", "date": "2026-12-02T00:00:00+00:00", "author": { "user": { "nickname": "tess" } } },
            { "hash": "aaa", "message": "first\n", "date": "2026-12-01T00:00:00+00:00", "author": { "raw": "Tess <t@x>" } }] } },
        { "path": format!("{P}/diff"), "status": 302, "headers": { "location": "/repositories/o/r/diff/abc..def" } },
        { "path": "/repositories/o/r/diff/abc..def", "text": "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1,2 @@\n-a\n+b\n+c\n" },
        { "path": "/workspaces/o/members*", "body": { "values": [
            { "user": { "nickname": "al", "uuid": "{2}" } }, { "user": { "nickname": "bo", "uuid": "{3}" } }] } },
        { "path": "/user/workspaces/o/permissions/repositories*", "body": { "values": [{ "permission": "write" }] } },
        { "method": "POST", "path": format!("{P}/merge"), "body": pr("MERGED") },
        { "method": "POST", "path": format!("{P}/decline"), "body": pr("DECLINED") },
        { "method": "POST", "path": format!("{P}/comments"), "status": 201, "body": {} },
        { "method": "POST", "path": format!("{P}/approve"), "body": {} },
        { "method": "POST", "path": format!("{P}/request-changes"), "body": {} },
        { "method": "POST", "path": format!("{P}/comments/1/resolve"), "body": {} },
        { "method": "DELETE", "path": format!("{P}/comments/1/resolve"), "status": 204 },
        { "method": "PUT", "path": P, "body": pr("OPEN") },
        { "method": "POST", "path": "/repositories/o/r/pullrequests", "status": 201, "body": pr("OPEN") },
    ])
}

fn creds_token() -> Creds {
    Creds {
        bitbucket_access_token: "tok-secret".into(),
        ..Default::default()
    }
}

struct Bb {
    forge: Generic<BitbucketHost>,
    server: MockServer,
}

fn bb(routes: Value, creds: &Creds) -> Bb {
    let server = MockServer::start(routes);
    Bb {
        forge: Generic(BitbucketHost::new(
            creds,
            Some(&server.base),
            std::env::temp_dir(),
        )),
        server,
    }
}

#[test]
fn a_view_reads_state_head_checks_and_the_conflict_state() {
    let b = bb(routes(), &creds_token());
    let v = b.forge.pr_view(HOST, REPO, 5).unwrap();
    assert_eq!(
        (v.title.as_str(), v.state, v.is_draft),
        ("Add x", PrState::Open, false)
    );
    assert_eq!(v.author.as_deref(), Some("tess"));
    assert_eq!(v.head_sha.as_deref(), Some("0000001aaaa"));
    assert_eq!(v.mergeability, "mergeable", "an empty conflict list");
    assert_eq!(
        checks_summary(&v.checks, v.checks_incomplete),
        json!({ "passed": 1, "pending": 0, "failed": ["Lint"] })
    );
    assert_eq!(v.checks[0].status, CheckStatus::Failure);
    assert!(
        b.server
            .log()
            .iter()
            .all(|l| l.authorization.as_deref() == Some("Bearer tok-secret"))
    );
    assert_eq!(b.forge.login(HOST).unwrap(), "tess");
    assert_eq!(
        b.forge.default_branch(HOST, REPO).unwrap().as_deref(),
        Some("main")
    );
}

#[test]
fn an_api_token_goes_as_basic_and_no_credential_is_unauthenticated() {
    let basic = Creds {
        bitbucket_email: "a@b.c".into(),
        bitbucket_api_token: "api-secret".into(),
        ..Default::default()
    };
    let b = bb(routes(), &basic);
    b.forge.login(HOST).unwrap();
    // base64("a@b.c:api-secret")
    assert_eq!(
        b.server.log()[0].authorization.as_deref(),
        Some("Basic YUBiLmM6YXBpLXNlY3JldA==")
    );
    let none = bb(routes(), &Creds::default());
    let e = none.forge.login(HOST).unwrap_err();
    assert_eq!(
        ForgeErrorReason::classify(&e),
        ForgeErrorReason::Unauthenticated
    );
    assert!(e.contains("Settings"), "{e}");
    assert!(
        none.server.log().is_empty(),
        "nothing is sent without a credential"
    );
}

#[test]
fn lists_details_activity_and_the_diff_through_a_redirect() {
    let b = bb(routes(), &creds_token());
    let page = b
        .forge
        .search_pull_requests(HOST, REPO, "open", "all", None, 30, None)
        .unwrap();
    assert_eq!(page.rows.iter().map(|r| r.number).collect::<Vec<_>>(), [5]);
    assert_eq!(
        page.next_cursor.as_deref(),
        Some("2"),
        "a `next` link means another page"
    );
    let found = b.forge.pull_requests(HOST, REPO, "o:f1", true).unwrap();
    assert_eq!(found[0].number, 5);
    let d = b.forge.page_detail(HOST, REPO, 5).unwrap();
    assert!(d.merge_methods.rebase && d.permissions.write && d.permissions.author);
    assert_eq!((d.additions, d.deletions, d.changed_files), (3, 1, 1));
    assert_eq!(d.commit_count, 2);
    let a = b.forge.page_activity(HOST, REPO, 5).unwrap();
    assert_eq!(a.comments.len(), 2);
    assert_eq!(
        (
            a.threads[0].id.as_str(),
            a.threads[0].comments.len(),
            a.threads[0].line
        ),
        ("1", 2, Some(7))
    );
    assert_eq!(a.verdicts, [("al".to_owned(), "approved".to_owned())]);
    assert_eq!(a.commits[0].headline, "first", "oldest first");
    let patch = b.forge.pr_diff(HOST, REPO, 5, None).unwrap();
    assert!(patch.patch.contains("+c"));
}

#[test]
fn writes_name_their_routes() {
    let b = bb(routes(), &creds_token());
    b.forge
        .merge_pull_request(
            HOST,
            REPO,
            5,
            &MergeRequest {
                method: "rebase".into(),
                auto: false,
                expected_head_sha: "0000001aaaa".into(),
                remove_agent_credits: false,
                stack: None,
            },
        )
        .unwrap();
    b.forge.set_open(HOST, REPO, 5, false).unwrap();
    b.forge.comment(HOST, REPO, 5, "hi").unwrap();
    b.forge.reply_to_thread(HOST, REPO, 5, "1", "re").unwrap();
    b.forge
        .set_thread_resolved(HOST, REPO, 5, "1", true)
        .unwrap();
    b.forge
        .set_thread_resolved(HOST, REPO, 5, "1", false)
        .unwrap();
    b.forge
        .edit_pull_request(HOST, REPO, 5, Some("New"), None)
        .unwrap();
    b.forge
        .submit_review(
            HOST,
            REPO,
            5,
            "request-changes",
            "see notes",
            &[LineComment {
                path: "a.rs".into(),
                line: 7,
                start_line: None,
                side: "RIGHT",
                old_path: None,
                other_line: None,
                body: "fix".into(),
            }],
            None,
        )
        .unwrap();
    b.forge
        .request_reviewers(HOST, REPO, 5, &["bo".into()])
        .unwrap();
    let pr = b
        .forge
        .open_pull_request(HOST, REPO, "main", "feat", "T", "B", true)
        .unwrap();
    assert_eq!(pr.number, 5);
    let log = b.server.log();
    let body = |method: &str, suffix: &str| -> Value {
        let l = log
            .iter()
            .find(|l| l.method == method && l.target.ends_with(suffix))
            .unwrap();
        serde_json::from_str(&l.body).unwrap()
    };
    assert_eq!(
        body("POST", "/merge")["merge_strategy"],
        "rebase_fast_forward"
    );
    assert!(
        log.iter()
            .any(|l| l.method == "POST" && l.target.ends_with("/decline"))
    );
    assert_eq!(body("PUT", P)["title"], "New");
    assert!(
        log.iter()
            .any(|l| l.method == "POST" && l.target.ends_with("/request-changes"))
    );
    assert!(
        log.iter()
            .any(|l| l.method == "DELETE" && l.target.ends_with("/comments/1/resolve"))
    );
    let reply = log
        .iter()
        .filter(|l| l.target.ends_with("/comments"))
        .map(|l| l.body.clone())
        .collect::<Vec<_>>();
    assert!(
        reply.iter().any(|b| b.contains(r#""parent":{"id":1}"#)),
        "{reply:?}"
    );
    assert!(
        reply
            .iter()
            .any(|b| b.contains(r#""inline":{"path":"a.rs","to":7}"#))
    );
    // Bitbucket replaces the whole reviewer list: the PR's reviewer plus the new one.
    let put = log.iter().rfind(|l| l.method == "PUT").unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&put.body).unwrap()["reviewers"],
        json!([{ "uuid": "{2}" }, { "uuid": "{3}" }])
    );
    assert_eq!(body("POST", "/pullrequests")["draft"], true);
}

#[test]
fn what_bitbucket_cannot_do_is_refused_in_words() {
    let b = bb(routes(), &creds_token());
    let caps = b.forge.capabilities();
    assert!(!caps.reactions && !caps.labels && !caps.reopen && !caps.draft);
    let e = b.forge.set_open(HOST, REPO, 5, true).unwrap_err();
    assert!(e.contains("cannot reopen a declined"), "{e}");
    for e in [
        b.forge
            .set_labels(HOST, REPO, 5, &["x".into()], true)
            .unwrap_err(),
        b.forge.set_ready(HOST, REPO, 5, true).unwrap_err(),
        b.forge
            .set_reaction(HOST, REPO, 5, None, "+1", true, "tess")
            .unwrap_err(),
    ] {
        assert!(e.starts_with("Bitbucket does not support this"), "{e}");
    }
    let e = b.forge.pr_view(HOST, "no-slash", 5).unwrap_err();
    assert!(e.contains("workspace/repository"), "{e}");
    let e = b
        .forge
        .merge_pull_request(
            HOST,
            REPO,
            5,
            &MergeRequest {
                method: "merge".into(),
                auto: false,
                expected_head_sha: "ffffffff".into(),
                remove_agent_credits: false,
                stack: None,
            },
        )
        .unwrap_err();
    assert!(e.contains("The head is now"), "{e}");
    assert!(!b.server.log().iter().any(|l| l.target.ends_with("/merge")));
}

#[test]
fn statuses_carry_t3s_reasons_and_never_leave_the_api() {
    let b = bb(routes(), &creds_token());
    let e = b.forge.pr_view(HOST, REPO, 404).unwrap_err();
    assert_eq!(ForgeErrorReason::classify(&e), ForgeErrorReason::NotFound);
    let r = bb(
        json!([{ "path": "/user", "status": 429, "headers": { "retry-after": "9" } }]),
        &creds_token(),
    );
    let e = r.forge.login(HOST).unwrap_err();
    assert_eq!(
        ForgeErrorReason::classify(&e),
        ForgeErrorReason::RateLimited
    );
    assert!(e.contains("9 seconds"), "{e}");
    let out = bb(
        json!([{ "path": "/user", "status": 302, "headers": { "location": "https://evil.example/x" } }]),
        &creds_token(),
    );
    let e = out.forge.login(HOST).unwrap_err();
    assert!(e.contains("Redirected away"), "{e}");
    // A hop limit: three redirects are followed, the fourth is refused.
    let loop_routes =
        json!([{ "path": "/user", "status": 302, "headers": { "location": "/user" } }]);
    let l = bb(loop_routes, &creds_token());
    let e = l.forge.login(HOST).unwrap_err();
    assert!(e.contains("Too many redirects"), "{e}");
    assert_eq!(l.server.log().len(), 4);
}

/// Checks that link to pipelines 11 (failed) and 12 (still running), one that links to a run of
/// another commit, and one from another service.
fn pipeline_routes(storage: &str) -> Value {
    let link = |n: u64| format!("https://bitbucket.org/o/r/pipelines/results/{n}");
    let status = |key: &str, n: u64| {
        json!({ "key": key, "name": key, "state": "FAILED", "url": link(n),
            "commit": { "hash": "0000001aaaa" } })
    };
    let run = |state: &str, commit: &str| {
        json!({ "uuid": "{p}", "state": { "name": state }, "target": {
            "type": "pipeline_ref_target", "ref_type": "branch", "ref_name": "f1",
            "commit": { "hash": commit } } })
    };
    let step = |uuid: &str, name: &str, result: &str| {
        json!({ "uuid": uuid, "name": name, "started_on": "2026-12-01T00:00:00Z",
            "state": { "result": { "name": result } } })
    };
    let mut all = routes().as_array().unwrap().clone();
    all.retain(|r| !r["path"].as_str().unwrap().contains("statuses"));
    let steps = "/repositories/o/r/pipelines/%7Bp%7D/steps";
    all.extend(
        json!([
            { "path": format!("{P}/statuses*"), "body": { "values": [
                status("build", 11), status("lint", 11), status("slow", 12), status("forged", 13),
                { "key": "x", "name": "x", "state": "FAILED", "url": "https://ci.example/1" }] } },
            { "path": "/repositories/o/r/pipelines/11", "body": run("COMPLETED", "0000001AAAA") },
            { "path": "/repositories/o/r/pipelines/12", "body": run("IN_PROGRESS", "0000001aaaa") },
            { "path": "/repositories/o/r/pipelines/13", "body": run("COMPLETED", "0000002bbbb") },
            { "path": format!("{steps}?*"), "body": { "values": [
                step("{a}", "Install", "SUCCESSFUL"), step("{b}", "Test", "FAILED"),
                step("{c}", "Lint", "FAILED"), step("{d}", "Deploy", "NOT_RUN")] } },
            { "path": format!("{steps}/%7Bb%7D/log"), "status": 307,
              "headers": { "location": format!("{storage}/signed/b") } },
            { "path": format!("{steps}/%7Bc%7D/log"), "status": 404 },
            { "method": "POST", "path": "/repositories/o/r/pipelines/", "status": 201, "body": {} },
        ])
        .as_array()
        .unwrap()
        .clone(),
    );
    Value::Array(all)
}

/// T3 #58527.
#[test]
fn pipeline_logs_come_from_the_failed_steps_and_the_credential_stays_home() {
    let storage = MockServer::start(json!([
        { "path": "/signed/b", "text": "one\ntwo\nthree\nfour\n\n" }
    ]));
    let b = bb(pipeline_routes(&storage.base), &creds_token());
    let checks = check_refs(&b);
    let logs = b.forge.check_logs(HOST, REPO, &checks, 4).unwrap();
    let of = |name: &str| logs.iter().find(|l| l.name == name).unwrap();
    assert_eq!(of("build").log.as_deref(), Some("Step: Test\nthree\nfour"));
    assert!(of("build").truncated);
    assert_eq!(
        of("build").detail.as_deref(),
        Some("Lint: Bitbucket holds no log for this step.")
    );
    assert!(
        of("forged")
            .detail
            .as_deref()
            .unwrap()
            .contains("another commit")
    );
    assert!(of("x").detail.as_deref().unwrap().contains("does not link"));
    assert!(!storage.log().is_empty());
    assert!(storage.log().iter().all(|l| l.authorization.is_none()));
    // Without a credential nothing is asked.
    let none = bb(pipeline_routes(&storage.base), &Creds::default());
    assert!(none.forge.pr_view(HOST, REPO, 5).is_err());
}

fn check_refs(b: &Bb) -> Vec<CheckRef> {
    let view = b.forge.pr_view(HOST, REPO, 5).unwrap();
    view.checks
        .iter()
        .map(|c| CheckRef {
            name: c.name.clone(),
            url: c.url.clone(),
        })
        .collect()
}

#[test]
fn a_finished_pipeline_runs_again_once_for_all_its_checks() {
    let b = bb(pipeline_routes("http://127.0.0.1:9"), &creds_token());
    let checks = check_refs(&b);
    let reruns = b.forge.rerun_checks(HOST, REPO, &checks);
    let of = |name: &str| reruns.iter().find(|r| r.name == name).unwrap();
    assert!(of("build").rerun && of("lint").rerun);
    assert!(
        of("slow")
            .detail
            .as_deref()
            .unwrap()
            .contains("has not finished")
    );
    assert!(!of("forged").rerun && !of("x").rerun);
    let posts: Vec<_> = b
        .server
        .log()
        .into_iter()
        .filter(|l| l.method == "POST")
        .collect();
    assert_eq!(posts.len(), 1);
    let body: Value = serde_json::from_str(&posts[0].body).unwrap();
    assert_eq!(body["target"]["ref_name"], "f1");
    let denied = json!([{ "path": "/repositories/o/r/pipelines/11", "status": 403 }]);
    let mut all = denied.as_array().unwrap().clone();
    all.extend(
        pipeline_routes("http://127.0.0.1:9")
            .as_array()
            .unwrap()
            .clone(),
    );
    let b = bb(Value::Array(all), &creds_token());
    let checks = check_refs(&b);
    let logs = b.forge.check_logs(HOST, REPO, &checks[..1], 4).unwrap();
    assert!(
        logs[0]
            .detail
            .as_deref()
            .unwrap()
            .contains("read:pipeline:bitbucket")
    );
}
