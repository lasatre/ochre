//! T3's theme editor (`ThemeEditorPanel`), its import dialog (`ThemeImportDialog`), and the
//! Remove confirmation: create, edit, duplicate, import, export and remove custom themes, with
//! the whole app previewing the draft while the editor is open.

use crate::broadcast::{TextArea, TextInput};
use crate::dialog::Dialog;
use crate::motion::Switch;
use ochre_i18n::{Msg, jsx, msg, t};
use ochre_wire::themes::{self, Colors, Mode, palette, vscode};
use rune::{El, Phase, TextEdit, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, ColorPicker, ControlSize, Hsv, IconButton, IconButtonVariant, Kit,
    SegmentedControl,
};
use serde_json::json;

use ochre_wire::source_control::Cta;

use crate::app::AppState;
use crate::client_calls::theme_calls;
use crate::icons;
use crate::layout::tap;
use crate::theme;
use crate::view::glyph;

const PANEL_WIDTH: f32 = 360.0;
/// The panel's height before it is resized (header, up to 460 of colors, footer).
const PANEL_HEIGHT: f32 = 560.0;
const PANEL_MIN: (f32, f32) = (280.0, 220.0);
const PANEL_MAX: (f32, f32) = (900.0, 1200.0);

/// Theme files are a few KB; T3 reads at most this much of one.
const FILE_LIMIT: u64 = 256 * 1024;

/// The editor's Advanced groups: (group, [(field label, the role it edits)]). A field edits its
/// role's whole family (`palette::update_family`); the extra words make the filter find it.
/// A field: its label, the role it edits, and the other roles of its family.
type Field = (Msg, &'static str, &'static str);

const GROUPS: [(Msg, &[Field]); 5] = [
    (
        msg!("Foundation"),
        &[
            (msg!("Background"), "canvas", "chrome toolbar"),
            (msg!("Surface"), "surface", ""),
            (msg!("Raised surface"), "surfaceRaised", ""),
            (msg!("Overlay"), "surfaceOverlay", ""),
            (
                msg!("Text"),
                "text",
                "toolbarForeground toolbarControlForeground",
            ),
            (
                msg!("Muted text"),
                "mutedForeground",
                "textMuted placeholder secondaryLabel iconMuted sidebarMutedForeground",
            ),
            (msg!("Border"), "border", "toolbarBorder sidebarBorder"),
            (msg!("Input"), "input", ""),
        ],
    ),
    (
        msg!("Brand & content"),
        &[
            (
                msg!("Subtle surface"),
                "secondary",
                "secondaryForeground muted toolbarControl",
            ),
            (
                msg!("Highlight surface"),
                "accentSurface",
                "accentSurfaceForeground toolbarControlHover",
            ),
            (
                msg!("Accent"),
                "accent",
                "accentForeground focus update updateForeground updateSurface terminalCursor",
            ),
            (
                msg!("Action"),
                "messageAction",
                "messageActionForeground messageActionHover",
            ),
            (
                msg!("Message surface"),
                "messageSurface",
                "messageForeground",
            ),
            (msg!("Code surface"), "codeBackground", "codeForeground"),
        ],
    ),
    (
        msg!("Search"),
        &[
            (
                msg!("Search matches"),
                "searchMatchBackground",
                "searchMatchForeground",
            ),
            (
                msg!("Current match"),
                "searchMatchActiveBackground",
                "searchMatchActiveForeground",
            ),
        ],
    ),
    (
        msg!("Context"),
        &[
            (msg!("Sidebar background"), "sidebar", "sidebarForeground"),
            (msg!("Sidebar controls"), "sidebarControlSurface", ""),
            (
                msg!("Sidebar selection"),
                "sidebarRowSelected",
                "sidebarRowHover sidebarRowActive",
            ),
            (
                msg!("Terminal background"),
                "terminalBackground",
                "terminalForeground terminalSelection terminalScrollbar terminalScrollbarHover",
            ),
        ],
    ),
    (
        msg!("Status"),
        &[
            (msg!("Error"), "error", "errorForeground errorSurface"),
            (
                msg!("Warning"),
                "warning",
                "warningForeground warningSurface",
            ),
        ],
    ),
];

/// T3 writes one sentence per appearance, so each language words the whole sentence.
/// One change the editor asks of the host when it saves.
enum ThemeStep {
    Install(themes::Theme),
    Update(themes::Theme),
    Remove(String),
}

fn already_has_palette(label: &str, mode: Mode) -> String {
    match mode {
        Mode::Light => t!(
            "\u{201c}{label}\u{201d} already has a light palette. Pick another name.",
            label = label
        ),
        Mode::Dark => t!(
            "\u{201c}{label}\u{201d} already has a dark palette. Pick another name.",
            label = label
        ),
    }
}

fn has_no_palette(label: &str, mode: Mode) -> String {
    match mode {
        Mode::Light => t!(
            "\u{201c}{label}\u{201d} has no light palette. Create a theme with the same name to add one.",
            label = label
        ),
        Mode::Dark => t!(
            "\u{201c}{label}\u{201d} has no dark palette. Create a theme with the same name to add one.",
            label = label
        ),
    }
}

fn index(mode: Mode) -> usize {
    match mode {
        Mode::Light => 0,
        Mode::Dark => 1,
    }
}

/// The theme being created or edited.
pub(crate) struct ThemeDraft {
    /// The custom theme being edited; `None` creates one.
    editing: Option<String>,
    name: TextEdit,
    mode: Mode,
    /// Light and dark palettes; only the edited theme's appearances are saved.
    colors: [Colors; 2],
    /// Which appearances may be edited (an edited theme's own).
    available: [bool; 2],
    advanced: bool,
    /// Colors were edited in Advanced, so going back to Background and Accent regenerates.
    advanced_dirty: bool,
    filter: TextEdit,
    /// The field whose picker is open, and its hex and CSS color fields.
    open: Option<&'static str>,
    hex: TextEdit,
    css: TextEdit,
    minimized: bool,
    error: Option<String>,
    /// Where the panel was dragged: settled offset, and the drag in progress.
    offset: (f32, f32),
    drag: (f32, f32),
    /// The size the person gave the panel (T3's resize grip), and the grip drag in progress.
    size: Option<(f32, f32)>,
    resize: (f32, f32),
}

/// The import dialog (T3's "Add a theme").
#[derive(Default)]
pub(crate) struct ImportDialog {
    text: TextEdit,
    error: Option<String>,
    /// Themes that clash with installed ones, waiting for Update existing or Keep both.
    clashes: Vec<themes::Theme>,
    /// Themes from the same batch that did not clash, installed together with the answer.
    pending: Vec<themes::Theme>,
    /// The Open VSX search above the file import.
    pub(crate) search: crate::theme_search::ThemeSearch,
}

fn default_colors(mode: Mode) -> Colors {
    themes::built_in()[0]
        .colors_for(mode)
        .cloned()
        .unwrap_or_default()
}

fn hex_of(value: &str) -> String {
    palette::to_hex(value).unwrap_or_else(|| value.to_owned())
}

impl ThemeDraft {
    fn new(source: Option<&themes::Theme>, editing: bool, name: String, mode: Mode) -> Self {
        let mut colors = [default_colors(Mode::Light), default_colors(Mode::Dark)];
        let mut available = [true, true];
        let mut mode = mode;
        if let Some(t) = source {
            for m in [Mode::Light, Mode::Dark] {
                if let Some(c) = t.colors_for(m) {
                    colors[index(m)] = c.clone();
                }
            }
            if t.colors_for(mode).is_none() {
                mode = t.appearance;
            }
            if editing {
                available = [
                    t.colors_for(Mode::Light).is_some(),
                    t.colors_for(Mode::Dark).is_some(),
                ];
            }
        }
        // Open unmanaged themes in Advanced to keep imported or hand-tuned colors.
        let advanced = source.is_some_and(|t| !t.managed);
        Self {
            editing: editing.then(|| source.map(|t| t.id.clone())).flatten(),
            name: TextEdit::new(name),
            mode,
            colors,
            available,
            advanced,
            advanced_dirty: advanced,
            filter: TextEdit::default(),
            open: None,
            hex: TextEdit::default(),
            css: TextEdit::default(),
            minimized: false,
            error: None,
            offset: (0.0, 0.0),
            drag: (0.0, 0.0),
            size: None,
            resize: (0.0, 0.0),
        }
    }

    /// The panel's width and, once resized, height: T3's 280 by 220 points at least.
    fn panel_size(&self) -> (f32, Option<f32>) {
        let w = (self.size.map_or(PANEL_WIDTH, |s| s.0) - self.resize.0)
            .clamp(PANEL_MIN.0, PANEL_MAX.0);
        let h = self
            .size
            .map(|s| s.1)
            .or((self.resize.1 != 0.0).then_some(PANEL_HEIGHT))
            .map(|h| (h - self.resize.1).clamp(PANEL_MIN.1, PANEL_MAX.1));
        (w, h)
    }

    fn current(&self) -> &Colors {
        &self.colors[index(self.mode)]
    }

    /// Background and Accent regenerate the whole palette (T3's simple mode).
    fn regenerate(&mut self) {
        let c = self.current();
        let (bg, accent) = (
            c.get("canvas").cloned().unwrap_or_default(),
            c.get("accent").cloned().unwrap_or_default(),
        );
        let mode = self.mode;
        self.colors[index(mode)] = palette::vivid(
            mode == Mode::Dark,
            &bg,
            &accent,
            themes::default_colors(mode),
        );
    }

    fn set(&mut self, role: &str, value: &str) {
        let Some(canonical) = palette::canonical(value) else {
            return;
        };
        let mode = self.mode;
        if self.advanced {
            palette::update_family(
                mode == Mode::Dark,
                &mut self.colors[index(mode)],
                role,
                &canonical,
            );
            self.advanced_dirty = true;
        } else {
            self.colors[index(mode)].insert(role.to_owned(), canonical);
            self.regenerate();
        }
        self.error = None;
    }

    /// The custom theme whose name this draft takes, if not the one being edited.
    fn merge_target(&self, state: &AppState) -> Option<themes::Theme> {
        let name = self.name.text.trim();
        if name.is_empty() {
            return None;
        }
        let id = themes::id_from_name(name);
        state
            .client
            .custom_themes()
            .iter()
            .find(|t| {
                Some(&t.id) != self.editing.as_ref()
                    && (t.id == id || t.label.to_lowercase() == name.to_lowercase())
            })
            .cloned()
    }
}

fn draft(state: &mut AppState) -> Option<&mut ThemeDraft> {
    state.theme_draft.as_deref_mut()
}

/// Paints the app with the editor's draft while it is open (T3's `applyThemeColorPreview`).
pub(crate) fn sync_preview(state: &AppState) {
    theme::set_preview(
        state
            .theme_draft
            .as_ref()
            .map(|d| (d.mode == Mode::Dark, theme::Roles::of(d.current()))),
    );
}

impl AppState {
    fn showing_dark(&self) -> bool {
        theme::is_dark(&self.settings.appearance, self.system_dark.get())
    }

    /// T3's `themeEditor.toggle`: opens the editor seeded from the theme in use, or closes it.
    pub(crate) fn toggle_theme_editor(&mut self) {
        if self.theme_draft.is_some() {
            self.close_theme_editor();
            return;
        }
        let dark = self.showing_dark();
        let a = &self.settings.appearance;
        let active = if dark { &a.dark_theme } else { &a.light_theme };
        // T3's stock theme seeds nothing: the editor starts from Background and Accent.
        let seed = (active != "default")
            .then(|| self.client.theme(active))
            .flatten();
        self.open_theme_editor(seed, false, String::new());
    }

    pub(crate) fn open_theme_editor(
        &mut self,
        source: Option<themes::Theme>,
        editing: bool,
        name: String,
    ) {
        let mode = if self.showing_dark() {
            Mode::Dark
        } else {
            Mode::Light
        };
        self.theme_draft = Some(Box::new(ThemeDraft::new(
            source.as_ref(),
            editing,
            name,
            mode,
        )));
    }

    pub(crate) fn close_theme_editor(&mut self) {
        self.theme_draft = None;
        theme::set_preview(None);
    }

    /// T3's Duplicate: the editor creating a copy named "{label} copy".
    pub(crate) fn duplicate_theme(&mut self, id: &str) {
        let Some(t) = self.client.theme(id) else {
            return;
        };
        let name = t!("{label} copy", label = theme::name(&theme::theme(id)));
        self.open_theme_editor(Some(t), false, name);
    }

    pub(crate) fn edit_theme(&mut self, id: &str) {
        let Some(t) = self.client.theme(id).filter(|t| !t.built_in) else {
            return;
        };
        let name = t.label.clone();
        self.open_theme_editor(Some(t), true, name);
    }

    /// Picking a theme (T3's `setTheme` / `assignHalf`): a theme with both appearances takes
    /// both halves, one with a single appearance only its own.
    pub(crate) fn use_theme_id(&mut self, id: &str) {
        let t = theme::theme(id);
        let (light, dark) = (t.has_light, t.has_dark);
        let id = t.id.clone();
        self.set_appearance(true, move |a| {
            if light {
                a.light_theme = id.clone();
            }
            if dark {
                a.dark_theme = id;
            }
        });
    }

    fn save_theme_draft(&mut self) {
        let Some(d) = self.theme_draft.as_ref() else {
            return;
        };
        let name = d.name.text.trim().to_owned();
        if name.is_empty() {
            self.set_draft_error(&t!("Name your theme first."));
            return;
        }
        let mode = d.mode;
        let managed = !d.advanced;
        let merge = d.merge_target(self);
        let editing = d.editing.clone();
        // The appearances this draft saves: an edited theme's own, or the one being made.
        let modes: Vec<Mode> = match &editing {
            Some(_) => [Mode::Light, Mode::Dark]
                .into_iter()
                .filter(|m| d.available[index(*m)])
                .collect(),
            None => vec![mode],
        };
        let colors = d.colors.clone();
        let file = |base: Mode, id: Option<&str>, extra: Option<(Mode, &Colors)>| {
            let mut f = json!({
                "version": themes::FILE_VERSION,
                "name": name,
                "appearance": base.as_str(),
                "colors": colors[index(base)],
            });
            if let Some(id) = id {
                f["id"] = json!(id);
            }
            if let Some((m, c)) = extra {
                f["variants"] = json!({ m.as_str(): c });
            }
            if managed {
                f["managed"] = json!(true);
            }
            f
        };
        // What to ask of the host: one or two theme changes, the second removing what the first
        // replaced.
        let plan: Result<(Vec<ThemeStep>, themes::Theme), String> = if let Some(target) = merge {
            // T3's "Add light palette" / "Merge into": the draft becomes the target's other half.
            if modes.len() != 1 || target.modes().len() != 1 {
                let msg = if target.modes().len() == 2 {
                    t!(
                        "\u{201c}{label}\u{201d} already has light and dark palettes. Pick another name.",
                        label = target.label
                    )
                } else {
                    already_has_palette(&target.label, target.appearance)
                };
                Err(msg)
            } else if target.appearance == modes[0] {
                Err(already_has_palette(&target.label, modes[0]))
            } else {
                let mut f = themes::to_file(&target);
                f["variants"] = json!({ modes[0].as_str(): colors[index(modes[0])] });
                themes::parse_file(&f).map(|t| {
                    let mut steps = vec![ThemeStep::Update(t.clone())];
                    steps.extend(editing.clone().map(ThemeStep::Remove));
                    (steps, t)
                })
            }
        } else {
            let base = modes[0];
            let extra = modes.get(1).map(|m| (*m, &colors[index(*m)]));
            match &editing {
                Some(old) => {
                    let new_id = themes::id_from_name(&name);
                    let id = if &new_id == old {
                        Some(old.as_str())
                    } else {
                        None
                    };
                    themes::parse_file(&file(base, id, extra)).map(|t| {
                        if &t.id == old {
                            (vec![ThemeStep::Update(t.clone())], t)
                        } else {
                            (
                                vec![
                                    ThemeStep::Install(t.clone()),
                                    ThemeStep::Remove(old.clone()),
                                ],
                                t,
                            )
                        }
                    })
                }
                None => themes::parse_file(&file(base, None, None))
                    .map(|t| (vec![ThemeStep::Install(t.clone())], t)),
            }
        };
        let (steps, theme) = match plan {
            Ok(plan) => plan,
            Err(e) => {
                self.set_draft_error(&e);
                return;
            }
        };
        let client = self.client.clone();
        self.ask_then(
            async move {
                let mut saved = theme;
                for step in steps {
                    match step {
                        ThemeStep::Install(t) => saved = theme_calls::install(&client, t).await?,
                        ThemeStep::Update(t) => saved = theme_calls::update(&client, t).await?,
                        ThemeStep::Remove(id) => theme_calls::remove(&client, vec![id]).await?,
                    }
                }
                let used = theme_calls::activate(&client, saved.id.clone()).await.err();
                Ok::<_, String>(used)
            },
            |state, result| match result {
                Ok(used) => {
                    state.close_theme_editor();
                    if let Some(e) = used {
                        state.toast(
                            t!("Theme saved, but it could not be made active. Try again."),
                            Some(e),
                            true,
                            Cta::None,
                        );
                    }
                }
                Err(e) => state.set_draft_error(&e),
            },
        );
    }

    fn set_draft_error(&mut self, e: &str) {
        if let Some(d) = draft(self) {
            d.error = Some(e.to_owned());
        }
    }

    /// T3's Export: the theme file, saved as `<id>.json`.
    pub(crate) fn export_theme(&mut self, id: &str, tx: &mut Tx) {
        let Some(t) = self.client.theme(id) else {
            return;
        };
        let body = themes::serialize(&t);
        let options = rune::FileDialogOptions {
            title: jsx!("Export theme file"),
            file_name: Some(format!("{}.json", t.id)),
            ..Default::default()
        }
        .filter(jsx!("Theme file"), &["json"]);
        crate::file_menus::save_text(options, body, tx);
    }

    fn remove_theme_confirmed(&mut self, id: String) {
        self.theme_remove = None;
        let client = self.client.clone();
        self.ask_then(
            async move { theme_calls::remove(&client, vec![id]).await },
            |state, result| {
                if let Err(e) = result {
                    state.toast(t!("Couldn\u{2019}t remove theme"), Some(e), true, Cta::None);
                }
            },
        );
    }

    /// Imports theme files' text: `(file name, text)` for picked files, or pasted JSON.
    fn import_themes(&mut self, sources: Vec<(Option<String>, Result<String, String>)>) {
        let mut parsed = Vec::new();
        let mut errors = Vec::new();
        for (file, text) in sources {
            let label = file.clone().unwrap_or_else(|| t!("Theme JSON"));
            match text.and_then(|t| vscode::parse_import(&t)) {
                Ok(t) => parsed.push((t, file)),
                Err(e) if file.is_some() => errors.push(format!("{label}: {e}")),
                Err(e) => errors.push(e),
            }
        }
        let paired = vscode::pair(parsed.iter().map(|(t, _)| t.clone()).collect());
        // T3's `resolveThemeLabelCollisions`: clashes within the batch get numbered names.
        let mut batch: Vec<themes::Theme> = Vec::new();
        for t in paired {
            let mut t = t;
            let mut n = 2;
            while batch.iter().any(|b| b.id == t.id) && n < 100 {
                match themes::renamed(&t, &vscode::truncate(&format!("{} {n}", t.label))) {
                    Ok(r) => t = r,
                    Err(_) => break,
                }
                n += 1;
            }
            batch.push(t);
        }
        if !errors.is_empty() {
            let dialog = self.theme_import.get_or_insert_default();
            dialog.error = Some(errors.join("; "));
            if batch.is_empty() {
                return;
            }
        }
        let installed = self.client.custom_themes();
        let (clashes, fresh): (Vec<_>, Vec<_>) = batch
            .into_iter()
            .partition(|t| installed.iter().any(|i| i.id == t.id));
        if !clashes.is_empty() {
            let dialog = self.theme_import.get_or_insert_default();
            dialog.clashes = clashes;
            dialog.pending = fresh;
            return;
        }
        self.finish_import(fresh, vec![]);
    }

    fn finish_import(&mut self, added: Vec<themes::Theme>, updated: Vec<themes::Theme>) {
        let client = self.client.clone();
        self.ask_then(
            async move {
                let mut done_added = Vec::new();
                let mut done_updated = Vec::new();
                let mut errors = Vec::new();
                for t in added {
                    match theme_calls::install(&client, t).await {
                        Ok(t) => done_added.push(t),
                        Err(e) => errors.push(e),
                    }
                }
                for t in updated {
                    match theme_calls::update(&client, t).await {
                        Ok(t) => done_updated.push(t),
                        Err(e) => errors.push(e),
                    }
                }
                (done_added, done_updated, errors)
            },
            |state, (done_added, done_updated, errors)| {
                if !errors.is_empty() {
                    let dialog = state.theme_import.get_or_insert_default();
                    dialog.clashes.clear();
                    dialog.error = Some(errors.join("; "));
                    return;
                }
                state.theme_import = None;
                state.announce_import(done_added, done_updated);
            },
        );
    }

    /// Says what an import did, and makes a single theme the one in use (T3's `onImportedMany`).
    pub(crate) fn announce_import(
        &mut self,
        done_added: Vec<themes::Theme>,
        done_updated: Vec<themes::Theme>,
    ) {
        let all: Vec<&themes::Theme> = done_added.iter().chain(&done_updated).collect();
        if let [only] = all[..] {
            let title = if done_added.is_empty() {
                t!("{provider} updated", provider = only.label)
            } else {
                t!("{label} added", label = only.label)
            };
            let id = only.id.clone();
            let modes = only.modes();
            let client = self.client.clone();
            self.ask_then(
                async move { theme_calls::activate(&client, id).await },
                move |state, result| match result {
                    Ok(_) => {
                        let said = match modes[..] {
                            [Mode::Light] => t!("It\u{2019}s now your light theme."),
                            [Mode::Dark] => t!("It\u{2019}s now your dark theme."),
                            _ => t!("It\u{2019}s now active."),
                        };
                        state.toast(title, Some(said), false, Cta::None);
                    }
                    Err(_) => state.toast(
                        t!("Theme added, but it could not be selected. Try again."),
                        None,
                        true,
                        Cta::None,
                    ),
                },
            );
            return;
        }
        let labels = all
            .iter()
            .map(|t| t.label.clone())
            .collect::<Vec<_>>()
            .join(", ");
        let mut parts = Vec::new();
        if !done_added.is_empty() {
            parts.push(t!(
                "{done_added} themes added",
                done_added = done_added.len()
            ));
        }
        if !done_updated.is_empty() {
            parts.push(t!(
                "{done_updated} themes updated",
                done_updated = done_updated.len()
            ));
        }
        self.toast(parts.join(", "), Some(labels), false, Cta::None);
    }

    #[cfg(target_arch = "wasm32")]
    fn pick_theme_files(tx: &mut Tx) {
        tx.pick_files(
            rune::FileDialogOptions::default().filter(jsx!("Theme file"), &["json"]),
            |state: &mut AppState, picked, _| {
                let Ok(Some(handles)) = picked else {
                    return;
                };
                state.ask_then(
                    async move {
                        let mut sources = Vec::new();
                        for handle in handles {
                            let text = match handle.read().await.map(String::from_utf8) {
                                Ok(Ok(text)) if text.len() as u64 <= FILE_LIMIT => Ok(text),
                                _ => Err(t!(
                                    "Could not read that file. Paste the JSON below instead."
                                )),
                            };
                            sources.push((Some(handle.name().to_owned()), text));
                        }
                        sources
                    },
                    |state, sources| state.import_themes(sources),
                );
            },
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn pick_theme_files(tx: &mut Tx) {
        crate::dialogs::open_files(
            tx,
            rune::FileDialogOptions {
                title: t!("Choose theme files"),
                ..Default::default()
            }
            .filter(jsx!("Theme file"), &["json"]),
            |state, picked| {
                let Some(paths) = crate::dialogs::told(state, picked) else {
                    return;
                };
                let sources = read_theme_files(&*state.platform, paths);
                state.import_themes(sources);
            },
        );
    }
}

/// Reads theme files for import: `(file name, text)`, with T3's wording when one is unusable.
fn read_theme_files(
    platform: &dyn crate::platform::Platform,
    paths: Vec<std::path::PathBuf>,
) -> Vec<(Option<String>, Result<String, String>)> {
    paths
        .into_iter()
        .map(|p| {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned());
            let size = platform.file_len(&p).unwrap_or(0);
            let text = if !platform.is_file(&p) || p.extension().is_none_or(|e| !e.eq_ignore_ascii_case("json")) {
                Err(t!("That is not a theme file."))
            } else if size > FILE_LIMIT {
                Err(format!(
                    "That file is {} KB. Theme files are only a few KB, so this one was not read (limit {} KB).",
                    size / 1024,
                    FILE_LIMIT / 1024
                ))
            } else {
                platform
                    .read(&p)
                    .ok()
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .ok_or_else(|| t!("Could not read that file. Paste the JSON below instead."))
            };
            (name, text)
        })
        .collect()
}

// ---- the editor panel -------------------------------------------------------------------

fn swatch(color: &str, size: f32, kit: &Kit) -> El {
    el().size(size, size)
        .radius(size / 2.0)
        .fill(theme::Roles::of(&Colors::from([("c".to_owned(), color.to_owned())])).get("c"))
        .border(1.0, kit.c.border_base)
}

fn field(d: &ThemeDraft, kit: &Kit, label: &str, role: &'static str) -> El {
    let value = d.current().get(role).cloned().unwrap_or_default();
    let open = d.open == Some(role);
    let head = row()
        .key(format!("theme-field-{role}"))
        .role("button")
        .label(format!("{label}: {}", hex_of(&value)))
        .focusable(true)
        .w_full()
        .h(tap(32.0))
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(kit.radius.md)
        .hover(kit.c.hover)
        .on_press(move |state: &mut AppState| {
            if let Some(d) = draft(state) {
                if d.open == Some(role) {
                    d.open = None;
                } else {
                    let v = d.current().get(role).cloned().unwrap_or_default();
                    d.open = Some(role);
                    d.hex = TextEdit::new(hex_of(&v));
                    d.css = TextEdit::new(v);
                }
            }
        })
        .child(swatch(&value, 18.0, kit))
        .child(text(label).font(kit.ty.ui).color(kit.c.text_base).grow(1.0))
        .child(
            text(hex_of(&value))
                .font(kit.ty.mono)
                .color(kit.c.text_muted),
        );
    if !open {
        return head;
    }
    let rgb = palette::to_rgba8(&value).unwrap_or([0, 0, 0, 255]);
    let picker = ColorPicker::new(Hsv::from_srgb8([rgb[0], rgb[1], rgb[2]]))
        .label(t!("Choose a color for {label}", label = label))
        .size(296.0, 150.0)
        .on_change(move |state: &mut AppState, hsv: Hsv, _| {
            if let Some(d) = draft(state) {
                d.set(role, &hsv.hex());
                d.css = TextEdit::new(hsv.hex());
            }
        })
        .hex_field(&d.hex, |state: &mut AppState| {
            &mut state
                .theme_draft
                .as_mut()
                .expect("the editor is open while its field shows")
                .hex
        })
        .build(kit);
    let css = TextInput::new(&d.css)
        .label(t!("CSS color"))
        .placeholder("oklch(0.62 0.2 280)")
        .width(None)
        .on_edit(|state: &mut AppState| {
            &mut state
                .theme_draft
                .as_mut()
                .expect("the editor is open while its field shows")
                .css
        })
        .on_submit(move |state: &mut AppState, _| {
            if let Some(d) = draft(state) {
                let v = d.css.text.clone();
                if palette::canonical(&v).is_some() {
                    d.set(role, &v);
                    let now = d.current().get(role).cloned().unwrap_or_default();
                    ColorPicker::sync_hex(
                        &mut d.hex,
                        Hsv::from_hex(&hex_of(&now)).unwrap_or_default(),
                    );
                } else {
                    d.error = Some(t!("\u{201c}{v}\u{201d} is not a CSS color.", v = v));
                }
            }
        })
        .build(kit)
        .key(format!("theme-css-{role}"));
    col().w_full().gap(8.0).child(head).child(
        col()
            .w_full()
            .gap(8.0)
            .px(8.0)
            .pb(8.0)
            .child(picker)
            .child(css),
    )
}

pub(crate) fn editor(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(d) = state.theme_draft.as_ref() else {
        return;
    };
    let creating = d.editing.is_none();
    let title = if creating {
        t!("Create theme")
    } else {
        t!("Edit theme")
    };
    let merge = d.merge_target(state);
    let subtitle = match d.open {
        Some(role) => GROUPS
            .iter()
            .flat_map(|g| g.1.iter())
            .find(|f| f.1 == role)
            .map_or_else(|| t!("Background"), |f| f.0.text()),
        None => t!("Select a color below"),
    };
    let header = row()
        .key("theme-editor-header")
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .center_y()
        .on_drag(|state: &mut AppState, g: &mut rune::Drag, _: &mut Tx| {
            let Some(d) = draft(state) else {
                return;
            };
            match g.phase {
                Phase::Down => d.drag = (0.0, 0.0),
                Phase::Move => d.drag = (g.dx, g.dy),
                Phase::Up => {
                    d.offset = (d.offset.0 + d.drag.0, d.offset.1 + d.drag.1);
                    d.drag = (0.0, 0.0);
                }
            }
        })
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(&title).font(kit.ty.ui_medium).color(kit.c.text_base))
                .child(
                    text(subtitle)
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .truncate(),
                ),
        )
        .child(
            IconButton::new(if d.minimized {
                &icons::MAXIMIZE
            } else {
                &icons::MINIMIZE
            })
            .label(if d.minimized {
                t!("Expand the theme editor")
            } else {
                t!("Minimize the theme editor")
            })
            .control_size(ControlSize::Small)
            .variant(IconButtonVariant::Ghost)
            .on_press(|state: &mut AppState| {
                if let Some(d) = draft(state) {
                    d.minimized = !d.minimized;
                }
            })
            .build(kit)
            .key("theme-editor-minimize"),
        )
        .child(
            IconButton::new(&icons::CLOSE)
                .label(t!("Close the theme editor"))
                .control_size(ControlSize::Small)
                .variant(IconButtonVariant::Ghost)
                .on_press(|state: &mut AppState| state.close_theme_editor())
                .build(kit)
                .key("theme-editor-close"),
        );

    let mut panel = col()
        .key("theme-editor")
        .role("dialog")
        .label(title)
        .w(crate::layout::fit(d.panel_size().0))
        .radius(kit.radius.xl)
        .fill(kit.c.layer_01)
        .border(1.0, kit.c.border_base)
        .shadow(4.0, 16.0, rune::Color::BLACK.alpha(0.18))
        .pin(
            None,
            Some(crate::frame::clear_of_buttons(crate::layout::hang(
                16.0 - d.offset.0 - d.drag.0,
            ))),
            Some(if crate::layout::narrow() {
                8.0
            } else {
                16.0 - d.offset.1 - d.drag.1
            }),
            None,
        )
        .on_key(|state: &mut AppState, event, _| {
            if matches!(event.key, rune::Key::Escape) {
                state.close_theme_editor();
                return true;
            }
            false
        })
        .child(header);
    if let (Some(h), false) = (d.panel_size().1, d.minimized) {
        panel = panel.h(h);
    }
    if d.minimized {
        overlays.push(panel);
        return;
    }

    let name = TextInput::new(&d.name)
        .label(t!("Theme name"))
        .placeholder(if creating {
            t!("e.g. Aurora")
        } else {
            t!("Theme name")
        })
        .width(None)
        .on_edit(|state: &mut AppState| {
            &mut state
                .theme_draft
                .as_mut()
                .expect("the editor is open while it shows")
                .name
        })
        .on_change(|state: &mut AppState, _| {
            if let Some(d) = draft(state) {
                d.error = None;
            }
        })
        .on_submit(|state: &mut AppState, _| state.save_theme_draft())
        .build(kit)
        .key("theme-editor-name");

    let label = d.name.text.trim().to_owned();
    let mut modes = SegmentedControl::new(&[&t!("Light"), &t!("Dark")], Some(index(d.mode)))
        .label(t!("Theme appearance"))
        .fit()
        .on_pick(|state: &mut AppState, i, _| {
            if let Some(d) = draft(state) {
                let m = if i == 0 { Mode::Light } else { Mode::Dark };
                if d.available[i] && d.mode != m {
                    d.mode = m;
                    d.open = None;
                }
            }
        });
    for (i, m) in [Mode::Light, Mode::Dark].into_iter().enumerate() {
        if !d.available[i] {
            modes = modes
                .segment_state(i, rune_kit::State::Disabled)
                .help(i, has_no_palette(&label, m));
        }
    }

    let advanced = Switch::new(d.advanced)
        .web()
        .label(t!("Use advanced theme colors"))
        .hide_label()
        .on_toggle(|state: &mut AppState| {
            if let Some(d) = draft(state) {
                d.advanced = !d.advanced;
                d.open = None;
                if !d.advanced && d.advanced_dirty {
                    d.regenerate();
                    d.advanced_dirty = false;
                }
            }
        })
        .build(kit)
        .key("theme-editor-advanced");
    let mut colors_head = row().w_full().gap(8.0).center_y().child(
        col()
            .grow(1.0)
            .child(
                text(jsx!("Colors"))
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base),
            )
            .children((!d.advanced).then(|| {
                text(jsx!("Two colors, rest derived"))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
            })),
    );
    if d.advanced {
        colors_head = colors_head.child(
            TextInput::new(&d.filter)
                .label(t!("Filter colors"))
                .placeholder(t!("Filter colors"))
                .small()
                .width(Some(120.0))
                .on_edit(|state: &mut AppState| {
                    &mut state
                        .theme_draft
                        .as_mut()
                        .expect("the editor is open while it shows")
                        .filter
                })
                .build(kit)
                .key("theme-editor-filter"),
        );
    }
    colors_head = colors_head
        .child(
            text(t!("Advanced"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        )
        .child(advanced);

    let mut fields = col().w_full().gap(2.0);
    if d.advanced {
        let q = ochre_wire::search_fold::fold_search(d.filter.text.trim());
        let mut any = false;
        for (group, items) in GROUPS {
            let shown: Vec<_> = items
                .iter()
                .filter(|(l, r, more)| {
                    q.is_empty()
                        || ochre_wire::search_fold::fold_search(&l.text()).contains(&q)
                        || ochre_wire::search_fold::fold_search(r).contains(&q)
                        || ochre_wire::search_fold::fold_search(more).contains(&q)
                })
                .collect();
            if shown.is_empty() {
                continue;
            }
            any = true;
            fields = fields.child(
                text(group.text())
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_muted)
                    .px(8.0)
                    .pt(8.0),
            );
            for (l, r, _) in shown {
                fields = fields.child(field(d, kit, &l.text(), r));
            }
        }
        if !any {
            fields = fields.child(
                text(jsx!("No matches."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .px(8.0),
            );
        }
    } else {
        fields = fields
            .child(field(d, kit, &t!("Background"), "canvas"))
            .child(field(d, kit, &t!("Accent"), "accent"));
    }

    let primary = match (&merge, creating) {
        (Some(t), true) if t.modes().len() == 1 && t.appearance != d.mode => match d.mode {
            Mode::Light => t!("Add light palette"),
            Mode::Dark => t!("Add dark palette"),
        },
        (Some(t), false) => t!("Merge into \u{201c}{label}\u{201d}", label = t.label),
        (_, true) => t!("Create theme"),
        (_, false) => t!("Save changes"),
    };
    let mut save = Button::new(primary)
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Submit);
    if !label.is_empty() {
        save = save.on_press(|state: &mut AppState| state.save_theme_draft());
    }
    let save = save
        .disabled(label.is_empty())
        .build(kit)
        .key("theme-editor-save");
    let footer = row()
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(t!("Cancel"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press(|state: &mut AppState| state.close_theme_editor())
                .build(kit)
                .key("theme-editor-cancel"),
        )
        .child(save);

    let body = col()
        .w_full()
        .px(12.0)
        .gap(12.0)
        .scroll(rune::ScrollSpec::default());
    let body = if d.panel_size().1.is_some() {
        body.grow(1.0).shrink().min_h(0.0)
    } else {
        body.max_h(460.0)
    };
    let body = body
        .child(name)
        .children(d.error.clone().map(|e| {
            text(e)
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap()
                .role("alert")
        }))
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text(t!("Appearance"))
                        .font(kit.ty.ui)
                        .color(kit.c.text_base)
                        .grow(1.0),
                )
                .child(modes.build(kit)),
        )
        .child(colors_head)
        .child(fields);
    // T3's resize grip. The panel is anchored at the window's bottom right, so the grip sits at
    // the opposite corner and dragging it up and left makes the panel larger.
    let grip = el()
        .key("theme-editor-resize")
        .role("button")
        .label(t!("Resize the theme editor"))
        .help(t!("Resize the theme editor"))
        .absolute(0.0, 0.0)
        .size(18.0, 18.0)
        .center()
        .cursor(rune::Cursor::ResizeNwse)
        .on_drag(|state: &mut AppState, g: &mut rune::Drag, _: &mut Tx| {
            let Some(d) = draft(state) else {
                return;
            };
            match g.phase {
                Phase::Down => {
                    // Start from the size drawn now, so the first move does not jump.
                    let (w, h) = d.panel_size();
                    d.size = Some((w, h.unwrap_or(PANEL_HEIGHT)));
                    d.resize = (0.0, 0.0);
                }
                Phase::Move => d.resize = (-g.dx, -g.dy),
                Phase::Up => {
                    let (w, h) = d.panel_size();
                    d.size = Some((w, h.unwrap_or(PANEL_HEIGHT)));
                    d.resize = (0.0, 0.0);
                }
            }
        })
        .child(glyph(&icons::GRIP, 10.0, kit.c.icon_faint));
    panel = panel.child(body).child(footer).child(grip);
    overlays.push(panel);
}

// ---- import and remove dialogs ------------------------------------------------------------

pub(crate) fn import_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(dialog) = state.theme_import.as_ref() else {
        return;
    };
    let close = |state: &mut AppState| state.theme_import = None;
    if !dialog.clashes.is_empty() {
        let names = dialog
            .clashes
            .iter()
            .map(|t| t.label.clone())
            .collect::<Vec<_>>()
            .join(", ");
        let body = col()
            .w_full()
            .padding(16.0)
            .gap(14.0)
            .child(
                text(t!(
                    "{names} is already installed. Update it, or keep both?",
                    names = names
                ))
                .font(kit.ty.ui)
                .color(kit.c.text_base)
                .wrap(),
            )
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .justify_end()
                    .child(
                        Button::new(t!("Cancel"))
                            .control_size(ControlSize::Small)
                            .variant(ButtonVariant::Ghost)
                            .on_press(close)
                            .build(kit)
                            .key("theme-import-cancel"),
                    )
                    .child(
                        Button::new(t!("Back"))
                            .control_size(ControlSize::Small)
                            .variant(ButtonVariant::Ghost)
                            .on_press(|state: &mut AppState| {
                                if let Some(d) = state.theme_import.as_mut() {
                                    d.clashes.clear();
                                    d.pending.clear();
                                }
                            })
                            .build(kit)
                            .key("theme-import-back"),
                    )
                    .child(
                        Button::new(jsx!("Keep both"))
                            .control_size(ControlSize::Small)
                            .variant(ButtonVariant::Outline)
                            .on_press(|state: &mut AppState| {
                                let Some(d) = state.theme_import.as_mut() else {
                                    return;
                                };
                                let clashes = std::mem::take(&mut d.clashes);
                                let mut added = std::mem::take(&mut d.pending);
                                let installed = state.client.custom_themes();
                                for t in clashes {
                                    let mut copy = t.clone();
                                    for n in 1..100 {
                                        let name = vscode::truncate(&format!("{} ({n})", t.label));
                                        if let Ok(r) = themes::renamed(&t, &name)
                                            && !installed.iter().any(|i| i.id == r.id)
                                            && !added.iter().any(|a| a.id == r.id)
                                        {
                                            copy = r;
                                            break;
                                        }
                                    }
                                    added.push(copy);
                                }
                                state.finish_import(added, vec![]);
                            })
                            .build(kit)
                            .key("theme-import-keep"),
                    )
                    .child(
                        Button::new(jsx!("Update existing"))
                            .control_size(ControlSize::Small)
                            .variant(ButtonVariant::Submit)
                            .on_press(|state: &mut AppState| {
                                let Some(d) = state.theme_import.as_mut() else {
                                    return;
                                };
                                let clashes = std::mem::take(&mut d.clashes);
                                let added = std::mem::take(&mut d.pending);
                                state.finish_import(added, clashes);
                            })
                            .build(kit)
                            .key("theme-import-update"),
                    ),
            );
        Dialog::new("theme-import", jsx!("Already installed"))
            .width(480.0)
            .fit()
            .open(true)
            .on_close(close)
            .child(body)
            .build(kit, overlays);
        return;
    }
    let empty = dialog.text.text.trim().is_empty();
    let mut add = Button::new(jsx!("Add theme"))
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Submit);
    if !empty {
        add = add.on_press(|state: &mut AppState| {
            let text = state
                .theme_import
                .as_ref()
                .map(|d| d.text.text.clone())
                .unwrap_or_default();
            if let Some(d) = state.theme_import.as_mut() {
                d.error = None;
            }
            state.import_themes(vec![(None, Ok(text))]);
        });
    }
    let body = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(crate::theme_search::section(state, &dialog.search, kit))
        .child(
            row()
                .w_full()
                .gap(12.0)
                .center_y()
                .child(el().h(1.0).grow(1.0).fill(kit.c.border_muted))
                .child(
                    text(jsx!("or import a file").to_uppercase())
                        .font(kit.ty.caption())
                        .color(kit.c.text_faint),
                )
                .child(el().h(1.0).grow(1.0).fill(kit.c.border_muted)),
        )
        .child(
            row()
                .w_full()
                .padding(16.0)
                .gap(12.0)
                .center_y()
                .radius(kit.radius.lg)
                .border(1.0, kit.c.border_muted)
                .border_dash(4.0, 3.0)
                .on_drop_files(|state: &mut AppState, paths: &[std::path::PathBuf], _| {
                    state.import_themes(read_theme_files(&*state.platform, paths.to_vec()));
                })
                .child(
                    col()
                        .grow(1.0)
                        .child(
                            text(jsx!("Theme file"))
                                .font(kit.ty.ui_medium)
                                .color(kit.c.text_base),
                        )
                        .child(
                            text(t!("Drop Ochre or VS Code .json files"))
                                .font(kit.ty.small)
                                .color(kit.c.text_muted),
                        ),
                )
                .child(
                    Button::new(t!("Choose files"))
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Outline)
                        .on_press_tx(|_: &mut AppState, tx: &mut Tx| AppState::pick_theme_files(tx))
                        .build(kit)
                        .key("theme-import-files"),
                ),
        )
        .child(
            TextArea::new(&dialog.text)
                .label(t!("Theme JSON"))
                .placeholder("{ \"version\": 1, \"name\": \"Aurora\", ... }")
                .width(None)
                .auto_grow(6, 12)
                .on_edit(|state: &mut AppState| {
                    &mut state.theme_import.get_or_insert_default().text
                })
                .build(kit)
                .key("theme-import-text"),
        )
        .children(dialog.error.clone().map(|e| {
            text(e)
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .wrap()
                .role("alert")
        }))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(
                    Button::new(t!("Cancel"))
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .on_press(close)
                        .build(kit)
                        .key("theme-import-cancel"),
                )
                .child(add.disabled(empty).build(kit).key("theme-import-add")),
        );
    Dialog::new("theme-import", jsx!("Add a theme"))
        .width(640.0)
        .fit()
        .open(true)
        .on_close(close)
        .child(body)
        .build(kit, overlays);
}

pub(crate) fn remove_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(id) = state.theme_remove.clone() else {
        return;
    };
    if crate::theme_collections::remove_dialog(state, kit, overlays, &id) {
        return;
    }
    let label = theme::theme(&id).label.clone();
    let body = col()
        .w_full()
        .padding(16.0)
        .gap(14.0)
        .child(
            text(t!(
                "You can bring it back anytime by importing its JSON file."
            ))
            .font(kit.ty.ui)
            .color(kit.c.text_muted)
            .wrap(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(
                    Button::new(t!("Cancel"))
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .on_press(|state: &mut AppState| state.theme_remove = None)
                        .build(kit)
                        .key("theme-remove-cancel"),
                )
                .child(
                    Button::new(t!("Remove theme"))
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Danger)
                        .on_press(move |state: &mut AppState| {
                            state.remove_theme_confirmed(id.clone())
                        })
                        .build(kit)
                        .key("theme-remove-confirm"),
                ),
        );
    Dialog::new(
        "theme-remove",
        t!("Remove \u{201c}{label}\u{201d}?", label = label),
    )
    .width(420.0)
    .fit()
    .open(true)
    .on_close(|state: &mut AppState| state.theme_remove = None)
    .child(body)
    .build(kit, overlays);
}

/// The Themes section's header buttons: Create theme and Add theme.
pub(crate) fn section_actions(kit: &Kit) -> El {
    row()
        .gap(6.0)
        .child(
            Button::new(t!("Create theme"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .icon(&icons::PAINTBRUSH)
                .on_press(|state: &mut AppState| {
                    if state.theme_draft.is_none() {
                        state.toggle_theme_editor();
                    }
                })
                .build(kit)
                .key("theme-create"),
        )
        .child(
            Button::new(jsx!("Add theme"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .icon(&icons::PLUS)
                .on_press_tx(|state: &mut AppState, tx: &mut Tx| {
                    state.theme_import = Some(Box::default());
                    tx.focus_when_shown("theme-search-input", false);
                })
                .build(kit)
                .key("theme-add"),
        )
}

/// A theme card's footer buttons (T3's Duplicate, Edit, Export, Remove; built-ins duplicate).
pub(crate) fn card_actions(t: &theme::Theme, kit: &Kit) -> El {
    let button = |icon: &'static rune::Icon, label: String| {
        IconButton::new(icon)
            .label(label)
            .control_size(ControlSize::Small)
            .variant(IconButtonVariant::Ghost)
    };
    let id = t.id.clone();
    let mut out = row().gap(2.0).child({
        let id2 = id.clone();
        button(
            &icons::COPY,
            t!("Duplicate {label}", label = theme::name(t)),
        )
        .on_press(move |state: &mut AppState| state.duplicate_theme(&id2))
        .build(kit)
        .key(format!("theme-{id}-duplicate"))
        .help(jsx!("Duplicate theme"))
    });
    if t.custom.is_some() {
        let (e, x, r) = (id.clone(), id.clone(), id.clone());
        out = out
            .child(
                button(&icons::PEN_LINE, t!("Edit {name}", name = t.label))
                    .on_press(move |state: &mut AppState| state.edit_theme(&e))
                    .build(kit)
                    .key(format!("theme-{id}-edit"))
                    .help(t!("Edit theme")),
            )
            .child(
                button(&icons::UPLOAD, t!("Export {label}", label = t.label))
                    .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                        state.export_theme(&x, tx)
                    })
                    .build(kit)
                    .key(format!("theme-{id}-export"))
                    .help(jsx!("Export theme file")),
            )
            .child(
                button(&icons::TRASH, t!("Remove {name}", name = t.label))
                    .on_press(move |state: &mut AppState| state.theme_remove = Some(r.clone()))
                    .build(kit)
                    .key(format!("theme-{id}-remove"))
                    .help(t!("Remove theme")),
            );
    }
    out
}
