//! Cisco's prebuilt OpenH264 library. Cisco pays the H.264 licence for the copies it hands out
//! itself, so Ochre never ships it: this machine downloads it from Cisco when a recording needs
//! it, and it is used only when its hash is the one Cisco published. `OCHRE_OPENH264=off` turns
//! it off.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use openh264::OpenH264API;
use openh264::encoder::{
    BitRate, EncoderConfig, FrameRate, IntraFramePeriod, Profile, RateControlMode, UsageType,
    VuiConfig,
};
use openh264::formats::YUVSource;
use sha2::{Digest, Sha256};

use super::mp4::Mp4File;
use super::{Backend, Format};

/// Cisco publishes these files over plain HTTP only; the hash is what makes them safe to load.
const FROM: &str = "http://ciscobinary.openh264.org";
#[cfg(target_arch = "x86_64")]
const LIBRARY: Option<(&str, &str)> = Some((
    "libopenh264-2.6.0-linux64.8.so",
    "2f0cde7c6a6abcf5cae76942894ea42897fa677bce4ed6c91a24dd1b041d5f04",
));
#[cfg(target_arch = "aarch64")]
const LIBRARY: Option<(&str, &str)> = Some((
    "libopenh264-2.6.0-linux-arm64.8.so",
    "12e7b33623667cdab0e575170c147b1b36eadb77d0d2aa7ceb5afd3e58902140",
));
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
const LIBRARY: Option<(&str, &str)> = None;

/// The library is about 1.5 MB; anything much larger is not it.
const MAX_BYTES: u64 = 16 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);
/// What the library can encode, in either orientation.
const MAX_SIDES: (u32, u32) = (3840, 2160);

const NONE: &str = "Recording a video needs an H.264 encoder, and this computer has none. \
    Install ffmpeg";

/// Where the library is kept: with Ochre's own data.
fn folder() -> Option<PathBuf> {
    let set = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    set("OCHRE_HOME")
        .or_else(|| set("XDG_DATA_HOME").map(|dir| dir.join("ochre")))
        .or_else(|| set("HOME").map(|dir| dir.join(".local/share/ochre")))
        .map(|dir| dir.join("codecs"))
}

pub fn find(download: bool) -> Result<Backend, String> {
    let off = std::env::var_os("OCHRE_OPENH264").is_some_and(|value| value == "off");
    let (Some((name, hash)), Some(folder), false) = (LIBRARY, folder(), off) else {
        return Err(format!("{NONE}."));
    };
    let library = folder.join(name);
    if !is_library(&library, hash) {
        if !download {
            return Err(format!("{NONE}."));
        }
        fetch(&format!("{FROM}/{name}.bz2"), hash, &library).map_err(|why| {
            format!(
                "{NONE}, or connect to the internet once so that Ochre can download Cisco's \
                 OpenH264 ({why})."
            )
        })?;
    }
    OpenH264API::from_blob_path(&library)
        .map_err(|e| format!("{NONE}: Cisco's OpenH264 does not load here ({e})."))?;
    Ok(Backend::OpenH264 { library })
}

fn is_library(file: &Path, hash: &str) -> bool {
    std::fs::read(file).is_ok_and(|bytes| sha256(&bytes) == hash)
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Downloads `url`, unpacks it and puts it at `file` when its hash is `hash`.
pub(super) fn fetch(url: &str, hash: &str, file: &Path) -> Result<(), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .build()
        .into();
    let mut answer = agent.get(url).call().map_err(|e| e.to_string())?;
    let packed = answer
        .body_mut()
        .with_config()
        .limit(MAX_BYTES)
        .read_to_vec()
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    bzip2_rs::DecoderReader::new(packed.as_slice())
        .take(MAX_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if sha256(&bytes) != hash {
        return Err("the downloaded file is not the one Cisco published".to_owned());
    }
    let folder = file.parent().ok_or("no folder to keep it in")?;
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    // Another window may be loading the same file: it only ever appears whole.
    let part = file.with_extension(format!("{}.part", std::process::id()));
    std::fs::write(&part, &bytes)
        .and_then(|()| std::fs::rename(&part, file))
        .map_err(|e| {
            let _ = std::fs::remove_file(&part);
            e.to_string()
        })
}

pub struct Encoder {
    encoder: openh264::encoder::Encoder,
    picture: Picture,
    file: Option<Mp4File>,
    bits: Vec<u8>,
}

impl Encoder {
    pub fn create(library: &Path, path: &Path, format: Format) -> Result<Self, String> {
        let Format {
            width,
            height,
            fps,
            bitrate,
        } = format;
        if width.max(height) > MAX_SIDES.0 || width.min(height) > MAX_SIDES.1 {
            return Err(format!(
                "OpenH264 records pages up to {}x{}, and this one is {width}x{height}. Install \
                 ffmpeg to record it.",
                MAX_SIDES.0, MAX_SIDES.1
            ));
        }
        let api = OpenH264API::from_blob_path(library).map_err(|e| format!("OpenH264: {e}"))?;
        let config = EncoderConfig::new()
            .bitrate(BitRate::from_bps(bitrate))
            .max_frame_rate(FrameRate::from_hz(fps as f32))
            .rate_control_mode(RateControlMode::Bitrate)
            .usage_type(UsageType::ScreenContentRealTime)
            // Neither works on screen content, and the library warns about them.
            .adaptive_quantization(false)
            .background_detection(false)
            // Every frame counts: the file has a constant rate.
            .skip_frames(false)
            .intra_frame_period(IntraFramePeriod::from_num_frames(fps * 2))
            .profile(Profile::High)
            .vui(VuiConfig::bt709());
        let encoder = openh264::encoder::Encoder::with_api_config(api, config)
            .map_err(|e| format!("OpenH264: {e}"))?;
        Ok(Self {
            encoder,
            picture: Picture::new(width, height),
            file: Some(Mp4File::create(path, width, height, fps)?),
            bits: Vec::new(),
        })
    }

    pub fn write(&mut self, nv12: &[u8]) -> Result<(), String> {
        self.picture.fill(nv12);
        self.bits.clear();
        self.encoder
            .encode(&self.picture)
            .map_err(|e| format!("encoding a frame: {e}"))?
            .write_vec(&mut self.bits);
        match &mut self.file {
            Some(file) => file.append(&self.bits),
            None => Err("the video is already finished".to_owned()),
        }
    }

    pub fn finish(mut self) -> Result<(), String> {
        self.file.take().map_or(Ok(()), Mp4File::finish)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // A recording that was dropped still ends as a file a player can open.
        if let Some(file) = self.file.take() {
            let _ = file.finish();
        }
    }
}

/// A frame as the encoder reads it: U and V apart, where NV12 has them in turns.
struct Picture {
    width: usize,
    height: usize,
    planes: Vec<u8>,
}

impl Picture {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width: width as usize,
            height: height as usize,
            planes: vec![0; crate::nv12_len(width, height)],
        }
    }

    fn fill(&mut self, nv12: &[u8]) {
        let luma = self.width * self.height;
        self.planes[..luma].copy_from_slice(&nv12[..luma]);
        let (u, v) = self.planes[luma..].split_at_mut(luma / 4);
        for ((pair, u), v) in nv12[luma..].as_chunks::<2>().0.iter().zip(u).zip(v) {
            (*u, *v) = (pair[0], pair[1]);
        }
    }
}

impl YUVSource for Picture {
    fn dimensions(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    fn strides(&self) -> (usize, usize, usize) {
        (self.width, self.width / 2, self.width / 2)
    }

    fn y(&self) -> &[u8] {
        &self.planes[..self.width * self.height]
    }

    fn u(&self) -> &[u8] {
        let luma = self.width * self.height;
        &self.planes[luma..luma + luma / 4]
    }

    fn v(&self) -> &[u8] {
        let luma = self.width * self.height;
        &self.planes[luma + luma / 4..]
    }
}
