//! GitLab's REST JSON as Ochre's neutral types (T3's `gitLabMergeRequestJson.ts`). Pure: no
//! process, so the shapes are testable from fixtures.

use serde_json::Value;

use crate::github::{CheckStatus, PrState, PullRequest, Remark, WatchCheck};
use crate::github_pr::{ReviewThread, ThreadComment};
use crate::pr_page::{Actor, Label, Mergeability};

pub(crate) fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

pub(crate) fn millis(v: &Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|d| d.timestamp_millis())
}

/// A GitLab user as an actor; bots are project and group access tokens (`*_bot_*`) or users
/// flagged `bot`.
pub(crate) fn actor(v: &Value) -> Option<Actor> {
    let login = v["username"].as_str().filter(|l| !l.is_empty())?.to_owned();
    let is_bot = v["bot"].as_bool() == Some(true)
        || login.starts_with("project_") && login.contains("_bot")
        || login.starts_with("group_") && login.contains("_bot");
    Some(Actor {
        login,
        name: v["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .map(str::to_owned),
        is_bot,
    })
}

pub(crate) fn state_of(v: &Value) -> PrState {
    if v["merged_at"].is_string() || v["state"].as_str() == Some("merged") {
        PrState::Merged
    } else if matches!(v["state"].as_str(), Some("closed" | "locked")) {
        PrState::Closed
    } else {
        PrState::Open
    }
}

pub(crate) fn is_draft(v: &Value) -> bool {
    v["draft"]
        .as_bool()
        .or_else(|| v["work_in_progress"].as_bool())
        == Some(true)
}

/// Labels come as names, or as objects when asked with `with_labels_details`.
pub(crate) fn labels(v: &Value) -> Vec<Label> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| {
            let (name, color) = match l {
                Value::String(n) => (n.as_str(), None),
                _ => (l["name"].as_str()?, l["color"].as_str()),
            };
            let name = name.trim();
            (!name.is_empty()).then(|| Label {
                name: name.to_owned(),
                color: color.map(|c| c.trim_start_matches('#').to_owned()),
            })
        })
        .collect()
}

/// A conflicted merge request is conflicting even while GitLab still checks; a check in flight
/// is unknown.
pub(crate) fn mergeability(v: &Value) -> Mergeability {
    let detailed = v["detailed_merge_status"].as_str();
    if v["has_conflicts"].as_bool() == Some(true) || detailed == Some("conflict") {
        return Mergeability::Conflicting;
    }
    let status = v["merge_status"].as_str();
    if matches!(detailed, Some("checking" | "unchecked" | "preparing"))
        || (detailed.is_none()
            && matches!(
                status,
                Some("checking" | "unchecked" | "cannot_be_merged_recheck")
            ))
    {
        Mergeability::Unknown
    } else if detailed.is_none() && status == Some("cannot_be_merged") {
        Mergeability::Conflicting
    } else {
        Mergeability::Mergeable
    }
}

/// GitLab says a rebase is needed through `detailed_merge_status` (`need_rebase`), which stays
/// while CI runs or passes.
pub(crate) fn rebase_required(v: &Value) -> Option<bool> {
    v["detailed_merge_status"]
        .as_str()
        .map(|s| s == "need_rebase")
}

pub(crate) fn head_sha(v: &Value) -> Option<String> {
    v["sha"]
        .as_str()
        .or_else(|| v["diff_refs"]["head_sha"].as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// A merge request as the git actions control shows it.
pub(crate) fn pull_request(v: &Value) -> Option<PullRequest> {
    let state = state_of(v);
    Some(PullRequest {
        number: v["iid"].as_u64()?,
        title: text(&v["title"]),
        url: text(&v["web_url"]),
        base_ref: text(&v["target_branch"]),
        head_ref: text(&v["source_branch"]),
        state,
        is_draft: is_draft(v),
        head_sha: head_sha(v).unwrap_or_default(),
        closed_at: match state {
            PrState::Merged => millis(&v["merged_at"]).or_else(|| millis(&v["closed_at"])),
            PrState::Closed => millis(&v["closed_at"]).or_else(|| millis(&v["updated_at"])),
            PrState::Open => None,
        },
    })
}

/// A CI job as a check (pipelines are the checks of a merge request).
pub(crate) fn check_status(status: &str, allow_failure: bool) -> CheckStatus {
    match status {
        "success" => CheckStatus::Success,
        // GitLab passes a pipeline "with warnings" when such a job failed or was cancelled.
        "failed" | "canceled" | "canceling" if allow_failure => CheckStatus::Neutral,
        "failed" => CheckStatus::Failure,
        "canceled" | "canceling" => CheckStatus::Cancelled,
        "manual" => CheckStatus::ActionRequired,
        "skipped" => CheckStatus::Skipped,
        _ => CheckStatus::Pending,
    }
}

pub(crate) fn job_check(job: &Value) -> Option<WatchCheck> {
    let name = job["name"].as_str().filter(|n| !n.is_empty())?;
    let allow = job["allow_failure"].as_bool() == Some(true);
    Some(WatchCheck {
        name: name.to_owned(),
        status: check_status(job["status"].as_str().unwrap_or("created"), allow),
        url: job["web_url"].as_str().map(str::to_owned),
        required: !allow,
        description: job["stage"].as_str().map(|s| format!("stage {s}")),
    })
}

/// The job id in a job URL (`.../-/jobs/123`).
pub(crate) fn job_id(url: &str) -> Option<u64> {
    url.split("/-/jobs/")
        .nth(1)?
        .split(['/', '?', '#'])
        .next()?
        .parse()
        .ok()
}

/// A pipeline's overall state for the list row.
pub(crate) fn pipeline_state(status: Option<&str>) -> Option<&'static str> {
    match status? {
        "success" => Some("passing"),
        "failed" => Some("failing"),
        "canceled" | "canceling" | "skipped" | "manual" => None,
        _ => Some("pending"),
    }
}

/// Added and removed lines of one file's diff text.
pub(crate) fn diff_counts(diff: &str) -> (u64, u64) {
    let (mut add, mut del) = (0, 0);
    for line in diff.lines() {
        if line.starts_with("+++") || line.starts_with("---") {
            continue;
        }
        if line.starts_with('+') {
            add += 1;
        } else if line.starts_with('-') {
            del += 1;
        }
    }
    (add, del)
}

/// A thread id names its merge request, since GitLab discussions are not global:
/// `group/project!12:<discussion id>`.
pub(crate) fn thread_id(repo: &str, number: u64, discussion: &str) -> String {
    format!("{repo}!{number}:{discussion}")
}

/// `(repository, number, discussion id)` of a thread id from [`thread_id`].
pub(crate) fn parse_thread_id(id: &str) -> Option<(&str, u64, &str)> {
    let (head, discussion) = id.rsplit_once(':')?;
    let (repo, number) = head.rsplit_once('!')?;
    Some((repo, number.parse().ok()?, discussion))
}

fn thread_comment(n: &Value) -> ThreadComment {
    ThreadComment {
        id: n["id"].as_u64(),
        author: n["author"]["username"].as_str().map(str::to_owned),
        body: text(&n["body"]),
        created_at: text(&n["created_at"]),
    }
}

/// A discussion on the diff (or any resolvable one) as a review thread; plain conversation
/// discussions and system notes are not threads.
pub(crate) fn review_thread(repo: &str, number: u64, d: &Value) -> Option<ReviewThread> {
    let notes: Vec<&Value> = d["notes"]
        .as_array()?
        .iter()
        .filter(|n| n["system"].as_bool() != Some(true))
        .collect();
    let first = notes.first()?;
    let positioned = first["position"].is_object();
    if !positioned && first["resolvable"].as_bool() != Some(true) {
        return None;
    }
    let position = &first["position"];
    let line = position["new_line"]
        .as_u64()
        .or_else(|| position["old_line"].as_u64());
    let resolved = !notes.is_empty()
        && notes
            .iter()
            .filter(|n| n["resolvable"].as_bool() == Some(true))
            .all(|n| n["resolved"].as_bool() == Some(true))
        && notes
            .iter()
            .any(|n| n["resolvable"].as_bool() == Some(true));
    Some(ReviewThread {
        id: thread_id(repo, number, d["id"].as_str()?),
        path: position["new_path"]
            .as_str()
            .or_else(|| position["old_path"].as_str())
            .unwrap_or_default()
            .to_owned(),
        line,
        is_resolved: resolved,
        // A note moved off its line loses its new position.
        is_outdated: positioned && position["new_line"].is_null() && position["old_line"].is_null(),
        comments: notes.iter().map(|n| thread_comment(n)).collect(),
        next_comments_cursor: None,
    })
}

/// A note as a comment on the merge request (T3's `PullRequestComment`); system notes are not.
pub(crate) fn remark(note: &Value, url: &str) -> Option<Remark> {
    if note["system"].as_bool() == Some(true) {
        return None;
    }
    let id = note["id"].as_u64()?;
    let created = millis(&note["created_at"])?;
    let updated = millis(&note["updated_at"]);
    Some(Remark {
        id: id.to_string(),
        author: note["author"]["username"].as_str().map(str::to_owned),
        body: text(&note["body"]),
        created_at: created,
        edited_at: updated.filter(|u| *u > created),
        path: note["position"]["new_path"].as_str().map(str::to_owned),
        url: Some(format!("{url}#note_{id}")),
        review_state: None,
    })
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use serde_json::json;

    fn mr(extra: Value) -> Value {
        let mut base = json!({
            "iid": 1,
            "title": "Add the merge requests page",
            "web_url": "https://gitlab.com/acme/web/-/merge_requests/1",
            "source_branch": "feat/page",
            "target_branch": "main",
            "created_at": "2026-07-01T00:00:00Z",
            "updated_at": "2026-07-02T00:00:00Z",
        });
        for (k, v) in extra.as_object().cloned().unwrap_or_default() {
            base[k] = v;
        }
        base
    }

    #[test]
    fn a_merge_request_reads_as_a_change_request() {
        let v = mr(json!({
            "iid": 42, "state": "opened", "draft": false, "sha": "abc1234",
            "author": { "username": "bilal", "name": "Bilal" },
        }));
        let pr = pull_request(&v).unwrap();
        assert_eq!(
            (
                pr.number,
                pr.state,
                pr.is_draft,
                pr.head_ref.as_str(),
                pr.base_ref.as_str()
            ),
            (42, PrState::Open, false, "feat/page", "main")
        );
        assert_eq!(pr.head_sha, "abc1234");
        assert_eq!(actor(&v["author"]).unwrap().name.as_deref(), Some("Bilal"));
    }

    #[test]
    fn a_merged_timestamp_is_merged_whatever_the_state_says() {
        let v = mr(json!({ "state": "opened", "merged_at": "2026-07-03T00:00:00Z" }));
        assert_eq!(state_of(&v), PrState::Merged);
        assert_eq!(state_of(&mr(json!({ "state": "locked" }))), PrState::Closed);
        assert!(is_draft(&mr(json!({ "work_in_progress": true }))));
        assert_eq!(pull_request(&v).unwrap().closed_at, Some(1_783_036_800_000));
    }

    #[test]
    fn a_job_allowed_to_fail_does_not_fail_the_checks() {
        for status in ["failed", "canceled", "canceling"] {
            assert_eq!(check_status(status, true), CheckStatus::Neutral, "{status}");
        }
        assert_eq!(check_status("canceled", false), CheckStatus::Cancelled);
        assert_eq!(check_status("success", true), CheckStatus::Success);
    }

    #[test]
    fn labels_come_as_names_or_objects() {
        let l = labels(&json!(["backend", "  ", { "name": "bug", "color": "#E24329" }]));
        assert_eq!(
            l,
            vec![
                Label {
                    name: "backend".into(),
                    color: None
                },
                Label {
                    name: "bug".into(),
                    color: Some("E24329".into())
                }
            ]
        );
    }

    #[test]
    fn a_conflicted_request_is_conflicting_while_the_check_is_pending() {
        assert_eq!(
            mergeability(&mr(
                json!({ "merge_status": "checking", "has_conflicts": true })
            )),
            Mergeability::Conflicting
        );
        assert_eq!(
            mergeability(&mr(json!({ "merge_status": "checking" }))),
            Mergeability::Unknown
        );
        assert_eq!(
            mergeability(&mr(json!({ "detailed_merge_status": "mergeable" }))),
            Mergeability::Mergeable
        );
        // A required rebase survives CI running or passing.
        for status in ["running", "success"] {
            let v = mr(
                json!({ "detailed_merge_status": "need_rebase", "head_pipeline": { "status": status } }),
            );
            assert_eq!(rebase_required(&v), Some(true));
        }
    }

    #[test]
    fn jobs_are_checks() {
        let ok = job_check(&json!({ "name": "build", "status": "success", "web_url": "https://gitlab.com/a/b/-/jobs/9" })).unwrap();
        assert_eq!((ok.status, ok.required), (CheckStatus::Success, true));
        assert_eq!(job_id(ok.url.as_deref().unwrap()), Some(9));
        let soft = job_check(&json!({ "name": "lint", "status": "failed", "allow_failure": true }))
            .unwrap();
        assert_eq!((soft.status, soft.required), (CheckStatus::Neutral, false));
        assert_eq!(check_status("manual", false), CheckStatus::ActionRequired);
        assert_eq!(check_status("running", false), CheckStatus::Pending);
        assert_eq!(check_status("canceled", false), CheckStatus::Cancelled);
        assert_eq!(pipeline_state(Some("failed")), Some("failing"));
        assert_eq!(pipeline_state(Some("running")), Some("pending"));
    }

    #[test]
    fn diffs_count_added_and_removed_lines() {
        assert_eq!(diff_counts("@@ -1,2 +1,2 @@\n a\n-b\n+c\n+d\n"), (2, 1));
    }

    #[test]
    fn discussions_become_threads_and_notes_remarks() {
        let d = json!({
            "id": "abc123",
            "notes": [
                { "id": 5, "body": "Rename this", "author": { "username": "julius" }, "created_at": "2026-07-01T00:00:00Z",
                  "resolvable": true, "resolved": true,
                  "position": { "new_path": "src/a.rs", "new_line": 12 } },
                { "id": 6, "body": "Done", "author": { "username": "bilal" }, "created_at": "2026-07-01T01:00:00Z",
                  "resolvable": true, "resolved": true },
            ]
        });
        let t = review_thread("acme/web", 3, &d).unwrap();
        assert_eq!(t.id, "acme/web!3:abc123");
        assert_eq!(parse_thread_id(&t.id), Some(("acme/web", 3, "abc123")));
        assert_eq!(
            (t.path.as_str(), t.line, t.is_resolved, t.comments.len()),
            ("src/a.rs", Some(12), true, 2)
        );
        let plain = json!({ "id": "x", "notes": [{ "id": 1, "body": "hi", "resolvable": false }] });
        assert!(review_thread("acme/web", 3, &plain).is_none());
        let sys = json!({ "id": 2, "system": true, "body": "added 1 commit", "created_at": "2026-07-01T00:00:00Z" });
        assert!(remark(&sys, "u").is_none());
        let note = json!({ "id": 7, "body": "ok", "author": { "username": "a" },
            "created_at": "2026-07-01T00:00:00Z", "updated_at": "2026-07-01T00:05:00Z" });
        let r = remark(&note, "https://gitlab.com/a/b/-/merge_requests/1").unwrap();
        assert_eq!(
            r.url.as_deref(),
            Some("https://gitlab.com/a/b/-/merge_requests/1#note_7")
        );
        assert!(r.edited_at.is_some());
    }

    #[test]
    fn bots_are_access_tokens() {
        assert!(
            actor(&json!({ "username": "project_12_bot_ab" }))
                .unwrap()
                .is_bot
        );
        assert!(!actor(&json!({ "username": "bilal" })).unwrap().is_bot);
    }
}
