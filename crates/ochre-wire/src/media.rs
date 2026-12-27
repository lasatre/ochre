//! Pictures, video and audio a reply or a tool call names: what a file is by its name, where a
//! Markdown image's address points (T3's `classifyMarkdownImageSource`), which file a tool call
//! looked at, and the marker that ties a kept tool-result picture to its call. The window and
//! the host read the same rules here.

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaKind {
    Image,
    Video,
    Audio,
}

const IMAGES: [&str; 15] = [
    "apng", "avif", "bmp", "gif", "ico", "heic", "heif", "jfif", "jpeg", "jpg", "png", "svg",
    "tif", "tiff", "webp",
];
const VIDEOS: [&str; 9] = [
    "avi", "m2t", "m2ts", "m4v", "mkv", "mov", "mp4", "ogv", "webm",
];
const AUDIO: [&str; 10] = [
    "mp3", "wav", "ogg", "oga", "flac", "aac", "m4a", "opus", "aiff", "weba",
];

/// What the file at `path` is, by its extension.
pub fn kind_of(path: &str) -> Option<MediaKind> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    let ext = ext.as_str();
    if IMAGES.contains(&ext) {
        Some(MediaKind::Image)
    } else if VIDEOS.contains(&ext) {
        Some(MediaKind::Video)
    } else if AUDIO.contains(&ext) {
        Some(MediaKind::Audio)
    } else {
        None
    }
}

/// What a web or `data:` address is: by its media type, else by its path's extension.
pub fn kind_of_url(url: &str) -> Option<MediaKind> {
    if let Some(rest) = strip_scheme(url, "data:") {
        let mime = rest.split([',', ';']).next().unwrap_or("").trim();
        return match mime.split('/').next().unwrap_or("") {
            "image" => Some(MediaKind::Image),
            "video" => Some(MediaKind::Video),
            "audio" => Some(MediaKind::Audio),
            _ => None,
        };
    }
    let path = url.split(['?', '#']).next().unwrap_or(url);
    kind_of(&percent_decode(path))
}

/// Where a Markdown image's address points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// An `http(s):` or `data:` address.
    Direct(String),
    /// An absolute path on the host.
    File(String),
    /// Nothing that is looked at: another scheme, an anchor, a network share.
    Blocked,
}

/// Drawing is not a click, so a network path is only looked at inside the workspace: opening one
/// makes Windows sign in to that server.
pub fn classify(value: &str, root: Option<&str>) -> Source {
    let value = value.trim();
    let source = value
        .strip_prefix('<')
        .and_then(|v| v.strip_suffix('>'))
        .unwrap_or(value)
        .trim();
    if source.is_empty() || source.starts_with(['#', '?']) {
        return Source::Blocked;
    }
    for scheme in ["https:", "http:", "data:"] {
        if strip_scheme(source, scheme).is_some() {
            return Source::Direct(source.to_owned());
        }
    }
    if source.starts_with("//") {
        return Source::Direct(format!("https:{source}"));
    }
    if strip_scheme(source, "file:").is_some() {
        return file_url_path(source).map_or(Source::Blocked, |path| host_file(path, root));
    }
    let path = percent_decode(source.split(['?', '#']).next().unwrap_or(source));
    let path = without_drive_slash(&path).to_owned();
    if is_host_path(&path) {
        return host_file(path, root);
    }
    if path.is_empty() || has_scheme(&path) || path.starts_with("~/") || path.starts_with("~\\") {
        return Source::Blocked;
    }
    root.map_or(Source::Blocked, |root| {
        host_file(join(root, &path), Some(root))
    })
}

/// A path a tool call reported, taken as it is written (no escapes, no query).
pub fn literal_path(path: &str, root: Option<&str>) -> Source {
    let path = path.trim();
    if strip_scheme(path, "file:").is_some() {
        return file_url_path(path).map_or(Source::Blocked, |path| host_file(path, root));
    }
    if is_host_path(path) {
        return host_file(path.to_owned(), root);
    }
    if path.is_empty() || has_scheme(path) {
        return Source::Blocked;
    }
    root.map_or(Source::Blocked, |root| {
        host_file(join(root, path), Some(root))
    })
}

fn host_file(path: String, root: Option<&str>) -> Source {
    if is_network_path(&path) && root.is_none_or(|root| relative_to(root, &path).is_none()) {
        return Source::Blocked;
    }
    Source::File(path)
}

/// The path a `file:` address names on its host; one with a server in it is a network path.
pub fn file_url_path(url: &str) -> Option<String> {
    let rest = strip_scheme(url.trim(), "file:")?;
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let path = percent_decode(rest);
    let path = match path.strip_prefix("//") {
        Some(after) => match after.split_once('/') {
            Some((host, path)) if host.is_empty() || host.eq_ignore_ascii_case("localhost") => {
                format!("/{path}")
            }
            Some(_) => path,
            None => return None,
        },
        None => path,
    };
    let path = without_drive_slash(&path);
    is_host_path(path).then(|| path.to_owned())
}

/// `/C:/x` is how an address writes `C:/x`, and some agents a path.
pub fn without_drive_slash(path: &str) -> &str {
    path.strip_prefix('/')
        .filter(|rest| is_drive_path(rest))
        .unwrap_or(path)
}

fn strip_scheme<'a>(text: &'a str, scheme: &str) -> Option<&'a str> {
    let head = text.get(..scheme.len())?;
    head.eq_ignore_ascii_case(scheme)
        .then(|| &text[scheme.len()..])
}

fn has_scheme(text: &str) -> bool {
    let Some((scheme, _)) = text.split_once(':') else {
        return false;
    };
    scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
}

fn is_drive_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1) == Some(&b':')
        && matches!(bytes.get(2), Some(b'/' | b'\\'))
}

/// Two leading separators name a server's share or a device.
pub fn is_network_path(path: &str) -> bool {
    path.starts_with(['/', '\\']) && path[1..].starts_with(['/', '\\'])
}

/// An absolute path of some host, whatever system this side runs on.
pub fn is_host_path(path: &str) -> bool {
    path.starts_with('/') || path.starts_with("\\\\") || is_drive_path(path)
}

fn join(root: &str, relative: &str) -> String {
    format!(
        "{}/{}",
        root.trim_end_matches(['/', '\\']),
        relative.trim_start_matches(['/', '\\'])
    )
}

/// `path` below `root`, with `/` between its parts; `None` when it is not below it. Compares
/// text only, so nothing is looked at.
pub fn relative_to(root: &str, path: &str) -> Option<String> {
    let windows = is_drive_path(root) || is_network_path(root);
    let parts = |text: &str| -> Option<Vec<String>> {
        let text = if windows {
            text.replace('\\', "/")
        } else {
            text.to_owned()
        };
        let mut out: Vec<String> = Vec::new();
        for part in text.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    out.pop()?;
                }
                part => out.push(part.to_owned()),
            }
        }
        Some(out)
    };
    if is_network_path(root) != is_network_path(path) {
        return None;
    }
    let (root, path) = (parts(root)?, parts(path)?);
    let same = |a: &String, b: &String| {
        if windows {
            a.to_lowercase() == b.to_lowercase()
        } else {
            a == b
        }
    };
    (path.len() > root.len() && root.iter().zip(&path).all(|(a, b)| same(a, b)))
        .then(|| path[root.len()..].join("/"))
}

/// `%41` as the byte it stands for; what is no escape stays.
pub fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let hex = |b: u8| {
        char::from(b)
            .to_digit(16)
            .and_then(|d| u8::try_from(d).ok())
    };
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(high), Some(low)) = (
                bytes.get(i + 1).copied().and_then(hex),
                bytes.get(i + 2).copied().and_then(hex),
            )
        {
            out.push(high * 16 + low);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// The bytes of a `data:` address and the name its media type calls for.
pub fn data_url(url: &str) -> Option<(String, Vec<u8>)> {
    use base64::Engine as _;
    let (meta, data) = strip_scheme(url.trim(), "data:")?.split_once(',')?;
    let mut fields = meta.split(';').map(str::trim);
    let mime = fields.next().unwrap_or("").to_ascii_lowercase();
    let subtype = mime.split_once('/').map_or("", |(_, s)| s);
    let bytes = if fields.any(|f| f.eq_ignore_ascii_case("base64")) {
        let data: String = percent_decode(data)
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(data.trim_end_matches('='))
            .ok()?
    } else {
        percent_decode(data).into_bytes()
    };
    let ext = subtype.split('+').next().unwrap_or("");
    Some((format!("image.{ext}"), bytes))
}

/// The picture a tool call looked at, as the call names it (T3's `viewedImagePath`).
pub fn viewed_image<'a>(tool: &str, input: &'a Value) -> Option<&'a str> {
    let tool = tool.to_ascii_lowercase();
    if !matches!(
        tool.as_str(),
        "read" | "read_file" | "readfile" | "view" | "view_file" | "view_image" | "viewimage"
    ) {
        return None;
    }
    let path = match input {
        Value::String(path) => path.as_str(),
        input => [
            "file_path",
            "path",
            "filePath",
            "absolute_path",
            "AbsolutePath",
        ]
        .iter()
        .find_map(|key| input.get(*key)?.as_str())?,
    }
    .trim();
    let readable = path.len() <= 4096
        && !path.contains(['\n', '\r', '\0'])
        && (!path.contains("://") || strip_scheme(path, "file:").is_some());
    (readable && kind_of(path) == Some(MediaKind::Image)).then_some(path)
}

/// Pictures of one tool result that are kept (T3's `MAX_TOOL_OUTPUT_IMAGES`).
pub const MAX_TOOL_IMAGES: usize = 8;
/// The largest one that is kept.
pub const MAX_TOOL_IMAGE_BYTES: usize = 10 * 1024 * 1024;

const TOOL_IMAGE_PREFIX: &str = "tool-image-";
const MARKER: &str = "![Tool output image](attachment:";

/// The attachment a tool result's picture is kept as: named after its content, so the same
/// picture reported again is the same file.
pub fn tool_image_name(bytes: &[u8]) -> Option<String> {
    use sha2::{Digest, Sha256};
    let ext = crate::attachments::sniff_image(bytes)?;
    let digest = Sha256::digest(bytes);
    let hex: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
    Some(format!("{TOOL_IMAGE_PREFIX}{hex}.{ext}"))
}

/// The line that stands for a kept picture at the end of its call's output.
pub fn tool_image_marker(file: &str) -> String {
    format!("{MARKER}{file})")
}

fn marked(line: &str) -> Option<&str> {
    let file = line.trim_end().strip_prefix(MARKER)?.strip_suffix(')')?;
    let (hex, ext) = file.strip_prefix(TOOL_IMAGE_PREFIX)?.split_once('.')?;
    (hex.len() == 32
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
        && matches!(ext, "png" | "jpg" | "gif" | "webp"))
    .then_some(file)
}

/// A tool call's output without the markers of its kept pictures, and those pictures.
pub fn split_tool_images(output: &str) -> (&str, Vec<&str>) {
    let mut images = Vec::new();
    let mut text = output;
    loop {
        let (before, last) = text
            .trim_end_matches('\n')
            .rsplit_once('\n')
            .unwrap_or(("", text.trim_end_matches('\n')));
        let Some(file) = marked(last) else { break };
        images.push(file);
        text = before;
    }
    images.reverse();
    if images.is_empty() {
        (output, images)
    } else {
        (text.trim_end_matches('\n'), images)
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;
    use serde_json::json;

    fn file(value: &str, root: Option<&str>) -> String {
        match classify(value, root) {
            Source::File(path) => path,
            other => panic!("{value}: {other:?}"),
        }
    }

    #[test]
    fn an_image_address_names_a_host_file_in_every_spelling() {
        let root = Some("D:\\work\\app");
        assert_eq!(file("C:/shots/a b.png", root), "C:/shots/a b.png");
        assert_eq!(file("C:\\shots\\a.png", root), "C:\\shots\\a.png");
        assert_eq!(file("<C:/shots/a%20b.png>", None), "C:/shots/a b.png");
        assert_eq!(file("/C:/shots/a.png", None), "C:/shots/a.png");
        assert_eq!(file("file:///C:/shots/a%20b.png", None), "C:/shots/a b.png");
        assert_eq!(file("file://localhost/C:/a.png", None), "C:/a.png");
        assert_eq!(file("C:/a.png?raw=1#x", None), "C:/a.png");
        assert_eq!(file("docs/a.png", root), "D:\\work\\app/docs/a.png");
        assert_eq!(file("./a.png", root), "D:\\work\\app/./a.png");
        assert_eq!(file("/srv/a.png", None), "/srv/a.png");
        assert_eq!(file("100%.png", Some("/w")), "/w/100%.png");
    }

    #[test]
    fn only_web_and_data_addresses_are_loaded_directly() {
        for direct in [
            "https://e.org/a.png",
            "HTTP://e.org/a",
            "data:image/png;base64,AA==",
        ] {
            assert_eq!(classify(direct, None), Source::Direct(direct.to_owned()));
        }
        assert_eq!(
            classify("//e.org/a.png", None),
            Source::Direct("https://e.org/a.png".to_owned())
        );
        for blocked in [
            "",
            " ",
            "#a",
            "?a",
            "a.png",
            "~/a.png",
            "ftp://e/a.png",
            "javascript:x",
            "\\\\server\\share\\a.png",
            "file://server/share/a.png",
        ] {
            assert_eq!(classify(blocked, None), Source::Blocked, "{blocked}");
        }
        assert_eq!(classify("%5C%5Cserver/share/a.png", None), Source::Blocked);
    }

    #[test]
    fn a_share_is_looked_at_only_inside_the_workspace() {
        let root = Some("\\\\server\\share\\app");
        assert!(matches!(
            classify("\\\\SERVER\\share\\app\\a.png", root),
            Source::File(_)
        ));
        assert!(matches!(classify("docs/a.png", root), Source::File(_)));
        for outside in [
            "\\\\server\\share\\app\\..\\b.png",
            "\\\\other\\share\\app\\a.png",
            "../b.png",
        ] {
            assert_eq!(classify(outside, root), Source::Blocked, "{outside}");
        }
    }

    #[test]
    fn a_path_is_told_from_the_workspace_by_its_text() {
        assert_eq!(
            relative_to("D:\\w", "d:/W/a/b.rs").as_deref(),
            Some("a/b.rs")
        );
        assert_eq!(relative_to("D:\\w", "D:\\w\\..\\x.rs"), None);
        assert_eq!(relative_to("D:\\w", "D:\\work\\x.rs"), None);
        assert_eq!(relative_to("/w", "/W/a"), None);
        assert_eq!(relative_to("/w", "/w"), None);
    }

    #[test]
    fn a_kind_comes_from_the_name_or_the_media_type() {
        assert_eq!(kind_of("a/B.PNG"), Some(MediaKind::Image));
        assert_eq!(kind_of("a.mp4"), Some(MediaKind::Video));
        assert_eq!(kind_of("a.mp3"), Some(MediaKind::Audio));
        assert_eq!(kind_of("a.png/readme"), None);
        assert_eq!(
            kind_of_url("https://e.org/a.webm?x=1.png"),
            Some(MediaKind::Video)
        );
        assert_eq!(
            kind_of_url("data:image/svg+xml,<svg/>"),
            Some(MediaKind::Image)
        );
        assert_eq!(kind_of_url("https://e.org/badge"), None);
    }

    #[test]
    fn data_addresses_decode_here() {
        assert_eq!(
            data_url("data:image/png;base64,iVBO Rw0="),
            Some(("image.png".to_owned(), vec![0x89, b'P', b'N', b'G', b'\r']))
        );
        let (name, bytes) = data_url("data:image/svg+xml;utf8,%3Csvg/%3E").unwrap();
        assert_eq!(
            (name.as_str(), bytes.as_slice()),
            ("image.svg", &b"<svg/>"[..])
        );
        assert_eq!(data_url("data:image/png;base64,**"), None);
    }

    #[test]
    fn a_read_of_a_picture_names_it() {
        let read = json!({ "file_path": "C:/a%20.png" });
        assert_eq!(viewed_image("Read", &read), Some("C:/a%20.png"));
        assert_eq!(
            viewed_image("view_image", &json!({ "path": "/a.jpg" })),
            Some("/a.jpg")
        );
        assert_eq!(viewed_image("Read", &json!("a.png")), Some("a.png"));
        assert_eq!(viewed_image("Read", &json!({ "file_path": "a.rs" })), None);
        assert_eq!(viewed_image("Edit", &read), None);
        assert_eq!(
            viewed_image("Read", &json!({ "path": "https://e.org/a.png" })),
            None
        );
        assert_eq!(
            literal_path("C:/a%20.png", None),
            Source::File("C:/a%20.png".to_owned())
        );
    }

    #[test]
    fn kept_pictures_are_marked_in_the_output_and_taken_out_again() {
        let name =
            tool_image_name(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', 1]).unwrap();
        assert_eq!(tool_image_name(b"<svg/>"), None);
        let marker = tool_image_marker(&name);
        let output = format!("two\nlines\n{marker}\n{marker}");
        assert_eq!(
            split_tool_images(&output),
            ("two\nlines", vec![name.as_str(), name.as_str()])
        );
        assert_eq!(split_tool_images(&marker), ("", vec![name.as_str()]));
        for plain in ["", "text\n", "![Tool output image](attachment:../x.png)"] {
            assert_eq!(split_tool_images(plain), (plain, vec![]), "{plain}");
        }
    }
}
