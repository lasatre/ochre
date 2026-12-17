//! T3's text generators on the Providers page (`TextGeneratorsSettings.tsx`): an OpenAI
//! compatible or Anthropic endpoint with its own key, added, edited, listed by model and
//! removed. The text generation model picker offers the models of the ones that are on.

use ochre_i18n::{jsx, t};
use ochre_wire::text_generators::{GeneratorKind, SERVICES, TextGenerator};
use rune::{El, TextEdit, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Dialog, Kit, Switch, TextInput};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::settings_view::{owned_select, plain_row, section};

/// The dialog that adds or edits a generator.
pub(crate) struct Editor {
    /// The generator being edited; `None` adds one.
    id: Option<String>,
    service: String,
    base_url: TextEdit,
    key: TextEdit,
    name: TextEdit,
    error: Option<String>,
    busy: bool,
    reveal: bool,
}

/// The models a generator lists.
pub(crate) struct Listing {
    name: String,
    result: Option<Result<Vec<String>, String>>,
    query: TextEdit,
}

#[derive(Default)]
pub(crate) struct Generators {
    editor: Option<Box<Editor>>,
    removing: Option<String>,
    listing: Option<Box<Listing>>,
    /// The models each generator lists, read when it was picked for the text generation model.
    cache: std::collections::BTreeMap<String, Vec<String>>,
}

impl Generators {
    pub(crate) fn models(&self, id: &str) -> Option<&[String]> {
        self.cache.get(id).map(Vec::as_slice)
    }
}

fn display_name(g: &TextGenerator) -> String {
    if !g.name.trim().is_empty() {
        return g.name.clone();
    }
    match g.kind {
        GeneratorKind::Anthropic => "Anthropic".to_owned(),
        GeneratorKind::OpenaiCompatible => g
            .base_url
            .split("//")
            .nth(1)
            .and_then(|rest| rest.split('/').next())
            .unwrap_or("OpenAI-compatible")
            .to_owned(),
    }
}

impl AppState {
    fn open_generator_editor(&mut self, existing: Option<&TextGenerator>) {
        let service = existing
            .and_then(|g| {
                SERVICES
                    .iter()
                    .find(|(id, _, kind, base)| {
                        *id != "custom" && *kind == g.kind && *base == g.base_url
                    })
                    .map(|s| s.0.to_owned())
            })
            .unwrap_or_else(|| {
                if existing.is_some() {
                    "custom".into()
                } else {
                    "openai".into()
                }
            });
        let base = existing.map_or_else(|| SERVICES[0].3.to_owned(), |g| g.base_url.clone());
        self.extra.generators.editor = Some(Box::new(Editor {
            id: existing.map(|g| g.id.clone()),
            service,
            base_url: crate::app::seeded_edit(Some(&base)),
            key: TextEdit::default(),
            name: crate::app::seeded_edit(existing.map(|g| g.name.as_str())),
            error: None,
            busy: false,
            reveal: false,
        }));
    }

    /// Checks the service answers with this key, then saves the generator (T3's "Connect").
    fn connect_generator(&mut self) {
        let Some(editor) = self.extra.generators.editor.as_mut() else {
            return;
        };
        if editor.busy {
            return;
        }
        let kind = SERVICES
            .iter()
            .find(|s| s.0 == editor.service)
            .map_or(GeneratorKind::OpenaiCompatible, |s| s.2);
        let base_url = match ochre_wire::text_generators::check_base_url(&editor.base_url.text) {
            Ok(url) => url,
            Err(error) => {
                editor.error = Some(error);
                return;
            }
        };
        let typed = editor.key.text.trim().to_owned();
        let id = editor.id.clone();
        let name = editor.name.text.trim().to_owned();
        let key_needed = !matches!(editor.service.as_str(), "ollama" | "custom") && id.is_none();
        if key_needed && typed.is_empty() {
            editor.error = Some(t!("Enter an API key."));
            return;
        }
        editor.busy = true;
        editor.error = None;
        let client = self.client.clone();
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let _task = self.rt.spawn(async move {
            let checked = list_models(
                &client,
                kind,
                &base_url,
                id.clone(),
                (!typed.is_empty()).then_some(typed.clone()),
            )
            .await;
            let outcome: Box<dyn FnOnce(&mut AppState) + Send> =
                Box::new(move |state| match checked {
                    Ok(_) => {
                        let generator = TextGenerator {
                            id: id.unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string()),
                            kind,
                            name,
                            base_url,
                            enabled: true,
                        };
                        match state.call_engine::<ochre_wire::method::TextGeneratorSave>(
                            ochre_wire::text_generators::SaveGenerator {
                                generator,
                                key: (!typed.is_empty()).then_some(typed),
                            },
                        ) {
                            Ok(_) => {
                                state.settings = state.read_settings();
                                state.extra.generators.editor = None;
                            }
                            Err(error) => {
                                if let Some(editor) = state.extra.generators.editor.as_mut() {
                                    editor.busy = false;
                                    editor.error = Some(error);
                                }
                            }
                        }
                    }
                    Err(error) => {
                        if let Some(editor) = state.extra.generators.editor.as_mut() {
                            editor.busy = false;
                            editor.error = Some(error);
                        }
                    }
                });
            if sender.send(Incoming::Settings(outcome)).is_ok() {
                wake();
            }
        });
    }

    /// Lists a generator's models for the text generation model picker.
    pub(crate) fn load_generator_models(&mut self, id: &str) {
        let Some(generator) = self
            .settings
            .text_generators
            .iter()
            .find(|g| g.id == id)
            .cloned()
        else {
            return;
        };
        let client = self.client.clone();
        let id = id.to_owned();
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let _task = self.rt.spawn(async move {
            let listed = list_models(
                &client,
                generator.kind,
                &generator.base_url,
                Some(id.clone()),
                None,
            )
            .await;
            let apply: Box<dyn FnOnce(&mut AppState) + Send> = Box::new(move |state| {
                if let Ok(models) = listed {
                    state.extra.generators.cache.insert(id, models);
                }
            });
            if sender.send(Incoming::Settings(apply)).is_ok() {
                wake();
            }
        });
    }

    fn show_generator_models(&mut self, generator: &TextGenerator) {
        self.extra.generators.listing = Some(Box::new(Listing {
            name: display_name(generator),
            result: None,
            query: TextEdit::default(),
        }));
        let (kind, base_url) = (generator.kind, generator.base_url.clone());
        let (client, id) = (self.client.clone(), generator.id.clone());
        let (sender, wake) = (self.sender.clone(), self.wake.clone());
        let _task = self.rt.spawn(async move {
            let listed = list_models(&client, kind, &base_url, Some(id), None).await;
            let apply: Box<dyn FnOnce(&mut AppState) + Send> = Box::new(move |state| {
                if let Some(listing) = state.extra.generators.listing.as_mut() {
                    listing.result = Some(listed);
                }
            });
            if sender.send(Incoming::Settings(apply)).is_ok() {
                wake();
            }
        });
    }
}

/// The model ids a service lists; the host fetches them with the typed key, else the saved one.
async fn list_models(
    client: &ochre_client::Client,
    kind: GeneratorKind,
    base_url: &str,
    id: Option<String>,
    key: Option<String>,
) -> Result<Vec<String>, String> {
    client
        .call::<ochre_wire::method::TextGeneratorModels>(ochre_wire::text_generators::ListModels {
            kind,
            base_url: base_url.to_owned(),
            id,
            key,
        })
        .await
        .map(|ids| ids.models)
        .map_err(|e| e.message())
}

/// The Text generators section.
pub(crate) fn section_of(state: &AppState, kit: &Kit) -> El {
    let generators = &state.settings.text_generators;
    let mut rows: Vec<El> = Vec::new();
    if generators.is_empty() {
        rows.push(plain_row(
            kit,
            &t!("No text generators yet"),
            Some(&t!(
                "Add a model API to write thread titles, commit messages, and other short text without starting a coding agent."
            )),
            el(),
        ));
    }
    for generator in generators {
        let id = generator.id.clone();
        let name = display_name(generator);
        let action = |key: String, label: String, icon: &'static rune::Icon, danger: bool| {
            el().key(key)
                .role("button")
                .label(label.clone())
                .help(label)
                .focusable(true)
                .size(28.0, 28.0)
                .center()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .child(rune::icon(icon, 14.0).color(if danger {
                    kit.c.danger.fg
                } else {
                    kit.c.icon_muted
                }))
        };
        let (edit_id, models_id, remove_id) = (id.clone(), id.clone(), id.clone());
        let controls = row()
            .gap(4.0)
            .center_y()
            .child(
                action(
                    format!("generator-edit-{id}"),
                    t!("Edit {name}", name = name.as_str()),
                    &icons::PENCIL,
                    false,
                )
                .on_press(move |state: &mut AppState| {
                    let found = state
                        .settings
                        .text_generators
                        .iter()
                        .find(|g| g.id == edit_id)
                        .cloned();
                    state.open_generator_editor(found.as_ref());
                }),
            )
            .child(
                action(
                    format!("generator-models-{id}"),
                    jsx!("Show models"),
                    &icons::LIST,
                    false,
                )
                .on_press(move |state: &mut AppState| {
                    if let Some(g) = state
                        .settings
                        .text_generators
                        .iter()
                        .find(|g| g.id == models_id)
                        .cloned()
                    {
                        state.show_generator_models(&g);
                    }
                }),
            )
            .child(
                action(
                    format!("generator-remove-{id}"),
                    jsx!("Remove"),
                    &icons::TRASH,
                    true,
                )
                .on_press(move |state: &mut AppState| {
                    state.extra.generators.removing = Some(remove_id.clone());
                }),
            )
            .child(
                Switch::new(generator.enabled)
                    .web()
                    .label(t!("Enable {name}", name = name.as_str()))
                    .hide_label()
                    .on_toggle({
                        let id = id.clone();
                        move |state: &mut AppState| {
                            if let Some(g) = state
                                .settings
                                .text_generators
                                .iter_mut()
                                .find(|g| g.id == id)
                            {
                                g.enabled = !g.enabled;
                            }
                            state.save_settings();
                        }
                    })
                    .build(kit),
            );
        let kind = match generator.kind {
            GeneratorKind::Anthropic => "Anthropic",
            GeneratorKind::OpenaiCompatible => "OpenAI-compatible",
        };
        rows.push(plain_row(
            kit,
            &name,
            Some(&format!(
                "{}{kind} \u{b7} {}",
                if generator.enabled { "" } else { "Off \u{b7} " },
                generator.base_url
            )),
            controls,
        ));
    }
    let add = Button::new(jsx!("Add generator"))
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Outline)
        .on_press(|state: &mut AppState| state.open_generator_editor(None))
        .build(kit)
        .key("generator-add");
    col()
        .w_full()
        .gap(8.0)
        .child(row().w_full().justify_end().child(add))
        .child(section(kit, &t!("Text generators"), "", rows))
}

pub(crate) fn dialogs(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    editor_dialog(state, kit, overlays);
    remove_dialog(state, kit, overlays);
    models_dialog(state, kit, overlays);
}

fn editor_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(editor) = state.extra.generators.editor.as_deref() else {
        return;
    };
    let services: Vec<(String, String)> = SERVICES
        .iter()
        .map(|(id, label, _, _)| {
            (
                (*id).to_owned(),
                if *id == "custom" {
                    t!("Custom")
                } else {
                    (*label).to_owned()
                },
            )
        })
        .collect();
    let field = |label: String, control: El| {
        col()
            .w_full()
            .gap(4.0)
            .child(text(label).font(kit.ty.ui_medium).color(kit.c.text_base))
            .child(control)
    };
    let key_needed = !matches!(editor.service.as_str(), "ollama" | "custom");
    let body = col()
        .w_full()
        .padding(16.0)
        .pt(0.0)
        .gap(12.0)
        .child(field(
            jsx!("Service"),
            owned_select(
                kit,
                "generator-service",
                &t!("Service"),
                services,
                editor.service.clone(),
                |state, id| {
                    if let Some(editor) = state.extra.generators.editor.as_mut() {
                        editor.service = id.to_owned();
                        if let Some((_, _, _, base)) = SERVICES.iter().find(|s| s.0 == id) {
                            editor.base_url.replace_text(*base);
                        }
                    }
                },
            ),
        ))
        .child(field(
            jsx!("Base URL"),
            TextInput::new(&editor.base_url)
                .label(t!("Base URL"))
                .placeholder("https://api.example.com/v1")
                .width(None)
                .on_edit(|state: &mut AppState| {
                    &mut state
                        .extra
                        .generators
                        .editor
                        .as_mut()
                        .expect("editor open")
                        .base_url
                })
                .build(kit)
                .key("generator-base-url"),
        ))
        .child(field(
            if key_needed {
                t!("API key")
            } else {
                t!("API key (optional)")
            },
            {
                let input = TextInput::new(&editor.key)
                    .label(t!("API key"))
                    .placeholder(if editor.id.is_some() {
                        t!("Leave empty to keep the saved key")
                    } else {
                        String::new()
                    })
                    .width(None)
                    .secure()
                    .revealed(editor.reveal)
                    .on_edit(|state: &mut AppState| {
                        &mut state
                            .extra
                            .generators
                            .editor
                            .as_mut()
                            .expect("editor open")
                            .key
                    })
                    .on_submit(|state: &mut AppState, _| state.connect_generator());
                input.build(kit).key("generator-key")
            },
        ))
        .child(field(
            jsx!("Name (optional)"),
            TextInput::new(&editor.name)
                .label(t!("Name (optional)"))
                .placeholder(t!("e.g. My local model"))
                .width(None)
                .on_edit(|state: &mut AppState| {
                    &mut state
                        .extra
                        .generators
                        .editor
                        .as_mut()
                        .expect("editor open")
                        .name
                })
                .on_submit(|state: &mut AppState, _| state.connect_generator())
                .build(kit)
                .key("generator-name"),
        ))
        .children(editor.error.as_ref().map(|error| {
            text(error.clone())
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap()
        }));
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.extra.generators.editor = None)
                .build(kit),
        )
        .child(
            Button::new(if editor.busy {
                t!("Connecting")
            } else if editor.id.is_some() {
                t!("Save and continue")
            } else {
                t!("Connect")
            })
            .disabled(editor.busy)
            .on_press(|state: &mut AppState| state.connect_generator())
            .build(kit)
            .key("generator-connect"),
        );
    Dialog::new(
        "generator-editor",
        match editor.id.as_deref().and_then(|id| {
            state
                .settings
                .text_generators
                .iter()
                .find(|g| g.id == id)
                .map(display_name)
        }) {
            Some(name) => t!("Edit {name}", name = name.as_str()),
            None => t!("Add a text generator"),
        },
    )
    .width(480.0)
    .fit()
    .open(true)
    .on_close(|state: &mut AppState| state.extra.generators.editor = None)
    .child(body)
    .child(actions)
    .build(kit, overlays);
}

fn remove_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(id) = state.extra.generators.removing.clone() else {
        return;
    };
    let name = state
        .settings
        .text_generators
        .iter()
        .find(|g| g.id == id)
        .map(display_name)
        .unwrap_or_default();
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.extra.generators.removing = None)
                .build(kit),
        )
        .child(
            Button::new(jsx!("Remove"))
                .variant(ButtonVariant::Danger)
                .on_press(move |state: &mut AppState| {
                    let id = state.extra.generators.removing.take().unwrap_or_default();
                    if state
                        .call_text::<ochre_wire::method::TextGeneratorRemove>(
                            ochre_wire::IdParams { id },
                        )
                        .is_ok()
                    {
                        state.settings = state.read_settings();
                    }
                })
                .build(kit)
                .key("generator-remove-confirm"),
        );
    Dialog::new("generator-remove", t!("Remove {name}?", name = name.as_str()))
        .description(t!(
            "This deletes the API key stored on this computer. Anything set to use this generator falls back to the text generation model."
        ))
        .width(440.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.extra.generators.removing = None)
        .child(actions)
        .build(kit, overlays);
}

fn models_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(listing) = state.extra.generators.listing.as_deref() else {
        return;
    };
    let query = listing.query.text.trim().to_lowercase();
    let body: El = match &listing.result {
        None => text(t!("Loading the model list."))
            .font(kit.ty.ui)
            .color(kit.c.text_muted),
        Some(Err(error)) => col()
            .gap(4.0)
            .child(
                text(t!("The model list couldn't load."))
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base),
            )
            .child(
                text(error.clone())
                    .font(kit.ty.small)
                    .color(kit.c.danger.fg)
                    .wrap(),
            ),
        Some(Ok(models)) => {
            let shown: Vec<&String> = models
                .iter()
                .filter(|m| query.is_empty() || m.to_lowercase().contains(&query))
                .collect();
            let mut list = col()
                .w_full()
                .gap(2.0)
                .scroll(rune::ScrollSpec::default())
                .max_h(320.0);
            if shown.is_empty() {
                list = list.child(
                    text(t!("No models match."))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                );
            }
            for model in shown {
                list = list.child(
                    text(model.clone())
                        .font(kit.ty.mono)
                        .color(kit.c.text_base)
                        .truncate(),
                );
            }
            col()
                .w_full()
                .gap(8.0)
                .child(
                    TextInput::new(&listing.query)
                        .label(t!("Search models"))
                        .placeholder(t!("Search models"))
                        .width(None)
                        .on_edit(|state: &mut AppState| {
                            &mut state
                                .extra
                                .generators
                                .listing
                                .as_mut()
                                .expect("models open")
                                .query
                        })
                        .build(kit),
                )
                .child(list)
        }
    };
    let actions = row().w_full().padding(16.0).gap(8.0).justify_end().child(
        Button::new(jsx!("Done"))
            .on_press(|state: &mut AppState| state.extra.generators.listing = None)
            .build(kit),
    );
    Dialog::new(
        "generator-models",
        t!("{name} models", name = listing.name.as_str()),
    )
    .width(480.0)
    .fit()
    .open(true)
    .on_close(|state: &mut AppState| state.extra.generators.listing = None)
    .child(col().w_full().padding(16.0).pt(0.0).child(body))
    .child(actions)
    .build(kit, overlays);
}
