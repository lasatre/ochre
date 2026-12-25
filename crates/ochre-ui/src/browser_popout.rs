//! T3's "Open separate preview window" / "Close separate preview window" (the More menu; T3's
//! `openPictureInPicture` in `desktop/src/preview/Manager.ts`): the tab's page in a window of
//! its own that stays above the others.
//!
//! T3 mirrors the page as screencast frames into a window that cannot be used. Ochre moves the
//! live web view into the window, so the page stays interactive and keeps painting; the tab in
//! the right panel shows a note and the way back while it is away. Closing the window, or the
//! tab, moves the page back.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ochre_i18n::t;
use ochre_webview::{Bounds, ParentWindow, View};
use rune::{
    AppSpec, CloseResponse, Color, Cx, El, Tx, WindowHandle, WindowOptions, WindowSpec,
    WindowsWindowOptions, col, el, row, text,
};

use crate::app::AppState;

/// What the popped-out window and the main window share (both run on the UI thread).
pub(crate) struct Popout {
    view: Rc<dyn View>,
    /// Its picture, for a page without a window of its own, and how big the page area is.
    painted: Option<Rc<crate::page_surface::Painted>>,
    area: Cell<[f32; 2]>,
    closed: Cell<bool>,
    window: RefCell<Option<WindowHandle>>,
    /// Where the page sat in the main window, for putting it back.
    home: Option<(Bounds, f32)>,
}

impl Popout {
    /// Puts the page back in the main window. Once only.
    fn restore(&self) {
        if self.closed.replace(true) {
            return;
        }
        if let Some(parent) = crate::browser_ui::main_parent() {
            self.view.move_to(&parent);
        }
        if let Some((bounds, scale)) = self.home {
            self.view.set_bounds(bounds, scale);
        }
    }
}

/// The popped-out window's state: its page fills it, under a bar of its own on Windows and Linux.
struct PopoutWindow {
    popout: Rc<Popout>,
    title: &'static str,
    appearance: ochre_wire::settings::Appearance,
}

/// The bar's height and its button's width.
const BAR: f32 = 32.0;
const CLOSE_WIDTH: f32 = 46.0;
/// Windows' red under the pointer on a close button.
const CLOSE_RED: Color = Color {
    r: 0.807_5,
    g: 0.005_8,
    b: 0.016_9,
    a: 1.0,
};

/// Its title and the one button of a tool window. rune would draw minimize too, and a tool
/// window has no taskbar button to come back from.
fn title_bar(state: &PopoutWindow, cx: &Cx<PopoutWindow>) -> El {
    let kit = crate::theme::look(&state.appearance, cx.system_dark()).kit;
    row()
        .key("popout-bar")
        .w_full()
        .h(BAR)
        .pl(12.0)
        .gap(8.0)
        .center_y()
        .fill(kit.c.bg_base)
        .window_drag()
        .child(
            text(state.title)
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .child(
            el().key("popout-close")
                .role("button")
                .label(t!("Close"))
                .size(CLOSE_WIDTH, BAR)
                .center()
                .hover(CLOSE_RED)
                .on_press(|state: &mut PopoutWindow| {
                    state.popout.restore();
                    if let Some(window) = state.popout.window.borrow().as_ref() {
                        window.close();
                    }
                })
                .child(crate::view::glyph(
                    &crate::icons::CLOSE,
                    14.0,
                    kit.c.text_base,
                )),
        )
}

fn window_view(state: &PopoutWindow, cx: &mut Cx<PopoutWindow>) -> El {
    let bar = (own_frame() || cx.chrome_insets().height > 0.0).then(|| title_bar(state, cx));
    let root = col()
        .w_full()
        .h_full()
        .children(bar)
        .child(page_area(state.popout.clone()));
    #[cfg(target_os = "linux")]
    if own_frame() {
        let line = crate::theme::look(&state.appearance, cx.system_dark())
            .kit
            .c
            .border_muted;
        return crate::own_frame::resizable(root, cx, line);
    }
    root
}

/// Whether the window opens bare, for Ochre to draw all of its frame.
fn own_frame() -> bool {
    #[cfg(target_os = "linux")]
    return crate::own_frame::is_on();
    #[cfg(not(target_os = "linux"))]
    false
}

fn page_area(popout: Rc<Popout>) -> El {
    el().key("popout-page")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .fill(Color::p3(0.067, 0.067, 0.067))
        .children(
            popout
                .painted
                .as_ref()
                .map(|p| p.filling::<PopoutWindow>(popout.area.get())),
        )
        .on_layout_tx(move |_: &mut PopoutWindow, rect, tx: &mut Tx| {
            popout.view.set_bounds(
                Bounds {
                    x: rect[0],
                    y: rect[1],
                    width: rect[2],
                    height: rect[3],
                },
                tx.scale(),
            );
            popout.view.set_visible(true);
            if popout.area.replace([rect[2], rect[3]]) == [rect[2], rect[3]] {
                tx.live_only();
            }
        })
}

fn close_requested(state: &mut PopoutWindow, _tx: &mut Tx) -> CloseResponse {
    state.popout.restore();
    CloseResponse::Close
}

impl crate::browser_ui::Browser {
    /// Whether the tab's page is in its own window right now.
    pub(crate) fn popped(&self, tab: &str) -> bool {
        self.tools.popouts.get(tab).is_some_and(|p| !p.closed.get())
    }
}

impl AppState {
    /// The More menu's toggle.
    pub(crate) fn browser_popout_toggle(&mut self, tab: &str) {
        if self.browser.popped(tab) {
            self.browser_popout_close(tab);
        } else {
            self.browser_popout_open(tab);
        }
    }

    fn browser_popout_open(&mut self, tab: &str) {
        let Some(page) = self.browser.pages.get(tab) else {
            return;
        };
        let title = self
            .browser
            .tab(tab)
            .map(|t| t.nav.title().to_owned())
            .filter(|t| !t.is_empty());
        let popout = Rc::new(Popout {
            view: page.view_rc(),
            painted: self.browser.painted(tab),
            area: Cell::default(),
            closed: Cell::new(false),
            window: RefCell::new(None),
            home: self.browser.rect_of(tab),
        });
        page.visible.set(true);
        // The window's title is fixed for its life; T3's is the page's title when there is one.
        let title: &'static str = Box::leak(
            match title.filter(|_| !self.settings.broadcast_mode) {
                None if self.settings.broadcast_mode => crate::broadcast::APP.to_owned(),
                Some(title) => t!("Preview \u{b7} {title}", title = title),
                None => t!("Browser preview"),
            }
            .into_boxed_str(),
        );
        let key = format!("preview-popout-{tab}");
        let spec = WindowSpec::new(
            key,
            AppSpec {
                min_size: Some((240.0, 160.0)),
                poll: Some(|state: &mut PopoutWindow, _, _| {
                    let painted = state.popout.painted.as_ref();
                    painted.is_some_and(|p| p.take_stale())
                }),
                ..AppSpec::new(title, (480.0, 320.0), || unreachable!(), window_view)
            },
        )
        .on_close_request(close_requested)
        .on_ime(|state: &mut PopoutWindow, event, _| {
            let painted = state.popout.painted.as_ref();
            painted.is_some_and(|p| p.ime(event))
        })
        .state(PopoutWindow {
            popout: popout.clone(),
            title,
            appearance: self.settings.appearance.clone(),
        })
        .titlebar(rune::Titlebar::new(BAR).controls(false))
        // T3's window is `skipTaskbar`: a tool window has no taskbar button.
        .configured_options(
            WindowOptions {
                always_on_top: true,
                borderless: own_frame(),
                ..WindowOptions::default()
            }
            .windows(WindowsWindowOptions::default().tool_window(true)),
        )
        .on_created({
            let popout = popout.clone();
            #[cfg(debug_assertions)]
            let platform = self.platform.clone();
            move |window| {
                let parent: ParentWindow = {
                    let window = window.clone();
                    Rc::new(move |lend| {
                        let _ = window.with_raw_handle(lend);
                    })
                };
                #[cfg(debug_assertions)]
                if platform.env("OCHRE_DEBUG_BROWSER_LOG").is_some() {
                    eprintln!("popout window created");
                }
                popout.view.move_to(&parent);
                *popout.window.borrow_mut() = Some(window);
            }
        });
        #[cfg(debug_assertions)]
        if self.platform.env("OCHRE_DEBUG_BROWSER_LOG").is_some() {
            eprintln!("popout opening for {tab}");
        }
        let handle = rune::open_window(spec);
        if popout.window.borrow().is_none() {
            *popout.window.borrow_mut() = Some(handle);
        }
        self.browser.tools.popouts.insert(tab.to_owned(), popout);
    }

    /// Broadcast mode changed what the windows may be called: a title is fixed for a window's
    /// life, so each is opened again.
    pub(crate) fn browser_popout_titles(&mut self) {
        let tabs: Vec<String> = self.browser.tools.popouts.keys().cloned().collect();
        for tab in tabs {
            self.browser_popout_close(&tab);
            self.browser_popout_open(&tab);
        }
    }

    /// Brings the page back and closes its window.
    pub(crate) fn browser_popout_close(&mut self, tab: &str) {
        if let Some(popout) = self.browser.tools.popouts.remove(tab) {
            popout.restore();
            if let Some(window) = popout.window.borrow().as_ref() {
                window.close();
            }
        }
    }

    /// `OCHRE_DEBUG_BROWSER_POPOUT=<seconds>`: pops the first loaded page out as the More menu
    /// would, and puts it back after that many seconds (debug builds; no input to press it with).
    #[cfg(debug_assertions)]
    pub(crate) fn debug_popout_tick(&mut self, tab: &str, tx: &mut Tx) {
        thread_local! {
            static STARTED: Cell<Option<f64>> = const { Cell::new(None) };
            static DONE: Cell<bool> = const { Cell::new(false) };
        }
        let Some(seconds) = self
            .platform
            .env("OCHRE_DEBUG_BROWSER_POPOUT")
            .and_then(|s| s.parse::<f64>().ok())
        else {
            return;
        };
        if DONE.get() {
            return;
        }
        let now = self.clock;
        match STARTED.get() {
            None => {
                let loaded = self.browser.tab(tab).is_some_and(|t| {
                    matches!(t.nav, ochre_wire::preview::NavStatus::Success { .. })
                });
                if loaded && self.browser.pages.get(tab).is_some_and(|p| p.visible.get()) {
                    STARTED.set(Some(now));
                    self.browser_popout_toggle(tab);
                }
            }
            Some(at) if now >= at + seconds => {
                DONE.set(true);
                self.browser_popout_toggle(tab);
            }
            Some(_) => {}
        }
        tx.wake_at(now + 0.25);
    }

    /// The main window is closing: its popped-out windows go with it.
    pub(crate) fn browser_popouts_close_all(&mut self, tx: &mut Tx) {
        let tabs: Vec<String> = self.browser.tools.popouts.keys().cloned().collect();
        if tabs.is_empty() {
            return;
        }
        for tab in tabs {
            self.browser_popout_close(&tab);
        }
        tx.quit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ochre_wire::preview::TabReport;

    fn open_tab(state: &mut AppState) -> String {
        let thread = state.selected.clone().expect("thread");
        let tab = state
            .client
            .preview_open(&thread, Some("https://example.com/"), None)
            .expect("opens");
        state.browser_refresh_tabs();
        state.ensure_page(&tab.tab_id, &thread, Some("https://example.com/"));
        state.client.preview_report(
            &thread,
            &tab.tab_id,
            TabReport {
                nav: ochre_wire::preview::NavStatus::Success {
                    url: "https://example.com/".into(),
                    title: "Example".into(),
                },
                can_go_back: false,
                can_go_forward: false,
            },
        );
        state.browser_refresh_tabs();
        tab.tab_id
    }

    #[test]
    fn a_popped_out_page_is_left_alone_by_the_main_window_until_it_returns() {
        let mut state = crate::browser_ui::tests::state();
        let tab = open_tab(&mut state);
        let view = state
            .browser
            .fake
            .clone()
            .expect("fake")
            .view(0)
            .expect("view");
        state.browser.set_page_bounds(
            &tab,
            Bounds {
                x: 1.0,
                y: 2.0,
                width: 300.0,
                height: 200.0,
            },
            1.0,
        );
        assert_eq!(view.bounds.get().width, 300.0);

        state.browser_popout_toggle(&tab);
        assert!(state.browser.popped(&tab));
        // The main window's layout no longer moves the page.
        state.browser.set_page_bounds(
            &tab,
            Bounds {
                x: 5.0,
                y: 5.0,
                width: 640.0,
                height: 480.0,
            },
            1.0,
        );
        assert_eq!(view.bounds.get().width, 300.0);
        // Nor does it hide it or choose the tab's page for eviction.
        state.browser_sync_visibility();
        assert!(view.visible.get() || !view.calls().iter().any(|c| c == "visible false"));

        state.browser_popout_toggle(&tab);
        assert!(!state.browser.popped(&tab));
        // The page goes back where it was in the main window.
        assert_eq!(view.bounds.get().width, 300.0);
    }

    #[test]
    fn a_popped_out_window_has_a_bar_of_its_own_over_the_page() {
        let mut state = crate::browser_ui::tests::state();
        let tab = open_tab(&mut state);
        state.browser_popout_toggle(&tab);
        let popout = state.browser.tools.popouts[&tab].clone();
        let mut ui = rune::Runtime::new(
            PopoutWindow {
                popout: popout.clone(),
                title: "Preview",
                appearance: state.settings.appearance.clone(),
            },
            window_view,
            (480.0, 320.0),
            rune::Env::new(true, 1.0),
        );
        ui.frame(0.0);
        let page = |ui: &rune::Runtime<PopoutWindow>| ui.presented("popout-page").expect("page").0;
        assert_eq!(page(&ui), [0.0, 0.0, 480.0, 320.0], "a system title bar");

        let mut insets = rune::ChromeInsets::default();
        insets.height = BAR;
        ui.set_chrome_insets(insets);
        for i in 1..60 {
            ui.frame(f64::from(i) / 60.0);
        }
        assert_eq!(page(&ui), [0.0, BAR, 480.0, 320.0 - BAR]);
        ui.pointer_move(200.0, 16.0);
        ui.pointer_down(200.0, 16.0);
        ui.pointer_move(212.0, 16.0);
        assert!(ui.take_titlebar_action().is_some(), "the title moves it");
        ui.pointer_up(200.0, 16.0);
        assert!(!popout.closed.get());
        let (close, _) = ui.presented("popout-close").expect("its button");
        assert_eq!(close, [434.0, 0.0, CLOSE_WIDTH, BAR]);
        ui.frame(2.0);
        ui.pointer_move(460.0, 16.0);
        ui.pointer_down(460.0, 16.0);
        ui.pointer_up(460.0, 16.0);
        ui.frame(2.1);
        assert!(popout.closed.get(), "the page goes back");
    }

    #[test]
    fn a_page_nobody_sees_is_quiet() {
        let mut state = crate::browser_ui::tests::state();
        let tab = open_tab(&mut state);
        let fake = state.browser.fake.clone().expect("fake");
        let view = fake.view(0).expect("view");
        let sound = || -> Vec<String> {
            let calls = view.calls();
            calls
                .into_iter()
                .filter(|c| c.starts_with("muted"))
                .collect()
        };
        assert_eq!(sound(), ["muted true"], "quiet until it shows");
        let show = |state: &crate::app::AppState| {
            state.browser.shown.borrow_mut().push(tab.clone());
            state.browser_sync_visibility();
        };
        show(&state);
        show(&state);
        assert_eq!(sound(), ["muted true", "muted false"]);
        state.browser_sync_visibility();
        assert_eq!(sound().last().map(String::as_str), Some("muted true"));
        // A tab muted by hand stays quiet when it shows again.
        state.toggle_tab_muted(&tab);
        show(&state);
        assert_eq!(sound().len(), 3);
        state.toggle_tab_muted(&tab);
        show(&state);
        assert_eq!(sound().last().map(String::as_str), Some("muted false"));
        // In a window of its own it is seen.
        state.browser_popout_toggle(&tab);
        state.browser_sync_visibility();
        assert_eq!(sound().len(), 4);
    }

    #[test]
    fn closing_a_tab_closes_its_window() {
        let mut state = crate::browser_ui::tests::state();
        let tab = open_tab(&mut state);
        state.browser_popout_toggle(&tab);
        assert!(state.browser.popped(&tab));
        state.close_browser_tab(&tab);
        assert!(!state.browser.popped(&tab));
        assert!(state.browser.tools.popouts.is_empty());
    }
}
