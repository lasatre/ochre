//! Ochre's native desktop interface. Engine work stays on Tokio; Rune owns only UI state.

mod a11y_ui;
mod access_ui;
mod acp_ui;
mod actions;
#[cfg(not(target_arch = "wasm32"))]
mod add_to_machine;
mod annotation;
mod annotation_card;
mod antigravity_ui;
mod app;
mod app_icon;
mod app_menu;
mod appearance_ui;
mod archive_page;
mod assistant_streaming;
mod attachments;
mod auth_ui;
#[cfg(not(target_arch = "wasm32"))]
mod auto_balance;
mod background_ui;
mod background_work_ui;
mod boring_sidebar;
mod branch_banner;
mod branches;
mod broadcast;
mod browser_agent;
mod browser_annotate;
mod browser_auth;
mod browser_capture;
mod browser_float;
mod browser_popout;
mod browser_profiles;
mod browser_settings;
mod browser_tools;
mod browser_tools_view;
mod browser_ui;
mod browser_view;
mod changed_file_kind;
mod chat_links;
mod chat_media;
mod client_calls;
mod clock;
mod code_block;
mod commands;
mod compact;
mod composer;
mod composer_extras;
mod composer_memory;
mod connection_ui;
mod cpu_canvas;
mod database_notice_ui;
mod details_blocks;
mod details_items;
mod details_layout;
mod diagnostics_ui;
mod dialog;
mod dialogs;
mod diff_sources;
mod diff_view;
#[cfg(not(target_arch = "wasm32"))]
mod draft_machine;
mod emoji_aliases;
mod empty_page;
#[cfg(test)]
mod fake_host;
mod fanout;
mod fields;
mod file_comments;
mod file_drafts;
mod file_menus;
mod files;
mod find;
mod folders;
mod fork_command;
mod frame;
mod fuzzy;
mod git_actions;
mod goal_ui;
mod groups_ui;
mod held_keys;
mod host_fs;
mod host_links;
mod host_runner;
#[cfg(test)]
mod hostile_host_tests;
mod html_capture;
mod html_dialog;
mod html_row;
mod icons;
mod inline_attachments;
mod issue_api;
mod issue_detail;
mod issue_page;
mod issue_settings;
mod keybindings_ui;
mod keys;
mod labels;
mod layout;
mod licenses_ui;

mod cli_path;
mod close_ui;
mod draw_guard;
mod lightbox;
mod link_pr_ui;
mod linked_search;
mod links_ui;
#[cfg(not(target_arch = "wasm32"))]
mod machine_filter;
mod machine_load;
#[cfg(not(target_arch = "wasm32"))]
mod machines;
#[cfg(target_arch = "wasm32")]
#[path = "machines_stub.rs"]
mod machines;
#[cfg(not(target_arch = "wasm32"))]
mod machines_ssh;
#[cfg(not(target_arch = "wasm32"))]
mod machines_ui;
mod mcp_app_ui;
mod mcp_sign_in_ui;
mod mcp_use_ui;
mod md;
mod md_marks;
mod media_cache;
mod media_player;
mod message_actions;
mod model_picker;
mod motion;
#[cfg(not(target_arch = "wasm32"))]
mod native;
mod network_ui;
mod notify_ui;
mod now_rows;
mod open_in;
mod open_in_settings;
mod outage;
mod output_box;
#[cfg(target_os = "linux")]
mod own_frame;
mod own_settings;
mod owner;
#[cfg(target_arch = "wasm32")]
mod page;
mod page_platform;
mod page_popup;
mod page_surface;
mod palette;
mod pasted_keys;
mod pasted_secret;
mod plan_card;
pub mod platform;
mod pr_api;
mod pr_artifacts;
mod pr_checkout_dialog;
mod pr_code;
mod pr_detail;
mod pr_edit;
mod pr_filters;
mod pr_guide;
mod pr_handoffs;
mod pr_page;
mod pr_reactions;
mod pr_stack;
mod pr_tabs;
mod pr_watch_ui;
mod pressure_notice;
mod proactive_ui;
mod process_monitor_ui;
mod project_groups;
mod projects;
mod prompt_link_ui;
mod prompt_suggestion;
mod provider_banner;
mod provider_instance_ui;
mod provider_models_ui;
mod provider_switch;
mod read_aloud_audio;
mod read_aloud_text;
mod read_aloud_ui;
mod recent_threads;
mod relationships_ui;
mod reply_html;
mod repositories_ui;
mod resize;
mod review;
mod review_ui;
mod row_layout;
mod schedules_ui;
mod scm_hosts_ui;

mod scope_picker;
mod scratch_ui;
mod screen_sleep;
#[cfg(test)]
mod scroll_tests;
mod search;
mod secret_card;
mod secrets_ui;
mod sent_now;
mod servers_ui;
mod settings_dialogs;
mod settings_models;
mod settings_rows;
mod settings_search;
mod settings_view;
mod setup_card;
mod shelf;
mod side_chat_ui;
mod sidebar;
mod sidebar_list;
mod sleep;
mod snap_shot_ui;
mod snooze_ui;
mod start_screen;
mod status_icon;
mod stop_key;
mod stream_filter;
mod task_news_ui;
mod terminal_keys;
mod terminal_links;

mod source_hosts_ui;
mod terminal_view;
mod terminals;
#[cfg(test)]
mod test_home;
mod text_generators_ui;
mod theme;
mod theme_collections;
mod theme_editor;
mod theme_search;
mod thoughts;
mod thread_find;
mod thread_focus;
mod thread_loading;
mod thread_menu;
mod thread_select;
mod thread_source;
mod timeline_follow;
mod timeline_minimap;
mod tool_diff;
mod tool_names;
mod tool_sentences;
mod tools_ui;
mod triage_ui;
mod turn_fold;
mod usage;
mod usage_page;
mod view;
mod viewed_images;
#[cfg(not(target_arch = "wasm32"))]
mod voice_dialogs;
#[cfg(not(target_arch = "wasm32"))]
mod voice_page;
#[cfg(not(target_arch = "wasm32"))]
mod voice_pill;
#[cfg(target_arch = "wasm32")]
mod voice_stub;
#[cfg(not(target_arch = "wasm32"))]
mod voice_ui;
#[cfg(target_arch = "wasm32")]
use voice_stub::{voice_dialogs, voice_page, voice_pill, voice_ui};
mod command_label;
mod project_monogram;
mod welcome;
mod welcome_projects;
mod welcome_terminal;
mod work_log;
mod workflow_inbox;
mod workflows_ui;
mod workspace_sync;
mod workspace_ui;

use anyhow::anyhow;
use rune::AppSpec;

use app::AppState;
#[cfg(not(target_arch = "wasm32"))]
pub use machines::OtherMachines;
#[cfg(not(target_arch = "wasm32"))]
pub use native::{ClosingStops, NativePlatform, Requests};
pub use notify_ui::{Activation, SystemToast};
#[cfg(target_arch = "wasm32")]
pub use page::{forget_page_key, page_key_header};
pub use page_platform::{Browser, MemoryFiles};
pub use platform::{Capabilities, Cue, Platform, StubPlatform, VoiceFake};
#[cfg(not(target_arch = "wasm32"))]
pub use platform::{MachinePlatform, WindowRequest};

/// The AppUserModelID of the installer's Start menu shortcut.
#[cfg(windows)]
pub(crate) const APP_USER_MODEL_ID: &str = "lasatre.Ochre";
/// The executable's icon resource, the first one winresource embeds.
#[cfg(windows)]
const ICON_RESOURCE: u16 = 1;

fn overridden_init() -> AppState {
    unreachable!("App::init supplies the engine and runtime")
}

#[cfg(target_os = "linux")]
fn config_dir(platform: &dyn Platform) -> Option<std::path::PathBuf> {
    platform
        .env("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| Some(platform.home_dir()?.join(".config")))
}

/// The app of one window: what both [`run`] and a browser page start.
fn app(
    client: ochre_client::Client,
    platform: std::sync::Arc<dyn Platform>,
    #[cfg(not(target_arch = "wasm32"))] others: Option<OtherMachines>,
) -> rune::App<AppState> {
    let spec = AppSpec {
        setup: Some(AppState::setup),
        poll: Some(AppState::poll),
        on_key: Some(AppState::handle_global_key),
        ..AppSpec::new("Ochre", (1280.0, 800.0), overridden_init, view::view)
    };
    // A headless run that stands in for a phone's browser has no window of its own.
    #[cfg(any(windows, target_os = "linux"))]
    let own_frame = platform
        .env("OCHRE_UI_PHONE")
        .is_none_or(|pinned| !layout::parse_pinned(&pinned).0);
    #[cfg(target_os = "linux")]
    let config_dir = config_dir(&*platform);
    let handle = std::sync::Arc::new(std::sync::OnceLock::new());
    let own_handle = handle.clone();
    let screen_off = screen_sleep::ScreenOff::default();
    let own_screen = screen_off.clone();
    #[cfg(not(target_arch = "wasm32"))]
    let screen_platform = platform.clone();
    let app = rune::App::new(spec)
        .on_focus(|state, focused, tx| {
            if !focused {
                state.extra.held.clear();
                state.recent_cancel();
                state.dismiss_menu(tx);
            }
            state.window_focus_changed(focused);
            if focused {
                state.machines_nudge();
            }
            state.notify_focus_changed(focused);
            state.each_parked(|state| state.parked_focus_changed(focused));
            if focused {
                state.refocus_composer(tx);
            }
        })
        .on_modifiers(|state, mods, tx| {
            if !mods.ctrl {
                state.extra.held.ctrl_released();
            }
            if state.recent.is_open() && !mods.ctrl {
                state.recent_commit(tx);
            }
            let speed = mods.shift && !mods.cmd && !mods.ctrl && !mods.alt && !mods.logo;
            if state.pr.speed_mode != speed {
                state.pr.speed_mode = speed;
            }
        })
        .on_visibility(|state, visible, _| state.window_visibility_changed(visible))
        .on_ime(AppState::page_ime)
        .on_close(|state, tx| {
            state.browser_popouts_close_all(tx);
            state.each_parked(|state| state.browser_popouts_close_all(&mut *tx));
        })
        .init(move || {
            // First-run setup belongs to the host's own window: a remote window starts with an
            // empty replica (so it would always look like a first run) and may not write the
            // host's settings.
            let local = platform.capabilities().local_files;
            let mut state = AppState::new(client, platform);
            state.handle = own_handle;
            state.screen_off = own_screen;
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(others) = others {
                state.attach_machines(others);
            }
            if local {
                state.first_run_gate();
            }
            ochre_client::trace::mark("state-ready");
            state
        });
    let window = app.handle();
    let _ = handle.set(window.clone());
    #[cfg(not(target_arch = "wasm32"))]
    let mut screen_watch = Some((screen_platform, window.clone(), screen_off));
    #[cfg(target_arch = "wasm32")]
    drop(screen_off);
    let app = app.on_gpu_fallback(move |_| window.update(|state, _| state.stay_on_cpu()));
    // The window handle is for the web views' parent; a page has neither (and rune's web target
    // refuses an app that asks for native window hooks).
    #[cfg(windows)]
    let app = if own_frame {
        app.titlebar(rune::Titlebar::new(frame::HEIGHT))
    } else {
        app
    };
    #[cfg(target_os = "linux")]
    let (app, buttons) = if own_frame && native::desktop::draws_own_frame() {
        own_frame::turn_on();
        let window = app.handle();
        let watch = native::desktop::watch_buttons(config_dir.as_deref(), move |layout| {
            window.update(|_, _| own_frame::set_layout(layout));
        });
        let bare = rune::WindowOptions {
            borderless: true,
            ..Default::default()
        };
        (app.window_options(bare), watch)
    } else {
        (app, None)
    };
    #[cfg(not(target_arch = "wasm32"))]
    let app = app
        .on_window(move |shown| {
            // The desktop's buttons are followed as long as the window is open.
            #[cfg(target_os = "linux")]
            let _ = &buttons;
            browser_ui::register_window(shown);
            if let Some((platform, window, screen)) = screen_watch.take() {
                let app = window.clone();
                platform.watch_requests(Box::new(move |request| match request {
                    platform::WindowRequest::Raise(token) => {
                        app.activate(token.unwrap_or_default());
                    }
                    platform::WindowRequest::Quit => app.quit(),
                }));
                platform.watch_screen(Box::new(move |on| {
                    if screen.set(!on) {
                        window.update(|_, _| {});
                    }
                }));
            }
        })
        .on_close_request(|state, tx| {
            // Windows ending the session, or an installer, is never held up. It does not come
            // this way (rune answers `WM_QUERYENDSESSION` and quits), but a close it sends
            // after that would.
            if !rune::quitting() && state.ask_before_close(tx) {
                rune::CloseResponse::Defer
            } else {
                rune::CloseResponse::Close
            }
        });
    app
}

/// Opens Ochre's main window and blocks the calling (UI) thread until it closes.
///
/// `client` is the window's link to the host (in-process or remote) and `platform` what it needs
/// from this machine, which also runs its background jobs (a runtime that must outlive the
/// window); Rune's waker and poll hook transfer their results back to this thread.
///
/// `args` go to rune. In debug builds that includes its headless tooling (`--snap out.png`,
/// `--tree tree.json`, `--script events.json`, ...), which renders and drives the app on a
/// virtual clock without a window.
///
/// `others` are the paired machines the window can switch to.
pub fn run(
    client: ochre_client::Client,
    platform: std::sync::Arc<dyn Platform>,
    #[cfg(not(target_arch = "wasm32"))] others: Option<OtherMachines>,
    args: Vec<String>,
) -> anyhow::Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    rune::set_app_id(ochre_os::APP_ID);
    // Without them a window shows Windows' default icon, and the taskbar does not know it for
    // the shortcut's app: rune takes neither from the executable by itself.
    #[cfg(windows)]
    {
        rune::set_app_icon_resource(ICON_RESOURCE);
        if let Err(error) = ochre_os::set_app_identity(APP_USER_MODEL_ID) {
            eprintln!("could not name the app to Windows: {error}");
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(Err(error)) = app_icon::shipped_png().map(rune::set_app_icon) {
        eprintln!("could not set the app's icon: {error}");
    }
    rune::set_labels(frame::label);
    let app = app(
        client,
        platform,
        #[cfg(not(target_arch = "wasm32"))]
        others,
    );
    app.args(args).try_run().map_err(|error| anyhow!(error))
}

/// Starts the app on the page's canvas (the browser build's entry; it returns once the first
/// frame is scheduled, the page's event loop does the rest).
pub fn run_in_page(
    client: ochre_client::Client,
    platform: std::sync::Arc<dyn Platform>,
) -> anyhow::Result<()> {
    let app = app(
        client,
        platform,
        #[cfg(not(target_arch = "wasm32"))]
        None,
    );
    app.try_run().map_err(|error| anyhow!(error))
}
