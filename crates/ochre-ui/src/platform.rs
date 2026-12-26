//! What the window needs from the machine it runs on, apart from the engine: the seam ADR-033
//! keeps for the browser build, where a page has no folders of its own. [`NativePlatform`]
//! (`native/`, not built for wasm32) is the desktop's; [`StubPlatform`] answers "nothing here"
//! for tests and for the browser build until it has a platform of its own.
//! Background jobs, sound, system toasts, the keyboard, PATH, speakers, Snap Shot capture, the
//! power reading and the voice fake are here.

use std::any::Any;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ochre_core::marker::{BoxWork, MaybeSend, MaybeSync};
use ochre_wire::background::Host;
use ochre_wire::snapshot::{Captured, DesktopShortcut, Skipped, Sound, Support};

use crate::notify_ui::{Activation, SystemToast};

#[cfg(not(target_arch = "wasm32"))]
mod machine;
#[cfg(not(target_arch = "wasm32"))]
pub use machine::MachinePlatform;
#[cfg(test)]
pub(crate) mod recorder;

/// Why a link of the host's is not opened here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkRefused {
    /// It is no `http` or `https` address.
    NotWeb,
    /// It names the computer it is opened on, which is not the one that wrote it.
    ThisComputer,
}

/// A sound the app plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue {
    /// A thread finished.
    Completion,
    /// A thread needs you.
    Input,
    /// A Snap Shot was taken.
    SnapShot(Sound),
}

/// The scripted microphone of headless runs (`OCHRE_VOICE_FAKE`): never a real one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceFake {
    /// The sentence every recording "hears".
    pub text: String,
    /// How long the fake transcription takes.
    pub delay: Duration,
}

/// What a surface can do at all, so one place decides what Settings rows, palette entries and
/// buttons offer (ADR-031). The desktop has everything but the soft-keyboard extras.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// Web views of its own: the Preview browser, HTML renders and MCP app dialogs.
    pub web_views: bool,
    /// Voice dictation (a microphone and the dictation engine).
    pub dictation: bool,
    /// Snap Shot: capturing other windows.
    pub snap_shot: bool,
    /// "Reveal in the file manager" and opening a host path in a program of this machine.
    pub reveal_path: bool,
    /// The host's files are this machine's own.
    pub local_files: bool,
    /// System notifications while the window is in the background.
    pub system_toast: bool,
    /// Reading a held modifier (Ctrl+Q hold, hold-to-talk) outside the window.
    pub modifier_hold: bool,
    /// An extra row of Esc, Tab, Ctrl and arrows over the terminal (soft keyboards).
    pub terminal_keys_row: bool,
    /// More windows of the app (popped-out threads and players).
    pub window_popout: bool,
}

impl Capabilities {
    /// The desktop window.
    pub const DESKTOP: Self = Self {
        web_views: true,
        dictation: true,
        snap_shot: true,
        reveal_path: true,
        local_files: true,
        system_toast: true,
        modifier_hold: true,
        terminal_keys_row: false,
        window_popout: true,
    };

    /// A page in a browser (7.4): a remote window with a canvas and a soft keyboard.
    pub const BROWSER: Self = Self {
        web_views: false,
        dictation: false,
        snap_shot: false,
        reveal_path: false,
        local_files: false,
        system_toast: false,
        modifier_hold: false,
        terminal_keys_row: true,
        window_popout: false,
    };
}

/// What reaches a window from outside its own event loop.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowRequest {
    /// Come to the front: the app was started again. With what allows it to, where the desktop
    /// asks for that.
    Raise(Option<String>),
    /// Close without asking: the session ends, or the process was told to stop.
    Quit,
}

/// Hears how [`Platform::reveal_path`] went.
pub type Revealed = Box<dyn FnOnce(Result<(), String>) + Send>;

/// A background job of the window (no result: it sends a message back to the UI).
pub type Task = ochre_core::marker::BoxTask;

/// A way to make web views, and, in headless runs, the stand-in a test reads back.
pub struct Views {
    pub factory: Box<dyn ochre_webview::ViewFactory>,
    pub fake: Option<std::rc::Rc<ochre_webview::fake::FakeFactory>>,
}

/// One entry of a folder listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntryInfo {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

/// A running keyboard watch; dropping it stops it.
pub type KeyWatch = Box<dyn Any>;

/// One sound that is playing: the microphone test's recording.
pub trait AudioPlay {
    /// Whether it played to its end.
    fn finished(&self) -> bool;
    fn pause(&self);
    fn resume(&self);
    fn stop(&self);
}

/// A text a system voice spoke: mono samples at `rate` hertz, and when each word is said.
#[derive(Clone, Debug, PartialEq)]
pub struct SpokenText {
    pub rate: u32,
    pub samples: Vec<f32>,
    /// Offsets are characters of the text that was spoken.
    pub words: Vec<ochre_wire::read_aloud::SpeechWord>,
}

/// The speakers: opened once for as long as a recording is played.
pub trait AudioOutput {
    /// Starts mono `samples` at `rate` hertz.
    fn start(&self, samples: Vec<f32>, rate: u32, paused: bool) -> Box<dyn AudioPlay>;
}

pub trait Platform: MaybeSend + MaybeSync {
    /// What this surface can do at all (the desktop's, unless it says otherwise).
    fn capabilities(&self) -> Capabilities {
        Capabilities::DESKTOP
    }

    /// Runs a job off the UI thread (the window's tokio runtime when there is one).
    fn spawn(&self, task: Task);

    /// Runs blocking work off the UI thread.
    fn spawn_blocking(&self, work: BoxWork);

    /// The virtual-key code of a shortcut key as the keybinding rules name it, where this
    /// machine's keyboard can be read.
    fn virtual_key(&self, name: &str) -> Option<u32>;

    /// Whether the key is down now; `None` where the keyboard cannot be read.
    fn key_down(&self, vk: u32) -> Option<bool>;

    /// Calls `on_press` (from another thread, so it must return quickly) whenever both keys of
    /// `pair` are pressed together, until the watch is dropped.
    fn watch_modifier_pair(
        &self,
        pair: (u32, u32),
        on_press: Box<dyn Fn() + Send + Sync>,
    ) -> Result<KeyWatch, String>;

    /// How this machine captures windows. May ask the desktop: call it off the UI thread.
    fn snap_shot_support(&self) -> Support {
        Support::Missing
    }

    /// Asks the desktop for a shortcut of its own ([`Support::Desktop`]); `tell` runs on another
    /// thread until the watch is dropped.
    fn watch_desktop_shortcut(
        &self,
        _tell: Box<dyn Fn(DesktopShortcut) + Send>,
    ) -> Result<KeyWatch, String> {
        Err("this machine has no desktop shortcuts".to_owned())
    }

    /// The folder holding this app's program when it is not on the user's PATH and could be
    /// added (the installer does it for installed copies).
    fn path_offer(&self) -> Option<PathBuf>;

    /// Appends `dir` to the user's PATH.
    fn add_to_path(&self, dir: &Path) -> Result<(), String>;

    /// An environment variable of this machine (debug switches, `CLAUDE_CONFIG_DIR`).
    fn env(&self, name: &str) -> Option<String>;

    /// The user's home folder on this machine.
    fn home_dir(&self) -> Option<PathBuf>;

    /// A file of this machine (client-private data, or a file the user picked).
    fn read(&self, path: &Path) -> std::io::Result<Vec<u8>>;

    fn write(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()>;

    /// Writes beside the file and renames over it, so a crash never leaves half a file.
    fn write_atomic(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()>;

    /// Appends to the file, making it when it is not there.
    fn append(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()>;

    /// Whether `path` is a file, a folder, or either (is there anything there).
    fn is_file(&self, path: &Path) -> bool;

    fn is_dir(&self, path: &Path) -> bool;

    fn exists(&self, path: &Path) -> bool;

    fn remove_file(&self, path: &Path) -> std::io::Result<()>;

    fn create_dir_all(&self, path: &Path) -> std::io::Result<()>;

    fn copy(&self, from: &Path, to: &Path) -> std::io::Result<u64>;

    /// The size of a file; `None` when it is not there.
    fn file_len(&self, path: &Path) -> Option<u64>;

    /// The first `limit` bytes of a file.
    fn read_head(&self, path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
        let mut bytes = self.read(path)?;
        bytes.truncate(limit as usize);
        Ok(bytes)
    }

    fn list_dir(&self, path: &Path) -> std::io::Result<Vec<DirEntryInfo>>;

    /// The speakers, when there are any.
    fn audio_output(&self) -> Option<Box<dyn AudioOutput>>;

    /// Web views inside the app window `parent` (none while there is no window; headless debug
    /// runs get a stand-in); `wake` is called from any thread when they have news. `None` where this machine has no web views.
    fn view_factory(
        &self,
        parent: Option<ochre_webview::ParentWindow>,
        wake: rune::Waker,
    ) -> Option<Views>;

    /// Where files private to this client live (drafts, layouts, remembered choices).
    fn data_dir(&self) -> &Path;

    /// Shows a file of this machine in its folder, in the file manager the machine uses, off the UI
    /// thread; `done` hears how it went. `false` where the UI framework's own way will do.
    fn reveal_path(&self, _path: PathBuf, _done: Revealed) -> bool {
        false
    }

    /// Whether the host's files are on this machine, so a path it names can be opened directly.
    fn host_is_local(&self) -> bool;

    /// Whether the host is another computer paired with this one (a [`MachinePlatform`]). What it
    /// says is drawn and never acted on here: its settings, keys and links are its own.
    fn paired(&self) -> bool {
        false
    }

    /// The address to open for a link the host sent, once it was clicked.
    fn host_link(&self, url: &str) -> Result<String, LinkRefused> {
        Ok(url.to_owned())
    }

    /// The person picked, dropped or pasted these here, which lets a window of another machine
    /// read and write them.
    fn user_chose(&self, _paths: &[PathBuf]) {}

    /// This machine's power, idle and lock state for the background policy. Blocks for the
    /// query (about half a second): call it off the UI thread.
    fn power(&self) -> Host;

    /// Tells `tell` whether this machine's screen is on, now and at every change. A machine that
    /// cannot say never calls it.
    fn watch_screen(&self, _tell: Box<dyn Fn(bool) + Send + Sync>) {}

    /// Plays a sound; bursts of the same cue coalesce.
    fn notify_sound(&self, cue: Cue);

    /// Shows a system toast; clicking it fires `activate`.
    fn toast(&self, toast: SystemToast, activate: Activation);

    /// Takes the toast with this tag away, where the system lets one.
    fn close_toast(&self, _tag: &str) {}

    /// The number of toasts not yet seen, for a dock that a window cannot reach itself.
    fn badge(&self, _count: usize) {}

    /// Hears what the system wants of the window, from now on. Called once, with the window up.
    #[cfg(not(target_arch = "wasm32"))]
    fn watch_requests(&self, _tell: Box<dyn Fn(WindowRequest) + Send + Sync>) {}

    /// Captures the window in use, flashing its outline when asked. Slow (accessibility): call it
    /// off the UI thread.
    fn capture_foreground(
        &self,
        include_accessibility: bool,
        flash: bool,
    ) -> Result<Captured, Skipped>;

    /// Brings this app's window to the front.
    fn focus_own_window(&self);

    /// What ends when this window closes; `None` when that stops nothing, because the host is
    /// another process.
    fn closing_stops(&self) -> Option<Vec<ochre_wire::closing::Work>> {
        None
    }

    /// Where the host keeps attachments, when this window can read the folder itself (it runs
    /// beside the host).
    fn attachments_dir(&self) -> std::path::PathBuf {
        self.data_dir().join("attachments")
    }

    /// The browser this window is a page in; `None` for a desktop window. What only a page does
    /// (waiting out a break, the offline screens) asks for this.
    fn browser(&self) -> Option<&dyn crate::page_platform::Browser> {
        None
    }

    /// The voice fake when headless runs ask for it.
    fn voice_fake(&self) -> Option<VoiceFake>;

    /// The voices of this machine, for read aloud (none where it has no speech).
    fn speech_voices(&self) -> Vec<ochre_wire::read_aloud::SystemVoice> {
        Vec::new()
    }

    /// Speaks `text` with the system voice `voice` (empty: the default one) at `speed` times its
    /// pace, into audio and word positions. Blocking: call it off the UI thread.
    fn speech_speak(&self, _text: &str, _voice: &str, _speed: f32) -> Result<SpokenText, String> {
        Err("This computer has no system voices.".into())
    }
}

#[cfg(not(target_arch = "wasm32"))]
type Spawn = Box<dyn Fn(Task) + Send + Sync>;
#[cfg(target_arch = "wasm32")]
type Spawn = Box<dyn Fn(Task)>;

/// A machine with nothing to offer: no sound, keyboard, speakers or capture. Jobs run on the
/// runtime it is given. For tests that need no real desktop, and, with files and a browser given
/// to it, a page's platform.
pub struct StubPlatform {
    data_dir: PathBuf,
    spawner: Spawn,
    capabilities: Capabilities,
    env: Option<EnvLookup>,
    files: Option<std::sync::Arc<crate::page_platform::MemoryFiles>>,
    browser: Option<Box<dyn crate::page_platform::Browser>>,
}

#[cfg(not(target_arch = "wasm32"))]
type EnvLookup = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;
#[cfg(target_arch = "wasm32")]
type EnvLookup = Box<dyn Fn(&str) -> Option<String>>;

impl StubPlatform {
    /// `spawner` runs the jobs (a runtime's `spawn`, or the browser's `spawn_local`).
    pub fn new(
        data_dir: PathBuf,
        spawner: impl Fn(Task) + MaybeSend + MaybeSync + 'static,
    ) -> Self {
        Self {
            data_dir,
            spawner: Box::new(spawner),
            capabilities: Capabilities::DESKTOP,
            env: None,
            files: None,
            browser: None,
        }
    }

    /// What this surface says it can do (the browser page passes [`Capabilities::BROWSER`]).
    pub fn with_capabilities(mut self, capabilities: Capabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// Gives the window files of its own (a page's drafts and layouts).
    pub fn with_files(mut self, files: std::sync::Arc<crate::page_platform::MemoryFiles>) -> Self {
        self.files = Some(files);
        self
    }

    /// Makes the window a page of `browser`.
    pub fn with_browser(mut self, browser: impl crate::page_platform::Browser + 'static) -> Self {
        self.browser = Some(Box::new(browser));
        self
    }

    fn files(&self) -> std::io::Result<&crate::page_platform::MemoryFiles> {
        self.files.as_deref().ok_or_else(no_files)
    }

    /// Where [`Platform::env`] looks (a page's URL flags).
    pub fn with_env(
        mut self,
        env: impl Fn(&str) -> Option<String> + MaybeSend + MaybeSync + 'static,
    ) -> Self {
        self.env = Some(Box::new(env));
        self
    }
}

fn no_files() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "this machine has no files for the window",
    )
}

impl Platform for StubPlatform {
    fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    fn spawn(&self, task: Task) {
        (self.spawner)(task);
    }

    fn spawn_blocking(&self, work: BoxWork) {
        (self.spawner)(Box::pin(async move { work() }));
    }

    fn virtual_key(&self, _: &str) -> Option<u32> {
        None
    }

    fn key_down(&self, _: u32) -> Option<bool> {
        None
    }

    fn watch_modifier_pair(
        &self,
        _: (u32, u32),
        _: Box<dyn Fn() + Send + Sync>,
    ) -> Result<KeyWatch, String> {
        Err("this machine's keyboard cannot be watched".to_owned())
    }

    fn path_offer(&self) -> Option<PathBuf> {
        None
    }

    fn add_to_path(&self, _: &Path) -> Result<(), String> {
        Err("the PATH cannot be changed here".to_owned())
    }

    fn env(&self, name: &str) -> Option<String> {
        self.env.as_ref().and_then(|env| env(name))
    }

    fn home_dir(&self) -> Option<PathBuf> {
        None
    }

    fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
        self.files()?.read(path)
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        self.files()?.write(path, bytes);
        Ok(())
    }

    fn write_atomic(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        self.write(path, bytes)
    }

    fn append(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        self.files()?.append(path, bytes);
        Ok(())
    }

    fn is_file(&self, path: &Path) -> bool {
        self.file_len(path).is_some()
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.files().is_ok_and(|files| files.is_dir(path))
    }

    fn exists(&self, path: &Path) -> bool {
        self.is_file(path) || self.is_dir(path)
    }

    fn remove_file(&self, path: &Path) -> std::io::Result<()> {
        self.files()?.remove(path)
    }

    /// Folders are the prefixes of the files' names, so there is nothing to make.
    fn create_dir_all(&self, _: &Path) -> std::io::Result<()> {
        self.files().map(|_| ())
    }

    fn copy(&self, from: &Path, to: &Path) -> std::io::Result<u64> {
        let bytes = self.read(from)?;
        self.write(to, &bytes)?;
        Ok(bytes.len() as u64)
    }

    fn file_len(&self, path: &Path) -> Option<u64> {
        self.files().ok()?.len(path)
    }

    fn list_dir(&self, path: &Path) -> std::io::Result<Vec<DirEntryInfo>> {
        Ok(self.files()?.list(path))
    }

    fn audio_output(&self) -> Option<Box<dyn AudioOutput>> {
        None
    }

    fn view_factory(
        &self,
        _: Option<ochre_webview::ParentWindow>,
        _: rune::Waker,
    ) -> Option<Views> {
        None
    }

    fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn host_is_local(&self) -> bool {
        false
    }

    fn power(&self) -> Host {
        Host::default()
    }

    fn notify_sound(&self, cue: Cue) {
        if let Some(browser) = &self.browser {
            browser.sound(cue);
        }
    }

    fn toast(&self, toast: SystemToast, activate: Activation) {
        if let Some(browser) = &self.browser {
            browser.toast(toast, activate);
        }
    }

    fn browser(&self) -> Option<&dyn crate::page_platform::Browser> {
        self.browser.as_deref()
    }

    fn capture_foreground(&self, _: bool, _: bool) -> Result<Captured, Skipped> {
        Err(Skipped::Failed("no capture here".to_owned()))
    }

    fn focus_own_window(&self) {}

    fn voice_fake(&self) -> Option<VoiceFake> {
        None
    }
}

#[cfg(test)]
impl crate::app::AppState {
    /// A window over an engine in this process, through the in-process link: what the desktop
    /// app does, for tests that need a real host.
    pub(crate) fn over_engine(ochre: ochre_engine::Ochre, rt: tokio::runtime::Handle) -> Self {
        let link = ochre_host::local::link(ochre.clone(), ochre_host::Scopes::owner(), &rt);
        let client = ochre_client::Client::over(link, &rt);
        rt.block_on(client.refresh());
        client.synced_blocking(Duration::from_secs(10));
        let platform = std::sync::Arc::new(crate::native::NativePlatform::new(
            ochre.config().home.clone(),
            rt.clone(),
        ));
        let mut state = Self::new(client, platform);
        state.rt = Some(rt);
        state
    }
}

/// The desktop's platform over a runtime of its own, for tests of code that reads files.
#[cfg(test)]
pub(crate) fn native_for_tests() -> std::sync::Arc<dyn Platform> {
    native_at(PathBuf::new())
}

/// [`native_for_tests`] with `data_dir` as the data folder.
#[cfg(test)]
pub(crate) fn native_at(data_dir: PathBuf) -> std::sync::Arc<dyn Platform> {
    let rt = crate::test_home::keep(tokio::runtime::Runtime::new().expect("runtime"));
    std::sync::Arc::new(crate::native::NativePlatform::new(data_dir, rt))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_desktop_has_what_a_browser_page_lacks_and_wants_a_keys_row_only_there() {
        let desktop = StubPlatform::new(PathBuf::new(), |_| {}).capabilities();
        assert_eq!(desktop, Capabilities::DESKTOP);
        let browser = Capabilities::BROWSER;
        assert!(desktop.web_views && desktop.dictation && desktop.local_files);
        assert!(!browser.web_views && !browser.dictation && !browser.local_files);
        assert!(browser.terminal_keys_row && !desktop.terminal_keys_row);
    }

    #[test]
    fn a_stub_platform_can_say_what_a_page_can_do_and_read_its_flags() {
        let platform = StubPlatform::new(PathBuf::from("page"), |_| {})
            .with_capabilities(Capabilities::BROWSER)
            .with_env(|name| (name == "debug").then(|| "1".to_owned()));
        assert_eq!(platform.capabilities(), Capabilities::BROWSER);
        assert_eq!(platform.env("debug").as_deref(), Some("1"));
        assert_eq!(platform.env("lang"), None);
    }

    #[test]
    fn the_native_platform_keeps_its_data_folder_and_is_local() {
        let rt = crate::test_home::keep(tokio::runtime::Runtime::new().expect("runtime"));
        let platform = crate::native::NativePlatform::new(PathBuf::from("data"), rt);
        assert_eq!(platform.data_dir(), Path::new("data"));
        assert!(platform.host_is_local());
    }

    #[test]
    fn the_stub_platform_offers_nothing_and_runs_what_it_is_given() {
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = ran.clone();
        let platform = StubPlatform::new(PathBuf::from("stub"), |task| {
            block_on_task(task);
        });
        platform.spawn_blocking(Box::new(move || {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }));
        assert!(ran.load(std::sync::atomic::Ordering::SeqCst));
        assert!(platform.audio_output().is_none());
        assert!(platform.key_down(0x51).is_none());
        assert!(platform.path_offer().is_none());
        assert!(platform.capture_foreground(false, false).is_err());
        assert!(!platform.host_is_local());
    }

    fn block_on_task(task: Task) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        rt.block_on(task);
    }

    #[test]
    fn a_window_state_has_a_client_that_syncs_and_a_platform() {
        use crate::app::AppState;
        use ochre_engine::{Config, Ochre};
        let rt = crate::test_home::keep(tokio::runtime::Runtime::new().expect("runtime"));
        let home = crate::test_home::new("platform");
        let ochre = rt
            .block_on(Ochre::open(Config {
                home: home.clone(),
                claude_binary: Some("no-such-claude".into()),
                opencode_binary: Some("no-such-opencode".into()),
                gh_binary: None,
                glab_binary: None,
                mcp_port: 0,
            }))
            .expect("ochre");
        let state = AppState::over_engine(ochre, rt.clone());
        rt.block_on(state.client.synced());
        assert!(state.client.list_projects().is_empty());
        assert_eq!(state.platform.data_dir(), home);
    }
}
