//! Attachment links in a message, as T3 sends them: `[label](attachment:<file>)`.

/// The scheme message links use for attachment files.
pub const SCHEME: &str = "attachment:";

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
