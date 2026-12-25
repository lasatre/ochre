//! The background service on Windows: a task of Task Scheduler.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};

use super::{
    Output, Plan, Problem, Runner, Status, launcher_running, same_dir, wait_for_launcher_exit,
};

const TASK_FILE: &str = "ochre-task.xml";
/// `schtasks /Query /HRESULT` prints this when the task is not registered.
pub(super) const TASK_NOT_FOUND_HRESULT: u32 = 0x8007_0002;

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

/// Windows paths cannot contain `"`; only backslashes before the closing quote need doubling.
pub(super) fn quote_argument(value: &str) -> String {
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

pub struct Manager<'a> {
    pub runner: &'a dyn Runner,
    pub session: Session,
    /// How long a stop waits for the launcher to exit.
    pub stop_timeout: Duration,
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

#[cfg(windows)]
pub fn run(cmd: &super::ServiceCmd) -> anyhow::Result<()> {
    use super::ServiceCmd;
    let plan = Plan::new(ochre_engine::clean_env::stable_exe()?, cmd.home());
    let manager = Manager {
        runner: &super::SystemRunner,
        session: Session::from_env()?,
        stop_timeout: Duration::from_secs(120),
    };
    match cmd {
        ServiceCmd::Install { .. } => super::say_installed(manager.install(&plan)?, &plan),
        ServiceCmd::Status { .. } => println!("{}", super::format_status(&manager.status(&plan)?)),
        ServiceCmd::Restart { .. } => super::say_restarted(manager.restart(&plan)?),
        ServiceCmd::Uninstall { .. } => super::say_removed(manager.uninstall(&plan)?),
    }
    Ok(())
}
