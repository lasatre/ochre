//! How the commit and pull request text is written.

use serde::{Deserialize, Serialize};

/// T3's `sourceControlWritingStyle.mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WritingStyle {
    #[default]
    RepoConventions,
    ConventionalCommits,
    Custom,
}
