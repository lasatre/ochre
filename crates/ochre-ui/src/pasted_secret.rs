//! Which pasted text is an API key, and how a message names one that was saved outside the chat
//! (T3's `secretRequest.ts`). Whole tokens of documented prefixes and lengths only: a false
//! positive interrupts an ordinary paste, so an unlisted key shape is left alone.

use std::ops::Range;
use std::sync::LazyLock;

use fancy_regex::Regex;

/// The random part's alphabet, checked so camelCase names and readable slugs don't match.
#[derive(Clone, Copy, PartialEq)]
enum Body {
    Alnum,
    Letters,
    Any,
}

struct Shape {
    name: &'static str,
    /// Group 1 is the documented prefix; group 2, if any, is the random part.
    pattern: Regex,
    body: Body,
}

static SHAPES: LazyLock<Vec<Shape>> = LazyLock::new(|| {
    use Body::*;
    [
        ("OPENROUTER_API_KEY", r"^(sk-or-v1-)[0-9a-f]{64}$", Any),
        (
            "ANTHROPIC_API_KEY",
            r"^(sk-ant-(?:api03|admin01)-)([A-Za-z0-9_-]{93})AA$",
            Alnum,
        ),
        (
            "CLAUDE_CODE_OAUTH_TOKEN",
            r"^(sk-ant-oat01-)[A-Za-z0-9_-]{80,120}$",
            Alnum,
        ),
        (
            "OPENAI_API_KEY",
            r"^(sk-(?:proj|svcacct|admin)-)(?:[A-Za-z0-9_-]{74}|[A-Za-z0-9_-]{58})T3BlbkFJ(?:[A-Za-z0-9_-]{74}|[A-Za-z0-9_-]{58})$",
            Alnum,
        ),
        (
            "OPENAI_API_KEY",
            r"^(sk-)[A-Za-z0-9]{20}T3BlbkFJ[A-Za-z0-9]{20}$",
            Alnum,
        ),
        ("GITHUB_TOKEN", r"^(gh[pousr]_)[A-Za-z0-9]{36}$", Alnum),
        (
            "GITHUB_TOKEN",
            r"^(github_pat_)[A-Za-z0-9]{22}_[A-Za-z0-9]{59}$",
            Alnum,
        ),
        ("GOOGLE_API_KEY", r"^(AIza)[0-9A-Za-z_-]{35}$", Alnum),
        ("GROQ_API_KEY", r"^(gsk_)[A-Za-z0-9]{52}$", Alnum),
        ("XAI_API_KEY", r"^(xai-)[A-Za-z0-9]{80}$", Alnum),
        ("HF_TOKEN", r"^(hf_)[A-Za-z]{34}$", Letters),
        ("PERPLEXITY_API_KEY", r"^(pplx-)[A-Za-z0-9]{48}$", Alnum),
        ("REPLICATE_API_TOKEN", r"^(r8_)[A-Za-z0-9]{37}$", Alnum),
        (
            "STRIPE_SECRET_KEY",
            r"^((?:sk|rk)_(?:live|test)_)[A-Za-z0-9]{24,247}$",
            Alnum,
        ),
        ("NPM_TOKEN", r"^(npm_)[A-Za-z0-9]{36}$", Alnum),
        ("LINEAR_API_KEY", r"^(lin_api_)[A-Za-z0-9]{40}$", Alnum),
        (
            "SENDGRID_API_KEY",
            r"^(SG\.)[A-Za-z0-9_-]{22}\.[A-Za-z0-9_-]{43}$",
            Alnum,
        ),
        (
            "SLACK_TOKEN",
            r"^(xox[bp]-)[0-9]{6,}-[0-9]{6,}(?:-[0-9]{6,})?-[A-Za-z0-9]{24,64}$",
            Any,
        ),
    ]
    .into_iter()
    .map(|(name, pattern, body)| Shape {
        name,
        pattern: Regex::new(pattern).expect("a valid pattern"),
        body,
    })
    .collect()
});

/// Build tools ship variables with these prefixes to the browser, so a `NAME=value` line with one
/// holds a value its owner already publishes.
const PUBLIC_ENV_PREFIXES: [&str; 9] = [
    "NEXT_PUBLIC_",
    "NUXT_PUBLIC_",
    "EXPO_PUBLIC_",
    "PUBLIC_",
    "VITE_",
    "REACT_APP_",
    "VUE_APP_",
    "GATSBY_",
    "STORYBOOK_",
];

static ASSIGNMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"^(?:export[ \t]+)?([A-Za-z_][A-Za-z0-9_]{0,63})[ \t]*=[ \t]*(["']?)([^\s"'#]+)\2(?:[ \t]*#.*)?$"#,
    )
    .expect("a valid pattern")
});

/// A key found in a paste. It has no `Debug`, so it cannot end up in a log line.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Secret {
    /// The key alone, without a `NAME=` the paste carried.
    pub(crate) value: String,
    /// The paste's own name, or one guessed from the key's shape.
    pub(crate) name: String,
    /// The line as it was pasted, for "Paste as is".
    pub(crate) text: String,
}

/// Random bodies have both cases with two capitals in a row somewhere (and a digit, when the
/// alphabet has digits); camelCase names and Title-Case slugs almost never do.
fn looks_random(body: &str, alphabet: Body) -> bool {
    let b = body.as_bytes();
    b.iter().any(u8::is_ascii_lowercase)
        && b.windows(2).any(|w| w.iter().all(u8::is_ascii_uppercase))
        && (alphabet == Body::Letters || b.iter().any(u8::is_ascii_digit))
}

fn key_name(value: &str) -> Option<&'static str> {
    for shape in SHAPES.iter() {
        let Ok(Some(found)) = shape.pattern.captures(value) else {
            continue;
        };
        let prefix = found.get(1).map_or(0, |m| m.end());
        let body = found.get(2).map_or(&value[prefix..], |m| m.as_str());
        return (shape.body == Body::Any || looks_random(body, shape.body)).then_some(shape.name);
    }
    None
}

/// The key when `text` is one known key, optionally as a single `NAME=value`.
pub(crate) fn detect(text: &str) -> Option<Secret> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return None;
    }
    let assignment = ASSIGNMENT.captures(trimmed).ok().flatten();
    let assigned = assignment
        .as_ref()
        .and_then(|m| m.get(1))
        .map(|m| m.as_str());
    if let Some(name) = assigned {
        let upper = name.to_ascii_uppercase();
        if PUBLIC_ENV_PREFIXES.iter().any(|p| upper.starts_with(p)) {
            return None;
        }
    }
    let value = assignment
        .as_ref()
        .and_then(|m| m.get(3))
        .map_or(trimmed, |m| m.as_str());
    let guessed = key_name(value)?;
    Some(Secret {
        value: value.to_owned(),
        name: assigned.unwrap_or(guessed).to_owned(),
        text: text.trim_end_matches(['\r', '\n']).to_owned(),
    })
}

/// The keys of a paste, one per line, and the text that stays once they come out.
pub(crate) fn detect_lines(text: &str) -> Option<(Vec<Secret>, String)> {
    let mut secrets = Vec::new();
    let mut rest = String::new();
    let mut at = 0;
    while at < text.len() {
        let end = text[at..].find(['\r', '\n']).map_or(text.len(), |i| {
            let end = at + i;
            end + if text[end..].starts_with("\r\n") {
                2
            } else {
                1
            }
        });
        match detect(&text[at..end]) {
            Some(secret) => secrets.push(secret),
            None => rest.push_str(&text[at..end]),
        }
        at = end;
    }
    if secrets.is_empty() {
        return None;
    }
    if rest.trim().is_empty() {
        rest.clear();
    }
    Some((secrets, rest))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NameProblem {
    Invalid,
    Taken,
}

/// A key name must work as an environment variable and must not itself look like a key.
pub(crate) fn name_problem<'a>(
    name: &str,
    mut taken: impl Iterator<Item = &'a str>,
) -> Option<NameProblem> {
    let mut chars = name.chars();
    let valid = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid || detect(name).is_some() {
        return Some(NameProblem::Invalid);
    }
    taken.any(|t| t == name).then_some(NameProblem::Taken)
}

/// What the message carries in place of a saved key: the path is all the agent needs.
pub(crate) fn reference(name: &str, file: &str) -> String {
    format!("{name} (saved in `{file}`; read it inside commands and never print it)")
}

const REFERENCE_END: &str = "never print it)";

static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b([A-Za-z_][A-Za-z0-9_]{0,63}) \(saved in `[^`\r\n]+[\\/]secrets[\\/]files[\\/][0-9a-f]{32}`; read it inside commands and never print it\)",
    )
    .expect("a valid pattern")
});

/// The saved keys `text` names: where each reference is, and its name.
pub(crate) fn references(text: &str) -> Vec<(Range<usize>, &str)> {
    if !text.contains(REFERENCE_END) {
        return Vec::new();
    }
    REFERENCE
        .captures_iter(text)
        .filter_map(Result::ok)
        .filter_map(|m| Some((m.get(0)?.range(), m.get(1)?.as_str())))
        .collect()
}

/// A chip that stands for a saved key.
pub(crate) fn is_reference(id: &str) -> bool {
    id.ends_with(REFERENCE_END) && id.contains(" (saved in `")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
pub(crate) mod tests {
    use super::*;

    /// `n` characters that look random: both cases, two capitals in a row and digits.
    fn random(n: usize) -> String {
        "aB3xQZ9kLmN7pRsT2vWyUc5dEfGh8jK4"
            .chars()
            .cycle()
            .take(n)
            .collect()
    }

    /// Made-up keys, one or more for every shape.
    pub(crate) fn made_up_keys() -> Vec<(String, &'static str)> {
        let r = random;
        let letters: String = "abCDefGHijKLmnOPqrSTuvWXyzABcdEFgh".into();
        vec![
            (
                format!("sk-or-v1-{}", "0a1b2c3d".repeat(8)),
                "OPENROUTER_API_KEY",
            ),
            (format!("sk-ant-api03-{}AA", r(93)), "ANTHROPIC_API_KEY"),
            (format!("sk-ant-admin01-{}AA", r(93)), "ANTHROPIC_API_KEY"),
            (format!("sk-ant-oat01-{}", r(95)), "CLAUDE_CODE_OAUTH_TOKEN"),
            (
                format!("sk-proj-{}T3BlbkFJ{}", r(74), r(74)),
                "OPENAI_API_KEY",
            ),
            (
                format!("sk-svcacct-{}T3BlbkFJ{}", r(58), r(58)),
                "OPENAI_API_KEY",
            ),
            (format!("sk-{}T3BlbkFJ{}", r(20), r(20)), "OPENAI_API_KEY"),
            (format!("ghp_{}", r(36)), "GITHUB_TOKEN"),
            (format!("ghs_{}", r(36)), "GITHUB_TOKEN"),
            (format!("github_pat_{}_{}", r(22), r(59)), "GITHUB_TOKEN"),
            (format!("AIza{}", r(35)), "GOOGLE_API_KEY"),
            (format!("gsk_{}", r(52)), "GROQ_API_KEY"),
            (format!("xai-{}", r(80)), "XAI_API_KEY"),
            (format!("hf_{letters}"), "HF_TOKEN"),
            (format!("pplx-{}", r(48)), "PERPLEXITY_API_KEY"),
            (format!("r8_{}", r(37)), "REPLICATE_API_TOKEN"),
            (format!("sk_live_{}", r(24)), "STRIPE_SECRET_KEY"),
            (format!("rk_test_{}", r(99)), "STRIPE_SECRET_KEY"),
            (format!("npm_{}", r(36)), "NPM_TOKEN"),
            (format!("lin_api_{}", r(40)), "LINEAR_API_KEY"),
            (format!("SG.{}.{}", r(22), r(43)), "SENDGRID_API_KEY"),
            (
                format!("xoxb-123456789012-123456789012-{}", r(24)),
                "SLACK_TOKEN",
            ),
        ]
    }

    #[test]
    fn every_documented_shape_is_found_alone_and_as_an_assignment() {
        for (key, name) in made_up_keys() {
            let found = detect(&format!("  {key}\n")).unwrap_or_else(|| panic!("{name}"));
            assert!(found.value == key && found.name == name, "{name}");
            for line in [
                format!("MY_KEY={key}"),
                format!("export MY_KEY = \"{key}\" # prod"),
                format!("MY_KEY='{key}'"),
            ] {
                let found = detect(&line).unwrap_or_else(|| panic!("{name}"));
                assert!(found.value == key && found.name == "MY_KEY", "{name}");
            }
            assert!(detect(&format!("VITE_KEY={key}")).is_none(), "{name}");
            assert!(detect(&format!("the key is {key}")).is_none(), "{name}");
            assert!(detect(&format!("{key}/x")).is_none(), "{name}");
        }
    }

    #[test]
    fn ordinary_pastes_are_not_keys() {
        for text in [
            "",
            "hello",
            "5724323f0c9d8b7a6e5f4d3c2b1a09f8e7d6c5b4",
            "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
            "0193a5f2-7c1e-7d3a-9b1e-4f5a6b7c8d9e",
            "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.dBjftJeZ4CVPmB92K27uhbUJU1p1r",
            "sk-learn-is-a-python-library-for-machine-learning",
            "sk-test",
            "npm_config_registry_mirror_location_path1",
            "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",
            "ghp_thisIsJustAnExampleIdentifier12345678",
            "https://github.com/o/r/pull/12?token=abc",
            "const key = process.env.OPENAI_API_KEY;",
            "OPENAI_API_KEY=",
            "OPENAI_API_KEY=your-key-here",
            "pub(crate) fn detect(text: &str) -> Option<Secret> {",
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl a@b",
        ] {
            assert!(detect(text).is_none(), "{text}");
        }
        let code = "fn main() {\r\n    let id = \"0193a5f2-7c1e-7d3a-9b1e-4f5a6b7c8d9e\";\r\n}\r\n";
        assert!(detect_lines(code).is_none());
    }

    #[test]
    fn keys_come_out_of_a_paste_line_by_line() {
        let keys = made_up_keys();
        let (a, b) = (&keys[0].0, &keys[7].0);
        let (found, rest) = detect_lines(&format!("use these:\r\nA={a}\r\nthen\n{b}")).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(rest, "use these:\r\nthen\n");
        assert!(found[0].text == format!("A={a}") && found[1].name == "GITHUB_TOKEN");
        let (found, rest) = detect_lines(&format!("\n{a}\n\n")).unwrap();
        assert!(found.len() == 1 && rest.is_empty());
    }

    #[test]
    fn names_work_as_variables_and_are_not_keys() {
        let taken = ["A"];
        let problem = |name: &str| name_problem(name, taken.into_iter());
        assert_eq!(problem("GITHUB_TOKEN"), None);
        assert_eq!(problem("_x1"), None);
        assert_eq!(problem("A"), Some(NameProblem::Taken));
        for bad in [
            "",
            "1A",
            "MY KEY",
            "MY-KEY",
            &"A".repeat(65),
            &made_up_keys()[7].0,
        ] {
            assert_eq!(problem(bad), Some(NameProblem::Invalid));
        }
    }

    #[test]
    fn a_reference_is_read_back() {
        let hex = "0123456789abcdef".repeat(2);
        let one = reference(
            "TOKEN",
            &format!("C:\\Users\\me\\.ochre\\secrets\\files\\{hex}"),
        );
        let two = reference("OTHER", &format!("/home/me/.ochre/secrets/files/{hex}"));
        let text = format!("use {one} and {two} now");
        let found = references(&text);
        assert_eq!(
            found.iter().map(|f| f.1).collect::<Vec<_>>(),
            ["TOKEN", "OTHER"]
        );
        assert_eq!(&text[found[0].0.clone()], one);
        assert!(is_reference(&one) && !is_reference("[a](./a)"));
        assert!(
            references("X (saved in `/tmp/x`; read it inside commands and never print it)")
                .is_empty()
        );
    }
}
