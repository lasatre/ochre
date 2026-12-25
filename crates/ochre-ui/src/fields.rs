//! The look of T3's `Input`, `Textarea`, `SelectTrigger` and `InputGroup` (`components/ui`), once
//! for the whole app: an outline in the theme's `input` colour, the page's background (in dark
//! themes the `input` colour at 32%), and a ring inside the edge while it has the focus. The
//! kit's own box takes the page's colour and no outline of its own, which a dark theme swallows.

use std::cell::Cell;

use rune::{Color, El, KeyEvent, Shadow, TextEdit, Tx};
use rune_kit::Kit;

thread_local! {
    /// The theme's placeholder colour. A [`Kit`] has no slot for it, and the builders of fields
    /// have only the kit at hand.
    static PLACEHOLDER: Cell<Option<Color>> = const { Cell::new(None) };
}

/// Sets the placeholder colour for the frame being built.
pub(crate) fn begin(placeholder: Color) {
    PLACEHOLDER.with(|p| p.set(Some(placeholder)));
}

/// What a field's box shows.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Shown {
    pub(crate) focused: bool,
    pub(crate) invalid: bool,
    pub(crate) disabled: bool,
}

/// The fill of a field, over whatever it stands on.
pub(crate) fn fill(kit: &Kit) -> Color {
    if kit.dark {
        let input = kit.c.border_strong;
        input.alpha(0.32 * input.a)
    } else {
        kit.c.bg_base
    }
}

/// The 1 point border.
pub(crate) fn border(kit: &Kit, shown: Shown) -> Color {
    let danger = kit.c.danger.fg;
    match (shown.invalid, shown.focused) {
        (true, true) => danger.alpha(0.64),
        (true, false) => danger.alpha(0.36),
        (false, true) => kit.c.border_focus,
        (false, false) => kit.c.border_strong,
    }
}

/// The 3 point ring inside the border of a focused field.
pub(crate) fn ring(kit: &Kit, shown: Shown) -> Option<Color> {
    shown.focused.then(|| match (shown.invalid, kit.dark) {
        (true, true) => kit.c.danger.fg.alpha(0.24),
        (true, false) => kit.c.danger.fg.alpha(0.16),
        (false, _) => kit.c.border_focus.alpha(0.24 * kit.c.border_focus.a),
    })
}

fn inset(y: f32, spread: f32, color: Color) -> Shadow {
    Shadow {
        x: 0.0,
        y,
        blur: 0.0,
        spread,
        color,
        inset: true,
    }
}

/// Draws the box on `e`.
pub(crate) fn boxed(kit: &Kit, e: El, shown: Shown) -> El {
    let mut e = e
        .radius(kit.radius.lg)
        .fill(fill(kit))
        .border(1.0, border(kit, shown));
    if let Some(ring) = ring(kit, shown) {
        e = e.box_shadow(inset(0.0, 4.0, ring));
    } else if !shown.invalid && !shown.disabled {
        e = if kit.dark {
            e.box_shadow(inset(1.0, 0.0, Color::WHITE.alpha(0.06)))
        } else {
            e.shadow(1.0, 2.0, Color::BLACK.alpha(0.05))
                .box_shadow(inset(-1.0, 0.0, Color::BLACK.alpha(0.04)))
        };
    }
    if shown.disabled {
        e = e.layer_opacity(0.64);
    }
    e
}

/// The box of a button that opens a choice (T3's `SelectTrigger`), which has no hover of its own.
pub(crate) trait SelectBox {
    fn select_box(self, kit: &Kit) -> Self;
}

impl SelectBox for El {
    fn select_box(self, kit: &Kit) -> Self {
        boxed(kit, self, Shown::default()).focus_ring(3.0, -3.0, kit.c.border_focus.alpha(0.5))
    }
}

/// A kit whose `Select` closes to the same box.
pub(crate) fn select_kit(kit: &Kit) -> Kit {
    let mut own = kit.clone();
    own.radius.md = kit.radius.lg;
    own.c.bg_base = kit
        .c
        .bg_base
        .mix(kit.c.border_strong.alpha(1.0), fill_share(kit));
    own.elevation = own
        .elevation
        .with_input(vec![inset(0.0, 1.0, kit.c.border_strong)]);
    own
}

/// How much of the `input` colour is in [`fill`].
fn fill_share(kit: &Kit) -> f32 {
    if kit.dark {
        0.32 * kit.c.border_strong.a
    } else {
        0.0
    }
}

/// The space either side of a plain [`TextInput`]'s text.
pub(crate) const PLAIN_PAD: f32 = 8.0;

/// The kit as a field's insides see it.
fn inner(kit: &Kit) -> Kit {
    let mut kit = kit.clone();
    if let Some(placeholder) = PLACEHOLDER.with(Cell::get) {
        kit.c.text_faint = placeholder;
    }
    kit
}

macro_rules! forward {
    ($($name:ident($($arg:ident: $ty:ty),*);)*) => {
        $(pub(crate) fn $name(mut self, $($arg: $ty),*) -> Self {
            self.field = self.field.$name($($arg),*);
            self
        })*
    };
}

/// What both fields share: the builders the app uses, and the box.
macro_rules! field {
    ($name:ident) => {
        pub(crate) struct $name {
            field: rune_kit::$name,
            shown: Shown,
            plain: bool,
        }

        impl $name {
            pub(crate) fn new(edit: &TextEdit) -> Self {
                Self {
                    field: rune_kit::$name::new(edit),
                    shown: Shown {
                        focused: edit.focused,
                        ..Shown::default()
                    },
                    plain: false,
                }
            }

            forward! {
                label(label: impl Into<String>);
                placeholder(text: impl Into<String>);
                width(width: Option<f32>);
                trailing(e: El);
                spans(spans: impl Into<Vec<rune::Span>>);
                on_edit(f: impl for<'a> Fn(&'a mut crate::app::AppState) -> &'a mut TextEdit + 'static);
                on_change(f: impl Fn(&mut crate::app::AppState, &mut Tx) + 'static);
                on_key(f: impl Fn(&mut crate::app::AppState, &KeyEvent, &mut Tx) -> bool + 'static);
                on_focus_change(f: impl Fn(&mut crate::app::AppState, bool, &mut Tx) + 'static);
                on_input_paste(f: impl Fn(&mut crate::app::AppState, &rune::ClipboardContent, &mut Tx) -> bool + 'static);
            }

            /// No box: what is around it draws one, or T3 shows the text bare.
            pub(crate) fn plain(mut self) -> Self {
                self.plain = true;
                self
            }

            pub(crate) fn invalid(mut self, invalid: bool) -> Self {
                self.shown.invalid = invalid;
                self.field = self.field.invalid(invalid);
                self
            }

            pub(crate) fn disabled(mut self, disabled: bool) -> Self {
                self.shown.disabled = disabled;
                self.field = self.field.disabled(disabled);
                self
            }

            pub(crate) fn build(self, kit: &Kit) -> El {
                let mut insides = inner(kit);
                if self.plain {
                    if let Some(metrics) = &mut insides.metrics.field {
                        metrics.padding_x = PLAIN_PAD;
                    }
                    return self.field.plain().build(&insides);
                }
                // A contrast theme's few colours are the kit's to share out.
                if kit.forced.is_some() {
                    return self.field.build(&insides);
                }
                let mut shown = self.shown;
                shown.invalid &= !shown.disabled;
                shown.focused &= !shown.disabled;
                // The kit colours a plain field's text when it is invalid; T3 does not.
                let field = self.field.invalid(false).plain().build(&insides);
                let field = Self::pad(field).invalid(shown.invalid);
                boxed(kit, field, shown)
            }
        }
    };
}

field!(TextInput);
field!(TextArea);

impl TextInput {
    forward! {
        on_submit(f: impl Fn(&mut crate::app::AppState, &mut Tx) + 'static);
        on_blur(f: impl Fn(&mut crate::app::AppState, &mut Tx) + 'static);
        secure();
        revealed(revealed: bool);
        leading_icon(icon: &'static rune::Icon);
        leading_icon_size(points: f32);
        height(points: f32);
    }

    /// T3's `size="sm"`.
    pub(crate) fn small(self) -> Self {
        self.height(crate::layout::tap(28.0))
    }

    /// T3's search fields: a magnifier inside the box.
    pub(crate) fn search(self, size: f32) -> Self {
        self.leading_icon(&crate::icons::SEARCH)
            .leading_icon_size(size)
    }

    fn pad(field: El) -> El {
        field
    }
}

impl TextArea {
    forward! {
        auto_grow(min_rows: usize, max_rows: usize);
        description(text: impl Into<String>);
        scroll_bar(on: bool);
        pill_icon(icon: impl Fn(&str) -> Option<&'static rune::Icon> + 'static);
        pill_image(image: impl Fn(&str) -> Option<rune::Pixels> + 'static);
        pill_style(style: impl Fn(&str) -> rune::PillStyle + 'static);
    }

    pub(crate) fn on_pill_press(
        mut self,
        f: impl Fn(&mut crate::app::AppState, &str, rune::PointerPress, &mut Tx) -> bool + 'static,
    ) -> Self {
        self.field = self.field.on_pill_press(f);
        self
    }

    /// `px-3 py-1.5`, the border in it.
    fn pad(field: El) -> El {
        field.px(12.0).py(6.0)
    }
}

#[cfg(test)]
#[path = "fields_tests.rs"]
mod tests;
