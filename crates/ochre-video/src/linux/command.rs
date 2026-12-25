//! A program that takes raw frames on its standard input and writes the MP4 itself.

use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a program may take to finish the file after its last frame.
const FINISH: Duration = Duration::from_secs(60);
/// The end of what the program said, for the error message.
const KEPT: usize = 2_000;

pub struct Encoder {
    child: Child,
    input: Option<ChildStdin>,
    said: Arc<Mutex<String>>,
    listener: Option<std::thread::JoinHandle<()>>,
    name: &'static str,
    frames: u64,
}

impl Encoder {
    pub fn start(name: &'static str, command: &mut Command) -> Result<Self, String> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("{name} did not start: {e}"))?;
        let input = child.stdin.take();
        let said = Arc::new(Mutex::new(String::new()));
        let listener = child.stderr.take().map(|mut errors| {
            let said = said.clone();
            std::thread::spawn(move || {
                let mut buffer = [0u8; 1024];
                while let Ok(n @ 1..) = errors.read(&mut buffer) {
                    let mut said = said.lock().unwrap_or_else(|e| e.into_inner());
                    said.push_str(&String::from_utf8_lossy(&buffer[..n]));
                    let mut cut = said.len().saturating_sub(KEPT);
                    while !said.is_char_boundary(cut) {
                        cut += 1;
                    }
                    said.drain(..cut);
                }
            })
        });
        Ok(Self {
            child,
            input,
            said,
            listener,
            name,
            frames: 0,
        })
    }

    pub fn write(&mut self, frame: &[u8]) -> Result<(), String> {
        let written = match &mut self.input {
            Some(input) => input.write_all(frame),
            None => return Err(format!("{} is not running", self.name)),
        };
        if let Err(error) = written {
            // The pipe breaks when the program ended; what it said is the reason.
            self.input = None;
            let _ = self.wait();
            return Err(self.failure(&error.to_string()));
        }
        self.frames += 1;
        Ok(())
    }

    pub fn finish(mut self) -> Result<(), String> {
        self.end()
    }

    fn end(&mut self) -> Result<(), String> {
        self.input = None;
        match self.wait() {
            Some(status) if status.success() => Ok(()),
            Some(status) => Err(self.failure(&status.to_string())),
            None => Err(self.failure("it did not finish the video in time")),
        }
    }

    /// Waits for the program to end by itself, and ends it when it does not.
    fn wait(&mut self) -> Option<std::process::ExitStatus> {
        let until = Instant::now() + FINISH;
        let status = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break None;
                }
            }
        };
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
        status
    }

    fn failure(&self, what: &str) -> String {
        let said = self.said.lock().unwrap_or_else(|e| e.into_inner());
        let last = said.lines().rev().find(|line| !line.trim().is_empty());
        match last {
            Some(line) => format!("{} could not encode the video: {}", self.name, line.trim()),
            None => format!("{} could not encode the video: {what}", self.name),
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        if self.input.is_none() {
            return;
        }
        if self.frames > 0 {
            // A recording that was dropped still ends as a file a player can open.
            let _ = self.end();
        } else {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
