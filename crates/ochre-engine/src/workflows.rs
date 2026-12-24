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

struct App {
    ochre: Ochre,
}

impl App {
    fn block<F: std::future::Future>(&self, f: F) -> F::Output {
        self.ochre.inner.runtime.block_on(f)
    }

    /// A message to an agent; with a schema, its turn is asked for the result as data and the
    /// agent hands it in through `submit_output`.
    async fn ask(
        &self,
        thread: &ThreadId,
        text: &str,
        schema: Option<&Value>,
    ) -> Result<(), OchreError> {
        match schema {
            Some(schema) => self
                .ochre
                .send_for_output(thread, text, schema.clone())
                .await
                .map(|_| ()),
            None => self.ochre.send(thread, text).await.map(|_| ()),
        }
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
        let root = self
            .ochre
            .read(|s| s.projects.get(&id).map(|p| p.root.clone()))
            .unwrap_or_default();
        let target = self
            .ochre
            .forge_target(std::path::Path::new(&root))
            .ok_or("That project has no GitHub or GitLab remote.")?;
        Ok((id, target.host, target.repo, root))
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
        let cwd = if root.is_empty() {
            self.ochre.config_home()
        } else {
            std::path::PathBuf::from(root)
        };
        crate::github::Gh {
            binary: self.ochre.forge_env(&cwd).gh,
            cwd,
        }
    }

    /// An issue as the tracker layer addresses it: a listed row or a read, or `{ project, url }`.
    fn issue_ref(&self, v: &Value) -> Result<crate::issues::service::Ref, String> {
        use crate::issues::service::Ref;
        if let (Some(url), Some(project)) = (v["url"].as_str(), v["project"].as_str()) {
            let id = self.project_of(project).ok_or_else(|| {
                format!("No project \"{project}\". Use a project id or its folder.")
            })?;
            let found = self
                .block(self.ochre.issue_resolve_url(url.to_owned(), Some(id)))
                .map_err(|e| format!("Could not find the issue at {url}: {}", e.detail()))?;
            return Ok(Ref {
                project_id: found.project_id,
                tracker: found.tracker,
                host: Some(found.host),
                scope: found.scope,
                key: found.key,
            });
        }
        let project = v["projectId"]
            .as_str()
            .and_then(|p| self.project_of(p))
            .ok_or("An issue is named by what a listing gave, or `{ project, url }`.")?;
        Ok(Ref {
            project_id: project,
            tracker: v["tracker"].as_str().unwrap_or("github").to_owned(),
            host: v["host"].as_str().map(str::to_owned),
            scope: v["scope"]
                .as_str()
                .ok_or("Missing the issue's scope.")?
                .to_owned(),
            key: v["key"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| v["number"].as_u64().map(|n| n.to_string()))
                .ok_or("Missing the issue's key.")?,
        })
    }

    /// `issues.list` across the project's tracker (GitHub, Linear or Jira).
    fn tracker_issues_list(&self, args: &Value) -> Result<Value, String> {
        use crate::issues::{ListState, Sort, service::ListInput};
        let id = self
            .project_of(args["project"].as_str().unwrap_or(""))
            .ok_or("No such project. Use a project id or its folder.")?;
        let state = args["state"].as_str().unwrap_or("open");
        let state = ListState::parse(state)
            .ok_or_else(|| format!("\"{state}\" is not a state to list: all, open, closed."))?;
        let result = self.block(
            self.ochre.issues_list(ListInput {
                state,
                project_id: Some(id),
                limit: args["limit"].as_u64().map(|n| n.clamp(1, 100)),
                query: args["query"]
                    .as_str()
                    .filter(|q| !q.is_empty())
                    .map(str::to_owned),
                labels: args["labels"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|l| l.as_str().map(str::to_owned))
                    .collect(),
                assignee: args["assignee"].as_str().map(str::to_owned),
                sort: if args["sort"] == "created" {
                    Sort::Created
                } else {
                    Sort::Updated
                },
                ..ListInput::default()
            }),
        );
        // A listing answers with what it could read; one that read nothing is a failure.
        if result.entries.is_empty()
            && let Some(problem) = result.errors.first()
        {
            return Err(format!("Could not list issues: {}", problem.message));
        }
        Ok(Value::Array(
            result
                .entries
                .iter()
                .filter_map(|e| serde_json::to_value(e).ok().map(camel))
                .collect(),
        ))
    }

    /// The forge a workflow's pull request call goes through for `host`.
    fn pr_forge(&self, root: &str, host: &str) -> std::sync::Arc<dyn crate::forge::Forge> {
        self.ochre
            .forge_in(Some(root.to_owned()).filter(|r| !r.is_empty()), host)
    }

    /// A change request as workflow files read it: GitHub's REST shape, whatever the host.
    fn neutral_pr(v: &crate::github_pr::PrView) -> Value {
        use crate::github::PrState;
        json!({
            "number": v.number, "title": v.title, "body": v.body, "html_url": v.url,
            "state": if v.state == PrState::Open { "open" } else { "closed" },
            "merged_at": (v.state == PrState::Merged).then_some("merged"),
            "draft": v.is_draft,
            "head": { "ref": v.head_branch, "sha": v.head_sha },
            "base": { "ref": v.base_branch },
            "user": { "login": v.author },
        })
    }

    /// `pullRequests.act` on a host other than GitHub, through its capabilities.
    fn neutral_act(
        &self,
        forge: &dyn crate::forge::Forge,
        root: &str,
        host: &str,
        repo: &str,
        number: u64,
        args: &Value,
    ) -> Result<Value, String> {
        let caps = forge.capabilities();
        let action = args["action"].as_str().unwrap_or("");
        let words = forge.kind().change_request();
        let allowed = match action {
            "merge" => caps.merge,
            "ready" => caps.ready,
            "draft" => caps.draft,
            "close" => caps.close,
            "reopen" => caps.reopen,
            "update-branch" => caps.update_branch,
            "enable-auto-merge" | "disable-auto-merge" => caps.auto_merge,
            "revert" => caps.revert,
            "delete-branch" => caps.delete_branch,
            "approve-workflows" => caps.approve_workflows,
            other => {
                return Err(format!(
                    "\"{other}\" is not an action on a {}: merge, ready, draft, close, reopen, update-branch, enable-auto-merge, disable-auto-merge, delete-branch, revert, approve-workflows.",
                    words.singular
                ));
            }
        };
        if !allowed {
            return Err(format!(
                "{} does not support \"{action}\" on a {}.",
                forge.kind().label(),
                words.singular
            ));
        }
        let head = || -> Result<String, String> {
            Ok(forge
                .pr_view(host, repo, number)?
                .head_sha
                .unwrap_or_default())
        };
        match action {
            "close" => forge.set_open(host, repo, number, false)?,
            "reopen" => forge.set_open(host, repo, number, true)?,
            "ready" | "draft" => forge.set_ready(host, repo, number, action == "ready")?,
            "update-branch" => forge.update_branch(host, repo, number, &head()?, true)?,
            "delete-branch" => forge.delete_branch(host, repo, number)?,
            "disable-auto-merge" => forge.disable_auto_merge(host, repo, number)?,
            "revert" => forge.revert_pull_request(host, repo, number)?,
            _ => forge.merge_pull_request(
                host,
                repo,
                number,
                &crate::github_pr::MergeRequest {
                    method: args["mergeMethod"].as_str().unwrap_or("merge").to_owned(),
                    auto: action == "enable-auto-merge",
                    expected_head_sha: head()?,
                    remove_agent_credits: self
                        .ochre
                        .folder_settings(std::path::Path::new(root))
                        .remove_agent_credits_on_merge,
                    stack: None,
                },
            )?,
        }
        Ok(Value::Null)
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

/// A serialized engine value with its keys in the camelCase workflow files read.
fn camel(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, v)| {
                    let mut out = String::with_capacity(key.len());
                    let mut upper = false;
                    for c in key.chars() {
                        if c == '_' {
                            upper = true;
                        } else if upper {
                            out.extend(c.to_uppercase());
                            upper = false;
                        } else {
                            out.push(c);
                        }
                    }
                    (out, camel(v))
                })
                .collect(),
        ),
        Value::Array(list) => Value::Array(list.into_iter().map(camel).collect()),
        other => other,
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
        let brief = r.brief.clone();
        let fail = |e: OchreError| StartError::Failed(e.to_string());
        if let Some(thread) = &r.thread {
            let id = ThreadId::from(thread.as_str());
            if !self.ochre.read(|s| s.threads.contains_key(&id)) {
                return Err(StartError::Unavailable(format!("thread {thread} is gone")));
            }
            self.block(self.ask(&id, &brief, r.returns.as_ref()))
                .map_err(fail)?;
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
        self.block(self.ask(&thread, &brief, r.returns.as_ref()))
            .map_err(fail)?;
        Ok(thread.to_string())
    }

    fn send_to_agent(&self, thread: &str, text: &str) -> Result<(), String> {
        // A correction is owed the same result, so it carries the schema the step declared.
        let id = ThreadId::from(thread);
        let schema = self.ochre.read(|s| {
            s.turns_of(&id)
                .filter_map(|t| t.output.schema.clone())
                .last()
        });
        self.block(self.ask(&id, text, schema.as_ref()))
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
                    // T3's `t3_submit_output`: the accepted value rides on the turn.
                    let output = last.output.value.clone();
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
            "issues.list" => self.tracker_issues_list(args),
            "pullRequests.list" => {
                let (id, host, repo, root) =
                    self.repo_of(args["project"].as_str().unwrap_or(""))?;
                let title = self
                    .ochre
                    .read(|s| s.projects.get(&id).map(|p| p.name.clone()))
                    .unwrap_or_default();
                let forge = self.pr_forge(&root, &host);
                let state = args["state"].as_str().unwrap_or("open");
                if forge.kind() != crate::forge::ForgeKind::GitHub {
                    let page = forge.search_pull_requests(
                        &host,
                        &repo,
                        state,
                        "all",
                        args["query"].as_str().filter(|q| !q.is_empty()),
                        args["limit"].as_u64().unwrap_or(30).min(100),
                        None,
                    )?;
                    let kind = forge.kind().key();
                    return Ok(Value::Array(
                        page.rows
                            .iter()
                            .map(|r| {
                                json!({
                                    "projectId": id, "projectTitle": title, "provider": kind,
                                    "host": host, "repository": repo, "number": r.number,
                                    "title": r.title, "url": r.url,
                                    "state": crate::github_pr::state_name(r.state),
                                    "isDraft": r.is_draft, "headBranch": r.head_branch,
                                    "baseBranch": r.base_branch, "createdAt": r.updated_at,
                                    "updatedAt": r.updated_at,
                                })
                            })
                            .collect(),
                    ));
                }
                let gh = self.gh(&root);
                let limit = args["limit"].as_u64().unwrap_or(30).min(100).to_string();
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
                let query =
                    ochre_wire::search_fold::fold_search(args["query"].as_str().unwrap_or(""));
                let rows: Vec<Value> = v
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter(|p| {
                                query.is_empty()
                                    || ochre_wire::search_fold::fold_search(
                                        p["title"].as_str().unwrap_or(""),
                                    )
                                    .contains(&query)
                            })
                            .map(|p| self.pr_row(p, &id, &title, &repo, &host))
                            .collect()
                    })
                    .unwrap_or_default();
                Ok(Value::Array(rows))
            }
            "issues.read" => {
                let r = self.issue_ref(args)?;
                let detail = self
                    .block(self.ochre.issue_detail(r))
                    .map_err(|e| format!("Could not read the issue: {}", e.detail()))?;
                Ok(camel(
                    serde_json::to_value(detail).map_err(|e| e.to_string())?,
                ))
            }
            "issues.comment" => {
                let r = self.issue_ref(&args["issue"])?;
                let body = args["body"].as_str().unwrap_or("").to_owned();
                self.block(self.ochre.issue_comment(r, body, None))
                    .map_err(|e| format!("Could not comment on the issue: {}", e.detail()))?;
                Ok(Value::Null)
            }
            "pullRequests.comment" => {
                let (host, repo, n, root) = self.address(&args["pr"])?;
                let forge = self.pr_forge(&root, &host);
                if forge.kind() != crate::forge::ForgeKind::GitHub {
                    let number: u64 = n
                        .parse()
                        .map_err(|_| "Not a change request number.".to_owned())?;
                    forge.comment(&host, &repo, number, args["body"].as_str().unwrap_or(""))?;
                    return Ok(Value::Null);
                }
                self.gh(&root).request(
                    &host,
                    "POST",
                    &format!("repos/{repo}/issues/{n}/comments"),
                    &[("body", args["body"].as_str().unwrap_or("").to_owned())],
                )?;
                Ok(Value::Null)
            }
            "issues.setState" => {
                let r = self.issue_ref(&args["issue"])?;
                let wanted = args["state"].as_str().unwrap_or("").to_owned();
                // A state is named as `read` lists it; `open` and `closed` mean the first state of
                // that kind.
                let detail = self
                    .block(self.ochre.issue_detail(r.clone()))
                    .map_err(|e| format!("Could not read the issue: {}", e.detail()))?;
                let name = detail
                    .states
                    .iter()
                    .find(|s| s.name == wanted)
                    .or_else(|| {
                        let category = match wanted.as_str() {
                            "open" => Some(crate::issues::Category::Open),
                            "closed" => Some(crate::issues::Category::Closed),
                            _ => None,
                        }?;
                        detail.states.iter().find(|s| s.category == category)
                    })
                    .map(|s| s.name.clone())
                    .ok_or_else(|| {
                        let names: Vec<&str> =
                            detail.states.iter().map(|s| s.name.as_str()).collect();
                        format!(
                            "\"{wanted}\" is not a state of this issue: {}.",
                            names.join(", ")
                        )
                    })?;
                self.block(self.ochre.issue_set_state(r, name))
                    .map_err(|e| format!("Could not change the issue's state: {}", e.detail()))?;
                Ok(Value::Null)
            }
            "issues.create" => {
                let id = self
                    .project_of(args["project"].as_str().unwrap_or(""))
                    .ok_or("No such project. Use a project id or its folder.")?;
                let scope = self
                    .block(self.ochre.issue_project_scope(id, None, None))
                    .map_err(|e| {
                        format!("Could not find the project's issue tracker: {}", e.detail())
                    })?;
                let names = |key: &str| -> Vec<String> {
                    args[key]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                };
                let created = self
                    .block(
                        self.ochre
                            .issue_create(crate::issues::service::CreateInput {
                                scope: crate::issues::service::ScopeRef {
                                    project_id: scope.project_id,
                                    tracker: scope.tracker,
                                    host: Some(scope.host),
                                    scope: scope.scope,
                                },
                                title: args["title"].as_str().unwrap_or("").to_owned(),
                                body: args["body"].as_str().unwrap_or("").to_owned(),
                                labels: names("labels"),
                                assignees: names("assignees"),
                            }),
                    )
                    .map_err(|e| format!("Could not file the issue: {}", e.detail()))?;
                Ok(
                    json!({ "key": created.key, "displayKey": created.display_key, "url": created.url }),
                )
            }
            "pullRequests.read" => {
                let (host, repo, n, root) = self.address(args)?;
                let forge = self.pr_forge(&root, &host);
                if forge.kind() != crate::forge::ForgeKind::GitHub {
                    let number: u64 = n
                        .parse()
                        .map_err(|_| "Not a change request number.".to_owned())?;
                    return Ok(Self::neutral_pr(&forge.pr_view(&host, &repo, number)?));
                }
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
                let forge = self.pr_forge(&root, &host);
                if forge.kind() != crate::forge::ForgeKind::GitHub {
                    let number: u64 = n
                        .parse()
                        .map_err(|_| "Not a change request number.".to_owned())?;
                    return self.neutral_act(&*forge, &root, &host, &repo, number, args);
                }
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
                    action @ ("ready" | "draft") => {
                        let number: u64 = n
                            .parse()
                            .map_err(|_| "Not a pull request number.".to_owned())?;
                        gh.set_ready(&host, &repo, number, action == "ready")?;
                    }
                    "update-branch" => {
                        gh.request(
                            &host,
                            "PUT",
                            &format!("repos/{repo}/pulls/{n}/update-branch"),
                            &[],
                        )?;
                    }
                    action @ ("delete-branch" | "enable-auto-merge" | "disable-auto-merge"
                    | "revert" | "approve-workflows") => {
                        let number: u64 = n
                            .parse()
                            .map_err(|_| "Not a pull request number.".to_owned())?;
                        // The head is read now, so the action names the commit it was asked about.
                        let head = || -> Result<String, String> {
                            let v = gh.request(
                                &host,
                                "GET",
                                &format!("repos/{repo}/pulls/{number}"),
                                &[],
                            )?;
                            Ok(v["head"]["sha"].as_str().unwrap_or_default().to_owned())
                        };
                        match action {
                            "delete-branch" => gh.delete_branch(&host, &repo, number)?,
                            "disable-auto-merge" => gh.disable_auto_merge(&host, &repo, number)?,
                            "revert" => gh.revert_pull_request(&host, &repo, number)?,
                            "approve-workflows" => {
                                gh.approve_workflows(&host, &repo, number, &head()?)?;
                            }
                            _ => gh.merge_pull_request(
                                &host,
                                &repo,
                                number,
                                &crate::github_pr::MergeRequest {
                                    method: args["mergeMethod"]
                                        .as_str()
                                        .unwrap_or("merge")
                                        .to_owned(),
                                    auto: true,
                                    expected_head_sha: head()?,
                                    remove_agent_credits: false,
                                    stack: None,
                                },
                            )?,
                        }
                    }
                    other => {
                        return Err(format!(
                            "\"{other}\" is not an action on a pull request: merge, ready, draft, close, reopen, update-branch, enable-auto-merge, disable-auto-merge, delete-branch, revert, approve-workflows."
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
                let kind = self.pr_forge(&root, &host).kind();
                let read = self
                    .pr_forge(&root, &host)
                    .watch_read(&host, &repo, number)?;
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
                    "url": crate::pr_watch::change_request_url(kind, &host, &repo, number),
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
        let _ = self.inner.workflows.set(engine.downgrade());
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
    pub fn workflows(&self) -> Option<Engine> {
        self.inner.workflows.get()?.upgrade()
    }

    /// The engine, or why workflows are not available.
    pub fn workflows_on(&self) -> Result<Engine, String> {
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
        if !id.contains('.') {
            return None;
        }
        // T3 refuses a workflow hook under the same `webhookTasks` limit as a task's, before
        // looking the hook up, so a blocked hook neither runs nor records a delivery.
        if self
            .managed_policy()
            .denied_by(crate::policy::Capability::WebhookTasks)
            .is_some()
        {
            return Some(HookAnswer {
                status: 403,
                body: json!({ "error": "blocked_by_policy" }),
                outcome: "blocked_by_policy",
            });
        }
        Some(engine.webhook(id, token, &request))
    }
}
