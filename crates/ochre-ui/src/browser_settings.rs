//! T3's Settings page for the browser (`IntegrationsSettings.tsx`, `BrowserSettingsPanel`):
//! "Agent access", "Browsing" (with the browser profiles) and "Recordings".

use crate::broadcast::TextInput;
use ochre_i18n::t;
use ochre_wire::preview::{
    SEARCH_ENGINES, VIEWPORT_PRESETS, Viewport, ZOOM_LEVELS, is_valid_search_url_template,
    viewport_preset,
};
use rune::{El, col};
use rune_kit::{Kit, Select, SelectAppearance};

use crate::app::AppState;
use crate::settings_view::{Scoped, scoped_row, section, settings_row};

const LINK_TARGETS: [&str; 2] = ["system", "app"];

fn link_label(id: &str) -> String {
    match id {
        "app" => "Ochre".to_owned(),
        _ => t!("Your default browser"),
    }
}

fn engine_label(id: &str) -> String {
    match id {
        "duckduckgo" => "DuckDuckGo".to_owned(),
        "google" => "Google".to_owned(),
        "bing" => "Bing".to_owned(),
        "brave" => "Brave Search".to_owned(),
        "kagi" => "Kagi".to_owned(),
        "ecosia" => "Ecosia".to_owned(),
        _ => t!("Custom", context = "custom search engine"),
    }
}

fn appearance_label(id: &str) -> String {
    match id {
        "light" => t!("Light", context = "color scheme"),
        "dark" => t!("Dark", context = "color scheme"),
        _ => t!("System", context = "color scheme"),
    }
}

fn zoom_label(level: f64) -> String {
    format!("{}%", (level * 100.0).round() as i64)
}

fn viewport_label(viewport: &Viewport) -> String {
    match viewport {
        Viewport::Preset { id, .. } => viewport_preset(id)
            .map(|p| format!("{} ({} \u{d7} {})", p.label, p.width, p.height))
            .unwrap_or_default(),
        Viewport::Freeform { width, height } => format!("{width} \u{d7} {height}"),
        Viewport::Fill => t!(
            "Responsive",
            context = "browser viewport preset that follows the panel size"
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn picker<T: Clone + 'static>(
    id: &'static str,
    label: String,
    labels: Vec<String>,
    current: String,
    values: Vec<T>,
    state: &AppState,
    kit: &Kit,
    overlays: &mut Vec<El>,
    on_pick: impl Fn(&mut AppState, T) + 'static,
) -> El {
    let on_pick = std::rc::Rc::new(on_pick);
    Select::new(id, &labels)
        .appearance(SelectAppearance::Field)
        .width(220.0)
        .label(label)
        .current(Some(current.as_str()))
        .open(state.browser.tools.select_open == Some(id))
        .on_toggle(move |state: &mut AppState| {
            let open = &mut state.browser.tools.select_open;
            *open = if *open == Some(id) { None } else { Some(id) };
        })
        .on_close(|state: &mut AppState| state.browser.tools.select_open = None)
        .on_choose(move |state: &mut AppState, option, _| {
            state.browser.tools.select_open = None;
            if let Some(i) = labels.iter().position(|l| l == option)
                && let Some(value) = values.get(i)
            {
                on_pick(state, value.clone());
            }
        })
        .build(&crate::fields::select_kit(kit), overlays)
}

impl AppState {
    fn change_browser_settings(
        &mut self,
        change: impl FnOnce(&mut ochre_wire::settings::BrowserSettings),
    ) {
        change(&mut self.settings.browser);
        self.save_settings();
    }
}

/// The page.
pub(crate) fn page(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) -> El {
    let b = &state.settings.browser;

    let project = state.settings_project.is_some();
    let scoped = state.scoped();
    let access = scoped_row(
        state,
        kit,
        Scoped::AgentBrowserAccess,
        &t!("Agent browser access"),
        Some(&if project {
            t!(
                "Allow agents in this project to use the shared browser. Applies when the agent session next starts."
            )
        } else {
            t!("Allow agents to use the shared browser. Projects can override it.")
        }),
        crate::motion::Switch::new(scoped.browser.agent_access)
            .web()
            .label(t!("Agent browser access"))
            .hide_label()
            .on_toggle(|state: &mut AppState| {
                state.edit_scoped(|s| s.browser.agent_access = !s.browser.agent_access);
            })
            .build(kit),
    );

    let links = picker(
        "browser-link-target",
        t!("Open links in"),
        LINK_TARGETS.iter().map(|id| link_label(id)).collect(),
        link_label(&b.link_target),
        LINK_TARGETS.to_vec(),
        state,
        kit,
        overlays,
        |state, id| state.change_browser_settings(|b| b.link_target = id.to_owned()),
    );
    let links = settings_row(
        kit,
        &t!("Open links in"),
        Some(&t!(
            "Where links in the chat and terminal open. Hold \u{2318} or Ctrl while clicking a link to open it in your default browser either way."
        )),
        links,
    );

    let floating = settings_row(
        kit,
        &t!("Auto-show floating preview"),
        Some(&t!(
            "Show the floating preview when an agent opens a browser or device unless the agent says otherwise, and when you close the right panel."
        )),
        crate::motion::Switch::new(b.auto_show_floating_preview)
            .web()
            .label(t!("Auto-show floating preview"))
            .hide_label()
            .on_toggle(|state: &mut AppState| {
                state.change_browser_settings(|b| {
                    b.auto_show_floating_preview = !b.auto_show_floating_preview;
                });
            })
            .build(kit),
    );

    let mut engines: Vec<&'static str> = SEARCH_ENGINES.iter().map(|(id, _)| *id).collect();
    engines.push("custom");
    let engine = picker(
        "browser-search-engine",
        t!("Search engine"),
        engines.iter().map(|id| engine_label(id)).collect(),
        engine_label(&b.search_engine),
        engines,
        state,
        kit,
        overlays,
        |state, id| state.change_browser_settings(|b| b.search_engine = id.to_owned()),
    );
    let mut rows = vec![
        crate::browser_profiles::profiles_row(state, kit),
        links,
        floating,
        settings_row(
            kit,
            &t!("Search engine"),
            Some(&t!(
                "What the address bar searches when you type something that isn't a URL."
            )),
            engine,
        ),
    ];
    if b.search_engine == "custom" {
        let valid = is_valid_search_url_template(state.browser.tools.custom_url.text.trim());
        let input = TextInput::new(&state.browser.tools.custom_url)
            .label(t!("Custom search URL"))
            .placeholder("https://example.com/search?q=%s")
            .width(Some(280.0))
            .invalid(!state.browser.tools.custom_url.text.trim().is_empty() && !valid)
            .on_edit(|state: &mut AppState| &mut state.browser.tools.custom_url)
            .on_change(|state: &mut AppState, _| {
                let url = state.browser.tools.custom_url.text.trim().to_owned();
                state.change_browser_settings(|b| b.custom_search_url = url);
            })
            .build(kit);
        rows.push(settings_row(
            kit,
            &t!("Custom search URL"),
            Some(&if valid || state.browser.tools.custom_url.text.trim().is_empty() {
                t!("Use %s where the search terms go.")
            } else {
                t!("Enter an http or https URL containing %s. Searches use DuckDuckGo until then.")
            }),
            input,
        ));
    }

    let mut viewports = vec![Viewport::Fill];
    viewports.extend(VIEWPORT_PRESETS.iter().map(|p| Viewport::Preset {
        id: p.id.to_owned(),
        width: p.width,
        height: p.height,
    }));
    rows.push(settings_row(
        kit,
        &t!("Default browser viewport"),
        Some(&t!(
            "Tab size for you and agents. Fill fits the panel; other sizes show the device toolbar."
        )),
        picker(
            "browser-default-viewport",
            t!("Default browser viewport"),
            viewports.iter().map(viewport_label).collect(),
            viewport_label(&b.default_viewport),
            viewports,
            state,
            kit,
            overlays,
            |state, viewport| state.change_browser_settings(|b| b.default_viewport = viewport),
        ),
    ));
    rows.push(settings_row(
        kit,
        &t!("Default browser zoom"),
        Some(&t!("Page zoom applied to new browser tabs.")),
        picker(
            "browser-default-zoom",
            t!("Default browser zoom"),
            ZOOM_LEVELS.iter().map(|l| zoom_label(*l)).collect(),
            zoom_label(b.default_zoom),
            ZOOM_LEVELS.to_vec(),
            state,
            kit,
            overlays,
            |state, level| state.change_browser_settings(|b| b.default_zoom = level),
        ),
    ));
    let appearances = vec!["system", "light", "dark"];
    rows.push(settings_row(
        kit,
        &t!("Default browser appearance"),
        Some(&t!(
            "The color scheme pages are told to prefer. System follows your OS setting."
        )),
        picker(
            "browser-default-appearance",
            t!("Default browser appearance"),
            appearances.iter().map(|a| appearance_label(a)).collect(),
            appearance_label(&b.default_appearance),
            appearances,
            state,
            kit,
            overlays,
            |state, id| state.change_browser_settings(|b| b.default_appearance = id.to_owned()),
        ),
    ));

    let rates = vec![30u32, 60];
    let frame_rate = settings_row(
        kit,
        &t!("Browser recording frame rate"),
        Some(&t!(
            "Maximum recording rate. 30 fps saves CPU and storage; 60 fps is smoother."
        )),
        picker(
            "browser-recording-frame-rate",
            t!("Browser recording frame rate"),
            rates.iter().map(|r| format!("{r} fps")).collect(),
            format!("{} fps", b.recording_frame_rate),
            rates,
            state,
            kit,
            overlays,
            |state, rate| state.change_browser_settings(|b| b.recording_frame_rate = rate),
        ),
    );
    let key_presses = settings_row(
        kit,
        &t!("Show key presses in recordings"),
        Some(&t!(
            "Show pressed keys and shortcuts in new recordings. Password fields are excluded."
        )),
        crate::motion::Switch::new(b.recording_show_key_presses)
            .web()
            .label(t!("Show key presses in recordings"))
            .hide_label()
            .on_toggle(|state: &mut AppState| {
                state.change_browser_settings(|b| {
                    b.recording_show_key_presses = !b.recording_show_key_presses;
                });
            })
            .build(kit),
    );
    let mouse_presses = settings_row(
        kit,
        &t!("Show mouse presses in recordings"),
        Some(&t!(
            "Highlight mouse presses and held buttons in new recordings."
        )),
        crate::motion::Switch::new(b.recording_show_mouse_presses)
            .web()
            .label(t!("Show mouse presses in recordings"))
            .hide_label()
            .on_toggle(|state: &mut AppState| {
                state.change_browser_settings(|b| {
                    b.recording_show_mouse_presses = !b.recording_show_mouse_presses;
                });
            })
            .build(kit),
    );

    crate::browser_profiles::remove_dialog(state, kit, overlays);
    col()
        .w_full()
        .gap(24.0)
        .child(section(kit, &t!("Agent access"), "", vec![access]))
        .child(section(kit, &t!("Browsing"), "", rows))
        .child(section(
            kit,
            &t!("Recordings"),
            "",
            vec![frame_rate, key_presses, mouse_presses],
        ))
}

#[cfg(test)]
mod tests {
    use crate::settings_view::Scoped;

    #[test]
    fn a_project_overrides_agent_browser_access_and_resets_it() {
        let mut state = crate::browser_ui::tests::state();
        let project = ochre_core::ProjectId::from("project-a");
        state.settings_project = Some(project.clone());
        // Switching it off in project scope is that project's override only.
        state.edit_scoped(|s| s.browser.agent_access = !s.browser.agent_access);
        assert!(state.settings.browser.agent_access);
        let overrides = &state.settings.project_overrides["project-a"];
        assert_eq!(overrides.agent_browser_access, Some(false));
        assert!(!state.scoped().browser.agent_access);
        assert!(state.settings.for_project("project-b").browser.agent_access);
        // Reset drops the override, and with it the project's entry.
        state.reset_override(Scoped::AgentBrowserAccess);
        assert!(!state.settings.project_overrides.contains_key("project-a"));
        assert!(state.scoped().browser.agent_access);
        // With every project in scope the setting changes for all of them.
        state.settings_project = None;
        state.edit_scoped(|s| s.browser.agent_access = false);
        assert!(!state.settings.browser.agent_access);
        assert!(!state.settings.for_project("project-a").browser.agent_access);
    }
}
