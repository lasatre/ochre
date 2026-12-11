//! The user's own themes (T3's custom theme library) and choosing the theme in use. T3 keeps
//! the library in the browser's storage; Ochre keeps it in `<home>/themes.json`, an array of
//! theme files.

use std::sync::Arc;

use serde_json::Value;

use crate::settings::ColorScheme;
use crate::themes::{self, Mode, Theme};
use crate::{Ochre, Update};

fn path(home: &std::path::Path) -> std::path::PathBuf {
    home.join("themes.json")
}

/// Reads the library; entries that no longer parse, or repeat an id, are dropped.
fn load(home: &std::path::Path) -> Vec<Theme> {
    let Ok(text) = std::fs::read_to_string(path(home)) else {
        return vec![];
    };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&text) else {
        return vec![];
    };
    let mut out: Vec<Theme> = Vec::new();
    for item in items {
        if let Ok(t) = themes::parse_file(&item)
            && !out.iter().any(|o| o.id == t.id)
        {
            out.push(t);
        }
    }
    out
}

impl Ochre {
    /// The user's themes, in the order they were added.
    pub fn custom_themes(&self) -> Arc<Vec<Theme>> {
        let mut cache = self.inner.themes.lock().unwrap_or_else(|e| e.into_inner());
        cache
            .get_or_insert_with(|| Arc::new(load(&self.inner.config.home)))
            .clone()
    }

    /// A built-in or custom theme by id (T3's old ids for the built-ins too).
    pub fn theme(&self, id: &str) -> Option<Theme> {
        let id = themes::canonical_id(id);
        themes::built_in()
            .iter()
            .find(|t| t.id == id)
            .cloned()
            .or_else(|| self.custom_themes().iter().find(|t| t.id == id).cloned())
    }

    fn save_themes(&self, list: Vec<Theme>) -> Result<(), String> {
        let files: Vec<Value> = list.iter().map(themes::to_file).collect();
        let text = serde_json::to_string_pretty(&files).map_err(|e| e.to_string())?;
        let target = path(&self.inner.config.home);
        let tmp = target.with_extension("json.tmp");
        std::fs::write(&tmp, text)
            .and_then(|()| std::fs::rename(&tmp, &target))
            .map_err(|_| "Failed to write the theme library.".to_owned())?;
        *self.inner.themes.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(list));
        let _ = self.inner.updates.send(Update::Themes);
        Ok(())
    }

    /// T3's `installCustomTheme`.
    pub fn install_theme(&self, theme: Theme) -> Result<Theme, String> {
        if themes::is_reserved(&theme.id) {
            return Err(format!("The theme id \"{}\" is reserved.", theme.id));
        }
        let mut list = (*self.custom_themes()).clone();
        if list.iter().any(|t| t.id == theme.id) {
            return Err(format!(
                "A theme named \"{}\" is already installed.",
                theme.label
            ));
        }
        let theme = Theme {
            built_in: false,
            ..theme
        };
        list.push(theme.clone());
        self.save_themes(list)?;
        Ok(theme)
    }

    /// T3's `updateCustomTheme`: replaces the installed theme with the same id.
    pub fn update_theme(&self, theme: Theme) -> Result<Theme, String> {
        let mut list = (*self.custom_themes()).clone();
        let Some(slot) = list.iter_mut().find(|t| t.id == theme.id) else {
            return Err(format!("The theme \"{}\" is not installed.", theme.label));
        };
        *slot = theme.clone();
        self.save_themes(list)?;
        Ok(theme)
    }

    /// Removes custom themes; a removed theme in use falls back to the default one.
    pub fn remove_themes(&self, ids: &[String]) -> Result<(), String> {
        let list: Vec<Theme> = self
            .custom_themes()
            .iter()
            .filter(|t| !ids.contains(&t.id))
            .cloned()
            .collect();
        self.save_themes(list)?;
        let mut s = self.settings();
        let a = &mut s.appearance;
        let mut changed = false;
        for slot in [&mut a.light_theme, &mut a.dark_theme] {
            if ids.contains(slot) {
                *slot = "default".into();
                changed = true;
            }
        }
        if changed {
            self.update_settings(s).map_err(|e| e.to_string())?;
            let _ = self.inner.updates.send(Update::Themes);
        }
        Ok(())
    }

    /// T3's `replaceCustomThemeCollection`: the themes of one collection replaced as a set (an
    /// Open VSX extension installed or updated). A removed theme in use falls back to the
    /// default; a new theme may not take the id of a theme outside the collection.
    pub fn replace_theme_collection(
        &self,
        collection_id: &str,
        themes: Vec<Theme>,
    ) -> Result<Vec<Theme>, String> {
        let in_collection =
            |t: &Theme| t.collection.as_ref().is_some_and(|c| c.id == collection_id);
        let current = self.custom_themes();
        let kept: Vec<Theme> = current
            .iter()
            .filter(|t| !in_collection(t))
            .cloned()
            .collect();
        if let Some(clash) = themes
            .iter()
            .find(|t| themes::is_reserved(&t.id) || kept.iter().any(|k| k.id == t.id))
        {
            return Err(format!(
                "A theme named \"{}\" is already installed.",
                clash.label
            ));
        }
        let gone: Vec<String> = current
            .iter()
            .filter(|t| in_collection(t) && !themes.iter().any(|n| n.id == t.id))
            .map(|t| t.id.clone())
            .collect();
        let mut list = kept;
        list.extend(themes.iter().cloned().map(|t| Theme {
            built_in: false,
            ..t
        }));
        self.save_themes(list)?;
        if !gone.is_empty() {
            let mut s = self.settings();
            let mut changed = false;
            for slot in [&mut s.appearance.light_theme, &mut s.appearance.dark_theme] {
                if gone.contains(slot) {
                    *slot = "default".into();
                    changed = true;
                }
            }
            if changed {
                self.update_settings(s).map_err(|e| e.to_string())?;
                let _ = self.inner.updates.send(Update::Themes);
            }
        }
        Ok(themes)
    }

    /// Searches Open VSX for color themes (blocks; call off the UI thread).
    pub fn search_open_vsx_themes(
        &self,
        query: &str,
        sort: themes::openvsx::Sort,
    ) -> Result<Vec<themes::openvsx::Extension>, String> {
        themes::openvsx::search(&themes::openvsx::base_url(), query, sort)
    }

    /// An Open VSX result's icon (blocks).
    pub fn open_vsx_icon(&self, icon_url: &str) -> Option<Vec<u8>> {
        themes::openvsx::fetch_icon(&themes::openvsx::base_url(), icon_url)
    }

    /// Downloads an Open VSX extension and installs its themes as one collection, replacing the
    /// collection's earlier install (blocks). Returns the themes and whether this was an update.
    pub fn install_open_vsx_theme(
        &self,
        extension: &themes::openvsx::Extension,
    ) -> Result<(Vec<Theme>, bool), String> {
        let updated = self.custom_themes().iter().any(|t| {
            t.collection
                .as_ref()
                .is_some_and(|c| c.id == extension.collection_id)
        });
        let imported = themes::openvsx::import(extension)?;
        let themes = self.replace_theme_collection(&imported.collection.id, imported.themes)?;
        Ok((themes, updated))
    }

    /// Makes a theme the one in use (T3's `setTheme` / `assignHalf`): a theme with both
    /// appearances takes both halves; one with a single appearance takes only that half.
    pub fn use_theme(&self, id: &str) -> Result<Theme, String> {
        let theme = self.theme(id).ok_or_else(|| {
            let mut known: Vec<String> = themes::built_in().iter().map(|t| t.id.clone()).collect();
            known.extend(self.custom_themes().iter().map(|t| t.id.clone()));
            format!("No theme named \"{id}\". Available: {}.", known.join(", "))
        })?;
        let mut s = self.settings();
        let modes = theme.modes();
        if modes.contains(&Mode::Light) {
            s.appearance.light_theme = theme.id.clone();
        }
        if modes.contains(&Mode::Dark) {
            s.appearance.dark_theme = theme.id.clone();
        }
        self.update_settings(s).map_err(|e| e.to_string())?;
        let _ = self.inner.updates.send(Update::Themes);
        Ok(theme)
    }

    /// Sets System, Light or Dark.
    pub fn use_color_scheme(&self, scheme: ColorScheme) -> Result<(), String> {
        let mut s = self.settings();
        s.appearance.color_scheme = scheme;
        self.update_settings(s).map_err(|e| e.to_string())?;
        let _ = self.inner.updates.send(Update::Themes);
        Ok(())
    }

    /// Back to the default theme in both appearances.
    pub fn clear_theme(&self) -> Result<(), String> {
        let mut s = self.settings();
        s.appearance.light_theme = "default".into();
        s.appearance.dark_theme = "default".into();
        self.update_settings(s).map_err(|e| e.to_string())?;
        let _ = self.inner.updates.send(Update::Themes);
        Ok(())
    }

    /// Installs a theme file's theme, or replaces the installed one with its id.
    pub fn publish_theme(&self, theme: Theme) -> Result<Theme, String> {
        if self.custom_themes().iter().any(|t| t.id == theme.id) {
            self.update_theme(theme)
        } else {
            self.install_theme(theme)
        }
    }
}
