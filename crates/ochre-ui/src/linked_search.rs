//! A thread search that names a linked pull request or issue as a whole (T3's `paletteSearch.ts`:
//! `parseLinkedItemQuery`, `findNamedThreadPullRequest`, `linkedItemHint`): `12`, `#12`,
//! `pr 12`, `ENG-7`, `owner/repo#12` or a link.

use ochre_core::Thread;
use ochre_i18n::t;

#[derive(Debug, PartialEq, Eq)]
enum Query {
    /// A number or a key; `pr` says which kind was named.
    Key {
        key: String,
        pr: Option<bool>,
    },
    Scoped(String),
    Link(String),
}

/// A link without its scheme and anything past the item: `…/pull/12/files?w=1` is `…/pull/12`.
fn canonical_link(link: &str) -> String {
    let lower = link.trim().to_lowercase();
    let bare = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .unwrap_or(&lower);
    let bare = bare.split(['?', '#']).next().unwrap_or(bare);
    let parts: Vec<&str> = bare.trim_end_matches('/').split('/').collect();
    // The last item route wins, so an owner or repository named "issues" is not cut.
    let end = (1..parts.len()).rev().find(|&i| {
        matches!(
            parts[i - 1],
            "pull" | "pulls" | "pull-requests" | "issue" | "issues" | "merge_requests"
        ) && (is_number(parts[i]) || is_key(parts[i]))
    });
    match end {
        Some(i) => parts[..=i].join("/"),
        None => parts.join("/"),
    }
}

fn is_number(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// An issue key such as `eng-12`, in lower case.
fn is_key(s: &str) -> bool {
    s.rsplit_once('-').is_some_and(|(team, n)| {
        is_number(n)
            && team.starts_with(|c: char| c.is_ascii_lowercase())
            && team
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    })
}

fn parse(query: &str) -> Option<Query> {
    let q = query.trim().to_lowercase();
    let q = q
        .strip_prefix('"')
        .and_then(|q| q.strip_suffix('"'))
        .unwrap_or(&q)
        .trim();
    let (rest, pr) = ["pull request", "pull", "pr", "issue"]
        .iter()
        .find_map(|word| Some((q.strip_prefix(word)?, Some(*word != "issue"))))
        .unwrap_or((q, None));
    let number = rest.trim_start();
    let number = number.strip_prefix('#').unwrap_or(number).trim_start();
    if is_number(number) {
        return Some(Query::Key {
            key: number.to_owned(),
            pr,
        });
    }
    if is_key(q) {
        return Some(Query::Key {
            key: q.to_owned(),
            pr: Some(false),
        });
    }
    if q.contains(char::is_whitespace) {
        return None;
    }
    let schemed = q.starts_with("https://") || q.starts_with("http://");
    if !schemed
        && let Some((path, n)) = q.rsplit_once('#')
        && is_number(n)
        && path.contains('/')
        && !canonical_link(path).split('/').any(is_number)
    {
        return Some(Query::Scoped(q.to_owned()));
    }
    let host = q
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split_once('/');
    match host {
        Some((host, path)) if !path.is_empty() && (schemed || host.contains('.')) => {
            Some(Query::Link(canonical_link(q)))
        }
        _ => None,
    }
}

impl Query {
    fn names(&self, key: &str, pr: bool, scoped: &str, url: &str) -> bool {
        match self {
            Query::Key { key: k, pr: kind } => {
                k.eq_ignore_ascii_case(key) && kind.is_none_or(|k| k == pr)
            }
            Query::Scoped(q) => scoped.eq_ignore_ascii_case(q),
            Query::Link(q) => canonical_link(url) == *q,
        }
    }
}

/// The linked item the whole query names: the row's label ("PR", "Issue") and its number and
/// title.
pub(crate) fn hint(query: &str, thread: &Thread) -> Option<(String, String)> {
    if thread.pull_requests.is_empty() && thread.issues.is_empty() {
        return None;
    }
    let query = parse(query)?;
    let named = |name: String, title: &str| {
        if title.is_empty() {
            name
        } else {
            format!("{name} {title}")
        }
    };
    if let Some(pr) = thread.pull_requests.iter().find(|p| {
        let number = p.number.to_string();
        query.names(&number, true, &format!("{}#{number}", p.repository), &p.url)
    }) {
        return Some((
            "PR".to_owned(),
            named(format!("#{}", pr.number), pr.title.as_deref().unwrap_or("")),
        ));
    }
    thread
        .issues
        .iter()
        .find(|i| {
            let key = i.display_key.trim_start_matches('#');
            query.names(key, false, &format!("{}#{key}", i.scope), &i.url)
        })
        .map(|i| (t!("Issue"), named(i.display_key.clone(), &i.title)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(k: &str, pr: Option<bool>) -> Option<Query> {
        Some(Query::Key { key: k.into(), pr })
    }

    #[test]
    fn a_query_names_an_item_as_a_whole() {
        assert_eq!(parse("12"), key("12", None));
        assert_eq!(parse("#12"), key("12", None));
        assert_eq!(parse("PR 12"), key("12", Some(true)));
        assert_eq!(parse("pull request #12"), key("12", Some(true)));
        assert_eq!(parse("issue 12"), key("12", Some(false)));
        assert_eq!(parse("ENG-12"), key("eng-12", Some(false)));
        assert_eq!(parse("o/r#12"), Some(Query::Scoped("o/r#12".into())));
        assert_eq!(parse("fix 12 bugs"), None);
        assert_eq!(parse("src/main.rs"), None);
        assert_eq!(parse("printer"), None);
    }

    #[test]
    fn links_are_compared_by_their_item() {
        let item = Some(Query::Link("github.com/o/r/pull/12".into()));
        assert_eq!(parse("https://github.com/o/r/pull/12"), item);
        assert_eq!(parse("github.com/O/R/pull/12/files?w=1#diff-1"), item);
        assert_eq!(
            canonical_link("https://github.com/issues/7/issues/9#c"),
            "github.com/issues/7/issues/9"
        );
        // A number is never cut short.
        assert_ne!(
            canonical_link("https://github.com/o/r/pull/2288"),
            canonical_link("https://github.com/o/r/pull/22889")
        );
    }
}
