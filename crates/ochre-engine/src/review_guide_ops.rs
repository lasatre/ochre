//! Review guides on the facade (T3's `PullRequestReviewGuideService`): the stored guide and run
//! state of a pull request, and starting a run. A run reads the pull request in a temporary
//! checkout with a reading agent (Claude Code), then stores the cleaned-up tour; a guide is
//! stale when the pull request's head moved after it was written.

use std::path::PathBuf;
use std::time::Duration;

use ochre_core::ProviderKind;
use ochre_git::vcs;

use crate::github_page::Detail;
use crate::pr_page_ops::PageRef;
use crate::review_guide::{
    Change, Guide, GuideResult, PromptInput, PromptLayer, Run, build_prompt, normalize,
    output_schema, parse_change, parse_generated, settled_review_summary,
};

use super::Ochre;

/// How long a reading agent may take; T3 lets a guide run for minutes.
const RUN_TIMEOUT: Duration = Duration::from_secs(20 * 60);

const NOT_READY_CODEX: &str = "Codex is the review guide model but is not enabled. Enable Codex in Settings \u{2192} Providers, or pick another review guide model in Settings \u{2192} Commits & pull requests.";
const NOT_READY: &str = "Review guides need a coding agent that can read the checkout. None is ready. Pick Claude Code as the review guide model in Settings → Commits & pull requests.";

fn now_iso() -> String {
    crate::github_pr::iso(chrono::Utc::now().timestamp_millis())
}

fn layer_state(state: crate::github::PrState) -> &'static str {
    match state {
        crate::github::PrState::Open => "open",
        crate::github::PrState::Closed => "closed",
        crate::github::PrState::Merged => "merged",
    }
}

impl Ochre {
    /// Where a pull request's guide is kept.
    fn guide_path(&self, r: &PageRef) -> PathBuf {
        let mut path = self.inner.config.home.join("review-guides");
        path.push(r.host.to_ascii_lowercase());
        for part in r.repository.to_ascii_lowercase().split('/') {
            path.push(part);
        }
        path.push(format!("{}.json", r.number));
        path
    }

    fn guide_read_stored(&self, r: &PageRef) -> Option<Guide> {
        let text = std::fs::read_to_string(self.guide_path(r)).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn guide_run_of(&self, r: &PageRef) -> Option<Run> {
        self.inner
            .guide_runs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&r.key())
            .cloned()
    }

    /// Whether guides are turned on (T3's `reviewGuidesEnabled`).
    pub fn review_guides_enabled(&self) -> bool {
        self.settings().source_control.review_guides_enabled
    }

    /// The stored guide, the run in flight or failed, and the head the pull request has now.
    pub async fn guide_get(&self, r: &PageRef) -> Result<GuideResult, String> {
        // The run first: a run that is gone has stored its guide already.
        let run = self.guide_run_of(r);
        let stored = {
            let (me, r) = (self.clone(), r.clone());
            tokio::task::spawn_blocking(move || me.guide_read_stored(&r))
                .await
                .map_err(|e| e.to_string())?
        };
        let detail = self.pr_page_detail(r).await?;
        Ok(GuideResult {
            guide: stored,
            run,
            current_head_sha: detail.head_sha,
        })
    }

    /// Starts a run unless one for this head is going; returns what `guide_get` would and
    /// whether a run started.
    pub async fn guide_generate(&self, r: &PageRef) -> Result<(GuideResult, bool), String> {
        if !self.review_guides_enabled() {
            return Err(
                "Review guides are off. Turn them on in Settings → Commits & pull requests.".into(),
            );
        }
        let root = self.page_root(r)?;
        let own = crate::pull_requests::default_repo(&self.forge_env(&root), &root).is_some_and(
            |(h, repo)| h.eq_ignore_ascii_case(&r.host) && repo.eq_ignore_ascii_case(&r.repository),
        );
        if !own {
            return Err("Guides are written from this project's checkout, and this pull request is in another repository. Write it from a project that is a checkout of that repository.".into());
        }
        let detail = self.pr_page_detail(r).await?;
        let Some(head) = detail.head_sha.clone() else {
            return Err("This host did not report the pull request's head commit.".into());
        };
        let stored = self.guide_read_stored(r);
        let running = Run::Running {
            head_sha: head.clone(),
            started_at: now_iso(),
        };
        {
            let mut runs = self
                .inner
                .guide_runs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(existing @ Run::Running { head_sha, .. }) = runs.get(&r.key())
                && *head_sha == head
            {
                return Ok((
                    GuideResult {
                        guide: stored,
                        run: Some(existing.clone()),
                        current_head_sha: Some(head),
                    },
                    false,
                ));
            }
            runs.insert(r.key(), running.clone());
        }
        let (me, target, started, current) =
            (self.clone(), r.clone(), running.clone(), head.clone());
        self.inner.runtime.spawn(async move {
            let outcome = me.guide_write(&target, detail, head.clone()).await;
            let mut runs = me
                .inner
                .guide_runs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            // A newer claim owns the entry now; it keeps it.
            if runs.get(&target.key()) != Some(&started) {
                return;
            }
            match outcome {
                Ok(()) => {
                    runs.remove(&target.key());
                }
                Err(detail) => {
                    tracing::warn!(pr = %target.key(), %detail, "review guide failed");
                    runs.insert(
                        target.key(),
                        Run::Failed {
                            head_sha: head,
                            failed_at: now_iso(),
                            detail,
                        },
                    );
                }
            }
        });
        Ok((
            GuideResult {
                guide: stored,
                run: Some(running),
                current_head_sha: Some(current),
            },
            true,
        ))
    }

    /// The agent and model that write guides: the guide model, else the writer model when its
    /// agent can read a checkout (Claude Code, Codex), else Claude's `sonnet`.
    fn guide_model(&self, project: &str) -> (ProviderKind, String) {
        let sc = self.settings().for_project(project).source_control;
        let reads = |k: ProviderKind| matches!(k, ProviderKind::ClaudeCode | ProviderKind::Codex);
        if let Some(model) = sc.review_guide_model {
            let kind = if reads(sc.review_guide_provider) {
                sc.review_guide_provider
            } else {
                ProviderKind::ClaudeCode
            };
            return (kind, model);
        }
        match sc.writer_model {
            Some(model) if reads(sc.writer_provider) => (sc.writer_provider, model),
            _ => (ProviderKind::ClaudeCode, "sonnet".to_owned()),
        }
    }

    async fn guide_write(&self, r: &PageRef, detail: Detail, head: String) -> Result<(), String> {
        let (kind, model) = self.guide_model(&r.project_id.to_string());
        let spec = self.launch_spec(kind);
        if !spec.enabled {
            return Err(if kind == ProviderKind::Codex {
                NOT_READY_CODEX.into()
            } else {
                NOT_READY.into()
            });
        }
        let root = self.page_root(r)?;
        let threads = self
            .pr_page_activity(r)
            .await
            .map(|a| a.threads)
            .unwrap_or_default();
        let settled = settled_review_summary(&threads);
        let (host, repository, number) = (r.host.clone(), r.repository.clone(), r.number);
        let base_branch = detail.base_branch.clone();
        let (forge_kind, head_branch) = (detail.forge, detail.head_branch.clone());
        let merged = detail.state == crate::github::PrState::Merged;
        let scratch = self
            .inner
            .config
            .home
            .join("review-guide-scratch")
            .join(uuid::Uuid::now_v7().to_string());
        let stack: Vec<(u64, String, Option<String>, &'static str)> = detail
            .stack
            .as_ref()
            .map(|s| {
                s.layers
                    .iter()
                    .map(|l| {
                        (
                            l.number,
                            l.head_branch.clone(),
                            l.head_sha.clone(),
                            layer_state(l.state),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let run_id = scratch
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (checkout, layers) = {
            let (root, scratch, head) = (root.clone(), scratch.clone(), head.clone());
            tokio::task::spawn_blocking(move || -> Result<_, String> {
                let remote = vcs::remote_for_repo(&root, &host, &repository)
                    .map_err(|e| e.to_string())?
                    .ok_or("This project's checkout no longer has a remote for the pull request's repository.")?;
                let layers: Vec<PromptLayer> = stack
                    .iter()
                    .map(|(n, branch, sha, state)| PromptLayer {
                        number: *n,
                        title: Some(branch.clone()),
                        head_sha: if *n == number {
                            Some(head.clone())
                        } else {
                            vcs::fetch_change_request_head(&root, &remote, *n, &forge_kind.head_ref(*n))
                                .ok()
                                .or_else(|| sha.clone())
                        },
                        state,
                    })
                    .collect();
                let checkout = vcs::review_checkout(
                    &root,
                    &remote,
                    &base_branch,
                    number,
                    &forge_kind.fetch_refspec(number, &head_branch),
                    &head,
                    &scratch,
                    &run_id,
                    merged,
                )
                .map_err(|e| e.to_string())?;
                Ok((checkout, layers))
            })
            .await
            .map_err(|e| e.to_string())??
        };
        let reading = async {
            let (path, base_commit) = (checkout.path.clone(), checkout.base_commit.clone());
            let change: Change = {
                let (path, base_commit) = (path.clone(), base_commit.clone());
                let (names, patch) =
                    tokio::task::spawn_blocking(move || vcs::review_change(&path, &base_commit))
                        .await
                        .map_err(|e| e.to_string())?
                        .map_err(|e| e.to_string())?;
                parse_change(&names, &patch)
            };
            let prompt = build_prompt(&PromptInput {
                number,
                title: &detail.title,
                description: &detail.body,
                base_branch: &detail.base_branch,
                base_commit: &base_commit,
                settled_review: &settled,
                instructions: &self
                    .settings()
                    .for_project(&r.project_id.to_string())
                    .source_control
                    .review_guide_instructions,
                stack: &layers,
            });
            let generated = if kind == ProviderKind::Codex {
                // The same read-only sandbox serves text generation and investigation.
                crate::textgen::generate_codex(
                    &spec.binary,
                    &spec.env,
                    &path,
                    &prompt,
                    &output_schema(),
                    &model,
                    RUN_TIMEOUT,
                )
                .await
            } else {
                crate::textgen::generate_reading(
                    &spec.binary,
                    &crate::textgen::claude_flags(
                        &self.model_manifest(),
                        &model,
                        &spec.args,
                        &path,
                    ),
                    &spec.env,
                    &path,
                    &prompt,
                    &output_schema(),
                    &model,
                    RUN_TIMEOUT,
                )
                .await
            }
            .map_err(|e| format!("The review guide could not be written: {e}"))?;
            let stops = normalize(parse_generated(&generated)?, &change);
            Ok::<_, String>(stops)
        }
        .await;
        // Removing a worktree is blocking git work.
        let _ = tokio::task::spawn_blocking(move || drop(checkout)).await;
        let guide = Guide {
            head_sha: head,
            generated_at: now_iso(),
            model,
            stops: reading?,
        };
        let path = self.guide_path(r);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let text = serde_json::to_string_pretty(&guide).map_err(|e| e.to_string())?;
        std::fs::write(&path, text).map_err(|e| format!("Could not store the review guide: {e}"))
    }
}
