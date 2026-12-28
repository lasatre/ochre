//! The settings rows added for T3 parity: switches and choices with T3's reset-to-default
//! button, and the sections they make up (Sidebar, Confirmations, Composer extras, Screen
//! reader, Pull requests). The model selection control lives in `settings_models.rs`.

use crate::fields::SelectBox as _;
use ochre_wire::settings::{
    ConfirmQuit, DiffColorScheme, ProjectGrouping, ProjectSortOrder, ScreenReaderAnnouncements,
    Settings,
};
use rune::{El, row};
use rune_kit::Kit;

use crate::app::AppState;
use crate::layout::tap;
use crate::settings_view::{
    Scoped, menu_select, reset_button, scoped_row, section, settings_row, switch_row,
};
use ochre_i18n::{Msg, jsx, msg, t};

/// A row's reset button and control side by side.
fn with_reset(reset: Option<El>, control: El) -> El {
    row().gap(8.0).center_y().children(reset).child(control)
}

/// A row for a switch: T3's reset button shows while the value is not the default.
#[allow(clippy::too_many_arguments)]
pub(crate) fn switch_setting(
    state: &AppState,
    kit: &Kit,
    scope: Option<Scoped>,
    title: &str,
    description: &str,
    label: &str,
    reset_label: &str,
    value: bool,
    default: bool,
    edit: fn(&mut Settings, bool),
) -> El {
    let reset = (value != default).then(|| {
        reset_button(kit, reset_label, move |state: &mut AppState| {
            apply(state, scope.is_some(), |s| edit(s, default));
        })
    });
    let control = with_reset(
        reset,
        switch_row(label, value, move |state: &mut AppState| {
            apply(state, scope.is_some(), |s| edit(s, !value));
        })
        .build(kit),
    );
    match scope {
        Some(key) => scoped_row(state, kit, key, title, Some(description), control),
        None => settings_row(kit, title, Some(description), control),
    }
}

/// A row for a choice among named options.
#[allow(clippy::too_many_arguments)]
pub(crate) fn choice_setting(
    state: &AppState,
    kit: &Kit,
    scope: Option<Scoped>,
    key: &'static str,
    title: &str,
    description: &str,
    reset_label: &str,
    options: &[(&'static str, &str)],
    current: &'static str,
    default: &'static str,
    edit: fn(&mut Settings, &str),
) -> El {
    let reset = (current != default).then(|| {
        reset_button(kit, reset_label, move |state: &mut AppState| {
            apply(state, scope.is_some(), |s| edit(s, default));
        })
    });
    let control = with_reset(
        reset,
        menu_select(kit, key, title, options, current, move |state, id| {
            apply(state, scope.is_some(), |s| edit(s, id));
        }),
    );
    match scope {
        Some(k) => scoped_row(state, kit, k, title, Some(description), control),
        None => settings_row(kit, title, Some(description), control),
    }
}

/// Changes a setting: as the picked project's override on a scoped row, else for all projects.
fn apply(state: &mut AppState, scoped: bool, change: impl FnOnce(&mut Settings)) {
    if scoped {
        state.edit_scoped(change);
    } else {
        change(&mut state.settings);
        state.save_settings();
    }
}

fn order_id(order: ProjectSortOrder) -> &'static str {
    match order {
        ProjectSortOrder::UpdatedAt => "updated_at",
        ProjectSortOrder::CreatedAt => "created_at",
        ProjectSortOrder::Manual => "manual",
    }
}

/// T3's Sidebar rows that Ochre has: project order and the Working section.
pub(crate) fn sidebar_section(state: &AppState, kit: &Kit) -> El {
    let order = state.settings.project_sort_order;
    section(
        kit,
        &t!("Sidebar"),
        "",
        vec![
            switch_setting(
                state,
                kit,
                None,
                &t!("Project grouping"),
                &jsx!("Combine matching repositories across environments."),
                &t!("Project grouping"),
                &t!("Reset project grouping to default"),
                state.settings.project_grouping != ProjectGrouping::Separate,
                state.defaults.project_grouping != ProjectGrouping::Separate,
                |s, on| {
                    s.project_grouping = if on {
                        ProjectGrouping::Repository
                    } else {
                        ProjectGrouping::Separate
                    }
                },
            ),
            choice_setting(
                state,
                kit,
                None,
                "settings-project-order",
                &t!("Project order"),
                &jsx!("Order of projects in the sidebar project picker and command palette."),
                &t!("Reset project order to default"),
                &[
                    ("updated_at", &t!("Last user message")),
                    ("created_at", &t!("Created at")),
                    ("manual", &t!("Manual")),
                ],
                order_id(order),
                order_id(state.defaults.project_sort_order),
                |s, id| {
                    s.project_sort_order = match id {
                        "created_at" => ProjectSortOrder::CreatedAt,
                        "manual" => ProjectSortOrder::Manual,
                        _ => ProjectSortOrder::UpdatedAt,
                    }
                },
            ),
            switch_setting(
                state,
                kit,
                None,
                &t!("Working section"),
                &jsx!(
                    "Fold working and monitoring threads into a Working section. They return to the top of the inbox when they need you. The boring sidebar in Labs has no Working section."
                ),
                &t!("Working section"),
                &t!("Reset working section to default"),
                state.settings.working_shelf,
                state.defaults.working_shelf,
                |s, v| s.working_shelf = v,
            ),
            switch_setting(
                state,
                kit,
                None,
                &t!("Working section at the top"),
                &t!("Show it above pinned and active threads instead of below them."),
                &t!("Working section at the top"),
                &t!("Reset the Working section's place to default"),
                state.settings.working_on_top,
                state.defaults.working_on_top,
                |s, v| s.working_on_top = v,
            ),
            navigation_row(state, kit),
        ],
    )
}

/// The sidebar links a user can leave out, by T3's names.
const NAVIGATION: [(&str, Msg); 3] = [
    ("pullRequests", msg!("Pull requests")),
    ("issues", msg!("Issues")),
    ("usage", msg!("Usage")),
];

/// T3's `SidebarNavigationSettings`.
fn navigation_row(state: &AppState, kit: &Kit) -> El {
    let hidden = state.settings.hidden_navigation.clone();
    let on = NAVIGATION
        .iter()
        .filter(|(id, _)| !hidden.iter().any(|h| h == id))
        .count();
    let default = state.defaults.hidden_navigation.clone();
    let reset = (hidden != default).then(|| {
        reset_button(
            kit,
            &t!("Show all navigation entries"),
            move |state: &mut AppState| {
                state.settings.hidden_navigation = default.clone();
                state.save_settings();
            },
        )
    });
    let key = "settings-navigation";
    let menu = rune::PopupMenu::new().items(NAVIGATION.iter().map(|(id, label)| {
        rune::PopupItem::new(*id, label.text()).checked(!hidden.iter().any(|h| h == id))
    }));
    let control = row()
        .key(key)
        .role("button")
        .label(t!(
            "Navigation entries: {enabled} of {total} on",
            enabled = on,
            total = NAVIGATION.len()
        ))
        .focusable(true)
        .w(160.0)
        .h(tap(28.0))
        .px(10.0)
        .gap(6.0)
        .center_y()
        .select_box(kit)
        .on_press_tx(move |state: &mut AppState, tx: &mut rune::Tx| {
            state.show_menu(tx, menu.clone(), key, |state: &mut AppState, picked, _| {
                let Some(id) = picked else { return };
                let hidden = &mut state.settings.hidden_navigation;
                let before = hidden.len();
                hidden.retain(|h| h != id);
                if hidden.len() == before {
                    hidden.push(id.to_owned());
                }
                state.save_settings();
            });
        })
        .child(
            rune::text(t!(
                "{enabled} of {total} on",
                enabled = on,
                total = NAVIGATION.len()
            ))
            .font(kit.ty.ui)
            .color(kit.c.text_base)
            .grow(1.0),
        )
        .child(rune::icon(&crate::icons::CHEVRON_DOWN, 12.0).color(kit.c.icon_faint));
    settings_row(
        kit,
        &t!("Navigation entries"),
        Some(&jsx!(
            "Choose which links appear in the sidebar. Settings always stays visible. Saved on this device."
        )),
        with_reset(reset, control),
    )
}

/// T3's Confirmations section: unpin, archive, delete, terminal close and the quit shortcut.
pub(crate) fn confirmations_section(state: &AppState, kit: &Kit) -> El {
    let s = &state.settings;
    section(
        kit,
        &t!("Confirmations"),
        "",
        vec![
            switch_setting(
                state,
                kit,
                None,
                &t!("Unpin confirmation"),
                &jsx!("Ask before unpinning a thread from the pinned section."),
                &t!("Confirm thread unpinning"),
                &t!("Reset unpin confirmation to default"),
                s.confirm_thread_unpin,
                state.defaults.confirm_thread_unpin,
                |s, v| s.confirm_thread_unpin = v,
            ),
            switch_setting(
                state,
                kit,
                None,
                &t!("Archive confirmation"),
                &jsx!(
                    "Require a second click on the inline archive action before a thread is archived."
                ),
                &t!("Confirm thread archiving"),
                &t!("Reset archive confirmation to default"),
                s.confirm_thread_archive,
                state.defaults.confirm_thread_archive,
                |s, v| s.confirm_thread_archive = v,
            ),
            switch_setting(
                state,
                kit,
                None,
                &t!("Delete confirmation"),
                &ochre_i18n::jsx!("Ask before deleting a thread and its chat history."),
                &t!("Confirm thread deletion"),
                &t!("Reset delete confirmation to default"),
                s.confirm_thread_delete,
                state.defaults.confirm_thread_delete,
                |s, v| s.confirm_thread_delete = v,
            ),
            switch_setting(
                state,
                kit,
                None,
                &t!("Terminal close confirmation"),
                &ochre_i18n::jsx!(
                    "Ask before closing terminals and stopping their running processes."
                ),
                &t!("Confirm terminal closing"),
                &t!("Reset terminal close confirmation to default"),
                s.confirm_terminal_close,
                state.defaults.confirm_terminal_close,
                |s, v| s.confirm_terminal_close = v,
            ),
            switch_setting(
                state,
                kit,
                None,
                &t!("Close confirmation"),
                &jsx!(
                    "Ask before closing Ochre while that would stop agents, terminal commands or workflow runs."
                ),
                &t!("Confirm closing while work runs"),
                &t!("Reset close confirmation to default"),
                s.confirm_close_while_working,
                true,
                |s, v| s.confirm_close_while_working = v,
            ),
            choice_setting(
                state,
                kit,
                None,
                "settings-quit-confirmation",
                &t!("Quit shortcut"),
                &jsx!("Hold mode also quits on two quick presses."),
                &t!("Reset quit shortcut behavior to default"),
                &[
                    ("direct", &t!("Direct")),
                    ("hold", &t!("Hold")),
                    ("double-click", &t!("Double press")),
                ],
                match s.confirm_quit {
                    ConfirmQuit::Direct => "direct",
                    ConfirmQuit::Hold => "hold",
                    ConfirmQuit::DoubleClick => "double-click",
                },
                "hold",
                |s, id| {
                    s.confirm_quit = match id {
                        "direct" => ConfirmQuit::Direct,
                        "double-click" => ConfirmQuit::DoubleClick,
                        _ => ConfirmQuit::Hold,
                    }
                },
            ),
        ],
    )
}

/// T3's Chat > Composer rows that follow the send shortcut.
pub(crate) fn composer_rows(state: &AppState, kit: &Kit) -> Vec<El> {
    vec![
        switch_setting(
            state,
            kit,
            None,
            &t!("Rich text composer"),
            &t!("Show formatted Markdown as you type."),
            &t!("Rich text composer"),
            &t!("Reset rich text composer to default"),
            state.settings.composer_rich_text,
            state.defaults.composer_rich_text,
            |s, v| s.composer_rich_text = v,
        ),
        switch_setting(
            state,
            kit,
            None,
            &t!("Show skills in slash menu"),
            &t!("Also include skills in the / command menu. Skills always appear when you type $."),
            &t!("Show skills in slash menu"),
            &t!("Reset skills in slash menu to default"),
            state.settings.show_skills_in_slash_menu,
            state.defaults.show_skills_in_slash_menu,
            |s, v| s.show_skills_in_slash_menu = v,
        ),
    ]
}

fn announcements_id(heard: ScreenReaderAnnouncements) -> &'static str {
    match heard {
        ScreenReaderAnnouncements::Status => "status",
        ScreenReaderAnnouncements::Messages => "messages",
        ScreenReaderAnnouncements::Everything => "everything",
    }
}

/// T3's Chat screen reader rows.
pub(crate) fn screen_reader_rows(state: &AppState, kit: &Kit) -> Vec<El> {
    vec![
        choice_setting(
            state,
            kit,
            None,
            "settings-screen-reader-announcements",
            &t!("Screen reader announcements"),
            &t!(
                "What a screen reader hears from the open thread: a turn starting, needing you, and ending. Status and messages adds what the agent writes before its last message. Everything adds each step."
            ),
            &t!("Reset screen reader announcements to default"),
            &[
                ("status", &t!("Status only")),
                ("messages", &t!("Status and messages")),
                ("everything", &t!("Everything")),
            ],
            announcements_id(state.settings.screen_reader_announcements),
            announcements_id(state.defaults.screen_reader_announcements),
            |s, id| {
                s.screen_reader_announcements = match id {
                    "messages" => ScreenReaderAnnouncements::Messages,
                    "everything" => ScreenReaderAnnouncements::Everything,
                    _ => ScreenReaderAnnouncements::Status,
                }
            },
        ),
        switch_setting(
            state,
            kit,
            None,
            &t!("Screen reader window title"),
            &t!(
                "Start the window title with the thread's status, like Needs approval, and its name, so screen readers read them first when you switch apps. Taskbars, shared screens, and time trackers see it too."
            ),
            &t!("Screen reader window title"),
            &t!("Reset screen reader window title to default"),
            state.settings.screen_reader_window_title,
            state.defaults.screen_reader_window_title,
            |s, v| s.screen_reader_window_title = v,
        ),
    ]
}

/// T3's Diffs rows past the layout and whitespace: file state, colors and proactive panels.
pub(crate) fn diff_rows(state: &AppState, kit: &Kit) -> (Vec<El>, Vec<El>) {
    let (d, default) = (state.settings.diffs, state.defaults.diffs);
    let file_state = |collapsed| if collapsed { "collapsed" } else { "expanded" };
    let colors = |scheme| match scheme {
        DiffColorScheme::RedGreen => "red-green",
        DiffColorScheme::BlueOrange => "blue-orange",
    };
    let diffs = vec![
        choice_setting(
            state,
            kit,
            None,
            "settings-diff-file-state",
            &t!("Default diff file state"),
            &t!(
                "Start with files expanded or collapsed when opening diffs or a pull request's Code tab."
            ),
            &t!("Reset default diff file state to default"),
            &[
                ("expanded", &t!("Expanded")),
                ("collapsed", &t!("Collapsed")),
            ],
            file_state(d.files_collapsed),
            file_state(default.files_collapsed),
            |s, id| s.diffs.files_collapsed = id == "collapsed",
        ),
        choice_setting(
            state,
            kit,
            None,
            "settings-diff-colors",
            &t!("Diff colors"),
            &t!("Choose colors for additions and deletions, including change counts."),
            &t!("Reset diff colors to default"),
            &[
                ("red-green", &jsx!("Red & green (default)")),
                ("blue-orange", &t!("Blue & orange")),
            ],
            colors(d.color_scheme),
            colors(default.color_scheme),
            |s, id| {
                s.diffs.color_scheme = if id == "blue-orange" {
                    DiffColorScheme::BlueOrange
                } else {
                    DiffColorScheme::RedGreen
                }
            },
        ),
    ];
    let pull_requests = vec![switch_setting(
        state,
        kit,
        None,
        &t!("Open subagents, pull requests, and changes panels proactively"),
        &t!(
            "Open active subagents and linked pull requests first. Otherwise, open Changes for edits to at least 3 files or 50 lines."
        ),
        &t!("Open subagents, pull requests, and changes panels proactively"),
        &t!("Reset proactive panels to default"),
        d.proactive_panels,
        default.proactive_panels,
        |s, v| s.diffs.proactive_panels = v,
    )];
    (diffs, pull_requests)
}

/// T3's Repositories rows on the Source control page: automatic pull, agent credits and the
/// default merge method. Each follows the picked project.
pub(crate) fn repositories_section(state: &AppState, kit: &Kit) -> El {
    let scoped = state.scoped();
    let project = state.settings_project.is_some();
    let method = match scoped.merge_method {
        None => "last",
        Some(ochre_wire::settings::MergeMethod::Merge) => "merge",
        Some(ochre_wire::settings::MergeMethod::Squash) => "squash",
        Some(ochre_wire::settings::MergeMethod::Rebase) => "rebase",
    };
    section(
        kit,
        &t!("Repositories"),
        "",
        vec![
            switch_setting(
                state,
                kit,
                Some(Scoped::AutoPull),
                &t!("Automatically pull"),
                &if project {
                    t!(
                        "Keeps this project's default branch current when the checkout has no local changes or commits."
                    )
                } else {
                    t!(
                        "Keeps the default branch current when the checkout has no local changes or commits. Projects can override it."
                    )
                },
                &t!("Default automatic pull"),
                &t!("Reset default automatic pull to default"),
                scoped.auto_pull,
                false,
                |s, v| s.auto_pull = v,
            ),
            switch_setting(
                state,
                kit,
                Some(Scoped::AgentCredits),
                &t!("Remove agent credits when merging"),
                &t!(
                    "Remove recognized agent credit lines from merge and squash messages on hosts that support it, keeping human co-authors. Includes auto-merge. Excludes merge queues, stack merges, and existing commits."
                ),
                &t!("Remove agent credits when merging"),
                &t!("Reset agent credit removal to default"),
                scoped.remove_agent_credits_on_merge,
                false,
                |s, v| s.remove_agent_credits_on_merge = v,
            ),
            choice_setting(
                state,
                kit,
                Some(Scoped::MergeMethod),
                "settings-merge-method",
                &t!("Default merge method"),
                &if project {
                    t!("Pull requests in this project start with this method.")
                } else {
                    t!(
                        "Pull requests start with this method. Last selected reuses whatever you chose most recently on this device."
                    )
                },
                &t!("Reset default merge method to default"),
                &[
                    ("last", &t!("Last selected")),
                    ("merge", &t!("Merge")),
                    ("squash", &t!("Squash and merge")),
                    ("rebase", &t!("Rebase and merge")),
                ],
                method,
                "last",
                |s, id| s.merge_method = ochre_wire::settings::MergeMethod::parse(id),
            ),
        ],
    )
}

/// T3's Threads > Text generation section: the model, and how a reply streams in.
pub(crate) fn text_generation_section(state: &AppState, kit: &Kit, _overlays: &mut Vec<El>) -> El {
    use crate::settings_models::{Binding, Selection, controls};
    use ochre_wire::settings::{ModelChoice, ResponseStreaming};
    let scoped = state.scoped();
    let project = state.settings_project.is_some();
    let picker = controls(
        state,
        kit,
        Binding {
            keys: [
                "settings-textgen-provider",
                "settings-textgen-model",
                "settings-textgen-effort",
            ],
            name: || t!("Text generation model"),
            optional: true,
            none: || t!("Claude Haiku (default)"),
            generators: true,
            set: |state, pick| {
                state.edit_scoped(|s| {
                    s.text_generation_model = pick.map(|p| ModelChoice {
                        generator: p.generator,
                        provider: p.provider,
                        model: p.model.unwrap_or_default(),
                        effort: p.effort,
                    })
                })
            },
        },
        scoped.text_generation_model.as_ref().map(|c| Selection {
            provider: c.provider,
            generator: c.generator.clone(),
            model: Some(c.model.clone()).filter(|m| !m.is_empty()),
            effort: c.effort.clone(),
        }),
    );
    let reset = scoped.text_generation_model.is_some().then(|| {
        reset_button(
            kit,
            &t!("Reset text generation model to default"),
            |state: &mut AppState| state.edit_scoped(|s| s.text_generation_model = None),
        )
    });
    let streaming = scoped.response_streaming;
    section(
        kit,
        &t!("Text generation"),
        "",
        vec![
            scoped_row(
                state,
                kit,
                Scoped::TextGeneration,
                &t!("Text generation model"),
                Some(&t!(
                    "For thread titles and other generated text. Source control has its own setting. Text generators from Providers also appear here."
                )),
                row().gap(8.0).center_y().children(reset).child(picker),
            ),
            choice_setting(
                state,
                kit,
                Some(Scoped::ResponseStreaming),
                "settings-response-streaming",
                &t!("Response streaming"),
                &match streaming {
                    ResponseStreaming::Turn => {
                        t!("Text appears once the agent finishes its turn.")
                    }
                    ResponseStreaming::Paragraph => {
                        t!("Each paragraph or code block appears as soon as it is complete.")
                    }
                },
                &t!("Reset response streaming to default"),
                &[
                    ("turn", &t!("Wait for the full response")),
                    ("paragraph", &t!("Show finished paragraphs")),
                ],
                match streaming {
                    ResponseStreaming::Turn => "turn",
                    ResponseStreaming::Paragraph => "paragraph",
                },
                "paragraph",
                |s, id| {
                    s.response_streaming = if id == "turn" {
                        ResponseStreaming::Turn
                    } else {
                        ResponseStreaming::Paragraph
                    }
                },
            ),
        ],
    )
    .key(if project {
        "settings-text-generation-project"
    } else {
        "settings-text-generation"
    })
}

/// T3's "Continue threads after restarts" row on the Maintenance page.
pub(crate) fn continue_threads_row(state: &AppState, kit: &Kit) -> El {
    switch_setting(
        state,
        kit,
        Some(Scoped::ContinueAfterRestart),
        &t!("Continue threads after restarts"),
        &t!(
            "Automatically resume interrupted threads after an update, crash, or machine restart on the selected environments."
        ),
        &t!("Continue threads after restarts"),
        &t!("Reset continue threads after restarts to default"),
        state.scoped().continue_threads_after_restart,
        true,
        |s, v| s.continue_threads_after_restart = v,
    )
}

/// T3's New projects section: where the add-project browser opens and how clones are laid out.
pub(crate) fn new_projects_section(state: &AppState, kit: &Kit) -> El {
    use crate::broadcast::TextInput;
    let base = TextInput::new(&state.settings_edits.add_project_base)
        .label(t!("Add project starts in"))
        .placeholder("~/")
        .width(Some(240.0))
        .on_edit(|state: &mut AppState| &mut state.settings_edits.add_project_base)
        .on_change(|state: &mut AppState, _| state.save_settings())
        .build(kit);
    section(
        kit,
        &t!("New projects"),
        "",
        vec![
            settings_row(
                kit,
                &t!("Add project starts in"),
                Some(&t!(
                    "Leave empty to use \"~/\" when the Add Project browser opens."
                )),
                base,
            ),
            switch_setting(
                state,
                kit,
                None,
                &t!("Clone into host folders"),
                &t!("Clones go to github.com/owner/repo under the folder above, like ghq."),
                &t!("Clone into host folders"),
                &t!("Reset clone into host folders to default"),
                state.settings.ghq_clone_layout,
                false,
                |s, v| s.ghq_clone_layout = v,
            ),
        ],
    )
}
