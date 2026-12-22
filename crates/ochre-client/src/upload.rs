//! Files a window sends the host. On a socket they go over HTTP of their own (the host's
//! `files.rs`), as a browser page's do: a message holds 8 MiB, and one that is too large ends the
//! socket, so a keyed request for it would be asked again on every new one.

use std::sync::Arc;

use base64::Engine as _;
use ochre_wire::method;
use ochre_wire::snapshot::Source;
use ochre_wire::workspace::AttachmentPut;

use crate::{Client, ClientError};

/// Sends a file's name and bytes, and a capture's data; answers the stored file's name.
pub(crate) type Upload =
    Arc<dyn Fn(&str, &[u8], Option<&Source>) -> Result<String, ClientError> + Send + Sync>;

impl Client {
    /// Stores bytes on the host as an attachment, with a capture's data beside it, and returns
    /// the file's name there. Blocks for the transfer: call it off the UI thread.
    pub fn save_attachment(
        &self,
        name: &str,
        bytes: &[u8],
        source: Option<&Source>,
    ) -> Result<String, ClientError> {
        if let Some(upload) = self.inner.upload.get() {
            return upload(name, bytes, source);
        }
        self.call_sync::<method::AttachmentPutMethod>(AttachmentPut {
            name: name.to_owned(),
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
            snap_shot: source.cloned(),
        })
        .map(|saved| saved.file)
    }
}
