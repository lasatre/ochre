//! A GitHub repository as T3's prompt links name it.

use serde::{Deserialize, Serialize};

use ochre_core::ProjectId;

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
