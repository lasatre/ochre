//! Adding a machine over SSH with a program that stands in for `ssh`: what the person is asked and
//! told. What follows once there is a tunnel is tested in `ochre-host`, against a real Ochre.

#![cfg(feature = "ws")]
#![expect(clippy::unwrap_used, reason = "tests")]

use ochre_client::machines::{Machine, Machines, Me, PairError, Terms};
use ochre_client::ssh::{Cancel, Error, Kind, Programs, Question, Target, Told, Tunnels};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const HOST_KEY: &str = "The authenticity of host 'box (192.0.2.1)' can't be established.\n\
    ED25519 key fingerprint is SHA256:abcdef.\n\
    Are you sure you want to continue connecting (yes/no/[fingerprint])? ";

struct Bench {
    here: ochre_testdir::TempDir,
    machines: Machines,
    asked: Arc<Mutex<Vec<(Kind, String, bool)>>>,
    /// The questions that are still there. A key is never touched here.
    open: Arc<Mutex<Vec<u64>>>,
}

/// An `ssh` that follows `plan`. The person gives the `answers` in turn, then gives up.
fn bench(mut plan: Value, answers: &[&str]) -> Bench {
    let here = ochre_testdir::tempdir().unwrap();
    let ssh = here
        .path()
        .join(format!("ssh{}", std::env::consts::EXE_SUFFIX));
    ochre_testdir::copy_program(env!("CARGO_BIN_EXE_ochre-fake-ssh"), &ssh).unwrap();
    plan["log"] = json!(here.path().join("log"));
    std::fs::write(ssh.with_extension("json"), plan.to_string()).unwrap();
    let programs = Programs {
        askpass: ssh.clone(),
        ssh,
    };
    let tunnels = Tunnels::new(programs, tokio::runtime::Handle::current());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let left: Vec<String> = answers.iter().rev().map(|a| (*a).to_owned()).collect();
    let (heard, left) = (asked.clone(), Mutex::new(left));
    let open = Arc::new(Mutex::new(Vec::new()));
    let (is_open, keys) = (open.clone(), Mutex::new(Vec::new()));
    // Both start at once, and the key would be gone with the first right answer.
    let (key_first, early) = (plan["touch"].is_string(), Mutex::new(Vec::new()));
    tunnels.ask_through(Arc::new(move |told| {
        let question = match told {
            Told::Asks(question) => question,
            Told::Over(id) => return is_open.lock().unwrap().retain(|open| *open != id),
        };
        assert_eq!(question.target, "me@box:2222");
        is_open.lock().unwrap().push(question.id);
        let seen = (question.kind, question.text.clone(), question.again);
        heard.lock().unwrap().push(seen);
        let answer = |question: Question| question.answer(left.lock().unwrap().pop());
        if question.kind == Kind::Touch {
            keys.lock().unwrap().push(question);
            early.lock().unwrap().drain(..).for_each(answer);
        } else if key_first && keys.lock().unwrap().is_empty() {
            early.lock().unwrap().push(question);
        } else {
            answer(question);
        }
    }));
    Bench {
        machines: Machines::with_tunnels(&here.path().join("home"), tunnels),
        here,
        asked,
        open,
    }
}

impl Bench {
    async fn pair(&self, cancel: Cancel) -> Result<Machine, PairError> {
        pair(self.machines.clone(), cancel).await
    }

    async fn fails(&self) -> Error {
        match self.pair(Cancel::default()).await {
            Err(PairError::Ssh(error)) => error,
            other => panic!("{other:?}"),
        }
    }

    fn asked(&self) -> Vec<(Kind, String, bool)> {
        self.asked.lock().unwrap().clone()
    }

    fn starts(&self) -> Vec<Vec<String>> {
        let log = std::fs::read_to_string(self.here.path().join("log")).unwrap_or_default();
        log.lines()
            .map(|line| line.split('\u{1f}').map(str::to_owned).collect())
            .collect()
    }
}

async fn pair(machines: Machines, cancel: Cancel) -> Result<Machine, PairError> {
    let pairing = tokio::task::spawn_blocking(move || {
        let target = Target::parse("me@box", "2222").unwrap();
        let me = Me {
            home_id: "here".into(),
            label: None,
        };
        machines.pair_over_ssh(&target, &me, &Terms::default(), 1, &cancel)
    });
    let limit = std::time::Duration::from_secs(30);
    tokio::time::timeout(limit, pairing).await.unwrap().unwrap()
}

#[tokio::test]
async fn a_wrong_password_is_asked_again_and_is_in_no_argument() {
    let password = json!([{"text": "me@box's password: ", "answer": "right"}]);
    let bench = bench(json!({"asks": password}), &["wrong1", "wrong2", "wrong3"]);
    assert_eq!(
        bench.fails().await,
        Error::NotLetIn("me@box: Permission denied (publickey,password).".into())
    );
    let asked: Vec<bool> = bench.asked().iter().map(|a| a.2).collect();
    assert_eq!(asked, [false, true, true]);
    assert_eq!(bench.asked()[0].0, Kind::Secret);
    assert!(!format!("{:?}", bench.starts()).contains("wrong"));
}

#[tokio::test]
async fn giving_up_ends_the_attempt() {
    let asks = json!([{"text": "Enter passphrase for key '/x/id': ", "answer": "right"}]);
    let given_up = bench(json!({"asks": asks}), &[]);
    assert_eq!(given_up.fails().await, Error::Cancelled);
    assert_eq!(given_up.asked()[0].0, Kind::Passphrase);

    let cancelled = bench(json!({"port": 1}), &[]);
    let cancel = Cancel::default();
    cancel.cancel();
    let ended = cancelled.pair(cancel).await;
    assert_eq!(ended, Err(PairError::Ssh(Error::Cancelled)));
}

#[tokio::test]
async fn a_key_to_touch_holds_no_question_up_and_goes_away() {
    let password = json!([{"text": "me@box's password: ", "answer": "right"}]);
    let touch = "Confirm user presence for key ED25519-SK SHA256:abc";
    let plan = json!({"touch": touch, "asks": password, "prints": "ochre-ssh:none\n", "exit": 0});
    let bench = bench(plan, &["right"]);
    assert_eq!(bench.fails().await, Error::NoOchre);
    let mut asked = bench.asked();
    asked.sort_by_key(|(kind, ..)| *kind != Kind::Touch);
    assert_eq!(asked[0], (Kind::Touch, touch.to_owned(), false));
    assert_eq!(asked[1].0, Kind::Secret);
    assert!(bench.open.lock().unwrap().is_empty());
}

#[tokio::test]
async fn what_ssh_started_ends_with_it() {
    let port = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let asks = json!([{"text": "code: ", "answer": "right"}]);
    let helper = port.local_addr().unwrap().port();
    let bench = bench(json!({"helper": helper, "asks": asks}), &[]);
    let (ended, helper) = tokio::join!(bench.fails(), port.accept());
    assert_eq!(ended, Error::Cancelled);
    let mut helper = helper.unwrap().0;
    let mut byte = [0];
    let gone = tokio::io::AsyncReadExt::read(&mut helper, &mut byte);
    let limit = std::time::Duration::from_secs(10);
    let gone = tokio::time::timeout(limit, gone).await.unwrap();
    assert!(matches!(gone, Ok(0) | Err(_)), "{gone:?}");
}

#[tokio::test]
async fn a_new_computer_is_a_question_and_a_changed_one_is_refused() {
    let asks = json!([{"text": HOST_KEY, "answer": "yes"}]);
    let denied = "Host key verification failed.";
    // A config that takes every key still leads to the question.
    let new = bench(
        json!({"asks": asks, "denied": denied, "strict": "false"}),
        &[],
    );
    assert_eq!(new.fails().await, Error::Cancelled);
    let (kind, text, _) = &new.asked()[0];
    assert_eq!(*kind, Kind::HostKey);
    assert!(text.contains("SHA256:abcdef"), "{text}");
    assert!(new.starts()[1].contains(&"StrictHostKeyChecking=ask".to_owned()));

    let never = bench(json!({"strict": "true", "says": denied, "exit": 255}), &[]);
    assert_eq!(never.fails().await, Error::UnknownKey);
    assert!(never.starts()[1].contains(&"StrictHostKeyChecking=yes".to_owned()));

    let changed = "@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @\n\
        Offending ED25519 key in /x/known_hosts:3\nHost key verification failed.\n";
    let changed = bench(json!({"says": changed, "exit": 255}), &["yes"]);
    assert_eq!(
        changed.fails().await,
        Error::KeyChanged("Offending ED25519 key in /x/known_hosts:3".into())
    );
    assert!(changed.asked().is_empty());
}

#[tokio::test]
async fn what_is_missing_there_is_told() {
    let none = json!({"prints": "hello\nochre-ssh:none\n", "exit": 0});
    assert_eq!(bench(none, &[]).fails().await, Error::NoOchre);
    let old = json!({"says": "error: unrecognized subcommand 'over-ssh'\n", "exit": 2});
    assert_eq!(bench(old, &[]).fails().await, Error::OldOchre);
    let new = json!({"prints": "ochre-ssh:ready 2\n", "exit": 0});
    assert_eq!(bench(new, &[]).fails().await, Error::NewOchre);
    let failed = json!({"prints": "ochre-ssh:failed the disk is full\n", "exit": 0});
    assert_eq!(
        bench(failed, &[]).fails().await,
        Error::NotStarted("the disk is full".into())
    );
}

#[tokio::test]
async fn what_the_other_side_says_is_cut_short() {
    let flood = json!({"says": "x".repeat(200_000), "prints": "y".repeat(200_000), "exit": 1});
    let Error::Unreachable(why) = bench(flood, &[]).fails().await else {
        panic!("no Ochre is there");
    };
    assert!(why.len() <= 1000, "{}", why.len());

    // After the greeting, bytes that are no frame.
    let noise = format!("ochre-ssh:ready 1\n{}", "\u{7f}".repeat(5000));
    let bench = bench(json!({"prints": noise, "exit": 0}), &[]);
    let ended = bench.pair(Cancel::default()).await;
    assert!(matches!(ended, Err(PairError::Unreachable(_))), "{ended:?}");
}

#[tokio::test]
async fn ssh_gets_the_target_as_one_argument_after_the_options() {
    let bench = bench(json!({"exit": 255}), &[]);
    bench.fails().await;
    let starts = bench.starts();
    assert_eq!(starts.len(), 2);
    for (args, after) in starts.iter().zip([1, 2]) {
        let end = args.iter().position(|arg| arg == "--").unwrap();
        assert_eq!(args[end + 1], "me@box");
        assert_eq!(args.len(), end + 1 + after);
        let port = args.iter().position(|arg| arg == "-p").unwrap();
        assert!(port < end && args[port + 1] == "2222");
    }
}

#[tokio::test]
async fn no_ssh_program_is_told() {
    let here = ochre_testdir::tempdir().unwrap();
    let programs = Programs {
        ssh: PathBuf::from("ochre-no-such-ssh"),
        askpass: PathBuf::new(),
    };
    let tunnels = Tunnels::new(programs, tokio::runtime::Handle::current());
    let machines = Machines::with_tunnels(here.path(), tunnels);
    let ended = pair(machines, Cancel::default()).await;
    assert_eq!(ended, Err(PairError::Ssh(Error::NoSsh)));
}
