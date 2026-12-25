//! T3's Settings → Appearance → Interface rows beyond contrast and width (`AppearanceSettingsPanel`):
//! glass opacity, effort display, and the Advanced fold with panel animations and composer
//! context; each row's reset button shows only while its value differs from the default.

use crate::fields::SelectBox as _;
use ochre_i18n::{Msg, jsx, msg, t};
use ochre_wire::settings::{Appearance, EffortDisplay, HtmlPreviewWidth};
use rune::{Color, El, Tx, col, el, row, text};
use rune_kit::{Kit, Slider};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::motion::Switch;
use crate::settings_view::settings_row;

/// T3's `SettingResetButton`: shown only when the value is not the default.
pub(crate) fn reset_button(
    show: bool,
    label: impl Into<String>,
    kit: &Kit,
    reset: impl Fn(&mut Appearance) + 'static,
) -> Option<El> {
    show.then(|| {
        row()
            .role("button")
            .label(label)
            .help(t!("Reset to default"))
            .focusable(true)
            .size(tap(24.0), tap(24.0))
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
    let default = state.defaults.appearance.glass_opacity;
    let control = row()
        .gap(8.0)
        .center_y()
        .children(reset_button(
            v != default,
            t!("Reset glass opacity to default"),
            kit,
            move |a| {
                a.glass_opacity = default;
            },
        ))
        .child(pill(kit, format!("{v}%"), 48.0))
        .child(
            Slider::new("appearance-glass", f32::from(v))
                .range(40.0..=100.0)
                .step(5.0)
                .label(t!("Glass opacity"))
                .hide_label()
                .width(208.0)
                .on_change(|state: &mut AppState, value, done| {
                    state.set_appearance(done, |a| a.glass_opacity = value.round() as u8)
                })
                .build(kit),
        );
    settings_row(
        kit,
        &t!("Glass opacity"),
        Some(&t!(
            "Higher values make the composer and the thread details card more solid."
        )),
        control,
    )
}

/// Ochre's own: the icon on the taskbar, or the browser tab's, in the theme's accent.
pub(crate) fn app_icon_row(state: &AppState, kit: &Kit) -> El {
    let on = state.settings.appearance.themed_app_icon;
    let default = state.defaults.appearance.themed_app_icon;
    settings_row(
        kit,
        &t!("Match the app icon to the theme"),
        Some(&t!(
            "Draw the icon on the taskbar, or on the browser tab, in the theme's accent color."
        )),
        row()
            .gap(8.0)
            .center_y()
            .children(reset_button(
                on != default,
                t!("Reset the app icon setting to default"),
                kit,
                move |a| a.themed_app_icon = default,
            ))
            .child(
                Switch::new(on)
                    .web()
                    .label(t!("Match the app icon to the theme"))
                    .hide_label()
                    .on_toggle(|state: &mut AppState| {
                        state.set_appearance(true, |a| a.themed_app_icon = !a.themed_app_icon)
                    })
                    .build(kit)
                    .key("appearance-app-icon"),
            ),
    )
}

pub(crate) fn effort_row(state: &AppState, kit: &Kit) -> El {
    let current = state.settings.appearance.effort_display;
    let default = state.defaults.appearance.effort_display;
    let items = vec![
        ("word".to_owned(), t!("Word (default)")),
        (
            "bars".to_owned(),
            t!("Bars", context = "show effort as bars"),
        ),
    ];
    let shown = if current == EffortDisplay::Bars {
        t!("Bars", context = "show effort as bars")
    } else {
        t!("Word", context = "show effort as a word")
    };
    let selected = if current == EffortDisplay::Bars {
        "bars"
    } else {
        "word"
    };
    let select = row()
        .key("appearance-effort-display")
        .role("button")
        .label(t!("Effort display"))
        .focusable(true)
        .w(160.0)
        .h(tap(28.0))
        .px(10.0)
        .gap(6.0)
        .center_y()
        .select_box(kit)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            state.show_menu(
                tx,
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
        &t!("Effort display"),
        Some(&t!(
            "Show reasoning effort in the composer as its name, such as High, or as bars."
        )),
        row()
            .gap(8.0)
            .center_y()
            .children(reset_button(
                current != default,
                t!("Reset effort display to default"),
                kit,
                move |a| a.effort_display = default,
            ))
            .child(select),
    )
}

/// T3's HTML preview width row: how far an HTML reply may grow past the chat column.
pub(crate) fn html_preview_width_row(state: &AppState, kit: &Kit) -> El {
    let current = state.settings.appearance.html_preview_width;
    let default = state.defaults.appearance.html_preview_width;
    let items = vec![
        ("chat".to_owned(), t!("Match chat (default)")),
        ("wide".to_owned(), t!("Wide")),
        ("full".to_owned(), t!("Full", context = "chat width")),
    ];
    let (selected, shown) = match current {
        HtmlPreviewWidth::Chat => ("chat", t!("Match chat", context = "HTML preview width")),
        HtmlPreviewWidth::Wide => ("wide", t!("Wide")),
        HtmlPreviewWidth::Full => ("full", t!("Full", context = "chat width")),
    };
    let select = row()
        .key("appearance-html-preview-width")
        .role("button")
        .label(t!("HTML preview width"))
        .focusable(true)
        .w(160.0)
        .h(tap(28.0))
        .px(10.0)
        .gap(6.0)
        .center_y()
        .select_box(kit)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            state.show_menu(
                tx,
                rune::PopupMenu::picker(items.clone(), selected),
                "appearance-html-preview-width",
                |state: &mut AppState, picked, _| {
                    let width = match picked {
                        Some("wide") => HtmlPreviewWidth::Wide,
                        Some("full") => HtmlPreviewWidth::Full,
                        Some(_) => HtmlPreviewWidth::Chat,
                        None => return,
                    };
                    state.set_appearance(true, |a| a.html_preview_width = width);
                },
            );
        })
        .child(text(shown).font(kit.ty.ui).color(kit.c.text_base).grow(1.0))
        .child(rune::icon(&icons::CHEVRON_DOWN, 12.0).color(kit.c.icon_faint));
    settings_row(
        kit,
        &t!("HTML preview width"),
        Some(&t!(
            "Let HTML previews in a chat grow wider than its messages, which stay centered."
        )),
        row()
            .gap(8.0)
            .center_y()
            .children(reset_button(
                current != default,
                t!("Reset HTML preview width to default"),
                kit,
                move |a| a.html_preview_width = default,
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
            .label(t!("Advanced"))
            .focusable(true)
            .w_full()
            .min_h(tap(40.0))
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
                text(t!("Advanced"))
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
            e.animated_changes()
                .animate_layout()
                .motion(rune::Spring::new(ms / 1000.0, 0.0))
        } else {
            e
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
            .label(t!("Replay panel animation preview"))
            .focusable(true)
            .w(112.0)
            .h(tap(40.0))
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
    let default = state.defaults.appearance.panel_animation_ms;
    let control = row()
        .gap(8.0)
        .center_y()
        .children(reset_button(
            v != default,
            t!("Reset panel animations to default"),
            kit,
            move |a| {
                a.panel_animation_ms = default;
            },
        ))
        .child(preview(state, kit))
        .child(pill(kit, format!("{v} ms"), 64.0))
        .child(
            Slider::new("appearance-panel-animations", f32::from(v))
                .range(0.0..=400.0)
                .step(25.0)
                .label(t!("Panel animation duration"))
                .hide_label()
                .width(160.0)
                .on_change(|state: &mut AppState, value, done| {
                    state.set_appearance(done, |a| a.panel_animation_ms = value.round() as u16)
                })
                .build(kit),
        );
    settings_row(
        kit,
        &t!("Panel animations"),
        Some(&t!("Set how fast panels open and close.")),
        control,
    )
}

fn composer_context_row(state: &AppState, kit: &Kit) -> El {
    let on = state.settings.appearance.composer_context;
    let default = state.defaults.appearance.composer_context;
    settings_row(
        kit,
        &t!("Composer context"),
        Some(&t!(
            "Keep branch and worktree controls below the composer after a thread starts."
        )),
        row()
            .gap(8.0)
            .center_y()
            .children(reset_button(
                on != default,
                t!("Reset composer context to default"),
                kit,
                move |a| {
                    a.composer_context = default;
                },
            ))
            .child(
                Switch::new(on)
                    .web()
                    .label(t!("Keep composer context visible in active threads"))
                    .hide_label()
                    .on_toggle(|state: &mut AppState| {
                        state.set_appearance(true, |a| a.composer_context = !a.composer_context)
                    })
                    .build(kit)
                    .key("appearance-composer-context"),
            ),
    )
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

// ---- Typography (T3's `TypographySettings`) ----

/// One font row's settings: which family field, and its size's range.
#[derive(Clone, Copy)]
struct FontRow {
    slot: usize,
    title: Msg,
    description: Msg,
    reset: Msg,
    min: u8,
    max: u8,
}

const INTERFACE: FontRow = FontRow {
    slot: 0,
    title: msg!("Interface font"),
    description: msg!("Everything outside code blocks and the terminal."),
    reset: msg!("Reset interface font to default"),
    min: 12,
    max: 20,
};
const PROMPT: FontRow = FontRow {
    slot: 1,
    title: msg!("Prompt font"),
    description: msg!("Only the box you write prompts in. Mono works well here."),
    reset: msg!("Reset prompt font to default"),
    min: 12,
    max: 20,
};
const CODE: FontRow = FontRow {
    slot: 2,
    title: msg!("Code font"),
    description: msg!("Code blocks, diffs, and file previews."),
    reset: msg!("Reset code font to default"),
    min: 10,
    max: 18,
};
const MONOSPACE: FontRow = FontRow {
    title: msg!("Monospace font"),
    description: msg!("Code blocks, diffs, file previews, and the terminal."),
    reset: msg!("Reset monospace font to default"),
    ..CODE
};
const TERMINAL: FontRow = FontRow {
    slot: 3,
    title: msg!("Terminal font"),
    description: msg!("Terminal output, independent from code blocks and diffs."),
    reset: msg!("Reset terminal font to default"),
    min: 8,
    max: 20,
};

fn family_of(t: &ochre_wire::settings::Typography, slot: usize) -> &str {
    match slot {
        0 => &t.interface_font,
        1 => &t.prompt_font,
        2 => &t.code_font,
        _ => &t.terminal_font,
    }
}

fn family_mut(t: &mut ochre_wire::settings::Typography, slot: usize) -> &mut String {
    match slot {
        0 => &mut t.interface_font,
        1 => &mut t.prompt_font,
        2 => &mut t.code_font,
        _ => &mut t.terminal_font,
    }
}

fn size_of(t: &mut ochre_wire::settings::Typography, slot: usize) -> &mut u8 {
    match slot {
        0 => &mut t.interface_size,
        1 => &mut t.prompt_size,
        2 => &mut t.code_size,
        _ => &mut t.terminal_size,
    }
}

/// The font families installed on this computer (T3's `queryInstalledFontFamilies`), sorted and
/// listed once.
fn installed_fonts() -> &'static [String] {
    static FAMILIES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    FAMILIES.get_or_init(|| {
        let mut collection = fontique::Collection::new(fontique::CollectionOptions {
            shared: false,
            system_fonts: true,
        });
        let mut names: Vec<String> = collection
            .family_names()
            // Dot-prefixed faces are the system's own and often refuse to draw in an app.
            .filter(|n| !n.starts_with('.'))
            .map(str::to_owned)
            .collect();
        names.sort_by_key(|n| n.to_lowercase());
        names.dedup();
        names
    })
}

/// The chevron that opens the installed families, with a search (T3's `FontFamilyPicker`).
fn font_picker(state: &AppState, kit: &Kit, f: FontRow, overlays: &mut Vec<El>) -> El {
    let slot = f.slot;
    let default = if slot == 0 || slot == 1 {
        t!("System default")
    } else {
        t!("System monospace")
    };
    let mut options = vec![rune_kit::ComboboxOption::new("", default)];
    if state.font_pickers[slot].is_open() {
        options.extend(
            installed_fonts()
                .iter()
                .map(|n| rune_kit::ComboboxOption::new(n.clone(), n.clone())),
        );
    }
    let current = family_of(&state.settings.appearance.typography, slot).to_owned();
    let trigger = el()
        .key(format!("appearance-font-pick-{slot}"))
        .role("button")
        .label(t!("Choose an installed font"))
        .help(t!("Choose an installed font"))
        .focusable(true)
        .size(tap(28.0), tap(28.0))
        .center()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .child(rune::icon(&icons::CHEVRON_DOWN, 14.0).color(kit.c.icon_muted));
    rune_kit::Combobox::new(
        format!("appearance-font-combo-{slot}"),
        &state.font_pickers[slot],
        &options,
        move |state: &mut AppState| &mut state.font_pickers[slot],
    )
    .label(t!("Choose an installed font"))
    .search_placeholder(t!("Search fonts\u{2026}"))
    .empty_message(jsx!("No fonts found."))
    .current(Some(current.as_str()))
    .width(280.0)
    .max_height(280.0)
    .trigger(trigger)
    .on_choose(move |state: &mut AppState, family: &str, _tx| {
        state.font_edits[slot].replace_text(family);
        state.font_edit_at = None;
        state.commit_font(slot);
    })
    .build(kit, overlays)
}

fn font_row(state: &AppState, kit: &Kit, f: FontRow, overlays: &mut Vec<El>) -> El {
    let t = &state.settings.appearance.typography;
    let size = *size_of(&mut t.clone(), f.slot);
    let mut defaults = state.defaults.appearance.typography.clone();
    let default_size = *size_of(&mut defaults, f.slot);
    let default_family = std::mem::take(family_mut(&mut defaults, f.slot));
    let changed = family_of(t, f.slot) != default_family || size != default_size;
    let slot = f.slot;
    let family = crate::broadcast::TextInput::new(&state.font_edits[slot])
        .label(t!("{title} family", title = f.title.text()))
        .placeholder(if slot == 0 || slot == 1 {
            t!("System default")
        } else {
            t!("System monospace")
        })
        .width(Some(176.0))
        .on_edit(move |state: &mut AppState| &mut state.font_edits[slot])
        .on_change(move |state: &mut AppState, _| {
            state.font_edit_at = Some((slot, state.clock));
        })
        .on_submit(move |state: &mut AppState, _| {
            state.font_edit_at = None;
            state.commit_font(slot);
        })
        .build(kit)
        .key(format!("appearance-font-{slot}"));
    let items: Vec<(String, String)> = (f.min..=f.max)
        .map(|n| (n.to_string(), format!("{n} px")))
        .collect();
    let anchor = format!("appearance-font-size-{slot}");
    let anchor2 = anchor.clone();
    let current = size.to_string();
    let size_select = row()
        .key(anchor)
        .role("button")
        .label(match slot {
            0 => t!("Interface font size"),
            1 => t!("Prompt font size"),
            2 => t!("Code font size"),
            _ => t!("Terminal font size"),
        })
        .focusable(true)
        .w(88.0)
        .h(tap(28.0))
        .px(10.0)
        .gap(6.0)
        .center_y()
        .select_box(kit)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            state.show_menu(
                tx,
                rune::PopupMenu::picker(items.clone(), &current),
                anchor2.clone(),
                move |state: &mut AppState, picked, _| {
                    if let Some(n) = picked.and_then(|p| p.parse::<u8>().ok()) {
                        state.set_appearance(true, |a| *size_of(&mut a.typography, slot) = n);
                    }
                },
            );
        })
        .child(
            text(format!("{size} px"))
                .font(kit.ty.ui)
                .color(kit.c.text_base)
                .grow(1.0),
        )
        .child(rune::icon(&icons::CHEVRON_DOWN, 12.0).color(kit.c.icon_faint));
    let control = row()
        .gap(8.0)
        .center_y()
        .children(reset_button(changed, f.reset.text(), kit, move |a| {
            *size_of(&mut a.typography, slot) = default_size;
            family_mut(&mut a.typography, slot).clone_from(&default_family);
        }))
        .child(family)
        .child(font_picker(state, kit, f, overlays))
        .child(size_select);
    col()
        .w_full()
        .child(settings_row(
            kit,
            &f.title.text(),
            Some(&f.description.text()),
            control,
        ))
        .child(preview_line(state, kit, f))
}

/// A sample in the row's font and size (T3's font previews).
fn preview_line(state: &AppState, kit: &Kit, f: FontRow) -> El {
    let t = &state.settings.appearance.typography;
    let style = match f.slot {
        0 => kit.ty.ui,
        1 => crate::theme::prompt_kit(kit, t).ty.ui,
        2 => kit.ty.mono,
        _ => crate::theme::terminal_style(kit, t),
    };
    let sample = match f.slot {
        0 | 1 => t!("The quick brown fox jumps over the lazy dog."),
        2 => "fn main() { println!(\"0O 1lI {} []\", 42); }".to_owned(),
        _ => "$ cargo test --workspace".to_owned(),
    };
    row()
        .w_full()
        .px(16.0)
        .pb(10.0)
        .child(text(sample).font(style).color(kit.c.text_muted))
}

pub(crate) fn typography_section(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> Vec<El> {
    let t = &state.settings.appearance.typography;
    let mut rows = vec![font_row(state, kit, INTERFACE, overlays)];
    if t.separate_fonts {
        rows.push(font_row(state, kit, PROMPT, overlays));
        rows.push(font_row(state, kit, CODE, overlays));
        rows.push(font_row(state, kit, TERMINAL, overlays));
    } else {
        rows.push(font_row(state, kit, MONOSPACE, overlays));
    }
    let wrap = t.word_wrap;
    let default = state.defaults.appearance.typography.word_wrap;
    rows.push(settings_row(
        kit,
        &t!("Word wrap"),
        Some(&t!(
            "Wrap long lines in code blocks, diffs, and file previews by default."
        )),
        row()
            .gap(8.0)
            .center_y()
            .children(reset_button(
                wrap != default,
                t!("Reset word wrapping to default"),
                kit,
                move |a| {
                    a.typography.word_wrap = default;
                },
            ))
            .child(
                Switch::new(wrap)
                    .web()
                    .label(t!("Wrap code, diffs, and file previews by default"))
                    .hide_label()
                    .on_toggle(|state: &mut AppState| {
                        state.set_appearance(true, |a| {
                            a.typography.word_wrap = !a.typography.word_wrap
                        })
                    })
                    .build(kit)
                    .key("appearance-word-wrap"),
            ),
    ));
    let open = state.expanded.contains("typography-advanced");
    let mut fold = col().w_full().child(
        row()
            .key("typography-advanced")
            .role("button")
            .label(t!("Advanced"))
            .focusable(true)
            .w_full()
            .min_h(tap(40.0))
            .px(16.0)
            .gap(6.0)
            .center_y()
            .on_press(|state: &mut AppState| {
                if !state.expanded.remove("typography-advanced") {
                    state.expanded.insert("typography-advanced".into());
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
                text(t!("Advanced"))
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_muted),
            ),
    );
    if open {
        fold = fold.child(settings_row(
            kit,
            &t!("Separate fonts"),
            Some(&t!(
                "Set the prompt, code, and terminal fonts separately instead of one monospace font."
            )),
            Switch::new(t.separate_fonts)
                .web()
                .label(t!("Separate fonts"))
                .hide_label()
                .on_toggle(|state: &mut AppState| {
                    state.set_appearance(true, |a| {
                        a.typography.separate_fonts = !a.typography.separate_fonts
                    })
                })
                .build(kit)
                .key("appearance-separate-fonts"),
        ));
    }
    rows.push(fold);
    rows
}

impl AppState {
    /// The family fields, from settings (when Settings opens).
    pub(crate) fn seed_font_edits(&mut self) {
        let t = &self.settings.appearance.typography;
        self.font_edits = [
            crate::app::seeded_edit(Some(&t.interface_font)),
            crate::app::seeded_edit(Some(&t.prompt_font)),
            crate::app::seeded_edit(Some(&t.code_font)),
            crate::app::seeded_edit(Some(&t.terminal_font)),
        ];
    }

    /// A typed family, saved (an empty one is the default).
    pub(crate) fn commit_font(&mut self, slot: usize) {
        let value = self.font_edits[slot]
            .text
            .trim()
            .chars()
            .take(200)
            .collect::<String>();
        self.set_appearance(true, |a| match slot {
            0 => a.typography.interface_font = value,
            1 => a.typography.prompt_font = value,
            2 => a.typography.code_font = value,
            _ => a.typography.terminal_font = value,
        });
    }
}
