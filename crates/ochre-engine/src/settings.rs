//! Environment settings, stored as `<home>/settings.json`. Settings are a UI capability only:
//! they are deliberately not exposed over MCP, so a connected agent cannot raise the default
//! permission mode or redirect notifications (ADR-007 exclusion).

use ochre_core::{PermissionMode, ProviderKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// T3's `ThreadEnvMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThreadEnvMode {
    #[default]
    Local,
    Worktree,
}

impl ThreadEnvMode {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "local" => Some(Self::Local),
            "worktree" => Some(Self::Worktree),
            _ => None,
        }
    }
}

/// One source-control host's saved settings (Bitbucket's Atlassian account email).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceHostSettings {
    pub email: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Defaults for new threads.
    pub default_provider: ProviderKind,
    pub default_model: Option<String>,
    /// The reasoning effort new threads start with (a choice id of the model's reasoning
    /// option); `None` is the model's own default.
    pub default_effort: Option<String>,
    pub default_permission_mode: PermissionMode,
    /// T3's `fallbackModelSelection`: the model new threads use when the default model's agent
    /// is out of usage.
    pub fallback_model: Option<ModelChoice>,
    /// T3's `textGenerationModelSelection`: the model that writes thread titles (and commit text
    /// when no separate writer is set); Claude's Haiku when `None`.
    pub text_generation_model: Option<ModelChoice>,
    /// T3's `responseStreamingMode`.
    pub response_streaming: ResponseStreaming,
    /// T3's `snoozePresets` (at most 8).
    pub snooze_presets: Vec<SnoozePreset>,
    /// T3's `addProjectBaseDirectory`: where the add-project browser opens (empty: the home folder).
    pub add_project_base_directory: String,
    /// T3's `ghqCloneLayout`: clones go to `<host>/<owner>/<repo>` under the folder above.
    pub ghq_clone_layout: bool,
    /// T3's `continueThreadsAfterServerUpdate`: interrupted threads resume after a restart.
    pub continue_threads_after_restart: bool,
    /// T3's `confirmThreadArchive` and `confirmThreadUnpin` (both off by default).
    pub confirm_thread_archive: bool,
    pub confirm_thread_unpin: bool,
    /// T3's `confirmQuit`.
    pub confirm_quit: ConfirmQuit,
    /// T3's `composerRichTextEnabled`.
    pub composer_rich_text: bool,
    /// T3's `showSkillsInSlashMenu`.
    pub show_skills_in_slash_menu: bool,
    /// T3's `screenReaderAnnouncements` and `screenReaderWindowTitle`.
    pub screen_reader_announcements: ScreenReaderAnnouncements,
    pub screen_reader_window_title: bool,
    /// T3's `sidebarProjectSortOrder`.
    pub project_sort_order: ProjectSortOrder,
    /// T3's `sidebarWorkingShelfEnabled`.
    pub working_shelf: bool,
    /// T3's `pullRequestMergeMethod` (`None`: the one last used) and the method last used.
    pub merge_method: Option<MergeMethod>,
    pub last_merge_method: Option<MergeMethod>,
    /// T3's `removeAgentCreditsOnMerge`.
    pub remove_agent_credits_on_merge: bool,
    /// T3's per-provider model favorites, hidden models and custom models.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub model_prefs: BTreeMap<ProviderKind, ModelPrefs>,
    /// T3's `textGenerators`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub text_generators: Vec<crate::text_generators::TextGenerator>,
    /// T3's `secretProviders`, by id.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub secret_providers: BTreeMap<String, crate::secret_providers::SecretProvider>,
    /// T3's `offeredSourceControlProviders`: hosts turned off or on (on when absent).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub offered_scm: BTreeMap<String, bool>,
    /// Where thread worktrees are created; `<home>/worktrees` when `None`.
    pub worktrees_dir: Option<PathBuf>,
    /// T3's `newWorktreesStartFromOrigin` (on by default): new worktrees start from the base
    /// branch's remote.
    pub new_worktrees_start_from_origin: bool,
    /// T3's `defaultThreadEnvMode`: where a new thread's draft starts, in the project folder or
    /// in a new worktree. A project can set its own.
    pub default_thread_env_mode: ThreadEnvMode,
    /// T3's project `autoPull` (off by default; per project): a branch that is only behind its
    /// upstream is fast-forwarded after the background fetch finds it so.
    pub auto_pull: bool,
    /// Posts a short notice when a thread finishes or needs a response (ADR-012).
    pub webhook: Option<Webhook>,
    /// How each provider's CLI is launched (T3's provider instance settings).
    pub providers: BTreeMap<ProviderKind, ProviderSettings>,
    /// ACP agents added from the ACP Registry or as local commands (T3's `acpRegistry`
    /// provider instances).
    pub acp_agents: Vec<AcpAgent>,
    /// How Antigravity signs in (T3's `AntigravitySettings`); its API key is a secret.
    pub antigravity: AntigravitySettings,
    /// T3's SnapShots: capture a window with the modifier-pair shortcut (off by default).
    pub snap_shot: crate::snapshot::SnapShotSettings,
    /// T3's Voice settings: dictation (off until a destination is chosen).
    pub voice: crate::voice::VoiceSettings,
    /// Name new threads with a short generated title (one cheap Claude call per thread).
    pub auto_titles: bool,
    /// How the desktop app looks (T3's Appearance settings).
    pub appearance: Appearance,
    /// T3's `branchNamingMode`, `branchNamePrefix` and `branchNameInstructions`: how a new
    /// worktree's branch is named from the first message.
    pub branch_naming_mode: ochre_git::BranchNamingMode,
    /// The prefix of the `static` mode (T3's default is `t3`).
    pub branch_name_prefix: String,
    /// What the `custom` mode's prompt appends.
    pub branch_name_instructions: String,
    /// T3's `threadTitleInstructions`: appended to the prompts for new and regenerated titles.
    pub thread_title_instructions: String,
    /// T3's `notificationMode` (off by default): sounds and system notices when a thread
    /// finishes or needs you.
    pub notification_mode: crate::thread_notify::NotificationMode,
    /// T3's `inAppNotificationsEnabled` (off by default): a toast when another thread finishes
    /// or needs you while Ochre has focus.
    pub in_app_notifications: bool,
    /// T3's `boringSidebarEnabled` (off by default): the sidebar groups active threads into
    /// project folders.
    pub boring_sidebar: bool,
    /// T3's `workflowsEnabled` (Labs, off by default): durable workflow scripts run.
    pub workflows_enabled: bool,
    /// T3's `workflowSkippedRunsKept` (500): skipped top-level runs kept per workflow.
    pub workflow_skipped_runs_kept: u32,
    /// T3's `boringSidebarMultilineRows` (off by default): folder threads on two lines.
    pub boring_sidebar_multiline: bool,
    /// Project folders the boring sidebar has closed (T3's `projectExpandedById`, which
    /// defaults to open): project ids.
    pub boring_sidebar_closed: std::collections::BTreeSet<String>,
    /// T3's `t3code:last-editor`: the editor "Open in" and Ctrl+O use (an id of
    /// `editors::EDITORS`); the first installed one when unset or no longer installed.
    pub last_editor: Option<String>,
    /// T3's model favorites (`favorites` in its model preferences): `provider|instance|model`,
    /// the instance empty for a built-in provider.
    pub favorite_models: Vec<String>,
    /// T3's Browser settings page.
    pub browser: BrowserSettings,
    /// T3's "Tool calls in chat".
    pub tool_calls: ToolCalls,
    /// Which kinds of tool call "Hide successful" and "Hide all" hide; by default every kind
    /// T3 hides.
    pub hidden_tools: HiddenTools,
    /// What sending does while a turn runs (T3's follow-up behavior; Ctrl+Enter does the other).
    pub follow_up: FollowUp,
    /// T3's `sendShortcut`: when Enter sends the prompt and when it adds a line.
    pub send_shortcut: SendShortcut,
    /// T3's `sideThreadOpenTarget`: where a click opens a side chat.
    pub side_thread_open_target: SideThreadOpenTarget,
    /// T3's Diffs settings.
    pub diffs: Diffs,
    /// The widths panels were dragged to (T3 keeps these in local storage).
    pub panel_widths: PanelWidths,
    /// T3's `confirmTerminalClose`: ask before closing a terminal and stopping its process.
    pub confirm_terminal_close: bool,
    /// T3's `confirmThreadDelete` (on by default): ask before deleting a thread or side chat.
    pub confirm_thread_delete: bool,
    /// T3's `keepAwakeWhileAgentsWork` (on by default): the computer does not sleep while
    /// agents work.
    pub keep_awake_while_agents_work: bool,
    /// T3's `promptSuggestionsEnabled` (Labs, off by default): Claude Code predicts the next
    /// message after each turn, offered in the empty composer.
    pub prompt_suggestions: bool,
    /// T3's `backgroundActivity`: the profile that sets how often Git and provider checks run
    /// and when they pause.
    pub background_activity: crate::background::BackgroundActivity,
    /// T3's `enableProviderUpdateChecks` (on by default): look up newer versions of the
    /// provider CLIs.
    pub provider_update_checks: bool,
    /// T3's Source control writing settings and its Git fetch interval.
    pub source_control: SourceControl,
    /// T3's worktree cleanup rules.
    pub worktree_cleanup: WorktreeCleanup,
    /// T3's `storageCleanup.browserArtifactsAfterDays`: delete saved screenshots and recordings
    /// after this many days (1-3650, `None` keeps them).
    pub browser_artifacts_after_days: Option<u32>,
    /// T3's auto-settle: when a thread's pull request merges, after this many days without
    /// activity (1-90, `None` off), and whether a thread with a pull request is kept.
    pub auto_settle_on_merge: bool,
    pub auto_settle_after_days: Option<u32>,
    pub auto_settle_keep_prs: bool,
    /// T3's "Compact idle threads" for Claude; each provider can override it.
    pub idle_compaction: IdleCompactionMode,
    /// T3's `autoResumeLimitedThreads`: a thread stopped by a usage limit continues at reset.
    pub auto_resume_limited: bool,
    /// T3's `snoozeLimitedThreads`: a thread stopped by a usage limit snoozes until reset.
    pub snooze_limited: bool,
    /// T3's `mcpServers` and `disabledSkills`: what every agent session gets.
    pub mcp_servers: BTreeMap<String, crate::tools::McpServer>,
    pub disabled_skills: Vec<String>,
    /// T3's `projectSettingsOverrides`: per project id, the settings it sets for itself.
    pub project_overrides: BTreeMap<String, ProjectOverrides>,
    /// T3's `sourceControlHosts`: what Settings keeps of each host besides its tokens (those are
    /// in the secret store), by host key (`bitbucket`).
    pub source_hosts: BTreeMap<String, SourceHostSettings>,
    /// T3's `usageHistoryRetentionDays`: usage older than this is forgotten (`None`: never).
    #[serde(default = "retention_default")]
    pub usage_retention_days: Option<u32>,
    /// T3's `usagePriceOverrides`: the user's own price per model.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub usage_price_overrides: BTreeMap<String, crate::usage::pricing::PriceOverride>,
    /// T3's `usageModelAliases`: a model's usage counts as another's.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub usage_model_aliases: BTreeMap<String, String>,
    /// T3's `usageModelFilter` (edited in settings.json).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_model_filter: Option<crate::usage::ModelFilter>,
    /// T3's per-agent `usageAccess`: `allowed` or `denied`, by usage provider; unset is unasked.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub usage_access: BTreeMap<String, String>,
    /// The Usage page's metric, period and hidden providers (T3's local page preferences).
    pub usage_page: UsagePagePrefs,
    /// When the first-run Welcome page was finished or skipped (T3's `onboardingCompletedAt`,
    /// an ISO timestamp); `None` until then.
    pub onboarding_completed_at: Option<String>,
    /// T3's `language`: a locale code (`en`, `de`, `pt-BR`, ...) or `system` to follow the
    /// operating system's languages.
    pub language: String,
    /// T3's `timestampFormat`: `locale` (the clock of the formatting locale), `12-hour` or
    /// `24-hour`.
    pub timestamp_format: String,
    /// T3's `pullRequestLinksOpenInApp`: a pull request link opens its page instead of the
    /// browser (Ctrl-click and middle-click always use the browser).
    pub pull_request_links_open_in_app: bool,
    /// The pull request page's list controls and saved views, kept per device.
    pub pull_requests: PullRequestPagePrefs,
    /// The issues page's list controls and saved views, kept per device.
    pub issues: IssuePagePrefs,
}

/// What the pull request page remembers (T3 keeps these in the browser's local storage).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PullRequestPagePrefs {
    pub list: crate::pr_page::ListPrefs,
    pub views: Vec<crate::pr_page::SavedView>,
}

/// What the issues page remembers (T3 keeps these in the browser's local storage).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IssuePagePrefs {
    pub list: crate::issues::prefs::ListPrefs,
    pub views: Vec<crate::issues::prefs::SavedView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsagePagePrefs {
    /// `cost`, `tokens` or `limits`.
    pub metric: String,
    /// 1 (the past 24 hours), 7, 30 or 90.
    pub window_days: u32,
    pub hidden_providers: Vec<crate::usage::Provider>,
}

impl Default for UsagePagePrefs {
    fn default() -> Self {
        Self {
            metric: "limits".into(),
            window_days: 30,
            hidden_providers: vec![],
        }
    }
}

/// T3's browser settings (`browser*` keys of its client settings, `enableAgentBrowserAccess`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserSettings {
    /// Whether agents may use the shared browser (projects can override it).
    pub agent_access: bool,
    /// Float the preview when an agent opens it and when the right panel closes.
    pub auto_show_floating_preview: bool,
    /// Size of new tabs.
    pub default_viewport: crate::preview::Viewport,
    /// Zoom of new tabs; one of `preview::ZOOM_LEVELS`.
    pub default_zoom: f64,
    /// `system`, `light` or `dark`: the color scheme pages are told to prefer.
    pub default_appearance: String,
    /// Where links in the chat and terminal open: `system` or `app`.
    pub link_target: String,
    /// `duckduckgo`, `google`, `bing`, `brave`, `kagi`, `ecosia` or `custom`.
    pub search_engine: String,
    /// The template of the `custom` engine, kept when another engine is chosen.
    pub custom_search_url: String,
    /// T3's `browserRecordingFrameRate`: 30 or 60 frames a second.
    pub recording_frame_rate: u32,
    /// T3's `browserRecordingShowKeyPresses` and `browserRecordingShowMousePresses`.
    pub recording_show_key_presses: bool,
    pub recording_show_mouse_presses: bool,
    /// T3's `browserProfiles`: the profiles of the user's own (the built-in "Default" and
    /// "Incognito" are not listed).
    pub profiles: Vec<crate::browser_profile::BrowserProfile>,
    /// T3's `browserDefaultProfileId`: where new tabs open.
    pub default_profile_id: String,
}

impl Default for BrowserSettings {
    fn default() -> Self {
        Self {
            agent_access: true,
            auto_show_floating_preview: true,
            default_viewport: crate::preview::Viewport::Fill,
            default_zoom: 1.0,
            default_appearance: "system".to_owned(),
            link_target: "system".to_owned(),
            search_engine: "duckduckgo".to_owned(),
            custom_search_url: String::new(),
            recording_frame_rate: 30,
            recording_show_key_presses: false,
            recording_show_mouse_presses: false,
            profiles: Vec::new(),
            default_profile_id: crate::browser_profile::DEFAULT_ID.to_owned(),
        }
    }
}

impl BrowserSettings {
    /// The address bar's search template for the engine chosen.
    pub fn search_template(&self) -> String {
        crate::preview::resolve_search_url_template(&self.search_engine, &self.custom_search_url)
    }

    /// Every profile, the built-ins first.
    pub fn all_profiles(&self) -> Vec<crate::browser_profile::BrowserProfile> {
        crate::browser_profile::resolve(&self.profiles)
    }

    /// The profile new tabs open in.
    pub fn default_profile(&self) -> String {
        crate::browser_profile::default_id(&self.all_profiles(), &self.default_profile_id)
    }
}

/// T3 prefixes branches with `t3`; Ochre's own default is `ochre`.
pub const DEFAULT_BRANCH_PREFIX: &str = "ochre";

fn retention_default() -> Option<u32> {
    Some(92)
}

/// The settings a project can set for itself (T3's `ProjectSettingsOverrides`, the keys Ochre
/// has). A missing field inherits the setting for all projects.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectOverrides {
    /// T3's `defaultModelSelection`: the agent and model of new threads (`None`: its default).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_model: Option<(ProviderKind, Option<String>)>,
    /// The reasoning effort of the project's default model selection.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub default_effort: Option<Option<String>>,
    /// T3's `defaultRuntimeMode`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_permission_mode: Option<PermissionMode>,
    /// T3's `textGenerationModelSelection` for this project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_generation_model: Option<ModelChoice>,
    /// T3's `responseStreamingMode`, `continueThreadsAfterServerUpdate`,
    /// `removeAgentCreditsOnMerge` for this project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_streaming: Option<ResponseStreaming>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub continue_threads_after_restart: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remove_agent_credits_on_merge: Option<bool>,
    /// T3's project `pullRequestMergeMethod`; `Some(None)` is "last selected".
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub merge_method: Option<Option<MergeMethod>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub writing_style: Option<crate::scm_text::WritingStyle>,
    /// T3's `sourceControlWriterModelSelection`; `Some(None)` uses the text generation model.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub writer_model: Option<Option<(ProviderKind, String)>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree_cleanup: Option<ProjectCleanup>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_settle_on_merge: Option<bool>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub auto_settle_after_days: Option<Option<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_settle_keep_prs: Option<bool>,
    /// T3's `newWorktreesStartFromOrigin`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_from_origin: Option<bool>,
    /// T3's project `defaultThreadEnvMode`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_thread_env_mode: Option<ThreadEnvMode>,
    /// T3's project `autoPull`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_pull: Option<bool>,
    /// T3's `enableAgentBrowserAccess` for this project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_browser_access: Option<bool>,
    /// T3's branch naming settings and `threadTitleInstructions` for this project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_naming_mode: Option<ochre_git::BranchNamingMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_name_prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_name_instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_title_instructions: Option<String>,
    /// T3's per-name `mcpServers`: a server of the project's own, or a switch on an inherited
    /// one.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp_servers: BTreeMap<String, crate::tools::ProjectMcpServer>,
    /// T3's per-name `disabledSkills`: `true` turns a skill off, `false` back on.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub disabled_skills: BTreeMap<String, bool>,
    /// T3's `speechProjectCustomWords`: the project's dictionary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speech_words: Option<Vec<ochre_voice::words::CustomWord>>,
    /// T3's `reviewGuideModelSelection`; `Some(None)` uses the writer model.
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "double_option"
    )]
    pub review_guide_model: Option<Option<(ProviderKind, String)>>,
    /// T3's `reviewGuideInstructions` for this project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_guide_instructions: Option<String>,
    /// Which source-control host the project's remote is on, for a self-hosted one whose name
    /// gives it away to nobody (`None`: recognized by name or by a signed-in `gh` / `glab`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forge: Option<crate::forge::ForgeKind>,
}

impl ProjectOverrides {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// A present `null` is `Some(None)`, not a missing field.
fn double_option<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

/// T3's `WorktreeCleanupRules`. Every rule is off by default; branches and thread history are
/// always kept.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorktreeCleanup {
    /// Remove a deleted thread's worktree.
    pub on_delete: bool,
    /// Remove a worktree whose pull request is merged.
    pub on_merge: bool,
    /// Remove a worktree after its threads are inactive this many days (1-3650).
    pub after_days: Option<u32>,
    /// Remove a worktree this many days after its thread settles (0-3650; 0 is the next sweep).
    pub settled_after_days: Option<u32>,
    /// Remove a settled or archived thread's worktree with no commits beyond the default branch.
    pub unchanged: bool,
    pub keep_when: ochre_git::cleanup::KeepWhen,
}

impl WorktreeCleanup {
    pub fn any(&self) -> bool {
        self.on_delete
            || self.on_merge
            || self.after_days.is_some()
            || self.settled_after_days.is_some()
            || self.unchanged
    }
}

/// T3's per-project `worktreeCleanup`: off, or the project's own rules.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum ProjectCleanup {
    Off,
    Custom { rules: WorktreeCleanup },
}

/// T3's `sourceControlWritingStyle`, `sourceControlWriterModelSelection` and
/// `automaticGitFetchInterval`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceControl {
    pub writing_style: crate::scm_text::WritingStyle,
    pub custom_instructions: String,
    /// Use the repository's pull request template when it has one.
    pub follow_templates: bool,
    /// The model for commit messages, pull request text and branch names, and the agent that
    /// runs it; the text generation model (Claude's Haiku) when `None`.
    pub writer_model: Option<String>,
    pub writer_provider: ProviderKind,
    /// T3's `reviewGuidesEnabled`: pull requests get a Guide tab an agent writes.
    pub review_guides_enabled: bool,
    /// T3's `reviewGuideModelSelection`: a model for guides and the agent that runs it; the
    /// writer model (or Claude's default) when `None`. Guides need an agent that reads the
    /// checkout, so only Claude Code and Codex can write them.
    pub review_guide_model: Option<String>,
    pub review_guide_provider: ProviderKind,
    /// T3's `reviewGuideInstructions`.
    pub review_guide_instructions: String,
}

impl Default for SourceControl {
    fn default() -> Self {
        Self {
            writing_style: crate::scm_text::WritingStyle::RepoConventions,
            custom_instructions: String::new(),
            follow_templates: true,
            writer_model: None,
            writer_provider: ProviderKind::ClaudeCode,
            review_guides_enabled: false,
            review_guide_model: None,
            review_guide_provider: ProviderKind::ClaudeCode,
            review_guide_instructions: String::new(),
        }
    }
}

/// Remembered panel widths in points; 0 is the default width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelWidths {
    /// The right panel (T3's `t3code:preview-panel-width`).
    pub right_panel: u16,
    /// The file explorer beside an open file (`t3code.fileExplorerWidth`).
    pub explorer: u16,
    /// The Changes file list (`t3code:diff-file-tree-width`).
    pub diff_list: u16,
    /// The terminal drawer's height (`terminalHeight`).
    pub terminal_height: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Diffs {
    /// T3's `diffLayout`; the diff toolbar's toggle changes it too.
    pub layout: DiffLayout,
    /// T3's `diffIgnoreWhitespace`: the diff panel starts hiding whitespace-only edits.
    pub ignore_whitespace: bool,
    /// T3's `t3code.diffHideTestFiles`: the diff panel leaves out test files and mocks.
    pub hide_test_files: bool,
    /// T3's diff file tree toggle: the file list beside the diff.
    pub file_tree: bool,
    /// T3's `diffColorScheme`.
    pub color_scheme: DiffColorScheme,
    /// T3's `diffFilesCollapsed` (on by default): files start collapsed.
    pub files_collapsed: bool,
    /// T3's `proactivePanelsEnabled`: open a linked pull request, or Changes after a big edit,
    /// without being asked.
    pub proactive_panels: bool,
}

impl Default for Diffs {
    fn default() -> Self {
        Self {
            layout: DiffLayout::Stacked,
            ignore_whitespace: true,
            hide_test_files: false,
            file_tree: true,
            color_scheme: DiffColorScheme::RedGreen,
            files_collapsed: true,
            proactive_panels: false,
        }
    }
}

/// T3's `DiffColorScheme`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiffColorScheme {
    #[default]
    RedGreen,
    BlueOrange,
}

/// T3's `confirmQuit`: how the quit shortcut asks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConfirmQuit {
    /// Quits at once.
    Direct,
    /// Hold the shortcut to quit; two quick presses also quit.
    #[default]
    Hold,
    /// Press it twice.
    DoubleClick,
}

/// T3's `ScreenReaderAnnouncements`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScreenReaderAnnouncements {
    #[default]
    Status,
    Messages,
    Everything,
}

/// T3's `SidebarProjectSortOrder`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectSortOrder {
    /// By the last user message in any of its threads.
    #[default]
    UpdatedAt,
    CreatedAt,
    Manual,
}

/// T3's `ResponseStreamingMode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResponseStreaming {
    /// Text appears once the agent finishes its turn.
    Turn,
    /// Each paragraph or code block appears as soon as it is complete.
    #[default]
    Paragraph,
}

/// T3's `PullRequestMergeMethod`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

impl MergeMethod {
    /// The id the pull request code uses.
    pub fn id(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Squash => "squash",
            Self::Rebase => "rebase",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        match id {
            "merge" => Some(Self::Merge),
            "squash" => Some(Self::Squash),
            "rebase" => Some(Self::Rebase),
            _ => None,
        }
    }
}

/// A provider, a model and the reasoning effort chosen for it (T3's `ModelSelection`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelChoice {
    pub provider: ProviderKind,
    /// A text generator (T3's text generators) instead of an agent: its id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generator: Option<String>,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// What T3 keeps per provider about its models (`providerModelPreferences`): the ones hidden from the picker, and the ones the user added.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelPrefs {
    pub hidden: Vec<String>,
    pub custom: Vec<CustomModel>,
}

impl ModelPrefs {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// A model id the provider does not list, added by hand.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomModel {
    pub slug: String,
    pub name: String,
}

/// A provider variable kept out of `settings.json` (T3's sensitive variables).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum SensitiveVar {
    /// The value is in the secret store.
    Local,
    /// The value is read from a secret provider when the agent starts.
    Provider { provider: String, reference: String },
}

/// The secret a provider variable's own value is kept under.
pub fn provider_env_secret(kind: ProviderKind, name: &str) -> String {
    format!(
        "provider-env-{}-{}",
        crate::provider::binary_name(kind),
        crate::secrets::encode(name)
    )
}

pub const MAX_SNOOZE_PRESETS: usize = 8;
pub const MAX_SNOOZE_PRESET_MINUTES: u32 = 30 * 24 * 60;

/// T3's `SnoozePresetSetting`: a wake a fixed time from now, or at a local time of a day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SnoozePreset {
    After {
        minutes: u32,
    },
    /// `day` is `today`, `tomorrow` or a weekday name; `time` is `HH:MM`.
    At {
        day: String,
        time: String,
    },
}

/// T3's `DEFAULT_SNOOZE_PRESETS`.
pub fn default_snooze_presets() -> Vec<SnoozePreset> {
    let at = |day: &str, time: &str| SnoozePreset::At {
        day: day.into(),
        time: time.into(),
    };
    vec![
        SnoozePreset::After { minutes: 60 },
        SnoozePreset::After { minutes: 180 },
        at("today", "18:00"),
        at("tomorrow", "09:00"),
        at("monday", "09:00"),
    ]
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiffLayout {
    #[default]
    Stacked,
    Split,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FollowUp {
    /// Join the running turn.
    #[default]
    Steer,
    /// Wait for it to finish.
    Queue,
}

/// T3's `sendShortcut`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SendShortcut {
    /// Enter sends, Shift+Enter adds a line.
    #[default]
    Enter,
    /// Enter sends a one-line prompt; a prompt with a line break needs Ctrl+Enter.
    ModEnterMultiline,
    /// Only Ctrl+Enter sends.
    ModEnter,
}

impl SendShortcut {
    /// T3's `composerRequiresModifier`: whether plain Enter adds a line to this prompt.
    pub fn requires_modifier(self, prompt: &str) -> bool {
        match self {
            Self::Enter => false,
            Self::ModEnter => true,
            Self::ModEnterMultiline => prompt.contains(['\r', '\n']),
        }
    }
}

/// Where a click opens a side chat; the modifier click takes the other place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SideThreadOpenTarget {
    /// As a tab of the parent's right panel.
    #[default]
    Panel,
    /// As a thread in the main view.
    Main,
}

/// The kinds of tool call the hiding modes hide (T3 hides commands, file changes, web
/// searches and its "dynamic" tools: reads, searches, MCP and the rest).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HiddenTools {
    pub commands: bool,
    pub file_edits: bool,
    pub reads: bool,
    pub web: bool,
    pub other: bool,
}

impl Default for HiddenTools {
    fn default() -> Self {
        Self {
            commands: true,
            file_edits: true,
            reads: true,
            web: true,
            other: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToolCalls {
    #[default]
    ShowAll,
    HideSuccessful,
    HideAll,
    /// Only user messages and final answers.
    Zen,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub color_scheme: ColorScheme,
    /// Theme ids from the app's theme list, one for each half of the color scheme.
    pub light_theme: String,
    pub dark_theme: String,
    /// 50-200; 100 is the theme as designed.
    pub contrast: u16,
    pub chat_width: ChatWidth,
    /// T3's `htmlPreviewWidth`: how wide an HTML reply may grow past the chat column.
    pub html_preview_width: HtmlPreviewWidth,
    /// Show the thread details card (T3's floating card) over the chat.
    pub thread_details: bool,
    /// T3's "Render math": typeset LaTeX in messages and Markdown previews (off by default).
    #[serde(default)]
    pub render_math: bool,
    /// T3's `glassOpacity` (40-100): how solid the composer, cards and popovers are.
    #[serde(default = "glass_default")]
    pub glass_opacity: u8,
    /// T3's `effortDisplay`: the composer's reasoning effort as its name or as bars.
    #[serde(default)]
    pub effort_display: EffortDisplay,
    /// T3's `panelAnimationDurationMs` (0-400): how long panels take to open and close.
    #[serde(default)]
    pub panel_animation_ms: u16,
    /// T3's `persistComposerContextStrip`: branch and worktree controls stay under the
    /// composer once a thread starts.
    #[serde(default)]
    pub composer_context: bool,
    /// T3's Typography settings.
    #[serde(default)]
    pub typography: Typography,
    /// T3's `threadDetailsItems`: the thread details card's items set apart from their default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub thread_details_items: BTreeMap<String, bool>,
    /// T3's `threadDetailsOrder`: the card's blocks in the user's order (empty: the default).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thread_details_order: Vec<String>,
    /// T3's `t3code:host-pressure-dismissals`: the machine warnings hidden on this device.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_pressure_dismissals: Vec<crate::host_pressure::Dismissal>,
    /// T3's `sidebarRowLayout`: lines (`top`, `middle`, `bottom`, `hidden`, `keep`) of item ids
    /// (`id` or `id:form`); empty is the default layout.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sidebar_row_layout: BTreeMap<String, Vec<String>>,
}

/// Fonts and sizes (T3's `fontFamily*` / `fontSize*`, `wordWrap` and "Separate fonts"). An
/// empty family is the default one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Typography {
    pub interface_font: String,
    pub prompt_font: String,
    pub code_font: String,
    pub terminal_font: String,
    /// 12-20, default 16 (T3's root size; Ochre's 14-point text is its `text-sm`).
    pub interface_size: u8,
    /// 12-20, default 14.
    pub prompt_size: u8,
    /// 10-18, default 13.
    pub code_size: u8,
    /// 8-20, default 12.
    pub terminal_size: u8,
    /// Code blocks, diffs and file previews start wrapped.
    pub word_wrap: bool,
    /// The prompt, code and terminal fonts set apart instead of one monospace font.
    pub separate_fonts: bool,
}

impl Default for Typography {
    fn default() -> Self {
        Self {
            interface_font: String::new(),
            prompt_font: String::new(),
            code_font: String::new(),
            terminal_font: String::new(),
            interface_size: 16,
            prompt_size: 14,
            code_size: 13,
            terminal_size: 12,
            word_wrap: true,
            separate_fonts: false,
        }
    }
}

fn glass_default() -> u8 {
    80
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EffortDisplay {
    #[default]
    Word,
    Bars,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            color_scheme: ColorScheme::System,
            light_theme: "default".into(),
            dark_theme: "default".into(),
            contrast: 100,
            chat_width: ChatWidth::Comfortable,
            html_preview_width: HtmlPreviewWidth::Chat,
            thread_details: true,
            render_math: false,
            glass_opacity: glass_default(),
            effort_display: EffortDisplay::Word,
            panel_animation_ms: 0,
            composer_context: false,
            typography: Typography::default(),
            thread_details_items: BTreeMap::new(),
            thread_details_order: Vec::new(),
            host_pressure_dismissals: Vec::new(),
            sidebar_row_layout: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColorScheme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChatWidth {
    #[default]
    Comfortable,
    Wide,
    Full,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HtmlPreviewWidth {
    /// As wide as the chat column.
    #[default]
    Chat,
    Wide,
    Full,
}

/// One provider's launch settings. Missing entries mean the defaults.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderSettings {
    pub enabled: bool,
    /// The executable; looked up on PATH when `None`.
    pub binary: Option<PathBuf>,
    /// Extra arguments appended to every launch.
    pub args: Vec<String>,
    /// Extra environment for the CLI, e.g. `CLAUDE_CONFIG_DIR` for a second Claude account.
    pub env: BTreeMap<String, String>,
    /// T3's per-instance "Compact idle threads"; `None` uses the default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_compaction: Option<IdleCompactionMode>,
    /// T3's instance "Display name" and accent color (`#rrggbb`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    /// T3's sensitive variables: their names; the values live in the secret store or a secret
    /// provider.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub sensitive_env: BTreeMap<String, SensitiveVar>,
}

/// An added ACP agent (T3's `acpRegistry` instance settings).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpAgent {
    /// The instance id threads name (letters, digits, `-` and `_`).
    pub id: String,
    pub label: String,
    #[serde(default = "enabled_default")]
    pub enabled: bool,
    pub source: AcpSource,
    /// Runs this executable instead, with the registry's arguments (T3's "Executable override").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<PathBuf>,
    /// Added after the agent's own arguments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// The auth method to sign in with at session start (T3's "Authentication method").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_method: Option<String>,
    /// Model ids the agent takes though it does not list them (T3's custom models).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_models: Vec<String>,
}

/// Antigravity's sign-in method and Google Cloud project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AntigravitySettings {
    /// `oauth-personal`, `oauth-business`, `gemini-api-key` or `agent-platform`.
    pub auth_method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gcp_project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gcp_location: Option<String>,
}

impl Default for AntigravitySettings {
    fn default() -> Self {
        Self {
            auth_method: "oauth-personal".into(),
            gcp_project: None,
            gcp_location: None,
        }
    }
}

fn enabled_default() -> bool {
    true
}

/// Where an added ACP agent comes from (T3's "ACP source").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AcpSource {
    Registry {
        agent_id: String,
        #[serde(default)]
        distribution: crate::acp_registry::DistKind,
    },
    /// An installed ACP executable, launched without a shell.
    Local { command: PathBuf },
}

/// T3's `idleCompaction`: when an idle Claude thread over 200,000 tokens is compacted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IdleCompactionMode {
    /// "When you return".
    #[default]
    OnReturn,
    /// "Before the cache expires (beta)".
    BeforeCacheExpires,
    /// "Never".
    Off,
}

impl Default for ProviderSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            binary: None,
            args: vec![],
            env: BTreeMap::new(),
            idle_compaction: None,
            display_name: None,
            accent: None,
            sensitive_env: BTreeMap::new(),
        }
    }
}

impl ProviderSettings {
    /// What a provider has with no settings of its own (Kiro, Grok and fx start turned off).
    pub fn default_for(kind: ProviderKind) -> ProviderSettings {
        ProviderSettings {
            enabled: kind.enabled_by_default(),
            ..Default::default()
        }
    }
}

impl Settings {
    pub fn provider(&self, kind: ProviderKind) -> ProviderSettings {
        self.providers
            .get(&kind)
            .cloned()
            .unwrap_or_else(|| ProviderSettings::default_for(kind))
    }

    /// T3's `resolveIdleCompaction`: the provider's override, else the default.
    pub fn idle_compaction_for(&self, kind: ProviderKind) -> IdleCompactionMode {
        self.provider(kind)
            .idle_compaction
            .unwrap_or(self.idle_compaction)
    }

    /// The cleanup rules that apply to a project's worktrees (T3's `resolveWorktreeCleanup`).
    pub fn cleanup_for(&self, project_id: &str) -> WorktreeCleanup {
        match self
            .project_overrides
            .get(project_id)
            .and_then(|o| o.worktree_cleanup.as_ref())
        {
            None => self.worktree_cleanup.clone(),
            Some(ProjectCleanup::Off) => WorktreeCleanup {
                keep_when: self.worktree_cleanup.keep_when,
                ..WorktreeCleanup::default()
            },
            Some(ProjectCleanup::Custom { rules }) => rules.clone(),
        }
    }

    /// Whether any project's worktrees have a cleanup rule on.
    pub fn any_cleanup(&self) -> bool {
        self.worktree_cleanup.any()
            || self.browser_artifacts_after_days.is_some()
            || self
                .project_overrides
                .values()
                .any(|p| match &p.worktree_cleanup {
                    Some(ProjectCleanup::Custom { rules }) => rules.any(),
                    _ => false,
                })
    }

    /// The settings as one project sees them: its overrides over the settings for all projects
    /// (T3's `resolveProjectSettings`).
    pub fn for_project(&self, project_id: &str) -> Settings {
        let mut s = self.clone();
        let Some(o) = self.project_overrides.get(project_id) else {
            return s;
        };
        if let Some((provider, model)) = &o.default_model {
            s.default_provider = *provider;
            s.default_model = model.clone();
            s.default_effort = o.default_effort.clone().flatten();
        }
        if let Some(v) = &o.text_generation_model {
            s.text_generation_model = Some(v.clone());
        }
        if let Some(v) = o.response_streaming {
            s.response_streaming = v;
        }
        if let Some(v) = o.continue_threads_after_restart {
            s.continue_threads_after_restart = v;
        }
        if let Some(v) = o.remove_agent_credits_on_merge {
            s.remove_agent_credits_on_merge = v;
        }
        if let Some(v) = o.merge_method {
            s.merge_method = v;
        }
        if let Some(mode) = o.default_permission_mode {
            s.default_permission_mode = mode;
        }
        if let Some(style) = o.writing_style {
            s.source_control.writing_style = style;
        }
        if let Some(writer) = &o.writer_model {
            match writer {
                Some((provider, model)) => {
                    s.source_control.writer_provider = *provider;
                    s.source_control.writer_model = Some(model.clone());
                }
                None => s.source_control.writer_model = None,
            }
        }
        if let Some(v) = o.auto_settle_on_merge {
            s.auto_settle_on_merge = v;
        }
        if let Some(v) = o.auto_settle_after_days {
            s.auto_settle_after_days = v;
        }
        if let Some(v) = o.auto_settle_keep_prs {
            s.auto_settle_keep_prs = v;
        }
        if let Some(v) = o.start_from_origin {
            s.new_worktrees_start_from_origin = v;
        }
        if let Some(v) = o.default_thread_env_mode {
            s.default_thread_env_mode = v;
        }
        if let Some(v) = o.auto_pull {
            s.auto_pull = v;
        }
        if let Some(v) = o.agent_browser_access {
            s.browser.agent_access = v;
        }
        if let Some(v) = o.branch_naming_mode {
            s.branch_naming_mode = v;
        }
        if let Some(v) = &o.branch_name_prefix {
            s.branch_name_prefix = v.clone();
        }
        if let Some(v) = &o.branch_name_instructions {
            s.branch_name_instructions = v.clone();
        }
        if let Some(v) = &o.thread_title_instructions {
            s.thread_title_instructions = v.clone();
        }
        if let Some(guide) = &o.review_guide_model {
            match guide {
                Some((provider, model)) => {
                    s.source_control.review_guide_provider = *provider;
                    s.source_control.review_guide_model = Some(model.clone());
                }
                None => s.source_control.review_guide_model = None,
            }
        }
        if let Some(v) = &o.review_guide_instructions {
            s.source_control.review_guide_instructions = v.clone();
        }
        if let Some(v) = &o.speech_words {
            s.voice.project_words = v.clone();
        }
        s.worktree_cleanup = self.cleanup_for(project_id);
        s
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_provider: ProviderKind::ClaudeCode,
            default_model: None,
            default_effort: None,
            // T3's `defaultRuntimeMode` is full access.
            default_permission_mode: PermissionMode::FullAccess,
            fallback_model: None,
            text_generation_model: None,
            response_streaming: ResponseStreaming::Paragraph,
            snooze_presets: default_snooze_presets(),
            add_project_base_directory: String::new(),
            ghq_clone_layout: false,
            continue_threads_after_restart: true,
            confirm_thread_archive: false,
            confirm_thread_unpin: false,
            confirm_quit: ConfirmQuit::Hold,
            composer_rich_text: true,
            show_skills_in_slash_menu: true,
            screen_reader_announcements: ScreenReaderAnnouncements::Status,
            screen_reader_window_title: false,
            project_sort_order: ProjectSortOrder::UpdatedAt,
            working_shelf: true,
            merge_method: None,
            last_merge_method: None,
            remove_agent_credits_on_merge: false,
            model_prefs: BTreeMap::new(),
            text_generators: Vec::new(),
            secret_providers: BTreeMap::new(),
            offered_scm: BTreeMap::new(),
            worktrees_dir: None,
            new_worktrees_start_from_origin: true,
            default_thread_env_mode: ThreadEnvMode::Local,
            auto_pull: false,
            webhook: None,
            providers: BTreeMap::new(),
            acp_agents: Vec::new(),
            antigravity: AntigravitySettings::default(),
            snap_shot: Default::default(),
            voice: Default::default(),
            auto_titles: true,
            appearance: Appearance::default(),
            branch_naming_mode: ochre_git::BranchNamingMode::Static,
            branch_name_prefix: DEFAULT_BRANCH_PREFIX.to_owned(),
            branch_name_instructions: String::new(),
            thread_title_instructions: String::new(),
            notification_mode: crate::thread_notify::NotificationMode::Off,
            in_app_notifications: false,
            boring_sidebar: false,
            workflows_enabled: false,
            workflow_skipped_runs_kept: 500,
            boring_sidebar_multiline: false,
            boring_sidebar_closed: std::collections::BTreeSet::new(),
            last_editor: None,
            favorite_models: Vec::new(),
            browser: BrowserSettings::default(),
            tool_calls: ToolCalls::ShowAll,
            hidden_tools: HiddenTools::default(),
            follow_up: FollowUp::Steer,
            send_shortcut: SendShortcut::Enter,
            side_thread_open_target: SideThreadOpenTarget::Panel,
            diffs: Diffs::default(),
            panel_widths: PanelWidths::default(),
            confirm_terminal_close: true,
            confirm_thread_delete: true,
            keep_awake_while_agents_work: true,
            prompt_suggestions: false,
            background_activity: Default::default(),
            provider_update_checks: true,
            source_control: SourceControl::default(),
            worktree_cleanup: WorktreeCleanup::default(),
            browser_artifacts_after_days: None,
            auto_settle_on_merge: true,
            auto_settle_after_days: Some(7),
            auto_settle_keep_prs: false,
            idle_compaction: IdleCompactionMode::OnReturn,
            auto_resume_limited: false,
            snooze_limited: false,
            project_overrides: BTreeMap::new(),
            source_hosts: BTreeMap::new(),
            mcp_servers: BTreeMap::new(),
            disabled_skills: Vec::new(),
            usage_retention_days: retention_default(),
            usage_price_overrides: BTreeMap::new(),
            usage_model_aliases: BTreeMap::new(),
            usage_model_filter: None,
            usage_access: BTreeMap::new(),
            usage_page: UsagePagePrefs::default(),
            onboarding_completed_at: None,
            language: "en".to_owned(),
            timestamp_format: "locale".to_owned(),
            pull_request_links_open_in_app: true,
            pull_requests: PullRequestPagePrefs::default(),
            issues: IssuePagePrefs::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Webhook {
    /// e.g. OpenClaw's `http://127.0.0.1:18789/hooks/wake`.
    pub url: String,
    /// Sent as `Authorization: Bearer <token>`.
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default = "yes")]
    pub on_idle: bool,
    #[serde(default = "yes")]
    pub on_waiting: bool,
}

fn yes() -> bool {
    true
}

pub(crate) fn path(home: &Path) -> PathBuf {
    home.join("settings.json")
}

/// Missing or unreadable settings fall back to defaults; a broken file is kept aside, not lost.
/// The policy's unlocked defaults fill what the file leaves out.
/// The stored settings, and the path a broken `settings.json` was moved to, when it was.
pub(crate) fn load_checked(
    home: &Path,
    policy: &crate::policy::ManagedPolicy,
) -> (Settings, Option<PathBuf>) {
    let p = path(home);
    let from_value =
        |value: serde_json::Value| serde_json::from_value::<Settings>(policy.with_defaults(value));
    let Ok(bytes) = std::fs::read(&p) else {
        return (from_value(serde_json::json!({})).unwrap_or_default(), None);
    };
    let value = serde_json::from_slice::<serde_json::Value>(&bytes);
    match value
        .as_ref()
        .map_err(|e| e.to_string())
        .and_then(|v| from_value(v.clone()).map_err(|e| e.to_string()))
    {
        Ok(mut s) => {
            // Before profiles, the Git fetch interval was its own setting.
            if let Some(secs) = value
                .ok()
                .filter(|v| v.get("background_activity").is_none())
                .and_then(|v| v["source_control"]["fetch_interval_secs"].as_u64())
                .filter(|secs| *secs != 30)
            {
                s.background_activity = s
                    .background_activity
                    .with_overrides(|r| r.git_fetch_secs = secs);
            }
            (s, None)
        }
        Err(e) => {
            tracing::warn!(error = %e, "settings.json does not parse; using defaults");
            let aside = home.join("settings.invalid.json");
            let moved = std::fs::rename(&p, &aside).is_ok();
            (Settings::default(), Some(if moved { aside } else { p }))
        }
    }
}

pub(crate) fn save(home: &Path, settings: &Settings) -> std::io::Result<()> {
    let tmp = home.join("settings.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(settings)?)?;
    std::fs::rename(tmp, path(home))
}

#[cfg(test)]
mod browser_tests {
    use super::*;

    #[test]
    fn browser_settings_default_as_t3s_do_and_survive_a_round_trip() {
        let settings = Settings::default();
        let b = &settings.browser;
        assert!(b.agent_access && b.auto_show_floating_preview);
        assert_eq!(b.default_viewport, crate::preview::Viewport::Fill);
        assert_eq!(
            (b.default_zoom, b.default_appearance.as_str()),
            (1.0, "system")
        );
        assert_eq!(
            (b.link_target.as_str(), b.search_engine.as_str()),
            ("system", "duckduckgo")
        );
        assert_eq!(b.search_template(), crate::preview::DEFAULT_SEARCH_URL);
        assert_eq!(
            (
                b.recording_frame_rate,
                b.recording_show_key_presses,
                b.recording_show_mouse_presses,
                settings.browser_artifacts_after_days
            ),
            (30, false, false, None)
        );
        let mut changed = settings.clone();
        changed.browser.search_engine = "custom".into();
        changed.browser.custom_search_url = "https://s.example/?q=%s".into();
        changed.browser.default_viewport = crate::preview::Viewport::Preset {
            id: "pixel-7".into(),
            width: 412,
            height: 915,
        };
        let text = serde_json::to_string(&changed).expect("json");
        let back: Settings = serde_json::from_str(&text).expect("parses");
        assert_eq!(back.browser, changed.browser);
        assert_eq!(back.browser.search_template(), "https://s.example/?q=%s");
        // A settings file from before the browser page has none of it.
        let old: Settings = serde_json::from_str("{}").expect("parses");
        assert_eq!(old.browser, BrowserSettings::default());
    }
}

#[cfg(test)]
mod background_tests {
    use super::*;

    fn load(home: &Path) -> Settings {
        load_checked(home, &crate::policy::ManagedPolicy::unmanaged()).0
    }

    #[test]
    fn a_broken_settings_file_is_set_aside_and_reported() {
        let home = tempfile::tempdir().expect("home");
        std::fs::write(path(home.path()), "{ nope").expect("write");
        let policy = crate::policy::ManagedPolicy::unmanaged();
        let (settings, aside) = load_checked(home.path(), &policy);
        let aside = aside.expect("reported");
        assert_eq!(aside, home.path().join("settings.invalid.json"));
        assert!(aside.exists() && !path(home.path()).exists());
        assert_eq!(settings, Settings::default());
        assert!(load_checked(home.path(), &policy).1.is_none());
    }

    #[test]
    fn an_old_git_fetch_interval_becomes_an_override() {
        let home = tempfile::tempdir().expect("home");
        std::fs::write(
            path(home.path()),
            r#"{"source_control":{"fetch_interval_secs":45}}"#,
        )
        .expect("write");
        let loaded = load(home.path());
        assert!(loaded.background_activity.is_custom());
        assert_eq!(loaded.background_activity.resolve().git_fetch_secs, 45);
        // The default value, and a file that already has a profile, change nothing.
        std::fs::write(
            path(home.path()),
            r#"{"source_control":{"fetch_interval_secs":30}}"#,
        )
        .expect("write");
        assert_eq!(load(home.path()).background_activity, Default::default());
        std::fs::write(
            path(home.path()),
            r#"{"background_activity":{"profile":"performance"},"source_control":{"fetch_interval_secs":45}}"#,
        )
        .expect("write");
        assert_eq!(
            load(home.path())
                .background_activity
                .resolve()
                .git_fetch_secs,
            15
        );
        assert!(Settings::default().provider_update_checks);
    }
}

#[cfg(test)]
mod naming_tests {
    use super::*;

    #[test]
    fn send_shortcut_needs_a_modifier_by_prompt() {
        assert!(!SendShortcut::Enter.requires_modifier("a\nb"));
        assert!(SendShortcut::ModEnter.requires_modifier("a"));
        assert!(!SendShortcut::ModEnterMultiline.requires_modifier("a"));
        assert!(SendShortcut::ModEnterMultiline.requires_modifier("a\nb"));
    }

    #[test]
    fn branch_naming_defaults_and_project_overrides() {
        let mut settings = Settings::default();
        assert_eq!(
            settings.branch_naming_mode,
            ochre_git::BranchNamingMode::Static
        );
        assert_eq!(settings.branch_name_prefix, "ochre");
        assert!(settings.thread_title_instructions.is_empty());
        settings.project_overrides.insert(
            "p1".into(),
            ProjectOverrides {
                branch_naming_mode: Some(ochre_git::BranchNamingMode::Custom),
                branch_name_instructions: Some("Use the issue id.".into()),
                thread_title_instructions: Some("Short.".into()),
                ..ProjectOverrides::default()
            },
        );
        let p = settings.for_project("p1");
        assert_eq!(p.branch_naming_mode, ochre_git::BranchNamingMode::Custom);
        assert_eq!(p.branch_name_instructions, "Use the issue id.");
        assert_eq!(p.thread_title_instructions, "Short.");
        assert_eq!(p.branch_name_prefix, "ochre");
        let back: Settings =
            serde_json::from_str(&serde_json::to_string(&settings).expect("json")).expect("parses");
        assert_eq!(back, settings);
    }
}

/// The `Settings::favorite_models` entry for a model: `provider|instance|model`, the instance
/// empty for a built-in provider.
pub fn favorite_model_key(kind: ProviderKind, instance: Option<&str>, slug: &str) -> String {
    format!("{kind:?}|{}|{slug}", instance.unwrap_or_default())
}
