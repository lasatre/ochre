//! A stacked pull request's stack control (T3's `PullRequestStackMenu.tsx`): the layer picker,
//! "Merge stack", "Auto-merge stack", "Cancel stack auto-merge" and "Rebase stack", each
//! confirmed in a dialog that lists the layers it touches.

use crate::dialog::Dialog;
use ochre_i18n::{jsx, t};
use ochre_wire::github::PrState;
use ochre_wire::github_page::Detail;
use ochre_wire::github_pr::StackLayer;
use ochre_wire::pr_page_ops::{PageAction, PageRef};
use rune::{El, ScrollSpec, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Menu, MenuItem, ScrollBar as _};

use crate::app::AppState;
use crate::icons;
use crate::pr_detail::{DetailView, PrRun, Tone, allowed_methods, xs_button};
use crate::pr_page::Dropdown;
use crate::view::glyph;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StackAct {
    Merge,
    AutoMerge,
    Rebase,
}

struct Plan<'a> {
    layers: &'a [StackLayer],
    stack_number: u64,
    base: &'a str,
    position: usize,
    /// The layers a merge takes: the open ones up to this layer.
    merge: Vec<&'a StackLayer>,
    /// Every open layer, for a rebase.
    unmerged: Vec<&'a StackLayer>,
    merge_disabled: bool,
    rebase_disabled: bool,
}

fn plan(detail: &Detail) -> Option<Plan<'_>> {
    let stack = detail.stack.as_ref()?;
    let position = stack
        .layers
        .iter()
        .position(|l| l.number == detail.number)?
        + 1;
    let merge: Vec<&StackLayer> = stack.layers[..position]
        .iter()
        .filter(|l| l.state != PrState::Merged)
        .collect();
    let unmerged: Vec<&StackLayer> = stack
        .layers
        .iter()
        .filter(|l| l.state != PrState::Merged)
        .collect();
    let selected = &stack.layers[position - 1];
    let merge_disabled = selected.state != PrState::Open
        || merge.is_empty()
        || merge
            .iter()
            .any(|l| l.head_sha.is_none() || l.state != PrState::Open || l.is_draft);
    let rebase_disabled = unmerged.is_empty()
        || unmerged
            .iter()
            .any(|l| l.head_sha.is_none() || l.state != PrState::Open);
    Some(Plan {
        layers: &stack.layers,
        stack_number: stack.number,
        base: &stack.base,
        position,
        merge,
        unmerged,
        merge_disabled,
        rebase_disabled,
    })
}

fn heads(layers: &[&StackLayer]) -> Vec<(u64, String)> {
    layers
        .iter()
        .filter_map(|l| l.head_sha.clone().map(|h| (l.number, h)))
        .collect()
}

fn layer_text(layer: &StackLayer, compact: bool, kit: &Kit) -> El {
    let state = match layer.state {
        PrState::Merged => t!("Merged", context = "pull request state"),
        PrState::Closed => t!("Closed", context = "pull request state"),
        PrState::Open if layer.is_draft => t!("Draft", context = "pull request state"),
        PrState::Open => t!("Open", context = "pull request state"),
    };
    let sub = if compact {
        format!("#{} · {state}", layer.number)
    } else {
        format!("#{} · {} · {state}", layer.number, layer.head_branch)
    };
    col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(
            text(layer.head_branch.clone())
                .font(kit.ty.small)
                .color(kit.c.text_base)
                .truncate(),
        )
        .child(
            text(sub)
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .truncate(),
        )
}

/// The menu and, when this layer can merge, the "Merge stack" button.
pub(crate) fn control(
    state: &AppState,
    view: &DetailView,
    detail: &Detail,
    key: &str,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> Vec<El> {
    let Some(p) = plan(detail) else {
        return vec![];
    };
    if p.layers.len() < 2 {
        return vec![];
    }
    let write = detail.permissions.write;
    let can_merge = write && !allowed_methods(detail).is_empty();
    let can_auto = write && detail.merge_methods.auto_merge;
    let armed = detail.auto_merge_enabled;
    let selected_open = p.layers[p.position - 1].state == PrState::Open;
    let busy = view.pending.is_some();
    let mut menu = Menu::new("pr-stack")
        .label(t!(
            "Stack {number}, layer {position} of {size}",
            number = p.stack_number,
            position = p.position,
            size = p.layers.len()
        ))
        .trigger(
            xs_button(
                "pr-stack-trigger".into(),
                Some(&icons::GIT_FORK),
                format!("{}/{}", p.position, p.layers.len()),
                Tone::Outline,
                kit,
            )
            .on_press(|state: &mut AppState| {
                state.pr.menu = if state.pr.menu == Dropdown::Stack {
                    Dropdown::None
                } else {
                    Dropdown::Stack
                }
            }),
        )
        .open(state.pr.menu == Dropdown::Stack)
        .on_close(|state: &mut AppState| state.pr.menu = Dropdown::None)
        .min_width(280.0)
        .group_label(t!("Stack #{number}", number = p.stack_number));
    let me = state
        .pr_target_pub(key)
        .map(|t| t.project_id)
        .unwrap_or_default();
    for layer in p.layers.iter().rev() {
        let (k, host, repo, number) = (
            key.to_owned(),
            state.pr_target_pub(key).map(|t| t.host).unwrap_or_default(),
            state
                .pr_target_pub(key)
                .map(|t| t.repository)
                .unwrap_or_default(),
            layer.number,
        );
        let project = me.clone();
        let _ = k;
        menu = menu.item(
            MenuItem::new(layer.head_branch.clone())
                .key(format!("pr-stack-layer-{}", layer.number))
                .description(format!("#{} · {}", layer.number, layer.head_branch))
                .checked(layer.number == detail.number)
                .on_select(move |state: &mut AppState| {
                    state.pr.menu = Dropdown::None;
                    state.open_pr(
                        PageRef {
                            project_id: project.clone(),
                            host: host.clone(),
                            repository: repo.clone(),
                            number,
                        },
                        crate::pr_detail::DetailTab::Summary,
                    );
                }),
        );
    }
    menu = menu.item(
        MenuItem::new(format!("↳ {}", p.base))
            .key("pr-stack-base")
            .disabled(true),
    );
    if can_merge || can_auto || can_cancel(detail, write) {
        menu = menu.separator();
        if can_merge && !armed {
            let n = p.merge.len();
            menu = menu.item(
                MenuItem::new(t!("Merge stack ({count})", count = n))
                    .key("pr-stack-merge")
                    .icon(&icons::GIT_MERGE)
                    .disabled(p.merge_disabled || busy)
                    .on_select(|state: &mut AppState| {
                        state.pr.menu = Dropdown::None;
                        state.pr_stack_ask(StackAct::Merge);
                    }),
            );
        }
        if can_auto && !armed {
            let n = p.merge.len();
            menu = menu.item(
                MenuItem::new(t!("Auto-merge stack ({count})", count = n))
                    .key("pr-stack-auto")
                    .icon(&icons::CLOCK)
                    .disabled(p.merge_disabled || busy)
                    .on_select(|state: &mut AppState| {
                        state.pr.menu = Dropdown::None;
                        state.pr_stack_ask(StackAct::AutoMerge);
                    }),
            );
        }
        if armed && can_cancel(detail, write) {
            let k = key.to_owned();
            menu = menu.item(
                MenuItem::new(t!("Cancel stack auto-merge"))
                    .key("pr-stack-cancel-auto")
                    .icon(&icons::CLOSE)
                    .disabled(busy)
                    .on_select(move |state: &mut AppState| {
                        state.pr.menu = Dropdown::None;
                        state.pr_act(
                            &k,
                            "disable-auto-merge",
                            PrRun::Page(PageAction::DisableAutoMerge),
                        );
                    }),
            );
        }
        if write {
            menu = menu.item(
                MenuItem::new(t!("Rebase stack"))
                    .key("pr-stack-rebase")
                    .icon(&icons::REFRESH)
                    .disabled(p.rebase_disabled || busy)
                    .on_select(|state: &mut AppState| {
                        state.pr.menu = Dropdown::None;
                        state.pr_stack_ask(StackAct::Rebase);
                    }),
            );
        }
    }
    let mut out = vec![menu.build(kit, overlays)];
    // The primary button, as T3 shows it beside the menu.
    if can_merge && !armed && selected_open && !p.merge_disabled {
        out.push(
            xs_button(
                "pr-stack-merge-button".into(),
                Some(&icons::GIT_MERGE),
                t!("Merge stack"),
                Tone::Primary,
                kit,
            )
            .on_press(|state: &mut AppState| state.pr_stack_ask(StackAct::Merge)),
        );
    }
    out
}

fn can_cancel(detail: &Detail, write: bool) -> bool {
    write && detail.auto_merge_enabled
}

impl AppState {
    /// Opens the confirmation for a stack action on the pull request in front.
    fn pr_stack_ask(&mut self, act: StackAct) {
        let Some(key) = self
            .pr
            .active
            .and_then(|i| self.pr.tabs.get(i))
            .map(PageRef::key)
        else {
            return;
        };
        self.pr_stack_ask_key(&key, act);
    }

    pub(crate) fn pr_stack_ask_key(&mut self, key: &str, act: StackAct) {
        if let Some(view) = self.pr_view_mut(key) {
            view.stack_confirm = Some(act);
        }
    }

    fn pr_stack_run(&mut self, key: &str) {
        let Some(view) = self.pr.details.get(key) else {
            return;
        };
        let (Some(act), Some(detail)) = (view.stack_confirm, view.detail.data.as_deref()) else {
            return;
        };
        let Some(p) = plan(detail) else {
            return;
        };
        let methods = allowed_methods(detail);
        let method = view
            .merge_method
            .clone()
            .or_else(|| self.default_merge_method(key))
            .filter(|m| methods.contains(&m.as_str()))
            .or_else(|| methods.first().map(|m| (*m).to_owned()))
            .unwrap_or_else(|| "merge".to_owned());
        let selected = &p.layers[p.position - 1];
        let (name, run) = match act {
            StackAct::Merge | StackAct::AutoMerge => (
                if act == StackAct::Merge {
                    "stack-merge"
                } else {
                    "stack-auto-merge"
                },
                PrRun::Merge {
                    head: selected.head_sha.clone().unwrap_or_default(),
                    method,
                    auto: act == StackAct::AutoMerge,
                    stack: true,
                },
            ),
            StackAct::Rebase => (
                "stack-rebase",
                PrRun::RebaseStack {
                    number: p.layers.last().map_or(detail.number, |l| l.number),
                    stack_number: p.stack_number,
                    pinned: heads(&p.unmerged),
                },
            ),
        };
        if let Some(view) = self.pr_view_mut(key) {
            view.stack_confirm = None;
        }
        self.pr_act(key, name, run);
    }
}

/// The confirmation dialog.
pub(crate) fn dialog(
    state: &AppState,
    view: &DetailView,
    detail: &Detail,
    key: &str,
    kit: &Kit,
    overlays: &mut Vec<El>,
) {
    let (Some(act), Some(p)) = (view.stack_confirm, plan(detail)) else {
        return;
    };
    let _ = state;
    let layers: &[&StackLayer] = if act == StackAct::Rebase {
        &p.unmerged
    } else {
        &p.merge
    };
    let count = layers.len();
    let methods = allowed_methods(detail);
    let method = view
        .merge_method
        .clone()
        .or_else(|| state.default_merge_method(key))
        .filter(|m| methods.contains(&m.as_str()))
        .or_else(|| methods.first().map(|m| (*m).to_owned()))
        .unwrap_or_else(|| "merge".to_owned());
    let (title, description, confirm) = match act {
        StackAct::Merge => (
            t!(
                "{count, plural, one {Merge {count} {term, select, mr {merge request} cr {change request} other {pull request}}?} other {Merge {count} {term, select, mr {merge requests} cr {change requests} other {pull requests}}?}}",
                count = count,
                term = ochre_i18n::wording::term().icu()
            ),
            t!(
                "Merge #{number} and its unmerged layers below into {base} using {method}. {host} checks their rules before merging or queueing them and rebases the remaining stack after merging.",
                number = detail.number,
                base = p.base.to_owned(),
                method = method.clone(),
                host = "GitHub"
            ),
            t!("Merge stack"),
        ),
        StackAct::AutoMerge => (
            t!(
                "{count, plural, one {Auto-merge {count} {term, select, mr {merge request} cr {change request} other {pull request}}?} other {Auto-merge {count} {term, select, mr {merge requests} cr {change requests} other {pull requests}}?}}",
                count = count,
                term = ochre_i18n::wording::term().icu()
            ),
            t!(
                "Merge #{number} and its unmerged layers below into {base} using {method} once every one of them meets the requirements on {host}. This may happen immediately.",
                number = detail.number,
                base = p.base.to_owned(),
                method = method.clone(),
                host = "GitHub"
            ),
            t!("Enable auto-merge"),
        ),
        StackAct::Rebase => (
            t!(
                "{count, plural, one {Rebase {count} {term, select, mr {merge request} cr {change request} other {pull request}}?} other {Rebase {count} {term, select, mr {merge requests} cr {change requests} other {pull requests}}?}}",
                count = count,
                term = ochre_i18n::wording::term().icu()
            ),
            t!(
                "Rebase the remote branches from bottom to top onto {base}. This rewrites branch history and may restart checks. If a layer fails, earlier updates remain.",
                base = p.base.to_owned()
            ),
            t!("Rebase stack"),
        ),
    };
    let mut list = col()
        .w_full()
        .px(16.0)
        .pb(4.0)
        .gap(4.0)
        .max_h(190.0)
        .scroll(ScrollSpec::default());
    for layer in layers {
        list = list.child(
            row()
                .w_full()
                .px(12.0)
                .py(8.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.md)
                .fill(kit.c.layer_01)
                .child(glyph(&icons::GIT_PR, 14.0, kit.c.icon_muted))
                .child(layer_text(layer, true, kit)),
        );
    }
    let (k_close, k_run) = (key.to_owned(), key.to_owned());
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(move |state: &mut AppState| {
                    if let Some(v) = state.pr_view_mut(&k_close) {
                        v.stack_confirm = None;
                    }
                })
                .build(kit)
                .key("pr-stack-cancel"),
        )
        .child(
            Button::new(confirm)
                .control_size(ControlSize::Regular)
                .on_press(move |state: &mut AppState| state.pr_stack_run(&k_run))
                .build(kit)
                .key("pr-stack-confirm"),
        );
    let k_dismiss = key.to_owned();
    Dialog::new("pr-stack-dialog", title)
        .description(description)
        .width(440.0)
        .fit()
        .open(true)
        .on_close(move |state: &mut AppState| {
            if let Some(v) = state.pr_view_mut(&k_dismiss) {
                v.stack_confirm = None;
            }
        })
        .child(list.scroll_bar(kit))
        .child(actions)
        .build(kit, overlays);
}
