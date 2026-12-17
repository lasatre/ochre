//! T3's proposed-plan card (`chat/ProposedPlanCard.tsx`): a "Plan" badge and the plan's title, its
//! Markdown (a ten-line preview when long, with Expand plan), and an actions menu.

use ochre_i18n::{jsx, t};
use rune::{Color, El, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Markdown};

use crate::app::AppState;
use crate::icons;
use crate::view::glyph;

/// The plan's first Markdown heading, else "Proposed plan".
pub(crate) fn title(markdown: &str) -> String {
    markdown
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with('#'))
        .map(|l| l.trim_start_matches('#').trim().to_owned())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| t!("Proposed plan"))
}

/// The body without the title heading (shown in the header) and a "Summary" heading after it.
pub(crate) fn body(markdown: &str) -> String {
    let mut lines: Vec<&str> = markdown.lines().collect();
    if let Some(i) = lines.iter().position(|l| l.trim().starts_with('#')) {
        lines.remove(i);
        if let Some(j) = lines[i..].iter().position(|l| !l.trim().is_empty())
            && lines[i + j]
                .trim()
                .trim_start_matches('#')
                .trim()
                .eq_ignore_ascii_case("summary")
            && lines[i + j].trim().starts_with('#')
        {
            lines.remove(i + j);
        }
    }
    lines.join("\n").trim().to_owned()
}

/// T3 folds plans over 900 characters or 20 lines.
fn collapsible(markdown: &str) -> bool {
    markdown.len() > 900 || markdown.lines().count() > 20
}

/// The first ten non-blank lines, with an open code fence closed, then "...".
fn preview(markdown: &str) -> String {
    let lines: Vec<&str> = markdown
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(10)
        .collect();
    let mut out = lines.join("\n");
    if lines
        .iter()
        .filter(|l| l.trim_start().starts_with("```"))
        .count()
        % 2
        == 1
    {
        out.push_str("\n```");
    }
    out.push_str("\n\n...");
    out
}

/// A file name for "Download as markdown": the sanitized title, else `plan.md`.
pub(crate) fn file_name(markdown: &str) -> String {
    let stem: String = title(markdown)
        .chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if stem.is_empty() || stem == "proposed-plan" {
        "plan.md".into()
    } else {
        format!("{stem}.md")
    }
}

pub(crate) fn card(
    state: &crate::app::AppState,
    key: String,
    markdown: &str,
    expanded: bool,
    marks: Vec<(Vec<std::ops::Range<usize>>, rune_kit::Highlight)>,
    kit: &Kit,
) -> El {
    let fold = collapsible(markdown);
    let shown = body(markdown);
    let toggle_key = format!("{key}-expanded");
    let source = markdown.to_owned();
    let menu = rune::PopupMenu::new()
        .item(rune::PopupItem::new("copy", t!("Copy to clipboard")))
        .item(rune::PopupItem::new(
            "download",
            jsx!("Download as markdown"),
        ))
        .item(
            rune::PopupItem::new("save", jsx!("Save to workspace"))
                .enabled(state.workspace_root().is_some()),
        );
    let actions_key = format!("{key}-actions");
    let anchor = actions_key.clone();
    let header = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(
            row()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(t!("Plan", context = "badge, noun"))
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base)
                        .px(6.0)
                        .py(1.0)
                        .radius(kit.radius.sm)
                        .fill(kit.c.text_base.alpha(0.08)),
                )
                .child(
                    text(title(markdown))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .truncate(),
                ),
        )
        .child(
            el().key(actions_key)
                .role("button")
                .label(t!("Plan actions"))
                .help(t!("Plan actions"))
                .focusable(true)
                .size(24.0, 24.0)
                .center()
                .radius(kit.radius.md)
                .border(1.0, kit.c.border_base)
                .hover(kit.c.hover)
                .on_press_tx(move |_: &mut AppState, tx: &mut Tx| {
                    let source = source.clone();
                    tx.popup_menu(
                        menu.clone(),
                        anchor.as_str(),
                        move |state: &mut AppState, picked, tx: &mut Tx| match picked {
                            Some("copy") => tx.copy(source.clone()),
                            Some("save") => {
                                let source = source.clone();
                                state.open_plan_save(&source, tx)
                            }
                            Some("download") => {
                                let text = source.clone();
                                tx.save_file(
                                    rune::FileDialogOptions {
                                        title: t!("Download plan"),
                                        file_name: Some(file_name(&text)),
                                        ..Default::default()
                                    }
                                    .filter("Markdown", &["md"]),
                                    move |state: &mut AppState, picked, _| {
                                        if let Ok(Some(path)) = picked
                                            && let Err(e) =
                                                state.platform.write(&path, text.as_bytes())
                                        {
                                            state.error = Some(t!(
                                                "Could not save {path}: {error}",
                                                path = path.display().to_string(),
                                                error = e.to_string()
                                            ));
                                        }
                                    },
                                );
                            }
                            _ => {}
                        },
                    );
                })
                .child(glyph(&icons::ELLIPSIS, 15.0, kit.c.icon_muted)),
        );

    let collapsed = fold && !expanded;
    let body = if collapsed { preview(&shown) } else { shown };
    let prepared = crate::md::prepare(&body, state.settings.appearance.render_math);
    let marks = prepared.map_marks(marks);
    let markdown_el =
        crate::md::with_diagrams(Markdown::new(prepared.text.as_ref()), state, &key, kit)
            .highlights(marks)
            .selectable(true)
            .wrap_anywhere(true)
            .build(kit);
    let mut content = col().w_full().mt(16.0).child(markdown_el);
    if collapsed {
        content = content.max_h(416.0).child(
            el().absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .gradient(Color::TRANSPARENT, kit.c.layer_01.alpha(0.95))
                .a11y_hidden(),
        );
    }
    col()
        .key(key)
        .w_full()
        .padding(16.0)
        .radius(16.0)
        .border(1.0, kit.c.border_base.alpha(0.8 * kit.c.border_base.a))
        .fill(kit.c.layer_01.alpha(0.7))
        .child(header)
        .child(content)
        .children(fold.then(|| {
            row().w_full().mt(16.0).justify_center().child(
                Button::new(if expanded {
                    t!("Collapse plan")
                } else {
                    t!("Expand plan")
                })
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(move |state: &mut AppState| state.toggle_expanded(toggle_key.clone()))
                .build(kit),
            )
        }))
}

/// T3's "Save plan to workspace" dialog.
pub(crate) struct PlanSave {
    markdown: String,
    saving: bool,
    last_path: String,
}

impl crate::app::AppState {
    pub(crate) fn open_plan_save(&mut self, markdown: &str, tx: &mut Tx) {
        let initial = if self.chat.last_plan_path.is_empty() {
            file_name(markdown)
        } else {
            self.chat.last_plan_path.clone()
        };
        let path = &mut self.chat.plan_path;
        path.replace_text(&initial);
        let end = path.text.len();
        path.set_caret(end);
        self.plan_save = Some(Box::new(PlanSave {
            markdown: markdown.to_owned(),
            saving: false,
            last_path: initial,
        }));
        tx.focus_when_shown("plan-save-path", true);
    }

    pub(crate) fn close_plan_save(&mut self) {
        if self.plan_save.as_ref().is_some_and(|p| !p.saving) {
            self.plan_save = None;
        }
    }

    pub(crate) fn save_plan(&mut self) {
        let Some(_) = self.workspace_root() else {
            self.toast(
                t!("Workspace path is unavailable"),
                Some(t!(
                    "This thread does not have a workspace path to save into."
                )),
                true,
                ochre_wire::source_control::Cta::None,
            );
            return;
        };
        if self.plan_save.as_ref().is_none_or(|p| p.saving) {
            return;
        }
        let path = self.chat.plan_path.text.trim().to_owned();
        if path.is_empty() {
            self.toast(
                t!("Enter a workspace path"),
                None,
                true,
                ochre_wire::source_control::Cta::None,
            );
            return;
        }
        let Some(save) = self.plan_save.as_mut() else {
            return;
        };
        save.saving = true;
        save.last_path = path.clone();
        let markdown = save.markdown.clone();
        let (client, root) = (self.client.clone(), self.root_ref());
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::WorkspaceCreate>(ochre_wire::workspace::WriteParams {
                    root,
                    path,
                    contents: markdown,
                })
                .await
                .map(|created| created.path)
                .map_err(|error| error.message());
            crate::app::Incoming::PlanSaved(result)
        });
    }

    pub(crate) fn plan_saved(&mut self, result: Result<String, String>) {
        let Some(save) = self.plan_save.take() else {
            return;
        };
        match result {
            Ok(path) => {
                self.chat.last_plan_path = save.last_path;
                self.toast(
                    t!("Plan saved to workspace"),
                    Some(path),
                    false,
                    ochre_wire::source_control::Cta::None,
                );
            }
            Err(error) => {
                self.plan_save = Some(Box::new(PlanSave {
                    saving: false,
                    ..*save
                }));
                self.toast(
                    t!("Could not save plan"),
                    Some(error),
                    true,
                    ochre_wire::source_control::Cta::None,
                );
            }
        }
    }
}

pub(crate) fn save_dialog(state: &crate::app::AppState, kit: &Kit, overlays: &mut Vec<El>) {
    use rune_kit::{Button, ButtonVariant, Dialog, TextInput};
    let Some(save) = state.plan_save.as_deref() else {
        return;
    };
    let saving = save.saving;
    let root = state
        .workspace_root()
        .map(|r| r.display().to_string())
        .unwrap_or_else(|| t!("the workspace"));
    Dialog::new("plan-save", jsx!("Save plan to workspace"))
        .description(t!("Enter a path relative to {root}.", root = root.as_str()))
        .width(520.0)
        .fit()
        .open(true)
        .close_disabled(saving)
        .on_close(|state: &mut crate::app::AppState| state.close_plan_save())
        .child(
            col().w_full().px(16.0).pb(8.0).child(
                TextInput::new(&state.chat.plan_path)
                    .label(jsx!("Workspace path"))
                    .placeholder(file_name(&save.markdown))
                    .width(None)
                    .disabled(saving)
                    .on_edit(|state: &mut crate::app::AppState| &mut state.chat.plan_path)
                    .on_submit(|state: &mut crate::app::AppState, _| state.save_plan())
                    .build(kit)
                    .key("plan-save-path"),
            ),
        )
        .child(
            row()
                .w_full()
                .padding(16.0)
                .gap(8.0)
                .justify_end()
                .child(
                    Button::new(jsx!("Cancel"))
                        .variant(ButtonVariant::Outline)
                        .disabled(saving)
                        .on_press(|state: &mut crate::app::AppState| state.close_plan_save())
                        .build(kit),
                )
                .child(
                    Button::new(if saving { t!("Saving...") } else { t!("Save") })
                        .variant(if saving {
                            ButtonVariant::Loading
                        } else {
                            ButtonVariant::Submit
                        })
                        .disabled(saving)
                        .on_press(|state: &mut crate::app::AppState| state.save_plan())
                        .build(kit)
                        .key("plan-save-submit"),
                ),
        )
        .build(kit, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_bodies_and_previews_follow_t3() {
        let plan = "# Ship the picker\n\n## Summary\n\nSteps:\n1. a\n2. b";
        assert_eq!(title(plan), "Ship the picker");
        assert_eq!(body(plan), "Steps:\n1. a\n2. b");
        assert_eq!(title("1. just steps"), "Proposed plan");
        assert_eq!(file_name(plan), "ship-the-picker.md");
        let long: String = (0..30).map(|i| format!("line {i}\n")).collect();
        assert!(collapsible(&long));
        assert!(preview(&long).ends_with("line 9\n\n..."));
        assert!(preview("```rust\nfn a() {}").contains("\n```\n\n..."));
    }
}
