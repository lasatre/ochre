//! Pull request page data the issues and settings closures share.

/// GitHub's reaction kinds in the order its picker lists them.
pub const REACTION_ORDER: [&str; 8] = [
    "+1", "-1", "laugh", "hooray", "confused", "heart", "rocket", "eyes",
];

/// One kind of reaction on a subject.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Reaction {
    pub content: String,
    pub count: u64,
    /// Logins of who reacted, in the order the host listed them (the tooltip's names).
    pub actors: Vec<String>,
    /// The id of the viewer's own, when they reacted.
    pub mine: Option<u64>,
}
