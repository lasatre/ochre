use ochre_i18n::{jsx, t};
use std::collections::BTreeMap;

use ochre_core::TurnId;
use ochre_engine::git::{FileDiff, FileStatus};
use ochre_engine::settings::DiffLayout;
use rune::{Color, El, Icon, ScrollSpec, Tx, col, el, row, text};
use rune_kit::diff::DiffView;
use rune_kit::{Kit, Menu, MenuEntry, MenuItem, ScrollBar as _};

use crate::app::AppState;
use crate::diff_sources::{
    CommitsLoad, DiffCache, DiffLoad, DiffMenus, DiffPanel, DiffSource, relative_time, short_sha,
    short_timestamp,
};
use crate::icons;
use crate::view::glyph;

pub(crate) fn changed_files_card(
    turn_id: &TurnId,
    cache: &DiffCache,
    expanded: &std::collections::BTreeSet<String>,
    kit: &Kit,
) -> El {
    match &cache.load {
        DiffLoad::Loading => card_shell(kit).child(
            row().w_full().h(36.0).px(12.0).center_y().child(
                text(t!("Reading changed files…"))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            ),
        ),
        DiffLoad::Failed(error) => card_shell(kit).child(
            row()
                .w_full()
                .min_h(36.0)
                .px(12.0)
                .py(8.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(t!("Couldn't read the turn diff: {error}", error = error))
                        .font(kit.ty.small)
                        .color(kit.c.danger.fg)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .wrap(),
                )
                .child(open_diff_button(turn_id.clone(), None, true, kit)),
        ),
        DiffLoad::Loaded(files) if files.is_empty() => el(),
        DiffLoad::Loaded(files) => {
            let (additions, deletions) = diff_stats(files);
            let tree = DiffTree::new(files);
            let mut card = card_shell(kit).child(
                row()
                    .w_full()
                    .h(36.0)
                    .px(12.0)
                    .gap(7.0)
                    .center_y()
                    .child(
                        text(t!(
                            "{count, plural, one {{count} changed file} other {{count} changed files}}",
                            count = files.len()
                        ))
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base),
                    )
                    .child(stat(additions, true, kit))
                    .child(stat(deletions, false, kit))
                    .child(el().grow(1.0))
                    .child(open_diff_button(turn_id.clone(), None, false, kit)),
            );
            card = card.child(render_tree(turn_id, &tree, files, "", 0, expanded, kit));
            card
        }
    }
}

fn card_shell(kit: &Kit) -> El {
    col()
        .key("changed-files")
        .w_full()
        .fill(kit.c.layer_01)
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_muted)
        .clip_rounded(kit.radius.md)
}

fn open_diff_button(turn_id: TurnId, file: Option<usize>, retry: bool, kit: &Kit) -> El {
    let label = if retry {
        t!("Retry")
    } else {
        jsx!("Open diff")
    };
    row()
        .role("button")
        .label(&label)
        .help(&label)
        .h(28.0)
        .px(5.0)
        .gap(5.0)
        .center_y()
        .radius(kit.radius.sm)
        .hover(kit.c.hover)
        .focusable(true)
        .on_press_tx(move |state: &mut AppState, tx| {
            if retry {
                state.retry_turn_diff(&turn_id);
            } else {
                state.open_diff(Some(DiffSource::Turn(turn_id.clone())), file, tx);
            }
        })
        .child(rune::icon(&icons::DIFF, 12.0).color(kit.c.icon_muted))
        .child(text(label).font(kit.ty.small).color(kit.c.text_muted))
}

fn stat(count: u64, addition: bool, kit: &Kit) -> El {
    text(format!(
        "{}{}",
        if addition { "+" } else { "-" },
        compact_count(count)
    ))
    .font(kit.ty.mono)
    .color(if addition {
        crate::theme::diff_colors(kit).0
    } else {
        crate::theme::diff_colors(kit).1
    })
}

pub(crate) fn compact_count(count: u64) -> String {
    if count < 1_000 {
        count.to_string()
    } else if count < 999_500 {
        let value = count as f64 / 1_000.0;
        if value < 10.0 {
            let rounded = (value * 10.0).round() / 10.0;
            format!("{rounded:.1}k").replace(".0k", "k")
        } else {
            format!("{}k", value.round() as u64)
        }
    } else if count < 999_500_000 {
        let value = count as f64 / 1_000_000.0;
        if value < 10.0 {
            let rounded = (value * 10.0).round() / 10.0;
            format!("{rounded:.1}m").replace(".0m", "m")
        } else {
            format!("{}m", value.round() as u64)
        }
    } else {
        let value = count as f64 / 1_000_000_000.0;
        if value < 10.0 {
            let rounded = (value * 10.0).round() / 10.0;
            format!("{rounded:.1}b").replace(".0b", "b")
        } else {
            format!("{}b", value.round() as u64)
        }
    }
}

fn diff_stats(files: &[FileDiff]) -> (u64, u64) {
    files.iter().fold((0, 0), |(additions, deletions), file| {
        (additions + file.additions, deletions + file.deletions)
    })
}

#[derive(Default)]
struct DiffTree {
    folders: BTreeMap<String, DiffTree>,
    files: Vec<(String, usize)>,
}

impl DiffTree {
    fn new(files: &[FileDiff]) -> Self {
        let mut root = Self::default();
        for (index, file) in files.iter().enumerate() {
            let parts = file.path.split('/').collect::<Vec<_>>();
            let mut node = &mut root;
            for folder in &parts[..parts.len().saturating_sub(1)] {
                node = node.folders.entry((*folder).to_owned()).or_default();
            }
            if let Some(name) = parts.last() {
                node.files.push(((*name).to_owned(), index));
            }
        }
        root
    }

    fn stats(&self, files: &[FileDiff]) -> (u64, u64) {
        let own = self.files.iter().fold((0, 0), |stats, (_, index)| {
            (
                stats.0 + files[*index].additions,
                stats.1 + files[*index].deletions,
            )
        });
        self.folders.values().fold(own, |stats, folder| {
            let nested = folder.stats(files);
            (stats.0 + nested.0, stats.1 + nested.1)
        })
    }
}

fn render_tree(
    turn_id: &TurnId,
    tree: &DiffTree,
    files: &[FileDiff],
    path: &str,
    depth: usize,
    expanded: &std::collections::BTreeSet<String>,
    kit: &Kit,
) -> El {
    let mut content = col().w_full();
    for (name, folder) in &tree.folders {
        let folder_path = if path.is_empty() {
            name.clone()
        } else {
            format!("{path}/{name}")
        };
        let key = format!("diff-folder:{turn_id}:{folder_path}");
        let is_expanded = expanded.contains(&key);
        let toggle_key = key.clone();
        let (additions, deletions) = folder.stats(files);
        content = content.child(
            row()
                .key(key)
                .w_full()
                .h(30.0)
                .pl(8.0 + depth as f32 * 14.0)
                .pr(12.0)
                .gap(6.0)
                .center_y()
                .hover(kit.c.hover)
                .focusable(true)
                .expanded(is_expanded)
                .on_press(move |state: &mut AppState| state.toggle_expanded(toggle_key.clone()))
                .child(
                    rune::icon(
                        if is_expanded {
                            &icons::CHEVRON_DOWN
                        } else {
                            &icons::CHEVRON_RIGHT
                        },
                        11.0,
                    )
                    .color(kit.c.icon_faint),
                )
                .child(rune::icon(&icons::FOLDER, 13.0).color(kit.c.icon_muted))
                .child(
                    text(name.clone())
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(stat(additions, true, kit))
                .child(stat(deletions, false, kit)),
        );
        if is_expanded {
            content = content.child(render_tree(
                turn_id,
                folder,
                files,
                &folder_path,
                depth + 1,
                expanded,
                kit,
            ));
        }
    }
    for (name, index) in &tree.files {
        let file = &files[*index];
        let turn = turn_id.clone();
        let index = *index;
        let previous = file.previous_path.as_deref();
        let status = status_label(file.status);
        content = content.child(
            row()
                .key(format!("diff-file:{turn_id}:{}", file.path))
                .w_full()
                .h(28.0)
                .pl(30.0 + depth as f32 * 14.0)
                .pr(12.0)
                .gap(6.0)
                .center_y()
                .hover(kit.c.hover)
                .focusable(true)
                .help(previous.map_or(file.path.clone(), |old| format!("{old} → {}", file.path)))
                .on_press_tx(move |state: &mut AppState, tx| {
                    state.open_diff(Some(DiffSource::Turn(turn.clone())), Some(index), tx)
                })
                .child(rune::icon(&icons::FILE, 12.0).color(kit.c.icon_faint))
                .child(
                    text(name.clone())
                        .font(kit.ty.mono)
                        .color(kit.c.text_muted)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    text(status)
                        .font(kit.ty.mono)
                        .color(status_color(file.status, kit)),
                )
                .child(stat(file.additions, true, kit))
                .child(stat(file.deletions, false, kit)),
        );
    }
    content
}

fn status_label(status: FileStatus) -> &'static str {
    match status {
        FileStatus::Added => "A",
        FileStatus::Modified => "M",
        FileStatus::Deleted => "D",
        FileStatus::Renamed => "R",
    }
}

fn status_color(status: FileStatus, kit: &Kit) -> Color {
    match status {
        FileStatus::Added => crate::theme::diff_colors(kit).0,
        FileStatus::Modified => kit.c.info.fg,
        FileStatus::Deleted => crate::theme::diff_colors(kit).1,
        FileStatus::Renamed => kit.c.warning.fg,
    }
}

pub(crate) fn diff_panel(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let Some(panel) = &state.diff_panel else {
        return el();
    };
    let cache = state.panel_cache();
    let files = state.panel_files();
    let header = panel_header(state, panel, files.as_deref(), kit, overlays);

    let loading_label = match &panel.source {
        DiffSource::Changes { .. } => t!("Loading changes..."),
        DiffSource::Uncommitted => t!("Loading uncommitted changes..."),
        DiffSource::Commit { .. } => t!("Loading commit..."),
        DiffSource::LatestTurn | DiffSource::Turn(_) => t!("Loading checkpoint diff..."),
    };
    let body = match cache.map(|cache| &cache.load) {
        _ if state.panel_scope().is_none() => {
            centered_message(&jsx!("No completed turns yet."), kit)
        }
        Some(DiffLoad::Loading) | None if files.is_none() => centered_message(&loading_label, kit),
        Some(DiffLoad::Failed(error)) => col()
            .w_full()
            .grow(1.0)
            .center()
            .padding(20.0)
            .gap(12.0)
            .child(
                text(error.clone())
                    .font(kit.ty.small)
                    .color(kit.c.danger.fg)
                    .wrap(),
            )
            .child(
                row()
                    .role("button")
                    .label(t!("Retry diff"))
                    .h(30.0)
                    .px(12.0)
                    .center()
                    .radius(kit.radius.md)
                    .fill(kit.c.layer_02)
                    .focusable(true)
                    .on_press(|state: &mut AppState| state.retry_diff())
                    .child(
                        text(t!("Retry"))
                            .font(kit.ty.small_medium)
                            .color(kit.c.text_base),
                    ),
            ),
        _ if files.as_deref().is_none_or(Vec::is_empty) => {
            centered_message(&t!("No net changes in this selection."), kit)
        }
        _ if state
            .diff_shown(files.as_deref().map_or(&[][..], |files| files.as_slice()))
            .is_empty() =>
        {
            let hidden = files.as_deref().map_or(0, |files| test_count(files));
            col()
                .w_full()
                .grow(1.0)
                .center()
                .padding(12.0)
                .gap(8.0)
                .child(
                    text(t!(
                        "{count, plural, one {{count} test file hidden} other {{count} test files hidden}}",
                        count = hidden
                    ))
                    .font(kit.ty.small)
                    .color(kit.c.text_faint),
                )
                .child(
                    row()
                        .key("diff-show-tests")
                        .role("button")
                        .label(t!("Show test files"))
                        .h(24.0)
                        .px(8.0)
                        .center()
                        .radius(kit.radius.md)
                        .fill(kit.c.layer_02)
                        .focusable(true)
                        .on_press_tx(|state: &mut AppState, tx| state.toggle_diff_hide_tests(tx))
                        .child(
                            text(t!("Show test files"))
                                .font(kit.ty.small_medium)
                                .color(kit.c.text_base),
                        ),
                )
        }
        _ => {
            let files = files.unwrap_or_default();
            let shown = state.diff_shown(&files);
            let list = col()
                .w(152.0)
                .h_full()
                .shrink()
                .border_sides([0.0, 1.0, 0.0, 0.0], kit.c.border_muted)
                .child(
                    row().w_full().h(34.0).px(10.0).center_y().child(
                        text(format!(
                            "{} {}",
                            shown.len(),
                            if shown.len() == 1 { "file" } else { "files" }
                        ))
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_muted),
                    ),
                )
                .child(
                    col()
                        .w_full()
                        .grow(1.0)
                        .shrink()
                        .min_h(0.0)
                        .scroll(ScrollSpec::default())
                        .children(shown.iter().map(|&index| {
                            let file = &files[index];
                            let selected = panel.selected_file == Some(index);
                            row()
                                .key(format!("diff-panel-file:{}", file.path))
                                .w_full()
                                .h(42.0)
                                .px(8.0)
                                .gap(6.0)
                                .center_y()
                                .fill(if selected {
                                    kit.c.layer_03
                                } else {
                                    Color::TRANSPARENT
                                })
                                .hover(kit.c.hover)
                                .focusable(true)
                                .help(file.path.clone())
                                .on_press_tx(move |state: &mut AppState, tx| {
                                    state.select_diff_file(index, tx)
                                })
                                .child(
                                    text(status_label(file.status))
                                        .font(kit.ty.mono)
                                        .color(status_color(file.status, kit)),
                                )
                                .child(
                                    col()
                                        .grow(1.0)
                                        .shrink()
                                        .min_w(0.0)
                                        .child(
                                            text(
                                                file.path.rsplit('/').next().unwrap_or(&file.path),
                                            )
                                            .font(kit.ty.small)
                                            .color(kit.c.text_base)
                                            .truncate(),
                                        )
                                        .child(
                                            text(format!(
                                                "+{} −{}",
                                                compact_count(file.additions),
                                                compact_count(file.deletions)
                                            ))
                                            .font(kit.ty.small)
                                            .color(kit.c.text_faint)
                                            .truncate(),
                                        ),
                                )
                        }))
                        .scroll_bar(kit),
                );
            let diff = DiffView::new(
                |state: &AppState| &state.diff_panel.as_ref().expect("mounted diff panel").view,
                |state: &mut AppState| {
                    &mut state.diff_panel.as_mut().expect("mounted diff panel").view
                },
            )
            .key("ochre-thread-diff")
            .scroll_bar(true)
            .annotation({
                let kit = kit.clone();
                move |state: &AppState, a: &rune_kit::diff::Annotation| {
                    crate::review_ui::card(state, &a.id, &kit)
                }
            });
            // T3 turns the "+" off while a draft is open (`enableGutterUtility`).
            let diff = if state.review_draft.is_none() {
                diff.on_comment(|state: &mut AppState, lines, tx: &mut Tx| {
                    state.begin_diff_comment(lines, tx)
                })
            } else {
                diff
            }
            .build(state, &crate::theme::diff_kit(kit));
            row()
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .min_w(0.0)
                .children(state.settings.diffs.file_tree.then_some(list))
                .child(col().grow(1.0).shrink().min_w(0.0).min_h(0.0).child(diff))
        }
    };

    col()
        .key("diff-panel")
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(header)
        .child(body)
}

/// T3's diff header (`DiffPanel.tsx` `headerRow`): the scope menu, a commit's sha or the
/// head → base comparison on the left; totals and the view toggles on the right.
fn panel_header(
    state: &AppState,
    panel: &DiffPanel,
    files: Option<&Vec<FileDiff>>,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> El {
    let mut left = row()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(12.0)
        .center_y()
        .child(scope_menu(state, panel, kit, overlays))
        .children(repository_menu(state, panel, kit, overlays));
    if let DiffSource::Commit { sha, .. } = &panel.source {
        left = left.child(
            text(short_sha(sha).to_owned())
                .key("diff-commit-sha")
                .font(kit.ty.mono)
                .color(kit.c.text_muted),
        );
    }
    if let DiffSource::Changes { base } = &panel.source {
        left = left.child(comparison(state, base.as_deref(), kit, overlays));
    }

    let mut right = row().gap(4.0).center_y();
    if let Some(files) = files.filter(|files| !files.is_empty()) {
        let (additions, deletions) = diff_stats(files);
        right = right.child(
            row()
                .key("diff-totals")
                .label(t!(
                    "{additions} additions, {deletions} deletions",
                    additions = additions,
                    deletions = deletions
                ))
                .gap(4.0)
                .mr(4.0)
                .child(stat(additions, true, kit))
                .child(stat(deletions, false, kit)),
        );
    }
    let git_source = !matches!(panel.source, DiffSource::LatestTurn | DiffSource::Turn(_));
    if git_source {
        let refreshing = matches!(
            state.panel_cache().map(|c| &c.load),
            Some(DiffLoad::Loading)
        );
        right = right.child(tool(
            "diff-refresh",
            &icons::REFRESH,
            &if refreshing {
                t!("Refreshing diff…")
            } else {
                t!("Refresh diff")
            },
            false,
            kit,
            |state: &mut AppState, _| state.refresh_diff(),
        ));
    }
    if files.is_some_and(|files| !files.is_empty()) {
        let collapsed = state.diff_all_collapsed();
        right = right.child(tool(
            "diff-collapse-all",
            if collapsed {
                &icons::CHEVRONS_UP_DOWN
            } else {
                &icons::CHEVRONS_DOWN_UP
            },
            &if collapsed {
                t!("Expand all files")
            } else {
                t!("Collapse all files")
            },
            false,
            kit,
            |state: &mut AppState, _| state.toggle_diff_collapse_all(),
        ));
    }
    let layout = state.settings.diffs.layout;
    let segment = |key: &'static str, icon: &'static Icon, label: &str, value: DiffLayout| {
        let pressed = layout == value;
        el().key(key)
            .role("radio")
            .label(label)
            .help(label)
            .checked(pressed)
            .focusable(true)
            .h(24.0)
            .px(10.0)
            .center()
            .radius(kit.radius.md)
            .fill(if pressed {
                kit.c.bg_base
            } else {
                Color::TRANSPARENT
            })
            .on_press(move |state: &mut AppState| state.set_diff_layout(value))
            .child(glyph(
                icon,
                14.0,
                if pressed {
                    kit.c.text_base
                } else {
                    kit.c.text_muted
                },
            ))
    };
    right = right
        .child(
            row()
                .key("diff-layout")
                .role("radiogroup")
                .label(t!("Diff layout"))
                .gap(2.0)
                .padding(2.0)
                .radius(kit.radius.lg)
                .fill(kit.c.layer_02)
                .child(segment(
                    "diff-layout-stacked",
                    &icons::ROWS_3,
                    &t!("Stacked diff view"),
                    DiffLayout::Stacked,
                ))
                .child(segment(
                    "diff-layout-split",
                    &icons::COLUMNS_2,
                    &t!("Split diff view"),
                    DiffLayout::Split,
                )),
        )
        .child(tool(
            "diff-wrap",
            &icons::TEXT_WRAP,
            &if state.diff_wrap {
                t!("Disable line wrapping")
            } else {
                t!("Enable line wrapping")
            },
            state.diff_wrap,
            kit,
            |state: &mut AppState, _| state.toggle_diff_wrap(),
        ))
        .child(tool(
            "diff-whitespace",
            &icons::PILCROW,
            &if state.diff_ignore_whitespace() {
                t!("Show whitespace changes")
            } else {
                t!("Hide whitespace changes")
            },
            state.diff_ignore_whitespace(),
            kit,
            |state: &mut AppState, tx| state.toggle_diff_whitespace(tx),
        ));
    let tests = files.map_or(0, |files| test_count(files));
    if tests > 0 {
        let hidden = state.settings.diffs.hide_test_files;
        right = right.child(tool(
            "diff-hide-tests",
            &icons::FLASK_CONICAL_OFF,
            &if hidden {
                t!(
                    "{count, plural, one {Show {count} hidden test file} other {Show {count} hidden test files}}",
                    count = tests
                )
            } else {
                t!("Hide test files")
            },
            hidden,
            kit,
            |state: &mut AppState, tx| state.toggle_diff_hide_tests(tx),
        ));
    }
    if files.is_some_and(|files| !files.is_empty()) {
        let open = state.settings.diffs.file_tree;
        right = right.child(tool(
            "diff-file-tree",
            &icons::FOLDER_TREE,
            &if open {
                t!("Hide file tree")
            } else {
                t!("Show file tree")
            },
            open,
            kit,
            |state: &mut AppState, _| state.toggle_diff_tree(),
        ));
    }

    row()
        .w_full()
        .h(40.0)
        .pl(16.0)
        .pr(8.0)
        .gap(12.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(left)
        .child(right)
}

fn test_count(files: &[FileDiff]) -> usize {
    files
        .iter()
        .filter(|file| crate::diff_sources::is_test_path(&file.path))
        .count()
}

/// A ghost icon button (T3's `icon-sm` Button or `sm` Toggle); `pressed` paints a toggle on.
fn tool(
    key: &'static str,
    icon: &'static Icon,
    label: &str,
    pressed: bool,
    kit: &Kit,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .help(label)
        .focusable(true)
        .size(28.0, 28.0)
        .center()
        .radius(kit.radius.md)
        .fill(if pressed {
            kit.c.layer_02
        } else {
            Color::TRANSPARENT
        })
        .hover(kit.c.hover)
        .on_press_tx(on_press)
        .child(glyph(
            icon,
            14.0,
            if pressed {
                kit.c.text_base
            } else {
                kit.c.icon_muted
            },
        ))
}

/// T3's secondary `xs` button: the label and a chevron.
fn menu_trigger(key: &'static str, label: String, a11y: String, secondary: bool, kit: &Kit) -> El {
    row()
        .key(key)
        .role("button")
        .label(a11y)
        .focusable(true)
        .h(24.0)
        .px(7.0)
        .gap(6.0)
        .center_y()
        .shrink()
        .min_w(0.0)
        .radius(kit.radius.md)
        .fill(if secondary {
            kit.c.layer_02
        } else {
            Color::TRANSPARENT
        })
        .hover(kit.c.hover)
        .child(
            text(label)
                .font(kit.ty.small_medium)
                .color(if secondary {
                    kit.c.text_base
                } else {
                    kit.c.text_muted
                })
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .child(glyph(
            &icons::CHEVRON_DOWN,
            14.0,
            kit.c.icon_muted.alpha(0.7),
        ))
}

/// T3's repository picker of the Diff pane: one of the thread's repositories at a time, shown
/// for a thread that has several.
fn repository_menu(
    state: &AppState,
    panel: &DiffPanel,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> Option<El> {
    let repositories = state.ochre.thread_repositories(&panel.thread_id);
    if repositories.len() < 2 && panel.repository.is_none() {
        return None;
    }
    let menus = panel.menus;
    let current = panel
        .repository
        .clone()
        .or_else(|| repositories.first().map(|r| r.path.clone()))?;
    let name = repositories
        .iter()
        .find(|r| ochre_core::same_path(&r.path, &current))
        .map_or_else(|| current.clone(), |r| r.name.clone());
    let mut menu = Menu::new("diff-repository")
        .label(t!("Repositories"))
        .trigger(
            menu_trigger(
                "diff-repository-trigger",
                name.clone(),
                t!("Repository {name}", name = name),
                true,
                kit,
            )
            .on_press(move |state: &mut AppState| {
                state.set_diff_menus(DiffMenus {
                    repository: !menus.repository,
                    ..DiffMenus::default()
                })
            }),
        )
        .open(menus.repository)
        .on_close(|state: &mut AppState| state.set_diff_menus(DiffMenus::default()));
    for (index, repository) in repositories.iter().enumerate() {
        let path = repository.path.clone();
        menu = menu.item(
            MenuItem::new(repository.name.clone())
                .key(format!("diff-repository-{index}"))
                .checked(ochre_core::same_path(&repository.path, &current))
                .on_select_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.set_diff_repository(path.clone(), tx)
                }),
        );
    }
    Some(menu.build(kit, overlays))
}

/// T3's scope dropdown: Changes, Uncommitted and Latest turn, then the Turn and Commits
/// submenus. A folder that is not a git repository only has turns.
fn scope_menu(state: &AppState, panel: &DiffPanel, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let label = state.diff_source_label();
    let menus = panel.menus;
    let pick = |label: &str, checked: bool, source: DiffSource| {
        MenuItem::new(label)
            .key(format!(
                "diff-scope-{}",
                label.to_lowercase().replace(' ', "-")
            ))
            .checked(checked)
            .on_select_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.set_diff_source(source.clone(), tx)
            })
    };
    let mut menu = Menu::new("diff-scope")
        .label(t!("Diff scope"))
        .trigger(
            menu_trigger(
                "diff-scope-trigger",
                label.clone(),
                t!("Diff scope: {label}", label = label),
                true,
                kit,
            )
            .on_press(move |state: &mut AppState| {
                state.set_diff_menus(DiffMenus {
                    scope: !menus.scope,
                    ..DiffMenus::default()
                })
            }),
        )
        .open(menus.scope)
        .on_close(|state: &mut AppState| state.set_diff_menus(DiffMenus::default()));
    if panel.git {
        menu = menu
            .item(pick(
                &t!("Changes"),
                matches!(panel.source, DiffSource::Changes { .. }),
                DiffSource::Changes { base: None },
            ))
            .item(pick(
                &t!("Uncommitted"),
                panel.source == DiffSource::Uncommitted,
                DiffSource::Uncommitted,
            ));
    }
    menu = menu.item(pick(
        &t!("Latest turn"),
        panel.source == DiffSource::LatestTurn,
        DiffSource::LatestTurn,
    ));

    let turns: Vec<MenuEntry> = state
        .turn_choices()
        .into_iter()
        .map(|choice| {
            let checked = panel.source == DiffSource::Turn(choice.id.clone());
            MenuEntry::item(
                pick(
                    &t!("Turn {count}", count = choice.number),
                    checked,
                    DiffSource::Turn(choice.id),
                )
                .shortcut(choice.ended_at.map(short_timestamp).unwrap_or_default()),
            )
        })
        .collect();
    menu = menu.item(
        MenuItem::new(t!("Turn"))
            .key("diff-scope-turn")
            .submenu(turns, menus.turns)
            .on_submenu(move |state: &mut AppState, open| {
                state.set_diff_menus(DiffMenus {
                    scope: true,
                    turns: open,
                    ..DiffMenus::default()
                })
            }),
    );

    if panel.git {
        menu = menu.item(
            MenuItem::new(jsx!("Commits"))
                .key("diff-scope-commits")
                .submenu(commit_entries(panel), menus.commits)
                .submenu_min_width(240.0)
                .on_submenu(move |state: &mut AppState, open| {
                    state.set_diff_menus(DiffMenus {
                        scope: true,
                        commits: open,
                        ..DiffMenus::default()
                    })
                }),
        );
    }
    menu.build(kit, overlays)
}

/// T3's Commits submenu: subject and relative time per commit, newest first, then its status
/// line ("Loading commits...", "No commits on this branch.", "Showing latest N commits").
fn commit_entries(panel: &DiffPanel) -> Vec<MenuEntry> {
    let selected = match &panel.source {
        DiffSource::Commit { sha, .. } => Some(sha.as_str()),
        _ => None,
    };
    let (commits, status) = match &panel.commits {
        CommitsLoad::Loaded(commits) => (Some(commits), None),
        CommitsLoad::Loading(previous) => (previous.as_ref(), Some(jsx!("Loading commits..."))),
        CommitsLoad::Failed(error) => (None, Some(error.clone())),
        CommitsLoad::Idle => (None, Some(jsx!("Loading commits..."))),
    };
    let now = crate::app::now_ms();
    let mut entries: Vec<MenuEntry> = commits
        .map(|c| c.commits.as_slice())
        .unwrap_or_default()
        .iter()
        .map(|commit| {
            let source = DiffSource::Commit {
                sha: commit.sha.clone(),
                subject: commit.subject.clone(),
            };
            MenuEntry::item(
                MenuItem::new(commit.subject.clone())
                    .key(format!("diff-commit-{}", short_sha(&commit.sha)))
                    .checked(selected == Some(commit.sha.as_str()))
                    .badge(short_sha(&commit.sha).to_owned())
                    .shortcut(relative_time(&commit.committed_at, now))
                    .on_select_tx(move |state: &mut AppState, tx: &mut Tx| {
                        state.set_diff_source(source.clone(), tx)
                    }),
            )
        })
        .collect();
    let status = status.or_else(|| {
        commits.and_then(|c| {
            if c.commits.is_empty() {
                Some(jsx!("No commits on this branch."))
            } else if c.truncated {
                Some(t!(
                    "Showing latest {commits} commits",
                    commits = c.commits.len()
                ))
            } else {
                None
            }
        })
    });
    if let Some(status) = status {
        entries.push(MenuEntry::item(MenuItem::new(status).disabled(true)));
    }
    entries
}

/// T3's "head → base" with the base picker (Changes only): "Automatic" picks the branch the
/// way the server does; any other branch is compared with directly.
fn comparison(state: &AppState, base: Option<&str>, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let cache = state.panel_cache();
    let head = cache.and_then(|c| c.head.clone());
    let resolved = cache.and_then(|c| c.base.clone());
    let shown = base
        .map(str::to_owned)
        .or(resolved)
        .unwrap_or_else(|| t!("Automatic"));
    let open = state.diff_panel.as_ref().is_some_and(|p| p.menus.base);
    let pick = |label: String, checked: bool, base: Option<String>| {
        MenuItem::new(label).checked(checked).on_select_tx(
            move |state: &mut AppState, tx: &mut Tx| {
                state.set_diff_source(DiffSource::Changes { base: base.clone() }, tx)
            },
        )
    };
    let mut menu = Menu::new("diff-base")
        .label(t!("Comparison target"))
        .min_width(220.0)
        .trigger(
            menu_trigger(
                "diff-base-trigger",
                shown.clone(),
                t!("Change comparison target. Currently {base}", base = shown),
                false,
                kit,
            )
            .max_w(192.0)
            .on_press(move |state: &mut AppState| {
                state.set_diff_menus(DiffMenus {
                    base: !open,
                    ..DiffMenus::default()
                })
            }),
        )
        .open(open)
        .on_close(|state: &mut AppState| state.set_diff_menus(DiffMenus::default()))
        .item(pick(t!("Automatic"), base.is_none(), None));
    // The branch toolbar's list of the thread folder's refs.
    let refs = state.listed_refs().unwrap_or(&[]);
    let (local, remote): (Vec<_>, Vec<_>) = refs
        .iter()
        .filter(|r| Some(&r.name) != head.as_ref())
        .partition(|r| !r.remote);
    if !local.is_empty() {
        menu = menu.group_label(t!("Branch"));
        for r in local.iter().take(100) {
            menu = menu.item(pick(
                r.name.clone(),
                base == Some(r.name.as_str()),
                Some(r.name.clone()),
            ));
        }
    }
    if !remote.is_empty() {
        menu = menu.group_label(t!("Remote", context = "machine location"));
        for r in remote.iter().take(100) {
            menu = menu.item(pick(
                r.name.clone(),
                base == Some(r.name.as_str()),
                Some(r.name.clone()),
            ));
        }
    }
    let mut out = row().gap(6.0).center_y().shrink().min_w(0.0);
    if let Some(head) = head {
        let tip = format!("{head} → {shown}");
        out = out.child(
            row()
                .key("diff-head")
                .help(tip)
                .gap(6.0)
                .center_y()
                .shrink()
                .min_w(0.0)
                .child(
                    text(head)
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(glyph(&icons::ARROW_RIGHT_LONG, 14.0, kit.c.text_muted)),
        );
    }
    out.child(menu.build(kit, overlays))
}

fn centered_message(message: &str, kit: &Kit) -> El {
    col()
        .w_full()
        .grow(1.0)
        .center()
        .padding(20.0)
        .child(text(message).font(kit.ty.small).color(kit.c.text_muted))
}

#[cfg(test)]
mod tests {
    use super::compact_count;

    #[test]
    fn compact_counts_match_t3() {
        assert_eq!(compact_count(999), "999");
        assert_eq!(compact_count(1_000), "1k");
        assert_eq!(compact_count(12_450), "12k");
        assert_eq!(compact_count(1_250_000), "1.3m");
    }
}
