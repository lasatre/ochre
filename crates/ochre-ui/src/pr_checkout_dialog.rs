//! T3's "Checkout pull request" (`PullRequestThreadDialog.tsx`): typing a pull request reference
//! (`#123`, a number, a URL or a checkout command) in the branch picker offers it; the dialog
//! then prepares the pull request's branch in the project's checkout (Local) or a new worktree
//! and starts a draft thread there.

use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use ochre_core::ProjectId;
use ochre_i18n::t;
use ochre_wire::pr_page_ops::{Checkout, CheckoutMode, PageRef};
use rune::{TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::{AppState, Incoming};

pub(crate) struct PrCheckout {
    pub(crate) input: TextEdit,
    pub(crate) pending: Option<CheckoutMode>,
    pub(crate) error: Option<String>,
}

/// A pull request named by number, and by host and repository when a URL gave them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Reference {
    pub(crate) number: u64,
    pub(crate) repository: Option<(String, String)>,
}

/// T3's `parsePullRequestReference`: `123`, `#123`, a pull request URL, or a checkout command
/// (`gh pr checkout 123`, `gh pr checkout <url>`).
pub(crate) fn parse_reference(input: &str) -> Option<Reference> {
    let input = input.trim();
    let mut token = input.split_whitespace().next_back()?;
    if token != input && input.contains("checkout") {
        // The quotes a shell would take away.
        token = ['"', '\'']
            .iter()
            .find_map(|q| token.strip_prefix(*q)?.strip_suffix(*q))
            .filter(|inner| !inner.is_empty())
            .unwrap_or(token);
    }
    if let Some(target) = ochre_wire::pr_watch::parse_pull_request_url(token) {
        return Some(Reference {
            number: target.number,
            repository: Some((target.host, target.repository)),
        });
    }
    if token != input && !input.contains("checkout") {
        return None;
    }
    let number: u64 = token.strip_prefix('#').unwrap_or(token).parse().ok()?;
    (number > 0).then_some(Reference {
        number,
        repository: None,
    })
}

impl AppState {
    pub(crate) fn open_pr_checkout(&mut self, reference: &str) {
        let mut input = TextEdit::default();
        input.replace_text(reference);
        input.focused = true;
        self.pr_checkout = Some(Box::new(PrCheckout {
            input,
            pending: None,
            error: None,
        }));
    }

    fn checkout_project(&self) -> Option<ProjectId> {
        self.thread
            .as_ref()
            .map(|t| t.summary.thread.project_id.clone())
            .or_else(|| self.draft_project.clone())
    }

    pub(crate) fn confirm_pr_checkout(&mut self, mode: CheckoutMode) {
        let Some(dialog) = &mut self.pr_checkout else {
            return;
        };
        if dialog.pending.is_some() {
            return;
        }
        let Some(reference) = parse_reference(&dialog.input.text) else {
            dialog.error = Some(t!(
                "Use a {term, select, mr {merge request} cr {change request} other {pull request}} URL, checkout command, 123, or #123.",
                term = "other"
            ));
            return;
        };
        let Some(project) = self.checkout_project() else {
            return;
        };
        if let Some(dialog) = &mut self.pr_checkout {
            dialog.pending = Some(mode);
            dialog.error = None;
        }
        let api = self.pr_api();
        let named = reference.repository;
        let number = reference.number;
        self.spawn_message(async move {
            // A bare number is the project's own remote, which the host knows.
            let found = match named {
                Some(found) => Some(found),
                None => api
                    .projects()
                    .await
                    .into_iter()
                    .find(|p| p.project_id == project)
                    .map(|p| (p.host, p.repository)),
            };
            let result = match found {
                Some((host, repository)) => {
                    let target = PageRef {
                        project_id: project.clone(),
                        host,
                        repository,
                        number,
                    };
                    api.checkout(&target, mode).await
                }
                None => Err(t!(
                    "This project has no remote to fetch the pull request from."
                )),
            };
            Incoming::PrThreadCheckout {
                mode,
                project,
                result,
            }
        });
    }

    pub(crate) fn pr_thread_checkout_done(
        &mut self,
        mode: CheckoutMode,
        project: ProjectId,
        result: Result<Checkout, String>,
    ) {
        if self.pr_checkout.is_none() {
            return;
        }
        match result {
            Err(error) => {
                if let Some(dialog) = &mut self.pr_checkout {
                    dialog.pending = None;
                    dialog.error = Some(error);
                }
            }
            Ok(done) => {
                self.pr_checkout = None;
                self.new_thread(project);
                if let (CheckoutMode::Worktree, Some(path)) = (mode, done.worktree) {
                    self.draft_worktree_path = Some(path);
                }
                self.toast(
                    t!("Checkout ready"),
                    Some(done.branch),
                    false,
                    ochre_wire::source_control::Cta::None,
                );
            }
        }
    }
}

/// T3 capitalizes the field label with CSS.
fn capitalized(label: String) -> String {
    let mut chars = label.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

pub(crate) fn dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<rune::El>) {
    let Some(d) = &state.pr_checkout else {
        return;
    };
    let busy = d.pending.is_some();
    let close = |state: &mut AppState| state.pr_checkout = None;
    let title = t!(
        "Checkout {term, select, mr {merge request} cr {change request} other {pull request}}",
        term = "other"
    );
    let field = col()
        .w_full()
        .px(16.0)
        .gap(6.0)
        .child(
            text(capitalized(t!(
                "{term, select, mr {merge request} cr {change request} other {pull request}}",
                term = "other",
                context = "field label, capitalized by CSS"
            )))
            .font(kit.ty.small_medium)
            .color(kit.c.text_base),
        )
        .child(
            TextInput::new(&d.input)
                .label(title.clone())
                .placeholder(t!(
                    "{term, select, mr {MR} cr {change request} other {PR}} URL, checkout command, or #42",
                    term = "other"
                ))
                .width(None)
                .on_edit(|state: &mut AppState| {
                    &mut state.pr_checkout.as_mut().expect("checkout dialog").input
                })
                .on_submit(|state: &mut AppState, _tx: &mut Tx| {
                    state.confirm_pr_checkout(CheckoutMode::Worktree)
                })
                .build(kit)
                .key("pr-checkout-input"),
        )
        .children(busy.then(|| {
            text(t!(
                "Resolving {term, select, mr {merge request} cr {change request} other {pull request}}...",
                term = "other"
            ))
            .font(kit.ty.small)
            .color(kit.c.text_muted)
        }))
        .children(d.error.clone().map(|e| {
            text(e)
                .key("pr-checkout-error")
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap()
        }));
    let footer = row()
        .w_full()
        .px(16.0)
        .pb(14.0)
        .gap(8.0)
        .child(rune::el().grow(1.0))
        .child(
            Button::new(t!("Cancel"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .on_press(close)
                .build(kit),
        )
        .child(
            Button::new(match d.pending {
                Some(CheckoutMode::Local) => t!("Preparing local..."),
                _ => t!("Local", context = "checkout in the main repo"),
            })
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .disabled(busy)
            .on_press(|state: &mut AppState| state.confirm_pr_checkout(CheckoutMode::Local))
            .build(kit)
            .key("pr-checkout-local"),
        )
        .child(
            Button::new(match d.pending {
                Some(CheckoutMode::Worktree) => t!("Preparing worktree..."),
                _ => t!("Worktree", context = "checkout in a new git worktree"),
            })
            .control_size(ControlSize::Small)
            .disabled(busy)
            .on_press(|state: &mut AppState| state.confirm_pr_checkout(CheckoutMode::Worktree))
            .build(kit)
            .key("pr-checkout-worktree"),
        );
    Dialog::new("pr-checkout", title)
        .description(t!(
            "Resolve a {provider} {term, select, mr {merge request} cr {change request} other {pull request}}, then create the draft thread in the main repo or in a dedicated worktree.",
            provider = "GitHub",
            term = "other"
        ))
        .width(560.0)
        .fit()
        .open(true)
        .on_close(close)
        .child(field)
        .child(footer)
        .build(kit, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_follow_t3() {
        let number = |n| {
            Some(Reference {
                number: n,
                repository: None,
            })
        };
        assert_eq!(parse_reference("123"), number(123));
        assert_eq!(parse_reference(" #42 "), number(42));
        assert_eq!(parse_reference("gh pr checkout 7"), number(7));
        assert_eq!(
            parse_reference("https://github.com/acme/widgets/pull/9"),
            Some(Reference {
                number: 9,
                repository: Some(("github.com".into(), "acme/widgets".into()))
            })
        );
        // A shell takes the quotes away; so does this (T3 #63017).
        assert_eq!(parse_reference("gh pr checkout \"123\""), number(123));
        assert_eq!(parse_reference("gh pr checkout '#5'"), number(5));
        assert_eq!(
            parse_reference("gh pr checkout \"https://github.com/acme/widgets/pull/9\"")
                .and_then(|r| r.repository),
            Some(("github.com".into(), "acme/widgets".into()))
        );
        assert_eq!(parse_reference("gh pr checkout \"123'"), None);
        assert_eq!(parse_reference("\"123\""), None);
        assert_eq!(parse_reference("main"), None);
        assert_eq!(parse_reference("fix bug 12"), None);
        assert_eq!(parse_reference("0"), None);
    }
}
