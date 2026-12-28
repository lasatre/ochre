//! `ochre`: the desktop app, the headless owner (`serve`), the MCP stdio bridge (`mcp`) and a
//! CLI over the same tools (ADR-012). Exactly one process owns the engine; the others talk to
//! it over the local MCP endpoint.

use ochre::{desktop, owner};

use anyhow::Context;
use clap::{Args, Parser, Subcommand};
use serde_json::{Value, json};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "ochre",
    version,
    about = "A native desktop home for coding agents"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the engine without a window (the owner for CLI and MCP clients).
    Serve {
        /// Port for MCP over HTTP on 127.0.0.1; 0 picks a free one.
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Turn Network access on (saved): listen on this machine's private addresses too.
        #[arg(long)]
        network: bool,
        /// Turn Tailscale HTTPS on (saved).
        #[arg(long)]
        tailscale_serve: bool,
        /// The HTTPS port for --tailscale-serve.
        #[arg(long, requires = "tailscale_serve")]
        tailscale_serve_port: Option<u16>,
        /// The folder `dev/web-build.sh` made: serve the browser client from it at `/`.
        #[arg(long)]
        web_dir: Option<std::path::PathBuf>,
        /// End when nobody has used this server for two minutes and nothing works in it.
        #[arg(long, hide = true)]
        while_used: bool,
    },
    /// The end of a tunnel from a window on another computer, which starts this through `ssh`.
    #[command(name = ochre_client::ssh::far::COMMAND, hide = true)]
    OverSsh,
    /// MCP over stdio, for agents that launch a command (OpenClaw, Claude Code, Codex). With a
    /// subcommand: print the running server's MCP URL.
    Mcp {
        #[command(subcommand)]
        cmd: Option<McpCmd>,
    },
    /// Open the window with arguments for the UI framework. Debug builds take rune's headless
    /// tooling: `ochre ui --snap out.png --settle`, `--tree tree.json`, `--script events.json`.
    #[command(hide = true)]
    Ui {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Inspect the local server trace file.
    #[command(subcommand)]
    Trace(TraceCmd),
    /// Inspect this Ochre data directory and repair it.
    Doctor {
        /// Apply the recommended repairs without prompting.
        #[arg(long)]
        fix: bool,
        /// Show the repairs without changing anything, even with --fix.
        #[arg(long)]
        dry_run: bool,
        /// The data directory to inspect, instead of OCHRE_HOME or the default.
        #[arg(long)]
        home: Option<std::path::PathBuf>,
    },
    /// What Ochre is running: its process tree with CPU, memory and I/O, and ending a process.
    #[command(subcommand)]
    Diagnostics(DiagnosticsCmd),
    /// Investigate an Ochre problem on this machine with Claude Code, OpenCode or Antigravity,
    /// and help file a good issue. Starts no owner.
    Triage {
        /// Agent CLI to use. Default: ask when several are installed.
        #[arg(long, value_parser = clap::builder::PossibleValuesParser::new(ochre_engine::triage::AGENT_IDS))]
        agent: Option<String>,
        /// Model passed through to the agent CLI. Default: the agent's default.
        #[arg(long)]
        model: Option<String>,
        /// The data directory to inspect, instead of OCHRE_HOME or the default.
        #[arg(long)]
        home: Option<std::path::PathBuf>,
    },
    /// Open a thread's folder, or a file in it, in a code editor (the Open in button); with no
    /// thread, list the installed editors.
    Open {
        thread: Option<String>,
        /// A file or folder inside the thread's folder.
        path: Option<String>,
        /// An editor id from the list; the favorite when omitted.
        #[arg(long)]
        editor: Option<String>,
        #[arg(long)]
        line: Option<u32>,
        #[arg(long)]
        column: Option<u32>,
        /// With the file manager: show the file in its folder.
        #[arg(long)]
        reveal: bool,
    },
    /// Print the MCP endpoint URL and bearer token, starting the owner if needed.
    Endpoint,
    /// Import projects and threads from T3 Code (reads a copy of its database).
    ImportT3 {
        #[arg(long)]
        path: Option<String>,
    },
    /// Read usage and subscription limits as JSON.
    #[command(subcommand)]
    Usage(UsageCmd),
    /// Claude Code's and Codex's saved sessions: find the folders you worked in, and bring their threads in.
    #[command(subcommand)]
    Sessions(SessionsCmd),
    #[command(subcommand)]
    Provider(ProviderCmd),
    #[command(subcommand)]
    Project(ProjectCmd),
    #[command(subcommand)]
    Thread(ThreadCmd),
    #[command(subcommand)]
    Request(RequestCmd),
    #[command(subcommand)]
    Git(GitCmd),
    /// This Ochre's version, platform and preferences.
    Environment,
    /// Change environment-wide preferences (T3's environment preferences).
    Preferences {
        /// local or worktree: where a new thread's draft starts.
        #[arg(long)]
        default_thread_env_mode: Option<String>,
        /// New worktrees start from the base branch's remote (true or false).
        #[arg(long)]
        start_from_origin: Option<bool>,
        /// Look up newer versions of the provider CLIs (true or false).
        #[arg(long)]
        provider_update_checks: Option<bool>,
        /// balanced, performance or battery-saver.
        #[arg(long)]
        background_profile: Option<String>,
        /// repo_conventions, conventional_commits or custom.
        #[arg(long)]
        writing_style: Option<String>,
        /// Custom writing instructions; an empty value clears them.
        #[arg(long)]
        writing_instructions: Option<String>,
    },
    #[command(subcommand)]
    Schedule(ScheduleCmd),
    /// Pull requests: a thread's links and watches, and T3's pull request and CI tools.
    #[command(subcommand)]
    Pr(PrCmd),
    /// Issues: T3's issue tools (GitHub, Linear, Jira) and a thread's linked issues.
    #[command(subcommand)]
    Issue(IssueCmd),
    /// Durable workflow runs (Settings > Labs > Workflows).
    #[command(subcommand)]
    Workflow(WorkflowCmd),
    /// Makes a one-time pairing link (and QR code) for another device.
    Pair {
        /// What the device may do: read, operate, files, admin. Repeatable; default read, operate
        /// and files.
        #[arg(long = "scope")]
        scopes: Vec<String>,
        /// A name for the device, shown in Sharing & access.
        #[arg(long)]
        label: Option<String>,
        /// The address the device will reach this machine at (default: the first route another
        /// device can use, see `ochre network status`).
        #[arg(long)]
        url: Option<String>,
        /// Use this route from `ochre network status`: its id, or lan, tailnet, tailscale, tunnel
        /// or loopback.
        #[arg(long, conflicts_with = "url")]
        route: Option<String>,
        /// Turn Tailscale HTTPS on if needed and use its address.
        #[arg(long, conflicts_with_all = ["url", "route"])]
        tailscale: bool,
    },
    /// Network access, Tailscale HTTPS and the Cloudflare tunnel: how other devices reach this machine.
    #[command(subcommand)]
    Network(ochre::network_cli::NetworkCmd),
    /// Paired devices and links.
    #[command(subcommand)]
    Auth(ochre::access_cli::AuthCmd),
    /// Inspect the administrator's managed policy.
    #[command(subcommand)]
    Policy(ochre::policy_cli::PolicyCmd),
    /// Register or remove the `ochre://` link scheme for this user (the MSI does this at install).
    #[command(subcommand)]
    Scheme(ochre::scheme::SchemeCmd),
    /// Run Ochre as a background service for this user (Windows Task Scheduler).
    #[command(subcommand)]
    Service(ochre::service::ServiceCmd),
    /// What the service's scheduled task runs: keeps `ochre serve` running.
    #[command(name = "__service-launcher", hide = true)]
    ServiceLauncher {
        #[arg(long)]
        base_dir: std::path::PathBuf,
        #[arg(long)]
        log_file: Option<std::path::PathBuf>,
    },
    /// Inspect and set the theme in use.
    #[command(subcommand)]
    Theme(ThemeCmd),
}

#[derive(Subcommand)]
enum ThemeCmd {
    /// Use a theme: a built-in or custom theme id, or a theme file (T3 or VS Code JSON) to
    /// install first.
    Set {
        theme: String,
        /// The id to install a file under (default: its file name).
        #[arg(long)]
        id: Option<String>,
    },
    /// Back to the default theme.
    Clear,
    /// The theme in use and the custom themes.
    Show,
}

/// Which pull request a command acts on: a URL, a repository and number, or the PR of the
/// thread's branch. Outside a thread, `--thread` or `--project` says which checkout to use.
#[derive(Args)]
struct PrTarget {
    #[arg(long)]
    thread: Option<String>,
    #[arg(long)]
    project: Option<String>,
    #[arg(long)]
    url: Option<String>,
    #[arg(long)]
    repository: Option<String>,
    #[arg(long)]
    number: Option<u64>,
}

impl PrTarget {
    fn args(&self) -> Value {
        let mut v = json!({});
        for (key, value) in [
            ("thread_id", &self.thread),
            ("project_id", &self.project),
            ("url", &self.url),
            ("repository", &self.repository),
        ] {
            if let Some(value) = value {
                v[key] = json!(value);
            }
        }
        if let Some(n) = self.number {
            v["number"] = json!(n);
        }
        v
    }
}

/// `path:line:text` or `path:start-end:text`, as the review's line comments are given.
fn line_comment(spec: &str, side: Option<&str>) -> anyhow::Result<Value> {
    let (path, rest) = spec
        .split_once(':')
        .context("a comment is path:line:text")?;
    let (lines, text) = rest
        .split_once(':')
        .context("a comment is path:line:text")?;
    let (start, end) = match lines.split_once('-') {
        Some((s, e)) => (Some(s.parse::<u64>()?), e.parse::<u64>()?),
        None => (None, lines.parse::<u64>()?),
    };
    let mut v = json!({ "path": path, "line": end, "body": text });
    if let Some(start) = start {
        v["start_line"] = json!(start);
    }
    if let Some(side) = side {
        v["side"] = json!(side);
    }
    Ok(v)
}

/// An issue by its URL, or its key within a project's tracker.
#[derive(clap::Args)]
struct IssueTarget {
    /// The issue's web URL.
    #[arg(long)]
    url: Option<String>,
    /// The issue's key in the project's tracker, such as its number.
    #[arg(long)]
    key: Option<String>,
    #[arg(long)]
    project: Option<String>,
}

impl IssueTarget {
    fn args(&self) -> serde_json::Value {
        json!({ "url": self.url, "key": self.key, "project_id": self.project })
    }
}

#[derive(Subcommand)]
enum IssueCmd {
    /// A project's issues, newest updated first (`list_issues`).
    List {
        #[arg(long)]
        project: Option<String>,
        /// all, open (default) or closed.
        #[arg(long)]
        state: Option<String>,
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        limit: Option<u64>,
        /// `host scope=cursor` pairs from a previous `next_cursors` (repeatable).
        #[arg(long = "cursor")]
        cursors: Vec<String>,
    },
    /// An issue's body, state, comments and linked pull requests (`read_issue`).
    Read {
        #[command(flatten)]
        target: IssueTarget,
    },
    /// File an issue.
    Create {
        title: String,
        #[arg(long)]
        project: Option<String>,
        /// A bound team or repository; default: the project's first.
        #[arg(long)]
        scope: Option<String>,
        #[arg(long, default_value = "")]
        body: String,
        #[arg(long = "label")]
        labels: Vec<String>,
        #[arg(long = "assignee")]
        assignees: Vec<String>,
    },
    /// Comment on an issue; on Jira Service Management it is an internal note unless --public.
    Comment {
        body: String,
        #[command(flatten)]
        target: IssueTarget,
        #[arg(long)]
        public: bool,
    },
    /// Move an issue to one of its states (`issue read` lists them).
    State {
        state: String,
        #[command(flatten)]
        target: IssueTarget,
    },
    /// Link an issue to a thread.
    Link {
        thread: String,
        #[command(flatten)]
        target: IssueTarget,
    },
    Unlink {
        thread: String,
        #[command(flatten)]
        target: IssueTarget,
    },
    /// The issues linked to a thread.
    Linked { thread: String },
}

#[derive(Subcommand)]
enum WorkflowCmd {
    /// Start a workflow run and print it.
    Start {
        workflow: String,
        /// The run's payload, as JSON.
        #[arg(long, default_value = "{}")]
        input: String,
        /// Required. Names this run: starting again with the same key is the same run.
        #[arg(long)]
        key: String,
        #[arg(long)]
        json: bool,
    },
    /// List workflow runs, newest first.
    List {
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        tag: Option<String>,
        /// List at most this many runs, 1 to 500. Says on stderr when more follow.
        #[arg(long)]
        limit: Option<u64>,
        /// Only runs listed after this run id: pass the last run of a page.
        #[arg(long)]
        before: Option<String>,
        /// The web address of a run's subject, or a thread id.
        #[arg(long)]
        subject: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// One run and its steps.
    Show {
        run: String,
        #[arg(long)]
        json: bool,
    },
    /// Run a paused run's failed step again.
    Resume { run: String },
    Cancel {
        run: String,
        #[arg(long)]
        reason: Option<String>,
    },
    /// What runs ask a person.
    Questions {
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Answer a question or wake a wait: `--run R --wait W`, or `--workflow N --channel C`.
    Signal {
        value: String,
        #[arg(long)]
        run: Option<String>,
        #[arg(long)]
        wait: Option<String>,
        #[arg(long)]
        workflow: Option<String>,
        #[arg(long)]
        channel: Option<String>,
        #[arg(long)]
        id: Option<String>,
    },
    /// End a question unanswered; its run goes on as if it timed out.
    Withdraw {
        #[arg(long)]
        run: String,
        #[arg(long)]
        wait: String,
        #[arg(long)]
        reason: Option<String>,
    },
    /// The URL paths that start runs. Each holds its hook's secret; add the server's origin.
    Hooks {
        #[arg(long)]
        json: bool,
    },
    #[command(subcommand)]
    Store(WorkflowStoreCmd),
}

#[derive(Subcommand)]
enum WorkflowStoreCmd {
    List { prefix: Option<String> },
    Set { key: String, value: String },
    Delete { key: String },
}

#[derive(Subcommand)]
enum PrCmd {
    /// The pull requests linked to a thread.
    List {
        thread: String,
    },
    Link {
        thread: String,
        url: String,
    },
    Unlink {
        thread: String,
        url: String,
    },
    /// Wake the thread on its checks, comments, conflicts and merge.
    Watch {
        thread: String,
        url: String,
        /// Keep the thread working until it merges or closes, not only until checks finish.
        #[arg(long)]
        until_merged: bool,
    },
    Unwatch {
        thread: String,
        url: String,
    },
    /// The repository's pull requests, recently updated first (`pull_request_list`).
    Browse {
        #[arg(long)]
        thread: Option<String>,
        #[arg(long)]
        project: Option<String>,
        /// all, open (default), closed or merged.
        #[arg(long)]
        state: Option<String>,
        /// all, reviewing or authored.
        #[arg(long)]
        involvement: Option<String>,
        #[arg(long)]
        query: Option<String>,
        #[arg(long)]
        limit: Option<u64>,
        #[arg(long)]
        cursor: Option<String>,
    },
    /// A pull request's state and checks, with sections for more (`pull_request_read`).
    Read {
        #[command(flatten)]
        target: PrTarget,
        /// body, checks, threads, comments or diff (repeatable or comma separated).
        #[arg(long, value_delimiter = ',')]
        include: Vec<String>,
        #[arg(long)]
        include_resolved: bool,
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Push the thread's branch and open its pull request, or answer its open one.
    Create {
        thread: String,
        #[arg(long)]
        title: String,
        #[arg(long, default_value = "")]
        body: String,
        #[arg(long)]
        base: Option<String>,
        #[arg(long)]
        draft: bool,
        #[arg(long = "label")]
        labels: Vec<String>,
    },
    /// Edit title, body, labels or reviewers; close, reopen, or mark ready.
    Update {
        #[command(flatten)]
        target: PrTarget,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        body: Option<String>,
        /// Mark ready for review.
        #[arg(long, conflicts_with = "draft")]
        ready: bool,
        /// Back to a draft.
        #[arg(long)]
        draft: bool,
        /// open or closed.
        #[arg(long)]
        state: Option<String>,
        #[arg(long = "add-label")]
        add_labels: Vec<String>,
        #[arg(long = "remove-label")]
        remove_labels: Vec<String>,
        #[arg(long = "request-reviewer")]
        request_reviewers: Vec<String>,
    },
    /// Comment on the pull request, or reply to, resolve or reopen a review thread.
    Respond {
        #[command(flatten)]
        target: PrTarget,
        /// A review thread's id (from `pr read --include threads`).
        #[arg(long = "review-thread")]
        review_thread: Option<String>,
        #[arg(long)]
        body: Option<String>,
        #[arg(long, conflicts_with = "unresolve")]
        resolve: bool,
        #[arg(long)]
        unresolve: bool,
    },
    /// Submit a review: comment, approve or request-changes, with line comments.
    Review {
        verdict: String,
        #[command(flatten)]
        target: PrTarget,
        /// The head_sha you reviewed; approving needs it.
        #[arg(long)]
        head: Option<String>,
        #[arg(long)]
        body: Option<String>,
        /// path:line:text, or path:start-end:text (repeatable).
        #[arg(long = "comment")]
        comments: Vec<String>,
        /// new (default) or old: which side the comment lines number.
        #[arg(long)]
        side: Option<String>,
    },
    /// Merge, or merge when checks pass; refuses if the head moved from --head.
    Merge {
        #[command(flatten)]
        target: PrTarget,
        /// The head_sha you reviewed.
        #[arg(long)]
        head: String,
        /// merge, squash, rebase or fast-forward.
        #[arg(long)]
        method: Option<String>,
        #[arg(long)]
        auto: bool,
        /// Merge every open stack layer below it too.
        #[arg(long)]
        stack: bool,
    },
    /// The tail of the failing checks' logs, or one named check's.
    Logs {
        #[command(flatten)]
        target: PrTarget,
        #[arg(long)]
        check: Option<String>,
        #[arg(long)]
        tail_lines: Option<u64>,
    },
    /// Re-run the failing checks, or one named check.
    Rerun {
        #[command(flatten)]
        target: PrTarget,
        #[arg(long)]
        check: Option<String>,
    },
    /// Start writing a PR's review guide (the Guide tab's tour); needs guides turned on.
    GuideWrite {
        #[command(flatten)]
        target: PrTarget,
    },
    /// A PR's stored review guide and run state.
    Guide {
        #[command(flatten)]
        target: PrTarget,
    },
}

/// Scheduled tasks: a prompt that runs on an interval, at a time, once, or on a webhook.
#[derive(Subcommand)]
enum ScheduleCmd {
    List {
        #[arg(long)]
        project: Option<String>,
    },
    /// Add a task: `--every-minutes N`, `--at HH:MM [--days 1,3,5]` (0 is Sunday),
    /// `--once 2026-12-01T09:00:00-05:00`, or `--webhook`.
    Add {
        prompt: String,
        #[arg(long)]
        project: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        every_minutes: Option<u64>,
        #[arg(long)]
        at: Option<String>,
        #[arg(long, value_delimiter = ',')]
        days: Vec<u8>,
        #[arg(long)]
        once: Option<String>,
        #[arg(long)]
        webhook: bool,
    },
    Run {
        task: String,
    },
    Pause {
        task: String,
    },
    Resume {
        task: String,
    },
    Delete {
        task: String,
    },
    /// A webhook task's recent requests.
    Deliveries {
        task: String,
    },
}

#[derive(Subcommand)]
enum GitCmd {
    /// Branches of a project's folder, or of a thread's worktree or folder.
    Refs {
        project: String,
        #[arg(long)]
        thread: Option<String>,
        /// Without --thread: list from this existing worktree of the project.
        #[arg(long)]
        worktree_path: Option<String>,
        /// Which repository, by path or name, when the folder holds several.
        #[arg(long)]
        repository: Option<String>,
    },
    /// Pick a branch as the branch picker does (may move a thread to the worktree that has it);
    /// `--create` makes it first.
    Switch {
        project: String,
        #[arg(name = "ref")]
        name: String,
        #[arg(long)]
        thread: Option<String>,
        #[arg(long)]
        create: bool,
        /// Which repository, by path or name, when the folder holds several.
        #[arg(long)]
        repository: Option<String>,
    },
    /// Source control status of a thread's folder (or a project's), with its pull request.
    Status {
        #[arg(long)]
        thread: Option<String>,
        #[arg(long)]
        project: Option<String>,
        /// Which repository, by path or name, when the folder holds several.
        #[arg(long)]
        repository: Option<String>,
    },
    /// Commit, push, open a pull request, or several in a row: `commit`, `push`, `create-pr`,
    /// `commit-push` or `commit-push-pr`. Without --message the message is generated.
    Action {
        action: String,
        #[arg(long)]
        thread: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long, short)]
        message: Option<String>,
        /// Commit only these paths (repeatable).
        #[arg(long = "file")]
        files: Vec<String>,
        /// Create and check out a branch named from the change first.
        #[arg(long)]
        feature_branch: bool,
        /// Which repository, by path or name, when the folder holds several.
        #[arg(long)]
        repository: Option<String>,
    },
    /// Fast-forward the branch from its upstream.
    Pull {
        #[arg(long)]
        thread: Option<String>,
        #[arg(long)]
        project: Option<String>,
        /// Which repository, by path or name, when the folder holds several.
        #[arg(long)]
        repository: Option<String>,
    },
    /// Make a project's folder a git repository.
    Init { project: String },
    /// Create a GitHub repository (owner/name) for a project, add it as a remote and push.
    Publish {
        project: String,
        repository: String,
        #[arg(long)]
        public: bool,
        #[arg(long, default_value = "origin")]
        remote: String,
        #[arg(long)]
        https: bool,
        /// Which repository, by path or name, when the folder holds several.
        #[arg(long)]
        folder: Option<String>,
    },
}

#[derive(Subcommand)]
enum ProviderCmd {
    /// Whether each agent CLI is installed, enabled and runs.
    Status {
        /// Check again instead of using the cached result.
        #[arg(long)]
        refresh: bool,
    },
}

#[derive(Subcommand)]
enum DiagnosticsCmd {
    /// Ochre and every process it started, as T3's Diagnostics page shows them.
    Processes {
        /// Print the JSON result instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// End one of those processes. A pid is only safe to signal with its start time.
    Signal {
        pid: u32,
        /// The process's `start_time_ms` from `diagnostics processes --json`.
        #[arg(long)]
        start_time: u64,
        /// `int` (terminates on Windows) or `kill`.
        #[arg(long, default_value = "int")]
        signal: String,
    },
}

#[derive(Subcommand)]
enum McpCmd {
    /// Print the MCP URL of the running server on this machine (no token).
    Url {
        /// Emit JSON instead of the bare URL.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum TraceCmd {
    /// Summarize the local server trace file: counts, rates, and latency.
    Summary {
        /// Only count spans that ended in this window, for example 30m or 2h.
        #[arg(long, value_parser = parse_since)]
        since: Option<f64>,
        /// Number of span names to show, busiest first.
        #[arg(long, default_value_t = 25, value_parser = clap::value_parser!(u32).range(1..))]
        limit: u32,
    },
}

fn parse_since(text: &str) -> Result<f64, String> {
    ochre_engine::trace_diagnostics::parse_duration_ms(text)
        .ok_or_else(|| "Invalid duration. Use values like 5m, 1h, 30d, or 15 minutes.".to_owned())
}

#[derive(Subcommand)]
enum UsageCmd {
    /// Read cached subscription limits, including their checked and reset times.
    Limits {
        /// Check again now, at most once a minute.
        #[arg(long)]
        refresh: bool,
    },
    /// Read token totals and per-model daily buckets.
    Tokens(UsageDays),
    /// Read estimated API-equivalent cost, not subscription charges.
    Cost(UsageDays),
}

#[derive(clap::Args)]
struct UsageDays {
    /// Inclusive first day (YYYY-MM-DD, this computer's time zone). Defaults to today.
    #[arg(long)]
    since: Option<String>,
    /// Inclusive last day (YYYY-MM-DD). Defaults to today.
    #[arg(long)]
    until: Option<String>,
}

#[derive(Subcommand)]
enum SessionsCmd {
    /// The folders you worked in with Claude Code or Codex, newest first.
    Scan {
        /// Print the JSON result instead of a list.
        #[arg(long)]
        json: bool,
    },
    /// Import a project's Claude Code and Codex sessions of the last 30 days as threads that
    /// continue those sessions. Repeating adds nothing new.
    Import {
        project: String,
        /// The folder the scan listed for the project; fails if the project has moved.
        #[arg(long)]
        root: Option<String>,
    },
}

#[derive(Subcommand)]
enum ProjectCmd {
    List,
    /// One project: its folder and saved actions.
    Read {
        project: String,
    },
    /// Delete a project (the folder stays); one with threads needs --force, which deletes them.
    Delete {
        project: String,
        #[arg(long)]
        force: bool,
    },
    /// Clone a Git URL and add it as a project: into --into (new or empty), or inside --parent.
    Clone {
        url: String,
        #[arg(long)]
        into: Option<String>,
        #[arg(long)]
        parent: Option<String>,
    },
    /// Add a project for a folder. Repositories inside it are found on their own; --track adds
    /// folders outside it that the project also works in (repeat for more).
    #[command(alias = "add")]
    Create {
        root: String,
        #[arg(long, default_value = "")]
        name: String,
        #[arg(long = "track")]
        track: Vec<String>,
    },
    /// The project's actions and what its t3.json offers.
    Scripts {
        project: String,
    },
    /// Replace the project's actions with a JSON array of {name, command, icon?, ...}.
    SetScripts {
        project: String,
        scripts: String,
    },
    /// The MCP servers Ochre gives agents (with --project, that project's own entries).
    McpServers {
        #[arg(long)]
        project: Option<String>,
    },
    /// Add or replace an MCP server from JSON ({"command":..,"args":[..],"env":{..}} or
    /// {"url":..,"headers":{..}}); `null` removes it.
    SetMcpServer {
        name: String,
        server: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Rename, pin, archive or change the icon of a project.
    Update {
        project: String,
        #[arg(long)]
        name: Option<String>,
        /// true or false.
        #[arg(long)]
        pinned: Option<bool>,
        /// true or false.
        #[arg(long)]
        archived: Option<bool>,
        /// JSON: {"kind":"emoji","emoji":"🚀"}, {"kind":"monogram","text":"AB","color":"blue"},
        /// {"kind":"lucide","name":"rocket","color":"red"}, or null for the automatic icon.
        #[arg(long)]
        icon: Option<String>,
        /// A folder outside the project's folder that the project also works in (repeat).
        #[arg(long = "track")]
        track: Vec<String>,
        /// A tracked folder to stop tracking; the files stay (repeat).
        #[arg(long = "untrack")]
        untrack: Vec<String>,
        /// An image file to use as the icon; an empty value clears it.
        #[arg(long)]
        favicon_path: Option<String>,
        /// Move the project to another existing folder no other project uses.
        #[arg(long)]
        root: Option<String>,
        /// The agent and model of the project's new threads: `provider` or `provider:model`;
        /// an empty value follows the settings again.
        #[arg(long)]
        default_model: Option<String>,
        /// Fast-forward a branch that is only behind its upstream after each remote read.
        #[arg(long)]
        auto_pull: Option<bool>,
        /// local or worktree: where the project's new threads start; empty follows the settings.
        #[arg(long)]
        default_thread_env_mode: Option<String>,
    },
}

#[derive(Subcommand)]
enum ThreadCmd {
    List {
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        archived: bool,
        /// Only threads whose title contains this.
        #[arg(long)]
        title: Option<String>,
        #[arg(long, default_value_t = 100)]
        limit: u32,
        #[arg(long, default_value_t = 0)]
        cursor: u32,
    },
    /// Search threads by title, branch and project, then message text.
    Search {
        query: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Read a thread's provider, model and modes, or set its model and options
    /// (`--option effort=high`). `--provider` moves it to another provider, which takes the
    /// conversation so far with the next message (not while a turn runs).
    Configure {
        thread: String,
        #[arg(long)]
        provider: Option<String>,
        /// With `--provider acp`: the added agent's id.
        #[arg(long)]
        instance: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long = "option")]
        options: Vec<String>,
    },
    /// The thread's worktree: attached, path, branch and the project root.
    Worktree { thread: String },
    /// The thread's queued messages; --read, --cancel or --send-now one of them.
    Queue {
        thread: String,
        #[arg(long)]
        read: Option<String>,
        #[arg(long)]
        cancel: Option<String>,
        #[arg(long)]
        send_now: Option<String>,
    },
    Launch {
        #[arg(long, required_unless_present = "scratch", conflicts_with = "scratch")]
        project: Option<String>,
        /// No project: a new folder of its own in the Scratch project (T3's "No project").
        #[arg(long)]
        scratch: bool,
        prompt: Option<String>,
        #[arg(long)]
        title: Option<String>,
        /// claude-code, codex, pi, muse, open-code, kiro, grok, fx or acp; defaults to your setting.
        #[arg(long)]
        provider: Option<String>,
        /// With --provider acp: the added ACP agent's id.
        #[arg(long)]
        instance: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// supervised, accept-edits, full-access or plan; defaults to your setting.
        #[arg(long)]
        permission_mode: Option<String>,
        /// Work in a new git worktree of the project.
        #[arg(long, conflicts_with = "scratch")]
        worktree: bool,
        /// With --worktree: ref to branch from.
        #[arg(long)]
        base: Option<String>,
        /// With --worktree: branch name.
        #[arg(long)]
        branch: Option<String>,
        /// With --worktree: fetch the base branch's remote and start from it.
        #[arg(long)]
        start_from_origin: bool,
        /// With --worktree: work in this existing worktree of the project instead.
        #[arg(long)]
        worktree_path: Option<String>,
        /// With --worktree, for a project that spans several repositories: a tracked Git
        /// folder to give a worktree (repeat). Default: all of them, or none above 8.
        #[arg(long = "repository")]
        repository: Vec<String>,
        /// Wait until the turn ends or needs a response.
        #[arg(long)]
        wait: bool,
        #[arg(long, default_value_t = 600.0)]
        timeout: f64,
    },
    Send {
        thread: String,
        #[arg(default_value = "")]
        text: String,
        /// A file to send with the message; repeat for more (up to 8).
        #[arg(long = "attach")]
        attach: Vec<String>,
        /// auto (default), queue, steer or restart: `auto` starts an idle thread, steers a
        /// running turn that can take it, or queues; `restart` interrupts the running turn.
        #[arg(long, default_value = "auto")]
        mode: String,
        /// Join the running turn (same as --mode steer).
        #[arg(long)]
        steer: bool,
        /// Start a fresh provider session first, like /clear (earlier messages stay visible).
        #[arg(long)]
        fresh: bool,
        /// Ask the turn for a result as data: a JSON Schema as JSON text, or `@file`. Read it
        /// back with `thread read` (the turn's `output`).
        #[arg(long)]
        output_schema: Option<String>,
        #[arg(long)]
        wait: bool,
        #[arg(long, default_value_t = 600.0)]
        timeout: f64,
    },
    Wait {
        thread: String,
        #[arg(long, default_value_t = 600.0)]
        timeout: f64,
    },
    Read {
        thread: String,
        /// The newest N items (up to 100; default 10).
        #[arg(long, alias = "last")]
        limit: Option<u64>,
        /// messages (default) or activity (every item).
        #[arg(long)]
        view: Option<String>,
        /// Items after this position (-1 reads from the start); the result's `next_position`.
        #[arg(long, allow_hyphen_values = true)]
        after: Option<i64>,
        /// Items before this position; the result's `earlier_position`.
        #[arg(long)]
        before: Option<u64>,
    },
    Interrupt {
        thread: String,
        /// Interrupt this run, not the newest running one.
        #[arg(long)]
        run: Option<String>,
        /// Stop the thread as its Stop button does: also hold its queue, end its pull request
        /// watches and stop the tasks it delegated.
        #[arg(long)]
        stop: bool,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Generate a better title from the thread's messages.
    Retitle { thread: String },
    /// Pin, unpin, settle, unsettle, snooze, wake or mark a thread unread in the sidebar.
    Shelve {
        thread: String,
        /// pin, unpin, settle, unsettle, snooze, wake, archive, unarchive or mark_unread
        action: String,
        /// With snooze (needed): wake at this Unix time in ms.
        #[arg(long)]
        until: Option<i64>,
    },
    /// Put a thread in a group, across projects (Settings, Labs, Thread groups must be on).
    Group {
        thread: String,
        /// The group's id as `thread list` shows it, to join a group; a new group when absent.
        #[arg(long)]
        id: Option<String>,
        /// The group's name.
        #[arg(long)]
        name: String,
        /// A Lucide icon name, e.g. rocket.
        #[arg(long, requires = "color")]
        icon: Option<String>,
        /// The icon's color, e.g. blue.
        #[arg(long, requires = "icon")]
        color: Option<String>,
    },
    /// Take a thread out of its group.
    Ungroup { thread: String },
    /// Start a new thread from a turn of this one (default: its latest completed turn).
    Fork {
        thread: String,
        turn: Option<String>,
        #[arg(long, default_value = "")]
        title: String,
    },
    /// Hand what a fork or side chat did since it branched to the thread it came from; the
    /// next message to that thread carries it.
    MergeBack {
        /// The fork or side chat.
        thread: String,
        /// The thread it came from.
        target: String,
        /// Merge up to this turn of the fork (default: its latest completed turn).
        #[arg(long)]
        turn: Option<String>,
    },
    /// The context transfers (forks and merge-backs) a thread takes part in.
    Transfers { thread: String },
    /// Undo a turn and every later one (files and conversation).
    Rollback {
        thread: String,
        turn: String,
        /// Leave the files as they are (T3's "Revert and keep changes").
        #[arg(long)]
        keep_changes: bool,
    },
    /// Files changed by the thread, or by one turn; or T3's git sources with --source.
    Diff {
        thread: String,
        #[arg(long)]
        turn: Option<String>,
        /// turns (default), changes, uncommitted or commit.
        #[arg(long)]
        source: Option<String>,
        /// With --source changes: the branch to compare against.
        #[arg(long)]
        base: Option<String>,
        /// With --source commit.
        #[arg(long)]
        sha: Option<String>,
        /// Hide whitespace-only edits.
        #[arg(long)]
        ignore_whitespace: bool,
        /// Include unified diffs.
        #[arg(long)]
        patch: bool,
    },
    /// Run one of the project's actions in a terminal of the thread.
    RunScript {
        thread: String,
        script: String,
        #[arg(long)]
        terminal: Option<String>,
    },
    /// The MCP servers and skills the thread gets; `--server name=on|off|settings` and
    /// `--skill name=on|off|settings` change them for this thread only.
    Tools {
        thread: String,
        #[arg(long = "server")]
        servers: Vec<String>,
        #[arg(long = "skill")]
        skills: Vec<String>,
    },
    /// The commits on the thread's branch since it left its base branch.
    Commits {
        thread: String,
        #[arg(long)]
        base: Option<String>,
    },
}

#[derive(Subcommand)]
enum RequestCmd {
    List {
        #[arg(long)]
        thread: Option<String>,
    },
    Allow {
        request: String,
        /// Let the agent remember it for the rest of the session (T3's "Always allow this session").
        #[arg(long)]
        session: bool,
    },
    Deny {
        request: String,
        #[arg(long)]
        message: Option<String>,
    },
    /// Answer an agent's questions: `--answer "Question text=Answer"`, once per question.
    Answer {
        request: String,
        #[arg(long = "answer", value_name = "QUESTION=ANSWER")]
        answers: Vec<String>,
        /// Attach a file to a question's answer, once per file (a question may be answered with
        /// files alone).
        #[arg(long = "attach", value_name = "QUESTION=PATH")]
        attach: Vec<String>,
    },
}

/// Stable exit codes (ADR-012).
mod exit {
    pub const ERROR: u8 = 1;
    pub const WAITING_ON_REQUEST: u8 = 3;
    pub const TIMEOUT: u8 = 4;
}

/// `ochre ochre://new?prompt=...`: a prompt link goes to the Ochre that is open, or starts one.
fn open_link(link: String) -> ExitCode {
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("ochre: {e}");
            return ExitCode::from(exit::ERROR);
        }
    };
    match rt.block_on(ochre::forward_link(&link)) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            let _trace = ochre::init_tracing(true);
            desktop(&rt, vec![], Some(link)).unwrap_or_else(|e| {
                eprintln!("ochre: {e:#}");
                ExitCode::from(ochre::exit_code_for(&e))
            })
        }
        Err(message) => {
            eprintln!("ochre: {message}");
            ExitCode::from(exit::ERROR)
        }
    }
}

fn main() -> ExitCode {
    if let Some(answered) = ochre::answer_ssh() {
        return answered;
    }
    #[cfg(target_os = "linux")]
    if ochre::started_as_app() {
        return ochre::app_main();
    }
    ochre_engine::compat_layer::keep_detectors_from_children();
    ochre_engine::clean_env::adopt();
    if let Some(link) = ochre::link_arg() {
        return open_link(link);
    }
    let cli = Cli::parse();
    // Only owners write the trace file; one-shot commands would interleave with the owner's.
    let owner = matches!(
        cli.command,
        None | Some(Cmd::Ui { .. }) | Some(Cmd::Serve { .. })
    );
    let _trace = ochre::init_tracing(owner);
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("ochre: {e}");
            return ExitCode::from(exit::ERROR);
        }
    };
    let result = match cli.command {
        None => desktop(&rt, vec![], None),
        Some(Cmd::Ui { args }) => desktop(&rt, args, None),
        Some(Cmd::Serve {
            port,
            network,
            tailscale_serve,
            tailscale_serve_port,
            web_dir,
            while_used,
        }) => {
            if let Some(dir) = web_dir {
                let _ = owner::WEB_DIR.set(dir);
            }
            rt.block_on(owner::serve(
                port,
                ochre_engine::reach::Patch {
                    network_access: network.then_some(true),
                    tailscale: tailscale_serve.then_some(true),
                    tailscale_port: tailscale_serve_port,
                    ..Default::default()
                },
                while_used,
            ))
            .map(|_| ExitCode::SUCCESS)
        }
        Some(Cmd::OverSsh) => {
            let ended = rt.block_on(ochre::over_ssh::run());
            if let Err(error) = &ended {
                eprintln!("ochre: {error:#}");
            }
            // Its input may still be open, and a read that waits would hold the end up.
            std::process::exit(i32::from(ended.is_err()));
        }
        Some(Cmd::Mcp { cmd: None }) => rt
            .block_on(owner::stdio_bridge())
            .map(|_| ExitCode::SUCCESS),
        Some(Cmd::Mcp {
            cmd: Some(McpCmd::Url { json }),
        }) => rt.block_on(mcp_url(json)).map(|_| ExitCode::SUCCESS),
        Some(Cmd::Trace(TraceCmd::Summary { since, limit })) => trace_summary(since, limit),
        Some(Cmd::Doctor { fix, dry_run, home }) => doctor(fix, dry_run, home),
        Some(Cmd::Triage { agent, model, home }) => triage(agent, model, home),
        Some(Cmd::Policy(cmd)) => ochre::policy_cli::run(&rt, cmd).map(|()| ExitCode::SUCCESS),
        Some(Cmd::Pair {
            scopes,
            label,
            url,
            route,
            tailscale,
        }) => rt
            .block_on(ochre::access_cli::pair(ochre::access_cli::PairArgs {
                scopes,
                label,
                url,
                route,
                tailscale,
            }))
            .map(|()| ExitCode::SUCCESS),
        Some(Cmd::Network(cmd)) => rt
            .block_on(ochre::network_cli::run(cmd))
            .map(|()| ExitCode::SUCCESS),
        Some(Cmd::Auth(cmd)) => rt
            .block_on(ochre::access_cli::auth(cmd))
            .map(|()| ExitCode::SUCCESS),
        Some(Cmd::Scheme(cmd)) => ochre::scheme::run(cmd).map(|()| ExitCode::SUCCESS),
        Some(Cmd::Service(cmd)) => ochre::service::run(cmd).map(|()| ExitCode::SUCCESS),
        Some(Cmd::ServiceLauncher { base_dir, log_file }) => rt
            .block_on(ochre::service::launcher(base_dir, log_file))
            .map(|()| ExitCode::SUCCESS),
        Some(cmd) => rt.block_on(cli_command(cmd)),
    };
    result.unwrap_or_else(|e| {
        eprintln!("ochre: {e:#}");
        ExitCode::from(ochre::exit_code_for(&e))
    })
}

/// Repairs the database directly: it must run with no owner, and never starts one.
fn doctor(fix: bool, dry_run: bool, home: Option<std::path::PathBuf>) -> anyhow::Result<ExitCode> {
    use std::io::IsTerminal;
    let home = home.unwrap_or_else(ochre_engine::paths::home);
    let options = ochre_engine::doctor::Options {
        fix,
        dry_run,
        interactive: std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
    };
    ochre_engine::doctor::run(&home, &options, &mut std::io::stdout(), |repairs| {
        let items: Vec<String> = repairs
            .iter()
            .map(|r| {
                format!(
                    "{}{}",
                    r.title,
                    if r.recommended { " (recommended)" } else { "" }
                )
            })
            .collect();
        let defaults: Vec<bool> = repairs.iter().map(|r| r.recommended).collect();
        let picked = dialoguer::MultiSelect::new()
            .with_prompt("Choose repairs to run")
            .items(&items)
            .defaults(&defaults)
            .interact_opt()
            .ok()??;
        Some(picked.into_iter().map(|i| repairs[i].id).collect())
    })?;
    Ok(ExitCode::SUCCESS)
}

/// Writes a triage session and runs an agent CLI on it. Reads files only: no owner is started.
fn triage(
    agent: Option<String>,
    model: Option<String>,
    home: Option<std::path::PathBuf>,
) -> anyhow::Result<ExitCode> {
    use std::io::IsTerminal;
    use std::process::Stdio;
    let options = ochre_engine::triage::CliOptions {
        home: home.unwrap_or_else(ochre_engine::paths::home),
        agent,
        model,
        cli_version: env!("CARGO_PKG_VERSION").to_owned(),
        launched_as: "ochre triage".to_owned(),
    };
    let tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let code = ochre_engine::triage::run_cli(
        &options,
        &ochre_engine::triage::installed_agents(),
        tty,
        &mut std::io::stdin().lock(),
        &mut std::io::stdout(),
        &mut |launch| {
            // A `.cmd` shim on Windows runs through the shell, which std handles for a full path.
            std::process::Command::new(&launch.program)
                .args(&launch.args)
                .current_dir(&launch.cwd)
                .stdin(Stdio::inherit())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .status()
                .map(|status| status.code().unwrap_or(1))
        },
        &|name| std::env::var(name).ok(),
    )?;
    Ok(ExitCode::from(u8::try_from(code).unwrap_or(1)))
}

/// Reads the trace files directly: no owner is needed or started.
/// T3's `t3 mcp url`: where outside agents on this machine reach the running server. It starts
/// nothing, so a script can tell whether Ochre is up; the bearer token stays out of it (see
/// `ochre endpoint`).
async fn mcp_url(json: bool) -> anyhow::Result<()> {
    let running = match owner::read_endpoint() {
        Some(endpoint) if owner::alive(&endpoint).await => Some(endpoint),
        _ => None,
    };
    let Some(endpoint) = running else {
        anyhow::bail!(
            "No running Ochre server uses {}. Start Ochre, then retry.",
            ochre_engine::paths::home().display()
        );
    };
    eprintln!("Only agents on this machine can reach this URL.");
    if json {
        println!("{}", json!({ "url": endpoint.url(), "connect": false }));
    } else {
        println!("{}", endpoint.url());
    }
    Ok(())
}

fn trace_summary(since_ms: Option<f64>, limit: u32) -> anyhow::Result<ExitCode> {
    use ochre_engine::trace::TraceConfig;
    let config = TraceConfig::from_env(&ochre_engine::paths::home());
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
    let (out, failures) = ochre_engine::trace_diagnostics::trace_summary(
        &config.path,
        config.max_files,
        since_ms,
        limit as usize,
        now_ms,
    )
    .map_err(|e| anyhow::anyhow!(e))?;
    for failure in failures {
        eprintln!("{failure}");
    }
    println!("{out}");
    Ok(ExitCode::SUCCESS)
}

async fn cli_command(cmd: Cmd) -> anyhow::Result<ExitCode> {
    let endpoint = owner::connect().await?;
    let call = |name: &'static str, args: Value| {
        let endpoint = endpoint.clone();
        async move {
            ochre_mcp::client::call_tool(&endpoint, name, args)
                .await
                .map_err(|e| anyhow::anyhow!(e.message))
        }
    };
    let (value, wait) = match cmd {
        Cmd::Endpoint => (
            json!({ "url": endpoint.url(), "token": endpoint.token, "pid": endpoint.pid }),
            None,
        ),
        Cmd::Open {
            thread: None, ..
        } => (call("editors_list", json!({})).await?, None),
        Cmd::Open {
            thread: Some(thread),
            path,
            editor,
            line,
            column,
            reveal,
        } => (
            call(
                "open_in_editor",
                json!({ "thread_id": thread, "path": path, "editor": editor, "line": line,
                        "column": column, "reveal": reveal }),
            )
            .await?,
            None,
        ),
        Cmd::ImportT3 { path } => (call("import_t3", json!({ "path": path })).await?, None),
        Cmd::Diagnostics(DiagnosticsCmd::Processes { json }) => {
            let snapshot = call("process_diagnostics", json!({})).await?;
            if json {
                (snapshot, None)
            } else {
                print_processes(&snapshot);
                return Ok(ExitCode::SUCCESS);
            }
        }
        Cmd::Diagnostics(DiagnosticsCmd::Signal {
            pid,
            start_time,
            signal,
        }) => {
            let result = call(
                "process_signal",
                json!({ "pid": pid, "start_time_ms": start_time, "signal": signal }),
            )
            .await?;
            let signaled = result["signaled"].as_bool().unwrap_or(false);
            println!("{}", serde_json::to_string_pretty(&result)?);
            return Ok(if signaled {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(exit::ERROR)
            });
        }
        Cmd::Usage(cmd) => {
            let args = match cmd {
                UsageCmd::Limits { refresh } => {
                    json!({ "report": "limits", "refresh": refresh })
                },
                UsageCmd::Tokens(d) => {
                    json!({ "report": "tokens", "since": d.since, "until": d.until })
                }
                UsageCmd::Cost(d) => {
                    json!({ "report": "cost", "since": d.since, "until": d.until })
                }
            };
            (call("usage_read", args).await?, None)
        }
        Cmd::Sessions(SessionsCmd::Scan { json }) => {
            let scan = call("agent_sessions_scan", json!({})).await?;
            if json {
                (scan, None)
            } else {
                print_scan(&scan);
                return Ok(ExitCode::SUCCESS);
            }
        }
        Cmd::Sessions(SessionsCmd::Import { project, root }) => (
            call(
                "agent_sessions_import",
                json!({ "project_id": project, "expected_root": root }),
            )
            .await?,
            None,
        ),
        Cmd::Provider(ProviderCmd::Status { refresh }) => (
            call("provider_status", json!({ "refresh": refresh })).await?,
            None,
        ),
        Cmd::Project(ProjectCmd::List) => (call("project_list", json!({})).await?, None),
        Cmd::Project(ProjectCmd::Scripts { project }) => (
            call("project_scripts", json!({ "project_id": project })).await?,
            None,
        ),
        Cmd::Project(ProjectCmd::SetScripts { project, scripts }) => {
            let scripts: serde_json::Value =
                serde_json::from_str(&scripts).context("scripts must be a JSON array")?;
            (
                call(
                    "project_set_scripts",
                    json!({ "project_id": project, "scripts": scripts }),
                )
                .await?,
                None,
            )
        }
        Cmd::Project(ProjectCmd::McpServers { project }) => (
            call("mcp_servers_read", json!({ "project_id": project })).await?,
            None,
        ),
        Cmd::Project(ProjectCmd::SetMcpServer {
            name,
            server,
            project,
        }) => {
            let server: serde_json::Value =
                serde_json::from_str(&server).context("server must be JSON or null")?;
            (
                call(
                    "mcp_server_update",
                    json!({ "project_id": project, "name": name, "server": server }),
                )
                .await?,
                None,
            )
        }
        Cmd::Project(ProjectCmd::Update {
            project,
            name,
            pinned,
            archived,
            icon,
            favicon_path,
            track,
            untrack,
            root,
            default_model,
            auto_pull,
            default_thread_env_mode,
        }) => {
            let mut args = json!({ "project_id": project });
            if let Some(root) = root {
                args["workspace_root"] = json!(std::path::absolute(&root)?.to_string_lossy());
            }
            if let Some(model) = default_model {
                args["default_model_selection"] = if model.is_empty() {
                    json!(null)
                } else {
                    let (provider, model) = match model.split_once(':') {
                        Some((p, m)) => (p.to_owned(), Some(m.to_owned())),
                        None => (model, None),
                    };
                    json!({ "provider": provider, "model": model })
                };
            }
            if let Some(v) = auto_pull {
                args["auto_pull"] = json!(v);
            }
            if let Some(v) = default_thread_env_mode {
                args["default_thread_env_mode"] = if v.is_empty() { json!(null) } else { json!(v) };
            }
            if !track.is_empty() {
                args["track_folders"] = tracked_folders(&track)?;
            }
            if !untrack.is_empty() {
                let absolute: Vec<_> = untrack
                    .iter()
                    .map(|f| std::path::absolute(f).map(|p| p.to_string_lossy().into_owned()))
                    .collect::<Result<_, _>>()?;
                args["untrack_folders"] = json!(absolute);
            }
            if let Some(name) = name {
                args["name"] = json!(name);
            }
            if let Some(pinned) = pinned {
                args["pinned"] = json!(pinned);
            }
            if let Some(archived) = archived {
                args["archived"] = json!(archived);
            }
            if let Some(icon) = icon {
                args["icon"] = serde_json::from_str(&icon).context("icon must be JSON")?;
            }
            if let Some(path) = favicon_path {
                args["favicon_path"] = if path.is_empty() { json!(null) } else { json!(path) };
            }
            (call("project_update", args).await?, None)
        }
        Cmd::Project(ProjectCmd::Create { root, name, track }) => {
            let root = std::path::absolute(&root).with_context(|| root.clone())?;
            (
                call(
                    "project_create",
                    json!({
                        "title": if name.is_empty() {
                            root.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
                        } else {
                            name
                        },
                        "workspace_root": root,
                        "tracked_folders": tracked_folders(&track)?,
                    }),
                )
                .await?,
                None,
            )
        }
        Cmd::Thread(ThreadCmd::List {
            project,
            archived,
            title,
            limit,
            cursor,
        }) => (
            call(
                "thread_list",
                json!({ "project_id": project, "include_archived": archived, "title_contains": title, "limit": limit, "cursor": cursor }),
            )
            .await?,
            None,
        ),
        Cmd::Thread(ThreadCmd::Search {
            query,
            project,
            limit,
        }) => (
            call(
                "thread_search",
                json!({ "query": query, "project_id": project, "limit": limit }),
            )
            .await?,
            None,
        ),
        Cmd::Thread(ThreadCmd::Configure {
            thread,
            provider,
            instance,
            model,
            options,
        }) => {
            let mut selection = json!({ "model": model });
            if let Some(provider) = provider {
                selection["provider"] = json!(provider);
            }
            if let Some(instance) = instance {
                selection["provider_instance"] = json!(instance);
            }
            let mut args = json!({ "thread_id": thread });
            if !options.is_empty() {
                let mut map = serde_json::Map::new();
                for o in &options {
                    let (k, v) = o.split_once('=').context("use --option name=value")?;
                    map.insert(k.to_owned(), json!(v));
                }
                selection["options"] = serde_json::Value::Object(map);
            }
            if !selection["model"].is_null()
                || !selection["provider"].is_null()
                || !selection["options"].is_null()
            {
                args["model_selection"] = selection;
            }
            (call("thread_configure", args).await?, None)
        }
        Cmd::Thread(ThreadCmd::Worktree { thread }) => (
            call("worktree_status", json!({ "thread_id": thread })).await?,
            None,
        ),
        Cmd::Thread(ThreadCmd::Queue {
            thread,
            read,
            cancel,
            send_now,
        }) => {
            let (action, id) = match (read, cancel, send_now) {
                (Some(id), _, _) => ("read", Some(id)),
                (_, Some(id), _) => ("cancel", Some(id)),
                (_, _, Some(id)) => ("promote_to_steer", Some(id)),
                _ => ("list", None),
            };
            (
                call(
                    "queue",
                    json!({ "thread_id": thread, "action": action, "queued_run_id": id }),
                )
                .await?,
                None,
            )
        }
        Cmd::Project(ProjectCmd::Read { project }) => (
            call("project_read", json!({ "project_id": project })).await?,
            None,
        ),
        Cmd::Project(ProjectCmd::Delete { project, force }) => (
            call(
                "project_delete",
                json!({ "project_id": project, "force": force }),
            )
            .await?,
            None,
        ),
        Cmd::Project(ProjectCmd::Clone { url, into, parent }) => (
            call(
                "project_clone",
                json!({ "url": url, "destination_path": into, "parent": parent }),
            )
            .await?,
            None,
        ),
        Cmd::Environment => (call("environment_read", json!({})).await?, None),
        Cmd::Preferences {
            default_thread_env_mode,
            start_from_origin,
            provider_update_checks,
            background_profile,
            writing_style,
            writing_instructions,
        } => {
            let mut args = json!({
                "default_thread_env_mode": default_thread_env_mode,
                "new_worktrees_start_from_origin": start_from_origin,
                "enable_provider_update_checks": provider_update_checks,
            });
            if let Some(profile) = background_profile {
                args["background_activity"] = json!({ "profile": profile });
            }
            if writing_style.is_some() || writing_instructions.is_some() {
                args["source_control_writing_style"] =
                    json!({ "mode": writing_style, "custom_instructions": writing_instructions });
            }
            (call("environment_preferences_update", args).await?, None)
        }
        Cmd::Theme(ThemeCmd::Show) => (call("theme_read", json!({})).await?, None),
        Cmd::Theme(ThemeCmd::Clear) => (
            call("theme_set", json!({ "theme_id": "default" })).await?,
            None,
        ),
        Cmd::Theme(ThemeCmd::Set { theme, id }) => {
            // As T3: a path ends in .json, holds a separator, or starts with ~.
            let is_path = theme.ends_with(".json")
                || theme.contains(['/', '\\'])
                || theme.starts_with('~');
            let args = if is_path {
                let path = ochre_engine::paths::expand_home(&theme);
                let text = std::fs::read_to_string(&path)
                    .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
                let parsed = ochre_wire::themes::vscode::parse_import(&text)
                    .map_err(|e| anyhow::anyhow!(e))?;
                let id = id.unwrap_or_else(|| {
                    path.file_stem()
                        .map(|s| ochre_wire::themes::id_from_name(&s.to_string_lossy()))
                        .unwrap_or(parsed.id.clone())
                });
                json!({ "theme_id": id, "theme": ochre_wire::themes::to_file(&parsed) })
            } else {
                json!({ "theme_id": theme })
            };
            (call("theme_set", args).await?, None)
        }
        Cmd::Issue(cmd) => {
            let v = match cmd {
                IssueCmd::List {
                    project,
                    state,
                    query,
                    limit,
                    cursors,
                } => {
                    let mut args = json!({
                        "project_id": project, "state": state, "query": query, "limit": limit,
                    });
                    if !cursors.is_empty() {
                        let mut map = serde_json::Map::new();
                        for c in cursors {
                            let (k, v) = c
                                .split_once('=')
                                .ok_or_else(|| anyhow::anyhow!("--cursor takes `key=cursor`"))?;
                            map.insert(k.to_owned(), json!(v));
                        }
                        args["cursors"] = serde_json::Value::Object(map);
                    }
                    call("list_issues", args).await?
                }
                IssueCmd::Read { target } => call("read_issue", target.args()).await?,
                IssueCmd::Create {
                    title,
                    project,
                    scope,
                    body,
                    labels,
                    assignees,
                } => {
                    let mut args = json!({
                        "project_id": project, "scope": scope, "title": title, "body": body,
                    });
                    if !labels.is_empty() {
                        args["labels"] = json!(labels);
                    }
                    if !assignees.is_empty() {
                        args["assignees"] = json!(assignees);
                    }
                    call("create_issue", args).await?
                }
                IssueCmd::Comment {
                    body,
                    target,
                    public,
                } => {
                    let mut args = target.args();
                    args["body"] = json!(body);
                    if public {
                        args["audience"] = json!("public");
                    }
                    call("comment_on_issue", args).await?
                }
                IssueCmd::State { state, target } => {
                    let mut args = target.args();
                    args["state"] = json!(state);
                    call("set_issue_state", args).await?
                }
                IssueCmd::Link { thread, target } => {
                    let mut args = target.args();
                    args["thread_id"] = json!(thread);
                    call("link_issue", args).await?
                }
                IssueCmd::Unlink { thread, target } => {
                    let mut args = target.args();
                    args["thread_id"] = json!(thread);
                    call("unlink_issue", args).await?
                }
                IssueCmd::Linked { thread } => {
                    call("list_thread_issues", json!({ "thread_id": thread })).await?
                }
            };
            (v, None)
        }
        Cmd::Pr(cmd) => {
            let v = match cmd {
                PrCmd::List { thread } => {
                    call("list_thread_pull_requests", json!({ "thread_id": thread })).await?
                }
                PrCmd::Link { thread, url } => {
                    call("link_pull_request", json!({ "thread_id": thread, "url": url })).await?
                }
                PrCmd::Unlink { thread, url } => {
                    call("unlink_pull_request", json!({ "thread_id": thread, "url": url })).await?
                }
                PrCmd::Watch {
                    thread,
                    url,
                    until_merged,
                } => {
                    let mut args = json!({ "thread_id": thread, "url": url });
                    if until_merged {
                        args["until"] = json!("merged");
                    }
                    call("watch_pull_request", args).await?
                }
                PrCmd::Unwatch { thread, url } => {
                    call("unwatch_pull_request", json!({ "thread_id": thread, "url": url })).await?
                }
                PrCmd::Browse {
                    thread,
                    project,
                    state,
                    involvement,
                    query,
                    limit,
                    cursor,
                } => {
                    call(
                        "pull_request_list",
                        json!({
                            "thread_id": thread, "project_id": project, "state": state,
                            "involvement": involvement, "query": query, "limit": limit,
                            "cursor": cursor,
                        }),
                    )
                    .await?
                }
                PrCmd::Read {
                    target,
                    include,
                    include_resolved,
                    cursor,
                } => {
                    let mut args = target.args();
                    if !include.is_empty() {
                        args["include"] = json!(include);
                    }
                    if include_resolved {
                        args["include_resolved"] = json!(true);
                    }
                    if let Some(cursor) = cursor {
                        args["cursor"] = json!(cursor);
                    }
                    call("pull_request_read", args).await?
                }
                PrCmd::Create {
                    thread,
                    title,
                    body,
                    base,
                    draft,
                    labels,
                } => {
                    let mut args = json!({
                        "thread_id": thread, "title": title, "body": body, "draft": draft,
                    });
                    if let Some(base) = base {
                        args["base"] = json!(base);
                    }
                    if !labels.is_empty() {
                        args["labels"] = json!(labels);
                    }
                    call("pull_request_create", args).await?
                }
                PrCmd::Update {
                    target,
                    title,
                    body,
                    ready,
                    draft,
                    state,
                    add_labels,
                    remove_labels,
                    request_reviewers,
                } => {
                    let mut args = target.args();
                    for (key, value) in [("title", title), ("body", body), ("state", state)] {
                        if let Some(value) = value {
                            args[key] = json!(value);
                        }
                    }
                    if ready || draft {
                        args["ready"] = json!(ready);
                    }
                    for (key, list) in [
                        ("add_labels", add_labels),
                        ("remove_labels", remove_labels),
                        ("request_reviewers", request_reviewers),
                    ] {
                        if !list.is_empty() {
                            args[key] = json!(list);
                        }
                    }
                    call("pull_request_update", args).await?
                }
                PrCmd::Respond {
                    target,
                    review_thread,
                    body,
                    resolve,
                    unresolve,
                } => {
                    let mut args = target.args();
                    if let Some(id) = review_thread {
                        args["review_thread_id"] = json!(id);
                    }
                    if let Some(body) = body {
                        args["body"] = json!(body);
                    }
                    if resolve || unresolve {
                        args["resolved"] = json!(resolve);
                    }
                    call("pull_request_respond", args).await?
                }
                PrCmd::Review {
                    verdict,
                    target,
                    head,
                    body,
                    comments,
                    side,
                } => {
                    let mut args = target.args();
                    args["verdict"] = json!(verdict);
                    if let Some(head) = head {
                        args["expected_head_sha"] = json!(head);
                    }
                    if let Some(body) = body {
                        args["body"] = json!(body);
                    }
                    if !comments.is_empty() {
                        let list = comments
                            .iter()
                            .map(|c| line_comment(c, side.as_deref()))
                            .collect::<anyhow::Result<Vec<_>>>()?;
                        args["comments"] = json!(list);
                    }
                    call("pull_request_review", args).await?
                }
                PrCmd::Merge {
                    target,
                    head,
                    method,
                    auto,
                    stack,
                } => {
                    let mut args = target.args();
                    args["expected_head_sha"] = json!(head);
                    if let Some(method) = method {
                        args["method"] = json!(method);
                    }
                    if auto {
                        args["auto"] = json!(true);
                    }
                    if stack {
                        args["stack"] = json!(true);
                    }
                    call("pull_request_merge", args).await?
                }
                PrCmd::Logs {
                    target,
                    check,
                    tail_lines,
                } => {
                    let mut args = target.args();
                    if let Some(check) = check {
                        args["check"] = json!(check);
                    }
                    if let Some(n) = tail_lines {
                        args["tail_lines"] = json!(n);
                    }
                    call("ci_logs", args).await?
                }
                PrCmd::Rerun { target, check } => {
                    let mut args = target.args();
                    if let Some(check) = check {
                        args["check"] = json!(check);
                    }
                    call("ci_rerun", args).await?
                }
                PrCmd::Guide { target } => call("read_pull_request_guide", target.args()).await?,
                PrCmd::GuideWrite { target } => {
                    let mut args = target.args();
                    let one: serde_json::Map<String, Value> = ["url", "repository", "number", "host"]
                        .into_iter()
                        .filter_map(|k| args.get(k).map(|v| (k.to_owned(), v.clone())))
                        .collect();
                    args["pull_requests"] = json!([one]);
                    call("write_pull_request_guides", args).await?
                }
            };
            (v, None)
        }
        Cmd::Workflow(cmd) => {
            let json_arg = |text: &str, what: &str| -> anyhow::Result<Value> {
                serde_json::from_str(text).map_err(|_| anyhow::anyhow!("{what} is not valid JSON."))
            };
            let run_line = |r: &Value| {
                format!(
                    "{}  {:<9}  {}  {}  {}",
                    r["id"].as_str().unwrap_or(""),
                    r["status"].as_str().unwrap_or(""),
                    r["workflow"].as_str().unwrap_or(""),
                    r["title"].as_str().unwrap_or(""),
                    r["detail"].as_str().unwrap_or("")
                )
                .trim_end()
                .to_owned()
            };
            let print_run = |v: &Value| {
                println!("{}", run_line(&v["run"]));
                for st in v["steps"].as_array().into_iter().flatten() {
                    let tries = st["attempts"].as_i64().unwrap_or(0);
                    println!(
                        "  {:<9}  {:<5}  {}{}{}",
                        st["status"].as_str().unwrap_or(""),
                        st["kind"].as_str().unwrap_or(""),
                        st["name"].as_str().unwrap_or(""),
                        if tries > 1 { format!("  ({tries} tries)") } else { String::new() },
                        st["detail"].as_str().map(|d| format!("  {d}")).unwrap_or_default()
                    );
                }
                if !v["run"]["result"].is_null() {
                    println!("{}", v["run"]["result"]);
                }
            };
            match cmd {
                WorkflowCmd::Start { workflow, input, key, json: as_json } => {
                    if key.trim().is_empty() {
                        anyhow::bail!("--key cannot be blank.");
                    }
                    let v = call(
                        "workflow",
                        json!({ "action": "start", "workflow": workflow, "input": json_arg(&input, "--input")?, "idempotencyKey": key }),
                    )
                    .await?;
                    if as_json {
                        (v, None)
                    } else {
                        print_run(&v);
                        return Ok(ExitCode::SUCCESS);
                    }
                }
                WorkflowCmd::List { status, tag, subject, limit, before, json: as_json } => {
                    let v = call("workflow", json!({ "action": "list", "status": status, "tag": tag, "subject": subject, "limit": limit, "before": before })).await?;
                    if v["more"] == true
                        && let Some(last) = v["runs"].as_array().and_then(|r| r.last()).and_then(|r| r["id"].as_str())
                    {
                        eprintln!("More runs follow: pass --before {last} for the next page.");
                    }
                    if as_json {
                        (v["runs"].clone(), None)
                    } else {
                        for r in v["runs"].as_array().into_iter().flatten() {
                            println!("{}", run_line(r));
                        }
                        return Ok(ExitCode::SUCCESS);
                    }
                }
                WorkflowCmd::Show { run, json: as_json } => {
                    let v = call("workflow", json!({ "action": "read", "runId": run })).await?;
                    if as_json {
                        (v, None)
                    } else {
                        print_run(&v);
                        return Ok(ExitCode::SUCCESS);
                    }
                }
                WorkflowCmd::Resume { run } => (call("workflow", json!({ "action": "resume", "runId": run })).await?, None),
                WorkflowCmd::Cancel { run, reason } => {
                    (call("workflow", json!({ "action": "cancel", "runId": run, "reason": reason })).await?, None)
                }
                WorkflowCmd::Questions { kind, json: as_json } => {
                    let v = call("workflow", json!({ "action": "questions", "kind": kind })).await?;
                    if as_json {
                        (v["questions"].clone(), None)
                    } else {
                        for q in v["questions"].as_array().into_iter().flatten() {
                            println!(
                                "{}  {}  {}  [{}]",
                                q["runId"].as_str().unwrap_or(""),
                                q["name"].as_str().unwrap_or(""),
                                q["title"].as_str().unwrap_or(""),
                                q["choices"].as_array().map(|c| c.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default()
                            );
                        }
                        return Ok(ExitCode::SUCCESS);
                    }
                }
                WorkflowCmd::Signal { value, run, wait, workflow, channel, id } => (
                    call(
                        "workflow",
                        json!({ "action": "signal", "value": json_arg(&value, "The value")?, "runId": run, "wait": wait, "workflow": workflow, "channel": channel, "signalId": id }),
                    )
                    .await?,
                    None,
                ),
                WorkflowCmd::Withdraw { run, wait, reason } => (
                    call("workflow", json!({ "action": "withdraw", "runId": run, "wait": wait, "reason": reason })).await?,
                    None,
                ),
                WorkflowCmd::Hooks { json: as_json } => {
                    let v = call("workflow", json!({ "action": "hooks" })).await?;
                    if as_json {
                        (v["hooks"].clone(), None)
                    } else {
                        for h in v["hooks"].as_array().into_iter().flatten() {
                            println!(
                                "{}  {}  {}",
                                h["workflow"].as_str().unwrap_or(""),
                                h["name"].as_str().unwrap_or(""),
                                h["path"].as_str().unwrap_or("")
                            );
                        }
                        return Ok(ExitCode::SUCCESS);
                    }
                }
                WorkflowCmd::Store(WorkflowStoreCmd::List { prefix }) => {
                    (call("workflow", json!({ "action": "store", "key": prefix })).await?, None)
                }
                WorkflowCmd::Store(WorkflowStoreCmd::Set { key, value }) => (
                    call("workflow", json!({ "action": "store_set", "key": key, "value": json_arg(&value, "The value")? })).await?,
                    None,
                ),
                WorkflowCmd::Store(WorkflowStoreCmd::Delete { key }) => {
                    (call("workflow", json!({ "action": "store_delete", "key": key })).await?, None)
                }
            }
        }
        Cmd::Schedule(cmd) => {
            let v = match cmd {
                ScheduleCmd::List { project } => {
                    call("list_scheduled_tasks", json!({ "project_id": project })).await?
                }
                ScheduleCmd::Add {
                    prompt,
                    project,
                    title,
                    every_minutes,
                    at,
                    days,
                    once,
                    webhook,
                } => {
                    let schedule = match (every_minutes, at, once, webhook) {
                        (Some(m), None, None, false) => json!({ "type": "interval", "every_ms": m * 60_000 }),
                        (None, Some(at), None, false) => json!({ "type": "fixed_time", "time_of_day": at, "weekdays": days }),
                        (None, None, Some(once), false) => json!({ "type": "once", "run_at": once }),
                        (None, None, None, true) => json!({ "type": "webhook" }),
                        _ => anyhow::bail!("give one of --every-minutes, --at, --once or --webhook"),
                    };
                    call(
                        "schedule_task",
                        json!({ "project_id": project, "prompt": prompt, "title": title, "schedule": schedule }),
                    )
                    .await?
                }
                ScheduleCmd::Run { task } => {
                    call("run_scheduled_task_now", json!({ "task_id": task })).await?
                }
                ScheduleCmd::Pause { task } => {
                    call("schedule_task", json!({ "scheduled_task_id": task, "enabled": false })).await?
                }
                ScheduleCmd::Resume { task } => {
                    call("schedule_task", json!({ "scheduled_task_id": task, "enabled": true })).await?
                }
                ScheduleCmd::Delete { task } => {
                    call("delete_scheduled_task", json!({ "scheduled_task_id": task })).await?
                }
                ScheduleCmd::Deliveries { task } => {
                    call("scheduled_task_deliveries", json!({ "scheduled_task_id": task })).await?
                }
            };
            (v, None)
        }
        Cmd::Thread(ThreadCmd::Launch {
            project,
            scratch,
            prompt,
            title,
            provider,
            instance,
            model,
            permission_mode,
            worktree,
            base,
            branch,
            start_from_origin,
            worktree_path,
            repository,
            wait,
            timeout,
        }) => {
            let repositories = (!repository.is_empty()).then(|| {
                repository
                    .iter()
                    .map(|r| {
                        std::path::absolute(r)
                            .map_or_else(|_| r.clone(), |p| p.to_string_lossy().into_owned())
                    })
                    .collect::<Vec<_>>()
            });
            let strategy = if worktree_path.is_some() {
                json!({ "type": "existing_worktree", "worktree_path": worktree_path })
            } else if worktree {
                json!({ "type": "worktree", "base_ref": base, "branch": branch,
                        "start_from_origin": start_from_origin, "repositories": repositories })
            } else {
                json!(null)
            };
            // A thread is named: the given title, else its first message names it.
            let (title, generate) = match (title, prompt.as_deref()) {
                (Some(t), _) => (t, false),
                (None, Some(p)) => (p.lines().next().unwrap_or("").chars().take(80).collect(), true),
                (None, None) => ("New thread".to_owned(), false),
            };
            let (runtime_mode, interaction_mode) = match permission_mode.as_deref() {
                Some("plan") => (None, Some("plan")),
                other => (other, None),
            };
            let v = call(
                "thread_launch",
                json!({ "project_id": project, "scratch": scratch.then_some(true), "message": prompt, "title": title,
                        "generate_title": generate.then_some(true),
                        "model_selection": { "provider": provider, "provider_instance": instance, "model": model },
                        "runtime_mode": runtime_mode, "interaction_mode": interaction_mode,
                        "workspace_strategy": strategy }),
            )
            .await?;
            let wait = (wait && prompt.is_some()).then(|| (v["thread_id"].clone(), timeout));
            (v, wait)
        }
        Cmd::Thread(ThreadCmd::Send {
            thread,
            text,
            attach,
            mode,
            steer,
            fresh,
            output_schema,
            wait,
            timeout,
        }) => {
            let output_schema = match output_schema {
                None => Value::Null,
                Some(s) => {
                    let text = match s.strip_prefix('@') {
                        Some(file) => std::fs::read_to_string(file)
                            .map_err(|e| anyhow::anyhow!("{file}: {e}"))?,
                        None => s,
                    };
                    serde_json::from_str(&text)
                        .map_err(|e| anyhow::anyhow!("--output-schema is not JSON: {e}"))?
                }
            };
            let v = call(
                "thread_send",
                json!({
                    "thread_id": thread,
                    "message": text,
                    "mode": if steer { "steer" } else { mode.as_str() },
                    "fresh_context": fresh,
                    "output_schema": output_schema,
                    "attachments": attach.iter().map(|p| json!({ "path": p })).collect::<Vec<_>>(),
                }),
            )
            .await?;
            (v, wait.then(|| (json!(thread), timeout)))
        }
        Cmd::Thread(ThreadCmd::Wait { thread, timeout }) => {
            (json!({}), Some((json!(thread), timeout)))
        }
        Cmd::Thread(ThreadCmd::Read {
            thread,
            limit,
            view,
            after,
            before,
        }) => (
            call(
                "thread_read",
                json!({ "thread_id": thread, "limit": limit, "view": view, "after_position": after, "before_position": before }),
            )
            .await?,
            None,
        ),
        Cmd::Thread(ThreadCmd::Interrupt {
            thread,
            run,
            stop,
            reason,
        }) => (
            call(
                "thread_interrupt",
                json!({ "thread_id": thread, "run_id": run, "stop": stop.then_some(true), "reason": reason }),
            )
            .await?,
            None,
        ),
        Cmd::Thread(ThreadCmd::Shelve {
            thread,
            action,
            until,
        }) => {
            let action = if action == "wake" { "unsnooze".to_owned() } else { action };
            let snoozed_until = until.map(ochre_engine::milestones::iso);
            (
                call(
                    "thread_shelve",
                    json!({ "thread_id": thread, "action": action, "snoozed_until": snoozed_until }),
                )
                .await?,
                None,
            )
        }
        Cmd::Thread(ThreadCmd::Group {
            thread,
            id,
            name,
            icon,
            color,
        }) => {
            let mut group = json!({
                "id": id.unwrap_or_else(|| ochre_core::ThreadGroup::new(&name).id),
                "name": name,
            });
            if let Some(icon) = icon {
                group["icon"] = json!({ "kind": "lucide", "name": icon, "color": color });
            }
            (
                call(
                    "thread_group",
                    json!({ "action": "group", "thread_id": thread, "group": group }),
                )
                .await?,
                None,
            )
        }
        Cmd::Thread(ThreadCmd::Ungroup { thread }) => (
            call(
                "thread_group",
                json!({ "action": "ungroup", "thread_id": thread }),
            )
            .await?,
            None,
        ),
        Cmd::Thread(ThreadCmd::Retitle { thread }) => (
            call("thread_regenerate_title", json!({ "thread_id": thread })).await?,
            None,
        ),
        Cmd::Thread(ThreadCmd::Fork {
            thread,
            turn,
            title,
        }) => (
            call(
                "thread_fork",
                json!({ "action": "fork", "thread_id": thread, "turn_id": turn, "title": title }),
            )
            .await?,
            None,
        ),
        Cmd::Thread(ThreadCmd::MergeBack {
            thread,
            target,
            turn,
        }) => (
            call(
                "thread_fork",
                json!({
                    "action": "merge_back",
                    "thread_id": thread,
                    "target_thread_id": target,
                    "turn_id": turn,
                }),
            )
            .await?,
            None,
        ),
        Cmd::Thread(ThreadCmd::Transfers { thread }) => (
            call(
                "thread_fork",
                json!({ "action": "status", "thread_id": thread }),
            )
            .await?,
            None,
        ),
        Cmd::Thread(ThreadCmd::Rollback {
            thread,
            turn,
            keep_changes,
        }) => (
            call(
                "thread_rollback",
                json!({ "thread_id": thread, "turn_id": turn, "restore_files": !keep_changes }),
            )
            .await?,
            None,
        ),
        Cmd::Thread(ThreadCmd::Diff {
            thread,
            turn,
            source,
            base,
            sha,
            ignore_whitespace,
            patch,
        }) => (
            call(
                "thread_diff",
                json!({ "thread_id": thread, "turn_id": turn, "source": source, "base": base,
                        "sha": sha, "ignore_whitespace": ignore_whitespace, "patch": patch }),
            )
            .await?,
            None,
        ),
        Cmd::Thread(ThreadCmd::RunScript {
            thread,
            script,
            terminal,
        }) => (
            call(
                "thread_run_script",
                json!({ "thread_id": thread, "script_id": script, "terminal_id": terminal }),
            )
            .await?,
            None,
        ),
        Cmd::Thread(ThreadCmd::Tools {
            thread,
            servers,
            skills,
        }) => {
            if servers.is_empty() && skills.is_empty() {
                (call("thread_tools", json!({ "thread_id": thread })).await?, None)
            } else {
                let switches = |items: &[String]| -> anyhow::Result<serde_json::Value> {
                    let mut map = serde_json::Map::new();
                    for item in items {
                        let (name, value) = item
                            .split_once('=')
                            .context("use name=on, name=off or name=settings")?;
                        let v = match value {
                            "on" => json!(true),
                            "off" => json!(false),
                            "settings" => serde_json::Value::Null,
                            _ => anyhow::bail!("use name=on, name=off or name=settings"),
                        };
                        map.insert(name.to_owned(), v);
                    }
                    Ok(serde_json::Value::Object(map))
                };
                (
                    call(
                        "thread_set_tools",
                        json!({
                            "thread_id": thread,
                            "mcp_servers": switches(&servers)?,
                            "skills": switches(&skills)?,
                        }),
                    )
                    .await?,
                    None,
                )
            }
        }
        Cmd::Thread(ThreadCmd::Commits { thread, base }) => (
            call("git_commits", json!({ "thread_id": thread, "base": base })).await?,
            None,
        ),
        Cmd::Git(GitCmd::Refs {
            project,
            thread,
            worktree_path,
            repository,
        }) => (
            call(
                "git_refs",
                json!({ "project_id": project, "thread_id": thread, "worktree_path": worktree_path, "repository": repository }),
            )
            .await?,
            None,
        ),
        Cmd::Git(GitCmd::Switch {
            project,
            name,
            thread,
            create,
            repository,
        }) => (
            call(
                "git_switch_ref",
                json!({ "project_id": project, "thread_id": thread, "ref": name, "create": create, "repository": repository }),
            )
            .await?,
            None,
        ),
        Cmd::Git(GitCmd::Status { thread, project, repository }) => (
            call("git_status", json!({ "thread_id": thread, "project_id": project, "repository": repository })).await?,
            None,
        ),
        Cmd::Git(GitCmd::Action {
            action,
            thread,
            project,
            message,
            files,
            feature_branch,
            repository,
        }) => (
            call(
                "git_run_action",
                json!({
                    "thread_id": thread,
                    "project_id": project,
                    "action": action.replace('-', "_"),
                    "commit_message": message,
                    "files": (!files.is_empty()).then_some(files),
                    "feature_branch": feature_branch,
                    "repository": repository,
                }),
            )
            .await?,
            None,
        ),
        Cmd::Git(GitCmd::Pull { thread, project, repository }) => (
            call("git_pull", json!({ "thread_id": thread, "project_id": project, "repository": repository })).await?,
            None,
        ),
        Cmd::Git(GitCmd::Init { project }) => (
            call("git_init", json!({ "project_id": project })).await?,
            None,
        ),
        Cmd::Git(GitCmd::Publish {
            project,
            repository,
            public,
            remote,
            https,
            folder,
        }) => (
            call(
                "git_publish",
                json!({
                    "project_id": project,
                    "repository": repository,
                    "visibility": if public { "public" } else { "private" },
                    "remote": remote,
                    "folder": folder,
                    "protocol": if https { "https" } else { "ssh" },
                }),
            )
            .await?,
            None,
        ),
        Cmd::Request(RequestCmd::List { thread }) => (
            call("request_list", json!({ "thread_id": thread })).await?,
            None,
        ),
        Cmd::Request(RequestCmd::Allow { request, session }) => (
            call(
                "request_respond",
                json!({
                    "request_id": request,
                    "decision": if session { "allow_session" } else { "allow" },
                }),
            )
            .await?,
            None,
        ),
        Cmd::Request(RequestCmd::Answer {
            request,
            answers,
            attach,
        }) => {
            if answers.is_empty() && attach.is_empty() {
                anyhow::bail!("give --answer QUESTION=ANSWER or --attach QUESTION=PATH");
            }
            let mut map = serde_json::Map::new();
            for pair in answers {
                let (q, a) = pair.split_once('=').ok_or_else(|| {
                    anyhow::anyhow!("--answer takes QUESTION=ANSWER, got {pair:?}")
                })?;
                map.insert(q.trim().to_owned(), Value::String(a.trim().to_owned()));
            }
            let mut files = serde_json::Map::<String, Value>::new();
            for pair in attach {
                let (q, path) = pair.split_once('=').ok_or_else(|| {
                    anyhow::anyhow!("--attach takes QUESTION=PATH, got {pair:?}")
                })?;
                let path = std::fs::canonicalize(path.trim())
                    .map_err(|e| anyhow::anyhow!("{}: {e}", path.trim()))?;
                let entry = files
                    .entry(q.trim().to_owned())
                    .or_insert_with(|| json!([]));
                if let Some(list) = entry.as_array_mut() {
                    list.push(json!({ "path": path.display().to_string() }));
                }
            }
            (
                call(
                    "request_respond",
                    json!({
                        "request_id": request,
                        "decision": "answer",
                        "answers": map,
                        "attachments": files,
                    }),
                )
                .await?,
                None,
            )
        }
        Cmd::Request(RequestCmd::Deny { request, message }) => (
            call(
                "request_respond",
                json!({ "request_id": request, "decision": "deny", "message": message }),
            )
            .await?,
            None,
        ),
        Cmd::Serve { .. }
        | Cmd::Mcp { .. }
        | Cmd::Ui { .. }
        | Cmd::Trace(_)
        | Cmd::Doctor { .. }
        | Cmd::Triage { .. }
        | Cmd::Policy(_)
        | Cmd::Pair { .. }
        | Cmd::Network(_)
        | Cmd::Auth(_)
        | Cmd::Scheme(_)
        | Cmd::Service(_)
        | Cmd::ServiceLauncher { .. }
        | Cmd::OverSsh => {
            unreachable!("handled in main")
        }
    };
    let Some((thread, timeout)) = wait else {
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(ExitCode::SUCCESS);
    };
    // Waits longer than one tool call allows are made of several calls.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f64(timeout);
    loop {
        let left = deadline
            .saturating_duration_since(std::time::Instant::now())
            .as_secs_f64();
        let mut w = call(
            "thread_wait",
            json!({ "thread_id": thread, "timeout_ms": (left.min(45.0) * 1000.0).max(1.0) }),
        )
        .await?;
        let activity = w["activity"].as_str().unwrap_or_default().to_owned();
        if activity == "running" && left > 0.0 {
            continue;
        }
        if let (Some(obj), Some(extra)) = (w.as_object_mut(), value.as_object()) {
            // The run's status is the one waited for, not the one it started with.
            for (k, v) in extra.iter().filter(|(k, _)| *k != "status") {
                obj.insert(k.clone(), v.clone());
            }
        }
        println!("{}", serde_json::to_string_pretty(&w)?);
        return Ok(match activity.as_str() {
            "idle" => ExitCode::SUCCESS,
            "waiting-on-request" => ExitCode::from(exit::WAITING_ON_REQUEST),
            _ => ExitCode::from(exit::TIMEOUT),
        });
    }
}

/// `ochre diagnostics processes` without `--json`: the tree, one process a line.
fn print_processes(snapshot: &Value) {
    let bytes = |v: &Value| format_size(v.as_u64().unwrap_or(0));
    println!(
        "{:<7} {:<14} {:>6} {:>10} {:>9} {:>10} {:>10}  PROCESS",
        "PID", "START TIME MS", "CPU", "MEMORY", "READ/S", "WRITE/S", "CATEGORY"
    );
    for p in snapshot["processes"].as_array().into_iter().flatten() {
        let indent = "  ".repeat(p["depth"].as_u64().unwrap_or(0).min(7) as usize);
        let rate = |key: &str| format!("{}/s", format_size(p[key].as_f64().unwrap_or(0.0) as u64));
        println!(
            "{:<7} {:<14} {:>5.1}% {:>10} {:>9} {:>10} {:>10}  {indent}{}",
            p["pid"],
            p["start_time_ms"],
            p["cpu_percent"].as_f64().unwrap_or(0.0),
            bytes(&p["resident_bytes"]),
            rate("io_read_bytes_per_second"),
            rate("io_write_bytes_per_second"),
            p["category"].as_str().unwrap_or(""),
            p["name"].as_str().unwrap_or(""),
        );
    }
    let total = &snapshot["total"];
    println!(
        "{} processes, {:.1}% CPU, {} resident",
        total["process_count"],
        total["current_cpu_percent"].as_f64().unwrap_or(0.0),
        bytes(&total["current_rss_bytes"]),
    );
    if let Some(note) = snapshot["note"].as_str() {
        println!("{note}");
    }
}

fn format_size(value: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if value < 1024 {
        return format!("{value} B");
    }
    let mut size = value as f64 / 1024.0;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    format!("{size:.1} {}", UNITS[unit])
}

/// `ochre sessions scan` without `--json`: one line per folder.
fn print_scan(scan: &Value) {
    let candidates = scan["candidates"].as_array().cloned().unwrap_or_default();
    for c in &candidates {
        let when = c["last_active_at"].as_str().unwrap_or("-");
        let count = c["thread_count"].as_u64().unwrap_or(0);
        let mark = if c["already_imported"].as_bool().unwrap_or(false) {
            "  (project)"
        } else {
            ""
        };
        println!(
            "{}  {count:>4} session{}  {}{mark}",
            when.get(..10).unwrap_or(when),
            if count == 1 { " " } else { "s" },
            c["path"].as_str().unwrap_or_default()
        );
    }
    if candidates.is_empty() {
        println!("No Claude Code or Codex sessions found.");
    }
    if scan["truncated"].as_bool().unwrap_or(false) {
        println!("(Stopped early: there are more sessions than a scan reads.)");
    }
}

/// `--track` folders as the project tools take them: absolute paths, named by their folder.
fn tracked_folders(folders: &[String]) -> anyhow::Result<serde_json::Value> {
    let mut out = Vec::new();
    for folder in folders {
        if folder.trim().is_empty() {
            anyhow::bail!("--track folder path cannot be empty.");
        }
        let path = std::path::absolute(folder).with_context(|| folder.clone())?;
        out.push(json!({ "path": path.to_string_lossy() }));
    }
    Ok(json!(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_line_comments_read_as_path_lines_and_text() {
        let one = line_comment("src/a.rs:12:Why: this?", None).expect("parses");
        assert_eq!(
            one,
            json!({ "path": "src/a.rs", "line": 12, "body": "Why: this?" })
        );
        let range = line_comment("a.rs:10-12:text", Some("old")).expect("parses");
        assert_eq!(
            range,
            json!({ "path": "a.rs", "line": 12, "start_line": 10, "side": "old", "body": "text" })
        );
        assert!(line_comment("a.rs:x:text", None).is_err());
        assert!(line_comment("a.rs", None).is_err());
    }

    #[test]
    fn a_target_names_only_what_was_given() {
        let target = PrTarget {
            thread: Some("t1".into()),
            project: None,
            url: None,
            repository: Some("o/r".into()),
            number: Some(4),
        };
        assert_eq!(
            target.args(),
            json!({ "thread_id": "t1", "repository": "o/r", "number": 4 })
        );
    }
}
