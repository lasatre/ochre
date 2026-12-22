//! The facade methods of `html_preview` and `html_render`: a submodule of `ochre`, which owns
//! the engine's state.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use ochre_core::{PermissionMode, ThreadId};

use super::Ochre;
use crate::html_render::capture::{
    CAPTURE_TIMEOUT, Capturer, ConsoleMessage, MAX_CAPTURE_HEIGHT, MEASURE_TIMEOUT,
};
use crate::html_render::page::{self, PageError};
use crate::html_render::proxy::fake_ip_warning;
use crate::html_render::service::{
    HtmlHost, HtmlPreview, HtmlRenderError, HtmlSource, failure, new_attachment_id, page_path,
};
use crate::html_render::snapshot::{self, Snapshot, SnapshotKey};
use crate::html_render::theme::{self, Theme};
use crate::html_render::{
    COLUMN_WIDTH, MAX_TITLE_LENGTH, MEASURE_WIDTHS, Reference, bootstrap, clamp_height,
};

const MIN_PREVIEW_WIDTH: u32 = 240;
const MAX_PREVIEW_WIDTH: u32 = 1_600;
/// The capture view is closed this long after its last use.
const IDLE_CLOSE: Duration = Duration::from_secs(90);

fn browser_failure(reason: &str) -> HtmlRenderError {
    failure(format!(
        "Ochre's capture view could not render the page: {reason}."
    ))
}

impl Ochre {
    /// The window that renders the pages registers itself; none while no window runs.
    pub fn set_html_host(&self, host: Option<Arc<dyn HtmlHost>>) {
        *self
            .inner
            .html
            .host
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = host;
    }

    /// Whether `host` is the window that renders pages now.
    pub fn html_host_is(&self, host: &Arc<dyn HtmlHost>) -> bool {
        self.html_host().is_some_and(|set| Arc::ptr_eq(&set, host))
    }

    /// The window that renders pages now.
    pub fn html_host(&self) -> Option<Arc<dyn HtmlHost>> {
        self.inner
            .html
            .host
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    async fn page_source(&self, source: HtmlSource) -> Result<String, HtmlRenderError> {
        match source {
            HtmlSource::Html(html) => Ok(html),
            HtmlSource::Path(path) => {
                let home = self.config().home.clone();
                tokio::task::spawn_blocking(move || page::read_page_file(&path, &home))
                    .await
                    .map_err(|e| failure(e.to_string()))?
                    .map_err(HtmlRenderError::from)
            }
        }
    }

    /// The page as published: the bootstrap in, local images inlined. The bootstrap goes in
    /// first so its head scan never runs over inlined image data.
    async fn prepare_page(
        &self,
        thread: &ThreadId,
        html: String,
    ) -> Result<page::Inlined, HtmlRenderError> {
        // The server reads the images for the agent, so the thread must read without asking.
        let local_images = self.read(|s| {
            s.threads
                .get(thread)
                .is_some_and(|t| t.permission_mode == PermissionMode::FullAccess)
        });
        tokio::task::spawn_blocking(move || {
            page::reject_viewport_height(&html)?;
            page::inline_local_images(&bootstrap::inject(&html), local_images)
        })
        .await
        .map_err(|e| failure(e.to_string()))?
        .map_err(HtmlRenderError::from)
    }

    /// A page rendered to a PNG at `width` in the dark or light appearance (T3's `preview`).
    pub async fn html_preview(
        &self,
        thread: &ThreadId,
        source: HtmlSource,
        width: Option<u32>,
        appearance: Option<&str>,
    ) -> Result<HtmlPreview, HtmlRenderError> {
        let width = width
            .unwrap_or(COLUMN_WIDTH)
            .clamp(MIN_PREVIEW_WIDTH, MAX_PREVIEW_WIDTH);
        let html = self.page_source(source).await?;
        let prepared = self.prepare_page(thread, html).await?;
        let host = self.html_host().ok_or_else(|| {
            failure("No HTML capture view is available. Ochre's window may be starting, or not running. html_render still publishes a page without a preview.")
        })?;
        let theme = host
            .theme(match appearance {
                Some("dark") => Some(true),
                Some("light") => Some(false),
                _ => None,
            })
            .await;
        let dark = theme.dark;
        let shot = self
            .with_capture(&host, CAPTURE_TIMEOUT, |capturer| {
                let html = Arc::new(prepared.html.clone());
                let fragment = theme.fragment();
                async move {
                    let content = capturer.load(html, width, dark, &fragment).await?;
                    let captured = content.clamp(1, MAX_CAPTURE_HEIGHT);
                    let png = capturer.screenshot(width, captured).await?;
                    Ok((png, content, captured, capturer.console()))
                }
            })
            .await
            .map_err(|reason| browser_failure(&reason))?;
        let (png, content_height, captured_height, mut console_messages) = shot;
        for (host_name, address) in host.take_proxy_notes() {
            console_messages.push(ConsoleMessage {
                level: "warning",
                text: fake_ip_warning(&host_name, &address),
            });
        }
        Ok(HtmlPreview {
            png,
            width,
            content_height,
            captured_height,
            console_messages,
            missing_images: prepared.missing,
        })
    }

    /// Runs `work` on a fresh capture of the shared view, one at a time, within `limit`.
    pub(crate) async fn with_capture<T, F, Fut>(
        &self,
        host: &Arc<dyn HtmlHost>,
        limit: Duration,
        work: F,
    ) -> Result<T, String>
    where
        F: FnOnce(Arc<Capturer>) -> Fut,
        Fut: std::future::Future<Output = Result<T, String>>,
    {
        let run = async {
            let _one_at_a_time = self.inner.html.capture.lock().await;
            let link = host.capture_link().await?;
            let capturer = Arc::new(Capturer::open(link).await?);
            let result = work(capturer.clone()).await;
            if let Some(capturer) = Arc::into_inner(capturer) {
                capturer.close().await;
            }
            result
        };
        let result = tokio::time::timeout(limit, run).await.unwrap_or_else(|_| {
            Err(format!(
                "the page did not finish loading within {} seconds",
                limit.as_secs()
            ))
        });
        self.schedule_capture_close(host);
        result
    }

    /// Closes the capture view once nothing has used it for a while.
    fn schedule_capture_close(&self, host: &Arc<dyn HtmlHost>) {
        let mine = self.inner.html.uses.fetch_add(1, Ordering::SeqCst) + 1;
        let (ochre, host) = (self.clone(), host.clone());
        tokio::spawn(async move {
            tokio::time::sleep(IDLE_CLOSE).await;
            if ochre.inner.html.uses.load(Ordering::SeqCst) == mine {
                host.close_capture().await;
            }
        });
    }

    /// The page's height at each of T3's widths, from the capture view; none when there is no
    /// window, or the view is slow (6 s) or fails.
    async fn measure_page(&self, html: &str) -> Option<Vec<(u32, u32)>> {
        let host = self.html_host()?;
        let fragment = theme::default_theme(true).fragment();
        let html = Arc::new(html.to_owned());
        let measured = self
            .with_capture(&host, MEASURE_TIMEOUT, |capturer| async move {
                let mut heights = Vec::with_capacity(MEASURE_WIDTHS.len());
                for width in MEASURE_WIDTHS {
                    let height = capturer.load(html.clone(), width, true, &fragment).await?;
                    heights.push((width, height));
                }
                Ok(heights)
            })
            .await;
        match measured {
            Ok(mut heights) => {
                heights.sort_by_key(|(width, _)| *width);
                Some(heights)
            }
            Err(reason) => {
                tracing::warn!(%reason, "could not measure an HTML render; publishing it without heights");
                None
            }
        }
    }

    /// Publishes a page next to the thread, with its measured heights (T3's `publish`).
    pub async fn html_render(
        &self,
        thread: &ThreadId,
        source: HtmlSource,
        title: &str,
        height: u32,
    ) -> Result<Reference, HtmlRenderError> {
        let html = self.page_source(source).await?;
        let prepared = self.prepare_page(thread, html).await?;
        if !prepared.missing.is_empty() {
            return Err(PageError::ImagesNotFound(prepared.missing).into());
        }
        let attachment_id = new_attachment_id(thread)
            .ok_or_else(|| failure("The HTML render could not be saved."))?;
        let dir = self.attachments_dir();
        let file = page_path(&dir, &attachment_id)
            .ok_or_else(|| failure("The HTML render could not be saved."))?;
        let write = {
            let (dir, file, html) = (dir.clone(), file.clone(), prepared.html.clone());
            tokio::task::spawn_blocking(move || {
                std::fs::create_dir_all(&dir)?;
                std::fs::write(&file, html)
            })
            .await
        };
        if !matches!(write, Ok(Ok(()))) {
            return Err(failure("The HTML render could not be saved."));
        }
        let heights = self.measure_page(&prepared.html).await;
        let title: String = title.trim().chars().take(MAX_TITLE_LENGTH).collect();
        Ok(Reference {
            attachment_id,
            title: if title.is_empty() {
                "HTML".into()
            } else {
                title
            },
            height: clamp_height(f64::from(height)),
            heights,
        })
    }

    /// The published page's file, for the window.
    pub fn html_render_file(&self, attachment_id: &str) -> Option<std::path::PathBuf> {
        page_path(&self.attachments_dir(), attachment_id)
    }

    /// The timeline's picture of a published page: the page at `width` in `theme`, saved next
    /// to it, or the one saved before with the same key. `scale` is the display's.
    pub async fn html_snapshot(
        &self,
        attachment_id: &str,
        width: f32,
        scale: f32,
        theme: &Theme,
    ) -> Result<Snapshot, String> {
        let dir = self.attachments_dir();
        let file = page_path(&dir, attachment_id).ok_or("the page has no valid name")?;
        let key = SnapshotKey::new(attachment_id, width, scale, theme);
        let found = {
            let (dir, key) = (dir.clone(), key.clone());
            tokio::task::spawn_blocking(move || snapshot::find(&dir, &key))
                .await
                .map_err(|e| e.to_string())?
        };
        if let Some(found) = found {
            return Ok(found);
        }
        let html = tokio::task::spawn_blocking(move || std::fs::read_to_string(file))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|_| "the page's file is missing".to_owned())?;
        let host = self.html_host().ok_or("Ochre's window is closed.")?;
        let fragment = theme.fragment();
        let css_width = key.width;
        let css_scale = scale;
        let dark = theme.dark;
        let (png, content) = self
            .with_capture(&host, CAPTURE_TIMEOUT, |capturer| async move {
                let content = capturer
                    .load(Arc::new(html), css_width, dark, &fragment)
                    .await?;
                let captured = content.clamp(1, snapshot::MAX_SIDE);
                let scale = snapshot::effective_scale(css_scale, captured);
                let png = capturer
                    .screenshot_scaled(css_width, captured, scale)
                    .await?;
                Ok((png, content))
            })
            .await?;
        let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, png)
            .map_err(|_| "the picture could not be read".to_owned())?;
        let path = dir.join(key.file_name(content));
        {
            let (dir, path, key) = (dir.clone(), path.clone(), key.clone());
            tokio::task::spawn_blocking(move || {
                std::fs::create_dir_all(&dir)?;
                std::fs::write(&path, bytes)?;
                snapshot::prune(&dir, &key);
                Ok::<(), std::io::Error>(())
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("the picture could not be saved: {e}"))?;
        }
        Ok(Snapshot {
            path,
            content_height: content,
        })
    }
}
