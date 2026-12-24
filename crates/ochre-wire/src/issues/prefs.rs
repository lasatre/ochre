//! The issues page's remembered controls and saved views (T3's `issueListPreferences.ts`,
//! `issueSavedViews.ts`, `issuesSearch.logic.ts`) and the pure parts of its list: which rows a
//! search text keeps, the links that open in the app.

use crate::search_fold::fold_search;
use serde::{Deserialize, Serialize};

use super::{Involvement, ListState, Sort, Summary};

const TEXT_MAX: usize = 200;
pub const LABELS_MAX: usize = 20;
/// T3's `SAVED_VIEW_NAME_MAX_LENGTH`.
pub const VIEW_NAME_MAX: usize = 80;

/// The list's controls, kept per device and saved in views. `who` and `status` are T3's key
/// names for involvement and state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListPrefs {
    pub who: Involvement,
    pub status: ListState,
    /// Projects left out of the list, so a project added later shows.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hide_projects: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub label: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    /// `Created` or the default `Updated`.
    pub order: Sort,
}

fn bound(value: &str) -> String {
    value.chars().take(TEXT_MAX).collect()
}

impl ListPrefs {
    /// T3's `issueListPreferences`: bounded text and no empty values.
    pub fn normalized(&self) -> ListPrefs {
        let text = |v: &Option<String>| v.as_deref().filter(|s| !s.is_empty()).map(bound);
        ListPrefs {
            who: self.who,
            status: self.status,
            hide_projects: self.hide_projects.clone(),
            host: text(&self.host),
            q: text(&self.q),
            label: self
                .label
                .iter()
                .take(LABELS_MAX)
                .map(|l| bound(l))
                .collect(),
            assignee: text(&self.assignee),
            order: self.order,
        }
    }

    /// How many controls differ from the defaults (the filter count badge).
    pub fn filter_count(&self) -> usize {
        [
            self.status != ListState::Open,
            self.who != Involvement::All,
            self.host.is_some(),
            self.assignee.is_some(),
            !self.hide_projects.is_empty(),
        ]
        .into_iter()
        .filter(|b| *b)
        .count()
            + self.label.len()
    }
}

/// A saved view: a name and the list's controls.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedView {
    pub id: String,
    pub name: String,
    pub preferences: ListPrefs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
        .any(|v| Some(v.id.as_str()) != editing && v.name.trim().eq_ignore_ascii_case(trimmed))
        .then_some(ViewNameError::Duplicate)
}

/// T3's `issueViewMatches`: the same controls, labels in any order.
pub fn view_matches(view: &SavedView, prefs: &ListPrefs) -> bool {
    let key = |p: &ListPrefs| {
        let mut n = p.normalized();
        n.label.sort();
        n.hide_projects.sort();
        n
    };
    key(&view.preferences) == key(prefs)
}

/// T3's `suggestedName`: assigned lists suggest "Issues Assigned to Me" (the UI resolves the
/// text).
pub fn suggests_assigned_view_name(prefs: &ListPrefs) -> bool {
    prefs.who == Involvement::Assigned
}

/// A key identifying a row across hosts: `tracker`, `host`, `scope`, `key`, project.
pub fn entry_key(tracker: &str, host: &str, scope: &str, key: &str, project_id: &str) -> String {
    format!("{tracker}\u{1}{host}\u{1}{scope}\u{1}{key}\u{1}{project_id}")
}

/// Whether the row survives the typed filter: the tracker searched for the text already; this
/// keeps what the client holds consistent while a new search is in flight.
pub fn matches_text(s: &Summary, text: &str) -> bool {
    let text = fold_search(text.trim());
    text.is_empty()
        || text.split_whitespace().all(|w| {
            fold_search(&s.title).contains(w)
                || fold_search(&s.display_key).contains(w)
                || s.labels.iter().any(|l| fold_search(&l.name).contains(w))
                || fold_search(&s.scope).contains(w)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_are_named_and_matched_like_t3s() {
        let view = SavedView {
            id: "1".into(),
            name: "Mine".into(),
            preferences: ListPrefs {
                who: Involvement::Assigned,
                label: vec!["b".into(), "a".into()],
                ..ListPrefs::default()
            },
        };
        assert_eq!(view_name_error(" ", &[], None), Some(ViewNameError::Empty));
        assert_eq!(
            view_name_error("mine", std::slice::from_ref(&view), None),
            Some(ViewNameError::Duplicate)
        );
        assert_eq!(
            view_name_error("mine", std::slice::from_ref(&view), Some("1")),
            None
        );
        assert_eq!(
            view_name_error(&"x".repeat(81), &[], None),
            Some(ViewNameError::TooLong)
        );
        let same_in_other_order = ListPrefs {
            who: Involvement::Assigned,
            label: vec!["a".into(), "b".into()],
            ..ListPrefs::default()
        };
        assert!(view_matches(&view, &same_in_other_order));
        assert!(!view_matches(&view, &ListPrefs::default()));
        assert!(suggests_assigned_view_name(&view.preferences));
    }

    #[test]
    fn preferences_are_bounded_and_counted() {
        let p = ListPrefs {
            q: Some(String::new()),
            host: Some("h".repeat(300)),
            label: (0..30).map(|i| i.to_string()).collect(),
            status: ListState::Closed,
            ..ListPrefs::default()
        };
        let n = p.normalized();
        assert_eq!(n.q, None);
        assert_eq!(n.host.expect("kept").chars().count(), 200);
        assert_eq!(n.label.len(), LABELS_MAX);
        assert_eq!(p.filter_count(), 1 + 1 + 30);
    }
}
