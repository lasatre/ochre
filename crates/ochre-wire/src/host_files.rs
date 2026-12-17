//! What a window on another machine asks of the host's disk where a window beside it reads its
//! own: folder names for "Add project", an attachment's size, whether a path or commit a link
//! names is there, and the skills a slash menu lists (ADR-031, the 7.3 remote-window gaps).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// `folder_list`: the folders under `path` on the host (`~` is the host's home folder).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderListParams {
    pub path: String,
}

/// `folder_list`'s answer: folder names only, never files or their contents.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderList {
    /// The folder listed, as the host spells it.
    pub path: String,
    /// Its parent; `None` at a root.
    pub parent: Option<String>,
    /// The host's home folder, which `~` stands for.
    pub home: String,
    /// The sub-folder names, case-insensitively sorted.
    pub folders: Vec<String>,
}

/// `asset_stat`'s answer: what a window reads without fetching the bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetStat {
    pub size: u64,
}

/// What is at a path of the host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathKind {
    #[default]
    Missing,
    File,
    Dir,
}

/// A commit a link names, to be looked up in the repository at `root`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitProbe {
    pub root: String,
    pub sha: String,
}

/// `link_probe`: which of these host paths exist, and which commits a repository has.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkProbeParams {
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub commits: Vec<CommitProbe>,
}

/// `link_probe`'s answer, in the order of the question.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkProbed {
    pub paths: Vec<PathKind>,
    pub commits: Vec<bool>,
}

/// `skill_descriptions`: the descriptions of the host's skills, the user's and the project's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsParams {
    /// The project's folder, whose `.claude/skills` adds to the user's.
    #[serde(default)]
    pub project_root: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skills {
    /// Description by skill name; the user's wins over the project's.
    pub descriptions: BTreeMap<String, String>,
}

/// The text of a `SKILL.md` front-matter key.
#[must_use]
pub fn front_matter(text: &str, key: &str) -> Option<String> {
    let body = text.strip_prefix("---")?;
    let end = body.find("\n---")?;
    body[..end].lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        (k.trim() == key).then(|| v.trim().trim_matches(['"', '\'']).to_owned())
    })
}
