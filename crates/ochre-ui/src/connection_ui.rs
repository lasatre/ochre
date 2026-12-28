//! What the window says while its link to the host is down, as T3 does: cached lists stay on
//! screen, and a band names the state. A link that is retrying only says so; a refused or
//! incompatible one waits for the user, who presses Reconnect.

use ochre_client::ConnectionState;
use ochre_i18n::t;
use rune::{El, col, row, text};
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

/// The words for a host that is another computer: the state, what it means for what is on screen,
/// and the button that helps.
fn away_words(state: &AppState) -> Option<(String, Option<String>, String)> {
    let connection = state.client.connection();
    let machine = state.machine_name.as_deref();
    let title = match &connection {
        // A page of its own says so then.
        ConnectionState::Connected | ConnectionState::Refused(_) => return None,
        ConnectionState::Incompatible { host, client } if machine.is_some() => {
            let name = machine.unwrap_or_default();
            return Some((
                t!("Client not supported"),
                Some(crate::machines::update_words(name, host < client)),
                t!("Try again"),
            ));
        }
        ConnectionState::Incompatible { .. } => {
            return Some((
                t!("Ochre was updated"),
                Some(t!("Reload this page to use the new version.")),
                t!("Reload"),
            ));
        }
        _ if state.page().is_some_and(|page| page.has_no_network()) => t!("You are offline"),
        ConnectionState::Connecting if machine.is_some() => {
            t!(
                "Connecting to {name}...",
                name = machine.unwrap_or_default()
            )
        }
        state if state.is_another_ochre() && machine.is_some() => {
            return Some((
                crate::machines::another_ochre(),
                machine.map(crate::machines::another_words),
                t!("Retry now"),
            ));
        }
        ConnectionState::Reconnecting { .. } if machine.is_some() => {
            t!("{name} is offline", name = machine.unwrap_or_default())
        }
        ConnectionState::Connecting => t!("Connecting..."),
        ConnectionState::Reconnecting { .. } => t!("Reconnecting..."),
    };
    let detail = if state.message_waits() {
        Some(t!("Your message will be sent when the connection is back."))
    } else {
        state.outage.current_at.map(|at| {
            t!(
                "Showing what was last loaded, {time}.",
                time = crate::usage::when(at, crate::view::now_millis())
            )
        })
    };
    Some((title, detail, t!("Retry now")))
}

/// The note for a host that is another computer: what is on screen may be old, so it says from
/// when.
fn away_note(state: &AppState, kit: &Kit) -> Option<El> {
    let (title, detail, action) = away_words(state).filter(|_| state.outage_shows())?;
    // The page says so itself.
    if state.machine_blank() {
        return None;
    }
    let reload = matches!(
        state.client.connection(),
        ConnectionState::Incompatible { .. }
    );
    let words = |words: String, style| text(words).font(style).color(kit.c.warning.fg).wrap();
    let button = Button::new(action)
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Outline)
        .on_press(move |state: &mut AppState| match state.page() {
            Some(page) if reload => page.reload(),
            _ => state.client.reconnect(),
        })
        .build(kit)
        .key("connection-reconnect");
    Some(
        row()
            .key("connection-band")
            .role("alert")
            .padding(10.0)
            .gap(8.0)
            .radius(kit.radius.lg)
            .fill(kit.c.warning.bg)
            .child(glyph(&icons::ALERT, 14.0, kit.c.warning.fg))
            .child(
                col()
                    .shrink()
                    .min_w(0.0)
                    .grow(1.0)
                    .gap(6.0)
                    .child(words(title, kit.ty.small_medium))
                    .children(detail.map(|d| words(d, kit.ty.small)))
                    .child(row().child(button)),
            ),
    )
}

/// Whether the sidebar has room for the note, in its flow so that it covers nothing.
fn sidebar_says(state: &AppState) -> bool {
    state.machine_name.is_some() && !state.compact() && !state.sidebar_hidden
}

/// The note of a paired machine that is in front and away, over the sidebar's footer.
pub(crate) fn in_sidebar(state: &AppState, kit: &Kit) -> Option<El> {
    if !state.host_can_be_away() || !sidebar_says(state) {
        return None;
    }
    let note = away_note(state, kit)?;
    let room = row().w_full().px(crate::sidebar::INSET).py(6.0);
    Some(room.child(note.grow(1.0).shrink().min_w(0.0)))
}

fn away_band(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    if sidebar_says(state) {
        return;
    }
    overlays.extend(away_note(state, kit).map(|note| {
        // Over the sidebar, clear of the composer and of the buttons at the bottom.
        note.pin(Some(12.0), None, None, Some(48.0)).w(232.0)
    }));
}

/// A compact window's notice, in the flow under the bar so it covers nothing: the state, how old
/// what is on screen is, and the button that helps.
pub(crate) fn strip(state: &AppState, kit: &Kit) -> Option<El> {
    if !state.compact() {
        return None;
    }
    let (title, detail, action) = if state.host_can_be_away() {
        let (title, detail, action) = away_words(state).filter(|_| state.outage_shows())?;
        (title, detail, Some(action))
    } else {
        let (title, can_retry) = words(&state.client.connection())?;
        (title, None, can_retry.then(|| t!("Reconnect")))
    };
    let reload = matches!(
        state.client.connection(),
        ConnectionState::Incompatible { .. }
    );
    Some(
        row()
            .key("connection-band")
            .role("alert")
            .w_full()
            .px(12.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .fill(kit.c.warning.bg)
            .child(glyph(&icons::ALERT, 16.0, kit.c.warning.fg))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(
                        text(title)
                            .font(kit.ty.small_medium)
                            .color(kit.c.warning.fg)
                            .wrap(),
                    )
                    .children(
                        detail.map(|d| text(d).font(kit.ty.small).color(kit.c.warning.fg).wrap()),
                    ),
            )
            .children(action.map(|action| {
                Button::new(action)
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Outline)
                    .on_press(move |state: &mut AppState| match state.page() {
                        Some(page) if reload => page.reload(),
                        _ => state.client.reconnect(),
                    })
                    .build(kit)
                    .key("connection-reconnect")
            })),
    )
}

/// The whole page once the host refused this browser: nothing it showed before may stay.
pub(crate) fn signed_out(state: &AppState, kit: &Kit) -> El {
    let _ = state;
    col()
        .key("signed-out")
        .w_full()
        .h_full()
        .center()
        .padding(24.0)
        .gap(12.0)
        .fill(kit.c.bg_base)
        .child(
            text(t!("This browser was signed out"))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(
            text(t!(
                "To use Ochre here again, create a pairing link in Ochre (Settings > Authorized clients) and open it in this browser."
            ))
            .font(kit.ty.ui)
            .color(kit.c.text_muted)
            .max_w(420.0)
            .wrap(),
        )
        .child(
            Button::new(t!("Try again"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.client.reconnect())
                .build(kit)
                .key("signed-out-retry"),
        )
}

/// "Sign out" for a page (T3 signs a paired browser out from its own list of clients).
pub(crate) fn sign_out_row(state: &AppState, kit: &Kit) -> Option<El> {
    state.page()?;
    Some(crate::settings_view::settings_row(
        kit,
        &t!("Sign out"),
        Some(&t!(
            "Ends this browser's access and deletes the threads and drafts it kept."
        )),
        Button::new(t!("Sign out"))
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .disabled(state.offline())
            .on_press(|state: &mut AppState| {
                if let Some(page) = state.page() {
                    page.sign_out();
                }
            })
            .build(kit)
            .key("access-sign-out"),
    ))
}

pub(crate) fn band(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    if state.host_can_be_away() {
        return away_band(state, kit, overlays);
    }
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
