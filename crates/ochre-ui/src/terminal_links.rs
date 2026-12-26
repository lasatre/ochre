//! Links in terminal output, as T3 finds them (`packages/terminal-ghostty/src/links.ts`):
//! `http(s)` URLs, `file://` URIs and file paths, with the line and column a tool puts after one.
//! A few general patterns: a fix that needs to know which tool printed the line does not belong
//! here (T3's rule).
//!
//! Positions are characters (terminal columns). On top of T3's patterns: a path may use doubled
//! backslashes (a UNC share, or a Windows path escaped in JSON), and the folder in PowerShell's
//! prompt is a link even with spaces. Not ported: paths split across wrapped rows, which needs
//! the screen's wrap flags.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use fancy_regex::Regex;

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
}

pub fn is_terminal_url(value: &str) -> bool {
    let lower: String = value.chars().take(8).collect::<String>().to_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

// ---------------------------------------------------------------------------------------------
// Patterns

struct Patterns {
    url: Regex,
    file_url: Regex,
    file_url_position: Regex,
    powershell_prompt: Regex,
    quoted: Regex,
    spaced: Regex,
    path: Regex,
    position_after_path: Regex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(build_patterns)
}

fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("terminal link pattern {pattern}: {e}"))
}

fn build_patterns() -> Patterns {
    // Persian and other scripts join letters with zero-width characters.
    const WORD: &str = r"\p{L}\p{M}\p{N}_\u{200C}\u{200D}";
    // Route folders such as `[id]` and `(home)` are part of a path; `a.ts[4]` and `a.ts(3,7)`
    // are not.
    const ROUTE_PART: &str = r"(?:\[{1,2}[@W.\-]+\]{1,2}(?=[@W./\\\-])|\([@W.\-]+\)(?=[/\\]))";
    const LINE_AND_COLUMN: &str = r"(?::[0-9]+){0,2}";
    let expand = |pattern: &str| {
        let pattern = pattern
            .replace("@TOKEN_START", r"(?<![@W.~@$+\-/\\])")
            .replace("@PATH_CHAR", r"(?:[@W.~@$+\-#=%]|@ROUTE)")
            .replace("@ROUTE", ROUTE_PART)
            .replace("@FIRST", r"[@W.~@$+\-]")
            .replace("@LINE", LINE_AND_COLUMN)
            .replace("@W", WORD);
        compile(&pattern)
    };
    Patterns {
        url: expand(
            r"(?i)https?://(?:[@W\-.~:/?#@!$&*+,;=%]|\([^\s()]*\)|\[[^\s\[\]]*\])+(?<![.,:;!?*])",
        ),
        file_url: expand(r#"(?i)file://[^\s"'`<>()]+(?<![.,:;!?*])"#),
        file_url_position: expand(r":([0-9]+)(?::([0-9]+))?$"),
        // The default PowerShell prompt delimits its unquoted path with `PS ` and `>`.
        powershell_prompt: expand(r"^PS ((?:[A-Za-z]:[\\/]|\\\\|/)[^>\r\n]*)>"),
        quoted: expand(
            r#"(?<![@W])(["'`])((?:(?!\1).)*?(?:[/\\](?:(?!\1).)*|\.\p{L}[@W]*@LINE))\1(?![@W])"#,
        ),
        // An unquoted path from a root may hold spaces, up to its file extension.
        spaced: expand(
            r#"@TOKEN_START(?:[A-Za-z]:|~|\.{1,2})?[/\\](?:[^\s:"'`<>|]| (?=[\p{L}\p{N}(\[]))+?\.\p{L}[@W]*(?=\.?(?:[\s:,;()\]]|$))@LINE"#,
        ),
        // `dir/file`, `/dir`, `~/dir`, `../..` or `C:\dir`, or a lone `file.ext` that a position
        // follows.
        path: expand(
            r"@TOKEN_START(@ROUTE)?(?:(?:[A-Za-z]:|@FIRST+)?(?:(?:/|\\{1,2})@PATH_CHAR+)+(?:(?<!\.)|(?<=[/\\]\.)|(?<=[/\\]\.\.))|@FIRST*\.\p{L}[@W]*(?=:[0-9]|\([0-9]+[,:)]|[,:]?(?: on)? line [0-9]))@LINE",
        ),
        // `(3,7)`, `(3:7)` or `(3)`, or `, line 3`, ` on line 3` and `: line 3`, right after a path.
        position_after_path: expand(
            r#"^(?:\(([0-9]+)(?:[,:] ?([0-9]+))?\)|["'`]?[,:]?(?: on)? line ([0-9]+)\b)"#,
        ),
    }
}

// ---------------------------------------------------------------------------------------------
// The whole line

/// A `file:` URL names a file of this machine when its path starts after an empty host or
/// `localhost`. Anything else, an encoded separator included, could reach a network share.
fn is_local_file_url(url: &str) -> bool {
    let lower = url.to_lowercase();
    let rest = &lower["file://".len()..];
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    path.len() > 1
        && path.starts_with('/')
        && !["//", "/\\", "/%2f", "/%5c"]
            .iter()
            .any(|p| path.starts_with(p))
        && !path.contains("%00")
}

/// The links of one line of output. Matches may overlap; the first one that names something is
/// the link (T3's `extractTerminalLinks`).
pub fn extract_links(line: &str) -> Vec<LinkMatch> {
    let p = patterns();
    let column = |byte: usize| line[..byte].chars().count();
    let matched = |kind, text: String, start: usize, end: usize| LinkMatch {
        kind,
        text,
        start: column(start),
        end: column(end),
    };
    let mut links: Vec<LinkMatch> = Vec::new();
    // Byte ranges of the URLs, which hold no paths.
    let mut urls: Vec<(usize, usize)> = Vec::new();
    for m in p.url.find_iter(line).flatten() {
        urls.push((m.start(), m.end()));
        links.push(matched(
            LinkKind::Url,
            m.as_str().to_owned(),
            m.start(),
            m.end(),
        ));
    }
    for m in p.file_url.find_iter(line).flatten() {
        urls.push((m.start(), m.end()));
        if !is_local_file_url(m.as_str()) {
            continue;
        }
        let mut text = m.as_str().to_owned();
        if let Ok(Some(position)) = p.file_url_position.captures(m.as_str())
            && let Some(whole) = position.get(0)
            && let Some(row) = position.get(1)
        {
            let column = position
                .get(2)
                .map_or(String::new(), |c| format!("C{}", c.as_str()));
            text = format!("{}#L{}{column}", &m.as_str()[..whole.start()], row.as_str());
        }
        links.push(matched(LinkKind::Path, text, m.start(), m.end()));
    }

    let mut add_path = |path: &str, start: usize| {
        let end = start + path.len();
        if urls.iter().any(|&(from, to)| start < to && from < end) {
            return;
        }
        let ends_in_number = path
            .trim_end_matches(|c: char| c.is_ascii_digit())
            .strip_suffix(':')
            .is_some_and(|head| head.len() + 1 < path.len());
        let mut text = path.to_owned();
        if !ends_in_number && let Ok(Some(position)) = p.position_after_path.captures(&line[end..])
        {
            for number in [position.get(1).or_else(|| position.get(3)), position.get(2)]
                .into_iter()
                .flatten()
            {
                text.push(':');
                text.push_str(number.as_str());
            }
        }
        links.push(matched(LinkKind::Path, text, start, end));
    };
    if let Ok(Some(prompt)) = p.powershell_prompt.captures(line)
        && let Some(folder) = prompt.get(1)
    {
        add_path(folder.as_str(), folder.start());
    }
    // The path pattern already finds a quoted `dir/file` without these characters.
    for quoted in p.quoted.captures_iter(line).flatten() {
        if let Some(path) = quoted.get(2)
            && (path.as_str().contains([' ', ',', '\'']) || !path.as_str().contains(['/', '\\']))
        {
            add_path(path.as_str(), path.start());
        }
    }
    for m in p.spaced.find_iter(line).flatten() {
        if m.as_str().contains(' ') {
            add_path(m.as_str(), m.start());
        }
    }
    for found in p.path.captures_iter(line).flatten() {
        let Some(path) = found.get(0) else { continue };
        add_path(path.as_str(), path.start());
        // It may be a tag instead, as in `[ERROR]src/a.ts`.
        if let Some(folder) = found.get(1) {
            add_path(&path.as_str()[folder.as_str().len()..], folder.end());
        }
    }
    links
}

// ---------------------------------------------------------------------------------------------
// Targets

/// A path link as a place: the file and the line and column after its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathTarget {
    pub path: PathBuf,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(byte) = std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A `file://` link's file and its `#L12C3` position.
fn file_url_target(text: &str) -> PathTarget {
    let rest = &text["file://".len()..];
    let rest = rest
        .get(..9)
        .filter(|h| h.eq_ignore_ascii_case("localhost"))
        .map_or(rest, |_| &rest[9..]);
    let (path, hash) = rest.split_once('#').unwrap_or((rest, ""));
    let decoded = percent_decode(path);
    // `/C:/work/a.rs` is the drive path `C:/work/a.rs`.
    let b = decoded.as_bytes();
    let file = if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        decoded[1..].to_owned()
    } else {
        decoded
    };
    let number = |marker: char| {
        hash.split_once(marker).and_then(|(_, rest)| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        })
    };
    PathTarget {
        path: crate::host_fs::host_path(&file),
        line: number('L'),
        column: number('C'),
    }
}

/// Reads `text` as a path under `cwd` (`~` is the home folder), splitting off its position. A
/// `file://` link names the exact filename, so only its `#L12C3` hash is a position.
pub fn resolve_path_target(text: &str, cwd: &Path, home: Option<&Path>) -> PathTarget {
    if text
        .get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file://"))
    {
        return file_url_target(text);
    }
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
        _ => crate::host_fs::host_path(&name),
    };
    let path = if crate::host_fs::is_absolute(&expanded, cwd) {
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

    fn texts(line: &str) -> Vec<String> {
        extract_links(line).into_iter().map(|m| m.text).collect()
    }

    /// Lines with the links T3's own `extractTerminalLinks` returned for them (its test cases
    /// and the lines Ochre had before), read from the real function. One line, with a UNC share
    /// holding a space, has one more link than T3 returns (Ochre's doubled backslashes).
    #[test]
    fn t3_cases_agree() {
        #[derive(serde::Deserialize)]
        struct Case {
            line: String,
            links: Vec<Expected>,
        }
        #[derive(serde::Deserialize)]
        struct Expected {
            kind: String,
            text: String,
            start: usize,
            end: usize,
        }
        let cases: Vec<Case> =
            serde_json::from_str(include_str!("terminal_links_cases.json")).expect("cases");
        assert!(cases.len() > 250);
        let mut failures = Vec::new();
        for case in &cases {
            let got = extract_links(&case.line);
            let want: Vec<LinkMatch> = case
                .links
                .iter()
                .map(|e| LinkMatch {
                    kind: if e.kind == "url" {
                        LinkKind::Url
                    } else {
                        LinkKind::Path
                    },
                    text: e.text.clone(),
                    start: e.start,
                    end: e.end,
                })
                .collect();
            if got != want {
                failures.push(format!("{:?}\n  want {want:?}\n  got  {got:?}", case.line));
            }
        }
        assert!(
            failures.is_empty(),
            "{} of {} cases differ:\n{}",
            failures.len(),
            cases.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn ochre_links_more_windows_paths_than_t3() {
        // A UNC share, and a Windows path escaped in JSON.
        assert_eq!(
            texts(r"see \\server\share\a.txt:3"),
            [r"\\server\share\a.txt:3"]
        );
        assert_eq!(
            texts(r#"{"file": "C:\\Users\\me\\a.ts"}"#),
            [r"C:\\Users\\me\\a.ts"]
        );
        // The folder in PowerShell's prompt comes first, spaces and all.
        assert_eq!(
            texts(r"PS C:\Users\me\My Project> ")[0],
            r"C:\Users\me\My Project"
        );
        // A `file:` URL that would reach a share is not a link.
        assert!(texts("file://server/share/a.txt").is_empty());
        assert!(texts("file:///%5cserver/share/a.txt").is_empty());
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
        for text in ["12345…", "src/a…/b.rs", "→→→", "file:/…", "…"] {
            assert_eq!(
                resolve_path_target(text, cwd, None).path,
                cwd.join(text),
                "a character across the seventh byte"
            );
        }
    }

    #[test]
    fn a_file_url_names_the_exact_file() {
        let cwd = Path::new("/work");
        assert_eq!(
            resolve_path_target("file:///tmp/my%20dir/a:b.rs#L12C3", cwd, None),
            PathTarget {
                path: PathBuf::from("/tmp/my dir/a:b.rs"),
                line: Some(12),
                column: Some(3)
            }
        );
        assert_eq!(
            resolve_path_target("file://localhost/C:/x/a.rs", cwd, None).path,
            PathBuf::from("C:/x/a.rs")
        );
    }
}
