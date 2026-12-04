//! Turns the page's irregular frames and the recording's inputs into a constant-rate video:
//! one output frame per `1 / fps`, each the page's latest picture with the overlay drawn for
//! that instant (T3's `recordingCompositor.ts` draws on a timer the same way). Time is a number
//! of milliseconds the caller supplies, so the pacing is testable without a clock.

use image::RgbaImage;
use tiny_skia::Pixmap;

use super::overlay::{Content, Decorations, Input};

/// Where the video goes. Production wraps an MP4 encoder; tests collect what was written.
pub trait Sink {
    /// Appends a new picture (`width * height * 4` bytes, blue first).
    fn write(&mut self, bgra: &[u8]) -> Result<(), String>;
    /// Appends the previous picture again.
    fn repeat(&mut self) -> Result<(), String>;
    /// How many bytes the video takes so far.
    fn bytes(&self) -> u64;
    fn finish(self: Box<Self>) -> Result<(), String>;
}

/// Makes the sink once the size of the video is known.
pub type SinkFactory = Box<dyn FnOnce(u32, u32) -> Result<Box<dyn Sink>, String> + Send>;

/// Why a timeline stopped taking frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Halt {
    Running,
    /// The video reached its size limit.
    Full,
    /// The encoder failed.
    Failed,
}

pub struct Timeline {
    fps: u32,
    factory: Option<SinkFactory>,
    sink: Option<Box<dyn Sink>>,
    decorations: Decorations,
    /// The picture, scaled and letterboxed to the video's size.
    base: Option<Pixmap>,
    content: Option<Content>,
    scratch: Option<Pixmap>,
    bgra: Vec<u8>,
    /// When the first frame arrived: output frame `n` is due at `origin + n * 1000 / fps`.
    origin: Option<f64>,
    next: u64,
    changed: bool,
    was_animating: bool,
    max_bytes: Option<u64>,
    pub halt: Halt,
    pub error: Option<String>,
    /// Frames written, counting repeats.
    pub written: u64,
}

/// Room left for the index the file gets when it is finished.
const FINISH_HEADROOM: u64 = 1024 * 1024;

impl Timeline {
    pub fn new(
        fps: u32,
        decorations: Decorations,
        max_bytes: Option<u64>,
        factory: SinkFactory,
    ) -> Self {
        Self {
            fps: fps.max(1),
            factory: Some(factory),
            sink: None,
            decorations,
            base: None,
            content: None,
            scratch: None,
            bgra: Vec::new(),
            origin: None,
            next: 0,
            changed: false,
            was_animating: false,
            max_bytes,
            halt: Halt::Running,
            error: None,
            written: 0,
        }
    }

    pub fn started(&self) -> bool {
        self.origin.is_some()
    }

    /// When the next output frame is due, once the video has started.
    pub fn next_due(&self) -> Option<f64> {
        (self.origin.is_some() && self.halt == Halt::Running).then(|| self.due(self.next))
    }

    /// The instant output frame `n` is due.
    fn due(&self, n: u64) -> f64 {
        self.origin.unwrap_or(0.0) + n as f64 * 1000.0 / f64::from(self.fps)
    }

    /// The page showed a new picture at `now`.
    pub fn frame(&mut self, now: f64, picture: &RgbaImage) {
        if self.halt != Halt::Running {
            return;
        }
        self.advance(now);
        if self.origin.is_none() {
            let (w, h) = (
                ochre_video::even(picture.width()),
                ochre_video::even(picture.height()),
            );
            let Some(factory) = self.factory.take() else {
                return;
            };
            match factory(w, h) {
                Ok(sink) => self.sink = Some(sink),
                Err(error) => return self.fail(error),
            }
            self.origin = Some(now);
            self.base = Pixmap::new(w, h);
            self.scratch = Pixmap::new(w, h);
        }
        self.place(picture);
        self.changed = true;
    }

    /// A person's or the agent's input at `now`.
    pub fn input(&mut self, now: f64, input: &Input) {
        if self.halt != Halt::Running {
            return;
        }
        self.advance(now);
        self.decorations.apply(input, now);
        self.changed = true;
    }

    /// Letterboxes `picture` into the video's frame (T3 keeps the first frame's size, as MP4
    /// stores one set of decoder parameters).
    fn place(&mut self, picture: &RgbaImage) {
        let Some(base) = self.base.as_mut() else {
            return;
        };
        let (w, h) = (base.width(), base.height());
        let (pw, ph) = (picture.width(), picture.height());
        // A page of odd size loses its last row or column: H.264 4:2:0 needs even sides.
        if pw >= w && ph >= h && pw - w <= 1 && ph - h <= 1 {
            let data = base.data_mut();
            for (row, line) in data.chunks_exact_mut(w as usize * 4).enumerate() {
                let at = row * pw as usize * 4;
                line.copy_from_slice(&picture.as_raw()[at..at + w as usize * 4]);
            }
            self.content = Some(Content {
                left: 0.0,
                top: 0.0,
                width: w as f32,
                height: h as f32,
            });
            return;
        }
        let fit = (w as f32 / pw as f32).min(h as f32 / ph as f32);
        let (cw, ch) = (
            ((pw as f32 * fit).round() as u32).clamp(1, w),
            ((ph as f32 * fit).round() as u32).clamp(1, h),
        );
        let scaled =
            image::imageops::resize(picture, cw, ch, image::imageops::FilterType::Triangle);
        let (left, top) = ((w - cw) / 2, (h - ch) / 2);
        let data = base.data_mut();
        data.fill(0);
        for px in data.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        for (row, line) in scaled.as_raw().chunks_exact(cw as usize * 4).enumerate() {
            let at = ((top as usize + row) * w as usize + left as usize) * 4;
            data[at..at + line.len()].copy_from_slice(line);
        }
        self.content = Some(Content {
            left: left as f32,
            top: top as f32,
            width: cw as f32,
            height: ch as f32,
        });
    }

    /// Writes every output frame that is due by `now`, each with the state as it was.
    pub fn advance(&mut self, now: f64) {
        while self.halt == Halt::Running && self.origin.is_some() && self.due(self.next) <= now {
            self.emit(self.due(self.next));
            self.next += 1;
        }
    }

    fn emit(&mut self, at: f64) {
        let animating = self.decorations.animating(at);
        let redraw = self.changed || animating || self.was_animating;
        self.was_animating = animating;
        self.changed = false;
        let (Some(base), Some(content)) = (self.base.as_ref(), self.content) else {
            return;
        };
        let result = if redraw || self.written == 0 {
            let source = if self.decorations.visible(at) {
                if let Some(scratch) = self.scratch.as_mut() {
                    scratch.data_mut().copy_from_slice(base.data());
                    self.decorations.draw(scratch, content, at);
                }
                self.scratch.as_ref().unwrap_or(base)
            } else {
                base
            };
            self.bgra.clear();
            self.bgra.extend(
                source
                    .data()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|px| [px[2], px[1], px[0], 255]),
            );
            self.sink.as_mut().map(|sink| sink.write(&self.bgra))
        } else {
            self.sink.as_mut().map(|sink| sink.repeat())
        };
        self.written += 1;
        if let Some(Err(error)) = result {
            return self.fail(error);
        }
        if let (Some(limit), Some(sink)) = (self.max_bytes, self.sink.as_ref())
            && self.written.is_multiple_of(u64::from(self.fps))
            && sink.bytes() + FINISH_HEADROOM >= limit
        {
            self.halt = Halt::Full;
        }
    }

    fn fail(&mut self, error: String) {
        self.halt = Halt::Failed;
        self.error = Some(error);
    }

    /// Writes the frames due by `now` and closes the video; its size in bytes, or why it failed.
    pub fn finish(mut self, now: f64) -> Result<u64, String> {
        if self.halt == Halt::Running {
            self.advance(now);
        }
        if let Some(error) = self.error.take() {
            if let Some(sink) = self.sink.take() {
                let _ = sink.finish();
            }
            return Err(error);
        }
        let Some(sink) = self.sink.take() else {
            return Err("The recording captured no frames.".to_owned());
        };
        sink.finish()?;
        Ok(self.written)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::recording::overlay::Phase;

    #[derive(Default)]
    struct Log {
        /// The red channel of the first pixel of each frame written, `None` for a repeat.
        frames: Vec<Option<u8>>,
        size: (u32, u32),
        finished: bool,
        bytes: u64,
        per_frame: u64,
        first: Vec<Vec<u8>>,
    }

    struct Fake(Arc<Mutex<Log>>);

    impl Sink for Fake {
        fn write(&mut self, bgra: &[u8]) -> Result<(), String> {
            let mut log = self.0.lock().expect("log");
            log.frames.push(Some(bgra[2]));
            log.bytes += log.per_frame;
            log.first.push(bgra.to_vec());
            Ok(())
        }
        fn repeat(&mut self) -> Result<(), String> {
            let mut log = self.0.lock().expect("log");
            log.frames.push(None);
            log.bytes += log.per_frame;
            Ok(())
        }
        fn bytes(&self) -> u64 {
            self.0.lock().expect("log").bytes
        }
        fn finish(self: Box<Self>) -> Result<(), String> {
            self.0.lock().expect("log").finished = true;
            Ok(())
        }
    }

    fn timeline(
        fps: u32,
        show_mouse: bool,
        max: Option<u64>,
        per_frame: u64,
    ) -> (Timeline, Arc<Mutex<Log>>) {
        let log = Arc::new(Mutex::new(Log {
            per_frame,
            ..Log::default()
        }));
        let sink = log.clone();
        let timeline = Timeline::new(
            fps,
            Decorations::new(false, show_mouse),
            max,
            Box::new(move |w, h| {
                sink.lock().expect("log").size = (w, h);
                Ok(Box::new(Fake(sink.clone())) as Box<dyn Sink>)
            }),
        );
        (timeline, log)
    }

    fn picture(w: u32, h: u32, red: u8) -> RgbaImage {
        RgbaImage::from_pixel(w, h, image::Rgba([red, 0, 0, 255]))
    }

    #[test]
    fn irregular_frames_become_a_constant_rate_with_the_last_picture_held() {
        let (mut t, log) = timeline(30, false, None, 0);
        t.frame(1000.0, &picture(8, 8, 10));
        t.frame(1040.0, &picture(8, 8, 20));
        t.frame(1400.0, &picture(8, 8, 30));
        t.frame(1410.0, &picture(8, 8, 40));
        t.frame(2100.0, &picture(8, 8, 50));
        let written = t.finish(2200.0).expect("finishes");
        // Frames are due every 33.33 ms from the first picture: 1200 ms is 36 intervals.
        assert_eq!(written, 37);
        let log = log.lock().expect("log");
        assert!(log.finished);
        // Each is the latest picture at its time; a picture is written once and repeats follow.
        let reds: Vec<u8> = log.first.iter().map(|f| f[2]).collect();
        // The picture at 1400 was replaced 10 ms later, before any frame was due.
        assert_eq!(reds, [10, 20, 40, 50]);
        assert_eq!(log.frames.len(), 37);
        assert_eq!(log.frames.iter().filter(|f| f.is_some()).count(), 4);
        assert!(log.frames[0].is_some() && log.frames[1].is_none());
    }

    #[test]
    fn nothing_is_written_before_the_first_picture_and_nothing_after_stop_time() {
        let (mut t, log) = timeline(60, false, None, 0);
        t.advance(500.0);
        assert!(!t.started() && log.lock().expect("log").frames.is_empty());
        t.frame(600.0, &picture(4, 4, 1));
        assert_eq!(t.finish(600.0 + 50.0).expect("ok"), 4);
        let empty = timeline(30, false, None, 0).0;
        assert!(empty.finish(10.0).is_err());
    }

    #[test]
    fn the_video_keeps_the_first_frames_even_size_and_letterboxes_a_resized_page() {
        let (mut t, log) = timeline(30, false, None, 0);
        t.frame(0.0, &picture(101, 61, 200));
        assert_eq!(log.lock().expect("log").size, (100, 60));
        t.frame(40.0, &picture(40, 60, 90));
        t.finish(80.0).expect("ok");
        let log = log.lock().expect("log");
        let second = &log.first[1];
        let at = |x: usize, y: usize| second[(y * 100 + x) * 4 + 2];
        // The narrow page is centred with black bars either side.
        assert_eq!(at(5, 30), 0);
        assert_eq!(at(50, 30), 90);
        assert_eq!(at(95, 30), 0);
    }

    #[test]
    fn a_ring_animates_frame_by_frame_then_the_video_repeats_again() {
        let (mut t, log) = timeline(30, true, None, 0);
        t.frame(0.0, &picture(64, 64, 255));
        t.input(
            100.0,
            &Input::Pointer {
                phase: Phase::Click,
                x: 32.0,
                y: 32.0,
                width: 64.0,
                height: 64.0,
            },
        );
        t.finish(1500.0).expect("ok");
        let log = log.lock().expect("log");
        // The ring needs a new picture for each frame of its 600 ms, then the page is static.
        let fresh = log.frames.iter().filter(|f| f.is_some()).count();
        assert!((18..=20).contains(&fresh), "{fresh}");
        assert!(log.frames.last().is_some_and(|f| f.is_none()));
    }

    #[test]
    fn a_full_video_stops_taking_frames() {
        let (mut t, log) = timeline(30, false, Some(10 * 1024 * 1024), 1024 * 1024);
        t.frame(0.0, &picture(4, 4, 1));
        t.advance(10_000.0);
        assert_eq!(t.halt, Halt::Full);
        let before = log.lock().expect("log").frames.len();
        t.frame(11_000.0, &picture(4, 4, 2));
        t.advance(20_000.0);
        assert_eq!(log.lock().expect("log").frames.len(), before);
        // 30 frames of 1 MiB would pass 10 MiB at the first check (a second in).
        assert_eq!(before, 30);
        assert!(t.finish(30_000.0).is_ok());
        assert!(log.lock().expect("log").finished);
    }
}
