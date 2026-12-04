//! `ochre-i18n generate`: writes the catalogs Ochre embeds.
//!
//! The scanner finds every `t!` and `msg!` call, each is keyed as T3 keys it, and the translation
//! of each key is taken from T3's catalog of that locale, so `i18n/<locale>.json` holds only
//! what Ochre uses. `--check` is T3's `i18n:check`: it writes nothing and lists the keys that
//! neither T3's catalog nor `<locale>.ochre.json` translates, and files that are out of date.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::key::{Format, key_hex_as};
use crate::locale::SUPPORTED_LOCALES;
use crate::scan::{Call, Scan, scan_tree};

/// T3's name for the product, and ours.
const T3_NAME: &str = "T3 Code";
const OCHRE_NAME: &str = "Ochre";

pub struct Options {
    pub root: PathBuf,
    /// T3's `apps/web/src/i18n/translations`.
    pub t3_dir: PathBuf,
    pub check: bool,
}

#[derive(Debug, Default)]
pub struct LocaleReport {
    pub locale: String,
    /// Keys Ochre uses that T3's catalog translates.
    pub from_t3: usize,
    /// Of those, found under T3's "T3 Code" wording.
    pub from_t3_renamed: usize,
    /// Keys only Ochre's own file translates.
    pub from_ochre: usize,
    /// Keys nothing translates: (key, source, context).
    pub missing: Vec<(String, String, Option<String>)>,
    /// Keys of `<locale>.ochre.json` no `t!` call uses any more.
    pub stale_ochre: Vec<String>,
    /// The committed catalog differs from what generating would write.
    pub out_of_date: bool,
}

#[derive(Debug)]
pub struct Report {
    pub calls: usize,
    pub unscannable: Vec<crate::scan::Unscannable>,
    pub locales: Vec<LocaleReport>,
    /// The first use of each key no locale translates, in source order.
    pub untranslated: Vec<Call>,
}

impl Report {
    /// `--check` passes when nothing is missing, stale or out of date.
    pub fn is_clean(&self) -> bool {
        self.unscannable.is_empty()
            && self
                .locales
                .iter()
                .all(|l| l.missing.is_empty() && l.stale_ochre.is_empty() && !l.out_of_date)
    }
}

/// The JSON `--export-missing` writes: one object per untranslated key, for translators.
pub fn export_missing(calls: &[Call]) -> Result<String> {
    let rows: Vec<_> = calls
        .iter()
        .map(|call| {
            serde_json::json!({
                "key": key_hex_as(&call.source, call.context.as_deref(), call.format),
                "source": call.source,
                "context": call.context,
                "format": match call.format {
                    Format::Icu => "ICU",
                    Format::Jsx => "JSX",
                },
                "file": format!("{}:{}", call.file, call.line),
            })
        })
        .collect();
    let mut text = serde_json::to_string_pretty(&rows)?;
    text.push('\n');
    Ok(text)
}

/// The folder the embedded catalogs live in.
pub fn catalog_dir(root: &Path) -> PathBuf {
    root.join("crates/ochre-i18n/i18n")
}

/// The catalog files Ochre embeds are keyed by the hash of the source as Ochre writes it. T3's
/// catalogs know "T3 Code" where Ochre's strings say "Ochre", so when the Ochre wording has no
/// match the lookup retries with the T3 wording, and a translation found that way has its
/// "T3 Code" renamed back to "Ochre".
fn lookup(t3: &BTreeMap<String, String>, call: &Call) -> Option<(String, bool)> {
    let context = call.context.as_deref();
    if let Some(found) = t3.get(&key_hex_as(&call.source, context, call.format)) {
        return Some((found.clone(), false));
    }
    if call.source.contains(OCHRE_NAME) {
        let t3_source = call.source.replace(OCHRE_NAME, T3_NAME);
        if let Some(found) = t3.get(&key_hex_as(&t3_source, context, call.format)) {
            return Some((found.replace(T3_NAME, OCHRE_NAME), true));
        }
    }
    None
}

/// A catalog file's string entries by key; other entries (T3's JSX translations, the
/// `_machine_translated` flag) are not text.
fn read_catalog(path: &Path) -> Result<BTreeMap<String, String>> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    Ok(value
        .as_object()
        .map(|map| {
            map.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                .collect()
        })
        .unwrap_or_default())
}

fn render(entries: &BTreeMap<String, String>) -> Result<String> {
    let mut text = serde_json::to_string_pretty(entries)?;
    text.push('\n');
    Ok(text)
}

/// The unique calls of a scan, by key.
fn unique(scan: &Scan) -> BTreeMap<String, &Call> {
    let mut calls = BTreeMap::new();
    for call in &scan.calls {
        calls
            .entry(key_hex_as(
                &call.source,
                call.context.as_deref(),
                call.format,
            ))
            .or_insert(call);
    }
    calls
}

pub fn run(options: &Options) -> Result<Report> {
    let scan = scan_tree(&options.root)?;
    let calls = unique(&scan);
    let out_dir = catalog_dir(&options.root);
    let mut locales = Vec::new();
    for locale in SUPPORTED_LOCALES.iter().filter(|l| **l != "en") {
        let t3 = read_catalog(&options.t3_dir.join(format!("{locale}.json")))?;
        let ochre = read_catalog(&out_dir.join(format!("{locale}.ochre.json")))?;
        let mut report = LocaleReport {
            locale: (*locale).to_owned(),
            ..LocaleReport::default()
        };
        let mut entries = BTreeMap::new();
        for (key, call) in &calls {
            if let Some((text, renamed)) = lookup(&t3, call) {
                report.from_t3 += 1;
                report.from_t3_renamed += usize::from(renamed);
                entries.insert(key.clone(), text);
            } else if ochre.contains_key(key) {
                report.from_ochre += 1;
            } else {
                report
                    .missing
                    .push((key.clone(), call.source.clone(), call.context.clone()));
            }
        }
        report.stale_ochre = ochre
            .keys()
            .filter(|k| !calls.contains_key(*k))
            .cloned()
            .collect();
        let file = out_dir.join(format!("{locale}.json"));
        let text = render(&entries)?;
        if options.check {
            report.out_of_date = std::fs::read_to_string(&file).ok().as_deref() != Some(&text);
        } else {
            std::fs::write(&file, text).with_context(|| format!("writing {}", file.display()))?;
        }
        locales.push(report);
    }
    let mut untranslated: Vec<Call> = calls
        .iter()
        .filter(|(key, _)| {
            locales
                .iter()
                .all(|l| l.missing.iter().any(|(missing, ..)| missing == *key))
        })
        .map(|(_, call)| (*call).clone())
        .collect();
    untranslated.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
    Ok(Report {
        calls: calls.len(),
        unscannable: scan.unscannable,
        locales,
        untranslated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key::key_hex;

    type T3Entry<'a> = (&'a str, Option<&'a str>, &'a str);

    fn call(source: &str, context: Option<&str>) -> Call {
        Call {
            format: Format::Icu,
            source: source.to_owned(),
            context: context.map(str::to_owned),
            file: "x.rs".to_owned(),
            line: 1,
        }
    }

    fn catalog(entries: &[(&str, Option<&str>, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(source, context, value)| (key_hex(source, *context), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn a_t3_code_string_is_found_by_its_t3_wording() {
        let t3 = catalog(&[(
            "{organization} manages T3 Code updates.",
            None,
            "{organization} verwaltet T3 Code-Updates.",
        )]);
        let found = lookup(&t3, &call("{organization} manages Ochre updates.", None));
        assert_eq!(
            found,
            Some(("{organization} verwaltet Ochre-Updates.".to_owned(), true))
        );
        // The Ochre wording wins when T3 has it.
        let t3 = catalog(&[("Ochre", None, "Ochre!")]);
        assert_eq!(
            lookup(&t3, &call("Ochre", None)),
            Some(("Ochre!".to_owned(), false))
        );
        assert_eq!(lookup(&t3, &call("Nothing", None)), None);
    }

    #[test]
    fn the_context_is_part_of_the_lookup() {
        let t3 = catalog(&[("Open", Some("verb, opens a file"), "Öffnen")]);
        assert!(lookup(&t3, &call("Open", Some("verb, opens a file"))).is_some());
        assert!(lookup(&t3, &call("Open", None)).is_none());
    }

    /// A scratch workspace: one source file, T3 catalogs for every locale, and the output folder.
    fn workspace(source: &str, t3: &[(&str, &[T3Entry])]) -> (tempfile::TempDir, Options) {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().to_path_buf();
        std::fs::create_dir_all(root.join("crates/app/src")).expect("src");
        std::fs::create_dir_all(catalog_dir(&root)).expect("catalogs");
        std::fs::write(root.join("crates/app/src/lib.rs"), source).expect("source");
        let t3_dir = root.join("t3");
        std::fs::create_dir_all(&t3_dir).expect("t3");
        for locale in SUPPORTED_LOCALES.iter().filter(|l| **l != "en") {
            let entries = t3
                .iter()
                .find(|(l, _)| l == locale)
                .map(|(_, e)| catalog(e))
                .unwrap_or_default();
            std::fs::write(
                t3_dir.join(format!("{locale}.json")),
                serde_json::to_string(&entries).expect("json"),
            )
            .expect("t3 file");
        }
        let options = Options {
            root,
            t3_dir,
            check: false,
        };
        (dir, options)
    }

    #[test]
    fn generate_writes_only_the_keys_ochre_uses() {
        let source = r#"fn x() { t!("Back"); t!("Welcome to Ochre"); t!("Unknown text"); }"#;
        let (_dir, options) = workspace(
            source,
            &[(
                "de",
                &[
                    ("Back", None, "Zurück"),
                    ("Welcome to T3 Code", None, "Willkommen bei T3 Code"),
                    ("Never used", None, "Unbenutzt"),
                ],
            )],
        );
        let report = run(&options).expect("generate");
        assert_eq!(report.calls, 3);
        let de = report
            .locales
            .iter()
            .find(|l| l.locale == "de")
            .expect("de");
        assert_eq!(
            (de.from_t3, de.from_t3_renamed, de.missing.len()),
            (2, 1, 1)
        );
        assert_eq!(de.missing[0].1, "Unknown text");
        let written =
            read_catalog(&catalog_dir(&options.root).join("de.json")).expect("written file");
        assert_eq!(written.len(), 2);
        assert_eq!(written[&key_hex("Back", None)], "Zurück");
        assert_eq!(
            written[&key_hex("Welcome to Ochre", None)],
            "Willkommen bei Ochre"
        );
        // A locale T3 has nothing for is empty and everything is missing there.
        let fr = report
            .locales
            .iter()
            .find(|l| l.locale == "fr")
            .expect("fr");
        assert_eq!((fr.from_t3, fr.missing.len()), (0, 3));
    }

    #[test]
    fn check_writes_nothing_and_lists_what_is_missing() {
        let source = r#"fn x() { t!("Back"); t!("Own text"); }"#;
        let (_dir, mut options) = workspace(source, &[("de", &[("Back", None, "Zurück")])]);
        let own = key_hex("Own text", None);
        let dir = catalog_dir(&options.root);
        std::fs::write(
            dir.join("de.ochre.json"),
            format!(r#"{{"_machine_translated": true, "{own}": "Eigener Text", "0000000000000000": "stale"}}"#),
        )
        .expect("ochre file");
        options.check = true;
        let report = run(&options).expect("check");
        let de = report
            .locales
            .iter()
            .find(|l| l.locale == "de")
            .expect("de");
        assert!(de.missing.is_empty());
        assert_eq!(de.from_ochre, 1);
        assert_eq!(de.stale_ochre, vec!["0000000000000000".to_owned()]);
        assert!(de.out_of_date, "nothing was written yet");
        assert!(!report.is_clean());
        assert!(!dir.join("de.json").exists());
        // Generating then checking is clean for de once the stale entry is removed.
        options.check = false;
        run(&options).expect("generate");
        options.check = true;
        let fr = run(&options)
            .expect("check")
            .locales
            .into_iter()
            .find(|l| l.locale == "fr")
            .expect("fr");
        assert!(!fr.out_of_date);
        assert_eq!(fr.missing.len(), 2);
    }

    #[test]
    fn export_lists_what_no_locale_translates() {
        let source = r#"fn x() { t!("Back"); t!("Own {n}", context = "ctx"); }"#;
        let (_dir, options) = workspace(source, &[("de", &[("Back", None, "Zurück")])]);
        let report = run(&options).expect("generate");
        // Only "Own" is missing everywhere; "Back" is translated for de.
        let rows: serde_json::Value =
            serde_json::from_str(&export_missing(&report.untranslated).expect("json"))
                .expect("parse");
        assert_eq!(rows.as_array().map(Vec::len), Some(1));
        assert_eq!(rows[0]["source"], "Own {n}");
        assert_eq!(rows[0]["context"], "ctx");
        assert_eq!(rows[0]["format"], "ICU");
        assert_eq!(rows[0]["file"], "crates/app/src/lib.rs:1");
        assert_eq!(rows[0]["key"], key_hex("Own {n}", Some("ctx")));
    }
}
