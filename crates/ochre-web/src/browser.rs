//! The browser's side of the UI's page platform: sounds, notifications, the tab's title.

use std::rc::Rc;

use ochre_ui::{Activation, Browser, Cue, SystemToast};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{HtmlAudioElement, Notification, NotificationOptions, NotificationPermission};

use crate::keep::Keep;
use crate::transport::{reload, window};

pub(crate) struct Page {
    keep: Rc<Keep>,
    completion: Option<HtmlAudioElement>,
    input: Option<HtmlAudioElement>,
}

impl Page {
    pub(crate) fn new(keep: Rc<Keep>) -> Self {
        let cue =
            |name: &str| HtmlAudioElement::new_with_src(&format!("/app/cues/{name}.mp3")).ok();
        Self {
            keep,
            completion: cue("completion"),
            input: cue("input"),
        }
    }
}

/// Whether this page can show notifications at all: a secure context, and a browser that has them.
fn has_notifications() -> bool {
    js_sys::Reflect::has(&window(), &"Notification".into()).unwrap_or(false)
        && window().is_secure_context()
}

impl Browser for Page {
    fn sound(&self, cue: Cue) {
        let element = match cue {
            Cue::Completion => &self.completion,
            Cue::Input => &self.input,
            // A page captures no windows.
            Cue::SnapShot(_) => return,
        };
        // A burst of one sound is one sound, as on the desktop.
        if let Some(element) = element.as_ref().filter(|e| e.paused())
            && let Ok(playing) = element.play()
        {
            // Browsers refuse sound until the person has touched the page.
            wasm_bindgen_futures::spawn_local(async move {
                let _ = wasm_bindgen_futures::JsFuture::from(playing).await;
            });
        }
    }

    fn toast(&self, toast: SystemToast, activate: Activation) {
        if !has_notifications() || Notification::permission() != NotificationPermission::Granted {
            return;
        }
        let options = NotificationOptions::new();
        options.set_body(&toast.body);
        options.set_tag(&toast.tag);
        options.set_require_interaction(toast.long);
        let Ok(shown) = Notification::new_with_options(&toast.title, &options) else {
            return;
        };
        let notification = shown.clone();
        let on_click = Closure::once_into_js(move || {
            let _ = window().focus();
            notification.close();
            activate.fire();
        });
        shown.set_onclick(Some(on_click.unchecked_ref()));
    }

    fn badge(&self, count: usize) {
        if let Some(document) = window().document() {
            document.set_title(&match count {
                0 => "Ochre".to_owned(),
                count => format!("({count}) Ochre"),
            });
        }
    }

    fn allow_toasts(&self) {
        if has_notifications() && Notification::permission() == NotificationPermission::Default {
            let _ = Notification::request_permission();
        }
    }

    fn reload(&self) {
        reload();
    }

    fn sign_out(&self) {
        let keep = self.keep.clone();
        wasm_bindgen_futures::spawn_local(async move { keep.sign_out().await });
    }

    fn has_no_network(&self) -> bool {
        !window().navigator().on_line()
    }

    fn has_webgl(&self) -> bool {
        // A context of a canvas nothing else holds; it goes with it.
        window()
            .document()
            .and_then(|document| document.create_element("canvas").ok())
            .and_then(|canvas| canvas.dyn_into::<web_sys::HtmlCanvasElement>().ok())
            .is_some_and(|canvas| matches!(canvas.get_context("webgl2"), Ok(Some(_))))
    }

    fn icon(&self, data: &str) {
        set_all("link[rel=icon]", "href", data);
    }

    fn theme_color(&self, color: &str) {
        set_all("meta[name=theme-color]", "content", color);
    }
}

/// Sets an attribute of every element of the page a selector finds.
fn set_all(selector: &str, name: &str, value: &str) {
    let Some(found) = window()
        .document()
        .and_then(|document| document.query_selector_all(selector).ok())
    else {
        return;
    };
    for i in 0..found.length() {
        if let Some(element) = found
            .get(i)
            .and_then(|n| n.dyn_into::<web_sys::Element>().ok())
        {
            let _ = element.set_attribute(name, value);
        }
    }
}
