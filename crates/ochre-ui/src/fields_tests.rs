use ochre_wire::settings::{Appearance, ColorScheme};

use super::*;
use crate::theme;

fn appearance(theme: &str, dark: bool) -> Appearance {
    Appearance {
        light_theme: theme.to_owned(),
        dark_theme: theme.to_owned(),
        color_scheme: if dark {
            ColorScheme::Dark
        } else {
            ColorScheme::Light
        },
        ..Appearance::default()
    }
}

/// How far `line` over `page` is from `page`, in 8-bit steps of the channel that differs most.
fn apart(line: Color, page: Color) -> f32 {
    let (line, page) = (line.premul_srgb(1.0), page.premul_srgb(1.0));
    (0..3)
        .map(|i| (line[i] + page[i] * (1.0 - line[3]) - page[i]).abs() * 255.0)
        .fold(0.0, f32::max)
}

#[test]
fn a_field_stands_out_from_the_page_in_every_theme() {
    for t in theme::themes().iter() {
        for dark in [false, true] {
            let kit = theme::look(&appearance(&t.id, dark), dark).kit;
            let page = kit.c.bg_base;
            let rest = border(&kit, Shown::default());
            assert!(apart(rest, page) >= 12.0, "{} dark={dark}: outline", t.id);
            let focused = Shown {
                focused: true,
                ..Shown::default()
            };
            assert_eq!(border(&kit, focused), kit.c.border_focus);
            assert!(ring(&kit, focused).is_some() && ring(&kit, Shown::default()).is_none());
            // T3: the page's colour in light themes, the outline's at 32% in dark ones.
            if dark {
                assert!((fill(&kit).a - 0.32 * rest.a).abs() < 1e-4);
            } else {
                assert_eq!(fill(&kit), page);
            }
        }
    }
}

#[test]
fn a_field_is_as_tall_as_t3s_with_a_mouse_and_with_a_finger() {
    let look = theme::look(&Appearance::default(), true);
    let mut kit = look.kit;
    assert_eq!(
        kit.metrics.field.map(|m| (m.height, m.radius)),
        Some((32.0, 8.0))
    );
    theme::for_touch(&mut kit, &Appearance::default());
    assert_eq!(
        kit.metrics.field.map(|m| (m.height, m.radius)),
        Some((44.0, 8.0))
    );
}
