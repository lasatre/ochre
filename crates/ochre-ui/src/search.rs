//! T3's project content search (`mod+shift+f`, `projectSearch.toggle`): "Search in {project}"
//! with Match case, Match whole word and Use regular expression, results grouped per file,
//! and a match opening its file at the line.

use crate::broadcast::TextInput;
use ochre_i18n::{jsx, t};
use ochre_wire::workspace::{ContentOptions, ContentSearch};
use rune::{Color, El, ScrollSpec, Span, TextEdit, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;

#[derive(Default)]
pub(crate) struct ProjectSearch {
    pub(crate) query: TextEdit,
    pub(crate) options: ContentOptions,
    /// The query and options a result answers, and the result.
    pub(crate) result: Option<((String, ContentOptions), ContentSearch)>,
}

impl AppState {
    /// Ctrl+Shift+F, or the palette's "Search project contents".
    pub(crate) fn toggle_project_search(&mut self, tx: &mut Tx) {
        if self.project_search.is_some() {
            self.project_search = None;
            return;
        }
        if self.workspace_root().is_none() {
            return;
        }
        self.project_search = Some(ProjectSearch::default());
        tx.focus_when_shown("project-search-input", false);
    }

    pub(crate) fn run_project_search(&mut self) {
        let (Some(search), Some(_)) = (&self.project_search, self.workspace_root()) else {
            return;
        };
        let root = self.root_ref();
        let key = (search.query.text.clone(), search.options);
        if key.0.is_empty() {
            if let Some(s) = &mut self.project_search {
                s.result = None;
            }
            return;
        }
        let client = self.client.clone();
        self.spawn_message(async move {
            let (query, options) = key.clone();
            let result = client
                .call::<ochre_wire::method::WorkspaceContentSearch>(
                    ochre_wire::workspace::ContentParams {
                        root,
                        query,
                        options,
                    },
                )
                .await
                .unwrap_or_default();
            Incoming::ContentFound { key, result }
        });
    }

    pub(crate) fn content_found(&mut self, key: (String, ContentOptions), result: ContentSearch) {
        if let Some(search) = &mut self.project_search
            && search.query.text == key.0
            && search.options == key.1
        {
            search.result = Some((key, result));
        }
    }

    fn open_match(&mut self, path: &str, line: usize, tx: &mut Tx) {
        self.project_search = None;
        self.open_file(path, Some(line));
        tx.scroll_into_view(format!("{path}:{line}"));
    }
}

/// The dialog, over a scrim, while open.
pub(crate) fn overlay(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(search) = &state.project_search else {
        return;
    };
    let project = state
        .thread
        .as_ref()
        .map(|t| t.summary.thread.project_id.clone())
        .or_else(|| state.draft_project.clone())
        .and_then(|id| state.projects.iter().find(|p| p.id == id))
        .map(|p| p.name.clone())
        .unwrap_or_default();
    let toggle = |key: &'static str,
                  label: &str,
                  glyph_text: &'static str,
                  on: bool,
                  flip: fn(&mut ContentOptions)| {
        el().key(key)
            .role("switch")
            .label(label)
            .help(label)
            .checked(on)
            .focusable(true)
            .size(26.0, 26.0)
            .center()
            .radius(kit.radius.sm)
            .fill(if on {
                kit.c.layer_03
            } else {
                Color::TRANSPARENT
            })
            .hover(kit.c.hover)
            .on_press(move |state: &mut AppState| {
                if let Some(s) = &mut state.project_search {
                    flip(&mut s.options);
                }
                state.run_project_search();
            })
            .child(text(glyph_text).font(kit.ty.mono).color(if on {
                kit.c.text_base
            } else {
                kit.c.text_muted
            }))
    };
    let input = row()
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(glyph(&icons::SEARCH, 16.0, kit.c.icon_muted))
        .child(
            TextInput::new(&search.query)
                .label(t!("Search in {project}", project = project))
                .placeholder(t!("Search in {project}", project = project))
                .plain()
                .width(None)
                .on_edit(|state: &mut AppState| {
                    &mut state
                        .project_search
                        .get_or_insert_with(ProjectSearch::default)
                        .query
                })
                .on_change(|state: &mut AppState, _tx: &mut Tx| state.run_project_search())
                .on_key(|state: &mut AppState, event, tx: &mut Tx| {
                    if event.key == rune::Key::Escape {
                        state.project_search = None;
                        return true;
                    }
                    if event.key == rune::Key::Enter {
                        let first = state.project_search.as_ref().and_then(|s| {
                            s.result
                                .as_ref()
                                .filter(|(k, _)| k.0 == s.query.text && k.1 == s.options)
                                .and_then(|(_, r)| r.matches.first())
                                .map(|m| (m.path.clone(), m.line_number))
                        });
                        if let Some((path, line)) = first {
                            state.open_match(&path, line, tx);
                            return true;
                        }
                    }
                    false
                })
                .build(kit)
                .key("project-search-input")
                .grow(1.0),
        )
        .child(toggle(
            "search-case",
            &t!("Match case"),
            "Aa",
            search.options.case_sensitive,
            |o| o.case_sensitive = !o.case_sensitive,
        ))
        .child(toggle(
            "search-word",
            &t!("Match whole word"),
            "ab",
            search.options.whole_word,
            |o| o.whole_word = !o.whole_word,
        ))
        .child(toggle(
            "search-regex",
            &t!("Use regular expression"),
            ".*",
            search.options.regex,
            |o| o.regex = !o.regex,
        ));
    let current = search
        .result
        .as_ref()
        .filter(|(k, _)| k.0 == search.query.text && k.1 == search.options)
        .map(|(_, r)| r);
    let typed = !search.query.text.is_empty();
    let status = match current {
        _ if !typed => None,
        None => Some(t!("Searching…")),
        Some(r) if r.regex_error => Some(jsx!("Invalid regular expression")),
        Some(r) => {
            let mut files: Vec<&str> = r.matches.iter().map(|m| m.path.as_str()).collect();
            files.dedup();
            let (results, files) = (r.matches.len(), files.len());
            Some(if r.truncated {
                t!(
                    "{results}+ results in {files} files",
                    results = results,
                    files = files
                )
            } else {
                t!(
                    "{results} results in {files} files",
                    results = results,
                    files = files
                )
            })
        }
    };
    let mut list = col().w_full();
    match current {
        Some(r) if !r.matches.is_empty() => {
            let mut at = 0;
            while at < r.matches.len() {
                let path = r.matches[at].path.clone();
                let end = r.matches[at..]
                    .iter()
                    .position(|m| m.path != path)
                    .map_or(r.matches.len(), |n| at + n);
                let (dir, name) = path.rsplit_once('/').unwrap_or(("", path.as_str()));
                list = list.child(
                    row()
                        .w_full()
                        .h(32.0)
                        .px(12.0)
                        .gap(6.0)
                        .center_y()
                        .fill(kit.c.bg_base)
                        .child(glyph(rune_kit::file_icon(name), 14.0, kit.c.icon_muted))
                        .child(
                            text(name.to_owned())
                                .font(kit.ty.small_medium)
                                .color(kit.c.text_base),
                        )
                        .child(
                            text(dir.to_owned())
                                .font(kit.ty.small)
                                .color(kit.c.text_faint)
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .truncate(),
                        )
                        .child(
                            text((end - at).to_string())
                                .font(kit.ty.small)
                                .color(kit.c.text_muted)
                                .px(6.0)
                                .radius(kit.radius.sm)
                                .fill(kit.c.text_base.alpha(0.07)),
                        ),
                );
                for m in &r.matches[at..end] {
                    let (p, line) = (m.path.clone(), m.line_number);
                    let spans: Vec<Span> = m
                        .match_ranges
                        .iter()
                        .map(|&(a, b)| Span::new(a, b).color(kit.c.warning.fg).bold())
                        .collect();
                    list = list.child(
                        row()
                            .key(format!("search-match-{}:{}", m.path, m.line_number))
                            .role("option")
                            .label(format!("{}:{}", m.path, m.line_number))
                            .focusable(true)
                            .w_full()
                            .h(tap(28.0))
                            .px(12.0)
                            .gap(8.0)
                            .center_y()
                            .hover(kit.c.hover)
                            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                                state.open_match(&p, line, tx)
                            })
                            .child(
                                row().w(40.0).justify_end().child(
                                    text(m.line_number.to_string())
                                        .font(kit.ty.mono)
                                        .color(kit.c.text_faint),
                                ),
                            )
                            .child(
                                text(m.line_content.trim_end().to_owned())
                                    .font(kit.ty.mono)
                                    .color(kit.c.text_muted)
                                    .spans(spans)
                                    .grow(1.0)
                                    .shrink()
                                    .min_w(0.0)
                                    .truncate(),
                            ),
                    );
                }
                at = end;
            }
        }
        _ => {
            list = list.child(
                col().w_full().py(40.0).center().child(
                    text(if typed && current.is_some() {
                        t!("No results found.")
                    } else if typed {
                        String::new()
                    } else {
                        t!("Type to search across your project.")
                    })
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
                ),
            );
        }
    }
    let panel = col()
        .key("project-search")
        .role("dialog")
        .label(t!("Project search"))
        .w(crate::layout::fit(576.0))
        .h(420.0)
        .radius(16.0)
        .fill(kit.c.surface_float)
        .border(1.0, kit.c.border_muted)
        .child(input)
        .children(status.map(|s| {
            row()
                .w_full()
                .h(36.0)
                .px(12.0)
                .center_y()
                .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
                .child(
                    text(s)
                        .key("search-status")
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                )
        }))
        .child(
            col()
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(list),
        )
        .child(crate::palette::footer(
            kit,
            &[
                ("Enter", t!("Open file")),
                ("Esc", t!("Back", context = "browser navigation")),
            ],
            None,
        ));
    overlays.push(
        el().key("project-search-scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(kit.c.scrim)
            .on_press(|state: &mut AppState| state.project_search = None)
            .a11y_hidden(),
    );
    overlays.push(
        col()
            .key("project-search-layer")
            .absolute(0.0, 0.0)
            .w_full()
            .pt(crate::layout::hang(72.0))
            .items_center()
            .child(kit.elevate(panel, &kit.elevation.overlay)),
    );
}
