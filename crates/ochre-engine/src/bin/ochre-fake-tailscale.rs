//! A stand-in for the `tailscale` CLI in tests and headless checks (`OCHRE_TAILSCALE_BIN`). It
//! reads its scenario from `<this exe>.json` (all keys optional) and keeps the routes `serve`
//! publishes in `<this exe>.state.json`; every call is appended to `<this exe>.calls.log`.
//!
//! Scenario keys: `status` (the raw JSON `status --json` prints), `status_exit` and
//! `status_stderr` (make `status` fail), `serve_exit` and `serve_stderr` (make `serve` fail),
//! `dns` (the MagicDNS name serve routes are keyed by, default `desk.tail1234.ts.net`).

use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;

fn beside(ext: &str) -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    let mut name = exe.file_stem().unwrap_or_default().to_os_string();
    name.push(ext);
    exe.with_file_name(name)
}

fn read(path: &PathBuf) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null)
}

fn fail(scenario: &Value, exit: &str, stderr: &str) {
    if let Some(code) = scenario[exit].as_i64() {
        if let Some(text) = scenario[stderr].as_str() {
            eprintln!("{text}");
        }
        std::process::exit(code as i32);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(beside(".calls.log"))
    {
        let _ = writeln!(log, "{}", args.join(" "));
    }
    let scenario = read(&beside(".json"));
    let dns = scenario["dns"]
        .as_str()
        .unwrap_or("desk.tail1234.ts.net")
        .to_owned();
    let state_path = beside(".state.json");
    let mut state = read(&state_path);
    if !state.is_object() {
        state = json!({});
    }
    let first = args.first().map(String::as_str);
    match first {
        Some("status") => {
            fail(&scenario, "status_exit", "status_stderr");
            match scenario["status"].as_str() {
                Some(raw) => println!("{raw}"),
                None => println!(
                    "{}",
                    json!({
                        "BackendState": "Running",
                        "Self": {
                            "DNSName": format!("{dns}."),
                            "TailscaleIPs": ["100.101.102.103"],
                            "CapMap": {"https": []}
                        }
                    })
                ),
            }
        }
        Some("serve") => {
            let rest = &args[1..];
            if rest.first().map(String::as_str) == Some("status") {
                if state.get("Web").is_none() {
                    println!("null");
                } else {
                    println!("{state}");
                }
                return;
            }
            let port_of = |a: &str| {
                a.strip_prefix("--https=")
                    .and_then(|p| p.parse::<u16>().ok())
            };
            let Some(port) = rest.iter().find_map(|a| port_of(a)) else {
                eprintln!("fake tailscale: no --https port");
                std::process::exit(2);
            };
            if rest.last().map(String::as_str) == Some("off") {
                if let Some(web) = state["Web"].as_object_mut() {
                    web.remove(&format!("{dns}:{port}"));
                }
                if let Some(tcp) = state["TCP"].as_object_mut() {
                    tcp.remove(&port.to_string());
                }
            } else {
                fail(&scenario, "serve_exit", "serve_stderr");
                let target = rest.last().cloned().unwrap_or_default();
                state["TCP"][port.to_string()] = json!({"HTTPS": true});
                state["Web"][format!("{dns}:{port}")] =
                    json!({"Handlers": {"/": {"Proxy": target}}});
            }
            let _ = std::fs::write(&state_path, state.to_string());
        }
        _ => {
            eprintln!("fake tailscale: unsupported {args:?}");
            std::process::exit(2);
        }
    }
}
