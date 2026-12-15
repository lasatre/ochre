//! SnapShots in the UI (T3's `SnapShotSettings.tsx`, `SnapShotSetupDialog.tsx`,
//! `SnapShotAttachmentDetails.tsx`, `SnapShotCoordinator.tsx`): the settings page, the setup
//! dialog, the global shortcut that captures the window in use and attaches it to the draft, and
//! the details strip on a snapshot's image with its accessibility data. Windows only; elsewhere
//! the page says it is not supported.

use std::sync::Arc;

use ochre_engine::snapshot::{Captured, Skipped, Source};
use ochre_i18n::{jsx, msg, t};
use ochre_wire::snapshot::{Modifier, Sound};
use rune::{Color, El, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, Kit};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::settings_view::{owned_select, section, settings_row, switch_row};
use crate::view::glyph;

/// Whether this build can capture windows.
pub(crate) const SUPPORTED: bool = cfg!(windows);

/// T3's `snapShotModifierPairLabel` for Windows and Linux.
pub(crate) fn pair_label(modifier: Modifier) -> String {
    let name = match modifier {
        Modifier::Shift => "Shift",
        Modifier::Meta => "Super",
        Modifier::Control => "Ctrl",
        Modifier::Alt => "Alt",
    };
    format!("{name} + {name}")
}

fn modifier_id(modifier: Modifier) -> &'static str {
    match modifier {
        Modifier::Shift => "shift",
        Modifier::Meta => "meta",
        Modifier::Control => "control",
        Modifier::Alt => "alt",
    }
}

fn modifier_of(id: &str) -> Modifier {
    Modifier::ALL
        .into_iter()
        .find(|m| modifier_id(*m) == id)
        .unwrap_or_default()
}

/// The steps of T3's setup dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Access,
    Shortcut,
}

/// The open setup dialog: where it is, and whether capture was already on when it opened (T3's
/// `wasEnabled`: closing early turns it back off if it was not).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Setup {
    pub(crate) step: Step,
    pub(crate) was_enabled: bool,
}

/// What the app keeps for SnapShots.
#[derive(Default)]
pub(crate) struct SnapShots {
    /// The keyboard watch, and the modifier it watches.
    hook: Option<(Modifier, ochre_os::KeyWatch)>,
    /// Captured-window data by attachment file, read once from its sidecar.
    sources: std::cell::RefCell<std::collections::HashMap<String, Option<Arc<Source>>>>,
    /// The attachment whose accessibility data is open.
    pub(crate) details: Option<String>,
    pub(crate) setup: Option<Setup>,
    /// A capture is running; a second press waits.
    busy: bool,
}

impl AppState {
    /// The captured-window data of an attachment, when it is a SnapShot.
    pub(crate) fn snap_source(&self, file: &str) -> Option<Arc<Source>> {
        if !file.ends_with(".png") {
            return None;
        }
        self.snaps
            .sources
            .borrow_mut()
            .entry(file.to_owned())
            .or_insert_with(|| {
                ochre_engine::snapshot::read_source(&self.ochre.attachments_dir(), file)
                    .map(Arc::new)
            })
            .clone()
    }

    /// Starts or stops the keyboard watch to match the settings.
    pub(crate) fn sync_snap_shot_hook(&mut self) {
        let s = &self.settings.snap_shot;
        let want = (SUPPORTED && s.enabled).then_some(s.shortcut);
        if self.snaps.hook.as_ref().map(|(m, _)| *m) == want {
            return;
        }
        self.snaps.hook = None;
        let Some(modifier) = want else { return };
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        match ochre_os::watch_modifier_pair(modifier.keys(), move || {
            if sender.send(Incoming::SnapShotPressed).is_ok() {
                wake();
            }
        }) {
            Ok(watch) => self.snaps.hook = Some((modifier, watch)),
            Err(error) => self.error = Some(error),
        }
    }

    /// The shortcut was pressed: capture the window in use, off the UI thread.
    pub(crate) fn snap_shot_pressed(&mut self) {
        let s = self.settings.snap_shot.clone();
        if !s.enabled || self.snaps.busy {
            return;
        }
        self.snaps.busy = true;
        if s.play_sound {
            crate::notify_ui::play_snap_shot_sound(s.sound);
        }
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let _capture = self.rt.spawn_blocking(move || {
            let result = ochre_engine::snapshot::capture_foreground(s.include_accessibility);
            if s.flash
                && let Ok(captured) = &result
            {
                ochre_os::flash(captured.bounds);
            }
            if sender
                .send(Incoming::SnapShotTaken(Box::new(result)))
                .is_ok()
            {
                wake();
            }
        });
    }

    /// A capture finished: it joins the draft and Ochre comes to the front.
    pub(crate) fn snap_shot_taken(&mut self, result: Result<Captured, Skipped>) {
        self.snaps.busy = false;
        match result {
            Ok(captured) => {
                let ochre = self.ochre.clone();
                let name = captured.name.clone();
                match ochre.save_snap_shot(&captured) {
                    Ok(file) => {
                        let size = captured.png.len() as u64;
                        self.attached(
                            None,
                            Ok(vec![crate::attachments::Pending { file, name, size }]),
                        );
                        ochre_os::focus_own_window();
                    }
                    Err(error) => self.say(error.to_string()),
                }
            }
            // Pressing the shortcut over Ochre itself, or with nothing focused, captures nothing.
            Err(Skipped::NoWindow | Skipped::OwnWindow) => {}
            Err(Skipped::Failed(message)) => self.say(message),
        }
    }

    fn snap_save(&mut self, change: impl FnOnce(&mut ochre_wire::snapshot::SnapShotSettings)) {
        change(&mut self.settings.snap_shot);
        self.save_settings();
    }

    fn open_snap_setup(&mut self, step: Step) {
        let was_enabled = self.settings.snap_shot.enabled;
        self.snaps.setup = Some(Setup { step, was_enabled });
    }

    /// Closes the setup dialog; leaving early turns capture back off if it was off before.
    fn close_snap_setup(&mut self, completed: bool) {
        if let Some(setup) = self.snaps.setup.take()
            && !setup.was_enabled
            && !completed
        {
            self.snap_save(|s| s.enabled = false);
        }
    }
}

// ---- the details strip on a snapshot's image ----

/// T3's `SnapShotAttachmentDetails`: app name and window title over the image's lower edge, and
/// the button that opens its accessibility data.
pub(crate) fn details_strip(
    file: &str,
    source: &Source,
    icon: Option<rune::Pixels>,
    kit: &Kit,
) -> El {
    let includes = source.includes_accessibility();
    let file = file.to_owned();
    let label = if includes {
        t!("View accessibility data")
    } else {
        t!("No accessibility data")
    };
    let letter: String = source
        .app_name
        .chars()
        .take(1)
        .collect::<String>()
        .to_uppercase();
    let title = if source.window_title.is_empty() {
        t!("Captured window")
    } else {
        source.window_title.clone()
    };
    row()
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .items_end()
        .child(
            row()
                .w_full()
                .gap(6.0)
                .px(10.0)
                .pb(8.0)
                .pt(24.0)
                .center_y()
                .fill(Color::BLACK.alpha(0.6))
                .child(match icon {
                    // T3 shows the app's own icon, and its first letter without one.
                    Some(pixels) => el()
                        .size(28.0, 28.0)
                        .radius(6.0)
                        .pixels_fit(&pixels, rune::SurfaceFit::Fit),
                    None => el()
                        .size(28.0, 28.0)
                        .center()
                        .radius(6.0)
                        .fill(Color::WHITE.alpha(0.2))
                        .child(text(letter).font(kit.ty.small).color(Color::WHITE)),
                })
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(
                                    text(source.app_name.clone())
                                        .font(kit.ty.small)
                                        .color(Color::WHITE)
                                        .shrink()
                                        .min_w(0.0)
                                        .truncate(),
                                )
                                .child(
                                    el().key(format!("snap-contents-{file}"))
                                        .role("button")
                                        .label(label.clone())
                                        .help(label)
                                        .size(18.0, 18.0)
                                        .center()
                                        .radius(9.0)
                                        .fill(Color::BLACK.alpha(0.5))
                                        .hover(Color::BLACK.alpha(0.7))
                                        .on_press(move |state: &mut AppState| {
                                            state.snaps.details = Some(file.clone());
                                        })
                                        .child(glyph(
                                            if includes {
                                                &icons::PILCROW
                                            } else {
                                                &icons::CAMERA
                                            },
                                            12.0,
                                            Color::WHITE,
                                        )),
                                ),
                        )
                        .child(
                            text(title)
                                .font(kit.ty.small)
                                .color(Color::WHITE.alpha(0.7))
                                .truncate(),
                        ),
                ),
        )
}

/// T3's accessibility-data popover, as a dialog: the tree as JSON (or the flat text), with a copy
/// button for the snapshot.
pub(crate) fn details_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(file) = &state.snaps.details else {
        return;
    };
    let Some(source) = state.snap_source(file) else {
        return;
    };
    let body: El = match source.details() {
        Some((content, _json)) => text(content)
            .font(kit.ty.mono)
            .color(kit.c.text_base)
            .wrap()
            .selectable(true),
        None if source.includes_accessibility() => text(jsx!(
            "Structured accessibility elements were included, but they have no readable names or values."
        ))
        .font(kit.ty.small)
        .color(kit.c.text_muted)
        .wrap(),
        None => text(jsx!(
            "The app or capture backend did not provide verified accessibility data."
        ))
        .font(kit.ty.small)
        .color(kit.c.text_muted)
        .wrap(),
    };
    let copy_file = file.clone();
    let png = state.ochre.attachments_dir().join(file);
    let copy_text = source
        .details()
        .map(|(c, _)| c)
        .unwrap_or_else(|| source.window_title.clone());
    let copy = Button::new(t!("Copy snapshot"))
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press_tx(move |_: &mut AppState, tx: &mut Tx| {
            let image = std::fs::read(&png)
                .ok()
                .and_then(rune::ClipboardImage::from_png);
            let mut content = rune::ClipboardContent::new(copy_text.clone());
            if let Some(image) = image {
                content = content.with_image(image);
            }
            tx.copy_rich(content);
        })
        .build(kit)
        .key(format!("snap-copy-{copy_file}"));
    Dialog::new("snap-shot-details", t!("Accessibility data"))
        .width(560.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.snaps.details = None)
        .child(
            col()
                .w_full()
                .max_h(420.0)
                .padding(16.0)
                .gap(8.0)
                .scroll(rune::ScrollSpec::default())
                .child(body),
        )
        .child(
            row()
                .w_full()
                .padding(16.0)
                .gap(8.0)
                .justify_end()
                .child(copy),
        )
        .build(kit, overlays);
}

// ---- the settings page ----

/// T3's SnapShots settings page.
pub(crate) fn page(state: &AppState, kit: &Kit) -> El {
    if !SUPPORTED {
        return section(
            kit,
            &t!("SnapShots"),
            "",
            vec![settings_row(
                kit,
                &t!("SnapShots"),
                Some(&t!("Not supported on this platform.")),
                el(),
            )],
        );
    }
    let s = &state.settings.snap_shot;
    let mut rows = vec![settings_row(
        kit,
        &t!("SnapShots"),
        Some(&t!("Capture a window and attach it to your current draft.")),
        row()
            .gap(8.0)
            .center_y()
            .children(s.enabled.then(|| {
                Button::new(t!("Manage capture"))
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Outline)
                    .on_press(|state: &mut AppState| state.open_snap_setup(Step::Shortcut))
                    .build(kit)
                    .key("snap-manage")
            }))
            .child(
                switch_row(
                    &t!("Enable snapshots"),
                    s.enabled,
                    |state: &mut AppState| {
                        if state.settings.snap_shot.enabled {
                            state.snap_save(|s| s.enabled = false);
                        } else {
                            // T3's wizard opens on first enable; closing it early undoes it.
                            state.snap_save(|s| s.enabled = true);
                            state.snaps.setup = Some(Setup {
                                step: Step::Access,
                                was_enabled: false,
                            });
                        }
                    },
                )
                .build(kit),
            ),
    )];
    if s.enabled {
        let sounds = vec![
            (
                "off".to_owned(),
                msg!("Off", context = "snapshot sound turned off").text(),
            ),
            ("soft-pop".to_owned(), t!("Whoosh")),
            (
                "camera-shutter".to_owned(),
                msg!("Click", context = "name of a camera-shutter sound").text(),
            ),
        ];
        let current = if !s.play_sound {
            "off"
        } else if s.sound == Sound::SoftPop {
            "soft-pop"
        } else {
            "camera-shutter"
        };
        rows.push(settings_row(
            kit,
            &t!("Include app text"),
            Some(&t!(
                "Include text and controls when the app makes them available."
            )),
            switch_row(
                &t!("Include app text in snapshots"),
                s.include_accessibility,
                |state: &mut AppState| {
                    state.snap_save(|s| s.include_accessibility = !s.include_accessibility)
                },
            )
            .build(kit),
        ));
        rows.push(settings_row(
            kit,
            &t!("Capture shortcut"),
            Some(&t!(
                "Capture the window you're using without switching apps."
            )),
            shortcut_select(kit, s.shortcut),
        ));
        rows.push(settings_row(
            kit,
            &t!("Capture sound"),
            Some(&t!("Choose the sound played when capture starts.")),
            owned_select(
                kit,
                "settings-snap-shot-sound",
                &t!("Capture sound"),
                sounds,
                current.to_owned(),
                |state: &mut AppState, id: &str| {
                    state.snap_save(|s| match id {
                        "off" => s.play_sound = false,
                        "camera-shutter" => {
                            s.play_sound = true;
                            s.sound = Sound::CameraShutter;
                        }
                        _ => {
                            s.play_sound = true;
                            s.sound = Sound::SoftPop;
                        }
                    });
                    if state.settings.snap_shot.play_sound {
                        crate::notify_ui::play_snap_shot_sound(state.settings.snap_shot.sound);
                    }
                },
            ),
        ));
        rows.push(settings_row(
            kit,
            &t!("Capture flash"),
            Some(&t!("Show a gentle cue on the captured window.")),
            switch_row(
                &t!("Flash captured window"),
                s.flash,
                |state: &mut AppState| state.snap_save(|s| s.flash = !s.flash),
            )
            .build(kit),
        ));
    }
    section(kit, &t!("SnapShots"), "", rows)
}

fn shortcut_select(kit: &Kit, current: Modifier) -> El {
    owned_select(
        kit,
        "settings-snap-shot-shortcut",
        &t!("Capture shortcut"),
        Modifier::ALL
            .into_iter()
            .map(|m| (modifier_id(m).to_owned(), pair_label(m)))
            .collect(),
        modifier_id(current).to_owned(),
        |state: &mut AppState, id: &str| state.snap_save(|s| s.shortcut = modifier_of(id)),
    )
}

// ---- the setup dialog ----

/// T3's two-step setup dialog: access (nothing to allow on Windows) and the shortcut.
pub(crate) fn setup_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(setup) = state.snaps.setup else {
        return;
    };
    let shortcut_step = setup.step == Step::Shortcut;
    let (title, description) = if shortcut_step {
        (
            t!("Choose your shortcut"),
            t!("Press both keys of the pair together. Pick the pair here."),
        )
    } else {
        (t!("Capture is ready"), t!("Next, choose your shortcut."))
    };
    let steps = row()
        .w_full()
        .px(16.0)
        .gap(16.0)
        .child(step_label(
            msg!("Access", context = "setup step: capture permissions").text(),
            setup.step == Step::Access,
            kit,
        ))
        .child(step_label(
            msg!("Shortcut", context = "setup step: keyboard shortcut").text(),
            shortcut_step,
            kit,
        ));
    let body = if shortcut_step {
        col()
            .w_full()
            .px(16.0)
            .py(8.0)
            .child(shortcut_select(kit, state.settings.snap_shot.shortcut))
    } else {
        col().w_full()
    };
    let mut buttons = row().w_full().padding(16.0).gap(8.0).justify_end();
    if shortcut_step {
        buttons = buttons.child(
            Button::new(t!("Back"))
                .variant(ButtonVariant::Ghost)
                .on_press(|state: &mut AppState| {
                    if let Some(setup) = &mut state.snaps.setup {
                        setup.step = Step::Access;
                    }
                })
                .build(kit),
        );
    }
    buttons = buttons.child(
        Button::new(if setup.was_enabled {
            t!("Close")
        } else {
            t!("Finish later")
        })
        .variant(ButtonVariant::Ghost)
        .on_press(|state: &mut AppState| state.close_snap_setup(false))
        .build(kit),
    );
    buttons = buttons.child(if shortcut_step {
        Button::new(t!("Done"))
            .on_press(|state: &mut AppState| state.close_snap_setup(true))
            .build(kit)
            .key("snap-setup-done")
    } else {
        Button::new(t!("Continue"))
            .on_press(|state: &mut AppState| {
                if let Some(setup) = &mut state.snaps.setup {
                    setup.step = Step::Shortcut;
                }
            })
            .build(kit)
            .key("snap-setup-continue")
    });
    Dialog::new("snap-shot-setup", t!("Set up snapshots"))
        .description(description)
        .width(480.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.close_snap_setup(false))
        .child(steps)
        .child(
            col()
                .w_full()
                .px(16.0)
                .py(8.0)
                .child(text(title).font(kit.ty.ui_medium).color(kit.c.text_base)),
        )
        .child(body)
        .child(buttons)
        .build(kit, overlays);
}

fn step_label(label: String, active: bool, kit: &Kit) -> El {
    text(label).font(kit.ty.small).color(if active {
        kit.c.text_base
    } else {
        kit.c.text_muted
    })
}
