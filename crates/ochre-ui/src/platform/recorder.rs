//! "This computer" for the tests of another machine's window. It holds a few files in memory and
//! writes down what is asked of it, so a guard that is missing fails the test: nothing here can
//! reach the computer the tests run on.

#![allow(clippy::unwrap_used, reason = "tests")]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ochre_core::marker::BoxWork;
use ochre_wire::background::Host;
use ochre_wire::snapshot::{Captured, DesktopShortcut, Skipped, Support};

use super::*;
use crate::page_platform::MemoryFiles;

pub(crate) struct Recorder {
    rt: tokio::runtime::Handle,
    asked: Arc<Mutex<Vec<String>>>,
    files: MemoryFiles,
    /// Its own data folder.
    pub(crate) own: PathBuf,
    /// What the machine keeps in its own folder is not written down.
    folder: PathBuf,
}

impl Recorder {
    pub(crate) fn new() -> Self {
        let own = PathBuf::from("/this-computer");
        Self {
            rt: crate::test_home::keep(tokio::runtime::Runtime::new().unwrap()),
            asked: Arc::default(),
            files: MemoryFiles::new([], || {}),
            folder: own.join("machines").join("m"),
            own,
        }
    }

    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    /// Puts a file there without writing it down.
    pub(crate) fn put(&self, path: &Path, bytes: &[u8]) {
        self.files.write(path, bytes);
    }

    pub(crate) fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }

    fn note(&self, what: &str) {
        self.asked.lock().unwrap().push(what.to_owned());
    }

    fn file<'a>(&self, what: &str, path: &'a Path) -> &'a Path {
        if !path.starts_with(&self.folder) {
            self.note(&format!("{what} {}", path.display()));
        }
        path
    }
}

impl Platform for Recorder {
    fn spawn(&self, task: Task) {
        drop(self.rt.spawn(task));
    }

    fn spawn_blocking(&self, work: BoxWork) {
        drop(self.rt.spawn_blocking(work));
    }

    fn data_dir(&self) -> &Path {
        &self.own
    }

    fn host_is_local(&self) -> bool {
        true
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::DESKTOP
    }

    fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
        self.files.read(self.file("read", path))
    }

    fn read_head(&self, path: &Path, _: u64) -> std::io::Result<Vec<u8>> {
        self.files.read(self.file("read", path))
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        self.files.write(self.file("write", path), bytes);
        Ok(())
    }

    fn write_atomic(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        self.write(path, bytes)
    }

    fn append(&self, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        self.files.append(self.file("write", path), bytes);
        Ok(())
    }

    fn is_file(&self, path: &Path) -> bool {
        self.files.len(self.file("look", path)).is_some()
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.files.is_dir(self.file("look", path))
    }

    fn exists(&self, path: &Path) -> bool {
        self.is_file(path) || self.files.is_dir(path)
    }

    fn file_len(&self, path: &Path) -> Option<u64> {
        self.files.len(self.file("look", path))
    }

    fn remove_file(&self, path: &Path) -> std::io::Result<()> {
        self.files.remove(self.file("remove", path))
    }

    fn create_dir_all(&self, path: &Path) -> std::io::Result<()> {
        self.file("create", path);
        Ok(())
    }

    fn copy(&self, from: &Path, to: &Path) -> std::io::Result<u64> {
        let bytes = self.read(from)?;
        self.write(to, &bytes)?;
        Ok(bytes.len() as u64)
    }

    fn list_dir(&self, path: &Path) -> std::io::Result<Vec<DirEntryInfo>> {
        Ok(self.files.list(self.file("list", path)))
    }

    fn reveal_path(&self, path: PathBuf, _: Revealed) -> bool {
        self.note(&format!("reveal {}", path.display()));
        true
    }

    fn view_factory(
        &self,
        _: Option<ochre_webview::ParentWindow>,
        _: rune::Waker,
    ) -> Option<Views> {
        self.note("web views");
        None
    }

    fn power(&self) -> Host {
        self.note("power");
        Host {
            idle_secs: Some(1),
            ..Host::default()
        }
    }

    /// Not written down: Linux has to be asked at every start, and this computer's own settings
    /// say what comes of it.
    fn snap_shot_support(&self) -> Support {
        Support::Keys
    }

    fn capture_foreground(&self, _: bool, _: bool) -> Result<Captured, Skipped> {
        self.note("capture");
        Err(Skipped::Failed(String::new()))
    }

    fn watch_modifier_pair(
        &self,
        _: (u32, u32),
        _: Box<dyn Fn() + Send + Sync>,
    ) -> Result<KeyWatch, String> {
        self.note("keyboard watch");
        Ok(Box::new(()))
    }

    fn watch_desktop_shortcut(
        &self,
        _: Box<dyn Fn(DesktopShortcut) + Send>,
    ) -> Result<KeyWatch, String> {
        self.note("keyboard watch");
        Ok(Box::new(()))
    }

    fn virtual_key(&self, _: &str) -> Option<u32> {
        None
    }

    fn key_down(&self, _: u32) -> Option<bool> {
        None
    }

    fn path_offer(&self) -> Option<PathBuf> {
        self.note("PATH");
        Some(self.own.clone())
    }

    fn add_to_path(&self, _: &Path) -> Result<(), String> {
        self.note("PATH");
        Ok(())
    }

    /// Ochre's own switches may be asked for.
    fn env(&self, name: &str) -> Option<String> {
        if name.starts_with("OCHRE_") {
            return None;
        }
        self.note(&format!("env {name}"));
        Some("mine".to_owned())
    }

    fn home_dir(&self) -> Option<PathBuf> {
        self.note("home folder");
        Some(self.own.clone())
    }

    fn audio_output(&self) -> Option<Box<dyn AudioOutput>> {
        self.note("speakers");
        None
    }

    fn notify_sound(&self, _: Cue) {
        self.note("sound");
    }

    fn toast(&self, _: SystemToast, _: Activation) {
        self.note("notification");
    }

    fn focus_own_window(&self) {
        self.note("focus");
    }

    /// Never none: dictation would listen to the real microphone.
    fn voice_fake(&self) -> Option<VoiceFake> {
        self.note("microphone");
        Some(VoiceFake {
            text: "heard".to_owned(),
            delay: Duration::ZERO,
        })
    }

    fn closing_stops(&self) -> Option<Vec<ochre_wire::closing::Work>> {
        self.note("closing");
        Some(Vec::new())
    }

    fn watch_requests(&self, _: Box<dyn Fn(WindowRequest) + Send + Sync>) {
        self.note("window requests");
    }
}
