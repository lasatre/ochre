//! `html_preview` and `html_render` as facade methods: prepare the page, show it in the
//! window's capture view, publish it next to the thread.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use ochre_core::ThreadId;

use super::capture::ConsoleMessage;
use super::page::{MAX_INLINE_CHARS, PageError};
use super::theme::Theme;
use crate::automation::{BoxFut, PageLink};

/// The window's side of the capture view: one hidden web view that renders every page.
pub trait HtmlHost: Send + Sync {
    /// The protocol link to the capture view, which the window makes on first use.
    fn capture_link(&self) -> BoxFut<'_, Result<Arc<dyn PageLink>, String>>;
    /// Closes the capture view (it is made again on next use).
    fn close_capture(&self) -> BoxFut<'_, ()>;
    /// The theme the window paints with now, or with `dark` as the appearance when one is given:
    /// what a page is shown in, so pictures match what the person sees.
    fn theme(&self, dark: Option<bool>) -> BoxFut<'_, Theme>;
    /// The hosts only a fake-IP DNS answered since the last call, with the address it gave.
    fn take_proxy_notes(&self) -> Vec<(String, String)>;
}

pub enum HtmlSource {
    Html(String),
    Path(String),
}

/// A tool call's failure: T3's message, and whether the caller's input caused it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlRenderError {
    pub message: String,
    pub invalid_request: bool,
}

impl std::fmt::Display for HtmlRenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HtmlRenderError {}

impl From<PageError> for HtmlRenderError {
    fn from(error: PageError) -> Self {
        Self {
            message: error.to_string(),
            invalid_request: true,
        }
    }
}

pub(crate) fn failure(message: impl Into<String>) -> HtmlRenderError {
    HtmlRenderError {
        message: message.into(),
        invalid_request: false,
    }
}

/// A preview as the tool reports it, before the PNG becomes an image block.
pub struct HtmlPreview {
    pub png: String,
    pub width: u32,
    pub content_height: u32,
    pub captured_height: u32,
    pub console_messages: Vec<ConsoleMessage>,
    pub missing_images: Vec<String>,
}

#[derive(Default)]
pub struct HtmlState {
    pub(crate) host: std::sync::Mutex<Option<Arc<dyn HtmlHost>>>,
    /// One page is captured at a time: the view is shared.
    pub(crate) capture: tokio::sync::Mutex<()>,
    pub(crate) uses: AtomicU64,
}

// ---- attachments -----------------------------------------------------------------------------

const THREAD_SEGMENT_MAX_CHARS: usize = 80;

/// T3's `toSafeThreadAttachmentSegment`.
fn thread_segment(thread: &str) -> Option<String> {
    let mut segment = String::new();
    for c in thread.trim().to_lowercase().chars() {
        let c = if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            c
        } else {
            '-'
        };
        if c == '-' && segment.ends_with('-') {
            continue;
        }
        segment.push(c);
    }
    let trimmed = segment.trim_matches(|c| c == '-' || c == '_');
    let cut: String = trimmed.chars().take(THREAD_SEGMENT_MAX_CHARS).collect();
    let cut = cut.trim_end_matches(['-', '_']).to_owned();
    match cut.as_str() {
        "" => None,
        "pending" => Some("_pending".to_owned()),
        _ => Some(cut),
    }
}

/// A new attachment id for a page of `thread`: the thread, a random id and the `-html` suffix
/// (T3's `createAttachmentId(threadId, "html")`).
pub fn new_attachment_id(thread: &ThreadId) -> Option<String> {
    Some(format!(
        "{}-{}-html",
        thread_segment(thread.as_str())?,
        uuid::Uuid::new_v4()
    ))
}

/// Whether `stem` is the id of one of `segment`'s pages.
fn is_page_of(stem: &str, segment: &str) -> bool {
    let Some(rest) = stem
        .strip_suffix("-html")
        .and_then(|s| s.strip_prefix(segment))
        .and_then(|s| s.strip_prefix('-'))
    else {
        return false;
    };
    rest.len() == 36
        && rest.chars().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == '-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

/// Removes the pages a deleted thread published, and their timeline pictures.
pub fn delete_thread_pages(attachments: &Path, thread: &ThreadId) {
    let Some(segment) = thread_segment(thread.as_str()) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(attachments) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let stem = name
            .strip_suffix(".html")
            .or_else(|| super::snapshot::page_of(&name));
        if stem.is_some_and(|stem| is_page_of(stem, &segment)) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The file a published page is in.
pub fn page_path(attachments: &Path, attachment_id: &str) -> Option<std::path::PathBuf> {
    let safe = !attachment_id.is_empty()
        && attachment_id.len() <= 256
        && attachment_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    safe.then(|| attachments.join(format!("{attachment_id}.html")))
}

/// The inline HTML a tool call may carry.
pub fn inline_html_within_limit(html: &str) -> bool {
    !html.is_empty() && html.chars().count() <= MAX_INLINE_CHARS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_ids_name_their_thread_and_end_in_html() {
        let id = new_attachment_id(&ThreadId::from("Thread_ABC 1")).expect("id");
        assert!(id.starts_with("thread_abc-1-"), "{id}");
        assert!(id.ends_with("-html"));
        assert!(is_page_of(&id, "thread_abc-1"));
        assert!(new_attachment_id(&ThreadId::from("!!!")).is_none());
        assert_eq!(thread_segment("pending").as_deref(), Some("_pending"));
        assert_eq!(thread_segment("a__").as_deref(), Some("a"));
        assert_eq!(thread_segment(&"x".repeat(200)).map(|s| s.len()), Some(80));
    }

    #[test]
    fn deleting_a_thread_removes_only_its_pages() {
        let dir = tempfile::tempdir().expect("dir");
        let mine = new_attachment_id(&ThreadId::from("t-1")).expect("id");
        let other = new_attachment_id(&ThreadId::from("t-1-b")).expect("id");
        for name in [
            format!("{mine}.html"),
            format!("{other}.html"),
            "t-1-notes.html".to_owned(),
            "t-1.html".to_owned(),
            "image.png".to_owned(),
            crate::html_render::snapshot::SnapshotKey::new(
                &mine,
                728.0,
                1.0,
                &crate::html_render::theme::default_theme(true),
            )
            .file_name(300),
        ] {
            std::fs::write(dir.path().join(name), "x").expect("write");
        }
        delete_thread_pages(dir.path(), &ThreadId::from("t-1"));
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .expect("dir")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        let mut expected = vec![
            format!("{other}.html"),
            "image.png".to_owned(),
            "t-1-notes.html".to_owned(),
            "t-1.html".to_owned(),
        ];
        expected.sort();
        assert_eq!(left, expected);
    }

    #[test]
    fn a_page_path_stays_in_the_attachments_folder() {
        let dir = Path::new("/home/attachments");
        assert!(page_path(dir, "t-1-aaaa-html").is_some());
        assert!(page_path(dir, "../x").is_none());
        assert!(page_path(dir, "a/b").is_none());
        assert!(page_path(dir, "").is_none());
    }
}
