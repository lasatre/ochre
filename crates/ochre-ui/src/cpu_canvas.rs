//! A page the GPU never takes over (a browser that blocks WebGL, a machine without a GPU) is drawn
//! on the CPU for good. Glass there costs a blur of everything behind it in every scrolled frame,
//! and the shadow over the thread list is computed as often, so both go. A browser that only lacks
//! permission is worth one hint.

use ochre_i18n::t;

use crate::app::AppState;

impl AppState {
    /// rune gave up on the GPU for this page.
    pub(crate) fn stay_on_cpu(&mut self) {
        self.cpu_canvas = true;
        let platform = self.platform.clone();
        let Some(browser) = platform.browser() else {
            return;
        };
        // Told once per browser: the file is kept with the page's other files.
        let told = platform.data_dir().join("webgl-hint.json");
        if browser.has_webgl() || platform.read(&told).is_ok() {
            return;
        }
        let _ = platform.write_atomic(&told, b"true");
        // It leaves by itself: rows scrolling under it are painted again in every frame.
        let until = self.clock + 15.0;
        self.toast_edit(|toast| {
            toast.until = Some(until);
            toast.title = t!("Ochre can run faster here");
            toast.description = Some(t!(
                "This browser blocks WebGL for this site, so scrolling is slower. You can allow it in the browser's site settings."
            ));
        });
    }

    /// The glass opacity surfaces are drawn with.
    pub(crate) fn glass(&self) -> u8 {
        if self.cpu_canvas {
            100
        } else {
            self.settings.appearance.glass_opacity
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use super::*;
    use crate::page_platform::Browser;
    use crate::{Activation, Cue, StubPlatform, SystemToast};

    struct Blocked(bool);
    impl Browser for Blocked {
        fn sound(&self, _: Cue) {}
        fn toast(&self, _: SystemToast, _: Activation) {}
        fn badge(&self, _: usize) {}
        fn allow_toasts(&self) {}
        fn reload(&self) {}
        fn sign_out(&self) {}
        fn has_no_network(&self) -> bool {
            false
        }
        fn has_webgl(&self) -> bool {
            self.0
        }
        fn icon(&self, _: &str) {}
        fn theme_color(&self, _: &str) {}
    }

    fn page(webgl: bool) -> Arc<dyn crate::Platform> {
        Arc::new(
            StubPlatform::new(PathBuf::from("/page"), |_| {})
                .with_files(Arc::new(crate::MemoryFiles::new([], || {})))
                .with_browser(Blocked(webgl)),
        )
    }

    fn state(platform: &Arc<dyn crate::Platform>) -> AppState {
        let runtime = tokio::runtime::Runtime::new().expect("a runtime");
        let (link, _end) = ochre_client::Link::pair_at(ochre_client::ConnectionState::Connecting);
        let client = ochre_client::Client::over(link, runtime.handle());
        AppState::new(client, platform.clone())
    }

    #[test]
    fn glass_turns_solid_and_the_hint_comes_once() {
        let platform = page(false);
        let mut first = state(&platform);
        assert!(first.glass() < 100);
        first.stay_on_cpu();
        assert_eq!((first.glass(), first.toasts.len()), (100, 1));
        // The next visit.
        let mut second = state(&platform);
        second.stay_on_cpu();
        assert_eq!((second.glass(), second.toasts.len()), (100, 0));
    }

    #[test]
    fn a_browser_that_allows_webgl_gets_no_hint() {
        let mut state = state(&page(true));
        state.stay_on_cpu();
        assert_eq!((state.glass(), state.toasts.len()), (100, 0));
    }
}
