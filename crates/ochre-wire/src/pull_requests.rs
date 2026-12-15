//! What a pull request review carries over the wire.

use serde::{Deserialize, Serialize};

/// A line comment as the tool takes it: `side` is `new` (default) or `old`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewLine {
    pub path: String,
    pub line: u64,
    pub start_line: Option<u64>,
    pub side: Option<String>,
    pub body: String,
}
