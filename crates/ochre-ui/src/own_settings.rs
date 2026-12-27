//! The settings a browser keeps to itself (T3's client settings, whose defaults are the
//! desktop's here): its window sizes, and without the `admin` scope every change to how Ochre
//! looks and behaves. `ochre_wire::looks` says which those are.

use std::path::PathBuf;

use ochre_i18n::t;
use ochre_wire::looks::Looks;
use ochre_wire::source_control::Cta;
use rune::{El, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::{AppState, SettingsEdits};
use crate::platform::Platform;

fn file(platform: &dyn Platform) -> PathBuf {
    platform.data_dir().join("own-settings.json")
}

pub(crate) fn read(platform: &dyn Platform) -> Looks {
    platform
        .read(&file(platform))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

impl AppState {
    /// Shows the settings as last read, with the text fields that hold them.
    pub(crate) fn adopt_settings(&mut self) {
        let before = SettingsEdits::of(&self.settings_shown, &self.scope_of(&self.settings_shown));
        let old = std::mem::replace(&mut self.settings, self.client.settings());
        self.settings_edits.follow(
            before,
            SettingsEdits::of(&self.settings, &self.scope_of(&self.settings)),
        );
        let shown = std::mem::replace(&mut *self.settings_shown, self.settings.clone());
        if shown.snooze_presets != self.settings.snooze_presets {
            self.sync_snooze_edits();
        }
        if shown.providers != self.settings.providers {
            self.sync_instances();
        }
        if shown.acp_agents != self.settings.acp_agents {
            self.acp_edits = crate::acp_ui::agent_edits(&self.settings.acp_agents);
        }
        if shown.browser.custom_search_url != self.settings.browser.custom_search_url {
            let url = self.settings.browser.custom_search_url.clone();
            self.browser.tools.custom_url.replace_text(&url);
        }
        let wrap = self.settings.appearance.typography.word_wrap;
        if old.appearance.typography.word_wrap != wrap {
            self.diff_wrap = wrap;
        }
        *self.defaults = self.client.default_settings();
        self.apply_settings();
    }

    /// Goes back to the settings that apply after a write was refused. What was typed stays,
    /// except where it can never be saved.
    pub(crate) fn restore_settings(&mut self) {
        if self.client.keeps_changes() {
            self.adopt_settings();
            return;
        }
        self.settings = self.client.settings();
        *self.settings_shown = self.settings.clone();
        self.apply_settings();
    }

    /// A write the policy or the host refused, or one that raced another, leaves the page showing
    /// what applies.
    pub(crate) fn settings_refused(&mut self, error: String) {
        self.restore_settings();
        let error = self.refusal(error);
        // The desktop shows it on the Settings page; a page has settings all over that a person
        // without the rights would see jump back for no reason.
        if self.client.keeps_changes() && !self.settings_open {
            self.toast(error, None, true, Cta::None);
        } else {
            self.settings_error = Some(error);
        }
    }

    /// Why the host refused a setting, in words that say where it can be changed.
    fn refusal(&self, error: String) -> String {
        #[cfg(not(target_arch = "wasm32"))]
        if self.platform.paired() {
            if self.offline() || self.may_manage() {
                return error;
            }
            return t!(
                "This computer may not change the settings of {name}. Pair it again with a link that allows \u{201c}{permission}\u{201d}.",
                permission = t!("Manage access"),
                name = self.machine_name.clone().unwrap_or_default()
            );
        }
        if self.client.keeps_changes() {
            return t!(
                "This browser may not change that setting. Change it in Ochre on the computer it runs on."
            );
        }
        error
    }

    /// What is drawn from a copy of its own instead of from `settings`.
    pub(crate) fn apply_settings(&mut self) {
        crate::app::share_settings(&*self.platform, &self.client, &self.settings);
        self.sync_snap_shot_hook();
        self.notify_settings_changed();
    }

    /// A settings write is through: writes down what the browser kept of it.
    pub(crate) fn own_settings_written(&mut self, saved: bool) {
        let Some(own) = self.client.own_settings() else {
            return;
        };
        let file = file(&*self.platform);
        if own.is_empty() {
            let _ = self.platform.remove_file(&file);
        } else if let Ok(bytes) = serde_json::to_vec(&*own) {
            let _ = self.platform.write_atomic(&file, &bytes);
        }
        // What the desktop changed meanwhile was held back while the write was out.
        if saved && self.settings_writes == 0 {
            self.adopt_settings();
        }
    }

    pub(crate) fn follow_the_desktop(&mut self) {
        if let Some(own) = self.client.own_settings() {
            self.client.keep_own_settings(own.without_shared());
            self.own_settings_written(true);
        }
    }
}

/// The Settings pages' note in a browser that may not change the desktop's settings, with the way
/// back once it has some of its own.
pub(crate) fn notice(state: &AppState, kit: &Kit) -> Option<El> {
    if !state.client.keeps_changes() {
        return None;
    }
    let own = state.client.own_settings()?;
    let changed = own.without_shared() != *own;
    Some(
        crate::layout::flow(row())
            .key("own-settings")
            .w_full()
            .padding(10.0)
            .gap(8.0)
            .center_y()
            .radius(kit.radius.lg)
            .fill(kit.c.layer_01)
            .child(
                text(t!("What you change about how Ochre looks and works stays in this browser. Other settings can only be changed on the computer Ochre runs on."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap()
                    .grow(1.0)
                    .shrink(),
            )
            .children(changed.then(|| {
                Button::new(t!("Use the computer's settings"))
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Outline)
                    .on_press(AppState::follow_the_desktop)
                    .build(kit)
                    .key("own-settings-reset")
            })),
    )
}

/// What a browser makes of the desktop's settings, for each kind of rights, over a real host.
#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use ochre_client::{Client, ConnectionState, Link, LinkEnd};
    use ochre_core::time::Instant;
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
            // The language is one for the whole process: another would reach the tests beside these.
            s.language = "en".into();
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
        assert_eq!((s.language.as_str(), s.boring_sidebar), ("en", true));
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
        page.state.settings.timestamp_format = "12-hour".into();
        page.state.settings.boring_sidebar = false;
        page.state.settings.pull_requests.list.q = Some("mine".into());
        page.state.save_settings();
        page.settled();
        page.state.follow_the_desktop();
        let s = &page.state.settings;
        assert_eq!(
            (s.timestamp_format.as_str(), s.boring_sidebar),
            ("24-hour", true)
        );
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
}
