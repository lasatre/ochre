//! Settings > About > Open source licenses (T3's `OpenSourceLicensesPanel`): the notices of
//! what Ochre is made of. The list is generated from Cargo's registry by
//! `dev/licenses/generate.py` and ships inside the app; it also holds T3 Code's MIT notice,
//! since Ochre ports its behavior, wording and translations.

use std::sync::OnceLock;

use crate::broadcast::TextInput;
use ochre_i18n::{jsx, t};
use rune::{El, TextEdit, Tx, col, el, row, text};
use rune_kit::Kit;
use serde::Deserialize;

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::settings_view::section_card;

#[derive(Deserialize)]
struct Manifest {
    texts: Vec<String>,
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    version: String,
    license: String,
    source: String,
    texts: Vec<usize>,
}

fn manifest() -> &'static Manifest {
    static MANIFEST: OnceLock<Manifest> = OnceLock::new();
    MANIFEST.get_or_init(|| {
        serde_json::from_str(include_str!("../assets/third-party-licenses.json")).unwrap_or(
            Manifest {
                texts: Vec::new(),
                entries: Vec::new(),
            },
        )
    })
}

/// What the page remembers.
#[derive(Default)]
pub(crate) struct Licenses {
    pub(crate) open: bool,
    searching: bool,
    query: TextEdit,
    opened: Option<usize>,
}

impl AppState {
    pub(crate) fn open_licenses(&mut self) {
        self.extra.licenses = Licenses {
            open: true,
            ..Licenses::default()
        };
    }

    pub(crate) fn close_licenses(&mut self) {
        self.extra.licenses.open = false;
    }
}

/// T3's `SettingsBreadcrumb`: "Settings > Open source licenses".
pub(crate) fn breadcrumb(kit: &Kit) -> El {
    row()
        .key("settings-breadcrumb")
        .gap(6.0)
        .center_y()
        .child(text(t!("Settings")).font(kit.ty.ui).color(kit.c.text_muted))
        .child(rune::icon(&icons::CHEVRON_RIGHT, 12.0).color(kit.c.icon_faint))
        .child(
            text(t!("Open source licenses"))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
}

/// The entries whose name or license has every word of `query`.
fn filtered(query: &str) -> Vec<usize> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    manifest()
        .entries
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            let hay = format!("{} {} {}", e.name, e.version, e.license).to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .map(|(i, _)| i)
        .collect()
}

pub(crate) fn page(state: &AppState, kit: &Kit) -> El {
    let page = &state.extra.licenses;
    let total = manifest().entries.len();
    let shown = filtered(&page.query.text);
    let count = if shown.len() == total {
        t!(
            "{count, plural, one {{count} notices} other {{count} notices}}",
            count = total
        )
    } else {
        t!(
            "{filtered} of {total}",
            filtered = shown.len().to_string(),
            total = total.to_string()
        )
    };
    let search: El = if page.searching {
        TextInput::new(&page.query)
            .label(t!("Search open-source licenses"))
            .placeholder(t!("Search licenses"))
            .width(Some(176.0))
            .small()
            .search(12.0)
            .on_edit(|state: &mut AppState| &mut state.extra.licenses.query)
            .on_submit(|_: &mut AppState, _| {})
            .build(kit)
            .key("licenses-search")
    } else {
        el().key("licenses-search-open")
            .role("button")
            .label(t!("Search open-source licenses"))
            .help(t!("Search licenses"))
            .focusable(true)
            .size(tap(24.0), tap(24.0))
            .center()
            .radius(kit.radius.sm)
            .hover(kit.c.hover)
            .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                state.extra.licenses.searching = true;
                tx.focus("licenses-search", false);
            })
            .child(rune::icon(&icons::SEARCH, 13.0).color(kit.c.icon_muted))
    };
    let header = row()
        .w_full()
        .px(4.0)
        .gap(8.0)
        .center_y()
        .child(
            text(t!("Third-party notices"))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .grow(1.0),
        )
        .child(text(count).font(kit.ty.small).color(kit.c.text_muted))
        .child(search);
    let rows: Vec<El> = if shown.is_empty() {
        vec![
            col().w_full().px(16.0).py(32.0).center().child(
                text(jsx!("No licenses match that search."))
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted),
            ),
        ]
    } else {
        shown
            .into_iter()
            .map(|index| notice_row(page.opened == Some(index), index, kit))
            .collect()
    };
    col()
        .w_full()
        .gap(8.0)
        .child(header)
        .child(section_card(kit, rows))
}

fn notice_row(open: bool, index: usize, kit: &Kit) -> El {
    let manifest = manifest();
    let entry = &manifest.entries[index];
    let source = entry.source.clone();
    let mut head = row()
        .w_full()
        .min_h(36.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .child(
            row()
                .key(format!("license-{index}"))
                .role("button")
                .label(format!("{} {}", entry.name, entry.version))
                .focusable(true)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .min_h(tap(36.0))
                .gap(8.0)
                .center_y()
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| {
                    let page = &mut state.extra.licenses;
                    page.opened = if open { None } else { Some(index) };
                })
                .child(
                    rune::icon(
                        if open {
                            &icons::CHEVRON_DOWN
                        } else {
                            &icons::CHEVRON_RIGHT
                        },
                        13.0,
                    )
                    .color(kit.c.icon_muted),
                )
                .child(
                    row()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(8.0)
                        .child(
                            text(entry.name.clone())
                                .font(kit.ty.ui_medium)
                                .color(kit.c.text_base)
                                .truncate(),
                        )
                        .children((!entry.version.is_empty()).then(|| {
                            text(entry.version.clone())
                                .font(kit.ty.mono)
                                .color(kit.c.text_muted)
                        })),
                )
                .child(
                    text(entry.license.clone())
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .truncate()
                        .max_w(220.0),
                ),
        );
    if !source.is_empty() {
        head = head.child(
            el().key(format!("license-source-{index}"))
                .role("button")
                .label(t!(
                    "View project source for {name}",
                    name = entry.name.as_str()
                ))
                .help(t!("Project source"))
                .focusable(true)
                .size(tap(24.0), tap(24.0))
                .center()
                .radius(kit.radius.sm)
                .hover(kit.c.hover)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    state.open_link(&source, true, tx);
                })
                .child(rune::icon(&icons::EXTERNAL_LINK, 12.0).color(kit.c.icon_muted)),
        );
    }
    let mut item = col().w_full().child(head);
    if open {
        let body = if entry.texts.is_empty() {
            t!(
                "This package ships no license file. Its manifest declares {license}.",
                license = entry.license.as_str()
            )
        } else {
            entry
                .texts
                .iter()
                .filter_map(|i| manifest.texts.get(*i).map(String::as_str))
                .collect::<Vec<_>>()
                .join("\n\n---\n\n")
        };
        item = item.child(
            col().w_full().px(36.0).pt(4.0).pb(16.0).child(
                text(body)
                    .font(kit.ty.mono)
                    .color(kit.c.text_base.alpha(0.8))
                    .wrap(),
            ),
        );
    }
    item
}
