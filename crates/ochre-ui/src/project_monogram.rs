//! The letters on a project's tile when it has no icon, after T3's `shared/src/projectMonogram.ts`:
//! the first glyph of the first word and the glyph that stands for the rest, one glyph for Chinese,
//! Japanese and Korean names, and conjuncts of Indic, Khmer, Myanmar and Tai Tham names kept whole
//! instead of cut between a consonant and its virama.

use std::sync::OnceLock;

use fancy_regex::Regex;
use unicode_normalization::UnicodeNormalization;

const TAI_THAM_CONSONANT: &str = r"[\u{1A20}-\u{1A54}]";
const TAI_THAM_EXTEND: &str =
    r"[\u{1A56}\u{1A58}-\u{1A5E}\u{1A62}\u{1A65}-\u{1A6C}\u{1A73}-\u{1A7C}\u{1A7F}\u{200D}]";

/// A virama or coeng joins the next consonant of its own script into one conjunct (क्ष, ক্ষ, ខ្ម,
/// က္က, ᬓ᭄ᬱ, ꦏ꧀ꦱ). Malayalam virama + ZWJ spells a legacy chillu (ര്\u{200D} = ർ), not a conjunct,
/// so it takes no optional ZWJ.
const INDIC_CONJUNCTS: &[(&str, &str)] = &[
    (
        "Devanagari",
        r"\u{094D}\u{200D}?[\u{0915}-\u{0939}\u{0958}-\u{095F}\u{0978}-\u{097F}]",
    ),
    (
        "Bengali",
        r"(?:\u{09CD}\u{200D}?|\u{200D}\u{09CD})[\u{0995}-\u{09B9}\u{09DC}-\u{09DF}\u{09F0}\u{09F1}]",
    ),
    (
        "Gurmukhi",
        r"\u{0A4D}\u{200D}?[\u{0A15}-\u{0A39}\u{0A59}-\u{0A5E}]",
    ),
    ("Gujarati", r"\u{0ACD}\u{200D}?[\u{0A95}-\u{0AB9}\u{0AF9}]"),
    (
        "Oriya",
        r"\u{0B4D}\u{200D}?[\u{0B15}-\u{0B39}\u{0B5C}-\u{0B5F}\u{0B71}]",
    ),
    (
        "Telugu",
        r"\u{0C4D}\u{200D}?[\u{0C15}-\u{0C39}\u{0C58}-\u{0C5A}\u{0C5D}]",
    ),
    (
        "Kannada",
        r"\u{0CCD}\u{200D}?[\u{0C95}-\u{0CB9}\u{0CDD}\u{0CDE}]",
    ),
    ("Malayalam", r"\u{0D4D}[\u{0D15}-\u{0D3A}]"),
    ("Brahmi", r"\u{11046}\u{200D}?[\u{11013}-\u{11037}]"),
    ("Grantha", r"\u{1134D}\u{200D}?[\u{11315}-\u{11339}]"),
    ("Siddham", r"\u{115BF}\u{200D}?[\u{1158E}-\u{115AE}]"),
];

const STACKED_CONJUNCT: &str = concat!(
    r"(?:\u{0DCA}\u{200D}|\u{200D}\u{0DCA})[\u{0D9A}-\u{0DC6}]",
    r"|\u{1039}[\u{1000}-\u{1021}]",
    r"|\u{1B44}[\u{1B0B}\u{1B0C}\u{1B13}-\u{1B33}\u{1B45}-\u{1B4C}]",
    r"|\u{1BAB}\u{200D}?[\u{1B8A}-\u{1BA0}\u{1BAE}\u{1BAF}\u{1BBB}-\u{1BBD}]",
    r"|\u{A9C0}[\u{A989}-\u{A98B}\u{A98F}-\u{A9B2}]",
    r"|\u{AAF6}\u{200D}?[\u{AAE0}-\u{AAEA}\u{ABC0}-\u{ABDA}]",
    r"|(?<=\p{sc=Chakma})\u{11133}\u{200D}?[\u{11107}-\u{11126}\u{11144}\u{11147}]",
    r"|(?<=\p{sc=Newa})\u{11442}\u{200D}?[\u{1140E}-\u{11434}]",
    r"|(?<=[\u{11F00}-\u{11F5F}])\u{11F42}\u{200D}?[\u{11F12}-\u{11F33}]",
);

struct Patterns {
    single_glyph_script: Regex,
    lone_stack: Regex,
    glyph: Regex,
    word: Regex,
    number: Regex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let tai_conjunct = format!(r"\u{{1A60}}{TAI_THAM_EXTEND}*{TAI_THAM_CONSONANT}");
        let tai_stack =
            format!("({TAI_THAM_CONSONANT})(?:{TAI_THAM_EXTEND}*{tai_conjunct})+");
        let indic_conjunct = INDIC_CONJUNCTS
            .iter()
            .map(|(_, pattern)| *pattern)
            .collect::<Vec<_>>()
            .join("|");
        let conjunct = format!(r"{indic_conjunct}|\u{{17D2}}[\u{{1780}}-\u{{17A2}}]|{STACKED_CONJUNCT}");
        let lone_indic = INDIC_CONJUNCTS
            .iter()
            .map(|(script, pattern)| format!(r"^\p{{sc={script}}}\p{{M}}*{pattern}"))
            .collect::<Vec<_>>()
            .join("|");
        // A Tibetan subjoined consonant already stacks under the letter before it (སྒྲ, སྐ).
        let lone_tibetan = r"^\p{sc=Tibetan}\p{M}*[\u{0F90}-\u{0FBC}]";
        let lone_stack = format!(
            r"\u{{17D2}}|{STACKED_CONJUNCT}|{tai_stack}|{lone_indic}|{lone_tibetan}"
        );
        let compile = |pattern: &str| {
            Regex::new(pattern).unwrap_or_else(|e| panic!("monogram pattern {pattern}: {e}"))
        };
        Patterns {
            // One ideograph or syllable block already reads as a compact mark; two look bulky.
            single_glyph_script: compile(
                r"^[\p{scx=Han}\p{scx=Hiragana}\p{scx=Katakana}\p{scx=Hangul}]",
            ),
            lone_stack: compile(&lone_stack),
            glyph: compile(&format!(
                r"{tai_stack}\p{{M}}*|\P{{M}}(?:{conjunct}|\p{{M}})*"
            )),
            word: compile(&format!(
                r"(?:{tai_stack}|[\p{{L}}\p{{N}}])(?:{tai_stack}|(?={conjunct})(?:\p{{M}}\u{{200D}}|\u{{200D}}\p{{M}})|[\p{{L}}\p{{N}}\p{{M}}])*"
            )),
            number: compile(r"\p{N}"),
        }
    })
}

fn all_matches<'a>(re: &Regex, text: &'a str) -> Vec<&'a str> {
    re.find_iter(text).flatten().map(|m| m.as_str()).collect()
}

fn split_glyphs(value: &str) -> Vec<&str> {
    all_matches(&patterns().glyph, value)
}

fn is_match(re: &Regex, text: &str) -> bool {
    re.is_match(text).unwrap_or(false)
}

/// Some letters uppercase to several (ß → SS); keep one per slot so neither initial is lost.
fn upper_initial(glyph: &str) -> String {
    let upper = glyph.to_uppercase();
    split_glyphs(&upper)
        .first()
        .map_or_else(|| glyph.to_owned(), |g| (*g).to_owned())
}

/// T3's `projectMonogram`: "PR" for a name with no word.
pub(crate) fn project_monogram(project_name: &str) -> String {
    let p = patterns();
    // NFKC splits Thai ำ and Lao ຳ into a combining nikhahit plus aa (สำ → สํา), so leave them whole.
    let mut normalized = String::new();
    let mut run = String::new();
    for c in project_name.chars() {
        if c == '\u{0E33}' || c == '\u{0EB3}' {
            normalized.extend(run.nfkc());
            run.clear();
            normalized.push(c);
        } else {
            run.push(c);
        }
    }
    normalized.extend(run.nfkc());
    let trimmed = normalized.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let words = all_matches(&p.word, trimmed);
    let Some(first_word) = words.first() else {
        return "PR".to_owned();
    };
    let glyphs = split_glyphs(first_word);
    let first = glyphs.first().copied().unwrap_or("P");
    if is_match(&p.single_glyph_script, first) {
        return first.to_owned();
    }
    // A lone conjunct cluster (श्री, ថ្មី, က္က) already holds two consonants; repeating it would double the name.
    if words.len() == 1 && glyphs.len() == 1 && is_match(&p.lone_stack, first) {
        return first.to_owned();
    }
    let second = glyphs
        .iter()
        .skip(1)
        .find(|g| is_match(&p.number, g))
        .copied()
        .or_else(|| {
            if words.len() > 1 {
                words.last().and_then(|w| split_glyphs(w).first().copied())
            } else {
                glyphs.last().copied()
            }
        })
        .unwrap_or(first);
    format!("{}{}", upper_initial(first), upper_initial(second))
}

#[cfg(test)]
mod tests {
    use super::project_monogram as monogram;

    #[test]
    fn two_letters_for_latin_names() {
        assert_eq!(monogram("Paseo"), "PO");
        assert_eq!(monogram("OpenLess"), "OS");
        assert_eq!(monogram("Auto Monogram"), "AM");
        assert_eq!(monogram("web2 app"), "W2");
        assert_eq!(monogram("Café Ünïcode"), "CÜ");
        assert_eq!(monogram("  "), "PR");
    }

    #[test]
    fn thai_and_lao_sara_am_stay_whole() {
        assert_eq!(monogram("สำนักงาน"), "สน");
        assert_eq!(monogram("ສຳນັກງານ"), "ສນ");
        assert_eq!(monogram("น้ำใส ทำ"), "น้ท");
    }

    #[test]
    fn one_character_for_cjk_names() {
        assert_eq!(monogram("健康顾问"), "健");
        assert_eq!(monogram("定时任务与编排"), "定");
        assert_eq!(monogram("ひらがな"), "ひ");
        assert_eq!(monogram("カタカナ"), "カ");
        assert_eq!(monogram("건강 상담"), "건");
        assert_eq!(monogram("〆切管理"), "〆");
        assert_eq!(monogram("ー長"), "ー");
        assert_eq!(monogram("か\u{309A}な"), "か\u{309A}");
    }

    #[test]
    fn chakma_and_newa_conjuncts_stay_whole() {
        assert_eq!(
            monogram("\u{11107}\u{11133}\u{11125}\u{11122}"),
            "\u{11107}\u{11133}\u{11125}\u{11122}"
        );
        assert_eq!(monogram("a\u{11133}\u{11108}"), "A\u{11133}\u{11108}");
        assert_eq!(
            monogram("\u{1140E}\u{11442}\u{11433}\u{1140F}"),
            "\u{1140E}\u{11442}\u{11433}\u{1140F}"
        );
        assert_eq!(monogram("a\u{11442}\u{1140F}"), "A\u{11442}\u{1140F}");
    }

    #[test]
    fn brahmi_grantha_siddham_and_kawi_initials_stay_whole() {
        assert_eq!(
            monogram("\u{11013}\u{11046}\u{11031}\u{11013} \u{11014}"),
            "\u{11013}\u{11046}\u{11031}\u{11014}"
        );
        assert_eq!(
            monogram("\u{11315}\u{1134D}\u{11337}"),
            "\u{11315}\u{1134D}\u{11337}"
        );
        assert_eq!(
            monogram("\u{1158E}\u{115BF}\u{115AC}"),
            "\u{1158E}\u{115BF}\u{115AC}"
        );
        assert_eq!(
            monogram("\u{11F12}\u{11F42}\u{11F30}"),
            "\u{11F12}\u{11F42}\u{11F30}"
        );
    }

    #[test]
    fn a_conjunct_stays_whole_when_zwj_comes_before_the_virama() {
        assert_eq!(
            monogram("\u{09B0}\u{200D}\u{09CD}\u{09AF}\u{09BE}\u{09AE}"),
            "\u{09B0}\u{200D}\u{09CD}\u{09AF}\u{09BE}\u{09AE}"
        );
        assert_eq!(
            monogram(
                "\u{09B0}\u{200D}\u{09CD}\u{09AF}\u{09BE}\u{09AE} \u{099F}\u{09C7}\u{09B8}\u{09CD}\u{099F}"
            ),
            "\u{09B0}\u{200D}\u{09CD}\u{09AF}\u{09BE}\u{099F}\u{09C7}"
        );
        assert_eq!(
            monogram("\u{0D9A}\u{200D}\u{0DCA}\u{0DC2}"),
            "\u{0D9A}\u{200D}\u{0DCA}\u{0DC2}"
        );
    }

    #[test]
    fn a_lone_tibetan_stack_shows_once() {
        assert_eq!(monogram("སྒྲ"), "སྒྲ");
        assert_eq!(monogram("སྐ"), "སྐ");
    }

    #[test]
    fn ochre_names_keep_their_old_monograms() {
        assert_eq!(monogram("t3coderust"), "T3");
        assert_eq!(monogram("Ochre UI"), "OU");
        assert_eq!(monogram("demo"), "DO");
        assert_eq!(monogram("a"), "AA");
        assert_eq!(monogram("東京 app"), "東");
    }
}
