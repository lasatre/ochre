//! `ffmpeg`, with whichever H.264 encoder its build has.

use std::path::Path;
use std::process::{Command, Stdio};

use super::command::Encoder;
use super::{Backend, Format};

/// Best first. A distribution's build may have none of them (Fedora ships OpenH264 only), and
/// one it lists may still not run (a stub library, no NVIDIA card), so each is tried.
const CODECS: [&str; 3] = ["libx264", "libopenh264", "h264_nvenc"];

pub fn find() -> Option<Backend> {
    let program = super::on_path("ffmpeg")?;
    let listed = Command::new(&program)
        .args(["-hide_banner", "-loglevel", "error", "-encoders"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let listed = String::from_utf8_lossy(&listed.stdout);
    CODECS
        .into_iter()
        .filter(|codec| listed.split_whitespace().any(|word| word == *codec))
        .find(|codec| works(&program, codec))
        .map(|codec| Backend::Ffmpeg {
            program: program.clone(),
            codec: codec.to_owned(),
        })
}

fn works(program: &Path, codec: &str) -> bool {
    // NVENC refuses very small pictures.
    let format = Format {
        width: 320,
        height: 240,
        fps: 30,
        bitrate: 2_500_000,
    };
    let mut command = command(program, codec, format);
    command.args(["-f", "null", "-"]);
    let Ok(mut encoder) = Encoder::start("ffmpeg", &mut command) else {
        return false;
    };
    let frame = vec![128; crate::nv12_len(format.width, format.height)];
    (0..3).all(|_| encoder.write(&frame).is_ok()) && encoder.finish().is_ok()
}

fn command(program: &Path, codec: &str, format: Format) -> Command {
    let mut command = Command::new(program);
    command.args(["-hide_banner", "-nostats", "-loglevel", "error", "-y"]);
    command.args(["-f", "rawvideo", "-pix_fmt", "nv12"]);
    // The pixels are BT.709 limited range; saying so keeps players from guessing.
    command.args(["-color_range", "tv", "-colorspace", "bt709"]);
    command.args(["-color_primaries", "bt709", "-color_trc", "bt709"]);
    command.args([
        "-video_size",
        &format!("{}x{}", format.width, format.height),
    ]);
    command.args(["-framerate", &format.fps.to_string(), "-i", "pipe:0"]);
    command.args(["-an", "-c:v", codec]);
    if codec == "libx264" {
        command.args(["-preset", "veryfast"]);
    }
    let bitrate = format.bitrate.to_string();
    command.args(["-b:v", &bitrate, "-maxrate", &bitrate]);
    command.args([
        "-bufsize",
        &u64::from(format.bitrate).saturating_mul(2).to_string(),
    ]);
    command.args(["-g", &(format.fps * 2).to_string(), "-pix_fmt", "yuv420p"]);
    command.args(["-color_range", "tv", "-colorspace", "bt709"]);
    command.args(["-color_primaries", "bt709", "-color_trc", "bt709"]);
    command
}

pub fn start(program: &Path, codec: &str, path: &Path, format: Format) -> Result<Encoder, String> {
    let mut command = command(program, codec, format);
    // `file:` keeps a name with a colon from being read as a protocol.
    let mut target = std::ffi::OsString::from("file:");
    target.push(path);
    command.args(["-f", "mp4"]).arg(target);
    Encoder::start("ffmpeg", &mut command)
}
