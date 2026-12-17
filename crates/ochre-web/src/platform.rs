//! What a page gives the app: a spawner over `spawn_local`, the query string as the environment,
//! `navigator.languages` as the system language, and a link to the host.

use std::path::PathBuf;
use std::sync::Arc;

use ochre_client::{Client, ConnectionState, Link, Spawner};
use ochre_ui::{Capabilities, Platform, StubPlatform};

fn spawn_local(task: ochre_core::marker::BoxTask) {
    wasm_bindgen_futures::spawn_local(task);
}

/// The page's platform: a stub with the browser's capabilities and URL flags as its environment.
fn web_platform(search: String) -> Arc<dyn Platform> {
    Arc::new(
        StubPlatform::new(PathBuf::from("/ochre-web"), spawn_local)
            .with_capabilities(Capabilities::BROWSER)
            .with_env(move |name| crate::query_flag(&search, name)),
    )
}

pub(crate) fn start() {
    let window = web_sys::window().expect("a page has a window");
    let navigator = window.navigator();
    let languages: Vec<String> = navigator
        .languages()
        .iter()
        .filter_map(|value| value.as_string())
        .collect();
    ochre_i18n::locale::set_system_locales(languages);
    let search = window.location().search().unwrap_or_default();

    // The transport is W7's: until it exists the link stays `Connecting` for good.
    let (link, end) = Link::pair_at(ConnectionState::Connecting);
    std::mem::forget(end);
    let client = Client::over(link, Spawner::new(spawn_local));
    if let Err(error) = ochre_ui::run_in_page(client, web_platform(search)) {
        web_sys::console::error_1(&error.to_string().into());
    }
}
