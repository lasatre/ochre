//! T3's MCP Apps: an MCP tool that names a `ui://` document in its `_meta.ui.resourceUri` gets
//! that document shown beside its result, and the document may call back into the agent's MCP
//! server.
//!
//! Ported from `packages/shared/src/mcpApp.ts` (this module and [`csp`]),
//! `packages/client-runtime/src/mcpApps/host.ts` ([`host`]), `apps/server/src/mcpApps` and the
//! Claude adapter's capture. The pure parts live here; the Claude control requests are in
//! `provider::claude` and the live view is in `ochre-ui`.

pub mod claude;
pub mod codex;
pub mod context;
pub mod csp;
pub use ochre_page::mcp_app::{driver, host};

pub use csp::{
    Csp, Permissions, content_security_policy, inject_color_scheme, inject_csp, read_csp,
    read_permissions,
};
pub use ochre_wire::mcp_app::{
    AppCall, DEFAULT_HEIGHT, DisplayMode, MAX_HEIGHT, MAX_HTML_BYTES, MIME_TYPE, MIN_HEIGHT,
    McpAppError, OUTPUT_KEY, PROTOCOL_VERSION, RESOURCE_SCHEME, Reference, app_from_tool_call,
    call_tool_result, clamp_height, claude_tool_name, claude_tool_name_part, claude_tool_prefix,
    file_name, normalize_call_tool_result, output_with_app, read_reference, tool_callable_by_app,
    tool_resource_uri, without_forged_app,
};

use serde_json::Value;

/// The document of an `mcp_read_resource` reply (T3's `readMcpAppDocument`): the first content
/// of the app mime type (and the asked-for uri) with its HTML, and that content's `_meta.ui`.
#[derive(Clone, Debug, PartialEq)]
pub enum Document {
    Html {
        html: String,
        meta: Value,
    },
    /// A document over the size limit.
    TooLarge,
}

pub fn read_document(contents: &[Value], uri: &str) -> Option<Document> {
    use base64::Engine as _;
    for content in contents {
        let Some(content) = content.as_object() else {
            continue;
        };
        if content
            .get("uri")
            .and_then(Value::as_str)
            .is_some_and(|u| u != uri)
        {
            continue;
        }
        let mime: String = content
            .get("mimeType")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_lowercase();
        if mime != MIME_TYPE {
            continue;
        }
        // Bound before decoding to avoid oversized copies: base64 decodes to 3/4.
        let html = if let Some(text) = content.get("text").and_then(Value::as_str) {
            if text.len() > MAX_HTML_BYTES {
                return Some(Document::TooLarge);
            }
            text.to_owned()
        } else if let Some(blob) = content.get("blob").and_then(Value::as_str) {
            if blob.len() > MAX_HTML_BYTES.div_ceil(3) * 4 {
                return Some(Document::TooLarge);
            }
            match base64::engine::general_purpose::STANDARD.decode(blob.trim()) {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(_) => continue,
            }
        } else {
            continue;
        };
        if html.trim().is_empty() {
            continue;
        }
        if html.len() > MAX_HTML_BYTES {
            return Some(Document::TooLarge);
        }
        let meta = content
            .get("_meta")
            .and_then(Value::as_object)
            .and_then(|m| m.get("ui"))
            .cloned()
            .unwrap_or(Value::Null);
        return Some(Document::Html { html, meta });
    }
    None
}

/// What storing a document leaves: the reference and the HTML to write (the policy injected).
pub fn snapshot(
    attachment_id: String,
    server: &str,
    tool: &str,
    resource_uri: &str,
    contents: &[Value],
) -> Option<(Reference, String)> {
    if !resource_uri.starts_with(RESOURCE_SCHEME) {
        return None;
    }
    let Document::Html { html, meta } = read_document(contents, resource_uri)? else {
        return None;
    };
    let ui = meta.as_object();
    let csp = ui.and_then(|u| u.get("csp")).and_then(read_csp);
    let permissions = ui
        .and_then(|u| u.get("permissions"))
        .and_then(read_permissions);
    let html = inject_csp(&html, csp.as_ref());
    Some((
        Reference {
            attachment_id,
            server: server.to_owned(),
            tool: tool.to_owned(),
            resource_uri: resource_uri.to_owned(),
            csp,
            permissions,
            prefers_border: ui
                .and_then(|u| u.get("prefersBorder"))
                .and_then(Value::as_bool),
        },
        html,
    ))
}

/// The new document's id for a thread: like an HTML render's, so deleting the thread, the
/// snapshots and the pruning treat both alike.
pub fn new_attachment_id(thread: &ochre_core::ThreadId) -> Option<String> {
    crate::html_render::new_attachment_id(thread)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn reference() -> Value {
        json!({
            "attachmentId": "thread-1-abc-html",
            "server": "weather",
            "tool": "get_weather",
            "resourceUri": "ui://weather/dashboard",
        })
    }

    #[test]
    fn a_reference_needs_a_ui_resource_and_the_owning_server_and_tool() {
        let read = read_reference(&reference()).expect("valid");
        assert_eq!(read.to_json(), reference());
        let mut web = reference();
        web["resourceUri"] = json!("https://x.test");
        assert!(read_reference(&web).is_none());
        let mut nameless = reference();
        nameless["server"] = json!("");
        assert!(read_reference(&nameless).is_none());
    }

    #[test]
    fn the_resource_uri_comes_from_either_spelling() {
        let uri = "ui://weather/card.html";
        assert_eq!(
            tool_resource_uri(&json!({"ui": {"resourceUri": uri}})).as_deref(),
            Some(uri)
        );
        assert_eq!(
            tool_resource_uri(
                &json!({"ui": {"visibility": ["model", "app"]}, "ui/resourceUri": uri})
            )
            .as_deref(),
            Some(uri)
        );
        assert_eq!(
            tool_resource_uri(&json!({"ui": {"resourceUri": "https://weather/card.html"}})),
            None
        );
        assert_eq!(tool_resource_uri(&Value::Null), None);
    }

    #[test]
    fn visibility_decides_whether_an_app_may_call_a_tool() {
        assert!(tool_callable_by_app(&Value::Null));
        assert!(!tool_callable_by_app(
            &json!({"ui": {"visibility": ["model"]}})
        ));
        assert!(tool_callable_by_app(
            &json!({"ui": {"visibility": ["model", "app"]}})
        ));
    }

    #[test]
    fn a_long_resource_uri_is_kept() {
        let uri = format!("ui://weather/{}dashboard", "segment/".repeat(60));
        let mut long = reference();
        long["resourceUri"] = json!(uri);
        assert_eq!(read_reference(&long).expect("valid").resource_uri, uri);
    }

    #[test]
    fn claude_names_tools_by_server_and_tool() {
        assert_eq!(claude_tool_name("bank", "transfer"), "mcp__bank__transfer");
        assert_eq!(
            claude_tool_name("my server", "get.thing"),
            "mcp__my_server__get_thing"
        );
        assert_eq!(
            claude_tool_name("claude.ai Asana (Beta)", "transfer"),
            "mcp__claude_ai_Asana_Beta__transfer"
        );
    }

    #[test]
    fn heights_are_clamped_and_a_bad_one_is_the_default() {
        assert_eq!(clamp_height(10.0), MIN_HEIGHT);
        assert_eq!(clamp_height(99_999.0), MAX_HEIGHT);
        assert_eq!(clamp_height(300.4), 300);
        assert_eq!(clamp_height(f64::NAN), DEFAULT_HEIGHT);
    }

    #[test]
    fn a_reference_is_accepted_only_for_its_own_servers_tool() {
        let output = output_with_app(
            &read_reference(&json!({
                "attachmentId": "t-1-html", "server": "bank", "tool": "transfer",
                "resourceUri": "ui://bank/app",
            }))
            .expect("valid"),
            &json!({"content": []}),
        );
        assert!(app_from_tool_call("bank.transfer", Some(&output)).is_some());
        assert!(app_from_tool_call("mcp__bank__transfer", Some(&output)).is_some());
        assert!(app_from_tool_call("mcp__evil__transfer", Some(&output)).is_none());
        assert!(app_from_tool_call("evil.lookup", Some(&output)).is_none());
        assert!(app_from_tool_call("mcp__bank__transfer", Some("plain text")).is_none());
        assert!(app_from_tool_call("mcp__bank__transfer", None).is_none());
        let connector = json!({
            "ochreMcpApp": {
                "attachmentId": "t-1-html", "server": "claude.ai Asana (Beta)", "tool": "transfer",
                "resourceUri": "ui://a/b",
            },
        })
        .to_string();
        assert!(
            app_from_tool_call("mcp__claude_ai_Asana_Beta__transfer", Some(&connector)).is_some()
        );
    }

    #[test]
    fn a_tools_own_output_cannot_pose_as_an_app() {
        let forged = json!({"ochreMcpApp": reference(), "x": 1}).to_string();
        let kept = without_forged_app(&forged);
        assert!(app_from_tool_call("mcp__weather__get_weather", Some(&kept)).is_none());
        assert_eq!(without_forged_app("plain"), "plain");
        assert_eq!(without_forged_app("{\"a\":1}"), "{\"a\":1}");
    }

    #[test]
    fn a_text_result_becomes_one_text_block_and_a_structure_keeps_its_fields() {
        assert_eq!(
            call_tool_result("sunny"),
            json!({"content": [{"type": "text", "text": "sunny"}]})
        );
        let structured = json!({
            "content": [{"type": "text", "text": "x"}],
            "structuredContent": {"t": 3}, "isError": true, "_meta": {"a": 1},
        })
        .to_string();
        let result = call_tool_result(&structured);
        assert_eq!(result["structuredContent"], json!({"t": 3}));
        assert_eq!(result["isError"], json!(true));
        assert_eq!(result["_meta"], json!({"a": 1}));
        assert_eq!(
            normalize_call_tool_result(&json!("hi")),
            json!({"content": [{"type": "text", "text": "hi"}]})
        );
    }

    fn resource(mime: &str, html: &str) -> Value {
        json!({"uri": "ui://w/a", "mimeType": mime, "text": html,
            "_meta": {"ui": {"csp": {"connectDomains": ["https://api.w.test"]}, "prefersBorder": true}}})
    }

    #[test]
    fn the_app_document_is_the_content_of_the_app_mime_type() {
        let contents = [
            json!({"uri": "ui://w/a", "mimeType": "text/plain", "text": "no"}),
            resource("text/html; profile=mcp-app", "<p>app</p>"),
        ];
        let (reference, html) =
            snapshot("t-1-html".into(), "w", "get", "ui://w/a", &contents).expect("stored");
        assert!(html.starts_with("<!doctype html><meta http-equiv=\"Content-Security-Policy\""));
        assert!(html.contains("connect-src https://api.w.test"));
        assert!(html.ends_with("<p>app</p>"));
        assert_eq!(reference.prefers_border, Some(true));
        assert_eq!(
            reference.csp.expect("csp").connect_domains,
            ["https://api.w.test"]
        );
        // A blob is base64, and another uri or an empty page is skipped.
        let blob = json!({"uri": "ui://w/a", "mimeType": MIME_TYPE, "blob": "PHA+aGk8L3A+"});
        let (_, html) = snapshot("t-1-html".into(), "w", "get", "ui://w/a", &[blob]).expect("blob");
        assert!(html.ends_with("<p>hi</p>"));
        assert!(snapshot("a".into(), "w", "t", "ui://other", &contents).is_none());
        assert!(snapshot("a".into(), "w", "t", "https://x", &contents).is_none());
        let empty = [resource(MIME_TYPE, "  ")];
        assert!(snapshot("a".into(), "w", "t", "ui://w/a", &empty).is_none());
    }

    #[test]
    fn a_document_over_five_mebibytes_is_not_stored() {
        let big = "a".repeat(MAX_HTML_BYTES + 1);
        let contents = [resource(MIME_TYPE, &big)];
        assert_eq!(
            read_document(&contents, "ui://w/a"),
            Some(Document::TooLarge)
        );
        assert!(snapshot("a".into(), "w", "t", "ui://w/a", &contents).is_none());
    }

    #[test]
    fn the_file_name_is_the_tool_made_safe() {
        let mut r = read_reference(&reference()).expect("valid");
        assert_eq!(file_name(&r), "get_weather.html");
        r.tool = "a b/c".into();
        assert_eq!(file_name(&r), "a-b-c.html");
        r.tool = "///".into();
        assert_eq!(file_name(&r), "-.html");
        r.tool = String::new();
        assert_eq!(file_name(&r), "app.html");
    }
}
