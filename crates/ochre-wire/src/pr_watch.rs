//! Naming a pull request by its URL.

use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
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
