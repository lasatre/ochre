//! T3's project `autoPull` (`VcsStatusBroadcaster`, `VcsAutoPullPolicy`): after a remote status
//! read finds a branch that is only behind its upstream, with nothing uncommitted, the branch is
//! fast-forwarded. Off unless a project asks for it, because it moves the checkout; and only the
//! default branch, because any other is what someone, or an agent, is working on.

use std::path::Path;

use crate::Ochre;
use crate::source_control::VcsStatus;

impl Ochre {
    /// Whether any project working in `cwd` (its folder, or the folder of one of its threads)
    /// has auto pull on.
    fn auto_pull_enabled(&self, cwd: &Path) -> bool {
        // The only repository of a plain project folder stands for it.
        let around = self.project_of_folder(cwd).filter(|p| {
            self.git_folder(None, Some(p))
                .is_some_and(|repo| ochre_git::same_folder(&repo, cwd))
        });
        let projects: Vec<_> = self.read(|s| {
            s.projects
                .values()
                .filter(|p| {
                    Some(&p.id) == around.as_ref()
                        || Path::new(&p.root) == cwd
                        || s.threads.values().any(|t| {
                            t.project_id == p.id
                                && s.thread_cwd(&t.id).as_deref().map(Path::new) == Some(cwd)
                        })
                })
                .map(|p| p.id.clone())
                .collect()
        });
        projects.iter().any(|p| self.settings_for(p).auto_pull)
    }

    /// Fast-forwards `cwd` when `status` (read with the remote) says it is only behind, then
    /// reads the status again. Returns `status` unchanged when nothing was due or the pull
    /// failed (the next read tries again).
    pub(crate) async fn auto_pull(&self, cwd: &Path, status: VcsStatus) -> VcsStatus {
        let due = status.is_repo
            && status.has_upstream
            && status.ahead == 0
            && status.behind > 0
            && !status.local.has_working_tree_changes
            && status.local.is_default_ref
            && self.auto_pull_enabled(cwd);
        if !due {
            return status;
        }
        // Read again once the checkout is free: a manual pull or a branch switch may have
        // happened while this one waited (T3's `autoPullDefaultBranch`).
        let expected = status.local.ref_name.clone();
        let env = self.forge_env(cwd);
        let path = cwd.to_path_buf();
        let pulled = tokio::task::spawn_blocking(move || {
            ochre_git::vcs::pull_if(&path.clone(), || {
                let local = crate::source_control::status(&env, &path, false);
                local.is_repo
                    && local.local.ref_name == expected
                    && local.local.is_default_ref
                    && local.has_upstream
                    && local.ahead == 0
                    && local.behind > 0
                    && !local.local.has_working_tree_changes
            })
            .map_err(|e| e.0)
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
        match pulled {
            Ok(Some(_)) => {
                // The local read has no remote half: keep what the remote read found.
                let mut fresh = self.local_status(cwd.to_path_buf()).await;
                fresh.pr = status.pr;
                fresh.forge = status.forge;
                fresh
            }
            Ok(None) => status,
            Err(e) => {
                tracing::info!(error = %e, cwd = %cwd.display(), "auto pull did not fast-forward");
                status
            }
        }
    }
}
