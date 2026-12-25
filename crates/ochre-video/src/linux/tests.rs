//! Every encoder this machine has makes a video that reads back as asked. One that is missing is
//! skipped and says so; nothing is downloaded from the internet.

use super::*;

/// What the index of an MP4 file says about its video.
#[derive(Debug, PartialEq)]
struct Read {
    width: u32,
    height: u32,
    frames: u32,
    seconds: f64,
    /// Every frame lasts equally long.
    constant: bool,
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
}

/// The content of the box at `path`, box in box.
fn find<'a>(mut bytes: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    let (name, rest) = path.split_first()?;
    while bytes.len() >= 8 {
        let (mut head, mut size) = (8, u32_at(bytes, 0) as usize);
        if size == 1 {
            (head, size) = (16, u32_at(bytes, 12) as usize);
        }
        if &bytes[4..8] == *name {
            let inside = &bytes[head..size];
            return if rest.is_empty() {
                Some(inside)
            } else {
                find(inside, rest)
            };
        }
        bytes = &bytes[size..];
    }
    None
}

fn read(file: &Path) -> Read {
    let bytes = std::fs::read(file).expect("file");
    assert_eq!(&bytes[4..8], b"ftyp");
    let track = |path: &[&[u8; 4]]| {
        let mut full: Vec<&[u8; 4]> = vec![b"moov", b"trak"];
        full.extend(path);
        find(&bytes, &full).unwrap_or_else(|| panic!("no {path:?}"))
    };
    let head = track(&[b"tkhd"]);
    let clock = track(&[b"mdia", b"mdhd"]);
    assert_eq!(clock[0], 0, "a clock of 32 bits");
    let times = track(&[b"mdia", b"minf", b"stbl", b"stts"]);
    let sizes = track(&[b"mdia", b"minf", b"stbl", b"stsz"]);
    let format = track(&[b"mdia", b"minf", b"stbl", b"stsd"]);
    assert_eq!(&format[12..16], b"avc1", "is H.264");
    Read {
        width: u32_at(head, head.len() - 8) >> 16,
        height: u32_at(head, head.len() - 4) >> 16,
        frames: u32_at(sizes, 8),
        seconds: f64::from(u32_at(clock, 16)) / f64::from(u32_at(clock, 12)),
        constant: u32_at(times, 4) == 1,
    }
}

const FORMAT: Format = Format {
    width: 322,
    height: 240,
    fps: 30,
    bitrate: 2_500_000,
};

/// A gradient that moves, as NV12.
fn frame(i: u32) -> Vec<u8> {
    let bgra: Vec<u8> = (0..FORMAT.width * FORMAT.height)
        .flat_map(|n| [(n % FORMAT.width + i * 4) as u8, 40, 200, 255])
        .collect();
    let mut nv12 = Vec::new();
    crate::bgra_to_nv12(&bgra, FORMAT.width, FORMAT.height, &mut nv12);
    nv12
}

fn records(backend: &Backend) {
    let dir = tempfile::tempdir().expect("dir");
    // A folder with a space and a letter beyond ASCII is an ordinary place for a video.
    let folder = dir.path().join("my vidéos");
    std::fs::create_dir(&folder).expect("folder");
    let path = folder.join("a-1.mp4");
    let mut writer = Writer::with(backend, &path, FORMAT).expect("starts");
    for i in 0..75 {
        writer.write(&frame(i)).expect("frame");
    }
    writer.finalize().expect("finishes");
    assert_eq!(
        read(&path),
        Read {
            width: 322,
            height: 240,
            frames: 75,
            seconds: 2.5,
            constant: true
        },
        "{backend:?}"
    );
    if let Some(kept) = std::env::var_os("OCHRE_VIDEO_TEST_KEEP") {
        let name = backend.name().replace([' ', '(', ')', ',', '.'], "_");
        std::fs::copy(&path, Path::new(&kept).join(format!("{name}.mp4"))).expect("kept");
    }

    // A recording that is dropped unfinished is still a video.
    let dropped = folder.join("b.mp4");
    let mut writer = Writer::with(backend, &dropped, FORMAT).expect("starts");
    for i in 0..10 {
        writer.write(&frame(i)).expect("frame");
    }
    drop(writer);
    assert_eq!(read(&dropped).frames, 10, "{backend:?}");
}

#[test]
fn ffmpeg_records() {
    match ffmpeg::find() {
        Some(backend) => records(&backend),
        None => eprintln!("skipped: no ffmpeg with an H.264 encoder on PATH"),
    }
}

#[test]
fn gstreamer_records() {
    match gstreamer::find() {
        Some(backend) => records(&backend),
        None => eprintln!("skipped: no gst-launch-1.0 with an H.264 encoder on PATH"),
    }
}

#[test]
fn ciscos_openh264_records() {
    match openh264::find(false) {
        Ok(backend) => records(&backend),
        Err(_) => eprintln!("skipped: Cisco's OpenH264 was not downloaded on this machine"),
    }
}

#[test]
fn a_program_that_fails_is_an_error_with_its_reason() {
    let mut command = std::process::Command::new("/bin/sh");
    command.args(["-c", "echo first >&2; echo no such codec >&2; exit 3"]);
    let encoder = command::Encoder::start("ffmpeg", &mut command).expect("starts");
    let error = encoder.finish().expect_err("fails");
    assert_eq!(error, "ffmpeg could not encode the video: no such codec");
}

/// Serves `body` to one request on this machine.
fn serve(body: Vec<u8>) -> String {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("port");
    let url = format!("http://{}/x.bz2", listener.local_addr().expect("address"));
    std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("request");
        let _ = socket.read(&mut [0; 4096]);
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = socket.write_all(head.as_bytes());
        let _ = socket.write_all(&body);
    });
    url
}

/// "hello codec\n", packed with bzip2.
const PACKED: &[u8] = &[
    0x42, 0x5a, 0x68, 0x39, 0x31, 0x41, 0x59, 0x26, 0x53, 0x59, 0x9b, 0x24, 0xe8, 0x5b, 0x00, 0x00,
    0x03, 0xd1, 0x00, 0x00, 0x10, 0x40, 0x00, 0x0e, 0x44, 0xa0, 0x00, 0x31, 0x0c, 0x08, 0x20, 0xd1,
    0x9a, 0x88, 0x7c, 0x9c, 0x8c, 0xa3, 0xc5, 0xdc, 0x91, 0x4e, 0x14, 0x24, 0x26, 0xc9, 0x3a, 0x16,
    0xc0,
];
const HASH: &str = "91156cf6051e091a0d0488633a7534906136b4b463b0bd7dd021f963a737572e";

#[test]
fn a_download_is_kept_only_when_its_hash_is_right() {
    let dir = tempfile::tempdir().expect("dir");
    let file = dir.path().join("codecs/lib.so");
    let wrong = openh264::fetch(&serve(PACKED.to_vec()), &"0".repeat(64), &file);
    assert_eq!(
        wrong.expect_err("refused"),
        "the downloaded file is not the one Cisco published"
    );
    assert!(!file.exists());
    openh264::fetch(&serve(PACKED.to_vec()), HASH, &file).expect("kept");
    assert_eq!(std::fs::read(&file).expect("file"), b"hello codec\n");
    let folder = std::fs::read_dir(dir.path().join("codecs")).expect("folder");
    assert_eq!(folder.count(), 1, "no half file stays behind");
}
