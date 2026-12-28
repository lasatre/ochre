//! `ochre over-ssh`: what a window on another computer starts here through `ssh`
//! (`ochre_client::ssh`). It leads to the Ochre that runs on this home, or starts one that ends
//! when nobody uses it. An Ochre that was there before is only used.

use std::io;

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
}

impl far::Host for Owner {
    async fn connect(&self) -> io::Result<TcpStream> {
        let endpoint = self.endpoint().await.map_err(io::Error::other)?;
        TcpStream::connect(("127.0.0.1", endpoint.port)).await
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
