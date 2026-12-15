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
