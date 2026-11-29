//! The fixed color palette Hermit resolves terminal colors against.
//!
//! OSC 4 responses from the PTY override the defaults; everything else falls
//! back to this scheme (a dark "Tomorrow Night"-style palette).

use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb as VteRgb};

/// An 8-bit RGB color, plain data for the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    fn scale(self, numerator: u32, denominator: u32) -> Self {
        Self {
            r: ((self.r as u32 * numerator) / denominator) as u8,
            g: ((self.g as u32 * numerator) / denominator) as u8,
            b: ((self.b as u32 * numerator) / denominator) as u8,
        }
    }
}

impl From<VteRgb> for Rgb {
    fn from(value: VteRgb) -> Self {
        Self {
            r: value.r,
            g: value.g,
            b: value.b,
        }
    }
}

/// Base 16 colors plus foreground/background/cursor, in `NamedColor` order.
const BASE_16: [Rgb; 16] = [
    Rgb::new(0x1d, 0x1f, 0x21), // black
    Rgb::new(0xcc, 0x66, 0x66), // red
    Rgb::new(0xb5, 0xbd, 0x68), // green
    Rgb::new(0xf0, 0xc6, 0x74), // yellow
    Rgb::new(0x81, 0xa2, 0xbe), // blue
    Rgb::new(0xb2, 0x94, 0xbb), // magenta
    Rgb::new(0x8a, 0xbe, 0xb7), // cyan
    Rgb::new(0xc5, 0xc8, 0xc6), // white
    Rgb::new(0x66, 0x66, 0x66), // bright black
    Rgb::new(0xd5, 0x4e, 0x53), // bright red
    Rgb::new(0xb9, 0xca, 0x4a), // bright green
    Rgb::new(0xe7, 0xc5, 0x47), // bright yellow
    Rgb::new(0x7a, 0xa6, 0xda), // bright blue
    Rgb::new(0xc3, 0x97, 0xd8), // bright magenta
    Rgb::new(0x70, 0xc0, 0xb1), // bright cyan
    Rgb::new(0xea, 0xea, 0xea), // bright white
];

pub const DEFAULT_FOREGROUND: Rgb = Rgb::new(0xc5, 0xc8, 0xc6);
pub const DEFAULT_BACKGROUND: Rgb = Rgb::new(0x1d, 0x1f, 0x21);
pub const DEFAULT_CURSOR: Rgb = Rgb::new(0xff, 0xff, 0xff);

/// The 256-color xterm palette for indexed colors.
pub fn indexed_color(index: u8) -> Rgb {
    match index {
        0..=15 => BASE_16[index as usize],
        // 6x6x6 color cube, levels 0x00..=0xff.
        16..=231 => {
            let value = index as u32 - 16;
            let levels = [0u32, 95, 135, 175, 215, 255];
            let r = levels[(value / 36) as usize];
            let g = levels[((value / 6) % 6) as usize];
            let b = levels[(value % 6) as usize];
            Rgb::new(r as u8, g as u8, b as u8)
        }
        // Grayscale ramp.
        232..=255 => {
            let gray = 8 + (index as u32 - 232) * 10;
            Rgb::new(gray as u8, gray as u8, gray as u8)
        }
    }
}

fn dim(color: Rgb) -> Rgb {
    color.scale(3, 5)
}

/// Resolve a named color against the palette, ignoring PTY color overrides.
pub fn named_color(color: NamedColor) -> Rgb {
    match color {
        NamedColor::Black => BASE_16[0],
        NamedColor::Red => BASE_16[1],
        NamedColor::Green => BASE_16[2],
        NamedColor::Yellow => BASE_16[3],
        NamedColor::Blue => BASE_16[4],
        NamedColor::Magenta => BASE_16[5],
        NamedColor::Cyan => BASE_16[6],
        NamedColor::White => BASE_16[7],
        NamedColor::BrightBlack => BASE_16[8],
        NamedColor::BrightRed => BASE_16[9],
        NamedColor::BrightGreen => BASE_16[10],
        NamedColor::BrightYellow => BASE_16[11],
        NamedColor::BrightBlue => BASE_16[12],
        NamedColor::BrightMagenta => BASE_16[13],
        NamedColor::BrightCyan => BASE_16[14],
        NamedColor::BrightWhite => BASE_16[15],
        NamedColor::Foreground | NamedColor::BrightForeground => DEFAULT_FOREGROUND,
        NamedColor::Background => DEFAULT_BACKGROUND,
        NamedColor::Cursor => DEFAULT_CURSOR,
        NamedColor::DimBlack => dim(BASE_16[0]),
        NamedColor::DimRed => dim(BASE_16[1]),
        NamedColor::DimGreen => dim(BASE_16[2]),
        NamedColor::DimYellow => dim(BASE_16[3]),
        NamedColor::DimBlue => dim(BASE_16[4]),
        NamedColor::DimMagenta => dim(BASE_16[5]),
        NamedColor::DimCyan => dim(BASE_16[6]),
        NamedColor::DimWhite => dim(BASE_16[7]),
        NamedColor::DimForeground => dim(DEFAULT_FOREGROUND),
    }
}

/// Resolve an alacritty cell color: PTY overrides (OSC 4) first, then the palette.
pub(crate) fn resolve_color(
    color: Color,
    overrides: &alacritty_terminal::term::color::Colors,
) -> Rgb {
    match color {
        Color::Named(named) => overrides[named]
            .map(Rgb::from)
            .unwrap_or_else(|| named_color(named)),
        Color::Indexed(index) => overrides[index as usize]
            .map(Rgb::from)
            .unwrap_or_else(|| indexed_color(index)),
        Color::Spec(rgb) => Rgb::from(rgb),
    }
}
