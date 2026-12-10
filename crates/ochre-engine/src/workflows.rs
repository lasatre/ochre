//! T3's workflows over the Ochre engine: the platform the workflow engine runs on (agent
//! threads, GitHub), the tick that drives it, and the facade the CLI, MCP and window use.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ochre_core::{
    Command, ItemKind, PermissionMode, ProviderKind, ThreadId, TurnStatus, WorkflowLink,
};
pub use ochre_workflows::Engine;
pub use ochre_workflows::db::Run;
pub use ochre_workflows::engine::{
    DefinitionFile, HookAnswer, HookRequest, Question, RunFilter, RunView, StartSpec, StepView,
};
use ochre_workflows::{AgentStart, AgentStatus, Platform, StartError};
use serde_json::{Value, json};

use crate::{LaunchThread, NewWorktree, Ochre, OchreError, Update};

const TICK: Duration = Duration::from_secs(2);

/// The folder the definitions live in: `OCHRE_WORKFLOWS`, then T3's `T3CODE_WORKFLOWS`, else
/// `<home>/workflows`.
pub fn definitions_dir(home: &std::path::Path) -> PathBuf {
    ["OCHRE_WORKFLOWS", "T3CODE_WORKFLOWS"]
        .iter()
        .find_map(|k| std::env::var_os(k).filter(|v| !v.is_empty()))
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("workflows"))
}

/// What an agent is told so a program can read its result. T3 hands it a `t3_submit_output`
/// tool; Ochre asks for a final fenced JSON block until the submit tool is wired in.
pub fn output_instructions(schema: &Value) -> String {
    [
        "A program reads the result of this turn, not a person.".to_owned(),
        "When the work is done, end your final message with one fenced ```json block holding only JSON that matches this JSON Schema:".to_owned(),
        schema.to_string(),
        "If you could not finish, still give the block, with the fields that say so. A rejected result names what did not fit: correct it and give the block again.".to_owned(),
    ]
    .join("\n")
}

/// The last fenced ```json block of a reply, parsed.
pub fn last_json_block(reply: &str) -> Option<Value> {
    let mut found = None;
    let mut rest = reply;
    while let Some(start) = rest.find("```") {
        let after = &rest[start + 3..];
        let Some(nl) = after.find('\n') else { break };
        let lang = after[..nl].trim().to_ascii_lowercase();
        let body_start = &after[nl + 1..];
        let Some(end) = body_start.find("```") else {
            break;
        };
        if (lang == "json" || lang.is_empty())
            && let Ok(v) = serde_json::from_str::<Value>(body_start[..end].trim())
        {
            found = Some(v);
        }
        rest = &body_start[end + 3..];
    }
    found
}

struct App {
    ochre: Ochre,
}

impl App {
    fn block<F: std::future::Future>(&self, f: F) -> F::Output {
        self.ochre.inner.runtime.block_on(f)
    }

    fn project_of(&self, text: &str) -> Option<ochre_core::ProjectId> {
        let norm = |p: &str| {
            p.replace('\\', "/")
                .trim_end_matches('/')
                .to_ascii_lowercase()
        };
        self.ochre.read(|s| {
            s.projects
                .values()
                .find(|p| p.id.as_str() == text || norm(&p.root) == norm(text))
                .map(|p| p.id.clone())
        })
    }

    fn repo_of(
        &self,
        project: &str,
    ) -> Result<(ochre_core::ProjectId, String, String, String), String> {
        let id = self
            .project_of(project)
            .ok_or_else(|| format!("No project \"{project}\". Use a project id or its folder."))?;
        let repo = self
            .ochre
            .project_repository(&id)
            .ok_or("That project has no GitHub remote.")?;
        let root = self
            .ochre
            .read(|s| s.projects.get(&id).map(|p| p.root.clone()))
            .unwrap_or_default();
        Ok((
            id,
            "github.com".into(),
            format!("{}/{}", repo.owner, repo.name),
            root,
        ))
    }

    /// `{ project, url }` or a listed row, as host, repository, number.
    fn address(&self, v: &Value) -> Result<(String, String, String, String), String> {
        if let Some(url) = v["url"].as_str()
            && v["project"].is_string()
        {
            let (_, host, repo, root) = self.repo_of(v["project"].as_str().unwrap_or(""))?;
            let tail = url.rsplit('/').next().unwrap_or("");
            return Ok((host, repo, tail.to_owned(), root));
        }
        let host = v["host"].as_str().unwrap_or("github.com").to_owned();
        let repo = v["repository"]
            .as_str()
            .or_else(|| v["scope"].as_str())
            .ok_or(
                "An issue or pull request is named by what a listing gave, or `{ project, url }`.",
            )?
            .to_owned();
        let number = v["number"]
            .as_u64()
            .map(|n| n.to_string())
            .or_else(|| v["key"].as_str().map(str::to_owned))
            .ok_or("Missing the number.")?;
        let root = v["projectId"]
            .as_str()
            .and_then(|p| {
                self.ochre.read(|s| {
                    s.projects
                        .get(&ochre_core::ProjectId::from(p))
                        .map(|p| p.root.clone())
                })
            })
            .unwrap_or_default();
        Ok((host, repo, number, root))
    }

    fn gh(&self, root: &str) -> crate::github::Gh {
        self.ochre
            .gh_in(Some(root.to_owned()).filter(|r| !r.is_empty()))
    }

    fn issue_row(
        &self,
        v: &Value,
        project: &ochre_core::ProjectId,
        title: &str,
        repo: &str,
        host: &str,
    ) -> Value {
        let number = v["number"].as_u64().unwrap_or(0);
        json!({
            "projectId": project,
            "projectTitle": title,
            "tracker": "github",
            "host": host,
            "scope": repo,
            "key": number.to_string(),
            "displayKey": format!("#{number}"),
            "title": v["title"],
            "url": v["html_url"],
            "state": v["state"],
            "labels": v["labels"].as_array().map(|l| l.iter().filter_map(|x| x["name"].as_str()).collect::<Vec<_>>()).unwrap_or_default(),
            "createdAt": v["created_at"],
            "updatedAt": v["updated_at"],
        })
    }

    fn pr_row(
        &self,
        v: &Value,
        project: &ochre_core::ProjectId,
        title: &str,
        repo: &str,
        host: &str,
    ) -> Value {
        let state = if v["merged_at"].is_string() {
            "merged"
        } else {
            v["state"].as_str().unwrap_or("open")
        };
        json!({
            "projectId": project,
            "projectTitle": title,
            "provider": "github",
            "host": host,
            "repository": repo,
            "number": v["number"],
            "title": v["title"],
            "url": v["html_url"],
            "state": state,
            "isDraft": v["draft"].as_bool().unwrap_or(false),
            "headBranch": v["head"]["ref"],
            "baseBranch": v["base"]["ref"],
            "createdAt": v["created_at"],
            "updatedAt": v["updated_at"],
        })
    }
}

impl Platform for App {
    fn now_ms(&self) -> i64 {
        crate::provider::now_ms()
    }

    fn changed(&self) {
        let _ = self.ochre.inner.updates.send(Update::Workflows);
    }

    fn start_agent(&self, r: &AgentStart) -> Result<String, StartError> {
        let mut brief = r.brief.clone();
        if let Some(schema) = &r.returns {
            brief = format!("{brief}\n\n{}", output_instructions(schema));
        }
        let fail = |e: OchreError| StartError::Failed(e.to_string());
        if let Some(thread) = &r.thread {
            let id = ThreadId::from(thread.as_str());
            if !self.ochre.read(|s| s.threads.contains_key(&id)) {
                return Err(StartError::Unavailable(format!("thread {thread} is gone")));
            }
            self.block(self.ochre.send(&id, &brief)).map_err(fail)?;
            return Ok(thread.clone());
        }
        let project = r
            .project
            .as_deref()
            .and_then(|p| self.project_of(p))
            .ok_or_else(|| {
                StartError::Unavailable(format!(
                    "no project at {}",
                    r.project.as_deref().unwrap_or("(none)")
                ))
            })?;
        let defaults = self.ochre.settings_for(&project);
        let model = r.model.as_ref();
        let provider = model
            .and_then(|m| m["instanceId"].as_str())
            .and_then(|i| serde_json::from_value::<ProviderKind>(json!(i)).ok())
            .unwrap_or(defaults.default_provider);
        let model_options = model
            .and_then(|m| m["options"].as_array())
            .map(|o| {
                o.iter()
                    .filter_map(|x| {
                        Some((
                            x["id"].as_str()?.to_owned(),
                            x["value"]
                                .as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| x["value"].to_string()),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let permission_mode = if r.interaction_mode.as_deref() == Some("plan") {
            PermissionMode::Plan
        } else {
            match r.runtime_mode.as_deref() {
                Some("full-access") => PermissionMode::FullAccess,
                Some("auto" | "auto-accept-edits") => PermissionMode::AcceptEdits,
                Some("approval-required") => PermissionMode::Supervised,
                _ => defaults.default_permission_mode,
            }
        };
        let worktree = r
            .workspace
            .as_ref()
            .filter(|w| w["type"] == "worktree")
            .map(|w| NewWorktree {
                base_ref: w["baseRef"].as_str().map(str::to_owned),
                branch: None,
                start_from_origin: w["startFromOrigin"].as_bool().unwrap_or(false),
                path: None,
                repositories: Default::default(),
                requested_by: Default::default(),
            });
        let (thread, _) = self
            .block(self.ochre.launch_thread_in(
                LaunchThread {
                    project_id: project,
                    title: r.title.clone(),
                    provider,
                    provider_instance: None,
                    model: model.and_then(|m| m["model"].as_str().map(str::to_owned)),
                    model_options,
                    permission_mode,
                    prompt: None,
                    delegated_from: None,
                },
                worktree,
            ))
            .map_err(fail)?;
        self.block(self.ochre.dispatch(Command::LinkThreadWorkflow {
            thread_id: thread.clone(),
            link: WorkflowLink {
                run_id: r.run_id.clone(),
                step: r.step.clone(),
            },
        }))
        .map_err(fail)?;
        self.block(self.ochre.send(&thread, &brief)).map_err(fail)?;
        Ok(thread.to_string())
    }

    fn send_to_agent(&self, thread: &str, text: &str) -> Result<(), String> {
        self.block(self.ochre.send(&ThreadId::from(thread), text))
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn agent_status(&self, thread: &str) -> AgentStatus {
        let id = ThreadId::from(thread);
        self.ochre.read(|s| {
            if !s.threads.contains_key(&id) {
                return AgentStatus::Stopped("its thread was deleted".into());
            }
            let turns: Vec<_> = s.turns_of(&id).collect();
            if turns.is_empty() || turns.iter().any(|t| t.status.is_open()) {
                return AgentStatus::Running;
            }
            let Some(last) = turns.last() else {
                return AgentStatus::Running;
            };
            match &last.status {
                TurnStatus::Failed { message } => AgentStatus::Failed(message.clone()),
                TurnStatus::Interrupted => AgentStatus::Stopped("the turn was interrupted".into()),
                _ => {
                    let reply = s
                        .items
                        .values()
                        .filter(|i| i.turn_id == last.id)
                        .filter_map(|i| match &i.kind {
                            ItemKind::AssistantText { text, .. } => Some(text.clone()),
                            _ => None,
                        })
                        .next_back()
                        .unwrap_or_default();
                    let output = last_json_block(&reply);
                    AgentStatus::Finished { reply, output }
                }
            }
        })
    }

    fn stop_agent(&self, thread: &str) {
        let _ = self.block(self.ochre.interrupt(&ThreadId::from(thread)));
    }

    fn forge(&self, op: &str, args: &Value) -> Result<Value, String> {
        match op {
            "issues.list" | "pullRequests.list" => {
                let (id, host, repo, root) =
                    self.repo_of(args["project"].as_str().unwrap_or(""))?;
                let title = self
                    .ochre
                    .read(|s| s.projects.get(&id).map(|p| p.name.clone()))
                    .unwrap_or_default();
                let gh = self.gh(&root);
                let state = args["state"].as_str().unwrap_or("open");
                let limit = args["limit"].as_u64().unwrap_or(30).min(100).to_string();
                if op == "issues.list" {
                    let mut fields = vec![
                        ("state", state.to_owned()),
                        ("per_page", limit),
                        (
                            "sort",
                            args["sort"].as_str().unwrap_or("created").to_owned(),
                        ),
                        ("direction", "desc".to_owned()),
                    ];
                    if let Some(l) = args["labels"].as_array().filter(|l| !l.is_empty()) {
                        fields.push((
                            "labels",
                            l.iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join(","),
                        ));
                    }
                    if let Some(a) = args["assignee"].as_str() {
                        fields.push(("assignee", a.to_owned()));
                    }
                    let v = gh.request(&host, "GET", &format!("repos/{repo}/issues"), &fields)?;
                    let query = args["query"].as_str().unwrap_or("").to_lowercase();
                    let rows: Vec<Value> = v
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter(|i| i.get("pull_request").is_none())
                                .filter(|i| {
                                    query.is_empty()
                                        || i["title"]
                                            .as_str()
                                            .unwrap_or("")
                                            .to_lowercase()
                                            .contains(&query)
                                        || i["body"]
                                            .as_str()
                                            .unwrap_or("")
                                            .to_lowercase()
                                            .contains(&query)
                                })
                                .map(|i| self.issue_row(i, &id, &title, &repo, &host))
                                .collect()
                        })
                        .unwrap_or_default();
                    Ok(Value::Array(rows))
                } else {
                    let v = gh.request(
                        &host,
                        "GET",
                        &format!("repos/{repo}/pulls"),
                        &[
                            (
                                "state",
                                if state == "merged" {
                                    "closed".into()
                                } else {
                                    state.to_owned()
                                },
                            ),
                            ("per_page", limit),
                            ("sort", "created".into()),
                            ("direction", "desc".into()),
                        ],
                    )?;
                    let query = args["query"].as_str().unwrap_or("").to_lowercase();
                    let rows: Vec<Value> = v
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter(|p| {
                                    query.is_empty()
                                        || p["title"]
                                            .as_str()
                                            .unwrap_or("")
                                            .to_lowercase()
                                            .contains(&query)
                                })
                                .map(|p| self.pr_row(p, &id, &title, &repo, &host))
                                .collect()
                        })
                        .unwrap_or_default();
                    Ok(Value::Array(rows))
                }
            }
            "issues.read" => {
                let (host, repo, n, root) = self.address(args)?;
                let gh = self.gh(&root);
                let i = gh.request(&host, "GET", &format!("repos/{repo}/issues/{n}"), &[])?;
                let c = gh.request(
                    &host,
                    "GET",
                    &format!("repos/{repo}/issues/{n}/comments"),
                    &[("per_page", "100".into())],
                )?;
                Ok(json!({
                    "tracker": "github", "host": host, "scope": repo, "key": n,
                    "title": i["title"], "url": i["html_url"], "state": i["state"],
                    "body": i["body"].as_str().unwrap_or(""),
                    "states": ["open", "closed"],
                    "comments": c.as_array().cloned().unwrap_or_default().iter().map(|c| json!({
                        "id": c["id"].to_string(), "author": c["user"]["login"], "body": c["body"], "createdAt": c["created_at"], "url": c["html_url"]
                    })).collect::<Vec<_>>(),
                }))
            }
            "issues.comment" | "pullRequests.comment" => {
                let (host, repo, n, root) = self.address(if op == "issues.comment" {
                    &args["issue"]
                } else {
                    &args["pr"]
                })?;
                self.gh(&root).request(
                    &host,
                    "POST",
                    &format!("repos/{repo}/issues/{n}/comments"),
                    &[("body", args["body"].as_str().unwrap_or("").to_owned())],
                )?;
                Ok(Value::Null)
            }
            "issues.setState" => {
                let (host, repo, n, root) = self.address(&args["issue"])?;
                let st = args["state"].as_str().unwrap_or("");
                if !matches!(st, "open" | "closed") {
                    return Err(format!(
                        "\"{st}\" is not a state of this issue: open, closed."
                    ));
                }
                self.gh(&root).request(
                    &host,
                    "PATCH",
                    &format!("repos/{repo}/issues/{n}"),
                    &[("state", st.to_owned())],
                )?;
                Ok(Value::Null)
            }
            "issues.create" => {
                let (_, host, repo, root) = self.repo_of(args["project"].as_str().unwrap_or(""))?;
                let mut fields = vec![("title", args["title"].as_str().unwrap_or("").to_owned())];
                if let Some(b) = args["body"].as_str() {
                    fields.push(("body", b.to_owned()));
                }
                for l in args["labels"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    fields.push(("labels[]", l.to_owned()));
                }
                for a in args["assignees"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    fields.push(("assignees[]", a.to_owned()));
                }
                let v = self.gh(&root).request(
                    &host,
                    "POST",
                    &format!("repos/{repo}/issues"),
                    &fields,
                )?;
                let n = v["number"].as_u64().unwrap_or(0);
                Ok(
                    json!({ "key": n.to_string(), "displayKey": format!("#{n}"), "url": v["html_url"] }),
                )
            }
            "pullRequests.read" => {
                let (host, repo, n, root) = self.address(args)?;
                let v = self.gh(&root).request(
                    &host,
                    "GET",
                    &format!("repos/{repo}/pulls/{n}"),
                    &[],
                )?;
                Ok(v)
            }
            "pullRequests.act" => {
                let (host, repo, n, root) = self.address(&args["pr"])?;
                let gh = self.gh(&root);
                match args["action"].as_str().unwrap_or("") {
                    "merge" => {
                        let m = args["mergeMethod"].as_str().unwrap_or("merge").to_owned();
                        gh.request(
                            &host,
                            "PUT",
                            &format!("repos/{repo}/pulls/{n}/merge"),
                            &[("merge_method", m)],
                        )?;
                    }
                    "close" => {
                        gh.request(
                            &host,
                            "PATCH",
                            &format!("repos/{repo}/pulls/{n}"),
                            &[("state", "closed".into())],
                        )?;
                    }
                    "reopen" => {
                        gh.request(
                            &host,
                            "PATCH",
                            &format!("repos/{repo}/pulls/{n}"),
                            &[("state", "open".into())],
                        )?;
                    }
                    "update-branch" => {
                        gh.request(
                            &host,
                            "PUT",
                            &format!("repos/{repo}/pulls/{n}/update-branch"),
                            &[],
                        )?;
                    }
                    other => {
                        return Err(format!(
                            "\"{other}\" is not an action on a pull request here: merge, close, reopen, update-branch."
                        ));
                    }
                }
                Ok(Value::Null)
            }
            "pullRequests.standing" => {
                let (host, repo, n, root) = self.address(args)?;
                let number: u64 = n
                    .parse()
                    .map_err(|_| "Not a pull request number.".to_owned())?;
                let read = self.gh(&root).watch_read(&host, &repo, number)?;
                use crate::github::{CheckStatus, Mergeability, PrState};
                let listed: Vec<_> = read.checks.iter().collect();
                let counted: Vec<_> = if listed.iter().any(|c| c.required) {
                    listed.iter().copied().filter(|c| c.required).collect()
                } else {
                    listed
                };
                let pending = counted.iter().any(|c| c.status == CheckStatus::Pending);
                let failing = counted.iter().any(|c| {
                    matches!(
                        c.status,
                        CheckStatus::Failure | CheckStatus::Cancelled | CheckStatus::ActionRequired
                    )
                });
                Ok(json!({
                    "state": match read.state { PrState::Open => "open", PrState::Closed => "closed", PrState::Merged => "merged" },
                    "checks": if counted.is_empty() { "none" } else if pending { "pending" } else if failing { "failing" } else { "passing" },
                    "mergeability": match read.mergeability { Mergeability::Clean => "mergeable", Mergeability::Conflicting => "conflicting", Mergeability::Unknown => "unknown" },
                    "url": format!("https://{host}/{repo}/pull/{number}"),
                }))
            }
            other => Err(format!("`{other}` is not supported on this host.")),
        }
    }
}

impl Ochre {
    /// Opens the workflow engine and its tick; the engine idles until Labs → Workflows is on.
    pub(crate) fn start_workflows(&self) {
        let home = self.inner.config.home.clone();
        let engine = match Engine::open(
            &home.join("workflows.sqlite"),
            &definitions_dir(&home),
            Arc::new(App {
                ochre: self.clone(),
            }),
        ) {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!("workflows did not start: {e}");
                return;
            }
        };
        let _ = self.inner.workflows.set(engine.clone());
        let ochre = self.clone();
        tokio::spawn(async move {
            loop {
                let settings = ochre.settings();
                engine.set_skipped_kept(settings.workflow_skipped_runs_kept as usize);
                if engine.enabled() != settings.workflows_enabled {
                    engine.set_enabled(settings.workflows_enabled);
                }
                let e = engine.clone();
                let _ = tokio::task::spawn_blocking(move || e.tick()).await;
                tokio::select! {
                    () = tokio::time::sleep(TICK) => {}
                    () = ochre.inner.settings_changed.notified() => {}
                }
            }
        });
    }

    /// The workflow engine (None only if its database could not open).
    pub fn workflows(&self) -> Option<&Engine> {
        self.inner.workflows.get()
    }

    /// The engine, or why workflows are not available.
    pub fn workflows_on(&self) -> Result<&Engine, String> {
        let e = self
            .workflows()
            .ok_or("Workflows could not start: their database did not open.")?;
        if e.enabled() {
            Ok(e)
        } else {
            Err(ochre_workflows::engine::OFF_MESSAGE.to_owned())
        }
    }

    /// A request to a workflow hook; `None` when `id` is not one.
    pub fn workflow_hook(&self, id: &str, token: &str, request: HookRequest) -> Option<HookAnswer> {
        let engine = self.workflows()?;
        id.contains('.')
            .then(|| engine.webhook(id, token, &request))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_json_block_is_the_result() {
        let reply = "Done.\n```json\n{\"a\": 1}\n```\nOops, fixed:\n```json\n{\"a\": 2}\n```\nbye";
        assert_eq!(last_json_block(reply), Some(json!({ "a": 2 })));
        assert_eq!(last_json_block("no block"), None);
        assert_eq!(last_json_block("```json\nnot json\n```"), None);
    }
}
