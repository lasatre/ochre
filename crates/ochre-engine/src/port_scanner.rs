//! T3's dev-server detection (`apps/server/src/preview/PortScanner.ts`): the local servers that
//! a thread's terminals and agent started, found by listing the machine's TCP listeners and
//! attributing each one to its owner.
//!
//! The scanner polls every 3 s, and only while someone retains it (the thread details Servers
//! section is on screen); [`PortScanner::seq`] moves only when the list changed, so a viewer
//! repaints only then.
//!
//! How a listener finds its owner is where Ochre differs from T3. T3 reads each listener's
//! launch environment for `T3CODE_THREAD_ID` (Linux `/proc`, macOS `ps -E`) and, on Windows,
//! matches only terminal process ids. Reading another process's environment needs process memory
//! access on Windows, which Ochre does not do (it never opens processes that are not its own
//! descendants; see `process_monitor`). So on every platform Ochre walks the listener's parent
//! chain up to a root it knows: a terminal's shell, or a provider process (`register_agent`).
//! `OCHRE_THREAD_ID` is still set on everything Ochre spawns for a thread, for the user's own
//! scripts and tools; on Linux it also tells whose a server is that outlived its parent, since
//! reading a process's own environment opens nothing there. Once a listener is attributed, the answer is kept while it keeps listening,
//! so a server that outlives its shell or agent stays attributed.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use ochre_core::ThreadId;
pub use ochre_wire::port_scanner::{AgentOwner, DiscoveredLocalServer, StopError, TerminalOwner};

/// T3's `T3CODE_PORT_DISCOVERY`: `0` turns off listener discovery; configured URLs are still
/// probed.
pub const PORT_DISCOVERY_ENV: &str = "OCHRE_PORT_DISCOVERY";
/// T3's `T3CODE_THREAD_ID`: set on every provider and terminal process Ochre starts for a thread.
pub const AGENT_THREAD_ENV: &str = "OCHRE_THREAD_ID";

/// T3's `POLL_INTERVAL`.
pub const POLL_INTERVAL: Duration = Duration::from_secs(3);
const LISTENER_TIMEOUT: Duration = Duration::from_secs(5);
const PS_MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
/// `netstat -ano` lists every connection, not just listeners.
const NETSTAT_MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
#[cfg(not(target_os = "linux"))]
const LSOF_MAX_OUTPUT_BYTES: usize = 1024 * 1024;
const WEB_PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const WEB_PROBE_CACHE_TTL: Duration = Duration::from_secs(15);
const WEB_PROBE_CONCURRENCY: usize = 16;
const STOP_GRACE: Duration = Duration::from_secs(3);
const STOP_POLL_INTERVAL: Duration = Duration::from_millis(250);
/// T3's `PREVIEW_URL_MAX_LENGTH` and `CONFIGURED_LOCAL_SERVER_URLS_MAX_ITEMS`.
pub const PREVIEW_URL_MAX_LENGTH: usize = 2_048;
pub const CONFIGURED_LOCAL_SERVER_URLS_MAX_ITEMS: usize = 32;
/// A browser an agent's tool drives listens only for DevTools, which is not a page to preview.
const DEVTOOLS_PORT_ARGUMENT: &str = "--remote-debugging-port=";
const MAX_ANCESTRY_DEPTH: usize = 64;

// ---- Owners ---------------------------------------------------------------------------------

/// Who started a process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owner {
    Terminal(TerminalOwner),
    Agent(ThreadId),
}

/// A process Ochre started for a thread: everything below it belongs to that thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Root {
    pub pid: u32,
    pub owner: Owner,
}

/// The provider processes Ochre started, by pid. Providers register where they spawn; dead pids
/// are dropped at the next scan that can see the process table.
static AGENTS: OnceLock<Mutex<HashMap<u32, ThreadId>>> = OnceLock::new();

fn agents() -> MutexGuard<'static, HashMap<u32, ThreadId>> {
    lock(AGENTS.get_or_init(Default::default))
}

/// Records a provider process of `thread_id`, so servers it starts are attributed to the thread.
pub fn register_agent(thread_id: &ThreadId, pid: u32) {
    agents().insert(pid, thread_id.clone());
}

/// The registered provider processes as roots.
pub fn agent_roots() -> Vec<Root> {
    agents()
        .iter()
        .map(|(pid, thread)| Root {
            pid: *pid,
            owner: Owner::Agent(thread.clone()),
        })
        .collect()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- Process table --------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcRow {
    pub ppid: u32,
    pub pgid: u32,
    /// 0 when unknown.
    pub start_ms: u64,
    pub name: String,
    pub command: String,
}

pub type Table = HashMap<u32, ProcRow>;

/// T3's `ps -A -o pid=,ppid=,pgid=` plus each command line: `pid ppid pgid command...`.
pub fn parse_ps_table(raw: &str) -> Table {
    fn token(s: &str) -> Option<(&str, &str)> {
        let s = s.trim_start();
        let end = s.find(char::is_whitespace).unwrap_or(s.len());
        (end > 0).then(|| (&s[..end], &s[end..]))
    }
    let mut table = Table::new();
    for line in raw.lines() {
        let Some((pid, rest)) = token(line) else {
            continue;
        };
        let Some((ppid, rest)) = token(rest) else {
            continue;
        };
        let Some((pgid, rest)) = token(rest) else {
            continue;
        };
        let (Ok(pid), Ok(ppid), Ok(pgid)) = (pid.parse(), ppid.parse(), pgid.parse()) else {
            continue;
        };
        let command = rest.trim().to_owned();
        let name = command
            .split_whitespace()
            .next()
            .and_then(|c| c.rsplit(['/', '\\']).next())
            .unwrap_or("")
            .to_owned();
        table.insert(
            pid,
            ProcRow {
                ppid,
                pgid,
                start_ms: 0,
                name,
                command,
            },
        );
    }
    table
}

/// `Get-CimInstance Win32_Process` rows, `pid|ppid|start ms|name|command line`. WMI answers from
/// the service, so no process is opened (sysinfo opens every process it reads with
/// `PROCESS_VM_READ`, which anti-cheat software flags). The job object cannot stand in: a server
/// started through Python's launcher breaks away from it.
pub fn parse_cim_table(raw: &str) -> Table {
    raw.lines()
        .filter_map(|line| {
            let mut f = line.trim_end().splitn(5, '|');
            let pid: u32 = f.next()?.trim().parse().ok()?;
            let ppid: u32 = f.next()?.trim().parse().ok()?;
            let start_ms: u64 = f.next()?.trim().parse().unwrap_or(0);
            let name = f.next()?.to_owned();
            let command = f.next().unwrap_or("").to_owned();
            Some((
                pid,
                ProcRow {
                    ppid,
                    pgid: 0,
                    start_ms,
                    name,
                    command,
                },
            ))
        })
        .collect()
}

const CIM_SCRIPT: &str = "Get-CimInstance Win32_Process -Property ProcessId,ParentProcessId,Name,CommandLine,CreationDate | ForEach-Object { $c = if ($_.CommandLine) { $_.CommandLine -replace '[\r\n|]', ' ' } else { '' }; $t = if ($_.CreationDate) { ([DateTimeOffset]$_.CreationDate).ToUnixTimeMilliseconds() } else { 0 }; '{0}|{1}|{2}|{3}|{4}' -f $_.ProcessId, $_.ParentProcessId, $t, $_.Name, $c }";

fn read_table() -> Option<Table> {
    if cfg!(windows) {
        let mut cmd = Command::new(
            windows_system32("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe"),
        );
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", CIM_SCRIPT]);
        let (code, out) = run_capture(cmd, Duration::from_secs(10), PS_MAX_OUTPUT_BYTES)?;
        return (code == Some(0)).then(|| parse_cim_table(&out));
    }
    #[cfg(target_os = "linux")]
    return Some(crate::proc_net::table());
    #[cfg(not(target_os = "linux"))]
    read_ps_table()
}

#[cfg(not(target_os = "linux"))]
fn read_ps_table() -> Option<Table> {
    let mut cmd = Command::new("ps");
    cmd.args(["-A", "-ww", "-o", "pid=,ppid=,pgid=,args="]);
    let (code, out) = run_capture(cmd, LISTENER_TIMEOUT, PS_MAX_OUTPUT_BYTES)?;
    (code == Some(0)).then(|| parse_ps_table(&out))
}

/// The root a process descends from, nearest first. A provider's own listeners are not servers
/// it started, so the CLI itself has no owner. Agents run each command in a process group of its
/// own, so a process left in the CLI's group, such as an MCP server it launched, is the CLI's too
/// (Windows has no process groups, so there it still counts as started). A parent that started after its child is a reused
/// pid, not a parent.
pub fn owner_of(pid: u32, table: &Table, roots: &[Root]) -> Option<Owner> {
    let by_pid: HashMap<u32, &Owner> = roots.iter().map(|r| (r.pid, &r.owner)).collect();
    if let Some(owner) = by_pid.get(&pid) {
        return match owner {
            Owner::Agent(_) => None,
            Owner::Terminal(_) => Some((*owner).clone()),
        };
    }
    let mut row = table.get(&pid)?;
    let group = row.pgid;
    let mut seen = HashSet::from([pid]);
    while seen.len() < MAX_ANCESTRY_DEPTH {
        let parent = row.ppid;
        if parent == 0 || !seen.insert(parent) {
            return None;
        }
        let parent_row = table.get(&parent);
        if let Some(p) = parent_row
            && p.start_ms > row.start_ms
        {
            return None;
        }
        if let Some(owner) = by_pid.get(&parent) {
            let own_group = group != 0 && parent_row.is_some_and(|p| p.pgid == group);
            if matches!(owner, Owner::Agent(_)) && own_group {
                return None;
            }
            return Some((*owner).clone());
        }
        row = parent_row?;
    }
    None
}

/// The owner of a listening process: its root, unless it is a browser an agent's tool drives,
/// which listens only for DevTools.
pub fn listener_owner(pid: u32, table: &Table, roots: &[Root]) -> Option<Owner> {
    let owner = owner_of(pid, table, roots)?;
    let devtools = table
        .get(&pid)
        .is_some_and(|r| r.command.contains(DEVTOOLS_PORT_ARGUMENT));
    (!devtools).then_some(owner)
}

fn attribute(pid: u32, table: &Table, roots: &[Root]) -> Option<Owner> {
    let owner = listener_owner(pid, table, roots);
    #[cfg(target_os = "linux")]
    let owner = owner.or_else(|| {
        let browser = table.get(&pid)?.command.contains(DEVTOOLS_PORT_ARGUMENT);
        (!browser).then(|| crate::proc_net::orphan_owner(pid, table, roots))?
    });
    owner
}

// ---- Listeners ------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listener {
    pub port: u16,
    pub pid: Option<u32>,
    /// The process name where the listing gives one (`lsof`).
    pub name: Option<String>,
}

/// T3's `LSOF_LOCAL_HOST_TOKENS`: the loopback names and the wildcards.
const LOCAL_HOST_TOKENS: [&str; 7] = [
    "localhost",
    "127.0.0.1",
    "0.0.0.0",
    "::1",
    "*",
    "[::]",
    "[::1]",
];

fn valid_port(text: &str) -> Option<u16> {
    let port: u32 = text.parse().ok()?;
    (port > 0 && port < 65536).then_some(port as u16)
}

/// T3's `parseWindowsTcpListenerLine` over `netstat -ano`: a foreign port of `:0` marks a
/// listening socket whatever the Windows language.
pub fn parse_netstat(raw: &str) -> Vec<Listener> {
    raw.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 4 || !fields[0].eq_ignore_ascii_case("TCP") {
                return None;
            }
            if !fields[2].ends_with(":0") {
                return None;
            }
            let (host, port) = fields[1].rsplit_once(':')?;
            if host.is_empty() || (!LOCAL_HOST_TOKENS.contains(&host) && host != "::") {
                return None;
            }
            let port = valid_port(port)?;
            let pid = fields.last()?.parse::<u32>().ok().filter(|p| *p > 0);
            Some(Listener {
                port,
                pid,
                name: None,
            })
        })
        .collect()
}

/// T3's `parseLsofOutput` input, `lsof -iTCP -sTCP:LISTEN -P -n -F pcn`.
pub fn parse_lsof(raw: &str) -> Vec<Listener> {
    let mut out = Vec::new();
    let (mut pid, mut name): (Option<u32>, Option<String>) = (None, None);
    for line in raw.lines() {
        let Some(tag) = line.chars().next() else {
            continue;
        };
        let value = &line[tag.len_utf8()..];
        match tag {
            'p' => {
                pid = value.parse::<u32>().ok().filter(|p| *p > 0);
                name = None;
            }
            'c' => name = Some(value.trim().to_owned()).filter(|n| !n.is_empty()),
            'n' => {
                let endpoint = value.split(' ').next().unwrap_or("").trim();
                let Some((host, port)) = endpoint.rsplit_once(':') else {
                    continue;
                };
                if !LOCAL_HOST_TOKENS.contains(&host) {
                    continue;
                }
                if let Some(port) = valid_port(port) {
                    out.push(Listener {
                        port,
                        pid,
                        name: name.clone(),
                    });
                }
            }
            _ => {}
        }
    }
    out
}

fn windows_system32(exe: &str) -> std::path::PathBuf {
    let root = std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("windir"))
        .map_or_else(|| "C:\\Windows".into(), std::path::PathBuf::from);
    root.join("System32").join(exe)
}

/// The machine's listeners, or `None` when they could not be read. As T3, one failed query on
/// Windows gives none at all: a partial list could hide another process sharing a port across
/// IPv4 and IPv6.
fn read_listeners() -> Option<Vec<Listener>> {
    if cfg!(windows) {
        let netstat = |protocol: &str| {
            let mut cmd = Command::new(windows_system32("netstat.exe"));
            cmd.args(["-ano", "-p", protocol]);
            run_capture(cmd, LISTENER_TIMEOUT, NETSTAT_MAX_OUTPUT_BYTES)
        };
        let (tcp4, tcp6) = std::thread::scope(|s| {
            let six = s.spawn(|| netstat("tcpv6"));
            (netstat("tcp"), six.join().ok().flatten())
        });
        let (tcp4, tcp6) = (tcp4?, tcp6?);
        if tcp4.0 != Some(0) || tcp6.0 != Some(0) {
            return None;
        }
        return Some(parse_netstat(&format!("{}\n{}", tcp4.1, tcp6.1)));
    }
    #[cfg(target_os = "linux")]
    return crate::proc_net::listeners();
    #[cfg(not(target_os = "linux"))]
    read_lsof()
}

#[cfg(not(target_os = "linux"))]
fn read_lsof() -> Option<Vec<Listener>> {
    let mut cmd = Command::new("lsof");
    cmd.args(["-iTCP", "-sTCP:LISTEN", "-P", "-n", "-F", "pcn"]);
    let (code, out) = run_capture(cmd, LISTENER_TIMEOUT, LSOF_MAX_OUTPUT_BYTES)?;
    (code == Some(0)).then(|| parse_lsof(&out))
}

/// Runs a command with a time and output limit: its exit code and stdout, or `None` when it
/// could not start, ran too long or printed too much.
fn run_capture(
    mut cmd: Command,
    timeout: Duration,
    max_bytes: usize,
) -> Option<(Option<i32>, String)> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console flashes from a GUI parent.
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout
            .by_ref()
            .take(max_bytes as u64 + 1)
            .read_to_end(&mut buf);
        buf
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if start.elapsed() < timeout => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let buf = reader.join().ok()?;
    let status = status?;
    (buf.len() <= max_bytes).then(|| (status.code(), String::from_utf8_lossy(&buf).into_owned()))
}

/// T3's `discoveredWindowsListeners`/`parseLsofOutput` merge: one server per port, as the first
/// process listening on it; a second process on the same port that is not owned leaves the port
/// unowned.
pub fn servers_from(
    listeners: &[Listener],
    owner_of: impl Fn(u32) -> Option<Owner>,
    name_of: impl Fn(u32) -> Option<String>,
) -> Vec<DiscoveredLocalServer> {
    let mut seen: HashMap<u16, DiscoveredLocalServer> = HashMap::new();
    for l in listeners {
        let owner = l.pid.and_then(&owner_of);
        if let Some(existing) = seen.get_mut(&l.port) {
            if owner.is_none() {
                existing.terminal = None;
                existing.agent = None;
            }
            continue;
        }
        let mut server = DiscoveredLocalServer {
            host: "localhost".into(),
            port: l.port,
            url: format!("http://localhost:{}", l.port),
            process_name: l.name.clone().or_else(|| l.pid.and_then(&name_of)),
            pid: l.pid,
            terminal: None,
            agent: None,
        };
        match owner {
            Some(Owner::Terminal(t)) => server.terminal = Some(t),
            Some(Owner::Agent(thread_id)) => server.agent = Some(AgentOwner { thread_id }),
            None => {}
        }
        seen.insert(l.port, server);
    }
    let mut servers: Vec<_> = seen.into_values().collect();
    servers.sort_by_key(|s| s.port);
    servers
}

/// T3's `parseTasklistProcessName`, from a process name: no `.exe`.
fn display_process_name(name: &str) -> Option<String> {
    let trimmed = name.trim();
    let stem = if trimmed
        .len()
        .checked_sub(4)
        .and_then(|at| trimmed.get(at..))
        .is_some_and(|ext| ext.eq_ignore_ascii_case(".exe"))
    {
        &trimmed[..trimmed.len() - 4]
    } else {
        trimmed
    };
    (!stem.is_empty()).then(|| stem.to_owned())
}

// ---- Configured URLs ------------------------------------------------------------------------

fn is_loopback_host(host: &str) -> bool {
    matches!(
        host,
        "localhost" | "127.0.0.1" | "0.0.0.0" | "::1" | "[::1]"
    )
}

fn parse_configured_url(raw: &str) -> Option<url::Url> {
    let url = url::Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    is_loopback_host(url.host_str()?).then_some(url)
}

fn url_port(url: &url::Url) -> u16 {
    url.port()
        .unwrap_or(if url.scheme() == "http" { 80 } else { 443 })
}

fn local_server_key(host: &str, port: u16) -> String {
    if is_loopback_host(host) {
        format!("loopback:{port}")
    } else {
        format!("{}:{port}", host.to_lowercase())
    }
}

/// A URL without its fragment: what a probe is cached under.
fn probe_cache_key(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(mut url) => {
            url.set_fragment(None);
            url.to_string()
        }
        Err(_) => raw.to_owned(),
    }
}

/// T3's `normalizeConfiguredUrls`: loopback http(s) URLs only, at most 32, `0.0.0.0` as
/// `localhost`, each once.
pub fn normalize_configured_urls(urls: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in urls.iter().take(CONFIGURED_LOCAL_SERVER_URLS_MAX_ITEMS) {
        if raw.len() > PREVIEW_URL_MAX_LENGTH {
            continue;
        }
        let Some(mut url) = parse_configured_url(raw) else {
            continue;
        };
        if url.host_str() == Some("0.0.0.0") {
            let _ = url.set_host(Some("localhost"));
        }
        let href = url.to_string();
        if href.len() <= PREVIEW_URL_MAX_LENGTH && !out.contains(&href) {
            out.push(href);
        }
    }
    out
}

/// What a scan found: the owned listeners, and the configured URLs that answered as web pages.
struct WebSnapshot {
    discovered: Vec<DiscoveredLocalServer>,
    configured: HashMap<String, DiscoveredLocalServer>,
}

/// T3's `projectWebProbeSnapshot`: the servers a caller sees, with its configured URLs applied.
fn project(snapshot: &WebSnapshot, configured_urls: &[String]) -> Vec<DiscoveredLocalServer> {
    let mut visible: HashMap<String, DiscoveredLocalServer> = HashMap::new();
    let mut first_configured: HashMap<String, String> = HashMap::new();
    for raw in normalize_configured_urls(configured_urls) {
        let Ok(url) = url::Url::parse(&raw) else {
            continue;
        };
        let key = local_server_key(url.host_str().unwrap_or(""), url_port(&url));
        first_configured
            .entry(key.clone())
            .or_insert_with(|| raw.clone());
        if visible.contains_key(&key) {
            continue;
        }
        if let Some(server) = snapshot.configured.get(&probe_cache_key(&raw)) {
            visible.insert(
                key,
                DiscoveredLocalServer {
                    url: raw,
                    ..server.clone()
                },
            );
        }
    }
    // An owned listener whose configured check failed still opens at this caller's URL.
    for server in &snapshot.discovered {
        let key = local_server_key(&server.host, server.port);
        if visible.contains_key(&key) {
            continue;
        }
        let server = match first_configured.get(&key) {
            Some(url) => DiscoveredLocalServer {
                url: url.clone(),
                ..server.clone()
            },
            None => server.clone(),
        };
        visible.insert(key, server);
    }
    let mut servers: Vec<_> = visible.into_values().collect();
    servers.sort_by_key(|s| s.port);
    servers
}

/// T3's `probeWebUrl`: a navigation redirect, or a 2xx HTML page. Redirects are not followed.
fn probe_web_url(url: &str) -> bool {
    let agent = crate::outside::agent()
        .timeout_global(Some(WEB_PROBE_TIMEOUT))
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .build()
        .new_agent();
    let Ok(response) = agent.get(url).call() else {
        return false;
    };
    let status = response.status().as_u16();
    if matches!(status, 301 | 302 | 303 | 307 | 308)
        && response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| !v.trim().is_empty())
    {
        return true;
    }
    if !(200..300).contains(&status) || status == 204 || status == 205 {
        return false;
    }
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(|v| v.trim().to_lowercase());
    matches!(
        content_type.as_deref(),
        Some("text/html" | "application/xhtml+xml")
    )
}

struct ProbeEntry {
    pid: Option<u32>,
    is_web: bool,
    expires: Instant,
}

// ---- Stopping -------------------------------------------------------------------------------

/// What stopping a server signals.
#[derive(Debug, PartialEq, Eq)]
pub enum StopPlan {
    /// A process group (Unix): SIGTERM, then SIGKILL after a grace period.
    Group(u32),
    /// A process and its children (Windows has no groups).
    Tree(u32),
}

fn is_server_spawned_child(parent: u32, server_pid: u32) -> bool {
    parent == server_pid
}

/// T3's `stoppableProcessGroup`: the group stopping `pid` signals. Shells with job control and
/// agent tool shells give every job its own group, so the group is the job. `None` when the
/// group also holds Ochre, a direct child of it (provider CLIs and terminal shells) or one of
/// its ancestors.
pub fn stoppable_process_group(table: &Table, pid: u32, server_pid: u32) -> Option<u32> {
    let group = table.get(&pid)?.pgid;
    if group <= 1 {
        return None;
    }
    let mut guarded = HashSet::from([server_pid]);
    let mut parent = table.get(&server_pid).map(|r| r.ppid);
    while let Some(p) = parent {
        if p <= 1 || !guarded.insert(p) {
            break;
        }
        parent = table.get(&p).map(|r| r.ppid);
    }
    let shared = table.iter().any(|(row_pid, row)| {
        row.pgid == group
            && (guarded.contains(row_pid) || is_server_spawned_child(row.ppid, server_pid))
    });
    (!shared).then_some(group)
}

/// What to signal to stop the server at `pid`, or why not. On Windows there are no groups, so
/// the same guard is made from ancestry: Ochre itself, its ancestors, a terminal shell or a
/// provider process (a root), and anything a root descends from are never stopped.
pub fn plan_stop(
    table: &Table,
    pid: u32,
    own_pid: u32,
    roots: &[Root],
    windows: bool,
) -> Result<StopPlan, StopError> {
    if !windows {
        return stoppable_process_group(table, pid, own_pid)
            .map(StopPlan::Group)
            .ok_or(StopError::SharedGroup);
    }
    let mut guarded: HashSet<u32> = roots.iter().map(|r| r.pid).collect();
    guarded.insert(own_pid);
    let mut parent = table.get(&own_pid).map(|r| r.ppid);
    while let Some(p) = parent {
        if p == 0 || !guarded.insert(p) {
            break;
        }
        parent = table.get(&p).map(|r| r.ppid);
    }
    if guarded.contains(&pid) {
        return Err(StopError::SharedGroup);
    }
    // A root below the server dies with it.
    for root in roots {
        let mut cur = root.pid;
        let mut seen = HashSet::from([cur]);
        while let Some(row) = table.get(&cur) {
            if row.ppid == pid {
                return Err(StopError::SharedGroup);
            }
            if row.ppid == 0 || !seen.insert(row.ppid) {
                break;
            }
            cur = row.ppid;
        }
    }
    Ok(StopPlan::Tree(pid))
}

#[cfg(target_os = "linux")]
fn signal_group(group: u32, signal: &str) -> bool {
    use ochre_terminal::procs::Signal;
    let signal = if signal == "-KILL" {
        Signal::KILL
    } else {
        Signal::TERM
    };
    crate::proc_net::signal_group(group, signal)
}

#[cfg(not(target_os = "linux"))]
fn signal_group(group: u32, signal: &str) -> bool {
    let mut cmd = Command::new("kill");
    cmd.args([signal, "--", &format!("-{group}")]);
    matches!(
        run_capture(cmd, LISTENER_TIMEOUT, 64 * 1024),
        Some((Some(0), _))
    )
}

// ---- The scanner ----------------------------------------------------------------------------

struct Shared {
    retained: Mutex<usize>,
    wake: Condvar,
}

/// A listening process's owner (if any) and name, read once.
#[derive(Clone)]
struct Attribution {
    owner: Option<Owner>,
    name: Option<String>,
}

struct State {
    latest: Arc<Vec<DiscoveredLocalServer>>,
    seq: u64,
    /// What each listening pid was found to be, kept while it keeps listening.
    attributed: HashMap<u32, Attribution>,
    probes: HashMap<String, ProbeEntry>,
    configured: Vec<String>,
}

struct Inner {
    shared: Arc<Shared>,
    state: Mutex<State>,
    scanning: Mutex<()>,
    roots: Box<dyn Fn() -> Vec<Root> + Send + Sync>,
    discovery: bool,
    thread: std::sync::Once,
    /// Set while a stop waits, so the poll thread does not scan under it.
    stopping: AtomicBool,
}

/// Keeps the scanner polling every 3 s while held.
pub struct PortScannerGuard {
    shared: Arc<Shared>,
}

impl Drop for PortScannerGuard {
    fn drop(&mut self) {
        let mut retained = lock(&self.shared.retained);
        *retained = retained.saturating_sub(1);
        self.shared.wake.notify_all();
    }
}

#[derive(Clone)]
pub struct PortScanner {
    inner: Arc<Inner>,
}

impl PortScanner {
    /// `roots` lists the processes Ochre started for threads, read at each scan. Nothing runs
    /// until someone retains the scanner or asks for a scan.
    pub fn new(roots: impl Fn() -> Vec<Root> + Send + Sync + 'static) -> Self {
        let discovery = std::env::var(PORT_DISCOVERY_ENV).as_deref() != Ok("0");
        Self::with(roots, discovery)
    }

    fn with(roots: impl Fn() -> Vec<Root> + Send + Sync + 'static, discovery: bool) -> Self {
        Self {
            inner: Arc::new(Inner {
                shared: Arc::new(Shared {
                    retained: Mutex::new(0),
                    wake: Condvar::new(),
                }),
                state: Mutex::new(State {
                    latest: Arc::new(Vec::new()),
                    seq: 0,
                    attributed: HashMap::new(),
                    probes: HashMap::new(),
                    configured: Vec::new(),
                }),
                scanning: Mutex::new(()),
                roots: Box::new(roots),
                discovery,
                thread: std::sync::Once::new(),
                stopping: AtomicBool::new(false),
            }),
        }
    }

    /// Polls every 3 s until the guard is dropped (T3: only while a client retains it).
    pub fn retain(&self) -> PortScannerGuard {
        *lock(&self.inner.shared.retained) += 1;
        self.inner.shared.wake.notify_all();
        self.inner.thread.call_once(|| {
            let weak = Arc::downgrade(&self.inner);
            let shared = self.inner.shared.clone();
            if let Err(e) = std::thread::Builder::new()
                .name("ochre-port-scanner".into())
                .spawn(move || run(weak, shared))
            {
                tracing::warn!(error = %e, "could not start the port scanner");
            }
        });
        PortScannerGuard {
            shared: self.inner.shared.clone(),
        }
    }

    /// The URLs the poll also probes, as a preview pane's empty state sets them.
    pub fn set_configured_urls(&self, urls: &[String]) {
        let urls = normalize_configured_urls(urls);
        let mut state = lock(&self.inner.state);
        if state.configured != urls {
            state.configured = urls;
            drop(state);
            self.inner.shared.wake.notify_all();
        }
    }

    /// The latest polled servers, and a count that moves only when they changed.
    pub fn latest(&self) -> Arc<Vec<DiscoveredLocalServer>> {
        lock(&self.inner.state).latest.clone()
    }

    pub fn seq(&self) -> u64 {
        lock(&self.inner.state).seq
    }

    /// T3's `scan`: reads the machine now, for `configured_urls` as well. Blocks.
    pub fn scan(&self, configured_urls: &[String]) -> Vec<DiscoveredLocalServer> {
        let normalized = normalize_configured_urls(configured_urls);
        let snapshot = self.snapshot(&normalized);
        project(&snapshot, &normalized)
    }

    fn snapshot(&self, configured: &[String]) -> WebSnapshot {
        let _scanning = lock(&self.inner.scanning);
        let all = if self.inner.discovery {
            self.listening_servers(!configured.is_empty())
        } else {
            Vec::new()
        };
        self.probe_web_servers(all, configured)
    }

    /// Every listener with its owner, owned or not.
    fn listening_servers(&self, configured: bool) -> Vec<DiscoveredLocalServer> {
        let mut roots = (self.inner.roots)();
        roots.extend(agent_roots());
        // Nothing of Ochre's runs and nothing is configured: nothing to attribute.
        if roots.is_empty() && !configured {
            return Vec::new();
        }
        let Some(listeners) = read_listeners() else {
            tracing::debug!("could not list the listeners; probing configured URLs only");
            return Vec::new();
        };
        let pids: HashSet<u32> = listeners.iter().filter_map(|l| l.pid).collect();
        let mut state = lock(&self.inner.state);
        // A listener's process does not change while it listens, so it is read once: the
        // process table is only read when a pid appears that has not been classified.
        state.attributed.retain(|pid, _| pids.contains(pid));
        let unknown = pids.iter().any(|p| !state.attributed.contains_key(p));
        let table = if unknown && !roots.is_empty() {
            drop(state);
            let table = read_table();
            state = lock(&self.inner.state);
            table
        } else {
            None
        };
        if let Some(table) = &table {
            agents().retain(|pid, _| table.contains_key(pid));
            for pid in &pids {
                if state.attributed.contains_key(pid) {
                    continue;
                }
                state.attributed.insert(
                    *pid,
                    Attribution {
                        owner: attribute(*pid, table, &roots),
                        name: table.get(pid).and_then(|r| display_process_name(&r.name)),
                    },
                );
            }
        }
        let known = state.attributed.clone();
        drop(state);
        servers_from(
            &listeners,
            |pid| known.get(&pid).and_then(|a| a.owner.clone()),
            |pid| known.get(&pid).and_then(|a| a.name.clone()),
        )
    }

    /// T3's `probeWebServers`: only configured URLs are requested. Owned listeners are listed as
    /// plain HTTP without a request, since owning a process says nothing about its protocol and
    /// HTTP bytes can break binary ones.
    fn probe_web_servers(
        &self,
        servers: Vec<DiscoveredLocalServer>,
        configured: &[String],
    ) -> WebSnapshot {
        let by_key: HashMap<String, &DiscoveredLocalServer> = servers
            .iter()
            .map(|s| (local_server_key(&s.host, s.port), s))
            .collect();
        let mut groups: Vec<(DiscoveredLocalServer, String, String)> = Vec::new();
        let mut seen = HashSet::new();
        for raw in configured {
            let Ok(url) = url::Url::parse(raw) else {
                continue;
            };
            let port = url_port(&url);
            let host = url.host_str().unwrap_or("").to_owned();
            let cache_key = probe_cache_key(raw);
            if !seen.insert(cache_key.clone()) {
                continue;
            }
            let server = by_key
                .get(&local_server_key(&host, port))
                .map(|s| (*s).clone())
                .unwrap_or_else(|| DiscoveredLocalServer {
                    host,
                    port,
                    url: raw.clone(),
                    process_name: None,
                    pid: None,
                    terminal: None,
                    agent: None,
                });
            groups.push((server, raw.clone(), cache_key));
        }
        let now = Instant::now();
        let cached: Vec<Option<bool>> = {
            let state = lock(&self.inner.state);
            groups
                .iter()
                .map(|(server, _, key)| {
                    state
                        .probes
                        .get(key)
                        .filter(|p| p.pid == server.pid && p.expires > now)
                        .map(|p| p.is_web)
                })
                .collect()
        };
        let mut results: Vec<(bool, bool)> = cached
            .iter()
            .map(|c| (c.unwrap_or(false), c.is_none()))
            .collect();
        let to_probe: Vec<usize> = (0..groups.len()).filter(|i| cached[*i].is_none()).collect();
        for chunk in to_probe.chunks(WEB_PROBE_CONCURRENCY) {
            std::thread::scope(|s| {
                let handles: Vec<_> = chunk
                    .iter()
                    .map(|i| {
                        let url = groups[*i].1.clone();
                        (*i, s.spawn(move || probe_web_url(&url)))
                    })
                    .collect();
                for (i, handle) in handles {
                    results[i].0 = handle.join().unwrap_or(false);
                }
            });
        }
        let done = Instant::now();
        let mut web = HashMap::new();
        {
            let mut state = lock(&self.inner.state);
            state.probes.retain(|_, p| p.expires > done);
            for ((server, url, key), (is_web, fresh)) in groups.into_iter().zip(results) {
                if fresh {
                    state.probes.insert(
                        key.clone(),
                        ProbeEntry {
                            pid: server.pid,
                            is_web,
                            expires: done + WEB_PROBE_CACHE_TTL,
                        },
                    );
                }
                if is_web {
                    web.insert(key, DiscoveredLocalServer { url, ..server });
                }
            }
        }
        WebSnapshot {
            discovered: servers.into_iter().filter(|s| s.is_owned()).collect(),
            configured: web,
        }
    }

    /// One poll: scans and publishes the servers if they changed.
    fn poll(&self) {
        let configured = lock(&self.inner.state).configured.clone();
        let snapshot = self.snapshot(&configured);
        let servers = project(&snapshot, &configured);
        let mut state = lock(&self.inner.state);
        if *state.latest != servers {
            state.latest = Arc::new(servers);
            state.seq += 1;
        }
    }

    fn retained(&self) -> bool {
        *lock(&self.inner.shared.retained) > 0
    }

    /// T3's `stopServer`: stops a listed server of a thread's, never Ochre, a provider process
    /// or a terminal shell. Blocks for up to the grace period.
    pub fn stop_server(&self, pid: u32, port: u16) -> Result<(), StopError> {
        self.inner.stopping.store(true, Ordering::Relaxed);
        let result = self.stop(pid, port);
        self.inner.stopping.store(false, Ordering::Relaxed);
        if self.retained() {
            // Subscribers see the server leave now rather than on the next poll.
            self.poll();
        }
        result
    }

    fn stop(&self, pid: u32, port: u16) -> Result<(), StopError> {
        // The pid comes from a client, so only a server this scan attributes to a thread is
        // signaled, from its ancestry as read now.
        {
            let mut state = lock(&self.inner.state);
            state.attributed.remove(&pid);
        }
        let listed = self
            .scan(&[])
            .iter()
            .any(|s| s.pid == Some(pid) && s.port == port && s.is_owned());
        if !listed {
            return Err(StopError::NotFound);
        }
        let Some(table) = read_table() else {
            return Err(StopError::SignalFailed);
        };
        // It exited after the scan, so there is nothing left to stop.
        if !table.contains_key(&pid) {
            return Ok(());
        }
        let mut roots = (self.inner.roots)();
        roots.extend(agent_roots());
        let plan = plan_stop(&table, pid, std::process::id(), &roots, cfg!(windows))?;
        match plan {
            StopPlan::Tree(pid) => stop_tree(pid),
            StopPlan::Group(group) => stop_group(&table, group),
        }
    }
}

/// Windows: ends the process and its children. `taskkill` fails when the process is gone, which
/// is the outcome wanted.
fn stop_tree(pid: u32) -> Result<(), StopError> {
    if !cfg!(windows) {
        return Err(StopError::Unsupported);
    }
    let mut cmd = Command::new(windows_system32("taskkill.exe"));
    cmd.args(["/PID", &pid.to_string(), "/T", "/F"]);
    match run_capture(cmd, LISTENER_TIMEOUT, 64 * 1024) {
        Some((Some(0), _)) => Ok(()),
        _ if read_table().is_some_and(|t| !t.contains_key(&pid)) => Ok(()),
        _ => Err(StopError::SignalFailed),
    }
}

/// Unix: SIGTERM to the group, then SIGKILL to what ignored it after the grace period.
fn stop_group(table: &Table, group: u32) -> Result<(), StopError> {
    if cfg!(windows) {
        return Err(StopError::Unsupported);
    }
    if !signal_group(group, "-TERM") {
        // False when the whole group already exited.
        return if read_table().is_some_and(|t| t.values().all(|r| r.pgid != group)) {
            Ok(())
        } else {
            Err(StopError::SignalFailed)
        };
    }
    // While one of the group's original members is still in it, the group has not been reused,
    // so SIGKILL goes only to the job that ignored SIGTERM.
    let members: Vec<u32> = table
        .iter()
        .filter(|(_, r)| r.pgid == group)
        .map(|(p, _)| *p)
        .collect();
    let running = || {
        read_table().is_some_and(|t| {
            members
                .iter()
                .any(|p| t.get(p).is_some_and(|r| r.pgid == group))
        })
    };
    let deadline = Instant::now() + STOP_GRACE;
    while Instant::now() < deadline {
        std::thread::sleep(STOP_POLL_INTERVAL);
        if !running() {
            return Ok(());
        }
    }
    signal_group(group, "-KILL");
    Ok(())
}

/// The poll thread: idle until retained, then a scan every 3 s. It ends when the scanner is
/// dropped.
fn run(weak: Weak<Inner>, shared: Arc<Shared>) {
    loop {
        {
            let mut retained = lock(&shared.retained);
            while *retained == 0 {
                let (guard, _) = shared
                    .wake
                    .wait_timeout(retained, Duration::from_secs(30))
                    .unwrap_or_else(|e| e.into_inner());
                retained = guard;
                if weak.strong_count() == 0 {
                    return;
                }
            }
        }
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let started = Instant::now();
        let scanner = PortScanner { inner };
        if !scanner.inner.stopping.load(Ordering::Relaxed) {
            scanner.poll();
        }
        let mut retained = lock(&shared.retained);
        while *retained > 0 {
            let left = POLL_INTERVAL.saturating_sub(started.elapsed());
            if left.is_zero() {
                break;
            }
            let (guard, _) = shared
                .wake
                .wait_timeout(retained, left)
                .unwrap_or_else(|e| e.into_inner());
            retained = guard;
        }
        drop(retained);
        if *lock(&shared.retained) == 0 {
            // Nothing retains it now: forget what it knew, since unscanned pids can be reused.
            let mut state = lock(&scanner.inner.state);
            state.attributed.clear();
            if !state.latest.is_empty() {
                state.latest = Arc::new(Vec::new());
                state.seq += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terminal(thread: &str, id: &str) -> Owner {
        Owner::Terminal(TerminalOwner {
            thread_id: ThreadId::from(thread),
            terminal_id: id.into(),
        })
    }

    fn row(ppid: u32, pgid: u32, start: u64, name: &str, command: &str) -> ProcRow {
        ProcRow {
            ppid,
            pgid,
            start_ms: start,
            name: name.into(),
            command: command.into(),
        }
    }

    /// `netstat -ano -p tcp` and `-p tcpv6` as Windows prints them (CRLF), including a German
    /// header: the foreign port, not the word LISTENING, marks a listener.
    const NETSTAT_V4: &str = "\r\nActive Connections\r\n\r\n  Proto  Local Address          Foreign Address        State           PID\r\n  TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       2028\r\n  TCP    0.0.0.0:3000           0.0.0.0:0              ABHÖREN         7001\r\n  TCP    127.0.0.1:5173         0.0.0.0:0              LISTENING       7002\r\n  TCP    192.168.1.20:8080      0.0.0.0:0              LISTENING       7003\r\n  TCP    127.0.0.1:5173         127.0.0.1:50422        ESTABLISHED     7002\r\n  TCP    127.0.0.1:60000        127.0.0.1:5173         ESTABLISHED     9000\r\n";
    const NETSTAT_V6: &str = "\r\nActive Connections\r\n\r\n  Proto  Local Address          Foreign Address        State           PID\r\n  TCP    [::]:3000              [::]:0                 LISTENING       7001\r\n  TCP    [::1]:8000             [::]:0                 LISTENING       7004\r\n  TCP    [fe80::1%12]:9000      [::]:0                 LISTENING       7005\r\n";

    #[test]
    fn netstat_listeners_come_from_the_foreign_port_and_loopback_hosts() {
        let listeners = parse_netstat(&format!("{NETSTAT_V4}\n{NETSTAT_V6}"));
        let seen: Vec<(u16, Option<u32>)> = listeners.iter().map(|l| (l.port, l.pid)).collect();
        assert_eq!(
            seen,
            [
                (135, Some(2028)),
                (3000, Some(7001)),
                (5173, Some(7002)),
                (3000, Some(7001)),
                (8000, Some(7004))
            ]
        );
    }

    #[test]
    fn lsof_listeners_keep_the_process_name() {
        let raw = "p100\ncnode\nn*:3000\nn[::1]:3000\np200\ncpython3\nn127.0.0.1:8000\nn192.168.1.2:9\nnbad\n";
        let listeners = parse_lsof(raw);
        assert_eq!(listeners.len(), 3);
        assert_eq!(listeners[0].name.as_deref(), Some("node"));
        assert_eq!(listeners[2].pid, Some(200));
        assert_eq!(listeners[2].port, 8000);
    }

    fn table() -> Table {
        // ochre 10 -> shell 20 -> npm 30 -> node 40 (a dev server); ochre -> claude 50 -> sh 60
        // -> python 70; ochre -> a browser 80 with DevTools; 90 is somebody else's.
        Table::from([
            (10, row(1, 10, 100, "ochre", "ochre")),
            (20, row(10, 20, 200, "pwsh", "pwsh")),
            (30, row(20, 30, 300, "npm", "npm run dev")),
            (40, row(30, 30, 400, "node.exe", "node vite")),
            (50, row(10, 50, 210, "claude", "claude")),
            (60, row(50, 60, 310, "sh", "sh -c server")),
            (70, row(60, 60, 410, "python", "python -m http.server 8000")),
            (
                80,
                row(60, 80, 420, "chrome", "chrome --remote-debugging-port=9222"),
            ),
            (90, row(1, 90, 50, "other", "other")),
        ])
    }

    fn roots() -> Vec<Root> {
        vec![
            Root {
                pid: 20,
                owner: terminal("t1", "term-1"),
            },
            Root {
                pid: 50,
                owner: Owner::Agent(ThreadId::from("t2")),
            },
        ]
    }

    #[test]
    fn a_listener_belongs_to_the_nearest_root_it_descends_from() {
        let (t, r) = (table(), roots());
        assert_eq!(owner_of(40, &t, &r), Some(terminal("t1", "term-1")));
        assert_eq!(
            owner_of(70, &t, &r),
            Some(Owner::Agent(ThreadId::from("t2")))
        );
        assert_eq!(owner_of(90, &t, &r), None);
        assert_eq!(owner_of(10, &t, &r), None);
        // The agent CLI's own port is not a server it started; a terminal's shell's is.
        assert_eq!(owner_of(50, &t, &r), None);
        assert_eq!(owner_of(20, &t, &r), Some(terminal("t1", "term-1")));
    }

    #[test]
    fn a_process_left_in_the_agents_group_is_the_agents_own() {
        // An MCP server the CLI started stays in its group; the commands it runs get their own.
        let mut t = table();
        t.insert(55, row(50, 50, 300, "node", "node mcp-server.js"));
        t.insert(56, row(55, 50, 310, "node", "node worker.js"));
        t.insert(21, row(20, 20, 300, "node", "node vite"));
        assert_eq!(owner_of(55, &t, &roots()), None);
        assert_eq!(owner_of(56, &t, &roots()), None);
        assert!(owner_of(70, &t, &roots()).is_some());
        assert!(owner_of(21, &t, &roots()).is_some(), "a terminal's");
        // Windows has no process groups.
        for r in t.values_mut() {
            r.pgid = 0;
        }
        assert!(owner_of(55, &t, &roots()).is_some());
    }

    #[test]
    fn a_reused_parent_pid_is_not_a_parent() {
        let mut t = table();
        // 40's recorded parent 30 started after it: pid reuse.
        t.insert(30, row(20, 30, 900, "npm", "npm"));
        assert_eq!(owner_of(40, &t, &roots()), None);
    }

    #[test]
    fn servers_are_one_per_port_and_a_stranger_on_the_port_leaves_it_unowned() {
        let listeners = vec![
            Listener {
                port: 3000,
                pid: Some(40),
                name: None,
            },
            Listener {
                port: 3000,
                pid: Some(90),
                name: None,
            },
            Listener {
                port: 8000,
                pid: Some(70),
                name: None,
            },
            Listener {
                port: 8000,
                pid: Some(70),
                name: None,
            },
            Listener {
                port: 22,
                pid: None,
                name: None,
            },
        ];
        let (t, r) = (table(), roots());
        let servers = servers_from(
            &listeners,
            |pid| owner_of(pid, &t, &r),
            |pid| t.get(&pid).and_then(|row| display_process_name(&row.name)),
        );
        let ports: Vec<u16> = servers.iter().map(|s| s.port).collect();
        assert_eq!(ports, [22, 3000, 8000]);
        assert!(!servers[0].is_owned() && !servers[1].is_owned());
        assert_eq!(servers[1].process_name.as_deref(), Some("node"));
        assert!(servers[2].belongs_to(&ThreadId::from("t2")));
        assert!(!servers[2].belongs_to(&ThreadId::from("t1")));
        assert_eq!(servers[2].url, "http://localhost:8000");
    }

    #[test]
    fn a_server_filters_by_the_thread_that_started_it() {
        let mut s = DiscoveredLocalServer {
            host: "localhost".into(),
            port: 1,
            url: "http://localhost:1".into(),
            process_name: None,
            pid: Some(1),
            terminal: None,
            agent: None,
        };
        assert!(!s.belongs_to(&ThreadId::from("a")));
        s.terminal = Some(TerminalOwner {
            thread_id: ThreadId::from("a"),
            terminal_id: "term-1".into(),
        });
        assert!(s.belongs_to(&ThreadId::from("a")) && !s.belongs_to(&ThreadId::from("b")));
    }

    #[test]
    fn devtools_listeners_are_not_servers_to_preview() {
        let (t, r) = (table(), roots());
        assert!(owner_of(80, &t, &r).is_some());
        assert_eq!(listener_owner(80, &t, &r), None);
        assert!(listener_owner(70, &t, &r).is_some());
    }

    #[test]
    fn stop_refuses_what_it_must_not_signal_on_unix() {
        let mut t = table();
        for (p, g) in [
            (10, 10),
            (20, 20),
            (30, 30),
            (40, 30),
            (50, 50),
            (60, 60),
            (70, 60),
        ] {
            if let Some(r) = t.get_mut(&p) {
                r.pgid = g;
            }
        }
        // A job of its own group below a terminal shell: stoppable.
        assert_eq!(
            plan_stop(&t, 40, 10, &roots(), false),
            Ok(StopPlan::Group(30))
        );
        // The agent's tool shell and its job share one group with a direct child of Ochre? No:
        // 70's group 60 holds sh (60), whose parent is the CLI, not Ochre.
        assert_eq!(
            plan_stop(&t, 70, 10, &roots(), false),
            Ok(StopPlan::Group(60))
        );
        // A server in a shell's own group is refused: the shell is Ochre's direct child.
        if let Some(r) = t.get_mut(&40) {
            r.pgid = 20;
        }
        assert_eq!(
            plan_stop(&t, 40, 10, &roots(), false),
            Err(StopError::SharedGroup)
        );
        // Unknown pid and group 1.
        assert_eq!(
            plan_stop(&t, 999, 10, &roots(), false),
            Err(StopError::SharedGroup)
        );
    }

    #[test]
    fn stop_refuses_ochre_its_ancestors_and_roots_on_windows() {
        let t = table();
        let r = roots();
        assert_eq!(plan_stop(&t, 40, 10, &r, true), Ok(StopPlan::Tree(40)));
        assert_eq!(plan_stop(&t, 10, 10, &r, true), Err(StopError::SharedGroup));
        // A terminal shell and the agent CLI.
        assert_eq!(plan_stop(&t, 20, 10, &r, true), Err(StopError::SharedGroup));
        assert_eq!(plan_stop(&t, 50, 10, &r, true), Err(StopError::SharedGroup));
        // Something a root descends from (npm 30 holds node, not a root; 60 holds no root).
        assert_eq!(plan_stop(&t, 30, 10, &r, true), Ok(StopPlan::Tree(30)));
        let mut t2 = t.clone();
        t2.insert(25, row(10, 25, 150, "wrapper", "wrapper"));
        if let Some(row) = t2.get_mut(&20) {
            row.ppid = 25;
        }
        assert_eq!(
            plan_stop(&t2, 25, 10, &r, true),
            Err(StopError::SharedGroup)
        );
    }

    #[test]
    fn stop_errors_read_like_t3s() {
        assert_eq!(
            StopError::NotFound.message(),
            "This server is no longer running."
        );
        assert_eq!(
            StopError::SharedGroup.message(),
            "This server shares a process group with Ochre, an agent, or a terminal shell, so it can't be stopped on its own."
        );
        assert_eq!(
            StopError::Unsupported.message(),
            "Stopping servers is not supported on this environment's platform."
        );
        assert_eq!(
            StopError::SignalFailed.message(),
            "The server's processes could not be signaled."
        );
    }

    #[test]
    fn configured_urls_are_loopback_http_once_each() {
        let urls: Vec<String> = [
            "http://localhost:5173",
            "http://localhost:5173/",
            "http://0.0.0.0:3000/app#x",
            "https://example.com",
            "ftp://localhost",
            "http://[::1]:8080",
            "not a url",
        ]
        .map(String::from)
        .into();
        assert_eq!(
            normalize_configured_urls(&urls),
            [
                "http://localhost:5173/",
                "http://localhost:3000/app#x",
                "http://[::1]:8080/"
            ]
        );
        assert_eq!(
            probe_cache_key("http://localhost:3000/app#x"),
            "http://localhost:3000/app"
        );
    }

    #[test]
    fn a_configured_url_replaces_an_owned_listeners_url() {
        let owned = DiscoveredLocalServer {
            host: "localhost".into(),
            port: 5173,
            url: "http://localhost:5173".into(),
            process_name: Some("node".into()),
            pid: Some(40),
            terminal: Some(TerminalOwner {
                thread_id: ThreadId::from("t1"),
                terminal_id: "term-1".into(),
            }),
            agent: None,
        };
        let snapshot = WebSnapshot {
            discovered: vec![owned],
            configured: HashMap::new(),
        };
        let projected = project(&snapshot, &["http://127.0.0.1:5173/app".to_owned()]);
        assert_eq!(projected[0].url, "http://127.0.0.1:5173/app");
        assert_eq!(project(&snapshot, &[])[0].url, "http://localhost:5173");
    }

    fn serve_once(content_type: &'static str, status: &'static str) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(4) {
                let Ok(mut stream) = stream else { return };
                let mut buf = [0u8; 1024];
                let _ = std::io::Read::read(&mut stream, &mut buf);
                let body = "<html></html>";
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nLocation: /x\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut stream, head.as_bytes());
            }
        });
        port
    }

    #[test]
    fn a_configured_url_counts_when_it_answers_with_html_or_a_redirect() {
        let html = serve_once("text/html; charset=utf-8", "200 OK");
        let json = serve_once("application/json", "200 OK");
        let redirect = serve_once("text/plain", "302 Found");
        assert!(probe_web_url(&format!("http://127.0.0.1:{html}/")));
        assert!(!probe_web_url(&format!("http://127.0.0.1:{json}/")));
        assert!(probe_web_url(&format!("http://127.0.0.1:{redirect}/")));
        // Nothing listens there.
        let free = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let closed = free.local_addr().expect("addr").port();
        drop(free);
        assert!(!probe_web_url(&format!("http://127.0.0.1:{closed}/")));
    }

    #[test]
    fn scanning_with_discovery_off_still_probes_configured_urls() {
        let html = serve_once("text/html", "200 OK");
        let scanner = PortScanner::with(Vec::new, false);
        let url = format!("http://127.0.0.1:{html}/");
        let found = scanner.scan(std::slice::from_ref(&url));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].port, html);
        assert!(!found[0].is_owned());
        assert!(scanner.scan(&[]).is_empty());
    }

    #[test]
    fn the_list_changes_the_sequence_only_when_it_differs() {
        let scanner = PortScanner::with(Vec::new, false);
        scanner.poll();
        scanner.poll();
        assert_eq!(scanner.seq(), 0);
        assert!(scanner.latest().is_empty());
    }

    #[test]
    fn ps_tables_parse_with_their_commands() {
        let raw = "    1     0     1 /sbin/init splash\n  200   100   200 python3 -m http.server 8000\n  bad\n";
        let t = parse_ps_table(raw);
        assert_eq!(t.len(), 2);
        assert_eq!(t[&200].ppid, 100);
        assert_eq!(t[&200].name, "python3");
        assert_eq!(t[&1].name, "init");
    }

    #[test]
    fn wmi_rows_become_a_table_with_launcher_chains_intact() {
        let raw = "4|0|0|System|\r\n500|4|1796361267000|pwsh.exe|pwsh -NoLogo\r\n600|500|1796361268000|python.exe|\"C:/WindowsApps/python.exe\" -m http.server 8431\r\n700|600|1796361268000|python.exe|python -m http.server 8431\r\nbad line\r\n";
        let t = parse_cim_table(raw);
        assert_eq!(t.len(), 4);
        assert_eq!(t[&700].ppid, 600);
        assert_eq!(t[&600].start_ms, 1_796_361_268_000);
        assert!(t[&700].command.ends_with("http.server 8431"));
        let roots = [Root {
            pid: 500,
            owner: terminal("t1", "term-1"),
        }];
        assert_eq!(owner_of(700, &t, &roots), Some(terminal("t1", "term-1")));
    }

    #[test]
    fn process_names_lose_their_exe() {
        assert_eq!(display_process_name("node.exe").as_deref(), Some("node"));
        assert_eq!(
            display_process_name("Python.EXE").as_deref(),
            Some("Python")
        );
        assert_eq!(display_process_name("python3").as_deref(), Some("python3"));
        assert_eq!(display_process_name("a…bc").as_deref(), Some("a…bc"));
        assert_eq!(display_process_name(" ").as_deref(), None);
    }
}
