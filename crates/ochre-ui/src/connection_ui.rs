//! What the window says while its link to the host is down, as T3 does: cached lists stay on
//! screen, and a band names the state. A link that is retrying only says so; a refused or
//! incompatible one waits for the user, who presses Reconnect.

use ochre_client::ConnectionState;
use ochre_i18n::t;
use rune::{El, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Spinner};

use crate::app::AppState;
use crate::icons;
use crate::view::glyph;

/// The band's words and whether it offers Reconnect; `None` while the link is up.
fn words(state: &ConnectionState) -> Option<(String, bool)> {
    match state {
        ConnectionState::Connected => None,
        ConnectionState::Connecting => Some((t!("Connecting..."), false)),
        ConnectionState::Reconnecting { error, .. } if error.is_empty() => {
            Some((t!("Reconnecting..."), false))
        }
        ConnectionState::Reconnecting { error, .. } => Some((
            t!(
                "Failed to connect. Reconnecting... Reason: {error}",
                error = error
            ),
            false,
        )),
        ConnectionState::Refused(error) if error.is_empty() => {
            Some((t!("Connection failed"), true))
        }
        ConnectionState::Refused(error) => Some((
            t!("Connection failed. Reason: {error}", error = error),
            true,
        )),
        ConnectionState::Incompatible { .. } => Some((t!("Client not supported"), true)),
    }
}

pub(crate) fn band(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let shown = words(&state.client.connection());
    if ochre_client::trace::enabled() {
        static SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if SHOWN.swap(shown.is_some(), std::sync::atomic::Ordering::Relaxed) != shown.is_some() {
            ochre_client::trace::mark(if shown.is_some() {
                "band shown"
            } else {
                "band hidden"
            });
        }
    }
    let Some((message, can_retry)) = shown else {
        return;
    };
    let waiting = !can_retry;
    let mut band = row()
        .key("connection-band")
        .role("alert")
        .pin(Some(16.0), None, None, Some(16.0))
        .max_w(480.0)
        .padding(10.0)
        .gap(8.0)
        .center_y()
        .radius(kit.radius.lg)
        .fill(kit.c.danger.bg)
        .child(if waiting {
            Spinner::new().size(14.0).color(kit.c.danger.fg).build(kit)
        } else {
            glyph(&icons::ALERT, 14.0, kit.c.danger.fg)
        })
        .child(
            text(message)
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap(),
        );
    if can_retry {
        band = band.child(
            Button::new(t!("Reconnect"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.client.reconnect())
                .build(kit)
                .key("connection-reconnect"),
        );
    }
    overlays.push(band);
}
