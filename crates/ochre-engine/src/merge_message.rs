//! T3's `removeAgentCredits` (`source-control-core/src/server/mergeMessage.ts`): the agent
//! trailers and "Generated with" footers a merge or squash message would carry, with human
//! co-authors kept.

const AGENT_EMAILS: [&str; 7] = [
    "noreply@anthropic.com",
    "claude@anthropic.com",
    "noreply@openai.com",
    "codex@openai.com",
    "cursoragent@cursor.com",
    "copilot@github.com",
    "noreply@github.com",
];

const AGENT_NAMES: [&str; 8] = [
    "claude code",
    "claude",
    "codex",
    "cursor",
    "github copilot",
    "copilot",
    "opencode",
    "grok",
];

const LINK_HOSTS: [&str; 10] = [
    "claude.ai",
    "claude.com",
    "www.anthropic.com",
    "chatgpt.com",
    "openai.com",
    "cursor.com",
    "github.com",
    "opencode.ai",
    "x.ai",
    "antigravity.google",
];

const CO_AUTHOR: &str = "co-authored-by:";

fn is_agent_author(text: &str) -> bool {
    let lower = text.to_lowercase();
    if !lower.starts_with(CO_AUTHOR) || !text.ends_with('>') {
        return false;
    }
    let prefix = CO_AUTHOR.len();
    let Some(start) = text.rfind('<') else {
        return false;
    };
    if start < prefix {
        return false;
    }
    let email = text[start + 1..text.len() - 1].to_lowercase();
    // GitHub writes Copilot's trailer with its bot account's numbered noreply address.
    if email
        .strip_suffix("+copilot@users.noreply.github.com")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return true;
    }
    if !AGENT_EMAILS.contains(&email.as_str()) {
        return false;
    }
    // GitHub's generic noreply address is also used by people; require Copilot's name.
    email != "noreply@github.com" || {
        let name = text[prefix..start].trim().to_lowercase();
        name == "copilot" || name == "github copilot"
    }
}

/// Markdown links to an agent's own site read as their text.
fn unlink_agent_sites(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match agent_link(after) {
            Some((label, remaining)) => {
                out.push_str(label);
                rest = remaining;
            }
            None => {
                out.push('[');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `label](https://host/path)` after an opening bracket: the label and what follows the link.
fn agent_link(after: &str) -> Option<(&str, &str)> {
    let end = after.find(['[', ']', '\r', '\n'])?;
    if end == 0 || !after[end..].starts_with(']') {
        return None;
    }
    let tail = after[end + 1..].strip_prefix("(https://")?;
    let lower = tail.to_ascii_lowercase();
    let host = LINK_HOSTS.iter().find(|h| {
        lower
            .strip_prefix(**h)
            .is_some_and(|t| t.starts_with(')') || t.starts_with('/'))
    })?;
    let mut remaining = &tail[host.len()..];
    if let Some(path) = remaining.strip_prefix('/') {
        let n = path
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | '[' | ']'))
            .unwrap_or(path.len());
        remaining = &path[n..];
    }
    Some((&after[..end], remaining.strip_prefix(')')?))
}

fn is_generated_footer(text: &str) -> bool {
    let lower = text.to_lowercase();
    let mut rest = lower.as_str();
    if let Some(after) = rest.strip_prefix('\u{1F916}') {
        rest = after.trim_start();
    }
    let Some(rest) = rest.strip_prefix("generated ") else {
        return false;
    };
    let Some(rest) = rest
        .strip_prefix("with")
        .or_else(|| rest.strip_prefix("by"))
    else {
        return false;
    };
    let trimmed = rest.trim_start();
    if trimmed.len() == rest.len() {
        return false;
    }
    AGENT_NAMES
        .iter()
        .chain(["antigravity"].iter())
        .any(|name| {
            trimmed.strip_prefix(name).is_some_and(|tail| {
                let tail = tail.strip_prefix(['.', '!']).unwrap_or(tail);
                tail.is_empty()
            })
        })
}

/// The fence a line opens or closes: its marker run and what follows it.
fn fence_marker(line: &str) -> Option<(&str, &str)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let body = &line[indent..];
    let first = body.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let run = body.chars().take_while(|c| *c == first).count();
    (run >= 3).then(|| (&body[..run], &body[run..]))
}

fn strip_line_end(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

pub fn remove_agent_credits(message: &str) -> String {
    let mut fence: Option<String> = None;
    let mut removed = false;
    let mut lines: Vec<&str> = Vec::new();
    for raw in message.split_inclusive('\n') {
        let line = strip_line_end(raw);
        if line.starts_with("    ") || line.starts_with('\t') {
            lines.push(raw);
            continue;
        }
        if let Some((marker, remainder)) = fence_marker(line) {
            match &fence {
                None => {
                    if marker.starts_with('~') || !remainder.contains('`') {
                        fence = Some(marker.to_owned());
                    }
                }
                Some(open) => {
                    if marker.chars().next() == open.chars().next()
                        && marker.len() >= open.len()
                        && remainder.chars().all(|c| c == ' ' || c == '\t')
                    {
                        fence = None;
                    }
                }
            }
            lines.push(raw);
            continue;
        }
        if fence.is_some() {
            lines.push(raw);
            continue;
        }
        let trimmed = line.trim();
        let text = match trimmed
            .strip_prefix(['-', '*'])
            .filter(|rest| rest.starts_with(char::is_whitespace))
        {
            Some(rest) => rest.trim_start(),
            None => trimmed,
        };
        if !is_agent_author(text) && !is_generated_footer(&unlink_agent_sites(text)) {
            lines.push(raw);
            continue;
        }
        removed = true;
    }
    if !removed {
        return message.to_owned();
    }
    while lines.len() > 1
        && lines
            .last()
            .is_some_and(|l| strip_line_end(l).trim_matches([' ', '\t']).is_empty())
    {
        lines.pop();
    }
    strip_line_end(&lines.concat()).to_owned()
}

#[cfg(test)]
mod tests {
    use super::remove_agent_credits as clean;

    #[test]
    fn removes_agent_trailers_and_footers_but_keeps_humans() {
        let message = [
            "Details about Claude support.",
            "",
            "",
            "Co-authored-by: Alice <alice@example.com>",
            "Co-authored-by: Claude <noreply@anthropic.com>",
            "* Co-authored-by: Codex <noreply@openai.com>",
            "co-authored-by: Cursor <cursoragent@cursor.com>",
            "Co-authored-by: Copilot <copilot@github.com>",
            "Co-Authored-By:\tGitHub Copilot   <NOREPLY@GITHUB.COM>",
            "",
            "\u{1F916} Generated with [Claude Code](https://claude.ai/code)",
        ]
        .join("\n");
        assert_eq!(
            clean(&message),
            "Details about Claude support.\n\n\nCo-authored-by: Alice <alice@example.com>"
        );
        assert_eq!(
            clean(
                "Details\n\n\u{1F916} Generated with [Claude Code](https://claude.com/claude-code)\n\nCo-Authored-By: Claude <noreply@anthropic.com>"
            ),
            "Details"
        );
    }

    #[test]
    fn keeps_unknown_identities_and_prose() {
        let message = [
            "Co-authored-by: Claude <claude@example.com>",
            "Co-authored-by: Alice <noreply@github.com>",
            "Co-authored-by: Release Bot <release@example.com>",
            "Generated by our new Claude integration.",
            "Generated with [Claude Code](https://example.com)",
            "",
        ]
        .join("\n");
        assert_eq!(clean(&message), message);
    }

    #[test]
    fn keeps_fenced_and_quoted_examples_and_crlf() {
        let example = "Co-authored-by: Claude <noreply@anthropic.com>";
        let message = format!("Example:\n\n```text\n{example}\n```\n\n> {example}\n\n{example}");
        assert_eq!(
            clean(&message),
            format!("Example:\n\n```text\n{example}\n```\n\n> {example}")
        );
        assert_eq!(clean(&format!("``` text ```\n\n{example}")), "``` text ```");
        assert_eq!(
            clean(
                "Details\r\n\r\nCo-authored-by: Claude <noreply@anthropic.com>\r\nCo-authored-by: Alice <alice@example.com>"
            ),
            "Details\r\n\r\nCo-authored-by: Alice <alice@example.com>"
        );
    }

    #[test]
    fn copilots_numbered_address_is_an_agents() {
        assert_eq!(
            clean("Fix\n\nCo-authored-by: Copilot <198982749+Copilot@users.noreply.github.com>"),
            "Fix"
        );
        for kept in [
            "Fix\n\nCo-authored-by: Ann <198982749+ann@users.noreply.github.com>",
            "Fix\n\nCo-authored-by: Copilot <copilot@users.noreply.github.com>",
        ] {
            assert_eq!(clean(kept), kept);
        }
    }

    #[test]
    fn lines_keep_their_own_endings() {
        let credit = "Co-authored-by: Claude <noreply@anthropic.com>";
        assert_eq!(
            clean(&format!("Fix\r\n\r\nunix\nwindows\r\n\n{credit}\r\n")),
            "Fix\r\n\r\nunix\nwindows"
        );
        assert_eq!(clean(&format!("a\n{credit}\nb\r\nc")), "a\nb\r\nc");
    }
}
