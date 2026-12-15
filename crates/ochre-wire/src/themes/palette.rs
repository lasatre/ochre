//! T3's theme color maths (`apps/web/src/themePalette.ts`): CSS color parsing, the canonical
//! `oklch(...)` form theme files store, contrast solving, and the generator that builds a whole
//! palette from a background and an accent (`createVividThemeColors`).

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgb {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Oklch {
    pub l: f64,
    pub c: f64,
    pub h: f64,
}

/// A parsed theme color: OKLCH plus alpha.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parsed {
    pub color: Oklch,
    pub alpha: f64,
}

const fn rgb(r: f64, g: f64, b: f64) -> Rgb {
    Rgb { r, g, b }
}

const LIGHT_FOREGROUND: Rgb = rgb(255.0, 250.0, 255.0);
const DARK_FOREGROUND: Rgb = rgb(36.0, 21.0, 35.0);
const WHITE: Rgb = rgb(255.0, 255.0, 255.0);
const BLACK: Rgb = rgb(0.0, 0.0, 0.0);

// ---- parsing ------------------------------------------------------------------------------

/// Parses a literal CSS color: hex, `rgb()`/`rgba()`, `hsl()`/`hsla()`, `oklch()`, `oklab()`,
/// or a handful of names.
pub fn parse(value: &str) -> Option<Parsed> {
    let input = value.trim();
    let lower = input.to_ascii_lowercase();
    let (rgba, oklch) = if let Some(hex) = lower.strip_prefix('#') {
        (Some(parse_hex(hex)?), None)
    } else if let Some((name, args)) = function(&lower) {
        let (parts, alpha) = arguments(args)?;
        let alpha = match alpha {
            Some(a) => alpha_value(a)?,
            None => 1.0,
        };
        match name {
            "rgb" | "rgba" => {
                let [r, g, b] = three(&parts)?;
                let channel = |s: &str| -> Option<f64> {
                    Some(match s.strip_suffix('%') {
                        Some(p) => p.parse::<f64>().ok()? * 2.55,
                        None => number(s)?,
                    })
                };
                (Some((channel(r)?, channel(g)?, channel(b)?, alpha)), None)
            }
            "hsl" | "hsla" => {
                let [h, s, l] = three(&parts)?;
                let (r, g, b) = hsl_to_rgb(
                    hue(h)?,
                    percent(s)?.clamp(0.0, 1.0),
                    percent(l)?.clamp(0.0, 1.0),
                );
                (Some((r * 255.0, g * 255.0, b * 255.0, alpha)), None)
            }
            "oklch" => {
                let [l, c, h] = three(&parts)?;
                let l = match l.strip_suffix('%') {
                    Some(p) => p.parse::<f64>().ok()? / 100.0,
                    None => number(l)?,
                };
                let c = match c.strip_suffix('%') {
                    Some(p) => p.parse::<f64>().ok()? / 100.0 * 0.4,
                    None => number(c)?,
                };
                (None, Some((Oklch { l, c, h: hue(h)? }, alpha)))
            }
            "oklab" => {
                let [l, a, b] = three(&parts)?;
                let l = match l.strip_suffix('%') {
                    Some(p) => p.parse::<f64>().ok()? / 100.0,
                    None => number(l)?,
                };
                let (a, b) = (number(a)?, number(b)?);
                let c = a.hypot(b);
                let h = if c == 0.0 {
                    0.0
                } else {
                    b.atan2(a).to_degrees()
                };
                (None, Some((Oklch { l, c, h }, alpha)))
            }
            _ => return None,
        }
    } else {
        let (r, g, b, a) = match lower.as_str() {
            "black" => (0.0, 0.0, 0.0, 1.0),
            "white" => (255.0, 255.0, 255.0, 1.0),
            "transparent" => (0.0, 0.0, 0.0, 0.0),
            "red" => (255.0, 0.0, 0.0, 1.0),
            "green" => (0.0, 128.0, 0.0, 1.0),
            "blue" => (0.0, 0.0, 255.0, 1.0),
            "gray" | "grey" => (128.0, 128.0, 128.0, 1.0),
            _ => return None,
        };
        (Some((r, g, b, a)), None)
    };
    let (color, alpha) = match (rgba, oklch) {
        (Some((r, g, b, a)), _) => (rgb_to_oklch_culori(rgb(r, g, b)), a),
        (None, Some(v)) => v,
        _ => return None,
    };
    if ![color.l, color.c, color.h, alpha]
        .iter()
        .all(|v| v.is_finite())
    {
        return None;
    }
    Some(Parsed {
        color: Oklch {
            l: color.l.clamp(0.0, 1.0),
            c: color.c.max(0.0),
            h: color.h,
        },
        alpha: alpha.clamp(0.0, 1.0),
    })
}

fn parse_hex(hex: &str) -> Option<(f64, f64, f64, f64)> {
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let digit = |i: usize| u8::from_str_radix(&hex[i..=i], 16).ok().map(f64::from);
    let pair = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok().map(f64::from);
    Some(match hex.len() {
        3 | 4 => {
            let short = |i| digit(i).map(|d| d * 17.0);
            let a = if hex.len() == 4 {
                short(3)? / 255.0
            } else {
                1.0
            };
            (short(0)?, short(1)?, short(2)?, a)
        }
        6 | 8 => {
            let a = if hex.len() == 8 {
                pair(6)? / 255.0
            } else {
                1.0
            };
            (pair(0)?, pair(2)?, pair(4)?, a)
        }
        _ => return None,
    })
}

fn function(s: &str) -> Option<(&str, &str)> {
    let open = s.find('(')?;
    let inner = s[open + 1..].strip_suffix(')')?;
    Some((s[..open].trim(), inner))
}

/// Splits `a b c / d` or `a, b, c, d` into the three components and the alpha.
fn arguments(args: &str) -> Option<(Vec<&str>, Option<&str>)> {
    let (main, alpha) = match args.split_once('/') {
        Some((m, a)) => (m, Some(a.trim())),
        None => (args, None),
    };
    let mut parts: Vec<&str> = main
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .collect();
    let alpha = match (alpha, parts.len()) {
        (Some(a), 3) => Some(a),
        (None, 4) => parts.pop(),
        (None, 3) => None,
        _ => return None,
    };
    Some((parts, alpha))
}

fn three<'a>(parts: &[&'a str]) -> Option<[&'a str; 3]> {
    match parts {
        [a, b, c] => Some([a, b, c]),
        _ => None,
    }
}

fn number(s: &str) -> Option<f64> {
    if s == "none" {
        return Some(0.0);
    }
    s.parse().ok()
}

fn percent(s: &str) -> Option<f64> {
    match s.strip_suffix('%') {
        Some(p) => Some(p.parse::<f64>().ok()? / 100.0),
        None => Some(number(s)? / 100.0),
    }
}

fn hue(s: &str) -> Option<f64> {
    let s = s.strip_suffix("deg").unwrap_or(s);
    if let Some(t) = s.strip_suffix("turn") {
        return Some(t.parse::<f64>().ok()? * 360.0);
    }
    if let Some(r) = s.strip_suffix("rad") {
        return Some(r.parse::<f64>().ok()?.to_degrees());
    }
    number(s)
}

fn alpha_value(s: &str) -> Option<f64> {
    match s.strip_suffix('%') {
        Some(p) => Some(p.parse::<f64>().ok()? / 100.0),
        None => number(s),
    }
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (f64, f64, f64) {
    let h = h.rem_euclid(360.0);
    let f = |n: f64| {
        let k = (n + h / 30.0) % 12.0;
        let a = s * l.min(1.0 - l);
        l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    (f(0.0), f(8.0), f(4.0))
}

/// Like `rgb_to_oklch`, but with culori's conventions for parsed input: the hue of an
/// achromatic color is 0 and hues are kept in [0, 360).
fn rgb_to_oklch_culori(color: Rgb) -> Oklch {
    let o = rgb_to_oklch(color);
    Oklch {
        h: if o.c == 0.0 {
            0.0
        } else {
            o.h.rem_euclid(360.0)
        },
        ..o
    }
}

// ---- formatting ---------------------------------------------------------------------------

fn format_number(value: f64, precision: usize) -> String {
    let rounded = if value.abs() < 10f64.powi(-(precision as i32)) / 2.0 {
        0.0
    } else {
        value
    };
    let s = format!("{rounded:.precision$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s
    }
}

pub fn format_oklch(color: Oklch, alpha: f64) -> String {
    let h = if color.c < 0.000_000_5 {
        0.0
    } else {
        color.h.rem_euclid(360.0)
    };
    let body = format!(
        "{} {} {}",
        format_number(color.l, 6),
        format_number(color.c, 6),
        format_number(h, 3)
    );
    if alpha < 1.0 {
        format!("oklch({body} / {})", format_number(alpha, 4))
    } else {
        format!("oklch({body})")
    }
}

/// T3's `toCanonicalThemeColor`: any literal CSS color as `oklch(...)`.
pub fn canonical(value: &str) -> Option<String> {
    parse(value).map(|p| format_oklch(p.color, p.alpha))
}

/// T3's `themeColorToHex`: `#rrggbb`, or `#rrggbbaa` when translucent.
pub fn to_hex(value: &str) -> Option<String> {
    let p = parse(value)?;
    let opaque = rgb_hex(oklch_to_rgb(p.color, true));
    if p.alpha >= 1.0 {
        return Some(opaque);
    }
    Some(format!("{opaque}{:02x}", (p.alpha * 255.0).round() as u8))
}

pub fn rgb_hex(c: Rgb) -> String {
    let ch = |v: f64| v.clamp(0.0, 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", ch(c.r), ch(c.g), ch(c.b))
}

/// A color as 8-bit sRGB plus alpha, for drawing.
pub fn to_rgba8(value: &str) -> Option<[u8; 4]> {
    let p = parse(value)?;
    let c = oklch_to_rgb(p.color, true);
    Some([
        c.r as u8,
        c.g as u8,
        c.b as u8,
        (p.alpha * 255.0).round() as u8,
    ])
}

fn rgb_color(c: Rgb) -> String {
    format_oklch(rgb_to_oklch(c), 1.0)
}

fn oklch_color(c: Oklch) -> String {
    format_oklch(map_to_gamut(c), 1.0)
}

fn parse_rgb(value: &str, fallback: Rgb) -> Rgb {
    parse(value).map_or(fallback, |p| oklch_to_rgb(p.color, true))
}

// ---- conversions --------------------------------------------------------------------------

fn mix(base: Rgb, overlay: Rgb, amount: f64) -> Rgb {
    rgb(
        base.r + (overlay.r - base.r) * amount,
        base.g + (overlay.g - base.g) * amount,
        base.b + (overlay.b - base.b) * amount,
    )
}

pub fn luminance(c: Rgb) -> f64 {
    let lin = |v: f64| {
        let n = v / 255.0;
        if n <= 0.03928 {
            n / 12.92
        } else {
            ((n + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}

fn to_linear(v: f64) -> f64 {
    let c = v / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn to_srgb(v: f64, round: bool) -> f64 {
    let c = if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    let s = c.clamp(0.0, 1.0) * 255.0;
    if round { s.round() } else { s }
}

pub fn rgb_to_oklch(color: Rgb) -> Oklch {
    let (r, g, b) = (to_linear(color.r), to_linear(color.g), to_linear(color.b));
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    let big_l = 0.210_454_255_3 * l + 0.793_617_785 * m - 0.004_072_046_8 * s;
    let a = 1.977_998_495_1 * l - 2.428_592_205 * m + 0.450_593_709_9 * s;
    let bb = 0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766 * s;
    Oklch {
        l: big_l,
        c: a.hypot(bb),
        h: bb.atan2(a).to_degrees(),
    }
}

fn oklch_to_linear(c: Oklch) -> (f64, f64, f64) {
    let hr = c.h.to_radians();
    let (a, bb) = (c.c * hr.cos(), c.c * hr.sin());
    let l = (c.l + 0.396_337_777_4 * a + 0.215_803_757_3 * bb).powi(3);
    let m = (c.l - 0.105_561_345_8 * a - 0.063_854_172_8 * bb).powi(3);
    let s = (c.l - 0.089_484_177_5 * a - 1.291_485_548 * bb).powi(3);
    (
        4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s,
        -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s,
        -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701 * s,
    )
}

fn map_to_gamut(color: Oklch) -> Oklch {
    let in_gamut = |c: f64| {
        let (r, g, b) = oklch_to_linear(Oklch { c, ..color });
        [r, g, b].iter().all(|v| (-0.0001..=1.0001).contains(v))
    };
    if in_gamut(color.c) {
        return color;
    }
    let (mut low, mut high) = (0.0, color.c);
    let resolution: f64 = 0.000_001;
    let steps = ((color.c.max(resolution).log2() - resolution.log2()).ceil() as i32).max(1);
    for _ in 0..steps {
        let mid = (low + high) / 2.0;
        if in_gamut(mid) {
            low = mid;
        } else {
            high = mid;
        }
    }
    Oklch { c: low, ..color }
}

pub fn oklch_to_rgb(color: Oklch, round: bool) -> Rgb {
    let (r, g, b) = oklch_to_linear(map_to_gamut(color));
    rgb(to_srgb(r, round), to_srgb(g, round), to_srgb(b, round))
}

pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn solve_lightness(base: Oklch, against: &[Rgb], min: f64, lighter: bool) -> Oklch {
    let contrast_of = |c: Oklch| {
        let rgb = oklch_to_rgb(c, true);
        against
            .iter()
            .map(|s| contrast(rgb, *s))
            .fold(f64::INFINITY, f64::min)
    };
    let (mut low, mut high) = if lighter {
        (base.l, 1.0)
    } else {
        (0.0, base.l)
    };
    if contrast_of(base) >= min {
        return base;
    }
    for _ in 0..18 {
        let mid = (low + high) / 2.0;
        let ok = contrast_of(Oklch { l: mid, ..base }) >= min;
        if ok == lighter {
            high = mid;
        } else {
            low = mid;
        }
    }
    Oklch {
        l: if lighter { high } else { low },
        ..base
    }
}

fn readable_foreground(background: Rgb) -> Rgb {
    let light = contrast(background, LIGHT_FOREGROUND);
    let dark = contrast(background, DARK_FOREGROUND);
    if light.max(dark) >= 4.5 {
        return if light >= dark {
            LIGHT_FOREGROUND
        } else {
            DARK_FOREGROUND
        };
    }
    if contrast(background, WHITE) >= contrast(background, BLACK) {
        WHITE
    } else {
        BLACK
    }
}

fn readable_text(background: Rgb, foreground: Rgb, amount: f64, minimum: f64) -> Rgb {
    let softened = mix(foreground, background, amount);
    if contrast(softened, background) >= minimum {
        return softened;
    }
    let mut readable = foreground;
    let (mut lower, mut upper) = (0.0, amount);
    for _ in 0..12 {
        let at = (lower + upper) / 2.0;
        let candidate = mix(foreground, background, at);
        if contrast(candidate, background) >= minimum {
            readable = candidate;
            lower = at;
        } else {
            upper = at;
        }
    }
    readable
}

fn muted_text(background: Rgb, foreground: Rgb) -> Rgb {
    let target = if luminance(background) < 0.179 {
        5.082
    } else {
        4.705
    };
    readable_text(background, foreground, 1.0, target)
}

fn status_colors(canvas: Rgb) -> [(&'static str, String); 6] {
    let dark = luminance(canvas) < 0.179;
    let (error, error_fg, warning, warning_fg) = if dark {
        ("#fb414a", "#ff6467", "#fe9a00", "#ffb900")
    } else {
        ("#fb2c36", "#c10007", "#fe9a00", "#bb4d00")
    };
    let surface_mix = if dark { 0.16 } else { 0.08 };
    let surface_of = |v: &str| mix(canvas, parse_rgb(v, canvas), surface_mix);
    let readable_on = |fg: &str, surface: Rgb| {
        let c = rgb_to_oklch(parse_rgb(fg, canvas));
        oklch_color(solve_lightness(c, &[surface], 4.6, dark))
    };
    let error_surface = surface_of(error);
    let warning_surface = surface_of(warning);
    [
        ("error", canonical(error).unwrap_or_default()),
        ("errorForeground", readable_on(error_fg, error_surface)),
        ("errorSurface", rgb_color(error_surface)),
        ("warning", canonical(warning).unwrap_or_default()),
        (
            "warningForeground",
            readable_on(warning_fg, warning_surface),
        ),
        ("warningSurface", rgb_color(warning_surface)),
    ]
}

/// T3's `createVividThemeColors`: a whole palette from a background and an accent, laid over
/// `defaults` (the standard palette of that appearance).
pub fn vivid(
    dark_appearance: bool,
    background: &str,
    accent_value: &str,
    defaults: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let canvas_rgb = parse_rgb(
        background,
        if dark_appearance {
            rgb(24.0, 15.0, 27.0)
        } else {
            rgb(250.0, 245.0, 250.0)
        },
    );
    let accent_rgb = parse_rgb(accent_value, rgb(168.0, 67.0, 112.0));
    let canvas = rgb_to_oklch(canvas_rgb);
    let accent = rgb_to_oklch(accent_rgb);
    // At luminance 0.179, black and white text have equal contrast.
    let dark = luminance(canvas_rgb) < 0.179;
    let hue = if accent.c < 0.02 { canvas.h } else { accent.h };
    let tint_c = (accent.c * 0.22).clamp(0.008, 0.045);
    let step = if dark { 1.0 } else { -1.0 };
    let pick = |d: f64, l: f64| if dark { d } else { l };
    let ac = |k: f64, max: f64| (accent.c * k).min(max);

    let at = |delta: f64, chroma: f64| Oklch {
        l: (canvas.l + step * delta).clamp(0.05, 0.98),
        c: chroma,
        h: hue,
    };
    let text_base = Oklch {
        l: pick(0.95, 0.2),
        c: ac(0.25, 0.035),
        h: hue,
    };
    let text = solve_lightness(text_base, &[canvas_rgb], 7.0, dark);
    let text_rgb = oklch_to_rgb(text, true);
    let text_muted_rgb = muted_text(canvas_rgb, text_rgb);

    let action = Oklch {
        l: (accent.l + pick(0.06, -0.02)).clamp(0.35, 0.85),
        c: (accent.c * 0.9).max(0.06),
        h: (hue + 50.0) % 360.0,
    };
    let action_rgb = oklch_to_rgb(action, true);

    let sidebar = at(0.045, tint_c * 1.4);
    let sidebar_rgb = oklch_to_rgb(sidebar, true);
    let surface_raised = at(0.05, tint_c);
    let secondary = at(pick(0.1, 0.06), ac(0.5, 0.09));
    let muted = at(pick(0.06, 0.04), ac(0.35, 0.06));
    let accent_surface = at(pick(0.13, 0.08), ac(0.55, 0.11));
    let message_surface = at(pick(0.16, 0.1), ac(0.6, 0.13));
    let update_surface = at(pick(0.14, 0.09), ac(0.55, 0.12));

    let foreground_on = |surface: Oklch| {
        oklch_color(solve_lightness(
            text_base,
            &[oklch_to_rgb(surface, true)],
            4.6,
            dark,
        ))
    };
    let search = oklch_to_rgb(at(0.22, ac(1.0, 0.12)), true);
    let search_active = oklch_to_rgb(at(0.4, ac(1.0, 0.18)), true);
    let action_hover = Oklch {
        l: action.l + pick(0.06, -0.06),
        ..action
    };

    let text_s = rgb_color(text_rgb);
    let muted_s = rgb_color(text_muted_rgb);
    let accent_s = rgb_color(accent_rgb);
    let canvas_s = rgb_color(canvas_rgb);
    let set: Vec<(&str, String)> = vec![
        ("canvas", canvas_s.clone()),
        ("chrome", canvas_s.clone()),
        ("toolbar", canvas_s.clone()),
        ("toolbarForeground", text_s.clone()),
        (
            "toolbarBorder",
            oklch_color(at(pick(0.14, 0.1), ac(0.4, 0.08))),
        ),
        (
            "toolbarControl",
            oklch_color(at(pick(0.09, 0.05), tint_c * 1.3)),
        ),
        ("toolbarControlForeground", text_s.clone()),
        (
            "toolbarControlHover",
            oklch_color(at(pick(0.14, 0.09), tint_c * 1.6)),
        ),
        ("surface", oklch_color(at(0.015, tint_c))),
        ("surfaceRaised", oklch_color(surface_raised)),
        ("surfaceOverlay", oklch_color(at(0.075, tint_c))),
        ("text", text_s.clone()),
        ("textMuted", muted_s.clone()),
        ("border", oklch_color(at(pick(0.16, 0.12), ac(0.35, 0.07)))),
        ("input", oklch_color(at(pick(0.21, 0.16), ac(0.4, 0.08)))),
        ("focus", accent_s.clone()),
        ("accent", accent_s.clone()),
        (
            "accentForeground",
            rgb_color(readable_foreground(accent_rgb)),
        ),
        ("secondary", oklch_color(secondary)),
        ("secondaryForeground", foreground_on(secondary)),
        ("muted", oklch_color(muted)),
        (
            "mutedForeground",
            rgb_color(readable_text(oklch_to_rgb(muted, true), text_rgb, 1.0, 4.6)),
        ),
        (
            "placeholder",
            rgb_color(readable_text(
                oklch_to_rgb(surface_raised, true),
                text_rgb,
                1.0,
                4.6,
            )),
        ),
        ("secondaryLabel", muted_s.clone()),
        ("iconMuted", muted_s),
        ("update", accent_s.clone()),
        ("updateForeground", foreground_on(update_surface)),
        ("updateSurface", oklch_color(update_surface)),
        ("accentSurface", oklch_color(accent_surface)),
        ("accentSurfaceForeground", foreground_on(accent_surface)),
        ("messageSurface", oklch_color(message_surface)),
        ("messageForeground", foreground_on(message_surface)),
        ("messageAction", rgb_color(action_rgb)),
        (
            "messageActionForeground",
            rgb_color(readable_foreground(action_rgb)),
        ),
        ("messageActionHover", oklch_color(action_hover)),
        ("codeBackground", oklch_color(at(0.035, tint_c * 0.8))),
        ("codeForeground", text_s.clone()),
        ("searchMatchBackground", rgb_color(search)),
        (
            "searchMatchForeground",
            rgb_color(readable_foreground(search)),
        ),
        ("searchMatchActiveBackground", rgb_color(search_active)),
        (
            "searchMatchActiveForeground",
            rgb_color(readable_foreground(search_active)),
        ),
        ("sidebar", oklch_color(sidebar)),
        ("sidebarForeground", foreground_on(sidebar)),
        (
            "sidebarMutedForeground",
            rgb_color(muted_text(sidebar_rgb, text_rgb)),
        ),
        (
            "sidebarControlSurface",
            oklch_color(at(pick(0.1, 0.07), tint_c * 1.5)),
        ),
        (
            "sidebarRowHover",
            oklch_color(at(pick(0.08, 0.06), ac(0.45, 0.08))),
        ),
        (
            "sidebarRowActive",
            oklch_color(at(pick(0.12, 0.09), ac(0.55, 0.1))),
        ),
        (
            "sidebarRowSelected",
            oklch_color(at(pick(0.14, 0.1), ac(0.6, 0.11))),
        ),
        (
            "sidebarBorder",
            oklch_color(at(pick(0.17, 0.12), ac(0.4, 0.08))),
        ),
        ("terminalBackground", canvas_s),
        ("terminalForeground", text_s),
        ("terminalCursor", accent_s),
        (
            "terminalSelection",
            oklch_color(at(pick(0.18, 0.12), ac(0.55, 0.12))),
        ),
        (
            "terminalScrollbar",
            oklch_color(at(pick(0.22, 0.16), tint_c)),
        ),
        (
            "terminalScrollbarHover",
            oklch_color(at(pick(0.3, 0.22), tint_c)),
        ),
    ];
    let mut out = defaults.clone();
    for (k, v) in status_colors(canvas_rgb) {
        out.insert(k.to_owned(), v);
    }
    for (k, v) in set {
        out.insert(k.to_owned(), v);
    }
    out
}

/// T3's `readableThemeColorOn`: moves only the lightness until `color` reads on `surface`.
pub fn readable_on(color: &str, surface: &str, min: f64) -> String {
    let (Some(c), Some(s)) = (parse(color), parse(surface)) else {
        return color.to_owned();
    };
    let surface_rgb = oklch_to_rgb(s.color, true);
    if contrast(oklch_to_rgb(c.color, true), surface_rgb) >= min {
        return color.to_owned();
    }
    let lighter = luminance(surface_rgb) < 0.179;
    rgb_hex(oklch_to_rgb(
        solve_lightness(c.color, &[surface_rgb], min, lighter),
        true,
    ))
}

/// T3's `updateThemeColorFamily`: sets `role` to `value` and derives the roles that follow it
/// (an Advanced field edits its whole family).
pub fn update_family(
    dark_appearance: bool,
    colors: &mut BTreeMap<String, String>,
    role: &str,
    value: &str,
) {
    let Some(sel) = parse(value) else {
        colors.insert(role.to_owned(), value.to_owned());
        return;
    };
    let normalized = format_oklch(sel.color, sel.alpha);
    let get =
        |colors: &BTreeMap<String, String>, k: &str| colors.get(k).cloned().unwrap_or_default();
    let canvas = parse_rgb(
        &get(colors, "canvas"),
        if dark_appearance {
            rgb(24.0, 15.0, 27.0)
        } else {
            rgb(250.0, 245.0, 250.0)
        },
    );
    let selected = oklch_to_rgb(sel.color, true);
    let selected_on = |bg: Rgb| mix(bg, selected, sel.alpha);
    let on_canvas = selected_on(canvas);
    let accent = parse_rgb(&get(colors, "accent"), rgb(168.0, 67.0, 112.0));
    let canvas_dark = luminance(canvas) < 0.179;
    let terminal_dark = luminance(on_canvas) < 0.179;
    let fg_on = |bg: Rgb| rgb_color(readable_foreground(bg));
    let tone_on = |bg: Rgb| {
        oklch_color(solve_lightness(
            sel.color,
            &[bg],
            4.6,
            luminance(bg) < 0.179,
        ))
    };
    let status = || {
        let surface = mix(canvas, on_canvas, if canvas_dark { 0.16 } else { 0.08 });
        (tone_on(surface), rgb_color(surface))
    };
    let n = normalized.clone();
    let set: Vec<(&str, String)> = match role {
        "canvas" => vec![("canvas", n.clone()), ("chrome", n.clone()), ("toolbar", n)],
        "text" => vec![
            ("text", n.clone()),
            ("toolbarForeground", n.clone()),
            ("toolbarControlForeground", n),
        ],
        "mutedForeground" => [
            "textMuted",
            "mutedForeground",
            "placeholder",
            "secondaryLabel",
            "iconMuted",
            "sidebarMutedForeground",
        ]
        .into_iter()
        .map(|k| (k, n.clone()))
        .collect(),
        "border" => vec![
            ("border", n.clone()),
            ("toolbarBorder", n.clone()),
            ("sidebarBorder", n),
        ],
        "secondary" => vec![
            ("secondary", n.clone()),
            ("secondaryForeground", fg_on(on_canvas)),
            ("muted", n.clone()),
            ("toolbarControl", n),
        ],
        "accentSurface" => vec![
            ("accentSurface", n.clone()),
            ("accentSurfaceForeground", fg_on(on_canvas)),
            ("toolbarControlHover", n),
        ],
        "accent" => {
            let update = mix(canvas, on_canvas, if canvas_dark { 0.32 } else { 0.16 });
            vec![
                ("accent", n.clone()),
                ("accentForeground", fg_on(on_canvas)),
                ("focus", n.clone()),
                ("update", n.clone()),
                ("updateForeground", tone_on(update)),
                ("updateSurface", rgb_color(update)),
                ("terminalCursor", n),
            ]
        }
        "messageAction" => {
            let fg = readable_foreground(on_canvas);
            let toward = if fg == LIGHT_FOREGROUND || fg == WHITE {
                BLACK
            } else {
                WHITE
            };
            let hover = mix(selected, toward, 0.12);
            vec![
                ("messageAction", n),
                ("messageActionForeground", rgb_color(fg)),
                (
                    "messageActionHover",
                    format_oklch(rgb_to_oklch(hover), sel.alpha),
                ),
            ]
        }
        "messageSurface" => vec![
            ("messageSurface", n),
            ("messageForeground", fg_on(on_canvas)),
        ],
        "searchMatchBackground" => vec![
            ("searchMatchBackground", rgb_color(on_canvas)),
            ("searchMatchForeground", fg_on(on_canvas)),
        ],
        "searchMatchActiveBackground" => vec![
            ("searchMatchActiveBackground", rgb_color(on_canvas)),
            ("searchMatchActiveForeground", fg_on(on_canvas)),
        ],
        "codeBackground" => vec![("codeBackground", n), ("codeForeground", fg_on(on_canvas))],
        "sidebar" => vec![("sidebar", n), ("sidebarForeground", fg_on(on_canvas))],
        "sidebarRowSelected" => {
            let sidebar = parse_rgb(&get(colors, "sidebar"), canvas);
            let on_sidebar = selected_on(sidebar);
            vec![
                ("sidebarRowHover", rgb_color(mix(sidebar, on_sidebar, 0.5))),
                ("sidebarRowActive", rgb_color(mix(sidebar, on_sidebar, 0.8))),
                ("sidebarRowSelected", n),
            ]
        }
        "terminalBackground" => {
            let fg = readable_foreground(on_canvas);
            let pick = |d: f64, l: f64| if terminal_dark { d } else { l };
            vec![
                ("terminalBackground", n),
                ("terminalForeground", rgb_color(fg)),
                (
                    "terminalSelection",
                    rgb_color(mix(on_canvas, accent, pick(0.35, 0.18))),
                ),
                (
                    "terminalScrollbar",
                    rgb_color(mix(on_canvas, fg, pick(0.42, 0.22))),
                ),
                (
                    "terminalScrollbarHover",
                    rgb_color(mix(on_canvas, fg, pick(0.55, 0.32))),
                ),
            ]
        }
        "error" | "warning" => {
            let (fg, surface) = status();
            if role == "error" {
                vec![
                    ("error", n),
                    ("errorForeground", fg),
                    ("errorSurface", surface),
                ]
            } else {
                vec![
                    ("warning", n),
                    ("warningForeground", fg),
                    ("warningSurface", surface),
                ]
            }
        }
        _ => vec![(role, n)],
    };
    for (k, v) in set {
        colors.insert(k.to_owned(), v);
    }
}

/// An `#rrggbbaa` color laid over `base` (VS Code import: roles are opaque).
pub fn flatten_over(color: [f64; 4], base: Rgb) -> Rgb {
    mix(base, rgb(color[0], color[1], color[2]), color[3])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_forms_match_t3() {
        assert_eq!(canonical("#ffffff").as_deref(), Some("oklch(1 0 0)"));
        assert_eq!(canonical("#000").as_deref(), Some("oklch(0 0 0)"));
        assert_eq!(
            canonical("oklch(0.62 0.2 280)").as_deref(),
            Some("oklch(0.62 0.2 280)")
        );
        assert_eq!(
            canonical("oklch(0.5 0.1 -20 / 50%)").as_deref(),
            Some("oklch(0.5 0.1 340 / 0.5)")
        );
        assert_eq!(canonical("rgb(255, 0, 0)"), canonical("#f00"));
        assert_eq!(canonical("hsl(0 100% 50%)"), canonical("#ff0000"));
        assert!(canonical("var(--x)").is_none() && canonical("#12345").is_none());
        assert_eq!(to_hex("#a84370").as_deref(), Some("#a84370"));
        assert_eq!(to_hex("#a8437080").as_deref(), Some("#a8437080"));
    }

    #[test]
    fn vivid_text_reads_on_its_canvas() {
        for (dark, bg, accent) in [(true, "#180f1b", "#a84370"), (false, "#faf5fa", "#3b82f6")] {
            let colors = vivid(dark, bg, accent, &BTreeMap::new());
            let text = parse_rgb(&colors["text"], BLACK);
            let canvas = parse_rgb(&colors["canvas"], BLACK);
            assert!(contrast(text, canvas) >= 6.9, "{dark}");
            assert_eq!(colors.len(), 61);
        }
    }
}
