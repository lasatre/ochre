//! What only a browser page has: files as `File` objects the browser holds, uploads with requests
//! of their own (`ochre-host/src/files.rs`), drops anywhere on the page, and the browser's image
//! decoder. Built for wasm32 only.

use std::sync::mpsc::Sender;

use ochre_i18n::t;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

use crate::app::{AppState, Incoming};
use crate::attachments::{MAX_FILE_BYTES, Pending};

/// A file the person picked, pasted or dropped. Its bytes stay with the browser.
pub(crate) struct PageFile {
    name: String,
    file: web_sys::Blob,
}

impl PageFile {
    fn of(name: &str, file: Option<JsValue>) -> Option<Self> {
        Some(Self {
            name: name.to_owned(),
            file: file?.dyn_into().ok()?,
        })
    }

    pub(crate) fn picked(handle: &rune::FileHandle) -> Option<Self> {
        Self::of(handle.name(), handle.js_file())
    }

    pub(crate) fn pasted(file: &rune::WebFile) -> Option<Self> {
        Self::of(file.name(), file.js_file())
    }

    fn bytes(name: String, bytes: &[u8]) -> Option<Self> {
        let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
        let file = web_sys::Blob::new_with_u8_array_sequence(&parts).ok()?;
        Some(Self { name, file })
    }

    /// Sends the file to the host as an attachment. The browser streams it, so even a large one
    /// never passes through the app's memory or its socket.
    async fn upload(&self) -> Result<Pending, String> {
        let size = self.file.size() as u64;
        let name = self.name.as_str();
        if size == 0 {
            return Err(t!("''{name}'' is empty or could not be read.", name = name));
        }
        if size > MAX_FILE_BYTES {
            return Err(t!("''{name}'' is too large to attach.", name = name));
        }
        let failed = || t!("Not connected: ''{name}'' was not attached.", name = name);
        let window = web_sys::window().ok_or_else(failed)?;
        let request = web_sys::RequestInit::new();
        request.set_method("POST");
        request.set_credentials(web_sys::RequestCredentials::SameOrigin);
        request.set_body(&self.file);
        let url = format!(
            "/api/attachments?name={}",
            String::from(js_sys::encode_uri_component(name))
        );
        let response: web_sys::Response =
            JsFuture::from(window.fetch_with_str_and_init(&url, &request))
                .await
                .and_then(JsCast::dyn_into)
                .map_err(|_| failed())?;
        let text = match response.text() {
            Ok(text) => JsFuture::from(text).await.map_err(|_| failed())?,
            Err(_) => return Err(failed()),
        };
        let text = text.as_string().unwrap_or_default();
        if !response.ok() {
            return Err(match serde_json::from_str::<ochre_wire::WireError>(&text) {
                Ok(error) => error.message,
                Err(_) => failed(),
            });
        }
        let saved: ochre_wire::workspace::AttachmentSaved =
            serde_json::from_str(&text).map_err(|_| failed())?;
        Ok(Pending {
            file: saved.file,
            name: self.name.clone(),
            size,
        })
    }
}

impl AppState {
    /// Uploads files for the subject composer or the question it answers. One that cannot be
    /// attached says so and the rest still are.
    pub(crate) fn attach_page_files(&mut self, files: Vec<PageFile>) {
        let (target, pane) = (self.question_target(), self.subject_pane());
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        self.spawn(async move {
            for file in files {
                let done = file.upload().await.map(|pending| vec![pending]);
                let message = Incoming::Attached(pane.clone(), target.clone(), done);
                if sender.send(message).is_err() {
                    return;
                }
                wake();
            }
        });
    }

    /// Saves in-memory bytes (a pasted image, a large paste) as an attachment.
    pub(crate) fn attach_bytes(&mut self, name: String, bytes: Vec<u8>) {
        if let Some(file) = PageFile::bytes(name, &bytes) {
            self.attach_page_files(vec![file]);
        }
    }

    /// Whether files dropped on the page have a composer to go to.
    pub(crate) fn takes_page_drop(&self) -> bool {
        (self.selected.is_some() || self.draft_project.is_some()) && !self.settings_open
    }
}

/// Stores bytes on the host as an attachment and returns the file's name there.
pub(crate) async fn save_attachment(name: &str, bytes: &[u8]) -> Result<String, String> {
    match PageFile::bytes(name.to_owned(), bytes) {
        Some(file) => file.upload().await.map(|pending| pending.file),
        None => Err(t!("''{name}'' is empty or could not be read.", name = name)),
    }
}

fn dragged(event: &web_sys::DragEvent) -> Option<web_sys::DataTransfer> {
    let data = event.data_transfer()?;
    data.types()
        .iter()
        .any(|kind| kind.as_string().as_deref() == Some("Files"))
        .then_some(data)
}

/// Files dropped anywhere on the page go to the open composer, as T3's chat takes them. Rune
/// hands a page only what is dropped while a text field has the keyboard, so these listeners
/// come before its own.
pub(crate) fn listen_for_drops(sender: Sender<Incoming>, wake: rune::Waker) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let tell = move |message: Incoming| {
        if sender.send(message).is_ok() {
            wake();
        }
    };
    let shown = std::cell::Cell::new(false);
    let on_drag =
        Closure::<dyn FnMut(web_sys::DragEvent)>::new(move |event: web_sys::DragEvent| {
            let Some(data) = dragged(&event) else {
                return;
            };
            event.stop_immediate_propagation();
            let over = match event.type_().as_str() {
                "dragover" => {
                    event.prevent_default();
                    data.set_drop_effect("copy");
                    true
                }
                "drop" => {
                    event.prevent_default();
                    let list = data.files();
                    let files: Vec<PageFile> = list
                        .iter()
                        .flat_map(|list| (0..list.length()).filter_map(|i| list.item(i)))
                        .map(|file| PageFile {
                            name: file.name(),
                            file: file.into(),
                        })
                        .collect();
                    if !files.is_empty() {
                        tell(Incoming::PageDropped(files));
                    }
                    false
                }
                // Leaving an element inside the page names the one entered; leaving the page does not.
                _ => event.related_target().is_some() && shown.get(),
            };
            if shown.replace(over) != over {
                tell(Incoming::PageDrag(over));
            }
        });
    let listener: &js_sys::Function = on_drag.as_ref().unchecked_ref();
    for kind in ["dragover", "dragleave", "drop"] {
        let _ = window.add_event_listener_with_callback_and_bool(kind, listener, true);
    }
    // The page lives as long as the app does.
    on_drag.forget();
}

/// Decodes a picture with the browser's own codecs, off the app's thread, at most `edge` pixels
/// on its longer side: width, height and RGBA. `None` when the browser cannot read it.
pub(crate) async fn decode_image(bytes: &[u8], edge: u32) -> Option<(u32, u32, Vec<u8>)> {
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let blob = web_sys::Blob::new_with_u8_array_sequence(&parts).ok()?;
    let bitmap: web_sys::ImageBitmap = JsFuture::from(
        web_sys::window()?
            .create_image_bitmap_with_blob(&blob)
            .ok()?,
    )
    .await
    .ok()?
    .dyn_into()
    .ok()?;
    let (w, h) = (bitmap.width(), bitmap.height());
    let scale = (f64::from(edge) / f64::from(w.max(h).max(1))).min(1.0);
    let fit = |side: u32| ((f64::from(side) * scale).round() as u32).max(1);
    let (w, h) = (fit(w), fit(h));
    let canvas = web_sys::OffscreenCanvas::new(w, h).ok()?;
    let context: web_sys::OffscreenCanvasRenderingContext2d =
        canvas.get_context("2d").ok()??.dyn_into().ok()?;
    context.set_image_smoothing_enabled(true);
    let drawn = context.draw_image_with_image_bitmap_and_dw_and_dh(
        &bitmap,
        0.0,
        0.0,
        f64::from(w),
        f64::from(h),
    );
    bitmap.close();
    drawn.ok()?;
    let data = context
        .get_image_data(0.0, 0.0, f64::from(w), f64::from(h))
        .ok()?;
    Some((w, h, data.data().0))
}
