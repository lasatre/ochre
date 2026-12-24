//! T3's VS Code theme import (`apps/web/src/vscodeThemeImport.ts`): a VS Code color theme's
//! workbench colors mapped onto T3's roles, over a palette derived from its background.

use serde_json::{Map, Value, json};

use super::palette::{self, Rgb};
use super::{FILE_VERSION, Mode, Theme};

type Rgba = [f64; 4];

/// VS Code theme files are JSONC: comments and trailing commas are allowed.
pub fn parse_jsonc(source: &str) -> Option<Value> {
    // Windows editors put a byte order mark first.
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut out = String::with_capacity(source.len());
    let chars: Vec<char> = source.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            out.push(c);
            i += 1;
            while i < chars.len() {
                out.push(chars[i]);
                if chars[i] == '\\' && i + 1 < chars.len() {
                    out.push(chars[i + 1]);
                    i += 2;
                    continue;
                }
                i += 1;
                if chars[i - 1] == '"' {
                    break;
                }
            }
        } else if c == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 2;
        } else if c == ',' {
            // A trailing comma: the next significant character closes the container.
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if !matches!(chars.get(j), Some('}' | ']')) {
                out.push(c);
            }
            i += 1;
        } else {
            out.push(c);
            i += 1;
        }
    }
    serde_json::from_str(&out).ok()
}

/// T3's `isVsCodeThemeFile`.
pub fn is_vscode(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    if obj.get("version").and_then(Value::as_u64) == Some(FILE_VERSION) {
        return false;
    }
    let workbench = obj
        .get("colors")
        .and_then(Value::as_object)
        .is_some_and(|c| c.keys().any(|k| k.contains('.')));
    workbench || obj.get("tokenColors").is_some_and(Value::is_array)
}

/// T3's `parseThemeImport`: a T3 theme file or a VS Code theme.
pub fn parse_import(source: &str) -> Result<Theme, String> {
    let value = parse_jsonc(source).ok_or("That theme file is not valid JSON.")?;
    if is_vscode(&value) {
        parse_vscode(&value)
    } else {
        super::parse_file(&value)
    }
}

fn color_function(value: &str) -> Option<Rgba> {
    let inner = value.strip_prefix("color(")?.strip_suffix(')')?.trim();
    let (space, body) = inner.split_once(char::is_whitespace)?;
    let space = space.to_ascii_lowercase();
    let (channels, alpha) = match body.split_once('/') {
        Some((c, a)) => (c, Some(a.trim())),
        None => (body, None),
    };
    let num = |p: &str| -> Option<f64> {
        match p.strip_suffix('%') {
            Some(v) => v.parse::<f64>().ok().map(|v| v / 100.0),
            None => p.parse().ok(),
        }
    };
    let ch: Vec<f64> = channels
        .split_whitespace()
        .map(num)
        .collect::<Option<_>>()?;
    let [r, g, b] = ch[..] else { return None };
    let a = match alpha {
        Some(a) => num(a)?,
        None => 1.0,
    }
    .clamp(0.0, 1.0);
    match space.as_str() {
        "srgb" => Some([r * 255.0, g * 255.0, b * 255.0, a]),
        "display-p3" => {
            let dec = |v: f64| {
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            let enc = |v: f64| {
                let v = v.clamp(0.0, 1.0);
                255.0
                    * if v <= 0.003_130_8 {
                        v * 12.92
                    } else {
                        1.055 * v.powf(1.0 / 2.4) - 0.055
                    }
            };
            let (lr, lg, lb) = (dec(r), dec(g), dec(b));
            Some([
                enc(1.224_940_176_280_5 * lr - 0.224_940_176_280_5 * lg),
                enc(-0.042_056_961_239 * lr + 1.042_056_961_239 * lg),
                enc(-0.019_637_554_764_3 * lr - 0.078_636_065_501_2 * lg + 1.098_273_620_265_6 * lb),
                a,
            ])
        }
        _ => None,
    }
}

fn parse_color(value: Option<&Value>) -> Option<Rgba> {
    let s = value?.as_str()?.trim();
    if s.starts_with("color(") {
        return color_function(s);
    }
    let hex = s.strip_prefix('#').unwrap_or(s);
    if !matches!(hex.len(), 3 | 4 | 6 | 8) || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let short = |i: usize| f64::from(u8::from_str_radix(&hex[i..=i].repeat(2), 16).unwrap_or(0));
    let pair = |i: usize| f64::from(u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or(0));
    Some(if hex.len() <= 4 {
        let a = if hex.len() == 4 {
            short(3) / 255.0
        } else {
            1.0
        };
        [short(0), short(1), short(2), a]
    } else {
        let a = if hex.len() == 8 { pair(6) / 255.0 } else { 1.0 };
        [pair(0), pair(2), pair(4), a]
    })
}

fn rgb_of(c: Rgba) -> Rgb {
    Rgb {
        r: c[0],
        g: c[1],
        b: c[2],
    }
}

fn flatten(c: Rgba, base: Rgb) -> String {
    if c[3] >= 1.0 {
        return palette::rgb_hex(rgb_of(c));
    }
    palette::rgb_hex(palette::flatten_over(c, base))
}

fn hex_rgb(value: &str) -> Rgb {
    palette::to_hex(value)
        .and_then(|h| parse_color(Some(&Value::String(h))))
        .map_or(
            Rgb {
                r: 0.0,
                g: 0.0,
                b: 0.0,
            },
            rgb_of,
        )
}

/// The Send button's hover: the theme's when its label stays readable on it, else the button
/// color shaded away from the label.
fn action_hover(action: &str, foreground: &str, themed: Option<String>) -> String {
    let (action_rgb, label) = (hex_rgb(action), hex_rgb(foreground));
    let readable = |c: &str| palette::contrast(label, hex_rgb(c)) >= 4.5;
    if let Some(hover) = themed.filter(|c| readable(c)) {
        return hover;
    }
    // Shading away from the label only adds contrast. The other direction is for a black or
    // white button, which has no room left to move away.
    let shades = if palette::luminance(label) > palette::luminance(action_rgb) {
        [0.0, 255.0]
    } else {
        [255.0, 0.0]
    };
    shades
        .into_iter()
        .map(|shade| {
            let mix = |v: f64| v + (shade - v) * 0.12;
            palette::rgb_hex(Rgb {
                r: mix(action_rgb.r),
                g: mix(action_rgb.g),
                b: mix(action_rgb.b),
            })
        })
        .find(|c| c != action && readable(c))
        .unwrap_or_else(|| action.to_owned())
}

/// T3's `humanizeThemeName`: `one-dark_pro` reads as `One Dark Pro`.
pub fn humanize(raw: &str) -> String {
    let t = raw.trim();
    if t.contains(char::is_whitespace) || !t.contains(['-', '_', '.']) {
        return t.to_owned();
    }
    t.split(['-', '_', '.'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Cuts a name to T3's 48 characters.
pub fn truncate(value: &str) -> String {
    value.chars().take(48).collect()
}

fn name_of(obj: &Map<String, Value>) -> String {
    for key in ["displayName", "name"] {
        if let Some(s) = obj.get(key).and_then(Value::as_str) {
            let t = truncate(&humanize(s));
            if !t.is_empty() {
                return t;
            }
        }
    }
    "VS Code theme".into()
}

/// T3's `parseVsCodeThemeFile`.
pub fn parse_vscode(value: &Value) -> Result<Theme, String> {
    let obj = value
        .as_object()
        .ok_or("Theme files must contain a JSON object.")?;
    let empty = Map::new();
    let colors = obj
        .get("colors")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let pick = |keys: &[&str]| keys.iter().find_map(|k| parse_color(colors.get(*k)));
    let solid_over = |base: Rgb, keys: &[&str]| pick(keys).map(|c| flatten(c, base));

    let canvas_c = pick(&["editor.background", "editorPane.background"]).ok_or(
        "That VS Code theme has no \"editor.background\" color, so there is nothing to build a palette from.",
    )?;
    let canvas = rgb_of(canvas_c);
    let appearance = match obj
        .get("type")
        .and_then(Value::as_str)
        .map(str::to_lowercase)
        .as_deref()
    {
        Some("light" | "hc-light") => Mode::Light,
        Some("dark" | "hc-black") => Mode::Dark,
        _ if palette::luminance(canvas) < 0.179 => Mode::Dark,
        _ => Mode::Light,
    };
    let dark = appearance == Mode::Dark;
    let canvas_hex = palette::rgb_hex(canvas);
    let raised_candidate = solid_over(canvas, &["editorWidget.background", "dropdown.background"]);
    let apart = |a: &str, b: &str| palette::contrast(hex_rgb(a), hex_rgb(b)) >= 1.1;
    let clears =
        |c: &str| apart(c, &canvas_hex) && raised_candidate.as_deref().is_none_or(|r| apart(c, r));

    let standard = |role: &str| {
        super::built_in()[0]
            .colors_for(appearance)
            .and_then(|c| c.get(role))
            .cloned()
            .unwrap_or_default()
    };
    let mut accent = None;
    for key in [
        "focusBorder",
        "button.background",
        "textLink.foreground",
        "activityBarBadge.background",
        "progressBar.background",
        "badge.background",
    ] {
        let Some(c) = parse_color(colors.get(key)) else {
            continue;
        };
        let hex = flatten(c, canvas);
        if clears(&hex) {
            accent = Some((c, hex));
            break;
        }
    }
    let (accent_c, accent_hex) = match accent {
        Some(a) => a,
        None => {
            let std_hex = palette::to_hex(&standard("accent")).unwrap_or("#888888".into());
            let hex = [std_hex.clone(), "#ffffff".into(), "#000000".into()]
                .into_iter()
                .find(|c| clears(c))
                .unwrap_or(std_hex);
            (
                parse_color(Some(&Value::String(hex.clone()))).unwrap_or([0.0, 0.0, 0.0, 1.0]),
                hex,
            )
        }
    };
    let muted_accent = flatten([accent_c[0], accent_c[1], accent_c[2], 0.2], canvas);
    let derived = palette::vivid(
        dark,
        &canvas_hex,
        &muted_accent,
        super::default_colors(appearance),
    );
    let d = |role: &str| derived.get(role).cloned().unwrap_or_default();
    let sidebar_hex = solid_over(canvas, &["sideBar.background", "activityBar.background"])
        .unwrap_or_else(|| d("sidebar"));
    let sidebar = hex_rgb(&sidebar_hex);
    let terminal_hex = solid_over(canvas, &["terminal.background", "panel.background"])
        .unwrap_or_else(|| d("terminalBackground"));
    let terminal = hex_rgb(&terminal_hex);

    let readable_on = |surface: &str, fallback: String, keys: &[&str]| -> String {
        let s = hex_rgb(surface);
        let ok = |c: &str| palette::contrast(hex_rgb(c), s) >= 4.5;
        if let Some(c) = solid_over(s, keys).filter(|c| ok(c)) {
            return c;
        }
        if ok(&fallback) {
            return fallback;
        }
        if palette::luminance(s) < 0.179 {
            "#ffffff".into()
        } else {
            "#000000".into()
        }
    };
    // Status colors also fill destructive buttons with white text, so a dim one is lightened
    // along its hue; one hidden in the canvas has no hue to keep, so the derived color stands in.
    let status = |fallback: String, keys: &[&str]| {
        let base = solid_over(canvas, keys)
            .filter(|c| apart(c, &canvas_hex))
            .unwrap_or(fallback);
        palette::readable_on(&base, &canvas_hex, 4.5)
    };

    let raised_hex = raised_candidate
        .clone()
        .unwrap_or_else(|| d("surfaceRaised"));
    // Checked tracks use messageAction; resolve it before the unchecked input role.
    let action_hex = solid_over(canvas, &["button.background"])
        .filter(|b| apart(b, &canvas_hex) && apart(b, &raised_hex))
        .unwrap_or_else(|| accent_hex.clone());
    let mut input_hex = [
        d("input"),
        d("surfaceRaised"),
        standard("input"),
        "#000000".into(),
        "#ffffff".into(),
        "#808080".into(),
    ]
    .into_iter()
    .find(|c| apart(c, &canvas_hex) && apart(c, &action_hex))
    .unwrap_or("#808080".into());
    for key in ["input.background", "input.border"] {
        if let Some(c) =
            solid_over(canvas, &[key]).filter(|c| apart(c, &canvas_hex) && apart(c, &action_hex))
        {
            input_hex = c;
            break;
        }
    }
    let search = solid_over(canvas, &["editor.findMatchHighlightBackground"])
        .unwrap_or_else(|| d("searchMatchBackground"));
    let search_active = solid_over(canvas, &["editor.findMatchBackground"])
        .unwrap_or_else(|| d("searchMatchActiveBackground"));

    let action_foreground = readable_on(
        &action_hex,
        d("messageActionForeground"),
        &["button.foreground"],
    );
    let action_hover = action_hover(
        &action_hex,
        &action_foreground,
        // The theme's hover goes with its button color only.
        solid_over(canvas, &["button.hoverBackground"]).filter(|hover| {
            solid_over(canvas, &["button.background"]).is_some_and(|b| b == action_hex)
                && apart(hover, &canvas_hex)
                && apart(hover, &raised_hex)
        }),
    );

    let over =
        |base: Rgb, keys: &[&str], role: &str| solid_over(base, keys).unwrap_or_else(|| d(role));
    let overrides: Vec<(&str, String)> = vec![
        ("canvas", canvas_hex.clone()),
        (
            "text",
            readable_on(&canvas_hex, d("text"), &["editor.foreground", "foreground"]),
        ),
        (
            "textMuted",
            readable_on(
                &canvas_hex,
                d("textMuted"),
                &["descriptionForeground", "disabledForeground"],
            ),
        ),
        (
            "surface",
            over(canvas, &["editorWidget.background"], "surface"),
        ),
        ("surfaceRaised", raised_hex.clone()),
        (
            "surfaceOverlay",
            over(
                canvas,
                &[
                    "menu.background",
                    "quickInput.background",
                    "dropdown.background",
                ],
                "surfaceOverlay",
            ),
        ),
        (
            "border",
            over(
                canvas,
                &["panel.border", "editorGroup.border", "contrastBorder"],
                "border",
            ),
        ),
        ("input", input_hex),
        (
            "placeholder",
            readable_on(
                &raised_hex,
                d("placeholder"),
                &["input.placeholderForeground"],
            ),
        ),
        (
            "error",
            status(d("error"), &["editorError.foreground", "errorForeground"]),
        ),
        (
            "warning",
            status(d("warning"), &["editorWarning.foreground"]),
        ),
        (
            "accentSurface",
            over(
                canvas,
                &["list.activeSelectionBackground", "list.hoverBackground"],
                "accentSurface",
            ),
        ),
        (
            "codeBackground",
            over(canvas, &["textCodeBlock.background"], "codeBackground"),
        ),
        ("searchMatchBackground", search.clone()),
        (
            "searchMatchForeground",
            readable_on(
                &search,
                d("searchMatchForeground"),
                &[
                    "editor.findMatchHighlightForeground",
                    "editor.foreground",
                    "foreground",
                ],
            ),
        ),
        ("searchMatchActiveBackground", search_active.clone()),
        (
            "searchMatchActiveForeground",
            readable_on(
                &search_active,
                d("searchMatchActiveForeground"),
                &[
                    "editor.findMatchForeground",
                    "editor.foreground",
                    "foreground",
                ],
            ),
        ),
        ("sidebar", sidebar_hex.clone()),
        (
            "sidebarForeground",
            readable_on(
                &sidebar_hex,
                d("sidebarForeground"),
                &["sideBar.foreground"],
            ),
        ),
        (
            "sidebarBorder",
            over(sidebar, &["sideBar.border"], "sidebarBorder"),
        ),
        (
            "sidebarRowHover",
            over(sidebar, &["list.hoverBackground"], "sidebarRowHover"),
        ),
        (
            "sidebarRowActive",
            over(
                sidebar,
                &["list.inactiveSelectionBackground", "list.hoverBackground"],
                "sidebarRowActive",
            ),
        ),
        (
            "sidebarRowSelected",
            over(
                sidebar,
                &["list.activeSelectionBackground"],
                "sidebarRowSelected",
            ),
        ),
        ("terminalBackground", terminal_hex.clone()),
        (
            "terminalForeground",
            readable_on(
                &terminal_hex,
                d("terminalForeground"),
                &["terminal.foreground"],
            ),
        ),
        (
            "terminalCursor",
            over(
                terminal,
                &["terminalCursor.foreground", "editorCursor.foreground"],
                "terminalCursor",
            ),
        ),
        (
            "terminalSelection",
            over(
                terminal,
                &["terminal.selectionBackground", "editor.selectionBackground"],
                "terminalSelection",
            ),
        ),
        (
            "terminalScrollbar",
            over(
                terminal,
                &["scrollbarSlider.background"],
                "terminalScrollbar",
            ),
        ),
        ("accent", accent_hex.clone()),
        ("focus", accent_hex.clone()),
        ("messageAction", action_hex.clone()),
        ("messageActionForeground", action_foreground),
        ("messageActionHover", action_hover),
        (
            "accentForeground",
            readable_on(&accent_hex, d("accentForeground"), &["button.foreground"]),
        ),
    ];
    let mut all = derived.clone();
    for (k, v) in overrides {
        all.insert(k.to_owned(), v);
    }
    let name = name_of(obj);
    let generated = super::id_from_name(&name);
    let mut file = json!({
        "version": FILE_VERSION,
        "name": name,
        "appearance": appearance.as_str(),
        "colors": all,
    });
    if super::is_reserved(&generated) {
        file["id"] = Value::String(format!("{generated}-vscode"));
    }
    super::parse_file(&file)
}

/// T3's `pairVsCodeThemes`: a light and a dark theme under one name become one theme.
pub fn pair(themes: Vec<Theme>) -> Vec<Theme> {
    let strip = |label: &str| {
        label
            .split_whitespace()
            .filter(|w| !w.eq_ignore_ascii_case("light") && !w.eq_ignore_ascii_case("dark"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut groups: Vec<(String, usize, Vec<Theme>, Vec<Theme>)> = Vec::new();
    let mut out: Vec<(usize, Theme)> = Vec::new();
    for (order, theme) in themes.into_iter().enumerate() {
        let key = strip(&theme.label);
        if theme.modes().len() != 1
            || key == theme.label
            || !key.chars().any(|c| c.is_ascii_alphanumeric())
        {
            out.push((order, theme));
            continue;
        }
        let g = match groups.iter().position(|g| g.0 == key) {
            Some(i) => &mut groups[i],
            None => {
                groups.push((key, order, vec![], vec![]));
                groups.last_mut().expect("just pushed")
            }
        };
        if theme.appearance == Mode::Light {
            g.2.push(theme);
        } else {
            g.3.push(theme);
        }
    }
    for (key, order, light, dark) in groups {
        if let ([l], [d]) = (&light[..], &dark[..]) {
            let file = json!({
                "version": FILE_VERSION,
                "name": key,
                "appearance": "light",
                "colors": l.colors,
                "variants": { "dark": d.colors },
            });
            if let Ok(t) = super::parse_file(&file) {
                out.push((order, t));
                continue;
            }
        }
        out.extend(light.into_iter().chain(dark).map(|t| (order, t)));
    }
    out.sort_by_key(|(o, _)| *o);
    out.into_iter().map(|(_, t)| t).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_a_vscode_theme() {
        let src = r##"{
            // a comment
            "name": "night-owl",
            "type": "dark",
            "colors": {
                "editor.background": "#011627",
                "editor.foreground": "#d6deeb",
                "focusBorder": "#122d42",
                "button.background": "#7e57c2cc",
                "sideBar.background": "#011627",
                "list.hoverBackground": "#01111d",
            },
            "tokenColors": [],
        }"##;
        let t = parse_import(src).expect("parses");
        assert_eq!(t.label, "Night Owl");
        assert_eq!(t.id, "night-owl");
        assert_eq!(t.appearance, Mode::Dark);
        assert_eq!(
            super::super::palette::to_hex(&t.colors["canvas"]).as_deref(),
            Some("#011627")
        );
        assert_eq!(
            parse_import(r##"{"name":"x","colors":{"a.b":"#fff"}}"##).expect_err("fails"),
            "That VS Code theme has no \"editor.background\" color, so there is nothing to build a palette from."
        );
    }

    #[test]
    fn the_send_hover_is_the_buttons_or_a_readable_shade() {
        let hover = |hover: &str| {
            let theme = parse_import(&format!(
                r##"{{"name":"Light","type":"light","colors":{{"editor.background":"#ffffff",
                "button.background":"#007acc","button.foreground":"#ffffff",
                "button.hoverBackground":"{hover}"}}}}"##
            ))
            .expect("parses");
            super::super::palette::to_hex(&theme.colors["messageActionHover"])
        };
        // Unreadable under the white label: shaded away from it instead.
        assert_eq!(hover("#b8b5df").as_deref(), Some("#006bb4"));
        assert_eq!(hover("#005a96").as_deref(), Some("#005a96"));
    }

    #[test]
    fn pairs_light_and_dark() {
        let mk = |name: &str, ty: &str, bg: &str| {
            parse_import(&format!(
                r#"{{"name":"{name}","type":"{ty}","colors":{{"editor.background":"{bg}"}}}}"#
            ))
            .expect("parses")
        };
        let out = pair(vec![
            mk("Solar Light", "light", "#fdf6e3"),
            mk("Solar Dark", "dark", "#002b36"),
        ]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].label, "Solar");
        assert_eq!(out[0].modes().len(), 2);
    }
}
