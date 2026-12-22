//! T3's provider status banner (`ProviderStatusBanner`): in the chat, when the provider of the
//! open thread is signed out, missing or unhealthy.

use ochre_core::ProviderKind;
use ochre_i18n::{jsx, t};
use rune::{Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;

/// What the banner needs of a provider's status.
fn banner_key(
    kind: ProviderKind,
    status: &ochre_wire::providers::ProviderStatus,
) -> Option<String> {
    if !status.enabled || !status.supported {
        return None;
    }
    let healthy = status.installed && !status.needs_sign_in && status.message.is_none();
    (!healthy).then(|| {
        format!(
            "{kind:?}\u{0}{}\u{0}{}\u{0}{}",
            status.installed,
            status.needs_sign_in,
            status.message.as_deref().unwrap_or("")
        )
    })
}

impl AppState {
    /// A banner's dismissal lasts the session, as T3's.
    fn dismiss_provider_banner(&mut self, key: String) {
        self.chat.dismissed_banners.insert(key);
    }

    pub(crate) fn refresh_provider_banner(&mut self, kind: ProviderKind) {
        if self.chat.refreshing.insert(kind) {
            self.check_provider(kind, true);
        }
    }
}

pub(crate) fn banner(state: &AppState, kit: &Kit) -> Option<rune::El> {
    let (kind, _) = state.thread_provider()?;
    let status = state.provider_status.get(&kind)?;
    let key = banner_key(kind, status)?;
    if state.chat.dismissed_banners.contains(&key) {
        return None;
    }
    let name = kind.label();
    let title = if status.needs_sign_in {
        t!("{provider} is unauthenticated", provider = name)
    } else {
        t!("{provider} provider status", provider = name)
    };
    let message = match &status.message {
        Some(message) => message.clone(),
        None if !status.installed => t!(
            "Open provider setup to install {provider} on this environment.",
            provider = name
        ),
        None if status.needs_sign_in => t!("Open provider setup to sign in."),
        None => t!("{provider} provider is unavailable.", provider = name),
    };
    let warning = status.installed && !status.needs_sign_in;
    let (bg, fg) = if warning {
        (kit.c.warning.bg, kit.c.warning.fg)
    } else {
        (kit.c.danger.bg, kit.c.danger.fg)
    };
    let refreshing = state.chat.refreshing.contains(&kind);
    let dismiss_label = if warning {
        t!("Dismiss {provider} provider warning", provider = name)
    } else {
        t!("Dismiss {provider} provider error", provider = name)
    };
    Some(
        row()
            .key("provider-status")
            .role("alert")
            .w_full()
            .padding(10.0)
            .gap(8.0)
            .radius(kit.radius.lg)
            .fill(bg)
            .child(glyph(&icons::INFO, 14.0, fg))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(4.0)
                    .child(text(title).font(kit.ty.small_medium).color(fg))
                    .child(
                        text(message)
                            .font(kit.ty.small)
                            .color(kit.c.text_muted)
                            .wrap(),
                    )
                    .child(
                        row()
                            .gap(12.0)
                            .justify_end()
                            .center_y()
                            .child(
                                text(jsx!("Open provider setup"))
                                    .key("provider-status-setup")
                                    .role("button")
                                    .focusable(true)
                                    .font(kit.ty.small)
                                    .color(kit.c.text_accent)
                                    .on_press(|state: &mut AppState| {
                                        state.settings_page =
                                            crate::settings_view::page_index("Providers");
                                        state.open_settings();
                                    }),
                            )
                            .child(
                                Button::new(if refreshing {
                                    t!("Refreshing...")
                                } else {
                                    t!("Refresh")
                                })
                                .control_size(ControlSize::Small)
                                .variant(ButtonVariant::Outline)
                                .disabled(refreshing)
                                .on_press(move |state: &mut AppState| {
                                    state.refresh_provider_banner(kind)
                                })
                                .build(kit)
                                .key("provider-status-refresh")
                                .label(t!("Refresh {provider} provider status", provider = name)),
                            ),
                    ),
            )
            .child({
                let key = key.clone();
                el().key("provider-status-dismiss")
                    .role("button")
                    .label(dismiss_label.clone())
                    .help(dismiss_label)
                    .size(tap(24.0), tap(24.0))
                    .center()
                    .radius(kit.radius.sm)
                    .focusable(true)
                    .hover(kit.c.hover)
                    .on_press_tx(move |state: &mut AppState, _: &mut Tx| {
                        state.dismiss_provider_banner(key.clone())
                    })
                    .child(glyph(&icons::CLOSE, 13.0, fg))
            }),
    )
}
