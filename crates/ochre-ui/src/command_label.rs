//! What a work-log row says about a shell command, after T3's `client-runtime/src/work-log/commandLabel.ts`:
//! the program a command runs ("git" for `bash -lc 'cd x && git status'`), the script a shell
//! wrapper carries, and which highlighter reads a command. Nothing here runs a command; it reads
//! the text the way a shell would, enough to find the first real program.
//!
//! Positions are character indexes (T3's are UTF-16 units; they only meet inside this module).

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::OnceLock;

use fancy_regex::Regex;

macro_rules! re {
    ($pattern:expr) => {{
        static RE: OnceLock<Regex> = OnceLock::new();
        RE.get_or_init(|| Regex::new($pattern).expect("command label regex"))
    }};
}

fn is_match(re: &Regex, text: &str) -> bool {
    re.is_match(text).unwrap_or(false)
}

fn captures<'a>(re: &Regex, text: &'a str) -> Option<fancy_regex::Captures<'a, str>> {
    re.captures(text).ok().flatten()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wrapper {
    Env,
    Sudo,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Context {
    Exec,
    Shell,
}

/// T3's `CommandProgram`: a name, `null` (alias lookup may still run), or an explicit generic
/// label that outer shell wrappers must keep.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Program {
    Null,
    Generic,
    Name(String),
}

impl Program {
    fn is_null(&self) -> bool {
        *self == Program::Null
    }
    fn of(name: Option<String>) -> Self {
        name.map_or(Program::Null, Program::Name)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quote {
    Double,
    Single,
    AnsiC,
}

impl Quote {
    fn closer(self) -> char {
        match self {
            Quote::Double => '"',
            Quote::Single | Quote::AnsiC => '\'',
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PayloadShell {
    Posix,
    Fish,
    Windows,
}

const MAX_COMMAND_SEGMENTS: i32 = 64;

const SHELL_PROGRAMS: &[&str] = &["sh", "bash", "zsh", "dash", "ash", "ksh", "fish"];
const WINDOWS_SHELL_PROGRAMS: &[&str] = &[
    "cmd",
    "cmd.exe",
    "powershell",
    "powershell.exe",
    "pwsh",
    "pwsh.exe",
];
// Small first steps. The next command says more about the work, when there is one to name.
const LEAD_IN_PROGRAMS: &[&str] = &[
    "date",
    "echo",
    "mkdir",
    "printf",
    "pwd",
    "write-host",
    "write-output",
];
const SHELL_COMMAND_WRAPPERS: &[&str] = &["builtin", "command", "exec"];
const SHELL_PRECOMMAND_MODIFIERS: &[&str] = &["nocorrect", "noglob", "time"];
const POWERSHELL_SETUP_PROGRAMS: &[&str] = &["pop-location", "push-location", "set-location"];
const SKIPPABLE_SUDO_PROBES: &[&str] = &["[", "[[", "test", "true"];
const NON_PROGRAM_PREFIX_CHARACTERS: &str = "<>(){}[];|&$`#!%@:";
const NON_PROGRAM_SUFFIX_CHARACTERS: &str = "){]}`";

/// powershell.exe and pwsh accept any prefix of a parameter name that is at least as long as its
/// shortest unambiguous form, plus a few extra aliases.
const POWERSHELL_PARAMETERS: &[(&str, &str, &[&str])] = &[
    ("command", "c", &[]),
    ("configurationname", "config", &[]),
    ("configurationfile", "configurationfile", &[]),
    ("custompipename", "custompipename", &[]),
    ("encodedcommand", "e", &["ec"]),
    ("executionpolicy", "ex", &["ep"]),
    ("file", "f", &[]),
    ("inputformat", "inp", &["if"]),
    ("mta", "mta", &[]),
    ("nologo", "nol", &[]),
    ("noninteractive", "noni", &[]),
    ("noprofile", "nop", &[]),
    ("outputformat", "o", &["of"]),
    ("settingsfile", "settingsfile", &["settings"]),
    ("sta", "sta", &[]),
    ("version", "v", &[]),
    ("windowstyle", "w", &[]),
    ("workingdirectory", "wo", &["wd"]),
];
const POWERSHELL_FLAGS: &[&str] = &["mta", "nologo", "noninteractive", "noprofile", "sta"];
const POWERSHELL_OPTIONS_WITH_VALUE: &[&str] = &[
    "configurationfile",
    "configurationname",
    "custompipename",
    "executionpolicy",
    "inputformat",
    "outputformat",
    "settingsfile",
    "version",
    "windowstyle",
    "workingdirectory",
];
const START_PROCESS_FLAGS: &[&str] = &[
    "-confirm",
    "-debug",
    "-loaduserprofile",
    "-nonewwindow",
    "-passthru",
    "-usenewenvironment",
    "-verbose",
    "-wait",
    "-whatif",
];
const START_PROCESS_OPTIONS_WITH_VALUE: &[&str] = &[
    "-argumentlist",
    "-credential",
    "-environment",
    "-erroraction",
    "-errorvariable",
    "-informationaction",
    "-informationvariable",
    "-outbuffer",
    "-outvariable",
    "-pipelinevariable",
    "-progressaction",
    "-redirectstandarderror",
    "-redirectstandardinput",
    "-redirectstandardoutput",
    "-verb",
    "-warningaction",
    "-warningvariable",
    "-windowstyle",
    "-workingdirectory",
];

const NON_DESCRIPTIVE_SHELL_PROGRAMS: &[&str] = &[
    "!",
    "#",
    ".",
    ":",
    "[",
    "[[",
    "alias",
    "and",
    "autoload",
    "begin",
    "bg",
    "bind",
    "bindkey",
    "break",
    "builtin",
    "caller",
    "case",
    "catch",
    "cd",
    "command",
    "compgen",
    "complete",
    "compopt",
    "continue",
    "coproc",
    "declare",
    "dirs",
    "disown",
    "do",
    "done",
    "elif",
    "else",
    "enable",
    "end",
    "esac",
    "eval",
    "exec",
    "exit",
    "export",
    "false",
    "fc",
    "fg",
    "fi",
    "finally",
    "for",
    "foreach",
    "function",
    "getopts",
    "history",
    "if",
    "in",
    "jobs",
    "let",
    "local",
    "logout",
    "mapfile",
    "nocorrect",
    "noglob",
    "not",
    "or",
    "popd",
    "pushd",
    "read",
    "readarray",
    "readonly",
    "repeat",
    "return",
    "select",
    "set",
    "setopt",
    "shift",
    "shopt",
    "source",
    "switch",
    "suspend",
    "test",
    "then",
    "time",
    "times",
    "trap",
    "try",
    "true",
    "type",
    "typeset",
    "ulimit",
    "umask",
    "unalias",
    "unset",
    "unsetopt",
    "until",
    "wait",
    "while",
];

const TERMINAL_SHELL_PROGRAMS: &[&str] = &[
    "and", "begin", "break", "case", "catch", "continue", "coproc", "do", "done", "elif", "else",
    "end", "esac", "exec", "exit", "false", "fi", "finally", "for", "foreach", "function", "if",
    "in", "not", "or", "repeat", "return", "select", "switch", "then", "try", "until", "while",
];

const ENV_OPTIONS_WITH_VALUE: &[&str] = &["-a", "--argv0", "-C", "--chdir", "-u", "--unset"];
const ENV_FLAGS: &[&str] = &[
    "-",
    "-0",
    "--null",
    "-i",
    "--ignore-environment",
    "--debug",
    "-v",
];
const SUDO_OPTIONS_WITH_VALUE: &[&str] = &[
    "-C",
    "--close-from",
    "-D",
    "--chdir",
    "-g",
    "--group",
    "-h",
    "--host",
    "-p",
    "--prompt",
    "-R",
    "--chroot",
    "-r",
    "--role",
    "-T",
    "--command-timeout",
    "-t",
    "--type",
    "-u",
    "--user",
];
const SUDO_FLAGS: &[&str] = &[
    "-A",
    "--askpass",
    "-B",
    "--bell",
    "-b",
    "--background",
    "-E",
    "-H",
    "--set-home",
    "-i",
    "--login",
    "-k",
    "--reset-timestamp",
    "-N",
    "--no-update",
    "-n",
    "--non-interactive",
    "-P",
    "--preserve-groups",
    "-S",
    "--stdin",
    "-s",
    "--shell",
    "--preserve-env",
];

impl Wrapper {
    fn options_with_value(self) -> &'static [&'static str] {
        match self {
            Wrapper::Env => ENV_OPTIONS_WITH_VALUE,
            Wrapper::Sudo => SUDO_OPTIONS_WITH_VALUE,
        }
    }
    fn flags(self) -> &'static [&'static str] {
        match self {
            Wrapper::Env => ENV_FLAGS,
            Wrapper::Sudo => SUDO_FLAGS,
        }
    }
}

/// What an `env` or `sudo` option takes: how many words, or `env -S`'s command string.
enum WrapperOption {
    Words(usize),
    Command(String),
}

/// T3's `wrapperOption`; `None` for an option it does not know.
fn wrapper_option(wrapper: Wrapper, token: &str, next: Option<&str>) -> Option<WrapperOption> {
    // An assignment-only split string leaves the executable in the following words.
    let split_string = |value: Option<&str>, width: usize| {
        let value = value.filter(|v| !v.is_empty())?;
        let assignments =
            re!(r#"^\s*(?:[A-Za-z_]\w*=(?:"[^"\\]*"|'[^'\\]*'|[^\s"'\\])*(?:\s+|$))+$"#);
        Some(if is_match(assignments, value) {
            WrapperOption::Words(width)
        } else {
            WrapperOption::Command(value.to_owned())
        })
    };
    if wrapper == Wrapper::Env {
        if token == "--split-string" {
            return split_string(next, 2);
        }
        if let Some(value) = token.strip_prefix("--split-string=") {
            return split_string(Some(value), 1);
        }
    }
    if wrapper.flags().contains(&token) {
        return Some(WrapperOption::Words(1));
    }
    let values = wrapper.options_with_value();
    if token.starts_with("--") {
        if token.contains('=') {
            return Some(WrapperOption::Words(1));
        }
        return (values.contains(&token) && next.is_some()).then_some(WrapperOption::Words(2));
    }
    if token.chars().count() < 2 {
        return None;
    }
    let mut letters = token.chars().skip(1).peekable();
    while let Some(letter) = letters.next() {
        let flag = format!("-{letter}");
        let attached: String = letters.clone().collect();
        if wrapper == Wrapper::Env && flag == "-S" {
            return if attached.is_empty() {
                split_string(next, 2)
            } else {
                split_string(Some(&attached), 1)
            };
        }
        if values.contains(&flag.as_str()) {
            return if attached.is_empty() {
                next.map(|_| WrapperOption::Words(2))
            } else {
                Some(WrapperOption::Words(1))
            };
        }
        if !wrapper.flags().contains(&flag.as_str()) {
            return None;
        }
    }
    Some(WrapperOption::Words(1))
}

thread_local! {
    // Unlike PowerShell and fish, POSIX shells keep Unicode spaces such as U+00A0 in words.
    static POSIX_WORD_RULES: Cell<bool> = const { Cell::new(false) };
    // Only cmd and PowerShell treat `\` as a path separator; POSIX shells and fish read it as an
    // escape. A bare command runs in the host's shell.
    static PAYLOAD_SHELL: Cell<Option<PayloadShell>> = const { Cell::new(None) };
}

fn payload_shell() -> Option<PayloadShell> {
    PAYLOAD_SHELL.with(Cell::get)
}

/// JavaScript's `\s` (no U+0085, with the byte order mark).
fn js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

fn has_word_separator(c: char) -> bool {
    if POSIX_WORD_RULES.with(Cell::get) {
        matches!(c, '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ')
    } else {
        js_space(c)
    }
}

fn has_word_separator_in(text: &str) -> bool {
    text.chars().any(has_word_separator)
}

fn at(text: &[char], index: usize) -> Option<char> {
    text.get(index).copied()
}

fn chars(text: &str) -> Vec<char> {
    text.chars().collect()
}

fn slice(text: &[char], start: usize, end: usize) -> String {
    let end = end.min(text.len());
    if start >= end {
        String::new()
    } else {
        text[start..end].iter().collect()
    }
}

fn trim_js(text: &str) -> &str {
    text.trim_matches(js_space)
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn is_assignment(token: &str) -> bool {
    is_match(re!(r"^[A-Za-z_][A-Za-z0-9_]*\+?="), token)
}

// ---------------------------------------------------------------------------------------------
// Powershell parameter names

fn power_shell_parameter(token: &str) -> Option<&'static str> {
    let key = token.strip_prefix('-')?.to_lowercase();
    for (name, shortest, aliases) in POWERSHELL_PARAMETERS {
        if aliases.contains(&key.as_str()) {
            return Some(name);
        }
        if key.chars().count() >= shortest.chars().count() && name.starts_with(&key) {
            return Some(name);
        }
    }
    None
}

/// pwsh prints its version and exits at -Version; Windows PowerShell reads a version value and runs.
fn is_pwsh_version(shell: &str, parameter: Option<&str>) -> bool {
    parameter == Some("version") && shell.starts_with("pwsh")
}

// ---------------------------------------------------------------------------------------------
// Shell option reading

/// T3's `shellInvocation`: the word that holds the script and where in it the script starts.
fn shell_invocation(shell: &str, tokens: &[String], start: usize) -> Option<(usize, usize)> {
    // Bash reads every option before taking the script, so `-c` only marks command mode.
    let (mut inline, mut stdin) = (false, false);
    let mut index = start;
    while index < tokens.len() {
        let option = tokens[index].as_str();
        if option == "--" || option == "-" {
            return inline.then_some((index + 1, 0));
        }
        if !option.starts_with(['-', '+']) {
            return inline.then_some((index, 0));
        }
        if shell == "fish" {
            // fish takes the next token as the script even when it is `--`.
            if option == "--command" {
                return Some((index + 1, 0));
            }
            if option.starts_with("--command=") {
                return Some((index, "--command=".len()));
            }
            // A short value option ends the bundle; its value is attached (`-dcomplete`) or the next token.
            let caps = captures(re!(r"(?s)^-[hilnNPv]*([cCdDopf])(.*)$"), option);
            let letter = caps.as_ref().and_then(|c| c.get(1)).map(|m| m.as_str());
            let attached = caps
                .as_ref()
                .and_then(|c| c.get(2))
                .map_or("", |m| m.as_str());
            if letter == Some("c") {
                return Some(if attached.is_empty() {
                    (index + 1, 0)
                } else {
                    (index, option.chars().count() - attached.chars().count())
                });
            }
            if (letter.is_some() && attached.is_empty())
                || is_match(
                    re!(
                        r"^--(?:init-command|debug(?:-stack-frames|-output)?|profile(?:-startup)?|features)$"
                    ),
                    option,
                )
            {
                index += 1;
            }
            index += 1;
            continue;
        }
        if option.starts_with("--") {
            if option == "--command" {
                let dashed = tokens.get(index + 1).is_some_and(|t| t == "--");
                return Some((index + if dashed { 2 } else { 1 }, 0));
            }
            if (inline || stdin) && matches!(shell, "bash" | "sh" | "dash") {
                return None;
            }
            if option == "--rcfile"
                || option == "--init-file"
                || (shell == "zsh" && option == "--emulate")
            {
                index += 1;
            }
            index += 1;
            continue;
        }
        // zsh and ksh can attach an option name to -o. Letters in the name are not flags.
        let attaches = shell == "zsh" || shell == "ksh";
        let flags = if attaches {
            option.split('o').next().unwrap_or(option)
        } else {
            option
        };
        if !is_match(re!(r"^[-+][a-zA-Z]*$"), flags) {
            index += 1;
            continue;
        }
        if flags.contains('c') && (shell == "zsh" || flags.starts_with('-')) {
            inline = true;
        }
        if flags.contains('s') {
            stdin = flags.starts_with('-');
        }
        index += if attaches {
            usize::from(option.strip_prefix(flags) == Some("o"))
        } else {
            flags.chars().filter(|c| matches!(c, 'o' | 'O')).count()
        };
        if shell == "zsh" && flags.contains('b') {
            return inline.then_some((index + 1, 0));
        }
        index += 1;
    }
    inline.then_some((tokens.len(), 0))
}

/// The script an invocation names, from its offset on.
fn script_at(tokens: &[String], (index, offset): (usize, usize)) -> Option<String> {
    tokens.get(index).map(|t| t.chars().skip(offset).collect())
}

// ---------------------------------------------------------------------------------------------
// Quoting and expansions

struct ShellSyntax {
    redirections: HashMap<usize, bool>,
    token_ends: Option<Vec<usize>>,
    has_command_substitution: bool,
}

impl ShellSyntax {
    fn new(token_ends: bool) -> Self {
        Self {
            redirections: HashMap::new(),
            token_ends: token_ends.then(Vec::new),
            has_command_substitution: false,
        }
    }
}

#[derive(Clone)]
struct Heredoc {
    delimiter: String,
    strip_tabs: bool,
    quoted: bool,
}

fn quoted_param_frame(text: &[char], brace_index: usize) -> &'static str {
    let rest = slice(text, brace_index + 1, text.len());
    if is_match(
        re!(r"^(?:[A-Za-z_][A-Za-z0-9_]*(?:\[[^\]${]*\])?|[0-9]+|[*@#?$!-]):?[-=+?]"),
        &rest,
    ) {
        "\"}"
    } else {
        "}"
    }
}

struct Frames {
    stack: Vec<&'static str>,
    opens: Vec<isize>,
    heredoc_frames: Vec<Vec<Heredoc>>,
    arithmetic: Vec<bool>,
    saw_command_substitution: bool,
}

impl Frames {
    fn push(&mut self, frame: &'static str, at: isize) {
        if frame == "$)" {
            self.saw_command_substitution = true;
        }
        self.stack.push(frame);
        self.opens.push(at);
        if frame == "$)" || frame == "w)" {
            self.heredoc_frames.push(Vec::new());
        }
    }
    fn push_arithmetic(&mut self, at: usize) {
        self.push("A)", at as isize);
        self.push("a)", -1);
        self.arithmetic.push(false);
    }
}

/// Like bash, `$((`/`((` is arithmetic only when its first inner `)` is directly followed by `)`.
/// Otherwise it is reread as a command substitution or subshell: in place when the arithmetic scan
/// saw no `#` or `<<` (the only syntax read differently), else from that opening, skipping
/// openings already settled inside it so every opening is decided once and the scan stays linear.
fn quoted_expansion_end(
    text: &[char],
    start: usize,
    quote: Option<Quote>,
    syntax: Option<&mut ShellSyntax>,
) -> usize {
    let (end, saw) = quoted_expansion_scan(text, start, quote);
    if saw && let Some(syntax) = syntax {
        syntax.has_command_substitution = true;
    }
    end
}

fn quoted_expansion_scan(text: &[char], start: usize, quote: Option<Quote>) -> (usize, bool) {
    let open = if quote == Some(Quote::Double) && at(text, start) == Some('$') {
        at(text, start + 1)
    } else {
        None
    };
    if open != Some('(') && open != Some('{') {
        return (if open == Some('$') { start + 1 } else { start }, false);
    }
    let mut f = Frames {
        stack: Vec::new(),
        opens: Vec::new(),
        heredoc_frames: Vec::new(),
        arithmetic: Vec::new(),
        saw_command_substitution: false,
    };
    let mut settled_end: HashMap<usize, usize> = HashMap::new();
    if open == Some('(') && at(text, start + 2) == Some('(') {
        f.push_arithmetic(start);
    } else if open == Some('(') {
        f.push("$)", -1);
    } else {
        f.push(quoted_param_frame(text, start + 1), -1);
    }
    let mut i = start + f.stack.len() + 1;
    let mut word_start = true;
    while i < text.len() {
        let ch = text[i];
        let top = *f.stack.last().expect("frame");
        let in_command = matches!(top, "$)" | ")" | "w)");
        let in_arithmetic = matches!(top, "a)" | "A)");
        let allow_single = in_command || top == "}" || in_arithmetic;
        let pair = if ch == '$' && top != "'" && top != "$'" {
            at(text, i + 1)
        } else {
            None
        };
        if in_arithmetic
            && (ch == '#' || (ch == '<' && at(text, i + 1) == Some('<')))
            && let Some(dirty) = f.arithmetic.last_mut()
        {
            *dirty = true;
        }
        if (ch == '\\' && top != "'") || pair == Some('$') {
            i += 1;
        } else if top.ends_with(ch) {
            f.stack.pop();
            let opened = f.opens.pop().unwrap_or(-1);
            if top == "$)" || top == "w)" {
                f.heredoc_frames.pop();
            }
            if top == "A)" {
                f.arithmetic.pop();
            } else if opened >= 0 {
                settled_end.insert(opened as usize, i);
            }
            if top == "a)" && f.stack.last() == Some(&"A)") && at(text, i + 1) != Some(')') {
                let opening = f.opens.last().copied().unwrap_or(0).max(0) as usize;
                let dollar = at(text, opening) == Some('$');
                f.stack.pop();
                f.opens.pop();
                f.push(if dollar { "$)" } else { ")" }, opening as isize);
                if f.arithmetic.pop().unwrap_or(false) {
                    i = opening + usize::from(dollar);
                }
                word_start = true;
                i += 1;
                continue;
            }
        } else if pair == Some('(') || pair == Some('{') || (pair == Some('\'') && allow_single) {
            if let Some(&settled) = settled_end.get(&i) {
                i = settled;
                word_start = false;
                i += 1;
                continue;
            }
            if pair == Some('(') && at(text, i + 2) == Some('(') {
                f.push_arithmetic(i);
                i += 2;
            } else {
                let frame = match pair {
                    Some('(') => "$)",
                    Some('{') => {
                        if top == "\"" || top == "\"}" {
                            quoted_param_frame(text, i + 1)
                        } else {
                            "}"
                        }
                    }
                    _ => "$'",
                };
                f.push(frame, -1);
                i += 1;
            }
        } else if ch == '"' && (allow_single || top == "\"}") {
            f.push("\"", -1);
        } else if ch == '\'' && allow_single {
            f.push("'", -1);
        } else if ch == '(' && in_command && word_start && at(text, i + 1) == Some('(') {
            if let Some(&settled) = settled_end.get(&i) {
                i = settled;
                i += 1;
                continue;
            }
            f.push_arithmetic(i);
            i += 1;
        } else if ch == '(' && (in_command || in_arithmetic) {
            f.push(
                if in_arithmetic {
                    "a)"
                } else if word_start {
                    ")"
                } else {
                    "w)"
                },
                -1,
            );
        } else if ch == '<' && at(text, i + 1) == Some('<') && in_command {
            if at(text, i + 2) == Some('<') {
                i += 2;
            } else {
                let strip_tabs = at(text, i + 2) == Some('-');
                match read_heredoc_delimiter(text, i + if strip_tabs { 3 } else { 2 }, strip_tabs) {
                    Some((heredoc, end)) => {
                        if let Some(frame) = f.heredoc_frames.last_mut() {
                            frame.push(heredoc);
                        }
                        i = end - 1;
                    }
                    None => i += 1,
                }
            }
        } else if ch == '\n' && in_command && f.heredoc_frames.last().is_some_and(|h| !h.is_empty())
        {
            let heredocs = f.heredoc_frames.last().cloned().unwrap_or_default();
            match heredoc_body_end(text, i + 1, &heredocs) {
                None => return (text.len(), f.saw_command_substitution),
                Some(end) => {
                    if let Some(frame) = f.heredoc_frames.last_mut() {
                        frame.clear();
                    }
                    i = end - 1;
                }
            }
        } else if ch == '#' && in_command && word_start {
            match text[i + 1..].iter().position(|&c| c == '\n') {
                None => return (text.len(), f.saw_command_substitution),
                Some(offset) => i = i + 1 + offset - 1,
            }
        }
        if f.stack.is_empty() {
            return (i, f.saw_command_substitution);
        }
        if ch != '#' && !(ch == '\\' && at(text, i) == Some('\n')) {
            word_start = pair == Some('(')
                || (ch == ')' && top == ")")
                || (in_command && (has_word_separator(ch) || ";&|(".contains(ch)));
        }
        i += 1;
    }
    (text.len(), f.saw_command_substitution)
}

fn hex_value(c: char) -> Option<u32> {
    c.to_digit(16)
}

/// `^(?:\\(?:x[\dA-Fa-f]{1,2}|[0-7]{1,3}))+` at `index`: the bytes and the characters it spans.
fn ansi_c_byte_run(input: &[char], index: usize) -> Option<(Vec<u8>, usize)> {
    let mut bytes = Vec::new();
    let mut pos = index;
    loop {
        if at(input, pos) != Some('\\') {
            break;
        }
        let mut p = pos + 1;

        let value = if at(input, p) == Some('x') {
            p += 1;
            let mut digits = 0;
            let mut v = 0u32;
            while digits < 2 {
                match at(input, p).and_then(hex_value) {
                    Some(d) => {
                        v = v * 16 + d;
                        p += 1;
                        digits += 1;
                    }
                    None => break,
                }
            }
            if digits == 0 {
                break;
            }
            v
        } else {
            let mut digits = 0;
            let mut v = 0u32;
            while digits < 3 {
                match at(input, p).and_then(|c| c.to_digit(8)) {
                    Some(d) => {
                        v = v * 8 + d;
                        p += 1;
                        digits += 1;
                    }
                    None => break,
                }
            }
            if digits == 0 {
                break;
            }
            v
        };
        bytes.push((value & 0xff) as u8);
        pos = p;
    }
    (!bytes.is_empty()).then_some((bytes, pos - index))
}

/// `^\\(?:u([\dA-Fa-f]{1,4})|U([\dA-Fa-f]{1,8}))` at `index`: the code point and the length.
fn ansi_c_unicode(input: &[char], index: usize) -> Option<(u32, usize)> {
    if at(input, index) != Some('\\') {
        return None;
    }
    let max = match at(input, index + 1) {
        Some('u') => 4,
        Some('U') => 8,
        _ => return None,
    };
    let mut p = index + 2;
    let mut digits = 0;
    let mut v = 0u32;
    while digits < max {
        match at(input, p).and_then(hex_value) {
            Some(d) => {
                v = v.wrapping_mul(16).wrapping_add(d);
                p += 1;
                digits += 1;
            }
            None => break,
        }
    }
    (digits > 0).then_some((v, p - index))
}

fn ansi_c_escape(c: char) -> Option<char> {
    Some(match c {
        'a' => '\u{7}',
        'b' => '\u{8}',
        'e' | 'E' => '\u{1b}',
        'f' => '\u{c}',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'v' => '\u{b}',
        '\\' => '\\',
        '\'' => '\'',
        '"' => '"',
        '?' => '?',
        _ => return None,
    })
}

fn redirection_token_prefix(current: &str) -> bool {
    is_match(
        re!(r"^(?:(?:[0-9]+|\*|\{[A-Za-z_][A-Za-z0-9_]*\})?[<>]*|&>?)$"),
        current,
    )
}

fn push_token(
    tokens: &mut Vec<String>,
    current: &str,
    has_quotes: bool,
    end: usize,
    syntax: &mut Option<&mut ShellSyntax>,
) {
    if let Some(syntax) = syntax.as_deref_mut() {
        if has_quotes && syntax.redirections.contains_key(&tokens.len()) {
            syntax.redirections.insert(tokens.len(), true);
        }
        if let Some(ends) = &mut syntax.token_ends {
            ends.push(end);
        }
    }
    tokens.push(current.to_owned());
}

fn tokenize_shell_command(
    command: &str,
    mut syntax: Option<&mut ShellSyntax>,
) -> Option<Vec<String>> {
    let input = chars(trim_js(command));
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut quote: Option<Quote> = None;
    let mut escaping = false;
    let mut in_backticks = false;
    let mut substitution_depth = 0usize;
    let mut parameter_depths: Vec<usize> = Vec::new();
    let mut token_started = false;
    let mut token_has_quotes = false;

    let mut index = 0;
    while index < input.len() {
        let character = input[index];
        if escaping {
            current.push(character);
            escaping = false;
            token_started = true;
            token_has_quotes = true;
            index += 1;
            continue;
        }
        if character == '\\' && quote == Some(Quote::AnsiC) {
            if let Some((bytes, length)) = ansi_c_byte_run(&input, index) {
                current.push_str(&String::from_utf8_lossy(&bytes));
                index += length;
                continue;
            }
            if let Some((code, length)) = ansi_c_unicode(&input, index) {
                // Surrogates and values past U+10FFFF have no character to show; keep them as written.
                if let Some(c) = char::from_u32(code) {
                    current.push(c);
                    index += length;
                    continue;
                }
            }
            let next = at(&input, index + 1)?;
            match ansi_c_escape(next) {
                Some(c) => current.push(c),
                None => {
                    current.push('\\');
                    current.push(next);
                }
            }
            index += 2;
            continue;
        }
        if character == '\\' && quote != Some(Quote::Single) {
            let next = at(&input, index + 1);
            let is_windows_path = quote.is_none()
                && (payload_shell() == Some(PayloadShell::Windows)
                    || is_match(re!(r"^(?:[A-Za-z]:|\.{1,2})(?:\\\S*)?$"), &current)
                    // A launcher's arguments are its payload, but `\ ` stays a POSIX escape.
                    || (!has_word_separator(next.unwrap_or(' '))
                        && tokens.first().is_some_and(|t| {
                            WINDOWS_SHELL_PROGRAMS.contains(&basename(t).to_lowercase().as_str())
                        })));
            if (quote == Some(Quote::Double) || is_windows_path)
                && next.is_some_and(|n| !matches!(n, '"' | '\\' | '$' | '`' | '\n'))
            {
                current.push(character);
                token_started = true;
                index += 1;
                continue;
            }
            escaping = true;
            token_started = true;
            index += 1;
            continue;
        }
        if in_backticks {
            current.push(character);
            if character == '`' {
                in_backticks = false;
            }
            token_started = true;
            index += 1;
            continue;
        }
        if character == '`'
            && (quote.is_none() || quote == Some(Quote::Double))
            && let Some(syntax) = syntax.as_deref_mut()
        {
            syntax.has_command_substitution = true;
        }
        if let Some(q) = quote {
            if character == q.closer() {
                quote = None;
            } else {
                let end = quoted_expansion_end(&input, index, quote, syntax.as_deref_mut());
                if end == index {
                    current.push(character);
                } else {
                    current.push_str(&slice(&input, index, end + 1));
                }
                index = end;
            }
            token_started = true;
            index += 1;
            continue;
        }
        if character == '`' {
            current.push(character);
            in_backticks = true;
            token_started = true;
            index += 1;
            continue;
        }
        let in_parameter_word = parameter_depths.last() == Some(&substitution_depth);
        if character == '$' && at(&input, index + 1) == Some('{') {
            current.push_str("${");
            parameter_depths.push(substitution_depth);
            token_started = true;
            index += 2;
            continue;
        }
        if character == '{' && in_parameter_word {
            current.push(character);
            parameter_depths.push(substitution_depth);
            token_started = true;
            index += 1;
            continue;
        }
        if character == '}' && in_parameter_word {
            current.push(character);
            parameter_depths.pop();
            token_started = true;
            index += 1;
            continue;
        }
        if (character == '$' || (in_parameter_word && (character == '<' || character == '>')))
            && at(&input, index + 1) == Some('(')
        {
            if character == '$'
                && at(&input, index + 2) != Some('(')
                && let Some(syntax) = syntax.as_deref_mut()
            {
                syntax.has_command_substitution = true;
            }
            current.push(character);
            current.push('(');
            substitution_depth += 1;
            token_started = true;
            index += 2;
            continue;
        }
        if character == '(' && !in_parameter_word {
            current.push(character);
            substitution_depth += 1;
            token_started = true;
            index += 1;
            continue;
        }
        if character == ')' && !in_parameter_word && substitution_depth > 0 {
            current.push(character);
            substitution_depth -= 1;
            token_started = true;
            index += 1;
            continue;
        }
        if character == '$' && at(&input, index + 1) == Some('$') {
            current.push_str("$$");
            token_started = true;
            index += 2;
            continue;
        }
        if character == '$' && matches!(at(&input, index + 1), Some('\'' | '"')) {
            quote = Some(if at(&input, index + 1) == Some('\'') {
                Quote::AnsiC
            } else {
                Quote::Double
            });
            token_started = true;
            token_has_quotes = true;
            index += 2;
            continue;
        }
        if character == '"' || character == '\'' {
            quote = Some(if character == '"' {
                Quote::Double
            } else {
                Quote::Single
            });
            token_started = true;
            token_has_quotes = true;
            index += 1;
            continue;
        }
        if substitution_depth == 0
            && parameter_depths.is_empty()
            && token_started
            && (((character == '<' || character == '>')
                && (token_has_quotes || !redirection_token_prefix(&current)))
                || (character == '&' && at(&input, index + 1) == Some('>')))
        {
            push_token(&mut tokens, &current, token_has_quotes, index, &mut syntax);
            current.clear();
            token_has_quotes = false;
        }
        if let Some(syntax) = syntax.as_deref_mut()
            && (character == '<' || character == '>')
            && substitution_depth == 0
            && parameter_depths.is_empty()
            && !token_has_quotes
            && redirection_token_prefix(&current)
        {
            syntax.redirections.insert(tokens.len(), false);
        }
        if has_word_separator(character) {
            if substitution_depth > 0 || !parameter_depths.is_empty() {
                current.push(character);
                token_started = true;
                index += 1;
                continue;
            }
            if token_started {
                push_token(&mut tokens, &current, token_has_quotes, index, &mut syntax);
                current.clear();
                token_started = false;
                token_has_quotes = false;
            }
            index += 1;
            continue;
        }
        current.push(character);
        token_started = true;
        index += 1;
    }

    if quote.is_some()
        || escaping
        || in_backticks
        || substitution_depth > 0
        || !parameter_depths.is_empty()
    {
        return None;
    }
    if token_started {
        push_token(
            &mut tokens,
            &current,
            token_has_quotes,
            input.len(),
            &mut syntax,
        );
    }
    Some(tokens)
}

// ---------------------------------------------------------------------------------------------
// Splitting a command at its first separator

struct ShellCommandSplit {
    first_command: String,
    remaining_command: Option<String>,
    separator: Option<String>,
}

fn command_without_shell_comments(
    command: &[char],
    end: usize,
    comments: &[(usize, usize)],
) -> String {
    let mut result = String::new();
    let mut cursor = 0;
    for &(start, comment_end) in comments {
        if start >= end {
            break;
        }
        result.push_str(&slice(command, cursor, start));
        cursor = comment_end.min(end);
    }
    result.push_str(&slice(command, cursor, end));
    result
}

/// `\$'(?:[^'\\]|\\[\s\S])*'` at `index`: where its closing quote is.
fn ansi_c_quoted_end(command: &[char], index: usize) -> Option<usize> {
    if at(command, index) != Some('$') || at(command, index + 1) != Some('\'') {
        return None;
    }
    let mut p = index + 2;
    while p < command.len() {
        match command[p] {
            '\\' => {
                command.get(p + 1)?;
                p += 2;
            }
            '\'' => return Some(p),
            _ => p += 1,
        }
    }
    None
}

fn read_heredoc_delimiter(
    command: &[char],
    start: usize,
    strip_tabs: bool,
) -> Option<(Heredoc, usize)> {
    let mut index = start;
    while matches!(at(command, index), Some(' ' | '\t')) {
        index += 1;
    }
    let word_start = index;
    let mut delimiter = String::new();
    let mut quote: Option<char> = None;
    let mut escaping = false;
    let mut quoted = false;
    while index < command.len() {
        let character = command[index];
        if escaping {
            if quote == Some('"') && !"$`\"\\\n".contains(character) {
                delimiter.push('\\');
            }
            delimiter.push(character);
            escaping = false;
            index += 1;
            continue;
        }
        if character == '\\' && quote != Some('\'') {
            escaping = true;
            quoted = true;
            index += 1;
            continue;
        }
        if let Some(q) = quote {
            if character == q {
                quote = None;
            } else {
                delimiter.push(character);
            }
            index += 1;
            continue;
        }
        if character == '"' || character == '\'' {
            quote = Some(character);
            quoted = true;
            index += 1;
            continue;
        }
        if character == '$' && at(command, index + 1) == Some('$') {
            delimiter.push_str("$$");
            index += 2;
            continue;
        }
        if character == '$' && at(command, index + 1) == Some('\'') {
            let end = ansi_c_quoted_end(command, index)?;
            let span = slice(command, index, end + 1);
            delimiter.push_str(
                &tokenize_shell_command(&span, None)
                    .and_then(|t| t.into_iter().next())
                    .unwrap_or_default(),
            );
            quoted = true;
            index = end + 1;
            continue;
        }
        if js_space(character) || ";&|<>()".contains(character) {
            break;
        }
        delimiter.push(character);
        index += 1;
    }
    if index == word_start || quote.is_some() || escaping {
        return None;
    }
    Some((
        Heredoc {
            delimiter,
            strip_tabs,
            quoted,
        },
        index,
    ))
}

fn ends_with_odd_backslashes(line: &str) -> bool {
    line.chars().rev().take_while(|&c| c == '\\').count() % 2 == 1
}

fn heredoc_body_end(command: &[char], start: usize, heredocs: &[Heredoc]) -> Option<usize> {
    let mut cursor = start;
    for heredoc in heredocs {
        let mut found = false;
        let mut continued = String::new();
        while cursor <= command.len() {
            let newline = command
                .get(cursor..)
                .and_then(|rest| rest.iter().position(|&c| c == '\n'))
                .map(|p| p + cursor);
            let line_end = newline.unwrap_or(command.len());
            let raw_line = slice(command, cursor, line_end);
            // Shells drop a backslash-newline in an unquoted body, so a physical line alone does
            // not end it. bash and zsh match the joined line and dash does not, so a delimiter
            // formed across a continuation leaves the body end unknown.
            let line = format!(
                "{continued}{}",
                raw_line.strip_suffix('\r').unwrap_or(&raw_line)
            );
            let comparable = if heredoc.strip_tabs {
                line.trim_start_matches('\t')
            } else {
                line.as_str()
            };
            cursor = newline.map_or(command.len(), |n| n + 1);
            if comparable == heredoc.delimiter {
                if !continued.is_empty() {
                    return None;
                }
                found = true;
                break;
            }
            continued = if !heredoc.quoted && ends_with_odd_backslashes(&raw_line) {
                let mut kept = line.clone();
                kept.pop();
                kept
            } else {
                String::new()
            };
            if newline.is_none() {
                break;
            }
        }
        if !found {
            return None;
        }
    }
    Some(cursor)
}

fn command_after_heredocs(command: &[char], start: usize, heredocs: &[Heredoc]) -> Option<String> {
    let cursor = heredoc_body_end(command, start, heredocs)?;
    let rest = slice(command, cursor, command.len());
    let rest = trim_js(&rest);
    (!rest.is_empty()).then(|| rest.to_owned())
}

fn split_first_shell_command(command_text: &str) -> ShellCommandSplit {
    let command = chars(command_text);
    let mut quote: Option<Quote> = None;
    let mut here_string_quote: Option<char> = None;
    let mut escaping = false;
    let mut in_backticks = false;
    let mut in_comment = false;
    let mut substitution_depth = 0usize;
    let mut parameter_depths: Vec<usize> = Vec::new();
    let mut heredocs: Vec<Heredoc> = Vec::new();
    let mut comments: Vec<(usize, usize)> = Vec::new();
    let mut comment_start = 0;
    let mut separator_before_heredocs: Option<(usize, usize)> = None;

    let mut index = 0;
    while index < command.len() {
        let character = command[index];
        if let Some(q) = here_string_quote {
            if character == q
                && at(&command, index + 1) == Some('@')
                && (index == 0 || command[index - 1] == '\n')
            {
                here_string_quote = None;
                index += 1;
            }
            index += 1;
            continue;
        }
        if in_comment {
            if character != '\n' {
                index += 1;
                continue;
            }
            in_comment = false;
            comments.push((comment_start, index));
        }
        if escaping {
            escaping = false;
            index += 1;
            continue;
        }
        if character == '\\' && quote != Some(Quote::Single) {
            escaping = true;
            index += 1;
            continue;
        }
        if in_backticks {
            if character == '`' {
                in_backticks = false;
            }
            index += 1;
            continue;
        }
        if let Some(q) = quote {
            index = quoted_expansion_end(&command, index, quote, None);
            if character == q.closer() {
                quote = None;
            }
            index += 1;
            continue;
        }
        if character == '$' && matches!(at(&command, index + 1), Some('$' | '\'')) {
            if at(&command, index + 1) == Some('\'') {
                quote = Some(Quote::AnsiC);
            }
            index += 2;
            continue;
        }
        if character == '@'
            && matches!(at(&command, index + 1), Some('"' | '\''))
            && (at(&command, index + 2) == Some('\n')
                || (at(&command, index + 2) == Some('\r') && at(&command, index + 3) == Some('\n')))
        {
            here_string_quote = at(&command, index + 1);
            index += 2;
            continue;
        }
        if character == '"' || character == '\'' {
            quote = Some(if character == '"' {
                Quote::Double
            } else {
                Quote::Single
            });
            index += 1;
            continue;
        }
        if character == '`' {
            in_backticks = true;
            index += 1;
            continue;
        }
        let in_parameter_word = parameter_depths.last() == Some(&substitution_depth);
        if character == '#'
            && !in_parameter_word
            && (index == 0
                || has_word_separator(command[index - 1])
                || ";&|(".contains(command[index - 1]))
        {
            in_comment = true;
            comment_start = index;
            index += 1;
            continue;
        }
        if character == '$' && at(&command, index + 1) == Some('{') {
            parameter_depths.push(substitution_depth);
            index += 2;
            continue;
        }
        if character == '{' && in_parameter_word {
            parameter_depths.push(substitution_depth);
            index += 1;
            continue;
        }
        if character == '}' && in_parameter_word {
            parameter_depths.pop();
            index += 1;
            continue;
        }
        if matches!(character, '$' | '<' | '>') && at(&command, index + 1) == Some('(') {
            substitution_depth += 1;
            index += 2;
            continue;
        }
        if character == '(' && !in_parameter_word {
            substitution_depth += 1;
            index += 1;
            continue;
        }
        if character == ')' && !in_parameter_word && substitution_depth > 0 {
            substitution_depth -= 1;
            index += 1;
            continue;
        }
        if substitution_depth > 0 || !parameter_depths.is_empty() {
            index += 1;
            continue;
        }

        if character == '<' && at(&command, index + 1) == Some('<') {
            if at(&command, index + 2) == Some('<') {
                index += 3;
                continue;
            }
            let strip_tabs = at(&command, index + 2) == Some('-');
            match read_heredoc_delimiter(
                &command,
                index + if strip_tabs { 3 } else { 2 },
                strip_tabs,
            ) {
                None => {
                    return ShellCommandSplit {
                        first_command: trim_js(command_text).to_owned(),
                        remaining_command: None,
                        separator: None,
                    };
                }
                Some((heredoc, end)) => {
                    heredocs.push(heredoc);
                    index = end;
                    continue;
                }
            }
        }

        if character == '>' && at(&command, index + 1) == Some('|') {
            index += 2;
            continue;
        }

        let is_double_operator = (character == '&' && at(&command, index + 1) == Some('&'))
            || (character == '|' && matches!(at(&command, index + 1), Some('|' | '&')));
        let is_redirection_ampersand = character == '&'
            && ((index > 0 && matches!(command[index - 1], '>' | '<'))
                || at(&command, index + 1) == Some('>'));
        if (!is_double_operator && !";&|\n".contains(character)) || is_redirection_ampersand {
            index += 1;
            continue;
        }

        if character == '\n' && !heredocs.is_empty() {
            let separator = separator_before_heredocs;
            let first_command = command_without_shell_comments(
                &command,
                separator.map_or(index, |s| s.0),
                &comments,
            )
            .trim_start_matches(js_space)
            .to_owned();
            let before = separator
                .map(|(i, l)| slice(&command, i + l, index))
                .map(|s| trim_js(&s).to_owned())
                .unwrap_or_default();
            let following = command_after_heredocs(&command, index + 1, &heredocs);
            let remaining = [Some(before), following]
                .into_iter()
                .flatten()
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            return ShellCommandSplit {
                first_command,
                remaining_command: (!remaining.is_empty()).then_some(remaining),
                separator: Some(match separator {
                    Some((i, l)) => slice(&command, i, i + l),
                    None => "\n".to_owned(),
                }),
            };
        }
        if !heredocs.is_empty() {
            if separator_before_heredocs.is_none() {
                separator_before_heredocs = Some((index, if is_double_operator { 2 } else { 1 }));
            }
            if is_double_operator {
                index += 1;
            }
            index += 1;
            continue;
        }

        let first_command = command_without_shell_comments(&command, index, &comments)
            .trim_start_matches(js_space)
            .to_owned();
        let mut next = index + if is_double_operator { 2 } else { 1 };
        while at(&command, next).is_some_and(js_space) {
            next += 1;
        }
        let next_command = slice(&command, next, command.len());
        let next_command = trim_js(&next_command);
        return ShellCommandSplit {
            first_command,
            remaining_command: (!next_command.is_empty()).then(|| next_command.to_owned()),
            separator: Some(if is_double_operator {
                slice(&command, index, index + 2)
            } else {
                character.to_string()
            }),
        };
    }

    if in_comment {
        comments.push((comment_start, command.len()));
    }
    ShellCommandSplit {
        first_command: trim_js(&command_without_shell_comments(
            &command,
            command.len(),
            &comments,
        ))
        .to_owned(),
        remaining_command: None,
        separator: None,
    }
}

fn command_without_leading_shell_comments(command: &str) -> Option<String> {
    let mut remaining = command.trim_start_matches(js_space);
    while remaining.starts_with('#') {
        let newline = remaining.find('\n')?;
        remaining = remaining[newline + 1..].trim_start_matches(js_space);
    }
    (!remaining.is_empty()).then(|| remaining.to_owned())
}

/// Bash keeps a backslash before CR, so only labels, not the displayed script, treat
/// backslash-CRLF as a continuation.
fn without_shell_line_continuations(command: &str, join_crlf: bool) -> String {
    let text = chars(command);
    let mut normalized = String::new();
    let mut quote: Option<Quote> = None;
    let mut escaping = false;
    let mut index = 0;
    while index < text.len() {
        let character = text[index];
        if escaping {
            normalized.push(character);
            escaping = false;
            index += 1;
            continue;
        }
        if character == '\\' && quote != Some(Quote::Single) {
            if quote != Some(Quote::AnsiC) && at(&text, index + 1) == Some('\n') {
                index += 2;
                continue;
            }
            if join_crlf
                && quote != Some(Quote::AnsiC)
                && at(&text, index + 1) == Some('\r')
                && at(&text, index + 2) == Some('\n')
            {
                index += 3;
                continue;
            }
            normalized.push(character);
            escaping = true;
            index += 1;
            continue;
        }
        if let Some(q) = quote {
            if character == q.closer() {
                quote = None;
            }
        } else if character == '$' && matches!(at(&text, index + 1), Some('$' | '\'')) {
            if at(&text, index + 1) == Some('\'') {
                quote = Some(Quote::AnsiC);
            }
            normalized.push_str(&slice(&text, index, index + 2));
            index += 2;
            continue;
        } else if character == '"' || character == '\'' {
            quote = Some(if character == '"' {
                Quote::Double
            } else {
                Quote::Single
            });
        }
        normalized.push(character);
        index += 1;
    }
    normalized
}

// ---------------------------------------------------------------------------------------------
// Redirections and wrappers

/// `^((?:(?:\d+|\*|\{name\})?(?:<<<|<<-|<<|<>|>>|>\||<&|>&|<|>))|&>>|&>)(.*)$` with the dot
/// matching everything: the operator and what follows it.
fn redirection_operator(token: &str) -> Option<(String, String)> {
    let caps = captures(
        re!(
            r"(?s)^((?:(?:[0-9]+|\*|\{[A-Za-z_][A-Za-z0-9_]*\})?(?:<<<|<<-|<<|<>|>>|>\||<&|>&|<|>))|&>>|&>)(.*)$"
        ),
        token,
    )?;
    Some((caps[1].to_owned(), caps[2].to_owned()))
}

fn is_process_substitution(token: &str) -> bool {
    token.starts_with("<(") || token.starts_with(">(")
}

/// Where the tokens continue after a redirection at `index`; past the end when its operand is missing.
fn index_after_shell_redirection(
    tokens: &[String],
    index: usize,
    redirections: &HashMap<usize, bool>,
) -> Option<usize> {
    let has_quoted_operand = *redirections.get(&index)?;
    let token = tokens.get(index)?;
    if token.is_empty() || is_process_substitution(token) {
        return None;
    }
    let (_, operand) = redirection_operator(token)?;
    if !operand.is_empty() || has_quoted_operand {
        return Some(index + 1);
    }
    Some(if tokens.get(index + 1).is_none() {
        tokens.len() + 1
    } else {
        index + 2
    })
}

fn quote_shell_word(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// Redirection operators stay unquoted so re-tokenizing the result keeps them distinct from
/// literal words such as a quoted '>out'.
fn serialize_shell_tokens(
    tokens: &[String],
    start: usize,
    redirections: &HashMap<usize, bool>,
) -> String {
    tokens
        .iter()
        .enumerate()
        .skip(start)
        .map(|(i, token)| {
            let quoted_operand = redirections.get(&i).copied();
            let operator = match quoted_operand {
                Some(_) if !is_process_substitution(token) => redirection_operator(token),
                _ => None,
            };
            match operator {
                None => quote_shell_word(token),
                Some((op, operand)) => {
                    if !operand.is_empty() || quoted_operand == Some(true) {
                        format!("{op}{}", quote_shell_word(&operand))
                    } else {
                        op
                    }
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

enum ScriptTarget {
    Command(String),
    Index(usize),
}

/// util-linux `script [file] -c CMD` (options may follow the file) runs CMD in the shell: returned
/// as a string. BSD `script -q file command` returns the command's index; requiring an option
/// before the file avoids guessing at `script file`.
fn script_wrapped_command(tokens: &[String], index: usize) -> Option<ScriptTarget> {
    let mut file_index = 0;
    let mut i = index + 1;
    while let Some(token) = tokens.get(i) {
        if let Some(command) = token.strip_prefix("--command=") {
            return Some(ScriptTarget::Command(command.to_owned()));
        }
        if is_match(re!(r"^(?:-[adefkpqr]*c|--command)$"), token) {
            return tokens.get(i + 1).map(|t| ScriptTarget::Command(t.clone()));
        }
        if let Some(caps) = captures(re!(r"(?s)^-[adefkpqr]*c(.+)$"), token) {
            return Some(ScriptTarget::Command(caps[1].to_owned()));
        }
        if is_match(
            re!(r"^(?:-[adefkpqr]+|--(?:append|flush|force|quiet|return))$"),
            token,
        ) {
            i += 1;
            continue;
        }
        if token.starts_with('-') || redirection_operator(token).is_some() {
            return None;
        }
        if file_index != 0 {
            return (file_index > index + 1).then_some(ScriptTarget::Index(i));
        }
        file_index = i;
        i += 1;
    }
    None
}

/// T3's `shellWrapperTarget`: what `builtin`, `command` or `exec` runs.
enum WrapperTarget {
    /// `command -v`: nothing runs.
    Lookup,
    Index(usize),
}

fn shell_wrapper_target(
    wrapper: &str,
    tokens: &[String],
    start: usize,
    skip_redirections: impl Fn(usize) -> Option<usize>,
) -> Option<WrapperTarget> {
    let mut lookup = false;
    let mut index = start;
    while index < tokens.len() {
        index = skip_redirections(index)?;
        let option = tokens.get(index).map(String::as_str).unwrap_or_default();
        if !option.starts_with('-') || option == "-" {
            return Some(if lookup {
                WrapperTarget::Lookup
            } else {
                WrapperTarget::Index(index)
            });
        }
        if option == "--" {
            return if lookup {
                Some(WrapperTarget::Lookup)
            } else {
                skip_redirections(index + 1).map(WrapperTarget::Index)
            };
        }
        match wrapper {
            "command" => {
                if !is_match(re!(r"^-[pvV]+$"), option) {
                    return None;
                }
                lookup |= option.contains(['v', 'V']);
            }
            "exec" => {
                if is_match(re!(r"^-[cl]*a$"), option) {
                    // The next word names the process.
                    index = skip_redirections(index + 1)?;
                } else if !is_match(re!(r"(?s)^-[cl]+$|^-[cl]*a.+"), option) {
                    return None;
                }
            }
            _ => return None,
        }
        index += 1;
    }
    lookup.then_some(WrapperTarget::Lookup)
}

/// T3's `wrappedCommand`: the program a launcher such as `timeout` or `/usr/bin/time` runs.
fn wrapped_command(wrapper: &str, tokens: &[String], index: usize) -> Option<ScriptTarget> {
    let token = |i: usize| tokens.get(i).map(String::as_str);
    let word = |i: usize| {
        token(i)
            .filter(|t| !t.is_empty())
            .map(|_| ScriptTarget::Index(i))
    };
    match wrapper {
        "bundle" => (token(index + 1) == Some("exec"))
            .then(|| word(index + 2))
            .flatten(),
        "nohup" => {
            let mut target = index + 1;
            if token(target) == Some("--") {
                target += 1;
            }
            (!token(target).unwrap_or("").starts_with('-'))
                .then(|| word(target))
                .flatten()
        }
        "nice" => {
            let mut target = index + 1;
            loop {
                let option = token(target);
                if option == Some("--") {
                    return word(target + 1);
                }
                let Some(option) = option.filter(|o| o.starts_with('-')) else {
                    return word(target);
                };
                if option == "-n" || option == "--adjustment" {
                    if !is_match(re!(r"^[+-]?[0-9]+$"), token(target + 1).unwrap_or("")) {
                        return None;
                    }
                    target += 2;
                } else if is_match(re!(r"^(?:(?:-n|--adjustment=)[+-]?|--?)[0-9]+$"), option) {
                    target += 1;
                } else {
                    return None;
                }
            }
        }
        // GNU and BSD `/usr/bin/time`; the shell's own `time` takes only `-p`.
        "time" | "gtime" => {
            let mut target = index + 1;
            loop {
                let option = token(target);
                if let Some((_, rest)) = redirection_operator(option.unwrap_or("")) {
                    target += if rest.is_empty() { 2 } else { 1 };
                    continue;
                }
                if option == Some("--") {
                    return word(target + 1);
                }
                let Some(option) = option.filter(|o| o.starts_with('-')) else {
                    return word(target);
                };
                if is_match(re!(r"^(?:-[ahlpqv]*[fo]|--(?:format|output))$"), option) {
                    target += 2;
                } else if is_match(
                    re!(
                        r"(?s)^(?:-(?:[ahlpqv]+|[ahlpqv]*[fo].+)|--(?:append|portability|quiet|verbose)|--(?:format|output)=.+)$"
                    ),
                    option,
                ) {
                    target += 1;
                } else {
                    return None;
                }
            }
        }
        "script" => script_wrapped_command(tokens, index),
        // macOS has no `timeout`, so agents write `perl -e 'alarm shift; exec @ARGV' 30 CMD`.
        "perl" => {
            if token(index + 1) != Some("-e") {
                return None;
            }
            let caps = captures(
                re!(r"^\s*alarm[\s(]+(shift|[0-9]+)\)?\s*;\s*exec\s+@ARGV[\s;]*$"),
                token(index + 2).unwrap_or(""),
            )?;
            let target = index + if &caps[1] == "shift" { 4 } else { 3 };
            token(target).map(|_| ScriptTarget::Index(target))
        }
        "arch" => {
            let mut target = index + 1;
            while let Some(option) = token(target).filter(|o| o.starts_with('-')) {
                target += 1;
                if option == "--" {
                    break;
                }
                if matches!(option, "-arch" | "-d" | "-e") {
                    target += 1;
                } else if !is_match(re!(r"^-(?:arm64|arm64e|i386|x86_64|c)$"), option) {
                    return None;
                }
            }
            word(target)
        }
        "timeout" | "gtimeout" => {
            let mut target = index + 1;
            loop {
                let option = token(target);
                if option == Some("--") {
                    target += 1;
                    break;
                }
                let Some(option) = option.filter(|o| o.starts_with('-')) else {
                    break;
                };
                if is_match(re!(r"^(?:-[fpv]*[ks]|--(?:kill-after|signal))$"), option) {
                    target += 2;
                } else if is_match(
                    re!(
                        r"^(?:-(?:[fpv]+|[fpv]*[ks].+)|--(?:foreground|preserve-status|verbose)|--(?:kill-after|signal)=.+)$"
                    ),
                    option,
                ) {
                    target += 1;
                } else {
                    return None;
                }
            }
            (is_match(
                re!(r"^(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)[smhd]?$"),
                token(target).unwrap_or(""),
            ) && token(target + 1).is_some())
            .then_some(ScriptTarget::Index(target + 1))
        }
        _ => None,
    }
}

fn static_program_name(value: &str) -> Option<String> {
    let trimmed = trim_js(value);
    if trimmed.is_empty() || is_match(re!(r"^[A-Za-z][A-Za-z0-9+.-]*:(?![\\/])"), trimmed) {
        return None;
    }
    let program = trimmed.rsplit(['/', '\\']).next()?;
    if program.is_empty()
        || (program.chars().any(js_space) && !trimmed.contains(['/', '\\']))
        || program
            .chars()
            .next()
            .is_some_and(|c| NON_PROGRAM_PREFIX_CHARACTERS.contains(c))
        || program
            .chars()
            .last()
            .is_some_and(|c| NON_PROGRAM_SUFFIX_CHARACTERS.contains(c))
    {
        return None;
    }
    Some(program.to_owned())
}

fn leading_power_shell_literal(command: &str) -> Option<String> {
    let input = command.trim_start_matches(js_space);
    let first = input.chars().next();
    if first != Some('"') && first != Some('\'') {
        let token: &str = input.split(js_space).next().unwrap_or("");
        // Quotes (including PowerShell's typographic ones), escapes and subexpressions can hide a
        // delimiter, so only cut at a delimiter that comes before any of them.
        let stop = token.char_indices().find(|(_, c)| {
            matches!(
                c,
                ';' | '|'
                    | '&'
                    | '\''
                    | '"'
                    | '`'
                    | '$'
                    | '('
                    | '{'
                    | '\u{2018}'
                    | '\u{2019}'
                    | '\u{201a}'
                    | '\u{201b}'
                    | '\u{201c}'
                    | '\u{201d}'
                    | '\u{201e}'
            )
        });
        return static_program_name(match stop {
            Some((at, ';' | '|' | '&')) => &token[..at],
            _ => token,
        });
    }
    let quote = first?;
    let text: Vec<char> = input.chars().collect();
    let mut value = String::new();
    let mut index = 1;
    while index < text.len() {
        let character = text[index];
        if quote == '"' && character == '`' && at(&text, index + 1).is_some() {
            value.push(text[index + 1]);
            index += 2;
            continue;
        }
        if character == quote {
            if quote == '\'' && at(&text, index + 1) == Some('\'') {
                value.push('\'');
                index += 2;
                continue;
            }
            return static_program_name(&value);
        }
        value.push(character);
        index += 1;
    }
    None
}

/// `Some` when the command is a PowerShell call operator invocation (`& "tool" args`).
fn power_shell_call_operator_program_name(command: &str) -> Option<Option<String>> {
    let caps = captures(re!(r#"(?s)^\s*&(?:\s+|(?=["']))(.*)$"#), command)?;
    Some(leading_power_shell_literal(&caps[1]))
}

struct Matched {
    matched: bool,
    program: Program,
}

fn power_shell_assignment_program_name(
    command: &str,
    depth: i32,
    remaining_command: Option<&str>,
    segments_remaining: i32,
) -> Matched {
    let Some(assignment) = captures(
        re!(r"(?is)^\s*\$(?:(env|global|local|script):)?[A-Za-z_][A-Za-z0-9_]*\s*=\s*(.*)$"),
        command,
    ) else {
        return Matched {
            matched: false,
            program: Program::Null,
        };
    };
    if assignment
        .get(1)
        .is_some_and(|m| m.as_str().eq_ignore_ascii_case("env"))
    {
        return Matched {
            matched: true,
            program: remaining_command.map_or(Program::Null, |r| {
                program_name_internal(r, depth, Context::Shell, segments_remaining - 1, false)
            }),
        };
    }
    let value = trim_js(&assignment[2]).to_owned();
    // The POSIX-oriented segment splitter does not balance PowerShell arrays or hashtables. Do not
    // mistake a key after an internal semicolon for a command.
    if is_match(re!(r"(?i)^(?:\[ordered\]\s*)?@\s*[{(]"), &value) {
        return Matched {
            matched: true,
            program: Program::Null,
        };
    }
    if let Some(called) = power_shell_call_operator_program_name(&value) {
        return Matched {
            matched: true,
            program: Program::of(called),
        };
    }
    let direct =
        captures(re!(r"^(?:@?\(\s*)?([A-Za-z][A-Za-z0-9_.-]*)\b"), &value).map(|c| c[1].to_owned());
    if let Some(direct) = direct
        && !NON_DESCRIPTIVE_SHELL_PROGRAMS.contains(&direct.to_lowercase().as_str())
    {
        let parsed =
            program_name_internal(&value, depth + 1, Context::Shell, segments_remaining, false);
        return Matched {
            matched: true,
            program: if parsed.is_null() {
                Program::Name(direct)
            } else {
                parsed
            },
        };
    }
    Matched {
        matched: true,
        program: remaining_command.map_or(Program::Null, |r| {
            program_name_internal(r, depth, Context::Shell, segments_remaining - 1, false)
        }),
    }
}

fn shell_payload_program(shell: PayloadShell, script: &str, depth: i32, segments: i32) -> Program {
    let previous = (POSIX_WORD_RULES.with(Cell::get), payload_shell());
    POSIX_WORD_RULES.with(|c| c.set(shell == PayloadShell::Posix));
    PAYLOAD_SHELL.with(|c| c.set(Some(shell)));
    let program = program_name_internal(script, depth + 1, Context::Shell, segments, false);
    POSIX_WORD_RULES.with(|c| c.set(previous.0));
    PAYLOAD_SHELL.with(|c| c.set(previous.1));
    program
}

/// cmd reads the text after /c or /k itself. When that text opens with a doubled quote, cmd drops
/// the first and the last quote and runs the rest, so the inner quotes still hold a spaced program
/// path together. Returns that command line.
fn cmd_double_quoted_command_line(payload: &str) -> Option<String> {
    let text = chars(payload);
    let last_quote = text.iter().rposition(|&c| c == '"')?;
    (payload.starts_with("\"\"") && last_quote > 1).then(|| {
        format!(
            "{}{}",
            slice(&text, 1, last_quote),
            slice(&text, last_quote + 1, text.len())
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn windows_shell_payload_program_name(
    shell: &str,
    tokens: &[String],
    redirections: &HashMap<usize, bool>,
    text_after_token: &dyn Fn(usize) -> String,
    start: usize,
    depth: i32,
    remaining_command: Option<&str>,
    separator: Option<&str>,
    segments_remaining: i32,
) -> Matched {
    let parse_script = |script: &str| {
        let full = match (remaining_command, separator) {
            (Some(r), Some(s)) => format!("{script} {s} {r}"),
            _ => script.to_owned(),
        };
        shell_payload_program(PayloadShell::Windows, &full, depth, segments_remaining)
    };
    let parse_payload = |start_index: usize, first_token: Option<&str>| -> Program {
        let Some(first) = first_token.filter(|t| !t.is_empty()) else {
            return Program::Null;
        };
        parse_script(
            &if start_index + 1 < tokens.len() && !has_word_separator_in(first) {
                format!(
                    "{first} {}",
                    serialize_shell_tokens(tokens, start_index + 1, redirections)
                )
            } else {
                first.to_owned()
            },
        )
    };
    let token = |i: usize| tokens.get(i).map(String::as_str);

    if shell == "cmd" || shell == "cmd.exe" {
        #[allow(clippy::needless_range_loop)] // the loop also reads the tokens around `index`
        for index in start..tokens.len() {
            let option = tokens[index].to_lowercase();
            if option.chars().count() > 2 && (option.starts_with("/c") || option.starts_with("/k"))
            {
                let after = text_after_token(index - 1);
                let command_line =
                    cmd_double_quoted_command_line(&after.chars().skip(2).collect::<String>());
                let from_line = command_line.map_or(Program::Null, |l| parse_script(&l));
                let program = if from_line.is_null() {
                    let attached: String = tokens[index].chars().skip(2).collect();
                    parse_payload(index, Some(&attached))
                } else {
                    from_line
                };
                return Matched {
                    matched: true,
                    program,
                };
            }
            if option != "/c" && option != "/k" {
                continue;
            }
            let command_line = cmd_double_quoted_command_line(&text_after_token(index));
            let from_line = command_line.map_or(Program::Null, |l| parse_script(&l));
            let program = if from_line.is_null() {
                parse_payload(index + 1, token(index + 1))
            } else {
                from_line
            };
            return Matched {
                matched: true,
                program,
            };
        }
        return Matched {
            matched: false,
            program: Program::Null,
        };
    }

    let mut index = start;
    while index < tokens.len() {
        let option = tokens[index].as_str();
        let parameter = power_shell_parameter(option);
        if parameter == Some("command") {
            return Matched {
                matched: true,
                program: if token(index + 1) == Some("-") {
                    Program::Null
                } else {
                    parse_payload(index + 1, token(index + 1))
                },
            };
        }
        if parameter == Some("file") {
            let file = token(index + 1).unwrap_or("");
            return Matched {
                matched: true,
                program: if file == "-" {
                    Program::Null
                } else {
                    Program::of(static_program_name(file))
                },
            };
        }
        if parameter == Some("encodedcommand") || is_pwsh_version(shell, parameter) {
            return Matched {
                matched: true,
                program: Program::Null,
            };
        }
        if parameter.is_some_and(|p| POWERSHELL_OPTIONS_WITH_VALUE.contains(&p)) {
            index += 2;
            continue;
        }
        if parameter.is_some_and(|p| POWERSHELL_FLAGS.contains(&p)) {
            index += 1;
            continue;
        }
        if !option.starts_with('-') {
            return Matched {
                matched: true,
                program: Program::of(static_program_name(&tokens[index])),
            };
        }
        index += 1;
    }
    Matched {
        matched: false,
        program: Program::Null,
    }
}

fn start_process_program_name(tokens: &[String], start: usize) -> Option<String> {
    let mut index = start;
    while index < tokens.len() {
        let token = &tokens[index];
        let option = token.to_lowercase();
        if option == "-filepath" {
            return static_program_name(tokens.get(index + 1).map_or("", String::as_str));
        }
        if START_PROCESS_FLAGS.contains(&option.as_str()) {
            index += 1;
            continue;
        }
        if START_PROCESS_OPTIONS_WITH_VALUE.contains(&option.as_str()) {
            tokens.get(index + 1)?;
            index += 2;
            continue;
        }
        if token.starts_with('-') {
            return None;
        }
        return static_program_name(token);
    }
    None
}

/// `NAME=value` as a literal alias: the name, and the program its value names when it is static.
fn literal_assignment_program(token: &str) -> Option<(String, Option<String>)> {
    let caps = captures(re!(r"(?s)^([A-Za-z_][A-Za-z0-9_]*)=(.*)$"), token)?;
    let name = caps[1].to_owned();
    let mut value = trim_js(&caps[2]).to_owned();
    if value.is_empty() || value.contains(['$', '`']) {
        return Some((name, None));
    }
    if value.starts_with('(') && value.ends_with(')') {
        let inner = &value[1..value.len() - 1];
        value = tokenize_shell_command(inner, None)
            .and_then(|t| t.into_iter().next())
            .unwrap_or_default();
    } else if value.chars().any(js_space) && !value.contains(['/', '\\']) {
        return Some((name, None));
    }
    Some((name, static_program_name(&value)))
}

fn referenced_command_alias(token: &str) -> Option<String> {
    let caps = captures(
        re!(r"^\$(?:([A-Za-z_][A-Za-z0-9_]*)|\{([A-Za-z_][A-Za-z0-9_]*)(?:\[@\])?\})$"),
        token,
    )?;
    caps.get(1)
        .or_else(|| caps.get(2))
        .map(|m| m.as_str().to_owned())
}

fn program_for_segment(program: Program, remaining_command: Option<&str>) -> Program {
    if program == Program::Name("sleep".to_owned())
        && remaining_command.is_some_and(|r| command_without_leading_shell_comments(r).is_some())
    {
        Program::Generic
    } else {
        program
    }
}

fn literal_command_alias_program_name(command: &str) -> Program {
    let mut aliases: HashMap<String, String> = HashMap::new();
    let mut remaining_command = Some(command.to_owned());
    let mut control_flow_depth = 0usize;
    let mut segment_count = 0;
    while let Some(remaining) = remaining_command.take() {
        if segment_count >= 64 {
            break;
        }
        segment_count += 1;
        let Some(without_comments) = command_without_leading_shell_comments(&remaining) else {
            return Program::Null;
        };
        let split = split_first_shell_command(&without_comments);
        let first_command = without_shell_line_continuations(&split.first_command, true);
        let mut syntax = ShellSyntax::new(false);
        let Some(tokens) = tokenize_shell_command(&first_command, Some(&mut syntax)) else {
            return Program::Null;
        };

        let mut command_index = usize::from(matches!(
            tokens.first().map(String::as_str),
            Some("do" | "then")
        ));
        while command_index < tokens.len() {
            if let Some(after) =
                index_after_shell_redirection(&tokens, command_index, &syntax.redirections)
                && after <= tokens.len()
            {
                command_index = after;
                continue;
            }
            if is_assignment(&tokens[command_index]) {
                command_index += 1;
                continue;
            }
            break;
        }

        let alias_name = tokens
            .get(command_index)
            .and_then(|t| referenced_command_alias(t));
        if let Some(program) = alias_name.and_then(|n| aliases.get(&n)) {
            return program_for_segment(
                Program::Name(program.clone()),
                split.remaining_command.as_deref(),
            );
        }
        if syntax.has_command_substitution {
            return Program::Null;
        }

        let leading = tokens.first().map(String::as_str);
        if matches!(leading, Some("fi" | "done" | "esac")) {
            control_flow_depth = control_flow_depth.saturating_sub(1);
        }
        if matches!(
            leading,
            Some("if" | "for" | "while" | "until" | "select" | "case")
        ) {
            control_flow_depth += 1;
        }
        if control_flow_depth == 0 && leading == Some("unset") {
            for name in &tokens[1..] {
                aliases.remove(name);
            }
        }
        let assignment_start = usize::from(leading == Some("export"));
        let assignments: Vec<_> = tokens
            .iter()
            .skip(assignment_start)
            .map(|t| literal_assignment_program(t))
            .collect();
        if control_flow_depth == 0
            && !assignments.is_empty()
            && assignments.iter().all(Option::is_some)
        {
            for (name, program) in assignments.into_iter().flatten() {
                match program {
                    Some(program) => {
                        aliases.insert(name, program);
                    }
                    None => {
                        aliases.remove(&name);
                    }
                }
            }
        }
        remaining_command = split.remaining_command;
    }
    Program::Null
}

fn is_or_guard_exit(program: &str, separator: Option<&str>, after_or_guard: bool) -> bool {
    after_or_guard
        && (program == "exit" || program == "return")
        && !separator.is_some_and(|s| s.starts_with('|'))
}

#[allow(clippy::too_many_arguments)]
fn wrapped_shell_command_program_name(
    wrapper: &str,
    tokens: &[String],
    redirections: &HashMap<usize, bool>,
    start: usize,
    depth: i32,
    remaining_command: Option<&str>,
    separator: Option<&str>,
    segments_remaining: i32,
    after_or_guard: bool,
) -> Program {
    let skip_redirections = |from: usize| -> Option<usize> {
        let mut next = from;
        while next < tokens.len() {
            let Some(after) = index_after_shell_redirection(tokens, next, redirections) else {
                break;
            };
            if after > tokens.len() {
                return None;
            }
            next = after;
        }
        Some(next)
    };

    let target_index = match shell_wrapper_target(wrapper, tokens, start, skip_redirections) {
        Some(WrapperTarget::Index(i)) => i,
        Some(WrapperTarget::Lookup) => {
            return remaining_command.map_or(Program::Null, |r| {
                program_name_internal(
                    r,
                    depth,
                    Context::Shell,
                    segments_remaining - 1,
                    separator == Some("||"),
                )
            });
        }
        None => return Program::Null,
    };
    let Some(target) = tokens.get(target_index) else {
        return Program::Null;
    };
    if is_assignment(target) {
        return Program::Null;
    }

    let wrapped = program_name_internal(
        &serialize_shell_tokens(tokens, target_index, redirections),
        depth + 1,
        if wrapper == "exec" {
            Context::Exec
        } else {
            Context::Shell
        },
        segments_remaining,
        false,
    );
    if !wrapped.is_null() {
        return program_for_segment(wrapped, remaining_command);
    }

    if wrapper != "exec"
        && !target.is_empty()
        && *target == target.to_lowercase()
        && NON_DESCRIPTIVE_SHELL_PROGRAMS.contains(&target.as_str())
        && (!TERMINAL_SHELL_PROGRAMS.contains(&target.as_str())
            || is_or_guard_exit(target, separator, after_or_guard))
        && !((target == "true" || target == ":") && separator == Some("||"))
        && let Some(remaining) = remaining_command
    {
        return program_name_internal(
            remaining,
            depth,
            Context::Shell,
            segments_remaining - 1,
            separator == Some("||"),
        );
    }
    Program::Null
}

fn parse_command_program_name(
    command: &str,
    depth: i32,
    context: Context,
    segments_remaining: i32,
    after_or_guard: bool,
) -> Program {
    if depth >= 8 || segments_remaining <= 0 {
        return Program::Null;
    }
    let Some(without_comments) = command_without_leading_shell_comments(command) else {
        return Program::Null;
    };
    if is_match(
        re!(r"(?i)^(?:catch|finally|for|foreach|function|if|param|switch|try|while)\s*[{(]"),
        &without_comments,
    ) {
        return Program::Null;
    }
    if is_match(
        re!(r"^[A-Za-z_][A-Za-z0-9_]*\s*\(\s*\)\s*\{"),
        &without_comments,
    ) {
        return Program::Null;
    }
    // `&&` and `||` inside a `[[ ... ]]` expression are not top-level command separators. Keep
    // the label conservative instead of scanning the test body.
    if without_comments.starts_with("[[") {
        return Program::Null;
    }
    let split = split_first_shell_command(&without_comments);
    let remaining = split.remaining_command.as_deref();
    let separator = split.separator.as_deref();
    // An unquoted leading `!` negates the pipeline, flipping which `&&`/`||` branch runs next, so
    // label only the negated command and never a later one.
    if context == Context::Shell
        && let Some(caps) = captures(re!(r"(?s)^\s*!\s+(\S.*)$"), &split.first_command)
    {
        return program_name_internal(&caps[1], depth + 1, Context::Shell, 1, false);
    }
    if is_match(
        re!(r#"^@["'](?:\r?\n)"#),
        split.first_command.trim_start_matches(js_space),
    ) {
        return remaining.map_or(Program::Null, |r| {
            program_name_internal(r, depth, Context::Shell, segments_remaining - 1, false)
        });
    }
    let assignment = power_shell_assignment_program_name(
        &split.first_command,
        depth,
        remaining,
        segments_remaining,
    );
    if assignment.matched {
        return assignment.program;
    }
    let windows_path = captures(
        re!(r"(?i)^\s*((?:\.{1,2}|%[A-Za-z_][A-Za-z0-9_]*%|\$env:[A-Za-z_][A-Za-z0-9_]*)\\\S+)"),
        &split.first_command,
    )
    .map(|c| c[1].to_owned())
    .or_else(|| {
        if payload_shell() == Some(PayloadShell::Windows) {
            captures(
                re!(r"^\s*([A-Za-z0-9_.-]+(?:\\[A-Za-z0-9_.-]+)+)(?![^\s;|&<>])"),
                &split.first_command,
            )
            .map(|c| c[1].to_owned())
        } else {
            None
        }
    });
    if let Some(path) = windows_path {
        return Program::of(static_program_name(&path));
    }
    let command_text = trim_js(&without_shell_line_continuations(
        &split.first_command,
        true,
    ))
    .to_owned();
    let mut syntax = ShellSyntax::new(true);
    let Some(tokens) = tokenize_shell_command(&command_text, Some(&mut syntax)) else {
        return Program::Null;
    };
    if tokens.len() == 1
        && is_match(
            re!(r#"^\$?["']"#),
            split.first_command.trim_start_matches(js_space),
        )
        && (is_match(re!(r"[()=]"), &tokens[0]) || has_word_separator_in(&tokens[0]))
        && !tokens[0].contains(['/', '\\'])
    {
        return remaining.map_or(Program::Null, |r| {
            program_name_internal(r, depth, context, segments_remaining - 1, false)
        });
    }
    let redirections = syntax.redirections.clone();
    let token_ends = syntax.token_ends.clone().unwrap_or_default();
    let command_chars = chars(&command_text);
    let mut index = 0;
    let mut wrapper: Option<Wrapper> = None;
    let mut execution_context = context;
    let mut saw_assignment = false;
    let mut saw_redirection = false;

    while index < tokens.len() {
        let token = tokens[index].as_str();
        if token.is_empty() {
            return Program::Null;
        }
        if let Some(after) = index_after_shell_redirection(&tokens, index, &redirections) {
            if after > tokens.len() {
                return Program::Null;
            }
            saw_redirection = true;
            index = after;
            continue;
        }
        if is_assignment(token) {
            saw_assignment = true;
            index += 1;
            continue;
        }
        if execution_context == Context::Shell && token == ":" {
            return match remaining {
                Some(r) if separator != Some("||") => program_name_internal(
                    r,
                    depth,
                    execution_context,
                    segments_remaining - 1,
                    false,
                ),
                _ => Program::Null,
            };
        }
        let first_char = token.chars().next().unwrap_or(' ');
        if NON_PROGRAM_PREFIX_CHARACTERS.contains(first_char)
            && !(token.starts_with('$') && token.contains('/'))
        {
            let can_skip_bracket_probe = (execution_context == Context::Shell
                && token.starts_with('['))
                || (wrapper == Some(Wrapper::Sudo)
                    && SKIPPABLE_SUDO_PROBES.contains(&token)
                    && (token != "[[" || tokens[index + 1..].iter().any(|t| t == "]]")));
            return match remaining {
                Some(r) if can_skip_bracket_probe => program_name_internal(
                    r,
                    depth,
                    Context::Shell,
                    segments_remaining - 1,
                    separator == Some("||"),
                ),
                _ => Program::Null,
            };
        }
        let token_program = basename(token);
        let is_unqualified = token == token_program;
        if token_program == "env" || token_program == "sudo" {
            wrapper = Some(if token_program == "env" {
                Wrapper::Env
            } else {
                Wrapper::Sudo
            });
            execution_context = Context::Exec;
            index += 1;
            continue;
        }
        if wrapper.is_some() && token == "--" {
            wrapper = None;
            index += 1;
            continue;
        }
        if let (Some(w), true) = (wrapper, token.starts_with('-')) {
            match wrapper_option(w, token, tokens.get(index + 1).map(String::as_str)) {
                None => return Program::Null,
                Some(WrapperOption::Words(words)) => index += words,
                Some(WrapperOption::Command(command)) => {
                    return program_name_internal(
                        &command,
                        depth + 1,
                        execution_context,
                        segments_remaining,
                        false,
                    );
                }
            }
            continue;
        }
        let lower_token_program = token_program.to_lowercase();
        let shell_program = lower_token_program
            .strip_suffix(".exe")
            .unwrap_or(&lower_token_program)
            .to_owned();
        if SHELL_PROGRAMS.contains(&shell_program.as_str())
            && let Some(argument) = shell_invocation(&shell_program, &tokens, index + 1)
        {
            let Some(script) = script_at(&tokens, argument).filter(|s| !s.is_empty()) else {
                return Program::Null;
            };
            let program = shell_payload_program(
                if shell_program == "fish" {
                    PayloadShell::Fish
                } else {
                    PayloadShell::Posix
                },
                &script,
                depth,
                segments_remaining,
            );
            return program_for_segment(program, remaining);
        }
        if WINDOWS_SHELL_PROGRAMS.contains(&lower_token_program.as_str()) {
            let text_after = |token_index: usize| -> String {
                let end = token_ends.get(token_index).copied().unwrap_or(0);
                trim_js(&slice(&command_chars, end, command_chars.len())).to_owned()
            };
            let payload = windows_shell_payload_program_name(
                &lower_token_program,
                &tokens,
                &redirections,
                &text_after,
                index + 1,
                depth,
                remaining,
                separator,
                segments_remaining,
            );
            if payload.matched {
                return payload.program;
            }
        }
        if lower_token_program == "start-process"
            && let Some(started) = start_process_program_name(&tokens, index + 1)
        {
            return Program::Name(started);
        }
        if execution_context == Context::Shell
            && is_unqualified
            && SHELL_PRECOMMAND_MODIFIERS.contains(&token_program)
        {
            index += 1;
            if token_program == "time" && tokens.get(index).map(String::as_str) == Some("-p") {
                index += 1;
            }
            if token_program == "time" && tokens.get(index).map(String::as_str) == Some("--") {
                index += 1;
            }
            if tokens.get(index).is_some_and(|t| t.starts_with('-')) {
                return Program::Null;
            }
            continue;
        }
        if !token_program.is_empty() {
            match wrapped_command(token_program, &tokens, index) {
                Some(ScriptTarget::Command(payload)) => {
                    let program = shell_payload_program(
                        PayloadShell::Posix,
                        &payload,
                        depth,
                        segments_remaining,
                    );
                    if !program.is_null() {
                        return program_for_segment(program, remaining);
                    }
                }
                Some(ScriptTarget::Index(target_index)) => {
                    let wrapped = program_name_internal(
                        &serialize_shell_tokens(&tokens, target_index, &redirections),
                        depth + 1,
                        Context::Exec,
                        segments_remaining,
                        false,
                    );
                    if !wrapped.is_null() {
                        return program_for_segment(wrapped, remaining);
                    }
                }
                None => {}
            }
        }
        if is_unqualified && SHELL_COMMAND_WRAPPERS.contains(&token_program) {
            return wrapped_shell_command_program_name(
                token_program,
                &tokens,
                &redirections,
                index + 1,
                depth,
                remaining,
                separator,
                segments_remaining,
                after_or_guard,
            );
        }
        if (execution_context == Context::Shell
            || (wrapper == Some(Wrapper::Sudo) && SKIPPABLE_SUDO_PROBES.contains(&token_program)))
            && is_unqualified
            && !token_program.is_empty()
            && NON_DESCRIPTIVE_SHELL_PROGRAMS.contains(&token_program)
            && (!TERMINAL_SHELL_PROGRAMS.contains(&token_program)
                || (token_program == "false" && separator != Some("&&"))
                || is_or_guard_exit(token_program, separator, after_or_guard))
            && !(execution_context == Context::Shell
                && token_program == "true"
                && separator == Some("||"))
            && let Some(r) = remaining
        {
            if syntax.has_command_substitution
                && matches!(
                    token_program,
                    "declare" | "export" | "local" | "readonly" | "typeset"
                )
            {
                return Program::Generic;
            }
            return program_name_internal(
                r,
                depth,
                Context::Shell,
                segments_remaining - 1,
                token_program != "false" && separator == Some("||"),
            );
        }
        if execution_context == Context::Shell
            && is_unqualified
            && POWERSHELL_SETUP_PROGRAMS.contains(&lower_token_program.as_str())
            && let Some(r) = remaining
        {
            return program_name_internal(r, depth, Context::Shell, segments_remaining - 1, false);
        }
        if token_program.is_empty()
            || (is_unqualified && NON_DESCRIPTIVE_SHELL_PROGRAMS.contains(&token_program))
            || NON_PROGRAM_PREFIX_CHARACTERS.contains(token_program.chars().next().unwrap_or(' '))
            || NON_PROGRAM_SUFFIX_CHARACTERS.contains(token_program.chars().last().unwrap_or(' '))
            || token_program.ends_with("()")
            || is_match(re!(r"^[A-Za-z_][A-Za-z0-9_]*\(\)\{$"), token_program)
        {
            return Program::Null;
        }
        // `echo … > file` writes something, so it keeps its own label.
        if LEAD_IN_PROGRAMS.contains(&lower_token_program.as_str())
            && (token_program == "mkdir" || redirections.is_empty())
            && !separator.is_some_and(|s| s.starts_with('|'))
            && let Some(r) = remaining
            && let Program::Name(next) =
                program_name_internal(r, depth, Context::Shell, segments_remaining - 1, false)
            && !LEAD_IN_PROGRAMS.contains(&next.to_lowercase().as_str())
        {
            return Program::Name(next);
        }
        return program_for_segment(Program::Name(token_program.to_owned()), remaining);
    }

    if (saw_assignment || saw_redirection)
        && wrapper.is_none()
        && let Some(r) = remaining
    {
        if saw_assignment && syntax.has_command_substitution {
            return Program::Generic;
        }
        return program_name_internal(
            r,
            depth,
            execution_context,
            segments_remaining - 1,
            execution_context == Context::Shell && separator == Some("||"),
        );
    }
    Program::Null
}

fn program_name_internal(
    command: &str,
    depth: i32,
    context: Context,
    segments_remaining: i32,
    after_or_guard: bool,
) -> Program {
    if segments_remaining <= 0 {
        return Program::Null;
    }
    if let Some(called) = power_shell_call_operator_program_name(command) {
        return Program::of(called);
    }
    let parsed =
        parse_command_program_name(command, depth, context, segments_remaining, after_or_guard);
    if !parsed.is_null() {
        return parsed;
    }
    if context == Context::Shell {
        literal_command_alias_program_name(command)
    } else {
        Program::Null
    }
}

// ---------------------------------------------------------------------------------------------
// What the rest of the UI calls

/// The program a command runs, or `None` when it has none worth naming (shell syntax, a lookup,
/// a script T3 will not guess at). `windows_host` reads bare backslash paths as Windows paths.
pub(crate) fn command_program_name(command: &str, windows_host: bool) -> Option<String> {
    let previous = payload_shell();
    PAYLOAD_SHELL.with(|c| c.set(windows_host.then_some(PayloadShell::Windows)));
    let program = program_name_internal(command, 0, Context::Shell, MAX_COMMAND_SEGMENTS, false);
    PAYLOAD_SHELL.with(|c| c.set(previous));
    match program {
        Program::Name(name) => Some(name),
        _ => None,
    }
}

/// Escape bytes and other control characters render as invisible gaps; display shows them as
/// Unicode control pictures (ESC becomes U+241B) instead. Tab, newline and carriage return lay
/// out as whitespace, so CRLF scripts stay unmarked.
pub(crate) fn with_visible_control_characters(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{7f}' => '\u{2421}',
            '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' => {
                char::from_u32(0x2400 + c as u32).unwrap_or(c)
            }
            _ => c,
        })
        .collect()
}

/// The command as a row shows it: the script inside a shell wrapper, control characters visible.
pub(crate) fn command_display_text(command: &str) -> String {
    with_visible_control_characters(&without_shell_wrapper(command))
}

fn windows_shell_script_index(shell: &str, tokens: &[String]) -> Option<usize> {
    let mut index = 1;
    while index < tokens.len() {
        let option = tokens[index].to_lowercase();
        if shell == "cmd" {
            if option == "/c" {
                return Some(index + 1);
            }
            if !option.starts_with('/') {
                return None;
            }
            index += 1;
            continue;
        }
        let parameter = power_shell_parameter(&option);
        if parameter == Some("command") {
            return (tokens.get(index + 1).map(String::as_str) != Some("-")).then_some(index + 1);
        }
        if is_pwsh_version(shell, parameter) {
            return None;
        }
        if parameter.is_some_and(|p| POWERSHELL_OPTIONS_WITH_VALUE.contains(&p)) {
            index += 2;
            continue;
        }
        if !parameter.is_some_and(|p| POWERSHELL_FLAGS.contains(&p)) {
            return None;
        }
        index += 1;
    }
    None
}

/// A wrapper whose quoting does not balance is kept: the script's end cannot be known, which
/// happens when Codex's secret redaction removes the backslash of an escaped quote inside `-lc "..."`.
fn without_shell_wrapper(command: &str) -> String {
    let trimmed = trim_js(command);
    let split = split_first_shell_command(trimmed);
    if split.remaining_command.is_some() || split.separator.is_some() {
        return trimmed.to_owned();
    }
    let joined = if trimmed.contains("\\\n") {
        without_shell_line_continuations(trimmed, false)
    } else {
        trimmed.to_owned()
    };
    let Some(mut tokens) = tokenize_shell_command(&joined, None) else {
        return trimmed.to_owned();
    };
    let Some(first) = tokens.first() else {
        return trimmed.to_owned();
    };
    let executable = basename(first).to_lowercase();
    let program = executable
        .strip_suffix(".exe")
        .unwrap_or(&executable)
        .to_owned();
    if executable.is_empty() || program.is_empty() {
        return trimmed.to_owned();
    }
    if joined != trimmed && WINDOWS_SHELL_PROGRAMS.contains(&executable.as_str()) {
        match tokenize_shell_command(trimmed, None) {
            Some(t)
                if t.first()
                    .is_some_and(|f| basename(f).to_lowercase() == executable) =>
            {
                tokens = t;
            }
            _ => return trimmed.to_owned(),
        }
    }
    if program == "cmd" {
        let found = tokens.iter().enumerate().position(|(i, token)| {
            i > 0 && (!token.starts_with('/') || is_match(re!(r"(?i)^/c"), token))
        });
        if let Some(i) = found
            && is_match(re!(r"(?is)^/c."), &tokens[i])
        {
            let rest: String = tokens[i].chars().skip(2).collect();
            let mut next: Vec<String> = tokens[..i].to_vec();
            next.push("/c".to_owned());
            next.push(rest);
            next.extend(tokens[i + 1..].iter().cloned());
            tokens = next;
        }
    }
    let argument = if SHELL_PROGRAMS.contains(&program.as_str()) {
        shell_invocation(&program, &tokens, 1)
    } else if WINDOWS_SHELL_PROGRAMS.contains(&executable.as_str()) {
        windows_shell_script_index(&program, &tokens).map(|i| (i, 0))
    } else {
        None
    };
    // Positional arguments can affect the script; keep those invocations intact.
    if let Some(argument) = argument
        && argument.0 + 1 == tokens.len()
        && let Some(script) = script_at(&tokens, argument)
    {
        let script = trim_js(&script);
        if !script.is_empty() {
            return script.to_owned();
        }
    }
    trimmed.to_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum HighlightLanguage {
    PowerShell,
    ShellScript,
}

const POWERSHELL_VERBS: &[&str] = &[
    "Add",
    "Approve",
    "Assert",
    "Backup",
    "Block",
    "Build",
    "Checkpoint",
    "Clear",
    "Close",
    "Compare",
    "Complete",
    "Compress",
    "Confirm",
    "Connect",
    "Convert",
    "ConvertFrom",
    "ConvertTo",
    "Copy",
    "Debug",
    "Deny",
    "Deploy",
    "Disable",
    "Disconnect",
    "Dismount",
    "Edit",
    "Enable",
    "Enter",
    "Exit",
    "Expand",
    "Export",
    "Find",
    "ForEach",
    "Format",
    "Get",
    "Grant",
    "Group",
    "Hide",
    "Import",
    "Initialize",
    "Install",
    "Invoke",
    "Join",
    "Limit",
    "Lock",
    "Measure",
    "Merge",
    "Mount",
    "Move",
    "New",
    "Open",
    "Optimize",
    "Out",
    "Ping",
    "Pop",
    "Protect",
    "Publish",
    "Push",
    "Read",
    "Receive",
    "Redo",
    "Register",
    "Remove",
    "Rename",
    "Repair",
    "Request",
    "Reset",
    "Resize",
    "Resolve",
    "Restart",
    "Restore",
    "Resume",
    "Revoke",
    "Save",
    "Search",
    "Select",
    "Send",
    "Set",
    "Show",
    "Skip",
    "Sort",
    "Split",
    "Start",
    "Step",
    "Stop",
    "Submit",
    "Suspend",
    "Switch",
    "Sync",
    "Tee",
    "Test",
    "Trace",
    "Unblock",
    "Undo",
    "Uninstall",
    "Unlock",
    "Unprotect",
    "Unpublish",
    "Unregister",
    "Update",
    "Use",
    "Wait",
    "Watch",
    "Where",
    "Write",
];

fn is_power_shell_cmdlet(word: &str) -> bool {
    captures(re!(r"^([A-Z][a-z]+(?:[A-Z][a-z]+)?)-[A-Z][A-Za-z]*$"), word)
        .is_some_and(|c| POWERSHELL_VERBS.contains(&&c[1]))
}

/// Which highlighter reads a command: PowerShell for its launchers, call operator, `$env:` and
/// assignment statements and cmdlets; the shell's own otherwise.
#[allow(dead_code)] // the expanded command is not syntax highlighted yet
pub(crate) fn command_highlight_language(command: &str) -> HighlightLanguage {
    let trimmed = trim_js(command);
    let program = captures(re!(r#"^(?:&\s*)?(?:"([^"]*)"|'([^']*)'|(\S+))"#), trimmed);
    let name = program
        .as_ref()
        .and_then(|c| c.get(1).or_else(|| c.get(2)).or_else(|| c.get(3)))
        .map_or("", |m| m.as_str());
    let name = basename(name).to_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    if name == "powershell" || name == "pwsh" || is_power_shell_script(command) {
        HighlightLanguage::PowerShell
    } else {
        HighlightLanguage::ShellScript
    }
}

fn is_power_shell_script(command: &str) -> bool {
    let call_operator = re!(r"^&(?!>)\s*\S");
    let mut rest = Some(trim_js(command).to_owned());
    if is_match(call_operator, rest.as_deref().unwrap_or("")) {
        return true;
    }
    let mut segment = 0;
    while let Some(current) = rest.as_deref().filter(|r| !r.is_empty()) {
        if segment >= MAX_COMMAND_SEGMENTS {
            break;
        }
        segment += 1;
        let split = split_first_shell_command(current);
        let statement = trim_js(&split.first_command);
        let first_word = statement.split(js_space).next().unwrap_or("");
        if is_match(re!(r"(?i)^\$(?:env|global|local|script):"), statement)
            || is_match(re!(r"^\$[A-Za-z_][A-Za-z0-9_]*\s*="), statement)
            || is_power_shell_cmdlet(first_word)
        {
            return true;
        }
        if let Some(remaining) = &split.remaining_command
            && is_match(call_operator, remaining)
                // Bash case fallthrough `;&` / `;;&` leaves `&` directly after `;`.
                && !current.ends_with(&format!(";{remaining}"))
        {
            return true;
        }
        rest = split.remaining_command;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(command: &str) -> Option<String> {
        command_program_name(command, false)
    }

    fn assert_programs(cases: &[(&str, Option<&str>)]) {
        for (command, expected) in cases {
            assert_eq!(program(command).as_deref(), *expected, "{command}");
        }
    }

    #[test]
    fn unwraps_shell_scripts_without_executing_them() {
        assert_programs(&[
            (r#"bash -euo pipefail -c "ls -la""#, Some("ls")),
            (
                "zsh -lc 'CI=1 env -u DEBUG sudo -u root vp test run'",
                Some("vp"),
            ),
            (
                "/bin/zsh -lc 'git status\nsed -n '\"'1,20p' apps/web/src/components/DiffPanel.tsx\"",
                Some("git"),
            ),
            (
                r#"powershell -NoP -exec bypass -c "git status""#,
                Some("git"),
            ),
            (
                r#"powershell -Command ".venv\Scripts\python.exe -m pytest""#,
                Some("python.exe"),
            ),
            (r#"cmd /c "node_modules\.bin\vitest run""#, Some("vitest")),
            (
                r"cmd /c node_modules\.bin\vitest.cmd run",
                Some("vitest.cmd"),
            ),
            (
                r#"cmd /s /c ""C:\Program Files\Git\cmd\git.exe" status""#,
                Some("git.exe"),
            ),
            (
                r#"cmd /c "C:\Python312\python scripts\build.bat""#,
                Some("python"),
            ),
            (r#"cmd /c"npm test""#, Some("npm")),
            ("cmd.exe /s /Kgit status", Some("git")),
            (r"bash -c 'my\tool --version'", Some("mytool")),
            ("fish -C 'set -x CI 1' -c 'git status'", Some("git")),
            ("fish -dcomplete -lc 'git status'", Some("git")),
            ("fish --debug-output fish.log -c 'git status'", Some("git")),
            ("bash -O extglob -c 'git status'", Some("git")),
            ("zsh -O -c 'git status'", Some("git")),
            ("zsh --emulate sh -c 'git status'", Some("git")),
        ]);
    }

    #[test]
    fn preserves_ordinary_programs_and_actual_shell_launches() {
        assert_programs(&[
            ("sudo -u root pnpm test", Some("pnpm")),
            ("zsh script.sh -c 'git status'", Some("zsh")),
            (r"my\tool --version", Some("mytool")),
            (r"a\b\c --version", Some("abc")),
            (
                r#"&"C:\Program Files\Git\cmd\git.exe" status"#,
                Some("git.exe"),
            ),
            (r"&'C:\tools\run.exe' -Release", Some("run.exe")),
            (r"&'C:\tools\my`tool.exe' -Release", Some("my`tool.exe")),
        ]);
    }

    #[test]
    fn reads_bare_backslash_paths_as_windows_paths_on_a_windows_host() {
        for (command, expected) in [
            (r".venv\Scripts\python.exe -m pytest", "python.exe"),
            (r"node_modules\.bin\vitest run", "vitest"),
            (r"bash -c 'my\tool --version'", "mytool"),
        ] {
            assert_eq!(
                command_program_name(command, true).as_deref(),
                Some(expected)
            );
        }
    }

    #[test]
    fn does_not_take_a_power_shell_stdin_marker_for_a_program() {
        for command in [
            "pwsh -NoProfile -Command -",
            "powershell -c -",
            "powershell.exe -File -",
        ] {
            assert_eq!(program(command), None, "{command}");
        }
    }

    #[test]
    fn skips_shell_setup_unless_an_assignment_runs_a_command() {
        assert_programs(&[
            ("vp test && git status", Some("vp")),
            ("cd packages/client-runtime && vp test run", Some("vp")),
            (
                "# first comment\n  # second comment\ngit status",
                Some("git"),
            ),
            ("source ~/.nvm/nvm.sh && nvm use", Some("nvm")),
            (
                r#"DIR="$(python3 -c "import sys; print(sys.version)")" && pnpm test"#,
                None,
            ),
        ]);
    }

    #[test]
    fn unwraps_process_launch_wrappers() {
        assert_programs(&[
            ("timeout 10s python3 script.py", Some("python3")),
            (
                r#"script -qec "cd /app && pytest -q" /dev/null"#,
                Some("pytest"),
            ),
            ("script -q -a /dev/null git status", Some("git")),
            (
                r#"script --quiet --return -c "git status" /dev/null"#,
                Some("git"),
            ),
            (r#"script -qc"npm test" /dev/null"#, Some("npm")),
            ("nice make -j8", Some("make")),
            (r#"nice -n -5 python3 -c "print(1)""#, Some("python3")),
            ("nice --adjustment=10 cargo test", Some("cargo")),
            ("nice -10 cargo test", Some("cargo")),
            ("nice -n 10 -- git status", Some("git")),
            ("time -p -- git status", Some("git")),
        ]);
    }

    #[test]
    fn names_the_program_behind_time_perl_arch_and_path_wrappers() {
        assert_programs(&[
            ("/usr/bin/time 2>time.txt -l cargo test", Some("cargo")),
            (
                r#"/usr/bin/time -f "%M KB" -o time.txt cargo test"#,
                Some("cargo"),
            ),
            ("/usr/bin/timeout 5 git status", Some("git")),
            (
                "perl -e 'alarm shift; exec @ARGV' 30 cargo build",
                Some("cargo"),
            ),
            ("perl -e 'alarm(30); exec @ARGV' cargo build", Some("cargo")),
            ("perl -e 'print 1'", Some("perl")),
            ("arch -x86_64 -e A=1 make", Some("make")),
            ("env -S 'A=1' git status", Some("git")),
            ("env --split-string='git status'", Some("git")),
            (
                "sudo --preserve-env=PATH -nu root cargo test",
                Some("cargo"),
            ),
        ]);
    }

    #[test]
    fn a_small_first_step_gives_way_to_the_next_command() {
        assert_programs(&[
            ("echo start && cargo test", Some("cargo")),
            ("date; git status", Some("git")),
            ("mkdir -p out > log && vp build", Some("vp")),
            ("echo x > file && cargo test", Some("echo")),
            ("echo a | grep a", Some("echo")),
            ("echo a && echo b", Some("echo")),
        ]);
    }

    #[test]
    fn keeps_nice_as_the_program_without_a_valid_wrapped_command() {
        assert_programs(&[
            ("nice -n 10", Some("nice")),
            ("nice -n invalid cargo", Some("nice")),
        ]);
    }

    #[test]
    fn labels_a_negated_pipeline_by_its_own_program() {
        assert_programs(&[
            ("! git diff --quiet", Some("git")),
            ("bash -c '! grep -q x f && npm test'", Some("grep")),
            ("! true || npm test", None),
        ]);
    }

    #[test]
    fn does_not_treat_shell_syntax_and_lookups_as_executions() {
        for command in [
            "command -v git",
            "command -v rg || exit 1",
            "if test -f package.json; then vp test; fi",
        ] {
            assert_eq!(program(command), None, "{command}");
        }
    }

    #[test]
    fn skips_redirections_including_empty_quoted_targets() {
        assert_programs(&[
            (r#">"" git status"#, Some("git")),
            ("2>'' git status", Some("git")),
            (r#"nohup >"" git status"#, Some("git")),
            (r#"command sudo >"" git status"#, Some("git")),
            ("command nohup 2>err git status", Some("git")),
            ("command nohup > out git status", Some("git")),
            (r#"command <<<"" -p git status"#, Some("git")),
            (r#"builtin <<<"" -- echo hi"#, Some("echo")),
        ]);
    }

    #[test]
    fn labels_the_command_after_a_lookup_guard() {
        assert_programs(&[
            ("command -v pnpm >/dev/null && pnpm install", Some("pnpm")),
            ("command -pv node && node build.js", Some("node")),
            (
                "command -V rg >/dev/null 2>&1 || exit 1; rg TODO",
                Some("rg"),
            ),
        ]);
    }

    #[test]
    fn labels_the_command_after_a_heredoc() {
        assert_programs(&[
            ("cd repo <<$'E\\x4fF'\nbody\nEOF\ngit status", Some("git")),
            ("cd repo <<$$'x'\nbody\n$$x\ngit status", Some("git")),
        ]);
    }

    #[test]
    fn display_text_with_shell_option_terminators() {
        for (input, expected) in [
            (r#"bash -eo pipefail -c "printf ok""#, "printf ok"),
            ("zsh --emulate sh -c 'printf ok'", "printf ok"),
        ] {
            assert_eq!(command_display_text(input), expected, "{input}");
        }
    }

    #[test]
    fn decodes_ansi_c_byte_escapes_as_utf8() {
        for (input, name, display) in [
            (
                "bash -c $'caf\\xc3\\xa9 --version'",
                "café",
                "café --version",
            ),
            (
                "bash -c $'caf\\303\\251 --version'",
                "café",
                "café --version",
            ),
            (
                "bash -c $'echo \\xef\\xbb\\xbfhi'",
                "echo",
                "echo \u{feff}hi",
            ),
        ] {
            assert_eq!(program(input).as_deref(), Some(name), "{input}");
            assert_eq!(command_display_text(input), display, "{input}");
        }
    }

    #[test]
    fn fish_command_payloads() {
        for (input, name, display) in [
            ("fish -c'git status'", Some("git"), "git status"),
            ("fish -lc'git status'", Some("git"), "git status"),
            ("fish --command='git status'", Some("git"), "git status"),
            (
                "fish -c\"echo a\ngit status\"",
                Some("git"),
                "echo a\ngit status",
            ),
            ("fish -dcomplete -c'git status'", Some("git"), "git status"),
            (
                "fish -c'git status' extra",
                Some("git"),
                "fish -c'git status' extra",
            ),
            (
                "fish -c'echo a' -c'echo b'",
                Some("echo"),
                "fish -c'echo a' -c'echo b'",
            ),
            ("fish --command=", None, "fish --command="),
        ] {
            assert_eq!(program(input).as_deref(), name, "{input}");
            assert_eq!(command_display_text(input), display, "{input}");
        }
    }

    #[test]
    fn display_text_unwraps_a_redacted_command_whose_quoting_is_intact() {
        assert_eq!(
            command_display_text(
                r#"/bin/zsh -lc 'curl -H "Authorization: Bearer [REDACTED_SECRET]" https://example.com'"#
            ),
            r#"curl -H "Authorization: Bearer [REDACTED_SECRET]" https://example.com"#
        );
    }

    #[test]
    fn display_text_with_windows_shell_wrappers() {
        for (input, expected) in [
            (
                r#""C:\Program Files\PowerShell\7\pwsh.exe" -Command "Get-Date -Format 'yyyy-MM-dd HH:mm:ss'""#,
                "Get-Date -Format 'yyyy-MM-dd HH:mm:ss'",
            ),
            (r#"cmd.exe /c "npm test""#, "npm test"),
            (r#"cmd.exe /c"npm test""#, "npm test"),
            ("pwsh -NoProfile -Command -", "pwsh -NoProfile -Command -"),
        ] {
            assert_eq!(command_display_text(input), expected, "{input}");
        }
    }

    #[test]
    fn detects_the_highlight_language() {
        use HighlightLanguage::{PowerShell, ShellScript};
        for (command, language) in [
            ("& ./build.ps1 -Release", PowerShell),
            (r"&'C:\tools\run.ps1'", PowerShell),
            ("&>/dev/null npm test", ShellScript),
            ("&>>build.log make", ShellScript),
            (r"cd C:\repo; & ./build.ps1", PowerShell),
            ("case $x in a) echo a;& b) echo b;; esac", ShellScript),
        ] {
            assert_eq!(command_highlight_language(command), language, "{command}");
        }
    }

    #[test]
    fn control_characters_show_as_pictures() {
        assert_eq!(
            with_visible_control_characters("a\u{1b}[0m\tb\r\n\u{7f}"),
            "a\u{241b}[0m\tb\r\n\u{2421}"
        );
    }

    #[test]
    fn a_plain_command_names_its_first_word() {
        assert_programs(&[
            ("git status", Some("git")),
            ("", None),
            ("   ", None),
            ("cat <<EOF\nhi\nEOF", Some("cat")),
        ]);
    }
}
