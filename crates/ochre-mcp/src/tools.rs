//! The tool set of ADR-012. The CLI calls these same tools, so MCP and CLI JSON never drift.

use ochre_core::*;
use ochre_engine::git::ReviewSource;
use ochre_engine::{LaunchThread, Ochre, ShelfAction};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Debug)]
pub struct ToolError(pub String);

impl<E: std::fmt::Display> From<E> for ToolError {
    fn from(e: E) -> Self {
        ToolError(e.to_string())
    }
}

fn output_schema_property(description: &str) -> Value {
    json!({ "type": "object", "description": description })
}

/// T3's tool annotations (`Tool.Title`, `Readonly`, `Destructive`, `Idempotent`, `OpenWorld`) for
/// the tools it has, by Ochre's name. A hint T3 leaves unset takes the Effect default: not
/// read-only, destructive, not idempotent, open world. Ochre's own tools keep a plain read-only
/// and destructive hint.
struct Hints {
    title: Option<&'static str>,
    read_only: bool,
    destructive: bool,
    idempotent: bool,
    open_world: bool,
}

fn hints(name: &str) -> Option<Hints> {
    // (title, read-only, destructive, idempotent, open world); `None` = T3 leaves it unset.
    let h = |title: Option<&'static str>,
             ro: Option<bool>,
             d: Option<bool>,
             i: Option<bool>,
             o: Option<bool>| {
        let read_only = ro.unwrap_or(false);
        Hints {
            title,
            read_only,
            destructive: d.unwrap_or(!read_only),
            idempotent: i.unwrap_or(false),
            open_world: o.unwrap_or(true),
        }
    };
    let (t, f) = (Some(true), Some(false));
    Some(match name {
        "project_list" | "project_read" | "mcp_servers_read" | "theme_read"
        | "environment_read" | "thread_search" | "git_refs" => h(None, t, f, None, None),
        "project_create"
        | "project_update"
        | "project_delete"
        | "mcp_server_update"
        | "theme_set"
        | "environment_preferences_update"
        | "thread_configure"
        | "queue"
        | "request_respond"
        | "thread_fork" => h(None, None, t, None, None),
        "project_clone" | "thread_launch" => h(None, None, t, None, t),
        "thread_list" => h(Some("List Ochre threads"), t, f, t, None),
        "thread_read" => h(Some("Read an Ochre thread"), f, f, t, None),
        "thread_update" => h(Some("Update Ochre thread metadata"), None, t, f, None),
        "thread_send" => h(Some("Send to an Ochre thread"), None, t, None, t),
        "thread_wait" => h(Some("Wait for an Ochre thread"), t, f, t, None),
        "thread_interrupt" => h(Some("Interrupt an Ochre thread"), None, t, None, None),
        "thread_force_stop" => h(Some("Force stop an Ochre thread"), None, t, None, None),
        "thread_shelve" => h(Some("Organize a thread"), None, t, None, None),
        "thread_group" => h(Some("Group a thread"), None, t, None, None),
        "submit_output" | "background_wait" => h(None, t, f, None, None),
        "worktree_status" => h(Some("Get thread worktree status"), t, f, t, f),
        "worktree_handoff" => h(Some("Hand off thread to a git worktree"), f, t, f, t),
        "delegate_task" => h(Some("Delegate a child task"), None, t, None, t),
        "task_status" => h(Some("Get delegated task status"), f, f, t, None),
        "task_cancel" => h(Some("Cancel delegated task"), None, t, None, None),
        "orchestrator_capabilities" => h(Some("Get orchestration capabilities"), t, f, t, None),
        "schedule_task" => h(Some("Schedule a task"), None, t, None, t),
        "list_scheduled_tasks" => h(Some("List scheduled tasks"), t, f, t, None),
        "delete_scheduled_task" => h(Some("Delete a scheduled task"), None, t, None, None),
        "run_scheduled_task_now" => h(None, None, t, None, t),
        "request_secret" => h(Some("Request a secret from the user"), None, f, None, None),
        "create_threads" => h(Some("Create Ochre threads"), None, t, None, t),
        "send_to_user" => h(Some("Send a message to the user"), t, f, f, f),
        "tool_search" => h(None, t, f, None, None),
        _ => return None,
    })
}

/// A read that needs no live turn of the caller's thread. T3's `thread_read` and `task_status`
/// are not annotated read-only (they mark a result delivered) but an agent may call them any time.
const READS_AS_CALLER: [&str; 2] = ["thread_read", "task_status"];

fn tool(
    name: &str,
    description: &str,
    read_only: bool,
    properties: Value,
    required: &[&str],
) -> Value {
    let annotations = match hints(name) {
        Some(h) => {
            let mut a = json!({
                "readOnlyHint": h.read_only,
                "destructiveHint": h.destructive,
                "idempotentHint": h.idempotent,
                "openWorldHint": h.open_world,
            });
            if let Some(title) = h.title {
                a["title"] = json!(title);
            }
            a
        }
        None => json!({
            "readOnlyHint": read_only,
            "destructiveHint": matches!(name, "thread_delete" | "thread_rollback" | "process_signal"),
        }),
    };
    let mut def = json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
        "annotations": annotations,
    });
    // Claude Code defers MCP tools behind a search; agents that never load this one ask in chat.
    if matches!(name, "request_secret" | "send_to_user") {
        def["_meta"] = json!({ "anthropic/alwaysLoad": true });
    }
    def
}

pub fn definitions() -> Vec<Value> {
    let mut defs = core_definitions();
    defs.extend(crate::preview_tools::definitions());
    defs.extend(crate::html_tools::definitions());
    defs.extend(crate::pull_request_tools::definitions());
    defs.extend(crate::issue_tools::definitions());
    defs.extend(crate::workflow_tools::definitions());
    defs
}

fn core_definitions() -> Vec<Value> {
    let thread = json!({ "type": "string", "description": "Thread id" });
    let repository = json!({ "type": "string", "description": "Which repository, by path or name, when the folder holds several" });
    vec![
        tool(
            "project_list",
            "List projects. Pages can shift.",
            true,
            json!({
                "cursor": { "type": "integer", "minimum": 0 },
                "limit": { "type": "integer", "minimum": 1, "description": "Max 100." }
            }),
            &[],
        ),
        tool(
            "trace_diagnostics",
            "T3's trace diagnostics from Ochre's local trace file (`<home>/logs/server.trace.ndjson` and its rotated backups): record, failure, interruption and slow-span (>= 1000 ms) counts, log level counts, the busiest and slowest spans, common and latest failures, and the latest warning and error log events. Use it to find what failed or was slow. `error.kind` is trace-file-not-found when nothing was written yet.",
            true,
            json!({}),
            &[],
        ),
        tool(
            "usage_read",
            "What the user's coding agents, this one and the others, used on this computer, read only. `limits`: subscription limits as last checked, with remaining percent and reset times; `delegateProvider` is the agent's `provider` in `delegate_task`. `tokens`: totals and per-model daily buckets. `cost`: the estimated API price of the same usage, not what the subscription charges. Reads only agents whose usage the user allowed; `accessRequests` names the rest: the user allows them on Ochre's Usage page.",
            true,
            json!({
                "report": { "type": "string", "enum": ["limits", "tokens", "cost"] },
                "since": { "type": "string", "description": "First day, YYYY-MM-DD in this computer's time zone. Default today. Not for `limits`." },
                "refresh": { "type": "boolean", "description": "`limits` only: check again now, at most once a minute." },
                "until": { "type": "string", "description": "Last day, inclusive. Default today." }
            }),
            &["report"],
        ),
        tool(
            "process_diagnostics",
            "T3's process monitor: Ochre's own process and every process it started (agents, terminals' shells, git, scripts), as a tree with each process's pid, start time, parent, depth, command, category (`server` is Ochre, `server-child` a descendant), CPU %, CPU time, resident memory and its peak, I/O totals and per-second rates, plus totals with the starts and exits seen. A pid is only unique with its start time: pass both to `process_signal`.",
            true,
            json!({}),
            &[],
        ),
        tool(
            "process_signal",
            "T3's process signal: ends one descendant of Ochre by pid and start time (from `process_diagnostics`). `signal` is `int` (SIGINT; where the platform has no interrupt, as on Windows, the process is terminated) or `kill`. Refuses Ochre itself, a pid whose start time no longer matches (the pid was reused) and anything that is not a descendant, with the reason in `message`. Full access only.",
            false,
            json!({
                "pid": { "type": "integer" },
                "start_time_ms": { "type": "integer", "description": "From process_diagnostics" },
                "signal": { "type": "string", "enum": ["int", "kill"] },
            }),
            &["pid", "start_time_ms", "signal"],
        ),
        tool(
            "project_create",
            "Register a project folder. `create_workspace_root_if_missing` creates it; a registered folder is rejected. No `workspace_root`: makes a git repo from `title` with a first commit in Ochre's projects folder. Clone first with `project_clone` if needed. Repositories inside the folder are found on their own, one level down (and one more inside folders that are not repositories); `tracked_folders` adds folders outside it that the project also works in (at most 128 per project, per machine). A project's t3.json `ignoreRepositories` leaves repositories out.",
            false,
            json!({
                "title": { "type": "string", "minLength": 1 },
                "workspace_root": { "type": "string", "description": "Absolute folder path" },
                "create_workspace_root_if_missing": { "type": "boolean" },
                "default_model_selection": {
                    "type": ["object", "null"],
                    "properties": { "provider": { "type": "string" }, "model": { "type": "string" } }
                },
                "scripts": { "type": "array", "items": { "type": "object" } },
                "tracked_folders": { "type": "array", "items": { "type": "object", "properties": { "path": { "type": "string", "description": "Absolute folder path" }, "name": { "type": "string" } }, "required": ["path"] } }
            }),
            &["title"],
        ),
        tool(
            "project_scripts",
            "A project's actions (T3's project scripts: name, command, icon, whether it runs when a new thread's worktree is created, shortcut) and what its t3.json offers to import (`missing`, `invalid`, or its scripts).",
            true,
            json!({ "project_id": { "type": "string" } }),
            &["project_id"],
        ),
        tool(
            "project_set_scripts",
            "Replace a project's actions. Each is {name, command, icon?: play|test|lint|configure|build|debug, run_on_worktree_create?, keybinding?, id?}; ids come from names when missing. Returns the saved list.",
            false,
            json!({
                "project_id": { "type": "string" },
                "scripts": { "type": "array", "items": { "type": "object" } }
            }),
            &["project_id", "scripts"],
        ),
        tool(
            "project_update",
            "Update one project's settings. Omitted fields are unchanged. Rename, pin, archive or change the icon of a project (T3's project update). Pinned projects come first in project pickers; an archived one is hidden from them, its threads and files kept. `icon` is {kind: lucide, name, color} | {kind: emoji, emoji} | {kind: monogram, text, color} with color one of gray, red, orange, amber, yellow, lime, green, emerald, teal, cyan, sky, blue, indigo, violet, purple, fuchsia, pink, rose; null returns to the automatic icon. `favicon_path` is an image file to use as the icon; null clears it. Returns the project.",
            false,
            json!({
                "project_id": { "type": "string" },
                "name": { "type": "string" },
                "pinned": { "type": "boolean" },
                "archived": { "type": "boolean" },
                "icon": { "type": ["object", "null"] },
                "favicon_path": { "type": ["string", "null"] },
                "workspace_root": { "type": "string", "description": "The folder the project lives in. An existing folder no other project uses." },
                "default_model_selection": {
                    "type": ["object", "null"],
                    "description": "The agent and model of this project's new threads; null returns to the settings'. Model options are not kept per project.",
                    "properties": {
                        "provider": { "type": "string" },
                        "model": { "type": "string" }
                    }
                },
                "auto_pull": { "type": "boolean", "description": "Fast-forward a branch that is only behind its upstream after each remote status read. Moves the checkout, so off unless asked." },
                "default_thread_env_mode": { "type": ["string", "null"], "enum": ["local", "worktree", null], "description": "Where this project's new threads start; null follows the settings." },
                "track_folders": { "type": "array", "items": { "type": "object", "properties": { "path": { "type": "string", "description": "Absolute folder path" }, "name": { "type": "string" } }, "required": ["path"] }, "description": "Folders outside the project's folder to add to it on this machine (up to 128). Removing one never deletes files." },
                "untrack_folders": { "type": "array", "items": { "type": "string" }, "description": "Paths of added folders to stop tracking." }
            }),
            &["project_id"],
        ),
        tool(
            "thread_tools",
            "The MCP servers and skills a thread gets: for each, whether the settings turn it on and whether this thread uses it.",
            true,
            json!({ "thread_id": thread }),
            &["thread_id"],
        ),
        tool(
            "thread_set_tools",
            "Turn MCP servers and skills on or off for one thread: `true` or `false` per name, `null` to follow the settings again. Names left out keep their current switch. Refused while the thread works; its next turn starts a fresh agent session.",
            false,
            json!({
                "thread_id": thread,
                "mcp_servers": { "type": "object" },
                "skills": { "type": "object" }
            }),
            &["thread_id"],
        ),
        tool(
            "mcp_servers_read",
            "List the MCP servers Ochre gives agents, or with `project_id` that project's own entries. A secret shows as `{ stored }`.",
            true,
            json!({ "project_id": { "type": "string" } }),
            &[],
        ),
        tool(
            "mcp_server_update",
            "Add, replace or remove (`server: null`) an MCP server Ochre gives agents. Live full-access or default caller only. `command` (+ `args`, `env`) or `url` (+ `headers`, `oauth` for a client the user registered with a server that needs one, such as Google's). Values are saved as written, so a secret is `${ENV_VAR}`, `{ secret_ref, prefix? }` from `request_secret`, or `{ stored: true }` to keep one. With `project_id`, that project only; there `{ enabled }` alone switches the server the settings define. Agents get the change when their next session starts.",
            false,
            json!({
                "project_id": { "type": "string" },
                "name": { "type": "string", "description": "Lowercase letters, digits, - and _" },
                "server": mcp_server_schema()
            }),
            &["name", "server"],
        ),
        tool(
            "thread_run_script",
            "Run one of the project's actions in a terminal of the thread (its worktree, else the project folder), as the Run button does. Opens `terminal_id`, or a new terminal. Returns the terminal id.",
            false,
            json!({
                "thread_id": thread,
                "script_id": { "type": "string" },
                "terminal_id": { "type": "string" }
            }),
            &["thread_id", "script_id"],
        ),
        tool(
            "editors_list",
            "The code editors installed on this computer that `open_in_editor` can use (Cursor, VS Code, Zed, JetBrains IDEs, the file manager, ...), and the favorite it uses when no `editor` is given.",
            true,
            json!({}),
            &[],
        ),
        tool(
            "open_in_editor",
            "Open a thread's folder, or a file inside it, in a code editor on this computer (the Open in button). `path` is relative to the thread's folder; `line` and `column` position a file. `editor` is an id from `editors_list`; the favorite when omitted. With the file manager, `reveal` shows a file in its folder.",
            false,
            json!({
                "thread_id": thread,
                "path": { "type": "string", "description": "File or folder inside the thread's folder; the folder itself when omitted" },
                "editor": { "type": "string" },
                "line": { "type": "integer", "minimum": 1 },
                "column": { "type": "integer", "minimum": 1 },
                "reveal": { "type": "boolean", "default": false }
            }),
            &["thread_id"],
        ),
        tool(
            "project_new",
            "Start a new Git repository from a name (in Ochre's projects folder) and add it as a project.",
            false,
            json!({ "name": { "type": "string", "description": "Folder name for the new repository" } }),
            &["name"],
        ),
        tool(
            "project_clone",
            "Clone a Git URL and add the clone as a project: into `destination_path` (new or empty), or into `parent`/<repository name>. Instead of `url`, `repository` (`owner/name` on GitHub) with `protocol` (ssh default, or https).",
            false,
            json!({
                "url": { "type": "string" },
                "repository": { "type": "string", "description": "owner/name on GitHub, instead of `url`." },
                "protocol": { "type": "string", "enum": ["ssh", "https"] },
                "destination_path": { "type": "string", "description": "Folder to clone into; new or empty" },
                "parent": { "type": "string", "description": "Absolute folder the clone goes inside" }
            }),
            &[],
        ),
        tool(
            "thread_implement_plan",
            "Implement the plan a thread proposed in plan mode: switch it to `permission_mode` (default supervised) and ask the agent to carry the plan out.",
            false,
            json!({
                "thread_id": { "type": "string" },
                "permission_mode": { "type": "string", "enum": ["supervised", "accept-edits", "full-access"] }
            }),
            &["thread_id"],
        ),
        tool(
            "thread_list",
            "Newest first by project or `all_projects`. Page with `cursor`. `client_request_id` finds only your launch. A miss may still be in flight.",
            true,
            json!({
                "project_id": { "type": "string" },
                "all_projects": { "type": "boolean", "description": "Every project, not just one." },
                "client_request_id": { "type": "string", "maxLength": 256 },
                "include_archived": { "type": "boolean" },
                "statuses": { "type": "array", "items": { "type": "string", "enum": ["idle", "running", "waiting-on-request"] }, "maxItems": 10 },
                "title_contains": { "type": "string", "maxLength": 256 },
                "settled": { "type": "boolean" },
                "snoozed": { "type": "boolean" },
                "include_subagents": { "type": "boolean", "default": true, "description": "false leaves out delegated tasks' child threads" },
                "cursor": { "type": "integer", "minimum": 0 },
                "limit": { "type": "integer", "minimum": 1, "default": 10, "description": "Max 100." }
            }),
            &[],
        ),
        tool(
            "thread_launch",
            "Create a top-level thread in its workspace before starting. Task in `message`. Omit `project_id`, model and modes to inherit yours (outside a thread, pass `project_id` or `scratch`); modes cannot exceed yours. Reuse `client_request_id` to retry or check via `thread_list`. Follow it with `thread_read` or `thread_wait`. Mention it with its `link`.",
            false,
            json!({
                "project_id": { "type": "string" },
                "scratch": { "type": "boolean", "description": "No project: a new Scratch folder. Not with `project_id` or `workspace_strategy`." },
                "title": { "type": "string", "minLength": 1, "maxLength": 512 },
                "generate_title": { "type": "boolean", "description": "Name the thread from its first message instead; `title` is its name until then. Needs `message` or `attachments`." },
                "model_selection": model_selection_schema(),
                "runtime_mode": runtime_mode_schema(),
                "interaction_mode": { "type": "string", "enum": ["default", "plan"] },
                "workspace_strategy": {
                    "type": "object",
                    "description": "'worktree': new checkout from `base_ref`. Honor a requested base. Otherwise, independent work uses the default branch as `remote/branch` (e.g. `origin/main`) with `start_from_origin: true`; with no remote, use the local default branch. Required unpublished commits and dependent or stacked work use their local base with `start_from_origin: false`. 'existing_worktree': bind `worktree_path`, a project worktree. 'root': project checkout, the default, not your worktree. Uncommitted edits are not copied.",
                    "properties": {
                        "type": { "type": "string", "enum": ["worktree", "existing_worktree", "root"] },
                        "base_ref": { "type": "string" },
                        "start_from_origin": { "type": "boolean" },
                        "branch": { "type": "string", "description": "Default: a temporary ochre/<hex>." },
                        "worktree_path": { "type": "string" },
                        "repositories": { "type": "array", "items": { "type": "string" }, "description": "For a project that spans several repositories: the tracked Git folders (absolute paths) to give a worktree on the new branch. Default: all of them, or none when there are more than 8. A project's own worktreeLayout commands (t3.json) run only as a person approved them, and for an agent only from Full access." }
                    },
                    "required": ["type"]
                },
                "message": { "type": "string", "maxLength": 120000, "description": "First prompt. Omit it and `attachments` for idle." },
                "attachments": {
                    "type": "array", "maxItems": 8,
                    "items": { "type": "object", "properties": { "path": { "type": "string" }, "name": { "type": "string" }, "data": { "type": "string" } } }
                },
                "output_schema": output_schema_property("As in `thread_send`. Needs `message`."),
                "notify_on_completion": { "type": "boolean", "description": "Wake you once when its first run ends, only to act on its result. Best effort." },
                "client_request_id": { "type": "string", "maxLength": 256 }
            }),
            &["title"],
        ),
        tool(
            "create_threads",
            "Create new top-level threads in this checkout. Not delegation. One thread or its own worktree: `thread_launch`. Project, branch, and worktree inherit.",
            false,
            json!({
                "threads": {
                    "type": "array", "minItems": 1, "maxItems": 20,
                    "items": {
                        "type": "object",
                        "properties": {
                            "prompt": { "type": "string", "maxLength": 120000 },
                            "title": { "type": "string", "maxLength": 512 },
                            "target": model_selection_schema(),
                            "runtime_mode": runtime_mode_schema(),
                            "interaction_mode": { "type": "string", "enum": ["default", "plan"] }
                        }
                    }
                },
                "client_request_id": { "type": "string", "maxLength": 256 }
            }),
            &["threads"],
        ),
        tool(
            "background_wait",
            "Keep this thread in Working while background work runs. Pass its task ID once started. Not for work left running (dev server, watcher). `waiting=false` clears. Doesn't stop tasks.",
            true,
            json!({
                "task_ids": { "type": "array", "items": { "type": "string", "minLength": 1 }, "minItems": 1, "maxItems": 20 },
                "waiting": { "type": "boolean", "description": "Default true; false stops waiting on them." },
                "needs_user_action": { "type": "boolean" }
            }),
            &["task_ids"],
        ),
        tool(
            "send_to_user",
            "Show the user a Markdown message in this thread, exactly as written, before your turn ends. Use it for content the user must read in full mid-turn, such as a draft, a code block, or what a question you are about to ask refers to. Don't repeat it in your reply.",
            true,
            json!({ "message": { "type": "string", "minLength": 1, "maxLength": 4000, "description": "Markdown, shown verbatim." } }),
            &["message"],
        ),
        tool(
            "thread_send",
            "Send a message to any thread. The target cannot run with broader modes than yours. `mode:'auto'` starts an idle thread, steers a running turn, or queues. `queue`: new turn. `steer`: mid-turn update. `restart`: interrupt and restart. A send to a finished child thread starts a fresh task and returns its `task_id`. In your reply, name it as its `link` verbatim.",
            false,
            json!({
                "thread_id": thread,
                "message": { "type": "string", "maxLength": 120000 },
                "mode": { "type": "string", "enum": ["auto", "queue", "steer", "restart"] },
                "fresh_context": { "type": "boolean", "description": "Start a new provider session without the thread's earlier context, like /clear. Never steers." },
                "attachments": {
                    "type": "array", "maxItems": 8,
                    "description": "Files to send with the message: {path} of a file on this machine, or {name, data} with base64 data. Images up to 10 MiB, other files up to 50 MiB.",
                    "items": { "type": "object", "properties": { "path": { "type": "string" }, "name": { "type": "string" }, "data": { "type": "string" } } }
                },
                "output_schema": output_schema_property("JSON Schema for a result the turn must return as data, read back as `output` from `thread_wait`. Never steers."),
                "client_request_id": { "type": "string", "maxLength": 256 }
            }),
            &["thread_id"],
        ),
        tool(
            "submit_output",
            "Return this turn's result as data, when the message asked for one. `json`: JSON text matching the schema it gave. A rejection says what did not fit; fix it and call again.",
            true,
            json!({ "json": { "type": "string", "maxLength": 200000 } }),
            &["json"],
        ),
        tool(
            "tool_search",
            "Find Ochre tools you do not have yet. Search loads the tools so you can call them by name. Search by name or purpose: threads (thread_*), projects (project_*), worktrees and git, preview_* browser, html_preview/html_render, schedule_task, pull requests, request_secret. Exact names work too. Returns up to 10 tools with their descriptions and input schemas.",
            true,
            json!({ "query": { "type": "string", "maxLength": 500 } }),
            &["query"],
        ),
        tool(
            "thread_auto_resume",
            "After a usage limit: continue the thread on its own when the limit resets (or stop that).",
            false,
            json!({ "thread_id": thread, "on": { "type": "boolean" } }),
            &["thread_id", "on"],
        ),
        tool(
            "thread_shelve",
            "Pin, snooze, settle, archive, or mark a thread unread. Omit `thread_id` for this thread. `snooze` needs `snoozed_until`. Settling this thread applies at turn end. A failed turn or queued message leaves it active.",
            false,
            json!({
                "thread_id": thread,
                "action": { "type": "string", "enum": ["pin", "unpin", "snooze", "unsnooze", "settle", "unsettle", "archive", "unarchive", "mark_unread"] },
                "snoozed_until": { "type": "string", "description": "ISO time; with snooze." }
            }),
            &["thread_id", "action"],
        ),
        tool(
            "thread_group",
            "Put a thread in a group, or take it out. Omit `thread_id` for this thread. `group` needs `group` {id, name, icon?}: threads that share an id form one group across projects. Reuse a group by passing its id, name and icon exactly as `thread_list` shows them, or use a new UUID and a short topic name. For a new group, set `icon` {kind: \"lucide\", name, color}: the Lucide name that best fits the work (any name on lucide.dev, such as credit-card, flask-conical or rocket) and a color other groups do not use. Changing a group's name or icon updates one thread: apply it to every member. To organize loose threads, list with `all_projects` and group only threads that have no group. A thread in another group needs `ungroup` first.",
            false,
            json!({
                "thread_id": thread,
                "action": { "type": "string", "enum": ["group", "ungroup"] },
                "group": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "minLength": 1, "maxLength": 64, "pattern": "^[a-zA-Z0-9_-]+$" },
                        "name": { "type": "string", "minLength": 1, "maxLength": 80 },
                        "icon": {
                            "type": "object",
                            "properties": {
                                "kind": { "type": "string", "enum": ["lucide", "emoji", "monogram"] },
                                "name": { "type": "string", "description": "With lucide." },
                                "emoji": { "type": "string", "description": "With emoji." },
                                "text": { "type": "string", "description": "With monogram: one or two characters." },
                                "color": { "type": "string", "enum": ochre_core::PROJECT_ICON_COLORS }
                            },
                            "required": ["kind"]
                        }
                    },
                    "required": ["id", "name"]
                }
            }),
            &["action"],
        ),
        tool(
            "git_refs",
            "List the branches of a project's folder, or of a thread's worktree or folder: name, remote, current, default, and the other worktree a branch is checked out in. Filter with `query` and `ref_kind`; page with `cursor` and `limit`.",
            true,
            json!({
                "project_id": { "type": "string", "description": "Optional with `thread_id`" },
                "thread_id": thread,
                "worktree_path": { "type": "string", "description": "Without a thread: an existing worktree of the project to list from" },
                "repository": repository,
                "query": { "type": "string", "maxLength": 256 },
                "ref_kind": { "type": "string", "enum": ["all", "local", "remote"], "default": "all" },
                "cursor": { "type": "integer", "minimum": 0 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
            }),
            &[],
        ),
        tool(
            "git_switch_ref",
            "Pick a branch as T3's branch picker does: a branch checked out in another worktree moves the thread into that worktree; the default branch picked from a worktree returns the thread to the project folder; any other branch is checked out where the thread works (a remote branch as its local twin). With `create`, make the branch at HEAD first. Refused while the thread is working. Returns the branch and the worktree the thread now works in.",
            false,
            json!({
                "project_id": { "type": "string" },
                "thread_id": thread,
                "ref": { "type": "string" },
                "create": { "type": "boolean", "default": false },
                "repository": repository
            }),
            &["project_id", "ref"],
        ),
        tool(
            "thread_resume_queue",
            "Run a thread's queued messages again after an interrupt or failure held them.",
            false,
            json!({ "thread_id": thread }),
            &["thread_id"],
        ),
        tool(
            "thread_wait",
            "Wait for a thread's run to finish. No `run_id`: latest. Idle: at once. On timeout, with `next` end your turn; without, call again.",
            true,
            json!({
                "thread_id": thread,
                "run_id": { "type": "string" },
                "timeout_ms": { "type": "number", "description": "Default 30000, at most 45000." },
                "until_delegated_work_settled": { "type": "boolean", "description": "Also wait for its delegated and background tasks and their completions to settle. `result_run` then names the run with its final answer." },
                "until_output": { "type": "boolean", "description": "Also wait for the `output` the run was asked for, which a later turn may submit." }
            }),
            &["thread_id"],
        ),
        tool(
            "thread_read",
            "Read any thread by id. View `messages` (default) or `activity` (all items). Newest first; older: `before_position=earlier_position`; from the start: `after_position=-1`, then `next_position`. Cut-off text: `item_id`, `text_offset=next_text_offset`. Reading a child's final result marks it delivered. In your reply, name it as its `link` verbatim.",
            true,
            json!({
                "thread_id": thread,
                "item_id": { "type": "string", "description": "Read just this item, its text cut to `max_chars_per_item` from `text_offset`; returns `next_text_offset` (null at the end)" },
                "text_offset": { "type": "integer", "minimum": 0 },
                "view": { "type": "string", "enum": ["messages", "activity"] },
                "after_position": { "type": "integer", "minimum": -1 },
                "before_position": { "type": "integer", "minimum": 0 },
                "limit": { "type": "integer", "minimum": 1, "description": "Max 100." },
                "run_limit": { "type": "integer", "minimum": 1, "description": "Max 50." },
                "max_chars_per_item": { "type": "integer", "minimum": 1, "description": "Max 20000." }
            }),
            &["thread_id"],
        ),
        tool(
            "thread_interrupt",
            "Interrupt a top-level thread's running turn. No `run_id`: newest running turn. No effect when idle. For a delegate, use `task_cancel`.",
            false,
            json!({
                "thread_id": thread,
                "run_id": { "type": "string" },
                "reason": { "type": "string", "maxLength": 2000 },
                "stop": { "type": "boolean", "description": "Stop the thread as its Stop button does instead: interrupt its running turn whichever run that is, hold its queued messages, end its pull request watches and stop every task it delegated. `run_id` is then not used." },
                "client_request_id": { "type": "string", "maxLength": 256 }
            }),
            &["thread_id"],
        ),
        tool(
            "thread_force_stop",
            "Force stop a thread's specified run after it ignores Stop. Can kill the thread's agent process. Use only when the user asks to force stop. For a delegate, use `task_cancel`.",
            false,
            json!({
                "thread_id": thread,
                "run_id": { "type": "string", "description": "The run that ignored Stop. Force stop refuses if a newer run has started." }
            }),
            &["thread_id", "run_id"],
        ),
        tool(
            "request_list",
            "List pending approval requests, for one thread or all.",
            true,
            json!({ "thread_id": thread }),
            &[],
        ),
        tool(
            "request_respond",
            "Answer a pending request: allow/deny a tool approval, or answer an agent's questions.",
            false,
            json!({
                "request_id": { "type": "string" },
                "decision": { "type": "string", "enum": ["allow", "allow_session", "deny", "answer"], "description": "allow_session also lets the agent remember the approval for the rest of the session (T3's Always allow this session); answer for question requests (kind questions)" },
                "answers": { "type": "object", "description": "With answer: question text -> answer (an option label or free text)" },
                "attachments": { "type": "object", "description": "With answer: question text -> files to attach to that answer, each {path} of a file on this machine or {name, data} with base64 bytes (at most 100 in all). Their saved paths are appended to the answer after a blank line; a question may be answered with files alone.", "additionalProperties": { "type": "array", "items": { "type": "object" } } },
                "message": { "type": "string", "description": "Reason shown to the agent on deny" },
            }),
            &["request_id", "decision"],
        ),
        tool(
            "thread_update",
            "Rename a thread (`action:'rename'` with `title`) or regenerate its title. Omit `thread_id` for this thread. Workspace and branch cannot change here.",
            false,
            json!({
                "thread_id": thread,
                "action": { "type": "string", "enum": ["rename", "regenerate_title"] },
                "title": { "type": "string", "maxLength": 512, "description": "With rename." },
                "client_request_id": { "type": "string", "maxLength": 256 }
            }),
            &["action"],
        ),
        tool(
            "thread_diff",
            "Files changed in a thread's folder. `source`: `turns` (default; what the agent changed in one turn, `turn_id`, or the whole thread), `changes` (everything on the branch since it left `base` or the automatic base branch, uncommitted work included), `uncommitted` (since HEAD) or `commit` (`sha` against its parent). Set `patch` for unified diffs. For a thread that spans several repositories, `turns` covers every repository (files named under it) unless `repository` names one of the thread's repositories (see `worktree_status`), and the git sources read that repository (the first one by default).",
            true,
            json!({
                "thread_id": thread,
                "repository": { "type": "string", "description": "One of the thread's repositories, by path" },
                "source": { "type": "string", "enum": ["turns", "changes", "uncommitted", "commit"], "default": "turns" },
                "turn_id": { "type": "string" },
                "base": { "type": "string", "description": "With `changes`: the branch to compare against" },
                "sha": { "type": "string", "description": "With `commit`" },
                "ignore_whitespace": { "type": "boolean", "default": false },
                "patch": { "type": "boolean", "default": false }
            }),
            &["thread_id"],
        ),
        tool(
            "git_commits",
            "The commits on a thread's branch since it left `base` (or the automatic base branch), newest first, at most 100.",
            true,
            json!({ "thread_id": thread, "base": { "type": "string" }, "repository": repository }),
            &["thread_id"],
        ),
        tool(
            "git_status",
            "Source control status of a thread's folder (or a project's): branch, whether it is the default branch, changed files with line counts, upstream, ahead/behind, commits ahead of the default branch, the Changes totals, and the branch's GitHub pull request (number, title, url, state).",
            true,
            json!({ "thread_id": thread, "project_id": { "type": "string" }, "repository": repository }),
            &[],
        ),
        tool(
            "git_run_action",
            "Run T3's git action in a thread's folder (or a project's): `commit`, `push`, `create_pr`, `commit_push` or `commit_push_pr`. Without `commit_message` the message is generated from the staged changes. `files` commits only those paths. `feature_branch` first creates and checks out a branch named from the change (commit actions only). Pull requests go to GitHub through the GitHub CLI; an open one from the branch is returned instead of a new one. Ask the user before pushing or opening a pull request.",
            false,
            json!({
                "thread_id": thread,
                "project_id": { "type": "string" },
                "action": { "type": "string", "enum": ["commit", "push", "create_pr", "commit_push", "commit_push_pr"] },
                "commit_message": { "type": "string" },
                "files": { "type": "array", "items": { "type": "string" } },
                "feature_branch": { "type": "boolean", "default": false },
                "repository": repository
            }),
            &["action"],
        ),
        tool(
            "git_pull",
            "Fast-forward a thread's (or project's) branch from its upstream (`git pull --ff-only`).",
            false,
            json!({ "thread_id": thread, "project_id": { "type": "string" }, "repository": repository }),
            &[],
        ),
        tool(
            "git_init",
            "Make a project's folder a git repository (`git init`, nothing else).",
            false,
            json!({ "project_id": { "type": "string" } }),
            &["project_id"],
        ),
        tool(
            "git_publish",
            "Create a GitHub or GitLab repository `owner/name` (a GitLab namespace may be nested: `group/sub/name`) for a project, add it as a remote and push the current branch. Ask the user first.",
            false,
            json!({
                "project_id": { "type": "string" },
                "thread_id": thread,
                "repository": { "type": "string", "description": "owner/name" },
                "folder": repository,
                "provider": { "type": "string", "enum": ["github", "gitlab"], "default": "github" },
                "visibility": { "type": "string", "enum": ["private", "public"], "default": "private" },
                "remote": { "type": "string", "default": "origin" },
                "protocol": { "type": "string", "enum": ["ssh", "https"], "default": "ssh" }
            }),
            &["repository"],
        ),
        tool(
            "thread_rollback",
            "Undo a turn and every later one: rewinds the agent's conversation and, with restore_files (default true), the files too, which needs the thread's own worktree that no other thread uses. Every repository of a multi-repository thread with a snapshot from before the turn is restored; `unrestored_repositories` names those without one, which keep their contents; plain-folder files outside repositories are never restored. Ask the user first.",
            false,
            json!({
                "thread_id": thread,
                "turn_id": { "type": "string", "description": "The first turn to undo" },
                "restore_files": { "type": "boolean", "description": "Also restore the files (T3's Revert files too); false keeps them (Revert and keep changes)" }
            }),
            &["thread_id", "turn_id"],
        ),
        tool(
            "thread_fork",
            "Move context between threads. Omit `thread_id` for this thread. fork: copy it from `source_point` (default latest stable run) into a new thread with the same setup; no turn runs yet. merge_back: merge it from `source_point` into a related `target_thread_id` in the same project. status: its context transfers.",
            false,
            json!({
                "action": { "type": "string", "enum": ["fork", "merge_back", "status"] },
                "thread_id": thread,
                "source_point": {
                    "type": "object",
                    "description": "latest_stable, or a turn ({type:\"run\", run_id}), or a checkpoint ({type:\"checkpoint\", checkpoint_id}: a ref name from thread_diff)",
                    "properties": {
                        "type": { "type": "string", "enum": ["latest_stable", "run", "checkpoint"] },
                        "run_id": { "type": "string" },
                        "checkpoint_id": { "type": "string" }
                    },
                    "required": ["type"]
                },
                "turn_id": { "type": "string", "description": "Same as source_point {type: run}" },
                "target_thread_id": { "type": "string", "description": "merge_back: the thread the fork came from" },
                "title": { "type": "string" }
            }),
            &["action"],
        ),
        tool(
            "import_t3",
            "Import projects and threads from T3 Code on this machine (reads a copy; repeating adds nothing new).",
            false,
            json!({ "path": { "type": "string", "description": "statev2.sqlite; defaults to ~/.t3/userdata/statev2.sqlite" } }),
            &[],
        ),
        tool(
            "agent_sessions_scan",
            "List the folders you worked in with Claude Code or Codex on this machine, from their saved sessions (the Welcome page's \"Find my projects\"): path, title, session count, last activity, git remote, and whether Ochre already has the folder as a project. Reads only the start of each transcript.",
            true,
            json!({}),
            &[],
        ),
        tool(
            "agent_sessions_import",
            "Import a project's Claude Code and Codex sessions of the last 30 days as threads that continue those sessions (up to 100 per call, the first message and the latest 200 of each). Repeating adds nothing new. Pass expected_root (the path agent_sessions_scan showed) to fail when the project's folder has changed since.",
            false,
            json!({
                "project_id": { "type": "string", "description": "An Ochre project; create it first (project_create) when the scan shows none" },
                "expected_root": { "type": "string", "description": "The folder the scan listed for this project" }
            }),
            &["project_id"],
        ),
        tool(
            "provider_status",
            "Which agent CLIs are installed and enabled (passive `--version` check; cached unless refresh).",
            true,
            json!({ "refresh": { "type": "boolean", "default": false } }),
            &[],
        ),
        tool(
            "thread_regenerate_title",
            "Generate a better title for a thread from its messages (one cheap model call).",
            false,
            json!({ "thread_id": thread }),
            &["thread_id"],
        ),
        tool(
            "provider_models",
            "Models a provider offers, with their options (e.g. effort), for thread_launch.",
            true,
            json!({ "provider": { "type": "string", "enum": ["claude-code", "codex", "pi", "muse", "open-code", "kiro", "grok", "fx", "acp"] } }),
            &["provider"],
        ),
        tool(
            "thread_search",
            "Search active threads by title, branch, PR, project, then message text. Skips subagent threads. `project_id`: one project, else yours, else all outside a thread. Not exhaustive.",
            true,
            json!({
                "query": { "type": "string", "minLength": 2, "maxLength": 200 },
                "project_id": { "type": "string" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 50 }
            }),
            &["query"],
        ),
        tool(
            "thread_configure",
            "Read a thread's provider, model, and modes, or set its provider, model, and options with `model_selection`. Omit `thread_id` for this thread. Permission modes stay. Values from `orchestrator_capabilities`. A new provider takes over with the thread's next message and is given the conversation so far; it fails while a turn runs.",
            false,
            json!({
                "thread_id": thread,
                "model_selection": {
                    "type": "object",
                    "properties": {
                        "provider": { "type": "string", "description": "From `orchestrator_capabilities`." },
                        "provider_instance": { "type": "string", "description": "With provider `acp`: the added agent." },
                        "model": { "type": "string" },
                        "options": { "type": "object", "description": "Ids vary by provider; see `orchestrator_capabilities`." }
                    }
                }
            }),
            &["thread_id"],
        ),
        tool(
            "project_read",
            "Read one project: its folder, saved actions, and the repositories it spans (`folders`: found inside its folder or added, with name, path, state git|plain|missing) and the `worktreeLayout` commands its t3.json declares with whether a person approved each (agents never approve; approving is in Settings).",
            true,
            json!({ "project_id": { "type": "string" } }),
            &["project_id"],
        ),
        tool(
            "project_delete",
            "Delete one project. One with threads needs `force: true`, which deletes them too. The folder on disk stays. Ask the user first.",
            false,
            json!({ "project_id": { "type": "string" }, "force": { "type": "boolean", "default": false } }),
            &["project_id"],
        ),
        tool(
            "worktree_status",
            "Report this thread's worktree: attached or not, path, branch, project root, and the `start_from_origin` default for new worktrees. For a project that spans several repositories also its `repositories` (each worktree on the thread's branch) and the thread's `folders` it reaches.",
            true,
            json!({ "thread_id": thread }),
            &["thread_id"],
        ),
        tool(
            "worktree_handoff",
            "Move THIS thread into a new git worktree on a new branch. Runs the setup action by default (from full access). A separate agent in a worktree: `thread_launch` with a worktree. Call last in your turn: the worktree is made now, and the move happens as soon as this turn ends, which stops the live session. `continuation_prompt` resumes work there next turn; without it the thread waits for its next message. The worktree stays after the thread is deleted. Fails if this thread has a worktree.",
            false,
            json!({
                "branch": { "type": "string", "description": "The new branch." },
                "base_ref": { "type": "string", "description": "Default: the project's checked-out branch." },
                "start_from_origin": { "type": "boolean", "description": "True: fetch and start from the remote ref; check `started_from_origin`. Default: the project's setting." },
                "run_setup_script": { "type": "boolean", "description": "Default true." },
                "continuation_prompt": { "type": "string", "maxLength": 120000, "description": "Work to resume in the worktree next turn. Omitted: the thread waits." }
            }),
            &["branch"],
        ),
        tool(
            "queue",
            "Manage a thread's queued messages. Omit `thread_id` for this thread. list: send order, paged by `cursor` and `limit`. read: up to 16,000 chars of one. edit: replace its `text`; attachments stay. cancel. reorder: before `before_run_id`, or to the end with null. promote_to_steer: send it now as steering to the active run. Writes fail once the run is no longer queued.",
            false,
            json!({
                "thread_id": thread,
                "action": { "type": "string", "enum": ["list", "read", "edit", "cancel", "reorder", "promote_to_steer"] },
                "queued_run_id": { "type": "string" },
                "text": { "type": "string", "maxLength": 100000 },
                "before_run_id": { "type": ["string", "null"] },
                "target_run_id": { "type": "string" },
                "cursor": { "type": "integer", "minimum": 0 },
                "limit": { "type": "integer", "minimum": 1, "description": "Max 100." }
            }),
            &["thread_id", "action"],
        ),
        tool(
            "environment_read",
            "Read this Ochre's identity, preferences and current machine load. To pick the least loaded machine, read each linked environment and compare `machine`. Providers and models: provider_status and provider_models.",
            true,
            json!({}),
            &[],
        ),
        tool(
            "environment_preferences_update",
            "Update environment-wide preferences. Live full-access or default caller thread only. Omitted fields are unchanged; `custom_instructions: ''` clears it.",
            false,
            json!({
                "default_thread_env_mode": { "type": "string", "enum": ["local", "worktree"] },
                "new_worktrees_start_from_origin": { "type": "boolean" },
                "enable_provider_update_checks": { "type": "boolean" },
                "background_activity": {
                    "type": "object",
                    "properties": { "profile": { "type": "string", "enum": ["balanced", "performance", "battery-saver"] } },
                    "required": ["profile"]
                },
                "source_control_writing_style": {
                    "type": "object",
                    "properties": {
                        "mode": { "type": "string", "enum": ["repo_conventions", "conventional_commits", "custom"] },
                        "follow_change_request_templates": { "type": "boolean" },
                        "custom_instructions": { "type": "string" }
                    }
                }
            }),
            &[],
        ),
        tool(
            "open_prompt_link",
            "Open an Ochre prompt link (`ochre://new?prompt=&repo=&provider=&model=&pr=`, or a T3 `https://app.t3.codes/new?...` link) in the Ochre window as a prefilled draft. Never sends it: the person reads the draft first. Needs an open window; for the user's own clients, not an agent in a thread.",
            false,
            json!({ "url": { "type": "string", "maxLength": 20000 } }),
            &["url"],
        ),
        tool(
            "orchestrator_capabilities",
            "List providers, models, options, runtime modes and what is left of each subscription (`usage`) for `delegate_task`. Short list. `search` finds others. Any catalog model works.",
            true,
            json!({ "search": { "type": "string", "maxLength": 200, "description": "Match model ids and labels. Replaces the short list." } }),
            &[],
        ),
        tool(
            "delegate_task",
            "Start one child agent with only `task`. No parent history. Separate checkout or PR per child: `isolation:'worktree'`. Keep `task_id` for `task_status` and `task_cancel`. No secrets in `task`.",
            false,
            json!({
                "task": { "type": "string", "maxLength": 120000 },
                "target": {
                    "type": "object",
                    "properties": {
                        "provider": { "type": "string", "enum": ["claude-code", "codex", "pi", "muse", "open-code", "kiro", "grok", "fx", "acp"], "description": "From `orchestrator_capabilities`. Default: yours." },
                        "provider_instance": { "type": "string", "description": "With provider `acp`: the added ACP agent's id, from `orchestrator_capabilities`." },
                        "model": { "type": "string" },
                        "options": { "type": "object", "description": "Ids vary by provider; see `orchestrator_capabilities`. Given values override inherited. {} clears." }
                    }
                },
                "title": { "type": "string", "maxLength": 512 },
                "role": { "type": "string", "enum": ["implementation", "research", "review", "design", "test", "general"] },
                "isolation": { "type": "string", "enum": ["shared", "worktree"], "description": "'shared' (default): parent checkout. 'worktree': new checkout from the parent commit, for a separate checkout or PR per child. Uncommitted edits stay out." },
                "mode": { "type": "string", "enum": ["async", "wait"], "description": "Default 'async'. 'wait' only if this turn needs the result. A question or approval ends the wait." },
                "timeout_ms": { "type": "number", "description": "Mode 'wait' only. At most 45 s. A timeout does not cancel the child." },
                "runtime_mode": { "type": "string", "enum": ["inherit", "supervised", "accept-edits", "full-access"], "description": "Omit unless the user asks for a supervised child. Narrow modes pause for human approval, not read-only. Above yours is rejected." },
                "interaction_mode": { "type": "string", "enum": ["inherit", "default", "plan"] },
                "client_request_id": { "type": "string", "maxLength": 256, "description": "Reuse it to retry the same call. A new call gets a new key." },
                "output_schema": output_schema_property("JSON Schema for a result the child must return as data, read back as `output` from `task_status`.")
            }),
            &["task"],
        ),
        tool(
            "task_status",
            "Read one delegated task you started. Do not call it on a running task before its completion wakes you. `work_state`: working, waiting_for_children, result_available. A finished turn with live child work is not done. `summary`: final result. Reading it marks it delivered.",
            true,
            json!({ "task_id": { "type": "string" } }),
            &["task_id"],
        ),
        tool(
            "task_cancel",
            "Stop one delegated task by `task_id`. Stops its running and queued turns, its delegates, and its PR watches, including later runs in its child thread. A finished task keeps its result.",
            false,
            json!({
                "task_id": { "type": "string" },
                "reason": { "type": "string", "maxLength": 2000 },
                "client_request_id": { "type": "string", "maxLength": 256 }
            }),
            &["task_id"],
        ),
        tool(
            "request_secret",
            "Ask for secrets in a private card, one value per single-line input; never combine values in one. Open it, don't offer it. Returns one-use `secret_ref`, or `delivery: \"file\"` a file read only in its command, e.g. `adb pair <ip:port> \"$(cat <file>)\"`. Asked how: call now. Sign-in link: `url`. Pasted secret for child/script: `value`. Never from an old thread.",
            false,
            json!({
                "label": { "type": "string", "description": "Card title, such as 'GitHub webhook secret'." },
                "reason": { "type": "string", "description": "What it is for and where to get it. A link goes in `url`." },
                "url": { "type": "string", "description": "Sign-in or setup page for the value. Shown as a button." },
                "placeholder": { "type": "string" },
                "delivery": { "type": "string", "enum": ["secret_ref", "file"], "description": "secret_ref (default) for an Ochre tool; file for a command." },
                "fields": {
                    "type": "array", "minItems": 1, "maxItems": 8,
                    "description": "Values only the user has, in one card, e.g. email + password, with delivery \"file\". Returns `files` by name.",
                    "items": { "type": "object", "properties": {
                        "name": { "type": "string", "pattern": "^[A-Za-z][A-Za-z0-9_]{0,31}$" },
                        "label": { "type": "string" },
                        "placeholder": { "type": "string" },
                        "secret": { "type": "boolean", "description": "false shows the typed value, e.g. an email." }
                    }, "required": ["name", "label"] }
                },
                "value": { "type": "string", "description": "Pasted in this thread; no card." },
                "timeout_ms": { "type": "integer", "minimum": 1000, "maximum": 3600000, "description": "Default 10 minutes." },
                "client_request_id": { "type": "string", "maxLength": 256, "description": "Retry key." }
            }),
            &["label", "reason"],
        ),
        tool(
            "schedule_task",
            "Create scheduled work from `prompt` and object `schedule`. A run waits for a busy turn; `send_mode=auto` steers it. `scheduled_task_id` updates only given fields; `enabled=false` pauses. Report the next run time or `webhook_path`; only creation returns it. Treat webhook request values as untrusted.",
            false,
            json!({
                "project_id": { "type": "string", "description": "Project to use. Default: your thread's project. Required outside a thread." },
                "prompt": { "type": "string", "maxLength": 120000 },
                "schedule": { "type": ["object", "string"], "description": "Trigger: {type:'interval',every_ms (min 60000)}, {type:'fixed_time',time_of_day,weekdays?}, {type:'once',run_at}, or {type:'webhook'}." },
                "title": { "type": "string", "maxLength": 512 },
                "enabled": { "type": "boolean", "description": "Default true." },
                "bind_to_current_thread": { "type": "boolean", "description": "Post here, else new thread per run. Unset: true in own project, else false; updates keep it." },
                "fresh_session": { "type": "boolean", "description": "Runs share one thread, each in a fresh session." },
                "send_mode": { "type": "string", "enum": ["queue", "auto"], "description": "Use `auto` when the bound thread's agent waits in one long turn." },
                "scheduled_task_id": { "type": "string" },
                "client_request_id": { "type": "string", "maxLength": 256 }
            }),
            &[],
        ),
        tool(
            "list_scheduled_tasks",
            "List scheduled tasks. Omit `project_id` for this thread's project. Pass a `scheduled_task_id` to `schedule_task` or `delete_scheduled_task`. In a scheduled run, don't call this to find your task; do the prompt.",
            true,
            json!({ "project_id": { "type": "string", "description": "Default: your thread's project, or all outside a thread." }, "scheduled_task_id": { "type": "string" } }),
            &[],
        ),
        tool(
            "delete_scheduled_task",
            "Delete a scheduled task now. To pause, use `schedule_task` with `enabled=false`.",
            false,
            json!({ "scheduled_task_id": { "type": "string" } }),
            &["scheduled_task_id"],
        ),
        tool(
            "scheduled_task_deliveries",
            "Recent requests to a webhook task's URL, newest first: outcome, method, headers and query (credentials redacted), body, and the prompt it ran.",
            true,
            json!({ "scheduled_task_id": { "type": "string" } }),
            &["scheduled_task_id"],
        ),
        tool(
            "run_scheduled_task_now",
            "Run one scheduled task now. Needs a full-access or default caller. Returns its thread, or null if not started. Success means started, not finished.",
            false,
            json!({ "task_id": { "type": "string" } }),
            &["task_id"],
        ),
        tool(
            "link_pull_request",
            "Link a PR to this thread. Ochre shows its status and settles the thread on merge. For several PRs, use `link_pull_requests`.",
            false,
            pr_target(),
            &[],
        ),
        tool(
            "link_pull_requests",
            "Link several PRs to a thread. Use it instead of one `link_pull_request` per PR. URLs that are not PRs come back in `invalid_urls`.",
            false,
            json!({
                "thread_id": { "type": "string", "description": "Thread. Default: this thread." },
                "urls": { "type": "array", "items": { "type": "string" }, "minItems": 1 }
            }),
            &["urls"],
        ),
        tool(
            "unlink_pull_request",
            "Remove a PR link from this thread. Succeeds with `was_linked=false` when it was not linked.",
            false,
            pr_target(),
            &[],
        ),
        tool(
            "unlink_pull_requests",
            "Unlink a thread's PRs whose last known state is in `states`. Use it instead of one `unlink_pull_request` per PR. PRs with no known state stay linked.",
            false,
            json!({
                "thread_id": { "type": "string", "description": "Thread. Default: this thread." },
                "states": { "type": "array", "items": { "type": "string", "enum": ["open", "closed", "merged"] }, "minItems": 1 }
            }),
            &["states"],
        ),
        tool(
            "list_thread_pull_requests",
            "List a thread's PRs, with last known state. Not an end-of-work check.",
            true,
            json!({
                "thread_id": { "type": "string", "description": "Thread. Default: this thread." },
                "states": { "type": "array", "items": { "type": "string", "enum": ["open", "closed", "merged"] } }
            }),
            &[],
        ),
        tool(
            "watch_pull_request",
            "Watch an open PR for this thread, linking it if needed. Ochre wakes you on failed checks, passed required checks, new comments or reviews, conflicts, and once on merge or close unless you did it via CLI. Handle old comments first; only new ones wake you. After this call, end your turn. The watch stays on: do not call this again on a wake. A wake is not a merge decision. Check readiness yourself.",
            false,
            {
                let mut p = pr_target();
                p["until"] = json!({
                    "type": "string",
                    "enum": ["checks", "merged"],
                    "description": "How long this thread stays working. Omit to keep the current value; a new watch starts at \"checks\". \"checks\": until checks finish, for a PR you hand to the user. \"merged\": until it merges, closes or is unwatched, when you act on it yourself, such as merging after approval."
                });
                p
            },
            &[],
        ),
        tool(
            "unwatch_pull_request",
            "Stop watching a PR for this thread. It stays linked.",
            false,
            pr_target(),
            &[],
        ),
        tool(
            "theme_read",
            "Read Ochre's themes: the theme in use for light and dark, the built-in and custom theme ids, and with `theme_id` that theme's file. Includes a guide to the theme file format.",
            true,
            json!({ "theme_id": { "type": "string" } }),
            &[],
        ),
        tool(
            "theme_set",
            "Change Ochre's theme. `appearance` alone sets System, Light or Dark. `theme_id` alone switches to that built-in or custom theme. `theme_id` with `theme` (a theme file object) installs or replaces that custom theme and switches to it. Live full-access or default caller thread only.",
            false,
            json!({
                "theme_id": { "type": "string", "pattern": "^[a-z0-9][a-z0-9-]{0,47}$" },
                "theme": { "type": "object", "description": "A theme file: { name, appearance, canvas?, accent?, colors?, variants? } (see theme_read's guide)" },
                "appearance": { "type": "string", "enum": ["light", "dark", "system"] }
            }),
            &[],
        ),
        tool(
            "thread_delete",
            "Delete a thread and its history. Cannot be undone; ask the user first.",
            false,
            json!({ "thread_id": thread }),
            &["thread_id"],
        ),
    ]
}

/// Who calls a tool: an outside client with the owner's token, or an agent running inside a
/// thread with that session's token (T3's invocation scope).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Caller {
    Outside,
    Thread(ThreadId),
}

/// The link an agent names a thread by in its reply, in the angle brackets that make it a link
/// in Markdown (as T3's), so an agent that repeats it word for word gets a thread chip.
pub(crate) fn thread_link(id: &ThreadId) -> String {
    format!("<{}>", ochre_wire::thread_link::thread_link(id))
}

/// T3's runtime mode and interaction mode of an Ochre permission mode, which folds plan mode in.
pub(crate) fn mode_pair(mode: PermissionMode) -> (&'static str, &'static str) {
    match mode {
        PermissionMode::Plan => ("supervised", "plan"),
        PermissionMode::Supervised => ("supervised", "default"),
        PermissionMode::AcceptEdits => ("accept-edits", "default"),
        PermissionMode::FullAccess => ("full-access", "default"),
    }
}

/// The permission mode `runtime_mode` and `interaction_mode` ask for. `inherit` and an omitted
/// value take `inherited` (the caller's, else the default); plan mode wins over the runtime.
pub(crate) fn mode_from(
    runtime: Option<&str>,
    interaction: Option<&str>,
    inherited: PermissionMode,
) -> Result<PermissionMode, ToolError> {
    let (inherited_runtime, inherited_interaction) = mode_pair(inherited);
    let interaction = match interaction {
        None | Some("inherit") => inherited_interaction,
        Some(i @ ("default" | "plan")) => i,
        Some(other) => {
            return Err(ToolError(format!(
                "`interaction_mode` is default, plan or inherit, not {other}"
            )));
        }
    };
    let runtime = match runtime {
        None | Some("inherit") => inherited_runtime,
        Some(r @ ("supervised" | "accept-edits" | "full-access")) => r,
        Some(other) => {
            return Err(ToolError(format!(
                "`runtime_mode` is supervised, accept-edits, full-access or inherit, not {other}"
            )));
        }
    };
    Ok(match (interaction, runtime) {
        ("plan", _) => PermissionMode::Plan,
        (_, "accept-edits") => PermissionMode::AcceptEdits,
        (_, "full-access") => PermissionMode::FullAccess,
        _ => PermissionMode::Supervised,
    })
}

/// The shape of `mcp_server_update`'s `server` (T3's `mcpServerFields`).
fn mcp_server_schema() -> Value {
    let value = json!({
        "anyOf": [
            { "type": "string" },
            { "type": "object", "properties": { "secret_ref": { "type": "string" }, "prefix": { "type": "string" } }, "required": ["secret_ref"] },
            { "type": "object", "properties": { "stored": { "const": true } }, "required": ["stored"] }
        ]
    });
    json!({
        "type": ["object", "null"],
        "properties": {
            "enabled": { "type": "boolean" },
            "command": { "type": "string" },
            "args": { "type": "array", "items": { "type": "string" } },
            "env": { "type": "object", "additionalProperties": value },
            "url": { "type": "string" },
            "headers": { "type": "object", "additionalProperties": value },
            "oauth": {
                "type": "object",
                "properties": { "client_id": { "type": "string" }, "client_secret": value },
                "required": ["client_id"]
            }
        }
    })
}

/// Results of calls that carried a `client_request_id`, so a retry returns the first result
/// instead of doing it twice (T3 derives its command ids from the key; Ochre keeps the last 512
/// until it restarts).
fn retries() -> &'static std::sync::Mutex<Vec<(String, Value)>> {
    static RETRIES: std::sync::OnceLock<std::sync::Mutex<Vec<(String, Value)>>> =
        std::sync::OnceLock::new();
    RETRIES.get_or_init(Default::default)
}

fn retry_key(args: &Value, tool: &str) -> Option<String> {
    let key = args["client_request_id"].as_str()?.trim();
    (!key.is_empty()).then(|| {
        format!(
            "{tool}\0{}\0{key}",
            args["current_thread_id"].as_str().unwrap_or("outside")
        )
    })
}

fn replayed(args: &Value, tool: &str) -> Option<Value> {
    let key = retry_key(args, tool)?;
    let done = retries().lock().unwrap_or_else(|e| e.into_inner());
    done.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone())
}

fn remember(args: &Value, tool: &str, result: &Value) {
    let Some(key) = retry_key(args, tool) else {
        return;
    };
    let mut done = retries().lock().unwrap_or_else(|e| e.into_inner());
    if done.len() >= 512 {
        done.remove(0);
    }
    done.push((key, result.clone()));
}

/// The project settings `project_update` keeps beside the project: its default model, auto pull
/// and where its new threads start.
fn project_overrides_from(
    ochre: &Ochre,
    project_id: &ProjectId,
    args: &Value,
) -> Result<(), ToolError> {
    let model = args.get("default_model_selection");
    let auto_pull = args["auto_pull"].as_bool();
    let env = args.get("default_thread_env_mode");
    if model.is_none() && auto_pull.is_none() && env.is_none() {
        return Ok(());
    }
    let mut settings = ochre.settings();
    let overrides = settings
        .project_overrides
        .entry(project_id.as_str().to_owned())
        .or_default();
    match model {
        None => {}
        Some(Value::Null) => overrides.default_model = None,
        Some(v) => {
            let provider: ProviderKind = serde_json::from_value(v["provider"].clone())
                .map_err(|e| ToolError(format!("`default_model_selection.provider`: {e}")))?;
            overrides.default_model = Some((provider, v["model"].as_str().map(str::to_owned)));
        }
    }
    if let Some(v) = auto_pull {
        overrides.auto_pull = Some(v);
    }
    match env {
        None => {}
        Some(Value::Null) => overrides.default_thread_env_mode = None,
        Some(v) => {
            overrides.default_thread_env_mode = Some(
                v.as_str()
                    .and_then(ochre_engine::settings::ThreadEnvMode::parse)
                    .ok_or_else(|| {
                        ToolError("`default_thread_env_mode` is local or worktree.".into())
                    })?,
            );
        }
    }
    ochre.update_settings(settings)?;
    Ok(())
}

fn clipped_instructions(settings: &ochre_engine::settings::Settings) -> (String, bool) {
    let text = &settings.source_control.custom_instructions;
    (
        text.chars().take(4_000).collect::<String>(),
        text.chars().count() > 4_000,
    )
}

/// T3's `preferences` of `environment_read`.
fn preferences_json(
    settings: &ochre_engine::settings::Settings,
    instructions: &str,
    truncated: bool,
) -> Value {
    json!({
        "default_provider": settings.default_provider,
        "default_thread_env_mode": settings.default_thread_env_mode,
        "new_worktrees_start_from_origin": settings.new_worktrees_start_from_origin,
        "enable_provider_update_checks": settings.provider_update_checks,
        "background_activity": { "profile": settings.background_activity.profile },
        "source_control_writing_style": {
            "mode": settings.source_control.writing_style,
            "follow_change_request_templates": settings.source_control.follow_templates,
            "custom_instructions": instructions,
            "truncated": truncated,
        }
    })
}

fn runtime_mode_schema() -> Value {
    json!({ "type": "string", "enum": ["supervised", "accept-edits", "full-access"], "description": "Omit unless the user asks for a supervised child. Narrow modes pause for human approval, not read-only. Above yours is rejected." })
}

/// T3's `ModelSelection` / delegation `target`, on Ochre's provider names.
fn model_selection_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "provider": { "type": "string", "enum": ["claude-code", "codex", "pi", "muse", "open-code", "kiro", "grok", "fx", "acp"], "description": "From `orchestrator_capabilities`." },
            "provider_instance": { "type": "string", "description": "With provider `acp`: the added ACP agent's id." },
            "model": { "type": "string" },
            "options": { "type": "object", "description": "Ids vary by provider; see `orchestrator_capabilities`." }
        }
    })
}

/// The caller's runtime mode as a number, to hold a new thread's explicit one to it.
fn runtime_rank(runtime: &str) -> u8 {
    match runtime {
        "full-access" => 3,
        "accept-edits" => 2,
        _ => 1,
    }
}

/// The mode `thread_launch`, `create_threads` and `delegate_task` give a new thread: what its
/// `runtime_mode` and `interaction_mode` say, else the caller's, which they may not exceed.
fn child_mode(args: &Value, caller: PermissionMode) -> Result<PermissionMode, ToolError> {
    let runtime = args["runtime_mode"].as_str();
    if let Some(wanted) = runtime.filter(|r| *r != "inherit")
        && runtime_rank(wanted) > runtime_rank(mode_pair(caller).0)
    {
        return Err(ToolError(format!(
            "Runtime mode {wanted} is broader than this thread's {}.",
            mode_pair(caller).0
        )));
    }
    mode_from(runtime, args["interaction_mode"].as_str(), caller)
}

/// Saves a project's actions from `[{name, command, ...}]`.
async fn project_scripts_from(
    ochre: &Ochre,
    project_id: &ProjectId,
    list: &Value,
) -> Result<(), ToolError> {
    let mut scripts: Vec<ProjectScript> = Vec::new();
    for raw in list.as_array().cloned().unwrap_or_default() {
        let mut raw = raw;
        if raw.get("id").is_none() {
            raw["id"] = json!("");
        }
        scripts
            .push(serde_json::from_value(raw).map_err(|e| ToolError(format!("bad script: {e}")))?);
    }
    ochre.set_project_scripts(project_id, scripts).await?;
    Ok(())
}

fn rank(mode: PermissionMode) -> u8 {
    match mode {
        PermissionMode::Plan => 0,
        PermissionMode::Supervised => 1,
        PermissionMode::AcceptEdits => 2,
        PermissionMode::FullAccess => 3,
    }
}

fn mode_name(mode: PermissionMode) -> String {
    serde_json::to_value(mode)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Tools a delegated task's child thread does not see (T3's `hiddenFromSubagents`).
pub const HIDDEN_FROM_SUBAGENTS: [&str; 2] = ["watch_pull_request", "unwatch_pull_request"];

/// Tools only an outside client sees (T3's `hiddenFromThreads`).
pub const OUTSIDE_ONLY: [&str; 1] = ["thread_force_stop"];

/// Tools only an agent inside a thread sees (T3's `hiddenFromOutsideClients`).
pub const THREAD_ONLY: [&str; 13] = [
    "submit_output",
    "background_wait",
    "worktree_handoff",
    "worktree_status",
    "create_threads",
    "send_to_user",
    "tool_search",
    "delegate_task",
    "task_status",
    "task_cancel",
    "request_secret",
    "html_preview",
    "html_render",
];

// Tools whose `project_id` means "this thread's project" when a thread agent leaves it out.
const PROJECT_DEFAULTS: [&str; 11] = [
    "list_issues",
    "read_issue",
    "create_issue",
    "comment_on_issue",
    "set_issue_state",
    "list_scheduled_tasks",
    "thread_list",
    "thread_search",
    "thread_launch",
    "project_read",
    "project_scripts",
];
// Tools that change projects or settings, which only a full-access thread may call (T3's
// `writesEnvironment`).
const ENVIRONMENT_WRITES: [&str; 13] = [
    "process_signal",
    "run_scheduled_task_now",
    "project_create",
    "project_new",
    "project_clone",
    "project_update",
    "project_delete",
    "project_set_scripts",
    "mcp_server_update",
    "import_t3",
    "agent_sessions_import",
    "theme_set",
    "environment_preferences_update",
];

/// `[{path, name?}]` as the project tools take added folders.
fn tracked_folders_arg(value: &Value) -> Result<Vec<ochre_core::TrackedFolder>, ToolError> {
    let Some(list) = value.as_array() else {
        return Ok(Vec::new());
    };
    list.iter()
        .map(|f| {
            Ok(ochre_core::TrackedFolder {
                path: f["path"]
                    .as_str()
                    .ok_or_else(|| ToolError("each folder needs a `path`".into()))?
                    .to_owned(),
                name: f["name"].as_str().unwrap_or("").to_owned(),
            })
        })
        .collect()
}

pub(crate) fn schema_of(name: &str) -> Option<Value> {
    static DEFS: std::sync::OnceLock<Vec<Value>> = std::sync::OnceLock::new();
    DEFS.get_or_init(definitions)
        .iter()
        .find(|d| d["name"] == name)
        .cloned()
}

/// A tool call with the caller's defaults and limits: a thread agent acts on its own thread when
/// it names none, changes only threads within its permission mode, and writes only while its own
/// turn runs (T3's `McpToolAccess`).
pub async fn call_as(
    ochre: &Ochre,
    name: &str,
    args: &Value,
    caller: &Caller,
) -> Result<Value, ToolError> {
    let Caller::Thread(me) = caller else {
        return call(ochre, name, args).await;
    };
    if OUTSIDE_ONLY.contains(&name) {
        return Err(ToolError(
            "Force stop requires an external MCP client.".into(),
        ));
    }
    if name == "open_prompt_link" {
        return Err(ToolError(
            "`open_prompt_link` fills the person's draft, so it is for their own clients, not an agent in a thread."
                .into(),
        ));
    }
    if crate::preview_tools::NAMES.contains(&name) {
        // T3's `readsAsCaller` / `actsAsCaller`: acting needs the thread's own turn running.
        let live = ochre.read(|s| {
            s.threads
                .get(me)
                .is_some_and(|t| !t.archived && s.open_turn(me).is_some())
        });
        if crate::preview_tools::writes(name) && !live {
            return Err(ToolError(
                "The calling provider no longer owns an active thread run.".into(),
            ));
        }
        return crate::preview_tools::call(ochre, name, args, me).await;
    }
    if crate::pull_request_tools::NAMES.contains(&name) && !ochre.thread_has_forge(me) {
        return Err(ToolError(format!("unknown tool {name}")));
    }
    if crate::workflow_tools::NAMES.contains(&name) {
        // An agent in a thread reaches workflows through `ochre workflow`.
        return Err(ToolError(
            "`workflow` is for outside clients; an agent in a thread runs `ochre workflow ...` instead.".into(),
        ));
    }
    if crate::html_tools::NAMES.contains(&name) {
        let live = ochre.read(|s| {
            s.threads
                .get(me)
                .is_some_and(|t| !t.archived && s.open_turn(me).is_some())
        });
        if crate::html_tools::writes(name) && !live {
            return Err(ToolError(
                "The calling provider no longer owns an active thread run.".into(),
            ));
        }
        return crate::html_tools::call(ochre, name, args, me).await;
    }
    let Some(def) = schema_of(name) else {
        return Err(ToolError(format!("unknown tool {name}")));
    };
    let (my_mode, my_project, live) = ochre
        .read(|s| {
            s.threads.get(me).map(|t| {
                (
                    t.permission_mode,
                    t.project_id.clone(),
                    !t.archived && s.open_turn(me).is_some(),
                )
            })
        })
        .ok_or_else(|| ToolError("The calling thread was not found.".into()))?;
    let mut args = if args.is_object() {
        args.clone()
    } else {
        json!({})
    };
    let props = &def["inputSchema"]["properties"];
    if props.get("thread_id").is_some() && args["thread_id"].is_null() {
        args["thread_id"] = json!(me);
    }
    if PROJECT_DEFAULTS.contains(&name)
        && args["project_id"].is_null()
        && args["all_projects"].as_bool() != Some(true)
    {
        args["project_id"] = json!(my_project);
    }
    args["current_thread_id"] = json!(me);
    if name == "task_status" {
        let view = ochre.task_view(me, &str_arg(&args, "task_id")?.into(), true)?;
        return Ok(serde_json::to_value(view)?);
    }
    // T3 lets a read-only or plan-mode agent answer: `submit_output` writes only its own turn.
    if name == "submit_output" {
        let json = args["json"].as_str().unwrap_or_default();
        return match ochre.submit_output(me, json).await {
            Ok(turn_id) => Ok(json!({ "turn_id": turn_id })),
            Err(message) => Err(ToolError(message)),
        };
    }
    if name == "background_wait" {
        // As T3's `readsAsCaller`: Claude Code can start a turn by itself before Ochre has
        // one open, so a live turn is not asked for.
        let ids: Vec<String> = args["task_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(|s| s.trim().to_owned()))
            .filter(|s| !s.is_empty())
            .collect();
        if ids.is_empty() || ids.len() > 20 {
            return Err(ToolError("`task_ids` takes 1 to 20 task ids.".into()));
        }
        let waiting = args["waiting"].as_bool().unwrap_or(true);
        let needs_user = args["needs_user_action"] == true;
        let (matched, unmatched) = ochre
            .await_background(me, &ids, waiting, needs_user)
            .await?;
        if waiting && matched.is_empty() {
            return Err(ToolError(format!(
                "None of these is background work this thread started: {}.",
                unmatched.join(", ")
            )));
        }
        return Ok(json!({ "matched": matched, "unmatched": unmatched }));
    }
    if name == "send_to_user" {
        if !live {
            return Err(ToolError(
                "The calling provider no longer owns an active thread run.".into(),
            ));
        }
        let message = args["message"].as_str().unwrap_or("");
        let length = message.chars().count();
        if length == 0 || length > 4000 {
            return Err(ToolError(
                "`message` is 1 to 4000 characters of Markdown.".into(),
            ));
        }
        // The timeline shows the tool's result as the agent's own words.
        return Ok(json!({
            "sent_message": message,
            "message": "Shown to the user. Don't repeat it.",
        }));
    }
    if name == "worktree_handoff" {
        if !live {
            return Err(ToolError(
                "The calling provider no longer owns an active thread run.".into(),
            ));
        }
        let input = ochre_engine::worktree_handoff::HandoffInput {
            branch: str_arg(&args, "branch")?.to_owned(),
            base_ref: args["base_ref"].as_str().map(str::to_owned),
            start_from_origin: args["start_from_origin"].as_bool(),
            run_setup_script: args["run_setup_script"].as_bool(),
            continuation_prompt: args["continuation_prompt"].as_str().map(str::to_owned),
        };
        return ochre.worktree_handoff(me, input).await.map_err(ToolError);
    }
    if name == "tool_search" {
        let subagent = ochre.read(|s| {
            s.threads
                .get(me)
                .is_some_and(|t| t.delegated_from.is_some())
        });
        let no_forge = !ochre.thread_has_forge(me);
        // T3 leaves out what `isEnabled()` says is off for this thread.
        let mut unavailable: Vec<&str> = vec![];
        if !ochre.agent_browser_access(me) {
            unavailable.extend(crate::preview_tools::NAMES);
        }
        if ochre.read(|s| {
            s.threads
                .get(me)
                .is_none_or(|t| t.provider != ProviderKind::ClaudeCode)
        }) {
            unavailable.push("background_wait");
        }
        unavailable.extend(crate::workflow_tools::NAMES);
        if !ochre.thread_groups_enabled() {
            unavailable.extend(GROUP_TOOLS);
        }
        return Ok(tool_search(
            args["query"].as_str().unwrap_or_default(),
            subagent,
            no_forge,
            &unavailable,
        ));
    }
    if def["annotations"]["readOnlyHint"] == true || READS_AS_CALLER.contains(&name) {
        return call(ochre, name, &args).await;
    }
    if !live {
        return Err(ToolError(
            "The calling provider no longer owns an active thread run.".into(),
        ));
    }
    if ENVIRONMENT_WRITES.contains(&name) && my_mode != PermissionMode::FullAccess {
        return Err(ToolError(
            "Changing projects or environment settings needs a live full-access calling thread."
                .into(),
        ));
    }
    // The thread a write lands on: the one named, or the one a request belongs to.
    let target = match name {
        "request_respond" => {
            let request: RequestId = str_arg(&args, "request_id")?.into();
            let (thread, approval) = ochre
                .read(|s| {
                    s.requests.get(&request).map(|r| {
                        (
                            r.thread_id.clone(),
                            matches!(r.kind, RequestKind::ToolApproval { .. }),
                        )
                    })
                })
                .ok_or_else(|| ToolError("The pending request was not found.".into()))?;
            // As T3's `t3_pending_request`: agents answer questions, never approvals.
            if approval {
                return Err(ToolError(
                    "An agent cannot answer a tool approval; the user does.".into(),
                ));
            }
            Some(thread)
        }
        "thread_launch" => None,
        _ => args["thread_id"].as_str().map(ThreadId::from),
    };
    if let Some(target) = target.filter(|t| t != me)
        && let Some(mode) = ochre.read(|s| s.threads.get(&target).map(|t| t.permission_mode))
        && rank(mode) > rank(my_mode)
    {
        return Err(ToolError(format!(
            "Thread \"{target}\" runs in {}, above this caller's {} limit. This call does not create an approval request. Have the user act directly in the target thread.",
            mode_name(mode),
            mode_name(my_mode)
        )));
    }
    if name == "thread_interrupt"
        && let Some(t) = args["thread_id"].as_str()
        && ochre.read(|s| {
            s.threads
                .get(&ThreadId::from(t))
                .is_some_and(|t| t.delegated_from.is_some())
        })
    {
        return Err(ToolError(
            "This thread is a delegated task. Stop it with `task_cancel`.".into(),
        ));
    }
    // A thread it starts runs within its own mode: an explicit broader one is refused, and
    // what is left out is its own (model, modes, project).
    if name == "thread_launch" {
        // The project's own layout commands run for an agent's worktree only from Full access.
        args["requested_by"] = json!(me);
        args["permission_mode"] = json!(child_mode(&args, my_mode)?);
        let mine = ochre.read(|s| s.threads.get(me).cloned());
        if let Some(t) = mine.filter(|_| !args["model_selection"].is_object()) {
            args["model_selection"] = json!({
                "provider": t.provider,
                "provider_instance": t.provider_instance,
                "model": t.model,
                "options": t.model_options,
            });
        }
    }
    // T3: a thread that settles itself while its turn runs settles when the turn ends.
    if name == "thread_shelve"
        && args["action"].as_str() == Some("settle")
        && args["thread_id"].as_str() == Some(me.as_str())
        && live
    {
        ochre.settle_when_turn_ends(me);
        return Ok(json!({ "settles_when_turn_ends": true }));
    }
    // The calling thread's own tasks.
    match name {
        "delegate_task" => {
            let target = &args["target"];
            let options = target["options"].as_object().map(|o| {
                o.iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            v.as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| v.to_string()),
                        )
                    })
                    .collect()
            });
            let provider = match target.get("provider").filter(|v| !v.is_null()) {
                Some(v) => Some(
                    serde_json::from_value(v.clone())
                        .map_err(|e| ToolError(format!("`target.provider`: {e}")))?,
                ),
                None => None,
            };
            // Left out, a child runs as its parent does; it never runs broader.
            let permission_mode = Some(child_mode(&args, my_mode)?);
            let wait = args["mode"].as_str() == Some("wait");
            let view = ochre
                .delegate_task(
                    me,
                    ochre_engine::delegation::DelegateTask {
                        task: str_arg(&args, "task")?.to_owned(),
                        title: args["title"].as_str().map(str::to_owned),
                        role: args["role"].as_str().map(str::to_owned),
                        provider,
                        provider_instance: target["provider_instance"].as_str().map(str::to_owned),
                        model: target["model"].as_str().map(str::to_owned),
                        model_options: options,
                        worktree: args["isolation"].as_str() == Some("worktree"),
                        permission_mode,
                        wait_ms: wait.then(|| {
                            args["timeout_ms"].as_f64().map_or(
                                ochre_engine::delegation::MAX_WAIT_MS,
                                |ms| {
                                    (ms.max(0.0) as u64).min(ochre_engine::delegation::MAX_WAIT_MS)
                                },
                            )
                        }),
                        client_request_id: args["client_request_id"].as_str().map(str::to_owned),
                        output_schema: args.get("output_schema").filter(|v| v.is_object()).cloned(),
                    },
                )
                .await?;
            return Ok(serde_json::to_value(view)?);
        }
        "create_threads" => {
            if let Some(done) = replayed(&args, "create_threads") {
                return Ok(done);
            }
            let requests = args["threads"].as_array().cloned().unwrap_or_default();
            if requests.is_empty() || requests.len() > 20 {
                return Err(ToolError("`threads` takes 1 to 20 threads.".into()));
            }
            let mine = ochre
                .read(|s| s.threads.get(me).cloned())
                .ok_or_else(|| ToolError("The calling thread was not found.".into()))?;
            let mut made: Vec<(ThreadId, Option<TurnId>)> = vec![];
            for request in &requests {
                let outcome = async {
                    let prompt = request["prompt"].as_str().unwrap_or("");
                    if prompt.chars().count() > 120_000 {
                        return Err(ToolError("`prompt` is at most 120000 characters.".into()));
                    }
                    let mode = child_mode(request, my_mode)?;
                    let target = &request["target"];
                    let provider: ProviderKind =
                        match target.get("provider").filter(|v| !v.is_null()) {
                            Some(v) => serde_json::from_value(v.clone())
                                .map_err(|e| ToolError(format!("`target.provider`: {e}")))?,
                            None => mine.provider,
                        };
                    let same = provider == mine.provider
                        && target["provider_instance"]
                            .as_str()
                            .is_none_or(|i| Some(i) == mine.provider_instance.as_deref());
                    let launch = LaunchThread {
                        project_id: mine.project_id.clone(),
                        title: request["title"]
                            .as_str()
                            .unwrap_or("")
                            .trim()
                            .chars()
                            .take(512)
                            .collect(),
                        provider,
                        provider_instance: target["provider_instance"]
                            .as_str()
                            .map(str::to_owned)
                            .or_else(|| mine.provider_instance.clone().filter(|_| same)),
                        model: target["model"]
                            .as_str()
                            .map(str::to_owned)
                            .or_else(|| mine.model.clone().filter(|_| same)),
                        model_options: string_options(&target["options"]).unwrap_or_else(|| {
                            if same {
                                mine.model_options.clone()
                            } else {
                                Default::default()
                            }
                        }),
                        permission_mode: mode,
                        prompt: (!prompt.trim().is_empty()).then(|| prompt.to_owned()),
                        delegated_from: None,
                    };
                    // The checkout the caller works in: its worktree, or the project folder.
                    let worktree = mine.worktree.as_ref().map(|w| ochre_engine::NewWorktree {
                        base_ref: None,
                        branch: None,
                        start_from_origin: false,
                        path: Some(w.path.clone()),
                        repositories: None,
                        requested_by: Some(me.clone()),
                    });
                    Ok(ochre.launch_thread_in(launch, worktree).await?)
                }
                .await;
                match outcome {
                    Ok(pair) => made.push(pair),
                    Err(e) => {
                        // All or none, as T3 rolls the batch back.
                        for (id, _) in &made {
                            let _ = ochre.delete_thread(id).await;
                        }
                        return Err(ToolError(format!("{} No thread was created.", e.0)));
                    }
                }
            }
            for (id, _) in &made {
                ochre.join_spawned_thread(me, id).await;
            }
            let threads: Vec<Value> = made
                .iter()
                .map(|(id, turn)| launched_json(ochre, id, turn.as_ref()))
                .collect();
            let out = json!({ "threads": threads });
            remember(&args, "create_threads", &out);
            return Ok(out);
        }
        "request_secret" => {
            let fields: Vec<SecretField> = match args.get("fields").filter(|v| !v.is_null()) {
                Some(v) => serde_json::from_value(v.clone())
                    .map_err(|e| ToolError(format!("`fields`: {e}")))?,
                None => vec![],
            };
            if !fields.is_empty() && args["delivery"].as_str() == Some("secret_ref") {
                return Err(ToolError("`fields` values are saved as files. Leave out `value` and `delivery: \"secret_ref\"`.".into()));
            }
            if args["value"].is_string() && args["delivery"].as_str() == Some("secret_ref") {
                return Err(ToolError(
                    "A pasted `value` is saved as a file. Leave out `delivery: \"secret_ref\"`."
                        .into(),
                ));
            }
            let answer = ochre
                .request_secret(
                    me,
                    ochre_engine::secret_requests::SecretAsk {
                        label: str_arg(&args, "label")?.trim().to_owned(),
                        reason: str_arg(&args, "reason")?.trim().to_owned(),
                        url: args["url"].as_str().map(str::to_owned),
                        placeholder: args["placeholder"].as_str().map(str::to_owned),
                        file: args["delivery"].as_str() == Some("file"),
                        fields,
                        value: args["value"].as_str().map(str::to_owned),
                        timeout_ms: args["timeout_ms"].as_u64(),
                        client_request_id: args["client_request_id"].as_str().map(str::to_owned),
                    },
                )
                .await?;
            return Ok(answer);
        }
        // A `secret_ref` is spent for this thread's project and saved as a secret.
        "mcp_server_update" => {
            let mut server = args.get("server").cloned().unwrap_or(Value::Null);
            for field in ["env", "headers", "oauth"] {
                let Some(vars) = server.get_mut(field).and_then(Value::as_object_mut) else {
                    continue;
                };
                for value in vars.values_mut() {
                    let Some(o) = value.as_object() else { continue };
                    if o.contains_key("secret") {
                        return Err(ToolError("Values are saved as written; a secret is `${ENV_VAR}`, `{ secret_ref, prefix? }` or `{ stored: true }`.".into()));
                    }
                    let Some(r) = o
                        .get("secret_ref")
                        .or_else(|| o.get("secretRef"))
                        .and_then(Value::as_str)
                    else {
                        continue;
                    };
                    let secret = ochre.consume_secret_ref(r, &my_project)?;
                    let prefix = o.get("prefix").and_then(Value::as_str).unwrap_or("");
                    *value = json!({ "secret": format!("{prefix}{secret}") });
                }
            }
            let project = args["project_id"].as_str().map(ProjectId::from);
            ochre.mcp_server_save(
                project.as_ref(),
                None,
                str_arg(&args, "name")?,
                Some(&server),
                true,
            )?;
            return Ok(json!({ "servers": ochre.mcp_servers_read(project.as_ref())["servers"] }));
        }
        "task_cancel" => {
            if let Some(done) = replayed(&args, "task_cancel") {
                return Ok(done);
            }
            let done = ochre
                .task_cancel_because(
                    me,
                    &str_arg(&args, "task_id")?.into(),
                    args["reason"].as_str(),
                )
                .await?;
            remember(&args, "task_cancel", &done);
            return Ok(done);
        }
        "schedule_task" => return schedule_task(ochre, &args, Some(me)),
        "delete_scheduled_task" => {
            let id = str_arg(&args, "scheduled_task_id")?;
            if let Some(task) = ochre.scheduled_task(id)
                && rank(task.permission_mode) > rank(my_mode)
            {
                return Err(ToolError(format!(
                    "Scheduled task {id} runs in {}, above this caller's {} limit.",
                    mode_name(task.permission_mode),
                    mode_name(my_mode)
                )));
            }
        }
        _ => {}
    }
    call(ochre, name, &args).await
}

fn task_summary(
    ochre: &Ochre,
    t: &ochre_engine::scheduled_tasks::ScheduledTask,
    created: bool,
) -> Value {
    use ochre_engine::scheduled_tasks::{Schedule, ThreadMode};
    let mut v = json!({
        "scheduled_task_id": t.id,
        "title": t.title,
        "prompt": t.prompt,
        "enabled": t.enabled,
        "project_id": t.project_id,
        "bound_thread_id": t.thread_id,
        "fresh_session": t.thread_mode == ThreadMode::FreshSession,
        "schedule": t.schedule,
        "next_run_at": t.next_run_at.map(ochre_engine::milestones::iso),
        // A fresh-session or new-thread task always queues; the stored mode returns with `continue`.
        "send_mode": t.effective_send_mode(),
        // T3: still Running until the run's turn ends or while its message waits in the queue.
        "last_run_status": t.reported_status(),
        "last_run_error": t.last_run_error,
        "run_count": t.run_count,
    });
    if t.is_queued() {
        v["last_run_queued"] = json!(true);
    }
    if let Some(reason) = ochre.task_blocked_by_policy(t) {
        v["blocked_by_policy"] = json!(reason);
    }
    if let Schedule::Webhook(config) = &t.schedule {
        v["webhook_signature"] = json!(if config.signature.is_some()
            && ochre.webhook_has_secret(&t.id)
        {
            "set"
        } else {
            "none"
        });
        // As T3: the URL only when the task is made, not in lists.
        if created && let Some(token) = &t.webhook_token {
            v["webhook_path"] = json!(format!("/api/hooks/{}/{token}", t.id));
        }
    }
    v
}

/// T3's schedule shapes, camelCase or snake_case, as an object or JSON text.
fn schedule_from(v: &Value) -> Result<ochre_engine::scheduled_tasks::Schedule, ToolError> {
    let mut v = match v {
        Value::String(s) => {
            serde_json::from_str(s).map_err(|e| ToolError(format!("`schedule`: {e}")))?
        }
        other => other.clone(),
    };
    if let Some(o) = v.as_object_mut() {
        for (camel, snake) in [
            ("everyMs", "every_ms"),
            ("timeOfDay", "time_of_day"),
            ("runAt", "run_at"),
            ("maxDeliveryAgeMinutes", "max_delivery_age_minutes"),
        ] {
            if let Some(x) = o.remove(camel) {
                o.insert(snake.into(), x);
            }
        }
    }
    serde_json::from_value(v).map_err(|e| ToolError(format!("`schedule`: {e}")))
}

/// `schedule_task`, as an outside client (no `caller`) or a thread's agent, whose project,
/// thread, model and permission mode a new task takes (T3: a task never runs past its maker).
fn schedule_task(
    ochre: &Ochre,
    args: &Value,
    caller: Option<&ThreadId>,
) -> Result<Value, ToolError> {
    use ochre_engine::scheduled_tasks::{SendMode, TaskInput, ThreadMode};
    let me = caller.and_then(|c| ochre.read(|s| s.threads.get(c).cloned()));
    let update = args["scheduled_task_id"].as_str().map(str::to_owned);
    let project = args["project_id"]
        .as_str()
        .map(ProjectId::from)
        .or_else(|| me.as_ref().map(|t| t.project_id.clone()));
    let schedule = match args.get("schedule").filter(|v| !v.is_null()) {
        Some(v) => Some(schedule_from(v)?),
        None => None,
    };
    let mut input = TaskInput {
        id: update.clone(),
        title: args["title"].as_str().map(str::to_owned),
        prompt: args["prompt"].as_str().map(str::to_owned),
        enabled: args["enabled"].as_bool(),
        schedule,
        project_id: project.clone(),
        // Omitted keeps the stored mode, which may be one only Settings offers. An agent never
        // sets a gate script: it is a command the host runs.
        send_mode: match args["send_mode"].as_str() {
            Some("queue") => Some(SendMode::Queue),
            Some("auto") => Some(SendMode::Auto),
            Some(other) => {
                return Err(ToolError(format!(
                    "`send_mode` is queue or auto, not {other}."
                )));
            }
            None => None,
        },
        ..Default::default()
    };
    if update.is_none() {
        let Some(project) = &project else {
            return Err(ToolError(
                "Pass project_id: this MCP client is not running inside a thread.".into(),
            ));
        };
        if input.prompt.is_none() || input.schedule.is_none() {
            return Err(ToolError(
                "A new scheduled task needs `prompt` and `schedule`.".into(),
            ));
        }
        if let Some(key) = args["client_request_id"].as_str() {
            let who = caller.map_or_else(|| "outside".to_owned(), ToString::to_string);
            let hash = ochre_engine::secrets::encode(&format!("{who}\0{key}"));
            input.id = Some(format!("scheduled-task:{hash}"));
        }
        if let Some(t) = &me {
            input.provider = Some(t.provider);
            input.provider_instance = Some(t.provider_instance.clone());
            input.model = Some(t.model.clone());
            input.model_options = Some(t.model_options.clone());
            input.permission_mode = Some(t.permission_mode);
            input.created_by = Some("agent".into());
        } else {
            input.created_by = Some("agent".into());
            let _ = project;
        }
    }
    let bind = args["bind_to_current_thread"].as_bool().or_else(|| {
        (update.is_none()).then(|| {
            me.as_ref()
                .is_some_and(|t| Some(&t.project_id) == project.as_ref())
        })
    });
    match bind {
        Some(true) => {
            let t = me.as_ref().ok_or_else(|| {
                ToolError(
                    "bind_to_current_thread needs an agent running inside an Ochre thread.".into(),
                )
            })?;
            if Some(&t.project_id) != project.as_ref() {
                return Err(ToolError("bind_to_current_thread binds to this thread, which belongs to a different project.".into()));
            }
            input.thread_id = Some(Some(t.id.clone()));
            input.thread_mode = Some(if args["fresh_session"].as_bool() == Some(true) {
                ThreadMode::FreshSession
            } else {
                ThreadMode::Continue
            });
        }
        Some(false) => {
            input.thread_id = Some(None);
            input.thread_mode = Some(if args["fresh_session"].as_bool() == Some(true) {
                ThreadMode::FreshSession
            } else {
                ThreadMode::NewThread
            });
        }
        None => {
            if let Some(fresh) = args["fresh_session"].as_bool() {
                input.thread_mode = Some(if fresh {
                    ThreadMode::FreshSession
                } else {
                    ThreadMode::Continue
                });
            }
        }
    }
    // A caller never changes a task that runs past its own mode.
    if let (Some(t), Some(id)) = (&me, &update)
        && let Some(existing) = ochre.scheduled_task(id)
        && rank(existing.permission_mode) > rank(t.permission_mode)
    {
        return Err(ToolError(format!(
            "Scheduled task {id} runs in {}, above this caller's {} limit.",
            mode_name(existing.permission_mode),
            mode_name(t.permission_mode)
        )));
    }
    let created = update.is_none()
        && input
            .id
            .as_deref()
            .is_none_or(|id| ochre.scheduled_task(id).is_none());
    let task = ochre.upsert_scheduled_task(input).map_err(|e| {
        ToolError(format!(
            "Could not {} task: {e}",
            if created {
                "schedule"
            } else {
                "update scheduled"
            }
        ))
    })?;
    Ok(task_summary(ochre, &task, created))
}

fn pr_target() -> Value {
    json!({
        "thread_id": { "type": "string", "description": "Thread. Default: this thread." },
        "url": { "type": "string" },
        "repository": { "type": "string", "description": "With `number`, when no `url`." },
        "number": { "type": "integer", "minimum": 1, "description": "With `repository`, when no `url`." },
        "host": { "type": "string", "description": "Default: this project's host." }
    })
}

fn target_input(args: &Value) -> ochre_engine::pr_watch::TargetInput {
    ochre_engine::pr_watch::TargetInput {
        url: args["url"].as_str().map(str::to_owned),
        repository: args["repository"].as_str().map(str::to_owned),
        number: args["number"].as_u64(),
        host: args["host"].as_str().map(str::to_owned),
    }
}

fn linked(
    ochre: &Ochre,
    thread: &ThreadId,
    t: &ochre_engine::pr_watch::Target,
) -> Result<bool, ToolError> {
    Ok(ochre.thread_pull_requests(thread)?.iter().any(|l| {
        l.host.eq_ignore_ascii_case(&t.host)
            && l.repository.eq_ignore_ascii_case(&t.repository)
            && l.number == t.number
    }))
}

/// T3's `PullRequestNumbersByRepository`.
fn by_repository(targets: &[ochre_engine::pr_watch::Target]) -> Value {
    let mut groups: Vec<(String, String, Vec<u64>)> = vec![];
    for t in targets {
        match groups
            .iter_mut()
            .find(|g| g.0 == t.host && g.1 == t.repository)
        {
            Some(g) => g.2.push(t.number),
            None => groups.push((t.host.clone(), t.repository.clone(), vec![t.number])),
        }
    }
    json!(groups.into_iter().map(|(host, repository, numbers)| json!({ "host": host, "repository": repository, "numbers": numbers })).collect::<Vec<_>>())
}

/// The folder a git tool works in: the thread's, else the project's, or the repository in it
/// that the argument `key` names or that is the only one.
async fn folder(ochre: &Ochre, args: &Value, key: &str) -> Result<std::path::PathBuf, ToolError> {
    let thread = args["thread_id"].as_str().map(ThreadId::from);
    let project = args["project_id"].as_str().map(ProjectId::from);
    let repository = args[key].as_str().map(str::to_owned);
    let ochre = ochre.clone();
    let found = tokio::task::spawn_blocking(move || {
        ochre.git_folder_in(thread.as_ref(), project.as_ref(), repository.as_deref())
    });
    Ok(found.await.map_err(|e| ToolError(e.to_string()))??)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;

/// Saves one `{path}` or `{name, data}` attachment argument into the attachments folder:
/// its name and its saved file.
fn save_attachment_arg(ochre: &Ochre, a: &Value) -> Result<(String, String, bool), ToolError> {
    use base64::Engine as _;
    let (name, bytes) = match (a["path"].as_str(), a["data"].as_str()) {
        (Some(path), _) => {
            let p = std::path::Path::new(path);
            let name = a["name"].as_str().map(str::to_owned).unwrap_or_else(|| {
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "file".into())
            });
            let bytes = std::fs::read(p).map_err(|e| ToolError(format!("{path}: {e}")))?;
            (name, bytes)
        }
        (None, Some(data)) => {
            let name = a["name"]
                .as_str()
                .ok_or_else(|| ToolError("an attachment with `data` needs a `name`".into()))?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data.trim())
                .map_err(|_| ToolError(format!("{name}: `data` is not base64")))?;
            (name.to_owned(), bytes)
        }
        _ => {
            return Err(ToolError(
                "each attachment needs `path`, or `name` and `data`".into(),
            ));
        }
    };
    let image = ochre_engine::provider::attachments::image_type(&name).is_some();
    let cap = if image {
        MAX_IMAGE_BYTES
    } else {
        MAX_FILE_BYTES
    };
    if bytes.is_empty() || bytes.len() as u64 > cap {
        return Err(ToolError(format!(
            "{name}: {} must be 1 byte to {} MiB",
            if image { "an image" } else { "a file" },
            cap / (1024 * 1024)
        )));
    }
    let file = ochre.save_attachment(&name, &bytes)?;
    Ok((name, file, image))
}

/// The message with each attachment saved and linked as the composer does: `{path}` of a file on
/// this machine, or `{name, data}` with base64 bytes.
fn with_attachments(ochre: &Ochre, text: &str, attachments: &Value) -> Result<String, ToolError> {
    let Some(list) = attachments.as_array().filter(|a| !a.is_empty()) else {
        return Ok(text.to_owned());
    };
    if list.len() > 8 {
        return Err(ToolError("at most 8 attachments".into()));
    }
    let mut links = vec![];
    for a in list {
        let (name, file, image) = save_attachment_arg(ochre, a)?;
        let bang = if image { "!" } else { "" };
        links.push(format!(
            "{bang}[{}](attachment:{file})",
            name.replace(['[', ']'], "")
        ));
    }
    Ok(if text.trim().is_empty() {
        links.join(" ")
    } else {
        format!("{}\n\n{}", text.trim_end(), links.join(" "))
    })
}

/// A question response's files: question text -> `{path}` / `{name, data}` attachments, saved.
async fn answer_files(
    ochre: &Ochre,
    attachments: &Value,
) -> Result<
    std::collections::BTreeMap<String, Vec<ochre_engine::provider::attachments::AnswerFile>>,
    ToolError,
> {
    let mut out = std::collections::BTreeMap::new();
    let Some(map) = attachments.as_object() else {
        return Ok(out);
    };
    let total: usize = map.values().filter_map(Value::as_array).map(Vec::len).sum();
    if total > ochre_engine::provider::attachments::MAX_ANSWER_FILES {
        return Err(ToolError(
            "You can attach up to 100 files per message or question response.".into(),
        ));
    }
    for (question, list) in map {
        let list = list.as_array().ok_or_else(|| {
            ToolError("`attachments` must map each question to a list of attachments".into())
        })?;
        let mut files = Vec::new();
        for a in list {
            let (name, file, _) = save_attachment_arg(ochre, a)?;
            files.push(ochre_engine::provider::attachments::AnswerFile { file, name });
        }
        out.insert(question.clone(), files);
    }
    Ok(out)
}

/// T3's `sourcePoint`: `{type: latest_stable | run | checkpoint, ...}`; `turn_id` alone is a run.
fn source_point(args: &Value) -> Result<ochre_core::merge::SourcePoint, ToolError> {
    use ochre_core::merge::SourcePoint;
    let point = &args["source_point"];
    let text = |key: &str| point[key].as_str().map(str::to_owned);
    match point["type"].as_str() {
        None => Ok(match args["turn_id"].as_str() {
            Some(turn) => SourcePoint::Turn {
                turn_id: turn.into(),
            },
            None => SourcePoint::LatestStable,
        }),
        Some("latest_stable") => Ok(SourcePoint::LatestStable),
        Some("run") => Ok(SourcePoint::Turn {
            turn_id: ochre_core::TurnId::from(
                text("run_id")
                    .or_else(|| text("turn_id"))
                    .ok_or_else(|| ToolError("`source_point.run_id` is missing".into()))?
                    .as_str(),
            ),
        }),
        Some("checkpoint") => Ok(SourcePoint::Checkpoint {
            checkpoint_id: text("checkpoint_id")
                .ok_or_else(|| ToolError("`source_point.checkpoint_id` is missing".into()))?,
        }),
        Some(other) => Err(ToolError(format!(
            "`source_point.type` must be latest_stable, run or checkpoint, not {other}"
        ))),
    }
}

/// T3's `tool_search`: the tools whose name or description fits the query, best first (an exact
/// name 100, a name part 3, a description part 1), at most 10 with their input schemas kept
/// under 8,000 bytes in all. Ochre lists every tool up front, so nothing is loaded by it.
/// `{ id: value }` model options as the strings a thread stores.
fn string_options(value: &Value) -> Option<std::collections::BTreeMap<String, String>> {
    value.as_object().map(|o| {
        o.iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    v.as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.to_string()),
                )
            })
            .collect()
    })
}

/// A new thread as `thread_launch` and `create_threads` report it.
fn launched_json(ochre: &Ochre, thread: &ThreadId, turn: Option<&TurnId>) -> Value {
    ochre.read(|s| {
        let t = s.threads.get(thread);
        json!({
            "thread_id": thread,
            "link": thread_link(thread),
            "project_id": t.map(|t| t.project_id.clone()),
            "title": t.map(|t| t.title.clone()),
            "model_selection": t.map(|t| json!({
                "provider": t.provider,
                "provider_instance": t.provider_instance,
                "model": t.model,
                "options": t.model_options,
            })),
            "run_id": turn,
            "status": turn.and_then(|id| s.turns.get(id)).map(|turn| ochre_engine::thread_run::turn_status(s, turn)),
        })
    })
}

/// Claude Code saves MCP results over about 25k tokens to a file instead of showing them. Bytes,
/// not characters: CJK text runs near one token per character (T3's `THREAD_RESULT_MAX_BYTES`).
const THREAD_RESULT_MAX_BYTES: usize = 30_000;

/// How many leading rows of a `thread_list` page fit [`THREAD_RESULT_MAX_BYTES`]; never zero for
/// a non-empty page, so paging always moves on.
fn thread_list_rows_within_budget(envelope: &Value, rows: &[Value]) -> usize {
    let total = envelope["total"].clone();
    // The page ends with `null` or a cursor below `total`: count the wider of the two.
    let wrapped = |next: Value| {
        let mut e = envelope.clone();
        e["threads"] = json!([]);
        e["next_cursor"] = next;
        e.to_string().len()
    };
    let mut bytes = wrapped(Value::Null).max(wrapped(total));
    let mut count = 0;
    for row in rows {
        bytes += row.to_string().len() + usize::from(count > 0);
        if count > 0 && bytes > THREAD_RESULT_MAX_BYTES {
            break;
        }
        count += 1;
    }
    count
}

/// T3's `thread_read`: a page of the thread's items by position, with its newest runs.
/// Tools that exist only while Labs, Thread groups is on, so agents see nothing of groups.
pub const GROUP_TOOLS: [&str; 1] = ["thread_group"];

/// A thread as the tools show it: its group only while Thread groups is on.
fn thread_value(ochre: &Ochre, summary: &ochre_engine::ThreadSummary) -> Value {
    let mut v = serde_json::to_value(summary).unwrap_or_default();
    if !ochre.thread_groups_enabled()
        && let Some(v) = v.as_object_mut()
    {
        v.remove("group");
    }
    v
}

async fn thread_group(ochre: &Ochre, args: &Value) -> Result<Value, ToolError> {
    if !ochre.thread_groups_enabled() {
        return Err(ToolError(
            "Thread groups is off on this machine. The user can turn it on in its Settings → Labs."
                .into(),
        ));
    }
    let thread: ThreadId = str_arg(args, "thread_id")?.into();
    let current = ochre
        .read(|s| s.threads.get(&thread).map(|t| t.group.clone()))
        .ok_or_else(|| ToolError(format!("not found: thread {thread}")))?;
    let (group, expected) = match str_arg(args, "action")? {
        "ungroup" => (None, None),
        "group" => {
            let given = args
                .get("group")
                .filter(|v| !v.is_null())
                .ok_or_else(|| ToolError("group requires `group` with an id and name.".into()))?;
            let mut group: ochre_core::ThreadGroup = serde_json::from_value(given.clone())
                .map_err(|e| ToolError(format!("`group`: {e}")))?;
            // Repeating a call, or renaming the thread's own group, is safe. Moving is the
            // user's call.
            if let Some(current) = &current {
                if current.id != group.id {
                    return Err(ToolError(format!(
                        "Thread is already in the group \"{}\" ({}). Use ungroup first to move it.",
                        current.name, current.id
                    )));
                }
                group.icon = group.icon.or_else(|| current.icon.clone());
            }
            (Some(group), Some(current))
        }
        other => return Err(ToolError(format!("unknown action `{other}`"))),
    };
    ochre.set_thread_group(&thread, group, expected).await?;
    Ok(json!({ "group": ochre.read(|s| s.threads.get(&thread).and_then(|t| t.group.clone())) }))
}

fn thread_read(ochre: &Ochre, args: &Value) -> Result<Value, ToolError> {
    let thread: ThreadId = str_arg(args, "thread_id")?.into();
    let view = ochre
        .read_thread(&thread)
        .ok_or_else(|| ToolError(format!("not found: thread {thread}")))?;
    let max_chars = args["max_chars_per_item"]
        .as_u64()
        .map_or(20_000, |n| n.clamp(1, 20_000)) as usize;
    if let Some(id) = args["item_id"].as_str() {
        let item = view
            .items
            .iter()
            .find(|i| i.id.as_str() == id)
            .ok_or_else(|| ToolError(format!("not found: item {id}")))?;
        let offset = args["text_offset"].as_u64().unwrap_or(0) as usize;
        let (item, next) = ochre_core::handoff::read_item_text(item, offset, max_chars);
        return Ok(json!({ "item": item, "next_text_offset": next }));
    }
    let activity = args["view"].as_str() == Some("activity");
    // Positions count the items of the view, oldest first.
    let all: Vec<(usize, &Item)> = view
        .items
        .iter()
        .filter(|i| {
            activity
                || matches!(
                    i.kind,
                    ItemKind::UserMessage { .. } | ItemKind::AssistantText { .. }
                )
        })
        .enumerate()
        .collect();
    let limit = args["limit"].as_u64().unwrap_or(10).clamp(1, 100) as usize;
    let page: Vec<&(usize, &Item)> = match (
        args["after_position"].as_i64(),
        args["before_position"].as_u64(),
    ) {
        (Some(after), _) => {
            let from = usize::try_from(after + 1).unwrap_or(0);
            all.iter().filter(|(p, _)| *p >= from).take(limit).collect()
        }
        (None, Some(before)) => {
            let older: Vec<_> = all.iter().filter(|(p, _)| (*p as u64) < before).collect();
            older[older.len().saturating_sub(limit)..].to_vec()
        }
        (None, None) => all[all.len().saturating_sub(limit)..].iter().collect(),
    };
    let first = page.first().map(|(p, _)| *p);
    let last = page.last().map(|(p, _)| *p);
    let items: Vec<Value> = page
        .iter()
        .map(|(position, item)| {
            let (item, next) = ochre_core::handoff::read_item_text(item, 0, max_chars);
            let mut v = serde_json::to_value(&item).unwrap_or_default();
            v["position"] = json!(position);
            v["text_truncated"] = json!(next.is_some());
            v["next_text_offset"] = json!(next);
            v
        })
        .collect();
    let run_limit = args["run_limit"].as_u64().unwrap_or(10).clamp(1, 50) as usize;
    let recent_runs: Vec<Value> = view.turns[view.turns.len().saturating_sub(run_limit)..]
        .iter()
        .filter(|t| !t.waiting)
        .map(|t| {
            json!({
                "run_id": t.id,
                "status": ochre.read(|s| ochre_engine::thread_run::turn_status(s, t)),
                "provider": t.provider,
                "model": t.selection.as_ref().and_then(|s| s.model.clone()),
                "requested_at": t.created_at,
                "started_at": t.started_at,
                "completed_at": t.ended_at,
            })
        })
        .collect();
    let mut thread_json = thread_value(ochre, &view.summary);
    thread_json["thread_id"] = json!(thread);
    thread_json["link"] = json!(thread_link(&thread));
    thread_json["pending_request_count"] = json!(
        view.requests
            .iter()
            .filter(|r| r.decision.is_none())
            .count()
    );
    let out = json!({
        "thread": thread_json,
        "recent_runs": recent_runs,
        "items": items,
        "next_position": last,
        "has_more": last.is_some_and(|l| l + 1 < all.len()),
        "earlier_position": first.filter(|f| *f > 0).map(|_| first),
    });
    // Reading a delegated task's final result marks it delivered, as `task_status` does.
    if view.summary.thread.delegated_from.is_some()
        && let Some(parent) = view
            .summary
            .thread
            .delegated_from
            .as_ref()
            .map(|d| d.parent_thread_id.clone())
    {
        let _ = ochre.task_view(&parent, &thread, true);
    }
    Ok(out)
}

fn tool_search(
    query: &str,
    hidden_from_subagent: bool,
    no_forge: bool,
    unavailable: &[&str],
) -> Value {
    const MAX_RESULTS: usize = 10;
    const MAX_BYTES: usize = 8_000;
    let terms: Vec<String> = query
        .to_lowercase()
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect();
    let mut found: Vec<(usize, Value)> = definitions()
        .into_iter()
        .filter(|d| d["name"] != "tool_search")
        .filter(|d| !unavailable.iter().any(|n| d["name"] == *n))
        .filter(|d| !OUTSIDE_ONLY.iter().any(|n| d["name"] == *n))
        .filter(|d| !hidden_from_subagent || !HIDDEN_FROM_SUBAGENTS.iter().any(|n| d["name"] == *n))
        .filter(|d| {
            !no_forge
                || !crate::pull_request_tools::NAMES
                    .iter()
                    .any(|n| d["name"] == *n)
        })
        .filter_map(|d| {
            let name = d["name"].as_str()?.to_lowercase();
            let description = d["description"].as_str().unwrap_or("").to_lowercase();
            let score: usize = terms
                .iter()
                .map(|t| {
                    if *t == name {
                        100
                    } else if name.contains(t.as_str()) {
                        3
                    } else {
                        usize::from(description.contains(t.as_str()))
                    }
                })
                .sum();
            (score > 0).then_some((score, d))
        })
        .collect();
    found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    let mut results: Vec<Value> = Vec::new();
    for (_, d) in found.into_iter().take(MAX_RESULTS) {
        let name = d["name"].clone();
        let description = d["description"].clone();
        let full =
            json!({ "name": name, "description": description, "inputSchema": d["inputSchema"] });
        let compact = json!({ "name": name, "description": description });
        let size = |extra: &Value| {
            let mut all = results.clone();
            all.push(extra.clone());
            json!({ "tools": all }).to_string().len()
        };
        if size(&full) <= MAX_BYTES {
            results.push(full);
        } else if size(&compact) <= MAX_BYTES {
            results.push(compact);
        } else {
            if results.is_empty() {
                let short: String = description
                    .as_str()
                    .unwrap_or("")
                    .chars()
                    .take(200)
                    .collect();
                results.push(json!({
                    "name": name,
                    "description": format!("{short} (Truncated: exceeds response budget.)")
                }));
            }
            break;
        }
    }
    json!({ "tools": results })
}

fn str_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, ToolError> {
    args[key]
        .as_str()
        .ok_or_else(|| ToolError(format!("missing string argument `{key}`")))
}

pub async fn call(ochre: &Ochre, name: &str, args: &Value) -> Result<Value, ToolError> {
    if crate::preview_tools::NAMES.contains(&name) {
        return Err(ToolError(
            "Browser preview tools are for an agent inside a thread.".into(),
        ));
    }
    if crate::html_tools::NAMES.contains(&name) {
        return Err(ToolError(
            "HTML visual reply tools are for an agent inside a thread.".into(),
        ));
    }
    if crate::pull_request_tools::NAMES.contains(&name) {
        return crate::pull_request_tools::call(ochre, name, args).await;
    }
    if crate::issue_tools::NAMES.contains(&name) {
        return crate::issue_tools::call(ochre, name, args).await;
    }
    if crate::workflow_tools::NAMES.contains(&name) {
        return crate::workflow_tools::call(ochre, args).await;
    }
    Ok(match name {
        "project_list" => {
            let projects = ochre.list_projects();
            let total = projects.len();
            let cursor = args["cursor"].as_u64().unwrap_or(0) as usize;
            let limit = args["limit"].as_u64().unwrap_or(20).clamp(1, 100) as usize;
            let page: Vec<_> = projects.into_iter().skip(cursor).take(limit).collect();
            let next = (cursor + limit < total).then_some(cursor + limit);
            json!({ "projects": page, "next_cursor": next })
        }
        "trace_diagnostics" => serde_json::to_value(ochre.trace_diagnostics().await)?,
        "usage_read" => {
            use ochre_engine::UsageReport;
            let report = match args["report"].as_str() {
                Some("limits") => UsageReport::Limits,
                Some("tokens") => UsageReport::Tokens,
                Some("cost") => UsageReport::Cost,
                _ => {
                    return Err(ToolError("`report` must be limits, tokens or cost.".into()));
                }
            };
            if report == UsageReport::Limits && args["refresh"].as_bool() == Some(true) {
                ochre.recheck_usage_limits().await;
            }
            ochre
                .usage_report(report, args["since"].as_str(), args["until"].as_str())
                .await?
        }
        "process_diagnostics" => serde_json::to_value(&*ochre.process_diagnostics().await)?,
        "process_signal" => {
            let int_arg = |key: &str| {
                args[key]
                    .as_u64()
                    .ok_or_else(|| ToolError(format!("missing integer argument `{key}`")))
            };
            let pid =
                u32::try_from(int_arg("pid")?).map_err(|_| ToolError("invalid pid".into()))?;
            let signal =
                ochre_engine::process_monitor::ProcessSignal::parse(str_arg(args, "signal")?)
                    .ok_or_else(|| ToolError("`signal` is `int` or `kill`".into()))?;
            let result = ochre
                .signal_process(pid, int_arg("start_time_ms")?, signal)
                .await;
            json!({
                "pid": result.pid,
                "signal": result.signal,
                "signaled": result.signaled,
                "message": result.message,
            })
        }
        "project_create" => {
            let title = str_arg(args, "title")?.trim();
            if title.is_empty() {
                return Err(ToolError("`title` is required.".into()));
            }
            let tracked = tracked_folders_arg(&args["tracked_folders"])?;
            let scripts = args["scripts"].as_array().is_some_and(|s| !s.is_empty());
            let id = match args["workspace_root"].as_str() {
                Some(root) => {
                    if !std::path::Path::new(root).is_dir() {
                        if args["create_workspace_root_if_missing"].as_bool() == Some(true) {
                            std::fs::create_dir_all(root)?;
                        } else {
                            return Err(ToolError(format!(
                                "{root} is not an existing folder. Pass `create_workspace_root_if_missing` to create it."
                            )));
                        }
                    }
                    ochre.create_project(title, root).await?
                }
                None => {
                    // As T3: defaults a new repository would silently drop are refused.
                    if scripts || !tracked.is_empty() {
                        return Err(ToolError(
                            "`scripts` and `tracked_folders` need a `workspace_root`.".into(),
                        ));
                    }
                    ochre.new_project(title).await?
                }
            };
            if !tracked.is_empty() {
                ochre.track_folders(&id, tracked).await?;
            }
            if scripts {
                project_scripts_from(ochre, &id, &args["scripts"]).await?;
            }
            project_overrides_from(ochre, &id, args)?;
            json!({ "project_id": id, "project": ochre.read(|s| s.projects.get(&id).cloned()) })
        }
        "project_new" => json!({ "project_id": ochre.new_project(str_arg(args, "name")?).await? }),
        "project_scripts" => {
            let project_id: ProjectId = str_arg(args, "project_id")?.into();
            let scripts = ochre
                .read(|s| s.projects.get(&project_id).map(|p| p.scripts.clone()))
                .ok_or_else(|| ToolError(format!("project {project_id} not found")))?;
            json!({ "scripts": scripts, "t3_json": ochre.project_file(&project_id)? })
        }
        "project_update" => {
            let project_id: ProjectId = str_arg(args, "project_id")?.into();
            let mut patch = ProjectPatch {
                name: args["name"].as_str().map(str::to_owned),
                pinned: args["pinned"].as_bool(),
                archived: args["archived"].as_bool(),
                ..Default::default()
            };
            if let Some(icon) = args.get("icon") {
                patch.icon = Some(
                    serde_json::from_value(icon.clone())
                        .map_err(|e| ToolError(format!("`icon`: {e}")))?,
                );
            }
            if let Some(path) = args.get("favicon_path") {
                patch.favicon_path = Some(path.as_str().map(str::to_owned));
            }
            if let Some(root) = args["workspace_root"].as_str() {
                if !std::path::Path::new(root.trim()).is_dir() {
                    return Err(ToolError(format!("{root} is not an existing folder.")));
                }
                patch.root = Some(root.to_owned());
            }
            let untrack: Vec<String> = args["untrack_folders"]
                .as_array()
                .map(|l| {
                    l.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let track = tracked_folders_arg(&args["track_folders"])?;
            if !untrack.is_empty() {
                ochre.untrack_folders(&project_id, untrack).await?;
            }
            if !track.is_empty() {
                ochre.track_folders(&project_id, track).await?;
            }
            ochre.update_project(&project_id, patch).await?;
            project_overrides_from(ochre, &project_id, args)?;
            json!({ "project": ochre.read(|s| s.projects.get(&project_id).cloned()) })
        }
        "thread_tools" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            serde_json::to_value(ochre.tools_list(Some(&thread), None))
                .map_err(|e| ToolError(e.to_string()))?
        }
        "thread_set_tools" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            let mut overrides = ochre
                .read(|s| s.threads.get(&thread).map(|t| t.tool_overrides.clone()))
                .ok_or_else(|| ToolError(format!("no thread {thread}")))?;
            for (field, map) in [
                ("mcp_servers", &mut overrides.mcp_servers),
                ("skills", &mut overrides.skills),
            ] {
                for (name, v) in args[field].as_object().into_iter().flatten() {
                    match v.as_bool() {
                        Some(on) => {
                            map.insert(name.clone(), on);
                        }
                        None => {
                            map.remove(name);
                        }
                    }
                }
            }
            ochre.set_thread_tool_overrides(&thread, overrides).await?;
            serde_json::to_value(ochre.tools_list(Some(&thread), None))
                .map_err(|e| ToolError(e.to_string()))?
        }
        "mcp_servers_read" => {
            let project = args["project_id"].as_str().map(ProjectId::from);
            ochre.mcp_servers_read(project.as_ref())
        }
        "mcp_server_update" => {
            let project = args["project_id"].as_str().map(ProjectId::from);
            ochre.mcp_server_update(
                project.as_ref(),
                str_arg(args, "name")?,
                args.get("server"),
            )?;
            json!({ "servers": ochre.mcp_servers_read(project.as_ref())["servers"] })
        }
        "project_set_scripts" => {
            let project_id: ProjectId = str_arg(args, "project_id")?.into();
            project_scripts_from(ochre, &project_id, &args["scripts"]).await?;
            let saved = ochre.read(|s| {
                s.projects
                    .get(&project_id)
                    .map(|p| p.scripts.clone())
                    .unwrap_or_default()
            });
            json!({ "scripts": saved })
        }
        "editors_list" => {
            let (available, settings) = (ochre.editors(), ochre.settings());
            let preferred = available
                .preferred(&settings.open_in, settings.last_editor.as_deref())
                .map(|e| e.id.as_str());
            let editors: Vec<Value> = available
                .shown(&settings.open_in)
                .into_iter()
                .filter(|e| !e.missing)
                .map(|e| json!({ "id": e.id, "label": e.label }))
                .collect();
            json!({ "editors": editors, "preferred": preferred })
        }
        "open_in_editor" => {
            let thread = ThreadId::from(str_arg(args, "thread_id")?);
            let number = |key: &str| args[key].as_u64().and_then(|n| u32::try_from(n).ok());
            let position = ochre_engine::editors::Position {
                line: number("line"),
                column: number("column"),
            };
            let (editor, target) = ochre.open_thread_in_editor(
                &thread,
                args["path"].as_str(),
                args["editor"].as_str(),
                Some(position),
                args["reveal"].as_bool().unwrap_or(false),
            )?;
            json!({ "opened": target, "editor": editor })
        }
        "thread_run_script" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            let terminal = args["terminal_id"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| ochre.next_terminal_id(&thread));
            ochre.run_project_script(&thread, str_arg(args, "script_id")?, &terminal)?;
            json!({ "terminal_id": terminal })
        }
        "project_clone" => {
            let url = match (args["url"].as_str(), args["repository"].as_str()) {
                (Some(url), None) => url.to_owned(),
                (None, Some(repository)) => {
                    if repository.matches('/').count() != 1
                        || repository.contains(char::is_whitespace)
                    {
                        return Err(ToolError("`repository` is owner/name.".into()));
                    }
                    match args["protocol"].as_str().unwrap_or("ssh") {
                        "https" => format!("https://github.com/{repository}.git"),
                        "ssh" => format!("git@github.com:{repository}.git"),
                        other => {
                            return Err(ToolError(format!(
                                "`protocol` is ssh or https, not {other}"
                            )));
                        }
                    }
                }
                _ => return Err(ToolError("Give `url`, or `repository`.".into())),
            };
            let url = url.as_str();
            let id = match args["destination_path"].as_str() {
                Some(dest) => ochre.clone_project_to(url, dest).await?,
                None => {
                    let parent = args["parent"].as_str().ok_or_else(|| {
                        ToolError("give `destination_path`, or `parent` to clone inside".into())
                    })?;
                    ochre.clone_project(url, parent, None).await?
                }
            };
            json!({ "project_id": id })
        }
        "thread_implement_plan" => {
            let thread = ThreadId::from(str_arg(args, "thread_id")?);
            let mode: PermissionMode = match args.get("permission_mode") {
                Some(v) if !v.is_null() => serde_json::from_value(v.clone())
                    .map_err(|e| ToolError(format!("`permission_mode`: {e}")))?,
                _ => PermissionMode::Supervised,
            };
            json!({ "turn_id": ochre.implement_plan(&thread, mode).await? })
        }
        "thread_list" => {
            let all_projects = args["all_projects"].as_bool().unwrap_or(false);
            let project = args["project_id"]
                .as_str()
                .filter(|_| !all_projects)
                .map(ProjectId::from);
            let include = args["include_archived"].as_bool().unwrap_or(false);
            let statuses: Option<Vec<String>> = args["statuses"]
                .as_array()
                .filter(|a| !a.is_empty())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                });
            let title = args["title_contains"]
                .as_str()
                .map(ochre_wire::search_fold::fold_search);
            // The thread of the caller's own `thread_launch` with this key, `None` when unknown.
            let launched = args["client_request_id"].as_str().map(|_| {
                replayed(args, "thread_launch")
                    .and_then(|v| v["thread_id"].as_str().map(str::to_owned))
            });
            let now = now_ms();
            let threads: Vec<_> = ochre
                .list_threads(project.as_ref(), include)
                .into_iter()
                .filter(|t| {
                    launched
                        .as_ref()
                        .is_none_or(|id| id.as_deref() == Some(t.thread.id.as_str()))
                })
                .filter(|t| {
                    let activity = serde_json::to_value(t.activity)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_default();
                    statuses.as_ref().is_none_or(|s| s.contains(&activity))
                })
                .filter(|t| {
                    title.as_ref().is_none_or(|q| {
                        ochre_wire::search_fold::fold_search(&t.thread.title).contains(q)
                    })
                })
                // Side chats live inside their parent, never in the list (T3's `thread_list`).
                .filter(|t| t.thread.side_chat.is_none() && t.thread.workflow.is_none())
                .filter(|t| {
                    args["include_subagents"].as_bool() != Some(false)
                        || t.thread.delegated_from.is_none()
                })
                .filter(|t| {
                    args["settled"]
                        .as_bool()
                        .is_none_or(|want| t.thread.shelf.settled_at.is_some() == want)
                })
                .filter(|t| {
                    args["snoozed"].as_bool().is_none_or(|want| {
                        let asleep = t
                            .thread
                            .shelf
                            .snooze
                            .as_ref()
                            .is_some_and(|z| z.until.is_none_or(|u| u > now));
                        asleep == want
                    })
                })
                .collect();
            let total = threads.len();
            let cursor = args["cursor"].as_u64().unwrap_or(0) as usize;
            let limit = args["limit"].as_u64().unwrap_or(10).clamp(1, 100) as usize;
            let page: Vec<Value> = threads
                .into_iter()
                .skip(cursor)
                .take(limit)
                .map(|t| {
                    let mut v = thread_value(ochre, &t);
                    v["thread_id"] = json!(t.thread.id);
                    v["link"] = json!(thread_link(&t.thread.id));
                    v
                })
                .collect();
            // T3 #58240: a page that would pass the MCP clients' output limit is cut short, and
            // the next page resumes at the first thread left out.
            let envelope = json!({
                "project_id": project,
                "current_thread_id": args["current_thread_id"],
                "total": total,
            });
            let kept = thread_list_rows_within_budget(&envelope, &page);
            let resume = if kept < page.len() {
                cursor + kept
            } else {
                cursor + limit
            };
            let next = (resume < total).then_some(resume);
            let mut out = envelope;
            out["threads"] = json!(&page[..kept]);
            out["next_cursor"] = json!(next);
            out
        }
        "thread_launch" => {
            if let Some(done) = replayed(args, "thread_launch") {
                return Ok(done);
            }
            // Missing choices fall back to the user's defaults from Settings, as the project
            // overrides them.
            let scratch = args["scratch"].as_bool().unwrap_or(false);
            let strategy = args.get("workspace_strategy").filter(|v| v.is_object());
            let given = |key: &str| !args[key].is_null() && args[key].as_bool() != Some(false);
            if scratch && (given("project_id") || strategy.is_some()) {
                return Err(ToolError(
                    "scratch:true picks its own project and folder; omit project_id and workspace_strategy."
                        .into(),
                ));
            }
            let title: String = str_arg(args, "title")?.trim().chars().take(512).collect();
            if title.is_empty() {
                return Err(ToolError("`title` is required.".into()));
            }
            let message = args["message"].as_str().unwrap_or("");
            if message.chars().count() > 120_000 {
                return Err(ToolError("`message` is at most 120000 characters.".into()));
            }
            let text = with_attachments(ochre, message, &args["attachments"])?;
            let has_text = !text.trim().is_empty();
            let generate_title = args["generate_title"].as_bool().unwrap_or(false);
            if generate_title && !has_text {
                return Err(ToolError(
                    "Title generation requires a message or attachments. No thread was created."
                        .into(),
                ));
            }
            if args["output_schema"].is_object() && !has_text {
                return Err(ToolError(
                    "output_schema needs a message that asks for the result.".into(),
                ));
            }
            let project_id: ProjectId = if scratch {
                ochre.ensure_scratch_project().await?
            } else {
                str_arg(args, "project_id")
                    .map_err(|_| {
                        ToolError(
                            "Pass `project_id` (or `scratch`): this MCP client is not running inside a thread."
                                .into(),
                        )
                    })?
                    .into()
            };
            let defaults = ochre.settings_for(&project_id);
            let selection = &args["model_selection"];
            let provider: ProviderKind = match selection.get("provider").filter(|v| !v.is_null()) {
                Some(v) => serde_json::from_value(v.clone())
                    .map_err(|e| ToolError(format!("`model_selection.provider`: {e}")))?,
                None => defaults.default_provider,
            };
            let permission_mode: PermissionMode =
                match args.get("permission_mode").filter(|v| !v.is_null()) {
                    Some(v) => serde_json::from_value(v.clone())
                        .map_err(|e| ToolError(format!("`permission_mode`: {e}")))?,
                    None => mode_from(
                        args["runtime_mode"].as_str(),
                        args["interaction_mode"].as_str(),
                        defaults.default_permission_mode,
                    )?,
                };
            let model = selection["model"].as_str().map(str::to_owned).or_else(|| {
                (provider == defaults.default_provider)
                    .then_some(defaults.default_model)
                    .flatten()
            });
            let launch = LaunchThread {
                provider_instance: selection["provider_instance"].as_str().map(str::to_owned),
                project_id: project_id.clone(),
                title: title.clone(),
                provider,
                model,
                model_options: string_options(&selection["options"]).unwrap_or_default(),
                permission_mode,
                prompt: has_text.then(|| text.clone()),
                delegated_from: None,
            };
            let worktree = match strategy.and_then(|s| s["type"].as_str()) {
                None | Some("root") => None,
                Some(kind @ ("worktree" | "existing_worktree")) => {
                    let strategy = strategy.expect("a strategy");
                    if kind == "existing_worktree" && strategy["worktree_path"].as_str().is_none() {
                        return Err(ToolError(
                            "`existing_worktree` needs a `worktree_path`.".into(),
                        ));
                    }
                    Some(ochre_engine::NewWorktree {
                        base_ref: strategy["base_ref"].as_str().map(str::to_owned),
                        branch: strategy["branch"].as_str().map(str::to_owned),
                        start_from_origin: strategy["start_from_origin"].as_bool().unwrap_or(false),
                        path: (kind == "existing_worktree")
                            .then(|| strategy["worktree_path"].as_str().map(str::to_owned))
                            .flatten(),
                        repositories: strategy["repositories"].as_array().map(|list| {
                            list.iter()
                                .filter_map(|v| v.as_str().map(str::to_owned))
                                .collect()
                        }),
                        requested_by: args["requested_by"].as_str().map(ThreadId::from),
                    })
                }
                Some(other) => {
                    return Err(ToolError(format!(
                        "`workspace_strategy.type` is worktree, existing_worktree or root, not {other}"
                    )));
                }
            };
            let (thread_id, turn_id) = match args.get("output_schema").filter(|v| v.is_object()) {
                Some(schema) => {
                    ochre
                        .launch_thread_for_output(launch, worktree, schema.clone())
                        .await?
                }
                None => ochre.launch_thread_in(launch, worktree).await?,
            };
            if generate_title {
                let (ochre, thread) = (ochre.clone(), thread_id.clone());
                tokio::spawn(async move {
                    let _ = ochre.regenerate_title(&thread).await;
                });
            }
            if let Some(caller) = args["current_thread_id"].as_str() {
                ochre.join_spawned_thread(&caller.into(), &thread_id).await;
            }
            if args["notify_on_completion"].as_bool() == Some(true)
                && let (Some(caller), Some(run)) = (args["current_thread_id"].as_str(), &turn_id)
            {
                ochre.notify_when_launch_ends(
                    caller.into(),
                    thread_id.clone(),
                    run.clone(),
                    Some(thread_link(&thread_id)),
                );
            }
            let out = launched_json(ochre, &thread_id, turn_id.as_ref());
            remember(args, "thread_launch", &out);
            out
        }
        "create_threads" => {
            return Err(ToolError(
                "`create_threads` creates threads in the calling thread's checkout, so it needs an agent running inside Ochre. This MCP client is not running inside a thread.".into(),
            ));
        }
        "thread_send" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            let message = args["message"].as_str().unwrap_or("");
            // The key alone names the send, so a retry under it would drop a different message
            // unseen.
            let asked = json!([thread, message, args["attachments"]]);
            if let Some(done) = replayed(args, "thread_send") {
                if replayed(args, "thread_send_message").is_some_and(|sent| sent != asked) {
                    return Err(ToolError(format!(
                        "client_request_id {} was already used for a different message, so this message was not sent. Use a new client_request_id.",
                        args["client_request_id"].as_str().unwrap_or_default()
                    )));
                }
                return Ok(done);
            }
            if message.chars().count() > 120_000 {
                return Err(ToolError("`message` is at most 120000 characters.".into()));
            }
            let text = with_attachments(ochre, message, &args["attachments"])?;
            if text.trim().is_empty() {
                return Err(ToolError("give `message` or `attachments`".into()));
            }
            let mode = match args["mode"].as_str().unwrap_or("auto") {
                "auto" => ochre_engine::thread_run::SendMode::Auto,
                "queue" => ochre_engine::thread_run::SendMode::Queue,
                "steer" => ochre_engine::thread_run::SendMode::Steer,
                "restart" => ochre_engine::thread_run::SendMode::Restart,
                other => {
                    return Err(ToolError(format!(
                        "`mode` is auto, queue, steer or restart, not {other}"
                    )));
                }
            };
            let schema = args.get("output_schema").filter(|v| v.is_object()).cloned();
            let sent = ochre
                .send_from(
                    args["current_thread_id"]
                        .as_str()
                        .map(ThreadId::from)
                        .as_ref(),
                    &thread,
                    &text,
                    mode,
                    args["fresh_context"].as_bool().unwrap_or(false),
                    schema,
                )
                .await?;
            let mut out = json!({
                "thread_id": thread,
                "link": thread_link(&thread),
                "message_id": sent.message_id,
                "run_id": sent.turn_id,
                "status": sent.status,
                "delivery": sent.delivery,
            });
            if let Some(task) = sent.task_id {
                out["task_id"] = json!(task);
            }
            remember(args, "thread_send_message", &asked);
            remember(args, "thread_send", &out);
            out
        }
        "thread_auto_resume" => {
            ochre
                .set_auto_resume(
                    &str_arg(args, "thread_id")?.into(),
                    args["on"].as_bool().unwrap_or(true),
                )
                .await?;
            json!({ "auto_resume": args["on"].as_bool().unwrap_or(true) })
        }
        "thread_shelve" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            if let Some(archived) = match str_arg(args, "action")? {
                "archive" => Some(true),
                "unarchive" => Some(false),
                _ => None,
            } {
                ochre.set_archived(&thread, archived).await?;
                return Ok(json!({ "archived": archived }));
            }
            if str_arg(args, "action")? == "mark_unread" {
                ochre.mark_unread(&thread).await?;
                return Ok(json!({ "ok": true }));
            }
            let until = match args["snoozed_until"].as_str() {
                Some(t) => Some(
                    chrono::DateTime::parse_from_rfc3339(t)
                        .map_err(|_| ToolError("`snoozed_until` must be an ISO time".into()))?
                        .timestamp_millis(),
                ),
                None => None,
            };
            if str_arg(args, "action")? == "snooze" && until.is_none() {
                return Err(ToolError("`snooze` needs `snoozed_until`.".into()));
            }
            let action = match str_arg(args, "action")? {
                "pin" => ShelfAction::Pin,
                "unpin" => ShelfAction::Unpin,
                "settle" => ShelfAction::Settle,
                "unsettle" => ShelfAction::Unsettle,
                "snooze" => ShelfAction::Snooze(until),
                "unsnooze" => ShelfAction::Wake,
                other => return Err(ToolError(format!("unknown action `{other}`"))),
            };
            let shelf = ochre.shelve(&thread, action).await?;
            serde_json::to_value(shelf).unwrap_or_default()
        }
        "thread_group" => thread_group(ochre, args).await?,
        "git_refs" => {
            let thread = args["thread_id"].as_str().map(ThreadId::from);
            let project: ProjectId = match args["project_id"].as_str() {
                Some(p) => p.into(),
                None => thread
                    .as_ref()
                    .and_then(|t| ochre.read(|s| s.threads.get(t).map(|t| t.project_id.clone())))
                    .ok_or_else(|| {
                        ToolError("give a `project_id`, or a `thread_id` that exists".into())
                    })?,
            };
            let found = ochre
                .refs_in(
                    &project,
                    thread.as_ref(),
                    args["worktree_path"].as_str(),
                    args["repository"].as_str(),
                )
                .await?;
            let several = found.repositories.len() > 1;
            let mut refs = found.refs;
            match args["ref_kind"].as_str().unwrap_or("all") {
                "local" => refs.retain(|r| !r.remote),
                "remote" => refs.retain(|r| r.remote),
                _ => {}
            }
            if let Some(q) = args["query"]
                .as_str()
                .map(ochre_wire::search_fold::fold_search)
                .filter(|q| !q.is_empty())
            {
                refs.retain(|r| ochre_wire::search_fold::fold_search(&r.name).contains(&q));
            }
            let total = refs.len();
            let cursor = args["cursor"].as_u64().unwrap_or(0) as usize;
            let limit = args["limit"]
                .as_u64()
                .map_or(total.max(1), |l| l.clamp(1, 200) as usize);
            let page: Vec<_> = refs.into_iter().skip(cursor).take(limit).collect();
            let next = (cursor + limit < total).then_some(cursor + limit);
            let mut out = json!({ "refs": page, "total_count": total, "next_cursor": next });
            if several {
                out["repository"] = json!(found.repository);
                out["repositories"] = json!(found.repositories);
            }
            out
        }
        "git_switch_ref" => {
            let thread = args["thread_id"].as_str().map(ThreadId::from);
            let selection = ochre
                .switch_ref_in(
                    &str_arg(args, "project_id")?.into(),
                    thread.as_ref(),
                    None,
                    args["repository"].as_str(),
                    str_arg(args, "ref")?,
                    args["create"].as_bool().unwrap_or(false),
                )
                .await?;
            serde_json::to_value(selection).unwrap_or_default()
        }
        "thread_resume_queue" => {
            ochre
                .resume_queue(&str_arg(args, "thread_id")?.into())
                .await?;
            json!({ "resumed": true })
        }
        "thread_wait" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            let (default, max) = (
                ochre_engine::thread_run::DEFAULT_WAIT_MS,
                ochre_engine::thread_run::MAX_THREAD_WAIT_MS,
            );
            let timeout_ms = match args["timeout_ms"].as_f64() {
                None => default,
                Some(ms) if ms >= 1.0 && ms <= max as f64 => ms as u64,
                // Cut short in silence, a wait looks like a thread that did not finish.
                Some(ms) if ms > max as f64 => {
                    return Err(ToolError(format!(
                        "timeout_ms ({ms}) exceeds the {max} ms maximum for thread_wait. Pass timeout_ms <= {max} (default {default}) and call again on timeout."
                    )));
                }
                Some(ms) => {
                    return Err(ToolError(format!(
                        "timeout_ms ({ms}) must be between 1 and {max} ms for thread_wait (default {default})."
                    )));
                }
            };
            let waited = ochre
                .wait_run(
                    &thread,
                    ochre_engine::thread_run::WaitRun {
                        run_id: args["run_id"].as_str().map(TurnId::from),
                        timeout: Duration::from_millis(timeout_ms),
                        until_delegated_work_settled: args["until_delegated_work_settled"]
                            .as_bool()
                            .unwrap_or(false),
                        until_output: args["until_output"].as_bool().unwrap_or(false),
                    },
                )
                .await?;
            // A running task of the caller's wakes it when it finishes; a child asking a
            // question needs an answer, not a wake.
            let wakes_caller = waited.timed_out
                && waited.status != "waiting"
                && args["current_thread_id"].as_str().is_some_and(|me| {
                    ochre.read(|s| {
                        s.threads.get(&thread).is_some_and(|t| {
                            t.delegated_from
                                .as_ref()
                                .is_some_and(|d| d.parent_thread_id.as_str() == me)
                        }) && s.pending_requests(Some(&thread)).next().is_none()
                    })
                });
            let mut result = json!({
                "thread_id": thread,
                "run_id": waited.run_id,
                "status": waited.status,
                "activity": waited.activity,
                "timed_out": waited.timed_out,
                "pending_requests": ochre.pending_requests(Some(&thread)),
            });
            if wakes_caller {
                result["next"] = json!(ochre_engine::delegation::RUNNING_TASK_NEXT);
            }
            if let Some((run, status)) = waited.result_run {
                result["result_run"] = json!({ "run_id": run, "status": status });
            }
            if let Some(output) = waited.output {
                result["output"] = output;
            }
            result
        }
        "thread_read" => thread_read(ochre, args)?,
        "thread_interrupt" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            if let Some(done) = replayed(args, "thread_interrupt") {
                return Ok(done);
            }
            let reason = args["reason"].as_str();
            if reason.is_some_and(|r| r.chars().count() > 2000) {
                return Err(ToolError("`reason` is at most 2000 characters.".into()));
            }
            let interrupted = if args["stop"].as_bool().unwrap_or(false) {
                ochre.stop_thread(&thread, reason).await?
            } else {
                let run = args["run_id"].as_str().map(TurnId::from);
                ochre.interrupt_run(&thread, run.as_ref(), reason).await?
            };
            let out = json!({
                "thread_id": thread,
                "run_id": interrupted,
                "status": if interrupted.is_some() { "interrupt_requested" } else { "no_active_run" },
            });
            remember(args, "thread_interrupt", &out);
            out
        }
        "thread_force_stop" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            let run: TurnId = str_arg(args, "run_id")?.into();
            if ochre.read(|s| {
                s.threads
                    .get(&thread)
                    .is_some_and(|t| t.delegated_from.is_some())
            }) {
                return Err(ToolError(
                    "This thread is a delegated task. Stop it with `task_cancel`.".into(),
                ));
            }
            let stopped = ochre.force_stop(&thread, &run).await?;
            json!({ "outcome": stopped.outcome, "shared_with_thread_ids": stopped.shared_with })
        }
        "request_list" => {
            let thread = args["thread_id"].as_str().map(ThreadId::from);
            json!({ "requests": ochre.pending_requests(thread.as_ref()) })
        }
        "request_respond" => {
            let decision = match str_arg(args, "decision")? {
                "allow" => RequestDecision::Allow,
                "allow_session" => RequestDecision::AllowSession,
                "answer" => {
                    let answers: std::collections::BTreeMap<String, String> = args["answers"]
                        .as_object()
                        .map(|answers| {
                            answers
                                .iter()
                                .map(|(q, a)| {
                                    (
                                        q.clone(),
                                        a.as_str()
                                            .map(str::to_owned)
                                            .unwrap_or_else(|| a.to_string()),
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let files = answer_files(ochre, &args["attachments"]).await?;
                    if answers.is_empty() && files.is_empty() {
                        return Err(ToolError(
                            "`answers` must map each question to its answer".into(),
                        ));
                    }
                    let request_id: ochre_core::RequestId = str_arg(args, "request_id")?.into();
                    ochre.respond_answer(&request_id, answers, files).await?;
                    return Ok(json!({ "ok": true }));
                }
                "deny" => RequestDecision::Deny {
                    message: args["message"].as_str().map(str::to_owned),
                },
                other => {
                    return Err(ToolError(format!(
                        "`decision` must be allow, allow_session, deny or answer, not {other}"
                    )));
                }
            };
            ochre
                .respond(&str_arg(args, "request_id")?.into(), decision)
                .await?;
            json!({ "ok": true })
        }
        "thread_update" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            match str_arg(args, "action")? {
                "rename" => {
                    let Some(title) = args["title"].as_str() else {
                        return Err(ToolError("`rename` needs a `title`.".into()));
                    };
                    // As T3: the first line, at most 512 characters.
                    let title: String = title
                        .trim()
                        .lines()
                        .next()
                        .unwrap_or("")
                        .trim()
                        .chars()
                        .take(512)
                        .collect();
                    if title.is_empty() {
                        return Err(ToolError("`title` is empty".into()));
                    }
                    ochre.rename_thread(&thread, &title).await?;
                    json!({ "thread_id": thread, "title": title })
                }
                "regenerate_title" => {
                    if !args["title"].is_null() {
                        return Err(ToolError("`regenerate_title` takes no `title`.".into()));
                    }
                    let title = ochre.regenerate_title(&thread).await?;
                    json!({ "thread_id": thread, "title": title })
                }
                other => {
                    return Err(ToolError(format!(
                        "`action` must be rename or regenerate_title, not {other}"
                    )));
                }
            }
        }
        "thread_diff" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            let ignore_whitespace = args["ignore_whitespace"].as_bool().unwrap_or(false);
            let source = match args["source"].as_str().unwrap_or("turns") {
                "turns" => None,
                "changes" => Some(ReviewSource::Changes {
                    base: args["base"].as_str().map(str::to_owned),
                }),
                "uncommitted" => Some(ReviewSource::Uncommitted),
                "commit" => Some(ReviewSource::Commit {
                    sha: str_arg(args, "sha")?.to_owned(),
                }),
                other => return Err(ToolError(format!("unknown source `{other}`"))),
            };
            let repository = args["repository"].as_str().map(str::to_owned);
            let (mut files, base) = match source {
                None => {
                    let turn = args["turn_id"].as_str().map(TurnId::from);
                    let files = match &repository {
                        Some(r) => {
                            ochre
                                .diff_in(&thread, turn.as_ref(), ignore_whitespace, Some(r))
                                .await?
                        }
                        None => {
                            ochre
                                .diff_all(&thread, turn.as_ref(), ignore_whitespace)
                                .await?
                        }
                    };
                    (files, None)
                }
                Some(source) => {
                    // A folder that is no repository reads the first of the thread's.
                    let repository = repository.or_else(|| {
                        let cwd = ochre.read(|s| s.thread_cwd(&thread)).unwrap_or_default();
                        (!ochre_engine::git::is_repo(std::path::Path::new(&cwd)))
                            .then(|| ochre.thread_repositories(&thread).into_iter().next())
                            .flatten()
                            .map(|r| r.path)
                    });
                    let diff = ochre
                        .review_diff_in(&thread, source, ignore_whitespace, repository.as_deref())
                        .await?;
                    (diff.files, diff.base)
                }
            };
            if !args["patch"].as_bool().unwrap_or(false) {
                files.iter_mut().for_each(|f| f.patch.clear());
            }
            let additions: u64 = files.iter().map(|f| f.additions).sum();
            let deletions: u64 = files.iter().map(|f| f.deletions).sum();
            let mut out = json!({ "files": files, "additions": additions, "deletions": deletions });
            if let Some(base) = base {
                out["base"] = json!(base);
            }
            out
        }
        "git_commits" => {
            let commits = ochre
                .review_commits_in(
                    &str_arg(args, "thread_id")?.into(),
                    args["base"].as_str().map(str::to_owned),
                    args["repository"].as_str(),
                )
                .await?;
            serde_json::to_value(commits).unwrap_or_default()
        }
        "git_status" => {
            let cwd = folder(ochre, args, "repository").await?;
            serde_json::to_value(ochre.vcs_status(cwd, true).await).unwrap_or_default()
        }
        "git_run_action" => {
            let cwd = folder(ochre, args, "repository").await?;
            let action: ochre_engine::source_control::StackedAction =
                serde_json::from_value(args["action"].clone())
                    .map_err(|_| ToolError("unknown `action`".into()))?;
            let request = ochre_engine::source_control::StackedRequest {
                commit_message: args["commit_message"].as_str().map(str::to_owned),
                feature_branch: args["feature_branch"].as_bool().unwrap_or(false),
                files: args["files"].as_array().map(|f| {
                    f.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                }),
                expected_branch: None,
            };
            let thread = args["thread_id"].as_str().map(ThreadId::from);
            let result = ochre
                .run_git_action(cwd, thread, action, request, |_| {})
                .await
                .map_err(|e| ToolError(e.message))?;
            serde_json::to_value(result).unwrap_or_default()
        }
        "git_pull" => {
            let cwd = folder(ochre, args, "repository").await?;
            let out = ochre.vcs_pull(cwd).await?;
            json!({ "status": if out.pulled { "pulled" } else { "skipped_up_to_date" }, "ref": out.ref_name, "upstream": out.upstream })
        }
        "git_init" => {
            let cwd = ochre
                .workspace_root(None, Some(&str_arg(args, "project_id")?.into()))
                .ok_or_else(|| ToolError("give a `project_id` that exists".into()))?;
            ochre.vcs_init(cwd).await?;
            json!({ "ok": true })
        }
        "git_publish" => {
            let cwd = folder(ochre, args, "folder").await?;
            let (owner, name) = str_arg(args, "repository")?
                .rsplit_once('/')
                .ok_or_else(|| ToolError("`repository` must be owner/name".into()))?;
            let provider = match args["provider"].as_str() {
                Some("gitlab") => ochre_engine::forge::ForgeKind::GitLab,
                _ => ochre_engine::forge::ForgeKind::GitHub,
            };
            let (repo, pushed) = ochre
                .vcs_publish(
                    cwd,
                    provider,
                    owner.to_owned(),
                    name.to_owned(),
                    args["visibility"].as_str() != Some("public"),
                    args["remote"].as_str().unwrap_or("origin").to_owned(),
                    args["protocol"].as_str() != Some("https"),
                )
                .await?;
            json!({ "repository": repo.name_with_owner, "url": repo.url, "pushed_branch": pushed })
        }
        "thread_rollback" => {
            let report = ochre
                .rollback_report(
                    &str_arg(args, "thread_id")?.into(),
                    &str_arg(args, "turn_id")?.into(),
                    args["restore_files"].as_bool().unwrap_or(true),
                )
                .await?;
            json!({ "ok": true, "unrestored_repositories": report.unrestored })
        }
        "thread_fork" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            let action = str_arg(args, "action")?;
            if action == "status" {
                return Ok(json!({ "transfers": ochre.thread_transfers(&thread) }));
            }
            let point = source_point(args)?;
            if action == "merge_back" {
                let target: ThreadId = str_arg(args, "target_thread_id")?.into();
                ochre.merge_back(&thread, &target, Some(point)).await?;
                return Ok(json!({ "target_thread_id": target }));
            }
            if action != "fork" {
                return Err(ToolError(format!(
                    "`action` must be fork, merge_back or status, not {action}"
                )));
            }
            let turn = ochre
                .read(|s| {
                    ochre_core::merge::turn_for_point(s, &thread, &point).map(|t| t.id.clone())
                })
                .ok_or_else(|| {
                    ToolError(format!(
                        "No stable source run was found for fork source {}.",
                        point.label()
                    ))
                })?;
            let id = ochre
                .fork_thread(&thread, &turn, args["title"].as_str().unwrap_or(""))
                .await?;
            json!({ "thread_id": id })
        }
        "import_t3" => {
            let path = args["path"].as_str().map(std::path::PathBuf::from);
            serde_json::to_value(ochre.import_t3(path).await?)?
        }
        "agent_sessions_scan" => serde_json::to_value(ochre.agent_sessions_scan().await?)?,
        "agent_sessions_import" => {
            let project_id: ProjectId = str_arg(args, "project_id")?.into();
            let imported = ochre
                .agent_sessions_import(&project_id, args["expected_root"].as_str())
                .await?;
            serde_json::to_value(imported)?
        }
        "provider_status" => {
            let refresh = args["refresh"].as_bool().unwrap_or(false);
            if refresh {
                ochre
                    .refresh_models(ochre_engine::model_manifest::Refresh::Now)
                    .await;
            }
            let mut providers = vec![];
            for kind in ProviderKind::SUPPORTED {
                providers.push(ochre.provider_status(kind, refresh).await);
            }
            json!({ "providers": providers })
        }
        "thread_regenerate_title" => {
            let title = ochre
                .regenerate_title(&str_arg(args, "thread_id")?.into())
                .await?;
            json!({ "title": title })
        }
        "provider_models" => {
            let kind: ProviderKind = serde_json::from_value(args["provider"].clone())
                .map_err(|e| ToolError(format!("`provider`: {e}")))?;
            json!({
                "models": if kind == ProviderKind::ClaudeCode {
                    ochre.models_unfiltered(kind)
                } else {
                    vec![]
                },
                "names": *ochre.model_names(kind),
            })
        }
        "thread_search" => {
            let query: String = str_arg(args, "query")?
                .trim()
                .chars()
                .take(ochre_engine::thread_search::QUERY_MAX)
                .collect();
            if query.chars().count() < ochre_engine::thread_search::QUERY_MIN {
                return Err(ToolError("`query` needs at least 2 characters".into()));
            }
            let project = args["project_id"].as_str().map(ProjectId::from);
            let limit = args["limit"].as_u64().unwrap_or(50) as usize;
            let now = now_ms();
            let matches = ochre.read(|s| {
                ochre_engine::thread_search::search(s, &query, project.as_ref(), limit, now)
            });
            let matches: Vec<Value> = matches
                .into_iter()
                .map(|m| {
                    let mut v = serde_json::to_value(&m).unwrap_or_default();
                    if let Some(id) = v["thread_id"].as_str() {
                        v["link"] = json!(thread_link(&ThreadId::from(id)));
                    }
                    v
                })
                .collect();
            json!({ "current_thread_id": args["current_thread_id"], "matches": matches })
        }
        "thread_configure" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            let current = ochre
                .read(|s| s.threads.get(&thread).cloned())
                .ok_or_else(|| ToolError("The thread was not found.".into()))?;
            let selection_arg = &args["model_selection"];
            let model = selection_arg["model"].as_str().map(str::to_owned);
            let options: Option<std::collections::BTreeMap<String, String>> =
                selection_arg["options"].as_object().map(|o| {
                    o.iter()
                        .map(|(k, v)| {
                            (
                                k.clone(),
                                v.as_str()
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| v.to_string()),
                            )
                        })
                        .collect()
                });
            let instance = selection_arg["provider_instance"]
                .as_str()
                .map(str::to_owned);
            let wanted: Option<ProviderKind> =
                if selection_arg.get("provider").is_some_and(|p| !p.is_null()) {
                    Some(
                        serde_json::from_value(selection_arg["provider"].clone())
                            .map_err(|e| ToolError(format!("`provider`: {e}")))?,
                    )
                } else {
                    None
                };
            // The model and options belong to the provider; a new one starts on what is asked
            // for, else its defaults.
            let selection = wanted.map(|provider| ProviderSelection {
                provider,
                instance: instance.clone().or_else(|| {
                    current
                        .provider_instance
                        .clone()
                        .filter(|_| provider == current.provider)
                }),
                model: model.clone(),
                model_options: options.clone().unwrap_or_default(),
            });
            if let Some(selection) = selection.filter(|s| {
                (s.provider, s.instance.as_deref())
                    != (current.provider, current.provider_instance.as_deref())
            }) {
                ochre.switch_provider(&thread, selection).await?;
            } else if model.is_some() || options.is_some() {
                ochre
                    .set_thread_settings(
                        &thread,
                        model.or(current.model.clone()),
                        options.unwrap_or_else(|| current.model_options.clone()),
                        current.permission_mode,
                    )
                    .await?;
            }
            let t = ochre
                .read(|s| s.threads.get(&thread).cloned())
                .ok_or_else(|| ToolError("The thread was not found.".into()))?;
            let (runtime_mode, interaction_mode) = mode_pair(t.permission_mode);
            json!({
                "thread_id": t.id,
                "model_selection": {
                    "provider": t.provider,
                    "provider_instance": t.provider_instance,
                    "model": t.model,
                    "options": t.model_options,
                },
                "runtime_mode": runtime_mode,
                "interaction_mode": interaction_mode,
            })
        }
        "project_read" => {
            let project_id: ProjectId = str_arg(args, "project_id")?.into();
            let project = ochre
                .read(|s| s.projects.get(&project_id).cloned())
                .ok_or_else(|| ToolError("The project was not found.".into()))?;
            let folders = ochre.project_folders(&project_id)?;
            let layout = ochre.layout_commands(&project_id)?;
            json!({ "project": project, "folders": folders, "worktree_layout": layout })
        }
        "project_delete" => {
            let project_id: ProjectId = str_arg(args, "project_id")?.into();
            if ochre.is_scratch_project_off_thread(&project_id).await {
                return Err(ToolError(
                    "\"No project\" is the built-in scratch project and cannot be deleted through MCP. The user can remove it in Settings.".into(),
                ));
            }
            let (project, threads) = ochre
                .read(|s| {
                    s.projects.get(&project_id).cloned().map(|p| {
                        (
                            p,
                            s.threads
                                .values()
                                .filter(|t| t.project_id == project_id)
                                .count(),
                        )
                    })
                })
                .ok_or_else(|| ToolError("The project was not found.".into()))?;
            if threads > 0 && !args["force"].as_bool().unwrap_or(false) {
                return Err(ToolError(
                    "The project is not empty; force=true is required to delete it.".into(),
                ));
            }
            ochre.delete_project(&project_id).await?;
            json!({ "project": project })
        }
        "worktree_status" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            let (worktree, project_id) = ochre
                .read(|s| {
                    s.threads
                        .get(&thread)
                        .map(|t| (t.worktree.clone(), t.project_id.clone()))
                })
                .ok_or_else(|| ToolError("The thread was not found.".into()))?;
            let root = ochre
                .read(|s| s.projects.get(&project_id).map(|p| p.root.clone()))
                .ok_or_else(|| ToolError("The project was not found.".into()))?;
            json!({
                "attached": worktree.is_some(),
                "worktree_path": worktree.as_ref().map(|w| w.path.clone()),
                "branch": worktree.as_ref().map(|w| w.branch.clone()),
                "project_root": root,
                "default_start_from_origin": ochre.settings_for(&project_id).new_worktrees_start_from_origin,
                "repositories": worktree.as_ref().and_then(|w| w.task_folder.as_ref()).map(|f| f.repositories.clone()),
                "folders": ochre.thread_folders(&thread).folders,
            })
        }
        "queue" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            // Queued turns in send order (a reorder moves them), each with its message.
            let queued: Vec<(TurnId, String)> = ochre.read(|s| {
                let mut turns: Vec<_> = s
                    .turns_of(&thread)
                    .filter(|t| t.status == TurnStatus::Queued && t.waiting)
                    .collect();
                turns.sort_by_key(|t| (t.queue_order.unwrap_or(i64::MAX), t.id.clone()));
                turns
                    .into_iter()
                    .map(|t| {
                        let text = s
                            .items
                            .values()
                            .find_map(|i| match &i.kind {
                                ItemKind::UserMessage { text, .. } if i.turn_id == t.id => {
                                    Some(text.clone())
                                }
                                _ => None,
                            })
                            .unwrap_or_default();
                        (t.id.clone(), text)
                    })
                    .collect()
            });
            let cut = |text: &str, n: usize| {
                let truncated = text.chars().count() > n;
                (text.chars().take(n).collect::<String>(), truncated)
            };
            let wanted = || -> Result<TurnId, ToolError> {
                let id: TurnId = args["queued_run_id"]
                    .as_str()
                    .ok_or_else(|| ToolError("This action needs `queued_run_id`.".into()))?
                    .into();
                if queued.iter().any(|(t, _)| t == &id) {
                    Ok(id)
                } else {
                    Err(ToolError("The queued message was not found.".into()))
                }
            };
            match str_arg(args, "action")? {
                "list" => {
                    let cursor = args["cursor"].as_u64().unwrap_or(0) as usize;
                    let limit = args["limit"].as_u64().unwrap_or(20).clamp(1, 100) as usize;
                    let items: Vec<Value> = queued
                        .iter()
                        .skip(cursor)
                        .take(limit)
                        .map(|(id, text)| {
                            let (text, truncated) = cut(text, 1_000);
                            json!({ "queued_run_id": id, "text": text, "truncated": truncated })
                        })
                        .collect();
                    let next = (cursor + limit < queued.len()).then_some(cursor + limit);
                    json!({ "items": items, "next_cursor": next })
                }
                "read" => {
                    let id = wanted()?;
                    let text = queued
                        .iter()
                        .find(|(t, _)| t == &id)
                        .map(|(_, x)| x.as_str())
                        .unwrap_or_default();
                    let (text, truncated) = cut(text, 16_000);
                    json!({ "queued_run_id": id, "text": text, "truncated": truncated })
                }
                "edit" => {
                    let id = wanted()?;
                    let text = args["text"]
                        .as_str()
                        .ok_or_else(|| ToolError("`edit` needs `text`.".into()))?;
                    if text.chars().count() > 100_000 {
                        return Err(ToolError("`text` is at most 100000 characters.".into()));
                    }
                    ochre.edit_queued(&id, text).await?;
                    json!({ "ok": true })
                }
                "cancel" => {
                    ochre.cancel_queued(&wanted()?).await?;
                    json!({ "ok": true })
                }
                "reorder" => {
                    let id = wanted()?;
                    let before = match args.get("before_run_id").filter(|v| !v.is_null()) {
                        None => None,
                        Some(v) => Some(TurnId::from(v.as_str().ok_or_else(|| {
                            ToolError("`before_run_id` is a run id, or null.".into())
                        })?)),
                    };
                    ochre.reorder_queued(&id, before.as_ref()).await?;
                    json!({ "ok": true })
                }
                "promote_to_steer" => {
                    ochre.send_queued_now(&wanted()?).await?;
                    json!({ "ok": true })
                }
                other => return Err(ToolError(format!("unknown action `{other}`"))),
            }
        }
        "open_prompt_link" => {
            ochre
                .open_prompt_link(str_arg(args, "url")?)
                .map_err(ToolError)?;
            json!({ "ok": true })
        }
        "environment_read" => {
            let settings = ochre.settings();
            let (instructions, truncated) = clipped_instructions(&settings);
            let load = ochre.host_load().await;
            json!({
                "server_version": env!("CARGO_PKG_VERSION"),
                "platform": std::env::consts::OS,
                "machine": ochre_engine::host_resources::machine_json(&load),
                "preferences": preferences_json(&settings, &instructions, truncated),
            })
        }
        "environment_preferences_update" => {
            use ochre_engine::settings::ThreadEnvMode;
            let mut settings = ochre.settings();
            if let Some(v) = args.get("default_thread_env_mode").filter(|v| !v.is_null()) {
                settings.default_thread_env_mode =
                    v.as_str().and_then(ThreadEnvMode::parse).ok_or_else(|| {
                        ToolError("`default_thread_env_mode` is local or worktree.".into())
                    })?;
            }
            if let Some(v) = args["new_worktrees_start_from_origin"].as_bool() {
                settings.new_worktrees_start_from_origin = v;
            }
            if let Some(v) = args["enable_provider_update_checks"].as_bool() {
                settings.provider_update_checks = v;
            }
            if let Some(profile) = args["background_activity"]["profile"].as_str() {
                use ochre_engine::background::{BackgroundActivity, Profile};
                settings.background_activity = BackgroundActivity::preset(match profile {
                    "performance" => Profile::Performance,
                    "balanced" => Profile::Balanced,
                    "battery-saver" => Profile::BatterySaver,
                    other => {
                        return Err(ToolError(format!(
                            "`background_activity.profile` is balanced, performance or battery-saver, not {other}"
                        )));
                    }
                });
            }
            let style = &args["source_control_writing_style"];
            if style.is_object() {
                if let Some(mode) = style["mode"].as_str() {
                    settings.source_control.writing_style = serde_json::from_value(json!(mode))
                        .map_err(|_| {
                            ToolError(
                                "`mode` is repo_conventions, conventional_commits or custom."
                                    .into(),
                            )
                        })?;
                }
                if let Some(v) = style["follow_change_request_templates"].as_bool() {
                    settings.source_control.follow_templates = v;
                }
                if let Some(text) = style["custom_instructions"].as_str() {
                    // '' clears it.
                    settings.source_control.custom_instructions = text.to_owned();
                }
            }
            ochre.update_settings(settings)?;
            let settings = ochre.settings();
            let (instructions, truncated) = clipped_instructions(&settings);
            preferences_json(&settings, &instructions, truncated)
        }
        "orchestrator_capabilities" => {
            let search = args["search"]
                .as_str()
                .map(ochre_wire::search_fold::fold_search);
            let providers: Vec<Value> = ProviderKind::SUPPORTED
                .iter()
                .filter(|k| ochre.settings().provider(**k).enabled)
                .map(|k| {
                    let models: Vec<Value> = ochre
                        .models(*k)
                        .into_iter()
                        .filter(|m| m.current || search.is_some())
                        .filter(|m| {
                            search.as_ref().is_none_or(|q| {
                                ochre_wire::search_fold::fold_search(&m.slug).contains(q) || ochre_wire::search_fold::fold_search(&m.name).contains(q)
                            })
                        })
                        .map(|m| json!({ "id": m.slug, "label": m.name, "options": m.options, "default": m.default }))
                        .collect();
                    let mut provider = json!({
                        "provider": k,
                        "display_name": k.label(),
                        "models": models,
                        "permission_modes": ochre_engine::provider::capabilities(*k).permission_modes,
                        "can_run_child_task": true,
                    });
                    if let Some(usage) = ochre.usage_left(*k) {
                        provider["usage"] = usage;
                    }
                    provider
                })
                .collect();
            let agents: Vec<Value> = ochre
                .acp_agents()
                .into_iter()
                .filter(|a| a.enabled)
                .map(|a| {
                    let models: Vec<Value> = ochre
                        .models_for(ProviderKind::Acp, Some(&a.id))
                        .into_iter()
                        .map(|m| json!({ "id": m.slug, "label": m.name, "options": m.options, "default": m.default }))
                        .collect();
                    json!({
                        "provider": "acp",
                        "provider_instance": a.id,
                        "display_name": a.label,
                        "models": models,
                        "permission_modes": ochre_engine::provider::capabilities(ProviderKind::Acp).permission_modes,
                        "can_run_child_task": true,
                    })
                })
                .collect();
            let mut providers = providers;
            providers.extend(agents);
            json!({ "providers": providers })
        }
        "delegate_task" | "task_status" | "task_cancel" | "request_secret" | "submit_output"
        | "tool_search" | "worktree_handoff" | "send_to_user" | "background_wait" => {
            return Err(ToolError(format!(
                "`{name}` acts as the calling thread, so it needs an agent running inside Ochre. This MCP client is not running inside a thread."
            )));
        }
        "schedule_task" => schedule_task(ochre, args, None)?,
        "list_scheduled_tasks" => {
            let project = args["project_id"].as_str();
            let tasks: Vec<Value> = ochre
                .scheduled_tasks()
                .iter()
                .filter(|t| project.is_none_or(|p| t.project_id.as_str() == p))
                .filter(|t| {
                    args["scheduled_task_id"]
                        .as_str()
                        .is_none_or(|id| t.id == id)
                })
                .map(|t| task_summary(ochre, t, false))
                .collect();
            json!({ "tasks": tasks })
        }
        "delete_scheduled_task" => {
            let id = str_arg(args, "scheduled_task_id")?;
            ochre.delete_scheduled_task(id)?;
            json!({ "scheduled_task_id": id, "deleted": true })
        }
        "scheduled_task_deliveries" => {
            json!({ "deliveries": ochre.webhook_deliveries(str_arg(args, "scheduled_task_id")?) })
        }
        "run_scheduled_task_now" => {
            let id = str_arg(args, "task_id")?;
            let thread = ochre.run_scheduled_task_now(id).await?;
            let t = ochre.scheduled_task(id);
            json!({
                "task_id": id,
                "thread_id": thread,
                "last_run_status": t.as_ref().map(|t| t.reported_status()),
                "last_run_queued": t.as_ref().filter(|t| t.is_queued()).map(|_| true),
                "last_run_error": t.as_ref().and_then(|t| t.last_run_error.clone()),
                "run_count": t.as_ref().map(|t| t.run_count),
                "next_run_at": t.as_ref().and_then(|t| t.next_run_at).map(ochre_engine::milestones::iso),
            })
        }
        "link_pull_request" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            let target = ochre.resolve_pull_request(&thread, &target_input(args))?;
            let already = linked(ochre, &thread, &target)?;
            ochre
                .link_pull_requests(&thread, std::slice::from_ref(&target))
                .await?;
            let mut v = serde_json::to_value(&target)?;
            v["already_linked"] = json!(already);
            v
        }
        "link_pull_requests" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            let mut targets = vec![];
            let mut invalid = vec![];
            for url in args["urls"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                match ochre_engine::pr_watch::parse_pull_request_url(url) {
                    Some(t) => targets.push(t),
                    None => invalid.push(url.to_owned()),
                }
            }
            let mut linked_now = vec![];
            let mut already = vec![];
            for t in &targets {
                if linked(ochre, &thread, t)? {
                    already.push(t.clone());
                } else if !linked_now.contains(t) {
                    linked_now.push(t.clone());
                }
            }
            ochre.link_pull_requests(&thread, &targets).await?;
            let mut v = json!({
                "linked": by_repository(&linked_now),
                "already_linked": by_repository(&already),
                "linked_count": linked_now.len(),
            });
            if !invalid.is_empty() {
                v["invalid_urls"] = json!(invalid);
            }
            v
        }
        "unlink_pull_request" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            let target = ochre.resolve_pull_request(&thread, &target_input(args))?;
            let removed = ochre
                .unlink_pull_requests(&thread, std::slice::from_ref(&target))
                .await?;
            json!({ "host": target.host, "repository": target.repository, "number": target.number, "was_linked": removed > 0 })
        }
        "unlink_pull_requests" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            let states: Vec<&str> = args["states"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let gone: Vec<ochre_engine::pr_watch::Target> = ochre
                .thread_pull_requests(&thread)?
                .into_iter()
                .filter(|l| l.state.as_deref().is_some_and(|s| states.contains(&s)))
                .map(|l| ochre_engine::pr_watch::Target {
                    host: l.host,
                    repository: l.repository,
                    number: l.number,
                    url: l.url,
                })
                .collect();
            ochre.unlink_pull_requests(&thread, &gone).await?;
            json!({ "unlinked": by_repository(&gone), "unlinked_count": gone.len() })
        }
        "list_thread_pull_requests" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            let states: Option<Vec<&str>> = args["states"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect());
            let list: Vec<Value> = ochre
                .thread_pull_requests(&thread)?
                .into_iter()
                .filter(|l| {
                    states
                        .as_ref()
                        .is_none_or(|s| l.state.as_deref().is_some_and(|x| s.contains(&x)))
                })
                .map(|l| {
                    json!({
                        "host": l.host,
                        "repository": l.repository,
                        "number": l.number,
                        "url": l.url,
                        "watching": l.watch.is_some(),
                        "state": l.state,
                        "title": l.title,
                    })
                })
                .collect();
            json!({ "pull_requests": list })
        }
        "watch_pull_request" | "unwatch_pull_request" => {
            let thread: ThreadId = str_arg(args, "thread_id")?.into();
            let target = ochre.resolve_pull_request(&thread, &target_input(args))?;
            let until = match args["until"].as_str() {
                None => None,
                Some("checks") => Some(false),
                Some("merged") => Some(true),
                Some(other) => {
                    return Err(ToolError(format!(
                        "`until` is checks or merged, not {other}"
                    )));
                }
            };
            let watching = name == "watch_pull_request";
            serde_json::to_value(
                ochre
                    .watch_pull_request(&thread, &target, watching, until)
                    .await?,
            )?
        }
        "thread_delete" => {
            ochre
                .delete_thread(&str_arg(args, "thread_id")?.into())
                .await?;
            json!({ "ok": true })
        }
        "theme_read" => {
            let a = ochre.settings().appearance;
            let scheme = match a.color_scheme {
                ochre_engine::settings::ColorScheme::System => "system",
                ochre_engine::settings::ColorScheme::Light => "light",
                ochre_engine::settings::ColorScheme::Dark => "dark",
            };
            let custom: Vec<Value> = ochre
                .custom_themes()
                .iter()
                .map(|t| {
                    json!({
                        "id": t.id,
                        "name": t.label,
                        "modes": t.modes().iter().map(|m| m.as_str()).collect::<Vec<_>>(),
                    })
                })
                .collect();
            let mut out = json!({
                "current": { "appearance": scheme, "light": a.light_theme, "dark": a.dark_theme },
                "built_in": ochre_engine::themes::built_in().iter().map(|t| t.id.clone()).collect::<Vec<_>>(),
                "custom": custom,
                "guide": ochre_engine::themes::GUIDE,
            });
            if let Some(id) = args["theme_id"].as_str() {
                let theme = ochre
                    .theme(id)
                    .ok_or_else(|| ToolError(format!("No theme named \"{id}\".")))?;
                out["theme"] = ochre_engine::themes::to_file(&theme);
            }
            out
        }
        "theme_set" => {
            let id = args["theme_id"].as_str();
            let appearance = args["appearance"].as_str();
            let has_theme = args.get("theme").is_some_and(|t| !t.is_null());
            if (id.is_none() && appearance.is_none()) || (has_theme && id.is_none()) {
                return Err(ToolError(
                    "Give `theme_id`, `appearance`, or both. `theme` needs a `theme_id`.".into(),
                ));
            }
            let mut published = false;
            if let Some(id) = id {
                if let Some(file) = args.get("theme").filter(|t| t.is_object()) {
                    let mut file = file.clone();
                    file["id"] = json!(id);
                    if file.get("version").is_none() {
                        file["version"] = json!(ochre_engine::themes::FILE_VERSION);
                    }
                    let theme = ochre_engine::themes::parse_file(&file).map_err(ToolError)?;
                    ochre.publish_theme(theme).map_err(ToolError)?;
                    published = true;
                }
                ochre.use_theme(id).map_err(ToolError)?;
            }
            if let Some(a) = appearance {
                let scheme = match a {
                    "light" => ochre_engine::settings::ColorScheme::Light,
                    "dark" => ochre_engine::settings::ColorScheme::Dark,
                    _ => ochre_engine::settings::ColorScheme::System,
                };
                ochre.use_color_scheme(scheme).map_err(ToolError)?;
            }
            json!({ "theme_id": id, "appearance": appearance, "published": published })
        }
        other => return Err(ToolError(format!("unknown tool {other}"))),
    })
}

#[cfg(test)]
mod outside_agent_tests {
    use super::*;

    #[test]
    fn tool_search_ranks_by_name_then_description_and_caps_results() {
        let found = tool_search("thread_shelve", false, false, &[]);
        assert_eq!(found["tools"][0]["name"], "thread_shelve");
        assert!(found["tools"][0]["inputSchema"].is_object());
        let many = tool_search("thread", false, false, &[]);
        assert!(many["tools"].as_array().is_some_and(|t| t.len() == 10));
        assert!(
            many["tools"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[])
                .iter()
                .all(|t| t["name"] != "tool_search")
        );
        assert_eq!(
            tool_search("qqqqzzzz", false, false, &[])["tools"],
            json!([])
        );
        assert!(json!(found).to_string().len() < 8_100);
        // A subagent is not shown what T3 hides from it.
        let watch = tool_search("watch_pull_request", true, false, &[]);
        assert!(
            watch["tools"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[])
                .iter()
                .all(|t| t["name"] != "watch_pull_request")
        );
    }

    #[test]
    fn source_points_read_like_t3s() {
        use ochre_core::merge::SourcePoint;
        assert_eq!(
            source_point(&json!({})).expect("point"),
            SourcePoint::LatestStable
        );
        assert_eq!(
            source_point(&json!({ "turn_id": "t1" })).expect("point"),
            SourcePoint::Turn {
                turn_id: "t1".into()
            }
        );
        assert_eq!(
            source_point(&json!({ "source_point": { "type": "run", "run_id": "t2" } }))
                .expect("point"),
            SourcePoint::Turn {
                turn_id: "t2".into()
            }
        );
        assert_eq!(
            source_point(
                &json!({ "source_point": { "type": "checkpoint", "checkpoint_id": "c" } })
            )
            .expect("point"),
            SourcePoint::Checkpoint {
                checkpoint_id: "c".into()
            }
        );
        assert!(source_point(&json!({ "source_point": { "type": "run" } })).is_err());
    }

    #[test]
    fn result_and_search_tools_are_for_threads_and_read_only() {
        for name in ["submit_output", "tool_search"] {
            assert!(THREAD_ONLY.contains(&name));
            let def = schema_of(name).expect("defined");
            assert_eq!(def["annotations"]["readOnlyHint"], true);
        }
        assert_eq!(
            schema_of("submit_output").expect("defined")["inputSchema"]["properties"]["json"]["maxLength"],
            200000
        );
        for name in ["thread_launch", "thread_send", "delegate_task"] {
            assert!(
                schema_of(name).expect("defined")["inputSchema"]["properties"]["output_schema"]
                    .is_object()
            );
        }
    }
}
