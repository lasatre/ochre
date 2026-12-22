//! One set of scenarios, run against every host: the GitHub forge over `ochre-fake-gh` and the
//! GitLab forge over `ochre-fake-glab`, both through the `Forge` seam. Each host seeds its fake
//! in its own shape and answers the same assertions.
#![expect(clippy::unwrap_used, reason = "tests")]

use std::path::PathBuf;

use ochre_engine::forge::{Forge, GitHubForge, GitLabForge};
use ochre_engine::github::{CheckStatus, Gh, PrState};
use ochre_engine::github_pr::{CheckRef, MergeRequest, checks_summary};
use serde_json::{Value, json};

struct Host {
    forge: Box<dyn Forge>,
    host: &'static str,
    repo: &'static str,
    dir: ochre_testdir::TempDir,
    state_file: &'static str,
}

impl Host {
    fn github() -> Self {
        let dir = ochre_testdir::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let host = Self {
            forge: Box::new(GitHubForge(Gh {
                binary: Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-gh"))),
                cwd: dir.path().to_path_buf(),
            })),
            host: "github.com",
            repo: "o/r",
            dir,
            state_file: ".git/ochre-fake-gh.json",
        };
        host.set(json!({
            "pulls": [{
                "number": 1, "title": "Add x", "body": "Body",
                "html_url": "https://github.com/o/r/pull/1",
                "base": { "ref": "main" }, "head": { "ref": "f1", "sha": "0000001aaaa" },
                "state": "open", "merged_at": null, "draft": false, "user": { "login": "tester" },
                "updated_at": "2026-12-01T00:00:00Z",
                "labels": [{ "name": "bug" }],
                "review_threads": [{
                    "id": "T1", "path": "a.rs", "line": 7, "isResolved": false, "isOutdated": false,
                    "comments": [{ "author": { "login": "reviewer" }, "body": "remark 0", "createdAt": "2026-12-01T00:00:00Z" }],
                }],
            }],
            "check_runs": [
                { "name": "build", "status": "completed", "conclusion": "success", "html_url": "https://github.com/o/r/actions/runs/5/job/10" },
                { "name": "lint", "status": "completed", "conclusion": "failure", "html_url": "https://github.com/o/r/actions/runs/5/job/11" },
            ],
            "jobs": {
                "10": { "run_id": 5, "conclusion": "success", "log": "ok\n" },
                "11": { "run_id": 5, "conclusion": "failure", "log": "l1\nl2\nl3\nl4\n" },
            },
            "known_users": ["alice"],
            "repo_labels": ["bug", "ci"],
        }));
        host
    }

    fn gitlab() -> Self {
        let dir = ochre_testdir::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let host = Self {
            forge: Box::new(GitLabForge::new(
                Some(PathBuf::from(env!("CARGO_BIN_EXE_ochre-fake-glab"))),
                dir.path().to_path_buf(),
            )),
            host: "gitlab.com",
            repo: "o/r",
            dir,
            state_file: ".git/ochre-fake-glab.json",
        };
        host.set(json!({
            "user": "tester",
            "users": [{ "id": 2, "username": "alice" }],
            "projects": { "o/r": { "id": 7, "default_branch": "main", "access_level": 40,
                "labels": [{ "name": "bug", "color": "#d73a4a" }, { "name": "ci", "color": "#0e8a16" }],
                "members": [{ "id": 2, "username": "alice" }] } },
            "merge_requests": [{
                "project": "o/r", "iid": 1, "title": "Add x", "description": "Body",
                "web_url": "https://gitlab.com/o/r/-/merge_requests/1",
                "source_branch": "f1", "target_branch": "main", "sha": "0000001aaaa",
                "state": "opened", "draft": false, "author": { "id": 1, "username": "tester" },
                "updated_at": "2026-12-01T00:00:00Z", "labels": ["bug"], "reviewers": [],
                "head_pipeline": { "id": 11, "status": "failed" },
                "discussions": [{ "id": "T1", "notes": [{
                    "id": 5, "body": "remark 0", "author": { "username": "reviewer" },
                    "created_at": "2026-12-01T00:00:00Z", "resolvable": true, "resolved": false,
                    "position": { "new_path": "a.rs", "new_line": 7 } }] }],
            }],
            "pipelines": { "11": { "jobs": [
                { "id": 10, "name": "build", "status": "success", "stage": "build", "web_url": "https://gitlab.com/o/r/-/jobs/10" },
                { "id": 11, "name": "lint", "status": "failed", "stage": "test", "web_url": "https://gitlab.com/o/r/-/jobs/11" },
            ] } },
            "jobs": { "11": { "trace": "l1\nl2\nl3\nl4\n" }, "10": { "trace": "ok\n" } },
        }));
        host
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join(self.state_file)
    }

    fn set(&self, state: Value) {
        std::fs::write(self.path(), state.to_string()).unwrap();
    }

    fn state(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.path()).unwrap()).unwrap()
    }

    /// The names on the first pull request, in the fake's own shape.
    fn label_names(&self) -> Vec<String> {
        let state = self.state();
        let list = state["pulls"][0]["labels"]
            .as_array()
            .or_else(|| state["merge_requests"][0]["labels"].as_array())
            .unwrap();
        list.iter()
            .map(|l| {
                l["name"]
                    .as_str()
                    .or_else(|| l.as_str())
                    .unwrap()
                    .to_owned()
            })
            .collect()
    }

    fn failing(&self) -> Vec<CheckRef> {
        self.forge
            .pr_view(self.host, self.repo, 1)
            .unwrap()
            .checks
            .into_iter()
            .filter(|c| c.status == CheckStatus::Failure)
            .map(|c| CheckRef {
                name: c.name,
                url: c.url,
            })
            .collect()
    }
}

fn each(scenario: impl Fn(&Host)) {
    for host in [Host::github(), Host::gitlab()] {
        scenario(&host);
    }
}

#[test]
fn a_view_summarizes_state_author_head_and_checks() {
    each(|h| {
        let v = h.forge.pr_view(h.host, h.repo, 1).unwrap();
        assert_eq!(
            (v.title.as_str(), v.state, v.is_draft),
            ("Add x", PrState::Open, false),
            "{:?}",
            h.forge.kind()
        );
        assert_eq!(v.author.as_deref(), Some("tester"));
        assert_eq!(v.head_sha.as_deref(), Some("0000001aaaa"));
        assert_eq!(
            (v.head_branch.as_str(), v.base_branch.as_str()),
            ("f1", "main")
        );
        assert_eq!(
            checks_summary(&v.checks, v.checks_incomplete),
            json!({ "passed": 1, "pending": 0, "failed": ["lint"] })
        );
        let rows = h
            .forge
            .search_pull_requests(h.host, h.repo, "open", "all", None, 30, None)
            .unwrap()
            .rows;
        assert_eq!(rows.iter().map(|r| r.number).collect::<Vec<_>>(), [1]);
    });
}

#[test]
fn the_branchs_request_is_found_and_new_ones_open_as_drafts() {
    each(|h| {
        let found = h.forge.pull_requests(h.host, h.repo, "o:f1", true).unwrap();
        assert_eq!(found[0].number, 1);
        assert!(
            h.forge
                .pull_requests(h.host, h.repo, "o:nope", true)
                .unwrap()
                .is_empty()
        );
        let pr = h
            .forge
            .open_pull_request(h.host, h.repo, "main", "feat", "Draft it", "Text", true)
            .unwrap();
        assert!(
            pr.is_draft && pr.state == PrState::Open,
            "{:?}",
            h.forge.kind()
        );
        let again = h
            .forge
            .pull_requests(h.host, h.repo, "o:feat", true)
            .unwrap();
        assert_eq!(again[0].number, pr.number);
        assert_eq!(
            h.forge
                .default_branch(h.host, h.repo)
                .unwrap()
                .as_deref()
                .unwrap_or("main"),
            "main"
        );
    });
}

#[test]
fn review_threads_reply_and_resolve() {
    each(|h| {
        let (threads, truncated) = h.forge.review_threads(h.host, h.repo, 1).unwrap();
        assert!(!truncated);
        assert_eq!(threads.len(), 1);
        let t = &threads[0];
        assert_eq!(
            (t.path.as_str(), t.line, t.is_resolved),
            ("a.rs", Some(7), false)
        );
        let id = t.id.clone();
        h.forge
            .reply_to_thread(h.host, h.repo, 1, &id, "Fixed.")
            .unwrap();
        let after = h.forge.review_threads(h.host, h.repo, 1).unwrap().0;
        assert_eq!(after[0].comments.last().unwrap().body, "Fixed.");
        h.forge
            .set_thread_resolved(h.host, h.repo, 1, &id, true)
            .unwrap();
        assert!(h.forge.review_threads(h.host, h.repo, 1).unwrap().0[0].is_resolved);
        h.forge
            .set_thread_resolved(h.host, h.repo, 1, &id, false)
            .unwrap();
        assert!(!h.forge.review_threads(h.host, h.repo, 1).unwrap().0[0].is_resolved);
        assert!(
            h.forge
                .reply_to_thread(h.host, h.repo, 1, &id, "  ")
                .unwrap_err()
                .contains("empty")
        );
        assert!(
            h.forge
                .reply_to_thread(h.host, h.repo, 1, "elsewhere:nothing", "x")
                .is_err()
        );
    });
}

#[test]
fn edits_labels_drafts_closing_and_comments_reach_the_host() {
    each(|h| {
        let (host, repo) = (h.host, h.repo);
        h.forge
            .edit_pull_request(host, repo, 1, Some("New title"), Some("New body"))
            .unwrap();
        assert_eq!(h.forge.pr_view(host, repo, 1).unwrap().title, "New title");
        assert_eq!(h.forge.pr_view(host, repo, 1).unwrap().body, "New body");
        h.forge
            .set_labels(host, repo, 1, &["ci".into()], true)
            .unwrap();
        h.forge
            .set_labels(host, repo, 1, &["bug".into()], false)
            .unwrap();
        assert_eq!(h.label_names(), ["ci"], "{:?}", h.forge.kind());
        let known: Vec<String> = h
            .forge
            .repo_labels(host, repo)
            .unwrap_or_default()
            .into_iter()
            .map(|l| l.0)
            .collect();
        assert!(known.contains(&"bug".to_owned()), "{known:?}");

        h.forge.set_ready(host, repo, 1, false).unwrap();
        assert!(h.forge.pr_view(host, repo, 1).unwrap().is_draft);
        h.forge.set_ready(host, repo, 1, true).unwrap();
        let v = h.forge.pr_view(host, repo, 1).unwrap();
        assert!(
            !v.is_draft && v.title == "New title",
            "{} {:?}",
            v.title,
            h.forge.kind()
        );
        h.forge.set_open(host, repo, 1, false).unwrap();
        assert_eq!(
            h.forge.pr_view(host, repo, 1).unwrap().state,
            PrState::Closed
        );
        h.forge.set_open(host, repo, 1, true).unwrap();
        assert_eq!(h.forge.pr_view(host, repo, 1).unwrap().state, PrState::Open);
        h.forge.comment(host, repo, 1, "Thanks!").unwrap();
        let said = h.forge.conversation_capped(host, repo, 1).unwrap().0;
        assert!(
            said.iter().any(|r| r.body == "Thanks!"),
            "{:?}",
            h.forge.kind()
        );
    });
}

#[test]
fn a_merge_is_pinned_to_the_head() {
    each(|h| {
        let ask = |expected: &str| MergeRequest {
            method: "squash".into(),
            auto: false,
            expected_head_sha: expected.into(),
            remove_agent_credits: false,
            stack: None,
        };
        let err = h
            .forge
            .merge_pull_request(h.host, h.repo, 1, &ask("deadbeef"))
            .unwrap_err();
        assert!(
            err.starts_with("The head is now 0000001aaaa, not deadbeef."),
            "{err}"
        );
        assert_eq!(
            h.forge.pr_view(h.host, h.repo, 1).unwrap().state,
            PrState::Open
        );
        let err = h
            .forge
            .merge_pull_request(
                h.host,
                h.repo,
                1,
                &MergeRequest {
                    method: "fast-forward".into(),
                    ..ask("0000001aaaa")
                },
            )
            .unwrap_err();
        assert_eq!(
            err,
            "This host cannot merge with the fast-forward strategy."
        );
        h.forge
            .merge_pull_request(h.host, h.repo, 1, &ask("0000001aaaa"))
            .unwrap();
        assert_eq!(
            h.forge.pr_view(h.host, h.repo, 1).unwrap().state,
            PrState::Merged,
            "{:?}",
            h.forge.kind()
        );
    });
}

#[test]
fn check_logs_end_with_the_last_lines_and_rerun_by_job() {
    each(|h| {
        let failing = h.failing();
        assert_eq!(failing.len(), 1);
        let logs = h.forge.check_logs(h.host, h.repo, &failing, 2).unwrap();
        assert_eq!(logs[0].log.as_deref(), Some("l3\nl4"));
        assert!(logs[0].truncated);
        let outside = [CheckRef {
            name: "external".into(),
            url: Some("https://ci.example.com/b/1".into()),
        }];
        let logs = h.forge.check_logs(h.host, h.repo, &outside, 2).unwrap();
        assert!(logs[0].log.is_none() && logs[0].detail.is_some());
        let reruns = h.forge.rerun_checks(h.host, h.repo, &failing);
        assert!(reruns[0].rerun, "{:?}", reruns[0].detail);
        let reruns = h.forge.rerun_checks(h.host, h.repo, &outside);
        assert!(!reruns[0].rerun);
    });
}

#[test]
fn capabilities_follow_the_host() {
    let (gh, gl) = (Host::github(), Host::gitlab());
    assert!(gh.forge.capabilities().stacks && !gl.forge.capabilities().stacks);
    assert!(gh.forge.capabilities().request_changes && !gl.forge.capabilities().request_changes);
    let err = gl
        .forge
        .approve_workflows(gl.host, gl.repo, 1, "x")
        .unwrap_err();
    assert!(err.contains("GitLab does not support"), "{err}");
}
