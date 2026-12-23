//! Editing a pull request in place (T3's `PullRequestTitleEditor`, the Summary's description
//! editor, `PullRequestReviewerPicker`, `PullRequestLabelPicker` and the "Allow edits from
//! maintainers" item): title, description, reviewers and labels.

use crate::broadcast::{TextArea, TextInput};
use ochre_i18n::{jsx, t};
use ochre_wire::github::PrState;
use ochre_wire::github_page::Detail;
use ochre_wire::pr_page::Label;
use rune::{El, TextEdit, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Menu, MenuItem};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::layout::tap;
use crate::pr_detail::{DetailView, Slot};
use crate::pr_page::{Dropdown, Reply};
use crate::view::glyph;

#[derive(Default)]
pub(crate) struct EditUi {
    /// The title being edited, and whether the host is taking it.
    pub(crate) title: Option<TextEdit>,
    pub(crate) title_saving: bool,
    pub(crate) body: Option<TextEdit>,
    pub(crate) body_saving: bool,
    /// The repository's labels and the people a review can be asked of, read when a picker opens.
    pub(crate) labels: Slot<Vec<Label>>,
    pub(crate) people: Slot<Vec<String>>,
    pub(crate) pick_query: TextEdit,
}

/// T3's `canEditPullRequestChangeRequest`: the reader may change an open one they can write to
/// or authored.
pub(crate) fn can_edit(detail: &Detail) -> bool {
    detail.state == PrState::Open && (detail.permissions.write || detail.permissions.author)
}

pub(crate) fn pencil(key: String, label: String, kit: &Kit) -> El {
    el().key(key)
        .role("button")
        .label(label.clone())
        .help(label)
        .focusable(true)
        .size(tap(22.0), tap(22.0))
        .center()
        .shrink()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .child(glyph(&icons::PEN_LINE, 13.0, kit.c.icon_muted))
}

impl AppState {
    fn pr_edit_target(&self, key: &str) -> Option<ochre_wire::pr_page_ops::PageRef> {
        self.pr_target_pub(key)
    }

    pub(crate) fn begin_title_edit(&mut self, key: &str) {
        if let Some(view) = self.pr_view_mut(key)
            && let Some(detail) = view.detail.data.as_deref()
        {
            let mut edit = TextEdit::default();
            edit.replace_text(&detail.title);
            view.edit.title = Some(edit);
        }
    }

    pub(crate) fn save_title(&mut self, key: &str) {
        let Some(target) = self.pr_edit_target(key) else {
            return;
        };
        let Some(view) = self.pr_view_mut(key) else {
            return;
        };
        let (Some(edit), Some(detail)) = (&view.edit.title, view.detail.data.as_deref()) else {
            return;
        };
        let title = edit.text.trim().to_owned();
        if view.edit.title_saving {
            return;
        }
        if title.is_empty() || title == detail.title {
            view.edit.title = None;
            return;
        }
        view.edit.title_saving = true;
        let (api, k) = (self.pr_api(), key.to_owned());
        self.spawn_message(async move {
            Incoming::Pr(Box::new(Reply::Edited {
                key: k,
                what: "title",
                result: api.edit(&target, Some(title), None).await,
            }))
        });
    }

    pub(crate) fn begin_body_edit(&mut self, key: &str) {
        if let Some(view) = self.pr_view_mut(key)
            && let Some(detail) = view.detail.data.as_deref()
        {
            let mut edit = TextEdit::default();
            edit.replace_text(&detail.body);
            view.edit.body = Some(edit);
        }
    }

    /// A task checkbox of the description was pressed (T3's `toggleTask`): the marker at
    /// `offset` of the shown text flips and the description saves. The shown text is the body
    /// without its leading blank space.
    pub(crate) fn toggle_description_task(&mut self, key: &str, offset: usize, checked: bool) {
        let Some(target) = self.pr_edit_target(key) else {
            return;
        };
        let Some(view) = self.pr_view_mut(key) else {
            return;
        };
        if view.edit.body_saving {
            return;
        }
        let Some(detail) = view.detail.data.as_deref() else {
            return;
        };
        let lead = detail.body.len() - detail.body.trim_start().len();
        let Some(body) = set_task_checked(&detail.body, lead + offset, checked) else {
            return;
        };
        view.edit.body_saving = true;
        let (api, k) = (self.pr_api(), key.to_owned());
        self.spawn_message(async move {
            Incoming::Pr(Box::new(Reply::Edited {
                key: k,
                what: "body",
                result: api.edit(&target, None, Some(body)).await,
            }))
        });
    }

    pub(crate) fn save_body(&mut self, key: &str) {
        let Some(target) = self.pr_edit_target(key) else {
            return;
        };
        let Some(view) = self.pr_view_mut(key) else {
            return;
        };
        let Some(edit) = &view.edit.body else {
            return;
        };
        if view.edit.body_saving {
            return;
        }
        let body = edit.text.clone();
        view.edit.body_saving = true;
        let (api, k) = (self.pr_api(), key.to_owned());
        self.spawn_message(async move {
            Incoming::Pr(Box::new(Reply::Edited {
                key: k,
                what: "body",
                result: api.edit(&target, None, Some(body)).await,
            }))
        });
    }

    /// Opens a picker, reading its candidates once.
    pub(crate) fn open_pick(&mut self, key: &str, menu: Dropdown) {
        let Some(target) = self.pr_edit_target(key) else {
            return;
        };
        self.pr.menu = menu;
        let (api, k) = (self.pr_api(), key.to_owned());
        let Some(view) = self.pr_view_mut(key) else {
            return;
        };
        view.edit.pick_query = TextEdit::default();
        let (labels, people) = (
            menu == Dropdown::Labels
                && view.edit.labels.data.is_none()
                && !view.edit.labels.loading,
            menu == Dropdown::Reviewers
                && view.edit.people.data.is_none()
                && !view.edit.people.loading,
        );
        view.edit.labels.loading |= labels;
        view.edit.people.loading |= people;
        if labels {
            self.spawn_message(async move {
                Incoming::Pr(Box::new(Reply::RepoLabels {
                    key: k,
                    result: api.repo_labels(&target).await,
                }))
            });
        } else if people {
            self.spawn_message(async move {
                Incoming::Pr(Box::new(Reply::People {
                    key: k,
                    result: api.reviewer_candidates(&target).await,
                }))
            });
        }
    }

    pub(crate) fn toggle_label(&mut self, key: &str, name: &str, on: bool) {
        let Some(target) = self.pr_edit_target(key) else {
            return;
        };
        let (api, k, n) = (self.pr_api(), key.to_owned(), name.to_owned());
        self.pr.menu = Dropdown::None;
        self.spawn_message(async move {
            let (add, remove) = if on {
                (vec![n], vec![])
            } else {
                (vec![], vec![n])
            };
            Incoming::Pr(Box::new(Reply::Edited {
                key: k,
                what: "labels",
                result: api.set_labels(&target, add, remove).await,
            }))
        });
    }

    pub(crate) fn toggle_reviewer(&mut self, key: &str, login: &str, on: bool) {
        let Some(target) = self.pr_edit_target(key) else {
            return;
        };
        let (api, k, l) = (self.pr_api(), key.to_owned(), login.to_owned());
        self.pr.menu = Dropdown::None;
        self.spawn_message(async move {
            let (add, remove) = if on {
                (vec![l], vec![])
            } else {
                (vec![], vec![l])
            };
            Incoming::Pr(Box::new(Reply::Edited {
                key: k,
                what: "reviewers",
                result: api.set_reviewers(&target, add, remove).await,
            }))
        });
    }

    pub(crate) fn set_maintainer_edits(&mut self, key: &str, allow: bool) {
        let Some(target) = self.pr_edit_target(key) else {
            return;
        };
        let (api, k) = (self.pr_api(), key.to_owned());
        self.spawn_message(async move {
            Incoming::Pr(Box::new(Reply::Edited {
                key: k,
                what: "maintainer-edits",
                result: api.set_maintainer_edits(&target, allow).await,
            }))
        });
    }

    pub(crate) fn pr_edit_reply(&mut self, reply: Reply) {
        let none = ochre_wire::source_control::Cta::None;
        match reply {
            Reply::Edited { key, what, result } => {
                if let Some(view) = self.pr_view_mut(&key) {
                    match what {
                        "title" => {
                            view.edit.title_saving = false;
                            if result.is_ok() {
                                view.edit.title = None;
                            }
                        }
                        "body" => {
                            view.edit.body_saving = false;
                            if result.is_ok() {
                                view.edit.body = None;
                            }
                        }
                        _ => {}
                    }
                }
                if let Err(error) = result {
                    let title = match what {
                        "title" => t!("The title could not be saved"),
                        "body" => t!("Could not save the description"),
                        "maintainer-edits" => t!("Could not save maintainer access"),
                        "reviewers" => t!("Could not update the reviewers"),
                        _ => t!("Could not update the labels"),
                    };
                    self.toast(title, Some(error), true, none);
                }
                self.refresh_pr_detail(&key);
                if self.pr.open {
                    self.load_pr_list();
                }
            }
            Reply::RepoLabels { key, result } => {
                if let Some(view) = self.pr_view_mut(&key) {
                    view.edit.labels.loading = false;
                    match result {
                        Ok(list) => {
                            view.edit.labels.data = Some(
                                list.into_iter()
                                    .map(|(name, color)| Label { name, color })
                                    .collect(),
                            )
                        }
                        Err(e) => view.edit.labels.error = Some(e),
                    }
                }
            }
            Reply::People { key, result } => {
                if let Some(view) = self.pr_view_mut(&key) {
                    view.edit.people.loading = false;
                    match result {
                        Ok(list) => view.edit.people.data = Some(list),
                        Err(e) => view.edit.people.error = Some(e),
                    }
                }
            }
            _ => {}
        }
    }
}

/// The title: text with a pencil, or the input with Cancel and Save.
pub(crate) fn title_view(view: &DetailView, detail: &Detail, key: &str, kit: &Kit) -> El {
    let Some(edit) = &view.edit.title else {
        let mut r = row()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .gap(4.0)
            .center_y()
            .child(
                {
                    let title = text(format!("#{} {}", detail.number, detail.title))
                        .key("pr-detail-title")
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base);
                    if crate::layout::narrow() {
                        title.wrap().max_lines(3)
                    } else {
                        title.truncate()
                    }
                }
                .shrink()
                .min_w(0.0),
            );
        if can_edit(detail) {
            let k = key.to_owned();
            r = r.child(
                pencil("pr-edit-title".into(), t!("Edit title"), kit)
                    .on_press(move |state: &mut AppState| state.begin_title_edit(&k)),
            );
        }
        return r;
    };
    let (k_save, k_cancel, k_enter) = (key.to_owned(), key.to_owned(), key.to_owned());
    let saving = view.edit.title_saving;
    col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(6.0)
        .child({
            let k_edit = key.to_owned();
            TextInput::new(edit)
                .label(t!(
                    "{term, select, mr {Merge request} cr {Change request} other {Pull request}} title",
                    term = ochre_i18n::wording::term().icu()
                ))
                .width(None)
                .on_edit(move |state: &mut AppState| {
                    state
                        .pr_view_mut(&k_edit)
                        .and_then(|v| v.edit.title.as_mut())
                        .expect("title editor")
                })
                .on_submit(move |state: &mut AppState, _| state.save_title(&k_enter))
                .on_key({
                    let k = key.to_owned();
                    move |state: &mut AppState, event, _| {
                        if matches!(event.key, rune::Key::Escape) {
                            if let Some(v) = state.pr_view_mut(&k) {
                                v.edit.title = None;
                            }
                            return true;
                        }
                        false
                    }
                })
                .build(kit)
                .key("pr-title-input")
        })
        .child(
            row()
                .gap(8.0)
                .justify_end()
                .child(
                    Button::new(jsx!("Cancel"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |state: &mut AppState| {
                            if let Some(v) = state.pr_view_mut(&k_cancel) {
                                v.edit.title = None;
                            }
                        })
                        .build(kit)
                        .key("pr-title-cancel"),
                )
                .child(
                    Button::new(if saving { t!("Saving...") } else { jsx!("Save") })
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .disabled(saving || edit.text.trim().is_empty())
                        .on_press(move |state: &mut AppState| state.save_title(&k_save))
                        .build(kit)
                        .key("pr-title-save"),
                ),
        )
}

/// The Description section's body: markdown with a pencil, or the editor.
pub(crate) fn description_view(
    view: &DetailView,
    detail: &Detail,
    key: &str,
    shown: El,
    kit: &Kit,
) -> El {
    let Some(edit) = &view.edit.body else {
        if !can_edit(detail) {
            return shown;
        }
        let k = key.to_owned();
        return row()
            .w_full()
            .gap(4.0)
            .child(shown.grow(1.0).shrink().min_w(0.0))
            .child(
                pencil("pr-edit-body".into(), t!("Edit description"), kit)
                    .on_press(move |state: &mut AppState| state.begin_body_edit(&k)),
            );
    };
    let saving = view.edit.body_saving;
    let (k_edit, k_save, k_cancel) = (key.to_owned(), key.to_owned(), key.to_owned());
    col()
        .w_full()
        .gap(6.0)
        .child(
            TextArea::new(edit)
                .label(t!(
                    "{term, select, mr {Merge request} cr {Change request} other {Pull request}} description",
                    term = ochre_i18n::wording::term().icu()
                ))
                .placeholder(t!(
                    "Describe this {term, select, mr {merge request} cr {change request} other {pull request}}",
                    term = ochre_i18n::wording::term().icu()
                ))
                .width(None)
                .auto_grow(4, 16)
                .on_edit(move |state: &mut AppState| {
                    state
                        .pr_view_mut(&k_edit)
                        .and_then(|v| v.edit.body.as_mut())
                        .expect("body editor")
                })
                .build(kit)
                .key("pr-body-input"),
        )
        .child(
            row()
                .gap(8.0)
                .justify_end()
                .child(
                    Button::new(jsx!("Cancel"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |state: &mut AppState| {
                            if let Some(v) = state.pr_view_mut(&k_cancel) {
                                v.edit.body = None;
                            }
                        })
                        .build(kit)
                        .key("pr-body-cancel"),
                )
                .child(
                    Button::new(if saving { t!("Saving...") } else { jsx!("Save") })
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .disabled(saving)
                        .on_press(move |state: &mut AppState| state.save_body(&k_save))
                        .build(kit)
                        .key("pr-body-save"),
                ),
        )
}

/// The "+" beside Reviewers or Labels: a menu of candidates with the current ones checked.
pub(crate) fn picker(
    state: &AppState,
    view: &DetailView,
    detail: &Detail,
    key: &str,
    labels: bool,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> Option<El> {
    if !can_edit(detail) {
        return None;
    }
    let which = if labels {
        Dropdown::Labels
    } else {
        Dropdown::Reviewers
    };
    let name = if labels {
        "pr-label-picker"
    } else {
        "pr-reviewer-picker"
    };
    let label = if labels {
        t!("Edit labels")
    } else {
        t!("Request reviewers")
    };
    let k_open = key.to_owned();
    let mut menu = Menu::new(name)
        .label(label.clone())
        .trigger(
            el().key(format!("{name}-trigger"))
                .role("button")
                .label(label.clone())
                .help(label)
                .focusable(true)
                .size(tap(22.0), tap(22.0))
                .center()
                .shrink()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .child(glyph(&icons::PLUS, 13.0, kit.c.icon_muted))
                .on_press(move |state: &mut AppState| {
                    if state.pr.menu == which {
                        state.pr.menu = Dropdown::None;
                    } else {
                        state.open_pick(&k_open, which);
                    }
                }),
        )
        .open(state.pr.menu == which)
        .on_close(|state: &mut AppState| state.pr.menu = Dropdown::None)
        .min_width(240.0);
    if labels {
        match (&view.edit.labels.data, &view.edit.labels.error) {
            (Some(all), _) if !all.is_empty() => {
                for l in all.iter().take(100) {
                    let on = detail.labels.iter().any(|x| x.name == l.name);
                    let (k, n) = (key.to_owned(), l.name.clone());
                    menu = menu.item(
                        MenuItem::new(l.name.clone())
                            .key(format!("pr-pick-label-{}", l.name))
                            .checked(on)
                            .on_select(move |state: &mut AppState| state.toggle_label(&k, &n, !on)),
                    );
                }
            }
            (Some(_), _) => {
                menu = menu.item(MenuItem::new(t!("No labels found")).disabled(true));
            }
            (None, Some(e)) => menu = menu.item(MenuItem::new(e.clone()).disabled(true)),
            (None, None) => {
                menu = menu.item(MenuItem::new(t!("Loading...")).disabled(true));
            }
        }
    } else {
        match (&view.edit.people.data, &view.edit.people.error) {
            (Some(all), _) if !all.is_empty() => {
                for login in all.iter().take(100) {
                    let on = detail
                        .reviewers
                        .iter()
                        .any(|a| a.login.eq_ignore_ascii_case(login));
                    let (k, l) = (key.to_owned(), login.clone());
                    menu = menu.item(
                        MenuItem::new(login.clone())
                            .key(format!("pr-pick-person-{login}"))
                            .checked(on)
                            .on_select(move |state: &mut AppState| {
                                state.toggle_reviewer(&k, &l, !on)
                            }),
                    );
                }
            }
            (Some(_), _) => {
                menu = menu.item(MenuItem::new(t!("No matching people")).disabled(true));
            }
            (None, Some(e)) => menu = menu.item(MenuItem::new(e.clone()).disabled(true)),
            (None, None) => {
                menu = menu.item(MenuItem::new(t!("Loading...")).disabled(true));
            }
        }
    }
    Some(menu.build(kit, overlays))
}

/// T3's `setMarkdownTaskChecked`: `body` with the `[ ]` / `[x]` marker at `offset` set, or
/// `None` when no marker stands there.
fn set_task_checked(body: &str, offset: usize, checked: bool) -> Option<String> {
    let marker = body.get(offset..offset + 3)?;
    let bytes = marker.as_bytes();
    if bytes[0] != b'[' || !matches!(bytes[1], b' ' | b'x' | b'X') || bytes[2] != b']' {
        return None;
    }
    let mark = if checked { "x" } else { " " };
    Some(format!(
        "{}{}{}",
        &body[..offset + 1],
        mark,
        &body[offset + 2..]
    ))
}

#[cfg(test)]
mod task_tests {
    use super::set_task_checked;

    #[test]
    fn a_marker_flips_and_anything_else_is_left() {
        assert_eq!(
            set_task_checked("- [ ] a\n- [x] b", 2, true).as_deref(),
            Some("- [x] a\n- [x] b")
        );
        assert_eq!(
            set_task_checked("- [ ] a\n- [x] b", 10, false).as_deref(),
            Some("- [ ] a\n- [ ] b")
        );
        assert_eq!(set_task_checked("- [ ] a", 0, true), None);
        assert_eq!(set_task_checked("- [ ] a", 40, true), None);
    }
}
