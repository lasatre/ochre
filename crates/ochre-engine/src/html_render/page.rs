//! Preparing a page for publishing (T3's `HtmlRender.ts`): the file rules, the caps, the check
//! for viewport height units, and inlining local images as data URIs by what their bytes are.

use std::collections::HashMap;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};

use base64::Engine as _;

pub const MIB: u64 = 1024 * 1024;
pub const MAX_IMAGE_BYTES: u64 = 10 * MIB;
pub const MAX_PAGE_BYTES: u64 = 25 * MIB;
/// The most characters inline HTML may have (the tool's schema).
pub const MAX_INLINE_CHARS: usize = 512_000;

/// Rounded up, so a size just over a limit never reads as the limit itself.
fn mib(bytes: u64) -> String {
    let tenths = (bytes * 10).div_ceil(MIB);
    format!("{}.{} MiB", tenths / 10, tenths % 10)
}

/// Why a page cannot be published; the messages are T3's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageError {
    File(String),
    FileTooLarge { path: String, size: u64 },
    ImagesNotFound(Vec<String>),
    LocalImagesDenied(Vec<String>),
    ImageTooLarge { path: String, size: u64 },
    PageTooLarge(u64),
    ViewportHeight(String),
}

impl fmt::Display for PageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(path) => write!(
                f,
                "{path} is not a readable HTML document. Pass an absolute path to a regular .html file that starts with <!doctype html> or <html>, or pass html instead."
            ),
            Self::FileTooLarge { path, size } => write!(
                f,
                "{path} is {}; a page must be at most {}.",
                mib(*size),
                mib(MAX_PAGE_BYTES)
            ),
            Self::ImagesNotFound(paths) => write!(
                f,
                "These local images could not be read: {}. Use absolute paths to existing image files, or remove them.",
                paths.join(", ")
            ),
            Self::LocalImagesDenied(paths) => write!(
                f,
                "Embed these images as data: URIs instead of local paths: {}. Only full-access threads may pass a local image path.",
                paths.join(", ")
            ),
            Self::ImageTooLarge { path, size } => write!(
                f,
                "{path} is {}; each local image must be at most {}.",
                mib(*size),
                mib(MAX_IMAGE_BYTES)
            ),
            Self::PageTooLarge(size) => write!(
                f,
                "With its images inlined the page is {}; the limit is {}. Use smaller images.",
                mib(*size),
                mib(MAX_PAGE_BYTES)
            ),
            Self::ViewportHeight(found) => write!(
                f,
                "The page uses a viewport height unit ({found}). The frame grows to fit the page, so a size that follows the viewport makes it grow again and again. Let content set the height, or use fixed pixel heights."
            ),
        }
    }
}

impl std::error::Error for PageError {}

// ---- viewport height units -------------------------------------------------------------------

fn at_ci(bytes: &[u8], at: usize, text: &str) -> bool {
    bytes
        .get(at..at + text.len())
        .is_some_and(|slice| slice.eq_ignore_ascii_case(text.as_bytes()))
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c | 0x0b)
}

/// The viewport height unit that starts at `at`: a signed number then `vh`, `vb` or `vmax`
/// (with an optional `s`, `l` or `d` prefix), not part of a longer name. T3's
/// `VIEWPORT_HEIGHT_UNIT`; vmin stays, as the frame width caps it.
fn viewport_unit_at(bytes: &[u8], at: usize) -> Option<usize> {
    if at > 0 {
        let before = bytes[at - 1];
        if before.is_ascii_alphanumeric()
            || matches!(before, b'_' | b'.' | b'+' | b'/' | b'\\' | b'-')
        {
            return None;
        }
    }
    let digits = |from: usize| {
        let mut end = from;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        end
    };
    let mut i = at;
    if matches!(bytes.get(i), Some(b'+' | b'-')) {
        i += 1;
    }
    let whole = digits(i);
    if whole > i {
        i = whole;
        if bytes.get(i) == Some(&b'.') {
            let fraction = digits(i + 1);
            if fraction > i + 1 {
                i = fraction;
            }
        }
    } else if bytes.get(i) == Some(&b'.') {
        let fraction = digits(i + 1);
        if fraction == i + 1 {
            return None;
        }
        i = fraction;
    } else {
        return None;
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(bytes.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        let exponent = digits(j);
        if exponent > j {
            i = exponent;
        }
    }
    if matches!(bytes.get(i), Some(b's' | b'S' | b'l' | b'L' | b'd' | b'D')) {
        i += 1;
    }
    if !matches!(bytes.get(i), Some(b'v' | b'V')) {
        return None;
    }
    i += 1;
    let end = if at_ci(bytes, i, "max") {
        i + 3
    } else if at_ci(bytes, i, "h") || at_ci(bytes, i, "b") {
        i + 1
    } else {
        return None;
    };
    match bytes.get(end) {
        Some(next) if next.is_ascii_alphanumeric() || matches!(next, b'_' | b'-') => None,
        _ => Some(end),
    }
}

/// The first viewport height unit in plain text (an attribute value or a script).
fn find_unit(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    (0..bytes.len()).find_map(|at| viewport_unit_at(bytes, at).map(|end| text[at..end].to_owned()))
}

/// The first one in a stylesheet, skipping comments, strings, escapes and unquoted `url()`
/// bodies, where a unit is only text (`content:"100vh"`). An unclosed string ends at a newline.
fn find_unit_in_css(css: &str) -> Option<String> {
    let bytes = css.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => {
                at += 1;
                at += css[at..].chars().next().map_or(0, char::len_utf8);
            }
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                at = css[at + 2..]
                    .find("*/")
                    .map_or(bytes.len(), |end| at + 2 + end + 2);
            }
            quote @ (b'"' | b'\'') => {
                at += 1;
                while at < bytes.len() {
                    match bytes[at] {
                        b'\\' => {
                            at += 1;
                            if bytes.get(at) == Some(&b'\r') && bytes.get(at + 1) == Some(&b'\n') {
                                at += 1;
                            }
                            at += css[at.min(css.len())..]
                                .chars()
                                .next()
                                .map_or(0, char::len_utf8);
                        }
                        b'\n' | b'\r' | 0x0c => break,
                        byte if byte == quote => {
                            at += 1;
                            break;
                        }
                        _ => at += 1,
                    }
                }
            }
            b'u' | b'U' if at_ci(bytes, at, "url(") => {
                let mut inner = at + 4;
                while bytes.get(inner).is_some_and(|b| is_space(*b)) {
                    inner += 1;
                }
                if matches!(bytes.get(inner), Some(b'"' | b'\'')) {
                    // A quoted url is a string: scan on from the `url(`.
                    at += 4;
                } else {
                    at = css[at + 4..]
                        .find(')')
                        .map_or(bytes.len(), |end| at + 4 + end + 1);
                }
            }
            _ => {
                if let Some(end) = viewport_unit_at(bytes, at) {
                    return Some(css[at..end].to_owned());
                }
                at += css[at..].chars().next().map_or(1, char::len_utf8);
            }
        }
    }
    None
}

/// The end of a value after `=` (a quoted one, or a run up to white space or `>`), starting at
/// `at`; and the value.
fn attribute_value(text: &str, at: usize) -> (usize, &str) {
    let bytes = text.as_bytes();
    let mut start = at;
    while bytes.get(start).is_some_and(|b| is_space(*b)) {
        start += 1;
    }
    match bytes.get(start) {
        Some(&quote @ (b'"' | b'\'')) => {
            let rest = &text[start + 1..];
            match rest.find(quote as char) {
                Some(end) => (start + 1 + end + 1, &rest[..end]),
                None => (text.len(), rest),
            }
        }
        _ => {
            let mut end = start;
            while end < bytes.len() && !is_space(bytes[end]) && bytes[end] != b'>' {
                end += 1;
            }
            (end, &text[start..end])
        }
    }
}

/// The unit in the `style` attributes of a tag's attributes. Other attributes' quoted values are
/// skipped, such as a title that mentions `style=`.
fn find_unit_in_style_attributes(attributes: &str) -> Option<String> {
    let bytes = attributes.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if is_space(bytes[at]) && at_ci(bytes, at + 1, "style") {
            let mut after = at + 1 + 5;
            while bytes.get(after).is_some_and(|b| is_space(*b)) {
                after += 1;
            }
            if bytes.get(after) == Some(&b'=') {
                let (end, value) = attribute_value(attributes, after + 1);
                if let Some(found) = find_unit(value) {
                    return Some(found);
                }
                at = end.max(at + 1);
                continue;
            }
        }
        if bytes[at] == b'=' {
            at = attribute_value(attributes, at + 1).0.max(at + 1);
            continue;
        }
        at += attributes[at..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// What a script spells out: a style block or a style attribute, comments skipped.
fn find_unit_in_script(script: &str) -> Option<String> {
    let bytes = script.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'<' && script[at..].starts_with("<!--") {
            at = script[at + 4..]
                .find("-->")
                .map_or(bytes.len(), |end| at + 4 + end + 3);
            continue;
        }
        if bytes[at] == b'<'
            && at_ci(bytes, at, "<style")
            && bytes
                .get(at + 6)
                .is_some_and(|b| is_space(*b) || matches!(b, b'/' | b'>'))
        {
            let open_end = script[at..]
                .find('>')
                .map_or(bytes.len(), |end| at + end + 1);
            let close = find_close(bytes, open_end, "style");
            if let Some(found) = find_unit(&script[open_end.min(close.0)..close.0]) {
                return Some(found);
            }
            at = close.1.max(at + 1);
            continue;
        }
        if is_space(bytes[at]) && at_ci(bytes, at + 1, "style") {
            let mut after = at + 6;
            while bytes.get(after).is_some_and(|b| is_space(*b)) {
                after += 1;
            }
            if bytes.get(after) == Some(&b'=') {
                let (end, value) = attribute_value(script, after + 1);
                if let Some(found) = find_unit(value) {
                    return Some(found);
                }
                at = end.max(at + 1);
                continue;
            }
        }
        at += script[at..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// Where `</name\s*>` starts and ends at or after `from`; both the end of the text when absent.
fn find_close(bytes: &[u8], from: usize, name: &str) -> (usize, usize) {
    let mut at = from;
    while let Some(offset) = bytes
        .get(at..)
        .and_then(|rest| rest.windows(2).position(|w| w == b"</"))
    {
        let start = at + offset;
        if at_ci(bytes, start + 2, name) {
            let mut end = start + 2 + name.len();
            while bytes.get(end).is_some_and(|b| is_space(*b)) {
                end += 1;
            }
            if bytes.get(end) == Some(&b'>') {
                return (start, end + 1);
            }
        }
        at = start + 2;
    }
    (bytes.len(), bytes.len())
}

/// The end of a tag's attributes starting at `from` (after the tag name): the offset of the `>`
/// outside quotes, or the text's end.
fn attributes_end(text: &str, from: usize) -> usize {
    let bytes = text.as_bytes();
    let mut at = from;
    while at < bytes.len() {
        match bytes[at] {
            b'>' => return at,
            b'=' => at = attribute_value(text, at + 1).0.max(at + 1),
            _ => at += 1,
        }
    }
    bytes.len()
}

/// T3's `rejectViewportHeight`: stylesheets, style attributes and scripts (which may write
/// either) may not use a viewport height unit, since the frame grows to fit the page.
pub fn reject_viewport_height(html: &str) -> Result<(), PageError> {
    let bytes = html.as_bytes();
    let found = (|| {
        let mut at = 0;
        while at < bytes.len() {
            if bytes[at] != b'<' {
                at += 1;
                continue;
            }
            if html[at..].starts_with("<!--") {
                at = html[at + 4..]
                    .find("-->")
                    .map_or(bytes.len(), |end| at + 4 + end + 3);
                continue;
            }
            let delimited = |len: usize| {
                bytes
                    .get(at + len)
                    .is_some_and(|b| is_space(*b) || matches!(b, b'/' | b'>'))
            };
            if at_ci(bytes, at, "<script") && delimited(7) {
                let attributes_to = attributes_end(html, at + 7);
                if let Some(found) = find_unit_in_style_attributes(&html[at + 7..attributes_to]) {
                    return Some(found);
                }
                let body = (attributes_to + 1).min(bytes.len());
                let close = find_close(bytes, body, "script");
                if let Some(found) = find_unit_in_script(&html[body..close.0]) {
                    return Some(found);
                }
                at = close.1.max(at + 1);
            } else if at_ci(bytes, at, "<style") && delimited(6) {
                let open_end = html[at..].find('>').map_or(bytes.len(), |end| at + end + 1);
                let close = find_close(bytes, open_end, "style");
                if let Some(found) = find_unit_in_css(&html[open_end.min(close.0)..close.0]) {
                    return Some(found);
                }
                at = close.1.max(at + 1);
            } else if bytes.get(at + 1).is_some_and(u8::is_ascii_alphabetic) {
                let attributes_to = attributes_end(html, at + 2);
                if let Some(found) = find_unit_in_style_attributes(&html[at + 2..attributes_to]) {
                    return Some(found);
                }
                at = attributes_to.max(at + 1);
            } else {
                at += 1;
            }
        }
        None
    })();
    found.map_or(Ok(()), |unit| Err(PageError::ViewportHeight(unit)))
}

// ---- local images ----------------------------------------------------------------------------

const IMAGE_EXTENSIONS: [(&str, &str); 9] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("avif", "image/avif"),
    ("svg", "image/svg+xml"),
    ("bmp", "image/bmp"),
    ("ico", "image/x-icon"),
];

fn mime_of(path: &str) -> &'static str {
    let extension = path
        .rsplit_once('.')
        .map_or("", |(_, e)| e)
        .to_ascii_lowercase();
    IMAGE_EXTENSIONS
        .iter()
        .find(|(name, _)| *name == extension)
        .map_or("application/octet-stream", |(_, mime)| mime)
}

fn data_uri_prefix(path: &str) -> String {
    format!("data:{};base64,", mime_of(path))
}

/// `//server/share` and `\\server\share`.
pub fn is_network_path(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some('/' | '\\'), Some('/' | '\\'))
    )
}

fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = value.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// What an HTML attribute value says once its character references are decoded: numeric ones
/// and every named one of the HTML table (T3 reads the page with a real parser).
fn decode_attribute(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        if let Some(numeric) = tail.strip_prefix('#') {
            let (digits, radix, skip) = match numeric.strip_prefix(['x', 'X']) {
                Some(hex) => (hex, 16, 2),
                None => (numeric, 10, 1),
            };
            let len = digits.chars().take_while(|c| c.is_digit(radix)).count();
            if len > 0 {
                let code = u32::from_str_radix(&digits[..len], radix).unwrap_or(0);
                let decoded = char::from_u32(code)
                    .filter(|c| *c != '\0')
                    .unwrap_or('\u{fffd}');
                out.push(decoded);
                let semicolon = usize::from(digits[len..].starts_with(';'));
                rest = &tail[skip + len + semicolon..];
                continue;
            }
        } else {
            let len = tail.chars().take_while(char::is_ascii_alphanumeric).count();
            let name = &tail[..len];
            let terminated = tail[len..].starts_with(';');
            let next = tail[len..].chars().next();
            // The HTML table has both `amp;` and the legacy bare `amp`; in an attribute a bare
            // one counts only when no letter, digit or `=` follows it.
            let key = if terminated {
                Some(format!("{name};"))
            } else {
                next.is_none_or(|c| c != '=').then(|| name.to_owned())
            };
            if let Some((first, second)) = key
                .filter(|_| len > 0)
                .and_then(|key| markup5ever::data::NAMED_ENTITIES.get(key.as_str()))
            {
                out.extend(char::from_u32(*first));
                out.extend(char::from_u32(*second).filter(|_| *second != 0));
                rest = &tail[len + usize::from(terminated)..];
                continue;
            }
        }
        out.push('&');
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// Elements whose body the browser shows as text, so a path in it names no image.
const TEXT_ELEMENTS: [&str; 7] = [
    "textarea", "title", "xmp", "iframe", "noembed", "noframes", "noscript",
];

/// The end of a tag whose name ends at `from` (through `>`, quotes respected), or none when a
/// `<` interrupts it.
fn tag_end(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut at = from;
    while at < bytes.len() {
        match bytes[at] {
            b'>' => return Some(at + 1),
            b'<' => return None,
            quote @ (b'"' | b'\'') => match text[at + 1..].find(quote as char) {
                Some(end) => at += end + 2,
                None => return Some(bytes.len()),
            },
            _ => at += 1,
        }
    }
    Some(bytes.len())
}

/// The end of the comment that starts at `at`.
fn comment_end(html: &str, at: usize) -> usize {
    let rest = &html[at + 4..];
    if rest.starts_with('>') {
        return at + 5;
    }
    if rest.starts_with("->") {
        return at + 6;
    }
    let ends = [("--!>", 4), ("-->", 3)];
    let end = ends
        .iter()
        .filter_map(|(mark, len)| rest.find(mark).map(|p| p + len))
        .min();
    at + 4 + end.unwrap_or(rest.len())
}

/// Attributes whose value is only text (T3's `PLAIN_TEXT_ATTR`).
const PLAIN_TEXT_ATTRS: [&str; 5] = [
    "title",
    "alt",
    "placeholder",
    "aria-label",
    "aria-description",
];

/// A start tag with the values of its plain text attributes blanked in place, and whether it
/// closes itself: an unquoted value keeps its trailing `/` (`data-base=/assets/>`).
fn read_tag(tag: &str) -> (String, bool) {
    let bytes = tag.as_bytes();
    let name_byte = |b: u8| !is_space(b) && !matches!(b, b'"' | b'\'' | b'<' | b'>' | b'/' | b'=');
    let mut out = tag.to_owned();
    let mut slash = false;
    let mut at = 1;
    while at < bytes.len() {
        if !name_byte(bytes[at]) {
            if bytes[at] != b'>' {
                slash = bytes[at] == b'/';
            }
            at += 1;
            continue;
        }
        slash = false;
        let name = at;
        while at < bytes.len() && name_byte(bytes[at]) {
            at += 1;
        }
        let name = &tag[name..at];
        let mut value = at;
        let skip = |from: &mut usize| {
            while bytes.get(*from).is_some_and(|b| is_space(*b)) {
                *from += 1;
            }
        };
        skip(&mut value);
        if bytes.get(value) != Some(&b'=') {
            continue;
        }
        value += 1;
        skip(&mut value);
        at = match bytes.get(value) {
            Some(quote @ (b'"' | b'\'')) => tag[value + 1..]
                .find(*quote as char)
                .map_or(tag.len(), |end| value + end + 2),
            _ => tag[value..]
                .find(|c: char| c.is_whitespace() || c == '>')
                .map_or(tag.len(), |end| value + end),
        };
        if PLAIN_TEXT_ATTRS
            .iter()
            .any(|p| p.eq_ignore_ascii_case(name))
        {
            out.replace_range(value..at, &" ".repeat(at - value));
        }
    }
    (out, slash && tag.ends_with('>'))
}

/// Where the body of a raw text element ends: the start of its end tag and what follows that.
/// Inside a drawing the end of the drawing closes an open `title` too.
fn raw_body_end(html: &str, body: usize, names: &[&str]) -> (usize, usize) {
    let bytes = html.as_bytes();
    let mut from = body;
    while let Some(offset) = html[from..].find("</") {
        let close = from + offset;
        for (i, name) in names.iter().enumerate() {
            let after = close + 2 + name.len();
            if at_ci(bytes, close + 2, name)
                && bytes
                    .get(after)
                    .is_some_and(|b| is_space(*b) || matches!(b, b'/' | b'>'))
                && let Some(end) = tag_end(html, after)
            {
                return (close, if i == 0 { end } else { close });
            }
        }
        from = close + 2;
    }
    (html.len(), html.len())
}

struct LocalImage {
    start: usize,
    end: usize,
    path: String,
}

/// Where a path's extension ends in `inner` (the text up to the closing quote or parenthesis):
/// the path is everything through an image extension, followed at most by `#fragment` on an
/// `.svg`. The earliest such end wins, as T3's lazy match does.
fn image_path_end(inner: &str) -> Option<usize> {
    let lower = inner.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut best = None;
    for (extension, _) in IMAGE_EXTENSIONS {
        let mut from = 0;
        while let Some(offset) = lower[from..].find(&format!(".{extension}")) {
            let end = from + offset + 1 + extension.len();
            let rest = &inner[end..];
            let ok = rest.is_empty() || (extension == "svg" && rest.starts_with('#'));
            if ok && best.is_none_or(|b| end < b) {
                best = Some(end);
            }
            from += offset + 1;
            if from >= bytes.len() {
                break;
            }
        }
    }
    best
}

fn starts_absolute(text: &str) -> bool {
    let bytes = text.as_bytes();
    (bytes.first() == Some(&b'/') && bytes.get(1) != Some(&b'/'))
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/'))
}

/// T3's `LOCAL_IMAGE_PATTERN`: a quoted absolute path to an image file, or such a path in
/// `url(...)`.
fn local_image_candidates(html: &str) -> Vec<LocalImage> {
    let bytes = html.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            quote @ (b'"' | b'\'' | b'`') => {
                let inner_start = at + 1;
                if !starts_absolute(&html[inner_start..]) {
                    at += 1;
                    continue;
                }
                let limit = html[inner_start..]
                    .char_indices()
                    .find(|(_, c)| *c == quote as char || *c == '\r' || *c == '\n')
                    .map(|(i, c)| (inner_start + i, c));
                if let Some((close, c)) = limit
                    && c == quote as char
                    && starts_absolute(&html[inner_start..close])
                {
                    let inner = &html[inner_start..close];
                    if inner.chars().count() <= 2048 + 6
                        && let Some(end) = image_path_end(inner)
                    {
                        out.push(LocalImage {
                            start: inner_start,
                            end: inner_start + end,
                            path: inner[..end].to_owned(),
                        });
                        at = close + 1;
                        continue;
                    }
                }
                at += 1;
            }
            b'u' | b'U' if at_ci(bytes, at, "url(") => {
                let mut start = at + 4;
                while bytes.get(start).is_some_and(|b| is_space(*b)) {
                    start += 1;
                }
                let token_end = html[start..]
                    .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '(' | ')'))
                    .map_or(html.len(), |end| start + end);
                let mut after = token_end;
                while bytes.get(after).is_some_and(|b| is_space(*b)) {
                    after += 1;
                }
                let token = &html[start..token_end];
                if bytes.get(after) == Some(&b')')
                    && starts_absolute(token)
                    && let Some(end) = image_path_end(token)
                {
                    out.push(LocalImage {
                        start,
                        end: start + end,
                        path: token[..end].to_owned(),
                    });
                    at = after + 1;
                    continue;
                }
                at += 1;
            }
            _ => at += 1,
        }
    }
    out
}

/// Elements of SVG and MathML whose children browsers parse as HTML again.
fn is_html_integration_point(root: &str, name: &str) -> bool {
    match root {
        "svg" => matches!(name, "foreignobject" | "desc"),
        _ => matches!(name, "mi" | "mo" | "mn" | "ms" | "mtext"),
    }
}

/// The local images a page names: in a tag's attributes, a script or a style. Text, comments
/// and attributes like `title` are visible text, never an image. T3's `findLocalImages`.
fn find_local_images(html: &str) -> Vec<LocalImage> {
    let bytes = html.as_bytes();
    let mut found = Vec::new();
    let mut scan = |offset: usize, source: &str, in_tag: bool| {
        for image in local_image_candidates(source) {
            let path = if in_tag {
                decode_attribute(&image.path)
            } else {
                image.path.clone()
            };
            if path == image.path || !is_network_path(&path) {
                found.push(LocalImage {
                    start: offset + image.start,
                    end: offset + image.end,
                    path,
                });
            }
        }
    };
    // Inside SVG and MathML `<x/>` closes itself. Script and style still end only at their own
    // end tag, since an SVG script may quote markup in CDATA.
    // One entry per open `<svg>`/`<math>`: what it is, and the element open in it whose
    // children are parsed as HTML again.
    let mut roots: Vec<(String, Option<String>)> = Vec::new();
    let mut at = 0;
    while let Some(offset) = html[at..].find('<') {
        at += offset;
        if html[at..].starts_with("<!--") {
            at = comment_end(html, at);
            continue;
        }
        let closing = bytes.get(at + 1) == Some(&b'/');
        let name_start = at + 1 + usize::from(closing);
        if !bytes.get(name_start).is_some_and(u8::is_ascii_alphabetic) {
            let other = matches!(bytes.get(at + 1), Some(b'!' | b'/' | b'?'));
            at = other
                .then(|| tag_end(html, at + 2))
                .flatten()
                .unwrap_or(at + 1);
            continue;
        }
        let name_end = html[name_start..]
            .find(|c: char| c.is_whitespace() || "\"'<>/=".contains(c))
            .map_or(html.len(), |end| name_start + end);
        let Some(end) = tag_end(html, name_end) else {
            at += 1;
            continue;
        };
        let name = html[name_start..name_end].to_ascii_lowercase();
        let drawing = matches!(name.as_str(), "svg" | "math");
        let start = std::mem::replace(&mut at, end);
        if closing {
            if drawing {
                roots.pop();
            } else if let Some((_, html_in)) = roots.last_mut()
                && html_in.as_deref() == Some(name.as_str())
            {
                *html_in = None;
            }
            continue;
        }
        let (tag, self_closing) = read_tag(&html[start..end]);
        scan(start, &tag, true);
        let foreign = matches!(roots.last(), Some((_, None)));
        if drawing {
            // An `<svg>` directly inside `<math>` stays MathML, and the reverse.
            if !self_closing {
                let root = match roots.last() {
                    Some((root, None)) => root.clone(),
                    _ => name,
                };
                roots.push((root, None));
            }
            continue;
        }
        if !self_closing
            && let Some((root, html_in @ None)) = roots.last_mut()
            && is_html_integration_point(root, &name)
        {
            *html_in = Some(name);
            continue;
        }
        if !foreign && name == "plaintext" {
            break;
        }
        let code = matches!(name.as_str(), "script" | "style");
        if (!code && !TEXT_ELEMENTS.contains(&name.as_str())) || (foreign && self_closing) {
            continue;
        }
        let names: &[&str] = if foreign && !code {
            &[&name, "svg", "math"]
        } else {
            &[&name]
        };
        let (body_end, next) = raw_body_end(html, end, names);
        if code {
            scan(end, &html[end..body_end], false);
        }
        at = next;
    }
    found
}

/// JS string literals escape a Windows path's backslashes.
fn file_path_for(reference: &str) -> String {
    let bytes = reference.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        reference.replace("\\\\", "\\")
    } else {
        reference.to_owned()
    }
}

/// Tries the literal path first so raw file system strings keep working, then the
/// percent-decoded one.
fn file_path_candidates(reference: &str) -> Vec<String> {
    let literal = file_path_for(reference);
    match percent_decode(&literal) {
        Some(decoded)
            if decoded != literal && !decoded.contains('\0') && !is_network_path(&decoded) =>
        {
            vec![literal, decoded]
        }
        _ => vec![literal],
    }
}

fn svg_root(text: &str) -> bool {
    let mut at = 0;
    loop {
        let rest = &text[at..];
        let trimmed = rest.trim_start();
        at += rest.len() - trimmed.len();
        let rest = &text[at..];
        if let Some(inner) = rest.strip_prefix("<?") {
            match inner.find("?>") {
                Some(end) => at += 2 + end + 2,
                None => return false,
            }
        } else if let Some(inner) = rest.strip_prefix("<!--") {
            match inner.find("-->") {
                Some(end) => at += 4 + end + 3,
                None => return false,
            }
        } else if rest
            .get(..9)
            .is_some_and(|h| h.eq_ignore_ascii_case("<!doctype"))
        {
            match after_doctype(text, at + 9) {
                Some(end) => at = end,
                None => return false,
            }
        } else {
            let head: String = rest.chars().take(5).collect();
            let mut chars = head.chars();
            return chars.next() == Some('<')
                && head[1..].starts_with("svg")
                && head[4..]
                    .chars()
                    .next()
                    .is_some_and(|c| matches!(c, ' ' | '\t' | '\r' | '\n' | '/' | '>'));
        }
    }
}

fn after_doctype(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut in_subset = false;
    let mut at = from;
    while at < bytes.len() {
        let c = bytes[at];
        if c == b'"' || c == b'\'' {
            at = at + 1 + text[at + 1..].find(c as char)? + 1;
        } else if in_subset && text[at..].starts_with("<!--") {
            at = at + 4 + text[at + 4..].find("-->")? + 3;
        } else if in_subset && text[at..].starts_with("<?") {
            at = at + 2 + text[at + 2..].find("?>")? + 2;
        } else if c == b'>' && !in_subset {
            return Some(at + 1);
        } else {
            if c == b'[' {
                in_subset = true;
            } else if c == b']' {
                in_subset = false;
            }
            at += 1;
        }
    }
    None
}

/// T3's `isImageBytes`: validate bytes, not file names, so renamed files or symlinks cannot
/// inline secrets.
pub fn is_image_bytes(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(12)];
    if head.starts_with(b"\x89PNG")
        || head.starts_with(b"\xff\xd8\xff")
        || head.starts_with(b"GIF8")
        || head.starts_with(b"\0\0\x01\0")
        || (head.starts_with(b"BM") && head.get(6..10) == Some(b"\0\0\0\0"))
        || (head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP"))
    {
        return true;
    }
    if head.len() >= 12
        && head[4..8] == *b"ftyp"
        && matches!(&head[8..12], b"avif" | b"avis" | b"mif1")
    {
        return true;
    }
    let start = &bytes[..bytes.len().min(4096)];
    svg_root(&String::from_utf8_lossy(start))
}

pub struct Inlined {
    pub html: String,
    /// The local image paths that could not be read as images.
    pub missing: Vec<String>,
}

fn read_image(path: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

/// T3's `inlineLocalImages`: every absolute image path the page names that holds an image is
/// replaced by a data URI; paths that do not are reported as missing.
/// `allowed` is whether the caller may have local files read for it; without it a page that names
/// one is refused before any file is touched.
pub fn inline_local_images(html: &str, allowed: bool) -> Result<Inlined, PageError> {
    let references = find_local_images(html);
    if !allowed && !references.is_empty() {
        let mut paths: Vec<String> = Vec::new();
        for reference in references {
            if !paths.contains(&reference.path) {
                paths.push(reference.path);
            }
        }
        return Err(PageError::LocalImagesDenied(paths));
    }
    let mut sizes: HashMap<String, Option<u64>> = HashMap::new();
    let mut files: Vec<(String, Option<PathBuf>)> = Vec::new();
    for reference in &references {
        if sizes.contains_key(&reference.path) {
            continue;
        }
        let mut found = None;
        for candidate in file_path_candidates(&reference.path) {
            if let Ok(info) = std::fs::metadata(&candidate)
                && info.is_file()
            {
                found = Some((PathBuf::from(candidate), info.len()));
                break;
            }
        }
        sizes.insert(reference.path.clone(), found.as_ref().map(|(_, s)| *s));
        files.push((reference.path.clone(), found.map(|(p, _)| p)));
    }
    if let Some((path, size)) = files
        .iter()
        .filter_map(|(path, _)| Some((path, sizes.get(path).copied().flatten()?)))
        .find(|(_, size)| *size > MAX_IMAGE_BYTES)
    {
        return Err(PageError::ImageTooLarge {
            path: path.clone(),
            size,
        });
    }
    let mut page_bytes = html.len() as u64;
    for reference in &references {
        if let Some(Some(size)) = sizes.get(&reference.path) {
            page_bytes =
                (page_bytes + data_uri_prefix(&reference.path).len() as u64 + size.div_ceil(3) * 4)
                    .saturating_sub((reference.end - reference.start) as u64);
        }
    }
    if page_bytes > MAX_PAGE_BYTES {
        return Err(PageError::PageTooLarge(page_bytes));
    }
    // Files can grow after stat; bound each read and stop when the images cannot fit.
    let mut read_bytes = 0u64;
    let mut data_uris: HashMap<String, String> = HashMap::new();
    for (path, file) in &files {
        let Some(file) = file else { continue };
        let Some(bytes) = read_image(file) else {
            continue;
        };
        if !is_image_bytes(&bytes) {
            continue;
        }
        if bytes.len() as u64 > MAX_IMAGE_BYTES {
            return Err(PageError::ImageTooLarge {
                path: path.clone(),
                size: bytes.len() as u64,
            });
        }
        read_bytes += (bytes.len() as u64).div_ceil(3) * 4;
        if read_bytes > MAX_PAGE_BYTES {
            return Err(PageError::PageTooLarge(read_bytes));
        }
        data_uris.insert(
            path.clone(),
            format!(
                "{}{}",
                data_uri_prefix(path),
                base64::engine::general_purpose::STANDARD.encode(&bytes)
            ),
        );
    }
    let mut out = String::with_capacity(html.len());
    let mut cursor = 0;
    for reference in &references {
        let Some(uri) = data_uris.get(&reference.path) else {
            continue;
        };
        out.push_str(&html[cursor..reference.start]);
        out.push_str(uri);
        cursor = reference.end;
    }
    out.push_str(&html[cursor..]);
    if out.len() as u64 > MAX_PAGE_BYTES {
        return Err(PageError::PageTooLarge(out.len() as u64));
    }
    let missing = files
        .iter()
        .filter(|(path, _)| !data_uris.contains_key(path))
        .map(|(path, _)| path.clone())
        .collect();
    Ok(Inlined { html: out, missing })
}

// ---- the file a path names -------------------------------------------------------------------

fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path,
    }
}

/// Ochre's own state files: the secrets and the databases in the home folder.
pub fn is_internal_path(file: &Path, home: &Path) -> bool {
    let home = std::fs::canonicalize(home)
        .map(strip_verbatim)
        .unwrap_or_else(|_| home.to_path_buf());
    let in_secrets = file.starts_with(home.join("secrets"));
    let database = file.parent() == Some(home.as_path())
        && file
            .file_name()
            .is_some_and(|name| name.to_string_lossy().contains(".sqlite"));
    in_secrets || database
}

fn starts_like_a_page(html: &str) -> bool {
    let rest = html.trim_start();
    let lower: String = rest
        .chars()
        .take(16)
        .collect::<String>()
        .to_ascii_lowercase();
    let after = |prefix: &str| {
        lower.strip_prefix(prefix).is_some_and(|tail| {
            tail.chars()
                .next()
                .is_some_and(|c| c.is_whitespace() || c == '>')
        })
    };
    if let Some(tail) = lower.strip_prefix("<!doctype") {
        let tail = tail.trim_start();
        return tail.len() < lower.len() - 9
            && tail.starts_with("html")
            && tail[4..]
                .chars()
                .next()
                .is_none_or(|c| c.is_whitespace() || c == '>');
    }
    after("<html")
}

/// T3's `readPageFile`: a regular `.html` file that starts like a page, at most 25 MiB, and
/// that is not one of Ochre's own files. Checked on the resolved path, so a link named `.html`
/// cannot reach another file.
pub fn read_page_file(file: &str, home: &Path) -> Result<String, PageError> {
    let unreadable = || PageError::File(file.to_owned());
    let path = Path::new(file);
    if !path.is_absolute() || is_network_path(file) {
        return Err(unreadable());
    }
    #[cfg(test)]
    assert!(!is_network_path(file), "a test looks at a share: {file}");
    let real = std::fs::canonicalize(path)
        .map(strip_verbatim)
        .map_err(|_| unreadable())?;
    let extension = real
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    if !matches!(extension.as_deref(), Some("html" | "htm")) || is_internal_path(&real, home) {
        return Err(unreadable());
    }
    let info = std::fs::symlink_metadata(&real).map_err(|_| unreadable())?;
    if !info.is_file() {
        return Err(unreadable());
    }
    // A caller may be sandboxed: a second hard link could give any file an .html name.
    if ochre_os::hard_link_count(&real).is_some_and(|links| links != 1) {
        return Err(unreadable());
    }
    if info.len() > MAX_PAGE_BYTES {
        return Err(PageError::FileTooLarge {
            path: file.to_owned(),
            size: info.len(),
        });
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&real)
        .and_then(|f| f.take(info.len()).read_to_end(&mut bytes))
        .map_err(|_| unreadable())?;
    let html = String::from_utf8_lossy(&bytes).into_owned();
    if starts_like_a_page(&html) {
        Ok(html)
    } else {
        Err(unreadable())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(html: &str) -> Option<String> {
        match reject_viewport_height(html) {
            Err(PageError::ViewportHeight(found)) => Some(found),
            _ => None,
        }
    }

    #[test]
    fn viewport_height_units_are_rejected_in_every_place_a_height_is_written() {
        assert_eq!(
            unit("<style>.a{height:100vh}</style>").as_deref(),
            Some("100vh")
        );
        assert_eq!(
            unit("<style>.a{min-height:50.5VH}</style>").as_deref(),
            Some("50.5VH")
        );
        assert_eq!(
            unit("<style>.a{height:100dvh}</style>").as_deref(),
            Some("100dvh")
        );
        assert_eq!(
            unit("<style>.a{height:-.5svh}</style>").as_deref(),
            Some("-.5svh")
        );
        assert_eq!(
            unit("<style>.a{height:2e1vmax}</style>").as_deref(),
            Some("2e1vmax")
        );
        assert_eq!(
            unit("<style>.a{height:10vb}</style>").as_deref(),
            Some("10vb")
        );
        assert_eq!(
            unit("<div style=\"height: 100vh\">x</div>").as_deref(),
            Some("100vh")
        );
        assert_eq!(
            unit("<div style='height:80lvh'>x</div>").as_deref(),
            Some("80lvh")
        );
        assert_eq!(
            unit("<script>el.style.cssText = 'height:100vh'; </script> <style id=a>x</style>"),
            None,
            "a script string is not a style attribute"
        );
        assert_eq!(
            unit("<script>d.innerHTML = '<div style=\"height:100vh\">'</script>").as_deref(),
            Some("100vh")
        );
        assert_eq!(
            unit("<script>d.innerHTML='<style>a{height:100vh}</style>'</script>").as_deref(),
            Some("100vh")
        );
        assert_eq!(
            unit("<script style=\"height:5vh\">1</script>").as_deref(),
            Some("5vh")
        );
    }

    #[test]
    fn what_only_looks_like_a_unit_is_accepted() {
        for html in [
            "<style>.a{width:100vw;height:100vmin}</style>",
            "<style>/* height:100vh */ .a{content:\"100vh\"}</style>",
            "<style>.a{content:'100vh'}</style>",
            "<style>.h-100vmax{color:red}.h\\+100vh{color:red}</style>",
            "<!-- <style>.a{height:100vh}</style> -->",
            "<style>.a{background:url(data:image/png;base64,AAA1vhBBB)}</style>",
            "<div title=\"100vh\">x</div>",
            "<div title=\"a style='100vh'\">x</div>",
            "<p>The page is 100vh tall</p>",
            "<style>.a{height:100vhx}</style>",
        ] {
            assert_eq!(unit(html), None, "{html}");
        }
        assert!(reject_viewport_height("<style>.a{height:100px}</style>").is_ok());
    }

    #[test]
    fn the_viewport_message_is_t3s() {
        let error = reject_viewport_height("<style>a{height:100vh}</style>").expect_err("an error");
        assert_eq!(
            error.to_string(),
            "The page uses a viewport height unit (100vh). The frame grows to fit the page, so a size that follows the viewport makes it grow again and again. Let content set the height, or use fixed pixel heights."
        );
    }

    #[test]
    fn long_unclosed_input_is_scanned_in_one_pass() {
        for piece in ["<style>", "<div style='", "<script>", "<!--", "<div a="] {
            let html = piece.repeat(50_000);
            let _ = reject_viewport_height(&html);
        }
    }

    #[test]
    fn images_are_told_by_their_bytes() {
        assert!(is_image_bytes(b"\x89PNG\r\n\x1a\nrest"));
        assert!(is_image_bytes(b"\xff\xd8\xff\xe0jfif"));
        assert!(is_image_bytes(b"GIF89a.."));
        assert!(is_image_bytes(b"\0\0\x01\0\x01\0"));
        assert!(is_image_bytes(b"BM\x10\0\0\0\0\0\0\0\0\0"));
        assert!(is_image_bytes(b"RIFF\x10\0\0\0WEBPVP8 "));
        assert!(is_image_bytes(b"\0\0\0\x1cftypavif\0\0"));
        assert!(is_image_bytes(b"\0\0\0\x1cftypmif1\0\0"));
        assert!(is_image_bytes(
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"
        ));
        assert!(is_image_bytes(
            b"<?xml version=\"1.0\"?>\n<!-- c --><!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"x\" [<!ENTITY a \"b\">]>\n<svg>"
        ));
        assert!(!is_image_bytes(b"-----BEGIN PRIVATE KEY-----"));
        assert!(!is_image_bytes(b"API_KEY=abc"));
        assert!(!is_image_bytes(b"<svgfoo>"));
        assert!(!is_image_bytes(b"<SVG>"));
        assert!(!is_image_bytes(b"<html><svg></svg></html>"));
        assert!(!is_image_bytes(b""));
    }

    #[test]
    fn local_images_are_found_where_an_attribute_or_a_url_names_them() {
        let html = "<img src=\"/tmp/a.png\"><div style=\"background:url(/tmp/b.JPG)\"></div><p>/tmp/c.png</p><!-- \"/tmp/d.png\" --><script>var s = '/tmp/e.svg#frag';</script><img src=\"//host/f.png\"><img src=\"C:\\x\\g.gif\">";
        let paths: Vec<String> = find_local_images(html)
            .into_iter()
            .map(|i| i.path)
            .collect();
        assert_eq!(
            paths,
            ["/tmp/a.png", "/tmp/b.JPG", "/tmp/e.svg", "C:\\x\\g.gif"]
        );
    }

    #[test]
    fn an_attributes_entities_are_decoded_before_the_file_is_looked_up() {
        let found = find_local_images("<img src=\"/tmp/a&amp;b.png\">");
        assert_eq!(found[0].path, "/tmp/a&b.png");
        // A decoded network path is not an image on this machine.
        assert!(find_local_images("<img src=\"&#47;/host/a.png\">").is_empty());
        assert!(find_local_images("<img src=\"&sol;/host/a.png\">").is_empty());
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> String {
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("write");
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn local_images_are_inlined_and_the_rest_reported() {
        let dir = tempfile::tempdir().expect("dir");
        let png = write(dir.path(), "a.png", b"\x89PNG\r\n\x1a\nxyz");
        let secret = write(dir.path(), "key.png", b"-----BEGIN KEY-----");
        let missing = dir.path().join("nope.png").to_string_lossy().into_owned();
        let html = format!("<img src=\"{png}\"><img src=\"{secret}\"><img src=\"{missing}\">");
        let inlined = inline_local_images(&html, true).expect("inlined");
        assert!(
            inlined
                .html
                .contains("src=\"data:image/png;base64,iVBORw0KGgp4eXo=")
        );
        assert!(inlined.html.contains(&secret), "a non-image keeps its path");
        assert_eq!(inlined.missing, vec![secret, missing]);
    }

    #[test]
    fn an_image_over_ten_mib_fails_the_page() {
        let dir = tempfile::tempdir().expect("dir");
        let mut big = b"\x89PNG".to_vec();
        big.resize((MAX_IMAGE_BYTES + 1) as usize, 0);
        let path = write(dir.path(), "big.png", &big);
        let error = inline_local_images(&format!("<img src=\"{path}\">"), true).err();
        assert_eq!(
            error.map(|e| e.to_string()),
            Some(format!(
                "{path} is 10.1 MiB; each local image must be at most 10.0 MiB."
            ))
        );
    }

    #[test]
    fn many_images_together_cannot_pass_twenty_five_mib() {
        let dir = tempfile::tempdir().expect("dir");
        let mut image = b"\x89PNG".to_vec();
        image.resize(MAX_IMAGE_BYTES as usize, 0);
        let mut html = String::new();
        for n in 0..3 {
            let path = write(dir.path(), &format!("{n}.png"), &image);
            html.push_str(&format!("<img src=\"{path}\">"));
        }
        let error = inline_local_images(&html, true).err();
        assert!(
            matches!(error, Some(PageError::PageTooLarge(_))),
            "{error:?}"
        );
    }

    #[test]
    fn a_page_file_must_be_a_regular_html_page() {
        let home = tempfile::tempdir().expect("home");
        let dir = tempfile::tempdir().expect("dir");
        let page = write(dir.path(), "p.html", b"<!doctype html><p>x</p>");
        assert_eq!(
            read_page_file(&page, home.path()).as_deref(),
            Ok("<!doctype html><p>x</p>")
        );
        let lower = write(dir.path(), "q.htm", b"  \n<HTML><body>");
        assert!(read_page_file(&lower, home.path()).is_ok());
        for (name, body) in [
            ("env.html", &b"API_KEY=abc"[..]),
            ("frag.html", b"<p>no doctype</p>"),
            ("text.txt", b"<!doctype html>"),
            ("html5.html", b"<!doctypehtml>"),
        ] {
            let path = write(dir.path(), name, body);
            let error = read_page_file(&path, home.path()).expect_err("an error");
            assert_eq!(error, PageError::File(path), "{name}");
        }
        assert!(read_page_file("relative.html", home.path()).is_err());
        assert!(read_page_file("//server/share/p.html", home.path()).is_err());
        assert!(
            read_page_file(&dir.path().join("none.html").to_string_lossy(), home.path()).is_err()
        );
        assert!(read_page_file(&dir.path().to_string_lossy(), home.path()).is_err());
    }

    #[test]
    fn named_character_references_decode_from_the_whole_html_table() {
        assert_eq!(decode_attribute("a&sol;b&bsol;c&NewLine;d"), "a/b\\c\nd");
        assert_eq!(decode_attribute("&Aacute;&amp&lt"), "\u{c1}&<");
        // A bare name followed by a letter or `=` is text, as in a URL's query.
        assert_eq!(decode_attribute("?a=1&ampfoo&amp=2"), "?a=1&ampfoo&amp=2");
        assert_eq!(decode_attribute("&bogus; &#x41;"), "&bogus; A");
    }

    #[test]
    fn a_page_with_a_second_hard_link_is_refused() {
        let home = tempfile::tempdir().expect("home");
        let dir = tempfile::tempdir().expect("dir");
        let page = write(dir.path(), "p.html", b"<!doctype html>");
        let other = dir.path().join("q.html");
        if std::fs::hard_link(&page, &other).is_err() {
            return;
        }
        assert!(read_page_file(&page, home.path()).is_err());
        assert!(read_page_file(&other.to_string_lossy(), home.path()).is_err());
    }

    #[test]
    fn ochres_own_files_are_not_pages() {
        let home = tempfile::tempdir().expect("home");
        std::fs::create_dir(home.path().join("secrets")).expect("dir");
        let secret = write(
            &home.path().join("secrets"),
            "token.html",
            b"<!doctype html>",
        );
        let database = write(home.path(), "ochre.sqlite.html", b"<!doctype html>");
        let attachment = write(home.path(), "page.html", b"<!doctype html>");
        assert!(read_page_file(&secret, home.path()).is_err());
        assert!(read_page_file(&database, home.path()).is_err());
        assert!(read_page_file(&attachment, home.path()).is_ok());
    }

    #[test]
    fn a_page_over_twenty_five_mib_is_refused_with_its_size() {
        let home = tempfile::tempdir().expect("home");
        let dir = tempfile::tempdir().expect("dir");
        let mut big = b"<!doctype html>".to_vec();
        big.resize((MAX_PAGE_BYTES + 1) as usize, b' ');
        let path = write(dir.path(), "big.html", &big);
        let error = read_page_file(&path, home.path()).expect_err("an error");
        assert_eq!(
            error.to_string(),
            format!("{path} is 25.1 MiB; a page must be at most 25.0 MiB.")
        );
    }

    #[test]
    fn a_path_in_a_text_body_is_not_an_image() {
        let paths = |html: &str| -> Vec<String> {
            find_local_images(html)
                .into_iter()
                .map(|i| i.path)
                .collect()
        };
        for html in [
            "<title>\"/tmp/a.png\"</title>",
            "<textarea>'/tmp/a.png'</textarea>",
            "<TextArea rows=\"2\">url(/tmp/a.png)</TEXTAREA>",
            "<xmp>\"/tmp/a.png\"</xmp><plaintext><img src=\"/tmp/b.png\">",
            "<textarea>\"/tmp/a.png\"",
        ] {
            assert!(paths(html).is_empty(), "{html}");
        }
        for html in [
            "<title>\"/tmp/a.png\"</title><img src=\"/tmp/b.png\">",
            "<style>a{background:url(/tmp/b.png)}</style>",
            "<script>const a = '/tmp/b.png'</script>",
            // Inside SVG an empty title closes itself, and the end of the drawing closes one.
            "<svg><title/><image href=\"/tmp/b.png\"/></svg>",
            "<svg><title>\"/tmp/a.png\"</svg><img src=\"/tmp/b.png\">",
            "<title/>\"/tmp/a.png\"</title><img src=\"/tmp/b.png\">",
            "<img alt=\"/tmp/a.png\" title='/tmp/a.png' src=\"/tmp/b.png\">",
        ] {
            assert_eq!(paths(html), ["/tmp/b.png"], "{html}");
        }
    }

    /// Inside these elements of a drawing the parser reads HTML again (T3 #62624).
    #[test]
    fn html_inside_a_drawing_is_read_as_html() {
        let paths = |html: &str| -> Vec<String> {
            find_local_images(html)
                .into_iter()
                .map(|i| i.path)
                .collect()
        };
        for html in [
            "<svg><foreignObject><textarea/>Example: <img src=\"/tmp/a.png\"></textarea></foreignObject></svg>",
            "<svg><desc><textarea/>\"/tmp/a.png\"</textarea></desc></svg>",
            "<math><mtext><textarea />\"/tmp/a.png\"</textarea></mtext></math>",
        ] {
            assert!(paths(html).is_empty(), "{html}");
        }
        for html in [
            // Back in the drawing once the integration point ends.
            "<svg><foreignObject></foreignObject><title/><image href=\"/tmp/b.png\"/></svg>",
            // A drawing inside that HTML is a drawing again.
            "<svg><foreignObject><svg><title/></svg></foreignObject></svg><img src=\"/tmp/b.png\">",
            "<svg><mi><title/></mi></svg><img src=\"/tmp/b.png\">",
            // An `<svg>` straight inside `<math>` stays MathML, so its `desc` holds no HTML.
            "<math><svg><desc><title/><img src=\"/tmp/b.png\"></desc></svg></math>",
            "<math><annotation-xml encoding=\"application/xml\" title='Example encoding=\"text/html\"'><title/></annotation-xml></math><img src=\"/tmp/b.png\">",
        ] {
            assert_eq!(paths(html), ["/tmp/b.png"], "{html}");
        }
    }
}
