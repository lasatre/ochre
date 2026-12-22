//! Links in terminal output, as T3 finds them (`apps/web/src/terminal-links.ts`): `http(s)` URLs,
//! `file://` URIs and file paths, with the `:line:col` a compiler, linter or grep puts after one.
//!
//! The patterns are T3's, written for a regex engine with look-around (the same one the browser
//! page uses), so a new compiler format is added here the way it is added there. Positions are
//! characters (terminal columns). Not ported: paths split across wrapped rows, which needs the
//! screen's wrap flags.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use fancy_regex::{Captures, Regex};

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
    /// A shorter reading to try when `text` is no file: the text cut after its position, or with
    /// its closing `(line,col)`, `:[line,col]` or `:line` read as a position. Only the filesystem
    /// can tell grep's `./a.js:1:function` from a name that holds those characters.
    pub fallback: Option<(String, usize)>,
    /// The paths inside a candidate that may also include prose or a build prefix; the one under
    /// the pointer stands in when `text` is not a file.
    pub inner: Vec<LinkMatch>,
}

pub fn is_terminal_url(value: &str) -> bool {
    let lower: String = value.chars().take(8).collect::<String>().to_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

// ---------------------------------------------------------------------------------------------
// Patterns

/// Names in `@@NAME@@` stand for the pattern of that name, as T3 splices its pieces together.
fn expand(template: &str, parts: &[(&str, &str)]) -> String {
    let mut text = template.to_owned();
    while text.contains("@@") {
        let before = text.clone();
        for (name, value) in parts {
            text = text.replace(&format!("@@{name}@@"), value);
        }
        assert_ne!(before, text, "unknown pattern part in {template}");
    }
    text
}

fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("terminal link pattern {pattern}: {e}"))
}

struct Patterns {
    url: Regex,
    powershell_prompt: Regex,
    node_frame: Regex,
    file_path: Regex,
    include: Regex,
    gdb_frame: Regex,
    psql: Regex,
    xmllint: Regex,
    hadolint: Regex,
    codespell: Regex,
    roff: Regex,
    chktex: Regex,
    cpplint: Regex,
    pydocstyle: Regex,
    swift: Regex,
    php_error: Regex,
    go_config: Regex,
    tsc_spaced: Regex,
    quoted_path_content: Regex,
    quoted_prose: Regex,
    latin_word_character: Regex,
    string_prefix: Regex,
    position_before_text: Regex,
    positions_only: Regex,
    name_before_text: Regex,
    parenthesized_position: Regex,
    context_line_position: Regex,
    span_position: Regex,
    span_after_path: Regex,
    bracketed_position: Regex,
    line_word: Regex,
    number_after_line_word: Regex,
    line_after_quote: Regex,
    line_after_path: Regex,
    dash_line_after_path: Regex,
    dash_script_name: Regex,
    position_before_function: Regex,
    babel_position: Regex,
    babel_prefix: Regex,
    prettier_position: Regex,
    webpack_position: Regex,
    rollup_position: Regex,
    position_before_member: Regex,
    file_before_dash: Regex,
    request_route: Regex,
    scheme_url: Regex,
    scp_remote: Regex,
    separate_tokens: Regex,
    tsc_position_after: Regex,
    tsc_paren_position: Regex,
    script_punctuation: Regex,
    after_folder_ends: Regex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(build_patterns)
}

fn build_patterns() -> Patterns {
    // Typographic quotes delimit links, except for ’ between letters or digits.
    let link_char = r#"(?:[^\s"'`<>“”‘’«»„‟‹›]|(?<=[\p{L}\p{N}])’(?=[\p{L}\p{N}]))"#;
    // The zero width (non-)joiner a word may hold between letters, as Persian `گزارش‌ها` does.
    let joiner = r"(?<=[\p{L}\p{M}])[\u{200C}\u{200D}](?=[\p{L}\p{M}])";
    // A bare path keeps ’ between letters or digits, as in `docs/team’s-notes.md`.
    let bare_char = r"(?:[\p{L}\p{M}\p{N}._$+@-]|(?<=[\p{L}\p{N}])’(?=[\p{L}\p{N}])|@@JOINER@@)";
    // A file name with an extension, as the tools below print it.
    let named = r"@@BARE_CHAR@@+\.\p{L}[\p{L}\p{M}\p{N}_-]*";
    let d_pascal = r":? (?:Error|Warning|Deprecation|Fatal|Hint|Note): ";
    let node_location = r"(?:/(?!/)|[A-Za-z]:[\\/]|file:///(?:[A-Za-z]:)?)[^:]+:[0-9]+:[0-9]+";
    let make_file = r"(?:GNUmakefile|[Mm]akefile|@@BARE_CHAR@@+\.mk):[0-9]+";
    let route_group = r"\([\p{L}\p{M}\p{N}.,_-]+\)(?=[\\/])";
    let path_segments = r"(?:[\\/](?:\(\.{1,3}\))*(?:@@BARE_CHAR@@|\[{1,2}[\p{L}\p{M}\p{N}._-]+(?:=[\p{L}\p{N}_]+)?\]{1,2}|(?<!\$)\{-?\$[\p{L}\p{M}\p{N}_]*\}|@@ROUTE_GROUP@@)+)+";
    let path_location = r"(?:(?::[0-9]+){1,2}|\([0-9]+(?:, ?[0-9]+)?\)(?=:\s+(?:(?:fatal )?error|warning) (?:TS|CS|FS|BC|CA|IDE|SA|C)[0-9]+:|@@D_PASCAL@@))";
    let dash_error = r": ([0-9]+): (?:(?:Syntax error: |arithmetic expression: |set: Illegal option -|exit: Illegal number: |cd: can't cd to ).*\S|Bad substitution|(?:\.: )?cannot (?:open|create) [^:]+: (?:No such file|Directory nonexistent|Permission denied)|shift: can't shift that many|local: not in a function|read: arg count|[^:]+: (?:not found|Permission denied|parameter not set(?: or null)?|is read only))\s*$";
    let quoted_char =
        r"(?:[\p{L}\p{M}\p{N}._ ,&!-]|(?<=[\p{L}\p{N}])['’](?=[\p{L}\p{N}])|@@JOINER@@)";
    let quoted_suffix = r"(?:\([\p{L}\p{M}\p{N} _-]*\)|\[[\p{L}\p{M}\p{N} _-]*\])";
    let runtime_error_file = r"(?<=[,:] file )@@NAMED@@";
    // GNU Make starts a fatal diagnostic with the file and line; a failed recipe names it in
    // brackets; a sub-make's `make[1]:` names a makefile in the folder it entered, so it stays
    // unlinked.
    let make_location =
        r"(?:^@@MAKE_FILE@@(?=: \*{3} )|(?<=^g?make: (?:\*{3} )?\[)@@MAKE_FILE@@(?=: ))";
    let file_path = r"@@MAKE_LOCATION@@|(?<=\bat )@@BARE_CHAR@@+\.(?:p[lm]|t)(?= line [0-9]+[.,])|(?<=^sed: file )@@NAMED@@(?= line [0-9]+:)|(?<=^[gm]?awk: )@@NAMED@@(?::[0-9]+(?=: )|(?=: line [0-9]+:))|(?<=^\[error\] )@@NAMED@@(?=: SyntaxError: )|(?<=^[^\s:]+: )@@NAMED@@:[0-9]+(?=: (?:[^\x60]+: )?Assertion \x60.+' failed\.$)|@@RUNTIME_ERROR_FILE@@(?=, line [0-9]+\.)|(?:~[\\/]|\.{1,2}[\\/]|/|[A-Za-z]:[\\/]|\\\\)(?:(?!\([0-9]+, [0-9]+\)@@D_PASCAL@@)@@LINK_CHAR@@)+(?:\([0-9]+, [0-9]+\)(?=@@D_PASCAL@@))?|(?<![\p{L}\p{M}\p{N}._$+@-]|[\p{L}\p{N}]’|@@JOINER@@)(?:@@ROUTE_GROUP@@@@PATH_SEGMENTS@@@@PATH_LOCATION@@|@@BARE_CHAR@@+(?:@@PATH_SEGMENTS@@|\.\p{L}[\p{L}\p{M}\p{N}_-]*(?=:[0-9]+:[0-9]|:\([0-9]+,[0-9]+\)-\([0-9]|\([0-9]+(?:,[0-9]+)?\):\s+(?:(?:fatal )?error|warning) (?:TS|CS|FS|BC|CA|IDE|SA|C)[0-9]+:|\([0-9]+(?:, ?[0-9]+)?\)@@D_PASCAL@@|(?<=\.s[ac]ss) [0-9]+:[0-9]+ {2}|(?<=\.(?:ac|am|asm|(?:ba|z)?sh|[cC][bB][lL]|[cC][oO][bB]|go|hx|java|ll?|lua|m4|pot?|pyi?|rake|rb|[sS])):[0-9]+: |(?<=\.(?:rake|rb)):[0-9]+:in |(?<=CMakeLists\.txt|\.cmake):[0-9]+ \(|(?<=\.(?:md|markdown)):[0-9]+ (?:(?:error|warning) )?MD[0-9]+/))@@PATH_LOCATION@@?)|^@@NAMED@@(?=: line [0-9]+[:,])|(?<=^[│ ]*on )@@NAMED@@(?= line [0-9]+[,:])|(?<=^In )@@NAMED@@(?= line [0-9]+:)";
    let parts: &[(&str, &str)] = &[
        ("LINK_CHAR", link_char),
        ("JOINER", joiner),
        ("BARE_CHAR", bare_char),
        ("NAMED", named),
        ("D_PASCAL", d_pascal),
        ("NODE_LOCATION", node_location),
        ("MAKE_FILE", make_file),
        ("MAKE_LOCATION", make_location),
        ("ROUTE_GROUP", route_group),
        ("PATH_SEGMENTS", path_segments),
        ("PATH_LOCATION", path_location),
        ("DASH_ERROR", dash_error),
        ("QUOTED_CHAR", quoted_char),
        ("QUOTED_SUFFIX", quoted_suffix),
        ("RUNTIME_ERROR_FILE", runtime_error_file),
        ("FILE_PATH", file_path),
    ];
    let c = |template: &str| compile(&expand(template, parts));

    Patterns {
        url: c(r"(?i)https?://@@LINK_CHAR@@+"),
        // The default PowerShell prompt delimits its unquoted path with `PS ` and `>`.
        powershell_prompt: c(r"^PS ((?:[A-Za-z]:[\\/]|\\\\|/)[^>\r\n]*)>"),
        // Node prints unquoted locations as `at fn (path:line:col)` or `at path:line:col`. Only
        // the complete frame tells us that spaces and apostrophes belong to the path.
        node_frame: c(r"^\s*at (?:[^(]+ \((@@NODE_LOCATION@@)\)|(?:async )?(@@NODE_LOCATION@@))$"),
        file_path: c(r"@@FILE_PATH@@"),
        include: c(r"(?<=^(?:In file included | {17})from )@@NAMED@@:[0-9]+(?=[:,]$)"),
        gdb_frame: c(r"(?<=\) at )@@NAMED@@:[0-9]+$"),
        psql: c(r"(?<=^psql:)@@NAMED@@:[0-9]+(?=: )"),
        xmllint: c(
            r"^@@NAMED@@:[0-9]+(?=: (?:element [^:]+: )?(?:parser|namespace|(?:Schemas )?validity) error : )",
        ),
        hadolint: c(r"^(?!-:)@@BARE_CHAR@@+:[0-9]+(?= (?:DL|SC)[0-9]{4} )"),
        codespell: c(r"^(?!-:)@@BARE_CHAR@@+:[0-9]+(?=: [^\s:]+ ==> )"),
        roff: c(r"(?<=^(?:(?:troff|tbl): ?|mandoc: ))@@BARE_CHAR@@+:[0-9]+(?::[0-9]+)?(?=: )"),
        chktex: c(r"(?<=^(?:Warning|Error|Message) [0-9]+ in )@@NAMED@@(?= line [0-9]+: )"),
        cpplint: c(r"^(?!-:)@@BARE_CHAR@@+:[0-9]+(?=: .*  \[[a-z]+/[A-Za-z0-9_+]+\] \[[1-5]\]$)"),
        pydocstyle: c(
            r"^@@BARE_CHAR@@+\.pyi?:[0-9]+(?= (?:at module level|in (?:public|private) [a-z ]+ \x60[^\x60]+\x60(?: \(skipping [^)]+\))?):$)",
        ),
        // Swift's ends at the line number, which a row cut off by the viewport may not show whole.
        swift: c(r"@@RUNTIME_ERROR_FILE@@(?=, line [0-9]+$)"),
        // `php -l` names the file as given. Anchored with the name in a group: a look-behind over
        // `.* in ` would rescan the row at every ` in `.
        php_error: c(
            r"^(?:PHP )?(?:Parse error|Fatal error|Warning|Notice|Deprecated): .* in (@@NAMED@@) on line [0-9]+$",
        ),
        go_config: c(r"^go\.(?:mod|work):[0-9]+(?=: )"),
        // tsc prints unquoted paths with spaces in both pretty and plain diagnostics.
        tsc_spaced: c(
            r#"^(?:[A-Za-z]:)?[^\s:"`<>]+ [^:"`<>]*\.[A-Za-z0-9_]+(?::[0-9]+:[0-9]+(?= - (?:error|warning) TS[0-9]+:)|\([0-9]+,[0-9]+\)(?=: (?:error|warning) TS[0-9]+:))"#,
        ),
        // Between its quotes a path may hold spaces: a root or `dir/` and the rest, or a spaced `name.ext`.
        quoted_path_content: c(
            r"^(?:(?:~[\\/]|\.{1,2}[\\/]|/|[A-Za-z]:[\\/]|\\\\|@@QUOTED_CHAR@@+@@QUOTED_SUFFIX@@?[\\/])[^\r\n]*|@@QUOTED_CHAR@@+(?:@@QUOTED_SUFFIX@@(?:\.[\p{L}\p{M}\p{N}_-]+)*)?\.[\p{L}\p{M}\p{N}_-]+(?::[0-9]+){0,2})$",
        ),
        // A first segment with `,&!` may as well be prose, as in `"cd app && ./run.sh"`.
        quoted_prose: compile(r"^[^\\/]*[,&!]"),
        latin_word_character: compile(r"^[\p{Script=Latin}\p{N}]$"),
        // The prefix of a string literal, as in Python's `b'my dir/a.txt'`.
        string_prefix: compile(r"(?i)(?<![\p{L}\p{N}_])[bfru]{1,2}$"),
        position_before_text: compile(r"^.+?(?::[0-9]+){1,2}(?=:)"),
        positions_only: compile(r"^(?::[0-9]+)+$"),
        name_before_text: compile(
            r"^(?:[A-Za-z]:)?[^:]+?\.[\p{L}\p{N}_-]+(?=:(?:[^0-9\\/]|/[/*]))",
        ),
        parenthesized_position: compile(r"(?<![\\/])\(([0-9]+)(?:[,:] ?([0-9]+))?\)$"),
        context_line_position: compile(r"^(.*?\.[\p{L}\p{N}_]+)-([0-9]+)-"),
        span_position: compile(r"(?<![\\/]):\(([0-9]+),([0-9]+)\)-\([0-9]+,[0-9]+\)$"),
        span_after_path: compile(r"^:\(([0-9]+),[0-9]+\)-\([0-9]+,[0-9]+\)"),
        bracketed_position: compile(r"(?<![\\/]):\[([0-9]+)(?:,([0-9]+))?\]$"),
        line_word: compile(r"(?<![\\/]):line$"),
        number_after_line_word: compile(r"^ ([0-9]+)\b"),
        line_after_quote: compile(r#"^(?:",? line |' line: |': line )([0-9]+)\b"#),
        line_after_path: compile(r"^(?::| on|,)? line ([0-9]+)\b"),
        dash_line_after_path: c(r"^@@DASH_ERROR@@"),
        dash_script_name: c(r"^@@NAMED@@(?=@@DASH_ERROR@@)"),
        position_before_function: compile(r"^.+[^\\/]\([0-9]+\)(?=[\p{L}\p{M}\p{N}_]+\(\)-?$)"),
        babel_position: compile(r"^: .*\(([0-9]+):[0-9]+\)\s*$"),
        babel_prefix: compile(r"(?:SyntaxError:|\[plugin:[A-Za-z0-9_:-]+\]) $"),
        prettier_position: compile(r"^: .*\(([0-9]+:[0-9]+)\)\s*$"),
        webpack_position: compile(r"^ ([0-9]+):[0-9]+(?:-[0-9]+(?::[0-9]+)?)?\s*$"),
        rollup_position: compile(r"^ \(([0-9]+):[0-9]+\)(?=: |\s*$)"),
        position_before_member: compile(r"^ ([0-9]+:[0-9]+)(?= {2})"),
        // Prose runs an en or em dash into the next word, as in `/src/a.ts—the handler`; only the
        // filesystem can tell that from a name such as `draft—final.md`.
        file_before_dash: compile(
            r"^(.+?(?:\.[\p{L}\p{N}_-]+|:[0-9]+(?::[0-9]+)?))[\u{2013}\u{2014}][^\\/]*$",
        ),
        // A question mark is legal in filenames; only exclude query-bearing request targets.
        request_route: compile(
            r#"(?:^|[\s"'`])(?:GET|HEAD|POST|PUT|PATCH|DELETE|OPTIONS|CONNECT|TRACE|proxying)\s+["'`]?(?:/|[A-Za-z0-9_-]+/)[^\s?]*\?\S*"#,
        ),
        // The tail of `redis://host/0` or `file:///a.mjs` is not a path. One-letter schemes stay
        // drives, a diff's `+` or `-` may lead, and the look-behind keeps runs from being rescanned
        // at every suffix.
        scheme_url: c(r"(?<![A-Za-z0-9_+.\\/-])[+-]?[A-Za-z][A-Za-z0-9+.-]+://@@LINK_CHAR@@+"),
        // Nor is the tail of an SCP-style Git remote such as `git@github.com:acme/widgets.git`.
        scp_remote: compile(r#"(?<![A-Za-z0-9_.@-])[A-Za-z0-9_.-]+@[A-Za-z0-9_.-]+:[^\s"'`<>]+"#),
        // What `separateMarkdownLinkDestinations` walks.
        separate_tokens: compile(r#"(?i)\\[\\\[\]]|\[|\]\(?|(?:https?|file)://|[\s"'`<>]+"#),
        tsc_position_after: compile(r"^:\s+(?:error|warning) TS[0-9]+:"),
        tsc_paren_position: compile(r"\(([0-9]+),([0-9]+)\)$"),
        script_punctuation: compile(r"^[\p{P}\p{S}]$"),
        after_folder_ends: compile(r#"^(?:$|[\s"'`<>)\]}*]|[:,.;](?:$|\s))"#),
    }
}

fn is_match(re: &Regex, text: &str) -> bool {
    re.is_match(text).unwrap_or(false)
}

fn captures<'a>(re: &Regex, text: &'a str) -> Option<Captures<'a, str>> {
    re.captures(text).ok().flatten()
}

fn group<'a>(caps: &Captures<'a, str>, index: usize) -> Option<&'a str> {
    caps.get(index).map(|m| m.as_str())
}

// ---------------------------------------------------------------------------------------------
// A line of characters

/// A line with its character positions, so byte offsets from the engine and columns agree.
struct Line<'a> {
    text: &'a str,
    chars: Vec<char>,
    /// Byte offset of every character, and the length at the end.
    starts: Vec<usize>,
}

impl<'a> Line<'a> {
    fn new(text: &'a str) -> Self {
        let mut chars = Vec::new();
        let mut starts = Vec::new();
        for (byte, c) in text.char_indices() {
            starts.push(byte);
            chars.push(c);
        }
        starts.push(text.len());
        Self {
            text,
            chars,
            starts,
        }
    }

    fn len(&self) -> usize {
        self.chars.len()
    }

    fn char_of(&self, byte: usize) -> usize {
        self.starts.partition_point(|&b| b < byte)
    }

    fn slice(&self, start: usize, end: usize) -> &'a str {
        let end = end.min(self.len());
        let start = start.min(end);
        &self.text[self.starts[start]..self.starts[end]]
    }

    fn tail(&self, start: usize) -> &'a str {
        self.slice(start, self.len())
    }

    fn head(&self, end: usize) -> &'a str {
        self.slice(0, end)
    }

    fn char_before(&self, index: usize) -> Option<char> {
        index
            .checked_sub(1)
            .and_then(|i| self.chars.get(i))
            .copied()
    }
}

fn blank(c: Option<char>) -> bool {
    c.is_none_or(|c| c.is_whitespace() || c == '\u{feff}')
}

fn char_len(text: &str) -> usize {
    text.chars().count()
}

// ---------------------------------------------------------------------------------------------
// Trimming

const TRAILING_PUNCTUATION: &[char] = &['.', ',', ';', ':', '!', '?', '…'];

fn strip_trailing_punctuation(text: &str) -> &str {
    text.trim_end_matches(TRAILING_PUNCTUATION)
}

/// Where ASCII text runs into a full-width mark, as the chat renderer ends a link there.
fn script_punctuation_after_ascii(text: &str) -> Option<usize> {
    let (index, c) = text
        .chars()
        .enumerate()
        .find(|(_, c)| !('!'..='~').contains(c))?;
    let script =
        matches!(c, '\u{3000}'..='\u{303f}' | '\u{ff00}'..='\u{ffef}' | '،' | '؛' | '؟' | '۔');
    (index > 0 && script && is_match(&patterns().script_punctuation, &c.to_string()))
        .then_some(index)
}

fn closer_opener(c: char) -> Option<char> {
    match c {
        ')' => Some('('),
        ']' => Some('['),
        '}' => Some('{'),
        _ => None,
    }
}

fn trim_closing_delimiters(raw: &str, emphasis: &str) -> String {
    let value = match script_punctuation_after_ascii(raw) {
        Some(stop) => raw.chars().take(stop).collect::<String>(),
        None => raw.to_owned(),
    };
    let unpunctuated = strip_trailing_punctuation(&value);
    // Only the marks that close `**https://example.com**` go; `https://example.com/?q=*` keeps its own.
    let closes_emphasis = !emphasis.is_empty() && unpunctuated.ends_with(emphasis);
    let output = if closes_emphasis {
        strip_trailing_punctuation(&unpunctuated[..unpunctuated.len() - emphasis.len()]).to_owned()
    } else {
        unpunctuated.to_owned()
    };
    let chars: Vec<char> = output.chars().collect();
    if !chars.last().is_some_and(|&c| closer_opener(c).is_some()) {
        return output;
    }
    // A closer with no opener before it belongs to a wrapper, so `a)b(c)` keeps its balanced `(c)`.
    let mut depth: HashMap<char, i32> = HashMap::new();
    let mut unmatched: HashSet<usize> = HashSet::new();
    for (index, &c) in chars.iter().enumerate() {
        match closer_opener(c) {
            None => {
                if matches!(c, '(' | '[' | '{') {
                    *depth.entry(c).or_insert(0) += 1;
                }
            }
            Some(open) => match depth.get_mut(&open) {
                Some(d) if *d > 0 => *d -= 1,
                _ => {
                    unmatched.insert(index);
                }
            },
        }
    }
    let mut end = chars.len();
    // Walk the suffix so mixed wrappers such as `[(url)]` peel from the outside in. Peeling a
    // closer can expose sentence punctuation, as in `(see (https://example.com/docs).)`.
    while end > 0
        && (unmatched.contains(&(end - 1)) || TRAILING_PUNCTUATION.contains(&chars[end - 1]))
    {
        end -= 1;
    }
    let peeled: String = chars[..end].iter().collect();
    // It can also expose the closing marks, as in `(**https://example.com**)`, if none went yet.
    if !closes_emphasis && end < chars.len() && !emphasis.is_empty() && peeled.ends_with(emphasis) {
        trim_closing_delimiters(&peeled[..peeled.len() - emphasis.len()], "")
    } else {
        peeled
    }
}

/// The marks that open `**see (https://example.com)**` and are still open at the URL. A run opens
/// only after a space or opening bracket, as in Markdown, so `src/*.ts` and `2*3` do not; a run
/// after text closes the open run of the same length. Code spans hold no emphasis.
fn opening_emphasis_before(line: &Line, start: usize) -> String {
    let mut text: Vec<char> = line.chars[..start.min(line.len())].to_vec();
    // Spans of a backtick pair become spaces.
    let mut i = 0;
    while i < text.len() {
        if text[i] == '`'
            && let Some(close) = text[i + 1..].iter().position(|&c| c == '`')
        {
            for c in &mut text[i..=i + 1 + close] {
                *c = ' ';
            }
            i += close + 2;
            continue;
        }
        i += 1;
    }
    // A backtick left open before the link and closed after it puts the link in a code span.
    if text.contains(&'`') && line.chars[start.min(line.len())..].contains(&'`') {
        return String::new();
    }
    let mut open: Vec<String> = Vec::new();
    let mut i = 0;
    while i < text.len() {
        if text[i] != '*' {
            i += 1;
            continue;
        }
        let run_start = i;
        while i < text.len() && text[i] == '*' {
            i += 1;
        }
        let run: String = text[run_start..i].iter().collect();
        let before = run_start.checked_sub(1).map(|b| text[b]);
        let after = text.get(i).copied();
        if before.is_none_or(|b| b.is_whitespace() || matches!(b, '(' | '[' | '{')) {
            if after.is_some_and(|a| !a.is_whitespace()) {
                open.push(run);
            }
        } else if open.last() == Some(&run) {
            open.pop();
        }
    }
    open.pop().unwrap_or_default()
}

fn overlaps(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

// ---------------------------------------------------------------------------------------------
// Candidates

/// A raw hit before it is trimmed and read: a regex match, or a quoted path with its position.
#[derive(Clone, Debug)]
struct Candidate {
    text: String,
    index: usize,
    quoted: Option<(String, String)>,
}

impl Candidate {
    fn plain(text: &str, index: usize) -> Self {
        Self {
            text: text.to_owned(),
            index,
            quoted: None,
        }
    }
}

/// Every match of `re` over the line, as candidates (in place of a global `matchAll`).
fn matches_of(re: &Regex, line: &Line) -> Vec<Candidate> {
    re.find_iter(line.text)
        .flatten()
        .map(|m| Candidate::plain(m.as_str(), line.char_of(m.start())))
        .collect()
}

/// The first match of a pattern that holds no look-behind of its own, as one candidate.
fn first_of(re: &Regex, line: &Line) -> Option<Candidate> {
    let m = re.find(line.text).ok().flatten()?;
    Some(Candidate::plain(m.as_str(), line.char_of(m.start())))
}

fn position_after_quote(chars: &[char], at: usize) -> String {
    let mut end = at;
    for _ in 0..2 {
        let digits = chars.get(end + 1..).map_or(0, |rest| {
            rest.iter().take_while(|c| c.is_ascii_digit()).count()
        });
        if chars.get(end) == Some(&':') && digits > 0 {
            end += 1 + digits;
        } else {
            break;
        }
    }
    chars[at.min(chars.len())..end.min(chars.len())]
        .iter()
        .collect()
}

/// Pairs quotes the way a reader does, so the quote that closes `"done"` cannot open a path. A
/// quote with a space only after it closes, one with a space only before it opens, and an
/// apostrophe inside a word opens nothing. `\"` pairs with `\"`, as inside a JSON string, and
/// also closes a plain quote: the last separator of `"C:\My Folder\"`.
fn quoted_path_candidates(line: &Line) -> Vec<Candidate> {
    let p = patterns();
    let chars = &line.chars;
    let mut openers: HashMap<char, (usize, bool)> = HashMap::new();
    let mut found = Vec::new();
    for (index, &quote) in chars.iter().enumerate() {
        if !matches!(quote, '"' | '\'' | '`') {
            continue;
        }
        let mut run_start = index;
        while run_start > 0 && chars[run_start - 1] == '\\' {
            run_start -= 1;
        }
        let escaped = (index - run_start) % 2 == 1;
        let before = line.char_before(if escaped { run_start } else { index });
        let after = chars.get(index + 1).copied();
        let opener = openers.remove(&quote);

        if let Some((opener_index, opener_escaped)) = opener
            && (escaped || !opener_escaped)
            && (!blank(before) || blank(after))
        {
            let end = if escaped && opener_escaped {
                index - 1
            } else {
                index
            };
            let path: String = chars
                .get(opener_index + 1..end.max(opener_index + 1))
                .unwrap_or(&[])
                .iter()
                .collect();
            if !is_match(&p.quoted_path_content, &path) {
                continue;
            }
            let position = if opener_escaped {
                String::new()
            } else {
                position_after_quote(chars, index + 1)
            };
            found.push(Candidate {
                text: format!("{quote}{path}{quote}{position}"),
                index: opener_index,
                quoted: Some((path, position)),
            });
            continue;
        }

        let latin =
            |c: Option<char>| c.is_some_and(|c| is_match(&p.latin_word_character, &c.to_string()));
        let prefix: String = chars[run_start.saturating_sub(3)..run_start]
            .iter()
            .collect();
        let is_apostrophe =
            quote == '\'' && latin(before) && latin(after) && !is_match(&p.string_prefix, &prefix);
        if !is_apostrophe && (!blank(after) || blank(before)) {
            openers.insert(quote, (index, escaped));
        }
    }
    found
}

/// Blanks the `](` that ends a Markdown label so a URL in the label stops there. Same length, so
/// match offsets still index `line`; a `[` inside a URL (`?q[0]=1`) does not open a label.
fn separate_markdown_link_destinations(line: &str) -> String {
    if !line.contains("](") {
        return line.to_owned();
    }
    let mut label_openers: Vec<bool> = Vec::new();
    let mut in_url = false;
    let mut out = String::with_capacity(line.len());
    let mut last = 0;
    for m in patterns().separate_tokens.find_iter(line).flatten() {
        out.push_str(&line[last..m.start()]);
        last = m.end();
        let token = m.as_str();
        if token == "[" {
            label_openers.push(!in_url);
        } else if token.starts_with(']') {
            if label_openers.pop() == Some(true) && token == "](" {
                in_url = false;
                out.push_str("  ");
                continue;
            }
        } else if !token.starts_with('\\') {
            in_url = token.contains("://");
        }
        out.push_str(token);
    }
    out.push_str(&line[last..]);
    out
}

/// The name ends in the last segment before any `//` or `/*` comment in the source, and a colon
/// means grep's `name:text` instead.
fn to_context_line_location(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let drive = if chars.len() >= 2 && chars[0].is_ascii_alphabetic() && chars[1] == ':' {
        2
    } else {
        0
    };
    if chars[drive.min(chars.len())..].contains(&':') {
        return text.to_owned();
    }
    let comment = chars
        .windows(2)
        .position(|w| w[0] == '/' && matches!(w[1], '/' | '*'));
    let mut end = comment.unwrap_or(chars.len());
    while end > 0 && matches!(chars[end - 1], '/' | '\\') {
        end -= 1;
    }
    let head = &chars[..end];
    let segment = head
        .iter()
        .rposition(|&c| matches!(c, '/' | '\\'))
        .map_or(0, |p| p + 1);
    let name: String = head[segment..].iter().collect();
    match captures(&patterns().context_line_position, &name) {
        Some(m) => format!(
            "{}{}:{}",
            head[..segment].iter().collect::<String>(),
            &m[1],
            &m[2]
        ),
        None => text.to_owned(),
    }
}

fn to_position(row: &str, column: Option<&str>) -> String {
    match column {
        None => format!(":{row}"),
        Some(column) => format!(":{row}:{column}"),
    }
}

/// `text` with the first match of `re` replaced by what `with` makes of it.
fn replace_first(re: &Regex, text: &str, with: impl FnOnce(&Captures<str>) -> String) -> String {
    match captures(re, text) {
        Some(caps) => {
            let whole = caps.get(0).expect("whole match");
            format!(
                "{}{}{}",
                &text[..whole.start()],
                with(&caps),
                &text[whole.end()..]
            )
        }
        None => text.to_owned(),
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_matches(
    line: &Line,
    kind: LinkKind,
    candidates: Vec<Candidate>,
    existing: &[LinkMatch],
    continues: bool,
) -> Vec<LinkMatch> {
    let p = patterns();
    let mut matches: Vec<LinkMatch> = Vec::new();

    for raw_match in candidates {
        let quoted_path = raw_match.quoted.as_ref().map(|(path, _)| path.as_str());
        let quoted_position = raw_match
            .quoted
            .as_ref()
            .map(|(_, position)| position.as_str());
        let raw = match quoted_path {
            None => raw_match.text.clone(),
            Some(path) => format!("{path}{}", quoted_position.unwrap_or("")),
        };
        let start = raw_match.index + usize::from(quoted_path.is_some());
        if raw.is_empty() {
            continue;
        }

        let mut emphasis_start = start;
        while emphasis_start > 0 && line.chars[emphasis_start - 1] == '*' {
            emphasis_start -= 1;
        }
        let emphasis = line.slice(emphasis_start, start);
        let trimmed = if quoted_path.is_none() {
            let emphasis = if !emphasis.is_empty() {
                emphasis.to_owned()
            } else if raw.contains('*') {
                opening_emphasis_before(line, start)
            } else {
                String::new()
            };
            trim_closing_delimiters(&raw, &emphasis)
        } else {
            raw.clone()
        };
        if trimmed.is_empty() {
            continue;
        }
        if kind == LinkKind::Path && is_terminal_url(&trimmed) {
            continue;
        }
        let trimmed_len = char_len(&trimmed);
        let unquoted_path = kind == LinkKind::Path && quoted_path.is_none();

        let cut = unquoted_path
            .then(|| {
                p.position_before_text
                    .find(&trimmed)
                    .ok()
                    .flatten()
                    .map(|m| m.as_str().to_owned())
            })
            .flatten();
        // What follows `main.c:10` in `main.c:10:5` is its column, not text.
        let fallback_text = unquoted_path
            .then(|| {
                captures(&p.file_before_dash, &trimmed)
                    .and_then(|c| group(&c, 1).map(str::to_owned))
            })
            .flatten()
            .or_else(|| {
                cut.as_ref()
                    .filter(|cut| !is_match(&p.positions_only, &trimmed[cut.len()..]))
                    .cloned()
            });
        let after_trimmed = line.tail(start + trimmed_len);
        let text = if kind == LinkKind::Path && is_match(&p.tsc_position_after, after_trimmed) {
            replace_first(&p.tsc_paren_position, &trimmed, |c| {
                format!(":{}:{}", &c[1], &c[2])
            })
        } else {
            trimmed.clone()
        };
        let located = if unquoted_path {
            let spanned =
                replace_first(&p.span_position, &text, |c| format!(":{}:{}", &c[1], &c[2]));
            let parenthesized = replace_first(&p.parenthesized_position, &spanned, |c| {
                to_position(&c[1], group(c, 2))
            });
            let bracketed = replace_first(&p.bracketed_position, &parenthesized, |c| {
                to_position(&c[1], group(c, 2))
            });
            let context = to_context_line_location(&bracketed);
            replace_first(&p.line_word, &context, |c| {
                match captures(&p.number_after_line_word, after_trimmed) {
                    Some(row) => format!(":{}", &row[1]),
                    None => c[0].to_owned(),
                }
            })
        } else {
            text.clone()
        };
        let frame = unquoted_path
            .then(|| {
                p.position_before_function
                    .find(&text)
                    .ok()
                    .flatten()
                    .map(|m| m.as_str().to_owned())
            })
            .flatten();
        let name = unquoted_path
            .then(|| {
                p.name_before_text
                    .find(&text)
                    .ok()
                    .flatten()
                    .map(|m| m.as_str().to_owned())
            })
            .flatten();
        let after_path = after_trimmed;
        let ends_in_position = {
            let digits = trimmed
                .chars()
                .rev()
                .take_while(char::is_ascii_digit)
                .count();
            let rest = &trimmed[..trimmed.len() - digits];
            let mut ok = digits > 0 && rest.ends_with(':');
            if !ok && digits > 0 && rest.ends_with('-') {
                let before = &rest[..rest.len() - 1];
                let first = before
                    .chars()
                    .rev()
                    .take_while(char::is_ascii_digit)
                    .count();
                ok = first > 0 && before[..before.len() - first].ends_with(':');
            }
            ok
        };
        let line_after_path = if kind == LinkKind::Path && !ends_in_position {
            let before_path = line.head(start);
            let first = |re: &Regex, text: &str| {
                captures(re, text).and_then(|c| group(&c, 1).map(str::to_owned))
            };
            if quoted_path.is_some() {
                first(&p.line_after_quote, after_path)
            } else {
                first(&p.line_after_path, after_path)
                    .or_else(|| {
                        (!continues)
                            .then(|| first(&p.dash_line_after_path, after_path))
                            .flatten()
                    })
                    .or_else(|| {
                        (!continues && is_match(&p.babel_prefix, before_path))
                            .then(|| first(&p.babel_position, after_path))
                            .flatten()
                    })
                    .or_else(|| {
                        (!continues && before_path == "[error] ")
                            .then(|| first(&p.prettier_position, after_path))
                            .flatten()
                    })
                    .or_else(|| {
                        (!continues && matches!(before_path, "ERROR in " | "WARNING in "))
                            .then(|| first(&p.webpack_position, after_path))
                            .flatten()
                    })
                    .or_else(|| {
                        (!continues)
                            .then(|| first(&p.rollup_position, after_path))
                            .flatten()
                    })
                    .or_else(|| first(&p.span_after_path, after_path))
                    .or_else(|| first(&p.position_before_member, after_path))
            }
        } else {
            None
        };
        let has_position = quoted_position.is_some_and(|p| !p.is_empty());
        let fallback = if let Some(f) = fallback_text {
            let end = start + char_len(&f);
            Some((f, end))
        } else if located != text {
            Some((located, start + trimmed_len))
        } else if let Some(frame) = frame {
            let end = start + char_len(&frame);
            Some((
                replace_first(&p.parenthesized_position, &frame, |c| {
                    to_position(&c[1], group(c, 2))
                }),
                end,
            ))
        } else {
            name.map(|n| {
                let end = start + char_len(&n);
                (n, end)
            })
        };
        let candidate = LinkMatch {
            kind,
            text: match line_after_path {
                None => text,
                Some(n) => format!("{text}:{n}"),
            },
            start,
            // A position outside quotes spans the closing quote in the terminal buffer.
            end: start + trimmed_len + usize::from(has_position),
            fallback,
            inner: Vec::new(),
        };

        let collides = existing
            .iter()
            .chain(matches.iter())
            .any(|other| overlaps((candidate.start, candidate.end), (other.start, other.end)));
        if collides {
            continue;
        }
        matches.push(candidate);
    }
    matches
}

/// Ends a path at the `](` that closes a Markdown label opened before it, which `separated` (the
/// same span of the line with label ends blanked) marks. Brackets opened within the path, as in
/// `foo[bar](baz).ts`, and a `]` no label opened are part of its name.
fn end_at_markdown_label(path: &str, separated: &str) -> String {
    let path: Vec<char> = path.chars().collect();
    let separated: Vec<char> = separated.chars().collect();
    let mut depth = 0i32;
    for (index, &c) in path.iter().enumerate() {
        if c != '[' && c != ']' {
            continue;
        }
        depth += if c == '[' { 1 } else { -1 };
        if depth < 0 && separated.get(index) == Some(&' ') && separated.get(index + 1) == Some(&' ')
        {
            return path[..index].iter().collect();
        }
    }
    path.iter().collect()
}

/// A folder whose name has a space would end at it, so an unquoted path under the terminal's own
/// folder is read from that folder on. Each match starts where a bare path could and runs to the
/// next space, as other paths do.
fn spaced_folder_candidates(line: &Line, separated: &Line, folder: &str) -> Vec<Candidate> {
    let p = patterns();
    // Windows tools may print the folder with either separator, as in `C:/My App` for `C:\My App`.
    let trimmed = folder.trim_end_matches(['\\', '/']);
    let source = trimmed
        .split(['\\', '/'])
        .map(fancy_regex::escape)
        .collect::<Vec<_>>()
        .join(r"[\\/]");
    let Ok(re) = Regex::new(&source) else {
        return Vec::new();
    };
    let tail_re = compile(r#"^(?:[\\/][^\s"'`<>]*)?"#);
    let mut found = Vec::new();
    for m in re.find_iter(line.text).flatten() {
        let index = line.char_of(m.start());
        let root = m.as_str();
        if let Some(prev) = line.char_before(index)
            && !(prev.is_whitespace()
                || matches!(
                    prev,
                    '"' | '\'' | '`' | '<' | '>' | '(' | '=' | ':' | '[' | '{' | '*'
                ))
        {
            continue;
        }
        let start = index + char_len(root);
        let tail = tail_re
            .find(line.tail(start))
            .ok()
            .flatten()
            .map_or("", |t| t.as_str());
        let tail_len = char_len(tail);
        let unlabelled = end_at_markdown_label(tail, separated.slice(start, start + tail_len));
        // A path that is ASCII up to a full-width mark ends there, as other paths do; the folder's
        // space is ASCII too, and a mark in the folder's own name stays.
        let stop = script_punctuation_after_ascii(&format!("{root}{unlabelled}").replace(' ', "_"));
        let root_len = char_len(root);
        let rest: String = match stop {
            Some(stop) if stop > root_len => unlabelled.chars().take(stop - root_len).collect(),
            _ => unlabelled,
        };
        let after = line.tail(start + char_len(&rest));
        // `/my app2` and `/my app.bak` are other folders; `/my app.` ends a sentence.
        if rest.is_empty() && !is_match(&p.after_folder_ends, after) {
            continue;
        }
        found.push(Candidate::plain(&format!("{root}{rest}"), index));
    }
    found
}

// ---------------------------------------------------------------------------------------------
// file:// links

fn percent_encode_path(path: &str) -> String {
    let mut out = String::new();
    for c in path.chars() {
        if c.is_control()
            || matches!(c, ' ' | '"' | '<' | '>' | '`' | '{' | '}')
            || (c as u32) > 0x7e
        {
            let mut buf = [0u8; 4];
            for byte in c.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// A `file:` URL in the output as a path link, read the way `new URL` does: the path is the exact
/// filename, so only a trailing `:12:3` is a position.
fn file_url_match(line: &Line, scheme: &str, index: usize) -> Option<LinkMatch> {
    let raw = scheme.trim_start_matches(['+', '-']);
    let start = index + char_len(scheme) - char_len(raw);
    let lower = raw.to_lowercase();
    let rest = lower.strip_prefix("file://")?;
    let host_length = if rest.starts_with("localhost") { 9 } else { 0 };
    if !rest[host_length..].starts_with('/') || rest[host_length + 1..].starts_with(['\\', '/']) {
        return None;
    }
    let emphasis = if raw.contains('*') {
        let before = line.head(start);
        let stars = before.chars().rev().take_while(|&c| c == '*').count();
        if stars > 0 {
            "*".repeat(stars)
        } else {
            opening_emphasis_before(line, start)
        }
    } else {
        String::new()
    };
    let text = trim_closing_delimiters(raw, &emphasis);
    let after_scheme = &text["file://".len()..];
    let path_start = after_scheme.find('/')?;
    let target = &after_scheme[path_start..];
    let (target, hash) = match target.find('#') {
        Some(i) => (&target[..i], &target[i..]),
        None => (target, ""),
    };
    let (pathname, search) = match target.find('?') {
        Some(i) => (&target[..i], &target[i..]),
        None => (target, ""),
    };
    let pathname = percent_encode_path(&pathname.replace('\\', "/"));
    let tail = format!("{pathname}{search}{hash}");
    let position = captures(re_position_at_end(), &tail);
    let position_index = position.as_ref().and_then(|p| p.get(0)).map(|m| m.start());
    let cut = position_index.unwrap_or(pathname.len()).min(pathname.len());
    let filename = restore_drive(&pathname[..cut]);
    let lower_name = filename.to_lowercase();
    if filename == "/"
        || lower_name.contains("%00")
        || lower_name.starts_with("//")
        || lower_name.starts_with("/%2f")
        || lower_name.starts_with("/%5c")
    {
        return None;
    }
    let hash = match &position {
        Some(p) => format!(
            "#L{}{}",
            &p[1],
            group(p, 2).map_or(String::new(), |c| format!("C{c}"))
        ),
        None => hash.to_owned(),
    };
    Some(LinkMatch {
        kind: LinkKind::Path,
        text: format!("file://{filename}{hash}"),
        start,
        end: start + char_len(&text),
        fallback: None,
        inner: Vec::new(),
    })
}

fn re_position_at_end() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| compile(r":([0-9]+)(?::([0-9]+))?$"))
}

/// `/c%3a/` is the drive `/c:/`.
fn restore_drive(pathname: &str) -> String {
    let b = pathname.as_bytes();
    if b.len() >= 6
        && b[0] == b'/'
        && b[1].is_ascii_lowercase()
        && pathname[2..5].eq_ignore_ascii_case("%3a")
        && b[5] == b'/'
    {
        format!("/{}:/{}", b[1] as char, &pathname[6..])
    } else {
        pathname.to_owned()
    }
}

// ---------------------------------------------------------------------------------------------
// The whole line

/// T3's `extractTerminalLinks` with no terminal folder: every URL and file path of one line of
/// output, in order.
#[cfg(test)]
pub fn extract_links(line: &str) -> Vec<LinkMatch> {
    extract_links_in(line, None, false)
}

/// `folder` is the terminal's own folder, which a path under it may spell with spaces. `continues`
/// says the line goes on past the text given, as a wrapped row cut off by the viewport does, so
/// nothing may be read from where the text ends.
pub fn extract_links_in(line_text: &str, folder: Option<&str>, continues: bool) -> Vec<LinkMatch> {
    let p = patterns();
    let line = Line::new(line_text);

    let frame = if continues {
        None
    } else {
        captures(&p.node_frame, line_text)
    };
    let location = frame.as_ref().and_then(|f| f.get(1).or_else(|| f.get(2)));
    let location = location.map(|m| (line.char_of(m.start()), line.char_of(m.end())));
    if let Some((start, end)) = location
        && !line.tail(start).starts_with("file:")
    {
        return vec![LinkMatch {
            kind: LinkKind::Path,
            text: line.slice(start, end).to_owned(),
            start,
            end,
            fallback: None,
            inner: Vec::new(),
        }];
    }
    let prompt_matches: Vec<LinkMatch> = captures(&p.powershell_prompt, line_text)
        .and_then(|c| group(&c, 1).map(str::to_owned))
        .map(|path| {
            let end = 3 + char_len(&path);
            LinkMatch {
                kind: LinkKind::Path,
                text: path,
                start: 3,
                end,
                fallback: None,
                inner: Vec::new(),
            }
        })
        .into_iter()
        .collect();
    let separated_text = separate_markdown_link_destinations(line_text);
    let separated = Line::new(&separated_text);
    let schemes: Vec<Candidate> = match location {
        Some((start, end)) => vec![Candidate::plain(line.slice(start, end), start)],
        None => matches_of(&p.scheme_url, &separated),
    };
    let mut non_path_ranges: Vec<(usize, usize)> = p
        .request_route
        .find_iter(line_text)
        .flatten()
        .map(|m| (line.char_of(m.start()), line.char_of(m.end())))
        .collect();
    non_path_ranges.extend(
        schemes
            .iter()
            .map(|s| (s.index, s.index + char_len(&s.text))),
    );
    let remote_tails: Vec<(usize, usize)> = p
        .scp_remote
        .find_iter(line_text)
        .flatten()
        .map(|m| {
            let colon = m.as_str().find(':').unwrap_or(0);
            (line.char_of(m.start() + colon + 1), line.char_of(m.end()))
        })
        .collect();
    let file_matches: Vec<LinkMatch> = schemes
        .iter()
        .filter_map(|s| file_url_match(&line, &s.text, s.index))
        .collect();
    let url_matches = collect_matches(
        &line,
        LinkKind::Url,
        matches_of(&p.url, &separated),
        &prompt_matches,
        false,
    );
    let is_path = |m: &LinkMatch| {
        !non_path_ranges
            .iter()
            .any(|&range| overlaps((m.start, m.end), range))
            && !remote_tails
                .iter()
                .any(|&(start, end)| m.start >= start && m.end <= end)
    };
    let tsc = first_of(&p.tsc_spaced, &line);
    let quoted = quoted_path_candidates(&line);
    // Any space in a tsc path may instead separate a build prefix, so its bare paths stay fallbacks.
    let may_include_prose = |m: &LinkMatch| {
        tsc.as_ref().is_some_and(|t| t.index == m.start) || is_match(&p.quoted_prose, &m.text)
    };
    let delimited_candidates: Vec<Candidate> = tsc.iter().cloned().chain(quoted).collect();
    let existing: Vec<LinkMatch> = prompt_matches
        .iter()
        .chain(url_matches.iter())
        .cloned()
        .collect();
    let mut delimited_matches: Vec<LinkMatch> = collect_matches(
        &line,
        LinkKind::Path,
        delimited_candidates,
        &existing,
        false,
    )
    .into_iter()
    .filter(|m| !may_include_prose(m) || is_path(m))
    .collect();
    let folder_matches = match folder {
        Some(folder) if folder.chars().any(char::is_whitespace) => collect_matches(
            &line,
            LinkKind::Path,
            spaced_folder_candidates(&line, &separated, folder),
            &existing,
            continues,
        ),
        _ => Vec::new(),
    };

    let sep = &separated;
    let mut bare_candidates: Vec<Candidate> = Vec::new();
    let single = |re: &Regex| first_of(re, sep);
    bare_candidates.extend(single(&p.go_config));
    if !continues {
        bare_candidates.extend(single(&p.dash_script_name));
        bare_candidates.extend(single(&p.swift));
        bare_candidates.extend(php_file(&p.php_error, sep));
        bare_candidates.extend(single(&p.include));
        bare_candidates.extend(single(&p.gdb_frame));
        bare_candidates.extend(single(&p.psql));
        bare_candidates.extend(single(&p.xmllint));
    }
    bare_candidates.extend(single(&p.hadolint));
    bare_candidates.extend(single(&p.codespell));
    bare_candidates.extend(single(&p.roff));
    bare_candidates.extend(single(&p.chktex));
    if !continues {
        bare_candidates.extend(single(&p.cpplint));
        bare_candidates.extend(single(&p.pydocstyle));
    }
    bare_candidates.extend(matches_of(&p.file_path, sep));
    let mut bare_existing = existing.clone();
    bare_existing.extend(folder_matches.iter().cloned());
    let bare_matches = collect_matches(
        &line,
        LinkKind::Path,
        bare_candidates,
        &bare_existing,
        continues,
    );

    let mut unquoted_matches: Vec<LinkMatch> = Vec::new();
    for m in folder_matches.into_iter().chain(bare_matches) {
        let delimited = delimited_matches
            .iter()
            .position(|other| overlaps((m.start, m.end), (other.start, other.end)));
        match delimited {
            None => unquoted_matches.push(m),
            Some(i) => {
                if may_include_prose(&delimited_matches[i]) && is_path(&m) {
                    delimited_matches[i].inner.push(m);
                }
            }
        }
    }
    let mut all: Vec<LinkMatch> = prompt_matches
        .into_iter()
        .chain(url_matches)
        .chain(delimited_matches)
        .chain(unquoted_matches)
        .filter(|m| {
            (m.kind == LinkKind::Url
                && !file_matches
                    .iter()
                    .any(|f| overlaps((m.start, m.end), (f.start, f.end))))
                || is_path(m)
        })
        .collect();
    all.extend(file_matches);
    all.sort_by_key(|m| m.start);
    all
}

/// The file the `php -l` error names, read from the group so no look-behind rescans the row.
fn php_file(re: &Regex, line: &Line) -> Option<Candidate> {
    let caps = captures(re, line.text)?;
    let m = caps.get(1)?;
    Some(Candidate::plain(m.as_str(), line.char_of(m.start())))
}

/// The link under a column of the line.
#[cfg(test)]
pub fn link_at(line: &str, column: usize) -> Option<LinkMatch> {
    link_at_in(line, column, None, false)
}

pub fn link_at_in(
    line: &str,
    column: usize,
    folder: Option<&str>,
    continues: bool,
) -> Option<LinkMatch> {
    extract_links_in(line, folder, continues)
        .into_iter()
        .find(|m| (m.start..m.end).contains(&column))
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
    if text.len() >= 7 && text[..7].eq_ignore_ascii_case("file://") {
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
    let path = if crate::host_fs::is_absolute(&expanded) {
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

    /// T3's own cases (`terminal-links.test.ts`), read from the real function: each line with the
    /// terminal folder and wrap flag it was tried with, and the links it found.
    #[test]
    fn t3_cases_agree() {
        #[derive(serde::Deserialize)]
        struct Case {
            line: String,
            folder: Option<String>,
            continues: bool,
            links: Vec<Expected>,
        }
        #[derive(serde::Deserialize)]
        struct Expected {
            kind: String,
            text: String,
            start: usize,
            end: usize,
            fallback: Option<ExpectedFallback>,
            inner: Vec<Expected>,
        }
        #[derive(serde::Deserialize)]
        struct ExpectedFallback {
            text: String,
            end: usize,
        }
        fn same(expected: &Expected) -> LinkMatch {
            LinkMatch {
                kind: if expected.kind == "url" {
                    LinkKind::Url
                } else {
                    LinkKind::Path
                },
                text: expected.text.clone(),
                start: expected.start,
                end: expected.end,
                fallback: expected.fallback.as_ref().map(|f| (f.text.clone(), f.end)),
                inner: expected.inner.iter().map(same).collect(),
            }
        }
        let cases: Vec<Case> =
            serde_json::from_str(include_str!("terminal_links_cases.json")).expect("cases");
        assert!(cases.len() > 250);
        let mut failures = Vec::new();
        for case in &cases {
            let got = extract_links_in(&case.line, case.folder.as_deref(), case.continues);
            let want: Vec<LinkMatch> = case.links.iter().map(same).collect();
            if got != want {
                failures.push(format!(
                    "{:?} (folder {:?}, continues {})\n  want {want:?}\n  got  {got:?}",
                    case.line, case.folder, case.continues
                ));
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
        // T3 reads the `p://` of a bare scheme as a path; it names no file, so it opens nothing.
        assert_eq!(texts("http://"), [path("p://")]);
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
        assert_eq!(
            texts("redis://host/0 and file:///a/b"),
            [path("file:///a/b")]
        );
        assert_eq!(texts("git@github.com:acme/w.git"), []);
    }

    #[test]
    fn a_path_under_a_spaced_terminal_folder_is_one_link() {
        let found = extract_links_in(
            "error at /Users/jane/My App/src/index.ts:12: failed",
            Some("/Users/jane/My App"),
            false,
        );
        assert_eq!(found[0].text, "/Users/jane/My App/src/index.ts:12");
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

    #[test]
    fn compiler_position_formats_read_as_positions() {
        let m = &extract_links("[ERROR] /src/A.java:[12,4] cannot find")[0];
        assert_eq!(m.fallback, Some(("/src/A.java:12:4".to_owned(), 26)));
        let m = &extract_links("   at X.Y() in /src/A.cs:line 29")[0];
        assert_eq!(m.text, "/src/A.cs:line");
        assert_eq!(m.fallback, Some(("/src/A.cs:29".to_owned(), 29)));
        assert_eq!(
            extract_links("in /src/A.cs:line x")[0].fallback,
            Some(("/src/A.cs".to_owned(), 12))
        );
        let m = &extract_links("> /tmp/a.py(3)f()->None")[0];
        assert_eq!(m.fallback, Some(("/tmp/a.py:3".to_owned(), 14)));
        let m = &extract_links("> /tmp/a.py(3)f()")[0];
        assert_eq!(m.fallback, Some(("/tmp/a.py:3".to_owned(), 14)));
    }
}
