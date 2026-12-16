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

pub use ochre_wire::html_render::*;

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
