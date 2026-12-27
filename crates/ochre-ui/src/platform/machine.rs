//! A window's view of a paired machine: what the host says is drawn, and none of it opens, reads,
//! writes or starts anything on this computer.
//!
//! What the person picks here is let through path by path ([`Platform::user_chose`]); the
//! machine's own folder holds what the window keeps for it. Everything else is refused here, so a
//! place in the window that forgets to ask still does nothing. That matters for looking too: on
//! Windows only asking whether `\\server\share` exists signs in to that server.

use std::collections::HashSet;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use ochre_core::marker::BoxWork;
use ochre_i18n::t;
use ochre_wire::background::Host;
use ochre_wire::snapshot::{Captured, DesktopShortcut, Skipped, Support};
use url::{Host as Name, Url};

use super::{
    AudioOutput, Capabilities, Cue, DirEntryInfo, KeyWatch, LinkRefused, Platform, Revealed,
    SpokenText, Task, Views, VoiceFake,
};
use crate::notify_ui::{Activation, SystemToast};

pub struct MachinePlatform {
    own: Arc<dyn Platform>,
    folder: PathBuf,
    chosen: Mutex<HashSet<PathBuf>>,
}

impl MachinePlatform {
    /// `own` is this computer's platform and `folder` the machine's own folder on it
    /// (`ochre_client::machines::Machines::folder`).
    pub fn new(own: Arc<dyn Platform>, folder: PathBuf) -> Self {
        // Without it nothing is kept, which is all that is lost.
        let _ = own.create_dir_all(&folder);
        Self {
            own,
            folder,
            chosen: Mutex::default(),
        }
    }

    fn may_touch(&self, path: &Path) -> bool {
        let inside = |rest: &Path| {
            rest.components().all(
                |part| matches!(part, Component::Normal(name) if plain(&name.to_string_lossy())),
            )
        };
        path.strip_prefix(&self.folder).is_ok_and(inside)
            || self
                .chosen
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(path)
    }

    fn touch<'a>(&self, path: &'a Path) -> io::Result<&'a Path> {
        if self.may_touch(path) {
            return Ok(path);
        }
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "another machine has no access to the files of this computer",
        ))
    }
}

/// Whether Windows takes a name for a file: not a stream of another one, nor a device.
fn plain(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end();
    let stem = stem.to_ascii_uppercase();
    let device = match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        _ => {
            let numbered = stem
                .strip_prefix("COM")
                .or_else(|| stem.strip_prefix("LPT"));
            numbered.is_some_and(|n| n.chars().count() == 1 && !n.starts_with(char::is_alphabetic))
        }
    };
    !device && !name.contains([':', '\0'])
}

/// `text` as the web address to open, written the one way every program reads alike. An address
/// that names this computer is refused: the machine means itself by it, and here it would reach
/// what runs on this one. A name that only a DNS server points here cannot be told apart.
fn web_link(text: &str) -> Result<String, LinkRefused> {
    let url = Url::parse(text.trim()).map_err(|_| LinkRefused::NotWeb)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(LinkRefused::NotWeb);
    }
    let here = match url.host().ok_or(LinkRefused::NotWeb)? {
        Name::Domain(name) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            matches!(
                name.as_str(),
                "localhost" | "localhost.localdomain" | "ip6-localhost" | "ip6-loopback"
            ) || name.ends_with(".localhost")
        }
        // The whole of 0/8 is "this network", which systems take for themselves.
        Name::Ipv4(ip) => ip.is_loopback() || ip.octets()[0] == 0,
        Name::Ipv6(ip) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip
                    .to_ipv4()
                    .is_some_and(|ip| ip.is_loopback() || ip.octets()[0] == 0)
        }
    };
    if here {
        return Err(LinkRefused::ThisComputer);
    }
    Ok(url.into())
}

impl Platform for MachinePlatform {
    fn paired(&self) -> bool {
        true
    }

    fn host_is_local(&self) -> bool {
        false
    }

    fn host_link(&self, url: &str) -> Result<String, LinkRefused> {
        web_link(url)
    }

    fn user_chose(&self, paths: &[PathBuf]) {
        let mut chosen = self.chosen.lock().unwrap_or_else(|e| e.into_inner());
        chosen.extend(paths.iter().cloned());
    }

    /// Dictation and Snap Shots start with the person at this computer only, on settings of this
    /// computer (`AppState::own_look`); the window asks for that itself.
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            web_views: false,
            reveal_path: false,
            local_files: false,
            ..self.own.capabilities()
        }
    }

    fn data_dir(&self) -> &Path {
        &self.folder
    }

    fn view_factory(
        &self,
        _: Option<ochre_webview::ParentWindow>,
        _: rune::Waker,
    ) -> Option<Views> {
        None
    }

    fn reveal_path(&self, path: PathBuf, done: Revealed) -> bool {
        if self.may_touch(&path) {
            return self.own.reveal_path(path, done);
        }
        done(Err(t!("This file is on the other machine.")));
        true
    }

    /// Whether somebody is at this computer is not the machine's business.
    fn power(&self) -> Host {
        Host::default()
    }

    fn path_offer(&self) -> Option<PathBuf> {
        None
    }

    fn add_to_path(&self, _: &Path) -> Result<(), String> {
        Err("the PATH is not another machine's to change".to_owned())
    }

    /// Ochre's own switches for tests; the rest is about this computer's programs.
    fn env(&self, name: &str) -> Option<String> {
        self.own.env(name).filter(|_| name.starts_with("OCHRE_"))
    }

    fn home_dir(&self) -> Option<PathBuf> {
        None
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        self.own.read(self.touch(path)?)
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.own.write(self.touch(path)?, bytes)
    }

    fn write_atomic(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.own.write_atomic(self.touch(path)?, bytes)
    }

    fn append(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.own.append(self.touch(path)?, bytes)
    }

    fn is_file(&self, path: &Path) -> bool {
        self.may_touch(path) && self.own.is_file(path)
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.may_touch(path) && self.own.is_dir(path)
    }

    fn exists(&self, path: &Path) -> bool {
        self.may_touch(path) && self.own.exists(path)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.own.remove_file(self.touch(path)?)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        self.own.create_dir_all(self.touch(path)?)
    }

    fn copy(&self, from: &Path, to: &Path) -> io::Result<u64> {
        self.own.copy(self.touch(from)?, self.touch(to)?)
    }

    fn file_len(&self, path: &Path) -> Option<u64> {
        self.own.file_len(self.touch(path).ok()?)
    }

    fn read_head(&self, path: &Path, limit: u64) -> io::Result<Vec<u8>> {
        self.own.read_head(self.touch(path)?, limit)
    }

    fn list_dir(&self, path: &Path) -> io::Result<Vec<DirEntryInfo>> {
        self.own.list_dir(self.touch(path)?)
    }

    // What belongs to the window rather than to a machine goes to this computer as it is.

    fn spawn(&self, task: Task) {
        self.own.spawn(task);
    }

    fn spawn_blocking(&self, work: BoxWork) {
        self.own.spawn_blocking(work);
    }

    fn snap_shot_support(&self) -> Support {
        self.own.snap_shot_support()
    }

    fn capture_foreground(
        &self,
        include_accessibility: bool,
        flash: bool,
    ) -> Result<Captured, Skipped> {
        self.own.capture_foreground(include_accessibility, flash)
    }

    fn watch_modifier_pair(
        &self,
        keys: (u32, u32),
        pressed: Box<dyn Fn() + Send + Sync>,
    ) -> Result<KeyWatch, String> {
        self.own.watch_modifier_pair(keys, pressed)
    }

    fn watch_desktop_shortcut(
        &self,
        told: Box<dyn Fn(DesktopShortcut) + Send>,
    ) -> Result<KeyWatch, String> {
        self.own.watch_desktop_shortcut(told)
    }

    fn virtual_key(&self, name: &str) -> Option<u32> {
        self.own.virtual_key(name)
    }

    fn key_down(&self, vk: u32) -> Option<bool> {
        self.own.key_down(vk)
    }

    fn watch_screen(&self, tell: Box<dyn Fn(bool) + Send + Sync>) {
        self.own.watch_screen(tell);
    }

    fn notify_sound(&self, cue: Cue) {
        self.own.notify_sound(cue);
    }

    fn toast(&self, toast: SystemToast, activate: Activation) {
        self.own.toast(toast, activate);
    }

    fn close_toast(&self, tag: &str) {
        self.own.close_toast(tag);
    }

    fn badge(&self, count: usize) {
        self.own.badge(count);
    }

    fn focus_own_window(&self) {
        self.own.focus_own_window();
    }

    fn audio_output(&self) -> Option<Box<dyn AudioOutput>> {
        self.own.audio_output()
    }

    fn voice_fake(&self) -> Option<VoiceFake> {
        self.own.voice_fake()
    }

    fn speech_voices(&self) -> Vec<ochre_wire::read_aloud::SystemVoice> {
        self.own.speech_voices()
    }

    fn speech_speak(&self, text: &str, voice: &str, speed: f32) -> Result<SpokenText, String> {
        self.own.speech_speak(text, voice, speed)
    }
}

#[cfg(test)]
#[path = "machine_tests.rs"]
mod tests;
