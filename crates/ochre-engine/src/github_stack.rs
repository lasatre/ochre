//! Rebasing a GitHub stack (T3's `runGitHubStackAction` `update-branch` path and
//! `githubStackRebase.ts`): GitHub has no stack-rebase API, so each layer is replayed onto the
//! one below in a scratch clone and pushed with a lease. Merges and auto-merge are
//! [`Gh::merge_stack`](crate::github_pr).

use std::collections::BTreeSet;
use std::path::Path;

use ochre_git::{CascadeLayer, vcs};
use serde_json::json;

use crate::github::{Gh, PrState};

const CHANGED: &str = "The stack changed. Refresh it before trying again.";
const UNSUPPORTED: &str = "This operation is not supported for this stack.";
const NO_ACCESS: &str = "You cannot update every branch in this stack. Check write access and fork maintainer permissions before retrying.";

impl Gh {
    /// Rebases every open layer of the stack `number` is the top of. `pinned` is the open
    /// layers' heads the reader was shown; `scratch` is an empty folder for the clone and
    /// `remote_url` where it fetches and pushes. Returns how many layers were handled.
    #[allow(clippy::too_many_arguments)]
    pub fn rebase_stack(
        &self,
        host: &str,
        repo: &str,
        number: u64,
        stack_number: u64,
        pinned: &[(u64, String)],
        remote_url: &str,
        scratch: &Path,
    ) -> Result<usize, String> {
        let Some(stack) = self.stack_of(host, repo, number)? else {
            return Err(CHANGED.into());
        };
        let Some(index) = stack.layers.iter().position(|l| l.number == number) else {
            return Err(CHANGED.into());
        };
        if stack.number != stack_number || index != stack.layers.len() - 1 {
            return Err(CHANGED.into());
        }
        let open: Vec<_> = stack
            .layers
            .iter()
            .filter(|l| l.state != PrState::Merged)
            .collect();
        let mut seen = BTreeSet::new();
        let pinned_ok = pinned.len() == open.len()
            && pinned.iter().all(|(n, _)| seen.insert(*n))
            && open.iter().all(|l| {
                l.head_sha
                    .as_ref()
                    .is_some_and(|sha| pinned.iter().any(|(n, h)| *n == l.number && h == sha))
            });
        if !pinned_ok {
            return Err(CHANGED.into());
        }
        if open.is_empty() || open.iter().any(|l| l.state != PrState::Open) {
            return Err(UNSUPPORTED.into());
        }
        let (owner, name) = repo
            .split_once('/')
            .ok_or("The repository name is not owner/name.")?;
        for layer in &open {
            let answer = self.graphql(
                host,
                "query PullRequestBranchAccess($owner: String!, $name: String!, $number: Int!) { repository(owner: $owner, name: $name) { pullRequest(number: $number) { maintainerCanModify headRepository { viewerPermission } } } }",
                json!({ "owner": owner, "name": name, "number": layer.number }),
            )?;
            let pr = &answer["repository"]["pullRequest"];
            let can_write = matches!(
                pr["headRepository"]["viewerPermission"].as_str(),
                Some("WRITE" | "MAINTAIN" | "ADMIN")
            );
            if pr["headRepository"].is_null() || (pr["maintainerCanModify"] != true && !can_write) {
                return Err(NO_ACCESS.into());
            }
        }
        let first = open[0].number;
        let merged_head = stack
            .layers
            .iter()
            .position(|l| l.number == first)
            .and_then(|i| i.checked_sub(1))
            .and_then(|i| stack.layers[i].head_sha.clone());
        let layers: Vec<CascadeLayer> = open
            .iter()
            .map(|l| CascadeLayer {
                number: l.number,
                head_branch: l.head_branch.clone(),
                head_sha: l.head_sha.clone().unwrap_or_default(),
            })
            .collect();
        vcs::cascade_rebase(
            scratch,
            remote_url,
            &stack.base,
            &layers,
            merged_head.as_deref(),
        )
        .map_err(|e| e.to_string())
    }
}
