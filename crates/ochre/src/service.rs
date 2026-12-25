//! `ochre service install|status|restart|uninstall` (T3's `t3 service`, its Windows Task
//! Scheduler path in `apps/server/src/cloud/bootService.ts`): Ochre's headless owner (`ochre
//! serve`) as a background task that starts at logon, runs windowless, and starts again when it
//! exits. The task runs `conhost.exe --headless ochre.exe __service-launcher`, which keeps one
//! owner running and gives it the entries of `<home>/service.env`.
//!
//! The owner holds the data directory exclusively (ADR-007), as any CLI-started owner does: while
//! the service runs, the desktop window cannot start on the same data directory.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use clap::Subcommand;

pub const LAUNCHER_LOCK_FILE: &str = "service-launcher.lock";
pub const SERVICE_ENV_FILE: &str = "service.env";
pub const LOG_FILE: &str = "boot-service.log";
const TASK_FILE: &str = "ochre-task.xml";
/// `schtasks /Query /HRESULT` prints this when the task is not registered.
const TASK_NOT_FOUND_HRESULT: u32 = 0x8007_0002;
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

// ---- Task Scheduler ---------------------------------------------------------------------

/// The account and folders the task is registered with.
#[derive(Clone, Debug)]
pub struct Session {
    pub local_app_data: PathBuf,
    /// `DOMAIN\user`: the account whose logon starts the task.
    pub user_id: String,
    pub task_name: String,
    pub system_root: PathBuf,
}

/// T3's `serviceTaskName`.
pub fn task_name(domain: &str, user: &str) -> String {
    format!("ochre-{domain}-{user}")
}

impl Session {
    pub fn from_env() -> anyhow::Result<Self> {
        let var = |name: &str| std::env::var(name).unwrap_or_default();
        let (domain, user) = (var("USERDOMAIN"), var("USERNAME"));
        let local_app_data = var("LOCALAPPDATA");
        if local_app_data.is_empty() || user.is_empty() {
            bail!("LOCALAPPDATA and USERNAME are needed to register the task");
        }
        let root = [var("SystemRoot"), var("windir")]
            .into_iter()
            .find(|v| !v.is_empty())
            .unwrap_or_else(|| "C:\\Windows".to_owned());
        Ok(Self {
            local_app_data: local_app_data.into(),
            user_id: format!("{domain}\\{user}"),
            task_name: task_name(&domain, &user),
            system_root: root.into(),
        })
    }

    /// Task Scheduler keeps its own copy; this one lets status and repair read the task back.
    pub fn unit_path(&self) -> PathBuf {
        self.local_app_data.join("ochre").join(TASK_FILE)
    }

    fn schtasks(&self) -> PathBuf {
        self.system_root.join("System32").join("schtasks.exe")
    }

    fn conhost(&self) -> PathBuf {
        self.system_root.join("System32").join("conhost.exe")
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

/// Windows paths cannot contain `"`; only backslashes before the closing quote need doubling.
fn quote_argument(value: &str) -> String {
    let trailing = value.len() - value.trim_end_matches('\\').len();
    format!("\"{value}{}\"", "\\".repeat(trailing))
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn unescape_xml(value: &str) -> String {
    value
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// T3's `renderBootServiceTask`. Task Scheduler can neither set variables nor redirect output, so
/// the launcher takes them as flags. A console program started by a task opens a window unless a
/// headless console hosts it. No XML declaration: the file is written as UTF-16LE with a BOM.
pub fn render_task(plan: &Plan, session: &Session) -> String {
    let launcher_arguments = [
        plan.exe.display().to_string().as_str(),
        "__service-launcher",
        "--base-dir",
        &plan.home.display().to_string(),
        "--log-file",
        &plan.log_path.display().to_string(),
    ]
    .iter()
    .map(|a| quote_argument(a))
    .collect::<Vec<_>>()
    .join(" ");
    let user = escape_xml(&session.user_id);
    // conhost reports exit code 0 whatever the launcher returns, so restart-on-failure never
    // fires. A repeating trigger with IgnoreNew starts the task again within a minute instead.
    // Priority 5 is normal; the default 7 runs below it.
    [
        r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">"#
            .to_owned(),
        "  <RegistrationInfo>".to_owned(),
        "    <Description>Ochre background service</Description>".to_owned(),
        "  </RegistrationInfo>".to_owned(),
        "  <Triggers>".to_owned(),
        "    <LogonTrigger>".to_owned(),
        format!("      <UserId>{user}</UserId>"),
        "    </LogonTrigger>".to_owned(),
        "    <TimeTrigger>".to_owned(),
        "      <StartBoundary>2000-01-01T00:00:00</StartBoundary>".to_owned(),
        "      <Repetition>".to_owned(),
        "        <Interval>PT1M</Interval>".to_owned(),
        "      </Repetition>".to_owned(),
        "    </TimeTrigger>".to_owned(),
        "  </Triggers>".to_owned(),
        "  <Principals>".to_owned(),
        r#"    <Principal id="Author">"#.to_owned(),
        format!("      <UserId>{user}</UserId>"),
        "      <LogonType>InteractiveToken</LogonType>".to_owned(),
        "      <RunLevel>LeastPrivilege</RunLevel>".to_owned(),
        "    </Principal>".to_owned(),
        "  </Principals>".to_owned(),
        "  <Settings>".to_owned(),
        "    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>".to_owned(),
        "    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>".to_owned(),
        "    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>".to_owned(),
        "    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>".to_owned(),
        "    <Priority>5</Priority>".to_owned(),
        "  </Settings>".to_owned(),
        r#"  <Actions Context="Author">"#.to_owned(),
        "    <Exec>".to_owned(),
        format!(
            "      <Command>{}</Command>",
            escape_xml(&session.conhost().display().to_string())
        ),
        format!(
            "      <Arguments>--headless {}</Arguments>",
            escape_xml(&launcher_arguments)
        ),
        format!(
            "      <WorkingDirectory>{}</WorkingDirectory>",
            escape_xml(&plan.home.display().to_string())
        ),
        "    </Exec>".to_owned(),
        "  </Actions>".to_owned(),
        "</Task>".to_owned(),
        String::new(),
    ]
    .join("\n")
}

/// schtasks reads undeclared XML in the ANSI code page, but UTF-16LE with a BOM as written.
pub fn encode_task(xml: &str) -> Vec<u8> {
    std::iter::once('\u{feff}')
        .chain(xml.chars())
        .flat_map(|c| {
            let mut buf = [0u16; 2];
            c.encode_utf16(&mut buf)
                .iter()
                .flat_map(|u| u.to_le_bytes())
                .collect::<Vec<u8>>()
        })
        .collect()
}

/// A unit file's text: UTF-16LE task files have a BOM, anything else is UTF-8.
pub fn decode_unit(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xff, 0xfe]) {
        let (pairs, _) = bytes[2..].as_chunks::<2>();
        let units: Vec<u16> = pairs.iter().map(|c| u16::from_le_bytes(*c)).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

/// Whether Task Scheduler's copy of a task is disabled as a whole, not one of its triggers.
pub fn task_is_disabled(xml: &str) -> bool {
    xml.find("<Settings>")
        .and_then(|start| {
            xml[start..]
                .find("</Settings>")
                .map(|end| &xml[start..start + end])
        })
        .is_some_and(|settings| settings.contains("<Enabled>false</Enabled>"))
}

/// The data directory a unit serves, from its `--base-dir` argument.
pub fn unit_base_dir(unit: &str) -> Option<String> {
    let start = unit.find("<Arguments>")? + "<Arguments>".len();
    let end = unit[start..].find("</Arguments>")? + start;
    let arguments = unescape_xml(&unit[start..end]);
    let after = arguments.split_once(" \"--base-dir\" \"")?.1;
    let value = after.split_once('"')?.0;
    Some(value.replace("\\\\", "\\"))
}

// ---- Running schtasks ---------------------------------------------------------------------

#[derive(Debug)]
pub struct Output {
    pub code: i32,
    pub stdout: String,
}

/// Runs the Windows commands, so tests can answer for them.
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

pub struct Manager<'a> {
    pub runner: &'a dyn Runner,
    pub session: Session,
    /// How long a stop waits for the launcher to exit.
    pub stop_timeout: Duration,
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

impl Manager<'_> {
    fn schtasks(&self, args: &[&str]) -> anyhow::Result<Output> {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        self.runner
            .run(&self.session.schtasks(), &args)
            .with_context(|| "running schtasks.exe")
    }

    fn task(&self) -> [&str; 2] {
        ["/TN", &self.session.task_name].map(|s| s)
    }

    fn step(&self, step: &str, args: &[&str]) -> anyhow::Result<()> {
        let out = self.schtasks(args)?;
        if out.code != 0 {
            bail!("{step} failed (schtasks exit code {})", out.code);
        }
        Ok(())
    }

    fn registered_xml(&self) -> Option<String> {
        let [flag, name] = self.task();
        let out = self.schtasks(&["/Query", flag, name, "/XML"]).ok()?;
        (out.code == 0).then_some(out.stdout)
    }

    /// Runs a command that changes the task; a task that is not registered has nothing to change.
    fn change(&self, step: &str, args: &[&str]) -> anyhow::Result<()> {
        let out = self.schtasks(args)?;
        if out.code == 0 {
            return Ok(());
        }
        let [flag, name] = self.task();
        let query = self.schtasks(&["/Query", flag, name, "/HRESULT"])?;
        if query.code as u32 == TASK_NOT_FOUND_HRESULT {
            return Ok(());
        }
        bail!("{step} failed (schtasks exit code {})", out.code)
    }

    /// Disables the task, or the repeating trigger restarts a service that should stay stopped;
    /// then ends it and waits for the launcher to exit, which Task Scheduler does not.
    fn stop(&self, home: &Path) -> anyhow::Result<()> {
        let [flag, name] = self.task();
        self.change(
            "disabling the scheduled task",
            &["/Change", flag, name, "/DISABLE"],
        )?;
        let _ = self.schtasks(&["/End", flag, name]);
        if !wait_for_launcher_exit(home, self.stop_timeout) {
            bail!("stopping the installed service timed out");
        }
        Ok(())
    }

    /// The home the registered unit serves, or `home` when none is known.
    fn served_home(&self, home: &Path) -> PathBuf {
        std::fs::read(self.session.unit_path())
            .ok()
            .and_then(|b| unit_base_dir(&decode_unit(&b)))
            .map_or_else(|| home.to_path_buf(), PathBuf::from)
    }

    pub fn status(&self, plan: &Plan) -> anyhow::Result<Status> {
        let unit_path = self.session.unit_path();
        let existing = std::fs::read(&unit_path).ok().map(|b| decode_unit(&b));
        let registered = self.registered_xml();
        let installed = registered.is_some();
        let other_base_dir = existing
            .as_deref()
            .and_then(unit_base_dir)
            .filter(|dir| !same_dir(dir, &plan.home));
        let current = installed
            && other_base_dir.is_none()
            && existing.as_deref() == Some(render_task(plan, &self.session).as_str());
        let mut problems = Vec::new();
        if installed && other_base_dir.is_none() {
            if registered.as_deref().is_none_or(task_is_disabled) {
                problems.push(Problem::ServiceDisabled);
            }
            if !launcher_running(&plan.home) {
                problems.push(Problem::ServiceStopped);
            }
        }
        Ok(Status {
            installed,
            current,
            other_base_dir,
            problems,
            unit_path,
            log_path: plan.log_path.clone(),
        })
    }

    /// Installs, or repairs, and starts. Returns whether a service was installed before.
    pub fn install(&self, plan: &Plan) -> anyhow::Result<bool> {
        let unit_path = self.session.unit_path();
        let existing = std::fs::read(&unit_path).ok().map(|b| decode_unit(&b));
        // The unit is per user. Rewriting one that serves another home moves the service onto
        // this home's data, which looks like every thread vanished.
        if let Some(other) = existing
            .as_deref()
            .and_then(unit_base_dir)
            .filter(|dir| !same_dir(dir, &plan.home))
        {
            bail!(
                "The Ochre service on this machine serves {other}, not {}. Pass --home '{other}' to manage it, or run `ochre service uninstall --home '{other}'` first to move it; both data directories are kept.",
                plan.home.display()
            );
        }
        let previously = self.registered_xml().is_some();
        if previously {
            self.stop(&plan.home)?;
        }
        if let Some(parent) = unit_path.parent() {
            std::fs::create_dir_all(parent).with_context(|| parent.display().to_string())?;
        }
        if let Some(parent) = plan.log_path.parent() {
            std::fs::create_dir_all(parent).with_context(|| parent.display().to_string())?;
        }
        std::fs::write(&unit_path, encode_task(&render_task(plan, &self.session)))
            .with_context(|| unit_path.display().to_string())?;
        let [flag, name] = self.task();
        // Registration also enables the task.
        self.step(
            "registering the scheduled task",
            &[
                "/Create",
                "/XML",
                &unit_path.display().to_string(),
                flag,
                name,
                "/F",
            ],
        )?;
        self.step("starting the service", &["/Run", flag, name])?;
        Ok(previously)
    }

    /// Whether a service was there to restart.
    pub fn restart(&self, plan: &Plan) -> anyhow::Result<bool> {
        if self.registered_xml().is_none() {
            return Ok(false);
        }
        let home = self.served_home(&plan.home);
        self.stop(&home)?;
        let [flag, name] = self.task();
        self.step(
            "enabling the scheduled task",
            &["/Change", flag, name, "/ENABLE"],
        )?;
        self.step("starting the service", &["/Run", flag, name])?;
        Ok(true)
    }

    /// Whether a service was there to remove.
    pub fn uninstall(&self, plan: &Plan) -> anyhow::Result<bool> {
        let installed = self.registered_xml().is_some();
        let home = self.served_home(&plan.home);
        if installed {
            self.stop(&home)?;
        }
        let [flag, name] = self.task();
        self.change(
            "removing the scheduled task",
            &["/Delete", flag, name, "/F"],
        )?;
        let _ = std::fs::remove_file(self.session.unit_path());
        Ok(installed)
    }
}

fn same_dir(a: &str, b: &Path) -> bool {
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
    if !cfg!(windows) {
        bail!(
            "Background setup supports Windows with Task Scheduler; this machine reports '{}'.",
            std::env::consts::OS
        );
    }
    let home = cmd.home();
    let plan = Plan::new(ochre_engine::clean_env::stable_exe()?, home);
    let manager = Manager {
        runner: &SystemRunner,
        session: Session::from_env()?,
        stop_timeout: Duration::from_secs(120),
    };
    match cmd {
        ServiceCmd::Install { .. } => {
            let previously = manager.install(&plan)?;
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
        ServiceCmd::Status { .. } => println!("{}", format_status(&manager.status(&plan)?)),
        ServiceCmd::Restart { .. } => println!(
            "{}",
            if manager.restart(&plan)? {
                "Restarted the Ochre service."
            } else {
                "Ochre service is not installed."
            }
        ),
        ServiceCmd::Uninstall { .. } => println!(
            "{}",
            if manager.uninstall(&plan)? {
                "Removed the Ochre service."
            } else {
                "Ochre service is not installed."
            }
        ),
    }
    Ok(())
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
        if valid
            && !MANAGED_ENV_NAMES
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&key))
        {
            env.retain(|(k, _)| !k.eq_ignore_ascii_case(&key));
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
        let mut env: Vec<(String, String)> = std::env::vars().collect();
        env.retain(|(k, _)| !k.eq_ignore_ascii_case("OCHRE_HOME"));
        let mut env = service_environment(&home, env);
        env.push(("OCHRE_HOME".to_owned(), home.display().to_string()));
        env.push(("OCHRE_SERVICE_LAUNCHER".to_owned(), "1".to_owned()));
        let mut cmd = Command::new(&exe);
        cmd.arg("serve")
            .env_clear()
            .envs(env)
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
                // The console closing reaches the owner too, which stops itself; give it a
                // moment, then end it.
                if tokio::time::timeout(Duration::from_secs(8), child.wait()).await.is_err() {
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
struct StopSignal {
    #[cfg(windows)]
    close: tokio::signal::windows::CtrlClose,
    #[cfg(windows)]
    shutdown: tokio::signal::windows::CtrlShutdown,
    #[cfg(windows)]
    logoff: tokio::signal::windows::CtrlLogoff,
}

impl StopSignal {
    #[cfg(windows)]
    async fn recv(&mut self) {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            () = parent_gone() => {}
            _ = self.close.recv() => {}
            _ = self.shutdown.recv() => {}
            _ = self.logoff.recv() => {}
        }
    }

    #[cfg(not(windows))]
    async fn recv(&mut self) {
        let _ = tokio::signal::ctrl_c().await;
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

#[cfg(not(windows))]
fn stop_signal() -> anyhow::Result<StopSignal> {
    Ok(StopSignal {})
}

#[cfg(test)]
mod tests;
