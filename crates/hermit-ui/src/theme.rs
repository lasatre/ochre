use rune::{Color, TextStyle, color::hex, oklch};
use rune_kit::{Kit, Radius, StateColors};

pub(crate) fn color(value: &str) -> Color {
    hex(value).unwrap_or(Color::BLACK)
}

fn role(fg: Color) -> StateColors {
    StateColors {
        bg: fg.alpha(0.10),
        fg,
        border: fg.alpha(0.24),
        icon: fg,
    }
}

pub(crate) fn t3(dark: bool) -> Kit {
    let mut kit = Kit::neutral(dark);
    let primary = oklch(if dark { 0.571 } else { 0.488 }, 0.21, 264.0);
    let (background, card, foreground, muted, border, accent, message) = if dark {
        (
            color("#000000"),
            color("#121212"),
            color("#f5f5f5"),
            color("#a3a3a3"),
            Color::WHITE.alpha(0.08),
            Color::WHITE.alpha(0.04),
            color("#1c1c1c"),
        )
    } else {
        (
            color("#fdfdfd"),
            color("#ffffff"),
            color("#18181b"),
            color("#71717a"),
            color("#e4e4e7"),
            color("#f4f4f5"),
            color("#e9e9eb"),
        )
    };
    kit.c.page = background;
    // T3's `.dialog-backdrop`: the background at 64% (dark) or 60% (light).
    kit.c.scrim = background.alpha(if dark { 0.64 } else { 0.60 });
    kit.c.bg_base = background;
    kit.c.bg_deep = background;
    kit.c.layer_01 = card;
    kit.c.layer_02 = message;
    kit.c.layer_03 = accent;
    kit.c.layer_04 = border;
    kit.c.bg_inverse = foreground;
    kit.c.bg_contrast = foreground;
    kit.c.bg_button_neutral = card;
    kit.c.bg_icon_button_contrast = primary;
    kit.c.bg_accent = primary;
    kit.c.submit_fg = Color::WHITE;
    kit.c.submit_icon = Color::WHITE;
    kit.c.text_base = foreground;
    kit.c.text_muted = muted;
    kit.c.text_faint = muted.alpha(if dark { 0.76 } else { 0.82 });
    kit.c.text_inverse = background;
    kit.c.text_contrast = if dark { foreground } else { Color::WHITE };
    kit.c.text_accent = primary;
    kit.c.icon_base = foreground;
    kit.c.icon_muted = muted;
    kit.c.icon_faint = muted.alpha(if dark { 0.72 } else { 0.82 });
    kit.c.icon_inverse = background;
    kit.c.icon_contrast = if dark { foreground } else { Color::WHITE };
    kit.c.icon_accent = primary;
    kit.c.border_muted = border;
    kit.c.border_base = border;
    kit.c.border_strong = if dark {
        Color::WHITE.alpha(0.11)
    } else {
        color("#d4d4d8")
    };
    kit.c.border_focus = primary;
    kit.c.hover = accent;
    kit.c.pressed = if dark {
        Color::WHITE.alpha(0.07)
    } else {
        color("#e4e4e7")
    };
    kit.c.success = role(color(if dark { "#34d399" } else { "#047857" }));
    kit.c.warning = role(color(if dark { "#fbbf24" } else { "#b45309" }));
    kit.c.danger = role(color(if dark { "#f87171" } else { "#dc2626" }));
    kit.c.info = role(color(if dark { "#60a5fa" } else { "#2563eb" }));
    kit.c.surface_base = card;
    kit.c.surface_weak = accent;
    kit.c.surface_hover = accent;
    kit.c.surface_raised = card;
    kit.c.surface_raised_base = card;
    kit.c.surface_raised_hover = accent;
    kit.c.surface_float = card;
    kit.c.surface_disabled = accent;
    kit.c.border_weak = border;
    kit.c.border_hover = kit.c.border_strong;
    kit.c.border_active = primary;
    kit.c.border_disabled = border;
    kit.c.text_strong = foreground;
    kit.c.text_weak = muted;
    kit.c.text_invert_strong = background;
    kit.c.icon_weaker = kit.c.icon_faint;
    kit.c.std_border = kit.c.border_strong;
    kit.c.std_icon = muted;
    kit.c.std_icon_invert = background;
    kit.c.std_icon_strong = foreground;
    kit.c.std_text = foreground;

    let ui = TextStyle::new(14.0, 400.0).lh(22.0);
    let small = TextStyle::new(12.0, 400.0).lh(16.0);
    kit.ty.ui = ui;
    kit.ty.ui_medium = TextStyle {
        weight: 500.0,
        ..ui
    };
    kit.ty.ui_compact = ui.lh(20.0);
    kit.ty.small = small;
    kit.ty.small_medium = TextStyle {
        weight: 500.0,
        ..small
    };
    kit.ty.body = ui.lh(22.4);
    kit.ty.body_medium = TextStyle {
        weight: 500.0,
        ..kit.ty.body
    };
    kit.ty.text_small = ui;
    kit.ty.text_small_medium = TextStyle {
        weight: 500.0,
        ..ui
    };
    kit.ty.text_xsmall = small.lh(18.0);
    kit.ty.text_xsmall_medium = TextStyle {
        weight: 500.0,
        ..kit.ty.text_xsmall
    };
    kit.ty.mono = TextStyle::new(12.0, 400.0).mono().lh(18.0);
    kit.radius = Radius {
        xs: 2.0,
        sm: 4.0,
        md: 6.0,
        lg: 8.0,
        xl: 12.0,
    };
    kit
}
