//! Engine ownership: one process per data dir holds `owner.lock`, runs the engine and serves MCP.

use anyhow::{Context, bail};
use ochre_engine::{Config, Ochre};
use ochre_mcp::Endpoint;
use serde_json::{Value, json};
use std::fs::File;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Takes the owner lock, opens the engine and starts MCP. Keep the returned file alive: dropping
/// it releases ownership.
pub async fn become_owner(port: u16) -> anyhow::Result<(Ochre, File)> {
    let config = Config::from_env();
    ochre_engine::process::contain_child_processes();
    std::fs::create_dir_all(&config.home).with_context(|| config.home.display().to_string())?;
    let lock = File::create(config.home.join("owner.lock"))?;
    if lock.try_lock().is_err() {
        bail!("another Ochre already owns {}", config.home.display());
    }
    let ochre = Ochre::open(config).await?;
    let endpoint = ochre_mcp::serve(ochre.clone(), port).await?;
    tracing::info!(url = %endpoint.url(), "MCP listening");
    Ok((ochre, lock))
}

pub async fn serve(port: u16) -> anyhow::Result<()> {
    let (ochre, _lock) = become_owner(port).await?;
    let endpoint = std::fs::read_to_string(Endpoint::path(&ochre.config().home))?;
    eprintln!("ochre: serving {endpoint}");
    tokio::signal::ctrl_c().await?;
    Ok(())
}

async fn alive(endpoint: &Endpoint) -> bool {
    let ping = json!({ "jsonrpc": "2.0", "id": 0, "method": "ping" });
    ochre_mcp::client::post(endpoint, &ping).await.is_ok()
}

fn read_endpoint() -> Option<Endpoint> {
    let path = Endpoint::path(&ochre_engine::paths::home());
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Refuses an owner whose `OCHRE_*_BIN` overrides differ from this process's: commands from a
/// shell that points Claude at a fake must never run turns on an owner using the real CLI.
fn refuse_other_binaries(endpoint: &Endpoint, mine: &Config) -> anyhow::Result<()> {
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

/// Finds the running owner, or starts `ochre serve` in the background and waits for it.
pub async fn connect() -> anyhow::Result<Endpoint> {
    if let Some(e) = read_endpoint()
        && alive(&e).await
    {
        refuse_other_binaries(&e, &Config::from_env())?;
        return Ok(e);
    }
    let exe = std::env::current_exe()?;
    // CreateProcess hands every inheritable handle to the child, including the pipe our caller
    // reads our stdout from; a long-lived server holding it would keep `ochre ... | consumer`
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
    cmd.spawn().context("starting `ochre serve`")?;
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
        let reply = match ochre_mcp::client::post(&endpoint, &msg).await {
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
        };
        let mine = |claude_binary| Config {
            home: std::path::PathBuf::new(),
            claude_binary,
            opencode_binary: None,
            gh_binary: None,
        };
        assert!(refuse_other_binaries(&endpoint(None), &mine(None)).is_ok());
        assert!(refuse_other_binaries(&endpoint(fake.clone()), &mine(fake.clone())).is_ok());
        let err = refuse_other_binaries(&endpoint(None), &mine(fake.clone()))
            .expect_err("a fake-binary client refuses a real-binary owner");
        assert!(err.to_string().contains("OCHRE_CLAUDE_BIN unset"), "{err}");
        assert!(refuse_other_binaries(&endpoint(fake), &mine(None)).is_err());
    }
}
