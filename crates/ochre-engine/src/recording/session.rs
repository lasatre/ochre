//! One recording of one page: the DevTools Protocol's screencast and a script that reports the
//! person's pointer and keys, fed to a worker thread that composes and encodes the video (T3's
//! `browserRecording.ts` and the screencast of `ServerBrowser.ts`).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::overlay::{Decorations, Input, KeyPress, Phase, key_label};
use super::timeline::{Halt, Sink, SinkFactory, Timeline};
use crate::automation::PageLink;

const BINDING: &str = "__ochreRecord";
const INPUT_SCRIPT: &str = include_str!("input.js");
const TEARDOWN: &str = "window.__ochreRecOff && window.__ochreRecOff()";
/// T3's screencast: JPEG at quality 90, every frame.
const SCREENCAST: &str = r#"{"format":"jpeg","quality":90,"everyNthFrame":1}"#;
/// Frames the worker may be behind by before newer ones replace them.
const MAX_QUEUED_FRAMES: usize = 3;
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct Options {
    pub fps: u32,
    pub show_keys: bool,
    pub show_mouse: bool,
    /// Stop the video when it reaches this size; none for no limit.
    pub max_bytes: Option<u64>,
}

/// What a finished recording amounts to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Finished {
    pub frames: u64,
    /// It stopped by itself at its size limit.
    pub full: bool,
}

enum Msg {
    Frame(f64, String),
    Input(f64, Input),
    Stop(f64, oneshot::Sender<Result<Finished, String>>),
}

pub struct Session {
    link: Arc<dyn PageLink>,
    started: Instant,
    tx: mpsc::Sender<Msg>,
    end_events: Option<oneshot::Sender<()>>,
    events: tokio::task::JoinHandle<()>,
    pending: Arc<AtomicUsize>,
    script: Option<String>,
}

/// The MP4 file a recording writes.
struct Mp4Sink {
    encoder: ochre_video::Mp4Encoder,
    path: PathBuf,
}

impl Sink for Mp4Sink {
    fn write(&mut self, bgra: &[u8]) -> Result<(), String> {
        self.encoder.write_bgra(bgra)
    }

    fn repeat(&mut self) -> Result<(), String> {
        self.encoder.repeat()
    }

    fn bytes(&self) -> u64 {
        std::fs::metadata(&self.path).map_or(0, |m| m.len())
    }

    fn finish(self: Box<Self>) -> Result<(), String> {
        self.encoder.finish()
    }
}

fn mp4_factory(path: PathBuf, fps: u32) -> SinkFactory {
    Box::new(move |width, height| {
        let bitrate = ochre_video::bitrate_for(width, height, fps);
        let encoder = ochre_video::Mp4Encoder::create(&path, width, height, fps, bitrate)?;
        Ok(Box::new(Mp4Sink { encoder, path }) as Box<dyn Sink>)
    })
}

fn ms_since(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

async fn call(link: &Arc<dyn PageLink>, method: &str, params: Value) -> Result<Value, String> {
    match tokio::time::timeout(CALL_TIMEOUT, link.send(method, params)).await {
        Ok(result) => result,
        Err(_) => Err(format!("{method} timed out")),
    }
}

async fn capture(link: &Arc<dyn PageLink>) -> Result<String, String> {
    let shot = call(
        link,
        "Page.captureScreenshot",
        json!({"format": "jpeg", "quality": 90}),
    )
    .await?;
    shot["data"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "the page returned no picture".to_owned())
}

/// What one report of the injected script means for the video.
struct Reader {
    last_label: Option<String>,
    agent_active: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl Reader {
    fn read(&mut self, payload: &str) -> Vec<Input> {
        let Ok(v) = serde_json::from_str::<Value>(payload) else {
            return vec![];
        };
        let number = |key: &str| v[key].as_f64().unwrap_or(0.0);
        let (width, height) = (number("w"), number("h"));
        let cursor = || Input::Cursor {
            agent: (self.agent_active)(),
            x: number("x"),
            y: number("y"),
            width,
            height,
        };
        let pointer = |phase| Input::Pointer {
            phase,
            x: number("x"),
            y: number("y"),
            width,
            height,
        };
        match v["t"].as_str() {
            Some("move") => {
                let mut out = vec![cursor()];
                if v["held"].as_bool() == Some(true) {
                    out.push(pointer(Phase::Move));
                }
                out
            }
            Some("down") => vec![cursor(), pointer(Phase::Down)],
            Some("up") => vec![pointer(Phase::Up)],
            Some("key") => {
                self.last_label = if v["secret"].as_bool() == Some(true) {
                    None
                } else {
                    key_label(&KeyPress {
                        key: v["key"].as_str().unwrap_or_default(),
                        meta: v["meta"].as_bool().unwrap_or(false),
                        ctrl: v["ctrl"].as_bool().unwrap_or(false),
                        alt: v["alt"].as_bool().unwrap_or(false),
                        shift: v["shift"].as_bool().unwrap_or(false),
                    })
                };
                vec![Input::Key {
                    label: self.last_label.clone(),
                    held: true,
                    width,
                }]
            }
            Some("keyup") => vec![Input::Key {
                label: if v["secret"].as_bool() == Some(true) {
                    None
                } else {
                    self.last_label.clone()
                },
                held: false,
                width,
            }],
            Some("clear") => vec![Input::Clear],
            _ => vec![],
        }
    }
}

impl Session {
    /// Starts recording `link`'s page into `path`.
    pub async fn start(
        link: Arc<dyn PageLink>,
        path: &Path,
        options: Options,
        agent_active: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Self, String> {
        // Before anything is recorded: a missing encoder shows here, not when the video ends.
        tokio::task::spawn_blocking(ochre_video::prepare)
            .await
            .map_err(|e| e.to_string())??;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let (tx, rx) = mpsc::channel();
        let pending = Arc::new(AtomicUsize::new(0));
        let started = Instant::now();
        let worker_pending = pending.clone();
        let worker_options = options.clone();
        let factory = mp4_factory(path.to_owned(), options.fps);
        std::thread::Builder::new()
            .name("ochre-recording".into())
            .spawn(move || {
                let timeline = Timeline::new(
                    worker_options.fps,
                    Decorations::new(worker_options.show_keys, worker_options.show_mouse),
                    worker_options.max_bytes,
                    factory,
                );
                worker(&rx, timeline, started, &worker_pending);
            })
            .map_err(|e| e.to_string())?;
        let events = link.events();
        let _ = call(&link, "Runtime.addBinding", json!({ "name": BINDING })).await;
        let script = call(
            &link,
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": INPUT_SCRIPT }),
        )
        .await
        .ok()
        .and_then(|r| r["identifier"].as_str().map(str::to_owned));
        let _ = call(
            &link,
            "Runtime.evaluate",
            json!({ "expression": INPUT_SCRIPT }),
        )
        .await;
        let mut session = Self {
            link: link.clone(),
            started,
            tx: tx.clone(),
            end_events: None,
            events: tokio::spawn(async {}),
            pending: pending.clone(),
            script,
        };
        // A picture first, so a still page and a hidden one still make a video.
        let first = match capture(&link).await {
            Ok(data) => data,
            Err(error) => {
                session.teardown().await;
                let _ = tx.send(Msg::Stop(0.0, oneshot::channel().0));
                return Err(error);
            }
        };
        pending.fetch_add(1, Ordering::SeqCst);
        let _ = tx.send(Msg::Frame(ms_since(started), first));
        let (end, ended) = oneshot::channel::<()>();
        session.end_events = Some(end);
        let reader = Reader {
            last_label: None,
            agent_active,
        };
        session.events = tokio::spawn(read_events(
            link.clone(),
            events,
            tx.clone(),
            pending,
            started,
            ended,
            reader,
        ));
        let screencast: Value = serde_json::from_str(SCREENCAST).unwrap_or_default();
        if let Err(error) = call(&link, "Page.startScreencast", screencast).await {
            let _ = session.stop().await;
            return Err(error);
        }
        Ok(session)
    }

    async fn teardown(&mut self) {
        let _ = call(
            &self.link,
            "Runtime.evaluate",
            json!({ "expression": TEARDOWN }),
        )
        .await;
        if let Some(id) = self.script.take() {
            let _ = call(
                &self.link,
                "Page.removeScriptToEvaluateOnNewDocument",
                json!({ "identifier": id }),
            )
            .await;
        }
        let _ = call(
            &self.link,
            "Runtime.removeBinding",
            json!({ "name": BINDING }),
        )
        .await;
    }

    /// Ends the recording and finishes the file.
    pub async fn stop(mut self) -> Result<Finished, String> {
        if let Some(end) = self.end_events.take() {
            let _ = end.send(());
        }
        let _ = (&mut self.events).await;
        let _ = call(&self.link, "Page.stopScreencast", json!({})).await;
        // A screencast can miss the last paint when the page goes idle.
        if let Ok(last) = capture(&self.link).await {
            self.pending.fetch_add(1, Ordering::SeqCst);
            let _ = self.tx.send(Msg::Frame(ms_since(self.started), last));
        }
        self.teardown().await;
        let (reply, answer) = oneshot::channel();
        self.tx
            .send(Msg::Stop(ms_since(self.started), reply))
            .map_err(|_| "The recording stopped working.".to_owned())?;
        answer
            .await
            .map_err(|_| "The recording stopped working.".to_owned())?
    }
}

async fn read_events(
    link: Arc<dyn PageLink>,
    mut events: tokio::sync::broadcast::Receiver<crate::automation::CdpEvent>,
    tx: mpsc::Sender<Msg>,
    pending: Arc<AtomicUsize>,
    started: Instant,
    mut ended: oneshot::Receiver<()>,
    mut reader: Reader,
) {
    loop {
        let event = tokio::select! {
            _ = &mut ended => return,
            event = events.recv() => event,
        };
        let event = match event {
            Ok(event) => event,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        };
        let now = ms_since(started);
        match event.method.as_str() {
            "Page.screencastFrame" => {
                if let Some(id) = event.params["sessionId"].as_i64() {
                    let _ =
                        call(&link, "Page.screencastFrameAck", json!({ "sessionId": id })).await;
                }
                if let Some(data) = event.params["data"].as_str()
                    && pending.load(Ordering::SeqCst) < MAX_QUEUED_FRAMES
                {
                    pending.fetch_add(1, Ordering::SeqCst);
                    let _ = tx.send(Msg::Frame(now, data.to_owned()));
                }
            }
            "Runtime.bindingCalled" if event.params["name"] == BINDING => {
                for input in reader.read(event.params["payload"].as_str().unwrap_or_default()) {
                    let _ = tx.send(Msg::Input(now, input));
                }
            }
            _ => {}
        }
    }
}

/// Keeps only the newest of each run of frames: older pictures were replaced before any video
/// frame was due, or the worker could not keep up.
fn coalesce(batch: Vec<Msg>, pending: &AtomicUsize) -> Vec<Msg> {
    let mut out: Vec<Msg> = Vec::with_capacity(batch.len());
    for msg in batch {
        if matches!(msg, Msg::Frame(..)) && matches!(out.last(), Some(Msg::Frame(..))) {
            out.pop();
            pending.fetch_sub(1, Ordering::SeqCst);
        }
        out.push(msg);
    }
    out
}

fn worker(
    rx: &mpsc::Receiver<Msg>,
    mut timeline: Timeline,
    started: Instant,
    pending: &AtomicUsize,
) {
    let mut decode_error: Option<String> = None;
    loop {
        let wait = timeline
            .next_due()
            .map_or(250.0, |due| (due - ms_since(started)).clamp(0.0, 250.0));
        let first = match rx.recv_timeout(Duration::from_secs_f64(wait / 1000.0)) {
            Ok(msg) => msg,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                timeline.advance(ms_since(started));
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        let mut batch = vec![first];
        while let Ok(more) = rx.try_recv() {
            batch.push(more);
        }
        for msg in coalesce(batch, pending) {
            match msg {
                Msg::Frame(at, data) => {
                    pending.fetch_sub(1, Ordering::SeqCst);
                    match decode(&data) {
                        Ok(picture) => timeline.frame(at, &picture),
                        Err(error) => decode_error = Some(error),
                    }
                }
                Msg::Input(at, input) => timeline.input(at, &input),
                Msg::Stop(at, reply) => {
                    let full = timeline.halt == Halt::Full;
                    let started_video = timeline.started();
                    let result = timeline
                        .finish(at)
                        .map(|frames| Finished { frames, full })
                        .map_err(|error| match (started_video, decode_error.take()) {
                            (false, Some(why)) => why,
                            _ => error,
                        });
                    let _ = reply.send(result);
                    return;
                }
            }
        }
    }
}

fn decode(base64_jpeg: &str) -> Result<image::RgbaImage, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64_jpeg)
        .map_err(|e| e.to_string())?;
    image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
        .map(|picture| picture.into_rgba8())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::automation::testing::FakeLink;

    pub(crate) fn jpeg(shade: u8) -> String {
        let mut out = Cursor::new(Vec::new());
        image::RgbImage::from_pixel(160, 120, image::Rgb([shade, 90, 200]))
            .write_to(&mut out, image::ImageFormat::Jpeg)
            .expect("encodes");
        base64::engine::general_purpose::STANDARD.encode(out.into_inner())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_screencast_becomes_an_mp4_of_constant_rate() {
        if ochre_video::encoder_name().is_none() {
            eprintln!("skipped: this machine has no H.264 encoder");
            return;
        }
        let link = FakeLink::new(|method, _| {
            Ok(match method {
                "Page.captureScreenshot" => json!({"data": jpeg(40)}),
                "Page.addScriptToEvaluateOnNewDocument" => json!({"identifier": "script-1"}),
                _ => json!({}),
            })
        });
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("a.mp4");
        let session = Session::start(
            link.clone(),
            &path,
            Options {
                fps: 30,
                show_keys: true,
                show_mouse: true,
                max_bytes: None,
            },
            Arc::new(|| false),
        )
        .await
        .expect("starts");
        for i in 0..6u8 {
            link.raise(
                "Page.screencastFrame",
                json!({"data": jpeg(60 + i * 30), "sessionId": i64::from(i) + 1, "metadata": {}}),
            );
            if i == 2 {
                link.raise(
                    "Runtime.bindingCalled",
                    json!({"name": BINDING, "payload": r#"{"t":"down","x":50,"y":40,"w":160,"h":120}"#}),
                );
                link.raise(
                    "Runtime.bindingCalled",
                    json!({"name": BINDING, "payload": r#"{"t":"key","key":"k","ctrl":true,"w":160,"h":120}"#}),
                );
            }
            tokio::time::sleep(Duration::from_millis(160)).await;
        }
        let finished = session.stop().await.expect("stops");
        // A second of page time at 30 frames a second, give or take the startup.
        assert!((26..=40).contains(&finished.frames), "{}", finished.frames);
        assert!(!finished.full);
        let bytes = std::fs::read(&path).expect("file");
        assert_eq!(&bytes[4..8], b"ftyp");
        assert!(bytes.windows(4).any(|w| w == b"moov"));
        let acks = link.params_of("Page.screencastFrameAck");
        assert_eq!(acks.len(), 6, "every frame is acknowledged");
        assert_eq!(acks[0]["sessionId"], 1);
        assert_eq!(link.params_of("Page.startScreencast")[0]["format"], "jpeg");
        assert_eq!(link.params_of("Page.stopScreencast").len(), 1);
        assert_eq!(
            link.params_of("Page.removeScriptToEvaluateOnNewDocument")[0]["identifier"],
            "script-1"
        );
        assert_eq!(link.params_of("Runtime.removeBinding")[0]["name"], BINDING);
    }

    #[test]
    fn the_pages_reports_become_inputs() {
        let mut reader = Reader {
            last_label: None,
            agent_active: Arc::new(|| false),
        };
        let down = reader.read(r#"{"t":"down","x":10,"y":20,"w":100,"h":50}"#);
        assert_eq!(
            down,
            [
                Input::Cursor {
                    agent: false,
                    x: 10.0,
                    y: 20.0,
                    width: 100.0,
                    height: 50.0
                },
                Input::Pointer {
                    phase: Phase::Down,
                    x: 10.0,
                    y: 20.0,
                    width: 100.0,
                    height: 50.0
                },
            ]
        );
        let key = reader.read(r#"{"t":"key","key":"s","ctrl":true,"shift":true,"w":100}"#);
        assert_eq!(
            key,
            [Input::Key {
                label: Some("Ctrl + Shift + S".into()),
                held: true,
                width: 100.0
            }]
        );
        // A key released shows the label it was pressed with; a password field shows nothing.
        let up = reader.read(r#"{"t":"keyup","w":100}"#);
        assert_eq!(
            up,
            [Input::Key {
                label: Some("Ctrl + Shift + S".into()),
                held: false,
                width: 100.0
            }]
        );
        let secret = reader.read(r#"{"t":"key","key":"x","secret":true,"w":100}"#);
        assert_eq!(
            secret,
            [Input::Key {
                label: None,
                held: true,
                width: 100.0
            }]
        );
        assert!(reader.read("not json").is_empty());
    }

    #[test]
    fn a_pointer_moved_by_the_agent_is_the_agents() {
        let mut reader = Reader {
            last_label: None,
            agent_active: Arc::new(|| true),
        };
        let moved = reader.read(r#"{"t":"move","x":1,"y":2,"w":10,"h":10,"held":false}"#);
        assert_eq!(moved.len(), 1);
        assert!(matches!(moved[0], Input::Cursor { agent: true, .. }));
    }
}
