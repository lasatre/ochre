//! What the renderer cannot read in a reply's pictures, written as Markdown it can: `<img>` and
//! `<picture>` (with its light or dark source, T3's `moveColorSchemeSourcesToImage`), and Windows
//! paths whose backslashes Markdown would take as escapes (T3's `remarkKeepWindowsPaths`).

use std::ops::Range;

use pulldown_cmark::{Event, Options, Parser, Tag};

/// A `width` or `height` an `<img>` was written with, by its address.
pub(crate) type Sizes = Vec<(String, [Option<f32>; 2])>;

#[derive(Debug)]
struct HtmlTag {
    range: Range<usize>,
    name: String,
    closing: bool,
    attributes: Vec<(String, String)>,
}

impl HtmlTag {
    fn get(&self, name: &str) -> Option<&str> {
        let found = self.attributes.iter().find(|(key, _)| key == name)?;
        Some(&found.1)
    }

    fn size(&self, name: &str) -> Option<f32> {
        let value = self.get(name)?.trim();
        let value = value.strip_suffix("px").unwrap_or(value);
        value.parse().ok().filter(|n: &f32| *n > 0.0)
    }
}

fn decoded(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// The tag at the start of `text`.
fn tag_at(text: &str, at: usize) -> Option<HtmlTag> {
    let bytes = text.as_bytes();
    let mut i = 1;
    let closing = bytes.get(i) == Some(&b'/');
    i += usize::from(closing);
    let name_at = i;
    while bytes.get(i).is_some_and(u8::is_ascii_alphanumeric) {
        i += 1;
    }
    if i == name_at {
        return None;
    }
    let name = text[name_at..i].to_ascii_lowercase();
    let mut attributes = Vec::new();
    loop {
        while bytes
            .get(i)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'/')
        {
            i += 1;
        }
        match bytes.get(i)? {
            b'>' => break,
            _ => {
                let key_at = i;
                while !matches!(bytes.get(i)?, b'=' | b'>' | b'/')
                    && !bytes[i].is_ascii_whitespace()
                {
                    i += 1;
                }
                let key = text[key_at..i].to_ascii_lowercase();
                while bytes.get(i)?.is_ascii_whitespace() {
                    i += 1;
                }
                if bytes[i] != b'=' {
                    if key.is_empty() {
                        i += 1;
                    }
                    attributes.push((key, String::new()));
                    continue;
                }
                i += 1;
                while bytes.get(i)?.is_ascii_whitespace() {
                    i += 1;
                }
                let value = match bytes[i] {
                    quote @ (b'"' | b'\'') => {
                        let end = i + 1 + text[i + 1..].find(quote as char)?;
                        let value = &text[i + 1..end];
                        i = end + 1;
                        value
                    }
                    _ => {
                        let value_at = i;
                        while *bytes.get(i)? != b'>' && !bytes[i].is_ascii_whitespace() {
                            i += 1;
                        }
                        &text[value_at..i]
                    }
                };
                attributes.push((key, decoded(value)));
            }
        }
    }
    Some(HtmlTag {
        range: at..at + i + 1,
        name,
        closing,
        attributes,
    })
}

fn tags(source: &str, range: Range<usize>) -> Vec<HtmlTag> {
    let mut out = Vec::new();
    let mut at = range.start;
    while let Some(open) = source[at..range.end].find('<') {
        at += open;
        match tag_at(&source[at..range.end], at) {
            Some(tag) => {
                at = tag.range.end;
                out.push(tag);
            }
            None => at += 1,
        }
    }
    out
}

fn image_markdown(src: &str, alt: &str) -> String {
    let mut out = String::from("![");
    for c in alt.chars() {
        match c {
            '\n' | '\r' => out.push(' '),
            c if c.is_ascii_punctuation() => out.extend(['\\', c]),
            c => out.push(c),
        }
    }
    out.push_str("](<");
    for c in src.trim().chars() {
        match c {
            '\n' | '\r' => {}
            '<' | '>' | '\\' | '&' => out.extend(['\\', c]),
            c => out.push(c),
        }
    }
    out.push_str(">)");
    out
}

/// The scheme a `<source media="(prefers-color-scheme: …)">` is for: whether it is dark.
fn scheme(media: &str) -> Option<bool> {
    let inner = media.trim().strip_prefix('(')?.strip_suffix(')')?;
    let (feature, value) = inner.split_once(':')?;
    if !feature.trim().eq_ignore_ascii_case("prefers-color-scheme") {
        return None;
    }
    let value = value.trim();
    match () {
        () if value.eq_ignore_ascii_case("dark") => Some(true),
        () if value.eq_ignore_ascii_case("light") => Some(false),
        () => None,
    }
}

/// The pictures of `tags` as Markdown, each with the range it stands in for.
fn pictures(tags: &[HtmlTag], dark: bool, sizes: &mut Sizes) -> Vec<(Range<usize>, String)> {
    let mut out: Vec<(Range<usize>, String)> = Vec::new();
    // An open `<picture>`: where it began, its source for this look, and its image.
    let mut open: Option<(usize, Option<String>, Option<String>)> = None;
    for tag in tags {
        match (tag.name.as_str(), tag.closing) {
            ("picture", false) => open = Some((tag.range.start, None, None)),
            ("picture", true) => {
                if let Some((start, _, Some(image))) = open.take() {
                    out.push((start..tag.range.end, image));
                }
            }
            ("source", false) => {
                if let Some((_, picked @ None, None)) = &mut open
                    && tag.get("media").and_then(scheme) == Some(dark)
                {
                    *picked = tag
                        .get("srcset")
                        .and_then(|set| set.split_ascii_whitespace().next())
                        .map(|url| url.trim_end_matches(',').to_owned())
                        .filter(|url| !url.is_empty());
                }
            }
            ("img", false) => {
                let picked = open.as_mut().and_then(|(_, picked, _)| picked.take());
                let Some(src) = picked.or_else(|| tag.get("src").map(str::to_owned)) else {
                    continue;
                };
                let size = [tag.size("width"), tag.size("height")];
                if size != [None, None] {
                    sizes.push((src.trim().to_owned(), size));
                }
                let image = image_markdown(&src, tag.get("alt").unwrap_or_default());
                match &mut open {
                    Some((_, _, held)) => *held = Some(image),
                    None => out.push((tag.range.clone(), image)),
                }
            }
            _ => {}
        }
    }
    out
}

/// What of a link's or image's own text to write again so its Windows path keeps every backslash.
fn windows_path(source: &str, range: Range<usize>) -> Option<(Range<usize>, String)> {
    let text = &source[range.clone()];
    let mut at = text.rfind("](")? + 2;
    let angled = text[at..].starts_with('<');
    at += usize::from(angled);
    let rest = &text[at..];
    let end = rest.find(|c: char| {
        if angled {
            c == '>'
        } else {
            c == ')' || c.is_ascii_whitespace()
        }
    })?;
    let path = &rest[..end];
    let bytes = path.as_bytes();
    if !(bytes.first()?.is_ascii_alphabetic() && bytes.get(1..3) == Some(b":\\")) {
        return None;
    }
    let mut out = String::with_capacity(path.len() + 4);
    let mut chars = path.chars().peekable();
    let mut changed = false;
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '\\' && chars.peek().is_some_and(char::is_ascii_punctuation) {
            out.push('\\');
            changed = true;
            // A pair the reply already escaped is one backslash.
            if chars.peek() == Some(&'\\') {
                chars.next();
            }
        }
    }
    (changed && out != path).then(|| (range.start + at..range.start + at + end, out))
}

/// What to write in place of which parts of `source`, in order, and the sizes its tags gave.
pub(crate) fn rewrites(source: &str, dark: bool) -> (Vec<(Range<usize>, String)>, Sizes) {
    let mut sizes = Sizes::new();
    let html = source.contains("<img") || source.contains("<IMG");
    if !html && !source.contains(":\\") {
        return (Vec::new(), sizes);
    }
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut out = Vec::new();
    let mut inline: Vec<HtmlTag> = Vec::new();
    for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
        match event {
            Event::Start(Tag::HtmlBlock) if html => {
                let tags = tags(source, range.clone());
                let mut images = pictures(&tags, dark, &mut sizes);
                let mut words = source[range.clone()].to_owned();
                for tag in tags.iter().rev() {
                    words.replace_range(
                        tag.range.start - range.start..tag.range.end - range.start,
                        "",
                    );
                }
                if images.is_empty() || !words.trim().is_empty() {
                    continue;
                }
                let line: Vec<String> = images.drain(..).map(|(_, image)| image).collect();
                out.push((range, format!("{}\n\n", line.join(" "))));
            }
            Event::InlineHtml(_) if html => inline.extend(tags(source, range)),
            Event::Start(Tag::Image { .. } | Tag::Link { .. }) => {
                out.extend(windows_path(source, range));
            }
            _ => {}
        }
    }
    out.extend(pictures(&inline, dark, &mut sizes));
    out.sort_by_key(|(range, _)| range.start);
    let mut end = 0;
    out.retain(|(range, _)| {
        let free = range.start >= end;
        if free {
            end = range.end;
        }
        free
    });
    (out, sizes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewritten(source: &str, dark: bool) -> String {
        let mut out = source.to_owned();
        for (range, with) in rewrites(source, dark).0.into_iter().rev() {
            out.replace_range(range, &with);
        }
        out
    }

    #[test]
    fn html_pictures_become_markdown_with_the_source_of_the_look() {
        let picture = "<picture>\n  <source media=\"(prefers-color-scheme: dark)\" srcset=\"d.png 2x, e.png\">\n  <img alt=\"A chart\" src=\"l.png\" width=\"200\">\n</picture>";
        assert_eq!(rewritten(picture, true).trim(), "![A chart](<d.png>)");
        assert_eq!(rewritten(picture, false).trim(), "![A chart](<l.png>)");
        assert_eq!(
            rewrites(picture, false).1,
            [("l.png".to_owned(), [Some(200.0), None])]
        );
        assert_eq!(
            rewritten(
                "<p align=\"center\">\n    <img src='a b.png'>\n</p>\n\ntext",
                true
            ),
            "![](<a b.png>)\n\n\ntext"
        );
        assert_eq!(
            rewritten("see <img src=a.png> here", true),
            "see ![](<a.png>) here"
        );
    }

    #[test]
    fn code_and_unfinished_tags_stay_as_written() {
        for source in [
            "`<img src=\"a.png\">`",
            "```html\n<img src=\"a.png\">\n```",
            "<img src=\"a.pn",
            "<p>words <img src=\"a.png\"></p>",
        ] {
            assert_eq!(rewritten(source, true), source);
        }
    }

    #[test]
    fn windows_paths_keep_their_backslashes() {
        assert_eq!(
            rewritten(r"![a](D:\my\_out\a.png) [b](<D:\x\(1).txt>)", true),
            r"![a](D:\my\\_out\a.png) [b](<D:\x\\(1).txt>)"
        );
        assert_eq!(rewritten(r"![a](D:\my\a.png)", true), r"![a](D:\my\a.png)");
    }
}
