//! Forgejo's REST JSON as Ochre's neutral types (T3's `forgejoPullRequestJson.ts` and
//! `forgejoRequiredChecks.ts`). Pure, so the shapes are tested from fixtures.

use serde_json::Value;

use crate::github::{CheckStatus, PrState, Remark, WatchCheck};
use crate::github_page::CommitRow;
use crate::github_pr::{ReviewThread, ThreadComment};
use crate::pr_page::{Actor, Label, Mergeability};

use crate::forge::generic::Cr;

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

fn millis(v: &Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|d| d.timestamp_millis())
}

pub(super) fn actor(v: &Value) -> Option<Actor> {
    let login = v["login"].as_str().filter(|l| !l.is_empty())?.to_owned();
    Some(Actor {
        login,
        name: v["full_name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .map(str::to_owned),
        is_bot: false,
    })
}

/// The head branch; a deleted one leaves `refs/pull/N/head` and the branch name in the label.
fn head_branch(pr: &Value) -> String {
    let head = &pr["head"];
    let reference = text(&head["ref"]);
    let label = head["label"].as_str().unwrap_or_default();
    if reference.starts_with("refs/pull/")
        && !label.is_empty()
        && head["repo"].is_object()
        && pr["flow"].as_i64().unwrap_or(0) == 0
    {
        return label.rsplit_once(':').map_or(label, |(_, b)| b).to_owned();
    }
    reference
}

pub(super) fn change_request(pr: &Value) -> Option<Cr> {
    let number = pr["number"].as_u64()?;
    let title = text(&pr["title"]);
    let merged = pr["merged"].as_bool() == Some(true);
    let mut cr = Cr::blank(number);
    cr.url = text(&pr["html_url"]);
    cr.author = actor(&pr["user"]);
    cr.state = if merged {
        PrState::Merged
    } else if pr["state"].as_str() == Some("closed") {
        PrState::Closed
    } else {
        PrState::Open
    };
    cr.is_draft = pr["draft"].as_bool().unwrap_or_else(|| {
        let t = title.to_ascii_uppercase();
        t.starts_with("[WIP]") || t.starts_with("WIP:")
    });
    cr.title = title;
    cr.body = text(&pr["body"]);
    cr.base_branch = text(&pr["base"]["ref"]);
    cr.head_branch = head_branch(pr);
    cr.head_repository = pr["head"]["repo"]["full_name"].as_str().map(str::to_owned);
    cr.head_sha = pr["head"]["sha"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    // A false value also covers drafts and unfinished or failed conflict checks.
    cr.mergeability = if pr["mergeable"].as_bool() == Some(true) {
        Mergeability::Mergeable
    } else {
        Mergeability::Unknown
    };
    cr.additions = pr["additions"].as_u64().unwrap_or(0);
    cr.deletions = pr["deletions"].as_u64().unwrap_or(0);
    cr.changed_files = pr["changed_files"].as_u64().unwrap_or(0);
    cr.comment_count = pr["comments"].as_u64().unwrap_or(0);
    cr.created_at = text(&pr["created_at"]);
    cr.updated_at = text(&pr["updated_at"]);
    cr.closed_at = pr["closed_at"].as_str().map(str::to_owned);
    cr.merged_at = pr["merged_at"].as_str().map(str::to_owned);
    cr.merged_by = actor(&pr["merged_by"]);
    cr.merge_commit_sha = pr["merge_commit_sha"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    cr.reviewers = pr["requested_reviewers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(actor)
        .collect();
    cr.labels = pr["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| {
            Some(Label {
                name: l["name"].as_str()?.to_owned(),
                color: l["color"]
                    .as_str()
                    .map(|c| c.trim_start_matches('#').to_owned()),
            })
        })
        .collect();
    // The branch's merge base against the base commit says how far behind it is.
    if let (Some(mb), Some(base)) = (pr["merge_base"].as_str(), pr["base"]["sha"].as_str())
        && !mb.is_empty()
    {
        cr.rebase_required = Some(mb != base);
    }
    Some(cr)
}

/// A timeline's last scheduled-merge event says whether auto-merge is on.
pub(super) fn auto_merge_scheduled(events: &[Value]) -> Option<bool> {
    for e in events.iter().rev() {
        match e["type"].as_str() {
            Some("pull_scheduled_merge") => return Some(true),
            Some("pull_cancel_scheduled_merge") => return Some(false),
            _ => {}
        }
    }
    Some(false)
}

/// Forgejo Actions reports a job that did not run as `skipped`, and `warning` is finished
/// without being a pass; only `pending` and states Ochre does not know hold a watch open.
fn check_status(state: &str) -> CheckStatus {
    match state {
        "success" => CheckStatus::Success,
        "failure" | "error" => CheckStatus::Failure,
        "skipped" => CheckStatus::Skipped,
        "warning" => CheckStatus::Neutral,
        _ => CheckStatus::Pending,
    }
}

/// Commit statuses as checks: the newest status of each context.
pub(super) fn checks(statuses: &[Value], pr_url: &str) -> Vec<WatchCheck> {
    let mut kept: Vec<(String, i64, u64, WatchCheck)> = vec![];
    for s in statuses {
        let name = s["context"]
            .as_str()
            .filter(|c| !c.is_empty())
            .unwrap_or("check")
            .to_owned();
        let at = millis(&s["updated_at"]).unwrap_or(0);
        let id = s["id"].as_u64().unwrap_or(0);
        let check = WatchCheck {
            name: name.clone(),
            status: check_status(s["status"].as_str().unwrap_or("pending")),
            url: s["target_url"]
                .as_str()
                .filter(|u| !u.is_empty())
                .map(|u| absolute(u, pr_url)),
            required: false,
            description: s["description"]
                .as_str()
                .filter(|d| !d.is_empty())
                .map(str::to_owned),
        };
        match kept.iter_mut().find(|k| k.0 == name) {
            Some(k) if (at, id) >= (k.1, k.2) => *k = (name, at, id, check),
            Some(_) => {}
            None => kept.push((name, at, id, check)),
        }
    }
    let mut out: Vec<WatchCheck> = kept.into_iter().map(|k| k.3).collect();
    out.sort_by_key(|c| !matches!(c.status, CheckStatus::Failure | CheckStatus::Cancelled));
    out
}

fn absolute(target: &str, base: &str) -> String {
    url::Url::parse(base)
        .and_then(|b| b.join(target))
        .map_or_else(|_| target.to_owned(), |u| u.to_string())
}

/// A piece of a required check's pattern.
#[derive(Clone, Debug)]
enum Glob {
    Any,
    Star,
    /// One character of these ranges, or one outside them.
    Class(bool, Vec<(char, char)>),
    Alternatives(Vec<Vec<Glob>>),
}

/// Why a pattern matches nothing: Forgejo skips one that does not compile, and Ochre does not
/// guess at the ones its library is known to mismatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BadGlob {
    Invalid,
    Unsupported,
}

/// Forgejo compiles each context with gobwas/glob v0.2.3 and no separator: `*` and `**` match any
/// run of characters, `/` included, `?` one, `[abc]` or `[a-z]` one of the class (`[!...]` one
/// outside it), `{a,b}` either, and `\\` escapes the next character (T3's `parseGlob`).
fn parse_glob(pattern: &str) -> Result<Vec<Glob>, BadGlob> {
    let chars: Vec<char> = pattern.chars().collect();
    let (mut at, mut supported) = (0, true);
    let glob = glob_sequence(&chars, &mut at, false, &mut supported)?;
    if supported {
        Ok(glob)
    } else {
        Err(BadGlob::Unsupported)
    }
}

fn glob_sequence(
    chars: &[char],
    at: &mut usize,
    in_braces: bool,
    supported: &mut bool,
) -> Result<Vec<Glob>, BadGlob> {
    let one = |c: char| Glob::Class(false, vec![(c, c)]);
    let mut out = vec![];
    while let Some(&c) = chars.get(*at) {
        if in_braces && matches!(c, ',' | '}') {
            break;
        }
        *at += 1;
        match c {
            '*' => out.push(Glob::Star),
            '?' => out.push(Glob::Any),
            '[' => out.push(glob_class(chars, at).ok_or(BadGlob::Invalid)?),
            '{' if in_braces => return Err(BadGlob::Unsupported),
            '{' => {
                let mut options = vec![];
                loop {
                    let option = glob_sequence(chars, at, true, supported)?;
                    // The library mismatches these: `{Lint*,Build}` only matches names of
                    // Build's width.
                    if option.is_empty() || option.iter().any(|g| matches!(g, Glob::Star)) {
                        *supported = false;
                    }
                    options.push(option);
                    // It closes braces still open at the end of the pattern.
                    *at += 1;
                    if chars.get(*at - 1) != Some(&',') {
                        break;
                    }
                }
                out.push(Glob::Alternatives(options));
            }
            '\\' => {
                if let Some(&escaped) = chars.get(*at) {
                    out.push(one(escaped));
                }
                *at += 1;
            }
            c => out.push(one(c)),
        }
    }
    Ok(out)
}

fn glob_class(chars: &[char], at: &mut usize) -> Option<Glob> {
    let negated = chars.get(*at) == Some(&'!');
    *at += usize::from(negated);
    if chars.get(*at + 1) == Some(&'-') {
        let (low, high) = (*chars.get(*at)?, *chars.get(*at + 2)?);
        if chars.get(*at + 3) != Some(&']') || high < low {
            return None;
        }
        *at += 4;
        return Some(Glob::Class(negated, vec![(low, high)]));
    }
    let mut members = vec![];
    loop {
        let mut c = *chars.get(*at)?;
        *at += 1;
        if c == ']' {
            break;
        }
        if c == '\\' {
            c = *chars.get(*at)?;
            *at += 1;
        }
        members.push((c, c));
    }
    (!members.is_empty()).then_some(Glob::Class(negated, members))
}

/// Where in `text` a match of `glob` from each of `starts` can end. Sets of places rather than a
/// search with backtracking, so a pattern full of `*` stays cheap.
fn glob_ends(glob: &[Glob], text: &[char], starts: Vec<bool>) -> Vec<bool> {
    glob.iter().fold(starts, |from, piece| {
        let step = |test: &dyn Fn(char) -> bool| {
            let mut to = vec![false; from.len()];
            for (i, c) in text.iter().enumerate() {
                to[i + 1] = from[i] && test(*c);
            }
            to
        };
        match piece {
            Glob::Any => step(&|_| true),
            Glob::Class(negated, ranges) => {
                step(&|c| ranges.iter().any(|(low, high)| (*low..=*high).contains(&c)) != *negated)
            }
            Glob::Star => {
                let mut open = false;
                from.iter()
                    .map(|here| {
                        open |= here;
                        open
                    })
                    .collect()
            }
            Glob::Alternatives(options) => {
                let mut to = vec![false; from.len()];
                for option in options {
                    for (i, end) in glob_ends(option, text, from.clone()).iter().enumerate() {
                        to[i] |= end;
                    }
                }
                to
            }
        }
    })
}

fn matches_context(glob: &[Glob], name: &str) -> bool {
    let text: Vec<char> = name.chars().collect();
    let mut starts = vec![false; text.len() + 1];
    starts[0] = true;
    glob_ends(glob, &text, starts).last() == Some(&true)
}

/// Marks the checks branch protection requires; a required pattern nothing matched is a
/// pending check, and one Ochre cannot evaluate holds the request pending.
pub(super) fn mark_required(mut checks: Vec<WatchCheck>, contexts: &[String]) -> Vec<WatchCheck> {
    if contexts.is_empty() {
        return checks;
    }
    let pending = |name: &str, description: Option<&str>, required: bool| WatchCheck {
        name: name.to_owned(),
        status: CheckStatus::Pending,
        url: None,
        required,
        description: description.map(str::to_owned),
    };
    let mut patterns: Vec<(&String, Result<Vec<Glob>, BadGlob>)> = vec![];
    for name in contexts {
        if !patterns.iter().any(|(seen, _)| *seen == name) {
            patterns.push((name, parse_glob(name)));
        }
    }
    let unsupported: Vec<&String> = patterns
        .iter()
        .filter(|(_, glob)| matches!(glob, Err(BadGlob::Unsupported)))
        .map(|(name, _)| *name)
        .collect();
    if !unsupported.is_empty() {
        for name in unsupported {
            checks.push(pending(
                name,
                Some("Required check pattern cannot be evaluated."),
                true,
            ));
        }
        return checks;
    }
    let globs: Vec<(&String, Vec<Glob>)> = patterns
        .into_iter()
        .filter_map(|(name, glob)| Some((name, glob.ok()?)))
        .collect();
    if globs.is_empty() {
        return checks;
    }
    for c in &mut checks {
        c.required = globs.iter().any(|(_, g)| matches_context(g, &c.name));
    }
    for (name, glob) in globs {
        if !name.trim().is_empty() && !checks.iter().any(|c| matches_context(&glob, &c.name)) {
            checks.push(pending(name, None, true));
        }
    }
    checks
}

fn review_state(r: &Value) -> String {
    if r["dismissed"].as_bool() == Some(true) {
        return "DISMISSED".to_owned();
    }
    match r["state"].as_str().unwrap_or_default() {
        "REQUEST_CHANGES" => "CHANGES_REQUESTED".to_owned(),
        "COMMENT" => "COMMENTED".to_owned(),
        s => s.to_owned(),
    }
}

/// An issue comment (`kind` `issue-comment`) or an inline review comment (`review-comment`).
pub(super) fn remark(c: &Value, kind: &str) -> Option<Remark> {
    let created = millis(&c["created_at"])?;
    let edited = millis(&c["updated_at"]).filter(|e| *e != created);
    Some(Remark {
        id: c["id"].as_u64()?.to_string(),
        author: c["user"]["login"].as_str().map(str::to_owned),
        body: text(&c["body"]),
        created_at: created,
        edited_at: edited,
        path: (kind == "review-comment")
            .then(|| c["path"].as_str().map(str::to_owned))
            .flatten(),
        url: c["html_url"]
            .as_str()
            .filter(|u| !u.is_empty())
            .map(str::to_owned),
        review_state: None,
    })
}

pub(super) fn review_remark(r: &Value) -> Option<Remark> {
    Some(Remark {
        id: format!("review:{}", r["id"].as_u64()?),
        author: r["user"]["login"].as_str().map(str::to_owned),
        body: text(&r["body"]),
        created_at: millis(&r["submitted_at"])?,
        edited_at: None,
        path: None,
        url: r["html_url"]
            .as_str()
            .filter(|u| !u.is_empty())
            .map(str::to_owned),
        review_state: Some(review_state(r)),
    })
}

/// An inline review comment as a one-comment thread.
pub(super) fn review_thread(c: &Value) -> Option<ReviewThread> {
    let position = c["position"].as_i64().unwrap_or(0);
    let original = c["original_position"].as_i64().unwrap_or(0);
    let line = if position == 0 && original > 0 {
        original
    } else {
        position
    };
    let id = c["id"].as_u64()?;
    Some(ReviewThread {
        id: id.to_string(),
        path: text(&c["path"]),
        line: (line > 0).then_some(line as u64),
        is_resolved: c["resolver"].is_object(),
        is_outdated: false,
        comments: vec![ThreadComment {
            id: Some(id),
            author: c["user"]["login"].as_str().map(str::to_owned),
            body: text(&c["body"]),
            created_at: text(&c["created_at"]),
        }],
        next_comments_cursor: None,
    })
}

pub(super) fn commit(c: &Value) -> CommitRow {
    CommitRow {
        sha: text(&c["sha"]),
        headline: c["commit"]["message"]
            .as_str()
            .and_then(|m| m.lines().next())
            .unwrap_or_default()
            .to_owned(),
        committed_at: text(&c["commit"]["committer"]["date"]),
        author: actor(&c["author"]),
    }
}

/// Each reviewer's latest approval or request for changes.
pub(super) fn verdicts(reviews: &[Value]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    for r in reviews {
        let who = r["user"]["login"].as_str().unwrap_or_default();
        if who.is_empty() || r["dismissed"].as_bool() == Some(true) {
            continue;
        }
        let outcome = match r["state"].as_str() {
            Some("APPROVED") => "approved",
            Some("REQUEST_CHANGES") => "changes-requested",
            _ => continue,
        };
        out.retain(|(w, _)| !w.eq_ignore_ascii_case(who));
        out.push((who.to_owned(), outcome.to_owned()));
    }
    out
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use serde_json::json;

    fn pr(head: Value, flow: Option<i64>) -> Cr {
        let mut v = json!({
            "number": 7, "title": "Merged feature", "body": null,
            "html_url": "https://forgejo.test/maria/project/pulls/7", "user": null,
            "state": "closed", "merged": true, "head": head,
            "base": { "ref": "main", "label": "main", "sha": "base", "repo": null },
            "created_at": "2026-10-10T19:52:40Z", "updated_at": "2026-10-12T00:00:00Z",
            "closed_at": "2026-10-12T00:00:00Z", "merged_at": "2026-10-12T00:00:00Z", "labels": null,
        });
        if let Some(f) = flow {
            v["flow"] = json!(f);
        }
        change_request(&v).unwrap()
    }

    #[test]
    fn a_deleted_head_branch_reads_from_its_label() {
        let repo = json!({ "full_name": "maria/project" });
        let head = |label: &str, repo: &Value| json!({ "ref": "refs/pull/7/head", "label": label, "sha": "head", "repo": repo });
        assert_eq!(pr(head("feature", &repo), Some(0)).head_branch, "feature");
        // A deleted fork leaves no repository to say whose `feature` that was.
        assert_eq!(
            pr(head("feature", &Value::Null), None).head_branch,
            "refs/pull/7/head"
        );
        // An AGit label is a `user/topic` name, not a branch.
        assert_eq!(
            pr(head("alice/topic", &repo), Some(1)).head_branch,
            "refs/pull/7/head"
        );
        assert_eq!(
            pr(json!({ "ref": "feature", "sha": "h", "repo": null }), None).head_branch,
            "feature"
        );
    }

    #[test]
    fn a_merged_request_maps_state_and_drafts_read_the_title() {
        let cr = pr(json!({ "ref": "f", "sha": "h", "repo": null }), None);
        assert_eq!(cr.state, PrState::Merged);
        assert_eq!(cr.summary().closed_at, Some(1_791_763_200_000));
        let v = json!({
            "number": 8, "title": "WIP: later", "html_url": "u", "state": "open", "merged": false,
            "mergeable": true, "head": { "ref": "a", "sha": "s", "repo": null },
            "base": { "ref": "main", "sha": "b", "repo": null },
            "created_at": "2026-10-10T19:52:40Z", "updated_at": "2026-10-10T19:52:40Z",
            "closed_at": null, "merged_at": null, "labels": [{ "id": 1, "name": "bug", "color": "d73a4a" }],
            "requested_reviewers": [{ "login": "maria", "full_name": "Maria" }],
        });
        let cr = change_request(&v).unwrap();
        assert!(cr.is_draft);
        assert_eq!(cr.mergeability, Mergeability::Mergeable);
        assert_eq!(cr.labels[0].name, "bug");
        assert_eq!(cr.reviewers[0].name.as_deref(), Some("Maria"));
    }

    #[test]
    fn comments_read_an_edit_only_when_the_times_differ() {
        let c = |updated: Value| {
            remark(
                &json!({ "id": 29061, "body": "x", "user": { "login": "forgejo-actions" },
                    "created_at": "2026-10-10T19:52:40Z", "updated_at": updated }),
                "issue-comment",
            )
            .unwrap()
        };
        for same in [
            Value::Null,
            json!("2026-10-10T19:52:40Z"),
            json!("2026-10-10T19:52:40.000Z"),
        ] {
            assert_eq!(c(same).edited_at, None);
        }
        let edited = c(json!("2026-10-10T20:04:50Z"));
        assert_eq!(edited.id, "29061");
        assert_eq!(edited.edited_at, Some(1_791_662_690_000));
    }

    #[test]
    fn reviews_read_dismissed_and_requested_changes() {
        for (state, dismissed, want) in [
            ("REQUEST_CHANGES", false, "CHANGES_REQUESTED"),
            ("REQUEST_CHANGES", true, "DISMISSED"),
            ("APPROVED", true, "DISMISSED"),
            ("COMMENT", false, "COMMENTED"),
        ] {
            let r = review_remark(&json!({ "id": 8, "body": "", "user": { "login": "maria" },
                "state": state, "dismissed": dismissed, "submitted_at": "2026-10-10T19:52:40Z",
                "comments_count": 0 }))
            .unwrap();
            assert_eq!(r.review_state.as_deref(), Some(want));
            assert_eq!(r.id, "review:8");
        }
    }

    #[test]
    fn the_newest_status_of_a_context_is_the_check_and_protection_marks_required() {
        let statuses = [
            json!({ "id": 2, "context": "ci/build", "status": "failure", "description": "no",
                "target_url": "/actions/runs/2", "updated_at": "2026-10-10T10:00:02Z" }),
            json!({ "id": 1, "context": "ci/build", "status": "pending", "description": null,
                "target_url": null, "updated_at": "2026-10-10T10:00:01Z" }),
            json!({ "id": 3, "context": "lint", "status": "warning", "description": null,
                "target_url": null, "updated_at": "2026-10-10T10:00:00Z" }),
        ];
        let checks = checks(&statuses, "https://forgejo.test/o/r/pulls/7");
        assert_eq!(checks.len(), 2);
        assert_eq!(checks[0].name, "ci/build");
        assert_eq!(checks[0].status, CheckStatus::Failure);
        assert_eq!(
            checks[0].url.as_deref(),
            Some("https://forgejo.test/actions/runs/2")
        );
        assert_eq!(checks[1].status, CheckStatus::Neutral);
        let marked = mark_required(checks.clone(), &["ci/*".to_owned(), "deploy".to_owned()]);
        assert!(marked[0].required && !marked[1].required);
        let missing = marked.last().unwrap();
        assert_eq!(
            (missing.name.as_str(), missing.status, missing.required),
            ("deploy", CheckStatus::Pending, true)
        );
        let odd = mark_required(checks, &["ci/{a*,b}".to_owned()]);
        assert_eq!(
            odd.last().unwrap().description.as_deref(),
            Some("Required check pattern cannot be evaluated.")
        );
    }

    #[test]
    fn required_patterns_with_braces_and_classes_are_evaluated() {
        let check = |name: &str| WatchCheck {
            name: name.into(),
            status: CheckStatus::Success,
            url: None,
            required: false,
            description: None,
        };
        // Each pattern against one check's name: whether it requires that check, or waits for
        // another one.
        for (pattern, name, required) in [
            ("ci/{build,lint}", "ci/lint", true),
            ("ci/{build,lint}", "ci/deploy", false),
            ("ci/[ab]", "ci/b", true),
            ("ci/[a-c]*", "ci/b/linux", true),
            ("ci/[!a-c]", "ci/b", false),
            ("ci/[!a-c]", "ci/x", true),
            ("{a,b}, {c,d}}", "a, d}", true),
            (r"\*\[x\]", "*[x]", true),
            ("*a*a*a*a*b", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", false),
        ] {
            let out = mark_required(vec![check(name)], &[pattern.to_owned()]);
            assert_eq!(out[0].required, required, "{pattern} on {name}");
            assert_eq!(out.len(), if required { 1 } else { 2 }, "{pattern}");
            assert!(out.iter().all(|c| c.description.is_none()), "{pattern}");
        }
        // Forgejo skips a pattern that does not compile, and Ochre does not guess at the ones
        // its library mismatches.
        for (pattern, evaluated) in [("[]", true), ("ci/[b-a]", true), ("ci/{a,{b,c}}", false)] {
            let out = mark_required(vec![check("ci/x")], &[pattern.to_owned()]);
            assert_eq!(out.len(), if evaluated { 1 } else { 2 }, "{pattern}");
        }
    }

    #[test]
    fn the_last_scheduled_merge_event_decides_auto_merge() {
        let ev = |t: &str| json!({ "type": t });
        assert_eq!(
            auto_merge_scheduled(&[ev("comment"), ev("pull_scheduled_merge")]),
            Some(true)
        );
        assert_eq!(
            auto_merge_scheduled(&[
                ev("pull_scheduled_merge"),
                ev("pull_cancel_scheduled_merge")
            ]),
            Some(false)
        );
        assert_eq!(auto_merge_scheduled(&[]), Some(false));
    }

    #[test]
    fn globs_match_without_separators() {
        let matches_context =
            |glob: &str, name: &str| super::matches_context(&parse_glob(glob).unwrap(), name);
        assert!(matches_context("ci/*", "ci/build/x"));
        assert!(matches_context("a?c", "abc"));
        assert!(!matches_context("a?c", "ac"));
        assert!(matches_context("*", ""));
    }
}
