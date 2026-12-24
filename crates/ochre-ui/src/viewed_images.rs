//! The pictures of a group of tool calls (T3's "viewed-images" row): the files an agent read as
//! pictures, once each, under the group whether it is open or not, and in an opened call its own
//! picture with those the tool answered with.

use ochre_core::{Item, ItemKind};
use ochre_wire::media;
use rune::El;
use rune_kit::Kit;

use crate::app::AppState;
use crate::chat_media::{self, Look, Media};

/// The picture file a call reads, as the call names it.
pub(crate) fn path(item: &Item) -> Option<&str> {
    match &item.kind {
        ItemKind::ToolCall { name, input, .. } => media::viewed_image(name, input),
        _ => None,
    }
}

/// What the strip shows: each file once, in the order they were read, without the calls that
/// failed or have not answered yet.
fn paths(items: &[Item]) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for item in items {
        let ItemKind::ToolCall {
            output: Some(_),
            is_error: false,
            ..
        } = &item.kind
        else {
            continue;
        };
        if let Some(path) = path(item)
            && !out.contains(&path)
        {
            out.push(path);
        }
    }
    out
}

/// The row of pictures under a group.
pub(crate) fn row(items: &[Item], state: &AppState, kit: &Kit) -> Option<El> {
    let paths = paths(items);
    if paths.is_empty() {
        return None;
    }
    let look = Look::new(state, kit);
    let media: Vec<Media> = paths.iter().filter_map(|path| look.viewed(path)).collect();
    (!media.is_empty())
        .then(|| chat_media::strip(&look, &media).key(format!("viewed-{}", items[0].id)))
}

/// The pictures of one opened call: the file it read, else what the tool answered with.
pub(crate) fn opened(item: &Item, state: &AppState, kit: &Kit) -> Option<El> {
    let ItemKind::ToolCall {
        output: Some(output),
        is_error,
        ..
    } = &item.kind
    else {
        return None;
    };
    let look = Look::new(state, kit);
    let read = path(item)
        .filter(|_| !is_error)
        .and_then(|path| look.viewed(path));
    let media: Vec<Media> = match read {
        Some(read) => vec![read],
        None => media::split_tool_images(output)
            .1
            .into_iter()
            .map(|file| look.kept(file))
            .collect(),
    };
    (!media.is_empty()).then(|| {
        let pages = chat_media::gallery(media.iter());
        chat_media::opened(&look, &media, &pages).key(format!("opened-images-{}", item.id))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn call(name: &str, input: Value, output: Option<&str>, is_error: bool) -> Item {
        crate::work_log::tests::tool(name, input, output, is_error)
    }

    #[test]
    fn a_group_shows_each_picture_it_read_once_and_in_order() {
        let items = [
            call("Read", json!({"file_path": "b.png"}), Some(""), false),
            call("Read", json!({"file_path": "notes.md"}), Some("x"), false),
            call("view_image", json!({"path": "a.jpg"}), Some(""), false),
            call("Read", json!({"file_path": "b.png"}), Some(""), false),
            call("Read", json!({"file_path": "gone.png"}), Some("no"), true),
            call("Read", json!({"file_path": "next.png"}), None, false),
            call("Bash", json!({"command": "ls c.png"}), Some("c.png"), false),
        ];
        assert_eq!(paths(&items), ["b.png", "a.jpg"]);
    }
}
