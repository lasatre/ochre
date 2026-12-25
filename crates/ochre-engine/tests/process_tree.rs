//! Nothing an owner started for its agents outlives it, not even when it is killed.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "tests")]

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ochre_engine::process::{Tie, contain_child_processes, contained_pids, end, kill_tree};
use ochre_terminal::procs::{self, Proc, Signal};
use ochre_terminal::{SpawnOptions, Terminal};

const ROLE: &str = "OCHRE_TEST_OWNER";

/// What a stand-in agent leaves: a server with an empty environment (as MCP clients start them), a
/// command in a session of its own whose parent is gone, and one that ignores a polite request.
const AGENT: &str = r#"
env -i /bin/sh -c 'echo "pid server $$"; exec sleep 1000' &
(setsid /bin/sh -c 'echo "pid orphan $$"; exec sleep 1000' &)
/bin/sh -c 'trap "" TERM HUP; echo "pid stubborn $$"; while :; do sleep 1; done' &
echo "pid agent $$"
wait
"#;

/// Not a test: the owner that [`a_killed_owner_takes_everything_with_it`] starts and kills.
#[test]
#[expect(
    clippy::zombie_processes,
    reason = "it is killed with its children running"
)]
fn owner() {
    if std::env::var_os(ROLE).is_none() {
        return;
    }
    contain_child_processes();
    let mut agent = Command::new("/bin/sh")
        .args(["-c", AGENT])
        .tie()
        .spawn()
        .unwrap();
    // Opened for the user, like an editor.
    let editor = Command::new("sleep")
        .arg("1000")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    println!("pid editor {}", editor.id());
    let terminal = Terminal::spawn(SpawnOptions {
        shell: Some("/bin/bash".into()),
        ..Default::default()
    })
    .unwrap();
    terminal
        .write(b"sleep 1000 & echo job=$!=; sleep 2000\r")
        .unwrap();
    let job = loop {
        let text = terminal.snapshot().text();
        let found = text.split("job=").skip(1).find_map(|t| {
            let (pid, _) = t.split_once('=')?;
            pid.parse::<u32>().ok()
        });
        if let Some(pid) = found {
            break pid;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    println!("pid shell {}", terminal.pid().unwrap());
    println!("pid job {job}");
    let shell = terminal.pid().unwrap();
    let front = loop {
        let tree = procs::tree(shell);
        if let Some(p) = tree.iter().find(|p| p.name == "sleep" && p.pid != job) {
            break p.pid;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    println!("pid front {front}");
    println!("ready");
    std::io::stdout().flush().unwrap();
    let _ = agent.wait();
}

fn start_owner() -> (Child, Vec<(String, Proc)>) {
    let mut owner = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "owner", "--nocapture"])
        .env(ROLE, "1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut pids = Vec::new();
    for line in BufReader::new(owner.stdout.take().unwrap()).lines() {
        let line = line.unwrap();
        // The first line follows the test harness's own words.
        if let Some((_, said)) = line.split_once("pid ") {
            let (name, pid) = said.split_once(' ').unwrap();
            pids.push((
                name.to_owned(),
                procs::read(pid.parse().unwrap()).expect(name),
            ));
        }
        if line == "ready" && pids.len() == 8 {
            break;
        }
    }
    assert_eq!(pids.len(), 8, "{pids:?}");
    (owner, pids)
}

fn wait_for(what: &str, limit: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_killed_owner_takes_everything_with_it() {
    let (mut owner, pids) = start_owner();
    owner.kill().unwrap();
    owner.wait().unwrap();
    let left = || -> Vec<String> {
        pids.iter()
            .filter(|(_, p)| procs::runs(p))
            .map(|(name, _)| name.clone())
            .collect()
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while left() != ["editor"] && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let left = left();
    for (_, p) in &pids {
        procs::signal(p, Signal::KILL);
    }
    assert_eq!(left, ["editor"], "what the user opened stays, nothing else");
}

#[test]
fn ending_a_child_ends_what_it_started_and_lets_it_leave_first() {
    let dir = ochre_testdir::tempdir().unwrap();
    let said = dir.path().join("said");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let script = format!(
            "trap 'echo bye > {0}; exit' TERM; (trap '' TERM; sleep 1000) & echo $! > {0}.pid; wait",
            said.display()
        );
        let mut child = tokio::process::Command::new("/bin/sh")
            .args(["-c", &script])
            .tie()
            .spawn()
            .unwrap();
        let below = loop {
            let text = std::fs::read_to_string(format!("{}.pid", said.display()));
            if let Some(pid) = text.ok().and_then(|t| t.trim().parse().ok()) {
                break procs::read(pid).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        end(&mut child).await;
        assert_eq!(std::fs::read_to_string(&said).unwrap(), "bye\n");
        wait_for("the stubborn child ends", Duration::from_secs(5), || {
            !procs::runs(&below)
        });
    });
}

#[test]
fn killing_a_tree_reaches_other_sessions_and_never_this_process() {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "setsid sleep 1000 & sleep 1000 & wait"])
        .tie()
        .spawn()
        .unwrap();
    let id = child.id();
    wait_for("three processes", Duration::from_secs(10), || {
        procs::tree(id).iter().filter(|p| p.name == "sleep").count() == 2
    });
    let tree = procs::tree(id);
    assert!(contained_pids().unwrap().contains(&tree[1].pid));
    kill_tree(id);
    child.wait().unwrap();
    wait_for("all of them end", Duration::from_secs(5), || {
        !tree.iter().any(procs::runs)
    });
}
