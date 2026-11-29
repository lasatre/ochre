//! Engine ownership: one process per data dir holds `owner.lock`, runs the engine and serves MCP.

use anyhow::{Context, bail};
use hermit_engine::{Config, Hermit};
use hermit_mcp::Endpoint;
use serde_json::{Value, json};
use std::fs::File;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Takes the owner lock, opens the engine and starts MCP. Keep the returned file alive: dropping
/// it releases ownership.
pub async fn become_owner(port: u16) -> anyhow::Result<(Hermit, File)> {
    let config = Config::from_env();
    hermit_engine::process::contain_child_processes();
    std::fs::create_dir_all(&config.home).with_context(|| config.home.display().to_string())?;
    let lock = File::create(config.home.join("owner.lock"))?;
    if lock.try_lock().is_err() {
        bail!("another Hermit already owns {}", config.home.display());
    }
    let hermit = Hermit::open(config).await?;
    let endpoint = hermit_mcp::serve(hermit.clone(), port).await?;
    tracing::info!(url = %endpoint.url(), "MCP listening");
    Ok((hermit, lock))
}

pub async fn serve(port: u16) -> anyhow::Result<()> {
    let (hermit, _lock) = become_owner(port).await?;
    let endpoint = std::fs::read_to_string(Endpoint::path(&hermit.config().home))?;
    eprintln!("hermit: serving {endpoint}");
    tokio::signal::ctrl_c().await?;
    Ok(())
}

async fn alive(endpoint: &Endpoint) -> bool {
    let ping = json!({ "jsonrpc": "2.0", "id": 0, "method": "ping" });
    hermit_mcp::client::post(endpoint, &ping).await.is_ok()
}

fn read_endpoint() -> Option<Endpoint> {
    let path = Endpoint::path(&hermit_engine::paths::home());
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Finds the running owner, or starts `hermit serve` in the background and waits for it.
pub async fn connect() -> anyhow::Result<Endpoint> {
    if let Some(e) = read_endpoint()
        && alive(&e).await
    {
        return Ok(e);
    }
    let exe = std::env::current_exe()?;
    // CreateProcess hands every inheritable handle to the child, including the pipe our caller
    // reads our stdout from; a long-lived server holding it would keep `hermit ... | consumer`
    // from ever seeing EOF. Start-Process launches through the shell, which passes no handles;
    // the short-lived PowerShell in between releases its copy when it exits.
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let quoted = exe.display().to_string().replace('\'', "''");
        let mut cmd = std::process::Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("Start-Process -WindowStyle Hidden -FilePath '{quoted}' -ArgumentList serve"),
        ])
        .creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        cmd
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("serve");
        cmd
    };
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd.spawn().context("starting `hermit serve`")?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Some(e) = read_endpoint()
            && alive(&e).await
        {
            return Ok(e);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!("`hermit serve` did not come up within 15 s; run it in a terminal to see why")
}

/// MCP over stdio, forwarded to the owner. One JSON-RPC message per line, as the spec says.
pub async fn stdio_bridge() -> anyhow::Result<()> {
    let endpoint = connect().await?;
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": e.to_string() } });
                stdout.write_all(format!("{err}\n").as_bytes()).await?;
                continue;
            }
        };
        let reply = match hermit_mcp::client::post(&endpoint, &msg).await {
            Ok(r) => r,
            Err(e) => msg.get("id").map(|id| json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": e.0 } })),
        };
        if let Some(r) = reply {
            stdout.write_all(format!("{r}\n").as_bytes()).await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}
