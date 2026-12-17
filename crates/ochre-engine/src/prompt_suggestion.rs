//! Which predicted next messages are worth offering (T3's `offerablePromptSuggestion`).

/// The suggestion trimmed, or `None` when it is not worth offering: nothing readable (models told
/// to reply with nothing sometimes send a lone dash or ellipsis), or an imitation of an automatic
/// message, since delegated completion wakes and PR watch updates arrive as user input.
pub fn offerable(suggestion: &str) -> Option<String> {
    let text = suggestion.trim();
    if !text.chars().any(char::is_alphanumeric)
        || text.starts_with("Delegated task")
        || is_pull_request_update(text)
    {
        return None;
    }
    Some(text.to_owned())
}

/// `Update on pull request #12 (`, `#12,` or `#12:` (case-insensitive).
fn is_pull_request_update(text: &str) -> bool {
    const HEAD: &str = "update on pull request #";
    let Some(head) = text.get(..HEAD.len()) else {
        return false;
    };
    if !head.eq_ignore_ascii_case(HEAD) {
        return false;
    }
    let rest = &text[HEAD.len()..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let after = &rest[digits..];
    digits > 0 && (after.starts_with(" (") || after.starts_with([',', ':']))
}

#[cfg(test)]
mod tests {
    use super::offerable;

    #[test]
    fn keeps_a_real_prediction_trimmed() {
        assert_eq!(
            offerable("  Run the tests \n").as_deref(),
            Some("Run the tests")
        );
        assert_eq!(offerable("テストを実行").as_deref(), Some("テストを実行"));
    }

    #[test]
    fn drops_what_is_not_a_human_message() {
        for text in [
            "",
            "  ",
            "-",
            "...",
            "Delegated task finished",
            "Update on pull request #12: merged",
            "update on pull request #3 (open)",
            "Update on pull request #7, checks",
        ] {
            assert_eq!(offerable(text), None, "{text:?}");
        }
        assert!(offerable("Update on pull request #x").is_some());
        assert!(offerable("Update on pull request #12 please").is_some());
    }
}
