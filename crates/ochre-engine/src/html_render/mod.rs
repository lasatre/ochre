//! T3's HTML visual replies (`html_preview` and `html_render`): an agent's page is published
//! next to the thread, measured and shown, or previewed as a PNG.
//!
//! Ported from `packages/shared/src/htmlRender.ts` (the bootstrap, theme and heights),
//! `apps/server/src/htmlRender` (validation, image inlining, publishing) and the MCP toolkit in
//! `apps/server/src/mcp/toolkits/html`. T3 captures with a headless Chrome it installs; Ochre
//! captures in one hidden WebView2 that the window owns (see [`capture`]).

pub mod bootstrap;
pub mod capture;
pub mod page;
pub mod protocol;
pub mod proxy;
pub(crate) mod service;
pub mod snapshot;
pub mod theme;

pub use service::{
    HtmlHost, HtmlPreview, HtmlRenderError, HtmlSource, HtmlState, delete_thread_pages,
    inline_html_within_limit, new_attachment_id, page_path,
};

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

/// The file a page is saved as: its title without what a file name cannot hold.
pub fn file_name(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    // T3 slices 120 UTF-16 units and drops a cut surrogate; characters stay whole here.
    let mut units = 0;
    let name: String = collapsed
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 120
        })
        .collect();
    let name = name.trim();
    format!("{}.html", if name.is_empty() { "Page" } else { name })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn responsive() -> Reference {
        Reference {
            attachment_id: "a".into(),
            title: "Report".into(),
            height: 600,
            heights: Some(vec![(728, 350), (1000, 700), (1144, 250)]),
        }
    }

    #[test]
    fn the_frame_uses_the_last_measured_height_at_and_above_the_widest_width() {
        let heights: Vec<u32> = [1143, 1144, 1145, 1300]
            .iter()
            .map(|w| frame_height(&responsive(), *w, None))
            .collect();
        assert_eq!(heights, [700, 250, 250, 250]);
    }

    #[test]
    fn a_measured_page_height_beats_the_agents() {
        assert_eq!(frame_height(&responsive(), 728, Some(412.2)), 413);
        assert_eq!(frame_height(&responsive(), 728, Some(10.0)), MIN_HEIGHT);
        assert_eq!(
            frame_height(&responsive(), 728, Some(99_999.0)),
            MAX_FIT_HEIGHT
        );
    }

    #[test]
    fn without_measurements_the_agents_height_is_clamped() {
        let mut reference = responsive();
        reference.heights = None;
        reference.height = 5000;
        assert_eq!(frame_height(&reference, 400, None), MAX_HEIGHT);
    }

    #[test]
    fn the_agents_height_caps_a_page_that_measured_taller_in_the_column() {
        // The page measures 900 at the column width but the agent asked for 600.
        let reference = Reference {
            heights: Some(vec![(320, 1400), (728, 900), (1144, 700)]),
            ..responsive()
        };
        assert_eq!(frame_height(&reference, 320, None), 600);
        assert_eq!(frame_height(&reference, 1144, None), 600);
    }

    #[test]
    fn a_reference_is_read_with_its_checks() {
        let value = json!({
            "attachmentId": "thread-a-1-html",
            "title": "  Chart  ",
            "height": 5000,
            "heights": [[640, 300], [320, 20]],
        });
        let reference = read_reference(&value).expect("valid");
        assert_eq!(reference.title, "Chart");
        assert_eq!(reference.height, MAX_HEIGHT);
        assert_eq!(reference.heights, Some(vec![(320, MIN_HEIGHT), (640, 300)]));
        assert!(read_reference(&json!({"attachmentId": "", "title": "x", "height": 1})).is_none());
        // One bad pair drops all the heights, not the reference.
        let bad = json!({"attachmentId": "a", "title": "x", "height": 100, "heights": [[1.5, 3]]});
        assert_eq!(read_reference(&bad).expect("valid").heights, None);
    }

    #[test]
    fn the_tool_item_carries_the_reference() {
        let output = json!({
            "htmlRender": {"attachmentId": "t-1-html", "title": "Plan", "height": 300},
            "message": "Shown",
        })
        .to_string();
        let found = reference_from_tool_call("mcp__ochre__html_render", Some(&output));
        assert_eq!(found.map(|r| r.attachment_id), Some("t-1-html".to_owned()));
        assert!(reference_from_tool_call("Bash", Some(&output)).is_none());
        assert!(reference_from_tool_call("html_render", Some("failed")).is_none());
        assert!(reference_from_tool_call("html_render", None).is_none());
    }

    #[test]
    fn file_names_never_end_on_half_an_emoji() {
        let fits = "a".repeat(118);
        let crosses = "a".repeat(119);
        assert_eq!(
            file_name(&format!("{fits}🚀 report")),
            format!("{fits}🚀.html")
        );
        assert_eq!(
            file_name(&format!("{crosses}🚀 report")),
            format!("{crosses}.html")
        );
        assert_eq!(file_name("a/b: c"), "a b c.html");
        assert_eq!(file_name("///"), "Page.html");
    }
}
