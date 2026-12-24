//! The pull request page's operations on the facade: the list over the projects' repositories,
//! the detail with its activity and diff, viewed marks, the branch actions and the checkout.
//! Reviews, comments, merges and edits go through the agent tools' operations
//! ([`crate::pull_requests`]), so the page and the agents act the same way.

use std::collections::BTreeMap;
use std::path::PathBuf;

use ochre_core::ProjectId;
use ochre_git::vcs;

pub use ochre_wire::pr_page_ops::{
    Checkout, CheckoutMode, PAGE_SIZE, PageAction, PageDiff, PageList, PageListInput, PageProject,
    PageRef, QuickAction, check_counts, local_branch_name,
};

use crate::forge::{Forge, ViewedFiles};
use crate::github_page::{Activity, Detail, SearchInput};
use crate::pr_page::{ListEntry, matches_filters, rank_matches};
use crate::pr_watch::TargetInput;
use crate::pull_requests::{MergeArgs, PrScope, RespondArgs, ReviewArgs, ReviewLine, UpdateArgs};

use super::Ochre;

/// A pull request's web address; which host it is on comes from the engine's host rules.
pub trait PageRefUrl {
    fn url(&self) -> String;
}

impl PageRefUrl for PageRef {
    fn url(&self) -> String {
        let kind =
            crate::forge::kind_of_host(&self.host).unwrap_or(crate::forge::ForgeKind::GitHub);
        crate::pr_watch::change_request_url(kind, &self.host, &self.repository, self.number)
    }
}

/// The most pages of a pull request's diff the page reads before it says the rest is not shown.
const DIFF_PAGES: usize = 10;

fn blocking_error(e: tokio::task::JoinError) -> String {
    e.to_string()
}

impl Ochre {
    /// The projects whose repository is on GitHub, in project order.
    pub fn pr_page_projects(&self) -> Vec<PageProject> {
        let projects: Vec<(ProjectId, String, String, bool)> = self.read(|s| {
            s.projects
                .values()
                .map(|p| {
                    (
                        p.id.clone(),
                        p.name.clone(),
                        p.root.clone(),
                        p.archived_at.is_some(),
                    )
                })
                .collect()
        });
        let mut out = vec![];
        for (id, name, root, archived) in projects {
            if archived {
                continue;
            }
            let root = PathBuf::from(root);
            if let Some(target) = self.forge_env(&root).target(&root) {
                let (host, repository, kind) = (target.host, target.repo, target.kind);
                out.push(PageProject {
                    project_id: id,
                    kind,
                    title: name,
                    host,
                    repository,
                    root,
                });
            }
        }
        out
    }

    /// The forge a page read for a pull request on `host` goes through, run from `root`.
    fn page_forge(&self, root: PathBuf, host: &str) -> std::sync::Arc<dyn Forge> {
        self.forge_in(Some(root.to_string_lossy().into_owned()), host)
    }

    /// The folder `gh` runs in for a pull request: its project's, else any project on its host.
    /// The host must be one a project is on (or a public one): the CLIs sign what they send, and
    /// some take a token from the environment for whatever host they are told.
    pub(crate) fn page_root(&self, r: &PageRef) -> Result<PathBuf, String> {
        if let Some(root) = self.workspace_root(None, Some(&r.project_id)) {
            // Hosts found once: finding one runs git in the projects.
            static KNOWN: std::sync::RwLock<Vec<String>> = std::sync::RwLock::new(Vec::new());
            let is = |host: &str| r.host.eq_ignore_ascii_case(host);
            let seen = || {
                let known = KNOWN.read().unwrap_or_else(|e| e.into_inner());
                known.iter().any(|host| is(host))
            };
            if ["github.com", "gitlab.com"].into_iter().any(is) || seen() {
                return Ok(root);
            }
            let own = self.forge_env(&root).target(&root);
            if own.is_some_and(|t| is(&t.host))
                || self.pr_page_projects().iter().any(|p| is(&p.host))
            {
                let mut known = KNOWN.write().unwrap_or_else(|e| e.into_inner());
                known.push(r.host.clone());
                return Ok(root);
            }
        }
        self.pr_page_projects()
            .into_iter()
            .find(|p| p.host.eq_ignore_ascii_case(&r.host))
            .map(|p| p.root)
            .ok_or_else(|| "No project on this host can read this pull request.".to_owned())
    }

    fn page_scope(&self, r: &PageRef) -> Result<PrScope, String> {
        Ok(PrScope {
            cwd: self.page_root(r)?,
            thread: None,
        })
    }

    fn page_target(r: &PageRef) -> TargetInput {
        TargetInput {
            url: None,
            repository: Some(r.repository.clone()),
            number: Some(r.number),
            host: Some(r.host.clone()),
        }
    }

    /// The page's list: every project's repository on GitHub (or the one the scope names),
    /// one search per host (T3's `pullRequests.list`).
    pub async fn pr_page_list(&self, input: PageListInput) -> Result<PageList, String> {
        let me = self.clone();
        let (projects, hosts) = {
            let me = me.clone();
            tokio::task::spawn_blocking(move || {
                let projects = me.pr_page_projects();
                let mut hosts: Vec<String> = projects.iter().map(|p| p.host.clone()).collect();
                hosts.sort();
                hosts.dedup();
                (projects, hosts)
            })
            .await
            .map_err(blocking_error)?
        };
        if projects.is_empty() {
            return Ok(PageList {
                no_projects: true,
                ..Default::default()
            });
        }
        let in_scope: Vec<PageProject> = projects
            .iter()
            .filter(|p| {
                input
                    .project_id
                    .as_deref()
                    .is_none_or(|id| p.project_id.as_str() == id)
                    && input
                        .host
                        .as_deref()
                        .is_none_or(|h| p.host.eq_ignore_ascii_case(h))
            })
            .cloned()
            .collect();
        let mut by_host: BTreeMap<String, Vec<PageProject>> = BTreeMap::new();
        for p in in_scope {
            by_host.entry(p.host.clone()).or_default().push(p);
        }
        let jobs = by_host.into_iter().map(|(host, projects)| {
            let (me, input) = (me.clone(), input.clone());
            tokio::task::spawn_blocking(move || me.page_list_host(&host, &projects, &input))
        });
        let mut out = PageList {
            hosts,
            kinds: projects.iter().map(|p| (p.host.clone(), p.kind)).collect(),
            ..Default::default()
        };
        for job in jobs.collect::<Vec<_>>() {
            let (host, result) = job.await.map_err(blocking_error)?;
            match result {
                Ok((viewer, entries, next, truncated)) => {
                    out.viewers.insert(host.clone(), viewer);
                    out.truncated |= truncated;
                    if let Some(next) = next {
                        out.next_cursors.insert(host, next);
                    }
                    out.entries.extend(entries);
                }
                Err(message) => out.errors.push((host, message)),
            }
        }
        out.entries = rank_matches(out.entries, &input.text);
        Ok(out)
    }

    #[allow(clippy::type_complexity)]
    fn page_list_host(
        &self,
        host: &str,
        projects: &[PageProject],
        input: &PageListInput,
    ) -> (
        String,
        Result<(String, Vec<ListEntry>, Option<String>, bool), String>,
    ) {
        let run = || -> Result<(String, Vec<ListEntry>, Option<String>, bool), String> {
            let gh = self.page_forge(projects[0].root.clone(), host);
            let viewer = gh.login(host)?;
            let repos: Vec<String> = projects.iter().map(|p| p.repository.clone()).collect();
            let out = gh.page_search(
                host,
                &SearchInput {
                    repos: &repos,
                    state: input.state,
                    involvement: input.involvement,
                    text: &input.text,
                    filters: &input.filters,
                    viewer: &viewer,
                    first: input.limit.unwrap_or(PAGE_SIZE),
                    after: input.cursors.get(host).map(String::as_str),
                },
            )?;
            let entries = out
                .entries
                .into_iter()
                .filter(|e| matches_filters(e, &input.filters, Some(&viewer)))
                .filter_map(|mut e| {
                    let project = projects
                        .iter()
                        .find(|p| p.repository.eq_ignore_ascii_case(&e.repository))?;
                    e.project_id = project.project_id.to_string();
                    e.project_title = project.title.clone();
                    Some(e)
                })
                .collect();
            Ok((viewer, entries, out.next_cursor, out.truncated))
        };
        (host.to_owned(), run())
    }

    async fn page_job<T: Send + 'static>(
        &self,
        r: &PageRef,
        job: impl FnOnce(&dyn Forge) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let gh = self.page_forge(self.page_root(r)?, &r.host);
        tokio::task::spawn_blocking(move || job(&*gh))
            .await
            .map_err(blocking_error)?
    }

    /// The detail the page's header, Summary and actions read.
    pub async fn pr_page_detail(&self, r: &PageRef) -> Result<Detail, String> {
        let r = r.clone();
        self.page_job(&r.clone(), move |gh| {
            gh.page_detail(&r.host, &r.repository, r.number)
        })
        .await
    }

    /// The comments, review threads and commits (Summary conversation and Timeline).
    pub async fn pr_page_activity(&self, r: &PageRef) -> Result<Activity, String> {
        let r = r.clone();
        self.page_job(&r.clone(), move |gh| {
            gh.page_activity(&r.host, &r.repository, r.number)
        })
        .await
    }

    /// The diff, read page by page up to what the page shows.
    pub async fn pr_page_diff(&self, r: &PageRef) -> Result<PageDiff, String> {
        self.pr_page_diff_from(r, None).await
    }

    /// The diff from `cursor` on (T3's "Load more files"): up to [`DIFF_PAGES`] more pages.
    pub async fn pr_page_diff_from(
        &self,
        r: &PageRef,
        from: Option<String>,
    ) -> Result<PageDiff, String> {
        let r = r.clone();
        self.page_job(&r.clone(), move |gh| {
            let mut out = PageDiff::default();
            let mut cursor: Option<String> = from;
            for _ in 0..DIFF_PAGES {
                let page = gh.pr_diff(&r.host, &r.repository, r.number, cursor.as_deref())?;
                out.patch.push_str(&page.patch);
                match page.next_cursor {
                    Some(next) => cursor = Some(next),
                    None => return Ok(out),
                }
            }
            out.more = cursor.is_some();
            out.next_cursor = cursor;
            Ok(out)
        })
        .await
    }

    /// The viewed marks: path to `VIEWED`, `UNVIEWED` or `DISMISSED`. GitHub keeps them on the
    /// pull request; a host with none (GitLab) has them kept here, by each file's diff.
    pub async fn pr_page_files_viewed(
        &self,
        r: &PageRef,
    ) -> Result<BTreeMap<String, String>, String> {
        let (r, home) = (r.clone(), self.config_home());
        self.page_job(&r.clone(), move |gh| {
            if gh.capabilities().viewed_files == ViewedFiles::Host {
                return gh.files_viewed(&r.host, &r.repository, r.number);
            }
            let patch = gh.pr_diff(&r.host, &r.repository, r.number, None)?.patch;
            Ok(crate::forge::viewed::marks(
                &home,
                &r.host,
                &r.repository,
                r.number,
                &patch,
            ))
        })
        .await
    }

    /// The artifacts of the commit on screen (T3's `pullRequests.artifacts`).
    pub async fn pr_page_artifacts(
        &self,
        p: ochre_wire::github_page::ArtifactsParams,
    ) -> Result<ochre_wire::github_page::ArtifactPage, String> {
        self.page_job(&p.target.clone(), move |gh| {
            let r = &p.target;
            let read = gh.artifacts(
                &r.host,
                &r.repository,
                r.number,
                p.page.max(1),
                p.head_sha.as_deref(),
            )?;
            Ok(read.page(p.html.as_ref().map(|(n, at)| (*n, at.as_str()))))
        })
        .await
    }

    pub async fn pr_page_set_viewed(
        &self,
        r: &PageRef,
        path: &str,
        viewed: bool,
    ) -> Result<(), String> {
        let (r, path, home) = (r.clone(), path.to_owned(), self.config_home());
        self.page_job(&r.clone(), move |gh| {
            if gh.capabilities().viewed_files == ViewedFiles::Host {
                return gh.set_file_viewed(&r.host, &r.repository, r.number, &path, viewed);
            }
            let patch = gh.pr_diff(&r.host, &r.repository, r.number, None)?.patch;
            crate::forge::viewed::set(
                &home,
                &r.host,
                &r.repository,
                r.number,
                &path,
                viewed,
                &patch,
            )
        })
        .await
    }

    /// A branch action of the detail.
    pub async fn pr_page_act(&self, r: &PageRef, action: PageAction) -> Result<(), String> {
        let (target, scope) = (Self::page_target(r), self.page_scope(r)?);
        match action {
            PageAction::Ready | PageAction::Draft => self
                .pr_update(
                    &scope,
                    &target,
                    &UpdateArgs {
                        ready: Some(action == PageAction::Ready),
                        ..Default::default()
                    },
                )
                .await
                .map(drop),
            PageAction::Close | PageAction::Reopen => self
                .pr_update(
                    &scope,
                    &target,
                    &UpdateArgs {
                        state: Some(
                            if action == PageAction::Close {
                                "closed"
                            } else {
                                "open"
                            }
                            .into(),
                        ),
                        ..Default::default()
                    },
                )
                .await
                .map(drop),
            PageAction::DisableAutoMerge => {
                let r = r.clone();
                self.page_job(&r.clone(), move |gh| {
                    gh.disable_auto_merge(&r.host, &r.repository, r.number)
                })
                .await
            }
            PageAction::UpdateBranch {
                rebase,
                expected_head,
            } => {
                let r = r.clone();
                self.page_job(&r.clone(), move |gh| {
                    gh.update_branch(&r.host, &r.repository, r.number, &expected_head, rebase)
                })
                .await
            }
            PageAction::DeleteBranch => {
                let r = r.clone();
                self.page_job(&r.clone(), move |gh| {
                    gh.delete_branch(&r.host, &r.repository, r.number)
                })
                .await
            }
            PageAction::Revert => {
                let r = r.clone();
                self.page_job(&r.clone(), move |gh| {
                    gh.revert_pull_request(&r.host, &r.repository, r.number)
                })
                .await
            }
            PageAction::ApproveWorkflows { expected_head } => {
                let r = r.clone();
                self.page_job(&r.clone(), move |gh| {
                    gh.approve_workflows(&r.host, &r.repository, r.number, &expected_head)
                        .map(drop)
                })
                .await
            }
        }
    }

    /// A list row's quick action (T3's `PullRequestSpeedActions`): close, reopen and ready
    /// act at once; merge reads the pull request first for its head and an allowed method.
    pub async fn pr_page_quick(&self, r: &PageRef, action: QuickAction) -> Result<(), String> {
        match action {
            QuickAction::Close => self.pr_page_act(r, PageAction::Close).await,
            QuickAction::Reopen => self.pr_page_act(r, PageAction::Reopen).await,
            QuickAction::Ready => self.pr_page_act(r, PageAction::Ready).await,
            QuickAction::Merge => {
                let detail = self.pr_page_detail(r).await?;
                if detail.stack.is_some() {
                    return Err("Open this pull request to merge its stack.".into());
                }
                let m = &detail.merge_methods;
                let method = [
                    ("merge", m.merge),
                    ("squash", m.squash),
                    ("rebase", m.rebase),
                ]
                .into_iter()
                .find_map(|(name, ok)| ok.then_some(name))
                .ok_or("No merge method is available for this repository.")?;
                let head = detail
                    .head_sha
                    .ok_or("This host did not report the pull request's head commit.")?;
                self.pr_page_merge(r, &head, method, false, false).await
            }
        }
    }

    /// Merges, arms auto-merge, or merges the stack too (`pull_request_merge`).
    pub async fn pr_page_merge(
        &self,
        r: &PageRef,
        expected_head: &str,
        method: &str,
        auto: bool,
        stack: bool,
    ) -> Result<(), String> {
        let scope = self.page_scope(r)?;
        self.pr_merge(
            &scope,
            &Self::page_target(r),
            &MergeArgs {
                expected_head_sha: expected_head.to_owned(),
                method: Some(method.to_owned()),
                auto,
                stack,
            },
        )
        .await
        .map(drop)
    }

    /// "Rebase stack": every open layer replayed onto the one below, bottom to top, and pushed.
    /// `pinned` is each open layer's head as the reader saw it. Returns the layers handled.
    pub async fn pr_page_rebase_stack(
        &self,
        r: &PageRef,
        stack_number: u64,
        pinned: Vec<(u64, String)>,
    ) -> Result<usize, String> {
        let root = self.page_root(r)?;
        let scratch = self
            .inner
            .config
            .home
            .join("stack-rebase")
            .join(uuid::Uuid::now_v7().to_string());
        let gh = self.page_forge(root.clone(), &r.host);
        let r = r.clone();
        let dir = scratch.clone();
        let out = tokio::task::spawn_blocking(move || {
            let remote = vcs::remote_for_repo(&root, &r.host, &r.repository)
                .map_err(|e| e.to_string())?
                .ok_or(
                    "This project's checkout has no remote for the pull request's repository.",
                )?;
            let url = vcs::remote_url(&root, &remote).map_err(|e| e.to_string())?;
            gh.rebase_stack(
                &r.host,
                &r.repository,
                r.number,
                stack_number,
                &pinned,
                &url,
                &dir,
            )
        })
        .await
        .map_err(blocking_error)?;
        let _ = std::fs::remove_dir_all(&scratch);
        out
    }

    /// A comment on the pull request, or a reply to a thread.
    pub async fn pr_page_comment(
        &self,
        r: &PageRef,
        body: &str,
        thread: Option<&str>,
    ) -> Result<(), String> {
        let scope = self.page_scope(r)?;
        self.pr_respond(
            &scope,
            &Self::page_target(r),
            &RespondArgs {
                review_thread_id: thread.map(str::to_owned),
                body: Some(body.to_owned()),
                resolved: None,
            },
        )
        .await
        .map(drop)
    }

    /// Resolves or reopens a review thread.
    pub async fn pr_page_resolve_thread(
        &self,
        r: &PageRef,
        thread: &str,
        resolved: bool,
    ) -> Result<(), String> {
        let scope = self.page_scope(r)?;
        self.pr_respond(
            &scope,
            &Self::page_target(r),
            &RespondArgs {
                review_thread_id: Some(thread.to_owned()),
                body: None,
                resolved: Some(resolved),
            },
        )
        .await
        .map(drop)
    }

    /// A review: the verdict, a summary and the line comments, pinned to the head the reviewer
    /// saw.
    pub async fn pr_page_review(
        &self,
        r: &PageRef,
        verdict: &str,
        body: &str,
        comments: Vec<ReviewLine>,
        expected_head: Option<String>,
    ) -> Result<(), String> {
        let scope = self.page_scope(r)?;
        self.pr_review(
            &scope,
            &Self::page_target(r),
            &ReviewArgs {
                verdict: verdict.to_owned(),
                expected_head_sha: expected_head,
                body: (!body.trim().is_empty()).then(|| body.to_owned()),
                comments,
            },
        )
        .await
        .map(drop)
    }

    /// Title and description edits.
    pub async fn pr_page_edit(
        &self,
        r: &PageRef,
        title: Option<String>,
        body: Option<String>,
    ) -> Result<(), String> {
        let scope = self.page_scope(r)?;
        self.pr_update(
            &scope,
            &Self::page_target(r),
            &UpdateArgs {
                title,
                body,
                ..Default::default()
            },
        )
        .await
        .map(drop)
    }

    /// Labels and reviewers.
    pub async fn pr_page_set_labels(
        &self,
        r: &PageRef,
        add: Vec<String>,
        remove: Vec<String>,
    ) -> Result<(), String> {
        let scope = self.page_scope(r)?;
        self.pr_update(
            &scope,
            &Self::page_target(r),
            &UpdateArgs {
                add_labels: (!add.is_empty()).then_some(add),
                remove_labels: (!remove.is_empty()).then_some(remove),
                ..Default::default()
            },
        )
        .await
        .map(drop)
    }

    /// The author picker's host search: people of the first project's repository on `host`
    /// whose login or name matches `text`.
    pub async fn pr_page_author_search(
        &self,
        host: &str,
        project_id: Option<&str>,
        text: &str,
    ) -> Result<Vec<String>, String> {
        let projects = self.pr_page_projects();
        let project = projects
            .iter()
            .find(|p| {
                p.host.eq_ignore_ascii_case(host)
                    && project_id.is_none_or(|id| p.project_id.as_str() == id)
            })
            .ok_or("No project on this host can search it.")?;
        let (gh, host, repo, text) = (
            self.page_forge(project.root.clone(), &project.host),
            project.host.clone(),
            project.repository.clone(),
            text.to_owned(),
        );
        tokio::task::spawn_blocking(move || gh.author_candidates(&host, &repo, &text))
            .await
            .map_err(blocking_error)?
    }

    /// The reactions on the description (`None`) and each named comment.
    pub async fn pr_page_reactions(
        &self,
        r: &PageRef,
        subjects: Vec<Option<String>>,
    ) -> Result<Vec<(Option<String>, Vec<crate::github_pr::Reaction>)>, String> {
        let r = r.clone();
        self.page_job(&r.clone(), move |gh| {
            let viewer = gh.login(&r.host)?;
            subjects
                .into_iter()
                .map(|s| {
                    let found =
                        gh.reactions(&r.host, &r.repository, r.number, s.as_deref(), &viewer);
                    // A comment that cannot be read reads as having none.
                    Ok((s, found.unwrap_or_default()))
                })
                .collect()
        })
        .await
    }

    /// Reacts to the description (`None`) or a comment, or withdraws the reaction.
    pub async fn pr_page_react(
        &self,
        r: &PageRef,
        subject: Option<String>,
        content: &str,
        on: bool,
    ) -> Result<(), String> {
        let (r, content) = (r.clone(), content.to_owned());
        self.page_job(&r.clone(), move |gh| {
            let viewer = gh.login(&r.host)?;
            gh.set_reaction(
                &r.host,
                &r.repository,
                r.number,
                subject.as_deref(),
                &content,
                on,
                &viewer,
            )
        })
        .await
    }

    /// The repository's labels.
    pub async fn pr_page_repo_labels(
        &self,
        r: &PageRef,
    ) -> Result<Vec<(String, Option<String>)>, String> {
        let r = r.clone();
        self.page_job(&r.clone(), move |gh| gh.repo_labels(&r.host, &r.repository))
            .await
    }

    /// People a review can be requested from.
    pub async fn pr_page_reviewer_candidates(&self, r: &PageRef) -> Result<Vec<String>, String> {
        let r = r.clone();
        self.page_job(&r.clone(), move |gh| {
            gh.reviewer_candidates(&r.host, &r.repository)
        })
        .await
    }

    /// Requests reviews from `add` and withdraws them from `remove`.
    pub async fn pr_page_set_reviewers(
        &self,
        r: &PageRef,
        add: Vec<String>,
        remove: Vec<String>,
    ) -> Result<(), String> {
        let scope = self.page_scope(r)?;
        if !add.is_empty() {
            self.pr_update(
                &scope,
                &Self::page_target(r),
                &UpdateArgs {
                    request_reviewers: Some(add),
                    ..Default::default()
                },
            )
            .await?;
        }
        if !remove.is_empty() {
            let r = r.clone();
            self.page_job(&r.clone(), move |gh| {
                gh.remove_reviewers(&r.host, &r.repository, r.number, &remove)
            })
            .await?;
        }
        Ok(())
    }

    /// "Allow edits from maintainers".
    pub async fn pr_page_set_maintainer_edits(
        &self,
        r: &PageRef,
        allow: bool,
    ) -> Result<(), String> {
        let r = r.clone();
        self.page_job(&r.clone(), move |gh| {
            gh.set_maintainer_edits(&r.host, &r.repository, r.number, allow)
        })
        .await
    }

    /// T3's `preparePullRequestThread`: the pull request's head as a local branch, either in a
    /// worktree of its own or in the project's checkout.
    pub async fn pr_page_checkout(
        &self,
        r: &PageRef,
        mode: CheckoutMode,
    ) -> Result<Checkout, String> {
        let detail = self.pr_page_detail(r).await?;
        let root = self.page_root(r)?;
        let worktrees_dir = self
            .settings()
            .worktrees_dir
            .unwrap_or_else(|| self.inner.config.home.join("worktrees"));
        let number = r.number;
        // Unknown means the fork was deleted: its branch is not this repository's.
        let same_repository = detail
            .head_repository
            .as_deref()
            .is_some_and(|h| h.eq_ignore_ascii_case(&r.repository));
        let mut branch = local_branch_name(&detail.head_branch, same_repository, number);
        let refspec = detail.forge.fetch_refspec(number, &detail.head_branch);
        let (host, repository) = (r.host.clone(), r.repository.clone());
        let ochre = self.clone();
        tokio::task::spawn_blocking(move || {
            let named = vcs::remote_for_repo(&root, &host, &repository).map_err(|e| e.0)?;
            let is_named = named.is_some();
            let remote = match named {
                Some(remote) => remote,
                None => vcs::primary_remote(&root)
                    .map_err(|e| e.0)?
                    .ok_or("This project has no remote to fetch the pull request from.")?,
            };
            if mode == CheckoutMode::Local && vcs::has_tracked_changes(&root).map_err(|e| e.0)? {
                return Err(format!(
                    "This repository has uncommitted changes. Commit or stash them before checking out pull request #{number} here, or check it out in its own folder."
                ));
            }
            let sha = vcs::fetch_change_request_head(&root, &remote, number, &refspec)
                .map_err(|e| e.0)?;
            // A renamed repository, or another one, whose request of this number is another too.
            if !is_named && detail.head_sha.as_deref() != Some(&sha) {
                return Err(format!(
                    "This project has no remote for {repository}. Add one to check out pull request #{number}."
                ));
            }
            match mode {
                CheckoutMode::Local => {
                    ochre.assert_checkout_idle(&root)?;
                    vcs::checkout_branch_at(&root, &branch, &sha).map_err(|e| e.0)?;
                    Ok(Checkout {
                        branch,
                        worktree: None,
                    })
                }
                CheckoutMode::Worktree => {
                    let text = |e: ochre_git::WorktreeError| e.to_string();
                    let worktrees = ochre_git::list_worktrees(&root).map_err(text)?;
                    let held = |branch: &str| {
                        let mut all = worktrees.iter();
                        all.find(|w| w.branch.as_deref() == Some(branch))
                            .map(|w| w.path.clone())
                    };
                    let mut existing = held(&branch);
                    let mut taken = vcs::local_branch_exists(&root, &branch).map_err(|e| e.0)?;
                    if existing.is_none() && taken {
                        // By work that is not in a worktree.
                        branch = format!("pr-{number}-{branch}");
                        existing = held(&branch);
                        taken = vcs::local_branch_exists(&root, &branch).map_err(|e| e.0)?;
                    }
                    let path = match existing {
                        Some(path) => {
                            if !ochre_git::is_linked_worktree_of(&root, &path).map_err(text)? {
                                return Err("This PR branch is already checked out in the main repo. Use Local, or switch the main repo off that branch before creating a worktree thread.".into());
                            }
                            Some(path)
                        }
                        // Cleanup removes a worktree and keeps its branch.
                        None if taken => {
                            let path = ochre_git::worktree_path(&root, &worktrees_dir, &branch)
                                .map_err(text)?;
                            ochre_git::add_worktree_at(&root, &path, &branch, None)
                                .map_err(text)?;
                            Some(path)
                        }
                        None => None,
                    };
                    if let Some(path) = path {
                        // It can be from before the last push.
                        if ochre.assert_checkout_idle(&path).is_ok() {
                            let _ = vcs::follow(&path, &sha);
                        }
                        return Ok(Checkout {
                            branch,
                            worktree: Some(path.to_string_lossy().into_owned()),
                        });
                    }
                    let made = ochre_git::create_worktree(&root, &worktrees_dir, &sha, Some(&branch))
                        .map_err(|e| e.to_string())?;
                    Ok(Checkout {
                        branch: made.branch,
                        worktree: Some(made.path.to_string_lossy().into_owned()),
                    })
                }
            }
        })
        .await
        .map_err(blocking_error)?
    }
}
