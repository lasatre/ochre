//! What a browser makes of the desktop's settings, for each kind of rights, over a real host.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ochre_client::{Client, ConnectionState, Link, LinkEnd};
use ochre_engine::{Config, Ochre};
use ochre_host::Scopes;
use ochre_wire::Scope;
use ochre_wire::settings::{ColorScheme, DiffColorScheme, Settings, Webhook};

use crate::app::AppState;
use crate::page_platform::MemoryFiles;
use crate::platform::{Capabilities, StubPlatform};

fn engine(rt: &tokio::runtime::Handle) -> Ochre {
    rt.block_on(Ochre::open(Config {
        home: crate::test_home::new("page-settings"),
        claude_binary: Some("no-such-claude".into()),
        opencode_binary: Some("no-such-opencode".into()),
        gh_binary: None,
        glab_binary: None,
        mcp_port: 0,
    }))
    .expect("ochre")
}

/// A desktop that does not look like a fresh install.
fn desktop(ochre: &Ochre) {
    change(ochre, |s| {
        s.appearance.color_scheme = ColorScheme::Dark;
        s.appearance.typography.interface_size = 18;
        s.language = "de".into();
        s.timestamp_format = "24-hour".into();
        s.boring_sidebar = true;
        s.diffs.color_scheme = DiffColorScheme::BlueOrange;
        s.panel_widths.right_panel = 900;
        s.branch_name_prefix = "team".into();
        s.webhook = Some(Webhook {
            url: "https://hook.test/".into(),
            token: Some("hush".into()),
            on_idle: true,
            on_waiting: false,
        });
    });
}

fn change(ochre: &Ochre, edit: impl FnOnce(&mut Settings)) {
    let mut settings = ochre.settings();
    edit(&mut settings);
    ochre.update_settings(settings).expect("saved");
}

/// A page that is drawn before its host has answered, as a browser's first visit is.
struct Page {
    state: AppState,
    end: Option<LinkEnd>,
    files: Arc<MemoryFiles>,
    rt: tokio::runtime::Handle,
}

impl Page {
    fn open(rt: &tokio::runtime::Handle, files: Arc<MemoryFiles>) -> Self {
        let (link, end) = Link::pair_at(ConnectionState::Connecting);
        let client = Client::over(link, rt);
        let handle = rt.clone();
        let platform = StubPlatform::new(PathBuf::from("/page"), move |task| {
            handle.spawn(task);
        })
        .with_capabilities(Capabilities::BROWSER)
        .with_files(files.clone());
        let mut state = AppState::new(client, Arc::new(platform));
        state.setup(Arc::new(|| {}));
        Self {
            state,
            end: Some(end),
            files,
            rt: rt.clone(),
        }
    }

    fn connect(&mut self, ochre: &Ochre, scopes: Scopes) {
        let end = self.end.take().expect("connected once");
        end.connection.send_replace(ConnectionState::Connected);
        ochre_host::local::serve_end(ochre.clone(), scopes, end, &self.rt);
    }

    fn poll(&mut self) {
        std::thread::sleep(Duration::from_millis(20));
        let _ = self.state.poll(1.0, &mut rune::Tx::default());
    }

    #[track_caller]
    fn until(&mut self, what: &str, done: impl Fn(&AppState) -> bool) {
        let limit = Instant::now() + Duration::from_secs(10);
        while !done(&self.state) {
            assert!(Instant::now() < limit, "never: {what}");
            self.poll();
        }
    }

    fn settled(&mut self) {
        for _ in 0..10 {
            self.poll();
        }
        self.until("writes answered", |s| s.settings_writes == 0);
    }
}

fn runtime() -> tokio::runtime::Handle {
    crate::test_home::keep(tokio::runtime::Runtime::new().expect("runtime"))
}

fn no_files() -> Arc<MemoryFiles> {
    Arc::new(MemoryFiles::new([], || {}))
}

fn full() -> Scopes {
    Scopes::only(Scope::ALL).without_owner()
}

fn operate() -> Scopes {
    Scopes::only([Scope::Read, Scope::Operate, Scope::Files])
}

fn read() -> Scopes {
    Scopes::only([Scope::Read])
}

fn looks_like_the_desktop_and_follows_it(scopes: Scopes) {
    let rt = runtime();
    let ochre = engine(&rt);
    desktop(&ochre);
    let mut page = Page::open(&rt, no_files());
    page.connect(&ochre, scopes);
    page.until("the desktop's look", |s| {
        s.settings.appearance.color_scheme == ColorScheme::Dark
    });
    let s = &page.state.settings;
    assert_eq!(s.appearance.typography.interface_size, 18);
    assert_eq!((s.language.as_str(), s.boring_sidebar), ("de", true));
    assert_eq!(s.timestamp_format, "24-hour");
    assert_eq!(s.diffs.color_scheme, DiffColorScheme::BlueOrange);
    change(&ochre, |s| {
        s.appearance.color_scheme = ColorScheme::Light;
        s.working_shelf = false;
    });
    page.until("the desktop's change", |s| {
        s.settings.appearance.color_scheme == ColorScheme::Light
    });
    assert!(!page.state.settings.working_shelf);
    assert!(!crate::shelf::working_shelf());
}

#[test]
fn a_page_with_full_rights_looks_like_the_desktop() {
    looks_like_the_desktop_and_follows_it(full());
}

#[test]
fn a_page_with_operate_rights_looks_like_the_desktop() {
    looks_like_the_desktop_and_follows_it(operate());
}

#[test]
fn a_page_with_read_rights_looks_like_the_desktop() {
    looks_like_the_desktop_and_follows_it(read());
}

#[test]
fn an_admin_browser_that_saves_one_setting_leaves_the_others_alone() {
    let rt = runtime();
    let ochre = engine(&rt);
    desktop(&ochre);
    let before = ochre.settings();
    let mut page = Page::open(&rt, no_files());
    page.connect(&ochre, full());
    page.until("settings", |s| s.settings.webhook.is_some());
    page.state.settings.working_shelf = false;
    page.state.save_settings();
    page.settled();
    let expected = Settings {
        working_shelf: false,
        ..before
    };
    assert_eq!(ochre.settings(), expected);
}

/// A page with `scopes`, showing the desktop's look.
fn live(
    rt: &tokio::runtime::Handle,
    ochre: &Ochre,
    scopes: Scopes,
    files: Arc<MemoryFiles>,
) -> Page {
    let mut page = Page::open(rt, files);
    page.connect(ochre, scopes);
    page.until("the desktop's settings", |s| s.settings.boring_sidebar);
    page
}

#[test]
fn without_admin_a_changed_look_stays_in_the_browser_until_it_is_reset() {
    let rt = runtime();
    let ochre = engine(&rt);
    desktop(&ochre);
    let before = ochre.settings();
    for scopes in [operate(), read()] {
        let mut page = live(&rt, &ochre, scopes.clone(), no_files());
        page.state
            .set_appearance(true, |a| a.typography.interface_size = 13);
        page.settled();
        assert_eq!(page.state.settings_error, None);
        assert!(page.state.toasts.is_empty());
        assert_eq!(ochre.settings(), before, "the desktop keeps its own");

        // The next visit, before and after the host has answered.
        let mut page = Page::open(&rt, page.files.clone());
        let size = |s: &AppState| s.settings.appearance.typography.interface_size;
        assert_eq!(size(&page.state), 13);
        page.connect(&ochre, scopes);
        page.until("the desktop's settings", |s| s.settings.boring_sidebar);
        assert_eq!(size(&page.state), 13);
        // What the reset arrow puts back is the desktop's value.
        let default = page.state.defaults.appearance.typography.interface_size;
        assert_eq!(default, 18);
        page.state
            .set_appearance(true, |a| a.typography.interface_size = default);
        page.settled();
        assert!(
            page.state
                .client
                .own_settings()
                .is_some_and(|own| own.is_empty())
        );
        change(&ochre, |s| s.appearance.typography.interface_size = 17);
        page.until("the desktop's change", |s| size(s) == 17);
        change(&ochre, |s| s.appearance.typography.interface_size = 18);
    }
}

#[test]
fn all_own_looks_go_at_once_and_filters_stay() {
    let rt = runtime();
    let ochre = engine(&rt);
    desktop(&ochre);
    let mut page = live(&rt, &ochre, read(), no_files());
    page.state.settings.language = "fr".into();
    page.state.settings.boring_sidebar = false;
    page.state.settings.pull_requests.list.q = Some("mine".into());
    page.state.save_settings();
    page.settled();
    page.state.follow_the_desktop();
    let s = &page.state.settings;
    assert_eq!((s.language.as_str(), s.boring_sidebar), ("de", true));
    assert_eq!(s.pull_requests.list.q.as_deref(), Some("mine"));
}

#[test]
fn a_setting_a_browser_may_not_change_goes_back_and_says_so() {
    let rt = runtime();
    let ochre = engine(&rt);
    desktop(&ochre);
    let before = ochre.settings();
    let mut page = live(&rt, &ochre, operate(), no_files());
    page.state.settings.auto_pull = true;
    page.state.settings.working_shelf = false;
    page.state.save_settings();
    page.settled();
    assert!(!page.state.settings.auto_pull);
    assert!(!page.state.settings.working_shelf, "its own part is kept");
    assert_eq!(page.state.toasts.len(), 1);
    // Typed text that can never be saved does not stand in the way of the next change.
    page.state.settings_edits.branch_prefix.replace_text("mine");
    page.state.save_settings();
    page.settled();
    page.state.toasts.clear();
    page.state.settings.confirm_thread_delete = false;
    page.state.save_settings();
    page.settled();
    assert!(page.state.toasts.is_empty());
    assert_eq!(ochre.settings(), before);
}

#[test]
fn panel_sizes_belong_to_the_browser_with_any_rights() {
    let rt = runtime();
    let ochre = engine(&rt);
    desktop(&ochre);
    let before = ochre.settings();
    for scopes in [full(), read()] {
        let mut page = live(&rt, &ochre, scopes, no_files());
        assert_eq!(page.state.settings.panel_widths.right_panel, 0);
        page.state.settings.panel_widths.right_panel = 420;
        page.state.save_settings();
        page.settled();
        assert_eq!(ochre.settings(), before);
        let next = Page::open(&rt, page.files.clone());
        assert_eq!(next.state.settings.panel_widths.right_panel, 420);
    }
}
