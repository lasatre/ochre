//! Against a portal of the tests' own on a bus of its own.
#![expect(clippy::unwrap_used, reason = "tests")]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::RecvTimeoutError;

use zbus::blocking::Connection;
use zbus::message::Header;

use super::super::bus::testing::Bus;
use super::*;

const PATIENCE: Duration = Duration::from_secs(5);

/// What a person and their desktop do with a request: 0 is yes.
#[derive(Default)]
struct Desktop {
    refuses: AtomicU32,
    targets: AtomicU32,
    asked: Mutex<Vec<String>>,
}

type Shared = Arc<Desktop>;

/// The request's object, as the specification builds it, answered before the call returns.
fn answer(
    bus: &Connection,
    header: &Header<'_>,
    options: &Results,
    status: u32,
    results: Options<'_>,
) -> OwnedObjectPath {
    let sender = header
        .sender()
        .unwrap()
        .trim_start_matches(':')
        .replace('.', "_");
    let token = String::try_from(options["handle_token"].try_clone().unwrap()).unwrap();
    let path = OwnedObjectPath::try_from(format!("{PATH}/request/{sender}/{token}")).unwrap();
    bus.emit_signal(None::<&str>, &path, REQUEST, "Response", &(status, results))
        .unwrap();
    path
}

struct Pictures {
    bus: Connection,
    desktop: Shared,
    uri: String,
}

#[zbus::interface(name = "org.freedesktop.portal.Screenshot")]
impl Pictures {
    fn screenshot(
        &self,
        #[zbus(header)] header: Header<'_>,
        _parent: String,
        options: Results,
    ) -> OwnedObjectPath {
        let interactive = bool::try_from(options["interactive"].try_clone().unwrap()).unwrap();
        let target = options.get("target").map(|t| u32::try_from(t).unwrap());
        let asked = format!("interactive {interactive}, target {target:?}");
        self.desktop.asked.lock().unwrap().push(asked);
        let status = self.desktop.refuses.load(Ordering::SeqCst);
        let results = Options::from([("uri", self.uri.as_str().into())]);
        answer(&self.bus, &header, &options, status, results)
    }

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn available_targets(&self) -> u32 {
        self.desktop.targets.load(Ordering::SeqCst)
    }
}

struct Shortcuts {
    bus: Connection,
    desktop: Shared,
}

const HELD: &str = "/org/freedesktop/portal/desktop/session/1/ochre";

fn list(keys: &str) -> Vec<(String, Options<'_>)> {
    vec![(
        SHORTCUT_ID.to_owned(),
        Options::from([("trigger_description", keys.into())]),
    )]
}

#[zbus::interface(name = "org.freedesktop.portal.GlobalShortcuts")]
impl Shortcuts {
    fn create_session(
        &self,
        #[zbus(header)] header: Header<'_>,
        options: Results,
    ) -> OwnedObjectPath {
        let results = Options::from([("session_handle", HELD.into())]);
        answer(&self.bus, &header, &options, 0, results)
    }

    fn bind_shortcuts(
        &self,
        #[zbus(header)] header: Header<'_>,
        session: OwnedObjectPath,
        shortcuts: Vec<(String, Results)>,
        _parent: String,
        options: Results,
    ) -> OwnedObjectPath {
        assert_eq!(session.as_str(), HELD);
        let wanted = String::try_from(shortcuts[0].1["preferred_trigger"].try_clone().unwrap());
        self.desktop.asked.lock().unwrap().push(wanted.unwrap());
        let status = self.desktop.refuses.load(Ordering::SeqCst);
        let results = Options::from([("shortcuts", list("Ctrl+Shift+2").into())]);
        answer(&self.bus, &header, &options, status, results)
    }

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        1
    }
}

/// A desktop with both portals; its pictures are the file at `uri`.
fn desktop(bus: &Bus, uri: &str) -> (Shared, Connection) {
    let desktop = Shared::default();
    let service = bus.connect();
    let pictures = Pictures {
        bus: service.clone(),
        desktop: desktop.clone(),
        uri: uri.to_owned(),
    };
    let shortcuts = Shortcuts {
        bus: service.clone(),
        desktop: desktop.clone(),
    };
    service.object_server().at(PATH, pictures).unwrap();
    service.object_server().at(PATH, shortcuts).unwrap();
    service.request_name(PORTAL).unwrap();
    (desktop, service)
}

#[test]
fn the_desktops_picture_of_the_window_in_use_is_read_and_left_alone() {
    let bus = Bus::start();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Bild 1ü.png");
    let png = b"\x89PNG\r\n\x1a\nrest".to_vec();
    std::fs::write(&file, &png).unwrap();
    let uri = format!("file://{}/Bild%201%C3%BC.png", dir.path().display());
    let (desktop, _service) = desktop(&bus, &uri);
    assert!(offers(&bus.connect()));

    desktop.targets.store(ACTIVE_WINDOW | 1, Ordering::SeqCst);
    assert_eq!(screenshot_on(bus.connect()), Ok(Some(png.clone())));
    // A desktop that cannot tell windows apart lets the person pick.
    desktop.targets.store(0, Ordering::SeqCst);
    assert_eq!(screenshot_on(bus.connect()), Ok(Some(png)));
    desktop.refuses.store(1, Ordering::SeqCst);
    assert_eq!(screenshot_on(bus.connect()), Ok(None));
    assert_eq!(
        desktop.asked.lock().unwrap()[..2],
        [
            "interactive false, target Some(8)",
            "interactive true, target None"
        ]
    );
    assert!(file.exists());
    std::fs::write(&file, "text").unwrap();
    desktop.refuses.store(0, Ordering::SeqCst);
    assert!(screenshot_on(bus.connect()).is_err());
}

#[test]
fn the_desktops_shortcut_tells_its_keys_and_presses_until_it_is_let_go() {
    let bus = Bus::start();
    let (desktop, service) = desktop(&bus, "");
    let (told, hears) = channel();
    let connection = bus.connect();
    let shortcut = watch_on(
        move || Ok(connection),
        move |said| {
            let _ = told.send(said);
        },
    )
    .unwrap();
    let next = || hears.recv_timeout(PATIENCE);
    let keys = |keys: &str| Ok(DesktopShortcut::Keys(Some(keys.to_owned())));
    assert_eq!(next(), keys("Ctrl+Shift+2"));
    assert_eq!(*desktop.asked.lock().unwrap(), [TRIGGER]);
    let held = ObjectPath::try_from(HELD).unwrap();
    let emit = |member: &str, id: &str| {
        let body = (&held, id, 0u64, Options::new());
        service
            .emit_signal(None::<&str>, PATH, SHORTCUTS.interface, member, &body)
            .unwrap();
    };
    emit("Activated", "another");
    emit("Activated", SHORTCUT_ID);
    assert_eq!(next(), Ok(DesktopShortcut::Pressed));
    service
        .emit_signal(
            None::<&str>,
            PATH,
            SHORTCUTS.interface,
            "ShortcutsChanged",
            &(&held, list("Super+P")),
        )
        .unwrap();
    assert_eq!(next(), keys("Super+P"));
    drop(shortcut);
    // The thread ends, and its end of the channel with it.
    assert_eq!(next(), Err(RecvTimeoutError::Disconnected));
}

#[test]
fn a_shortcut_the_person_refused_has_no_keys() {
    let bus = Bus::start();
    let (desktop, _service) = desktop(&bus, "");
    desktop.refuses.store(1, Ordering::SeqCst);
    let (told, hears) = channel();
    let connection = bus.connect();
    let _shortcut = watch_on(
        move || Ok(connection),
        move |said| {
            let _ = told.send(said);
        },
    )
    .unwrap();
    assert_eq!(
        hears.recv_timeout(PATIENCE),
        Ok(DesktopShortcut::Keys(None))
    );
}

#[test]
fn a_desktop_that_only_takes_pictures_does_not_offer_it() {
    let bus = Bus::start();
    let service = bus.connect();
    let pictures = Pictures {
        bus: service.clone(),
        desktop: Shared::default(),
        uri: String::new(),
    };
    service.object_server().at(PATH, pictures).unwrap();
    service.request_name(PORTAL).unwrap();
    assert!(!offers(&bus.connect()));
}

#[test]
fn only_files_of_this_machine_are_read() {
    let path = |uri| file_path(uri).map(|path| path.to_string_lossy().into_owned());
    assert_eq!(path("file:///a%20b/c.png").as_deref(), Some("/a b/c.png"));
    assert_eq!(path("file://localhost/a.png").as_deref(), Some("/a.png"));
    for bad in [
        "file://elsewhere/a.png",
        "https://example.com/a.png",
        "file:///a%zz",
        "file:///a%00",
    ] {
        assert_eq!(path(bad), None, "{bad}");
    }
}
