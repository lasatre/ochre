//! The Media Foundation sink writer behind [`crate::Mp4Encoder`].
//!
//! This is the one module of the crate that needs `unsafe`: the generated bindings mark every
//! COM call unsafe. Each block says why it holds. A writer belongs to the thread that made it
//! (it starts COM and Media Foundation there).

use std::path::Path;

use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaType, IMFSinkWriter, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO,
    MF_MT_SUBTYPE, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX,
    MF_TRANSCODE_CONTAINERTYPE, MF_VERSION, MFCreateAttributes, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL, MFMediaType_Video,
    MFNominalRange_16_235, MFSTARTUP_FULL, MFShutdown, MFStartup, MFTranscodeContainerType_MPEG4,
    MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoInterlace_Progressive, MFVideoPrimaries_BT709,
    MFVideoTransferMatrix_BT709,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::HSTRING;

/// Media Foundation counts time in 100 ns units.
const HNS_PER_SECOND: i64 = 10_000_000;

pub struct Writer {
    sink: IMFSinkWriter,
    stream: u32,
    frame: i64,
    duration: i64,
    finished: bool,
    started: bool,
}

fn fail(what: &str, error: windows::core::Error) -> String {
    format!("{what}: {error}")
}

/// Media Foundation packs a pair of numbers (a size, a rate) into one 64-bit attribute.
fn pair(high: u32, low: u32) -> u64 {
    (u64::from(high) << 32) | u64::from(low)
}

fn video_type(
    subtype: &windows::core::GUID,
    width: u32,
    height: u32,
    fps: u32,
) -> Result<IMFMediaType, String> {
    // SAFETY: Media Foundation is started; the type is ours and every key and value passed
    // outlives the call, which copies it.
    unsafe {
        let ty = MFCreateMediaType().map_err(|e| fail("media type", e))?;
        let set = |r: windows::core::Result<()>| r.map_err(|e| fail("media type", e));
        set(ty.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video))?;
        set(ty.SetGUID(&MF_MT_SUBTYPE, subtype))?;
        set(ty.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32))?;
        set(ty.SetUINT64(&MF_MT_FRAME_SIZE, pair(width, height)))?;
        set(ty.SetUINT64(&MF_MT_FRAME_RATE, pair(fps, 1)))?;
        set(ty.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1)))?;
        // The pixels are BT.709 limited range; saying so keeps players from guessing.
        set(ty.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32))?;
        set(ty.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32))?;
        set(ty.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32))?;
        Ok(ty)
    }
}

impl Writer {
    pub fn create(
        path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
    ) -> Result<Self, String> {
        // SAFETY: these calls start COM and Media Foundation on this thread; a second start is
        // counted and a thread that already has COM in another mode keeps it (both work).
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(|e| fail("Media Foundation", e))?;
        }
        let writer = Self::open(path, width, height, fps, bitrate);
        if writer.is_err() {
            // SAFETY: balances the `MFStartup` above.
            unsafe { MFShutdown() }.unwrap_or_default();
        }
        writer
    }

    fn open(path: &Path, width: u32, height: u32, fps: u32, bitrate: u32) -> Result<Self, String> {
        let url = HSTRING::from(path.as_os_str());
        // SAFETY: Media Foundation is started on this thread; the attribute store, the media
        // types and the writer are ours; strings and keys outlive the calls that copy them.
        unsafe {
            let mut attributes: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attributes, 1).map_err(|e| fail("attributes", e))?;
            let attributes = attributes.ok_or("attributes: none made")?;
            attributes
                .SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)
                .map_err(|e| fail("container", e))?;
            let sink = MFCreateSinkWriterFromURL(&url, None, &attributes)
                .map_err(|e| fail("the video file", e))?;
            let out = video_type(&MFVideoFormat_H264, width, height, fps)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
                .map_err(|e| fail("bit rate", e))?;
            let stream = sink
                .AddStream(&out)
                .map_err(|e| fail("the H.264 encoder", e))?;
            let input = video_type(&MFVideoFormat_NV12, width, height, fps)?;
            sink.SetInputMediaType(stream, &input, None)
                .map_err(|e| fail("the encoder's input", e))?;
            sink.BeginWriting().map_err(|e| fail("starting", e))?;
            Ok(Self {
                sink,
                stream,
                frame: 0,
                duration: HNS_PER_SECOND / i64::from(fps),
                finished: false,
                started: true,
            })
        }
    }

    pub fn write(&mut self, nv12: &[u8]) -> Result<(), String> {
        let length = u32::try_from(nv12.len()).map_err(|_| "the frame is too large")?;
        // SAFETY: the buffer is ours; `Lock` hands out a pointer to `length` writable bytes that
        // stays valid until `Unlock`, and the copy stays inside them.
        unsafe {
            let buffer = MFCreateMemoryBuffer(length).map_err(|e| fail("frame buffer", e))?;
            let mut at = std::ptr::null_mut();
            buffer
                .Lock(&mut at, None, None)
                .map_err(|e| fail("frame buffer", e))?;
            std::ptr::copy_nonoverlapping(nv12.as_ptr(), at, nv12.len());
            buffer.Unlock().map_err(|e| fail("frame buffer", e))?;
            buffer
                .SetCurrentLength(length)
                .map_err(|e| fail("frame buffer", e))?;
            let sample = MFCreateSample().map_err(|e| fail("frame", e))?;
            sample.AddBuffer(&buffer).map_err(|e| fail("frame", e))?;
            sample
                .SetSampleTime(self.frame * self.duration)
                .map_err(|e| fail("frame time", e))?;
            sample
                .SetSampleDuration(self.duration)
                .map_err(|e| fail("frame time", e))?;
            self.sink
                .WriteSample(self.stream, &sample)
                .map_err(|e| fail("encoding a frame", e))?;
        }
        self.frame += 1;
        Ok(())
    }

    pub fn finalize(mut self) -> Result<(), String> {
        self.finished = true;
        // SAFETY: the writer is live and began writing; finalizing closes the file.
        unsafe { self.sink.Finalize() }.map_err(|e| fail("finishing the video", e))
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if !self.finished && self.started && self.frame > 0 {
            // SAFETY: as in `finalize`; a recording that was dropped still ends as a file a
            // player can open. A failure leaves what was written, which is all there is.
            unsafe { self.sink.Finalize() }.unwrap_or_default();
        }
        // SAFETY: balances the `MFStartup` in `create`.
        unsafe { MFShutdown() }.unwrap_or_default();
    }
}
