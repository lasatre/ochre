//! T3's browser profiles in the window: Settings > Browser > "Browser profiles"
//! (`IntegrationsSettings.tsx`, `BrowserProfilesSetting`), the profile a tab runs in, and the
//! profile menus. Profile logic is `ochre_wire::browser_profile`.
//!
//! Not ported: "Import from" (cookies from other browsers) and passkeys, which T3 builds for its
//! desktop app alone.

use std::collections::HashMap;
use std::rc::Rc;

use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use ochre_i18n::{jsx, t};
use ochre_webview::{View, ViewSpec};
use ochre_wire::browser_profile::BrowserProfile;
use ochre_wire::browser_profile::{self};
use ochre_wire::preview::PreviewTab;
use rune::{El, PopupItem, PopupMenu, TextEdit, Tx, col, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit};

use crate::app::{AppState, Incoming};
use crate::app_menu::Look as _;
use crate::icons;

/// What the profile rows and dialogs of Settings hold between frames.
#[derive(Default)]
pub(crate) struct ProfilesUi {
    /// One name field per listed profile.
    pub(crate) names: HashMap<String, TextEdit>,
    /// The profile the "Remove" dialog asks about.
    pub(crate) pending_removal: Option<BrowserProfile>,
    /// Removed profiles whose folder waits for their last open tab to close.
    pub(crate) orphans: std::collections::HashSet<String>,
}

impl AppState {
    /// Every profile, the built-ins first.
    pub(crate) fn browser_profiles(&self) -> Vec<BrowserProfile> {
        self.settings.browser.all_profiles()
    }

    /// The profile a tab runs in; "Default" when its profile is gone.
    pub(crate) fn tab_profile(&self, tab: &PreviewTab) -> BrowserProfile {
        let profiles = self.browser_profiles();
        browser_profile::find(&profiles, &tab.profile_id)
            .or_else(|| browser_profile::find(&profiles, browser_profile::DEFAULT_ID))
            .cloned()
            .unwrap_or_else(|| browser_profile::built_in()[0].clone())
    }

    /// Whether what a tab shows is kept in "Recently used" (never for Incognito, as T3).
    pub(crate) fn tab_keeps_history(&self, tab: &str) -> bool {
        self.browser
            .tab(tab)
            .is_none_or(|t| t.profile_id != browser_profile::INCOGNITO_ID)
    }

    /// The listed profiles (Incognito keeps nothing, so it has no row).
    fn listed_profiles(&self) -> Vec<BrowserProfile> {
        self.browser_profiles()
            .into_iter()
            .filter(|p| !p.incognito())
            .collect()
    }

    /// Makes the name fields match the saved profiles.
    pub(crate) fn sync_profile_names(&mut self) {
        let listed = self.listed_profiles();
        let names = &mut self.browser.tools.profiles.names;
        names.retain(|id, _| listed.iter().any(|p| &p.id == id));
        for profile in &listed {
            let edit = names
                .entry(profile.id.clone())
                .or_insert_with(|| crate::app::seeded_edit(Some(&profile.name)));
            if edit.text != profile.name {
                edit.replace_text(&profile.name);
            }
        }
    }

    fn change_profiles(&mut self, change: impl FnOnce(&mut ochre_wire::settings::BrowserSettings)) {
        change(&mut self.settings.browser);
        self.save_settings();
        self.sync_profile_names();
    }

    /// "Blank profile": a new profile with a free name. Returns it (none at the limit).
    pub(crate) fn profile_add(&mut self) -> Option<BrowserProfile> {
        let profile = browser_profile::create_with_id(
            &self.settings.browser.profiles,
            &t!("New profile"),
            format!("profile-{}", uuid::Uuid::new_v4()),
        )?;
        let added = profile.clone();
        self.change_profiles(|b| b.profiles.push(profile));
        Some(added)
    }

    pub(crate) fn profile_rename(&mut self, id: &str) {
        let Some(typed) = self
            .browser
            .tools
            .profiles
            .names
            .get(id)
            .map(|e| e.text.clone())
        else {
            return;
        };
        let name: String = typed
            .trim()
            .chars()
            .take(browser_profile::NAME_MAX_LENGTH)
            .collect();
        if name.is_empty() {
            self.sync_profile_names();
            return;
        }
        self.change_profiles(|b| {
            if let Some(p) = b.profiles.iter_mut().find(|p| p.id == id) {
                p.name = name;
            }
        });
    }

    pub(crate) fn profile_set_default(&mut self, id: &str) {
        let id = id.to_owned();
        self.change_profiles(|b| b.default_profile_id = id);
    }

    /// "Clear cookies and cache" of a profile, in a page that uses it, or in a hidden one made
    /// for the purpose when none is open.
    pub(crate) fn profile_clear_data(&mut self, id: &str) {
        let name = self
            .browser_profiles()
            .into_iter()
            .find(|p| p.id == id)
            .map_or_else(String::new, |p| p.name);
        let live = self
            .client
            .preview_tabs_in_profile(id)
            .into_iter()
            .find_map(|t| self.browser.pages.get(&t.tab_id).map(|p| (t.tab_id, p)));
        if let Some((_, page)) = live {
            page.view().clear_cookies();
            page.view().clear_cache();
        } else if self.platform.is_dir(&self.profile_dir(id))
            && let Err(error) = self.clear_with_hidden_page(id)
        {
            self.toast(
                t!("Could not clear {name}''s data", name = name),
                Some(error),
                true,
                ochre_wire::source_control::Cta::None,
            );
            return;
        }
        self.toast(
            t!("Cleared {name}''s cookies and cache", name = name),
            None,
            false,
            ochre_wire::source_control::Cta::None,
        );
    }

    fn profile_dir(&self, id: &str) -> std::path::PathBuf {
        ochre_wire::browser_profile::data_dir(&self.platform.data_dir().join("browser"), id)
    }

    /// Opens the profile in a page nobody sees, clears it and closes the page once the
    /// browser has answered.
    fn clear_with_hidden_page(&mut self, id: &str) -> Result<(), String> {
        let spec = self.profile_view_spec(id, "", None);
        let factory = self
            .browser_factory()
            .ok_or_else(|| t!("The browser is not available in this build."))?;
        let sink: ochre_webview::EventSink = Rc::new(|_| {});
        let view: Rc<Box<dyn View>> = Rc::new(factory.create(spec, sink)?);
        let (first, second) = (view.clone(), view.clone());
        view.cdp_send(
            "Network.clearBrowserCookies",
            serde_json::json!({}),
            None,
            Box::new(move |_| {
                first.cdp_send(
                    "Network.clearBrowserCache",
                    serde_json::json!({}),
                    None,
                    // The view lives until the browser has answered the second call.
                    Box::new(move |_| drop(second)),
                );
            }),
        );
        Ok(())
    }

    /// What a view of this profile starts with.
    pub(crate) fn profile_view_spec(&self, id: &str, tab: &str, url: Option<&str>) -> ViewSpec {
        let profiles = self.browser_profiles();
        let profile = browser_profile::find(&profiles, id)
            .or_else(|| browser_profile::find(&profiles, browser_profile::DEFAULT_ID));
        let id = profile.map_or(browser_profile::DEFAULT_ID, |p| p.id.as_str());
        ViewSpec {
            tab_id: tab.to_owned(),
            url: url.map(str::to_owned),
            zoom: 1.0,
            data_dir: Some(self.profile_dir(id)),
            incognito: profile.is_some_and(BrowserProfile::incognito),
            ..ViewSpec::default()
        }
    }

    /// Removes the profile the dialog asked about: its open tabs close, its data is deleted and
    /// it leaves the list.
    pub(crate) fn profile_remove_confirmed(&mut self) {
        let Some(profile) = self.browser.tools.profiles.pending_removal.take() else {
            return;
        };
        if browser_profile::is_built_in(&profile.id) {
            return;
        }
        // T3 leaves the profile's open tabs running (they fall back to "Default" in the list);
        // their cookies are cleared now and the folder goes once the last of them closes.
        let in_use = !self.client.preview_tabs_in_profile(&profile.id).is_empty();
        if in_use {
            self.profile_clear_data(&profile.id);
            self.browser
                .tools
                .profiles
                .orphans
                .insert(profile.id.clone());
        }
        let (id, name) = (profile.id.clone(), profile.name);
        self.change_profiles(|b| {
            b.profiles.retain(|p| p.id != id);
            if b.default_profile_id == id {
                b.default_profile_id = browser_profile::DEFAULT_ID.to_owned();
            }
        });
        if in_use {
            return;
        }
        let dir = self.profile_dir(&id);
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        browser_profile::delete_data(dir, move |ok| {
            if !ok && sender.send(Incoming::ProfileDataKept(name)).is_ok() {
                wake();
            }
        });
    }

    /// Deletes the folder of a removed profile once no tab runs in it any more.
    pub(crate) fn profile_orphans_sweep(&mut self) {
        if self.browser.tools.profiles.orphans.is_empty() {
            return;
        }
        let done: Vec<String> = self
            .browser
            .tools
            .profiles
            .orphans
            .iter()
            .filter(|id| self.client.preview_tabs_in_profile(id).is_empty())
            .cloned()
            .collect();
        for id in done {
            self.browser.tools.profiles.orphans.remove(&id);
            browser_profile::delete_data(self.profile_dir(&id), |_| {});
        }
    }

    /// The failed removal's toast: the profile is gone from the list, its folder is not.
    pub(crate) fn profile_data_kept(&mut self, name: &str) {
        self.toast(
            t!("Profile data could not be deleted. Try again."),
            Some(name.to_owned()),
            true,
            ochre_wire::source_control::Cta::None,
        );
    }
}

/// T3's row: "Add profile", then a card with one row for each listed profile.
pub(crate) fn profiles_row(state: &AppState, kit: &Kit) -> El {
    let project_scope = state.settings_project.is_some();
    let profiles = state.listed_profiles();
    let default = state.settings.browser.default_profile();
    let at_limit = state.settings.browser.profiles.len() >= browser_profile::MAX_COUNT;

    let add = Button::new(jsx!("Add profile"))
        .icon(&icons::PLUS)
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            let mut menu = PopupMenu::new()
                .item(PopupItem::new("blank", jsx!("Blank profile")).enabled(!at_limit));
            if at_limit {
                menu = menu.item(
                    PopupItem::new("limit", jsx!("You\u{2019}ve reached the profile limit"))
                        .enabled(false),
                );
            }
            state.show_menu(
                tx,
                menu,
                "browser-profile-add",
                |state: &mut AppState, picked, _| {
                    if picked == Some("blank") {
                        state.profile_add();
                    }
                },
            );
        })
        .build(kit)
        .key("browser-profile-add");

    let mut list = col()
        .key("browser-profile-list")
        .w_full()
        .radius(kit.radius.lg)
        .border(1.0, kit.c.border_muted);
    for (index, profile) in profiles.iter().enumerate() {
        let built_in = browser_profile::is_built_in(&profile.id);
        let is_default = profile.id == default;
        let name: El = match state.browser.tools.profiles.names.get(&profile.id) {
            Some(edit) if !built_in => {
                let (a, b, c) = (profile.id.clone(), profile.id.clone(), profile.id.clone());
                TextInput::new(edit)
                    .label(t!("Rename {name}", name = profile.name))
                    .width(Some(224.0))
                    .on_edit(move |state: &mut AppState| {
                        state
                            .browser
                            .tools
                            .profiles
                            .names
                            .entry(a.clone())
                            .or_default()
                    })
                    .on_submit(move |state: &mut AppState, _: &mut Tx| state.profile_rename(&b))
                    .on_focus_change(move |state: &mut AppState, focused, _: &mut Tx| {
                        if !focused {
                            state.profile_rename(&c);
                        }
                    })
                    .build(kit)
            }
            _ => text(profile.name.clone())
                .font(kit.ty.ui)
                .color(kit.c.text_base)
                .truncate(),
        };
        let badge = is_default.then(|| {
            Badge::new(t!("Default", context = "default browser profile badge"))
                .variant(BadgeVariant::Accent)
                .build(kit)
        });
        let (menu_id, menu_name) = (profile.id.clone(), profile.name.clone());
        let anchor = format!("browser-profile-menu-{}", profile.id);
        let anchor_for_menu = anchor.clone();
        let options = el_icon_button(
            &anchor,
            &icons::ELLIPSIS,
            t!("{name} options", name = menu_name),
            kit,
            move |state: &mut AppState, tx: &mut Tx| {
                let mut menu = PopupMenu::new()
                    .item(
                        PopupItem::new("default", jsx!("Set as default"))
                            .enabled(!is_default && !project_scope),
                    )
                    .item(PopupItem::new("clear", jsx!("Clear cookies and cache")));
                if !built_in {
                    menu = menu
                        .item(PopupItem::new("remove", jsx!("Remove profile and data")).danger());
                }
                let id = menu_id.clone();
                state.show_menu(
                    tx,
                    menu,
                    anchor_for_menu.clone(),
                    move |state: &mut AppState, picked, _| match picked {
                        Some("default") => state.profile_set_default(&id),
                        Some("clear") => state.profile_clear_data(&id),
                        Some("remove") => {
                            state.browser.tools.profiles.pending_removal =
                                state.browser_profiles().into_iter().find(|p| p.id == id);
                        }
                        _ => {}
                    },
                );
            },
        );
        let line = row()
            .key(format!("browser-profile-{}", profile.id))
            .w_full()
            .px(12.0)
            .py(8.0)
            .gap(12.0)
            .center_y()
            .child(
                row()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(8.0)
                    .center_y()
                    .child(name)
                    .children(badge),
            )
            .child(options);
        list = list.child(if index == 0 {
            line
        } else {
            line.border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
        });
    }

    col()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(24.0)
                .center_y()
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(t!("Browser profiles"))
                                .font(kit.ty.ui_medium)
                                .color(kit.c.text_base),
                        )
                        .child(
                            text(t!(
                                "Profiles separate cookies and logins. Incognito data is cleared when the app closes."
                            ))
                            .font(kit.ty.small)
                            .color(kit.c.text_muted)
                            .wrap(),
                        ),
                )
                .child(add),
        )
        .child(list)
}

fn el_icon_button(
    key: &str,
    icon: &'static rune::Icon,
    label: String,
    kit: &Kit,
    on: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    rune::el()
        .key(key.to_owned())
        .role("button")
        .label(label.clone())
        .help(label)
        .focusable(true)
        .size(24.0, 24.0)
        .center()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press_tx(on)
        .child(rune::icon(icon, 14.0).color(kit.c.icon_muted))
}

/// "Remove “{name}”?" (T3's confirmation).
pub(crate) fn remove_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(profile) = &state.browser.tools.profiles.pending_removal else {
        return;
    };
    Dialog::new(
        "browser-profile-remove",
        t!("Remove \u{201c}{name}\u{201d}?", name = profile.name),
    )
    .description(t!(
        "Its cookies and logins are deleted. Tabs already open in this profile stay open until you close them."
    ))
    .width(420.0)
    .fit()
    .open(true)
    .on_close(|state: &mut AppState| state.browser.tools.profiles.pending_removal = None)
    .child(
        row()
            .w_full()
            .padding(16.0)
            .gap(8.0)
            .justify_end()
            .child(
                Button::new(jsx!("Cancel"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|state: &mut AppState| {
                        state.browser.tools.profiles.pending_removal = None;
                    })
                    .build(kit),
            )
            .child(
                Button::new(t!("Remove profile"))
                    .variant(ButtonVariant::Danger)
                    .control_size(ControlSize::Small)
                    .on_press(|state: &mut AppState| state.profile_remove_confirmed())
                    .build(kit)
                    .key("browser-profile-remove-confirm"),
            ),
    )
    .build(kit, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_profile_is_added_renamed_defaulted_and_removed() {
        let mut state = crate::browser_ui::tests::state();
        let added = state.profile_add().expect("room");
        assert_eq!(added.name, "New profile");
        assert!(state.browser.tools.profiles.names.contains_key(&added.id));
        state
            .browser
            .tools
            .profiles
            .names
            .get_mut(&added.id)
            .expect("a field")
            .replace_text("  Work  ");
        state.profile_rename(&added.id);
        assert_eq!(state.settings.browser.profiles[0].name, "Work");
        // An emptied name goes back to the saved one.
        state
            .browser
            .tools
            .profiles
            .names
            .get_mut(&added.id)
            .expect("a field")
            .replace_text("   ");
        state.profile_rename(&added.id);
        assert_eq!(state.settings.browser.profiles[0].name, "Work");
        assert_eq!(state.browser.tools.profiles.names[&added.id].text, "Work");
        state.profile_set_default(&added.id);
        assert_eq!(state.settings.browser.default_profile(), added.id);
        state.browser.tools.profiles.pending_removal = state
            .browser_profiles()
            .into_iter()
            .find(|p| p.id == added.id);
        state.profile_remove_confirmed();
        assert!(state.settings.browser.profiles.is_empty());
        assert_eq!(state.settings.browser.default_profile(), "default");
        assert!(
            state
                .browser
                .tools
                .profiles
                .names
                .keys()
                .all(|id| id == "default")
        );
    }

    fn fake_view(state: &AppState, index: usize) -> Rc<ochre_webview::fake::FakeState> {
        state
            .browser
            .fake
            .clone()
            .expect("fake factory")
            .view(index)
            .expect("view")
    }

    #[test]
    fn a_tab_runs_in_its_profiles_folder_and_incognito_keeps_no_history() {
        let mut state = crate::browser_ui::tests::state();
        let work = state.profile_add().expect("room");
        state.block_on(state.client.flush_settings());
        let thread = state.selected.clone().expect("thread");
        let open = |state: &mut AppState, profile: Option<&str>| {
            let tab = state
                .client
                .preview_open(&thread, Some("https://example.com/"), profile)
                .expect("opens");
            state.browser_refresh_tabs();
            state.ensure_page(&tab.tab_id, &thread, Some("https://example.com/"));
            tab
        };
        let default = open(&mut state, None);
        let in_work = open(&mut state, Some(&work.id));
        let private = open(&mut state, Some("incognito"));
        let unknown = open(&mut state, Some("gone"));
        assert_eq!(default.profile_id, "default");
        assert_eq!(in_work.profile_id, work.id);
        assert_eq!(unknown.profile_id, "default");
        let folder = |view: usize| {
            let v = fake_view(&state, view);
            (v.data_dir.clone(), v.incognito)
        };
        let dir = |id: &str| Some(state.profile_dir(id));
        assert_eq!(folder(0), (dir("default"), false));
        assert_eq!(folder(1), (dir(&work.id), false));
        assert_eq!(folder(2), (dir("incognito"), true));
        assert_ne!(dir("default"), dir(&work.id));
        assert!(state.tab_keeps_history(&default.tab_id));
        assert!(!state.tab_keeps_history(&private.tab_id));
    }

    #[test]
    fn the_default_profile_is_where_new_tabs_open() {
        let mut state = crate::browser_ui::tests::state();
        let work = state.profile_add().expect("room");
        state.profile_set_default(&work.id);
        // The default is a setting; the host has it once the write is answered.
        state.block_on(state.client.flush_settings());
        let thread = state.selected.clone().expect("thread");
        let tab = state
            .client
            .preview_open(&thread, None, None)
            .expect("opens");
        assert_eq!(tab.profile_id, work.id);
        // The profile's name is on the tab's More menu and toolbar badge.
        assert_eq!(state.tab_profile(&tab).name, "New profile");
    }

    #[test]
    fn removing_a_profile_keeps_its_tabs_and_deletes_its_folder_after_them() {
        let mut state = crate::browser_ui::tests::state();
        let work = state.profile_add().expect("room");
        state.block_on(state.client.flush_settings());
        let thread = state.selected.clone().expect("thread");
        let tab = state
            .client
            .preview_open(&thread, Some("https://example.com/"), Some(&work.id))
            .expect("opens");
        state.browser_refresh_tabs();
        state.ensure_page(&tab.tab_id, &thread, Some("https://example.com/"));
        let folder = state.profile_dir(&work.id);
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("Cookies"), "jar").expect("file");
        state.browser.tools.profiles.pending_removal = state
            .browser_profiles()
            .into_iter()
            .find(|p| p.id == work.id);
        state.profile_remove_confirmed();
        // The open tab stays, and the folder waits for it.
        assert!(state.browser.has_page(&tab.tab_id));
        assert!(folder.exists());
        state.close_browser_tab(&tab.tab_id);
        state.client.preview_close(&thread, Some(&tab.tab_id));
        state.profile_orphans_sweep();
        for _ in 0..40 {
            if !folder.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(!folder.exists());
    }

    #[test]
    fn clearing_a_profile_asks_a_live_page_of_it() {
        let mut state = crate::browser_ui::tests::state();
        let thread = state.selected.clone().expect("thread");
        let tab = state
            .client
            .preview_open(&thread, Some("https://example.com/"), None)
            .expect("opens");
        state.browser_refresh_tabs();
        state.ensure_page(&tab.tab_id, &thread, Some("https://example.com/"));
        state.profile_clear_data("default");
        let calls = fake_view(&state, 0).calls();
        assert!(calls.iter().any(|c| c == "clear cookies"), "{calls:?}");
        assert!(calls.iter().any(|c| c == "clear cache"), "{calls:?}");
    }

    #[test]
    fn the_built_ins_cannot_be_removed() {
        let mut state = crate::browser_ui::tests::state();
        state.browser.tools.profiles.pending_removal = Some(browser_profile::built_in()[0].clone());
        state.profile_remove_confirmed();
        assert!(state.browser_profiles().iter().any(|p| p.id == "default"));
    }
}
