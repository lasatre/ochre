//! Calls to the host from code that cannot await yet. Each blocks on the in-process link until
//! the call site is turned into a spawn and a message (ADR-033); the ratchet counts them.

use crate::app::AppState;
use ochre_wire::Method;

impl AppState {
    /// A call that changes the themes: the slices are read again before it returns, so the next
    /// read of the library sees the change.
    pub(crate) fn call_then_refresh<M: Method>(
        &self,
        params: M::Params,
    ) -> Result<M::Result, String> {
        let result = self
            .client
            .call_blocking::<M>(params)
            .map_err(|e| e.message());
        self.client.refresh_blocking();
        result
    }
}

impl AppState {
    pub(crate) fn install_theme(
        &self,
        theme: ochre_wire::themes::Theme,
    ) -> Result<ochre_wire::themes::Theme, String> {
        self.call_then_refresh::<ochre_wire::method::ThemeInstall>(theme)
    }

    pub(crate) fn update_theme(
        &self,
        theme: ochre_wire::themes::Theme,
    ) -> Result<ochre_wire::themes::Theme, String> {
        self.call_then_refresh::<ochre_wire::method::ThemeUpdate>(theme)
    }

    pub(crate) fn remove_themes(&self, ids: &[String]) -> Result<(), String> {
        self.call_then_refresh::<ochre_wire::method::ThemesRemove>(ochre_wire::themes::ThemeIds {
            ids: ids.to_vec(),
        })
        .map(|_| ())
    }

    pub(crate) fn use_theme(&self, id: &str) -> Result<ochre_wire::themes::Theme, String> {
        self.call_then_refresh::<ochre_wire::method::ThemeUse>(ochre_wire::IdParams {
            id: id.to_owned(),
        })
    }

    pub(crate) fn upsert_keybinding(
        &self,
        rule: &ochre_wire::keybindings::Rule,
        replace: Option<&ochre_wire::keybindings::Rule>,
    ) -> Result<(), String> {
        let saved = self
            .client
            .call_blocking::<ochre_wire::method::KeybindingUpsert>(
                ochre_wire::keybindings::Upsert {
                    rule: rule.clone(),
                    replace: replace.cloned(),
                },
            )
            .map_err(|e| e.message())?;
        self.client.set_keybindings(saved);
        Ok(())
    }

    pub(crate) fn remove_keybinding(
        &self,
        rule: &ochre_wire::keybindings::Rule,
    ) -> Result<(), String> {
        let saved = self
            .client
            .call_blocking::<ochre_wire::method::KeybindingRemove>(rule.clone())
            .map_err(|e| e.message())?;
        self.client.set_keybindings(saved);
        Ok(())
    }
}

impl AppState {
    /// The effective settings, read from the host again so a change just made is in it.
    pub(crate) fn read_settings(&self) -> ochre_wire::settings::Settings {
        self.client.refresh_blocking();
        self.client.settings()
    }

    /// Saves `self.settings`; the error is what the page shows.
    pub(crate) fn update_settings_via_client(&mut self) -> Result<(), String> {
        self.client
            .update_settings_blocking(self.settings.clone())
            .map_err(|e| e.message())
    }

    pub(crate) fn secret_present(&self, name: &str) -> bool {
        secret_present(&self.client, name)
    }

    pub(crate) fn secret_set(&self, name: &str, value: &str) -> Result<(), String> {
        secret_set(&self.client, name, value)
    }

    pub(crate) fn secret_remove(&self, name: &str) -> Result<(), String> {
        secret_remove(&self.client, name)
    }
}

pub(crate) fn secret_present(client: &ochre_client::Client, name: &str) -> bool {
    client
        .call_blocking::<ochre_wire::method::SecretHas>(ochre_wire::SecretName {
            name: name.to_owned(),
        })
        .is_ok_and(|p| p.present)
}

pub(crate) fn secret_set(
    client: &ochre_client::Client,
    name: &str,
    value: &str,
) -> Result<(), String> {
    client
        .call_blocking::<ochre_wire::method::SecretSetMethod>(ochre_wire::SecretSet {
            name: name.to_owned(),
            value: value.to_owned(),
        })
        .map(|_| ())
        .map_err(|e| e.message())
}

pub(crate) fn secret_remove(client: &ochre_client::Client, name: &str) -> Result<(), String> {
    client
        .call_blocking::<ochre_wire::method::SecretRemove>(ochre_wire::SecretName {
            name: name.to_owned(),
        })
        .map(|_| ())
        .map_err(|e| e.message())
}

/// Gives `to` the value `from` holds; false when `from` holds none.
pub(crate) fn secret_copy(client: &ochre_client::Client, from: &str, to: &str) -> bool {
    client
        .call_blocking::<ochre_wire::method::SecretCopyMethod>(ochre_wire::SecretCopy {
            from: from.to_owned(),
            to: to.to_owned(),
        })
        .is_ok_and(|p| p.present)
}
