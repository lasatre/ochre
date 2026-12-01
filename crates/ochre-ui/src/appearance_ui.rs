//! T3's Settings → Appearance → Interface rows beyond contrast and width (`AppearanceSettingsPanel`):
//! glass opacity, effort display, and the Advanced fold with panel animations and composer
//! context; each row's reset button shows only while its value differs from the default.

use ochre_engine::settings::{Appearance, EffortDisplay};
use rune::{Color, El, Tx, col, el, row, text};
use rune_kit::{Kit, Slider, Switch};

use crate::app::AppState;
use crate::icons;
use crate::settings_view::settings_row;

/// T3's `SettingResetButton`: shown only when the value is not the default.
pub(crate) fn reset_button(
    show: bool,
    label: &'static str,
    kit: &Kit,
    reset: impl Fn(&mut Appearance) + 'static,
) -> Option<El> {
    show.then(|| {
        row()
            .role("button")
            .label(label)
            .help("Reset to default")
            .focusable(true)
            .size(24.0, 24.0)
            .center()
            .radius(kit.radius.md)
            .hover(kit.c.hover)
            .on_press(move |state: &mut AppState| state.set_appearance(true, &reset))
            .child(rune::icon(&icons::UNDO, 12.0).color(kit.c.icon_muted))
    })
}

fn pill(kit: &Kit, value: String, min_w: f32) -> El {
    el().min_w(min_w)
        .px(8.0)
        .py(4.0)
        .center()
        .radius(kit.radius.md)
        .fill(kit.c.layer_03)
        .child(text(value).font(kit.ty.mono).color(kit.c.text_base))
}

pub(crate) fn glass_row(state: &AppState, kit: &Kit) -> El {
    let a = &state.settings.appearance;
    let v = a.glass_opacity;
    let control = row()
        .gap(8.0)
        .center_y()
        .children(reset_button(
            v != 80,
            "Reset glass opacity to default",
            kit,
            |a| {
                a.glass_opacity = 80;
            },
        ))
        .child(pill(kit, format!("{v}%"), 48.0))
        .child(
            Slider::new("appearance-glass", f32::from(v))
                .range(40.0..=100.0)
                .step(5.0)
                .label("Glass opacity")
                .hide_label()
                .width(208.0)
                .on_change(|state: &mut AppState, value, done| {
                    state.set_appearance(done, |a| a.glass_opacity = value.round() as u8)
                })
                .build(kit),
        );
    settings_row(
        kit,
        "Glass opacity",
        Some("Higher values make menus, dialogs, and the composer more solid."),
        control,
    )
}

pub(crate) fn effort_row(state: &AppState, kit: &Kit) -> El {
    let current = state.settings.appearance.effort_display;
    let items = vec![
        ("word".to_owned(), "Word (default)".to_owned()),
        ("bars".to_owned(), "Bars".to_owned()),
    ];
    let shown = if current == EffortDisplay::Bars {
        "Bars"
    } else {
        "Word"
    };
    let selected = if current == EffortDisplay::Bars {
        "bars"
    } else {
        "word"
    };
    let select = row()
        .key("appearance-effort-display")
        .role("button")
        .label("Effort display")
        .focusable(true)
        .w(160.0)
        .h(28.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(kit.radius.md)
        .fill(kit.c.layer_01)
        .border(1.0, kit.c.border_strong)
        .hover(kit.c.hover)
        .on_press_tx(move |_: &mut AppState, tx: &mut Tx| {
            tx.popup_menu(
                rune::PopupMenu::picker(items.clone(), selected),
                "appearance-effort-display",
                |state: &mut AppState, picked, _| {
                    let d = match picked {
                        Some("bars") => EffortDisplay::Bars,
                        Some(_) => EffortDisplay::Word,
                        None => return,
                    };
                    state.set_appearance(true, |a| a.effort_display = d);
                },
            );
        })
        .child(text(shown).font(kit.ty.ui).color(kit.c.text_base).grow(1.0))
        .child(rune::icon(&icons::CHEVRON_DOWN, 12.0).color(kit.c.icon_faint));
    settings_row(
        kit,
        "Effort display",
        Some("Show reasoning effort in the composer as its name, such as High, or as bars."),
        row()
            .gap(8.0)
            .center_y()
            .children(reset_button(
                current != EffortDisplay::Word,
                "Reset effort display to default",
                kit,
                |a| a.effort_display = EffortDisplay::Word,
            ))
            .child(select),
    )
}

/// T3's `AdvancedSettings` fold at the foot of the Interface card.
pub(crate) fn advanced(state: &AppState, kit: &Kit) -> El {
    let open = state.expanded.contains("appearance-advanced");
    let mut fold = col().w_full().child(
        row()
            .key("appearance-advanced")
            .role("button")
            .label("Advanced")
            .focusable(true)
            .w_full()
            .min_h(40.0)
            .px(16.0)
            .gap(6.0)
            .center_y()
            .on_press(|state: &mut AppState| {
                if !state.expanded.remove("appearance-advanced") {
                    state.expanded.insert("appearance-advanced".into());
                }
            })
            .child(
                rune::icon(
                    if open {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    14.0,
                )
                .color(kit.c.icon_muted),
            )
            .child(
                text("Advanced")
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_muted),
            ),
    );
    if open {
        fold = fold
            .child(panel_animations_row(state, kit))
            .child(composer_context_row(state, kit));
    }
    fold
}

/// T3's `PanelAnimationsPreview`: a little window whose side panels and drawer open and close
/// at the chosen speed when pressed.
fn preview(state: &AppState, kit: &Kit) -> El {
    let ms = f32::from(state.settings.appearance.panel_animation_ms);
    let open = !state.expanded.contains("panel-preview-closed");
    let motion = |e: El| {
        if ms > 0.0 {
            e.animate_layout().transition_motion(
                rune::Curve::tween(ms / 1000.0, rune::Easing::EASE_OUT),
                rune::Curve::tween(ms / 1000.0, rune::Easing::EASE_OUT),
            )
        } else {
            e.instant_changes()
        }
    };
    let line = |w: f32, a: f32| {
        el().h(2.0)
            .w(56.0 * w)
            .radius(1.0)
            .fill(kit.c.text_muted.alpha(a))
    };
    let middle = col()
        .grow(1.0)
        .gap(4.0)
        .pt(4.0)
        .px(4.0)
        .child(line(1.0, 0.25))
        .child(line(0.8, 0.20))
        .child(line(0.6, 0.15))
        .child(el().grow(1.0))
        .child(
            el().w_full()
                .h(if open { 8.0 } else { 0.0 })
                .fill(kit.c.text_base.alpha(0.05))
                .border_sides(
                    [if open { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0],
                    kit.c.border_muted,
                ),
        );
    motion(
        row()
            .key("panel-preview")
            .role("button")
            .label("Replay panel animation preview")
            .focusable(true)
            .w(112.0)
            .h(40.0)
            .padding(4.0)
            .gap(2.0)
            .radius(kit.radius.lg)
            .border(1.0, kit.c.border_muted)
            .fill(kit.c.bg_base)
            .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                tx.animated();
                if !state.expanded.remove("panel-preview-closed") {
                    state.expanded.insert("panel-preview-closed".into());
                }
            })
            .child(
                el().w(if open { 16.0 } else { 0.0 })
                    .h_full()
                    .radius(kit.radius.md)
                    .fill(kit.c.layer_02),
            )
            .child(middle)
            .child(
                el().w(if open { 20.0 } else { 0.0 })
                    .h_full()
                    .radius(kit.radius.md)
                    .fill(kit.c.layer_03),
            ),
    )
}

fn panel_animations_row(state: &AppState, kit: &Kit) -> El {
    let v = state.settings.appearance.panel_animation_ms;
    let control = row()
        .gap(8.0)
        .center_y()
        .children(reset_button(
            v != 0,
            "Reset panel animations to default",
            kit,
            |a| {
                a.panel_animation_ms = 0;
            },
        ))
        .child(preview(state, kit))
        .child(pill(kit, format!("{v} ms"), 64.0))
        .child(
            Slider::new("appearance-panel-animations", f32::from(v))
                .range(0.0..=400.0)
                .step(25.0)
                .label("Panel animation duration")
                .hide_label()
                .width(160.0)
                .on_change(|state: &mut AppState, value, done| {
                    state.set_appearance(done, |a| a.panel_animation_ms = value.round() as u16)
                })
                .build(kit),
        );
    settings_row(
        kit,
        "Panel animations",
        Some("Set how fast panels open and close."),
        control,
    )
}

fn composer_context_row(state: &AppState, kit: &Kit) -> El {
    let on = state.settings.appearance.composer_context;
    settings_row(
        kit,
        "Composer context",
        Some("Keep branch and worktree controls below the composer after a thread starts."),
        row()
            .gap(8.0)
            .center_y()
            .children(reset_button(
                on,
                "Reset composer context to default",
                kit,
                |a| {
                    a.composer_context = false;
                },
            ))
            .child(
                Switch::new(on)
                    .web()
                    .label("Keep composer context visible in active threads")
                    .hide_label()
                    .on_toggle(|state: &mut AppState| {
                        state.set_appearance(true, |a| a.composer_context = !a.composer_context)
                    })
                    .build(kit)
                    .key("appearance-composer-context"),
            ),
    )
}

/// T3's panel animations: a panel opens and closes over the chosen time, sliding from its
/// edge (eased out); at 0 it lands at once, T3's default. The system's Reduce Motion wins.
pub(crate) fn panel_motion(panel: El, state: &AppState, edge: rune::Edge) -> El {
    let ms = f32::from(state.settings.appearance.panel_animation_ms.min(400));
    if ms <= 0.0 {
        return panel.transition(rune::Transition::none());
    }
    let curve = || rune::Curve::tween(ms / 1000.0, rune::Easing::EASE_OUT);
    panel
        .transition(rune::Transition::move_edge(edge))
        .transition_motion(curve(), curve())
}

/// T3's `EffortGlyph`: rising bars for the levels of a reasoning select, the current one and
/// those below it filled. `None` where T3 shows the word (a special level, or too few levels).
pub(crate) fn effort_bars(levels: &[String], current: &str, color: Color) -> Option<El> {
    const WORDS: [&str; 5] = ["ultracode", "max", "default", "ultra", "ultrathink"];
    if WORDS.contains(&current) {
        return None;
    }
    let off = |l: &str| matches!(l, "off" | "none");
    let mut ordinary: Vec<&str> = levels
        .iter()
        .map(String::as_str)
        .filter(|l| !WORDS.contains(l))
        .collect();
    // Agents that list high to low end with their off level.
    if ordinary.last().is_some_and(|l| off(l)) {
        ordinary.reverse();
    }
    let has_off = ordinary.iter().any(|l| off(l));
    let bars: Vec<&str> = ordinary.into_iter().filter(|l| !off(l)).collect();
    if !(2..=7).contains(&(bars.len() + usize::from(has_off))) || bars.is_empty() {
        return None;
    }
    let filled = if off(current) {
        0
    } else {
        bars.iter().position(|l| *l == current)? + 1
    };
    let count = bars.len();
    let height = 14.0f32;
    let max_bar = height - 2.0;
    let step = ((max_bar / 2.0 / (count.saturating_sub(1)).max(1) as f32).round()).max(1.0);
    let width = 4.0 * count as f32 - 2.0;
    Some(
        rune::canvas_with(move |_, _| {
            let mut s = rune::shape::Shape::new();
            for i in 0..count {
                let h = max_bar - (count - 1 - i) as f32 * step;
                let c = if i < filled { color } else { color.alpha(0.4) };
                s = s.rect([i as f32 * 4.0, height - 2.0 - h, 2.0, h], c);
            }
            s
        })
        .w(width)
        .h(height)
        .role("img"),
    )
}
