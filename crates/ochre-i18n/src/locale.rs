//! Which language the UI shows: T3's `packages/client-runtime/src/locales.ts` and the locale
//! list of `apps/web/gt.config.json`.

/// T3's `SYSTEM_LANGUAGE`: the saved setting that follows the operating system.
pub const SYSTEM_LANGUAGE: &str = "system";

/// The language of the source text.
pub const DEFAULT_LOCALE: &str = "en";

/// T3's `SUPPORTED_LOCALES`: the default locale, then `gt.config.json`'s `locales`.
pub const SUPPORTED_LOCALES: [&str; 11] = [
    "en", "de", "es", "fr", "ja", "ko", "pl", "pt-BR", "ru", "sv", "zh",
];

/// T3's `nativeLanguageName`: shown in their own language so a user can find theirs from any
/// UI language.
pub fn native_language_name(locale: &str) -> &str {
    match locale {
        "en" => "English",
        "de" => "Deutsch",
        "es" => "Español",
        "fr" => "Français",
        "ja" => "日本語",
        "ko" => "한국어",
        "pl" => "Polski",
        "pt-BR" => "Português (Brasil)",
        "ru" => "Русский",
        "sv" => "Svenska",
        "zh" => "中文（简体）",
        other => other,
    }
}

/// `/^zh-(hant|tw|hk|mo)\b/` on a lowercased tag: our `zh` is Simplified, so Traditional tags
/// only match an exact locale.
fn is_traditional_chinese(normalized: &str) -> bool {
    ["zh-hant", "zh-tw", "zh-hk", "zh-mo"].iter().any(|prefix| {
        normalized.strip_prefix(prefix).is_some_and(|rest| {
            rest.chars()
                .next()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
        })
    })
}

fn match_supported_locale(tag: &str, supported: &[&str]) -> Option<String> {
    let normalized = tag.trim().to_lowercase().replace('_', "-");
    let language = normalized.split('-').next().unwrap_or_default();
    // BCP 47 extensions (`-u-nu-latn`, `-x-…`) start at a single-character subtag.
    let mut base = String::new();
    for (index, subtag) in normalized.split('-').enumerate() {
        if index > 0 && subtag.chars().count() == 1 {
            break;
        }
        if index > 0 {
            base.push('-');
        }
        base.push_str(subtag);
    }
    let exact = supported.iter().find(|locale| {
        let candidate = locale.to_lowercase();
        candidate == normalized || candidate == base
    });
    if exact.is_some() || is_traditional_chinese(&normalized) {
        return exact.map(|locale| (*locale).to_owned());
    }
    supported
        .iter()
        .find(|locale| locale.to_lowercase() == language)
        .map(|locale| (*locale).to_owned())
}

/// The catalog and the regional formatting locale the UI uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocaleSelection {
    pub catalog_locale: String,
    pub formatting_locale: String,
}

/// T3's `resolveLocaleSelection`: the saved setting to the active locale. "system" and unknown
/// values follow the host's languages; the matching system tag is kept for regional formats.
pub fn resolve_locale_selection(
    language: &str,
    system_locales: &[String],
    supported: &[&str],
    fallback: &str,
) -> LocaleSelection {
    if supported.contains(&language) {
        return LocaleSelection {
            catalog_locale: language.to_owned(),
            formatting_locale: language.to_owned(),
        };
    }
    for tag in system_locales {
        if let Some(found) = match_supported_locale(tag, supported) {
            return LocaleSelection {
                catalog_locale: found,
                formatting_locale: tag.trim().replace('_', "-"),
            };
        }
    }
    LocaleSelection {
        catalog_locale: fallback.to_owned(),
        formatting_locale: fallback.to_owned(),
    }
}

/// T3's `resolveLocale`.
pub fn resolve_locale(
    language: &str,
    system_locales: &[String],
    supported: &[&str],
    fallback: &str,
) -> String {
    resolve_locale_selection(language, system_locales, supported, fallback).catalog_locale
}

static PAGE_LOCALES: std::sync::RwLock<Vec<String>> = std::sync::RwLock::new(Vec::new());

/// Sets the languages `system_locales` reports instead of the operating system's: a browser page
/// has no OS lookup (`sys-locale` finds nothing on wasm32) and passes `navigator.languages`.
pub fn set_system_locales(locales: Vec<String>) {
    if let Ok(mut slot) = PAGE_LOCALES.write() {
        *slot = locales;
    }
}

/// The operating system's preferred UI languages, most preferred first.
pub fn system_locales() -> Vec<String> {
    if let Ok(page) = PAGE_LOCALES.read()
        && !page.is_empty()
    {
        return page.clone();
    }
    sys_locale::get_locales().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(language: &str, system: &[&str]) -> String {
        let system: Vec<String> = system.iter().map(|s| (*s).to_owned()).collect();
        resolve_locale(language, &system, &SUPPORTED_LOCALES, DEFAULT_LOCALE)
    }

    #[test]
    fn a_page_can_replace_the_system_languages() {
        set_system_locales(vec!["sv-SE".to_owned()]);
        assert_eq!(system_locales(), ["sv-SE"]);
        set_system_locales(Vec::new());
    }

    #[test]
    fn a_saved_language_wins() {
        assert_eq!(pick("de", &["ja-JP"]), "de");
        assert_eq!(pick("pt-BR", &[]), "pt-BR");
        assert_eq!(pick("en", &["de-DE"]), "en");
    }

    #[test]
    fn system_tags_match_the_first_supported_language() {
        assert_eq!(pick("system", &["fr-CA", "de"]), "fr");
        assert_eq!(pick("system", &["xx", "ru_RU"]), "ru");
        assert_eq!(pick("system", &["pt-BR"]), "pt-BR");
        assert_eq!(pick("system", &["pt-PT"]), "en");
        assert_eq!(pick("system", &["sv-SE-u-nu-latn"]), "sv");
        assert_eq!(pick("system", &["zh-CN"]), "zh");
        assert_eq!(pick("system", &["zh-Hans-CN"]), "zh");
        assert_eq!(pick("system", &[]), "en");
        // An unknown saved value follows the system too.
        assert_eq!(pick("klingon", &["ko-KR"]), "ko");
    }

    #[test]
    fn traditional_chinese_does_not_fall_back_to_simplified() {
        assert_eq!(pick("system", &["zh-Hant"]), "en");
        assert_eq!(pick("system", &["zh-TW", "ja"]), "ja");
        assert_eq!(pick("system", &["zh-HK"]), "en");
        assert_eq!(pick("system", &["zh-Hant-TW", "de"]), "de");
    }

    #[test]
    fn the_matching_system_tag_formats_regional_values() {
        let system = vec!["de_AT".to_owned()];
        let selection = resolve_locale_selection("system", &system, &SUPPORTED_LOCALES, "en");
        assert_eq!(selection.catalog_locale, "de");
        assert_eq!(selection.formatting_locale, "de-AT");
    }

    #[test]
    fn native_names_are_their_own_language() {
        assert_eq!(native_language_name("ja"), "日本語");
        assert_eq!(native_language_name("pt-BR"), "Português (Brasil)");
        assert_eq!(native_language_name("xx"), "xx");
    }
}
