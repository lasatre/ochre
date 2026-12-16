//! What makes one picture of a page different from another.

use serde::{Deserialize, Serialize};

use super::theme::Theme;

/// The widths a snapshot is made at: a row is rendered at its width rounded down to this step, so
/// a window drag does not render a page per pixel.
pub const WIDTH_STEP: u32 = 8;
pub const MIN_WIDTH: u32 = 240;
pub const MAX_WIDTH: u32 = 1_600;
/// A snapshot's longest side in device pixels. Bigger pictures would be drawn from a smaller
/// level by the GPU anyway; a page taller than this is cut.
pub const MAX_SIDE: u32 = 8_192;
/// The width a row of `width` pixels is rendered at.
pub fn width_bucket(width: f32) -> u32 {
    let width = if width.is_finite() { width } else { 0.0 };
    let whole = width.max(0.0) as u32;
    (whole / WIDTH_STEP * WIDTH_STEP).clamp(MIN_WIDTH, MAX_WIDTH)
}

/// A page's pixels per CSS pixel in the picture: the display's scale, but never so much that
/// the picture passes [`MAX_SIDE`], and at least 1.
pub fn effective_scale(scale: f32, css_height: u32) -> f32 {
    let wanted = if scale.is_finite() {
        scale.clamp(1.0, 3.0)
    } else {
        1.0
    };
    let room = MAX_SIDE as f32 / css_height.max(1) as f32;
    // Hundredths, so the scale is the same in a file name and in the capture.
    ((wanted.min(room).max(1.0)) * 100.0).floor() / 100.0
}

/// A theme's identity: the same appearance and variables give the same number.
pub fn theme_hash(theme: &Theme) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    };
    feed(theme.appearance().as_bytes());
    for (name, value) in &theme.variables {
        feed(name.as_bytes());
        feed(value.as_bytes());
    }
    hash
}

/// What makes one picture different from another.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SnapshotKey {
    pub attachment_id: String,
    pub width: u32,
    /// The scale in percent.
    pub scale: u32,
    pub theme: u64,
}

impl SnapshotKey {
    pub fn new(attachment_id: &str, width: f32, scale: f32, theme: &Theme) -> Self {
        Self {
            attachment_id: attachment_id.to_owned(),
            width: width_bucket(width),
            scale: (scale.clamp(1.0, 3.0) * 100.0).floor() as u32,
            theme: theme_hash(theme),
        }
    }

    /// The file name up to the page's height, which the finished picture adds.
    pub fn stem(&self) -> String {
        format!(
            "{}.w{}.s{}.t{:016x}.h",
            self.attachment_id, self.width, self.scale, self.theme
        )
    }

    /// The file a picture of a page `content_height` CSS pixels tall is saved as.
    pub fn file_name(&self, content_height: u32) -> String {
        format!("{}{content_height}.png", self.stem())
    }
}

/// `html_snapshot`: the picture of a stored page at a width, scale and theme.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SnapshotParams {
    pub attachment_id: String,
    pub width: f32,
    pub scale: f32,
    pub theme: Theme,
}

/// A finished picture, a file of the attachments folder (read it as an asset).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    pub file: String,
    /// How tall the page is at this width, in CSS pixels.
    pub content_height: u32,
}
