//! The forge a checkout's remote is on, as the facade resolves it: the CLIs from the config
//! and the project's own host setting.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::forge::{Forge, ForgeEnv, ForgeTarget};

use super::Ochre;

/// Where Settings keeps each host token (the secret store, never `settings.json`).
pub const SECRET_BITBUCKET_ACCESS: &str = "source-control.bitbucket.access-token";
pub const SECRET_BITBUCKET_API: &str = "source-control.bitbucket.api-token";
pub const SECRET_GITCAFE: &str = "source-control.gitcafe.token";
pub const SECRET_TANSTACK: &str = "source-control.tanstack-source.token";

/// A token Settings keeps in the secret store for a host without a command line tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceSecret {
    BitbucketAccessToken,
    BitbucketApiToken,
    GitCafeToken,
    TanStackToken,
}

impl SourceSecret {
    fn name(self) -> &'static str {
        match self {
            Self::BitbucketAccessToken => SECRET_BITBUCKET_ACCESS,
            Self::BitbucketApiToken => SECRET_BITBUCKET_API,
            Self::GitCafeToken => SECRET_GITCAFE,
            Self::TanStackToken => SECRET_TANSTACK,
        }
    }
}

impl Ochre {
    /// Whether a host token is saved (the value is never read back out).
    pub fn source_secret_saved(&self, which: SourceSecret) -> bool {
        self.secrets()
            .get(which.name())
            .ok()
            .flatten()
            .is_some_and(|v| !v.is_empty())
    }

    /// Saves a host token; an empty value forgets it.
    pub fn set_source_secret(&self, which: SourceSecret, value: &str) -> std::io::Result<()> {
        let value = value.trim();
        if value.is_empty() {
            self.secrets().remove(which.name())
        } else {
            self.secrets().set(which.name(), value)
        }
    }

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
        ForgeEnv {
            kind,
            cwd: Some(cwd.to_owned()),
            ..self.forge_env_base()
        }
    }

    /// The CLIs and credentials every forge shares, for no checkout in particular.
    pub fn forge_env_base(&self) -> ForgeEnv {
        let found = |configured: Option<&PathBuf>, var: &str, name: &str| {
            configured
                .cloned()
                .or_else(|| {
                    std::env::var_os(var)
                        .filter(|v| !v.is_empty())
                        .map(PathBuf::from)
                })
                .or_else(|| which::which(name).ok())
        };
        ForgeEnv {
            gh: found(self.inner.config.gh_binary.as_ref(), "OCHRE_GH_BIN", "gh"),
            glab: found(
                self.inner.config.glab_binary.as_ref(),
                "OCHRE_GLAB_BIN",
                "glab",
            ),
            gt: found(None, "OCHRE_GT_BIN", "gt"),
            fj: found(None, "OCHRE_FJ_BIN", "fj"),
            az: found(None, "OCHRE_AZ_BIN", "az"),
            origin: found(None, "OCHRE_ORIGIN_BIN", "origin"),
            fj_keys: std::env::var_os("OCHRE_FJ_KEYS")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            creds: self.source_creds(),
            bases: crate::forge::creds::Bases::from_env(),
            ..Default::default()
        }
    }

    /// The tokens saved in Settings, with the environment filling what is empty.
    pub fn source_creds(&self) -> crate::forge::creds::Creds {
        let store = self.secrets();
        let get = |name: &str| store.get(name).ok().flatten().unwrap_or_default();
        crate::forge::creds::Creds {
            bitbucket_access_token: get(SECRET_BITBUCKET_ACCESS),
            bitbucket_email: self
                .settings()
                .source_hosts
                .get("bitbucket")
                .map(|h| h.email.clone())
                .unwrap_or_default(),
            bitbucket_api_token: get(SECRET_BITBUCKET_API),
            gitcafe_token: get(SECRET_GITCAFE),
            tanstack_token: get(SECRET_TANSTACK),
            origin_token: String::new(),
        }
        .with_env()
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
