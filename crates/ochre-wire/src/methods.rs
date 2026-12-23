//! The method table: one row per wire method, with its parameter and result types and the scope
//! it needs. The scope table ([`crate::METHODS`]), the typed method structs a client calls with
//! and the host's dispatcher are all expanded from [`method_table!`], so they cannot drift.

use crate::acp_registry::{
    AddLocal, AddRegistry, AgentStatus, SearchParams, SearchResult, StatusParams as AcpStatusParams,
};
use crate::acp_sessions::{DeleteParams, ImportParams, Imported, ListParams, SessionPage};
use crate::agent_sessions::{
    AgentSessionImport, AgentSessionScan, ImportParams as AgentImportParams,
};
use crate::antigravity::{ApiKey, InstallState, ReleaseCheck};
use crate::auth::{AnswerLink, AuthState, DiscoverParams, StartParams, SubmitCode, TargetParams};
use crate::cleanup::CleanupReport;
use crate::editors::{Available, OpenParams, Opened};
use crate::git::{
    CommitsParams, DiffParams, Diffs, PullOutcome, RefSelection, Refs, RefsParams, ReviewCommits,
    ReviewDiff, ReviewParams, SwitchParams,
};
use crate::github::PrDetail;
use crate::keybindings::{Keybindings, Rule, Upsert};
use crate::models::{LoadModels, RefreshModels};
use crate::multi_repo::{
    AddRepository, ApproveParams, Folders, LayoutCommands, Repositories, ThreadFolders,
    TrackParams, Tracked, UntrackParams,
};
use crate::port_scanner::StopParams;
use crate::pr_watch::{
    LinkParams, LinkedParams, LinkedThread, ResolveParams, Target, Unlinked, WatchOutcome,
    WatchParams,
};
use crate::process_monitor::{History, HistoryParams, SignalParams, SignalResult};
use crate::project_file::{ProjectFile, RunScript, SetScripts};
use crate::projects::{
    CloneParams as ProjectCloneParams, CreateParams as ProjectCreateParams,
    Created as ProjectCreated, Found as T3Found, ImportSummary as ProjectsImportSummary,
    NewParams as ProjectNewParams, ProjectParams as ProjectIdParams, RemoveWorktree,
    UpdateParams as ProjectUpdateParams,
};
use crate::prompt_link::{ProjectOf, ProjectRepository, Repository};
use crate::providers::{ProviderStatus, StatusParams, UpdateCheck, UpdateFound, UpdateRun};
use crate::reclaim::DatabaseStorage;
use crate::scheduled::{Delivery, EnableParams, RunStarted, ScheduledTask, TaskInput};
use crate::scm_hosts::{Hosts, SaveToken, UseAccount};
use crate::scope::Scope;
use crate::scratch::ScratchState;
use crate::settings::AcpAgent;
use crate::source_control::{
    ActionResult, ActionRunParams, DetailParams, Login, Namespaces, PublishHostParams,
    PublishParams, Published, StatusParams as VcsStatusParams, VcsStatus,
};
use crate::text_generators::{ListModels, ModelIds, SaveGenerator};
use crate::themes::openvsx::Extension;
use crate::themes::{Icon, Installed, Theme, ThemeIds, ThemeSearch};
use crate::tools::{SaveServer, ToolsListParams, ToolsListed};
use crate::trace_diagnostics::TraceDiagnostics;
use crate::usage::{Summary, Window};
use crate::workflows::{
    DefinitionFile, DeleteDefinition, SaveDefinition, Signal, ViewParams, Withdraw, WorkflowsView,
};
use crate::workspace::{
    Asset, AssetRef, AttachmentPut, AttachmentSaved, ContentParams, ContentSearch, Created,
    PathParams, Root, RootPath, Search, SearchParams as WorkspaceSearchParams, Tree, WriteParams,
};
use crate::worktree_setup::{Cancelled, SetupParams, SetupRead};
use crate::{
    AccessList, ChatCommandParams, CreateGrantParams, CreatedGrant, DispatchParams, EndpointInfo,
    FileDiff, FilePathParams, IdParams, ListThreadsParams, Present, RespondParams, SecretCopy,
    SecretName, SecretSet, SendParams, SendResult, SettingsSaved, SettingsUpdate, Slices,
    TerminalFrame, TerminalIdList, TerminalOpenParams, TerminalParams, TerminalScrollParams,
    TerminalSelectionParams, TerminalText, TerminalWriteParams, ThreadDiffParams, ThreadParams,
    ThreadSummary, ThreadView, TopicParams,
};
use crate::{Entry, HostPath, ReadFile, RefreshLimits, Revoked, UsageAnswers, UsageRequests};
use ochre_core::Request;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// A method with no parameters or no result worth naming: `{}` on the wire.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Empty {}

/// One wire method, as a type, so a client call is checked against it.
pub trait Method {
    const NAME: &'static str;
    const SCOPE: Scope;
    type Params: Serialize + DeserializeOwned + Send + 'static;
    type Result: Serialize + DeserializeOwned + Send + 'static;
}

/// Calls `$callback! { name: Type(Params) -> Result, Scope; ... }` with every row. `name` is the
/// method's wire name and, in the host, the name of its handler function.
#[macro_export]
macro_rules! method_table {
    ($callback:ident) => {
        $callback! {
            ping: Ping(Empty) -> Empty, Read;
            bootstrap: Bootstrap(Empty) -> Slices, Read;
            topic_subscribe: TopicSubscribe(TopicParams) -> Empty, Read;
            topic_unsubscribe: TopicUnsubscribe(TopicParams) -> Empty, Read;
            list_threads: ListThreads(ListThreadsParams) -> Vec<ThreadSummary>, Read;
            read_thread: ReadThread(ThreadParams) -> ThreadView, Read;
            pending_requests: PendingRequests(Option<ThreadParams>) -> Vec<Request>, Read;
            thread_diff: ThreadDiff(ThreadDiffParams) -> Vec<FileDiff>, Read;
            terminal_read: TerminalRead(TerminalParams) -> TerminalFrame, Read;
            dispatch: Dispatch(DispatchParams) -> Empty, Operate;
            send: Send(SendParams) -> SendResult, Operate;
            respond_request: RespondRequest(RespondParams) -> Empty, Operate;
            thread_delete: ThreadDelete(ThreadParams) -> Empty, Operate;
            thread_delete_if_unused: ThreadDeleteIfUnused(ThreadParams) -> $crate::threads::Deleted, Operate;
            thread_rename: ThreadRename($crate::threads::RenameParams) -> Empty, Operate;
            thread_archive: ThreadArchive($crate::threads::ArchiveParams) -> Empty, Operate;
            thread_mark_unread: ThreadMarkUnread(ThreadParams) -> Empty, Operate;
            thread_visit: ThreadVisit(ThreadParams) -> Empty, Operate;
            thread_shelve: ThreadShelve($crate::threads::ShelveParams) -> ochre_core::Shelf, Operate;
            thread_set_shelf: ThreadSetShelf($crate::threads::SetShelfParams) -> Empty, Operate;
            thread_group_set: ThreadGroupSet($crate::threads::GroupSetParams) -> Empty, Operate;
            thread_group_edit: ThreadGroupEdit($crate::threads::GroupEditParams) -> Empty, Operate;
            thread_move_workspace: ThreadMoveWorkspace($crate::threads::MoveWorkspaceParams) -> $crate::threads::MovedWorkspace, Operate;
            thread_workspace_check: ThreadWorkspaceCheck(ThreadParams) -> $crate::threads::WorkspaceCheck, Read;
            thread_fork: ThreadFork($crate::threads::ForkParams) -> $crate::threads::ThreadCreated, Operate;
            thread_side_chat: ThreadSideChat($crate::threads::SideChatParams) -> $crate::threads::ThreadCreated, Operate;
            thread_launch: ThreadLaunch($crate::threads::LaunchParams) -> $crate::threads::Launched, Operate;
            thread_set_settings: ThreadSetSettings($crate::threads::SettingsParams) -> Empty, Operate;
            thread_tool_overrides: ThreadToolOverrides($crate::threads::ToolOverridesParams) -> Empty, Operate;
            thread_auto_resume: ThreadAutoResume($crate::threads::AutoResumeParams) -> Empty, Operate;
            thread_switch_provider: ThreadSwitchProvider($crate::threads::SwitchParams) -> Empty, Operate;
            thread_disconnect: ThreadDisconnect(ThreadParams) -> Empty, Operate;
            thread_stop_unanswered: ThreadStopUnanswered(ThreadParams) -> $crate::threads::UnansweredStop, Read;
            thread_force_stop: ThreadForceStop($crate::threads::ForceStopParams) -> Empty, Operate;
            thread_regenerate_title: ThreadRegenerateTitle(ThreadParams) -> $crate::threads::Titled, Operate;
            thread_rollback: ThreadRollback($crate::threads::RollbackParams) -> $crate::threads::RewindReport, Operate;
            thread_merge_back: ThreadMergeBack($crate::threads::MergeBackParams) -> Empty, Operate;
            task_cancel: TaskCancel($crate::threads::TaskCancelParams) -> Empty, Operate;
            thread_send_to: ThreadSendTo($crate::threads::SendToParams) -> SendResult, Operate;
            thread_send_fresh: ThreadSendFresh(SendParams) -> SendResult, Operate;
            thread_steer: ThreadSteer(SendParams) -> Empty, Operate;
            thread_interrupt: ThreadInterrupt(ThreadParams) -> Empty, Operate;
            request_answer: RequestAnswer($crate::threads::AnswerParams) -> Empty, Operate;
            queued_cancel: QueuedCancel($crate::threads::QueuedParams) -> Empty, Operate;
            queued_send_now: QueuedSendNow($crate::threads::QueuedParams) -> Empty, Operate;
            queue_resume: QueueResume(ThreadParams) -> Empty, Operate;
            thread_idle_compaction: ThreadIdleCompaction($crate::threads::CompactionParams) -> SendResult, Operate;
            plan_implement: PlanImplement($crate::threads::ImplementParams) -> SendResult, Operate;
            secret_answer: SecretAnswerMethod($crate::threads::SecretAnswerParams) -> Empty, Operate;
            secret_store_pasted: SecretStorePasted($crate::threads::StorePastedParams) -> $crate::threads::StoredSecret, Operate;
            new_thread_model: NewThreadModelMethod($crate::threads::NewThreadModelParams) -> $crate::threads::NewThreadModel, Read;
            thread_mcp_sign_in: ThreadMcpSignIn($crate::threads::McpSignInParams) -> $crate::threads::McpSignInPage, Operate;
            thread_has_live_session: ThreadHasLiveSession(ThreadParams) -> $crate::threads::Flag, Read;
            thread_family_requests: ThreadFamilyRequests(ThreadParams) -> $crate::threads::FamilyRequests, Read;
            thread_search: ThreadSearch($crate::thread_search::SearchParams) -> $crate::thread_search::Matches, Read;
            thread_restore_isolated: ThreadRestoreIsolated(ThreadParams) -> $crate::threads::Flag, Read;
            thread_sole_worktree: ThreadSoleWorktree(ThreadParams) -> $crate::threads::SoleWorktree, Read;
            catalog_load: CatalogLoad(Empty) -> Empty, Read;
            prompt_suggestion: PromptSuggestionRead(ThreadParams) -> $crate::threads::Suggested, Read;
            prompt_links_take: PromptLinksTake(Empty) -> $crate::threads::PromptLinks, Owner;
            terminal_open: TerminalOpen(TerminalOpenParams) -> Empty, Operate;
            terminal_attach: TerminalAttach(TerminalParams) -> Empty, Read;
            terminal_close: TerminalClose(TerminalParams) -> Empty, Operate;
            terminal_ids: TerminalIds(ThreadParams) -> TerminalIdList, Read;
            terminal_scroll: TerminalScroll(TerminalScrollParams) -> Empty, Operate;
            terminal_scroll_bottom: TerminalScrollBottom(TerminalParams) -> Empty, Operate;
            terminal_selection_text: TerminalSelectionText(TerminalSelectionParams) -> TerminalText, Read;
            run_chat_command: RunChatCommand(ChatCommandParams) -> Empty, Operate;
            terminal_write: TerminalWrite(TerminalWriteParams) -> Empty, Operate;
            terminal_resize: TerminalResize(TerminalOpenParams) -> Empty, Operate;
            file_list: FileList(FilePathParams) -> Vec<Entry>, Files;
            file_read: FileRead(FilePathParams) -> ReadFile, Files;
            trace_diagnostics: TraceDiagnosticsMethod(Empty) -> TraceDiagnostics, Read;
            process_sample_now: ProcessSampleNow(Empty) -> Empty, Read;
            process_retry: ProcessRetry(Empty) -> Empty, Read;
            process_history: ProcessHistory(HistoryParams) -> History, Read;
            process_signal: ProcessSignalMethod(SignalParams) -> SignalResult, Operate;
            server_stop: ServerStop(StopParams) -> Empty, Operate;
            database_storage: DatabaseStorageMethod(Empty) -> DatabaseStorage, Read;
            database_reclaim_request: DatabaseReclaimRequest(Empty) -> Empty, Admin;
            database_reclaim_cancel: DatabaseReclaimCancel(Empty) -> Empty, Admin;
            database_notice_dismiss: DatabaseNoticeDismiss(Empty) -> Empty, Admin;
            cleanup_run: CleanupRun(Empty) -> CleanupReport, Admin;
            cleanup_report: CleanupReportMethod(Empty) -> Option<CleanupReport>, Read;
            logs_dir: LogsDir(Empty) -> HostPath, Read;
            theme_install: ThemeInstall(Theme) -> Theme, Admin;
            theme_update: ThemeUpdate(Theme) -> Theme, Admin;
            themes_remove: ThemesRemove(ThemeIds) -> Empty, Admin;
            theme_use: ThemeUse(IdParams) -> Theme, Admin;
            theme_search: ThemeSearchMethod(ThemeSearch) -> Vec<Extension>, Operate;
            theme_open_vsx_install: ThemeOpenVsxInstall(Extension) -> Installed, Admin;
            theme_icon: ThemeIcon(IdParams) -> Icon, Operate;
            keybinding_upsert: KeybindingUpsert(Upsert) -> Keybindings, Admin;
            keybinding_remove: KeybindingRemove(Rule) -> Keybindings, Admin;
            settings_update: SettingsUpdateMethod(SettingsUpdate) -> SettingsSaved, Admin;
            secret_has: SecretHas(SecretName) -> Present, Admin;
            secret_set: SecretSetMethod(SecretSet) -> Empty, Admin;
            secret_remove: SecretRemove(SecretName) -> Empty, Admin;
            secret_copy: SecretCopyMethod(SecretCopy) -> Present, Admin;
            endpoint_info: EndpointInfoMethod(Empty) -> Option<EndpointInfo>, Owner;
            usage_summary: UsageSummaryMethod(Window) -> Summary, Operate;
            usage_limits_refresh: UsageLimitsRefresh(RefreshLimits) -> Empty, Operate;
            usage_access_requests: UsageAccessRequests(Empty) -> UsageRequests, Read;
            usage_access_answer: UsageAccessAnswer(UsageAnswers) -> Empty, Admin;
            scheduled_task_upsert: ScheduledTaskUpsert(TaskInput) -> ScheduledTask, Admin;
            scheduled_task_enable: ScheduledTaskEnable(EnableParams) -> Empty, Admin;
            scheduled_task_delete: ScheduledTaskDelete(IdParams) -> Empty, Admin;
            scheduled_task_run: ScheduledTaskRun(IdParams) -> RunStarted, Operate;
            scheduled_webhook_rotate: ScheduledWebhookRotate(IdParams) -> Empty, Admin;
            scheduled_webhook_deliveries: ScheduledWebhookDeliveries(IdParams) -> Vec<Delivery>, Admin;
            scheduled_webhook_has_secret: ScheduledWebhookHasSecret(IdParams) -> Present, Admin;
            workflows_view: WorkflowsViewMethod(ViewParams) -> WorkflowsView, Read;
            workflow_definitions: WorkflowDefinitions(Empty) -> Vec<DefinitionFile>, Admin;
            workflow_definition_save: WorkflowDefinitionSave(SaveDefinition) -> Empty, Admin;
            workflow_definition_delete: WorkflowDefinitionDelete(DeleteDefinition) -> Empty, Admin;
            workflow_resume: WorkflowResume(IdParams) -> Empty, Operate;
            workflow_cancel: WorkflowCancel(IdParams) -> Empty, Operate;
            workflow_signal: WorkflowSignal(Signal) -> Empty, Operate;
            workflow_withdraw: WorkflowWithdraw(Withdraw) -> Empty, Operate;
            models_load: ModelsLoad(LoadModels) -> Empty, Operate;
            models_refresh: ModelsRefresh(RefreshModels) -> Empty, Operate;
            provider_status: ProviderStatusMethod(StatusParams) -> ProviderStatus, Operate;
            provider_update_check: ProviderUpdateCheck(UpdateCheck) -> UpdateFound, Operate;
            provider_update_run: ProviderUpdateRun(UpdateRun) -> Empty, Admin;
            auth_state: AuthStateMethod(TargetParams) -> AuthState, Read;
            auth_discover: AuthDiscover(DiscoverParams) -> Empty, Operate;
            auth_start: AuthStart(StartParams) -> Empty, Admin;
            auth_cancel: AuthCancel(TargetParams) -> Empty, Admin;
            auth_answer_link: AuthAnswerLink(AnswerLink) -> Empty, Admin;
            auth_sign_out: AuthSignOut(TargetParams) -> Empty, Admin;
            auth_submit_code: AuthSubmitCode(SubmitCode) -> Empty, Admin;
            acp_agents_status: AcpAgentsStatus(AcpStatusParams) -> Vec<AgentStatus>, Read;
            acp_registry_search: AcpRegistrySearch(SearchParams) -> Vec<SearchResult>, Operate;
            acp_registry_add: AcpRegistryAdd(AddRegistry) -> AcpAgent, Admin;
            acp_local_add: AcpLocalAdd(AddLocal) -> AcpAgent, Admin;
            acp_agent_remove: AcpAgentRemove(IdParams) -> Empty, Admin;
            acp_sessions: AcpSessions(ListParams) -> SessionPage, Operate;
            acp_session_import: AcpSessionImport(ImportParams) -> Imported, Operate;
            acp_session_delete: AcpSessionDelete(DeleteParams) -> Empty, Operate;
            antigravity_install: AntigravityInstall(Empty) -> InstallState, Read;
            antigravity_release_check: AntigravityReleaseCheck(ReleaseCheck) -> Empty, Operate;
            antigravity_install_run: AntigravityInstallRun(Empty) -> Empty, Admin;
            antigravity_install_cancel: AntigravityInstallCancel(Empty) -> Empty, Admin;
            antigravity_remove: AntigravityRemove(Empty) -> Empty, Admin;
            antigravity_api_key: AntigravityApiKey(Empty) -> ApiKey, Admin;
            antigravity_api_key_set: AntigravityApiKeySet(ApiKey) -> Empty, Admin;
            tools_list: ToolsListMethod(ToolsListParams) -> ToolsListed, Read;
            mcp_server_save: McpServerSave(SaveServer) -> Empty, Admin;
            agent_mcp_servers: AgentMcpServers(Empty) -> Vec<$crate::tools::AgentMcpServer>, Admin;
            text_generator_models: TextGeneratorModels(ListModels) -> ModelIds, Operate;
            text_generator_save: TextGeneratorSave(SaveGenerator) -> Empty, Admin;
            text_generator_remove: TextGeneratorRemove(IdParams) -> Empty, Admin;
            workspace_root: WorkspaceRoot(Root) -> RootPath, Files;
            workspace_search: WorkspaceSearch(WorkspaceSearchParams) -> Search, Files;
            workspace_tree: WorkspaceTree(Root) -> Tree, Files;
            workspace_read: WorkspaceRead(PathParams) -> ReadFile, Files;
            workspace_content_search: WorkspaceContentSearch(ContentParams) -> ContentSearch, Files;
            workspace_write: WorkspaceWrite(WriteParams) -> Empty, Operate;
            workspace_create: WorkspaceCreate(WriteParams) -> Created, Operate;
            asset_get: AssetGet(AssetRef) -> Asset, Files;
            asset_stat: AssetStatMethod(AssetRef) -> $crate::host_files::AssetStat, Files;
            open_asset_on_host: OpenAssetOnHost(AssetRef) -> Empty, Admin;
            folder_list: FolderListMethod($crate::host_files::FolderListParams) -> $crate::host_files::FolderList, Operate;
            link_probe: LinkProbeMethod($crate::host_files::LinkProbeParams) -> $crate::host_files::LinkProbed, Files;
            skill_descriptions: SkillDescriptionsMethod($crate::host_files::SkillsParams) -> $crate::host_files::Skills, Read;
            skill_text: SkillTextMethod($crate::host_files::SkillTextParams) -> $crate::host_files::SkillText, Read;
            attachment_put: AttachmentPutMethod(AttachmentPut) -> AttachmentSaved, Operate;
            voice_cloud_ready: VoiceCloudReady($crate::voice::CloudReady) -> Empty, Operate;
            voice_transcribe: VoiceTranscribe($crate::voice::Transcribe) -> $crate::voice::Transcribed, Operate;
            speech_catalog: SpeechCatalogMethod($crate::read_aloud::SpeechCatalogRequest) -> $crate::read_aloud::SpeechCatalog, Operate;
            speech_synthesize: SpeechSynthesizeMethod($crate::read_aloud::SpeechSynthesize) -> $crate::read_aloud::Synthesized, Operate;
            clean_transcript: CleanTranscript($crate::voice::CleanTranscript) -> $crate::voice::Cleaned, Operate;
            project_create: ProjectCreate(ProjectCreateParams) -> ProjectCreated, Operate;
            project_new: ProjectNew(ProjectNewParams) -> ProjectCreated, Operate;
            project_clone: ProjectClone(ProjectCloneParams) -> ProjectCreated, Operate;
            project_update: ProjectUpdate(ProjectUpdateParams) -> Empty, Operate;
            project_delete: ProjectDelete(ProjectIdParams) -> Empty, Operate;
            t3_database_found: T3DatabaseFound(Empty) -> T3Found, Read;
            t3_import: T3Import(Empty) -> ProjectsImportSummary, Admin;
            project_file: ProjectFileRead(ProjectIdParams) -> ProjectFile, Read;
            project_scripts_set: ProjectScriptsSet(SetScripts) -> Empty, Operate;
            project_script_run: ProjectScriptRun(RunScript) -> Empty, Operate;
            project_folders: ProjectFolders(ProjectIdParams) -> Folders, Read;
            project_folders_suggested: ProjectFoldersSuggested(ProjectIdParams) -> Tracked, Read;
            project_folders_track: ProjectFoldersTrack(TrackParams) -> Empty, Operate;
            project_folders_untrack: ProjectFoldersUntrack(UntrackParams) -> Empty, Operate;
            worktree_repository_choices: WorktreeRepositoryChoices(ProjectIdParams) -> Tracked, Read;
            thread_folders: ThreadFoldersRead(ThreadParams) -> ThreadFolders, Read;
            thread_repositories: ThreadRepositories(ThreadParams) -> Repositories, Read;
            layout_commands: LayoutCommandsRead(ProjectIdParams) -> LayoutCommands, Read;
            layout_approve: LayoutApprove(ApproveParams) -> Empty, Admin;
            task_folder_add_repository: TaskFolderAddRepository(AddRepository) -> Empty, Operate;
            project_repository: ProjectRepositoryRead(ProjectIdParams) -> ProjectRepository, Read;
            project_for_repository: ProjectForRepository(Repository) -> ProjectOf, Read;
            worktree_setup: WorktreeSetupRead(SetupParams) -> SetupRead, Read;
            worktree_setup_cancel: WorktreeSetupCancel(ProjectIdParams) -> Cancelled, Operate;
            worktree_remove: WorktreeRemove(RemoveWorktree) -> Empty, Operate;
            editor_open: EditorOpen(OpenParams) -> Opened, Admin;
            editors_available: EditorsAvailable(Empty) -> Available, Read;
            scratch_state: ScratchStateRead(Empty) -> ScratchState, Read;
            scratch_ensure: ScratchEnsure(Empty) -> ProjectCreated, Operate;
            project_from_thread: ProjectFromThread(ThreadParams) -> ProjectCreated, Operate;
            agent_sessions_scan: AgentSessionsScan(Empty) -> AgentSessionScan, Admin;
            agent_sessions_import: AgentSessionsImport(AgentImportParams) -> AgentSessionImport, Admin;
            git_refs: GitRefs(RefsParams) -> Refs, Read;
            git_ref_switch: GitRefSwitch(SwitchParams) -> RefSelection, Operate;
            thread_diff_in: ThreadDiffIn(DiffParams) -> Diffs, Read;
            thread_diff_all: ThreadDiffAll(DiffParams) -> Diffs, Read;
            review_diff_in: ReviewDiffIn(ReviewParams) -> ReviewDiff, Read;
            review_commits_in: ReviewCommitsIn(CommitsParams) -> ReviewCommits, Read;
            git_action_run: GitActionRun(ActionRunParams) -> ActionResult, Operate;
            vcs_status: VcsStatusRead(VcsStatusParams) -> VcsStatus, Read;
            vcs_init: VcsInit(Root) -> Empty, Operate;
            vcs_pull: VcsPull(Root) -> PullOutcome, Operate;
            vcs_publish: VcsPublish(PublishParams) -> Published, Operate;
            publish_login: PublishLogin(PublishHostParams) -> Login, Operate;
            publish_namespaces: PublishNamespaces(PublishHostParams) -> Namespaces, Operate;
            pr_detail: PrDetailRead(DetailParams) -> PrDetail, Read;
            scm_hosts: ScmHostsRead(Empty) -> Hosts, Admin;
            scm_use_account: ScmUseAccount(UseAccount) -> Empty, Admin;
            scm_save_token: ScmSaveToken(SaveToken) -> Empty, Admin;
            pull_request_resolve: PullRequestResolve(ResolveParams) -> Target, Read;
            pull_request_link: PullRequestLink(LinkParams) -> Empty, Operate;
            pull_request_unlink: PullRequestUnlink(LinkParams) -> Unlinked, Operate;
            pull_request_watch: PullRequestWatch(WatchParams) -> WatchOutcome, Operate;
            pull_request_watches_end: PullRequestWatchesEnd(ThreadParams) -> Empty, Operate;
            thread_linked_to_pull_request: ThreadLinkedToPullRequest(LinkedParams) -> LinkedThread, Read;
            pr_page_projects: PrPageProjects(Empty) -> $crate::pr_page_ops::PageProjects, Read;
            pr_page_list: PrPageList($crate::pr_page_ops::PageListInput) -> $crate::pr_page_ops::PageList, Read;
            pr_page_detail: PrPageDetail($crate::pr_page_ops::PageRef) -> $crate::github_page::Detail, Read;
            pr_page_activity: PrPageActivity($crate::pr_page_ops::PageRef) -> $crate::github_page::Activity, Read;
            pr_page_diff: PrPageDiff($crate::pr_page_ops::DiffFromParams) -> $crate::pr_page_ops::PageDiff, Read;
            pr_page_files_viewed: PrPageFilesViewed($crate::pr_page_ops::PageRef) -> $crate::pr_page_ops::ViewedMarks, Read;
            pr_page_artifacts: PrPageArtifacts($crate::github_page::ArtifactsParams) -> $crate::github_page::ArtifactPage, Read;
            pr_page_set_viewed: PrPageSetViewed($crate::pr_page_ops::SetViewedParams) -> Empty, Operate;
            pr_page_act: PrPageAct($crate::pr_page_ops::ActParams) -> Empty, Operate;
            pr_page_quick: PrPageQuick($crate::pr_page_ops::QuickParams) -> Empty, Operate;
            pr_page_merge: PrPageMerge($crate::pr_page_ops::MergeParams) -> Empty, Operate;
            pr_page_rebase_stack: PrPageRebaseStack($crate::pr_page_ops::RebaseStackParams) -> $crate::pr_page_ops::Rebased, Operate;
            pr_page_comment: PrPageComment($crate::pr_page_ops::CommentParams) -> Empty, Operate;
            pr_page_resolve_thread: PrPageResolveThread($crate::pr_page_ops::ResolveThreadParams) -> Empty, Operate;
            pr_page_review: PrPageReview($crate::pr_page_ops::PageReviewParams) -> Empty, Operate;
            pr_page_edit: PrPageEdit($crate::pr_page_ops::EditParams) -> Empty, Operate;
            pr_page_set_labels: PrPageSetLabels($crate::pr_page_ops::LabelsParams) -> Empty, Operate;
            pr_page_author_search: PrPageAuthorSearch($crate::pr_page_ops::AuthorSearchParams) -> $crate::pr_page_ops::People, Read;
            pr_page_reactions: PrPageReactions($crate::pr_page_ops::ReactionsParams) -> $crate::pr_page_ops::Reactions, Read;
            pr_page_react: PrPageReact($crate::pr_page_ops::ReactParams) -> Empty, Operate;
            pr_page_repo_labels: PrPageRepoLabels($crate::pr_page_ops::PageRef) -> $crate::pr_page_ops::RepoLabels, Read;
            pr_page_reviewer_candidates: PrPageReviewerCandidates($crate::pr_page_ops::PageRef) -> $crate::pr_page_ops::People, Read;
            pr_page_set_reviewers: PrPageSetReviewers($crate::pr_page_ops::ReviewersParams) -> Empty, Operate;
            pr_page_set_maintainer_edits: PrPageSetMaintainerEdits($crate::pr_page_ops::MaintainerEditsParams) -> Empty, Operate;
            pr_page_checkout: PrPageCheckout($crate::pr_page_ops::CheckoutParams) -> $crate::pr_page_ops::Checkout, Operate;
            guide_get: GuideGet($crate::pr_page_ops::PageRef) -> $crate::review_guide::GuideResult, Read;
            guide_generate: GuideGenerate($crate::pr_page_ops::PageRef) -> $crate::pr_page_ops::Generated, Operate;
            triage_prepare: TriagePrepare($crate::triage::TriageClient) -> $crate::triage::Triaged, Operate;
            issues_list: IssuesList($crate::issues::service::ListInput) -> $crate::issues::service::ListResult, Read;
            issue_detail: IssueDetailRead($crate::issues::service::Ref) -> $crate::issues::Detail, Read;
            issue_comments: IssueComments($crate::issues::service::CommentsParams) -> $crate::issues::CommentsPage, Read;
            issue_comment: IssueComment($crate::issues::service::CommentParams) -> Empty, Operate;
            issue_update: IssueUpdate($crate::issues::service::UpdateParams) -> Empty, Operate;
            issue_react: IssueReact($crate::issues::service::ReactParams) -> Empty, Operate;
            issue_set_state: IssueSetState($crate::issues::service::StateParams) -> Empty, Operate;
            issue_candidates: IssueCandidates($crate::issues::service::CandidatesParams) -> $crate::issues::Candidates, Read;
            issue_link_target: IssueLinkTarget($crate::issues::service::LinkTargetParams) -> $crate::issues::service::LinkTarget, Read;
            issue_trackers: IssueTrackers(Empty) -> $crate::issues::connections::ConnectionList, Admin;
            issue_tracker_connect: IssueTrackerConnect($crate::issues::connections::ConnectInput) -> $crate::issues::connections::Connection, Admin;
            issue_tracker_bind: IssueTrackerBind($crate::issues::service::BindParams) -> Empty, Admin;
            link_thread_issue: LinkThreadIssue($crate::issues::service::LinkIssueParams) -> $crate::issues::service::Linked, Operate;
            unlink_thread_issue: UnlinkThreadIssue($crate::issues::service::UnlinkIssueParams) -> $crate::issues::service::Unlinked, Operate;
            thread_issues: ThreadIssuesRead(ThreadParams) -> $crate::issues::service::ThreadIssues, Read;
            linked_issue_threads: LinkedIssueThreads($crate::issues::service::IdentityParams) -> $crate::issues::service::LinkedThreads, Read;
            browser_history: BrowserHistoryRead(ProjectIdParams) -> Vec<$crate::preview::HistoryEntry>, Read;
            browser_visit_record: BrowserVisitRecord($crate::preview::VisitParams) -> Empty, Operate;
            browser_title_record: BrowserTitleRecord($crate::preview::TitleParams) -> Empty, Operate;
            browser_history_remove: BrowserHistoryRemove($crate::preview::VisitParams) -> Empty, Operate;
            preview_server_urls_set: PreviewServerUrlsSet($crate::preview::ServerUrls) -> Empty, Operate;
            recording_theme_set: RecordingThemeSet($crate::preview::RecordingColors) -> Empty, Operate;
            preview_tabs: PreviewTabsRead(Empty) -> $crate::preview::TabsView, Read;
            preview_open: PreviewOpen($crate::preview::OpenParams) -> $crate::preview::PreviewTab, Operate;
            preview_close: PreviewClose($crate::preview::CloseParams) -> $crate::preview::Closed, Operate;
            preview_report: PreviewReport($crate::preview::ReportParams) -> Empty, Operate;
            preview_adjust: PreviewAdjust($crate::preview::AdjustParams) -> Empty, Operate;
            preview_favicon_set: PreviewFaviconSet($crate::preview::FaviconParams) -> Empty, Operate;
            preview_human_input: PreviewHumanInput($crate::preview::TabParams) -> Empty, Operate;
            preview_screenshot: PreviewScreenshot($crate::preview::TabParams) -> $crate::recording::Artifact, Operate;
            preview_recording_start: PreviewRecordingStart($crate::preview::TabParams) -> $crate::recording::Started, Operate;
            preview_recording_stop: PreviewRecordingStop($crate::recording::StopParams) -> $crate::recording::Artifact, Operate;
            html_snapshot: HtmlSnapshotMethod($crate::html_render::snapshot::SnapshotParams) -> $crate::html_render::snapshot::Picture, Operate;
            html_document: HtmlDocument($crate::mcp_app::DocumentParams) -> $crate::mcp_app::DocumentText, Read;
            mcp_app_snapshot: McpAppSnapshotMethod($crate::mcp_app::SnapshotParams) -> $crate::html_render::snapshot::Picture, Operate;
            mcp_app_call: McpAppCallRead($crate::mcp_app::ItemParams) -> Option<$crate::mcp_app::AppCall>, Read;
            mcp_app_tool_info: McpAppToolInfoRead($crate::mcp_app::ToolInfoParams) -> $crate::mcp_app::ToolInfo, Operate;
            mcp_app_call_tool: McpAppCallTool($crate::mcp_app::CallToolParams) -> $crate::mcp_app::AppAnswer, Operate;
            mcp_app_read_resource: McpAppReadResource($crate::mcp_app::ReadResourceParams) -> $crate::mcp_app::AppAnswer, Operate;
            mcp_app_model_context: McpAppModelContext($crate::mcp_app::ModelContextParams) -> Empty, Operate;
            host_claim: HostClaim($crate::host_jobs::RoleParams) -> Empty, Admin;
            host_release: HostRelease($crate::host_jobs::RoleParams) -> Empty, Admin;
            host_result: HostResult($crate::host_jobs::JobResult) -> Empty, Admin;
            host_event: HostEvent($crate::host_jobs::LinkEvent) -> Empty, Admin;
            host_shown: HostShown($crate::host_jobs::Shown) -> Empty, Admin;
            host_proxy_note: HostProxyNote($crate::host_jobs::ProxyNote) -> Empty, Admin;
            network_view: NetworkViewRead(Empty) -> $crate::reach::View, Owner;
            network_addresses: NetworkAddresses(Empty) -> Vec<$crate::reach::Candidate>, Owner;
            network_apply: NetworkApply($crate::reach::Patch) -> Empty, Owner;
            access_list: AccessListMethod(Empty) -> AccessList, Admin;
            access_create_grant: AccessCreateGrant(CreateGrantParams) -> CreatedGrant, Admin;
            access_revoke_session: AccessRevokeSession(IdParams) -> Empty, Admin;
            access_revoke_grant: AccessRevokeGrant(IdParams) -> Empty, Admin;
            access_revoke_others: AccessRevokeOthers(Empty) -> Revoked, Admin;
        }
    };
}

macro_rules! define_methods {
    ($($name:ident: $ty:ident($params:ty) -> $result:ty, $scope:ident;)*) => {
        /// The typed methods, one struct each.
        pub mod method {
            use super::*;
            $(
                pub struct $ty;
                impl Method for $ty {
                    const NAME: &'static str = stringify!($name);
                    const SCOPE: Scope = Scope::$scope;
                    type Params = $params;
                    type Result = $result;
                }
            )*
        }

        /// Every wire method and the scope it needs. A method missing here is refused with
        /// `unknown-method`.
        pub const METHODS: &[(&str, Scope)] = &[$((stringify!($name), Scope::$scope)),*];
    };
}

method_table!(define_methods);
