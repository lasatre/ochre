//! GitHub shapes every client reads.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrState {
    Open,
    Closed,
    Merged,
}

pub const NO_CREDENTIAL: &str = "No GitHub credential on the server. Set GH_TOKEN, or install the GitHub CLI (https://cli.github.com/) and run `gh auth login`.";
pub const NOT_AUTHENTICATED: &str =
    "GitHub is not authenticated. Run `gh auth login` (or set GH_TOKEN) and retry.";
pub const RATE_LIMITED: &str =
    "GitHub API rate limit exceeded. Requests resume when the limit resets.";
