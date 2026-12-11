//! T3's `ghqCloneLayout` (`packages/shared/src/cloneUrl.ts`): a clone goes to
//! `<host>/<owner>/<repo>` under the chosen folder, as ghq lays them out.

/// `(host, path)` of an SSH, HTTP(S) or scp-style remote; `None` for a local path.
fn parse(url: &str) -> Option<(String, String)> {
    let url = url.trim();
    let drive = url.as_bytes().get(1) == Some(&b':')
        && url.as_bytes()[0].is_ascii_alphabetic()
        && matches!(url.as_bytes().get(2), Some(b'/' | b'\\'));
    if drive {
        return None;
    }
    let after_scheme = ["ssh://", "https://", "http://"].iter().find_map(|scheme| {
        url.len()
            .checked_sub(scheme.len())
            .and_then(|_| url.get(..scheme.len()))
            .filter(|head| head.eq_ignore_ascii_case(scheme))
            .map(|_| &url[scheme.len()..])
    });
    if let Some(rest) = after_scheme {
        // Userinfo may contain `@`; the last one before the first slash ends it.
        let slash = rest.find('/')?;
        let authority = &rest[..slash];
        let host = authority.rsplit('@').next()?;
        let host = match host.strip_prefix('[') {
            Some(v6) => v6.split_once(']')?.0,
            None => host.split(':').next()?,
        };
        let path = &rest[slash + 1..];
        return (!host.is_empty() && !path.is_empty()).then(|| (host.to_owned(), path.to_owned()));
    }
    if url.contains("://") {
        return None;
    }
    // scp-style: `[user@]host:path`.
    let (head, path) = url.split_once(':')?;
    let host = head.rsplit('@').next()?;
    (!host.is_empty() && !host.contains(['/', '\\', ' ']) && !path.is_empty())
        .then(|| (host.to_owned(), path.to_owned()))
}

fn unsafe_segment(segment: &str) -> bool {
    let lower = segment.to_lowercase();
    let stem = lower.trim_end_matches(' ');
    let device = ["con", "prn", "aux", "nul", "conin$", "conout$"]
        .iter()
        .any(|d| stem == *d || stem.starts_with(&format!("{d}.")))
        || (["com", "lpt"].iter().any(|d| {
            stem.strip_prefix(d)
                .is_some_and(|n| n.chars().count() == 1 && n.chars().all(|c| c.is_ascii_digit()))
        }));
    segment == "."
        || segment == ".."
        || segment
            .chars()
            .any(|c| matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control())
        || segment.ends_with([' ', '.'])
        || device
}

/// The `<host>/<owner>/<repo>` folders ghq clones `url` into, or `None` for a local path and
/// anything with a folder that could leave the root.
pub fn repository_path(url: &str) -> Option<String> {
    let (host, path) = parse(url)?;
    let path = path.split(['?', '#']).next().unwrap_or("");
    let mut segments: Vec<String> = std::iter::once(host)
        .chain(path.split('/').filter(|s| !s.is_empty()).map(str::to_owned))
        .collect();
    let last = segments.last_mut()?;
    if let Some(stem) = last.strip_suffix(".git") {
        *last = stem.to_owned();
    }
    (segments.len() >= 2 && !segments.iter().any(|s| s.is_empty() || unsafe_segment(s)))
        .then(|| segments.join("/"))
}

#[cfg(test)]
mod tests {
    use super::repository_path as path;

    #[test]
    fn remotes_lay_out_by_host_owner_and_repository() {
        assert_eq!(
            path("https://github.com/owner/repo.git").as_deref(),
            Some("github.com/owner/repo")
        );
        assert_eq!(
            path("git@github.com:owner/repo.git").as_deref(),
            Some("github.com/owner/repo")
        );
        assert_eq!(
            path("ssh://git@host.example:2222/group/sub/repo").as_deref(),
            Some("host.example/group/sub/repo")
        );
    }

    #[test]
    fn local_paths_and_unsafe_folders_have_no_layout() {
        assert_eq!(path(r"C:\src\repo"), None);
        assert_eq!(path("/srv/git/repo"), None);
        assert_eq!(path("https://github.com/../repo"), None);
        assert_eq!(path("https://github.com/owner/con"), None);
        assert_eq!(path("https://github.com/owner/repo."), None);
    }
}
