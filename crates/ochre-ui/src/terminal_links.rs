//! Links in terminal output, as T3 finds them (`apps/web/src/terminal-links.ts`): `http(s)` URLs
//! and file paths, with the `:line:col` a compiler or grep puts after one.
//!
//! T3 matches with regular expressions that use look-behind; here a small scanner reads the
//! same shapes. Not ported: paths split across wrapped lines, `host:port`-style SCP remotes
//! (their tails are not linked because a path must exist to be linked, which this crate's
//! callers check), and the PowerShell prompt path.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Url,
    Path,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkMatch {
    pub kind: LinkKind,
    pub text: String,
    /// Character positions in the line (terminal columns), `end` exclusive.
    pub start: usize,
    pub end: usize,
    /// A shorter reading to try when `text` is no file: the text cut after its position.
    pub fallback: Option<(String, usize)>,
}

pub fn is_terminal_url(value: &str) -> bool {
    let lower: String = value.chars().take(8).collect::<String>().to_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '_' | '$' | '+' | '@' | '-')
}

/// What ends a token: T3's `[^\s"'`<>]`.
fn is_token(c: char) -> bool {
    !c.is_whitespace() && !matches!(c, '"' | '\'' | '`' | '<' | '>')
}

fn is_sep(c: char) -> bool {
    c == '/' || c == '\\'
}

fn starts_with_ci(chars: &[char], at: usize, pattern: &str) -> bool {
    pattern.chars().enumerate().all(|(k, p)| {
        chars
            .get(at + k)
            .is_some_and(|c| c.eq_ignore_ascii_case(&p))
    })
}

/// T3's `trimClosingDelimiters`: trailing punctuation, then closers with no opener.
fn trim_closing(token: &[char], path: bool) -> usize {
    let punctuation: &[char] = if path {
        &['.', ',', ';', ':', '!', '?']
    } else {
        &['.', ',', ';', '!', '?']
    };
    let mut end = token.len();
    while end > 0 && punctuation.contains(&token[end - 1]) {
        end -= 1;
    }
    let count = |c: char, upto: usize| token[..upto].iter().filter(|x| **x == c).count() as i64;
    let mut excess = [(')', '('), (']', '['), ('}', '{')]
        .map(|(close, open)| (close, count(close, end) - count(open, end)));
    while end > 0 {
        let last = token[end - 1];
        match excess.iter_mut().find(|(close, _)| *close == last) {
            Some((_, e)) if *e > 0 => {
                *e -= 1;
                end -= 1;
            }
            _ => break,
        }
    }
    end
}

fn digits_at(chars: &[char], at: usize) -> usize {
    chars[at.min(chars.len())..]
        .iter()
        .take_while(|c| c.is_ascii_digit())
        .count()
}

/// `(:\d+){min..=max}` at `at`; the end of what matched, as many as there are.
fn positions_at(chars: &[char], at: usize, max: usize) -> Option<usize> {
    let mut end = at;
    let mut groups = 0;
    while groups < max && chars.get(end) == Some(&':') {
        let n = digits_at(chars, end + 1);
        if n == 0 {
            break;
        }
        end += 1 + n;
        groups += 1;
    }
    (groups > 0).then_some(end)
}

fn urls(chars: &[char]) -> Vec<LinkMatch> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let scheme = if starts_with_ci(chars, i, "https://") {
            8
        } else if starts_with_ci(chars, i, "http://") {
            7
        } else {
            i += 1;
            continue;
        };
        let rest = chars[i + scheme..]
            .iter()
            .take_while(|c| is_token(**c))
            .count();
        if rest == 0 {
            i += scheme;
            continue;
        }
        let token = &chars[i..i + scheme + rest];
        let end = trim_closing(token, false);
        if end > 0 {
            out.push(LinkMatch {
                kind: LinkKind::Url,
                text: token[..end].iter().collect(),
                start: i,
                end: i + end,
                fallback: None,
            });
        }
        i += scheme + rest;
    }
    out
}

/// Ranges of `scheme://...` tails (`redis://host/0`, `file:///a`): not paths. One-letter
/// schemes stay drives.
fn scheme_ranges(chars: &[char]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 2 < chars.len() {
        if chars[i] == ':' && chars[i + 1] == '/' && chars[i + 2] == '/' {
            let mut s = i;
            while s > 0
                && (chars[s - 1].is_ascii_alphanumeric() || matches!(chars[s - 1], '+' | '.' | '-'))
            {
                s -= 1;
            }
            if i - s >= 2 && chars[s].is_ascii_alphabetic() {
                let end = i + 3 + chars[i + 3..].iter().take_while(|c| is_token(**c)).count();
                out.push((s, end));
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out.extend(scp_tails(chars));
    out
}

/// The tail of an SCP-style Git remote, `git@github.com:acme/widgets.git`, after its colon.
fn scp_tails(chars: &[char]) -> Vec<(usize, usize)> {
    let name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '-');
    let mut out = Vec::new();
    for (j, c) in chars.iter().enumerate() {
        if *c != ':' {
            continue;
        }
        let host = chars[..j].iter().rev().take_while(|c| name(**c)).count();
        let at = j - host;
        if host == 0 || at == 0 || chars[at - 1] != '@' {
            continue;
        }
        let user = chars[..at - 1]
            .iter()
            .rev()
            .take_while(|c| name(**c))
            .count();
        let tail = chars[j + 1..].iter().take_while(|c| is_token(**c)).count();
        if user > 0 && tail > 0 {
            out.push((j + 1, j + 1 + tail));
        }
    }
    out
}

fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// The length of a path prefix at `at`: `~/`, `./`, `../`, `/`, `C:\` or `\\`.
fn prefix_len(chars: &[char], at: usize) -> Option<usize> {
    let c = |k: usize| chars.get(at + k).copied();
    match c(0)? {
        '~' if c(1).is_some_and(is_sep) => Some(2),
        '.' if c(1).is_some_and(is_sep) => Some(2),
        '.' if c(1) == Some('.') && c(2).is_some_and(is_sep) => Some(3),
        '/' => Some(1),
        '\\' if c(1) == Some('\\') => Some(2),
        d if d.is_ascii_alphabetic() && c(1) == Some(':') && c(2).is_some_and(is_sep) => Some(3),
        _ => None,
    }
}

/// A bare relative path from `at`: `dir/file.ext`, with `[param]` segments, then an optional
/// position. The caller checked the boundary before it.
fn bare_path_end(chars: &[char], at: usize) -> Option<usize> {
    let word = |from: usize| from + chars[from..].iter().take_while(|c| is_word(**c)).count();
    let first = word(at);
    if first == at {
        return None;
    }
    let mut end = first;
    let mut segments = 0;
    loop {
        if !chars.get(end).is_some_and(|c| is_sep(*c)) {
            break;
        }
        let from = end + 1;
        let next = if chars.get(from) == Some(&'[') {
            let close = chars[from..].iter().position(|c| *c == ']')?;
            from + close + 1
        } else {
            word(from)
        };
        if next == from {
            break;
        }
        end = next;
        segments += 1;
    }
    if segments > 0 {
        return Some(positions_at(chars, end, 2).unwrap_or(end));
    }
    // `main.rs:10:5`: a file name needs both numbers to stand alone.
    let name = &chars[at..first];
    let dot = name.iter().rposition(|c| *c == '.')?;
    if dot == 0 || !name.get(dot + 1).is_some_and(|c| c.is_alphabetic()) {
        return None;
    }
    let with_two = positions_at(chars, first, 2)?;
    let numbers = chars[first..with_two].iter().filter(|c| **c == ':').count();
    (numbers == 2).then_some(with_two)
}

fn bare_boundary(chars: &[char], at: usize) -> bool {
    at == 0 || !is_word(chars[at - 1])
}

/// The text after a path's first `:line` (or `:line:col`) that is followed by more text, as
/// grep prints `./a.js:1:function`; `None` when there is no such cut.
fn cut_before_text(text: &[char]) -> Option<usize> {
    let mut j = 1;
    while j < text.len() {
        if text[j] == ':' && digits_at(text, j + 1) > 0 {
            for groups in [2, 1] {
                if let Some(end) = positions_at(text, j, groups)
                    && text.get(end) == Some(&':')
                    && text[j..end].iter().filter(|c| **c == ':').count() == groups
                {
                    return Some(end);
                }
            }
        }
        j += 1;
    }
    None
}

/// `/a.cs(1,2)` and `/a.cs(1)` read as `/a.cs:1:2` and `/a.cs:1`.
fn parenthesized_position(text: &[char]) -> Option<(usize, String)> {
    if text.last() != Some(&')') {
        return None;
    }
    let open = text.iter().rposition(|c| *c == '(')?;
    if open == 0 || is_sep(text[open - 1]) {
        return None;
    }
    let inner: String = text[open + 1..text.len() - 1].iter().collect();
    let mut parts = inner.split(',');
    let row = parts
        .next()
        .filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))?;
    let column = parts.next();
    if parts.next().is_some()
        || column.is_some_and(|c| c.is_empty() || !c.chars().all(|x| x.is_ascii_digit()))
    {
        return None;
    }
    let head: String = text[..open].iter().collect();
    Some((
        open,
        match column {
            Some(c) => format!("{head}:{row}:{c}"),
            None => format!("{head}:{row}"),
        },
    ))
}

/// Maven's `/A.java:[12,4]` and `/A.java:[12]`, read as `/A.java:12:4` and `/A.java:12`.
fn bracketed_position(text: &[char]) -> Option<String> {
    if text.last() != Some(&']') {
        return None;
    }
    let open = text.iter().rposition(|c| *c == '[')?;
    if open == 0 || text[open - 1] != ':' || open < 2 || is_sep(text[open - 2]) {
        return None;
    }
    let inner: String = text[open + 1..text.len() - 1].iter().collect();
    let mut parts = inner.split(',');
    let row = parts
        .next()
        .filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))?;
    let column = parts.next();
    if parts.next().is_some()
        || column.is_some_and(|c| c.is_empty() || !c.chars().all(|x| x.is_ascii_digit()))
    {
        return None;
    }
    let head: String = text[..open - 1].iter().collect();
    Some(match column {
        Some(c) => format!("{head}:{row}:{c}"),
        None => format!("{head}:{row}"),
    })
}

/// .NET's `/A.cs:line 29`: the candidate stops at the space, so the number is read from the
/// text after it.
fn line_word_position(text: &[char], after: &[char]) -> Option<String> {
    let head = text.strip_suffix(&['l', 'i', 'n', 'e'])?;
    let head = head.strip_suffix(&[':'])?;
    if head.is_empty() || head.last().is_some_and(|c| is_sep(*c)) {
        return None;
    }
    let rest = after.strip_prefix(&[' '])?;
    let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
    let boundary = rest
        .get(digits)
        .is_none_or(|c| !(c.is_alphanumeric() || *c == '_'));
    if digits == 0 || !boundary {
        return None;
    }
    let row: String = rest[..digits].iter().collect();
    Some(format!("{}:{row}", head.iter().collect::<String>()))
}

/// pdb's `/a.py(3)f()` and `/a.py(3)f()->None` (the token stops at `>`): the file and line
/// before the function name, and where they end.
fn position_before_function(text: &[char]) -> Option<(String, usize)> {
    let tail = text.strip_suffix(&['-']).unwrap_or(text);
    let tail = tail.strip_suffix(&['(', ')'][..]).or_else(|| {
        (tail.len() >= 2 && tail[tail.len() - 2..] == ['(', ')']).then(|| &tail[..tail.len() - 2])
    })?;
    let name = tail
        .iter()
        .rev()
        .take_while(|c| c.is_alphanumeric() || **c == '_')
        .count();
    let upto = tail.len() - name;
    if name == 0 || upto == 0 || tail[upto - 1] != ')' {
        return None;
    }
    let open = tail[..upto].iter().rposition(|c| *c == '(')?;
    let row = &tail[open + 1..upto - 1];
    if open < 2
        || row.is_empty()
        || !row.iter().all(|c| c.is_ascii_digit())
        || is_sep(tail[open - 1])
    {
        return None;
    }
    let head: String = tail[..open].iter().collect();
    let row: String = row.iter().collect();
    Some((format!("{head}:{row}"), upto))
}

fn paths(chars: &[char], taken: &[(usize, usize)]) -> Vec<LinkMatch> {
    let mut out: Vec<LinkMatch> = Vec::new();
    let mut blocked: Vec<(usize, usize)> = taken.to_vec();
    blocked.extend(scheme_ranges(chars));
    let free = |range: (usize, usize), blocked: &[(usize, usize)]| {
        !blocked.iter().any(|b| overlaps(range, *b))
    };

    // Quoted paths first: `"src/a.rs"`, `'./a b/c.txt':12`.
    let mut i = 0;
    while i < chars.len() {
        let quote = chars[i];
        if !matches!(quote, '"' | '\'' | '`') {
            i += 1;
            continue;
        }
        let Some(close) = chars[i + 1..]
            .iter()
            .position(|c| *c == quote)
            .map(|p| i + 1 + p)
        else {
            i += 1;
            continue;
        };
        let inner = &chars[i + 1..close];
        let shaped = !inner.is_empty()
            && (prefix_len(inner, 0).is_some()
                || inner
                    .iter()
                    .position(|c| is_sep(*c))
                    .is_some_and(|p| p > 0 && inner[..p].iter().all(|c| is_word(*c) || *c == ' '))
                || (inner.iter().all(|c| is_word(*c) || *c == ' ')
                    && inner.iter().rposition(|c| *c == '.').is_some_and(|d| {
                        d > 0
                            && d + 1 < inner.len()
                            && inner[d + 1..]
                                .iter()
                                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
                    })));
        if shaped {
            let position_end = positions_at(chars, close + 1, 2).unwrap_or(close + 1);
            let position: String = chars[close + 1..position_end].iter().collect();
            let text: String = inner.iter().collect::<String>() + &position;
            let range = (
                i + 1,
                close + 1 + position.chars().count() + usize::from(!position.is_empty()),
            );
            if free(range, &blocked) {
                blocked.push((i + 1, position_end.max(close)));
                out.push(LinkMatch {
                    kind: LinkKind::Path,
                    text,
                    start: i + 1,
                    end: range.1,
                    fallback: None,
                });
                i = position_end.max(close + 1);
                continue;
            }
        }
        i = close + 1;
    }
    blocked.extend(out.iter().map(|m| (m.start, m.end)));

    let mut i = 0;
    while i < chars.len() {
        let candidate = if let Some(len) = prefix_len(chars, i) {
            let rest = chars[i + len..]
                .iter()
                .take_while(|c| is_token(**c))
                .count();
            (rest > 0).then_some(i + len + rest)
        } else if bare_boundary(chars, i) {
            bare_path_end(chars, i)
        } else {
            None
        };
        let Some(raw_end) = candidate else {
            i += 1;
            continue;
        };
        let token = &chars[i..raw_end];
        let trimmed = trim_closing(token, true);
        if trimmed == 0 || !free((i, i + trimmed), &blocked) {
            i = raw_end.max(i + 1);
            continue;
        }
        let text_chars = &token[..trimmed];
        let mut text: String = text_chars.iter().collect();
        let mut fallback = None;
        if let Some(cut) = cut_before_text(text_chars)
            && !text_chars[cut..]
                .iter()
                .all(|c| *c == ':' || c.is_ascii_digit())
        {
            fallback = Some((text_chars[..cut].iter().collect::<String>(), i + cut));
        } else if let Some((_, located)) = parenthesized_position(text_chars) {
            fallback = Some((located, i + trimmed));
        } else if let Some(located) = bracketed_position(text_chars) {
            fallback = Some((located, i + trimmed));
        } else if let Some(located) = line_word_position(text_chars, &chars[i + trimmed..]) {
            fallback = Some((located, i + trimmed));
        } else if let Some((located, end)) = position_before_function(text_chars) {
            fallback = Some((located, i + end));
        }
        if text.is_empty() {
            i = raw_end;
            continue;
        }
        text.shrink_to_fit();
        out.push(LinkMatch {
            kind: LinkKind::Path,
            text,
            start: i,
            end: i + trimmed,
            fallback,
        });
        blocked.push((i, i + trimmed));
        i = raw_end.max(i + 1);
    }
    out.sort_by_key(|m| m.start);
    out
}

/// T3's `extractTerminalLinks`: every URL and file path of one line of output, in order.
pub fn extract_links(line: &str) -> Vec<LinkMatch> {
    let chars: Vec<char> = line.chars().collect();
    let mut found = urls(&chars);
    let taken: Vec<(usize, usize)> = found.iter().map(|m| (m.start, m.end)).collect();
    found.extend(paths(&chars, &taken));
    found.sort_by_key(|m| m.start);
    found
}

/// The link under a column of the line.
pub fn link_at(line: &str, column: usize) -> Option<LinkMatch> {
    extract_links(line)
        .into_iter()
        .find(|m| (m.start..m.end).contains(&column))
}

/// A path link as a place: the file and the line and column after its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathTarget {
    pub path: PathBuf,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

/// Reads `text` as a path under `cwd` (`~` is the home folder), splitting off its position.
pub fn resolve_path_target(text: &str, cwd: &Path, home: Option<&Path>) -> PathTarget {
    let chars: Vec<char> = text.chars().collect();
    let mut name_end = chars.len();
    let mut numbers = Vec::new();
    for _ in 0..2 {
        let digits = chars[..name_end]
            .iter()
            .rev()
            .take_while(|c| c.is_ascii_digit())
            .count();
        if digits > 0 && name_end > digits + 1 && chars[name_end - digits - 1] == ':' {
            numbers.push(
                chars[name_end - digits..name_end]
                    .iter()
                    .collect::<String>(),
            );
            name_end -= digits + 1;
        } else {
            break;
        }
    }
    numbers.reverse();
    let name: String = chars[..name_end].iter().collect();
    let expanded = match (
        name.strip_prefix("~/").or_else(|| name.strip_prefix("~\\")),
        home,
    ) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(&name),
    };
    let path = if expanded.is_absolute() {
        expanded
    } else {
        cwd.join(expanded)
    };
    PathTarget {
        path,
        line: numbers.first().and_then(|n| n.parse().ok()),
        column: numbers.get(1).and_then(|n| n.parse().ok()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(line: &str) -> Vec<(LinkKind, String)> {
        extract_links(line)
            .into_iter()
            .map(|m| (m.kind, m.text))
            .collect()
    }

    fn url(text: &str) -> (LinkKind, String) {
        (LinkKind::Url, text.to_owned())
    }

    fn path(text: &str) -> (LinkKind, String) {
        (LinkKind::Path, text.to_owned())
    }

    #[test]
    fn urls_drop_trailing_punctuation_and_unbalanced_closers() {
        assert_eq!(
            texts("open https://example.com/a?b=1."),
            [url("https://example.com/a?b=1")]
        );
        assert_eq!(
            texts("(see http://localhost:3000/x), then"),
            [url("http://localhost:3000/x")]
        );
        assert_eq!(
            texts("https://en.wikipedia.org/wiki/Rust_(language)"),
            [url("https://en.wikipedia.org/wiki/Rust_(language)")]
        );
        assert_eq!(texts("[https://a.dev/x]"), [url("https://a.dev/x")]);
        assert_eq!(texts("<https://a.dev/x>"), [url("https://a.dev/x")]);
        assert_eq!(texts("HTTPS://A.DEV"), [url("HTTPS://A.DEV")]);
        assert!(texts("http://").is_empty());
    }

    #[test]
    fn url_columns_are_characters() {
        let m = &extract_links("é https://a.dev ok")[0];
        assert_eq!((m.start, m.end), (2, 15));
        assert_eq!(
            link_at("é https://a.dev ok", 3).map(|m| m.text),
            Some("https://a.dev".into())
        );
        assert_eq!(link_at("é https://a.dev ok", 16), None);
    }

    #[test]
    fn prefixed_paths_keep_their_position() {
        assert_eq!(
            texts("error in ./src/main.rs:12:5: bad"),
            [path("./src/main.rs:12:5")]
        );
        assert_eq!(texts("at /usr/lib/x.so."), [path("/usr/lib/x.so")]);
        assert_eq!(
            texts("C:\\Users\\me\\a.txt"),
            [path("C:\\Users\\me\\a.txt")]
        );
        assert_eq!(texts("~/notes.md"), [path("~/notes.md")]);
        assert_eq!(texts("../a/b"), [path("../a/b")]);
    }

    #[test]
    fn bare_paths_need_a_directory_or_two_numbers() {
        assert_eq!(texts("edit src/lib.rs now"), [path("src/lib.rs")]);
        assert_eq!(texts("main.rs:10:5 failed"), [path("main.rs:10:5")]);
        assert_eq!(texts("app/[id]/page.tsx:3"), [path("app/[id]/page.tsx:3")]);
        // Prose and host:port stay text.
        assert!(texts("this is main.rs and localhost:3000").is_empty());
        assert!(texts("version 1.2.3").is_empty());
    }

    #[test]
    fn quoted_paths_may_hold_spaces() {
        assert_eq!(
            texts("open \"./my dir/a b.txt\" now"),
            [path("./my dir/a b.txt")]
        );
        assert_eq!(texts("see 'a.rs':12"), [path("a.rs:12")]);
        assert!(texts("say \"hello world\"").is_empty());
    }

    #[test]
    fn scheme_urls_are_not_paths() {
        assert_eq!(texts("redis://host/0 and file:///a/b"), []);
        assert_eq!(texts("git@github.com:acme/w.git"), []);
    }

    #[test]
    fn a_path_followed_by_text_reads_shorter_when_it_is_no_file() {
        let m = &extract_links("./a.js:1:function f()")[0];
        assert_eq!(m.text, "./a.js:1:function");
        assert_eq!(m.fallback, Some(("./a.js:1".to_owned(), 8)));
        let m = &extract_links("main.c:10:5")[0];
        assert_eq!(m.fallback, None);
        let m = &extract_links("/src/a.cs(12,4)")[0];
        assert_eq!(m.fallback, Some(("/src/a.cs:12:4".to_owned(), 15)));
    }

    #[test]
    fn targets_split_the_position_and_join_the_folder() {
        let cwd = Path::new("/work");
        let home = Path::new("/home/me");
        assert_eq!(
            resolve_path_target("src/a.rs:12:3", cwd, Some(home)),
            PathTarget {
                path: PathBuf::from("/work/src/a.rs"),
                line: Some(12),
                column: Some(3)
            }
        );
        assert_eq!(
            resolve_path_target("~/n.md", cwd, Some(home)).path,
            PathBuf::from("/home/me/n.md")
        );
        assert_eq!(resolve_path_target("/etc/x:7", cwd, None).line, Some(7));
        assert_eq!(resolve_path_target("a.rs", cwd, None).line, None);
    }

    #[test]
    fn compiler_position_formats_read_as_positions() {
        let m = &extract_links("[ERROR] /src/A.java:[12,4] cannot find")[0];
        assert_eq!(m.fallback, Some(("/src/A.java:12:4".to_owned(), 26)));
        let m = &extract_links("   at X.Y() in /src/A.cs:line 29")[0];
        assert_eq!(m.text, "/src/A.cs:line");
        assert_eq!(m.fallback, Some(("/src/A.cs:29".to_owned(), 29)));
        assert_eq!(extract_links("in /src/A.cs:line x")[0].fallback, None);
        let m = &extract_links("> /tmp/a.py(3)f()->None")[0];
        assert_eq!(m.fallback, Some(("/tmp/a.py:3".to_owned(), 14)));
        let m = &extract_links("> /tmp/a.py(3)f()")[0];
        assert_eq!(m.fallback, Some(("/tmp/a.py:3".to_owned(), 14)));
    }
}
