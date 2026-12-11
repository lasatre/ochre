//! The pull request actions menu's handoffs to an agent (T3's "Ask a question", "Explain this
//! PR", "Fix findings in a thread" and "Write guide"): each opens a thread that knows the pull
//! request, with the prompt in the composer.

use ochre_engine::github_page::Detail;
use ochre_engine::pr_page_ops::CheckoutMode;
use ochre_i18n::t;
use rune_kit::{Menu, MenuItem};

use crate::app::AppState;
use crate::icons;
use crate::pr_detail::DetailView;
use crate::pr_page::Dropdown;

/// The menu's handoff entries, with a separator after them.
pub(crate) fn add_items(
    mut menu: Menu,
    view: &DetailView,
    detail: &Detail,
    repository: &str,
    key: &str,
    guides: bool,
    can_check_out: bool,
) -> Menu {
    let close = |state: &mut AppState| state.pr.menu = Dropdown::None;
    let k = key.to_owned();
    menu = menu.item(
        MenuItem::new(t!("Ask a question"))
            .key("pr-act-ask")
            .icon(&icons::MESSAGE_CIRCLE)
            .description(t!(
                "Opens a thread that knows which {term, select, mr {merge request} cr {change request} other {pull request}} you mean.",
                term = ochre_i18n::wording::term().icu()
            ))
            .on_select(move |state: &mut AppState| {
                close(state);
                state.pr_ask(&k);
            }),
    );
    let k = key.to_owned();
    menu = menu.item(
        MenuItem::new(t!(
            "Explain this {term, select, mr {MR} cr {change request} other {PR}}",
            term = ochre_i18n::wording::term().icu()
        ))
        .key("pr-act-explain")
        .icon(&icons::FILE_SEARCH)
        .description(t!("A walk through the diff and what to read closely."))
        .on_select(move |state: &mut AppState| {
            close(state);
            state.pr_explain(&k);
        }),
    );
    if can_check_out {
        let k = key.to_owned();
        menu = menu.item(
            MenuItem::new(if view.pending == Some("conflicts") {
                t!("Preparing...")
            } else {
                t!("Fix findings in a thread")
            })
            .key("pr-act-fix")
            .icon(&icons::HAMMER)
            .on_select(move |state: &mut AppState| {
                close(state);
                state.pr_fix_findings(&k);
            }),
        );
    }
    if guides {
        let k = key.to_owned();
        menu = menu.item(
            MenuItem::new(if view.guide_running() {
                t!("Writing guide...")
            } else if view.guide_written() {
                t!("Rewrite guide")
            } else {
                t!("Write guide")
            })
            .key("pr-act-guide")
            .icon(&icons::FILE_TEXT)
            .on_select(move |state: &mut AppState| {
                close(state);
                state.write_pr_guide(&k);
                if !state.pr.details.get(&k).is_some_and(|v| v.guide_written()) {
                    state.select_pr_tab(&k, crate::pr_detail::DetailTab::Guide);
                }
            }),
        );
    }
    menu = menu.separator();
    // T3's "Allow edits from maintainers": the author of a pull request from a fork.
    let from_fork = detail
        .head_repository
        .as_deref()
        .is_some_and(|h| !h.eq_ignore_ascii_case(repository));
    if detail.state == ochre_engine::github::PrState::Open && detail.permissions.author && from_fork
    {
        let (k, on) = (key.to_owned(), detail.maintainer_can_modify);
        menu = menu
            .item(
                MenuItem::new(t!("Allow edits from maintainers"))
                    .key("pr-act-maintainer-edits")
                    .checked(on)
                    .description(t!(
                        "Maintainers can push to this branch. If your fork has workflows, this can also give access to its secrets."
                    ))
                    .on_select(move |state: &mut AppState| {
                        state.pr.menu = Dropdown::None;
                        state.set_maintainer_edits(&k, !on);
                    }),
            )
            .separator();
    }
    menu
}

impl AppState {
    pub(crate) fn pr_ask(&mut self, key: &str) {
        if let Some(pr) = self.handoff_pr(key) {
            self.pr_handoff(key, ochre_engine::pr_handoff::ask(&pr));
        }
    }

    pub(crate) fn pr_explain(&mut self, key: &str) {
        if let Some(pr) = self.handoff_pr(key) {
            self.pr_handoff(key, ochre_engine::pr_handoff::explain(&pr));
        }
    }

    /// "Add to chat" on a remark or a thread: a new thread in the pull request's project with the
    /// pull request and the remark in the composer. A remark on a line travels as its whole
    /// thread, as T3 does.
    pub(crate) fn pr_add_to_chat(&mut self, key: &str, id: &str) {
        use ochre_engine::pr_handoff::{Finding, add_comment};
        let Some(pr) = self.handoff_pr(key) else {
            return;
        };
        let Some(activity) = self
            .pr
            .details
            .get(key)
            .and_then(|v| v.activity.data.as_deref())
        else {
            return;
        };
        let rest = id.strip_prefix("review-comment:");
        let thread = activity.threads.iter().find(|t| {
            t.id == id
                || rest.is_some_and(|n| {
                    t.comments
                        .iter()
                        .any(|c| c.id.is_some_and(|c| c.to_string() == n))
                })
        });
        let prompt = match (thread, activity.comments.iter().find(|c| c.id == id)) {
            (Some(thread), _) => add_comment(&pr, &Finding::Thread(thread)),
            (None, Some(c)) => add_comment(
                &pr,
                &Finding::Remark {
                    author: c.author.as_deref().unwrap_or("ghost"),
                    path: c.path.as_deref(),
                    body: &c.body,
                },
            ),
            (None, None) => None,
        };
        if let Some(prompt) = prompt {
            self.pr_handoff(key, prompt);
        }
    }

    /// "Add to agent" on the selected lines of the diff: the lines and the request in a new thread.
    pub(crate) fn pr_add_selection(
        &mut self,
        key: &str,
        path: &str,
        lines: &str,
        code: &str,
        request: &str,
    ) {
        if let Some(pr) = self.handoff_pr(key) {
            let prompt = ochre_engine::pr_handoff::add_selection(&pr, path, lines, code, request);
            self.pr_handoff(key, prompt);
        }
    }

    /// "Fix in a thread" on one review thread.
    pub(crate) fn pr_fix_thread(&mut self, key: &str, thread_id: &str) {
        let Some(pr) = self.handoff_pr(key) else {
            return;
        };
        let Some(prompt) = self
            .pr
            .details
            .get(key)
            .and_then(|v| v.activity.data.as_deref())
            .and_then(|a| a.threads.iter().find(|t| t.id == thread_id))
            .map(|t| {
                ochre_engine::pr_handoff::fix_finding(
                    &pr,
                    &ochre_engine::pr_handoff::Finding::Thread(t),
                    false,
                )
            })
        else {
            return;
        };
        self.pr_checkout(key, CheckoutMode::Worktree, Some(prompt));
    }

    /// "Fix findings in a thread": the branch in a worktree, with every open finding in the
    /// composer.
    pub(crate) fn pr_fix_findings(&mut self, key: &str) {
        let Some(pr) = self.handoff_pr(key) else {
            return;
        };
        let Some(view) = self.pr.details.get(key) else {
            return;
        };
        let detail: Option<&Detail> = view.detail.data.as_deref();
        let activity = view.activity.data.as_deref();
        let threads: Vec<&ochre_engine::github_pr::ReviewThread> = activity
            .map(|a| a.threads.iter().collect())
            .unwrap_or_default();
        let remarks: Vec<String> = activity
            .map(|a| {
                a.comments
                    .iter()
                    .filter(|c| c.review_state.is_some())
                    .filter_map(|c| {
                        let body = ochre_engine::pr_handoff::readable_body(&c.body)?;
                        Some(format!(
                            "{}{}: {body}",
                            c.author.as_deref().unwrap_or("ghost"),
                            c.path
                                .as_deref()
                                .map_or_else(String::new, |p| format!(" on `{p}`"))
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let checks: Vec<String> = detail
            .map(|d| {
                d.checks
                    .iter()
                    .filter(|c| {
                        matches!(
                            c.status,
                            ochre_engine::github::CheckStatus::Failure
                                | ochre_engine::github::CheckStatus::Cancelled
                        )
                    })
                    .map(|c| c.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        let truncated = activity.is_some_and(|a| a.threads_truncated);
        let prompt = ochre_engine::pr_handoff::fix_findings(
            &pr, &threads, &remarks, &checks, truncated, false,
        );
        self.pr_checkout(key, CheckoutMode::Worktree, Some(prompt));
    }
}
