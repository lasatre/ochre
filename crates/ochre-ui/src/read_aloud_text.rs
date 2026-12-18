//! What a reply sounds like (T3's `packages/shared/src/readAloud.ts`): the Markdown as plain
//! text with one sentence per line, where each spoken character came from in the Markdown (so
//! the word being said can be lit in the reply), and the text split into pieces a voice takes.
//!
//! Not ported: formulas as words (a formula is read as its TeX), emoji and key-symbol names, and
//! the place-name for GitHub and GitLab links.

use std::ops::Range;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

/// A spoken character that the Markdown does not contain, such as an added full stop.
pub(crate) const ADDED: u32 = u32::MAX;

/// A block that is spoken: its characters in the spoken text, and where it is in the Markdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Block {
    pub(crate) spoken: Range<usize>,
    pub(crate) source: Range<usize>,
}

/// A reply as it is read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Spoken {
    pub(crate) text: String,
    /// The Markdown byte offset of each character of `text`, or [`ADDED`].
    pub(crate) sources: Vec<u32>,
    pub(crate) blocks: Vec<Block>,
}

#[derive(Default)]
struct Run {
    text: Vec<char>,
    sources: Vec<u32>,
}

impl Run {
    fn push(&mut self, c: char, source: u32) {
        self.text.push(c);
        self.sources.push(source);
    }

    fn added(&mut self, text: &str) {
        for c in text.chars() {
            self.push(c, ADDED);
        }
    }

    fn append(&mut self, other: Run) {
        self.text.extend(other.text);
        self.sources.extend(other.sources);
    }
}

fn is_sentence_end(sentence: &[char]) -> bool {
    let closing = |c: char| "\"'\u{201D}\u{2019})]\u{FF09}\u{300D}\u{300F}".contains(c);
    let mut end = sentence.len();
    while end > 0 && closing(sentence[end - 1]) {
        end -= 1;
    }
    end > 0
        && ".!?\u{61F}\u{6D4}\u{964}\u{965}\u{2026}:;\u{3002}\u{FF01}\u{FF1F}\u{FF1A}\u{FF1B}"
            .contains(sentence[end - 1])
}

/// A node's text with the Markdown offset of each character (T3's `located`): exact when the
/// Markdown holds the same characters, otherwise spread over the node's source.
fn located(markdown: &str, value: &str, range: &Range<usize>) -> Run {
    let mut run = Run::default();
    let slice = markdown.get(range.clone()).unwrap_or_default();
    let exact = if slice == value {
        Some(range.start)
    } else {
        slice.find(value).map(|at| range.start + at)
    };
    if let Some(start) = exact {
        let mut at = start;
        for c in value.chars() {
            run.push(c, at as u32);
            at += c.len_utf8();
        }
        return run;
    }
    let count = value.chars().count().max(1);
    let span = range.len().max(1);
    for (index, c) in value.chars().enumerate() {
        run.push(c, (range.start + index * span / count) as u32);
    }
    run
}

/// A file as a person says it: the name, then `line n` when there is one.
fn spoken_file(text: &str) -> Option<String> {
    let (path, line) = match text.rsplit_once(':') {
        Some((path, line)) if !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()) => {
            (path, Some(line))
        }
        _ => (text, None),
    };
    if path.contains(char::is_whitespace) || path.len() > 260 {
        return None;
    }
    let name = path.rsplit(['/', '\\']).next()?;
    let (stem, extension) = name.rsplit_once('.')?;
    let file = !stem.is_empty()
        && !extension.is_empty()
        && extension.len() <= 8
        && extension.bytes().all(|b| b.is_ascii_alphanumeric())
        && (path.contains(['/', '\\']) || line.is_some() || !stem.contains('.'));
    if !file || !path.contains(['/', '\\']) && line.is_none() {
        return None;
    }
    Some(match line {
        Some(line) => format!("{name} line {line}"),
        None => name.to_owned(),
    })
}

/// A bare web address as words: its host, or the host and one short path.
fn spoken_url(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = authority
        .rsplit('@')
        .next()?
        .split(':')
        .next()?
        .to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_owned();
    if host.is_empty() {
        return None;
    }
    let segments: Vec<&str> = path
        .split(['?', '#'])
        .next()
        .unwrap_or_default()
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    let plain = !path.contains(['?', '#']);
    let short = std::iter::once(host.as_str())
        .chain(segments.iter().copied())
        .collect::<Vec<_>>()
        .join("/");
    Some(if plain && segments.len() <= 1 && short.len() <= 32 {
        short
    } else {
        host
    })
}

struct Builder {
    skip_code: bool,
    out: Spoken,
    chars: Vec<char>,
    leaf: Run,
    leaf_range: Option<Range<usize>>,
}

impl Builder {
    fn extend_range(&mut self, range: &Range<usize>) {
        self.leaf_range = Some(match self.leaf_range.take() {
            Some(open) => open.start.min(range.start)..open.end.max(range.end),
            None => range.clone(),
        });
    }

    fn add(&mut self, run: Run, range: &Range<usize>) {
        self.extend_range(range);
        self.leaf.append(run);
    }

    /// Ends the leaf block: one sentence per line, each ending in punctuation so the voice
    /// keeps its pause (speech engines read a newline as a space).
    fn flush(&mut self) {
        let leaf = std::mem::take(&mut self.leaf);
        let Some(range) = self.leaf_range.take() else {
            return;
        };
        let mut spoken_start = None;
        for line in leaf.text.split(|c| *c == '\n').zip(split_sources(&leaf)) {
            let (text, sources) = line;
            let mut sentence: Vec<(char, u32)> = Vec::new();
            for (c, source) in text.iter().zip(sources) {
                if c.is_whitespace() {
                    match sentence.last_mut() {
                        // A space the reply has after padding is its own, so it keeps the place.
                        Some((last, kept)) if *last == ' ' => {
                            if *source != ADDED {
                                *kept = *source;
                            }
                        }
                        _ => sentence.push((' ', *source)),
                    }
                } else {
                    sentence.push((*c, *source));
                }
            }
            while sentence.first().is_some_and(|(c, _)| *c == ' ') {
                sentence.remove(0);
            }
            while sentence.last().is_some_and(|(c, _)| *c == ' ') {
                sentence.pop();
            }
            if sentence.is_empty() {
                continue;
            }
            if !self.chars.is_empty() {
                self.out.sources.push(ADDED);
                self.chars.push('\n');
            }
            spoken_start.get_or_insert(self.chars.len());
            let letters: Vec<char> = sentence.iter().map(|(c, _)| *c).collect();
            for (c, source) in &sentence {
                self.chars.push(*c);
                self.out.sources.push(*source);
            }
            if !is_sentence_end(&letters) {
                self.chars.push('.');
                self.out.sources.push(ADDED);
            }
        }
        if let Some(start) = spoken_start {
            self.out.blocks.push(Block {
                spoken: start..self.chars.len(),
                source: range,
            });
        }
    }
}

fn split_sources(run: &Run) -> Vec<&[u32]> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (index, c) in run.text.iter().enumerate() {
        if *c == '\n' {
            lines.push(&run.sources[start..index]);
            start = index + 1;
        }
    }
    lines.push(&run.sources[start..]);
    lines
}

/// The reply read aloud: `skip_code_blocks` leaves fenced and indented code out.
pub(crate) fn speech(markdown: &str, skip_code_blocks: bool) -> Spoken {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_GFM;
    let mut builder = Builder {
        skip_code: skip_code_blocks,
        out: Spoken::default(),
        chars: Vec::new(),
        leaf: Run::default(),
        leaf_range: None,
    };
    // What is inside is not read: images, HTML, footnote definitions, code that is skipped.
    let mut hidden = 0usize;
    let mut code: Option<bool> = None;
    let mut links: Vec<(usize, String)> = Vec::new();
    for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
        match event {
            Event::Start(Tag::Image { .. } | Tag::HtmlBlock | Tag::FootnoteDefinition(_)) => {
                builder.flush();
                hidden += 1;
            }
            Event::End(TagEnd::Image | TagEnd::HtmlBlock | TagEnd::FootnoteDefinition) => {
                hidden = hidden.saturating_sub(1);
            }
            _ if hidden > 0 => {}
            Event::Start(Tag::CodeBlock(kind)) => {
                builder.flush();
                let diagram = matches!(&kind, CodeBlockKind::Fenced(lang) if &**lang == "mermaid");
                code = Some(builder.skip_code || diagram);
            }
            Event::End(TagEnd::CodeBlock) => {
                code = None;
                builder.flush();
            }
            Event::Text(text) if code.is_some() => {
                if code == Some(false) {
                    let run = located(markdown, &text, &range);
                    builder.add(run, &range);
                }
            }
            Event::Text(text) => {
                let run = located(markdown, &text, &range);
                builder.add(run, &range);
            }
            Event::Code(text) => {
                let mut run = located(markdown, &text, &range);
                if let Some(said) = spoken_file(&text) {
                    run = spread(&said, &range);
                }
                builder.add(run, &range);
            }
            Event::SoftBreak | Event::HardBreak => {
                let mut run = Run::default();
                run.added("\n");
                builder.add(run, &range);
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                links.push((builder.leaf.text.len(), dest_url.to_string()));
            }
            Event::End(TagEnd::Link) => {
                let Some((from, url)) = links.pop() else {
                    continue;
                };
                let label: String = builder.leaf.text[from..].iter().collect();
                let bare = [label.as_str()].into_iter().any(|l| {
                    l == url || format!("http://{l}") == url || format!("https://{l}") == url
                });
                let said = if bare {
                    spoken_url(&url)
                } else {
                    spoken_file(&label)
                };
                if let Some(said) = said {
                    builder.leaf.text.truncate(from);
                    builder.leaf.sources.truncate(from);
                    let run = spread(&said, &range);
                    builder.leaf.append(run);
                }
            }
            Event::End(TagEnd::TableCell) => {
                let mut run = Run::default();
                run.added(", ");
                builder.leaf.append(run);
            }
            Event::End(TagEnd::TableRow | TagEnd::TableHead) => {
                // The last cell's separator trails the row.
                while builder
                    .leaf
                    .text
                    .last()
                    .is_some_and(|c| *c == ' ' || *c == ',')
                {
                    builder.leaf.text.pop();
                    builder.leaf.sources.pop();
                }
                builder.flush();
            }
            // Marks inside a line do not end it; table cells and rows end with the row.
            Event::Start(
                Tag::Emphasis
                | Tag::Strong
                | Tag::Strikethrough
                | Tag::Superscript
                | Tag::Subscript
                | Tag::TableCell
                | Tag::TableRow
                | Tag::TableHead,
            )
            | Event::End(
                TagEnd::Emphasis
                | TagEnd::Strong
                | TagEnd::Strikethrough
                | TagEnd::Superscript
                | TagEnd::Subscript,
            ) => {}
            Event::Start(_) | Event::End(_) => builder.flush(),
            Event::InlineMath(text) | Event::DisplayMath(text) => {
                let run = located(markdown, &text, &range);
                builder.add(run, &range);
            }
            // A line break written as HTML is still a break.
            Event::InlineHtml(tag)
                if tag
                    .trim()
                    .trim_start_matches('<')
                    .trim_end_matches('>')
                    .trim_end_matches('/')
                    .trim()
                    .eq_ignore_ascii_case("br") =>
            {
                let mut run = Run::default();
                run.added("\n");
                builder.add(run, &range);
            }
            Event::Html(_)
            | Event::InlineHtml(_)
            | Event::FootnoteReference(_)
            | Event::Rule
            | Event::TaskListMarker(_) => {}
        }
    }
    builder.flush();
    builder.out.text = builder.chars.iter().collect();
    builder.out
}

/// Words said for something shown otherwise, spread over its source.
fn spread(value: &str, range: &Range<usize>) -> Run {
    let mut run = Run::default();
    let count = value.chars().count().max(1);
    let span = range.len().max(1);
    for (index, c) in value.chars().enumerate() {
        run.push(c, (range.start + index * span / count) as u32);
    }
    run
}

/// A piece of the spoken text: where it starts (in characters) and what it says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) start: usize,
    pub(crate) text: String,
}

/// Splits `text` into pieces of at most `limit` characters, at sentence ends where there are
/// any (T3's `splitReadAloudSpans`). The first piece takes `first` characters at most, so reading
/// starts sooner.
pub(crate) fn split(text: &str, first: usize, limit: usize) -> Vec<Span> {
    let chars: Vec<char> = text.chars().collect();
    let mut spans = Vec::new();
    let mut at = 0;
    let end = chars.len();
    loop {
        while at < end && chars[at].is_whitespace() {
            at += 1;
        }
        if at >= end {
            break;
        }
        let max = if spans.is_empty() { first } else { limit };
        if end - at <= max {
            let piece: String = chars[at..end].iter().collect();
            spans.push(Span {
                start: at,
                text: piece.trim_end().to_owned(),
            });
            break;
        }
        let window = &chars[at..at + max];
        let mut cut = None;
        for index in (0..window.len()).rev() {
            let c = window[index];
            let after = window.get(index + 1).copied();
            let ends = ".!?".contains(c) || "\u{61F}\u{6D4}\u{964}\u{965}".contains(c);
            let cjk = "\u{3002}\u{FF01}\u{FF1F}".contains(c);
            if (ends && after.is_none_or(char::is_whitespace)) || cjk {
                let mut stop = index + 1;
                while stop < window.len()
                    && "\"'\u{201D}\u{2019})]\u{FF09}\u{300D}\u{300F}".contains(window[stop])
                {
                    stop += 1;
                }
                cut = Some(stop);
                break;
            }
        }
        let cut = cut
            .or_else(|| window.iter().rposition(|c| c.is_whitespace()))
            .filter(|c| *c > 0)
            .unwrap_or(max);
        let piece: String = chars[at..at + cut].iter().collect();
        spans.push(Span {
            start: at,
            text: piece.trim_end().to_owned(),
        });
        at += cut;
    }
    spans
}

/// Where to start speech that should be heard from character `at`: the start of its sentence, so
/// the voice reads the word in context, unless that sentence runs too long before it
/// (T3's `readAloudSentenceStart`).
pub(crate) fn sentence_start(text: &str, at: usize) -> usize {
    const MAX_LEAD_IN: usize = 400;
    let chars: Vec<char> = text.chars().collect();
    let at = at.min(chars.len());
    let mut start = 0;
    for index in 0..at {
        let c = chars[index];
        let ends = ".!?\u{61F}\u{6D4}\u{964}\u{965}".contains(c);
        let next = chars.get(index + 1).copied();
        if c == '\n' {
            start = index + 1;
        } else if (ends && next.is_none_or(char::is_whitespace))
            || "\u{3002}\u{FF01}\u{FF1F}".contains(c)
        {
            let mut stop = index + 1;
            while stop < at && chars[stop].is_whitespace() {
                stop += 1;
            }
            start = stop;
        }
    }
    if at - start > MAX_LEAD_IN { at } else { start }
}

#[cfg(test)]
mod tests;
