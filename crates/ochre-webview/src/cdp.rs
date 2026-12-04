//! A Chrome DevTools Protocol session with one page of the WebView2 browser, on a thread of its
//! own. Emulation overrides last only as long as the session, so it stays open as long as the view.
//!
//! The browser listens on a port it writes to `DevToolsActivePort` in its data folder; the page
//! is the target whose `window.__ochreTab` is the view's marker (set by the page script).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// How long a new view waits for its browser to come up and its page to show.
const CONNECT_WITHIN: Duration = Duration::from_secs(15);

enum Command {
    Call(String, Value),
    Close,
}

/// Commands to a page's session; dropping it ends the session.
pub struct Cdp {
    commands: Sender<Command>,
}

impl Cdp {
    /// Starts connecting to the page marked `marker` in the browser whose data folder is
    /// `data_dir`. Calls made before it connects wait for it.
    pub fn start(data_dir: PathBuf, marker: String) -> Self {
        let (commands, inbox) = channel();
        std::thread::Builder::new()
            .name("ochre-cdp".to_owned())
            .spawn(move || run(&data_dir, &marker, &inbox))
            .map(drop)
            .unwrap_or_default();
        Self { commands }
    }

    /// Sends a command; its answer is ignored.
    pub fn call(&self, method: &str, params: Value) {
        self.commands
            .send(Command::Call(method.to_owned(), params))
            .unwrap_or_default();
    }
}

impl Drop for Cdp {
    fn drop(&mut self) {
        self.commands.send(Command::Close).unwrap_or_default();
    }
}

type Socket = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>;

fn http_get(port: u16, path: &str) -> Option<String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUser-Agent: ochre\r\nAccept: */*\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).ok()?;
    // The browser keeps the connection open: read as much as its Content-Length says.
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = match stream.read(&mut chunk) {
            Ok(read) => read,
            Err(error) => {
                if std::env::var_os("OCHRE_DEBUG_BROWSER_LOG").is_some() {
                    eprintln!("cdp http read: {error}");
                }
                return None;
            }
        };
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        let text = String::from_utf8_lossy(&buffer);
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .and_then(|v| v.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            if body.len() >= length {
                return Some(body.to_owned());
            }
        }
    }
    let text = String::from_utf8_lossy(&buffer).into_owned();
    text.split_once("\r\n\r\n").map(|(_, rest)| rest.to_owned())
}

fn call(socket: &mut Socket, id: &mut u64, method: &str, params: Value) -> Option<Value> {
    *id += 1;
    let wanted = *id;
    let message = json!({"id": wanted, "method": method, "params": params});
    socket
        .send(tungstenite::Message::text(message.to_string()))
        .ok()?;
    loop {
        match socket.read().ok()? {
            tungstenite::Message::Text(text) => {
                let value: Value = serde_json::from_str(text.as_str()).unwrap_or_default();
                if value["id"] == wanted {
                    return Some(value);
                }
            }
            tungstenite::Message::Close(_) => return None,
            _ => {}
        }
    }
}

/// The page target whose script marker is `marker`.
fn connect(data_dir: &std::path::Path, marker: &str) -> Option<Socket> {
    let debug = std::env::var_os("OCHRE_DEBUG_BROWSER_LOG").is_some();
    let port = crate::debugging_port(data_dir)?;
    let body = http_get(port, "/json/list");
    if debug {
        eprintln!("cdp list {port}: {:?}", body.as_ref().map(|b| b.len()));
    }
    let list: Value = serde_json::from_str(&body?).ok()?;
    for target in list.as_array()?.iter().filter(|t| t["type"] == "page") {
        let Some(url) = target["webSocketDebuggerUrl"].as_str() else {
            continue;
        };
        let Ok((mut socket, _)) = tungstenite::connect(url) else {
            continue;
        };
        let mut id = 0;
        let answer = call(
            &mut socket,
            &mut id,
            "Runtime.evaluate",
            json!({"expression": "window.__ochreTab", "returnByValue": true}),
        )?;
        if debug {
            eprintln!("cdp target {url} marker {:?}", answer["result"]["result"]);
        }
        if answer["result"]["result"]["value"] == marker {
            return Some(socket);
        }
    }
    None
}

fn run(data_dir: &std::path::Path, marker: &str, inbox: &Receiver<Command>) {
    let started = Instant::now();
    let mut pending = Vec::new();
    let mut socket = loop {
        if let Some(socket) = connect(data_dir, marker) {
            break socket;
        }
        if started.elapsed() > CONNECT_WITHIN {
            return;
        }
        match inbox.recv_timeout(Duration::from_millis(250)) {
            Err(RecvTimeoutError::Disconnected) => return,
            // Calls made while it connected run first.
            Ok(Command::Close) => return,
            Ok(command) => pending.push(command),
            Err(RecvTimeoutError::Timeout) => {}
        }
    };
    if let tungstenite::stream::MaybeTlsStream::Plain(stream) = socket.get_mut() {
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap_or_default();
    }
    let mut id = 0;
    let mut commands = pending.into_iter();
    while let Some(command) = commands.next().or_else(|| inbox.recv().ok()) {
        match command {
            Command::Call(method, params) => {
                let answer = call(&mut socket, &mut id, &method, params);
                if std::env::var_os("OCHRE_DEBUG_BROWSER_LOG").is_some() {
                    eprintln!("cdp {method} -> {answer:?}");
                }
                if answer.is_none() {
                    return;
                }
            }
            Command::Close => return,
        }
    }
}
