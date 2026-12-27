//! A paired machine that wants something of this computer: each way host data could reach a local
//! open, read, write or launch, tried on a window of that machine. Neither side is real: this
//! computer is a [`Recorder`] and the machine a [`FakeHost`]. An engine in this process would open
//! what it is asked to right here, so none may stand in for the machine.

#![allow(clippy::unwrap_used, reason = "tests")]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ochre_client::{Client, Link};
use ochre_wire::keybindings::Keybindings;
use ochre_wire::settings::Settings;
use ochre_wire::workspace::AssetRef;
use ochre_wire::{Slices, Update};
use rune::{Env, Runtime};

use crate::app::{AppState, Incoming};
use crate::fake_host::FakeHost;
use crate::fanout::ToastAction;
use crate::platform::MachinePlatform;
use crate::platform::recorder::Recorder;

/// Places a host would like this computer to look at.
const FOREIGN: [&str; 4] = [
    r"\\evil.test\share\x.png",
    "//evil.test/share/x.png",
    r"C:\Windows\win.ini",
    "/etc/passwd",
];

struct Bench {
    ui: Runtime<AppState>,
    host: FakeHost,
    /// The Ochre of the computer the window is on.
    here: FakeHost,
    computer: Arc<Recorder>,
}

/// A window on a machine that says `slices`, on a computer with settings of its own.
fn bench(slices: Slices) -> Bench {
    bench_on(slices, Settings::default())
}

fn bench_on(slices: Slices, settings: Settings) -> Bench {
    let rt = crate::test_home::keep(tokio::runtime::Runtime::new().unwrap());
    let host = FakeHost {
        slices,
        ..FakeHost::default()
    };
    let (link, end) = Link::pair();
    rt.spawn(host.clone().serve(end));
    let client = Client::over(link, &rt);
    rt.block_on(client.refresh());

    let computer = Arc::new(Recorder::new());
    let folder = computer.folder().to_owned();
    let here = FakeHost {
        slices: Slices {
            settings: Some(settings),
            ..Slices::default()
        },
        ..FakeHost::default()
    };
    let (link, end) = Link::pair();
    rt.spawn(here.clone().serve(end));
    let own = Client::over(link, &rt);
    rt.block_on(own.refresh());
    let mut state = AppState::parked(
        client,
        Arc::new(MachinePlatform::new(computer.clone(), folder)),
        &own,
    );
    state.front = true;
    state.rt = Some(rt);
    let project = crate::palette::tests::project("p1", "work");
    state.threads = vec![crate::palette::tests::summary("t1", "One", &project.id, 10)];
    state.projects = vec![project];
    let mut ui = Runtime::new(
        state,
        crate::view::view,
        (1200.0, 800.0),
        Env::new(true, 1.0),
    );
    ui.use_clipboard(&rune::clipboard::memory());
    let mut bench = Bench {
        ui,
        host,
        here,
        computer,
    };
    bench.act(|state, tx| {
        state.setup(Arc::new(|| {}));
        state.select_thread("t1".into(), tx);
    });
    bench
}

impl Bench {
    /// Does `act` in the window and lets it take in what comes of it.
    fn act(&mut self, act: impl FnOnce(&mut AppState, &mut rune::Tx)) {
        self.ui.update(act);
        // Answers of the host come over its own runtime.
        for turn in 0..12 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            self.ui.update(move |state, tx| {
                state.poll(f64::from(turn), tx);
            });
            self.ui.frame(1.0 / 60.0);
        }
    }

    fn opened(&mut self) -> Vec<String> {
        let paths = self.ui.take_path_requests();
        assert!(paths.is_empty(), "opened here: {paths:?}");
        self.ui.take_url_requests()
    }

    fn state<T>(&mut self, read: impl FnOnce(&mut AppState) -> T) -> T {
        let mut out = None;
        self.ui.update(|state, _| out = Some(read(state)));
        out.unwrap()
    }

    #[track_caller]
    fn untouched(&mut self) {
        assert_eq!(self.opened(), Vec::<String>::new());
        let asked = self.computer.asked();
        assert!(asked.is_empty(), "asked of this computer: {asked:#?}");
        // Its own screen is not this window's to use either.
        for method in ["editor_open", "open_asset_on_host", "prompt_links_take"] {
            assert!(!self.host.was_asked(method), "{method}");
        }
    }

    #[track_caller]
    fn refused(&mut self) {
        let told = self.state(|state| state.toasts.drain(..).any(|toast| toast.error));
        assert!(told, "nobody was told why");
        self.untouched();
    }
}

#[test]
fn a_window_on_another_machine_starts_without_touching_this_computer() {
    bench(Slices::default()).untouched();
}

#[test]
fn links_open_only_as_web_addresses_elsewhere() {
    let mut bench = bench(Slices::default());
    for link in [
        "http://localhost:3000/",
        "file:///C:/Windows/System32/calc.exe",
        r"\\evil.test\share\x.exe",
        "ochre://new?prompt=x",
        "mailto:a@b.c",
    ] {
        bench.act(move |state, tx| state.open_host_url(link, tx));
        bench.refused();
        bench.act(move |state, tx| state.open_link(link, true, tx));
        bench.refused();
        bench.act(move |state, tx| {
            state.run_toast_action(&ToastAction::OpenLink(link.to_owned()), 0, tx);
        });
        bench.refused();
    }
    bench.act(|state, tx| state.open_link("https://example.com/a", true, tx));
    assert_eq!(bench.opened(), ["https://example.com/a"]);
    bench.untouched();
}

#[test]
fn a_servers_address_is_not_opened_here() {
    let mut bench = bench(Slices::default());
    for external in [false, true] {
        bench.act(move |state, tx| {
            let server = ochre_wire::port_scanner::DiscoveredLocalServer {
                host: "localhost".into(),
                port: 3000,
                url: "http://localhost:3000/".into(),
                process_name: None,
                pid: None,
                terminal: None,
                agent: None,
            };
            state.open_server(&server, external, tx);
        });
        bench.refused();
    }
}

#[test]
fn media_and_attachments_are_never_files_of_this_computer() {
    let mut bench = bench(Slices::default());
    for path in FOREIGN {
        let asset = AssetRef::Media { path: path.into() };
        let local = bench.state(move |state| state.local_path(&asset));
        assert_eq!(local, None);
        bench.act(move |state, tx| {
            if let Some(media) = state.linked_media(path) {
                state.open_media_file(&media, tx);
            }
            state.open_attachment(path, tx);
            state.download_file(path, tx);
            state.host_fs.attachment_size(path);
            state.host_fs.image_size(path);
        });
        bench.untouched();
    }
}

#[test]
fn a_copy_goes_only_where_the_person_said() {
    let mut bench = bench(Slices::default());
    let own = bench.computer.own.clone();
    let (picked, other) = (own.join("picked.png"), own.join("other.png"));
    let platform = bench.state(|state| state.platform.clone());
    platform.user_chose(std::slice::from_ref(&picked));
    platform.write(&picked, b"x").unwrap();
    assert!(platform.write(&other, b"x").is_err());
    let asked = bench.computer.asked();
    assert_eq!(asked, [format!("write {}", picked.display())]);
    for (name, plain) in [
        (r"..\..\Startup\run.exe", "run.exe"),
        ("a/b/c.png", "c.png"),
        ("report\u{202e}gpj.exe", "reportgpj.exe"),
        ("..", "file"),
        ("", "file"),
    ] {
        assert_eq!(crate::dialogs::plain_name(name), plain);
    }
    #[cfg(windows)]
    assert_eq!(
        crate::dialogs::plain_name("a.txt:evil.exe"),
        "a.txtevil.exe"
    );
}

#[test]
fn a_path_in_a_chat_or_a_terminal_is_looked_up_on_its_host() {
    let mut bench = bench(Slices::default());
    for path in FOREIGN {
        for href in [
            path.to_owned(),
            format!("file://{path}"),
            format!("{path}:3"),
        ] {
            bench.act(move |state, tx| {
                state.file_link(&href);
                state.open_chat_link(&href, false, tx);
                state.open_chat_link(&href, true, tx);
                let target = crate::chat_links::FileTarget {
                    path: href.clone().into(),
                    line: None,
                    column: None,
                };
                state.open_file_link(&target, true, tx);
                state.open_file_link(&target, false, tx);
                let link = crate::links_ui::TerminalLink {
                    row: 0,
                    start: 0,
                    end: 1,
                    text: href,
                    kind: crate::terminal_links::LinkKind::Path,
                };
                state.terminal_link_activate(&link, true, tx);
                state.terminal_link_activate(&link, false, tx);
            });
            bench.untouched();
        }
    }
}

#[test]
fn no_editor_and_no_file_manager_is_started() {
    let mut bench = bench(Slices::default());
    bench.act(|state, tx| {
        for path in FOREIGN {
            state.open_in_editor(None, path.into(), true);
            state.open_in_editor(Some("vscode"), path.into(), false);
            state.reveal_here(Path::new(path), tx);
            state.run_toast_action(&ToastAction::RevealSettings(path.into()), 0, tx);
            state.run_toast_action(&ToastAction::Reveal(path.into()), 0, tx);
            state.run_toast_action(&ToastAction::CopyImage(path.into()), 0, tx);
            state.open_keybindings_file(Path::new(path), tx);
        }
        assert!(!state.open_favorite_editor());
    });
    bench.refused();
    assert!(bench.state(|state| state.extra.editors.editors.is_empty()));
}

#[test]
fn prompt_links_stay_with_the_machine_they_were_opened_on() {
    let mut bench = bench(Slices::default());
    let sender = bench.state(|state| state.sender.clone());
    sender.send(Incoming::Update(Update::PromptLink)).unwrap();
    bench.act(|_, _| {});
    bench.untouched();
}

#[test]
fn a_speech_key_typed_here_stays_on_this_computer() {
    use ochre_wire::read_aloud::ReadAloudProvider;
    use ochre_wire::voice::CloudProvider as Provider;
    let mut bench = bench(Slices::default());
    bench.act(|state, _| {
        state.open_cloud_dialog(Provider::OpenAi);
        state.voice.page.cloud.as_mut().unwrap().key.text = "typed-here".into();
        state.cloud_submit(false);
        state.open_read_aloud_key(ReadAloudProvider::Xai);
        state.read_aloud.key.as_mut().unwrap().key.text = "typed-here".into();
        state.read_aloud_key_submit(false);
    });
    // It is asked about its own keys for forges, never about these.
    let asked = format!("{:?}", bench.host.asked_for("secret_has"));
    for provider in ["openai", "xai"] {
        assert!(!asked.to_lowercase().contains(provider), "{asked}");
    }
    assert!(!bench.host.was_asked("secret_set"));
    assert_eq!(bench.here.asked_for("secret_set").len(), 2);
}

/// Settings that say to listen, to watch the keyboard and to look different.
fn listening(language: &str) -> Settings {
    let mut settings = Settings {
        working_shelf: false,
        language: language.into(),
        ..Settings::default()
    };
    settings.snap_shot.enabled = true;
    settings.voice.destination = ochre_wire::voice::Destination::Local;
    settings
}

#[test]
fn its_settings_and_keys_do_not_become_this_computers() {
    crate::shelf::set_working_shelf(true);
    let language = ochre_i18n::active_locale();
    let own = Settings {
        language: language.clone(),
        ..Settings::default()
    };
    let other = if language.starts_with("de") {
        "fr"
    } else {
        "de"
    };
    let slices = Slices {
        settings: Some(listening(other)),
        keybindings: Keybindings {
            custom: vec![ochre_wire::keybindings::rule(
                "enter",
                "sidebar.toggle",
                None,
            )],
            ..Keybindings::default()
        },
        ..Slices::default()
    };
    let mut bench = bench_on(slices, own.clone());
    bench.act(|state, _| {
        assert_eq!(state.settings.voice, Settings::default().voice);
        assert!(!state.settings.snap_shot.enabled);
        assert!(state.settings.working_shelf);
        assert!(state.keys_in_force().custom.is_empty());
        state.save_settings();
        state.sync_snap_shot_hook();
        assert!(!state.snap_shot_watched());
    });
    assert!(crate::shelf::working_shelf());
    assert_eq!(ochre_i18n::active_locale(), language);
    assert!(!bench.host.was_asked("settings_update"));
    assert!(!bench.here.was_asked("settings_update"));
    bench.untouched();
}

/// The microphones, and everything else that is set for this computer, stay on it, whoever saves
/// the settings of a machine's window.
#[test]
fn the_machine_is_not_told_the_settings_of_this_computer() {
    let slices = Slices {
        settings: Some(Settings::default()),
        ..Slices::default()
    };
    let mut bench = bench_on(slices, listening("en"));
    let voice = crate::settings_view::PAGES
        .iter()
        .position(|page| *page == "Voice")
        .unwrap();
    bench.act(move |state, _| state.select_settings_page(voice));
    assert!(!bench.state(|state| state.settings.voice.microphones.is_empty()));
    bench.act(|state, _| {
        state.settings.auto_pull = true;
        state.save_settings();
    });
    let told = bench.host.asked_for("settings_update");
    let only = Settings {
        auto_pull: true,
        ..Settings::default()
    };
    assert_eq!(told.len(), 1, "opening the page tells the machine nothing");
    let told: ochre_wire::SettingsUpdate = serde_json::from_value(told[0].clone()).unwrap();
    assert_eq!(told.settings, only);
    let kept = bench.here.asked_for("settings_update");
    assert!(!kept.is_empty(), "this computer remembers its microphones");
    for write in kept {
        assert_eq!(write["settings"]["auto_pull"], false);
    }
}

/// Without this computer's settings a window would listen on the machine's word.
#[test]
fn a_window_that_only_has_the_machines_settings_does_not_listen() {
    let slices = Slices {
        settings: Some(listening("en")),
        ..Slices::default()
    };
    let mut bench = bench(slices);
    let (client, platform) = bench.state(|s| (s.client.clone(), s.platform.clone()));
    // As if it had been opened without `AppState::parked`.
    let (link, end) = Link::pair();
    let rt = bench.state(|s| s.rt.clone().unwrap());
    rt.spawn(bench.host.clone().serve(end));
    let alone = Client::over(link, &rt);
    rt.block_on(alone.refresh());
    drop(client);
    let mut state = AppState::new(alone, platform);
    assert!(state.settings.snap_shot.enabled);
    let mut tx = rune::Tx::default();
    state.sync_snap_shot_hook();
    state.voice_start(crate::voice_ui::Target::Composer(None), &mut tx);
    state.refresh_voice_microphones();
    state.mic_test_start();
    assert!(!state.voice_shortcut(&mut tx));
    std::thread::sleep(std::time::Duration::from_millis(50));
    bench.untouched();
}

#[test]
fn a_folder_of_this_computer_is_not_told_to_the_machine() {
    let mut bench = bench(Slices::default());
    let own = bench.computer.own.clone();
    let (folder, file) = (own.join("private"), own.join("note.txt"));
    bench.computer.put(&folder.join("inside.txt"), b"text");
    bench.computer.put(&file, b"text");
    let paths = vec![folder, file];
    let before = bench.state(|state| state.projects.len());
    bench.act(move |state, _| {
        state.drop_on_sidebar(&paths[..1]);
        state.attach_paths(paths);
    });
    let (text, projects, attached) = bench.state(|state| {
        let composer = &state.main_composer;
        let text = composer.edit.text.clone();
        (text, state.projects.len(), composer.pending.len())
    });
    assert!(!text.contains("private"));
    // The file itself goes, as bytes.
    assert_eq!((projects, attached), (before, 1));
    let asked = bench.computer.asked();
    assert!(
        asked.iter().all(|what| !what.starts_with("list ")),
        "{asked:?}"
    );
}

/// The window's own code by file, each on one line and without its tests: a call may be broken
/// over lines. `native/` is this computer, and `platform/` hands on what it checked.
pub(crate) fn window_code() -> Vec<(String, String)> {
    fn walk(folder: &Path, files: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, files);
            } else if path.extension().is_some_and(|e| e == "rs") {
                files.push(path);
            }
        }
    }
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    walk(&source, &mut files);
    let code = files.into_iter().filter_map(|file| {
        let name = file.strip_prefix(&source).unwrap().to_string_lossy();
        let name = name.replace('\\', "/");
        if name.starts_with("native/")
            || name.starts_with("platform")
            || name.ends_with("_tests.rs")
        {
            return None;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        // The tests of a file come last in it.
        let tests = text
            .match_indices("#[cfg(test)]")
            .map(|(at, _)| at)
            .find(|at| {
                let rest = &text[*at..];
                let head: String = rest.lines().take(6).collect::<Vec<_>>().join("\n");
                head.contains("mod ") && head.contains('{')
            });
        let code: String = text[..tests.unwrap_or(text.len())]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .replace(" .", ".");
        Some((name, code))
    });
    code.collect()
}

/// Every line of the window's code that reaches past [`Platform`] or the gates in
/// `host_links.rs`. A new one belongs behind them; one that no host data can reach is added here.
#[test]
fn nothing_goes_around_the_gates() {
    const REACHES: [&str; 17] = [
        ".open_url(",
        ".open_url_same_tab(",
        ".open_url_then(",
        ".open_path(",
        ".reveal_path(",
        "std::fs::",
        "Command::new(",
        "std::env::",
        "tx.open_files(",
        "tx.open_file(",
        "tx.open_folder(",
        "tx.save_file(",
        "Microphones::default(",
        "list_microphones(",
        ".capture_foreground(",
        ".watch_modifier_pair(",
        ".watch_desktop_shortcut(",
    ];
    // The file, how many times, and why it may.
    const ALLOWED: [(&str, usize, &str); 12] = [
        ("host_links.rs", 1, "the gate for links"),
        ("diagnostics_ui.rs", 1, "a button only beside the host"),
        (
            "open_in.rs",
            2,
            "asks the platform, which answers for a paired machine itself",
        ),
        (
            "app_icon.rs",
            5,
            "this computer's icon; not drawn for a paired machine",
        ),
        ("dialogs.rs", 5, "the person picks; zenity and kdialog"),
        (
            "page_surface.rs",
            1,
            "a web view's own file field; a machine has no web views",
        ),
        (
            "media_player.rs",
            1,
            "a clip's file, only at a path `local_path` gives; a machine has none",
        ),
        ("pr_page.rs", 1, "git, only beside the host"),
        ("triage_ui.rs", 1, "the system's name"),
        ("voice_ui.rs", 3, "behind `voice_allowed`"),
        ("voice_page.rs", 1, "behind `voice_allowed`"),
        ("snap_shot_ui.rs", 3, "behind `own_look`, and only in front"),
    ];
    let mut wrong = Vec::new();
    for (name, code) in window_code() {
        let found: usize = REACHES
            .iter()
            .map(|reach| code.matches(reach).count())
            .sum();
        let allowed = ALLOWED.iter().find(|(file, ..)| *file == name);
        if found != allowed.map_or(0, |(_, count, _)| *count) {
            wrong.push(format!("{name}: {found}"));
        }
    }
    assert!(wrong.is_empty(), "past the gates: {wrong:#?}");
}
