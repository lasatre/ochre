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

use super::{Forge, ForgeKind, GitHubForge, GitLabForge};
use crate::github::Gh;

/// T3's name rules: GitHub.com, `*.ghe.com` (Enterprise Cloud with data residency) and any host
/// with a `github` dot-segment; GitLab.com and any host with a `gitlab` dot-segment.
pub fn kind_of_host(host: &str) -> Option<ForgeKind> {
    let host = host.to_ascii_lowercase();
    if host == "github.com" || host.ends_with(".ghe.com") || host.split('.').any(|s| s == "github")
    {
        Some(ForgeKind::GitHub)
    } else if host == "gitlab.com" || host.split('.').any(|s| s == "gitlab") {
        Some(ForgeKind::GitLab)
    } else {
        None
    }
}

/// Whether a signed-in `gh`/`glab` knows `host` (`auth status --hostname`), remembered for a
/// few minutes so a status refresh does not spawn the CLI each time.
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
        [
            (ForgeKind::GitHub, &self.gh),
            (ForgeKind::GitLab, &self.glab),
        ]
        .into_iter()
        .find_map(|(kind, binary)| {
            binary
                .as_deref()
                .filter(|b| signed_in(b, kind, host, self.cwd.as_deref()))
                .map(|_| kind)
        })
    }

    fn accept(&self, remote: String, host: String, repo: String) -> Option<ForgeTarget> {
        let kind = self.kind_for_host(&host)?;
        // GitHub names a repository `owner/name`, nothing deeper.
        (kind != ForgeKind::GitHub || repo.split('/').count() == 2).then_some(ForgeTarget {
            kind,
            remote,
            host,
            repo,
        })
    }

    /// The host and repository the branch's pull request lives on, else the primary remote's.
    pub fn target(&self, cwd: &Path) -> Option<ForgeTarget> {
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
        match kind {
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
