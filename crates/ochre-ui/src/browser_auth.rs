//! HTTP sign-in prompts (Basic and Digest) in the Browser tab: T3's "Browser dialog"
//! (`ServerBrowserSurface.tsx`) with a username, a password, Dismiss and Accept. The page's own
//! prompt is held by `ochre-webview`; this card answers it. An agent sees the prompt in
//! `preview_status` with an `authChallengeId` and can only dismiss it.
//!
//! A native page covers anything drawn over it, so the card sits between the toolbar and the page
//! (as the find bar does) rather than over the page's top as in T3.

use crate::broadcast::TextInput;
use ochre_i18n::{jsx, t};
use ochre_page::link::CdpEvent;
use ochre_webview::ViewEvent;
use rune::{Key, TextEdit, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};
use serde_json::{Value, json};

use crate::app::AppState;

/// One tab's pending sign-in.
#[derive(Default)]
pub(crate) struct AuthPrompt {
    /// The id an agent dismisses it with (T3's `authChallengeId`); empty for a stray entry.
    id: String,
    /// The request the web view holds.
    native: u64,
    message: String,
    user: TextEdit,
    password: TextEdit,
    /// What the page said while the request waited (it shows the sign-in response as a page),
    /// kept for when the person dismisses the prompt.
    held: Vec<ViewEvent>,
}

impl AuthPrompt {
    #[cfg(test)]
    pub(crate) fn set_credentials(&mut self, user: &str, password: &str) {
        self.user.replace_text(user);
        self.password.replace_text(password);
    }
}

/// T3's wording of who asks: `ServerBrowser.ts` `requestAuth`.
pub(crate) fn message(origin: &str, realm: &str) -> String {
    let says = if realm.is_empty() {
        String::new()
    } else {
        format!(" It says: {realm}")
    };
    format!("{origin} asks you to sign in.{says}")
}

impl AppState {
    /// The page held a sign-in request.
    pub(crate) fn browser_auth_asked(&mut self, tab: &str, native: u64, origin: &str, realm: &str) {
        let Some(page) = self.browser.pages.get(tab) else {
            return;
        };
        // Only one prompt can be answered at a time.
        if self
            .browser
            .tools
            .auth
            .get(tab)
            .is_some_and(|p| !p.id.is_empty())
        {
            page.view().answer_auth(native, None);
            return;
        }
        let prompt = AuthPrompt {
            id: uuid::Uuid::new_v4().to_string(),
            native,
            message: message(origin, realm),
            user: TextEdit::default(),
            password: TextEdit::default(),
            held: Vec::new(),
        };
        self.agent_page_event(
            tab,
            "Ochre.authRequired",
            json!({"authChallengeId": prompt.id, "message": prompt.message}),
        );
        self.browser
            .tools
            .auth
            .insert(tab.to_owned(), Box::new(prompt));
        // The floating player has no room for the card: the panel does.
        self.browser_unfloat(tab);
        // Debug builds only: answers at once with `user:password`, as no input is injected.
        #[cfg(debug_assertions)]
        if let Some(answer) = self.platform.env("OCHRE_DEBUG_AUTH_ANSWER")
            && let Some((user, password)) = answer.split_once(':')
            && let Some(prompt) = self.browser.tools.auth.get_mut(tab)
        {
            prompt.user.replace_text(user);
            prompt.password.replace_text(password);
            self.browser_auth_answer(tab, true);
        }
    }

    /// The person answered: sign in with what the fields hold, or dismiss.
    pub(crate) fn browser_auth_answer(&mut self, tab: &str, accept: bool) {
        let Some(prompt) = self.browser.tools.auth.remove(tab) else {
            return;
        };
        let credentials = accept.then(|| (prompt.user.text.clone(), prompt.password.text.clone()));
        if let Some(page) = self.browser.pages.get(tab) {
            page.view().answer_auth(prompt.native, credentials);
            page.focus_page();
        }
        self.agent_page_event(tab, "Ochre.authResolved", json!({}));
        // Dismissed: the page stays as it answered. A sign-in starts a new navigation instead.
        if !accept {
            for event in prompt.held {
                let _ = self.apply_event(tab, event);
            }
        }
    }

    /// While a prompt waits, the page's own reports about the response that asked for it are
    /// not the page: they are kept, not shown. Anything else passes.
    pub(crate) fn browser_auth_holds(&mut self, tab: &str, event: ViewEvent) -> Option<ViewEvent> {
        let waiting = self
            .browser
            .tools
            .auth
            .get_mut(tab)
            .filter(|p| !p.id.is_empty());
        match (waiting, &event) {
            (
                Some(prompt),
                ViewEvent::Title(_)
                | ViewEvent::Loaded(_)
                | ViewEvent::Failed { .. }
                | ViewEvent::UrlChanged,
            ) => {
                prompt.held.push(event);
                None
            }
            _ => Some(event),
        }
    }

    /// The page moved on (a new navigation), so its request is gone.
    pub(crate) fn browser_auth_dropped(&mut self, tab: &str) {
        if self.browser.tools.auth.remove(tab).is_some() {
            self.agent_page_event(tab, "Ochre.authResolved", json!({}));
        }
    }

    /// An agent attaching asks what is pending.
    pub(crate) fn agent_pending_auth(&self, tab: &str) -> Value {
        match self.browser.tools.auth.get(tab) {
            Some(p) if !p.id.is_empty() => {
                json!({"authChallengeId": p.id, "message": p.message})
            }
            _ => json!({}),
        }
    }

    /// An agent dismisses the prompt it read in `preview_status`.
    pub(crate) fn agent_dismiss_auth(&mut self, tab: &str, id: &str) -> Result<Value, String> {
        if self.browser.tools.auth.get(tab).map(|p| p.id.as_str()) != Some(id) {
            return Err(
                "The browser dialog has changed. Read its current status before responding."
                    .to_owned(),
            );
        }
        self.browser_auth_answer(tab, false);
        Ok(json!({}))
    }

    fn agent_page_event(&self, tab: &str, method: &str, params: Value) {
        if let Some(events) = self.browser.agent_links.get(tab) {
            let _ = events.send(CdpEvent {
                method: method.to_owned(),
                params,
            });
        }
    }
}

/// T3's dialog, for the tab's pending sign-in.
pub(crate) fn auth_card(state: &AppState, tab_id: &str, kit: &Kit) -> Option<rune::El> {
    let prompt = state
        .browser
        .tools
        .auth
        .get(tab_id)
        .filter(|p| !p.id.is_empty())?;
    let (a, b) = (tab_id.to_owned(), tab_id.to_owned());
    let user = TextInput::new(&prompt.user)
        .label(t!("Username"))
        .placeholder(t!("Username"))
        .width(None)
        .on_edit(move |state: &mut AppState| {
            &mut state.browser.tools.auth.entry(a.clone()).or_default().user
        })
        .build(kit)
        .key("browser-auth-user");
    let (c, d) = (tab_id.to_owned(), tab_id.to_owned());
    let password = TextInput::new(&prompt.password)
        .label(t!("Password"))
        .placeholder(t!("Password"))
        .width(None)
        .secure()
        .on_edit(move |state: &mut AppState| {
            &mut state
                .browser
                .tools
                .auth
                .entry(b.clone())
                .or_default()
                .password
        })
        .on_key(move |state: &mut AppState, event, _tx| match event.key {
            Key::Enter => {
                state.browser_auth_answer(&c, true);
                true
            }
            Key::Escape => {
                state.browser_auth_answer(&c, false);
                true
            }
            _ => false,
        })
        .build(kit)
        .key("browser-auth-password");
    let e = tab_id.to_owned();
    Some(
        col()
            .key("browser-auth")
            .role("dialog")
            .label(t!("Browser dialog"))
            .w_full()
            .gap(8.0)
            .px(12.0)
            .py(10.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
            .fill(kit.c.bg_base)
            .child(
                text(prompt.message.clone())
                    .font(kit.ty.small)
                    .color(kit.c.text_base)
                    .wrap(),
            )
            .child(user)
            .child(password)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .justify_end()
                    .child(
                        Button::new(t!("Dismiss"))
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(move |state: &mut AppState| {
                                state.browser_auth_answer(&d, false)
                            })
                            .build(kit)
                            .key("browser-auth-dismiss"),
                    )
                    .child(
                        Button::new(jsx!("Accept"))
                            .control_size(ControlSize::Small)
                            .on_press(move |state: &mut AppState| {
                                state.browser_auth_answer(&e, true)
                            })
                            .build(kit)
                            .key("browser-auth-accept"),
                    ),
            ),
    )
}
