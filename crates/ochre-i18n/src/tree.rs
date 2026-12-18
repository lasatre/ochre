//! T3's message trees (General Translation 12).
//!
//! T3's catalogs hold each message as a tree and key it by a hash of that tree: plain text is a
//! string, a message with values is an array of text and nodes (`["Thread on ", ["machine"]]`),
//! a plural or select is `["count", "plural", {"one": ..., "other": ...}]` and `#` is `0`. The
//! key is the first 16 hex characters of the SHA-256 of the compact JSON of
//! `{context?, dataFormat, source}` with sorted keys, `dataFormat` being `MESSAGE_TREE` for `gt()`
//! text and `JSX` for the plain text of a `<T>`.
//!
//! Ochre writes its messages as ICU strings and keeps its own catalog keys (`key.rs`). This module
//! turns an ICU message into the tree T3 would have built from it, to find T3's key for it, and
//! turns T3's translated tree back into an ICU message for the catalog.

use std::collections::HashMap;

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::icu::{Node, Selector, parse};
use crate::key::Format;

/// The order the branches of each plural or select argument have in the Ochre source, by
/// argument name. A select keeps it, as the catalogs T3 had before kept the source's order; a
/// plural is written in CLDR order.
pub type Hints = HashMap<String, Vec<String>>;

/// The tree of an ICU `message` and the branch order it uses. `None` when it does not parse or
/// uses an `offset`, which T3's trees do not carry.
pub fn icu_tree(message: &str) -> Option<(Value, Hints)> {
    let nodes = parse(message)?;
    let mut hints = Hints::new();
    let tree = nodes_tree(&nodes, &mut hints)?;
    Some((tree, hints))
}

fn nodes_tree(nodes: &[Node], hints: &mut Hints) -> Option<Value> {
    let mut items = Vec::new();
    let mut text = String::new();
    let mut has_node = false;
    fn flush(text: &mut String, items: &mut Vec<Value>) {
        if !text.is_empty() {
            items.push(Value::String(std::mem::take(text)));
        }
    }
    for node in nodes {
        match node {
            Node::Literal(literal) => text.push_str(literal),
            Node::Arg(name) => {
                flush(&mut text, &mut items);
                items.push(Value::Array(vec![Value::String(name.clone())]));
                has_node = true;
            }
            Node::Pound => {
                flush(&mut text, &mut items);
                items.push(Value::from(0));
                has_node = true;
            }
            Node::Plural {
                name,
                ordinal,
                offset,
                branches,
            } => {
                if *offset != 0.0 {
                    return None;
                }
                let mut map = Map::new();
                let mut order = Vec::new();
                for (selector, body) in branches {
                    let key = match selector {
                        Selector::Exact(n) => format!("={n}"),
                        Selector::Category(category) => category.clone(),
                    };
                    order.push(key.clone());
                    map.insert(key, nodes_tree(body, hints)?);
                }
                hints.entry(name.clone()).or_insert(order);
                let kind = if *ordinal { "selectordinal" } else { "plural" };
                flush(&mut text, &mut items);
                items.push(Value::Array(vec![
                    Value::String(name.clone()),
                    Value::String(kind.to_owned()),
                    Value::Object(map),
                ]));
                has_node = true;
            }
            Node::Select { name, branches } => {
                let mut map = Map::new();
                let mut order = Vec::new();
                for (key, body) in branches {
                    order.push(key.clone());
                    map.insert(key.clone(), nodes_tree(body, hints)?);
                }
                hints.entry(name.clone()).or_insert(order);
                flush(&mut text, &mut items);
                items.push(Value::Array(vec![
                    Value::String(name.clone()),
                    Value::String("select".to_owned()),
                    Value::Object(map),
                ]));
                has_node = true;
            }
        }
    }
    if !has_node {
        return Some(Value::String(text));
    }
    flush(&mut text, &mut items);
    Some(Value::Array(items))
}

/// JSON with object keys sorted and no spaces: `stableStringify` of `generaltranslation`.
fn stable(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
            out.push('{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                stable(item, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                stable(item, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// T3's catalog key of a `tree` with the optional `$context`, as 16 lowercase hex characters.
pub fn tree_key(tree: &Value, context: Option<&str>, format: Format) -> String {
    let mut data = Map::new();
    data.insert("source".to_owned(), tree.clone());
    if let Some(context) = context.filter(|c| !c.is_empty()) {
        data.insert("context".to_owned(), Value::String(context.to_owned()));
    }
    let data_format = match format {
        Format::Icu => "MESSAGE_TREE",
        Format::Jsx => "JSX",
    };
    data.insert(
        "dataFormat".to_owned(),
        Value::String(data_format.to_owned()),
    );
    let mut json = String::new();
    stable(&Value::Object(data), &mut json);
    let digest = Sha256::digest(json.as_bytes());
    digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Where a branch goes when the Ochre source does not order it: exact counts, then the plural
/// categories in CLDR order, other names, `other`.
fn branch_rank(key: &str) -> u8 {
    match key {
        _ if key.starts_with('=') => 0,
        "zero" => 1,
        "one" => 2,
        "two" => 3,
        "few" => 4,
        "many" => 5,
        "other" => 99,
        _ => 50,
    }
}

fn ordered_keys<'a>(map: &'a Map<String, Value>, hint: Option<&Vec<String>>) -> Vec<&'a String> {
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort_by_key(|key| {
        let hinted = hint
            .and_then(|order| order.iter().position(|k| k == *key))
            .unwrap_or(usize::MAX);
        (hinted, branch_rank(key), (*key).clone())
    });
    keys
}

/// Text as ICU: an apostrophe that would start a quote is doubled and the characters that
/// start an argument are quoted. `followed` says the next character of the message is `{` or `}`
/// and `after_node` that an argument just ended: T3's catalogs double an apostrophe there too.
fn escape(text: &str, in_plural: bool, after_node: bool, followed: bool) -> String {
    let special = |c: char| matches!(c, '{' | '}') || (in_plural && c == '#');
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 4);
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        if special(c) {
            out.push('\'');
            while index < chars.len() && special(chars[index]) {
                out.push(chars[index]);
                index += 1;
            }
            out.push('\'');
            continue;
        }
        if c == '\'' {
            let next = chars.get(index + 1).copied();
            let starts = (index == 0 && after_node)
                || match next {
                    Some(next) => matches!(next, '<' | '>') || special(next),
                    None => followed,
                };
            out.push_str(if starts { "''" } else { "'" });
        } else {
            out.push(c);
        }
        index += 1;
    }
    out
}

/// A T3 message tree as ICU. `None` for a tree that holds markup (the `{t, i, c}` elements of a
/// `<T>` with tags), which an Ochre message cannot be.
pub fn to_icu(value: &Value, hints: &Hints) -> Option<String> {
    let mut out = String::new();
    write(value, hints, false, false, &mut out)?;
    Some(out)
}

fn write(
    value: &Value,
    hints: &Hints,
    in_plural: bool,
    nested: bool,
    out: &mut String,
) -> Option<()> {
    match value {
        Value::String(text) => out.push_str(&escape(text, in_plural, false, nested)),
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                match item {
                    Value::String(text) => {
                        let followed = items
                            .get(index + 1)
                            .map_or(nested, |next| !next.is_string());
                        let after_node = index > 0 && !items[index - 1].is_string();
                        out.push_str(&escape(text, in_plural, after_node, followed));
                    }
                    Value::Number(_) => out.push('#'),
                    Value::Array(node) => write_node(node, hints, in_plural, out)?,
                    _ => return None,
                }
            }
        }
        _ => return None,
    }
    Some(())
}

fn write_node(node: &[Value], hints: &Hints, in_plural: bool, out: &mut String) -> Option<()> {
    let name = node.first()?.as_str()?;
    match node.len() {
        1 => {
            out.push('{');
            out.push_str(name);
            out.push('}');
        }
        3 => {
            let kind = node[1].as_str()?;
            let branches = node[2].as_object()?;
            let plural = kind != "select";
            if !matches!(kind, "plural" | "selectordinal" | "select") {
                return None;
            }
            out.push_str(&format!("{{{name}, {kind},"));
            let hint = hints.get(name).filter(|_| !plural);
            for key in ordered_keys(branches, hint) {
                out.push_str(&format!(" {key} {{"));
                write(&branches[key], hints, plural || in_plural, true, out)?;
                out.push('}');
            }
            out.push('}');
        }
        _ => return None,
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(message: &str) -> Value {
        icu_tree(message).expect("parses").0
    }

    #[test]
    fn plain_text_and_values_are_trees() {
        assert_eq!(tree("Voice settings"), Value::from("Voice settings"));
        assert_eq!(
            tree("Thread on {machine}"),
            serde_json::json!(["Thread on ", ["machine"]])
        );
        assert_eq!(tree("It''s here"), Value::from("It's here"));
    }

    /// Keys taken from T3's `apps/web/src/i18n/translations/en.json` at origin/main.
    #[test]
    fn golden_keys_match_t3() {
        assert_eq!(
            tree_key(&tree("Voice settings"), None, Format::Icu),
            "86e2b95d33827ca8"
        );
        assert_eq!(
            tree_key(&tree("Thread on {machine}"), None, Format::Icu),
            "e059497cb4d3306a"
        );
        assert_eq!(
            tree_key(
                &Value::from("System default follows your browser or OS language."),
                None,
                Format::Jsx
            ),
            "72c7fda6ae301e6d"
        );
        let plural = tree(
            "{count, plural, one {{speaker} · {count} character} other {{speaker} · {count} characters}}",
        );
        assert_eq!(
            plural,
            serde_json::json!([["count", "plural", {
                "one": [["speaker"], " · ", ["count"], " character"],
                "other": [["speaker"], " · ", ["count"], " characters"]
            }]])
        );
    }

    #[test]
    fn a_translated_tree_is_icu_in_the_source_order() {
        let (_, hints) = icu_tree("{term, select, mr {a} cr {b} other {c}}").expect("parses");
        let value = serde_json::json!([["term", "select", {"cr": "B", "mr": "A", "other": "C"}]]);
        assert_eq!(
            to_icu(&value, &hints).as_deref(),
            Some("{term, select, mr {A} cr {B} other {C}}")
        );
        let plural = serde_json::json!([["count", "plural", {"one": [["count"], " x"], "other": [["count"], " y"]}]]);
        assert_eq!(
            to_icu(&plural, &Hints::new()).as_deref(),
            Some("{count, plural, one {{count} x} other {{count} y}}")
        );
        assert_eq!(
            to_icu(
                &serde_json::json!(["Thread auf ", ["machine"]]),
                &Hints::new()
            )
            .as_deref(),
            Some("Thread auf {machine}")
        );
    }

    #[test]
    fn icu_special_characters_are_escaped_when_needed() {
        let none = Hints::new();
        assert_eq!(
            to_icu(&Value::from("l'utilisateur {x}"), &none).as_deref(),
            Some("l'utilisateur '{'x'}'")
        );
        assert_eq!(
            to_icu(&serde_json::json!(["l'", ["name"]]), &none).as_deref(),
            Some("l''{name}")
        );
        assert_eq!(
            to_icu(&serde_json::json!(["'", ["path"], "' is empty"]), &none).as_deref(),
            Some("''{path}'' is empty")
        );
        // The escaped text means the same thing when read back.
        let text = "it's {a} 'b'";
        let icu = to_icu(&Value::from(text), &none).expect("icu");
        assert_eq!(tree(&icu), Value::from(text));
    }

    #[test]
    fn markup_is_not_a_message() {
        let markup = serde_json::json!([{"t": "code", "i": 1, "c": "t3"}, " here"]);
        assert_eq!(to_icu(&markup, &Hints::new()), None);
    }
}
