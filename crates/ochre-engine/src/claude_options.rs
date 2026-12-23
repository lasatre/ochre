//! T3's ways to spend less with Claude Code: when it compacts and how long the prompt cache of a
//! delegated task lives, both off unless the user sets them, and no Artifact tools for such a task.

use crate::tools::with_claude_settings;
use serde_json::{Value, json};
use std::path::Path;

const CACHE_TTL: &str = "CLAUDE_CODE_PROMPT_CACHE_TTL";
const SUBAGENT_CACHE_TTL: &str = "CLAUDE_CODE_SUBAGENT_PROMPT_CACHE_TTL";

/// The launch arguments with "Auto-compact after". The variable is there too because Claude Code
/// ranks it above the setting.
pub fn auto_compact(args: &[String], cwd: &Path, window: Option<u32>) -> Vec<String> {
    let Some(window) = window else {
        return args.to_vec();
    };
    let mut extra = serde_json::Map::new();
    extra.insert("autoCompactWindow".into(), window.into());
    extra.insert(
        "env".into(),
        json!({ "CLAUDE_CODE_AUTO_COMPACT_WINDOW": window.to_string() }),
    );
    with_claude_settings(args, cwd, extra)
}

/// The cache lifetime of a delegated task's session (T3's `claudeQueryEnvironment`). It is a
/// session of its own, so Claude Code gives it the main conversation's; the user's
/// `subagentPromptCacheTtl` for Claude Code's own subagents covers it too.
pub fn task_cache_ttl(env: &[(String, String)], cwd: &Path) -> Option<(String, String)> {
    let var = |name: &str| {
        env.iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var(name).ok())
    };
    if var(CACHE_TTL).is_some() {
        return None;
    }
    let valid = |ttl: &String| matches!(ttl.as_str(), "5m" | "1h");
    let home = var("CLAUDE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| Some(crate::antigravity::user_home()?.join(".claude")));
    let files = [
        Some(cwd.join(".claude").join("settings.local.json")),
        Some(cwd.join(".claude").join("settings.json")),
        home.map(|h| h.join("settings.json")),
    ];
    let ttl = var(SUBAGENT_CACHE_TTL).filter(valid).or_else(|| {
        files.into_iter().flatten().find_map(|file| {
            let settings: Value =
                crate::themes::vscode::parse_jsonc(&std::fs::read_to_string(file).ok()?)?;
            let ttl = settings["subagentPromptCacheTtl"].as_str()?.to_owned();
            valid(&ttl).then_some(ttl)
        })
    })?;
    Some((CACHE_TTL.to_owned(), ttl))
}

/// A delegated task does without the Artifact tools, which cost about 8,000 tokens per request:
/// its parent can publish for it. Windows reads names in any case, so any spelling is the user's
/// choice.
pub fn task_artifacts(env: &[(String, String)]) -> Option<(String, String)> {
    const NAME: &str = "CLAUDE_CODE_ARTIFACT";
    let chosen = env.iter().any(|(k, _)| k.eq_ignore_ascii_case(NAME))
        || std::env::vars_os().any(|(k, _)| k.eq_ignore_ascii_case(NAME));
    (!chosen).then(|| (NAME.to_owned(), "0".to_owned()))
}

#[cfg(test)]
mod tests {
    use crate::settings::ProviderSettings;

    #[test]
    fn the_auto_compact_window_is_empty_or_in_range() {
        let parse = ProviderSettings::parse_auto_compact_window;
        assert_eq!(parse(" "), Some(None));
        assert_eq!(parse("300000"), Some(Some(300_000)));
        assert_eq!(parse(" 1000000 "), Some(Some(1_000_000)));
        for text in [
            "99999",
            "1000001",
            "300k",
            "300,000",
            "-1",
            "99999999999999",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }
}
