#![expect(clippy::unwrap_used, reason = "tests")]

use std::cell::RefCell;

use super::windows::{Manager, Session, TASK_NOT_FOUND_HRESULT, quote_argument};
use super::*;

struct Fake {
    calls: RefCell<Vec<Vec<String>>>,
    registered: RefCell<bool>,
}

impl Runner for Fake {
    fn run(&self, _program: &Path, args: &[String]) -> std::io::Result<Output> {
        self.calls.borrow_mut().push(args.to_vec());
        let verb = args[0].as_str();
        match verb {
            "/Create" => *self.registered.borrow_mut() = true,
            "/Delete" => *self.registered.borrow_mut() = false,
            _ => {}
        }
        let registered = *self.registered.borrow();
        let code = match verb {
            "/Query" if !registered => {
                if args.contains(&"/HRESULT".to_owned()) {
                    TASK_NOT_FOUND_HRESULT as i32
                } else {
                    1
                }
            }
            "/Delete" | "/Change" | "/End" if !registered => 1,
            _ => 0,
        };
        Ok(Output {
            code,
            stdout: "<Task><Settings></Settings></Task>".into(),
            stderr: String::new(),
        })
    }
}

fn setup() -> (tempfile::TempDir, Session, Plan) {
    let dir = tempfile::tempdir().unwrap();
    let session = Session {
        local_app_data: dir.path().join("lad"),
        user_id: "PC\\me".into(),
        task_name: "ochre-test".into(),
        system_root: "C:\\Windows".into(),
    };
    let plan = Plan::new("C:\\Ochre\\ochre.exe".into(), dir.path().join("home"));
    (dir, session, plan)
}

// The path of `conhost.exe` is joined, which only Windows does with `\`.
#[cfg(windows)]
#[test]
fn the_task_runs_the_launcher_windowless_at_logon_and_each_minute() {
    use super::windows::{decode_unit, encode_task, render_task, task_is_disabled, unit_base_dir};
    let (_d, session, plan) = setup();
    let xml = render_task(&plan, &session);
    assert!(xml.contains("<LogonTrigger>"));
    assert!(xml.contains("<Interval>PT1M</Interval>"));
    assert!(xml.contains("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"));
    assert!(xml.contains("<Command>C:\\Windows\\System32\\conhost.exe</Command>"));
    assert!(
        xml.contains("--headless \"C:\\Ochre\\ochre.exe\" \"__service-launcher\" \"--base-dir\"")
    );
    assert_eq!(
        unit_base_dir(&xml).unwrap(),
        plan.home.display().to_string()
    );
    let bytes = encode_task(&xml);
    assert_eq!(&bytes[..2], &[0xff, 0xfe]);
    assert_eq!(
        decode_unit(&bytes),
        format!("\u{feff}{xml}").trim_start_matches('\u{feff}')
    );
    assert!(!task_is_disabled(&xml));
    assert!(task_is_disabled(
        "<Settings><Enabled>false</Enabled></Settings>"
    ));
}

#[test]
fn a_backslash_at_the_end_does_not_escape_the_quote() {
    assert_eq!(quote_argument("C:\\dir\\"), "\"C:\\dir\\\\\"");
}

#[test]
fn install_status_restart_and_uninstall_drive_schtasks() {
    let (_d, session, plan) = setup();
    let fake = Fake {
        calls: RefCell::default(),
        registered: RefCell::new(false),
    };
    let manager = Manager {
        runner: &fake,
        session,
        stop_timeout: Duration::from_secs(1),
    };
    assert!(!manager.status(&plan).unwrap().installed);
    assert!(format_status(&manager.status(&plan).unwrap()).contains("Status: not installed"));
    assert!(!manager.restart(&plan).unwrap());
    assert!(!manager.uninstall(&plan).unwrap());

    assert!(!manager.install(&plan).unwrap());
    let calls = fake.calls.borrow().clone();
    assert!(
        calls
            .iter()
            .any(|c| c[0] == "/Create" && c.contains(&"/F".to_owned()))
    );
    assert_eq!(calls.last().unwrap()[0], "/Run");
    let status = manager.status(&plan).unwrap();
    assert!(status.installed && status.current);
    // No launcher holds its lock in the temp home.
    assert!(status.problems.contains(&Problem::ServiceStopped));
    let text = format_status(&status);
    assert!(text.contains("installed · ochre@"), "{text}");
    assert!(text.contains("[service-stopped]"));

    assert!(manager.restart(&plan).unwrap());
    assert!(
        fake.calls
            .borrow()
            .iter()
            .any(|c| c.contains(&"/ENABLE".to_owned()))
    );
    assert!(manager.install(&plan).unwrap());

    let other = Plan::new(plan.exe.clone(), plan.home.with_file_name("other"));
    let err = manager.install(&other).unwrap_err().to_string();
    assert!(err.contains("serves"), "{err}");
    assert!(manager.status(&other).unwrap().other_base_dir.is_some());

    assert!(manager.uninstall(&plan).unwrap());
    assert!(!manager.session.unit_path().exists());
    assert!(!manager.status(&plan).unwrap().installed);
}

#[test]
fn a_launcher_lock_means_the_service_runs() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!launcher_running(dir.path()));
    std::fs::create_dir_all(dir.path().join("runtime")).unwrap();
    let file = std::fs::File::create(dir.path().join("runtime").join(LAUNCHER_LOCK_FILE)).unwrap();
    assert!(!launcher_running(dir.path()));
    file.try_lock().unwrap();
    assert!(launcher_running(dir.path()));
}

#[test]
fn service_env_is_literal_and_cannot_override_managed_names() {
    let text = "# comment\nA=1\nexport B = two words # note\nC=\"x # y\"\nD='multi\nline'\nPATH=evil\nOCHRE_HOME=evil\n9bad=1\nE=`q`\n";
    let parsed = parse_env(text);
    let get = |k: &str| parsed.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    assert_eq!(get("A"), Some("1"));
    assert_eq!(get("B"), Some("two words"));
    assert_eq!(get("C"), Some("x # y"));
    assert_eq!(get("D"), Some("multi\nline"));
    assert_eq!(get("E"), Some("q"));
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(SERVICE_ENV_FILE), text).unwrap();
    let env = service_environment(
        dir.path(),
        vec![
            ("PATH".into(), "good".into()),
            ("OCHRE_HOME".into(), "h".into()),
        ],
    );
    let value = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    assert_eq!(value("PATH"), Some("good"));
    assert_eq!(value("OCHRE_HOME"), Some("h"));
    assert_eq!(value("A"), Some("1"));
    assert_eq!(value("9bad"), None);
}
