//! Shared by the `ochre` (console: CLI, `serve`, `mcp`) and `ochre-app` (windowed, no
//! console on Windows) binaries.

pub mod access_cli;
#[cfg(target_os = "linux")]
pub mod desktop_entry;
#[cfg(all(target_os = "linux", feature = "ui"))]
pub mod instance;
pub mod network_cli;
pub mod over_ssh;
pub mod owner;
pub mod policy_cli;
pub mod scheme;
pub mod service;
#[cfg(unix)]
pub mod stop;

/// The exit code of an error: 77 when a managed policy stopped Ochre (T3's
/// `SERVER_EXIT_CODE_MANAGED_POLICY`), else 1.
pub fn exit_code_for(error: &anyhow::Error) -> u8 {
    let policy = error.chain().any(|cause| {
        cause.is::<ochre_wire::policy::PolicyError>()
            || matches!(
                cause.downcast_ref::<ochre_engine::OchreError>(),
                Some(ochre_engine::OchreError::Policy(_))
            )
    });
    if policy {
        ochre_engine::policy::EXIT_CODE_MANAGED_POLICY
    } else {
        1
    }
}

use std::process::ExitCode;
use std::time::Duration;
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Logs to stderr (`OCHRE_LOG`, default warn). An owner also writes T3's trace file under the
/// data dir; keep the returned guard alive, it flushes the file on drop.
pub fn init_tracing(owner: bool) -> Option<ochre_engine::trace::TraceGuard> {
    use ochre_engine::trace::{TraceConfig, TraceGuard, TraceLayer, TraceSink};
    let stderr = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_filter(
            tracing_subscriber::EnvFilter::try_from_env("OCHRE_LOG")
                .unwrap_or_else(|_| "warn".into()),
        );
    let trace = owner.then(|| {
        let config = TraceConfig::from_env(&ochre_engine::paths::home());
        let sink = TraceSink::start(&config);
        let layer = TraceLayer::new(sink.clone(), &config).with_filter(config.max_level());
        (layer, TraceGuard::new(sink))
    });
    let (layer, guard) = match trace {
        Some((layer, guard)) => (Some(layer), Some(guard)),
        None => (None, None),
    };
    let _ = tracing_subscriber::registry()
        .with(stderr)
        .with(layer)
        .try_init();
    guard
}

/// The prompt link the app was started with: what the OS passes when `ochre://` is opened.
pub fn link_arg() -> Option<String> {
    std::env::args()
        .nth(1)
        .filter(|arg| ochre_engine::prompt_link::is_prompt_link(arg))
}

/// Hands a prompt link to the running Ochre. `Ok(true)`: its window has it; `Ok(false)`: none
/// is running, so the caller starts one with the link; `Err`: it is running but cannot show it.
pub async fn forward_link(url: &str) -> Result<bool, String> {
    let Some(endpoint) = owner::read_endpoint() else {
        return Ok(false);
    };
    if !owner::alive(&endpoint).await {
        return Ok(false);
    }
    ochre_mcp::client::call_tool(
        &endpoint,
        "open_prompt_link",
        serde_json::json!({ "url": url }),
    )
    .await
    .map_err(|e| e.message)?;
    #[cfg(all(target_os = "linux", feature = "ui"))]
    let _ = tokio::task::spawn_blocking(|| instance::raise(&ochre_engine::paths::home())).await;
    Ok(true)
}

/// What asks something of the window from outside, for the platform it is opened with.
#[cfg(feature = "ui")]
static REQUESTS: std::sync::Mutex<Option<ochre_ui::Requests>> = std::sync::Mutex::new(None);

#[cfg(feature = "ui")]
fn platform(
    home: std::path::PathBuf,
    handle: tokio::runtime::Handle,
    closing: ochre_ui::ClosingStops,
) -> std::sync::Arc<ochre_ui::NativePlatform> {
    let platform = ochre_ui::NativePlatform::new(home, handle).with_closing(closing);
    let requests = REQUESTS.lock().unwrap_or_else(|e| e.into_inner()).take();
    std::sync::Arc::new(match requests {
        Some(requests) => platform.with_requests(requests),
        None => platform,
    })
}

/// Closes the window at SIGTERM, SIGINT and SIGHUP and at the end of the session, as its own
/// button would but without a question. A second signal ends a process that does not get there.
#[cfg(all(target_os = "linux", feature = "ui"))]
fn close_when_told(
    rt: &tokio::runtime::Runtime,
    window: std::sync::mpsc::Sender<ochre_ui::WindowRequest>,
) -> anyhow::Result<()> {
    let mut stop = {
        let _in = rt.enter();
        stop::Stop::listen()?.with_session_end()
    };
    rt.spawn(async move {
        stop.recv().await;
        let _ = window.send(ochre_ui::WindowRequest::Quit);
        stop.recv().await;
        std::process::exit(1);
    });
    Ok(())
}

/// A second start with a link while the first one is still starting: waits for its owner.
#[cfg(all(target_os = "linux", feature = "ui"))]
async fn forward_when_up(link: &str) -> anyhow::Result<()> {
    running_owner(Duration::from_secs(15)).await?;
    match forward_link(link).await {
        Ok(true) => Ok(()),
        Ok(false) => anyhow::bail!("the Ochre that is starting did not take the link"),
        Err(message) => Err(anyhow::Error::msg(message)),
    }
}

/// When `ssh` started this program to ask the person something ([`ochre_client::ssh`]): passes that
/// on to the window and says how the process ends.
pub fn answer_ssh() -> Option<ExitCode> {
    ochre_client::ssh::answer_if_asked().map(|answered| ExitCode::from(u8::from(!answered)))
}

/// What `ochre-app` does: the window, started from a desktop rather than a terminal.
pub fn app_main() -> ExitCode {
    if let Some(answered) = answer_ssh() {
        return answered;
    }
    ochre_engine::compat_layer::keep_detectors_from_children();
    ochre_engine::clean_env::adopt();
    let link = link_arg();
    let _trace = init_tracing(true);
    let result = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(anyhow::Error::from)
        .and_then(|rt| {
            // A prompt link goes to the Ochre that is already open; only without one does this
            // process become the app.
            if let Some(url) = &link {
                match rt.block_on(forward_link(url)) {
                    Ok(true) => return Ok(ExitCode::SUCCESS),
                    Ok(false) => {}
                    Err(message) => {
                        show_startup_error(&message);
                        return Ok(ExitCode::FAILURE);
                    }
                }
            }
            desktop(&rt, vec![], link)
        });
    result.unwrap_or_else(|e| {
        let home = ochre_engine::paths::home();
        let _ = std::fs::create_dir_all(&home);
        let _ = std::fs::write(home.join("ochre-app.log"), format!("{e:#}\n"));
        let code = exit_code_for(&e);
        if code == ochre_engine::policy::EXIT_CODE_MANAGED_POLICY {
            show_startup_error(&format!("{e:#}"));
        }
        ExitCode::from(code)
    })
}

/// Whether this program was started under the name `ochre-app`. The AppImage holds one program
/// with a link of that name to it: the two are the same code, and two copies double its size.
#[cfg(target_os = "linux")]
pub fn started_as_app() -> bool {
    std::env::args_os()
        .next()
        .is_some_and(|name| std::path::Path::new(&name).file_name() == Some("ochre-app".as_ref()))
}

/// Runs the desktop window as the engine owner until it closes, opening `link` first.
#[cfg(feature = "ui")]
pub fn desktop(
    rt: &tokio::runtime::Runtime,
    ui_args: Vec<String>,
    link: Option<String>,
) -> anyhow::Result<ExitCode> {
    ochre_client::trace::start();
    ochre_client::trace::set_rss(resident_bytes);
    ochre_client::trace::mark("start");
    // Arguments are for checks without a window.
    #[cfg(target_os = "linux")]
    let _instance = if ui_args.is_empty() {
        let home = ochre_engine::paths::home();
        match instance::claim(&home)? {
            instance::Claim::First(instance, requests, window) => {
                *REQUESTS.lock().unwrap_or_else(|e| e.into_inner()) = Some(requests);
                close_when_told(rt, window)?;
                desktop_entry::keep_current(&home);
                Some(instance)
            }
            instance::Claim::Second => {
                if let Some(link) = &link {
                    rt.block_on(forward_when_up(link))?;
                }
                return Ok(ExitCode::SUCCESS);
            }
            instance::Claim::Silent => None,
        }
    } else {
        None
    };
    // `ochre ui --open-link <url> --snap ...`: a link for the headless UI checks.
    let mut ui_args = ui_args;
    let mut link = link;
    if let Some(at) = ui_args.iter().position(|a| a == "--open-link")
        && at + 1 < ui_args.len()
    {
        link = Some(ui_args[at + 1].clone());
        ui_args.drain(at..=at + 1);
    }
    // `OCHRE_UI_LINK`: `local` always starts the owner in this process and uses the in-process
    // link; `ws` always uses the WebSocket, starting the owner here when none runs ("always
    // remote": it never takes a lost owner's place); anything else (`auto`, unset) attaches to a
    // running owner and otherwise becomes the owner and uses the in-process link, and when the
    // owner it attached to goes away takes the home over and carries on in-process (ADR-033).
    let mode = std::env::var("OCHRE_UI_LINK")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if mode != "local" {
        if rt.block_on(running_owner(Duration::ZERO))?.is_some() {
            return attach(rt, ui_args, link, mode != "ws");
        }
        if mode == "ws" {
            return match rt.block_on(owner::become_owner(0)) {
                Ok((ochre, lock)) => {
                    if let Some(link) = &link {
                        ochre.queue_prompt_link(link);
                    }
                    keep_owner(ochre, lock);
                    attach(rt, ui_args, None, false)
                }
                // Another process took the home just now: attach to it.
                Err(error) => match rt.block_on(running_owner(Duration::from_secs(5)))? {
                    Some(_) => attach(rt, ui_args, link, false),
                    None => Err(error),
                },
            };
        }
    }
    let (ochre, _lock) = match rt.block_on(owner::become_owner(0)) {
        Ok(owned) => owned,
        // Another process took the home between the look above and now (a service or a second
        // window starting): give it a moment, then attach to it.
        Err(error) if mode != "local" => {
            match rt.block_on(running_owner(Duration::from_secs(5)))? {
                Some(_) => return attach(rt, ui_args, link, true),
                None => return Err(error),
            }
        }
        Err(error) => return Err(error),
    };
    if let Some(link) = link {
        ochre.queue_prompt_link(&link);
    }
    // The window talks to the engine as a remote one would, over the in-process link.
    let handle = rt.handle().clone();
    let link = ochre_host::local::link(ochre.clone(), ochre_host::Scopes::owner(), &handle);
    let client = ochre_client::Client::over(link, &handle);
    ochre_client::trace::mark("link");
    // The first frame reads key rules and themes, and shows the lists, so they are in before the
    // window exists.
    client.refresh_blocking();
    ochre_client::trace::mark("refreshed");
    client.synced_blocking(Duration::from_secs(10));
    ochre_client::trace::mark("synced");
    let engine = ochre.clone();
    let others = other_machines(&ochre.config().home, &handle);
    let platform = platform(
        ochre.config().home.clone(),
        handle,
        std::sync::Arc::new(move || Some(engine.work_in_progress())),
    );
    let ran = ochre_ui::run(client, platform, Some(others), ui_args);
    rt.block_on(ochre.reach().close());
    ran.map(|()| ExitCode::SUCCESS)
}

/// This process's resident bytes, for `OCHRE_UI_TRACE`.
#[cfg(feature = "ui")]
fn resident_bytes() -> u64 {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let pid = Pid::from_u32(std::process::id());
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_memory(),
    );
    system.process(pid).map_or(0, |p| p.memory())
}

/// The owner of this home when one answers (waiting up to `wait` for one that is starting).
/// An owner started with other `OCHRE_*_BIN` overrides is refused, as the CLI does.
#[cfg(feature = "ui")]
async fn running_owner(wait: Duration) -> anyhow::Result<Option<ochre_mcp::Endpoint>> {
    let deadline = std::time::Instant::now() + wait;
    loop {
        if let Some(endpoint) = owner::read_endpoint()
            && owner::alive(&endpoint).await
        {
            owner::refuse_other_binaries(&endpoint, &ochre_engine::Config::from_env())?;
            return Ok(Some(endpoint));
        }
        if std::time::Instant::now() >= deadline {
            return Ok(None);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The paired machines of this home, which every window of it can switch to.
#[cfg(feature = "ui")]
fn other_machines(
    home: &std::path::Path,
    handle: &tokio::runtime::Handle,
) -> ochre_ui::OtherMachines {
    let programs = ochre_client::ssh::Programs::from_env();
    let tunnels = ochre_client::ssh::Tunnels::new(programs, handle.clone());
    let list = ochre_client::machines::Machines::with_tunnels(home, tunnels);
    ochre_ui::OtherMachines::new(list, handle.clone())
}

/// The owner this process holds when it started or took over the home for a window that talks to
/// it over the WebSocket or after the link switched; held until the process ends.
#[cfg(feature = "ui")]
static OWNED: std::sync::Mutex<Vec<(ochre_engine::Ochre, std::fs::File)>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(feature = "ui")]
fn keep_owner(ochre: ochre_engine::Ochre, lock: std::fs::File) {
    OWNED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((ochre, lock));
}

/// The work that ends with this process: `None` while another process is the owner, so closing
/// an attached window stops nothing.
#[cfg(feature = "ui")]
fn owned_work() -> Option<Vec<ochre_wire::closing::Work>> {
    let ochre = {
        let owned = OWNED.lock().unwrap_or_else(|e| e.into_inner());
        owned.last()?.0.clone()
    };
    Some(ochre.work_in_progress())
}

/// What a window attached to another owner asks when that link has been down a while: take the
/// home over when its lock is free, and carry the same client on over the in-process link. The
/// background service restarts its own owner, so a home it manages is left to it.
#[cfg(feature = "ui")]
fn takeover_hook(handle: tokio::runtime::Handle) -> ochre_client::ws::Takeover {
    std::sync::Arc::new(move || {
        let handle = handle.clone();
        Box::pin(async move {
            if service::launcher_running(&ochre_engine::paths::home()) {
                return None;
            }
            let (ochre, lock) = owner::become_owner(0).await.ok()?;
            keep_owner(ochre.clone(), lock);
            let serve: ochre_client::ws::Serve = Box::new(move |end| {
                ochre_host::local::serve_end(ochre, ochre_host::Scopes::owner(), end, &handle);
            });
            Some(serve)
        })
    })
}

/// The window as a client of the owner that already runs, over its WebSocket. It opens even when
/// the link is down: the window then says so and offers to reconnect.
#[cfg(feature = "ui")]
fn attach(
    rt: &tokio::runtime::Runtime,
    ui_args: Vec<String>,
    link: Option<String>,
    may_own: bool,
) -> anyhow::Result<ExitCode> {
    let home = ochre_engine::paths::home();
    let handle = rt.handle().clone();
    if let Some(link) = link {
        rt.block_on(forward_link(&link))
            .map_err(anyhow::Error::msg)?;
    }
    let takeover = may_own.then(|| takeover_hook(handle.clone()));
    let client =
        ochre_client::ws::connect_home_or_own(&home, &handle, Default::default(), takeover);
    ochre_client::trace::mark("link");
    // The first frame reads key rules and themes, and shows the lists, so they are in before the
    // window exists; a host that does not answer shows its state instead.
    client.synced_blocking(Duration::from_secs(10));
    ochre_client::trace::mark("synced");
    if client.connection().is_connected() {
        client.refresh_blocking();
    }
    ochre_client::trace::mark("refreshed");
    let others = other_machines(&home, &handle);
    let platform = platform(home, handle, std::sync::Arc::new(owned_work));
    let ran = ochre_ui::run(client, platform, Some(others), ui_args);
    let owned: Vec<_> = {
        let owned = OWNED.lock().unwrap_or_else(|e| e.into_inner());
        owned.iter().map(|(ochre, _)| ochre.clone()).collect()
    };
    for ochre in owned {
        rt.block_on(ochre.reach().close());
    }
    ran.map(|()| ExitCode::SUCCESS)
}

#[cfg(not(feature = "ui"))]
pub fn desktop(
    _rt: &tokio::runtime::Runtime,
    _ui_args: Vec<String>,
    _link: Option<String>,
) -> anyhow::Result<ExitCode> {
    anyhow::bail!(
        "this build has no desktop UI; rebuild with `--features ui`, or run `ochre serve`"
    )
}

/// Tells the user why the windowed app did not start: it has no console, and a managed
/// policy the administrator must fix is not something the log file alone explains. A message
/// box through PowerShell, since this crate has no `unsafe`.
pub fn show_startup_error(message: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                "Add-Type -AssemblyName PresentationFramework; [void][System.Windows.MessageBox]::Show($env:OCHRE_STARTUP_ERROR, 'Ochre')",
            ])
            .env("OCHRE_STARTUP_ERROR", message)
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .status();
    }
    #[cfg(not(windows))]
    {
        use std::io::IsTerminal;
        eprintln!("{message}");
        if !std::io::stderr().is_terminal() {
            show_message(message);
        }
    }
}

/// A message box of whichever program the desktop has for one.
#[cfg(not(windows))]
fn show_message(message: &str) {
    if ["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .all(|name| std::env::var_os(name).is_none())
    {
        return;
    }
    let zenity = ["--error", "--no-markup", "--title=Ochre", "--text"];
    for (program, args) in [
        ("zenity", zenity.as_slice()),
        ("kdialog", ["--title", "Ochre", "--error"].as_slice()),
        ("xmessage", ["-center"].as_slice()),
    ] {
        if std::process::Command::new(program)
            .args(args)
            .arg(message)
            .status()
            .is_ok()
        {
            return;
        }
    }
}
