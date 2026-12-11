//! The CSS variables a visual reply's page is written against (T3's `htmlRenderTheme`): Ochre's
//! theme roles under shadcn-style names, plus the guides agents read in the tool descriptions.

use serde_json::{Value, json};

use super::COLUMN_WIDTH;
use crate::themes::{self, Colors, Mode};

pub const DEFAULT_SANS: &str =
    "-apple-system, BlinkMacSystemFont, \"Segoe UI\", system-ui, sans-serif";
/// Concrete names only: some engines alias `ui-monospace` to the proportional UI font.
pub const DEFAULT_MONO: &str =
    "\"SF Mono\", \"SFMono-Regular\", Menlo, Consolas, \"Liberation Mono\", monospace";

/// A theme as the page gets it: its appearance and the variables, in the order they are set.
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub dark: bool,
    pub variables: Vec<(String, String)>,
}

impl Theme {
    pub fn appearance(&self) -> &'static str {
        if self.dark { "dark" } else { "light" }
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.variables
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// `{appearance, variables}` as the page's bootstrap reads it from the address fragment.
    pub fn to_json(&self) -> Value {
        let variables: serde_json::Map<String, Value> = self
            .variables
            .iter()
            .map(|(n, v)| (n.clone(), json!(v)))
            .collect();
        json!({ "appearance": self.appearance(), "variables": variables })
    }

    /// The address fragment that carries the theme into the page.
    pub fn fragment(&self) -> String {
        let text = self.to_json().to_string();
        let mut out = format!("#{THEME_FRAGMENT_KEY}=");
        for byte in text.bytes() {
            // `encodeURIComponent`'s unreserved set.
            if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
                out.push(char::from(byte));
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        out
    }
}

pub const THEME_FRAGMENT_KEY: &str = "ochre-theme";
pub const CONTAIN_SCROLL_FRAGMENT_KEY: &str = "ochre-contain-scroll";

struct Fixed {
    success: &'static str,
    success_foreground: &'static str,
    info: &'static str,
    info_foreground: &'static str,
    chart: [&'static str; 5],
}

const LIGHT: Fixed = Fixed {
    success: "#10b981",
    success_foreground: "#047857",
    info: "#3b82f6",
    info_foreground: "#1d4ed8",
    chart: ["#0d9488", "#d97706", "#9333ea", "#e11d48", "#65a30d"],
};

const DARK: Fixed = Fixed {
    success: "#10b981",
    success_foreground: "#34d399",
    info: "#3b82f6",
    info_foreground: "#60a5fa",
    chart: ["#2dd4bf", "#fbbf24", "#c084fc", "#fb7185", "#a3e635"],
};

type Rgb = [f64; 3];

fn parse_hex(color: &str) -> Option<Rgb> {
    let hex = color.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).map(f64::from).ok();
    Some([channel(0)?, channel(2)?, channel(4)?])
}

fn luminance(rgb: Rgb) -> f64 {
    let [r, g, b] = rgb.map(|value| {
        let scaled = value / 255.0;
        if scaled <= 0.04045 {
            scaled / 12.92
        } else {
            ((scaled + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (first, second) = (luminance(a), luminance(b));
    (first.max(second) + 0.05) / (first.min(second) + 0.05)
}

/// Moves `color` toward white or black until lines drawn with it reach WCAG's 3:1 on
/// `background`; a color that is not `#rrggbb` stays as it is.
pub fn graphic_color_on(color: &str, background: &str) -> String {
    let (Some(ink), Some(paper)) = (parse_hex(color), parse_hex(background)) else {
        return color.to_owned();
    };
    if contrast(ink, paper) >= 3.0 {
        return color.to_owned();
    }
    let target = if contrast([255.0; 3], paper) >= contrast([0.0; 3], paper) {
        255.0
    } else {
        0.0
    };
    let mut mixed = ink;
    let mut step = 1;
    while step <= 20 && contrast(mixed, paper) < 3.0 {
        mixed = ink.map(|v| (v + (target - v) * f64::from(step) / 20.0).round());
        step += 1;
    }
    format!(
        "#{:02x}{:02x}{:02x}",
        mixed[0] as u8, mixed[1] as u8, mixed[2] as u8
    )
}

/// The page's theme from Ochre theme `colors` (a missing role falls back to the default
/// palette): app tokens, except `--accent` is the brand color rather than a neutral hover
/// surface. T3's `htmlRenderTheme`.
pub fn theme(colors: &Colors, dark: bool) -> Theme {
    theme_with_fonts(colors, dark, "", "")
}

/// A font setting as CSS families, then the default stack (T3's `appearanceFontStack`).
fn font_stack(custom: &str, default: &str) -> String {
    let families: Vec<String> = custom
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| {
            let quoted = name.len() > 1
                && ((name.starts_with('"') && name.ends_with('"'))
                    || (name.starts_with('\'') && name.ends_with('\'')));
            let bare = name.starts_with(|c: char| c.is_ascii_alphabetic())
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
            if quoted || bare {
                name.to_owned()
            } else {
                format!("\"{}\"", name.replace('"', ""))
            }
        })
        .collect();
    if families.is_empty() {
        default.to_owned()
    } else {
        format!("{}, {default}", families.join(", "))
    }
}

/// [`theme`] with the person's interface and code fonts in front of the defaults.
pub fn theme_with_fonts(colors: &Colors, dark: bool, sans: &str, mono: &str) -> Theme {
    let defaults = themes::default_colors(if dark { Mode::Dark } else { Mode::Light });
    let role = |name: &str| -> String {
        colors
            .get(name)
            .or_else(|| defaults.get(name))
            .cloned()
            .unwrap_or_default()
    };
    let fixed = if dark { &DARK } else { &LIGHT };
    let accent = graphic_color_on(&role("accent"), &role("canvas"));
    let mut variables: Vec<(String, String)> = Vec::new();
    let mut set = |name: &str, value: String| variables.push((name.to_owned(), value));
    set("--background", role("canvas"));
    set("--foreground", role("text"));
    set("--muted", role("muted"));
    set("--muted-foreground", role("mutedForeground"));
    set("--card", role("surface"));
    set("--card-foreground", role("text"));
    set("--popover", role("surfaceOverlay"));
    set("--popover-foreground", role("text"));
    set("--secondary", role("secondary"));
    set("--secondary-foreground", role("secondaryForeground"));
    set("--border", role("border"));
    set("--input", role("input"));
    set("--ring", role("focus"));
    set("--primary", role("messageAction"));
    set("--primary-foreground", role("messageActionForeground"));
    set("--accent", accent.clone());
    set("--accent-foreground", role("accentForeground"));
    set("--accent-surface", role("accentSurface"));
    set(
        "--accent-surface-foreground",
        role("accentSurfaceForeground"),
    );
    set("--destructive", role("error"));
    set("--destructive-foreground", role("errorForeground"));
    set("--destructive-surface", role("errorSurface"));
    set("--warning", role("warning"));
    set("--warning-foreground", role("warningForeground"));
    set("--warning-surface", role("warningSurface"));
    set("--success", fixed.success.into());
    set("--success-foreground", fixed.success_foreground.into());
    set("--info", fixed.info.into());
    set("--info-foreground", fixed.info_foreground.into());
    set("--code-background", role("codeBackground"));
    set("--code-foreground", role("codeForeground"));
    set("--chart-1", accent);
    for (index, color) in fixed.chart.iter().enumerate() {
        set(&format!("--chart-{}", index + 2), (*color).into());
    }
    set("--radius", "0.625rem".into());
    set("--font-sans", font_stack(sans, DEFAULT_SANS));
    set("--font-mono", font_stack(mono, DEFAULT_MONO));
    Theme { dark, variables }
}

/// The default theme of an appearance: the palette a page falls back to before its host sends
/// the live one.
pub fn default_theme(dark: bool) -> Theme {
    theme(
        themes::default_colors(if dark { Mode::Dark } else { Mode::Light }),
        dark,
    )
}

pub fn theme_guide() -> String {
    [
        "Use theme CSS variables on :root, not fixed colors:",
        "--background, --foreground, --muted, --card, --popover, --secondary, --border, --ring, --primary, --accent, --destructive, --warning, --success, --info, --code-background",
        "(most have a matching -foreground; accent, destructive, and warning also have -surface),",
        "--chart-1 to --chart-6, --radius, --font-sans, --font-mono.",
        "The base sheet sets background, text, and font.",
    ]
    .join(" ")
}

pub fn layout_guide() -> String {
    [
        format!(
            "Frame width is reply width ({COLUMN_WIDTH}px desktop, about 360px phones), on the thread background."
        ),
        "Leave html, body, and the outer element with no background color, no outer card, border, banner title, or side padding. This wins over any rule that sets a page background.".to_owned(),
        "Ochre adds an overridable 8px html gutter for selection rings and shadows. Use fluid widths within it.".to_owned(),
        "A box that needs its own background gets 16px padding and var(--radius) corners. Give charts fixed pixel heights.".to_owned(),
        "Let content set the height. Do not use vh units or height:100% on html or body. Both are rejected or loop.".to_owned(),
    ]
    .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_theme_maps_ochres_roles_onto_shadcn_variables() {
        let mut colors = Colors::new();
        colors.insert("canvas".into(), "#101010".into());
        colors.insert("text".into(), "#eeeeee".into());
        colors.insert("messageAction".into(), "#abcdef".into());
        colors.insert("focus".into(), "#123456".into());
        let theme = theme(&colors, true);
        assert_eq!(theme.get("--background"), Some("#101010"));
        assert_eq!(theme.get("--foreground"), Some("#eeeeee"));
        assert_eq!(theme.get("--card-foreground"), Some("#eeeeee"));
        assert_eq!(theme.get("--primary"), Some("#abcdef"));
        assert_eq!(theme.get("--ring"), Some("#123456"));
        // A role the theme lacks takes the default palette's.
        assert!(theme.get("--border").is_some_and(|v| !v.is_empty()));
        assert_eq!(theme.get("--chart-2"), Some("#2dd4bf"));
        assert_eq!(theme.get("--chart-6"), Some("#a3e635"));
        assert_eq!(theme.get("--success-foreground"), Some("#34d399"));
        assert_eq!(theme.get("--radius"), Some("0.625rem"));
        assert_eq!(theme.get("--chart-1"), theme.get("--accent"));
        assert_eq!(theme.appearance(), "dark");
    }

    #[test]
    fn the_light_theme_has_the_light_fixed_colors() {
        let theme = default_theme(false);
        assert_eq!(theme.get("--chart-2"), Some("#0d9488"));
        assert_eq!(theme.get("--info-foreground"), Some("#1d4ed8"));
        assert_eq!(theme.appearance(), "light");
    }

    #[test]
    fn a_dark_accent_is_lightened_until_lines_show_on_a_dark_canvas() {
        let accent = graphic_color_on("#1a1a40", "#0a0a0a");
        assert_ne!(accent, "#1a1a40");
        let (ink, paper) = (
            parse_hex(&accent).expect("hex"),
            parse_hex("#0a0a0a").expect("hex"),
        );
        assert!(contrast(ink, paper) >= 3.0, "{accent}");
        // Already visible, or not a hex color: untouched.
        assert_eq!(graphic_color_on("#ffcc00", "#0a0a0a"), "#ffcc00");
        assert_eq!(
            graphic_color_on("oklch(0.3 0.1 20)", "#0a0a0a"),
            "oklch(0.3 0.1 20)"
        );
    }

    #[test]
    fn the_fragment_is_uri_encoded_json() {
        let fragment = default_theme(true).fragment();
        assert!(fragment.starts_with("#ochre-theme=%7B%22appearance%22%3A%22dark%22"));
        assert!(!fragment[1..].contains(['{', '"', ' ', '&']));
    }

    #[test]
    fn the_persons_fonts_come_before_the_defaults() {
        let colors = Colors::new();
        let var = |t: &Theme, name: &str| {
            t.variables
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        let t = theme_with_fonts(&colors, true, "Fira Sans, 'Open Sans'", "JetBrains Mono");
        assert_eq!(
            var(&t, "--font-sans"),
            format!("\"Fira Sans\", 'Open Sans', {DEFAULT_SANS}")
        );
        assert_eq!(
            var(&t, "--font-mono"),
            format!("\"JetBrains Mono\", {DEFAULT_MONO}")
        );
        assert_eq!(var(&theme(&colors, true), "--font-sans"), DEFAULT_SANS);
    }
}
