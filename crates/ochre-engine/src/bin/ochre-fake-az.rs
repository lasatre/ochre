//! A stand-in for the Azure CLI in tests and headless checks (`OCHRE_AZ_BIN`). It answers from
//! a route table in `OCHRE_FAKE_AZ_STATE` (a JSON file; default `.git/ochre-fake-az.json`):
//!
//! `{ "routes": [{ "args": "repos pr show --id 42", "stdout": {...}, "stderr": "", "exit": 0 }] }`
//!
//! A route's `args` is a prefix of the call with `--detect true`, `--only-show-errors` and
//! `--output json` left out (and an `--in-file` shown as `--in-file @file`, its text under `files`); the first route that matches answers (`stdout` is JSON or text).
//! A value given as `--option=@file` is read from that file and logged in its place. Every
//! call is appended to `log` (`args`, with values read from files under `files`).

use serde_json::{Value, json};

fn state_path() -> std::path::PathBuf {
    std::env::var_os("OCHRE_FAKE_AZ_STATE")
        .map(Into::into)
        .unwrap_or_else(|| {
            if std::path::Path::new(".git").is_dir() {
                std::path::PathBuf::from(".git/ochre-fake-az.json")
            } else {
                std::env::temp_dir().join("ochre-fake-az.json")
            }
        })
}

fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut state: Value = std::fs::read_to_string(state_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({}));
    let mut files = vec![];
    let mut args: Vec<String> = vec![];
    let mut i = 0;
    while i < raw.len() {
        let a = &raw[i];
        match a.as_str() {
            "--detect" | "--output" => i += 2,
            "--only-show-errors" => i += 1,
            "--in-file" if i + 1 < raw.len() => {
                if let Ok(text) = std::fs::read_to_string(&raw[i + 1]) {
                    files.push(json!({ "option": "--in-file", "value": text }));
                }
                args.push("--in-file @file".to_owned());
                i += 2;
            }
            _ => {
                if let Some((opt, path)) = a.split_once("=@")
                    && let Ok(text) = std::fs::read_to_string(path)
                {
                    files.push(json!({ "option": opt, "value": text }));
                    args.push(format!("{opt}=@file"));
                } else {
                    args.push(a.clone());
                }
                i += 1;
            }
        }
    }
    let call = args.join(" ");
    if !state["log"].is_array() {
        state["log"] = json!([]);
    }
    if let Some(log) = state["log"].as_array_mut() {
        log.push(json!({ "args": call, "files": files }));
    }
    let route = state["routes"]
        .as_array()
        .and_then(|r| {
            r.iter()
                .find(|r| call.starts_with(r["args"].as_str().unwrap_or("\u{0}")))
        })
        .cloned();
    let _ = std::fs::write(
        state_path(),
        serde_json::to_string_pretty(&state).unwrap_or_default(),
    );
    match route {
        Some(r) => {
            let out = match &r["stdout"] {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                v => v.to_string(),
            };
            print!("{out}");
            if let Some(e) = r["stderr"].as_str() {
                eprint!("{e}");
            }
            std::process::exit(r["exit"].as_i64().unwrap_or(0) as i32);
        }
        None => {
            eprintln!("ERROR: ochre-fake-az has no route for: {call}");
            std::process::exit(1);
        }
    }
}
