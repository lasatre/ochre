//! H.264 on Linux, where no system encoder is always there: an `ffmpeg` on PATH, GStreamer's
//! `gst-launch-1.0`, or Cisco's prebuilt OpenH264 library (downloaded once from Cisco, who pays
//! its licence), in that order. Which one works is found out by encoding a few frames with it.

mod command;
mod ffmpeg;
mod gstreamer;
mod mp4;
mod openh264;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// What a video needs to know before its first frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Format {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
}

/// An encoder that was seen to work on this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Backend {
    Ffmpeg { program: PathBuf, codec: String },
    GStreamer { program: PathBuf, element: String },
    OpenH264 { library: PathBuf },
}

impl Backend {
    fn name(&self) -> String {
        match self {
            Self::Ffmpeg { codec, .. } => format!("ffmpeg ({codec})"),
            Self::GStreamer { element, .. } => format!("GStreamer ({element})"),
            Self::OpenH264 { .. } => {
                "OpenH264 Video Codec provided by Cisco Systems, Inc.".to_owned()
            }
        }
    }
}

/// The encoder found last; a machine without one is asked again, since one can be installed.
static FOUND: Mutex<Option<Backend>> = Mutex::new(None);

/// The encoder to use. Without `download` only what is already on the machine counts.
fn backend(download: bool) -> Result<Backend, String> {
    let mut found = FOUND.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(known) = &*found {
        return Ok(known.clone());
    }
    let backend = ffmpeg::find()
        .or_else(gstreamer::find)
        .map_or_else(|| openh264::find(download), Ok)?;
    *found = Some(backend.clone());
    Ok(backend)
}

/// The encoder this machine records with, without downloading one.
pub fn encoder_name() -> Option<String> {
    backend(false).ok().map(|b| b.name())
}

/// Finds an encoder, downloading Cisco's when the machine has none.
pub fn prepare() -> Result<(), String> {
    backend(true).map(|_| ())
}

pub enum Writer {
    Command(command::Encoder),
    OpenH264(Box<openh264::Encoder>),
}

impl Writer {
    pub fn create(
        path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
    ) -> Result<Self, String> {
        let format = Format {
            width,
            height,
            fps,
            bitrate,
        };
        Self::with(&backend(true)?, path, format)
    }

    fn with(backend: &Backend, path: &Path, format: Format) -> Result<Self, String> {
        // A child process and this one may have different working folders.
        let path = std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))?;
        match backend {
            Backend::Ffmpeg { program, codec } => {
                ffmpeg::start(program, codec, &path, format).map(Self::Command)
            }
            Backend::GStreamer { program, element } => {
                gstreamer::start(program, element, &path, format).map(Self::Command)
            }
            Backend::OpenH264 { library } => openh264::Encoder::create(library, &path, format)
                .map(|encoder| Self::OpenH264(Box::new(encoder))),
        }
    }

    pub fn write(&mut self, nv12: &[u8]) -> Result<(), String> {
        match self {
            Self::Command(encoder) => encoder.write(nv12),
            Self::OpenH264(encoder) => encoder.write(nv12),
        }
    }

    pub fn finalize(self) -> Result<(), String> {
        match self {
            Self::Command(encoder) => encoder.finish(),
            Self::OpenH264(encoder) => encoder.finish(),
        }
    }
}

/// The program `name` in a folder of PATH.
fn on_path(name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|file| {
            file.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

#[cfg(test)]
mod tests;
