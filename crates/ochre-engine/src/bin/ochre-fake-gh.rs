//! A stand-in for the GitHub CLI in tests and headless checks (`OCHRE_GH_BIN`): signed in as
//! `tester`, pull requests kept in `OCHRE_FAKE_GH_STATE` (a JSON file), and repositories it
//! "creates" made as bare repositories under `OCHRE_FAKE_GH_REMOTES`.

use serde_json::{Value, json};

fn state_path() -> std::path::PathBuf {
    std::env::var_os("OCHRE_FAKE_GH_STATE")
        .map(Into::into)
        .unwrap_or_else(|| {
            if std::path::Path::new(".git").is_dir() {
                std::path::PathBuf::from(".git/ochre-fake-gh.json")
            } else {
                std::env::temp_dir().join("ochre-fake-gh.json")
            }
        })
}

fn load() -> Value {
    std::fs::read_to_string(state_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({ "pulls": [] }))
}

fn save(v: &Value) {
    let _ = std::fs::write(
        state_path(),
        serde_json::to_string_pretty(v).unwrap_or_default(),
    );
}

fn fields(args: &[String]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if (args[i] == "-f" || args[i] == "-F") && i + 1 < args.len() {
            if let Some((k, v)) = args[i + 1].split_once('=') {
                let v = match v.strip_prefix('@') {
                    Some(path) if args[i] == "-F" => {
                        std::fs::read_to_string(path).unwrap_or_default()
                    }
                    _ => v.to_owned(),
                };
                out.push((k.to_owned(), v));
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("auth") {
        return;
    }
    if args.first().map(String::as_str) != Some("api") {
        std::process::exit(1);
    }
    let method = args
        .iter()
        .position(|a| a == "-X")
        .and_then(|i| args.get(i + 1))
        .map_or("GET", String::as_str);
    let path = args
        .iter()
        .skip(1)
        .find(|a| !a.starts_with('-') && (a.contains('/') || *a == "user"))
        .cloned()
        .unwrap_or_default();
    let f = fields(&args);
    let get = |k: &str| {
        f.iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    let out = if path == "user" {
        json!({ "login": "tester" })
    } else if path.ends_with("/pulls") && method == "GET" {
        let head = get("head");
        let branch = head
            .split_once(':')
            .map_or(head.as_str(), |(_, b)| b)
            .to_owned();
        let open = get("state") == "open";
        let state = load();
        let list: Vec<Value> = state["pulls"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p["head"]["ref"] == branch.as_str() && (!open || p["state"] == "open"))
            .rev()
            .collect();
        Value::Array(list)
    } else if path.ends_with("/pulls") && method == "POST" {
        let repo = path
            .trim_start_matches("repos/")
            .trim_end_matches("/pulls")
            .to_owned();
        let mut state = load();
        let pulls = state["pulls"].as_array_mut().expect("pulls");
        let number = pulls.len() as u64 + 1;
        let pr = json!({
            "number": number,
            "title": get("title"),
            "body": get("body"),
            "html_url": format!("https://github.com/{repo}/pull/{number}"),
            "base": { "ref": get("base") },
            "head": { "ref": get("head") },
            "state": "open",
            "merged_at": null,
            "draft": false,
        });
        pulls.push(pr.clone());
        save(&state);
        pr
    } else if (path == "user/repos" || path.starts_with("orgs/")) && method == "POST" {
        let name = get("name");
        let owner = path
            .strip_prefix("orgs/")
            .and_then(|p| p.split('/').next())
            .unwrap_or("tester")
            .to_owned();
        let root = std::env::var_os("OCHRE_FAKE_GH_REMOTES")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let bare = root.join(format!("{name}.git"));
        let _ = std::process::Command::new("git")
            .args(["init", "-q", "--bare"])
            .arg(&bare)
            .status();
        let url = bare.to_string_lossy().replace('\\', "/");
        json!({
            "full_name": format!("{owner}/{name}"),
            "html_url": format!("https://github.com/{owner}/{name}"),
            "ssh_url": url,
            "clone_url": url,
        })
    } else if path.starts_with("repos/") {
        json!({ "default_branch": "main" })
    } else {
        std::process::exit(1);
    };
    println!("{out}");
}
