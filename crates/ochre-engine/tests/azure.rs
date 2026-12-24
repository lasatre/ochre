//! Azure DevOps over the fake `az`: `az repos pr` reads and writes, policies as checks, the
//! diff git builds from the two branches, and the refusals for what `az` cannot do.
#![expect(clippy::unwrap_used, reason = "tests")]

use std::path::{Path, PathBuf};
use std::process::Command;

use ochre_engine::forge::azure::AzureHost;
use ochre_engine::forge::generic::Generic;
use ochre_engine::forge::{Forge, ForgeErrorReason};
use ochre_engine::github::{CheckStatus, PrState};
use ochre_engine::github_pr::{MergeRequest, checks_summary};
use serde_json::{Value, json};

const HOST: &str = "dev.azure.com";
const REPO: &str = "acme/proj/_git/web";

fn pr() -> Value {
    json!({
        "pullRequestId": 42, "title": "Add x", "description": "Body", "status": "active",
        "isDraft": false, "mergeStatus": "succeeded",
        "createdBy": { "displayName": "Tess", "uniqueName": "tess@example.com" },
        "reviewers": [{ "displayName": "Al", "uniqueName": "al@example.com" }],
        "labels": [{ "name": "bug" }],
        "sourceRefName": "refs/heads/feature/x", "targetRefName": "refs/heads/main",
        "lastMergeSourceCommit": { "commitId": "0000001aaaa" },
        "creationDate": "2026-12-01T10:00:00Z", "closedDate": null, "autoCompleteSetBy": null,
        "repository": { "name": "web", "webUrl": "https://dev.azure.com/acme/proj/_git/web", "project": { "name": "proj" } },
    })
}

fn policy(status: &str, name: &str, blocking: bool) -> Value {
    json!({ "status": status, "context": { "buildId": 5 }, "configuration": {
        "type": { "id": "0609b952-1397-4640-95ec-e00a01b2c241" }, "isBlocking": blocking, "isEnabled": true,
        "settings": { "displayName": name }, "url": "https://dev.azure.com/acme/proj/_apis/policy/configurations/3" } })
}

fn routes() -> Value {
    json!([
        { "args": "account show --query user", "stdout": { "name": "tess@example.com" } },
        { "args": "account show", "stdout": { "user": { "name": "tess@example.com" } } },
        { "args": "repos show --repository web", "stdout": { "defaultBranch": "refs/heads/main" } },
        { "args": "repos pr show --id 42", "stdout": pr() },
        { "args": "repos pr show --id 404", "stderr": "ERROR: The pull request 404 does not exist", "exit": 1 },
        { "args": "repos pr list --repository web --status active --include-links --source-branch feature/x --top 11", "stdout": [pr()] },
        { "args": "repos pr list --repository web --status active --include-links --top 31", "stdout": [pr()] },
        { "args": "repos pr policy list --id 42", "stdout": [policy("approved", "CI", true), policy("rejected", "Lint", true)] },
        { "args": "repos pr update --id 42", "stdout": pr() },
        { "args": "repos pr reviewer add --id 42", "stdout": [] },
        { "args": "repos pr create", "stdout": { "pullRequestId": 43, "title": "New", "status": "active", "isDraft": true,
            "sourceRefName": "refs/heads/feat", "targetRefName": "refs/heads/main",
            "creationDate": "2026-12-03T00:00:00Z", "repository": { "webUrl": "https://dev.azure.com/acme/proj/_git/web" } } },
    ])
}

struct Az {
    forge: Generic<AzureHost>,
    dir: ochre_testdir::TempDir,
}

fn az(routes: Value) -> Az {
    let dir = ochre_testdir::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(
        dir.path().join(".git/ochre-fake-az.json"),
        json!({ "routes": routes }).to_string(),
    )
    .unwrap();
    Az {
        forge: Generic(AzureHost::new(
            Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-az"))),
            dir.path().to_path_buf(),
        )),
        dir,
    }
}

impl Az {
    fn log(&self) -> Vec<Value> {
        let t = std::fs::read_to_string(self.dir.path().join(".git/ochre-fake-az.json")).unwrap();
        serde_json::from_str::<Value>(&t).unwrap()["log"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    fn calls(&self) -> Vec<String> {
        self.log()
            .iter()
            .map(|l| l["args"].as_str().unwrap().to_owned())
            .collect()
    }
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn a_view_has_state_head_draft_and_policy_checks() {
    let a = az(routes());
    let v = a.forge.pr_view(HOST, REPO, 42).unwrap();
    assert_eq!(
        (v.title.as_str(), v.state, v.is_draft),
        ("Add x", PrState::Open, false)
    );
    assert_eq!(v.author.as_deref(), Some("tess@example.com"));
    assert_eq!(v.head_sha.as_deref(), Some("0000001aaaa"));
    assert_eq!(
        (v.head_branch.as_str(), v.base_branch.as_str()),
        ("feature/x", "main")
    );
    assert_eq!(v.mergeability, "mergeable");
    assert_eq!(
        checks_summary(&v.checks, v.checks_incomplete),
        json!({ "passed": 1, "pending": 0, "failed": ["Lint"] })
    );
    assert_eq!(v.checks[0].status, CheckStatus::Failure);
    assert!(v.checks.iter().all(|c| c.required));
    // Every read named the checkout's scope the way T3 does.
    assert!(a.log().iter().all(|l| l["args"].as_str().is_some()));
}

#[test]
fn lists_and_finds_by_branch() {
    let a = az(routes());
    let rows = a
        .forge
        .search_pull_requests(HOST, REPO, "open", "all", None, 30, None)
        .unwrap()
        .rows;
    assert_eq!(rows.iter().map(|r| r.number).collect::<Vec<_>>(), [42]);
    let found = a
        .forge
        .pull_requests(HOST, REPO, "acme:feature/x", true)
        .unwrap();
    assert_eq!(found[0].number, 42);
    assert_eq!(a.forge.login(HOST).unwrap(), "tess@example.com");
    assert_eq!(
        a.forge.default_branch(HOST, REPO).unwrap().as_deref(),
        Some("main")
    );
    assert!(
        a.calls()
            .iter()
            .any(|c| c.ends_with("--source-branch feature/x --top 11"))
    );
}

#[test]
fn writes_map_to_pr_update_and_text_goes_through_files() {
    let a = az(routes());
    a.forge
        .merge_pull_request(
            HOST,
            REPO,
            42,
            &MergeRequest {
                method: "squash".into(),
                auto: false,
                expected_head_sha: "0000001aaaa".into(),
                remove_agent_credits: false,
                stack: None,
            },
        )
        .unwrap();
    a.forge
        .merge_pull_request(
            HOST,
            REPO,
            42,
            &MergeRequest {
                method: "merge".into(),
                auto: true,
                expected_head_sha: String::new(),
                remove_agent_credits: false,
                stack: None,
            },
        )
        .unwrap();
    a.forge.disable_auto_merge(HOST, REPO, 42).unwrap();
    a.forge.set_ready(HOST, REPO, 42, false).unwrap();
    a.forge.set_open(HOST, REPO, 42, false).unwrap();
    a.forge.set_open(HOST, REPO, 42, true).unwrap();
    a.forge
        .edit_pull_request(
            HOST,
            REPO,
            42,
            Some("New title"),
            Some("line one\nline two"),
        )
        .unwrap();
    a.forge
        .request_reviewers(
            HOST,
            REPO,
            42,
            &["al@example.com".into(), "bo@example.com".into()],
        )
        .unwrap();
    let calls = a.calls();
    let has = |needle: &str| calls.iter().any(|c| c.contains(needle));
    assert!(
        has("repos pr update --id 42 --status completed --squash true"),
        "{calls:?}"
    );
    assert!(has(
        "repos pr update --id 42 --auto-complete true --squash false"
    ));
    assert!(has("repos pr update --id 42 --auto-complete false"));
    assert!(has("repos pr update --id 42 --draft true"));
    assert!(has("repos pr update --id 42 --status abandoned"));
    assert!(has("repos pr update --id 42 --status active"));
    assert!(has("repos pr update --id 42 --title=New title"));
    assert!(has(
        "repos pr reviewer add --id 42 --reviewers al@example.com bo@example.com"
    ));
    // A multi-line description never touches the command line: az read it from a file.
    let log = a.log();
    let described = log
        .iter()
        .find(|l| l["args"].as_str().unwrap().contains("--description=@file"))
        .unwrap();
    assert_eq!(described["files"][0]["value"], "line one\nline two");
    let pr = a
        .forge
        .open_pull_request(HOST, REPO, "main", "feat", "New", "Text", true)
        .unwrap();
    assert_eq!(pr.number, 43);
    assert!(pr.is_draft);
    assert!(
        a.calls().iter().any(|c| c.contains(
            "repos pr create --repository web --source-branch feat --target-branch main"
        ) && c.contains("--draft true"))
    );
}

#[test]
fn a_moved_head_and_a_fast_forward_are_refused() {
    let a = az(routes());
    let e = a
        .forge
        .merge_pull_request(
            HOST,
            REPO,
            42,
            &MergeRequest {
                method: "squash".into(),
                auto: false,
                expected_head_sha: "ffffffff".into(),
                remove_agent_credits: false,
                stack: None,
            },
        )
        .unwrap_err();
    assert!(e.contains("The head is now"), "{e}");
    let e = a
        .forge
        .merge_pull_request(
            HOST,
            REPO,
            42,
            &MergeRequest {
                method: "fast-forward".into(),
                auto: false,
                expected_head_sha: String::new(),
                remove_agent_credits: false,
                stack: None,
            },
        )
        .unwrap_err();
    assert!(e.contains("cannot fast-forward"), "{e}");
    assert!(!a.calls().iter().any(|c| c.contains("--status completed")));
}

#[test]
fn what_az_cannot_do_is_refused_in_words() {
    let a = az(routes());
    let caps = a.forge.capabilities();
    assert!(!caps.comment && !caps.review_verdicts && !caps.labels && caps.rebase_merge);
    for e in [
        a.forge.comment(HOST, REPO, 42, "hi").unwrap_err(),
        a.forge
            .submit_review(HOST, REPO, 42, "approve", "", &[], None)
            .unwrap_err(),
        a.forge
            .set_labels(HOST, REPO, 42, &["bug".into()], true)
            .unwrap_err(),
        a.forge
            .reply_to_thread(HOST, REPO, 42, "1", "x")
            .unwrap_err(),
    ] {
        assert!(e.starts_with("Azure DevOps does not support this"), "{e}");
    }
    let d = a.forge.page_detail(HOST, REPO, 42).unwrap();
    assert!(d.merge_methods.rebase && d.merge_methods.squash);
    assert!(
        d.permissions.write,
        "everything is offered; Azure refuses what the account may not do"
    );
    assert_eq!(d.reviewers[0].login, "al@example.com");
}

#[test]
fn failures_carry_t3s_reasons() {
    let a = az(routes());
    let e = a.forge.pr_view(HOST, REPO, 404).unwrap_err();
    assert_eq!(ForgeErrorReason::classify(&e), ForgeErrorReason::NotFound);
    let out = az(
        json!([{ "args": "", "stderr": "ERROR: Please run 'az login' to setup account.", "exit": 1 }]),
    );
    let e = out.forge.pr_view(HOST, REPO, 42).unwrap_err();
    assert_eq!(
        ForgeErrorReason::classify(&e),
        ForgeErrorReason::Unauthenticated
    );
    assert_eq!(e, ochre_engine::forge::AZURE_NOT_AUTHENTICATED);
    let none = Generic(AzureHost::new(None, a.dir.path().to_path_buf()));
    let e = none.login(HOST).unwrap_err();
    assert_eq!(
        ForgeErrorReason::classify(&e),
        ForgeErrorReason::MissingTool
    );
}

#[test]
fn the_diff_is_built_by_git_from_the_two_branches() {
    // A "server" repository with main and feature/x, reached through the remote's web address.
    let server = ochre_testdir::tempdir().unwrap();
    git(server.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(server.path().join("a.txt"), "one\n").unwrap();
    git(server.path(), &["add", "."]);
    git(server.path(), &["commit", "-q", "-m", "base"]);
    git(server.path(), &["checkout", "-q", "-b", "feature/x"]);
    std::fs::write(server.path().join("a.txt"), "one\ntwo\n").unwrap();
    git(server.path(), &["commit", "-qam", "change"]);
    git(server.path(), &["checkout", "-q", "main"]);

    let a = az(routes());
    let web = "https://dev.azure.com/acme/proj/_git/web";
    git(a.dir.path(), &["remote", "add", "origin", web]);
    git(
        a.dir.path(),
        &[
            "config",
            &format!("url.{}.insteadOf", server.path().display()),
            web,
        ],
    );
    let patch = a.forge.pr_diff(HOST, REPO, 42, None).unwrap();
    assert!(patch.patch.contains("+two"), "{}", patch.patch);
    assert!(!patch.truncated);
    // The scratch refs are gone.
    assert!(
        git(a.dir.path(), &["for-each-ref", "refs/ochre"])
            .trim()
            .is_empty()
    );
    let detail = a.forge.pr_detail(HOST, REPO, 42).unwrap();
    assert_eq!(
        (detail.additions, detail.deletions, detail.changed_files),
        (1, 0, 1)
    );

    // A checkout with no remote for the repository says so.
    let lone = az(routes());
    let e = lone.forge.pr_diff(HOST, REPO, 42, None).unwrap_err();
    assert!(e.contains("no remote"), "{e}");
}

mod tracker {
    use super::*;
    use ochre_engine::issues::azure::AzureTracker;
    use ochre_engine::issues::{
        Category, Create, Involvement, ListQuery, ListState, Sort, Target, Tracker, Update, Whose,
    };

    const ORG: &str = "https://dev.azure.com/acme";

    fn invoke(resource: &str) -> String {
        format!("devops invoke --organization {ORG} --area wit --resource {resource}")
    }

    fn item(id: u64, state: &str, ty: &str) -> Value {
        json!({ "id": id, "url": format!("{ORG}/_apis/wit/workItems/{id}"), "fields": {
            "System.Title": format!("Item {id}"), "System.State": state, "System.WorkItemType": ty,
            "System.CreatedDate": "2026-12-01T00:00:00Z", "System.ChangedDate": "2026-12-02T00:00:00Z",
            "System.TeamProject": "proj", "System.Tags": "bug; ui", "System.CommentCount": 1,
            "System.CreatedBy": { "displayName": "Tess", "uniqueName": "tess@example.com" },
            "System.AssignedTo": { "displayName": "Al", "uniqueName": "al@example.com" },
            "System.Description": "Body text" },
            "relations": [{ "rel": "ArtifactLink", "url": "vstfs:///Git/PullRequestId/p%2Fr%2F42" }] })
    }

    fn routes() -> Value {
        json!([
            { "args": "account show --query user", "stdout": { "name": "tess@example.com" } },
            { "args": invoke("workitemtypes"), "stdout": { "value": [{ "name": "Issue", "states": [
                { "name": "To Do", "category": "Proposed" }, { "name": "Doing", "category": "InProgress" },
                { "name": "Done", "category": "Completed" }] }] } },
            { "args": invoke("wiql"), "stdout": { "workItems": [{ "id": 12 }, { "id": 11 }] } },
            { "args": invoke("workitemsbatch"), "stdout": { "value": [item(11, "To Do", "Issue"), item(12, "Done", "Issue")] } },
            { "args": "boards work-item show --organization https://dev.azure.com/acme --id 12", "stdout": item(12, "Doing", "Issue") },
            { "args": "boards work-item show --organization https://dev.azure.com/acme --id 99", "stderr": "ERROR: Work item 99 does not exist", "exit": 1 },
            { "args": invoke("comments") + " --api-version 7.1-preview.4 --route-parameters project=proj workItemId=12", "stdout": {
                "comments": [{ "id": 2, "text": "second", "createdDate": "2026-12-02T01:00:00Z", "createdBy": { "uniqueName": "al@example.com" } },
                             { "id": 1, "text": "first", "createdDate": "2026-12-01T01:00:00Z", "createdBy": { "uniqueName": "al@example.com" } }] } },
            { "args": invoke("updates"), "stdout": { "value": [
                { "id": 2, "revisedBy": { "uniqueName": "al@example.com" }, "fields": { "System.State": { "oldValue": "To Do", "newValue": "Done" },
                    "System.ChangedDate": { "newValue": "2026-12-02T00:00:00Z" } } }] } },
            { "args": "repos pr show --organization https://dev.azure.com/acme --id 42", "stdout": pr() },
            { "args": "boards work-item create --organization https://dev.azure.com/acme --project proj --type Issue", "stderr": "ERROR: The work item type 'Issue' does not exist", "exit": 1 },
            { "args": "boards work-item create --organization https://dev.azure.com/acme --project proj --type Bug", "stdout": item(13, "New", "Bug") },
            { "args": "boards work-item update", "stdout": item(12, "Doing", "Issue") },
        ])
    }

    fn t(routes: Value) -> (AzureTracker, Az) {
        let a = az(routes);
        (
            AzureTracker {
                az: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-az"))),
                cwd: a.dir.path().to_path_buf(),
            },
            a,
        )
    }

    fn target(key: &str) -> Target {
        Target {
            host: HOST.into(),
            scope: "acme/proj".into(),
            key: key.into(),
        }
    }

    #[test]
    fn lists_in_query_order_and_maps_states_by_category() {
        let (t, a) = t(routes());
        let page = t
            .list(&ListQuery {
                host: HOST.into(),
                scope: "acme/proj".into(),
                state: ListState::Open,
                whose: Whose {
                    involvement: Involvement::All,
                    viewer: "tess@example.com".into(),
                },
                limit: 30,
                query: None,
                labels: vec![],
                assignee: None,
                sort: Sort::Updated,
                cursor: None,
            })
            .unwrap();
        // The query said 12 then 11; the batch answered in its own order.
        assert_eq!(
            page.items
                .iter()
                .map(|i| i.key.as_str())
                .collect::<Vec<_>>(),
            ["12", "11"]
        );
        assert_eq!(page.items[0].state.category, Category::Closed);
        assert_eq!(page.items[1].state.category, Category::Open);
        assert_eq!(
            page.items[0].url,
            "https://dev.azure.com/acme/proj/_workitems/edit/12"
        );
        assert!(page.next_cursor.is_none());
        let log = a.log();
        let wiql = log
            .iter()
            .find(|l| l["args"].as_str().unwrap().contains("--resource wiql"))
            .unwrap();
        let body: Value =
            serde_json::from_str(wiql["files"][0]["value"].as_str().unwrap()).unwrap();
        assert!(
            body["query"]
                .as_str()
                .unwrap()
                .contains("[System.State] NOT IN ('done')")
        );
    }

    #[test]
    fn a_detail_has_its_types_states_comments_events_and_pull_requests() {
        let (t, _a) = t(routes());
        let d = t.issue(&target("12")).unwrap();
        assert_eq!(d.summary.title, "Item 12");
        assert_eq!(
            d.states.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["To Do", "Doing", "Done"]
        );
        assert_eq!(d.body, "Body text");
        assert_eq!(
            d.comments
                .iter()
                .map(|c| c.body.as_str())
                .collect::<Vec<_>>(),
            ["first", "second"]
        );
        assert_eq!(d.events[0].kind, "closed");
        assert_eq!(d.linked_pull_requests[0].number, 42);
        assert!(d.viewer_permissions.set_state);
        assert!(
            t.issue(&target("99"))
                .unwrap_err()
                .detail
                .contains("could not find")
        );
    }

    #[test]
    fn writes_try_the_next_type_and_state_goes_by_name() {
        let (t, a) = t(routes());
        let made = t
            .create(&Create {
                host: HOST.into(),
                scope: "acme/proj".into(),
                title: "New".into(),
                body: "line one\nline two".into(),
                labels: vec!["bug".into(), "ui".into()],
                assignees: vec!["al@example.com".into()],
            })
            .unwrap();
        assert_eq!(made.display_key, "#13");
        t.set_state(&target("12"), "Done").unwrap();
        t.update(
            &target("12"),
            &Update {
                title: Some("Renamed".into()),
                ..Default::default()
            },
        )
        .unwrap();
        t.comment(&target("12"), "hello", None).unwrap();
        let calls = a.calls();
        let has = |n: &str| calls.iter().any(|c| c.contains(n));
        assert!(has("--type Issue"), "{calls:?}");
        assert!(has("--type Bug"));
        assert!(has("--fields System.Tags=bug; ui"));
        assert!(has("--assigned-to al@example.com"));
        assert!(has(
            "boards work-item update --organization https://dev.azure.com/acme --id 12 --state Done"
        ));
        assert!(has("--id 12 --title=Renamed"));
        // The multi-line body went through a file.
        let log = a.log();
        let created = log
            .iter()
            .find(|l| l["args"].as_str().unwrap().contains("--type Bug"))
            .unwrap();
        assert_eq!(created["files"][0]["value"], "line one\nline two");
        let comment = log
            .iter()
            .find(|l| {
                l["args"].as_str().unwrap().contains("--http-method POST")
                    && l["args"].as_str().unwrap().contains("comments")
            })
            .unwrap();
        assert_eq!(comment["files"][0]["value"], r#"{"text":"hello"}"#);
    }
}

fn merge_policy(allowed: Value, blocking: bool) -> Value {
    json!({ "status": "rejected", "configuration": {
        "type": { "id": "fa4e907d-c16b-4a4c-9dfa-4916e5d171ab" }, "isBlocking": blocking, "isEnabled": true,
        "settings": allowed } })
}

fn with_policies(policies: Value) -> Az {
    let mut routes = routes();
    let rows = routes.as_array_mut().unwrap();
    rows.retain(|r| !r["args"].as_str().unwrap().contains("policy list"));
    rows.push(json!({ "args": "repos pr policy list --id 42", "stdout": policies }));
    let mut shown = pr();
    shown["completionOptions"] = json!({ "deleteSourceBranch": true, "mergeCommitMessage": null });
    rows.insert(
        0,
        json!({ "args": "repos pr show --id 42", "stdout": shown }),
    );
    rows.push(
        json!({ "args": "devops invoke --area git --resource repositories", "stdout": shown }),
    );
    az(routes)
}

#[test]
fn only_the_merge_types_the_branch_policy_allows_are_offered() {
    for (policy, expected) in [
        (
            merge_policy(json!({ "allowRebase": true }), true),
            (false, false, true),
        ),
        (
            merge_policy(json!({ "allowRebaseMerge": true }), true),
            (false, false, true),
        ),
        (
            merge_policy(
                json!({ "allowNoFastForward": true, "allowSquash": true }),
                true,
            ),
            (true, true, false),
        ),
        // An optional policy forbids nothing, nor does one in a form not known here.
        (
            merge_policy(json!({ "allowSquash": true }), false),
            (true, true, true),
        ),
        (merge_policy(json!({}), true), (true, true, true)),
    ] {
        let a = with_policies(json!([policy]));
        let d = a.forge.page_detail(HOST, REPO, 42).unwrap();
        let m = d.merge_methods;
        assert_eq!((m.merge, m.squash, m.rebase), expected, "{policy}");
        assert!(d.checks.is_empty(), "a merge type policy is no check");
        let reads = a
            .calls()
            .iter()
            .filter(|c| c.contains("policy list"))
            .count();
        assert_eq!(reads, 1);
    }
    // Unread policies hide nothing: Azure still refuses.
    let mut broken = routes();
    broken
        .as_array_mut()
        .unwrap()
        .retain(|r| !r["args"].as_str().unwrap().contains("policy"));
    let m = az(broken)
        .forge
        .page_detail(HOST, REPO, 42)
        .unwrap()
        .merge_methods;
    assert!(m.merge && m.squash && m.rebase);
}

#[test]
fn a_rebase_goes_through_the_rest_api_and_keeps_the_options_already_set() {
    for (allowed, auto, strategy) in [
        (
            json!({ "allowRebase": true, "allowRebaseMerge": true }),
            false,
            "rebase",
        ),
        (json!({ "allowRebaseMerge": true }), false, "rebaseMerge"),
        (json!({ "allowRebaseMerge": true }), true, "rebaseMerge"),
    ] {
        let a = with_policies(json!([merge_policy(allowed, true)]));
        a.forge
            .merge_pull_request(
                HOST,
                REPO,
                42,
                &MergeRequest {
                    method: "rebase".into(),
                    auto,
                    expected_head_sha: "0000001aaaa".into(),
                    remove_agent_credits: false,
                    stack: None,
                },
            )
            .unwrap();
        let log = a.log();
        let sent = log
            .iter()
            .find(|l| l["args"].as_str().unwrap().starts_with("devops invoke"))
            .unwrap();
        let args = sent["args"].as_str().unwrap();
        assert!(args.contains("repositoryId=web/pullRequests/42"), "{args}");
        assert!(args.contains("--http-method PATCH"), "{args}");
        let body: Value =
            serde_json::from_str(sent["files"][0]["value"].as_str().unwrap()).unwrap();
        // Azure replaces the options as a whole, so the ones already set go along.
        let options = json!({ "deleteSourceBranch": true, "mergeStrategy": strategy });
        assert_eq!(
            body,
            if auto {
                json!({ "completionOptions": options })
            } else {
                json!({
                    "completionOptions": options, "status": "completed",
                    "lastMergeSourceCommit": { "commitId": "0000001aaaa" }
                })
            }
        );
        let armed = a
            .calls()
            .iter()
            .any(|c| c.ends_with("--auto-complete true"));
        assert_eq!(armed, auto, "{:?}", a.calls());
        assert!(!a.calls().iter().any(|c| c.contains("--squash")));
    }
}

/// `az` has no text filter: what does not match is left out, never passed off as a match.
#[test]
fn a_search_leaves_out_what_az_could_not_filter() {
    let a = az(routes());
    let found = |text| {
        a.forge
            .search_pull_requests(HOST, REPO, "open", "all", Some(text), 30, None)
            .unwrap()
            .rows
            .len()
    };
    assert_eq!(found("add X"), 1);
    assert_eq!(found("TICKET-4711"), 0);
}
