//! This machine, for a window that runs on it: the sounds and toasts, the keyboard, the PATH,
//! the speakers, the microphone's fake and the pieces of Windows that SnapShots need. Nothing
//! here compiles for the browser build; `Platform` is what the rest of the window sees.

mod audio;
#[cfg(target_os = "linux")]
pub(crate) mod desktop;
mod notify;
mod path;
mod views;

use std::path::{Path, PathBuf};
use std::time::Duration;

use ochre_wire::background::Host;
use ochre_wire::snapshot::{Captured, DesktopShortcut, Skipped, Support};
use tokio::runtime::Handle;

use crate::notify_ui::{Activation, SystemToast};
use crate::platform::{
    AudioOutput, Capabilities, Cue, DirEntryInfo, KeyWatch, Platform, SpokenText, Task, Views,
    VoiceFake, WindowRequest,
};

/// The desktop window: its data folder is the host's own, because the owner runs in-process.
pub struct NativePlatform {
    data_dir: PathBuf,
    rt: Handle,
    closing: ClosingStops,
    requests: std::sync::Mutex<Option<Requests>>,
}

/// Where [`WindowRequest`]s for the window come from.
pub type Requests = std::sync::mpsc::Receiver<WindowRequest>;

/// Answers [`Platform::closing_stops`] for the process that opened the window.
pub type ClosingStops =
    std::sync::Arc<dyn Fn() -> Option<Vec<ochre_wire::closing::Work>> + Send + Sync>;

impl NativePlatform {
    /// `rt` runs the window's background jobs; it must outlive the window.
    pub fn new(data_dir: PathBuf, rt: Handle) -> Self {
        Self {
            data_dir,
            rt,
            closing: std::sync::Arc::new(|| None),
            requests: std::sync::Mutex::new(None),
        }
    }

    /// Hands the window what others ask of it; what came before it was up waits.
    pub fn with_requests(self, requests: Requests) -> Self {
        *self.requests.lock().unwrap_or_else(|e| e.into_inner()) = Some(requests);
        self
    }

    /// Says what ends with this process, when it may hold the engine.
    pub fn with_closing(mut self, stops: ClosingStops) -> Self {
        self.closing = stops;
        self
    }
}

impl Platform for NativePlatform {
    fn spawn(&self, task: Task) {
        drop(self.rt.spawn(task));
    }

    fn spawn_blocking(&self, work: Box<dyn FnOnce() + Send>) {
        drop(self.rt.spawn_blocking(work));
    }

    fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn host_is_local(&self) -> bool {
        true
    }

    #[cfg(any(windows, target_os = "linux"))]
    fn reveal_path(&self, path: PathBuf, done: crate::platform::Revealed) -> bool {
        self.spawn_blocking(Box::new(move || {
            done(ochre_os::editors::reveal(&path).map_err(|e| e.to_string()));
        }));
        true
    }

    fn power(&self) -> Host {
        ochre_os::host_power::read()
    }

    fn watch_screen(&self, tell: Box<dyn Fn(bool) + Send + Sync>) {
        ochre_os::watch_display(tell);
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            modifier_hold: ochre_os::keys::readable(),
            ..Capabilities::DESKTOP
        }
    }

    fn snap_shot_support(&self) -> Support {
        ochre_os::snapshot::support()
    }

    fn watch_desktop_shortcut(
        &self,
        tell: Box<dyn Fn(DesktopShortcut) + Send>,
    ) -> Result<KeyWatch, String> {
        ochre_os::watch_desktop_shortcut(tell).map(|watch| Box::new(watch) as KeyWatch)
    }

    fn notify_sound(&self, cue: Cue) {
        notify::play(cue);
    }

    fn toast(&self, toast: SystemToast, activate: Activation) {
        notify::toast(toast, activate);
    }

    fn capture_foreground(
        &self,
        include_accessibility: bool,
        flash: bool,
    ) -> Result<Captured, Skipped> {
        let result = ochre_os::snapshot::capture_foreground(include_accessibility);
        if flash && let Ok(captured) = &result {
            ochre_os::flash(captured.bounds);
        }
        result
    }

    fn close_toast(&self, tag: &str) {
        notify::close(tag);
    }

    fn badge(&self, count: usize) {
        notify::badge(count);
    }

    fn watch_requests(&self, tell: Box<dyn Fn(WindowRequest) + Send + Sync>) {
        let requests = self
            .requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(requests) = requests {
            let _ = std::thread::Builder::new()
                .name("ochre-requests".into())
                .spawn(move || requests.into_iter().for_each(tell));
        }
    }

    fn focus_own_window(&self) {
        ochre_os::focus_own_window();
        // Windows finds it by process; elsewhere the window has to ask itself.
        #[cfg(not(windows))]
        if let Some(window) = crate::browser_ui::main_window() {
            window.focus();
        }
    }

    fn closing_stops(&self) -> Option<Vec<ochre_wire::closing::Work>> {
        (self.closing)()
    }

    fn virtual_key(&self, name: &str) -> Option<u32> {
        ochre_os::keys::virtual_key(name)
    }

    fn key_down(&self, vk: u32) -> Option<bool> {
        ochre_os::keys::key_down(vk)
    }

    fn watch_modifier_pair(
        &self,
        pair: (u32, u32),
        on_press: Box<dyn Fn() + Send + Sync>,
    ) -> Result<KeyWatch, String> {
        ochre_os::watch_modifier_pair(pair, on_press).map(|watch| Box::new(watch) as KeyWatch)
    }

    fn path_offer(&self) -> Option<PathBuf> {
        path::offer()
    }

    fn add_to_path(&self, dir: &Path) -> Result<(), String> {
        path::add(dir)
    }

    fn env(&self, name: &str) -> Option<String> {
        std::env::var_os(name).map(|v| v.to_string_lossy().into_owned())
    }

    fn home_dir(&self) -> Option<PathBuf> {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
    }

    fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        std::fs::write(path, bytes)
    }

    fn write_atomic(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(tmp, path)
    }

    fn append(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        use std::io::Write;
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?
            .write_all(bytes)
    }

    fn is_file(&self, path: &Path) -> bool {
        path.is_file()
    }

    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn remove_file(&self, path: &Path) -> std::io::Result<()> {
        std::fs::remove_file(path)
    }

    fn create_dir_all(&self, path: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(path)
    }

    fn copy(&self, from: &Path, to: &Path) -> std::io::Result<u64> {
        std::fs::copy(from, to)
    }

    fn file_len(&self, path: &Path) -> Option<u64> {
        std::fs::metadata(path).ok().map(|m| m.len())
    }

    fn read_head(&self, path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(limit)
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    fn list_dir(&self, path: &Path) -> std::io::Result<Vec<DirEntryInfo>> {
        Ok(std::fs::read_dir(path)?
            .flatten()
            .map(|entry| DirEntryInfo {
                name: entry.file_name().to_string_lossy().into_owned(),
                is_dir: std::fs::metadata(entry.path()).is_ok_and(|m| m.is_dir()),
                path: entry.path(),
            })
            .collect())
    }

    fn audio_output(&self) -> Option<Box<dyn AudioOutput>> {
        audio::open()
    }

    fn view_factory(
        &self,
        parent: Option<ochre_webview::ParentWindow>,
        wake: rune::Waker,
    ) -> Option<Views> {
        views::open(&self.data_dir, parent, wake)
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
    fn speech_voices(&self) -> Vec<ochre_wire::read_aloud::SystemVoice> {
        if audio::speech_fake() {
            return vec![ochre_wire::read_aloud::SystemVoice {
                id: "fake-voice".into(),
                name: "Fake voice".into(),
                language: "en-US".into(),
            }];
        }
        ochre_os::speech::voices()
    }

    fn speech_speak(&self, text: &str, voice: &str, speed: f32) -> Result<SpokenText, String> {
        if audio::speech_fake() {
            return Ok(audio::fake_speech(text));
        }
        let spoken = ochre_os::speech::speak(text, voice, speed)?;
        Ok(SpokenText {
            rate: spoken.rate,
            samples: spoken.samples,
            words: spoken.words,
        })
    }
}
