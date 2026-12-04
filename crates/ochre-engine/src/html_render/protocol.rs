//! What the host reads from a page (T3's `readHtmlRender*`): the page's script posts JSON-RPC
//! shaped messages, here through the web view's IPC channel. A page is untrusted, so every reader
//! checks its input and the host acts on nothing else.

use serde_json::Value;

use super::MAX_TITLE_LENGTH;
use super::bootstrap::{KEY_DOWN_METHOD, OPEN_IMAGE_METHOD, OPEN_LINK_METHOD, SIZE_CHANGED_METHOD};

/// The most a page may post in one message.
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct LinkRequest {
    pub id: Value,
    pub url: String,
    pub meta_key: bool,
    pub ctrl_key: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub src: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImageRequest {
    pub images: Vec<Image>,
    pub index: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeyDown {
    pub key: String,
    pub code: String,
    pub meta_key: bool,
    pub ctrl_key: bool,
    pub shift_key: bool,
    pub alt_key: bool,
    pub repeat: bool,
}

/// One message from a page.
#[derive(Clone, Debug, PartialEq)]
pub enum PageMessage {
    Height(f64),
    Link(LinkRequest),
    OpenImage(ImageRequest),
    Key(KeyDown),
}

fn call<'a>(
    data: &'a Value,
    method: &str,
) -> Option<(Option<&'a Value>, &'a serde_json::Map<String, Value>)> {
    let object = data.as_object()?;
    if object.get("jsonrpc")?.as_str()? != "2.0" || object.get("method")?.as_str()? != method {
        return None;
    }
    Some((object.get("id"), object.get("params")?.as_object()?))
}

/// The page's content height from a size-changed notification.
pub fn read_content_height(data: &Value) -> Option<f64> {
    let (_, params) = call(data, SIZE_CHANGED_METHOD)?;
    params
        .get("height")?
        .as_f64()
        .filter(|h| h.is_finite() && *h > 0.0)
}

/// An open-link request; only `http(s)` addresses are honored.
pub fn read_link_request(data: &Value) -> Option<LinkRequest> {
    let (id, params) = call(data, OPEN_LINK_METHOD)?;
    let id = id.filter(|id| id.is_string() || id.is_number())?.clone();
    let url = params.get("url")?.as_str()?;
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    Some(LinkRequest {
        id,
        url: url.to_owned(),
        meta_key: params.get("metaKey") == Some(&Value::Bool(true)),
        ctrl_key: params.get("ctrlKey") == Some(&Value::Bool(true)),
    })
}

fn read_image(src: Option<&Value>, name: Option<&Value>) -> Option<Image> {
    let src = src?.as_str()?;
    let lower = src.to_ascii_lowercase();
    if !(lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("data:image/"))
    {
        return None;
    }
    // The page sends any alt text; characters stay whole at the limit.
    let label: String = name
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .chars()
        .scan(0usize, |units, c| {
            *units += c.len_utf16();
            (*units <= MAX_TITLE_LENGTH).then_some(c)
        })
        .collect();
    Some(Image {
        src: src.to_owned(),
        name: if label.is_empty() {
            "Image".into()
        } else {
            label
        },
    })
}

/// An open-image notification: the clicked image and the page's others around it.
pub fn read_image_request(data: &Value) -> Option<ImageRequest> {
    let (_, params) = call(data, OPEN_IMAGE_METHOD)?;
    let clicked = read_image(params.get("src"), params.get("name"))?;
    let mut gallery: Vec<Image> = Vec::new();
    let mut at: Option<usize> = None;
    let index = params.get("index").and_then(Value::as_i64);
    if let Some(images) = params.get("images").and_then(Value::as_array) {
        for (position, entry) in images.iter().enumerate() {
            let Some(entry) = entry.as_object() else {
                continue;
            };
            let Some(image) = read_image(entry.get("src"), entry.get("name")) else {
                continue;
            };
            if index == i64::try_from(position).ok() {
                at = Some(gallery.len());
            }
            gallery.push(image);
        }
    }
    match at {
        Some(at) if gallery[at].src == clicked.src => Some(ImageRequest {
            images: gallery,
            index: at,
        }),
        _ => Some(ImageRequest {
            images: vec![clicked],
            index: 0,
        }),
    }
}

/// A shortcut key the page forwarded.
pub fn read_key_down(data: &Value) -> Option<KeyDown> {
    let (_, params) = call(data, KEY_DOWN_METHOD)?;
    let flag = |name: &str| params.get(name) == Some(&Value::Bool(true));
    Some(KeyDown {
        key: params.get("key")?.as_str()?.to_owned(),
        code: params.get("code")?.as_str()?.to_owned(),
        meta_key: flag("metaKey"),
        ctrl_key: flag("ctrlKey"),
        shift_key: flag("shiftKey"),
        alt_key: flag("altKey"),
        repeat: flag("repeat"),
    })
}

/// What an IPC string from a page means: one of the four messages above, or nothing. Pages can
/// post anything, so anything else is dropped.
pub fn read_ipc(text: &str) -> Option<PageMessage> {
    // Inlined images ride in the open-image message, so it may be big.
    if text.len() > MAX_MESSAGE_BYTES {
        return None;
    }
    let data: Value = serde_json::from_str(text).ok()?;
    read_content_height(&data)
        .map(PageMessage::Height)
        .or_else(|| read_link_request(&data).map(PageMessage::Link))
        .or_else(|| read_image_request(&data).map(PageMessage::OpenImage))
        .or_else(|| read_key_down(&data).map(PageMessage::Key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn link(url: Value, extra: Value) -> Value {
        let mut params = json!({ "url": url });
        for (k, v) in extra.as_object().cloned().unwrap_or_default() {
            params[k] = v;
        }
        json!({"jsonrpc": "2.0", "id": 1, "method": "ui/open-link", "params": params})
    }

    #[test]
    fn only_http_links_open() {
        let found = read_link_request(&link(json!("https://example.com/a"), json!({})));
        assert_eq!(
            found,
            Some(LinkRequest {
                id: json!(1),
                url: "https://example.com/a".into(),
                meta_key: false,
                ctrl_key: false,
            })
        );
        let modified = link(
            json!("https://example.com/a"),
            json!({"metaKey": true, "ctrlKey": "yes"}),
        );
        let modified = read_link_request(&modified).expect("link");
        assert!(modified.meta_key && !modified.ctrl_key);
        assert!(read_link_request(&link(json!("javascript:alert(1)"), json!({}))).is_none());
        assert!(read_link_request(&link(json!("file:///etc/passwd"), json!({}))).is_none());
        // A request needs an id, and only the JSON-RPC shape counts.
        let no_id = json!({"jsonrpc": "2.0", "method": "ui/open-link", "params": {"url": "https://example.com"}});
        assert!(read_link_request(&no_id).is_none());
        let old = json!({"type": "html-render-link", "url": "https://example.com"});
        assert!(read_link_request(&old).is_none());
    }

    fn image(params: Value) -> Value {
        json!({"jsonrpc": "2.0", "method": "ochre/notifications/open-image", "params": params})
    }

    #[test]
    fn images_are_http_or_inline_only() {
        let one = read_image_request(&image(
            json!({"src": "data:image/png;base64,AA", "name": " Chart "}),
        ));
        assert_eq!(
            one,
            Some(ImageRequest {
                images: vec![Image {
                    src: "data:image/png;base64,AA".into(),
                    name: "Chart".into()
                }],
                index: 0
            })
        );
        let unnamed =
            read_image_request(&image(json!({"src": "https://example.com/a.png"}))).expect("image");
        assert_eq!(unnamed.images[0].name, "Image");
        let long = read_image_request(&image(
            json!({"src": "https://example.com/a.png", "name": format!("{}😀", "a".repeat(199))}),
        ))
        .expect("image");
        assert_eq!(long.images[0].name, "a".repeat(199));
        for bad in ["javascript:alert(1)", "data:text/html,<p>", "blob:null/1"] {
            assert!(
                read_image_request(&image(json!({"src": bad}))).is_none(),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_pages_other_images_surround_the_clicked_one() {
        let b = json!({"src": "https://example.com/b.png", "name": "B"});
        let params = |index: i64| {
            json!({
                "src": "https://example.com/b.png", "name": "B",
                "images": [{"src": "https://example.com/a.png", "name": "A"}, {"src": "blob:null/1"}, b.clone(), null],
                "index": index,
            })
        };
        let found = read_image_request(&image(params(2))).expect("images");
        assert_eq!(found.index, 1);
        assert_eq!(found.images.len(), 2);
        assert_eq!(found.images[1].src, "https://example.com/b.png");
        // An index that does not point at the clicked image falls back to that image alone.
        for index in [0, -1] {
            let alone = read_image_request(&image(params(index))).expect("images");
            assert_eq!((alone.images.len(), alone.index), (1, 0));
        }
    }

    #[test]
    fn ipc_text_is_read_as_one_of_the_messages_or_dropped() {
        let size = json!({"jsonrpc": "2.0", "method": "ui/notifications/size-changed", "params": {"height": 412}});
        assert_eq!(
            read_ipc(&size.to_string()),
            Some(PageMessage::Height(412.0))
        );
        let key = json!({"jsonrpc": "2.0", "method": "ochre/notifications/keydown", "params": {"key": "k", "code": "KeyK", "ctrlKey": true}});
        assert!(
            matches!(read_ipc(&key.to_string()), Some(PageMessage::Key(k)) if k.ctrl_key && !k.shift_key)
        );
        assert_eq!(read_ipc("nav"), None);
        assert_eq!(
            read_ipc("{\"jsonrpc\":\"2.0\",\"method\":\"fs/read\",\"params\":{}}"),
            None
        );
        let zero = json!({"jsonrpc": "2.0", "method": "ui/notifications/size-changed", "params": {"height": 0}});
        assert_eq!(read_ipc(&zero.to_string()), None);
    }
}
