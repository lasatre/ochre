//! A stand-in for `cloudflared` in tests and headless checks (`OCHRE_CLOUDFLARED_BIN`). It answers
//! the way the real connector does for `tunnel ... --metrics 127.0.0.1:0 [--url U | run]`: a
//! metrics server on a free port (`/ready`, `/config`), the log lines Ochre reads, then it waits
//! to be killed.
//!
//! The scenario is `<this exe>.json` (all keys optional, re-read on every request so a test can
//! change it while the connector runs): `quick_url` (printed in the quick tunnel banner, default
//! `https://fake-quick-demo.trycloudflare.com`), `hostname` (the named tunnel's ingress hostname
//! in `/config`), `ready` (the status `/ready` answers, default 200), `register` (false: never
//! print the registration line), `exit_after_ms` (exit with `exit_code` after that long),
//! `reject_token` (print a token rejection and exit 1). Every start appends its arguments and
//! whether `TUNNEL_TOKEN` was set to `<this exe>.calls.log`.

use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;

fn beside(ext: &str) -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    let mut name = exe.file_stem().unwrap_or_default().to_os_string();
    name.push(ext);
    exe.with_file_name(name)
}

fn scenario() -> Value {
    std::fs::read_to_string(beside(".json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(beside(".calls.log"))
    {
        let _ = writeln!(
            log,
            "{} token={}",
            args.join(" "),
            std::env::var("TUNNEL_TOKEN").unwrap_or_default()
        );
    }
    let quick = args.iter().any(|a| a == "--url");
    let first = scenario();
    if first["reject_token"].as_bool() == Some(true) {
        eprintln!("2026-12-11T10:00:00Z ERR Unauthorized: Invalid tunnel secret");
        std::process::exit(1);
    }
    let listener = TcpListener::bind("127.0.0.1:0").expect("metrics port");
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    eprintln!("2026-12-11T10:00:00Z INF Starting metrics server on 127.0.0.1:{port}/metrics");
    if quick {
        let url = first["quick_url"]
            .as_str()
            .unwrap_or("https://fake-quick-demo.trycloudflare.com");
        eprintln!(
            "2026-12-11T10:00:01Z INF +--------------------------------------------------------------+"
        );
        eprintln!(
            "2026-12-11T10:00:01Z INF |  Your quick Tunnel has been created! Visit it at:           |"
        );
        eprintln!("2026-12-11T10:00:01Z INF |  {url}  |");
    }
    if first["register"].as_bool() != Some(false) {
        eprintln!("2026-12-11T10:00:02Z INF Registered tunnel connection connIndex=0");
    }
    if let Some(ms) = first["exit_after_ms"].as_u64() {
        let code = first["exit_code"].as_i64().unwrap_or(1) as i32;
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            std::process::exit(code);
        });
    }
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let mut buf = [0u8; 1024];
        let n = stream.read(&mut buf).unwrap_or(0);
        let request = String::from_utf8_lossy(&buf[..n]);
        let path = request.split_whitespace().nth(1).unwrap_or("/");
        let now = scenario();
        let (status, body) = match path {
            "/ready" => {
                let code = now["ready"].as_u64().unwrap_or(200);
                (
                    code,
                    format!("{{\"readyConnections\":{}}}", u8::from(code == 200)),
                )
            }
            "/config" => {
                let ingress = match now["hostname"].as_str() {
                    Some(h) => format!(
                        "[{{\"hostname\":\"{h}\",\"service\":\"http://localhost\"}},{{\"service\":\"http_status:404\"}}]"
                    ),
                    None => "[{\"service\":\"http_status:404\"}]".to_owned(),
                };
                (
                    200,
                    format!("{{\"version\":1,\"config\":{{\"ingress\":{ingress}}}}}"),
                )
            }
            _ => (404, String::new()),
        };
        let reply = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(reply.as_bytes());
    }
}
