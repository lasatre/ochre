//! Finds `t!` and `msg!` calls in Rust source, as `gt generate` finds `gt()` and `msg()` calls
//! in T3's TypeScript. A small lexer skips comments, strings and char literals so that macro
//! names inside them do not count.

use std::path::Path;

use anyhow::{Context, Result};

use crate::key::Format;

/// One marked string.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Call {
    pub format: Format,
    pub source: String,
    pub context: Option<String>,
    pub file: String,
    pub line: usize,
}

/// A `t!` or `msg!` call whose first argument is not a string literal, so it has no key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unscannable {
    pub file: String,
    pub line: usize,
}

#[derive(Debug, Default)]
pub struct Scan {
    pub calls: Vec<Call>,
    pub unscannable: Vec<Unscannable>,
}

struct Lexer<'a> {
    chars: Vec<char>,
    index: usize,
    file: &'a str,
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Lexer<'_> {
    fn at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.index + offset).copied()
    }

    fn line(&self, index: usize) -> usize {
        1 + self.chars[..index.min(self.chars.len())]
            .iter()
            .filter(|c| **c == '\n')
            .count()
    }

    fn skip_space(&mut self) {
        while self.at(0).is_some_and(char::is_whitespace) {
            self.index += 1;
        }
    }

    /// Skips a block comment, which Rust allows to nest.
    fn skip_block_comment(&mut self) {
        let mut depth = 0;
        while self.index < self.chars.len() {
            if self.at(0) == Some('/') && self.at(1) == Some('*') {
                depth += 1;
                self.index += 2;
            } else if self.at(0) == Some('*') && self.at(1) == Some('/') {
                depth -= 1;
                self.index += 2;
                if depth == 0 {
                    return;
                }
            } else {
                self.index += 1;
            }
        }
    }

    /// Reads a `"…"` literal, the cursor on its opening quote, decoding Rust's escapes.
    fn string(&mut self) -> Option<String> {
        self.index += 1;
        let mut out = String::new();
        while let Some(c) = self.at(0) {
            self.index += 1;
            match c {
                '"' => return Some(out),
                '\\' => {
                    let escaped = self.at(0)?;
                    self.index += 1;
                    match escaped {
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        '0' => out.push('\0'),
                        '\\' | '\'' | '"' => out.push(escaped),
                        'x' => {
                            let hex: String = (0..2).filter_map(|i| self.at(i)).collect();
                            self.index += 2;
                            out.push(char::from(u8::from_str_radix(&hex, 16).ok()?));
                        }
                        'u' => {
                            self.index += 1; // the `{`
                            let mut hex = String::new();
                            while let Some(d) = self.at(0) {
                                self.index += 1;
                                if d == '}' {
                                    break;
                                }
                                hex.push(d);
                            }
                            out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                        }
                        // A backslash at the end of a line drops the newline and the
                        // indentation after it.
                        '\n' | '\r' => {
                            self.skip_space();
                        }
                        _ => return None,
                    }
                }
                _ => out.push(c),
            }
        }
        None
    }

    /// Reads a raw string, the cursor on the first `#` or the opening quote.
    fn raw_string(&mut self) -> Option<String> {
        let mut hashes = 0;
        while self.at(0) == Some('#') {
            hashes += 1;
            self.index += 1;
        }
        if self.at(0) != Some('"') {
            return None;
        }
        self.index += 1;
        let mut out = String::new();
        while let Some(c) = self.at(0) {
            if c == '"' && (1..=hashes).all(|i| self.at(i) == Some('#')) {
                self.index += 1 + hashes;
                return Some(out);
            }
            out.push(c);
            self.index += 1;
        }
        None
    }

    /// A string literal at the cursor, plain or raw.
    fn literal(&mut self) -> Option<String> {
        match self.at(0)? {
            '"' => self.string(),
            'r' if matches!(self.at(1), Some('"' | '#')) => {
                self.index += 1;
                self.raw_string()
            }
            _ => None,
        }
    }

    fn ident(&mut self) -> String {
        let start = self.index;
        while self.at(0).is_some_and(is_ident) {
            self.index += 1;
        }
        self.chars[start..self.index].iter().collect()
    }

    /// The arguments of a `t!(` or `msg!(` call, the cursor after the opening bracket.
    fn arguments(&mut self) -> Option<(String, Option<String>)> {
        self.skip_space();
        let source = self.literal()?;
        self.skip_space();
        if self.at(0) != Some(',') {
            return Some((source, None));
        }
        self.index += 1;
        self.skip_space();
        if !self.chars[self.index..].starts_with(&['c', 'o', 'n', 't', 'e', 'x', 't']) {
            return Some((source, None));
        }
        self.index += "context".len();
        self.skip_space();
        if self.at(0) != Some('=') {
            return Some((source, None));
        }
        self.index += 1;
        self.skip_space();
        let context = self.literal()?;
        Some((source, Some(context)))
    }

    fn run(&mut self) -> Scan {
        let mut scan = Scan::default();
        while let Some(c) = self.at(0) {
            match c {
                '/' if self.at(1) == Some('/') => {
                    while self.at(0).is_some_and(|c| c != '\n') {
                        self.index += 1;
                    }
                }
                '/' if self.at(1) == Some('*') => self.skip_block_comment(),
                '"' => {
                    self.string();
                }
                '\'' => {
                    // A char literal (`'a'`, `'\n'`) or a lifetime (`'a`).
                    if self.at(1) == Some('\\') {
                        self.index += 2;
                        while self.at(0).is_some_and(|c| c != '\'') {
                            self.index += 1;
                        }
                        self.index += 1;
                    } else if self.at(2) == Some('\'') {
                        self.index += 3;
                    } else {
                        self.index += 1;
                    }
                }
                c if is_ident_start(c) => {
                    let start = self.index;
                    let name = self.ident();
                    let prefixed = matches!(name.as_str(), "r" | "br" | "cr")
                        && matches!(self.at(0), Some('"' | '#'));
                    if prefixed {
                        self.raw_string();
                    } else if matches!(name.as_str(), "b" | "c") && self.at(0) == Some('"') {
                        self.string();
                    } else if matches!(name.as_str(), "t" | "msg" | "jsx")
                        && self.at(0) == Some('!')
                        && matches!(self.at(1), Some('(' | '[' | '{'))
                    {
                        self.index += 2;
                        let line = self.line(start);
                        match self.arguments() {
                            Some((source, context)) => scan.calls.push(Call {
                                format: if name == "jsx" {
                                    Format::Jsx
                                } else {
                                    Format::Icu
                                },
                                source,
                                context,
                                file: self.file.to_owned(),
                                line,
                            }),
                            None => scan.unscannable.push(Unscannable {
                                file: self.file.to_owned(),
                                line,
                            }),
                        }
                    }
                }
                _ => self.index += 1,
            }
        }
        scan
    }
}

/// The calls in one source file.
pub fn scan_source(text: &str, file: &str) -> Scan {
    Lexer {
        chars: text.chars().collect(),
        index: 0,
        file,
    }
    .run()
}

fn collect_rust_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .collect::<Result<_, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::path);
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_rust_files(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

/// Scans `crates/*/src` under `root`, leaving out this crate, whose docs and tests use the macros
/// as examples.
pub fn scan_tree(root: &Path) -> Result<Scan> {
    let mut files = Vec::new();
    let crates = root.join("crates");
    let mut members: Vec<_> = std::fs::read_dir(&crates)
        .with_context(|| format!("reading {}", crates.display()))?
        .collect::<Result<_, _>>()?;
    members.sort_by_key(std::fs::DirEntry::path);
    for member in members {
        if member.file_name() == "ochre-i18n" {
            continue;
        }
        let src = member.path().join("src");
        if src.is_dir() {
            collect_rust_files(&src, &mut files)?;
        }
    }
    let mut all = Scan::default();
    for path in files {
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let name = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let scan = scan_source(&text, &name);
        all.calls.extend(scan.calls);
        all.unscannable.extend(scan.unscannable);
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<(String, Option<String>)> {
        scan_source(text, "x.rs")
            .calls
            .into_iter()
            .map(|c| (c.source, c.context))
            .collect()
    }

    #[test]
    fn finds_calls_with_arguments_and_context() {
        let text = r##"
            let a = t!("Thread on {machine}", machine = name);
            let b = ochre_i18n::t!("Open", context = "verb, opens a file");
            const C: Msg = msg!("Diagnostics");
            let d = t!(
                "Multi \
                 line {n}",
                n = 3,
            );
            let e = t!(r#"Say "hi""#);
            let f = jsx!("A description.");
        "##;
        assert_eq!(
            found(text),
            vec![
                ("Thread on {machine}".to_owned(), None),
                ("Open".to_owned(), Some("verb, opens a file".to_owned())),
                ("Diagnostics".to_owned(), None),
                ("Multi line {n}".to_owned(), None),
                ("Say \"hi\"".to_owned(), None),
                ("A description.".to_owned(), None),
            ]
        );
    }

    #[test]
    fn ignores_comments_strings_and_other_macros() {
        let text = r#"
            // t!("in a comment")
            /* t!("in a block") /* nested */ t!("still") */
            let s = "t!(\"in a string\")";
            let c = '"'; let lifetime: &'a str = assert!(x);
            let real = t!("Real");
            let format = format!("{}", 1);
        "#;
        assert_eq!(found(text), vec![("Real".to_owned(), None)]);
    }

    #[test]
    fn decodes_escapes() {
        assert_eq!(
            found(r#"t!("tab\there \u{2192} \"quoted\" \\ \x41")"#),
            vec![("tab\there \u{2192} \"quoted\" \\ A".to_owned(), None)]
        );
    }

    #[test]
    fn reports_a_call_without_a_literal() {
        let scan = scan_source("let x = t!(name);\nlet y = t!(\"ok\");", "x.rs");
        assert_eq!(scan.calls.len(), 1);
        assert_eq!(scan.unscannable.len(), 1);
        assert_eq!(scan.unscannable[0].line, 1);
    }
}
