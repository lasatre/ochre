//! Which host a checkout's remote is on (T3's `recognizeRemote` per host definition), and the
//! forge for it. Known names decide first; any other host is asked of the signed-in CLIs, which
//! is how GitHub Enterprise and self-hosted GitLab on arbitrary names are found; a project's own
//! setting overrides all of it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ochre_git::vcs;

use super::creds::{Bases, Creds};
use super::forgejo::{Api as ForgejoApi, ForgejoHost};
use super::generic::Generic;
use super::{Forge, ForgeKind, GitHubForge, GitLabForge};
use crate::github::Gh;

/// T3's name rules: GitHub.com, `*.ghe.com` (Enterprise Cloud with data residency) and any host
/// with a `github` dot-segment; GitLab.com and any host with a `gitlab` dot-segment.
pub fn kind_of_host(host: &str) -> Option<ForgeKind> {
    let host = host.to_ascii_lowercase();
    let host = host.split(':').next().unwrap_or_default();
    let has = |segment: &str| host.split('.').any(|s| s == segment);
    if host == "github.com" || host.ends_with(".ghe.com") || has("github") {
        Some(ForgeKind::GitHub)
    } else if host == "gitlab.com" || has("gitlab") {
        Some(ForgeKind::GitLab)
    } else if host == "codeberg.org" || has("forgejo") || has("gitea") {
        Some(ForgeKind::Forgejo)
    } else if host == "dev.azure.com"
        || host.ends_with(".dev.azure.com")
        || host.ends_with(".visualstudio.com")
    {
        Some(ForgeKind::Azure)
    } else if host == "bitbucket.org" || host.ends_with(".bitbucket.org") {
        Some(ForgeKind::Bitbucket)
    } else if host == "git.cafe" || host == "staging.git.cafe" {
        Some(ForgeKind::GitCafe)
    } else if host == "origin.cursor.com" {
        Some(ForgeKind::Origin)
    } else if host == "source.tanstack.com" && super::creds::feature_flag("tanstack_source") {
        Some(ForgeKind::TanStack)
    } else {
        None
    }
}

/// Whether a signed-in `gh`/`glab` knows `host` (`auth status --hostname`), remembered for a
/// few minutes so a status refresh does not spawn the CLI each time.
/// Azure and Bitbucket name a repository in more ways than one; every spelling becomes the
/// one the host's API and web pages use.
pub(crate) fn normalize(kind: ForgeKind, host: String, repo: String) -> (String, String) {
    match kind {
        // `ssh.dev.azure.com:v3/{org}/{project}/{repo}` is `dev.azure.com/{org}/{project}/_git/{repo}`;
        // `vs-ssh.visualstudio.com:v3/...` is `{org}.visualstudio.com/{project}/_git/{repo}`.
        ForgeKind::Azure => {
            let parts: Vec<&str> = repo.split('/').collect();
            if parts.len() == 4 && parts[0] == "v3" {
                let (org, project, name) = (parts[1], parts[2], parts[3]);
                return if host == "vs-ssh.visualstudio.com" {
                    (
                        format!("{org}.visualstudio.com"),
                        format!("{project}/_git/{name}"),
                    )
                } else {
                    (
                        "dev.azure.com".to_owned(),
                        format!("{org}/{project}/_git/{name}"),
                    )
                };
            }
            if host == "ssh.dev.azure.com" {
                return ("dev.azure.com".to_owned(), repo);
            }
            (host, repo)
        }
        // Source names an owner with an `@` mark in its web address.
        ForgeKind::TanStack => (
            host,
            repo.trim_start_matches('@')
                .trim_start_matches("%40")
                .trim_end_matches(".git")
                .to_owned(),
        ),
        // Cloud also clones from `ssh.bitbucket.org` and `altssh.bitbucket.org`.
        ForgeKind::Bitbucket if host.ends_with(".bitbucket.org") => {
            ("bitbucket.org".to_owned(), repo)
        }
        _ => (host, repo),
    }
}

fn signed_in(binary: &Path, kind: ForgeKind, host: &str, cwd: Option<&Path>) -> bool {
    type Seen = Mutex<HashMap<(PathBuf, String, Option<PathBuf>), (Instant, bool)>>;
    static CACHE: OnceLock<Seen> = OnceLock::new();
    let key = (binary.to_owned(), host.to_owned(), cwd.map(Path::to_owned));
    let cache = CACHE.get_or_init(Default::default);
    if let Some((at, found)) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key)
        && at.elapsed() < Duration::from_secs(300)
    {
        return *found;
    }
    let mut c = Command::new(binary);
    c.args(["auth", "status", "--hostname", host])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(cwd) = cwd {
        c.current_dir(cwd);
    }
    if kind == ForgeKind::GitHub {
        c.env("GH_PROMPT_DISABLED", "1");
    }
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
    let found = c.status().is_ok_and(|s| s.success());
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, (Instant::now(), found));
    found
}

/// What the forges need from the app: the CLIs to run and the project's own say on its host.
#[derive(Clone, Debug, Default)]
pub struct ForgeEnv {
    pub gh: Option<PathBuf>,
    pub glab: Option<PathBuf>,
    /// Gitea's CLI (`gt`) and Forgejo's (`fj`), `az` and Cursor Origin's `origin`.
    pub gt: Option<PathBuf>,
    pub fj: Option<PathBuf>,
    pub az: Option<PathBuf>,
    pub origin: Option<PathBuf>,
    /// `fj`'s `keys.json` when it is not where `fj` keeps it.
    pub fj_keys: Option<PathBuf>,
    pub creds: Creds,
    pub bases: Bases,
    /// The project's setting for its remote's host (`None`: detect).
    pub kind: Option<ForgeKind>,
    /// The checkout the CLIs are asked from.
    pub cwd: Option<PathBuf>,
}

/// Where a checkout's change requests live.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgeTarget {
    pub kind: ForgeKind,
    pub remote: String,
    pub host: String,
    /// `owner/name`, or a GitLab project's full path (`group/sub/name`).
    pub repo: String,
}

impl ForgeEnv {
    pub fn kind_for_host(&self, host: &str) -> Option<ForgeKind> {
        if let Some(kind) = self.kind {
            return Some(kind);
        }
        if let Some(kind) = kind_of_host(host) {
            return Some(kind);
        }
        let cli = [
            (ForgeKind::GitHub, &self.gh),
            (ForgeKind::GitLab, &self.glab),
        ]
        .into_iter()
        .find_map(|(kind, binary)| {
            binary
                .as_deref()
                .filter(|b| signed_in(b, kind, host, self.cwd.as_deref()))
                .map(|_| kind)
        });
        // A server `fj` or `gt` is signed in to is a Forgejo or Gitea one.
        cli.or_else(|| {
            let api = self.forgejo_api()?;
            (self.gt.is_some() || self.fj.is_some() || self.fj_keys.is_some())
                .then(|| api.account(host).ok().map(|_| ForgeKind::Forgejo))
                .flatten()
        })
    }

    fn forgejo_api(&self) -> Option<ForgejoApi> {
        Some(ForgejoApi {
            gt: self.gt.clone(),
            fj: self.fj.clone(),
            cwd: self.cwd.clone().unwrap_or_else(std::env::temp_dir),
            keys: self.fj_keys.clone(),
            base: self.bases.get(ForgeKind::Forgejo).map(str::to_owned),
        })
    }

    fn accept(&self, remote: String, host: String, repo: String) -> Option<ForgeTarget> {
        let kind = self.kind_for_host(&host)?;
        let (host, repo) = normalize(kind, host, repo);
        // GitHub names a repository `owner/name`, nothing deeper.
        (kind != ForgeKind::GitHub || repo.split('/').count() == 2).then_some(ForgeTarget {
            kind,
            remote,
            host,
            repo,
        })
    }

    /// The host and repository the branch's pull request lives on. GitHub and GitLab open requests
    /// from a fork in the repository it came from, as their own tools do (T3's
    /// `createsChangeRequestsIn`).
    pub fn target(&self, cwd: &Path) -> Option<ForgeTarget> {
        let own = self.push_target(cwd)?;
        if matches!(own.kind, ForgeKind::GitHub | ForgeKind::GitLab)
            && let Ok(Some((remote, repo))) = vcs::base_repository(cwd, &own.host)
            && let Some(t) = self.accept(remote, own.host.clone(), repo)
        {
            return Some(t);
        }
        Some(own)
    }

    /// The host and repository the branch is pushed to, else the primary remote's.
    pub fn push_target(&self, cwd: &Path) -> Option<ForgeTarget> {
        if let Ok(Some((remote, host, repo))) = vcs::pr_remote(cwd)
            && let Some(t) = self.accept(remote, host, repo)
        {
            return Some(t);
        }
        let remote = vcs::primary_remote(cwd).ok().flatten()?;
        let (host, repo) = vcs::github_repo(cwd, &remote).ok().flatten()?;
        self.accept(remote, host, repo)
    }

    /// The primary remote's repository, whatever the branch.
    pub fn primary_target(&self, cwd: &Path) -> Option<ForgeTarget> {
        let remote = vcs::primary_remote(cwd).ok().flatten()?;
        let (host, repo) = vcs::github_repo(cwd, &remote).ok().flatten()?;
        self.accept(remote, host, repo)
    }

    pub fn forge_of(&self, kind: ForgeKind, cwd: &Path) -> Arc<dyn Forge> {
        let cwd_owned = cwd.to_owned();
        match kind {
            ForgeKind::Forgejo => Arc::new(Generic(ForgejoHost::new(
                ForgejoApi {
                    cwd: cwd_owned,
                    ..self.forgejo_api().unwrap_or_default()
                },
                cwd.to_owned(),
            ))),
            ForgeKind::Azure => Arc::new(Generic(super::azure::AzureHost::new(
                self.az.clone(),
                cwd.to_owned(),
            ))),
            ForgeKind::Bitbucket | ForgeKind::GitCafe | ForgeKind::Origin | ForgeKind::TanStack => {
                super::niche::rest_forge(self, kind, cwd)
            }
            ForgeKind::GitHub => Arc::new(GitHubForge(Gh {
                binary: self.gh.clone(),
                cwd: cwd.to_owned(),
            })),
            ForgeKind::GitLab => Arc::new(GitLabForge::new(self.glab.clone(), cwd.to_owned())),
        }
    }

    /// The forge for the checkout's remote; GitHub's when it has none, as `gh` was before.
    pub fn forge(&self, cwd: &Path) -> Arc<dyn Forge> {
        let kind = self.target(cwd).map_or(ForgeKind::GitHub, |t| t.kind);
        self.forge_of(kind, cwd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_decide_the_known_hosts() {
        assert_eq!(kind_of_host("github.com"), Some(ForgeKind::GitHub));
        assert_eq!(kind_of_host("acme.ghe.com"), Some(ForgeKind::GitHub));
        assert_eq!(kind_of_host("github.corp.example"), Some(ForgeKind::GitHub));
        assert_eq!(kind_of_host("gitlab.com"), Some(ForgeKind::GitLab));
        assert_eq!(kind_of_host("gitlab.corp.example"), Some(ForgeKind::GitLab));
        assert_eq!(kind_of_host("git.example.com"), None);
        assert_eq!(kind_of_host("notgithub.com"), None);
    }

    #[test]
    fn t3s_name_rules_find_the_other_hosts() {
        let k = kind_of_host;
        assert_eq!(k("codeberg.org"), Some(ForgeKind::Forgejo));
        assert_eq!(k("git.gitea.example"), Some(ForgeKind::Forgejo));
        assert_eq!(k("forgejo.corp.example:3000"), Some(ForgeKind::Forgejo));
        assert_eq!(k("dev.azure.com"), Some(ForgeKind::Azure));
        assert_eq!(k("ssh.dev.azure.com"), Some(ForgeKind::Azure));
        assert_eq!(k("acme.visualstudio.com"), Some(ForgeKind::Azure));
        assert_eq!(k("vs-ssh.visualstudio.com"), Some(ForgeKind::Azure));
        assert_eq!(k("bitbucket.org"), Some(ForgeKind::Bitbucket));
        assert_eq!(k("altssh.bitbucket.org"), Some(ForgeKind::Bitbucket));
        assert_eq!(k("git.cafe"), Some(ForgeKind::GitCafe));
        assert_eq!(k("staging.git.cafe"), Some(ForgeKind::GitCafe));
        assert_eq!(k("origin.cursor.com"), Some(ForgeKind::Origin));
        assert_eq!(k("example.cafe"), None);
    }

    #[test]
    fn azure_and_source_remotes_are_normalized_to_their_web_spelling() {
        let n = |k, h: &str, r: &str| normalize(k, h.to_owned(), r.to_owned());
        assert_eq!(
            n(ForgeKind::Azure, "ssh.dev.azure.com", "v3/acme/proj/web"),
            ("dev.azure.com".to_owned(), "acme/proj/_git/web".to_owned())
        );
        assert_eq!(
            n(
                ForgeKind::Azure,
                "vs-ssh.visualstudio.com",
                "v3/acme/proj/web"
            ),
            (
                "acme.visualstudio.com".to_owned(),
                "proj/_git/web".to_owned()
            )
        );
        assert_eq!(
            n(ForgeKind::Azure, "dev.azure.com", "acme/proj/_git/web"),
            ("dev.azure.com".to_owned(), "acme/proj/_git/web".to_owned())
        );
        assert_eq!(
            n(ForgeKind::Bitbucket, "altssh.bitbucket.org", "o/r"),
            ("bitbucket.org".to_owned(), "o/r".to_owned())
        );
        assert_eq!(
            n(
                ForgeKind::TanStack,
                "source.tanstack.com",
                "@owner/name.git"
            ),
            ("source.tanstack.com".to_owned(), "owner/name".to_owned())
        );
    }

    #[test]
    fn a_projects_setting_wins_over_the_name() {
        let env = ForgeEnv {
            kind: Some(ForgeKind::GitLab),
            ..Default::default()
        };
        assert_eq!(env.kind_for_host("github.com"), Some(ForgeKind::GitLab));
        assert_eq!(
            ForgeEnv::default().kind_for_host("git.example.com"),
            None,
            "no CLI to ask"
        );
    }
}
