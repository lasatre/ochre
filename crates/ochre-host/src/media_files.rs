//! Files outside every workspace that a window shows: the pictures, video and audio of a reply or
//! a tool call, and a text file a link opens. The owner's window may name any file on this
//! machine's own disks; a paired session only one in a folder Ochre knows ([`crate::named`]),
//! also after links are followed.

use crate::methods::Ctx;
use crate::named::{Known, on_this_disk};
use ochre_engine::remote_image;
use ochre_wire::WireError;
use ochre_wire::media::{MediaKind, kind_of};
use ochre_wire::workspace::{ASSET_MAX_BYTES, MISSING};
use std::path::{Path, PathBuf};

async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, WireError> + Send + 'static,
) -> Result<T, WireError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| WireError::new("internal", e.to_string()))?
}

/// The real file at `path`, split into its folder and name, once the session may read it.
pub(crate) async fn outside(ctx: &Ctx, path: String) -> Result<(PathBuf, String), WireError> {
    let known = Known::to(ctx);
    off_thread(move || {
        // Asked first: only looking at a share already signs in to its server.
        known.check(Some(&path))?;
        on_this_disk(Path::new(&path))?;
        #[cfg(test)]
        crate::named::never_a_share(&path);
        let real = std::fs::canonicalize(&path).map_err(|_| WireError::new(MISSING, &path))?;
        let text = real.to_string_lossy();
        let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
        known.check(Some(text))?;
        let real = PathBuf::from(text);
        on_this_disk(&real)?;
        let name = real.file_name().map(|n| n.to_string_lossy().into_owned());
        let folder = real.parent().map(Path::to_path_buf);
        folder
            .zip(name)
            .ok_or_else(|| WireError::new(MISSING, path))
    })
    .await
}

/// [`outside`] for a picture, video or audio file, by its name.
pub(crate) async fn media(ctx: &Ctx, path: String) -> Result<(PathBuf, String), WireError> {
    if kind_of(&path).is_none() {
        return Err(WireError::new(
            "invalid",
            "Not a picture, video or audio file.",
        ));
    }
    let (folder, name) = outside(ctx, path).await?;
    // A link may be named as a picture and lead to anything.
    if kind_of(&name).is_none() {
        return Err(WireError::new(
            "invalid",
            "Not a picture, video or audio file.",
        ));
    }
    Ok((folder, name))
}

/// A web picture. A paired session's word alone does not make the host ask an address: one of
/// the agent's replies in the thread must show it, and it is not of the host's own network.
pub(crate) async fn remote(
    ctx: &Ctx,
    thread: Option<ochre_core::ThreadId>,
    url: String,
) -> Result<(String, Vec<u8>), WireError> {
    let paired = ctx.session_id.is_some();
    let ochre = ctx.ochre.clone();
    off_thread(move || {
        if paired {
            let view = thread.and_then(|id| ochre.read_thread(&id));
            if !view.is_some_and(|view| shown_by_agent(&view.items, &url)) {
                return Err(WireError::new(MISSING, "image"));
            }
        }
        let (ext, bytes) = remote_image::fetch(&url, ASSET_MAX_BYTES, paired)
            .map_err(|e| WireError::new("invalid", e.to_string()))?;
        let name = url.split(['?', '#']).next().unwrap_or("");
        let name = name.rsplit('/').next().unwrap_or("");
        let name = match kind_of(name) {
            Some(MediaKind::Image) => name.to_owned(),
            _ => format!("image.{ext}"),
        };
        Ok((name, bytes))
    })
    .await
}

fn shown_by_agent(items: &[ochre_core::Item], url: &str) -> bool {
    let bare = url.strip_prefix("https:").unwrap_or(url);
    items.iter().any(|item| {
        matches!(&item.kind, ochre_core::ItemKind::AssistantText { text, .. } if text.contains(bare))
    })
}
