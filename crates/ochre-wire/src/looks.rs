//! How Ochre looks and behaves, setting by setting: the part of the settings a client without the
//! `admin` scope is sent, what a browser may keep apart from the desktop, and what a window takes
//! from its own computer when it shows another one. The settings themselves hold tokens, commands
//! and paths, so nothing leaves the host this way until it is named here, one leaf at a time: a
//! field added to `Appearance` stays home too. `every_setting_is_sorted` asks for a decision about
//! each new field.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::policy::ManagedPolicy;
use crate::settings::*;
use crate::thread_notify::NotificationMode;

/// Whose a setting is when a browser shows it, or a window of another computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// The desktop's value is the default, sent to every client. A window on a paired machine
    /// goes by its own computer's.
    Shared,
    /// Like `Shared` for a browser, but about the threads and not the screen: a window on a
    /// paired machine goes by the machine's.
    Threads,
    /// Never sent to a client without `admin`; such a browser has a value of its own. A window
    /// keeps one for each paired machine.
    Private,
    /// Tied to one window or screen: every browser has its own, whatever its rights.
    Window,
    /// [`Self::Window`], but about the machine that is shown.
    Notice,
    /// About the computer somebody sits at. A browser is told nothing of it and changes nothing,
    /// and a paired machine neither.
    Device,
}

impl Kind {
    fn sent(self) -> bool {
        matches!(self, Self::Shared | Self::Threads)
    }

    fn window(self) -> bool {
        matches!(self, Self::Window | Self::Notice)
    }
}

/// Which settings a client keeps to itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keeps {
    /// A browser, with or without the right to change the desktop's settings.
    Browser { admin: bool },
    /// A window of another computer, for one machine it is paired with.
    Machine,
}

impl Keeps {
    fn own(self, kind: Kind) -> bool {
        match self {
            Self::Browser { admin } => kind.window() || !admin && kind != Kind::Device,
            Self::Machine => matches!(kind, Kind::Private | Kind::Notice),
        }
    }
}

/// What a window takes from the computer it is on, whichever machine it shows.
fn of_device(kind: Kind) -> bool {
    matches!(kind, Kind::Shared | Kind::Window | Kind::Device)
}

macro_rules! looks {
    ($( $kind:ident { $( $name:ident: $ty:ty = $($path:ident).+; )* } )*) => {
        /// Some of the settings that decide how Ochre looks and behaves. A setting that is not
        /// here is `None`: not sent, or not changed in this browser.
        #[derive(Clone, Debug, Default, PartialEq, Serialize)]
        pub struct Looks {
            $($(
                #[serde(skip_serializing_if = "Option::is_none")]
                pub $name: Option<$ty>,
            )*)*
        }

        impl Looks {
            fn from_map(mut map: Map<String, Value>) -> Self {
                Self {
                    $($(
                        $name: map
                            .remove(stringify!($name))
                            .and_then(|value| serde_json::from_value(value).ok()),
                    )*)*
                }
            }

            /// What every client may know of the host's settings.
            pub fn shared(settings: &Settings) -> Self {
                let mut looks = Self::default();
                $($(
                    if Kind::$kind.sent() {
                        looks.$name = Some(Clone::clone(&settings.$($path).+));
                    }
                )*)*
                looks
            }

            fn lay(&self, settings: &mut Settings, takes: impl Fn(Kind, &str) -> bool) {
                $($(
                    if let Some(value) = &self.$name
                        && takes(Kind::$kind, stringify!($($path).+))
                    {
                        settings.$($path).+ = Clone::clone(value);
                    }
                )*)*
            }

            fn note(
                &mut self,
                shown: &Settings,
                wanted: &Settings,
                default: &Settings,
                takes: impl Fn(Kind) -> bool,
            ) {
                $($(
                    if takes(Kind::$kind) && wanted.$($path).+ != shown.$($path).+ {
                        self.$name = (wanted.$($path).+ != default.$($path).+)
                            .then(|| Clone::clone(&wanted.$($path).+));
                    }
                )*)*
            }
        }

        impl Looks {
            /// These without the settings that have a value of the desktop's to go back to.
            pub fn without_shared(&self) -> Self {
                let mut rest = self.clone();
                $($(
                    if Kind::$kind.sent() {
                        rest.$name = None;
                    }
                )*)*
                rest
            }
        }

        /// Moves what differs between `shown` and `wanted` into `to`.
        fn carry(shown: &Settings, wanted: &Settings, to: &mut Settings, takes: impl Fn(Kind) -> bool) {
            $($(
                if takes(Kind::$kind) && wanted.$($path).+ != shown.$($path).+ {
                    to.$($path).+ = Clone::clone(&wanted.$($path).+);
                }
            )*)*
        }

        fn copy(from: &Settings, to: &mut Settings, takes: impl Fn(Kind) -> bool) {
            $($(
                if takes(Kind::$kind) {
                    to.$($path).+ = Clone::clone(&from.$($path).+);
                }
            )*)*
        }
    };
}

looks! {
    Shared {
        color_scheme: ColorScheme = appearance.color_scheme;
        light_theme: String = appearance.light_theme;
        dark_theme: String = appearance.dark_theme;
        contrast: u16 = appearance.contrast;
        chat_width: ChatWidth = appearance.chat_width;
        html_preview_width: HtmlPreviewWidth = appearance.html_preview_width;
        thread_details: bool = appearance.thread_details;
        thread_details_items: BTreeMap<String, bool> = appearance.thread_details_items;
        thread_details_order: Vec<String> = appearance.thread_details_order;
        sidebar_row_layout: BTreeMap<String, Vec<String>> = appearance.sidebar_row_layout;
        render_math: bool = appearance.render_math;
        glass_opacity: u8 = appearance.glass_opacity;
        themed_app_icon: bool = appearance.themed_app_icon;
        effort_display: EffortDisplay = appearance.effort_display;
        panel_animation_ms: u16 = appearance.panel_animation_ms;
        composer_context: bool = appearance.composer_context;
        interface_font: String = appearance.typography.interface_font;
        prompt_font: String = appearance.typography.prompt_font;
        code_font: String = appearance.typography.code_font;
        terminal_font: String = appearance.typography.terminal_font;
        interface_size: u8 = appearance.typography.interface_size;
        prompt_size: u8 = appearance.typography.prompt_size;
        code_size: u8 = appearance.typography.code_size;
        terminal_size: u8 = appearance.typography.terminal_size;
        word_wrap: bool = appearance.typography.word_wrap;
        separate_fonts: bool = appearance.typography.separate_fonts;
        language: String = language;
        timestamp_format: String = timestamp_format;

        project_sort_order: ProjectSortOrder = project_sort_order;
        project_grouping: ProjectGrouping = project_grouping;
        project_grouping_overrides: BTreeMap<String, ProjectGrouping> = project_grouping_overrides;
        working_shelf: bool = working_shelf;
        working_on_top: bool = working_on_top;
        hidden_navigation: Vec<String> = hidden_navigation;
        boring_sidebar: bool = boring_sidebar;
        boring_sidebar_multiline: bool = boring_sidebar_multiline;
        boring_sidebar_closed: BTreeSet<String> = boring_sidebar_closed;
        thread_group_tint: bool = thread_group_tint;
        thread_groups_toggled: Vec<String> = thread_groups_toggled;
        usage_limits_show_used: bool = usage_limits_show_used;
        usage_limits_open: BTreeMap<String, bool> = usage_limits_open;
        broadcast_mode: bool = broadcast_mode;

        tool_calls: ToolCalls = tool_calls;
        hidden_tools: HiddenTools = hidden_tools;
        composer_rich_text: bool = composer_rich_text;
        send_shortcut: SendShortcut = send_shortcut;
        follow_up: FollowUp = follow_up;
        show_skills_in_slash_menu: bool = show_skills_in_slash_menu;
        open_threads_at_last_user_message: bool = open_threads_at_last_user_message;
        side_thread_open_target: SideThreadOpenTarget = side_thread_open_target;
        pull_request_links_open_in_app: bool = pull_request_links_open_in_app;
        snooze_presets: Vec<SnoozePreset> = snooze_presets;
        screen_reader_announcements: ScreenReaderAnnouncements = screen_reader_announcements;
        screen_reader_window_title: bool = screen_reader_window_title;

        diff_layout: DiffLayout = diffs.layout;
        diff_ignore_whitespace: bool = diffs.ignore_whitespace;
        diff_hide_test_files: bool = diffs.hide_test_files;
        diff_file_tree: bool = diffs.file_tree;
        diff_color_scheme: DiffColorScheme = diffs.color_scheme;
        diff_files_collapsed: bool = diffs.files_collapsed;
        proactive_panels: bool = diffs.proactive_panels;

        confirm_thread_archive: bool = confirm_thread_archive;
        confirm_thread_unpin: bool = confirm_thread_unpin;
        confirm_thread_delete: bool = confirm_thread_delete;
        confirm_terminal_close: bool = confirm_terminal_close;
        notification_mode: NotificationMode = notification_mode;
        in_app_notifications: bool = in_app_notifications;
        notifications_only_when_needed: bool = notifications_only_when_needed;
    }
    // What new threads start with.
    Threads {
        default_permission_mode: ochre_core::PermissionMode = default_permission_mode;
        default_thread_env_mode: ThreadEnvMode = default_thread_env_mode;
        new_worktrees_start_from_origin: bool = new_worktrees_start_from_origin;
    }
    // Filters and saved views hold what the person typed.
    Private {
        pull_requests: PullRequestPagePrefs = pull_requests;
        issues: IssuePagePrefs = issues;
        usage_page: UsagePagePrefs = usage_page;
    }
    Window {
        right_panel_width: u16 = panel_widths.right_panel;
        explorer_width: u16 = panel_widths.explorer;
        diff_list_width: u16 = panel_widths.diff_list;
        terminal_height: u16 = panel_widths.terminal_height;
    }
    Notice {
        host_pressure_dismissals: Vec<crate::host_pressure::Dismissal> = appearance.host_pressure_dismissals;
    }
    Device {
        voice: crate::voice::VoiceSettings = voice;
        snap_shot: crate::snapshot::SnapShotSettings = snap_shot;
        confirm_quit: ConfirmQuit = confirm_quit;
        confirm_close_while_working: bool = confirm_close_while_working;
        link_target: String = browser.link_target;
    }
}

/// Field by field: a value another version wrote differently costs that one setting, not all.
impl<'de> Deserialize<'de> for Looks {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Map::deserialize(deserializer).map(Self::from_map)
    }
}

impl Looks {
    /// The settings a client that only knows these goes by.
    pub fn settings(&self) -> Settings {
        let mut settings = Settings::default();
        self.lay(&mut settings, |kind, _| kind.sent());
        settings
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Lays a client's own values over `settings`. With `admin` a browser changes the shared
    /// settings themselves, so only what belongs to its window is its own. A setting the policy
    /// locks stays as it is.
    pub fn apply_own(&self, settings: &mut Settings, keeps: Keeps, policy: &ManagedPolicy) {
        self.lay(settings, |kind, path| {
            let path: String = path.split_whitespace().collect();
            keeps.own(kind) && !policy.is_locked(&path)
        });
    }

    /// Takes in what a client changed from `shown` to `wanted`, and moves it out of `wanted`:
    /// what is left differs from `shown` only in what the host must be asked for. A setting put
    /// back to its `default` is no longer the client's own.
    pub fn take_own(
        &mut self,
        shown: &Settings,
        wanted: &mut Settings,
        default: &Settings,
        keeps: Keeps,
    ) {
        self.note(shown, wanted, default, |kind| keeps.own(kind));
        copy(shown, wanted, |kind| keeps.own(kind));
    }
}

/// Gives `settings` the window sizes of `from`.
pub fn copy_window(from: &Settings, settings: &mut Settings) {
    copy(from, settings, Kind::window);
}

/// `machine`'s settings as a window on `device` goes by them: how it looks, what it asks before,
/// and the microphone are the computer's somebody sits at; what the machine works with is its own.
pub fn with_device_half(mut machine: Settings, device: &Settings) -> Settings {
    copy(device, &mut machine, of_device);
    machine
}

/// Splits a change of such settings, from `shown` to `wanted`: what is about this computer goes
/// into `device`, and `wanted` is left with the machine's part alone. In place of this computer's
/// half, and of what a window keeps for each machine, it holds `machine`'s own: no value of this
/// computer is in it.
pub fn split_change(
    shown: &Settings,
    wanted: &mut Settings,
    device: &mut Settings,
    machine: &Settings,
) {
    carry(shown, wanted, device, of_device);
    copy(machine, wanted, |kind| {
        of_device(kind) || Keeps::Machine.own(kind)
    });
}

/// Does nothing. A field that is missing here does not compile: decide whose it is first. Named in
/// `looks!` it follows the rules above; otherwise it is the host's alone, which a window on a
/// paired machine then shows and changes *there*. Nothing about the person's own computer
/// (what it shows, plays, records or asks) may be left to that.
fn every_setting_is_sorted(settings: Settings) {
    let Settings {
        // In `looks!`.
        default_permission_mode: _,
        snooze_presets: _,
        confirm_thread_archive: _,
        confirm_thread_unpin: _,
        confirm_quit: _,
        open_threads_at_last_user_message: _,
        composer_rich_text: _,
        show_skills_in_slash_menu: _,
        screen_reader_announcements: _,
        screen_reader_window_title: _,
        project_sort_order: _,
        project_grouping: _,
        project_grouping_overrides: _,
        working_shelf: _,
        working_on_top: _,
        new_worktrees_start_from_origin: _,
        default_thread_env_mode: _,
        snap_shot: _,
        voice: _,
        notification_mode: _,
        in_app_notifications: _,
        notifications_only_when_needed: _,
        hidden_navigation: _,
        boring_sidebar: _,
        broadcast_mode: _,
        usage_limits_show_used: _,
        usage_limits_open: _,
        thread_group_tint: _,
        thread_groups_toggled: _,
        boring_sidebar_multiline: _,
        boring_sidebar_closed: _,
        tool_calls: _,
        hidden_tools: _,
        follow_up: _,
        send_shortcut: _,
        side_thread_open_target: _,
        confirm_terminal_close: _,
        confirm_close_while_working: _,
        confirm_thread_delete: _,
        usage_page: _,
        language: _,
        timestamp_format: _,
        pull_request_links_open_in_app: _,
        pull_requests: _,
        issues: _,
        appearance:
            Appearance {
                // In `looks!`.
                color_scheme: _,
                light_theme: _,
                dark_theme: _,
                contrast: _,
                chat_width: _,
                html_preview_width: _,
                thread_details: _,
                render_math: _,
                glass_opacity: _,
                themed_app_icon: _,
                effort_display: _,
                panel_animation_ms: _,
                composer_context: _,
                thread_details_items: _,
                thread_details_order: _,
                host_pressure_dismissals: _,
                sidebar_row_layout: _,
                typography:
                    Typography {
                        // In `looks!`.
                        interface_font: _,
                        prompt_font: _,
                        code_font: _,
                        terminal_font: _,
                        interface_size: _,
                        prompt_size: _,
                        code_size: _,
                        terminal_size: _,
                        word_wrap: _,
                        separate_fonts: _,
                    },
            },
        browser:
            BrowserSettings {
                // In `looks!`.
                link_target: _,
                // The host's alone.
                agent_access: _,
                auto_show_floating_preview: _,
                default_viewport: _,
                default_zoom: _,
                default_appearance: _,
                search_engine: _,
                custom_search_url: _,
                recording_frame_rate: _,
                recording_show_key_presses: _,
                recording_show_mouse_presses: _,
                profiles: _,
                default_profile_id: _,
            },
        diffs:
            Diffs {
                // In `looks!`.
                layout: _,
                ignore_whitespace: _,
                hide_test_files: _,
                file_tree: _,
                color_scheme: _,
                files_collapsed: _,
                proactive_panels: _,
            },
        panel_widths:
            PanelWidths {
                // In `looks!`.
                right_panel: _,
                explorer: _,
                diff_list: _,
                terminal_height: _,
            },
        // The host's alone.
        environment_name: _,
        default_provider: _,
        default_model: _,
        default_effort: _,
        fallback_model: _,
        text_generation_model: _,
        response_streaming: _,
        add_project_base_directory: _,
        ghq_clone_layout: _,
        continue_threads_after_restart: _,
        merge_method: _,
        last_merge_method: _,
        remove_agent_credits_on_merge: _,
        model_prefs: _,
        text_generators: _,
        secret_providers: _,
        offered_scm: _,
        worktrees_dir: _,
        auto_pull: _,
        webhook: _,
        providers: _,
        acp_agents: _,
        antigravity: _,
        auto_titles: _,
        branch_naming_mode: _,
        branch_name_prefix: _,
        branch_name_instructions: _,
        thread_title_instructions: _,
        thread_groups_enabled: _,
        workflows_enabled: _,
        workflow_skipped_runs_kept: _,
        last_editor: _,
        open_in: _,
        favorite_models: _,
        keep_awake_while_agents_work: _,
        prompt_suggestions: _,
        background_compaction: _,
        background_activity: _,
        provider_update_checks: _,
        auto_update_providers: _,
        source_control: _,
        worktree_cleanup: _,
        browser_artifacts_after_days: _,
        auto_settle_on_merge: _,
        auto_settle_after_days: _,
        auto_settle_keep_prs: _,
        idle_compaction: _,
        auto_resume_limited: _,
        snooze_limited: _,
        mcp_servers: _,
        disabled_skills: _,
        disabled_agent_mcp_servers: _,
        project_overrides: _,
        source_hosts: _,
        usage_retention_days: _,
        usage_price_overrides: _,
        usage_model_aliases: _,
        usage_model_filter: _,
        usage_access: _,
        onboarding_completed_at: _,
    } = settings;
}
const _: fn(Settings) = every_setting_is_sorted;

#[cfg(test)]
#[path = "looks_tests.rs"]
mod tests;
