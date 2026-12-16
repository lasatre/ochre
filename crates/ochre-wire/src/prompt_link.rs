//! Prompt links (T3's `packages/shared/src/promptLinks.ts`): `ochre://new?prompt=&repo=&provider=
//! &model=&pr=` opens a prefilled draft. A link never sends anything, changes a permission mode,
//! or touches a branch; it only fills a draft for the person to read.
//!
//! T3 also accepts its hosted `https://app.t3.codes/new?...` links; Ochre takes those too, so a
//! link copied from a T3 pull request comment opens here. Its hosted landing page (T3's server)
//! and thread links (`/<environment>/<thread>`, which name T3 environments) are not ported.

use url::Url;

use ochre_core::ProjectId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    pub owner: String,
    pub name: String,
}

/// `project_repository`'s answer: the GitHub repository a project's primary remote points at.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRepository {
    pub repository: Option<Repository>,
}

/// `project_for_repository`'s answer: the project whose primary remote is the repository.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectOf {
    pub project_id: Option<ProjectId>,
}

pub const MAX_PROMPT_LENGTH: usize = 8_000;
pub const SCHEME: &str = "ochre";
const HOSTED_ORIGIN: &str = "https://app.t3.codes";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequest {
    pub repository: Repository,
    pub number: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedPrompt {
    pub text: String,
    pub hidden_characters: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewThreadLink {
    New {
        prompt: LinkedPrompt,
        repository: Option<Repository>,
        provider: Option<String>,
        model: Option<String>,
    },
    PullRequest {
        pull_request: PullRequest,
        prompt: Option<LinkedPrompt>,
    },
}

/// Hidden characters let models read instructions invisible to the person reviewing the prompt.
fn is_hidden(c: char) -> bool {
    matches!(c as u32,
        0x00..=0x08 | 0x0B | 0x0C | 0x0E..=0x1F | 0x7F..=0x9F | 0xAD | 0x34F | 0x61C | 0x115F
        | 0x1160 | 0x17B4 | 0x17B5 | 0x180B..=0x180F | 0x200B | 0x200C | 0x200E | 0x200F
        | 0x202A..=0x202E | 0x2060..=0x206F | 0x3164 | 0xFE00..=0xFE0D | 0xFEFF | 0xFFA0
        | 0xFFF0..=0xFFFB | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A | 0xE0000..=0xE0FFF)
}

fn is_emoji_part(c: Option<char>) -> bool {
    c.is_some_and(|c| {
        let n = c as u32;
        (0x1F000..=0x1FAFF).contains(&n) || (0x2190..=0x2BFF).contains(&n) || n == 0xFE0F
    })
}

/// T3's `sanitizeLinkedPrompt`: line breaks become `\n`, hidden characters (zero-width,
/// bidirectional controls, tag characters...) go, a zero-width joiner stays only inside an
/// emoji, and the text is trimmed. The count of what was removed is the warning's number.
pub fn sanitize(raw: &str) -> LinkedPrompt {
    let normalized = raw
        .replace("\r\n", "\n")
        .replace(['\r', '\u{2028}', '\u{2029}'], "\n");
    let mut hidden = 0;
    let visible: Vec<char> = normalized
        .chars()
        .filter(|c| {
            if is_hidden(*c) {
                hidden += 1;
                false
            } else {
                true
            }
        })
        .collect();
    let mut text = String::new();
    for (i, c) in visible.iter().enumerate() {
        if *c == '\u{200D}' {
            let before = i.checked_sub(1).and_then(|j| visible.get(j)).copied();
            let after = visible.get(i + 1).copied();
            if !(is_emoji_part(before) && is_emoji_part(after)) {
                hidden += 1;
                continue;
            }
        }
        text.push(*c);
    }
    LinkedPrompt {
        text: text.trim().to_owned(),
        hidden_characters: hidden,
    }
}

fn repository_of(owner: &str, name: &str) -> Option<Repository> {
    let name = name
        .strip_suffix(".git")
        .or_else(|| name.strip_suffix(".GIT"))
        .unwrap_or(name);
    let owner_ok = !owner.is_empty()
        && owner.len() <= 39
        && owner
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    let name_ok = (1..=100).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && !name.chars().all(|c| c == '.');
    (owner_ok && name_ok).then(|| Repository {
        owner: owner.to_owned(),
        name: name.to_owned(),
    })
}

fn github_parts(value: &str) -> Option<Vec<&str>> {
    let lower = value.to_ascii_lowercase();
    let rest = [
        "https://www.github.com/",
        "http://www.github.com/",
        "https://github.com/",
        "http://github.com/",
    ]
    .iter()
    .find(|p| lower.starts_with(*p))
    .map(|p| &value[p.len()..])?;
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    Some(rest.trim_end_matches('/').split('/').collect())
}

/// `owner/name` or a GitHub URL.
pub fn parse_repository(value: &str) -> Option<Repository> {
    let value = value.trim();
    if let Some(parts) = github_parts(value) {
        return match parts.as_slice() {
            [owner, name] => repository_of(owner, name),
            _ => None,
        };
    }
    let (owner, name) = value.split_once('/')?;
    if name.contains('/') || value.chars().any(char::is_whitespace) {
        return None;
    }
    repository_of(owner, name)
}

fn parse_pull_request(value: &str) -> Option<PullRequest> {
    let value = value.trim();
    let (owner, name, number) = if let Some(parts) = github_parts(value) {
        match parts.as_slice() {
            [owner, name, "pull", number, ..] => (*owner, *name, *number),
            _ => return None,
        }
    } else {
        let mut parts = value.split(['/', '#']);
        let (owner, name, number) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        (owner, name, number)
    };
    let number: u64 = number.parse().ok().filter(|n| *n > 0)?;
    Some(PullRequest {
        repository: repository_of(owner, name)?,
        number,
    })
}

pub fn pull_request_url(pr: &PullRequest) -> String {
    format!(
        "https://github.com/{}/{}/pull/{}",
        pr.repository.owner, pr.repository.name, pr.number
    )
}

/// T3's `englishPromptLinkError`, with Ochre's name.
fn error_text(error: &str) -> String {
    match error {
        "prompt-too-long" => format!(
            "This prompt is longer than {} characters, so Ochre did not open it.",
            "8,000"
        ),
        "prompt-only-hidden" => {
            "This prompt had only hidden characters, so it may be malicious. Ochre did not open it."
                .to_owned()
        }
        "unreadable-pull-request" => "This link names a pull request Ochre cannot read.".to_owned(),
        "missing-prompt" => "This link has no prompt.".to_owned(),
        _ => "This link names a repository Ochre cannot read.".to_owned(),
    }
}

fn read_prompt(params: &Url) -> Result<Option<LinkedPrompt>, String> {
    let Some((_, raw)) = params.query_pairs().find(|(k, _)| k == "prompt") else {
        return Ok(None);
    };
    if raw.chars().count() > MAX_PROMPT_LENGTH {
        return Err(error_text("prompt-too-long"));
    }
    let prompt = sanitize(&raw);
    if prompt.text.is_empty() && prompt.hidden_characters > 0 {
        return Err(error_text("prompt-only-hidden"));
    }
    Ok((!prompt.text.is_empty()).then_some(prompt))
}

fn param(url: &Url, key: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}

fn optional_param(url: &Url, key: &str) -> Option<String> {
    param(url, key)
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

/// Reads the part of an `ochre://new` (or hosted `/new`) link after the `?`. `url` carries it.
fn parse_params(url: &Url) -> Result<NewThreadLink, String> {
    let prompt = read_prompt(url)?;
    if let Some(pr) = param(url, "pr") {
        let pull_request =
            parse_pull_request(&pr).ok_or_else(|| error_text("unreadable-pull-request"))?;
        return Ok(NewThreadLink::PullRequest {
            pull_request,
            prompt,
        });
    }
    let prompt = prompt.ok_or_else(|| error_text("missing-prompt"))?;
    let repository = match param(url, "repo") {
        Some(repo) => {
            Some(parse_repository(&repo).ok_or_else(|| error_text("unreadable-repository"))?)
        }
        None => None,
    };
    Ok(NewThreadLink::New {
        prompt,
        repository,
        provider: optional_param(url, "provider").map(|p| p.to_lowercase()),
        model: optional_param(url, "model"),
    })
}

/// The model a link names, as the provider's catalog spells it (T3's `resolveSelectableModel`):
/// by slug or display name, in any case. `None` when the catalog offers no such model, and the
/// provider's default stands in; with no catalog loaded yet the name is taken as it is.
pub fn catalog_model(models: &[crate::models::ModelInfo], requested: &str) -> Option<String> {
    let requested = requested.trim();
    if models.is_empty() {
        return Some(requested.to_owned());
    }
    models
        .iter()
        .find(|m| m.slug.eq_ignore_ascii_case(requested) || m.name.eq_ignore_ascii_case(requested))
        .map(|m| m.slug.clone())
}

/// Whether `value` looks like a link meant for Ochre (what the OS hands the app): the
/// `ochre:` scheme, or a hosted `/new` link.
pub fn is_prompt_link(value: &str) -> bool {
    let value = value.trim();
    value
        .get(..6)
        .is_some_and(|s| s.eq_ignore_ascii_case("ochre:"))
        || value
            .to_ascii_lowercase()
            .starts_with(&format!("{HOSTED_ORIGIN}/new"))
}

/// Parses a prompt link as the OS or a paste delivers it. `Err` is the sentence to show.
pub fn parse_link(value: &str) -> Result<NewThreadLink, String> {
    let Ok(url) = Url::parse(value.trim()) else {
        return Err("This is not a link Ochre can open.".to_owned());
    };
    let new_path = if url.scheme() == SCHEME {
        url.host_str() == Some("new") && matches!(url.path(), "" | "/")
    } else {
        url.origin().ascii_serialization() == HOSTED_ORIGIN && url.path() == "/new"
    };
    if !new_path {
        return Err("This is not a link Ochre can open.".to_owned());
    }
    parse_params(&url)
}

/// A shareable `ochre://new` link (T3's `buildNewThreadLink`, on Ochre's scheme).
pub fn build_link(
    prompt: &str,
    repository: Option<&Repository>,
    provider: Option<&str>,
    model: Option<&str>,
) -> String {
    let mut url = Url::parse("ochre://new").expect("a constant URL");
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("prompt", prompt);
        if let Some(r) = repository {
            query.append_pair("repo", &format!("{}/{}", r.owner, r.name));
        }
        if let Some(p) = provider.filter(|p| !p.is_empty()) {
            query.append_pair("provider", p);
            if let Some(m) = model.filter(|m| !m.is_empty()) {
                query.append_pair("model", m);
            }
        }
    }
    url.to_string()
}

/// A link for the prompt, or `None` when it cannot fit in one (T3's `promptLinkFor`).
pub fn link_for(
    prompt: &str,
    context: Option<(Option<&Repository>, Option<&str>, Option<&str>)>,
) -> Option<String> {
    let trimmed = prompt.trim();
    if trimmed.chars().count() > MAX_PROMPT_LENGTH || sanitize(trimmed).text.is_empty() {
        return None;
    }
    let (repository, provider, model) = context.unwrap_or((None, None, None));
    Some(build_link(trimmed, repository, provider, model))
}

/// T3's warning for a prompt that had hidden characters: title, then the plural message.
pub const HIDDEN_TITLE: &str = "This prompt had hidden characters, it may be malicious";

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn new_link(
        link: &str,
    ) -> (
        LinkedPrompt,
        Option<Repository>,
        Option<String>,
        Option<String>,
    ) {
        match parse_link(link).unwrap() {
            NewThreadLink::New {
                prompt,
                repository,
                provider,
                model,
            } => (prompt, repository, provider, model),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_link_round_trips_its_parameters() {
        let repo = Repository {
            owner: "acme".into(),
            name: "app".into(),
        };
        let link = build_link(
            "Fix the build & more\nline",
            Some(&repo),
            Some("claude"),
            Some("sonnet"),
        );
        assert!(link.starts_with("ochre://new?prompt="));
        let (prompt, repository, provider, model) = new_link(&link);
        assert_eq!(prompt.text, "Fix the build & more\nline");
        assert_eq!(repository, Some(repo));
        assert_eq!(
            (provider.as_deref(), model.as_deref()),
            (Some("claude"), Some("sonnet"))
        );
        // A model without a provider is dropped, as T3's builder does.
        assert!(!build_link("x", None, None, Some("m")).contains("model="));
    }

    #[test]
    fn t3s_hosted_links_open_here_too() {
        let (prompt, repo, provider, _) = new_link(
            "https://app.t3.codes/new?prompt=Rate%20my%20swearing&repo=https://github.com/Acme/App.git&provider=CODEX",
        );
        assert_eq!(prompt.text, "Rate my swearing");
        assert_eq!(repo.unwrap().name, "App");
        assert_eq!(provider.as_deref(), Some("codex"));
        assert!(is_prompt_link("https://app.t3.codes/new?prompt=x"));
        assert!(is_prompt_link("OCHRE://new?prompt=x"));
        assert!(!is_prompt_link("https://example.com/new"));
        assert!(parse_link("https://example.com/new?prompt=x").is_err());
        assert!(parse_link("ochre://other?prompt=x").is_err());
    }

    #[test]
    fn a_pull_request_link_needs_no_prompt() {
        match parse_link("ochre://new?pr=acme/app/123&prompt=Fix%20the%20check").unwrap() {
            NewThreadLink::PullRequest {
                pull_request,
                prompt,
            } => {
                assert_eq!(pull_request.number, 123);
                assert_eq!(
                    pull_request_url(&pull_request),
                    "https://github.com/acme/app/pull/123"
                );
                assert_eq!(prompt.unwrap().text, "Fix the check");
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            parse_link("ochre://new?pr=https://github.com/acme/app/pull/9").unwrap(),
            NewThreadLink::PullRequest { prompt: None, .. }
        ));
        assert_eq!(
            parse_link("ochre://new?pr=nonsense").unwrap_err(),
            "This link names a pull request Ochre cannot read."
        );
    }

    #[test]
    fn bad_links_say_why() {
        assert_eq!(
            parse_link("ochre://new").unwrap_err(),
            "This link has no prompt."
        );
        assert_eq!(
            parse_link("ochre://new?prompt=x&repo=not%20a%20repo").unwrap_err(),
            "This link names a repository Ochre cannot read."
        );
        let long = "a".repeat(MAX_PROMPT_LENGTH + 1);
        assert_eq!(
            parse_link(&format!("ochre://new?prompt={long}")).unwrap_err(),
            "This prompt is longer than 8,000 characters, so Ochre did not open it."
        );
        let exact = "a".repeat(MAX_PROMPT_LENGTH);
        assert!(parse_link(&format!("ochre://new?prompt={exact}")).is_ok());
        assert_eq!(
            parse_link("ochre://new?prompt=%E2%80%8B%E2%80%8B").unwrap_err(),
            "This prompt had only hidden characters, so it may be malicious. Ochre did not open it."
        );
    }

    #[test]
    fn hidden_characters_are_stripped_and_counted() {
        // Zero-width space, a bidi override, a tag character, a lone joiner.
        let raw = "he\u{200B}llo \u{202E}wor\u{E0041}ld\u{200D}!";
        let p = sanitize(raw);
        assert_eq!(p.text, "hello world!");
        assert_eq!(p.hidden_characters, 4);
        // A joiner inside an emoji sequence stays.
        let family = "\u{1F468}\u{200D}\u{1F469}";
        assert_eq!(
            sanitize(family),
            LinkedPrompt {
                text: family.into(),
                hidden_characters: 0
            }
        );
        assert_eq!(sanitize("a\r\nb\u{2028}c\rd").text, "a\nb\nc\nd");
        assert_eq!(sanitize("  padded  ").text, "padded");
        let (prompt, ..) = new_link("ochre://new?prompt=hi%E2%80%8B%20there");
        assert_eq!(
            (prompt.text.as_str(), prompt.hidden_characters),
            ("hi there", 1)
        );
    }

    #[test]
    fn link_for_refuses_prompts_that_cannot_be_shared() {
        assert!(link_for("   ", None).is_none());
        assert!(link_for("\u{200B}", None).is_none());
        assert!(link_for(&"a".repeat(MAX_PROMPT_LENGTH + 1), None).is_none());
        assert!(link_for("ok", None).is_some());
    }

    #[test]
    fn repositories_parse_as_t3s_do() {
        for good in [
            "acme/app",
            "https://github.com/acme/app",
            "https://github.com/acme/app/",
            "http://www.github.com/acme/app.git?x=1",
        ] {
            assert_eq!(parse_repository(good).unwrap().owner, "acme", "{good}");
        }
        for bad in [
            "acme",
            "a/b/c",
            "-x/app",
            "acme/..",
            "https://gitlab.com/a/b",
            "acme/ app",
        ] {
            assert!(parse_repository(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_linked_model_must_be_in_the_catalog() {
        let model = |slug: &str, name: &str| crate::models::ModelInfo {
            slug: slug.into(),
            name: name.into(),
            current: true,
            default: false,
            options: vec![],
        };
        let models = vec![
            model("claude-opus-4-7", "Opus 4.7"),
            model("haiku", "Haiku"),
        ];
        assert_eq!(
            catalog_model(&models, "OPUS 4.7").as_deref(),
            Some("claude-opus-4-7")
        );
        assert_eq!(catalog_model(&models, "haiku").as_deref(), Some("haiku"));
        assert_eq!(catalog_model(&models, "gpt-9"), None);
        assert_eq!(catalog_model(&[], "gpt-9").as_deref(), Some("gpt-9"));
    }
}
