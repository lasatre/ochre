//! What Antigravity's ACP side needs beyond the protocol (T3's `AntigravityProtocol`,
//! `AntigravityAcpSupport` and `AntigravityClientFiles`): its `update_steps` checklist as a plan,
//! the client's text file reads, and prompt blocks for attachments. Pure functions; the
//! translator does the talking.

use base64::Engine as _;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// A plan the agent reported: each step's text and its status as Codex's plan row names it
/// (`pending`, `inProgress`, `completed`).
pub type Steps = Vec<(String, &'static str)>;

fn status_of(status: &str) -> &'static str {
    match status {
        "completed" | "done" => "completed",
        "in_progress" | "inProgress" => "inProgress",
        _ => "pending",
    }
}

/// An ACP `plan` update's entries.
pub fn plan_steps(update: &Value) -> Steps {
    update["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let text = e["content"].as_str()?.trim();
            (!text.is_empty()).then(|| {
                (
                    text.to_owned(),
                    status_of(e["status"].as_str().unwrap_or_default()),
                )
            })
        })
        .collect()
}

/// agy reports its checklist only as `Run update_steps` tool calls (`rawInput.steps`), never as
/// ACP `plan` updates.
pub fn is_update_steps(update: &Value) -> bool {
    update["title"] == "Run update_steps" && matches!(update["kind"].as_str(), None | Some("other"))
}

/// The steps of an `update_steps` call's input, `None` when it carries none.
pub fn update_steps(raw_input: &Value) -> Option<Steps> {
    let steps = raw_input["steps"].as_array()?;
    Some(
        steps
            .iter()
            .filter_map(|s| {
                let title = s["title"].as_str()?;
                Some((
                    title.to_owned(),
                    status_of(s["status"].as_str().unwrap_or_default()),
                ))
            })
            .collect(),
    )
}

// ---- client file reads ----

/// T3's cap on a client file read.
const READ_MAX_BYTES: u64 = 8 * 1024 * 1024;

type Refusal = (i64, String);

fn invalid(message: String) -> Refusal {
    (-32602, message)
}

/// The path a request names, resolved through links and checked against the allowed roots. A
/// path that does not exist yet is checked through its deepest existing parent.
fn resolve(roots: &[PathBuf], cwd: &Path, requested: &str) -> Result<PathBuf, Refusal> {
    let outside = || {
        invalid(format!(
            "Path '{requested}' is outside the session workspace."
        ))
    };
    let path = Path::new(requested);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let mut candidate = joined.as_path();
    let mut missing: Vec<&std::ffi::OsStr> = Vec::new();
    let real = loop {
        match std::fs::canonicalize(candidate) {
            Ok(real) => break real,
            Err(_) => {
                // Walk up only past entries that are not there, never past a dangling link.
                if candidate.symlink_metadata().is_ok() {
                    return Err(outside());
                }
                let (Some(parent), Some(name)) = (candidate.parent(), candidate.file_name()) else {
                    return Err(outside());
                };
                missing.push(name);
                candidate = parent;
            }
        }
    };
    let real = missing.iter().rev().fold(real, |p, n| p.join(n));
    let inside = roots.iter().any(|root| {
        std::fs::canonicalize(root)
            .map(|r| real.starts_with(r))
            .unwrap_or(false)
    });
    inside.then_some(real).ok_or_else(outside)
}

/// `fs/read_text_file`: the file (or the `line`/`limit` window of it, lines counted from 1) as
/// text. Errors are the JSON-RPC code and message.
pub fn read_text_file(roots: &[PathBuf], cwd: &Path, params: &Value) -> Result<Value, Refusal> {
    let requested = params["path"].as_str().unwrap_or_default();
    let path = resolve(roots, cwd, requested)?;
    let meta =
        std::fs::metadata(&path).map_err(|_| (-32002, format!("File '{requested}' not found.")))?;
    if !meta.is_file() || meta.len() > READ_MAX_BYTES {
        return Err(invalid(format!(
            "File '{requested}' is not a readable text file under {READ_MAX_BYTES} bytes."
        )));
    }
    let bytes =
        std::fs::read(&path).map_err(|_| (-32603, format!("Could not read '{requested}'.")))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| invalid(format!("File '{requested}' is not a UTF-8 text file.")))?;
    if text.contains('\0') {
        return Err(invalid(format!("File '{requested}' contains binary data.")));
    }
    let (line, limit) = (params["line"].as_u64(), params["limit"].as_u64());
    if line.is_none() && limit.is_none() {
        return Ok(json!({ "content": text }));
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let start = (line.unwrap_or(1).saturating_sub(1) as usize).min(lines.len());
    let end = limit.map_or(lines.len(), |l| (start + l as usize).min(lines.len()));
    Ok(json!({ "content": lines[start..end].join("\n") }))
}

// ---- prompt blocks ----

/// What the agent's `initialize` said it takes in a prompt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PromptCaps {
    pub image: bool,
    pub audio: bool,
    pub embedded_context: bool,
}

impl PromptCaps {
    pub fn of(capabilities: &Value) -> Self {
        let caps = &capabilities["promptCapabilities"];
        Self {
            image: caps["image"] == true,
            audio: caps["audio"] == true,
            embedded_context: caps["embeddedContext"] == true,
        }
    }
}

const IMAGE_MAX_BYTES: u64 = 10 * 1024 * 1024;
const AUDIO_MAX_BYTES: u64 = 20 * 1024 * 1024;
const TEXT_MAX_BYTES: u64 = 1024 * 1024;
const TOTAL_MAX_BYTES: u64 = 50 * 1024 * 1024;

fn extension(file: &str) -> String {
    file.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

fn image_mime(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => return None,
    })
}

fn audio_mime(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "mp3" => "audio/mpeg",
        "m4a" | "mp4" => "audio/mp4",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "webm" => "audio/webm",
        _ => return None,
    })
}

const TEXT_EXTENSIONS: &[&str] = &[
    "txt", "md", "mdx", "json", "jsonl", "yaml", "yml", "toml", "xml", "csv", "tsv", "js", "jsx",
    "mjs", "cjs", "ts", "tsx", "html", "css", "scss", "less", "py", "rs", "go", "java", "kt",
    "swift", "c", "h", "cc", "cpp", "hpp", "cs", "rb", "php", "sh", "bash", "zsh", "sql",
    "graphql", "svelte", "vue", "log", "diff", "patch", "ini", "conf",
];

fn file_uri(path: &Path) -> String {
    let text = path.display().to_string().replace('\\', "/");
    let text = text.strip_prefix("//?/").unwrap_or(&text);
    if text.starts_with('/') {
        format!("file://{text}")
    } else {
        format!("file:///{text}")
    }
}

/// Blocks for the attachments a message links (`[name](attachment:file)`), after its text block,
/// as T3's `buildAntigravityPrompt` makes them: images, audio, PDFs (as links) and text files
/// (embedded). What the agent does not take, or is too large, stays a path in the text.
pub fn prompt_blocks(text: &str, dir: &Path, caps: PromptCaps) -> Vec<Value> {
    let mut blocks = Vec::new();
    let mut total = 0u64;
    for reference in super::attachments::references(text) {
        let path = dir.join(&reference.file);
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let ext = extension(&reference.file);
        let size = meta.len();
        let fits = |limit: u64| size <= limit && total + size <= TOTAL_MAX_BYTES;
        let name = reference.label.clone();
        if let Some(mime) = image_mime(&ext) {
            if caps.image
                && fits(IMAGE_MAX_BYTES)
                && let Ok(bytes) = std::fs::read(&path)
            {
                total += size;
                blocks.push(json!({ "type": "image", "mimeType": mime,
                    "data": base64::engine::general_purpose::STANDARD.encode(bytes) }));
            }
        } else if let Some(mime) = audio_mime(&ext) {
            if caps.audio
                && fits(AUDIO_MAX_BYTES)
                && let Ok(bytes) = std::fs::read(&path)
            {
                total += size;
                blocks.push(json!({ "type": "audio", "mimeType": mime,
                    "data": base64::engine::general_purpose::STANDARD.encode(bytes) }));
            }
        } else if ext == "pdf" {
            if caps.embedded_context && fits(TOTAL_MAX_BYTES) {
                total += size;
                blocks.push(
                    json!({ "type": "resource_link", "uri": file_uri(&path), "name": name,
                    "mimeType": "application/pdf", "size": size }),
                );
            }
        } else if TEXT_EXTENSIONS.contains(&ext.as_str())
            && caps.embedded_context
            && fits(TEXT_MAX_BYTES)
            && let Ok(bytes) = std::fs::read(&path)
            && let Ok(text) = String::from_utf8(bytes)
            && !text.contains('\0')
        {
            total += size;
            blocks.push(json!({ "type": "resource",
                "resource": { "uri": file_uri(&path), "mimeType": "text/plain", "text": text } }));
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn an_update_steps_call_is_a_checklist() {
        let call = json!({ "title": "Run update_steps", "kind": "other" });
        assert!(is_update_steps(&call));
        assert!(!is_update_steps(
            &json!({ "title": "Run update_steps", "kind": "execute" })
        ));
        let steps = update_steps(&json!({ "steps": [
            { "title": "Create a.txt", "status": "done" },
            { "title": "Create b.txt", "status": "in_progress" },
            { "title": "Test", "status": "pending" } ] }))
        .unwrap();
        assert_eq!(
            steps,
            [
                ("Create a.txt".to_owned(), "completed"),
                ("Create b.txt".to_owned(), "inProgress"),
                ("Test".to_owned(), "pending")
            ]
        );
        assert!(update_steps(&json!({})).is_none());
    }

    #[test]
    fn files_are_read_inside_the_workspace_only() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\nthree").unwrap();
        std::fs::write(outside.path().join("b.txt"), "secret").unwrap();
        std::fs::write(dir.path().join("bin.dat"), [0u8, 1, 2]).unwrap();
        let roots = vec![dir.path().to_path_buf()];
        let read = |p: &str, extra: Value| {
            let mut params = json!({ "path": p });
            for (k, v) in extra.as_object().unwrap() {
                params[k] = v.clone();
            }
            read_text_file(&roots, dir.path(), &params)
        };
        assert_eq!(
            read("a.txt", json!({})).unwrap()["content"],
            "one\ntwo\nthree"
        );
        // Lines count from 1; `limit` is a line count.
        assert_eq!(
            read("a.txt", json!({ "line": 2, "limit": 1 })).unwrap()["content"],
            "two"
        );
        let outer = outside.path().join("b.txt").display().to_string();
        assert_eq!(read(&outer, json!({})).unwrap_err().0, -32602);
        assert_eq!(read("../x", json!({})).unwrap_err().0, -32602);
        assert_eq!(read("missing.txt", json!({})).unwrap_err().0, -32002);
        assert!(read("bin.dat", json!({})).unwrap_err().1.contains("binary"));
    }

    #[test]
    fn attachments_become_the_blocks_the_agent_takes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("p.png"), [1u8, 2, 3]).unwrap();
        std::fs::write(dir.path().join("n.rs"), "fn main() {}").unwrap();
        std::fs::write(dir.path().join("d.pdf"), b"%PDF").unwrap();
        std::fs::write(dir.path().join("x.zip"), b"PK").unwrap();
        let text = "look ![p](attachment:p.png) [n.rs](attachment:n.rs) [d](attachment:d.pdf) [z](attachment:x.zip)";
        let all = PromptCaps {
            image: true,
            audio: true,
            embedded_context: true,
        };
        let blocks = prompt_blocks(text, dir.path(), all);
        let kinds: Vec<&str> = blocks.iter().map(|b| b["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["image", "resource", "resource_link"]);
        assert_eq!(blocks[0]["mimeType"], "image/png");
        assert_eq!(blocks[1]["resource"]["text"], "fn main() {}");
        assert_eq!(blocks[2]["mimeType"], "application/pdf");
        // An agent that takes no images or embedded context gets paths in the text only.
        assert!(prompt_blocks(text, dir.path(), PromptCaps::default()).is_empty());
    }
}
