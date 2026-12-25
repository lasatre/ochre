//! `ochre service install|status|restart|uninstall` (T3's `t3 service`, its Windows Task
//! Scheduler path in `apps/server/src/cloud/bootService.ts`): Ochre's headless owner (`ochre
//! serve`) as a background task that starts at logon, runs windowless, and starts again when it
//! exits. The task runs `conhost.exe --headless ochre.exe __service-launcher`, which keeps one
//! owner running and gives it the entries of `<home>/service.env`. On Linux a systemd user unit
//! runs the same launcher.
//!
//! The owner holds the data directory exclusively (ADR-007), as any CLI-started owner does: while
//! the service runs, the desktop window cannot start on the same data directory.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Context;
use clap::Subcommand;

#[cfg(target_os = "linux")]
pub mod linux;
// Built for tests everywhere, so that a change on another system does not break it unseen.
#[cfg(any(windows, test))]
pub mod windows;

pub const LAUNCHER_LOCK_FILE: &str = "service-launcher.lock";
pub const SERVICE_ENV_FILE: &str = "service.env";
pub const LOG_FILE: &str = "boot-service.log";
/// Names `service.env` cannot override.
const MANAGED_ENV_NAMES: [&str; 3] = ["PATH", "OCHRE_HOME", "OCHRE_SERVICE_LAUNCHER"];

#[derive(Subcommand)]
pub enum ServiceCmd {
    /// Install Ochre as a background service for this user (starts at logon, windowless).
    Install {
        #[command(flatten)]
        home: HomeArg,
    },
    /// Show whether the Ochre background service is installed.
    Status {
        #[command(flatten)]
        home: HomeArg,
    },
    /// Restart the background service.
    Restart {
        #[command(flatten)]
        home: HomeArg,
    },
    /// Stop and remove the Ochre background service.
    Uninstall {
        #[command(flatten)]
        home: HomeArg,
    },
}

#[derive(clap::Args)]
pub struct HomeArg {
    /// The data directory the service serves, instead of OCHRE_HOME or the default.
    #[arg(long = "home")]
    pub home: Option<PathBuf>,
}

impl ServiceCmd {
    fn home(&self) -> PathBuf {
        let (Self::Install { home }
        | Self::Status { home }
        | Self::Restart { home }
        | Self::Uninstall { home }) = self;
        home.home.clone().unwrap_or_else(ochre_engine::paths::home)
    }
}

/// What the task starts.
#[derive(Clone, Debug)]
pub struct Plan {
    /// The `ochre.exe` to run.
    pub exe: PathBuf,
    pub home: PathBuf,
    pub log_path: PathBuf,
}

impl Plan {
    pub fn new(exe: PathBuf, home: PathBuf) -> Self {
        let log_path = home.join("logs").join(LOG_FILE);
        Self {
            exe,
            home,
            log_path,
        }
    }
}

// ---- Running a tool ---------------------------------------------------------------------

#[derive(Debug)]
pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Runs the system's commands, so tests can answer for them.
pub trait Runner {
    fn run(&self, program: &Path, args: &[String]) -> std::io::Result<Output>;
}

pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(&self, program: &Path, args: &[String]) -> std::io::Result<Output> {
        let mut cmd = std::process::Command::new(program);
        cmd.args(args).stdin(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let out = cmd.output()?;
        Ok(Output {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }
}

/// Whether a launcher holds its lock in `home`: running means the launcher is alive, which Task
/// Scheduler cannot say once the console host it tracks has gone.
pub fn launcher_running(home: &Path) -> bool {
    let path = home.join("runtime").join(LAUNCHER_LOCK_FILE);
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
    else {
        return false;
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(_) => true,
    }
}

/// The launcher that holds the lock, which has written its number into it.
#[cfg(target_os = "linux")]
fn launcher_pid(home: &Path) -> Option<u32> {
    let path = home.join("runtime").join(LAUNCHER_LOCK_FILE);
    launcher_running(home)
        .then(|| std::fs::read_to_string(path).ok()?.trim().parse().ok())
        .flatten()
}

#[cfg(any(windows, target_os = "linux", test))]
fn wait_for_launcher_exit(home: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while launcher_running(home) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

#[derive(Debug, PartialEq, Eq)]
pub enum Problem {
    ServiceDisabled,
    ServiceStopped,
}

impl Problem {
    pub fn id(&self) -> &'static str {
        match self {
            Problem::ServiceDisabled => "service-disabled",
            Problem::ServiceStopped => "service-stopped",
        }
    }

    /// T3's `formatBootServiceProblem`.
    pub fn text(&self) -> &'static str {
        match self {
            Problem::ServiceDisabled => {
                "The service is not enabled to start automatically. Run `ochre service install` to repair it."
            }
            Problem::ServiceStopped => {
                "The service is not running. Check the service log, then run `ochre service install`."
            }
        }
    }
}

pub struct Status {
    pub installed: bool,
    /// The registered task matches what an install would write now.
    pub current: bool,
    pub other_base_dir: Option<String>,
    pub problems: Vec<Problem>,
    pub unit_path: PathBuf,
    pub log_path: PathBuf,
}

#[cfg(any(windows, target_os = "linux", test))]
fn same_dir(a: &str, b: &Path) -> bool {
    if cfg!(target_os = "linux") {
        return Path::new(a) == b;
    }
    let norm = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    norm(Path::new(a)) == norm(b)
}

// ---- CLI ---------------------------------------------------------------------------------

/// T3's `formatServiceStatus`.
pub fn format_status(status: &Status) -> String {
    if !status.installed {
        return "Ochre service\n  Status: not installed\n  Next: Run `ochre service install`."
            .to_owned();
    }
    if let Some(other) = &status.other_base_dir {
        return [
            "Ochre service".to_owned(),
            "  Status: installed for another Ochre home".to_owned(),
            format!("  Base dir: {other}"),
            format!("  Next: Pass `--home '{other}'` to manage it."),
        ]
        .join("\n");
    }
    let mut lines = vec![
        "Ochre service".to_owned(),
        format!(
            "  Status: {}",
            if status.current {
                format!("installed · ochre@{}", env!("CARGO_PKG_VERSION"))
            } else {
                "needs an update or repair".to_owned()
            }
        ),
        format!("  Unit: {}", status.unit_path.display()),
        format!("  Logs: {}", status.log_path.display()),
    ];
    for problem in &status.problems {
        lines.push(format!("  [{}] {}", problem.id(), problem.text()));
    }
    if !status.current {
        lines.push("  Next: Run `ochre service install` to repair it.".to_owned());
    }
    lines.join("\n")
}

pub fn run(cmd: ServiceCmd) -> anyhow::Result<()> {
    #[cfg(windows)]
    return windows::run(&cmd);
    #[cfg(target_os = "linux")]
    return linux::run(&cmd);
    #[cfg(not(any(windows, target_os = "linux")))]
    anyhow::bail!(
        "Background setup supports Windows with Task Scheduler and Linux; this machine reports '{}' ({}).",
        std::env::consts::OS,
        cmd.home().display()
    );
}

fn say_installed(previously: bool, plan: &Plan) {
    println!(
        "Service {} · ochre@{}\nLog: {}",
        if previously { "updated" } else { "installed" },
        env!("CARGO_PKG_VERSION"),
        plan.log_path.display()
    );
    if !previously {
        println!(
            "It serves {} headlessly from your next logon on. While it runs, the Ochre window cannot open on this data directory; run `ochre service uninstall` to use the window again.",
            plan.home.display()
        );
    }
}

fn say_restarted(was_there: bool) {
    println!(
        "{}",
        if was_there {
            "Restarted the Ochre service."
        } else {
            "Ochre service is not installed."
        }
    );
}

fn say_removed(was_there: bool) {
    println!(
        "{}",
        if was_there {
            "Removed the Ochre service."
        } else {
            "Ochre service is not installed."
        }
    );
}

// ---- service.env --------------------------------------------------------------------------

/// `service.env` as Node's `util.parseEnv` reads it (T3's launcher): `KEY=VALUE` lines, `#`
/// comments, an optional `export`, values literal with no expansion, and a value in `'`, `"` or
/// a backtick running to its closing quote (across lines).
pub fn parse_env(text: &str) -> Vec<(String, String)> {
    let text = text.replace("\r\n", "\n");
    let mut out = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let line_end = text[at..].find('\n').map_or(text.len(), |n| at + n);
        let line = text[at..line_end].trim_start();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let next = line_end + 1;
        if line.is_empty() || line.starts_with('#') {
            at = next;
            continue;
        }
        let Some(eq) = line.find('=') else {
            at = next;
            continue;
        };
        let key = line[..eq].trim().to_owned();
        // `line` is a suffix of the text up to `line_end`.
        let value_at = line_end - line.len() + eq + 1;
        let value = &text[value_at..line_end];
        let value_at = value_at + (value.len() - value.trim_start_matches([' ', '\t']).len());
        let quote = text[value_at..]
            .chars()
            .next()
            .filter(|c| matches!(c, '\'' | '"' | '`'));
        if let Some(q) = quote
            && let Some(close) = text[value_at + 1..].find(q)
        {
            let body = &text[value_at + 1..value_at + 1 + close];
            out.push((key, body.to_owned()));
            let after = value_at + 1 + close + 1;
            at = text[after..]
                .find('\n')
                .map_or(text.len(), |n| after + n + 1);
            continue;
        }
        let plain = text[value_at..line_end].split('#').next().unwrap_or("");
        out.push((key, plain.trim().to_owned()));
        at = next;
    }
    out
}

/// Whether two names are one variable, which only Windows says of `Path` and `PATH`.
fn same_name(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// The environment the owner gets: what the task started the launcher with, plus `service.env`
/// entries other than the names the launcher manages.
pub fn service_environment(home: &Path, inherited: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut env = inherited;
    let Ok(text) = std::fs::read_to_string(home.join(SERVICE_ENV_FILE)) else {
        return env;
    };
    for (key, value) in parse_env(&text) {
        let valid = !key.is_empty()
            && key
                .chars()
                .enumerate()
                .all(|(i, c)| c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit()));
        if valid && !MANAGED_ENV_NAMES.iter().any(|n| same_name(n, &key)) {
            env.retain(|(k, _)| !same_name(k, &key));
            env.push((key, value));
        }
    }
    env
}

// ---- The launcher the task runs ------------------------------------------------------------

const LOG_MAX_BYTES: u64 = 10 * 1024 * 1024;

/// A log over 10 MiB moves to `.1` and starts over.
pub fn bound_log(log: &Path) {
    if std::fs::metadata(log).is_ok_and(|m| m.len() > LOG_MAX_BYTES) {
        let archive = PathBuf::from(format!("{}.1", log.display()));
        let _ = std::fs::copy(log, &archive);
        let _ = std::fs::File::create(log);
    }
}

/// Runs `ochre serve` for `home` until the console closes: one launcher per data directory
/// (its lock says so), the owner started again when it exits.
pub async fn launcher(home: PathBuf, log: Option<PathBuf>) -> anyhow::Result<()> {
    use tokio::process::Command;

    std::fs::create_dir_all(home.join("runtime"))?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join("runtime").join(LAUNCHER_LOCK_FILE))?;
    if lock.try_lock().is_err() {
        // The repeating trigger starts the task each minute; one launcher is enough.
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        lock.set_len(0)?;
        writeln!(&lock, "{}", std::process::id())?;
    }
    // Valid while this process lives, also inside an AppImage: this process keeps its mount.
    let exe = std::env::current_exe()?;
    let mut stop = stop_signal()?;
    loop {
        if let Some(log) = &log {
            bound_log(log);
        }
        let output = match &log {
            Some(log) => Some(
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(log)?,
            ),
            None => None,
        };
        let mut env: Vec<(String, String)> = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect();
        env.retain(|(k, _)| !same_name(k, "OCHRE_HOME"));
        let mut env = service_environment(&home, env);
        env.push(("OCHRE_HOME".to_owned(), home.display().to_string()));
        env.push(("OCHRE_SERVICE_LAUNCHER".to_owned(), "1".to_owned()));
        let mut cmd = Command::new(&exe);
        cmd.arg("serve")
            .env_clear()
            .envs(env)
            // It lies in the same AppImage, and has to know.
            .envs(ochre_engine::clean_env::image_vars().iter().cloned())
            .stdin(std::process::Stdio::null());
        match output {
            Some(file) => {
                cmd.stdout(file.try_clone()?).stderr(file);
            }
            None => {
                cmd.stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
            }
        }
        let mut child = cmd.spawn().context("starting `ochre serve`")?;
        let started = Instant::now();
        tokio::select! {
            status = child.wait() => {
                let code = status.ok().and_then(|s| s.code());
                tracing::warn!(?code, "ochre serve exited; starting it again");
                // A refused managed policy will not get better by hammering it.
                let wait = if code == Some(i32::from(ochre_engine::policy::EXIT_CODE_MANAGED_POLICY)) {
                    60
                } else if started.elapsed() < Duration::from_secs(30) {
                    15
                } else {
                    5
                };
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(wait)) => {}
                    () = stop.recv() => return Ok(()),
                }
            }
            () = stop.recv() => {
                // The console closing reaches the owner too, which stops itself, and a signal is
                // passed on; give it a moment, then end it.
                #[cfg(unix)]
                if let Some(pid) = child.id() {
                    ochre_os::terminate(pid);
                }
                let grace = Duration::from_secs(if cfg!(windows) { 8 } else { 20 });
                if tokio::time::timeout(grace, child.wait()).await.is_err() {
                    let _ = child.kill().await;
                }
                return Ok(());
            }
        }
    }
}

/// Resolves when the console host that started the launcher is gone: Task Scheduler's `/End`
/// kills the headless `conhost.exe` without telling the programs on it, so the launcher watches
/// its parent.
#[cfg(windows)]
async fn parent_gone() {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let me = Pid::from_u32(std::process::id());
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[me]),
        true,
        ProcessRefreshKind::nothing(),
    );
    let Some(parent) = system.process(me).and_then(|p| p.parent()) else {
        return std::future::pending().await;
    };
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[parent]),
        true,
        ProcessRefreshKind::nothing(),
    );
    let Some(born) = system.process(parent).map(sysinfo::Process::start_time) else {
        return std::future::pending().await;
    };
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[parent]),
            true,
            ProcessRefreshKind::nothing(),
        );
        if system
            .process(parent)
            .is_none_or(|p| p.start_time() != born)
        {
            return;
        }
    }
}

/// Resolves when the console closes, the user logs off or Ctrl+C arrives.
#[cfg(windows)]
struct StopSignal {
    close: tokio::signal::windows::CtrlClose,
    shutdown: tokio::signal::windows::CtrlShutdown,
    logoff: tokio::signal::windows::CtrlLogoff,
}

#[cfg(windows)]
impl StopSignal {
    async fn recv(&mut self) {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            () = parent_gone() => {}
            _ = self.close.recv() => {}
            _ = self.shutdown.recv() => {}
            _ = self.logoff.recv() => {}
        }
    }
}

#[cfg(windows)]
fn stop_signal() -> anyhow::Result<StopSignal> {
    Ok(StopSignal {
        close: tokio::signal::windows::ctrl_close()?,
        shutdown: tokio::signal::windows::ctrl_shutdown()?,
        logoff: tokio::signal::windows::ctrl_logoff()?,
    })
}

/// systemd stops its units itself; one that a desktop started hears of the logout.
#[cfg(unix)]
fn stop_signal() -> anyhow::Result<crate::stop::Stop> {
    let stop = crate::stop::Stop::listen()?;
    Ok(if std::env::var_os("INVOCATION_ID").is_none() {
        stop.with_session_end()
    } else {
        stop
    })
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests;
#[cfg(test)]
mod tests;
