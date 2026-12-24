//! T3's pull request page (`routes/_chat.pull-requests.tsx`, `components/pullRequest/
//! PullRequestsPage.tsx`, `PullRequestsColumn.tsx`, `PullRequestRow.tsx`): every project's
//! pull requests on one list, filtered, sorted and grouped, with the selected pull request's
//! detail beside it. Opened from the sidebar and the command palette; the same detail is a
//! tab of a thread's right panel.

use std::collections::BTreeMap;

use crate::broadcast::TextInput;
use ochre_i18n::{Msg, jsx, msg, t};
use ochre_wire::github::PrState;
use ochre_wire::pr_page::{self, Involvement, ListState, Sort};
use ochre_wire::pr_page::{
    GroupKey, ListEntry, ListFilters, ListPrefs, Mergeability, ReviewDecision, parse_query,
};
use ochre_wire::pr_page_ops::{PAGE_SIZE, PageList, PageListInput, PageProject, PageRef};
use rune::{Color, El, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, ScrollBar as _};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;

/// The most rows one list holds (T3's `MAX_PAGE_SIZE`).
const MAX_ROWS: u64 = 500;
/// T3 sends the typed search after this long without a keystroke.
const SEARCH_DEBOUNCE: f64 = 0.3;

/// What the list has read.
pub(crate) enum ListLoad {
    Loading,
    Failed(String),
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
    Checkout,
    Actions,
    BaseUpdate,
    CommentFilter,
    Stack,
    Labels,
    Reviewers,
    StateTabs,
    InvolvementTabs,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FilterSub {
    #[default]
    None,
    State,
    Involvement,
    Author,
    Labels,
    Draft,
    Review,
    Checks,
    Project,
}

/// An answer of the page's background reads.
pub(crate) enum Reply {
    List {
        seq: u64,
        result: Result<PageList, String>,
    },
    Detail {
        key: String,
        seq: u64,
        result: Result<Box<ochre_wire::github_page::Detail>, String>,
    },
    Activity {
        key: String,
        result: Result<Box<ochre_wire::github_page::Activity>, String>,
    },
    Diff {
        key: String,
        result: Result<ochre_wire::pr_page_ops::PageDiff, String>,
    },
    Reactions {
        key: String,
        result: Result<crate::pr_reactions::Found, String>,
    },
    Reacted {
        key: String,
        result: Result<(), String>,
    },
    Quick {
        key: String,
        action: &'static str,
        result: Result<(), String>,
    },
    Authors {
        seq: u64,
        result: Result<Vec<String>, String>,
    },
    DiffMore {
        key: String,
        result: Result<ochre_wire::pr_page_ops::PageDiff, String>,
    },
    Viewed {
        key: String,
        result: Result<BTreeMap<String, String>, String>,
    },
    /// An action finished: what it was, and the refusal if it failed.
    Acted {
        key: String,
        action: &'static str,
        result: Result<(), String>,
    },
    Checkout {
        key: String,
        mode: ochre_wire::pr_page_ops::CheckoutMode,
        result: Result<ochre_wire::pr_page_ops::Checkout, String>,
    },
    Projects(Vec<PageProject>),
    Guide {
        key: String,
        result: Result<Box<ochre_wire::review_guide::GuideResult>, String>,
    },
    Edited {
        key: String,
        what: &'static str,
        result: Result<(), String>,
    },
    RepoLabels {
        key: String,
        result: Result<Vec<(String, Option<String>)>, String>,
    },
    People {
        key: String,
        result: Result<Vec<String>, String>,
    },
    GuideStarted {
        key: String,
        result: Result<Box<ochre_wire::review_guide::GuideResult>, String>,
    },
}

/// The page's state, boxed in the app.
#[derive(Default)]
pub(crate) struct PrPage {
    pub(crate) open: bool,
    pub(crate) q: TextEdit,
    /// When the search text last changed, for the debounce; the text the host last got.
    pub(crate) q_at: Option<f64>,
    pub(crate) q_sent: String,
    pub(crate) list: Option<PageList>,
    pub(crate) load: Option<ListLoad>,
    pub(crate) seq: u64,
    /// Rows asked for per host: `PAGE_SIZE`, grown by "Load more".
    pub(crate) rows: u64,
    pub(crate) projects: Vec<PageProject>,
    pub(crate) projects_known: bool,
    /// The linked pull requests' rows as their hosts list them, for the readiness sorts.
    pub(crate) linked: Vec<ListEntry>,
    pub(crate) menu: Dropdown,
    pub(crate) views: crate::pr_filters::ViewsUi,
    /// The pull requests opened beside the list, and the one shown.
    pub(crate) tabs: Vec<PageRef>,
    pub(crate) active: Option<usize>,
    pub(crate) details: BTreeMap<String, Box<crate::pr_detail::DetailView>>,
    /// The author picker's host search, while its dialog is open.
    /// The row whose quick action runs.
    /// The subject whose reaction picker is open.
    pub(crate) react_menu: Option<String>,
    pub(crate) quick_pending: Option<String>,
    /// Shift is held alone: every row shows its quick actions (T3's speed mode).
    pub(crate) speed_mode: bool,
    /// Where the reader was in each guide, kept when its tab closes (T3's `guideRunStore`
    /// progress, keyed by the pull request and the head the guide is for).
    pub(crate) guide_progress: BTreeMap<String, (usize, std::collections::BTreeSet<usize>)>,
    pub(crate) author_search: Option<Box<crate::pr_filters::AuthorSearch>>,
}

impl PrPage {
    pub(crate) fn is_loading(&self) -> bool {
        matches!(self.load, Some(ListLoad::Loading))
    }
}

pub(crate) const SORTS: [(Sort, Msg); 7] = [
    (Sort::Ready, msg!("Merge readiness")),
    (Sort::Blocked, msg!("Blocked on me")),
    (Sort::Updated, msg!("Recently updated")),
    (Sort::Newest, msg!("Newest shown")),
    (Sort::Oldest, msg!("Oldest shown")),
    (Sort::Largest, msg!("Largest shown")),
    (Sort::Smallest, msg!("Smallest shown")),
];

pub(crate) const INVOLVEMENTS: [(Involvement, Msg); 3] = [
    (
        Involvement::All,
        msg!("All", context = "pull request filter"),
    ),
    (
        Involvement::Reviewing,
        msg!("Reviewing", context = "pull request filter"),
    ),
    (
        Involvement::Authored,
        msg!("Authored", context = "pull request filter"),
    ),
];

pub(crate) const STATES: [(ListState, Msg); 4] = [
    (ListState::All, msg!("All", context = "pull request filter")),
    (
        ListState::Open,
        msg!("Open", context = "pull request state"),
    ),
    (
        ListState::Closed,
        msg!("Closed", context = "pull request state"),
    ),
    (
        ListState::Merged,
        msg!("Merged", context = "pull request state"),
    ),
];

impl AppState {
    pub(crate) fn pr_prefs(&self) -> &ListPrefs {
        &self.settings.pull_requests.list
    }

    /// Writes the list's controls (and views) to the settings file.
    pub(crate) fn save_pr_prefs(&mut self) {
        self.settings.pull_requests.list = self.settings.pull_requests.list.normalized();
        self.write_settings(|state, saved| {
            if let Err(error) = saved {
                state.settings_error = Some(error);
            }
        });
    }

    /// Opens the page with the controls it was left with (T3's `readPullRequestListPreferences`).
    pub(crate) fn open_pull_requests(&mut self) {
        self.close_usage();
        self.close_workflows();
        self.settings_open = false;
        let prefs = self.settings.pull_requests.list.clone();
        let page = &mut self.pr;
        page.open = true;
        page.menu = Dropdown::None;
        page.q.replace_text(prefs.q.as_deref().unwrap_or_default());
        page.q_sent = prefs.q.clone().unwrap_or_default();
        page.rows = PAGE_SIZE;
        self.load_pr_projects();
        self.load_pr_list();
    }

    pub(crate) fn close_pr_page(&mut self) {
        self.pr.open = false;
        self.pr.menu = Dropdown::None;
    }

    /// Escape closes an open menu or a pending confirm, then the page.
    pub(crate) fn pr_key(&mut self, event: &rune::KeyEvent, typing: bool) -> bool {
        if !self.pr.open || typing || !matches!(event.key, rune::Key::Escape) {
            return false;
        }
        if self.pr.menu != Dropdown::None {
            self.pr.menu = Dropdown::None;
            return true;
        }
        if self.pr.views.editor.is_some() {
            self.pr.views.editor = None;
            return true;
        }
        let mut armed = false;
        for view in self.pr.details.values_mut() {
            armed |= view.armed.take().is_some();
        }
        if !armed {
            self.close_pr_page();
        }
        true
    }

    pub(crate) fn toggle_pr_page(&mut self) {
        if self.pr.open {
            self.close_pr_page();
        } else {
            self.open_pull_requests();
        }
    }

    fn load_pr_projects(&mut self) {
        let api = self.pr_api();
        self.spawn_message(async move {
            let projects = api.projects().await;
            Incoming::Pr(Box::new(Reply::Projects(projects)))
        });
    }

    /// The filters the list is asked with: the menu's, overridden by what is typed.
    pub(crate) fn pr_filters(&self, text: &str) -> (String, ListFilters) {
        let parsed = parse_query(text);
        let menu = self.pr_prefs().menu_filters();
        let mut filters = menu;
        let typed = parsed.filters;
        if typed.draft.is_some() {
            filters.draft = typed.draft;
        }
        if typed.review.is_some() {
            filters.review = typed.review;
        }
        if typed.checks.is_some() {
            filters.checks = typed.checks;
        }
        if !typed.labels.is_empty() {
            filters.labels = typed.labels;
        }
        if !typed.excluded_labels.is_empty() {
            filters.excluded_labels = typed.excluded_labels;
        }
        if typed.author.is_some() {
            filters.author = typed.author;
        }
        (parsed.text, filters)
    }

    /// Asks for the list: the controls, with the search text the host last got.
    pub(crate) fn load_pr_list(&mut self) {
        let prefs = self.settings.pull_requests.list.clone();
        let (text, filters) = self.pr_filters(&self.pr.q_sent.clone());
        self.pr.seq += 1;
        self.pr.load = Some(ListLoad::Loading);
        let seq = self.pr.seq;
        let input = PageListInput {
            state: prefs.state,
            involvement: prefs.involvement,
            project_id: prefs.project_id.clone(),
            host: prefs.host.clone(),
            text,
            filters,
            limit: Some(self.pr.rows.max(PAGE_SIZE)),
            cursors: BTreeMap::new(),
        };
        let api = self.pr_api();
        self.spawn_message(async move {
            Incoming::Pr(Box::new(Reply::List {
                seq,
                result: api.list(input).await,
            }))
        });
    }

    /// "Load more pull requests": a longer page, as a host with no cursor to continue from is
    /// asked (T3's `loadMore` without cursors).
    pub(crate) fn pr_load_more(&mut self) {
        self.pr.rows = (self.pr.rows + PAGE_SIZE).min(MAX_ROWS);
        self.load_pr_list();
    }

    /// The refresh button: forgets nothing local, asks the host again.
    pub(crate) fn refresh_pr_list(&mut self) {
        self.load_pr_list();
        for key in self.pr.tabs.iter().map(PageRef::key).collect::<Vec<_>>() {
            self.refresh_pr_detail(&key);
        }
    }

    /// Sends the typed search after the debounce, and persists it.
    pub(crate) fn pr_page_tick(&mut self, clock: f64, tx: &mut Tx) -> bool {
        if !self.pr.open {
            return false;
        }
        let authors = self.author_search_tick(clock, tx);
        match self.pr.q_at {
            _ if authors => true,
            Some(at) if clock - at >= SEARCH_DEBOUNCE => {
                self.pr.q_at = None;
                self.submit_pr_query();
                true
            }
            Some(at) => {
                tx.wake_at(at + SEARCH_DEBOUNCE);
                false
            }
            None => false,
        }
    }

    pub(crate) fn pr_query_edited(&mut self) {
        self.pr.q_at = Some(self.clock);
        let q = self.pr.q.text.trim().to_owned();
        self.settings.pull_requests.list.q = (!q.is_empty()).then_some(q);
    }

    /// Enter in the search box, a paste, or the debounce: the host gets the text now.
    pub(crate) fn submit_pr_query(&mut self) {
        let q = self.pr.q.text.trim().to_owned();
        self.pr.q_at = None;
        if self.open_pasted_pull_request(&q) {
            return;
        }
        self.settings.pull_requests.list.q = (!q.is_empty()).then_some(q.clone());
        self.save_pr_prefs();
        if q != self.pr.q_sent {
            self.pr.q_sent = q;
            self.pr.rows = PAGE_SIZE;
            self.load_pr_list();
        }
    }

    /// A pull request URL in the search box opens it, as a click on that link would, and the
    /// search empties. A URL no project's host covers stays a search.
    fn open_pasted_pull_request(&mut self, q: &str) -> bool {
        let projects = self.pr_repository_projects();
        let Some(target) = pr_page::resolve_link(q, &projects, true) else {
            return false;
        };
        self.update_pr_prefs(|p| p.q = None);
        self.open_pull_request_target(&target);
        true
    }

    /// A control of the list changed: stored, and the host asked again.
    pub(crate) fn update_pr_prefs(&mut self, change: impl FnOnce(&mut ListPrefs)) {
        change(&mut self.settings.pull_requests.list);
        self.pr.rows = PAGE_SIZE;
        self.save_pr_prefs();
        self.pr.q.replace_text(
            self.settings
                .pull_requests
                .list
                .q
                .clone()
                .unwrap_or_default()
                .as_str(),
        );
        self.pr.q_sent = self.pr.q.text.trim().to_owned();
        self.load_pr_list();
    }

    pub(crate) fn pr_reply(&mut self, reply: Reply) {
        match reply {
            Reply::Projects(projects) => {
                self.pr.projects = projects;
                self.pr.projects_known = true;
            }
            Reply::List { seq, result } => {
                if seq != self.pr.seq {
                    return;
                }
                match result {
                    Ok(list) => {
                        self.pr.list = Some(list);
                        self.pr.load = Some(ListLoad::Loaded);
                    }
                    Err(error) => self.pr.load = Some(ListLoad::Failed(error)),
                }
            }
            other => self.pr_detail_reply(other),
        }
    }

    /// The rows as shown: typed filters and text applied, sorted and grouped.
    pub(crate) fn pr_groups(&self) -> Vec<pr_page::Group> {
        let Some(list) = &self.pr.list else {
            return vec![];
        };
        let prefs = self.pr_prefs();
        let viewer = list.viewers.values().next().map(String::as_str);
        let (text, filters) = self.pr_filters(&self.pr.q.text);
        let mut entries: Vec<ListEntry> = list
            .entries
            .iter()
            .filter(|e| prefs.state == ListState::All || state_is(e.state, prefs.state))
            .filter(|e| {
                prefs
                    .project_id
                    .as_deref()
                    .is_none_or(|p| e.project_id == p)
                    && prefs
                        .host
                        .as_deref()
                        .is_none_or(|h| e.host.eq_ignore_ascii_case(h))
            })
            .filter(|e| pr_page::matches_filters(e, &filters, viewer))
            .filter(|e| pr_page::matches_query(e, &text))
            .cloned()
            .collect();
        entries.sort_by(pr_page::compare_by_recency);
        let entries = pr_page::filter_by_involvement(entries, viewer, prefs.involvement);
        let groups = if prefs.involvement == Involvement::All {
            pr_page::group_by_involvement(entries, viewer)
        } else {
            vec![pr_page::Group {
                key: GroupKey::Others,
                entries,
            }]
        };
        let groups = pr_page::sort_groups(groups, prefs.sort(), &text, prefs.involvement);
        // A search ranks its matches ahead of recency, inside each group.
        if text.is_empty() {
            groups
        } else {
            groups
                .into_iter()
                .map(|g| pr_page::Group {
                    key: g.key,
                    entries: pr_page::rank_matches(g.entries, &text),
                })
                .collect()
        }
    }

    /// Opens a pull request beside the list, on the tab it was asked on.
    pub(crate) fn open_pr(&mut self, target: PageRef, tab: crate::pr_detail::DetailTab) {
        let key = target.key();
        let at = match self.pr.tabs.iter().position(|t| t.key() == key) {
            Some(at) => at,
            None => {
                self.pr.tabs.push(target.clone());
                self.pr.tabs.len() - 1
            }
        };
        self.pr.active = Some(at);
        let known = self.pr.details.contains_key(&key);
        let view = self.pr.details.entry(key.clone()).or_default();
        view.tab = tab;
        if !known {
            self.refresh_pr_detail(&key);
        }
        self.pr.menu = Dropdown::None;
        self.load_pr_tab(&key);
    }

    pub(crate) fn close_pr_tab(&mut self, index: usize) {
        if index >= self.pr.tabs.len() {
            return;
        }
        let gone = self.pr.tabs.remove(index);
        if let Some(view) = self.pr.details.remove(&gone.key())
            && let Some(head) = view
                .guide
                .data
                .as_ref()
                .and_then(|g| g.guide.as_ref())
                .map(|g| g.head_sha.clone())
        {
            let at = (view.guide_ui.position, view.guide_ui.seen.clone());
            self.pr
                .guide_progress
                .insert(format!("{}:{head}", gone.key()), at);
        }
        self.pr.active = match self.pr.active {
            _ if self.pr.tabs.is_empty() => None,
            Some(a) if a > index || a >= self.pr.tabs.len() => Some(a.saturating_sub(1)),
            other => other,
        };
    }

    pub(crate) fn active_pr(&self) -> Option<&PageRef> {
        self.pr.active.and_then(|a| self.pr.tabs.get(a))
    }
}

fn state_is(state: PrState, want: ListState) -> bool {
    matches!(
        (state, want),
        (PrState::Open, ListState::Open)
            | (PrState::Closed, ListState::Closed)
            | (PrState::Merged, ListState::Merged)
    )
}

// ---- The page ----

pub(crate) fn page(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    // The list words the hosts it shows: one kind keeps its term, a mix is "change request".
    let term = state
        .pr
        .list
        .as_ref()
        .map_or(ochre_i18n::wording::Term::Pull, |l| {
            ochre_i18n::wording::Term::of_hosts(
                l.kinds
                    .values()
                    .map(|k| *k == ochre_wire::forge::ForgeKind::GitLab),
            )
        });
    ochre_i18n::wording::scoped(term, || page_scoped(state, kit, overlays))
}

fn page_scoped(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let has_detail = state.active_pr().is_some();
    if state.compact() {
        crate::pr_filters::dialogs(state, kit, overlays);
        let bar = crate::compact::bar(state, kit, &t!("Pull requests"), None);
        let page = col().key("pr-page").w_full().h_full().min_h(0.0).child(bar);
        return if has_detail {
            page.child(crate::pr_detail::panel(state, kit, overlays))
        } else {
            let filters = crate::pr_filters::header_tabs(state, kit, overlays);
            page.child(row().w_full().px(16.0).pt(8.0).gap(8.0).children(filters))
                .child(list_column(state, kit, overlays))
        };
    }
    let list = list_column(state, kit, overlays);
    let mut body = row()
        .key("pr-page-body")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(list);
    if has_detail {
        body = body.child(crate::pr_detail::panel(state, kit, overlays));
    }
    crate::pr_filters::dialogs(state, kit, overlays);
    col()
        .key("pr-page")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h_full()
        .fill(kit.c.bg_base)
        .child(header(state, kit, overlays))
        .child(body)
}

fn header(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    row()
        .w_full()
        .h(crate::frame::bar(48.0))
        .pl(20.0)
        .pr(crate::frame::end(8.0))
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(
            text(t!("Pull requests"))
                .key("pr-title")
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .children(crate::pr_filters::header_tabs(state, kit, overlays))
        .child(el().grow(1.0))
        .child(icon_button(
            "pr-close",
            &icons::CLOSE,
            &t!("Close pull requests"),
            kit,
            |state| state.close_pr_page(),
        ))
}

pub(crate) fn icon_button(
    key: &'static str,
    icon: &'static rune::Icon,
    label: &str,
    kit: &Kit,
    on: impl Fn(&mut AppState) + 'static,
) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .help(label)
        .focusable(true)
        .size(tap(28.0), tap(28.0))
        .center()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press(move |state: &mut AppState| on(state))
        .child(glyph(icon, 15.0, kit.c.icon_muted))
}

fn list_column(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let toolbar = toolbar(state, kit, overlays);
    let body = list_body(state, kit);
    col()
        .key("pr-list-column")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .child(
            col()
                .key("pr-list-scroll")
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

fn toolbar(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let busy = state.pr.q_at.is_some() || state.pr.is_loading();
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
            TextInput::new(&state.pr.q)
                .label(t!("Search pull requests"))
                .placeholder(t!("Search pull requests, or label:bug"))
                .width(None)
                .on_edit(|state: &mut AppState| &mut state.pr.q)
                .on_change(|state: &mut AppState, _| state.pr_query_edited())
                .on_submit(|state: &mut AppState, _| state.submit_pr_query())
                .on_key(|state: &mut AppState, event, _| {
                    // Escape clears a typed search first, then leaves the page.
                    if matches!(event.key, rune::Key::Escape) && !state.pr.q.text.is_empty() {
                        state.pr.q.replace_text("");
                        state.pr_query_edited();
                        return true;
                    }
                    false
                })
                .plain()
                .build(kit)
                .key("pr-search")
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .children(busy.then(|| {
            text("…")
                .key("pr-search-busy")
                .font(kit.ty.small)
                .color(kit.c.text_faint)
        }));
    let search = if state.compact() {
        row().w_full().child(search.h(44.0))
    } else {
        search
    };
    let mut bar = crate::layout::flow(row())
        .key("pr-toolbar")
        .w_full()
        .gap(8.0)
        .center_y()
        .wrap()
        .child(search)
        .child(crate::pr_filters::sort_menu(state, kit, overlays))
        .child(crate::pr_filters::filters_menu(state, kit, overlays))
        .child(crate::pr_filters::views_menu(state, kit, overlays));
    if let Some(hosts) = state.pr.list.as_ref().map(|l| &l.hosts)
        && hosts.len() > 1
    {
        bar = bar.child(crate::pr_filters::host_menu(state, hosts, kit, overlays));
    }
    bar.child(icon_button(
        "pr-refresh",
        &icons::REFRESH,
        &t!("Refresh pull requests"),
        kit,
        |state| state.refresh_pr_list(),
    ))
}

fn centered(content: Vec<El>, kit: &Kit) -> El {
    let _ = kit;
    col().w_full().py(48.0).gap(8.0).center().children(content)
}

fn empty_state(title: String, description: Option<String>, actions: Vec<El>, kit: &Kit) -> El {
    let mut content = vec![
        glyph(&icons::GIT_PR, 28.0, kit.c.icon_muted),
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
    centered(content, kit)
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

fn list_body(state: &AppState, kit: &Kit) -> El {
    let page = &state.pr;
    let prefs = state.pr_prefs();
    let q = page.q.text.trim().to_owned();
    // The Unavailable and No-projects states come before any rows.
    if page.projects_known && page.projects.is_empty() {
        return empty_state(
            t!("No projects in this workspace"),
            Some(t!(
                "Add a project, and the pull requests from its repository appear here."
            )),
            vec![
                Button::new(jsx!("Add project"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                        state.close_pr_page();
                        state.open_add_project(tx);
                    })
                    .build(kit)
                    .key("pr-add-project"),
            ],
            kit,
        );
    }
    let groups = state.pr_groups();
    let shown: usize = groups.iter().map(|g| g.entries.len()).sum();
    match &page.load {
        None => return ghost(kit, Some(t!("Loading pull requests…"))),
        Some(ListLoad::Loading) if page.list.is_none() => {
            return ghost(kit, Some(t!("Loading pull requests…")));
        }
        Some(ListLoad::Failed(error)) if shown == 0 => {
            return empty_state(
                t!("Could not load pull requests"),
                Some(error.clone()),
                vec![small_button("pr-retry", jsx!("Retry"), kit, |state| {
                    state.load_pr_list()
                })],
                kit,
            );
        }
        _ => {}
    }
    let list = page.list.as_ref();
    if let Some(list) = list
        && shown == 0
        && !list.errors.is_empty()
        && list.entries.is_empty()
    {
        let (host, message) = &list.errors[0];
        return empty_state(
            t!("Could not load pull requests"),
            Some(format!("{host}: {message}")),
            vec![small_button("pr-retry", jsx!("Retry"), kit, |state| {
                state.load_pr_list()
            })],
            kit,
        );
    }
    let filtered = !prefs.menu_filters().is_empty()
        || prefs.state != ListState::Open
        || prefs.involvement != Involvement::All
        || prefs.project_id.is_some()
        || prefs.host.is_some();
    if shown == 0 {
        if page.q_at.is_some() || page.is_loading() {
            return ghost(
                kit,
                Some(t!("Searching every host for “{query}”", query = q)),
            );
        }
        if !q.is_empty() {
            return empty_state(
                format!("Nothing matches “{q}”"),
                Some(jsx!(
                    "The hosts were searched for it. Try fewer words, or search by number, author or branch."
                )),
                vec![
                    small_button("pr-clear-search", jsx!("Clear search"), kit, |state| {
                        state.pr.q.replace_text("");
                        state.pr_query_edited();
                        state.submit_pr_query();
                    }),
                    small_button(
                        "pr-check-again",
                        if page.is_loading() {
                            t!("Checking...")
                        } else {
                            t!("Check again")
                        },
                        kit,
                        |state| state.load_pr_list(),
                    ),
                ],
                kit,
            );
        }
        let truncated = list.is_some_and(|l| l.truncated || !l.next_cursors.is_empty());
        let mut actions = vec![];
        if truncated && page.rows < MAX_ROWS {
            actions.push(small_button(
                "pr-load-more",
                t!("Load more pull requests"),
                kit,
                |state| state.pr_load_more(),
            ));
        }
        actions.push(small_button(
            "pr-check-again",
            if page.is_loading() {
                t!("Checking...")
            } else {
                t!("Check again")
            },
            kit,
            |state| state.load_pr_list(),
        ));
        return empty_state(
            if filtered {
                t!("Nothing under these filters")
            } else {
                t!("No pull requests")
            },
            Some(if filtered {
                t!("Widen the state, involvement or project filter to see more.")
            } else {
                t!("Pull requests from every project in this workspace appear here.")
            }),
            actions,
            kit,
        );
    }
    let now = crate::app::now_ms();
    let selected = state.active_pr().map(PageRef::key);
    let mut out = col().key("pr-groups").w_full().gap(12.0);
    for group in &groups {
        let mut block = col().w_full().gap(2.0);
        if prefs.involvement == Involvement::All {
            block = block.child(group_header(group, kit));
        }
        for entry in &group.entries {
            let key = entry_key(entry);
            block = block.child(row_view(
                entry,
                selected.as_deref() == Some(key.as_str()),
                state.pr.speed_mode,
                state.pr.quick_pending.as_deref() == Some(key.as_str()),
                &prefs.q.clone().unwrap_or_default(),
                now,
                kit,
            ));
        }
        out = out.child(block);
    }
    if let Some(list) = list {
        if !list.errors.is_empty() {
            let (host, message) = &list.errors[0];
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
                        text(t!(
                            "{error} Showing the last pull requests loaded.",
                            error = format!("{host}: {message}")
                        ))
                        .font(kit.ty.small)
                        .color(kit.c.text_base)
                        .wrap()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                    )
                    .child(small_button("pr-retry", jsx!("Retry"), kit, |state| {
                        state.load_pr_list()
                    })),
            );
        }
        if list.truncated || !list.next_cursors.is_empty() {
            out = out.child(row().w_full().py(8.0).center().child(if page.is_loading() {
                text(t!("Loading more"))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
            } else if page.rows < MAX_ROWS {
                return_button(kit)
            } else {
                text(jsx!("Narrow your search to find more pull requests."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
            }));
        }
    }
    out
}

fn return_button(kit: &Kit) -> El {
    Button::new(jsx!("Load more pull requests"))
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Regular)
        .on_press(|state: &mut AppState| state.pr_load_more())
        .build(kit)
        .key("pr-load-more")
}

fn entry_key(entry: &ListEntry) -> String {
    format!("{}/{}#{}", entry.host, entry.repository, entry.number)
}

fn ghost(kit: &Kit, caption: Option<String>) -> El {
    let mut rows = col().key("pr-ghost").w_full().gap(6.0);
    for i in 0..7 {
        rows = rows.child(
            col()
                .w_full()
                .h(48.0)
                .px(12.0)
                .gap(6.0)
                .justify_center()
                .child(
                    el().key(format!("pr-ghost-a-{i}"))
                        .h(10.0)
                        .w(240.0 + (i % 3) as f32 * 60.0)
                        .radius(4.0)
                        .fill(kit.c.layer_02),
                )
                .child(
                    el().key(format!("pr-ghost-b-{i}"))
                        .h(8.0)
                        .w(140.0)
                        .radius(4.0)
                        .fill(kit.c.layer_01),
                ),
        );
    }
    if let Some(c) = caption {
        rows = rows.child(text(c).font(kit.ty.small).color(kit.c.text_faint).px(12.0));
    }
    rows
}

fn group_header(group: &pr_page::Group, kit: &Kit) -> El {
    let (icon, label): (&'static rune::Icon, String) = match group.key {
        GroupKey::Authored => (
            &icons::PEN_LINE,
            t!("Authored", context = "pull request filter"),
        ),
        GroupKey::ReviewRequested => (&icons::EYE, t!("Review requested")),
        GroupKey::Others => (&icons::LIST, t!("Others")),
    };
    row()
        .w_full()
        .px(12.0)
        .pb(4.0)
        .gap(8.0)
        .center_y()
        .child(glyph(icon, 14.0, kit.c.icon_faint))
        .child(
            text(label)
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted),
        )
        .child(
            text(group.entries.len().to_string())
                .font(kit.ty.small)
                .color(kit.c.text_faint),
        )
        .child(el().grow(1.0).h(1.0).min_w(8.0).fill(kit.c.border_muted))
}

/// The glyph of a pull request's state (T3's `PullRequestRowGlyph`).
pub(crate) fn state_glyph(
    state: PrState,
    draft: bool,
    mergeability: Mergeability,
    size: f32,
) -> El {
    let (icon, color): (&'static rune::Icon, Color) = match state {
        PrState::Merged => (&icons::GIT_MERGE, crate::theme::color("#c4b5fd")),
        PrState::Closed => (&icons::GIT_PR_CLOSED, crate::theme::color("#fca5a5")),
        PrState::Open if draft => (&icons::GIT_PR_DRAFT, crate::theme::color("#9ca3af")),
        PrState::Open if mergeability == Mergeability::Conflicting => {
            (&icons::GIT_PR, crate::theme::color("#fbbf24"))
        }
        PrState::Open => (&icons::GIT_PR, crate::theme::color("#6ee7b7")),
    };
    glyph(icon, size, color)
}

fn checks_glyph(state: pr_page::ChecksState, kit: &Kit) -> El {
    match state {
        pr_page::ChecksState::Passing => glyph(&icons::CHECK, 14.0, kit.c.success.fg),
        pr_page::ChecksState::Failing => glyph(&icons::CLOSE, 14.0, kit.c.danger.fg),
        pr_page::ChecksState::Pending => glyph(&icons::CLOCK, 14.0, kit.c.warning.fg),
    }
}

pub(crate) fn review_glyph(decision: ReviewDecision, kit: &Kit) -> El {
    match decision {
        ReviewDecision::Approved => glyph(&icons::CHECK, 14.0, kit.c.success.fg),
        ReviewDecision::ChangesRequested => glyph(&icons::ALERT, 14.0, kit.c.danger.fg),
        ReviewDecision::ReviewRequired => glyph(&icons::EYE, 14.0, kit.c.icon_muted),
    }
}

pub(crate) fn diff_stat(additions: u64, deletions: u64, kit: &Kit) -> El {
    row()
        .gap(6.0)
        .child(
            text(format!("+{}", crate::diff_view::compact_count(additions)))
                .font(kit.ty.mono)
                .color(kit.c.success.fg),
        )
        .child(
            text(format!("−{}", crate::diff_view::compact_count(deletions)))
                .font(kit.ty.mono)
                .color(kit.c.danger.fg),
        )
}

/// A label's chip (T3's `PullRequestLabelChip`).
pub(crate) fn label_chip(label: &pr_page::Label, kit: &Kit) -> El {
    let color = label
        .color
        .as_deref()
        .and_then(|c| rune::color::hex(&format!("#{c}")))
        .unwrap_or(kit.c.text_muted);
    row()
        .key(format!("pr-label-{}", label.name))
        .px(6.0)
        .h(18.0)
        .center_y()
        .radius(9.0)
        .border(1.0, color.alpha(0.5))
        .fill(color.alpha(0.14))
        .child(
            text(label.name.clone())
                .font(kit.ty.small)
                .color(kit.c.text_base)
                .truncate(),
        )
}

fn row_view(
    entry: &ListEntry,
    selected: bool,
    speed_mode: bool,
    busy: bool,
    query: &str,
    now: i64,
    kit: &Kit,
) -> El {
    let target = PageRef {
        project_id: ochre_core::ProjectId::from(entry.project_id.as_str()),
        host: entry.host.clone(),
        repository: entry.repository.clone(),
        number: entry.number,
    };
    let matched_elsewhere =
        !query.is_empty() && pr_page::score_match(entry, query) <= pr_page::MATCHED_ELSEWHERE_SCORE;
    let mut signals = row().gap(6.0).center_y();
    if let Some(c) = entry.checks_state {
        signals = signals.child(checks_glyph(c, kit));
    }
    if let Some(r) = entry.review_decision {
        signals = signals.child(review_glyph(r, kit));
    }
    let mut meta = row().gap(8.0).center_y().min_w(0.0).shrink();
    if matched_elsewhere {
        meta = meta.child(
            text(t!("matched in the description"))
                .font(kit.ty.small)
                .color(kit.c.text_faint),
        );
    }
    if let Some(a) = &entry.author {
        meta = meta.child(
            text(a.login.clone())
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .truncate()
                .max_w(160.0),
        );
    }
    meta = meta.child(
        text(entry.repository.clone())
            .font(kit.ty.small)
            .color(kit.c.text_faint)
            .truncate()
            .shrink()
            .min_w(0.0),
    );
    for label in entry.labels.iter().take(2) {
        meta = meta.child(label_chip(label, kit));
    }
    if entry.labels.len() > 2 {
        meta = meta.child(
            text(format!("+{}", entry.labels.len() - 2))
                .font(kit.ty.small)
                .color(kit.c.text_faint),
        );
    }
    let updated = crate::diff_sources::relative_time(&entry.updated_at, now);
    let label = format!("#{} {}", entry.number, entry.title);
    let quick = (speed_mode || busy)
        .then(|| quick_actions(entry, &target, busy, kit))
        .flatten();
    row()
        .key(format!("pr-row-{}", entry_key(entry)))
        .role("button")
        .label(label)
        .focusable(true)
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(10.0)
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
            state.open_pr(target.clone(), crate::pr_detail::DetailTab::Summary)
        })
        .child(el().pt(2.0).child(state_glyph(
            entry.state,
            entry.is_draft,
            entry.mergeability,
            16.0,
        )))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(3.0)
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(format!("#{}", entry.number))
                                .font(kit.ty.mono)
                                .color(kit.c.text_faint),
                        )
                        .child(
                            text(entry.title.clone())
                                .font(kit.ty.ui_medium)
                                .color(kit.c.text_base)
                                .truncate()
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0),
                        )
                        .child(signals)
                        .child(diff_stat(entry.additions, entry.deletions, kit)),
                )
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(meta.grow(1.0))
                        .child(text(updated).font(kit.ty.small).color(kit.c.text_faint)),
                ),
        )
        .children(quick)
}

/// T3's `pullRequestQuickActions`: close and merge an open one, close and mark ready a draft,
/// reopen a closed one, nothing for a merged one.
fn quick_actions(entry: &ListEntry, target: &PageRef, busy: bool, kit: &Kit) -> Option<El> {
    use ochre_wire::pr_page_ops::QuickAction as Q;
    let actions: &[Q] = match (entry.state, entry.is_draft) {
        (PrState::Merged, _) => return None,
        (PrState::Closed, _) => &[Q::Reopen],
        (PrState::Open, true) => &[Q::Close, Q::Ready],
        (PrState::Open, false) => &[Q::Close, Q::Merge],
    };
    let mut group = row().gap(4.0).center_y().shrink();
    for action in actions {
        let (name, label, tone, icon) = match action {
            Q::Close => (
                "close",
                t!("Close", context = "verb, close a pull request"),
                crate::pr_detail::Tone::Danger,
                &icons::GIT_PR_CLOSED,
            ),
            Q::Merge => (
                "merge",
                t!("Merge", context = "verb, merge a pull request"),
                crate::pr_detail::Tone::Outline,
                &icons::GIT_MERGE,
            ),
            Q::Ready => (
                "ready",
                t!("Ready for review"),
                crate::pr_detail::Tone::Outline,
                &icons::GIT_PR,
            ),
            Q::Reopen => (
                "reopen",
                t!("Reopen"),
                crate::pr_detail::Tone::Outline,
                &icons::GIT_PR,
            ),
        };
        let (t, a) = (target.clone(), *action);
        let mut b = crate::pr_detail::xs_button(
            format!("pr-quick-{name}-{}", t.number),
            Some(icon),
            label,
            tone,
            kit,
        );
        if !busy {
            // They act at once, so a press counts only while Shift is really down: its release
            // is missed when another window took it.
            b = b.on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                if tx.mods().shift {
                    state.pr_quick(&t, a, name);
                }
            });
        }
        group = group.child(b);
    }
    Some(group)
}

impl AppState {
    fn pr_quick(
        &mut self,
        target: &PageRef,
        action: ochre_wire::pr_page_ops::QuickAction,
        name: &'static str,
    ) {
        if self.pr.quick_pending.is_some() {
            return;
        }
        self.pr.quick_pending = Some(format!(
            "{}:{}#{}",
            target.host, target.repository, target.number
        ));
        let (api, target) = (self.pr_api(), target.clone());
        self.spawn_message(async move {
            Incoming::Pr(Box::new(Reply::Quick {
                key: target.key(),
                action: name,
                result: api.quick(&target, action).await,
            }))
        });
    }

    pub(crate) fn pr_quick_reply(
        &mut self,
        key: String,
        action: &'static str,
        result: Result<(), String>,
    ) {
        self.pr.quick_pending = None;
        let none = ochre_wire::source_control::Cta::None;
        match result {
            Ok(()) => self.toast(crate::pr_detail::success_label(action), None, false, none),
            Err(error) => self.toast(
                crate::pr_detail::failure_label(action),
                Some(error),
                true,
                none,
            ),
        }
        self.load_pr_list();
        if self.pr.details.contains_key(&key) {
            self.refresh_pr_detail(&key);
        }
    }
}

// ---- Links (T3's `openPullRequestLink.ts`) ----

impl AppState {
    fn pr_repository_projects(&mut self) -> Vec<pr_page::RepositoryProject> {
        self.pr
            .projects
            .iter()
            .map(PageProject::as_repository)
            .collect()
    }

    /// A pull request link opens its page when the setting is on and a project holds the
    /// repository (any project on its host when opened from a thread); a commit link opens its
    /// diff when the commit is in the thread's workspace. Ctrl and middle clicks never come here.
    pub(crate) fn open_pull_request_link(&mut self, url: &str, tx: &mut Tx) -> bool {
        if !self.settings.pull_request_links_open_in_app {
            return false;
        }
        let lend = self.selected.is_some();
        let projects = self.pr_repository_projects();
        if let Some(target) = pr_page::resolve_link(url, &projects, lend) {
            self.open_pull_request_target(&target);
            return true;
        }
        let Some((host, repo, sha)) = pr_page::parse_commit_url(url) else {
            return false;
        };
        let Some(root) = self.workspace_root() else {
            return false;
        };
        let here = projects.iter().any(|p| {
            p.host.eq_ignore_ascii_case(&host) && p.repository.eq_ignore_ascii_case(&repo)
        });
        if here && !self.host_fs.is_local() {
            // The repository is on another machine: its host looks the commit up, and a commit it
            // does not have opens as any other link.
            let (client, url) = (self.client.clone(), url.to_owned());
            let probe = ochre_wire::host_files::CommitProbe {
                root: root.to_string_lossy().into_owned(),
                sha: sha.clone(),
            };
            self.ask_with_tx(
                async move {
                    let found = client.link_probe(Vec::new(), vec![probe]).await;
                    found.is_ok_and(|p| p.commits.first() == Some(&true))
                },
                move |state, tx, known| match known {
                    true => state.open_commit_diff(sha, tx),
                    false => state.open_issue_link(&url, false, tx),
                },
            );
            return true;
        }
        let known = here
            && std::process::Command::new("git")
                .args(["cat-file", "-e", &format!("{sha}^{{commit}}")])
                .current_dir(root)
                .output()
                .is_ok_and(|o| o.status.success());
        if !known {
            return false;
        }
        self.open_commit_diff(sha, tx);
        true
    }

    fn open_commit_diff(&mut self, sha: String, tx: &mut Tx) {
        self.open_diff(
            Some(crate::diff_sources::DiffSource::Commit {
                sha,
                subject: String::new(),
            }),
            None,
            tx,
        );
    }

    pub(crate) fn open_pull_request_target(&mut self, target: &pr_page::LinkTarget) {
        let tab = match target.tab {
            pr_page::LinkTab::Summary => crate::pr_detail::DetailTab::Summary,
            pr_page::LinkTab::Code => crate::pr_detail::DetailTab::Code,
            pr_page::LinkTab::Timeline => crate::pr_detail::DetailTab::Timeline,
        };
        let page_ref = PageRef {
            project_id: ochre_core::ProjectId::from(target.project_id.as_str()),
            host: target.host.clone(),
            repository: target.repository.clone(),
            number: target.number,
        };
        // From a thread the pull request is a tab of its right panel.
        if self.selected.is_some() && !self.pr.open {
            let key = page_ref.key();
            self.pr_panel_refs.insert(key.clone(), page_ref);
            let known = self.pr.details.contains_key(&key);
            let view = self.pr.details.entry(key.clone()).or_default();
            view.tab = tab;
            view.reveal = target.reveal.clone();
            if !known {
                self.refresh_pr_detail(&key);
            }
            self.load_pr_tab(&key);
            self.show_tab(crate::files::Tab::PullRequest(key));
            return;
        }
        if !self.pr.open {
            self.open_pull_requests();
        }
        self.open_pr(
            PageRef {
                project_id: ochre_core::ProjectId::from(target.project_id.as_str()),
                host: target.host.clone(),
                repository: target.repository.clone(),
                number: target.number,
            },
            tab,
        );
        let key = PageRef {
            project_id: ochre_core::ProjectId::from(target.project_id.as_str()),
            host: target.host.clone(),
            repository: target.repository.clone(),
            number: target.number,
        }
        .key();
        if let Some(view) = self.pr_view_mut(&key) {
            view.reveal = target.reveal.clone();
        }
    }
}
