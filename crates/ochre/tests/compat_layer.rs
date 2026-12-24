//! What Ochre hands to the programs it starts (T3 #63293).
#![cfg(windows)]
#![expect(clippy::unwrap_used, reason = "tests")]

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// The variable as the process `pid` has it, which is what its children get.
fn layers_of(pid: u32) -> Option<String> {
    let mut system = System::new();
    let pid = Pid::from_u32(pid);
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_environ(UpdateKind::Always),
    );
    system
        .process(pid)?
        .environ()
        .iter()
        .find_map(|v| Some(v.to_str()?.strip_prefix("__COMPAT_LAYER=")?.to_owned()))
}

#[test]
fn windows_health_detector_stays_out_of_what_ochre_starts() {
    let home = tempfile::tempdir().unwrap();
    let mut owner = Command::new(env!("CARGO_BIN_EXE_ochre"))
        .arg("serve")
        .env("OCHRE_HOME", home.path())
        .env("OCHRE_CLAUDE_BIN", "ochre-no-such-claude")
        .env("OCHRE_GH_BIN", "ochre-no-such-gh")
        .env("OCHRE_GLAB_BIN", "ochre-no-such-glab")
        .env("OCHRE_MODEL_MANIFEST_URL", "off")
        .env("__COMPAT_LAYER", "HIGHDPIAWARE DetectorsAppHealth")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let endpoint = home.path().join("endpoint.json");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !endpoint.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let started = endpoint.exists();
    let layers = layers_of(owner.id());
    let _ = owner.kill();
    let _ = owner.wait();
    assert!(started, "the owner never started");
    // Windows writes the names its own way.
    let layers = layers.map(|l| l.to_ascii_uppercase());
    assert_eq!(layers.as_deref(), Some("HIGHDPIAWARE"));
}
