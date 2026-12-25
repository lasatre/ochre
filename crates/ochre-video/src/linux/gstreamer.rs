//! GStreamer's command line, for a machine that has its H.264 plugins but no `ffmpeg`.

use std::path::Path;
use std::process::Command;

use super::command::Encoder;
use super::{Backend, Format};

/// Best first; each is tried, since which plugins a machine has varies.
const ELEMENTS: [&str; 2] = ["x264enc", "openh264enc"];

pub fn find() -> Option<Backend> {
    let program = super::on_path("gst-launch-1.0")?;
    ELEMENTS
        .into_iter()
        .find(|element| works(&program, element))
        .map(|element| Backend::GStreamer {
            program: program.clone(),
            element: element.to_owned(),
        })
}

fn works(program: &Path, element: &str) -> bool {
    let format = Format {
        width: 64,
        height: 64,
        fps: 30,
        bitrate: 2_500_000,
    };
    let mut command = pipeline(program, element, format);
    // The muxer is tried too: it is in another package than the encoder.
    command.args(["!", "mp4mux", "!", "fakesink"]);
    let Ok(mut encoder) = Encoder::start("GStreamer", &mut command) else {
        return false;
    };
    let frame = vec![128; crate::nv12_len(format.width, format.height)];
    (0..3).all(|_| encoder.write(&frame).is_ok()) && encoder.finish().is_ok()
}

fn pipeline(program: &Path, element: &str, format: Format) -> Command {
    let Format {
        width,
        height,
        fps,
        bitrate,
    } = format;
    let mut command = Command::new(program);
    command.args(["-q", "fdsrc", "fd=0", "!", "rawvideoparse", "format=nv12"]);
    command.args([
        format!("width={width}"),
        format!("height={height}"),
        format!("framerate={fps}/1"),
        "colorimetry=bt709".to_owned(),
        // Without these it takes rows to be padded to a multiple of four.
        format!("plane-strides=<{width},{width}>"),
        format!("plane-offsets=<0,{}>", u64::from(width) * u64::from(height)),
    ]);
    command.args(["!", "videoconvert", "!", "video/x-raw,format=I420", "!"]);
    command.arg(element);
    match element {
        "x264enc" => command.args([
            format!("bitrate={}", bitrate.div_ceil(1000)),
            "speed-preset=veryfast".to_owned(),
            format!("key-int-max={}", fps * 2),
        ]),
        _ => command.args([
            format!("bitrate={bitrate}"),
            format!("max-bitrate={}", bitrate.saturating_mul(2)),
            "rate-control=bitrate".to_owned(),
            format!("gop-size={}", fps * 2),
        ]),
    };
    command.args(["!", "h264parse"]);
    command
}

pub fn start(
    program: &Path,
    element: &str,
    path: &Path,
    format: Format,
) -> Result<Encoder, String> {
    let (folder, name) = match (path.parent(), path.file_name().and_then(|n| n.to_str())) {
        (Some(folder), Some(name)) if plain(name) => (folder, name),
        _ => {
            return Err(format!(
                "{} is not a name GStreamer can write",
                path.display()
            ));
        }
    };
    let mut command = pipeline(program, element, format);
    // Only the name goes on the pipeline's line, which has a grammar of its own.
    command.current_dir(folder);
    command.args(["!", "mp4mux", "!", "filesink"]);
    command.arg(format!("location={name}"));
    Encoder::start("GStreamer", &mut command)
}

fn plain(name: &str) -> bool {
    name.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}
