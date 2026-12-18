//! The ICU message subset T3's catalogs use: `{name}`, `plural`, `selectordinal` and `select`,
//! with `=N` selectors, `#`, and the apostrophe quoting of `@generaltranslation/icu` (`''` is an
//! apostrophe; an apostrophe before `{`, `}`, `<`, `>` or, in a plural, `#` quotes up to the
//! next single apostrophe). Tags are not used in `gt()` text and stay literal.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::str::FromStr;

use fixed_decimal::UnsignedDecimal;
use icu_locale_core::Locale;
use icu_plurals::{
    PluralCategory, PluralOperands, PluralRuleType, PluralRules, PluralRulesOptions,
};

/// A value passed to a message.
#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    Text(String),
    Num(f64),
}

impl Arg {
    fn number(&self) -> Option<f64> {
        match self {
            Arg::Num(n) => Some(*n),
            Arg::Text(text) => text.trim().parse().ok(),
        }
    }

    fn text(&self) -> String {
        match self {
            Arg::Text(text) => text.clone(),
            Arg::Num(n) => number_text(*n),
        }
    }
}

impl From<&str> for Arg {
    fn from(value: &str) -> Self {
        Arg::Text(value.to_owned())
    }
}

impl From<String> for Arg {
    fn from(value: String) -> Self {
        Arg::Text(value)
    }
}

impl From<&String> for Arg {
    fn from(value: &String) -> Self {
        Arg::Text(value.clone())
    }
}

impl From<&&str> for Arg {
    fn from(value: &&str) -> Self {
        Arg::Text((*value).to_owned())
    }
}

impl From<std::borrow::Cow<'_, str>> for Arg {
    fn from(value: std::borrow::Cow<'_, str>) -> Self {
        Arg::Text(value.into_owned())
    }
}

macro_rules! arg_from_number {
    ($($ty:ty),*) => {$(
        impl From<$ty> for Arg {
            fn from(value: $ty) -> Self {
                Arg::Num(value as f64)
            }
        }
    )*};
}

arg_from_number!(i8, i16, i32, i64, isize, u8, u16, u32, u64, usize, f32, f64);

/// A value a message argument can borrow from: `t!` takes its arguments by reference, so a
/// `String` passed to it is still there afterwards.
pub trait ToArg {
    fn to_arg(&self) -> Arg;
}

impl ToArg for str {
    fn to_arg(&self) -> Arg {
        Arg::Text(self.to_owned())
    }
}

impl ToArg for String {
    fn to_arg(&self) -> Arg {
        Arg::Text(self.clone())
    }
}

impl ToArg for std::borrow::Cow<'_, str> {
    fn to_arg(&self) -> Arg {
        Arg::Text(self.to_string())
    }
}

impl ToArg for std::path::Display<'_> {
    fn to_arg(&self) -> Arg {
        Arg::Text(self.to_string())
    }
}

impl ToArg for std::io::Error {
    fn to_arg(&self) -> Arg {
        Arg::Text(self.to_string())
    }
}

impl<T: ToArg + ?Sized> ToArg for &T {
    fn to_arg(&self) -> Arg {
        (**self).to_arg()
    }
}

macro_rules! to_arg_number {
    ($($ty:ty),*) => {$(
        impl ToArg for $ty {
            fn to_arg(&self) -> Arg {
                Arg::Num(*self as f64)
            }
        }
    )*};
}

to_arg_number!(i8, i16, i32, i64, isize, u8, u16, u32, u64, usize, f32, f64);

/// The argument for a message variable.
pub fn arg<T: ToArg + ?Sized>(value: &T) -> Arg {
    value.to_arg()
}

/// A number as `String(n)` prints it in JavaScript for the values we pass.
fn number_text(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

#[derive(Debug)]
pub(crate) enum Selector {
    Exact(f64),
    Category(String),
}

#[derive(Debug)]
pub(crate) enum Node {
    Literal(String),
    Arg(String),
    Pound,
    Plural {
        name: String,
        ordinal: bool,
        offset: f64,
        branches: Vec<(Selector, Vec<Node>)>,
    },
    Select {
        name: String,
        branches: Vec<(String, Vec<Node>)>,
    },
}

struct Parser {
    chars: Vec<char>,
    index: usize,
}

type Parsed<T> = Result<T, &'static str>;
type RuleSlot = Option<Rc<PluralRules>>;
type Branches = Vec<(Selector, Vec<Node>)>;

impl Parser {
    fn new(message: &str) -> Self {
        Self {
            chars: message.chars().collect(),
            index: 0,
        }
    }

    fn current(&self) -> Option<char> {
        self.chars.get(self.index).copied()
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.index + 1).copied()
    }

    fn skip_space(&mut self) {
        while self.current().is_some_and(char::is_whitespace) {
            self.index += 1;
        }
    }

    fn expect(&mut self, wanted: char) -> Parsed<()> {
        if self.current() == Some(wanted) {
            self.index += 1;
            Ok(())
        } else {
            Err("unexpected character")
        }
    }

    fn message(&mut self, nested: bool, in_plural: bool) -> Parsed<Vec<Node>> {
        let mut nodes = Vec::new();
        loop {
            match self.current() {
                None if nested => return Err("unclosed argument"),
                None => break,
                Some('}') if nested => break,
                Some('{') => nodes.push(self.argument(in_plural)?),
                Some('#') if in_plural => {
                    self.index += 1;
                    nodes.push(Node::Pound);
                }
                Some(_) => nodes.push(Node::Literal(self.literal(nested, in_plural))),
            }
        }
        Ok(nodes)
    }

    fn literal(&mut self, nested: bool, in_plural: bool) -> String {
        let mut value = String::new();
        while let Some(character) = self.current() {
            if let Some(quoted) = self.quote(in_plural) {
                value.push_str(&quoted);
                continue;
            }
            if character == '{' || (character == '}' && nested) || (character == '#' && in_plural) {
                break;
            }
            value.push(character);
            self.index += 1;
        }
        value
    }

    fn quote(&mut self, in_plural: bool) -> Option<String> {
        if self.current() != Some('\'') {
            return None;
        }
        let next = self.peek();
        if next == Some('\'') {
            self.index += 2;
            return Some("'".to_owned());
        }
        let starts = match next {
            Some('{' | '}' | '<' | '>') => true,
            Some('#') => in_plural,
            _ => false,
        };
        if !starts {
            return None;
        }
        self.index += 1;
        let mut value = String::new();
        while let Some(character) = self.current() {
            if character == '\'' {
                if self.peek() == Some('\'') {
                    value.push('\'');
                    self.index += 2;
                    continue;
                }
                self.index += 1;
                break;
            }
            value.push(character);
            self.index += 1;
        }
        Some(value)
    }

    fn word(&mut self) -> String {
        let start = self.index;
        while self
            .current()
            .is_some_and(|c| !c.is_whitespace() && !matches!(c, ',' | '{' | '}'))
        {
            self.index += 1;
        }
        self.chars[start..self.index].iter().collect()
    }

    fn argument(&mut self, in_plural: bool) -> Parsed<Node> {
        self.expect('{')?;
        self.skip_space();
        let name = self.word();
        if name.is_empty() {
            return Err("missing argument name");
        }
        self.skip_space();
        if self.current() == Some('}') {
            self.index += 1;
            return Ok(Node::Arg(name));
        }
        self.expect(',')?;
        self.skip_space();
        let kind = self.word();
        self.skip_space();
        if self.current() == Some('}') {
            self.index += 1;
            return Ok(Node::Arg(name));
        }
        self.expect(',')?;
        match kind.as_str() {
            "plural" | "selectordinal" => {
                let (offset, branches) = self.plural_branches()?;
                Ok(Node::Plural {
                    name,
                    ordinal: kind == "selectordinal",
                    offset,
                    branches,
                })
            }
            "select" => {
                let mut branches = Vec::new();
                loop {
                    self.skip_space();
                    if self.current() == Some('}') {
                        self.index += 1;
                        break;
                    }
                    let selector = self.word();
                    if selector.is_empty() {
                        return Err("missing selector");
                    }
                    branches.push((selector, self.branch_body(in_plural)?));
                }
                Ok(Node::Select { name, branches })
            }
            // `number`, `date` and `time` styles are not used; the value prints as it is.
            _ => {
                let mut depth = 1;
                while let Some(character) = self.current() {
                    self.index += 1;
                    match character {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                return Ok(Node::Arg(name));
                            }
                        }
                        _ => {}
                    }
                }
                Err("unclosed argument")
            }
        }
    }

    fn branch_body(&mut self, in_plural: bool) -> Parsed<Vec<Node>> {
        self.skip_space();
        self.expect('{')?;
        let body = self.message(true, in_plural)?;
        self.expect('}')?;
        Ok(body)
    }

    fn plural_branches(&mut self) -> Parsed<(f64, Branches)> {
        let mut offset = 0.0;
        let mut branches = Vec::new();
        loop {
            self.skip_space();
            if self.current() == Some('}') {
                self.index += 1;
                break;
            }
            let selector = self.word();
            if selector.is_empty() {
                return Err("missing selector");
            }
            if let Some(value) = selector.strip_prefix("offset:") {
                offset = value.parse().map_err(|_| "bad offset")?;
                continue;
            }
            let selector = match selector.strip_prefix('=') {
                Some(value) => Selector::Exact(value.parse().map_err(|_| "bad selector")?),
                None => Selector::Category(selector),
            };
            branches.push((selector, self.branch_body(true)?));
        }
        Ok((offset, branches))
    }
}

thread_local! {
    static PARSED: RefCell<HashMap<String, Option<Rc<Vec<Node>>>>> = RefCell::new(HashMap::new());
    static RULES: RefCell<HashMap<(String, bool), RuleSlot>> =
        RefCell::new(HashMap::new());
}

/// The nodes of `message`, or `None` when it does not parse.
pub(crate) fn parse(message: &str) -> Option<Vec<Node>> {
    Parser::new(message).message(false, false).ok()
}

fn parsed(message: &str) -> Option<Rc<Vec<Node>>> {
    PARSED.with(|cache| {
        if let Some(found) = cache.borrow().get(message) {
            return found.clone();
        }
        let nodes = Parser::new(message).message(false, false).ok().map(Rc::new);
        cache.borrow_mut().insert(message.to_owned(), nodes.clone());
        nodes
    })
}

fn rules(locale: &str, ordinal: bool) -> Option<Rc<PluralRules>> {
    RULES.with(|cache| {
        let key = (locale.to_owned(), ordinal);
        if let Some(found) = cache.borrow().get(&key) {
            return found.clone();
        }
        let built = Locale::from_str(locale).ok().and_then(|parsed| {
            let kind = if ordinal {
                PluralRuleType::Ordinal
            } else {
                PluralRuleType::Cardinal
            };
            PluralRules::try_new(
                (&parsed).into(),
                PluralRulesOptions::default().with_type(kind),
            )
            .ok()
            .map(Rc::new)
        });
        cache.borrow_mut().insert(key, built.clone());
        built
    })
}

/// The CLDR plural category of `n` in `locale`.
pub fn plural_category(locale: &str, ordinal: bool, n: f64) -> &'static str {
    let operands =
        UnsignedDecimal::from_str(&number_text(n.abs())).map(|d| PluralOperands::from(&d));
    match (rules(locale, ordinal), operands) {
        (Some(rules), Ok(operands)) => match rules.category_for(operands) {
            PluralCategory::Zero => "zero",
            PluralCategory::One => "one",
            PluralCategory::Two => "two",
            PluralCategory::Few => "few",
            PluralCategory::Many => "many",
            PluralCategory::Other => "other",
        },
        _ if !ordinal && n.abs() == 1.0 => "one",
        _ => "other",
    }
}

fn render(
    nodes: &[Node],
    locale: &str,
    args: &[(&str, Arg)],
    pound: Option<f64>,
    out: &mut String,
) {
    let lookup = |name: &str| args.iter().find(|(key, _)| *key == name).map(|(_, v)| v);
    for node in nodes {
        match node {
            Node::Literal(text) => out.push_str(text),
            Node::Arg(name) => match lookup(name) {
                Some(value) => out.push_str(&value.text()),
                None => {
                    out.push('{');
                    out.push_str(name);
                    out.push('}');
                }
            },
            Node::Pound => match pound {
                Some(n) => out.push_str(&number_text(n)),
                None => out.push('#'),
            },
            Node::Plural {
                name,
                ordinal,
                offset,
                branches,
            } => {
                let Some(n) = lookup(name).and_then(Arg::number) else {
                    out.push('{');
                    out.push_str(name);
                    out.push('}');
                    continue;
                };
                let shifted = n - offset;
                let exact = branches
                    .iter()
                    .find(|(selector, _)| matches!(selector, Selector::Exact(v) if *v == n));
                let chosen = exact.or_else(|| {
                    let category = plural_category(locale, *ordinal, shifted);
                    let named = |wanted: &str| {
                        branches.iter().find(|(selector, _)| {
                            matches!(selector, Selector::Category(c) if c == wanted)
                        })
                    };
                    named(category).or_else(|| named("other"))
                });
                if let Some((_, body)) = chosen {
                    render(body, locale, args, Some(shifted), out);
                }
            }
            Node::Select { name, branches } => {
                let value = lookup(name).map(Arg::text).unwrap_or_default();
                let chosen = branches
                    .iter()
                    .find(|(selector, _)| *selector == value)
                    .or_else(|| branches.iter().find(|(selector, _)| selector == "other"));
                if let Some((_, body)) = chosen {
                    render(body, locale, args, pound, out);
                }
            }
        }
    }
}

/// Formats an ICU `message` with `locale`'s plural rules. `None` when the message does not
/// parse; callers then fall back to the English source.
pub fn format(message: &str, locale: &str, args: &[(&str, Arg)]) -> Option<String> {
    if !message.contains(['{', '\'']) {
        return Some(message.to_owned());
    }
    let nodes = parsed(message)?;
    let mut out = String::with_capacity(message.len());
    render(&nodes, locale, args, None, &mut out);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const THREADS: &str = "{count, plural, one {{count} thread} other {{count} threads}}";

    fn threads(locale: &str, message: &str, n: u32) -> String {
        format(message, locale, &[("count", n.into())]).unwrap_or_default()
    }

    #[test]
    fn substitutes_variables() {
        let out = format("Thread on {machine}", "en", &[("machine", "box".into())]);
        assert_eq!(out.as_deref(), Some("Thread on box"));
        assert_eq!(
            format("{shortcut} to undo", "en", &[]).as_deref(),
            Some("{shortcut} to undo")
        );
    }

    #[test]
    fn english_plurals() {
        assert_eq!(threads("en", THREADS, 1), "1 thread");
        assert_eq!(threads("en", THREADS, 0), "0 threads");
        assert_eq!(threads("en", THREADS, 2), "2 threads");
    }

    #[test]
    fn exact_branches_win_over_categories() {
        let message = "{count, plural, =0 {none} =1 {View browser} other {{count} browsers}}";
        assert_eq!(threads("en", message, 0), "none");
        assert_eq!(threads("en", message, 1), "View browser");
        assert_eq!(threads("en", message, 5), "5 browsers");
    }

    #[test]
    fn russian_and_polish_plurals_use_their_categories() {
        let ru = "{count, plural, one {{count} поток} few {{count} потока} many {{count} потоков} other {{count} потока}}";
        for (n, expected) in [
            (1, "1 поток"),
            (2, "2 потока"),
            (5, "5 потоков"),
            (11, "11 потоков"),
            (21, "21 поток"),
            (22, "22 потока"),
            (25, "25 потоков"),
        ] {
            assert_eq!(threads("ru", ru, n), expected);
        }
        let pl = "{count, plural, one {{count} wątek} few {{count} wątki} many {{count} wątków} other {{count} wątku}}";
        for (n, expected) in [
            (1, "1 wątek"),
            (2, "2 wątki"),
            (5, "5 wątków"),
            (12, "12 wątków"),
            (22, "22 wątki"),
        ] {
            assert_eq!(threads("pl", pl, n), expected);
        }
    }

    #[test]
    fn other_locales_follow_cldr() {
        // Japanese and Chinese only have `other`; French treats 0 as singular.
        let ja = "{count, plural, other {{count} 件のスレッド}}";
        assert_eq!(threads("ja", ja, 1), "1 件のスレッド");
        assert_eq!(plural_category("zh", false, 1.0), "other");
        assert_eq!(plural_category("fr", false, 0.0), "one");
        assert_eq!(plural_category("fr", false, 1_000_000.0), "many");
        assert_eq!(plural_category("pt-BR", false, 0.0), "one");
        assert_eq!(plural_category("de", false, 2.0), "other");
        assert_eq!(plural_category("es", false, 1.0), "one");
        assert_eq!(plural_category("sv", false, 1.0), "one");
        assert_eq!(plural_category("ko", false, 1.0), "other");
        assert_eq!(plural_category("en", true, 2.0), "two");
        assert_eq!(plural_category("en", true, 3.0), "few");
    }

    #[test]
    fn select_picks_a_branch_or_other() {
        let message = "{kind, select, pr {a PR} mr {an MR} other {{changeRequest}}}";
        let with = |kind: &str| {
            format(
                message,
                "en",
                &[("kind", kind.into()), ("changeRequest", "a change".into())],
            )
        };
        assert_eq!(with("pr").as_deref(), Some("a PR"));
        assert_eq!(with("mr").as_deref(), Some("an MR"));
        assert_eq!(with("generic").as_deref(), Some("a change"));
    }

    #[test]
    fn apostrophes_quote_only_before_braces() {
        // A lone apostrophe is text.
        assert_eq!(
            format("Don't {x}", "en", &[("x", "go".into())]).as_deref(),
            Some("Don't go")
        );
        // `''` is an apostrophe and `''{name}''` prints 'name'.
        assert_eq!(
            format("''{name}''", "en", &[("name", "a".into())]).as_deref(),
            Some("'a'")
        );
        // Quoted braces are literal.
        assert_eq!(
            format("Use '{'braces'}'", "en", &[]).as_deref(),
            Some("Use {braces}")
        );
        // `#` only quotes inside a plural, where it also prints the number.
        assert_eq!(
            format("Issue '#1' {x}", "en", &[]).as_deref(),
            Some("Issue '#1' {x}")
        );
        assert_eq!(
            format("{n, plural, other {'#' is #}}", "en", &[("n", 3.into())]).as_deref(),
            Some("# is 3")
        );
    }

    #[test]
    fn a_broken_message_does_not_format() {
        assert_eq!(format("{count, plural, one {x", "en", &[]), None);
        assert_eq!(format("{", "en", &[]), None);
    }

    #[test]
    fn numbers_print_like_javascript() {
        assert_eq!(number_text(1234.0), "1234");
        assert_eq!(number_text(1.5), "1.5");
    }
}
