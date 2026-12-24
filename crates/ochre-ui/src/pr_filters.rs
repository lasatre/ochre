//! The pull request list's Sort, Filters and Views menus and the saved view dialog (T3's
//! `PullRequestCompactFilterMenu`, `PullRequestFiltersMenu`, `SavedViewsMenu`).

use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use ochre_i18n::{Msg, jsx, msg, t};
use ochre_wire::pr_page::{self, ChecksFilter, DraftFilter, Involvement, ListState, ReviewFilter};
use ochre_wire::pr_page::{ListPrefs, SavedView, VIEW_NAME_MAX, ViewNameError};
use rune::{Color, El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Menu, MenuEntry, MenuItem};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::pr_page::{Dropdown, FilterSub, INVOLVEMENTS, SORTS, STATES};
use crate::view::glyph;

/// The Views menu's state: the view the list matches, and the name dialog.
#[derive(Default)]
pub(crate) struct ViewsUi {
    pub(crate) selected: Option<String>,
    pub(crate) editor: Option<ViewEditor>,
}

pub(crate) struct ViewEditor {
    /// The view being renamed; `None` saves the current controls as a new one.
    pub(crate) id: Option<String>,
    pub(crate) name: TextEdit,
}

const DRAFTS: [(Option<DraftFilter>, Msg); 3] = [
    (None, msg!("All", context = "pull request filter")),
    (Some(DraftFilter::Only), msg!("Drafts only")),
    (Some(DraftFilter::Hide), msg!("Hide drafts")),
];

const REVIEWS: [(Option<ReviewFilter>, Msg); 5] = [
    (None, msg!("All", context = "pull request filter")),
    (
        Some(ReviewFilter::Approved),
        msg!("Approved", context = "review decision"),
    ),
    (
        Some(ReviewFilter::ChangesRequested),
        msg!("Changes requested"),
    ),
    (Some(ReviewFilter::ReviewRequired), msg!("Review required")),
    (Some(ReviewFilter::None), msg!("No reviews")),
];

const CHECKS: [(Option<ChecksFilter>, Msg); 3] = [
    (None, msg!("All", context = "pull request filter")),
    (
        Some(ChecksFilter::Passing),
        msg!("Passing", context = "checks filter"),
    ),
    (
        Some(ChecksFilter::Failing),
        msg!("Failing", context = "checks filter"),
    ),
];

pub(crate) fn trigger(
    key: &'static str,
    icon: Option<&'static rune::Icon>,
    label: String,
    a11y: String,
    badge: Option<String>,
    kit: &Kit,
) -> El {
    let mut trigger = row()
        .key(key)
        .role("button")
        .label(a11y)
        .focusable(true)
        .h(tap(32.0))
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_muted)
        .hover(kit.c.hover);
    if let Some(icon) = icon {
        trigger = trigger.child(glyph(icon, 14.0, kit.c.icon_muted));
    }
    trigger = trigger.child(
        text(label)
            .font(kit.ty.small_medium)
            .color(kit.c.text_base)
            .truncate()
            .max_w(160.0),
    );
    if let Some(badge) = badge {
        trigger = trigger.child(
            row()
                .px(6.0)
                .h(16.0)
                .center_y()
                .radius(8.0)
                .fill(kit.c.layer_02)
                .child(text(badge).font(kit.ty.small).color(kit.c.text_muted)),
        );
    }
    trigger.child(glyph(&icons::CHEVRON_DOWN, 12.0, kit.c.icon_faint))
}

fn open_dropdown(state: &mut AppState, menu: Dropdown) {
    state.pr.menu = if state.pr.menu == menu {
        Dropdown::None
    } else {
        menu
    };
}

fn close(state: &mut AppState) {
    state.pr.menu = Dropdown::None;
}

pub(crate) fn sort_menu(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let current = state.pr_prefs().sort();
    let mut menu = Menu::new("pr-sort")
        .label(t!("Sort pull requests"))
        .trigger(
            trigger(
                "pr-sort-trigger",
                Some(&icons::ARROW_RIGHT_LEFT),
                t!("Sort", context = "verb, sort a list"),
                t!("Sort pull requests"),
                None,
                kit,
            )
            .on_press(|state: &mut AppState| open_dropdown(state, Dropdown::Sort)),
        )
        .open(state.pr.menu == Dropdown::Sort)
        .on_close(close);
    for (sort, label) in SORTS {
        menu = menu.item(
            MenuItem::new(label.text())
                .key(format!("pr-sort-{}", sort.key()))
                .checked(sort == current)
                .on_select(move |state: &mut AppState| {
                    state.pr.menu = Dropdown::None;
                    state.update_pr_prefs(|p| p.sort = Some(sort));
                }),
        );
    }
    menu.build(kit, overlays)
}

fn radio_items<T: Copy + PartialEq + 'static>(
    key: &str,
    options: &[(T, String)],
    current: T,
    apply: impl Fn(&mut ListPrefs, T) + Clone + 'static,
) -> Vec<MenuItem> {
    options
        .iter()
        .enumerate()
        .map(|(i, (value, label))| {
            let (value, apply) = (*value, apply.clone());
            MenuItem::new(label.clone())
                .key(format!("{key}-{i}"))
                .checked(value == current)
                .on_select(move |state: &mut AppState| {
                    state.pr.menu = Dropdown::None;
                    state.update_pr_prefs(|p| apply(p, value));
                })
        })
        .collect()
}

fn radio<T: Copy + PartialEq + 'static>(
    key: &str,
    options: &[(T, String)],
    current: T,
    apply: impl Fn(&mut ListPrefs, T) + Clone + 'static,
) -> Vec<MenuEntry> {
    radio_items(key, options, current, apply)
        .into_iter()
        .map(MenuEntry::item)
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
                state.pr.menu = Dropdown::Filters(which);
            } else if state.pr.menu == Dropdown::Filters(which) {
                state.pr.menu = Dropdown::Filters(FilterSub::None);
            }
        })
}

/// How many controls differ from the defaults (T3's filter count badge).
fn filter_count(prefs: &ListPrefs) -> usize {
    [
        prefs.state != ListState::Open,
        prefs.involvement != Involvement::All,
        prefs.host.is_some(),
        prefs.project_id.is_some(),
        prefs.draft.is_some(),
        prefs.review.is_some(),
        prefs.checks.is_some(),
        prefs.author.is_some(),
    ]
    .into_iter()
    .filter(|b| *b)
    .count()
        + prefs.labels.len()
}

pub(crate) fn filters_menu(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let prefs = state.pr_prefs().clone();
    let open = match state.pr.menu {
        Dropdown::Filters(sub) => Some(sub),
        _ => None,
    };
    let count = filter_count(&prefs);
    let resolve = |m: &Msg| m.text();
    let states: Vec<(ListState, String)> = STATES.iter().map(|(v, m)| (*v, resolve(m))).collect();
    let involvements: Vec<(Involvement, String)> =
        INVOLVEMENTS.iter().map(|(v, m)| (*v, resolve(m))).collect();
    let drafts: Vec<(Option<DraftFilter>, String)> =
        DRAFTS.iter().map(|(v, m)| (*v, resolve(m))).collect();
    let reviews: Vec<(Option<ReviewFilter>, String)> =
        REVIEWS.iter().map(|(v, m)| (*v, resolve(m))).collect();
    let checks: Vec<(Option<ChecksFilter>, String)> =
        CHECKS.iter().map(|(v, m)| (*v, resolve(m))).collect();

    // Authors and labels come from the rows read, most used first.
    let (labels, authors) = state
        .pr
        .list
        .as_ref()
        .map(|l| pr_page::collect_facets(&l.entries))
        .unwrap_or_default();
    let mut author_entries = vec![MenuEntry::item(
        MenuItem::new(jsx!("Anyone"))
            .key("pr-author-anyone")
            .checked(prefs.author.is_none())
            .on_select(|state: &mut AppState| {
                state.pr.menu = Dropdown::None;
                state.update_pr_prefs(|p| p.author = None);
            }),
    )];
    let mut seen = vec![];
    let selected_author = prefs.author.clone();
    for login in selected_author
        .iter()
        .cloned()
        .chain(authors.iter().map(|a| a.login.clone()))
    {
        if seen.iter().any(|s: &String| s.eq_ignore_ascii_case(&login)) {
            continue;
        }
        seen.push(login.clone());
        let checked = selected_author
            .as_deref()
            .is_some_and(|a| a.eq_ignore_ascii_case(&login));
        author_entries.push(MenuEntry::item(
            MenuItem::new(login.clone())
                .key(format!("pr-author-{login}"))
                .checked(checked)
                .on_select(move |state: &mut AppState| {
                    state.pr.menu = Dropdown::None;
                    let login = login.clone();
                    state.update_pr_prefs(|p| p.author = Some(login));
                }),
        ));
        if seen.len() >= 12 {
            break;
        }
    }
    author_entries.push(MenuEntry::item(
        MenuItem::new(t!("Search people…"))
            .key("pr-author-search")
            .icon(&icons::SEARCH)
            .on_select_tx(|state: &mut AppState, tx: &mut Tx| {
                state.pr.menu = Dropdown::None;
                state.pr.author_search = Some(Box::default());
                tx.focus("pr-author-query", true);
            }),
    ));
    let mut label_entries = vec![];
    let mut label_names: Vec<String> = prefs.labels.clone();
    for l in &labels {
        if !label_names.iter().any(|n| n.eq_ignore_ascii_case(&l.name)) {
            label_names.push(l.name.clone());
        }
    }
    if label_names.is_empty() {
        label_entries.push(MenuEntry::Label(t!("No labels found")));
    }
    for name in label_names.into_iter().take(24) {
        let on = prefs.labels.iter().any(|n| n.eq_ignore_ascii_case(&name));
        label_entries.push(MenuEntry::item(
            MenuItem::new(name.clone())
                .key(format!("pr-label-pick-{name}"))
                .checked(on)
                .on_select(move |state: &mut AppState| {
                    state.pr.menu = Dropdown::None;
                    let name = name.clone();
                    state.update_pr_prefs(|p| {
                        if let Some(at) =
                            p.labels.iter().position(|n| n.eq_ignore_ascii_case(&name))
                        {
                            p.labels.remove(at);
                        } else if p.labels.len() < pr_page::LABELS_MAX {
                            p.labels.push(name);
                        }
                    });
                }),
        ));
    }
    let mut projects = vec![(None, t!("All projects"))];
    projects.extend(
        state
            .pr
            .projects
            .iter()
            .map(|p| (Some(p.project_id.to_string()), p.title.clone())),
    );
    let project_entries: Vec<MenuEntry> = projects
        .into_iter()
        .enumerate()
        .map(|(i, (id, label))| {
            let checked = prefs.project_id == id;
            MenuEntry::item(
                MenuItem::new(label)
                    .key(format!("pr-project-{i}"))
                    .checked(checked)
                    .on_select(move |state: &mut AppState| {
                        state.pr.menu = Dropdown::None;
                        let id = id.clone();
                        state.update_pr_prefs(|p| p.project_id = id);
                    }),
            )
        })
        .collect();

    let author_label = prefs.author.clone().unwrap_or_else(|| jsx!("Anyone"));
    let labels_label = if prefs.labels.is_empty() {
        t!("Any", context = "no label filter")
    } else {
        t!(
            "{count, plural, one {{count} selected} other {{count} selected}}",
            count = prefs.labels.len()
        )
    };
    let open_sub = open.unwrap_or(FilterSub::None);
    let menu = Menu::new("pr-filters")
        .label(t!("Filters"))
        .trigger(
            trigger(
                "pr-filters-trigger",
                Some(&icons::SLIDERS),
                jsx!("Filters"),
                jsx!("Filters"),
                (count > 0).then(|| count.to_string()),
                kit,
            )
            .on_press(|state: &mut AppState| {
                open_dropdown(state, Dropdown::Filters(FilterSub::None))
            }),
        )
        .open(open.is_some())
        .on_close(close)
        .min_width(220.0)
        .item(sub(
            t!("State", context = "pull request filter"),
            "pr-filter-state",
            FilterSub::State,
            open_sub,
            radio("pr-state", &states, prefs.state, |p, v| p.state = v),
        ))
        .item(sub(
            t!("Involvement"),
            "pr-filter-involvement",
            FilterSub::Involvement,
            open_sub,
            radio(
                "pr-involvement",
                &involvements,
                prefs.involvement,
                |p, v| p.involvement = v,
            ),
        ))
        .separator()
        .item(
            sub(
                jsx!("Author"),
                "pr-filter-author",
                FilterSub::Author,
                open_sub,
                author_entries,
            )
            .badge(author_label),
        )
        .item(
            sub(
                jsx!("Labels"),
                "pr-filter-labels",
                FilterSub::Labels,
                open_sub,
                label_entries,
            )
            .badge(labels_label),
        )
        .item(sub(
            t!("Draft", context = "pull request filter"),
            "pr-filter-draft",
            FilterSub::Draft,
            open_sub,
            radio("pr-draft", &drafts, prefs.draft, |p, v| p.draft = v),
        ))
        .item(sub(
            t!("Review", context = "pull request filter"),
            "pr-filter-review",
            FilterSub::Review,
            open_sub,
            radio("pr-review", &reviews, prefs.review, |p, v| p.review = v),
        ))
        .item(sub(
            t!("Checks", context = "pull request filter"),
            "pr-filter-checks",
            FilterSub::Checks,
            open_sub,
            radio("pr-checks", &checks, prefs.checks, |p, v| p.checks = v),
        ))
        .separator()
        .item(sub(
            t!("Project", context = "pull request filter"),
            "pr-filter-project",
            FilterSub::Project,
            open_sub,
            project_entries,
        ));
    menu.build(kit, overlays)
}

pub(crate) fn host_menu(
    state: &AppState,
    hosts: &[String],
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> El {
    let current = state.pr_prefs().host.clone();
    let label = current
        .clone()
        .unwrap_or_else(|| t!("All", context = "all providers"));
    let mut menu = Menu::new("pr-host")
        .label(t!("Filter by provider"))
        .trigger(
            trigger(
                "pr-host-trigger",
                Some(&icons::GLOBE),
                label,
                t!("Filter by provider"),
                None,
                kit,
            )
            .on_press(|state: &mut AppState| open_dropdown(state, Dropdown::Host)),
        )
        .open(state.pr.menu == Dropdown::Host)
        .on_close(close);
    let all = std::iter::once((None, t!("All", context = "all providers")));
    for (i, (value, label)) in all
        .chain(hosts.iter().map(|h| (Some(h.clone()), h.clone())))
        .enumerate()
    {
        let checked = current == value;
        menu = menu.item(
            MenuItem::new(label)
                .key(format!("pr-host-{i}"))
                .checked(checked)
                .on_select(move |state: &mut AppState| {
                    state.pr.menu = Dropdown::None;
                    let value = value.clone();
                    state.update_pr_prefs(|p| p.host = value);
                }),
        );
    }
    menu.build(kit, overlays)
}

// ---- Saved views ----

impl AppState {
    pub(crate) fn pr_views(&self) -> &[SavedView] {
        &self.settings.pull_requests.views
    }

    /// The view the list is showing: the one picked, or the first that matches the controls.
    pub(crate) fn pr_selected_view(&self) -> Option<&SavedView> {
        let prefs = self.pr_prefs();
        self.pr_views()
            .iter()
            .find(|v| Some(&v.id) == self.pr.views.selected.as_ref())
            .or_else(|| {
                self.pr_views()
                    .iter()
                    .find(|v| pr_page::view_matches(v, prefs))
            })
    }

    fn apply_pr_view(&mut self, id: &str) {
        let Some(view) = self.pr_views().iter().find(|v| v.id == id).cloned() else {
            return;
        };
        self.pr.views.selected = Some(view.id.clone());
        let prefs = view.preferences.normalized();
        self.update_pr_prefs(|p| *p = prefs);
    }

    fn open_pr_view_editor(&mut self, id: Option<String>, name: &str, tx: &mut Tx) {
        let mut edit = TextEdit::default();
        edit.replace_text(name);
        self.pr.views.editor = Some(ViewEditor { id, name: edit });
        tx.focus_when_shown("pr-view-name", true);
    }

    pub(crate) fn save_pr_view(&mut self) {
        let Some(editor) = &self.pr.views.editor else {
            return;
        };
        if pr_page::view_name_error(&editor.name.text, self.pr_views(), editor.id.as_deref())
            .is_some()
        {
            return;
        }
        let name = editor.name.text.trim().to_owned();
        let editing = editor.id.clone();
        let current = self.pr_prefs().normalized();
        let id = match &editing {
            Some(id) => {
                if let Some(v) = self
                    .settings
                    .pull_requests
                    .views
                    .iter_mut()
                    .find(|v| &v.id == id)
                {
                    v.name = name;
                }
                id.clone()
            }
            None => {
                let id = format!("view-{}", crate::app::now_ms());
                self.settings.pull_requests.views.push(SavedView {
                    id: id.clone(),
                    name,
                    preferences: current,
                });
                id
            }
        };
        self.pr.views.selected = Some(id);
        self.pr.views.editor = None;
        self.save_pr_prefs();
    }

    fn update_pr_view(&mut self, id: &str) {
        let current = self.pr_prefs().normalized();
        if let Some(v) = self
            .settings
            .pull_requests
            .views
            .iter_mut()
            .find(|v| v.id == id)
        {
            v.preferences = current;
        }
        self.save_pr_prefs();
    }

    fn delete_pr_view(&mut self, id: &str) {
        self.settings.pull_requests.views.retain(|v| v.id != id);
        self.pr.views.selected = None;
        self.save_pr_prefs();
    }
}

pub(crate) fn views_menu(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let prefs = state.pr_prefs();
    let selected = state.pr_selected_view().cloned();
    let modified = selected
        .as_ref()
        .is_some_and(|v| !pr_page::view_matches(v, prefs));
    let label = selected.as_ref().map_or_else(
        || t!("Views", context = "saved filter views menu"),
        |v| v.name.clone(),
    );
    let mut trigger_el = trigger(
        "pr-views-trigger",
        Some(&icons::BOOKMARK),
        label,
        t!("Saved pull request views"),
        modified.then(|| "*".to_owned()),
        kit,
    );
    trigger_el = trigger_el.on_press(|state: &mut AppState| open_dropdown(state, Dropdown::Views));
    let mut menu = Menu::new("pr-views")
        .label(t!("Saved pull request views"))
        .trigger(trigger_el)
        .open(state.pr.menu == Dropdown::Views)
        .on_close(close)
        .min_width(220.0);
    for view in state.pr_views() {
        let id = view.id.clone();
        let current = selected.as_ref().is_some_and(|s| s.id == view.id) && !modified;
        menu = menu.item(
            MenuItem::new(view.name.clone())
                .key(format!("pr-view-{}", view.id))
                .icon(&icons::BOOKMARK)
                .checked(current)
                .on_select(move |state: &mut AppState| {
                    state.pr.menu = Dropdown::None;
                    state.apply_pr_view(&id);
                }),
        );
    }
    if !state.pr_views().is_empty() {
        menu = menu.separator();
    }
    let suggest = pr_page::suggests_review_view_name(prefs);
    menu = menu.item(
        MenuItem::new(t!("Save current view…"))
            .key("pr-view-save")
            .icon(&icons::PLUS)
            .on_select_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.pr.menu = Dropdown::None;
                let name = if suggest {
                    t!("PRs Requesting My Review")
                } else {
                    String::new()
                };
                state.open_pr_view_editor(None, &name, tx);
            }),
    );
    if let Some(view) = selected {
        if modified {
            let id = view.id.clone();
            menu = menu.item(
                MenuItem::new(jsx!("Update saved view"))
                    .key("pr-view-update")
                    .on_select(move |state: &mut AppState| {
                        state.pr.menu = Dropdown::None;
                        state.update_pr_view(&id);
                    }),
            );
        }
        let (rename_id, rename_name) = (view.id.clone(), view.name.clone());
        let delete_id = view.id.clone();
        menu = menu
            .item(
                MenuItem::new(jsx!("Rename view…"))
                    .key("pr-view-rename")
                    .on_select_tx(move |state: &mut AppState, tx: &mut Tx| {
                        state.pr.menu = Dropdown::None;
                        state.open_pr_view_editor(Some(rename_id.clone()), &rename_name, tx);
                    }),
            )
            .item(
                MenuItem::new(jsx!("Delete view"))
                    .key("pr-view-delete")
                    .danger(true)
                    .on_select(move |state: &mut AppState| {
                        state.pr.menu = Dropdown::None;
                        state.delete_pr_view(&delete_id);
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

/// The save and rename dialog (T3's `SavedViewsMenu` dialog).
pub(crate) fn dialogs(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    author_dialog(state, kit, overlays);
    let Some(editor) = &state.pr.views.editor else {
        return;
    };
    let error = pr_page::view_name_error(&editor.name.text, state.pr_views(), editor.id.as_deref());
    let title = if editor.id.is_some() {
        t!("Rename PR view")
    } else {
        t!("Save PR view")
    };
    let mut body = col().w_full().px(16.0).pb(4.0).gap(6.0).child(
        text(jsx!("View name"))
            .font(kit.ty.small_medium)
            .color(kit.c.text_base),
    );
    body = body.child(
        TextInput::new(&editor.name)
            .label(jsx!("View name"))
            .placeholder(t!("PRs Requesting My Review"))
            .width(None)
            .on_edit(|state: &mut AppState| {
                &mut state
                    .pr
                    .views
                    .editor
                    .get_or_insert_with(|| ViewEditor {
                        id: None,
                        name: TextEdit::default(),
                    })
                    .name
            })
            .on_submit(|state: &mut AppState, _| state.save_pr_view())
            .build(kit)
            .key("pr-view-name"),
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
                .on_press(|state: &mut AppState| state.pr.views.editor = None)
                .build(kit)
                .key("pr-view-cancel"),
        )
        .child(
            Button::new(jsx!("Save"))
                .control_size(ControlSize::Regular)
                .disabled(error.is_some())
                .on_press(|state: &mut AppState| state.save_pr_view())
                .build(kit)
                .key("pr-view-confirm"),
        );
    Dialog::new("pr-view-dialog", title)
        .description(jsx!(
            "Save your search, filters, and sort order on this device."
        ))
        .width(440.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.pr.views.editor = None)
        .child(body)
        .child(actions)
        .build(kit, overlays);
    let _ = (Color::TRANSPARENT, el());
}

/// The author picker's host search (T3 asks the host for authors the rows do not show).
#[derive(Default)]
pub(crate) struct AuthorSearch {
    pub(crate) query: TextEdit,
    at: Option<f64>,
    seq: u64,
    results: Vec<String>,
    loading: bool,
    error: Option<String>,
}

impl AppState {
    pub(crate) fn author_search_tick(&mut self, clock: f64, tx: &mut rune::Tx) -> bool {
        let Some(search) = self.pr.author_search.as_mut() else {
            return false;
        };
        let Some(at) = search.at else {
            return false;
        };
        if clock - at < 0.3 {
            tx.wake_at(at + 0.3);
            return false;
        }
        search.at = None;
        let text = search.query.text.trim().to_owned();
        if text.is_empty() {
            search.results.clear();
            search.loading = false;
            return true;
        }
        search.seq += 1;
        search.loading = true;
        let (seq, api) = (search.seq, self.pr_api());
        let host = self
            .pr
            .list
            .as_ref()
            .and_then(|l| l.hosts.first().cloned())
            .unwrap_or_else(|| "github.com".to_owned());
        let project = self.pr_prefs().project_id.clone();
        self.spawn_message(async move {
            crate::app::Incoming::Pr(Box::new(crate::pr_page::Reply::Authors {
                seq,
                result: api.author_search(&host, project.as_deref(), &text).await,
            }))
        });
        true
    }

    pub(crate) fn pr_authors_reply(&mut self, seq: u64, result: Result<Vec<String>, String>) {
        let Some(search) = self.pr.author_search.as_mut() else {
            return;
        };
        if seq != search.seq {
            return;
        }
        search.loading = false;
        match result {
            Ok(found) => {
                search.results = found;
                search.error = None;
            }
            Err(e) => search.error = Some(e),
        }
    }
}

pub(crate) fn author_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(search) = &state.pr.author_search else {
        return;
    };
    let mut body = col().w_full().px(16.0).pb(8.0).gap(6.0).child(
        TextInput::new(&search.query)
            .label(t!("Search people…"))
            .placeholder(t!("Search people…"))
            .width(None)
            .on_edit(|state: &mut AppState| {
                &mut state
                    .pr
                    .author_search
                    .get_or_insert_with(Box::default)
                    .query
            })
            .on_change(|state: &mut AppState, _| {
                let clock = state.clock;
                if let Some(s) = state.pr.author_search.as_mut() {
                    s.at = Some(clock);
                }
            })
            .build(kit)
            .key("pr-author-query"),
    );
    if let Some(error) = &search.error {
        body = body.child(
            text(error.clone())
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap(),
        );
    } else if search.results.is_empty() && !search.query.text.trim().is_empty() && !search.loading {
        body = body.child(
            text(t!("No matching people"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
    }
    for login in &search.results {
        let l = login.clone();
        body = body.child(
            row()
                .key(format!("pr-author-result-{login}"))
                .role("button")
                .label(login.clone())
                .focusable(true)
                .w_full()
                .px(10.0)
                .py(7.0)
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| {
                    let login = l.clone();
                    state.pr.author_search = None;
                    state.update_pr_prefs(|p| p.author = Some(login));
                })
                .child(
                    text(login.clone())
                        .font(kit.ty.small)
                        .color(kit.c.text_base),
                ),
        );
    }
    Dialog::new("pr-author-dialog", t!("Author"))
        .width(380.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.pr.author_search = None)
        .child(body)
        .build(kit, overlays);
}

/// T3's `PullRequestCompactFilterMenu`: the state or involvement as a quiet dropdown in the
/// page header, so the two main filters are one press away without opening Filters.
pub(crate) fn header_tabs(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> Vec<El> {
    let prefs = state.pr_prefs().clone();
    let states: Vec<(ListState, String)> = STATES.iter().map(|(v, m)| (*v, m.text())).collect();
    let involvements: Vec<(Involvement, String)> =
        INVOLVEMENTS.iter().map(|(v, m)| (*v, m.text())).collect();
    let current = |label: String| {
        row()
            .gap(4.0)
            .center_y()
            .child(text(label).font(kit.ty.small).color(kit.c.text_muted))
            .child(glyph(&icons::CHEVRON_DOWN, 11.0, kit.c.icon_faint))
    };
    let state_label = states
        .iter()
        .find(|(v, _)| *v == prefs.state)
        .map(|(_, l)| l.clone())
        .unwrap_or_default();
    let involvement_label = involvements
        .iter()
        .find(|(v, _)| *v == prefs.involvement)
        .map(|(_, l)| l.clone())
        .unwrap_or_default();
    let mk = |key: &'static str,
              label_text: String,
              a11y: String,
              which: Dropdown,
              shown: String,
              entries: Vec<MenuItem>,
              overlays: &mut Vec<El>| {
        let _ = label_text;
        let mut menu = Menu::new(key)
            .label(a11y.clone())
            .trigger(
                el().key(format!("{key}-trigger"))
                    .role("button")
                    .label(a11y)
                    .focusable(true)
                    .h(tap(26.0))
                    .px(8.0)
                    .center_y()
                    .radius(kit.radius.md)
                    .hover(kit.c.hover)
                    .child(current(shown))
                    .on_press(move |state: &mut AppState| open_dropdown(state, which)),
            )
            .open(state.pr.menu == which)
            .on_close(close);
        for entry in entries {
            menu = menu.item(entry);
        }
        menu.build(kit, overlays)
    };
    vec![
        mk(
            "pr-state-tabs",
            String::new(),
            t!("Filter by state"),
            Dropdown::StateTabs,
            state_label,
            radio_items("pr-tab-state", &states, prefs.state, |p, v| p.state = v),
            overlays,
        ),
        mk(
            "pr-involvement-tabs",
            String::new(),
            t!("Filter by involvement"),
            Dropdown::InvolvementTabs,
            involvement_label,
            radio_items(
                "pr-tab-involvement",
                &involvements,
                prefs.involvement,
                |p, v| p.involvement = v,
            ),
            overlays,
        ),
    ]
}
