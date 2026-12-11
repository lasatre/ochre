//! GitLab merge requests through `glab` (T3's `source-control-gitlab`).

use std::path::{Path, PathBuf};

use super::{Forge, ForgeKind};

/// `glab` in a checkout.
#[derive(Clone, Debug)]
pub struct GitLabForge {
    pub binary: Option<PathBuf>,
    pub cwd: PathBuf,
}

impl GitLabForge {
    pub fn new(binary: Option<PathBuf>, cwd: PathBuf) -> Self {
        Self { binary, cwd }
    }
}

impl Forge for GitLabForge {
    fn kind(&self) -> ForgeKind {
        ForgeKind::GitLab
    }

    fn cwd(&self) -> &Path {
        &self.cwd
    }

    fn binary(&self) -> Option<&Path> {
        self.binary.as_deref()
    }
}
