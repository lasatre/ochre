//! Engine ownership: one process per data dir holds `owner.lock`, runs the engine and serves MCP.

use anyhow::{Context, bail};
use ochre_engine::{Config, Ochre};
use ochre_mcp::Endpoint;
use serde_json::{Value, json};
use std::fs::File;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Where the browser client's files are, when `ochre serve --web-dir` said so (else
/// `OCHRE_WEB_DIR`, the folder `web` next to the program, or `web` in the data folder).
pub static WEB_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Takes the owner lock, opens the engine and starts MCP. Keep the returned file alive: dropping
/// it releases ownership.
pub async fn become_owner(port: u16) -> anyhow::Result<(Ochre, File)> {
    let mut config = Config::from_env();
    ochre_engine::process::contain_child_processes();
    std::fs::create_dir_all(&config.home).with_context(|| config.home.display().to_string())?;
    let lock = File::create(config.home.join("owner.lock"))?;
    if lock.try_lock().is_err() {
        if std::env::var_os("OCHRE_SERVICE_LAUNCHER").is_none()
            && crate::service::launcher_running(&config.home)
        {
            bail!(
                "the Ochre background service owns {}; run `ochre service uninstall` to use the window again",
                config.home.display()
            );
        }
        bail!("another Ochre already owns {}", config.home.display());
    }
    #[cfg(windows)]
    if ochre_os::console::share() {
        ochre_git::share_console();
    }
    let (shell_changed, shell_changes) = tokio::sync::watch::channel(());
    ochre_engine::shell_env::start(&config.home, move || {
        let _ = shell_changed.send(());
    });
    // Bound before the engine opens, so a turn it resumes at once gets Ochre's server too.
    let listener = ochre_mcp::bind(port).await?;
    config.mcp_port = listener.local_addr()?.port();
    ochre_engine::outside::allow(config.claude_binary.as_deref());
    let manifest = ochre_engine::model_manifest::Source::from_env(config.claude_binary.as_deref());
    let ochre = Ochre::open(config).await?;
    ochre.watch_network(ochre_engine::provider::network_watch::read);
    ochre.watch_shell_env(shell_changes);
    ochre.use_model_manifest(manifest);
    ochre.start_keep_awake();
    // The host routes ride on MCP's loopback port and are also served on their own listeners
    // (loopback for Tailscale and the tunnel, and the private networks when the user turns Network
    // access on); MCP, the hooks and the owner's token are never on those.
    let web = ochre_host::web::locate(
        WEB_DIR
            .get()
            .cloned()
            .or_else(|| std::env::var_os("OCHRE_WEB_DIR").map(Into::into)),
        &ochre.config().home,
    );
    let routes = ochre_host::router_with_web(
        ochre.clone(),
        ochre_mcp::load_or_create_token(&config_home(&ochre))?,
        web.clone(),
    );
    let endpoint = ochre_mcp::serve_on_with(ochre.clone(), listener, move |_| routes).await?;
    tracing::info!(url = %endpoint.url(), "MCP listening");
    ochre_host::network::start(&ochre, ochre_host::network_router(ochre.clone(), web));
    ochre.reach().start();
    Ok((ochre, lock))
}

fn config_home(ochre: &Ochre) -> std::path::PathBuf {
    ochre.config().home.clone()
}

pub async fn serve(
    port: u16,
    reach: ochre_engine::reach::Patch,
    while_used: bool,
) -> anyhow::Result<()> {
    let (ochre, _lock) = become_owner(port).await?;
    ochre.reach().apply(reach).map_err(anyhow::Error::msg)?;
    let endpoint = std::fs::read_to_string(Endpoint::path(&ochre.config().home))?;
    eprintln!("ochre: serving {endpoint}");
    let unused = async {
        match while_used {
            true => until_unused(&ochre).await,
            false => std::future::pending().await,
        }
    };
    let stopped = tokio::select! {
        stopped = wait_for_stop(while_used) => stopped,
        () = unused => Ok(()),
    };
    ochre.reach().close().await;
    stopped
}

/// Returns when nobody has used this owner for a while, no agent, command or terminal works in
/// it and nothing in it starts later: a window that lost its connection has time to come back.
async fn until_unused(ochre: &Ochre) {
    const UNUSED: Duration = Duration::from_secs(120);
    let after = std::env::var("OCHRE_UNUSED_AFTER_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map_or(UNUSED, Duration::from_millis);
    loop {
        tokio::time::sleep((after / 4).max(Duration::from_millis(50))).await;
        if ochre_engine::in_use::idle_for() >= after
            && ochre.work_in_progress().is_empty()
            && !ochre.waits_for_later()
        {
            tracing::info!("nobody uses this Ochre any more");
            return;
        }
    }
}

/// Ctrl+C, the console or terminal closing, the user logging off, and on Unix SIGTERM: how the
/// background service's launcher stops its owner. One that is there `while_used` belongs to no
/// desktop session: somebody who logs out at the screen leaves it to who uses it over SSH.
async fn wait_for_stop(while_used: bool) -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        let _ = while_used;
        let mut close = tokio::signal::windows::ctrl_close()?;
        let mut shutdown = tokio::signal::windows::ctrl_shutdown()?;
        let mut logoff = tokio::signal::windows::ctrl_logoff()?;
        tokio::select! {
            r = tokio::signal::ctrl_c() => r?,
            _ = close.recv() => {}
            _ = shutdown.recv() => {}
            _ = logoff.recv() => {}
        }
        Ok(())
    }
    #[cfg(unix)]
    {
        let mut stop = crate::stop::Stop::listen()?;
        // The launcher would start it again; it is stopped itself.
        if while_used {
            stop = stop.with_shutdown();
        } else if std::env::var_os("OCHRE_SERVICE_LAUNCHER").is_none() {
            stop = stop.with_session_end();
        }
        stop.recv().await;
        Ok(())
    }
}

pub async fn alive(endpoint: &Endpoint) -> bool {
    let ping = json!({ "jsonrpc": "2.0", "id": 0, "method": "ping" });
    ochre_mcp::client::post(endpoint, &ping).await.is_ok()
}

pub fn read_endpoint() -> Option<Endpoint> {
    let path = Endpoint::path(&ochre_engine::paths::home());
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Refuses an owner whose `OCHRE_*_BIN` overrides differ from this process's: commands from a
/// shell that points Claude at a fake must never run turns on an owner using the real CLI.
pub fn refuse_other_binaries(endpoint: &Endpoint, mine: &Config) -> anyhow::Result<()> {
    let show = |p: &Option<std::path::PathBuf>| {
        p.as_ref()
            .map_or_else(|| "unset".to_owned(), |p| p.display().to_string())
    };
    for (var, theirs, ours) in [
        (
            "OCHRE_CLAUDE_BIN",
            &endpoint.claude_bin,
            &mine.claude_binary,
        ),
        (
            "OCHRE_OPENCODE_BIN",
            &endpoint.opencode_bin,
            &mine.opencode_binary,
        ),
    ] {
        if theirs != ours {
            bail!(
                "the running Ochre (pid {}) has {var} {}, but this command has {}; stop it or run with the same {var}",
                endpoint.pid,
                show(theirs),
                show(ours)
            );
        }
    }
    Ok(())
}

/// The background owner's output file, `<home>/logs/server-child.log`; a log over 10 MiB starts
/// over, as every spawn is a new run.
fn child_log_path() -> anyhow::Result<std::path::PathBuf> {
    const MAX_BYTES: u64 = 10 * 1024 * 1024;
    let dir = ochre_engine::trace::logs_dir(&ochre_engine::paths::home());
    std::fs::create_dir_all(&dir).with_context(|| dir.display().to_string())?;
    let log = dir.join("server-child.log");
    if std::fs::metadata(&log).is_ok_and(|m| m.len() > MAX_BYTES) {
        std::fs::remove_file(&log)?;
    }
    Ok(log)
}

/// Finds the running owner, or starts `ochre serve` in the background and waits for it.
pub async fn connect() -> anyhow::Result<Endpoint> {
    connect_or_start(false).await
}

/// [`connect`] where an owner that has to be started ends again when nobody uses it, and not with
/// the SSH session it was started from.
pub async fn connect_while_used() -> anyhow::Result<Endpoint> {
    connect_or_start(true).await
}

/// Whether systemd takes a program out of this login session. It has to when the system ends
/// what a session leaves behind (`KillUserProcesses`). Only where the user's own systemd stays
/// after the last logout ("linger"): elsewhere that ends sooner than the session's programs.
#[cfg(target_os = "linux")]
fn has_scopes() -> bool {
    let user = std::env::var("USER").or_else(|_| std::env::var("LOGNAME"));
    user.is_ok_and(|user| {
        std::path::Path::new("/var/lib/systemd/linger")
            .join(user)
            .exists()
    }) && std::process::Command::new(SCOPE[0])
        .args(&SCOPE[1..])
        .arg("true")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(target_os = "linux")]
const SCOPE: [&str; 6] = [
    "systemd-run",
    "--user",
    "--scope",
    "--quiet",
    "--collect",
    "--",
];

async fn connect_or_start(while_used: bool) -> anyhow::Result<Endpoint> {
    if let Some(e) = read_endpoint()
        && alive(&e).await
    {
        refuse_other_binaries(&e, &Config::from_env())?;
        return Ok(e);
    }
    // Not the running program: this owner outlives us, and so would have to its mount.
    let exe = ochre_engine::clean_env::stable_exe()?;
    let log = child_log_path()?;
    let serve = if while_used {
        "serve --while-used"
    } else {
        "serve"
    };
    // CreateProcess hands every inheritable handle to the child, including the pipe our caller
    // reads our stdout from; a long-lived server holding it would keep `ochre ... | consumer`
    // from ever seeing EOF. Start-Process launches through the shell, which passes no handles;
    // the short-lived PowerShell in between releases its copy when it exits. cmd.exe appends
    // the owner's stdout and stderr to the log (T3 desktop's `server-child.log`).
    #[cfg(windows)]
    let mut cmd = {
        let line = format!(
            "/d /s /c \"\"{}\" {serve} >> \"{}\" 2>&1\"",
            exe.display(),
            log.display()
        )
        .replace('\'', "''");
        let mut cmd = std::process::Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("Start-Process -WindowStyle Hidden -FilePath cmd.exe -ArgumentList '{line}'"),
        ]);
        // PowerShell keeps its start-up cache under %LOCALAPPDATA%; a caller that left it unset
        // or relative would get a `Microsoft\Windows\...` folder in whatever folder it runs in.
        if std::env::var_os("LOCALAPPDATA").is_none_or(|v| !std::path::Path::new(&v).is_absolute())
        {
            cmd.env("LOCALAPPDATA", std::env::temp_dir());
        }
        cmd.stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        cmd
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .context("opening the owner's log")?;
        let mut cmd = std::process::Command::new(&exe);
        #[cfg(target_os = "linux")]
        if while_used && has_scopes() {
            cmd = std::process::Command::new(SCOPE[0]);
            cmd.args(&SCOPE[1..]).arg(&exe);
        }
        cmd.args(serve.split(' '))
            .envs(ochre_engine::clean_env::stable_exe_vars())
            .stdout(out.try_clone()?)
            .stderr(out);
        // The terminal of this command may close before it.
        ochre_os::detach(&mut cmd);
        cmd
    };
    cmd.stdin(std::process::Stdio::null());
    #[cfg(windows)]
    let started = {
        use std::os::windows::process::CommandExt;
        const NO_WINDOW: u32 = 0x0800_0000;
        const BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        // The SSH server of Windows ends everything in the job of a connection with it.
        // PowerShell leaves the job, and with it what it starts.
        let left = while_used.then(|| cmd.creation_flags(NO_WINDOW | BREAKAWAY_FROM_JOB).spawn());
        match left {
            Some(Err(error)) if error.kind() != std::io::ErrorKind::PermissionDenied => Err(error),
            Some(Ok(child)) => Ok(child),
            // It is in no hurry to leave, or in a job that lets nobody go.
            _ => cmd.creation_flags(NO_WINDOW).spawn(),
        }
    };
    #[cfg(not(windows))]
    let started = cmd.spawn();
    started.context("starting `ochre serve`")?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Some(e) = read_endpoint()
            && alive(&e).await
        {
            return Ok(e);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!("`ochre serve` did not come up within 15 s; run it in a terminal to see why")
}

/// The owner that a bridge talks to.
struct Way {
    now: tokio::sync::Mutex<Endpoint>,
    /// The token of an agent's session, for whichever owner there is.
    token: Option<String>,
}

impl Way {
    async fn open() -> anyhow::Result<Self> {
        // An agent inside a thread gets the owner's endpoint with its session's own token
        // (`OCHRE_MCP_TOKEN`); the token, not the binaries, says who it is.
        let token = std::env::var("OCHRE_MCP_TOKEN").ok();
        let now = match &token {
            Some(token) => with_token(token).context("Ochre is not running")?,
            None => connect().await?,
        };
        Ok(Self {
            now: now.into(),
            token,
        })
    }

    async fn now(&self) -> Endpoint {
        self.now.lock().await.clone()
    }

    /// The one to ask instead of `gone`, which can have ended because nobody used it.
    async fn instead_of(&self, gone: &Endpoint) -> Option<Endpoint> {
        let mut now = self.now.lock().await;
        if (now.port, now.pid) == (gone.port, gone.pid) {
            *now = match &self.token {
                Some(token) => with_token(token)?,
                None => connect_while_used().await.ok()?,
            };
        }
        Some(now.clone())
    }
}

fn with_token(token: &str) -> Option<Endpoint> {
    Some(Endpoint {
        token: token.to_owned(),
        ..read_endpoint()?
    })
}

/// MCP over stdio, forwarded to the owner. One JSON-RPC message per line, as the spec says.
pub async fn stdio_bridge() -> anyhow::Result<()> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    let way = Arc::new(Way::open().await?);
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    // Requests run side by side, so a long `thread_wait` or an event stream blocks nothing.
    let (out, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(v) = rx.recv().await {
            if stdout.write_all(format!("{v}\n").as_bytes()).await.is_err()
                || stdout.flush().await.is_err()
            {
                return;
            }
        }
    });
    let streams: Arc<Mutex<HashMap<String, tokio::task::AbortHandle>>> = Default::default();
    let mut pending = tokio::task::JoinSet::new();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let _ = out.send(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": e.to_string() } }));
                continue;
            }
        };
        // Cancelling an event stream closes its connection, which ends it on the owner.
        if msg["method"] == "notifications/cancelled"
            && let Some(h) = streams
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&msg["params"]["requestId"].to_string())
        {
            h.abort();
            continue;
        }
        let (way, out) = (way.clone(), out.clone());
        let failed = |id: Option<&Value>, e: ochre_mcp::client::ClientError| {
            id.map(|id| json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": e.message } }))
        };
        if msg["method"] == "events/stream"
            && let Some(id) = msg.get("id").cloned()
        {
            let key = id.to_string();
            let (streams_done, key_done) = (streams.clone(), key.clone());
            let task = tokio::spawn(async move {
                let sent = |v| drop(out.send(v));
                let endpoint = way.now().await;
                let mut ended = ochre_mcp::client::post_stream(&endpoint, &msg, sent).await;
                if matches!(&ended, Err(e) if e.nobody)
                    && let Some(endpoint) = way.instead_of(&endpoint).await
                {
                    ended = ochre_mcp::client::post_stream(&endpoint, &msg, sent).await;
                }
                if let Err(e) = ended
                    && let Some(r) = failed(Some(&id), e)
                {
                    let _ = out.send(r);
                }
                streams_done
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key_done);
            });
            streams
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(key, task.abort_handle());
            continue;
        }
        pending.spawn(async move {
            let endpoint = way.now().await;
            let mut reply = ochre_mcp::client::post(&endpoint, &msg).await;
            if matches!(&reply, Err(e) if e.nobody)
                && let Some(endpoint) = way.instead_of(&endpoint).await
            {
                reply = ochre_mcp::client::post(&endpoint, &msg).await;
            }
            let reply = match reply {
                Ok(r) => r,
                Err(e) => failed(msg.get("id"), e),
            };
            if let Some(r) = reply {
                let _ = out.send(r);
            }
        });
    }
    // Input ended: answer what was asked, then stop the streams and flush.
    while pending.join_next().await.is_some() {}
    for (_, h) in streams.lock().unwrap_or_else(|e| e.into_inner()).drain() {
        h.abort();
    }
    drop(out);
    let _ = writer.await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_owner_with_other_provider_binaries_is_refused() {
        let fake = Some(std::path::PathBuf::from("C:/bin/ochre-fake-claude.exe"));
        let endpoint = |claude_bin| Endpoint {
            port: 1,
            token: String::new(),
            pid: 7,
            claude_bin,
            opencode_bin: None,
            managed_policy: None,
        };
        let mine = |claude_binary| Config {
            home: std::path::PathBuf::new(),
            claude_binary,
            opencode_binary: None,
            gh_binary: None,
            glab_binary: None,
            mcp_port: 0,
        };
        assert!(refuse_other_binaries(&endpoint(None), &mine(None)).is_ok());
        assert!(refuse_other_binaries(&endpoint(fake.clone()), &mine(fake.clone())).is_ok());
        let err = refuse_other_binaries(&endpoint(None), &mine(fake.clone()))
            .expect_err("a fake-binary client refuses a real-binary owner");
        assert!(err.to_string().contains("OCHRE_CLAUDE_BIN unset"), "{err}");
        assert!(refuse_other_binaries(&endpoint(fake), &mine(None)).is_err());
    }
}
