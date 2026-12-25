//! The real Task Scheduler, with a throwaway task name and data directory. Skipped unless
//! `OCHRE_TEST_SCHTASKS=1`; the task is removed whatever happens.
#![cfg(windows)]
#![expect(clippy::unwrap_used, reason = "tests")]

use std::time::{Duration, Instant};

use ochre::service::windows::{Manager, Session};
use ochre::service::{Plan, SystemRunner, launcher_running};

struct Cleanup<'a>(&'a Manager<'a>, &'a Plan);

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        let _ = self.0.uninstall(self.1);
        // Only the owner this home started, and only if it is the binary under test.
        if let Ok(text) = std::fs::read_to_string(self.1.home.join("endpoint.json"))
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
            && let Some(pid) = v["pid"].as_u64()
        {
            let _ = std::process::Command::new("taskkill")
                .args(["/F", "/PID", &pid.to_string()])
                .output();
        }
    }
}

fn wait(what: &str, mut ok: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !ok() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[test]
fn a_real_task_installs_runs_restarts_and_goes_away() {
    if std::env::var_os("OCHRE_TEST_SCHTASKS").is_none() || !cfg!(windows) {
        eprintln!("skipped: set OCHRE_TEST_SCHTASKS=1 to register a temporary scheduled task");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::from_env().unwrap();
    session.task_name = format!("ochre-test-{}", uuid_like());
    session.local_app_data = dir.path().join("lad");
    let plan = Plan::new(
        std::path::PathBuf::from(env!("CARGO_BIN_EXE_ochre")),
        dir.path().join("home"),
    );
    std::fs::create_dir_all(&plan.home).unwrap();
    // The task's owner gets no variables from here: this keeps it from asking for a model list.
    std::fs::write(
        plan.home.join("settings.json"),
        r#"{"provider_update_checks":false}"#,
    )
    .unwrap();
    let manager = Manager {
        runner: &SystemRunner,
        session,
        stop_timeout: Duration::from_secs(60),
    };
    let _cleanup = Cleanup(&manager, &plan);

    assert!(!manager.status(&plan).unwrap().installed);
    manager.install(&plan).unwrap();
    wait("the launcher", || launcher_running(&plan.home));
    wait("the owner's endpoint", || {
        plan.home.join("endpoint.json").exists()
    });
    let status = manager.status(&plan).unwrap();
    assert!(status.installed && status.current && status.problems.is_empty());

    assert!(manager.restart(&plan).unwrap());
    wait("the launcher after a restart", || {
        launcher_running(&plan.home)
    });

    assert!(manager.uninstall(&plan).unwrap());
    assert!(!launcher_running(&plan.home));
    assert!(!manager.status(&plan).unwrap().installed);
}

fn uuid_like() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
    )
}
