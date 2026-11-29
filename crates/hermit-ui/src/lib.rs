//! Hermit's native desktop interface. Engine work stays on Tokio; Rune owns only UI state.

mod app;
mod diff_view;
mod fuzzy;
mod icons;
mod labels;
mod palette;
mod settings_view;
mod terminal_view;
mod theme;
mod view;

use anyhow::anyhow;
use hermit_engine::Hermit;
use rune::AppSpec;
use tokio::runtime::Handle;

use app::AppState;

fn overridden_init() -> AppState {
    unreachable!("App::init supplies the engine and runtime")
}

/// Opens Hermit's main window and blocks the calling (UI) thread until it closes.
///
/// The supplied runtime must outlive the window. Commands and the engine subscription run on its
/// worker threads; Rune's waker and poll hook transfer their results back to this thread.
pub fn run(hermit: Hermit, rt: Handle) -> anyhow::Result<()> {
    rune::set_app_id("codes.hermit.desktop");
    let spec = AppSpec {
        setup: Some(AppState::setup),
        poll: Some(AppState::poll),
        on_key: Some(AppState::handle_global_key),
        ..AppSpec::new("Hermit", (1280.0, 800.0), overridden_init, view::view)
    };
    rune::App::new(spec)
        .init(move || AppState::new(hermit, rt))
        .args(Vec::<String>::new())
        .try_run()
        .map_err(|error| anyhow!(error))
}
