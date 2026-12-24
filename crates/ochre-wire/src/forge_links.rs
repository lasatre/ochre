//! Addresses of hosting services as people paste and write them, turned into ones that work.

use url::Url;

/// What to give `git clone` for what a person pasted: the repository of a page inside it (T3's
/// `repositoryUrlFromPage`), else the text itself, trimmed.
#[must_use]
pub fn clone_url(input: &str) -> String {
    let input = input.trim();
    repository_of_page(input).unwrap_or_else(|| input.to_owned())
}

/// First segments of github.com addresses that name no owner.
const GITHUB_RESERVED: [&str; 11] = [
    "orgs",
    "enterprises",
    "settings",
    "marketplace",
    "sponsors",
    "apps",
    "topics",
    "collections",
    "users",
    "pulls",
    "issues",
];
const GITHUB_PAGES: [&str; 17] = [
    "tree",
    "blob",
    "blame",
    "raw",
    "pull",
    "pulls",
    "issues",
    "commit",
    "commits",
    "compare",
    "releases",
    "tags",
    "branches",
    "actions",
    "discussions",
    "wiki",
    "",
];

fn repository_of_page(input: &str) -> Option<String> {
    let url = Url::parse(input).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?.to_lowercase();
    let segments: Vec<&str> = url.path_segments()?.collect();
    let named = |name: &str| host.split('.').any(|part| part == name);
    let is_clone_url = segments
        .iter()
        .rfind(|s| !s.is_empty())
        .is_some_and(|s| s.ends_with(".git"));
    // `owner/name/<page>/<something>`.
    let below = |pages: &[&str]| {
        (segments.len() > 3 && pages.contains(&segments[2]) && !segments[3].is_empty())
            .then(|| segments[..2].join("/"))
    };
    let gitlab = || {
        let at = segments.iter().position(|s| *s == "-")?;
        (at >= 2 && at + 1 < segments.len() && segments[0] != "groups")
            .then(|| segments[..at].join("/"))
    };
    let forgejo = || {
        let at = segments.windows(3).position(|w| {
            w[0] == "src" && matches!(w[1], "branch" | "tag" | "commit") && !w[2].is_empty()
        })?;
        (at >= 2).then(|| segments[..at].join("/"))
    };
    let repository = if host == "github.com" || host.ends_with(".ghe.com") || named("github") {
        // A repository is exactly two segments here, so its own address loses a `?tab=` too.
        (segments.len() >= 2
            && !GITHUB_RESERVED.contains(&segments[0])
            && segments
                .get(2)
                .is_none_or(|page| GITHUB_PAGES.contains(page)))
        .then(|| segments[..2].join("/"))
    } else if host == "gitlab.com" || named("gitlab") {
        gitlab()
    } else if host == "bitbucket.org" || host.ends_with(".bitbucket.org") || named("bitbucket") {
        below(&["src", "pull-requests", "commits"])
    } else if host == "codeberg.org" || named("forgejo") || named("gitea") {
        // A path the server is mounted below may itself hold `src/branch/`.
        (!is_clone_url).then(forgejo).flatten()
    } else if host == "git.cafe" || host == "staging.git.cafe" {
        below(&["tree", "blob", "pull", "pulls", "issues", "commit"])
    } else if host == "source.tanstack.com" {
        below(&["tree", "blob", "pull", "issues", "commit"]).map(|r| r.replacen("%40", "@", 1))
    } else if host == "cursor.com" || host == "www.cursor.com" {
        let page = segments.get(3).is_none_or(|page| {
            matches!(
                *page,
                "tree" | "blob" | "commit" | "commits" | "pull" | "pulls" | ""
            )
        });
        return (segments.len() >= 3 && segments[0] == "codebase" && page)
            .then(|| format!("https://origin.cursor.com/{}/{}", segments[1], segments[2]));
    } else {
        // Any host can be a GitLab. Where the address also reads as a Forgejo page, the groups of
        // a GitLab project may be called `src` and `branch`, so it stays as it is.
        (!is_clone_url && forgejo().is_none())
            .then(gitlab)
            .flatten()
    }?;
    if repository.split('/').any(|s| s.is_empty()) {
        return None;
    }
    // The credentials and the port a private clone relies on stay.
    let mut repository_url = url.clone();
    repository_url.set_path(&repository);
    repository_url.set_query(None);
    repository_url.set_fragment(None);
    Some(repository_url.into())
}

/// A GitLab link without the `+` or `+s` that makes GitLab show its title (T3's
/// `referenceFormat`): the address does not open until it is gone.
#[must_use]
pub fn without_reference_format(url: &str) -> String {
    let path_end = url.find(['?', '#']).unwrap_or(url.len());
    let (path, rest) = url.split_at(path_end);
    let absolute = ["https://", "http://", "//"]
        .iter()
        .any(|scheme| path.starts_with(scheme));
    let cleaned = path.rsplit_once("/-/").and_then(|(project, page)| {
        let kinds = [
            "issues/incident/",
            "issues/",
            "work_items/",
            "epics/",
            "merge_requests/",
        ];
        let kind = kinds.iter().find(|kind| page.starts_with(*kind))?;
        let after = &page[kind.len()..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        let (number, mark) = after.split_at(digits);
        let mark = mark.strip_prefix('+')?;
        let mark = mark.strip_prefix('s').unwrap_or(mark);
        (digits > 0 && (mark.is_empty() || mark.starts_with('/')))
            .then(|| format!("{project}/-/{kind}{number}{mark}"))
    });
    match cleaned {
        Some(path) if absolute => path + rest,
        _ => url.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pasted_page_clones_its_repository() {
        for (page, repository) in [
            (
                "https://github.com/o/r?tab=readme-ov-file#readme",
                "https://github.com/o/r",
            ),
            (
                "https://github.com/o/r.git?ref=main",
                "https://github.com/o/r.git",
            ),
            (" https://github.com/o/r/pulls ", "https://github.com/o/r"),
            (
                "https://github.com/o/r/pull/3/files",
                "https://github.com/o/r",
            ),
            (
                "https://github.com/o/r/tree/main/src",
                "https://github.com/o/r",
            ),
            (
                "https://github.com/o/r/blob/main/a.rs#L3",
                "https://github.com/o/r",
            ),
            (
                "https://token@acme.ghe.com:8443/o/r/releases/tag/v1?x=1#y",
                "https://token@acme.ghe.com:8443/o/r",
            ),
            (
                "https://gitlab.com/group/sub/r/-/merge_requests/3",
                "https://gitlab.com/group/sub/r",
            ),
            (
                "https://git.example.com/group/r/-/tree/main",
                "https://git.example.com/group/r",
            ),
            (
                "https://bitbucket.org/w/r/src/main/",
                "https://bitbucket.org/w/r",
            ),
            (
                "https://codeberg.org/o/r/src/branch/main/a",
                "https://codeberg.org/o/r",
            ),
            ("https://git.cafe/o/r/blob/x", "https://git.cafe/o/r"),
            (
                "https://source.tanstack.com/%40o/r/tree/x",
                "https://source.tanstack.com/@o/r",
            ),
            (
                "https://cursor.com/codebase/o/r/pull/2",
                "https://origin.cursor.com/o/r",
            ),
        ] {
            assert_eq!(clone_url(page), repository);
        }
        for same in [
            "https://github.com/o/r.git",
            "https://github.com/o/r",
            "git@github.com:o/r.git",
            "https://github.com/orgs/o/discussions",
            "https://github.com/pulls/review-requested?query=foo",
            "https://github.com/o/r/commit-list",
            "https://gitlab.com/groups/g/-/epics/1",
            "https://gitlab.com/group/sub/r.git",
            // Nobody knows this host, so its groups may be named `src` and `branch`.
            "https://git.example.com/o/r/src/branch/main",
            "https://git.example.com/o/r/-/x.git",
            "https://codeberg.org/mount/src/branch/r.git",
            "C:\\work\\repo",
            "/srv/git/r",
        ] {
            assert_eq!(clone_url(same), same);
        }
    }

    #[test]
    fn a_gitlab_link_with_a_title_mark_opens() {
        for (written, opens) in [
            (
                "https://gitlab.com/g/r/-/issues/12+",
                "https://gitlab.com/g/r/-/issues/12",
            ),
            (
                "https://gitlab.com/g/r/-/issues/12+s",
                "https://gitlab.com/g/r/-/issues/12",
            ),
            (
                "https://gitlab.com/g/r/-/merge_requests/3+/diffs#a",
                "https://gitlab.com/g/r/-/merge_requests/3/diffs#a",
            ),
            (
                "https://git.example.com/groups/g/-/epics/4+s?x=1",
                "https://git.example.com/groups/g/-/epics/4?x=1",
            ),
            (
                "https://gitlab.com/g/r/-/issues/incident/5+",
                "https://gitlab.com/g/r/-/issues/incident/5",
            ),
            (
                "https://gitlab.com/g/r/-/work_items/6+",
                "https://gitlab.com/g/r/-/work_items/6",
            ),
        ] {
            assert_eq!(without_reference_format(written), opens);
        }
        for same in [
            "https://gitlab.com/g/r/-/issues/12+x",
            "https://gitlab.com/g/r/-/issues/12",
            "https://gitlab.com/g/r/-/blob/main/12+",
            "https://example.com/?q=/-/issues/12+",
            "/-/issues/12+",
        ] {
            assert_eq!(without_reference_format(same), same);
        }
    }
}
