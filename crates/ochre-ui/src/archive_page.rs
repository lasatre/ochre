//! Settings > Archive (T3's `ArchivedThreadsPanel`): archived threads by project, with
//! Unarchive and Delete on each row and in its context menu.

use crate::broadcast::TextInput;
use ochre_core::{Project, ThreadId};
use ochre_i18n::t;
use ochre_wire::ThreadSummary;
use rune::{El, PointerPress, PopupItem, PopupMenu, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::app_menu::Look as _;
use crate::icons;
use crate::layout::tap;
use crate::settings_view::section_card;
use crate::view::non_empty_title;

/// The archived threads of each project, newest archive first, in the project picker's order.
fn groups<'a>(state: &'a AppState, query: &str) -> Vec<(&'a Project, Vec<&'a ThreadSummary>)> {
    let mut projects: Vec<&Project> = state.projects.iter().collect();
    state.sort_projects(&mut projects);
    projects
        .into_iter()
        .filter(|p| {
            state
                .settings_project
                .as_ref()
                .is_none_or(|picked| picked == &p.id)
        })
        .filter_map(|project| {
            let mut threads: Vec<&ThreadSummary> = state
                .archived
                .iter()
                .filter(|s| s.thread.project_id == project.id)
                .filter(|s| {
                    query.is_empty()
                        || ochre_wire::search_fold::fold_search(&project.name).contains(query)
                        || ochre_wire::search_fold::fold_search(&non_empty_title(s)).contains(query)
                })
                .collect();
            threads.sort_by(|a, b| {
                b.thread
                    .updated_at
                    .cmp(&a.thread.updated_at)
                    .then_with(|| b.thread.id.cmp(&a.thread.id))
            });
            (!threads.is_empty()).then_some((project, threads))
        })
        .collect()
}

pub(crate) fn page(state: &AppState, kit: &Kit) -> El {
    let query = ochre_wire::search_fold::fold_search(state.extra.archive_search.text.trim());
    let groups = groups(state, &query);
    if groups.is_empty() && query.is_empty() {
        // T3's empty archive: what goes here, and how.
        return crate::empty_page::empty_state(
            kit,
            &icons::ARCHIVE,
            &t!("No archived threads"),
            &t!("Threads you archive stay here and can be restored at any time."),
        );
    }
    let now = crate::app::now_ms();
    let mut page = col().w_full().gap(24.0).child(
        TextInput::new(&state.extra.archive_search)
            .label(t!("Search archived threads"))
            .placeholder(t!("Search archived threads"))
            .width(None)
            .search(16.0)
            .on_edit(|state: &mut AppState| &mut state.extra.archive_search)
            .on_key(|state: &mut AppState, event, _| {
                let search = &mut state.extra.archive_search;
                let clears = event.key == rune::Key::Escape && !search.text.is_empty();
                if clears {
                    search.replace_text("");
                }
                clears
            })
            .build(kit)
            .key("archive-search"),
    );
    if groups.is_empty() {
        return page.child(crate::empty_page::empty_state(
            kit,
            &icons::SEARCH,
            &t!("No matching archived threads"),
            &t!("Try another title or project."),
        ));
    }
    for (project, threads) in groups {
        let rows: Vec<El> = threads
            .into_iter()
            .map(|summary| thread_row(state, kit, summary, now))
            .collect();
        let heading = row()
            .w_full()
            .px(4.0)
            .gap(8.0)
            .center_y()
            .child(crate::projects::project_icon(state, kit, project, 16.0))
            .child(
                text(project.name.clone())
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base)
                    .truncate(),
            );
        page = page.child(
            col()
                .w_full()
                .gap(8.0)
                .child(heading)
                .child(section_card(kit, rows)),
        );
    }
    page
}

fn thread_row(state: &AppState, kit: &Kit, summary: &ThreadSummary, now: i64) -> El {
    let id = summary.thread.id.clone();
    let title = non_empty_title(summary);
    let note = t!(
        "Archived {archived} \u{b7} Created {created}",
        archived = crate::diff_sources::relative_ms(summary.thread.updated_at, now),
        created = crate::diff_sources::relative_ms(summary.thread.created_at, now)
    );
    let _ = state;
    let action = |key: &'static str,
                  icon: &'static rune::Icon,
                  label: String,
                  help: String,
                  danger: bool,
                  id: ThreadId,
                  delete: bool| {
        el().key(format!("{key}-{id}"))
            .role("button")
            .label(label)
            .help(help)
            .focusable(true)
            .size(tap(28.0), tap(28.0))
            .center()
            .radius(kit.radius.md)
            .border(
                1.0,
                if danger {
                    kit.c.danger.fg.alpha(0.4)
                } else {
                    kit.c.border_strong
                },
            )
            .hover(kit.c.hover)
            .on_press(move |state: &mut AppState| {
                if delete {
                    state.request_delete(id.clone());
                } else {
                    state.unarchive_thread(id.clone());
                }
            })
            .child(rune::icon(icon, 14.0).color(if danger {
                kit.c.danger.fg
            } else {
                kit.c.icon_muted
            }))
    };
    let menu = PopupMenu::new()
        .item(PopupItem::new("unarchive", t!("Unarchive")))
        .item(PopupItem::new("delete", t!("Delete", context = "verb, deletes a thread")).danger());
    let menu_id = id.clone();
    row()
        .key(format!("archived-{id}"))
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(16.0)
        .center_y()
        .on_secondary_press(
            move |state: &mut AppState, press: PointerPress, tx: &mut Tx| {
                let id = menu_id.clone();
                state.show_menu(
                    tx,
                    menu.clone(),
                    press,
                    move |state: &mut AppState, picked, _| match picked {
                        Some("unarchive") => state.unarchive_thread(id.clone()),
                        Some("delete") => state.request_delete(id.clone()),
                        _ => {}
                    },
                );
            },
        )
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(title.clone())
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .truncate(),
                )
                .child(
                    text(note)
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .truncate(),
                ),
        )
        .child(action(
            "archive-unarchive",
            &icons::UNARCHIVE,
            t!("Unarchive {title}", title = title.as_str()),
            t!("Unarchive"),
            false,
            id.clone(),
            false,
        ))
        .child(action(
            "archive-delete",
            &icons::TRASH,
            t!("Delete {title}", title = title.as_str()),
            t!("Delete", context = "verb, deletes a thread"),
            true,
            id,
            true,
        ))
}
