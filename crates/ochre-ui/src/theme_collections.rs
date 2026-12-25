//! T3's theme collections: the themes one VS Code extension installs show as one card with a
//! light and a dark variant picker, and are removed together from a dialog that ticks variants.

use std::sync::Arc;

use crate::dialog::Dialog;
use ochre_i18n::t;
use rune::{El, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Checkbox, ControlSize, IconButton, IconButtonVariant, Kit};

use crate::app::AppState;
use crate::icons;
use crate::theme::Theme;

/// The collection `t` belongs to, with every theme in it, when it has more than one.
pub(crate) fn members(all: &[Arc<Theme>], t: &Theme) -> Option<(String, Vec<Arc<Theme>>)> {
    let id = t.custom.as_ref()?.collection.as_ref()?.id.clone();
    let group: Vec<Arc<Theme>> = all
        .iter()
        .filter(|m| {
            m.custom
                .as_ref()
                .and_then(|c| c.collection.as_ref())
                .is_some_and(|c| c.id == id)
        })
        .cloned()
        .collect();
    (group.len() > 1).then_some((id, group))
}

fn label_of(group: &[Arc<Theme>]) -> String {
    group
        .first()
        .and_then(|t| t.custom.as_ref())
        .and_then(|c| c.collection.as_ref())
        .map(|c| c.label.clone())
        .unwrap_or_default()
}

/// The variant the card shows for one appearance: the one picked, else the active theme when it
/// is in the collection, else the first.
fn chosen(state: &AppState, id: &str, group: &[Arc<Theme>], dark: bool) -> Option<Arc<Theme>> {
    let options: Vec<&Arc<Theme>> = group
        .iter()
        .filter(|t| if dark { t.has_dark } else { t.has_light })
        .collect();
    let picked = state
        .extra
        .theme_variants
        .get(id)
        .and_then(|(l, d)| if dark { d.as_ref() } else { l.as_ref() });
    let active = if dark {
        &state.settings.appearance.dark_theme
    } else {
        &state.settings.appearance.light_theme
    };
    picked
        .and_then(|p| options.iter().find(|t| &t.id == p))
        .or_else(|| options.iter().find(|t| &t.id == active))
        .or(options.first())
        .map(|t| (*t).clone())
}

fn use_pair(state: &mut AppState, light: Option<String>, dark: Option<String>) {
    state.set_appearance(true, move |a| {
        if let Some(l) = light {
            a.light_theme = l;
        }
        if let Some(d) = dark {
            a.dark_theme = d;
        }
    });
}

pub(crate) fn card(state: &AppState, kit: &Kit, id: &str, group: &[Arc<Theme>]) -> El {
    let light = chosen(state, id, group, false);
    let dark = chosen(state, id, group, true);
    let a = &state.settings.appearance;
    let light_on = light.as_ref().is_some_and(|t| t.id == a.light_theme);
    let dark_on = dark.as_ref().is_some_and(|t| t.id == a.dark_theme);
    let half = |theme: Option<Arc<Theme>>, is_dark: bool, on: bool| -> Option<El> {
        let theme = theme?;
        let options: Vec<(String, String)> = group
            .iter()
            .filter(|t| if is_dark { t.has_dark } else { t.has_light })
            .map(|t| (t.id.clone(), t.label.clone()))
            .collect();
        let circle = crate::settings_view::preview_circle(kit, &theme, is_dark, on);
        let name = text(theme.label.clone())
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .truncate();
        let key = format!(
            "theme-collection-{id}-{}",
            if is_dark { "dark" } else { "light" }
        );
        let picker = row()
            .key(key.clone())
            .role("button")
            .label(if is_dark {
                t!(
                    "Choose dark variant, {length} options, currently {label}",
                    length = options.len(),
                    label = theme.label.clone()
                )
            } else {
                t!(
                    "Choose light variant, {length} options, currently {label}",
                    length = options.len(),
                    label = theme.label.clone()
                )
            })
            .focusable(true)
            .max_w(120.0)
            .gap(2.0)
            .center_y()
            .child(name)
            .children(
                (options.len() > 1)
                    .then(|| rune::icon(&icons::CHEVRON_DOWN, 10.0).color(kit.c.icon_faint)),
            )
            .on_press_tx({
                let (cid, options, current) = (id.to_owned(), options.clone(), theme.id.clone());
                move |state: &mut AppState, tx: &mut Tx| {
                    if options.len() < 2 {
                        return;
                    }
                    let cid = cid.clone();
                    state.show_menu(
                        tx,
                        rune::PopupMenu::picker(options.clone(), &current),
                        key.clone(),
                        move |state: &mut AppState, picked, _| {
                            let Some(picked) = picked.map(str::to_owned) else {
                                return;
                            };
                            let entry = state.extra.theme_variants.entry(cid.clone()).or_default();
                            if is_dark {
                                entry.1 = Some(picked.clone());
                                use_pair(state, None, Some(picked));
                            } else {
                                entry.0 = Some(picked.clone());
                                use_pair(state, Some(picked), None);
                            }
                        },
                    );
                }
            });
        Some(col().gap(2.0).items_center().child(circle).child(picker))
    };
    let circles = row()
        .w_full()
        .h(104.0)
        .gap(18.0)
        .center()
        .children(half(light.clone(), false, light_on))
        .children(half(dark.clone(), true, dark_on));
    let (l_id, d_id) = (light.map(|t| t.id.clone()), dark.map(|t| t.id.clone()));
    let first = group.first().map(|t| t.id.clone()).unwrap_or_default();
    let all: Vec<String> = group.iter().map(|t| t.id.clone()).collect();
    crate::settings_view::choice_card(
        kit,
        format!("theme-collection-{id}"),
        &label_of(group),
        (light_on || l_id.is_none()) && (dark_on || d_id.is_none()),
    )
    .help(t!("Use the first variants for light and dark"))
    .on_press(move |state: &mut AppState| use_pair(state, l_id.clone(), d_id.clone()))
    .child(circles)
    .child(
        row()
            .w_full()
            .px(12.0)
            .pb(8.0)
            .gap(4.0)
            .center_y()
            .child(
                text(label_of(group))
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            )
            .child(
                IconButton::new(&icons::TRASH)
                    .label(t!("Remove {name}", name = label_of(group)))
                    .control_size(ControlSize::Small)
                    .variant(IconButtonVariant::Ghost)
                    .on_press(move |state: &mut AppState| {
                        state.extra.theme_remove_sel = all.iter().cloned().collect();
                        state.theme_remove = Some(first.clone());
                    })
                    .build(kit)
                    .key(format!("theme-collection-{id}-remove")),
            ),
    )
}

/// T3's "Remove themes from “{collection}”?": tick the variants to remove. `true` when `id`
/// belongs to a collection, so the single-theme dialog stays out.
pub(crate) fn remove_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>, id: &str) -> bool {
    let all = crate::theme::themes();
    let Some((_, group)) = members(&all, &crate::theme::theme(id)) else {
        return false;
    };
    let selected = &state.extra.theme_remove_sel;
    let mut grid = col()
        .w_full()
        .max_h(288.0)
        .gap(8.0)
        .scroll(rune::ScrollSpec::default());
    for pair in group.chunks(2) {
        let mut line = row().w_full().gap(8.0);
        for t in pair {
            let tid = t.id.clone();
            let on = selected.contains(&t.id);
            let mut previews = row().gap(4.0).center();
            for dark in [false, true] {
                if if dark { t.has_dark } else { t.has_light } {
                    previews = previews
                        .child(crate::settings_view::preview_circle(kit, t, dark, false).inert());
                }
            }
            line = line.child(
                col()
                    .key(format!("theme-remove-{}", t.id))
                    .role("checkbox")
                    .label(t.label.clone())
                    .focusable(true)
                    .grow(1.0)
                    .w(0.0)
                    .min_h(112.0)
                    .padding(12.0)
                    .gap(8.0)
                    .items_center()
                    .radius(kit.radius.lg)
                    .border(
                        1.0,
                        if on {
                            kit.c.border_focus
                        } else {
                            kit.c.border_base
                        },
                    )
                    .fill(if on { kit.c.layer_03 } else { kit.c.layer_01 })
                    .hover(kit.c.hover)
                    .on_press(move |state: &mut AppState| {
                        let sel = &mut state.extra.theme_remove_sel;
                        if !sel.remove(&tid) {
                            sel.insert(tid.clone());
                        }
                    })
                    .child(
                        row().w_full().justify_end().child(
                            Checkbox::new(on)
                                .label(t.label.clone())
                                .hide_label()
                                .build(kit),
                        ),
                    )
                    .child(previews)
                    .child(
                        text(t.label.clone())
                            .font(kit.ty.ui)
                            .color(kit.c.text_base)
                            .truncate(),
                    ),
            );
        }
        if pair.len() == 1 {
            line = line.child(el().grow(1.0).w(0.0));
        }
        grid = grid.child(line);
    }
    let count = selected.len();
    let body = col()
        .w_full()
        .padding(16.0)
        .pt(0.0)
        .gap(14.0)
        .child(grid)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(
                    Button::new(t!("Cancel"))
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .on_press(|state: &mut AppState| state.theme_remove = None)
                        .build(kit)
                        .key("theme-remove-cancel"),
                )
                .child(
                    Button::new(if count > 0 {
                        t!("Remove selected ({count})", count = count)
                    } else {
                        t!("Remove selected")
                    })
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Danger)
                    .disabled(count == 0)
                    .on_press(|state: &mut AppState| state.remove_themes_selected())
                    .build(kit)
                    .key("theme-remove-confirm"),
                ),
        );
    Dialog::new(
        "theme-remove",
        t!(
            "Remove themes from \u{201c}{removeDialogCollectionLabel}\u{201d}?",
            removeDialogCollectionLabel = label_of(&group)
        ),
    )
    .description(t!(
        "Select the variants you want to remove. You can restore them by importing the extension again."
    ))
    .width(520.0)
    .fit()
    .open(true)
    .on_close(|state: &mut AppState| state.theme_remove = None)
    .child(body)
    .build(kit, overlays);
    true
}

impl AppState {
    pub(crate) fn remove_themes_selected(&mut self) {
        self.theme_remove = None;
        let ids: Vec<String> = std::mem::take(&mut self.extra.theme_remove_sel)
            .into_iter()
            .collect();
        if ids.is_empty() {
            return;
        }
        let client = self.client.clone();
        self.ask_then(
            async move { crate::client_calls::theme_calls::remove(&client, ids).await },
            |state, result| {
                if let Err(e) = result {
                    state.toast(
                        t!("Couldn\u{2019}t remove theme"),
                        Some(e),
                        true,
                        ochre_wire::source_control::Cta::None,
                    );
                }
            },
        );
    }
}
