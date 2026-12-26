//! How Ochre looks and behaves, setting by setting: the part of the settings a client without the
//! `admin` scope is sent, and what a browser may keep apart from the desktop. The settings
//! themselves hold tokens, commands and paths, so nothing leaves the host this way until it is
//! named here, one leaf at a time: a field added to `Appearance` stays home too.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::policy::ManagedPolicy;
use crate::settings::*;
use crate::thread_notify::NotificationMode;

/// Whose a setting is when a browser shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// The desktop's value is the default, sent to every client.
    Shared,
    /// Never sent to a client without `admin`; such a browser has a value of its own.
    Private,
    /// Tied to one window or screen: every browser has its own, whatever its rights.
    Window,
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
                    if Kind::$kind == Kind::Shared {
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
                    if Kind::$kind == Kind::Shared {
                        rest.$name = None;
                    }
                )*)*
                rest
            }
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
        host_pressure_dismissals: Vec<crate::host_pressure::Dismissal> = appearance.host_pressure_dismissals;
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
        self.lay(&mut settings, |kind, _| kind == Kind::Shared);
        settings
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Lays a browser's own values over `settings`. With `admin` the browser changes the shared
    /// settings themselves, so only what belongs to its window is its own. A setting the policy
    /// locks stays as it is.
    pub fn apply_own(&self, settings: &mut Settings, admin: bool, policy: &ManagedPolicy) {
        self.lay(settings, |kind, path| {
            let path: String = path.split_whitespace().collect();
            own(kind, admin) && !policy.is_locked(&path)
        });
    }

    /// Takes in what a browser changed from `shown` to `wanted`, and moves it out of `wanted`:
    /// what is left differs from `shown` only in what the host must be asked for. A setting put
    /// back to its `default` is no longer the browser's own.
    pub fn take_own(
        &mut self,
        shown: &Settings,
        wanted: &mut Settings,
        default: &Settings,
        admin: bool,
    ) {
        self.note(shown, wanted, default, |kind| own(kind, admin));
        copy(shown, wanted, |kind| own(kind, admin));
    }
}

fn own(kind: Kind, admin: bool) -> bool {
    kind == Kind::Window || !admin
}

/// Gives `settings` the window sizes of `from`.
pub fn copy_window(from: &Settings, settings: &mut Settings) {
    copy(from, settings, |kind| kind == Kind::Window);
}

#[cfg(test)]
#[path = "looks_tests.rs"]
mod tests;
