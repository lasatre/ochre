//! The page's pictures, decoded away from the UI thread.
//!
//! A page at rest is shown from a PNG, which is exact. While it moves the pictures come as
//! JPEGs, which cost the browser and us a fraction of that; the last one is replaced by a PNG
//! as soon as the page rests. A page that does not change sends nothing.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

use super::process::{Link, locked};
use crate::FrameSink;

/// This many pictures within [`BUSY_SPAN`] are motion.
const BUSY: usize = 4;
const BUSY_SPAN: Duration = Duration::from_millis(300);
/// No picture for this long is rest.
const REST: Duration = Duration::from_millis(180);

enum Job {
    Show(String, FrameSink),
    Hide(String),
    Frame {
        session: String,
        ack: Value,
        data: String,
    },
    End,
}

/// What a session's pictures are for now.
#[derive(Default)]
struct Use {
    shown: bool,
    captures: usize,
}

#[derive(Clone)]
pub struct Frames {
    jobs: Sender<Job>,
    link: Arc<Link>,
    /// The sessions whose pictures are ours; a recording has a session of its own.
    ours: Arc<Mutex<HashMap<String, Use>>>,
}

impl Frames {
    pub fn new(link: Arc<Link>) -> Self {
        let (jobs, queue) = channel();
        let to = link.clone();
        std::thread::spawn(move || decode(&to, &queue));
        Self {
            jobs,
            link,
            ours: Arc::default(),
        }
    }

    /// Starts showing a page's pictures in `sink`.
    pub fn show(&self, session: &str, sink: FrameSink) {
        let mut ours = locked(&self.ours);
        ours.entry(session.to_owned()).or_default().shown = true;
        let _ = self.jobs.send(Job::Show(session.to_owned(), sink));
    }

    pub fn hide(&self, session: &str) {
        let mut ours = locked(&self.ours);
        if let Some(page) = ours.get_mut(session).filter(|p| p.shown) {
            page.shown = false;
            let _ = self.jobs.send(Job::Hide(session.to_owned()));
        }
    }

    /// Keeps the page drawing until [`Frames::captured`]: `Page.captureScreenshot` waits for a
    /// picture, and a page nobody watches on a screen of its own never draws one. Call it before
    /// the screenshot is asked for.
    pub fn capture(&self, session: &str) {
        let mut ours = locked(&self.ours);
        let page = ours.entry(session.to_owned()).or_default();
        if !page.shown && page.captures == 0 {
            cast(&self.link, session, "jpeg");
        }
        page.captures += 1;
    }

    pub fn captured(&self, session: &str) {
        let mut ours = locked(&self.ours);
        let Some(page) = ours.get_mut(session) else {
            return;
        };
        page.captures = page.captures.saturating_sub(1);
        if !page.shown && page.captures == 0 {
            self.link
                .send("Page.stopScreencast", &json!({}), Some(session));
        }
    }

    /// Takes a message that is one of our pictures; gives back any other.
    pub fn offer(&self, mut message: Value) -> Option<Value> {
        if message["method"] != "Page.screencastFrame" {
            return Some(message);
        }
        let session = message["sessionId"].as_str().unwrap_or_default().to_owned();
        if !locked(&self.ours).contains_key(&session) {
            return Some(message);
        }
        let ack = message["params"]["sessionId"].take();
        if let Value::String(data) = message["params"]["data"].take() {
            let _ = self.jobs.send(Job::Frame { session, ack, data });
        }
        None
    }

    pub fn end(&self) {
        let _ = self.jobs.send(Job::End);
    }
}

struct Shown {
    sink: FrameSink,
    spare: Vec<u8>,
    moving: bool,
    /// Ask for the picture once more at rest: the browser drops one that comes while two are on
    /// their way, and says nothing when that was the last.
    unsure: bool,
    /// When a picture last came or was asked for.
    last: Instant,
    recent: VecDeque<Instant>,
}

/// Begins the pictures anew: a running cast keeps its format and refuses a second start. The new
/// one opens with the picture as it is now.
fn cast(link: &Link, session: &str, format: &str) {
    link.send("Page.stopScreencast", &json!({}), Some(session));
    link.send(
        "Page.startScreencast",
        &json!({"format": format, "quality": 85, "everyNthFrame": 1}),
        Some(session),
    );
}

fn decode(link: &Link, queue: &Receiver<Job>) {
    let mut shown: HashMap<String, Shown> = HashMap::new();
    let mut next = None;
    loop {
        let job = match next.take() {
            Some(job) => Ok(job),
            None => match rests_at(&shown) {
                Some(at) => queue.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => queue.recv().map_err(|_| RecvTimeoutError::Disconnected),
            },
        };
        match job {
            Ok(Job::Show(session, sink)) => {
                cast(link, &session, "png");
                shown.insert(
                    session,
                    Shown {
                        sink,
                        spare: Vec::new(),
                        moving: false,
                        unsure: true,
                        last: Instant::now(),
                        recent: VecDeque::new(),
                    },
                );
            }
            Ok(Job::Hide(session)) => {
                if shown.remove(&session).is_some() {
                    link.send("Page.stopScreencast", &json!({}), Some(&session));
                }
            }
            Ok(Job::Frame { session, ack, data }) => {
                // The page sends the next one when this one is taken, so a slow machine gets
                // fewer pictures, not old ones.
                link.send(
                    "Page.screencastFrameAck",
                    &json!({"sessionId": ack}),
                    Some(&session),
                );
                next = queue.try_recv().ok();
                let stale = matches!(&next, Some(Job::Frame { session: s, .. }) if *s == session);
                if let Some(page) = shown.get_mut(&session) {
                    if !stale {
                        page.draw(&data);
                    }
                    if page.saw_one(Instant::now()) {
                        cast(link, &session, "jpeg");
                    }
                }
            }
            Ok(Job::End) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {
                let now = Instant::now();
                for (session, page) in &mut shown {
                    if page.rests_at().is_some_and(|at| at <= now) {
                        (page.moving, page.unsure) = (false, false);
                        page.recent.clear();
                        cast(link, session, "png");
                    }
                }
            }
        }
    }
}

fn rests_at(shown: &HashMap<String, Shown>) -> Option<Instant> {
    shown.values().filter_map(Shown::rests_at).min()
}

impl Shown {
    fn rests_at(&self) -> Option<Instant> {
        (self.moving || self.unsure).then(|| self.last + REST)
    }

    /// Notes a picture; true when the page has just begun to move.
    fn saw_one(&mut self, now: Instant) -> bool {
        self.last = now;
        self.recent.push_back(now);
        while self
            .recent
            .front()
            .is_some_and(|t| now.duration_since(*t) > BUSY_SPAN)
        {
            self.recent.pop_front();
        }
        let began = !self.moving && self.recent.len() >= BUSY;
        self.moving |= began;
        self.unsure |= self.recent.len() > 1;
        began
    }

    fn draw(&mut self, data: &str) {
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
            return;
        };
        let Ok(picture) = image::load_from_memory(&bytes) else {
            return;
        };
        let (width, height) = (picture.width(), picture.height());
        let mut rgba = std::mem::take(&mut self.spare);
        rgba.clear();
        match &picture {
            image::DynamicImage::ImageRgb8(rgb) => {
                rgba.reserve(rgb.len() / 3 * 4);
                for [r, g, b] in rgb.as_raw().as_chunks::<3>().0 {
                    rgba.extend_from_slice(&[*r, *g, *b, 255]);
                }
            }
            image::DynamicImage::ImageRgba8(image) => rgba.extend_from_slice(image.as_raw()),
            other => rgba = other.to_rgba8().into_raw(),
        }
        self.spare = (self.sink)(width, height, rgba);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown() -> Shown {
        Shown {
            sink: Arc::new(|_, _, _| Vec::new()),
            spare: Vec::new(),
            moving: false,
            unsure: false,
            last: Instant::now(),
            recent: VecDeque::new(),
        }
    }

    #[test]
    fn a_run_of_pictures_is_motion_and_a_pause_is_rest() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut page = shown();
        // One change is one picture.
        assert!(!page.saw_one(at(0)));
        assert_eq!(page.rests_at(), None);
        // Typing: a picture now and then, and one more when it stops.
        assert!(![150, 300, 450, 600].iter().any(|ms| page.saw_one(at(*ms))));
        assert_eq!(page.rests_at(), Some(at(600) + REST));
        // Scrolling.
        let began: Vec<bool> = (0..6).map(|i| page.saw_one(at(1000 + i * 16))).collect();
        assert_eq!(began, [false, false, false, true, false, false]);
        assert_eq!(page.rests_at(), Some(at(1080) + REST));
    }

    #[test]
    fn a_picture_arrives_as_rgba_and_its_buffer_is_used_again() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(2, 1, image::Rgb([1, 2, 3]))
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("encodes");
        let data = base64::engine::general_purpose::STANDARD.encode(png.into_inner());
        let got = Arc::new(Mutex::new(Vec::new()));
        let kept = got.clone();
        let mut page = shown();
        page.sink = Arc::new(move |w, h, rgba| {
            locked(&kept).push((w, h, rgba));
            Vec::with_capacity(64)
        });
        page.draw(&data);
        assert_eq!(*locked(&got), [(2, 1, vec![1, 2, 3, 255, 1, 2, 3, 255])]);
        assert_eq!(page.spare.capacity(), 64);
        page.draw("not a picture");
        assert_eq!(locked(&got).len(), 1);
    }
}
