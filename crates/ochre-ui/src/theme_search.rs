//! T3's `ThemeSearchSection`: the community theme search at the top of "Add a theme". It asks
//! Open VSX (the address in `OCHRE_OPEN_VSX_URL` for tests), waits 350 ms after the last
//! keystroke, and installs or updates a result as a collection.

use std::collections::HashMap;

use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use ochre_i18n::{jsx, t};
use ochre_wire::themes::Installed;
use ochre_wire::themes::openvsx::{Extension, Sort};
use rune::{El, Pixels, SurfaceFit, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;

/// T3's typing debounce.
const DEBOUNCE_SECS: f64 = 0.35;
const SUGGESTED: [&str; 4] = ["Dracula", "Catppuccin", "Nord", "Tokyo Night"];

#[derive(Default)]
pub(crate) struct ThemeSearch {
    pub(crate) query: TextEdit,
    sort: Sort,
    results: Option<Vec<Extension>>,
    error: Option<String>,
    searching: bool,
    /// The search whose answer is wanted; older answers are dropped.
    seq: u64,
    /// When the typed text is searched, unless typed over again.
    due: Option<f64>,
    /// The extension being installed.
    installing: Option<String>,
    /// An installed extension waiting for "Update theme".
    pending_update: Option<Extension>,
    icons: HashMap<String, Pixels>,
}

fn sort_name(sort: Sort) -> String {
    match sort {
        Sort::DownloadCount => t!("Most downloaded"),
        Sort::Rating => t!("Best rated"),
        Sort::Timestamp => t!("Newest"),
        Sort::Relevance => t!("Most relevant"),
    }
}

fn sort_id(sort: Sort) -> &'static str {
    match sort {
        Sort::DownloadCount => "downloadCount",
        Sort::Rating => "rating",
        Sort::Timestamp => "timestamp",
        Sort::Relevance => "relevance",
    }
}

fn sort_of(id: &str) -> Option<Sort> {
    [
        Sort::DownloadCount,
        Sort::Rating,
        Sort::Timestamp,
        Sort::Relevance,
    ]
    .into_iter()
    .find(|s| sort_id(*s) == id)
}

/// Downloads of a card, compact as `Intl` does ("1.5K").
fn compact(count: u64) -> String {
    match count {
        n if n >= 1_000_000 => format!("{}M", trimmed(n as f64 / 1_000_000.0)),
        n if n >= 1_000 => format!("{}K", trimmed(n as f64 / 1_000.0)),
        n => n.to_string(),
    }
}

fn trimmed(value: f64) -> String {
    let fixed = format!("{value:.1}");
    fixed
        .strip_suffix(".0")
        .map_or(fixed.clone(), str::to_owned)
}

impl AppState {
    fn search_mut(&mut self) -> Option<&mut ThemeSearch> {
        self.theme_import.as_mut().map(|d| &mut d.search)
    }

    /// The query changed: search after the typing pauses, or forget the results when it is empty.
    pub(crate) fn theme_search_typed(&mut self) {
        let clock = self.clock;
        let Some(search) = self.search_mut() else {
            return;
        };
        if search.installing.is_some() {
            return;
        }
        if search.query.text.trim().is_empty() {
            search.seq += 1;
            search.due = None;
            search.results = None;
            search.error = None;
            search.searching = false;
        } else {
            search.due = Some(clock + DEBOUNCE_SECS);
        }
    }

    /// Searches now (Enter, a suggestion, a new sort).
    pub(crate) fn theme_search_now(&mut self) {
        let Some(search) = self.search_mut() else {
            return;
        };
        let query = search.query.text.trim().to_owned();
        if query.is_empty() || search.installing.is_some() {
            return;
        }
        search.due = None;
        search.seq += 1;
        search.searching = true;
        search.error = None;
        let (seq, sort) = (search.seq, search.sort);
        let client = self.client.here().clone();
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::ThemeSearchMethod>(ochre_wire::themes::ThemeSearch {
                    query,
                    sort,
                })
                .await
                .map_err(|e| e.message());
            Incoming::ThemeSearched { seq, result }
        });
    }

    /// Runs a search whose debounce has passed; returns whether it did.
    pub(crate) fn theme_search_tick(&mut self, tx: &mut Tx) -> bool {
        let clock = self.clock;
        let Some(due) = self.search_mut().and_then(|s| s.due) else {
            return false;
        };
        if clock >= due {
            self.theme_search_now();
            true
        } else {
            tx.wake_at(due);
            false
        }
    }

    pub(crate) fn theme_searched(&mut self, seq: u64, result: Result<Vec<Extension>, String>) {
        let client = self.client.here().clone();
        let Some(search) = self.search_mut() else {
            return;
        };
        if search.seq != seq {
            return;
        }
        search.searching = false;
        match result {
            Ok(found) => {
                for e in &found {
                    if let Some(url) = &e.icon_url
                        && !search.icons.contains_key(url)
                    {
                        let pixels = Pixels::new();
                        search.icons.insert(url.clone(), pixels.clone());
                        fetch_icon(client.clone(), url.clone(), pixels);
                    }
                }
                search.results = Some(found);
            }
            Err(error) => {
                search.results = None;
                search.error = Some(error);
            }
        }
    }

    /// "Install" or "Update"; an installed extension asks first unless `confirmed`.
    pub(crate) fn theme_install(&mut self, extension: Extension, confirmed: bool) {
        let installed = self.client.custom_themes().iter().any(|t| {
            t.collection
                .as_ref()
                .is_some_and(|c| c.id == extension.collection_id)
        });
        let Some(search) = self.search_mut() else {
            return;
        };
        if search.installing.is_some() {
            return;
        }
        if installed && !confirmed {
            search.pending_update = Some(extension);
            return;
        }
        search.pending_update = None;
        search.error = None;
        search.installing = Some(extension.id.clone());
        search.due = None;
        let client = self.client.here().clone();
        self.spawn_message(async move {
            let result = client
                .call::<ochre_wire::method::ThemeOpenVsxInstall>(extension)
                .await
                .map_err(|e| e.message());
            client.refresh().await;
            Incoming::ThemeInstalled(Box::new(result))
        });
    }

    pub(crate) fn theme_installed(&mut self, result: Result<Installed, String>) {
        match result {
            Ok(done) => {
                self.theme_import = None;
                let (added, updated) = if done.updated {
                    (vec![], done.themes)
                } else {
                    (done.themes, vec![])
                };
                self.announce_import(added, updated);
            }
            Err(error) => {
                if let Some(search) = self.search_mut() {
                    search.installing = None;
                    search.error = Some(error);
                }
            }
        }
    }
}

/// Fetches an extension's icon into `pixels` off the UI thread; a card without one keeps its glyph.
fn fetch_icon(client: ochre_client::Client, url: String, pixels: Pixels) {
    let reader = client.clone();
    client.spawn(async move {
        let icon = reader
            .call::<ochre_wire::method::ThemeIcon>(ochre_wire::IdParams { id: url })
            .await
            .ok()
            .and_then(|icon| icon.bytes);
        if let Some(bytes) = icon
            && let Ok(image) = crate::media_cache::load_picture(&bytes)
        {
            let rgba = image.thumbnail(96, 96).to_rgba8();
            pixels.set(rgba.width(), rgba.height(), rgba.into_raw());
        }
    });
}

fn card(state: &AppState, search: &ThemeSearch, e: &Extension, kit: &Kit) -> El {
    let installed = state.client.custom_themes().iter().any(|t| {
        t.collection
            .as_ref()
            .is_some_and(|c| c.id == e.collection_id)
    });
    let busy = search.installing.is_some();
    let this = search.installing.as_deref() == Some(e.id.as_str());
    let action = if installed {
        t!("Update")
    } else {
        t!("Install")
    };
    let label = match (installed, this) {
        (true, true) => t!("Updating {name}", name = e.name.as_str()),
        (true, false) => t!("Update {name}", name = e.name.as_str()),
        (false, true) => t!("Installing {name}", name = e.name.as_str()),
        (false, false) => t!("Install {name}", name = e.name.as_str()),
    };
    let shown = match (installed, this) {
        (true, true) => t!("Updating..."),
        (false, true) => t!("Installing..."),
        _ => action,
    };
    let icon = search
        .icons
        .get(e.icon_url.as_deref().unwrap_or(""))
        .filter(|p| p.size().0 > 0)
        .map(|pixels| {
            el().size(40.0, 40.0)
                .radius(8.0)
                .pixels_fit(pixels, SurfaceFit::Fill)
        })
        .unwrap_or_else(|| {
            el().size(40.0, 40.0)
                .center()
                .radius(8.0)
                .fill(kit.c.layer_02)
                .child(glyph(&icons::PALETTE, 16.0, kit.c.icon_muted))
        });
    let downloads = t!(
        "{count, plural, one {{formatted} download} other {{formatted} downloads}}",
        count = e.download_count as i64,
        formatted = compact(e.download_count)
    );
    let ext = e.clone();
    let source = e.source_url.clone().map(|url| {
        let name = e.name.clone();
        el().key(format!("theme-search-source-{}", e.id))
            .role("button")
            .label(t!("View source for {name}", name = name.as_str()))
            .help(url.clone())
            .focusable(true)
            .size(tap(24.0), tap(24.0))
            .center()
            .radius(kit.radius.md)
            .hover(kit.c.hover)
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| state.open_link(&url, true, tx))
            .child(glyph(&icons::EXTERNAL_LINK, 14.0, kit.c.icon_muted))
    });
    let mut button = Button::new(shown)
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Outline)
        .icon(if installed {
            &icons::REFRESH
        } else {
            &icons::PLUS
        });
    if !busy {
        button =
            button.on_press(move |state: &mut AppState| state.theme_install(ext.clone(), false));
    }
    col()
        .key(format!("theme-search-card-{}", e.id))
        .w(0.0)
        .grow(1.0)
        .min_w(240.0)
        .padding(12.0)
        .gap(10.0)
        .radius(kit.radius.lg)
        .border(1.0, kit.c.border_muted)
        .child(
            row().w_full().gap(12.0).child(icon).child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        text(e.name.clone())
                            .font(kit.ty.ui_medium)
                            .color(kit.c.text_base)
                            .truncate(),
                    )
                    .child(
                        text(format!("{} \u{b7} {downloads}", e.publisher))
                            .font(kit.ty.small)
                            .color(kit.c.text_muted)
                            .truncate(),
                    ),
            ),
        )
        .child(
            text(if e.description.is_empty() {
                t!("A community color theme for your editor.")
            } else {
                e.description.clone()
            })
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .wrap()
            .max_lines(2),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .child(row().children(source))
                .child(el().grow(1.0))
                .child(
                    button
                        .disabled(busy && !this)
                        .build(kit)
                        .key(format!("theme-search-install-{}", e.id))
                        .label(label),
                ),
        )
}

/// The search block above the file import.
pub(crate) fn section(state: &AppState, search: &ThemeSearch, kit: &Kit) -> El {
    let mut out = col()
        .w_full()
        .gap(12.0)
        .child(
            col()
                .gap(2.0)
                .child(
                    text(jsx!("Search community themes"))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base),
                )
                .child(
                    text(jsx!("Find open-source themes from Open VSX."))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                ),
        )
        .child(
            TextInput::new(&search.query)
                .label(t!("Search Open VSX themes"))
                .placeholder(t!("Search themes..."))
                .width(None)
                .height(crate::layout::tap(36.0))
                .search(16.0)
                .on_edit(|state: &mut AppState| {
                    &mut state.theme_import.get_or_insert_default().search.query
                })
                .on_change(|state: &mut AppState, _| state.theme_search_typed())
                .on_submit(|state: &mut AppState, _| state.theme_search_now())
                .build(kit)
                .key("theme-search-input"),
        );
    if !search.searching || search.results.is_some() {
        let mut line = row().w_full().gap(6.0).center_y().flex_wrap().child(
            text(jsx!("Popular"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        );
        for suggestion in SUGGESTED {
            line = line.child(
                Button::new(suggestion)
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |state: &mut AppState| {
                        if let Some(s) = state.search_mut() {
                            s.query.replace_text(suggestion);
                        }
                        state.theme_search_now();
                    })
                    .disabled(search.installing.is_some())
                    .build(kit)
                    .key(format!("theme-search-suggest-{suggestion}")),
            );
        }
        if search.results.as_ref().is_some_and(|r| !r.is_empty()) {
            line = line.child(el().grow(1.0)).child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(jsx!("Sort"))
                            .font(kit.ty.small)
                            .color(kit.c.text_muted),
                    )
                    .child(crate::settings_view::menu_select(
                        kit,
                        "theme-search-sort",
                        &t!("Sort themes"),
                        &[
                            (
                                sort_id(Sort::DownloadCount),
                                &sort_name(Sort::DownloadCount),
                            ),
                            (sort_id(Sort::Rating), &sort_name(Sort::Rating)),
                            (sort_id(Sort::Timestamp), &sort_name(Sort::Timestamp)),
                            (sort_id(Sort::Relevance), &sort_name(Sort::Relevance)),
                        ],
                        sort_id(search.sort),
                        |state, id| {
                            if let Some(sort) = sort_of(id)
                                && let Some(s) = state.search_mut()
                            {
                                s.sort = sort;
                                state.theme_search_now();
                            }
                        },
                    )),
            );
        }
        out = out.child(line);
    }
    if let Some(error) = &search.error {
        out = out.child(
            text(error.clone())
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap()
                .role("alert"),
        );
    }
    if search.searching && search.results.is_none() {
        out = out.child(
            row().w_full().h(64.0).center().child(
                text(t!("Searching themes..."))
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted),
            ),
        );
    }
    if let Some(results) = &search.results {
        if results.is_empty() {
            out = out.child(
                col()
                    .w_full()
                    .h(120.0)
                    .center()
                    .gap(4.0)
                    .radius(kit.radius.lg)
                    .border(1.0, kit.c.border_muted)
                    .border_dash(4.0, 3.0)
                    .child(
                        text(jsx!("No supported open-source themes found"))
                            .font(kit.ty.ui_medium)
                            .color(kit.c.text_base),
                    )
                    .child(
                        text(jsx!("Try a broader search."))
                            .font(kit.ty.small)
                            .color(kit.c.text_muted),
                    ),
            );
        } else {
            let mut list = col().w_full().gap(8.0);
            for pair in results.chunks(2) {
                let mut line = row().w_full().gap(8.0);
                for e in pair {
                    line = line.child(card(state, search, e, kit));
                }
                if pair.len() == 1 {
                    line = line.child(el().w(0.0).grow(1.0).min_w(240.0));
                }
                list = list.child(line);
            }
            out = out.child(
                col()
                    .key("theme-search-results")
                    .w_full()
                    .max_h(300.0)
                    .scroll(rune::ScrollSpec::default())
                    .child(list),
            );
        }
    }
    out
}

/// "Update “{name}”?" for an installed extension.
pub(crate) fn update_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(search) = state.theme_import.as_ref().map(|d| &d.search) else {
        return;
    };
    let Some(extension) = search.pending_update.clone() else {
        return;
    };
    let name = extension.name.clone();
    let close = |state: &mut AppState| {
        if let Some(s) = state.search_mut() {
            s.pending_update = None;
        }
    };
    let body = col()
        .w_full()
        .padding(16.0)
        .gap(14.0)
        .child(
            text(jsx!(
                "This replaces its installed variants, including any local edits. Variants no longer in the extension will be removed."
            ))
            .font(kit.ty.ui)
            .color(kit.c.text_muted)
            .wrap(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(
                    Button::new(t!("Cancel"))
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Outline)
                        .on_press(close)
                        .build(kit)
                        .key("theme-search-update-cancel"),
                )
                .child(
                    Button::new(jsx!("Update theme"))
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Submit)
                        .on_press(move |state: &mut AppState| {
                            state.theme_install(extension.clone(), true)
                        })
                        .build(kit)
                        .key("theme-search-update-confirm"),
                ),
        );
    Dialog::new(
        "theme-search-update",
        t!("Update \u{201c}{name}\u{201d}?", name = name.as_str()),
    )
    .width(440.0)
    .fit()
    .open(true)
    .on_close(close)
    .child(body)
    .build(kit, overlays);
}
