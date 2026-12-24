//! T3's `DatabaseStorageNotice`: Settings offers to reclaim the space a database still holds
//! once it has at least 1 GiB of freed pages. Changed for Ochre: one database, no per-machine
//! rows, no copyable command, and "restart" is Ochre's next start (the request waits until
//! the app is quit and opened again).

use crate::dialog::Dialog;
use ochre_i18n::{jsx, t};
use ochre_wire::method;
use ochre_wire::reclaim::DatabaseStorage;
use rune::{El, el, row};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::settings_view::{section, settings_row};

#[derive(Default)]
pub(crate) struct DatabaseNotice {
    pub(crate) storage: Option<DatabaseStorage>,
    pub(crate) confirming: bool,
}

fn format_gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}

impl AppState {
    /// Reads the database's page counts and the repair markers (Settings opens, or one changes).
    pub(crate) fn refresh_database_storage(&mut self) {
        self.call_then::<method::DatabaseStorageMethod>(Default::default(), |state, answer| {
            state.database_notice.storage = answer.ok();
        });
    }

    pub(crate) fn request_reclaim(&mut self) {
        self.database_notice.confirming = false;
        let Some(storage) = self.database_notice.storage.clone() else {
            return;
        };
        self.call_then::<method::DatabaseReclaimRequest>(
            Default::default(),
            move |state, answer| state.reclaim_requested(&storage, answer.map(|_| ())),
        );
    }

    fn reclaim_requested(&mut self, storage: &DatabaseStorage, answer: Result<(), String>) {
        match answer {
            Ok(_) => self.toast(
                t!(
                    "Reclaiming {amount}",
                    amount = format_gib(storage.status.reclaimable_bytes)
                ),
                Some(t!(
                    "Quit and reopen Ochre to start. It is back in about {minutes} min.",
                    minutes = storage.minutes()
                )),
                false,
                ochre_wire::source_control::Cta::None,
            ),
            Err(reason) => self.toast(
                t!("Could not reclaim space"),
                Some(reason.to_string()),
                true,
                ochre_wire::source_control::Cta::None,
            ),
        }
        self.refresh_database_storage();
    }
}

/// Nothing when the database holds under 1 GiB of freed pages, or the person dismissed it.
pub(crate) fn section_if_recommended(
    state: &AppState,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> Option<El> {
    let storage = state.database_notice.storage.as_ref()?;
    if !storage.recommended() || storage.dismissed {
        return None;
    }
    let amount = format_gib(storage.status.reclaimable_bytes);
    let minutes = storage.minutes();
    let description = if storage.requested {
        t!(
            "Quit and reopen Ochre to reclaim this space. It will be offline for about {minutes} min.",
            minutes = minutes
        )
    } else if let Some(reason) = &storage.failure {
        t!("The last attempt failed: {reason}", reason = reason.clone())
    } else {
        t!(
            "Ochre rebuilds its database the next time it starts. It will be offline for about {minutes} min.",
            minutes = minutes
        )
    };
    let control = if storage.requested {
        Button::new(jsx!("Cancel"))
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .on_press(|state: &mut AppState| {
                state.call_then::<method::DatabaseReclaimCancel>(Default::default(), |state, _| {
                    state.refresh_database_storage()
                });
            })
            .build(kit)
            .key("settings-reclaim-cancel")
    } else {
        row()
            .gap(6.0)
            .center_y()
            .flex_wrap()
            .child(
                Button::new(t!("Reclaim"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(|state: &mut AppState| state.database_notice.confirming = true)
                    .build(kit)
                    .key("settings-reclaim"),
            )
            .child(
                Button::new(jsx!("Dismiss"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(|state: &mut AppState| {
                        state.call_then::<method::DatabaseNoticeDismiss>(
                            Default::default(),
                            |state, _| state.refresh_database_storage(),
                        );
                    })
                    .build(kit)
                    .key("settings-reclaim-dismiss"),
            )
    };
    if state.database_notice.confirming {
        let close = |state: &mut AppState| state.database_notice.confirming = false;
        let footer = row()
            .w_full()
            .padding(16.0)
            .gap(8.0)
            .center_y()
            .child(el().grow(1.0))
            .child(
                Button::new(jsx!("Cancel"))
                    .variant(ButtonVariant::Outline)
                    .on_press(close)
                    .build(kit),
            )
            .child(
                Button::new(t!("Reclaim on next start"))
                    .on_press(|state: &mut AppState| state.request_reclaim())
                    .build(kit)
                    .key("settings-reclaim-confirm"),
            );
        Dialog::new(
            "settings-reclaim-dialog",
            t!("Reclaim {amount}?", amount = amount.clone()),
        )
            .description(t!(
                "Ochre stops, rebuilds its database, and starts again once you quit and reopen it. It will be offline for about {minutes} min. Running agents stop when it quits.",
                minutes = minutes
            ))
            .width(520.0)
            .fit()
            .open(true)
            .on_close(close)
            .child(footer)
            .build(kit, overlays);
    }
    Some(section(
        kit,
        &t!("Database"),
        &t!("This database still holds space freed by history cleanup."),
        vec![settings_row(
            kit,
            &t!("{amount} on this computer", amount = amount),
            Some(&description),
            control,
        )],
    ))
}
