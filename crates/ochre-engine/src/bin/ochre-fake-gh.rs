//! A stand-in for the GitHub CLI in tests and headless checks (`OCHRE_GH_BIN`): signed in as
//! `tester`, pull requests kept in `OCHRE_FAKE_GH_STATE` (a JSON file), and repositories it
//! "creates" made as bare repositories under `OCHRE_FAKE_GH_REMOTES`.
//!
//! It answers the REST endpoints and GraphQL operations Ochre's pull request code calls. State
//! keys (all optional): `pulls` (each with `comments`, `review_comments`, `reviews`,
//! `review_threads`, `labels`, `requested_reviewers`, `diff`, `files`, `auto_merge`, ...),
//! `check_runs`, `jobs`, `stacks`, `repo`, `known_users`, `merge_queue`; what the fake did is
//! recorded under `submitted_reviews`, `merges`, `reruns`, `auto_merges`. `no_read_after_merge`
//! refuses reading a pull request once it is merged.
//!
//! Issues are kept under `issues` (each with `repo`, `number`, `title`, `body`, `state`,
//! `state_reason`, `created_at`, `updated_at`, `author`, `assignees`, `labels`, `comments`,
//! `events`, `closing_prs`), and `repo_labels`, `known_users`, `planning_statuses` (when set,
//! the preview status queries answer; otherwise they are refused as an old server does),
//! `no_triage` (labels and assignees are silently dropped on update).
//!
//! While `<state>.hold` exists every call waits, after leaving `<state>.held`.

use std::io::Read;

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
    ochre_engine::forge::fakes::load_state(&state_path()).unwrap_or_else(|| json!({ "pulls": [] }))
}

fn save(v: &Value) {
    ochre_engine::forge::fakes::save_state(&state_path(), v);
}

/// What gh prints for a refused request.
fn refuse(status: u16, message: &str) -> ! {
    println!("{}", json!({ "message": message }));
    eprintln!("gh: {message} (HTTP {status})");
    std::process::exit(1);
}

/// What gh prints for a GraphQL error.
fn graphql_error(message: &str) -> ! {
    println!("{}", json!({ "errors": [{ "message": message }] }));
    eprintln!("gh: {message}");
    std::process::exit(1);
}

struct Call {
    method: String,
    path: String,
    query: String,
    fields: Vec<(String, String)>,
    body: Value,
    accept_diff: bool,
}

impl Call {
    fn get(&self, k: &str) -> String {
        self.body[k]
            .as_str()
            .map(str::to_owned)
            .or_else(|| {
                self.fields
                    .iter()
                    .find(|(n, _)| n == k)
                    .map(|(_, v)| v.clone())
            })
            .unwrap_or_default()
    }
    fn flag(&self, k: &str) -> bool {
        self.body[k].as_bool().unwrap_or(false) || self.get(k) == "true"
    }
}

fn parse(args: &[String]) -> Call {
    let mut method = None;
    let mut fields = Vec::new();
    let mut positional = Vec::new();
    let mut accept_diff = false;
    let mut input = false;
    let mut i = 1;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--hostname" | "-X" | "-H" | "--input" | "-f" | "-F" if i + 1 < args.len() => {
                let v = &args[i + 1];
                match a {
                    "-X" => method = Some(v.clone()),
                    "-H" => accept_diff |= v.contains("vnd.github.diff"),
                    "--input" => input = true,
                    "-f" | "-F" => {
                        if let Some((k, val)) = v.split_once('=') {
                            let val = match val.strip_prefix('@') {
                                Some(path) if a == "-F" => {
                                    std::fs::read_to_string(path).unwrap_or_default()
                                }
                                _ => val.to_owned(),
                            };
                            fields.push((k.to_owned(), val));
                        }
                    }
                    _ => {}
                }
                i += 2;
            }
            _ if a.starts_with('-') => i += 1,
            _ => {
                positional.push(args[i].clone());
                i += 1;
            }
        }
    }
    let body = if input {
        let mut text = String::new();
        let _ = std::io::stdin().read_to_string(&mut text);
        serde_json::from_str(&text).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let full = positional.first().cloned().unwrap_or_default();
    let (path, query) = full
        .split_once('?')
        .map_or((full.clone(), String::new()), |(p, q)| {
            (p.to_owned(), q.to_owned())
        });
    Call {
        method: method.unwrap_or_else(|| "GET".into()),
        path,
        query,
        fields,
        body,
        accept_diff,
    }
}

fn pull_mut(state: &mut Value, number: u64) -> Option<&mut Value> {
    state["pulls"]
        .as_array_mut()?
        .iter_mut()
        .find(|p| p["number"] == number)
}

fn pull(state: &Value, number: u64) -> Option<Value> {
    state["pulls"]
        .as_array()?
        .iter()
        .find(|p| p["number"] == number)
        .cloned()
}

/// `o/r` from a pull request's page.
fn repo_of(pr: &Value) -> String {
    pr["html_url"]
        .as_str()
        .and_then(|u| u.strip_prefix("https://github.com/"))
        .and_then(|u| u.split("/pull/").next())
        .unwrap_or("o/r")
        .to_owned()
}

fn number_after(path: &str, marker: &str) -> Option<u64> {
    let rest = path.split(marker).nth(1)?;
    rest.split('/').next()?.parse().ok()
}

fn page_of(query: &str) -> u64 {
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix("page="))
        .and_then(|p| p.parse().ok())
        .unwrap_or(1)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("auth") {
        return;
    }
    if args.first().map(String::as_str) != Some("api") {
        std::process::exit(1);
    }
    let (hold, held) = (
        state_path().with_extension("hold"),
        state_path().with_extension("held"),
    );
    if hold.exists() {
        let _ = std::fs::write(&held, "");
        while hold.exists() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    let call = parse(&args);
    // `pulls[n].artifacts` in the state file, five to a page, with the headers `--include` adds.
    if call.path.ends_with("/artifacts") {
        let number = number_after(&call.path, "/pulls/").unwrap_or(1);
        let skip = (page_of(&call.query) as usize - 1) * 5;
        let commit = call
            .query
            .split('&')
            .find_map(|kv| kv.strip_prefix("commit_oid="));
        let all: Vec<Value> = pull(&load(), number)
            .and_then(|p| p["artifacts"].as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .filter(|a| commit.is_none_or(|c| a["commit_oid"] == c))
            .collect();
        let next = if all.len() > skip + 5 {
            "Link: <https://api.github.com/x?page=2>; rel=\"next\"\r\n"
        } else {
            ""
        };
        let rows: Vec<Value> = all.into_iter().skip(skip).take(5).collect();
        print!("HTTP/2.0 200 OK\r\n{next}\r\n{}", json!(rows));
        return;
    }
    let out = if call.path == "graphql" {
        graphql(&call)
    } else {
        rest(&call)
    };
    match out {
        Value::String(text) if call.accept_diff || call.path.ends_with("/logs") => {
            if text.contains('\u{1b}') && !args.iter().any(|a| a == "--allow-escape-sequences") {
                eprintln!(
                    "the response contains terminal escape sequences; pass --allow-escape-sequences to output it anyway"
                );
                std::process::exit(1);
            }
            print!("{text}")
        }
        other => println!("{other}"),
    }
}

fn rest(call: &Call) -> Value {
    let (method, path) = (call.method.as_str(), call.path.as_str());
    let state = load();
    if path == "user" {
        return json!({ "login": "tester" });
    }
    if let Some(answer) = issue_rest(call, &state) {
        return answer;
    }
    if path.ends_with("/pulls") && method == "GET" {
        let head = call.get("head");
        let branch = head
            .split_once(':')
            .map_or(head.as_str(), |(_, b)| b)
            .to_owned();
        let open = call.get("state") == "open";
        let list: Vec<Value> = state["pulls"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p["head"]["ref"] == branch.as_str() && (!open || p["state"] == "open"))
            .rev()
            .collect();
        return Value::Array(list);
    }
    if path.ends_with("/pulls") && method == "POST" {
        let repo = path
            .trim_start_matches("repos/")
            .trim_end_matches("/pulls")
            .to_owned();
        // `owner:branch`, or a branch of the repository itself.
        let head = call.get("head");
        let label = match head.contains(':') {
            true => head,
            false => format!("{}:{head}", repo.split('/').next().unwrap_or_default()),
        };
        let head_ref = label.split_once(':').map_or("", |(_, b)| b);
        let mut state = state;
        let pulls = state["pulls"].as_array_mut().expect("pulls");
        let number = pulls.len() as u64 + 1;
        let pr = json!({
            "number": number,
            "title": call.get("title"),
            "body": call.get("body"),
            "html_url": format!("https://github.com/{repo}/pull/{number}"),
            "base": { "ref": call.get("base") },
            "head": { "ref": head_ref, "label": label },
            "state": "open",
            "merged_at": null,
            "draft": call.flag("draft"),
            "user": { "login": "tester" },
        });
        pulls.push(pr.clone());
        save(&state);
        return pr;
    }
    if (path == "user/repos" || path.starts_with("orgs/")) && method == "POST" {
        let name = call.get("name");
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
        return json!({
            "full_name": format!("{owner}/{name}"),
            "html_url": format!("https://github.com/{owner}/{name}"),
            "ssh_url": url,
            "clone_url": url,
        });
    }
    if path.contains("/stacks") {
        let n: u64 = call
            .query
            .strip_prefix("pull_request=")
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        let stacks = state["stacks"].as_array().cloned().unwrap_or_default();
        let found = stacks.into_iter().find(|s| {
            s["pull_requests"]
                .as_array()
                .is_some_and(|l| l.iter().any(|p| p["number"] == n))
        });
        return Value::Array(found.into_iter().collect());
    }
    if path.contains("/merge-async") {
        return merge_async(call, state);
    }
    if path.contains("/actions/") {
        return actions(call, state);
    }
    if path.contains("/check-runs/") {
        let id = path.rsplit('/').next().unwrap_or_default();
        let job = path
            .split("/check-runs/")
            .nth(1)
            .and_then(|r| r.split('/').next())
            .unwrap_or(id);
        let job = &state["jobs"][job];
        if job.is_null() {
            refuse(404, "Not Found");
        }
        return if path.ends_with("/annotations") {
            job["annotations"].clone()
        } else {
            json!({ "conclusion": job["conclusion"], "output": job["output"] })
        };
    }
    if path.contains("/compare/") {
        let head = path.rsplit("...").next().unwrap_or_default();
        let behind = state["pulls"]
            .as_array()
            .and_then(|p| p.iter().find(|p| p["head"]["sha"] == head))
            .and_then(|p| p["behind_by"].as_u64())
            .unwrap_or(0);
        return json!({ "behind_by": behind, "ahead_by": 1 });
    }
    if path.contains("/pulls/") && path.contains("/files") {
        let number = number_after(path, "/pulls/").unwrap_or(1);
        if let Some(files) = pull(&state, number).and_then(|p| p.get("files").cloned()) {
            let per = 100;
            let page = page_of(&call.query) as usize;
            let list = files.as_array().cloned().unwrap_or_default();
            return Value::Array(list.into_iter().skip((page - 1) * per).take(per).collect());
        }
        return if page_of(&call.query) == 1 {
            json!([
                { "filename": "src/lib.rs", "additions": 6, "deletions": 2 },
                { "filename": "tests/lib_test.rs", "additions": 3, "deletions": 0 },
                { "filename": "README.md", "additions": 1, "deletions": 1 }
            ])
        } else {
            json!([])
        };
    }
    if path.contains("/git/refs/heads/") && method == "DELETE" {
        let mut state = state;
        let mut log = state["deleted_branches"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        log.push(json!(
            path.rsplit("/git/refs/heads/").next().unwrap_or_default()
        ));
        state["deleted_branches"] = Value::Array(log);
        save(&state);
        return json!({});
    }
    if path.ends_with("/commits") && path.contains("/pulls/") {
        let number = number_after(path, "/pulls/").unwrap_or(1);
        let list = pull(&state, number)
            .map(|p| p["commits_list"].clone())
            .filter(Value::is_array)
            .unwrap_or_else(|| {
                json!([{
                    "sha": "abc1234def5678",
                    "commit": {
                        "message": "Add the thing\n\nWith a body.",
                        "committer": { "date": "2026-12-02T09:00:00Z" },
                        "author": { "name": "Ada" }
                    },
                    "author": { "login": "ada" }
                }])
            });
        return list;
    }
    if path.contains("/protection/") {
        std::process::exit(1);
    }
    if path.contains("/rules/branches/") {
        return json!([]);
    }
    if let Some((_, id)) = path.split_once("/reviews/")
        && method == "GET"
        && id.bytes().all(|b| b.is_ascii_digit())
    {
        return json!({ "id": id.parse::<u64>().unwrap_or(0), "node_id": format!("REV_{id}") });
    }
    if path.contains("/reactions") {
        // Reactions are kept by the endpoint they were made on, with the id GitHub would give.
        let (base, tail) = path.split_once("/reactions").unwrap_or((path, ""));
        let mut state = state;
        let mut list = state["reactions"][base]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if method == "POST" {
            let id = list
                .iter()
                .filter_map(|r| r["id"].as_u64())
                .max()
                .unwrap_or(0)
                + 1;
            list.push(
                json!({ "id": id, "content": call.body["content"], "user": { "login": "tester" } }),
            );
        } else if method == "DELETE" {
            let id: u64 = tail.trim_start_matches('/').parse().unwrap_or(0);
            list.retain(|r| r["id"] != id);
        } else {
            return Value::Array(list);
        }
        state["reactions"][base] = Value::Array(list);
        save(&state);
        return json!({});
    }
    if path.ends_with("/requested_reviewers") && method == "DELETE" {
        let number = number_after(path, "/pulls/").unwrap_or(1);
        let gone: Vec<String> = call.body["reviewers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        let mut state = state;
        if let Some(p) = pull_mut(&mut state, number) {
            let mut list = p["requested_reviewers"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            list.retain(|r| !gone.iter().any(|g| r["login"] == g.as_str()));
            p["requested_reviewers"] = Value::Array(list);
        }
        save(&state);
        return json!({});
    }
    if path.ends_with("/labels") && !path.contains("/issues/") && method == "GET" {
        return state["labels"].clone().as_array().map_or_else(
            || json!([{ "name": "bug", "color": "d73a4a" }, { "name": "enhancement", "color": "a2eeef" }]),
            |_| state["labels"].clone(),
        );
    }
    if path.starts_with("orgs/") && path.ends_with("/teams") && method == "GET" {
        return Value::Array(
            state["teams"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|t| json!({ "slug": t }))
                .collect(),
        );
    }
    if path.ends_with("/collaborators") && method == "GET" {
        return state["known_users"].as_array().map_or_else(
            || json!([{ "login": "ada" }, { "login": "alice" }, { "login": "grace" }, { "login": "tester" }]),
            |users| Value::Array(users.iter().map(|u| json!({ "login": u })).collect()),
        );
    }
    if path.ends_with("/requested_reviewers") && method == "POST" {
        let number = number_after(path, "/pulls/").unwrap_or(1);
        let known = state["known_users"].clone();
        let asked: Vec<String> = call.body["reviewers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        if let Some(known) = known.as_array()
            && let Some(unknown) = asked
                .iter()
                .find(|a| !known.iter().any(|k| k.as_str() == Some(a)))
        {
            let _ = unknown;
            refuse(
                422,
                "Reviews may only be requested from collaborators. Validation Failed",
            );
        }
        let mut state = state;
        if let Some(p) = pull_mut(&mut state, number) {
            let list = p["requested_reviewers"].take();
            let mut list = list.as_array().cloned().unwrap_or_default();
            list.extend(asked.iter().map(|a| json!({ "login": a })));
            for t in call.body["team_reviewers"].as_array().into_iter().flatten() {
                list.push(json!({ "team": t }));
            }
            p["requested_reviewers"] = Value::Array(list);
        }
        save(&state);
        return json!({});
    }
    if path.contains("/issues/") && path.contains("/labels") {
        let number = number_after(path, "/issues/").unwrap_or(1);
        let mut state = state;
        let Some(p) = pull_mut(&mut state, number) else {
            refuse(404, "Not Found");
        };
        let mut labels = p["labels"].as_array().cloned().unwrap_or_default();
        if method == "POST" {
            for l in call.body["labels"].as_array().into_iter().flatten() {
                if !labels.iter().any(|x| x["name"] == *l) {
                    labels.push(json!({ "name": l }));
                }
            }
        } else if method == "DELETE" {
            let name = path
                .rsplit("/labels/")
                .next()
                .unwrap_or_default()
                .replace("%20", " ");
            if !labels.iter().any(|x| x["name"] == name.as_str()) {
                refuse(404, "Label does not exist");
            }
            labels.retain(|x| x["name"] != name.as_str());
        }
        p["labels"] = Value::Array(labels.clone());
        save(&state);
        return Value::Array(labels);
    }
    if path.contains("/issues/") && path.ends_with("/comments") && method == "POST" {
        let number = number_after(path, "/issues/").unwrap_or(1);
        let mut state = state;
        let Some(p) = pull_mut(&mut state, number) else {
            refuse(404, "Not Found");
        };
        let mut list = p["comments"].as_array().cloned().unwrap_or_default();
        let comment = json!({
            "id": 9000 + list.len(), "user": { "login": "tester" },
            "body": call.body["body"], "created_at": "2026-12-10T00:00:00Z",
            "updated_at": "2026-12-10T00:00:00Z",
        });
        list.push(comment.clone());
        p["comments"] = Value::Array(list);
        save(&state);
        return comment;
    }
    if path.ends_with("/reviews") && method == "POST" {
        let number = number_after(path, "/pulls/").unwrap_or(1);
        let mut state = state;
        if state["submitted_reviews"].is_null() {
            state["submitted_reviews"] = json!([]);
        }
        state["submitted_reviews"]
            .as_array_mut()
            .expect("list")
            .push(json!({ "number": number, "review": call.body }));
        save(&state);
        return json!({ "id": 1 });
    }
    if let Some(kind) = ["/comments", "/reviews"]
        .into_iter()
        .find(|k| path.ends_with(k))
    {
        // `pulls[n].comments`, `review_comments` and `reviews` in the state file.
        let number: u64 = path
            .trim_end_matches(kind)
            .rsplit('/')
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(1);
        let field = match (kind, path.contains("/issues/")) {
            ("/reviews", _) => "reviews",
            (_, true) => "comments",
            _ => "review_comments",
        };
        let skip = (page_of(&call.query) as usize - 1) * 100;
        return pull(&state, number)
            .and_then(|p| p[field].as_array().cloned())
            .map(|list| json!(list.into_iter().skip(skip).take(100).collect::<Vec<_>>()))
            .unwrap_or_else(|| json!([]));
    }
    if path.contains("/pulls/") {
        let number = number_after(path, "/pulls/").unwrap_or(1);
        if method == "PATCH" {
            let mut state = state;
            let Some(p) = pull_mut(&mut state, number) else {
                refuse(404, "Not Found");
            };
            for key in ["title", "body", "state", "maintainer_can_modify"] {
                if !call.body[key].is_null() {
                    p[key] = call.body[key].clone();
                }
            }
            let pr = p.clone();
            save(&state);
            return pr;
        }
        let Some(mut pr) = pull(&state, number) else {
            if call.accept_diff {
                refuse(404, "Not Found");
            }
            return json!({});
        };
        if call.accept_diff {
            if state["diff_too_large"] == true {
                refuse(
                    406,
                    "Sorry, the diff exceeded the maximum number of files (300).",
                );
            }
            return Value::String(
                pr["diff"]
                    .as_str()
                    .map_or_else(|| default_diff(&pr), str::to_owned),
            );
        }
        if state["no_read_after_merge"] == true && pr["merged_at"].is_string() {
            refuse(502, "Bad Gateway");
        }
        for (key, default) in [("additions", 10), ("deletions", 3), ("changed_files", 3)] {
            if pr[key].is_null() {
                pr[key] = json!(default);
            }
        }
        if pr["mergeable_state"].is_null() {
            pr["mergeable_state"] = json!("clean");
        }
        if !pr.as_object().is_some_and(|o| o.contains_key("mergeable")) {
            pr["mergeable"] = json!(true);
        }
        if pr["head"]["sha"].is_null() {
            pr["head"]["sha"] = json!("abc123");
        }
        return pr;
    }
    if path.contains("/check-runs") {
        return if state["check_runs"].is_array() {
            let first = page_of(&call.query) == 1;
            json!({ "check_runs": if first { state["check_runs"].clone() } else { json!([]) } })
        } else {
            json!({ "check_runs": [
                { "status": "completed", "conclusion": "success" },
                { "status": "in_progress", "conclusion": null }
            ] })
        };
    }
    if path.ends_with("/status") {
        return json!({ "statuses": state["statuses"].clone() });
    }
    if path.starts_with("repos/") {
        let mut repo =
            json!({ "default_branch": "main", "permissions": { "push": true, "pull": true } });
        if let Some(extra) = state["repo"].as_object() {
            for (k, v) in extra {
                repo[k] = v.clone();
            }
        }
        return repo;
    }
    std::process::exit(1);
}

/// A unified diff for a pull request that names none.
fn default_diff(pr: &Value) -> String {
    let _ = pr;
    "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,3 +1,4 @@\n fn a() {}\n-fn b() {}\n+fn b() { 1; }\n+fn c() {}\n fn d() {}\n".to_owned()
}

fn merge_async(call: &Call, mut state: Value) -> Value {
    let number = number_after(&call.path, "/pulls/").unwrap_or(0);
    if call.method == "GET" {
        return json!({ "status": state["merge_async_poll"].as_str().unwrap_or("merged"), "details": {} });
    }
    let status = state["merge_async_status"]
        .as_str()
        .unwrap_or("merged")
        .to_owned();
    if status == "merged" {
        let layers: Vec<u64> = state["stacks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s["pull_requests"].as_array())
            .flatten()
            .filter_map(|p| p["number"].as_u64())
            .collect();
        let upto = layers
            .iter()
            .position(|n| *n == number)
            .map_or(0, |i| i + 1);
        for n in layers.into_iter().take(upto) {
            for stack in state["stacks"].as_array_mut().into_iter().flatten() {
                for p in stack["pull_requests"].as_array_mut().into_iter().flatten() {
                    if p["number"] == n {
                        p["state"] = json!("closed");
                        p["merged_at"] = json!("2026-12-10T00:00:00Z");
                    }
                }
            }
            if let Some(p) = pull_mut(&mut state, n) {
                p["state"] = json!("closed");
                p["merged_at"] = json!("2026-12-10T00:00:00Z");
            }
        }
    }
    let mut merges = state["merges"].as_array().cloned().unwrap_or_default();
    merges.push(json!({ "number": number, "async": call.body }));
    state["merges"] = Value::Array(merges);
    save(&state);
    json!({ "status": status, "details": { "uuid": "u1" } })
}

fn actions(call: &Call, mut state: Value) -> Value {
    let path = call.path.as_str();
    let tail = path.split("/actions/").nth(1).unwrap_or_default();
    let parts: Vec<&str> = tail.split('/').collect();
    match (parts.as_slice(), call.method.as_str()) {
        (["jobs", id], "GET") => {
            let job = &state["jobs"][*id];
            if job.is_null() {
                refuse(404, "Not Found");
            }
            json!({ "id": id.parse::<u64>().unwrap_or(0), "run_id": job["run_id"], "conclusion": job["conclusion"] })
        }
        (["jobs", id, "logs"], "GET") => {
            let job = &state["jobs"][*id];
            if job.is_null() || job["log_missing"] == true {
                refuse(404, "Not Found");
            }
            Value::String(job["log"].as_str().unwrap_or_default().to_owned())
        }
        (["jobs", id, "rerun"], "POST") => {
            let mut reruns = state["reruns"].as_array().cloned().unwrap_or_default();
            if state["jobs"][*id]["rerun_refused"] == true {
                refuse(403, "Resource not accessible by integration");
            }
            reruns.push(json!({ "job": id }));
            state["reruns"] = Value::Array(reruns);
            save(&state);
            json!({})
        }
        (["runs"], "GET") => {
            let runs = state["approval_runs"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            json!({ "total_count": runs.len(), "workflow_runs": runs })
        }
        (["runs", run, "approve"], "POST") => {
            let id: u64 = run.parse().unwrap_or(0);
            let mut runs = state["approval_runs"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            runs.retain(|r| r["id"] != id);
            state["approval_runs"] = Value::Array(runs);
            let mut log = state["approvals"].as_array().cloned().unwrap_or_default();
            log.push(json!({ "run": id }));
            state["approvals"] = Value::Array(log);
            save(&state);
            json!({})
        }
        (["runs", run, "rerun-failed-jobs"], "POST") => {
            let mut reruns = state["reruns"].as_array().cloned().unwrap_or_default();
            reruns.push(json!({ "run": run }));
            state["reruns"] = Value::Array(reruns);
            save(&state);
            json!({})
        }
        (["runs", run, "jobs"], "GET") => {
            let run: u64 = run.parse().unwrap_or(0);
            let jobs: Vec<Value> = state["jobs"]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(_, j)| j["run_id"] == run)
                .map(|(id, j)| {
                    json!({ "id": id.parse::<u64>().unwrap_or(0), "conclusion": j["conclusion"] })
                })
                .collect();
            json!({ "total_count": jobs.len(), "jobs": jobs })
        }
        _ => std::process::exit(1),
    }
}

fn operation(query: &str) -> &str {
    // The first `query` or `mutation` keyword names it; fragments may come before.
    let mut words = query
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty());
    while let Some(w) = words.next() {
        if w == "query" || w == "mutation" {
            return words.next().unwrap_or_default();
        }
    }
    ""
}

fn thread_mut<'a>(state: &'a mut Value, id: &str) -> Option<&'a mut Value> {
    state["pulls"]
        .as_array_mut()?
        .iter_mut()
        .filter_map(|p| p["review_threads"].as_array_mut())
        .flatten()
        .find(|t| t["id"] == id)
}

fn graphql(call: &Call) -> Value {
    let query = call.body["query"].as_str().unwrap_or_default();
    let vars = &call.body["variables"];
    let mut state = load();
    let op = operation(query).to_owned();
    let number = vars["number"].as_u64().unwrap_or(0);
    let data = match op.as_str() {
        "PullRequestSearch" | "PullRequestPageSearch" => search(&state, vars),
        "PullRequestNodeId" => {
            let id = pull(&state, number).map(|p| format!("PR_{}", p["number"]));
            json!({ "repository": { "pullRequest": id.map(|id| json!({ "id": id })) } })
        }
        "PullRequestAuthors" => {
            let q = vars["query"].as_str().unwrap_or_default().to_lowercase();
            let users: Vec<Value> = state["known_users"]
                .as_array()
                .cloned()
                .unwrap_or_else(|| vec![json!("ada"), json!("grace"), json!("tester")])
                .into_iter()
                .filter(|u| u.as_str().is_some_and(|u| u.to_lowercase().contains(&q)))
                .map(|u| json!({ "login": u }))
                .collect();
            json!({ "repository": { "assignableUsers": { "nodes": users } } })
        }
        "PullRequestBranchAccess" => {
            let pr = pull(&state, number).map(|p| {
                json!({
                    "maintainerCanModify": p["maintainer_can_modify"].as_bool().unwrap_or(true),
                    "headRepository": { "viewerPermission":
                        state["viewer_permission"].as_str().unwrap_or("WRITE") },
                })
            });
            json!({ "repository": { "pullRequest": pr } })
        }
        "PullRequestActionState" => {
            let pr = pull(&state, number).map(|p| {
                json!({
                    "id": format!("PR_{number}"),
                    "headRefOid": p["head"]["sha"],
                    "isMergeQueueEnabled": state["merge_queue"] == true,
                    "mergeStateStatus": p["merge_state_status"].as_str().unwrap_or("CLEAN"),
                })
            });
            json!({ "repository": { "pullRequest": pr } })
        }
        "ReviewThreads" => {
            let after: usize = vars["after"]
                .as_str()
                .and_then(|a| a.parse().ok())
                .unwrap_or(0);
            let Some(p) = pull(&state, number) else {
                return json!({ "data": { "repository": { "pullRequest": null } } });
            };
            let all = p["review_threads"].as_array().cloned().unwrap_or_default();
            let page: Vec<Value> = all
                .iter()
                .skip(after)
                .take(100)
                .map(|t| {
                    let comments = t["comments"].as_array().cloned().unwrap_or_default();
                    let more = comments.len() > 10;
                    let mut t = t.clone();
                    t["comments"] = json!({
                        "pageInfo": { "hasNextPage": more, "endCursor": if more { json!("10") } else { Value::Null } },
                        "nodes": comments.into_iter().take(10).collect::<Vec<_>>(),
                    });
                    t
                })
                .collect();
            let more = all.len() > after + 100;
            json!({ "repository": { "pullRequest": { "reviewThreads": {
                "pageInfo": { "hasNextPage": more, "endCursor": (after + 100).to_string() },
                "nodes": page,
            } } } })
        }
        "ReviewThreadComments" => {
            let id = vars["threadId"].as_str().unwrap_or_default();
            let after: usize = vars["after"]
                .as_str()
                .and_then(|a| a.parse().ok())
                .unwrap_or(0);
            let comments = thread_mut(&mut state, id)
                .map(|t| t["comments"].as_array().cloned().unwrap_or_default())
                .unwrap_or_default();
            let more = comments.len() > after + 100;
            json!({ "node": { "comments": {
                "pageInfo": { "hasNextPage": more, "endCursor": (after + 100).to_string() },
                "nodes": comments.into_iter().skip(after).take(100).collect::<Vec<_>>(),
            } } })
        }
        "ReviewThreadOwner" => {
            let id = vars["threadId"].as_str().unwrap_or_default();
            let owner = state["pulls"].as_array().into_iter().flatten().find(|p| {
                p["review_threads"]
                    .as_array()
                    .is_some_and(|t| t.iter().any(|t| t["id"] == id))
            });
            json!({ "node": owner.map(|p| json!({ "pullRequest": {
                "number": p["number"], "repository": { "nameWithOwner": repo_of(p) }
            } })) })
        }
        "AddReviewThreadReply" => {
            let id = vars["threadId"].as_str().unwrap_or_default().to_owned();
            if let Some(t) = thread_mut(&mut state, id.as_str()) {
                let mut list = t["comments"].as_array().cloned().unwrap_or_default();
                list.push(json!({
                    "author": { "login": "tester" }, "body": vars["body"],
                    "createdAt": "2026-12-10T00:00:00Z"
                }));
                t["comments"] = Value::Array(list);
            }
            save(&state);
            json!({ "addPullRequestReviewThreadReply": { "comment": { "id": "C1" } } })
        }
        "ResolveReviewThread" | "UnresolveReviewThread" => {
            let id = vars["threadId"].as_str().unwrap_or_default().to_owned();
            let resolved = op == "ResolveReviewThread";
            if let Some(t) = thread_mut(&mut state, id.as_str()) {
                t["isResolved"] = json!(resolved);
            }
            save(&state);
            json!({ "thread": { "isResolved": resolved } })
        }
        "MarkPullRequestReadyForReview" | "ConvertPullRequestToDraft" => {
            let n = vars["pullRequestId"]
                .as_str()
                .and_then(|i| i.strip_prefix("PR_"))
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            if let Some(p) = pull_mut(&mut state, n) {
                p["draft"] = json!(op == "ConvertPullRequestToDraft");
            }
            save(&state);
            json!({ "pullRequest": { "id": vars["pullRequestId"] } })
        }
        "MergePullRequest" | "EnablePullRequestAutoMerge" => {
            let input = &vars["input"];
            let n: u64 = input["pullRequestId"]
                .as_str()
                .and_then(|i| i.strip_prefix("PR_"))
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            let head = pull(&state, n)
                .map(|p| p["head"]["sha"].as_str().unwrap_or("abc123").to_owned())
                .unwrap_or_default();
            if let Some(expected) = input["expectedHeadOid"].as_str()
                && expected != head
            {
                graphql_error("Head branch was modified. Review the changes and try again.");
            }
            let merging = op == "MergePullRequest";
            let mut log = state[if merging { "merges" } else { "auto_merges" }]
                .as_array()
                .cloned()
                .unwrap_or_default();
            log.push(json!({ "number": n, "input": input }));
            state[if merging { "merges" } else { "auto_merges" }] = Value::Array(log);
            if let Some(p) = pull_mut(&mut state, n) {
                if merging {
                    p["state"] = json!("closed");
                    p["merged_at"] = json!("2026-12-10T00:00:00Z");
                } else {
                    p["auto_merge"] = json!({ "merge_method": input["mergeMethod"] });
                }
            }
            save(&state);
            let key = if merging {
                "mergePullRequest"
            } else {
                "enablePullRequestAutoMerge"
            };
            json!({ key: { "pullRequest": { "number": n } } })
        }
        "PullRequestFilesViewed" => {
            let files = pull(&state, number)
                .map(|p| {
                    let marks = p["viewed_files"].clone();
                    let names: Vec<String> = p["files"]
                        .as_array()
                        .map(|f| {
                            f.iter()
                                .filter_map(|f| f["filename"].as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_else(|| vec!["src/lib.rs".to_owned()]);
                    names
                        .into_iter()
                        .map(|n| {
                            let state = marks[n.as_str()].as_str().unwrap_or("UNVIEWED").to_owned();
                            json!({ "path": n, "viewerViewedState": state })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            json!({ "repository": { "pullRequest": { "files": {
                "pageInfo": { "hasNextPage": false, "endCursor": null },
                "nodes": files,
            } } } })
        }
        "SetFileViewed" => {
            let n = vars["pullRequestId"]
                .as_str()
                .and_then(|i| i.strip_prefix("PR_"))
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            let path = vars["path"].as_str().unwrap_or_default().to_owned();
            let viewed = vars["viewed"].as_bool().unwrap_or(true);
            if let Some(p) = pull_mut(&mut state, n) {
                if !p["viewed_files"].is_object() {
                    p["viewed_files"] = json!({});
                }
                p["viewed_files"][path.as_str()] =
                    json!(if viewed { "VIEWED" } else { "UNVIEWED" });
            }
            save(&state);
            json!({ "markFileAsViewed": { "clientMutationId": null } })
        }
        "UpdatePullRequestBranch" => {
            let n: u64 = vars["pullRequestId"]
                .as_str()
                .and_then(|i| i.strip_prefix("PR_"))
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            let mut log = state["branch_updates"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            log.push(json!({ "number": n, "method": vars["updateMethod"], "expected": vars["expectedHeadOid"] }));
            state["branch_updates"] = Value::Array(log);
            if let Some(p) = pull_mut(&mut state, n) {
                p["behind_by"] = json!(0);
            }
            save(&state);
            json!({ "updatePullRequestBranch": { "pullRequest": { "id": vars["pullRequestId"] } } })
        }
        "DisablePullRequestAutoMerge" => {
            let n: u64 = vars["pullRequestId"]
                .as_str()
                .and_then(|i| i.strip_prefix("PR_"))
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            if let Some(p) = pull_mut(&mut state, n) {
                p["auto_merge"] = Value::Null;
            }
            save(&state);
            json!({ "disablePullRequestAutoMerge": { "pullRequest": { "id": vars["pullRequestId"] } } })
        }
        "RevertPullRequest" => {
            let n: u64 = vars["pullRequestId"]
                .as_str()
                .and_then(|i| i.strip_prefix("PR_"))
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            let mut reverts = state["reverts"].as_array().cloned().unwrap_or_default();
            reverts.push(json!(n));
            state["reverts"] = Value::Array(reverts);
            save(&state);
            json!({ "revertPullRequest": { "revertPullRequest": { "id": "PR_revert" } } })
        }
        "ReviewReactions" => {
            let id = vars["id"].as_str().unwrap_or_default();
            json!({ "node": { "reactions": { "nodes": state["review_reactions"][id].clone() } } })
        }
        "AddReaction" | "RemoveReaction" if vars["subjectId"].is_string() => {
            react_on_issue(&mut state, vars, op == "AddReaction");
            save(&state);
            json!({ "reaction": { "content": vars["content"] } })
        }
        "AddReaction" | "RemoveReaction" => {
            let id = vars["id"].as_str().unwrap_or_default().to_owned();
            let content = vars["content"].clone();
            let mut list = state["review_reactions"][&id]
                .as_array()
                .cloned()
                .unwrap_or_default();
            list.retain(|r| r["content"] != content);
            if op == "AddReaction" {
                list.push(json!({ "content": content, "user": { "login": "tester" } }));
            }
            state["review_reactions"][&id] = Value::Array(list);
            save(&state);
            json!({ "reaction": { "content": content } })
        }
        op if op.starts_with("Issue") || op == "SetIssueStatus" => {
            let answer = issue_graphql(op, vars, &mut state);
            save(&state);
            answer
        }
        _ => graphql_error(&format!("The fake gh does not know the operation {op}.")),
    };
    json!({ "data": data })
}

/// The `search` answer for a listing query.
fn search(state: &Value, vars: &Value) -> Value {
    let q = vars["q"].as_str().unwrap_or_default();
    let mut open = None;
    let mut merged = None;
    let (mut author, mut reviewer) = (None, None);
    let (mut labels, mut not_labels): (Vec<String>, Vec<String>) = (vec![], vec![]);
    let (mut draft, mut review, mut status): (Option<bool>, Option<String>, Option<String>) =
        (None, None, None);
    // A quoted phrase runs to the next unescaped quote.
    let phrase_start = q.char_indices().find_map(|(i, c)| {
        (c == '"' && (i == 0 || q[..i].ends_with(char::is_whitespace))).then_some(i)
    });
    let phrase = phrase_start.map(|start| {
        let tail = &q[start + 1..];
        let bytes = tail.as_bytes();
        let mut end = 0;
        while end < bytes.len() && !(bytes[end] == b'"' && (end == 0 || bytes[end - 1] != b'\\')) {
            end += 1;
        }
        tail[..end].replace("\\\"", "\"").replace("\\\\", "\\")
    });
    for word in q.split_whitespace() {
        match word {
            "is:open" => open = Some(true),
            "is:closed" => open = Some(false),
            "is:merged" => merged = Some(true),
            "is:unmerged" => merged = Some(false),
            w if w.starts_with("author:") => author = Some(w[7..].to_owned()),
            w if w.starts_with("review-requested:") => reviewer = Some(w[17..].to_owned()),
            w if w.starts_with("label:") => labels.push(w[6..].replace('"', "")),
            w if w.starts_with("-label:") => not_labels.push(w[7..].replace('"', "")),
            w if w.starts_with("draft:") => draft = Some(&w[6..] == "true"),
            w if w.starts_with("review:") => review = Some(w[7..].to_owned()),
            w if w.starts_with("status:") => status = Some(w[7..].to_owned()),
            _ => {}
        }
    }
    let mut hits: Vec<Value> = state["pulls"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| {
            let is_merged = p["merged_at"].is_string();
            let is_open = p["state"] == "open";
            open.is_none_or(|o| o == is_open)
                && merged.is_none_or(|m| m == is_merged)
                && author.as_ref().is_none_or(|a| {
                    p["user"]["login"]
                        .as_str()
                        .is_some_and(|l| l.trim_matches('"') == a.trim_matches('"'))
                })
                && draft.is_none_or(|d| p["draft"].as_bool().unwrap_or(false) == d)
                && review.as_ref().is_none_or(|r| {
                    let want = match r.as_str() {
                        "changes_requested" => "CHANGES_REQUESTED",
                        "required" => "REVIEW_REQUIRED",
                        "none" => "",
                        _ => "APPROVED",
                    };
                    p["review_decision"].as_str().unwrap_or("") == want
                })
                && status.as_ref().is_none_or(|st| {
                    let want = if st == "success" {
                        "SUCCESS"
                    } else {
                        "FAILURE"
                    };
                    p["rollup"].as_str() == Some(want)
                })
                && labels.iter().all(|group| {
                    group.split(',').any(|name| {
                        p["labels"].as_array().is_some_and(|l| {
                            l.iter().any(|x| {
                                x["name"]
                                    .as_str()
                                    .is_some_and(|n| n.eq_ignore_ascii_case(name.trim_matches('"')))
                            })
                        })
                    })
                })
                && !not_labels.iter().any(|name| {
                    p["labels"].as_array().is_some_and(|l| {
                        l.iter().any(|x| {
                            x["name"]
                                .as_str()
                                .is_some_and(|n| n.eq_ignore_ascii_case(name))
                        })
                    })
                })
                && reviewer.as_ref().is_none_or(|r| {
                    p["requested_reviewers"]
                        .as_array()
                        .is_some_and(|l| l.iter().any(|x| x["login"].as_str() == Some(r)))
                })
                && phrase.as_ref().is_none_or(|ph| {
                    p["title"]
                        .as_str()
                        .is_some_and(|t| t.to_lowercase().contains(&ph.to_lowercase()))
                })
        })
        .collect();
    hits.sort_by(|a, b| {
        let key = |p: &Value| {
            (
                p["updated_at"].as_str().unwrap_or("").to_owned(),
                p["number"].as_u64().unwrap_or(0),
            )
        };
        key(b).cmp(&key(a))
    });
    let after: usize = vars["after"]
        .as_str()
        .and_then(|a| a.parse().ok())
        .unwrap_or(0);
    let first = vars["first"].as_u64().unwrap_or(30) as usize;
    let total = hits.len();
    let nodes: Vec<Value> = hits
        .into_iter()
        .skip(after)
        .take(first)
        .map(|p| {
            let state = if p["merged_at"].is_string() {
                "MERGED"
            } else if p["state"] == "closed" {
                "CLOSED"
            } else {
                "OPEN"
            };
            json!({
                "number": p["number"], "title": p["title"], "url": p["html_url"],
                "author": { "login": p["user"]["login"], "name": p["user"]["name"], "__typename": if p["user"]["type"] == "Bot" { "Bot" } else { "User" } },
                "headRefName": p["head"]["ref"],
                "baseRefName": p["base"]["ref"], "state": state,
                "isDraft": p["draft"].as_bool().unwrap_or(false),
                "reviewDecision": p["review_decision"],
                "updatedAt": p["updated_at"].as_str().unwrap_or("2026-01-01T00:00:00Z"),
                "createdAt": p["created_at"].as_str().unwrap_or("2026-01-01T00:00:00Z"),
                "additions": p["additions"].as_u64().unwrap_or(10),
                "deletions": p["deletions"].as_u64().unwrap_or(3),
                "mergeable": match p["mergeable_state"].as_str() {
                    Some("dirty") => "CONFLICTING",
                    _ if p["mergeable"] == false => "CONFLICTING",
                    _ => "MERGEABLE",
                },
                "labels": { "nodes": p["labels"].as_array().cloned().unwrap_or_default() },
                "reviewRequests": { "nodes": p["requested_reviewers"].as_array().into_iter().flatten().map(|r| json!({ "requestedReviewer": { "__typename": if r["team"].is_string() { "Team" } else { "User" }, "login": r["login"] } })).collect::<Vec<_>>() },
                "latestReviews": { "nodes": p["latest_reviews"].as_array().cloned().unwrap_or_default() },
                "commits": { "nodes": [{ "commit": { "statusCheckRollup": p["rollup"].as_str().map(|s| json!({ "state": s })) } }] },
            })
        })
        .collect();
    let more = total > after + first;
    json!({ "search": {
        "issueCount": total,
        "pageInfo": { "hasNextPage": more, "endCursor": (after + first).to_string() },
        "nodes": nodes,
    } })
}

// ---------------------------------------------------------------------------------------------
// Issues
// ---------------------------------------------------------------------------------------------

fn issue_index(state: &Value, repo: &str, number: u64) -> Option<usize> {
    state["issues"]
        .as_array()?
        .iter()
        .position(|i| i["repo"] == repo && i["number"] == number)
}

fn actor(login: &str) -> Value {
    json!({ "login": login, "name": login.to_uppercase(), "avatarUrl": format!("https://avatars.example/{login}") })
}

fn issue_row(i: &Value, status: Option<&Value>) -> Value {
    let repo = i["repo"].as_str().unwrap_or("o/r");
    let number = i["number"].as_u64().unwrap_or(0);
    let author = i["author"].as_str().unwrap_or("tester");
    let mut row = json!({
        "__typename": "Issue",
        "number": number,
        "title": i["title"],
        "url": format!("https://github.com/{repo}/issues/{number}"),
        "state": i["state"].as_str().unwrap_or("OPEN"),
        "stateReason": i["state_reason"],
        "createdAt": i["created_at"].as_str().unwrap_or("2026-12-01T10:00:00Z"),
        "updatedAt": i["updated_at"].as_str().unwrap_or("2026-12-01T10:00:00Z"),
        "closedAt": i["closed_at"],
        "author": actor(author),
        "assignees": { "nodes": i["assignees"].as_array().cloned().unwrap_or_default().iter()
            .filter_map(Value::as_str).map(actor).collect::<Vec<_>>() },
        "labels": { "nodes": i["labels"].as_array().cloned().unwrap_or_default().iter()
            .filter_map(Value::as_str).map(|n| json!({ "name": n, "color": "d73a4a" })).collect::<Vec<_>>() },
        "comments": { "totalCount": i["comments"].as_array().map_or(0, Vec::len) },
    });
    if let Some(status) = status {
        row["status"] = status.clone();
    }
    row
}

fn planning_status(state: &Value, issue: &Value) -> Option<Value> {
    let statuses = state["planning_statuses"].as_array()?;
    let name = issue["status"].as_str();
    statuses
        .iter()
        .find(|s| Some(s["name"].as_str().unwrap_or_default()) == name)
        .or_else(|| {
            statuses
                .iter()
                .find(|s| (s["category"]["state"] == "CLOSED") == (issue["state"] == "CLOSED"))
        })
        .cloned()
}

/// Splits a search query into words, keeping a quoted phrase (and a `key:"phrase"`) whole.
fn issue_terms(q: &str) -> Vec<String> {
    let mut out = vec![];
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = q.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if quoted => {
                if let Some(n) = chars.next() {
                    current.push(n);
                }
            }
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn issue_search(state: &Value, vars: &Value, with_status: bool) -> Value {
    let terms = issue_terms(vars["q"].as_str().unwrap_or_default());
    let (mut repo, mut open, mut sort) = (String::new(), None, "updated".to_owned());
    let (mut labels, mut assignee, mut author, mut mentions) = (vec![], None, None, None);
    let mut words = vec![];
    for t in &terms {
        if let Some(v) = t.strip_prefix("repo:") {
            repo = v.to_owned();
        } else if let Some(v) = t.strip_prefix("is:") {
            if v == "open" {
                open = Some(true);
            } else if v == "closed" {
                open = Some(false);
            }
        } else if let Some(v) = t.strip_prefix("label:") {
            labels.push(v.to_owned());
        } else if let Some(v) = t.strip_prefix("assignee:") {
            assignee = Some(v.to_owned());
        } else if let Some(v) = t.strip_prefix("author:") {
            author = Some(v.to_owned());
        } else if let Some(v) = t.strip_prefix("mentions:") {
            mentions = Some(v.to_owned());
        } else if let Some(v) = t.strip_prefix("sort:") {
            sort = v.trim_end_matches("-desc").to_owned();
        } else if t != "is:issue" {
            words.push(t.to_lowercase());
        }
    }
    let mut found: Vec<Value> = state["issues"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| i["repo"] == repo.as_str())
        .filter(|i| open.is_none_or(|o| (i["state"] != "CLOSED") == o))
        .filter(|i| {
            labels.iter().all(|l| {
                i["labels"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|x| x == l.as_str()))
            })
        })
        .filter(|i| {
            assignee.as_ref().is_none_or(|a| {
                i["assignees"]
                    .as_array()
                    .is_some_and(|l| l.iter().any(|x| x == a.as_str()))
            })
        })
        .filter(|i| author.as_ref().is_none_or(|a| i["author"] == a.as_str()))
        .filter(|i| {
            mentions.as_ref().is_none_or(|m| {
                i["body"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(&format!("@{m}"))
            })
        })
        .filter(|i| {
            let hay = format!(
                "{} {}",
                i["title"].as_str().unwrap_or_default(),
                i["body"].as_str().unwrap_or_default()
            )
            .to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .collect();
    let field = if sort == "created" {
        "created_at"
    } else {
        "updated_at"
    };
    found.sort_by(|a, b| {
        b[field]
            .as_str()
            .unwrap_or_default()
            .cmp(a[field].as_str().unwrap_or_default())
    });
    let rows = vars["rows"].as_u64().unwrap_or(50) as usize;
    let after: usize = vars["cursor"]
        .as_str()
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let page: Vec<Value> = found
        .iter()
        .skip(after)
        .take(rows)
        .map(|i| {
            issue_row(
                i,
                with_status
                    .then(|| planning_status(state, i))
                    .flatten()
                    .as_ref(),
            )
        })
        .collect();
    let more = found.len() > after + rows;
    json!({ "search": {
        "pageInfo": { "hasNextPage": more, "endCursor": more.then(|| (after + rows).to_string()) },
        "nodes": page,
    } })
}

const REACTION_NAMES: [(&str, &str); 8] = [
    ("+1", "THUMBS_UP"),
    ("-1", "THUMBS_DOWN"),
    ("laugh", "LAUGH"),
    ("hooray", "HOORAY"),
    ("confused", "CONFUSED"),
    ("heart", "HEART"),
    ("rocket", "ROCKET"),
    ("eyes", "EYES"),
];

/// GitHub's `reactionGroups` of a subject whose `reactions` map REST names to logins.
fn reaction_groups(subject: &Value) -> Value {
    Value::Array(
        REACTION_NAMES
            .iter()
            .map(|(rest, graphql)| {
                let users = subject["reactions"][*rest]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                json!({
                    "content": graphql,
                    "viewerHasReacted": users.iter().any(|u| u == "tester"),
                    "reactors": {
                        "totalCount": users.len(),
                        "nodes": users.iter().map(|u| json!({ "__typename": "User", "login": u })).collect::<Vec<_>>(),
                    },
                })
            })
            .collect(),
    )
}

/// `addReaction` / `removeReaction` on an issue (`I_<repo>_<n>`) or one of its comments.
fn react_on_issue(state: &mut Value, vars: &Value, add: bool) {
    let subject = vars["subjectId"].as_str().unwrap_or_default().to_owned();
    let rest = REACTION_NAMES
        .iter()
        .find(|(_, g)| *g == vars["content"].as_str().unwrap_or_default())
        .map(|(r, _)| *r)
        .unwrap_or("eyes");
    let Some(issues) = state["issues"].as_array_mut() else {
        return;
    };
    for issue in issues.iter_mut() {
        let id = format!(
            "I_{}_{}",
            issue["repo"].as_str().unwrap_or_default(),
            issue["number"]
        );
        let target = if id == subject {
            Some(&mut *issue)
        } else {
            issue["comments"]
                .as_array_mut()
                .and_then(|l| l.iter_mut().find(|c| c["id"] == subject.as_str()))
        };
        if let Some(t) = target {
            let mut users = t["reactions"][rest].as_array().cloned().unwrap_or_default();
            users.retain(|u| u != "tester");
            if add {
                users.push(json!("tester"));
            }
            t["reactions"][rest] = Value::Array(users);
            return;
        }
    }
}

fn issue_comment_node(repo: &str, number: u64, c: &Value) -> Value {
    json!({
        "reactionGroups": reaction_groups(c),
        "id": c["id"],
        "author": c["author"].as_str().map(actor),
        "body": c["body"],
        "createdAt": c["created_at"],
        "url": format!("https://github.com/{repo}/issues/{number}#issuecomment-{}", c["id"].as_str().unwrap_or("")),
    })
}

fn issue_graphql(op: &str, vars: &Value, state: &mut Value) -> Value {
    let owner = vars["owner"].as_str().unwrap_or("o");
    let name = vars["name"].as_str().unwrap_or("r");
    let repo = format!("{owner}/{name}");
    let number = vars["number"].as_u64().unwrap_or(0);
    let has_statuses = state["planning_statuses"].is_array();
    let refuse_statuses =
        || -> ! { graphql_error("Field 'planningStatuses' doesn't exist on type 'Repository'") };
    let at = issue_index(state, &repo, number);
    let issue = at.map(|i| state["issues"][i].clone());
    match op {
        "IssueViewer" => json!({ "viewer": { "login": "tester" } }),
        "IssueSearch" => issue_search(state, vars, false),
        "IssueSearchWithStatus" => {
            if !has_statuses {
                refuse_statuses();
            }
            issue_search(state, vars, true)
        }
        "IssueDetail" | "IssueDetailWithStatus" => {
            if op == "IssueDetailWithStatus" && !has_statuses {
                refuse_statuses();
            }
            let Some(i) = issue else {
                return json!({ "viewer": { "login": "tester" }, "repository": { "issue": null } });
            };
            let status = (op == "IssueDetailWithStatus")
                .then(|| planning_status(state, &i))
                .flatten();
            let mut node = issue_row(&i, status.as_ref());
            node["body"] = i["body"].clone();
            node["reactionGroups"] = reaction_groups(&i);
            node["viewerCanUpdate"] = json!(state["viewer_can_update"] != false);
            node["viewerCanClose"] = json!(true);
            node["viewerCanReopen"] = json!(true);
            if op == "IssueDetailWithStatus" {
                node["viewerCanSetStatus"] = json!(true);
            }
            let comments: Vec<Value> = i["comments"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|c| issue_comment_node(&repo, number, c))
                .collect();
            node["comments"] = json!({
                "totalCount": comments.len(),
                "pageInfo": { "hasPreviousPage": false, "startCursor": null },
                "nodes": comments,
            });
            node["assignees"]["pageInfo"] = json!({ "hasNextPage": false, "endCursor": null });
            node["labels"]["pageInfo"] = json!({ "hasNextPage": false, "endCursor": null });
            node["closedByPullRequestsReferences"] = json!({
                "pageInfo": { "hasNextPage": false, "endCursor": null },
                "nodes": i["closing_prs"].as_array().cloned().unwrap_or_default(),
            });
            node["timelineItems"] =
                json!({ "nodes": i["events"].as_array().cloned().unwrap_or_default() });
            let mut repository = json!({
                "viewerPermission": state["viewer_permission"].as_str().unwrap_or("WRITE"),
                "issue": node,
            });
            if op == "IssueDetailWithStatus" {
                repository["planningStatuses"] = json!({ "nodes": state["planning_statuses"] });
            }
            json!({ "viewer": { "login": "tester" }, "repository": repository })
        }
        "IssueComments" => {
            let Some(i) = issue else {
                return json!({ "viewer": { "login": "tester" }, "repository": { "issue": null } });
            };
            let all: Vec<Value> = i["comments"].as_array().cloned().unwrap_or_default();
            // The cursor is how many of the newest comments were already read.
            let read: usize = vars["cursor"]
                .as_str()
                .and_then(|c| c.parse().ok())
                .unwrap_or(0);
            let end = all.len().saturating_sub(read);
            let start = end.saturating_sub(100);
            let nodes: Vec<Value> = all[start..end]
                .iter()
                .map(|c| issue_comment_node(&repo, number, c))
                .collect();
            json!({ "viewer": { "login": "tester" }, "repository": { "issue": { "comments": {
                "pageInfo": { "hasPreviousPage": start > 0, "startCursor": start.to_string() },
                "nodes": nodes,
            } } } })
        }
        "IssueLinkMetadata" => json!({ "repository": { "issue": issue.map(|i| json!({
            "number": i["number"], "title": i["title"],
            "url": format!("https://github.com/{repo}/issues/{number}"),
        })) } }),
        "IssueCommentScope" => {
            let id = vars["commentId"].as_str().unwrap_or_default();
            let found = state["issues"].as_array().and_then(|l| {
                l.iter()
                    .find(|i| {
                        i["comments"]
                            .as_array()
                            .is_some_and(|c| c.iter().any(|c| c["id"] == id))
                    })
                    .cloned()
            });
            json!({ "node": found.map(|i| json!({
                "__typename": "IssueComment",
                "issue": { "number": i["number"], "repository": { "nameWithOwner": i["repo"] } },
            })) })
        }
        "IssueNodeId" => json!({ "repository": { "issue": issue.map(|i| json!({
            "id": format!("I_{repo}_{number}"), "state": i["state"].as_str().unwrap_or("OPEN"),
            "stateReason": i["state_reason"],
        })) } }),
        "IssueCandidates" => {
            let labels: Vec<Value> = state["repo_labels"]
                .as_array()
                .cloned()
                .unwrap_or_else(|| vec![json!("bug"), json!("docs")])
                .iter()
                .filter_map(Value::as_str)
                .map(|l| json!({ "name": l, "color": "d73a4a", "description": format!("The {l} label") }))
                .collect();
            let users: Vec<Value> = state["known_users"]
                .as_array()
                .cloned()
                .unwrap_or_else(|| vec![json!("ada"), json!("grace"), json!("tester")])
                .iter()
                .filter_map(Value::as_str)
                .map(actor)
                .collect();
            json!({ "repository": {
                "labels": { "pageInfo": { "hasNextPage": false }, "nodes": labels },
                "assignableUsers": { "pageInfo": { "hasNextPage": false }, "nodes": users },
            } })
        }
        "IssueCollections" => json!({ "repository": { "issue": {} } }),
        "IssueStatuses" => {
            if !has_statuses {
                refuse_statuses();
            }
            let status = issue.as_ref().and_then(|i| planning_status(state, i));
            json!({ "repository": {
                "planningStatuses": { "nodes": state["planning_statuses"] },
                "issue": { "viewerCanSetStatus": true, "status": status },
            } })
        }
        "SetIssueStatus" => {
            let id = vars["issueId"].as_str().unwrap_or_default().to_owned();
            let status_id = vars["statusId"].clone();
            let status = state["planning_statuses"]
                .as_array()
                .and_then(|l| l.iter().find(|s| s["id"] == status_id).cloned());
            if let (Some(status), Some(n)) = (
                status,
                id.rsplit('_').next().and_then(|n| n.parse::<u64>().ok()),
            ) {
                let repo = id
                    .trim_start_matches("I_")
                    .rsplit_once('_')
                    .map(|(r, _)| r.to_owned())
                    .unwrap_or_default();
                if let Some(at) = issue_index(state, &repo, n) {
                    let closed = status["category"]["state"] == "CLOSED";
                    state["issues"][at]["status"] = status["name"].clone();
                    state["issues"][at]["state"] = json!(if closed { "CLOSED" } else { "OPEN" });
                }
            }
            json!({ "setIssueStatus": { "clientMutationId": null } })
        }
        other => graphql_error(&format!("The fake gh does not know the operation {other}.")),
    }
}

/// The REST endpoints of issues: create, comment and update. `None` leaves the path to the
/// pull request handlers (issue numbers and pull request numbers share their paths on GitHub).
fn issue_rest(call: &Call, state: &Value) -> Option<Value> {
    let path = call.path.as_str();
    let rest = path.strip_prefix("repos/")?;
    let mut parts = rest.split('/');
    let (owner, name, kind) = (parts.next()?, parts.next()?, parts.next()?);
    if kind != "issues" {
        return None;
    }
    let repo = format!("{owner}/{name}");
    let number: Option<u64> = parts.next().and_then(|n| n.parse().ok());
    let tail = parts.next();
    let mut state = state.clone();
    let now = "2026-12-02T12:00:00Z";
    match (call.method.as_str(), number, tail) {
        ("POST", None, None) => {
            let list = state["issues"].as_array().cloned().unwrap_or_default();
            let next = list
                .iter()
                .filter(|i| i["repo"] == repo.as_str())
                .filter_map(|i| i["number"].as_u64())
                .max()
                .unwrap_or(0)
                + 1;
            let issue = json!({
                "repo": repo, "number": next, "title": call.body["title"], "body": call.body["body"],
                "state": "OPEN", "created_at": now, "updated_at": now, "author": "tester",
                "assignees": call.body["assignees"], "labels": call.body["labels"],
                "comments": [], "events": [], "closing_prs": [],
            });
            let mut list = list;
            list.push(issue);
            state["issues"] = Value::Array(list);
            save(&state);
            Some(
                json!({ "number": next, "html_url": format!("https://github.com/{repo}/issues/{next}") }),
            )
        }
        ("POST", Some(n), Some("comments")) => {
            let at = issue_index(&state, &repo, n)?;
            let count = state["issues"][at]["comments"]
                .as_array()
                .map_or(0, Vec::len);
            let comment = json!({
                "id": format!("IC_{}", count + 1), "author": "tester",
                "body": call.body["body"], "created_at": now,
            });
            let mut comments = state["issues"][at]["comments"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            comments.push(comment.clone());
            state["issues"][at]["comments"] = Value::Array(comments);
            state["issues"][at]["updated_at"] = json!(now);
            save(&state);
            Some(comment)
        }
        ("PATCH", Some(n), None) => {
            let at = issue_index(&state, &repo, n)?;
            let triage = state["no_triage"] != true;
            let issue = &mut state["issues"][at];
            for (field, key) in [("title", "title"), ("body", "body")] {
                if call.body.get(field).is_some() {
                    issue[key] = call.body[field].clone();
                }
            }
            if triage {
                for field in ["labels", "assignees"] {
                    if call.body.get(field).is_some() {
                        issue[field] = call.body[field].clone();
                    }
                }
            }
            if let Some(s) = call.body["state"].as_str() {
                issue["state"] = json!(s.to_uppercase());
                issue["state_reason"] = call.body["state_reason"]
                    .as_str()
                    .map_or(Value::Null, |r| json!(r.to_uppercase()));
                issue["status"] = Value::Null;
                issue["closed_at"] = if s == "closed" {
                    json!(now)
                } else {
                    Value::Null
                };
            }
            issue["updated_at"] = json!(now);
            let answer = json!({
                "number": n,
                "labels": issue["labels"].as_array().cloned().unwrap_or_default().iter()
                    .map(|l| json!({ "name": l })).collect::<Vec<_>>(),
                "assignees": issue["assignees"].as_array().cloned().unwrap_or_default().iter()
                    .map(|l| json!({ "login": l })).collect::<Vec<_>>(),
            });
            save(&state);
            Some(answer)
        }
        _ => None,
    }
}
