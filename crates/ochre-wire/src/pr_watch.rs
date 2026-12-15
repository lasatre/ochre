//! Naming a pull request by its URL.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub host: String,
    pub repository: String,
    pub number: u64,
    pub url: String,
}

/// `https://host/owner/name/pull/N` (anything after the number is ignored).
pub fn parse_pull_request_url(url: &str) -> Option<Target> {
    parse_change_request_url(url).map(|(_, t)| t)
}

/// The canonical address of change request `number` in `repository` on `host`.
pub fn change_request_url(
    kind: crate::forge::ForgeKind,
    host: &str,
    repository: &str,
    number: u64,
) -> String {
    format!(
        "https://{host}/{repository}/{}",
        kind.change_request_path(number)
    )
}

/// `https://host/owner/name/pull/N` or GitLab's `https://host/group/sub/name/-/merge_requests/N`
/// (anything after the number is ignored), with the host kind the path shape says.
pub fn parse_change_request_url(url: &str) -> Option<(crate::forge::ForgeKind, Target)> {
    use crate::forge::ForgeKind;
    let rest = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))?;
    let mut parts = rest.split(['?', '#']).next()?.split('/');
    let host = parts.next().filter(|h| !h.is_empty())?.to_lowercase();
    let segments: Vec<&str> = parts.collect();
    let number = |s: Option<&&str>| s?.parse::<u64>().ok().filter(|n| *n > 0);
    // GitLab nests projects in groups: everything before `/-/merge_requests/N` is the project.
    if let Some(i) = segments.iter().position(|s| *s == "-")
        && i >= 2
        && segments[..i].iter().all(|s| !s.is_empty())
        && matches!(segments.get(i + 1), Some(&"merge_requests"))
        && let Some(n) = number(segments.get(i + 2))
    {
        let repository = segments[..i].join("/");
        return Some((
            ForgeKind::GitLab,
            Target {
                url: change_request_url(ForgeKind::GitLab, &host, &repository, n),
                host,
                repository,
                number: n,
            },
        ));
    }
    let [owner, name, kind, n, ..] = segments.as_slice() else {
        return None;
    };
    if owner.is_empty() || name.is_empty() || !matches!(*kind, "pull" | "pulls") {
        return None;
    }
    let n = number(Some(n))?;
    let repository = format!("{owner}/{name}");
    Some((
        ForgeKind::GitHub,
        Target {
            url: change_request_url(ForgeKind::GitHub, &host, &repository, n),
            host,
            repository,
            number: n,
        },
    ))
}

/// A pull request named by URL, or by repository and number.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetInput {
    pub url: Option<String>,
    pub repository: Option<String>,
    pub number: Option<u64>,
    pub host: Option<String>,
}

/// What `watch_pull_request` and `unwatch_pull_request` answer (T3's `WatchPullRequestResult`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchOutcome {
    #[serde(flatten)]
    pub target: Target,
    pub watching: bool,
    pub was_watching: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

// ---- Method parameters and answers --------------------------------------------------------

use ochre_core::ThreadId;

/// `pull_request_resolve`: names a pull request of `thread`'s repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveParams {
    pub thread_id: ThreadId,
    pub input: TargetInput,
}

/// `pull_request_link` and `pull_request_unlink`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkParams {
    pub thread_id: ThreadId,
    pub targets: Vec<Target>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unlinked {
    pub removed: usize,
}

/// `pull_request_watch`: starts or stops watching one linked pull request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchParams {
    pub thread_id: ThreadId,
    pub target: Target,
    pub watching: bool,
    #[serde(default)]
    pub until_merged: Option<bool>,
}

/// `thread_linked_to_pull_request`: the most recent thread that has `repository` (`owner/name`)
/// `number` linked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedParams {
    pub repository: String,
    pub number: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedThread {
    pub thread_id: Option<ThreadId>,
}
