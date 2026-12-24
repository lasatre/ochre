//! The pictures a tool call answers with (an MCP server's screenshot, a browser tool's page). A
//! provider hangs them on the call's output as it reports it; before the call is recorded they
//! become attachment files and the output keeps one marker line for each
//! ([`ochre_wire::media::tool_image_marker`]), so no picture is ever stored in the thread itself.

use base64::Engine as _;
use ochre_core::ItemKind;
use ochre_wire::media::{
    MAX_TOOL_IMAGE_BYTES, MAX_TOOL_IMAGES, tool_image_marker, tool_image_name, viewed_image,
};
use serde_json::Value;
use std::path::Path;

/// Begins each picture hung on an output; no tool prints it by accident.
const HUNG: &str = "\u{1}ochre-image:";

/// The base64 of the picture one block of a result carries, in the shapes the providers use.
fn data_of(block: &Value) -> Option<&str> {
    let raster = |mime: &Value| {
        matches!(
            mime.as_str(),
            Some("image/png" | "image/jpeg" | "image/gif" | "image/webp")
        )
    };
    let data = match block["type"].as_str()? {
        "image" if raster(&block["mimeType"]) => block["data"].as_str(),
        "image"
            if block["source"]["type"] == "base64" && raster(&block["source"]["media_type"]) =>
        {
            block["source"]["data"].as_str()
        }
        "inputImage" => {
            let (head, data) = block["imageUrl"].as_str()?.split_once(',')?;
            let mime = head.strip_prefix("data:")?.strip_suffix(";base64")?;
            raster(&Value::from(mime)).then_some(data)
        }
        // An ACP tool call wraps its blocks.
        "content" => return data_of(&block["content"]),
        _ => None,
    }?;
    (data.len() <= MAX_TOOL_IMAGE_BYTES.div_ceil(3) * 4).then_some(data)
}

/// The pictures among a result's content blocks, to append to the call's output text.
pub(crate) fn hung_on(content: &Value) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(data_of)
        .take(MAX_TOOL_IMAGES)
        .flat_map(|data| [HUNG, data])
        .collect()
}

/// Keeps the pictures hung on a tool call's output in `folder` and marks them. A call that looked
/// at a picture file keeps none: the file itself is shown.
pub(crate) fn keep(kind: &mut ItemKind, folder: &Path) {
    let ItemKind::ToolCall {
        name,
        input,
        output: Some(output),
        ..
    } = kind
    else {
        return;
    };
    let Some(at) = output.find(HUNG) else {
        return;
    };
    let hung = output.split_off(at);
    if viewed_image(name, input).is_some() {
        return;
    }
    for data in hung
        .split(HUNG)
        .filter(|d| !d.is_empty())
        .take(MAX_TOOL_IMAGES)
    {
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
            continue;
        };
        let Some(file) = tool_image_name(&bytes).filter(|_| bytes.len() <= MAX_TOOL_IMAGE_BYTES)
        else {
            continue;
        };
        let path = folder.join(&file);
        if !path.is_file()
            && let Err(e) =
                std::fs::create_dir_all(folder).and_then(|()| std::fs::write(&path, &bytes))
        {
            tracing::warn!(error = %e, "could not keep a tool's picture");
            continue;
        }
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str(&tool_image_marker(&file));
    }
}

/// [`keep`] off the async threads; an output without pictures costs a look only.
pub(crate) async fn kept(mut kind: ItemKind, folder: &Path) -> ItemKind {
    let hung = matches!(&kind, ItemKind::ToolCall { output: Some(o), .. } if o.contains(HUNG));
    if !hung {
        return kind;
    }
    let folder = folder.to_path_buf();
    let work = move || {
        keep(&mut kind, &folder);
        kind
    };
    match tokio::task::spawn_blocking(work).await {
        Ok(kind) => kind,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use ochre_wire::media::split_tool_images;
    use serde_json::json;

    const PNG: &str = "iVBORw0KGgoB";

    fn call(name: &str, input: Value, output: String) -> ItemKind {
        ItemKind::ToolCall {
            call_id: "c".into(),
            name: name.into(),
            input,
            output: Some(output),
            is_error: false,
        }
    }

    fn output(kind: &ItemKind) -> &str {
        let ItemKind::ToolCall {
            output: Some(o), ..
        } = kind
        else {
            panic!("{kind:?}")
        };
        o
    }

    #[test]
    fn every_shape_of_picture_is_kept_once_and_marked() {
        let dir = ochre_testdir::tempdir().unwrap();
        let content = json!([
            {"type": "text", "text": "ok"},
            {"type": "image", "mimeType": "image/png", "data": PNG},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": PNG}},
            {"type": "inputImage", "imageUrl": format!("data:image/png;base64,{PNG}")},
            {"type": "content", "content": {"type": "image", "mimeType": "image/png", "data": PNG}},
            {"type": "image", "mimeType": "image/svg+xml", "data": PNG},
            {"type": "image", "mimeType": "image/png", "data": "bm90IGE="},
        ]);
        let mut kind = call("shot", json!({}), format!("ok{}", hung_on(&content)));
        keep(&mut kind, dir.path());
        let (text, images) = split_tool_images(output(&kind));
        assert_eq!((text, images.len()), ("ok", 4));
        assert_eq!(std::fs::read(dir.path().join(images[0])).unwrap().len(), 9);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_read_picture_file_is_not_copied_and_limits_hold() {
        let dir = ochre_testdir::tempdir().unwrap();
        let one = json!({"type": "image", "mimeType": "image/png", "data": PNG});
        let hung = hung_on(&json!([one]));
        let mut read = call("Read", json!({"file_path": "C:/a.png"}), hung);
        keep(&mut read, dir.path());
        assert_eq!(output(&read), "");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        let many = json!(vec![one; MAX_TOOL_IMAGES + 3]);
        assert_eq!(hung_on(&many).matches(HUNG).count(), MAX_TOOL_IMAGES);
        let big = "A".repeat(MAX_TOOL_IMAGE_BYTES / 3 * 4 + 8);
        let big = json!([{"type": "image", "mimeType": "image/png", "data": big}]);
        assert_eq!(hung_on(&big), "");
        assert_eq!(hung_on(&json!("text")), "");
    }
}
