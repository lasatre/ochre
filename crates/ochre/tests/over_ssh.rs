//! `ochre over-ssh`, the far end of a machine over SSH: whose Ochre it uses, and when one it
//! started ends. A program stands in for `ssh` and runs the real command here, on a throwaway
//! home.
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_client::machines::{Machine, Machines, Me, Terms};
use ochre_client::ssh::{Cancel, Programs, Target, Tunnels};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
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

fn endpoint(there: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(there.join("endpoint.json")).ok()?).ok()
}

fn port(there: &Path) -> Option<u16> {
    endpoint(there)?["port"].as_u64()?.try_into().ok()
}

/// Runs `ochre` on the home of `there`, with its input and output here.
fn ochre(there: &Path, args: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_ochre"))
        .args(args)
        .envs(env(there))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

/// The status of an answer to who holds the owner's token.
fn status(port: u16, token: &str, method: &str, path: &str) -> String {
    let mut to = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\
         Content-Length: 0\r\nConnection: close\r\n\r\n"
    );
    to.write_all(head.as_bytes()).unwrap();
    let mut answer = String::new();
    let _ = to.read_to_string(&mut answer);
    answer.split(' ').nth(1).unwrap_or_default().to_owned()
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

    // Only what paired computers may use is at the end of the tunnel.
    let token = endpoint(there.path()).unwrap()["token"].clone();
    let token = token.as_str().unwrap();
    let through = machines.remote(&machine.key).unwrap().address.port;
    assert_eq!(status(port, token, "GET", "/api/network"), "200");
    assert_eq!(status(through, token, "GET", "/api/network"), "401");
    assert_eq!(status(port, token, "POST", "/mcp"), "400");
    assert_eq!(status(through, token, "POST", "/mcp"), "404");

    std::thread::sleep(Duration::from_millis(UNUSED_MS * 2));
    assert!(answers(port), "a window uses it");

    drop((client, machines));
    wait("it ends", || !answers(port));
}

fn say(bridge: &mut ChildStdin, message: &Value) {
    writeln!(bridge, "{message}").unwrap();
}

fn hear(bridge: &mut BufReader<ChildStdout>) -> Value {
    let mut line = String::new();
    bridge.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

#[test]
fn an_agent_that_listens_uses_it_and_one_that_was_quiet_finds_another() {
    let there = ochre_testdir::tempdir().unwrap();
    let mut owner = ochre(there.path(), &["serve", "--while-used"]);
    wait("it starts", || port(there.path()).is_some_and(answers));
    let mut bridge = ochre(there.path(), &["mcp"]);
    let mut to = bridge.stdin.take().unwrap();
    let mut from = BufReader::new(bridge.stdout.take().unwrap());

    let stream = json!({"jsonrpc": "2.0", "id": 1, "method": "events/stream",
        "params": {"name": "thread.run_settled", "arguments": {}}});
    say(&mut to, &stream);
    assert!(hear(&mut from)["error"].is_null());
    std::thread::sleep(Duration::from_millis(UNUSED_MS * 2));
    assert!(owner.try_wait().unwrap().is_none(), "it is listened to");

    say(
        &mut to,
        &json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 1}}),
    );
    let before = port(there.path()).unwrap();
    wait("it ends", || !answers(before));
    owner.wait().unwrap();

    say(
        &mut to,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}),
    );
    let answer = hear(&mut from);
    assert_eq!((&answer["id"], &answer["error"]), (&json!(2), &Value::Null));
    drop(to);
    bridge.wait().unwrap();
    let after = port(there.path()).unwrap();
    wait("the other one ends", || !answers(after));
}

/// The SSH server of Windows has a connection's programs in such a job.
#[cfg(windows)]
#[test]
fn an_ochre_it_started_outlives_the_connection() {
    use std::os::windows::io::AsRawHandle;
    let there = ochre_testdir::tempdir().unwrap();
    let mut limits = win32job::ExtendedLimitInfo::new();
    limits.limit_kill_on_job_close().limit_breakaway_ok();
    let connection = win32job::Job::create_with_limit_info(&limits).unwrap();
    let mut far = ochre(there.path(), &["over-ssh"]);
    connection
        .assign_process(far.as_raw_handle() as isize)
        .unwrap();
    let mut greeting = String::new();
    let mut from = BufReader::new(far.stdout.take().unwrap());
    while greeting.trim().is_empty() {
        assert_ne!(from.read_line(&mut greeting).unwrap(), 0);
    }
    assert_eq!(greeting.trim(), "ochre-ssh:ready 1");

    drop(connection);
    far.wait().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let port = port(there.path()).unwrap();
    assert!(answers(port), "a lost connection does not end it");
    wait("it ends by itself", || !answers(port));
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
