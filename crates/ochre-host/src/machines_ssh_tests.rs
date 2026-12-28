//! A machine over SSH against this host, with a program that stands in for `ssh`.

#![expect(clippy::unwrap_used, reason = "tests")]

use crate::ws_tests::{engine, quick, serve, state_is, with_limit};
use ochre_client::machines::{Machine, Machines, Me, PairError, Terms};
use ochre_client::ssh::{Cancel, Error, Programs, Target, Told, Tunnels};
use ochre_client::{Client, ConnectionState};
use ochre_engine::Ochre;
use ochre_wire::{Scope, Scopes, method};
use serde_json::json;
use std::path::PathBuf;
use std::time::Duration;

struct Bench {
    ochre: Ochre,
    port: u16,
    tunnels: Tunnels,
    machines: Machines,
    ssh: PathBuf,
    here: ochre_testdir::TempDir,
    _there: ochre_testdir::TempDir,
}

/// The tunnels of one window, where every question gets the right answer.
fn tunnels(ssh: &std::path::Path) -> Tunnels {
    let programs = Programs {
        askpass: ssh.to_owned(),
        ssh: ssh.to_owned(),
    };
    let tunnels = Tunnels::new(programs, tokio::runtime::Handle::current());
    tunnels.ask_through(std::sync::Arc::new(|told| {
        if let Told::Asks(question) = told {
            question.answer(Some("right".to_owned()));
        }
    }));
    tunnels
}

async fn bench() -> Bench {
    let (there, ochre) = engine().await;
    let port = serve(&ochre).await;
    let here = ochre_testdir::tempdir().unwrap();
    let ssh = here
        .path()
        .join(format!("ssh{}", std::env::consts::EXE_SUFFIX));
    ochre_testdir::copy_program(crate::tests::fake_binary("ochre-fake-ssh"), &ssh).unwrap();
    let tunnels = tunnels(&ssh);
    let bench = Bench {
        ochre,
        port,
        machines: Machines::with_tunnels(&here.path().join("home"), tunnels.clone()),
        tunnels,
        ssh,
        here,
        _there: there,
    };
    bench.leads_there(json!([]));
    bench
}

impl Bench {
    fn plan(&self, mut plan: serde_json::Value) {
        plan["log"] = json!(self.here.path().join("log"));
        std::fs::write(self.ssh.with_extension("json"), plan.to_string()).unwrap();
    }

    /// `ssh` works from now on, once `asks` are answered.
    fn leads_there(&self, asks: serde_json::Value) {
        let now = crate::methods::now_ms();
        let access = self.ochre.access();
        let made = access.create_grant(now, &Scopes::owner(), None, &Scope::ALL);
        let drop = self.here.path().join("drop");
        self.plan(json!({
            "asks": asks, "port": self.port, "code": made.unwrap().secret, "drop": drop,
        }));
    }

    async fn pair(&self, terms: Terms) -> Result<Machine, PairError> {
        pair(self.machines.clone(), terms).await
    }

    /// How often `ssh` was started to connect.
    fn starts(&self) -> usize {
        let log = std::fs::read_to_string(self.here.path().join("log")).unwrap();
        log.lines().filter(|line| !line.contains("-G")).count()
    }

    async fn problem_is(&self, machine: &Machine, problem: &Error) {
        let told = async {
            while self.tunnels.problem(&machine.key).as_ref() != Some(problem) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        with_limit(&format!("{problem:?}"), told).await;
    }

    /// Loses the connection, with what comes next already decided.
    async fn drop_line(&self, client: &Client) {
        let drop = self.here.path().join("drop");
        std::fs::write(&drop, "").unwrap();
        state_is(client, "lost", |s| !matches!(s, ConnectionState::Connected)).await;
        std::fs::remove_file(&drop).unwrap();
    }
}

async fn pair(machines: Machines, terms: Terms) -> Result<Machine, PairError> {
    let paired = tokio::task::spawn_blocking(move || {
        let target = Target::parse("me@box", "").unwrap();
        let me = Me {
            home_id: "this-computer".into(),
            label: None,
        };
        machines.pair_over_ssh(&target, &me, &terms, 1, &Cancel::default())
    });
    with_limit("pairing", paired).await.unwrap()
}

async fn live(client: &Client) {
    state_is(client, "live", |s| matches!(s, ConnectionState::Connected)).await;
    with_limit("a call", client.call::<method::Ping>(Default::default()))
        .await
        .unwrap();
}

#[tokio::test]
async fn it_is_paired_comes_back_by_itself_and_ends_with_its_removal() {
    let bench = bench().await;
    let machine = bench.pair(Terms::default()).await.unwrap();
    assert_eq!(machine.address, "ssh://me@box");
    assert_eq!(machine.home_id, *bench.ochre.reach().home_id());
    assert_eq!(machine.scopes, [Scope::Read, Scope::Operate, Scope::Files]);
    assert_eq!(bench.starts(), 1);

    let handle = tokio::runtime::Handle::current();
    let client = bench.machines.connect(&machine.key, &handle, quick());
    live(&client).await;
    // The tunnel of the pairing is the one that is used.
    assert_eq!(bench.starts(), 1);

    bench.drop_line(&client).await;
    live(&client).await;
    assert!(bench.starts() >= 2);
    assert_eq!(bench.ochre.access().list(2).sessions.len(), 1);

    let again = bench.pair(Terms::default()).await;
    assert!(matches!(again, Err(PairError::AlreadyAdded(_))));

    let port = bench.machines.remote(&machine.key).unwrap().address.port;
    let (machines, key) = (bench.machines.clone(), machine.key.clone());
    let removed = tokio::task::spawn_blocking(move || machines.remove(&key));
    assert!(with_limit("removing", removed).await.unwrap().unwrap());
    assert!(bench.ochre.access().list(2).sessions.is_empty());
    drop(client);
    let closed = async {
        while tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    with_limit("the port is closed", closed).await;
}

#[tokio::test]
async fn what_needs_the_person_waits_for_the_person() {
    let bench = bench().await;
    let machine = bench.pair(Terms::default()).await.unwrap();
    // There is a tunnel already, so this is no leave to ask when it is lost.
    bench.tunnels.may_ask(&machine.key);
    let handle = tokio::runtime::Handle::current();
    let client = bench.machines.connect(&machine.key, &handle, quick());
    live(&client).await;

    bench.leads_there(json!([{"text": "me@box's password: ", "answer": "right"}]));
    bench.drop_line(&client).await;
    bench.problem_is(&machine, &Error::AsksForSignIn).await;
    // Many retries later nobody has knocked there again.
    let starts = bench.starts();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(bench.starts(), starts);

    bench.tunnels.may_ask(&machine.key);
    client.reconnect();
    live(&client).await;
    assert_eq!(bench.tunnels.problem(&machine.key), None);
}

#[tokio::test]
async fn a_jump_host_that_asks_is_not_answered_and_not_asked_again() {
    let bench = bench().await;
    let machine = bench.pair(Terms::default()).await.unwrap();
    let handle = tokio::runtime::Handle::current();
    let client = bench.machines.connect(&machine.key, &handle, quick());
    live(&client).await;

    let asks = json!([{"text": "me@jump's password: ", "answer": "right"}]);
    bench.plan(json!({"asks": asks, "jump": true, "says": "it went on", "exit": 255}));
    let starts = bench.starts();
    bench.drop_line(&client).await;
    bench.problem_is(&machine, &Error::AsksForSignIn).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(bench.starts(), starts + 1);
}

#[tokio::test]
async fn what_failed_after_the_sign_in_is_what_the_person_is_told() {
    let bench = bench().await;
    let machine = bench.pair(Terms::default()).await.unwrap();
    let handle = tokio::runtime::Handle::current();
    let client = bench.machines.connect(&machine.key, &handle, quick());
    live(&client).await;

    let asks = json!([{"text": "me@box's password: ", "answer": "right"}]);
    let denied = "me@box: Permission denied (password).";
    let failed = "ochre-ssh:failed no room\n";
    bench.plan(json!({"asks": asks, "says": denied, "prints": failed, "exit": 1}));
    bench.drop_line(&client).await;
    bench.problem_is(&machine, &Error::AsksForSignIn).await;
    bench.tunnels.may_ask(&machine.key);
    client.reconnect();
    let why = Error::NotStarted("no room".to_owned());
    bench.problem_is(&machine, &why).await;
    let starts = bench.starts();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(bench.starts() <= starts + 1);
    assert_eq!(bench.tunnels.problem(&machine.key), Some(why));
}

#[tokio::test]
async fn a_pairing_given_up_while_the_code_is_on_its_way_adds_nothing() {
    let bench = bench().await;
    bench.plan(json!({"port": bench.port, "late": true}));
    let cancel = Cancel::default();
    let (machines, stop) = (bench.machines.clone(), cancel.clone());
    let pairing = tokio::task::spawn_blocking(move || {
        let target = Target::parse("me@box", "").unwrap();
        let me = Me {
            home_id: "this-computer".into(),
            label: None,
        };
        machines.pair_over_ssh(&target, &me, &Terms::default(), 1, &stop)
    });
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!pairing.is_finished());
    cancel.cancel();
    let ended = tokio::time::timeout(Duration::from_secs(5), pairing).await;
    assert_eq!(
        ended.unwrap().unwrap(),
        Err(PairError::Ssh(Error::Cancelled))
    );
    assert!(bench.machines.list().unwrap().is_empty());
}

#[tokio::test]
async fn pairing_again_ends_the_session_before_though_its_tunnel_is_gone() {
    let bench = bench().await;
    let machine = bench.pair(Terms::default()).await.unwrap();
    bench.leads_there(json!([]));
    // The window was closed and opened since.
    let home = bench.here.path().join("home");
    let machines = Machines::with_tunnels(&home, tunnels(&bench.ssh));
    let again = Terms {
        again: Some(machine.key.clone()),
        ..Terms::default()
    };
    pair(machines, again).await.unwrap();
    assert_eq!(bench.ochre.access().list(2).sessions.len(), 1);
}

#[tokio::test]
async fn another_ochre_behind_the_same_name_gets_no_token() {
    let bench = bench().await;
    let machine = bench.pair(Terms::default()).await.unwrap();
    let handle = tokio::runtime::Handle::current();
    let client = bench.machines.connect(&machine.key, &handle, quick());
    live(&client).await;

    let (_other_home, other) = engine().await;
    bench.plan(json!({"port": serve(&other).await, "code": "x"}));
    bench.drop_line(&client).await;
    state_is(
        &client,
        "another one",
        |s| matches!(s, ConnectionState::Reconnecting { error, .. } if error.contains("another Ochre")),
    )
    .await;
    let again = Terms {
        again: Some(machine.key.clone()),
        ..Terms::default()
    };
    assert_eq!(bench.pair(again).await, Err(PairError::OtherMachine));
}
