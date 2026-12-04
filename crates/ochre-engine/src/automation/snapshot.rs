//! The page snapshot an agent reads: an accessibility tree in the YAML-like text T3's Playwright
//! `ariaSnapshot({mode: "ai", boxes: true})` produces, built here from Chrome's
//! `Accessibility.getFullAXTree` and `DOMSnapshot.captureSnapshot`; plus the text rules around
//! it (data-URL stripping, masking of hidden values, the size bounds MCP applies).

use std::collections::HashMap;

use serde_json::{Value, json};

pub const MAX_VISIBLE_TEXT_LENGTH: usize = 20_000;
pub const MASKED_VALUE: &str = "••••••••";

/// What the DOM adds to an accessibility node: where it is, whether the pointer shows a hand
/// over it, and the address a link points at.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeExtra {
    pub cursor_pointer: bool,
    pub box_: Option<[i64; 4]>,
    pub href: Option<String>,
    pub focusable: bool,
}

/// The tree as text, and the node each `eN` ref names.
#[derive(Debug, Default)]
pub struct Tree {
    pub text: String,
    pub refs: HashMap<String, i64>,
}

#[derive(Debug)]
struct Node {
    role: String,
    name: String,
    value: String,
    props: HashMap<String, Value>,
    backend: Option<i64>,
    children: Vec<usize>,
    ignored: bool,
    frame_root: bool,
}

fn str_of(v: &Value) -> String {
    v["value"].as_str().map(str::to_owned).unwrap_or_else(|| {
        if v["value"].is_null() {
            String::new()
        } else {
            v["value"].to_string()
        }
    })
}

fn normalize(text: &str) -> String {
    text.replace(['\u{200b}', '\u{00ad}'], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn aria_role(raw: &str) -> String {
    match raw {
        "StaticText" => "text".into(),
        "RootWebArea" | "WebArea" => "document".into(),
        "GenericContainer" | "generic" | "none" | "presentation" | "Section" | "Pre" | "Canvas" => {
            "generic".into()
        }
        "Iframe" | "IframePresentational" => "iframe".into(),
        "LayoutTable" => "table".into(),
        "LayoutTableRow" => "row".into(),
        "LayoutTableCell" => "cell".into(),
        "DescriptionList" => "list".into(),
        "DescriptionListTerm" | "DescriptionListDetail" => "listitem".into(),
        "SvgRoot" | "Image" => "img".into(),
        "TextField" | "textField" => "textbox".into(),
        "PopUpButton" => "combobox".into(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => first.to_lowercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        }
    }
}

fn parse(nodes: &[Value]) -> (Vec<Node>, Vec<usize>) {
    let index: HashMap<&str, usize> = nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| n["nodeId"].as_str().map(|id| (id, i)))
        .collect();
    let mut parsed: Vec<Node> = nodes
        .iter()
        .map(|n| {
            let mut props = HashMap::new();
            for p in n["properties"].as_array().into_iter().flatten() {
                if let Some(name) = p["name"].as_str() {
                    props.insert(name.to_owned(), p["value"]["value"].clone());
                }
            }
            Node {
                role: aria_role(n["role"]["value"].as_str().unwrap_or("generic")),
                name: normalize(&str_of(&n["name"])),
                value: str_of(&n["value"]),
                props,
                backend: n["backendDOMNodeId"].as_i64(),
                children: n["childIds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c.as_str().and_then(|c| index.get(c).copied()))
                    .collect(),
                ignored: n["ignored"].as_bool().unwrap_or(false),
                frame_root: false,
            }
        })
        .collect();
    let child_of: std::collections::HashSet<usize> = parsed
        .iter()
        .flat_map(|n| n.children.iter().copied())
        .collect();
    let roots: Vec<usize> = (0..parsed.len())
        .filter(|i| !child_of.contains(i))
        .collect();
    // A document inside another is an iframe's content.
    let under_iframe: std::collections::HashSet<usize> = parsed
        .iter()
        .filter(|n| n.role == "iframe")
        .flat_map(|n| n.children.iter().copied())
        .collect();
    for (i, node) in parsed.iter_mut().enumerate() {
        if node.role == "document" && child_of.contains(&i) && !under_iframe.contains(&i) {
            node.frame_root = true;
        }
    }
    (parsed, roots)
}

struct Writer<'a> {
    nodes: &'a [Node],
    extras: &'a HashMap<i64, NodeExtra>,
    out: String,
    next_ref: u32,
    refs: HashMap<String, i64>,
}

/// Text nodes under a node, when that is all it has.
fn only_text(nodes: &[Node], idx: usize) -> Option<String> {
    let mut texts = Vec::new();
    for &c in &nodes[idx].children {
        let child = &nodes[c];
        if child.role == "text" || child.role == "inlineTextBox" || child.role == "lineBreak" {
            if child.role == "text" {
                texts.push(child.name.clone());
            }
        } else if child.ignored && child.children.is_empty() {
        } else {
            return None;
        }
    }
    Some(texts.join(" ")).filter(|t| !t.is_empty())
}

fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl Writer<'_> {
    fn extra(&self, idx: usize) -> Option<&NodeExtra> {
        self.nodes[idx].backend.and_then(|b| self.extras.get(&b))
    }

    /// Whether the node stays in the tree as a line of its own.
    fn keeps(&self, idx: usize) -> bool {
        let node = &self.nodes[idx];
        match node.role.as_str() {
            // A wrapper stays when something can be done to it or it holds text of its own.
            "generic" => {
                !node.name.is_empty()
                    || self
                        .extra(idx)
                        .is_some_and(|e| e.cursor_pointer || e.focusable)
                    || (node.backend.is_some() && only_text(self.nodes, idx).is_some())
            }
            "inlineTextBox" | "lineBreak" | "menuListPopup" | "labelText" => false,
            _ => true,
        }
    }

    fn write(&mut self, idx: usize, depth: usize) {
        let node = &self.nodes[idx];
        if node.ignored && node.role != "document" {
            for &c in &node.children {
                self.write(c, depth);
            }
            return;
        }
        match node.role.as_str() {
            "text" => {
                if !node.name.is_empty() {
                    self.line(depth, format!("- text: {}", yaml_value(&node.name)));
                }
                return;
            }
            "inlineTextBox" | "lineBreak" => return,
            _ => {}
        }
        if node.role == "document" && !node.frame_root {
            for &c in &node.children {
                self.write(c, depth);
            }
            return;
        }
        if !self.keeps(idx) {
            for &c in &node.children {
                self.write(c, depth);
            }
            return;
        }
        let role = if node.frame_root {
            "iframe"
        } else {
            &node.role
        };
        let mut head = format!("- {role}");
        if !node.name.is_empty() && !node.frame_root {
            head.push(' ');
            head.push_str(&quote(&node.name));
        }
        let prop = |k: &str| node.props.get(k);
        if prop("focused").and_then(Value::as_bool) == Some(true) {
            head.push_str(" [active]");
        }
        match prop("checked").and_then(Value::as_str) {
            Some("true") => head.push_str(" [checked]"),
            Some("mixed") => head.push_str(" [checked=mixed]"),
            _ => {}
        }
        if prop("disabled").and_then(Value::as_bool) == Some(true) {
            head.push_str(" [disabled]");
        }
        if prop("expanded").and_then(Value::as_bool) == Some(true) {
            head.push_str(" [expanded]");
        }
        if let Some(level) = prop("level").and_then(Value::as_i64) {
            head.push_str(&format!(" [level={level}]"));
        }
        match prop("pressed").and_then(Value::as_str) {
            Some("true") => head.push_str(" [pressed]"),
            Some("mixed") => head.push_str(" [pressed=mixed]"),
            _ => {}
        }
        if prop("selected").and_then(Value::as_bool) == Some(true) {
            head.push_str(" [selected]");
        }
        if let Some(backend) = node.backend {
            self.next_ref += 1;
            let r = format!("e{}", self.next_ref);
            self.refs.insert(r.clone(), backend);
            head.push_str(&format!(" [ref={r}]"));
        }
        let extra = self.extra(idx).cloned().unwrap_or_default();
        if extra.cursor_pointer {
            head.push_str(" [cursor=pointer]");
        }
        if let Some([x, y, w, h]) = extra.box_ {
            head.push_str(&format!(" [box={x},{y},{w},{h}]"));
        }
        let node = &self.nodes[idx];
        // A field's text is its value; only its options are lines of their own.
        let value_role = matches!(
            node.role.as_str(),
            "textbox" | "combobox" | "searchbox" | "spinbutton" | "slider"
        );
        let (children, inline, has_children): (Vec<usize>, Option<String>, bool) = if value_role {
            let options = option_nodes(self.nodes, idx);
            let has = !options.is_empty();
            (options, None, has)
        } else {
            (
                node.children.clone(),
                if node.frame_root {
                    None
                } else {
                    only_text(self.nodes, idx)
                },
                !(inline_only(self.nodes, idx) || node.children.is_empty()),
            )
        };
        let value = (value_role && !has_children)
            .then(|| {
                if node.value.is_empty() {
                    descendant_text(self.nodes, idx)
                } else {
                    node.value.clone()
                }
            })
            .filter(|v| !v.is_empty());
        let same_as_name = inline.as_deref() == Some(node.name.as_str());
        let tail = value.or_else(|| inline.filter(|_| !same_as_name));
        let link = (node.role == "link").then(|| extra.href.clone()).flatten();
        match (&tail, &link, has_children) {
            (Some(t), None, false) => {
                self.line(depth, format!("{head}: {}", yaml_value(t)));
            }
            (None, None, false) => self.line(depth, head),
            _ => {
                self.line(depth, format!("{head}:"));
                if let Some(t) = tail {
                    self.line(depth + 1, format!("- text: {}", yaml_value(&t)));
                }
                if let Some(href) = link {
                    self.line(depth + 1, format!("- /url: {href}"));
                }
                if has_children {
                    for c in children {
                        self.write(c, depth + 1);
                    }
                }
            }
        }
    }

    fn line(&mut self, depth: usize, text: String) {
        for _ in 0..depth {
            self.out.push_str("  ");
        }
        self.out.push_str(&text);
        self.out.push('\n');
    }
}

/// The options under a field, through the popups and wrappers between.
fn option_nodes(nodes: &[Node], idx: usize) -> Vec<usize> {
    let mut found = Vec::new();
    for &c in &nodes[idx].children {
        match nodes[c].role.as_str() {
            "option" => found.push(c),
            "menuListPopup" | "listbox" | "generic" | "none" => {
                found.extend(option_nodes(nodes, c))
            }
            _ if nodes[c].ignored => found.extend(option_nodes(nodes, c)),
            _ => {}
        }
    }
    found
}

/// The text under a node, joined.
fn descendant_text(nodes: &[Node], idx: usize) -> String {
    let mut out = String::new();
    for &c in &nodes[idx].children {
        if nodes[c].role == "text" {
            out.push_str(&nodes[c].name);
        } else if nodes[c].role != "inlineTextBox" {
            out.push_str(&descendant_text(nodes, c));
        }
    }
    out
}

/// Whether the node's children are all text, which its own line already carries.
fn inline_only(nodes: &[Node], idx: usize) -> bool {
    nodes[idx].children.iter().all(|&c| {
        matches!(
            nodes[c].role.as_str(),
            "text" | "inlineTextBox" | "lineBreak"
        ) || (nodes[c].ignored && nodes[c].children.is_empty())
    })
}

/// A YAML scalar the way Playwright prints it: bare unless it would read as something else.
fn yaml_value(text: &str) -> String {
    let special = text.is_empty()
        || text.starts_with(|c: char| "-?:,[]{}#&*!|>'\"%@`".contains(c) || c.is_whitespace())
        || text.contains(": ")
        || text.contains(" #")
        || text.ends_with(':')
        || text.ends_with(char::is_whitespace);
    if special {
        quote(text)
    } else {
        text.to_owned()
    }
}

/// The tree text for `nodes` (the result's `nodes` of `Accessibility.getFullAXTree`).
pub fn format_tree(nodes: &[Value], extras: &HashMap<i64, NodeExtra>) -> Tree {
    let (parsed, roots) = parse(nodes);
    let mut writer = Writer {
        nodes: &parsed,
        extras,
        out: String::new(),
        next_ref: 0,
        refs: HashMap::new(),
    };
    for root in roots {
        writer.write(root, 0);
    }
    Tree {
        text: writer.out,
        refs: writer.refs,
    }
}

/// `DOMSnapshot.captureSnapshot` (with `cursor` computed style and DOM rects) as extras by
/// backend node id. Boxes are relative to the viewport, as the tree's `box=` is.
pub fn extras_from_dom_snapshot(snapshot: &Value, base_url: &str) -> HashMap<i64, NodeExtra> {
    let strings: Vec<&str> = snapshot["strings"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| s.as_str().unwrap_or_default())
        .collect();
    let s = |i: &Value| i.as_i64().and_then(|i| strings.get(i as usize).copied());
    let mut out: HashMap<i64, NodeExtra> = HashMap::new();
    let base = url::Url::parse(base_url).ok();
    for doc in snapshot["documents"].as_array().into_iter().flatten() {
        let (sx, sy) = (
            doc["scrollOffsetX"].as_f64().unwrap_or(0.0),
            doc["scrollOffsetY"].as_f64().unwrap_or(0.0),
        );
        let backend = &doc["nodes"]["backendNodeId"];
        let attrs = &doc["nodes"]["attributes"];
        for (node_index, id) in backend.as_array().into_iter().flatten().enumerate() {
            let Some(id) = id.as_i64() else { continue };
            let entry = out.entry(id).or_default();
            let pairs = attrs[node_index].as_array().cloned().unwrap_or_default();
            for pair in pairs.chunks(2) {
                if let [name, value] = pair
                    && s(name) == Some("href")
                    && let Some(href) = s(value)
                {
                    entry.href = Some(match base.as_ref().and_then(|b| b.join(href).ok()) {
                        Some(abs) => abs.to_string(),
                        None => href.to_owned(),
                    });
                }
                if let [name, _] = pair
                    && s(name) == Some("tabindex")
                {
                    entry.focusable = true;
                }
            }
        }
        let layout = &doc["layout"];
        let node_index = layout["nodeIndex"].as_array().cloned().unwrap_or_default();
        for (i, node) in node_index.iter().enumerate() {
            let Some(node) = node.as_u64() else { continue };
            let Some(id) = backend[node as usize].as_i64() else {
                continue;
            };
            let entry = out.entry(id).or_default();
            if let Some(b) = layout["bounds"][i].as_array()
                && b.len() == 4
            {
                let f = |k: usize| b[k].as_f64().unwrap_or(0.0);
                entry.box_ = Some([
                    (f(0) - sx).round() as i64,
                    (f(1) - sy).round() as i64,
                    f(2).round() as i64,
                    f(3).round() as i64,
                ]);
            }
            let style = layout["styles"][i].as_array().cloned().unwrap_or_default();
            if style.first().and_then(&s) == Some("pointer") {
                entry.cursor_pointer = true;
            }
        }
    }
    out
}

// --- text rules ----------------------------------------------------------------------------

/// A `data:` URL carries its content, which can be a whole file; only its media type stays
/// (T3's `withoutDataPayload`).
pub fn without_data_payload(url: &str) -> String {
    let stripped: String = url
        .trim_start_matches(['"', '\''])
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    let value = stripped.trim_start_matches(|c: char| c <= ' ');
    let lower = value.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("data:") else {
        return url.to_owned();
    };
    let ty: String = rest
        .chars()
        .take_while(|c| *c != ',' && *c != ';')
        .collect::<String>()
        .trim()
        .to_owned();
    let valid = ty.len() <= 129
        && ty.split_once('/').is_some_and(|(a, b)| {
            let ok = |s: &str| {
                !s.is_empty()
                    && s.len() <= 64
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
            };
            ok(a) && ok(b)
        });
    format!("data:{},…", if valid { ty } else { String::new() })
}

/// The tree with every `/url:` value stripped of data payloads.
pub fn without_tree_data_payloads(tree: &str) -> String {
    tree.split('\n')
        .map(|line| {
            let trimmed = line.trim_start();
            match trimmed.strip_prefix("- /url: ") {
                Some(url) => {
                    let indent = &line[..line.len() - trimmed.len()];
                    format!("{indent}- /url: {}", without_data_payload(url))
                }
                None => line.to_owned(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Cuts at `max` characters (not bytes).
pub fn cut_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// Replaces every occurrence of a hidden value (a password's) with dots, longest first;
/// short values only as whole words so they cannot mask unrelated text.
pub fn mask_values(text: &str, values: &[String]) -> String {
    let mut sorted: Vec<&String> = values.iter().filter(|v| !v.trim().is_empty()).collect();
    sorted.sort_by_key(|v| std::cmp::Reverse(v.len()));
    let mut out = text.to_owned();
    for value in sorted {
        if value.chars().count() < 4 {
            out = replace_words(&out, value);
        } else {
            out = out.replace(value.as_str(), MASKED_VALUE);
        }
    }
    out
}

fn replace_words(text: &str, word: &str) -> String {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(word) {
        let before = rest[..at].chars().next_back();
        let after = rest[at + word.len()..].chars().next();
        out.push_str(&rest[..at]);
        if before.is_none_or(|c| !is_word(c)) && after.is_none_or(|c| !is_word(c)) {
            out.push_str(MASKED_VALUE);
        } else {
            out.push_str(word);
        }
        rest = &rest[at + word.len()..];
    }
    out.push_str(rest);
    out
}

/// A PNG's size from its header, base64-encoded.
pub fn png_size(base64: &str) -> Option<(u32, u32)> {
    use base64::Engine;
    let head = base64::engine::general_purpose::STANDARD
        .decode(&base64[..base64.len().min(48) / 4 * 4])
        .ok()?;
    if head.len() < 24 {
        return None;
    }
    let be = |at: usize| u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
    Some((be(16), be(20)))
}

/// A JPEG's size from its frame header, base64-encoded.
pub fn jpeg_size(base64: &str) -> Option<(u32, u32)> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64)
        .ok()?;
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
        return None;
    }
    let mut at = 2;
    while at < bytes.len() {
        if bytes[at] != 0xff {
            return None;
        }
        at += 1;
        while bytes.get(at) == Some(&0xff) {
            at += 1;
        }
        let marker = *bytes.get(at)?;
        at += 1;
        if marker == 0xd9 || marker == 0xda {
            break;
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        if at + 2 > bytes.len() {
            break;
        }
        let length = u16::from_be_bytes([bytes[at], bytes[at + 1]]) as usize;
        if length < 2 || at + length > bytes.len() {
            break;
        }
        if (0xc0..=0xcf).contains(&marker) && ![0xc4, 0xc8, 0xcc].contains(&marker) {
            if length < 7 {
                break;
            }
            let h = u16::from_be_bytes([bytes[at + 3], bytes[at + 4]]);
            let w = u16::from_be_bytes([bytes[at + 5], bytes[at + 6]]);
            return (w > 0 && h > 0).then_some((u32::from(w), u32::from(h)));
        }
        at += length;
    }
    None
}

// --- what MCP hands the model ----------------------------------------------------------------

pub const MAX_SNAPSHOT_TEXT_BYTES: usize = 20_000;
const MAX_VISIBLE: usize = 8_000;
const FLOOR: usize = 2_000;
const MAX_LOG_ENTRIES: usize = 40;
const MAX_LOG_TEXT: usize = 500;
pub const MAX_IDENTIFIER: usize = 2_048;

/// T3's `cutText`: a cut text ends in an ellipsis and never in half a surrogate pair.
pub fn cut_text(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    format!("{}…", cut_chars(text, max))
}

fn halve(chars: usize) -> usize {
    if chars > FLOOR {
        FLOOR.max(chars / 2)
    } else {
        chars / 2
    }
}

fn cut_entry_strings(entry: &Value) -> Value {
    match entry {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        match v {
                            Value::String(s) => Value::String(cut_text(s, MAX_LOG_TEXT)),
                            other => other.clone(),
                        },
                    )
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

/// T3's `boundSnapshotMetadata`: the snapshot as JSON text within a byte ceiling, logs shed
/// first (oldest first), then page text and the tree; and what was left out.
pub fn bound_snapshot(metadata: &Value) -> (Value, String, Vec<String>) {
    let mut omitted = Vec::new();
    let mut base = metadata.clone();
    let tree = base
        .as_object_mut()
        .and_then(|m| m.remove("accessibilityTree"));
    let tree = tree.as_ref().and_then(Value::as_str).map(str::to_owned);
    let visible = base["visibleText"].as_str().unwrap_or_default().to_owned();
    let url = base["url"].as_str().unwrap_or_default().to_owned();
    let title = base["title"].as_str().unwrap_or_default().to_owned();
    if url.chars().count() > MAX_IDENTIFIER || title.chars().count() > MAX_IDENTIFIER {
        omitted.push(format!("url or title after {MAX_IDENTIFIER} characters"));
    }
    let mut lists: Vec<(&str, Vec<Value>, usize)> = Vec::new();
    for (key, label) in [
        ("actionTimeline", "action timeline entries"),
        ("networkEntries", "network entries"),
        ("consoleEntries", "console entries"),
    ] {
        let all = base[key].as_array().cloned().unwrap_or_default();
        if all.len() > MAX_LOG_ENTRIES {
            omitted.push(format!("{} older {label}", all.len() - MAX_LOG_ENTRIES));
        }
        let kept: Vec<Value> = all[all.len().saturating_sub(MAX_LOG_ENTRIES)..].to_vec();
        if kept.iter().any(|e| {
            e.as_object().is_some_and(|m| {
                m.values()
                    .any(|v| v.as_str().is_some_and(|s| s.chars().count() > MAX_LOG_TEXT))
            })
        }) {
            omitted.push(format!("{label} text after {MAX_LOG_TEXT} characters"));
        }
        lists.push((key, kept.iter().map(cut_entry_strings).collect(), all.len()));
    }
    let mut dropped = [0usize; 3];
    let mut visible_chars = visible.chars().count().min(MAX_VISIBLE);
    let mut tree_chars = tree.as_deref().map_or(0, |t| t.chars().count().min(20_000));
    let build = |lists: &[(&str, Vec<Value>, usize)], visible_chars: usize, tree_chars: usize| {
        let mut value = base.clone();
        value["url"] = json!(cut_text(&url, MAX_IDENTIFIER));
        value["title"] = json!(cut_text(&title, MAX_IDENTIFIER));
        if let Some(tree) = &tree {
            value["accessibilityTree"] = json!(cut_text(tree, tree_chars));
        }
        value["visibleText"] = json!(cut_text(&visible, visible_chars));
        for (key, entries, _) in lists {
            value[*key] = Value::Array(entries.clone());
        }
        value
    };
    let mut value = build(&lists, visible_chars, tree_chars);
    let mut text = value.to_string();
    while text.len() > MAX_SNAPSHOT_TEXT_BYTES {
        let shed = lists.iter().position(|(_, e, _)| !e.is_empty());
        if let Some(i) = shed {
            let keep = lists[i].1.len() / 2;
            dropped[i] += lists[i].1.len() - keep;
            let len = lists[i].1.len();
            lists[i].1 = lists[i].1[len - keep..].to_vec();
        } else if visible_chars > FLOOR {
            visible_chars = halve(visible_chars);
        } else if tree_chars > FLOOR {
            tree_chars = halve(tree_chars);
        } else if visible_chars > 0 {
            visible_chars = halve(visible_chars);
        } else if tree_chars > 0 {
            tree_chars = halve(tree_chars);
        } else {
            break;
        }
        value = build(&lists, visible_chars, tree_chars);
        text = value.to_string();
    }
    if visible_chars < visible.chars().count() {
        omitted.push(format!(
            "visibleText after {visible_chars} characters (use preview_evaluate for more)"
        ));
    }
    if let Some(tree) = &tree
        && tree_chars < tree.chars().count()
    {
        omitted.push(format!("accessibilityTree after {tree_chars} characters"));
    }
    for (i, (key, _, total)) in lists.iter().enumerate() {
        if dropped[i] > 0 {
            omitted.push(format!(
                "{} of {} {key}",
                dropped[i],
                total.min(&MAX_LOG_ENTRIES)
            ));
        }
    }
    (value, text, omitted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ax(id: &str, role: &str, name: &str, backend: Option<i64>, children: &[&str]) -> Value {
        let mut n = json!({
            "nodeId": id,
            "ignored": false,
            "role": {"type": "role", "value": role},
            "name": {"type": "computedString", "value": name},
            "childIds": children,
        });
        if let Some(b) = backend {
            n["backendDOMNodeId"] = json!(b);
        }
        n
    }

    fn fixture() -> Vec<Value> {
        let mut heading = ax("3", "heading", "Sign in", Some(13), &["10"]);
        heading["properties"] =
            json!([{"name": "level", "value": {"type": "integer", "value": 2}}]);
        let mut email = ax("4", "textbox", "Email", Some(14), &["13"]);
        email["value"] = json!({"type": "string", "value": "me@example.com"});
        email["properties"] =
            json!([{"name": "focused", "value": {"type": "booleanOrUndefined", "value": true}}]);
        let mut remember = ax("5", "checkbox", "Remember me", Some(15), &[]);
        remember["properties"] =
            json!([{"name": "checked", "value": {"type": "tristate", "value": "true"}}]);
        vec![
            ax("1", "RootWebArea", "Login", Some(11), &["2"]),
            ax(
                "2",
                "generic",
                "",
                Some(12),
                &["3", "4", "5", "6", "8", "11"],
            ),
            heading,
            email,
            remember,
            ax("6", "button", "Submit", Some(16), &["7"]),
            ax("7", "StaticText", "Submit", None, &[]),
            ax("8", "link", "Forgot password?", Some(18), &["9"]),
            ax("9", "StaticText", "Forgot password?", None, &[]),
            ax("10", "StaticText", "Sign in", None, &[]),
            ax("11", "paragraph", "", Some(20), &["12"]),
            ax(
                "12",
                "StaticText",
                "Welcome back: please sign in",
                None,
                &[],
            ),
            ax("13", "generic", "", Some(24), &["14"]),
            ax("14", "StaticText", "me@example.com", None, &[]),
        ]
    }

    fn extras() -> HashMap<i64, NodeExtra> {
        HashMap::from([
            (
                16,
                NodeExtra {
                    cursor_pointer: true,
                    box_: Some([10, 120, 80, 32]),
                    ..NodeExtra::default()
                },
            ),
            (
                18,
                NodeExtra {
                    href: Some("https://example.com/reset".into()),
                    ..NodeExtra::default()
                },
            ),
        ])
    }

    #[test]
    fn the_tree_reads_as_playwrights_ai_snapshot() {
        let tree = format_tree(&fixture(), &extras());
        let expected = "\
- heading \"Sign in\" [level=2] [ref=e1]
- textbox \"Email\" [active] [ref=e2]: me@example.com
- checkbox \"Remember me\" [checked] [ref=e3]
- button \"Submit\" [ref=e4] [cursor=pointer] [box=10,120,80,32]
- link \"Forgot password?\" [ref=e5]:
  - /url: https://example.com/reset
- paragraph [ref=e6]: \"Welcome back: please sign in\"
";
        assert_eq!(tree.text, expected);
        assert_eq!(tree.refs["e4"], 16);
        assert_eq!(tree.refs.len(), 6);
    }

    #[test]
    fn a_select_lists_its_options_and_not_its_shown_value() {
        let mut green = ax("5", "option", "Green", Some(5), &[]);
        green["properties"] = json!([{"name": "selected", "value": {"value": true}}]);
        let mut combo = ax("2", "combobox", "Color", Some(2), &["3", "7"]);
        combo["value"] = json!({"value": "Green"});
        let nodes = vec![
            ax("1", "RootWebArea", "Page", Some(1), &["2"]),
            combo,
            ax("3", "MenuListPopup", "", None, &["4"]),
            ax("4", "none", "", None, &["6", "5"]),
            green,
            ax("6", "option", "Red", Some(6), &[]),
            ax("7", "StaticText", "Green", None, &[]),
        ];
        let tree = format_tree(&nodes, &HashMap::new());
        assert_eq!(
            tree.text,
            "- combobox \"Color\" [ref=e1]:\n  - option \"Red\" [ref=e2]\n  - option \"Green\" [selected] [ref=e3]\n"
        );
    }

    #[test]
    fn a_nested_document_is_an_iframe() {
        let nodes = vec![
            ax("1", "RootWebArea", "Outer", Some(1), &["2"]),
            ax("2", "Iframe", "", Some(2), &["3"]),
            ax("3", "RootWebArea", "Inner", Some(3), &["4"]),
            ax("4", "button", "Pay", Some(4), &[]),
        ];
        let tree = format_tree(&nodes, &HashMap::new());
        assert_eq!(
            tree.text,
            "- iframe [ref=e1]:\n  - button \"Pay\" [ref=e2]\n"
        );
    }

    #[test]
    fn data_urls_keep_only_their_media_type() {
        assert_eq!(
            without_data_payload("data:image/png;base64,AAAA"),
            "data:image/png,…"
        );
        assert_eq!(without_data_payload("data:weird type,xyz"), "data:,…");
        assert_eq!(without_data_payload("https://a.test/x"), "https://a.test/x");
        assert_eq!(
            without_tree_data_payloads("  - /url: data:text/html,<b>hi</b>\n  - /url: /ok"),
            "  - /url: data:text/html,…\n  - /url: /ok"
        );
    }

    #[test]
    fn hidden_values_are_masked_and_short_ones_only_as_words() {
        let values = vec!["hunter2".to_owned(), "ab".to_owned()];
        assert_eq!(
            mask_values("pw hunter2 and ab, cab ab", &values),
            format!("pw {MASKED_VALUE} and {MASKED_VALUE}, cab {MASKED_VALUE}")
        );
    }

    #[test]
    fn png_and_jpeg_sizes_come_from_their_headers() {
        use base64::Engine;
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13];
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&640u32.to_be_bytes());
        png.extend_from_slice(&480u32.to_be_bytes());
        let png64 = base64::engine::general_purpose::STANDARD.encode(&png);
        assert_eq!(png_size(&png64), Some((640, 480)));
        let jpeg = [
            0xff, 0xd8, 0xff, 0xc0, 0x00, 0x0b, 0x08, 0x01, 0xe0, 0x02, 0x80, 0x01, 0x01, 0x11,
            0x00,
        ];
        let jpeg64 = base64::engine::general_purpose::STANDARD.encode(jpeg);
        assert_eq!(jpeg_size(&jpeg64), Some((640, 480)));
    }

    #[test]
    fn a_snapshot_over_the_ceiling_sheds_logs_first_then_text() {
        let entries: Vec<Value> = (0..60)
            .map(|i| json!({"level": "log", "text": "x".repeat(400), "timestamp": i.to_string()}))
            .collect();
        let snapshot = json!({
            "url": "https://a.test/",
            "title": "t",
            "visibleText": "v".repeat(9_000),
            "accessibilityTree": "- generic\n".repeat(1_000),
            "consoleEntries": entries,
            "networkEntries": [],
            "actionTimeline": [],
        });
        let (value, text, omitted) = bound_snapshot(&snapshot);
        assert!(text.len() <= MAX_SNAPSHOT_TEXT_BYTES);
        assert!(omitted.iter().any(|o| o.contains("older console entries")));
        assert!(
            value["consoleEntries"]
                .as_array()
                .is_some_and(|a| a.len() < 40),
            "logs shed before the page text"
        );
    }

    #[test]
    fn dom_snapshot_extras_give_boxes_cursor_and_links() {
        let snap = json!({
            "strings": ["pointer", "href", "/x", "tabindex", "0"],
            "documents": [{
                "scrollOffsetX": 0.0, "scrollOffsetY": 100.0,
                "nodes": {"backendNodeId": [7, 8], "attributes": [[1, 2], []]},
                "layout": {"nodeIndex": [1], "bounds": [[10.0, 150.0, 40.0, 20.0]], "styles": [[0]]},
            }],
        });
        let extras = extras_from_dom_snapshot(&snap, "https://a.test/dir/page");
        assert_eq!(extras[&7].href.as_deref(), Some("https://a.test/x"));
        assert_eq!(extras[&8].box_, Some([10, 50, 40, 20]));
        assert!(extras[&8].cursor_pointer);
    }
}
