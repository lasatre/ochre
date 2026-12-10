//! Languages: which a transcriber can be asked for, and how a request resolves (T3's
//! `effectiveSpeechLanguage`, `cloudSpeechLanguages`).

/// What a model or provider can be told about the language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Languages {
    pub languages: Vec<String>,
    pub supports_detection: bool,
}

/// T3's `cloudSpeechLanguages`: the hints every cloud API understands; others are still detected.
pub fn cloud() -> Languages {
    Languages {
        languages: "ar bg ca cs da de el en es fa fi fr hi hr hu id it ja ko mk ms nl pl pt ro ru sk sv th tr uk ur vi zh"
            .split(' ')
            .map(str::to_owned)
            .collect(),
        supports_detection: true,
    }
}

/// The language a model can produce from the one asked for (T3's `effectiveSpeechLanguage`).
pub fn effective(model: &Languages, intent: &str) -> String {
    if let [only] = model.languages.as_slice() {
        return only.clone();
    }
    if intent != "auto" && model.languages.iter().any(|l| l == intent) {
        return intent.to_owned();
    }
    if model.supports_detection {
        return "auto".into();
    }
    model
        .languages
        .iter()
        .find(|l| *l == "en")
        .or(model.languages.first())
        .cloned()
        .unwrap_or_else(|| "auto".into())
}

/// Every language Whisper's multilingual models know, as `(code, English name)`.
pub const WHISPER_LANGUAGES: [(&str, &str); 99] = [
    ("en", "English"),
    ("zh", "Chinese"),
    ("de", "German"),
    ("es", "Spanish"),
    ("ru", "Russian"),
    ("ko", "Korean"),
    ("fr", "French"),
    ("ja", "Japanese"),
    ("pt", "Portuguese"),
    ("tr", "Turkish"),
    ("pl", "Polish"),
    ("ca", "Catalan"),
    ("nl", "Dutch"),
    ("ar", "Arabic"),
    ("sv", "Swedish"),
    ("it", "Italian"),
    ("id", "Indonesian"),
    ("hi", "Hindi"),
    ("fi", "Finnish"),
    ("vi", "Vietnamese"),
    ("he", "Hebrew"),
    ("uk", "Ukrainian"),
    ("el", "Greek"),
    ("ms", "Malay"),
    ("cs", "Czech"),
    ("ro", "Romanian"),
    ("da", "Danish"),
    ("hu", "Hungarian"),
    ("ta", "Tamil"),
    ("no", "Norwegian"),
    ("th", "Thai"),
    ("ur", "Urdu"),
    ("hr", "Croatian"),
    ("bg", "Bulgarian"),
    ("lt", "Lithuanian"),
    ("la", "Latin"),
    ("mi", "Maori"),
    ("ml", "Malayalam"),
    ("cy", "Welsh"),
    ("sk", "Slovak"),
    ("te", "Telugu"),
    ("fa", "Persian"),
    ("lv", "Latvian"),
    ("bn", "Bengali"),
    ("sr", "Serbian"),
    ("az", "Azerbaijani"),
    ("sl", "Slovenian"),
    ("kn", "Kannada"),
    ("et", "Estonian"),
    ("mk", "Macedonian"),
    ("br", "Breton"),
    ("eu", "Basque"),
    ("is", "Icelandic"),
    ("hy", "Armenian"),
    ("ne", "Nepali"),
    ("mn", "Mongolian"),
    ("bs", "Bosnian"),
    ("kk", "Kazakh"),
    ("sq", "Albanian"),
    ("sw", "Swahili"),
    ("gl", "Galician"),
    ("mr", "Marathi"),
    ("pa", "Punjabi"),
    ("si", "Sinhala"),
    ("km", "Khmer"),
    ("sn", "Shona"),
    ("yo", "Yoruba"),
    ("so", "Somali"),
    ("af", "Afrikaans"),
    ("oc", "Occitan"),
    ("ka", "Georgian"),
    ("be", "Belarusian"),
    ("tg", "Tajik"),
    ("sd", "Sindhi"),
    ("gu", "Gujarati"),
    ("am", "Amharic"),
    ("yi", "Yiddish"),
    ("lo", "Lao"),
    ("uz", "Uzbek"),
    ("fo", "Faroese"),
    ("ht", "Haitian Creole"),
    ("ps", "Pashto"),
    ("tk", "Turkmen"),
    ("nn", "Nynorsk"),
    ("mt", "Maltese"),
    ("sa", "Sanskrit"),
    ("lb", "Luxembourgish"),
    ("my", "Myanmar"),
    ("bo", "Tibetan"),
    ("tl", "Tagalog"),
    ("mg", "Malagasy"),
    ("as", "Assamese"),
    ("tt", "Tatar"),
    ("haw", "Hawaiian"),
    ("ln", "Lingala"),
    ("ha", "Hausa"),
    ("ba", "Bashkir"),
    ("jw", "Javanese"),
    ("su", "Sundanese"),
];

/// A language's English name; the code itself when unknown.
pub fn label(code: &str) -> String {
    let base = code.split(['-', '_']).next().unwrap_or(code).to_lowercase();
    WHISPER_LANGUAGES
        .iter()
        .find(|(c, _)| *c == base)
        .map_or_else(|| code.to_owned(), |(_, name)| (*name).to_owned())
}

/// The language codes the system prefers, best first, as two-letter bases without repeats
/// (T3's `preferredSpeechLanguages`, read from the environment here).
pub fn preferred() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in ochre_system_languages() {
        let base = tag.split(['-', '_']).next().unwrap_or("").to_lowercase();
        if !base.is_empty() && !out.contains(&base) {
            out.push(base);
        }
    }
    out
}

fn ochre_system_languages() -> Vec<String> {
    ["LC_ALL", "LANGUAGE", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .flat_map(|v| v.split(':').map(str::to_owned).collect::<Vec<_>>())
        .filter(|v| !v.is_empty() && v != "C" && v != "POSIX")
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn model(languages: &[&str], detect: bool) -> Languages {
        Languages {
            languages: languages.iter().map(|l| (*l).to_owned()).collect(),
            supports_detection: detect,
        }
    }

    #[test]
    fn a_single_language_model_is_fixed() {
        assert_eq!(effective(&model(&["en"], false), "de"), "en");
    }

    #[test]
    fn a_supported_language_is_used() {
        assert_eq!(effective(&model(&["en", "de"], true), "de"), "de");
    }

    #[test]
    fn auto_or_unsupported_detects_when_it_can() {
        assert_eq!(effective(&model(&["en", "de"], true), "auto"), "auto");
        assert_eq!(effective(&model(&["en", "de"], true), "ja"), "auto");
    }

    #[test]
    fn without_detection_english_then_the_first() {
        assert_eq!(effective(&model(&["de", "en"], false), "ja"), "en");
        assert_eq!(effective(&model(&["de", "fr"], false), "auto"), "de");
    }

    #[test]
    fn cloud_languages_are_t3s() {
        let cloud = cloud();
        assert_eq!(cloud.languages.len(), 34);
        assert!(cloud.supports_detection);
        assert_eq!(effective(&cloud, "fr"), "fr");
        assert_eq!(effective(&cloud, "sw"), "auto");
    }

    #[test]
    fn labels_name_languages() {
        assert_eq!(label("de"), "German");
        assert_eq!(label("pt-BR"), "Portuguese");
        assert_eq!(label("xx"), "xx");
        assert_eq!(WHISPER_LANGUAGES.len(), 99);
    }
}
