//! The one folding every name filter uses, after T3's `foldSearchText` (`shared/src/path.ts`):
//! case and Latin accents mean nothing to a match, so "jose" finds "José". Marks of other
//! scripts stay, as in T3.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// T3's `foldLatinDiacritics`: letters NFKD cannot split are mapped by hand, then combining
/// marks are dropped ("tìm" -> "tim"); other scripts pass through.
pub fn fold_latin_diacritics(text: &str) -> String {
    let mut mapped = String::with_capacity(text.len());
    for c in text.chars() {
        let fold = match c {
            'Ŀ' => "L",
            'ŀ' => "l",
            'ŉ' => "n",
            'Đ' | 'Ð' => "D",
            'đ' | 'ð' => "d",
            'ß' => "ss",
            'ẞ' => "SS",
            'Ł' => "L",
            'ł' => "l",
            'Ø' => "O",
            'ø' => "o",
            'Æ' => "AE",
            'æ' => "ae",
            'Œ' => "OE",
            'œ' => "oe",
            'Þ' => "TH",
            'þ' => "th",
            'Ħ' => "H",
            'ħ' => "h",
            'ı' => "i",
            'ĸ' => "q",
            'Ŋ' => "N",
            'ŋ' => "n",
            'Ŧ' => "T",
            'ŧ' => "t",
            _ => {
                mapped.push(c);
                continue;
            }
        };
        mapped.push_str(fold);
    }
    mapped
        .nfkd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect()
}

fn latin(c: char) -> bool {
    matches!(c, 'a'..='z' | '\u{aa}' | '\u{ba}' | '\u{c0}'..='\u{24f}' | '\u{1e00}'..='\u{1eff}'
        | '\u{2c60}'..='\u{2c7f}' | '\u{a720}'..='\u{a7ff}' | '\u{fb00}'..='\u{fb06}'
        | '\u{ff41}'..='\u{ff5a}')
        && !matches!(c, '×' | '÷')
}

/// `text` as name filters compare it. Fold both sides.
pub fn fold_search(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    let composed: String = text.to_lowercase().nfc().collect();
    let mut out = String::with_capacity(composed.len());
    let mut chars = composed.chars().peekable();
    while let Some(c) = chars.next() {
        if latin(c) {
            let mut letter = String::from(c);
            while let Some(mark) = chars.next_if(|m| is_combining_mark(*m)) {
                letter.push(mark);
            }
            out.push_str(&fold_latin_diacritics(&letter));
        } else {
            // A query ending in Σ lowercases to final ς, names keep σ.
            out.push(if c == 'ς' { 'σ' } else { c });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::fold_search;

    #[test]
    fn latin_accents_fold_and_other_scripts_keep_their_marks() {
        for (text, folded) in [
            ("Jos\u{e9}", "jose"),
            ("Jose\u{301}", "jose"),
            ("\u{141}\u{f3}d\u{17a}", "lodz"),
            ("Stra\u{df}e", "strasse"),
            ("\u{30d1}\u{30b9}", "\u{30d1}\u{30b9}"),
            ("\u{439}", "\u{439}"),
            (
                "\u{39f}\u{394}\u{39f}\u{3a3}",
                "\u{3bf}\u{3b4}\u{3bf}\u{3c3}",
            ),
        ] {
            assert_eq!(fold_search(text), folded, "{text}");
        }
    }
}
