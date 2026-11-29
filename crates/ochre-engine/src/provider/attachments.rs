//! Attachments in a user message, as T3 sends them: the message text carries
//! `[label](attachment:<file>)` links (`![..]` for images) to files in `<home>/attachments`; the
//! provider gets the text with each link as `[Image: label]` / `[File: label]`, a line naming
//! every file's saved path, and images as base64 blocks (Claude only).

use std::path::Path;

use base64::Engine as _;

/// The scheme message links use for attachment files.
pub const SCHEME: &str = "attachment:";

/// T3's prompt for a message that is only attachments.
pub const ATTACHMENTS_ONLY: &str = "[User attached one or more files without additional text. Respond using the conversation context and the attached files.]";

/// T3's per-image limit (`PROVIDER_SEND_TURN_MAX_IMAGE_BYTES`).
const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
/// T3's Claude budget for base64 data in one message (`CLAUDE_ATTACHMENT_MAX_BYTES`).
const MAX_BASE64_BYTES: usize = 28 * 1024 * 1024;

/// One `[label](attachment:file)` link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    /// Byte range of the whole link (with a leading `!`).
    pub range: std::ops::Range<usize>,
    pub label: String,
    pub file: String,
}

pub fn references(text: &str) -> Vec<Reference> {
    let marker = format!("]({SCHEME}");
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find(&marker).map(|i| i + from) {
        let after = at + marker.len();
        let (Some(open), Some(close)) = (text[..at].rfind('['), text[after..].find(')')) else {
            break;
        };
        let start = if text[..open].ends_with('!') {
            open - 1
        } else {
            open
        };
        let file = &text[after..after + close];
        if !file.is_empty() && !file.contains(['/', '\\']) && start >= from {
            out.push(Reference {
                range: start..after + close + 1,
                label: text[open + 1..at].to_owned(),
                file: file.to_owned(),
            });
        }
        from = after + close + 1;
    }
    out
}

/// The image media type for a file name, when it is one Claude accepts.
pub fn image_type(file: &str) -> Option<&'static str> {
    let ext = file.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    })
}

pub struct Expanded {
    pub text: String,
    /// `(media type, base64)` for each image sent inline.
    pub images: Vec<(String, String)>,
}

/// The message as the provider gets it. `inline_images` reads image files into base64 blocks.
pub fn expand(text: &str, dir: &Path, inline_images: bool) -> Expanded {
    let refs = references(text);
    if refs.is_empty() {
        return Expanded {
            text: text.to_owned(),
            images: Vec::new(),
        };
    }
    let mut body = String::new();
    let mut last = 0;
    for r in &refs {
        body.push_str(&text[last..r.range.start]);
        let kind = if image_type(&r.file).is_some() {
            "Image"
        } else {
            "File"
        };
        body.push_str(&format!("[{kind}: {}]", r.label));
        last = r.range.end;
    }
    body.push_str(&text[last..]);
    let stripped: String = {
        let mut s = String::new();
        let mut last = 0;
        for r in &refs {
            s.push_str(&text[last..r.range.start]);
            last = r.range.end;
        }
        s.push_str(&text[last..]);
        s
    };
    if stripped.trim().is_empty() {
        body = ATTACHMENTS_ONLY.to_owned();
    }
    let mut images = Vec::new();
    let mut budget = MAX_BASE64_BYTES;
    let mut lines = Vec::new();
    for r in &refs {
        let path = dir.join(&r.file);
        let image = image_type(&r.file);
        if !path.is_file() {
            lines.push(format!(
                "[Attached file \"{}\" is unavailable: it is no longer in the attachments folder.]",
                r.label
            ));
            continue;
        }
        lines.push(format!(
            "[Attached {} \"{}\" is saved at: {}]",
            if image.is_some() { "image" } else { "file" },
            r.label,
            path.display()
        ));
        if let (true, Some(media)) = (inline_images, image)
            && std::fs::metadata(&path).is_ok_and(|m| m.len() <= MAX_IMAGE_BYTES)
            && let Ok(bytes) = std::fs::read(&path)
        {
            let data = base64::engine::general_purpose::STANDARD.encode(bytes);
            if data.len() <= budget {
                budget -= data.len();
                images.push((media.to_owned(), data));
            }
        }
    }
    body.push_str("\n\n");
    body.push_str(&lines.join("\n"));
    Expanded { text: body, images }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_become_markers_paths_and_images() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(dir.path().join("a.png"), [1u8, 2, 3]).expect("write");
        std::fs::write(dir.path().join("b.txt"), "x").expect("write");
        let text = "look ![shot.png](attachment:a.png) and [notes.txt](attachment:b.txt)";
        assert_eq!(references(text).len(), 2);
        let e = expand(text, dir.path(), true);
        assert!(
            e.text
                .starts_with("look [Image: shot.png] and [File: notes.txt]\n\n")
        );
        assert!(
            e.text
                .contains("[Attached image \"shot.png\" is saved at: ")
        );
        assert!(
            e.text
                .contains("[Attached file \"notes.txt\" is saved at: ")
        );
        assert_eq!(e.images, vec![("image/png".to_owned(), "AQID".to_owned())]);
        assert!(expand(text, dir.path(), false).images.is_empty());
    }

    #[test]
    fn attachments_alone_get_t3s_prompt() {
        let dir = tempfile::tempdir().expect("dir");
        let e = expand("![x.png](attachment:gone.png)", dir.path(), true);
        assert!(e.text.starts_with(ATTACHMENTS_ONLY));
        assert!(e.text.contains("is unavailable"));
        assert_eq!(expand("plain", dir.path(), true).text, "plain");
    }
}
