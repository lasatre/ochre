//! The web views of this machine: WebView2 child windows in the app window, or, in headless
//! runs that have no window, a stand-in that remembers what it is asked.

#[cfg(any(test, debug_assertions))]
use std::rc::Rc;

use ochre_webview::ParentWindow;

use crate::platform::Views;

pub(super) fn open(data_dir: &std::path::Path, parent: Option<ParentWindow>) -> Option<Views> {
    #[cfg(windows)]
    if let Some(parent) = parent {
        ochre_wire::browser_profile::prepare(&data_dir.join("browser"));
        return Some(Views {
            factory: Box::new(ochre_webview::wry_view::WryFactory::new(parent)),
            fake: None,
        });
    }
    #[cfg(not(windows))]
    let _ = parent;
    // Headless runs have no window: a stand-in that remembers what it is asked.
    #[cfg(any(test, debug_assertions))]
    {
        let _ = data_dir;
        let fake = Rc::new(ochre_webview::fake::FakeFactory::default());
        *fake.responder.borrow_mut() = fake_responder();
        return Some(Views {
            factory: Box::new(fake.clone()),
            fake: Some(fake),
        });
    }
    #[allow(unreachable_code)]
    {
        let _ = data_dir;
        None
    }
}

/// `OCHRE_FAKE_WEBVIEW=ok|refused|download`: how the headless stand-in answers a load, so the
/// tab's states can be snapped without a browser.
#[cfg(any(test, debug_assertions))]
fn fake_responder() -> Option<ochre_webview::fake::Responder> {
    use ochre_webview::ViewEvent;
    let mode = std::env::var("OCHRE_FAKE_WEBVIEW").ok()?;
    Some(Rc::new(move |url: &str| {
        let url = url.to_owned();
        let mut events = vec![ViewEvent::Navigating(url.clone())];
        match mode.as_str() {
            "refused" => events.push(ViewEvent::Failed {
                url,
                description: "ERR_CONNECTION_REFUSED".to_owned(),
            }),
            "download" => events.push(ViewEvent::Download {
                url,
                file_name: "report.pdf".to_owned(),
                saved_to: r"C:\Users\someone\Downloads\report.pdf".to_owned(),
            }),
            _ => {
                events.push(ViewEvent::Title("Fake page".to_owned()));
                events.push(ViewEvent::Loaded(url));
            }
        }
        events
    }))
}
