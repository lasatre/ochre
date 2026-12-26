//! Pull request watches in the UI (T3's `ThreadPullRequestsPanel`, the PR row's watch control and
//! the monitor work row a wake shows as).

use ochre_core::{Notification, PullRequestLink};
use ochre_i18n::{Msg, jsx, msg, t};
use ochre_wire::pr_page::{LinkedSort, sort_linked};
use ochre_wire::pr_watch::{Target, parse_pull_request_url};
use rune::{El, Tx, col, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::view::glyph;

fn watching_hint() -> String {
    jsx!(
        "Watching: the agent wakes when checks finish, someone comments, or the branch conflicts. Click to stop."
    )
}

fn target_of(link: &PullRequestLink) -> Target {
    Target {
        host: link.host.clone(),
        repository: link.repository.clone(),
        number: link.number,
        url: link.url.clone(),
    }
}

fn links(state: &AppState) -> &[PullRequestLink] {
    state
        .thread
        .as_ref()
        .map_or(&[], |t| t.summary.thread.pull_requests.as_slice())
}

/// The linked pull request a URL names, if the thread links it.
pub(crate) fn link_for<'a>(state: &'a AppState, url: &str) -> Option<&'a PullRequestLink> {
    let t = parse_pull_request_url(url)?;
    links(state).iter().find(|l| {
        l.host.eq_ignore_ascii_case(&t.host)
            && l.repository.eq_ignore_ascii_case(&t.repository)
            && l.number == t.number
    })
}

/// The eye on a watched pull request's row: click to stop watching.
pub(crate) fn watch_eye(key: String, link: &PullRequestLink, kit: &Kit) -> El {
    let target = target_of(link);
    row()
        .key(key)
        .role("button")
        .label(format!(
            "{}. {}",
            t!("Stop watching #{number}", number = link.number),
            watching_hint()
        ))
        .focusable(true)
        .padding(4.0)
        .radius(kit.radius.sm)
        .hover(kit.c.hover)
        .on_press(move |state: &mut AppState| state.set_pr_watching(target.clone(), false))
        .child(glyph(&icons::EYE, 14.0, kit.c.icon_muted))
}

fn state_glyph(link: &PullRequestLink) -> El {
    match link.state.as_deref() {
        Some("merged") => glyph(&icons::GIT_MERGE, 16.0, crate::theme::color("#c4b5fd")),
        Some("closed") => glyph(&icons::GIT_PR_CLOSED, 16.0, crate::theme::color("#fca5a5")),
        _ => glyph(&icons::GIT_PR, 16.0, crate::theme::color("#6ee7b7")),
    }
}

/// The thread's linked pull requests other than the branch's own (shown in the row above).
pub(crate) fn linked_rows(state: &AppState, kit: &Kit, branch_pr: Option<&str>) -> Option<El> {
    linked_rows_in("", state, kit, branch_pr)
}

/// The rows under a key prefix, for a surface that shows them beside the details card's.
pub(crate) fn linked_rows_in(
    scope: &str,
    state: &AppState,
    kit: &Kit,
    branch_pr: Option<&str>,
) -> Option<El> {
    let branch = branch_pr
        .and_then(|u| link_for(state, u))
        .map(|l| l.url.clone());
    let mut list: Vec<&PullRequestLink> = links(state)
        .iter()
        .filter(|l| Some(&l.url) != branch.as_ref())
        .collect();
    // Only the panel has the Sort control.
    if !scope.is_empty() {
        list = sort_linked(list, linked_sort(state), |l| {
            state.pr.linked.iter().find(|e| {
                e.number == l.number
                    && e.host.eq_ignore_ascii_case(&l.host)
                    && e.repository.eq_ignore_ascii_case(&l.repository)
            })
        });
    }
    if list.is_empty() {
        return None;
    }
    let hover = kit.c.text_base.alpha(0.08);
    let mut rows = col().key(format!("{scope}linked-prs")).w_full();
    for link in list {
        let open = link.state.as_deref().is_none_or(|s| s == "open");
        let watching = link.watch.is_some();
        let url = link.url.clone();
        let target = target_of(link);
        let menu_key = format!("{scope}linked-pr-menu-{}-{}", link.repository, link.number);
        let menu_anchor = menu_key.clone();
        let title = link
            .title
            .clone()
            .unwrap_or_else(|| link.repository.clone());
        rows = rows.child(
            row()
                .key(format!(
                    "{scope}linked-pr-{}-{}",
                    link.repository, link.number
                ))
                .w_full()
                .h(32.0)
                .px(10.0)
                .gap(10.0)
                .center_y()
                .radius(8.0)
                .role("link")
                .label(t!(
                    "Pull request #{number}: {title}",
                    number = link.number,
                    title = title.as_str()
                ))
                .focusable(true)
                .hover(hover)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.open_link(&url, false, tx);
                })
                .child(state_glyph(link))
                .child(
                    text(format!("#{}: {title}", link.number))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base.alpha(0.8))
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .children((watching && open).then(|| {
                    watch_eye(
                        format!("{scope}linked-pr-eye-{}-{}", link.repository, link.number),
                        link,
                        kit,
                    )
                }))
                .child(
                    row()
                        .key(menu_key)
                        .role("button")
                        .label(t!("Actions for #{number}", number = link.number))
                        .focusable(true)
                        .padding(4.0)
                        .radius(kit.radius.sm)
                        .hover(kit.c.hover)
                        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                            let mut menu = rune::PopupMenu::new()
                                .item(rune::PopupItem::new("copy", jsx!("Copy link")))
                                .item(rune::PopupItem::new(
                                    "open",
                                    t!("Open", context = "verb, opens the background thread"),
                                ));
                            if open {
                                menu = menu.item(if watching {
                                    rune::PopupItem::new("unwatch", t!("Stop watching"))
                                } else {
                                    rune::PopupItem::new("watch", t!("Watch for changes"))
                                });
                            }
                            menu =
                                menu.item(rune::PopupItem::new("unlink", t!("Unlink from thread")));
                            let target = target.clone();
                            state.show_menu(
                                tx,
                                menu,
                                menu_anchor.clone(),
                                move |state: &mut AppState, picked, tx: &mut Tx| {
                                    state.linked_pr_pick(&target, picked, tx);
                                },
                            );
                        })
                        .child(glyph(&icons::ELLIPSIS, 14.0, kit.c.icon_muted)),
                ),
        );
    }
    Some(rows)
}

const LINKED_SORTS: [(LinkedSort, Msg); 4] = [
    (LinkedSort::Ready, msg!("Merge readiness")),
    (LinkedSort::Blocked, msg!("Blocked on me")),
    (LinkedSort::Updated, msg!("Recently updated")),
    (
        LinkedSort::Number,
        msg!("Number", context = "sort order, by pull request number"),
    ),
];

fn linked_sort(state: &AppState) -> LinkedSort {
    state
        .settings
        .pull_requests
        .linked_sort
        .unwrap_or(LinkedSort::Updated)
}

/// The panel's Sort control, once there is an order to choose.
pub(crate) fn linked_sort_menu(state: &AppState, kit: &Kit) -> Option<El> {
    if links(state).len() < 2 {
        return None;
    }
    let current = linked_sort(state);
    Some(
        crate::pr_detail::xs_button(
            "linked-pr-sort".into(),
            Some(&icons::ARROW_RIGHT_LEFT),
            t!("Sort", context = "verb, sort a list"),
            crate::pr_detail::Tone::Outline,
            kit,
        )
        .label(t!("Sort pull requests"))
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            let mut menu = rune::PopupMenu::new();
            for (sort, label) in LINKED_SORTS {
                menu = menu
                    .item(rune::PopupItem::new(sort.key(), label.text()).checked(sort == current));
            }
            state.show_menu(
                tx,
                menu,
                "linked-pr-sort".to_owned(),
                |state: &mut AppState, picked: Option<&str>, _: &mut Tx| {
                    if let Some(sort) = picked.and_then(LinkedSort::from_key) {
                        state.settings.pull_requests.linked_sort = Some(sort);
                        state.save_pr_prefs();
                        state.load_linked_ranks();
                    }
                },
            );
        }),
    )
}

impl AppState {
    /// The readiness sorts need more than a link keeps: each linked repository's open pull
    /// requests, as the pull request page lists them.
    pub(crate) fn load_linked_ranks(&mut self) {
        if !matches!(linked_sort(self), LinkedSort::Ready | LinkedSort::Blocked) {
            return;
        }
        let repositories: std::collections::BTreeSet<(String, String)> = links(self)
            .iter()
            .filter(|l| l.state.as_deref().is_none_or(|s| s == "open"))
            .map(|l| (l.host.to_lowercase(), l.repository.to_lowercase()))
            .collect();
        if repositories.is_empty() {
            return;
        }
        let api = self.pr_api();
        self.ask_with_tx(
            async move {
                let mut rows = vec![];
                for project in api.projects().await {
                    let p = project.as_repository();
                    if !repositories.contains(&(p.host.to_lowercase(), p.repository.to_lowercase()))
                    {
                        continue;
                    }
                    let input = ochre_wire::pr_page_ops::PageListInput {
                        project_id: Some(p.project_id),
                        limit: Some(100),
                        ..Default::default()
                    };
                    if let Ok(list) = api.list(input).await {
                        rows.extend(list.entries);
                    }
                }
                rows
            },
            |state, _, rows| state.pr.linked = rows,
        );
    }
}

/// A wake from a pull request watch: T3's monitor work row, its message folded under it.
pub(crate) fn notification_row(
    item_id: &str,
    message: &str,
    n: &Notification,
    state: &AppState,
    kit: &Kit,
) -> El {
    let key = format!("notification-{item_id}");
    let open = state.expanded.contains(&key);
    let toggle = key.clone();
    let (icon, color) = if n.outcome == "failed" {
        (&icons::ALERT, kit.c.danger.fg)
    } else {
        (&icons::EYE, kit.c.icon_muted)
    };
    col()
        .key(item_id.to_owned())
        .w_full()
        .gap(6.0)
        .child(
            row()
                .key(format!("notification-toggle-{item_id}"))
                .role("button")
                .label(n.summary.clone())
                .focusable(true)
                .gap(6.0)
                .center_y()
                .on_press(move |state: &mut AppState| {
                    if !state.expanded.remove(&toggle) {
                        state.expanded.insert(toggle.clone());
                    }
                })
                .child(glyph(icon, 13.0, color))
                .child(
                    text(n.summary.clone())
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .truncate(),
                )
                .child(glyph(
                    if open {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    12.0,
                    kit.c.icon_faint,
                )),
        )
        .children(open.then(|| {
            col()
                .w_full()
                .padding(10.0)
                .radius(kit.radius.md)
                .fill(kit.c.layer_01.alpha(0.7))
                .child(
                    col()
                        .w_full()
                        .max_h(240.0)
                        .scroll(rune::ScrollSpec::default())
                        .child(
                            text(message.to_owned())
                                .font(kit.ty.small)
                                .color(kit.c.text_base)
                                .wrap(),
                        ),
                )
        }))
}

impl AppState {
    pub(crate) fn set_pr_watching(&mut self, target: Target, watching: bool) {
        let Some(thread) = self.thread.as_ref().map(|t| t.summary.thread.id.clone()) else {
            return;
        };
        let client = self.client.clone();
        self.spawn_message(async move {
            match client
                .call::<ochre_wire::method::PullRequestWatch>(ochre_wire::pr_watch::WatchParams {
                    thread_id: thread,
                    target: target.clone(),
                    watching,
                    until_merged: None,
                })
                .await
            {
                Ok(o) if o.state.is_some() => crate::app::Incoming::Toast {
                    title: t!(
                        "#{number} is already {state}",
                        number = target.number,
                        state = o.state.unwrap_or_default()
                    ),
                    description: Some(t!("There is nothing to watch.")),
                },
                Ok(_) => crate::app::Incoming::Done,
                Err(e) => crate::app::Incoming::Toast {
                    title: t!("Could not update the watch"),
                    description: Some(crate::client_calls::engine_text(&e)),
                },
            }
        });
    }

    pub(crate) fn linked_pr_pick(&mut self, target: &Target, picked: Option<&str>, tx: &mut Tx) {
        match picked {
            Some("copy") => {
                tx.copy(target.url.clone());
                self.toast(
                    t!("PR link copied"),
                    None,
                    false,
                    ochre_wire::source_control::Cta::None,
                );
            }
            Some("open") => {
                self.open_host_url(&target.url, tx);
            }
            Some("watch") => self.set_pr_watching(target.clone(), true),
            Some("unwatch") => self.set_pr_watching(target.clone(), false),
            Some("unlink") => {
                let Some(thread) = self.thread.as_ref().map(|t| t.summary.thread.id.clone()) else {
                    return;
                };
                let (client, target) = (self.client.clone(), target.clone());
                self.spawn_message(async move {
                    match client
                        .call::<ochre_wire::method::PullRequestUnlink>(
                            ochre_wire::pr_watch::LinkParams {
                                thread_id: thread,
                                targets: vec![target],
                            },
                        )
                        .await
                    {
                        Ok(_) => crate::app::Incoming::Done,
                        Err(e) => crate::app::Incoming::Toast {
                            title: t!("Could not unlink the pull request"),
                            description: Some(crate::client_calls::engine_text(&e)),
                        },
                    }
                });
            }
            _ => {}
        }
    }
}

/// T3's background work banner for pull request watches: "Waiting · Watching pull request #12"
/// while a watch holds the thread, "Running" when it only listens, and Stop ends them.
pub(crate) fn watch_banner(state: &AppState, kit: &Kit) -> Option<El> {
    let watched: Vec<&PullRequestLink> =
        links(state).iter().filter(|l| l.watch.is_some()).collect();
    if watched.is_empty() {
        return None;
    }
    let waiting = watched.iter().any(|l| l.watch_holds());
    let labels: Vec<String> = watched
        .iter()
        .map(|l| t!("Watching pull request #{number}", number = l.number))
        .collect();
    let (title, description) = match labels.as_slice() {
        [only] => (
            if waiting {
                t!("Waiting \u{b7} {label}", label = only.as_str())
            } else {
                t!("Running \u{b7} {label}", label = only.as_str())
            },
            None,
        ),
        many => (
            if waiting {
                t!("Waiting on {count} monitors", count = many.len())
            } else {
                t!("Running {count} monitors", count = many.len())
            },
            Some(many.join(", ")),
        ),
    };
    Some(
        row()
            .key("watch-banner")
            .role("status")
            .label(title.clone())
            .w_full()
            .px(12.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .radius(kit.radius.lg)
            .fill(kit.c.layer_01.alpha(0.7))
            .border(1.0, kit.c.border_base)
            .child(glyph(&icons::EYE, 14.0, kit.c.icon_muted))
            .child(
                text(title)
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base)
                    .shrink()
                    .truncate(),
            )
            .child(
                text(description.unwrap_or_default())
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
            )
            .child(
                text(jsx!("Stop", context = "verb, stops background work"))
                    .key("watch-banner-stop")
                    .role("button")
                    .label(t!("Stop watching"))
                    .focusable(true)
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base)
                    .on_press(|state: &mut AppState| state.stop_pr_watches()),
            ),
    )
}

impl AppState {
    pub(crate) fn stop_pr_watches(&mut self) {
        let Some(thread) = self.thread.as_ref().map(|t| t.summary.thread.id.clone()) else {
            return;
        };
        let client = self.client.clone();
        self.spawn_message(async move {
            match client
                .call::<ochre_wire::method::PullRequestWatchesEnd>(ochre_wire::ThreadParams {
                    thread_id: thread,
                })
                .await
            {
                Ok(_) => crate::app::Incoming::Done,
                Err(e) => crate::app::Incoming::Toast {
                    title: t!("Could not stop watching"),
                    description: Some(crate::client_calls::engine_text(&e)),
                },
            }
        });
    }
}
