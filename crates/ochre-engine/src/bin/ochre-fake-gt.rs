//! A stand-in for Gitea's CLI in tests and headless checks (`OCHRE_GT_BIN`). It answers
//! `gt version`, `gt auth status --json host,user,active` and `gt api --include ...` from the
//! route table in `OCHRE_FAKE_GT_STATE` (a JSON file; default `.git/ochre-fake-gt.json`):
//!
//! `{ "accounts": [{ "host": "https://codeberg.org", "user": "tester", "active": true }],
//!    "signed_out": false, "routes": [{ "method": "GET", "path": "/api/v1/user", "body": {...} }] }`
//!
//! A route's `path` is the request's path and query below the server (see
//! `ochre_engine::forge::fakes`). Like `gt`, it prints the response's status line and headers on
//! stderr and the body on stdout, and exits 1 on a status outside 2xx. Every request is
//! appended to `log` (`method`, `target`, `body`, `host`, `user`).

use std::io::Read;

use ochre_engine::forge::fakes::lookup;
use serde_json::{Value, json};

fn state_path() -> std::path::PathBuf {
    std::env::var_os("OCHRE_FAKE_GT_STATE")
        .map(Into::into)
        .unwrap_or_else(|| {
            if std::path::Path::new(".git").is_dir() {
                std::path::PathBuf::from(".git/ochre-fake-gt.json")
            } else {
                std::env::temp_dir().join("ochre-fake-gt.json")
            }
        })
}

fn load() -> Value {
    std::fs::read_to_string(state_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({}))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut state = load();
    match args.first().map(String::as_str) {
        Some("version") => println!("gt version 2.0.0 (fake)"),
        Some("auth") => {
            let accounts = state["accounts"].clone();
            println!(
                "{}",
                if accounts.is_array() {
                    accounts
                } else {
                    json!([])
                }
            );
        }
        Some("api") => api(&args[1..], &mut state),
        _ => {
            eprintln!("gt: unknown command");
            std::process::exit(2);
        }
    }
}

fn api(args: &[String], state: &mut Value) {
    let (mut method, mut host, mut user, mut input, mut url) = (
        "GET".to_owned(),
        String::new(),
        String::new(),
        false,
        String::new(),
    );
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--method" => {
                method = args.get(i + 1).cloned().unwrap_or_default();
                i += 2;
            }
            "--host" => {
                host = args.get(i + 1).cloned().unwrap_or_default();
                i += 2;
            }
            "--user" => {
                user = args.get(i + 1).cloned().unwrap_or_default();
                i += 2;
            }
            "--input" => {
                input = true;
                i += 2;
            }
            a if a.starts_with("--") => i += 1,
            a => {
                url = a.to_owned();
                i += 1;
            }
        }
    }
    if state["signed_out"].as_bool() == Some(true) {
        std::process::exit(4);
    }
    let mut body = String::new();
    if input {
        let _ = std::io::stdin().read_to_string(&mut body);
    }
    let target = url
        .split_once("://")
        .and_then(|(_, rest)| rest.find('/').map(|i| rest[i..].to_owned()))
        .unwrap_or(url.clone());
    let hit = lookup(&state["routes"], &method, &target);
    let entry =
        json!({ "method": method, "target": target, "body": body, "host": host, "user": user });
    if !state["log"].is_array() {
        state["log"] = json!([]);
    }
    if let Some(log) = state["log"].as_array_mut() {
        log.push(entry);
    }
    let _ = std::fs::write(
        state_path(),
        serde_json::to_string_pretty(state).unwrap_or_default(),
    );
    let Some(hit) = hit else {
        eprintln!("HTTP/1.1 404 Not Found");
        println!("{}", json!({ "message": "no such route" }));
        std::process::exit(1);
    };
    eprintln!("HTTP/1.1 {}", hit.status);
    for (k, v) in &hit.headers {
        eprintln!("{k}: {v}");
    }
    print!("{}", hit.body);
    if !(200..300).contains(&hit.status) {
        std::process::exit(1);
    }
}
