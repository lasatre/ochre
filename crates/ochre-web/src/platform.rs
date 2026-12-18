//! What a page gives the app: a spawner over `spawn_local`, the query string as the environment,
//! `navigator.languages` as the system language, and a link to the host.

use std::path::PathBuf;
use std::sync::Arc;

use ochre_client::supervisor::{Options, supervise};
use ochre_client::{Client, ConnectionState, Link, Spawner};
use ochre_ui::{Capabilities, Platform, StubPlatform};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

use crate::transport::{Timers, Web};

fn spawn_local(task: ochre_core::marker::BoxTask) {
    wasm_bindgen_futures::spawn_local(task);
}

/// The page's platform: a stub with the browser's capabilities and URL flags as its environment.
#[expect(
    clippy::arc_with_non_send_sync,
    reason = "a page has one thread; `Platform` asks for Send only where threads exist"
)]
fn web_platform(search: String) -> Arc<dyn Platform> {
    Arc::new(
        StubPlatform::new(PathBuf::from("/ochre-web"), spawn_local)
            .with_capabilities(Capabilities::BROWSER)
            .with_env(move |name| crate::query_flag(&search, name)),
    )
}

/// A tab that wakes up, a page restored from the back-forward cache, or a network that returns:
/// the socket may be dead without any close event, so ask it now (`Client::reconnect` pings and
/// replaces a socket that does not answer).
fn nudge_on_wake(window: &web_sys::Window, client: &Client) {
    let wake = {
        let client = client.clone();
        Closure::<dyn FnMut()>::new(move || client.reconnect())
    };
    let visible = {
        let client = client.clone();
        Closure::<dyn FnMut()>::new(move || {
            let hidden = web_sys::window()
                .and_then(|w| w.document())
                .is_none_or(|d| d.hidden());
            if !hidden {
                client.reconnect();
            }
        })
    };
    let _ = window.add_event_listener_with_callback("pageshow", wake.as_ref().unchecked_ref());
    let _ = window.add_event_listener_with_callback("online", wake.as_ref().unchecked_ref());
    if let Some(document) = window.document() {
        let _ = document
            .add_event_listener_with_callback("visibilitychange", visible.as_ref().unchecked_ref());
    }
    // The page lives as long as the app does.
    wake.forget();
    visible.forget();
}

pub(crate) fn start() {
    let window = web_sys::window().expect("a page has a window");
    let languages: Vec<String> = window
        .navigator()
        .languages()
        .iter()
        .filter_map(|value| value.as_string())
        .collect();
    ochre_i18n::locale::set_system_locales(languages);
    let search = window.location().search().unwrap_or_default();

    let (link, end) = Link::pair_at(ConnectionState::Connecting);
    let client = Client::over(link, Spawner::new(spawn_local));
    spawn_local(Box::pin(supervise(
        Web::here(),
        Timers,
        end,
        Options::default(),
        None,
    )));
    nudge_on_wake(&window, &client);
    if let Err(error) = ochre_ui::run_in_page(client, web_platform(search)) {
        web_sys::console::error_1(&error.to_string().into());
    }
}
