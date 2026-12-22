//! T3's filled status icons (`FilledGlyphIcon` in `Icons.tsx`): a solid shape in the status's color
//! with its mark cut out. rune draws an icon in one color without masks, so the mark is drawn over
//! the shape in the color behind the row.

use rune::{Color, El, Icon, el};

use crate::view::glyph;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StatusIcon {
    Input,
    Approval,
    Failed,
    Done,
    Woke,
}

macro_rules! solid {
    ($name:ident, $body:expr) => {
        static $name: Icon = Icon {
            name: concat!("ochre-status-", stringify!($name)),
            view: 24.0,
            body: concat!(
                r#"<g fill="currentColor" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
                $body,
                "</g>"
            ),
        };
    };
}
macro_rules! mark {
    ($name:ident, $path:expr) => {
        static $name: Icon = Icon {
            name: concat!("ochre-status-", stringify!($name)),
            view: 24.0,
            body: concat!(
                r#"<path fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" d=""#,
                $path,
                r#""/>"#
            ),
        };
    };
}

solid!(DISC, r#"<circle cx="12" cy="12" r="10"/>"#);
solid!(
    SHIELD,
    r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/>"#
);
solid!(
    ALARM,
    r#"<circle cx="12" cy="13" r="8"/><path fill="none" d="M5 3 2 6m20 0-3-3"/>"#
);
mark!(
    QUESTION,
    "M9.1 9a3 3 0 0 1 5.82 1c0 2-2.91 3-2.91 3M12 17h.01"
);
mark!(SHIELD_MARK, "M12 8v4M12 16h.01");
mark!(EXCLAIM, "M12 7v5.5M12 16.5h.01");
mark!(TICK, "m7.5 12 3 3 6-6");
mark!(HANDS, "M12 9.5V13l2.25 2");

impl StatusIcon {
    /// `behind` is what the row stands on.
    pub(crate) fn draw(self, size: f32, color: Color, behind: Color) -> El {
        let (shape, cut) = match self {
            Self::Input => (&DISC, &QUESTION),
            Self::Approval => (&SHIELD, &SHIELD_MARK),
            Self::Failed => (&DISC, &EXCLAIM),
            Self::Done => (&DISC, &TICK),
            Self::Woke => (&ALARM, &HANDS),
        };
        el().size(size, size)
            .child(glyph(shape, size, color).absolute(0.0, 0.0))
            .child(glyph(cut, size, behind).absolute(0.0, 0.0))
    }
}
