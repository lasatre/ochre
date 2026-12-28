//! Pairing with a machine, keeping its token and leaving it, against this host.

#![expect(clippy::unwrap_used, reason = "tests")]

use crate::remote_tests::{Heard, plain, tls_front};
use crate::ws_tests::{engine, quick, serve, state_is, with_limit};
use ochre_client::ConnectionState;
use ochre_client::machines::{Invite, Machine, MachineKey, Machines, Me, PairError, Terms};
use ochre_engine::Ochre;
use ochre_wire::{Scope, Scopes, method};
use std::path::Path;
use std::sync::Arc;

const NOW: i64 = 1_800_000_000_000;

/// A machine behind TLS, and this computer's own empty home.
struct Bench {
    ochre: Ochre,
    port: u16,
    authority: Arc<[u8]>,
    heard: Heard,
    machines: Machines,
    here: ochre_testdir::TempDir,
    _there: ochre_testdir::TempDir,
}

async fn bench() -> Bench {
    let (there, ochre) = engine().await;
    let (port, authority, heard) = tls_front(serve(&ochre).await).await;
    let here = ochre_testdir::tempdir().unwrap();
    Bench {
        machines: Machines::of(here.path()),
        ochre,
        port,
        authority,
        heard,
        here,
        _there: there,
    }
}

impl Bench {
    /// A new pairing code of the machine, for everything.
    fn code(&self) -> String {
        let now = crate::methods::now_ms();
        let access = self.ochre.access();
        let made = access.create_grant(now, &Scopes::owner(), None, &Scope::ALL);
        made.unwrap().secret
    }

    fn invite(&self) -> Invite {
        let address = format!("127.0.0.1:{}", self.port);
        Invite::from_parts(&address, &self.code()).unwrap()
    }

    fn terms(&self) -> Terms {
        Terms {
            authority: Some(self.authority.clone()),
            ..Terms::default()
        }
    }

    async fn pair(&self, invite: Invite, terms: Terms) -> Result<Machine, PairError> {
        pair(&self.machines, invite, terms).await
    }

    fn sessions(&self) -> usize {
        let list = self.ochre.access().list(crate::methods::now_ms());
        list.sessions.len()
    }

    async fn remove(&self, key: &MachineKey) -> bool {
        let (machines, key) = (self.machines.clone(), key.clone());
        let removed = tokio::task::spawn_blocking(move || machines.remove(&key));
        with_limit("removing", removed).await.unwrap().unwrap()
    }
}

async fn pair(machines: &Machines, invite: Invite, terms: Terms) -> Result<Machine, PairError> {
    let machines = machines.clone();
    let me = Me {
        home_id: "this-computer".into(),
        label: Some("desk".into()),
    };
    let paired = tokio::task::spawn_blocking(move || machines.pair(&invite, &me, &terms, NOW));
    with_limit("pairing", paired).await.unwrap()
}

/// Every file below `folder`, by its path.
fn files(folder: &Path) -> Vec<std::path::PathBuf> {
    let mut all = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            all.extend(files(&path));
        } else {
            all.push(path);
        }
    }
    all
}

#[tokio::test]
async fn a_machine_is_paired_used_and_left() {
    let bench = bench().await;
    let machine = bench.pair(bench.invite(), bench.terms()).await.unwrap();
    assert_eq!(machine.home_id, *bench.ochre.reach().home_id());
    assert!(!machine.label.is_empty() && machine.last_seen == NOW);
    // The code was good for everything; administration is only taken when chosen.
    assert_eq!(machine.scopes, [Scope::Read, Scope::Operate, Scope::Files]);
    assert_eq!(
        bench.machines.list().unwrap(),
        std::slice::from_ref(&machine)
    );
    let listed = bench.ochre.access().list(crate::methods::now_ms());
    assert_eq!(listed.sessions[0].label.as_deref(), Some("desk"));

    let handle = tokio::runtime::Handle::current();
    let client = bench.machines.connect(&machine.key, &handle, quick());
    with_limit("first sync", client.synced()).await;
    with_limit("a call", client.call::<method::Ping>(Default::default()))
        .await
        .unwrap();
    drop(client);

    let folder = bench.machines.folder(&machine.key);
    std::fs::create_dir_all(folder.join("deep")).unwrap();
    std::fs::write(folder.join("deep/draft"), "text").unwrap();
    assert!(bench.remove(&machine.key).await);
    assert_eq!(bench.sessions(), 0);
    assert!(bench.machines.list().unwrap().is_empty());
    assert_eq!(
        files(bench.here.path()),
        [bench.here.path().join("machines.json")]
    );
}

#[tokio::test]
async fn the_token_is_in_no_file_and_no_message_in_the_clear() {
    let bench = bench().await;
    let machine = bench.pair(bench.invite(), bench.terms()).await.unwrap();
    let remote = bench.machines.remote(&machine.key).unwrap();
    assert!(!format!("{remote:?} {machine:?}").contains(&remote.token));
    for file in files(bench.here.path()) {
        let bytes = std::fs::read(&file).unwrap();
        let clear = String::from_utf8_lossy(&bytes).contains(&remote.token);
        let sealed = file.parent().unwrap().ends_with("secrets");
        // Off Windows the file's mode is what guards it.
        assert_eq!(clear, sealed && !cfg!(windows), "{}", file.display());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{}", file.display());
        }
    }
}

#[tokio::test]
async fn what_is_kept_for_when_it_is_away_is_sealed_and_goes_with_the_pairing() {
    let bench = bench().await;
    let root = ochre_testdir::tempdir().unwrap();
    let root = root.path().to_str().unwrap();
    bench.ochre.create_project("orchard", root).await.unwrap();
    let machine = bench.pair(bench.invite(), bench.terms()).await.unwrap();
    let handle = tokio::runtime::Handle::current();
    let client = bench.machines.connect(&machine.key, &handle, quick());
    bench.machines.follow(&machine, &client, None, "1", &handle);
    let written = async {
        while bench.machines.kept(&machine, "1").is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    };
    with_limit("the copy", written).await;
    // It said what it is only after the link was up.
    let listed = bench.machines.list().unwrap();
    assert_eq!(listed[0].kind, client.about().unwrap().kind);
    assert!(listed[0].kind.is_some());
    let folder = bench.machines.folder(&machine.key).join("offline");
    for file in files(&folder) {
        let bytes = std::fs::read(&file).unwrap();
        let clear = String::from_utf8_lossy(&bytes).contains("orchard");
        assert!(!cfg!(windows) || !clear, "{}", file.display());
    }
    assert!(
        bench.machines.kept(&machine, "2").is_none(),
        "another version's"
    );

    // A window that starts while the machine is away shows it.
    let kept = bench.machines.kept(&machine, "1").unwrap();
    let away = bench.machines.connect(&machine.key, &handle, quick());
    away.restore(kept);
    let names = |c: &ochre_client::Client| -> Vec<String> {
        c.list_projects().into_iter().map(|p| p.name).collect()
    };
    assert!(names(&away).contains(&"orchard".to_owned()));
    drop(away);

    let access = bench.ochre.access();
    let now = crate::methods::now_ms();
    for session in access.list(now).sessions {
        access.revoke_session(now, &session.id).unwrap();
    }
    client.reconnect();
    state_is(&client, "refused", |s| {
        matches!(s, ConnectionState::Refused(_))
    })
    .await;
    let gone = async {
        while folder.exists() || !names(&client).is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    with_limit("nothing kept", gone).await;
}

#[tokio::test]
async fn an_edited_list_or_token_leads_the_token_nowhere() {
    let bench = bench().await;
    let machine = bench.pair(bench.invite(), bench.terms()).await.unwrap();
    let list = bench.here.path().join("machines.json");
    let good = std::fs::read_to_string(&list).unwrap();
    for (from, to) in [
        (machine.address.as_str(), "https://elsewhere.example"),
        (machine.home_id.as_str(), "another"),
    ] {
        std::fs::write(&list, good.replace(from, to)).unwrap();
        assert!(bench.machines.remote(&machine.key).is_err());
    }
    std::fs::write(&list, &good).unwrap();
    assert!(bench.machines.remote(&machine.key).is_ok());

    let secret = files(&bench.here.path().join("secrets")).remove(0);
    let mut bytes = std::fs::read(&secret).unwrap();
    bytes.truncate(bytes.len() / 2);
    std::fs::write(&secret, bytes).unwrap();
    let handle = tokio::runtime::Handle::current();
    let client = bench.machines.connect(&machine.key, &handle, quick());
    state_is(
        &client,
        "paired again",
        |s| matches!(s, ConnectionState::Refused(why) if why.contains("paired again")),
    )
    .await;
}

#[tokio::test]
async fn a_machine_is_added_once_and_can_be_paired_again() {
    let bench = bench().await;
    let first = bench.pair(bench.invite(), bench.terms()).await.unwrap();
    bench.machines.rename(&first.key, " Lab ").unwrap();
    let invite = bench.invite();
    let again = bench.pair(invite.clone(), bench.terms()).await;
    assert!(matches!(again, Err(PairError::AlreadyAdded(m)) if m.shown() == "Lab"));
    // The code was not spent on finding out.
    let old = bench.machines.remote(&first.key).unwrap();
    let terms = Terms {
        again: Some(first.key.clone()),
        ..bench.terms()
    };
    let second = bench.pair(invite, terms).await.unwrap();
    assert_eq!((&second.key, second.shown()), (&first.key, "Lab"));
    assert_ne!(bench.machines.remote(&first.key).unwrap().token, old.token);
    assert_eq!(bench.sessions(), 1);

    // Another machine does not take its place.
    let other = crate::machines_tests::bench().await;
    let terms = Terms {
        again: Some(first.key.clone()),
        ..other.terms()
    };
    let invite = other.invite();
    let swapped = pair(&bench.machines, invite.clone(), terms).await;
    assert_eq!(swapped, Err(PairError::OtherMachine));
    assert!(!format!("{:?}", other.heard.text()).contains("/api/auth/pair"));
}

#[tokio::test]
async fn this_computer_is_not_another_machine() {
    let bench = bench().await;
    let (machines, invite, terms) = (bench.machines.clone(), bench.invite(), bench.terms());
    let me = Me {
        home_id: bench.ochre.reach().home_id().to_string(),
        label: None,
    };
    let paired = tokio::task::spawn_blocking(move || machines.pair(&invite, &me, &terms, NOW));
    assert_eq!(paired.await.unwrap(), Err(PairError::ThisComputer));
    assert!(!bench.heard.text().contains("/api/auth/pair"));
    assert!(files(bench.here.path()).is_empty());
}

#[tokio::test]
async fn a_wrong_code_is_refused_in_the_machines_words_and_leaves_nothing() {
    let bench = bench().await;
    let invite = Invite::from_parts(&format!("127.0.0.1:{}", bench.port), "wrong").unwrap();
    let refused = bench.pair(invite, bench.terms()).await;
    assert!(matches!(refused, Err(PairError::Refused(why)) if !why.is_empty()));
    assert!(files(bench.here.path()).is_empty());
}

#[tokio::test]
async fn a_machine_that_is_away_can_still_be_removed() {
    let bench = bench().await;
    let machine = bench.pair(bench.invite(), bench.terms()).await.unwrap();
    // Somebody else at its address now.
    let file = bench.here.path().join("machines.json");
    let list = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, list.replace(&machine.home_id, "gone")).unwrap();
    assert!(!bench.remove(&machine.key).await);
    assert!(bench.machines.list().unwrap().is_empty());
    assert!(files(&bench.here.path().join("secrets")).is_empty());
}

#[tokio::test]
async fn a_certificate_nobody_vouches_for_gets_no_code() {
    let bench = bench().await;
    let failed = bench.pair(bench.invite(), Terms::default()).await;
    assert!(matches!(failed, Err(PairError::Unreachable(_))));
    assert_eq!(bench.heard.text(), "");
}

#[tokio::test]
async fn an_address_with_https_never_falls_back_and_one_without_only_where_http_may_be() {
    let (_there, ochre) = engine().await;
    let port = serve(&ochre).await;
    let here = ochre_testdir::tempdir().unwrap();
    let machines = Machines::of(here.path());
    let grant = ochre.access().create_grant(
        crate::methods::now_ms(),
        &Scopes::owner(),
        None,
        &[Scope::Read],
    );
    let code = grant.unwrap().secret;
    let secure = Invite::from_link(&format!("https://127.0.0.1:{port}/pair#{code}")).unwrap();
    let failed = pair(&machines, secure, Terms::default()).await;
    assert!(matches!(failed, Err(PairError::Unreachable(_))));
    // Loopback is where plain HTTP may be used without asking.
    let typed = Invite::from_parts(&format!("127.0.0.1:{port}"), &code).unwrap();
    let machine = pair(&machines, typed, Terms::default()).await.unwrap();
    assert_eq!(machine.address, format!("http://127.0.0.1:{port}"));
    assert_eq!(machine.scopes, [Scope::Read]);

    // Elsewhere the user has to accept it before anything is asked (nobody's address).
    let open = Invite::from_parts("http://192.0.2.1:4317", "code").unwrap();
    let refused = pair(&machines, open, Terms::default()).await;
    assert_eq!(refused, Err(PairError::NotEncrypted));
}

#[tokio::test]
async fn what_a_machine_says_of_itself_is_cleaned_and_a_stranger_gets_no_code() {
    let answer = |body: &str| {
        let length = body.len();
        format!("HTTP/1.1 200 OK\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}")
    };
    let here = ochre_testdir::tempdir().unwrap();
    let machines = Machines::of(here.path());
    for body in ["<html>", "{}", r#"{"home_id":""}"#] {
        let (port, heard) = plain(move |_| answer(body)).await;
        let link = format!("http://127.0.0.1:{port}/pair#c0de");
        let failed = pair(
            &machines,
            Invite::from_link(&link).unwrap(),
            Terms::default(),
        )
        .await;
        assert_eq!(failed, Err(PairError::NotOchre), "{body}");
        assert!(!heard.text().contains("c0de"));
    }

    // One that hands out a token which would add a header, and one with a deceiving name.
    let paired = |token: &str| {
        serde_json::json!({
            "session": { "id": "s", "scopes": ["read"], "created_at": 1, "last_seen": 1 },
            "token": token,
            "page_key": "k",
        })
        .to_string()
    };
    for (token, ok) in [("a\r\nX-Evil: 1", false), ("t0ken", true)] {
        let session = paired(token);
        let (port, _) = plain(move |line| {
            if line.contains("environment") {
                answer("{\"home_id\":\"h\",\"label\":\"a\\u202Eb\\n\",\"os\":\"\\u0007x\"}")
            } else {
                answer(&session)
            }
        })
        .await;
        let link = format!("http://127.0.0.1:{port}/pair#c0de");
        let paired = pair(
            &machines,
            Invite::from_link(&link).unwrap(),
            Terms::default(),
        )
        .await;
        assert_eq!(paired.is_ok(), ok, "{paired:?}");
        if let Ok(machine) = paired {
            assert_eq!((machine.label.as_str(), machine.os.as_str()), ("ab", "x"));
        }
    }
}
