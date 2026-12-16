//! The pure parts of T3's HTML visual replies: what `html_render` leaves on a thread, how tall to
//! show it and the theme and picture keys a window needs. Publishing, capture and the files are
//! the engine's.

pub mod snapshot;
pub mod theme;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const TOOL_NAME: &str = "html_render";
pub const MIN_HEIGHT: u32 = 80;
pub const MAX_HEIGHT: u32 = 2000;
/// A client fits the frame to the live page up to this height. It only stops a page that grows
/// with its frame, since vh units are rejected at publish.
pub const MAX_FIT_HEIGHT: u32 = 20_000;
pub const MAX_TITLE_LENGTH: usize = 200;
pub const MEASURE_WIDTHS: [u32; 9] = [320, 375, 430, 520, 640, 728, 860, 1000, 1144];
pub const COLUMN_WIDTH: u32 = 728;
const MAX_MEASURED_HEIGHTS: usize = 24;

/// What `html_render` leaves on the thread: the published page and how tall to show it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    pub attachment_id: String,
    pub title: String,
    pub height: u32,
    /// The page's measured height at each of [`MEASURE_WIDTHS`], by width.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heights: Option<Vec<(u32, u32)>>,
}

pub fn clamp_height(height: f64) -> u32 {
    height
        .round()
        .clamp(f64::from(MIN_HEIGHT), f64::from(MAX_HEIGHT)) as u32
}

fn read_measured_heights(value: &Value) -> Option<Vec<(u32, u32)>> {
    let list = value.as_array()?;
    if list.is_empty() || list.len() > MAX_MEASURED_HEIGHTS {
        return None;
    }
    let mut heights = Vec::with_capacity(list.len());
    for entry in list {
        let pair = entry.as_array().filter(|p| p.len() == 2)?;
        let width = pair[0].as_u64().filter(|w| (1..=10_000).contains(w))?;
        let height = pair[1].as_f64().filter(|h| h.is_finite())?;
        heights.push((width as u32, clamp_height(height)));
    }
    heights.sort_by_key(|(width, _)| *width);
    Some(heights)
}

/// T3's `readHtmlRenderReference`: a reference from untrusted JSON, or none.
pub fn read_reference(value: &Value) -> Option<Reference> {
    let object = value.as_object()?;
    let attachment_id = object.get("attachmentId")?.as_str()?;
    if attachment_id.is_empty() || attachment_id.len() > 256 {
        return None;
    }
    let title = object.get("title")?.as_str()?;
    let height = object.get("height")?.as_f64().filter(|h| h.is_finite())?;
    let title: String = title.trim().chars().take(MAX_TITLE_LENGTH).collect();
    Some(Reference {
        attachment_id: attachment_id.to_owned(),
        title: if title.is_empty() {
            "HTML".into()
        } else {
            title
        },
        height: clamp_height(height),
        heights: object.get("heights").and_then(read_measured_heights),
    })
}

/// The reference a finished `html_render` call left in its tool item (T3's
/// `htmlRenderFromToolItem`): the item's name and its output text, which is the tool's result as
/// JSON. A failed call has no `htmlRender` in its output.
pub fn reference_from_tool_call(name: &str, output: Option<&str>) -> Option<Reference> {
    if name != TOOL_NAME && !name.ends_with(&format!("__{TOOL_NAME}")) {
        return None;
    }
    let value: Value = serde_json::from_str(output?).ok()?;
    read_reference(value.get("htmlRender")?)
}

/// The taller neighboring measurement, because breakpoints can select either height.
fn measured_height(heights: &[(u32, u32)], width: u32) -> u32 {
    let Some(above) = heights.iter().position(|(w, _)| *w >= width) else {
        return heights[heights.len() - 1].1;
    };
    let low = if heights[above].0 == width {
        above
    } else {
        above.saturating_sub(1)
    };
    heights[low].1.max(heights[above].1)
}

/// T3's `htmlRenderFrameHeight`. A page even a few pixels taller than its frame scrolls inside
/// it and takes the reader's scroll, so the frame fits the page. A client that measured the live
/// page passes `content_height`, which wins over the agent's height: client fonts often wrap the
/// page taller than the agent measured it.
pub fn frame_height(reference: &Reference, width: u32, content_height: Option<f64>) -> u32 {
    if let Some(content) = content_height {
        return (content.ceil().max(0.0) as u32).clamp(MIN_HEIGHT, MAX_FIT_HEIGHT);
    }
    let Some(heights) = reference.heights.as_deref().filter(|h| !h.is_empty()) else {
        return clamp_height(f64::from(reference.height));
    };
    let cap = if measured_height(heights, COLUMN_WIDTH) > reference.height {
        reference.height
    } else {
        MAX_HEIGHT
    };
    clamp_height(f64::from(cap.min(measured_height(heights, width))))
}
