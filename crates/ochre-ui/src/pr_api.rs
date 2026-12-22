//! The pull request page's reads and actions as the host answers them. Each method is one wire
//! call whose error is the host's message, so the page shows what the forge said.

use ochre_client::Client;
use ochre_wire::github_page::{Activity, Detail};
use ochre_wire::pr_page_ops::{
    ActParams, AuthorSearchParams, Checkout, CheckoutMode, CheckoutParams, CommentParams,
    DiffFromParams, EditParams, LabelsParams, MaintainerEditsParams, MergeParams, PageAction,
    PageDiff, PageList, PageListInput, PageProject, PageRef, PageReviewParams, QuickAction,
    QuickParams, ReactParams, ReactionsParams, RebaseStackParams, ResolveThreadParams,
    ReviewersParams, SetViewedParams,
};
use ochre_wire::pull_requests::ReviewLine;
use ochre_wire::review_guide::GuideResult;
use ochre_wire::{Empty, method};
use std::collections::BTreeMap;

type Reactions = Vec<(Option<String>, Vec<ochre_wire::github_pr::Reaction>)>;

#[derive(Clone)]
pub(crate) struct PrApi {
    pub(crate) client: Client,
}

fn text(e: ochre_client::ClientError) -> String {
    e.message()
}

impl PrApi {
    pub(crate) async fn projects(&self) -> Vec<PageProject> {
        self.client
            .call::<method::PrPageProjects>(Empty {})
            .await
            .map(|p| p.projects)
            .unwrap_or_default()
    }

    pub(crate) async fn list(&self, input: PageListInput) -> Result<PageList, String> {
        self.client
            .call::<method::PrPageList>(input)
            .await
            .map_err(text)
    }

    pub(crate) async fn detail(&self, target: &PageRef) -> Result<Detail, String> {
        self.client
            .call::<method::PrPageDetail>(target.clone())
            .await
            .map_err(text)
    }

    pub(crate) async fn activity(&self, target: &PageRef) -> Result<Activity, String> {
        self.client
            .call::<method::PrPageActivity>(target.clone())
            .await
            .map_err(text)
    }

    pub(crate) async fn diff_from(
        &self,
        target: &PageRef,
        from: Option<String>,
    ) -> Result<PageDiff, String> {
        self.client
            .call::<method::PrPageDiff>(DiffFromParams {
                target: target.clone(),
                from,
            })
            .await
            .map_err(text)
    }

    pub(crate) async fn files_viewed(
        &self,
        target: &PageRef,
    ) -> Result<BTreeMap<String, String>, String> {
        self.client
            .call::<method::PrPageFilesViewed>(target.clone())
            .await
            .map(|v| v.marks)
            .map_err(text)
    }

    pub(crate) async fn artifacts(
        &self,
        target: &PageRef,
        page: u64,
        head_sha: Option<String>,
        html: Option<(u64, String)>,
    ) -> Result<ochre_wire::github_page::ArtifactPage, String> {
        self.client
            .call::<method::PrPageArtifacts>(ochre_wire::github_page::ArtifactsParams {
                target: target.clone(),
                page,
                head_sha,
                html,
            })
            .await
            .map_err(text)
    }

    pub(crate) async fn set_viewed(
        &self,
        target: &PageRef,
        path: &str,
        viewed: bool,
    ) -> Result<(), String> {
        self.client
            .call::<method::PrPageSetViewed>(SetViewedParams {
                target: target.clone(),
                path: path.to_owned(),
                viewed,
            })
            .await
            .map(drop)
            .map_err(text)
    }

    pub(crate) async fn act(&self, target: &PageRef, action: PageAction) -> Result<(), String> {
        self.client
            .call::<method::PrPageAct>(ActParams {
                target: target.clone(),
                action,
            })
            .await
            .map(drop)
            .map_err(text)
    }

    pub(crate) async fn quick(&self, target: &PageRef, action: QuickAction) -> Result<(), String> {
        self.client
            .call::<method::PrPageQuick>(QuickParams {
                target: target.clone(),
                action,
            })
            .await
            .map(drop)
            .map_err(text)
    }

    pub(crate) async fn merge(
        &self,
        target: &PageRef,
        expected_head: &str,
        method: &str,
        auto: bool,
        stack: bool,
    ) -> Result<(), String> {
        self.client
            .call::<method::PrPageMerge>(MergeParams {
                target: target.clone(),
                expected_head: expected_head.to_owned(),
                method: method.to_owned(),
                auto,
                stack,
            })
            .await
            .map(drop)
            .map_err(text)
    }

    pub(crate) async fn rebase_stack(
        &self,
        target: &PageRef,
        stack_number: u64,
        pinned: Vec<(u64, String)>,
    ) -> Result<usize, String> {
        self.client
            .call::<method::PrPageRebaseStack>(RebaseStackParams {
                target: target.clone(),
                stack_number,
                pinned,
            })
            .await
            .map(|r| r.layers)
            .map_err(text)
    }

    pub(crate) async fn comment(
        &self,
        target: &PageRef,
        body: &str,
        thread: Option<&str>,
    ) -> Result<(), String> {
        self.client
            .call::<method::PrPageComment>(CommentParams {
                target: target.clone(),
                body: body.to_owned(),
                thread: thread.map(str::to_owned),
            })
            .await
            .map(drop)
            .map_err(text)
    }

    pub(crate) async fn resolve_thread(
        &self,
        target: &PageRef,
        thread: &str,
        resolved: bool,
    ) -> Result<(), String> {
        self.client
            .call::<method::PrPageResolveThread>(ResolveThreadParams {
                target: target.clone(),
                thread: thread.to_owned(),
                resolved,
            })
            .await
            .map(drop)
            .map_err(text)
    }

    pub(crate) async fn review(
        &self,
        target: &PageRef,
        verdict: &str,
        body: &str,
        comments: Vec<ReviewLine>,
        expected_head: Option<String>,
    ) -> Result<(), String> {
        self.client
            .call::<method::PrPageReview>(PageReviewParams {
                target: target.clone(),
                verdict: verdict.to_owned(),
                body: body.to_owned(),
                comments,
                expected_head,
            })
            .await
            .map(drop)
            .map_err(text)
    }

    pub(crate) async fn edit(
        &self,
        target: &PageRef,
        title: Option<String>,
        body: Option<String>,
    ) -> Result<(), String> {
        self.client
            .call::<method::PrPageEdit>(EditParams {
                target: target.clone(),
                title,
                body,
            })
            .await
            .map(drop)
            .map_err(text)
    }

    pub(crate) async fn set_labels(
        &self,
        target: &PageRef,
        add: Vec<String>,
        remove: Vec<String>,
    ) -> Result<(), String> {
        self.client
            .call::<method::PrPageSetLabels>(LabelsParams {
                target: target.clone(),
                add,
                remove,
            })
            .await
            .map(drop)
            .map_err(text)
    }

    pub(crate) async fn author_search(
        &self,
        host: &str,
        project_id: Option<&str>,
        text_: &str,
    ) -> Result<Vec<String>, String> {
        self.client
            .call::<method::PrPageAuthorSearch>(AuthorSearchParams {
                host: host.to_owned(),
                project_id: project_id.map(str::to_owned),
                text: text_.to_owned(),
            })
            .await
            .map(|p| p.logins)
            .map_err(text)
    }

    pub(crate) async fn reactions(
        &self,
        target: &PageRef,
        subjects: Vec<Option<String>>,
    ) -> Result<Reactions, String> {
        self.client
            .call::<method::PrPageReactions>(ReactionsParams {
                target: target.clone(),
                subjects,
            })
            .await
            .map(|r| r.reactions)
            .map_err(text)
    }

    pub(crate) async fn react(
        &self,
        target: &PageRef,
        subject: Option<String>,
        content: &str,
        on: bool,
    ) -> Result<(), String> {
        self.client
            .call::<method::PrPageReact>(ReactParams {
                target: target.clone(),
                subject,
                content: content.to_owned(),
                on,
            })
            .await
            .map(drop)
            .map_err(text)
    }

    pub(crate) async fn repo_labels(
        &self,
        target: &PageRef,
    ) -> Result<Vec<(String, Option<String>)>, String> {
        self.client
            .call::<method::PrPageRepoLabels>(target.clone())
            .await
            .map(|l| l.labels)
            .map_err(text)
    }

    pub(crate) async fn reviewer_candidates(
        &self,
        target: &PageRef,
    ) -> Result<Vec<String>, String> {
        self.client
            .call::<method::PrPageReviewerCandidates>(target.clone())
            .await
            .map(|p| p.logins)
            .map_err(text)
    }

    pub(crate) async fn set_reviewers(
        &self,
        target: &PageRef,
        add: Vec<String>,
        remove: Vec<String>,
    ) -> Result<(), String> {
        self.client
            .call::<method::PrPageSetReviewers>(ReviewersParams {
                target: target.clone(),
                add,
                remove,
            })
            .await
            .map(drop)
            .map_err(text)
    }

    pub(crate) async fn set_maintainer_edits(
        &self,
        target: &PageRef,
        allow: bool,
    ) -> Result<(), String> {
        self.client
            .call::<method::PrPageSetMaintainerEdits>(MaintainerEditsParams {
                target: target.clone(),
                allow,
            })
            .await
            .map(drop)
            .map_err(text)
    }

    pub(crate) async fn checkout(
        &self,
        target: &PageRef,
        mode: CheckoutMode,
    ) -> Result<Checkout, String> {
        self.client
            .call::<method::PrPageCheckout>(CheckoutParams {
                target: target.clone(),
                mode,
            })
            .await
            .map_err(text)
    }

    pub(crate) async fn guide_get(&self, target: &PageRef) -> Result<GuideResult, String> {
        self.client
            .call::<method::GuideGet>(target.clone())
            .await
            .map_err(text)
    }

    pub(crate) async fn guide_generate(
        &self,
        target: &PageRef,
    ) -> Result<(GuideResult, bool), String> {
        self.client
            .call::<method::GuideGenerate>(target.clone())
            .await
            .map(|g| (g.result, g.started))
            .map_err(text)
    }
}

impl crate::app::AppState {
    pub(crate) fn pr_api(&self) -> PrApi {
        PrApi {
            client: self.client.clone(),
        }
    }
}
