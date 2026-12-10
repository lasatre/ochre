//! T3's `t3.json` (`packages/contracts/src/t3ProjectFile.ts`): a file at the project root whose
//! `scripts` the user imports as project actions. T3 never runs them straight from the file
//! and never writes the file back; neither does Ochre.

use std::path::Path;

use ochre_core::ScriptIcon;
use serde::{Deserialize, Serialize};

/// T3's `T3_PROJECT_FILE_NAME`.
pub const PROJECT_FILE_NAME: &str = "t3.json";

/// A script as `t3.json` declares it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileScript {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub icon: Option<ScriptIcon>,
    #[serde(default)]
    pub run_on_worktree_create: bool,
    /// `false` holds the agent until the setup script exits; absent means `true`.
    #[serde(default, rename = "async", skip_serializing_if = "Option::is_none")]
    pub run_async: Option<bool>,
    #[serde(default)]
    pub run_on_settle: bool,
    #[serde(default)]
    pub stop_on_settle: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_url: Option<String>,
    #[serde(default)]
    pub auto_open_preview: bool,
}

/// What the project's `t3.json` holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum ProjectFile {
    Missing,
    /// It exists but fails to parse, so T3 ignores every action it declares.
    Invalid,
    Valid {
        scripts: Vec<FileScript>,
        /// T3's `iconPath`: the project's icon, inside the project.
        #[serde(skip_serializing_if = "Option::is_none")]
        icon_path: Option<String>,
        /// T3's `ignoreRepositories`: repositories inside the project folder left out of the
        /// project, as paths relative to it.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        ignore_repositories: Vec<String>,
        /// T3's `worktreeLayout`: commands that lay out and take down a worktree thread's folder.
        #[serde(skip_serializing_if = "Option::is_none")]
        worktree_layout: Option<WorktreeLayout>,
    },
}

/// T3's `worktreeLayout`: shell commands the project owner wrote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeLayout {
    pub create: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove: Option<String>,
}

impl ProjectFile {
    /// The file's `worktreeLayout`, when it is valid and declares one.
    pub fn layout(&self) -> Option<&WorktreeLayout> {
        match self {
            ProjectFile::Valid {
                worktree_layout, ..
            } => worktree_layout.as_ref(),
            _ => None,
        }
    }

    /// The file's `ignoreRepositories`, empty for a missing or invalid file.
    pub fn ignored_repositories(&self) -> &[String] {
        match self {
            ProjectFile::Valid {
                ignore_repositories,
                ..
            } => ignore_repositories,
            _ => &[],
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    #[serde(default)]
    scripts: Vec<FileScript>,
    #[serde(default)]
    icon_path: Option<String>,
    #[serde(default)]
    ignore_repositories: Vec<String>,
    #[serde(default)]
    worktree_layout: Option<WorktreeLayout>,
}

/// Reads `<root>/t3.json`, accepting comments and trailing commas as T3's lenient parser does.
pub fn read(root: &Path) -> ProjectFile {
    let Ok(text) = std::fs::read_to_string(root.join(PROJECT_FILE_NAME)) else {
        return ProjectFile::Missing;
    };
    parse(&text)
}

pub fn parse(text: &str) -> ProjectFile {
    let Ok(file) = serde_json::from_str::<File>(&strip_lenient(text)) else {
        return ProjectFile::Invalid;
    };
    // T3's `T3_PROJECT_FILE_MAX_SCRIPTS` and `T3_PROJECT_FILE_PATH_MAX_LENGTH`.
    let valid = file.scripts.len() <= 50
        && file.icon_path.as_ref().is_none_or(|p| p.len() <= 512)
        && file.worktree_layout.as_ref().is_none_or(|l| {
            // T3's `T3_PROJECT_FILE_COMMAND_MAX_LENGTH`.
            let ok = |c: &str| !c.trim().is_empty() && c.trim().len() <= 4096;
            ok(&l.create) && l.remove.as_deref().is_none_or(ok)
        })
        && file.scripts.iter().all(|s| {
            !s.name.trim().is_empty()
                && !s.command.trim().is_empty()
                && s.preview_url.as_ref().is_none_or(|u| !u.trim().is_empty())
        });
    if !valid {
        return ProjectFile::Invalid;
    }
    ProjectFile::Valid {
        icon_path: file.icon_path.filter(|p| !p.trim().is_empty()),
        ignore_repositories: file.ignore_repositories,
        worktree_layout: file.worktree_layout.map(|l| WorktreeLayout {
            create: l.create.trim().to_owned(),
            remove: l.remove.map(|r| r.trim().to_owned()),
        }),
        scripts: file
            .scripts
            .into_iter()
            .map(|s| FileScript {
                name: s.name.trim().to_owned(),
                command: s.command.trim().to_owned(),
                preview_url: s.preview_url.map(|u| u.trim().to_owned()),
                ..s
            })
            .collect(),
    }
}

/// Drops `//` and `/* */` comments and commas before `}` or `]`, outside strings.
pub(crate) fn strip_lenient(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut in_string = false;
    while i < chars.len() {
        let c = chars[i];
        if in_string {
            out.push(c);
            if c == '\\' && i + 1 < chars.len() {
                out.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match (c, chars.get(i + 1)) {
            ('"', _) => {
                in_string = true;
                out.push(c);
                i += 1;
            }
            ('/', Some('/')) => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            ('/', Some('*')) => {
                i += 2;
                while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                    i += 1;
                }
                i += 2;
            }
            (',', _) => {
                let next = chars[i + 1..].iter().find(|c| !c.is_whitespace());
                if !matches!(next, Some('}') | Some(']')) {
                    out.push(c);
                }
                i += 1;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t3_json_scripts_parse_leniently() {
        let text = r#"{
            // T3 accepts comments
            "$schema": "https://t3.codes/schema/t3.json",
            "iconPath": "public/logo.svg",
            "scripts": [
                { "name": " Test ", "command": "bun test", "icon": "test", "stopOnSettle": true },
                { "name": "Setup", "command": "bun i // not a comment", "runOnWorktreeCreate": true, "async": false },
                { "name": "Dev", "command": "bun dev", "runOnSettle": true, "previewUrl": " http://localhost:5173 ", "autoOpenPreview": true },
            ],
        }"#;
        assert_eq!(
            parse(text),
            ProjectFile::Valid {
                icon_path: Some("public/logo.svg".into()),
                ignore_repositories: vec![],
                worktree_layout: None,
                scripts: vec![
                    FileScript {
                        name: "Test".into(),
                        command: "bun test".into(),
                        icon: Some(ScriptIcon::Test),
                        stop_on_settle: true,
                        ..Default::default()
                    },
                    FileScript {
                        name: "Setup".into(),
                        command: "bun i // not a comment".into(),
                        run_on_worktree_create: true,
                        run_async: Some(false),
                        ..Default::default()
                    },
                    FileScript {
                        name: "Dev".into(),
                        command: "bun dev".into(),
                        run_on_settle: true,
                        preview_url: Some("http://localhost:5173".into()),
                        auto_open_preview: true,
                        ..Default::default()
                    },
                ]
            }
        );
        assert_eq!(parse("{ nope"), ProjectFile::Invalid);
        assert_eq!(
            parse(r#"{"scripts":[{"name":"x","command":"y","icon":"rocket"}]}"#),
            ProjectFile::Invalid
        );
        assert_eq!(
            parse(r#"{"scripts":[{"name":" ","command":"y"}]}"#),
            ProjectFile::Invalid
        );
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(read(dir.path()), ProjectFile::Missing);
    }

    #[test]
    fn repositories_and_the_worktree_layout_are_read() {
        let file = parse(
            r#"{ "ignoreRepositories": ["vendor/big"],
                 "worktreeLayout": { "create": " ./new.sh ", "remove": "./rm.sh", } }"#,
        );
        assert_eq!(file.ignored_repositories(), ["vendor/big"]);
        let layout = file.layout().expect("layout");
        assert_eq!(layout.create, "./new.sh");
        assert_eq!(layout.remove.as_deref(), Some("./rm.sh"));
        assert_eq!(
            parse(r#"{"worktreeLayout":{"create":" "}}"#),
            ProjectFile::Invalid
        );
        assert!(parse("{}").layout().is_none());
    }
}
