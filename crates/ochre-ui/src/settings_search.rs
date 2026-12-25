//! T3's Settings search (`settingsSearch.ts`, `SettingsSidebarNav`): every setting is findable
//! from a box at the top of the Settings sidebar and from the command palette. Ochre builds its
//! index from the pages themselves: each row made by `settings_row` / `plain_row` reports its
//! title and description while the index is built, so a new setting is searchable with no list
//! to keep in step.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::broadcast::TextInput;
use ochre_i18n::t;
use rune::{Color, El, Key, TextEdit, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::settings_view::{PAGES, page_label};

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub(crate) page: usize,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) section: String,
}

const INPUT: &str = "settings-search";

#[derive(Default)]
pub(crate) struct SettingsSearch {
    pub(crate) edit: TextEdit,
    pub(crate) active: usize,
}

thread_local! {
    static COLLECT: RefCell<Option<Vec<Entry>>> = const { RefCell::new(None) };
    static CLAIMED: Cell<usize> = const { Cell::new(0) };
    static PAGE: Cell<usize> = const { Cell::new(0) };
    static CACHE: RefCell<Option<(String, Rc<Vec<Entry>>)>> = const { RefCell::new(None) };
}

/// The key a setting's row carries, to scroll it into view.
pub(crate) fn row_key(title: &str) -> String {
    format!("setting:{title}")
}

pub(crate) fn record(title: &str, description: Option<&str>) {
    COLLECT.with(|c| {
        if let Some(list) = c.borrow_mut().as_mut() {
            let page = PAGE.get();
            if title.is_empty() || list.iter().any(|e| e.page == page && e.title == title) {
                return;
            }
            list.push(Entry {
                page,
                title: title.to_owned(),
                description: description.unwrap_or_default().to_owned(),
                section: String::new(),
            });
        }
    });
}

/// A section card was built: the rows made since the last one belong to it.
pub(crate) fn claim(section: &str) {
    COLLECT.with(|c| {
        if let Some(list) = c.borrow_mut().as_mut() {
            for entry in list.iter_mut().skip(CLAIMED.get()) {
                if entry.section.is_empty() {
                    entry.section = section.to_owned();
                }
            }
            CLAIMED.set(list.len());
        }
    });
}

fn build(state: &AppState) -> Vec<Entry> {
    let kit = crate::theme::look(&state.settings.appearance, false)
        .kit
        .clone();
    COLLECT.with(|c| *c.borrow_mut() = Some(Vec::new()));
    CLAIMED.set(0);
    for (index, page) in PAGES.iter().enumerate() {
        if matches!(*page, "Keybindings" | "Archive")
            || (*page == "Secrets" && !ochre_wire::secret_providers::feature_enabled())
        {
            continue;
        }
        PAGE.set(index);
        crate::settings_view::build_page_rows(state, &kit, page);
        let label = page_label(page);
        COLLECT.with(|c| {
            if let Some(list) = c.borrow_mut().as_mut() {
                for entry in list.iter_mut().skip(CLAIMED.get()) {
                    if entry.section.is_empty() {
                        entry.section = label.clone();
                    }
                }
                CLAIMED.set(list.len());
            }
        });
    }
    COLLECT.with(|c| c.borrow_mut().take()).unwrap_or_default()
}

/// Every setting, built once for the language in use and the programs "Open in" lists.
pub(crate) fn index(state: &AppState) -> Rc<Vec<Entry>> {
    let mut key = state.settings.language.clone();
    for program in &state.extra.editors.editors {
        key.push('\n');
        key.push_str(&program.label);
    }
    if let Some(found) = CACHE.with(|c| {
        c.borrow()
            .as_ref()
            .filter(|(k, _)| *k == key)
            .map(|(_, i)| i.clone())
    }) {
        return found;
    }
    let built = Rc::new(build(state));
    CACHE.with(|c| *c.borrow_mut() = Some((key, built.clone())));
    built
}

/// How well `entry` answers `query`: every word must appear in its title, description, section
/// or page (lower rank is better; `None` is no match).
fn rank(entry: &Entry, words: &[String], whole: &str) -> Option<u8> {
    let title = ochre_wire::search_fold::fold_search(&entry.title);
    let rest = ochre_wire::search_fold::fold_search(&format!(
        "{} {} {}",
        entry.description,
        entry.section,
        page_label(PAGES[entry.page])
    ));
    if !words
        .iter()
        .all(|w| title.contains(w.as_str()) || rest.contains(w.as_str()))
    {
        return None;
    }
    Some(if title.starts_with(whole) {
        0
    } else if title.contains(whole) {
        1
    } else if words.iter().all(|w| title.contains(w.as_str())) {
        2
    } else {
        3
    })
}

/// The settings that match `query`, best first.
pub(crate) fn search(state: &AppState, query: &str) -> Vec<Entry> {
    let whole = ochre_wire::search_fold::fold_search(query.trim());
    let words: Vec<String> = whole.split_whitespace().map(str::to_owned).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(u8, Entry)> = index(state)
        .iter()
        .filter_map(|e| rank(e, &words, &whole).map(|r| (r, e.clone())))
        .collect();
    found.sort_by_key(|(r, _)| *r);
    found.into_iter().map(|(_, e)| e).collect()
}

impl AppState {
    /// Goes to a setting: its page, scrolled to its row.
    pub(crate) fn open_setting(&mut self, entry: &Entry) {
        self.open_settings();
        self.select_settings_page(entry.page);
        self.extra.setting_scroll = Some(row_key(&entry.title));
    }

    /// Applies a pending scroll to a setting once its page is on screen.
    pub(crate) fn setting_scroll_tick(&mut self, tx: &mut Tx) -> bool {
        let Some(key) = self.extra.setting_scroll.take() else {
            return false;
        };
        if !self.settings_open {
            return false;
        }
        tx.scroll_into_view(key);
        true
    }

    /// T3's `/` in Settings: to its search, while nothing takes the key.
    pub(crate) fn settings_search_opens(&self, event: &rune::KeyEvent, tx: &mut Tx) -> bool {
        let free = tx
            .focused()
            .is_none_or(|key| key.starts_with("settings-nav-") || key == crate::page_popup::KEY);
        let slash = matches!(&event.key, Key::Text(text) if text == "/")
            && !(event.mods.ctrl || event.mods.cmd || event.mods.alt);
        let opens = self.settings_open && !self.palette_open && free && slash;
        if opens {
            self.focus_settings_search(tx);
        }
        opens
    }

    pub(crate) fn focus_settings_search(&self, tx: &mut Tx) {
        tx.focus(INPUT, false);
        tx.select_all_text(INPUT);
    }

    fn settings_search_key(&mut self, event: &rune::KeyEvent) -> bool {
        let found = search(self, &self.extra.settings_search.edit.text.clone());
        let n = found.len();
        match event.key {
            // An empty search leaves it to the popup.
            Key::Escape if !self.extra.settings_search.edit.text.is_empty() => {
                self.extra.settings_search = SettingsSearch::default();
                true
            }
            Key::Down if n > 0 => {
                let s = &mut self.extra.settings_search;
                s.active = (s.active + 1) % n;
                true
            }
            Key::Up if n > 0 => {
                let s = &mut self.extra.settings_search;
                s.active = (s.active + n - 1) % n;
                true
            }
            Key::Enter => {
                if let Some(entry) = found.get(self.extra.settings_search.active).cloned() {
                    self.extra.settings_search = SettingsSearch::default();
                    self.open_setting(&entry);
                }
                true
            }
            _ => false,
        }
    }
}

/// The search row at the top of the Settings sidebar. T3 gives it no box, only the magnifier, the
/// key that opens it and the hover of the rows below it.
pub(crate) fn input(state: &AppState, kit: &Kit) -> El {
    let s = &state.extra.settings_search;
    let side = crate::theme::look(&state.settings.appearance, kit.dark).side;
    let mut own = kit.clone();
    own.ty.ui_compact = kit.ty.ui_medium;
    let field = TextInput::new(&s.edit)
        .label(t!("Search settings"))
        .placeholder(t!("Search", context = "search field placeholder"))
        .plain()
        .width(None)
        .on_edit(|state: &mut AppState| &mut state.extra.settings_search.edit)
        .on_change(|state: &mut AppState, _| state.extra.settings_search.active = 0)
        .on_key(|state: &mut AppState, event, _| state.settings_search_key(event))
        .build(&own)
        .key(INPUT)
        .ml(-crate::fields::PLAIN_PAD);
    let end = if s.edit.text.trim().is_empty() {
        crate::model_picker::kbd(kit, "/").a11y_hidden()
    } else {
        el().key("settings-search-clear")
            .role("button")
            .label(t!("Clear settings search"))
            .help(t!("Clear settings search"))
            .focusable(true)
            .size(tap(20.0), tap(20.0))
            .center()
            .radius(kit.radius.sm)
            .hover_fill(kit.c.hover)
            .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                state.extra.settings_search = SettingsSearch::default();
                tx.focus(INPUT, false);
            })
            .child(crate::view::glyph(&icons::CLOSE, 12.0, kit.c.icon_muted))
    };
    row()
        .key("settings-search-row")
        .w_full()
        .h(tap(32.0))
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(kit.radius.md)
        .fill(Color::TRANSPARENT)
        .hover_fill(side.row_hover)
        .on_press_tx(|_: &mut AppState, tx: &mut Tx| tx.focus(INPUT, false))
        .child(crate::view::glyph(
            &icons::SEARCH,
            16.0,
            side.muted.alpha(0.8 * side.muted.a),
        ))
        .child(col().grow(1.0).shrink().min_w(0.0).child(field))
        .child(end)
}

/// The results list that replaces the page list while searching.
pub(crate) fn results(state: &AppState, kit: &Kit) -> El {
    let s = &state.extra.settings_search;
    let found = search(state, &s.edit.text);
    let side = crate::theme::look(&state.settings.appearance, kit.dark).side;
    let mut list = col().w_full().gap(2.0);
    if found.is_empty() {
        return list.child(
            row()
                .role("status")
                .w_full()
                .px(8.0)
                .py(24.0)
                .center()
                .child(
                    text(t!("No settings found"))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                ),
        );
    }
    for (i, entry) in found.iter().take(40).enumerate() {
        let on = i == s.active.min(found.len() - 1);
        let e = entry.clone();
        list = list.child(
            col()
                .key(format!("settings-result-{i}"))
                .role("button")
                .label(entry.title.clone())
                .focusable(true)
                .w_full()
                .px(10.0)
                .py(5.0)
                .radius(kit.radius.lg)
                .fill(if on {
                    side.row_selected
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(if on {
                    side.row_selected
                } else {
                    side.row_hover
                })
                .on_press(move |state: &mut AppState| {
                    state.extra.settings_search = SettingsSearch::default();
                    state.open_setting(&e);
                })
                .child(
                    text(entry.title.clone())
                        .font(kit.ty.ui)
                        .color(kit.c.text_base)
                        .wrap(),
                )
                .child(
                    text(where_label(entry))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .truncate(),
                ),
        );
    }
    list
}

/// "Page · Section", or just the page when the section is the page itself.
pub(crate) fn where_label(entry: &Entry) -> String {
    let page = page_label(PAGES[entry.page]);
    if entry.section == page || entry.section.is_empty() {
        page
    } else {
        format!("{page} · {}", entry.section)
    }
}

#[cfg(test)]
mod tests {
    use ochre_engine::{Config, Ochre};

    use crate::app::AppState;

    #[test]
    fn every_page_reports_its_settings_and_a_search_finds_one_by_its_description() {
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
        let state = AppState::over_engine(ochre, rt.clone());
        let index = super::index(&state);
        assert!(index.len() >= 80, "found only {}", index.len());
        let found = super::search(&state, "wrap");
        assert_eq!(found.first().map(|e| e.title.as_str()), Some("Word wrap"));
        assert!(super::search(&state, "zzzzqqq").is_empty());
        assert!(found.iter().all(|e| !e.section.is_empty()));
    }
}
