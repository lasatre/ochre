//! `ochre over-ssh`, the far end of a machine over SSH: whose Ochre it uses, and when one it
//! started ends. A program stands in for `ssh` and runs the real command here, on a throwaway
//! home.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_client::machines::{Machine, Machines, Me, Terms};
use ochre_client::ssh::{Cancel, Programs, Target, Tunnels};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const UNUSED_MS: u64 = 1500;

fn env(there: &Path) -> Vec<(&'static str, String)> {
    vec![
        ("OCHRE_HOME", there.to_str().unwrap().to_owned()),
        // Never reach a real agent CLI or forge from a test.
        ("OCHRE_CLAUDE_BIN", "ochre-no-such-claude".into()),
        ("OCHRE_GH_BIN", "ochre-no-such-gh".into()),
        ("OCHRE_GLAB_BIN", "ochre-no-such-glab".into()),
        ("OCHRE_MODEL_MANIFEST_URL", "off".into()),
        ("OCHRE_UNUSED_AFTER_MS", UNUSED_MS.to_string()),
    ]
}

fn fake_ssh() -> PathBuf {
    let name = format!("ochre-fake-ssh{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .unwrap()
        .ancestors()
        .skip(1)
        .map(|dir| dir.join(&name))
        .find(|path| path.exists())
        .expect("ochre-fake-ssh is built with the workspace")
}

/// Pairs with the Ochre of `there`. The tunnel lives as long as what this returns.
fn pair(runtime: &tokio::runtime::Runtime, here: &Path, there: &Path) -> (Machines, Machine) {
    let ssh = here.join(format!("ssh{}", std::env::consts::EXE_SUFFIX));
    ochre_testdir::copy_program(fake_ssh(), &ssh).unwrap();
    let env: serde_json::Map<String, Value> = env(there)
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.into()))
        .collect();
    let plan = json!({"run": [env!("CARGO_BIN_EXE_ochre"), "over-ssh"], "env": env});
    std::fs::write(ssh.with_extension("json"), plan.to_string()).unwrap();
    let programs = Programs {
        askpass: ssh.clone(),
        ssh,
    };
    let tunnels = Tunnels::new(programs, runtime.handle().clone());
    let machines = Machines::with_tunnels(&here.join("home"), tunnels);
    let me = Me {
        home_id: "this-computer".into(),
        label: None,
    };
    let target = Target::parse("box", "").unwrap();
    let paired = machines.pair_over_ssh(&target, &me, &Terms::default(), 1, &Cancel::default());
    (machines, paired.unwrap())
}

fn port(there: &Path) -> Option<u16> {
    let text = std::fs::read(there.join("endpoint.json")).ok()?;
    let endpoint: Value = serde_json::from_slice(&text).ok()?;
    endpoint["port"].as_u64()?.try_into().ok()
}

fn answers(port: u16) -> bool {
    std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
}

fn wait(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn an_ochre_it_started_ends_when_nobody_uses_it() {
    let (here, there) = (
        ochre_testdir::tempdir().unwrap(),
        ochre_testdir::tempdir().unwrap(),
    );
    let runtime = runtime();
    let (machines, machine) = pair(&runtime, here.path(), there.path());
    let port = port(there.path()).unwrap();
    let client = machines.connect(&machine.key, runtime.handle(), Default::default());
    runtime.block_on(client.synced());
    std::thread::sleep(Duration::from_millis(UNUSED_MS * 2));
    assert!(answers(port), "a window uses it");

    drop((client, machines));
    wait("it ends", || !answers(port));
}

#[test]
fn an_ochre_that_was_there_is_used_and_goes_on() {
    let (here, there) = (
        ochre_testdir::tempdir().unwrap(),
        ochre_testdir::tempdir().unwrap(),
    );
    let mut owner = Command::new(env!("CARGO_BIN_EXE_ochre"))
        .arg("serve")
        .envs(env(there.path()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait("it starts", || port(there.path()).is_some_and(answers));
    let before = port(there.path());

    let runtime = runtime();
    let (machines, _) = pair(&runtime, here.path(), there.path());
    let after = port(there.path());
    drop(machines);
    std::thread::sleep(Duration::from_millis(UNUSED_MS * 2));
    let runs = owner.try_wait().unwrap().is_none();
    let _ = owner.kill();
    let _ = owner.wait();
    assert_eq!(before, after);
    assert!(runs, "nobody stops it");
}
