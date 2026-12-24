//! Folder browsing for the add-project palette, after T3's `filesystem.browse` RPC and
//! `client-runtime/src/state/filesystem.ts`: the text after the last separator filters the
//! folder before it, Tab completes like a shell, and Enter adds what is typed.

use std::path::{Path, PathBuf};

use ochre_wire::search_fold::fold_search;
use unicode_normalization::UnicodeNormalization;

use crate::host_fs::{HostFs, host_path, is_absolute};
use crate::platform::Platform;

/// T3's starting query (`getAddProjectInitialQuery` with no base directory set).
pub(crate) const START: &str = "~/";

/// T3's `getAddProjectInitialQuery`: where the browser opens for the "Add project starts in"
/// setting: the home folder when empty, a bare relative name under home.
pub(crate) fn initial_query(base: &str) -> String {
    let base = base.trim();
    if base.is_empty() {
        return START.to_owned();
    }
    let anchored = base == "~"
        || base.starts_with("~/")
        || base.starts_with(['/', '\\'])
        || base.as_bytes().get(1) == Some(&b':')
        || base.starts_with("./")
        || base.starts_with("../")
        || base.starts_with(".\\")
        || base.starts_with("..\\");
    let path = if anchored {
        base.to_owned()
    } else {
        format!("~/{base}")
    };
    if path.ends_with(is_sep) {
        path
    } else if path.contains('\\') {
        format!("{path}\\")
    } else {
        format!("{path}/")
    }
}

fn is_sep(c: char) -> bool {
    c == '/' || c == '\\'
}

/// The folder part of a query (through its last separator) and the filter after it.
pub(crate) fn split(query: &str) -> (String, String) {
    // A bare drive has no separator, so it would otherwise filter its own listing by "D:".
    if query.len() == 2 && query.ends_with(':') && query.as_bytes()[0].is_ascii_alphabetic() {
        return (format!("{query}\\"), String::new());
    }
    match query.rfind(is_sep) {
        Some(i) => (query[..=i].to_owned(), query[i + 1..].to_owned()),
        None => (String::new(), query.to_owned()),
    }
}

/// A typed path as a real one: `~` is the home folder; relative paths are not browsable.
/// A page that does not know the host's home yet leaves the `~` for the host to read.
pub(crate) fn expand(fs: &HostFs, path: &str) -> Option<PathBuf> {
    let rest = path.strip_prefix('~');
    match rest {
        Some(rest) if rest.is_empty() || rest.starts_with(is_sep) => match fs.home() {
            Some(home) => Some(home.join(rest.trim_start_matches(is_sep))),
            None if fs.is_local() => None,
            None => Some(host_path(path)),
        },
        _ => {
            let p = host_path(path);
            is_absolute(&p).then_some(p)
        }
    }
}

/// The folder a submitted query names, without a trailing separator.
pub(crate) fn target(fs: &HostFs, query: &str) -> Option<PathBuf> {
    let trimmed = query.trim();
    let trimmed = if trimmed.len() > 3 {
        trimmed.trim_end_matches(is_sep)
    } else {
        trimmed
    };
    expand(fs, trimmed)
}

/// The sub-folders of `dir`, sorted case-insensitively.
pub(crate) fn list(platform: &dyn Platform, dir: &Path) -> std::io::Result<Vec<String>> {
    let mut names: Vec<String> = platform
        .list_dir(dir)?
        .into_iter()
        .filter(|entry| entry.is_dir)
        .map(|entry| entry.name)
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    Ok(names)
}

/// T3's tiers: exact, prefix, word boundary (` - _ .`), substring, then in-order letters.
fn score(name: &str, filter: &str) -> Option<usize> {
    let raw = (name.to_lowercase(), filter.to_lowercase());
    let folded = (fold_search(name), fold_search(filter));
    let best = tier(&raw.0, &raw.1);
    if raw == folded {
        return best;
    }
    best.into_iter().chain(tier(&folded.0, &folded.1)).min()
}

fn tier(name: &str, filter: &str) -> Option<usize> {
    if name == filter {
        return Some(0);
    }
    if name.starts_with(filter) {
        return Some(1000 + name.len());
    }
    let boundary = name
        .match_indices(filter)
        .find(|(i, _)| name[..*i].ends_with([' ', '-', '_', '.']))
        .map(|(i, _)| i);
    if let Some(i) = boundary {
        return Some(2000 + i);
    }
    if let Some(i) = name.find(filter) {
        return Some(3000 + i);
    }
    let mut chars = name.chars();
    filter
        .chars()
        .all(|want| chars.any(|c| c == want))
        .then(|| 4000 + name.len())
}

/// The names `filter` keeps, best first. Dot-folders show only once the filter starts with `.`.
pub(crate) fn matches(names: &[String], filter: &str) -> Vec<String> {
    let show_hidden = filter.starts_with('.');
    let mut kept: Vec<(usize, &String)> = names
        .iter()
        .filter(|n| show_hidden || !n.starts_with('.'))
        .filter_map(|n| {
            if filter.is_empty() {
                Some((0, n))
            } else {
                score(n, filter).map(|s| (s, n))
            }
        })
        .collect();
    kept.sort_by_key(|(s, _)| *s);
    kept.into_iter().map(|(_, n)| n.clone()).collect()
}

/// Shell-style Tab: one prefix match enters that folder, several extend to their common prefix.
pub(crate) fn tab_complete(query: &str, names: &[String]) -> Option<String> {
    let (dir, filter) = split(query);
    let composed = |s: &str| s.nfc().collect::<String>().to_lowercase();
    let (typed, folded) = (composed(&filter), fold_search(&filter));
    let as_typed = |n: &str| composed(n).starts_with(&typed);
    // Names spelled as typed win; only without one do accents stop counting.
    let fold = !names.iter().any(|n| as_typed(n));
    let hits: Vec<&String> = matches(names, &filter)
        .iter()
        .filter(|n| as_typed(n) || fold && fold_search(n).starts_with(&folded))
        .filter_map(|n| names.iter().find(|x| *x == n))
        .collect();
    let sep = if dir.contains('\\') { '\\' } else { '/' };
    match hits.as_slice() {
        [] => None,
        [only] => Some(format!("{dir}{only}{sep}")),
        [first, rest @ ..] => {
            let mut prefix: Vec<char> = first.chars().collect();
            for other in rest {
                let common = prefix
                    .iter()
                    .zip(other.chars())
                    .take_while(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
                    .count();
                prefix.truncate(common);
            }
            (prefix.len() > filter.chars().count())
                .then(|| format!("{dir}{}", prefix.into_iter().collect::<String>()))
        }
    }
}

/// The query for `dir`'s parent, or `None` at a root.
pub(crate) fn parent_query(fs: &HostFs, dir: &str) -> Option<String> {
    let trimmed = dir.trim_end_matches(is_sep);
    if trimmed == "~" {
        let parent = fs.home()?.parent()?.to_string_lossy().into_owned();
        let sep = if parent.contains('\\') { '\\' } else { '/' };
        return Some(if parent.ends_with(is_sep) {
            parent
        } else {
            format!("{parent}{sep}")
        });
    }
    let i = trimmed.rfind(is_sep)?;
    Some(trimmed[..=i].to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_browser_opens_where_the_setting_says() {
        use super::initial_query as query;
        assert_eq!(query(""), "~/");
        assert_eq!(query("  "), "~/");
        assert_eq!(query("Desktop/dev"), "~/Desktop/dev/");
        assert_eq!(query("~/code/"), "~/code/");
        assert_eq!(query(r"D:\src"), r"D:\src\");
        assert_eq!(query("/srv"), "/srv/");
    }

    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_last_separator_splits_folder_from_filter() {
        assert_eq!(split("~/src/he"), ("~/src/".into(), "he".into()));
        assert_eq!(split(r"C:\src\"), (r"C:\src\".into(), "".into()));
        assert_eq!(split("D:"), (r"D:\".into(), "".into()));
    }

    #[test]
    fn filters_rank_by_t3_tiers_and_hide_dot_folders() {
        let all = names(&["ochre", ".git", "my-ochre", "the ochreage", "rush", "h-e-r"]);
        assert_eq!(
            matches(&all, ""),
            names(&["ochre", "my-ochre", "the ochreage", "rush", "h-e-r"])
        );
        assert_eq!(
            matches(&all, "och"),
            names(&["ochre", "my-ochre", "the ochreage"])
        );
        assert_eq!(matches(&all, ".g"), names(&[".git"]));
    }

    #[test]
    fn tab_enters_a_single_match_and_extends_shared_prefixes() {
        let all = names(&["hermit", "hermes", "rust"]);
        assert_eq!(
            tab_complete("~/src/ru", &all).as_deref(),
            Some("~/src/rust/")
        );
        assert_eq!(tab_complete("~/src/h", &all).as_deref(), Some("~/src/herm"));
        assert_eq!(tab_complete("~/src/herm", &all), None);
        assert_eq!(
            tab_complete(r"C:\src\ru", &all).as_deref(),
            Some(r"C:\src\rust\")
        );
    }

    #[test]
    fn accents_need_not_be_typed_to_browse_or_complete() {
        let all = names(&["Jos\u{e9}", "Jose\u{301}-old", "rust"]);
        assert_eq!(
            matches(&all, "jose"),
            names(&["Jos\u{e9}", "Jose\u{301}-old"])
        );
        assert_eq!(
            tab_complete("~/jose", &names(&["Jos\u{e9}", "rust"])).as_deref(),
            Some("~/Jos\u{e9}/")
        );
        // A name spelled as typed wins over a folded one.
        assert_eq!(
            tab_complete("~/re", &names(&["rest", "r\u{e9}sum\u{e9}"])).as_deref(),
            Some("~/rest/")
        );
    }

    #[test]
    fn parents_step_up_one_folder() {
        let fs = &HostFs::local(crate::platform::native_for_tests());
        assert_eq!(parent_query(fs, "~/src/ochre/").as_deref(), Some("~/src/"));
        assert_eq!(parent_query(fs, r"C:\src\").as_deref(), Some(r"C:\"));
        assert_eq!(parent_query(fs, r"C:\"), None);
    }

    #[test]
    fn targets_drop_the_trailing_separator() {
        let fs = &HostFs::local(crate::platform::native_for_tests());
        let home = expand(fs, "~").expect("a home folder");
        assert_eq!(target(fs, "~/src/"), Some(home.join("src")));
        assert_eq!(target(fs, "relative/path"), None);
    }
}
