#![expect(clippy::unwrap_used, reason = "tests")]

use super::*;
use serde::de::DeserializeOwned;
use serde_json::json;

#[track_caller]
fn of<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

/// Every setting filled in, and `PRIVATE` in whatever a client without `admin` must not learn.
/// No `..Default`: a new setting has to be given a value here.
pub(crate) fn filled() -> Settings {
    let choice = json!({ "provider": "claude-code", "generator": "PRIVATE", "model": "PRIVATE" });
    let list = json!({ "q": "PRIVATE", "host": "PRIVATE" });
    let view = json!([{ "id": "PRIVATE", "name": "PRIVATE", "preferences": list }]);
    let word = json!([{ "term": "PRIVATE", "aliases": ["PRIVATE"] }]);
    let agent = json!({
        "binary": "/PRIVATE", "args": ["--key=PRIVATE"], "env": { "PRIVATE": "PRIVATE" },
        "display_name": "PRIVATE", "accent": "PRIVATE",
        "sensitive_env": { "PRIVATE": { "source": "local" } },
    });
    let server = json!({ "transport": {
        "type": "http", "url": "https://PRIVATE/", "headers": [{ "name": "PRIVATE", "value": "PRIVATE" }],
    } });
    Settings {
        environment_name: "PRIVATE".into(),
        default_provider: ochre_core::ProviderKind::Codex,
        default_model: Some("PRIVATE".into()),
        default_effort: Some("PRIVATE".into()),
        default_permission_mode: ochre_core::PermissionMode::Supervised,
        fallback_model: of(choice.clone()),
        text_generation_model: of(choice),
        response_streaming: of(json!("turn")),
        snooze_presets: vec![SnoozePreset::After { minutes: 5 }],
        add_project_base_directory: "/PRIVATE".into(),
        ghq_clone_layout: true,
        continue_threads_after_restart: false,
        confirm_thread_archive: true,
        confirm_thread_unpin: true,
        confirm_quit: ConfirmQuit::Direct,
        open_threads_at_last_user_message: true,
        composer_rich_text: false,
        show_skills_in_slash_menu: false,
        screen_reader_announcements: ScreenReaderAnnouncements::Everything,
        screen_reader_window_title: true,
        project_sort_order: ProjectSortOrder::Manual,
        project_grouping: ProjectGrouping::Separate,
        project_grouping_overrides: of(json!({ "p1": "repository" })),
        working_shelf: false,
        working_on_top: true,
        merge_method: Some(MergeMethod::Squash),
        last_merge_method: Some(MergeMethod::Squash),
        remove_agent_credits_on_merge: true,
        model_prefs: of(json!({ "codex": { "hidden": ["PRIVATE"] } })),
        text_generators: of(json!([{
            "id": "PRIVATE", "kind": "anthropic", "name": "PRIVATE", "base_url": "https://PRIVATE/",
        }])),
        secret_providers: of(json!({ "PRIVATE": {
            "kind": "PRIVATE", "label": "PRIVATE", "account": "PRIVATE",
        } })),
        offered_scm: of(json!({ "PRIVATE": true })),
        worktrees_dir: Some("/PRIVATE".into()),
        new_worktrees_start_from_origin: false,
        default_thread_env_mode: ThreadEnvMode::Worktree,
        auto_pull: true,
        webhook: of(json!({ "url": "https://PRIVATE/", "token": "PRIVATE" })),
        providers: of(json!({ "codex": agent })),
        acp_agents: of(json!([{
            "id": "PRIVATE", "label": "PRIVATE", "source": { "type": "local", "command": "/PRIVATE" },
            "args": ["PRIVATE"], "env": { "PRIVATE": "PRIVATE" },
        }])),
        antigravity: of(json!({ "auth_method": "PRIVATE", "gcp_project": "PRIVATE" })),
        snap_shot: of(json!({ "enabled": true })),
        voice: of(
            json!({ "custom_words": word, "correction_word": "PRIVATE", "model_id": "PRIVATE" }),
        ),
        auto_titles: false,
        appearance: Appearance {
            color_scheme: ColorScheme::Dark,
            light_theme: "paper".into(),
            dark_theme: "night".into(),
            contrast: 120,
            chat_width: ChatWidth::Wide,
            html_preview_width: HtmlPreviewWidth::Full,
            thread_details: false,
            render_math: true,
            glass_opacity: 60,
            themed_app_icon: false,
            effort_display: EffortDisplay::Bars,
            panel_animation_ms: 100,
            composer_context: true,
            typography: Typography {
                interface_font: "Font A".into(),
                prompt_font: "Font B".into(),
                code_font: "Font C".into(),
                terminal_font: "Font D".into(),
                interface_size: 18,
                prompt_size: 15,
                code_size: 14,
                terminal_size: 13,
                word_wrap: false,
                separate_fonts: true,
            },
            thread_details_items: of(json!({ "usage": false })),
            thread_details_order: vec!["usage".into()],
            host_pressure_dismissals: of(json!([{ "kind": "PRIVATE" }])),
            sidebar_row_layout: of(json!({ "top": ["title"] })),
        },
        branch_naming_mode: crate::git::BranchNamingMode::Custom,
        branch_name_prefix: "PRIVATE".into(),
        branch_name_instructions: "PRIVATE".into(),
        thread_title_instructions: "PRIVATE".into(),
        notification_mode: NotificationMode::Sound,
        in_app_notifications: true,
        notifications_only_when_needed: true,
        hidden_navigation: vec!["usage".into()],
        boring_sidebar: true,
        broadcast_mode: true,
        thread_groups_enabled: true,
        usage_limits_show_used: true,
        usage_limits_open: of(json!({ "claude": true })),
        thread_group_tint: true,
        thread_groups_toggled: vec!["inbox:g1".into()],
        workflows_enabled: true,
        workflow_skipped_runs_kept: 7,
        boring_sidebar_multiline: true,
        boring_sidebar_closed: ["p1".to_owned()].into(),
        last_editor: Some("PRIVATE".into()),
        open_in: of(json!({ "programs": [{
            "id": "PRIVATE", "name": "PRIVATE", "path": "/PRIVATE", "args": "PRIVATE",
        }] })),
        favorite_models: vec!["Codex|PRIVATE|PRIVATE".into()],
        browser: of(json!({
            "custom_search_url": "https://PRIVATE/", "default_profile_id": "PRIVATE",
            "profiles": [{ "id": "PRIVATE", "name": "PRIVATE" }],
        })),
        tool_calls: ToolCalls::Zen,
        hidden_tools: HiddenTools {
            commands: false,
            ..HiddenTools::default()
        },
        follow_up: FollowUp::Queue,
        send_shortcut: SendShortcut::ModEnter,
        side_thread_open_target: SideThreadOpenTarget::Main,
        diffs: Diffs {
            layout: DiffLayout::Split,
            ignore_whitespace: false,
            hide_test_files: true,
            file_tree: false,
            color_scheme: DiffColorScheme::BlueOrange,
            files_collapsed: false,
            proactive_panels: true,
        },
        panel_widths: PanelWidths {
            right_panel: 901,
            explorer: 902,
            diff_list: 903,
            terminal_height: 904,
        },
        confirm_terminal_close: false,
        confirm_close_while_working: false,
        confirm_thread_delete: false,
        keep_awake_while_agents_work: false,
        prompt_suggestions: true,
        background_compaction: true,
        background_activity: of(json!({ "profile": "performance" })),
        provider_update_checks: false,
        auto_update_providers: true,
        source_control: of(json!({
            "custom_instructions": "PRIVATE", "writer_model": "PRIVATE",
            "review_guide_model": "PRIVATE", "review_guide_instructions": "PRIVATE",
        })),
        worktree_cleanup: of(json!({ "on_delete": true })),
        browser_artifacts_after_days: Some(3),
        auto_settle_on_merge: false,
        auto_settle_after_days: Some(3),
        auto_settle_keep_prs: true,
        idle_compaction: of(json!("off")),
        auto_resume_limited: true,
        snooze_limited: true,
        mcp_servers: of(json!({ "PRIVATE": server })),
        disabled_skills: vec!["PRIVATE".into()],
        disabled_agent_mcp_servers: vec!["PRIVATE".into()],
        project_overrides: of(json!({ "PRIVATE": { "branch_name_prefix": "PRIVATE" } })),
        source_hosts: of(json!({ "PRIVATE": { "email": "PRIVATE" } })),
        usage_retention_days: None,
        usage_price_overrides: of(json!({ "PRIVATE": {
            "inputCostPerMillionTokens": 1.0, "outputCostPerMillionTokens": 1.0,
        } })),
        usage_model_aliases: of(json!({ "PRIVATE": "PRIVATE" })),
        usage_model_filter: of(json!({ "include": [{ "model": "PRIVATE" }] })),
        usage_access: of(json!({ "PRIVATE": "PRIVATE" })),
        usage_page: UsagePagePrefs {
            metric: "PRIVATE".into(),
            ..UsagePagePrefs::default()
        },
        onboarding_completed_at: Some("PRIVATE".into()),
        language: "de".into(),
        timestamp_format: "24-hour".into(),
        pull_request_links_open_in_app: false,
        pull_requests: of(json!({ "list": list, "views": view })),
        issues: of(json!({ "list": list, "views": view })),
    }
}

/// Every setting that leaves the host for a client without `admin`, by its name on the wire.
/// Adding one is a decision: it must be no token, command, path, address or typed text.
const SENT: [&str; 71] = [
    "color_scheme",
    "light_theme",
    "dark_theme",
    "contrast",
    "chat_width",
    "html_preview_width",
    "thread_details",
    "thread_details_items",
    "thread_details_order",
    "sidebar_row_layout",
    "render_math",
    "glass_opacity",
    "themed_app_icon",
    "effort_display",
    "panel_animation_ms",
    "composer_context",
    "interface_font",
    "prompt_font",
    "code_font",
    "terminal_font",
    "interface_size",
    "prompt_size",
    "code_size",
    "terminal_size",
    "word_wrap",
    "separate_fonts",
    "language",
    "timestamp_format",
    "project_sort_order",
    "project_grouping",
    "project_grouping_overrides",
    "working_shelf",
    "working_on_top",
    "hidden_navigation",
    "boring_sidebar",
    "boring_sidebar_multiline",
    "boring_sidebar_closed",
    "thread_group_tint",
    "thread_groups_toggled",
    "usage_limits_show_used",
    "usage_limits_open",
    "broadcast_mode",
    "tool_calls",
    "hidden_tools",
    "composer_rich_text",
    "send_shortcut",
    "follow_up",
    "show_skills_in_slash_menu",
    "open_threads_at_last_user_message",
    "side_thread_open_target",
    "pull_request_links_open_in_app",
    "snooze_presets",
    "screen_reader_announcements",
    "screen_reader_window_title",
    "diff_layout",
    "diff_ignore_whitespace",
    "diff_hide_test_files",
    "diff_file_tree",
    "diff_color_scheme",
    "diff_files_collapsed",
    "proactive_panels",
    "confirm_thread_archive",
    "confirm_thread_unpin",
    "confirm_thread_delete",
    "confirm_terminal_close",
    "notification_mode",
    "in_app_notifications",
    "notifications_only_when_needed",
    "default_permission_mode",
    "default_thread_env_mode",
    "new_worktrees_start_from_origin",
];

fn names(looks: &Looks) -> Vec<String> {
    let value = serde_json::to_value(looks).unwrap();
    value.as_object().unwrap().keys().cloned().collect()
}

#[test]
fn only_named_settings_are_shared_and_nothing_private_is_in_them() {
    let settings = filled();
    let everything = serde_json::to_string(&settings).unwrap();
    assert!(everything.matches("PRIVATE").count() > 80);
    let shared = Looks::shared(&settings);
    let sent = serde_json::to_string(&shared).unwrap();
    assert!(!sent.contains("PRIVATE"), "{sent}");
    let mut expected: Vec<String> = SENT.iter().map(|s| (*s).to_owned()).collect();
    expected.sort();
    assert_eq!(names(&shared), expected);
}

#[test]
fn what_is_shared_arrives_and_the_rest_is_ochres_own_default() {
    let settings = filled();
    let sent = serde_json::to_string(&Looks::shared(&settings)).unwrap();
    let arrived = serde_json::from_str::<Looks>(&sent).unwrap();
    assert_eq!(arrived, Looks::shared(&settings));
    let shown = arrived.settings();
    assert_eq!(Looks::shared(&shown), arrived);
    let mut rest = shown.clone();
    copy(&Settings::default(), &mut rest, |_| true);
    assert_eq!(rest, Settings::default());
    assert_eq!(shown.panel_widths, PanelWidths::default());
}

#[test]
fn a_value_of_another_version_costs_only_its_own_setting() {
    let looks: Looks = of(json!({
        "color_scheme": "sepia", "language": "de", "contrast": null, "from_the_future": [1],
    }));
    let expected = Looks {
        language: Some("de".into()),
        ..Looks::default()
    };
    assert_eq!(looks, expected);
}

#[test]
fn own_values_are_what_was_changed_and_go_when_put_back() {
    let host = Settings {
        language: "de".into(),
        working_shelf: false,
        ..Settings::default()
    };
    let mut own = Looks::default();
    let mut wanted = host.clone();
    wanted.language = "fr".into();
    wanted.panel_widths.right_panel = 700;
    wanted.auto_pull = true;
    own.take_own(&host, &mut wanted, &host, Keeps::Browser { admin: false });
    assert_eq!(names(&own), ["language", "right_panel_width"]);
    // What is left is for the host.
    let asked = Settings {
        auto_pull: true,
        ..host.clone()
    };
    assert_eq!(wanted, asked);

    let mut shown = host.clone();
    own.apply_own(
        &mut shown,
        Keeps::Browser { admin: false },
        &ManagedPolicy::unmanaged(),
    );
    assert_eq!(
        (shown.language.as_str(), shown.panel_widths.right_panel),
        ("fr", 700)
    );
    let mut back = shown.clone();
    back.language = "de".into();
    own.take_own(&shown, &mut back, &host, Keeps::Browser { admin: false });
    assert_eq!(names(&own), ["right_panel_width"]);
}

#[test]
fn an_admin_browser_keeps_only_what_belongs_to_its_window() {
    let host = filled();
    let mut wanted = host.clone();
    wanted.language = "fr".into();
    wanted.panel_widths.explorer = 200;
    let mut own = Looks::default();
    own.take_own(&host, &mut wanted, &host, Keeps::Browser { admin: true });
    assert_eq!(names(&own), ["explorer_width"]);
    assert_eq!(wanted.language, "fr");
    assert_eq!(wanted.panel_widths, host.panel_widths);
}

#[test]
fn a_locked_setting_beats_a_browsers_own() {
    let policy = ManagedPolicy::from_document(
        "policy.json",
        Some(of(json!({
            "schemaVersion": 1,
            "organization": "Example Corp",
            "settings": { "appearance.contrast": { "value": 150, "locked": true } },
        }))),
    )
    .unwrap();
    assert!(policy.is_locked("appearance.contrast"));
    let own = Looks {
        contrast: Some(90),
        language: Some("fr".into()),
        ..Looks::default()
    };
    let mut settings = Settings::default();
    settings.appearance.contrast = 150;
    own.apply_own(&mut settings, Keeps::Browser { admin: false }, &policy);
    assert_eq!(
        (settings.appearance.contrast, settings.language.as_str()),
        (150, "fr")
    );
}

/// One window on two computers: this one, with every setting filled in, and a paired machine.
#[test]
fn a_paired_machine_gets_and_gives_its_own_half_only() {
    let (device, machine) = (filled(), Settings::default());
    let shown = with_device_half(machine.clone(), &device);
    // How the window looks and what it records is this computer's, what it works with is not.
    assert_eq!(shown.language, device.language);
    assert_eq!(shown.voice, device.voice);
    assert_eq!(shown.snap_shot, device.snap_shot);
    assert_eq!(shown.panel_widths, device.panel_widths);
    assert_eq!(shown.providers, machine.providers);
    assert_eq!(shown.pull_requests, machine.pull_requests);
    assert_eq!(
        shown.default_permission_mode,
        machine.default_permission_mode
    );

    let mut wanted = shown.clone();
    wanted.language = "fr".into();
    wanted.voice.streaming = !shown.voice.streaming;
    wanted.auto_pull = true;
    wanted.usage_page.window_days = 7;
    let mut here = device.clone();
    split_change(&shown, &mut wanted, &mut here, &machine);
    // Whatever goes to the machine is what it said itself, and the one change.
    let asked = Settings {
        auto_pull: true,
        ..machine
    };
    assert_eq!(wanted, asked);
    let mut kept = device;
    kept.language = "fr".into();
    kept.voice.streaming = !kept.voice.streaming;
    assert_eq!(here, kept);
}
