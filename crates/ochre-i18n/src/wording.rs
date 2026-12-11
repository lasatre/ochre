//! How the UI words change requests: "pull request" on GitHub, "merge request" on GitLab,
//! "change request" when a window shows both (T3's `term` argument and its `pr`/`mr`/`generic`
//! selects). T3 words each message with a `term` choice where it knows the host; Ochre's English
//! source text says "pull request" and is reworded here for the host on screen. Translations are
//! left as they are.

use std::sync::atomic::{AtomicU8, Ordering};

/// The host wording on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Term {
    /// Pull request.
    Pull,
    /// Merge request.
    Merge,
    /// Change request (hosts of both kinds).
    Change,
}

static TERM: AtomicU8 = AtomicU8::new(0);

pub fn set(term: Term) {
    TERM.store(term as u8, Ordering::Relaxed);
}

/// Runs `build` with `term` on screen, then puts back what was there: a surface words its own
/// project's host, whatever else the window shows.
pub fn scoped<T>(term: Term, build: impl FnOnce() -> T) -> T {
    let before = self::term();
    set(term);
    let out = build();
    set(before);
    out
}

pub fn term() -> Term {
    match TERM.load(Ordering::Relaxed) {
        1 => Term::Merge,
        2 => Term::Change,
        _ => Term::Pull,
    }
}

impl Term {
    /// The `term` argument of T3's ICU messages (`other`, `mr`, `cr`).
    pub fn icu(self) -> &'static str {
        match self {
            Term::Pull => "other",
            Term::Merge => "mr",
            Term::Change => "cr",
        }
    }

    /// The term for a window showing these hosts' wording (`true` is GitLab): one kind keeps its
    /// own, a mix is "change request".
    pub fn of_hosts(gitlab: impl IntoIterator<Item = bool>) -> Term {
        let (mut pulls, mut merges) = (false, false);
        for g in gitlab {
            if g {
                merges = true;
            } else {
                pulls = true;
            }
        }
        match (pulls, merges) {
            (_, false) => Term::Pull,
            (false, true) => Term::Merge,
            (true, true) => Term::Change,
        }
    }
}

fn boundary(text: &str, start: usize, end: usize) -> bool {
    let before = text[..start].chars().next_back();
    let after = text[end..].chars().next();
    !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
}

fn replace_word(text: &str, word: &str, with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = 0;
    while let Some(i) = text[rest..].find(word) {
        let (start, end) = (rest + i, rest + i + word.len());
        out.push_str(&text[rest..start]);
        out.push_str(if boundary(text, start, end) {
            with
        } else {
            word
        });
        rest = end;
    }
    out.push_str(&text[rest..]);
    out
}

/// English text worded for `term`.
pub fn apply_for(term: Term, text: &str) -> String {
    let (singular, plural, short, shorts, article) = match term {
        Term::Pull => return text.to_owned(),
        Term::Merge => ("merge request", "merge requests", "MR", "MRs", "an MR"),
        Term::Change => (
            "change request",
            "change requests",
            "change request",
            "change requests",
            "a change request",
        ),
    };
    let mut out = text.to_owned();
    for (from, to) in [
        ("a PR", article),
        ("A PR", article),
        ("Pull requests", &capital(plural)),
        ("pull requests", plural),
        ("Pull request", &capital(singular)),
        ("pull request", singular),
        ("PRs", shorts),
        ("PR", short),
    ] {
        out = replace_word(&out, from, to);
    }
    out
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// English text worded for the host on screen.
pub fn apply(text: String) -> String {
    match term() {
        Term::Pull => text,
        t => apply_for(t, &text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_requests_for_gitlab() {
        let w = |s| apply_for(Term::Merge, s);
        assert_eq!(w("Create PR"), "Create MR");
        assert_eq!(w("Create a PR on main"), "Create an MR on main");
        assert_eq!(w("No pull requests"), "No merge requests");
        assert_eq!(w("Pull request #3 merged"), "Merge request #3 merged");
        assert_eq!(w("Open PRs"), "Open MRs");
        assert_eq!(w("PRIVATE and OPRA"), "PRIVATE and OPRA");
        assert_eq!(w("Reprint pull requests."), "Reprint merge requests.");
    }

    #[test]
    fn a_surface_words_its_own_host_and_leaves_the_rest_alone() {
        set(Term::Pull);
        let inside = scoped(Term::Merge, || apply("Create PR".to_owned()));
        assert_eq!(inside, "Create MR");
        assert_eq!(apply("Create PR".to_owned()), "Create PR");
    }

    #[test]
    fn change_requests_for_a_mix() {
        let w = |s| apply_for(Term::Change, s);
        assert_eq!(w("Search pull requests"), "Search change requests");
        assert_eq!(w("Create a PR"), "Create a change request");
        assert_eq!(w("Pull request"), "Change request");
        assert_eq!(Term::of_hosts([false, true]), Term::Change);
        assert_eq!(Term::of_hosts([true]), Term::Merge);
        assert_eq!(Term::of_hosts([]), Term::Pull);
        assert_eq!(Term::Merge.icu(), "mr");
    }
}
