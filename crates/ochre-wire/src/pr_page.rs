//! The logic behind T3's pull request page (`components/pullRequest/pullRequestList.logic.ts`,
//! `pullRequestListPreferences.ts`, `pullRequestSavedViews.ts`, `client-runtime/pullRequestQuery.ts`
//! and `lib/openPullRequestLink.ts`): the typed search box, the filters, the sorts and groups,
//! saved views, and which links open in the app. Pure: the UI and the tests call it, and
//! `pr_page_ops` in the engine feeds it rows read from GitHub.

use crate::search_fold::fold_search;
use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::github::PrState;

/// T3's `TEXT_MAX` for the search box, a typed qualifier and a stored filter.
pub const TEXT_MAX: usize = 200;
/// T3's `LABELS_MAX`: label groups a query or a view can hold.
pub const LABELS_MAX: usize = 10;
/// T3's `SAVED_VIEW_NAME_MAX_LENGTH`.
pub const VIEW_NAME_MAX: usize = 80;

macro_rules! key_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $key:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name { $(#[serde(rename = $key)] $variant),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];
            pub fn key(self) -> &'static str {
                match self { $($name::$variant => $key),+ }
            }
            pub fn from_key(key: &str) -> Option<Self> {
                match key { $($key => Some($name::$variant),)+ _ => None }
            }
        }
    };
}

key_enum!(
    /// T3's `PullRequestInvolvement`.
    Involvement { All => "all", Reviewing => "reviewing", Authored => "authored" }
);
key_enum!(
    /// T3's `PullRequestListState`.
    ListState { All => "all", Open => "open", Closed => "closed", Merged => "merged" }
);
key_enum!(
    /// T3's `LinkedPullRequestSort`: the order of a thread's linked pull requests.
    LinkedSort { Ready => "ready", Blocked => "blocked", Updated => "updated", Number => "number" }
);
key_enum!(
    /// T3's `PullRequestListSort`.
    Sort {
        Ready => "ready",
        Blocked => "blocked",
        Updated => "updated",
        Newest => "newest",
        Oldest => "oldest",
        Largest => "largest",
        Smallest => "smallest",
    }
);
key_enum!(
    DraftFilter { Only => "only", Hide => "hide" }
);
key_enum!(
    /// The review filter, with T3's `none`.
    ReviewFilter {
        Approved => "approved",
        ChangesRequested => "changes-requested",
        ReviewRequired => "review-required",
        None => "none",
    }
);
key_enum!(
    ChecksFilter { Passing => "passing", Failing => "failing" }
);

#[allow(clippy::derivable_impls)]
impl Default for Involvement {
    fn default() -> Self {
        Involvement::All
    }
}
#[allow(clippy::derivable_impls)]
impl Default for ListState {
    fn default() -> Self {
        ListState::Open
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mergeability {
    Mergeable,
    Conflicting,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewDecision {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

impl ReviewDecision {
    pub fn key(self) -> &'static str {
        match self {
            ReviewDecision::Approved => "approved",
            ReviewDecision::ChangesRequested => "changes-requested",
            ReviewDecision::ReviewRequired => "review-required",
        }
    }
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "approved" => Some(ReviewDecision::Approved),
            "changes-requested" => Some(ReviewDecision::ChangesRequested),
            "review-required" => Some(ReviewDecision::ReviewRequired),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChecksState {
    Passing,
    Failing,
    Pending,
}

impl ChecksState {
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "passing" => Some(ChecksState::Passing),
            "failing" => Some(ChecksState::Failing),
            "pending" => Some(ChecksState::Pending),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Actor {
    pub login: String,
    pub name: Option<String>,
    pub is_bot: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Label {
    pub name: String,
    /// Six hex digits, no `#`.
    pub color: Option<String>,
}

/// One row of the page's list (T3's `PullRequestListEntry`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ListEntry {
    pub project_id: String,
    pub project_title: String,
    pub host: String,
    pub repository: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub author: Option<Actor>,
    pub head_branch: String,
    pub base_branch: String,
    pub state: PrState,
    pub is_draft: bool,
    pub mergeability: Mergeability,
    pub additions: u64,
    pub deletions: u64,
    pub created_at: String,
    pub updated_at: String,
    pub viewer_review_requested: bool,
    pub labels: Vec<Label>,
    pub review_decision: Option<ReviewDecision>,
    pub checks_state: Option<ChecksState>,
}

impl ListEntry {
    /// T3's `pullRequestEntryKey`.
    pub fn key(&self) -> String {
        format!("{}:{}#{}", self.host, self.repository, self.number)
    }
}

/// Milliseconds of an ISO timestamp, or `None` when it is not one.
pub fn instant(iso: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(iso)
        .ok()
        .map(|d| d.timestamp_millis())
}

// ---- Filters and the typed search box (T3's `pullRequestQuery.ts`) ----

/// T3's `PullRequestListFilters`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListFilters {
    pub draft: Option<DraftFilter>,
    pub review: Option<ReviewFilter>,
    pub checks: Option<ChecksFilter>,
    /// Every group must match; any name within a group suffices.
    pub labels: Vec<Vec<String>>,
    pub excluded_labels: Vec<String>,
    pub author: Option<String>,
}

impl ListFilters {
    pub fn is_empty(&self) -> bool {
        *self == ListFilters::default()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedQuery {
    pub text: String,
    pub filters: ListFilters,
}

fn bounded_text(value: &str, limit: usize) -> String {
    value
        .chars()
        .take(limit)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// The end of a quoted run starting at `start` (a `"`), as T3's `QUOTED` pattern reads it: `\"`
/// escapes a quote unless a space, comma or the end follows it, then it closes after a literal
/// backslash. With no closing quote the last escaped quote closes it, which is where the
/// pattern's backtracking lands.
fn quoted_end(chars: &[char], start: usize) -> Option<usize> {
    let mut i = start + 1;
    let mut last_escaped = None;
    while i < chars.len() {
        match chars[i] {
            '"' => return Some(i),
            '\\' if chars.get(i + 1) == Some(&'"') => {
                let after = chars.get(i + 2);
                if after.is_none_or(|c| c.is_whitespace() || *c == ',') {
                    i += 1;
                } else {
                    last_escaped = Some(i + 1);
                    i += 2;
                }
            }
            _ => i += 1,
        }
    }
    last_escaped
}

/// T3's `QUERY_TOKEN`: runs of non-space characters and quoted runs.
fn query_tokens(raw: &str) -> Vec<String> {
    let chars: Vec<char> = raw.chars().collect();
    let mut tokens = vec![];
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_whitespace() {
            i += 1;
            continue;
        }
        let mut token = String::new();
        let mut moved = false;
        while i < chars.len() && !chars[i].is_whitespace() {
            if chars[i] == '"' {
                let Some(end) = quoted_end(&chars, i) else {
                    break;
                };
                token.extend(&chars[i..=end]);
                i = end + 1;
            } else {
                token.push(chars[i]);
                i += 1;
            }
            moved = true;
        }
        if !token.is_empty() {
            tokens.push(token);
        }
        if !moved {
            // A stray quote the pattern skips.
            i += 1;
        }
    }
    tokens
}

/// T3's `qualifierValue`: quoted runs lose their quotes (and `\"` becomes `"`), stray quotes go.
fn qualifier_value(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '"' {
            match quoted_end(&chars, i) {
                Some(end) => {
                    out.push_str(
                        &chars[i + 1..end]
                            .iter()
                            .collect::<String>()
                            .replace("\\\"", "\""),
                    );
                    i = end + 1;
                }
                None => i += 1,
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out.trim().to_owned()
}

/// T3's `splitQualifierList`: comma separated values, quotes keeping commas together.
fn split_qualifier_list(raw: &str) -> Vec<String> {
    let chars: Vec<char> = raw.chars().collect();
    let mut parts = vec![];
    let mut current = String::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            ',' => {
                parts.push(std::mem::take(&mut current));
                i += 1;
            }
            '"' => match quoted_end(&chars, i) {
                Some(end) => {
                    current.extend(&chars[i..=end]);
                    i = end + 1;
                }
                None => {
                    current.push('"');
                    i += 1;
                }
            },
            c => {
                current.push(c);
                i += 1;
            }
        }
    }
    parts.push(current);
    parts
        .iter()
        .map(|p| qualifier_value(p))
        .filter(|p| !p.is_empty())
        .collect()
}

/// `me` and `@me` both name the viewer; logins are case-insensitive.
fn author_key(login: &str) -> String {
    let lower = login.to_lowercase();
    if lower == "@me" { "me".into() } else { lower }
}

fn bounded_names(names: Vec<String>) -> Vec<String> {
    names
        .into_iter()
        .take(LABELS_MAX)
        .map(|n| bounded_text(&n, TEXT_MAX))
        .filter(|n| !n.is_empty())
        .collect()
}

/// `(negated, key, raw value)` of a `-key:value` token.
fn qualifier_of(token: &str) -> Option<(bool, String, String)> {
    let (negated, rest) = match token.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, token),
    };
    let (key, value) = rest.split_once(':')?;
    let mut chars = key.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic()
        || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    Some((negated, key.to_owned(), value.to_owned()))
}

/// T3's `parsePullRequestQuery`: `label:`, `author:`, `draft:`, `review:` and `status:` words
/// become filters; the rest stays search text.
pub fn parse_query(raw: &str) -> ParsedQuery {
    let mut text: Vec<String> = vec![];
    let mut labels: Vec<Vec<String>> = vec![];
    let mut excluded: Vec<String> = vec![];
    // `Some(None)` once two different logins are named: GitHub ORs them, the filter holds one.
    let mut author: Option<Option<String>> = None;
    let (mut draft, mut review, mut checks) = (None, None, None);
    'tokens: for token in query_tokens(raw) {
        if let Some((negated, key, raw_value)) = qualifier_of(&token) {
            let value = qualifier_value(&raw_value);
            let lower_key = if value.is_empty() {
                String::new()
            } else {
                key.to_lowercase()
            };
            match lower_key.as_str() {
                "label" => {
                    let names = bounded_names(split_qualifier_list(&raw_value));
                    if !names.is_empty() {
                        if negated {
                            excluded.extend(names);
                        } else {
                            labels.push(names);
                        }
                        continue 'tokens;
                    }
                }
                "author" => {
                    if !negated {
                        let login = bounded_text(&value, TEXT_MAX);
                        author = match author {
                            None => Some(Some(login)),
                            Some(Some(ref a)) if author_key(a) == author_key(&login) => {
                                Some(Some(a.clone()))
                            }
                            _ => Some(None),
                        };
                        continue 'tokens;
                    }
                }
                "draft" => {
                    let v = value.to_lowercase();
                    if v == "true" || v == "false" {
                        draft = Some(if (v == "true") != negated {
                            DraftFilter::Only
                        } else {
                            DraftFilter::Hide
                        });
                        continue 'tokens;
                    }
                }
                "review" => {
                    let decision = match value.to_lowercase().as_str() {
                        "approved" => Some(ReviewFilter::Approved),
                        "changes_requested" | "changes-requested" => {
                            Some(ReviewFilter::ChangesRequested)
                        }
                        "required" | "review-required" => Some(ReviewFilter::ReviewRequired),
                        "none" => Some(ReviewFilter::None),
                        _ => None,
                    };
                    if let (false, Some(d)) = (negated, decision) {
                        review = Some(d);
                        continue 'tokens;
                    }
                }
                "status" | "checks" => {
                    let state = match value.to_lowercase().as_str() {
                        "success" | "passing" => Some(ChecksFilter::Passing),
                        "failure" | "failing" => Some(ChecksFilter::Failing),
                        _ => None,
                    };
                    if let (false, Some(s)) = (negated, state) {
                        checks = Some(s);
                        continue 'tokens;
                    }
                }
                // GitHub's own search qualifiers, not labels: the list sets scope and order.
                "is" => {
                    if value.eq_ignore_ascii_case("draft") {
                        draft = Some(if negated {
                            DraftFilter::Hide
                        } else {
                            DraftFilter::Only
                        });
                    }
                    continue 'tokens;
                }
                "archived" | "state" | "repo" | "org" | "user" | "sort" => continue 'tokens,
                "" => {}
                other => {
                    if !(!negated && other == "type" && value.eq_ignore_ascii_case("pr"))
                        && !value.starts_with('/')
                    {
                        let namespace = format!("{key}:");
                        let names: Vec<String> =
                            split_qualifier_list(&format!("{namespace}{raw_value}"))
                                .into_iter()
                                .enumerate()
                                .map(|(index, name)| {
                                    if index == 0 || name.contains(':') {
                                        name
                                    } else {
                                        format!("{namespace}{name}")
                                    }
                                })
                                .enumerate()
                                .filter(|(index, name)| *index > 0 || *name != namespace)
                                .map(|(_, name)| name)
                                .collect();
                        let names = bounded_names(names);
                        if !names.is_empty() {
                            if negated {
                                excluded.extend(names);
                            } else {
                                labels.push(names);
                            }
                            continue 'tokens;
                        }
                    } else if !value.starts_with('/') {
                        continue 'tokens;
                    }
                }
            }
        }
        text.push(token);
    }
    labels.truncate(LABELS_MAX);
    excluded.truncate(LABELS_MAX);
    ParsedQuery {
        text: bounded_text(&text.join(" "), TEXT_MAX),
        filters: ListFilters {
            draft,
            review,
            checks,
            labels,
            excluded_labels: excluded,
            author: author.flatten(),
        },
    }
}

/// T3's `pullRequestMenuFilters`: the Filters menu shows a typed qualifier in place of its own.
pub fn menu_filters(typed: &ListFilters, menu: &ListFilters) -> ListFilters {
    ListFilters {
        draft: typed.draft.or(menu.draft),
        review: typed.review.or(menu.review),
        checks: typed.checks.or(menu.checks),
        ..menu.clone()
    }
}

/// T3's `applyPullRequestFilterChange`: picking another menu value takes the matching typed
/// qualifier out of the query. Answers the new query and the filters to store.
pub fn apply_filter_change(
    query: &str,
    menu: &ListFilters,
    next: &ListFilters,
) -> (String, ListFilters) {
    let typed = parse_query(query).filters;
    let changed_draft = next.draft != typed.draft.or(menu.draft);
    let changed_review = next.review != typed.review.or(menu.review);
    let changed_checks = next.checks != typed.checks.or(menu.checks);
    let replaces = |token: &str| {
        let f = parse_query(token).filters;
        (changed_draft && typed.draft.is_some() && f.draft.is_some())
            || (changed_review && typed.review.is_some() && f.review.is_some())
            || (changed_checks && typed.checks.is_some() && f.checks.is_some())
    };
    let mut out = query.to_owned();
    if (changed_draft && typed.draft.is_some())
        || (changed_review && typed.review.is_some())
        || (changed_checks && typed.checks.is_some())
    {
        // Cut by source span so text the tokenizer skips stays as typed.
        let mut spans = vec![];
        let chars: Vec<char> = query.chars().collect();
        let mut pos = 0;
        for token in query_tokens(query) {
            let token_chars: Vec<char> = token.chars().collect();
            let found = (pos..chars.len().saturating_sub(token_chars.len()) + 1)
                .find(|&at| chars[at..].starts_with(&token_chars));
            if let Some(at) = found {
                spans.push((at, at + token_chars.len(), token));
                pos = at + token_chars.len();
            }
        }
        let mut rest: Vec<char> = chars;
        for (start, end, token) in spans.into_iter().rev() {
            if replaces(&token) {
                let tail: String = rest[end..]
                    .iter()
                    .collect::<String>()
                    .trim_start()
                    .to_owned();
                let head: String = rest[..start].iter().collect();
                rest = format!("{head}{tail}").chars().collect();
            }
        }
        out = rest.into_iter().collect::<String>().trim().to_owned();
    }
    (
        out,
        ListFilters {
            draft: if changed_draft {
                next.draft
            } else {
                menu.draft
            },
            review: if changed_review {
                next.review
            } else {
                menu.review
            },
            checks: if changed_checks {
                next.checks
            } else {
                menu.checks
            },
            ..next.clone()
        },
    )
}

/// T3's `resolvePullRequestAuthorFilter`: `me` is the signed-in login.
pub fn resolve_author(author: &str, viewer: Option<&str>) -> String {
    let trimmed = author.trim();
    let me = trimmed.eq_ignore_ascii_case("me") || trimmed.eq_ignore_ascii_case("@me");
    match viewer.map(str::trim).filter(|v| !v.is_empty()) {
        Some(viewer) if me => viewer.to_owned(),
        _ => trimmed.to_owned(),
    }
}

/// T3's `matchesPullRequestFilters`.
pub fn matches_filters(entry: &ListEntry, filters: &ListFilters, viewer: Option<&str>) -> bool {
    let labels: Vec<String> = entry
        .labels
        .iter()
        .map(|l| l.name.trim().to_lowercase())
        .collect();
    let holds = |name: &String| labels.contains(&name.trim().to_lowercase());
    filters
        .draft
        .is_none_or(|d| entry.is_draft == (d == DraftFilter::Only))
        && filters.review.is_none_or(|r| match r {
            ReviewFilter::None => entry.review_decision.is_none(),
            ReviewFilter::Approved => entry.review_decision == Some(ReviewDecision::Approved),
            ReviewFilter::ChangesRequested => {
                entry.review_decision == Some(ReviewDecision::ChangesRequested)
            }
            ReviewFilter::ReviewRequired => {
                entry.review_decision == Some(ReviewDecision::ReviewRequired)
            }
        })
        && filters.checks.is_none_or(|c| match entry.checks_state {
            None => true,
            Some(state) => match c {
                ChecksFilter::Passing => state == ChecksState::Passing,
                ChecksFilter::Failing => state == ChecksState::Failing,
            },
        })
        && filters.labels.iter().all(|group| group.iter().any(holds))
        && !filters.excluded_labels.iter().any(holds)
        && filters.author.as_ref().is_none_or(|a| {
            entry.author.as_ref().map(|x| x.login.to_lowercase())
                == Some(resolve_author(a, viewer).to_lowercase())
        })
}

// ---- Search, ranking and groups ----

/// T3's `matchesPullRequestQuery`: every word is in the number, title, repository, branch or
/// author.
pub fn matches_query(entry: &ListEntry, query: &str) -> bool {
    let needle = fold_search(query.trim());
    if needle.is_empty() {
        return true;
    }
    let haystack = fold_search(&format!(
        "#{} {} {} {} {}",
        entry.number,
        entry.title,
        entry.repository,
        entry.head_branch,
        entry.author.as_ref().map_or("", |a| a.login.as_str())
    ));
    needle
        .split_whitespace()
        .all(|term| haystack.contains(term))
}

/// T3's `scorePullRequestMatch`.
pub fn score_match(entry: &ListEntry, query: &str) -> u32 {
    let needle = fold_search(query.trim());
    if needle.is_empty() {
        return 0;
    }
    if entry.number.to_string() == needle.trim_start_matches('#') {
        return 100;
    }
    let title = fold_search(&entry.title);
    let terms: Vec<&str> = needle.split_whitespace().collect();
    if title == needle {
        90
    } else if title.contains(&needle) {
        80
    } else if terms.len() > 1 && terms.iter().all(|t| title.contains(t)) {
        70
    } else if fold_search(&entry.head_branch).contains(&needle) {
        60
    } else if entry
        .author
        .as_ref()
        .is_some_and(|a| fold_search(&a.login).contains(&needle))
    {
        50
    } else if fold_search(&entry.repository).contains(&needle) {
        40
    } else if terms.iter().any(|t| title.contains(t)) {
        30
    } else {
        10
    }
}

/// The score at or under which a row matched only in text the row does not show.
pub const MATCHED_ELSEWHERE_SCORE: u32 = 10;

/// Newest first; an entry with no readable time goes last.
pub fn compare_by_recency(a: &ListEntry, b: &ListEntry) -> std::cmp::Ordering {
    let (x, y) = (instant(&a.updated_at), instant(&b.updated_at));
    match (x, y) {
        (Some(x), Some(y)) => y.cmp(&x),
        (None, None) => std::cmp::Ordering::Equal,
        (None, _) => std::cmp::Ordering::Greater,
        (_, None) => std::cmp::Ordering::Less,
    }
}

/// T3's `rankPullRequestMatches`: best match first, then newest.
pub fn rank_matches(mut entries: Vec<ListEntry>, query: &str) -> Vec<ListEntry> {
    if query.trim().is_empty() {
        return entries;
    }
    entries.sort_by(|a, b| {
        score_match(b, query)
            .cmp(&score_match(a, query))
            .then_with(|| compare_by_recency(a, b))
    });
    entries
}

fn size(entry: &ListEntry) -> u64 {
    entry.additions + entry.deletions
}

fn rank_by_tier(mut entries: Vec<ListEntry>, tier: impl Fn(&ListEntry) -> u8) -> Vec<ListEntry> {
    entries.sort_by(|a, b| tier(a).cmp(&tier(b)).then_with(|| compare_by_recency(a, b)));
    entries
}

/// T3's `pullRequestMergeReadinessTier`.
fn readiness_tier(e: &ListEntry) -> u8 {
    if e.mergeability == Mergeability::Conflicting {
        4
    } else if e.state != PrState::Open {
        3
    } else if e.is_draft {
        2
    } else if e.checks_state == Some(ChecksState::Passing)
        && e.review_decision == Some(ReviewDecision::Approved)
    {
        0
    } else if e.checks_state == Some(ChecksState::Passing) {
        1
    } else {
        2
    }
}

/// T3's `pullRequestAuthorPriority`.
fn author_tier(e: &ListEntry) -> u8 {
    if e.state != PrState::Open {
        6
    } else if e.mergeability == Mergeability::Conflicting {
        0
    } else if e.review_decision == Some(ReviewDecision::ChangesRequested) {
        1
    } else if e.checks_state == Some(ChecksState::Failing) {
        2
    } else if e.is_draft {
        3
    } else if e.checks_state == Some(ChecksState::Passing)
        && e.review_decision == Some(ReviewDecision::Approved)
    {
        5
    } else {
        4
    }
}

/// Orders a thread's linked pull requests (T3's `sortPullRequestListLines`), given each one's
/// row from its host where that was read. `Updated` keeps the order they came in.
pub fn sort_linked<'a>(
    mut links: Vec<&'a ochre_core::PullRequestLink>,
    sort: LinkedSort,
    row: impl Fn(&ochre_core::PullRequestLink) -> Option<&'a ListEntry>,
) -> Vec<&'a ochre_core::PullRequestLink> {
    let tier =
        |l: &ochre_core::PullRequestLink, of: fn(&ListEntry) -> u8, closed: u8, open: u8| match (
            l.state.as_deref(),
            row(l),
        ) {
            (Some("closed" | "merged"), _) => closed,
            (_, Some(entry)) => of(entry),
            (_, None) => open,
        };
    match sort {
        LinkedSort::Updated => {}
        LinkedSort::Ready => links.sort_by_key(|l| tier(l, readiness_tier, 3, 2)),
        LinkedSort::Blocked => links.sort_by_key(|l| tier(l, author_tier, 6, 4)),
        LinkedSort::Number => links.sort_by(|a, b| {
            (&a.host, &a.repository, a.number).cmp(&(&b.host, &b.repository, b.number))
        }),
    }
    links
}

/// T3's `rankPullRequestsByMergeReadiness`: ready ones first, smaller before larger.
pub fn rank_by_readiness(mut entries: Vec<ListEntry>) -> Vec<ListEntry> {
    let tier = readiness_tier;
    entries.sort_by(|a, b| {
        let measured = |e: &ListEntry| size(e) > 0;
        tier(a)
            .cmp(&tier(b))
            .then_with(|| measured(b).cmp(&measured(a)))
            .then_with(|| size(a).cmp(&size(b)))
            .then_with(|| compare_by_recency(a, b))
    });
    entries
}

/// T3's `rankPullRequestsBlockedOnAuthor`: what the author must fix, first.
pub fn rank_blocked_on_author(entries: Vec<ListEntry>) -> Vec<ListEntry> {
    rank_by_tier(entries, author_tier)
}

fn rank_blocked_on_reviewer(entries: Vec<ListEntry>) -> Vec<ListEntry> {
    rank_by_tier(entries, |e| u8::from(e.state != PrState::Open))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupKey {
    ReviewRequested,
    Authored,
    Others,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub key: GroupKey,
    pub entries: Vec<ListEntry>,
}

fn is_authored_by(entry: &ListEntry, viewer: Option<&str>) -> bool {
    match (viewer, &entry.author) {
        (Some(viewer), Some(a)) => a.login.trim().eq_ignore_ascii_case(viewer.trim()),
        _ => false,
    }
}

/// T3's `groupPullRequestsByInvolvement`: authored, review requested, then the rest.
pub fn group_by_involvement(entries: Vec<ListEntry>, viewer: Option<&str>) -> Vec<Group> {
    let (mut authored, mut reviewing, mut others) = (vec![], vec![], vec![]);
    for e in entries {
        if is_authored_by(&e, viewer) {
            authored.push(e);
        } else if e.viewer_review_requested {
            reviewing.push(e);
        } else {
            others.push(e);
        }
    }
    [
        (GroupKey::Authored, authored),
        (GroupKey::ReviewRequested, reviewing),
        (GroupKey::Others, others),
    ]
    .into_iter()
    .filter(|(_, e)| !e.is_empty())
    .map(|(key, entries)| Group { key, entries })
    .collect()
}

/// T3's `filterPullRequestsByInvolvement`.
pub fn filter_by_involvement(
    entries: Vec<ListEntry>,
    viewer: Option<&str>,
    involvement: Involvement,
) -> Vec<ListEntry> {
    match involvement {
        Involvement::All => entries,
        Involvement::Reviewing => entries
            .into_iter()
            .filter(|e| e.viewer_review_requested)
            .collect(),
        Involvement::Authored => entries
            .into_iter()
            .filter(|e| is_authored_by(e, viewer))
            .collect(),
    }
}

/// T3's `sortPullRequestGroups`.
pub fn sort_groups(
    groups: Vec<Group>,
    sort: Sort,
    search_text: &str,
    involvement: Involvement,
) -> Vec<Group> {
    let each = |groups: Vec<Group>, rank: &dyn Fn(Vec<ListEntry>) -> Vec<ListEntry>| {
        groups
            .into_iter()
            .map(|g| Group {
                key: g.key,
                entries: rank(g.entries),
            })
            .collect::<Vec<_>>()
    };
    let searching = !search_text.trim().is_empty();
    match sort {
        Sort::Ready => {
            if searching {
                groups
            } else {
                each(groups, &rank_by_readiness)
            }
        }
        Sort::Blocked => {
            if searching {
                return groups;
            }
            groups
                .into_iter()
                .map(|g| {
                    let role = match g.key {
                        GroupKey::Others => involvement,
                        GroupKey::Authored => Involvement::Authored,
                        GroupKey::ReviewRequested => Involvement::Reviewing,
                    };
                    let entries = match role {
                        Involvement::All => g.entries,
                        Involvement::Authored => rank_blocked_on_author(g.entries),
                        Involvement::Reviewing => rank_blocked_on_reviewer(g.entries),
                    };
                    Group {
                        key: g.key,
                        entries,
                    }
                })
                .collect()
        }
        Sort::Updated => groups,
        Sort::Newest | Sort::Oldest | Sort::Largest | Sort::Smallest => {
            each(groups, &|mut entries| {
                let stamp = |e: &ListEntry| {
                    instant(&e.updated_at)
                        .or_else(|| instant(&e.created_at))
                        .unwrap_or(0)
                };
                entries.sort_by(|a, b| {
                    if matches!(sort, Sort::Newest | Sort::Oldest) {
                        let (x, y) = (instant(&a.created_at), instant(&b.created_at));
                        let measured = y.is_some().cmp(&x.is_some());
                        let dated = x.unwrap_or(0).cmp(&y.unwrap_or(0));
                        measured
                            .then(if sort == Sort::Newest {
                                dated.reverse()
                            } else {
                                dated
                            })
                            .then_with(|| stamp(b).cmp(&stamp(a)))
                    } else {
                        let measured = (size(b) > 0).cmp(&(size(a) > 0));
                        let sized = size(a).cmp(&size(b));
                        measured
                            .then(if sort == Sort::Largest {
                                sized.reverse()
                            } else {
                                sized
                            })
                            .then_with(|| stamp(b).cmp(&stamp(a)))
                    }
                });
                entries
            })
        }
    }
}

/// The distinct labels and authors of a set of rows (T3's `collectPullRequestListFacets`), for
/// the Filters menu's pickers: most used first.
pub fn collect_facets(entries: &[ListEntry]) -> (Vec<Label>, Vec<Actor>) {
    let mut labels: Vec<(Label, usize)> = vec![];
    let mut authors: Vec<(Actor, usize)> = vec![];
    for e in entries {
        for l in &e.labels {
            match labels
                .iter_mut()
                .find(|(x, _)| x.name.eq_ignore_ascii_case(&l.name))
            {
                Some((_, n)) => *n += 1,
                None => labels.push((l.clone(), 1)),
            }
        }
        if let Some(a) = &e.author {
            match authors
                .iter_mut()
                .find(|(x, _)| x.login.eq_ignore_ascii_case(&a.login))
            {
                Some((_, n)) => *n += 1,
                None => authors.push((a.clone(), 1)),
            }
        }
    }
    labels.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.name.to_lowercase().cmp(&b.0.name.to_lowercase()))
    });
    authors.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.login.to_lowercase().cmp(&b.0.login.to_lowercase()))
    });
    (
        labels.into_iter().map(|(l, _)| l).collect(),
        authors.into_iter().map(|(a, _)| a).collect(),
    )
}

// ---- Preferences and saved views (T3's `pullRequestListPreferences.ts`, `pullRequestSavedViews.ts`) ----

/// The list's controls, kept per device and saved in views.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListPrefs {
    pub involvement: Involvement,
    pub state: ListState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<DraftFilter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<ReviewFilter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks: Option<ChecksFilter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort: Option<Sort>,
}

fn bound(value: &str) -> String {
    value.chars().take(TEXT_MAX).collect()
}

impl ListPrefs {
    /// T3's `pullRequestListPreferences`: bounded text, no empty values, the default sort
    /// spelled as none.
    pub fn normalized(&self) -> ListPrefs {
        let text = |v: &Option<String>| v.as_deref().filter(|s| !s.is_empty()).map(bound);
        ListPrefs {
            involvement: self.involvement,
            state: self.state,
            project_id: text(&self.project_id),
            host: text(&self.host),
            q: text(&self.q),
            draft: self.draft,
            review: self.review,
            checks: self.checks,
            author: text(&self.author),
            labels: self
                .labels
                .iter()
                .take(LABELS_MAX)
                .map(|l| bound(l))
                .collect(),
            sort: self.sort.filter(|s| *s != Sort::Ready),
        }
    }

    pub fn sort(&self) -> Sort {
        self.sort.unwrap_or(Sort::Ready)
    }

    /// The filters the menu holds (not those typed into the search box).
    pub fn menu_filters(&self) -> ListFilters {
        ListFilters {
            draft: self.draft,
            review: self.review,
            checks: self.checks,
            labels: self.labels.iter().map(|l| vec![l.clone()]).collect(),
            excluded_labels: vec![],
            author: self.author.clone(),
        }
    }
}

/// A saved view: a name and the list's controls (T3's `SavedView`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedView {
    pub id: String,
    pub name: String,
    pub preferences: ListPrefs,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewNameError {
    Empty,
    TooLong,
    Duplicate,
}

/// T3's `savedViewNameError`.
pub fn view_name_error(
    name: &str,
    views: &[SavedView],
    editing: Option<&str>,
) -> Option<ViewNameError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Some(ViewNameError::Empty);
    }
    if trimmed.chars().count() > VIEW_NAME_MAX {
        return Some(ViewNameError::TooLong);
    }
    views
        .iter()
        .any(|v| Some(v.id.as_str()) != editing && v.name.to_lowercase() == trimmed.to_lowercase())
        .then_some(ViewNameError::Duplicate)
}

/// T3's `pullRequestViewMatches`: the same controls, labels in any order.
pub fn view_matches(view: &SavedView, prefs: &ListPrefs) -> bool {
    let key = |p: &ListPrefs| {
        let mut n = p.normalized();
        n.labels.sort();
        n
    };
    key(&view.preferences) == key(prefs)
}

/// T3's `suggestedName`: reviewing lists suggest "PRs Requesting My Review" (the UI resolves
/// the text).
pub fn suggests_review_view_name(prefs: &ListPrefs) -> bool {
    prefs.involvement == Involvement::Reviewing
}

// ---- Links (T3's `change-request-links.ts`, `openPullRequestLink.ts`) ----

/// A project the page can read pull requests of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryProject {
    pub project_id: String,
    pub title: String,
    pub host: String,
    pub repository: String,
}

/// Where a pull request link opens in the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkTarget {
    pub project_id: String,
    pub host: String,
    pub repository: String,
    pub number: u64,
    /// A comment, review or file anchor the link names (T3's `revealUrl`).
    pub reveal: Option<String>,
    pub tab: LinkTab,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkTab {
    Summary,
    Code,
    Timeline,
}

/// T3's `parsePullRequestAnchor` for GitHub: which tab the part after the pull request number
/// opens, and the anchor that reveals a comment.
fn link_tab(url: &str) -> (LinkTab, Option<String>) {
    let (path, hash) = match url.split_once('#') {
        Some((p, h)) => (p, Some(h)),
        None => (url, None),
    };
    let path = path.split('?').next().unwrap_or(path);
    let tail = path
        .split_once("/pull/")
        .or_else(|| path.split_once("/pulls/"))
        .map(|(_, t)| t)
        .unwrap_or("");
    let after_number = tail.split_once('/').map_or("", |(_, rest)| rest);
    let tab = match after_number.split('/').next().unwrap_or("") {
        "files" | "changes" => LinkTab::Code,
        "commits" => LinkTab::Timeline,
        _ => LinkTab::Summary,
    };
    let anchor = hash.filter(|h| !h.is_empty());
    match anchor {
        Some(h) if h.starts_with("diff-") || h.starts_with("discussion_r") => {
            (LinkTab::Code, Some(url.to_owned()))
        }
        Some(h) if h.starts_with("issuecomment-") || h.starts_with("pullrequestreview-") => {
            (LinkTab::Timeline, Some(url.to_owned()))
        }
        _ => (tab, None),
    }
}

/// GitHub's file anchor: `diff-` and the SHA-256 of the path, in hex.
pub fn diff_anchor(path: &str) -> String {
    format!("diff-{}", crate::hash::sha256_hex(path.as_bytes()))
}

/// Whether a link's fragment (`#diff-<hash>`, `#diff-<hash>R12`) names `path`.
pub fn anchor_names_file(url: &str, path: &str) -> bool {
    url.split_once('#')
        .is_some_and(|(_, frag)| frag.starts_with(&diff_anchor(path)))
}

/// T3's `resolveChangeRequestLinkTarget`: the project whose repository holds the pull request
/// (`lend_host_project` also lends any project on its host, for a link opened inside a panel).
pub fn resolve_link(
    url: &str,
    projects: &[RepositoryProject],
    lend_host_project: bool,
) -> Option<LinkTarget> {
    let target = crate::pr_watch::parse_pull_request_url(url)?;
    let same_repo = |p: &&RepositoryProject| {
        p.host.eq_ignore_ascii_case(&target.host)
            && p.repository.eq_ignore_ascii_case(&target.repository)
    };
    let project = projects.iter().find(same_repo).or_else(|| {
        lend_host_project
            .then(|| {
                projects
                    .iter()
                    .find(|p| p.host.eq_ignore_ascii_case(&target.host))
            })
            .flatten()
    })?;
    let (tab, reveal) = link_tab(url);
    Some(LinkTarget {
        project_id: project.project_id.clone(),
        host: target.host,
        repository: target.repository,
        number: target.number,
        reveal,
        tab,
    })
}

/// A commit link `https://host/owner/name/commit/<sha>`: its repository and sha.
pub fn parse_commit_url(url: &str) -> Option<(String, String, String)> {
    let rest = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))?;
    let mut parts = rest.split(['/', '?', '#']);
    let host = parts.next().filter(|h| !h.is_empty())?.to_lowercase();
    let owner = parts.next().filter(|s| !s.is_empty())?;
    let name = parts.next().filter(|s| !s.is_empty())?;
    if parts.next()? != "commit" {
        return None;
    }
    let sha = parts
        .next()
        .filter(|s| (7..=64).contains(&s.len()) && s.chars().all(|c| c.is_ascii_hexdigit()))?;
    Some((host, format!("{owner}/{name}"), sha.to_lowercase()))
}

/// Whether the click opens a pull request in the app: not with Ctrl, Cmd or the middle button
/// (T3's `shouldOpenPullRequestExternally`).
pub fn opens_externally(ctrl: bool, meta: bool, middle_button: bool) -> bool {
    ctrl || meta || middle_button
}

/// Keys of `entries` not in `known`, for a page that adds rows.
pub fn new_keys(entries: &[ListEntry], known: &HashSet<String>) -> Vec<String> {
    entries
        .iter()
        .map(ListEntry::key)
        .filter(|k| !known.contains(k))
        .collect()
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn a_diff_fragment_names_the_file_it_hashes() {
        let url = format!(
            "https://github.com/o/r/pull/1/files#{}R12",
            diff_anchor("src/a.rs")
        );
        assert!(anchor_names_file(&url, "src/a.rs"));
        assert!(!anchor_names_file(&url, "src/b.rs"));
        assert!(!anchor_names_file(
            "https://github.com/o/r/pull/1",
            "src/a.rs"
        ));
    }

    fn entry(number: u64) -> ListEntry {
        ListEntry {
            project_id: "p".into(),
            project_title: "widgets".into(),
            host: "github.com".into(),
            repository: "acme/widgets".into(),
            number,
            title: format!("Pull request {number}"),
            url: format!("https://github.com/acme/widgets/pull/{number}"),
            author: Some(Actor {
                login: "ada".into(),
                name: None,
                is_bot: false,
            }),
            head_branch: format!("feature-{number}"),
            base_branch: "main".into(),
            state: PrState::Open,
            is_draft: false,
            mergeability: Mergeability::Mergeable,
            additions: 10,
            deletions: 2,
            created_at: "2026-12-01T00:00:00Z".into(),
            updated_at: format!("2026-12-0{number}T00:00:00Z"),
            viewer_review_requested: false,
            labels: vec![],
            review_decision: None,
            checks_state: None,
        }
    }

    #[test]
    fn typed_qualifiers_become_filters_and_the_rest_stays_text() {
        let p = parse_query(
            "fix crash label:bug,\"good first issue\" -label:wip author:Me draft:true review:required status:success",
        );
        assert_eq!(p.text, "fix crash");
        assert_eq!(
            p.filters,
            ListFilters {
                draft: Some(DraftFilter::Only),
                review: Some(ReviewFilter::ReviewRequired),
                checks: Some(ChecksFilter::Passing),
                labels: vec![vec!["bug".into(), "good first issue".into()]],
                excluded_labels: vec!["wip".into()],
                author: Some("Me".into()),
            }
        );
    }

    #[test]
    fn two_authors_name_nobody_and_github_qualifiers_are_dropped() {
        let p = parse_query("author:ada author:bob is:pr repo:a/b sort:created type:pr kind:docs");
        assert_eq!(p.filters.author, None);
        assert_eq!(p.text, "");
        // `kind:docs` is a label namespace, `type:pr` and the scoping words are not text.
        assert_eq!(p.filters.labels, vec![vec!["kind:docs".to_owned()]]);
        assert_eq!(
            parse_query("author:me author:@me")
                .filters
                .author
                .as_deref(),
            Some("me")
        );
        assert_eq!(
            parse_query("is:draft").filters.draft,
            Some(DraftFilter::Only)
        );
        assert_eq!(
            parse_query("-is:draft").filters.draft,
            Some(DraftFilter::Hide)
        );
    }

    #[test]
    fn quoted_values_keep_spaces_and_stray_quotes_are_skipped() {
        let p = parse_query("label:\"needs review\" \"two words\" stray\" end");
        assert_eq!(p.filters.labels, vec![vec!["needs review".to_owned()]]);
        assert_eq!(p.text, "\"two words\" stray end");
    }

    #[test]
    fn choosing_a_menu_value_replaces_the_typed_qualifier() {
        let menu = ListFilters::default();
        let next = ListFilters {
            review: Some(ReviewFilter::Approved),
            ..Default::default()
        };
        let (query, filters) = apply_filter_change("fix review:required label:x", &menu, &next);
        assert_eq!(query, "fix label:x");
        assert_eq!(filters.review, Some(ReviewFilter::Approved));
        // Nothing typed: the query is untouched.
        let (query, _) = apply_filter_change("fix", &menu, &next);
        assert_eq!(query, "fix");
        let shown = menu_filters(&parse_query("draft:true").filters, &menu);
        assert_eq!(shown.draft, Some(DraftFilter::Only));
    }

    #[test]
    fn filters_match_like_the_host_does() {
        let mut e = entry(1);
        e.labels = vec![Label {
            name: "Bug".into(),
            color: None,
        }];
        e.review_decision = Some(ReviewDecision::Approved);
        e.checks_state = Some(ChecksState::Passing);
        let f = parse_query("label:bug review:approved status:passing author:me").filters;
        assert!(matches_filters(&e, &f, Some("ada")));
        assert!(!matches_filters(&e, &f, Some("bob")));
        let f = parse_query("-label:BUG").filters;
        assert!(!matches_filters(&e, &f, None));
        let f = parse_query("review:none").filters;
        assert!(!matches_filters(&e, &f, None));
        // Rows with no checks pass a checks filter (the host narrowed them already).
        e.checks_state = None;
        assert!(matches_filters(
            &e,
            &parse_query("status:failing").filters,
            None
        ));
    }

    #[test]
    fn merge_readiness_puts_approved_and_green_first() {
        let mut green = entry(1);
        green.checks_state = Some(ChecksState::Passing);
        green.review_decision = Some(ReviewDecision::Approved);
        let mut conflicting = entry(2);
        conflicting.mergeability = Mergeability::Conflicting;
        let mut draft = entry(3);
        draft.is_draft = true;
        let mut merged = entry(4);
        merged.state = PrState::Merged;
        let mut passing = entry(5);
        passing.checks_state = Some(ChecksState::Passing);
        let order: Vec<u64> = rank_by_readiness(vec![conflicting, merged, draft, passing, green])
            .iter()
            .map(|e| e.number)
            .collect();
        assert_eq!(order, vec![1, 5, 3, 4, 2]);
    }

    #[test]
    fn linked_pull_requests_sort_like_the_list() {
        let link = |number: u64, state: &str| ochre_core::PullRequestLink {
            url: format!("https://github.com/acme/widgets/pull/{number}"),
            host: "github.com".into(),
            repository: "acme/widgets".into(),
            number,
            linked_at: 0,
            state: Some(state.into()),
            title: None,
            watch: None,
            ended_watch: None,
        };
        let links = [
            link(9, "merged"),
            link(3, "open"),
            link(1, "open"),
            link(2, "open"),
        ];
        let mut green = entry(1);
        green.checks_state = Some(ChecksState::Passing);
        green.review_decision = Some(ReviewDecision::Approved);
        let mut failing = entry(2);
        failing.checks_state = Some(ChecksState::Failing);
        let rows = [green, failing];
        let order = |sort| -> Vec<u64> {
            let read = |l: &ochre_core::PullRequestLink| rows.iter().find(|e| e.number == l.number);
            sort_linked(links.iter().collect(), sort, read)
                .iter()
                .map(|l| l.number)
                .collect()
        };
        assert_eq!(order(LinkedSort::Updated), [9, 3, 1, 2]);
        assert_eq!(order(LinkedSort::Number), [1, 2, 3, 9]);
        assert_eq!(order(LinkedSort::Ready), [1, 3, 2, 9]);
        // One nobody has read yet counts as waiting on others.
        assert_eq!(order(LinkedSort::Blocked), [2, 3, 1, 9]);
    }

    #[test]
    fn blocked_on_me_orders_by_what_the_author_must_do() {
        let mut changes = entry(1);
        changes.review_decision = Some(ReviewDecision::ChangesRequested);
        let mut conflicting = entry(2);
        conflicting.mergeability = Mergeability::Conflicting;
        let mut failing = entry(3);
        failing.checks_state = Some(ChecksState::Failing);
        let order: Vec<u64> = rank_blocked_on_author(vec![failing, changes, conflicting])
            .iter()
            .map(|e| e.number)
            .collect();
        assert_eq!(order, vec![2, 1, 3]);
    }

    #[test]
    fn groups_put_authored_before_review_requested_before_others() {
        let mut mine = entry(1);
        mine.author = Some(Actor {
            login: "Me".into(),
            name: None,
            is_bot: false,
        });
        let mut asked = entry(2);
        asked.viewer_review_requested = true;
        let other = entry(3);
        let groups = group_by_involvement(vec![other, asked, mine], Some("me"));
        let keys: Vec<GroupKey> = groups.iter().map(|g| g.key).collect();
        assert_eq!(
            keys,
            vec![
                GroupKey::Authored,
                GroupKey::ReviewRequested,
                GroupKey::Others
            ]
        );
    }

    #[test]
    fn size_and_date_sorts_follow_their_names() {
        let mut big = entry(1);
        big.additions = 500;
        let small = entry(2);
        let groups = vec![Group {
            key: GroupKey::Others,
            entries: vec![small.clone(), big.clone()],
        }];
        let largest = sort_groups(groups.clone(), Sort::Largest, "", Involvement::All);
        assert_eq!(largest[0].entries[0].number, 1);
        let smallest = sort_groups(groups, Sort::Smallest, "", Involvement::All);
        assert_eq!(smallest[0].entries[0].number, 2);
    }

    #[test]
    fn search_ranks_a_number_over_a_title() {
        let a = entry(7);
        let mut b = entry(2);
        b.title = "fix 7 things".into();
        let ranked = rank_matches(vec![b, a], "#7");
        assert_eq!(ranked[0].number, 7);
        assert!(matches_query(&entry(1), "pull 1 ada"));
        assert!(!matches_query(&entry(1), "missing"));
    }

    #[test]
    fn preferences_are_bounded_and_the_default_sort_is_not_stored() {
        let prefs = ListPrefs {
            q: Some("x".repeat(300)),
            sort: Some(Sort::Ready),
            labels: (0..20).map(|n| n.to_string()).collect(),
            ..Default::default()
        };
        let n = prefs.normalized();
        assert_eq!(n.q.as_deref().map(str::len), Some(TEXT_MAX));
        assert_eq!(n.sort, None);
        assert_eq!(n.labels.len(), LABELS_MAX);
        let json = serde_json::to_string(&n).unwrap();
        assert!(json.contains("\"involvement\":\"all\"") && !json.contains("sort"));
    }

    #[test]
    fn saved_views_compare_labels_in_any_order() {
        let prefs = ListPrefs {
            labels: vec!["b".into(), "a".into()],
            ..Default::default()
        };
        let view = SavedView {
            id: "1".into(),
            name: "Mine".into(),
            preferences: ListPrefs {
                labels: vec!["a".into(), "b".into()],
                ..Default::default()
            },
        };
        assert!(view_matches(&view, &prefs));
        assert_eq!(
            view_name_error("  ", std::slice::from_ref(&view), None),
            Some(ViewNameError::Empty)
        );
        assert_eq!(
            view_name_error("mine", std::slice::from_ref(&view), None),
            Some(ViewNameError::Duplicate)
        );
        assert_eq!(view_name_error("mine", &[view], Some("1")), None);
        assert_eq!(
            view_name_error(&"x".repeat(81), &[], None),
            Some(ViewNameError::TooLong)
        );
    }

    #[test]
    fn links_resolve_to_the_project_of_their_repository() {
        let projects = vec![RepositoryProject {
            project_id: "p1".into(),
            title: "widgets".into(),
            host: "github.com".into(),
            repository: "acme/widgets".into(),
        }];
        let t = resolve_link(
            "https://github.com/Acme/Widgets/pull/12#issuecomment-99",
            &projects,
            false,
        )
        .unwrap();
        assert_eq!(
            (t.project_id.as_str(), t.number, t.tab),
            ("p1", 12, LinkTab::Timeline)
        );
        assert!(t.reveal.is_some());
        assert!(resolve_link("https://github.com/other/repo/pull/3", &projects, false).is_none());
        assert!(resolve_link("https://github.com/other/repo/pull/3", &projects, true).is_some());
        assert!(resolve_link("https://example.com/other/repo/pull/3", &projects, true).is_none());
        let files = resolve_link(
            "https://github.com/acme/widgets/pull/4/files",
            &projects,
            false,
        )
        .unwrap();
        assert_eq!(files.tab, LinkTab::Code);
    }

    #[test]
    fn commit_links_parse() {
        assert_eq!(
            parse_commit_url("https://github.com/acme/widgets/commit/ABCDEF1234567"),
            Some((
                "github.com".into(),
                "acme/widgets".into(),
                "abcdef1234567".into()
            ))
        );
        assert_eq!(
            parse_commit_url("https://github.com/acme/widgets/pull/4"),
            None
        );
        assert!(opens_externally(true, false, false));
        assert!(!opens_externally(false, false, false));
    }
}
