//! Screenshots and screen recordings of the browser tabs, for the person (the camera button) and
//! for agents (`preview_recording_start` and `preview_recording_stop`).
//!
//! T3 records a tab with the DevTools screencast composed on a canvas and encoded by the
//! browser's own `MediaRecorder` (`apps/web/src/browser/browserRecording.ts`,
//! `recordingCompositor.ts`). Ochre has no `MediaRecorder`: [`session`] takes the same screencast
//! and the same overlay, composes it at a constant frame rate ([`timeline`], [`overlay`]) and
//! has Windows Media Foundation encode H.264 into an MP4 (`ochre-video`).

pub mod overlay;
pub(crate) mod session;
pub mod timeline;

#[cfg(test)]
pub(crate) use session::tests::jpeg as test_jpeg;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ochre_core::ThreadId;
use serde_json::{Value, json};

pub use session::{Finished, Options, Session};

use crate::automation::{AutomationError, PageLink};

/// T3's limit on a recording handed to an agent (`PROVIDER_SEND_TURN_MAX_FILE_BYTES`).
pub const MAX_AGENT_BYTES: u64 = 50 * 1024 * 1024;
/// The window's primary and background colours (T3's annotation theme): the agent's cursor and
/// the click ring follow them. Set by the window when its theme changes.
static THEME: Mutex<([u8; 3], [u8; 3])> = Mutex::new(([0x25, 0x63, 0xeb], [0xff, 0xff, 0xff]));

pub fn set_theme(primary: [u8; 3], background: [u8; 3]) {
    *THEME.lock().unwrap_or_else(|e| e.into_inner()) = (primary, background);
}

pub fn theme() -> ([u8; 3], [u8; 3]) {
    *THEME.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn hex(color: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2])
}

pub const VIDEO_MIME: &str = "video/mp4";

/// The folders and settings a recording call needs, filled in by the facade.
#[derive(Clone, Debug)]
pub struct Env {
    /// `<home>/browser/artifacts`: where captures a person asked for are kept.
    pub artifacts: PathBuf,
    /// Where an agent's recording is handed over.
    pub attachments: PathBuf,
    pub options: Options,
}

/// A saved screenshot or recording (T3's `DesktopPreviewRecordingArtifact`).
#[derive(Clone, Debug, PartialEq)]
pub struct Artifact {
    pub id: String,
    pub tab_id: String,
    pub path: PathBuf,
    pub mime_type: String,
    pub size_bytes: u64,
    pub created_at: String,
}

impl Artifact {
    pub fn json(&self) -> Value {
        json!({
            "id": self.id,
            "tabId": self.tab_id,
            "path": self.path.display().to_string(),
            "mimeType": self.mime_type,
            "sizeBytes": self.size_bytes,
            "createdAt": self.created_at,
        })
    }
}

pub fn base36(mut n: u128) -> String {
    if n == 0 {
        return "0".into();
    }
    let mut digits = Vec::new();
    while n > 0 {
        digits.push(char::from_digit((n % 36) as u32, 36).unwrap_or('0'));
        n /= 36;
    }
    digits.iter().rev().collect()
}

/// The part of a file name that says which site a screenshot is of.
pub fn site_slug(url: &str) -> String {
    let host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_lowercase))
        .unwrap_or_default();
    let mut out = String::new();
    for ch in host.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out: String = out.trim_matches('-').chars().take(40).collect();
    let out = out.trim_end_matches('-').to_owned();
    if out.is_empty() {
        "site".to_owned()
    } else {
        out
    }
}

fn unique() -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let short: String = uuid::Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(8)
        .collect();
    format!("{}-{short}", base36(millis))
}

fn iso_now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// T3's name for a saved screenshot: `browser-screenshot-<site>-<time>-<random>`.
pub fn screenshot_id(page_url: &str) -> String {
    format!("browser-screenshot-{}-{}", site_slug(page_url), unique())
}

/// T3's name for a saved recording: `browser-recording-<time>-<random>`.
pub fn recording_id() -> String {
    format!("browser-recording-{}", unique())
}

/// Saves a PNG screenshot of the tab into the artifacts folder.
pub fn save_screenshot(
    dir: &Path,
    tab_id: &str,
    page_url: &str,
    png: &[u8],
) -> Result<Artifact, String> {
    let id = screenshot_id(page_url);
    let path = dir.join(format!("{id}.png"));
    std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&path, png))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Artifact {
        id,
        tab_id: tab_id.to_owned(),
        path,
        mime_type: "image/png".to_owned(),
        size_bytes: png.len() as u64,
        created_at: iso_now(),
    })
}

/// Moves an agent's recording into the attachments folder under the thread's name, as T3's
/// `claimPreviewRecording` does for the file the desktop app uploaded.
pub fn claim(
    attachments: &Path,
    thread: &ThreadId,
    artifact: Artifact,
) -> Result<Artifact, AutomationError> {
    if artifact.size_bytes == 0 || artifact.size_bytes > MAX_AGENT_BYTES {
        let _ = std::fs::remove_file(&artifact.path);
        return Err(if artifact.size_bytes == 0 {
            AutomationError::recording_empty()
        } else {
            AutomationError::recording_too_large()
        });
    }
    let segment: String = thread
        .as_str()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(80)
        .collect();
    let id = format!("{segment}-{}-mp4", uuid::Uuid::new_v4().simple());
    let path = attachments.join(format!("{id}.mp4"));
    let moved = std::fs::create_dir_all(attachments).and_then(|()| {
        std::fs::rename(&artifact.path, &path).or_else(|_| {
            std::fs::copy(&artifact.path, &path).and_then(|_| std::fs::remove_file(&artifact.path))
        })
    });
    moved.map_err(|_| AutomationError::recording_transfer())?;
    Ok(Artifact {
        id,
        path,
        ..artifact
    })
}

/// What a retention sweep removed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Swept {
    pub files: usize,
    pub bytes: u64,
}

/// Deletes the files directly in `dir` that were last written more than `days` days before `now`
/// (T3's `cleanFiles` for browser artifacts: files only, no links, nothing outside the folder).
pub fn sweep_old(dir: &Path, days: u32, now: std::time::SystemTime) -> std::io::Result<Swept> {
    let mut swept = Swept::default();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(swept);
    };
    let age = std::time::Duration::from_secs(u64::from(days) * 86_400);
    for entry in entries.flatten() {
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let expired = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|old| old > age);
        if expired && std::fs::remove_file(entry.path()).is_ok() {
            swept.files += 1;
            swept.bytes += meta.len();
        }
    }
    Ok(swept)
}

enum Slot {
    Starting,
    Active(Box<Active>),
}

struct Active {
    thread: ThreadId,
    session: Session,
    path: PathBuf,
    id: String,
    started_at: String,
}

/// The recordings in progress, by tab.
#[derive(Default)]
pub struct Recordings {
    slots: Mutex<HashMap<String, Slot>>,
}

impl Recordings {
    fn slots(&self) -> std::sync::MutexGuard<'_, HashMap<String, Slot>> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts recording `tab`; when it already is being recorded, says since when.
    pub async fn start(
        &self,
        env: &Env,
        thread: &ThreadId,
        tab: &str,
        link: Arc<dyn PageLink>,
        agent_active: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<String, AutomationError> {
        {
            let mut slots = self.slots();
            match slots.get(tab) {
                Some(Slot::Active(active)) => return Ok(active.started_at.clone()),
                Some(Slot::Starting) => {
                    return Err(AutomationError::execution(
                        "recordingStart",
                        "this tab's recording is already starting",
                    ));
                }
                None => {
                    slots.insert(tab.to_owned(), Slot::Starting);
                }
            }
        }
        let id = recording_id();
        let path = env.artifacts.join(format!("{id}.mp4"));
        let started_at = iso_now();
        match Session::start(link, &path, env.options.clone(), agent_active).await {
            Ok(session) => {
                self.slots().insert(
                    tab.to_owned(),
                    Slot::Active(Box::new(Active {
                        thread: thread.clone(),
                        session,
                        path,
                        id,
                        started_at: started_at.clone(),
                    })),
                );
                Ok(started_at)
            }
            Err(error) => {
                self.slots().remove(tab);
                let _ = std::fs::remove_file(&path);
                Err(AutomationError::execution("recordingStart", error))
            }
        }
    }

    /// Ends the recording of `tab` and returns the finished file.
    pub async fn stop(&self, tab: &str) -> Result<Artifact, AutomationError> {
        let slot = self.slots().remove(tab);
        let active = match slot {
            Some(Slot::Active(active)) => active,
            Some(Slot::Starting) => {
                self.slots().insert(tab.to_owned(), Slot::Starting);
                return Err(AutomationError::execution(
                    "recordingStop",
                    "this tab's recording is still starting",
                ));
            }
            None => return Err(AutomationError::recording_not_active()),
        };
        let Active {
            session, path, id, ..
        } = *active;
        match session.stop().await {
            Ok(_) => {
                let size_bytes = std::fs::metadata(&path).map_or(0, |m| m.len());
                if size_bytes == 0 {
                    let _ = std::fs::remove_file(&path);
                    return Err(AutomationError::recording_empty());
                }
                Ok(Artifact {
                    id,
                    tab_id: tab.to_owned(),
                    path,
                    mime_type: VIDEO_MIME.to_owned(),
                    size_bytes,
                    created_at: iso_now(),
                })
            }
            Err(error) => {
                let _ = std::fs::remove_file(&path);
                Err(AutomationError::execution("recordingStop", error))
            }
        }
    }

    /// Drops the recording of a tab that is closing, keeping nothing.
    pub async fn discard(&self, tab: &str) {
        let slot = self.slots().remove(tab);
        if let Some(Slot::Active(active)) = slot {
            let path = active.path.clone();
            let _ = active.session.stop().await;
            let _ = std::fs::remove_file(path);
        }
    }

    /// The tabs of `thread` being recorded.
    pub fn tabs_of(&self, thread: &ThreadId) -> Vec<String> {
        self.slots()
            .iter()
            .filter_map(|(tab, slot)| match slot {
                Slot::Active(active) if &active.thread == thread => Some(tab.clone()),
                _ => None,
            })
            .collect()
    }

    /// Every tab being recorded, with its thread.
    pub fn all(&self) -> Vec<(ThreadId, String)> {
        self.slots()
            .iter()
            .filter_map(|(tab, slot)| match slot {
                Slot::Active(active) => Some((active.thread.clone(), tab.clone())),
                _ => None,
            })
            .collect()
    }

    pub fn started_at(&self, tab: &str) -> Option<String> {
        match self.slots().get(tab) {
            Some(Slot::Active(active)) => Some(active.started_at.clone()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_t3s() {
        assert!(recording_id().starts_with("browser-recording-"));
        let shot = screenshot_id("https://Docs.Example.com/a");
        assert!(
            shot.starts_with("browser-screenshot-docs-example-com-"),
            "{shot}"
        );
        assert_eq!(site_slug("not a url"), "site");
    }

    #[test]
    fn a_screenshot_is_saved_with_its_size() {
        let dir = tempfile::tempdir().expect("dir");
        let art =
            save_screenshot(dir.path(), "tab_1", "http://localhost:3000/", b"png").expect("saved");
        assert_eq!((art.size_bytes, art.mime_type.as_str()), (3, "image/png"));
        assert_eq!(std::fs::read(&art.path).expect("file"), b"png");
        assert_eq!(art.json()["tabId"], "tab_1");
    }

    fn video(dir: &Path, bytes: usize) -> Artifact {
        let path = dir.join("browser-recording-x.mp4");
        std::fs::write(&path, vec![0u8; bytes]).expect("write");
        Artifact {
            id: "browser-recording-x".into(),
            tab_id: "tab_1".into(),
            path,
            mime_type: VIDEO_MIME.into(),
            size_bytes: bytes as u64,
            created_at: iso_now(),
        }
    }

    #[test]
    fn an_agents_recording_moves_into_the_attachments_under_the_threads_name() {
        let dir = tempfile::tempdir().expect("dir");
        let (artifacts, attachments) = (dir.path().join("a"), dir.path().join("att"));
        std::fs::create_dir_all(&artifacts).expect("dir");
        let thread = ThreadId::from("thread-abc");
        let claimed = claim(&attachments, &thread, video(&artifacts, 10)).expect("claimed");
        assert!(claimed.id.starts_with("thread-abc-") && claimed.id.ends_with("-mp4"));
        assert_eq!(
            claimed.path,
            attachments.join(format!("{}.mp4", claimed.id))
        );
        assert!(claimed.path.exists());
        assert!(!artifacts.join("browser-recording-x.mp4").exists());
    }

    #[test]
    fn an_empty_or_oversized_recording_is_refused_and_removed() {
        let dir = tempfile::tempdir().expect("dir");
        let thread = ThreadId::from("t");
        let mut big = video(dir.path(), 4);
        big.size_bytes = MAX_AGENT_BYTES + 1;
        let err = claim(&dir.path().join("att"), &thread, big).expect_err("too big");
        assert_eq!(err.tag, "PreviewAutomationRecordingTooLargeError");
        assert_eq!(
            err.message,
            "The recording exceeds 50 MiB. Make a shorter recording."
        );
        assert!(!dir.path().join("browser-recording-x.mp4").exists());
    }

    #[test]
    fn the_retention_sweep_removes_only_old_files_in_the_folder() {
        let dir = tempfile::tempdir().expect("dir");
        let old = dir.path().join("old.png");
        let fresh = dir.path().join("fresh.png");
        std::fs::write(&old, b"12345").expect("old");
        std::fs::write(&fresh, b"1").expect("fresh");
        std::fs::create_dir(dir.path().join("sub")).expect("sub");
        std::fs::write(dir.path().join("sub").join("deep.png"), b"x").expect("deep");
        // Ten days from now, the files are 10 days old; a 30 day rule keeps them.
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(10 * 86_400);
        assert_eq!(
            sweep_old(dir.path(), 30, later).expect("sweep"),
            Swept::default()
        );
        let swept = sweep_old(dir.path(), 7, later).expect("sweep");
        assert_eq!(swept, Swept { files: 2, bytes: 6 });
        assert!(!old.exists() && !fresh.exists());
        assert!(dir.path().join("sub").join("deep.png").exists());
        assert_eq!(
            sweep_old(&dir.path().join("missing"), 1, later).expect("none"),
            Swept::default()
        );
    }

    #[test]
    fn a_colour_is_written_as_css_hex() {
        assert_eq!(hex([1, 2, 255]), "#0102ff");
        assert_eq!(overlay::Decorations::new(true, true).primary(), theme().0);
    }
}
