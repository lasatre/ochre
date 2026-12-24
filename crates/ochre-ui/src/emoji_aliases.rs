//! GitHub's `:alias:` emoji in the text of pull requests and issues, after T3's
//! `expandGithubEmojiAliases`. GitHub, GitLab and Forgejo draw them; code keeps them as written.
//! The table is emojibase's (MIT), written by `dev/emoji/generate.mjs`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::OnceLock;

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};

fn table() -> &'static HashMap<&'static str, &'static str> {
    static TABLE: OnceLock<HashMap<&str, &str>> = OnceLock::new();
    TABLE.get_or_init(|| {
        include_str!("../assets/github-emoji.txt")
            .lines()
            .flat_map(|line| {
                let mut words = line.split(' ');
                let emoji = words.next().unwrap_or_default();
                words.map(move |alias| (alias, emoji))
            })
            .collect()
    })
}

/// An expanded alias: where it began in the source, its length there and its emoji's.
pub(crate) type Change = (usize, usize, usize);

/// Where `at` in the expanded text stood in the source.
pub(crate) fn source_offset(changes: &[Change], at: usize) -> usize {
    let mut shift = 0isize;
    for &(start, was, now) in changes {
        if (start as isize - shift) as usize + now > at {
            break;
        }
        shift += was as isize - now as isize;
    }
    (at as isize + shift) as usize
}

/// The aliases in `text[range]`; a colon closes one alias only, so `:tada:tada:` has one.
fn aliases(text: &str, range: std::ops::Range<usize>, out: &mut Vec<(usize, usize, &str)>) {
    let bytes = &text.as_bytes()[..range.end];
    let mut at = range.start;
    while let Some(open) = bytes
        .get(at..)
        .and_then(|rest| rest.iter().position(|&b| b == b':'))
        .map(|i| at + i)
    {
        let name = bytes[open + 1..]
            .iter()
            .take_while(|&&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_+-".contains(&b))
            .count();
        let close = open + 1 + name;
        at = open + 1;
        if name == 0 || bytes.get(close) != Some(&b':') {
            continue;
        }
        // A bare address keeps its colons, or the link would point elsewhere.
        let word = text[..open].rsplit(char::is_whitespace).next();
        if word.is_some_and(|w| w.contains("://")) {
            continue;
        }
        if let Some(emoji) = table().get(&text[open + 1..close]) {
            out.push((open, close + 1 - open, emoji));
            at = close + 1;
        }
    }
}

/// `markdown` with the aliases of its prose as emoji, and what changed.
pub(crate) fn expand(markdown: &str) -> (Cow<'_, str>, Vec<Change>) {
    if !markdown.contains(':') {
        return (Cow::Borrowed(markdown), Vec::new());
    }
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_TASKLISTS;
    // Runs of prose; the parser cuts one at `_` and `*`.
    let mut runs: Vec<std::ops::Range<usize>> = Vec::new();
    let mut skip = 0usize;
    for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(_)) => skip += 1,
            Event::Start(Tag::Link {
                link_type: LinkType::Autolink,
                ..
            }) => skip += 1,
            Event::End(TagEnd::CodeBlock) => skip = skip.saturating_sub(1),
            Event::End(TagEnd::Link) => skip = skip.saturating_sub(1),
            Event::Text(_) if skip == 0 => match runs.last_mut() {
                Some(last) if last.end == range.start => last.end = range.end,
                _ => runs.push(range),
            },
            _ => {}
        }
    }
    let mut found = Vec::new();
    for run in runs {
        aliases(markdown, run, &mut found);
    }
    if found.is_empty() {
        return (Cow::Borrowed(markdown), Vec::new());
    }
    let mut out = String::with_capacity(markdown.len());
    let mut done = 0;
    let mut changes = Vec::with_capacity(found.len());
    for (at, len, emoji) in found {
        out.push_str(&markdown[done..at]);
        out.push_str(emoji);
        done = at + len;
        changes.push((at, len, emoji.len()));
    }
    out.push_str(&markdown[done..]);
    (Cow::Owned(out), changes)
}

#[cfg(test)]
mod tests {
    use super::{expand, source_offset};

    #[test]
    fn prose_aliases_become_emoji_and_code_keeps_them() {
        let shown = |s: &str| expand(s).0.into_owned();
        assert_eq!(
            shown(":bulb: *Suggestion:* keep `:bulb:` and :custom_team_icon:"),
            "\u{1f4a1} *Suggestion:* keep `:bulb:` and :custom_team_icon:"
        );
        assert_eq!(shown(":tada:tada:"), "\u{1f389}tada:");
        assert_eq!(shown("```\n:rocket:\n```"), "```\n:rocket:\n```");
        assert_eq!(
            shown("see https://x.dev/a:rocket:b"),
            "see https://x.dev/a:rocket:b"
        );
        assert_eq!(shown("12:30:45 :+1:"), "12:30:45 \u{1f44d}");
    }

    #[test]
    fn a_task_box_is_found_again_in_the_source() {
        let source = ":rocket: go\n\n- [ ] one";
        let (shown, changes) = expand(source);
        let at = shown.find("[ ]").unwrap_or_default();
        assert_eq!(
            source_offset(&changes, at),
            source.find("[ ]").unwrap_or_default()
        );
    }
}
