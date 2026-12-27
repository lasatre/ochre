//! The first-use setup dialog (T3's `VoiceInputSetup.tsx`) and the cloud provider dialog
//! (`CloudVoiceConfiguration.tsx`): download a model once and pick a microphone; or choose a
//! cloud provider, its model (OpenRouter) and its API key.

use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use ochre_i18n::{jsx, t};
use ochre_voice::cloud::{self, Provider};
use ochre_voice::mic::{self, Entry};
use ochre_voice::models::{self, Model};
use ochre_wire::voice::Destination;
use rune::{El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::icons;
use crate::settings_view::owned_select;
use crate::view::glyph;

/// The environment T3 names in its copy; Ochre sends audio from this app itself.
const WHO: &str = "Ochre";

// ---- the setup dialog ----

/// First use of a local model: step 0 downloads it, step 1 picks a microphone.
pub(crate) struct Setup {
    pub(crate) step: u8,
    /// The model offered, by catalog id.
    pub(crate) model: String,
    pub(crate) downloading: bool,
    pub(crate) error: Option<String>,
    pub(crate) loading_microphones: bool,
}

impl Setup {
    pub(crate) fn new(state: &AppState) -> Self {
        let preferred = ochre_voice::language::preferred();
        let chosen = models::choose_setup_model(
            &state.settings.voice.model_id,
            &state.settings.voice.language,
            &preferred,
        );
        let model = chosen.map_or_else(|| state.voice_model().id, |(m, _, _)| m.id);
        Self {
            step: 0,
            model,
            downloading: false,
            error: None,
            loading_microphones: true,
        }
    }
}

impl AppState {
    fn close_voice_setup(&mut self) {
        if let Some(setup) = &self.voice.setup
            && setup.downloading
        {
            let id = setup.model.clone();
            self.voice_cancel_download(&id);
        }
        self.voice.setup = None;
    }

    fn setup_download(&mut self) {
        let Some(setup) = &mut self.voice.setup else {
            return;
        };
        let id = setup.model.clone();
        setup.downloading = true;
        setup.error = None;
        // A model that is already here goes straight on.
        if models::find(&id).is_some_and(|m| self.voice.store.is_ready(&m)) {
            self.voice_download_done(&id, Ok(()));
            return;
        }
        self.voice_download(&id);
    }
}

pub(crate) fn setup_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(setup) = &state.voice.setup else {
        return;
    };
    let model = models::find(&setup.model);
    let (title, description) = if setup.step == 0 {
        (
            t!("Set up voice input"),
            t!(
                "Download a speech model once. Your audio is transcribed on {destination}.",
                destination = t!("Local environment")
            ),
        )
    } else {
        (
            t!("Voice input is ready"),
            t!("Pick a microphone, then start talking."),
        )
    };
    let body = if setup.step == 0 {
        setup_model_step(state, kit, setup, model.as_ref())
    } else {
        setup_microphone_step(state, kit)
    };
    let mut buttons = row().w_full().padding(16.0).gap(8.0).center_y();
    if setup.step == 0 {
        buttons = buttons
            .child(
                Button::new(if model.is_some() {
                    t!("Other models")
                } else {
                    t!("Choose a model")
                })
                .variant(ButtonVariant::Ghost)
                .on_press(|s: &mut AppState| {
                    s.close_voice_setup();
                    s.open_voice_settings();
                })
                .build(kit)
                .key("voice-setup-models"),
            )
            .child(el().grow(1.0));
        if setup.downloading {
            buttons = buttons.child(
                Button::new(jsx!("Cancel download"))
                    .variant(ButtonVariant::Outline)
                    .on_press(|s: &mut AppState| {
                        s.close_voice_setup();
                    })
                    .build(kit)
                    .key("voice-setup-cancel"),
            );
        }
        if model.is_some() {
            let label = if setup.downloading {
                t!("Downloading\u{2026}")
            } else if setup.error.is_some() {
                t!("Try again")
            } else {
                t!("Download model")
            };
            let mut button = Button::new(label).disabled(setup.downloading);
            if !setup.downloading {
                button = button.on_press(|s: &mut AppState| s.setup_download());
            }
            buttons = buttons.child(button.build(kit).key("voice-setup-download"));
        }
    } else {
        buttons = buttons
            .child(
                Button::new(jsx!("Voice settings"))
                    .variant(ButtonVariant::Ghost)
                    .on_press(|s: &mut AppState| {
                        s.voice.setup = None;
                        s.open_voice_settings();
                    })
                    .build(kit)
                    .key("voice-setup-settings"),
            )
            .child(el().grow(1.0))
            .child(
                Button::new(jsx!("Start dictating"))
                    .on_press_tx(|s: &mut AppState, tx: &mut Tx| {
                        s.voice.setup = None;
                        s.voice_start(crate::voice_ui::Target::Composer(None), tx);
                    })
                    .build(kit)
                    .key("voice-setup-start"),
            );
    }
    Dialog::new("voice-setup", title)
        .description(description)
        .width(480.0)
        .fit()
        .open(true)
        .on_close(|s: &mut AppState| s.close_voice_setup())
        .child(col().w_full().px(16.0).py(8.0).child(body))
        .child(buttons)
        .build(kit, overlays);
}

fn setup_model_step(state: &AppState, kit: &Kit, setup: &Setup, model: Option<&Model>) -> El {
    let Some(model) = model else {
        return text(t!(
            "Could not load transcription models. Check the connection and try again."
        ))
        .font(kit.ty.small)
        .color(kit.c.danger.fg)
        .wrap();
    };
    let progress = state.voice.page.downloads.get(&model.id);
    let percent = progress.map(|p| models::download_percent(p.downloaded(), model.size));
    let mut card = col()
        .w_full()
        .padding(12.0)
        .gap(10.0)
        .radius(kit.radius.lg)
        .border(1.0, kit.c.border_muted)
        .fill(kit.c.layer_01)
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .child(
                    text(model.name.clone())
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    text(t!("{size} MB", size = models::megabytes(model.size)))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                ),
        )
        .child(
            text(model.description.clone())
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap(),
        );
    if setup.downloading {
        card = card
            .child(
                col()
                    .key("voice-setup-progress")
                    .role("progressbar")
                    .label(t!("Speech model download progress"))
                    .child(crate::voice_pill::bar(
                        kit,
                        percent.unwrap_or(0) as f32 / 100.0,
                        400.0,
                    )),
            )
            .child(
                text(match (progress.is_some_and(|p| p.verifying()), percent) {
                    (true, _) => t!("Verifying\u{2026}"),
                    (_, None) | (_, Some(0)) => t!("Starting download\u{2026}"),
                    (_, Some(p)) => t!("{progress}% downloaded", progress = p),
                })
                .role("status")
                .font(kit.ty.small)
                .color(kit.c.text_muted),
            );
    }
    col()
        .w_full()
        .gap(8.0)
        .child(card)
        .children(setup.error.as_ref().map(|e| {
            text(e.clone())
                .role("alert")
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap()
        }))
}

fn setup_microphone_step(state: &AppState, kit: &Kit) -> El {
    let order = mic::order(&state.settings.voice.microphones);
    let devices = &state.voice.page.microphones;
    let selected = mic::preferred_id(&order, devices);
    let unavailable = state
        .settings
        .voice
        .microphones
        .first()
        .is_some_and(|first| match first {
            Entry::Device { device_id, .. } => {
                !devices.is_empty() && !devices.iter().any(|d| d.id == *device_id)
            }
            Entry::Default => false,
        });
    let mut items = vec![("system-default".to_owned(), t!("System default"))];
    items.extend(
        devices
            .iter()
            .map(|d| (format!("device:{}", d.id), d.label.clone())),
    );
    let current = selected.map_or_else(|| "system-default".to_owned(), |id| format!("device:{id}"));
    col()
        .w_full()
        .gap(8.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(owned_select(
                    kit,
                    "voice-setup-microphone",
                    &t!("Microphone"),
                    items,
                    current,
                    |s: &mut AppState, id: &str| {
                        let order = mic::order(&s.settings.voice.microphones);
                        let entry = match id.strip_prefix("device:") {
                            Some(device_id) => {
                                let label = s
                                    .voice
                                    .page
                                    .microphones
                                    .iter()
                                    .find(|d| d.id == device_id)
                                    .map(|d| d.label.clone())
                                    .unwrap_or_default();
                                Entry::Device {
                                    device_id: device_id.to_owned(),
                                    label,
                                }
                            }
                            None => Entry::Default,
                        };
                        let next = mic::prefer(&order, entry);
                        s.voice_save(|v| v.microphones = next);
                    },
                ))
                .child(
                    el().key("voice-setup-refresh")
                        .role("button")
                        .label(t!("Refresh microphones"))
                        .help(t!("Refresh microphones"))
                        .focusable(true)
                        .size(28.0, 28.0)
                        .center()
                        .radius(kit.radius.md)
                        .hover(kit.c.hover)
                        .on_press(|s: &mut AppState| s.refresh_voice_microphones())
                        .child(glyph(&icons::REFRESH, 13.0, kit.c.icon_muted)),
                ),
        )
        .children(unavailable.then(|| {
            text(jsx!("That microphone is unplugged. Pick another one."))
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
        }))
        .children(state.voice.page.mic_error.as_ref().map(|e| {
            text(e.clone())
                .role("alert")
                .font(kit.ty.small)
                .color(kit.c.text_muted)
        }))
}

// ---- the cloud dialog ----

/// A cloud provider being set up or managed.
pub(crate) struct CloudDialog {
    pub(crate) provider: Provider,
    /// The provider is already the destination.
    pub(crate) active: bool,
    /// A key is saved.
    pub(crate) saved: bool,
    pub(crate) key: TextEdit,
    pub(crate) reveal: bool,
    pub(crate) model: String,
    pub(crate) search: TextEdit,
    pub(crate) remove: bool,
    pub(crate) error: Option<String>,
}

impl AppState {
    pub(crate) fn open_cloud_dialog(&mut self, provider: Provider) {
        let name = ochre_wire::voice::key_name(provider);
        let (active, model) = match &self.settings.voice.destination {
            Destination::Cloud {
                provider: current,
                model,
            } if *current == provider => (true, model.clone().unwrap_or_default()),
            _ => (false, String::new()),
        };
        // An active provider has a key; the host says for the others a moment after the dialog opens.
        self.voice.page.cloud = Some(CloudDialog {
            provider,
            active,
            saved: active,
            key: TextEdit::default(),
            reveal: false,
            model,
            search: TextEdit::default(),
            remove: false,
            error: None,
        });
        let client = self.client.here().clone();
        self.ask_then(
            async move { crate::client_calls::secret_present(&client, &name).await },
            move |state, saved| {
                if let Some(dialog) = state
                    .voice
                    .page
                    .cloud
                    .as_mut()
                    .filter(|d| d.provider == provider)
                {
                    dialog.saved = saved;
                }
            },
        );
        if provider == Provider::OpenRouter {
            self.voice_load_openrouter();
        }
    }

    fn close_cloud_dialog(&mut self) {
        self.voice.page.cloud = None;
    }

    /// Saves or removes the key and, for "Save and enable", turns the provider on.
    pub(crate) fn cloud_submit(&mut self, remove: bool) {
        let Some(dialog) = self.voice.page.cloud.take() else {
            return;
        };
        let provider = dialog.provider;
        let name = ochre_wire::voice::key_name(provider);
        let typed = dialog.key.text.trim().to_owned();
        let routed = provider == Provider::OpenRouter;
        let op = if remove {
            Some(crate::client_calls::SecretOp::Remove(name))
        } else if !typed.is_empty() {
            Some(crate::client_calls::SecretOp::Set(name, typed))
        } else {
            None
        };
        let client = self.client.here().clone();
        self.ask_then(
            async move {
                match op {
                    Some(op) => crate::client_calls::secrets(&client, vec![op]).await,
                    None => Ok(()),
                }
            },
            move |state, result| {
                if let Err(error) = result {
                    state.voice.page.cloud = Some(CloudDialog {
                        error: Some(error),
                        ..dialog
                    });
                    return;
                }
                if remove {
                    // Without a key the provider cannot be the destination.
                    if matches!(&state.settings.voice.destination, Destination::Cloud { provider: p, .. } if *p == provider)
                    {
                        state.voice_save(|v| v.destination = Destination::Off);
                    }
                    return;
                }
                let model = routed.then(|| dialog.model.clone());
                state.voice_save(|v| {
                    v.destination = Destination::Cloud { provider, model };
                });
            },
        );
    }
}

pub(crate) fn cloud_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(dialog) = &state.voice.page.cloud else {
        return;
    };
    let provider = dialog.provider;
    let (name, company) = (provider.label(), provider.company());
    let routed = provider == Provider::OpenRouter;
    let typed = dialog.key.text.trim();
    let credential_ok = typed.is_empty() || cloud::is_api_key(typed);
    let key_ready = if typed.is_empty() {
        dialog.saved
    } else {
        credential_ok
    };
    let listed: Option<&Vec<cloud::Model>> = match &state.voice.page.openrouter {
        Some(Ok(models)) => Some(models),
        _ => None,
    };
    let model_chosen = cloud::is_model_id(&dialog.model)
        && listed.is_some_and(|l| l.iter().any(|m| m.id == dialog.model));
    let changed_model = dialog.model
        != match &state.settings.voice.destination {
            Destination::Cloud { model: Some(m), .. } => m.clone(),
            _ => String::new(),
        };
    let can_submit = if routed {
        model_chosen && key_ready && (!dialog.active || changed_model || !typed.is_empty())
    } else {
        !typed.is_empty() && credential_ok || (dialog.saved && !dialog.active)
    };
    let title = if dialog.remove {
        t!("Remove the {company} key?", company = company)
    } else if dialog.active {
        if routed {
            t!("Manage OpenRouter dictation")
        } else {
            t!("Manage {company} key", company = company)
        }
    } else {
        t!("Use {name} for dictation?", name = name)
    };
    let description = if dialog.remove {
        t!(
            "Everyone using {name} for dictation on {environment} will lose access.",
            name = name,
            environment = WHO
        )
    } else if dialog.active && !routed {
        t!(
            "Anyone with dictation access to {environment} can use this API key.",
            environment = WHO
        )
    } else if routed {
        t!(
            "After you stop, {environment} sends the recording to OpenRouter. OpenRouter chooses who runs your model. Ochre requests zero data retention; your OpenRouter account may allow safety retention.",
            environment = WHO
        )
    } else {
        t!(
            "After you stop, {environment} sends your recording and vocabulary hints, including project names, to {provider}.",
            environment = WHO,
            provider = company
        )
    };
    let mut body = col().w_full().gap(12.0);
    if !dialog.remove {
        if routed {
            body = body.child(model_picker(state, kit, dialog, listed));
        }
        body = body.child(key_field(state, kit, dialog, credential_ok));
    }
    if let Some(error) = &dialog.error {
        body = body.child(
            text(error.clone())
                .role("alert")
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap(),
        );
    }
    let mut buttons = row().w_full().padding(16.0).gap(8.0).center_y();
    if dialog.saved && (dialog.active || routed) && !dialog.remove {
        buttons = buttons.child(
            Button::new(jsx!("Remove key\u{2026}"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut AppState| {
                    if let Some(d) = &mut s.voice.page.cloud {
                        d.remove = true;
                    }
                })
                .build(kit)
                .key("voice-cloud-remove"),
        );
    }
    buttons = buttons.child(el().grow(1.0)).child(
        Button::new(jsx!("Cancel"))
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .on_press(|s: &mut AppState| s.close_cloud_dialog())
            .build(kit)
            .key("voice-cloud-cancel"),
    );
    if dialog.remove {
        buttons = buttons.child(
            Button::new(jsx!("Remove key"))
                .variant(ButtonVariant::Danger)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut AppState| s.cloud_submit(true))
                .build(kit)
                .key("voice-cloud-remove-confirm"),
        );
    } else {
        let use_saved = !routed && typed.is_empty() && dialog.saved && !dialog.active;
        let label = if routed {
            if dialog.active {
                t!("Save", context = "verb")
            } else {
                t!("Save and enable")
            }
        } else if use_saved {
            t!("Use {name}", name = name)
        } else if dialog.active {
            t!("Save key")
        } else {
            t!("Save and enable")
        };
        buttons = buttons.child(
            Button::new(label)
                .control_size(ControlSize::Small)
                .disabled(!can_submit)
                .on_press(|s: &mut AppState| s.cloud_submit(false))
                .build(kit)
                .key("voice-cloud-save"),
        );
    }
    Dialog::new("voice-cloud", title)
        .description(description)
        .width(448.0)
        .fit()
        .open(true)
        .on_close(|s: &mut AppState| s.close_cloud_dialog())
        .child(col().w_full().px(16.0).py(8.0).child(body))
        .child(buttons)
        .build(kit, overlays);
}

fn key_field(state: &AppState, kit: &Kit, dialog: &CloudDialog, credential_ok: bool) -> El {
    let routed = dialog.provider == Provider::OpenRouter;
    let company = dialog.provider.company();
    let _ = state;
    let help = if !dialog.key.text.trim().is_empty() && !credential_ok {
        t!("Enter an API key, not a URL or secret reference.")
    } else if dialog.active && !routed {
        t!("Updating the key keeps dictation enabled.")
    } else if routed && dialog.saved {
        t!("Leave blank to keep the saved key.")
    } else {
        t!(
            "Anyone with dictation access to {environment} can bill this key.",
            environment = WHO
        )
    };
    col()
        .w_full()
        .gap(6.0)
        .child(
            text(if routed && dialog.saved {
                t!("Replace API key")
            } else {
                t!("API key")
            })
            .font(kit.ty.ui_medium)
            .color(kit.c.text_base),
        )
        .child(
            TextInput::new(&dialog.key)
                .label(t!("{company} API key", company = company))
                .placeholder(t!("Enter API key"))
                .secure()
                .revealed(dialog.reveal)
                .trailing(
                    el().role("button")
                        .label(t!("Reveal webhook token"))
                        .size(24.0, 24.0)
                        .center()
                        .radius(kit.radius.sm)
                        .hover(kit.c.hover)
                        .on_press(|s: &mut AppState| {
                            if let Some(d) = &mut s.voice.page.cloud {
                                d.reveal = !d.reveal;
                            }
                        })
                        .child(glyph(
                            if dialog.reveal {
                                &icons::EYE_OFF
                            } else {
                                &icons::EYE
                            },
                            13.0,
                            kit.c.icon_muted,
                        )),
                )
                .on_edit(|s: &mut AppState| {
                    &mut s
                        .voice
                        .page
                        .cloud
                        .get_or_insert_with(|| CloudDialog {
                            provider: Provider::OpenAi,
                            active: false,
                            saved: false,
                            key: TextEdit::default(),
                            reveal: false,
                            model: String::new(),
                            search: TextEdit::default(),
                            remove: false,
                            error: None,
                        })
                        .key
                })
                .build(kit)
                .key("voice-cloud-key"),
        )
        .child(
            text(help)
                .font(kit.ty.small)
                .color(if !credential_ok {
                    kit.c.danger.fg
                } else {
                    kit.c.text_muted
                })
                .wrap(),
        )
}

fn model_picker(
    state: &AppState,
    kit: &Kit,
    dialog: &CloudDialog,
    listed: Option<&Vec<cloud::Model>>,
) -> El {
    let label = text(jsx!("Model"))
        .font(kit.ty.ui_medium)
        .color(kit.c.text_base);
    let Some(models) = listed else {
        let body: El = match &state.voice.page.openrouter {
            Some(Err(_)) => Button::new(jsx!("Retry loading models"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut AppState| s.voice_load_openrouter())
                .build(kit)
                .key("voice-cloud-retry"),
            _ => text(jsx!("Loading transcription models\u{2026}"))
                .role("status")
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        };
        return col().w_full().gap(6.0).child(label).child(body);
    };
    let needle = ochre_wire::search_fold::fold_search(dialog.search.text.trim());
    let current = &state.settings.voice.destination;
    let delisted = matches!(current, Destination::Cloud { provider: Provider::OpenRouter, model: Some(m) } if !models.iter().any(|x| x.id == *m));
    let mut list = col()
        .key("voice-cloud-models")
        .w_full()
        .max_h(200.0)
        .scroll(rune::ScrollSpec::default())
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_muted);
    let shown: Vec<&cloud::Model> = models
        .iter()
        .filter(|m| {
            needle.is_empty()
                || ochre_wire::search_fold::fold_search(&m.name).contains(&needle)
                || ochre_wire::search_fold::fold_search(&m.id).contains(&needle)
        })
        .collect();
    if shown.is_empty() {
        list = list.child(
            text(jsx!("No transcription model matches."))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .px(10.0)
                .py(8.0),
        );
    }
    for model in shown {
        let id = model.id.clone();
        let chosen = dialog.model == model.id;
        list = list.child(
            row()
                .key(format!("voice-cloud-model-{}", model.id))
                .role("button")
                .label(model.name.clone())
                .focusable(true)
                .w_full()
                .px(10.0)
                .py(6.0)
                .gap(8.0)
                .center_y()
                .fill(if chosen {
                    kit.c.layer_03
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover(kit.c.hover)
                .on_press(move |s: &mut AppState| {
                    if let Some(d) = &mut s.voice.page.cloud {
                        d.model = id.clone();
                    }
                })
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .child(
                            text(model.name.clone())
                                .font(kit.ty.ui)
                                .color(kit.c.text_base)
                                .truncate(),
                        )
                        .child(
                            text(model.id.clone())
                                .font(kit.ty.small)
                                .color(kit.c.text_muted)
                                .truncate(),
                        ),
                )
                .children(chosen.then(|| glyph(&icons::CHECK, 13.0, kit.c.icon_muted))),
        );
    }
    col()
        .w_full()
        .gap(6.0)
        .child(label)
        .child(
            TextInput::new(&dialog.search)
                .label(t!("OpenRouter model"))
                .placeholder(t!("Search transcription models"))
                .on_edit(|s: &mut AppState| {
                    &mut s
                        .voice
                        .page
                        .cloud
                        .get_or_insert_with(|| CloudDialog {
                            provider: Provider::OpenRouter,
                            active: false,
                            saved: false,
                            key: TextEdit::default(),
                            reveal: false,
                            model: String::new(),
                            search: TextEdit::default(),
                            remove: false,
                            error: None,
                        })
                        .search
                })
                .build(kit),
        )
        .child(list)
        .children(delisted.then(|| {
            text(t!(
                "OpenRouter no longer lists {current}. Dictation stays off until you choose another model.",
                current = dialog.model.as_str()
            ))
            .role("alert")
            .font(kit.ty.small)
            .color(kit.c.danger.fg)
            .wrap()
        }))
        .children((!dialog.model.is_empty()).then(|| {
            text(dialog.model.clone())
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .truncate()
        }))
}
