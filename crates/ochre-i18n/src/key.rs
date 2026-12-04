//! T3's translation keys.
//!
//! T3's `gt-react` keys a message by `hashSource` from `generaltranslation`: the first 16 hex
//! characters of the SHA-256 of the UTF-8 compact JSON of `{context?, dataFormat: "ICU", source}`
//! with its keys sorted. `indexVars` (which numbers `{_gt_, select, …}` variables) only rewrites
//! messages containing `_gt_`, so for plain `gt()` strings the source is hashed as written;
//! plural and select arguments are not indexed.

use sha2::{Digest, Sha256};

/// How T3 stores a message: `gt()` and `msg()` strings are ICU; the text of a `<T>` with no
/// variables or tags is `JSX` and is not parsed for ICU syntax.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Format {
    Icu,
    Jsx,
}

/// The key of an ICU `source` with the optional T3 `$context`, as 16 lowercase hex characters.
pub fn key_hex(source: &str, context: Option<&str>) -> String {
    key_hex_as(source, context, Format::Icu)
}

/// [`key_hex`] for either format.
pub fn key_hex_as(source: &str, context: Option<&str>, format: Format) -> String {
    let data_format = match format {
        Format::Icu => "ICU",
        Format::Jsx => "JSX",
    };
    let mut json = String::with_capacity(source.len() + 48);
    json.push('{');
    // An empty context is absent in T3 (`...context && { context }`).
    if let Some(context) = context.filter(|c| !c.is_empty()) {
        json.push_str("\"context\":");
        json.push_str(&json_string(context));
        json.push(',');
    }
    json.push_str("\"dataFormat\":\"");
    json.push_str(data_format);
    json.push_str("\",\"source\":");
    json.push_str(&json_string(source));
    json.push('}');
    let digest = Sha256::digest(json.as_bytes());
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// The key as a number, for map lookups.
pub fn key(source: &str, context: Option<&str>, format: Format) -> u64 {
    parse_key(&key_hex_as(source, context, format)).unwrap_or(0)
}

/// A catalog key (16 hex characters) as a number.
pub fn parse_key(hex: &str) -> Option<u64> {
    if hex.len() == 16 {
        u64::from_str_radix(hex, 16).ok()
    } else {
        None
    }
}

/// `JSON.stringify` of a string: serde_json escapes the same characters (quote, backslash and
/// control characters) and leaves everything else, including U+2028, as it is.
fn json_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keys taken from T3's `apps/web/src/i18n/translations/en.json`.
    #[test]
    fn golden_keys_match_t3() {
        // Plain text with a variable.
        assert_eq!(key_hex("Thread on {machine}", None), "0001ae5846061bb6");
        // A plural.
        assert_eq!(
            key_hex(
                "{count, plural, one {… {hidden} character in the middle is not shown.} other {… {hidden} characters in the middle are not shown.}} The text ends with:",
                None
            ),
            "035aab5e99159bd8"
        );
        // `$context` from T3's source (`gt("Editor", { $context: "noun, a code editor app" })`).
        assert_eq!(
            key_hex("Editor", Some("noun, a code editor app")),
            "54f1a9e3c9e146cd"
        );
        assert_eq!(
            key_hex("Open", Some("verb, opens a file")),
            "868596d482a1a2bd"
        );
        // Without the context it is another key.
        assert_ne!(
            key_hex("Open", None),
            key_hex("Open", Some("verb, opens a file"))
        );
        // A select.
        assert_eq!(
            key_hex(
                "{runtime, select, codex {Update the Codex CLI to {version} or newer to use {names}.} other {Update {providerName} to {version} or newer to use {names}.}}",
                None
            ),
            "2159a4897d4a4d73"
        );
    }

    /// `<T>System default follows your browser or OS language.</T>` in T3.
    #[test]
    fn plain_jsx_text_has_its_own_key() {
        let text = "System default follows your browser or OS language.";
        assert_eq!(key_hex_as(text, None, Format::Jsx), "72c7fda6ae301e6d");
        assert_ne!(key_hex(text, None), "72c7fda6ae301e6d");
    }

    #[test]
    fn keys_are_numbers_too() {
        assert_eq!(
            key("Thread on {machine}", None, Format::Icu),
            0x0001ae5846061bb6
        );
        assert_eq!(parse_key("0001ae5846061bb6"), Some(0x0001ae5846061bb6));
        assert_eq!(parse_key("_machine_translated"), None);
    }
}
