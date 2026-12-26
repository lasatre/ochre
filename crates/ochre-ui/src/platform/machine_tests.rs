#![allow(clippy::unwrap_used, reason = "tests")]

use super::*;
use crate::platform::recorder::Recorder;
use std::ffi::OsStr;

fn here() -> (MachinePlatform, Arc<Recorder>) {
    let own = Arc::new(Recorder::new());
    let folder = own.folder().to_owned();
    (MachinePlatform::new(own.clone(), folder), own)
}

#[test]
fn only_web_addresses_of_other_computers_are_opened() {
    for (link, opened) in [
        ("https://example.com/a?b=c#d", "https://example.com/a?b=c#d"),
        (" HTTP://Example.com ", "http://example.com/"),
        ("https://192.0.2.7:8443/x", "https://192.0.2.7:8443/x"),
        ("http://[2001:db8::1]/", "http://[2001:db8::1]/"),
        (
            "https://localhost.example.com/",
            "https://localhost.example.com/",
        ),
        // One reading for everybody: what follows the backslash is a path.
        (
            "https://example.com\\@evil.test/",
            "https://example.com/@evil.test/",
        ),
    ] {
        assert_eq!(web_link(link).as_deref(), Ok(opened), "{link}");
    }
    for link in [
        "http://localhost:3000/",
        "http://LOCALHOST/",
        "http://localhost./",
        "http://app.localhost:5173/",
        "http://127.0.0.1/",
        "http://127.8.9.1/",
        "http://127.1/",
        "http://2130706433/",
        "http://0x7f000001/",
        "http://0177.0.0.1/",
        "http://%31%32%37.0.0.1/",
        "http://１２７.0.0.1/",
        "http://0.0.0.0:8080/",
        "http://0/",
        "http://[::1]:3000/",
        "http://[::]/",
        "http://[::ffff:127.0.0.1]/",
        "http://[::ffff:7f00:1]/",
        "http://[::127.0.0.1]/",
        "http://user:pw@127.0.0.1/",
        "http://example.com@localhost/",
        "http:\\\\localhost\\x",
        "http:localhost",
        "https://ip6-localhost/",
    ] {
        assert_eq!(web_link(link), Err(LinkRefused::ThisComputer), "{link}");
    }
    for link in [
        "",
        "example.com",
        "file:///C:/Windows/System32/calc.exe",
        "file://server/share/x",
        "\\\\server\\share\\x.exe",
        "//server/share",
        "C:\\Windows\\System32\\calc.exe",
        "/usr/bin/x",
        "ochre://new?prompt=x",
        "vscode://file/C:/x",
        "some-app:/id",
        "search-ms:query=x",
        "javascript:alert(1)",
        "data:text/html,x",
        "mailto:a@b.c?attach=C:\\x",
        "ftp://example.com/",
        "ws://example.com/",
        "view-source:https://example.com/",
        "https://",
    ] {
        assert_eq!(web_link(link), Err(LinkRefused::NotWeb), "{link}");
    }
}

#[test]
fn files_are_its_own_folder_and_what_was_picked() {
    let (machine, computer) = here();
    let own = computer.own.clone();
    let folder = machine.data_dir().to_owned();
    let draft = folder.join("composer-drafts.json");
    machine.write_atomic(&draft, b"{}").unwrap();
    assert_eq!(machine.read(&draft).unwrap(), b"{}");
    assert!(machine.is_file(&draft) && machine.exists(&folder) && machine.is_dir(&folder));

    let secret = own.join("settings.json");
    computer.put(&secret, b"own");
    let refused = [
        secret.clone(),
        own.clone(),
        folder.join("..").join("..").join("settings.json"),
        folder.join("sub/../../x"),
        folder.with_file_name("m2"),
        folder.join("a:b"),
        folder.join("NUL"),
        folder.join("com1.json"),
        PathBuf::from(r"\\server\share\x"),
        PathBuf::from("//server/share/x"),
        PathBuf::from(r"\\?\C:\x"),
        PathBuf::from("relative"),
        PathBuf::new(),
    ];
    for path in &refused {
        let shown = path.display();
        let denied = |e: io::Error| e.kind() == io::ErrorKind::PermissionDenied;
        assert!(machine.read(path).is_err_and(denied), "{shown}");
        assert!(machine.read_head(path, 1).is_err_and(denied), "{shown}");
        assert!(machine.write(path, b"x").is_err_and(denied), "{shown}");
        assert!(
            machine.write_atomic(path, b"x").is_err_and(denied),
            "{shown}"
        );
        assert!(machine.append(path, b"x").is_err_and(denied), "{shown}");
        assert!(machine.remove_file(path).is_err_and(denied), "{shown}");
        assert!(machine.create_dir_all(path).is_err_and(denied), "{shown}");
        assert!(machine.list_dir(path).is_err_and(denied), "{shown}");
        assert!(machine.copy(path, &draft).is_err_and(denied), "{shown}");
        assert!(machine.copy(&draft, path).is_err_and(denied), "{shown}");
        assert!(!machine.exists(path) && !machine.is_file(path) && !machine.is_dir(path));
        assert_eq!(machine.file_len(path), None);
        let (tell, told) = std::sync::mpsc::channel();
        assert!(machine.reveal_path(path.clone(), Box::new(move |r| tell.send(r).unwrap())));
        assert!(told.try_recv().unwrap().is_err(), "{shown}");
    }
    assert_eq!(computer.asked(), Vec::<String>::new());

    // The person picked this one, and nothing beside or below it.
    machine.user_chose(std::slice::from_ref(&secret));
    assert_eq!(machine.read(&secret).unwrap(), b"own");
    assert!(machine.read(&own.join("settings.json.bak")).is_err());
    assert!(machine.list_dir(&own).is_err());
    assert_eq!(computer.asked(), [format!("read {}", secret.display())]);
}

#[test]
fn it_offers_nothing_of_this_computer() {
    let (machine, computer) = here();
    let can = machine.capabilities();
    assert!(!can.web_views && !can.dictation && !can.snap_shot);
    assert!(!can.reveal_path && !can.local_files);
    assert!(machine.paired() && !machine.host_is_local());
    assert!(machine.home_dir().is_none() && machine.path_offer().is_none());
    assert!(machine.env("PATH").is_none() && machine.env("USERPROFILE").is_none());
    assert!(machine.add_to_path(Path::new("x")).is_err());
    assert!(machine.capture_foreground(true, true).is_err());
    assert!(
        machine
            .watch_modifier_pair((1, 2), Box::new(|| {}))
            .is_err()
    );
    assert!(machine.watch_desktop_shortcut(Box::new(|_| {})).is_err());
    assert_eq!(
        machine.snap_shot_support(),
        ochre_wire::snapshot::Support::Missing
    );
    assert!(machine.closing_stops().is_none());
    assert_eq!(machine.power(), Host::default());
    assert!(machine.view_factory(None, Arc::new(|| {})).is_none());
    assert_eq!(machine.data_dir().file_name(), Some(OsStr::new("m")));
    let asked = computer.asked();
    assert!(
        asked.iter().all(|what| what.starts_with("env ")),
        "{asked:?}"
    );
}
