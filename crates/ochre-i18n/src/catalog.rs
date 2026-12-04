//! The embedded catalogs: T3's translations for the keys Ochre uses (`i18n/<locale>.json`,
//! written by `ochre-i18n generate`) and Ochre's own (`i18n/<locale>.ochre.json`). Each parses
//! the first time its locale is used.

use std::collections::HashMap;

use crate::key::parse_key;

macro_rules! embedded {
    ($($locale:literal),*) => {
        /// The T3 catalog and the Ochre-only catalog of `locale`.
        fn embedded(locale: &str) -> Option<(&'static str, &'static str)> {
            match locale {
                $($locale => Some((
                    include_str!(concat!("../i18n/", $locale, ".json")),
                    include_str!(concat!("../i18n/", $locale, ".ochre.json")),
                )),)*
                _ => None,
            }
        }
    };
}

embedded!(
    "de", "es", "fr", "ja", "ko", "pl", "pt-BR", "ru", "sv", "zh"
);

/// One locale's translations by key.
#[derive(Debug, Default)]
pub struct Catalog {
    entries: HashMap<u64, String>,
    /// The Ochre-only file is marked as machine translated until a person reviews it.
    pub machine_translated: bool,
}

impl Catalog {
    /// Reads the Ochre file, then the T3 file; a key in both takes T3's text. Entries that
    /// are not strings and keys that are not 16 hex characters (`_machine_translated`) are not
    /// translations.
    pub fn from_json(t3: &str, ochre: &str) -> Self {
        let mut catalog = Self::default();
        catalog.machine_translated = catalog.read(ochre);
        catalog.read(t3);
        catalog
    }

    fn read(&mut self, json: &str) -> bool {
        let Ok(serde_json::Value::Object(map)) = serde_json::from_str(json) else {
            return false;
        };
        let machine = map
            .get("_machine_translated")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        for (key, value) in map {
            if let (Some(key), serde_json::Value::String(text)) = (parse_key(&key), value) {
                self.entries.insert(key, text);
            }
        }
        machine
    }

    pub fn get(&self, key: u64) -> Option<&str> {
        self.entries.get(&key).map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// The embedded catalog of a supported non-English locale.
pub fn load(locale: &str) -> Option<Catalog> {
    embedded(locale).map(|(t3, ochre)| Catalog::from_json(t3, ochre))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_that_are_not_hashes_are_skipped() {
        let catalog = Catalog::from_json(
            r#"{"0001ae5846061bb6": "Thread auf {machine}", "nope": "x", "0001ae5846061bb7": {"a": 1}}"#,
            r#"{"_machine_translated": true, "0000000000000001": "eins"}"#,
        );
        assert_eq!(catalog.len(), 2);
        assert_eq!(
            catalog.get(0x0001ae5846061bb6),
            Some("Thread auf {machine}")
        );
        assert_eq!(catalog.get(1), Some("eins"));
        assert!(catalog.machine_translated);
    }

    #[test]
    fn t3_text_wins_over_ochre_for_the_same_key() {
        let catalog = Catalog::from_json(
            r#"{"0000000000000001": "T3"}"#,
            r#"{"_machine_translated": true, "0000000000000001": "Ochre"}"#,
        );
        assert_eq!(catalog.get(1), Some("T3"));
    }

    #[test]
    fn every_supported_locale_is_embedded() {
        for locale in crate::locale::SUPPORTED_LOCALES
            .iter()
            .filter(|l| **l != "en")
        {
            assert!(load(locale).is_some(), "{locale}");
        }
        assert!(load("en").is_none());
    }

    #[test]
    fn every_ochre_translation_parses() {
        for locale in crate::locale::SUPPORTED_LOCALES
            .iter()
            .filter(|l| **l != "en")
        {
            let (_, ochre) = embedded(locale).expect("embedded");
            let map: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(ochre).expect("json");
            for (key, value) in map {
                if let (Some(_), Some(text)) = (parse_key(&key), value.as_str()) {
                    // A few JSX messages are plain text with literal braces, not ICU.
                    assert!(
                        crate::icu::format(text, locale, &[]).is_some() || text.contains("{{"),
                        "{locale} {key}: {text}"
                    );
                }
            }
        }
    }
}
