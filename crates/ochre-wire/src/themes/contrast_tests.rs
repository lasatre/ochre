//! What the built-in themes' colors must keep: text at 4.5:1, controls and focus rings at 3:1.

use super::palette::{contrast, oklch_to_rgb, parse};
use super::{Mode, Theme, built_in};

const TEXT: &[(&str, &str)] = &[
    ("text", "canvas"),
    ("text", "surface"),
    ("textMuted", "canvas"),
    ("mutedForeground", "canvas"),
    ("mutedForeground", "surface"),
    ("mutedForeground", "accentSurface"),
    ("secondaryLabel", "canvas"),
    ("placeholder", "surface"),
    ("accent", "canvas"),
    ("accent", "messageSurface"),
    ("accentForeground", "accent"),
    ("accentSurfaceForeground", "accentSurface"),
    ("secondaryForeground", "secondary"),
    ("messageForeground", "messageSurface"),
    ("messageActionForeground", "messageAction"),
    ("messageActionForeground", "messageActionHover"),
    ("errorForeground", "canvas"),
    ("errorForeground", "errorSurface"),
    ("warningForeground", "canvas"),
    ("warningForeground", "warningSurface"),
    ("warningForeground", "sidebar"),
    ("updateForeground", "updateSurface"),
    ("codeForeground", "codeBackground"),
    ("sidebarForeground", "sidebar"),
    ("sidebarForeground", "sidebarRowActive"),
    ("sidebarMutedForeground", "sidebar"),
    ("sidebarMutedForeground", "sidebarRowHover"),
    ("sidebarMutedForeground", "sidebarRowActive"),
    ("terminalForeground", "terminalBackground"),
    ("terminalForeground", "terminalSelection"),
    ("searchMatchForeground", "searchMatchBackground"),
    ("searchMatchActiveForeground", "searchMatchActiveBackground"),
];

const CONTROLS: &[(&str, &str)] = &[
    ("messageAction", "canvas"),
    ("messageAction", "surface"),
    ("focus", "canvas"),
    ("focus", "surface"),
    ("focus", "sidebar"),
    ("iconMuted", "canvas"),
    ("terminalCursor", "terminalBackground"),
];

/// T3's palettes, kept as they are: pairs that miss their mark. Nothing new belongs here.
const KNOWN: &[&str] = &[
    "neutral light mutedForeground/accentSurface",
    "neutral dark accent/canvas",
    "neutral dark accent/messageSurface",
    "blossom light accent/canvas",
    "blossom light accent/messageSurface",
    "blossom light warningForeground/sidebar",
    "blossom dark accent/canvas",
    "blossom dark accent/messageSurface",
    "blossom dark messageAction/canvas",
    "blossom dark messageAction/surface",
    "grove light mutedForeground/accentSurface",
    "grove light accent/messageSurface",
    "grove light warningForeground/sidebar",
    "grove light sidebarMutedForeground/sidebarRowHover",
    "grove light sidebarMutedForeground/sidebarRowActive",
    "grove dark mutedForeground/accentSurface",
    "grove dark accent/messageSurface",
    "grove dark sidebarMutedForeground/sidebarRowHover",
    "grove dark sidebarMutedForeground/sidebarRowActive",
    "ocean light mutedForeground/accentSurface",
    "ocean light accent/messageSurface",
    "ocean light warningForeground/sidebar",
    "ocean light sidebarMutedForeground/sidebarRowHover",
    "ocean light sidebarMutedForeground/sidebarRowActive",
    "ocean dark mutedForeground/accentSurface",
    "ocean dark accent/messageSurface",
    "ocean dark sidebarMutedForeground/sidebarRowHover",
    "ocean dark sidebarMutedForeground/sidebarRowActive",
    "ember light mutedForeground/accentSurface",
    "ember light accent/messageSurface",
    "ember light warningForeground/sidebar",
    "ember light sidebarMutedForeground/sidebarRowHover",
    "ember light sidebarMutedForeground/sidebarRowActive",
    "ember dark mutedForeground/accentSurface",
    "ember dark accent/messageSurface",
    "ember dark sidebarMutedForeground/sidebarRowHover",
    "ember dark sidebarMutedForeground/sidebarRowActive",
    "iris light mutedForeground/accentSurface",
    "iris light accent/messageSurface",
    "iris light warningForeground/sidebar",
    "iris light sidebarMutedForeground/sidebarRowHover",
    "iris light sidebarMutedForeground/sidebarRowActive",
    "iris dark mutedForeground/accentSurface",
    "iris dark accent/messageSurface",
    "iris dark sidebarMutedForeground/sidebarRowHover",
    "iris dark sidebarMutedForeground/sidebarRowActive",
];

fn ratio(theme: &Theme, mode: Mode, front: &str, back: &str) -> f64 {
    let rgb = |role: &str| {
        let color = theme.colors_for(mode).and_then(|c| c.get(role));
        let color = color.and_then(|c| parse(c)).expect("a color");
        oklch_to_rgb(color.color, true)
    };
    contrast(rgb(front), rgb(back))
}

#[test]
fn built_in_themes_can_be_read() {
    let mut low = Vec::new();
    for theme in built_in() {
        for mode in [Mode::Light, Mode::Dark] {
            for (pairs, least) in [(TEXT, 4.5), (CONTROLS, 3.0)] {
                for (front, back) in pairs {
                    if ratio(theme, mode, front, back) < least {
                        low.push(format!("{} {} {front}/{back}", theme.id, mode.as_str()));
                    }
                }
            }
        }
    }
    assert_eq!(low, KNOWN);
}

#[test]
fn a_warning_is_not_taken_for_ochres_accent_or_an_error() {
    let ochre = &built_in()[0];
    assert_eq!(ochre.id, "default");
    for mode in [Mode::Light, Mode::Dark] {
        let colors = ochre.colors_for(mode).expect("both");
        let hue = |role: &str| parse(&colors[role]).expect("a color").color.h;
        for (accent, warning, error) in [
            ("messageAction", "warning", "error"),
            ("accent", "warningForeground", "errorForeground"),
        ] {
            let (accent, warning, error) = (hue(accent), hue(warning), hue(error));
            assert!(accent - warning > 20.0, "{mode:?}: {accent} {warning}");
            assert!(warning - error > 12.0, "{mode:?}: {warning} {error}");
        }
    }
}
