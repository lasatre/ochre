//! Threads without a project (T3's scratch project), as a client asks about them.

use ochre_core::ProjectId;
use serde::{Deserialize, Serialize};

/// `scratch_state`'s answer: whether this home allows threads without a project (the home is not
/// inside a git repository), and the "No project" project once it exists.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScratchState {
    pub available: bool,
    #[serde(default)]
    pub project_id: Option<ProjectId>,
}
