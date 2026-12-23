//! `az repos pr` JSON as Ochre's neutral types (T3's `azureDevOpsPullRequestJson.ts`,
//! `azureDevOpsPullRequests.ts`). Pure, so the shapes are tested from fixtures.

use serde_json::Value;

use crate::forge::generic::Cr;
use crate::github::{CheckStatus, PrState, WatchCheck};
use crate::pr_page::{Actor, Label, Mergeability};

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().trim().to_owned()
}

fn trimmed(v: &Value) -> Option<String> {
    let t = text(v);
    (!t.is_empty()).then_some(t)
}

fn actor(v: &Value) -> Option<Actor> {
    let login = trimmed(&v["uniqueName"]).or_else(|| trimmed(&v["displayName"]))?;
    Some(Actor {
        login,
        name: trimmed(&v["displayName"]),
        is_bot: false,
    })
}

/// `refs/heads/feature` as `feature`.
pub(super) fn branch(r: &str) -> String {
    r.trim()
        .strip_prefix("refs/heads/")
        .unwrap_or(r.trim())
        .to_owned()
}

fn encode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

/// The pull request's browser address, from what `az` printed.
pub(super) fn web_url(pr: &Value, id: u64) -> String {
    if let Some(link) = trimmed(&pr["_links"]["web"]["href"]) {
        return link;
    }
    if let Some(web) = trimmed(&pr["repository"]["webUrl"]) {
        return format!("{}/pullrequest/{id}", web.trim_end_matches('/'));
    }
    // The organization comes from the REST address: dev.azure.com/{org} or {org}.visualstudio.com.
    let rest = text(&pr["url"]);
    let base = url::Url::parse(&rest).ok().and_then(|u| {
        let segs: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
        if !segs.iter().any(|s| s.eq_ignore_ascii_case("_apis")) {
            return None;
        }
        let host = u.host_str()?.to_ascii_lowercase();
        if host == "dev.azure.com" {
            Some(format!(
                "{}/{}",
                u.origin().ascii_serialization(),
                segs.first()?
            ))
        } else if host.ends_with(".visualstudio.com") {
            Some(u.origin().ascii_serialization())
        } else {
            None
        }
    });
    match (
        base,
        trimmed(&pr["repository"]["project"]["name"]),
        trimmed(&pr["repository"]["name"]),
    ) {
        (Some(b), Some(p), Some(r)) => {
            format!("{b}/{}/_git/{}/pullrequest/{id}", encode(&p), encode(&r))
        }
        _ => String::new(),
    }
}

pub(super) fn mergeability(status: &str) -> Mergeability {
    match status.trim().to_ascii_lowercase().as_str() {
        "succeeded" => Mergeability::Mergeable,
        "conflicts" | "failure" | "rejectedbypolicy" => Mergeability::Conflicting,
        _ => Mergeability::Unknown,
    }
}

pub(crate) fn change_request(pr: &Value) -> Option<Cr> {
    let number = pr["pullRequestId"].as_u64()?;
    let mut cr = Cr::blank(number);
    cr.url = web_url(pr, number);
    cr.title = text(&pr["title"]);
    cr.body = pr["description"].as_str().unwrap_or_default().to_owned();
    cr.author = actor(&pr["createdBy"]);
    cr.state = match text(&pr["status"]).to_ascii_lowercase().as_str() {
        "completed" => PrState::Merged,
        "abandoned" => PrState::Closed,
        _ => PrState::Open,
    };
    cr.is_draft = pr["isDraft"].as_bool() == Some(true);
    cr.head_branch = branch(&text(&pr["sourceRefName"]));
    cr.base_branch = branch(&text(&pr["targetRefName"]));
    // The source branch's tip as of Azure's last merge evaluation is the head.
    cr.head_sha = trimmed(&pr["lastMergeSourceCommit"]["commitId"]);
    cr.merge_commit_sha =
        trimmed(&pr["lastMergeCommit"]["commitId"]).filter(|_| cr.state == PrState::Merged);
    cr.mergeability = mergeability(&text(&pr["mergeStatus"]));
    cr.created_at = text(&pr["creationDate"]);
    let closed = trimmed(&pr["closedDate"]);
    cr.updated_at = closed.clone().unwrap_or_else(|| cr.created_at.clone());
    cr.closed_at = closed.clone();
    cr.merged_at = closed.filter(|_| cr.state == PrState::Merged);
    cr.merged_by = (cr.state == PrState::Merged)
        .then(|| actor(&pr["closedBy"]))
        .flatten();
    cr.reviewers = pr["reviewers"]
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
                name: trimmed(&l["name"])?,
                color: None,
            })
        })
        .collect();
    // This identity's presence indicates auto-complete.
    cr.auto_merge = pr["autoCompleteSetBy"].is_object();
    cr.auto_merge_method = auto_merge_method(pr).map(str::to_owned);
    cr.head_repository = pr["forkSource"]["repository"]["name"]
        .as_str()
        .map(str::to_owned);
    Some(cr)
}

/// Whether auto-complete squashes, from the completion options.
pub(super) fn auto_merge_method(pr: &Value) -> Option<&'static str> {
    pr["autoCompleteSetBy"].as_object()?;
    match text(&pr["completionOptions"]["mergeStrategy"])
        .to_ascii_lowercase()
        .as_str()
    {
        "squash" => Some("squash"),
        "rebase" | "rebasemerge" => Some("rebase"),
        "nofastforward" => Some("merge"),
        _ if pr["completionOptions"]["squashMerge"].as_bool() == Some(true) => Some("squash"),
        _ => None,
    }
}

const BUILD_POLICY: &str = "0609b952-1397-4640-95ec-e00a01b2c241";
const STATUS_POLICY: &str = "cbdc66da-9728-4af8-aada-9a5a32e4a226";

/// A build or status policy as a check; other policies wait on people or restrict pushes and
/// would read as checks that never end.
pub(super) fn policy_check(p: &Value, is_draft: bool) -> Option<WatchCheck> {
    let cfg = &p["configuration"];
    let kind = text(&cfg["type"]["id"]).to_ascii_lowercase();
    if (kind != BUILD_POLICY && kind != STATUS_POLICY)
        || cfg["isEnabled"].as_bool() == Some(false)
        || cfg["isDeleted"].as_bool() == Some(true)
    {
        return None;
    }
    let ctx = &p["context"];
    let queued = text(&p["status"]).eq_ignore_ascii_case("queued");
    // A build Azure holds back on a draft stays out, as nothing would ever finish it.
    if is_draft && queued && ctx["buildId"].is_null() {
        return None;
    }
    let (status, description) = match text(&p["status"]).to_ascii_lowercase().as_str() {
        "approved" => (CheckStatus::Success, None),
        "rejected" | "broken" => (CheckStatus::Failure, None),
        "running" => (CheckStatus::Pending, None),
        "notapplicable" => (CheckStatus::Skipped, None),
        "queued" => {
            let expired = ctx["isExpired"].as_bool() == Some(true);
            if !expired && cfg["settings"]["manualQueueOnly"].as_bool() != Some(true) {
                (CheckStatus::Pending, None)
            } else {
                // Only a blocking build holds the pull request; an optional one nobody queues
                // never runs.
                (
                    if cfg["isBlocking"].as_bool() == Some(true) {
                        CheckStatus::ActionRequired
                    } else {
                        CheckStatus::Skipped
                    },
                    Some(if expired {
                        "Expired. Queue it again on Azure DevOps."
                    } else {
                        "Queue it on Azure DevOps."
                    }),
                )
            }
        }
        // A watch counts anything settled as passed, so an unknown status cannot be.
        _ => (CheckStatus::Pending, None),
    };
    let name = [
        &cfg["settings"]["displayName"],
        &cfg["settings"]["defaultDisplayName"],
        &ctx["buildDefinitionName"],
        &cfg["settings"]["statusName"],
        &cfg["type"]["displayName"],
    ]
    .into_iter()
    .find_map(trimmed)
    .unwrap_or_else(|| "Policy".to_owned());
    // The configuration URL opens at the project the policy belongs to.
    let url = ctx["buildId"].as_u64().and_then(|id| {
        let (project, rest) = text(&cfg["url"])
            .split_once("/_apis/")
            .map(|(a, b)| (a.to_owned(), b.to_owned()))?;
        (!rest.is_empty()).then(|| format!("{project}/_build/results?buildId={id}"))
    });
    Some(WatchCheck {
        name,
        status,
        url,
        required: cfg["isBlocking"].as_bool() == Some(true),
        description: description.map(str::to_owned),
    })
}

const MERGE_STRATEGY_POLICY: &str = "fa4e907d-c16b-4a4c-9dfa-4916e5d171ab";

/// How Azure completes a pull request.
pub(super) const MERGE_STRATEGIES: [&str; 4] = ["noFastForward", "squash", "rebase", "rebaseMerge"];

/// The merge strategies a branch policy forbids (T3's `toForbiddenMergeStrategies`). Azure leaves
/// out the settings a policy does not allow.
pub(super) fn forbidden_strategies(p: &Value) -> Vec<&'static str> {
    let cfg = &p["configuration"];
    if !text(&cfg["type"]["id"]).eq_ignore_ascii_case(MERGE_STRATEGY_POLICY)
        || cfg["isBlocking"].as_bool() != Some(true)
        || cfg["isEnabled"].as_bool() == Some(false)
        || cfg["isDeleted"].as_bool() == Some(true)
    {
        return vec![];
    }
    let settings = [
        "allowNoFastForward",
        "allowSquash",
        "allowRebase",
        "allowRebaseMerge",
    ];
    let forbidden: Vec<&str> = MERGE_STRATEGIES
        .into_iter()
        .zip(settings)
        .filter(|(_, setting)| cfg["settings"][setting].as_bool() != Some(true))
        .map(|(strategy, _)| strategy)
        .collect();
    // A policy that allows nothing is in a form not known here, so it cannot say what it forbids.
    if forbidden.len() == MERGE_STRATEGIES.len() {
        return vec![];
    }
    forbidden
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use serde_json::json;

    fn pr() -> Value {
        json!({
            "pullRequestId": 42, "title": " Add x ", "description": "Body", "status": "active",
            "isDraft": true, "mergeStatus": "succeeded",
            "createdBy": { "displayName": "Tess", "uniqueName": "tess@example.com" },
            "reviewers": [{ "displayName": "Al", "uniqueName": "al@example.com", "vote": 10 }],
            "labels": [{ "name": "bug" }],
            "sourceRefName": "refs/heads/feature/x", "targetRefName": "refs/heads/main",
            "lastMergeSourceCommit": { "commitId": "abc123def456" },
            "creationDate": "2026-12-01T10:00:00.000000Z", "closedDate": null,
            "autoCompleteSetBy": { "displayName": "Tess" },
            "completionOptions": { "mergeStrategy": "squash" },
            "url": "https://dev.azure.com/acme/_apis/git/repositories/9/pullRequests/42",
            "repository": { "name": "web app", "project": { "name": "Core Project" } },
        })
    }

    #[test]
    fn a_pull_request_reads_state_branches_and_auto_complete() {
        let cr = change_request(&pr()).unwrap();
        assert_eq!(
            (cr.number, cr.title.as_str(), cr.is_draft),
            (42, "Add x", true)
        );
        assert_eq!(
            (cr.head_branch.as_str(), cr.base_branch.as_str()),
            ("feature/x", "main")
        );
        assert_eq!(cr.head_sha.as_deref(), Some("abc123def456"));
        assert_eq!(cr.mergeability, Mergeability::Mergeable);
        assert!(cr.auto_merge);
        assert_eq!(auto_merge_method(&pr()), Some("squash"));
        assert_eq!(cr.author.unwrap().login, "tess@example.com");
        assert_eq!(cr.labels[0].name, "bug");
        let mut done = pr();
        done["status"] = json!("completed");
        done["closedDate"] = json!("2026-12-02T00:00:00Z");
        done["lastMergeCommit"] = json!({ "commitId": "m1" });
        let cr = change_request(&done).unwrap();
        assert_eq!(cr.state, PrState::Merged);
        assert_eq!(cr.merge_commit_sha.as_deref(), Some("m1"));
        done["status"] = json!("abandoned");
        assert_eq!(change_request(&done).unwrap().state, PrState::Closed);
    }

    #[test]
    fn the_web_address_comes_from_the_most_specific_field() {
        assert_eq!(
            web_url(&pr(), 42),
            "https://dev.azure.com/acme/Core%20Project/_git/web%20app/pullrequest/42"
        );
        let mut p = pr();
        p["repository"]["webUrl"] = json!("https://dev.azure.com/acme/Core/_git/web/");
        assert_eq!(
            web_url(&p, 42),
            "https://dev.azure.com/acme/Core/_git/web/pullrequest/42"
        );
        p["_links"] = json!({ "web": { "href": "https://x/y" } });
        assert_eq!(web_url(&p, 42), "https://x/y");
        let legacy = json!({ "url": "https://acme.visualstudio.com/_apis/git/x", "repository": { "name": "r", "project": { "name": "p" } } });
        assert_eq!(
            web_url(&legacy, 7),
            "https://acme.visualstudio.com/p/_git/r/pullrequest/7"
        );
    }

    #[test]
    fn policies_become_checks_and_other_policies_do_not() {
        let build = |status: &str, ctx: Value, blocking: bool| {
            json!({ "status": status, "context": ctx, "configuration": {
                "type": { "id": BUILD_POLICY, "displayName": "Build" }, "isBlocking": blocking,
                "isEnabled": true, "settings": { "displayName": "CI" },
                "url": "https://dev.azure.com/acme/proj/_apis/policy/configurations/3" } })
        };
        let ok = policy_check(&build("approved", json!({ "buildId": 12 }), true), false).unwrap();
        assert_eq!(
            (ok.name.as_str(), ok.status, ok.required),
            ("CI", CheckStatus::Success, true)
        );
        assert_eq!(
            ok.url.as_deref(),
            Some("https://dev.azure.com/acme/proj/_build/results?buildId=12")
        );
        assert_eq!(
            policy_check(&build("rejected", json!({}), true), false)
                .unwrap()
                .status,
            CheckStatus::Failure
        );
        assert_eq!(
            policy_check(&build("running", json!({}), true), false)
                .unwrap()
                .status,
            CheckStatus::Pending
        );
        let expired =
            policy_check(&build("queued", json!({ "isExpired": true }), true), false).unwrap();
        assert_eq!(expired.status, CheckStatus::ActionRequired);
        assert_eq!(
            expired.description.as_deref(),
            Some("Expired. Queue it again on Azure DevOps.")
        );
        let optional =
            policy_check(&build("queued", json!({ "isExpired": true }), false), false).unwrap();
        assert_eq!(optional.status, CheckStatus::Skipped);
        assert!(
            policy_check(&build("queued", json!({}), true), true).is_none(),
            "a held-back draft build"
        );
        let other = json!({ "status": "approved", "configuration": { "type": { "id": "fa4e907d-c16b-4a4c-9dfa-4906e5d171dd" }, "isEnabled": true } });
        assert!(
            policy_check(&other, false).is_none(),
            "a reviewer-count policy is not a check"
        );
    }
}
