//! H.264 video in an MP4 file, encoded by Windows Media Foundation (the OS's own encoder, so
//! Ochre ships no codec and pays no licence for one), and on Linux by what the machine has (see
//! `linux`).
//!
//! The browser recorder hands this crate finished BGRA frames at a constant rate; it converts
//! them to the encoder's NV12 and writes them through a Media Foundation sink writer.
//! Everything that needs `unsafe` is in `windows_mf` and offers a safe API.

mod convert;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows_mf;

use std::path::Path;

pub use convert::{bgra_to_nv12, nv12_len};

/// The bit rate T3's recorder asks for: 0.05 bits per pixel per frame, between 2.5 and 50 Mbit/s.
pub fn bitrate_for(width: u32, height: u32, fps: u32) -> u32 {
    let wanted = f64::from(width) * f64::from(height) * f64::from(fps) * 0.05;
    wanted.clamp(2_500_000.0, 50_000_000.0).round() as u32
}

/// Rounds a frame size down to what H.264 4:2:0 can hold (even sides, at least 2).
pub fn even(size: u32) -> u32 {
    (size & !1).max(2)
}

/// Makes sure that this machine can record, or says what it lacks. On Linux this looks for an
/// encoder and may download one, so it blocks; [`Mp4Encoder::create`] does the same when it was
/// not called.
pub fn prepare() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        linux::prepare()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(())
    }
}

/// The encoder that recordings use, when there is one without downloading it. Tests that need a
/// video skip, and say so, where this is `None`.
pub fn encoder_name() -> Option<String> {
    #[cfg(windows)]
    {
        Some("Media Foundation".to_owned())
    }
    #[cfg(target_os = "linux")]
    {
        linux::encoder_name()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// One MP4 file being written.
pub struct Mp4Encoder {
    #[cfg(windows)]
    inner: windows_mf::Writer,
    #[cfg(target_os = "linux")]
    inner: linux::Writer,
    width: u32,
    height: u32,
    nv12: Vec<u8>,
    frames: u64,
}

impl Mp4Encoder {
    /// Starts `path` as a `width` x `height` video at `fps`. Both sides must be even.
    pub fn create(
        path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
    ) -> Result<Self, String> {
        if width < 2
            || height < 2
            || !width.is_multiple_of(2)
            || !height.is_multiple_of(2)
            || fps == 0
        {
            return Err(format!("{width}x{height} at {fps} fps is not a video size"));
        }
        #[cfg(target_os = "linux")]
        use linux::Writer;
        #[cfg(windows)]
        use windows_mf::Writer;
        #[cfg(any(windows, target_os = "linux"))]
        {
            Ok(Self {
                inner: Writer::create(path, width, height, fps, bitrate)?,
                width,
                height,
                nv12: vec![0; nv12_len(width, height)],
                frames: 0,
            })
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let _ = (path, bitrate);
            Err("MP4 recording needs Windows or Linux".to_owned())
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Frames written so far.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Appends one frame of `width * height * 4` bytes, blue first, rows top first.
    pub fn write_bgra(&mut self, bgra: &[u8]) -> Result<(), String> {
        if bgra.len() != self.width as usize * self.height as usize * 4 {
            return Err("the frame is not the video's size".to_owned());
        }
        bgra_to_nv12(bgra, self.width, self.height, &mut self.nv12);
        self.submit()
    }

    /// Appends the last frame again (a still page costs no conversion).
    pub fn repeat(&mut self) -> Result<(), String> {
        self.submit()
    }

    fn submit(&mut self) -> Result<(), String> {
        #[cfg(any(windows, target_os = "linux"))]
        {
            self.inner.write(&self.nv12)?;
        }
        self.frames += 1;
        Ok(())
    }

    /// Ends the file: the index is written and the file is complete and playable.
    pub fn finish(self) -> Result<(), String> {
        #[cfg(any(windows, target_os = "linux"))]
        {
            self.inner.finalize()
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bit_rate_follows_t3s_formula() {
        assert_eq!(bitrate_for(1280, 800, 30), 2_500_000);
        assert_eq!(bitrate_for(1920, 1080, 60), 6_220_800);
        assert_eq!(bitrate_for(7680, 4320, 60), 50_000_000);
    }

    #[test]
    fn sizes_round_down_to_even() {
        assert_eq!((even(1281), even(801), even(1), even(0)), (1280, 800, 2, 2));
    }

    #[test]
    fn a_short_video_is_a_complete_mp4() {
        if encoder_name().is_none() {
            eprintln!("skipped: this machine has no H.264 encoder");
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("a.mp4");
        let (w, h) = (320u32, 240u32);
        let mut encoder =
            Mp4Encoder::create(&path, w, h, 30, bitrate_for(w, h, 30)).expect("starts");
        let mut frame = vec![0u8; (w * h * 4) as usize];
        for i in 0..45u32 {
            for (n, px) in frame.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let x = n as u32 % w;
                px.copy_from_slice(&[(x + i * 4) as u8, 40, 200, 255]);
            }
            encoder.write_bgra(&frame).expect("frame");
        }
        encoder.repeat().expect("repeat");
        assert_eq!(encoder.frames(), 46);
        encoder.finish().expect("finishes");
        let bytes = std::fs::read(&path).expect("file");
        assert_eq!(&bytes[4..8], b"ftyp");
        assert!(bytes.windows(4).any(|w| w == b"moov"), "has an index");
        assert!(bytes.windows(4).any(|w| w == b"avc1"), "is H.264");
    }
}
