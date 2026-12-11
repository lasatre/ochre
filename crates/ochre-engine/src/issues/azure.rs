//! Azure DevOps work items as an issue tracker (T3's `AzureDevOpsIssueTracker.ts`,
//! `azureDevOpsIssueJson.ts`), over `az`. Work items belong to a project, so the scope is
//! `organization/project` and every call names the organization. Listing is a WIQL query paged
//! by a `(changedDate, id)` keyset cursor, since WIQL has no offset. A work item's state is open
//! or closed by its state category; its type picks its own states and where its text lives
//! (a Bug keeps Repro Steps where other types keep a Description).
//! Not ported: reactions on comments (the capability is off) and the timeline's reference rows.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::{
    Actor, AssigneeCandidate, Candidates, Capabilities, Comment, CommentsPage, Create, Created,
    Detail, Event, Involvement, Label, LabelCandidate, LinkedPullRequest, ListQuery, ListState,
    Page, Reason, State, Summary, TResult, Target, Tracker, TrackerError, Update,
    ViewerPermissions, trimmed,
};
use crate::forge::azure::{Az, TextArg};
use crate::forge::{AZURE_MISSING_TOOL, AZURE_NOT_AUTHENTICATED, ForgeError, ForgeErrorReason};

const KIND: &str = super::AZURE;
const API_VERSION: &str = "7.1";
const COMMENTS_VERSION: &str = "7.1-preview.4";
const PAGE: usize = 100;
const LINKED_PULL_REQUEST_LIMIT: usize = 10;
/// Which work item type a new issue is filed as, in order of preference across the stock processes.
const CREATE_TYPES: [&str; 5] = ["Issue", "Bug", "Task", "User Story", "Product Backlog Item"];
const LIST_FIELDS: [&str; 11] = [
    "System.Id",
    "System.Title",
    "System.State",
    "System.CreatedDate",
    "System.ChangedDate",
    "System.CreatedBy",
    "System.AssignedTo",
    "System.CommentCount",
    "System.Tags",
    "System.TeamProject",
    "Microsoft.VSTS.Common.ClosedDate",
];
const FINISHED_CATEGORIES: [&str; 3] = ["Resolved", "Completed", "Removed"];
/// The finished states of Azure's stock processes, for a project whose types report none.
const STOCK_CLOSED: [&str; 5] = ["closed", "done", "removed", "resolved", "completed"];
const STOCK_STATES: [(&str, bool); 8] = [
    ("New", false),
    ("To Do", false),
    ("Active", false),
    ("Doing", false),
    ("Resolved", true),
    ("Done", true),
    ("Closed", true),
    ("Removed", true),
];

const CAPABILITIES: Capabilities = Capabilities {
    create: true,
    edit: true,
    comment: true,
    labels: true,
    assignees: true,
    linked_pull_requests: true,
    events: true,
    search: true,
    internal_comments: false,
    reactions: false,
};

pub struct AzureTracker {
    pub az: Option<PathBuf>,
    pub cwd: PathBuf,
}

type Scope = (String, String);

fn fail(operation: &'static str, e: ForgeError) -> TrackerError {
    let (reason, detail) = match e.reason {
        ForgeErrorReason::MissingTool => (Reason::MissingTool, AZURE_MISSING_TOOL.to_owned()),
        ForgeErrorReason::Unauthenticated => {
            (Reason::Unauthenticated, AZURE_NOT_AUTHENTICATED.to_owned())
        }
        ForgeErrorReason::RateLimited => (Reason::RateLimited, e.message),
        // A work item type a process lacks is said as it was, so a create tries the next one.
        ForgeErrorReason::NotFound if e.message.to_lowercase().contains("work item type") => {
            (Reason::NotFound, e.message)
        }
        ForgeErrorReason::NotFound => (
            Reason::NotFound,
            "Azure DevOps could not find the requested work item.".to_owned(),
        ),
        _ => (Reason::Failed, e.message),
    };
    TrackerError::new(KIND, operation, reason, detail)
}

fn invalid(operation: &'static str, detail: &str) -> TrackerError {
    TrackerError::failed(KIND, operation, detail)
}

fn not_found(operation: &'static str) -> TrackerError {
    TrackerError::not_found(
        KIND,
        operation,
        "Azure DevOps could not find the requested work item.",
    )
}

/// The organization's address and the project of a scope (`organization/project`; a legacy
/// organization is its hostname, so its scope may be the project alone).
fn parse_scope(host: &str, scope: &str, op: &'static str) -> TResult<Scope> {
    let parts: Vec<&str> = scope
        .split('/')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let bad = || invalid(op, "A project was named that Azure DevOps cannot address.");
    // `az` replaces a value starting with `@` by the contents of that local file.
    if parts.iter().any(|p| p.starts_with('@')) {
        return Err(bad());
    }
    let host = host.to_ascii_lowercase();
    if host.ends_with(".visualstudio.com") {
        let project = match parts.as_slice() {
            [p] => *p,
            [c, p] if c.eq_ignore_ascii_case("defaultcollection") => *p,
            _ => return Err(bad()),
        };
        return Ok((format!("https://{host}"), project.to_owned()));
    }
    match parts.as_slice() {
        [org, project] => Ok((
            format!("https://dev.azure.com/{org}"),
            (*project).to_owned(),
        )),
        _ => Err(bad()),
    }
}

fn actor(v: &Value) -> Option<Actor> {
    if let Some(s) = v.as_str() {
        return Some(Actor {
            login: trimmed(&json!(s))?,
            name: None,
            avatar_url: None,
            is_bot: false,
        });
    }
    Some(Actor {
        login: trimmed(&v["uniqueName"]).or_else(|| trimmed(&v["displayName"]))?,
        name: trimmed(&v["displayName"]),
        avatar_url: trimmed(&v["imageUrl"]),
        is_bot: false,
    })
}

/// Azure keeps tags as one `; `-separated string, with no colour anywhere.
fn labels(tags: &Value) -> Vec<Label> {
    let mut seen: Vec<String> = vec![];
    for t in tags.as_str().unwrap_or_default().split(';') {
        let t = t.trim();
        if !t.is_empty() && !seen.iter().any(|s| s == t) {
            seen.push(t.to_owned());
        }
    }
    seen.into_iter()
        .map(|name| Label { name, color: None })
        .collect()
}

/// A browser address from the work item's REST address.
fn browser_url(api: &str, id: u64, project: &str) -> Option<String> {
    let u = url::Url::parse(api).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    let segs: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    if !segs.iter().any(|s| s.eq_ignore_ascii_case("_apis")) {
        return None;
    }
    let base = if host.ends_with(".visualstudio.com") {
        u.origin().ascii_serialization()
    } else {
        format!("{}/{}", u.origin().ascii_serialization(), segs.first()?)
    };
    let project = url::form_urlencoded::byte_serialize(project.as_bytes())
        .collect::<String>()
        .replace('+', "%20");
    Some(format!("{base}/{project}/_workitems/edit/{id}"))
}

fn is_closed(name: &str, closed: &[String]) -> bool {
    closed.iter().any(|c| c.eq_ignore_ascii_case(name))
}

fn state_of(name: &str, closed: &[String]) -> State {
    let name = if name.trim().is_empty() {
        "New"
    } else {
        name.trim()
    };
    if is_closed(name, closed) {
        State::closed(name, None)
    } else {
        State::open(name)
    }
}

/// A project's finished states, from its work item types' state categories: custom processes
/// name their own columns, so the category says whether one is finished.
fn closed_names(types: &Value) -> Vec<String> {
    let names: Vec<String> = types["value"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|t| t["states"].as_array().into_iter().flatten())
        .filter(|s| FINISHED_CATEGORIES.contains(&s["category"].as_str().unwrap_or_default()))
        .filter_map(|s| s["name"].as_str().map(str::to_lowercase))
        .collect();
    if names.is_empty() {
        STOCK_CLOSED.map(str::to_owned).to_vec()
    } else {
        names
    }
}

fn summary(host: &str, scope: &str, item: &Value, closed: &[String]) -> Option<Summary> {
    let id = item["id"].as_u64().filter(|i| *i > 0)?;
    let f = &item["fields"];
    let created = trimmed(&f["System.CreatedDate"])?;
    let project = trimmed(&f["System.TeamProject"])?;
    Some(Summary {
        tracker: KIND.to_owned(),
        host: host.to_owned(),
        scope: scope.to_owned(),
        key: id.to_string(),
        display_key: format!("#{id}"),
        title: trimmed(&f["System.Title"])?,
        url: browser_url(item["url"].as_str().unwrap_or_default(), id, &project)?,
        author: actor(&f["System.CreatedBy"]),
        state: state_of(f["System.State"].as_str().unwrap_or_default(), closed),
        updated_at: trimmed(&f["System.ChangedDate"]).unwrap_or_else(|| created.clone()),
        created_at: created,
        closed_at: trimmed(&f["Microsoft.VSTS.Common.ClosedDate"]),
        assignees: actor(&f["System.AssignedTo"]).into_iter().collect(),
        labels: labels(&f["System.Tags"]),
        comment_count: f["System.CommentCount"].as_u64().unwrap_or(0),
    })
}

/// A Bug has Repro Steps where other types have a Description.
fn body_field(f: &Value) -> &'static str {
    let bug = f["System.WorkItemType"]
        .as_str()
        .is_some_and(|t| t.eq_ignore_ascii_case("bug"));
    if trimmed(&f["System.Description"]).is_none()
        && (bug || trimmed(&f["Microsoft.VSTS.TCM.ReproSteps"]).is_some())
    {
        "Microsoft.VSTS.TCM.ReproSteps"
    } else {
        "System.Description"
    }
}

/// The pull request number an `ArtifactLink` relation names.
fn pull_request_number(rel: &Value) -> Option<u64> {
    if rel["rel"].as_str()? != "ArtifactLink" {
        return None;
    }
    let id = rel["url"]
        .as_str()?
        .strip_prefix("vstfs:///Git/PullRequestId/")?
        .replace("%2F", "/")
        .replace("%2f", "/");
    let last = id.rsplit('/').next()?;
    (!last.is_empty()
        && last.len() <= 10
        && !last.starts_with('0')
        && last.bytes().all(|b| b.is_ascii_digit()))
    .then(|| last.parse().ok())
    .flatten()
}

impl AzureTracker {
    fn az(&self) -> Az {
        Az {
            binary: self.az.clone(),
            cwd: self.cwd.clone(),
        }
    }

    fn run(&self, args: Vec<String>, op: &'static str) -> TResult<Value> {
        let mut full = args;
        full.extend(["--only-show-errors", "--output", "json"].map(str::to_owned));
        let out = self.az().run(&full).map_err(|e| fail(op, e))?;
        let out = out.trim();
        if out.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(out)
            .map_err(|_| invalid(op, "Azure DevOps returned an invalid response."))
    }

    /// A `wit` REST route, addressed by resource and route parameters; a body goes through a
    /// file, which is the only way `az devops invoke` takes one.
    #[allow(clippy::too_many_arguments)]
    fn invoke(
        &self,
        scope: &Scope,
        resource: &str,
        route: &[String],
        query: &[String],
        method: Option<&str>,
        version: &str,
        body: Option<&Value>,
        op: &'static str,
    ) -> TResult<Value> {
        let mut args: Vec<String> = [
            "devops",
            "invoke",
            "--detect",
            "false",
            "--organization",
            &scope.0,
            "--area",
            "wit",
            "--resource",
            resource,
            "--api-version",
            version,
            "--route-parameters",
        ]
        .map(str::to_owned)
        .into();
        args.push(format!("project={}", scope.1));
        args.extend(route.iter().cloned());
        if !query.is_empty() {
            args.push("--query-parameters".to_owned());
            args.extend(query.iter().cloned());
        }
        if let Some(m) = method {
            args.extend(["--http-method".to_owned(), m.to_owned()]);
        }
        let file = body
            .map(|b| {
                let path = std::env::temp_dir().join(format!(
                    "ochre-az-issue-{}-{}.json",
                    std::process::id(),
                    uuid::Uuid::now_v7()
                ));
                std::fs::write(&path, b.to_string()).map(|()| path)
            })
            .transpose()
            .map_err(|_| invalid(op, "Could not write the Azure DevOps request body."))?;
        if let Some(f) = &file {
            args.extend([
                "--in-file".to_owned(),
                f.display().to_string(),
                "--media-type".to_owned(),
                "application/json".to_owned(),
            ]);
        }
        let out = self.run(args, op);
        if let Some(f) = file {
            let _ = std::fs::remove_file(f);
        }
        out
    }

    fn types(&self, s: &Scope) -> Value {
        self.invoke(
            s,
            "workitemtypes",
            &[],
            &[],
            None,
            API_VERSION,
            None,
            "getIssue",
        )
        .unwrap_or(Value::Null)
    }

    fn work_item(&self, t: &Target, op: &'static str) -> TResult<(Value, Scope)> {
        let scope = parse_scope(&t.host, &t.scope, op)?;
        let id: u64 = t
            .key
            .parse()
            .ok()
            .filter(|n| *n >= 1)
            .ok_or_else(|| not_found(op))?;
        let v = self.run(
            [
                "boards",
                "work-item",
                "show",
                "--detect",
                "false",
                "--organization",
                &scope.0,
                "--id",
                &id.to_string(),
                "--expand",
                "all",
            ]
            .map(str::to_owned)
            .into(),
            op,
        )?;
        if v["id"].as_u64().is_none() {
            return Err(not_found(op));
        }
        Ok((v, scope))
    }

    fn comments_page(
        &self,
        t: &Target,
        cursor: Option<&str>,
        op: &'static str,
    ) -> TResult<CommentsPage> {
        let scope = parse_scope(&t.host, &t.scope, op)?;
        let mut query = vec!["$top=50".to_owned(), "order=desc".to_owned()];
        if let Some(c) = cursor {
            query.push(format!("continuationToken={c}"));
        }
        let page = self.invoke(
            &scope,
            "comments",
            &[format!("workItemId={}", t.key)],
            &query,
            None,
            COMMENTS_VERSION,
            None,
            op,
        )?;
        let mut comments: Vec<Comment> = page["comments"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["isDeleted"].as_bool() != Some(true))
            .filter_map(|c| {
                Some(Comment {
                    id: c["id"].as_u64()?.to_string(),
                    author: actor(&c["createdBy"]),
                    body: c["text"].as_str().unwrap_or_default().to_owned(),
                    created_at: trimmed(&c["createdDate"])?,
                    url: None,
                    internal: false,
                    reactions: None,
                })
            })
            .collect();
        // Newest page first on the wire, oldest first on screen.
        comments.reverse();
        Ok(CommentsPage {
            comments,
            next_cursor: trimmed(&page["continuationToken"]),
        })
    }
}

fn wiql(q: &ListQuery, closed: &[String], project: &str) -> String {
    let quote = |s: &str| s.replace('\'', "''");
    let mut clauses = vec![format!("[System.TeamProject] = '{}'", quote(project))];
    let names = closed
        .iter()
        .map(|c| format!("'{}'", quote(c)))
        .collect::<Vec<_>>()
        .join(", ");
    match q.state {
        ListState::Open => clauses.push(format!("[System.State] NOT IN ({names})")),
        ListState::Closed => clauses.push(format!("[System.State] IN ({names})")),
        ListState::All => {}
    }
    match q.whose.involvement {
        Involvement::Assigned => clauses.push("[System.AssignedTo] = @Me".to_owned()),
        Involvement::Authored => clauses.push("[System.CreatedBy] = @Me".to_owned()),
        _ => {}
    }
    if let Some(a) = &q.assignee {
        clauses.push(format!("[System.AssignedTo] = '{}'", quote(a)));
    }
    if let Some(t) = q.query.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        clauses.push(format!("[System.Title] CONTAINS '{}'", quote(t)));
    }
    for l in &q.labels {
        clauses.push(format!("[System.Tags] CONTAINS '{}'", quote(l)));
    }
    // The keyset cursor is `changedDate|id` of the last row the previous page delivered.
    if let Some((at, id)) = q.cursor.as_deref().and_then(|c| c.split_once('|')) {
        let at = quote(at);
        clauses.push(format!(
            "([System.ChangedDate] < '{at}' OR ([System.ChangedDate] = '{at}' AND [System.Id] < {}))",
            id.parse::<u64>().unwrap_or(0)
        ));
    }
    let order = if q.sort == super::Sort::Created {
        "[System.CreatedDate]"
    } else {
        "[System.ChangedDate]"
    };
    format!(
        "SELECT [System.Id] FROM WorkItems WHERE {} ORDER BY {order} DESC, [System.Id] DESC",
        clauses.join(" AND ")
    )
}

impl Tracker for AzureTracker {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }

    fn viewer(&self, _host: &str) -> TResult<String> {
        let v = self.run(
            ["account", "show", "--query", "user"]
                .map(str::to_owned)
                .into(),
            "getViewer",
        )?;
        trimmed(&v["name"]).ok_or_else(|| {
            invalid(
                "getViewer",
                "Azure DevOps did not name the signed-in account.",
            )
        })
    }

    fn list(&self, q: &ListQuery) -> TResult<Page> {
        let scope = parse_scope(&q.host, &q.scope, "listIssues")?;
        let limit = q.limit.clamp(1, PAGE as u64) as usize;
        let closed = closed_names(&self.types(&scope));
        let ids = self.invoke(
            &scope,
            "wiql",
            &[],
            &[
                format!("$top={}", limit + 1),
                "timePrecision=true".to_owned(),
            ],
            Some("POST"),
            API_VERSION,
            Some(&json!({ "query": wiql(q, &closed, &scope.1) })),
            "listIssues",
        )?;
        let ids: Vec<u64> = ids["workItems"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|w| w["id"].as_u64())
            .collect();
        let more = ids.len() > limit;
        let ids: Vec<u64> = ids.into_iter().take(limit).collect();
        if ids.is_empty() {
            return Ok(Page::default());
        }
        let batch = self.invoke(
            &scope,
            "workitemsbatch",
            &[],
            &[],
            Some("POST"),
            API_VERSION,
            Some(&json!({ "ids": ids, "fields": LIST_FIELDS })),
            "listIssues",
        )?;
        // The batch answers in its own order; the query's order is the one shown.
        let rows = batch["value"].as_array().cloned().unwrap_or_default();
        let items: Vec<Summary> = ids
            .iter()
            .filter_map(|id| rows.iter().find(|r| r["id"].as_u64() == Some(*id)))
            .filter_map(|r| summary(&q.host, &q.scope, r, &closed))
            .collect();
        let next_cursor = items
            .last()
            .filter(|_| more)
            .map(|s| format!("{}|{}", s.updated_at, s.key));
        Ok(Page { items, next_cursor })
    }

    fn issue(&self, t: &Target) -> TResult<Detail> {
        let (raw, scope) = self.work_item(t, "getIssue")?;
        let types = self.types(&scope);
        let closed = closed_names(&types);
        let s = summary(&t.host, &t.scope, &raw, &closed).ok_or_else(|| not_found("getIssue"))?;
        let f = &raw["fields"];
        let kind = f["System.WorkItemType"].as_str().map(str::to_lowercase);
        let own: Vec<State> = types["value"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|ty| ty["name"].as_str().map(str::to_lowercase) == kind)
            .map(|ty| {
                ty["states"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|st| {
                        let name = st["name"].as_str()?.trim().to_owned();
                        let finished = FINISHED_CATEGORIES
                            .contains(&st["category"].as_str().unwrap_or_default());
                        Some(if finished {
                            State::closed(&name, None)
                        } else {
                            State::open(&name)
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut states = if own.is_empty() {
            STOCK_STATES
                .iter()
                .map(|(n, c)| {
                    if *c {
                        State::closed(n, None)
                    } else {
                        State::open(n)
                    }
                })
                .collect()
        } else {
            own
        };
        if !states.iter().any(|st| st.name == s.state.name) {
            states.push(s.state.clone());
        }
        let page = self.comments_page(t, None, "getIssue")?;
        let updates = self
            .invoke(
                &scope,
                "updates",
                &[format!("workItemId={}", t.key)],
                &["$top=200".to_owned()],
                None,
                API_VERSION,
                None,
                "getIssue",
            )
            .unwrap_or(Value::Null);
        let events: Vec<Event> = updates["value"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|u| update_events(u, &closed))
            .collect();
        let mut links: Vec<LinkedPullRequest> = vec![];
        for n in raw["relations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(pull_request_number)
            .take(LINKED_PULL_REQUEST_LIMIT)
        {
            let pr = self.run(
                [
                    "repos",
                    "pr",
                    "show",
                    "--detect",
                    "false",
                    "--organization",
                    &scope.0,
                    "--id",
                    &n.to_string(),
                ]
                .map(str::to_owned)
                .into(),
                "getIssue",
            );
            if let Ok(pr) = pr
                && let Some(cr) = crate::forge::azure::change_request(&pr)
            {
                links.push(LinkedPullRequest {
                    repository: trimmed(&pr["repository"]["name"]).unwrap_or_default(),
                    number: n,
                    title: cr.title.clone(),
                    url: cr.url.clone(),
                    state: match cr.state {
                        crate::github::PrState::Merged => "merged",
                        crate::github::PrState::Closed => "closed",
                        crate::github::PrState::Open => "open",
                    }
                    .to_owned(),
                    is_draft: cr.is_draft,
                    closes_issue: false,
                });
            }
        }
        Ok(Detail {
            viewer: self.viewer(&t.host).ok(),
            // Azure states no permission anywhere `az boards` reaches; controls stay live and a
            // viewer who may not use one is told so by Azure.
            viewer_permissions: ViewerPermissions::everything(),
            states,
            body: f[body_field(f)].as_str().unwrap_or_default().to_owned(),
            comments: page.comments,
            comments_cursor: page.next_cursor,
            events,
            linked_pull_requests: links,
            summary: s,
            ..Detail::default()
        })
    }

    fn comments(&self, t: &Target, cursor: &str) -> TResult<CommentsPage> {
        self.comments_page(t, Some(cursor), "getComments")
    }

    fn create(&self, c: &Create) -> TResult<Created> {
        let (org, project) = parse_scope(&c.host, &c.scope, "create")?;
        let title = TextArg::new("--title", &c.title)
            .map_err(|_| invalid("create", "Could not prepare the title."))?;
        let body = TextArg::new("--description", &c.body)
            .map_err(|_| invalid("create", "Could not prepare the body."))?;
        let mut last = None;
        for kind in CREATE_TYPES {
            let mut args: Vec<String> = [
                "boards",
                "work-item",
                "create",
                "--detect",
                "false",
                "--organization",
                &org,
                "--project",
                &project,
                "--type",
                kind,
            ]
            .map(str::to_owned)
            .into();
            args.extend([title.arg.clone(), body.arg.clone()]);
            if let Some(a) = c.assignees.first() {
                args.extend(["--assigned-to".to_owned(), a.clone()]);
            }
            if !c.labels.is_empty() {
                args.extend([
                    "--fields".to_owned(),
                    format!("System.Tags={}", c.labels.join("; ")),
                ]);
            }
            match self.run(args, "create") {
                Ok(v) => {
                    let id = v["id"]
                        .as_u64()
                        .ok_or_else(|| invalid("create", "Azure DevOps returned no work item."))?;
                    return Ok(Created {
                        key: id.to_string(),
                        display_key: format!("#{id}"),
                        url: browser_url(v["url"].as_str().unwrap_or_default(), id, &project)
                            .unwrap_or_default(),
                    });
                }
                // A process without this type: the next stock one is tried.
                Err(e) if e.detail.to_lowercase().contains("work item type") => last = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last.unwrap_or_else(|| {
            invalid(
                "create",
                "This project has no work item type Ochre can file an issue as.",
            )
        }))
    }

    fn comment(&self, t: &Target, body: &str, _audience: Option<&str>) -> TResult<()> {
        let scope = parse_scope(&t.host, &t.scope, "comment")?;
        self.invoke(
            &scope,
            "comments",
            &[format!("workItemId={}", t.key)],
            &[],
            Some("POST"),
            COMMENTS_VERSION,
            Some(&json!({ "text": body })),
            "comment",
        )
        .map(drop)
    }

    fn update(&self, t: &Target, u: &Update) -> TResult<()> {
        let (item, (org, _)) = self.work_item(t, "update")?;
        let mut args: Vec<String> = [
            "boards",
            "work-item",
            "update",
            "--detect",
            "false",
            "--organization",
            &org,
            "--id",
            &t.key,
        ]
        .map(str::to_owned)
        .into();
        let mut guards: Vec<TextArg> = vec![];
        if let Some(title) = &u.title {
            let a = TextArg::new("--title", title)
                .map_err(|_| invalid("update", "Could not prepare the title."))?;
            args.push(a.arg.clone());
            guards.push(a);
        }
        if let Some(text) = &u.body {
            if body_field(&item["fields"]) == "Microsoft.VSTS.TCM.ReproSteps" {
                args.extend([
                    "--fields".to_owned(),
                    format!("Microsoft.VSTS.TCM.ReproSteps={text}"),
                ]);
            } else {
                let a = TextArg::new("--description", text)
                    .map_err(|_| invalid("update", "Could not prepare the body."))?;
                args.push(a.arg.clone());
                guards.push(a);
            }
        }
        if let Some(l) = &u.labels {
            args.extend([
                "--fields".to_owned(),
                format!("System.Tags={}", l.join("; ")),
            ]);
        }
        if let Some(a) = &u.assignees {
            args.extend([
                "--assigned-to".to_owned(),
                a.first().cloned().unwrap_or_default(),
            ]);
        }
        let out = self.run(args, "update").map(drop);
        drop(guards);
        out
    }

    fn set_state(&self, t: &Target, state: &str) -> TResult<()> {
        let (_, (org, _)) = self.work_item(t, "setState")?;
        self.run(
            [
                "boards",
                "work-item",
                "update",
                "--detect",
                "false",
                "--organization",
                &org,
                "--id",
                &t.key,
                "--state",
                state,
            ]
            .map(str::to_owned)
            .into(),
            "setState",
        )
        .map(drop)
    }

    fn candidates(&self, host: &str, scope: &str, _query: Option<&str>) -> TResult<Candidates> {
        let s = parse_scope(host, scope, "listCandidates")?;
        let tags = self.invoke(
            &s,
            "tags",
            &[],
            &[],
            None,
            API_VERSION,
            None,
            "listCandidates",
        )?;
        let teams = self
            .run(
                [
                    "devops",
                    "team",
                    "list",
                    "--detect",
                    "false",
                    "--organization",
                    &s.0,
                    "--project",
                    &s.1,
                ]
                .map(str::to_owned)
                .into(),
                "listCandidates",
            )
            .unwrap_or(Value::Null);
        let mut assignees: Vec<AssigneeCandidate> = vec![];
        for team in teams.as_array().into_iter().flatten().take(3) {
            let Some(id) = team["id"].as_str() else {
                continue;
            };
            let members = self
                .run(
                    [
                        "devops",
                        "team",
                        "list-member",
                        "--detect",
                        "false",
                        "--organization",
                        &s.0,
                        "--project",
                        &s.1,
                        "--team",
                        id,
                    ]
                    .map(str::to_owned)
                    .into(),
                    "listCandidates",
                )
                .unwrap_or(Value::Null);
            for m in members.as_array().into_iter().flatten() {
                let i = &m["identity"];
                if i["isContainer"].as_bool() == Some(true) {
                    continue;
                }
                if let Some(a) = actor(i)
                    && !assignees.iter().any(|x| x.id == a.login)
                {
                    assignees.push(AssigneeCandidate {
                        id: a.login.clone(),
                        actor: a,
                    });
                }
            }
        }
        Ok(Candidates {
            labels: tags["value"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| {
                    Some(LabelCandidate {
                        name: trimmed(&t["name"])?,
                        color: None,
                        description: None,
                    })
                })
                .collect(),
            assignees,
            assignee_search: false,
            truncated: false,
        })
    }
}

/// One revision's field changes as timeline events.
fn update_events(u: &Value, closed: &[String]) -> Vec<Event> {
    let id = u["id"].as_u64().unwrap_or(0);
    let at = trimmed(&u["fields"]["System.ChangedDate"]["newValue"])
        .or_else(|| trimmed(&u["revisedDate"]))
        .unwrap_or_default();
    let who = actor(&u["revisedBy"]);
    let mut out = vec![];
    let mut push = |kind: &str, detail: Option<String>| {
        out.push(Event {
            id: format!("{id}:{kind}"),
            kind: kind.to_owned(),
            actor: who.clone(),
            created_at: at.clone(),
            detail,
            reference: None,
        });
    };
    let f = &u["fields"];
    if let Some(new) = f["System.State"]["newValue"].as_str() {
        let was = f["System.State"]["oldValue"]
            .as_str()
            .is_some_and(|o| is_closed(o, closed));
        match (was, is_closed(new, closed)) {
            (false, true) => push("closed", Some(new.to_owned())),
            (true, false) => push("reopened", Some(new.to_owned())),
            _ => push("state-changed", Some(new.to_owned())),
        }
    }
    if let Some(new) = f["System.Title"]["newValue"].as_str() {
        push("renamed", Some(new.to_owned()));
    }
    if f["System.Tags"].is_object() {
        let old = labels(&f["System.Tags"]["oldValue"]);
        let new = labels(&f["System.Tags"]["newValue"]);
        for l in new.iter().filter(|l| !old.contains(l)) {
            push("labeled", Some(l.name.clone()));
        }
        for l in old.iter().filter(|l| !new.contains(l)) {
            push("unlabeled", Some(l.name.clone()));
        }
    }
    if f["System.AssignedTo"].is_object() {
        if let Some(a) = actor(&f["System.AssignedTo"]["newValue"]) {
            push("assigned", Some(a.login));
        } else if let Some(a) = actor(&f["System.AssignedTo"]["oldValue"]) {
            push("unassigned", Some(a.login));
        }
    }
    out
}

/// `(host, organization/project, number)` of a work item link.
pub fn parse_issue_url(link: &str) -> Option<(String, String, String)> {
    let u = url::Url::parse(link.trim()).ok()?;
    if u.scheme() != "https" {
        return None;
    }
    let host = u.host_str()?.to_ascii_lowercase();
    let decode = |s: &str| {
        url::form_urlencoded::parse(s.replace('+', "%2B").as_bytes())
            .next()
            .map(|p| p.0.into_owned())
            .unwrap_or_default()
    };
    let segs: Vec<String> = u
        .path_segments()?
        .filter(|s| !s.is_empty())
        .map(decode)
        .collect();
    let at = segs.iter().position(|s| s == "_workitems")?;
    if segs.get(at + 1).map(String::as_str) != Some("edit") {
        return None;
    }
    let key = segs.get(at + 2)?;
    if key.is_empty() || key.starts_with('0') || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let scope = if host == "dev.azure.com" && at == 2 {
        format!("{}/{}", segs[0], segs[1])
    } else if host.ends_with(".visualstudio.com") && (at == 1 || at == 2) {
        // On legacy hosts the default collection is optional in a work item URL.
        segs[at - 1].clone()
    } else {
        return None;
    };
    Some((host, scope.to_lowercase(), key.clone()))
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn scopes_name_the_organization_and_project() {
        assert_eq!(
            parse_scope("dev.azure.com", "acme/proj", "x").unwrap(),
            ("https://dev.azure.com/acme".to_owned(), "proj".to_owned())
        );
        assert_eq!(
            parse_scope("acme.visualstudio.com", "DefaultCollection/proj", "x")
                .unwrap()
                .1,
            "proj"
        );
        assert_eq!(
            parse_scope("acme.visualstudio.com", "proj", "x").unwrap().0,
            "https://acme.visualstudio.com"
        );
        assert!(parse_scope("dev.azure.com", "acme/@file", "x").is_err());
        assert!(parse_scope("dev.azure.com", "acme", "x").is_err());
    }

    #[test]
    fn states_come_from_categories_and_stock_names_stand_in() {
        let types = json!({ "value": [{ "name": "Bug", "states": [
            { "name": "New", "category": "Proposed" }, { "name": "Fixed", "category": "Resolved" },
            { "name": "Gone", "category": "Removed" }] }] });
        let closed = closed_names(&types);
        assert_eq!(closed, ["fixed", "gone"]);
        assert_eq!(state_of("Fixed", &closed), State::closed("Fixed", None));
        assert_eq!(state_of("New", &closed), State::open("New"));
        assert!(closed_names(&Value::Null).contains(&"done".to_owned()));
    }

    #[test]
    fn a_work_item_reads_title_tags_assignee_and_a_browser_url() {
        let item = json!({ "id": 12, "url": "https://dev.azure.com/acme/_apis/wit/workItems/12", "fields": {
            "System.Title": "Fix it", "System.State": "Active", "System.CreatedDate": "2026-12-01T00:00:00Z",
            "System.ChangedDate": "2026-12-02T00:00:00Z", "System.TeamProject": "My Proj",
            "System.CreatedBy": { "displayName": "Tess", "uniqueName": "tess@x.com" },
            "System.AssignedTo": { "displayName": "Al", "uniqueName": "al@x.com" },
            "System.Tags": "bug; ui; bug", "System.CommentCount": 3 } });
        let s = summary(
            "dev.azure.com",
            "acme/My Proj",
            &item,
            &closed_names(&Value::Null),
        )
        .unwrap();
        assert_eq!(
            s.url,
            "https://dev.azure.com/acme/My%20Proj/_workitems/edit/12"
        );
        assert_eq!(
            s.labels.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(),
            ["bug", "ui"]
        );
        assert_eq!(s.assignees[0].login, "al@x.com");
        assert_eq!(
            (s.comment_count, s.state.category),
            (3, super::super::Category::Open)
        );
        assert_eq!(
            body_field(&json!({ "System.WorkItemType": "Bug" })),
            "Microsoft.VSTS.TCM.ReproSteps"
        );
        assert_eq!(
            body_field(&json!({ "System.WorkItemType": "Task", "System.Description": "x" })),
            "System.Description"
        );
    }

    #[test]
    fn pull_request_links_and_issue_urls_are_read() {
        let rel =
            json!({ "rel": "ArtifactLink", "url": "vstfs:///Git/PullRequestId/proj%2Frepo%2F42" });
        assert_eq!(pull_request_number(&rel), Some(42));
        assert_eq!(
            pull_request_number(&json!({ "rel": "Hyperlink", "url": "x" })),
            None
        );
        assert_eq!(
            parse_issue_url("https://dev.azure.com/Acme/My%20Proj/_workitems/edit/9").unwrap(),
            (
                "dev.azure.com".to_owned(),
                "acme/my proj".to_owned(),
                "9".to_owned()
            )
        );
        assert_eq!(
            parse_issue_url(
                "https://acme.visualstudio.com/DefaultCollection/proj/_workitems/edit/9"
            )
            .unwrap()
            .1,
            "proj"
        );
        assert!(parse_issue_url("https://dev.azure.com/acme/proj/_git/x").is_none());
    }

    #[test]
    fn wiql_pages_by_a_keyset() {
        let q = ListQuery {
            host: "dev.azure.com".into(),
            scope: "acme/proj".into(),
            state: ListState::Open,
            whose: super::super::Whose {
                involvement: Involvement::Assigned,
                viewer: "me".into(),
            },
            limit: 10,
            query: Some("it's".into()),
            labels: vec![],
            assignee: None,
            sort: super::super::Sort::Updated,
            cursor: Some("2026-12-02T00:00:00Z|12".into()),
        };
        let w = wiql(&q, &["done".into()], "proj");
        assert!(w.contains("[System.State] NOT IN ('done')"));
        assert!(w.contains("[System.AssignedTo] = @Me"));
        assert!(w.contains("CONTAINS 'it''s'"));
        assert!(w.contains(
            "[System.ChangedDate] < '2026-12-02T00:00:00Z' OR ([System.ChangedDate] = '2026-12-02T00:00:00Z' AND [System.Id] < 12)"
        ));
        assert!(w.ends_with("ORDER BY [System.ChangedDate] DESC, [System.Id] DESC"));
    }
}
