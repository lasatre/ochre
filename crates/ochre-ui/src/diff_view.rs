use std::collections::BTreeMap;

use ochre_core::TurnId;
use ochre_engine::git::{FileDiff, FileStatus};
use rune::{Color, El, ScrollSpec, col, el, row, text};
use rune_kit::diff::DiffView;
use rune_kit::{Kit, ScrollBar as _};

use crate::app::{AppState, DiffCache, DiffLoad};
use crate::icons;

pub(crate) fn changed_files_card(
    turn_id: &TurnId,
    cache: &DiffCache,
    expanded: &std::collections::BTreeSet<String>,
    kit: &Kit,
) -> El {
    match &cache.load {
        DiffLoad::Loading => card_shell(kit).child(
            row().w_full().h(36.0).px(12.0).center_y().child(
                text("Reading changed files…")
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
                    text(format!("Couldn't read the turn diff: {error}"))
                        .font(kit.ty.small)
                        .color(kit.c.danger.fg)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .wrap(),
                )
                .child(open_diff_button(turn_id.clone(), None, "Retry", kit)),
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
                        text(format!(
                            "{} changed {}",
                            files.len(),
                            if files.len() == 1 { "file" } else { "files" }
                        ))
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base),
                    )
                    .child(stat(additions, true, kit))
                    .child(stat(deletions, false, kit))
                    .child(el().grow(1.0))
                    .child(open_diff_button(turn_id.clone(), None, "Open diff", kit)),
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

fn open_diff_button(turn_id: TurnId, file: Option<usize>, label: &'static str, kit: &Kit) -> El {
    row()
        .role("button")
        .label(label)
        .help(label)
        .h(28.0)
        .px(5.0)
        .gap(5.0)
        .center_y()
        .radius(kit.radius.sm)
        .hover(kit.c.hover)
        .focusable(true)
        .on_press_tx(move |state: &mut AppState, tx| {
            state.open_diff(Some(turn_id.clone()), file, tx);
            if label == "Retry" {
                state.retry_diff();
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
        kit.c.success.fg
    } else {
        kit.c.danger.fg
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
                    state.open_diff(Some(turn.clone()), Some(index), tx)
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
        FileStatus::Added => kit.c.success.fg,
        FileStatus::Modified => kit.c.info.fg,
        FileStatus::Deleted => kit.c.danger.fg,
        FileStatus::Renamed => kit.c.warning.fg,
    }
}

pub(crate) fn diff_panel(state: &AppState, kit: &Kit) -> El {
    let Some(panel) = &state.diff_panel else {
        return el();
    };
    let scope = panel.scope.clone();
    let cache = state.diffs.get(&scope.key());
    let files = state.panel_files();
    let title = if scope.turn_id.is_some() {
        "Turn changes"
    } else {
        "Thread changes"
    };
    let mut header = row()
        .w_full()
        .h(44.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(rune::icon(&icons::DIFF, 15.0).color(kit.c.icon_muted))
        .child(
            text(title)
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .grow(1.0)
                .truncate(),
        );
    if let Some(files) = &files {
        let (additions, deletions) = diff_stats(files);
        header = header
            .child(stat(additions, true, kit))
            .child(stat(deletions, false, kit));
    }
    header = header.child(panel_close(kit));

    let body = match cache.map(|cache| &cache.load) {
        Some(DiffLoad::Loading) if files.is_none() => centered_message("Loading diff…", kit),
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
                    .label("Retry diff")
                    .h(30.0)
                    .px(12.0)
                    .center()
                    .radius(kit.radius.md)
                    .fill(kit.c.layer_02)
                    .focusable(true)
                    .on_press(|state: &mut AppState| state.retry_diff())
                    .child(
                        text("Retry")
                            .font(kit.ty.small_medium)
                            .color(kit.c.text_base),
                    ),
            ),
        _ if files.as_deref().is_some_and(Vec::is_empty) => {
            centered_message("No changes in this scope.", kit)
        }
        _ if files.is_none() => centered_message("No checkpoint changes yet.", kit),
        _ => {
            let files = files.unwrap_or_default();
            let list = col()
                .w(152.0)
                .h_full()
                .shrink()
                .border_sides([0.0, 1.0, 0.0, 0.0], kit.c.border_muted)
                .child(
                    row().w_full().h(34.0).px(10.0).center_y().child(
                        text(format!(
                            "{} {}",
                            files.len(),
                            if files.len() == 1 { "file" } else { "files" }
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
                        .children(files.iter().enumerate().map(|(index, file)| {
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
            .build(state, kit);
            row()
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .min_w(0.0)
                .child(list)
                .child(col().grow(1.0).shrink().min_w(0.0).min_h(0.0).child(diff))
        }
    };

    col()
        .key("diff-panel")
        .w(500.0)
        .h_full()
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .fill(kit.c.bg_base)
        .border_sides([0.0, 0.0, 0.0, 1.0], kit.c.border_muted)
        .child(header)
        .child(body)
}

fn centered_message(message: &'static str, kit: &Kit) -> El {
    col()
        .w_full()
        .grow(1.0)
        .center()
        .padding(20.0)
        .child(text(message).font(kit.ty.small).color(kit.c.text_muted))
}

fn panel_close(kit: &Kit) -> El {
    el().role("button")
        .label("Close diff panel")
        .help("Close diff panel")
        .size(28.0, 28.0)
        .center()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .focusable(true)
        .on_press(|state: &mut AppState| state.close_diff_panel())
        .child(rune::icon(&icons::CLOSE, 14.0).color(kit.c.icon_muted))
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
