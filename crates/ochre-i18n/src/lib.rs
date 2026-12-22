//! T3-compatible translations.
//!
//! Messages are written in English as ICU strings, exactly as T3 writes them for `gt()`, and are
//! keyed by the same hash (see [`key`]), so T3's translation catalogs apply to them:
//!
//! ```
//! use ochre_i18n::t;
//! assert_eq!(t!("Thread on {machine}", machine = "box"), "Thread on box");
//! assert_eq!(t!("Open", context = "verb, opens a file"), "Open");
//! assert_eq!(
//!     t!("{count, plural, one {{count} thread} other {{count} threads}}", count = 2),
//!     "2 threads"
//! );
//! ```
//!
//! [`msg!`] is T3's `msg()`: it marks a string in a constant table, and [`Msg::text`] resolves it
//! in the active language where it renders. The scanner behind `ochre-i18n generate` finds
//! `t!` and `msg!` calls, so the first argument must be a string literal.

pub mod format;
pub mod generate;
pub mod icu;
pub mod key;
pub mod locale;
pub mod scan;
pub mod tree;
pub mod wording;

mod catalog;

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

pub use catalog::Catalog;
pub use icu::{Arg, ToArg, arg};
pub use key::Format;
pub use locale::{
    DEFAULT_LOCALE, LocaleSelection, SUPPORTED_LOCALES, SYSTEM_LANGUAGE, native_language_name,
};

/// The language the UI shows: a locale and its catalog. `None` is English, the source text.
#[derive(Debug)]
struct Active {
    /// The saved setting this was resolved from.
    setting: String,
    selection: LocaleSelection,
    catalog: Option<Catalog>,
}

static ACTIVE: RwLock<Option<Arc<Active>>> = RwLock::new(None);

fn active() -> Option<Arc<Active>> {
    ACTIVE.read().ok().and_then(|active| active.clone())
}

/// Applies the saved `language` setting (a locale, or "system"): resolves it as T3 does against
/// the operating system's languages and loads that locale's catalog. Call again whenever the
/// setting changes; the next render shows the new language.
pub fn set_language(language: &str) -> LocaleSelection {
    let system = if SUPPORTED_LOCALES.contains(&language) {
        Vec::new()
    } else {
        locale::system_locales()
    };
    set_language_from(language, &system)
}

/// [`set_language`] with the system languages given.
pub fn set_language_from(language: &str, system_locales: &[String]) -> LocaleSelection {
    let selection = locale::resolve_locale_selection(
        language,
        system_locales,
        &SUPPORTED_LOCALES,
        DEFAULT_LOCALE,
    );
    let catalog = catalog::load(&selection.catalog_locale);
    if let Ok(mut slot) = ACTIVE.write() {
        *slot = Some(Arc::new(Active {
            setting: language.to_owned(),
            selection: selection.clone(),
            catalog,
        }));
    }
    selection
}

/// [`set_language`] unless `language` is the setting already applied; cheap enough to call on
/// every render so the UI follows the saved setting without a restart.
pub fn ensure_language(language: &str) {
    if active().is_none_or(|a| a.setting != language) {
        set_language(language);
    }
}

/// The catalog locale in use ("en" until a language is set).
pub fn active_locale() -> String {
    active().map_or_else(
        || DEFAULT_LOCALE.to_owned(),
        |a| a.selection.catalog_locale.clone(),
    )
}

/// The locale for dates, times and numbers: the matching system tag when the language follows
/// the system, kept apart from the catalog locale as T3 does.
pub fn formatting_locale() -> String {
    active().map_or_else(
        || DEFAULT_LOCALE.to_owned(),
        |a| a.selection.formatting_locale.clone(),
    )
}

/// A literal's address and length, which identify it for the life of the program.
type Address = (usize, usize, usize, usize, Format);

thread_local! {
    /// Keys by the address of the literal they came from: hashing runs once per call site.
    static KEYS: RefCell<HashMap<Address, u64>> = RefCell::new(HashMap::new());
}

fn key_of(source: &'static str, context: Option<&'static str>, format: Format) -> u64 {
    let address = (
        source.as_ptr() as usize,
        source.len(),
        context.map_or(0, |c| c.as_ptr() as usize),
        context.map_or(0, str::len),
        format,
    );
    KEYS.with(|keys| {
        *keys
            .borrow_mut()
            .entry(address)
            .or_insert_with(|| key::key(source, context, format))
    })
}

/// The text of a message in the language of `active`: its translation formatted with that
/// language's plural rules, or the English source with English rules when it has none (T3's
/// `gtFallback`).
fn resolve(
    active: Option<&Active>,
    source: &'static str,
    context: Option<&'static str>,
    args: &[(&str, Arg)],
) -> String {
    if let Some(active) = active
        && let Some(catalog) = &active.catalog
        && let Some(target) = catalog.get(key_of(source, context, Format::Icu))
        && let Some(text) = icu::format(target, &active.selection.catalog_locale, args)
    {
        return text;
    }
    wording::apply(icu::format(source, DEFAULT_LOCALE, args).unwrap_or_else(|| source.to_owned()))
}

/// What [`t!`] expands to.
pub fn translate(
    source: &'static str,
    context: Option<&'static str>,
    args: &[(&str, Arg)],
) -> String {
    resolve(active().as_deref(), source, context, args)
}

/// The text of `<T>text</T>` with no variables: the translation as it is, with no ICU parsing.
fn resolve_jsx(
    active: Option<&Active>,
    source: &'static str,
    context: Option<&'static str>,
) -> String {
    active
        .and_then(|active| active.catalog.as_ref())
        .and_then(|catalog| catalog.get(key_of(source, context, Format::Jsx)))
        .map_or_else(|| wording::apply(source.to_owned()), str::to_owned)
}

/// What [`jsx!`] expands to.
pub fn translate_jsx(source: &'static str, context: Option<&'static str>) -> String {
    resolve_jsx(active().as_deref(), source, context)
}

/// A marked string: T3's `msg()`, for constant tables. Resolve it with [`Msg::text`] or
/// [`Msg::format`] where it renders, never when the table is built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Msg {
    pub source: &'static str,
    pub context: Option<&'static str>,
}

impl Msg {
    pub const fn new(source: &'static str) -> Self {
        Self {
            source,
            context: None,
        }
    }

    pub const fn with_context(source: &'static str, context: &'static str) -> Self {
        Self {
            source,
            context: Some(context),
        }
    }

    /// The English text, for what is not shown (a prompt sent to an agent).
    pub const fn source(&self) -> &'static str {
        self.source
    }

    /// The message in the active language.
    pub fn text(&self) -> String {
        translate(self.source, self.context, &[])
    }

    /// The message in the active language with its arguments.
    pub fn format(&self, args: &[(&str, Arg)]) -> String {
        translate(self.source, self.context, args)
    }
}

/// Translates an English ICU message with T3's key, filling its arguments:
/// `t!("{count} threads", count = n)`, `t!("Open", context = "verb, opens a file")`.
#[macro_export]
macro_rules! t {
    ($source:literal, context = $context:literal $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::translate(
            $source,
            ::core::option::Option::Some($context),
            &[$((::core::stringify!($name), $crate::arg(&$value))),*],
        )
    };
    ($source:literal $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::translate(
            $source,
            ::core::option::Option::None,
            &[$((::core::stringify!($name), $crate::arg(&$value))),*],
        )
    };
}

/// T3's `<T>text</T>` for text with no variables: `jsx!("Some description.")`. It has its own
/// key in T3's catalogs, so use it where T3 writes the text as JSX children (most descriptions)
/// and [`t!`] where T3 calls `gt()`. The text is not parsed as ICU, so braces and apostrophes
/// are literal.
#[macro_export]
macro_rules! jsx {
    ($source:literal) => {
        $crate::translate_jsx($source, ::core::option::Option::None)
    };
    ($source:literal, context = $context:literal $(,)?) => {
        $crate::translate_jsx($source, ::core::option::Option::Some($context))
    };
}

/// Marks a string for translation without resolving it, as T3's `msg()` does.
#[macro_export]
macro_rules! msg {
    ($source:literal) => {
        $crate::Msg::new($source)
    };
    ($source:literal, context = $context:literal $(,)?) => {
        $crate::Msg::with_context($source, $context)
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn active_in(locale: &str, t3: &str, ochre: &str) -> Active {
        Active {
            setting: locale.to_owned(),
            selection: LocaleSelection {
                catalog_locale: locale.to_owned(),
                formatting_locale: locale.to_owned(),
            },
            catalog: Some(Catalog::from_json(t3, ochre)),
        }
    }

    #[test]
    fn macros_fill_arguments_and_carry_the_context() {
        assert_eq!(t!("Thread on {machine}", machine = "box"), "Thread on box");
        assert_eq!(t!("Open", context = "verb, opens a file"), "Open");
        assert_eq!(
            t!(
                "{count, plural, one {{count} thread} other {{count} threads}}",
                count = 1
            ),
            "1 thread"
        );
        assert_eq!(jsx!("It's {literal}."), "It's {literal}.");
        const NAME: Msg = msg!("Diagnostics");
        assert_eq!(NAME.text(), "Diagnostics");
        assert_eq!(msg!("Open", context = "x").context, Some("x"));
    }

    #[test]
    fn a_translation_formats_with_the_target_plural_rules() {
        let source = "{count, plural, one {{count} thread} other {{count} threads}}";
        let key = key::key_hex(source, None);
        let ru = r#"{"KEY": "{count, plural, one {{count} поток} few {{count} потока} many {{count} потоков} other {{count} потока}}"}"#
            .replace("KEY", &key);
        let active = active_in("ru", &ru, "{}");
        let said = |n: u32| resolve(Some(&active), source, None, &[("count", n.into())]);
        assert_eq!(said(1), "1 поток");
        assert_eq!(said(3), "3 потока");
        assert_eq!(said(5), "5 потоков");
    }

    #[test]
    fn an_untranslated_message_falls_back_to_english_rules() {
        let active = active_in("ru", "{}", "{}");
        let source = "{count, plural, one {{count} thread} other {{count} threads}}";
        let said = |n: u32| resolve(Some(&active), source, None, &[("count", n.into())]);
        // Russian would call 21 "one"; English text keeps English rules.
        assert_eq!(said(21), "21 threads");
        assert_eq!(said(1), "1 thread");
    }

    #[test]
    fn context_selects_the_translation() {
        let open_file = key::key_hex("Open", Some("verb, opens a file"));
        let open_pr = key::key_hex("Open", Some("pull request state"));
        let json = format!(r#"{{"{open_file}": "Öffnen", "{open_pr}": "Offen"}}"#);
        let active = active_in("de", &json, "{}");
        assert_eq!(
            resolve(Some(&active), "Open", Some("verb, opens a file"), &[]),
            "Öffnen"
        );
        assert_eq!(
            resolve(Some(&active), "Open", Some("pull request state"), &[]),
            "Offen"
        );
        assert_eq!(resolve(Some(&active), "Open", None, &[]), "Open");
    }

    #[test]
    fn t3_text_wins_over_an_ochre_entry_and_a_broken_translation_falls_back() {
        let key = key::key_hex("Back", None);
        let active = active_in(
            "de",
            &format!(r#"{{"{key}": "Alt"}}"#),
            &format!(r#"{{"_machine_translated": true, "{key}": "Zurück"}}"#),
        );
        assert_eq!(resolve(Some(&active), "Back", None, &[]), "Alt");
        let broken = active_in("de", &format!(r#"{{"{key}": "{{oops"}}"#), "{}");
        assert_eq!(resolve(Some(&broken), "Back", None, &[]), "Back");
    }

    /// The only test that touches the process-wide language.
    #[test]
    fn setting_the_language_switches_catalogs() {
        let selection = set_language_from("system", &["ja-JP".to_owned()]);
        assert_eq!(selection.catalog_locale, "ja");
        assert_eq!(selection.formatting_locale, "ja-JP");
        assert_eq!(active_locale(), "ja");
        assert_eq!(formatting_locale(), "ja-JP");
        // The embedded catalogs carry T3's translations of what the UI uses.
        set_language_from("de", &[]);
        assert_eq!(t!("Language"), "Sprache");
        assert_eq!(t!("Back", context = "browser navigation"), "Zurück");
        set_language_from("ru", &[]);
        assert_eq!(t!("Settings"), "Настройки");
        // Text no catalog has stays English.
        assert_eq!(t!("Not a translated string"), "Not a translated string");
        set_language_from("en", &[]);
        assert_eq!(active_locale(), "en");
        assert_eq!(t!("Back"), "Back");
    }
}
