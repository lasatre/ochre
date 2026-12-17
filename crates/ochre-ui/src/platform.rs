//! What the window needs from the machine it runs on, apart from the engine: the seam ADR-033
//! keeps for the browser build, where a page has no folders of its own. [`NativePlatform`]
//! (`native/`, not built for wasm32) is the desktop's; [`StubPlatform`] answers "nothing here"
//! for tests and for the browser build until it has a platform of its own.
//! Background jobs, sound, system toasts, the keyboard, PATH, speakers, Snap Shot capture, the
//! power reading and the voice fake are here.

use std::any::Any;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;

use ochre_wire::background::Host;
use ochre_wire::snapshot::{Captured, Skipped, Sound};

use crate::notify_ui::{Activation, SystemToast};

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

/// A background job of the window (no result: it sends a message back to the UI).
pub type Task = Pin<Box<dyn Future<Output = ()> + Send>>;

/// A way to make web views, and, in headless runs, the stand-in a test reads back.
pub struct Views {
    pub factory: Box<dyn ochre_webview::ViewFactory>,
    pub fake: Option<std::rc::Rc<ochre_webview::fake::FakeFactory>>,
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

/// The speakers: opened once for as long as a recording is played.
pub trait AudioOutput {
    /// Starts mono `samples` at `rate` hertz.
    fn start(&self, samples: Vec<f32>, rate: u32, paused: bool) -> Box<dyn AudioPlay>;
}

pub trait Platform: Send + Sync {
    /// Runs a job off the UI thread (the window's tokio runtime when there is one).
    fn spawn(&self, task: Task);

    /// Runs blocking work off the UI thread.
    fn spawn_blocking(&self, work: Box<dyn FnOnce() + Send>);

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

    /// The folder holding this app's program when it is not on the user's PATH and could be
    /// added (the installer does it for installed copies).
    fn path_offer(&self) -> Option<PathBuf>;

    /// Appends `dir` to the user's PATH.
    fn add_to_path(&self, dir: &Path) -> Result<(), String>;

    /// The speakers, when there are any.
    fn audio_output(&self) -> Option<Box<dyn AudioOutput>>;

    /// Web views inside the app window `parent` (none while there is no window; headless debug
    /// runs get a stand-in). `None` where this machine has no web views.
    fn view_factory(&self, parent: Option<ochre_webview::ParentWindow>) -> Option<Views>;

    /// Where files private to this client live (drafts, layouts, remembered choices).
    fn data_dir(&self) -> &Path;

    /// Whether the host's files are on this machine, so a path it names can be opened directly.
    fn host_is_local(&self) -> bool;

    /// This machine's power, idle and lock state for the background policy. Blocks for the
    /// query (about half a second): call it off the UI thread.
    fn power(&self) -> Host;

    /// Plays a sound; bursts of the same cue coalesce.
    fn notify_sound(&self, cue: Cue);

    /// Shows a system toast; clicking it fires `activate`.
    fn toast(&self, toast: SystemToast, activate: Activation);

    /// Captures the window in use, flashing its outline when asked. Slow (accessibility): call it
    /// off the UI thread.
    fn capture_foreground(
        &self,
        include_accessibility: bool,
        flash: bool,
    ) -> Result<Captured, Skipped>;

    /// Brings this app's window to the front.
    fn focus_own_window(&self);

    /// Where the host keeps attachments, when this window can read the folder itself (it runs
    /// beside the host).
    fn attachments_dir(&self) -> std::path::PathBuf {
        self.data_dir().join("attachments")
    }

    /// The voice fake when headless runs ask for it.
    fn voice_fake(&self) -> Option<VoiceFake>;
}

/// A machine with nothing to offer: no sound, keyboard, speakers or capture. Jobs run on the
/// runtime it is given. For tests that need no real desktop, and the starting point of the
/// browser build.
pub struct StubPlatform {
    data_dir: PathBuf,
    spawner: Box<dyn Fn(Task) + Send + Sync>,
}

impl StubPlatform {
    /// `spawner` runs the jobs (a runtime's `spawn`, or the browser's `spawn_local`).
    pub fn new(data_dir: PathBuf, spawner: impl Fn(Task) + Send + Sync + 'static) -> Self {
        Self {
            data_dir,
            spawner: Box::new(spawner),
        }
    }
}

impl Platform for StubPlatform {
    fn spawn(&self, task: Task) {
        (self.spawner)(task);
    }

    fn spawn_blocking(&self, work: Box<dyn FnOnce() + Send>) {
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

    fn audio_output(&self) -> Option<Box<dyn AudioOutput>> {
        None
    }

    fn view_factory(&self, _: Option<ochre_webview::ParentWindow>) -> Option<Views> {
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

    fn notify_sound(&self, _: Cue) {}

    fn toast(&self, _: SystemToast, _: Activation) {}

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

#[cfg(test)]
mod tests {
    use super::*;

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
                claude_binary: None,
                opencode_binary: None,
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
