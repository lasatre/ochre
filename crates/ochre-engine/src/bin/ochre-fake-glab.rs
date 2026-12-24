//! A stand-in for the GitLab CLI in tests and headless checks (`OCHRE_GLAB_BIN`): signed in as
//! `tester`, with the state in `OCHRE_FAKE_GLAB_STATE` (a JSON file; default
//! `.git/ochre-fake-glab.json`). It answers `glab auth status` and the `glab api` REST routes
//! Ochre's merge request and issue code calls, with GitLab's JSON shapes.
//!
//! State keys (all optional): `user`, `signed_out`, `hosts` (hosts it is signed in to; empty
//! means every host), `projects` (path to `{ id, default_branch, access_level, labels, members,
//! squash_option }`), `merge_requests` (each with `project`, `iid`, `notes`, `discussions`,
//! `changes`, `commits`, `awards`, `approvals`, `reviewers`, `labels`, `head_pipeline`, ...),
//! `pipelines` (id to `{ jobs }`), `jobs` (id to `{ trace }`), `users`, `issues`. What it did is
//! appended to `log`.

use std::io::Read;

use serde_json::{Value, json};

fn state_path() -> std::path::PathBuf {
    std::env::var_os("OCHRE_FAKE_GLAB_STATE")
        .map(Into::into)
        .unwrap_or_else(|| {
            if std::path::Path::new(".git").is_dir() {
                std::path::PathBuf::from(".git/ochre-fake-glab.json")
            } else {
                std::env::temp_dir().join("ochre-fake-glab.json")
            }
        })
}

fn load() -> Value {
    ochre_engine::forge::fakes::load_state(&state_path()).unwrap_or_else(|| json!({}))
}

fn save(v: &Value) {
    ochre_engine::forge::fakes::save_state(&state_path(), v);
}

/// What glab prints for a refused request.
fn refuse(status: u16, message: &str) -> ! {
    println!("{}", json!({ "message": message }));
    eprintln!("glab: {message} (HTTP {status})");
    std::process::exit(1);
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
        } else if b[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct Call {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    body: Value,
}

impl Call {
    fn q(&self, k: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
    }
    fn b(&self, k: &str) -> Option<&Value> {
        Some(&self.body[k]).filter(|v| !v.is_null())
    }
}

fn parse(args: &[String]) -> Call {
    let (mut method, mut path, mut input) = (None, None, false);
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "-X" | "-H" | "--hostname" if i + 1 < args.len() => {
                if args[i] == "-X" {
                    method = Some(args[i + 1].clone());
                }
                i += 2;
            }
            "--input" => {
                input = true;
                i += 2;
            }
            a if a.starts_with('-') => i += 1,
            a => {
                path.get_or_insert_with(|| a.to_owned());
                i += 1;
            }
        }
    }
    let full = path.unwrap_or_default();
    let (p, q) = full
        .split_once('?')
        .map_or((full.clone(), String::new()), |(p, q)| {
            (p.to_owned(), q.to_owned())
        });
    let query = q
        .split('&')
        .filter(|kv| !kv.is_empty())
        .filter_map(|kv| {
            kv.split_once('=')
                .map(|(k, v)| (pct_decode(k), pct_decode(v)))
        })
        .collect();
    let body = if input {
        let mut text = String::new();
        let _ = std::io::stdin().read_to_string(&mut text);
        serde_json::from_str(&text).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    Call {
        method: method.unwrap_or_else(|| "GET".into()),
        path: p,
        query,
        body,
    }
}

fn paged(call: &Call, list: Vec<Value>) -> Value {
    let per: usize = call
        .q("per_page")
        .and_then(|p| p.parse().ok())
        .unwrap_or(20);
    let page: usize = call.q("page").and_then(|p| p.parse().ok()).unwrap_or(1);
    Value::Array(list.into_iter().skip((page - 1) * per).take(per).collect())
}

fn now() -> String {
    "2026-12-11T00:00:00Z".into()
}

fn project_of<'a>(state: &'a Value, path: &str) -> Option<&'a Value> {
    state["projects"].get(path)
}

/// The merge request JSON GitLab sends: what the state keeps, minus the fake's own lists.
fn mr_json(state: &Value, mr: &Value) -> Value {
    let mut v = mr.clone();
    let project = mr["project"].as_str().unwrap_or_default();
    let obj = v.as_object_mut().expect("object");
    for k in [
        "notes",
        "discussions",
        "changes",
        "commits",
        "awards",
        "approvals",
        "project",
    ] {
        obj.remove(k);
    }
    obj.entry("state").or_insert(json!("opened"));
    let project_id = project_of(state, project).map_or(json!(1), |p| p["id"].clone());
    obj.entry("project_id").or_insert(project_id.clone());
    obj.entry("source_project_id").or_insert(project_id);
    obj.entry("created_at").or_insert(json!(now()));
    obj.entry("updated_at").or_insert(json!(now()));
    obj.entry("web_url").or_insert(json!(format!(
        "https://gitlab.com/{project}/-/merge_requests/{}",
        mr["iid"]
    )));
    v
}

fn find_mr<'a>(state: &'a mut Value, project: &str, iid: u64) -> Option<&'a mut Value> {
    state["merge_requests"]
        .as_array_mut()?
        .iter_mut()
        .find(|m| m["project"] == project && m["iid"] == iid)
}

fn log(state: &mut Value, entry: Value) {
    if !state["log"].is_array() {
        state["log"] = json!([]);
    }
    state["log"].as_array_mut().expect("log").push(entry);
}

fn user_json(state: &Value, name: &str) -> Value {
    let id = state["users"]
        .as_array()
        .and_then(|u| u.iter().find(|u| u["username"] == name))
        .and_then(|u| u["id"].as_u64())
        .unwrap_or(1);
    json!({ "id": id, "username": name, "name": name })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let state = load();
    if args.first().map(String::as_str) == Some("auth") {
        let host = args
            .iter()
            .position(|a| a == "--hostname")
            .and_then(|i| args.get(i + 1))
            .cloned()
            .unwrap_or_default();
        let hosts: Vec<&str> = state["hosts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if host.is_empty() {
            // `glab auth status` with no host lists every one.
            let names: Vec<&str> = if hosts.is_empty() {
                vec!["gitlab.com"]
            } else {
                hosts.clone()
            };
            for name in names {
                if state["signed_out"] == true {
                    eprintln!("{name}\n  x {name}: API call failed: 401 Unauthorized");
                } else {
                    eprintln!(
                        "{name}\n  \u{2713} Logged in to {name} as fake-user (fake)\n  \u{2713} Token found: ********"
                    );
                }
            }
            return;
        }
        let known = hosts.is_empty() || hosts.iter().any(|h| h.eq_ignore_ascii_case(&host));
        if state["signed_out"] == true || !known {
            eprintln!("glab auth login: not signed in to {host}");
            std::process::exit(1);
        }
        return;
    }
    if args.first().map(String::as_str) != Some("api") {
        std::process::exit(1);
    }
    if state["signed_out"] == true {
        eprintln!("glab: 401 Unauthorized. Run glab auth login");
        std::process::exit(1);
    }
    let call = parse(&args);
    let out = route(&call, state);
    match out {
        Value::String(text) => print!("{text}"),
        other => println!("{other}"),
    }
}

fn route(call: &Call, mut state: Value) -> Value {
    let me = state["user"].as_str().unwrap_or("tester").to_owned();
    let (method, path) = (call.method.as_str(), call.path.as_str());
    if path == "user" {
        return user_json(&state, &me);
    }
    if path == "users" {
        let wanted = call.q("username").unwrap_or_default();
        let users: Vec<Value> = state["users"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|u| wanted.is_empty() || u["username"] == wanted)
            .collect();
        return Value::Array(users);
    }
    if path == "namespaces" {
        return paged(
            call,
            state["namespaces"].as_array().cloned().unwrap_or_default(),
        );
    }
    if let Some(ns) = path.strip_prefix("namespaces/") {
        let wanted = pct_decode(ns);
        return state["namespaces"]
            .as_array()
            .and_then(|l| l.iter().find(|n| n["full_path"] == wanted.as_str()))
            .cloned()
            .unwrap_or_else(|| refuse(404, "404 Namespace Not Found"));
    }
    if method == "POST" && path == "projects" {
        let name = call
            .b("name")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_owned();
        let ns_id = call.b("namespace_id").cloned().unwrap_or(Value::Null);
        let full = state["namespaces"]
            .as_array()
            .and_then(|l| l.iter().find(|n| n["id"] == ns_id))
            .and_then(|n| n["full_path"].as_str())
            .map_or(name.clone(), |p| format!("{p}/{name}"));
        let made = json!({
            "path_with_namespace": full, "web_url": format!("https://gitlab.com/{full}"),
            "ssh_url_to_repo": format!("git@gitlab.com:{full}.git"),
            "http_url_to_repo": format!("https://gitlab.com/{full}.git"),
            "visibility": call.b("visibility"),
        });
        if !state["created"].is_array() {
            state["created"] = json!([]);
        }
        if let Some(l) = state["created"].as_array_mut() {
            l.push(made.clone());
        }
        save(&state);
        return made;
    }
    let Some(rest) = path.strip_prefix("projects/") else {
        refuse(404, "404 Not Found");
    };
    let (proj, tail) = rest.split_once('/').unwrap_or((rest, ""));
    let proj = pct_decode(proj);
    if let Some(id) = proj.parse::<u64>().ok().filter(|_| tail.is_empty()) {
        let found = state["projects"]
            .as_object()
            .and_then(|m| m.iter().find(|(_, p)| p["id"] == id));
        return match found {
            Some((path, p)) => {
                json!({ "id": id, "path_with_namespace": path, "default_branch": p["default_branch"] })
            }
            None => refuse(404, "404 Project Not Found"),
        };
    }
    let Some(project) = project_of(&state, &proj).cloned() else {
        refuse(404, "404 Project Not Found");
    };
    let access = project["access_level"].as_u64().unwrap_or(40);
    if tail.is_empty() {
        return json!({
            "id": project["id"], "path_with_namespace": proj,
            "default_branch": project["default_branch"],
            "squash_option": project["squash_option"],
            "remove_source_branch_after_merge": project["remove_source_branch_after_merge"],
            "permissions": { "project_access": { "access_level": access } },
        });
    }
    if tail == "labels" {
        return paged(
            call,
            project["labels"].as_array().cloned().unwrap_or_default(),
        );
    }
    if let Some(name) = tail.strip_prefix("labels/") {
        let name = pct_decode(name);
        return project["labels"]
            .as_array()
            .and_then(|l| l.iter().find(|l| l["name"] == name.as_str()))
            .cloned()
            .unwrap_or_else(|| refuse(404, "404 Label Not Found"));
    }
    if tail == "users" {
        let search = call.q("search").unwrap_or_default().to_lowercase();
        let list: Vec<Value> = project["members"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|u| {
                u["username"]
                    .as_str()
                    .is_some_and(|n| n.to_lowercase().contains(&search))
            })
            .collect();
        return paged(call, list);
    }
    if let Some(id) = tail
        .strip_prefix("pipelines/")
        .and_then(|t| t.split('/').next())
    {
        let jobs = state["pipelines"][id]["jobs"].clone();
        return paged(call, jobs.as_array().cloned().unwrap_or_default());
    }
    if let Some(job) = tail.strip_prefix("jobs/") {
        let (id, action) = job.split_once('/').unwrap_or((job, ""));
        match action {
            "trace" => {
                return match state["jobs"][id]["trace"].as_str() {
                    Some(t) => Value::String(t.to_owned()),
                    None => refuse(404, "404 Not Found"),
                };
            }
            "retry" => {
                log(&mut state, json!({ "op": "retry", "job": id }));
                save(&state);
                return json!({ "id": id });
            }
            _ => {}
        }
    }
    if let Some(sub) = tail.strip_prefix("repository/") {
        return repository(call, state, &proj, sub);
    }
    if tail == "merge_requests" {
        return merge_requests(call, state, &proj, &me);
    }
    if let Some(sub) = tail.strip_prefix("merge_requests/") {
        let (iid, action) = sub.split_once('/').unwrap_or((sub, ""));
        let iid: u64 = iid.parse().unwrap_or(0);
        return merge_request(call, state, &proj, iid, action, method, &me, access);
    }
    if let Some(answer) = issues(call, &mut state, &proj, tail, &me) {
        return answer;
    }
    refuse(404, "404 Not Found")
}

fn repository(call: &Call, mut state: Value, proj: &str, sub: &str) -> Value {
    if sub == "branches" && call.method == "POST" {
        let branch = call.q("branch").unwrap_or_default().to_owned();
        log(
            &mut state,
            json!({ "op": "branch", "project": proj, "branch": branch, "ref": call.q("ref") }),
        );
        save(&state);
        return json!({ "name": branch });
    }
    if let Some(b) = sub.strip_prefix("branches/")
        && call.method == "DELETE"
    {
        {
            log(
                &mut state,
                json!({ "op": "delete-branch", "project": proj, "branch": pct_decode(b) }),
            );
            save(&state);
            return Value::Null;
        }
    }
    if let Some(c) = sub.strip_prefix("commits/") {
        let sha = c.split('/').next().unwrap_or_default().to_owned();
        if c.ends_with("/revert") {
            log(
                &mut state,
                json!({ "op": "revert", "project": proj, "sha": sha, "branch": call.b("branch") }),
            );
            save(&state);
            return json!({ "id": "rev0001" });
        }
    }
    refuse(404, "404 Not Found")
}

fn merge_requests(call: &Call, mut state: Value, proj: &str, me: &str) -> Value {
    if call.method == "POST" {
        let source = project_of(&state, proj).map(|p| p["id"].clone());
        let into = call.b("target_project_id").and_then(Value::as_u64);
        let into = state["projects"]
            .as_object()
            .and_then(|all| {
                all.iter()
                    .find(|(_, p)| into.is_some() && p["id"].as_u64() == into)
            })
            .map(|(path, _)| path.clone());
        let proj = into.as_deref().unwrap_or(proj);
        let iid = state["merge_requests"]
            .as_array()
            .map_or(0, |m| m.iter().filter(|m| m["project"] == proj).count())
            as u64
            + 1;
        let mr = json!({
            "project": proj, "iid": iid, "source_project_id": source,
            "title": call.b("title"), "description": call.b("description"),
            "source_branch": call.b("source_branch"), "target_branch": call.b("target_branch"),
            "state": "opened", "sha": "feed0001",
            "author": user_json(&state, me), "labels": [], "reviewers": [],
            "draft": call.b("title").and_then(Value::as_str).is_some_and(|t| t.to_lowercase().starts_with("draft:")),
        });
        if !state["merge_requests"].is_array() {
            state["merge_requests"] = json!([]);
        }
        state["merge_requests"]
            .as_array_mut()
            .expect("list")
            .push(mr.clone());
        save(&state);
        return mr_json(&state, &mr);
    }
    let want_state = call.q("state").unwrap_or("all");
    let mut list: Vec<Value> = state["merge_requests"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m["project"] == proj)
        .filter(|m| {
            let s = m["state"].as_str().unwrap_or("opened");
            want_state == "all" || want_state == s
        })
        .filter(|m| {
            call.q("source_branch")
                .is_none_or(|b| m["source_branch"] == b)
        })
        .filter(|m| {
            call.q("author_username")
                .is_none_or(|a| m["author"]["username"] == a)
        })
        .filter(|m| {
            call.q("reviewer_username").is_none_or(|r| {
                m["reviewers"]
                    .as_array()
                    .is_some_and(|l| l.iter().any(|u| u["username"] == r))
            })
        })
        .filter(|m| {
            call.q("search").is_none_or(|s| {
                let s = s.to_lowercase();
                m["title"]
                    .as_str()
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(&s)
                    || m["description"]
                        .as_str()
                        .unwrap_or_default()
                        .to_lowercase()
                        .contains(&s)
            })
        })
        .filter(|m| {
            call.q("labels").is_none_or(|wanted| {
                wanted.split(',').all(|w| {
                    m["labels"]
                        .as_array()
                        .is_some_and(|l| l.iter().any(|x| x == w || x["name"] == w))
                })
            })
        })
        .filter(|m| {
            call.q("draft")
                .is_none_or(|d| (d == "yes") == (m["draft"] == true))
        })
        .collect();
    list.sort_by(|a, b| {
        b["updated_at"]
            .as_str()
            .cmp(&a["updated_at"].as_str())
            .then(b["iid"].as_u64().cmp(&a["iid"].as_u64()))
    });
    let rows: Vec<Value> = list.iter().map(|m| mr_json(&state, m)).collect();
    paged(call, rows)
}

#[allow(clippy::too_many_arguments)]
fn merge_request(
    call: &Call,
    mut state: Value,
    proj: &str,
    iid: u64,
    action: &str,
    method: &str,
    me: &str,
    access: u64,
) -> Value {
    let Some(mr) = find_mr(&mut state, proj, iid).map(|m| m.clone()) else {
        refuse(404, "404 Not Found");
    };
    let write = |state: &mut Value, f: &mut dyn FnMut(&mut Value)| {
        if let Some(m) = find_mr(state, proj, iid) {
            f(m);
        }
    };
    let (head, rest) = action.split_once('/').unwrap_or((action, ""));
    match (method, head) {
        ("GET", "") => {
            let mut v = mr_json(&state, &mr);
            v["changes_count"] = json!(mr["changes"].as_array().map_or(0, Vec::len).to_string());
            v["user_notes_count"] = json!(mr["notes"].as_array().map_or(0, Vec::len));
            v
        }
        ("PUT", "") => {
            let mut body = call.body.clone();
            if let Some(add) = body["add_labels"].as_str().map(str::to_owned) {
                write(&mut state, &mut |m| {
                    let l = m["labels"].as_array_mut().expect("labels");
                    for n in add.split(',').filter(|n| !n.is_empty()) {
                        if !l.iter().any(|x| x == n) {
                            l.push(json!(n));
                        }
                    }
                });
            }
            if let Some(rm) = body["remove_labels"].as_str().map(str::to_owned) {
                write(&mut state, &mut |m| {
                    m["labels"]
                        .as_array_mut()
                        .expect("labels")
                        .retain(|x| !rm.split(',').any(|n| x == n));
                });
            }
            if let Some(ids) = body["reviewer_ids"].as_array().cloned() {
                let users = state["users"].as_array().cloned().unwrap_or_default();
                let reviewers: Vec<Value> = ids
                    .iter()
                    .filter_map(|id| users.iter().find(|u| u["id"] == *id).cloned())
                    .collect();
                write(&mut state, &mut |m| {
                    m["reviewers"] = Value::Array(reviewers.clone())
                });
            }
            if let Some(ev) = body["state_event"].as_str().map(str::to_owned) {
                write(&mut state, &mut |m| {
                    m["state"] = json!(if ev == "close" { "closed" } else { "opened" })
                });
            }
            for k in ["title", "description", "allow_collaboration"] {
                if !body[k].is_null() {
                    let v = body[k].clone();
                    write(&mut state, &mut |m| {
                        m[k] = v.clone();
                        if k == "title" {
                            m["draft"] = json!(
                                v.as_str()
                                    .is_some_and(|t| t.to_lowercase().starts_with("draft:"))
                            );
                        }
                    });
                }
            }
            body = Value::Null;
            let _ = body;
            log(
                &mut state,
                json!({ "op": "update", "iid": iid, "body": call.body }),
            );
            save(&state);
            let m = find_mr(&mut state, proj, iid)
                .map(|m| m.clone())
                .unwrap_or(Value::Null);
            mr_json(&state, &m)
        }
        ("GET", "changes") => json!({ "changes": mr["changes"] }),
        ("GET", "raw_diffs") => {
            let mut out = String::new();
            for c in mr["changes"].as_array().into_iter().flatten() {
                let (o, n) = (
                    c["old_path"].as_str().unwrap_or_default(),
                    c["new_path"].as_str().unwrap_or_default(),
                );
                out.push_str(&format!(
                    "diff --git a/{o} b/{n}\n--- a/{o}\n+++ b/{n}\n{}",
                    c["diff"].as_str().unwrap_or_default()
                ));
            }
            Value::String(out)
        }
        ("GET", "commits") => paged(call, mr["commits"].as_array().cloned().unwrap_or_default()),
        ("GET", "notes") => paged(call, mr["notes"].as_array().cloned().unwrap_or_default()),
        ("POST", "notes") => {
            let id = 1000 + mr["notes"].as_array().map_or(0, Vec::len) as u64;
            let note = json!({ "id": id, "body": call.body["body"], "author": user_json(&state, me), "created_at": now(), "updated_at": now(), "system": false });
            write(&mut state, &mut |m| {
                if !m["notes"].is_array() {
                    m["notes"] = json!([]);
                }
                m["notes"].as_array_mut().expect("notes").push(note.clone());
            });
            log(
                &mut state,
                json!({ "op": "comment", "iid": iid, "body": call.body["body"] }),
            );
            save(&state);
            note
        }
        ("GET", "discussions") if rest.is_empty() => paged(
            call,
            mr["discussions"].as_array().cloned().unwrap_or_default(),
        ),
        ("GET", "discussions") => {
            let id = rest;
            mr["discussions"]
                .as_array()
                .and_then(|d| d.iter().find(|d| d["id"] == id))
                .cloned()
                .unwrap_or_else(|| refuse(404, "404 Not Found"))
        }
        ("POST", "discussions") if rest.is_empty() => {
            let id = format!(
                "disc{}",
                mr["discussions"].as_array().map_or(0, Vec::len) + 1
            );
            let note = json!({ "id": 2000 + mr["discussions"].as_array().map_or(0, Vec::len) as u64, "body": call.body["body"],
                "author": user_json(&state, me), "created_at": now(), "resolvable": true, "resolved": false, "position": call.body["position"] });
            let d = json!({ "id": id, "notes": [note] });
            write(&mut state, &mut |m| {
                if !m["discussions"].is_array() {
                    m["discussions"] = json!([]);
                }
                m["discussions"].as_array_mut().expect("d").push(d.clone());
            });
            log(
                &mut state,
                json!({ "op": "inline-comment", "iid": iid, "position": call.body["position"], "body": call.body["body"] }),
            );
            save(&state);
            d
        }
        ("POST", "discussions") => {
            let id = rest.trim_end_matches("/notes").to_owned();
            let note = json!({ "id": 3000, "body": call.body["body"], "author": user_json(&state, me), "created_at": now(), "resolvable": true, "resolved": false });
            write(&mut state, &mut |m| {
                if let Some(d) = m["discussions"]
                    .as_array_mut()
                    .and_then(|d| d.iter_mut().find(|d| d["id"] == id.as_str()))
                {
                    d["notes"].as_array_mut().expect("notes").push(note.clone());
                }
            });
            log(
                &mut state,
                json!({ "op": "reply", "iid": iid, "thread": id, "body": call.body["body"] }),
            );
            save(&state);
            note
        }
        ("PUT", "discussions") => {
            let id = rest.to_owned();
            let resolved = call.body["resolved"] == true;
            write(&mut state, &mut |m| {
                if let Some(d) = m["discussions"]
                    .as_array_mut()
                    .and_then(|d| d.iter_mut().find(|d| d["id"] == id.as_str()))
                {
                    for n in d["notes"].as_array_mut().into_iter().flatten() {
                        if n["resolvable"] == true {
                            n["resolved"] = json!(resolved);
                        }
                    }
                }
            });
            log(
                &mut state,
                json!({ "op": "resolve", "iid": iid, "thread": id, "resolved": resolved }),
            );
            save(&state);
            json!({ "id": id })
        }
        ("GET", "approvals") => {
            json!({ "approved_by": mr["approvals"].as_array().into_iter().flatten().map(|u| json!({ "user": { "username": u } })).collect::<Vec<_>>() })
        }
        ("POST", "approve") => {
            write(&mut state, &mut |m| {
                if !m["approvals"].is_array() {
                    m["approvals"] = json!([]);
                }
                m["approvals"].as_array_mut().expect("a").push(json!(me));
            });
            log(
                &mut state,
                json!({ "op": "approve", "iid": iid, "sha": call.body["sha"] }),
            );
            save(&state);
            json!({})
        }
        ("GET", "award_emoji") => paged(call, mr["awards"].as_array().cloned().unwrap_or_default()),
        ("POST", "award_emoji") => {
            let award = json!({ "id": 500 + mr["awards"].as_array().map_or(0, Vec::len) as u64, "name": call.body["name"], "user": user_json(&state, me) });
            write(&mut state, &mut |m| {
                if !m["awards"].is_array() {
                    m["awards"] = json!([]);
                }
                m["awards"].as_array_mut().expect("a").push(award.clone());
            });
            save(&state);
            award
        }
        ("DELETE", "award_emoji") => {
            let id: u64 = rest.parse().unwrap_or(0);
            write(&mut state, &mut |m| {
                m["awards"]
                    .as_array_mut()
                    .expect("a")
                    .retain(|a| a["id"] != id)
            });
            save(&state);
            Value::Null
        }
        ("PUT", "rebase") => {
            write(&mut state, &mut |m| {
                m["sha"] = json!("rebased01");
                m["detailed_merge_status"] = json!("mergeable");
            });
            log(&mut state, json!({ "op": "rebase", "iid": iid }));
            save(&state);
            json!({ "rebase_in_progress": true })
        }
        ("PUT", "merge") => {
            if access < 30 {
                refuse(403, "403 Forbidden");
            }
            if mr["sha"]
                .as_str()
                .is_some_and(|s| call.body["sha"].as_str().is_some_and(|b| b != s))
            {
                refuse(409, "SHA does not match HEAD of source branch");
            }
            let auto = call.body["merge_when_pipeline_succeeds"] == true;
            write(&mut state, &mut |m| {
                if auto {
                    m["merge_when_pipeline_succeeds"] = json!(true);
                } else {
                    m["state"] = json!("merged");
                    m["merged_at"] = json!(now());
                    m["merge_commit_sha"] = json!("mergecommit1");
                    m["merged_by"] = json!({ "username": "tester" });
                }
            });
            log(
                &mut state,
                json!({ "op": "merge", "iid": iid, "squash": call.body["squash"], "auto": auto, "sha": call.body["sha"] }),
            );
            save(&state);
            json!({ "iid": iid })
        }
        ("POST", "cancel_merge_when_pipeline_succeeds") => {
            write(&mut state, &mut |m| {
                m["merge_when_pipeline_succeeds"] = json!(false)
            });
            log(&mut state, json!({ "op": "cancel-auto-merge", "iid": iid }));
            save(&state);
            json!({ "iid": iid })
        }
        _ => {
            // notes/ID/award_emoji
            if head == "notes" && rest.contains("award_emoji") {
                let id = rest.split('/').next().unwrap_or_default().to_owned();
                let key = format!("note-awards-{id}");
                let list = mr[&key].clone();
                return match method {
                    "GET" => paged(call, list.as_array().cloned().unwrap_or_default()),
                    "POST" => {
                        let award = json!({ "id": 700, "name": call.body["name"], "user": user_json(&state, me) });
                        write(&mut state, &mut |m| {
                            if !m[&key].is_array() {
                                m[&key] = json!([]);
                            }
                            m[&key].as_array_mut().expect("a").push(award.clone());
                        });
                        save(&state);
                        award
                    }
                    _ => Value::Null,
                };
            }
            refuse(404, "404 Not Found")
        }
    }
}

fn issue_json(state: &Value, i: &Value) -> Value {
    let mut v = i.clone();
    let obj = v.as_object_mut().expect("object");
    for k in ["project", "notes", "awards", "closed_by", "related"] {
        obj.remove(k);
    }
    obj.entry("state").or_insert(json!("opened"));
    obj.entry("created_at").or_insert(json!(now()));
    obj.entry("updated_at").or_insert(json!(now()));
    let project = i["project"].as_str().unwrap_or_default();
    obj.entry("web_url").or_insert(json!(format!(
        "https://gitlab.com/{project}/-/issues/{}",
        i["iid"]
    )));
    obj.insert(
        "user_notes_count".into(),
        json!(i["notes"].as_array().map_or(0, Vec::len)),
    );
    let _ = state;
    v
}

/// The issue routes: list and create, one issue with its notes, awards and linked merge
/// requests.
fn issues(call: &Call, state: &mut Value, proj: &str, tail: &str, me: &str) -> Option<Value> {
    let rest = tail.strip_prefix("issues")?;
    if !state["issues"].is_array() {
        state["issues"] = json!([]);
    }
    if rest.is_empty() {
        if call.method == "POST" {
            let iid = state["issues"]
                .as_array()
                .map_or(0, |l| l.iter().filter(|i| i["project"] == proj).count())
                as u64
                + 1;
            let users = state["users"].as_array().cloned().unwrap_or_default();
            let assignees: Vec<Value> = call.body["assignee_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|id| users.iter().find(|u| u["id"] == *id).cloned())
                .collect();
            let labels: Vec<Value> = call.body["labels"]
                .as_str()
                .map(|l| {
                    l.split(',')
                        .filter(|n| !n.is_empty())
                        .map(|n| json!(n))
                        .collect()
                })
                .unwrap_or_default();
            let issue = json!({
                "project": proj, "iid": iid, "title": call.body["title"],
                "description": call.body["description"], "state": "opened",
                "author": user_json(state, me), "assignees": assignees, "labels": labels, "notes": [],
            });
            state["issues"]
                .as_array_mut()
                .expect("issues")
                .push(issue.clone());
            log(
                state,
                json!({ "op": "create-issue", "iid": iid, "body": call.body }),
            );
            save(state);
            return Some(issue_json(state, &issue));
        }
        let want = call.q("state").unwrap_or("all");
        let list: Vec<Value> = state["issues"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|i| i["project"] == proj)
            .filter(|i| want == "all" || i["state"].as_str().unwrap_or("opened") == want)
            .filter(|i| {
                call.q("author_username")
                    .is_none_or(|a| i["author"]["username"] == a)
            })
            .filter(|i| {
                call.q("assignee_username").is_none_or(|a| {
                    i["assignees"]
                        .as_array()
                        .is_some_and(|l| l.iter().any(|u| u["username"] == a))
                })
            })
            .filter(|i| {
                call.q("search").is_none_or(|s| {
                    let s = s.to_lowercase();
                    i["title"]
                        .as_str()
                        .unwrap_or_default()
                        .to_lowercase()
                        .contains(&s)
                        || i["description"]
                            .as_str()
                            .unwrap_or_default()
                            .to_lowercase()
                            .contains(&s)
                })
            })
            .filter(|i| {
                call.q("labels").is_none_or(|w| {
                    w.split(',').all(|w| {
                        i["labels"]
                            .as_array()
                            .is_some_and(|l| l.iter().any(|x| x == w || x["name"] == w))
                    })
                })
            })
            .collect();
        let rows: Vec<Value> = list.iter().map(|i| issue_json(state, i)).collect();
        return Some(paged(call, rows));
    }
    let sub = rest.strip_prefix('/')?;
    let (iid, action) = sub.split_once('/').unwrap_or((sub, ""));
    let iid: u64 = iid.parse().ok()?;
    let index = state["issues"]
        .as_array()?
        .iter()
        .position(|i| i["project"] == proj && i["iid"] == iid);
    let Some(index) = index else {
        refuse(404, "404 Not Found");
    };
    let issue = state["issues"][index].clone();
    let body = &call.body;
    match (call.method.as_str(), action) {
        ("GET", "") => Some(issue_json(state, &issue)),
        ("PUT", "") => {
            let users = state["users"].as_array().cloned().unwrap_or_default();
            let i = &mut state["issues"][index];
            for k in ["title", "description"] {
                if !body[k].is_null() {
                    i[k] = body[k].clone();
                }
            }
            if let Some(l) = body["labels"].as_str() {
                i["labels"] = Value::Array(
                    l.split(',')
                        .filter(|n| !n.is_empty())
                        .map(|n| json!(n))
                        .collect(),
                );
            }
            if let Some(ids) = body["assignee_ids"].as_array() {
                i["assignees"] = Value::Array(
                    ids.iter()
                        .filter_map(|id| users.iter().find(|u| u["id"] == *id).cloned())
                        .collect(),
                );
            }
            match body["state_event"].as_str() {
                Some("close") => {
                    i["state"] = json!("closed");
                    i["closed_at"] = json!(now());
                }
                Some("reopen") => i["state"] = json!("opened"),
                _ => {}
            }
            let updated = state["issues"][index].clone();
            log(
                state,
                json!({ "op": "update-issue", "iid": iid, "body": body }),
            );
            save(state);
            Some(issue_json(state, &updated))
        }
        ("GET", "notes") => {
            let mut notes = issue["notes"].as_array().cloned().unwrap_or_default();
            if call.q("sort") == Some("desc") {
                notes.reverse();
            }
            Some(paged(call, notes))
        }
        ("POST", "notes") => {
            let id = 5000 + issue["notes"].as_array().map_or(0, Vec::len) as u64;
            let note = json!({ "id": id, "body": body["body"], "author": user_json(state, me), "created_at": now(), "system": false });
            let i = &mut state["issues"][index];
            if !i["notes"].is_array() {
                i["notes"] = json!([]);
            }
            i["notes"].as_array_mut().expect("notes").push(note.clone());
            log(
                state,
                json!({ "op": "issue-comment", "iid": iid, "body": body["body"] }),
            );
            save(state);
            Some(note)
        }
        ("GET", "closed_by") => Some(issue["closed_by"].clone())
            .filter(|v| v.is_array())
            .or(Some(json!([]))),
        ("GET", "related_merge_requests") => Some(issue["related"].clone())
            .filter(|v| v.is_array())
            .or(Some(json!([]))),
        ("GET", "award_emoji") => Some(paged(
            call,
            issue["awards"].as_array().cloned().unwrap_or_default(),
        )),
        ("POST", "award_emoji") => {
            let award = json!({ "id": 900 + issue["awards"].as_array().map_or(0, Vec::len) as u64, "name": body["name"], "user": user_json(state, me) });
            let i = &mut state["issues"][index];
            if !i["awards"].is_array() {
                i["awards"] = json!([]);
            }
            i["awards"]
                .as_array_mut()
                .expect("awards")
                .push(award.clone());
            save(state);
            Some(award)
        }
        ("DELETE", a) if a.starts_with("award_emoji/") => {
            let id: u64 = a
                .rsplit('/')
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            state["issues"][index]["awards"]
                .as_array_mut()
                .expect("awards")
                .retain(|x| x["id"] != id);
            save(state);
            Some(Value::Null)
        }
        _ => None,
    }
}
