//! Bitbucket Cloud's REST JSON as Ochre's neutral types (T3's `bitbucketPullRequestJson.ts`).

use serde_json::Value;

use crate::forge::generic::Cr;
use crate::forge::http::Resp;
use crate::forge::{ForgeError, ForgeErrorReason};
use crate::github::{CheckStatus, PrState, Remark, WatchCheck};
use crate::github_page::CommitRow;
use crate::github_pr::{ReviewThread, ThreadComment};
use crate::pr_page::{Actor, Mergeability};

pub(super) fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().trim().to_owned()
}

pub(super) fn trimmed(v: &Value) -> Option<String> {
    let t = text(v);
    (!t.is_empty()).then_some(t)
}

fn millis(v: &Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|d| d.timestamp_millis())
}

/// App accounts omit the nickname; the display name stands in.
pub(super) fn login(u: &Value) -> Option<String> {
    trimmed(&u["nickname"]).or_else(|| trimmed(&u["display_name"]))
}

pub(super) fn actor(u: &Value) -> Option<Actor> {
    Some(Actor {
        login: login(u)?,
        name: trimmed(&u["display_name"]),
        is_bot: false,
    })
}

/// The backslash is escaped first, or escaping the quote would only produce a literal
/// backslash followed by a live quote.
pub(super) fn literal(v: &str) -> String {
    v.replace('\\', "\\\\").replace('"', "\\\"")
}

pub(super) fn search_filter(q: &str) -> String {
    let l = literal(q);
    format!("(title ~ \"{l}\" OR description ~ \"{l}\")")
}

pub(super) fn author_filter(who: &str) -> String {
    let l = literal(who);
    format!("(author.nickname = \"{l}\" OR author.display_name = \"{l}\")")
}

pub(super) fn change_request(pr: &Value) -> Option<Cr> {
    let number = pr["id"].as_u64()?;
    let url = trimmed(&pr["links"]["html"]["href"])?;
    let mut cr = Cr::blank(number);
    cr.url = url;
    cr.title = text(&pr["title"]);
    cr.body = pr["description"].as_str().unwrap_or_default().to_owned();
    cr.author = actor(&pr["author"]);
    cr.state = match text(&pr["state"]).to_ascii_uppercase().as_str() {
        "MERGED" => PrState::Merged,
        "DECLINED" | "SUPERSEDED" => PrState::Closed,
        _ => PrState::Open,
    };
    cr.is_draft = pr["draft"].as_bool() == Some(true);
    cr.head_branch = trimmed(&pr["source"]["branch"]["name"])?;
    cr.base_branch = trimmed(&pr["destination"]["branch"]["name"])?;
    cr.head_sha = trimmed(&pr["source"]["commit"]["hash"]);
    cr.head_repository = trimmed(&pr["source"]["repository"]["full_name"]);
    cr.created_at = text(&pr["created_on"]);
    cr.updated_at = text(&pr["updated_on"]);
    cr.closed_at = trimmed(&pr["closed_on"]);
    cr.merged_at = cr.closed_at.clone().filter(|_| cr.state == PrState::Merged);
    cr.merged_by = (cr.state == PrState::Merged)
        .then(|| actor(&pr["closed_by"]))
        .flatten();
    cr.merge_commit_sha = trimmed(&pr["merge_commit"]["hash"]);
    cr.reviewers = pr["reviewers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(actor)
        .collect();
    cr.comment_count = pr["comment_count"].as_u64().unwrap_or(0);
    cr.mergeability = Mergeability::Unknown;
    let participants = pr["participants"].as_array().cloned().unwrap_or_default();
    cr.approvals = participants
        .iter()
        .filter(|p| p["approved"].as_bool() == Some(true))
        .count() as u64;
    cr.changes_requested = participants
        .iter()
        .any(|p| text(&p["state"]) == "changes_requested");
    Some(cr)
}

/// Each reviewer's vote, from the participants.
pub(super) fn verdicts(pr: &Value) -> Vec<(String, String)> {
    pr["participants"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let who = login(&p["user"])?;
            let state = text(&p["state"]);
            let outcome = if state == "changes_requested" {
                "changes-requested"
            } else if state == "approved" || p["approved"].as_bool() == Some(true) {
                "approved"
            } else {
                return None;
            };
            Some((who, outcome.to_owned()))
        })
        .collect()
}

fn build_status(state: &str) -> CheckStatus {
    match state.trim().to_ascii_uppercase().as_str() {
        "SUCCESSFUL" => CheckStatus::Success,
        "FAILED" => CheckStatus::Failure,
        "STOPPED" => CheckStatus::Cancelled,
        "INPROGRESS" => CheckStatus::Pending,
        _ => CheckStatus::Neutral,
    }
}

/// Build statuses as checks; reruns reuse a key, and the later entry wins.
pub(super) fn checks(rows: &[Value]) -> Vec<WatchCheck> {
    let mut kept: Vec<(String, WatchCheck)> = vec![];
    for s in rows {
        let Some(name) = trimmed(&s["name"]).or_else(|| trimmed(&s["key"])) else {
            continue;
        };
        let key = trimmed(&s["key"]).unwrap_or_else(|| name.clone());
        let check = WatchCheck {
            name,
            status: build_status(&text(&s["state"])),
            url: trimmed(&s["url"]),
            required: false,
            description: trimmed(&s["description"]),
        };
        match kept.iter_mut().find(|k| k.0 == key) {
            Some(k) => k.1 = check,
            None => kept.push((key, check)),
        }
    }
    let mut out: Vec<WatchCheck> = kept.into_iter().map(|k| k.1).collect();
    out.sort_by_key(|c| !matches!(c.status, CheckStatus::Failure | CheckStatus::Cancelled));
    out
}

/// The commit each status is on, by the status's link. Anyone who can post a status chooses its
/// link, but Bitbucket states the commit.
pub(super) fn check_commits(rows: &[Value]) -> Vec<(String, String)> {
    rows.iter()
        .filter_map(|s| Some((trimmed(&s["url"])?, trimmed(&s["commit"]["hash"])?)))
        .filter(|(_, sha)| {
            matches!(sha.len(), 7..=64) && sha.bytes().all(|b| b.is_ascii_hexdigit())
        })
        .collect()
}

/// A conversation comment; inline ones carry their file, deleted and pending ones are not shown.
pub(super) fn remark(c: &Value) -> Option<Remark> {
    if c["deleted"].as_bool() == Some(true) || c["pending"].as_bool() == Some(true) {
        return None;
    }
    Some(Remark {
        id: c["id"].as_u64()?.to_string(),
        author: login(&c["user"]),
        body: c["content"]["raw"].as_str().unwrap_or_default().to_owned(),
        created_at: millis(&c["created_on"])?,
        edited_at: millis(&c["updated_on"]).filter(|u| Some(*u) != millis(&c["created_on"])),
        path: trimmed(&c["inline"]["path"]),
        url: trimmed(&c["links"]["html"]["href"]),
        review_state: None,
    })
}

/// Inline comments grouped under their root comment as review threads.
pub(super) fn threads(comments: &[Value]) -> Vec<ReviewThread> {
    let by_id = |id: u64| comments.iter().find(|c| c["id"].as_u64() == Some(id));
    let root_of = |c: &Value| {
        let mut cur = c.clone();
        for _ in 0..comments.len() {
            match cur["parent"]["id"].as_u64().and_then(by_id) {
                Some(p) => cur = p.clone(),
                None => break,
            }
        }
        cur
    };
    let mut out: Vec<(u64, ReviewThread)> = vec![];
    for c in comments {
        if c["deleted"].as_bool() == Some(true) {
            continue;
        }
        let root = root_of(c);
        let (Some(root_id), Some(path)) = (root["id"].as_u64(), trimmed(&root["inline"]["path"]))
        else {
            continue;
        };
        let comment = ThreadComment {
            id: c["id"].as_u64(),
            author: login(&c["user"]),
            body: c["content"]["raw"].as_str().unwrap_or_default().to_owned(),
            created_at: text(&c["created_on"]),
        };
        match out.iter_mut().find(|(id, _)| *id == root_id) {
            Some((_, t)) => t.comments.push(comment),
            None => {
                let inline = &root["inline"];
                let line = if inline["to"].is_null() {
                    inline["from"].as_u64()
                } else {
                    inline["to"].as_u64()
                };
                out.push((
                    root_id,
                    ReviewThread {
                        id: root_id.to_string(),
                        path,
                        line: line.filter(|l| *l > 0),
                        is_resolved: !root["resolution"].is_null(),
                        is_outdated: inline["outdated"].as_bool() == Some(true),
                        comments: vec![comment],
                        next_comments_cursor: None,
                    },
                ));
            }
        }
    }
    out.into_iter()
        .map(|(_, mut t)| {
            t.comments.sort_by(|a, b| a.created_at.cmp(&b.created_at));
            t
        })
        .collect()
}

pub(super) fn commit(c: &Value) -> CommitRow {
    CommitRow {
        sha: text(&c["hash"]),
        headline: c["message"]
            .as_str()
            .and_then(|m| m.lines().next())
            .unwrap_or_default()
            .to_owned(),
        committed_at: text(&c["date"]),
        author: actor(&c["author"]["user"]).or_else(|| {
            trimmed(&c["author"]["raw"]).map(|raw| Actor {
                login: raw.split('<').next().unwrap_or(&raw).trim().to_owned(),
                name: None,
                is_bot: false,
            })
        }),
    }
}

/// A refused call as T3 words it.
pub(super) fn status_error(resp: &Resp) -> ForgeError {
    let body = resp.json();
    let message = trimmed(&body["error"]["message"]).or_else(|| trimmed(&body["error"]["detail"]));
    match resp.status {
        401 => ForgeError::new(
            ForgeErrorReason::Unauthenticated,
            crate::forge::BITBUCKET_UNAUTHENTICATED,
        ),
        403 => ForgeError::new(
            ForgeErrorReason::Forbidden,
            format!(
                "Bitbucket denied access (HTTP 403: Forbidden). {}",
                message.unwrap_or_default()
            )
            .trim_end()
            .to_owned(),
        ),
        404 => ForgeError::new(
            ForgeErrorReason::NotFound,
            "Bitbucket repository or pull request was not found.",
        ),
        429 => ForgeError::new(
            ForgeErrorReason::RateLimited,
            match resp.retry_after {
                Some(s) => format!("Bitbucket API rate limit exceeded. Retry in {s} seconds."),
                None => "Bitbucket API rate limit exceeded.".to_owned(),
            },
        ),
        s => ForgeError::failed(match message {
            Some(m) => format!("Bitbucket returned HTTP {s}: {m}"),
            None => format!("Bitbucket returned HTTP {s}."),
        }),
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use serde_json::json;

    fn pr() -> Value {
        json!({
            "id": 5, "title": "Add x", "description": "Body", "state": "OPEN", "draft": true,
            "author": { "nickname": "tess", "display_name": "Tess", "uuid": "{1}" },
            "source": { "branch": { "name": "f1" }, "commit": { "hash": "abc" }, "repository": { "full_name": "o/r" } },
            "destination": { "branch": { "name": "main" } },
            "created_on": "2026-12-01T00:00:00.000000+00:00", "updated_on": "2026-12-02T00:00:00.000000+00:00",
            "reviewers": [{ "nickname": "al", "uuid": "{2}" }],
            "participants": [{ "user": { "nickname": "al" }, "approved": true, "state": "approved" }],
            "links": { "html": { "href": "https://bitbucket.org/o/r/pull-requests/5" } },
        })
    }

    #[test]
    fn a_pull_request_reads_state_draft_and_votes() {
        let cr = change_request(&pr()).unwrap();
        assert_eq!((cr.number, cr.is_draft, cr.state), (5, true, PrState::Open));
        assert_eq!(
            (cr.head_branch.as_str(), cr.base_branch.as_str()),
            ("f1", "main")
        );
        assert_eq!(cr.head_sha.as_deref(), Some("abc"));
        assert_eq!(cr.author.as_ref().unwrap().login, "tess");
        assert_eq!(cr.approvals, 1);
        assert_eq!(verdicts(&pr()), [("al".to_owned(), "approved".to_owned())]);
        for (state, want) in [
            ("MERGED", PrState::Merged),
            ("DECLINED", PrState::Closed),
            ("SUPERSEDED", PrState::Closed),
        ] {
            let mut p = pr();
            p["state"] = json!(state);
            assert_eq!(change_request(&p).unwrap().state, want);
        }
    }

    #[test]
    fn filters_escape_the_backslash_before_the_quote() {
        assert_eq!(literal(r#"a\"b"#), r#"a\\\"b"#);
        assert_eq!(
            author_filter("x"),
            "(author.nickname = \"x\" OR author.display_name = \"x\")"
        );
        assert!(search_filter("fix").starts_with("(title ~ \"fix\" OR"));
    }

    #[test]
    fn statuses_become_checks_and_the_later_run_of_a_key_wins() {
        let rows = [
            json!({ "key": "build", "name": "Build", "state": "FAILED", "url": "u1" }),
            json!({ "key": "build", "name": "Build", "state": "SUCCESSFUL", "url": "u2" }),
            json!({ "key": "lint", "name": "Lint", "state": "STOPPED" }),
            json!({ "key": "x", "name": "X", "state": "INPROGRESS" }),
            json!({ "key": "y", "name": "Y", "state": "WHATEVER" }),
        ];
        let c = checks(&rows);
        let by = |n: &str| c.iter().find(|c| c.name == n).unwrap().status;
        assert_eq!(by("Build"), CheckStatus::Success);
        assert_eq!(by("Lint"), CheckStatus::Cancelled);
        assert_eq!(by("X"), CheckStatus::Pending);
        assert_eq!(by("Y"), CheckStatus::Neutral);
        assert_eq!(c[0].name, "Lint", "stopped sorts first");
    }

    #[test]
    fn inline_comments_group_under_their_root() {
        let rows = [
            json!({ "id": 1, "content": { "raw": "why?" }, "user": { "nickname": "al" }, "created_on": "2026-12-01T00:00:00+00:00",
                "inline": { "path": "a.rs", "to": 7, "from": null }, "resolution": { "type": "x" } }),
            json!({ "id": 2, "content": { "raw": "because" }, "user": { "nickname": "tess" }, "created_on": "2026-12-01T01:00:00+00:00", "parent": { "id": 1 } }),
            json!({ "id": 3, "content": { "raw": "plain" }, "user": { "nickname": "al" }, "created_on": "2026-12-01T02:00:00+00:00" }),
            json!({ "id": 4, "content": { "raw": "gone" }, "deleted": true, "created_on": "2026-12-01T03:00:00+00:00" }),
        ];
        let t = threads(&rows);
        assert_eq!(t.len(), 1);
        assert_eq!(
            (t[0].id.as_str(), t[0].path.as_str(), t[0].line),
            ("1", "a.rs", Some(7))
        );
        assert!(t[0].is_resolved);
        assert_eq!(t[0].comments.len(), 2);
        let remarks: Vec<_> = rows.iter().filter_map(remark).collect();
        assert_eq!(remarks.len(), 3, "the deleted comment is not shown");
        assert_eq!(remarks[0].path.as_deref(), Some("a.rs"));
    }

    #[test]
    fn statuses_word_their_reasons() {
        let r = |status, body: &str| Resp {
            status,
            body: body.as_bytes().to_vec(),
            ..Default::default()
        };
        assert_eq!(
            status_error(&r(401, "")).reason,
            ForgeErrorReason::Unauthenticated
        );
        assert_eq!(status_error(&r(404, "")).reason, ForgeErrorReason::NotFound);
        let e = status_error(&r(500, r#"{"error":{"message":"boom"}}"#));
        assert_eq!(e.message, "Bitbucket returned HTTP 500: boom");
        assert_eq!(
            ForgeErrorReason::classify(&status_error(&r(403, "")).message),
            ForgeErrorReason::Forbidden
        );
    }
}
