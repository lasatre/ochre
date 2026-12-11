//! The forge a checkout's remote is on, as the facade resolves it: the CLIs from the config
//! and the project's own host setting.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::forge::{Forge, ForgeEnv, ForgeTarget};

use super::Ochre;

impl Ochre {
    /// Ochre's data folder.
    pub fn config_home(&self) -> PathBuf {
        self.inner.config.home.clone()
    }

    /// The CLIs and the host override for the project that owns `cwd`.
    pub fn forge_env(&self, cwd: &Path) -> ForgeEnv {
        let kind = self.project_of_folder(cwd).and_then(|p| {
            self.settings()
                .project_overrides
                .get(p.as_str())
                .and_then(|o| o.forge)
        });
        let found = |configured: &Option<PathBuf>, name: &str| {
            configured.clone().or_else(|| which::which(name).ok())
        };
        ForgeEnv {
            gh: found(&self.inner.config.gh_binary, "gh"),
            glab: found(&self.inner.config.glab_binary, "glab"),
            kind,
            cwd: Some(cwd.to_owned()),
        }
    }

    /// The forge for `cwd`'s remote (GitHub's when it has none).
    pub fn forge_for(&self, cwd: &Path) -> Arc<dyn Forge> {
        self.forge_env(cwd).forge(cwd)
    }

    /// The forge a change request on `host` is read through, run from `cwd` (the app's data
    /// folder when it has none).
    pub fn forge_in(&self, cwd: Option<String>, host: &str) -> Arc<dyn Forge> {
        let cwd = cwd.map_or_else(|| self.inner.config.home.clone(), PathBuf::from);
        let env = self.forge_env(&cwd);
        let kind = env
            .kind_for_host(host)
            .unwrap_or(crate::forge::ForgeKind::GitHub);
        env.forge_of(kind, &cwd)
    }

    /// Where `cwd`'s change requests live, `None` when its remote is on no known host.
    pub fn forge_target(&self, cwd: &Path) -> Option<ForgeTarget> {
        self.forge_env(cwd).target(cwd)
    }
}
