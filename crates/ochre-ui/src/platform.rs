//! What the window needs from the machine it runs on, apart from the engine: the seam ADR-033
//! keeps for the browser build, where a page has no folders of its own. Only the native
//! implementation exists; later steps move the views, microphone and files behind it.
//! Sound, system toasts, Snap Shot capture, the power reading and the voice fake are here.

use std::path::{Path, PathBuf};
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

pub trait Platform: Send + Sync {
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

/// The client and platform of a window that runs the owner in-process: the client talks to the
/// engine over the in-process link, as a remote window would over a socket.
pub(crate) fn local_window(
    ochre: &ochre_engine::Ochre,
    rt: &tokio::runtime::Handle,
) -> (ochre_client::Client, std::sync::Arc<dyn Platform>) {
    let link = ochre_host::local::link(ochre.clone(), ochre_host::Scopes::owner(), rt);
    let client = ochre_client::Client::over(link, rt);
    // The first frame reads key rules and themes, so they are in before the window exists.
    client.refresh_blocking();
    // ... and so do the lists the first frame shows.
    client.synced_blocking(std::time::Duration::from_secs(10));
    (
        client,
        std::sync::Arc::new(NativePlatform::new(ochre.config().home.clone())),
    )
}

/// The desktop window: its data folder is the host's own, because the owner runs in-process.
pub struct NativePlatform {
    data_dir: PathBuf,
}

impl NativePlatform {
    pub fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl Platform for NativePlatform {
    fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn host_is_local(&self) -> bool {
        true
    }

    fn power(&self) -> Host {
        ochre_os::host_power::read()
    }

    fn notify_sound(&self, cue: Cue) {
        crate::native_notify::play(cue);
    }

    fn toast(&self, toast: SystemToast, activate: Activation) {
        crate::native_notify::toast(toast, activate);
    }

    fn capture_foreground(
        &self,
        include_accessibility: bool,
        flash: bool,
    ) -> Result<Captured, Skipped> {
        let result = ochre_engine::snapshot::capture_foreground(include_accessibility);
        if flash && let Ok(captured) = &result {
            ochre_os::flash(captured.bounds);
        }
        result
    }

    fn focus_own_window(&self) {
        ochre_os::focus_own_window();
    }

    fn voice_fake(&self) -> Option<VoiceFake> {
        std::env::var_os("OCHRE_VOICE_FAKE")?;
        Some(VoiceFake {
            text: std::env::var("OCHRE_VOICE_FAKE_TEXT")
                .unwrap_or_else(|_| "hello from the fake microphone".into()),
            delay: Duration::from_millis(
                std::env::var("OCHRE_VOICE_FAKE_DELAY_MS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0),
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_native_platform_keeps_its_data_folder_and_is_local() {
        let platform = NativePlatform::new(PathBuf::from("data"));
        assert_eq!(platform.data_dir(), Path::new("data"));
        assert!(platform.host_is_local());
    }

    #[test]
    fn a_window_state_has_a_client_that_syncs_and_a_platform() {
        use crate::app::AppState;
        use ochre_engine::{Config, Ochre};
        let rt: &'static tokio::runtime::Runtime =
            Box::leak(Box::new(tokio::runtime::Runtime::new().expect("runtime")));
        let home = tempfile::tempdir().expect("home");
        let ochre = rt
            .block_on(Ochre::open(Config {
                home: home.path().to_path_buf(),
                claude_binary: None,
                opencode_binary: None,
                gh_binary: None,
                glab_binary: None,
                mcp_port: 0,
            }))
            .expect("ochre");
        let state = AppState::new(ochre, rt.handle().clone());
        rt.block_on(state.client.synced());
        assert!(state.client.list_projects().is_empty());
        assert_eq!(state.platform.data_dir(), home.path());
    }
}
