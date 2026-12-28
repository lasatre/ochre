//! SnapShots in the UI (T3's `SnapShotSettings.tsx`, `SnapShotSetupDialog.tsx`,
//! `SnapShotAttachmentDetails.tsx`, `SnapShotCoordinator.tsx`): the settings page, the setup
//! dialog, the global shortcut that captures the window in use and attaches it to the draft, and
//! the details strip on a snapshot's image with its accessibility data. Under Wayland the desktop
//! holds the shortcut and takes the picture; where there is no way the page says so.

use std::sync::Arc;

use crate::dialog::Dialog;
use ochre_i18n::{jsx, msg, t};
#[cfg(not(target_arch = "wasm32"))]
use ochre_wire::snapshot::Captured;
use ochre_wire::snapshot::{DesktopShortcut, Modifier, Skipped, Sound, Source, Support};
use rune::{Color, El, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::settings_view::{owned_select, section, settings_row, switch_row};
use crate::view::glyph;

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

/// A capture the host stored as an attachment.
pub(crate) struct Saved {
    pub(crate) file: String,
    pub(crate) name: String,
    pub(crate) size: u64,
}

/// Stores a capture on the host: the image as an attachment with the captured-window data beside
/// it. Blocks for the transfer; run it off the UI thread.
#[cfg(not(target_arch = "wasm32"))]
fn save_capture(client: &ochre_client::Client, captured: Captured) -> Result<Saved, Skipped> {
    let size = captured.png.len() as u64;
    let file = client
        .save_attachment(&captured.name, &captured.png, Some(&captured.source))
        .map_err(|e| Skipped::Failed(e.message()))?;
    Ok(Saved {
        file,
        name: captured.name,
        size,
    })
}

/// What the app keeps for SnapShots.
#[derive(Default)]
pub(crate) struct SnapShots {
    /// How this machine captures windows; `None` until it was found out.
    support: Option<Support>,
    asked: bool,
    /// The watch for the shortcut, and the modifier it watches (none: the desktop's shortcut).
    hook: Option<(Option<Modifier>, crate::platform::KeyWatch)>,
    /// The keys the desktop gave its shortcut.
    desktop_keys: Option<String>,
    /// Captured-window data by attachment file, read once from its sidecar.
    sources: std::cell::RefCell<std::collections::HashMap<String, Option<Arc<Source>>>>,
    /// The attachment whose accessibility data is open.
    pub(crate) details: Option<String>,
    pub(crate) setup: Option<Setup>,
    /// A capture is running; a second press waits.
    busy: bool,
}

impl SnapShots {
    fn support(&self) -> Option<Support> {
        self.support.or(cfg!(windows).then_some(Support::Keys))
    }
}

impl AppState {
    /// The captured-window data of an attachment, when it is a SnapShot: the sidecar the host
    /// keeps beside the image, read once.
    pub(crate) fn snap_source(&self, file: &str) -> Option<Arc<Source>> {
        if !file.ends_with(".png") {
            return None;
        }
        let mut sources = self.snaps.sources.borrow_mut();
        if let Some(known) = sources.get(file) {
            return known.clone();
        }
        // Asked once: the strip appears when the host has answered.
        sources.insert(file.to_owned(), None);
        drop(sources);
        let (client, file) = (self.client.clone(), file.to_owned());
        self.ask_then(
            {
                let file = file.clone();
                async move { read_snap_source(&client, &file).await }
            },
            move |state, source| {
                state
                    .snaps
                    .sources
                    .borrow_mut()
                    .insert(file, source.map(Arc::new));
            },
        );
        None
    }

    #[cfg(test)]
    pub(crate) fn snap_shot_watched(&self) -> bool {
        self.snaps.hook.is_some()
    }

    /// Starts or stops the keyboard watch to match the settings.
    pub(crate) fn sync_snap_shot_hook(&mut self) {
        // One window listens for the keys, on this computer's word: the state in front.
        if !self.front || !self.own_look() {
            self.snaps.hook = None;
            self.snaps.desktop_keys = None;
            return;
        }
        let Some(support) = self.snaps.support() else {
            self.ask_snap_shot_support();
            return;
        };
        let s = &self.settings.snap_shot;
        let want = match support {
            Support::Keys => Some(Some(s.shortcut)),
            Support::Desktop => Some(None),
            Support::Missing => None,
        }
        .filter(|_| s.enabled);
        if self.snaps.hook.as_ref().map(|(m, _)| *m) == want {
            return;
        }
        self.snaps.hook = None;
        self.snaps.desktop_keys = None;
        let Some(modifier) = want else { return };
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let tell = move |message| {
            if sender.send(message).is_ok() {
                wake();
            }
        };
        let watch = match modifier {
            Some(modifier) => self.platform.watch_modifier_pair(
                modifier.keys(),
                Box::new(move || tell(Incoming::SnapShotPressed)),
            ),
            None => self
                .platform
                .watch_desktop_shortcut(Box::new(move |said| match said {
                    DesktopShortcut::Pressed => tell(Incoming::SnapShotPressed),
                    DesktopShortcut::Keys(keys) => {
                        tell(Incoming::Settings(Box::new(move |state: &mut AppState| {
                            state.snaps.desktop_keys = keys
                        })))
                    }
                })),
        };
        match watch {
            Ok(watch) => self.snaps.hook = Some((modifier, watch)),
            Err(error) => self.error = Some(error),
        }
    }

    /// Finds out once how this machine captures windows, then starts the watch.
    fn ask_snap_shot_support(&mut self) {
        if std::mem::replace(&mut self.snaps.asked, true) {
            return;
        }
        let (platform, sender) = (self.platform.clone(), self.sender.clone());
        let wake = self.wake.clone();
        self.spawn_blocking(move || {
            let support = platform.snap_shot_support();
            let known = Box::new(move |state: &mut AppState| {
                state.snaps.support = Some(support);
                state.sync_snap_shot_hook();
            });
            if sender.send(Incoming::Settings(known)).is_ok() {
                wake();
            }
        });
    }

    /// The shortcut was pressed: capture the window in use, off the UI thread. A browser page
    /// cannot see other windows.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn snap_shot_pressed(&mut self) {}

    /// The shortcut was pressed: capture the window in use, off the UI thread.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn snap_shot_pressed(&mut self) {
        let s = self.settings.snap_shot.clone();
        // The desktop would capture Ochre itself, which it cannot tell from another window.
        let own = self.snaps.support() == Some(Support::Desktop) && self.window_focused;
        if !s.enabled || self.snaps.busy || own || !self.front || !self.own_look() {
            return;
        }
        self.snaps.busy = true;
        if s.play_sound {
            self.platform
                .notify_sound(crate::platform::Cue::SnapShot(s.sound));
        }
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let (platform, client) = (self.platform.clone(), self.client.clone());
        self.spawn_blocking(move || {
            let result = platform
                .capture_foreground(s.include_accessibility, s.flash)
                .and_then(|captured| save_capture(&client, captured));
            if sender
                .send(Incoming::SnapShotTaken(Box::new(result)))
                .is_ok()
            {
                wake();
            }
        });
    }

    /// A capture finished and is stored: it joins the draft and Ochre comes to the front.
    pub(crate) fn snap_shot_taken(&mut self, result: Result<Saved, Skipped>) {
        self.snaps.busy = false;
        match result {
            Ok(Saved { file, name, size }) => {
                self.attached(
                    None,
                    Ok(vec![crate::attachments::Pending { file, name, size }]),
                );
                self.platform.focus_own_window();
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
    let png = copy_file.clone();
    let copy_text = source
        .details()
        .map(|(c, _)| c)
        .unwrap_or_else(|| source.window_title.clone());
    let copy = Button::new(t!("Copy snapshot"))
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Small)
        .on_press(move |state: &mut AppState| {
            let (client, file, text) = (state.client.clone(), png.clone(), copy_text.clone());
            state.ask_while_here(
                async move {
                    client
                        .call::<ochre_wire::method::AssetGet>(
                            ochre_wire::workspace::AssetRef::Attachment { file },
                        )
                        .await
                        .ok()
                        .and_then(|asset| {
                            base64::Engine::decode(
                                &base64::engine::general_purpose::STANDARD,
                                asset.data,
                            )
                            .ok()
                        })
                },
                move |_, tx, bytes| {
                    let mut content = rune::ClipboardContent::new(text);
                    if let Some(image) = bytes.and_then(rune::ClipboardImage::from_png) {
                        content = content.with_image(image);
                    }
                    tx.copy_rich(content);
                },
            );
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
    let support = state.snaps.support().unwrap_or(Support::Missing);
    if support == Support::Missing {
        let why = if cfg!(target_os = "linux") && state.snaps.support.is_some() {
            t!("Your desktop does not let apps capture windows.")
        } else {
            t!("Not supported on this platform.")
        };
        return section(
            kit,
            &t!("SnapShots"),
            "",
            vec![settings_row(kit, &t!("SnapShots"), Some(&why), el())],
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
            .children((s.enabled && support == Support::Keys).then(|| {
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
                    move |state: &mut AppState| {
                        if state.settings.snap_shot.enabled {
                            state.snap_save(|s| s.enabled = false);
                        } else if support == Support::Desktop {
                            // The desktop asks for the shortcut itself.
                            state.snap_save(|s| s.enabled = true);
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
        if support == Support::Keys {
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
        }
        rows.push(if support == Support::Keys {
            settings_row(
                kit,
                &t!("Capture shortcut"),
                Some(&t!(
                    "Capture the window you're using without switching apps."
                )),
                shortcut_select(kit, s.shortcut),
            )
        } else {
            settings_row(
                kit,
                &t!("Capture shortcut"),
                Some(&t!("Change it in your desktop's shortcut settings.")),
                text(
                    state
                        .snaps
                        .desktop_keys
                        .clone()
                        .unwrap_or_else(|| "\u{2014}".to_owned()),
                )
                .font(kit.ty.small)
                .color(kit.c.text_muted),
            )
        });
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
                        state.platform.notify_sound(crate::platform::Cue::SnapShot(
                            state.settings.snap_shot.sound,
                        ));
                    }
                },
            ),
        ));
        if support == Support::Keys {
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

/// The details a snapshot's sidecar file keeps beside its image, read from the host.
pub(crate) async fn read_snap_source(client: &ochre_client::Client, file: &str) -> Option<Source> {
    let asset = client
        .call::<ochre_wire::method::AssetGet>(ochre_wire::workspace::AssetRef::Attachment {
            file: ochre_wire::snapshot::sidecar_name(file),
        })
        .await
        .ok()?;
    let bytes =
        base64::Engine::decode(&base64::engine::general_purpose::STANDARD, asset.data).ok()?;
    ochre_wire::snapshot::parse_source(&bytes)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    fn source() -> Source {
        Source {
            kind: "snap-shot".into(),
            captured_at: "2026-12-15T00:00:00.000Z".into(),
            app_name: "App".into(),
            window_title: "Title".into(),
            accessible_text: None,
            accessibility: None,
            app_icon_data_url: None,
        }
    }

    #[test]
    fn a_capture_is_stored_by_the_host_and_its_data_read_back_through_the_client() {
        let state = crate::browser_ui::tests::state();
        let captured = Captured {
            name: "window.png".into(),
            png: vec![1, 2, 3],
            source: source(),
            bounds: Default::default(),
        };
        let saved = save_capture(&state.client, captured).unwrap();
        assert_eq!((saved.name.as_str(), saved.size), ("window.png", 3));
        // The image is an ordinary attachment; its sidecar answers with the captured data.
        let read = state.block_on(read_snap_source(&state.client, &saved.file));
        assert_eq!(read, Some(source()));
        let plain = state
            .block_on(
                state
                    .client
                    .call::<ochre_wire::method::AttachmentPutMethod>(
                        ochre_wire::workspace::AttachmentPut {
                            name: "shot.png".into(),
                            data: base64::Engine::encode(
                                &base64::engine::general_purpose::STANDARD,
                                [9],
                            ),
                            snap_shot: None,
                        },
                    ),
            )
            .unwrap()
            .file;
        assert!(
            state
                .block_on(read_snap_source(&state.client, &plain))
                .is_none()
        );
        assert!(
            state
                .block_on(read_snap_source(&state.client, "missing.png"))
                .is_none()
        );
    }
}
