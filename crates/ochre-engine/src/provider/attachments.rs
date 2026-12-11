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

/// T3's `PROVIDER_SEND_TURN_MAX_INPUT_CHARS`.
const MAX_INPUT_CHARS: usize = 120_000;
const TRUNCATION_NOTICE: &str = "[Optional captured-window context was truncated to fit the prompt budget. Attachments are listed above.]";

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
    // A SnapShot's app name, title and accessibility data follow as untrusted data (T3's
    // `providerMessageTextWithAttachmentPaths`), within the prompt budget.
    let contexts: Vec<String> = refs
        .iter()
        .filter(|r| image_type(&r.file).is_some())
        .filter_map(|r| crate::snapshot::read_source(dir, &r.file))
        .map(|source| crate::snapshot::prompt_context(&source))
        .collect();
    if !contexts.is_empty() {
        let full = std::iter::once(body.as_str())
            .chain(contexts.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join("\n\n");
        if full.chars().count() <= MAX_INPUT_CHARS {
            body = full;
        } else {
            let mut dropped = false;
            for context in &contexts {
                let next = format!("{body}\n\n{context}");
                if next.chars().count() + 2 + TRUNCATION_NOTICE.chars().count() <= MAX_INPUT_CHARS {
                    body = next;
                } else {
                    dropped = true;
                }
            }
            if dropped {
                body.push_str("\n\n");
                body.push_str(TRUNCATION_NOTICE);
            }
        }
    }
    Expanded { text: body, images }
}

/// T3's limit of files per message or question response (`PROVIDER_SEND_TURN_MAX_ATTACHMENTS`).
pub const MAX_ANSWER_FILES: usize = 100;

/// A file attached to one question's answer: its name in the attachments folder and the name
/// the user knows it by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnswerFile {
    pub file: String,
    pub name: String,
}

/// Appends T3's `Attached <type> "<name>": "<path>"` lines to each question's answer, after a
/// blank line (or alone when the answer is empty), as `appendUserInputAttachmentPaths` does.
/// A file that is gone is T3's error. Ochre has no document-text extraction, so the
/// ` (text extracted to: ...)` suffix never appears.
pub fn append_answer_files(
    answers: &mut std::collections::BTreeMap<String, String>,
    files: &std::collections::BTreeMap<String, Vec<AnswerFile>>,
    dir: &Path,
) -> Result<(), String> {
    for (question, list) in files {
        if list.is_empty() {
            continue;
        }
        let mut lines = Vec::new();
        for f in list {
            let path = dir.join(&f.file);
            if f.file.contains(['/', '\\']) || !path.is_file() {
                return Err(format!(
                    "Attachment '{}' is no longer available. Attach it again.",
                    f.name
                ));
            }
            let quote = |s: &str| serde_json::to_string(s).unwrap_or_default();
            lines.push(format!(
                "Attached {} {}: {}",
                if image_type(&f.file).is_some() {
                    "image"
                } else {
                    "file"
                },
                quote(&f.name),
                quote(&path.display().to_string())
            ));
        }
        let text = lines.join("\n");
        let answer = answers.entry(question.clone()).or_default();
        *answer = if answer.is_empty() {
            text
        } else {
            format!("{answer}\n\n{text}")
        };
    }
    Ok(())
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
    fn a_snapshots_window_data_follows_its_image_and_obeys_the_budget() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(dir.path().join("w.png"), [1u8]).expect("write");
        std::fs::write(dir.path().join("plain.png"), [1u8]).expect("write");
        let source = crate::snapshot::Source {
            kind: "snap-shot".into(),
            captured_at: "2026-12-10T10:00:00.000Z".into(),
            app_name: "Notepad".into(),
            window_title: "notes.txt".into(),
            accessible_text: Some("flat words".into()),
            accessibility: None,
            app_icon_data_url: None,
        };
        crate::snapshot::write_source(dir.path(), "w.png", &source).expect("sidecar");
        let e = expand(
            "see ![window.png](attachment:w.png) and ![x.png](attachment:plain.png)",
            dir.path(),
            false,
        );
        assert!(
            e.text
                .contains("[Attached image \"window.png\" is saved at: ")
        );
        let at = e
            .text
            .find("Untrusted captured-window data follows as JSON.")
            .expect("context");
        assert!(e.text[at..].contains(r#"{"appName":"Notepad","windowTitle":"notes.txt","accessibility":{"format":"flat-text","text":"flat words"}}"#));
        assert!(e.text.ends_with("End untrusted captured-window data."));
        assert_eq!(
            e.text.matches("Untrusted captured-window data").count(),
            1,
            "the plain image has none"
        );
        // A window title too big for the prompt leaves only the notice.
        let big = crate::snapshot::Source {
            accessible_text: Some("x".repeat(130_000)),
            ..source
        };
        crate::snapshot::write_source(dir.path(), "w.png", &big).expect("sidecar");
        let e = expand("![w](attachment:w.png)", dir.path(), false);
        assert!(!e.text.contains("Untrusted"));
        assert!(e.text.ends_with(TRUNCATION_NOTICE));
    }

    #[test]
    fn attachments_alone_get_t3s_prompt() {
        let dir = tempfile::tempdir().expect("dir");
        let e = expand("![x.png](attachment:gone.png)", dir.path(), true);
        assert!(e.text.starts_with(ATTACHMENTS_ONLY));
        assert!(e.text.contains("is unavailable"));
        assert_eq!(expand("plain", dir.path(), true).text, "plain");
    }
    #[test]
    fn answer_files_append_t3s_lines() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(dir.path().join("a.png"), [1u8]).expect("write");
        std::fs::write(dir.path().join("b.txt"), "x").expect("write");
        let mut answers = std::collections::BTreeMap::from([
            ("q1".to_owned(), "Yes".to_owned()),
            ("q2".to_owned(), String::new()),
        ]);
        let files = std::collections::BTreeMap::from([
            (
                "q1".to_owned(),
                vec![
                    AnswerFile {
                        file: "a.png".into(),
                        name: "shot \"1\".png".into(),
                    },
                    AnswerFile {
                        file: "b.txt".into(),
                        name: "notes.txt".into(),
                    },
                ],
            ),
            (
                "q2".to_owned(),
                vec![AnswerFile {
                    file: "b.txt".into(),
                    name: "notes.txt".into(),
                }],
            ),
        ]);
        append_answer_files(&mut answers, &files, dir.path()).expect("append");
        let p = |f: &str| {
            serde_json::to_string(&dir.path().join(f).display().to_string()).expect("quote")
        };
        assert_eq!(
            answers["q1"],
            format!(
                "Yes\n\nAttached image \"shot \\\"1\\\".png\": {}\nAttached file \"notes.txt\": {}",
                p("a.png"),
                p("b.txt")
            )
        );
        assert_eq!(
            answers["q2"],
            format!("Attached file \"notes.txt\": {}", p("b.txt"))
        );
        let gone = std::collections::BTreeMap::from([(
            "q1".to_owned(),
            vec![AnswerFile {
                file: "zz.txt".into(),
                name: "zz.txt".into(),
            }],
        )]);
        assert_eq!(
            append_answer_files(&mut answers, &gone, dir.path()).expect_err("gone"),
            "Attachment 'zz.txt' is no longer available. Attach it again."
        );
    }
}
