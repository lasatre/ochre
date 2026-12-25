//! Themes: the built-in ones (`resources/themes.json`: Ochre's own, T3's stock look as Neutral, and
//! the rest of T3's `themePalettes.ts`) and the user's own, in T3's theme file format (`version: 1`).

pub mod openvsx;
pub mod palette;
pub mod vscode;

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub const FILE_VERSION: u64 = 1;

/// T3's `THEME_GUIDE`, for agents writing theme files (Ochre has no custom CSS).
pub const GUIDE: &str = "Themes restyle Ochre's whole window.

Colors: `canvas` and `accent` (hex) derive a full palette. `colors` overrides single roles, and `variants.light` or `variants.dark` does that for the other appearance. Colors are literal CSS colors such as #1e1e2e or oklch(0.62 0.2 280).
Roles: canvas, chrome, toolbar, toolbarForeground, toolbarBorder, toolbarControl, toolbarControlForeground, toolbarControlHover, surface, surfaceRaised, surfaceOverlay, text, textMuted, border, input, focus, accent, accentForeground, secondary, secondaryForeground, muted, mutedForeground, placeholder, secondaryLabel, iconMuted, error, errorForeground, errorSurface, warning, warningForeground, warningSurface, update, updateForeground, updateSurface, accentSurface, accentSurfaceForeground, messageSurface, messageForeground, messageAction, messageActionForeground, messageActionHover, codeBackground, codeForeground, searchMatchBackground, searchMatchForeground, searchMatchActiveBackground, searchMatchActiveForeground, sidebar, sidebarForeground, sidebarMutedForeground, sidebarControlSurface, sidebarRowHover, sidebarRowActive, sidebarRowSelected, sidebarBorder, terminalBackground, terminalForeground, terminalCursor, terminalSelection, terminalScrollbar, terminalScrollbarHover.

You cannot see the result. Make small changes, then ask the user how it looks.
To undo, set `default`, the stock theme, or another built-in theme.";

/// A theme's colors: T3's color roles (`canvas`, `sidebarRowActive`, ...) to CSS colors.
pub type Colors = BTreeMap<String, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Light,
    Dark,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::Light,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Collection {
    pub id: String,
    pub label: String,
}

/// T3's `ThemeDefinition`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Theme {
    pub id: String,
    pub label: String,
    pub appearance: Mode,
    pub colors: Colors,
    /// The other appearance, when the theme has one.
    pub variant: Option<Colors>,
    pub collection: Option<Collection>,
    pub managed: bool,
    pub built_in: bool,
}

impl Theme {
    /// The colors for one appearance, when the theme has it.
    pub fn colors_for(&self, mode: Mode) -> Option<&Colors> {
        if mode == self.appearance {
            Some(&self.colors)
        } else {
            self.variant.as_ref()
        }
    }

    pub fn modes(&self) -> Vec<Mode> {
        [Mode::Light, Mode::Dark]
            .into_iter()
            .filter(|m| self.colors_for(*m).is_some())
            .collect()
    }
}

#[derive(Deserialize)]
struct RawBuiltIn {
    id: String,
    label: String,
    light: Colors,
    dark: Colors,
}

pub fn built_in() -> &'static [Theme] {
    static THEMES: OnceLock<Vec<Theme>> = OnceLock::new();
    THEMES.get_or_init(|| {
        let raw: Vec<RawBuiltIn> =
            serde_json::from_str(include_str!("../../resources/themes.json")).unwrap_or_default();
        raw.into_iter()
            .map(|t| Theme {
                id: t.id,
                label: t.label,
                appearance: Mode::Light,
                colors: t.light,
                variant: Some(t.dark),
                collection: None,
                managed: false,
                built_in: true,
            })
            .collect()
    })
}

/// Every color role, in T3's order.
pub fn roles() -> Vec<&'static str> {
    static ROLES: OnceLock<Vec<String>> = OnceLock::new();
    ROLES
        .get_or_init(|| {
            let raw: Vec<Map<String, Value>> =
                serde_json::from_str(include_str!("../../resources/themes.json"))
                    .unwrap_or_default();
            raw.first()
                .and_then(|t| t.get("light"))
                .and_then(Value::as_object)
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default()
        })
        .iter()
        .map(String::as_str)
        .collect()
}

/// T3's `getDefaultThemeColors`: the Blossom palette (T3's "T3 Chat") of an appearance.
pub fn default_colors(mode: Mode) -> &'static Colors {
    let t = built_in()
        .iter()
        .find(|t| t.id == "blossom")
        .unwrap_or(&built_in()[0]);
    t.colors_for(mode).unwrap_or(&t.colors)
}

/// Ids custom themes may not take: the built-ins, T3's old aliases, and the app's own words.
pub fn is_reserved(id: &str) -> bool {
    matches!(
        id,
        "system"
            | "light"
            | "dark"
            | "t3-chat"
            | "t3-chat-dark"
            | "t3-grove"
            | "t3-ocean"
            | "t3-ember"
            | "t3-iris"
            | "__preview"
    ) || built_in().iter().any(|t| t.id == id)
}

/// T3's theme id aliases: its old ids for the built-ins.
pub fn canonical_id(id: &str) -> &str {
    match id {
        "t3-chat" | "t3-chat-dark" => "blossom",
        "t3-grove" => "grove",
        "t3-ocean" => "ocean",
        "t3-ember" => "ember",
        "t3-iris" => "iris",
        other => other,
    }
}

fn is_id(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 48
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

fn is_label(s: &str) -> bool {
    let n = s.trim().chars().count();
    n > 0 && n <= 48
}

/// T3's `themeIdFromName`.
pub fn id_from_name(name: &str) -> String {
    let label = name.trim().to_lowercase();
    let mut out = String::new();
    let mut dash = false;
    for c in label.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(c);
        } else {
            dash = true;
        }
    }
    let out: String = out.chars().take(48).collect();
    let out = out.trim_end_matches('-').to_owned();
    if !out.is_empty() {
        return out;
    }
    if label.is_empty() {
        return "custom-theme".into();
    }
    // Names without ASCII letters or digits still need independent, stable ids.
    let mut hash: u32 = 2_166_136_261;
    for unit in label.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(16_777_619);
    }
    format!("theme-{}", base36(hash))
}

fn base36(mut n: u32) -> String {
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(digits[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

fn overrides(value: &Value) -> Result<Colors, String> {
    let Some(map) = value.as_object() else {
        return Err("Theme colors must be objects.".into());
    };
    let roles = roles();
    let mut out = Colors::new();
    for (role, color) in map {
        if !roles.contains(&role.as_str()) {
            return Err(format!("\"{role}\" is not a supported theme color role."));
        }
        let Some(c) = color.as_str().and_then(palette::canonical) else {
            return Err(format!(
                "The color for \"{role}\" must be a literal CSS color such as oklch(0.62 0.2 280)."
            ));
        };
        out.insert(role.clone(), c);
    }
    if out.is_empty() {
        return Err("Add at least one color role to the theme file.".into());
    }
    Ok(out)
}

fn seed<'a>(name: &str, value: &'a Value) -> Result<&'a str, String> {
    value
        .as_str()
        .filter(|v| palette::canonical(v).is_some())
        .ok_or_else(|| format!("The theme's \"{name}\" must be a literal CSS color."))
}

fn collection(value: &Value) -> Option<Collection> {
    let id = value.get("id")?.as_str()?;
    let label = value.get("label")?.as_str()?;
    let ok_id = id.len() <= 128
        && id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-'));
    (ok_id && is_label(label)).then(|| Collection {
        id: id.to_owned(),
        label: label.trim().to_owned(),
    })
}

/// T3's `parseThemeFile`: a theme file's JSON, with T3's error messages.
pub fn parse_file(value: &Value) -> Result<Theme, String> {
    let Some(obj) = value.as_object() else {
        return Err("Theme files must contain a JSON object.".into());
    };
    if obj.get("version").and_then(Value::as_u64) != Some(FILE_VERSION) {
        return Err(format!(
            "This theme file uses an unsupported version. Expected {FILE_VERSION}."
        ));
    }
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .filter(|n| is_label(n))
        .ok_or("Theme files need a name (48 characters or fewer).")?;
    let appearance = obj
        .get("appearance")
        .and_then(Value::as_str)
        .and_then(Mode::parse)
        .ok_or("Theme files need an appearance of \"light\" or \"dark\".")?;
    let raw_colors = obj
        .get("colors")
        .filter(|c| c.is_object())
        .ok_or("Theme files need a colors object.")?;
    let id = match obj.get("id") {
        None => id_from_name(name),
        Some(v) => v.as_str().unwrap_or_default().to_owned(),
    };
    if !is_id(&id) {
        return Err("Theme ids may only contain lowercase letters, numbers, and hyphens.".into());
    }
    if is_reserved(&id) {
        return Err(format!("The theme id \"{id}\" is reserved."));
    }
    let set = overrides(raw_colors)?;
    let coll = obj.get("collection").map(collection);
    if matches!(coll, Some(None)) {
        return Err("Theme collections need a valid id and label.".into());
    }
    let mut colors = match (obj.get("canvas"), obj.get("accent")) {
        (Some(c), Some(a)) => palette::vivid(
            appearance == Mode::Dark,
            seed("canvas", c)?,
            seed("accent", a)?,
            default_colors(appearance),
        ),
        _ => default_colors(appearance).clone(),
    };
    colors.extend(set);
    let mut variant = None;
    if let Some(v) = obj.get("variants") {
        let Some(v) = v.as_object() else {
            return Err("Theme variants must be an object.".into());
        };
        for (mode, value) in v {
            let Some(m) = Mode::parse(mode) else {
                return Err("Theme variants may only be named \"light\" or \"dark\".".into());
            };
            if m == appearance {
                return Err(format!(
                    "Theme variants must not repeat the base appearance \"{}\".",
                    appearance.as_str()
                ));
            }
            let mut c = default_colors(m).clone();
            c.extend(overrides(value)?);
            variant = Some(c);
        }
    }
    Ok(Theme {
        id,
        label: name.trim().to_owned(),
        appearance,
        colors,
        variant,
        collection: coll.flatten(),
        managed: obj.get("managed") == Some(&Value::Bool(true)),
        built_in: false,
    })
}

/// Parses theme file text (T3's import path): JSON, then the file format.
pub fn parse_text(text: &str) -> Result<Theme, String> {
    let value: Value = serde_json::from_str(text)
        .map_err(|_| "Theme files must contain valid JSON.".to_owned())?;
    parse_file(&value)
}

fn colors_json(colors: &Colors) -> Value {
    let mut m = Map::new();
    for role in roles() {
        if let Some(c) = colors.get(role) {
            m.insert(
                role.to_owned(),
                Value::String(palette::canonical(c).unwrap_or_else(|| c.clone())),
            );
        }
    }
    Value::Object(m)
}

/// T3's theme file object for a theme.
pub fn to_file(theme: &Theme) -> Value {
    let mut file = json!({
        "version": FILE_VERSION,
        "id": theme.id,
        "name": theme.label,
        "appearance": theme.appearance.as_str(),
        "colors": colors_json(&theme.colors),
    });
    if let Some(v) = &theme.variant {
        file["variants"] = json!({ theme.appearance.other().as_str(): colors_json(v) });
    }
    if let Some(c) = &theme.collection {
        file["collection"] = json!({ "id": c.id, "label": c.label });
    }
    if theme.managed {
        file["managed"] = Value::Bool(true);
    }
    file
}

/// T3's `serializeThemeFile`.
pub fn serialize(theme: &Theme) -> String {
    format!(
        "{}\n",
        serde_json::to_string_pretty(&to_file(theme)).unwrap_or_default()
    )
}

/// T3's `renameTheme`: a copy under `name` and the id it derives; the collection stays behind.
pub fn renamed(theme: &Theme, name: &str) -> Result<Theme, String> {
    let mut file = to_file(theme);
    let obj = file.as_object_mut().ok_or("bad theme")?;
    obj.remove("id");
    obj.remove("collection");
    obj.insert("name".into(), Value::String(name.to_owned()));
    parse_file(&file)
}

#[cfg(test)]
mod contrast_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guide_names_every_role() {
        for role in roles() {
            assert!(
                GUIDE.contains(&format!(" {role},")) || GUIDE.contains(&format!(" {role}.")),
                "{role}"
            );
        }
    }

    #[test]
    fn ids_follow_t3() {
        assert_eq!(id_from_name("  My Theme!! "), "my-theme");
        assert_eq!(id_from_name(""), "custom-theme");
        assert!(id_from_name("日本").starts_with("theme-"));
        assert!(is_reserved("blossom") && is_reserved("t3-chat") && !is_reserved("mine"));
    }

    #[test]
    fn files_round_trip_and_fill_in() {
        let t = parse_text(
            r##"{"version":1,"name":"Dusk","appearance":"dark","canvas":"#101018","accent":"#ff7a59","colors":{"accent":"#ff7a59"},"variants":{"light":{"canvas":"#ffffff"}}}"##,
        )
        .expect("parses");
        assert_eq!(t.id, "dusk");
        assert_eq!(t.colors.len(), roles().len());
        assert_eq!(t.modes(), [Mode::Light, Mode::Dark]);
        let again = parse_text(&serialize(&t)).expect("parses");
        assert_eq!(again, t);
        assert_eq!(
            parse_text(r#"{"version":2}"#).expect_err("fails"),
            "This theme file uses an unsupported version. Expected 1."
        );
        assert_eq!(
            parse_text(
                r##"{"version":1,"name":"x","appearance":"dark","colors":{"nope":"#fff"}}"##
            )
            .expect_err("fails"),
            "\"nope\" is not a supported theme color role."
        );
        assert_eq!(
            parse_text(
                r##"{"version":1,"name":"Blossom","appearance":"dark","colors":{"text":"#fff"}}"##
            )
            .expect_err("fails"),
            "The theme id \"blossom\" is reserved."
        );
    }
}

/// `themes_remove`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeIds {
    pub ids: Vec<String>,
}

/// `theme_search`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeSearch {
    pub query: String,
    pub sort: openvsx::Sort,
}

/// What installing an Open VSX extension gave: its themes and whether it replaced an install.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Installed {
    pub themes: Vec<Theme>,
    pub updated: bool,
}

/// An extension's icon, when it could be fetched.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Icon {
    pub bytes: Option<Vec<u8>>,
}
