//! `ochre over-ssh`: what a window on another computer starts here through `ssh`
//! (`ochre_client::ssh`). It leads to the Ochre that runs on this home, or starts one that ends
//! when nobody uses it. An Ochre that was there before is only used.

use std::io;
use std::time::Duration;

use anyhow::Context;
use ochre_client::ssh::far;
use tokio::net::TcpStream;

use crate::owner;

#[derive(Default)]
struct Owner {
    /// One start at a time.
    starting: tokio::sync::Mutex<()>,
}

impl Owner {
    async fn endpoint(&self) -> anyhow::Result<ochre_mcp::Endpoint> {
        let _starting = self.starting.lock().await;
        owner::connect_while_used().await
    }

    /// Where the Ochre here serves paired sessions and nothing else. Its own port, which its token
    /// opens, is not for who comes from outside.
    async fn port(&self) -> anyhow::Result<u16> {
        let endpoint = self.endpoint().await?;
        // One that has just started may not listen there yet.
        for _ in 0..50 {
            let endpoint = endpoint.clone();
            let view = move || crate::network_cli::view(&endpoint);
            let view = tokio::task::spawn_blocking(view).await??;
            if view.status.host_port != 0 {
                return Ok(view.status.host_port);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        anyhow::bail!("the Ochre here does not listen for paired computers")
    }
}

impl far::Host for Owner {
    async fn connect(&self) -> io::Result<TcpStream> {
        let port = self.port().await.map_err(io::Error::other)?;
        TcpStream::connect(("127.0.0.1", port)).await
    }

    async fn code(&self, admin: bool) -> Result<String, String> {
        let made = async {
            let endpoint = self.endpoint().await?;
            let code = move || crate::access_cli::one_time_code(&endpoint, admin);
            tokio::task::spawn_blocking(code).await?
        };
        made.await.map_err(|e: anyhow::Error| format!("{e:#}"))
    }
}

pub async fn run() -> anyhow::Result<()> {
    let host = Owner::default();
    let out = tokio::io::stdout();
    if let Err(error) = host.endpoint().await {
        return far::fail(out, &format!("{error:#}")).await.context("ssh");
    }
    far::serve(tokio::io::stdin(), out, host)
        .await
        .context("ssh")
}
