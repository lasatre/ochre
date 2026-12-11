//! T3's project `autoPull` (`VcsStatusBroadcaster`, `VcsAutoPullPolicy`): after a remote status
//! read finds a branch that is only behind its upstream, with nothing uncommitted, the branch is
//! fast-forwarded. Off unless a project asks for it, because it moves the checkout.

use std::path::Path;

use crate::Ochre;
use crate::source_control::VcsStatus;

impl Ochre {
    /// Whether any project working in `cwd` (its folder, or the folder of one of its threads)
    /// has auto pull on.
    fn auto_pull_enabled(&self, cwd: &Path) -> bool {
        let projects: Vec<_> = self.read(|s| {
            s.projects
                .values()
                .filter(|p| {
                    Path::new(&p.root) == cwd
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
            && status.local.ref_name.is_some()
            && self.auto_pull_enabled(cwd);
        if !due {
            return status;
        }
        match self.vcs_pull(cwd.to_path_buf()).await {
            Ok(_) => {
                // The local read has no remote half: keep what the remote read found.
                let mut fresh = self.local_status(cwd.to_path_buf()).await;
                fresh.pr = status.pr;
                fresh.github = status.github;
                fresh
            }
            Err(e) => {
                tracing::info!(error = %e, cwd = %cwd.display(), "auto pull did not fast-forward");
                status
            }
        }
    }
}
