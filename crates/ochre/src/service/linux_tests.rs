#![expect(clippy::unwrap_used, reason = "tests")]

use std::cell::{Cell, RefCell};

use super::linux::{Kind, Manager, render_autostart, render_unit};
use super::*;

/// `systemctl --user`, as far as the service uses it.
#[derive(Default)]
struct Fake {
    calls: RefCell<Vec<String>>,
    enabled: Cell<bool>,
    unreachable: bool,
}

impl Runner for Fake {
    fn run(&self, program: &Path, args: &[String]) -> std::io::Result<Output> {
        assert_eq!(program, Path::new("systemctl"));
        assert_eq!(args[0], "--user");
        self.calls.borrow_mut().push(args[1..].join(" "));
        match args[1].as_str() {
            "enable" => self.enabled.set(true),
            "disable" => self.enabled.set(false),
            _ => {}
        }
        let fails = self.unreachable || (args[1] == "is-enabled" && !self.enabled.get());
        Ok(Output {
            code: i32::from(fails),
            stdout: String::new(),
            stderr: String::new(),
        })
    }
}

fn plan(dir: &Path) -> Plan {
    Plan::new("/opt/Ochre App/ochre".into(), dir.join("home"))
}

fn manager<'a>(
    fake: &'a Fake,
    dir: &Path,
    booted: bool,
    start: &'a dyn Fn(&Plan) -> anyhow::Result<()>,
) -> Manager<'a> {
    Manager {
        runner: fake,
        config: dir.join("config"),
        booted,
        stop_timeout: Duration::from_secs(1),
        start,
    }
}

#[test]
fn the_unit_runs_the_launcher_and_keeps_odd_characters() {
    let plan = Plan::new(
        "/opt/100% $x/ochre".into(),
        "/home/me/a \"b\" $HOME %h".into(),
    );
    let unit = render_unit(&plan, "/bin:/x y", &[]);
    assert!(unit.contains(
        r#"ExecStart="/opt/100%% $x/ochre" "__service-launcher" "--base-dir" "/home/me/a \"b\" $$HOME %%h""#
    ), "{unit}");
    assert!(unit.contains("\nEnvironment=PATH=\"/bin:/x y\"\n"));
    assert!(unit.contains("\nKillMode=mixed\n") && unit.contains("\nRestart=always\n"));
    // An AppImage that has to extract itself is told so again.
    let unit = render_unit(&plan, "", &[("APPIMAGE_EXTRACT_AND_RUN", "1")]);
    assert!(unit.contains("\nEnvironment=APPIMAGE_EXTRACT_AND_RUN=\"1\"\n"));
    assert!(unit.contains("\nKillMode=control-group\n"));
    let entry = render_autostart(&plan, &[]);
    assert!(entry.contains("\nX-Ochre-Home=/home/me/a \"b\" $HOME %h\n"));
}

#[test]
fn install_status_restart_and_uninstall_drive_systemctl() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, plan) = (Fake::default(), plan(dir.path()));
    let never = |_: &Plan| panic!("systemd starts it");
    let manager = manager(&fake, dir.path(), true, &never);
    let unit = dir.path().join("config/systemd/user/ochre.service");
    assert!(!manager.status(&plan).installed);
    assert!(!manager.restart(&plan).unwrap() && !manager.uninstall(&plan).unwrap());

    assert_eq!(manager.install(&plan).unwrap(), (false, Kind::Systemd));
    assert_eq!(
        fake.calls.take(),
        [
            "show-environment",
            "daemon-reload",
            "enable ochre.service",
            "restart ochre.service"
        ]
    );
    let status = manager.status(&plan);
    assert!(status.installed && status.current);
    assert_eq!(status.unit_path, unit);
    // No launcher holds its lock in the temp home.
    assert_eq!(status.problems, [Problem::ServiceStopped]);
    fake.enabled.set(false);
    assert_eq!(manager.status(&plan).problems[0], Problem::ServiceDisabled);

    // Another shell's PATH is no reason to repair; another program is.
    let text = std::fs::read_to_string(&unit).unwrap();
    let path = text
        .lines()
        .find(|l| l.starts_with("Environment=PATH="))
        .unwrap();
    std::fs::write(&unit, text.replace(path, "Environment=PATH=\"/else\"")).unwrap();
    assert!(manager.status(&plan).current);
    let moved = Plan::new("/opt/new/ochre".into(), plan.home.clone());
    assert!(!manager.status(&moved).current);
    assert!(manager.install(&moved).unwrap().0);
    assert!(manager.status(&moved).current && manager.restart(&moved).unwrap());

    let other = Plan::new(plan.exe.clone(), dir.path().join("other"));
    let error = manager.install(&other).unwrap_err().to_string();
    assert!(error.contains("serves"), "{error}");
    assert!(manager.status(&other).other_base_dir.is_some());

    fake.calls.take();
    assert!(manager.uninstall(&plan).unwrap());
    assert_eq!(
        fake.calls.take(),
        [
            "stop ochre.service",
            "disable ochre.service",
            "daemon-reload"
        ]
    );
    assert!(!unit.exists());
}

#[test]
fn without_systemd_the_desktop_starts_it() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, plan) = (Fake::default(), plan(dir.path()));
    let started = Cell::new(0);
    let start = |_: &Plan| {
        started.set(started.get() + 1);
        Ok(())
    };
    let manager = manager(&fake, dir.path(), false, &start);
    assert_eq!(manager.install(&plan).unwrap(), (false, Kind::Autostart));
    let entry = dir.path().join("config/autostart/ochre-service.desktop");
    let text = std::fs::read_to_string(&entry).unwrap();
    assert!(
        text.contains(r#"Exec="/opt/Ochre App/ochre" __service-launcher --base-dir"#),
        "{text}"
    );
    assert!(manager.status(&plan).current);
    assert!(manager.restart(&plan).unwrap());
    assert_eq!(started.get(), 2);
    assert!(manager.uninstall(&plan).unwrap());
    assert!(!entry.exists() && fake.calls.borrow().is_empty());
}

#[test]
fn a_user_manager_that_does_not_answer_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake {
        unreachable: true,
        ..Fake::default()
    };
    let never = |_: &Plan| panic!("nothing starts");
    let manager = manager(&fake, dir.path(), true, &never);
    let error = manager.install(&plan(dir.path())).unwrap_err().to_string();
    assert!(error.contains("systemctl --user status"), "{error}");
    assert!(!dir.path().join("config").exists());
}
