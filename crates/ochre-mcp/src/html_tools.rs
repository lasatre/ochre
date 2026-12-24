//! T3's HTML visual reply tools (`html_preview` and `html_render`,
//! `apps/server/src/mcp/toolkits/html`): names, schemas and descriptions are T3's, with its own
//! name swapped for Ochre's. Both are for an agent inside a thread.

use ochre_core::{PermissionMode, ThreadId};
use ochre_engine::Ochre;
use ochre_engine::html_render::theme::{layout_guide, theme_guide};
use ochre_engine::html_render::{
    COLUMN_WIDTH, HtmlSource, MAX_FIT_HEIGHT, MAX_HEIGHT, MAX_TITLE_LENGTH, MIN_HEIGHT,
    inline_html_within_limit,
};
use serde_json::{Value, json};

use crate::tools::ToolError;

pub const NAMES: [&str; 2] = ["html_preview", "html_render"];

const PAGE_RULES: &str = "Self-contained: inline <style> and <script>. Local images as absolute paths are inlined in full-access threads. Remote URLs load as-is. Relative paths do not load; embed fonts and other local files as data: URIs. Let content set height: vh, vb, vmax and their s/d/l variants are rejected.";
const MAX_INLINE_CHARS: usize = 512_000;

fn annotations(title: &str, idempotent: bool) -> Value {
    json!({
        "title": title,
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": idempotent,
        "openWorldHint": true,
    })
}

fn source_properties() -> (Value, Value) {
    (
        json!({ "type": "string", "description": "Absolute .html file path." }),
        json!({ "type": "string", "minLength": 1, "maxLength": MAX_INLINE_CHARS, "description": "Inline HTML." }),
    )
}

pub fn definitions() -> Vec<Value> {
    let (path, html) = source_properties();
    vec![
        json!({
            "name": "html_preview",
            "description": format!("Check HTML before html_render. Returns PNG, contentHeight, and console output. {PAGE_RULES} Theme and layout rules are in html_render."),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": path,
                    "html": html,
                    "width": { "type": "integer", "description": format!("CSS pixels, 240 to 1600. Default {COLUMN_WIDTH}. Use about 390 for phones.") },
                    "appearance": { "type": "string", "enum": ["dark", "light"], "description": "Override viewer mode." },
                },
                "required": [],
            },
            "annotations": annotations("Preview HTML", true),
        }),
        json!({
            "name": "html_render",
            "description": format!(
                "Show a finished HTML page (chart, diagram, mockup) inline in this thread, above your final reply. Do not announce or restate the page. Frame fits height to {MAX_FIT_HEIGHT}px. On mobile, content past the given height scrolls. {} {}",
                layout_guide(),
                theme_guide()
            ),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": path,
                    "html": html,
                    "title": { "type": "string", "minLength": 1, "maxLength": MAX_TITLE_LENGTH },
                    "height": { "type": "integer", "description": format!("Frame height in CSS pixels, {MIN_HEIGHT} to {MAX_HEIGHT}. Use the contentHeight from html_preview.") },
                },
                "required": ["title", "height"],
            },
            "annotations": annotations("Render HTML", false),
        }),
    ]
}

/// Whether the call needs the calling thread's own turn to be running (T3's `actsAsCaller`;
/// `html_preview` is `readsAsCaller`).
pub fn writes(name: &str) -> bool {
    name == "html_render"
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError(message.into())
}

fn present<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    args.get(key).filter(|v| !v.is_null())
}

fn integer(args: &Value, key: &str) -> Result<Option<u32>, ToolError> {
    match present(args, key) {
        None => Ok(None),
        Some(v) => v
            .as_i64()
            .map(|n| Some(n.clamp(0, i64::from(u32::MAX)) as u32))
            .ok_or_else(|| invalid(format!("`{key}` must be an integer."))),
    }
}

/// The page the call names: inline HTML, or a file only a thread that reads files without asking
/// may pass (the server reads it for the caller; a supervised thread passes the HTML its
/// provider already let it read).
fn source(ochre: &Ochre, me: &ThreadId, args: &Value) -> Result<HtmlSource, ToolError> {
    let (html, path) = (present(args, "html"), present(args, "path"));
    if let (Some(html), None) = (html, path) {
        let html = html.as_str().filter(|h| inline_html_within_limit(h));
        return html.map(|h| HtmlSource::Html(h.to_owned())).ok_or_else(|| {
            invalid(format!(
                "`html` must be 1 to {MAX_INLINE_CHARS} characters."
            ))
        });
    }
    let (None, Some(path)) = (html, path) else {
        return Err(invalid("Pass exactly one of html or path."));
    };
    let path = path
        .as_str()
        .ok_or_else(|| invalid("`path` must be a string."))?;
    let full = ochre.read(|s| {
        s.threads
            .get(me)
            .is_some_and(|t| t.permission_mode == PermissionMode::FullAccess)
    });
    if !full {
        return Err(invalid(
            "Pass html instead of path: only full-access threads may pass a path.",
        ));
    }
    Ok(HtmlSource::Path(path.to_owned()))
}

fn advertised_only(name: &str, args: &Value) -> Result<(), ToolError> {
    crate::preview_tools::advertised_only(name, args)
}

/// Calls one HTML tool for the agent of thread `me`.
pub async fn call(
    ochre: &Ochre,
    name: &str,
    args: &Value,
    me: &ThreadId,
) -> Result<Value, ToolError> {
    advertised_only(name, args)?;
    match name {
        "html_preview" => {
            let width = integer(args, "width")?;
            let appearance = match present(args, "appearance") {
                None => None,
                Some(v) => match v.as_str() {
                    Some(a @ ("dark" | "light")) => Some(a),
                    _ => return Err(invalid("`appearance` must be dark or light.")),
                },
            };
            let source = source(ochre, me, args)?;
            let preview = ochre
                .html_preview(me, source, width, appearance)
                .await
                .map_err(|e| ToolError(e.message))?;
            let console: Vec<Value> = preview
                .console_messages
                .iter()
                .map(|m| json!({ "level": m.level, "text": m.text }))
                .collect();
            let mut metadata = json!({
                "width": preview.width,
                "contentHeight": preview.content_height,
                "capturedHeight": preview.captured_height,
                "consoleMessages": console,
                "screenshot": {
                    "mimeType": "image/png",
                    "width": preview.width,
                    "height": preview.captured_height,
                },
            });
            if !preview.missing_images.is_empty() {
                metadata["missingImages"] = json!(preview.missing_images);
            }
            let content = vec![
                json!({"type": "text", "text": metadata.to_string()}),
                json!({"type": "image", "data": preview.png, "mimeType": "image/png"}),
            ];
            metadata["_content"] = Value::Array(content);
            Ok(metadata)
        }
        "html_render" => {
            let title = args["title"]
                .as_str()
                .filter(|t| !t.is_empty() && t.chars().count() <= MAX_TITLE_LENGTH)
                .ok_or_else(|| {
                    invalid(format!(
                        "`title` must be 1 to {MAX_TITLE_LENGTH} characters."
                    ))
                })?;
            let height =
                integer(args, "height")?.ok_or_else(|| invalid("`height` is required."))?;
            let source = source(ochre, me, args)?;
            let reference = ochre
                .html_render(me, source, title, height)
                .await
                .map_err(|e| ToolError(e.message))?;
            Ok(json!({
                "htmlRender": reference,
                "message": "Shown to the reader above your reply. Don't mention or describe the page; reply with only what it doesn't already say.",
            }))
        }
        other => Err(ToolError(format!("unknown tool {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn description(name: &str) -> String {
        definitions()
            .into_iter()
            .find(|d| d["name"] == name)
            .and_then(|d| d["description"].as_str().map(str::to_owned))
            .unwrap_or_default()
    }

    /// T3's text from `toolkits/html/tools.ts` and `packages/shared/src/htmlRender.ts`; the only
    /// change is its name for Ochre's, and that the preview's text leaves out T3's "height:100%
    /// on html/body loops": Ochre's frame takes one measured height and cannot grow again.
    #[test]
    fn the_descriptions_are_t3s() {
        assert_eq!(
            description("html_preview"),
            "Check HTML before html_render. Returns PNG, contentHeight, and console output. Self-contained: inline <style> and <script>. Local images as absolute paths are inlined in full-access threads. Remote URLs load as-is. Relative paths do not load; embed fonts and other local files as data: URIs. Let content set height: vh, vb, vmax and their s/d/l variants are rejected. Theme and layout rules are in html_render."
        );
        assert_eq!(
            description("html_render"),
            "Show a finished HTML page (chart, diagram, mockup) inline in this thread, above your final reply. Do not announce or restate the page. Frame fits height to 20000px. On mobile, content past the given height scrolls. Frame width is reply width (728px desktop, about 360px phones), on the thread background. Leave html, body, and the outer element with no background color, no outer card, border, banner title, or side padding. This wins over any rule that sets a page background. Ochre adds an overridable 8px html gutter for selection rings and shadows. Use fluid widths within it. A box that needs its own background gets 16px padding and var(--radius) corners. Give charts fixed pixel heights. Let content set the height. Do not use vh units or height:100% on html or body. Both are rejected or loop. Use theme CSS variables on :root, not fixed colors: --background, --foreground, --muted, --card, --popover, --secondary, --border, --ring, --primary, --accent, --destructive, --warning, --success, --info, --code-background (most have a matching -foreground; accent, destructive, and warning also have -surface), --chart-1 to --chart-6, --radius, --font-sans, --font-mono. The base sheet sets background, text, and font."
        );
    }

    #[test]
    fn the_schemas_and_annotations_are_t3s() {
        let defs = definitions();
        let preview = &defs[0];
        assert_eq!(preview["annotations"]["title"], "Preview HTML");
        assert_eq!(preview["annotations"]["idempotentHint"], true);
        assert_eq!(preview["annotations"]["readOnlyHint"], true);
        assert_eq!(preview["annotations"]["openWorldHint"], true);
        assert_eq!(preview["inputSchema"]["required"], json!([]));
        let props = &preview["inputSchema"]["properties"];
        assert_eq!(props["html"]["maxLength"], 512_000);
        assert_eq!(props["path"]["description"], "Absolute .html file path.");
        assert_eq!(props["html"]["description"], "Inline HTML.");
        assert_eq!(
            props["width"]["description"],
            "CSS pixels, 240 to 1600. Default 728. Use about 390 for phones."
        );
        assert_eq!(props["appearance"]["enum"], json!(["dark", "light"]));
        assert_eq!(props["appearance"]["description"], "Override viewer mode.");
        let render = &defs[1];
        assert_eq!(render["annotations"]["title"], "Render HTML");
        assert_eq!(render["annotations"]["idempotentHint"], false);
        assert_eq!(
            render["inputSchema"]["required"],
            json!(["title", "height"])
        );
        assert_eq!(
            render["inputSchema"]["properties"]["title"]["maxLength"],
            200
        );
        assert_eq!(
            render["inputSchema"]["properties"]["height"]["description"],
            "Frame height in CSS pixels, 80 to 2000. Use the contentHeight from html_preview."
        );
    }

    async fn thread_in(
        mode: ochre_core::PermissionMode,
    ) -> (Ochre, ThreadId, ochre_testdir::TempDir) {
        let home = ochre_testdir::tempdir().expect("home");
        let ochre = Ochre::open(ochre_engine::Config {
            home: home.path().to_path_buf(),
            claude_binary: None,
            opencode_binary: None,
            gh_binary: None,
            glab_binary: None,
            mcp_port: 0,
        })
        .await
        .expect("ochre");
        let folder = ochre_testdir::tempdir().expect("folder");
        let project = ochre
            .create_project("", folder.path().to_str().expect("utf8"))
            .await
            .expect("project");
        let (thread, _) = ochre
            .launch_thread(ochre_engine::LaunchThread {
                project_id: project,
                title: "Visuals".into(),
                provider: ochre_core::ProviderKind::ClaudeCode,
                provider_instance: None,
                model: None,
                model_options: Default::default(),
                permission_mode: mode,
                prompt: None,
                delegated_from: None,
            })
            .await
            .expect("thread");
        (ochre, thread, home)
    }

    async fn ask(ochre: &Ochre, thread: &ThreadId, name: &str, args: Value) -> String {
        let caller = crate::tools::Caller::Thread(thread.clone());
        crate::tools::call_as(ochre, name, &args, &caller)
            .await
            .expect_err("an error")
            .0
    }

    #[tokio::test]
    async fn a_call_names_exactly_one_page_and_checks_its_input() {
        let (ochre, thread, _home) = thread_in(PermissionMode::Supervised).await;
        let exactly_one = "Pass exactly one of html or path.";
        let both = json!({"html": "<p>x</p>", "path": "/tmp/a.html"});
        assert_eq!(
            ask(&ochre, &thread, "html_preview", both).await,
            exactly_one
        );
        assert_eq!(
            ask(&ochre, &thread, "html_preview", json!({})).await,
            exactly_one
        );
        // Only a thread that reads files without asking may pass a path.
        let by_path = json!({"path": "/tmp/a.html"});
        assert_eq!(
            ask(&ochre, &thread, "html_preview", by_path).await,
            "Pass html instead of path: only full-access threads may pass a path."
        );
        let empty = ask(&ochre, &thread, "html_preview", json!({"html": ""})).await;
        assert_eq!(empty, "`html` must be 1 to 512000 characters.");
        let long = json!({"html": "x".repeat(512_001)});
        assert_eq!(
            ask(&ochre, &thread, "html_preview", long).await,
            "`html` must be 1 to 512000 characters."
        );
        let width = json!({"html": "<p>x</p>", "width": "wide"});
        assert_eq!(
            ask(&ochre, &thread, "html_preview", width).await,
            "`width` must be an integer."
        );
        let appearance = json!({"html": "<p>x</p>", "appearance": "sepia"});
        assert_eq!(
            ask(&ochre, &thread, "html_preview", appearance).await,
            "`appearance` must be dark or light."
        );
        let unknown = json!({"html": "<p>x</p>", "theme": "x"});
        assert!(
            ask(&ochre, &thread, "html_preview", unknown)
                .await
                .starts_with("Unknown argument \"theme\".")
        );
        // Rendering needs the thread's own turn, which this one has no running.
        let render = json!({"html": "<p>x</p>", "title": "t", "height": 300});
        assert_eq!(
            ask(&ochre, &thread, "html_render", render).await,
            "The calling provider no longer owns an active thread run."
        );
        // Outside callers do not get these tools.
        let outside = crate::tools::call(&ochre, "html_render", &json!({})).await;
        assert!(outside.is_err());
    }

    #[tokio::test]
    async fn a_full_access_thread_may_pass_a_file() {
        let (ochre, thread, home) = thread_in(PermissionMode::FullAccess).await;
        let page = home.path().join("page.html");
        std::fs::write(&page, "<!doctype html><p>x</p>").expect("write");
        let path = page.to_string_lossy().into_owned();
        // The file reads; with no window there is nothing to render it in.
        let answer = ask(&ochre, &thread, "html_preview", json!({"path": path})).await;
        assert!(
            answer.starts_with("No HTML capture view is available."),
            "{answer}"
        );
        let text = home.path().join("notes.html");
        std::fs::write(&text, "API_KEY=abc").expect("write");
        let bad = text.to_string_lossy().into_owned();
        let answer = ask(&ochre, &thread, "html_preview", json!({"path": bad})).await;
        assert_eq!(
            answer,
            format!(
                "{bad} is not a readable HTML document. Pass an absolute path to a regular .html file that starts with <!doctype html> or <html>, or pass html instead."
            )
        );
    }

    #[test]
    fn the_tools_are_hidden_from_outside_clients() {
        for name in NAMES {
            assert!(crate::tools::THREAD_ONLY.contains(&name), "{name}");
        }
    }

    #[test]
    fn only_rendering_needs_the_threads_own_turn() {
        assert!(writes("html_render"));
        assert!(!writes("html_preview"));
    }
}
