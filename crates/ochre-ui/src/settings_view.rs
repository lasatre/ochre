//! The settings route (T3's settings page): thread defaults, the notification webhook and the
//! read-only MCP connection info. Every change saves at once, with errors shown inline.

use crate::fields::SelectBox as _;
use std::time::Duration;

use crate::broadcast::TextInput;
use crate::motion::Switch;
use ochre_core::ProviderKind;
use ochre_wire::settings::{ChatWidth, ColorScheme};
use rune::{Color, El, Icon, ScrollSpec, TextStyle, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Select, SelectAppearance, Slider};

use crate::app::AppState;
use crate::labels::{permission_label, supported_modes};
use crate::layout::tap;
use crate::{icons, theme};
use ochre_i18n::{jsx, t};
use ochre_wire::settings::IdleCompactionMode;

const PAGE_WIDTH: f32 = 640.0;

impl AppState {
    /// Settings is on its Source control page.
    pub(crate) fn on_source_control_page(&self) -> bool {
        PAGES.get(self.settings_page) == Some(&"Source control")
    }
}

pub(crate) fn settings_page(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    MANAGED.with(|m| *m.borrow_mut() = Some((*state.client.policy()).clone()));
    let diagnostics_shown =
        state.diagnostics.open && PAGES.get(state.settings_page) == Some(&"Maintenance");
    let licenses_shown =
        state.extra.licenses.open && PAGES.get(state.settings_page) == Some(&"About");

    // T3 splits settings into sub-pages; a page taller than the window scrolls.
    let page = PAGES.get(state.settings_page).copied().unwrap_or(PAGES[0]);
    let header = row()
        .w_full()
        .h(crate::page_popup::HEADER)
        .pl(20.0)
        .pr(8.0)
        .gap(12.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(if diagnostics_shown {
            breadcrumb(kit, &t!("Diagnostics"))
        } else if licenses_shown {
            breadcrumb(kit, &t!("Open source licenses"))
        } else {
            breadcrumb(kit, &page_label(page))
        })
        .child(el().grow(1.0))
        .child(crate::page_popup::close_button(kit));
    let scoped_page = SCOPED_PAGES.contains(&page);
    PROJECT_SCOPE.set(scoped_page && state.settings_project.is_some() && page != "Projects");
    let section = page_content(state, kit, overlays, page, diagnostics_shown);
    crate::background_ui::advanced_dialog(state, kit, overlays);
    let side = theme::look(&state.settings.appearance, kit.dark).side;
    let mut nav = col().w_full().gap(4.0);
    for (index, name) in PAGES.iter().enumerate() {
        // T3 shows Secrets only where its feature flag is on.
        if *name == "Secrets" && !ochre_wire::secret_providers::feature_enabled() {
            continue;
        }
        let selected = index == state.settings_page;
        let lit = selected && !state.compact();
        nav = nav.child(
            row()
                .key(format!("settings-nav-{name}"))
                .role("tab")
                .label(page_label(name))
                .focusable(true)
                .w_full()
                .min_h(crate::layout::tap(32.0))
                .py(4.0)
                .px(10.0)
                .gap(8.0)
                .center_y()
                .radius(kit.radius.lg)
                .hover_group()
                .fill(if lit {
                    side.row_selected
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(if lit {
                    side.row_selected
                } else {
                    side.row_hover
                })
                .on_press(move |state: &mut AppState| state.select_settings_page(index))
                .child(
                    rune::icon(page_icon(name), 16.0)
                        .color(if selected { side.fg } else { side.muted })
                        .group_color(side.fg),
                )
                .child(
                    text(page_label(name))
                        .font(kit.ty.ui_medium)
                        .color(if selected {
                            side.fg
                        } else {
                            side.muted.alpha(0.8 * side.muted.a)
                        })
                        .group_color(side.fg)
                        .wrap()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                ),
        );
    }
    let searching = !state.extra.settings_search.edit.text.trim().is_empty();
    let compact = state.compact();
    let sidebar = if compact {
        col()
            .key("settings-list")
            .w_full()
            .grow(1.0)
            .shrink()
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .pb(16.0)
    } else {
        col()
            .key("settings-list")
            .w(240.0)
            .h_full()
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .pb(12.0)
            .fill(side.bg)
            .border_sides([0.0, 1.0, 0.0, 0.0], side.border)
    }
    .gap(8.0)
    .pt(12.0)
    .px(10.0)
    .child(crate::settings_search::input(state, kit))
    .child(if searching {
        crate::settings_search::results(state, kit)
    } else {
        nav
    });
    let body = col()
        .key("settings-body")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .px(if compact { 16.0 } else { 24.0 })
        .pt(if compact { 12.0 } else { 20.0 })
        .pb(32.0)
        .gap(16.0)
        .children(
            state
                .settings_error
                .as_deref()
                .map(|error| error_banner(error, kit).max_w(PAGE_WIDTH)),
        )
        .children(crate::own_settings::notice(state, kit).map(|notice| notice.max_w(PAGE_WIDTH)))
        .children(
            scoped_page.then(|| crate::projects::scope_sentence(state, kit).max_w(PAGE_WIDTH)),
        )
        .child(
            section
                .w_full()
                .max_w(if diagnostics_shown {
                    crate::diagnostics_ui::PAGE_WIDTH
                } else {
                    PAGE_WIDTH
                })
                .key("settings-page"),
        );

    if compact {
        let list = state.phone.settings_list == Some(true);
        let title = if list {
            t!("Settings")
        } else if diagnostics_shown {
            t!("Diagnostics")
        } else if licenses_shown {
            t!("Open source licenses")
        } else {
            page_label(page)
        };
        return col()
            .key("settings-screen")
            .w_full()
            .h_full()
            .min_h(0.0)
            .child(crate::compact::bar(state, kit, &title, None))
            .children(crate::connection_ui::strip(state, kit))
            .child(if list { sidebar } else { body.w_full() });
    }
    row()
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(sidebar)
        .child(
            col()
                .h_full()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .min_h(0.0)
                .child(header)
                .child(body.w_full()),
        )
}

/// "Settings > Appearance", as T3's header names every page.
fn breadcrumb(kit: &Kit, page: &str) -> El {
    row()
        .key("settings-breadcrumb")
        .gap(6.0)
        .center_y()
        .child(text(t!("Settings")).font(kit.ty.ui).color(kit.c.text_muted))
        .child(rune::icon(&icons::CHEVRON_RIGHT, 12.0).color(kit.c.icon_faint))
        .child(
            text(page.to_owned())
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
}

impl AppState {
    /// Shows Settings page `index`, with what opening it starts (the hosts scan, the voice
    /// microphones).
    pub(crate) fn select_settings_page(&mut self, index: usize) {
        self.settings_page = index;
        if self.phone.settings_list == Some(true) {
            self.phone.settings_list = Some(false);
        }
        self.close_diagnostics();
        self.close_licenses();
        if PAGES.get(index) == Some(&"Source control") && self.extra.scm.list.is_none() {
            self.scan_scm_hosts();
        }
        self.refresh_database_storage();
        if PAGES.get(index) == Some(&"Tools") {
            self.look_for_agent_servers();
        }
        if PAGES.get(index) == Some(&"Voice") {
            self.voice_page_opened();
            self.refresh_voice_microphones();
        }
    }
}

/// The index's page list: every page whose rows come from `settings_row` / `plain_row`.
pub(crate) fn build_page_rows(state: &AppState, kit: &Kit, page: &str) {
    PROJECT_SCOPE.set(false);
    MANAGED.with(|m| *m.borrow_mut() = Some((*state.client.policy()).clone()));
    let mut overlays = Vec::new();
    let _ = page_content(state, kit, &mut overlays, page, false);
}

/// Settings sub-pages, in T3's order where they overlap (General, Notifications, Connections).
pub(crate) const PAGES: [&str; 23] = [
    "General",
    "Threads",
    "Projects",
    "Appearance",
    "Keybindings",
    "Voice",
    "SnapShots",
    "Diffs",
    "Source control",
    "Worktrees",
    "Tools",
    "Browser",
    "Scheduled tasks",
    "Providers",
    "Secrets",
    "Notifications",
    "Connections",
    "Sharing & access",
    "Maintenance",
    "Labs",
    "Archive",
    "Import",
    "About",
];

/// A settings page's name in the active language; the English name is its id.
pub(crate) fn page_index(name: &str) -> usize {
    PAGES.iter().position(|p| *p == name).unwrap_or(0)
}

pub(crate) fn page_label(page: &str) -> String {
    match page {
        "General" => t!("General"),
        "Threads" => t!("Threads"),
        "Projects" => t!("Projects"),
        "Appearance" => t!("Appearance"),
        "Keybindings" => t!("Keybindings"),
        "Voice" => t!("Voice"),
        "SnapShots" => t!("SnapShots"),
        "Diffs" => t!("Diffs"),
        "Source control" => t!("Source control"),
        "Worktrees" => t!("Worktrees"),
        "Tools" => jsx!("Tools"),
        "Browser" => t!("Browser"),
        "Scheduled tasks" => t!("Scheduled tasks"),
        "Providers" => t!("Providers"),
        "Secrets" => t!("Secrets"),
        "Notifications" => t!("Notifications"),
        "Connections" => t!("Connections"),
        "Sharing & access" => t!("Sharing & access"),
        "Maintenance" => t!("Maintenance"),
        "Labs" => t!("Labs"),
        "Archive" => t!("Archive"),
        "Import" => t!("Import"),
        "About" => t!("About"),
        other => other.to_owned(),
    }
}

/// T3's `SETTINGS_SECTION_ICONS`, by Lucide name; the pages T3 has not have Ochre's own.
pub(crate) fn page_icon(page: &str) -> &'static Icon {
    let name = match page {
        "General" => "settings-2",
        "Threads" => "messages-square",
        "Projects" => "panels-top-left",
        "Appearance" => "palette",
        "Keybindings" => "keyboard",
        "Voice" => "mic",
        "SnapShots" => "scan",
        "Diffs" => "file-diff",
        "Source control" => "git-branch",
        "Worktrees" => "folder-tree",
        "Tools" => "plug",
        "Browser" => "globe",
        "Scheduled tasks" => "calendar-clock",
        "Providers" => "bot",
        "Secrets" => "key-round",
        "Notifications" => "bell",
        "Connections" => "server",
        "Sharing & access" => "shield-check",
        "Maintenance" => "wrench",
        "Labs" => "flask-conical",
        "Archive" => "archive",
        "Import" => "import",
        "About" => "info",
        _ => "settings",
    };
    crate::projects::lucide_icon(name).unwrap_or(&icons::SETTINGS)
}

fn error_banner(error: &str, kit: &Kit) -> El {
    row()
        .w_full()
        .padding(10.0)
        .gap(8.0)
        .center_y()
        .radius(kit.radius.lg)
        .fill(kit.c.danger.bg)
        .child(text(error).font(kit.ty.small).color(kit.c.danger.fg).wrap())
        .child(
            Button::new(t!("Dismiss"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press(|state: &mut AppState| state.settings_error = None)
                .build(kit),
        )
}

/// One Settings page's rows (the body of `settings_page`, also built to index every setting).
fn page_content(
    state: &AppState,
    kit: &Kit,
    overlays: &mut Vec<El>,
    page: &str,
    diagnostics_shown: bool,
) -> El {
    match page {
        "General" => col()
            .w_full()
            .gap(24.0)
            .child(new_threads_section(state, kit, overlays))
            .child(crate::settings_rows::sidebar_section(state, kit))
            .child(crate::settings_rows::confirmations_section(state, kit))
            .child(chat_section(state, kit))
            .child(side_threads_section(state, kit))
            .child(display_section(state, kit)),
        "Threads" => threads_page(state, kit, overlays),
        "Appearance" => appearance_section(state, kit, overlays),
        "Keybindings" => crate::keybindings_ui::page(state, kit),
        "Voice" => crate::voice_page::page(state, kit),
        "SnapShots" => crate::snap_shot_ui::page(state, kit),
        "Diffs" => diffs_section(state, kit),
        "Source control" => col()
            .w_full()
            .gap(24.0)
            .child(source_control_section(state, kit, overlays))
            .child(crate::scm_hosts_ui::section_of(state, kit))
            .child(crate::settings_rows::repositories_section(state, kit))
            .children(crate::issue_settings::issue_trackers_section(
                state, kit, overlays,
            )),
        "Worktrees" => worktrees_page(state, kit),
        "Tools" => crate::tools_ui::tools_page(state, kit, section, plain_row),
        "Browser" => crate::browser_settings::page(state, kit, overlays),
        "Scheduled tasks" => crate::schedules_ui::schedules_page(state, kit, section),
        "Projects" => col()
            .w_full()
            .gap(24.0)
            .child(projects_import_row(kit))
            .child(crate::projects::projects_page(
                state,
                kit,
                section,
                settings_row,
            )),
        "Maintenance" if diagnostics_shown => crate::diagnostics_ui::page(state, kit),
        "Maintenance" => col()
            .w_full()
            .gap(24.0)
            .child(maintenance_section(state, kit))
            .child(artifacts_section(state, kit))
            .child(cleanup_run_section(state, kit))
            .children(crate::database_notice_ui::section_if_recommended(
                state, kit, overlays,
            ))
            .child(crate::diagnostics_ui::entry_section(kit)),
        "Notifications" => col()
            .w_full()
            .gap(24.0)
            .child(notifications_section(state, kit))
            .child(webhook_section(state, kit)),
        "Labs" => labs_page(state, kit),
        "Archive" => crate::archive_page::page(state, kit),
        "Providers" => col()
            .w_full()
            .gap(24.0)
            .child(providers_section(state, kit))
            .child(crate::text_generators_ui::section_of(state, kit))
            .child(crate::background_ui::updates_section(state, kit))
            .child(advanced_providers_section(state, kit)),
        "Secrets" => crate::secrets_ui::page(state, kit),
        "Connections" => col()
            .w_full()
            .gap(24.0)
            .children(crate::machines::section(state, kit))
            .children(crate::machines::balance_settings(state, kit))
            // An agent connects to the Ochre of the computer it runs on.
            .children((!state.platform.paired()).then(|| connect_section(state, kit))),
        "Sharing & access" => crate::access_ui::page(state, kit),
        "About" if state.extra.licenses.open => crate::licenses_ui::page(state, kit),
        "About" => about_section(state, kit),
        _ => import_section(state, kit),
    }
}

pub(crate) fn section(kit: &Kit, title: &str, description: &str, rows: Vec<El>) -> El {
    crate::settings_search::claim(title);
    col()
        .w_full()
        .gap(8.0)
        .child(
            col()
                .w_full()
                .px(4.0)
                .gap(2.0)
                .child(text(title).font(kit.ty.ui_medium).color(kit.c.text_base))
                .children((!description.is_empty()).then(|| {
                    text(description)
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .wrap()
                })),
        )
        .child(section_card(kit, rows))
}

/// T3's settings group: a rounded card whose rows divide.
pub(crate) fn section_card(kit: &Kit, rows: Vec<El>) -> El {
    let mut card = col()
        .w_full()
        .radius(kit.radius.xl)
        .border(1.0, kit.c.border_muted)
        .fill(kit.c.layer_01);
    for (index, row) in rows.into_iter().enumerate() {
        card = card.child(if index == 0 {
            row
        } else {
            row.border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
        });
    }
    card
}

/// The settings a project can override (T3's project-scoped keys Ochre has).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scoped {
    Model,
    Permission,
    WritingStyle,
    Writer,
    Cleanup,
    SettleOnMerge,
    SettleAfterDays,
    SettleKeepPrs,
    StartFromOrigin,
    AgentBrowserAccess,
    BranchNaming,
    BranchPrefix,
    BranchInstructions,
    TitleInstructions,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code, reason = "the voice page"))]
    SpeechWords,
    GuideModel,
    GuideInstructions,
    Workspace,
    AutoPull,
    TextGeneration,
    ResponseStreaming,
    ContinueAfterRestart,
    AgentCredits,
    MergeMethod,
}

/// Pages whose rows follow the "Applying settings for" scope; the others hold settings saved on
/// this device only.
const SCOPED_PAGES: [&str; 9] = [
    "General",
    "Voice",
    "Threads",
    "Projects",
    "Source control",
    "Worktrees",
    "Tools",
    "Browser",
    "Archive",
];

thread_local! {
    /// The managed policy while the settings page builds, for rows it locks.
    static MANAGED: std::cell::RefCell<Option<ochre_wire::policy::ManagedPolicy>> =
        const { std::cell::RefCell::new(None) };
    /// A project is picked on a scoped page: rows it cannot override go inert.
    static PROJECT_SCOPE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// T3's `SettingsRow` `managedBy`: a row an administrator's policy locks goes inert, and says
/// "Managed by {organization}." on hover. `paths` are the `settings.json` paths the row sets.
pub(crate) fn managed_row(paths: &[&str], row: El) -> El {
    let organization = MANAGED.with(|m| {
        m.borrow().as_ref().and_then(|policy| {
            paths
                .iter()
                .find_map(|path| policy.locked_by(path))
                .map(str::to_owned)
        })
    });
    match organization {
        Some(organization) => denied_row(
            &t!("Managed by {organization}.", organization = organization),
            row,
        ),
        None => row,
    }
}

/// A row a policy turns off, with the policy's reason on hover.
pub(crate) fn denied_row(reason: &str, row: El) -> El {
    col().w_full().help(reason).child(row.inert().opacity(0.5))
}

/// [`managed_row`] over a section's rows, each with the settings paths it sets.
fn lock_rows(rows: Vec<El>, paths: &[&[&str]]) -> Vec<El> {
    rows.into_iter()
        .enumerate()
        .map(|(i, row)| match paths.get(i) {
            Some(paths) if !paths.is_empty() => managed_row(paths, row),
            _ => row,
        })
        .collect()
}

/// T3's message on a setting a project cannot override.
fn device_only() -> String {
    t!("Saved on this device. Select All projects to change it.")
}

/// T3 dims a control a project cannot override and explains why on hover.
fn inert_in_project_scope(el: El) -> El {
    if PROJECT_SCOPE.get() {
        el.inert().opacity(0.5)
    } else {
        el
    }
}

fn overridden(state: &AppState, project: &str, key: Scoped) -> bool {
    let Some(o) = state.settings.project_overrides.get(project) else {
        return false;
    };
    match key {
        Scoped::Model => o.default_model.is_some(),
        Scoped::Permission => o.default_permission_mode.is_some(),
        Scoped::WritingStyle => o.writing_style.is_some(),
        Scoped::Writer => o.writer_model.is_some(),
        Scoped::Cleanup => o.worktree_cleanup.is_some(),
        Scoped::SettleOnMerge => o.auto_settle_on_merge.is_some(),
        Scoped::SettleAfterDays => o.auto_settle_after_days.is_some(),
        Scoped::SettleKeepPrs => o.auto_settle_keep_prs.is_some(),
        Scoped::StartFromOrigin => o.start_from_origin.is_some(),
        Scoped::AgentBrowserAccess => o.agent_browser_access.is_some(),
        Scoped::BranchNaming => o.branch_naming_mode.is_some(),
        Scoped::BranchPrefix => o.branch_name_prefix.is_some(),
        Scoped::BranchInstructions => o.branch_name_instructions.is_some(),
        Scoped::TitleInstructions => o.thread_title_instructions.is_some(),
        Scoped::SpeechWords => o.speech_words.is_some(),
        Scoped::GuideModel => o.review_guide_model.is_some(),
        Scoped::GuideInstructions => o.review_guide_instructions.is_some(),
        Scoped::Workspace => o.default_thread_env_mode.is_some(),
        Scoped::AutoPull => o.auto_pull.is_some(),
        Scoped::TextGeneration => o.text_generation_model.is_some(),
        Scoped::ResponseStreaming => o.response_streaming.is_some(),
        Scoped::ContinueAfterRestart => o.continue_threads_after_restart.is_some(),
        Scoped::AgentCredits => o.remove_agent_credits_on_merge.is_some(),
        Scoped::MergeMethod => o.merge_method.is_some(),
    }
}

/// A row a project can override: in project scope it says whether it does and offers T3's
/// reset; with every project in scope it counts the projects that override it.
pub(crate) fn scoped_row(
    state: &AppState,
    kit: &Kit,
    key: Scoped,
    title: &str,
    description: Option<&str>,
    control: El,
) -> El {
    crate::settings_search::record(title, description);
    let status = match &state.settings_project {
        Some(p) => Some(if overridden(state, p.as_str(), key) {
            t!("Overridden for this project")
        } else {
            t!("Inherited from all projects")
        }),
        None => {
            let n = state
                .settings
                .project_overrides
                .keys()
                .filter(|p| overridden(state, p, key))
                .count();
            match n {
                0 => None,
                n => Some(t!(
                    "{count, plural, one {{count} project override} other {{count} project overrides}}",
                    count = n
                )),
            }
        }
    };
    let reset = state
        .settings_project
        .as_ref()
        .filter(|p| overridden(state, p.as_str(), key))
        .map(|_| {
            let label = t!("Reset {title} to default", title = title);
            el().role("button")
                .label(label)
                .help(t!("Reset to inherited value"))
                .focusable(true)
                .size(tap(28.0), tap(28.0))
                .center()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| state.reset_override(key))
                .child(rune::icon(&icons::UNDO, 14.0).color(kit.c.icon_faint))
        });
    let narrow = crate::layout::narrow();
    let mut words = col().grow(1.0).shrink().min_w(LEAST_WORDS).gap(2.0).child(
        text(title)
            .font(kit.ty.ui_medium)
            .color(kit.c.text_base)
            .truncate(),
    );
    if let Some(d) = description {
        words = words.child(text(d).font(kit.ty.small).color(kit.c.text_muted).wrap());
    }
    if let Some(s) = status {
        words = words.child(
            row()
                .gap(4.0)
                .center_y()
                .child(rune::icon(&icons::ROWS_3, 11.0).color(kit.c.icon_faint))
                .child(text(s).font(kit.ty.small).color(kit.c.text_faint)),
        );
    }
    row()
        .flex_wrap()
        .key(crate::settings_search::row_key(title))
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(if narrow { 10.0 } else { 24.0 })
        .center_y()
        .child(words)
        .children(reset)
        .child(control.shrink().min_w(0.0))
}

/// A project-overridable row with a body under it (a dictionary): [`scoped_row`]'s status and
/// reset above the body.
#[cfg_attr(
    target_arch = "wasm32",
    allow(dead_code, reason = "only the voice page uses it")
)]
pub(crate) fn scoped_block(
    state: &AppState,
    kit: &Kit,
    key: Scoped,
    title: &str,
    description: Option<&str>,
    body: El,
) -> El {
    col()
        .w_full()
        .child(scoped_row(state, kit, key, title, description, el()))
        .child(col().w_full().px(16.0).pb(12.0).child(body))
}

pub(crate) fn settings_row(kit: &Kit, title: &str, description: Option<&str>, control: El) -> El {
    let control = if PROJECT_SCOPE.get() {
        el().help(device_only()).child(control.inert().opacity(0.5))
    } else {
        control
    };
    plain_row(kit, title, description, control)
}

/// A settings row that stays usable in project scope (a project's own rules).
/// The least width of a row's words. A control that does not fit beside it goes to its own line.
const LEAST_WORDS: f32 = 200.0;

pub(crate) fn plain_row(kit: &Kit, title: &str, description: Option<&str>, control: El) -> El {
    crate::settings_search::record(title, description);
    let narrow = crate::layout::narrow();

    row()
        .flex_wrap()
        .key(crate::settings_search::row_key(title))
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(if narrow { 10.0 } else { 24.0 })
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(LEAST_WORDS)
                .gap(2.0)
                .child(
                    text(title)
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .truncate(),
                )
                .children(
                    description
                        .map(|line| text(line).font(kit.ty.small).color(kit.c.text_muted).wrap()),
                ),
        )
        .child(control.shrink().min_w(0.0))
}

fn icon_action_tx(
    icon: &'static Icon,
    label: &str,
    kit: &Kit,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    el().role("button")
        .label(label)
        .help(label)
        .size(tap(24.0), tap(24.0))
        .center()
        .radius(kit.radius.sm)
        .focusable(true)
        .hover(kit.c.hover)
        .on_press_tx(on_press)
        .child(rune::icon(icon, 13.0).color(kit.c.icon_muted))
}

// ---- New threads ----

fn new_threads_section(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let scoped = state.scoped();
    let project = state.settings_project.is_some();
    let modes = supported_modes(scoped.default_provider);
    let mode_labels: Vec<String> = modes.iter().map(|mode| permission_label(*mode)).collect();
    let permission = Select::new("settings-permission", &mode_labels)
        .appearance(SelectAppearance::Field)
        .width(220.0)
        .label(t!("Default permissions"))
        .current(Some(
            permission_label(scoped.default_permission_mode).as_str(),
        ))
        .open(state.permission_select_open)
        .on_toggle(|state: &mut AppState| {
            state.permission_select_open = !state.permission_select_open;
        })
        .on_close(|state: &mut AppState| state.permission_select_open = false)
        .on_choose(move |state: &mut AppState, option, _| {
            if let Some(mode) = modes.iter().find(|mode| permission_label(**mode) == option) {
                state.set_default_permission(*mode);
            }
        })
        .build(&crate::fields::select_kit(kit), overlays);

    let model = crate::settings_models::controls(
        state,
        kit,
        crate::settings_models::Binding {
            keys: [
                "settings-model-provider",
                "settings-model-model",
                "settings-model-effort",
            ],
            name: || t!("Model"),
            optional: false,
            none: String::new,
            generators: false,
            set: |state, selection| {
                if let Some(pick) = selection {
                    state.set_default_selection(pick);
                }
            },
        },
        Some(crate::settings_models::Selection {
            provider: scoped.default_provider,
            generator: None,
            model: scoped.default_model.clone(),
            effort: scoped.default_effort.clone(),
        }),
    );
    let workspace_reset = (!project
        && state.settings.default_thread_env_mode != state.defaults.default_thread_env_mode)
        .then(|| {
            reset_button(
                kit,
                &t!("Reset default workspace to default"),
                |state: &mut AppState| {
                    state.settings.default_thread_env_mode = state.defaults.default_thread_env_mode;
                    state.save_settings();
                },
            )
        });
    let workspace = row()
        .gap(8.0)
        .center_y()
        .children(workspace_reset)
        .child(menu_select(
            kit,
            "settings-workspace",
            &t!("Default workspace"),
            &[
                ("local", &t!("Current checkout")),
                ("worktree", &t!("New worktree")),
            ],
            match scoped.default_thread_env_mode {
                ochre_wire::settings::ThreadEnvMode::Local => "local",
                ochre_wire::settings::ThreadEnvMode::Worktree => "worktree",
            },
            |state, id| {
                let mode = ochre_wire::settings::ThreadEnvMode::parse(id).unwrap_or_default();
                state.edit_scoped(|s| s.default_thread_env_mode = mode);
            },
        ));
    let mut rows = vec![scoped_row(
        state,
        kit,
        Scoped::Model,
        &t!("Model"),
        Some(&if project {
            t!("Model for new threads in this project.")
        } else {
            t!("Default model for new threads. Projects can override it.")
        }),
        model,
    )];
    let mut paths: Vec<&[&str]> = vec![&["default_provider", "default_model"]];
    if !project {
        let fallback = crate::settings_models::controls(
            state,
            kit,
            crate::settings_models::Binding {
                keys: [
                    "settings-fallback-provider",
                    "settings-fallback-model",
                    "settings-fallback-effort",
                ],
                name: || t!("Fallback model"),
                optional: true,
                none: || t!("None", context = "no fallback model"),
                generators: false,
                set: |state, selection| {
                    state.settings.fallback_model =
                        selection.map(|pick| ochre_wire::settings::ModelChoice {
                            generator: pick.generator,
                            provider: pick.provider,
                            model: pick.model.unwrap_or_default(),
                            effort: pick.effort,
                        });
                    state.save_settings();
                },
            },
            state
                .settings
                .fallback_model
                .as_ref()
                .map(|c| crate::settings_models::Selection {
                    provider: c.provider,
                    generator: None,
                    model: Some(c.model.clone()).filter(|m| !m.is_empty()),
                    effort: c.effort.clone(),
                }),
        );
        let reset = state.settings.fallback_model.is_some().then(|| {
            reset_button(
                kit,
                &t!("Reset fallback model to default"),
                |state: &mut AppState| {
                    state.settings.fallback_model = None;
                    state.save_settings();
                },
            )
        });
        rows.push(settings_row(
            kit,
            &t!("Fallback model"),
            Some(&t!(
                "Used for new threads when the default model's provider is out of usage."
            )),
            row().gap(8.0).center_y().children(reset).child(fallback),
        ));
        paths.push(&[]);
    }
    rows.push(scoped_row(
        state,
        kit,
        Scoped::Permission,
        &t!("Permissions"),
        Some(&if project {
            t!("Permissions for new threads in this project.")
        } else {
            t!("Default permissions for new threads. Projects can override them.")
        }),
        permission,
    ));
    rows.push(scoped_row(
        state,
        kit,
        Scoped::Workspace,
        &t!("Workspace"),
        Some(&if project {
            t!("Where new threads in this project start.")
        } else {
            t!("Where new threads start. Projects and their t3.json can override it.")
        }),
        workspace,
    ));
    paths.extend([
        &["default_permission_mode"][..],
        &["default_thread_env_mode"],
    ]);
    rows.push(settings_row(
        kit,
        &t!("Generate titles"),
        Some(&t!(
            "Name new threads from their first message with one small Claude call."
        )),
        Switch::new(state.settings.auto_titles)
            .web()
            .label(t!("Generate titles"))
            .hide_label()
            .on_toggle(|state: &mut AppState| {
                state.settings.auto_titles = !state.settings.auto_titles;
                state.save_settings();
            })
            .build(kit),
    ));
    rows.push(scoped_row(
        state,
        kit,
        Scoped::TitleInstructions,
        &t!("Thread title instructions"),
        Some(&t!(
            "Appended to the prompt for new and regenerated thread titles."
        )),
        el(),
    ));
    rows.push(
        col().w_full().px(16.0).py(12.0).child(
            crate::broadcast::TextArea::new(&state.settings_edits.title_instructions)
                .label(t!("Thread title instructions"))
                .placeholder(t!(
                    "Keep titles to a few words. Lead with the main subject."
                ))
                .width(None)
                .auto_grow(3, 10)
                .on_edit(|state: &mut AppState| &mut state.settings_edits.title_instructions)
                .on_change(|state: &mut AppState, _| state.save_settings())
                .build(kit)
                .key("settings-title-instructions"),
        ),
    );
    paths.extend([
        &["auto_titles"][..],
        &["thread_title_instructions"],
        &["thread_title_instructions"],
    ]);
    section(
        kit,
        &t!("New threads"),
        &t!("What every thread starts with unless you change it in the composer."),
        lock_rows(rows, &paths),
    )
}

// ---- Thread notifications (T3's NotificationSettings and the in-app switch) ----

fn notifications_section(state: &AppState, kit: &Kit) -> El {
    use ochre_wire::thread_notify::NotificationMode as Mode;
    let mode = state.settings.notification_mode;
    let current = match mode {
        Mode::Off => "off",
        Mode::Notifications => "notifications",
        Mode::Sound => "sound",
        Mode::NotificationsAndSound => "notifications-and-sound",
    };
    let labels: Vec<(&'static str, String)> = [
        ("off", Mode::Off),
        ("notifications", Mode::Notifications),
        ("sound", Mode::Sound),
        ("notifications-and-sound", Mode::NotificationsAndSound),
    ]
    .into_iter()
    .map(|(id, m)| (id, crate::notify_ui::mode_label(m)))
    .collect();
    let options: Vec<(&'static str, &str)> =
        labels.iter().map(|(id, l)| (*id, l.as_str())).collect();
    let rows = vec![
        settings_row(
            kit,
            &t!("Thread notifications"),
            Some(&t!(
                "System alerts when a thread finishes, fails, or needs input or approval. Applies to this device while Ochre is open."
            )),
            menu_select(
                kit,
                "settings-thread-notifications",
                &t!("Thread notifications"),
                &options,
                current,
                |state, id| {
                    state.settings.notification_mode = match id {
                        "notifications" => Mode::Notifications,
                        "sound" => Mode::Sound,
                        "notifications-and-sound" => Mode::NotificationsAndSound,
                        _ => Mode::Off,
                    };
                    if state.settings.notification_mode.has_desktop_notifications() {
                        state.allow_toasts();
                    }
                    state.save_settings();
                },
            ),
        ),
        settings_row(
            kit,
            &t!("Only when a thread needs you"),
            Some(&jsx!(
                "Approvals, questions and failures. Finished turns stay quiet."
            )),
            switch_row(
                &t!("Only when a thread needs you"),
                state.settings.notifications_only_when_needed,
                |state: &mut AppState| {
                    state.settings.notifications_only_when_needed ^= true;
                    state.save_settings();
                },
            )
            .disabled(mode == Mode::Off)
            .build(kit),
        ),
        settings_row(
            kit,
            &t!("In-app notifications"),
            Some(&crate::notify_ui::in_app_description()),
            switch_row(
                &t!("In-app notifications"),
                state.settings.in_app_notifications,
                |state: &mut AppState| {
                    state.settings.in_app_notifications = !state.settings.in_app_notifications;
                    state.save_settings();
                },
            )
            .build(kit),
        ),
    ];
    section(
        kit,
        &t!("Notifications"),
        "",
        lock_rows(
            rows,
            &[
                &["notification_mode"],
                &["notifications_only_when_needed"],
                &["in_app_notifications"],
            ],
        ),
    )
}

// ---- Labs ----

/// The Labs page's boring sidebar row and its nested two-line switch (T3's `BoringSidebarRow`).
/// Both are saved on this device.
fn boring_sidebar_row(state: &AppState, kit: &Kit) -> El {
    let on = state.settings.boring_sidebar;
    let boring = plain_row(
        kit,
        &t!("Boring sidebar (group by project)"),
        Some(&t!(
            "Group sidebar threads into project folders. Pinned threads stay on top, and Snoozed and Settled stay below the folders."
        )),
        switch_row(
            &t!("Boring sidebar (group by project)"),
            on,
            |state: &mut AppState| {
                state.settings.boring_sidebar = !state.settings.boring_sidebar;
                state.save_settings();
            },
        )
        .build(kit),
    );
    // T3 nests the second switch under the first, shown only while the first is on.
    let multiline = on.then(|| {
        row().w_full().px(16.0).pb(12.0).child(
            col()
                .w_full()
                .border_sides([0.0, 0.0, 0.0, 2.0], kit.c.border_muted)
                .pl(12.0)
                .child(
                    row()
                        .w_full()
                        .py(8.0)
                        .gap(24.0)
                        .center_y()
                        .child(
                            col()
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .gap(2.0)
                                .child(
                                    text(t!("Two-line folder rows"))
                                        .font(kit.ty.ui_medium)
                                        .color(kit.c.text_base)
                                        .truncate(),
                                )
                                .child(
                                    text(t!(
                                        "Show folder threads on two lines: the title, then the items you place on the sidebar thread card in Appearance."
                                    ))
                                    .font(kit.ty.small)
                                    .color(kit.c.text_muted)
                                    .wrap(),
                                ),
                        )
                        .child(
                            switch_row(
                                &t!("Two-line folder rows"),
                                state.settings.boring_sidebar_multiline,
                                |state: &mut AppState| {
                                    state.settings.boring_sidebar_multiline =
                                        !state.settings.boring_sidebar_multiline;
                                    state.save_settings();
                                },
                            )
                            .build(kit),
                        ),
                ),
        )
    });
    col()
        .w_full()
        .child(boring)
        .children(multiline)
        .key("settings-boring-sidebar")
}

// ---- Webhook ----

fn webhook_section(state: &AppState, kit: &Kit) -> El {
    let url = TextInput::new(&state.settings_edits.webhook_url)
        .label(t!("Webhook URL"))
        .placeholder("http://127.0.0.1:18789/hooks/wake")
        .width(Some(240.0))
        .on_edit(|state: &mut AppState| &mut state.settings_edits.webhook_url)
        .on_change(|state: &mut AppState, _| state.save_settings())
        .build(kit);

    let token = TextInput::new(&state.settings_edits.webhook_token)
        .label(t!("Webhook token"))
        .placeholder(t!("Optional"))
        .width(Some(240.0))
        .secure()
        .revealed(state.reveal_webhook_token)
        .trailing(icon_action_tx(
            if state.reveal_webhook_token {
                &icons::EYE_OFF
            } else {
                &icons::EYE
            },
            &t!("Reveal webhook token"),
            kit,
            |state: &mut AppState, _| state.reveal_webhook_token = !state.reveal_webhook_token,
        ))
        .on_edit(|state: &mut AppState| &mut state.settings_edits.webhook_token)
        .on_change(|state: &mut AppState, _| state.save_settings())
        .build(kit);

    let idle = switch_row(
        &t!("Notify when a thread finishes"),
        state
            .settings
            .webhook
            .as_ref()
            .is_some_and(|hook| hook.on_idle),
        |state: &mut AppState| state.toggle_webhook_idle(),
    )
    .build(kit);
    let waiting = switch_row(
        &t!("Notify when a thread needs a response"),
        state
            .settings
            .webhook
            .as_ref()
            .is_some_and(|hook| hook.on_waiting),
        |state: &mut AppState| state.toggle_webhook_waiting(),
    )
    .build(kit);

    section(
        kit,
        &t!("Webhook"),
        &t!(
            "POSTs a short notice when a thread finishes or needs a response. Only thread ids and statuses are sent, never thread content — for example to OpenClaw's /hooks/wake."
        ),
        lock_rows(
            vec![
                settings_row(
                    kit,
                    &t!("Webhook URL"),
                    Some(&t!("Empty turns notifications off.")),
                    url,
                ),
                settings_row(
                    kit,
                    &t!("Bearer token"),
                    Some(&t!("Sent as Authorization: Bearer <token>.")),
                    token,
                ),
                settings_row(
                    kit,
                    &t!("Thread finished"),
                    Some(&t!("Notify when a thread goes idle.")),
                    idle,
                ),
                settings_row(
                    kit,
                    &t!("Needs a response"),
                    Some(&t!("Notify when a thread waits on an approval.")),
                    waiting,
                ),
            ],
            &[&["webhook"], &["webhook"], &["webhook"], &["webhook"]],
        ),
    )
}

pub(crate) fn switch_row(
    label: &str,
    checked: bool,
    on_toggle: impl Fn(&mut AppState) + 'static,
) -> Switch {
    Switch::new(checked)
        .web()
        .label(label)
        .hide_label()
        .on_toggle(on_toggle)
}

// ---- Connect an agent ----

fn connect_section(state: &AppState, kit: &Kit) -> El {
    let Some(endpoint) = &state.endpoint else {
        return section(
            kit,
            &t!("Connect an agent"),
            &t!("Point an MCP client at Ochre to let an agent drive threads."),
            vec![settings_row(
                kit,
                &t!("Endpoint"),
                Some(&t!(
                    "Not written yet; it appears once this Ochre owns its data folder."
                )),
                text("").font(kit.ty.small).color(kit.c.text_muted),
            )],
        );
    };
    let command = value_chip(kit, "ochre mcp", None, |tx: &mut Tx| {
        tx.copy("ochre mcp");
    });
    let url_value = endpoint.url.clone();
    let url = value_chip(kit, &endpoint.url, None, move |tx: &mut Tx| {
        tx.copy(url_value.clone());
    });
    let shown = if state.reveal_endpoint_token {
        endpoint.token.clone()
    } else {
        "•".repeat(12)
    };
    let token = value_chip(
        kit,
        &shown,
        Some(icon_action_tx(
            if state.reveal_endpoint_token {
                &icons::EYE_OFF
            } else {
                &icons::EYE
            },
            &t!("Reveal token"),
            kit,
            |state: &mut AppState, _| state.reveal_endpoint_token = !state.reveal_endpoint_token,
        )),
        {
            let secret = endpoint.token.clone();
            move |tx: &mut Tx| {
                let _ = tx.copy_secret(secret.clone(), Duration::from_secs(30));
            }
        },
    );

    section(
        kit,
        &t!("Connect an agent"),
        &t!(
            "Point an MCP client at Ochre to let an agent drive threads. Agents that launch a command use `ochre mcp`; agents that dial a URL use the endpoint below with the token as its bearer."
        ),
        vec![
            settings_row(
                kit,
                &t!("Command"),
                Some(&t!("Run in the agent's own shell.")),
                command,
            ),
            settings_row(
                kit,
                &t!("URL"),
                Some(&t!("Ochre's MCP endpoint on this machine.")),
                url,
            ),
            settings_row(
                kit,
                &jsx!("Token"),
                Some(&t!("Also in <home>/endpoint.json.")),
                token,
            ),
        ],
    )
}

/// A read-only value in a chip, with optional leading control and a copy button.
fn value_chip(kit: &Kit, value: &str, leading: Option<El>, copy: impl Fn(&mut Tx) + 'static) -> El {
    row()
        .h(30.0)
        .w(280.0)
        .radius(kit.radius.md)
        .fill(kit.c.layer_02)
        .border(1.0, kit.c.border_muted)
        .pl(10.0)
        .pr(4.0)
        .gap(6.0)
        .center_y()
        .children(leading)
        .child(
            text(value)
                .font(kit.ty.mono)
                .color(kit.c.text_muted)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .child(icon_action_tx(
            &icons::COPY,
            &t!("Copy"),
            kit,
            move |_, tx| copy(tx),
        ))
}

/// Unused today but kept for the section titles' hover-free look.
#[allow(dead_code)]
fn faint_text(kit: &Kit, value: &str) -> El {
    text(value).font(kit.ty.small).color(Color::TRANSPARENT)
}

fn import_section(state: &AppState, kit: &Kit) -> El {
    let busy = state.importing;
    let button = Button::new(if busy {
        t!("Importing…")
    } else {
        t!("Import", context = "verb")
    })
    .variant(if busy {
        ButtonVariant::Loading
    } else {
        ButtonVariant::Outline
    })
    .disabled(busy)
    .on_press(|state: &mut AppState| state.import_t3())
    .build(kit);
    let mut rows = vec![settings_row(
        kit,
        &t!("Import from T3 Code"),
        Some(&t!(
            "Copies projects and threads from T3 Code on this machine. Reads a copy of its database; importing again adds only what is new."
        )),
        button,
    )];
    if let Some(line) = state.import_status.as_ref().filter(|_| !busy) {
        rows.push(
            row().w_full().px(16.0).py(10.0).child(
                text(line.clone())
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            ),
        );
    }
    section(
        kit,
        &t!("Import"),
        &t!("Bring your existing history along."),
        rows,
    )
}

// ---- Providers (T3's settings.providers) ----

/// T3's `IdleCompaction` choice from a menu id (`default` inherits).
fn idle_mode(id: &str) -> Option<IdleCompactionMode> {
    match id {
        "onReturn" => Some(IdleCompactionMode::OnReturn),
        "beforeCacheExpires" => Some(IdleCompactionMode::BeforeCacheExpires),
        "off" => Some(IdleCompactionMode::Off),
        _ => None,
    }
}

/// T3's Providers > Advanced "Compact idle threads".
fn advanced_providers_section(state: &AppState, kit: &Kit) -> El {
    let current = match state.settings.idle_compaction {
        IdleCompactionMode::OnReturn => "onReturn",
        IdleCompactionMode::BeforeCacheExpires => "beforeCacheExpires",
        IdleCompactionMode::Off => "off",
    };
    section(
        kit,
        &t!("Advanced"),
        &t!("Defaults every provider follows unless it overrides them."),
        vec![
            crate::settings_rows::switch_setting(
                state,
                kit,
                None,
                &t!("Automatically update provider CLIs"),
                &t!(
                    "Install newer provider CLIs when no agent is working. Needs provider update checks; pinned or manually installed CLIs are left alone."
                ),
                &t!("Automatically update provider CLIs"),
                &t!("Reset automatic provider updates to default"),
                state.settings.auto_update_providers,
                false,
                |s, on| s.auto_update_providers = on,
            ),
            settings_row(
                kit,
                &t!("Compact idle threads"),
                Some(&t!(
                    "When to compact an idle Claude thread over 200,000 tokens: after you return, just before its prompt cache expires, or never. Each Claude provider can override this."
                )),
                menu_select(
                    kit,
                    "settings-idle-compaction",
                    &t!("Compact idle threads"),
                    &[
                        ("onReturn", &t!("When you return")),
                        ("beforeCacheExpires", &t!("Before the cache expires (beta)")),
                        ("off", &t!("Never")),
                    ],
                    current,
                    |state, id| {
                        state.settings.idle_compaction = idle_mode(id).unwrap_or_default();
                        state.save_settings();
                    },
                ),
            ),
        ],
    )
}

/// T3's "Import projects and their threads" row on the Projects page: it opens Welcome with the
/// review open.
fn projects_import_row(kit: &Kit) -> El {
    section_card(
        kit,
        vec![plain_row(
            kit,
            &t!("Import projects and their threads"),
            Some(&t!("This computer")),
            Button::new(jsx!("Open"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.open_welcome_projects())
                .build(kit)
                .key("settings-projects-import-open"),
        )],
    )
}

/// T3's About page: the version and the way back to the Welcome page.
/// T3's Organization row: shown only when a policy manages this machine.
fn organization_row(state: &AppState, kit: &Kit) -> Option<El> {
    let policy = state.client.policy();
    let organization = policy.organization()?;
    let help = policy.support_url().map(|url| {
        let url = url.to_owned();
        Button::new(jsx!("Get help"))
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Outline)
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| state.open_link(&url, true, tx))
            .build(kit)
            .key("settings-policy-help")
    });
    Some(settings_row(
        kit,
        &t!("Organization"),
        Some(&t!(
            "This environment is managed by {organization}. Some settings and features follow its policy.",
            organization = organization
        )),
        row().gap(8.0).center_y().children(help),
    ))
}

fn about_section(state: &AppState, kit: &Kit) -> El {
    let app = section(
        kit,
        &t!("About"),
        "",
        organization_row(state, kit)
            .into_iter()
            .chain(crate::cli_path::settings_row(state, kit))
            .chain([
                settings_row(
                    kit,
                    &t!("Version"),
                    Some(&t!("Current version of the application.")),
                    text(env!("CARGO_PKG_VERSION"))
                        .font(kit.ty.ui)
                        .color(kit.c.text_muted),
                ),
                settings_row(
                    kit,
                    &t!("Welcome page"),
                    Some(&t!("See your agents and import projects.")),
                    Button::new(jsx!("Open"))
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Outline)
                        .on_press(|state: &mut AppState| state.open_welcome())
                        .build(kit)
                        .key("settings-welcome-open"),
                ),
            ])
            .collect(),
    );
    let legal = section(
        kit,
        &t!("Legal"),
        "",
        vec![settings_row(
            kit,
            &t!("Open source licenses"),
            Some(&t!(
                "Notices for dependencies, assets, and optional tools used by Ochre."
            )),
            Button::new(jsx!("View licenses"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.open_licenses())
                .build(kit)
                .key("settings-licenses-open"),
        )],
    );
    col().w_full().gap(24.0).child(app).child(legal)
}

fn providers_section(state: &AppState, kit: &Kit) -> El {
    let mut cards = col().w_full().gap(16.0);
    for kind in ProviderKind::SUPPORTED {
        let settings = state.settings.provider(kind);
        let status = state.provider_status.get(&kind);
        let (dot, line) = match status {
            None => (kit.c.text_faint, t!("Checking…")),
            Some(s) if !s.enabled => (kit.c.text_faint, t!("Turned off")),
            Some(s) if s.needs_sign_in => (
                kit.c.warning.fg,
                t!(
                    "Not authenticated · {method}",
                    method = s.message.clone().unwrap_or_default()
                ),
            ),
            Some(s) => match (&s.version, &s.message) {
                (Some(v), None) => (kit.c.success.fg, format!("{v} · {}", s.binary)),
                (_, Some(m)) => (kit.c.danger.fg, m.clone()),
                (None, None) => (kit.c.warning.fg, t!("Installed; version unknown")),
            },
        };
        let Some([binary, args, _]) = state.settings_edits.providers.get(&kind) else {
            continue;
        };
        let field = |edit: &rune::TextEdit, label: &str, hint: &str, slot: usize| {
            TextInput::new(edit)
                .label(label)
                .placeholder(hint)
                .width(Some(280.0))
                .on_edit(move |state: &mut AppState| {
                    &mut state.settings_edits.providers.entry(kind).or_default()[slot]
                })
                .on_change(|state: &mut AppState, _| state.save_settings())
                .build(kit)
        };
        let antigravity = kind == ProviderKind::Antigravity;
        let enabled = Switch::new(settings.enabled)
            .web()
            .label(t!("Enabled"))
            .hide_label()
            .on_toggle(move |state: &mut AppState| state.toggle_provider_enabled(kind))
            .build(kit);
        let status_row = row()
            .gap(8.0)
            .center_y()
            .children(
                crate::provider_instance_ui::accent(state, kind)
                    .map(|accent| el().size(8.0, 8.0).radius(2.0).fill(accent)),
            )
            .child(el().size(8.0, 8.0).radius(4.0).fill(dot))
            .child(
                text(line)
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            .child(
                Button::new(t!("Refresh"))
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Outline)
                    .on_press(|state: &mut AppState| {
                        state.client.refresh_models(true);
                        state.check_providers(true);
                        state.check_provider_updates(true);
                    })
                    .build(kit),
            );
        let mut compaction_rows = vec![];
        if kind == ProviderKind::ClaudeCode {
            let current = match settings.idle_compaction {
                None => "default",
                Some(IdleCompactionMode::OnReturn) => "onReturn",
                Some(IdleCompactionMode::BeforeCacheExpires) => "beforeCacheExpires",
                Some(IdleCompactionMode::Off) => "off",
            };
            let typed = &state.settings_edits.auto_compact;
            compaction_rows.push(settings_row(
                kit,
                &t!("Auto-compact after"),
                Some(&t!(
                    "Compact after 100,000 to 1,000,000 tokens. Leave empty to use Claude's default."
                )),
                TextInput::new(typed)
                    .label(t!("Auto-compact after"))
                    .placeholder(t!("e.g. 300000"))
                    .width(Some(280.0))
                    .on_edit(|state: &mut AppState| &mut state.settings_edits.auto_compact)
                    .on_change(|state: &mut AppState, _| state.save_settings())
                    .build(kit),
            ));
            compaction_rows.push(settings_row(
                kit,
                &t!("Compact idle threads"),
                Some(&t!(
                    "When to compact an idle thread over 200,000 tokens: after you return, just before its prompt cache expires, or never. Overrides the default in Providers > Advanced."
                )),
                menu_select(
                    kit,
                    "settings-claude-idle-compaction",
                    &t!("Compact idle threads"),
                    &[
                        ("default", &t!("Use default")),
                        ("onReturn", &t!("When you return")),
                        ("beforeCacheExpires", &t!("Before the cache expires (beta)")),
                        ("off", &t!("Never")),
                    ],
                    current,
                    |state, id| {
                        let mut p = state.settings.provider(ProviderKind::ClaudeCode);
                        p.idle_compaction = idle_mode(id);
                        state.settings.providers.insert(ProviderKind::ClaudeCode, p);
                        state.save_settings();
                    },
                ),
            ));
        }
        let title = crate::provider_instance_ui::display_name(state, kind);
        cards = cards.child(section(
            kit,
            &title,
            "",
            provider_locks(
                state,
                kind,
                vec![
                    col()
                        .w_full()
                        .px(16.0)
                        .py(10.0)
                        .gap(8.0)
                        .child(status_row.w_full())
                        .children(crate::background_ui::update_row(state, kit, kind)),
                    settings_row(
                        kit,
                        &t!("Enabled"),
                        Some(&t!("Turned-off providers cannot start threads.")),
                        enabled,
                    ),
                    if antigravity {
                        settings_row(
                            kit,
                            &t!("Binary path"),
                            Some(&t!(
                                "Custom ACP executable. Leave empty to select automatically."
                            )),
                            field(binary, &t!("Binary path"), &t!("Automatic"), 0),
                        )
                    } else {
                        settings_row(
                            kit,
                            &t!("Executable"),
                            Some(&t!("Empty finds it on PATH.")),
                            field(binary, &t!("Executable"), &t!("On PATH"), 0),
                        )
                    },
                    settings_row(
                        kit,
                        &t!("Extra arguments"),
                        Some(&t!("Added to every launch.")),
                        field(args, &t!("Extra arguments"), &t!("--flag value"), 1),
                    ),
                    crate::provider_instance_ui::variables(state, kit, kind),
                ]
                .into_iter()
                .chain(compaction_rows)
                .chain(crate::provider_instance_ui::rows(state, kit, kind))
                .chain(
                    antigravity
                        .then(|| crate::antigravity_ui::rows(state, kit))
                        .into_iter()
                        .flatten(),
                )
                .chain(
                    matches!(
                        kind,
                        ProviderKind::ClaudeCode
                            | ProviderKind::Codex
                            | ProviderKind::Kiro
                            | ProviderKind::Grok
                            | ProviderKind::Fx
                    )
                    .then(|| {
                        crate::auth_ui::account_rows(
                            state,
                            kit,
                            &ochre_wire::auth::Target::Builtin(kind),
                        )
                    })
                    .into_iter()
                    .flatten(),
                )
                .collect(),
            ),
        ));
        cards = cards.child(crate::provider_models_ui::section(state, kit, kind));
    }
    cards.child(crate::acp_ui::agents_section(state, kit))
}

/// The rows of a provider card the managed policy owns: Enabled when the provider is not
/// allowed, and the launch settings a pin or the permission ceiling takes over.
fn provider_locks(state: &AppState, kind: ProviderKind, rows: Vec<El>) -> Vec<El> {
    let policy = state.client.policy();
    if !policy.is_managed() {
        return rows;
    }
    let fields = policy
        .providers()
        .locked_instance_fields()
        .remove(ochre_wire::policy::driver_of(kind))
        .unwrap_or_default();
    let organization = policy.organization().unwrap_or_default().to_owned();
    let locked = |name: &str| {
        fields
            .iter()
            .any(|f| f == name || f.starts_with(&format!("{name}.")))
    };
    rows.into_iter()
        .enumerate()
        .map(|(i, row)| {
            let reason = match i {
                1 => policy.provider_denial(kind),
                2 if locked("config.binaryPath") => Some(t!(
                    "Managed by {organization}.",
                    organization = organization
                )),
                3 if locked("config.launchArgs") => Some(t!(
                    "Managed by {organization}.",
                    organization = organization
                )),
                4 if locked("environment") => Some(t!(
                    "Managed by {organization}.",
                    organization = organization
                )),
                _ => None,
            };
            match reason {
                Some(reason) => denied_row(&reason, row),
                None => row,
            }
        })
        .collect()
}

// ---- Chat ----

/// A compact select built on a native picker menu (T3's `Select size="sm"`).
pub(crate) fn menu_select(
    kit: &Kit,
    key: &'static str,
    label: &str,
    options: &[(&'static str, &str)],
    current: &'static str,
    pick: impl Fn(&mut AppState, &str) + 'static,
) -> El {
    let items: Vec<(String, String)> = options
        .iter()
        .map(|(id, name)| ((*id).to_owned(), (*name).to_owned()))
        .collect();
    owned_select(kit, key, label, items, current.to_owned(), pick)
}

/// [`menu_select`] over options known only at run time.
pub(crate) fn owned_select(
    kit: &Kit,
    key: impl Into<String>,
    label: &str,
    items: Vec<(String, String)>,
    current: String,
    pick: impl Fn(&mut AppState, &str) + 'static,
) -> El {
    let shown = items
        .iter()
        .find(|(id, _)| *id == current)
        .map_or(current.clone(), |(_, name)| name.clone());
    // Wide enough for the longest name (a 14 px label is about 7.5 px a character).
    let longest = items
        .iter()
        .map(|(_, name)| name.chars().count())
        .max()
        .unwrap_or(0);
    let width = (longest as f32 * 7.5 + 44.0).clamp(160.0, 260.0);
    let pick = std::rc::Rc::new(pick);
    let key = key.into();
    row()
        .key(key.clone())
        .role("button")
        .label(label)
        .focusable(true)
        .w(width)
        .h(tap(28.0))
        .px(10.0)
        .gap(6.0)
        .center_y()
        .select_box(kit)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            let pick = pick.clone();
            state.show_menu(
                tx,
                rune::PopupMenu::picker(items.clone(), &current),
                key.as_str(),
                move |state: &mut AppState, picked, _| {
                    if let Some(id) = picked {
                        pick(state, id);
                    }
                },
            );
        })
        .child(
            text(shown)
                .font(kit.ty.ui)
                .color(kit.c.text_base)
                .grow(1.0)
                .truncate(),
        )
        .child(rune::icon(&icons::CHEVRON_DOWN, 12.0).color(kit.c.icon_faint))
}

/// Which kinds of tool call the hiding modes hide; shown while one of them is on.
fn hidden_tool_rows(state: &AppState, kit: &Kit) -> Vec<El> {
    use ochre_wire::settings::{HiddenTools, ToolCalls};
    if !matches!(
        state.settings.tool_calls,
        ToolCalls::HideSuccessful | ToolCalls::HideAll
    ) {
        return vec![];
    }
    let h = state.settings.hidden_tools;
    type Field = fn(&mut HiddenTools) -> &mut bool;
    let kinds: [(String, String, bool, Field); 5] = [
        (
            t!("Commands"),
            t!("Shell commands such as Bash."),
            h.commands,
            |t| &mut t.commands,
        ),
        (
            t!("File edits"),
            t!("Edit, Write and other file changes."),
            h.file_edits,
            |t| &mut t.file_edits,
        ),
        (
            t!("File reads and searches"),
            t!("Read, Grep, Glob and LS."),
            h.reads,
            |t| &mut t.reads,
        ),
        (
            t!("Web searches and fetches"),
            t!("WebSearch and WebFetch."),
            h.web,
            |t| &mut t.web,
        ),
        (
            t!("Other tools"),
            t!("MCP tools, to-do lists and every other tool."),
            h.other,
            |t| &mut t.other,
        ),
    ];
    kinds
        .into_iter()
        .map(|(title, description, on, field)| {
            settings_row(
                kit,
                &title,
                Some(&description),
                switch_row(&title, on, move |state: &mut AppState| {
                    let f = field(&mut state.settings.hidden_tools);
                    *f = !*f;
                    state.save_settings();
                })
                .build(kit),
            )
            .pl(32.0)
        })
        .collect()
}

/// T3's `SettingResetButton`: a small undo button that puts a setting back to its default.
pub(crate) fn reset_button(
    kit: &Kit,
    label: &str,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    el().role("button")
        .label(label)
        .help(t!("Reset to default"))
        .focusable(true)
        .size(tap(24.0), tap(24.0))
        .center()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press(on_press)
        .child(rune::icon(&icons::UNDO, 12.0).color(kit.c.icon_muted))
}

/// T3's `Time format` row: the clock timestamps use.
fn time_format_row(state: &AppState, kit: &Kit) -> El {
    use ochre_i18n::format::TimeFormat;
    let current = TimeFormat::parse(&state.settings.timestamp_format);
    let reset = (current != TimeFormat::parse(&state.defaults.timestamp_format)).then(|| {
        reset_button(
            kit,
            &t!("Reset time format to default"),
            |state: &mut AppState| {
                state.settings.timestamp_format = state.defaults.timestamp_format.clone();
                state.save_settings();
            },
        )
    });
    let options = vec![
        (TimeFormat::Locale.as_str().to_owned(), t!("System default")),
        (TimeFormat::Hour12.as_str().to_owned(), t!("12-hour")),
        (TimeFormat::Hour24.as_str().to_owned(), t!("24-hour")),
    ];
    settings_row(
        kit,
        &t!("Time format"),
        Some(&jsx!(
            "System default follows your browser or OS clock preference."
        )),
        row()
            .gap(8.0)
            .center_y()
            .children(reset)
            .child(owned_select(
                kit,
                "settings-time-format",
                &t!("Timestamp format"),
                options,
                current.as_str().to_owned(),
                |state, id| {
                    state.settings.timestamp_format = id.to_owned();
                    state.save_settings();
                },
            )),
    )
}

/// T3's Display section: the UI language and the 12/24-hour clock. Dates, times and numbers
/// follow the system's regional locale.
fn display_section(state: &AppState, kit: &Kit) -> El {
    use ochre_i18n::{SUPPORTED_LOCALES, SYSTEM_LANGUAGE, native_language_name};
    let current = if SUPPORTED_LOCALES.contains(&state.settings.language.as_str()) {
        state.settings.language.clone()
    } else {
        SYSTEM_LANGUAGE.to_owned()
    };
    let mut items = vec![(SYSTEM_LANGUAGE.to_owned(), t!("System default"))];
    items.extend(SUPPORTED_LOCALES.iter().map(|locale| {
        (
            (*locale).to_owned(),
            native_language_name(locale).to_owned(),
        )
    }));
    let reset = (state.settings.language != state.defaults.language).then(|| {
        reset_button(
            kit,
            &t!("Reset language to default"),
            |state: &mut AppState| {
                state.settings.language = state.defaults.language.clone();
                state.save_settings();
            },
        )
    });
    let clock = time_format_row(state, kit);
    section(
        kit,
        &t!("Display"),
        "",
        lock_rows(
            vec![
                crate::settings_rows::switch_setting(
                    state,
                    kit,
                    None,
                    &t!("Show usage consumed"),
                    &jsx!(
                        "Fill usage limit bars from 0% to 100% used instead of draining the remaining allowance."
                    ),
                    &t!("Show usage consumed"),
                    &t!("Reset usage limit bar direction to default"),
                    state.settings.usage_limits_show_used,
                    state.defaults.usage_limits_show_used,
                    |s, on| s.usage_limits_show_used = on,
                ),
                settings_row(
                    kit,
                    &t!("Language"),
                    Some(&jsx!("System default follows your browser or OS language.")),
                    row()
                        .gap(8.0)
                        .center_y()
                        .children(reset)
                        .child(owned_select(
                            kit,
                            "settings-language",
                            &t!("Language"),
                            items,
                            current,
                            |state, id| {
                                state.settings.language = id.to_owned();
                                state.save_settings();
                            },
                        )),
                ),
                clock,
            ],
            &[&[], &["language"], &["timestamp_format"]],
        ),
    )
}

/// T3's "Subagents and side chats" section: where a click opens a side chat.
fn side_threads_section(state: &AppState, kit: &Kit) -> El {
    use ochre_wire::settings::SideThreadOpenTarget;
    let current = state.settings.side_thread_open_target;
    let modifier = if cfg!(target_os = "macos") {
        "\u{2318}"
    } else {
        "Ctrl"
    };
    let reset = (current != state.defaults.side_thread_open_target).then(|| {
        reset_button(
            kit,
            &t!("Reset where subagents and side chats open to default"),
            |state: &mut AppState| {
                state.settings.side_thread_open_target = state.defaults.side_thread_open_target;
                state.save_settings();
            },
        )
    });
    let select = menu_select(
        kit,
        "settings-side-thread-open-target",
        &t!("Open subagents and side chats in"),
        &[("panel", &t!("Side panel")), ("main", &t!("Main view"))],
        match current {
            SideThreadOpenTarget::Panel => "panel",
            SideThreadOpenTarget::Main => "main",
        },
        |state, id| {
            state.settings.side_thread_open_target = if id == "main" {
                SideThreadOpenTarget::Main
            } else {
                SideThreadOpenTarget::Panel
            };
            state.save_settings();
        },
    );
    section(
        kit,
        &t!("Subagents and side chats"),
        "",
        lock_rows(
            vec![settings_row(
                kit,
                &t!("Open subagents and side chats in"),
                Some(&match current {
                    SideThreadOpenTarget::Panel => t!(
                        "Where a click opens a subagent or a side chat. {modifier}-click or middle-click opens it in the main view instead.",
                        modifier = modifier
                    ),
                    SideThreadOpenTarget::Main => t!(
                        "Where a click opens a subagent or a side chat. {modifier}-click or middle-click opens it in the side panel instead.",
                        modifier = modifier
                    ),
                }),
                row().gap(8.0).center_y().children(reset).child(select),
            )],
            &[&["side_thread_open_target"]],
        ),
    )
}

fn chat_section(state: &AppState, kit: &Kit) -> El {
    use ochre_wire::settings::{SendShortcut, ToolCalls};
    let current = match state.settings.tool_calls {
        ToolCalls::ShowAll => "show-all",
        ToolCalls::HideSuccessful => "hide-successful",
        ToolCalls::HideAll => "hide-all",
        ToolCalls::Zen => "zen",
    };
    let composer = {
        let mut rows = vec![crate::settings_rows::composer_rows(state, kit).remove(0)];
        rows.push(settings_row(
            kit,
            &t!("Send shortcut"),
            Some(&t!(
                "Choose when Enter sends a prompt or inserts a new line"
            )),
            menu_select(
                kit,
                "settings-send-shortcut",
                &t!("Send shortcut"),
                &[
                    ("enter", &t!("Enter")),
                    (
                        "mod-enter-multiline",
                        &t!(
                            "{modifierLabel} + Enter for multiline prompts",
                            modifierLabel = "Ctrl"
                        ),
                    ),
                    (
                        "mod-enter",
                        &t!("{modifierLabel} + Enter always", modifierLabel = "Ctrl"),
                    ),
                ],
                match state.settings.send_shortcut {
                    SendShortcut::Enter => "enter",
                    SendShortcut::ModEnterMultiline => "mod-enter-multiline",
                    SendShortcut::ModEnter => "mod-enter",
                },
                |state, id| {
                    state.settings.send_shortcut = match id {
                        "mod-enter-multiline" => SendShortcut::ModEnterMultiline,
                        "mod-enter" => SendShortcut::ModEnter,
                        _ => SendShortcut::Enter,
                    };
                    state.save_settings();
                },
            ),
        ));
        rows.extend(
            crate::settings_rows::composer_rows(state, kit)
                .into_iter()
                .skip(1),
        );
        section(kit, &t!("Composer"), "", rows)
    };
    let follow_ups = section(
        kit,
        &t!("Follow-ups"),
        "",
        lock_rows(
            vec![settings_row(
                kit,
                &t!("Follow-up behavior"),
                Some(&match state.settings.send_shortcut {
                    SendShortcut::ModEnterMultiline => t!(
                        "Queue follow-ups while the agent runs or steer the current run. Press {modifier} + Enter for single-line prompts or {modifier} + Shift + Enter for multiline prompts to do the opposite for one message.",
                        modifier = "Ctrl"
                    ),
                    SendShortcut::ModEnter => t!(
                        "Queue follow-ups while the agent runs or steer the current run. Press {modifier} + Shift + Enter to do the opposite for one message.",
                        modifier = "Ctrl"
                    ),
                    SendShortcut::Enter => t!(
                        "Queue follow-ups while the agent runs or steer the current run. Press {modifier} + Enter to do the opposite for one message.",
                        modifier = "Ctrl"
                    ),
                }),
                menu_select(
                    kit,
                    "settings-follow-up",
                    &t!("Follow-up behavior"),
                    &[("steer", &t!("Steer")), ("queue", &t!("Queue"))],
                    match state.settings.follow_up {
                        ochre_wire::settings::FollowUp::Steer => "steer",
                        ochre_wire::settings::FollowUp::Queue => "queue",
                    },
                    |state, id| {
                        state.settings.follow_up = if id == "queue" {
                            ochre_wire::settings::FollowUp::Queue
                        } else {
                            ochre_wire::settings::FollowUp::Steer
                        };
                        state.save_settings();
                    },
                ),
            )],
            &[&["follow_up"]],
        ),
    );
    let opening = section(
        kit,
        &t!("Opening threads"),
        "",
        vec![crate::settings_rows::switch_setting(
            state,
            kit,
            None,
            &t!("Open threads at your last message"),
            &t!(
                "Show your last message at the top with the reply below it, instead of jumping to the end."
            ),
            &t!("Open threads at your last message"),
            &t!("Reset open threads at your last message to default"),
            state.settings.open_threads_at_last_user_message,
            state.defaults.open_threads_at_last_user_message,
            |s, v| s.open_threads_at_last_user_message = v,
        )],
    );
    let activity = section(
        kit,
        &t!("Activity"),
        "",
        lock_rows(
            vec![
            settings_row(
                kit,
                &t!("Tool calls in chat"),
                Some(&t!(
                    "Hide the commands, edits, and searches agents run. Hide successful keeps failures. Zen shows only final answers. Approvals, questions, and errors always show."
                )),
                menu_select(
                    kit,
                    "settings-tool-calls",
                    &t!("Tool calls in chat"),
                    &[
                        ("show-all", &t!("Show all")),
                        ("hide-successful", &t!("Hide successful")),
                        ("hide-all", &t!("Hide all")),
                        ("zen", &t!("Zen", context = "tool call visibility")),
                    ],
                    current,
                    |state, id| {
                        state.settings.tool_calls = match id {
                            "hide-successful" => ToolCalls::HideSuccessful,
                            "hide-all" => ToolCalls::HideAll,
                            "zen" => ToolCalls::Zen,
                            _ => ToolCalls::ShowAll,
                        };
                        state.save_settings();
                    },
                ),
            )
            ]
            .into_iter()
            .chain(hidden_tool_rows(state, kit))
            .collect(),
            &[
                &["tool_calls"],
                &["hidden_tools"],
                &["hidden_tools"],
                &["hidden_tools"],
                &["hidden_tools"],
                &["hidden_tools"],
            ],
        ),
    );
    let screen_reader = section(
        kit,
        &t!("Screen reader"),
        "",
        crate::settings_rows::screen_reader_rows(state, kit),
    );
    col()
        .w_full()
        .gap(24.0)
        .child(composer)
        .child(follow_ups)
        .child(opening)
        .child(activity)
        .child(screen_reader)
}

// ---- Source control (T3's SourceControlWritingSettings) ----

/// T3's "Commits & pull requests": how commit messages and pull request text are written,
/// whether pull request templates are followed, and the model that writes them.
fn source_control_section(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    use ochre_wire::scm_text::WritingStyle;
    let scoped = state.scoped();
    let sc = &scoped.source_control;
    let (current, description) = match sc.writing_style {
        WritingStyle::RepoConventions => (
            "repo_conventions",
            &t!(
                "Commit messages and pull request titles and descriptions match each project's history."
            ),
        ),
        WritingStyle::ConventionalCommits => (
            "conventional_commits",
            &t!("Conventional Commit prefixes, with short pull request titles and descriptions."),
        ),
        WritingStyle::Custom => (
            "custom",
            &t!(
                "Your instructions shape commit messages and pull request titles and descriptions."
            ),
        ),
    };
    let mut rows = vec![scoped_row(
        state,
        kit,
        Scoped::WritingStyle,
        &t!("Commit and pull request writing"),
        Some(description),
        menu_select(
            kit,
            "settings-writing-style",
            &t!("Commit and pull request writing"),
            &[
                ("repo_conventions", &t!("Repository conventions")),
                ("conventional_commits", &t!("Conventional Commits")),
                ("custom", &t!("Custom instructions")),
            ],
            current,
            |state, id| {
                let style = match id {
                    "conventional_commits" => WritingStyle::ConventionalCommits,
                    "custom" => WritingStyle::Custom,
                    _ => WritingStyle::RepoConventions,
                };
                state.edit_scoped(|s| s.source_control.writing_style = style);
            },
        ),
    )];
    if sc.writing_style == WritingStyle::Custom {
        rows.push(
            inert_in_project_scope(col().w_full().px(16.0).py(12.0)).child(
                crate::broadcast::TextArea::new(&state.settings_edits.custom_instructions)
                    .label(t!("Custom commit and pull request instructions"))
                    .placeholder(t!(
                        "Describe how commit messages and pull requests should be written."
                    ))
                    .width(None)
                    .auto_grow(3, 10)
                    .on_edit(|state: &mut AppState| &mut state.settings_edits.custom_instructions)
                    .on_change(|state: &mut AppState, _| state.save_settings())
                    .build(kit)
                    .key("settings-custom-instructions"),
            ),
        );
    }
    // A self-hosted host whose name gives it away to nobody is told to Ochre per project.
    if let Some(project) = state.settings_project.clone() {
        use ochre_wire::forge::ForgeKind;
        let current = state
            .settings
            .project_overrides
            .get(project.as_str())
            .and_then(|o| o.forge)
            .map_or("detect", ForgeKind::key);
        let detect = t!("Detect automatically");
        let hosts: Vec<(&str, String)> = std::iter::once(("detect", detect))
            .chain(ochre_wire::forge::ALL_KINDS.into_iter().filter_map(|k| {
                // TanStack Source is a private beta, offered only with its feature flag.
                if k == ForgeKind::TanStack && !ochre_wire::forge::feature_flag("tanstack_source") {
                    return None;
                }
                Some((
                    k.key(),
                    match k {
                        ForgeKind::GitHub => t!("GitHub"),
                        ForgeKind::GitLab => t!("GitLab"),
                        other => other.picker_label().to_owned(),
                    },
                ))
            }))
            .collect();
        let host_options: Vec<(&str, &str)> = hosts.iter().map(|(k, l)| (*k, l.as_str())).collect();
        rows.push(settings_row(
            kit,
            &t!("Source control host"),
            Some(&t!(
                "Which kind of host this project's remote is on. By default it is recognized from the host's name, or from a signed-in GitHub or GitLab command line."
            )),
            menu_select(
                kit,
                "settings-forge-host",
                &t!("Source control host"),
                &host_options,
                current,
                move |state, id| {
                    let kind = ForgeKind::from_key(id);
                    let o = state
                        .settings
                        .project_overrides
                        .entry(project.as_str().to_owned())
                        .or_default();
                    o.forge = kind;
                    if o.is_empty() {
                        state.settings.project_overrides.remove(project.as_str());
                    }
                    state.save_settings();
                },
            ),
        ));
    }
    rows.push(managed_row(
        &["source_control.follow_templates"],
        settings_row(
            kit,
            &t!("Follow pull request templates"),
            Some(&t!(
                "Use the repository's pull request template when it has one."
            )),
            switch_row(
                &t!("Follow pull request templates"),
                sc.follow_templates,
                |state: &mut AppState| {
                    state.settings.source_control.follow_templates =
                        !state.settings.source_control.follow_templates;
                    state.save_settings();
                },
            )
            .build(kit),
        ),
    ));
    rows.push(managed_row(
        &["pull_request_links_open_in_app"],
        settings_row(
        kit,
        &t!("Open pull requests in Ochre"),
        Some(&t!(
            "Clicking a pull request link opens it in Ochre. Turn off to open pull request links like any other link, on your git host."
        )),
        switch_row(
            &t!("Open pull requests in Ochre"),
            state.settings.pull_request_links_open_in_app,
            |state: &mut AppState| {
                state.settings.pull_request_links_open_in_app =
                    !state.settings.pull_request_links_open_in_app;
                state.save_settings();
            },
        )
        .build(kit),
        ),
    ));
    let separate = sc.writer_model.is_some();
    let mut writer = row().gap(12.0).center_y();
    if separate {
        // T3's picker lists every enabled agent's models, grouped by agent.
        let mut picks: Vec<(String, ochre_core::ProviderKind, String)> = Vec::new();
        for kind in [
            ochre_core::ProviderKind::ClaudeCode,
            ochre_core::ProviderKind::Codex,
            ochre_core::ProviderKind::OpenCode,
            ochre_core::ProviderKind::Pi,
            ochre_core::ProviderKind::Muse,
        ] {
            if !state.settings.provider(kind).enabled {
                continue;
            }
            for m in state.client.model_names_for(kind, None).iter() {
                picks.push((m.name.clone(), kind, m.slug.clone()));
            }
        }
        let grouped: Vec<(&str, &str)> = picks
            .iter()
            .map(|(l, k, _)| (k.label(), l.as_str()))
            .collect();
        let current = picks
            .iter()
            .find(|(_, k, slug)| {
                *k == sc.writer_provider && sc.writer_model.as_deref() == Some(slug)
            })
            .map(|(l, _, _)| l.as_str())
            .or(sc.writer_model.as_deref());
        writer = writer.child(
            Select::grouped("settings-writer-model", &grouped)
                .appearance(SelectAppearance::Field)
                .width(220.0)
                .menu_width(260.0)
                .label(t!("Source control writer model"))
                .current(current)
                .open(state.writer_select_open)
                .on_toggle(|state: &mut AppState| {
                    state.writer_select_open = !state.writer_select_open;
                })
                .on_close(|state: &mut AppState| state.writer_select_open = false)
                .on_choose(move |state: &mut AppState, option, _| {
                    // A name both agents use stays with the agent already picked.
                    let pick = picks
                        .iter()
                        .find(|(l, k, _)| {
                            l == option && *k == state.scoped().source_control.writer_provider
                        })
                        .or_else(|| picks.iter().find(|(l, _, _)| l == option));
                    if let Some((_, kind, slug)) = pick {
                        let (kind, slug) = (*kind, slug.clone());
                        state.edit_scoped(|s| {
                            s.source_control.writer_provider = kind;
                            s.source_control.writer_model = Some(slug);
                        });
                    }
                })
                .build(kit, overlays),
        );
    }
    writer = writer.child(
        switch_row(
            &t!("Use a separate source control writer model"),
            separate,
            |state: &mut AppState| {
                // On, it starts at the text generation model: Claude's Haiku.
                let haiku = state
                    .client
                    .model_names_for(ochre_core::ProviderKind::ClaudeCode, None)
                    .iter()
                    .find(|m| m.slug.contains("haiku"))
                    .map_or_else(|| "haiku".to_owned(), |m| m.slug.clone());
                state.edit_scoped(|s| {
                    s.source_control.writer_provider = ochre_core::ProviderKind::ClaudeCode;
                    s.source_control.writer_model = match s.source_control.writer_model {
                        Some(_) => None,
                        None => Some(haiku),
                    };
                });
            },
        )
        .build(kit),
    );
    rows.push(scoped_row(
        state,
        kit,
        Scoped::Writer,
        &t!("Source control writer model"),
        Some(&t!(
            "Model for commit messages, pull request text, and branch or bookmark names. When \
             disabled, use the text generation model configured for this environment."
        )),
        writer,
    ));
    rows.extend(review_guide_rows(state, kit, overlays));
    section(
        kit,
        &t!("Commits & pull requests"),
        &t!("How Ochre writes commits and pull requests."),
        rows,
    )
}

/// T3's review guide settings: the switch, the model (a coding agent that reads the checkout,
/// so Claude Code) and the maintainer's preferences.
fn review_guide_rows(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> Vec<El> {
    let scoped = state.scoped();
    let sc = &scoped.source_control;
    let mut rows = vec![settings_row(
        kit,
        &t!("Review guides"),
        Some(&t!(
            "Add a Guide tab to pull requests. An agent explains the changes and points out decisions that need review."
        )),
        switch_row(
            &t!("Review guides"),
            sc.review_guides_enabled,
            |state: &mut AppState| {
                state.settings.source_control.review_guides_enabled =
                    !state.settings.source_control.review_guides_enabled;
                state.save_settings();
            },
        )
        .build(kit),
    )];
    if !sc.review_guides_enabled {
        return rows;
    }
    let separate = sc.review_guide_model.is_some();
    let mut control = row().gap(12.0).center_y();
    if separate {
        // Only the agents that read a checkout: Claude Code and, when enabled, Codex.
        let mut picks: Vec<(String, ochre_core::ProviderKind, String)> = Vec::new();
        for kind in [
            ochre_core::ProviderKind::ClaudeCode,
            ochre_core::ProviderKind::Codex,
        ] {
            if kind != ochre_core::ProviderKind::ClaudeCode
                && !state.settings.provider(kind).enabled
            {
                continue;
            }
            for m in state.client.model_names_for(kind, None).iter() {
                picks.push((m.name.clone(), kind, m.slug.clone()));
            }
        }
        let grouped: Vec<(&str, &str)> = picks
            .iter()
            .map(|(name, kind, _)| (kind.label(), name.as_str()))
            .collect();
        let current = picks
            .iter()
            .find(|(_, kind, slug)| {
                *kind == sc.review_guide_provider && sc.review_guide_model.as_deref() == Some(slug)
            })
            .map(|(name, _, _)| name.as_str())
            .or(sc.review_guide_model.as_deref());
        control = control.child(
            Select::grouped("settings-guide-model", &grouped)
                .appearance(SelectAppearance::Field)
                .width(220.0)
                .menu_width(260.0)
                .label(t!("Review guide model"))
                .current(current)
                .open(state.guide_select_open)
                .on_toggle(|state: &mut AppState| {
                    state.guide_select_open = !state.guide_select_open;
                })
                .on_close(|state: &mut AppState| state.guide_select_open = false)
                .on_choose(move |state: &mut AppState, option, _| {
                    // A name both agents use stays with the agent already picked.
                    let pick = picks
                        .iter()
                        .find(|(name, kind, _)| {
                            name == option
                                && *kind == state.scoped().source_control.review_guide_provider
                        })
                        .or_else(|| picks.iter().find(|(name, _, _)| name == option));
                    if let Some((_, kind, slug)) = pick {
                        let (kind, slug) = (*kind, slug.clone());
                        state.edit_scoped(|s| {
                            s.source_control.review_guide_provider = kind;
                            s.source_control.review_guide_model = Some(slug);
                        });
                    }
                })
                .build(kit, overlays),
        );
    }
    control = control.child(
        switch_row(
            &t!("Use a separate review guide model"),
            separate,
            |state: &mut AppState| {
                let sonnet = state
                    .client
                    .model_names_for(ochre_core::ProviderKind::ClaudeCode, None)
                    .iter()
                    .find(|m| m.slug.contains("sonnet"))
                    .map_or_else(|| "sonnet".to_owned(), |m| m.slug.clone());
                state.edit_scoped(|s| {
                    let sc = &mut s.source_control;
                    sc.review_guide_provider = ochre_core::ProviderKind::ClaudeCode;
                    sc.review_guide_model = match sc.review_guide_model {
                        Some(_) => None,
                        None => Some(sonnet),
                    };
                });
            },
        )
        .build(kit),
    );
    rows.push(scoped_row(
        state,
        kit,
        Scoped::GuideModel,
        &t!("Review guide model"),
        Some(&t!(
            "Must be a coding agent: it reads the pull request over many steps. Off uses the writer model when that is a Claude Code or Codex model, else Claude's Sonnet."
        )),
        control,
    ));
    rows.push(
        col()
            .w_full()
            .child(scoped_row(
                state,
                kit,
                Scoped::GuideInstructions,
                &t!("Review guide instructions"),
                Some(&t!(
                    "Your preferences for review guides: what to show first, dwell on, or skip. The guide's format and coverage stay the same."
                )),
                el(),
            ))
            .child(
                col().w_full().px(16.0).pb(12.0).child(
                    crate::broadcast::TextArea::new(&state.settings_edits.review_guide_instructions)
                        .label(t!("Review guide instructions"))
                        .placeholder(t!("Lead with the tests. Skip generated files."))
                        .width(None)
                        .auto_grow(3, 10)
                        .on_edit(|state: &mut AppState| {
                            &mut state.settings_edits.review_guide_instructions
                        })
                        .on_change(|state: &mut AppState, _| state.save_settings())
                        .build(kit)
                        .key("settings-guide-instructions"),
                ),
            ),
    );
    rows
}

// ---- Maintenance (T3's BackgroundActivitySettings) ----

fn maintenance_section(state: &AppState, kit: &Kit) -> El {
    let keep_awake = state.settings.keep_awake_while_agents_work;
    let keep_awake_reset = (!keep_awake).then(|| {
        el().key("settings-keep-awake-reset")
            .role("button")
            .label(t!("Reset keep awake while agents work to default"))
            .help(t!("Reset to default"))
            .focusable(true)
            .size(tap(24.0), tap(24.0))
            .center()
            .radius(kit.radius.md)
            .hover(kit.c.hover)
            .on_press(|state: &mut AppState| {
                state.settings.keep_awake_while_agents_work = true;
                state.save_settings();
            })
            .child(rune::icon(&icons::UNDO, 12.0).color(kit.c.icon_muted))
    });
    section(
        kit,
        &t!("Background activity"),
        &t!("Work Ochre does on its own while it runs."),
        vec![
            crate::settings_rows::continue_threads_row(state, kit),
            crate::background_ui::activity_row(state, kit),
            settings_row(
                kit,
                &t!("Keep awake while agents work"),
                Some(&t!(
                    "Stop the computer from going to sleep while agents are working, and let it sleep once they finish. Closing a laptop lid still puts it to sleep."
                )),
                row().gap(8.0).center_y().children(keep_awake_reset).child(
                    switch_row(
                        &t!("Keep awake while agents work"),
                        keep_awake,
                        |state: &mut AppState| {
                            state.settings.keep_awake_while_agents_work =
                                !state.settings.keep_awake_while_agents_work;
                            state.save_settings();
                        },
                    )
                    .build(kit)
                    .key("settings-keep-awake"),
                ),
            ),
        ],
    )
}

// ---- Threads (T3's /settings/threads) ----

fn threads_page(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let scoped = state.scoped();
    let mut settle = vec![
        scoped_row(
            state,
            kit,
            Scoped::SettleOnMerge,
            &t!("Auto-settle merged threads"),
            Some(&t!(
                "Settle a thread when its pull request merges. Closed pull requests still settle automatically."
            )),
            switch_row(
                &t!("Auto-settle merged threads"),
                scoped.auto_settle_on_merge,
                |state: &mut AppState| {
                    state.edit_scoped(|s| s.auto_settle_on_merge = !s.auto_settle_on_merge)
                },
            )
            .build(kit)
            .key("settings-settle-merged"),
        ),
        scoped_row(
            state,
            kit,
            Scoped::SettleAfterDays,
            &t!("Auto-settle inactive threads"),
            Some(&t!(
                "Sidebar threads with no activity for this long settle automatically."
            )),
            switch_row(
                &t!("Auto-settle inactive threads"),
                scoped.auto_settle_after_days.is_some(),
                |state: &mut AppState| {
                    state.edit_scoped(|s| {
                        s.auto_settle_after_days = match s.auto_settle_after_days {
                            Some(_) => None,
                            None => Some(7),
                        }
                    })
                },
            )
            .build(kit)
            .key("settings-settle-inactive"),
        ),
    ];
    if let Some(days) = scoped.auto_settle_after_days {
        let stepper = |minus: bool| {
            step_button(
                kit,
                format!(
                    "settings-settle-days-{}",
                    if minus { "less" } else { "more" }
                ),
                if minus {
                    t!("Decrease days of inactivity before auto-settle")
                } else {
                    t!("Increase days of inactivity before auto-settle")
                },
                minus,
                move |state: &mut AppState| {
                    state.edit_scoped(|s| {
                        let d = s.auto_settle_after_days.unwrap_or(7);
                        s.auto_settle_after_days = Some(if minus {
                            d.saturating_sub(1).max(1)
                        } else {
                            (d + 1).min(90)
                        });
                    })
                },
            )
        };
        settle.push(scoped_row(
            state,
            kit,
            Scoped::SettleAfterDays,
            &t!("Days of inactivity before auto-settle"),
            Some(&t!("Any new activity un-settles a thread automatically.")),
            row()
                .gap(6.0)
                .center_y()
                .child(stepper(true))
                .child(
                    readout(kit, &days.to_string())
                        .label(t!("Days of inactivity before auto-settle")),
                )
                .child(stepper(false)),
        ));
        settle.push(scoped_row(
            state,
            kit,
            Scoped::SettleKeepPrs,
            &t!("Keep threads with a PR"),
            Some(&t!(
                "Inactivity does not settle threads with a pull request. Merge and close still do."
            )),
            switch_row(
                &t!("Keep threads with a PR"),
                scoped.auto_settle_keep_prs,
                |state: &mut AppState| {
                    state.edit_scoped(|s| s.auto_settle_keep_prs = !s.auto_settle_keep_prs)
                },
            )
            .build(kit)
            .key("settings-settle-keep-prs"),
        ));
    }
    col()
        .w_full()
        .gap(24.0)
        .child(crate::settings_rows::new_projects_section(state, kit))
        .child(crate::snooze_ui::section_of(state, kit))
        .child(section(
            kit,
            &t!("Auto-settle"),
            &t!("When threads move to Settled on their own."),
            settle,
        ))
        .child(section(
        kit,
        &t!("Usage limits"),
        &t!("What happens when a provider's usage limit stops a thread."),
        vec![
            settings_row(
                kit,
                &t!("Resume after usage limits"),
                Some(&t!("Automatically resume threads when their usage limits reset. You can cancel auto-resume in each thread.")),
                switch_row(
                    &t!("Resume after usage limits"),
                    state.settings.auto_resume_limited,
                    |state: &mut AppState| {
                        state.settings.auto_resume_limited = !state.settings.auto_resume_limited;
                        state.save_settings();
                    },
                )
                .build(kit)
                .key("settings-auto-resume-limited"),
            ),
            settings_row(
                kit,
                &t!("Snooze until limits reset"),
                Some(&t!("Snooze threads until their usage limits reset. Enable auto-resume to continue the agent after the reset.")),
                switch_row(
                    &t!("Snooze until limits reset"),
                    state.settings.snooze_limited,
                    |state: &mut AppState| {
                        state.settings.snooze_limited = !state.settings.snooze_limited;
                        state.save_settings();
                    },
                )
                .build(kit)
                .key("settings-snooze-limited"),
            ),
        ],
    ))
    .child(crate::settings_rows::text_generation_section(state, kit, overlays))
}

// ---- Worktrees (T3's WorktreesSettings and its cleanup rules) ----

fn worktrees_page(state: &AppState, kit: &Kit) -> El {
    let folder = TextInput::new(&state.settings_edits.worktrees)
        .label(t!("Worktrees folder"))
        .placeholder(if cfg!(target_os = "linux") {
            "/home/me/ochre-worktrees"
        } else {
            r"C:\src\ochre-worktrees"
        })
        .width(Some(240.0))
        .on_edit(|state: &mut AppState| &mut state.settings_edits.worktrees)
        .on_change(|state: &mut AppState, _| state.save_settings())
        .build(kit);
    col()
        .w_full()
        .gap(24.0)
        .child(section(
            kit,
            &t!("Creation", context = "settings section about creating worktrees"),
            &t!("How Ochre creates thread worktrees."),
            lock_rows(vec![settings_row(
                kit,
                &t!("Worktrees folder"),
                Some(
                    &t!("Where thread worktrees are created. Empty uses the default inside Ochre's data folder."),
                ),
                folder,
            ), start_from_remote_row(state, kit)],
                &[&["worktrees_dir"], &["new_worktrees_start_from_origin"]],
            ),
        ))
        .child(branches_section(state, kit))
        .child(cleanup_rules_section(state, kit))
}

/// T3's `BranchNamingSettings`: how a new worktree's branch is named from the first message.
fn branches_section(state: &AppState, kit: &Kit) -> El {
    use ochre_wire::git::BranchNamingMode as Mode;
    let scoped = state.scoped();
    let mode = scoped.branch_naming_mode;
    let description = if mode == Mode::Semantic {
        t!(
            "The model chooses a prefix that describes the work, such as feat/add-search, fix/login-timeout, or refactor/auth."
        )
    } else {
        t!("Choose how new worktree branches are named from your first message.")
    };
    let current = match mode {
        Mode::Static => "static",
        Mode::Semantic => "semantic",
        Mode::Custom => "custom",
    };
    let mut rows = vec![scoped_row(
        state,
        kit,
        Scoped::BranchNaming,
        &t!("Worktree branch naming"),
        Some(&description),
        menu_select(
            kit,
            "settings-branch-naming",
            &t!("Worktree branch naming"),
            &[
                ("static", &t!("Static prefix")),
                ("semantic", &t!("Semantic prefix")),
                ("custom", &t!("Custom instructions")),
            ],
            current,
            |state, id| {
                let mode = match id {
                    "semantic" => Mode::Semantic,
                    "custom" => Mode::Custom,
                    _ => Mode::Static,
                };
                state.edit_scoped(|s| s.branch_naming_mode = mode);
            },
        ),
    )];
    if mode == Mode::Static {
        rows.push(scoped_row(
            state,
            kit,
            Scoped::BranchPrefix,
            &t!("Branch prefix"),
            Some(&t!(
                "For example, ochre or ochre/ produces ochre/add-search. Leave empty for no prefix."
            )),
            TextInput::new(&state.settings_edits.branch_prefix)
                .label(t!("Branch prefix"))
                .placeholder(t!("No prefix"))
                .width(Some(200.0))
                .on_edit(|state: &mut AppState| &mut state.settings_edits.branch_prefix)
                .on_change(|state: &mut AppState, _| state.save_settings())
                .build(kit),
        ));
    }
    if mode == Mode::Custom {
        rows.push(scoped_row(
            state,
            kit,
            Scoped::BranchInstructions,
            &t!("Branch naming instructions"),
            Some(&t!(
                "Appended to the naming prompt. The model returns the complete branch name; no prefix or suffix is added."
            )),
            el(),
        ));
        rows.push(
            col().w_full().px(16.0).py(12.0).child(
                crate::broadcast::TextArea::new(&state.settings_edits.branch_instructions)
                    .label(t!("Branch naming instructions"))
                    .placeholder(t!(
                        "Use julius/ followed by the issue ID and a short description."
                    ))
                    .width(None)
                    .auto_grow(3, 10)
                    .on_edit(|state: &mut AppState| &mut state.settings_edits.branch_instructions)
                    .on_change(|state: &mut AppState, _| state.save_settings())
                    .build(kit)
                    .key("settings-branch-instructions"),
            ),
        );
    }
    section(kit, &t!("Branches"), "", rows)
}

fn start_from_remote_row(state: &AppState, kit: &Kit) -> El {
    let on = state.scoped().new_worktrees_start_from_origin;
    scoped_row(
        state,
        kit,
        Scoped::StartFromOrigin,
        &t!("Start from remote"),
        Some(&t!(
            "Uses the latest commit of the base branch’s tracked remote branch, even if its name differs. Otherwise uses the same-named branch on origin. Uses your local branch if that remote branch is missing."
        )),
        switch_row(
            &t!("Start new worktrees from remote by default"),
            on,
            |state: &mut AppState| {
                state.edit_scoped(|s| {
                    s.new_worktrees_start_from_origin = !s.new_worktrees_start_from_origin
                })
            },
        )
        .build(kit),
    )
}

/// The rules being edited: every project's, or the shown project's own (`None` unless it has
/// custom rules).
fn shown_rules(state: &AppState) -> Option<&ochre_wire::settings::WorktreeCleanup> {
    use ochre_wire::settings::ProjectCleanup;
    match &state.settings_project {
        None => Some(&state.settings.worktree_cleanup),
        Some(p) => match state
            .settings
            .project_overrides
            .get(p.as_str())
            .and_then(|o| o.worktree_cleanup.as_ref())
        {
            Some(ProjectCleanup::Custom { rules }) => Some(rules),
            _ => None,
        },
    }
}

fn edit_rules(state: &mut AppState, f: impl FnOnce(&mut ochre_wire::settings::WorktreeCleanup)) {
    use ochre_wire::settings::ProjectCleanup;
    let rules = match state.settings_project.clone() {
        None => Some(&mut state.settings.worktree_cleanup),
        Some(p) => match state
            .settings
            .project_overrides
            .get_mut(p.as_str())
            .and_then(|o| o.worktree_cleanup.as_mut())
        {
            Some(ProjectCleanup::Custom { rules }) => Some(rules),
            _ => None,
        },
    };
    if let Some(rules) = rules {
        f(rules);
        state.save_settings();
    }
}

pub(crate) fn step_button(
    kit: &Kit,
    key: String,
    label: String,
    minus: bool,
    on: impl Fn(&mut AppState) + 'static,
) -> El {
    el().key(key)
        .role("button")
        .label(label.clone())
        .help(label)
        .focusable(true)
        .size(tap(28.0), tap(28.0))
        .center()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press(on)
        .child(
            text(if minus { "\u{2212}" } else { "+" })
                .font(kit.ty.ui)
                .color(kit.c.text_base),
        )
}

type DaysField = fn(&mut ochre_wire::settings::WorktreeCleanup) -> &mut Option<u32>;

/// T3's `RetentionControl`: a switch, and while on, the age in days with steppers.
fn retention(
    kit: &Kit,
    key: &'static str,
    label: &str,
    value: Option<u32>,
    minimum: u32,
    first: u32,
    field: DaysField,
) -> El {
    retention_with(
        kit,
        key,
        label,
        value,
        minimum,
        first,
        std::rc::Rc::new(move |state, change| edit_rules(state, |r| change(field(r)))),
    )
}

/// Edits the days a retention rule keeps: the state, and what to do to the days.
type EditDays = std::rc::Rc<dyn Fn(&mut AppState, &dyn Fn(&mut Option<u32>))>;

fn retention_with(
    kit: &Kit,
    key: &'static str,
    label: &str,
    value: Option<u32>,
    minimum: u32,
    first: u32,
    edit: EditDays,
) -> El {
    let mut control = row().gap(6.0).center_y();
    if let Some(days) = value {
        control = control
            .child(step_button(
                kit,
                format!("{key}-less"),
                t!("Decrease {label}", label = label),
                true,
                {
                    let edit = edit.clone();
                    move |state| {
                        edit(state, &|v| {
                            *v = Some(v.unwrap_or(first).saturating_sub(1).max(minimum));
                        })
                    }
                },
            ))
            .child(readout(kit, &days.to_string()).label(t!("{label} in days", label = label)))
            .child(step_button(
                kit,
                format!("{key}-more"),
                t!("Increase {label}", label = label),
                false,
                {
                    let edit = edit.clone();
                    move |state| {
                        edit(state, &|v| {
                            *v = Some((v.unwrap_or(first) + 1).min(3650));
                        })
                    }
                },
            ))
            .child(
                text(if days == 1 { "day" } else { "days" })
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            );
    } else {
        control = control.child(text(t!("Off")).font(kit.ty.small).color(kit.c.text_muted));
    }
    control.child(
        switch_row(label, value.is_some(), move |state: &mut AppState| {
            edit(state, &|v| {
                *v = if v.is_some() { None } else { Some(first) };
            })
        })
        .build(kit),
    )
}

/// T3's "Artifacts and logs" (Storage): how long saved screenshots and recordings are kept.
/// Ochre keeps no rotated logs, so only the first of T3's two rows applies.
fn artifacts_section(state: &AppState, kit: &Kit) -> El {
    let label = t!("Delete old browser artifacts");
    section(
        kit,
        &t!("Artifacts and logs"),
        "",
        vec![settings_row(
            kit,
            &label,
            Some(&t!(
                "Delete saved browser captures after this many days. Older capture links will no longer open."
            )),
            retention_with(
                kit,
                "settings-artifacts",
                &label,
                state.settings.browser_artifacts_after_days,
                1,
                30,
                std::rc::Rc::new(|state, change| {
                    change(&mut state.settings.browser_artifacts_after_days);
                    state.save_settings();
                }),
            ),
        )],
    )
}

/// T3's Labs page (`LabsSettingsPanel.tsx`), "Features still settling in": one Beta section, the
/// boring sidebar first, then the rows Ochre has of T3's others.
fn labs_page(state: &AppState, kit: &Kit) -> El {
    let on = state.settings.prompt_suggestions;
    let mut rows = vec![
        boring_sidebar_row(state, kit),
        crate::settings_rows::switch_setting(
            state,
            kit,
            None,
            &t!("Thread groups"),
            &t!(
                "In the sidebar, choose Add to group… or Move to group… (under Organize if shown). Forks and agent-started threads join automatically. Subagents stay separate."
            ),
            &t!("Thread groups"),
            &t!("Reset thread groups to default"),
            state.settings.thread_groups_enabled,
            state.defaults.thread_groups_enabled,
            |s, on| s.thread_groups_enabled = on,
        ),
        crate::settings_rows::switch_setting(
            state,
            kit,
            None,
            &t!("Group color background"),
            &t!("Tint a thread group and its threads with the group's icon color."),
            &t!("Group color background"),
            &t!("Reset group color background to default"),
            state.settings.thread_group_tint,
            state.defaults.thread_group_tint,
            |s, on| s.thread_group_tint = on,
        ),
        crate::broadcast::labs_row(state, kit),
        settings_row(
            kit,
            &t!("Suggest next prompt"),
            // T3's text without its "Space on mobile": the browser client takes Tab too.
            Some(&t!(
                "Show a predicted next message in the empty composer after a turn, for providers that support it. Tab uses it. Each is an extra cached request on your plan. Open threads may need a restart to pick up a change."
            )),
            switch_row(&t!("Suggest next prompt"), on, |state: &mut AppState| {
                state.settings.prompt_suggestions = !state.settings.prompt_suggestions;
                state.save_settings();
            })
            .build(kit)
            .key("settings-prompt-suggestions"),
        ),
        settings_row(
            kit,
            &t!("Background compaction"),
            // T3's text for the one agent Ochre has it for.
            Some(&t!(
                "Prepare context while Codex works, so a turn does not stop for it. In Codex tests, pauses fell from 7–8 seconds to about 20 ms. Codex requires remote compaction v2. Changes apply when the agent session restarts."
            )),
            switch_row(
                &t!("Background compaction"),
                state.settings.background_compaction,
                |state: &mut AppState| {
                    state.settings.background_compaction = !state.settings.background_compaction;
                    state.save_settings();
                },
            )
            .build(kit)
            .key("settings-background-compaction"),
        ),
    ];
    rows.extend(crate::workflows_ui::labs_rows(state, kit));
    section(kit, &t!("Beta"), "", rows)
}

/// A row that folds the rows after it (T3's `AdvancedSettings` and `FoldedSettingsSection`).
fn fold_row(
    kit: &Kit,
    key: &'static str,
    title: &str,
    summary: &str,
    open: bool,
    toggle: fn(&mut AppState),
) -> El {
    row()
        .key(key)
        .role("button")
        .label(title)
        .focusable(true)
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(8.0)
        .center_y()
        .hover(kit.c.hover)
        .on_press(toggle)
        .child(text(title).font(kit.ty.ui_medium).color(kit.c.text_base))
        .child(
            text(summary)
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .grow(1.0)
                .truncate(),
        )
        .child(
            rune::icon(
                if open {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                12.0,
            )
            .color(kit.c.icon_faint),
        )
}

/// T3's worktree "Cleanup" section: the rules for every project, or one project's override.
fn cleanup_rules_section(state: &AppState, kit: &Kit) -> El {
    use ochre_wire::settings::ProjectCleanup;
    let mut rows = vec![];
    if let Some(project) = &state.settings_project {
        let (mode, description) = match state
            .settings
            .project_overrides
            .get(project.as_str())
            .and_then(|o| o.worktree_cleanup.as_ref())
        {
            None => (
                "inherit",
                &t!("Use each machine's worktree cleanup settings."),
            ),
            Some(ProjectCleanup::Off) => (
                "off",
                &t!("Keep this project's worktrees until you delete them manually."),
            ),
            Some(ProjectCleanup::Custom { .. }) => {
                ("custom", &t!("Use these rules for this project."))
            }
        };
        rows.push(scoped_row(
            state,
            kit,
            Scoped::Cleanup,
            &t!("Automatic worktree cleanup"),
            Some(description),
            menu_select(
                kit,
                "settings-cleanup-mode",
                &t!("Automatic worktree cleanup"),
                &[
                    ("inherit", &t!("Inherit")),
                    ("off", &t!("Off")),
                    ("custom", &t!("Custom")),
                ],
                mode,
                |state, id| {
                    let Some(project) = state.settings_project.clone() else {
                        return;
                    };
                    let mode = match id {
                        "off" => Some(ProjectCleanup::Off),
                        "custom" => Some(ProjectCleanup::Custom {
                            rules: Default::default(),
                        }),
                        _ => None,
                    };
                    let key = project.as_str().to_owned();
                    let o = state
                        .settings
                        .project_overrides
                        .entry(key.clone())
                        .or_default();
                    o.worktree_cleanup = mode;
                    if o.is_empty() {
                        state.settings.project_overrides.remove(&key);
                    }
                    state.save_settings();
                },
            ),
        ));
    }
    if let Some(rules) = shown_rules(state) {
        rows.push(plain_row(
            kit,
            &t!("Delete worktrees with deleted threads"),
            Some(&t!("Remove unused worktrees when active or archived threads are deleted. Worktrees with local changes are kept.")),
            switch_row(&t!("Delete worktrees with deleted threads"), rules.on_delete, |state: &mut AppState| {
                edit_rules(state, |r| r.on_delete = !r.on_delete)
            })
            .build(kit),
        ));
        rows.push(plain_row(
            kit,
            &t!("Delete merged worktrees"),
            Some(&t!("Remove worktrees whose pull request is merged and whose commits are included in the default branch.")),
            switch_row(&t!("Delete merged worktrees"), rules.on_merge, |state: &mut AppState| {
                edit_rules(state, |r| r.on_merge = !r.on_merge)
            })
            .build(kit),
        ));
        rows.push(plain_row(
            kit,
            &t!("Delete inactive worktrees"),
            Some(&t!("Remove worktrees after their threads have been inactive for this many days. Branches and thread history are kept.")),
            retention(kit, "settings-cleanup-inactive", &t!("Delete inactive worktrees"), rules.after_days, 1, 8, |r| &mut r.after_days),
        ));
        rows.push(fold_row(
            kit,
            "settings-cleanup-advanced",
            &t!("Advanced"),
            "",
            state.cleanup_advanced_open,
            |state| state.cleanup_advanced_open = !state.cleanup_advanced_open,
        ));
        if state.cleanup_advanced_open {
            use ochre_wire::git::KeepWhen;
            rows.push(plain_row(
                kit,
                &t!("Delete settled worktrees"),
                Some(&t!("Remove worktrees this many days after their thread settles. Set 0 days to remove them at the next cleanup. Branches and thread history are kept.")),
                retention(kit, "settings-cleanup-settled", &t!("Delete settled worktrees"), rules.settled_after_days, 0, 8, |r| &mut r.settled_after_days),
            ));
            rows.push(plain_row(
                kit,
                &t!("Delete unchanged worktrees"),
                Some(&t!(
                    "Remove worktrees with no commits beyond the default branch."
                )),
                switch_row(
                    &t!("Delete unchanged worktrees"),
                    rules.unchanged,
                    |state: &mut AppState| edit_rules(state, |r| r.unchanged = !r.unchanged),
                )
                .build(kit),
            ));
            let (current, description) = match rules.keep_when {
                KeepWhen::AnyLocalFiles => (
                    "any-local-files",
                    &t!("Includes ignored files, except node_modules."),
                ),
                KeepWhen::UncommittedChanges => (
                    "uncommitted-changes",
                    &t!("Keeps edits and untracked files. Deletes ignored files, including .env."),
                ),
                KeepWhen::TrackedChanges => (
                    "tracked-changes",
                    &t!("Deletes untracked and ignored files, including .env."),
                ),
            };
            rows.push(plain_row(
                kit,
                &t!("Keep worktrees with local changes"),
                Some(description),
                menu_select(
                    kit,
                    "settings-cleanup-keep",
                    &t!("Keep worktrees with local changes"),
                    &[
                        ("any-local-files", &t!("Any local files")),
                        ("uncommitted-changes", &t!("Uncommitted changes")),
                        ("tracked-changes", &t!("Edited tracked files")),
                    ],
                    current,
                    |state, id| {
                        let keep = match id {
                            "any-local-files" => KeepWhen::AnyLocalFiles,
                            "tracked-changes" => KeepWhen::TrackedChanges,
                            _ => KeepWhen::UncommittedChanges,
                        };
                        edit_rules(state, |r| r.keep_when = keep);
                    },
                ),
            ));
        }
    }
    section(
        kit,
        &t!("Cleanup"),
        &t!(
            "When Ochre deletes thread worktrees on its own. Branches and thread history are kept."
        ),
        rows,
    )
}

/// T3's `formatBytes`.
pub(crate) fn format_bytes(value: u64) -> String {
    if value < 1024 {
        return format!("{value} B");
    }
    let scaled = |v: f64| {
        let two = format!("{v:.2}");
        if two.parse::<f64>().unwrap_or(0.0) < 10.0 {
            return two;
        }
        let one = format!("{v:.1}");
        if one.parse::<f64>().unwrap_or(0.0) < 100.0 {
            return one;
        }
        format!("{v:.0}")
    };
    let units = ["KB", "MB", "GB", "TB"];
    let mut next = value as f64 / 1024.0;
    let mut unit = 0;
    while scaled(next).parse::<f64>().unwrap_or(0.0) >= 1024.0 && unit < units.len() - 1 {
        next /= 1024.0;
        unit += 1;
    }
    format!("{} {}", scaled(next), units[unit])
}

/// T3's Maintenance "Cleanup": "Delete now" and the last run's results.
fn cleanup_run_section(state: &AppState, kit: &Kit) -> El {
    use ochre_wire::cleanup::CleanupOutcome;
    let has_rules = state.settings.any_cleanup();
    let report = state.client.slices().cleanup_report.clone();
    let now = chrono::Utc::now().timestamp_millis();
    let description = if !has_rules {
        t!("Turn on a cleanup rule to use this.")
    } else {
        match &report {
            None => t!("Cleanup hasn't run yet."),
            Some(r) => {
                let when = crate::diff_sources::relative_ms(r.finished_at, now);
                let bytes = format_bytes(r.bytes_freed);
                match r.failed {
                    0 => t!(
                        "Last run {when}. {bytes} recovered.",
                        when = when,
                        bytes = bytes
                    ),
                    count => t!(
                        "{count, plural, one {Last run {when}. {bytes} recovered. {count} item couldn't be removed.} other {Last run {when}. {bytes} recovered. {count} items couldn't be removed.}}",
                        count = count,
                        when = when,
                        bytes = bytes
                    ),
                }
            }
        }
    };
    let button = Button::new(if state.cleanup_pending {
        t!("Deleting\u{2026}")
    } else {
        t!("Delete now")
    })
    .variant(ButtonVariant::Outline)
    .control_size(ControlSize::Small)
    .disabled(state.cleanup_pending || !has_rules)
    .on_press(|state: &mut AppState| state.run_cleanup())
    .build(kit)
    .key("settings-cleanup-run");
    let mut page = col().w_full().gap(8.0).child(section(
        kit,
        &t!("Cleanup"),
        &t!("Worktrees the cleanup rules removed or kept."),
        vec![settings_row(
            kit,
            &t!("Delete now"),
            Some(&description),
            button,
        )],
    ));
    if let Some(r) = report {
        let counts = if r.failed > 0 {
            t!(
                "{removed} removed, {kept} kept, {failed} failed",
                removed = r.removed,
                kept = r.kept,
                failed = r.failed
            )
        } else {
            t!(
                "{removed} removed, {kept} kept",
                removed = r.removed,
                kept = r.kept
            )
        };
        let mut rows = vec![fold_row(
            kit,
            "settings-cleanup-last-run",
            &t!("Last run"),
            &counts,
            state.cleanup_last_run_open,
            |state| state.cleanup_last_run_open = !state.cleanup_last_run_open,
        )];
        if state.cleanup_last_run_open {
            let note = |s: String| {
                el().w_full()
                    .px(16.0)
                    .py(10.0)
                    .child(text(s).font(kit.ty.small).color(kit.c.text_muted).wrap())
            };
            if r.entries.is_empty() && r.omitted == 0 {
                rows.push(note(t!("Nothing needed cleanup.")));
            }
            for (i, e) in r.entries.iter().enumerate() {
                let name = if e.thread_title.is_some() {
                    e.path
                        .rsplit(['/', '\\'])
                        .find(|s| !s.is_empty())
                        .unwrap_or(&e.path)
                        .to_owned()
                } else {
                    e.path.clone()
                };
                let fact = |label: &str, value: &str, mono: bool| {
                    row()
                        .w_full()
                        .gap(12.0)
                        .child(
                            text(label)
                                .font(kit.ty.small)
                                .color(kit.c.text_muted)
                                .w(56.0),
                        )
                        .child(
                            text(value)
                                .font(if mono { kit.ty.mono } else { kit.ty.small })
                                .color(kit.c.text_base)
                                .wrap()
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0),
                        )
                };
                let mut facts = col()
                    .w_full()
                    .gap(4.0)
                    .pl(12.0)
                    .border_sides([0.0, 0.0, 0.0, 1.0], kit.c.border_muted);
                if let Some(p) = &e.project_path {
                    facts = facts.child(fact(&t!("Project"), p, true));
                }
                facts = facts.child(fact(&jsx!("Folder"), &e.path, true));
                if let Some(t) = &e.thread_title {
                    facts = facts.child(fact(&t!("Thread"), t, false));
                }
                let size = (e.outcome == CleanupOutcome::Removed
                    || (e.outcome == CleanupOutcome::Kept && e.bytes.is_some()))
                .then(|| e.bytes.map(format_bytes))
                .flatten();
                rows.push(
                    row()
                        .key(format!("settings-cleanup-entry-{i}"))
                        .w_full()
                        .px(16.0)
                        .py(12.0)
                        .gap(24.0)
                        .child(
                            col()
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .gap(6.0)
                                .keeps_text_selection()
                                .child(
                                    text(name)
                                        .font(kit.ty.ui_medium)
                                        .color(kit.c.text_base)
                                        .wrap(),
                                )
                                .child(
                                    text(e.reason.as_str())
                                        .font(kit.ty.small)
                                        .color(if e.outcome == CleanupOutcome::Failed {
                                            kit.c.danger.fg
                                        } else {
                                            kit.c.text_muted
                                        })
                                        .wrap(),
                                )
                                .child(facts),
                        )
                        .children(size.map(|s| text(s).font(kit.ty.small).color(kit.c.text_muted))),
                );
            }
            if r.omitted > 0 {
                rows.push(note(t!(
                    "{count, plural, one {{count} more result.} other {{count} more results.}}",
                    count = r.omitted
                )));
            }
        }
        page = page.child(section_card(kit, rows));
    }
    page
}

// ---- Appearance (T3's AppearanceSettingsPanel) ----

/// T3's Diffs settings (`DiffsSettingsPanel`): the layout and whether whitespace-only edits
/// start hidden.
fn diffs_section(state: &AppState, kit: &Kit) -> El {
    use ochre_wire::settings::DiffLayout;
    let (more, pull_requests) = crate::settings_rows::diff_rows(state, kit);
    let diffs = section(
        kit,
        &t!("Diffs"),
        &t!("How the diff panel shows changes."),
        [
            settings_row(
                kit,
                &t!("Diff layout"),
                Some(&t!(
                    "Show diffs stacked or side by side. The toggle in the diff toolbar changes \
                     this too."
                )),
                menu_select(
                    kit,
                    "settings-diff-layout",
                    &t!("Diff layout"),
                    &[
                        ("stacked", &t!("Stacked", context = "diff layout")),
                        ("split", &t!("Split", context = "diff layout")),
                    ],
                    match state.settings.diffs.layout {
                        DiffLayout::Stacked => "stacked",
                        DiffLayout::Split => "split",
                    },
                    |state, id| {
                        state.set_diff_layout(if id == "split" {
                            DiffLayout::Split
                        } else {
                            DiffLayout::Stacked
                        });
                    },
                ),
            ),
            settings_row(
                kit,
                &t!("Hide whitespace changes"),
                Some(&t!(
                    "Set whether the diff panel ignores whitespace-only edits by default."
                )),
                switch_row(
                    &t!("Hide whitespace changes by default"),
                    state.settings.diffs.ignore_whitespace,
                    |state: &mut AppState| {
                        state.settings.diffs.ignore_whitespace =
                            !state.settings.diffs.ignore_whitespace;
                        state.save_settings();
                    },
                )
                .build(kit),
            ),
        ]
        .into_iter()
        .chain(more)
        .collect(),
    );
    col().w_full().gap(24.0).child(diffs).child(section(
        kit,
        &t!("Pull requests"),
        "",
        pull_requests,
    ))
}

fn appearance_section(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let a = &state.settings.appearance;
    let (contrast_default, width_default) = (
        state.defaults.appearance.contrast,
        state.defaults.appearance.chat_width,
    );
    let schemes = [
        (ColorScheme::System, &t!("System")),
        (ColorScheme::Light, &t!("Light")),
        (ColorScheme::Dark, &t!("Dark")),
    ];
    let mut scheme_row = row().w_full().gap(12.0);
    for (scheme, label) in schemes {
        scheme_row = scheme_row.child(scheme_tile(state, kit, scheme, label));
    }

    let mut grid = col().w_full().gap(8.0);
    let all = theme::themes();
    // A VS Code extension's themes show as one card with a light and a dark variant picker.
    let mut cards: Vec<El> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for t in all.iter() {
        match crate::theme_collections::members(&all, t) {
            Some((id, members)) => {
                if !seen.contains(&id) {
                    seen.push(id.clone());
                    cards.push(crate::theme_collections::card(state, kit, &id, &members));
                }
            }
            None => cards.push(theme_card(state, kit, t)),
        }
    }
    let columns = if state.compact() { 2 } else { 3 };
    for chunk in cards.chunks(columns) {
        let mut line = row().w_full().gap(8.0);
        for card in chunk {
            line = line.child(card.clone());
        }
        for _ in chunk.len()..columns {
            line = line.child(el().grow(1.0).w(0.0));
        }
        grid = grid.child(line);
    }

    let contrast = a.contrast;
    let contrast_control = row()
        .gap(12.0)
        .center_y()
        .child(readout(kit, &format!("{contrast}%")))
        .child(
            Slider::new("appearance-contrast", f32::from(contrast))
                .range(50.0..=200.0)
                .step(5.0)
                .label(t!("Contrast"))
                .hide_label()
                .width(208.0)
                .on_change(|state: &mut AppState, value, done| {
                    state.set_appearance(done, |a| a.contrast = value.round() as u16)
                })
                .build(kit),
        );

    let widths = [
        (ChatWidth::Comfortable, "comfortable", t!("Comfortable")),
        (ChatWidth::Wide, "wide", t!("Wide")),
        (ChatWidth::Full, "full", t!("Full", context = "chat width")),
    ];
    let width_items: Vec<(String, String)> = widths
        .iter()
        .map(|(w, id, label)| {
            let shown = if *w == ChatWidth::Comfortable {
                t!("Comfortable (default)")
            } else {
                label.clone()
            };
            ((*id).to_owned(), shown)
        })
        .collect();
    let (_, selected_width, current_width) = widths
        .iter()
        .find(|(w, _, _)| *w == a.chat_width)
        .unwrap_or(&widths[0]);
    let selected_width = (*selected_width).to_owned();
    let current_width = current_width.clone();
    let width_control = row()
        .key("appearance-chat-width")
        .role("button")
        .label(t!("Chat width"))
        .focusable(true)
        .w(160.0)
        .h(tap(28.0))
        .px(10.0)
        .gap(6.0)
        .center_y()
        .select_box(kit)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            state.show_menu(
                tx,
                rune::PopupMenu::picker(width_items.clone(), &selected_width),
                "appearance-chat-width",
                move |state: &mut AppState, picked, _| {
                    let width = match picked {
                        Some("wide") => ChatWidth::Wide,
                        Some("full") => ChatWidth::Full,
                        Some(_) => ChatWidth::Comfortable,
                        None => return,
                    };
                    state.set_appearance(true, |a| a.chat_width = width);
                },
            );
        })
        .child(
            text(current_width)
                .font(kit.ty.ui)
                .color(kit.c.text_base)
                .grow(1.0),
        )
        .child(rune::icon(&icons::CHEVRON_DOWN, 12.0).color(kit.c.icon_faint));

    col()
        .w_full()
        .gap(24.0)
        .child(group_title(kit, &t!("Color scheme")).child(scheme_row))
        .child(
            col()
                .w_full()
                .gap(10.0)
                .child(
                    crate::layout::flow(row())
                        .w_full()
                        .center_y()
                        .child({
                            let title = text(t!("Themes"))
                                .font(TextStyle::new(16.0, 600.0).lh(24.0))
                                .color(kit.c.text_base)
                                .px(4.0)
                                .grow(1.0);
                            if state.compact() {
                                title.min_w(80.0)
                            } else {
                                title
                            }
                        })
                        .child(crate::theme_editor::section_actions(kit)),
                )
                .child(grid),
        )
        .child(group_title(kit, &t!("Interface")).child(section_card(
            kit,
            vec![
                settings_row(
                    kit,
                    &t!("Contrast"),
                    Some(&t!("Adjust the contrast of colors and borders across the interface.")),
                    row()
                        .gap(8.0)
                        .center_y()
                        .children(crate::appearance_ui::reset_button(
                            a.contrast != contrast_default,
                            t!("Reset contrast to default"),
                            kit,
                            move |a| a.contrast = contrast_default,
                        ))
                        .child(contrast_control),
                ),
                crate::appearance_ui::glass_row(state, kit),
                crate::appearance_ui::app_icon_row(state, kit),
                settings_row(
                    kit,
                    &t!("Chat width"),
                    Some(&t!("Set how wide messages and the composer can grow on large screens.")),
                    row()
                        .gap(8.0)
                        .center_y()
                        .children(crate::appearance_ui::reset_button(
                            a.chat_width != width_default,
                            t!("Reset chat width to default"),
                            kit,
                            move |a| a.chat_width = width_default,
                        ))
                        .child(width_control),
                ),
                crate::appearance_ui::html_preview_width_row(state, kit),
                settings_row(
                    kit,
                    &t!("Thread details"),
                    Some(&t!("Choose what the thread details card shows. On the card, right-click for this list or drag an item to move it.")),
                    crate::details_items::settings_control(state, kit),
                ),
                settings_row(
                    kit,
                    &t!("Sidebar thread rows"),
                    Some(&t!("Choose what sidebar thread cards show, and where.")),
                    crate::row_layout::settings_control(state, kit),
                ),
                crate::appearance_ui::effort_row(state, kit),
                settings_row(
                    kit,
                    &t!("Render math"),
                    Some(&t!(r"Typeset LaTeX math, such as $x^2$ or \[x^2\], in messages and Markdown previews. The composer keeps TeX source editable.")),
                    Switch::new(a.render_math)
                        .web()
                        .label(t!("Render math"))
                        .hide_label()
                        .on_toggle(|state: &mut AppState| {
                            state.set_appearance(true, |a| a.render_math = !a.render_math)
                        })
                        .build(kit)
                        .key("appearance-render-math"),
                ),
                crate::appearance_ui::advanced(state, kit),
            ],
        )))
        .child(group_title(kit, &t!("Typography")).child(section_card(
            kit,
            crate::appearance_ui::typography_section(state, kit, overlays),
        )))
        .child(
            group_title(kit, &t!("Open in")).child(crate::open_in_settings::card(state, kit)),
        )
}

fn group_title(kit: &Kit, title: &str) -> El {
    col().w_full().gap(10.0).child(
        text(title)
            .font(TextStyle::new(16.0, 600.0).lh(24.0))
            .color(kit.c.text_base)
            .px(4.0),
    )
}

/// T3's slider readout: a small mono chip.
pub(crate) fn readout(kit: &Kit, value: &str) -> El {
    el().min_w(48.0)
        .px(8.0)
        .py(4.0)
        .center()
        .radius(kit.radius.md)
        .fill(kit.c.layer_03)
        .child(text(value).font(kit.ty.mono).color(kit.c.text_base))
}

/// A selectable card: the active one gets T3's focus ring.
pub(crate) fn choice_card(kit: &Kit, key: String, label: &str, active: bool) -> El {
    col()
        .key(key)
        .role("radio")
        .label(label)
        .focusable(true)
        .grow(1.0)
        .w(0.0)
        .radius(kit.radius.xl)
        .fill(if active {
            kit.c.layer_03
        } else {
            kit.c.layer_01.alpha(0.6)
        })
        .border(
            if active { 2.0 } else { 1.0 },
            if active {
                kit.c.border_focus
            } else {
                kit.c.border_base
            },
        )
        .hover(kit.c.hover)
}

fn scheme_tile(state: &AppState, kit: &Kit, scheme: ColorScheme, label: &str) -> El {
    let a = &state.settings.appearance;
    let active = a.color_scheme == scheme;
    let light = theme::roles(&a.light_theme, false);
    let dark = theme::roles(&a.dark_theme, true);
    let preview = match scheme {
        ColorScheme::Light => wireframe(&light, 1.0),
        ColorScheme::Dark => wireframe(&dark, 1.0),
        ColorScheme::System => row()
            .w_full()
            .h_full()
            .child(wireframe(&light, 0.5))
            .child(wireframe(&dark, 0.5)),
    };
    choice_card(
        kit,
        format!("appearance-scheme-{}", label.to_lowercase()),
        label,
        active,
    )
    .padding(8.0)
    .gap(6.0)
    .on_press(move |state: &mut AppState| state.set_appearance(true, |a| a.color_scheme = scheme))
    .child(
        row()
            .w_full()
            .h(120.0)
            .clip_rounded(kit.radius.lg)
            .child(preview),
    )
    .child(
        row()
            .w_full()
            .justify_center()
            .child(text(label).font(kit.ty.small_medium).color(if active {
                kit.c.text_base
            } else {
                kit.c.text_muted
            })),
    )
}

/// `ThemeWireframe`: a tiny app (sidebar, messages, composer) in a theme's colors. `share` is
/// how much of the tile it fills (half each for System).
fn wireframe(r: &theme::Roles, share: f32) -> El {
    let bar = |w: f32, c: Color| el().w(w).h(5.0).radius(3.0).fill(c);
    let sidebar = col()
        .w(if share < 1.0 { 22.0 } else { 40.0 })
        .h_full()
        .padding(6.0)
        .gap(5.0)
        .fill(r.get("sidebar"))
        .child(el().w_full().h(8.0).radius(4.0).fill(r.get("surface")))
        .child(
            el().w_full()
                .h(5.0)
                .radius(3.0)
                .fill(r.get("sidebarRowActive")),
        )
        .child(
            el().w_full()
                .h(5.0)
                .radius(3.0)
                .fill(r.get("sidebarRowActive")),
        );
    let canvas = col()
        .grow(1.0)
        .w(0.0)
        .h_full()
        .padding(8.0)
        .gap(6.0)
        .fill(r.get("canvas"))
        .child(
            row().w_full().child(el().grow(1.0)).child(
                el().w(36.0)
                    .h(10.0)
                    .radius(5.0)
                    .fill(r.get("messageSurface")),
            ),
        )
        .child(bar(44.0, r.get("textMuted").alpha(0.4)))
        .child(bar(30.0, r.get("textMuted").alpha(0.4)))
        .child(el().grow(1.0))
        .child(
            row()
                .w_full()
                .h(16.0)
                .px(4.0)
                .center_y()
                .radius(5.0)
                .fill(r.get("surface"))
                .border(1.0, r.get("border"))
                .child(el().grow(1.0))
                .child(el().size(7.0, 7.0).radius(4.0).fill(r.get("messageAction"))),
        );
    row()
        .grow(share)
        .w(0.0)
        .h_full()
        .clip_rounded(0.0)
        .child(sidebar)
        .child(canvas)
}

fn theme_card(state: &AppState, kit: &Kit, t: &theme::Theme) -> El {
    let a = &state.settings.appearance;
    let light_on = a.light_theme == t.id;
    let dark_on = a.dark_theme == t.id;
    let id = t.id.clone();
    let circles = row()
        .w_full()
        .h(88.0)
        .gap(18.0)
        .center()
        .children(t.has_light.then(|| preview_circle(kit, t, false, light_on)))
        .children(t.has_dark.then(|| preview_circle(kit, t, true, dark_on)));
    choice_card(
        kit,
        format!("theme-{}", t.id),
        &theme::name(t),
        (light_on || !t.has_light) && (dark_on || !t.has_dark),
    )
    .on_press(move |state: &mut AppState| state.use_theme_id(&id))
    .child(circles)
    .child(
        row()
            .w_full()
            .px(12.0)
            .pb(8.0)
            .gap(4.0)
            .center_y()
            .child(
                text(theme::name(t))
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            )
            .child(crate::theme_editor::card_actions(t, kit)),
    )
}

/// `ThemePreviewCircles`: the canvas nudged toward white or near-black, with the accent and
/// action colors glowing from opposite corners. Pressing one picks the theme for that half only.
pub(crate) fn preview_circle(kit: &Kit, t: &theme::Theme, dark: bool, on: bool) -> El {
    const SIZE: f32 = 56.0;
    let r = if dark { &t.dark } else { &t.light };
    let target = if dark {
        theme::color("#09090b")
    } else {
        Color::WHITE
    };
    let base = theme::mix_oklab(r.get("canvas"), target, 0.2);
    let action = r.get("messageAction");
    // Ochre's light accent is deepened for text; the pigment itself is what tells it from Ember.
    let accent = if t.id == "default" {
        action
    } else {
        r.get("accent")
    };
    let (accent_at, action_at) = if dark {
        ([0.28, 0.78], [0.82, 0.18])
    } else {
        ([0.72, 0.22], [0.18, 0.82])
    };
    let reach = SIZE * 1.1;
    let glow = el()
        .size(SIZE, SIZE)
        .radius(SIZE / 2.0)
        .fill(base)
        .radial_gradient(
            accent_at,
            reach,
            [
                (0.0, accent),
                (0.28, accent.alpha(if dark { 0.62 } else { 0.72 })),
                (0.58, accent.alpha(0.0)),
            ],
        )
        .child(
            el().absolute(0.0, 0.0)
                .size(SIZE, SIZE)
                .radius(SIZE / 2.0)
                .radial_gradient(
                    action_at,
                    reach,
                    [(0.0, action.alpha(0.45)), (0.55, action.alpha(0.0))],
                ),
        );
    let id = t.id.clone();
    let half = if dark { "dark" } else { "light" };
    let label = if dark {
        t!("Use {label} for dark mode", label = theme::name(t))
    } else {
        t!("Use {label} for light mode", label = theme::name(t))
    };
    el().key(format!("theme-{}-{half}", t.id))
        .role("button")
        .label(label.clone())
        .help(label)
        .focusable(true)
        .size(SIZE + 8.0, SIZE + 8.0)
        .center()
        .radius((SIZE + 8.0) / 2.0)
        .border(
            2.0,
            if on {
                kit.c.border_focus
            } else {
                Color::TRANSPARENT
            },
        )
        .on_press(move |state: &mut AppState| {
            let id = id.clone();
            state.set_appearance(true, move |a| {
                if dark {
                    a.dark_theme = id;
                } else {
                    a.light_theme = id;
                }
            })
        })
        .child(glow)
}

#[cfg(test)]
mod tests {
    use crate::app::AppState;
    use ochre_engine::{Config, Ochre};

    /// The settings body scrolls with the wheel when its page is taller than the window.
    #[test]
    fn settings_body_scrolls_with_the_wheel() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let home = crate::test_home::new("settings");
        let ochre = rt
            .block_on(Ochre::open(Config {
                home,
                claude_binary: Some("no-such-claude".into()),
                opencode_binary: Some("no-such-opencode".into()),
                gh_binary: None,
                glab_binary: None,
                mcp_port: 0,
            }))
            .expect("ochre");
        let rt = crate::test_home::keep(rt);
        let mut state = AppState::over_engine(ochre, rt.clone());
        state.settings_open = true;
        state.settings_page = super::PAGES
            .iter()
            .position(|p| *p == "Providers")
            .expect("page");
        let mut ui = rune::Runtime::new(
            state,
            crate::view::view,
            (1280.0, 500.0),
            rune::Env::new(true, 1.0),
        );
        ui.frame(0.0);
        let top = |ui: &rune::Runtime<AppState>| ui.presented("settings-page").expect("page").0[1];
        let before = top(&ui);
        let (body, _) = ui.presented("settings-body").expect("body");
        let (x, y) = (body[0] + body[2] / 2.0, body[1] + body[3] / 2.0);
        ui.pointer_move(x, y);
        ui.wheel(x, y, -400.0);
        for i in 1..=60 {
            ui.frame(f64::from(i) / 60.0);
        }
        assert!(
            top(&ui) < before - 100.0,
            "page moved from {before} to {}",
            top(&ui)
        );
    }
}

#[cfg(test)]
mod naming_tests {
    use super::Scoped;
    use ochre_wire::git::BranchNamingMode;

    #[test]
    fn naming_text_fields_save_per_scope_and_reset() {
        let mut state = crate::browser_ui::tests::state();
        state
            .settings_edits
            .title_instructions
            .replace_text(" Be brief. ");
        state.save_settings();
        assert_eq!(state.settings.thread_title_instructions, "Be brief.");
        state.settings_project = Some(ochre_core::ProjectId::from("project-a"));
        state.reseed_scoped_edits();
        assert_eq!(state.settings_edits.title_instructions.text, "Be brief.");
        state.settings_edits.branch_prefix.replace_text("team");
        state.edit_scoped(|s| s.branch_naming_mode = BranchNamingMode::Semantic);
        let o = &state.settings.project_overrides["project-a"];
        assert_eq!(o.branch_name_prefix.as_deref(), Some("team"));
        assert_eq!(o.branch_naming_mode, Some(BranchNamingMode::Semantic));
        assert_eq!(o.thread_title_instructions, None);
        assert_eq!(state.settings.branch_name_prefix, "ochre");
        state.reset_override(Scoped::BranchPrefix);
        assert_eq!(state.settings_edits.branch_prefix.text, "ochre");
        state.reset_override(Scoped::BranchNaming);
        assert!(!state.settings.project_overrides.contains_key("project-a"));
    }
}

#[cfg(test)]
mod icon_tests {
    use super::*;

    #[test]
    fn every_page_has_an_icon_of_its_own() {
        let fallback = page_icon("no such page");
        let mut seen: Vec<*const Icon> = Vec::new();
        for page in PAGES {
            let icon: *const Icon = page_icon(page);
            assert!(!std::ptr::eq(icon, fallback), "{page}");
            assert!(!seen.contains(&icon), "{page} looks like another page");
            seen.push(icon);
        }
    }
}
