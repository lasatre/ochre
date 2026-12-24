//! T3's issues page (`routes/_chat.issues.tsx`, `components/issue/IssuesPage.tsx`,
//! `IssueRow.tsx`, `IssueListFilterPickers.tsx`): every project's issues, from its git host's
//! tracker and the Linear teams and Jira projects bound to it, on one list with the controls
//! T3 has (status, who, labels, assignee, projects, host, order, search) and saved views, and
//! the selected issue's detail beside it ([`crate::issue_detail`]).

use std::collections::BTreeMap;

use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use ochre_core::ProjectId;
use ochre_i18n::{Msg, jsx, msg, t};
use ochre_wire::issues::prefs::{self};
use ochre_wire::issues::prefs::{ListPrefs, SavedView, VIEW_NAME_MAX, ViewNameError, entry_key};
use ochre_wire::issues::service::{IssueError, ListEntry, ListInput, ListResult, Ref};
use ochre_wire::issues::{Category, Involvement, ListState, Sort, State as IssueState};
use rune::{Color, El, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Kit, Menu, MenuEntry, MenuItem, ScrollBar as _,
};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::pr_filters::trigger;
use crate::view::glyph;

/// T3's `PAGE_SIZE`.
const PAGE_SIZE: u64 = 50;
/// T3 sends the typed search after this long without a keystroke.
const SEARCH_DEBOUNCE: f64 = 0.3;

pub(crate) enum ListLoad {
    Loading,
    Loaded,
}

/// Which dropdown of the page is open (one at a time).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Dropdown {
    #[default]
    None,
    Sort,
    Filters(FilterSub),
    Views,
    Host,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FilterSub {
    #[default]
    None,
    Status,
    Who,
    Labels,
    Assignee,
    Project,
}

/// An answer of the page's background reads.
pub(crate) enum Reply {
    List {
        seq: u64,
        more: bool,
        result: Box<ListResult>,
    },
    Detail {
        key: String,
        result: Result<Box<ochre_wire::issues::Detail>, IssueError>,
    },
    Comments {
        key: String,
        result: Result<ochre_wire::issues::CommentsPage, IssueError>,
    },
    Acted {
        key: String,
        action: &'static str,
        result: Result<(), IssueError>,
    },
    Candidates {
        key: String,
        result: Result<ochre_wire::issues::Candidates, IssueError>,
    },
    /// The people a search of the assignee picker found.
    People {
        key: String,
        seq: u64,
        result: Result<ochre_wire::issues::Candidates, IssueError>,
    },
    /// A linked issue's state, read for a thread's row.
    Linked {
        identity: String,
        result: Result<Box<ochre_wire::issues::Detail>, IssueError>,
    },
    /// A link opened from elsewhere resolved to its detail.
    Trackers(Box<ochre_wire::issues::connections::ConnectionList>),
    Connected(Result<Box<ochre_wire::issues::connections::Connection>, String>),
    Bound(Result<(), String>),
}

#[derive(Default)]
pub(crate) struct ViewsUi {
    pub(crate) selected: Option<String>,
    pub(crate) editor: Option<ViewEditor>,
}

pub(crate) struct ViewEditor {
    pub(crate) id: Option<String>,
    pub(crate) name: TextEdit,
}

/// A linked issue's last read state, for a thread row.
pub(crate) struct LinkedState {
    pub(crate) state: IssueState,
    pub(crate) comment_count: u64,
    pub(crate) assignees: Vec<String>,
    pub(crate) at: f64,
}

/// The page's state, boxed in the app.
#[derive(Default)]
pub(crate) struct IssuePage {
    pub(crate) open: bool,
    pub(crate) q: TextEdit,
    pub(crate) q_at: Option<f64>,
    pub(crate) q_sent: String,
    pub(crate) list: Option<ListResult>,
    pub(crate) entries: Vec<ListEntry>,
    pub(crate) load: Option<ListLoad>,
    pub(crate) loading_more: bool,
    pub(crate) seq: u64,
    pub(crate) menu: Dropdown,
    pub(crate) views: ViewsUi,
    /// The issue shown beside the list, by key.
    pub(crate) selected: Option<String>,
    pub(crate) details: BTreeMap<String, Box<crate::issue_detail::DetailView>>,
    /// The refs of every issue opened, so a tab of a thread's panel can find its issue.
    pub(crate) refs: BTreeMap<String, Ref>,
    pub(crate) projects: Vec<(String, String)>,
    /// The issue whose "Link issue to a thread" dialog is open.
    pub(crate) link_picker: Option<String>,
    pub(crate) linked: BTreeMap<String, LinkedState>,
    pub(crate) linked_pending: std::collections::BTreeSet<String>,
    pub(crate) linked_next: f64,
    /// The thread details card lists every linked issue, not only the first.
    pub(crate) linked_expanded: bool,
    /// Settings: the standalone trackers and their editing state.
    pub(crate) trackers: Option<Box<ochre_wire::issues::connections::ConnectionList>>,
    pub(crate) tracker_ui: crate::issue_settings::TrackerUi,
}

impl IssuePage {
    pub(crate) fn is_loading(&self) -> bool {
        matches!(self.load, Some(ListLoad::Loading))
    }
}

pub(crate) const SORTS: [(Sort, Msg); 2] = [
    (Sort::Updated, msg!("Recently updated")),
    (Sort::Created, msg!("Newest", context = "sort order")),
];

pub(crate) const INVOLVEMENTS: [(Involvement, Msg); 4] = [
    (Involvement::All, msg!("Everyone", context = "issue filter")),
    (Involvement::Assigned, msg!("Assigned to me")),
    (Involvement::Authored, msg!("Opened by me")),
    (Involvement::Mentioned, msg!("Mentioning me")),
];

pub(crate) const STATES: [(ListState, Msg); 3] = [
    (ListState::Open, msg!("Open", context = "issue state")),
    (ListState::Closed, msg!("Closed", context = "issue state")),
    (ListState::All, msg!("All", context = "issue filter")),
];

pub(crate) fn tracker_name(tracker: &str) -> String {
    match tracker {
        "github" => "GitHub".to_owned(),
        "linear" => "Linear".to_owned(),
        "jira" => "Jira".to_owned(),
        other => other.to_owned(),
    }
}

pub(crate) fn key_of(e: &ListEntry) -> String {
    entry_key(
        &e.summary.tracker,
        &e.summary.host,
        &e.summary.scope,
        &e.summary.key,
        e.project_id.as_str(),
    )
}

pub(crate) fn ref_of(e: &ListEntry) -> Ref {
    Ref {
        project_id: e.project_id.clone(),
        tracker: e.summary.tracker.clone(),
        host: Some(e.summary.host.clone()),
        scope: e.summary.scope.clone(),
        key: e.summary.key.clone(),
    }
}

pub(crate) fn key_of_ref(r: &Ref) -> String {
    entry_key(
        &r.tracker,
        r.host.as_deref().unwrap_or_default(),
        &r.scope,
        &r.key,
        r.project_id.as_str(),
    )
}

impl AppState {
    pub(crate) fn issue_prefs(&self) -> &ListPrefs {
        &self.settings.issues.list
    }

    pub(crate) fn save_issue_prefs(&mut self) {
        self.settings.issues.list = self.settings.issues.list.normalized();
        self.write_settings(|state, saved| {
            if let Err(error) = saved {
                state.settings_error = Some(error);
            }
        });
    }

    /// Opens the page with the controls it was left with (T3's `readIssueListPreferences`).
    pub(crate) fn open_issues(&mut self) {
        self.close_usage();
        self.close_workflows();
        self.close_pr_page();
        self.settings_open = false;
        let prefs = self.settings.issues.list.clone();
        let projects = self.read_projects();
        let page = &mut self.issues;
        page.open = true;
        page.menu = Dropdown::None;
        page.q.replace_text(prefs.q.as_deref().unwrap_or_default());
        page.q_sent = prefs.q.clone().unwrap_or_default();
        page.projects = projects
            .into_iter()
            .filter(|p| p.archived_at.is_none())
            .map(|p| (p.id.to_string(), p.name))
            .collect();
        self.load_issue_list(false);
    }

    pub(crate) fn close_issues_page(&mut self) {
        self.issues.open = false;
        self.issues.menu = Dropdown::None;
    }

    pub(crate) fn toggle_issues_page(&mut self) {
        if self.issues.open {
            self.close_issues_page();
        } else {
            self.open_issues();
        }
    }

    /// Escape closes an open menu, then the page.
    pub(crate) fn issues_key(&mut self, event: &rune::KeyEvent, typing: bool) -> bool {
        if !self.issues.open || typing || !matches!(event.key, rune::Key::Escape) {
            return false;
        }
        if self.issues.menu != Dropdown::None {
            self.issues.menu = Dropdown::None;
        } else if self.issues.views.editor.is_some() {
            self.issues.views.editor = None;
        } else if self.issues.link_picker.is_some() {
            self.issues.link_picker = None;
        } else {
            self.close_issues_page();
        }
        true
    }

    /// The listing the controls ask for.
    fn issue_list_input(&self, cursors: Option<BTreeMap<String, String>>) -> ListInput {
        let prefs = self.issue_prefs();
        let q = self.issues.q.text.trim().to_owned();
        ListInput {
            state: prefs.status,
            involvement: prefs.who,
            project_id: None,
            exclude_project_ids: prefs
                .hide_projects
                .iter()
                .map(|p| ProjectId::from(p.as_str()))
                .collect(),
            host: prefs.host.clone(),
            limit: Some(PAGE_SIZE),
            cursors,
            query: (!q.is_empty()).then(|| q.chars().take(200).collect()),
            labels: prefs.label.clone(),
            assignee: prefs.assignee.clone(),
            sort: prefs.order,
        }
    }

    /// Reads the first page again, or the next of every scope that has one.
    pub(crate) fn load_issue_list(&mut self, more: bool) {
        self.issues.seq += 1;
        let seq = self.issues.seq;
        let cursors = if more {
            self.issues
                .list
                .as_ref()
                .map(|l| l.next_cursors.clone())
                .filter(|c| !c.is_empty())
        } else {
            None
        };
        if more && cursors.is_none() {
            return;
        }
        if more {
            self.issues.loading_more = true;
        } else {
            self.issues.load = Some(ListLoad::Loading);
            self.issues.loading_more = false;
        }
        let input = self.issue_list_input(cursors);
        let api = self.issue_api();
        self.spawn_message(async move {
            let result = api.list(input).await;
            Incoming::Issue(Box::new(Reply::List {
                seq,
                more,
                result: Box::new(result),
            }))
        });
    }

    pub(crate) fn refresh_issue_list(&mut self) {
        self.load_issue_list(false);
        if let Some(key) = self.issues.selected.clone() {
            self.load_issue_detail(&key);
        }
    }

    /// A control of the list changed: stored, and the trackers asked again.
    pub(crate) fn update_issue_prefs(&mut self, change: impl FnOnce(&mut ListPrefs)) {
        change(&mut self.settings.issues.list);
        self.save_issue_prefs();
        self.issues.q.replace_text(
            self.settings
                .issues
                .list
                .q
                .clone()
                .unwrap_or_default()
                .as_str(),
        );
        self.issues.q_sent = self.issues.q.text.trim().to_owned();
        self.load_issue_list(false);
    }

    pub(crate) fn issue_query_edited(&mut self) {
        self.issues.q_at = Some(self.clock);
        let q = self.issues.q.text.trim().to_owned();
        self.settings.issues.list.q = (!q.is_empty()).then_some(q);
    }

    pub(crate) fn submit_issue_query(&mut self) {
        let q = self.issues.q.text.trim().to_owned();
        self.issues.q_at = None;
        self.settings.issues.list.q = (!q.is_empty()).then_some(q.clone());
        self.save_issue_prefs();
        if q != self.issues.q_sent {
            self.issues.q_sent = q;
            self.load_issue_list(false);
        }
    }

    pub(crate) fn issue_page_tick(&mut self, clock: f64, tx: &mut Tx) -> bool {
        if !self.issues.open {
            return false;
        }
        match self.issues.q_at {
            Some(at) if clock - at >= SEARCH_DEBOUNCE => {
                self.issues.q_at = None;
                self.submit_issue_query();
                true
            }
            Some(at) => {
                tx.wake_at(at + SEARCH_DEBOUNCE);
                false
            }
            None => false,
        }
    }

    pub(crate) fn issue_reply(&mut self, reply: Reply) {
        match reply {
            Reply::List { seq, more, result } => {
                if seq != self.issues.seq {
                    return;
                }
                let result = *result;
                if more {
                    let held = std::mem::take(&mut self.issues.entries);
                    let mut all = held;
                    for e in &result.entries {
                        if !all.iter().any(|h| key_of(h) == key_of(e)) {
                            all.push(e.clone());
                        }
                    }
                    self.issues.entries = all;
                    self.issues.loading_more = false;
                } else {
                    self.issues.entries = result.entries.clone();
                }
                self.issues.list = Some(result);
                self.issues.load = Some(ListLoad::Loaded);
            }
            Reply::Trackers(list) => self.issues.trackers = Some(list),
            Reply::Connected(result) => self.issue_connected(result),
            Reply::Bound(result) => self.issue_bound(result),
            Reply::Linked { identity, result } => {
                self.issues.linked_pending.remove(&identity);
                if let Ok(d) = result {
                    self.issues.linked.insert(
                        identity,
                        LinkedState {
                            state: d.summary.state.clone(),
                            comment_count: d.summary.comment_count,
                            assignees: d
                                .summary
                                .assignees
                                .iter()
                                .map(|a| a.login.clone())
                                .collect(),
                            at: self.clock,
                        },
                    );
                }
            }
            other => self.issue_detail_reply(other),
        }
    }

    /// The rows as shown: the held rows through the typed text and the hidden projects.
    pub(crate) fn issue_rows(&self) -> Vec<&ListEntry> {
        let text = self.issues.q.text.clone();
        let hidden = &self.issue_prefs().hide_projects;
        let mut rows: Vec<&ListEntry> = self
            .issues
            .entries
            .iter()
            .filter(|e| !hidden.iter().any(|h| h == e.project_id.as_str()))
            .filter(|e| prefs::matches_text(&e.summary, &text))
            .collect();
        let created = self.issue_prefs().order == Sort::Created;
        rows.sort_by(|a, b| {
            let field = |e: &ListEntry| {
                if created {
                    e.summary.created_at.clone()
                } else {
                    e.summary.updated_at.clone()
                }
            };
            let time = |s: &str| {
                chrono::DateTime::parse_from_rfc3339(s).map_or(i64::MIN, |d| d.timestamp_millis())
            };
            time(&field(b))
                .cmp(&time(&field(a)))
                .then(field(b).cmp(&field(a)))
        });
        rows
    }
}

// ---- The page ----

pub(crate) fn page(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    if state.compact() {
        dialogs(state, kit, overlays);
        let bar = crate::compact::bar(state, kit, &t!("Issues"), None);
        let page = col()
            .key("issues-page")
            .w_full()
            .h_full()
            .min_h(0.0)
            .child(bar);
        return page.child(match &state.issues.selected {
            Some(key) => col()
                .key("issue-detail-panel")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .child(crate::issue_detail::detail_body(
                    state, key, false, kit, overlays,
                )),
            None => list_column(state, kit, overlays),
        });
    }
    let list = list_column(state, kit, overlays);
    let mut body = row()
        .key("issues-page-body")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(list);
    if let Some(key) = &state.issues.selected {
        body = body.child(
            col()
                .key("issue-detail-panel")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .h_full()
                .border_sides([0.0, 1.0, 0.0, 0.0], kit.c.border_muted)
                .child(crate::issue_detail::detail_body(
                    state, key, false, kit, overlays,
                )),
        );
    }
    dialogs(state, kit, overlays);
    col()
        .key("issues-page")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .fill(kit.c.bg_base)
        .child(header(kit))
        .child(body)
}

fn header(kit: &Kit) -> El {
    row()
        .w_full()
        .h(crate::frame::bar(48.0))
        .pl(20.0)
        .pr(crate::frame::end(8.0))
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(
            text(t!("Issues"))
                .key("issues-title")
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(el().grow(1.0))
        .child(crate::pr_page::icon_button(
            "issues-close",
            &icons::CLOSE,
            &t!("Close issues"),
            kit,
            |state| state.close_issues_page(),
        ))
}

fn list_column(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let toolbar = toolbar(state, kit, overlays);
    let body = list_body(state, kit);
    col()
        .key("issues-list-column")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .child(
            col()
                .key("issues-list-scroll")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .px(16.0)
                .pt(12.0)
                .pb(24.0)
                .gap(12.0)
                .child(toolbar)
                .child(body)
                .scroll_bar(kit),
        )
}

fn open_dropdown(state: &mut AppState, menu: Dropdown) {
    state.issues.menu = if state.issues.menu == menu {
        Dropdown::None
    } else {
        menu
    };
}

fn close(state: &mut AppState) {
    state.issues.menu = Dropdown::None;
}

fn toolbar(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let busy = state.issues.q_at.is_some() || state.issues.is_loading();
    let search = row()
        .grow(1.0)
        .shrink()
        .min_w(120.0)
        .h(32.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_muted)
        .child(glyph(&icons::SEARCH, 14.0, kit.c.icon_muted))
        .child(
            TextInput::new(&state.issues.q)
                .label(t!("Search issues"))
                .placeholder(t!("Search issues"))
                .width(None)
                .on_edit(|state: &mut AppState| &mut state.issues.q)
                .on_change(|state: &mut AppState, _| state.issue_query_edited())
                .on_submit(|state: &mut AppState, _| state.submit_issue_query())
                .on_key(|state: &mut AppState, event, _| {
                    if matches!(event.key, rune::Key::Escape) && !state.issues.q.text.is_empty() {
                        state.issues.q.replace_text("");
                        state.issue_query_edited();
                        return true;
                    }
                    false
                })
                .plain()
                .build(kit)
                .key("issues-search")
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .children(busy.then(|| {
            text("…")
                .key("issues-search-busy")
                .font(kit.ty.small)
                .color(kit.c.text_faint)
        }));
    let search = if state.compact() {
        row().w_full().child(search.h(44.0))
    } else {
        search
    };
    let mut bar = crate::layout::flow(row())
        .key("issues-toolbar")
        .w_full()
        .gap(8.0)
        .center_y()
        .wrap()
        .child(search)
        .child(sort_menu(state, kit, overlays))
        .child(filters_menu(state, kit, overlays))
        .child(views_menu(state, kit, overlays));
    if let Some(list) = state.issues.list.as_ref()
        && list.trackers.len() > 1
    {
        bar = bar.child(host_menu(state, kit, overlays));
    }
    bar.child(crate::pr_page::icon_button(
        "issues-refresh",
        &icons::REFRESH,
        &t!("Refresh issues"),
        kit,
        |state| state.refresh_issue_list(),
    ))
}

fn sort_menu(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let current = state.issue_prefs().order;
    let mut menu = Menu::new("issues-sort")
        .label(t!("Sort issues"))
        .trigger(
            trigger(
                "issues-sort-trigger",
                Some(&icons::ARROW_RIGHT_LEFT),
                t!("Sort", context = "verb, sort a list"),
                t!("Sort issues"),
                None,
                kit,
            )
            .on_press(|state: &mut AppState| open_dropdown(state, Dropdown::Sort)),
        )
        .open(state.issues.menu == Dropdown::Sort)
        .on_close(close);
    for (sort, label) in SORTS {
        menu = menu.item(
            MenuItem::new(label.text())
                .key(format!("issues-sort-{sort:?}"))
                .checked(sort == current)
                .on_select(move |state: &mut AppState| {
                    state.issues.menu = Dropdown::None;
                    state.update_issue_prefs(|p| p.order = sort);
                }),
        );
    }
    menu.build(kit, overlays)
}

fn radio<T: Copy + PartialEq + 'static>(
    key: &str,
    options: &[(T, String)],
    current: T,
    apply: impl Fn(&mut ListPrefs, T) + Clone + 'static,
) -> Vec<MenuEntry> {
    options
        .iter()
        .enumerate()
        .map(|(i, (value, label))| {
            let (value, apply) = (*value, apply.clone());
            MenuEntry::item(
                MenuItem::new(label.clone())
                    .key(format!("{key}-{i}"))
                    .checked(value == current)
                    .on_select(move |state: &mut AppState| {
                        state.issues.menu = Dropdown::None;
                        state.update_issue_prefs(|p| apply(p, value));
                    }),
            )
        })
        .collect()
}

fn sub(
    label: String,
    key: &str,
    which: FilterSub,
    open: FilterSub,
    entries: Vec<MenuEntry>,
) -> MenuItem {
    MenuItem::new(label)
        .key(key)
        .submenu(entries, open == which)
        .submenu_min_width(180.0)
        .on_submenu(move |state: &mut AppState, on| {
            if on {
                state.issues.menu = Dropdown::Filters(which);
            } else if state.issues.menu == Dropdown::Filters(which) {
                state.issues.menu = Dropdown::Filters(FilterSub::None);
            }
        })
}

/// The labels and people of the rows held, most used first (T3 reads a scope's own candidates;
/// the rows are what is at hand without one more request).
fn facets(entries: &[ListEntry]) -> (Vec<String>, Vec<String>) {
    let mut labels: BTreeMap<String, usize> = BTreeMap::new();
    let mut people: BTreeMap<String, usize> = BTreeMap::new();
    for e in entries {
        for l in &e.summary.labels {
            *labels.entry(l.name.clone()).or_default() += 1;
        }
        for a in &e.summary.assignees {
            *people.entry(a.login.clone()).or_default() += 1;
        }
    }
    let ranked = |m: BTreeMap<String, usize>| {
        let mut v: Vec<_> = m.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        v.into_iter().map(|(n, _)| n).collect()
    };
    (ranked(labels), ranked(people))
}

fn filters_menu(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let prefs = state.issue_prefs().clone();
    let open = match state.issues.menu {
        Dropdown::Filters(sub) => Some(sub),
        _ => None,
    };
    let open_sub = open.unwrap_or(FilterSub::None);
    let count = prefs.filter_count();
    let states: Vec<(ListState, String)> = STATES.iter().map(|(v, m)| (*v, m.text())).collect();
    let who: Vec<(Involvement, String)> =
        INVOLVEMENTS.iter().map(|(v, m)| (*v, m.text())).collect();
    let (labels, people) = facets(&state.issues.entries);

    let mut label_names = prefs.label.clone();
    for l in labels {
        if !label_names.iter().any(|n| n.eq_ignore_ascii_case(&l)) {
            label_names.push(l);
        }
    }
    let mut label_entries = vec![];
    if label_names.is_empty() {
        label_entries.push(MenuEntry::Label(t!("No labels found")));
    }
    for name in label_names.into_iter().take(24) {
        let on = prefs.label.iter().any(|n| n.eq_ignore_ascii_case(&name));
        label_entries.push(MenuEntry::item(
            MenuItem::new(name.clone())
                .key(format!("issues-label-{name}"))
                .checked(on)
                .on_select(move |state: &mut AppState| {
                    state.issues.menu = Dropdown::None;
                    let name = name.clone();
                    state.update_issue_prefs(|p| {
                        if let Some(at) = p.label.iter().position(|n| n.eq_ignore_ascii_case(&name))
                        {
                            p.label.remove(at);
                        } else if p.label.len() < prefs::LABELS_MAX {
                            p.label.push(name);
                        }
                    });
                }),
        ));
    }

    let mut assignee_entries = vec![MenuEntry::item(
        MenuItem::new(jsx!("Anyone"))
            .key("issues-assignee-anyone")
            .checked(prefs.assignee.is_none())
            .on_select(|state: &mut AppState| {
                state.issues.menu = Dropdown::None;
                state.update_issue_prefs(|p| p.assignee = None);
            }),
    )];
    let mut seen: Vec<String> = vec![];
    for login in prefs.assignee.iter().cloned().chain(people) {
        if seen.iter().any(|s| s.eq_ignore_ascii_case(&login)) {
            continue;
        }
        seen.push(login.clone());
        let checked = prefs
            .assignee
            .as_deref()
            .is_some_and(|a| a.eq_ignore_ascii_case(&login));
        assignee_entries.push(MenuEntry::item(
            MenuItem::new(login.clone())
                .key(format!("issues-assignee-{login}"))
                .checked(checked)
                .on_select(move |state: &mut AppState| {
                    state.issues.menu = Dropdown::None;
                    let login = login.clone();
                    state.update_issue_prefs(|p| p.assignee = Some(login));
                }),
        ));
        if seen.len() >= 12 {
            break;
        }
    }

    let mut project_entries = vec![];
    for (id, title) in &state.issues.projects {
        let hidden = prefs.hide_projects.iter().any(|h| h == id);
        let id = id.clone();
        project_entries.push(MenuEntry::item(
            MenuItem::new(title.clone())
                .key(format!("issues-project-{id}"))
                .checked(!hidden)
                .on_select(move |state: &mut AppState| {
                    state.issues.menu = Dropdown::None;
                    let id = id.clone();
                    state.update_issue_prefs(|p| {
                        if let Some(at) = p.hide_projects.iter().position(|h| *h == id) {
                            p.hide_projects.remove(at);
                        } else {
                            p.hide_projects.push(id);
                        }
                    });
                }),
        ));
    }
    if !prefs.hide_projects.is_empty() {
        project_entries.push(MenuEntry::item(
            MenuItem::new(t!("Show all projects"))
                .key("issues-project-all")
                .on_select(|state: &mut AppState| {
                    state.issues.menu = Dropdown::None;
                    state.update_issue_prefs(|p| p.hide_projects.clear());
                }),
        ));
    }

    let badge = (count > 0).then(|| count.to_string());
    let menu = Menu::new("issues-filters")
        .label(t!("Filters"))
        .trigger(
            trigger(
                "issues-filters-trigger",
                Some(&icons::SLIDERS),
                t!("Filters"),
                t!("Filters"),
                badge,
                kit,
            )
            .on_press(|state: &mut AppState| {
                open_dropdown(state, Dropdown::Filters(FilterSub::None))
            }),
        )
        .open(open.is_some())
        .on_close(close)
        .min_width(200.0)
        .item(sub(
            t!("Status", context = "issue filter"),
            "issues-filter-status",
            FilterSub::Status,
            open_sub,
            radio("issues-status", &states, prefs.status, |p, v| p.status = v),
        ))
        .item(sub(
            t!("Who", context = "issue filter"),
            "issues-filter-who",
            FilterSub::Who,
            open_sub,
            radio("issues-who", &who, prefs.who, |p, v| p.who = v),
        ))
        .separator()
        .item(sub(
            jsx!("Labels"),
            "issues-filter-labels",
            FilterSub::Labels,
            open_sub,
            label_entries,
        ))
        .item(sub(
            jsx!("Assignee"),
            "issues-filter-assignee",
            FilterSub::Assignee,
            open_sub,
            assignee_entries,
        ))
        .separator()
        .item(sub(
            t!("Project", context = "issue filter"),
            "issues-filter-project",
            FilterSub::Project,
            open_sub,
            project_entries,
        ));
    menu.build(kit, overlays)
}

fn host_menu(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let current = state.issue_prefs().host.clone();
    let trackers = state
        .issues
        .list
        .as_ref()
        .map(|l| l.trackers.clone())
        .unwrap_or_default();
    let label_of = |host: &str| {
        trackers
            .iter()
            .find(|t| t.host == host)
            .map_or_else(|| host.to_owned(), |t| tracker_name(&t.tracker))
    };
    let label = current
        .as_deref()
        .map_or_else(|| t!("All", context = "issue filter"), label_of);
    let mut menu = Menu::new("issues-host")
        .label(t!("Filter by provider"))
        .trigger(
            trigger(
                "issues-host-trigger",
                Some(&icons::GLOBE),
                label,
                t!("Filter by provider"),
                None,
                kit,
            )
            .on_press(|state: &mut AppState| open_dropdown(state, Dropdown::Host)),
        )
        .open(state.issues.menu == Dropdown::Host)
        .on_close(close);
    let all = std::iter::once((None, t!("All", context = "issue filter")));
    // A remembered host no project is on any more stays listed, so the filter can be taken off.
    let mut hosts: Vec<(Option<String>, String)> = trackers
        .iter()
        .map(|t| {
            let name = tracker_name(&t.tracker);
            let label = if name == t.host {
                t.host.clone()
            } else {
                format!("{name} ({})", t.host)
            };
            let label = if t.configured {
                label
            } else {
                format!(
                    "{label}: {}",
                    t.detail.clone().unwrap_or_else(|| t!("Unavailable"))
                )
            };
            (Some(t.host.clone()), label)
        })
        .collect();
    if let Some(c) = &current
        && !hosts.iter().any(|(h, _)| h.as_deref() == Some(c))
    {
        hosts.insert(0, (Some(c.clone()), c.clone()));
    }
    for (i, (value, label)) in all.chain(hosts).enumerate() {
        let checked = current == value;
        menu = menu.item(
            MenuItem::new(label)
                .key(format!("issues-host-{i}"))
                .checked(checked)
                .on_select(move |state: &mut AppState| {
                    state.issues.menu = Dropdown::None;
                    let value = value.clone();
                    state.update_issue_prefs(|p| p.host = value);
                }),
        );
    }
    menu.build(kit, overlays)
}

// ---- Saved views ----

impl AppState {
    pub(crate) fn issue_views(&self) -> &[SavedView] {
        &self.settings.issues.views
    }

    pub(crate) fn issue_selected_view(&self) -> Option<&SavedView> {
        let prefs = self.issue_prefs();
        self.issue_views()
            .iter()
            .find(|v| Some(&v.id) == self.issues.views.selected.as_ref())
            .or_else(|| {
                self.issue_views()
                    .iter()
                    .find(|v| prefs::view_matches(v, prefs))
            })
    }

    fn apply_issue_view(&mut self, id: &str) {
        let Some(view) = self.issue_views().iter().find(|v| v.id == id).cloned() else {
            return;
        };
        self.issues.views.selected = Some(view.id.clone());
        let prefs = view.preferences.normalized();
        self.update_issue_prefs(|p| *p = prefs);
    }

    fn open_issue_view_editor(&mut self, id: Option<String>, name: &str, tx: &mut Tx) {
        let mut edit = TextEdit::default();
        edit.replace_text(name);
        self.issues.views.editor = Some(ViewEditor { id, name: edit });
        tx.focus_when_shown("issues-view-name", true);
    }

    pub(crate) fn save_issue_view(&mut self) {
        let Some(editor) = &self.issues.views.editor else {
            return;
        };
        if prefs::view_name_error(&editor.name.text, self.issue_views(), editor.id.as_deref())
            .is_some()
        {
            return;
        }
        let name = editor.name.text.trim().to_owned();
        let editing = editor.id.clone();
        let current = self.issue_prefs().normalized();
        let id = match &editing {
            Some(id) => {
                if let Some(v) = self.settings.issues.views.iter_mut().find(|v| &v.id == id) {
                    v.name = name;
                }
                id.clone()
            }
            None => {
                let id = format!("view-{}", crate::app::now_ms());
                self.settings.issues.views.push(SavedView {
                    id: id.clone(),
                    name,
                    preferences: current,
                });
                id
            }
        };
        self.issues.views.selected = Some(id);
        self.issues.views.editor = None;
        self.save_issue_prefs();
    }

    fn update_issue_view(&mut self, id: &str) {
        let current = self.issue_prefs().normalized();
        if let Some(v) = self.settings.issues.views.iter_mut().find(|v| v.id == id) {
            v.preferences = current;
        }
        self.save_issue_prefs();
    }

    fn delete_issue_view(&mut self, id: &str) {
        self.settings.issues.views.retain(|v| v.id != id);
        self.issues.views.selected = None;
        self.save_issue_prefs();
    }
}

fn views_menu(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let prefs = state.issue_prefs();
    let selected = state.issue_selected_view().cloned();
    let modified = selected
        .as_ref()
        .is_some_and(|v| !prefs::view_matches(v, prefs));
    let label = selected.as_ref().map_or_else(
        || t!("Views", context = "saved filter views menu"),
        |v| v.name.clone(),
    );
    let trigger_el = trigger(
        "issues-views-trigger",
        Some(&icons::BOOKMARK),
        label,
        t!("Saved issue views"),
        modified.then(|| "*".to_owned()),
        kit,
    )
    .on_press(|state: &mut AppState| open_dropdown(state, Dropdown::Views));
    let mut menu = Menu::new("issues-views")
        .label(t!("Saved issue views"))
        .trigger(trigger_el)
        .open(state.issues.menu == Dropdown::Views)
        .on_close(close)
        .min_width(220.0);
    for view in state.issue_views() {
        let id = view.id.clone();
        let current = selected.as_ref().is_some_and(|s| s.id == view.id) && !modified;
        menu = menu.item(
            MenuItem::new(view.name.clone())
                .key(format!("issues-view-{}", view.id))
                .icon(&icons::BOOKMARK)
                .checked(current)
                .on_select(move |state: &mut AppState| {
                    state.issues.menu = Dropdown::None;
                    state.apply_issue_view(&id);
                }),
        );
    }
    if !state.issue_views().is_empty() {
        menu = menu.separator();
    }
    let suggest = prefs::suggests_assigned_view_name(prefs);
    menu = menu.item(
        MenuItem::new(t!("Save current view…"))
            .key("issues-view-save")
            .icon(&icons::PLUS)
            .on_select_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.issues.menu = Dropdown::None;
                let name = if suggest {
                    t!("Issues Assigned to Me")
                } else {
                    String::new()
                };
                state.open_issue_view_editor(None, &name, tx);
            }),
    );
    if let Some(view) = selected {
        if modified {
            let id = view.id.clone();
            menu = menu.item(
                MenuItem::new(jsx!("Update saved view"))
                    .key("issues-view-update")
                    .on_select(move |state: &mut AppState| {
                        state.issues.menu = Dropdown::None;
                        state.update_issue_view(&id);
                    }),
            );
        }
        let (rename_id, rename_name) = (view.id.clone(), view.name.clone());
        let delete_id = view.id.clone();
        menu = menu
            .item(
                MenuItem::new(jsx!("Rename view…"))
                    .key("issues-view-rename")
                    .on_select_tx(move |state: &mut AppState, tx: &mut Tx| {
                        state.issues.menu = Dropdown::None;
                        state.open_issue_view_editor(Some(rename_id.clone()), &rename_name, tx);
                    }),
            )
            .item(
                MenuItem::new(jsx!("Delete view"))
                    .key("issues-view-delete")
                    .danger(true)
                    .on_select(move |state: &mut AppState| {
                        state.issues.menu = Dropdown::None;
                        state.delete_issue_view(&delete_id);
                    }),
            );
    }
    menu.build(kit, overlays)
}

fn name_error(error: &ViewNameError) -> String {
    match error {
        ViewNameError::Empty => t!("Enter a name for this view."),
        ViewNameError::TooLong => t!("Use {max} characters or fewer.", max = VIEW_NAME_MAX),
        ViewNameError::Duplicate => t!("A view with this name already exists."),
    }
}

fn dialogs(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    view_dialog(state, kit, overlays);
    crate::issue_detail::link_picker(state, kit, overlays);
}

fn view_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(editor) = &state.issues.views.editor else {
        return;
    };
    let error =
        prefs::view_name_error(&editor.name.text, state.issue_views(), editor.id.as_deref());
    let title = if editor.id.is_some() {
        t!("Rename issue view")
    } else {
        t!("Save issue view")
    };
    let mut body = col().w_full().px(16.0).pb(4.0).gap(6.0).child(
        text(jsx!("View name"))
            .font(kit.ty.small_medium)
            .color(kit.c.text_base),
    );
    body = body.child(
        TextInput::new(&editor.name)
            .label(jsx!("View name"))
            .placeholder(t!("Issues Assigned to Me"))
            .width(None)
            .on_edit(|state: &mut AppState| {
                &mut state
                    .issues
                    .views
                    .editor
                    .get_or_insert_with(|| ViewEditor {
                        id: None,
                        name: TextEdit::default(),
                    })
                    .name
            })
            .on_submit(|state: &mut AppState, _| state.save_issue_view())
            .build(kit)
            .key("issues-view-name"),
    );
    if let (Some(e), false) = (&error, editor.name.text.is_empty()) {
        body = body.child(
            text(name_error(e))
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap(),
        );
    }
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.issues.views.editor = None)
                .build(kit)
                .key("issues-view-cancel"),
        )
        .child(
            Button::new(jsx!("Save"))
                .control_size(ControlSize::Regular)
                .disabled(error.is_some())
                .on_press(|state: &mut AppState| state.save_issue_view())
                .build(kit)
                .key("issues-view-confirm"),
        );
    Dialog::new("issues-view-dialog", title)
        .description(jsx!(
            "Save your search, filters, and sort order on this device."
        ))
        .width(440.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.issues.views.editor = None)
        .child(body)
        .child(actions)
        .build(kit, overlays);
}

// ---- The list ----

fn centered(content: Vec<El>) -> El {
    col().w_full().py(48.0).gap(8.0).center().children(content)
}

fn empty_state(title: String, description: Option<String>, actions: Vec<El>, kit: &Kit) -> El {
    let mut content = vec![
        glyph(&icons::CIRCLE_DOT, 28.0, kit.c.icon_muted),
        text(title)
            .font(kit.ty.ui_medium)
            .color(kit.c.text_base)
            .wrap(),
    ];
    if let Some(d) = description {
        content.push(
            text(d)
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap()
                .max_w(420.0),
        );
    }
    if !actions.is_empty() {
        content.push(row().gap(8.0).children(actions));
    }
    centered(content)
}

fn small_button(
    key: &'static str,
    label: String,
    kit: &Kit,
    on: impl Fn(&mut AppState) + 'static,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press(on)
        .build(kit)
        .key(key)
}

fn ghost(kit: &Kit) -> El {
    let mut rows = col().key("issues-ghost").w_full().gap(6.0);
    for i in 0..7 {
        rows = rows.child(
            col()
                .w_full()
                .h(48.0)
                .px(12.0)
                .gap(6.0)
                .justify_center()
                .child(
                    el().key(format!("issues-ghost-a-{i}"))
                        .h(10.0)
                        .w(240.0 + (i % 3) as f32 * 60.0)
                        .radius(4.0)
                        .fill(kit.c.layer_02),
                )
                .child(
                    el().key(format!("issues-ghost-b-{i}"))
                        .h(8.0)
                        .w(140.0)
                        .radius(4.0)
                        .fill(kit.c.layer_01),
                ),
        );
    }
    rows
}

fn list_body(state: &AppState, kit: &Kit) -> El {
    let page = &state.issues;
    let prefs = state.issue_prefs();
    let rows = state.issue_rows();
    match &page.load {
        None => return ghost(kit),
        Some(ListLoad::Loading) if page.list.is_none() => return ghost(kit),
        _ => {}
    }
    let list = page.list.as_ref();
    // No project is on a tracker Ochre reads.
    if let Some(list) = list
        && list.trackers.is_empty()
    {
        return empty_state(
            t!("No trackers to read"),
            Some(t!("Add a project whose remote is on a supported tracker.")),
            vec![
                Button::new(jsx!("Add project"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                        state.close_issues_page();
                        state.open_add_project(tx);
                    })
                    .build(kit)
                    .key("issues-add-project"),
            ],
            kit,
        );
    }
    if let Some(list) = list
        && list.trackers.iter().all(|t| !t.configured)
        && rows.is_empty()
    {
        let detail = list
            .trackers
            .iter()
            .find_map(|t| t.detail.clone())
            .unwrap_or_else(|| t!("Unavailable"));
        return empty_state(t!("No trackers to read"), Some(detail), vec![], kit);
    }
    if rows.is_empty() {
        if page.q_at.is_some() || page.is_loading() {
            return ghost(kit);
        }
        if let Some(list) = list
            && !list.errors.is_empty()
            && page.entries.is_empty()
        {
            let e = &list.errors[0];
            return empty_state(
                t!("Could not load issues"),
                Some(format!("{}: {}", e.project_title, e.message)),
                vec![small_button("issues-retry", jsx!("Retry"), kit, |state| {
                    state.load_issue_list(false)
                })],
                kit,
            );
        }
        let q = page.q.text.trim().to_owned();
        if !q.is_empty() {
            return empty_state(
                jsx!("Nothing matches that."),
                None,
                vec![small_button(
                    "issues-clear-search",
                    jsx!("Clear search"),
                    kit,
                    |state| {
                        state.issues.q.replace_text("");
                        state.issue_query_edited();
                        state.submit_issue_query();
                    },
                )],
                kit,
            );
        }
        let all_hidden = !prefs.hide_projects.is_empty()
            && prefs.hide_projects.len() >= page.projects.len()
            && !page.projects.is_empty();
        if all_hidden {
            return empty_state(
                t!("Every project is hidden"),
                None,
                vec![small_button(
                    "issues-show-all",
                    t!("Show all projects"),
                    kit,
                    |state| state.update_issue_prefs(|p| p.hide_projects.clear()),
                )],
                kit,
            );
        }
        return empty_state(jsx!("No issues under these filters."), None, vec![], kit);
    }
    let now = crate::app::now_ms();
    let selected = page.selected.clone();
    let several_projects = page.projects.len() > 1;
    let mut out = col().key("issues-rows").w_full().gap(2.0);
    for entry in rows {
        let key = key_of(entry);
        out = out.child(row_view(
            entry,
            selected.as_deref() == Some(key.as_str()),
            several_projects,
            now,
            kit,
        ));
    }
    if let Some(list) = list {
        if !list.errors.is_empty() {
            let e = &list.errors[0];
            out = out.child(
                row()
                    .w_full()
                    .px(12.0)
                    .py(8.0)
                    .gap(8.0)
                    .center_y()
                    .radius(kit.radius.md)
                    .fill(kit.c.warning.bg)
                    .child(
                        text(format!("{}: {}", e.project_title, e.message))
                            .font(kit.ty.small)
                            .color(kit.c.text_base)
                            .wrap()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0),
                    )
                    .child(small_button("issues-retry", jsx!("Retry"), kit, |state| {
                        state.load_issue_list(false)
                    })),
            );
        }
        if !list.next_cursors.is_empty() {
            out = out.child(row().w_full().py(8.0).center().child(if page.loading_more {
                text(t!("Loading…"))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
            } else {
                Button::new(jsx!("Load more"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Regular)
                    .on_press(|state: &mut AppState| state.load_issue_list(true))
                    .build(kit)
                    .key("issues-load-more")
            }));
        }
    }
    out
}

/// The glyph of an issue's state (T3's `issueStatePresentation`): open wears a pull request's
/// open green, completed its merged violet, and closed any other way a draft's grey.
pub(crate) fn state_glyph(state: &IssueState, size: f32) -> El {
    let (icon, color): (&'static rune::Icon, Color) = if state.category == Category::Open {
        (&icons::CIRCLE_DOT, crate::theme::color("#6ee7b7"))
    } else if state
        .close_reason
        .as_deref()
        .is_some_and(|r| r != "completed")
    {
        (&icons::CIRCLE_SLASH, crate::theme::color("#9ca3af"))
    } else {
        (&icons::CIRCLE_CHECK, crate::theme::color("#c4b5fd"))
    };
    glyph(icon, size, color)
}

fn row_view(entry: &ListEntry, selected: bool, show_project: bool, now: i64, kit: &Kit) -> El {
    let s = &entry.summary;
    let key = key_of(entry);
    let r = ref_of(entry);
    let press_key = key.clone();
    let mut meta = row().gap(8.0).center_y().min_w(0.0).shrink();
    meta = meta
        .child(
            text(s.display_key.clone())
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        )
        .child(
            text(tracker_name(&s.tracker))
                .font(kit.ty.small)
                .color(kit.c.text_faint),
        )
        .child(
            text(if show_project {
                format!("{} · {}", entry.project_title, s.scope)
            } else {
                s.scope.clone()
            })
            .font(kit.ty.small)
            .color(kit.c.text_faint)
            .truncate()
            .shrink()
            .min_w(0.0),
        );
    if let Some(a) = &s.author {
        meta = meta.child(
            text(a.login.clone())
                .font(kit.ty.small)
                .color(kit.c.text_faint)
                .truncate()
                .shrink()
                .min_w(0.0),
        );
    }
    for label in s.labels.iter().take(3) {
        meta = meta.child(crate::pr_page::label_chip(
            &ochre_wire::pr_page::Label {
                name: label.name.clone(),
                color: label
                    .color
                    .clone()
                    .map(|c| c.trim_start_matches('#').to_owned()),
            },
            kit,
        ));
    }
    let mut right = row().gap(8.0).center_y();
    for a in s.assignees.iter().take(3) {
        right = right.child(crate::pr_tabs::avatar(&a.login, 18.0, kit));
    }
    if s.comment_count > 0 {
        right = right.child(
            row()
                .gap(3.0)
                .center_y()
                .child(glyph(&icons::MESSAGE_CIRCLE, 12.0, kit.c.icon_faint))
                .child(
                    text(s.comment_count.to_string())
                        .font(kit.ty.small)
                        .color(kit.c.text_faint),
                ),
        );
    }
    right = right.child(
        text(crate::diff_sources::relative_time(&s.updated_at, now))
            .font(kit.ty.small)
            .color(kit.c.text_faint),
    );
    row()
        .key(format!("issue-row-{key}"))
        .role("button")
        .label(format!("{} {}", s.display_key, s.title))
        .focusable(true)
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(10.0)
        .center_y()
        .radius(kit.radius.md)
        .fill(if selected {
            kit.c.layer_03
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(if selected {
            kit.c.layer_03
        } else {
            kit.c.layer_03.alpha(0.6 * kit.c.layer_03.a)
        })
        .on_press(move |state: &mut AppState| {
            let _ = &press_key;
            state.open_issue(r.clone());
        })
        .child(state_glyph(&s.state, 16.0))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(3.0)
                .child(
                    text(s.title.clone())
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .truncate(),
                )
                .child(meta),
        )
        .child(right)
}
