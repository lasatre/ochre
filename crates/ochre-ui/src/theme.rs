//! Themes (the engine's built-ins from T3's `themePalettes.ts`, and the user's own) mapped onto rune-kit's tokens the way T3's `index.css` maps theme
//! roles onto its CSS variables.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock, RwLock};

use ochre_wire::settings::{Appearance, ColorScheme};
use rune::{Color, TextStyle, color::hex, oklch, oklcha};
use rune_kit::{Kit, Radius, StateColors};

pub(crate) fn color(value: &str) -> Color {
    hex(value).unwrap_or(Color::BLACK)
}

/// A theme color as T3 writes it: `#rrggbb` or `oklch(l c h)`.
fn parse(value: &str) -> Option<Color> {
    if let Some(inner) = value
        .strip_prefix("oklch(")
        .and_then(|v| v.strip_suffix(')'))
    {
        let mut parts = inner.split_whitespace().map(str::parse::<f32>);
        let (Some(Ok(l)), Some(Ok(c)), Some(Ok(h))) = (parts.next(), parts.next(), parts.next())
        else {
            return None;
        };
        return Some(oklch(l, c, h));
    }
    hex(value)
}

pub(crate) struct Theme {
    pub(crate) id: String,
    pub(crate) label: String,
    /// A theme with one appearance repeats it in the other.
    pub(crate) light: Roles,
    pub(crate) dark: Roles,
    pub(crate) has_light: bool,
    pub(crate) has_dark: bool,
    /// The user's own theme, as the engine keeps it.
    pub(crate) custom: Option<Engine>,
}

pub(crate) type Engine = ochre_wire::themes::Theme;

/// One appearance of a theme: T3's color roles (`canvas`, `sidebarRowActive`, ...).
#[derive(Clone)]
pub(crate) struct Roles(Arc<BTreeMap<String, Color>>);

impl Roles {
    pub(crate) fn get(&self, role: &str) -> Color {
        self.0.get(role).copied().unwrap_or(Color::BLACK)
    }

    pub(crate) fn of(colors: &ochre_wire::themes::Colors) -> Roles {
        Roles(Arc::new(
            colors
                .iter()
                .filter_map(|(k, v)| {
                    let c = parse(v).or_else(|| {
                        let p = ochre_wire::themes::palette::parse(v)?;
                        Some(oklcha(
                            p.color.l as f32,
                            p.color.c as f32,
                            p.color.h as f32,
                            p.alpha as f32,
                        ))
                    })?;
                    Some((k.clone(), c))
                })
                .collect(),
        ))
    }
}

/// A built-in theme's name. The rest are names of their own, the same in every language.
pub(crate) fn name(t: &Theme) -> String {
    if t.id == "neutral" {
        ochre_i18n::t!("Neutral", context = "color theme name")
    } else {
        t.label.clone()
    }
}

fn convert(t: &Engine) -> Theme {
    use ochre_wire::themes::Mode;
    let light = t.colors_for(Mode::Light);
    let dark = t.colors_for(Mode::Dark);
    let either = |c: Option<&ochre_wire::themes::Colors>| Roles::of(c.unwrap_or(&t.colors));
    Theme {
        id: t.id.clone(),
        label: t.label.clone(),
        light: either(light),
        dark: either(dark),
        has_light: light.is_some(),
        has_dark: dark.is_some(),
        custom: (!t.built_in).then(|| t.clone()),
    }
}

type List = Arc<Vec<Arc<Theme>>>;

fn list() -> &'static RwLock<List> {
    static LIST: OnceLock<RwLock<List>> = OnceLock::new();
    LIST.get_or_init(|| {
        RwLock::new(Arc::new(
            ochre_wire::themes::built_in()
                .iter()
                .map(|t| Arc::new(convert(t)))
                .collect(),
        ))
    })
}

/// Every theme: the built-ins, then the user's own.
pub(crate) fn themes() -> List {
    list().read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Takes in the user's themes (at start and when they change).
pub(crate) fn set_custom(custom: &[Engine]) {
    let all = ochre_wire::themes::built_in()
        .iter()
        .chain(custom)
        .map(|t| Arc::new(convert(t)))
        .collect();
    *list().write().unwrap_or_else(|e| e.into_inner()) = Arc::new(all);
}

fn preview_slot() -> &'static RwLock<Option<(bool, Roles)>> {
    static PREVIEW: OnceLock<RwLock<Option<(bool, Roles)>>> = OnceLock::new();
    PREVIEW.get_or_init(|| RwLock::new(None))
}

/// T3's theme editor preview: the whole app painted with a draft (dark, colors) until cleared.
pub(crate) fn set_preview(preview: Option<(bool, Roles)>) {
    *preview_slot().write().unwrap_or_else(|e| e.into_inner()) = preview;
}

/// One half of a theme, for previews.
pub(crate) fn roles(id: &str, dark: bool) -> Roles {
    let t = theme(id);
    if dark {
        t.dark.clone()
    } else {
        t.light.clone()
    }
}

pub(crate) fn theme(id: &str) -> Arc<Theme> {
    let all = themes();
    let id = ochre_wire::themes::canonical_id(id);
    all.iter().find(|t| t.id == id).unwrap_or(&all[0]).clone()
}

/// The sidebar's own colors (T3's `--sidebar-*`).
#[derive(Clone)]
pub(crate) struct Side {
    pub(crate) bg: Color,
    pub(crate) fg: Color,
    pub(crate) muted: Color,
    pub(crate) row_hover: Color,
    pub(crate) row_active: Color,
    /// A row picked with Ctrl+click or Shift+click.
    pub(crate) row_selected: Color,
    pub(crate) border: Color,
    pub(crate) icon: Color,
    /// The line around the open row, which T3 draws in light themes only.
    pub(crate) ring: Option<Color>,
    /// A row that holds an unsent draft, at rest and hovered, and its pen.
    pub(crate) draft: [Color; 2],
    pub(crate) draft_pen: Color,
}

/// Everything the view needs to draw the chosen appearance.
#[derive(Clone)]
pub(crate) struct Look {
    pub(crate) kit: Kit,
    pub(crate) side: Side,
    /// T3's `--secondary-label`: project names, times, counts.
    pub(crate) secondary_label: Color,
    /// `--placeholder`, for [`crate::fields::begin`].
    pub(crate) placeholder: Color,
}

pub(crate) fn is_dark(appearance: &Appearance, system_dark: bool) -> bool {
    match appearance.color_scheme {
        ColorScheme::System => system_dark,
        ColorScheme::Light => false,
        ColorScheme::Dark => true,
    }
}

/// T3's contrast slider: below 100 text fades toward its background, above it moves toward
/// black/white (`appearanceContrast.ts`, `--contrast-*` in `index.css`).
struct Contrast {
    base: f32,
    boost: f32,
    target: Color,
}

impl Contrast {
    fn new(value: u16, dark: bool) -> Self {
        let value = f32::from(value.clamp(50, 200)) / 100.0;
        Self {
            base: value.min(1.0),
            boost: (value - 1.0).max(0.0),
            target: if dark { Color::WHITE } else { Color::BLACK },
        }
    }

    fn text(&self, fg: Color, bg: Color) -> Color {
        mix_oklab(mix_oklab(bg, fg, self.base), self.target, self.boost)
    }

    fn line(&self, line: Color, fg: Color) -> Color {
        line.alpha(line.a * self.base).mix(fg, self.boost / 4.0)
    }
}

pub(crate) fn mix_oklab(a: Color, b: Color, t: f32) -> Color {
    if t <= 0.0 {
        return a;
    }
    let (x, y) = (a.to_oklab(), b.to_oklab());
    Color::from_oklab(std::array::from_fn(|i| x[i] + (y[i] - x[i]) * t))
}

fn role(fg: Color, bg: Color) -> StateColors {
    StateColors {
        bg,
        fg,
        border: fg.alpha(0.24),
        icon: fg,
    }
}

/// The colors the window paints with: whether they are dark, and the theme's roles. `dark` asks
/// for an appearance (none: the one in force); a theme without it paints in its own (T3), and
/// the theme editor's draft replaces the theme while it is open, unless an appearance was asked
/// for.
fn applied(appearance: &Appearance, system_dark: bool, ask: Option<bool>) -> (bool, Roles) {
    let mut dark = ask.unwrap_or_else(|| is_dark(appearance, system_dark));
    let t = theme(if dark {
        &appearance.dark_theme
    } else {
        &appearance.light_theme
    });
    if dark && !t.has_dark || !dark && !t.has_light {
        dark = !dark;
    }
    let preview = match ask {
        Some(_) => None,
        None => preview_slot()
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone(),
    };
    match preview {
        Some((d, roles)) => (d, roles),
        None if dark => (dark, t.dark.clone()),
        None => (dark, t.light.clone()),
    }
}

/// WCAG's contrast of two opaque colors.
pub(crate) fn contrast(a: Color, b: Color) -> f32 {
    let (a, b) = (a.luminance() + 0.05, b.luminance() + 0.05);
    a.max(b) / a.min(b)
}

/// The accent the app icon takes, not the theme editor's draft; none in Ochre's own theme, whose
/// icon is the shipped one.
pub(crate) fn icon_accent(appearance: &Appearance, system_dark: bool) -> Option<Color> {
    let dark = is_dark(appearance, system_dark);
    let id = if dark {
        &appearance.dark_theme
    } else {
        &appearance.light_theme
    };
    if theme(id).id == "default" {
        return None;
    }
    Some(applied(appearance, system_dark, Some(dark)).1.get("accent"))
}

/// The color of links: T3's blue, but the accent in Ochre's own theme.
pub(crate) fn link(kit: &Kit) -> Color {
    static ACCENTS: OnceLock<[Color; 2]> = OnceLock::new();
    let accents =
        ACCENTS.get_or_init(|| [false, true].map(|dark| roles("default", dark).get("accent")));
    if kit.c.text_accent == accents[usize::from(kit.dark)] {
        kit.c.text_accent
    } else {
        kit.c.info.fg
    }
}

/// The theme an HTML page is shown in: what the window paints with now (or in the asked-for
/// appearance), with the contrast slider applied to the same roles as the window's own.
pub(crate) fn html_theme(
    appearance: &Appearance,
    system_dark: bool,
    ask: Option<bool>,
) -> ochre_wire::html_render::theme::Theme {
    let (dark, r) = applied(appearance, system_dark, ask);
    let k = Contrast::new(appearance.contrast, dark);
    let canvas = r.get("canvas");
    let text = k.text(r.get("text"), canvas);
    let css = |c: Color| {
        let hex = c.hex();
        if c.a >= 0.998 {
            hex[..7].to_owned()
        } else {
            hex
        }
    };
    let mut colors = ochre_wire::themes::Colors::new();
    for (role, color) in r.0.iter() {
        colors.insert(role.clone(), css(*color));
    }
    let adjusted = [
        ("text", text),
        ("mutedForeground", k.text(r.get("mutedForeground"), canvas)),
        ("border", k.line(r.get("border"), text)),
        ("input", k.line(r.get("input"), text)),
        ("accentSurface", k.line(r.get("accentSurface"), text)),
    ];
    for (role, color) in adjusted {
        colors.insert(role.to_owned(), css(color));
    }
    let fonts = &appearance.typography;
    ochre_page::html_render::theme::theme_with_fonts(
        &colors,
        dark,
        &fonts.interface_font,
        &fonts.code_font,
    )
}

pub(crate) fn look(appearance: &Appearance, system_dark: bool) -> Look {
    let (dark, r) = applied(appearance, system_dark, None);
    let r = &r;
    let k = Contrast::new(appearance.contrast, dark);

    let canvas = r.get("canvas");
    let surface = r.get("surface");
    let text = k.text(r.get("text"), canvas);
    let muted = k.text(r.get("mutedForeground"), canvas);
    let secondary_label = k.text(r.get("secondaryLabel"), canvas);
    let icon_muted = k.text(r.get("iconMuted"), canvas);
    let border = k.line(r.get("border"), text);
    let input = k.line(r.get("input"), text);
    let accent_surface = k.line(r.get("accentSurface"), text);
    let action = r.get("messageAction");
    let focus = r.get("focus");

    let mut kit = Kit::neutral(dark);
    crate::motion::set_kit(&mut kit);
    let mut flat_knob = false;
    let c = &mut kit.c;
    c.page = canvas;
    // T3's `.dialog-backdrop`: the background at 64% (dark) or 60% (light).
    c.scrim = canvas.alpha(if dark { 0.64 } else { 0.60 });
    c.bg_base = canvas;
    c.bg_deep = canvas;
    c.layer_01 = surface;
    c.layer_02 = r.get("messageSurface");
    c.layer_03 = accent_surface;
    c.layer_04 = border;
    c.bg_inverse = text;
    c.bg_contrast = text;
    c.bg_button_neutral = surface;
    c.bg_icon_button_contrast = action;
    c.bg_accent = action;
    c.submit_fg = r.get("messageActionForeground");
    c.submit_icon = c.submit_fg;
    // A white knob is lost on a light accent, whose own ink is dark.
    if contrast(c.knob_on, action) < 3.0 {
        c.knob_on = c.submit_fg;
        flat_knob = true;
    }
    c.text_base = text;
    c.text_muted = muted;
    c.text_faint = secondary_label;
    c.text_inverse = canvas;
    c.text_contrast = if dark { text } else { Color::WHITE };
    c.text_accent = r.get("accent");
    c.icon_base = text;
    c.icon_muted = icon_muted;
    c.icon_faint = icon_muted.alpha(0.72);
    c.icon_inverse = canvas;
    c.icon_contrast = c.text_contrast;
    c.icon_accent = c.text_accent;
    c.border_muted = border;
    c.border_base = border;
    c.border_strong = input;
    c.border_focus = focus;
    c.hover = accent_surface;
    c.pressed = mix_oklab(accent_surface, text, 0.06);
    c.success = role(
        color(if dark { "#34d399" } else { "#047857" }),
        color(if dark { "#34d399" } else { "#047857" }).alpha(0.10),
    );
    c.warning = role(r.get("warningForeground"), r.get("warningSurface"));
    c.danger = role(r.get("errorForeground"), r.get("errorSurface"));
    let info = color(if dark { "#60a5fa" } else { "#2563eb" });
    c.info = role(info, info.alpha(0.10));
    c.surface_base = surface;
    c.surface_weak = accent_surface;
    c.surface_hover = accent_surface;
    c.surface_raised = r.get("surfaceRaised");
    c.surface_raised_base = c.surface_raised;
    c.surface_raised_hover = accent_surface;
    // Solid: without a blur, text behind a see-through panel stays readable. `float_glass` is the
    // see-through one, for a surface that blurs.
    c.surface_float = r.get("surfaceOverlay").alpha(1.0);
    c.surface_disabled = accent_surface;
    c.border_weak = border;
    c.border_hover = input;
    c.border_active = focus;
    c.border_disabled = border;
    c.text_strong = text;
    c.text_weak = muted;
    c.text_invert_strong = canvas;
    c.icon_weaker = c.icon_faint;
    c.std_border = input;
    c.std_icon = icon_muted;
    c.std_icon_invert = canvas;
    c.std_icon_strong = text;
    c.std_text = text;
    typography(&mut kit, &appearance.typography);
    kit.metrics.field = Some(field_metrics(&kit, 32.0));
    if flat_knob {
        // The depth gradient is made for a white knob; on a dark one it looks like metal.
        kit.metrics.switch_look = Some(rune_kit::SwitchLook {
            knob_depth: false,
            ..rune_kit::SwitchLook::kit(&kit)
        });
    }

    let side_bg = r.get("sidebar");
    let side_fg = k.text(r.get("sidebarForeground"), side_bg);
    let side_muted = k.text(r.get("sidebarMutedForeground"), side_bg);
    let side_border = k.line(r.get("sidebarBorder"), side_fg);
    let warning = r.get("warning");
    let side = Side {
        bg: side_bg,
        fg: side_fg,
        muted: side_muted,
        row_hover: k.line(r.get("sidebarRowHover"), side_fg),
        row_active: k.line(r.get("sidebarRowActive"), side_fg),
        row_selected: k.line(r.get("sidebarRowSelected"), side_fg),
        border: side_border,
        ring: (!dark).then(|| side_border.alpha(0.7 * side_border.a)),
        draft: [warning.alpha(0.04), warning.alpha(0.08)],
        draft_pen: r.get("warningForeground"),
        // `--sidebar-icon-color`: the muted foreground 85% over the sidebar.
        icon: side_bg.mix(side_muted, 0.85),
    };
    Look {
        kit,
        side,
        secondary_label,
        placeholder: k.text(r.get("placeholder"), canvas),
    }
}

/// T3's `Input`: 32 points tall with its border, 12 in. `fields.rs` draws the box.
fn field_metrics(kit: &Kit, height: f32) -> rune_kit::FieldMetrics {
    rune_kit::FieldMetrics {
        height,
        large_height: height.max(36.0),
        padding_x: 12.0,
        radius: kit.radius.lg,
        ..rune_kit::FieldMetrics::kit(kit)
    }
}

/// A phone's sizes: text two steps bigger (T3's mobile body is 16 where its desktop one is 14) and
/// controls a finger can hit.
pub(crate) fn for_touch(kit: &mut Kit, appearance: &Appearance) {
    let mut t = appearance.typography.clone();
    t.interface_size = (t.interface_size + 2).min(20);
    typography(kit, &t);
    let mut buttons = kit
        .metrics
        .button
        .unwrap_or_else(|| rune_kit::ButtonMetrics::kit(kit));
    for size in [&mut buttons.small, &mut buttons.regular] {
        size.height = size.height.max(40.0);
        size.padding_x = size.padding_x.max(14.0);
    }
    kit.metrics.button = Some(buttons);
    kit.metrics.field = Some(field_metrics(kit, 44.0));
    kit.metrics.segmented = Some(rune_kit::SegmentedMetrics {
        height: 36.0,
        ..rune_kit::SegmentedMetrics::kit(kit)
    });
    kit.metrics.popup_row = Some(rune_kit::PopupRowMetrics {
        height: 44.0,
        ..rune_kit::PopupRowMetrics::kit(kit)
    });
}

/// A glass surface's fill: its colour at the glass opacity (T3's `surface-glass`).
pub(crate) fn glass_fill(base: Color, state: &crate::app::AppState) -> Color {
    base.alpha(f32::from(state.glass().clamp(40, 100)) / 100.0)
}

/// T3's `dropdown-glass`: an 18% floor of the popover colour over it at the glass opacity.
pub(crate) fn float_glass(state: &crate::app::AppState, kit: &Kit) -> Color {
    let glass = f32::from(state.glass().clamp(40, 100)) / 100.0;
    kit.c.surface_float.alpha(0.18 + 0.82 * glass)
}

/// Its backdrop blur: none when fully solid, else T3's 12 (light) or 16 (dark) points.
pub(crate) fn glass_blur(state: &crate::app::AppState, kit: &Kit) -> f32 {
    if state.glass() >= 100 {
        0.0
    } else if kit.c.bg_base.luminance() < 0.2 {
        16.0
    } else {
        12.0
    }
}

/// A family the user named, as a style can hold it (names are kept for the process).
pub(crate) fn named(name: &str) -> rune::Family {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static NAMES: OnceLock<Mutex<HashMap<String, &'static str>>> = OnceLock::new();
    let mut names = NAMES
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let leaked = *names
        .entry(name.to_owned())
        .or_insert_with(|| Box::leak(name.to_owned().into_boxed_str()));
    rune::Family::Named(leaked)
}

/// The system CJK families behind the UI font for a locale. Han characters are shared between
/// Japanese, Chinese and Korean, so without a language tag the system fallback picks one font
/// for kanji-only runs and another for runs with kana. Naming the locale's font first keeps a
/// language's text in one face. Families that are not installed are passed over.
fn cjk_families(locale: &str) -> &'static str {
    if cfg!(target_os = "linux") {
        return match locale {
            "ja" => "Noto Sans CJK JP, Noto Sans JP, Source Han Sans JP, IPAexGothic",
            "ko" => "Noto Sans CJK KR, Noto Sans KR, Source Han Sans KR, NanumGothic",
            "zh" => "Noto Sans CJK SC, Noto Sans SC, Source Han Sans SC, WenQuanYi Micro Hei",
            _ => "",
        };
    }
    if !cfg!(windows) {
        return "";
    }
    match locale {
        "ja" => "Yu Gothic UI, Meiryo UI",
        "ko" => "Malgun Gothic",
        "zh" => "Microsoft YaHei UI",
        _ => "",
    }
}

/// The default code font. T3's stack starts with `ui-monospace`, which its browser engine does not
/// know on Windows, so there it is Consolas; rune would take Cascadia Mono for that name.
const MONO: &str = if cfg!(windows) {
    "Consolas, ui-monospace"
} else {
    "ui-monospace"
};

/// The sans and mono slots' families: the user's ahead of the defaults, then the locale's CJK font.
pub(crate) fn families(t: &ochre_wire::settings::Typography, locale: &str) -> (String, String) {
    let cjk = cjk_families(locale);
    let with = |custom: &str, default: &str| {
        let mut list = default.to_owned();
        let c = custom.trim();
        if !c.is_empty() {
            list = format!("{c}, {list}");
        }
        if !cjk.is_empty() {
            list = format!("{list}, {cjk}");
        }
        list
    };
    (with(&t.interface_font, "Inter"), with(&t.code_font, MONO))
}

/// The composer's text: the prompt font with separate fonts, else the interface font.
pub(crate) fn prompt_kit(kit: &Kit, t: &ochre_wire::settings::Typography) -> Kit {
    let mut k = kit.clone();
    if t.separate_fonts {
        let size = f32::from(t.prompt_size.clamp(12, 20));
        let mut style = TextStyle::new(size, 400.0).lh((size * 1.43).round());
        if !t.prompt_font.trim().is_empty() {
            style = style.family(named(t.prompt_font.trim()));
        }
        k.ty.ui = style;
        k.ty.ui_compact = style;
    }
    // T3's `leading-relaxed`. The kit's own line has one height for every font size, too low for
    // the chips of two lines to stay apart.
    k.metrics.text_area = Some(rune_kit::TextAreaMetrics {
        style: k.ty.ui.lh((k.ty.ui.size * 1.625).round()),
        ..rune_kit::TextAreaMetrics::kit(&k)
    });
    k
}

/// The terminal's text: its own font with separate fonts, else the code font.
pub(crate) fn terminal_style(kit: &Kit, t: &ochre_wire::settings::Typography) -> TextStyle {
    if !t.separate_fonts {
        return kit.ty.mono;
    }
    let size = f32::from(t.terminal_size.clamp(8, 20));
    let style = TextStyle::new(size, 400.0).mono().lh((size * 1.5).round());
    if t.terminal_font.trim().is_empty() {
        style
    } else {
        style.family(named(t.terminal_font.trim()))
    }
}

fn typography(kit: &mut Kit, t: &ochre_wire::settings::Typography) {
    // T3 sizes everything from the root (16 by default); Ochre's scale is that at 16.
    let s = f32::from(t.interface_size.clamp(12, 20)) / 16.0;
    let sz = |size: f32, lh: f32| TextStyle::new((size * s).round(), 400.0).lh((lh * s).round());
    let ui = sz(14.0, 20.0);
    let small = sz(12.0, 16.0);
    kit.ty.ui = ui;
    kit.ty.ui_medium = TextStyle {
        weight: 500.0,
        ..ui
    };
    kit.ty.ui_compact = ui;
    kit.ty.small = small;
    kit.ty.small_medium = TextStyle {
        weight: 500.0,
        ..small
    };
    kit.ty.body = ui.lh((22.4 * s).round());
    kit.ty.body_medium = TextStyle {
        weight: 500.0,
        ..kit.ty.body
    };
    kit.ty.text_small = ui;
    kit.ty.text_small_medium = TextStyle {
        weight: 500.0,
        ..ui
    };
    kit.ty.text_xsmall = small.lh((18.0 * s).round());
    kit.ty.text_xsmall_medium = TextStyle {
        weight: 500.0,
        ..kit.ty.text_xsmall
    };
    // T3's code size (13 by default) is Ochre's 12-point mono.
    let code = f32::from(t.code_size.clamp(10, 18)) - 1.0;
    kit.ty.mono = TextStyle::new(code, 400.0).mono().lh((code * 1.5).round());
    kit.radius = Radius {
        xs: 2.0,
        sm: 4.0,
        md: 6.0,
        lg: 8.0,
        xl: 12.0,
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_locales_get_their_font_behind_the_ui_font() {
        let t = ochre_wire::settings::Typography::default();
        let (sans, mono) = families(&t, "ja");
        let (en_sans, en_mono) = families(&t, "en");
        assert_eq!((en_sans.as_str(), en_mono.as_str()), ("Inter", MONO));
        if cfg!(windows) {
            assert_eq!(sans, "Inter, Yu Gothic UI, Meiryo UI");
            assert!(mono.starts_with("Consolas, ui-monospace, Yu Gothic UI"));
            assert!(families(&t, "zh").0.ends_with("Microsoft YaHei UI"));
            assert!(families(&t, "ko").0.ends_with("Malgun Gothic"));
        } else if cfg!(target_os = "linux") {
            assert!(sans.starts_with("Inter, Noto Sans CJK JP, "));
            assert!(mono.starts_with("ui-monospace, Noto Sans CJK JP, "));
            assert!(
                families(&t, "zh")
                    .0
                    .starts_with("Inter, Noto Sans CJK SC, ")
            );
            assert!(
                families(&t, "ko")
                    .0
                    .starts_with("Inter, Noto Sans CJK KR, ")
            );
        } else {
            assert_eq!(sans, "Inter");
        }
    }

    #[test]
    fn every_theme_parses_every_role_in_both_appearances() {
        let all = themes();
        assert_eq!(all.len(), 7);
        for t in all.iter() {
            assert_eq!(t.light.0.len(), 61, "{} light", t.id);
            assert_eq!(t.dark.0.len(), 61, "{} dark", t.id);
        }
    }

    #[test]
    fn the_message_box_has_lines_in_step_with_its_font() {
        let kit = look(&Appearance::default(), true).kit;
        let mut t = ochre_wire::settings::Typography::default();
        let line = |t: &_| {
            prompt_kit(&kit, t)
                .metrics
                .text_area
                .expect("a line of its own")
                .style
                .line_height
        };
        assert_eq!(line(&t), 23.0);
        t.separate_fonts = true;
        t.prompt_size = 20;
        assert_eq!(line(&t), 33.0);
    }

    #[test]
    fn contrast_100_keeps_the_theme_and_lower_fades_text() {
        let a = Appearance::default();
        let plain = look(&a, true);
        assert_eq!(plain.kit.c.text_base.hex(), "#efeeeaff");
        let faded = look(&Appearance { contrast: 50, ..a }, true);
        assert!(faded.kit.c.text_base.luminance() < plain.kit.c.text_base.luminance());
    }
}

thread_local! {
    /// T3's `diffColorScheme`, set whenever the settings change.
    static DIFF_SCHEME: std::cell::Cell<ochre_wire::settings::DiffColorScheme> =
        const { std::cell::Cell::new(ochre_wire::settings::DiffColorScheme::RedGreen) };
}

pub(crate) fn set_diff_scheme(scheme: ochre_wire::settings::DiffColorScheme) {
    DIFF_SCHEME.set(scheme);
}

/// T3's blue-orange scheme: Tailwind's blue (600 light, 400 dark) for additions and orange for
/// deletions.
fn blue_orange(dark: bool) -> (Color, Color) {
    if dark {
        (color("#60a5fa"), color("#fb923c"))
    } else {
        (color("#2563eb"), color("#ea580c"))
    }
}

/// The color of added lines and counts, and of deleted ones.
pub(crate) fn diff_colors(kit: &Kit) -> (Color, Color) {
    use ochre_wire::settings::DiffColorScheme;
    match DIFF_SCHEME.get() {
        DiffColorScheme::RedGreen => (kit.c.success.fg, kit.c.danger.fg),
        DiffColorScheme::BlueOrange => blue_orange(kit.dark),
    }
}

/// The kit a diff view draws with: under blue-orange, its success and danger colors are the
/// scheme's, so added and deleted lines follow.
pub(crate) fn diff_kit(kit: &Kit) -> std::borrow::Cow<'_, Kit> {
    use ochre_wire::settings::DiffColorScheme;
    if DIFF_SCHEME.get() == DiffColorScheme::RedGreen {
        return std::borrow::Cow::Borrowed(kit);
    }
    let (add, del) = blue_orange(kit.dark);
    let mut diff = kit.clone();
    diff.c.success = StateColors {
        fg: add,
        icon: add,
        ..diff.c.success
    };
    diff.c.danger = StateColors {
        fg: del,
        icon: del,
        ..diff.c.danger
    };
    std::borrow::Cow::Owned(diff)
}
