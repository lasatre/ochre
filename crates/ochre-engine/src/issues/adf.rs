//! Jira Cloud's rich text (Atlassian Document Format) to and from the markdown every client
//! edits (T3's `adf.ts`). Reading keeps what markdown can say and names the rest; writing
//! produces only nodes Jira's schema accepts, since Jira refuses a whole document over one bad
//! node.

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde_json::{Value, json};

const ATTACHMENT: &str = "_(attachment, open in Jira to view)_";

fn children(node: &Value) -> Vec<&Value> {
    node["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n["type"].is_string())
        .collect()
}

fn attr<'a>(node: &'a Value, key: &str) -> Option<&'a str> {
    node["attrs"][key].as_str().filter(|s| !s.is_empty())
}

/// Jira's literal characters that markdown would read as syntax.
fn escape(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    for (i, c) in chars.iter().enumerate() {
        let word = |c: Option<&char>| c.is_some_and(|c| c.is_alphanumeric());
        let special = match c {
            '\\' | '`' | '*' | '~' | '[' | ']' | '<' | '&' => true,
            // `_` inside a word is inert.
            '_' => !(word(i.checked_sub(1).and_then(|p| chars.get(p))) && word(chars.get(i + 1))),
            _ => false,
        };
        if special {
            out.push('\\');
        }
        out.push(*c);
    }
    out
}

/// Line openers that would make a paragraph a heading, quote, list or setext underline.
fn escape_line_starts(text: &str) -> String {
    text.split('\n')
        .map(|line| {
            let trimmed = line.trim_start_matches([' ', '\t']);
            let indent = &line[..line.len() - trimmed.len()];
            let mut chars = trimmed.chars();
            match chars.next() {
                Some(c @ ('#' | '>' | '+' | '=' | '-')) => {
                    format!("{indent}\\{c}{}", chars.as_str())
                }
                Some(c) if c.is_ascii_digit() => {
                    let digits: String = trimmed.chars().take_while(char::is_ascii_digit).collect();
                    let rest = &trimmed[digits.len()..];
                    if rest.starts_with('.') || rest.starts_with(')') {
                        format!("{indent}{digits}\\{rest}")
                    } else {
                        line.to_owned()
                    }
                }
                _ => line.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A backtick run longer than any inside `code`, so the code cannot close its own fence.
fn fence(code: &str, least: usize) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in code.chars() {
        if c == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    "`".repeat(least.max(if longest == 0 { 0 } else { longest + 1 }))
}

fn code_span(code: &str) -> String {
    let pad = code.starts_with('`')
        || code.ends_with('`')
        || (code.starts_with(' ') && code.ends_with(' ') && code.trim() != "");
    let ticks = fence(code, 1);
    let pad = if pad { " " } else { "" };
    format!("{ticks}{pad}{code}{pad}{ticks}")
}

fn linked(text: String, marks: &[Value]) -> String {
    let Some(href) = marks
        .iter()
        .find(|m| m["type"] == "link")
        .and_then(|m| m["attrs"]["href"].as_str())
    else {
        return text;
    };
    let dest = if href.chars().any(char::is_whitespace) {
        format!(
            "<{}>",
            href.replace('\\', "\\\\")
                .replace('<', "\\<")
                .replace('>', "\\>")
        )
    } else {
        href.replace('\\', "\\\\")
            .replace('(', "\\(")
            .replace(')', "\\)")
    };
    format!("[{text}]({dest})")
}

fn inline(node: &Value) -> String {
    match node["type"].as_str().unwrap_or_default() {
        "text" => {
            let marks: Vec<Value> = node["marks"].as_array().cloned().unwrap_or_default();
            let raw = node["text"].as_str().unwrap_or_default();
            if marks.iter().any(|m| m["type"] == "code") {
                return linked(code_span(raw), &marks);
            }
            // A delimiter beside whitespace does not close, so edge spaces stay outside.
            let core = raw.trim();
            if core.is_empty() {
                return raw.to_owned();
            }
            let before = &raw[..raw.len() - raw.trim_start().len()];
            let after = &raw[raw.trim_end().len()..];
            let mut text = escape(core);
            for m in &marks {
                match m["type"].as_str() {
                    Some("strong") => text = format!("**{text}**"),
                    Some("em") => text = format!("*{text}*"),
                    Some("strike") => text = format!("~~{text}~~"),
                    _ => {}
                }
            }
            format!("{before}{}{after}", linked(text, &marks))
        }
        "hardBreak" => "\\\n".to_owned(),
        "mention" => attr(node, "text").unwrap_or("@someone").to_owned(),
        "emoji" => attr(node, "text")
            .or_else(|| attr(node, "shortName"))
            .unwrap_or_default()
            .to_owned(),
        "inlineCard" => attr(node, "url").unwrap_or_default().to_owned(),
        "status" => attr(node, "text").unwrap_or_default().to_owned(),
        "date" => node["attrs"]["timestamp"]
            .as_f64()
            .or_else(|| {
                node["attrs"]["timestamp"]
                    .as_str()
                    .and_then(|s| s.parse().ok())
            })
            .and_then(|ms| chrono::DateTime::from_timestamp_millis(ms as i64))
            .map(|d| d.format("%Y-%m-%d").to_string())
            .unwrap_or_default(),
        "mediaInline" => ATTACHMENT.to_owned(),
        _ => children(node).into_iter().map(inline).collect(),
    }
}

fn inlines(node: &Value) -> String {
    children(node).into_iter().map(inline).collect()
}

fn indent(text: &str, prefix: &str) -> String {
    text.split('\n')
        .map(|line| {
            if line.is_empty() {
                prefix.trim_end().to_owned()
            } else {
                format!("{prefix}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn list(node: &Value, marker: impl Fn(usize) -> String) -> String {
    children(node)
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            let lead = marker(index);
            let kids = children(item);
            let mut body = String::new();
            for (at, child) in kids.iter().enumerate() {
                body.push_str(&block(child));
                if let Some(next) = kids.get(at + 1) {
                    let loose = next["type"] == "paragraph"
                        || (next["type"] == "orderedList"
                            && next["attrs"]["order"].as_u64().unwrap_or(1) != 1);
                    body.push_str(if loose { "\n\n" } else { "\n" });
                }
            }
            let pad = " ".repeat(lead.len());
            format!("{lead}{}", &indent(&body, &pad)[lead.len()..])
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn table(node: &Value) -> String {
    let rows: Vec<Vec<String>> = children(node)
        .into_iter()
        .map(|row| {
            children(row)
                .into_iter()
                .map(|cell| {
                    blocks(&children(cell), " ")
                        .replace("\\\n", " ")
                        .replace('\n', " ")
                        .replace('|', "\\|")
                })
                .collect()
        })
        .collect();
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    let Some((head, rest)) = rows.split_first() else {
        return String::new();
    };
    if width == 0 {
        return String::new();
    }
    let line = |cells: &[String]| {
        let mut all = cells.to_vec();
        all.resize(width, String::new());
        format!("| {} |", all.join(" | "))
    };
    let mut lines = vec![line(head), line(&vec!["---".to_owned(); width])];
    lines.extend(rest.iter().map(|r| line(r)));
    lines.join("\n")
}

fn block(node: &Value) -> String {
    match node["type"].as_str().unwrap_or_default() {
        "paragraph" => escape_line_starts(&inlines(node)),
        "heading" => {
            let level = node["attrs"]["level"].as_u64().unwrap_or(1).clamp(1, 6) as usize;
            let mut text = inlines(node);
            // A trailing `#` would read as the heading's closing sequence.
            if text.ends_with('#') {
                text.insert(text.len() - 1, '\\');
            }
            format!("{} {text}", "#".repeat(level))
        }
        "bulletList" => list(node, |_| "- ".to_owned()),
        "orderedList" => {
            let start = node["attrs"]["order"]
                .as_u64()
                .filter(|n| *n > 0)
                .unwrap_or(1) as usize;
            list(node, move |i| format!("{}. ", start + i))
        }
        "taskList" => children(node)
            .into_iter()
            .map(|item| {
                format!(
                    "- [{}] {}",
                    if item["attrs"]["state"] == "DONE" {
                        "x"
                    } else {
                        " "
                    },
                    inlines(item)
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        "codeBlock" => {
            let code: String = children(node)
                .iter()
                .map(|c| c["text"].as_str().unwrap_or_default())
                .collect();
            let ticks = fence(&code, 3);
            format!(
                "{ticks}{}\n{code}\n{ticks}",
                attr(node, "language").unwrap_or_default()
            )
        }
        "blockquote" | "panel" => indent(&blocks(&children(node), "\n\n"), "> "),
        "rule" => "---".to_owned(),
        "expand" | "nestedExpand" => {
            let mut parts = vec![];
            if let Some(title) = attr(node, "title") {
                parts.push(format!("**{title}**"));
            }
            parts.push(blocks(&children(node), "\n\n"));
            parts.join("\n\n")
        }
        "table" => table(node),
        "mediaSingle" | "mediaGroup" => ATTACHMENT.to_owned(),
        "blockCard" | "embedCard" => attr(node, "url").unwrap_or_default().to_owned(),
        _ => {
            if node["content"].is_null() {
                inline(node)
            } else {
                blocks(&children(node), "\n\n")
            }
        }
    }
}

fn blocks(nodes: &[&Value], separator: &str) -> String {
    nodes
        .iter()
        .map(|n| block(n))
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(separator)
}

/// Markdown for a description or comment body; empty for none. Jira sends null for no text.
pub fn adf_to_markdown(document: &Value) -> String {
    if let Some(s) = document.as_str() {
        return s.to_owned();
    }
    if document["type"].is_string() {
        blocks(&children(document), "\n\n")
    } else {
        String::new()
    }
}

const UNWRITABLE: [&str; 17] = [
    "media",
    "mediaSingle",
    "mediaGroup",
    "mediaInline",
    "extension",
    "bodiedExtension",
    "inlineExtension",
    "layoutSection",
    "decisionList",
    "mention",
    "emoji",
    "status",
    "date",
    "expand",
    "nestedExpand",
    "panel",
    "inlineCard",
];
const WRITABLE_MARKS: [&str; 5] = ["link", "code", "strong", "em", "strike"];

fn merged(node: &Value) -> bool {
    node["attrs"]["colspan"].as_u64().unwrap_or(1) > 1
        || node["attrs"]["rowspan"].as_u64().unwrap_or(1) > 1
}

/// What `markdown_to_adf` cannot write back, so rewriting the text would drop it from Jira.
pub fn has_unwritable_content(document: &Value) -> bool {
    let Some(ty) = document["type"].as_str() else {
        return false;
    };
    let kids = children(document);
    UNWRITABLE.contains(&ty)
        || matches!(ty, "blockCard" | "embedCard")
        || merged(document)
        // A table cell is written back as one paragraph.
        || (matches!(ty, "tableCell" | "tableHeader")
            && (kids.len() > 1
                || kids.iter().any(|c| c["type"] != "paragraph")
                || kids
                    .iter()
                    .any(|c| children(c).iter().any(|l| l["type"] == "hardBreak"))))
        // A checklist is written back flat, so one nested in another would be lost.
        || (ty == "taskList" && kids.iter().any(|c| c["type"] == "taskList"))
        || document["marks"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|m| !m["type"].as_str().is_some_and(|t| WRITABLE_MARKS.contains(&t)))
        || kids.into_iter().any(has_unwritable_content)
}

struct Frame {
    ty: &'static str,
    attrs: Option<Value>,
    content: Vec<Value>,
    implicit: bool,
}

struct Builder {
    stack: Vec<Frame>,
    marks: Vec<Value>,
    /// How deep inside a list item or quote: Jira takes only text, lists and code there.
    nested: usize,
    /// The table being read is written as a table: it is at the top, where Jira takes one.
    real_table: bool,
    in_table_head: bool,
}

impl Builder {
    fn push(&mut self, ty: &'static str, attrs: Option<Value>) {
        self.stack.push(Frame {
            ty,
            attrs,
            content: vec![],
            implicit: false,
        });
    }

    fn close_implicit(&mut self) {
        if self.stack.last().is_some_and(|f| f.implicit) {
            self.pop();
        }
    }

    fn pop(&mut self) {
        if let Some(f) = self.stack.pop() {
            let mut node = json!({ "type": f.ty });
            if let Some(a) = f.attrs {
                node["attrs"] = a;
            }
            if !f.content.is_empty() || f.ty == "paragraph" {
                node["content"] = Value::Array(f.content);
            }
            if let Some(parent) = self.stack.last_mut() {
                parent.content.push(node);
            }
        }
    }

    /// Inline content needs a paragraph; a tight list item has none of its own.
    fn ensure_paragraph(&mut self) {
        let needs = self
            .stack
            .last()
            .is_none_or(|f| !matches!(f.ty, "paragraph" | "heading" | "codeBlock"));
        if needs {
            self.push("paragraph", None);
            if let Some(f) = self.stack.last_mut() {
                f.implicit = true;
            }
        }
    }

    fn text(&mut self, value: &str, extra: Option<Value>) {
        if value.is_empty() {
            return;
        }
        self.ensure_paragraph();
        let mut marks: Vec<Value> = vec![];
        let code = extra.as_ref().is_some_and(|m| m["type"] == "code")
            || self.marks.iter().any(|m| m["type"] == "code");
        for m in self.marks.iter().chain(extra.as_ref()) {
            let ty = m["type"].clone();
            // Jira takes one mark of each type, and code beside nothing but a link.
            if marks.iter().any(|o| o["type"] == ty) {
                continue;
            }
            if code && ty != "code" && ty != "link" {
                continue;
            }
            marks.push(m.clone());
        }
        let mut node = json!({ "type": "text", "text": value });
        if !marks.is_empty() {
            node["marks"] = Value::Array(marks);
        }
        if let Some(f) = self.stack.last_mut() {
            f.content.push(node);
        }
    }

    fn raw(&mut self, node: Value) {
        self.ensure_paragraph();
        if let Some(f) = self.stack.last_mut() {
            f.content.push(node);
        }
    }
}

/// The markdown as an ADF document.
pub fn markdown_to_adf(markdown: &str) -> Value {
    let mut b = Builder {
        stack: vec![Frame {
            ty: "doc",
            attrs: Some(json!({ "version": 1 })),
            content: vec![],
            implicit: false,
        }],
        marks: vec![],
        nested: 0,
        real_table: false,
        in_table_head: false,
    };
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(markdown, options) {
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {
                    b.close_implicit();
                    b.push("paragraph", None);
                }
                Tag::Heading { level, .. } => {
                    b.close_implicit();
                    if b.nested > 0 {
                        b.push("paragraph", None);
                    } else {
                        let n = match level {
                            HeadingLevel::H1 => 1,
                            HeadingLevel::H2 => 2,
                            HeadingLevel::H3 => 3,
                            HeadingLevel::H4 => 4,
                            HeadingLevel::H5 => 5,
                            HeadingLevel::H6 => 6,
                        };
                        b.push("heading", Some(json!({ "level": n })));
                    }
                }
                Tag::CodeBlock(kind) => {
                    b.close_implicit();
                    let lang = match kind {
                        CodeBlockKind::Fenced(l) if !l.is_empty() => {
                            Some(json!({ "language": l.split_whitespace().next().unwrap_or("") }))
                        }
                        _ => None,
                    };
                    b.push("codeBlock", lang);
                }
                Tag::BlockQuote(_) => {
                    b.close_implicit();
                    // Jira takes a quote only at the top; nested it keeps its content.
                    b.push(
                        if b.nested > 0 {
                            "listItem_passthrough"
                        } else {
                            "blockquote"
                        },
                        None,
                    );
                    b.nested += 1;
                }
                Tag::List(start) => {
                    b.close_implicit();
                    match start {
                        Some(n) if n != 1 => b.push("orderedList", Some(json!({ "order": n }))),
                        Some(_) => b.push("orderedList", None),
                        None => b.push("bulletList", None),
                    }
                }
                Tag::Item => {
                    b.push("listItem", None);
                    b.nested += 1;
                }
                Tag::Emphasis => b.marks.push(json!({ "type": "em" })),
                Tag::Strong => b.marks.push(json!({ "type": "strong" })),
                Tag::Strikethrough => b.marks.push(json!({ "type": "strike" })),
                Tag::Link { dest_url, .. } => {
                    b.marks
                        .push(json!({ "type": "link", "attrs": { "href": dest_url.to_string() } }));
                }
                Tag::Image { dest_url, .. } => {
                    b.marks
                        .push(json!({ "type": "link", "attrs": { "href": dest_url.to_string() } }));
                }
                Tag::Table(_) => {
                    b.close_implicit();
                    // Jira takes a table only at the top; nested, its rows stay text lines.
                    b.real_table = b.nested == 0;
                    if b.real_table {
                        b.push(
                            "table",
                            Some(json!({ "isNumberColumnEnabled": false, "layout": "default" })),
                        );
                    } else {
                        b.push("paragraph", None);
                    }
                }
                Tag::TableHead if b.real_table => {
                    b.in_table_head = true;
                    b.push("tableRow", None);
                }
                Tag::TableRow if b.real_table => b.push("tableRow", None),
                Tag::TableCell if b.real_table => {
                    b.push(
                        if b.in_table_head {
                            "tableHeader"
                        } else {
                            "tableCell"
                        },
                        Some(json!({})),
                    );
                }
                _ => {}
            },
            Event::End(end) => match end {
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::CodeBlock => {
                    b.pop();
                }
                TagEnd::BlockQuote(_) => {
                    b.close_implicit();
                    b.nested = b.nested.saturating_sub(1);
                    b.pop_passthrough();
                }
                TagEnd::List(_) => {
                    b.close_implicit();
                    b.pop();
                }
                TagEnd::Item => {
                    b.close_implicit();
                    b.nested = b.nested.saturating_sub(1);
                    b.pop();
                }
                TagEnd::Emphasis
                | TagEnd::Strong
                | TagEnd::Strikethrough
                | TagEnd::Link
                | TagEnd::Image => {
                    b.marks.pop();
                }
                TagEnd::TableCell if b.real_table => {
                    // A cell holds a paragraph, even an empty one.
                    b.ensure_paragraph();
                    b.close_implicit();
                    b.pop();
                }
                TagEnd::TableHead if b.real_table => {
                    b.in_table_head = false;
                    b.pop();
                }
                TagEnd::TableRow if b.real_table => b.pop(),
                TagEnd::Table if b.real_table => {
                    b.real_table = false;
                    b.pop();
                }
                TagEnd::TableCell => b.text(" | ", None),
                TagEnd::TableRow | TagEnd::TableHead => {
                    b.raw(json!({ "type": "hardBreak" }));
                }
                TagEnd::Table => b.pop(),
                _ => {}
            },
            Event::Text(t) => b.text(&t, None),
            Event::Code(t) => b.text(&t, Some(json!({ "type": "code" }))),
            Event::Html(t) | Event::InlineHtml(t) => b.text(&t, None),
            Event::SoftBreak => b.text(" ", None),
            Event::HardBreak => b.raw(json!({ "type": "hardBreak" })),
            Event::Rule => {
                b.close_implicit();
                if b.nested == 0
                    && let Some(f) = b.stack.last_mut()
                {
                    f.content.push(json!({ "type": "rule" }));
                }
            }
            Event::TaskListMarker(done) => b.text(if done { "[x] " } else { "[ ] " }, None),
            _ => {}
        }
    }
    while b.stack.len() > 1 {
        b.pop();
    }
    let root = b.stack.pop().expect("doc frame");
    json!({ "version": 1, "type": "doc", "content": root.content })
}

impl Builder {
    /// A nested quote's frame is dissolved into its parent.
    fn pop_passthrough(&mut self) {
        if self
            .stack
            .last()
            .is_some_and(|f| f.ty == "listItem_passthrough")
        {
            if let Some(f) = self.stack.pop()
                && let Some(parent) = self.stack.last_mut()
            {
                parent.content.extend(f.content);
            }
        } else {
            self.pop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_round_trips_the_common_blocks() {
        let md = "# Title\n\nSome **bold** and `code` and [a link](https://example.com).\n\n- one\n- two\n\n```rust\nfn main() {}\n```";
        let adf = markdown_to_adf(md);
        assert_eq!(adf["type"], "doc");
        assert_eq!(adf["version"], 1);
        assert_eq!(adf["content"][0]["type"], "heading");
        assert_eq!(adf["content"][2]["type"], "bulletList");
        assert_eq!(
            adf["content"][2]["content"][0]["content"][0]["type"],
            "paragraph"
        );
        assert_eq!(adf["content"][3]["attrs"]["language"], "rust");
        let back = adf_to_markdown(&adf);
        assert!(back.contains("# Title"));
        assert!(back.contains("**bold**"));
        assert!(back.contains("[a link](https://example.com)"));
        assert!(back.contains("- one"));
        assert!(back.contains("```rust"));
    }

    #[test]
    fn a_markdown_table_is_written_as_a_table() {
        let md = "| a | b |\n| --- | --- |\n| **1** |  |\n| x | y |";
        let adf = markdown_to_adf(md);
        let table = &adf["content"][0];
        assert_eq!(table["type"], "table");
        let rows = table["content"].as_array().expect("rows");
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["content"][0]["type"], "tableHeader");
        assert_eq!(rows[1]["content"][0]["type"], "tableCell");
        assert_eq!(
            rows[1]["content"][0]["content"][0]["content"][0]["marks"][0]["type"],
            "strong"
        );
        // An empty cell still holds the paragraph Jira requires.
        assert_eq!(rows[1]["content"][1]["content"][0]["type"], "paragraph");
        let back = adf_to_markdown(&adf);
        assert!(back.contains("| a | b |"), "{back}");
        assert!(back.contains("| x | y |"), "{back}");
        assert!(!has_unwritable_content(&adf));
        // Inside a list Jira takes no table, so its rows stay lines of text.
        let nested = markdown_to_adf("- item\n\n  | a | b |\n  | - | - |\n  | 1 | 2 |");
        assert!(!nested.to_string().contains("\"table\""));
    }

    #[test]
    fn unwritable_content_is_named() {
        let with_media = json!({ "type": "doc", "content": [{ "type": "mediaSingle" }] });
        assert!(has_unwritable_content(&with_media));
        let plain = json!({ "type": "doc", "content": [{ "type": "paragraph", "content": [
            { "type": "text", "text": "hi", "marks": [{ "type": "strong" }] }
        ] }] });
        assert!(!has_unwritable_content(&plain));
        assert_eq!(adf_to_markdown(&json!("already text")), "already text");
        assert_eq!(adf_to_markdown(&Value::Null), "");
    }
}
